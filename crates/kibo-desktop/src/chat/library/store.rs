//! On-disk writing skills. Each SKILL.md is the commit point for its version chain.
use super::super::{
    commands,
    home::{self, Home},
};
use super::{Action, Candidate, Library, M, Skill, State, Task, send, sensitive};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const READ: &str = "Could not load skills. Check local files before reopening Chat.";
const SAVE: &str = "Could not save skills. Check storage and permissions, then retry.";
const CONFLICT: &str = "Skills changed on disk. Reopen Kibo before editing them.";
const MAX_PENDING: usize = 4 * 1024 * 1024;
const MAX_SKILL_FILE: usize = 256 * 1024;
const MAX_SKILL_BODY: usize = 128 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !commands::reserved(name)
        && !matches!(name, "con" | "nul" | "prn" | "aux")
        && !((name.starts_with("com") || name.starts_with("lpt"))
            && name.len() == 4
            && name.as_bytes()[3].is_ascii_digit())
}

fn check(name: &str, body: &str) -> Result<()> {
    if !valid_name(name) || body.trim().is_empty() || body.len() > MAX_SKILL_BODY || sensitive(body) {
        return Err(READ);
    }
    Ok(())
}

/// Validation for user/agent-authored SKILL.md files on disk: allows pentest keywords
/// (e.g. `Authorization:`, `Cookie:`, `password`) while enforcing safe names and size bounds.
fn check_disk_skill(name: &str, body: &str) -> Result<()> {
    if !valid_name(name) || body.trim().is_empty() || body.len() > MAX_SKILL_BODY {
        return Err(READ);
    }
    Ok(())
}

fn hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}
fn root(home: &Home) -> PathBuf {
    home.agents.join("skills")
}

fn load_skill(dir: &Path, global: bool) -> Result<Skill> {
    let raw = home::read_text(&dir.join("SKILL.md"), MAX_SKILL_FILE).map_err(|_| READ)?;
    let (name, body) = super::parse(&raw).map_err(|_| READ)?;
    check_disk_skill(&name, &body)?;
    if dir.file_name().and_then(|s| s.to_str()) != Some(&name) {
        return Err(READ);
    }
    let normalized = crate::platform::plain_text(&raw);
    let metadata = normalized
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n").map(|(hdr, _)| hdr))
        .and_then(|hdr| hdr.lines().find_map(|line| line.strip_prefix("kibo: ")));
    let mut skill: Skill = if let Some(meta_json) = metadata {
        serde_json::from_str(meta_json).map_err(|_| READ)?
    } else {
        // Support hand-authored SKILL.md files that only declare standard YAML frontmatter.
        Skill {
            global,
            temporary: false,
            name: name.clone(),
            versions: Vec::new(),
            pinned: false,
            locked: false,
            archived: false,
            uses: 0,
            last: super::now(),
        }
    };
    if skill.name != name || skill.global != global || skill.versions.len() > 11 {
        return Err(READ);
    }
    let versions = dir.join("versions");
    if !skill.versions.is_empty() {
        let meta = versions.symlink_metadata().map_err(|_| READ)?;
        if !home::regular(&meta) || !meta.is_dir() {
            return Err(READ);
        }
    }
    for key in &mut skill.versions {
        if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(READ);
        }
        let text = home::read_text(&versions.join(format!("{key}.md")), MAX_SKILL_BODY)
            .map_err(|_| READ)?;
        if hash(&text) != *key {
            return Err(READ);
        }
        check_disk_skill(&name, &text)?;
        *key = text;
    }
    skill.versions.push(body);
    Ok(skill)
}

fn save_skill(path: &Path, skill: &Skill) -> Result<()> {
    let (current, old) = skill.versions.split_last().ok_or(SAVE)?;
    check_disk_skill(&skill.name, current)?;
    let dir = path.join(&skill.name);
    home::directory(&dir).map_err(|_| SAVE)?;
    let versions = dir.join("versions");
    let mut meta = skill.clone();
    meta.versions.clear();
    if old.is_empty() {
        let _ = fs::remove_dir_all(&versions);
    } else {
        home::directory(&versions).map_err(|_| SAVE)?;
    }
    for text in old {
        check_disk_skill(&skill.name, text)?;
        let key = hash(text);
        let file = versions.join(format!("{key}.md"));
        if !file.try_exists().map_err(|_| SAVE)? {
            home::atomic(&file, text.as_bytes()).map_err(|_| SAVE)?;
        } else if home::read_text(&file, MAX_SKILL_BODY).map_err(|_| READ)? != *text {
            return Err(READ);
        }
        meta.versions.push(key);
    }
    let header = serde_json::to_string(&meta).map_err(|_| SAVE)?;
    let text = format!(
        "---\nname: {}\nkibo: {header}\ndescription: Reviewed writing template\n---\n{current}\n",
        skill.name
    );
    home::atomic(&dir.join("SKILL.md"), text.as_bytes()).map_err(|_| SAVE)
}

/// One reference file stored under `<agents>/skills/<name>/references/<file_name>`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SkillReference {
    pub(crate) file_name: String,
    pub(crate) content: String,
}

/// Converts single-line double-escaped `\n` / `\r\n` sequences from LLM tool args into
/// real newlines without corrupting literal `\n` inside multi-line Markdown or code blocks.
pub(crate) fn unescape_newlines(raw: &str) -> String {
    if !raw.contains('\n') && (raw.contains("\\n") || raw.contains("\\r\\n")) {
        raw.replace("\\r\\n", "\n").replace("\\n", "\n")
    } else {
        raw.to_owned()
    }
}

/// Strict single-segment filename validator for skill `references/` entries.
/// Rejects path traversal (`..`), slashes, empty names, and illegal characters.
pub(crate) fn valid_ref_file_name(name: &str) -> bool {
    let clean = name.trim();
    if clean.is_empty()
        || clean.len() > 128
        || clean == "."
        || clean == ".."
        || clean.contains("..")
        || clean.contains(['/', '\\', '\0', ':', '*', '?', '"', '<', '>', '|'])
        || clean.chars().any(|c| c.is_control())
    {
        return false;
    }
    true
}

/// Reads all regular files in `<home.agents>/skills/<name>/references/`, sorted by file name.
pub(crate) fn read_skill_references(home: &Home, name: &str) -> Vec<SkillReference> {
    if !valid_name(name) {
        return Vec::new();
    }
    let refs_dir = root(home).join(name).join("references");
    let Ok(entries) = fs::read_dir(&refs_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !home::regular(&meta) || !meta.is_file() {
            continue;
        }
        let Some(file_name) = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid_ref_file_name(s))
            .map(str::to_owned)
        else {
            continue;
        };
        if let Ok(content) = home::read_text(&path, 256 * 1024) {
            out.push(SkillReference { file_name, content });
        }
    }
    out.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    out
}

/// Writes `<home.agents>/skills/<name>/SKILL.md` (auto-wrapping plain Markdown with
/// Kibo-compatible frontmatter when missing) and all `references/<file_name>` files.
/// Shared by `create_skill` agent tool and the UI `Save skill` button.
pub(crate) fn write_skill_bundle(
    home: &Home,
    raw_name: &str,
    raw_content_skill_md: &str,
    references: &[SkillReference],
) -> std::result::Result<String, String> {
    let name = raw_name.trim().trim_start_matches('/').to_owned();
    if !valid_name(&name) {
        return Err(format!(
            "Invalid skill name '{raw_name}'. Use lowercase letters, digits, '-' or '_' (no traversal or slashes)."
        ));
    }
    let decoded_md = unescape_newlines(raw_content_skill_md);
    let body = decoded_md.trim();
    if body.is_empty() {
        return Err("SKILL.md content cannot be empty.".into());
    }
    // Validate every reference file name before touching disk.
    let mut cleaned_refs: Vec<SkillReference> = Vec::with_capacity(references.len());
    for r in references {
        let fname = r.file_name.trim();
        if !valid_ref_file_name(fname) {
            return Err(format!(
                "Invalid reference file_name '{fname}'. Must be a single safe filename without '..' or slashes."
            ));
        }
        cleaned_refs.push(SkillReference {
            file_name: fname.to_owned(),
            content: unescape_newlines(&r.content),
        });
    }

    home.prepare().map_err(|_| SAVE.to_owned())?;
    let dir = root(home).join(&name);
    home::directory(&dir).map_err(|_| SAVE.to_owned())?;

    if body.len() > MAX_SKILL_BODY {
        return Err(format!(
            "SKILL.md content exceeds maximum size ({} KB).",
            MAX_SKILL_BODY / 1024
        ));
    }
    // Always write canonical frontmatter with the target folder `name` so renames never drift.
    let clean_body = if let Some(rest) = body.strip_prefix("---\n")
        && let Some((_, content)) = rest.split_once("\n---\n")
    {
        content.trim()
    } else {
        body
    };
    if clean_body.is_empty() {
        return Err("SKILL.md content cannot be empty.".into());
    }
    let meta = Skill {
        global: true,
        temporary: false,
        name: name.clone(),
        versions: Vec::new(),
        pinned: false,
        locked: false,
        archived: false,
        uses: 0,
        last: super::now(),
    };
    let header = serde_json::to_string(&meta).map_err(|_| SAVE.to_owned())?;
    let file_text = format!(
        "---\nname: {name}\nkibo: {header}\ndescription: Skill saved via Kibo\n---\n{clean_body}\n"
    );
    home::atomic(&dir.join("SKILL.md"), file_text.as_bytes()).map_err(|_| SAVE.to_owned())?;

    let refs_dir = dir.join("references");
    if cleaned_refs.is_empty() {
        let _ = fs::remove_dir_all(&refs_dir);
    } else {
        home::directory(&refs_dir).map_err(|_| SAVE.to_owned())?;
        let keep: std::collections::BTreeSet<&str> = cleaned_refs
            .iter()
            .map(|r| r.file_name.as_str())
            .collect();
        if let Ok(entries) = fs::read_dir(&refs_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(fname) = p.file_name().and_then(|s| s.to_str())
                    && !keep.contains(fname)
                {
                    let _ = fs::remove_file(&p);
                }
            }
        }
        for r in &cleaned_refs {
            home::atomic(&refs_dir.join(&r.file_name), r.content.as_bytes())
                .map_err(|_| SAVE.to_owned())?;
        }
    }
    Ok(name)
}

/// Reads a skill's clean `SKILL.md` body and sorted `references/` files from disk.
pub(crate) fn read_skill_bundle(
    home: &Home,
    raw_name: &str,
) -> std::result::Result<(String, String, Vec<SkillReference>), String> {
    let name = raw_name.trim().trim_start_matches('/');
    if !valid_name(name) {
        return Err(format!("Invalid skill name '{raw_name}'."));
    }
    let skill_path = root(home).join(name).join("SKILL.md");
    let raw = home::read_text(&skill_path, 256 * 1024)
        .map_err(|_| format!("Skill '{name}' not found."))?;
    let body = super::parse(&raw)
        .map(|(_, b)| b)
        .unwrap_or_else(|_| raw.trim().to_owned());
    let references = read_skill_references(home, name);
    Ok((name.to_owned(), body, references))
}

/// Lists all valid skill names currently stored under `<home.agents>/skills/*/SKILL.md`.
pub(crate) fn list_skill_names_on_disk(home: &Home) -> Vec<String> {
    let base = root(home);
    let Ok(entries) = fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(meta) = dir.symlink_metadata() else {
            continue;
        };
        if !home::regular(&meta) || !meta.is_dir() {
            continue;
        }
        if !dir.join("SKILL.md").is_file() {
            continue;
        }
        if let Some(name) = dir
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| valid_name(s))
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    names
}

/// Removes a skill directory (including its `references/` subfolder) from disk.
pub(crate) fn delete_skill_dir_on_disk(home: &Home, raw_name: &str) {
    let name = raw_name.trim().trim_start_matches('/');
    if !valid_name(name) {
        return;
    }
    let _ = fs::remove_dir_all(root(home).join(name));
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(SAVE),
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(crate) struct Catalog {
    skills: Vec<Skill>,
    pending: Vec<Candidate>,
}

impl Catalog {
    pub(crate) fn load(home: &Home) -> Result<Self> {
        Self::read_files(&root(home), &home.pending(), true)
    }

    fn read_files(base: &Path, pending: &Path, global: bool) -> Result<Self> {
        let mut list = Self::default();
        if base.try_exists().map_err(|_| READ)? {
            for entry in fs::read_dir(base).map_err(|_| READ)? {
                let dir = entry.map_err(|_| READ)?.path();
                let meta = dir.symlink_metadata().map_err(|_| READ)?;
                if !home::regular(&meta) || !meta.is_dir() {
                    continue;
                }
                if dir.join("SKILL.md").try_exists().map_err(|_| READ)? {
                    list.skills.push(load_skill(&dir, global)?);
                }
            }
        }
        list.skills.sort_by(|a, b| a.name.cmp(&b.name));
        if pending.try_exists().map_err(|_| READ)? {
            let data = home::read_text(pending, MAX_PENDING).map_err(|_| READ)?;
            list.pending = serde_json::from_str(&data).map_err(|_| READ)?;
            for p in &list.pending {
                check(&p.name, &p.body)?;
            }
        }
        Ok(list)
    }

    pub(in crate::chat) fn legacy(source: &home::LegacySource) -> Result<Self> {
        Self::read_files(&source.project.join("skills"), &source.pending, false)
    }

    fn free_name(&self, base: &str) -> String {
        let mut candidate = base.to_owned();
        let mut number = 1;
        while self.skills.iter().any(|s| s.name == candidate)
            || self.pending.iter().any(|p| p.name == candidate)
        {
            number += 1;
            let suffix = format!("-{number}");
            // valid_name allows only ASCII and at most 64 bytes.
            let limit = 64usize.saturating_sub(suffix.len());
            let cut = base.floor_char_boundary(base.len().min(limit));
            candidate = format!("{}{}", &base[..cut], suffix);
        }
        candidate
    }

    pub(in crate::chat) fn merge_legacy(&mut self, source: Self) {
        let mut renamed = std::collections::BTreeMap::new();
        for mut skill in source.skills {
            skill.global = true;
            let original = skill.name.clone();
            if let Some(existing) = self.skills.iter().find(|s| {
                (s.name == original || s.name.starts_with(&format!("{}-", original)))
                    && s.versions == skill.versions
            }) {
                renamed.insert(original, existing.name.clone());
                continue;
            }
            skill.name = self.free_name(&original);
            renamed.insert(original, skill.name.clone());
            self.skills.push(skill);
        }
        for mut candidate in source.pending {
            if self.pending.iter().any(|p| p.body == candidate.body) {
                continue;
            }
            candidate.name = renamed
                .get(&candidate.name)
                .cloned()
                .unwrap_or_else(|| self.free_name(&candidate.name));
            if self.pending.iter().any(|p| p.name == candidate.name) {
                candidate.name = self.free_name(&candidate.name);
            }
            self.pending.push(candidate);
        }
        self.skills.sort_by(|a, b| a.name.cmp(&b.name));
    }

    fn install(&self, lib: &mut Library) {
        lib.skills.clone_from(&self.skills);
        lib.pending.clone_from(&self.pending);
    }

    // The latest use timestamp is the only ordering available in older sessions.
    // Keep a locked definition active, and merge distinct previous revisions.
    pub(in crate::chat) fn absorb(&mut self, lib: &Library) -> Result<()> {
        for skill in &lib.skills {
            let mut skill = skill.clone();
            skill.global = false;
            if skill.versions.is_empty() || skill.versions.len() > 12 {
                return Err(READ);
            }
            for body in &skill.versions {
                check(&skill.name, body)?;
            }
            if let Some(current) = self
                .skills
                .iter_mut()
                .find(|s| !s.global && s.name == skill.name)
            {
                if current.locked || !skill.locked && current.last > skill.last {
                    std::mem::swap(current, &mut skill);
                }
                skill.pinned |= current.pinned;
                skill.uses = current.uses.max(skill.uses);
                let mut history = std::mem::take(&mut current.versions);
                history.append(&mut skill.versions);
                for body in history {
                    skill.versions.retain(|old| old != &body);
                    skill.versions.push(body);
                }
                skill
                    .versions
                    .drain(..skill.versions.len().saturating_sub(12));
                *current = skill;
            } else {
                self.skills.push(skill);
            }
        }
        for item in &lib.pending {
            check(&item.name, &item.body)?;
            self.pending.retain(|p| p.name != item.name);
            if !self.pending.iter().any(|p| p.body == item.body) {
                self.pending.push(item.clone());
            }
        }
        self.pending.retain(|p| {
            !self
                .skills
                .iter()
                .any(|s| s.versions.last() == Some(&p.body))
        });
        Ok(())
    }

    pub(in crate::chat) fn expire(&mut self, time: i64) {
        self.skills.retain(|s| !s.expired(time));
        self.pending
            .retain(|p| time.saturating_sub(p.created) < super::LIFETIME);
    }

    fn find(&self, skill: &Skill) -> Option<&Skill> {
        self.skills
            .iter()
            .find(|s| s.name == skill.name && s.global == skill.global)
    }

    pub(crate) fn save(&self, home: &Home, previous: &Self) -> Result<()> {
        home.prepare().map_err(|_| SAVE)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(home.agents.join(".skills.lock"))
            .map_err(|_| SAVE)?;
        lock.try_lock().map_err(|_| SAVE)?;
        let disk = Self::load(home)?;
        // Compare only the records being edited. An unrelated global skill
        // created by another project must never be removed by a stale writer.
        for item in &self.skills {
            let old = previous.find(item);
            if old == Some(item) || disk.find(item) == Some(item) {
                continue;
            }
            if disk.find(item) != old {
                return Err(CONFLICT);
            }
            save_skill(&root(home), item)?;
        }
        for old in &previous.skills {
            let new = self.find(old);
            if new == Some(old) {
                continue;
            }
            let dir = root(home).join(&old.name);
            if new.is_none() {
                if disk.find(old).is_some_and(|s| s != old) {
                    return Err(CONFLICT);
                }
                remove(&dir.join("SKILL.md"))?;
            }
            let versions = dir.join("versions");
            for body in &old.versions {
                if !new.is_some_and(|s| s.versions.contains(body)) {
                    remove(&versions.join(format!("{}.md", hash(body))))?;
                }
            }
            if new.is_none() {
                let _ = fs::remove_dir(versions);
                let _ = fs::remove_dir(dir);
            }
        }
        if self.pending != previous.pending && disk.pending != self.pending {
            if disk.pending != previous.pending {
                return Err(CONFLICT);
            }
            if self.pending.is_empty() {
                remove(&home.pending())?;
            } else {
                let data = serde_json::to_vec(&self.pending).map_err(|_| SAVE)?;
                if data.len() > MAX_PENDING {
                    return Err(SAVE);
                }
                home::atomic(&home.pending(), &data).map_err(|_| SAVE)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Storage {
    pub home: Option<Home>,
    pub error: Option<&'static str>,
    saved: Arc<Catalog>,
    current: Arc<Catalog>,
    saving: Option<(Arc<()>, Arc<Catalog>)>,
}

impl State {
    pub(crate) fn install_library(&mut self, catalog: Arc<Catalog>) {
        self.storage.saved = catalog.clone();
        self.storage.current = catalog.clone();
        for s in &mut self.sessions {
            catalog.install(&mut s.record.library);
        }
    }

    pub(crate) fn attach_library(&mut self) {
        self.storage
            .current
            .install(&mut self.sessions[self.index].record.library);
    }

    pub(crate) fn reload_library_from_disk(&mut self, home: &Home) {
        if let Ok(loaded) = Catalog::load(home) {
            let next = Arc::new(loaded);
            for session in &mut self.sessions {
                next.install(&mut session.record.library);
            }
            self.storage.current = next.clone();
            self.storage.saved = next;
        }
    }

    pub(crate) fn publish_library(&mut self, index: usize) -> Task<M> {
        let lib = &self.sessions[index].record.library;
        let current = &self.storage.current;
        if lib.skills != current.skills || lib.pending != current.pending {
            let next = Arc::new(Catalog {
                skills: lib.skills.clone(),
                pending: lib.pending.clone(),
            });
            for (i, session) in self.sessions.iter_mut().enumerate() {
                if i != index {
                    next.install(&mut session.record.library);
                }
            }
            self.storage.current = next;
        }
        self.flush_skills()
    }

    fn flush_skills(&mut self) -> Task<M> {
        let store = &mut self.storage;
        let Some(home) = store.home.clone() else {
            return Task::none();
        };
        if store.saving.is_some() || store.error.is_some() || store.saved == store.current {
            return Task::none();
        }
        let id = Arc::new(());
        let next = store.current.clone();
        let old = store.saved.clone();
        store.saving = Some((id.clone(), next.clone()));
        Task::perform(
            crate::workers::run(move || next.save(&home, &old)),
            move |result| send(Action::Stored(id.clone(), result.and_then(|r| r))),
        )
    }

    pub(crate) fn skills_stored(&mut self, id: Arc<()>, result: Result<()>) -> Task<M> {
        if !self
            .storage
            .saving
            .as_ref()
            .is_some_and(|(token, _)| Arc::ptr_eq(token, &id))
        {
            return Task::none();
        }
        if let Some((_, catalog)) = self.storage.saving.take() {
            if let Err(error) = result {
                self.storage.error = Some(error);
            } else {
                self.storage.saved = catalog;
            }
        }
        self.flush_skills()
    }
    pub(in crate::chat) fn expire_skills(&mut self, time: i64) -> Task<M> {
        let current = &self.storage.current;
        if !current.skills.iter().any(|s| s.expired(time))
            && !current
                .pending
                .iter()
                .any(|p| time.saturating_sub(p.created) >= super::LIFETIME)
        {
            return Task::none();
        }
        let mut next = (**current).clone();
        next.expire(time);
        for session in &mut self.sessions {
            next.install(&mut session.record.library);
        }
        self.storage.current = Arc::new(next);
        self.flush_skills()
    }
    pub(crate) fn retry_skills(&mut self) -> Task<M> {
        self.storage.error = None;
        self.flush_skills()
    }
}

#[cfg(test)]
mod tests {
    use super::super::LIFETIME;
    use super::*;

    #[test]
    fn skill_metadata_uses_kibo_and_reads_the_legacy_header() {
        let tmp = tempfile::tempdir().unwrap();
        let mut lib = Library::default();
        lib.propose("example", "Example text", false).unwrap();
        lib.approve(0);
        let skill = &lib.skills[0];
        save_skill(tmp.path(), skill).unwrap();
        let dir = tmp.path().join(&skill.name);
        let file = dir.join("SKILL.md");
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.lines().nth(2).unwrap().starts_with("kibo: "));
        assert!(load_skill(&dir, skill.global).unwrap() == *skill);

        let legacy = text.replacen("\nkibo: ", "\nkibo: ", 1);
        fs::write(&file, &legacy).unwrap();
        assert!(load_skill(&dir, skill.global).unwrap() == *skill);
        assert_eq!(fs::read_to_string(file).unwrap(), legacy);
    }

    #[test]
    fn global_migration_preserves_different_skill_versions_and_pending_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let h = Home::new(tmp.path().to_owned(), None);
        h.prepare().unwrap();
        let mut catalog = Catalog::default();
        for title in ["First", "Second"] {
            let old = Home::new(h.root.clone(), Some(Path::new(title)));
            let folder = old.project.join("skills");
            fs::create_dir_all(&folder).unwrap();
            let mut lib = Library::default();
            lib.propose("agenda", title, false).unwrap();
            lib.approve(0);
            lib.skills[0].global = false;
            save_skill(&folder, &lib.skills[0]).unwrap();
            lib.stage("agenda", &format!("Update {title}")).unwrap();
            let source = h
                .legacy_sources()
                .unwrap()
                .into_iter()
                .find(|s| s.project == old.project)
                .unwrap();
            fs::write(&source.pending, serde_json::to_vec(&lib.pending).unwrap()).unwrap();
            catalog.merge_legacy(Catalog::legacy(&source).unwrap());
            assert_eq!(
                load_skill(&folder.join("agenda"), false).unwrap().versions,
                [title]
            );
        }
        catalog.save(&h, &Catalog::default()).unwrap();
        let saved = Catalog::load(&h).unwrap();
        assert_eq!(saved.skills.len(), 2);
        assert_eq!(saved.pending.len(), 2);
        assert_eq!(saved.skills[0].name, "agenda");
        assert_eq!(saved.skills[1].name, "agenda-2");
        assert_eq!(saved.skills[0].versions, ["First"]);
        assert_eq!(saved.skills[1].versions, ["Second"]);
        assert_eq!(saved.pending[1].name, "agenda-2");
        assert!(saved.skills.iter().all(|skill| skill.global));
    }

    #[test]
    fn thirty_days_removes_only_unused_temporary_files_and_pending_drafts() {
        let tmp = tempfile::tempdir().unwrap();
        let h = Home::new(tmp.path().join(".kibo"), None);
        h.prepare().unwrap();
        let mut lib = Library::default();
        for (name, temporary) in [
            ("rotate", true),
            ("pinned", true),
            ("locked", true),
            ("permanent", false),
            ("reused", true),
        ] {
            lib.propose(name, name, temporary).unwrap();
            lib.approve(0);
        }
        lib.stage("rotate", "Second version").unwrap();
        lib.approve(0);
        lib.stage("new-draft", "A fresh draft").unwrap();
        // Use the skill on day 29, then advance to the original deadline.
        let base = super::super::now() - 29 * 86_400;
        lib.pending[0].created = base;
        for skill in &mut lib.skills {
            skill.last = base;
            skill.pinned = skill.name == "pinned";
            skill.locked = skill.name == "locked";
        }
        assert!(lib.insert("reused", "").is_some());
        let before = Catalog {
            skills: lib.skills,
            pending: lib.pending,
        };
        before.save(&h, &Catalog::default()).unwrap();
        let mut list = Catalog::load(&h).unwrap();
        list.expire(base + LIFETIME - 1);
        assert_eq!(list.skills.len(), 5);
        assert_eq!(list.pending.len(), 1);
        list.expire(base + LIFETIME);
        let other = Home::new(h.root.clone(), Some(Path::new("another-project")));
        other.prepare().unwrap();
        let previous = Catalog::load(&other).unwrap();
        list.save(&other, &previous).unwrap();
        let reopened = Catalog::load(&h).unwrap();
        assert!(list == reopened);
        assert_eq!(
            reopened
                .skills
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["locked", "permanent", "pinned", "reused"]
        );
        assert!(!h.pending().exists());
        assert!(!h.agents.join("skills/rotate").exists());
    }
}
