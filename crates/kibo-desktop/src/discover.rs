//! Native Discover pages backed by the project roadmap.
use super::{App, FileAction, Message as M, Popup, Tab, View, widgets::*};
use iced::{
    Center, Fill, Task,
    widget::{column, *},
};

const PROJECT: &str = "https://github.com/Kibo-muriarfad/Kibo";
const WEBSITE: &str = "https://getikibo.tech";
const DOCS: &str = "https://getikibo.tech/docs";
const ROADMAP: &str = include_str!(concat!(env!("OUT_DIR"), "/roadmap.md"));

#[derive(Clone, Copy, Debug)]
pub enum Resource {
    Definition(u32),
    Cwe(u32),
    Project,
    Site,
    Latest,
    Documentation,
    Issues,
    NewIssue,
    Releases,
    Contributing,
}

impl Resource {
    fn url(self) -> String {
        match self {
            Self::Definition(id) => format!("https://github.com/Kibo-muriarfad/Kibo/blob/main/docs/alerts/{id}.md"),
            Self::Cwe(id) => format!("https://cwe.mitre.org/data/definitions/{id}.html"),
            Self::Documentation => DOCS.into(),
            Self::Site => WEBSITE.into(),
            Self::Latest => format!("{PROJECT}/releases/latest"),
            Self::Project => PROJECT.into(),
            Self::Issues => format!("{PROJECT}/issues"),
            Self::NewIssue => format!("{PROJECT}/issues/new"),
            Self::Releases => WEBSITE.into(),
            Self::Contributing => format!("{PROJECT}/blob/main/CONTRIBUTING.md"),
        }
    }

    pub fn open(self, app: &mut App) -> Task<M> {
        let url = self.url();
        if open::that(&url).is_err() {
            app.status = "Could not open a browser. Link copied.".into();
            return iced::clipboard::write(url);
        }
        Task::none()
    }
}

fn entries(markdown: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut area = "Suite";
    markdown.lines().filter_map(move |line| {
        if let Some(name) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
        {
            area = name.trim();
            return None;
        }
        if let Some(feature) = line.strip_prefix("- [ ] ") {
            return Some((area, feature.trim(), ""));
        }
        let (feature, reference) = line
            .strip_prefix('|')?
            .trim_end_matches('|')
            .rsplit_once('|')?;
        let code = reference.trim().trim_matches('`');
        code.starts_with("OT-")
            .then_some((area, feature.trim(), code))
    })
}

fn hero(compact: bool) -> View<'static> {
    let text = column![
        bold("Kibo").size(22),
        label("Explore captured traffic, compare messages and review findings.")
            .size(13),
    ]
    .spacing(6)
    .width(if compact { 500 } else { 640 });
    paper(container(text).center_x(Fill).padding([18, 24]), HEAD)
        .width(Fill)
        .into()
}

fn resources(compact: bool) -> View<'static> {
    use Resource::*;
    let mut strip = row![].spacing(16);
    for (title, detail, code, alt, resource) in [
        (
            "Documentation",
            "Guides and docs on getikibo.tech",
            "\u{e736}",
            "▤",
            Documentation,
        ),
        (
            "Issues",
            "Report a bug or request a feature",
            "\u{e897}",
            "?",
            Issues,
        ),
        (
            "Releases",
            "Download from the Kibo website",
            "\u{e896}",
            "↓",
            Releases,
        ),
    ] {
        let icon = crate::components::bordered_box(
            glyph(code, alt, if compact { 20. } else { 24. }),
            WHITE,
            8.,
        )
        .center(if compact { 34 } else { 46 });
        let caption = column![
            bold(title).size(if compact { 12 } else { 14 }),
            label(detail).size(12)
        ]
        .spacing(3);
        let inner: View = if compact {
            column![icon, caption].spacing(6).into()
        } else {
            row![icon, caption].align_y(Center).spacing(10).into()
        };
        strip = strip.push(
            crate::components::hover_tile_btn(
                container(inner).center_y(if compact { 96 } else { 62 }),
                M::Resource(resource),
                8.,
            )
            .padding([8, 12]),
        );
    }
    container(strip).padding([16, 24]).into()
}

fn gallery(compact: bool, keys: &crate::interactions::Bindings) -> View<'static> {
    let key = crate::hotkey_actions::ACTIONS
        .iter()
        .find(|a| a.name == "Open command palette")
        .map_or("", |a| keys.get(a));
    let hint = if key.is_empty() {
        "Open a tool, subtab or setting.".into()
    } else {
        format!("Press {key} to open a tool, subtab or setting.")
    };
    let mut tiles = row![].spacing(16);
    for (name, description, sample, action) in [
        (
            "Command palette",
            hint.as_str(),
            "proxy|\n→ Go to Proxy\n→ Proxy > HTTP history\n→ Proxy > Intercept",
            M::Toggle(Popup::Palette),
        ),
        (
            "Intruder",
            "Open a saved results table to review status, timing and errors.",
            "Request    Status\n1          200\n2          304\n3          404",
            M::Go(Tab::Intruder, 0),
        ),
        (
            "Inspector",
            "Review request attributes and headers alongside a saved message.",
            "Request attributes   2\nRequest headers      3\nResponse headers     6",
            M::Select(Tab::Logger),
        ),
    ] {
        let sample = crate::components::bordered_box(
            mono(sample).size(if compact { 11 } else { 13 }),
            BG,
            6.,
        )
        .padding(10)
        .width(Fill)
        .height(100)
        .clip(true);
        let tile = column![sample, bold(name), label(description.to_owned()).size(13)].spacing(8);
        tiles = tiles.push(
            crate::components::outlined_card_btn(
                container(tile).height(if compact { 206 } else { 180 }),
                action,
                8.,
            )
            .padding([12, 14]),
        );
    }
    column![
        container(title("Discover more").size(22)).center_x(Fill),
        tiles
    ]
    .padding([16, 24])
    .spacing(16)
    .into()
}

fn guide() -> View<'static> {
    let step = |title: &'static str, hint: &'static str, action| {
        crate::components::outlined_card_btn(
            container(column![bold(title), label(hint)].spacing(7)).height(76),
            action,
            8.,
        )
        .padding(14)
    };
    column![
        title("Getting started").size(19),
        label("Follow these four steps to review a saved capture."),
        row![step("1. Set the target scope","Use Target > Scope to include or exclude hosts and URL prefixes.",M::Go(Tab::Target,1)),
             step("2. Map the website","Import a HAR or traffic XML file. Target displays the recorded hosts and paths.",M::File(FileAction::Traffic))].spacing(12),
        row![step("3. Inspect the traffic","Select an exchange in Logger to review its request, response and headers.",M::Select(Tab::Logger)),
             step("4. Review findings","Check saved response headers in Dashboard and open the findings under Target > Issues.",M::Toggle(Popup::Task))].spacing(12)
    ].spacing(10).padding([16,24]).into()
}

impl App {
    pub(super) fn discover(&self) -> View<'_> {
        if self.page() == 0 {
            let compact = self.width / self.zoom < 1100.;
            return paper(
                scrollable(column![
                    hero(compact),
                    resources(compact),
                    gallery(compact, &self.settings.store.current.hotkeys),
                    guide()
                ])
                .id("discover"),
                BG,
            )
            .width(Fill)
            .height(Fill)
            .into();
        }
        let query = self.search.to_lowercase();
        let show_codes = entries(ROADMAP).any(|(_, _, code)| !code.is_empty());
        let mut list = column![].width(Fill);
        let mut count = 0;
        for (area, feature, code) in entries(ROADMAP) {
            if !query.is_empty()
                && ![area, feature, code]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&query))
            {
                continue;
            }
            let mut line = row![
                container(label(area)).width(iced::Length::FillPortion(2)),
                container(label(feature)).width(iced::Length::FillPortion(6)),
            ]
            .spacing(6);
            if show_codes {
                let reference: View<'_> = if code.is_empty() {
                    space().into()
                } else {
                    link(code, M::Copy(code.into())).into()
                };
                line = line.push(container(reference).width(iced::Length::FillPortion(3)));
            }
            list = list.push(
                paper(line, if count % 2 == 0 { WHITE } else { BG })
                    .padding([5, 6])
                    .width(Fill),
            );
            count += 1;
        }
        if count == 0 {
            list = list.push(
                container(label(if ROADMAP.is_empty() {
                    "Roadmap data is unavailable in this build."
                } else {
                    "No matching features."
                }))
                .padding(10),
            );
        }
        column![
            title("Roadmap").size(18),
            label("Planned features from the Kibo roadmap."),
            row![
                primary("Open project on GitHub", M::Resource(Resource::Project)),
                space().width(Fill),
                field("Search roadmap", &self.search, M::Search).width(260)
            ]
            .align_y(Center),
            column![
                if show_codes {
                    header(&[("Area", 2), ("Feature", 6), ("Reference", 3)])
                } else {
                    header(&[("Area", 2), ("Feature", 6)])
                },
                scrollable(list).height(Fill)
            ]
        ]
        .spacing(10)
        .padding(16)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roadmap_groups_features_by_reference() {
        let sample = "## Workspace\n| Feature | Reference |\n| Projects | OT-PROJECTS |\n## Tools\n| Local | OT-LOCAL |";
        assert_eq!(
            entries(sample).collect::<Vec<_>>(),
            [
                ("Workspace", "Projects", "OT-PROJECTS"),
                ("Tools", "Local", "OT-LOCAL")
            ]
        );
        if !ROADMAP.is_empty() {
            assert_eq!(
                entries(ROADMAP).count(),
                ROADMAP
                    .lines()
                    .filter(|line| line.starts_with("- [ ] ")
                        || (line.starts_with('|') && line.contains("OT-")))
                    .count()
            );
        }
    }

    #[test]
    fn roadmap_shows_only_open_checklist_items() {
        let sample = "## Planned\n### Desktop\n- [x] Done\n- [ ] Pending";
        assert_eq!(
            entries(sample).collect::<Vec<_>>(),
            [("Desktop", "Pending", "")]
        );
    }

    #[test]
    fn discover_links_and_roadmap_point_to_kibo_repository() {
        assert_eq!(PROJECT, "https://github.com/Kibo-muriarfad/Kibo");
        assert_eq!(Resource::Documentation.url(), "https://getikibo.tech/docs");
        assert_eq!(
            Resource::Issues.url(),
            "https://github.com/Kibo-muriarfad/Kibo/issues"
        );
        assert_eq!(Resource::Releases.url(), "https://getikibo.tech");
        assert_eq!(Resource::Site.url(), "https://getikibo.tech");
        if !ROADMAP.is_empty() {
            assert!(entries(ROADMAP).count() > 0);
        }
    }
}
