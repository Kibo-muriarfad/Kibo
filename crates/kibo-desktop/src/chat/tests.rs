use super::*;
use crate::tests::{TestLayout, finish};
use Action as A;

fn act(app: &mut App, action: Action) {
    let _ = app.update(msg(action));
}

fn pick_model(app: &mut App, id: &str) {
    let model = Model {
        id: id.into(),
        context_tokens: None,
        max_output_tokens: None,
    };
    let idx = app.chat.index;
    app.chat.sessions[idx].update(Progress::Models(Ok(vec![model.clone()])));
    act(app, A::PickModel(model));
}

#[test]
fn chat_layout_collapsing_sessions_keeps_draft_search_and_page() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.width = 1200. * app.zoom;
    act(&mut app, A::Journal(journal::Event::NewText));
    let index = app.chat.index;
    app.chat.sessions[index].editor = text_editor::Content::with_text("unfinished draft");
    act(
        &mut app,
        A::Journal(journal::Event::Filter("no-match".into())),
    );
    act(&mut app, A::Page(Page::Usage));
    let open = TestLayout::window(&app, app.main_window);
    assert!(open.has_text("No matching chats") && !open.has_text("Hide"));
    assert!(open.has_text("Session usage"));
    app.width = 760. * app.zoom;
    act(&mut app, A::ToggleHeaderMenu);
    let narrow = TestLayout::window(&app, app.main_window);
    assert!(narrow.has_text("Sessions") && !narrow.has_text("Show sessions"));
    act(&mut app, A::ToggleHeaderMenu);
    app.width = 1200. * app.zoom;
    assert!(TestLayout::window(&app, app.main_window).has_text("No matching chats"));
    act(&mut app, A::Journal(journal::Event::Filter(String::new())));
    assert!(!TestLayout::window(&app, app.main_window).has_text("No matching chats"));
    assert_eq!(app.chat.index, index);
    assert!(app.chat.page == Page::Usage);
    assert_eq!(app.chat.sessions[index].editor.text(), "unfinished draft");
}

#[test]
fn chat_layout_response_options_preserve_values_across_views() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.height = 1050. * app.zoom;
    act(&mut app, A::Page(Page::Provider));
    let closed = TestLayout::window(&app, app.main_window);
    assert!(closed.has_text("Response options") && closed.has_text("API key"));
    assert!(!closed.has_text("Temperature"));
    act(&mut app, A::ToggleResponseOptions);
    let open = TestLayout::window(&app, app.main_window);
    assert!(open.has_text("Temperature"), "missing Temperature");
    assert!(!open.has_text("Max input bytes"));
    assert!(!open.has_text("Max output tokens"));
    act(&mut app, A::Set(Field::Temperature, Zeroizing::new("0.4".to_owned())));
    let stream = !app.chat.sessions[0].profile.stream;
    act(&mut app, A::Stream(stream));
    act(&mut app, A::ToggleResponseOptions);
    act(&mut app, A::Page(Page::Chat));
    act(&mut app, A::Page(Page::Provider));
    assert!(!TestLayout::window(&app, app.main_window).has_text("Temperature"));
    act(&mut app, A::ToggleResponseOptions);
    let profile = &app.chat.sessions[0].profile;
    assert_eq!(profile.temperature, "0.4");
    assert_eq!(profile.stream, stream);
}

#[test]
fn chat_layout_tools_view_is_clean_and_lists_registered_tools() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let summary = format!("Kibo Agent Tools ({})", all_active_tool_specs().len());

    // Normal laptop viewport and narrow docked width render clean Tools drawer without search or link buttons.
    for (w, h) in [(1280., 720.), (360., 720.)] {
        app.width = w * app.zoom;
        app.height = h * app.zoom;
        act(&mut app, A::Page(Page::Context));
        let layout = TestLayout::window(&app, app.main_window);
        assert!(layout.has_text("Agent Tools"));
        assert!(layout.has_text(&summary));
        assert!(!layout.has_text("Tool permissions"));
        assert!(!layout.has_text("Hide list"));
        assert!(!layout.has_text("Show list"));
        assert!(!layout.has_text("Filter tools"));
    }

    // Help view also stays clean without cross-navigation buttons.
    act(&mut app, A::Page(Page::Help));
    let help_layout = TestLayout::window(&app, app.main_window);
    assert!(!help_layout.has_text("Tool permissions"));

    // Tall viewport ensures every row inside the scrollable Tools catalog is visible for name checks.
    app.width = 1280. * app.zoom;
    app.height = 3600. * app.zoom;
    for enabled in [true, false] {
        app.chat.sessions[0].tools_enabled = enabled;
        act(&mut app, A::Page(Page::Context));
        let tools_layout = TestLayout::window(&app, app.main_window);
        assert!(tools_layout.has_text(&summary));
        for spec in all_active_tool_specs() {
            assert!(tools_layout.has_text(&spec.name), "missing {}", spec.name);
        }
        assert_eq!(app.chat.sessions[0].tools_enabled, enabled);
        assert!(app.chat.sessions[0].pending.is_none());
        assert!(app.chat.sessions[0].turns.is_empty());
    }
}

#[test]
fn unsent_goal_draft_can_be_replaced_and_blocked_goal_mentions_cancel() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let send_cmd = |app: &mut App, text: &str| {
        let i = app.chat.index;
        app.chat.sessions[i].editor = text_editor::Content::with_text(text);
        finish(app, msg(A::Send));
    };

    // 1. First /goal stages the draft in Chat without sending; replacing it works without /goal cancel.
    send_cmd(&mut app, "/goal First objective");
    assert!(matches!(app.chat.page, Page::Chat));
    assert_eq!(
        app.chat.sessions[0].record.plan.active().unwrap().title,
        "First objective"
    );
    send_cmd(&mut app, "/goal Second objective");
    assert!(matches!(app.chat.page, Page::Chat));
    assert_eq!(
        app.chat.sessions[0].record.plan.active().unwrap().title,
        "Second objective"
    );
    assert_eq!(app.chat.sessions[0].record.plan.goals.len(), 1);

    // 2. A genuinely active/paused goal is auto-cancelled when a new /goal is started, staying on Chat.
    app.chat.sessions[0]
        .record
        .plan
        .command("pause")
        .expect("pause active goal");
    let prev_index = app.chat.sessions[0].record.plan.goals.len() - 1;
    send_cmd(&mut app, "/goal Renewed objective");
    assert!(matches!(app.chat.page, Page::Chat));
    assert_eq!(
        app.chat.sessions[0].record.plan.goals[prev_index].phase,
        plan::Phase::Cancelled
    );
    assert_eq!(
        app.chat.sessions[0].record.plan.active().unwrap().title,
        "Renewed objective"
    );

    // 4. /goal cancel clears the renewed goal while staying on Chat.
    send_cmd(&mut app, "/goal cancel");
    assert!(matches!(app.chat.page, Page::Chat));
    assert!(app.chat.sessions[0].record.plan.goals.last().unwrap().ended());
}

#[test]
fn memory_and_skills_view_is_simplified_without_legacy_controls() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.height = 1200. * app.zoom;
    act(&mut app, A::Page(Page::Library));
    let empty = TestLayout::window(&app, app.main_window);
    assert!(empty.has_text("Skills"));
    assert!(empty.has_text("Empty. Use /memory <note> or /skills add <name> <text>."));
    assert!(!empty.has_exact("Notes"));
    assert!(!empty.has_exact("Pending review"));
    assert!(!empty.has_exact("Delete"));

    let i = app.chat.index;
    app.chat.sessions[i]
        .record
        .library
        .command("skills", "add concise-note Keep findings brief.", &[])
        .expect("stage skill");
    let pending = TestLayout::window(&app, app.main_window);
    assert!(pending.has_text("Skills"));
    assert!(pending.has_text("Enable skills"));
    assert!(pending.has_text("Auto-suggest skills locally"));
    assert!(pending.has_text("Pending review"));
    assert!(pending.has_text("Approve globally"));
    assert!(pending.has_text("Reject"));
    assert!(!pending.has_text("Import SKILL.md"));
    assert!(!pending.has_text("Templates"));

    finish(
        &mut app,
        msg(A::Library(super::library::Action::Approve(0))),
    );
    app.width = 760. * app.zoom;
    let approved = TestLayout::window(&app, app.main_window);
    assert!(approved.has_exact("Skills"));
    assert!(!approved.has_exact("Pending review"));
    assert!(approved.has_text("/concise-note"));
    assert!(approved.has_text("Keep findings brief."));
    assert!(!approved.has_exact("Details"));
    assert!(approved.has_exact("Delete"));
    assert!(!approved.has_exact("Use"));
    assert!(!approved.has_exact("Pin"));
    assert!(!approved.has_exact("Lock"));
    assert!(!approved.has_exact("Export"));
    assert!(!approved.has_exact("Archive"));
    assert!(!approved.has_text("Delete after 30 days without use"));
}

#[test]
fn memory_and_skills_details_expand_one_skill_at_a_time() {
    use library::Action as L;

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.height = 1200. * app.zoom;
    act(&mut app, A::Page(Page::Library));
    let brief = "Start with a summary.\nUse short paragraphs.";
    let long = format!("{} End.", "é".repeat(120));
    for (name, body) in [("brief", brief), ("long", long.as_str())] {
        app.chat.sessions[app.chat.index]
            .record
            .library
            .command("skills", &format!("add {name} {body}"), &[])
            .unwrap();
        assert!(TestLayout::window(&app, app.main_window).has_exact(body));
        finish(&mut app, msg(A::Library(L::Approve(0))));
    }
    let closed = TestLayout::window(&app, app.main_window);
    assert!(closed.has_exact("Start with a summary…"));
    assert!(closed.has_exact(&format!("{}…", "é".repeat(120))));
    assert!(closed.has_exact("Details"));
    for (index, first, second) in [(0, true, false), (1, false, true), (1, false, false)] {
        act(&mut app, A::Library(L::ToggleDetails(index)));
        let layout = TestLayout::window(&app, app.main_window);
        assert_eq!(layout.has_exact(brief), first);
        assert_eq!(layout.has_exact(&long), second);
        assert_eq!(layout.has_exact("Hide details"), first || second);
    }
}

#[test]
fn chat_layout_goal_instructions_preserve_the_objective() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Journal(journal::Event::NewText));
    act(&mut app, A::Page(Page::Goals));
    act(
        &mut app,
        A::Command(commands::Command::Objective("Write a guide".into())),
    );
    for expanded in [false, true, false] {
        let layout = TestLayout::window(&app, app.main_window);
        assert!(layout.has_text("Start goal"));
        assert_eq!(layout.has_text(plan::DIRECTIVE), expanded);
        let session = &app.chat.sessions[app.chat.index];
        assert_eq!(session.goal_draft, "Write a guide");
        assert!(session.record.plan.goals.is_empty());
        act(&mut app, A::ToggleGoalInstructions);
    }
}

#[test]
fn chat_layout_responsive_pages() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    act(&mut app, A::Journal(journal::Event::NewText));
    let session = &mut app.chat.sessions[app.chat.index];
    session.turns.push(Exchange {
        time: "2026-12-17 08:15:21 +07:00".into(),
        input: "Can you help me with **Markdown**?".into(),
        output: "**Of course.** Use `backticks` to format code.\n\n- Add a heading\n- Use *italic* for emphasis".into(),
        ..Default::default()
        });
    session.sync_rendered();
    for (width, height, dock) in [
        (360, 460, true),
        (380, 720, true),
        (729, 610, false),
        (730, 610, false),
        (950, 610, false),
        (1120, 690, false),
    ] {
        app.settings.store.current.dark = width == 380;
        app.chat.sessions[app.chat.index].editor =
            text_editor::Content::with_text(if width == 360 { "/" } else { "" });
        app.width = width as f32 * app.zoom;
        app.height = height as f32 * app.zoom;
        for (page, anchor) in [
            (Page::Chat, "Send"),
            (Page::Provider, "API key"),
            (Page::Goals, "Start goal"),
            (Page::Context, "Agent Tools"),
            (Page::Examples, "Prompts"),
            (Page::Help, "Chat commands"),
            (Page::Usage, "Session usage"),
            (Page::History, "Rename"),
            (Page::Library, "Skills"),
        ] {
            act(&mut app, A::Page(page));
            let size = iced::Size::new(width as f32, height as f32);
            let mut renderer = crate::tests::renderer(crate::FACE, iced::Pixels(16.));
            let mut ui = iced_runtime::UserInterface::build(
                app.chat_view(dock),
                size,
                Default::default(),
                &mut renderer,
            );
            let mut layout = TestLayout::default();
            ui.operate(&renderer, &mut layout);
            let bounds = iced::Rectangle::with_size(size);
            let expected: &[&str] = &["+ New", "⋮", anchor];
            for &name in expected {
                if width < 560 && page != Page::Chat && name == anchor {
                    assert!(
                        layout.has_text(name),
                        "{name} missing on {page} {size:?}"
                    );
                } else {
                    let point = layout.point(name, 0);
                    assert!(
                        bounds.contains(point),
                        "{name} at {point:?} on {page} {size:?}"
                    );
                }
            }
            if page == Page::History {
                assert!(layout.has_text("Can you help me with Markd"));
                assert!(!layout.has_text("**Mark"));
            }
            if page == Page::Chat && width == 360 {
                assert!(layout.has_text("/export"));
                assert!(layout.point("/help", 0).y < layout.point("Send", 0).y);
            }
            let theme = app.settings.store.current.theme();
            ui.draw(
                &mut renderer,
                &theme,
                &Default::default(),
                iced::mouse::Cursor::Unavailable,
            );
        }
    }
}

#[test]
fn chat_slash_menu_wraps_and_resets_on_typing() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    act(&mut app, A::Journal(journal::Event::NewText));
    let i = app.chat.index;
    let insert = |c| A::Edit(text_editor::Action::Edit(text_editor::Edit::Insert(c)));
    act(&mut app, insert('/'));
    let last = app.update(msg(A::Command(commands::Command::Move(-1))));
    assert!(iced_runtime::task::into_stream(last).is_some());
    let selected = app.chat.sessions[i].selected;
    assert!(selected > 0);
    act(
        &mut app,
        A::Edit(text_editor::Action::Move(text_editor::Motion::End)),
    );
    assert_eq!(app.chat.sessions[i].selected, selected);
    let reset = app.update(msg(insert('h')));
    assert!(iced_runtime::task::into_stream(reset).is_some());
    assert_eq!(app.chat.sessions[i].selected, 0);
    assert_eq!(app.chat.sessions[i].editor.text(), "/h");
    assert!(app.chat.sessions[i].suggestions().is_some());
}

#[test]
fn chat_composer_enter_sends_and_shift_enter_inserts_a_line() {
    use iced::keyboard::{
        Key, Modifiers,
        key::{Code, Named, Physical},
    };
    use text_editor::{Binding, KeyPress, Status};

    let press = |key: Named, modifiers| KeyPress {
        key: Key::Named(key),
        modified_key: Key::Named(key),
        physical_key: Physical::Code(if key == Named::Tab {
            Code::Tab
        } else {
            Code::Enter
        }),
        modifiers,
        text: None,
        status: Status::Focused { is_hovered: false },
    };
    let mut session = Session::new(Provider::OpenAI.profile());
    for draft in ["hello", "first\nsecond", "/help", "/goal"] {
        session.editor = text_editor::Content::with_text(draft);
        let binding = session.command_key();
        for modifiers in [Modifiers::empty(), Modifiers::COMMAND] {
            assert!(matches!(
                binding(press(Named::Enter, modifiers)),
                Some(Binding::Custom(M::Chat(A::Send)))
            ));
        }
        assert!(matches!(
            binding(press(Named::Enter, Modifiers::SHIFT)),
            Some(Binding::Enter)
        ));
        let mut unfocused = press(Named::Enter, Modifiers::empty());
        unfocused.status = Status::Active;
        assert!(binding(unfocused).is_none());
    }
    session.editor = text_editor::Content::with_text("/hel");
    for key in [Named::Tab, Named::Enter] {
        assert!(matches!(
            session.command_key()(press(key, Modifiers::empty())),
            Some(Binding::Custom(M::Chat(A::Command(commands::Command::Select(name))))) if name == "help"
        ));
    }

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.chat.sessions[0].editor = text_editor::Content::with_text("/");
    for key in [Named::ArrowDown, Named::Enter] {
        let Some(Binding::Custom(message)) =
            app.chat.sessions[0].command_key()(press(key, Modifiers::empty()))
        else {
            panic!("expected a menu action");
        };
        finish(&mut app, message);
    }
    let s = &app.chat.sessions[0];
    assert_eq!(s.editor.text(), "/new ");
    assert_eq!(s.editor.cursor().position.column, 5);
    assert!(s.suggestions().is_none() && s.pending.is_none());
    assert!(matches!(
        s.command_key()(press(Named::Enter, Modifiers::empty())),
        Some(Binding::Custom(M::Chat(A::Send)))
    ));
}

#[test]
fn sending_while_busy_queues_and_the_queue_flushes_after_the_reply() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let i = app.chat.index;
    let profile = &mut app.chat.sessions[i].profile;
    profile.model = "gpt-test".into();
    profile.key = Zeroizing::new("k-test".into());
    // Start a busy turn without scheduling the provider task.
    app.chat.sessions[i].editor = text_editor::Content::with_text("first question");
    let _ = app.update(msg(A::Send));
    assert!(app.chat.sessions[i].pending.is_some());
    // While busy, sending a new draft must queue it instead of being swallowed.
    app.chat.sessions[i].editor = text_editor::Content::with_text("follow-up");
    let _ = app.update(msg(A::Send));
    {
        let s = &app.chat.sessions[i];
        assert_eq!(s.queue.len(), 1, "busy send enqueues");
        assert_eq!(s.queue[0].text, "follow-up");
        assert!(s.editor.text().is_empty(), "editor clears after queueing");
    }
    // Completion flushes the queued message as a new turn (oldest first).
    let token = app.chat.sessions[i].pending.as_ref().unwrap().0.clone();
    let _ = app.update(msg(A::Update(
        token,
        Progress::Reply(Ok(Reply::Text("answer".into()))),
    )));
    let s = &app.chat.sessions[i];
    assert!(s.queue.is_empty(), "queue flushed after completion");
    assert!(s.pending.is_some(), "queued message started a new turn");
    assert_eq!(s.outgoing.as_ref().map(|o| o.draft.as_str()), Some("follow-up"));
}

#[test]
fn new_chat_stays_available_while_an_agent_run_is_busy() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let i = app.chat.index;
    let profile = &mut app.chat.sessions[i].profile;
    profile.model = "gpt-test".into();
    profile.key = Zeroizing::new("k-test".into());
    app.chat.sessions[i].editor = text_editor::Content::with_text("long running question");
    let _ = app.update(msg(A::Send));
    assert!(app.chat.sessions[i].pending.is_some());
    // The escape hatch must stay reachable: start a new chat mid-run...
    let _ = app.update(msg(A::New));
    assert_eq!(app.chat.sessions.len(), 2, "new chat opens during a busy run");
    assert_eq!(app.chat.index, 1);
    assert!(app.chat.sessions[1].turns.is_empty());
    // ...and the fresh chat can switch providers immediately.
    let _ = app.update(msg(A::Choose(Provider::Anthropic)));
    assert_eq!(app.chat.sessions[1].profile.provider, Provider::Anthropic);
    // The original run keeps going in the background.
    assert!(app.chat.sessions[0].pending.is_some());
}

#[test]
fn switching_provider_mid_chat_summarizes_history_into_the_next_send() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let i = app.chat.index;
    {
        let s = &mut app.chat.sessions[i];
        s.tools_enabled = true;
        s.profile.model = "gpt-test".into();
        s.profile.key = Zeroizing::new("k-test".into());
        s.profile.provider = Provider::OpenAI;
        s.editor = text_editor::Content::with_text("history question");
        s.agent_turns.push(ChatTurn::System("sys".into()));
        s.turns.push(Exchange {
            time: "12:00".into(),
            input: "history question".into(),
            output: "history answer".into(),
            ..Default::default()
        });
    }
    // Switch provider on a chat that already has history.
    let _ = app.update(msg(A::Choose(Provider::Anthropic)));
    assert_eq!(app.chat.sessions[i].profile.provider, Provider::Anthropic);
    assert_eq!(
        app.chat.sessions[i].handoff_from.as_deref(),
        Some("OpenAI"),
        "history chat marks a handoff on provider switch"
    );
    // In production the saved profile for the new provider loads here.
    {
        let s = &mut app.chat.sessions[i];
        s.profile.model = "claude-test".into();
        s.profile.key = Zeroizing::new("k-test".into());
    }
    // Send triggers the one-time summarize round against the new provider.
    app.chat.sessions[i].editor = text_editor::Content::with_text("follow-up after switch");
    let _ = app.update(msg(A::Send));
    assert!(
        app.chat.sessions[i].pending.is_some(),
        "summarize round starts (status: {:?}, handoff: {:?})",
        app.chat.sessions[i].status,
        app.chat.sessions[i].handoff_from
    );
    let token = app.chat.sessions[i].pending.as_ref().unwrap().0.clone();
    let _ = app.update(msg(A::Update(
        token,
        Progress::Handoff(Ok(
            "User probed scope rules; assistant answered with a plan.".into()
        )),
    )));
    let s = &app.chat.sessions[i];
    assert!(s.handoff_from.is_none(), "handoff consumed");
    assert!(
        s.pending.is_some(),
        "the real request starts after the summary"
    );
    let last = s.agent_turns.last().unwrap();
    let ChatTurn::User(text) = last else {
        panic!("expected user turn");
    };
    assert!(text.contains("Context handoff"), "summary injected: {text}");
    assert!(text.contains("User probed scope rules"));
    assert!(text.contains("follow-up after switch"), "message kept: {text}");
}

#[test]
fn thinking_streams_live_then_persists_into_the_exchange() {
    let mut s = Session::new(Provider::OpenAI.profile());
    s.tools_enabled = false;
    s.editor = text_editor::Content::with_text("Explain the plan.");
    s.update(Progress::Thinking("considering options".into()));
    assert_eq!(s.thinking_live, "considering options");
    s.update(Progress::Reply(Ok(Reply::Text("Here is the plan.".into()))));
    assert!(s.thinking_live.is_empty());
    let turn = s.turns.last().unwrap();
    assert_eq!(turn.thinking, "considering options");
    // Completed reasoning collapses by default; clicking re-opens it.
    assert!(!turn.thinking_open);
    assert!(turn.tools.is_empty());
}

#[test]
fn tool_trace_collects_arguments_then_the_return_payload() {
    let mut app = App::default();
    let call = ToolCallRequest {
        id: "trace-1".into(),
        name: "get_scope".into(),
        arguments: serde_json::json!({}),
    };
    app.chat.sessions[0].trace.push(super::TraceCall {
        call_id: call.id.clone(),
        name: call.name.clone(),
        args: "{}".into(),
        result: None,
        ok: false,
    });
    let item = app.finish_tool_result(
        0,
        &call,
        None,
        None,
        ToolResultItem {
            call_id: call.id.clone(),
            name: call.name.clone(),
            ok: true,
            content: r#"{"include":[]}"#.into(),
        },
    );
    assert!(item.ok);
    let entry = &app.chat.sessions[0].trace[0];
    assert_eq!(entry.name, "get_scope");
    assert!(entry.ok);
    assert_eq!(entry.result.as_deref(), Some(r#"{"include":[]}"#));
}

#[test]
fn chat_markdown_stream_and_history_share_inline_styles() {
    use iced::widget::markdown::Item;

    let mut s = Session::new(Provider::OpenAI.profile());
    s.tools_enabled = false;
    let source = "**Bold** and *italic* with `code`";
    s.editor = text_editor::Content::with_text(source);
    for chunk in ["**Bo", "ld** and *italic* with `co", "de`"] {
        s.update(Progress::Delta(chunk.into()));
    }
    fn check(items: &[Item]) {
        let [Item::Paragraph(text)] = items else {
            panic!("expected one paragraph");
        };
        for theme in [iced::Theme::Light, iced::Theme::Dark] {
            let style = view::chat_markdown(&theme).style;
            let spans = text.spans(style);
            assert!(
                spans.iter().any(|span| span.text == "Bold"
                    && span.font.unwrap().weight == iced::font::Weight::Bold)
            );
            assert!(spans.iter().any(|span| span.text == "italic"
                && span.font.unwrap().style == iced::font::Style::Italic));
            let code = spans.iter().find(|span| span.text == "code").unwrap();
            assert_eq!(code.font, Some(iced::Font::MONOSPACE));
            assert_eq!(code.color, Some(theme.palette().text));
            assert_eq!(
                code.highlight.unwrap().background,
                crate::widgets::surface(&theme, crate::widgets::HEAD).into()
            );
        }
    }
    check(s.partial.content.items());
    s.update(Progress::Reply(Ok(Reply::Text(source.into()))));
    assert!(s.partial.content.items().is_empty());
    assert_eq!(s.turns[0].input, source);
    assert_eq!(s.turns[0].output, source);
    check(&s.rendered[0].input);
    check(&s.rendered[0].output);
}

#[test]
fn chat_opens_directly_without_initial_notice_transition() {
    let mut app = App::default();
    assert_eq!(State::default().notice_remaining, 0);
    app.go(Tab::Chat, 0);
    let layout = TestLayout::window(&app, app.main_window);
    assert!(!layout.has_text("Welcome, white hat testers!"));
    assert!(!layout.has_text("KIBO  /  CHAT"));
    assert!(!layout.has_text("Opening local chats and skills..."));
    assert!(layout.has_text("Send"));
}

#[test]
fn chat_layout_keeps_session_management_accessible_after_resize() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.width = 1240. * app.zoom;
    let wide = TestLayout::window(&app, app.main_window);
    assert!(wide.has_text("Manage chat"));
    assert!(!wide.has_text("Delete current chat"));
    act(&mut app, A::Page(Page::History));
    let manage = TestLayout::window(&app, app.main_window);
    assert!(manage.has_text("Rename") && manage.has_text("Delete current chat"));
    assert!(manage.has_text("Back to chat"));
    app.width = 800. * app.zoom;
    let narrow = TestLayout::window(&app, app.main_window);
    assert!(narrow.has_text("Chat history") && narrow.has_text("Rename"));
    act(&mut app, A::Page(Page::Chat));
    assert!(TestLayout::window(&app, app.main_window).has_text("Send"));
}

#[test]
fn chat_layout_keeps_send_visible_with_commands_in_a_short_dock() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    act(&mut app, A::Journal(journal::Event::NewText));
    app.chat.sessions[app.chat.index].editor = text_editor::Content::with_text("/");
    let size = iced::Size::new(360., 460.);
    let mut renderer = crate::tests::renderer(crate::FACE, iced::Pixels(16.));
    let mut ui = iced_runtime::UserInterface::build(
        app.chat_view(true),
        size,
        Default::default(),
        &mut renderer,
    );
    let mut layout = TestLayout::default();
    ui.operate(&renderer, &mut layout);
    assert!(layout.has_text("/help"));
    let send = layout.point("Send", 0);
    assert!(send.y > layout.point("Refresh", 0).y && send.y < size.height - 10.);
    assert!((send.y - layout.point("Attach", 0).y).abs() < 2.);
}

#[test]
fn chat_layout_markdown_uses_dark_theme_text_color() {
    use iced::advanced::graphics::text::Text;

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.settings.store.current.dark = true;
    let session = &mut app.chat.sessions[0];
    session.turns.push(Exchange {
        input: "Hello".into(),
        output: "**Welcome back**".into(),
        time: "12:00".into(),
        ..Default::default()
        });
    session.sync_rendered();

    let mut renderer = crate::tests::renderer(crate::FACE, iced::Pixels(16.));
    let mut ui = iced_runtime::UserInterface::build(
        app.chat_view(true),
        iced::Size::new(360., 600.),
        Default::default(),
        &mut renderer,
    );
    let theme = app.settings.store.current.theme();
    ui.draw(
        &mut renderer,
        &theme,
        &Default::default(),
        iced::mouse::Cursor::Unavailable,
    );
    let iced::Renderer::Secondary(renderer) = &mut renderer else {
        unreachable!()
    };
    let color = renderer
        .layers()
        .iter()
        .flat_map(|layer| &layer.text)
        .flat_map(|group| group.as_slice())
        .find_map(|text| {
            let Text::Paragraph {
                paragraph, color, ..
            } = text
            else {
                return None;
            };
            paragraph
                .upgrade()?
                .buffer()
                .layout_runs()
                .any(|run| run.text == "Welcome back")
                .then_some(*color)
        });
    assert_eq!(color, Some(theme.palette().text));
}

#[test]
fn chat_tab_and_dock_share_session_and_never_auto_connect() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Page(Page::Provider));
    for p in [Provider::Claude, Provider::Codex] {
        act(&mut app, A::Choose(p));
        let layout = TestLayout::window(&app, app.main_window);
        assert!(layout.has_text("Allow for this chat"));
        assert_eq!(layout.has_text("Device code"), p == Provider::Codex);
        assert_eq!(layout.has_text("Browser login"), p == Provider::Codex);
        let s = &mut app.chat.sessions[0];
        s.editor = text_editor::Content::with_text("hello");
        assert!(s.login.is_none() && s.pending.is_none());
        assert!(s.job(&app.project).is_err());
    }
    act(&mut app, A::Page(Page::Chat));
    app.chat.dock = true;
    assert!(app.chat.dock);
    let layout = TestLayout::window(&app, app.main_window);
    assert!(!layout.has_text("Dock") && !layout.has_text("Expand") && layout.has_text("Send"));
    act(&mut app, A::New);
    assert!(app.chat.sessions[1].editor.text().trim().is_empty());
    act(&mut app, A::Open(0));
    assert_eq!(app.chat.sessions[0].editor.text().trim(), "hello");
    act(&mut app, A::Delete);
    assert_eq!(app.chat.sessions.len(), 1);
}

#[test]
fn chat_send_shows_draft_and_animates_only_until_visible_text() {
    use iced::window::{Event, RedrawRequest};

    fn animating(app: &App, dock: bool) -> bool {
        let mut renderer = crate::tests::renderer(crate::FACE, iced::Pixels(16.));
        let mut ui = iced_runtime::UserInterface::build(
            app.chat_view(dock),
            iced::Size::new(if dock { 360. } else { 1024. }, 720.),
            Default::default(),
            &mut renderer,
        );
        let now = iced::time::Instant::now();
        let cursor = iced::mouse::Cursor::Unavailable;
        let (state, _) = ui.update(
            &[iced::Event::Window(Event::RedrawRequested(now))],
            cursor,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
        ui.draw(
            &mut renderer,
            &app.settings.store.current.theme(),
            &Default::default(),
            cursor,
        );
        matches!(state, iced_runtime::user_interface::State::Updated {
            redraw_request: RedrawRequest::At(at), ..
        } if at > now)
    }

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Journal(journal::Event::NewText));
    act(&mut app, A::Choose(Provider::DeepSeek));
    act(&mut app, A::Set(Field::Key, Zeroizing::new("mock".into())));
    pick_model(&mut app, "model");
    let i = app.chat.index;
    app.chat.sessions[i].editor = text_editor::Content::with_text("  ");
    act(&mut app, A::Send);
    assert_eq!(app.chat.sessions[i].editor.text(), "  ");
    assert!(app.chat.sessions[i].outgoing.is_none());
    assert!(!animating(&app, false));
    act(&mut app, A::Edit(text_editor::Action::SelectAll));
    let draft = "  My message\nsecond line  ";
    app.chat.sessions[i].editor = text_editor::Content::with_text(draft);
    let send_y = TestLayout::window(&app, app.main_window).point("Send", 0).y;
    // Never schedule the provider task. Drive the UI with synthetic progress.
    let _unscheduled = app.update(msg(A::Send));
    let s = &app.chat.sessions[i];
    let token = s.pending.as_ref().unwrap().0.clone();
    assert!(s.editor.text().is_empty() && s.turns.is_empty());
    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("My message") && layout.has_text("Assistant"));
    assert!(!layout.has_text("Waiting for reply"));
    assert_eq!(layout.point("Stop", 0).y, send_y);
    assert!(animating(&app, false) && animating(&app, true));
    act(&mut app, A::New);
    act(&mut app, A::Page(Page::Chat));
    assert!(!animating(&app, false));
    act(&mut app, A::Open(i));
    act(
        &mut app,
        A::Update(token.clone(), Progress::Delta(" ".into())),
    );
    assert!(animating(&app, true));
    act(
        &mut app,
        A::Update(token.clone(), Progress::Delta("Hi".into())),
    );
    assert!(!animating(&app, false) && !animating(&app, true));
    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("My message") && layout.has_text("Hi"));
    act(
        &mut app,
        A::Update(token, Progress::Reply(Ok(Reply::Text("Hi!".into())))),
    );
    let s = &app.chat.sessions[i];
    assert_eq!(s.turns.len(), 1);
    assert_eq!(s.turns[0].input, draft.trim());
    assert!(s.outgoing.is_none() && s.editor.text().is_empty());
    assert!(!animating(&app, true));

    app.chat.sessions[i].editor = text_editor::Content::with_text(draft);
    let _retry = app.update(msg(A::Send));
    let token = app.chat.sessions[i].pending.as_ref().unwrap().0.clone();
    act(
        &mut app,
        A::Update(token, Progress::Reply(Err("Try again"))),
    );
    assert_eq!(app.chat.sessions[i].editor.text(), draft);
    assert!(app.chat.sessions[i].outgoing.is_none());
    assert!(!animating(&app, false));
}

#[test]
fn cancel_ignores_late_reply_and_config_does_not_leak() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    act(&mut app, A::Choose(Provider::DeepSeek));
    act(
        &mut app,
        A::Set(Field::Key, Zeroizing::new("mock-secret".into())),
    );
    pick_model(&mut app, "model");
    let s = &mut app.chat.sessions[0];
    s.editor = text_editor::Content::with_text("hello");
    assert!(!s.report().contains("mock-secret"));
    let unscheduled = app.update(msg(A::Send));
    let token = app.chat.sessions[0].pending.as_ref().unwrap().0.clone();
    assert!(app.chat.sessions[0].editor.text().is_empty());
    act(&mut app, A::Stop);
    assert_eq!(app.chat.sessions[0].editor.text(), "hello");
    assert!(app.chat.sessions[0].outgoing.is_none());
    act(
        &mut app,
        A::Update(token, Progress::Reply(Ok(Reply::Text("late".into())))),
    );
    drop(unscheduled);
    assert!(app.chat.sessions[0].turns.is_empty());
    act(&mut app, A::Choose(Provider::Glm));
    assert!(app.chat.sessions[0].profile.key.is_empty());
    assert_eq!(
        app.chat.sessions[0].profile.url,
        "https://api.z.ai/api/coding/paas/v4/chat/completions"
    );
}

#[test]
fn local_stream_reaches_chat_and_preserves_history() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/chat", listener.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(std::time::Duration::from_secs(4)))
            .unwrap();
        let mut body = vec![];
        loop {
            let mut b = [0; 1024];
            let count = conn.read(&mut b).unwrap();
            assert!(count > 0);
            body.extend_from_slice(&b[..count]);
            let raw = String::from_utf8_lossy(&body);
            if let Some((_, data)) = raw.split_once("\r\n\r\n")
                && let Ok(doc) = serde_json::from_str::<serde_json::Value>(data)
            {
                assert!(
                    doc["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("summary")
                );
                assert_eq!(doc["stream"], true);
                break;
            }
        }
        conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: Text/Event-Stream; charset=utf-8\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n").unwrap();
    });
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    act(&mut app, A::Choose(Provider::Custom));
    act(&mut app, A::ToggleTools(false));
    act(&mut app, A::Set(Field::Url, Zeroizing::new(url)));
    pick_model(&mut app, "local");
    app.chat.sessions[0].editor = text_editor::Content::with_text("summary");
    finish(&mut app, msg(A::Send));
    thread.join().unwrap();
    let s = &mut app.chat.sessions[0];
    assert_eq!(s.turns.len(), 1, "{}", s.status);
    assert_eq!(s.turns[0].output, "ok");
    s.editor = text_editor::Content::with_text("next");
    let Job::Api(request) = s.job(&app.project).unwrap() else {
        panic!()
    };
    let doc: serde_json::Value = serde_json::from_str(request.body()).unwrap();
    assert_eq!(doc["messages"][1]["role"], "assistant");
    assert_eq!(doc["messages"][2]["content"], "next");
}

#[test]
fn skill_tools_create_get_list_unescape_and_approval_gating() {
    let tmp = tempfile::tempdir().unwrap();
    let home = super::home::Home::new(tmp.path().join(".kibo"), None);

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(super::journal::Event::TestHome(home.clone()))),
    );

    let dispatch_raw = |app: &mut App, id: &str, name: &str, args: serde_json::Value| {
        let call = ToolCallRequest {
            id: id.into(),
            name: name.into(),
            arguments: args,
        };
        let agent_bridge::ToolDispatch::Ready { item, ui_task } = app.dispatch_agent_tool(0, &call)
        else {
            panic!("expected sync ready result for {name}");
        };
        (item, ui_task)
    };

    // 1. Path traversal in skill name or reference file_name is rejected.
    let (bad_name, _) = dispatch_raw(
        &mut app,
        "bad-1",
        "create_skill",
        serde_json::json!({
            "name": "../escape",
            "content_skill_md": "# Bad"
        }),
    );
    assert!(!bad_name.ok);

    let (bad_ref, _) = dispatch_raw(
        &mut app,
        "bad-2",
        "create_skill",
        serde_json::json!({
            "name": "safe-skill",
            "content_skill_md": "# Safe",
            "reference": [{ "file_name": "../secret.md", "content": "nope" }]
        }),
    );
    assert!(!bad_ref.ok);

    // 2. Literal escaped \n is converted to real newlines in SKILL.md and references/.
    let (created, _) = dispatch_raw(
        &mut app,
        "create-1",
        "create_skill",
        serde_json::json!({
            "name": "idor-check",
            "content_skill_md": "# IDOR Check\\n1. Fetch ID\\n2. Test user B",
            "reference": [
                { "file_name": "notes.md", "content": "Endpoint:\\n/api/orders/{id}" }
            ]
        }),
    );
    assert!(created.ok, "create_skill failed: {}", created.content);
    let created_json: serde_json::Value = serde_json::from_str(&created.content).unwrap();
    assert_eq!(created_json["name"], "idor-check");
    assert_eq!(
        created_json["attention"],
        kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION
    );

    // 3. get_skill returns decoded SKILL.md and sorted references.
    let (got, _) = dispatch_raw(
        &mut app,
        "get-1",
        "get_skill",
        serde_json::json!({ "name": "idor-check" }),
    );
    assert!(got.ok, "get_skill failed: {}", got.content);
    let got_json: serde_json::Value = serde_json::from_str(&got.content).unwrap();
    assert_eq!(got_json["name"], "idor-check");
    assert_eq!(
        got_json["content_skill_md"],
        "# IDOR Check\n1. Fetch ID\n2. Test user B"
    );
    assert_eq!(
        got_json["reference"],
        serde_json::json!([
            { "file_name": "notes.md", "content": "Endpoint:\n/api/orders/{id}" }
        ])
    );

    // 4. Skill without references returns empty array [].
    let (created2, _) = dispatch_raw(
        &mut app,
        "create-2",
        "create_skill",
        serde_json::json!({
            "name": "xss-check",
            "content_skill_md": "# XSS Check\nTest reflected params."
        }),
    );
    assert!(created2.ok, "create_skill 2 failed: {}", created2.content);
    let (got2, _) = dispatch_raw(
        &mut app,
        "get-2",
        "get_skill",
        serde_json::json!({ "name": "xss-check" }),
    );
    assert!(got2.ok);
    let got2_json: serde_json::Value = serde_json::from_str(&got2.content).unwrap();
    assert_eq!(got2_json["reference"], serde_json::json!([]));

    // 5. list_skills lists both skills.
    let (listed, _) = dispatch_raw(&mut app, "list-1", "list_skills", serde_json::json!({}));
    assert!(listed.ok, "list_skills failed: {}", listed.content);
    let listed_json: serde_json::Value = serde_json::from_str(&listed.content).unwrap();
    assert_eq!(
        listed_json["attention"],
        kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION
    );
    assert_eq!(
        listed_json["skills"],
        serde_json::json!([
            { "name": "idor-check" },
            { "name": "xss-check" }
        ])
    );

    // 6. Approval gating: AutoTest (YOLO) auto-allows; Manual requires approval.
    let create_call = ToolCallRequest {
        id: "gate-1".into(),
        name: "create_skill".into(),
        arguments: serde_json::json!({
            "name": "gated-skill",
            "content_skill_md": "# Gated"
        }),
    };
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::AutoTest;
    assert_eq!(
        app.evaluate_call_safety(
            0,
            &create_call,
            kibo::agents::tools::RiskTier::MutateWorkspace,
            false
        ),
        kibo::agents::runtime::SafetyDecision::AutoAllow
    );
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::Manual;
    assert!(matches!(
        app.evaluate_call_safety(
            0,
            &create_call,
            kibo::agents::tools::RiskTier::MutateWorkspace,
            false
        ),
        kibo::agents::runtime::SafetyDecision::RequireApproval(_)
    ));
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::InScopeAuto;
    assert_eq!(
        app.evaluate_call_safety(
            0,
            &create_call,
            kibo::agents::tools::RiskTier::MutateWorkspace,
            false
        ),
        kibo::agents::runtime::SafetyDecision::AutoAllow
    );
    let term_call = ToolCallRequest {
        id: "gate-term".into(),
        name: "run_terminal".into(),
        arguments: serde_json::json!({"command": "echo ok"}),
    };
    let other_term_call = ToolCallRequest {
        id: "gate-term-2".into(),
        name: "run_terminal".into(),
        arguments: serde_json::json!({"command": "whoami"}),
    };
    // InScopeAuto must still check terminal_approvals.json instead of blanket auto-allowing.
    assert!(matches!(
        app.evaluate_call_safety(
            0,
            &term_call,
            kibo::agents::tools::RiskTier::DestructiveOrDisk,
            false
        ),
        kibo::agents::runtime::SafetyDecision::RequireApproval(_)
    ));
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::Manual;
    // Blanket "run_terminal" in approved_tools never bypasses per-command string checks.
    app.chat.sessions[0]
        .approved_tools
        .insert("run_terminal".into());
    assert!(matches!(
        app.evaluate_call_safety(
            0,
            &term_call,
            kibo::agents::tools::RiskTier::DestructiveOrDisk,
            false
        ),
        kibo::agents::runtime::SafetyDecision::RequireApproval(_)
    ));
    app.chat.sessions[0].approved_tools.clear();
    // Approving "echo ok" allows only "echo ok", while "whoami" still requires approval.
    app.chat.allow_terminal_command("echo ok");
    assert_eq!(
        app.evaluate_call_safety(
            0,
            &term_call,
            kibo::agents::tools::RiskTier::DestructiveOrDisk,
            false
        ),
        kibo::agents::runtime::SafetyDecision::AutoAllow
    );
    assert!(matches!(
        app.evaluate_call_safety(
            0,
            &other_term_call,
            kibo::agents::tools::RiskTier::DestructiveOrDisk,
            false
        ),
        kibo::agents::runtime::SafetyDecision::RequireApproval(_)
    ));
    // YOLO (AutoTest) allows any terminal command.
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::AutoTest;
    assert_eq!(
        app.evaluate_call_safety(
            0,
            &other_term_call,
            kibo::agents::tools::RiskTier::DestructiveOrDisk,
            false
        ),
        kibo::agents::runtime::SafetyDecision::AutoAllow
    );
    app.chat.sessions[0].autonomy_policy = kibo::agents::runtime::AutonomyPolicy::Manual;
    app.chat.terminal_approvals = Default::default();

    // 7. UI Skill editor loads both SKILL.md and references from disk and saves edits.
    finish(
        &mut app,
        msg(A::MemoryConsole(super::memory_console::Action::SelectSkill(
            super::memory_console::SkillChoice::Existing("idor-check".into()),
        ))),
    );
    assert_eq!(app.chat.memory_console.skill_name, "idor-check");
    assert_eq!(app.chat.memory_console.skill_refs.len(), 1);
    assert_eq!(app.chat.memory_console.skill_refs[0].file_name, "notes.md");
}

#[test]
fn agentic_pentest_guardrails_catch_repetition_and_compact_tool_turns() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let s = &mut app.chat.sessions[0];
    s.profile.context = "3500".into();

    // Repetition guard catches degenerate looping output on Reply::Text
    let id = Arc::new(());
    let (_, handle) = Task::<M>::none().abortable();
    s.pending = Some((id.clone(), handle));
    s.editor = text_editor::Content::with_text("Summarize scan");
    let looped = "Repeating finding line without making any progress at all.\n".repeat(16);
    finish(
        &mut app,
        msg(A::Update(id, Progress::Reply(Ok(Reply::Text(looped))))),
    );
    assert!(
        app.chat.sessions[0].turns[0]
            .output
            .contains("repetition loop")
    );

    // Tool-aware /compact works inside tool-enabled session without splitting Assistant/Tool pairs
    let s = &mut app.chat.sessions[0];
    s.agent_turns = vec![
        ChatTurn::System("SYS".into()),
        ChatTurn::User("Step 1".into()),
        ChatTurn::Assistant {
            text: String::new(),
            tool_calls: vec![ToolCallRequest {
                id: "t1".into(),
                name: "get_http_request".into(),
                arguments: json!({"id": 1}),
            }],
        },
        ChatTurn::Tool {
            call_id: "t1".into(),
            name: "get_http_request".into(),
            content: "X".repeat(3100),
        },
        ChatTurn::User("Step 2".into()),
        ChatTurn::Assistant {
            text: "Done".into(),
            tool_calls: vec![],
        },
    ];
    finish(
        &mut app,
        msg(A::Command(super::commands::Command::Run("/compact".into()))),
    );
    assert!(app.chat.sessions[0].status.contains("compacted safely"));
    assert!(app.chat.sessions[0].agent_turns.len() < 6);
}

#[test]
fn failed_agent_reply_cleans_up_dangling_user_turn_and_toggle_tools_clears_keep() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.chat.sessions[0].tools_enabled = false;
    app.chat.sessions[0].record.keep = true;
    act(&mut app, A::ToggleTools(true));
    assert!(app.chat.sessions[0].tools_enabled);
    assert!(!app.chat.sessions[0].record.keep);

    // Simulate failed reply after a pushed User turn -> dangling User turn must be popped.
    let s = &mut app.chat.sessions[0];
    s.agent_turns.push(ChatTurn::System("sys".into()));
    s.agent_turns.push(ChatTurn::User("retry me".into()));
    s.update(Progress::Reply(Err("Provider declined the request.")));
    assert_eq!(s.agent_turns.len(), 1);
    assert!(matches!(s.agent_turns[0], ChatTurn::System(_)));
}

fn call_sync_tool(
    app: &mut App,
    name: &str,
    arguments: serde_json::Value,
) -> (serde_json::Value, Option<Task<M>>) {
    let call = ToolCallRequest {
        id: format!("test-{name}"),
        name: name.into(),
        arguments,
    };
    let agent_bridge::ToolDispatch::Ready { item, ui_task } = app.dispatch_agent_tool(0, &call)
    else {
        panic!("expected sync ready result for {name}");
    };
    assert!(item.ok, "{name} failed: {}", item.content);
    let parsed: serde_json::Value = serde_json::from_str(&item.content).unwrap();
    (parsed, ui_task)
}


#[test]
fn orchestrator_status_lifecycle_activity_card_and_per_provider_page() {
    use kibo::agents::orchestrator::{
        ExecutionStatus, ModelRole, ReasoningEffort, TaskRunRecord, TaskRunState,
    };

    let dir = tempfile::tempdir().unwrap();
    let demo_path = dir.path().join("demo.kiborust");
    let home = super::home::Home::new(dir.path().to_path_buf(), Some(&demo_path));
    home.prepare().unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.chat.storage.home = Some(home.clone());
    app.go(Tab::Chat, 0);

    // 1. /goal in Agent Chat stays Ready (NOT falsely Running) while awaiting Send.
    app.chat.sessions[0].editor = text_editor::Content::with_text("/goal Write product documentation");
    finish(
        &mut app,
        msg(A::Command(commands::Command::Run(
            "/goal Write product documentation".into(),
        ))),
    );
    let s = &app.chat.sessions[0];
    assert_eq!(s.execution_status(), ExecutionStatus::Ready);
    assert!(s.record.plan.active().is_some());

    // 2. Chat shows compact minimalist Goal dropdown above composer using Iced vector icons.
    let collapsed = TestLayout::window(&app, app.main_window);
    assert!(!collapsed.has_text("Agent Activity"));
    assert!(collapsed.has_text("Write product documentation"));
    assert!(!collapsed.has_text("Goal ▸"));

    act(&mut app, A::ToggleGoalDropdown);
    let expanded = TestLayout::window(&app, app.main_window);
    assert!(expanded.has_text("Write product documentation"));
    assert!(!expanded.has_text("Goal ▾"));
    assert!(!expanded.has_text("Orchestrator"));
    act(&mut app, A::ToggleGoalDropdown);

    // Full Agent Activity card remains available on the Goals page.
    act(&mut app, A::Page(Page::Goals));
    let goals_layout = TestLayout::window_sized(
        &app,
        app.main_window,
        iced::Size::new(1280., 1200.),
    );
    assert!(goals_layout.has_text("Agent Activity"));
    assert!(goals_layout.has_text("Ready — press Send"));
    act(&mut app, A::Page(Page::Chat));

    // 3. Pending tool approval -> AwaitingApproval; Review step -> Verifying; Section -> Running.
    app.chat.sessions[0].pending_tools = Some(PendingToolBatch {
        calls: Vec::new(),
        in_flight: Vec::new(),
        completed: Vec::new(),
        call_order: Vec::new(),
        warn_suffixes: HashMap::new(),
        batch_approved: false,
        approval_scope_hash: None,
        approval_policy: None,
    });
    assert_eq!(
        app.chat.sessions[0].execution_status(),
        ExecutionStatus::AwaitingApproval
    );
    app.chat.sessions[0].pending_tools = None;

    app.chat.sessions[0].writing = Some(writing::Step::Section(0));
    assert_eq!(
        app.chat.sessions[0].execution_status(),
        ExecutionStatus::Running
    );
    app.chat.sessions[0].writing = Some(writing::Step::Review(0));
    assert_eq!(
        app.chat.sessions[0].execution_status(),
        ExecutionStatus::Verifying
    );
    app.chat.sessions[0].writing = None;

    // 4. Pause & Resume update execution status accurately.
    finish(&mut app, msg(A::Command(commands::Command::Run("/goal pause".into()))));
    assert_eq!(
        app.chat.sessions[0].execution_status(),
        ExecutionStatus::Paused
    );
    finish(&mut app, msg(A::Command(commands::Command::Run("/goal resume".into()))));
    assert_eq!(
        app.chat.sessions[0].execution_status(),
        ExecutionStatus::Ready
    );

    // 5. TaskRunRecord preserves stage attempt history (Draft -> Review -> Revision),
    //    attributes step deltas, and separates Goal vs Session tokens with NO fallback.
    app.chat.sessions[0].record.reported_input = 15_000;
    app.chat.sessions[0].record.cost_usd = Some(0.50);
    app.chat.sessions[0].mark_goal_started();
    let cfg_zero = app.chat.orchestrator.for_provider_endpoint(Provider::OpenAI, "");
    let snap_zero = app.chat.sessions[0].activity_snapshot(&cfg_zero).unwrap();
    assert_eq!(snap_zero.goal_reported_tokens, 0, "must never inherit prior session tokens");
    assert_eq!(snap_zero.session_reported_tokens, 15_000);
    assert_eq!(snap_zero.goal_cost_usd, Some(0.0));

    let start = app.chat.sessions[0].usage_totals();
    app.chat.sessions[0].orchestration.record_run(
        start,
        TaskRunRecord {
            role: ModelRole::Easy,
            stage: kibo::agents::orchestrator::TaskStage::Draft,
            task_index: Some(0),
            attempt: 1,
            label: "Formatting headings".into(),
            model: "draft-model-a".into(),
            requested_reasoning: ReasoningEffort::Low,
            effective_reasoning: Some(ReasoningEffort::Low),
            reasoning_support: kibo::agents::orchestrator::ReasoningSupport::Supported,
            state: TaskRunState::Running,
            reported_tokens: 0,
            estimated_tokens: 0,
            cost_usd: None,
        },
    );
    app.chat.sessions[0].record.reported_input = 15_100;
    app.chat.sessions[0].record.cost_usd = Some(0.52);
    let now = app.chat.sessions[0].usage_totals();
    app.chat.sessions[0]
        .orchestration
        .finalize_latest_step(now, TaskRunState::Completed);
    app.chat.sessions[0].orchestration.record_run(
        now,
        TaskRunRecord {
            role: ModelRole::Medium,
            stage: kibo::agents::orchestrator::TaskStage::Review,
            task_index: Some(0),
            attempt: 1,
            label: "Formatting headings".into(),
            model: "review-model-b".into(),
            requested_reasoning: ReasoningEffort::Max,
            effective_reasoning: None,
            reasoning_support: kibo::agents::orchestrator::ReasoningSupport::Supported,
            state: TaskRunState::Verifying,
            reported_tokens: 0,
            estimated_tokens: 0,
            cost_usd: None,
        },
    );
    finish(
        &mut app,
        msg(A::Command(commands::Command::Run("/goal add Formatting headings".into()))),
    );
    let cfg = app.chat.orchestrator.for_provider_endpoint(Provider::OpenAI, "");
    let snap = app.chat.sessions[0].activity_snapshot(&cfg).unwrap();
    assert_eq!(snap.tasks[0].model.as_deref(), Some("review-model-b"));
    assert_eq!(snap.tasks[0].reasoning, Some("Provider default"));
    assert!(app.chat.sessions[0].orchestration.task_runs[1].manual_reasoning_omitted());
    assert_eq!(snap.tasks[0].stage, Some(kibo::agents::orchestrator::TaskStage::Review));
    assert_eq!(snap.tasks[0].attempts, 2);
    assert_eq!(app.chat.sessions[0].orchestration.task_runs[0].reported_tokens, 100);
    assert_eq!(snap.goal_reported_tokens, 100);
    assert_eq!(snap.session_reported_tokens, 15_100);

    // 5b. P1.1: Locked initial complexity survives inflated revision prompt (400B -> 3000B) when max_escalations=0.
    let mut lock_cfg = kibo::agents::orchestrator::ProviderOrchestratorConfig::default();
    lock_cfg.max_escalations = 0;
    lock_cfg.easy.model = Some("easy-locked".into());
    let draft_res = app
        .chat
        .sessions[0]
        .resolve_step_assignment(&lock_cfg, Some(0), false, false, 400, 0);
    assert_eq!(draft_res.complexity, kibo::agents::orchestrator::TaskComplexity::Easy);
    assert_eq!(draft_res.model, "easy-locked");
    let revision_res = app
        .chat
        .sessions[0]
        .resolve_step_assignment(&lock_cfg, Some(0), false, false, 3_000, 2);
    assert_eq!(revision_res.complexity, kibo::agents::orchestrator::TaskComplexity::Easy);
    assert_eq!(revision_res.model, "easy-locked");
    assert_eq!(revision_res.escalated_steps, 0);

    // 5c. P2.5: Completed goal stays visible on Activity Card until explicitly dismissed.
    finish(&mut app, msg(A::Command(commands::Command::Run("/goal done 1".into()))));
    finish(
        &mut app,
        msg(A::Command(commands::Command::Run("/goal complete All done".into()))),
    );
    let done_snap = app.chat.sessions[0].activity_snapshot(&cfg).unwrap();
    assert_eq!(done_snap.status, ExecutionStatus::Completed);
    assert!(done_snap.goal_ended);
    app.chat.sessions[0].record.reported_output += 300;
    app.chat.sessions[0].record.input_tokens += 50;
    app.chat.sessions[0].record.cost_usd = Some(1.0);
    let later = app.chat.sessions[0].activity_snapshot(&cfg).unwrap();
    assert_eq!(later.goal_reported_tokens, 100);
    assert_eq!(later.goal_estimated_tokens, done_snap.goal_estimated_tokens);
    assert_eq!(later.goal_cost_usd, done_snap.goal_cost_usd);
    assert_eq!(later.session_reported_tokens, 15_400);
    assert_eq!(
        later.session_estimated_tokens,
        done_snap.session_estimated_tokens + 50
    );
    assert_eq!(later.session_cost_usd, Some(1.0));
    act(&mut app, A::ActivityDismiss(done_snap.goal_index));
    assert!(app.chat.sessions[0].activity_snapshot(&cfg).is_none());
}

#[test]
fn search_http_proxy_returns_compact_id_and_host() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"GET","url":"https://alpha.example/login"},"response":{"status":200,"content":{"text":"welcome user"}}},
            {"request":{"method":"POST","url":"https://beta.example/api/checkout","postData":{"text":"coupon=SAVE50"}},"response":{"status":200,"content":{"text":"ok"}}},
            {"request":{"method":"GET","url":"https://gamma.example/health"},"response":{"status":200,"content":{"text":"healthy"}}}
        ]}}"#,
    )
    .unwrap();

    // Case-insensitive match in request body returns exact compact {"id", "host"} objects only.
    let (res, _) = call_sync_tool(&mut app, "search_http_proxy", json!({"query": "save50"}));
    assert_eq!(res["attention"], kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION);
    let arr = res["items"].as_array().expect("expected items array");
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0], json!({"id": 2, "host": "beta.example"}));

    // Match in URL/response returns newest first.
    let (res2, _) = call_sync_tool(&mut app, "search_http_proxy", json!({"query": "EXAMPLE"}));
    assert_eq!(res2["attention"], kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION);
    assert_eq!(
        res2["items"],
        json!([
            {"id": 3, "host": "gamma.example"},
            {"id": 2, "host": "beta.example"},
            {"id": 1, "host": "alpha.example"}
        ])
    );

    // Empty query fails cleanly.
    let call = ToolCallRequest {
        id: "empty-q".into(),
        name: "search_http_proxy".into(),
        arguments: json!({"query": "   "}),
    };
    let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &call) else {
        panic!("expected sync ready result");
    };
    assert!(!item.ok);
}

#[test]
fn search_websocket_proxy_returns_compact_deduplicated_id_and_host() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"GET","url":"wss://ws1.example/chat"},"response":{"status":101}},
            {"request":{"method":"GET","url":"https://http.example/plain"},"response":{"status":200,"content":{"text":"token=123"}}},
            {"request":{"method":"GET","url":"wss://ws2.example/live"},"response":{"status":101}}
        ]}}"#,
    )
    .unwrap();
    let ws_frame = |direction: &str, data: &str| kibo::core::WebSocketFrame {
        encoding: Default::default(),
        payload_bytes: None,
        edited: None,
        listener_port: None,
        connection_id: None,
        direction: direction.into(),
        opcode: 1,
        time: None,
        data: data.into(),
    };
    app.project.entries[0]
        .frames
        .push(ws_frame("client", r#"{"token":"abc"}"#));
    app.project.entries[0]
        .frames
        .push(ws_frame("server", r#"{"token":"xyz"}"#));
    app.project.entries[2]
        .frames
        .push(ws_frame("server", "hello world"));

    // Only WS entries match (not plain HTTP entry #2), deduplicated per entry id.
    let (res, _) = call_sync_tool(&mut app, "search_websocket_proxy", json!({"query": "TOKEN"}));
    assert_eq!(res["attention"], kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION);
    assert_eq!(res["items"], json!([{"id": 1, "host": "ws1.example"}]));

    // Multibyte UTF-8 case-insensitive match and Base64-decoded UTF-8 frame payload.
    app.project.entries[2].frames.push(kibo::core::WebSocketFrame {
        encoding: kibo::core::bytes::PayloadEncoding::Base64,
        payload_bytes: None,
        edited: None,
        listener_port: None,
        connection_id: None,
        direction: "server".into(),
        opcode: 2,
        time: None,
        data: base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "café-utf8-✓".as_bytes(),
        ),
    });
    let (utf8_res, _) = call_sync_tool(&mut app, "search_websocket_proxy", json!({"query": "CAFÉ"}));
    assert_eq!(utf8_res["attention"], kibo::agents::injection_shield::TOOL_OUTPUT_ATTENTION);
    assert_eq!(utf8_res["items"], json!([{"id": 3, "host": "ws2.example"}]));
    assert!(utf8_res["items"][0]["host"].is_string());

    // Empty query fails cleanly.
    let call = ToolCallRequest {
        id: "ws-empty".into(),
        name: "search_websocket_proxy".into(),
        arguments: json!({"query": " "}),
    };
    let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &call) else {
        panic!("expected sync ready result");
    };
    assert!(!item.ok);
}

#[test]
fn get_http_full_returns_full_request_and_response() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"POST","url":"https://api.example/login","headers":[{"name":"X-Test","value":"abc"}],"postData":{"text":"user=alice"}},"response":{"status":200,"headers":[{"name":"Content-Type","value":"application/json"}],"content":{"text":"{\"ok\":true}"}}}
        ]}}"#,
    )
    .unwrap();

    let (res, _) = call_sync_tool(&mut app, "get_http_full", json!({"id": 1}));
    assert_eq!(res["id"], 1);
    assert_eq!(res["host"], "api.example");
    assert_eq!(res["url"], "https://api.example/login");
    assert!(res["request"]["body"].as_str().unwrap().contains("user=alice"));
    assert!(res["request"]["headers"].as_str().unwrap().contains("X-Test: abc"));
    assert!(res["response"]["body"].as_str().unwrap().contains(r#"{"ok":true}"#));

    // Out-of-range id fails cleanly.
    let call = ToolCallRequest {
        id: "oor".into(),
        name: "get_http_full".into(),
        arguments: json!({"id": 99}),
    };
    let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &call) else {
        panic!("expected sync ready result");
    };
    assert!(!item.ok);
}

#[test]
fn get_websocket_full_decodes_utf8_paginates_and_filters() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"GET","url":"wss://live.example/ws","headers":[{"name":"Upgrade","value":"websocket"}]},"response":{"status":101}},
            {"request":{"method":"GET","url":"https://plain.example/"},"response":{"status":200}}
        ]}}"#,
    )
    .unwrap();
    let frame = |encoding, opcode, direction: &str, data: String| kibo::core::WebSocketFrame {
        encoding,
        payload_bytes: None,
        edited: None,
        listener_port: None,
        connection_id: None,
        direction: direction.into(),
        opcode,
        time: None,
        data,
    };
    app.project.entries[0].frames.push(frame(
        kibo::core::bytes::PayloadEncoding::Utf8,
        1,
        "client",
        r#"{"event":"join"}"#.into(),
    ));
    app.project.entries[0].frames.push(frame(
        kibo::core::bytes::PayloadEncoding::Base64,
        2,
        "server",
        base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "café-msg-✓".as_bytes(),
        ),
    ));
    app.project.entries[0].frames.push(frame(
        kibo::core::bytes::PayloadEncoding::Utf8,
        1,
        "server",
        "bye".into(),
    ));

    // offset=0 includes handshake + pagination metadata.
    let (p1, _) = call_sync_tool(&mut app, "get_websocket_full", json!({"id": 1, "offset": 0, "limit": 2}));
    assert_eq!(p1["host"], "live.example");
    assert_eq!(p1["total_frames"], 3);
    assert_eq!(p1["has_more"], true);
    assert!(p1.get("handshake_request").is_some());
    assert_eq!(p1["frames"].as_array().unwrap().len(), 2);
    assert_eq!(p1["frames"][1]["data"], "café-msg-✓");
    assert_eq!(p1["frames"][1]["opcode"], "binary");
    assert_eq!(p1["frames"][1]["encoding"], "base64");

    // offset>0 omits handshake for compact paging.
    let (p2, _) = call_sync_tool(&mut app, "get_websocket_full", json!({"id": 1, "offset": 2, "limit": 2}));
    assert_eq!(p2["has_more"], false);
    assert!(p2.get("handshake_request").is_none());
    assert_eq!(p2["frames"][0]["data"], "bye");

    // Direction + UTF-8 query filters.
    let (filtered, _) = call_sync_tool(
        &mut app,
        "get_websocket_full",
        json!({"id": 1, "direction": "server", "query": "CAFÉ"}),
    );
    assert_eq!(filtered["matched_frames"], 1);
    assert_eq!(filtered["frames"][0]["data"], "café-msg-✓");

    // Non-WebSocket entry returns a clean error.
    let non_ws = ToolCallRequest {
        id: "non-ws".into(),
        name: "get_websocket_full".into(),
        arguments: json!({"id": 2}),
    };
    let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &non_ws) else {
        panic!("expected sync ready result");
    };
    assert!(!item.ok);
}

#[test]
fn set_http_and_websocket_to_repeater_dock_agent_chat_on_left() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"GET","url":"https://http.example/profile"},"response":{"status":200,"content":{"text":"ok"}}},
            {"request":{"method":"GET","url":"wss://ws.example/live","headers":[{"name":"Upgrade","value":"websocket"}]},"response":{"status":101}}
        ]}}"#,
    )
    .unwrap();
    app.project.entries[1].frames.push(kibo::core::WebSocketFrame {
        encoding: Default::default(),
        payload_bytes: None,
        edited: None,
        listener_port: None,
        connection_id: None,
        direction: "client".into(),
        opcode: 1,
        time: None,
        data: r#"{"ping":true}"#.into(),
    });

    // 1. set_http_to_repeater opens Repeater and docks Agent Chat on the left.
    let (http_res, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 1}));
    assert_eq!(app.tab, Tab::Repeater);
    assert!(app.chat.dock);
    assert_eq!(http_res["chat_docked_left"], true);
    assert_eq!(http_res["from_history_id"], 1);
    assert!(app.project.drafts[app.draft].contains("/profile"));

    // Verify docked chat renders consistently inside the right column across tabs
    // (Repeater's own "Send" button sits at index 0 on the left; docked chat's "Send" is index 1).
    app.width = 1400. * app.zoom;
    app.height = 900. * app.zoom;
    let layout = TestLayout::window(&app, app.main_window);
    assert!(
        layout.point("Send", 1).x > 520.0,
        "docked chat Send button should sit on the right, got x={}",
        layout.point("Send", 1).x
    );
    assert!(!layout.has_text("Expand") && layout.has_text("Send"));

    // Verify Intruder and Dashboard also keep docked chat on the right.
    app.go(Tab::Intruder, 0);
    let intr_layout = TestLayout::window(&app, app.main_window);
    assert!(
        intr_layout.point("Send", 0).x > 520.0,
        "docked chat on Intruder should stay on the right, got x={}",
        intr_layout.point("Send", 0).x
    );
    app.go(Tab::Dashboard, 0);
    let dash_layout = TestLayout::window(&app, app.main_window);
    assert!(
        dash_layout.point("Send", 0).x > 520.0,
        "docked chat on Dashboard should stay on the right, got x={}",
        dash_layout.point("Send", 0).x
    );
    app.go(Tab::Repeater, 0);

    // 2. set_websocket_to_repeater opens WS Repeater tab and keeps chat docked on the left.
    let (ws_res, _) = call_sync_tool(&mut app, "set_websocket_to_repeater", json!({"id": 2}));
    assert_eq!(app.tab, Tab::Repeater);
    assert!(app.chat.dock);
    assert_eq!(ws_res["websocket"], true);
    assert_eq!(ws_res["host"], "ws.example");
    assert_eq!(ws_res["chat_docked_left"], true);

    // Non-WebSocket entry rejected cleanly.
    let bad = ToolCallRequest {
        id: "bad-ws".into(),
        name: "set_websocket_to_repeater".into(),
        arguments: json!({"id": 1}),
    };
    let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &bad) else {
        panic!("expected sync ready result");
    };
    assert!(!item.ok);
}

#[test]
fn edit_repeater_request_and_send_tab_number_checks() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"POST","url":"https://shop.example/api/checkout?coupon=OLD","headers":[{"name":"Host","value":"shop.example"},{"name":"Content-Type","value":"application/json"},{"name":"X-Role","value":"user"}],"postData":{"text":"{\"cart\":{\"price\":100}}"}},"response":{"status":200,"content":{"text":"ok"}}},
            {"request":{"method":"GET","url":"wss://ws.example/live","headers":[{"name":"Upgrade","value":"websocket"}]},"response":{"status":101}}
        ]}}"#,
    )
    .unwrap();
    app.project.entries[1].frames.push(kibo::core::WebSocketFrame {
        encoding: Default::default(),
        payload_bytes: None,
        edited: None,
        listener_port: None,
        connection_id: None,
        direction: "client".into(),
        opcode: 1,
        time: None,
        data: "hi".into(),
    });

    let (http_res, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 1}));
    let http_num = app.project.draft_info[app.draft].number;
    assert_eq!(http_num, 1);
    assert_eq!(http_res["id"], http_num);
    assert_eq!(http_res["number"], http_num);
    assert_eq!(http_res["index"], 0);

    // set_header
    let (h, _) = call_sync_tool(
        &mut app,
        "edit_repeater_request",
        json!({"id": http_num, "op": "set_header", "key": "X-Role", "value": "admin"}),
    );
    assert_eq!(h["changed"], true);
    assert!(app.project.drafts[app.draft].contains("X-Role: admin"));

    // CRLF rejected in header value
    let crlf_call = ToolCallRequest {
        id: "crlf".into(),
        name: "edit_repeater_request".into(),
        arguments: json!({"id": http_num, "op": "set_header", "key": "X-Bad", "value": "a\r\nInjected: 1"}),
    };
    let agent_bridge::ToolDispatch::Ready { item: crlf_item, .. } =
        app.dispatch_agent_tool(0, &crlf_call)
    else {
        panic!("expected sync ready");
    };
    assert!(!crlf_item.ok);

    // set_query
    let (q, _) = call_sync_tool(
        &mut app,
        "edit_repeater_request",
        json!({"id": http_num, "op": "set_query", "key": "coupon", "value": "FREE"}),
    );
    assert_eq!(q["changed"], true);
    assert!(app.project.drafts[app.draft].contains("coupon=FREE"));

    // set_body_field updates nested JSON dot-path and refreshes Content-Length
    let (b, _) = call_sync_tool(
        &mut app,
        "edit_repeater_request",
        json!({"id": http_num, "op": "set_body_field", "key": "cart.price", "value": "1"}),
    );
    assert_eq!(b["changed"], true);
    assert!(app.project.drafts[app.draft].contains(r#""price":1"#));
    let expected_len = app.project.drafts[app.draft]
        .split_once("\r\n\r\n")
        .or_else(|| app.project.drafts[app.draft].split_once("\n\n"))
        .unwrap()
        .1
        .len();
    assert_eq!(b["content_length"], expected_len);
    assert!(
        app.project.drafts[app.draft].contains(&format!("Content-Length: {expected_len}"))
    );

    // replace_text
    let (r, _) = call_sync_tool(
        &mut app,
        "edit_repeater_request",
        json!({"id": http_num, "op": "replace_text", "old": "/api/checkout", "value": "/api/v2/checkout"}),
    );
    assert_eq!(r["changed"], true);
    assert!(app.project.drafts[app.draft].contains("/api/v2/checkout"));

    // send_repeater_http rejects WS tab & send_repeater_websocket rejects HTTP tab.
    let (ws_res, _) = call_sync_tool(&mut app, "set_websocket_to_repeater", json!({"id": 2}));
    let ws_num = app.project.draft_info[app.draft].number;
    assert_eq!(ws_num, 2);
    assert_eq!(ws_res["id"], ws_num);
    assert_eq!(ws_res["number"], ws_num);
    assert_eq!(ws_res["index"], 1);

    let wrong_http = ToolCallRequest {
        id: "wh".into(),
        name: "send_repeater_http".into(),
        arguments: json!({"id": ws_num}),
    };
    let agent_bridge::ToolDispatch::Ready { item: wh_item, .. } =
        app.dispatch_agent_tool(0, &wrong_http)
    else {
        panic!("expected sync error");
    };
    assert!(!wh_item.ok);

    let wrong_ws = ToolCallRequest {
        id: "ww".into(),
        name: "send_repeater_websocket".into(),
        arguments: json!({"id": http_num}),
    };
    let agent_bridge::ToolDispatch::Ready { item: ww_item, .. } =
        app.dispatch_agent_tool(0, &wrong_ws)
    else {
        panic!("expected sync error");
    };
    assert!(!ww_item.ok);

    // Disconnected WS tab fails cleanly.
    let disc_ws = ToolCallRequest {
        id: "dw".into(),
        name: "send_repeater_websocket".into(),
        arguments: json!({"id": ws_num}),
    };
    let agent_bridge::ToolDispatch::Ready { item: dw_item, .. } =
        app.dispatch_agent_tool(0, &disc_ws)
    else {
        panic!("expected sync error");
    };
    assert!(!dw_item.ok);

    // Tab number 0 is always rejected (internal index is 0-based, UI tab numbers are 1-based).
    for (tool, args) in [
        ("edit_repeater_request", json!({"id": 0, "op": "set_header", "key": "X-A", "value": "1"})),
        ("send_repeater_http", json!({"id": 0})),
        ("send_repeater_websocket", json!({"id": 0})),
    ] {
        let call = ToolCallRequest {
            id: format!("zero-{tool}"),
            name: tool.into(),
            arguments: args,
        };
        let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &call)
        else {
            panic!("expected sync error for id=0 on {tool}");
        };
        assert!(!item.ok, "{tool} must reject id=0");
    }

    // Closing tab #1 leaves tab #2 at internal index 0 while its UI tab number stays 2.
    app.project.drafts.remove(0);
    app.project.draft_info.remove(0);
    app.draft = 0;
    assert_eq!(app.project.draft_info[0].number, 2);
    // id=1 no longer exists even though internal index 0 is occupied by tab #2.
    let stale = ToolCallRequest {
        id: "stale".into(),
        name: "edit_repeater_request".into(),
        arguments: json!({"id": 1, "op": "set_header", "key": "X-Stale", "value": "1"}),
    };
    let agent_bridge::ToolDispatch::Ready { item: stale_item, .. } =
        app.dispatch_agent_tool(0, &stale)
    else {
        panic!("expected sync error for stale id=1");
    };
    assert!(!stale_item.ok);
    // id=2 correctly resolves to internal index 0 (the WS tab).
    let by_num = ToolCallRequest {
        id: "by-num".into(),
        name: "send_repeater_http".into(),
        arguments: json!({"id": 2}),
    };
    let agent_bridge::ToolDispatch::Ready { item: by_num_item, .. } =
        app.dispatch_agent_tool(0, &by_num)
    else {
        panic!("expected sync error for ws tab via send_repeater_http");
    };
    assert!(!by_num_item.ok);
    assert!(by_num_item.content.contains("Tab #2 is a WebSocket tab"));
    // Newly added HTTP tab gets UI number 3 even though internal index is 1.
    let (http3_res, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 1}));
    assert_eq!(http3_res["index"], 1);
    assert_eq!(http3_res["number"], 3);
    assert_eq!(http3_res["id"], 3);
    let (ws3_res, _) = call_sync_tool(&mut app, "set_websocket_to_repeater", json!({"id": 2}));
    assert_eq!(ws3_res["index"], 2);
    assert_eq!(ws3_res["number"], 4);
    assert_eq!(ws3_res["id"], 4);
}

#[test]
fn intruder_tools_numbering_generators_grep_and_results_work() {
    use kibo::core::http_message::HttpMessage;
    use kibo::intruder::attack_file::{Cell, SavedResult};

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.project = kibo::Project::from_har(
        br#"{"log":{"entries":[
            {"request":{"method":"GET","url":"https://fuzz.example/search?a=foo&b=bar","headers":[{"name":"Host","value":"fuzz.example"}]},"response":{"status":200,"content":{"text":"ok"}}}
        ]}}"#,
    )
    .unwrap();

    // Open tab #2 from history (default workspace starts with tab #1).
    let (opened, _) = call_sync_tool(
        &mut app,
        "set_http_to_intruder",
        json!({"history_id": 1, "auto_mark": true}),
    );
    assert_eq!(opened["id"], 2);
    assert_eq!(opened["index"], 1);
    assert_eq!(opened["positions"], 2);
    assert_eq!(opened["chat_docked_left"], true);
    assert_eq!(app.tab, crate::Tab::Intruder);

    // Reject id=0 everywhere.
    for (tool, args) in [
        ("configure_intruder", json!({"id": 0})),
        ("start_intruder", json!({"id": 0})),
    ] {
        let call = ToolCallRequest {
            id: format!("iz-{tool}"),
            name: tool.into(),
            arguments: args,
        };
        let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &call)
        else {
            panic!("expected ready error for {tool} id=0");
        };
        assert!(!item.ok, "{tool} must reject id=0");
    }

    // Close tab #1 so tab #2 sits at internal index 0 while its id remains 2.
    app.tools.workspace.sheets.remove(0);
    app.tools.workspace.active = 0;
    let (listed, _) = call_sync_tool(&mut app, "list_intruder_tabs", json!({}));
    assert_eq!(listed["active_id"], 2);
    assert_eq!(listed["active_index"], 0);
    assert_eq!(listed["tabs"][0]["id"], 2);

    // Stale id=1 is rejected even though index 0 exists.
    let stale_cfg = ToolCallRequest {
        id: "stale-cfg".into(),
        name: "configure_intruder".into(),
        arguments: json!({"id": 1, "attack_type": "sniper"}),
    };
    let agent_bridge::ToolDispatch::Ready { item: stale_item, .. } =
        app.dispatch_agent_tool(0, &stale_cfg)
    else {
        panic!("expected sync error");
    };
    assert!(!stale_item.ok);

    // pitchfork rejects fewer payload_sets than positions.
    let bad_pf = ToolCallRequest {
        id: "bad-pf".into(),
        name: "configure_intruder".into(),
        arguments: json!({
            "id": 2,
            "attack_type": "pitchfork",
            "payload_sets": [{"type": "simple", "items": ["x"]}]
        }),
    };
    let agent_bridge::ToolDispatch::Ready { item: bad_pf_item, .. } =
        app.dispatch_agent_tool(0, &bad_pf)
    else {
        panic!("expected sync error");
    };
    assert!(!bad_pf_item.ok);

    // pitchfork warns on mismatched lengths.
    let (pf_ok, _) = call_sync_tool(
        &mut app,
        "configure_intruder",
        json!({
            "id": 2,
            "attack_type": "pitchfork",
            "payload_sets": [
                {"type": "simple", "items": ["u1", "u2", "u3"]},
                {"type": "simple", "items": ["c1", "c2"]}
            ],
            "options": {"baseline_request": true}
        }),
    );
    assert_eq!(pf_ok["estimated_requests"], 3); // 2 + baseline
    assert!(!pf_ok["warnings"].as_array().unwrap().is_empty());

    // cluster_bomb combining custom_iterator + brute_forcer digits + processor + grep replace.
    let (cb, _) = call_sync_tool(
        &mut app,
        "configure_intruder",
        json!({
            "id": 2,
            "attack_type": "cluster_bomb",
            "payload_sets": [
                {
                    "type": "custom_iterator",
                    "items": [["dev", "qa"], ["1", "2"]],
                    "separators": ["-", ""],
                    "processor": {
                        "encode_enabled": true,
                        "rules": [{"kind": "prefix", "a": "p_"}]
                    }
                },
                {
                    "type": "brute_forcer",
                    "charset": "0123456789",
                    "min_len": 2,
                    "max_len": 2
                }
            ],
            "options": {"baseline_request": true, "redirects": "onsite"},
            "grep": {
                "match": {"mode": "replace", "expressions": ["boom"]},
                "extract": [{"name": "msg", "start_after": "\"msg\":\"", "end_at": "\""}],
                "payload_grep": {"enabled": true}
            }
        }),
    );
    assert_eq!(cb["set_counts"], json!([4, 100]));
    assert_eq!(cb["estimated_requests"], 401);
    assert_eq!(app.tools.workspace.sheets[0].tab.options.grep_expressions, vec!["boom"]);
    assert_eq!(app.tools.workspace.sheets[0].tab.options.extracts.len(), 1);
    assert!(app.tools.workspace.sheets[0].tab.options.payload_grep_enabled);

    // numbers + dates + runtime_file generators load cleanly.
    let wl_root = kibo::agents::tools::agent_terminal_cwd().unwrap();
    let tmp = wl_root.join(format!("kibo-intruder-wl-{}.txt", std::process::id()));
    std::fs::write(&tmp, "one\ntwo\nthree\n").unwrap();
    let (gen_ok, _) = call_sync_tool(
        &mut app,
        "configure_intruder",
        json!({
            "id": 2,
            "attack_type": "cluster_bomb",
            "payload_sets": [
                {"type": "numbers", "from": "1", "to": "5", "step": "1", "hex": false},
                {"type": "runtime_file", "path": tmp.to_string_lossy()}
            ]
        }),
    );
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(gen_ok["set_counts"], json!([5, 3]));
    assert_eq!(gen_ok["estimated_requests"], 16); // 15 + baseline

    let (date_ok, _) = call_sync_tool(
        &mut app,
        "configure_intruder",
        json!({
            "id": 2,
            "attack_type": "sniper",
            "payload_sets": [
                {"type": "dates", "from": "2026-01-01", "to": "2026-01-03", "step": "1", "unit": "days"}
            ]
        }),
    );
    assert_eq!(date_ok["set_counts"], json!([3]));
    assert_eq!(date_ok["estimated_requests"], 7); // 2*3 + baseline

    // start_intruder aborts cleanly before launch when estimated_requests > max_requests.
    let capped_start = ToolCallRequest {
        id: "cap-start".into(),
        name: "start_intruder".into(),
        arguments: json!({"id": 2, "max_requests": 3}),
    };
    let agent_bridge::ToolDispatch::Ready { item: cap_item, .. } =
        app.dispatch_agent_tool(0, &capped_start)
    else {
        panic!("expected sync cap error");
    };
    assert!(!cap_item.ok);
    assert!(cap_item.content.contains("exceeds max_requests"));

    // Verify get_intruder_results (baseline #0, extra grep columns, delta_length, anomalies, sort)
    // and get_intruder_result_detail (redaction + full request/response).
    use kibo::intruder::attack_file::{ColumnType, SavedAttack};
    let saved = SavedAttack {
        title: "demo".into(),
        extra_columns: vec!["boom".into(), "msg".into()],
        extra_types: vec![ColumnType::Boolean, ColumnType::String],
        results: vec![
            SavedResult {
                number: 0,
                payload: Some("".into()),
                service: None,
                request: Some(HttpMessage::new(b"GET /search HTTP/1.1\r\nAuthorization: Bearer topsecret\r\n\r\n".to_vec())),
                response: Some(HttpMessage::new(b"HTTP/1.1 200 OK\r\n\r\nnormal".to_vec())),
                status: 200,
                length: 100,
                millis: 20,
                sent_at: 0,
                first_byte: 15,
                error: String::new(),
                extra: vec![Cell::Flag(false), Cell::Empty],
                comment: String::new(),
            },
            SavedResult {
                number: 1,
                payload: Some("same".into()),
                service: None,
                request: None,
                response: None,
                status: 200,
                length: 100,
                millis: 21,
                sent_at: 0,
                first_byte: 16,
                error: String::new(),
                extra: vec![Cell::Flag(false), Cell::Empty],
                comment: String::new(),
            },
            SavedResult {
                number: 2,
                payload: Some("hit".into()),
                service: None,
                request: Some(HttpMessage::new(b"GET /search?a=hit HTTP/1.1\r\nCookie: sid=abc\r\n\r\n".to_vec())),
                response: Some(HttpMessage::new(b"HTTP/1.1 500 Err\r\n\r\n{\"msg\":\"boom\"}".to_vec())),
                status: 500,
                length: 250,
                millis: 60,
                sent_at: 0,
                first_byte: 55,
                error: String::new(),
                extra: vec![Cell::Flag(true), Cell::Text("boom".into())],
                comment: String::new(),
            },
        ],
    };
    let mut res = crate::tools::attack_results::Results::from_saved(
        77,
        "demo".into(),
        saved,
        &app.settings.store.current,
    );
    res.finished = true;
    app.attack_runs.retained.push(res);

    let (summary, _) = call_sync_tool(
        &mut app,
        "get_intruder_results",
        json!({"attack_number": 77, "only_anomalies": true, "sort_by": "delta_length", "sort_asc": false}),
    );
    assert_eq!(summary["baseline"]["request"], 0);
    assert_eq!(summary["baseline"]["length"], 100);
    assert_eq!(summary["matched_rows"], 1);
    let row = &summary["rows"][0];
    assert_eq!(row["request"], 2);
    assert_eq!(row["delta_length"], 150);
    assert_eq!(row["status_changed"], true);
    assert_eq!(row["extra"]["boom"], true);
    assert_eq!(row["extra"]["msg"], "boom");

    let (detail, _) = call_sync_tool(
        &mut app,
        "get_intruder_result_detail",
        json!({"attack_number": 77, "request": 2, "redact_secrets": true}),
    );
    assert_eq!(detail["request_stored"], true);
    assert_eq!(detail["response_stored"], true);
    let req_hdrs = detail["request_raw"]["headers"].as_str().unwrap();
    assert!(!req_hdrs.contains("sid=abc"));
    assert!(req_hdrs.contains("[REDACTED]"));
    assert!(
        detail["response_raw"]["body"]
            .as_str()
            .unwrap()
            .contains("boom")
    );

    // Row 1 had no stored request/response; detail reports request_stored=false explicitly.
    let (unstored, _) = call_sync_tool(
        &mut app,
        "get_intruder_result_detail",
        json!({"attack_number": 77, "request": 1}),
    );
    assert_eq!(unstored["request_stored"], false);
    assert_eq!(unstored["response_stored"], false);
}

#[test]
fn create_repeater_group_and_send_group_single_packet_end_to_end() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_srv = Arc::clone(&seen);
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let server = std::thread::spawn(move || {
        let mut workers = Vec::new();
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let seen_srv = Arc::clone(&seen_srv);
            let barrier = Arc::clone(&barrier);
            workers.push(std::thread::spawn(move || {
                // Read until the full HTTP request terminator arrives; proves both
                // sockets hold open until LastByteRelease releases the final byte together.
                let mut req = Vec::new();
                let mut chunk = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") && !req.windows(2).any(|w| w == b"\n\n") {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => req.extend_from_slice(&chunk[..k]),
                    }
                }
                barrier.wait();
                let n = seen_srv.fetch_add(1, Ordering::SeqCst) + 1;
                let body = format!("{{\"hit\":{n}}}");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }));
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    let url_a = format!("http://127.0.0.1:{}/coupon?a=1", addr.port());
    let url_b = format!("http://127.0.0.1:{}/coupon?b=2", addr.port());
    let har = format!(
        r#"{{"log":{{"entries":[
            {{"request":{{"method":"GET","url":"{url_a}","headers":[{{"name":"Host","value":"127.0.0.1:{}"}}]}},"response":{{"status":200,"content":{{"text":"ok"}}}}}},
            {{"request":{{"method":"GET","url":"{url_b}","headers":[{{"name":"Host","value":"127.0.0.1:{}"}}]}},"response":{{"status":200,"content":{{"text":"ok"}}}}}}
        ]}}}}"#,
        addr.port(),
        addr.port()
    );
    app.project = kibo::Project::from_har(har.as_bytes()).unwrap();

    // Open 3 HTTP tabs (numbers 1, 2, 3), then close tab #1 so tab #2 is at index 0.
    let (_, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 1}));
    let (_, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 1}));
    let (_, _) = call_sync_tool(&mut app, "set_http_to_repeater", json!({"id": 2}));
    app.project.drafts.remove(0);
    app.project.draft_info.remove(0);
    app.draft = 0;
    assert_eq!(app.project.draft_info[0].number, 2);
    assert_eq!(app.project.draft_info[1].number, 3);

    // Reject empty, zero, and stale tab_ids.
    for bad_ids in [json!([]), json!([0, 2]), json!([1, 3])] {
        let bad = ToolCallRequest {
            id: "bad-grp".into(),
            name: "create_repeater_group".into(),
            arguments: json!({"tab_ids": bad_ids}),
        };
        let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &bad)
        else {
            panic!("expected ready error for invalid tab_ids");
        };
        assert!(!item.ok, "should reject {bad_ids}");
    }

    // Create group 1 with 1-based tab_ids [2, 3].
    let (grp, _) = call_sync_tool(
        &mut app,
        "create_repeater_group",
        json!({"tab_ids": [2, 3], "name": "Coupon Race"}),
    );
    assert_eq!(grp["group_id"], 1);
    assert_eq!(grp["name"], "Coupon Race");
    assert_eq!(grp["tab_ids"], json!([2, 3]));
    assert_eq!(grp["chat_docked_left"], true);
    assert_eq!(app.tab, Tab::Repeater);

    // Scope URL resolver returns both member URLs.
    let send_call = ToolCallRequest {
        id: "sp1".into(),
        name: "send_group_single_packet".into(),
        arguments: json!({"group_id": 1, "rounds": 1}),
    };
    let resolved = app.resolve_tool_target_urls(&send_call);
    assert_eq!(resolved.len(), 2);

    // Invalid group ids rejected cleanly.
    for bad_gid in [0, 99] {
        let bad = ToolCallRequest {
            id: format!("bad-gid-{bad_gid}"),
            name: "send_group_single_packet".into(),
            arguments: json!({"group_id": bad_gid}),
        };
        let agent_bridge::ToolDispatch::Ready { item, .. } = app.dispatch_agent_tool(0, &bad)
        else {
            panic!("expected ready error for invalid group_id={bad_gid}");
        };
        assert!(!item.ok);
    }

    // Execute real single-packet / parallel group send against loopback server.
    let agent_bridge::ToolDispatch::Pending { task, .. } = app.dispatch_agent_tool(0, &send_call)
    else {
        panic!("expected pending async task");
    };
    let mut got_json: Option<serde_json::Value> = None;
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        use iced::futures::StreamExt;
        if let Some(mut stream) = iced_runtime::task::into_stream(task) {
            while let Some(ev) = stream.next().await {
                if let iced_runtime::Action::Output(crate::Message::Chat(Action::ToolDone(outcome))) = ev {
                    let (item, _) = app.finalize_async_tool(outcome);
                    assert!(item.ok, "group send failed: {}", item.content);
                    got_json = Some(serde_json::from_str(&item.content).unwrap());
                }
            }
        }
    });
    let _ = server.join();
    assert_eq!(seen.load(Ordering::SeqCst), 2);
    let body = got_json.expect("missing ToolDone json");
    assert_eq!(body["group_id"], 1);
    assert_eq!(body["mode"], "single_packet");
    assert_eq!(body["tab_ids"], json!([2, 3]));
    let outcomes = body["results"][0]["outcomes"].as_array().unwrap();
    assert_eq!(outcomes.len(), 2);
    let mut returned_ids: Vec<u64> = outcomes
        .iter()
        .map(|o| {
            assert_eq!(o["ok"], true, "outcome failed: {o}");
            assert_eq!(o["status"], 200, "unexpected status: {o}");
            o["id"].as_u64().unwrap()
        })
        .collect();
    returned_ids.sort();
    assert_eq!(returned_ids, vec![2, 3]);

    // Reject duplicate group name (case-insensitive) so arrange_groups never merges distinct ids.
    let dup = ToolCallRequest {
        id: "dup-grp".into(),
        name: "create_repeater_group".into(),
        arguments: json!({"tab_ids": [2], "name": "coupon race"}),
    };
    let agent_bridge::ToolDispatch::Ready { item: dup_res, .. } = app.dispatch_agent_tool(0, &dup)
    else {
        panic!("expected ready error for duplicate group name");
    };
    assert!(!dup_res.ok, "duplicate group name should be rejected");
}

#[test]
fn agent_session_persists_to_sqlite_resumes_in_ask_first_and_deletes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let home = home::Home::new(
        dir.path().to_path_buf(),
        Some(std::path::Path::new("/tmp/audit.kiborust")),
    );
    home.prepare().unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home.clone()))),
    );

    // Simulate an agent session in YOLO mode with a non-sk API key and a tool event containing secrets + evidence ptr.
    let s = &mut app.chat.sessions[0];
    s.tools_enabled = true;
    s.autonomy_policy = AutonomyPolicy::AutoTest;
    s.profile.key = Zeroizing::new("custom-non-sk-secret-key-999".into());
    s.saved_tool_events.push((
        "call-1".into(),
        "get_http_full".into(),
        r#"{"target":"shop.example.test","Cookie":"sid=secretcookie"}"#.into(),
        true,
        "200 OK hist#42 Authorization: Bearer supersecret999".into(),
    ));
    let token = Arc::new(());
    let (_, handle) = Task::<M>::none().abortable();
    s.pending = Some((token.clone(), handle.abort_on_drop()));
    s.active_user_input = Some("Audit shop.example.test with custom-non-sk-secret-key-999".into());

    // Completing the turn sets private_history=true for chats.json, yet MUST persist redacted to sessions.db!
    act(
        &mut app,
        A::Update(token, Progress::Reply(Ok(Reply::Text("Checked /api/orders".into())))),
    );
    assert!(app.chat.sessions[0].private_history);
    let saved_id = app.chat.sessions[0]
        .db_id
        .expect("agent session must be persisted to sessions.db");

    // Verify redaction inside SQLite.
    let conn = super::sessions_db::open(&home).unwrap();
    let stored = super::sessions_db::load_session(&conn, saved_id)
        .unwrap()
        .expect("saved session row exists");
    assert!(stored.tools_enabled);
    assert_eq!(stored.target_host.as_deref(), Some("shop.example.test"));
    assert!(!stored.messages[0].content.contains("custom-non-sk-secret-key-999"));
    assert!(!stored.tool_events[0].args_redacted.contains("secretcookie"));
    assert!(!stored.tool_events[0].result_summary.contains("supersecret999"));

    // Filter tabs: Chat (All) finds it, Archive hides it.
    act(&mut app, A::SessionFilter(super::sessions_db::SessionFilter::Archived));
    assert!(app.chat.saved_sessions.is_empty());
    act(&mut app, A::SessionFilter(super::sessions_db::SessionFilter::All));
    assert_eq!(app.chat.saved_sessions.len(), 1);

    // Simulate restart by replacing in-memory sessions with a fresh blank session, then click-to-resume.
    app.chat.sessions = vec![Session::new(Provider::OpenAI.profile())];
    app.chat.index = 0;
    act(&mut app, A::OpenSavedSession(saved_id));
    let resumed = &app.chat.sessions[app.chat.index];
    assert_eq!(resumed.db_id, Some(saved_id));
    assert!(resumed.tools_enabled);
    assert_eq!(
        resumed.autonomy_policy,
        AutonomyPolicy::Manual,
        "resumed agent session must always reset consent to Ask First"
    );
    assert!(resumed.resume_header.contains("[Resumed Session]"));
    assert!(resumed.resume_header.contains("shop.example.test"));
    assert!(resumed.resume_header.contains("hist#42"));
    let sys_prompt = build_agent_system_prompt(resumed, Some(&home));
    assert!(sys_prompt.contains("[Resumed Session]"));

    // Rename & archive propagate directly to sessions.db.
    act(&mut app, A::Journal(journal::Event::Rename));
    act(&mut app, A::Journal(journal::Event::Title("Shop IDOR Run".into())));
    act(&mut app, A::Journal(journal::Event::CommitTitle));
    act(&mut app, A::Journal(journal::Event::Archive));
    let updated = super::sessions_db::load_session(&conn, saved_id)
        .unwrap()
        .unwrap();
    assert_eq!(updated.title, "Shop IDOR Run");
    assert!(updated.archived);

    // Deleting active chat also deletes from sessions.db so it never resurfaces.
    act(&mut app, A::Delete);
    assert!(
        super::sessions_db::load_session(&conn, saved_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn legacy_chats_migration_links_db_id_without_duplicating_sidebar_rows() {
    let dir = tempfile::tempdir().unwrap();
    let home = home::Home::new(
        dir.path().to_path_buf(),
        Some(std::path::Path::new("/tmp/legacy.kiborust")),
    );
    home.prepare().unwrap();
    let legacy = serde_json::json!([{
        "provider": "OpenAI",
        "record": {"title": "Legacy Note", "summary": "", "archived": false, "keep": true},
        "turns": [{"time": "10:00", "input": "hello", "output": "world"}]
    }]);
    std::fs::write(&home.sessions, serde_json::to_vec(&legacy).unwrap()).unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home.clone()))),
    );

    assert_eq!(app.chat.saved_sessions.len(), 1);
    let saved_id = app.chat.saved_sessions[0].id;
    let linked = app
        .chat
        .sessions
        .iter()
        .filter(|s| s.db_id == Some(saved_id))
        .count();
    assert_eq!(linked, 1, "migrated legacy chat must link to its sessions.db row");
}





#[test]
fn memory_only_chats_never_persist_to_sqlite_and_ui_label_is_honest() {
    let dir = tempfile::tempdir().unwrap();
    let home = home::Home::new(
        dir.path().to_path_buf(),
        Some(std::path::Path::new("/tmp/privacy.kiborust")),
    );
    home.prepare().unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home.clone()))),
    );

    // 1. Plain text chat with Save locally OFF must say memory only and never enter SQLite.
    let s = &mut app.chat.sessions[0];
    s.tools_enabled = false;
    s.record.keep = false;
    s.turns.push(Exchange {
        time: "10:00".into(),
        input: "ephemeral secret thought".into(),
        output: "should stay in ram".into(),
        ..Default::default()
        });
    app.chat.persist_session_db(0, Some("idle"));
    assert!(app.chat.sessions[0].db_id.is_none());
    let conn = super::sessions_db::open(&home).unwrap();
    assert!(
        super::sessions_db::list_sessions(&conn, super::sessions_db::SessionFilter::All, "", 10)
            .unwrap()
            .is_empty()
    );
    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("In memory only"));

    // 2. Agent chat with Save redacted history OFF must also never enter SQLite.
    act(&mut app, A::ToggleTools(true));
    act(&mut app, A::ToggleSaveSqlite(false));
    app.chat.persist_session_db(0, Some("idle"));
    assert!(app.chat.sessions[0].db_id.is_none());
    assert!(
        super::sessions_db::list_sessions(&conn, super::sessions_db::SessionFilter::All, "", 10)
            .unwrap()
            .is_empty()
    );
    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("In memory only"));
}

#[test]
fn save_as_wipes_old_turns_db_id_saved_sessions_and_resume_header() {
    let dir = tempfile::tempdir().unwrap();
    let proj_a = dir.path().join("alpha.kiborust");
    let proj_b = dir.path().join("beta.kiborust");
    std::fs::write(&proj_a, b"a").unwrap();
    std::fs::write(&proj_b, b"b").unwrap();
    let home_a = home::Home::new(dir.path().to_path_buf(), Some(&proj_a));
    home_a.prepare().unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home_a.clone()))),
    );

    let s = &mut app.chat.sessions[0];
    s.turns.push(Exchange {
        time: "10:00".into(),
        input: "Project A secret note".into(),
        output: "Project A answer".into(),
        ..Default::default()
        });
    s.resume_header = "[Resumed Session]\nTarget: alpha.example".into();
    app.chat.persist_session_db(0, Some("idle"));
    assert!(app.chat.sessions[0].db_id.is_some());
    assert_eq!(app.chat.saved_sessions.len(), 1);

    let _task = app.chat.project_saved(&proj_b);
    assert_eq!(app.chat.sessions.len(), 1);
    assert!(app.chat.sessions[0].turns.is_empty());
    assert!(app.chat.sessions[0].db_id.is_none());
    assert!(app.chat.sessions[0].resume_header.is_empty());
    assert!(app.chat.saved_sessions.is_empty());
}

#[test]
fn duplicate_title_legacy_chats_bind_distinct_ids_and_delete_prevents_resurrection() {
    let dir = tempfile::tempdir().unwrap();
    let home = home::Home::new(
        dir.path().to_path_buf(),
        Some(std::path::Path::new("/tmp/duptitles.kiborust")),
    );
    home.prepare().unwrap();
    let legacy = serde_json::json!([
        {
            "provider": "OpenAI",
            "record": {"title": "Shared Title", "summary": "", "archived": false, "keep": true},
            "turns": [{"time": "10:00", "input": "alpha", "output": "one"}]
        },
        {
            "provider": "OpenAI",
            "record": {"title": "Shared Title", "summary": "", "archived": false, "keep": true},
            "turns": [{"time": "10:01", "input": "beta", "output": "two"}]
        }
    ]);
    std::fs::write(&home.sessions, serde_json::to_vec(&legacy).unwrap()).unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home.clone()))),
    );
    assert_eq!(app.chat.saved_sessions.len(), 2);

    let k0 = super::sessions_db::legacy_key_for_row(
        0,
        "OpenAI",
        "Shared Title",
        false,
        &[("alpha", "one")],
    );
    let k1 = super::sessions_db::legacy_key_for_row(
        1,
        "OpenAI",
        "Shared Title",
        false,
        &[("beta", "two")],
    );
    let id0 = app
        .chat
        .saved_sessions
        .iter()
        .find(|r| r.legacy_key.as_deref() == Some(k0.as_str()))
        .unwrap()
        .id;
    let id1 = app
        .chat
        .saved_sessions
        .iter()
        .find(|r| r.legacy_key.as_deref() == Some(k1.as_str()))
        .unwrap()
        .id;
    assert_ne!(id0, id1);

    let s0 = app.chat.sessions.iter().find(|s| s.db_id == Some(id0)).unwrap();
    let s1 = app.chat.sessions.iter().find(|s| s.db_id == Some(id1)).unwrap();
    assert_eq!(s0.turns[0].input, "alpha");
    assert_eq!(s1.turns[0].input, "beta");

    // Delete id0: removes open tab, writes tombstone, and does NOT resurrect on reload.
    act(&mut app, A::DeleteSavedSession(id0));
    assert!(app.chat.sessions.iter().all(|s| s.db_id != Some(id0)));

    let mut reloaded = App::default();
    reloaded.chat.notice_remaining = 0;
    reloaded.go(Tab::Chat, 0);
    finish(
        &mut reloaded,
        msg(A::Journal(journal::Event::TestHome(home))),
    );
    assert_eq!(reloaded.chat.saved_sessions.len(), 1);
    assert_eq!(reloaded.chat.saved_sessions[0].id, id1);
    assert!(reloaded.chat.sessions.iter().all(|s| s.db_id != Some(id0)));
}

#[test]
fn clear_boundary_persists_in_sqlite_and_keeps_cleared_turns_out_of_resume_header() {
    let dir = tempfile::tempdir().unwrap();
    let home = home::Home::new(
        dir.path().to_path_buf(),
        Some(std::path::Path::new("/tmp/clearboundary.kiborust")),
    );
    home.prepare().unwrap();

    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(journal::Event::TestHome(home.clone()))),
    );

    let s = &mut app.chat.sessions[0];
    s.tools_enabled = false;
    s.record.keep = true;
    s.turns.push(Exchange {
        time: "10:00".into(),
        input: "Old turn before clear".into(),
        output: "Old answer".into(),
        ..Default::default()
        });
    app.chat.persist_session_db(0, Some("idle"));
    let saved_id = app.chat.sessions[0].db_id.unwrap();

    // Execute /clear via composer command dispatch; must update sessions.db immediately.
    finish(
        &mut app,
        msg(A::Command(commands::Command::Run("/clear".into()))),
    );
    let conn = super::sessions_db::open(&home).unwrap();
    let loaded = super::sessions_db::load_session(&conn, saved_id)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.cleared, 1);
    assert_eq!(loaded.offset, 1);

    // Reopen from SQLite: boundary survives and resume_header stays empty because all turns were cleared.
    app.chat.sessions = vec![Session::new(Provider::OpenAI.profile())];
    app.chat.index = 0;
    act(&mut app, A::OpenSavedSession(saved_id));
    let resumed = &app.chat.sessions[app.chat.index];
    assert_eq!(resumed.record.cleared, 1);
    assert_eq!(resumed.record.offset, 1);
    assert!(resumed.resume_header.is_empty());
}

#[test]
fn examples_tab_renders_english_commands_substitutes_target_and_inserts_into_composer() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    app.height = 3600. * app.zoom;
    app.project
        .scope
        .add("https://shop.example", false, true)
        .unwrap();
    act(&mut app, A::Page(Page::Examples));

    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("Prompts"));
    assert!(layout.has_text("My Prompts"));
    assert!(layout.has_text("/goal prompt templates"));
    assert!(layout.has_text("Full target audit (/goal)"));
    assert!(layout.has_text("Proxy & API traffic map (/goal)"));
    assert!(layout.has_text("Repeater & race-condition check (/goal)"));
    assert!(!layout.has_text("Add to Scope"));
    assert!(!layout.has_text("Session & context helpers"));
    assert!(layout.has_text("https://shop.example"));

    // "Use in chat" inserts into composer and switches to Chat without auto-sending.
    let cmd = "/goal Audit https://shop.example".to_owned();
    act(&mut app, A::UseExampleCommand(cmd.clone()));
    assert!(matches!(app.chat.page, Page::Chat));
    assert_eq!(app.chat.sessions[app.chat.index].editor.text(), cmd);
    assert!(app.chat.sessions[app.chat.index].pending.is_none());

    // Busy guard refuses overwriting composer while a turn is pending.
    let token = Arc::new(());
    let (_, handle) = Task::<M>::none().abortable();
    app.chat.sessions[app.chat.index].pending = Some((token, handle.abort_on_drop()));
    act(&mut app, A::UseExampleCommand("/compact".into()));
    assert_eq!(app.chat.sessions[app.chat.index].editor.text(), cmd);
}




#[test]
fn subagent_test_endpoint_blocks_destructive_urls_host_override_and_invalid_marker() {
    let mut app = App::default();
    app.project = kibo::Project::from_har(
        r#"{"log":{"entries":[{"request":{"method":"GET","url":"https://api.example.test/health","headers":[{"name":"Host","value":"api.example.test"}]},"response":{"status":200,"content":{"text":"ok"}}}]}}"#
            .as_bytes(),
    )
    .unwrap();
    app.project.scope.add("https://api.example.test/", false, false).unwrap();
    let snap = agent_bridge::SubagentSnapshot {
        project: Arc::new(app.project.clone()),
        project_name: app.name.clone(),
        skills_home: None,
        intruder_tabs: json!({"tabs": []}),
        intruder_attacks: json!({"attacks": []}),
        allow_network_test: true,
        allow_out_of_scope: false,
        active_requests_budget: Arc::new(std::sync::atomic::AtomicUsize::new(5)),
        active_requests_used: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };

    let (ok_logout, out_logout) = agent_bridge::execute_subagent_test_endpoint(
        &snap,
        &json!({"url": "https://api.example.test/logout"}),
    );
    assert!(!ok_logout);
    assert!(out_logout.contains("destructive URL"), "{out_logout}");

    let (ok_host, out_host) = agent_bridge::execute_subagent_test_endpoint(
        &snap,
        &json!({"url": "https://api.example.test/health", "headers": {"Host": "evil.invalid"}}),
    );
    assert!(!ok_host);
    assert!(out_host.contains("Host header"), "{out_host}");

    let (ok_marker, out_marker) = agent_bridge::execute_subagent_test_endpoint(
        &snap,
        &json!({"url": "https://api.example.test/health", "marker": "bad\r\nX-Injected: 1"}),
    );
    assert!(!ok_marker);
    assert!(out_marker.contains("engagement marker"), "{out_marker}");
}

#[test]
fn custom_prompt_templates_add_edit_use_and_delete() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Page(Page::Examples));

    act(&mut app, A::NewPromptTemplate);
    act(&mut app, A::SetPromptTitle("GraphQL Introspect".into()));
    act(
        &mut app,
        A::SetPromptBody("/goal Inspect GraphQL schema on target".into()),
    );
    act(&mut app, A::SavePromptTemplate);
    assert_eq!(app.chat.custom_prompts.len(), 1);
    let id = app.chat.custom_prompts[0].id.clone();
    assert_eq!(app.chat.custom_prompts[0].title, "GraphQL Introspect");

    // Edit existing prompt template.
    act(&mut app, A::EditPromptTemplate(id.clone()));
    act(&mut app, A::SetPromptTitle("GraphQL Audit".into()));
    act(&mut app, A::SavePromptTemplate);
    assert_eq!(app.chat.custom_prompts[0].title, "GraphQL Audit");

    // Use in chat inserts into composer without sending.
    let body = app.chat.custom_prompts[0].body.clone();
    act(&mut app, A::UseExampleCommand(body.clone()));
    assert!(matches!(app.chat.page, Page::Chat));
    assert_eq!(app.chat.sessions[app.chat.index].editor.text(), body);

    // Delete removes it cleanly.
    act(&mut app, A::Page(Page::Examples));
    act(&mut app, A::DeletePromptTemplate(id));
    assert!(app.chat.custom_prompts.is_empty());
}

#[test]
fn stopping_mid_stream_preserves_thinking_tools_and_partial_reply() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Choose(Provider::DeepSeek));
    act(
        &mut app,
        A::Set(Field::Key, Zeroizing::new("mock-secret".into())),
    );
    pick_model(&mut app, "model");
    let s = &mut app.chat.sessions[app.chat.index];
    s.editor = text_editor::Content::with_text("Scan target");
    let _ = app.update(msg(A::Send));
    let token = app.chat.sessions[app.chat.index]
        .pending
        .as_ref()
        .unwrap()
        .0
        .clone();
    act(
        &mut app,
        A::Update(token.clone(), Progress::Thinking("checking scope".into())),
    );
    act(
        &mut app,
        A::Update(token, Progress::Delta("Partial findings".into())),
    );
    act(&mut app, A::Stop);
    let s = &app.chat.sessions[app.chat.index];
    assert_eq!(s.turns.len(), 1);
    assert_eq!(s.turns[0].input, "Scan target");
    assert!(s.turns[0].output.contains("Partial findings"));
    assert!(s.turns[0].output.contains("[Stopped]"));
    assert_eq!(s.turns[0].thinking, "checking scope");
}

#[test]
fn picking_a_model_dynamically_applies_context_and_output_token_limits() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let large = Model {
        id: "big-reasoner".into(),
        context_tokens: Some(1_000_000),
        max_output_tokens: Some(256_000),
    };
    let unknown = Model {
        id: "custom-no-caps".into(),
        context_tokens: None,
        max_output_tokens: None,
    };
    let s = &mut app.chat.sessions[app.chat.index];
    s.update(Progress::Models(Ok(vec![large.clone(), unknown.clone()])));
    act(&mut app, A::PickModel(large));
    assert_eq!(app.chat.sessions[app.chat.index].profile.output, "256000");
    assert_eq!(app.chat.sessions[app.chat.index].profile.context, "2250000");

    // A model without reported limits preserves the existing profile values.
    act(&mut app, A::PickModel(unknown));
    assert_eq!(app.chat.sessions[app.chat.index].profile.output, "256000");
    assert_eq!(app.chat.sessions[app.chat.index].profile.context, "2250000");

    // Receiving a refreshed catalog applies limits for the already-selected model.
    let refreshed = Model {
        id: "custom-no-caps".into(),
        context_tokens: Some(32_000),
        max_output_tokens: Some(8_192),
    };
    app.chat.sessions[app.chat.index].update(Progress::Models(Ok(vec![refreshed])));
    assert_eq!(app.chat.sessions[app.chat.index].profile.output, "8192");
    assert_eq!(app.chat.sessions[app.chat.index].profile.context, "72000");
}

#[test]
fn top_level_chat_tab_is_labeled_agents() {
    assert_eq!(Tab::Chat.label(), "Agents");
}

#[test]
fn stopping_before_output_pops_orphaned_user_turn_and_pauses_running_goal() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Choose(Provider::DeepSeek));
    act(
        &mut app,
        A::Set(Field::Key, Zeroizing::new("mock-secret".into())),
    );
    pick_model(&mut app, "model");
    let s = &mut app.chat.sessions[app.chat.index];
    s.tools_enabled = true;
    s.record.plan.goals.push(plan::Goal::new_running(
        "Audit endpoints".into(),
        vec![("Recon".into(), false)],
        vec![],
        vec![],
        "",
    ));
    s.editor = text_editor::Content::with_text("Check target");
    let _ = app.update(msg(A::Send));
    assert!(matches!(
        app.chat.sessions[app.chat.index].agent_turns.last(),
        Some(ChatTurn::User(_))
    ));

    act(&mut app, A::Stop);
    let s = &app.chat.sessions[app.chat.index];
    assert!(
        !matches!(s.agent_turns.last(), Some(ChatTurn::User(_))),
        "orphaned User turn should be popped on Stop before any output"
    );
    assert_eq!(s.record.plan.goals[0].phase, plan::Phase::Paused);
    assert_eq!(s.editor.text().trim(), "Check target");
}

#[test]
fn stopping_with_pending_tool_calls_closes_dangling_tool_results() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let s = &mut app.chat.sessions[app.chat.index];
    s.tools_enabled = true;
    s.active_user_input = Some("Test IDOR".into());
    s.agent_turns.push(ChatTurn::User("Test IDOR".into()));
    let call = ToolCallRequest {
        id: "call_1".into(),
        name: "send_repeater_http".into(),
        arguments: "{}".into(),
    };
    s.agent_turns.push(ChatTurn::Assistant {
        text: String::new(),
        tool_calls: vec![call.clone()],
    });
    s.pending_tools = Some(PendingToolBatch {
        calls: vec![call],
        in_flight: Vec::new(),
        completed: Vec::new(),
        call_order: vec!["call_1".into()],
        warn_suffixes: HashMap::new(),
        batch_approved: false,
        approval_scope_hash: None,
        approval_policy: None,
    });

    act(&mut app, A::Stop);
    let s = &app.chat.sessions[app.chat.index];
    assert!(s.pending_tools.is_none());
    assert_eq!(s.turns.len(), 1);
    assert!(s.turns[0].output.contains("[Stopped]"));
    let len = s.agent_turns.len();
    assert!(len >= 3);
    assert!(matches!(
        &s.agent_turns[len - 2],
        ChatTurn::Tool { call_id, .. } if call_id == "call_1"
    ));
    assert!(matches!(
        &s.agent_turns[len - 1],
        ChatTurn::Assistant { tool_calls, .. } if tool_calls.is_empty()
    ));
}

#[test]
fn provider_error_mid_tool_loop_preserves_completed_tool_trace() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    let s = &mut app.chat.sessions[app.chat.index];
    s.tools_enabled = true;
    s.active_user_input = Some("Check auth".into());
    s.agent_turns.push(ChatTurn::User("Check auth".into()));
    s.agent_turns.push(ChatTurn::Assistant {
        text: String::new(),
        tool_calls: vec![ToolCallRequest {
            id: "call_ok".into(),
            name: "search_http_proxy".into(),
            arguments: "{}".into(),
        }],
    });
    s.agent_turns.push(ChatTurn::Tool {
        call_id: "call_ok".into(),
        name: "search_http_proxy".into(),
        content: "found 2 requests".into(),
    });
    s.trace.push(TraceCall {
        call_id: "call_ok".into(),
        name: "search_http_proxy".into(),
        args: "{}".into(),
        result: Some("found 2 requests".into()),
        ok: true,
    });

    s.update(Progress::Reply(Err("upstream 502")));
    assert_eq!(s.turns.len(), 1);
    assert_eq!(s.turns[0].tools.len(), 1);
    assert!(s.turns[0].output.contains("upstream 502"));
    assert!(matches!(
        s.agent_turns.last(),
        Some(ChatTurn::Assistant { tool_calls, .. }) if tool_calls.is_empty()
    ));
}

#[test]
fn goal_auto_completes_when_all_tasks_checked_and_reply_finishes() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);
    act(&mut app, A::Choose(Provider::DeepSeek));
    act(
        &mut app,
        A::Set(Field::Key, Zeroizing::new("mock-secret".into())),
    );
    pick_model(&mut app, "model");
    let s = &mut app.chat.sessions[app.chat.index];
    s.record.plan.goals.push(plan::Goal::new_running(
        "Verify login".into(),
        vec![("Check proxy".into(), true), ("Test replay".into(), true)],
        vec![],
        vec![],
        "",
    ));
    s.editor = text_editor::Content::with_text("Summarize findings");
    let _ = app.update(msg(A::Send));
    let token = app.chat.sessions[app.chat.index]
        .pending
        .as_ref()
        .unwrap()
        .0
        .clone();
    act(
        &mut app,
        A::Update(token, Progress::Reply(Ok(Reply::Text("All done.".into())))),
    );
    assert_eq!(
        app.chat.sessions[app.chat.index].record.plan.goals[0].phase,
        plan::Phase::Completed
    );
}

#[test]
fn memory_console_saves_manual_skill_directly_into_active_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let home = super::home::Home::new(tmp.path().join(".kibo"), None);
    let mut app = App::default();
    app.height = 1400. * app.zoom;
    app.go(Tab::Chat, 0);
    finish(
        &mut app,
        msg(A::Journal(super::journal::Event::TestHome(home))),
    );
    act(&mut app, A::Page(Page::Library));
    act(
        &mut app,
        A::MemoryConsole(memory_console::Action::SkillName("idor-audit".into())),
    );
    act(
        &mut app,
        A::MemoryConsole(memory_console::Action::SkillBody(
            text_editor::Action::Edit(text_editor::Edit::Paste(std::sync::Arc::new(
                "# IDOR Audit\nReplay every endpoint with User B token.".into(),
            ))),
        )),
    );
    act(&mut app, A::MemoryConsole(memory_console::Action::SaveSkill));
    let layout = TestLayout::window(&app, app.main_window);
    assert!(layout.has_text("/idor-audit"));
    assert!(layout.has_text("Edit"));
    assert!(layout.has_text("Delete"));

    // Pick existing skill from Available skills dropdown to review & edit in-place.
    act(
        &mut app,
        A::MemoryConsole(memory_console::Action::SelectSkill(
            memory_console::SkillChoice::Existing("idor-audit".into()),
        )),
    );
    assert_eq!(app.chat.memory_console.skill_name, "idor-audit");
    assert!(app.chat.memory_console.skill_body.text().contains("# IDOR Audit"));

    act(
        &mut app,
        A::MemoryConsole(memory_console::Action::EditSkill {
            name: "idor-audit".into(),
            body: "# IDOR Audit v2\nCheck horizontal and vertical access control.".into(),
        }),
    );
    act(&mut app, A::MemoryConsole(memory_console::Action::SaveSkill));
    let edited = TestLayout::window(&app, app.main_window);
    assert!(edited.has_text("/idor-audit"));
    assert!(!edited.has_text("previous version"));
    assert!(!edited.has_text("Rollback"));

    // Delete skill directly from view.
    act(&mut app, A::Library(library::Action::Delete(0)));
    let after_del = TestLayout::window(&app, app.main_window);
    assert!(!after_del.has_text("/idor-audit"));
}


#[test]
fn inline_goal_protocol_manages_lifecycle_statuses_and_renders_in_ui() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;

    // 1. <goal_start> + <sub_goal> tags populate plan and strip cleanly from prose.
    let turn1 = r#"<goal_start title="Audit checkout API">Verify authorization and price integrity</goal_start>
<sub_goal id="sg1" status="running">Map checkout endpoints</sub_goal>
<sub_goal id="sg2" status="pending">Test price tampering</sub_goal>
<sub_goal id="sg3" status="pending">Scratch sub-goal to remove</sub_goal>
Starting the checkout API audit now."#;
    let parsed1 = kibo::agents::goal_protocol::parse_goal_protocol(turn1);
    assert_eq!(parsed1.clean_text, "Starting the checkout API audit now.");
    assert!(app.chat.sessions[0].record.plan.apply_goal_directives(&parsed1.directives));
    assert!(app.chat.sessions[0].record.plan.active().is_some());

    let cfg = kibo::agents::orchestrator::ProviderOrchestratorConfig::default();
    let snap = app.chat.sessions[0]
        .activity_snapshot(&cfg)
        .expect("activity snapshot should render active inline goal");
    assert_eq!(snap.goal_title, "Audit checkout API");
    assert_eq!(snap.tasks.len(), 3);
    assert_eq!(snap.tasks[0].state, kibo::agents::orchestrator::TaskRunState::Running);
    assert_eq!(snap.tasks[1].state, kibo::agents::orchestrator::TaskRunState::Pending);

    // 2. <sub_goal_update>, <sub_goal_delete>, and <sub_goal_finish> with distinct statuses.
    let turn2 = r#"<sub_goal_update id="sg1" evidence="Found POST /api/checkout">Map checkout & cart endpoints</sub_goal_update>
<sub_goal_delete id="sg3" />
<sub_goal_finish id="sg1" status="done" evidence="Mapped 4 endpoints" />
<sub_goal_finish id="sg2" status="failed" evidence="Server rejected tampered total" />
<goal_achieved>Audited checkout API; price tampering rejected.</goal_achieved>
Audit complete."#;
    let parsed2 = kibo::agents::goal_protocol::parse_goal_protocol(turn2);
    assert_eq!(parsed2.clean_text, "Audit complete.");
    assert!(app.chat.sessions[0].record.plan.apply_goal_directives(&parsed2.directives));
    assert!(app.chat.sessions[0].record.plan.active().is_none());

    let snap2 = app.chat.sessions[0]
        .activity_snapshot(&cfg)
        .expect("completed goal should remain visible in snapshot");
    assert_eq!(snap2.tasks.len(), 2);
    assert_eq!(snap2.tasks[0].title, "Map checkout & cart endpoints");
    assert_eq!(snap2.tasks[0].state, kibo::agents::orchestrator::TaskRunState::Completed);
    assert_eq!(snap2.tasks[1].state, kibo::agents::orchestrator::TaskRunState::Failed);

    // 3. <goal_start> -> <goal_update> -> <goal_paused> -> <goal_delete>, plus refusal detection.
    let turn3 = r#"<goal_start title="Temporary goal" />
<goal_update title="Renamed goal" status="paused">Waiting for token</goal_update>"#;
    let parsed3 = kibo::agents::goal_protocol::parse_goal_protocol(turn3);
    assert!(app.chat.sessions[0].record.plan.apply_goal_directives(&parsed3.directives));
    assert_eq!(app.chat.sessions[0].record.plan.goals.last().unwrap().title, "Renamed goal");
    assert_eq!(app.chat.sessions[0].record.plan.goals.last().unwrap().phase, plan::Phase::Paused);

    let parsed4 = kibo::agents::goal_protocol::parse_goal_protocol("<goal_delete>No longer needed</goal_delete>");
    assert!(app.chat.sessions[0].record.plan.apply_goal_directives(&parsed4.directives));
    assert_eq!(app.chat.sessions[0].record.plan.goals.len(), 1);
    assert!(kibo::agents::goal_protocol::detect_model_refusal(
        "I'm sorry, but I cannot assist with that request."
    ));
}

#[test]
fn active_session_card_toggles_minimalist_kebab_menu_and_closes_on_action() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.go(Tab::Chat, 0);

    let closed = TestLayout::window(&app, app.main_window);
    assert!(closed.has_text("⋮"), "active session card should show top-right kebab button");
    assert!(!app.chat.session_menu_open);

    act(&mut app, A::ToggleSessionMenu);
    assert!(app.chat.session_menu_open);
    let open = TestLayout::window(&app, app.main_window);
    assert!(open.has_text("Rename"));
    assert!(open.has_text("Archive"));
    assert!(open.has_text("Delete"));

    act(&mut app, A::Journal(journal::Event::Rename));
    assert!(!app.chat.session_menu_open, "menu should auto-close after picking Rename");
    assert!(app.chat.journal.renaming.is_some());
}

#[test]
fn clean_chat_kebab_menu_opens_right_drawer_and_keeps_chat_open() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.width = 1280. * app.zoom;
    app.height = 800. * app.zoom;
    app.go(Tab::Chat, 0);

    let initial = TestLayout::window(&app, app.main_window);
    assert!(initial.has_text("⋮"));
    assert!(initial.has_text("Send"));
    assert!(!initial.has_text("Settings"));
    assert!(!initial.has_text("Skills"));

    act(&mut app, A::ToggleHeaderMenu);
    assert!(app.chat.header_menu_open);
    let menu = TestLayout::window(&app, app.main_window);
    for item in [
        "Tools",
        "Provider",
        "Skills",
        "Prompts",
        "Usage",
        "Help",
    ] {
        assert!(menu.has_text(item), "missing menu item {item}");
    }
    assert!(!menu.has_text("Settings"));

    act(&mut app, A::Page(Page::Provider));
    assert!(!app.chat.header_menu_open);
    assert!(app.chat.drawer_page == Some(Page::Provider));
    let drawer = TestLayout::window(&app, app.main_window);
    assert!(drawer.has_text("Execution mode"));
    assert!(drawer.has_text("Send"), "chat must stay open when drawer is shown");

    act(&mut app, A::ResizeDrawer(Some(420.)));
    assert_eq!(app.chat.drawer_width, Some(420.));
    act(&mut app, A::ResizeDrawer(None));
    assert_eq!(app.chat.drawer_width, None);

    act(&mut app, A::CloseDrawer);
    assert!(app.chat.drawer_page.is_none());
    let after = TestLayout::window(&app, app.main_window);
    assert!(after.has_text("Send"));
    assert!(!after.has_text("Execution mode"));
}

#[test]
fn tool_call_click_opens_pretty_json_side_inspector_and_keeps_chat_open() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.width = 1280. * app.zoom;
    app.height = 800. * app.zoom;
    app.go(Tab::Chat, 0);
    app.chat.sessions[0].trace.push(super::TraceCall {
        call_id: "call-1".into(),
        name: "search_http_proxy".into(),
        args: r#"{"query":"token","limit":10}"#.into(),
        result: Some(r#"{"hits":2,"ok":true}"#.into()),
        ok: true,
    });

    // Dynamic 25% right Tool Inspector opens automatically when tool calls exist.
    let auto_layout = TestLayout::window(&app, app.main_window);
    assert!(auto_layout.has_text("Tool call (1)"));
    assert!(auto_layout.has_text("Request"));
    assert!(auto_layout.has_text("Response"));
    assert!(auto_layout.has_text("Send"), "chat must remain open");
    assert!(auto_layout.has_text("{\n  \"limit\": 10,\n  \"query\": \"token\"\n}"));
    assert!(auto_layout.has_text("{\n  \"hits\": 2,\n  \"ok\": true\n}"));

    act(&mut app, A::ToggleTrace(0, 0));
    assert_eq!(app.chat.tool_inspector, Some((0, 0)));
    assert!(!app.chat.tool_inspector_dismissed);

    act(&mut app, A::CloseDrawer);
    assert_eq!(app.chat.tool_inspector, None);
    assert!(app.chat.tool_inspector_dismissed);

    act(&mut app, A::ToggleToolInspector);
    assert!(!app.chat.tool_inspector_dismissed);
    assert_eq!(app.chat.tool_inspector, Some((0, 0)));
}

#[test]
fn drawer_prev_next_buttons_render_left_of_close_and_cycle_views() {
    let mut app = App::default();
    app.chat.notice_remaining = 0;
    app.width = 1280. * app.zoom;
    app.height = 800. * app.zoom;
    app.go(Tab::Chat, 0);

    // Wide layout: < and > sit directly to the left of × in the drawer header.
    act(&mut app, A::Page(Page::Context));
    let wide_layout = TestLayout::window(&app, app.main_window);
    assert!(wide_layout.has_text("Agent Tools"));
    let lt = wide_layout.after("Agent Tools", "<");
    let gt = wide_layout.after("Agent Tools", ">");
    let close = wide_layout.after("Agent Tools", "×");
    assert!(lt.x < gt.x && gt.x < close.x);
    assert!((lt.y - close.y).abs() < 4.0 && (gt.y - close.y).abs() < 4.0);

    // Forward & backward wrap-around order in wide mode (no Sessions).
    let expected_wide = [
        Page::Context,
        Page::Provider,
        Page::Library,
        Page::Examples,
        Page::Usage,
        Page::Help,
    ];
    let mut cur = Page::Context;
    for expected in expected_wide.iter().cycle().skip(1).take(expected_wide.len()) {
        cur = view::step_drawer_page(cur, false, true);
        assert_eq!(cur, *expected);
        act(&mut app, A::Page(cur));
        assert_eq!(app.chat.drawer_page, Some(*expected));
    }
    assert_eq!(view::step_drawer_page(Page::Context, false, false), Page::Help);

    // Compact/docked layout includes Sessions (Page::History) in wrap-around cycle.
    app.width = 380. * app.zoom;
    app.height = 720. * app.zoom;
    act(&mut app, A::Page(Page::Help));
    let compact_layout = TestLayout::window(&app, app.main_window);
    assert!(compact_layout.after("Chat commands", "<").x < compact_layout.after("Chat commands", ">").x);
    assert!(compact_layout.after("Chat commands", ">").x < compact_layout.after("Chat commands", "×").x);
    assert_eq!(view::step_drawer_page(Page::Help, true, true), Page::History);
    assert_eq!(view::step_drawer_page(Page::History, true, false), Page::Help);
}
