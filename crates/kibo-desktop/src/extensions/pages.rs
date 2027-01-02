use super::*;
use crate::components;
use Event as E;
use iced::widget::column;
use kibo::extensions::ipc::BadgeTone;

const HELP: [&str; 5] = [
    "Use Add to register a local extension folder for this session. Folders containing extension.json can be started as sandboxed IPC extensions after trust approval. Removing a row leaves files on disk.",
    "The store is empty. You can add a local folder from Installed. Kibo does not contact a marketplace or download extensions.",
    "Browse how Kibo loads local IPC extensions, approves trust, and captures output/errors. SDK examples live in the sdk/ directory.",
    "There are no custom checks in this workspace. Creating, importing and running checks is unavailable.",
    "The script library is empty. Creating, importing and running scripts is unavailable.",
];

pub(super) fn page_title(
    page: usize,
    heading: &'static str,
    summary: &'static str,
) -> View<'static> {
    let mut bar = row![
        column![title(heading), label(summary)]
            .spacing(5)
            .width(Fill)
    ]
    .spacing(10);
    if page == 2 {
        bar = bar.push(action("Download starter project", None).width(187));
    }
    bar.push(help(page)).into()
}

fn empty_table(cols: &[(&'static str, u16)]) -> View<'static> {
    framed(column![header(cols), hline(), space().height(Fill)])
}

fn filter_bar(store: bool) -> View<'static> {
    let filter = if store {
        action("Filter", None).width(66)
    } else {
        action("Filter settings", None).width(119)
    };
    let mut bar = row![filter, components::readonly_text_field("Search", "").width(Fill)];
    if store {
        bar = bar.push(help(1));
    }
    bar.push(action("⋮", None).width(26))
        .spacing(6)
        .align_y(Center)
        .into()
}

pub(super) fn split<'a>(
    width: f32,
    left: impl Into<View<'a>>,
    right: impl Into<View<'a>>,
) -> View<'a> {
    let left = container(left).width(width).height(Fill);
    let right = container(right).width(Fill).height(Fill);
    row![left, vline(), right].spacing(8).height(Fill).into()
}

impl State {
    pub(crate) fn dialog(&self, dialog: Dialog) -> View<'_> {
        match dialog {
            Dialog::SearchOptions => self.reference.options(),
            Dialog::TrustApproval => {
                let Some((folder, approval)) = self.pending_trust.as_ref() else {
                    return column![
                        title("Trust extension"),
                        hline(),
                        label("No pending extension approval."),
                        row![space().width(Fill), primary("OK", M::Dismiss)]
                    ]
                    .spacing(12)
                    .width(420)
                    .into();
                };
                let args = if approval.args.is_empty() {
                    "(none)".to_owned()
                } else {
                    approval.args.join(" ")
                };
                let perms = if approval.permissions.is_empty() {
                    "(none)".to_owned()
                } else {
                    approval
                        .permissions
                        .iter()
                        .map(|p| format!("{p:?}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                column![
                    title("Trust and start extension?").size(17),
                    hline(),
                    components::status_banner(
                        BadgeTone::Warning,
                        label(format!(
                            "This extension is untrusted or its files changed. Review its command and permissions before running code from {}.",
                            folder.display()
                        )),
                    ),
                    label(format!("ID: {}", approval.id)),
                    label(format!("Command: {}", approval.command)),
                    label(format!("Args: {args}")),
                    label(format!("Permissions: {perms}")),
                    label(format!("SHA-256: {}", approval.digest)),
                    label(format!("Sandbox: {}", approval.sandbox_mode)),
                    hline(),
                    row![
                        space().width(Fill),
                        btn("Cancel", send(E::CancelTrust)),
                        primary("Trust & Start", send(E::ConfirmTrust)),
                    ]
                    .spacing(8)
                    .align_y(Center),
                ]
                .width(560)
                .spacing(8)
                .into()
            }
            Dialog::Help(page) => column![
                title(PAGES.get(page).copied().unwrap_or("Extensions")),
                hline(),
                label(HELP.get(page).copied().unwrap_or("")),
                row![space().width(Fill), primary("OK", M::Dismiss)]
            ]
            .spacing(14)
            .width(420)
            .into(),
            Dialog::Add => {
                let duplicate = self
                    .draft
                    .as_ref()
                    .is_some_and(|path| self.folders.contains(path));
                let has_manifest = self
                    .draft
                    .as_ref()
                    .is_some_and(|path| self.has_cached_manifest(path));
                let confirm = if duplicate {
                    "Show in list"
                } else {
                    "Add folder"
                };
                let submit = if self.draft.is_some() {
                    primary(confirm, send(E::Confirm))
                } else {
                    action(confirm, None).width(108)
                };
                let note = if duplicate {
                    "This folder is already in the list."
                } else if has_manifest {
                    "IPC manifest (extension.json) detected. Added stopped; no code runs until you load and trust it."
                } else {
                    "This adds the folder to the list for this session. No code will run."
                };
                column![
                    title("Load extension").size(17),
                    hline(),
                    title("Extension details"),
                    label("Extension folder"),
                    components::folder_picker_row(
                        "Choose a folder",
                        self.draft.as_deref(),
                        send(E::Browse(Picker::Extension)),
                    ),
                    muted(note),
                    hline(),
                    title("Standard output and error"),
                    components::status_banner(
                        BadgeTone::Info,
                        label("Once an IPC extension is started, stdout and stderr are captured automatically in the Output and Errors tabs."),
                    ),
                    row![space().width(Fill), btn("Cancel", M::Dismiss), submit]
                        .spacing(8)
                        .align_y(Center),
                ]
                .width(520)
                .spacing(10)
                .into()
            }
        }
    }

    pub(super) fn store(&self, width: f32) -> View<'_> {
        let left = column![
            filter_bar(true),
            empty_table(&[("Name", 19), ("Author", 15), ("Installed", 9)]),
        ]
        .spacing(8);
        let right = components::empty_state_panel(
            "\u{e719}",
            "◇",
            40.,
            "Extension store",
            "No extensions are available in the store.",
            vec![btn("Add from folder…", send(E::Add)).into()],
        );
        paper(split(420_f32.min(width * 0.45), left, right), BG)
            .padding(12)
            .into()
    }

    pub(super) fn library(&self, page: usize, width: f32) -> View<'_> {
        let checks = page == 3;
        let (name, summary, empty) = if checks {
            (
                "Custom scan checks",
                "Manage your custom checks.",
                "No custom checks",
            )
        } else {
            (
                "Script library",
                "Manage your saved scripts.",
                "No scripts in your library",
            )
        };
        let columns: &[(&str, u16)] = if checks {
            &[("Enabled", 8), ("Name", 22), ("Date last modified", 15)]
        } else {
            &[
                ("Name", 14),
                ("Function", 11),
                ("Location", 12),
                ("Date last modified", 16),
            ]
        };
        let mut tools = row![
            action("New", None).width(86),
            action("Import", None).width(82),
            space().width(7)
        ]
        .spacing(6)
        .align_y(Center);
        for (icon, fallback, caption) in [
            ("\u{e70f}", "✎", "Edit"),
            ("\u{e8c8}", "⧉", "Duplicate"),
            ("\u{e8a7}", "↗", "Export"),
            ("\u{e74d}", "×", "Delete"),
        ] {
            tools = tools.push(components::tip(
                container(glyph(icon, fallback, 15.).tone(MUTED)).center(24),
                caption,
                tooltip::Position::Bottom,
            ));
        }
        let left = column![tools, filter_bar(false), empty_table(columns)].spacing(9);
        let right = components::empty_state_panel(
            "\u{e945}",
            "ϟ",
            48.,
            empty,
            "Creation and import are unavailable.",
            vec![
                btn(
                    "Learn more",
                    M::Toggle(Popup::Extension(Dialog::Help(page))),
                )
                .into(),
                action(if checks { "New check" } else { "New script" }, None)
                    .width(104)
                    .into(),
            ],
        );
        paper(
            column![
                page_title(page, name, summary),
                split(602_f32.min(width * 0.51), left, right)
            ]
            .spacing(18),
            BG,
        )
        .padding(12)
        .into()
    }

    pub(crate) fn settings(&self) -> View<'_> {
        column![
            title("Startup behavior").size(17),
            muted("Startup options are unavailable. The folder list lasts for this session."),
            unavailable("Automatically reload extensions on startup"),
            unavailable("Automatically update installed extensions on startup"),
            hline(),
            title("Load behavior").size(17),
            unavailable("Hide dialog on reload"),
            hline(),
            title("Extension folder").size(17),
            label("Choose where the folder picker opens for this session."),
            components::folder_picker_row(
                "Choose a folder",
                self.directory.as_deref(),
                send(E::Browse(Picker::DefaultDirectory)),
            ),
            row![
                action(
                    "Reset",
                    self.directory.as_ref().map(|_| send(E::ClearDirectory))
                )
                .width(74),
                btn(
                    "Open Installed",
                    M::Settings(settings::Event::FocusMain(Tab::Extensions, 0))
                ),
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(12)
        .width(Fill)
        .into()
    }
}
