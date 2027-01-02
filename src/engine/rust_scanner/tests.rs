//! Unit tests for the native Rust scanner.

use super::*;
use base64::{Engine as _, engine::general_purpose};
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn kibo_crawl_queue_strategies_order_breadth_depth_and_priority() {
    // Breadth-first is FIFO, depth-first is LIFO, priority orders highest score first.
    // LIFO stack, priority picks the lowest (score, insertion order).
    let urls = ["/a", "/b", "/c"];

    let mut bfs = CrawlQueue::new(QueueStrategy::BreadthFirst);
    for u in urls {
        bfs.push(u, 1, 0);
    }
    assert_eq!(
        bfs.pending()
            .iter()
            .map(|j| j.url.as_str())
            .collect::<Vec<_>>(),
        ["/a", "/b", "/c"]
    );
    assert_eq!(bfs.pop().map(|j| j.url), Some("/a".to_owned()));

    let mut dfs = CrawlQueue::new(QueueStrategy::DepthFirst);
    for u in urls {
        dfs.push(u, 1, 0);
    }
    assert_eq!(
        dfs.pending()
            .iter()
            .map(|j| j.url.as_str())
            .collect::<Vec<_>>(),
        ["/c", "/b", "/a"]
    );
    assert_eq!(dfs.pop().map(|j| j.url), Some("/c".to_owned()));

    let mut heap = CrawlQueue::new(QueueStrategy::Priority);
    heap.push("/plain", 2, 2);
    heap.push("/admin", 3, 1);
    heap.push("/tie-a", 1, 0);
    heap.push("/tie-b", 1, 0);
    assert_eq!(
        heap.pending()
            .iter()
            .map(|j| j.url.as_str())
            .collect::<Vec<_>>(),
        ["/tie-a", "/tie-b", "/admin", "/plain"]
    );
    assert_eq!(heap.pop().map(|j| j.url), Some("/tie-a".to_owned()));
    assert_eq!(heap.pop().map(|j| j.url), Some("/tie-b".to_owned()));
    assert_eq!(heap.pop().map(|j| j.url), Some("/admin".to_owned()));
    assert_eq!(heap.pop().map(|j| j.url), Some("/plain".to_owned()));
    assert_eq!(heap.pop(), None);
    assert!(heap.is_empty());
}

#[test]
fn kibo_crawl_priority_promotes_surface_words_and_queries() {
    // priority.go: depth - surfaceScore, lower visited first.
    assert_eq!(crawl_priority(2, "https://app.test/docs/intro"), 2);
    assert_eq!(crawl_priority(3, "https://app.test/admin/users"), 1);
    assert_eq!(crawl_priority(2, "https://app.test/search?q=id"), 1);
    assert_eq!(crawl_priority(3, "https://app.test/admin?tab=config"), 0);
    assert_eq!(surface_bonus("https://app.test/login", "POST"), 3);
    assert_eq!(surface_bonus("not a url", "GET"), 0);
    // Invalid labels round-trip through the same naming as the CLI flag.
    assert_eq!(
        QueueStrategy::from_label("depth-first"),
        Ok(QueueStrategy::DepthFirst)
    );
    assert!(QueueStrategy::from_label("random").is_err());
}

#[test]
fn kibo_checkpoint_saves_and_restores_pending_and_visited_state() {
    let mut queue = CrawlQueue::new(QueueStrategy::Priority);
    queue.push("https://app.test/admin", 2, 1);
    queue.push("https://app.test/docs", 1, 1);
    let state = SeedState::capture(
        &queue,
        ["https://app.test/", "https://app.test/admin"]
            .map(String::from)
            .into_iter(),
    );

    assert_eq!(state.pending.len(), 2);
    // Pop order: lowest score first; ties keep FIFO.
    assert_eq!(state.pending[0].url, "https://app.test/admin");
    assert_eq!(state.pending[0].method, "GET");
    assert_eq!(state.pending[0].depth, 2);
    assert_eq!(
        state.visited,
        ["https://app.test/", "https://app.test/admin"].map(String::from)
    );

    let path =
        std::env::temp_dir().join(format!("kibo-checkpoint-test-{}.json", std::process::id()));
    let saved = state.save(&path);
    assert!(saved.is_ok());
    let loaded = SeedState::load(&path);
    assert_eq!(loaded, Ok(state));
    // Checkpoint JSON omits empty fields (`omitempty`).
    let json = fs::read_to_string(&path).unwrap_or_default();
    assert!(json.contains("\"pending\""));
    assert!(json.contains("\"visited\""));
    assert!(!json.contains("\"body\""), "empty body must be omitted");
    assert!(
        !json.contains("\"headers\""),
        "empty headers must be omitted"
    );
    let _ = fs::remove_file(&path);
}

#[test]
fn kibo_checkpoint_resume_requeues_pending_and_marks_visited_seen() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let hit_d = Arc::new(AtomicBool::new(false));
    let hit_d_srv = Arc::clone(&hit_d);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let target = first.split_whitespace().nth(1).unwrap_or("/");
            if target == "/d" {
                hit_d_srv.store(true, Ordering::Release);
            }
            let body = "<html>OK</html>".to_owned();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    // SeedState as if a previous crawl visited the seed and still had /d pending.
    let checkpoint = std::env::temp_dir().join(format!(
        "kibo-checkpoint-resume-{}.json",
        std::process::id()
    ));
    let state = SeedState {
        visited: vec![format!("http://127.0.0.1:{port}/")],
        pending: vec![RequestState {
            method: "GET".to_owned(),
            url: format!("http://127.0.0.1:{port}/d"),
            depth: 1,
            ..RequestState::default()
        }],
    };
    state
        .save(&checkpoint)
        .unwrap_or_else(|e| panic!("save: {e}"));

    let mut cfg = LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlOnly);
    cfg.poll_interval = Duration::from_millis(5);
    cfg.checkpoint_path = Some(checkpoint.clone());
    let handle = LiveScanHandle::start(cfg).unwrap();
    let mut resumed = false;
    for ev in &handle.receiver {
        if let ScanUpdate::Log(msg) = &ev
            && msg.starts_with("Resumed crawl from checkpoint")
        {
            resumed = true;
        }
        if matches!(ev, ScanUpdate::Done(_)) {
            break;
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert!(resumed, "crawl must log the checkpoint resume");
    assert!(
        hit_d.load(Ordering::Acquire),
        "pending /d must be re-requested"
    );
    let _ = fs::remove_file(&checkpoint);
}

#[test]
fn pure_rust_crawler_discovers_links_forms_and_finds_passive_plus_active_issues() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let target = first.split_whitespace().nth(1).unwrap_or("/");

            let (status, ctype, body) = if target == "/" {
                (
                    "200 OK",
                    "text/html",
                    r#"<html><body><a href="/search?q=hello">Search</a><form action="/login" method="GET"><input name="next" value="/home"></form></body></html>"#.to_owned(),
                )
            } else if target.starts_with("/search") {
                if target.contains("kibov7x") {
                    (
                        "200 OK",
                        "text/html",
                        "<html>Results: kibov7x<'\"</html>".to_owned(),
                    )
                } else if target.contains("%27") || target.contains('\'') {
                    (
                        "500 Internal Server Error",
                        "text/html",
                        "You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version".to_owned(),
                    )
                } else {
                    (
                        "200 OK",
                        "text/html",
                        "<html>Clean search</html>".to_owned(),
                    )
                }
            } else if target.starts_with("/login")
                && target.contains("kibo-redirect.invalid")
            {
                ("302 Found", "text/html", "Redirecting".to_owned())
            } else if target.starts_with("/robots.txt") || target.starts_with("/sitemap.xml") {
                ("404 Not Found", "text/plain", "not found".to_owned())
            } else {
                ("200 OK", "text/html", "<html>OK</html>".to_owned())
            };

            let extra = if status.starts_with("302") {
                format!("Location: {REDIRECT_TARGET}\r\n")
            } else {
                String::new()
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let mut cfg =
        LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlAndAudit);
    cfg.poll_interval = Duration::from_millis(5);
    let handle = LiveScanHandle::start(cfg).unwrap();

    let mut entries = Vec::new();
    let mut issues = Vec::new();
    let mut final_phase = None;
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Entries(batch) => entries.extend(batch),
            ScanUpdate::Issues(batch) => issues.extend(batch),
            ScanUpdate::Done(phase) => {
                final_phase = Some(phase);
                break;
            }
            _ => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert_eq!(final_phase, Some(ScanPhase::Finished));
    assert!(entries.iter().any(|e| e.url.path() == "/search"));
    assert!(entries.iter().any(|e| e.url.path() == "/login"));
    assert!(
        issues
            .iter()
            .any(|i| i.details().title == "Cross-site scripting (reflected)"
                && i.source() == "Rust active scan")
    );
    assert!(
        issues.iter().any(
            |i| i.details().title == "SQL injection (error-based)" && i.details().cwe == 89
        )
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title == "Open redirection" && i.details().cwe == 601)
    );
    assert!(issues.iter().any(|i| i.source() == "Rust passive audit"));
}

#[test]
fn sensitive_file_probe_and_fingerprinter_report_exposure_and_technologies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let target = first.split_whitespace().nth(1).unwrap_or("/");

            let (status, ctype, body) = if target == "/" {
                (
                    "200 OK",
                    "text/html",
                    r#"<html><head><meta name="generator" content="WordPress 6.4"></head>
<body><a href="/about">About</a><!-- admin: ops@corp.example --></body></html>"#
                        .to_owned(),
                )
            } else if target == "/.env" {
                (
                    "200 OK",
                    "text/plain",
                    "APP_KEY=live_secret_value\nDB_HOST=internal.db\nDB_PASSWORD=hunter2\n".to_owned(),
                )
            } else {
                ("404 Not Found", "text/plain", "not found".to_owned())
            };

            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let mut cfg =
        LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlAndAudit);
    cfg.poll_interval = Duration::from_millis(5);
    let handle = LiveScanHandle::start(cfg).unwrap();

    let mut entries = Vec::new();
    let mut issues = Vec::new();
    let mut final_phase = None;
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Entries(batch) => entries.extend(batch),
            ScanUpdate::Issues(batch) => issues.extend(batch),
            ScanUpdate::Done(phase) => {
                final_phase = Some(phase);
                break;
            }
            _ => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert_eq!(final_phase, Some(ScanPhase::Finished));

    // Sensitive-file probe: /.env returned real assignments -> High finding;
    // every other probed path 404s and stays silent.
    assert!(
        entries.iter().any(|e| e.url.path() == "/.env"),
        "the probe must have requested /.env"
    );
    let env_issue = issues.iter().find(|i| i.details().title.contains(".env"));
    assert!(
        env_issue.is_some(),
        "no .env exposure issue among: {:?}",
        issues
            .iter()
            .map(|i| i.details().title.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(env_issue.unwrap().details().severity, Severity::High);
    assert_eq!(env_issue.unwrap().details().cwe, 538);
    assert!(
        !issues.iter().any(|i| i.details().title.contains("backup.zip")),
        "404 paths must stay silent"
    );

    // Fingerprinter: generator meta -> WordPress; comment email -> passive finding.
    assert!(
        issues
            .iter()
            .any(|i| i.source() == "Rust fingerprinter"
                && i.details().title == "Technology detected: WordPress 6.4")
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title.contains("Email address"))
    );
}

#[test]
fn kibo_proxy_cookies_unlock_authenticated_crawl_and_skip_logout() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let hit_logout = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let logout_flag = Arc::clone(&hit_logout);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let target = first.split_whitespace().nth(1).unwrap_or("/");
            let authed = req.lines().any(|l| {
                l.to_ascii_lowercase().starts_with("cookie:")
                    && l.contains("sid=browser_real_42")
            });
            if target.starts_with("/logout") {
                logout_flag.store(true, Ordering::Release);
            }

            let (status, ctype, body) = if !authed {
                (
                    "401 Unauthorized",
                    "text/plain",
                    "Login required".to_owned(),
                )
            } else if target == "/" {
                (
                    "200 OK",
                    "text/html",
                    r#"<html><body><a href="/logout">Sign out</a><script>fetch('/api/admin?filter=all');</script></body></html>"#.to_owned(),
                )
            } else if target.starts_with("/api/admin") {
                if target.contains("kibov7x") {
                    (
                        "200 OK",
                        "text/html",
                        "<html>Filter: kibov7x<'\"</html>".to_owned(),
                    )
                } else {
                    ("200 OK", "text/html", "<html>Admin panel</html>".to_owned())
                }
            } else {
                ("404 Not Found", "text/plain", "not found".to_owned())
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let captured = Entry {
        transaction_id: Some("proxy:1".into()),
        tool: Some("Proxy".into()),
        http_encoding: [PayloadEncoding::Utf8, PayloadEncoding::Utf8],
        original_http_encoding: None,
        response_bytes: None,
        server_ip: None,
        listener_port: Some(8080),
        edited: None,
        time: String::new(),
        duration_ms: None,
        method: "GET".into(),
        url: Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
        status: 200,
        request: format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: sid=browser_real_42\r\n\r\n"
        ),
        response: "HTTP/1.1 200 OK\r\nSet-Cookie: prefs=dark; Path=/\r\n\r\nhi".into(),
        original_request: None,
        original_response: None,
        annotation: None,
        highlight: None,
        frames: Vec::new(),
    };

    let store = seed_cookie_store_from_entries(&[captured]);
    assert!(store.len() >= 2);

    let mut cfg =
        LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlAndAudit);
    cfg.seed_cookies = store;
    cfg.poll_interval = Duration::from_millis(5);

    let handle = LiveScanHandle::start(cfg).unwrap();
    let mut entries = Vec::new();
    let mut issues = Vec::new();
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Entries(batch) => entries.extend(batch),
            ScanUpdate::Issues(batch) => issues.extend(batch),
            ScanUpdate::Done(_) => break,
            _ => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert!(
        !hit_logout.load(Ordering::Acquire),
        "logout link must never be visited"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.url.path() == "/api/admin" && e.status == 200)
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title == "Cross-site scripting (reflected)"
                && i.details().path.starts_with("/api/admin"))
    );
}

#[test]
fn kibo_pathtrie_promotes_high_cardinality_segments() {
    let mut trie = PathTrie::default();
    assert_eq!(
        trie.fingerprint_url("https://app.test/items/123/detail?b=2&a=1"),
        "https://app.test/items/{num}/detail?a&b"
    );
    assert_eq!(
        trie.fingerprint_url("https://app.test/orders/550e8400-e29b-41d4-a716-446655440000"),
        "https://app.test/orders/{uuid}"
    );
    for idx in 0..=PROMOTION_THRESHOLD {
        let url = format!("https://app.test/category/slug-{idx}/detail?tab=1");
        assert!(
            trie.accept(&url),
            "slug-{idx} before collapse should be distinct"
        );
    }
    assert!(
        !trie.accept("https://app.test/category/slug-another/detail?tab=9"),
        "after promotion threshold, new slug collapses into {{param}}"
    );
}

#[test]
fn kibo_crawler_extracts_base_lazy_srcset_js_endpoints_and_smart_forms() {
    let html = r#"<!doctype html>
<html>
<head><base href="https://app.test/v2/"><meta http-equiv="refresh" content="5;url=/notice"></head>
<body>
  <img data-src="/lazy/pic.png" srcset="/img/1x.jpg 1x, /img/2x.jpg 2x">
  <button formaction="submit?step=1">Go</button>
  <a href="/logout">Logout</a>
  <div hx-get="/api/feed">Feed</div>
  <script>fetch('/api/orders?limit=10'); window.open('/dashboard');</script>
  <form action="register" method="POST">
<input name="email" type="email">
<input name="csrf" type="hidden" value="tok_123">
  </form>
  <form action="/logout" method="POST"><input name="do" value="1"></form>
</body>
</html>"#;
    let resp = HttpMessage::new(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nLink: </next>; rel=next\r\n\r\n"
            .to_vec(),
    );
    let doc = extract_from_response("https://app.test/home", &resp, html);
    assert!(doc.urls.contains(&"https://app.test/next".to_owned()));
    assert!(doc.urls.contains(&"https://app.test/notice".to_owned()));
    assert!(
        doc.urls
            .contains(&"https://app.test/lazy/pic.png".to_owned())
    );
    assert!(doc.urls.contains(&"https://app.test/img/2x.jpg".to_owned()));
    assert!(
        doc.urls
            .contains(&"https://app.test/v2/submit?step=1".to_owned())
    );
    assert!(doc.urls.contains(&"https://app.test/api/feed".to_owned()));
    assert!(
        doc.urls
            .contains(&"https://app.test/api/orders?limit=10".to_owned())
    );
    assert!(doc.urls.contains(&"https://app.test/dashboard".to_owned()));
    assert!(is_destructive_logout_url("https://app.test/logout"));

    assert_eq!(doc.forms.len(), 1);
    assert_eq!(doc.forms[0].action_url, "https://app.test/v2/register");
    assert_eq!(doc.forms[0].method, "POST");
    assert!(
        doc.forms[0]
            .params
            .contains(&("email".into(), "crawler@example.org".into()))
    );
    assert!(
        doc.forms[0]
            .params
            .contains(&("csrf".into(), "tok_123".into()))
    );
}

#[test]
fn secret_finder_detects_real_secrets_and_rejects_svg_image_and_base64_false_positives() {
    let html_with_svg_base64_and_real_secrets = r#"
<html>
<body>
  <!-- Inline SVG & Data URIs should never trigger false positives -->
  <svg viewBox="0 0 100 100"><path d="M10 10 L90 90" id="AIzaFakeInsideSvg000000000000000000000"/></svg>
  <img src="data:image/svg+xml;base64,QUl6YVN5Q29vbFNlY3JldEluU3ZnMTIzNDU2Nzg5MDEyMzQ1Njc4OTA="/>
  <script>
// Long opaque base64 asset / SHA1 hash / UUID should NOT trigger false positives:
const bundleData = "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXowMTIzNDU2Nzg5QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXowMTIzNDU2Nzg5QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXowMTIzNDU2Nzg5";
const chunkSha1 = "a94a8fe5ccb19ba61c4c0873d391e987982fbbd3";
const reqUuid = "550e8400-e29b-41d4-a716-446655440000";
const fakeJwt = "eyNotJsonHeader123.eyNotJsonPayload456.signature789";
const placeholder = "api_key = 'your_api_key_placeholder_here'";

// Real secrets SHOULD be detected cleanly:
const gApi = "AIzaSyD4k7pX9qL2mN8vR1tZ5wY3cB6fH0jK2mP";
const stripe = "__STRIPE_TEST__";
const awsKey = "AKIA4X9M2Q7L8P3R5T6W";
const aws_secret_access_key = "k9M2pQ7xL4vN8bR3cT6wZ1yF5hJ0dG9sA2eK4mP8";
const validJwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6Ik9wZW5TdWl0ZSJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
  </script>
</body>
</html>"#;

    let html_with_svg_base64_and_real_secrets = html_with_svg_base64_and_real_secrets
        .replace("__STRIPE_TEST__", concat!("sk_live_", "51H9xYzAbCdEfGhIjKlMnOpQr"));
    let hits = find_secrets_in_text(&html_with_svg_base64_and_real_secrets);
    let rules: Vec<&str> = hits.iter().map(|h| h.rule).collect();

    assert!(rules.contains(&"Google API Key"), "{rules:?}");
    assert!(rules.contains(&"Stripe Live API Key"), "{rules:?}");
    assert!(rules.contains(&"AWS Access Key ID"), "{rules:?}");
    assert!(rules.contains(&"AWS Secret Access Key"), "{rules:?}");
    assert!(rules.contains(&"JSON Web Token"), "{rules:?}");
    assert!(!rules.contains(&"API Key / Secret Assignment"));
    assert!(!rules.contains(&"GCP Service Account Key ID"));
    assert!(!rules.contains(&"GitHub/Social Token Assignment"));
    assert!(hits.iter().all(|h| !h.masked.contains("FakeInsideSvg")));

    // Verify SVG / image Content-Type responses are skipped cleanly:
    let svg_url = Url::parse("https://app.test/assets/logo.svg").unwrap();
    let svc = HttpService::new("app.test", 443, true);
    let req = build_request("GET", &svg_url, None);
    let svg_resp = HttpMessage::new(
        b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\n\r\nAIzaSyD4k7pX9qL2mN8vR1tZ5wY3cB6fH0jK2mP"
            .to_vec(),
    );
    assert!(
        scan_secrets_for_response(
            &svg_url,
            &svc,
            &req,
            &svg_resp,
            "AIzaSyD4k7pX9qL2mN8vR1tZ5wY3cB6fH0jK2mP"
        )
        .is_empty()
    );
}

#[test]
fn native_scan_emits_live_cdp_page_shot_from_debugger_port() {
    use sha1::{Digest, Sha1};
    use std::io::BufRead;

    let http_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let http_port = http_listener.local_addr().unwrap().port();
    let cdp_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cdp_port = cdp_listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_http = Arc::clone(&stop);
    let stop_cdp = Arc::clone(&stop);

    let http_srv = thread::spawn(move || {
        let _ = http_listener.set_nonblocking(true);
        while !stop_http.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = http_listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let body =
                "<html><title>CDP Live</title><body><a href=\"/slow\">next</a></body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            if std::str::from_utf8(&buf)
                .unwrap_or("")
                .starts_with("GET /slow")
            {
                thread::sleep(Duration::from_millis(350));
            }
            let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
        }
    });

    let cdp_srv = thread::spawn(move || {
        let _ = cdp_listener.set_nonblocking(true);
        while !stop_cdp.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = cdp_listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut req = String::new();
                if reader.read_line(&mut req).is_err() {
                    return;
                }
                let mut ws_key = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("sec-websocket-key")
                    {
                        ws_key = v.trim().to_owned();
                    }
                }
                if req.starts_with("GET /json/list") {
                    let body = format!(
                        r#"[{{"id":"tab1","type":"page","url":"http://127.0.0.1:{http_port}/","title":"CDP Live","webSocketDebuggerUrl":"ws://127.0.0.1:{cdp_port}/devtools/page/tab1"}}]"#
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                    return;
                }
                let mut h = Sha1::new();
                h.update(ws_key.as_bytes());
                h.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
                let accept = general_purpose::STANDARD.encode(h.finalize());
                let _ = std::io::Write::write_all(
                    &mut stream,
                    format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                loop {
                    let mut head = [0u8; 2];
                    if std::io::Read::read_exact(&mut reader, &mut head).is_err() {
                        break;
                    }
                    if head[0] & 0x0f == 8 {
                        break;
                    }
                    let mut len = usize::from(head[1] & 0x7f);
                    if len == 126 {
                        let mut ext = [0u8; 2];
                        let _ = std::io::Read::read_exact(&mut reader, &mut ext);
                        len = usize::from(u16::from_be_bytes(ext));
                    }
                    let mut mask = [0u8; 4];
                    if head[1] & 0x80 != 0 {
                        let _ = std::io::Read::read_exact(&mut reader, &mut mask);
                    }
                    let mut payload = vec![0u8; len];
                    if std::io::Read::read_exact(&mut reader, &mut payload).is_err() {
                        break;
                    }
                    if head[1] & 0x80 != 0 {
                        for (i, b) in payload.iter_mut().enumerate() {
                            *b ^= mask[i % 4];
                        }
                    }
                    let cmd: Value = serde_json::from_slice(&payload).unwrap();
                    let id = cmd["id"].as_u64().unwrap();
                    let result = match cmd["method"].as_str().unwrap_or("") {
                        "Page.captureScreenshot" => serde_json::json!({
                            "data": general_purpose::STANDARD.encode(include_bytes!("../../../assets/kibo_16.png"))
                        }),
                        "Page.getLayoutMetrics" => serde_json::json!({
                            "cssLayoutViewport": { "clientWidth": 1280 }
                        }),
                        _ => serde_json::json!({}),
                    };
                    let reply = serde_json::json!({ "id": id, "result": result }).to_string();
                    let bytes = reply.as_bytes();
                    let mut frame = vec![0x81u8];
                    if bytes.len() < 126 {
                        frame.push(bytes.len() as u8);
                    } else {
                        frame.push(126);
                        frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
                    }
                    frame.extend_from_slice(bytes);
                    if std::io::Write::write_all(&mut stream, &frame).is_err() {
                        break;
                    }
                }
            });
        }
    });

    let mut cfg = LiveScanConfig::new(
        format!("http://127.0.0.1:{http_port}/"),
        ScanMode::CrawlOnly,
    );
    cfg.poll_interval = Duration::from_millis(5);
    cfg.cdp_ports = vec![cdp_port];
    let handle = LiveScanHandle::start(cfg).unwrap();

    let mut shots = Vec::new();
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::PageShot(shot) => shots.push(shot),
            ScanUpdate::Done(_) => break,
            _ => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(http_srv.join());
    drop(cdp_srv.join());

    assert!(!shots.is_empty(), "expected live CDP PageShot updates");
    assert_eq!(shots[0].png, include_bytes!("../../../assets/kibo_16.png"));
    assert_eq!(shots[0].title, "CDP Live");
}

#[test]
fn kibo_scanner_maps_severity_confidence_and_flattens_report_instances() {
    use serde_json::json;

    assert_eq!(severity("High"), Severity::High);
    assert_eq!(severity("medium"), Severity::Medium);
    assert_eq!(severity("low"), Severity::Low);
    assert_eq!(severity("informational"), Severity::Information);
    assert_eq!(confidence("User Confirmed"), Confidence::Certain);
    assert_eq!(confidence("Medium"), Confidence::Firm);
    assert_eq!(confidence("Low"), Confidence::Tentative);

    let report = json!({
        "site": [{
            "alerts": [{
                "name": "Reflected XSS",
                "risk": "High",
                "confidence": "High",
                "instances": [
                    {"uri": "https://app.test/search?q=1", "param": "q", "evidence": "<svg>"},
                    {"uri": "https://app.test/search?q=2", "param": "q", "evidence": "<img/>"}
                ]
            }]
        }]
    });
    let flattened = extract_alerts(&report);
    assert_eq!(flattened.len(), 2);

    let msgs = HashMap::new();
    let mut mapper = SavedAlerts::new(&msgs);
    let issue = mapper.map_alert(&flattened[0]).unwrap();
    assert_eq!(issue.details().severity, Severity::High);
    assert_eq!(issue.details().confidence, Confidence::Certain);
    assert_eq!(issue.details().path, "/search?q=1");
}

#[test]
fn live_scan_handle_runs_crawl_and_active_audit_on_dedicated_thread() {
    use std::sync::atomic::AtomicUsize;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let spider_polls = Arc::new(AtomicUsize::new(0));
    let ascan_polls = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let sp = Arc::clone(&spider_polls);
    let ap = Arc::clone(&ascan_polls);
    let stop_srv = Arc::clone(&stop);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("/JSON/core/view/version/") {
                r#"{"version":"2.15.0"}"#.to_owned()
            } else if req.contains("/JSON/context/action/newContext/") {
                r#"{"contextId":"ctx-1"}"#.to_owned()
            } else if req.contains("/JSON/context/action/")
                || req.contains("/JSON/core/action/accessUrl/")
            {
                r#"{"Result":"OK"}"#.to_owned()
            } else if req.contains("/JSON/spider/action/scan/") {
                r#"{"scan":"sp-1"}"#.to_owned()
            } else if req.contains("/JSON/spider/view/status/") {
                let n = sp.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    r#"{"status":"50"}"#.to_owned()
                } else {
                    r#"{"status":"100"}"#.to_owned()
                }
            } else if req.contains("/JSON/spider/view/results/") {
                r#"{"results":["https://app.test/","https://app.test/login"]}"#.to_owned()
            } else if req.contains("/JSON/ascan/action/scan/") {
                r#"{"scan":"as-1"}"#.to_owned()
            } else if req.contains("/JSON/ascan/view/status/") {
                let n = ap.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    r#"{"status":"50"}"#.to_owned()
                } else {
                    r#"{"status":"100"}"#.to_owned()
                }
            } else if req.contains("/JSON/autoupdate/view/installedAddons/") {
                r#"{"installedAddons":[]}"#.to_owned()
            } else if req.contains("/JSON/core/view/alerts/") {
                r#"{"alerts":[{"id":"10","url":"https://app.test/login","name":"SQL Injection","risk":"High","confidence":"Firm","param":"user","evidence":"SQL syntax","cweid":"89","wascid":"19"}]}"#.to_owned()
            } else if req.contains("/JSON/core/view/messages/") {
                if req.contains("start=0") {
                    r#"{"messages":[{"id":"1","requestHeader":"GET https://app.test/login HTTP/1.1\r\nHost: app.test","requestBody":"","responseHeader":"HTTP/1.1 200 OK\r\nContent-Type: text/html","responseBody":"ok"}]}"#.to_owned()
                } else {
                    r#"{"messages":[]}"#.to_owned()
                }
            } else {
                r#"{}"#.to_owned()
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let mut cfg = LiveScanConfig::new("https://app.test/", ScanMode::CrawlAndAudit);
    cfg.engine_url = Some(format!("http://127.0.0.1:{port}"));
    cfg.scope_includes = vec!["https://app\\.test/.*".into()];
    cfg.poll_interval = Duration::from_millis(5);
    cfg.capture_browser_screenshots = false;
    cfg.launch_headless_browser = false;
    let handle = LiveScanHandle::start(cfg).unwrap();

    let mut seen_phases = Vec::new();
    let mut collected_entries = Vec::new();
    let mut collected_issues = Vec::new();
    let mut final_phase = None;
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Progress(p) => seen_phases.push(p.phase),
            ScanUpdate::Entries(entries) => collected_entries.extend(entries),
            ScanUpdate::Issues(issues) => collected_issues.extend(issues),
            ScanUpdate::Done(phase) => {
                final_phase = Some(phase);
                break;
            }
            ScanUpdate::Log(_)
            | ScanUpdate::PageShot(_)
            | ScanUpdate::RuleProgress { .. }
            | ScanUpdate::Paused(_) => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert_eq!(final_phase, Some(ScanPhase::Finished));
    assert!(seen_phases.contains(&ScanPhase::Crawling));
    assert!(seen_phases.contains(&ScanPhase::Auditing));
    assert_eq!(collected_entries.len(), 1);
    assert_eq!(collected_entries[0].url.as_str(), "https://app.test/login");
    assert_eq!(collected_entries[0].status, 200);
    assert_eq!(collected_issues.len(), 1);
    assert_eq!(collected_issues[0].details().title, "SQL Injection");
    assert_eq!(collected_issues[0].details().cwe, 89);
    assert!(
        collected_issues[0].found_by("Scanner crawl")
            || collected_issues[0].found_by("Scanner active scan")
    );
}

#[test]
fn kibo_scanner_config_ssti_crlf_cors_skip_rules_and_seen_elsewhere() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let skipped_hit = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let skip_flag = Arc::clone(&skipped_hit);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let target = first.split_whitespace().nth(1).unwrap_or("/");
            if target.contains("skipme=kibov7x") {
                skip_flag.store(true, Ordering::Release);
            }
            let acao = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("origin:"))
                .and_then(|l| l.split_once(':'))
                .map(|(_, v)| v.trim().to_owned());

            let (extra_hdr, body) = if target.contains("777*777")
                || target.contains("777%2A777")
            {
                (String::new(), "<html>Eval: 603729</html>".to_owned())
            } else if target.contains("X-Kibo-Injected") {
                (
                    "X-Kibo-Injected: 1\r\n".to_owned(),
                    "<html>ok</html>".to_owned(),
                )
            } else if target == "/" {
                (
                    String::new(),
                    r#"<html><body><!-- hidden /secret-admin?name=test&skipme=1 --></body></html>"#.to_owned(),
                )
            } else {
                (String::new(), "<html>ok</html>".to_owned())
            };
            let cors_hdr = acao
                .map(|o| {
                    format!(
                        "Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Credentials: true\r\n"
                    )
                })
                .unwrap_or_default();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nServer: Apache/2.4.58\r\nContent-Type: text/html\r\n{extra_hdr}{cors_hdr}Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let mut opts = Options::default();
    opts.robots = false;
    opts.sitemap = false;
    opts.hidden_links = true;
    opts.skips = Some(vec![Skip {
        parameter: "URL parameter".into(),
        match_type: "Is".into(),
        expression: "skipme".into(),
        all_tests: true,
    }]);
    let scan_cfg = ScanConfig::preset("Deep").with(&opts);
    let mut cfg =
        LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlAndAudit);
    cfg.scan_config = Some(scan_cfg);
    cfg.poll_interval = Duration::from_millis(5);
    let handle = LiveScanHandle::start(cfg).unwrap();

    let mut issues = Vec::new();
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Issues(batch) => issues.extend(batch),
            ScanUpdate::Done(_) => break,
            _ => {}
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert!(
        !skipped_hit.load(Ordering::Acquire),
        "excluded param must not be probed"
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title == "Server-side template injection")
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title == "CRLF / HTTP response header injection")
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title.contains("Cross-origin resource sharing"))
    );
    assert!(
        issues.iter().any(
            |i| i.details().title == "Passive: Server technology version banner disclosure"
        )
    );

    // SeenElsewhere parity assertions:
    let called = HashSet::from(["https://cdn.example".to_owned()]);
    assert!(called_by_scan(
        Some("http://app.example/page"),
        None,
        |s| s == "http://app.example",
        &called,
    ));
    assert!(called_by_scan(
        Some("https://cdn.example/lib.js"),
        None,
        |s| s == "http://app.example",
        &called,
    ));
    assert!(!called_by_scan(
        None,
        None,
        |s| s == "http://app.example",
        &called
    ));
    let refused = HttpMessage::new(
        b"HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\n\r\n(403 Forbidden) Out of AJAX Spider scope"
            .to_vec(),
    );
    assert!(refused_by_engine(&refused));
}
#[test]
fn native_scan_applies_increment_pacing_and_429_throttling_from_resource_pool() {
    use crate::core::resource_pool::{DelayMode, ResourcePool};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let hits = Arc::new(AtomicU64::new(0));
    let hits_srv = Arc::clone(&hits);
    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_flag.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            let n = hits_srv.fetch_add(1, Ordering::Relaxed);
            let mut buf = [0u8; 1024];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let resp = if n == 0 {
                b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\n\r\nwait".as_slice()
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 27\r\n\r\n<html><a href='/next'>n</a>".as_slice()
            };
            let _ = std::io::Write::write_all(&mut stream, resp);
        }
    });

    let mut pool = ResourcePool::new("Throttled");
    pool.limit_concurrent = true;
    pool.set_concurrent(1);
    pool.delay_on = true;
    pool.set_delay_ms(20);
    pool.delay_mode = DelayMode::Increment;
    pool.set_increment_ms(20);
    pool.throttle_on = true;
    pool.throttle_429 = true;

    let mut cfg = LiveScanConfig::new(format!("http://127.0.0.1:{port}/"), ScanMode::CrawlOnly);
    cfg.poll_interval = Duration::from_millis(5);
    cfg.max_concurrency = Some(1);
    cfg.resource_pool = Some(pool);

    let started = Instant::now();
    let handle = LiveScanHandle::start(cfg).unwrap();
    for ev in &handle.receiver {
        if matches!(ev, ScanUpdate::Done(_)) {
            break;
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());
    // Seed page returned 429; even with zero links extracted, pacer waited >= base delay.
    assert!(started.elapsed() >= Duration::from_millis(15));
    assert!(hits.load(Ordering::Acquire) >= 1);
}

#[test]
fn node_key_and_rule_archive_parse_validate_inputs() {
    assert_eq!(
        node_key("https://app.test:8443/p%201?b=2&a=1#frag"),
        "app.test/p%201?a&b"
    );
    let parsed = RuleArchive::parse(
        br#"{"scanners":[{"id":"100","enabled":"true"},{"id":"","enabled":"true"}]}"#,
    )
    .unwrap();
    assert_eq!(parsed.rows.len(), 1);
    assert_eq!(parsed.skipped.len(), 1);
}

#[test]
fn kibo_scan_api_client_streams_live_alerts_through_alert_feed() {
    use crate::engine::alert_feed::AlertFeed;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = thread::spawn(move || {
        for _ in 0..4 {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = conn.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("installedAddons") {
                r#"{"installedAddons":[{"id":"kibogate","version":"4.0.0"}]}"#
            } else if req.contains("alertIds") {
                r#"{"ids":"0,1","last":"1","top":"1"}"#
            } else if req.contains("id=0") {
                r#"{"alert":{"id":"0","url":"http://app.test/a","name":"XSS"}}"#
            } else {
                r#"{"alert":{"id":"1","url":"http://other.test/b","name":"CSRF"}}"#
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let client = KiboScanApiClient::new(&format!("http://127.0.0.1:{port}"), "k").unwrap();
    let mut feed = AlertFeed::new("http://app.test");
    let alerts = feed.next(&client).unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0]["name"], "XSS");
    drop(srv.join());
}

#[test]
fn kibo_scan_engine_parses_manifest_and_rejects_malformed_archives() {
    let xml = r#"<zapaddon><version>1</version><dependencies><addons><addon><id>commonlib</id></addon></addons></dependencies><ascanrules><ascanrule>A</ascanrule></ascanrules><pscanrules><pscanrule>P</pscanrule></pscanrules></zapaddon>"#;
    let m = Manifest::parse(xml).unwrap();
    assert!(m.dependencies.contains("commonlib"));
    assert_eq!(m.active, 1);
    assert_eq!(m.passive, 1);

    let dir = tempfile::tempdir().unwrap();
    let bad_zip = dir.path().join("broken-release-1.kibo-addon");
    std::fs::write(&bad_zip, b"not a zip archive").unwrap();
    assert!(Manifest::read(&bad_zip).is_err());

    let engine = KiboScanEngine::locate(dir.path(), dir.path(), Some("2.15.0".into()));
    assert!(engine.available());
    assert_eq!(engine.describe(), "Kibo engine 2.15.0");
}

#[test]
fn engine_key_helpers_match_engine_key_test_contract() {
    let a = new_api_key().unwrap();
    let b = new_api_key().unwrap();
    assert_eq!(a.len(), 32);
    assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    assert_ne!(a, b);

    let dir = tempfile::tempdir().unwrap();
    let fixed = "00112233445566778899aabbccddeeff";
    let key_path = write_key_file(dir.path(), fixed).unwrap();
    assert_eq!(
        fs::read_to_string(&key_path).unwrap(),
        format!("api.key={fixed}\n")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn mock_adapter_start_then_fail_closes_twice_and_releases_once() {
    let adapter = MockEngineAdapter::new(MockBehavior::StartThenFail(
        "simulated engine crash after launch".into(),
    ));
    let mut session = EngineSession::new();
    session.read_status(&adapter);
    assert!(session.diagnostics().available);

    session.start(&adapter);
    assert_eq!(adapter.starts.load(Ordering::SeqCst), 1);
    assert_eq!(adapter.releases.load(Ordering::SeqCst), 0);
    assert_eq!(
        session.failure_reason(),
        Some("simulated engine crash after launch")
    );

    assert_eq!(session.close(), 1);
    assert_eq!(session.close(), 1);
    assert_eq!(adapter.releases.load(Ordering::SeqCst), 1);
    assert_eq!(
        session.failure_reason(),
        Some("simulated engine crash after launch")
    );
    drop(session);
    assert_eq!(adapter.releases.load(Ordering::SeqCst), 1);

    let empty_adapter = MockEngineAdapter::new(MockBehavior::Empty("no bundle".into()));
    let mut s2 = EngineSession::new();
    s2.read_status(&empty_adapter);
    assert!(matches!(
        s2.diagnostics().state,
        EngineLifecycleState::Empty(_)
    ));

    let err_adapter =
        MockEngineAdapter::new(MockBehavior::ProbeError("permission denied".into()));
    s2.read_status(&err_adapter);
    assert_eq!(s2.failure_reason(), Some("permission denied"));

    let real = RealEngineAdapter::new(None, String::new());
    let mut s_real = EngineSession::new();
    s_real.read_status(&real);
    assert!(s_real.diagnostics().available);
    assert_eq!(s_real.diagnostics().version, "rust_scanner");
}

#[test]
fn native_active_scan_emits_rule_progress_pause_state_and_preserves_session_cookies() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let saw_session_cookie_with_probe = Arc::new(AtomicBool::new(false));
    let probe_cookie_flag = Arc::clone(&saw_session_cookie_with_probe);

    let srv = thread::spawn(move || {
        drop(listener.set_nonblocking(true));
        let mut req_idx = 0usize;
        while !stop_srv.load(Ordering::Acquire) {
            let Ok((mut conn, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            drop(conn.set_nonblocking(false));
            let mut buf = [0u8; 4096];
            let n = conn.read(&mut buf).unwrap_or(0);
            if req_idx == 0 {
                thread::sleep(Duration::from_millis(40));
            }
            req_idx += 1;
            let req = String::from_utf8_lossy(&buf[..n]);
            let cookie_line = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                .unwrap_or("");
            if cookie_line.contains("keep=stay123") && cookie_line.contains("probe_tok=") {
                probe_cookie_flag.store(true, Ordering::Release);
            }
            let reply = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 28\r\n\r\n<html><body>ok</body></html>";
            let _ = conn.write_all(reply.as_bytes());
        }
    });

    let store = Arc::new(CookieStore::default());
    let svc =
        service_from_url(&Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap()).unwrap();
    let mut keep_c = Cookie::new("keep", "stay123", svc.host(), "/", false, 0);
    keep_c.host_only = true;
    store.set(keep_c);
    let mut probe_c = Cookie::new("probe_tok", "orig", svc.host(), "/", false, 0);
    probe_c.host_only = true;
    store.set(probe_c);

    let opts = Options::default();
    let base_cfg = ScanConfig::preset("Standard").with(&opts);
    let mut dials = base_cfg.dials();
    dials.injectable_mask = INJECT_QUERY | INJECT_COOKIE;
    let scan_cfg = base_cfg.with_dials(&dials);
    let mut cfg = LiveScanConfig::new(
        format!("http://127.0.0.1:{port}/?q=1"),
        ScanMode::ActiveAuditOnly,
    );
    cfg.seed_cookies = store;
    cfg.scan_config = Some(scan_cfg);
    cfg.poll_interval = Duration::from_millis(5);

    let handle = LiveScanHandle::start(cfg).unwrap();
    let run_id = handle.run_id();
    handle.set_paused(true);

    let mut saw_paused = false;
    let mut saw_resumed = false;
    let mut rule_snapshots = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match handle.receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(ScanUpdate::Paused(true)) => {
                saw_paused = true;
                handle.set_paused(false);
            }
            Ok(ScanUpdate::Paused(false)) => saw_resumed = true,
            Ok(ScanUpdate::RuleProgress { run_id: rid, saved }) => {
                assert_eq!(rid, run_id);
                rule_snapshots.push(saved);
            }
            Ok(ScanUpdate::Done(_)) => break,
            Ok(_) => {}
            Err(_) if saw_paused && !handle.is_paused() => continue,
            Err(_) => continue,
        }
    }
    handle.join();
    stop.store(true, Ordering::Release);
    drop(srv.join());

    assert!(saw_paused, "worker should confirm PauseState entry");
    assert!(saw_resumed, "worker should confirm resume transition");
    assert!(
        !rule_snapshots.is_empty(),
        "native active scan must emit cumulative RuleProgress snapshots"
    );
    let final_saved = rule_snapshots.last().unwrap();
    let mut parsed = crate::core::rule_progress::RuleProgress::default();
    parsed.load(final_saved);
    assert!(parsed.known());
    let [total, done] = parsed.totals();
    assert!(total >= 1 && done >= 1);
    assert!(
        saw_session_cookie_with_probe.load(Ordering::Acquire),
        "Cookie preservation must send non-mutated session cookie alongside mutated probe cookie"
    );
}

#[test]
fn https_active_and_passive_scan_survive_tls_peer_close_without_close_notify() {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};
    use tokio_rustls::rustls::{
        ServerConfig, ServerConnection, StreamOwned,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    };

    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let server_cfg = Arc::new(
        ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.der().to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .unwrap(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((tcp, _)) => {
                    let _ = tcp.set_nonblocking(false);
                    let _ = tcp.set_read_timeout(Some(Duration::from_secs(3)));
                    let _ = tcp.set_write_timeout(Some(Duration::from_secs(3)));
                    let conn = ServerConnection::new(Arc::clone(&server_cfg)).unwrap();
                    let mut tls = StreamOwned::new(conn, tcp);
                    let mut buf = [0u8; 4096];
                    let n = tls.read(&mut buf).unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req_str.lines().next().unwrap_or("");
                    let target = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let body = if let Some((_, query)) = target.split_once('?') {
                        let val = url::form_urlencoded::parse(query.as_bytes())
                            .find(|(k, _)| k == "q")
                            .map(|(_, v)| v.into_owned())
                            .unwrap_or_default();
                        format!("<html><body>Search result: {val}</body></html>")
                    } else if target.starts_with("/comment") {
                        let raw_body =
                            req_str.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
                        let val = url::form_urlencoded::parse(raw_body.as_bytes())
                            .find(|(k, _)| k == "msg")
                            .map(|(_, v)| v.into_owned())
                            .unwrap_or_default();
                        format!("<html><body>Posted: {val}</body></html>")
                    } else {
                        // Seed page with link, HTML form, and non-placeholder API key.
                        "<html><body>\
                         <a href=\"/search?q=hello\">Search</a>\
                         <form method=\"POST\" action=\"/comment\"><input name=\"msg\" value=\"hi\"></form>\
                         <script>const k = \"AIzaSyD9xK2mP7qR4tV8wZ1cF5hJ3nL6bN0pQ2s\";</script>\
                         </body></html>"
                            .to_owned()
                    };
                    // Omit Content-Length on some responses and ALWAYS drop without close_notify.
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nServer: nginx/1.24.0\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n{body}"
                    );
                    let _ = tls.write_all(resp.as_bytes());
                    let _ = tls.flush();
                    let _ = tls.sock.shutdown(Shutdown::Both);
                    drop(tls);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    // 1. CrawlAndAudit over HTTPS without close_notify.
    let mut cfg = LiveScanConfig::new(
        format!("https://127.0.0.1:{port}/"),
        ScanMode::CrawlAndAudit,
    );
    cfg.poll_interval = Duration::from_millis(5);
    let handle = LiveScanHandle::start(cfg).unwrap();
    let mut issues = Vec::new();
    let mut logs = Vec::new();
    let mut final_phase = None;
    for ev in &handle.receiver {
        match ev {
            ScanUpdate::Issues(batch) => issues.extend(batch),
            ScanUpdate::Log(line) => logs.push(line),
            ScanUpdate::Done(phase) => {
                final_phase = Some(phase);
                break;
            }
            _ => {}
        }
    }
    handle.join();
    assert_eq!(final_phase, Some(ScanPhase::Finished));
    assert!(
        !logs.iter().any(|l| l.contains("close_notify")),
        "HTTPS scan must not fail with close_notify errors: {logs:?}"
    );
    assert!(
        issues
            .iter()
            .any(|i| i.details().title.contains("Passive:")),
        "expected passive findings over HTTPS, got: {:?}",
        issues
            .iter()
            .map(|i| i.details().title.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        issues.iter().any(|i| i
            .details()
            .title
            .contains("Cross-site scripting (reflected)")),
        "expected active Cross-site scripting (reflected) finding over HTTPS, got: {:?}",
        issues
            .iter()
            .map(|i| i.details().title.as_str())
            .collect::<Vec<_>>()
    );

    // 2. ActiveAuditOnly over HTTPS on seed page with HTML <form> (no URL query params).
    let mut active_cfg = LiveScanConfig::new(
        format!("https://127.0.0.1:{port}/"),
        ScanMode::ActiveAuditOnly,
    );
    active_cfg.poll_interval = Duration::from_millis(5);
    let handle2 = LiveScanHandle::start(active_cfg).unwrap();
    let mut issues2 = Vec::new();
    let mut logs2 = Vec::new();
    let mut final_phase2 = None;
    for ev in &handle2.receiver {
        match ev {
            ScanUpdate::Issues(batch) => issues2.extend(batch),
            ScanUpdate::Log(line) => logs2.push(line),
            ScanUpdate::Done(phase) => {
                final_phase2 = Some(phase);
                break;
            }
            _ => {}
        }
    }
    handle2.join();
    stop.store(true, Ordering::Release);
    let _ = srv.join();

    assert_eq!(final_phase2, Some(ScanPhase::Finished));
    assert!(
        !logs2.iter().any(|l| l.contains("close_notify")),
        "ActiveAuditOnly over HTTPS must not fail with close_notify: {logs2:?}"
    );
    assert!(
        issues2.iter().any(|i| i
            .details()
            .title
            .contains("Cross-site scripting (reflected)")),
        "ActiveAuditOnly must extract seed page forms and detect XSS over HTTPS, got: {:?}",
        issues2
            .iter()
            .map(|i| i.details().title.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn passive_audit_entry_scans_gzip_headers_cors_and_secrets_without_svg_false_positives() {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(b"<html><body>const apiKey = \"AIzaSyD9xK2mP7qR4tV8wZ1cF5hJ3nL6bN0pQ2s\";</body></html>")
        .unwrap();
    let compressed = gz.finish().unwrap();
    let mut raw_resp = b"HTTP/1.1 200 OK\r\nServer: Apache/2.4.58\r\nContent-Type: text/html\r\nContent-Encoding: gzip\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\n\r\n".to_vec();
    raw_resp.extend_from_slice(&compressed);

    let mut seq = 0u64;
    let req =
        HttpMessage::new(b"GET /dashboard HTTP/1.1\r\nHost: app.example\r\n\r\n".to_vec());
    let resp = HttpMessage::new(raw_resp);
    let entry = make_entry(
        &mut seq,
        1,
        "Proxy",
        &req,
        &resp,
        "https://app.example/dashboard",
        "127.0.0.1",
        1.0,
    )
    .expect("build gzip entry");
    let findings = passive_audit_entry(&entry);
    let titles: Vec<&str> = findings
        .iter()
        .map(|i| i.details().title.as_str())
        .collect();
    assert!(
        titles.iter().any(|t| t.contains("Permissive CORS")),
        "missing CORS finding: {titles:?}"
    );
    assert!(
        titles
            .iter()
            .any(|t| t.contains("Server technology version")),
        "missing banner finding: {titles:?}"
    );
    assert!(
        titles.iter().any(|t| t.contains("SecretFinder:")),
        "missing SecretFinder finding on gzip-decoded body: {titles:?}"
    );

    let svg_req =
        HttpMessage::new(b"GET /icon.svg HTTP/1.1\r\nHost: app.example\r\n\r\n".to_vec());
    let svg_resp = HttpMessage::new(
        b"HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\n\r\n<svg>AIzaSyD9xK2mP7qR4tV8wZ1cF5hJ3nL6bN0pQ2s</svg>"
            .to_vec(),
    );
    let svg_entry = make_entry(
        &mut seq,
        1,
        "Proxy",
        &svg_req,
        &svg_resp,
        "https://app.example/icon.svg",
        "127.0.0.1",
        1.0,
    )
    .expect("build svg entry");
    let svg_findings = passive_audit_entry(&svg_entry);
    assert!(
        !svg_findings
            .iter()
            .any(|i| i.details().title.contains("SecretFinder")),
        "SVG image asset must not trigger SecretFinder false positives"
    );
}

#[test]
fn passive_audit_handles_large_js_tail_binary_upload_evidence_utf8_and_request_checks() {
    let mut seq = 0u64;

    // 1. 2.2 MiB JS bundle with sourceMappingURL at the very last line.
    let mut big_js = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\n\r\n",
    );
    big_js.push_str(&"var x = 1;\n".repeat(210_000)); // ~2.3 MiB
    big_js.push_str("//# sourceMappingURL=bundle.min.js.map\n");
    let js_entry = make_entry(
        &mut seq,
        1,
        "Proxy",
        &HttpMessage::new(b"GET /static/bundle.js HTTP/1.1\r\nHost: app.example\r\n\r\n".to_vec()),
        &HttpMessage::new(big_js.into_bytes()),
        "https://app.example/static/bundle.js",
        "127.0.0.1",
        1.0,
    )
    .expect("build big js entry");
    let js_issues = passive_audit_entry(&js_entry);
    let js_titles: Vec<&str> = js_issues.iter().map(|i| i.details().title.as_str()).collect();
    assert!(
        js_titles.iter().any(|t| t.to_ascii_lowercase().contains("source map")),
        "expected sourceMappingURL at tail of >2MiB JS bundle to be detected: {js_titles:?}"
    );

    // 2. Binary POST upload (Base64-encoded by make_entry) + request-side checks + evidence compaction.
    let mut raw_req = b"POST /upload?api_key=supersecret123 HTTP/1.1\r\nHost: app.example\r\nAuthorization: Bearer tok_123\r\nContent-Type: image/png\r\nContent-Length: 100000\r\n\r\n".to_vec();
    raw_req.extend(vec![0x89u8; 100_000]);
    let upload_entry = make_entry(
        &mut seq,
        2,
        "Proxy",
        &HttpMessage::new(raw_req),
        &HttpMessage::new(
            b"HTTP/1.1 200 OK\r\nServer: nginx/1.25.0\r\nContent-Type: text/html\r\n\r\n<html>ok</html>".to_vec(),
        ),
        "http://app.example/upload?api_key=supersecret123",
        "127.0.0.1",
        1.0,
    )
    .expect("build upload entry");
    let upload_issues = passive_audit_entry(&upload_entry);
    let upload_titles: Vec<&str> = upload_issues.iter().map(|i| i.details().title.as_str()).collect();
    assert!(
        upload_titles.iter().any(|t| t.contains("Sensitive parameter in URL")),
        "missing sensitive query finding: {upload_titles:?}"
    );
    assert!(
        upload_titles.iter().any(|t| t.contains("unencrypted HTTP")),
        "missing cleartext HTTP creds finding: {upload_titles:?}"
    );
    for issue in &upload_issues {
        if let Some(req) = &issue.details().request {
            assert!(
                req.raw().len() < 4096,
                "binary POST upload evidence must be compacted, got {} bytes",
                req.raw().len()
            );
        }
    }

    // 3. UTF-8 multibyte char right at byte 64 after action="http:// must never panic.
    let utf8_html = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<form action=\"http://insecure.example/{}\">ok</form>",
        "a".repeat(25) + "🔥"
    );
    let utf8_entry = make_entry(
        &mut seq,
        3,
        "Proxy",
        &HttpMessage::new(b"GET /form HTTP/1.1\r\nHost: app.example\r\n\r\n".to_vec()),
        &HttpMessage::new(utf8_html.into_bytes()),
        "https://app.example/form",
        "127.0.0.1",
        1.0,
    )
    .expect("build utf8 entry");
    let utf8_issues = passive_audit_entry(&utf8_entry);
    assert!(
        utf8_issues.iter().any(|i| i.details().title.contains("Insecure form submission")),
        "missing insecure form finding"
    );
}
