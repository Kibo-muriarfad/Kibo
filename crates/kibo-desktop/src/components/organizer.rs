//! Reusable UI components for the Organizer workspace (collections sidebar, header bar,
//! confirmation dialogs, empty states, and notes panel).

use crate::{Message as M, View, components, theme, widgets::*};
use iced::{
    Alignment::Center,
    Fill,
    widget::{column, container, row, scrollable, space, text},
};

/// Single row inside the Organizer collections sidebar (`INBOX` tag, clipped name, and `open/total` count pill).
pub fn collection_sidebar_row<'a>(
    name: &'a str,
    is_inbox: bool,
    selected: bool,
    total: usize,
    open: usize,
    on_select: M,
) -> View<'a> {
    let bg = if selected {
        theme::site_map::ORGANIZER_PICKED_BG
    } else {
        CLEAR
    };
    let badge_text = if open > 0 && open < total {
        format!("{open}/{total}")
    } else {
        total.to_string()
    };
    let mut item = row![].align_y(Center).spacing(6);
    if is_inbox {
        item = item.push(components::pill_badge(
            "INBOX",
            theme::site_map::METHOD_GET_FG,
            theme::site_map::METHOD_GET_BG,
            9.,
            [1, 4],
        ));
    }
    item = item
        .push(
            container(label(name).wrapping(text::Wrapping::None))
                .clip(true)
                .width(Fill),
        )
        .push(components::pill_badge(
            badge_text,
            theme::site_map::ORGANIZER_BADGE_FG,
            theme::site_map::COUNT_BG,
            10.,
            [1, 5],
        ));
    control(item, on_select, bg)
        .padding([7, 11])
        .width(Fill)
        .into()
}

/// Complete Organizer collections sidebar (`Collections` title, `+ New`, search input, and scrollable list).
pub fn collection_sidebar<'a>(
    width: f32,
    search_query: &'a str,
    on_search: impl Fn(String) -> M + 'a,
    on_new: M,
    rows: Vec<View<'a>>,
) -> View<'a> {
    let add = control(label("+ New").size(12), on_new, HEAD).padding([3, 8]);
    let head = column![
        row![title("Collections").size(17), space().width(Fill), add].align_y(Center),
        field("Search collections", search_query, on_search),
    ]
    .spacing(10)
    .padding(10);
    let mut list = column![].width(Fill);
    for r in rows {
        list = list.push(r);
    }
    paper(column![head, scrollable(list).height(Fill)], BG)
        .height(Fill)
        .width(width)
        .into()
}

/// Top header bar for an active Organizer collection (title, optional Rename, JSON/CSV/MD export, optional Item actions).
#[allow(clippy::too_many_arguments)]
pub fn collection_header_bar<'a>(
    collection_name: &'a str,
    on_rename: Option<M>,
    on_export_json: M,
    on_export_csv: M,
    on_export_md: M,
    on_item_actions: Option<M>,
    compact_contents_tab: bool,
) -> View<'a> {
    let mut heading = row![
        container(title(collection_name).wrapping(text::Wrapping::None))
            .clip(true)
            .width(Fill)
    ]
    .spacing(8)
    .align_y(Center);
    if let Some(rename_msg) = on_rename {
        heading = heading.push(link("Rename", rename_msg));
    }
    heading = heading
        .push(link("JSON", on_export_json))
        .push(link("CSV", on_export_csv))
        .push(link("MD", on_export_md));
    if let Some(actions_msg) = on_item_actions {
        heading = heading.push(btn("Item actions", actions_msg));
    }
    if compact_contents_tab {
        heading = heading.push(tab("Contents", M::Ignore, true));
    }
    paper(container(heading).padding([0, 10]).center_y(37), BG).into()
}

/// Centered empty-state panel for an empty Organizer Inbox or custom collection.
pub fn organizer_empty_state<'a>(
    is_inbox: bool,
    on_open_logger: M,
    on_rename: Option<M>,
    on_delete: Option<M>,
) -> View<'a> {
    let mut hint = column![
        container(empty_art()).center_y(96),
        space().height(18),
        title(if is_inbox {
            "Organizer inbox is empty"
        } else {
            "Collection is empty"
        })
        .size(19),
        label("Use Send to Organizer in the message menu to save an item in Inbox.").width(295),
        link("Open Logger", on_open_logger),
    ]
    .align_x(Center)
    .spacing(12);
    if let (Some(rename_msg), Some(delete_msg)) = (on_rename, on_delete) {
        hint = hint.push(
            row![
                btn("Rename collection", rename_msg),
                btn("Delete collection", delete_msg),
            ]
            .spacing(8),
        );
    }
    container(hint).center(Fill).into()
}

/// Standardized confirmation dialog body (message + right-aligned `Cancel` and primary action button).
pub fn confirm_dialog_body<'a>(
    message: impl Into<String>,
    confirm_label: &'static str,
    on_confirm: M,
    on_cancel: M,
) -> View<'a> {
    column![
        label(message.into()),
        row![
            space().width(Fill),
            btn("Cancel", on_cancel),
            primary(confirm_label, on_confirm),
        ]
        .spacing(8),
    ]
    .spacing(12)
    .into()
}

/// Standardized right-aligned dialog action row (`Cancel` + primary confirm button).
pub fn dialog_action_row<'a>(
    confirm_label: &'static str,
    on_confirm: M,
    on_cancel: M,
) -> View<'a> {
    row![
        space().width(Fill),
        btn("Cancel", on_cancel),
        primary(confirm_label, on_confirm),
    ]
    .spacing(8)
    .into()
}

/// Framed bottom notes panel shell (`Notes` header + editor widget at configured height).
pub fn notes_panel_shell<'a>(
    heading: &'static str,
    height: f32,
    editor: impl Into<View<'a>>,
) -> View<'a> {
    column![container(bold(heading)).padding([2, 6]), editor.into()]
        .height(height)
        .into()
}
