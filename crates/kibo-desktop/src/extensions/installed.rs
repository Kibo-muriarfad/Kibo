use super::*;
use crate::components;
use Event as E;
use iced::widget::column;
use kibo::extensions::ipc::{BadgeTone, ExtensionStatus};

fn status_tone(status: &ExtensionStatus) -> BadgeTone {
    match status {
        ExtensionStatus::Running => BadgeTone::Success,
        ExtensionStatus::Stopped => BadgeTone::Neutral,
        ExtensionStatus::Crashed(_) => BadgeTone::Danger,
    }
}

fn impact(running: usize, total: usize) -> View<'static> {
    let summary = if running == 0 {
        "None".to_owned()
    } else if running == 1 {
        "1 IPC extension running".to_owned()
    } else {
        format!("{running} IPC extensions running")
    };
    let denom = total.max(4) as f32;
    let fill_ratio = (running as f32 / denom).clamp(0.0, 1.0);
    let fill_width = (373.0 * fill_ratio).round();
    let track: View<'static> = if running == 0 {
        container(space().height(10))
            .width(373)
            .style(|theme| container::Style {
                background: Some(surface(theme, LINE).into()),
                border: iced::border::rounded(5),
                ..Default::default()
            })
            .into()
    } else {
        container(
            container(space().height(10))
                .width(fill_width.max(14.0))
                .style(|theme| container::Style {
                    background: Some(surface(theme, ACCENT).into()),
                    border: iced::border::rounded(5),
                    ..Default::default()
                }),
        )
        .width(373)
        .style(|theme| container::Style {
            background: Some(surface(theme, LINE).into()),
            border: iced::border::rounded(5),
            ..Default::default()
        })
        .into()
    };
    paper(
        row![
            glyph("\u{e9d9}", "◴", 17.),
            label("Total estimated system impact").width(196),
            bold(summary),
            track,
        ]
        .align_y(Center)
        .spacing(12),
        BG,
    )
    .center_y(48)
    .width(Fill)
    .padding([0, 15])
    .into()
}

struct RowData<'a> {
    loaded: bool,
    kind: &'a str,
    name: std::borrow::Cow<'a, str>,
    status: String,
    status_tone: Option<BadgeTone>,
    toggle_index: Option<usize>,
}

fn table_row<'a>(data: Option<RowData<'a>>, narrow: bool) -> View<'a> {
    let heading = data.is_none();
    let fixed = |label_text, width, value: View<'a>| {
        let content = if heading {
            label(label_text).into()
        } else {
            value
        };
        container(content).center_y(26).width(width).padding([0, 7])
    };
    let (loaded_cell, kind_cell, name_widget, impact_cell) = match data {
        Some(row) => {
            let mut cb = checkbox(row.loaded).size(14);
            if let Some(idx) = row.toggle_index {
                cb = cb.on_toggle(move |_| send(E::ToggleLoaded(idx)));
            }
            let status_view: View<'a> = if row.status == "—" {
                muted("—").into()
            } else if let Some(tone) = row.status_tone {
                components::tone_badge(row.status, tone)
            } else {
                label(row.status).into()
            };
            (
                container(cb).center_x(Fill).into(),
                label(row.kind).into(),
                label(row.name),
                status_view,
            )
        }
        None => (
            container(checkbox(false).size(14)).center_x(Fill).into(),
            label("Folder").into(),
            label("Name"),
            muted("—").into(),
        ),
    };
    let auto_tick = container(muted("Off")).center_x(Fill).into();
    row![
        fixed("Loaded", 75, loaded_cell),
        vline(),
        fixed("Type", if narrow { 74 } else { 112 }, kind_cell),
        vline(),
        container(name_widget.wrapping(text::Wrapping::None))
            .padding([0, 7])
            .clip(true)
            .width(Fill)
            .center_y(26),
        vline(),
        fixed("System impact", if narrow { 121 } else { 225 }, impact_cell),
        vline(),
        fixed("Auto-reload", 98, auto_tick)
    ]
    .height(26)
    .into()
}

impl State {
    pub(super) fn installed(&self) -> View<'_> {
        responsive(|size| {
            let compact = size.height < 520.;
            let narrow = size.width < 940.;
            let controls = column![
                action("Add", Some(send(E::Add))),
                action("Remove", self.selected.map(|_| send(E::Remove))),
                action("Up", self.neighbour(true).map(|_| send(E::Move(true)))),
                action("Down", self.neighbour(false).map(|_| send(E::Move(false)))),
            ]
            .width(95)
            .spacing(6);
            let info = row![
                label("Add extension folders for this session. Folders with extension.json run via IPC."),
                space().width(Fill),
                field("Search", &self.query, |s| send(E::Search(s))).width(if narrow {
                    191
                } else {
                    264
                }),
            ]
            .align_y(Center)
            .spacing(10);
            let table = row![controls, self.folder_table(narrow)]
                .spacing(10)
                .height(if compact { 115 } else { 150 });
            let upper = column![
                row![title("Kibo extensions"), space().width(Fill), help(0)].align_y(Center),
                info,
                table,
            ]
            .spacing(if compact { 5 } else { 10 })
            .padding([if compact { 8 } else { 15 }, 15]);
            let tabs = components::underline_tab_bar(
                vec![
                    ("Details".to_owned(), Detail::Details),
                    ("Output".to_owned(), Detail::Output),
                    ("Errors".to_owned(), Detail::Errors),
                ],
                self.detail,
                15.,
                |detail| send(E::Detail(detail)),
            );
            let bottom: View = match self.detail {
                Detail::Details => self.details(if narrow { 168 } else { 280 }),
                Detail::Output => self.output_view(),
                Detail::Errors => self.errors_view(),
            };
            let page = paper(
                column![
                    impact(self.host.running_count(), self.folders.len()),
                    hline(),
                    upper,
                    hline(),
                    tabs,
                    hline(),
                    container(bottom)
                        .padding([if compact { 10 } else { 13 }, 15])
                        .height(Fill),
                ],
                BG,
            )
            .height(size.height.max(406.))
            .width(size.width.max(680.));
            if size.width < 680. || size.height < 406. {
                scrollable(page)
                    .direction(scrollable::Direction::Both {
                        vertical: Default::default(),
                        horizontal: Default::default(),
                    })
                    .width(Fill)
                    .height(Fill)
                    .into()
            } else {
                page.into()
            }
        })
        .into()
    }

    fn folder_table(&self, narrow: bool) -> View<'_> {
        let mut rows = column![].width(Fill);
        let mut empty = true;
        for (i, path) in self
            .folders
            .iter()
            .enumerate()
            .filter(|(i, _)| self.visible(*i))
        {
            empty = false;
            let bg = if self.selected == Some(i) {
                SELECTED
            } else {
                WHITE
            };
            let row_data = if let Some(inst) = self.host.get_by_folder(path) {
                let status = inst.status();
                RowData {
                    loaded: status.is_running(),
                    kind: "IPC",
                    name: std::borrow::Cow::Borrowed(inst.manifest.name.as_str()),
                    status: status.label(),
                    status_tone: Some(status_tone(&status)),
                    toggle_index: Some(i),
                }
            } else if self.has_cached_manifest(path) {
                let has_err = self.load_errors.contains_key(path);
                RowData {
                    loaded: false,
                    kind: "IPC",
                    name: folder_name(path),
                    status: if has_err {
                        "Error".to_owned()
                    } else {
                        "Stopped".to_owned()
                    },
                    status_tone: Some(if has_err {
                        BadgeTone::Danger
                    } else {
                        BadgeTone::Neutral
                    }),
                    toggle_index: Some(i),
                }
            } else {
                RowData {
                    loaded: false,
                    kind: "Folder",
                    name: folder_name(path),
                    status: "—".to_owned(),
                    status_tone: None,
                    toggle_index: None,
                }
            };
            rows = rows.push(
                control(table_row(Some(row_data), narrow), send(E::Select(i)), bg)
                    .width(Fill)
                    .padding(0),
            );
        }
        if empty && !self.query.trim().is_empty() {
            rows = rows.push(container(muted("No matching extensions.")).padding(8));
        }
        framed(column![
            paper(table_row(None, narrow), HEAD).width(Fill),
            hline(),
            scrollable(rows)
                .id("extension-list")
                .height(Fill)
                .width(Fill)
        ])
    }

    fn details(&self, item_width: u32) -> View<'_> {
        let selected_idx = self.selected;
        let selected_path = selected_idx.and_then(|i| self.folders.get(i));
        let is_ipc = selected_path
            .is_some_and(|p| self.host.get_by_folder(p).is_some() || self.has_cached_manifest(p));
        let loaded_row = if let (Some(i), true) = (selected_idx, is_ipc) {
            let running = selected_path
                .and_then(|p| self.host.get_by_folder(p))
                .is_some_and(|inst| inst.status().is_running());
            row![
                checkbox(running)
                    .label("Extension loaded")
                    .size(14)
                    .on_toggle(move |_| send(E::ToggleLoaded(i))),
                space().width(Fill),
                action("Scan history", running.then(|| send(E::ScanHistory(i)))).width(110),
                action("Restart", Some(send(E::Restart(i)))).width(93),
                help(0),
            ]
            .align_y(Center)
            .spacing(9)
        } else {
            row![
                unavailable("Extension loaded"),
                space().width(Fill),
                action("Resume", None).width(93),
                help(0),
            ]
            .align_y(Center)
            .spacing(9)
        };

        let entries: Vec<(String, String)> = if let Some(path) = selected_path {
            if let Some(inst) = self.host.get_by_folder(path) {
                let cmd = if inst.manifest.args.is_empty() {
                    inst.manifest.command.clone()
                } else {
                    format!("{} {}", inst.manifest.command, inst.manifest.args.join(" "))
                };
                let (drop_out, drop_in) = inst.dropped_counts();
                vec![
                    ("Name".to_owned(), inst.manifest.name.clone()),
                    ("ID".to_owned(), inst.manifest.id.clone()),
                    ("Version".to_owned(), inst.manifest.version.clone()),
                    ("Type".to_owned(), "IPC (Out-of-process)".to_owned()),
                    ("Command".to_owned(), cmd),
                    ("Permissions".to_owned(), inst.manifest.permission_summary()),
                    ("Status".to_owned(), inst.status().label()),
                    (
                        "Loaded".to_owned(),
                        if inst.status().is_running() {
                            "Yes".to_owned()
                        } else {
                            "No".to_owned()
                        },
                    ),
                    (
                        "Backpressure drops".to_owned(),
                        format!("outbound: {drop_out}, inbound: {drop_in}"),
                    ),
                    ("Folder".to_owned(), path.to_string_lossy().into_owned()),
                ]
            } else {
                let has_manifest = self.has_cached_manifest(path);
                let status_text = if let Some(err) = self.load_errors.get(path) {
                    format!("Load error: {err}")
                } else if has_manifest {
                    "Stopped (IPC manifest detected)".to_owned()
                } else {
                    "Listed for this session only".to_owned()
                };
                let kind_text = if has_manifest { "IPC" } else { "Folder" };
                vec![
                    ("Name".to_owned(), folder_name(path).into_owned()),
                    ("Type".to_owned(), kind_text.to_owned()),
                    ("Folder".to_owned(), path.to_string_lossy().into_owned()),
                    ("Status".to_owned(), status_text),
                    ("Loaded".to_owned(), "No".to_owned()),
                    ("System impact".to_owned(), "None".to_owned()),
                    ("Auto-reload".to_owned(), "Off".to_owned()),
                ]
            }
        } else {
            Vec::new()
        };

        let table = components::kv_table("Item", "Detail", item_width, entries);
        column![loaded_row, table].spacing(9).height(Fill).into()
    }

    pub(crate) fn top_level_tabs(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for path in &self.folders {
            let Some(inst) = self.host.get_by_folder(path) else {
                continue;
            };
            let has_ui = inst
                .manifest
                .has_permission(kibo::extensions::ipc::Permission::UiTab)
                || !inst.surfaces.is_empty();
            if has_ui {
                out.push((inst.manifest.id.clone(), inst.manifest.name.clone()));
            }
        }
        out
    }

    pub(crate) fn extension_tab_label(&self, ext_id: &str) -> Option<&str> {
        self.folders.iter().find_map(|path| {
            let inst = self.host.get_by_folder(path)?;
            (inst.manifest.id == ext_id).then_some(inst.manifest.name.as_str())
        })
    }

    pub(crate) fn extension_tab_view(&self, ext_id: &str) -> View<'_> {
        let Some(idx) = self.folders.iter().position(|path| {
            self.host
                .get_by_folder(path)
                .is_some_and(|inst| inst.manifest.id == ext_id)
        }) else {
            return framed(container(muted("Extension is no longer loaded.")).padding(10));
        };
        self.extension_ui_for(idx)
    }

    fn extension_ui_for(&self, idx: usize) -> View<'_> {
        let Some(path) = self.folders.get(idx) else {
            return framed(container(muted("Select an IPC extension to view its UI.")).padding(10));
        };
        let Some(inst) = self.host.get_by_folder(path) else {
            if self.has_cached_manifest(path) {
                let err_hint = self
                    .load_errors
                    .get(path)
                    .map(|e| format!("Last error: {e}"))
                    .unwrap_or_else(|| "Extension is stopped.".to_owned());
                return components::extension_stopped_card(
                    err_hint,
                    send(E::ToggleLoaded(idx)),
                    send(E::Detail(Detail::Errors)),
                );
            }
            return framed(
                container(muted(
                    "No active UI surface. Load an extension folder containing extension.json.",
                ))
                .padding(10),
            );
        };

        let status = inst.status();
        let is_running = status.is_running();
        let toolbar = components::extension_tab_toolbar(
            inst.manifest.name.as_str(),
            status.label(),
            status_tone(&status),
            is_running.then(|| send(E::ScanHistory(idx))),
            send(E::Restart(idx)),
            is_running,
            send(E::ToggleLoaded(idx)),
        );

        let banner = match &status {
            ExtensionStatus::Crashed(reason) => Some(components::extension_crash_banner(
                reason,
                send(E::Detail(Detail::Errors)),
                send(E::Restart(idx)),
            )),
            _ => None,
        };

        let surface_keys: Vec<String> = inst.surfaces.keys().cloned().collect();
        let selected_surface = self
            .active_surfaces
            .get(&inst.manifest.id)
            .filter(|id| inst.surfaces.contains_key(*id))
            .cloned()
            .or_else(|| {
                if inst.surfaces.contains_key("main") {
                    Some("main".to_owned())
                } else {
                    surface_keys.first().cloned()
                }
            });

        let surface_tabs = (surface_keys.len() > 1).then(|| {
            let active_idx = selected_surface
                .as_deref()
                .and_then(|id| surface_keys.iter().position(|k| k == id))
                .unwrap_or(0);
            let tab_items: Vec<(String, usize)> = surface_keys
                .iter()
                .enumerate()
                .map(|(i, key)| {
                    let title = inst
                        .surfaces
                        .get(key)
                        .map(|s| s.title.as_str())
                        .filter(|t| !t.is_empty())
                        .unwrap_or(key.as_str());
                    (title.to_owned(), i)
                })
                .collect();
            let ext_id = inst.manifest.id.clone();
            let keys_for_cb = surface_keys.clone();
            components::underline_tab_bar(tab_items, active_idx, 8., move |i| {
                send(E::SelectSurface(ext_id.clone(), keys_for_cb[i].clone()))
            })
        });

        let body: View = if let Some(surface) = selected_surface
            .as_deref()
            .and_then(|id| inst.surfaces.get(id))
        {
            container(renderer::render_surface(
                &inst.manifest.id,
                &surface.surface_id,
                &surface.root,
            ))
            .padding(10)
            .width(Fill)
            .height(Fill)
            .into()
        } else {
            container(muted(
                "Extension is running but has not called ui.render yet.",
            ))
            .padding(10)
            .into()
        };

        components::extension_tab_shell(toolbar, banner, surface_tabs, body)
    }

    fn output_view(&self) -> View<'_> {
        let selected_idx = self.selected;
        let text_out = selected_idx
            .and_then(|i| self.folders.get(i))
            .and_then(|p| self.host.get_by_folder(p))
            .map(|inst| inst.output_text())
            .unwrap_or_default();
        components::log_panel(
            "Extension stdout / log.output",
            text_out,
            "No output.",
            selected_idx.map(|i| send(E::ClearOutput(i))),
        )
    }

    fn errors_view(&self) -> View<'_> {
        let selected_idx = self.selected;
        let selected_path = selected_idx.and_then(|i| self.folders.get(i));
        let mut combined = selected_path
            .and_then(|p| self.host.get_by_folder(p))
            .map(|inst| inst.errors_text())
            .unwrap_or_default();
        if let Some(load_err) = selected_path.and_then(|p| self.load_errors.get(p)) {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(load_err);
        }
        components::log_panel(
            "Extension stderr / host diagnostics",
            combined,
            "No errors.",
            selected_idx.map(|i| send(E::ClearErrors(i))),
        )
    }
}
