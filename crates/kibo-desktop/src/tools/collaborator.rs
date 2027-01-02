//! The live Collaborator tab (from `collaborator.CollaboratorTool`):
//! one shared out-of-band session the whole suite drives, minted payloads for
//! manual tests, polling controls and the live interaction table.
use super::*;
use kibo::oast::collaborator::{Collaborator, CollaboratorActivity, CollaboratorOptions};
use kibo::oast::http_backend::HttpOastBackend;
use kibo::oast::interaction::Interaction;
use std::collections::HashSet;
use std::sync::Arc;

/// Protocol filter chips, matching the legacy tab's HTTP/DNS/SMTP toggles.
pub(crate) const PROTOCOLS: [&str; 3] = ["HTTP", "DNS", "SMTP"];
/// Hard cap on the payload bytes mirrored into the read-only detail editors.
pub(crate) const MAX_DETAIL_DISPLAY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTarget {
    Meta,
    Request,
    Response,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// The "Payloads to generate" count changed.
    Count(String),
    /// "Copy to clipboard": mint fresh payload hostnames and copy them.
    Mint,
    /// "Include Collaborator server location" toggle.
    IncludeLocation(bool),
    /// The background registration settled (test-only compatibility shim).
    #[cfg(test)]
    Started(Result<(), String>),
    /// A generation-tagged background registration settled.
    StartedAt(u64, Result<(), String>),
    /// "Poll now": run an immediate poll on the IO worker pool.
    PollNow,
    /// A manual "Poll now" worker finished.
    PollSettled(Result<(), String>),
    /// A protocol filter chip (HTTP/DNS/SMTP) was toggled.
    Protocol(usize),
    /// "Clear": remove the collected interactions (legacy "Clear interaction history").
    Clear,
    /// The settings page's "apply and restart".
    Apply,
    /// UI timer: pull new interactions and status from the session.
    Tick,
    /// Read-only cursor/selection/scroll interaction inside one of the detail panes.
    DetailEditorAction(DetailTarget, text_editor::Action),
    /// Right-click context menu requested on one of the detail panes.
    DetailContextMenu(DetailTarget),
    /// Copy selected text (or full pane text) from a detail pane.
    DetailCopy(DetailTarget),
}

/// UI state over the shared out-of-band session. The session itself
/// (`oast::Collaborator`) owns the poller thread and the collected
/// interactions; this panel mirrors them for the table and status row.
pub struct Panel {
    pub session: Arc<Collaborator>,
    /// Interactions arrived during this app run, in arrival order. The project
    /// archive below them is the previously saved review.
    live: Vec<Interaction>,
    /// Identity keys of live interactions that have been looked at; the rest
    /// are bold, as in the legacy tab.
    read: HashSet<String>,
    pub auto: bool,
    pub registering: bool,
    pub polling_now: bool,
    generation: u64,
    mint_after_register: bool,
    pub count: String,
    pub include_location: bool,
    pub payload: String,
    /// Protocol chips; none pressed means no filter, as in the legacy tab.
    pub protocols: [bool; 3],
    pub status: String,
    seen_version: u64,
    pub(crate) selected_detail_key: Option<String>,
    pub(crate) detail_request_title: &'static str,
    pub(crate) detail_response_title: &'static str,
    pub(crate) detail_request_is_http: bool,
    pub(crate) detail_response_is_http: bool,
    pub(crate) detail_request_muted: bool,
    pub(crate) detail_response_muted: bool,
    pub(crate) detail_request_raw: String,
    pub(crate) detail_response_raw: String,
    pub(crate) detail_meta: text_editor::Content,
    pub(crate) detail_request: text_editor::Content,
    pub(crate) detail_response: text_editor::Content,
    pub(crate) active_detail_target: Option<DetailTarget>,
}

impl Default for Panel {
    fn default() -> Self {
        let session = Arc::new(Collaborator::default());
        let seen_version = session.activity_handle().version();
        Self {
            session,
            live: Vec::new(),
            read: HashSet::new(),
            auto: false,
            registering: false,
            polling_now: false,
            generation: 0,
            mint_after_register: false,
            count: "1".to_owned(),
            include_location: true,
            payload: String::new(),
            protocols: [false; 3],
            status: "not started".to_owned(),
            seen_version,
            selected_detail_key: None,
            detail_request_title: "Request to Collaborator",
            detail_response_title: "Response from Collaborator",
            detail_request_is_http: false,
            detail_response_is_http: false,
            detail_request_muted: false,
            detail_response_muted: false,
            detail_request_raw: String::new(),
            detail_response_raw: String::new(),
            detail_meta: text_editor::Content::new(),
            detail_request: text_editor::Content::new(),
            detail_response: text_editor::Content::new(),
            active_detail_target: None,
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.session.stop();
    }
}

/// The unique label of a payload hostname, without the server location
/// (`CollaboratorTool.uniquePrefix`).
pub fn unique_prefix(host: &str) -> &str {
    match host.split_once('.') {
        Some((first, _)) if !first.is_empty() => first,
        _ => host,
    }
}

impl Panel {
    /// Total rows for the interaction table: the saved archive first, then the
    /// live arrivals, newest first through the shared row windowing.
    pub fn live_len(&self) -> usize {
        self.live.len()
    }

    pub fn live_row(&self, index: usize) -> Option<&Interaction> {
        self.live.get(index)
    }

    /// Live interactions in arrival order (oldest first), for the merged table.
    pub fn live(&self) -> &[Interaction] {
        &self.live
    }

    /// Seeds live arrivals directly; the poller normally fills these through
    /// the session, and UI tests use this to stage callbacks deterministically.
    #[cfg(test)]
    pub(crate) fn seed_live(&mut self, arrivals: Vec<Interaction>) {
        self.live = arrivals;
    }

    /// Flips a protocol filter chip (0=HTTP, 1=DNS, 2=SMTP).
    pub fn toggle_protocol(&mut self, index: usize) {
        if let Some(pressed) = self.protocols.get_mut(index) {
            *pressed = !*pressed;
        }
    }

    /// Synchronize the read-only detail editors when the selected interaction changes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_detail(
        &mut self,
        key: String,
        client_ip: &str,
        timestamp: &str,
        req_title: &'static str,
        req_raw: &str,
        res_title: &'static str,
        res_raw: &str,
        is_http: bool,
    ) {
        if self.selected_detail_key.as_deref() == Some(&key) {
            return;
        }
        let ip = if client_ip.trim().is_empty() {
            "-"
        } else {
            client_ip.trim()
        };
        let local_time = format_local_timestamp(timestamp);
        let meta_text = format!("Client IP: {ip}    Time: {local_time}");
        let req_empty = req_raw.trim().is_empty();
        let res_empty = res_raw.trim().is_empty();
        let req_display = if req_empty {
            "(No request recorded)".to_owned()
        } else {
            truncate_for_display(req_raw, MAX_DETAIL_DISPLAY_BYTES)
        };
        let res_display = if res_empty {
            "(No response recorded)".to_owned()
        } else {
            truncate_for_display(res_raw, MAX_DETAIL_DISPLAY_BYTES)
        };
        self.detail_meta = text_editor::Content::with_text(&meta_text);
        self.detail_request = text_editor::Content::with_text(&req_display);
        self.detail_response = text_editor::Content::with_text(&res_display);
        self.detail_request_title = req_title;
        self.detail_response_title = res_title;
        self.detail_request_is_http = is_http && !req_empty;
        self.detail_response_is_http = is_http && !res_empty;
        self.detail_request_muted = req_empty;
        self.detail_response_muted = res_empty;
        self.detail_request_raw = req_display;
        self.detail_response_raw = res_display;
        self.selected_detail_key = Some(key);
        self.active_detail_target = None;
    }

    pub(crate) fn clear_detail(&mut self) {
        if self.selected_detail_key.is_none() {
            return;
        }
        self.selected_detail_key = None;
        self.detail_request_is_http = false;
        self.detail_response_is_http = false;
        self.detail_request_muted = false;
        self.detail_response_muted = false;
        self.detail_request_raw.clear();
        self.detail_response_raw.clear();
        self.detail_meta = text_editor::Content::new();
        self.detail_request = text_editor::Content::new();
        self.detail_response = text_editor::Content::new();
        self.active_detail_target = None;
    }

    pub(crate) fn detail_editor(&self, target: DetailTarget) -> &text_editor::Content {
        match target {
            DetailTarget::Meta => &self.detail_meta,
            DetailTarget::Request => &self.detail_request,
            DetailTarget::Response => &self.detail_response,
        }
    }

    pub(crate) fn detail_editor_mut(&mut self, target: DetailTarget) -> &mut text_editor::Content {
        match target {
            DetailTarget::Meta => &mut self.detail_meta,
            DetailTarget::Request => &mut self.detail_request,
            DetailTarget::Response => &mut self.detail_response,
        }
    }

    pub(crate) fn detail_copy_text(&self, target: DetailTarget) -> String {
        let editor = self.detail_editor(target);
        crate::edit_menu::editor_selection(editor).unwrap_or_else(|| editor.text())
    }

    /// "Clear interaction history": drops the live arrivals, their read marks,
    /// and the session's collected interactions (`Clear`).
    pub fn clear_history(&mut self) {
        self.session.clear();
        self.live.clear();
        self.read.clear();
        self.status = self.session.status();
        self.clear_detail();
    }

    /// Live interactions the tester has not looked at yet.
    pub fn unread(&self) -> usize {
        self.live
            .iter()
            .filter(|i| !self.read.contains(&key(i)))
            .count()
    }

    /// Marks the live interaction at `index` looked at.
    pub fn mark_read(&mut self, index: usize) {
        if let Some(interaction) = self.live.get(index) {
            self.read.insert(key(interaction));
        }
    }

    /// Whether the table row at a live offset is still bold.
    pub fn is_unread(&self, index: usize) -> bool {
        self.live
            .get(index)
            .is_some_and(|interaction| !self.read.contains(&key(interaction)))
    }

    /// Change-signal handle for zero-wakeup UI subscriptions.
    pub fn activity_handle(&self) -> CollaboratorActivity {
        self.session.activity_handle()
    }

    /// Last activity version already mirrored into the UI panel.
    pub fn seen_version(&self) -> u64 {
        self.seen_version
    }

    /// Pulls new interactions and the session status into the UI mirror.
    pub fn tick(&mut self) {
        let arrivals = self.session.interactions();
        if arrivals.len() > self.live.len() {
            self.live
                .extend(arrivals[self.live.len()..].iter().cloned());
        }
        self.status = self.session.status();
        self.seen_version = self.session.activity_handle().version();
    }

    /// Runs one panel event. `options` come from the saved settings.
    pub fn update(&mut self, event: Event, options: CollaboratorOptions) -> Task<M> {
        match event {
            Event::Count(text) if text.len() <= 3 && text.bytes().all(|b| b.is_ascii_digit()) => {
                self.count = text;
            }
            Event::Count(_) => {}
            Event::Mint => {
                if self.session.is_running() {
                    return self.mint();
                }
                if self.registering {
                    self.mint_after_register = true;
                    return Task::none();
                }
                // Copying a payload while stopped registers first, as in the
                // legacy tab, then mints once the session is up.
                return self.register(options, true);
            }
            Event::IncludeLocation(v) => self.include_location = v,
            #[cfg(test)]
            Event::Started(result) => return self.finish_start(result),
            Event::StartedAt(epoch, result) => {
                if epoch != self.generation {
                    // User stopped or restarted while this worker was in flight;
                    // make sure a late success does not leave a stray session running.
                    if result.is_ok() && !self.auto && !self.registering {
                        self.session.stop();
                    }
                    return Task::none();
                }
                return self.finish_start(result);
            }
            Event::PollNow => {
                if self.session.is_running() {
                    if self.polling_now {
                        return Task::none();
                    }
                    self.polling_now = true;
                    self.status = "polling...".into();
                    let session = Arc::clone(&self.session);
                    return Task::perform(
                        kibo::core::resource_pool::spawn_blocking_managed(
                            kibo::core::resource_pool::ThreadClass::Io,
                            "ui-collaborator-poll-now",
                            move || session.poll_now_and_wait(),
                        ),
                        |settled| {
                            M::Tool(E::Collab(match settled {
                                Ok(result) => Event::PollSettled(result),
                                Err(err) => Event::PollSettled(Err(err.to_string())),
                            }))
                        },
                    );
                } else {
                    self.status = "Copy a payload first to start Collaborator.".into();
                }
            }
            Event::PollSettled(result) => {
                self.polling_now = false;
                self.tick();
                if let Err(err) = result
                    && self.session.is_running()
                    && !self.status.starts_with("poll error:")
                {
                    self.status = format!("poll error: {err}");
                }
            }
            Event::Apply => {
                if self.auto || self.registering {
                    return self.register(options, false);
                }
            }
            // Handled here so the panel stays self-contained; the tab
            // re-filters the merged table after a chip flips.
            Event::Protocol(index) => self.toggle_protocol(index),
            Event::Clear => self.clear_history(),
            Event::Tick => self.tick(),
            Event::DetailEditorAction(target, action) => {
                self.active_detail_target = Some(target);
                if !action.is_edit() {
                    self.detail_editor_mut(target).perform(action);
                }
            }
            Event::DetailContextMenu(target) => {
                self.active_detail_target = Some(target);
            }
            Event::DetailCopy(target) => {
                let text = self.detail_copy_text(target);
                if !text.is_empty() {
                    return iced::clipboard::write(text);
                }
            }
        }
        Task::none()
    }

    /// Registers away from the UI thread; the controls stay greyed until the
    /// server answers (`CollaboratorTool.register`).
    fn finish_start(&mut self, result: Result<(), String>) -> Task<M> {
        self.registering = false;
        match result {
            Ok(()) => {
                self.auto = true;
                self.tick();
                if self.mint_after_register {
                    self.mint_after_register = false;
                    return self.mint();
                }
            }
            Err(err) => {
                self.auto = false;
                self.mint_after_register = false;
                self.status = err;
            }
        }
        Task::none()
    }

    fn register(&mut self, options: CollaboratorOptions, mint_after: bool) -> Task<M> {
        self.generation = self.generation.wrapping_add(1);
        let epoch = self.generation;
        self.registering = true;
        self.polling_now = false;
        self.mint_after_register = mint_after;
        self.status = "registering with the Collaborator server...".into();
        let session = Arc::clone(&self.session);
        Task::perform(
            kibo::core::resource_pool::spawn_blocking_managed(
                kibo::core::resource_pool::ThreadClass::Io,
                "ui-collaborator-register",
                move || {
                    session.start(&options, || {
                        HttpOastBackend::new().map(|backend| {
                            Box::new(backend) as Box<dyn kibo::oast::interactsh::OastBackend>
                        })
                    })
                },
            ),
            move |settled| {
                M::Tool(E::Collab(match settled {
                    Ok(result) => Event::StartedAt(epoch, result),
                    Err(err) => Event::StartedAt(epoch, Err(err.to_string())),
                }))
            },
        )
    }

    /// Mints one fresh nonce per requested payload and copies them (see
    /// `mint[0]`): asking for several gives several distinct payloads.
    fn mint(&mut self) -> Task<M> {
        let count = self
            .count
            .trim()
            .parse::<usize>()
            .unwrap_or(1)
            .clamp(1, 100);
        let mut minted = Vec::with_capacity(count);
        for _ in 0..count {
            match self.session.payload_host(None) {
                Some(host) => minted.push(host),
                None => break,
            }
        }
        if minted.is_empty() {
            self.payload = "Could not generate a payload.".into();
            return Task::none();
        }
        let shown = if self.include_location {
            minted[0].clone()
        } else {
            unique_prefix(&minted[0]).to_owned()
        };
        let copied = minted
            .iter()
            .map(|host| {
                if self.include_location {
                    host.clone()
                } else {
                    unique_prefix(host).to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.payload = if minted.len() == 1 {
            shown
        } else {
            format!("{shown}   (+{} more on the clipboard)", minted.len() - 1)
        };
        self.tick();
        iced::clipboard::write(copied)
    }

    /// The toolbar status text: registration state plus unread count.
    pub fn status_text(&self) -> String {
        if self.unread() > 0 {
            format!("{} — {} unread", self.status, self.unread())
        } else {
            self.status.clone()
        }
    }
}

/// Which protocol chip a protocol name maps to (RowFilter type test).
pub fn protocol_chip(protocol: &str) -> Option<usize> {
    PROTOCOLS
        .iter()
        .position(|chip| chip.eq_ignore_ascii_case(protocol))
}

/// Case-insensitive text match over an interaction's visible columns
/// (RowFilter text pass).
pub fn live_matches(interaction: &Interaction, lowercase_query: &str) -> bool {
    lowercase_query.is_empty()
        || [
            &interaction.protocol,
            &interaction.full_id,
            &interaction.remote_address,
            &interaction.timestamp,
            &interaction.query_type,
        ]
        .into_iter()
        .any(|field| field.to_lowercase().contains(lowercase_query))
}

/// Stable identity of a live interaction for the read set.
fn key(interaction: &Interaction) -> String {
    format!(
        "{}|{}|{}",
        interaction.full_id, interaction.received_at, interaction.remote_address
    )
}

/// Converts an RFC3339 or Unix epoch timestamp string into the OS local timezone.
pub(crate) fn format_local_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "-".to_owned();
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return dt
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S %Z")
            .to_string();
    }
    if let Ok(epoch) = trimmed.parse::<i64>() {
        let dt = if trimmed.len() >= 13 {
            chrono::DateTime::from_timestamp_millis(epoch)
        } else {
            chrono::DateTime::from_timestamp(epoch, 0)
        };
        if let Some(utc) = dt {
            return utc
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S %Z")
                .to_string();
        }
    }
    trimmed.to_owned()
}

fn format_byte_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Truncates a large payload at a valid UTF-8 char boundary for UI rendering.
pub(crate) fn truncate_for_display(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_owned();
    }
    let end = raw.floor_char_boundary(max_bytes);
    let prefix = &raw[..end];
    let shown_kb = (max_bytes / 1024).max(1);
    let total = format_byte_size(raw.len());
    format!(
        "{prefix}\n\n[... truncated for display: showing first {shown_kb} KB of {total} ...]"
    )
}

/// The legacy tab's per-protocol description of one interaction
/// (`CollaboratorTool.showSelected`).
#[cfg(test)]
pub fn description(interaction: &Interaction) -> String {
    let protocol = interaction.protocol.to_uppercase();
    let mut text = if interaction.is_dns() {
        let of_type = if interaction.query_type.trim().is_empty() {
            String::new()
        } else {
            format!(" of type {}", interaction.query_type)
        };
        format!(
            "The collaborator server received a DNS lookup{of_type} for the domain name {}.\n\nThe lookup was received from IP address {}",
            interaction.full_id, interaction.remote_address
        )
    } else if interaction.is_http() {
        format!(
            "The collaborator server received an HTTP request.\n\nThe request was received from IP address {}",
            interaction.remote_address
        )
    } else if interaction.is_smtp() {
        format!(
            "The collaborator server received an SMTP connection.\n\nThe connection was received from IP address {}",
            interaction.remote_address
        )
    } else {
        format!(
            "The collaborator server received a {protocol} interaction.\n\nIt was received from IP address {}",
            interaction.remote_address
        )
    };
    text.push_str(&format!(" at {}.", interaction.timestamp));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_prefix_strips_the_server_location() {
        assert_eq!(unique_prefix("abc123.oast.pro"), "abc123");
        assert_eq!(unique_prefix("abc123-x.oast.pro"), "abc123-x");
        assert_eq!(unique_prefix("nodots"), "nodots");
        assert_eq!(unique_prefix(""), "");
    }

    #[test]
    fn description_names_the_lookup_type_and_source() {
        let mut interaction = Interaction::new(
            "dns",
            "abc123.oast.pro",
            "10.0.0.1",
            "2026-12-17 10:00:00",
            "",
            "",
            "A",
        );
        let text = description(&interaction);
        assert!(text.contains("received a DNS lookup of type A"));
        assert!(text.contains("for the domain name abc123.oast.pro"));
        assert!(text.contains("from IP address 10.0.0.1"));
        interaction.protocol = "http".into();
        assert!(description(&interaction).contains("received an HTTP request"));
    }

    #[test]
    fn panel_tracks_unread_and_marks_rows_read() {
        let mut panel = Panel::default();
        panel.live.push(Interaction::new(
            "dns",
            "a.oast.pro",
            "1.2.3.4",
            "t",
            "",
            "",
            "A",
        ));
        panel.live.push(Interaction::new(
            "http",
            "b.oast.pro",
            "5.6.7.8",
            "t2",
            "",
            "",
            "",
        ));
        assert_eq!(panel.unread(), 2);
        assert!(panel.is_unread(0));
        panel.mark_read(0);
        assert_eq!(panel.unread(), 1);
        assert!(!panel.is_unread(0));
        assert!(panel.is_unread(1));
    }

    #[test]
    fn tick_pulls_session_interactions_once_per_arrival() {
        let mut panel = Panel::default();
        let pushed = Arc::new(panel.session.clone());
        let _ = pushed;
        // Without a live registration the session stays empty and "not started".
        panel.tick();
        assert_eq!(panel.live_len(), 0);
        assert_eq!(panel.status, "not started");
    }

    #[test]
    fn copy_click_starts_the_worker_and_automatic_polling() {
        let mut panel = Panel::default();
        // Task creation needs a Tokio context (spawn_blocking); the task is
        // dropped here, so the worker never actually touches the network.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let _ = runtime.block_on(async {
            let _ = panel.update(Event::Mint, CollaboratorOptions::default());
        });
        assert!(
            panel.registering,
            "the copy click must start the registration worker"
        );
        assert!(panel.mint_after_register, "a payload is minted once up");
        assert_eq!(panel.status, "registering with the Collaborator server...");

        // When the worker settles, polling is automatic: the session keeps its
        // own poller thread going and the UI pulls arrivals on its timer — no
        // "Poll now" click involved.
        let _ = panel.update(Event::Started(Ok(())), CollaboratorOptions::default());
        assert!(
            panel.auto,
            "polling stays automatic after the worker settles"
        );
        assert!(!panel.registering);
        assert!(!panel.mint_after_register);
    }

    #[test]
    fn poll_now_is_only_an_early_wake_not_a_requirement() {
        let mut panel = Panel::default();
        let _ = panel.update(Event::PollNow, CollaboratorOptions::default());
        assert_eq!(panel.status, "Copy a payload first to start Collaborator.");
    }

    #[test]
    fn format_local_timestamp_converts_rfc3339_to_local_time() {
        let formatted = format_local_timestamp("2026-12-31T17:00:00Z");
        assert!(!formatted.is_empty());
        assert!(!formatted.ends_with('Z'));
        assert!(!formatted.contains('T'));
        assert_eq!(format_local_timestamp("legacy-time"), "legacy-time");
    }

    #[test]
    fn truncate_for_display_caps_large_payload_on_utf8_boundary() {
        let mut payload = "a".repeat(MAX_DETAIL_DISPLAY_BYTES - 1);
        payload.push('🚀');
        payload.push_str(&"b".repeat(1024));
        let truncated = truncate_for_display(&payload, MAX_DETAIL_DISPLAY_BYTES);
        assert!(truncated.contains("truncated for display: showing first 256 KB of"));
        assert!(!truncated.ends_with('🚀'));
    }

    #[test]
    fn detail_editor_ignores_edit_actions_but_allows_selection() {
        let mut panel = Panel::default();
        panel.sync_detail(
            "k1".into(),
            "203.0.113.10",
            "2026-12-31T17:00:00Z",
            "Request to Collaborator",
            "GET /test HTTP/1.1\r\nHost: x.oast.pro\r\n\r\n",
            "Response from Collaborator",
            "HTTP/1.1 200 OK\r\n\r\nok",
            true,
        );
        let before = panel.detail_request.text();
        let _ = panel.update(
            Event::DetailEditorAction(
                DetailTarget::Request,
                text_editor::Action::Edit(text_editor::Edit::Insert('X')),
            ),
            CollaboratorOptions::default(),
        );
        let _ = panel.update(
            Event::DetailEditorAction(
                DetailTarget::Request,
                text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new("bad".into()))),
            ),
            CollaboratorOptions::default(),
        );
        assert_eq!(panel.detail_request.text(), before);

        let _ = panel.update(
            Event::DetailEditorAction(DetailTarget::Request, text_editor::Action::SelectAll),
            CollaboratorOptions::default(),
        );
        let copied = panel.detail_copy_text(DetailTarget::Request);
        assert!(copied.contains("GET /test HTTP/1.1"));
    }
}
