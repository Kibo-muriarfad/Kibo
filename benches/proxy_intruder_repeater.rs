//! Dedicated benchmark suite for Kibo's Proxy, Intruder, and Repeater engines.
//!
//! Run all benchmarks:
//!   cargo bench --bench proxy_intruder_repeater
//! Run quick mode:
//!   cargo bench --bench proxy_intruder_repeater -- --quick
//! Filter by tool (`proxy`, `intruder`, `repeater`):
//!   cargo bench --bench proxy_intruder_repeater -- intruder
//! Emit Markdown table report:
//!   cargo bench --bench proxy_intruder_repeater -- --markdown

use kibo::{
    core::{
        http_message::HttpMessage,
        http_mode::HttpMode,
        http_service::HttpService,
        log_entry::LogEntry,
    },
    intruder::{
        AttackType,
        attack_engine::{
            AttackEngine, AttackHttpResult, AttackOptions, AttackSink, AttackTransport, substitute,
        },
        attack_file::SavedResult,
        bit_flipper_generator::BitFlipperGenerator,
        brute_forcer_generator::BruteForcerGenerator,
        numbers_generator::NumbersGenerator,
        payload_generator::PayloadGenerator,
        payload_processor::{PayloadProcessor, ProcessingRule, RuleKind},
        positions_panel::PositionsPanel,
        response_grep::{ExtractRule, MatchRule, PayloadGrepRule, ResponseGrep},
    },
    proxy::{
        history_filter::HistoryFilter,
        match_replace_rule::MatchReplaceRule,
        memory_guard::{compress_bytes, decompress_bytes},
        proxy_rule::{ProxyRule, evaluate_chain},
        web_socket_frame::WebSocketFrame,
    },
    repeater::{
        configured_origin, copy_request_url,
        http_engine::{
            CancelToken, H1ConnectionPool, H2ConnectionPool, prepare_request,
            send_request_with_pools,
        },
        request_from_address,
        settings::RepeaterSettings,
        ws_client::{format_extra_headers, parse_extra_headers},
    },
};
use std::{
    hint::black_box,
    io::{Cursor, Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct BenchRow {
    name: &'static str,
    iters: usize,
    median: Duration,
    p95: Duration,
    bytes_per_iter: Option<usize>,
}

impl BenchRow {
    fn ops_per_sec(&self) -> f64 {
        let secs = self.median.as_secs_f64();
        if secs > 0.0 { 1.0 / secs } else { 0.0 }
    }

    fn mib_per_sec(&self) -> Option<f64> {
        let bytes = self.bytes_per_iter?;
        let secs = self.median.as_secs_f64();
        if secs > 0.0 {
            Some((bytes as f64 / (1024.0 * 1024.0)) / secs)
        } else {
            None
        }
    }
}

fn fmt_duration(d: Duration) -> String {
    let nanos = d.as_nanos();
    if nanos < 1_000 {
        format!("{nanos} ns")
    } else if nanos < 1_000_000 {
        format!("{:.2} us", d.as_secs_f64() * 1_000_000.0)
    } else if nanos < 1_000_000_000 {
        format!("{:.2} ms", d.as_secs_f64() * 1_000.0)
    } else {
        format!("{:.3} s", d.as_secs_f64())
    }
}

fn run_bench<F>(
    name: &'static str,
    warmup: usize,
    iters: usize,
    bytes_per_iter: Option<usize>,
    filter: Option<&str>,
    markdown: bool,
    mut f: F,
) -> Option<BenchRow>
where
    F: FnMut(),
{
    if let Some(pat) = filter
        && !name.contains(pat)
    {
        return None;
    }
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let start = Instant::now();
        f();
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    let median = samples[samples.len() / 2];
    let p95_idx = ((samples.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len() - 1);
    let p95 = samples[p95_idx];
    let row = BenchRow {
        name,
        iters,
        median,
        p95,
        bytes_per_iter,
    };
    let bw = row
        .mib_per_sec()
        .map(|m| format!("{m:.1} MiB/s"))
        .unwrap_or_else(|| "-".to_owned());
    if markdown {
        println!(
            "| `{}` | {} | {} | {} | {:.0}/s | {} |",
            row.name,
            row.iters,
            fmt_duration(row.median),
            fmt_duration(row.p95),
            row.ops_per_sec(),
            bw
        );
    } else {
        println!(
            "{:<46} {:>6} {:>10} {:>10} {:>12.0}/s {:>12}",
            row.name,
            row.iters,
            fmt_duration(row.median),
            fmt_duration(row.p95),
            row.ops_per_sec(),
            bw
        );
    }
    Some(row)
}

fn make_json_payload(target_bytes: usize) -> Vec<u8> {
    let mut out = String::with_capacity(target_bytes + 128);
    out.push_str(r#"{"items":["#);
    let mut i = 0usize;
    while out.len() < target_bytes {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            r#"{{"id":{i},"user":"alice_{i}","role":"member","endpoint":"/api/v1/orders/{i}","status":"ok"}}"#
        ));
        i += 1;
    }
    out.push_str("]}");
    out.into_bytes()
}

fn make_http_response(body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nX-Request-Id: req-9f8e7d6c\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut raw = Vec::with_capacity(head.len() + body.len());
    raw.extend_from_slice(head.as_bytes());
    raw.extend_from_slice(body);
    raw
}

fn start_echo_server() -> Result<(u16, Arc<AtomicBool>, thread::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let body = b"{\"ok\":true,\"token\":\"tok_9f8e7d\"}";
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: keep-alive\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let _ = stream.set_nodelay(true);
                    while !flag.load(Ordering::Relaxed) {
                        match stream.read(&mut buf) {
                            Ok(0) => break,
                            Ok(_) => {
                                if stream.write_all(reply.as_bytes()).is_err()
                                    || stream.write_all(body).is_err()
                                {
                                    break;
                                }
                            }
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(1));
                            }
                            Err(_) => break,
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1));
                }
                Err(_) => break,
            }
        }
    });
    Ok((port, stop, handle))
}

struct MockIntruderTransport {
    template: HttpMessage,
}

impl AttackTransport for MockIntruderTransport {
    fn send(
        &self,
        _service: &HttpService,
        _request: &HttpMessage,
        _opts: &AttackOptions,
    ) -> AttackHttpResult {
        AttackHttpResult {
            response: Some(self.template.clone()),
            error: String::new(),
            remote_ip: "127.0.0.1".to_owned(),
            sent_at: 1_700_000_000,
            first_byte_millis: 1,
        }
    }
}

struct CountingSink {
    total: AtomicUsize,
    received: AtomicUsize,
    done: AtomicBool,
}

impl CountingSink {
    fn new() -> Self {
        Self {
            total: AtomicUsize::new(0),
            received: AtomicUsize::new(0),
            done: AtomicBool::new(false),
        }
    }
}

impl AttackSink for CountingSink {
    fn set_total(&self, total: usize) {
        self.total.store(total, Ordering::Relaxed);
    }

    fn add_result(&self, _result: SavedResult) {
        self.received.fetch_add(1, Ordering::Relaxed);
    }

    fn auto_paused(&self, _request_number: i32) {}

    fn finished(&self) {
        self.done.store(true, Ordering::Release);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quick = args.iter().any(|a| a == "--quick");
    let markdown = args.iter().any(|a| a == "--markdown");
    let filter = args
        .iter()
        .find(|a| !a.starts_with('-') && a.as_str() != "--bench")
        .map(String::as_str);

    let scale = |full: usize, fast: usize| if quick { fast } else { full };

    if markdown {
        println!("| Benchmark | Iters | Median | p95 | Throughput | Bandwidth |");
        println!("|---|---:|---:|---:|---:|---:|");
    } else {
        println!(
            "Kibo Proxy / Intruder / Repeater Benchmarks ({})",
            if quick { "quick" } else { "full" }
        );
        println!(
            "{:<46} {:>6} {:>10} {:>10} {:>14} {:>12}",
            "Benchmark", "Iters", "Median", "p95", "Throughput", "Bandwidth"
        );
        println!("{}", "-".repeat(106));
    }

    // =========================================================================
    // 1. PROXY ENGINE BENCHMARKS
    // =========================================================================
    let json_64k = make_json_payload(64 * 1024);
    let lz4_64k = compress_bytes(&json_64k).ok_or("expected 64 KiB JSON to compress")?;
    let raw_http_64k = make_http_response(&json_64k);

    run_bench(
        "proxy/http_message/parse_headers_64k",
        20,
        scale(500, 60),
        Some(raw_http_64k.len()),
        filter,
        markdown,
        || {
            let msg = HttpMessage::new(black_box(raw_http_64k.clone()));
            black_box(msg.body_offset());
            black_box(msg.header("content-type"));
            black_box(msg.body().len());
        },
    );

    run_bench(
        "proxy/http_message/mutate_header_and_len",
        10,
        scale(300, 40),
        Some(raw_http_64k.len()),
        filter,
        markdown,
        || {
            let mut msg = HttpMessage::new(black_box(raw_http_64k.clone()));
            msg.set_header("X-Bench", "1");
            msg.update_content_length();
            black_box(msg.len());
        },
    );

    run_bench(
        "proxy/memory_guard/lz4_compress_64k",
        10,
        scale(200, 30),
        Some(json_64k.len()),
        filter,
        markdown,
        || {
            black_box(compress_bytes(black_box(&json_64k)));
        },
    );

    run_bench(
        "proxy/memory_guard/lz4_decompress_64k",
        10,
        scale(300, 40),
        Some(json_64k.len()),
        filter,
        markdown,
        || {
            black_box(decompress_bytes(black_box(&lz4_64k), 1024 * 1024));
        },
    );

    let mr_rules = vec![
        MatchReplaceRule::new(
            true,
            "Request header",
            "^User-Agent:.*$",
            "User-Agent: Kibo-Bench/1.0",
            "ua override",
        ),
        MatchReplaceRule::new(
            true,
            "Request header",
            "^X-Debug:.*$",
            "X-Debug: enabled",
            "debug header",
        ),
        MatchReplaceRule::new(
            true,
            "Request body",
            "\"role\":\"member\"",
            "\"role\":\"admin\"",
            "body role replace",
        ),
    ];
    let mr_req_raw = b"POST /api/v1/profile HTTP/1.1\r\nHost: target.local\r\nUser-Agent: Mozilla/5.0\r\nX-Debug: 0\r\nContent-Type: application/json\r\nContent-Length: 42\r\n\r\n{\"id\":1,\"user\":\"alice\",\"role\":\"member\"}".to_vec();

    run_bench(
        "proxy/match_replace/apply_3_rules",
        15,
        scale(400, 50),
        Some(mr_req_raw.len()),
        filter,
        markdown,
        || {
            let mut msg = HttpMessage::new(black_box(mr_req_raw.clone()));
            black_box(MatchReplaceRule::apply_all_changed(&mr_rules, &mut msg, true, None));
        },
    );

    let proxy_rules = vec![
        ProxyRule::new(true, "And", "Domain name", "Matches", r"\.local$"),
        ProxyRule::new(true, "And", "HTTP method", "Matches", "^(GET|POST)$"),
        ProxyRule::new(true, "And", "File extension", "Does not match", r"^(png|jpg|css|woff2)$"),
        ProxyRule::new(true, "And", "URL", "Matches", "/api/"),
        ProxyRule::new(true, "And", "Request header", "Matches", "Content-Type:"),
    ];
    let svc_local = HttpService::new("api.target.local", 443, true);
    let req_msg = HttpMessage::new(mr_req_raw.clone());

    run_bench(
        "proxy/proxy_rule/evaluate_chain_5_rules",
        20,
        scale(500, 60),
        None,
        filter,
        markdown,
        || {
            black_box(evaluate_chain(
                &proxy_rules,
                Some(&svc_local),
                Some(&req_msg),
                None,
                Some("127.0.0.1"),
                false,
                false,
                None,
            ));
        },
    );

    let history_entries: Vec<LogEntry> = (0..2_000usize)
        .map(|i| {
            let raw = format!(
                "GET /api/v1/orders/{i}?page={p} HTTP/1.1\r\nHost: api.target.local\r\n\r\n",
                p = i % 20
            )
            .into_bytes();
            LogEntry::new("Proxy", svc_local.clone(), Some(HttpMessage::new(raw)))
        })
        .collect();
    let mut history_filter = HistoryFilter::proxy_defaults();
    history_filter.url_search = "/api/v1/orders/1".to_owned();

    run_bench(
        "proxy/history_filter/filter_2000_entries",
        5,
        scale(60, 12),
        None,
        filter,
        markdown,
        || {
            let indices = history_filter
                .filter_indices(black_box(&history_entries), None, None)
                .expect("filter");
            black_box(indices.len());
        },
    );

    let ws_payload_16k = make_json_payload(16 * 1024);
    run_bench(
        "proxy/ws_frame/encode_decode_16k_masked",
        10,
        scale(300, 40),
        Some(ws_payload_16k.len()),
        filter,
        markdown,
        || {
            let encoded = WebSocketFrame::encode(true, 0x1, black_box(&ws_payload_16k), true);
            let mut cursor = Cursor::new(&encoded);
            let decoded = WebSocketFrame::read(&mut cursor).expect("ws read");
            black_box(decoded);
        },
    );

    // =========================================================================
    // 2. INTRUDER ENGINE BENCHMARKS
    // =========================================================================
    let sample_req = b"POST /api/v1/login?ref=home&lang=en HTTP/1.1\r\nHost: target.local\r\nCookie: sid=abc123; theme=dark\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 27\r\n\r\nuser=alice&pass=secret12345";

    run_bench(
        "intruder/positions/auto_place_and_originals",
        10,
        scale(400, 50),
        Some(sample_req.len()),
        filter,
        markdown,
        || {
            let mut panel = PositionsPanel::default();
            panel.set_request(black_box(sample_req), false);
            panel.auto_place(false);
            black_box(panel.original_values());
        },
    );

    run_bench(
        "intruder/gen/numbers_10k",
        5,
        scale(60, 10),
        None,
        filter,
        markdown,
        || {
            let generator = NumbersGenerator {
                from_text: "1".into(),
                to_text: "10000".into(),
                step_text: "1".into(),
                random: false,
                hex: false,
            };
            black_box(generator.generate().len());
        },
    );

    run_bench(
        "intruder/gen/brute_forcer_12char_len3",
        3,
        scale(40, 8),
        None,
        filter,
        markdown,
        || {
            let brute_gen = BruteForcerGenerator::new("abcdef012345", 1, 3);
            black_box(brute_gen.generate().len());
        },
    );

    run_bench(
        "intruder/gen/bit_flipper_64b_token",
        10,
        scale(200, 30),
        Some(64),
        filter,
        markdown,
        || {
            let flipped = BitFlipperGenerator::flip(
                black_box("a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90"),
                true,
                0xFF,
            );
            black_box(flipped.len());
        },
    );

    let mut proc_rules = Vec::new();
    let mut r_pre = ProcessingRule::new(RuleKind::Prefix);
    r_pre.a = "kibo_".to_owned();
    proc_rules.push(r_pre);
    let mut r_suf = ProcessingRule::new(RuleKind::Suffix);
    r_suf.a = "_v1".to_owned();
    proc_rules.push(r_suf);
    let mut r_mr = ProcessingRule::new(RuleKind::MatchReplace);
    r_mr.a = "admin".to_owned();
    r_mr.b = "superadmin".to_owned();
    proc_rules.push(r_mr);
    let processor = PayloadProcessor {
        rules: proc_rules,
        encode_enabled: true,
        ..PayloadProcessor::default()
    };
    let sample_payloads: Vec<String> = (0..1_000)
        .map(|i| format!("admin_user_{i}?x=1&y=2"))
        .collect();

    run_bench(
        "intruder/processor/chain_3_rules_plus_url_1k",
        5,
        scale(80, 15),
        None,
        filter,
        markdown,
        || {
            let mut count = 0usize;
            for p in &sample_payloads {
                if processor.process(black_box(p), "base").is_some() {
                    count += 1;
                }
            }
            black_box(count);
        },
    );

    let marked_4pos = "POST /api/v1/§a§?k=§b§ HTTP/1.1\r\nHost: target.local\r\nX-Tok: §c§\r\n\r\nid=§d§".to_owned();
    let set_250: Vec<String> = (0..250).map(|i| format!("p{i}")).collect();
    let sniper_engine = AttackEngine::new(
        svc_local.clone(),
        marked_4pos.clone(),
        4,
        AttackType::Sniper,
        vec![set_250],
        4,
        0,
        ResponseGrep::none(),
        AttackOptions::default(),
    );

    run_bench(
        "intruder/combos/sniper_4pos_x_250",
        5,
        scale(100, 15),
        None,
        filter,
        markdown,
        || {
            black_box(sniper_engine.build_combos().len());
        },
    );

    let set_40a: Vec<String> = (0..40).map(|i| format!("u{i}")).collect();
    let set_40b: Vec<String> = (0..40).map(|i| format!("p{i}")).collect();
    let marked_2pos = "POST /login HTTP/1.1\r\nHost: target.local\r\n\r\nu=§u§&p=§p§".to_owned();
    let cluster_engine = AttackEngine::new(
        svc_local.clone(),
        marked_2pos.clone(),
        2,
        AttackType::ClusterBomb,
        vec![set_40a, set_40b],
        4,
        0,
        ResponseGrep::none(),
        AttackOptions::default(),
    );

    run_bench(
        "intruder/combos/cluster_bomb_40x40",
        5,
        scale(80, 15),
        None,
        filter,
        markdown,
        || {
            black_box(cluster_engine.build_combos().len());
        },
    );

    let sub_vals = [
        Some("orders".to_owned()),
        Some("999".to_owned()),
        Some("jwt_token_val".to_owned()),
        Some("42".to_owned()),
    ];
    run_bench(
        "intruder/substitute/marked_request_1k",
        5,
        scale(100, 20),
        None,
        filter,
        markdown,
        || {
            let mut total = 0usize;
            for _ in 0..1_000 {
                total += substitute(black_box(&marked_4pos), black_box(&sub_vals)).len();
            }
            black_box(total);
        },
    );

    let grep = ResponseGrep::new(
        MatchRule {
            expressions: vec!["\"status\":\"ok\"".to_owned(), "alice_\\d+".to_owned()],
            regex: true,
            case_sensitive: false,
            exclude_headers: true,
        },
        vec![ExtractRule {
            name: "first_endpoint".to_owned(),
            start_after: "\"endpoint\":\"".to_owned(),
            end_at: "\"".to_owned(),
            regex: String::new(),
            case_sensitive: true,
            exclude_headers: true,
            max_length: 64,
        }],
        PayloadGrepRule {
            enabled: true,
            case_sensitive: false,
            exclude_headers: true,
            pre_encoded: false,
        },
    );
    let grep_resp = HttpMessage::new(make_http_response(&make_json_payload(4 * 1024)));
    let grep_sent = [Some("alice_10".to_owned())];

    run_bench(
        "intruder/grep/match_extract_payload_1k",
        3,
        scale(30, 8),
        Some(grep_resp.len() * 1_000),
        filter,
        markdown,
        || {
            let mut cells = 0usize;
            for _ in 0..1_000 {
                cells += grep.evaluate(Some(black_box(&grep_resp)), &grep_sent).len();
            }
            black_box(cells);
        },
    );

    let set_500: Vec<String> = (0..500).map(|i| format!("pay_{i}")).collect();
    let mock_transport = MockIntruderTransport {
        template: grep_resp.clone(),
    };
    run_bench(
        "intruder/engine/run_500_mock_4threads",
        2,
        scale(20, 5),
        None,
        filter,
        markdown,
        || {
            let engine = AttackEngine::new(
                svc_local.clone(),
                "GET /item?id=§1§ HTTP/1.1\r\nHost: target.local\r\n\r\n".to_owned(),
                1,
                AttackType::Sniper,
                vec![set_500.clone()],
                4,
                0,
                grep.clone(),
                AttackOptions {
                    store_requests: false,
                    store_responses: false,
                    ..AttackOptions::default()
                },
            );
            let sink = CountingSink::new();
            engine.run(&mock_transport, &sink);
            black_box(sink.received.load(Ordering::Relaxed));
        },
    );

    // =========================================================================
    // 3. REPEATER ENGINE BENCHMARKS
    // =========================================================================
    run_bench(
        "repeater/url_helpers/parse_and_origin_1k",
        5,
        scale(100, 20),
        None,
        filter,
        markdown,
        || {
            let mut count = 0usize;
            for _ in 0..1_000 {
                if let Some((req, origin)) =
                    request_from_address(black_box("https://api.target.local:8443/v1/items?a=1"))
                {
                    if copy_request_url(&origin, &req).is_some()
                        && configured_origin("api.target.local", "8443", true).is_some()
                    {
                        count += 1;
                    }
                }
            }
            black_box(count);
        },
    );

    let (echo_port, echo_stop, echo_handle) = start_echo_server()?;
    let rep_raw = format!(
        "POST /api/ping HTTP/1.1\r\nHost: 127.0.0.1:{echo_port}\r\nUser-Agent: kibo-bench\r\nContent-Type: application/json\r\nConnection: keep-alive\r\n\r\n{{\"ping\":true}}"
    )
    .into_bytes();
    let rep_service = HttpService::new("127.0.0.1", echo_port, false);

    run_bench(
        "repeater/prepare_request/http1_normalize",
        20,
        scale(500, 60),
        Some(rep_raw.len()),
        filter,
        markdown,
        || {
            let p = prepare_request(
                black_box(&rep_raw),
                rep_service.clone(),
                HttpMode::Http1,
                false,
                RepeaterSettings::default(),
                None,
                Vec::new(),
            );
            black_box(p.request.len());
        },
    );

    run_bench(
        "repeater/prepare_request/http2_normalize",
        20,
        scale(500, 60),
        Some(rep_raw.len()),
        filter,
        markdown,
        || {
            let p = prepare_request(
                black_box(&rep_raw),
                rep_service.clone(),
                HttpMode::Http2,
                false,
                RepeaterSettings::default(),
                None,
                Vec::new(),
            );
            black_box(p.request.len());
        },
    );

    let rep_prepared = prepare_request(
        &rep_raw,
        rep_service.clone(),
        HttpMode::Http1,
        false,
        RepeaterSettings::default(),
        None,
        Vec::new(),
    );
    let cancel = CancelToken::new();

    run_bench(
        "repeater/http1/fresh_tcp_roundtrip",
        3,
        scale(30, 8),
        None,
        filter,
        markdown,
        || {
            let res = send_request_with_pools(&rep_prepared, &cancel, None, None, false, None)
                .expect("repeater fresh send");
            black_box(res.response.len());
        },
    );

    let h1_pool = H1ConnectionPool::default();
    let h2_pool = H2ConnectionPool::default();
    run_bench(
        "repeater/http1/pooled_keepalive_roundtrip",
        3,
        scale(50, 10),
        None,
        filter,
        markdown,
        || {
            let res = send_request_with_pools(
                &rep_prepared,
                &cancel,
                Some(&h1_pool),
                Some(&h2_pool),
                true,
                None,
            )
            .expect("repeater pooled send");
            black_box(res.response.len());
        },
    );

    echo_stop.store(true, Ordering::Relaxed);
    let _ = echo_handle.join();

    let ws_headers = "Authorization: Bearer tok_123456\nOrigin: https://app.target.local\nX-Trace: abc-999\nSec-WebSocket-Protocol: graphql-ws";
    run_bench(
        "repeater/ws_client/parse_format_headers_1k",
        5,
        scale(100, 20),
        None,
        filter,
        markdown,
        || {
            let mut total = 0usize;
            for _ in 0..1_000 {
                let parsed = parse_extra_headers(black_box(ws_headers));
                total += format_extra_headers(&parsed).len();
            }
            black_box(total);
        },
    );

    Ok(())
}
