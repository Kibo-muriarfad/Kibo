//! Native crawl & active audit runner (`NativeRunner`).

use super::*;

pub(super) struct NativeRunner<'a> {
    run_id: u64,
    config: &'a LiveScanConfig,
    scan_cfg: ScanConfig,
    seed: Url,
    scope: ScopeMatcher,
    skip_rules: SkipRuleSet,
    tx: &'a Sender<ScanUpdate>,
    paused: &'a Arc<AtomicBool>,
    cancelled: &'a Arc<AtomicBool>,
    pacer: Arc<PoolPacer>,
    loops: LoopCheck,
    path_trie: PathTrie,
    page_archive: HashMap<String, Page>,
    visited_urls: HashSet<String>,
    seen_nodes: HashSet<String>,
    seen_forms: HashSet<String>,
    forms: Vec<DiscoveredForm>,
    seen_issue_keys: HashSet<String>,
    technologies: std::sync::Mutex<BTreeMap<String, crate::engine::checks::fingerprint::Technology>>,
    skipped_urls: HashMap<&'static str, Vec<String>>,
    issues_found: usize,
    requests_sent: usize,
    probe_errors_logged: usize,
    seq: u64,
    rule_watch: crate::gate::rule_watch::RuleWatch,
    rule_feed: crate::engine::rule_feed::RuleFeed,
    rule_progress: crate::core::rule_progress::RuleProgress,
    rule_rows: Vec<crate::core::rule_progress::Rule>,
    last_rule_version: u64,
    last_rule_emit: Instant,
}

impl<'a> NativeRunner<'a> {
    pub(super) fn new(
        run_id: u64,
        config: &'a LiveScanConfig,
        tx: &'a Sender<ScanUpdate>,
        paused: &'a Arc<AtomicBool>,
        cancelled: &'a Arc<AtomicBool>,
    ) -> Result<Self, String> {
        let seed =
            Url::parse(config.seed_url.trim()).map_err(|e| format!("Invalid target URL: {e}"))?;
        if !matches!(seed.scheme(), "http" | "https") || seed.host_str().is_none() {
            return Err("Target URL must use http:// or https:// with a valid host.".to_owned());
        }
        let scan_cfg = effective_scan_config(config);
        let scope = ScopeMatcher::from_config(&seed, config);
        let skip_rules = SkipRuleSet::from_config(&scope.origin, config, true);
        let pacer = Arc::new(match &config.resource_pool {
            Some(pool) => PoolPacer::from_pool(pool),
            None => PoolPacer::fixed_delay(if config.request_delay_ms > 0 {
                config.request_delay_ms
            } else {
                u64::try_from(scan_cfg.delay_ms().max(0)).unwrap_or(0)
            }),
        });
        Ok(Self {
            run_id,
            config,
            scan_cfg,
            seed,
            scope,
            skip_rules,
            tx,
            paused,
            cancelled,
            pacer,
            loops: LoopCheck::default(),
            path_trie: PathTrie::default(),
            page_archive: HashMap::new(),
            visited_urls: HashSet::new(),
            seen_nodes: HashSet::new(),
            seen_forms: HashSet::new(),
            forms: Vec::new(),
            seen_issue_keys: HashSet::new(),
            technologies: std::sync::Mutex::new(BTreeMap::new()),
            skipped_urls: HashMap::new(),
            issues_found: 0,
            requests_sent: 0,
            probe_errors_logged: 0,
            seq: 0,
            rule_watch: crate::gate::rule_watch::RuleWatch::default(),
            rule_feed: crate::engine::rule_feed::RuleFeed::default(),
            rule_progress: crate::core::rule_progress::RuleProgress::default(),
            rule_rows: Vec::new(),
            last_rule_version: 0,
            last_rule_emit: Instant::now(),
        })
    }

    fn init_active_rules(&mut self, strength: &str) {
        const RULES: [(i32, &str); 7] = [
            (40012, "Reflected XSS"),
            (40018, "SQL Injection"),
            (6, "Path Traversal"),
            (20019, "Open Redirect"),
            (90035, "Server Side Template Injection"),
            (40003, "CRLF Injection"),
            (40040, "Cross-Origin Resource Sharing"),
        ];
        let ssti_enabled = strength.eq_ignore_ascii_case("MEDIUM")
            || strength.eq_ignore_ascii_case("HIGH")
            || strength.eq_ignore_ascii_case("INSANE");
        self.rule_rows = RULES
            .into_iter()
            .map(|(id, name)| crate::core::rule_progress::Rule {
                site: self.scope.origin.clone(),
                id,
                name: name.to_owned(),
                per_site: false,
                state: 'P',
                skipped: id == 90035 && !ssti_enabled,
                missed: false,
            })
            .collect();
        self.rule_progress.rules(self.rule_rows.clone());
    }

    fn record_rule_step(&mut self, rule_id: i32, rule_name: &str, url: &str) {
        if let Some(row) = self.rule_rows.iter_mut().find(|r| r.id == rule_id)
            && row.state == 'P'
        {
            row.state = 'R';
        }
        self.rule_watch
            .host_progress(&format!("{rule_name}: {url}"));
        let (next, names, addrs) = self.rule_feed.cursor();
        let batch = self
            .rule_watch
            .steps
            .after(next as i32, names as i32, addrs as i32, 256);
        let page = crate::engine::rule_feed::RuleSteps {
            names: (!batch.names.is_empty()).then_some(batch.names),
            addresses: (!batch.addresses.is_empty()).then_some(batch.addresses),
            steps: (!batch.steps.is_empty()).then_some(batch.steps),
            rules: None,
            next: batch.next,
            more: batch.more,
        };
        let _ = self.rule_feed.take_checked(&page, &mut self.rule_progress);
        self.flush_rule_progress(false);
    }

    fn flush_rule_progress(&mut self, complete: bool) {
        if complete {
            for row in &mut self.rule_rows {
                if row.state == 'R' {
                    row.state = 'C';
                } else if row.state == 'P' {
                    row.skipped = true;
                }
            }
        }
        if !self.rule_rows.is_empty() {
            self.rule_progress.rules(self.rule_rows.clone());
        }
        let version = self.rule_progress.version();
        if (complete || self.last_rule_emit.elapsed() >= Duration::from_millis(250))
            && (version != self.last_rule_version || complete)
            && self.rule_progress.known()
        {
            self.last_rule_version = version;
            self.last_rule_emit = Instant::now();
            let _ = self.tx.send(ScanUpdate::RuleProgress {
                run_id: self.run_id,
                saved: self.rule_progress.save(),
            });
        }
    }

    fn emit_progress(&self, phase: ScanPhase, percent: u8, message: impl Into<String>) {
        let _ = self.tx.send(ScanUpdate::Progress(ScanProgress {
            phase,
            percent,
            urls_found: self.visited_urls.len(),
            issues_found: self.issues_found,
            message: message.into(),
        }));
    }

    fn log(&self, msg: impl Into<String>) {
        let _ = self.tx.send(ScanUpdate::Log(msg.into()));
    }

    fn user_agent(&self) -> &str {
        let custom = self.scan_cfg.options().user_agent;
        if custom.trim().is_empty() {
            USER_AGENT
        } else {
            // Lifetime tied to self via Box::leak avoided; resolve per request via helper.
            USER_AGENT
        }
    }

    fn record_skip(&mut self, reason: &'static str, url: &str) {
        let list = self.skipped_urls.entry(reason).or_default();
        if !list.iter().any(|u| u == url) {
            list.push(url.to_owned());
        }
    }

    fn report_skipped(&self) {
        const LISTED: usize = 100;
        let total: usize = self.skipped_urls.values().map(Vec::len).sum();
        if total == 0 {
            return;
        }
        let mut counts: Vec<String> = self
            .skipped_urls
            .iter()
            .map(|(why, urls)| format!("{} {why}", urls.len()))
            .collect();
        counts.sort();
        self.log(format!(
            "Skipped {total} URL(s) under this scan's rules: {}.",
            counts.join(", ")
        ));
        for (why, urls) in &self.skipped_urls {
            for (idx, u) in urls.iter().enumerate() {
                if idx >= LISTED {
                    self.log(format!("Skipped ({why}): {} more", urls.len() - LISTED));
                    break;
                }
                self.log(format!("Skipped ({why}): {u}"));
            }
        }
    }

    fn wait_if_paused(&self, phase: ScanPhase, percent: u8) -> bool {
        let mut notified = false;
        while self.paused.load(Ordering::Acquire) {
            if self.cancelled.load(Ordering::Acquire) {
                return false;
            }
            if !notified {
                let _ = self.tx.send(ScanUpdate::Paused(true));
                self.emit_progress(phase, percent, format!("{} (Paused)", phase.label()));
                notified = true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if notified && !self.cancelled.load(Ordering::Acquire) {
            let _ = self.tx.send(ScanUpdate::Paused(false));
        }
        !self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn execute(&mut self) {
        let _ = self.user_agent();
        let initial_cookies = self.config.seed_cookies.len();
        self.log(format!(
            "Starting built-in Rust {} [{}] for {} ({initial_cookies} proxy/browser cookie(s) loaded)",
            self.config.mode.label(),
            self.scan_cfg.name,
            self.seed
        ));

        self.absorb_seed_entries();

        if matches!(
            self.config.mode,
            ScanMode::CrawlOnly | ScanMode::CrawlAndAudit
        ) {
            self.run_crawl();
            self.discover_api_definitions();
            self.report_skipped();
        } else {
            // ActiveAuditOnly: inspect seed page once to gather forms/links and headers.
            let seed_url = canonical_url(&self.seed);
            self.visited_urls.insert(seed_url.clone());
            self.seen_nodes.insert(node_key(&seed_url));
            if let Some((resp, body_text, final_str)) =
                self.crawl_single_page(&seed_url, "Rust active scan")
            {
                let extracted = extract_from_response_with_options(
                    &final_str,
                    &resp,
                    &body_text,
                    self.scan_cfg.options().hidden_links,
                );
                for form in extracted.forms {
                    if !self.scope.allows(&form.action_url) {
                        continue;
                    }
                    let key = format!(
                        "{} {} {:?}",
                        form.method,
                        form.action_url,
                        form.params.iter().map(|(k, _)| k).collect::<Vec<_>>()
                    );
                    if self.seen_forms.insert(key) {
                        self.forms.push(form);
                    }
                }
            }
            self.discover_api_definitions();
        }

        if self.cancelled.load(Ordering::Acquire) {
            emit_done(
                self.tx,
                ScanPhase::Cancelled,
                0,
                self.visited_urls.len(),
                self.issues_found,
                "Scan cancelled.".to_owned(),
            );
            return;
        }

        if matches!(
            self.config.mode,
            ScanMode::CrawlAndAudit | ScanMode::ActiveAuditOnly
        ) {
            self.run_sensitive_file_probe();
            self.run_active_audit();
        }

        let phase = if self.cancelled.load(Ordering::Acquire) {
            ScanPhase::Cancelled
        } else {
            ScanPhase::Finished
        };
        let summary = if phase == ScanPhase::Cancelled {
            "Scan cancelled.".to_owned()
        } else {
            format!(
                "Completed: {} URL(s) crawled, {} finding(s)",
                self.visited_urls.len(),
                self.issues_found
            )
        };
        emit_done(
            self.tx,
            phase,
            if phase == ScanPhase::Finished { 100 } else { 0 },
            self.visited_urls.len(),
            self.issues_found,
            summary,
        );
    }

    fn absorb_seed_entries(&mut self) {
        let opts = self.scan_cfg.options();
        for entry in &self.config.seed_entries {
            let u = canonical_url(&entry.url);
            if !self.scope.allows(&u) {
                continue;
            }
            self.seen_nodes.insert(node_key(&u));
            self.visited_urls.insert(u.clone());
            if !entry.response.is_empty() {
                let resp = HttpMessage::new(entry.response.as_bytes().to_vec());
                let body = String::from_utf8_lossy(resp.body()).into_owned();
                let extracted =
                    extract_from_response_with_options(&u, &resp, &body, opts.hidden_links);
                if self.scan_cfg.submit_forms() {
                    for form in extracted.forms {
                        if self.scope.allows(&form.action_url) {
                            let key = format!(
                                "{} {} {:?}",
                                form.method,
                                form.action_url,
                                form.params.iter().map(|(k, _)| k).collect::<Vec<_>>()
                            );
                            if self.seen_forms.insert(key) {
                                self.forms.push(form);
                            }
                        }
                    }
                }
            }
        }
    }

    fn run_crawl(&mut self) {
        struct QueueState {
            queue: CrawlQueue,
            queued: HashSet<String>,
            visited_urls: HashSet<String>,
            seen_nodes: HashSet<String>,
            path_trie: PathTrie,
            loops: LoopCheck,
            page_archive: HashMap<String, Page>,
            seen_forms: HashSet<String>,
            forms: Vec<DiscoveredForm>,
            seen_issue_keys: HashSet<String>,
            technologies: std::sync::Mutex<BTreeMap<String, crate::engine::checks::fingerprint::Technology>>,
            skipped_urls: HashMap<&'static str, Vec<String>>,
            issues_found: usize,
            active_workers: usize,
            cap_logged: bool,
            last_new_loc_at: Instant,
        }

        let opts = self.scan_cfg.options();
        let configured_depth = self.scan_cfg.crawl_depth();
        let max_depth = if configured_depth <= 0 {
            if self.config.scan_config.is_some() {
                usize::MAX
            } else {
                MAX_CRAWL_DEPTH
            }
        } else {
            usize::try_from(configured_depth).unwrap_or(MAX_CRAWL_DEPTH)
        };
        let crawl_duration_min = self.scan_cfg.crawl_duration_min();
        let crawl_deadline = (crawl_duration_min > 0).then(|| {
            Instant::now()
                + Duration::from_secs(u64::try_from(crawl_duration_min).unwrap_or(1) * 60)
        });
        let submit_forms = self.scan_cfg.submit_forms();
        let extract_comments = opts.hidden_links;
        let (conn_timeout, read_timeout) = timeouts_for_secs(opts.crawl_timeout_secs);

        let crawl_engine_kind = self.config.crawl_engine;
        let queue_strategy = self.config.queue_strategy;
        let mut initial_state = QueueState {
            queue: CrawlQueue::new(queue_strategy),
            queued: HashSet::new(),
            visited_urls: std::mem::take(&mut self.visited_urls),
            seen_nodes: std::mem::take(&mut self.seen_nodes),
            path_trie: std::mem::take(&mut self.path_trie),
            loops: std::mem::take(&mut self.loops),
            page_archive: std::mem::take(&mut self.page_archive),
            seen_forms: std::mem::take(&mut self.seen_forms),
            forms: std::mem::take(&mut self.forms),
            seen_issue_keys: std::mem::take(&mut self.seen_issue_keys),
            technologies: std::mem::take(&mut self.technologies),
            skipped_urls: std::mem::take(&mut self.skipped_urls),
            issues_found: self.issues_found,
            active_workers: 0,
            cap_logged: false,
            last_new_loc_at: Instant::now(),
        };

        let seed_str = canonical_url(&self.seed);
        if initial_state.queued.insert(seed_str.clone()) {
            let score = crawl_priority(0, &seed_str);
            initial_state.queue.push(seed_str.clone(), 0, score);
        }
        for u in initial_state.visited_urls.clone() {
            if max_depth > 0 && initial_state.queued.insert(u.clone()) {
                let score = crawl_priority(1, &u);
                initial_state.queue.push(u, 1, score);
            }
        }
        for extra in self.seed_robots_and_sitemap_into(
            &mut initial_state.seen_issue_keys,
            &mut initial_state.issues_found,
        ) {
            if self.scope.allows(&extra) && initial_state.queued.insert(extra.clone()) {
                let score = crawl_priority(1, &extra);
                initial_state.queue.push(extra, 1, score);
            }
        }
        // Crawl checkpoint restore: visited URLs
        // are marked seen and pending requests are queued directly, without a
        // second filtering pass, so a resumed crawl continues where it stopped.
        if let Some(path) = self.config.checkpoint_path.as_deref()
            && path.exists()
        {
            match SeedState::load(path) {
                Ok(state) => {
                    let mut resumed_pending = 0usize;
                    let mut resumed_visited = 0usize;
                    for url in state.visited {
                        if initial_state.visited_urls.insert(url.clone()) {
                            initial_state.seen_nodes.insert(node_key(&url));
                            resumed_visited += 1;
                        }
                    }
                    for pending in state.pending {
                        if pending.depth > max_depth || !self.scope.allows(&pending.url) {
                            continue;
                        }
                        if initial_state.queued.insert(pending.url.clone()) {
                            let score = crawl_priority(pending.depth, &pending.url);
                            initial_state.queue.push(pending.url, pending.depth, score);
                            resumed_pending += 1;
                        }
                    }
                    if resumed_pending + resumed_visited > 0 {
                        self.log(format!(
                            "Resumed crawl from checkpoint {}: {} pending, {} visited URL(s) restored",
                            path.display(),
                            resumed_pending,
                            resumed_visited
                        ));
                    }
                }
                Err(err) => {
                    self.log(format!(
                        "Ignoring unreadable crawl checkpoint {}: {err}",
                        path.display()
                    ));
                }
            }
        }

        let mut cdp_ports = self.config.cdp_ports.clone();
        let mut using_headless = false;
        let ajax_requested =
            crawl_engine_kind == CrawlEngineKind::Headless || self.scan_cfg.ajax_spider();
        let _headless_browser = if crawl_engine_kind != CrawlEngineKind::Standard
            && (self.config.capture_browser_screenshots || ajax_requested)
            && cdp_ports.is_empty()
            && self.config.launch_headless_browser
        {
            match crate::proxy::embedded_browser::HeadlessCdpBrowser::launch(
                None,
                "",
                "about:blank",
                Duration::from_secs(3),
            ) {
                Ok(browser) => {
                    let port = browser.port();
                    cdp_ports.push(port);
                    using_headless = true;
                    self.log(format!(
                        "Live crawl browser preview attached via DevTools on 127.0.0.1:{port}"
                    ));
                    Some(browser)
                }
                Err(err) => {
                    self.log(format!(
                        "Live browser preview unavailable ({err}); continuing HTTP crawl"
                    ));
                    None
                }
            }
        } else {
            None
        };

        let shared_state = Mutex::new(initial_state);
        let wake = Condvar::new();
        let seq = AtomicU64::new(self.seq);
        let requests_sent = AtomicUsize::new(self.requests_sent);
        let scope = &self.scope;
        let skip_rules = &self.skip_rules;
        let config = self.config;
        let opts_ref = &opts;
        let custom_ua = opts.user_agent.trim();
        let tx = self.tx;
        let paused = self.paused;
        let cancelled = self.cancelled;
        let pacer = Arc::clone(&self.pacer);
        let run_id = self.run_id;
        let worker_count = self.config.max_concurrency.map_or_else(
            crate::core::resource_pool::min_worker_threads,
            crate::core::resource_pool::clamp_worker_threads,
        );
        let latest_preview_url: Mutex<Option<String>> = Mutex::new(Some(seed_str.clone()));
        let crawl_done = AtomicBool::new(false);
        let engine_port = cdp_ports.first().copied();

        thread::scope(|s| {
            let mut worker_handles = Vec::with_capacity(worker_count);
            for wid in 0..worker_count {
                let state_ref = &shared_state;
                let wake_ref = &wake;
                let seq_ref = &seq;
                let req_count_ref = &requests_sent;
                let preview_ref = &latest_preview_url;
                let worker_pacer = Arc::clone(&pacer);
                if let Ok(handle) = crate::core::resource_pool::spawn_managed_scoped(
                    s,
                    crate::core::resource_pool::ThreadClass::Io,
                    format!("kibo-crawl-{run_id}-w{wid}"),
                    move || {
                        let mut engine = EngineGuard(crawl_engine_for(
                            crawl_engine_kind,
                            CrawlEngineContext {
                                run_id,
                                seq: seq_ref,
                                config,
                                user_agent: custom_ua,
                                timeouts: (conn_timeout, read_timeout),
                                scope,
                                pacer: &worker_pacer,
                                cancelled,
                                tx,
                            },
                            engine_port,
                        ));
                        loop {
                            let (url, depth, pct) = {
                                let mut guard =
                                    state_ref.lock().unwrap_or_else(|e| e.into_inner());
                                loop {
                                    if cancelled.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if paused.load(Ordering::Acquire) {
                                        drop(guard);
                                        thread::sleep(Duration::from_millis(80));
                                        guard = state_ref
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        continue;
                                    }
                                    if let Some(dl) = crawl_deadline
                                        && Instant::now() >= dl
                                    {
                                        if !guard.cap_logged {
                                            guard.cap_logged = true;
                                            if let Some(note) = time_limit_note(
                                                "Crawl",
                                                crawl_duration_min,
                                                true,
                                                guard.last_new_loc_at.elapsed(),
                                            ) {
                                                let _ = tx.send(ScanUpdate::Log(note));
                                            }
                                        }
                                        guard.queue.clear();
                                        if guard.active_workers == 0 {
                                            wake_ref.notify_all();
                                            return;
                                        }
                                        drop(guard);
                                        thread::sleep(Duration::from_millis(20));
                                        guard = state_ref
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        continue;
                                    }
                                    if let Some(job) = guard.queue.pop() {
                                        let (u, d) = (job.url, job.depth);
                                        let locs = guard.seen_nodes.len() as i32;
                                        let reqs = req_count_ref.load(Ordering::Relaxed) as i32;
                                        if let Some(cap_reason) = crawl_cap(opts_ref, locs, reqs) {
                                            if !guard.cap_logged {
                                                guard.cap_logged = true;
                                                let _ = tx.send(ScanUpdate::Log(cap_reason));
                                            }
                                            guard.queue.clear();
                                            if guard.active_workers == 0 {
                                                wake_ref.notify_all();
                                                return;
                                            }
                                            continue;
                                        }
                                        if guard.visited_urls.len() >= MAX_CRAWL_PAGES {
                                            if !guard.cap_logged {
                                                guard.cap_logged = true;
                                                let _ = tx.send(ScanUpdate::Log(format!(
                                                    "Crawl cap reached ({MAX_CRAWL_PAGES} pages)."
                                                )));
                                            }
                                            guard.queue.clear();
                                            if guard.active_workers == 0 {
                                                wake_ref.notify_all();
                                                return;
                                            }
                                            continue;
                                        }
                                        if d > max_depth || !scope.allows(&u) {
                                            continue;
                                        }
                                        if guard.loops.is_loop(&u) {
                                            guard
                                                .skipped_urls
                                                .entry(session_guard::WHY_LOOP)
                                                .or_default()
                                                .push(u);
                                            continue;
                                        }
                                        if let Some(why) = skip_rules.reason(&u) {
                                            let list = guard.skipped_urls.entry(why).or_default();
                                            if !list.contains(&u) {
                                                list.push(u);
                                            }
                                            continue;
                                        }
                                        if !guard.visited_urls.insert(u.clone())
                                            || !guard.path_trie.accept(&u)
                                        {
                                            continue;
                                        }
                                        guard.active_workers += 1;
                                        let done = guard.visited_urls.len().max(1);
                                        let total = (done + guard.queue.len()).min(MAX_CRAWL_PAGES);
                                        let pct = ((done * 100) / total.max(1)).clamp(1, 99) as u8;
                                        break (u, d, pct);
                                    }
                                    if guard.active_workers == 0 {
                                        wake_ref.notify_all();
                                        return;
                                    }
                                    let (next_guard, _) = wake_ref
                                        .wait_timeout(guard, Duration::from_millis(100))
                                        .unwrap_or_else(|e| e.into_inner());
                                    guard = next_guard;
                                }
                            };

                            if cancelled.load(Ordering::Acquire) {
                                let mut guard =
                                    state_ref.lock().unwrap_or_else(|e| e.into_inner());
                                guard.active_workers = guard.active_workers.saturating_sub(1);
                                wake_ref.notify_all();
                                return;
                            }

                            req_count_ref.fetch_add(1, Ordering::Relaxed);
                            let fetched = engine.0.crawl(&url);

                            // If `url` matches a 3x repeated path segment, fetch `shorter(url, name)` outside the lock if missing so LoopCheck can confirm live.
                            let loop_shorter = fetched.as_ref().and_then(|_| {
                                crate::engine::loop_check::repeated_name(&url).and_then(|name| {
                                    let short = crate::engine::loop_check::shorter(&url, &name);
                                    (short != url && scope.allows(&short)).then_some(short)
                                })
                            });
                            let shorter_page = loop_shorter.and_then(|short| {
                                let already = state_ref
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .page_archive
                                    .contains_key(&short);
                                if already {
                                    None
                                } else {
                                    req_count_ref.fetch_add(1, Ordering::Relaxed);
                                    engine
                                        .0
                                        .crawl(&short)
                                        .map(|(_, _, _, r, b)| {
                                        (
                                            short,
                                            Page {
                                                status: i32::from(r.status_code()),
                                                body: b,
                                            },
                                        )
                                    })
                                }
                            });

                            let mut guard = state_ref.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some((short_url, page)) = shorter_page {
                                guard.page_archive.insert(short_url, page);
                            }
                            if let Some((final_url, service, req, resp, body_text)) = fetched {
                                if guard
                                    .seen_nodes
                                    .insert(node_key(final_url.as_str()))
                                {
                                    guard.last_new_loc_at = Instant::now();
                                }
                                if let Ok(mut slot) = preview_ref.try_lock() {
                                    *slot = Some(final_url.as_str().to_owned());
                                }
                                let resp_text = resp.raw_utf8_lossy();
                                let mut page_issues = passive_issues_for(
                                    &final_url,
                                    &service,
                                    &req,
                                    &resp,
                                    &resp_text,
                                );
                                page_issues.extend(scan_secrets_for_response(
                                    &final_url,
                                    &service,
                                    &req,
                                    &resp,
                                    &body_text,
                                ));
                                {
                                    let mut known = guard
                                        .technologies
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    page_issues.extend(technology_issues(
                                        &final_url,
                                        &service,
                                        &req,
                                        &resp,
                                        &body_text,
                                        &mut known,
                                    ));
                                }
                                let fresh: Vec<Issue> = page_issues
                                    .into_iter()
                                    .filter(|i| guard.seen_issue_keys.insert(i.dedupe_key()))
                                    .collect();
                                if !fresh.is_empty() {
                                    guard.issues_found += fresh.len();
                                    let _ = tx.send(ScanUpdate::Issues(fresh));
                                }

                                guard.page_archive.insert(
                                    url.clone(),
                                    Page {
                                        status: i32::from(resp.status_code()),
                                        body: body_text.clone(),
                                    },
                                );
                                let qs = &mut *guard;
                                for finding in qs.loops.examine(
                                    &scope.origin,
                                    [url.as_str()],
                                    &qs.page_archive,
                                ) {
                                    if finding.is_loop {
                                        let _ = tx.send(ScanUpdate::Log(format!(
                                            "Crawl loop confirmed: {} matches {}. Repeating /{}/ URLs skipped.",
                                            finding.sample, finding.shorter, finding.name
                                        )));
                                    }
                                }

                                if depth < max_depth {
                                    let extracted = extract_from_response_with_options(
                                        final_url.as_str(),
                                        &resp,
                                        &body_text,
                                        extract_comments,
                                    );
                                    for found in extracted.urls {
                                        if !scope.allows(&found) {
                                            continue;
                                        }
                                        if let Some(why) = skip_rules.reason(&found) {
                                            let list = guard.skipped_urls.entry(why).or_default();
                                            if !list.contains(&found) {
                                                list.push(found);
                                            }
                                            continue;
                                        }
                                        if guard.loops.is_loop(&found) {
                                            let list = guard
                                                .skipped_urls
                                                .entry(session_guard::WHY_LOOP)
                                                .or_default();
                                            if !list.contains(&found) {
                                                list.push(found);
                                            }
                                            continue;
                                        }
                                        if !guard.visited_urls.contains(&found)
                                            && guard.queued.insert(found.clone())
                                        {
                                            let score = crawl_priority(depth + 1, &found);
                                            guard.queue.push(found, depth + 1, score);
                                        }
                                    }
                                    if submit_forms {
                                        for form in extracted.forms {
                                            if !scope.allows(&form.action_url) {
                                                continue;
                                            }
                                            let key = format!(
                                                "{} {} {:?}",
                                                form.method,
                                                form.action_url,
                                                form.params
                                                    .iter()
                                                    .map(|(k, _)| k)
                                                    .collect::<Vec<_>>()
                                            );
                                            if guard.seen_forms.insert(key) {
                                                if form.method.eq_ignore_ascii_case("GET")
                                                    && let Ok(action_url) = build_url_with_params(
                                                        &form.action_url,
                                                        &form.params,
                                                    )
                                                    && !guard.visited_urls.contains(&action_url)
                                                    && skip_rules.reason(&action_url).is_none()
                                                    && guard.queued.insert(action_url.clone())
                                                {
                                                    let score = crawl_priority(depth + 1, &action_url);
                                                    guard.queue.push(action_url, depth + 1, score);
                                                }
                                                guard.forms.push(form);
                                            }
                                        }
                                    }
                                }
                            }
                            let _ = tx.send(ScanUpdate::Progress(ScanProgress {
                                phase: ScanPhase::Crawling,
                                percent: pct,
                                urls_found: guard.visited_urls.len(),
                                issues_found: guard.issues_found,
                                message: format!("Crawling {url}"),
                            }));
                            guard.active_workers = guard.active_workers.saturating_sub(1);
                            wake_ref.notify_all();
                        }
                    })
                {
                    worker_handles.push(handle);
                }
            }

            let preview_handle = (!cdp_ports.is_empty() && config.capture_browser_screenshots)
                .then(|| {
                    let preview_ref = &latest_preview_url;
                    let crawl_done_ref = &crawl_done;
                    let ports = cdp_ports.clone();
                    crate::core::resource_pool::spawn_managed_scoped(
                        s,
                        crate::core::resource_pool::ThreadClass::Service,
                        format!("kibo-crawl-watch-{run_id}"),
                        move || {
                            let mut watch = crate::engine::crawl_watch::LiveBrowserWatch::default();
                            let mut last_shot_at: Option<Instant> = None;
                            let hold =
                                Duration::from_millis(crate::dashboard::crawl_graph::HOLD_MS);
                            loop {
                                if cancelled.load(Ordering::Acquire) {
                                    break;
                                }
                                if !paused.load(Ordering::Acquire) {
                                    let due = last_shot_at.is_none_or(|t| t.elapsed() >= hold);
                                    if using_headless && due {
                                        let next_url = preview_ref
                                            .lock()
                                            .ok()
                                            .and_then(|mut slot| slot.take());
                                        if let Some(target_url) = next_url
                                            && let Some(shot) = watch.navigate_and_capture(
                                                ports[0],
                                                &target_url,
                                                Duration::from_millis(200),
                                            )
                                        {
                                            send_page_shot(tx, shot);
                                            last_shot_at = Some(Instant::now());
                                        }
                                    } else if !using_headless && due {
                                        let now_ms = std::time::SystemTime::now()
                                            .duration_since(std::time::UNIX_EPOCH)
                                            .unwrap_or_default()
                                            .as_millis()
                                            .min(i64::MAX as u128)
                                            as i64;
                                        if let Some(shot) = watch.look_ports_for_site(
                                            &ports,
                                            now_ms,
                                            &config.seed_url,
                                        ) {
                                            send_page_shot(tx, shot);
                                            last_shot_at = Some(Instant::now());
                                        }
                                    }
                                }
                                if crawl_done_ref.load(Ordering::Acquire) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(120));
                            }
                        })
                        .ok()
                })
                .flatten();

            for handle in worker_handles {
                let _ = handle.join();
            }
            crawl_done.store(true, Ordering::Release);
            if let Some(handle) = preview_handle {
                let _ = handle.join();
            }
        });

        let final_state = shared_state.into_inner().unwrap_or_else(|e| e.into_inner());
        let checkpoint = self.config.checkpoint_path.as_deref().map(|path| {
            (
                path,
                SeedState::capture(&final_state.queue, final_state.visited_urls.iter().cloned()),
            )
        });
        self.visited_urls = final_state.visited_urls;
        self.seen_nodes = final_state.seen_nodes;
        self.path_trie = final_state.path_trie;
        self.loops = final_state.loops;
        self.page_archive = final_state.page_archive;
        self.seen_forms = final_state.seen_forms;
        self.forms = final_state.forms;
        self.seen_issue_keys = final_state.seen_issue_keys;
        self.technologies = final_state.technologies;
        self.skipped_urls = final_state.skipped_urls;
        self.issues_found = final_state.issues_found;
        self.requests_sent = requests_sent.load(Ordering::Relaxed);
        self.seq = seq.load(Ordering::Relaxed);

        // Crawl checkpoint save: pending queue plus
        // visited URLs, so a later run resumes where this one stopped.
        if let Some((path, state)) = checkpoint {
            match state.save(path) {
                Ok(()) => self.log(format!(
                    "Saved crawl checkpoint {} ({} pending, {} visited)",
                    path.display(),
                    state.pending.len(),
                    state.visited.len()
                )),
                Err(err) => self.log(format!(
                    "Could not save crawl checkpoint {}: {err}",
                    path.display()
                )),
            }
        }

        let run_ajax = match crawl_engine_kind {
            CrawlEngineKind::Standard => false,
            CrawlEngineKind::Hybrid => {
                self.config
                    .scan_config
                    .as_ref()
                    .is_some_and(ScanConfig::ajax_spider)
                    || using_headless
            }
            CrawlEngineKind::Headless => true,
        };
        if run_ajax && !cdp_ports.is_empty() && !self.cancelled.load(Ordering::Acquire) {
            self.run_ajax_cdp_crawl(cdp_ports[0]);
        }
    }

    fn run_ajax_cdp_crawl(&mut self, cdp_port: u16) {
        let opts = self.scan_cfg.options();
        let max_dur_min = self.scan_cfg.ajax_max_duration_min();
        let budget = if max_dur_min > 0 {
            Duration::from_secs(u64::try_from(max_dur_min).unwrap_or(1) * 60)
        } else {
            Duration::from_secs(30)
        };
        let state_cap = usize::try_from(self.scan_cfg.ajax_max_states().max(0)).unwrap_or(0);
        let state_limit = if state_cap == 0 {
            16
        } else {
            state_cap.min(40)
        };
        let Ok(targets_json) =
            crate::spider::cdp::fetch_devtools_targets(cdp_port, Duration::from_secs(2))
        else {
            return;
        };
        let Some(page) = crate::engine::crawl_watch::debug_pages_in(&targets_json)
            .into_iter()
            .next()
        else {
            return;
        };
        let Ok(cdp) = crate::spider::cdp::Cdp::connect(&page.socket, Duration::from_secs(3)) else {
            return;
        };
        let _ = cdp.send_with_timeout(
            "Page.enable",
            Value::Object(Default::default()),
            Duration::from_secs(2),
        );
        let _ = cdp.send_with_timeout(
            "Runtime.enable",
            Value::Object(Default::default()),
            Duration::from_secs(2),
        );

        let click_expr = if opts.click_all {
            "(function(){var u=[];document.querySelectorAll('a[href],area[href],[data-href],[data-url],form[action]').forEach(function(e){var v=e.getAttribute('href')||e.getAttribute('action')||e.getAttribute('data-href')||e.getAttribute('data-url');if(v)u.push(v);});return JSON.stringify(u);})()"
        } else {
            "(function(){var u=[];document.querySelectorAll('a[href],form[action]').forEach(function(e){var v=e.getAttribute('href')||e.getAttribute('action');if(v)u.push(v);});return JSON.stringify(u);})()"
        };

        let mut to_visit: VecDeque<String> = VecDeque::new();
        let mut seen_ajax: HashSet<String> = HashSet::new();
        to_visit.push_back(canonical_url(&self.seed));
        let started = Instant::now();
        let mut visited_states = 0usize;

        while let Some(next_url) = to_visit.pop_front() {
            if self.cancelled.load(Ordering::Acquire)
                || started.elapsed() >= budget
                || visited_states >= state_limit
                || !self.wait_if_paused(ScanPhase::Crawling, 90)
            {
                break;
            }
            if !seen_ajax.insert(next_url.clone()) {
                continue;
            }
            visited_states += 1;
            let _ = cdp.send_with_timeout(
                "Page.navigate",
                serde_json::json!({ "url": next_url }),
                Duration::from_secs(4),
            );
            thread::sleep(Duration::from_millis(250));
            let Ok(eval) = cdp.send_with_timeout(
                "Runtime.evaluate",
                serde_json::json!({ "expression": click_expr, "returnByValue": true }),
                Duration::from_secs(2),
            ) else {
                continue;
            };
            let Some(raw_json) = eval
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Ok(items) = serde_json::from_str::<Vec<String>>(raw_json) else {
                continue;
            };
            let Ok(base) = Url::parse(&next_url) else {
                continue;
            };
            for candidate in items {
                let Some(resolved) = link_finder::resolve_url(&base, &candidate) else {
                    continue;
                };
                if !self.scope.allows(&resolved) {
                    continue;
                }
                if let Some(why) = self.skip_rules.reason(&resolved) {
                    self.record_skip(why, &resolved);
                    continue;
                }
                if self.visited_urls.insert(resolved.clone()) {
                    self.seen_nodes.insert(node_key(&resolved));
                    to_visit.push_back(resolved);
                }
            }
        }
        cdp.close();
    }

    fn seed_robots_and_sitemap_into(
        &mut self,
        seen_issue_keys: &mut HashSet<String>,
        issues_found: &mut usize,
    ) -> Vec<String> {
        let opts = self.scan_cfg.options();
        let mut discovered = Vec::new();
        let Ok(base) = Url::parse(&self.scope.origin) else {
            return discovered;
        };
        let timeouts = timeouts_for_secs(opts.crawl_timeout_secs);
        let custom_ua = opts.user_agent.trim();
        let seq_atomic = AtomicU64::new(self.seq);

        if opts.robots
            && !self.cancelled.load(Ordering::Acquire)
            && let Ok(robots_url) = base.join("/robots.txt")
        {
            self.requests_sent += 1;
            if let Some((final_url, service, req, resp, body)) = fetch_crawl_exchange_with_opts(
                self.run_id,
                &seq_atomic,
                self.config,
                custom_ua,
                timeouts,
                &self.scope,
                &self.pacer,
                self.cancelled,
                robots_url.as_str(),
                "Rust crawl",
                self.tx,
            ) {
                self.record_exchange_findings(
                    seen_issue_keys,
                    issues_found,
                    &final_url,
                    &service,
                    &req,
                    &resp,
                    &body,
                );
                for line in body.lines() {
                    let trimmed = line.trim();
                    let lower = trimmed.to_ascii_lowercase();
                    if let Some(rest) = lower
                        .strip_prefix("disallow:")
                        .or_else(|| lower.strip_prefix("allow:"))
                    {
                        let path = trimmed[trimmed.len() - rest.len()..].trim();
                        if path.starts_with('/')
                            && !path.contains('*')
                            && let Ok(joined) = base.join(path)
                        {
                            discovered.push(joined.into());
                        }
                    } else if let Some(rest) = lower.strip_prefix("sitemap:") {
                        let s = trimmed[trimmed.len() - rest.len()..].trim();
                        if self.scope.allows(s) {
                            discovered.push(s.to_owned());
                        }
                    }
                }
            }
        }

        if opts.sitemap
            && !self.cancelled.load(Ordering::Acquire)
            && let Ok(sitemap_url) = base.join("/sitemap.xml")
        {
            self.requests_sent += 1;
            if let Some((final_url, service, req, resp, body)) = fetch_crawl_exchange_with_opts(
                self.run_id,
                &seq_atomic,
                self.config,
                custom_ua,
                timeouts,
                &self.scope,
                &self.pacer,
                self.cancelled,
                sitemap_url.as_str(),
                "Rust crawl",
                self.tx,
            ) {
                self.record_exchange_findings(
                    seen_issue_keys,
                    issues_found,
                    &final_url,
                    &service,
                    &req,
                    &resp,
                    &body,
                );
                let mut listed = sitemap_locations(&body);
                if body.to_ascii_lowercase().contains("<sitemapindex") {
                    let child_maps = std::mem::take(&mut listed);
                    let max_entries = if opts.sitemap_max > 0 {
                        opts.sitemap_max as usize
                    } else {
                        usize::MAX
                    };
                    for child in child_maps.into_iter().take(10) {
                        if self.cancelled.load(Ordering::Acquire) || listed.len() >= max_entries {
                            break;
                        }
                        if !self.scope.allows(&child) {
                            continue;
                        }
                        self.requests_sent += 1;
                        if let Some((_, _, _, _, child_body)) = fetch_crawl_exchange_with_opts(
                            self.run_id,
                            &seq_atomic,
                            self.config,
                            custom_ua,
                            timeouts,
                            &self.scope,
                            &self.pacer,
                            self.cancelled,
                            &child,
                            "Rust crawl",
                            self.tx,
                        ) {
                            listed.extend(sitemap_locations(&child_body));
                        }
                    }
                }
                let cap = if opts.sitemap_max > 0 {
                    opts.sitemap_max as usize
                } else {
                    usize::MAX
                };
                let listed_len = listed.len();
                let mut taken = 0usize;
                for loc in listed {
                    if taken >= cap {
                        break;
                    }
                    if self.scope.allows(&loc) && !discovered.contains(&loc) {
                        discovered.push(loc);
                        taken += 1;
                    }
                }
                if opts.sitemap_max > 0 && listed_len > 0 {
                    self.log(format!(
                        "Site map of {}: queued {taken} of the {listed_len} addresses it lists (limit {})",
                        self.scope.origin, opts.sitemap_max
                    ));
                }
            }
        }

        self.seq = seq_atomic.load(Ordering::Relaxed);
        discovered
    }

    fn record_exchange_findings(
        &self,
        seen_issue_keys: &mut HashSet<String>,
        issues_found: &mut usize,
        url: &Url,
        service: &HttpService,
        req: &HttpMessage,
        resp: &HttpMessage,
        body: &str,
    ) {
        let resp_text = resp.raw_utf8_lossy();
        let mut found_issues = passive_issues_for(url, service, req, resp, &resp_text);
        found_issues.extend(scan_secrets_for_response(url, service, req, resp, body));
        found_issues.extend(technology_issues(url, service, req, resp, body, &mut self.technologies.lock().unwrap_or_else(|e| e.into_inner())));
        let fresh: Vec<Issue> = found_issues
            .into_iter()
            .filter(|i| seen_issue_keys.insert(i.dedupe_key()))
            .collect();
        if !fresh.is_empty() {
            *issues_found += fresh.len();
            let _ = self.tx.send(ScanUpdate::Issues(fresh));
        }
    }

    fn discover_api_definitions(&mut self) {
        let opts = self.scan_cfg.options();
        if opts.reads_wsdl() && !self.cancelled.load(Ordering::Acquire) {
            self.read_wsdls();
        }
        if opts.asks_graphql() && !self.cancelled.load(Ordering::Acquire) {
            self.try_graphql();
        }
    }

    fn read_wsdls(&mut self) {
        let mut candidates: Vec<String> = self
            .visited_urls
            .iter()
            .filter(|u| {
                asks_for_wsdl(u)
                    || u.split(['?', '#'])
                        .next()
                        .unwrap_or(u)
                        .to_ascii_lowercase()
                        .ends_with(".wsdl")
            })
            .cloned()
            .collect();
        candidates.sort();
        for u in candidates.into_iter().take(20) {
            if self.cancelled.load(Ordering::Acquire) {
                break;
            }
            let Some((_, body, _)) = self.crawl_single_page(&u, "Rust crawl") else {
                continue;
            };
            let endpoints = extract_wsdl_endpoints(&u, &body);
            for (action_url, params) in endpoints {
                if self.scope.allows(&action_url) {
                    let key = format!("POST {action_url} {params:?}");
                    if self.seen_forms.insert(key) {
                        self.visited_urls.insert(action_url.clone());
                        self.forms.push(DiscoveredForm {
                            action_url,
                            method: "POST".to_owned(),
                            params,
                        });
                    }
                }
            }
            self.log(format!(
                "Read the service description at {u} and queued its operations"
            ));
        }
    }

    fn try_graphql(&mut self) {
        let base = self.scope.origin.trim_end_matches('/');
        let query = r#"{"query":"{__schema{queryType{name} types{name}}}"}"#;
        let timeouts = timeouts_for_secs(self.scan_cfg.options().crawl_timeout_secs);
        let custom_ua = self.scan_cfg.options().user_agent.trim().to_owned();
        for path in GRAPHQL_PATHS {
            if self.cancelled.load(Ordering::Acquire) {
                return;
            }
            let endpoint = format!("{base}{path}");
            if !self.scope.allows(&endpoint) {
                continue;
            }
            let Ok(url) = Url::parse(&endpoint) else {
                continue;
            };
            let started = Instant::now();
            self.requests_sent += 1;
            let Ok((sent_url, service, req, resp, ip)) = send_http_with_options(
                self.config,
                &custom_ua,
                timeouts,
                &self.scope,
                &self.pacer,
                Some(self.cancelled),
                url,
                "POST",
                Some(query),
                Some("application/json"),
                &[],
                &HashSet::new(),
                false,
            ) else {
                continue;
            };
            let body = String::from_utf8_lossy(resp.body()).into_owned();
            if resp.status_code() == 200
                && (body.contains("\"__schema\"") || body.contains("\"queryType\""))
            {
                let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
                if let Some(entry) = make_entry(
                    &mut self.seq,
                    self.run_id,
                    "Rust crawl",
                    &req,
                    &resp,
                    sent_url.as_str(),
                    &ip,
                    duration_ms,
                ) {
                    let _ = self.tx.send(ScanUpdate::Entries(vec![entry]));
                }
                let resp_text = resp.raw_utf8_lossy();
                let mut seen = std::mem::take(&mut self.seen_issue_keys);
                let mut count = self.issues_found;
                self.record_exchange_findings(
                    &mut seen, &mut count, &sent_url, &service, &req, &resp, &body,
                );
                let _ = resp_text;
                self.seen_issue_keys = seen;
                self.issues_found = count;
                self.visited_urls.insert(endpoint.clone());
                self.log(format!(
                    "Found a GraphQL endpoint at {endpoint} and requested what its schema describes"
                ));
            }
        }
    }

    fn send_with_session_cookies(
        &self,
        url: Url,
        method: &str,
        form_body: Option<&str>,
        follow_redirects: bool,
    ) -> Result<(Url, HttpService, HttpMessage, HttpMessage, String), String> {
        let custom_ua = self.scan_cfg.options().user_agent.trim().to_owned();
        let timeouts = timeouts_for_secs(self.scan_cfg.options().crawl_timeout_secs);
        send_http_with_options(
            self.config,
            &custom_ua,
            timeouts,
            &self.scope,
            &self.pacer,
            Some(self.cancelled),
            url,
            method,
            form_body,
            form_body.map(|_| "application/x-www-form-urlencoded"),
            &[],
            &HashSet::new(),
            follow_redirects,
        )
    }

    fn crawl_single_page(
        &mut self,
        url_str: &str,
        tool: &str,
    ) -> Option<(HttpMessage, String, String)> {
        let parsed = Url::parse(url_str).ok()?;
        let started = Instant::now();
        let (final_url, service, req, resp, ip) =
            match self.send_with_session_cookies(parsed, "GET", None, true) {
                Ok(ok) => ok,
                Err(err) => {
                    self.log(format!("GET {url_str} failed: {err}"));
                    return None;
                }
            };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        let final_str = final_url.as_str().to_owned();
        let entry = make_entry(
            &mut self.seq,
            self.run_id,
            tool,
            &req,
            &resp,
            &final_str,
            &ip,
            duration_ms,
        );
        if let Some(entry) = entry {
            let _ = self.tx.send(ScanUpdate::Entries(vec![entry]));
        }

        let resp_text = resp.raw_utf8_lossy();
        let body_text = String::from_utf8_lossy(resp.body()).into_owned();
        let mut passive = passive_issues_for(&final_url, &service, &req, &resp, &resp_text);
        passive.extend(scan_secrets_for_response(
            &final_url, &service, &req, &resp, &body_text,
        ));
        passive.extend(technology_issues(
            &final_url,
            &service,
            &req,
            &resp,
            &body_text,
            &mut self.technologies.lock().unwrap_or_else(|e| e.into_inner()),
        ));
        self.emit_issues(passive);

        Some((resp, body_text, final_str))
    }

    fn emit_issues(&mut self, issues: Vec<Issue>) {
        let fresh: Vec<Issue> = issues
            .into_iter()
            .filter(|issue| self.seen_issue_keys.insert(issue.dedupe_key()))
            .collect();
        if !fresh.is_empty() {
            self.issues_found += fresh.len();
            let _ = self.tx.send(ScanUpdate::Issues(fresh));
        }
    }

    /// Low-volume sensitive-file probe: ~25 well-known paths on the scan
    /// origin, GET only, each finding requiring a distinctive content marker.
    fn run_sensitive_file_probe(&mut self) {
        let custom_ua = self.scan_cfg.options().user_agent.trim().to_owned();
        let timeouts = timeouts_for_secs(self.scan_cfg.options().crawl_timeout_secs);
        let base = format!("{}/", self.scope.origin.trim_end_matches('/'));
        self.log("Probing a small list of common sensitive file and debug panel paths...");
        for path in crate::engine::checks::exposure::SENSITIVE_PATHS {
            if self.cancelled.load(Ordering::Acquire) {
                return;
            }
            let url_str = format!("{base}{path}");
            if !self.scope.allows(&url_str) {
                continue;
            }
            if !self.wait_if_paused(ScanPhase::Auditing, 1) {
                return;
            }
            let Ok(url) = Url::parse(&url_str) else {
                continue;
            };
            self.requests_sent += 1;
            let started = Instant::now();
            let Ok((sent_url, service, req, resp, ip)) = send_http_with_options(
                self.config,
                &custom_ua,
                timeouts,
                &self.scope,
                &self.pacer,
                Some(self.cancelled),
                url,
                "GET",
                None,
                None,
                &[],
                &HashSet::new(),
                false,
            ) else {
                continue;
            };
            let body = String::from_utf8_lossy(resp.body()).into_owned();
            let content_type = resp.header("Content-Type").unwrap_or_default();
            let Some(finding) = crate::engine::checks::exposure::sensitive_file_finding(
                path,
                resp.status_code(),
                &content_type,
                &body,
            ) else {
                continue;
            };
            if let Some(entry) = make_entry(
                &mut self.seq,
                self.run_id,
                "Rust active scan",
                &req,
                &resp,
                sent_url.as_str(),
                &ip,
                started.elapsed().as_secs_f64() * 1000.0,
            ) {
                let _ = self.tx.send(ScanUpdate::Entries(vec![entry]));
            }
            let mut d = Issue::builder(finding.title.clone());
            d.severity = finding.severity;
            d.confidence = finding.confidence;
            d.service = Some(service);
            d.path = path_with_query(&sent_url);
            d.dedupe = Dedupe::Site;
            d.detail = format!(
                "Probing `{}` on the scan origin returned HTTP 200 with a distinctive marker ({}).",
                finding.path, finding.evidence
            );
            d.remediation = "Remove or restrict access to sensitive, backup, and debug files at the web server level.".to_owned();
            d.evidence = finding.evidence.clone();
            d.cwe = finding.cwe;
            d.wasc = 15;
            d.request = Some(req);
            d.response = Some(resp);
            let mut issue = d.build();
            issue.set_source("Rust active scan");
            self.issues_found += 1;
            self.log(format!("Found exposed sensitive path: {}", finding.path));
            let _ = self.tx.send(ScanUpdate::Issues(vec![issue]));
        }
    }

    fn run_active_audit(&mut self) {
        let strength = self.scan_cfg.attack_strength();
        let threshold = self.scan_cfg.alert_threshold();
        if threshold.trim().eq_ignore_ascii_case("OFF") {
            self.log("Active audit skipped: alert threshold is OFF.");
            return;
        }
        let targets = self.collect_active_targets();
        if targets.is_empty() {
            self.log("No parameterized URLs, forms, or API payloads found for active probes.");
            return;
        }
        let dur_min = self.scan_cfg.scan_duration_min();
        let audit_started = Instant::now();
        let audit_deadline = (dur_min > 0)
            .then(|| audit_started + Duration::from_secs(u64::try_from(dur_min).unwrap_or(1) * 60));
        self.log(format!(
            "Auditing {} input vector(s) (tier {}, strength {strength}, threshold {threshold})...",
            targets.len(),
            self.scan_cfg.name
        ));

        let sqli = SqlCatalogue::standard();
        self.init_active_rules(&strength);
        let total = targets.len();
        let mut baseline_cache: HashMap<String, BaselineProfile> = HashMap::new();
        let mut cors_checked: HashSet<String> = HashSet::new();

        for (idx, target) in targets.into_iter().enumerate() {
            let pct = ((idx * 100) / total.max(1)).clamp(1, 99) as u8;
            if let Some(dl) = audit_deadline
                && Instant::now() >= dl
            {
                if let Some(note) = time_limit_note("Audit", dur_min, true, Duration::ZERO) {
                    self.log(note);
                }
                self.flush_rule_progress(true);
                return;
            }
            if !self.wait_if_paused(ScanPhase::Auditing, pct) {
                self.flush_rule_progress(true);
                return;
            }
            self.emit_progress(
                ScanPhase::Auditing,
                pct,
                format!(
                    "Auditing {} {} [{}]",
                    target.method, target.url, target.param
                ),
            );

            let baseline_key = format!("{} {}", target.method, target.base_key);
            let baseline = if let Some(b) = baseline_cache.get(&baseline_key) {
                b.clone()
            } else {
                let b = self.capture_baseline(&target, &sqli);
                baseline_cache.insert(baseline_key, b.clone());
                b
            };

            if !matches!(target.kind, TargetKind::Cookie | TargetKind::Header) {
                self.record_rule_step(40012, "Reflected XSS", &target.url);
                self.check_reflected_xss(&target);
                if self.cancelled.load(Ordering::Acquire) {
                    self.flush_rule_progress(true);
                    return;
                }
            }
            self.record_rule_step(40018, "SQL Injection", &target.url);
            self.check_sqli(&target, &sqli, &baseline, &strength);
            if self.cancelled.load(Ordering::Acquire) {
                self.flush_rule_progress(true);
                return;
            }
            if is_path_param(&target.param) || strength.eq_ignore_ascii_case("INSANE") {
                self.record_rule_step(6, "Path Traversal", &target.url);
                self.check_path_traversal(&target, &baseline);
            }
            if is_redirect_param(&target.param) {
                self.record_rule_step(20019, "Open Redirect", &target.url);
                self.check_open_redirect(&target);
            }
            if strength.eq_ignore_ascii_case("MEDIUM")
                || strength.eq_ignore_ascii_case("HIGH")
                || strength.eq_ignore_ascii_case("INSANE")
            {
                self.record_rule_step(90035, "Server Side Template Injection", &target.url);
                self.check_ssti(&target, &baseline, &strength);
            }
            if (strength.eq_ignore_ascii_case("HIGH")
                || strength.eq_ignore_ascii_case("INSANE")
                || is_redirect_param(&target.param)
                || matches!(target.kind, TargetKind::Header))
                && !self.cancelled.load(Ordering::Acquire)
            {
                self.record_rule_step(40003, "CRLF Injection", &target.url);
                self.check_crlf(&target);
            }
            if cors_checked.insert(target.base_key.clone())
                && !self.cancelled.load(Ordering::Acquire)
            {
                self.record_rule_step(40040, "Cross-Origin Resource Sharing", &target.url);
                self.check_active_cors(&target.url);
            }
        }
        self.flush_rule_progress(true);
    }

    fn collect_active_targets(&self) -> Vec<ActiveTarget> {
        let mut targets = Vec::new();
        let mut dedup = HashSet::new();
        let inject_mask = self.scan_cfg.injectable_mask();
        let rpc_mask = self.scan_cfg.rpc_mask();
        let strength = self.scan_cfg.attack_strength();
        let opts = self.scan_cfg.options();
        let skips = opts.skips.as_deref().unwrap_or(&[]);

        // 1. Seeded requests from Proxy / Target (`AuditSelected`).
        if (rpc_mask & RPC_JSON) != 0 {
            for entry in &self.config.seed_entries {
                let raw_url = canonical_url(&entry.url);
                if !self.scope.allows(&raw_url) || entry.request.is_empty() {
                    continue;
                }
                let req = HttpMessage::new(entry.request.as_bytes().to_vec());
                let ctype = req
                    .header("Content-Type")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if ctype.contains("json")
                    && let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(req.body())
                {
                    let body_str = String::from_utf8_lossy(req.body()).into_owned();
                    for (key, val) in &map {
                        if !val.is_string() || should_skip_param(skips, 37, key) {
                            continue;
                        }
                        let dedup_key = format!("JSON {} {} {key}", req.method(), raw_url);
                        if dedup.insert(dedup_key) {
                            targets.push(ActiveTarget {
                                kind: TargetKind::JsonField {
                                    template: body_str.clone(),
                                },
                                method: req.method(),
                                url: raw_url.clone(),
                                base_key: raw_url.clone(),
                                params: vec![(
                                    key.clone(),
                                    val.as_str().unwrap_or_default().to_owned(),
                                )],
                                param: key.clone(),
                            });
                        }
                    }
                }
            }
        }

        // 2. Query string parameters (`INJECT_QUERY`).
        let mut urls: Vec<String> = self.visited_urls.iter().cloned().collect();
        urls.sort();
        if (inject_mask & INJECT_QUERY) != 0 {
            for raw in &urls {
                if let Ok(url) = Url::parse(raw) {
                    let params: Vec<(String, String)> = url
                        .query_pairs()
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    for (name, _) in &params {
                        if name.is_empty() || should_skip_param(skips, 1, name) {
                            continue;
                        }
                        let mut base = url.clone();
                        base.set_query(None);
                        let base_str: String = base.into();
                        let key = format!("GET {base_str} {name}");
                        if dedup.insert(key) {
                            targets.push(ActiveTarget {
                                kind: TargetKind::QueryOrForm,
                                method: "GET".to_owned(),
                                url: raw.clone(),
                                base_key: base_str,
                                params: params.clone(),
                                param: name.clone(),
                            });
                        }
                    }
                }
            }
        }

        // 3. Discovered form body / query inputs (`INJECT_BODY` / `INJECT_QUERY`).
        for form in &self.forms {
            let method = if form.method.eq_ignore_ascii_case("POST") {
                "POST"
            } else {
                "GET"
            };
            let allow_kind = if method == "POST" {
                (inject_mask & INJECT_BODY) != 0
            } else {
                (inject_mask & INJECT_QUERY) != 0
            };
            if !allow_kind {
                continue;
            }
            let type_id = if method == "POST" { 2 } else { 1 };
            for (name, _) in &form.params {
                if name.is_empty() || should_skip_param(skips, type_id, name) {
                    continue;
                }
                let key = format!("{method} {} {name}", form.action_url);
                if dedup.insert(key) {
                    targets.push(ActiveTarget {
                        kind: TargetKind::QueryOrForm,
                        method: method.to_owned(),
                        url: form.action_url.clone(),
                        base_key: form.action_url.clone(),
                        params: form.params.clone(),
                        param: name.clone(),
                    });
                }
            }
        }

        // 4. URL path segment injection (`INJECT_PATH`) when HIGH/INSANE.
        if (inject_mask & INJECT_PATH) != 0
            && (strength.eq_ignore_ascii_case("HIGH") || strength.eq_ignore_ascii_case("INSANE"))
        {
            for raw in urls.iter().take(12) {
                if let Ok(url) = Url::parse(raw) {
                    let segments: Vec<&str> =
                        url.path().split('/').filter(|s| !s.is_empty()).collect();
                    if let Some((idx, seg)) = segments.iter().enumerate().last() {
                        let key = format!("PATH {raw} seg:{idx}");
                        if dedup.insert(key) {
                            targets.push(ActiveTarget {
                                kind: TargetKind::PathSegment { index: idx },
                                method: "GET".to_owned(),
                                url: raw.clone(),
                                base_key: raw.clone(),
                                params: vec![(format!("path[{idx}]"), (*seg).to_owned())],
                                param: format!("path[{idx}]"),
                            });
                        }
                    }
                }
            }
        }

        // 5. Header & Cookie injection (`INJECT_HEADERS` / `INJECT_COOKIE`) when HIGH/INSANE.
        let deep_vectors =
            strength.eq_ignore_ascii_case("HIGH") || strength.eq_ignore_ascii_case("INSANE");
        if deep_vectors && let Some(primary) = urls.first() {
            if (inject_mask & INJECT_HEADERS) != 0 {
                for hdr in ["Referer", "User-Agent", "X-Forwarded-For"] {
                    if should_skip_param(skips, 8, hdr) {
                        continue;
                    }
                    let key = format!("HDR {primary} {hdr}");
                    if dedup.insert(key) {
                        targets.push(ActiveTarget {
                            kind: TargetKind::Header,
                            method: "GET".to_owned(),
                            url: primary.clone(),
                            base_key: primary.clone(),
                            params: vec![(hdr.to_owned(), "https://kibo.local/".to_owned())],
                            param: hdr.to_owned(),
                        });
                    }
                }
            }
            if (inject_mask & INJECT_COOKIE) != 0
                && let Ok(parsed) = Url::parse(primary)
                && let Some(svc) = service_from_url(&parsed)
            {
                let matching = matching_cookies(&self.config.seed_cookies, &svc, parsed.path());
                for cookie in matching.into_iter().take(5) {
                    if should_skip_param(skips, 4, &cookie.name) {
                        continue;
                    }
                    let key = format!("COOKIE {primary} {}", cookie.name);
                    if dedup.insert(key) {
                        targets.push(ActiveTarget {
                            kind: TargetKind::Cookie,
                            method: "GET".to_owned(),
                            url: primary.clone(),
                            base_key: primary.clone(),
                            params: vec![(cookie.name.clone(), cookie.value.clone())],
                            param: cookie.name,
                        });
                    }
                }
            }
        }

        targets
    }

    fn send_probe(
        &mut self,
        target: &ActiveTarget,
        payload: &str,
    ) -> Option<(Url, HttpService, HttpMessage, HttpMessage)> {
        let mut override_headers: Vec<(String, String)> = Vec::new();
        let mut overridden_cookies: HashSet<String> = HashSet::new();
        let (final_url, body, content_type): (String, Option<String>, Option<&str>) = match &target
            .kind
        {
            TargetKind::QueryOrForm => {
                let mut updated = target.params.clone();
                for (k, v) in &mut updated {
                    if k == &target.param {
                        *v = payload.to_owned();
                    }
                }
                if target.method == "POST" {
                    let form_encoded: String = url::form_urlencoded::Serializer::new(String::new())
                        .extend_pairs(updated.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                        .finish();
                    (
                        target.url.clone(),
                        Some(form_encoded),
                        Some("application/x-www-form-urlencoded"),
                    )
                } else {
                    (
                        build_url_with_params(&target.url, &updated).ok()?,
                        None,
                        None,
                    )
                }
            }
            TargetKind::JsonField { template } => {
                let mut doc = serde_json::from_str::<Value>(template).ok()?;
                if let Some(obj) = doc.as_object_mut() {
                    obj.insert(target.param.clone(), Value::String(payload.to_owned()));
                }
                (
                    target.url.clone(),
                    Some(doc.to_string()),
                    Some("application/json"),
                )
            }
            TargetKind::PathSegment { index } => {
                let mut parsed = Url::parse(&target.url).ok()?;
                let mut segs: Vec<String> = parsed
                    .path()
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                if let Some(slot) = segs.get_mut(*index) {
                    *slot = url::form_urlencoded::byte_serialize(payload.as_bytes()).collect();
                }
                parsed.set_path(&format!("/{}", segs.join("/")));
                (parsed.into(), None, None)
            }
            TargetKind::Header => {
                override_headers.push((target.param.clone(), payload.to_owned()));
                (target.url.clone(), None, None)
            }
            TargetKind::Cookie => {
                overridden_cookies.insert(target.param.clone());
                override_headers.push(("Cookie".to_owned(), format!("{}={payload}", target.param)));
                (target.url.clone(), None, None)
            }
        };

        let parsed = Url::parse(&final_url).ok()?;
        let custom_ua = self.scan_cfg.options().user_agent.trim().to_owned();
        let timeouts = timeouts_for_secs(self.scan_cfg.options().audit_timeout_secs);
        let started = Instant::now();
        let (sent_url, service, req, resp, ip) = match send_http_with_options(
            self.config,
            &custom_ua,
            timeouts,
            &self.scope,
            &self.pacer,
            Some(self.cancelled),
            parsed,
            &target.method,
            body.as_deref(),
            content_type,
            &override_headers,
            &overridden_cookies,
            false,
        ) {
            Ok(ok) => ok,
            Err(err) => {
                if self.probe_errors_logged < 8 {
                    self.probe_errors_logged += 1;
                    self.log(format!(
                        "Active probe {} {} [{}] failed: {err}",
                        target.method, target.url, target.param
                    ));
                }
                return None;
            }
        };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if let Some(entry) = make_entry(
            &mut self.seq,
            self.run_id,
            "Rust active scan",
            &req,
            &resp,
            sent_url.as_str(),
            &ip,
            duration_ms,
        ) {
            let _ = self.tx.send(ScanUpdate::Entries(vec![entry]));
        }
        Some((sent_url, service, req, resp))
    }

    fn capture_baseline(&mut self, target: &ActiveTarget, sqli: &SqlCatalogue) -> BaselineProfile {
        let original = target
            .params
            .iter()
            .find(|(k, _)| k == &target.param)
            .map(|(_, v)| v.as_str())
            .unwrap_or("1");
        let Some((_, _, _, resp)) = self.send_probe(target, original) else {
            return BaselineProfile::default();
        };
        let body = String::from_utf8_lossy(resp.body()).into_owned();
        let sqli_hits = find_sqli_labels(sqli, &body);
        BaselineProfile { body, sqli_hits }
    }

    fn check_reflected_xss(&mut self, target: &ActiveTarget) {
        let Some((url, service, req, resp)) = self.send_probe(target, XSS_CANARY) else {
            return;
        };
        let content_type = resp
            .header("Content-Type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !content_type.is_empty() && !content_type.contains("html") {
            return;
        }
        let body = String::from_utf8_lossy(resp.body());
        if body.contains(XSS_CANARY) {
            let mut d = Issue::builder("Cross-site scripting (reflected)");
            d.severity = Severity::High;
            d.confidence = Confidence::Firm;
            d.service = Some(service);
            d.path = path_with_query(&url);
            d.param = Some(target.param.clone());
            d.dedupe = Dedupe::Param;
            d.detail = format!(
                "Parameter `{}` echoed an unescaped HTML probe (`{XSS_CANARY}`) in the HTML response.",
                target.param
            );
            d.remediation = "Encode untrusted output according to the HTML/attribute context and deploy a strict Content-Security-Policy.".to_owned();
            d.evidence = XSS_CANARY.to_owned();
            d.cwe = 79;
            d.wasc = 8;
            d.request = Some(req);
            d.response = Some(resp);
            let mut issue = d.build();
            issue.attack = XSS_CANARY.to_owned();
            issue.set_source("Rust active scan");
            self.emit_issues(vec![issue]);
        }
    }

    fn check_sqli(
        &mut self,
        target: &ActiveTarget,
        sqli: &SqlCatalogue,
        baseline: &BaselineProfile,
        strength: &str,
    ) {
        let payloads: &[&str] = if strength.eq_ignore_ascii_case("LOW") {
            &["'"]
        } else if strength.eq_ignore_ascii_case("HIGH") || strength.eq_ignore_ascii_case("INSANE") {
            &["'", "\"", "' OR '1'='1"]
        } else {
            &["'", "\""]
        };
        for &payload in payloads {
            let Some((url, service, req, resp)) = self.send_probe(target, payload) else {
                continue;
            };
            let body = String::from_utf8_lossy(resp.body());
            for (db_title, matched) in find_sqli_matches(sqli, &body) {
                if baseline.sqli_hits.contains(&db_title) {
                    continue;
                }
                let mut d = Issue::builder("SQL injection (error-based)");
                d.severity = Severity::High;
                d.confidence = Confidence::Certain;
                d.service = Some(service);
                d.path = path_with_query(&url);
                d.param = Some(target.param.clone());
                d.dedupe = Dedupe::Param;
                d.detail = format!(
                    "Parameter `{}` triggered a {db_title} database error signature (`{matched}`) not present in the baseline response.",
                    target.param
                );
                d.remediation =
                    "Use parameterized queries / prepared statements for all SQL data inputs."
                        .to_owned();
                d.evidence = matched;
                d.cwe = 89;
                d.wasc = 19;
                d.request = Some(req);
                d.response = Some(resp);
                let mut issue = d.build();
                issue.attack = payload.to_owned();
                issue.set_source("Rust active scan");
                self.emit_issues(vec![issue]);
                return;
            }
        }
    }

    fn check_path_traversal(&mut self, target: &ActiveTarget, baseline: &BaselineProfile) {
        for (payload, marker) in [
            ("../../../../etc/passwd", "root:x:0:0:"),
            ("..\\..\\..\\..\\windows\\win.ini", "[extensions]"),
        ] {
            let Some((url, service, req, resp)) = self.send_probe(target, payload) else {
                continue;
            };
            let body = String::from_utf8_lossy(resp.body());
            if body.contains(marker) && !baseline.body.contains(marker) {
                let mut d = Issue::builder("Path traversal");
                d.severity = Severity::High;
                d.confidence = Confidence::Certain;
                d.service = Some(service);
                d.path = path_with_query(&url);
                d.param = Some(target.param.clone());
                d.dedupe = Dedupe::Param;
                d.detail = format!(
                    "Parameter `{}` returned system file marker `{marker}` for traversal payload.",
                    target.param
                );
                d.remediation = "Validate file identifiers against an allowlist and never join user input directly into filesystem paths.".to_owned();
                d.evidence = marker.to_owned();
                d.cwe = 22;
                d.wasc = 33;
                d.request = Some(req);
                d.response = Some(resp);
                let mut issue = d.build();
                issue.attack = payload.to_owned();
                issue.set_source("Rust active scan");
                self.emit_issues(vec![issue]);
                return;
            }
        }
    }

    fn check_open_redirect(&mut self, target: &ActiveTarget) {
        let Some((url, service, req, resp)) = self.send_probe(target, REDIRECT_TARGET) else {
            return;
        };
        if !(300..400).contains(&resp.status_code()) {
            return;
        }
        if let Some(location) = resp.header("Location")
            && location
                .to_ascii_lowercase()
                .contains("kibo-redirect.invalid")
        {
            let mut d = Issue::builder("Open redirection");
            d.severity = Severity::Medium;
            d.confidence = Confidence::Certain;
            d.service = Some(service);
            d.path = path_with_query(&url);
            d.param = Some(target.param.clone());
            d.dedupe = Dedupe::Param;
            d.detail = format!(
                "Parameter `{}` controlled an HTTP redirect (`Location: {location}`).",
                target.param
            );
            d.remediation = "Validate redirect destinations against relative paths or an explicit domain allowlist.".to_owned();
            d.evidence = location;
            d.cwe = 601;
            d.wasc = 38;
            d.request = Some(req);
            d.response = Some(resp);
            let mut issue = d.build();
            issue.attack = REDIRECT_TARGET.to_owned();
            issue.set_source("Rust active scan");
            self.emit_issues(vec![issue]);
        }
    }

    fn check_ssti(&mut self, target: &ActiveTarget, baseline: &BaselineProfile, strength: &str) {
        if baseline.body.contains("603729") {
            return;
        }
        let payloads: &[&str] =
            if strength.eq_ignore_ascii_case("HIGH") || strength.eq_ignore_ascii_case("INSANE") {
                &["{{777*777}}", "${777*777}"]
            } else {
                &["{{777*777}}"]
            };
        for &payload in payloads {
            let Some((url, service, req, resp)) = self.send_probe(target, payload) else {
                continue;
            };
            let body = String::from_utf8_lossy(resp.body());
            if body.contains("603729") {
                let mut d = Issue::builder("Server-side template injection");
                d.severity = Severity::High;
                d.confidence = Confidence::Firm;
                d.service = Some(service);
                d.path = path_with_query(&url);
                d.param = Some(target.param.clone());
                d.dedupe = Dedupe::Param;
                d.detail = format!(
                    "Parameter `{}` evaluated arithmetic expression `{payload}` to `603729`.",
                    target.param
                );
                d.remediation = "Do not concatenate untrusted input into server-side template strings; pass data strictly through template context variables.".to_owned();
                d.evidence = "603729".to_owned();
                d.cwe = 1336;
                d.wasc = 20;
                d.request = Some(req);
                d.response = Some(resp);
                let mut issue = d.build();
                issue.attack = payload.to_owned();
                issue.set_source("Rust active scan");
                self.emit_issues(vec![issue]);
                return;
            }
        }
    }

    fn check_crlf(&mut self, target: &ActiveTarget) {
        let probe = "kibov7x\r\nX-Kibo-Injected: 1";
        let Some((url, service, req, resp)) = self.send_probe(target, probe) else {
            return;
        };
        if resp.header("X-Kibo-Injected").is_some() {
            let mut d = Issue::builder("CRLF / HTTP response header injection");
            d.severity = Severity::High;
            d.confidence = Confidence::Certain;
            d.service = Some(service);
            d.path = path_with_query(&url);
            d.param = Some(target.param.clone());
            d.dedupe = Dedupe::Param;
            d.detail = format!(
                "Parameter `{}` injected arbitrary HTTP response header `X-Kibo-Injected`.",
                target.param
            );
            d.remediation = "Reject or strip CR/LF characters before writing untrusted input into response headers.".to_owned();
            d.evidence = "X-Kibo-Injected: 1".to_owned();
            d.cwe = 113;
            d.wasc = 25;
            d.request = Some(req);
            d.response = Some(resp);
            let mut issue = d.build();
            issue.attack = probe.to_owned();
            issue.set_source("Rust active scan");
            self.emit_issues(vec![issue]);
        }
    }

    fn check_active_cors(&mut self, raw_url: &str) {
        let Ok(parsed) = Url::parse(raw_url) else {
            return;
        };
        let custom_ua = self.scan_cfg.options().user_agent.trim().to_owned();
        let timeouts = timeouts_for_secs(self.scan_cfg.options().audit_timeout_secs);
        let evil_origin = "https://evil.kibo.invalid";
        let headers = vec![("Origin".to_owned(), evil_origin.to_owned())];
        let Ok((url, service, req, resp, _)) = send_http_with_options(
            self.config,
            &custom_ua,
            timeouts,
            &self.scope,
            &self.pacer,
            Some(self.cancelled),
            parsed,
            "GET",
            None,
            None,
            &headers,
            &HashSet::new(),
            false,
        ) else {
            return;
        };
        let acao = resp
            .header("Access-Control-Allow-Origin")
            .unwrap_or_default();
        if acao.eq_ignore_ascii_case(evil_origin) {
            let creds = resp
                .header("Access-Control-Allow-Credentials")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
            let mut d =
                Issue::builder("Cross-origin resource sharing (arbitrary origin reflected)");
            d.severity = if creds {
                Severity::High
            } else {
                Severity::Medium
            };
            d.confidence = Confidence::Certain;
            d.service = Some(service);
            d.path = path_with_query(&url);
            d.dedupe = Dedupe::Site;
            d.detail = if creds {
                format!(
                    "Endpoint reflected untrusted `Origin: {evil_origin}` with `Access-Control-Allow-Credentials: true`."
                )
            } else {
                format!(
                    "Endpoint reflected untrusted `Origin: {evil_origin}` in `Access-Control-Allow-Origin`."
                )
            };
            d.remediation = "Validate `Origin` against a strict allowlist of trusted origins rather than echoing arbitrary values.".to_owned();
            d.evidence = acao;
            d.cwe = 942;
            d.wasc = 14;
            d.request = Some(req);
            d.response = Some(resp);
            let mut issue = d.build();
            issue.attack = format!("Origin: {evil_origin}");
            issue.set_source("Rust active scan");
            self.emit_issues(vec![issue]);
        }
    }
}

