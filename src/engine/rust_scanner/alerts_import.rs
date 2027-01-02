//! Saved alerts, external alert import, and `LiveRunner`.

use super::*;

pub(super) fn str_field<'a>(record: &'a Value, key: &str) -> Cow<'a, str> {
    match record.get(key) {
        Some(Value::String(s)) => Cow::Borrowed(s),
        Some(Value::Number(n)) => Cow::Owned(n.to_string()),
        Some(Value::Bool(b)) => Cow::Owned(b.to_string()),
        _ => Cow::Borrowed(""),
    }
}

pub(super) fn numeric(record: &Value, key: &str) -> i32 {
    str_field(record, key).trim().parse().unwrap_or(-1)
}

pub fn severity(risk: &str) -> Severity {
    match risk.trim().to_ascii_lowercase().as_str() {
        "high" => Severity::High,
        "medium" => Severity::Medium,
        "low" => Severity::Low,
        _ => Severity::Information,
    }
}

pub fn confidence(description: &str) -> Confidence {
    match description.trim().to_ascii_lowercase().as_str() {
        "high" | "confirmed" | "user confirmed" => Confidence::Certain,
        "medium" => Confidence::Firm,
        _ => Confidence::Tentative,
    }
}

/// Preserve the recorded path and query exactly, including percent escapes.
pub(super) fn path_of(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return "/".into();
    };
    let rest = rest.split('#').next().unwrap_or_default();
    match rest.find(['/', '?']) {
        Some(at) if rest.as_bytes()[at] == b'?' => format!("/{}", &rest[at..]),
        Some(at) => rest[at..].into(),
        None => "/".into(),
    }
}

pub(super) fn display_request(header: &str) -> Cow<'_, str> {
    let Some((line, headers)) = header.split_once('\n') else {
        return Cow::Borrowed(header);
    };
    let mut parts = line.splitn(3, ' ');
    if let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next())
    {
        if (target.starts_with("http://") || target.starts_with("https://"))
            && target.parse::<HttpService>().is_ok()
        {
            return Cow::Owned(format!("{method} {} {version}\n{headers}", path_of(target)));
        }
    }
    Cow::Borrowed(header)
}

pub(super) fn message(record: &Value, request: bool) -> Option<HttpMessage> {
    let (h, b) = if request {
        ("requestHeader", "requestBody")
    } else {
        ("responseHeader", "responseBody")
    };
    let header = str_field(record, h);
    if header.is_empty() {
        return None;
    }
    let formatted = if request {
        display_request(header.as_ref())
    } else {
        Cow::Borrowed(header.as_ref())
    };
    let mut raw = bytes::bytes(formatted.trim_end_matches(['\r', '\n']));
    raw.extend_from_slice(b"\r\n\r\n");
    raw.extend(bytes::bytes(&str_field(record, b)));
    Some(HttpMessage::new(raw))
}

#[derive(Clone)]
pub(super) struct Evidence {
    request: Option<HttpMessage>,
    response: Option<HttpMessage>,
}

impl Evidence {
    fn from_record(record: &Value) -> Self {
        Self {
            request: message(record, true),
            response: message(record, false),
        }
    }
}

/// Offline & archive alert/evidence mapper .
pub struct SavedAlerts<'a> {
    messages: &'a HashMap<String, Value>,
    evidence: HashMap<String, Evidence>,
}

impl<'a> SavedAlerts<'a> {
    pub fn new(messages: &'a HashMap<String, Value>) -> Self {
        Self {
            messages,
            evidence: HashMap::new(),
        }
    }

    pub fn import_json_str(json: &str) -> Result<Import, serde_json::Error> {
        let root: Value = serde_json::from_str(json)?;
        let messages = extract_messages(&root);
        let alerts = extract_alerts(&root);
        let mut importer = SavedAlerts::new(&messages);
        Ok(importer.import(&alerts))
    }

    /// Read a local JSON report export strictly read-only without mutating the source file.
    pub fn import_file(path: &Path) -> io::Result<Import> {
        let file = fs::File::open(path)?;
        let mut buf = Vec::new();
        io::Read::read_to_end(&mut file.take(MAX_REPORT_BYTES + 1), &mut buf)?;
        if buf.len() as u64 > MAX_REPORT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Saved report exceeds 64 MiB.",
            ));
        }
        let text = std::str::from_utf8(&buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Report is not UTF-8."))?;
        Self::import_json_str(text).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }

    fn build_details(&mut self, a: &Value) -> Result<(IssueDetails, String), &'static str> {
        if !a.is_object() {
            return Err("record is not a JSON object");
        }
        let mut name = str_field(a, "name");
        if name.is_empty() {
            name = str_field(a, "alert");
        }
        if name.is_empty() {
            return Err("missing alert name");
        }
        let url = str_field(a, "url");
        let Ok(service) = url.parse::<HttpService>() else {
            return Err("missing or invalid url");
        };
        let mut details = Issue::builder(name.into_owned());
        details.severity = severity(&str_field(a, "risk"));
        details.confidence = confidence(&str_field(a, "confidence"));
        details.service = Some(service);
        details.path = path_of(&url);
        let param = str_field(a, "param");
        details.param = (!param.is_empty()).then(|| param.into_owned());
        details.detail = str_field(a, "description").into_owned();
        details.background = str_field(a, "other").into_owned();
        details.remediation = str_field(a, "solution").into_owned();
        details.references = str_field(a, "reference").into_owned();
        details.evidence = str_field(a, "evidence").into_owned();
        details.cwe = numeric(a, "cweid");
        details.wasc = numeric(a, "wascid");
        details.module_id = numeric(a, "pluginId");
        let recorded = str_field(a, "attack");
        details.dedupe = if recorded.is_empty() {
            Dedupe::Site
        } else {
            details.detail.push_str("\n\nAttack: ");
            details.detail.push_str(&recorded);
            Dedupe::Param
        };
        collect_tags(a.get("tags"), &mut details.tags);
        let id = str_field(a, "messageId");
        if !id.is_empty() {
            if let Some(record) = self.messages.get(id.as_ref()).filter(|m| m.is_object()) {
                let pair = self
                    .evidence
                    .entry(id.into_owned())
                    .or_insert_with(|| Evidence::from_record(record));
                details.request = pair.request.clone();
                details.response = pair.response.clone();
            }
        }
        if details.request.is_none() {
            details.request = message(a, true);
        }
        if details.response.is_none() {
            details.response = message(a, false);
        }
        Ok((details, recorded.into_owned()))
    }

    pub fn map_alert(&mut self, a: &Value) -> Option<Issue> {
        let (details, recorded) = self.build_details(a).ok()?;
        let mut issue = details.build();
        issue.attack = recorded;
        Some(issue)
    }

    /// Group in first-seen order and keep every original observation, preserving tags
    /// and duplicate HTTP evidence across merged instances.
    pub fn import(&mut self, alerts: &[Value]) -> Import {
        struct DraftItem {
            details: IssueDetails,
            attack: String,
        }
        let mut index = HashMap::<String, usize>::new();
        let mut grouped: Vec<Vec<DraftItem>> = Vec::new();
        let mut result = Import::default();
        for (row, alert) in alerts.iter().enumerate() {
            let (details, attack) = match self.build_details(alert) {
                Ok(parsed) => parsed,
                Err(reason) => {
                    result.skipped.push(row);
                    result.diagnostics.push(SkippedRow {
                        row,
                        reason,
                        label: str_field(alert, "name")
                            .is_empty()
                            .then(|| str_field(alert, "alert").into_owned())
                            .unwrap_or_else(|| str_field(alert, "name").into_owned()),
                    });
                    continue;
                }
            };
            let key = {
                let preview = details.clone().build();
                preview.dedupe_key()
            };
            let group = *index.entry(key).or_insert_with(|| {
                grouped.push(Vec::new());
                grouped.len() - 1
            });
            grouped[group].push(DraftItem { details, attack });
        }
        for mut group in grouped {
            let mut built: Vec<Issue> = group
                .iter()
                .map(|item| {
                    let mut issue = item.details.clone().build();
                    issue.attack = item.attack.clone();
                    issue
                })
                .collect();
            let Some((best, _)) = built
                .iter()
                .enumerate()
                .min_by_key(|(_, issue)| issue.rank())
            else {
                continue;
            };
            group.swap(0, best);
            built.swap(0, best);
            if let Some((head_draft, tail_drafts)) = group.split_first_mut() {
                for other in tail_drafts {
                    for tag in &other.details.tags {
                        if !head_draft.details.tags.contains(tag) {
                            head_draft.details.tags.push(tag.clone());
                        }
                    }
                    if head_draft.details.request.is_none() {
                        head_draft.details.request = other.details.request.clone();
                    }
                    if head_draft.details.response.is_none() {
                        head_draft.details.response = other.details.response.clone();
                    }
                }
                let mut primary = head_draft.details.clone().build();
                primary.attack = head_draft.attack.clone();
                for other in built.iter().skip(1) {
                    let details = other.details();
                    primary.add_location(&details.path, details.param.as_deref());
                }
                built[0] = primary;
            }
            result.groups.push(built);
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedRow {
    pub row: usize,
    pub reason: &'static str,
    pub label: String,
}

#[derive(Default)]
pub struct Import {
    /// The first observation in each group also lists all affected locations.
    pub groups: Vec<Vec<Issue>>,
    /// Zero-based positions of records missing a name or usable service URL.
    pub skipped: Vec<usize>,
    /// Detailed reasons for every skipped record.
    pub diagnostics: Vec<SkippedRow>,
}

pub(super) fn collect_tags(value: Option<&Value>, out: &mut Vec<String>) {
    let Some(val) = value else {
        return;
    };
    match val {
        Value::Object(map) => {
            for k in map.keys() {
                if !out.contains(k) {
                    out.push(k.clone());
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(s) if !s.is_empty() && !out.contains(s) => out.push(s.clone()),
                    Value::Object(obj) => {
                        if let Some(name) = obj.get("name").and_then(Value::as_str) {
                            if !name.is_empty() && !out.contains(&name.to_owned()) {
                                out.push(name.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

pub(super) fn extract_messages(root: &Value) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    match root.get("messages") {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                out.insert(k.clone(), v.clone());
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                let id = str_field(item, "id");
                if !id.is_empty() {
                    out.insert(id.into_owned(), item.clone());
                }
            }
        }
        _ => {}
    }
    out
}

pub(super) fn extract_alerts(root: &Value) -> Vec<Value> {
    match root {
        Value::Array(items) => flatten_instances(items),
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("alerts") {
                return flatten_instances(items);
            }
            if let Some(Value::Array(sites)) = map.get("site") {
                let mut out = Vec::new();
                for site in sites {
                    if let Some(Value::Array(items)) = site.get("alerts") {
                        out.extend(flatten_instances(items));
                    }
                }
                return out;
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

pub(super) fn flatten_instances(alerts: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(alerts.len());
    for alert in alerts {
        let Some(Value::Array(instances)) = alert.get("instances") else {
            out.push(alert.clone());
            continue;
        };
        if instances.is_empty() {
            out.push(alert.clone());
            continue;
        }
        let Some(base) = alert.as_object() else {
            out.push(alert.clone());
            continue;
        };
        for inst in instances {
            let mut merged = base.clone();
            if let Some(inst_obj) = inst.as_object() {
                if let Some(uri) = inst_obj.get("uri") {
                    merged.insert("url".to_owned(), uri.clone());
                }
                for key in ["url", "param", "attack", "evidence", "messageId"] {
                    if let Some(val) = inst_obj.get(key) {
                        merged.insert(key.to_owned(), val.clone());
                    }
                }
            }
            out.push(Value::Object(merged));
        }
    }
    out
}

pub(super) struct LiveRunner {
    pub(super) id: u64,
    pub(super) config: LiveScanConfig,
    pub(super) tx: Sender<ScanUpdate>,
    pub(super) paused: Arc<AtomicBool>,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) passive: crate::engine::live_passive_scanner::LivePassiveScanner,
    pub(super) rule_feed: crate::engine::rule_feed::RuleFeed,
    pub(super) rule_progress: crate::core::rule_progress::RuleProgress,
    pub(super) seen_urls: HashSet<String>,
    pub(super) msg_offset: usize,
    pub(super) issues_found: usize,
    pub(super) watch: crate::engine::crawl_watch::LiveBrowserWatch,
}

pub(super) enum StageKind<'a> {
    Spider { source: &'a str },
    ActiveScan { source: &'a str },
}

impl LiveRunner {
    fn emit_progress(&self, phase: ScanPhase, percent: u8, message: impl Into<String>) {
        let _ = self.tx.send(ScanUpdate::Progress(ScanProgress {
            phase,
            percent,
            urls_found: self.seen_urls.len(),
            issues_found: self.issues_found,
            message: message.into(),
        }));
    }

    fn finish_with(&self, phase: ScanPhase, message: impl Into<String>) {
        let msg = message.into();
        let _ = self.tx.send(ScanUpdate::Log(msg.clone()));
        self.emit_progress(
            phase,
            if phase == ScanPhase::Finished { 100 } else { 0 },
            msg,
        );
        let _ = self.tx.send(ScanUpdate::Done(phase));
    }

    pub(super) fn execute(&mut self) {
        self.emit_progress(
            ScanPhase::Starting,
            0,
            format!(
                "Connecting external scanner endpoint for {}",
                self.config.seed_url
            ),
        );

        let daemon = match self.connect_daemon() {
            Ok(d) => d,
            Err(err) => {
                self.finish_with(ScanPhase::Failed, err);
                return;
            }
        };

        let run_result = self.run_stages(daemon.api());
        match run_result {
            Ok(()) if self.cancelled.load(Ordering::Acquire) => {
                self.finish_with(ScanPhase::Cancelled, "External scan cancelled.");
            }
            Ok(()) => {
                self.finish_with(
                    ScanPhase::Finished,
                    format!(
                        "Completed: {} URL(s), {} issue(s)",
                        self.seen_urls.len(),
                        self.issues_found
                    ),
                );
            }
            Err(err) if self.cancelled.load(Ordering::Acquire) => {
                let _ = self.tx.send(ScanUpdate::Log(err));
                self.finish_with(ScanPhase::Cancelled, "External scan cancelled.");
            }
            Err(err) => {
                self.finish_with(ScanPhase::Failed, err);
            }
        }
        drop(daemon);
    }

    fn connect_daemon(&self) -> Result<KiboScanDaemon, String> {
        let Some(url) = self
            .config
            .engine_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err(
                "No external engine_url specified; built-in scans run natively via rust_scanner."
                    .to_owned(),
            );
        };
        let daemon = KiboScanDaemon::attach(url, self.config.engine_api_key.as_str())?;
        let ver = daemon.api().core_version()?;
        let _ = self.tx.send(ScanUpdate::Log(format!(
            "Attached to external HTTP scan endpoint {ver} at {url}"
        )));
        Ok(daemon)
    }

    fn run_stages(&mut self, api: &KiboScanApiClient) -> Result<(), String> {
        let context_name = format!("Kibo scope {}", self.id);
        let _ = api.remove_context(&context_name);
        let context_id = api.new_context(&context_name)?;
        if self.config.scope_includes.is_empty() {
            if let Ok(origin) = self.config.seed_url.parse::<HttpService>() {
                let regex = format!(
                    "^{}://{}(:[0-9]+)?(/.*)?$",
                    regex_escape(origin.protocol()),
                    regex_escape(origin.host()),
                );
                api.include_in_context(&context_name, &regex)?;
            }
        } else {
            for inc in &self.config.scope_includes {
                api.include_in_context(&context_name, inc)?;
            }
        }
        for exc in &self.config.scope_excludes {
            api.exclude_from_context(&context_name, exc)?;
        }
        api.set_context_in_scope(&context_name, true)?;
        api.core_access_url(&self.config.seed_url)?;

        if self.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }

        if matches!(
            self.config.mode,
            ScanMode::CrawlOnly | ScanMode::CrawlAndAudit
        ) {
            let spider_id = api.spider_scan(&self.config.seed_url, 0, Some(&context_name))?;
            self.poll_stage(
                api,
                &spider_id,
                StageKind::Spider {
                    source: "Scanner crawl",
                },
            )?;
        }

        if self.cancelled.load(Ordering::Acquire) {
            return Ok(());
        }

        if matches!(
            self.config.mode,
            ScanMode::CrawlAndAudit | ScanMode::ActiveAuditOnly
        ) {
            let ascan_id = api.active_scan_in_context(&self.config.seed_url, Some(&context_id))?;
            self.poll_stage(
                api,
                &ascan_id,
                StageKind::ActiveScan {
                    source: "Scanner active scan",
                },
            )?;
        }

        Ok(())
    }

    fn poll_stage(
        &mut self,
        api: &KiboScanApiClient,
        scan_id: &str,
        kind: StageKind<'_>,
    ) -> Result<(), String> {
        let mut engine_paused = false;
        let phase = match kind {
            StageKind::Spider { .. } => ScanPhase::Crawling,
            StageKind::ActiveScan { .. } => ScanPhase::Auditing,
        };
        let source_label = match kind {
            StageKind::Spider { source } | StageKind::ActiveScan { source } => source,
        };
        let base_origin = self
            .config
            .seed_url
            .parse::<HttpService>()
            .map(|s| s.url())
            .unwrap_or_else(|_| self.config.seed_url.clone());

        loop {
            if self.cancelled.load(Ordering::Acquire) {
                match kind {
                    StageKind::Spider { .. } => {
                        let _ = api.spider_stop(scan_id);
                    }
                    StageKind::ActiveScan { .. } => {
                        let _ = api.active_scan_stop(scan_id);
                    }
                }
                return Ok(());
            }

            let want_pause = self.paused.load(Ordering::Acquire);
            if want_pause && !engine_paused {
                match kind {
                    StageKind::Spider { .. } => api.spider_pause(scan_id)?,
                    StageKind::ActiveScan { .. } => api.active_scan_pause(scan_id)?,
                }
                engine_paused = true;
                let _ = self.tx.send(ScanUpdate::Paused(true));
                self.emit_progress(phase, 0, format!("{} (Paused)", phase.label()));
            } else if !want_pause && engine_paused {
                match kind {
                    StageKind::Spider { .. } => api.spider_resume(scan_id)?,
                    StageKind::ActiveScan { .. } => api.active_scan_resume(scan_id)?,
                }
                engine_paused = false;
                let _ = self.tx.send(ScanUpdate::Paused(false));
            }

            let status = if want_pause {
                -1
            } else {
                match kind {
                    StageKind::Spider { .. } => api.spider_status(scan_id)?,
                    StageKind::ActiveScan { .. } => api.active_scan_status(scan_id)?,
                }
            };

            if let StageKind::Spider { .. } = kind
                && let Ok(urls) = api.spider_results(scan_id)
            {
                for url in urls {
                    self.seen_urls.insert(url);
                }
            }

            self.drain_messages(api, &base_origin, source_label);
            self.drain_alerts(api, source_label);
            if matches!(kind, StageKind::ActiveScan { .. }) {
                self.drain_rule_steps(api, scan_id);
            }
            if !want_pause
                && self.config.capture_browser_screenshots
                && !self.config.cdp_ports.is_empty()
            {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(i64::MAX as u128) as i64;
                if let Some(shot) = self.watch.look_ports_for_site(
                    &self.config.cdp_ports,
                    now_ms,
                    &self.config.seed_url,
                ) {
                    send_page_shot(&self.tx, shot);
                }
            }

            if status >= 0 {
                let pct = status.clamp(0, 100) as u8;
                self.emit_progress(phase, pct, format!("{}: {pct}%", phase.label()));
                if pct >= 100 {
                    return Ok(());
                }
            }
            thread::sleep(self.config.poll_interval);
        }
    }

    fn drain_messages(&mut self, api: &KiboScanApiClient, base_origin: &str, tool_label: &str) {
        let Ok(rows) = api.messages(base_origin, self.msg_offset, 50) else {
            return;
        };
        if rows.is_empty() {
            return;
        }
        self.msg_offset += rows.len();
        let mut entries = Vec::with_capacity(rows.len());
        for row in &rows {
            if let Some(entry) = kibo_scan_message_to_entry(row, &self.config.seed_url, tool_label) {
                self.seen_urls.insert(entry.url.as_str().to_owned());
                entries.push(entry);
            }
        }
        if !entries.is_empty() {
            let _ = self.tx.send(ScanUpdate::Entries(entries));
        }
    }

    fn drain_alerts(&mut self, api: &KiboScanApiClient, source_label: &str) {
        let Some(budget) = NonZeroUsize::new(4) else {
            return;
        };
        let msgs = HashMap::new();
        if let Ok(mut review) = self.passive.poll_live(api, &msgs, budget)
            && !review.issues.is_empty()
        {
            for issue in &mut review.issues {
                issue.set_source(source_label);
            }
            self.issues_found += review.issues.len();
            let _ = self.tx.send(ScanUpdate::Issues(review.issues));
        }
    }

    fn drain_rule_steps(&mut self, api: &KiboScanApiClient, scan_id: &str) {
        let mut client = api.clone();
        if client.gate_version() < crate::engine::rule_feed::NEEDS_GATE {
            return;
        }
        let before = self.rule_progress.version();
        if self
            .rule_feed
            .pull_archive(&mut client, scan_id, &mut self.rule_progress)
            .is_ok()
            && self.rule_progress.version() != before
        {
            let _ = self.tx.send(ScanUpdate::RuleProgress {
                run_id: self.id,
                saved: self.rule_progress.save(),
            });
        }
    }
}

pub(super) fn kibo_scan_message_to_entry(row: &Value, fallback_url: &str, tool_label: &str) -> Option<Entry> {
    let req_hdr = str_field(row, "requestHeader");
    if req_hdr.is_empty() {
        return None;
    }
    let req_body = str_field(row, "requestBody");
    let resp_hdr = str_field(row, "responseHeader");
    let resp_body = str_field(row, "responseBody");
    let first_line = req_hdr.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let target = parts.next().unwrap_or(fallback_url);
    let url_str = if target.starts_with("http://") || target.starts_with("https://") {
        target
    } else {
        fallback_url
    };
    let url = Url::parse(url_str).ok()?;
    let status = resp_hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let request = if req_body.is_empty() {
        format!("{}\r\n\r\n", req_hdr.trim_end())
    } else {
        format!("{}\r\n\r\n{}", req_hdr.trim_end(), req_body)
    };
    let response = if resp_hdr.is_empty() {
        String::new()
    } else if resp_body.is_empty() {
        format!("{}\r\n\r\n", resp_hdr.trim_end())
    } else {
        format!("{}\r\n\r\n{}", resp_hdr.trim_end(), resp_body)
    };
    let msg_id = str_field(row, "id");
    let tx_id = if msg_id.is_empty() {
        format!("scan:{method}:{url}")
    } else {
        format!("scan:{msg_id}:{url}")
    };
    Some(Entry {
        transaction_id: Some(tx_id),
        tool: Some(tool_label.to_owned()),
        http_encoding: [PayloadEncoding::Utf8, PayloadEncoding::Utf8],
        original_http_encoding: None,
        response_bytes: None,
        server_ip: None,
        listener_port: None,
        edited: None,
        time: chrono::Local::now().to_rfc3339(),
        duration_ms: None,
        method,
        url,
        status,
        request,
        response,
        original_request: None,
        original_response: None,
        annotation: None,
        highlight: None,
        frames: Vec::new(),
    })
}

pub(super) fn regex_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Checks whether a URL requests a service WSDL description rather than an attack payload.
pub fn asks_for_wsdl(url: &str) -> bool {
    let Some((_, raw_query)) = url.split_once('?') else {
        return false;
    };
    let query = raw_query
        .split_once('#')
        .map_or(raw_query, |(before, _)| before);
    query.split('&').any(|part| {
        let name = part.split_once('=').map_or(part, |(k, _)| k);
        (name.eq_ignore_ascii_case("wsdl") || name.eq_ignore_ascii_case("singleWsdl"))
            && (!part.contains('=') || part.ends_with('='))
    })
}

/// Extracts `<loc>` addresses from a sitemap XML document in document order without regex backtracking.
pub fn sitemap_locations(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(open_rel) = lower[cursor..].find("<loc>") {
        let start = cursor + open_rel + 5;
        let Some(close_rel) = lower[start..].find("</loc>") else {
            break;
        };
        let end = start + close_rel;
        let Some(raw_loc) = xml.get(start..end) else {
            break;
        };
        let mut loc = raw_loc.trim();
        if loc
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<![CDATA["))
        {
            loc = &loc[9..];
        }
        if let Some(stripped) = loc.strip_suffix("]]>") {
            loc = stripped;
        }
        let cleaned = loc
            .trim()
            .replace("&amp;", "&")
            .replace("&apos;", "'")
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">");
        if !cleaned.trim().is_empty() {
            out.push(cleaned);
        }
        cursor = end + 6;
    }
    out
}

/// Converts connect/read millisecond limits into the engine's request timeout in seconds (`0` = unlimited).
pub fn global_timeout_secs(connect_ms: i32, read_ms: i32) -> i32 {
    if connect_ms == i32::MAX || read_ms == i32::MAX {
        return 0;
    }
    let max_ms = connect_ms.max(read_ms).max(0) as u32;
    max_ms.div_ceil(1000).max(1) as i32
}

/// Returns the reason a crawl stopped at a configured location/request cap, or `None` within limits.
pub fn crawl_cap(options: &Options, locations: i32, requests: i32) -> Option<String> {
    if options.max_locations > 0 && locations >= options.max_locations {
        return Some(format!(
            "Crawl stopped at its limit of {} unique locations",
            options.max_locations
        ));
    }
    if options.max_requests > 0 && requests >= options.max_requests {
        return Some(format!(
            "Crawl stopped at its limit of {} requests",
            options.max_requests
        ));
    }
    None
}

/// True when an external request recorded by a headless crawl was triggered on behalf of an in-scope page.
pub fn called_by_scan<F>(
    referer: Option<&str>,
    origin: Option<&str>,
    of_scan: F,
    called: &HashSet<String>,
) -> bool
where
    F: Fn(&str) -> bool,
{
    for raw in [referer, origin].into_iter().flatten() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(svc) = trimmed.parse::<HttpService>() {
            let site = svc.url();
            if of_scan(&site) || called.contains(&site) {
                return true;
            }
        }
    }
    false
}

/// True when an answer was synthesized by the crawl scope blocker rather than the remote target.
pub fn refused_by_engine(res: &HttpMessage) -> bool {
    if res.status_code() != 403 {
        return false;
    }
    res.body_text().contains("Out of AJAX Spider scope")
}

/// True for non-navigation resource GET/HEAD/OPTIONS calls a page triggers automatically.
pub fn is_resource_call(req: &HttpMessage) -> bool {
    if req
        .header("Sec-Fetch-Mode")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("navigate"))
    {
        return false;
    }
    if req.header("Sec-Fetch-Dest").is_some_and(|v| {
        let lower = v.trim().to_ascii_lowercase();
        lower == "document" || lower.contains("frame")
    }) {
        return false;
    }
    if req.header("Upgrade-Insecure-Requests").is_some() {
        return false;
    }
    if req
        .header("Accept")
        .is_some_and(|v| v.trim().to_ascii_lowercase().starts_with("text/html"))
    {
        return false;
    }
    let method = req.method();
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("OPTIONS")
}

// ---------------------------------------------------------------------------
// Consolidated rule archive, JSON API client & engine session lifecycle
// (Kibo HTTP scanner client / engine adapter)
// ---------------------------------------------------------------------------

pub fn field<'a>(row: &'a Value, key: &str) -> Option<Cow<'a, str>> {
    match row.get(key)? {
        Value::String(text) => Some(Cow::Borrowed(text)),
        Value::Number(number) => Some(Cow::Owned(number.to_string())),
        Value::Bool(flag) => Some(Cow::Borrowed(if *flag { "true" } else { "false" })),
        _ => None,
    }
}

pub fn int_of(row: &Value, key: &str) -> i32 {
    field(row, key)
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(-1)
}

pub fn arr<'a>(row: &'a Value, key: &str) -> &'a [Value] {
    row.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Group saved messages by host, raw path and the sorted, distinct parameter names.
/// Retain the spelling of percent escapes and dot segments in the original path.
pub fn node_key(raw: &str) -> String {
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return raw.to_owned();
    }
    let document = raw.split('#').next().unwrap_or_default();
    let (address, query) = document.split_once('?').unwrap_or((document, ""));
    let mut key = String::new();
    let authority = address.strip_prefix("//").or_else(|| {
        let (scheme, rest) = address.split_once("://")?;
        (!scheme.contains('/')).then_some(rest)
    });
    if let Some(rest) = authority {
        let end = rest.find('/').unwrap_or(rest.len());
        let host_port = rest[..end].rsplit('@').next().unwrap_or_default();
        let host = if host_port.starts_with('[') {
            let Some(close) = host_port.find(']') else {
                return raw.to_owned();
            };
            &host_port[..=close]
        } else {
            host_port.split(':').next().unwrap_or_default()
        };
        if Url::parse(&format!("http://{host_port}/")).is_err() {
            return raw.to_owned();
        }
        key.push_str(host);
        key.push_str(&rest[end..]);
    } else {
        key.push_str(address);
    }
    if !query.is_empty() {
        let names: BTreeSet<_> = query
            .split('&')
            .filter(|s| !s.is_empty())
            .map(|pair| pair.split_once('=').map_or(pair, |(name, _)| name))
            .collect();
        if !names.is_empty() {
            key.push('?');
            key.push_str(&names.into_iter().collect::<Vec<_>>().join("&"));
        }
    }
    key
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowProblem {
    /// One-based row in the source document.
    pub row: usize,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct RuleArchive {
    pub rows: Vec<Value>,
    pub skipped: Vec<RowProblem>,
}

impl RuleArchive {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_local(path).map_err(|e| e.to_string())?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let root: Value = serde_json::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
        )
        .map_err(|e| format!("Invalid JSON at line {}, column {}.", e.line(), e.column()))?;
        let rows = match root {
            Value::Array(rows) => rows,
            Value::Object(mut document) => match document.remove("scanners") {
                Some(Value::Array(rows)) => rows,
                _ => return Err("Expected a scanners array.".into()),
            },
            _ => return Err("Expected a rule list or a document containing scanners.".into()),
        };
        let mut accepted = Vec::new();
        let mut skipped = Vec::new();
        for (index, value) in rows.into_iter().enumerate() {
            let valid_id = match value.get("id") {
                Some(Value::String(s)) => !s.trim().is_empty(),
                Some(Value::Number(n)) => n.as_i64().is_some() || n.as_u64().is_some(),
                _ => false,
            };
            let valid_enabled = field(&value, "enabled").is_some_and(|s| {
                let t = s.trim();
                t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false")
            });
            let reason = if !value.is_object() {
                "Expected an object"
            } else if !valid_id {
                "Missing rule ID"
            } else if !valid_enabled {
                "Missing or invalid enabled flag"
            } else {
                accepted.push(value);
                continue;
            };
            skipped.push(RowProblem {
                row: index + 1,
                reason,
            });
        }
        if accepted.is_empty() && !skipped.is_empty() {
            return Err(format!(
                "No readable rules in {} rows. First error on row {}: {}.",
                skipped.len(),
                skipped[0].row,
                skipped[0].reason
            ));
        }
        Ok(Self {
            rows: accepted,
            skipped,
        })
    }
}

/// Live HTTP/1.x client for optional external scanner JSON endpoints.
#[derive(Clone, Debug)]
pub struct KiboScanApiClient {
    service: HttpService,
    api_key: String,
    timeout: Duration,
    cached_gate: Arc<std::sync::atomic::AtomicU32>,
}

impl KiboScanApiClient {
    pub fn new(base_url: &str, api_key: impl Into<String>) -> Result<Self, String> {
        let parsed =
            Url::parse(base_url.trim()).map_err(|e| format!("invalid endpoint URL: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "endpoint URL has no host".to_owned())?;
        let secure = parsed.scheme().eq_ignore_ascii_case("https");
        let port = parsed
            .port_or_known_default()
            .unwrap_or(if secure { 443 } else { 80 });
        Ok(Self {
            service: HttpService::new(host, port, secure),
            api_key: api_key.into(),
            timeout: Duration::from_secs(15),
            cached_gate: Arc::new(std::sync::atomic::AtomicU32::new(u32::MAX)),
        })
    }

    pub fn call(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        let mut query = Vec::with_capacity(params.len() + 1);
        if !self.api_key.is_empty() {
            query.push(format!(
                "apikey={}",
                utf8_percent_encode(&self.api_key, NON_ALPHANUMERIC)
            ));
        }
        for (k, v) in params {
            query.push(format!(
                "{}={}",
                utf8_percent_encode(k, NON_ALPHANUMERIC),
                utf8_percent_encode(v, NON_ALPHANUMERIC)
            ));
        }
        let target = if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{}", query.join("&"))
        };
        let host_hdr = if self.service.is_default_port() {
            self.service.host().to_owned()
        } else {
            format!("{}:{}", self.service.host(), self.service.port())
        };
        let req = HttpMessage::new(
            format!("GET {target} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n")
                .into_bytes(),
        );
        let (resp, _, _) = send_http1_tcp(&self.service, &req, self.timeout, self.timeout, None)?;
        if resp.status_code() >= 400 {
            return Err(format!("Endpoint API HTTP {}", resp.status_code()));
        }
        serde_json::from_slice(resp.body()).map_err(|e| format!("invalid endpoint JSON: {e}"))
    }

    fn checked_call(&self, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        let v = self.call(path, params)?;
        if let Some(code) = field(&v, "code").filter(|c| !c.is_empty()) {
            let msg = field(&v, "message").unwrap_or_else(|| code.clone());
            let detail = field(&v, "detail").unwrap_or_default();
            return Err(if detail.is_empty() {
                msg.into_owned()
            } else {
                format!("{msg} ({detail})")
            });
        }
        Ok(v)
    }

    pub fn base_url(&self) -> String {
        self.service.url()
    }

    pub fn core_version(&self) -> Result<String, String> {
        let v = self.checked_call("/JSON/core/view/version/", &[])?;
        field(&v, "version")
            .map(Cow::into_owned)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing core version".to_owned())
    }

    pub fn core_access_url(&self, url: &str) -> Result<(), String> {
        self.checked_call(
            "/JSON/core/action/accessUrl/",
            &[("url", url), ("followRedirects", "true")],
        )
        .map(|_| ())
    }

    pub fn core_shutdown(&self) -> Result<(), String> {
        self.call("/JSON/core/action/shutdown/", &[]).map(|_| ())
    }

    pub fn new_context(&self, name: &str) -> Result<String, String> {
        let v = self.checked_call("/JSON/context/action/newContext/", &[("contextName", name)])?;
        field(&v, "contextId")
            .map(Cow::into_owned)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing contextId".to_owned())
    }

    pub fn remove_context(&self, name: &str) -> Result<(), String> {
        self.call(
            "/JSON/context/action/removeContext/",
            &[("contextName", name)],
        )
        .map(|_| ())
    }

    pub fn include_in_context(&self, name: &str, regex: &str) -> Result<(), String> {
        self.checked_call(
            "/JSON/context/action/includeInContext/",
            &[("contextName", name), ("regex", regex)],
        )
        .map(|_| ())
    }

    pub fn exclude_from_context(&self, name: &str, regex: &str) -> Result<(), String> {
        self.checked_call(
            "/JSON/context/action/excludeFromContext/",
            &[("contextName", name), ("regex", regex)],
        )
        .map(|_| ())
    }

    pub fn set_context_in_scope(&self, name: &str, in_scope: bool) -> Result<(), String> {
        let flag = if in_scope { "true" } else { "false" };
        self.checked_call(
            "/JSON/context/action/setContextInScope/",
            &[("contextName", name), ("booleanInScope", flag)],
        )
        .map(|_| ())
    }

    pub fn urls(&self, baseurl: &str) -> Result<Vec<String>, String> {
        let v = self.call("/JSON/core/view/urls/", &[("baseurl", baseurl)])?;
        Ok(arr(&v, "urls")
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect())
    }

    pub fn messages(
        &self,
        baseurl: &str,
        start: usize,
        count: usize,
    ) -> Result<Vec<Value>, String> {
        let s = start.to_string();
        let c = count.to_string();
        let v = self.call(
            "/JSON/core/view/messages/",
            &[("baseurl", baseurl), ("start", &s), ("count", &c)],
        )?;
        Ok(arr(&v, "messages").to_vec())
    }

    pub fn number_of_messages(&self, baseurl: &str) -> Result<i32, String> {
        let v = self.call("/JSON/core/view/numberOfMessages/", &[("baseurl", baseurl)])?;
        Ok(int_of(&v, "numberOfMessages"))
    }

    pub fn gate_version(&self) -> u32 {
        let cached = self.cached_gate.load(Ordering::Acquire);
        if cached != u32::MAX {
            return cached;
        }
        let detected = self
            .call("/JSON/autoupdate/view/installedAddons/", &[])
            .ok()
            .and_then(|v| {
                arr(&v, "installedAddons")
                    .iter()
                    .find(|a| field(a, "id").as_deref() == Some("kibogate"))
                    .and_then(|a| field(a, "version"))
                    .and_then(|ver| ver.split('.').next()?.parse::<u32>().ok())
            })
            .unwrap_or(0);
        self.cached_gate.store(detected, Ordering::Release);
        detected
    }

    pub fn active_scan_start(&self, url: &str) -> Result<String, String> {
        self.active_scan_in_context(url, None)
    }

    pub fn active_scan_in_context(
        &self,
        url: &str,
        context_id: Option<&str>,
    ) -> Result<String, String> {
        let in_scope = if context_id.is_some() {
            "true"
        } else {
            "false"
        };
        let mut params = vec![("url", url), ("recurse", "true"), ("inScopeOnly", in_scope)];
        if let Some(cid) = context_id {
            params.push(("contextId", cid));
        }
        let v = self.checked_call("/JSON/ascan/action/scan/", &params)?;
        field(&v, "scan")
            .map(Cow::into_owned)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing scan id".to_owned())
    }

    pub fn active_scan_status(&self, scan_id: &str) -> Result<i32, String> {
        let v = self.call("/JSON/ascan/view/status/", &[("scanId", scan_id)])?;
        Ok(int_of(&v, "status"))
    }

    pub fn active_scan_pause(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/ascan/action/pause/", &[("scanId", scan_id)])
            .map(|_| ())
    }

    pub fn active_scan_resume(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/ascan/action/resume/", &[("scanId", scan_id)])
            .map(|_| ())
    }

    pub fn active_scan_stop(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/ascan/action/stop/", &[("scanId", scan_id)])
            .map(|_| ())
    }

    pub fn spider_start(&self, url: &str) -> Result<String, String> {
        self.spider_scan(url, 0, None)
    }

    pub fn spider_scan(
        &self,
        url: &str,
        max_children: usize,
        context_name: Option<&str>,
    ) -> Result<String, String> {
        let mc = max_children.to_string();
        let mut params = vec![("url", url), ("maxChildren", &mc), ("recurse", "true")];
        if let Some(ctx) = context_name {
            params.push(("contextName", ctx));
        }
        let v = self.checked_call("/JSON/spider/action/scan/", &params)?;
        field(&v, "scan")
            .map(Cow::into_owned)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing spider id".to_owned())
    }

    pub fn spider_status(&self, scan_id: &str) -> Result<i32, String> {
        let v = self.call("/JSON/spider/view/status/", &[("scanId", scan_id)])?;
        Ok(int_of(&v, "status"))
    }

    pub fn spider_results(&self, scan_id: &str) -> Result<Vec<String>, String> {
        let v = self.call("/JSON/spider/view/results/", &[("scanId", scan_id)])?;
        Ok(arr(&v, "results")
            .iter()
            .filter_map(|row| {
                row.as_str()
                    .map(str::to_owned)
                    .or_else(|| field(row, "url").map(Cow::into_owned))
            })
            .collect())
    }

    pub fn spider_pause(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/spider/action/pause/", &[("scanId", scan_id)])
            .map(|_| ())
    }

    pub fn spider_resume(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/spider/action/resume/", &[("scanId", scan_id)])
            .map(|_| ())
    }

    pub fn spider_stop(&self, scan_id: &str) -> Result<(), String> {
        self.call("/JSON/spider/action/stop/", &[("scanId", scan_id)])
            .map(|_| ())
    }
}

impl crate::engine::alert_feed::Archive for KiboScanApiClient {
    type Error = String;

    fn version(&self) -> u32 {
        self.gate_version()
    }

    fn legacy(&self, base: &str, limit: usize) -> Result<Vec<Value>, Self::Error> {
        let count = limit.to_string();
        let v = self.call(
            "/JSON/core/view/alerts/",
            &[("baseurl", base), ("start", "0"), ("count", &count)],
        )?;
        Ok(arr(&v, "alerts").to_vec())
    }

    fn page_after(&self, last: i64, base: &str) -> Result<crate::engine::alert_feed::Page, Self::Error> {
        let after = last.to_string();
        let v = self.call(
            "/JSON/kibogate/view/alertIds/",
            &[("after", &after), ("baseurl", base)],
        )?;
        let ids = field(&v, "ids")
            .unwrap_or_default()
            .split(',')
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();
        Ok(crate::engine::alert_feed::Page {
            ids,
            last: field(&v, "last")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(last),
            top: field(&v, "top")
                .and_then(|s| s.trim().parse::<i64>().ok())
                .unwrap_or(-1),
        })
    }

    fn record(&self, id: i64) -> Result<Option<Value>, Self::Error> {
        let id_str = id.to_string();
        match self.call("/JSON/core/view/alert/", &[("id", &id_str)]) {
            Ok(v) => Ok(v.get("alert").cloned()),
            Err(err) if err.contains("400") => Ok(None),
            Err(err) => Err(err),
        }
    }
}

impl crate::engine::rule_feed::RuleArchive for KiboScanApiClient {
    type Error = String;

    fn version(&self) -> u32 {
        self.gate_version()
    }

    fn steps(
        &mut self,
        task: &str,
        next: usize,
        names: usize,
        addresses: usize,
    ) -> Result<crate::engine::rule_feed::RuleSteps, Self::Error> {
        let next_s = next.to_string();
        let names_s = names.to_string();
        let addrs_s = addresses.to_string();
        let v = self.call(
            "/JSON/kibogate/view/ruleSteps/",
            &[
                ("scanId", task),
                ("next", &next_s),
                ("names", &names_s),
                ("addresses", &addrs_s),
            ],
        )?;
        serde_json::from_value(v).map_err(|e| format!("invalid ruleSteps JSON: {e}"))
    }
}

pub(super) const MANIFEST_LIMIT: u64 = 1_000_000;

pub fn candidate_dirs(home: &Path, cwd: &Path) -> [PathBuf; 3] {
    [
        home.join(".kibo/engine"),
        cwd.join("engine"),
        PathBuf::from("/usr/share/kibo"),
    ]
}

pub(super) fn files(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            out.push(entry.path());
        }
    }
    out.sort();
    Ok(out)
}

pub(super) fn id_of(file: &Path) -> Option<&str> {
    let (id, _) = file
        .file_name()?
        .to_str()?
        .strip_suffix(".kibo-addon")?
        .split_once('-')?;
    (!id.is_empty()).then_some(id)
}

pub fn addon_version(file: &Path) -> Option<&str> {
    let stem = file.file_name()?.to_str()?.strip_suffix(".kibo-addon")?;
    stem.splitn(3, '-').nth(2)
}

pub(super) fn read_ids(dir: &Path) -> io::Result<Vec<String>> {
    Ok(files(dir)?
        .iter()
        .filter_map(|file| id_of(file).map(str::to_owned))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub active: usize,
    pub passive: usize,
    pub dependencies: BTreeSet<String>,
}

pub(super) fn malformed() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid add-on manifest")
}

impl Manifest {
    pub fn parse(xml: &str) -> io::Result<Self> {
        if xml.len() as u64 > MANIFEST_LIMIT {
            return Err(malformed());
        }
        let mut reader = XmlReader::from_str(xml);
        let mut manifest = Self::default();
        let mut depth = 0usize;
        let mut dependencies = None;
        let mut id_depth = None;
        let mut id = String::new();
        let mut root = false;
        loop {
            let event = reader.read_event().map_err(|_| malformed())?;
            match event {
                XmlEvent::Start(ref tag) | XmlEvent::Empty(ref tag) => {
                    if depth == 0 {
                        if root {
                            return Err(malformed());
                        }
                        root = true;
                    }
                    let empty = matches!(&event, XmlEvent::Empty(_));
                    match tag.local_name().as_ref() {
                        "ascanrule" => manifest.active += 1,
                        "pscanrule" => manifest.passive += 1,
                        "dependencies" if !empty => dependencies = Some(depth + 1),
                        "id" if !empty && dependencies.is_some() => {
                            id.clear();
                            id_depth = Some(depth + 1);
                        }
                        _ => {}
                    }
                    if !empty {
                        depth += 1;
                    }
                }
                XmlEvent::Text(text) => {
                    let value = text.as_ref();
                    if depth == 0 && !value.trim().is_empty() {
                        return Err(malformed());
                    }
                    if id_depth == Some(depth) {
                        id.push_str(value);
                    }
                }
                XmlEvent::End(_) => {
                    if id_depth == Some(depth) {
                        let value = id.trim();
                        if !value.is_empty() && !value.chars().any(char::is_whitespace) {
                            manifest.dependencies.insert(value.into());
                        }
                        id_depth = None;
                    }
                    if dependencies == Some(depth) {
                        dependencies = None;
                    }
                    depth = depth.checked_sub(1).ok_or_else(malformed)?;
                }
                XmlEvent::DocType(_) => return Err(malformed()),
                XmlEvent::Eof if root && depth == 0 => return Ok(manifest),
                XmlEvent::Eof => return Err(malformed()),
                _ => {}
            }
        }
    }

    pub fn read(file: &Path) -> io::Result<Self> {
        let mut zip = ZipArchive::new(fs::File::open(file)?).map_err(|_| malformed())?;
        let entry = zip.by_name("ZapAddOn.xml").map_err(|_| malformed())?;
        if entry.size() > MANIFEST_LIMIT {
            return Err(malformed());
        }
        let mut xml = String::new();
        io::Read::read_to_string(&mut entry.take(MANIFEST_LIMIT + 1), &mut xml)?;
        Self::parse(&xml)
    }
}

/// A package found in the local add-on store, without starting the engine.
#[derive(Debug)]
pub struct InstalledAddon {
    pub file: PathBuf,
    pub version: String,
    pub manifest: Result<Manifest, String>,
}

/// Read installed packages, retaining per-package manifest errors separately
/// from failures to read the directory itself.
pub fn read_installed_addons(dir: &Path) -> io::Result<BTreeMap<String, InstalledAddon>> {
    let mut addons = BTreeMap::new();
    for file in files(dir)? {
        if let Some(id) = id_of(&file) {
            addons
                .entry(id.to_owned())
                .or_insert_with(|| InstalledAddon {
                    version: addon_version(&file).unwrap_or_default().to_owned(),
                    manifest: Manifest::read(&file).map_err(|err| err.to_string()),
                    file,
                });
        }
    }
    Ok(addons)
}

pub struct KiboScanEngine {
    bundle_version: Option<String>,
    extracted: PathBuf,
    store: PathBuf,
}

impl KiboScanEngine {
    pub fn locate(home: &Path, cwd: &Path, bundle_version: Option<String>) -> Self {
        let directories = candidate_dirs(home, cwd);
        Self {
            bundle_version,
            extracted: directories[0].clone(),
            store: home.join(".kibo/engine-addons"),
        }
    }
    pub fn available(&self) -> bool {
        self.bundle_version.is_some()
    }
    pub fn describe(&self) -> String {
        self.bundle_version.as_deref().map_or_else(
            || "Kibo engine (none found)".into(),
            |version| format!("Kibo engine {}", version.trim()),
        )
    }
    pub fn addon_file(&self, id: &str) -> Option<PathBuf> {
        files(&self.store)
            .ok()?
            .into_iter()
            .find(|file| id_of(file) == Some(id))
    }
    pub fn needs(&self, id: &str) -> io::Result<BTreeSet<String>> {
        let file = self
            .addon_file(id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing add-on"))?;
        Ok(Manifest::read(&file)?.dependencies)
    }
    fn plugin_dir(&self) -> PathBuf {
        self.extracted.join("plugin")
    }
    pub fn read_included_addons(&self) -> io::Result<Vec<String>> {
        read_ids(&self.plugin_dir())
    }
    pub fn read_bundled_packages(&self) -> io::Result<BTreeMap<String, InstalledAddon>> {
        read_installed_addons(&self.plugin_dir())
    }
    pub fn start_daemon(
        &self,
        _timeout: Duration,
        _cancelled: &AtomicBool,
    ) -> Result<KiboScanDaemon, String> {
        Err(
            "The legacy engine has been removed. The built-in rust_scanner runs natively."
                .to_owned(),
        )
    }
}

/// Pure-Rust HTTP API session wrapper for an optional external HTTP scanner endpoint.
pub struct KiboScanDaemon {
    api: KiboScanApiClient,
}

impl KiboScanDaemon {
    pub fn attach(base_url: &str, api_key: impl Into<String>) -> Result<Self, String> {
        let api = KiboScanApiClient::new(base_url, api_key)?;
        Ok(Self { api })
    }
    pub fn api(&self) -> &KiboScanApiClient {
        &self.api
    }
    pub fn base_url(&self) -> String {
        self.api.base_url()
    }
    pub fn shutdown(&mut self) {}
}

impl Drop for KiboScanDaemon {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Generate a fresh 128-bit engine API key encoded as 32 lowercase hex digits.
pub fn new_api_key() -> Result<String, String> {
    let mut key_bytes = [0u8; 16];
    getrandom::fill(&mut key_bytes)
        .map_err(|e| format!("failed to generate engine api key: {e}"))?;
    Ok(hex::encode(key_bytes))
}

/// Write an owner-only `api-key.conf` inside `dir`.
pub fn write_key_file(dir: &Path, key: &str) -> io::Result<PathBuf> {
    let path = dir.join("api-key.conf");
    crate::core::private_files::write_bytes(&path, format!("api.key={key}\n").as_bytes())?;
    Ok(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineProbe {
    Available {
        description: String,
        version: String,
        endpoint: String,
    },
    Empty(String),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum EngineLifecycleState {
    #[default]
    Idle,
    Available(String),
    Empty(String),
    Running,
    Failed(String),
    Closed,
}

impl EngineLifecycleState {
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Not checked",
            Self::Available(_) => "Available",
            Self::Empty(_) => "Empty (no engine installed)",
            Self::Running => "Running",
            Self::Failed(_) => "Failed",
            Self::Closed => "Closed",
        }
    }
}

/// Single-owner resource handle created when an engine starts.
pub struct EngineLease {
    pub owner_pid: Option<u32>,
    pub endpoint: String,
    pub version: String,
    release_hook: Option<Box<dyn FnMut() + Send>>,
}

impl std::fmt::Debug for EngineLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineLease")
            .field("owner_pid", &self.owner_pid)
            .field("endpoint", &self.endpoint)
            .field("version", &self.version)
            .field("held", &self.release_hook.is_some())
            .finish()
    }
}

impl EngineLease {
    #[must_use]
    pub fn new(
        owner_pid: Option<u32>,
        endpoint: impl Into<String>,
        version: impl Into<String>,
        on_release: impl FnMut() + Send + 'static,
    ) -> Self {
        Self {
            owner_pid,
            endpoint: endpoint.into(),
            version: version.into(),
            release_hook: Some(Box::new(on_release)),
        }
    }
    pub fn is_held(&self) -> bool {
        self.release_hook.is_some()
    }
    pub fn release(&mut self) -> bool {
        let Some(mut hook) = self.release_hook.take() else {
            return false;
        };
        hook();
        true
    }
}

impl Drop for EngineLease {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

#[derive(Debug)]
pub enum EngineStartOutcome {
    Started(EngineLease),
    StartedThenFailed { lease: EngineLease, reason: String },
}

pub trait EngineAdapter: Send + Sync {
    fn probe(&self) -> EngineProbe;
    fn start(&self, api_key: &str) -> Result<EngineStartOutcome, String>;
}

/// Read-only local disk probe without starting any process.
#[derive(Clone, Debug)]
pub struct LocalFixtureEngineAdapter {
    home: PathBuf,
    cwd: PathBuf,
    bundle_version: Option<String>,
}

impl LocalFixtureEngineAdapter {
    #[must_use]
    pub fn new(home: PathBuf, cwd: PathBuf, bundle_version: Option<String>) -> Self {
        Self {
            home,
            cwd,
            bundle_version,
        }
    }
}

impl EngineAdapter for LocalFixtureEngineAdapter {
    fn probe(&self) -> EngineProbe {
        if !self.cwd.exists() && !self.home.exists() && self.bundle_version.is_none() {
            return EngineProbe::Error("Engine search paths do not exist.".into());
        }
        let engine = KiboScanEngine::locate(&self.home, &self.cwd, self.bundle_version.clone());
        if !engine.available() {
            return EngineProbe::Empty(
                "No external scanner archive installed locally; built-in Rust scanner is active."
                    .into(),
            );
        }
        let version = engine.describe();
        let addon_count = engine.read_included_addons().map(|v| v.len()).unwrap_or(0);
        EngineProbe::Available {
            description: format!("{version} ({addon_count} bundled add-on(s))"),
            version,
            endpoint: "local-fixture".into(),
        }
    }
    fn start(&self, _api_key: &str) -> Result<EngineStartOutcome, String> {
        Err("Local fixture adapter does not start external processes or network I/O.".into())
    }
}

/// Real production engine adapter for the built-in pure-Rust engine (`rust_scanner`)
/// and optional external HTTP scanner endpoint (`KiboScanDaemon` / `KiboScanApiClient`).
#[derive(Clone, Debug)]
pub struct RealEngineAdapter {
    external_engine_url: Option<String>,
    external_engine_api_key: String,
}

impl RealEngineAdapter {
    #[must_use]
    pub fn new(external_engine_url: Option<String>, external_engine_api_key: String) -> Self {
        Self {
            external_engine_url,
            external_engine_api_key,
        }
    }
}

impl EngineAdapter for RealEngineAdapter {
    fn probe(&self) -> EngineProbe {
        if let Some(url) = self
            .external_engine_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return match KiboScanDaemon::attach(url, self.external_engine_api_key.as_str())
                .and_then(|d| d.api().core_version())
            {
                Ok(ver) => EngineProbe::Available {
                    description: format!(
                        "Built-in rust_scanner ready + external HTTP scanner endpoint {ver}"
                    ),
                    version: ver,
                    endpoint: url.to_owned(),
                },
                Err(err) => EngineProbe::Error(format!(
                    "External scanner endpoint unreachable at {url}: {err} (built-in rust_scanner ready)"
                )),
            };
        }
        EngineProbe::Available {
            description:
                "Built-in rust_scanner active (native Rust crawler with passive and active checks)"
                    .into(),
            version: "rust_scanner".into(),
            endpoint: "in-process://rust_scanner".into(),
        }
    }

    fn start(&self, _api_key: &str) -> Result<EngineStartOutcome, String> {
        let endpoint = self
            .external_engine_url
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "in-process://rust_scanner".to_owned());
        let lease = EngineLease::new(Some(std::process::id()), endpoint, "rust_scanner", || {});
        Ok(EngineStartOutcome::Started(lease))
    }
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MockBehavior {
    Available,
    Empty(String),
    ProbeError(String),
    StartSuccess,
    StartThenFail(String),
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub struct MockEngineAdapter {
    pub behavior: MockBehavior,
    pub starts: Arc<AtomicUsize>,
    pub releases: Arc<AtomicUsize>,
    pub owner_pid: u32,
}

#[cfg(test)]
impl MockEngineAdapter {
    #[must_use]
    pub fn new(behavior: MockBehavior) -> Self {
        Self {
            behavior,
            starts: Arc::new(AtomicUsize::new(0)),
            releases: Arc::new(AtomicUsize::new(0)),
            owner_pid: 42_042,
        }
    }
}

#[cfg(test)]
impl EngineAdapter for MockEngineAdapter {
    fn probe(&self) -> EngineProbe {
        match &self.behavior {
            MockBehavior::Available
            | MockBehavior::StartSuccess
            | MockBehavior::StartThenFail(_) => EngineProbe::Available {
                description: "Mock Engine 1.0 (simulated)".into(),
                version: "1.0-mock".into(),
                endpoint: "mock://127.0.0.1:0".into(),
            },
            MockBehavior::Empty(msg) => EngineProbe::Empty(msg.clone()),
            MockBehavior::ProbeError(err) => EngineProbe::Error(err.clone()),
        }
    }

    fn start(&self, api_key: &str) -> Result<EngineStartOutcome, String> {
        if api_key.len() != 32 {
            return Err("Invalid 128-bit API key length.".into());
        }
        match &self.behavior {
            MockBehavior::ProbeError(err) => Err(err.clone()),
            MockBehavior::Empty(msg) => Err(msg.clone()),
            MockBehavior::Available | MockBehavior::StartSuccess => {
                self.starts.fetch_add(1, Ordering::SeqCst);
                let releases = Arc::clone(&self.releases);
                let lease = EngineLease::new(
                    Some(self.owner_pid),
                    "mock://127.0.0.1:0",
                    "1.0-mock",
                    move || {
                        releases.fetch_add(1, Ordering::SeqCst);
                    },
                );
                Ok(EngineStartOutcome::Started(lease))
            }
            MockBehavior::StartThenFail(reason) => {
                self.starts.fetch_add(1, Ordering::SeqCst);
                let releases = Arc::clone(&self.releases);
                let lease = EngineLease::new(
                    Some(self.owner_pid),
                    "mock://127.0.0.1:0",
                    "1.0-mock",
                    move || {
                        releases.fetch_add(1, Ordering::SeqCst);
                    },
                );
                Ok(EngineStartOutcome::StartedThenFailed {
                    lease,
                    reason: reason.clone(),
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineDiagnostics {
    pub state: EngineLifecycleState,
    pub available: bool,
    pub owner_pid: Option<u32>,
    pub endpoint: String,
    pub version: String,
    pub failure_reason: Option<String>,
    pub release_count: usize,
    pub closed: bool,
}

/// Single session owner governing engine state, lease, failure diagnostics, and idempotent cleanup.
#[derive(Debug, Default)]
pub struct EngineSession {
    state: EngineLifecycleState,
    available: bool,
    lease: Option<EngineLease>,
    owner_pid: Option<u32>,
    endpoint: String,
    version: String,
    failure_reason: Option<String>,
    release_count: usize,
    closed: bool,
}

impl EngineSession {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_probe(&mut self, probe: EngineProbe) {
        self.closed = false;
        match probe {
            EngineProbe::Available {
                description,
                version,
                endpoint,
            } => {
                self.available = true;
                self.version = version;
                self.endpoint = endpoint;
                if self.lease.is_none() {
                    self.failure_reason = None;
                    self.state = EngineLifecycleState::Available(description);
                }
            }
            EngineProbe::Empty(msg) => {
                self.available = false;
                if self.lease.is_none() {
                    self.failure_reason = None;
                    self.state = EngineLifecycleState::Empty(msg);
                }
            }
            EngineProbe::Error(err) => {
                self.available = false;
                self.failure_reason = Some(err.clone());
                if self.lease.is_none() {
                    self.state = EngineLifecycleState::Failed(err);
                }
            }
        }
    }

    pub fn read_status(&mut self, adapter: &dyn EngineAdapter) {
        self.apply_probe(adapter.probe());
    }

    pub fn apply_start_result(&mut self, result: Result<EngineStartOutcome, String>) {
        let _ = self.release_lease_once();
        self.closed = false;
        match result {
            Ok(EngineStartOutcome::Started(lease)) => {
                self.available = true;
                self.owner_pid = lease.owner_pid;
                self.endpoint = lease.endpoint.clone();
                self.version = lease.version.clone();
                self.failure_reason = None;
                self.lease = Some(lease);
                self.state = EngineLifecycleState::Running;
            }
            Ok(EngineStartOutcome::StartedThenFailed { lease, reason }) => {
                self.available = false;
                self.owner_pid = lease.owner_pid;
                self.endpoint = lease.endpoint.clone();
                self.version = lease.version.clone();
                self.failure_reason = Some(reason.clone());
                self.lease = Some(lease);
                self.state = EngineLifecycleState::Failed(reason);
            }
            Err(reason) => {
                self.available = false;
                self.owner_pid = None;
                self.failure_reason = Some(reason.clone());
                self.state = EngineLifecycleState::Failed(reason);
            }
        }
    }

    pub fn start(&mut self, adapter: &dyn EngineAdapter) {
        let result = new_api_key().and_then(|key| adapter.start(&key));
        self.apply_start_result(result);
    }

    pub fn track_live_scan(
        &mut self,
        endpoint: impl Into<String>,
        version: impl Into<String>,
        on_release: impl FnMut() + Send + 'static,
    ) {
        let lease = EngineLease::new(Some(std::process::id()), endpoint, version, on_release);
        self.apply_start_result(Ok(EngineStartOutcome::Started(lease)));
    }

    pub fn mark_live_scan_failed(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        let endpoint = self.endpoint.clone();
        let version = self.version.clone();
        if let Some(lease) = self.lease.take() {
            self.apply_start_result(Ok(EngineStartOutcome::StartedThenFailed { lease, reason }));
        } else {
            let lease = EngineLease::new(Some(std::process::id()), endpoint, version, || {});
            self.apply_start_result(Ok(EngineStartOutcome::StartedThenFailed { lease, reason }));
        }
    }

    fn release_lease_once(&mut self) -> bool {
        let Some(mut lease) = self.lease.take() else {
            return false;
        };
        if lease.release() {
            self.release_count = self.release_count.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn close(&mut self) -> usize {
        let _ = self.release_lease_once();
        self.closed = true;
        self.owner_pid = None;
        if let Some(reason) = &self.failure_reason {
            self.state = EngineLifecycleState::Failed(reason.clone());
        } else {
            self.state = EngineLifecycleState::Closed;
        }
        self.release_count
    }

    #[must_use]
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }

    #[must_use]
    pub fn diagnostics(&self) -> EngineDiagnostics {
        EngineDiagnostics {
            state: self.state.clone(),
            available: self.available,
            owner_pid: self.owner_pid,
            endpoint: self.endpoint.clone(),
            version: self.version.clone(),
            failure_reason: self.failure_reason.clone(),
            release_count: self.release_count,
            closed: self.closed,
        }
    }
}

impl Drop for EngineSession {
    fn drop(&mut self) {
        let _ = self.release_lease_once();
    }
}

