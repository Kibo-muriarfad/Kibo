//! Minimalist manual Skill editor inside Skills.
use super::{Action as A, App, M, Task, msg};
use crate::{View, widgets::*};
use iced::{
    Center, Fill,
    widget::{column, row, space, text_editor},
};
use std::fmt;

const AMBER: iced::Color = crate::theme::status::AMBER;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SkillChoice {
    Existing(String),
    NewSkill,
}

impl fmt::Display for SkillChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Existing(name) => write!(f, "/{name}"),
            Self::NewSkill => f.write_str("+ New skill..."),
        }
    }
}

pub(super) struct ReferenceDraft {
    pub file_name: String,
    pub content: text_editor::Content,
}

#[derive(Clone, Debug)]
pub(crate) enum Action {
    SelectSkill(SkillChoice),
    SkillName(String),
    SkillBody(text_editor::Action),
    AddSkillRef,
    RemoveSkillRef(usize),
    SkillRefName(usize, String),
    SkillRefBody(usize, text_editor::Action),
    EditSkill { name: String, body: String },
    CancelEditSkill,
    DeleteSelectedSkill,
    SaveSkill,
}

fn send(action: Action) -> M {
    msg(A::MemoryConsole(action))
}

#[derive(Default)]
pub(crate) struct MemoryConsole {
    pub editing_skill: Option<String>,
    pub skill_name: String,
    pub skill_body: text_editor::Content,
    pub skill_refs: Vec<ReferenceDraft>,
    pub skill_status: Option<(bool, String)>,
}

impl MemoryConsole {
    pub fn manual_skill_panel(&self, available_skills: &[String]) -> View<'_> {
        let mut skill_opts: Vec<SkillChoice> = available_skills
            .iter()
            .cloned()
            .map(SkillChoice::Existing)
            .collect();
        skill_opts.push(SkillChoice::NewSkill);
        let selected_skill = match &self.editing_skill {
            Some(name) if available_skills.iter().any(|s| s == name) => {
                SkillChoice::Existing(name.clone())
            }
            _ => SkillChoice::NewSkill,
        };
        let mut actions = row![primary("Save skill", send(Action::SaveSkill))]
            .spacing(6)
            .align_y(Center);
        if self.editing_skill.is_some() {
            actions = actions
                .push(btn("Delete", send(Action::DeleteSelectedSkill)))
                .push(btn("Cancel", send(Action::CancelEditSkill)));
        }
        let header_row = row![
            bold("Skill editor").size(13),
            crate::components::dropdown(skill_opts, Some(selected_skill), |choice| {
                send(Action::SelectSkill(choice))
            })
            .text_size(12)
            .width(140),
            actions.wrap(),
        ]
        .spacing(6)
        .align_y(Center)
        .wrap();
        let name_row = crate::components::text_field("Skill name (e.g. idor-check)", &self.skill_name, |v| {
            send(Action::SkillName(v))
        })
        .width(Fill);
        let mut col = column![
            header_row,
            name_row,
            text_editor(&self.skill_body)
                .placeholder("SKILL.md content...")
                .on_action(|a| send(Action::SkillBody(a)))
                .height(110)
                .size(12),
        ]
        .spacing(4);

        let refs_header = row![
            label("References").size(11).tone(super::view::MUTED),
            space().width(Fill),
            super::view::quiet("+ Add reference", send(Action::AddSkillRef)),
        ]
        .spacing(6)
        .align_y(Center);
        col = col.push(refs_header);
        for (i, r) in self.skill_refs.iter().enumerate() {
            let ref_card = column![
                row![
                    crate::components::text_field("file_name (e.g. notes.md)", &r.file_name, move |v| {
                        send(Action::SkillRefName(i, v))
                    })
                    .width(Fill),
                    btn("×", send(Action::RemoveSkillRef(i))),
                ]
                .spacing(6)
                .align_y(Center),
                text_editor(&r.content)
                    .placeholder("Reference content...")
                    .on_action(move |a| send(Action::SkillRefBody(i, a)))
                    .height(64)
                    .size(11.5),
            ]
            .spacing(4);
            col = col.push(super::view::panel(ref_card));
        }

        if let Some((ok, msg_text)) = &self.skill_status {
            col = col.push(
                label(msg_text.as_str())
                    .size(11)
                    .tone(if *ok { ACCENT } else { AMBER })
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
                    .width(Fill),
            );
        }
        super::view::panel(col).into()
    }
}

impl App {
    pub(super) fn handle_memory_console(&mut self, event: Action) -> Task<M> {
        match event {
            Action::SkillName(v) => {
                self.chat.memory_console.skill_name = v;
                self.chat.memory_console.skill_status = None;
            }
            Action::SkillBody(act) => {
                self.chat.memory_console.skill_body.perform(act);
                self.chat.memory_console.skill_status = None;
            }
            Action::AddSkillRef => {
                self.chat.memory_console.skill_refs.push(ReferenceDraft {
                    file_name: String::new(),
                    content: text_editor::Content::new(),
                });
                self.chat.memory_console.skill_status = None;
            }
            Action::RemoveSkillRef(i) => {
                if i < self.chat.memory_console.skill_refs.len() {
                    self.chat.memory_console.skill_refs.remove(i);
                }
                self.chat.memory_console.skill_status = None;
            }
            Action::SkillRefName(i, v) => {
                if let Some(r) = self.chat.memory_console.skill_refs.get_mut(i) {
                    r.file_name = v;
                }
                self.chat.memory_console.skill_status = None;
            }
            Action::SkillRefBody(i, act) => {
                if let Some(r) = self.chat.memory_console.skill_refs.get_mut(i) {
                    r.content.perform(act);
                }
                self.chat.memory_console.skill_status = None;
            }
            Action::SelectSkill(choice) => match choice {
                SkillChoice::NewSkill => {
                    self.chat.memory_console.editing_skill = None;
                    self.chat.memory_console.skill_name.clear();
                    self.chat.memory_console.skill_body = text_editor::Content::new();
                    self.chat.memory_console.skill_refs.clear();
                    self.chat.memory_console.skill_status = None;
                }
                SkillChoice::Existing(name) => {
                    let loaded = self
                        .resolve_chat_home()
                        .ok()
                        .and_then(|home| {
                            crate::chat::library::store::read_skill_bundle(&home, &name).ok()
                        });
                    if let Some((clean_name, body, refs)) = loaded {
                        self.chat.memory_console.editing_skill = Some(clean_name.clone());
                        self.chat.memory_console.skill_name = clean_name;
                        self.chat.memory_console.skill_body =
                            text_editor::Content::with_text(&body);
                        self.chat.memory_console.skill_refs = refs
                            .into_iter()
                            .map(|r| ReferenceDraft {
                                file_name: r.file_name,
                                content: text_editor::Content::with_text(&r.content),
                            })
                            .collect();
                        self.chat.memory_console.skill_status = None;
                    } else {
                        let idx = self.chat.index;
                        if let Some(body) = self.chat.sessions[idx].record.library.skill_body(&name) {
                            self.chat.memory_console.editing_skill = Some(name.clone());
                            self.chat.memory_console.skill_name = name;
                            self.chat.memory_console.skill_body =
                                text_editor::Content::with_text(&body);
                            self.chat.memory_console.skill_refs.clear();
                            self.chat.memory_console.skill_status = None;
                        }
                    }
                }
            },
            Action::DeleteSelectedSkill => {
                if let Some(target) = self.chat.memory_console.editing_skill.take() {
                    let idx = self.chat.index;
                    if let Ok(home) = self.resolve_chat_home() {
                        crate::chat::library::store::delete_skill_dir_on_disk(&home, &target);
                        self.chat.reload_library_from_disk(&home);
                        self.chat.memory_console.skill_name.clear();
                        self.chat.memory_console.skill_body = text_editor::Content::new();
                        self.chat.memory_console.skill_refs.clear();
                        self.chat.memory_console.skill_status =
                            Some((true, format!("Deleted /{target}.")));
                        return Task::none();
                    }
                    if self.chat.sessions[idx]
                        .record
                        .library
                        .delete_skill_by_name(&target)
                    {
                        self.chat.memory_console.skill_name.clear();
                        self.chat.memory_console.skill_body = text_editor::Content::new();
                        self.chat.memory_console.skill_refs.clear();
                        self.chat.memory_console.skill_status =
                            Some((true, format!("Deleted /{target}.")));
                        return self.chat.publish_library(idx);
                    }
                }
            }
            Action::EditSkill { name, body } => {
                let loaded_refs = self
                    .resolve_chat_home()
                    .ok()
                    .and_then(|home| {
                        crate::chat::library::store::read_skill_bundle(&home, &name).ok()
                    })
                    .map(|(_, _, refs)| refs)
                    .unwrap_or_default();
                self.chat.memory_console.editing_skill = Some(name.clone());
                self.chat.memory_console.skill_name = name;
                self.chat.memory_console.skill_body = text_editor::Content::with_text(&body);
                self.chat.memory_console.skill_refs = loaded_refs
                    .into_iter()
                    .map(|r| ReferenceDraft {
                        file_name: r.file_name,
                        content: text_editor::Content::with_text(&r.content),
                    })
                    .collect();
                self.chat.memory_console.skill_status = None;
            }
            Action::CancelEditSkill => {
                self.chat.memory_console.editing_skill = None;
                self.chat.memory_console.skill_name.clear();
                self.chat.memory_console.skill_body = text_editor::Content::new();
                self.chat.memory_console.skill_refs.clear();
                self.chat.memory_console.skill_status = None;
            }
            Action::SaveSkill => {
                let original = self.chat.memory_console.editing_skill.clone();
                let name = self.chat.memory_console.skill_name.trim().to_owned();
                let body = self.chat.memory_console.skill_body.text();
                let refs: Vec<crate::chat::library::store::SkillReference> = self
                    .chat
                    .memory_console
                    .skill_refs
                    .iter()
                    .filter(|r| !r.file_name.trim().is_empty() || !r.content.text().trim().is_empty())
                    .map(|r| crate::chat::library::store::SkillReference {
                        file_name: r.file_name.trim().to_owned(),
                        content: r.content.text(),
                    })
                    .collect();
                if let Ok(home) = self.resolve_chat_home() {
                    match crate::chat::library::store::write_skill_bundle(&home, &name, &body, &refs)
                    {
                        Ok(saved_name) => {
                            if let Some(orig) = original.as_deref()
                                && orig != saved_name
                            {
                                crate::chat::library::store::delete_skill_dir_on_disk(&home, orig);
                            }
                            self.chat.reload_library_from_disk(&home);
                            self.chat.memory_console.editing_skill = None;
                            self.chat.memory_console.skill_name.clear();
                            self.chat.memory_console.skill_body = text_editor::Content::new();
                            self.chat.memory_console.skill_refs.clear();
                            self.chat.memory_console.skill_status =
                                Some((true, format!("Saved /{saved_name}.")));
                        }
                        Err(err) => {
                            self.chat.memory_console.skill_status = Some((false, err));
                        }
                    }
                    return Task::none();
                }
                let idx = self.chat.index;
                match self.chat.sessions[idx]
                    .record
                    .library
                    .save_manual_skill(original.as_deref(), &name, &body)
                {
                    Ok(saved_name) => {
                        self.chat.memory_console.editing_skill = None;
                        self.chat.memory_console.skill_name.clear();
                        self.chat.memory_console.skill_body = text_editor::Content::new();
                        self.chat.memory_console.skill_refs.clear();
                        self.chat.memory_console.skill_status =
                            Some((true, format!("Saved /{saved_name}.")));
                        return self.chat.publish_library(idx);
                    }
                    Err(err) => {
                        self.chat.memory_console.skill_status = Some((false, err.to_owned()));
                    }
                }
            }
        }
        Task::none()
    }
}
