//! Agent skills kept by CloudMCP and served to remote agents through skill_list and
//! skill_read. Each skill is a folder under `<data>/skills/<name>/` holding a SKILL.md
//! (YAML front matter with name and description, then the instructions) and any files
//! the instructions refer to.
use crate::store::{AppResult, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

const SKILL_FILE: &str = "SKILL.md";
/// Largest file skill_read returns in one call.
const READ_LIMIT: usize = 64 * 1024;
/// Limits for copying a skill folder, so importing the wrong directory stays cheap.
const IMPORT_MAX_FILES: usize = 500;
const IMPORT_MAX_BYTES: u64 = 20 * 1024 * 1024;
const SKIPPED_DIRS: [&str; 4] = [".git", "node_modules", "target", ".venv"];

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub enabled: bool,
    /// Files in the skill folder besides SKILL.md, relative to it.
    pub files: Vec<String>,
}

/// A skill found in another client's skill folder.
#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub name: String,
    pub description: String,
    pub path: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct Source {
    pub source: String,
    pub path: String,
    pub skills: Vec<Candidate>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn root(store: &Store) -> PathBuf {
    store.dir.join("skills")
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}
/// Turns a name from front matter or a folder into a valid skill name.
fn sanitize(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned
        .trim_matches(['-', '.'])
        .chars()
        .take(64)
        .collect::<String>();
    if cleaned.is_empty() {
        "skill".into()
    } else {
        cleaned
    }
}

fn unquote(value: &str) -> String {
    let v = value.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        v[1..v.len() - 1].to_owned()
    } else {
        v.to_owned()
    }
}

/// Reads name and description from SKILL.md front matter, including folded (`>`) and
/// literal (`|`) block values.
pub fn front_matter(text: &str) -> (String, String) {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (String::new(), String::new());
    }
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut block: Option<(String, Vec<String>)> = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if let Some((_, parts)) = block.as_mut() {
            if line.starts_with([' ', '\t']) || line.trim().is_empty() {
                parts.push(line.trim().to_owned());
                continue;
            }
        }
        if let Some((key, parts)) = block.take() {
            fields.push((key, parts.join(" ").trim().to_owned()));
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let value = value.trim();
        if matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+") {
            block = Some((key.trim().to_owned(), Vec::new()));
        } else {
            fields.push((key.trim().to_owned(), unquote(value)));
        }
    }
    if let Some((key, parts)) = block {
        fields.push((key, parts.join(" ").trim().to_owned()));
    }
    let get = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    (get("name"), get("description"))
}

fn disabled(store: &Store) -> BTreeSet<String> {
    store
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT value FROM settings WHERE key='skills_disabled'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}
fn write_disabled(store: &Store, names: &BTreeSet<String>) -> AppResult<()> {
    store
        .db
        .lock()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO settings VALUES ('skills_disabled', ?)",
            [serde_json::to_string(names).map_err(err)?],
        )
        .map_err(err)?;
    Ok(())
}

/// Relative paths of the regular files below `dir`, skipping SKILL.md and build folders.
fn files_in(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() {
                if !SKIPPED_DIRS.contains(&name.as_str()) && out.len() < IMPORT_MAX_FILES {
                    walk(base, &path, out);
                }
            } else if kind.is_file() {
                if let Ok(rel) = path.strip_prefix(base) {
                    let rel = rel.to_string_lossy().into_owned();
                    if rel != SKILL_FILE && name != ".DS_Store" {
                        out.push(rel);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

pub fn list(store: &Store) -> AppResult<Vec<Skill>> {
    let dir = root(store);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(Vec::new());
    };
    let off = disabled(store);
    let mut skills: Vec<Skill> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let text = fs::read_to_string(e.path().join(SKILL_FILE)).ok()?;
            let (_, description) = front_matter(&text);
            Some(Skill {
                enabled: !off.contains(&name),
                files: files_in(&e.path()),
                name,
                description,
            })
        })
        .collect();
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(skills)
}
pub fn enabled(store: &Store) -> Vec<Skill> {
    list(store)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.enabled)
        .collect()
}

/// Reads a skill file for the editor or a remote agent. The path is relative to the
/// skill folder and defaults to SKILL.md.
pub fn read(store: &Store, name: &str, path: Option<&str>, only_enabled: bool) -> AppResult<Value> {
    if !valid_name(name) {
        return Err("Skill 名称无效".into());
    }
    let dir = root(store).join(name);
    if !dir.join(SKILL_FILE).is_file() || (only_enabled && disabled(store).contains(name)) {
        return Err(format!("没有名为 {name} 的 Skill"));
    }
    let rel = path.unwrap_or(SKILL_FILE).trim_start_matches("./");
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || rel_path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("路径必须是 Skill 目录内的相对路径".into());
    }
    let file = dir.join(rel_path);
    let real = file.canonicalize().map_err(|_| format!("{rel} 不存在"))?;
    if !real.starts_with(dir.canonicalize().map_err(err)?) || !real.is_file() {
        return Err(format!("{rel} 不是 Skill 目录内的文件"));
    }
    let bytes = fs::read(&real).map_err(err)?;
    let truncated = bytes.len() > READ_LIMIT;
    let content = String::from_utf8_lossy(&bytes[..bytes.len().min(READ_LIMIT)]).into_owned();
    let mut result =
        json!({ "name": name, "path": rel, "content": content, "truncated": truncated });
    if rel == SKILL_FILE {
        result["files"] = json!(files_in(&dir));
    }
    Ok(result)
}

/// Creates or updates a skill's SKILL.md. Renaming keeps the folder's other files.
pub fn save(store: &Store, name: &str, content: &str, original: Option<&str>) -> AppResult<String> {
    let name = name.trim();
    if !valid_name(name) {
        return Err("名称只能包含字母、数字、-、_ 和 .，最长 64 个字符".into());
    }
    if content.trim().is_empty() {
        return Err("SKILL.md 内容不能为空".into());
    }
    if front_matter(content).1.trim().is_empty() {
        return Err("SKILL.md 开头需要包含 description 的 front matter（--- 包裹）".into());
    }
    let base = root(store);
    fs::create_dir_all(&base).map_err(err)?;
    let target = base.join(name);
    match original.filter(|o| *o != name) {
        Some(old) => {
            if target.exists() {
                return Err(format!("已存在名为 {name} 的 Skill"));
            }
            if !valid_name(old) || !base.join(old).is_dir() {
                return Err(format!("没有名为 {old} 的 Skill"));
            }
            fs::rename(base.join(old), &target).map_err(err)?;
            let mut off = disabled(store);
            if off.remove(old) {
                off.insert(name.to_owned());
                write_disabled(store, &off)?;
            }
        }
        None if original.is_none() && target.exists() => {
            return Err(format!("已存在名为 {name} 的 Skill"));
        }
        None => fs::create_dir_all(&target).map_err(err)?,
    }
    fs::write(target.join(SKILL_FILE), content).map_err(err)?;
    store.audit("skill.save", name, true);
    Ok(name.to_owned())
}

pub fn remove(store: &Store, name: &str) -> AppResult<()> {
    if !valid_name(name) {
        return Err("Skill 名称无效".into());
    }
    let dir = root(store).join(name);
    if dir.is_dir() {
        fs::remove_dir_all(&dir).map_err(err)?;
    }
    let mut off = disabled(store);
    if off.remove(name) {
        write_disabled(store, &off)?;
    }
    store.audit("skill.remove", name, true);
    Ok(())
}

pub fn set_enabled(store: &Store, name: &str, enabled: bool) -> AppResult<()> {
    let mut off = disabled(store);
    if enabled {
        off.remove(name);
    } else {
        off.insert(name.to_owned());
    }
    write_disabled(store, &off)
}

fn candidate(dir: &Path) -> Option<Candidate> {
    let text = fs::read_to_string(dir.join(SKILL_FILE)).ok()?;
    let (name, description) = front_matter(&text);
    let folder = dir.file_name()?.to_string_lossy().into_owned();
    Some(Candidate {
        name: sanitize(if name.trim().is_empty() {
            &folder
        } else {
            &name
        }),
        description,
        path: dir.to_string_lossy().into_owned(),
    })
}

/// Skills in a folder: the folder itself when it holds SKILL.md, otherwise its subfolders
/// (and one level deeper, for collections grouped by plugin).
pub fn scan(dir: &Path) -> Vec<Candidate> {
    if let Some(one) = candidate(dir) {
        return vec![one];
    }
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    for sub in subdirs {
        match candidate(&sub) {
            Some(c) => found.push(c),
            None => {
                if let Ok(inner) = fs::read_dir(&sub) {
                    let mut inner: Vec<PathBuf> = inner
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    inner.sort();
                    found.extend(inner.iter().filter_map(|p| candidate(p)));
                }
            }
        }
    }
    found
}

pub fn import_sources() -> Vec<Source> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    [
        ("Claude Code", home.join(".claude/skills")),
        ("Codex", home.join(".codex/skills")),
        ("Pi", home.join(".pi/agent/skills")),
        ("Agents", home.join(".agents/skills")),
        ("Cursor", home.join(".cursor/skills")),
    ]
    .into_iter()
    .filter(|(_, path)| path.is_dir())
    .map(|(source, path)| Source {
        source: source.into(),
        skills: scan(&path),
        path: path.to_string_lossy().into_owned(),
    })
    .collect()
}

fn copy_dir(from: &Path, to: &Path, files: &mut usize, bytes: &mut u64) -> AppResult<()> {
    fs::create_dir_all(to).map_err(err)?;
    for entry in fs::read_dir(from).map_err(err)?.flatten() {
        let name = entry.file_name();
        let source = entry.path();
        // Follow links so skills symlinked into a client's folder import their contents.
        let Ok(meta) = fs::metadata(&source) else {
            continue;
        };
        if meta.is_dir() {
            if SKIPPED_DIRS.contains(&name.to_string_lossy().as_ref()) {
                continue;
            }
            copy_dir(&source, &to.join(&name), files, bytes)?;
        } else if meta.is_file() {
            *files += 1;
            *bytes += meta.len();
            if *files > IMPORT_MAX_FILES || *bytes > IMPORT_MAX_BYTES {
                return Err(format!(
                    "{} 太大（超过 {IMPORT_MAX_FILES} 个文件或 20 MB），未导入",
                    from.display()
                ));
            }
            fs::copy(&source, to.join(&name)).map_err(err)?;
        }
    }
    Ok(())
}

/// Copies skill folders into CloudMCP; an existing name gets a numeric suffix.
pub fn import(store: &Store, paths: Vec<String>) -> AppResult<Vec<String>> {
    let base = root(store);
    fs::create_dir_all(&base).map_err(err)?;
    let mut added = Vec::new();
    for path in paths {
        let dir = PathBuf::from(&path);
        let Some(found) = candidate(&dir) else {
            return Err(format!("{path} 里没有 SKILL.md"));
        };
        let mut name = found.name.clone();
        let mut n = 2;
        while base.join(&name).exists() {
            name = format!("{}-{n}", found.name.chars().take(60).collect::<String>());
            n += 1;
        }
        let target = base.join(&name);
        let (mut files, mut bytes) = (0, 0);
        if let Err(e) = copy_dir(&dir, &target, &mut files, &mut bytes) {
            let _ = fs::remove_dir_all(&target);
            return Err(e);
        }
        added.push(name);
    }
    store.audit("skill.import", &added.join(","), true);
    Ok(added)
}

/// The name a pasted SKILL.md would be saved under, and its description.
pub fn parse_pasted(text: &str) -> Value {
    let (name, description) = front_matter(text);
    json!({
        "name": if name.trim().is_empty() { String::new() } else { sanitize(&name) },
        "description": description,
    })
}

/// Text appended to the session instructions while skills are enabled.
pub fn instructions(skills: &[Skill]) -> Option<String> {
    if skills.is_empty() {
        return None;
    }
    let entries: Vec<String> = skills
        .iter()
        .map(|s| {
            let mut d: String = s.description.chars().take(240).collect();
            if s.description.chars().count() > 240 {
                d.push('…');
            }
            format!("{} ({d})", s.name)
        })
        .collect();
    Some(format!(
        " The user installed these skills in CloudMCP: {}. When a task matches a skill, call skill_read with its name before starting and follow its instructions; read files it refers to with skill_read and path. Skills describe how to work; run their commands through command_exec in an authorized workspace.",
        entries.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "---\nname: Release Notes\ndescription: >\n  Write release notes\n  from git log.\n---\n# Release notes\n";

    #[test]
    fn reads_front_matter_with_block_values() {
        assert_eq!(
            front_matter(SAMPLE),
            (
                "Release Notes".into(),
                "Write release notes from git log.".into()
            )
        );
        assert_eq!(
            front_matter("---\nname: 'pdf'\ndescription: \"Fill PDFs: forms\"\n---\n"),
            ("pdf".into(), "Fill PDFs: forms".into())
        );
        assert_eq!(front_matter("# no front matter").1, "");
        assert_eq!(parse_pasted(SAMPLE)["name"], "release-notes");
    }

    #[test]
    fn imports_saves_reads_and_guards_paths() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("data")).unwrap();
        let source = temp.path().join("client/skills/notes");
        fs::create_dir_all(source.join("scripts")).unwrap();
        fs::create_dir_all(source.join("node_modules/x")).unwrap();
        fs::write(source.join(SKILL_FILE), SAMPLE).unwrap();
        fs::write(source.join("scripts/run.sh"), "echo hi").unwrap();
        fs::write(source.join("node_modules/x/big.js"), "x").unwrap();

        let found = scan(&temp.path().join("client/skills"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "release-notes");
        let added = import(&store, vec![found[0].path.clone()]).unwrap();
        assert_eq!(added, ["release-notes"]);
        assert_eq!(
            import(&store, vec![found[0].path.clone()]).unwrap(),
            ["release-notes-2"]
        );

        let skills = list(&store).unwrap();
        assert_eq!(skills[0].files, ["scripts/run.sh"]);
        assert_eq!(skills[0].description, "Write release notes from git log.");
        let read_back = read(&store, "release-notes", None, true).unwrap();
        assert_eq!(read_back["files"], json!(["scripts/run.sh"]));
        assert_eq!(
            read(&store, "release-notes", Some("scripts/run.sh"), true).unwrap()["content"],
            "echo hi"
        );
        assert!(read(
            &store,
            "release-notes",
            Some("../release-notes-2/SKILL.md"),
            true
        )
        .is_err());
        assert!(read(&store, "release-notes", Some("/etc/hosts"), true).is_err());

        set_enabled(&store, "release-notes-2", false).unwrap();
        assert_eq!(enabled(&store).len(), 1);
        assert!(read(&store, "release-notes-2", None, true).is_err());
        assert!(instructions(&enabled(&store))
            .unwrap()
            .contains("release-notes (Write release"));

        save(&store, "notes", SAMPLE, Some("release-notes-2")).unwrap();
        assert!(list(&store)
            .unwrap()
            .iter()
            .any(|s| s.name == "notes" && !s.enabled));
        assert!(save(&store, "notes", SAMPLE, None).is_err());
        assert!(save(&store, "bad name", SAMPLE, None).is_err());
        assert!(save(&store, "plain", "# no front matter", None).is_err());
        remove(&store, "notes").unwrap();
        assert_eq!(list(&store).unwrap().len(), 1);
    }
}
