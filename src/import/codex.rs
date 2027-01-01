//! Codex CLI and desktop plain JSONL rollouts. Never read auth.json or history.jsonl.
use super::{
    paths, DiscoveredSession, NormalizedMessage, NormalizedSession, ScanFilter, SessionAdapter,
};
use crate::redact::redact;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub struct CodexAdapter {
    roots: Vec<PathBuf>,
    // Keep the same sanitized snapshot between discovery and import, even if
    // Codex archives a file or appends to it during the run.
    sessions: Mutex<BTreeMap<String, NormalizedSession>>,
}

impl CodexAdapter {
    pub fn new(filter: &ScanFilter) -> Self {
        let home = filter
            .codex_home
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(paths::clean_user_path)
            .or_else(|| paths::env_dir("CODEX_HOME"))
            .or_else(|| {
                paths::home_candidates()
                    .into_iter()
                    .next()
                    .map(|p| p.join(".codex"))
            });
        let mut roots = Vec::new();
        if let Some(home) = home {
            if matches!(
                home.file_name().and_then(|s| s.to_str()),
                Some("sessions" | "archived_sessions")
            ) {
                roots.push(home);
            } else {
                roots.extend([home.join("sessions"), home.join("archived_sessions")]);
            }
        }
        roots.retain(|p| p.is_dir() && !p.is_symlink());
        Self {
            roots,
            sessions: Default::default(),
        }
    }

    pub fn detected_path(&self) -> Option<String> {
        (!self.roots.is_empty()).then(|| paths::display_list(&self.roots))
    }
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| format!("Codex {}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let path = entry.path();
        if kind.is_dir() {
            collect(&path, files)?
        } else if kind.is_file()
            && entry.file_name().to_string_lossy().starts_with("rollout-")
            && path.extension().is_some_and(|s| s == "jsonl")
        {
            files.push(path)
        }
    }
    Ok(())
}

fn timestamp(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn clean(text: &str) -> String {
    static TOKEN: OnceLock<regex::Regex> = OnceLock::new();
    let re=TOKEN.get_or_init(||regex::Regex::new(
        r#"(?i)\b((?:openai_)?api[_-]?key|(?:access|refresh|id|auth)[_-]?token|password|client_secret)["']?\s*[:=]\s*("[^"\r\n]*"|'[^'\r\n]*'|[^\s,;}]+)"#
    ).unwrap());
    redact(&re.replace_all(text.trim(), "$1=[REDACTED]"))
}

fn injected(text: &str) -> bool {
    [
        "# AGENTS.md instructions",
        "<environment_context",
        "<user_instructions",
        "<instructions",
        "<permissions instructions",
        "<developer",
        "<system",
        "<skill>",
        "<turn_aborted",
        "<subagent_notification",
        "<collaboration_mode",
        "<app-context",
        "<local_shell",
        "<exec_command",
        "<command_output",
        "<tool_output",
        "<function_call_output",
        "<context_summary",
        "<image",
        "<remote_environment",
        "<user_shell_command",
        "<untrusted_text",
        "<thread_context",
        "<additional_context",
        "<ide_context",
        "<sandbox_mode>",
        "<persistent_instructions",
    ]
    .iter()
    .any(|p| text.trim_start().starts_with(p))
}

// Never descend into arbitrary payloads, reasoning summaries or tool outputs.
fn visible(row: &Value) -> Option<(&'static str, String, bool)> {
    let p = &row["payload"];
    if row["type"] == "event_msg" {
        let role = match p["type"].as_str()? {
            "user_message" => "user",
            "agent_message" => "assistant",
            _ => return None,
        };
        let text = p["message"].as_str()?;
        if role == "user" && injected(text) {
            return None;
        }
        return Some((role, clean(text), true));
    }
    let m = match row["type"].as_str()? {
        "response_item" if p["type"] == "message" => p,
        "message" => row, // unwrapped legacy ResponseItem
        _ => return None,
    };
    let (role, kind) = match m["role"].as_str()? {
        "user" => ("user", "input_text"),
        "assistant" => ("assistant", "output_text"),
        _ => return None,
    };
    let text = m["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == kind)
        .filter_map(|part| part["text"].as_str())
        .filter(|t| role != "user" || !injected(t))
        .collect::<Vec<_>>()
        .join("\n");
    Some((role, clean(&text), false))
}

#[derive(Clone)]
struct Turn {
    ordinal: Option<u64>,
    end: u64,
    msg: NormalizedMessage,
}

#[derive(serde::Deserialize, PartialEq)]
struct Base {
    thread_id: String,
    end_ordinal_exclusive: u64,
    end_byte_offset: Option<u64>,
}

struct Rollout {
    id: String,
    cwd: String,
    start: i64,
    base: Option<Base>,
    partial: bool,
    first: Option<u64>,
    last: Option<u64>,
    turns: Vec<Turn>,
}

// A reverted thread can have a distinct physical ID in the filename.
fn physical(path: &Path, id: &str) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("rollout-"))
        .and_then(|s| s.get(20..))
        .and_then(|s| s.strip_prefix(id))
        .and_then(|s| s.strip_prefix('_'))
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned()
}

fn parse(path: &Path) -> Result<Option<Rollout>, String> {
    let file = fs::File::open(path).map_err(|e| format!("Codex {}: {e}", path.display()))?;
    let mut data: Option<Rollout> = None;
    let mut end = 0;
    let mut clock = 0;
    let mut previous = None;
    let mut floor = 0;
    for line in BufReader::new(file).split(b'\n') {
        let bytes = line.map_err(|e| e.to_string())?;
        end += bytes.len() as u64 + 1;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(&bytes) else {
            if data.is_none() {
                return Ok(None);
            }
            continue;
        };
        let ordinal = row["ordinal"].as_u64();
        let payload = &row["payload"];
        let Some(r) = data.as_mut() else {
            let meta = match row["type"].as_str() {
                Some("session_meta") => payload,
                None => &row,
                _ => return Ok(None),
            };
            let Some(id) = meta["id"].as_str() else {
                return Ok(None);
            };
            if id.is_empty()
                || id.len() > 48
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            {
                return Ok(None);
            }
            let Some(start) =
                timestamp(&meta["timestamp"]).or_else(|| timestamp(&row["timestamp"]))
            else {
                return Ok(None);
            };
            clock = start;
            let base: Option<Base> = serde_json::from_value(meta["history_base"].clone()).ok();
            let partial = !meta["history_base"].is_null() && base.is_none();
            floor = meta["subagent_history_start_ordinal"].as_u64().unwrap_or(0);
            data = Some(Rollout {
                id: id.to_owned(),
                cwd: meta["cwd"].as_str().unwrap_or_default().to_owned(),
                start,
                base: base.filter(|_| floor == 0),
                partial,
                first: ordinal,
                last: ordinal,
                turns: vec![],
            });
            continue;
        };
        // Only line one owns the thread identity. Copied ancestor headers still
        // count as records, but must not override the ID, cwd, start or base.
        if let Some(n) = ordinal {
            if r.last.is_some_and(|last| n <= last) {
                continue;
            }
            if r.last.is_some_and(|last| n != last + 1) {
                r.partial = true
            }
            r.last = Some(n);
        }
        if ordinal.unwrap_or(0) < floor {
            continue;
        }
        if row["type"] == "turn_context" && r.cwd.is_empty() {
            r.cwd = payload["cwd"].as_str().unwrap_or_default().to_owned()
        }
        let Some((role, content, event)) = visible(&row) else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        // Pair UI/model mirrors in file order before sorting by message time.
        if previous == Some(!event)
            && r.turns
                .last()
                .is_some_and(|t| t.msg.role == role && t.msg.content == content)
        {
            previous = None;
            continue;
        }
        previous = Some(event);
        clock = timestamp(&row["timestamp"]).unwrap_or(clock + 1);
        let key = format!(
            "codex:{clock}:{role}:{:x}",
            Sha256::digest(content.as_bytes())
        );
        r.turns.push(Turn {
            ordinal,
            end,
            msg: NormalizedMessage {
                role: role.into(),
                content,
                external_id: Some(key),
                created_at: clock,
            },
        });
    }
    Ok(data)
}

type Index = BTreeMap<String, Rollout>;

// Follow physical references only within the scanned set. Never use the logical
// fork parent or a path from the JSON. Apply cutoffs before visible-turn counts.
fn resolve(index: &Index, key: &str) -> NormalizedSession {
    let root = &index[key];
    let mut r = root;
    let mut seen = HashSet::from([key]);
    let mut partial = root.partial;
    let mut turns: Vec<_> = root.turns.iter().collect();
    while let Some(base) = &r.base {
        let limit = base.end_ordinal_exclusive;
        if limit == 0 {
            break;
        }
        let Some(parent) = index.get(&base.thread_id) else {
            partial = true;
            break;
        };
        if !seen.insert(&base.thread_id)
            || parent.first.is_none_or(|n| n >= limit)
            || r.first.is_some_and(|n| n != limit)
        {
            partial = true;
            break;
        }
        partial |= parent.partial || parent.last.is_none_or(|last| last < limit - 1);
        for turn in &parent.turns {
            if turn.ordinal.is_none_or(|n| n >= limit) {
                continue;
            }
            if base.end_byte_offset.is_some_and(|offset| turn.end > offset) {
                partial = true;
                continue;
            }
            turns.push(turn);
        }
        r = parent;
    }
    turns.sort_by_key(|t| (t.msg.created_at, t.ordinal));
    let mut ids = HashSet::new();
    let messages: Vec<_> = turns
        .into_iter()
        .filter(|t| ids.insert(&t.msg.external_id))
        .map(|t| t.msg.clone())
        .collect();
    let mut title = if partial {
        "[partial] ".to_string()
    } else {
        String::new()
    };
    if let Some(m) = messages
        .iter()
        .find(|m| m.role == "user")
        .or(messages.first())
    {
        title.extend(
            m.content
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80),
        );
    }
    NormalizedSession {
        source: "codex".into(),
        external_id: root.id.clone(),
        cwd: root.cwd.clone(),
        project: root
            .cwd
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .into(),
        title,
        started_at: root.start,
        updated_at: messages
            .last()
            .map_or(root.start, |m| m.created_at.max(root.start)),
        messages,
    }
}

impl SessionAdapter for CodexAdapter {
    fn source_id(&self) -> &'static str {
        "codex"
    }
    fn display_name(&self) -> &'static str {
        "Codex"
    }
    fn discover(&self, filter: &ScanFilter) -> Result<Vec<DiscoveredSession>, String> {
        let mut index = Index::new();
        let mut current = BTreeMap::new();
        // Archived files are still valid parents. Prefer active snapshots.
        for dir in self.roots.iter().rev() {
            let mut files = Vec::new();
            collect(dir, &mut files)?;
            files.sort();
            for path in files {
                let Some(mut r) = parse(&path)? else { continue };
                let key = physical(&path, &r.id);
                current.insert(r.id.clone(), key.clone());
                if let Some(old) = index.remove(&key) {
                    if old.id == r.id && old.base == r.base {
                        r.last = r.last.max(old.last);
                        r.turns.extend(old.turns);
                    }
                }
                index.insert(key, r);
            }
        }
        let mut items = vec![];
        let mut cache = self.sessions.lock().unwrap();
        cache.clear();
        for (external_id, key) in current {
            let s = resolve(&index, &key);
            if s.external_id != external_id
                || s.messages.is_empty()
                || filter.since_ms.is_some_and(|t| s.updated_at < t)
            {
                continue;
            }
            items.push(DiscoveredSession {
                source: s.source.clone(),
                external_id: external_id.clone(),
                title: s.title.clone(),
                project: s.project.clone(),
                cwd: s.cwd.clone(),
                started_at: s.started_at,
                updated_at: s.updated_at,
                message_count_hint: s.messages.len(),
                locator: fingerprint(&s),
                already_imported: false,
            });
            cache.insert(external_id, s);
        }
        items.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        Ok(items)
    }
    fn read_session(&self, item: &DiscoveredSession) -> Result<NormalizedSession, String> {
        self.sessions
            .lock()
            .unwrap()
            .get(&item.external_id)
            .cloned()
            .ok_or_else(|| "请重新扫描 Codex 会话".into())
    }
}

fn fingerprint(s: &NormalizedSession) -> String {
    format!(
        "codex:{:x}",
        Sha256::digest(serde_json::to_vec(s).expect("normalized session"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{import::ImportManager, search::SearchIndex, store::Store};
    use std::sync::{Arc, RwLock};

    #[test]
    fn flat_archived_messages_and_time_filter() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("archived_sessions");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("rollout-old.jsonl"),r#"{"id":"old","timestamp":"2025-01-01T08:00:00+08:00","instructions":"hidden"}
{"type":"message","role":"user","content":[{"type":"input_text","text":"one"},{"type":"input_text","text":"two"}]}
{"type":"message","role":"system","content":[{"type":"input_text","text":"hidden"}]}
{"type":"message","role":"assistant","content":[{"type":"output_text","text":"reply"}]}"#).unwrap();
        let mut filter = ScanFilter {
            codex_home: Some(dir.display().to_string()),
            ..Default::default()
        };
        let adapter = CodexAdapter::new(&filter);
        let item = adapter.discover(&filter).unwrap().pop().unwrap();
        let s = adapter.read_session(&item).unwrap();
        assert_eq!(s.started_at, 1735689600000);
        assert_eq!(s.updated_at, s.started_at + 2);
        assert_eq!(s.messages.len(), 2);
        assert_eq!(s.messages[0].content, "one\ntwo");
        assert_eq!(s.messages[1].content, "reply");
        filter.since_ms = Some(s.updated_at + 1);
        assert!(adapter.discover(&filter).unwrap().is_empty());
        assert!(
            !clean(r#"{"refresh_token":"hidden","OPENAI_API_KEY":"hidden"}"#).contains("hidden")
        );
    }

    #[test]
    fn missing_parent_then_restored_and_edited() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sessions");
        fs::create_dir(&dir).unwrap();
        let path = dir.join("rollout-child.jsonl");
        let child = include_str!("../../tests/fixtures/codex-child.jsonl");
        fs::write(&path, child).unwrap();
        let filter = ScanFilter {
            codex_home: Some(dir.display().to_string()),
            ..Default::default()
        };
        let adapter = CodexAdapter::new(&filter);
        let store = Store::open(&temp.path().join("data.redb")).unwrap();
        let search = Arc::new(RwLock::new(SearchIndex::rebuild(vec![], vec![])));
        let (events, _) = tokio::sync::broadcast::channel(16);
        let ingest = |count, partial| {
            let items = adapter.discover(&filter).unwrap();
            let item = items.iter().find(|i| i.external_id == "child").unwrap();
            assert_eq!(item.project, "sample");
            assert_eq!(item.message_count_hint, count);
            assert_eq!(item.title.starts_with("[partial]"), partial);
            assert!(!item.title.contains("hidden"));
            let s = adapter.read_session(item).unwrap();
            assert!(s.messages.iter().all(|m| !m.content.contains("excluded")));
            ImportManager::ingest_normalized(&store, &search, &events, s, Some(item), 0, true)
                .unwrap()
        };
        assert!(ingest(1, true));
        assert!(!ingest(1, true));
        let parent = dir.join("rollout-2026-04-01T00-00-00-parent_physical.jsonl");
        fs::write(
            &parent,
            include_str!("../../tests/fixtures/codex-parent.jsonl"),
        )
        .unwrap();
        assert!(ingest(3, false));
        assert!(!ingest(3, false));
        use std::io::Write;
        // A later parent append is never part of the frozen child prefix.
        fs::OpenOptions::new().append(true).open(&parent).unwrap()
            .write_all(br#"{"ordinal":8,"timestamp":"2026-04-01T00:00:09Z","type":"event_msg","payload":{"type":"user_message","message":"excluded too"}}"#).unwrap();
        assert!(!ingest(3, false));
        fs::write(&path, child.replace("继续", "修改")).unwrap();
        assert!(ingest(3, false));
        let messages = store.list_session_messages("imp_codex_child").unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].content, "修改");
        let jobs = store.list_all_pending_jobs().unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].session_id, "imp_codex_child");
    }

    #[test]
    fn hidden_subagent_context_and_byte_boundary() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("sessions");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("rollout-child.jsonl");
        let parent = include_str!("../../tests/fixtures/codex-parent.jsonl");
        let child = include_str!("../../tests/fixtures/codex-child.jsonl");
        fs::write(
            dir.join("rollout-2026-04-01T00-00-00-parent_physical.jsonl"),
            parent,
        )
        .unwrap();
        let filter = ScanFilter {
            codex_home: Some(dir.display().to_string()),
            ..Default::default()
        };
        let adapter = CodexAdapter::new(&filter);
        let read = |text: &str| {
            fs::write(&file, text).unwrap();
            let items = adapter.discover(&filter).unwrap();
            let item = items.iter().find(|i| i.external_id == "child").unwrap();
            adapter.read_session(item).unwrap()
        };
        let cut = parent
            .split_inclusive('\n')
            .take(7)
            .map(str::len)
            .sum::<usize>();
        let bounded = child.replace(
            r#""end_ordinal_exclusive":7"#,
            &format!(r#""end_ordinal_exclusive":7,"end_byte_offset":{cut}"#),
        );
        let s = read(&bounded);
        assert_eq!(s.messages.len(), 3);
        assert!(!s.title.starts_with("[partial]"));
        let hidden = child.replace(
            r#""history_base""#,
            r#""subagent_history_start_ordinal":11,"history_base""#,
        );
        let s = read(&hidden);
        assert_eq!(s.messages.len(), 1);
        assert_eq!(s.messages[0].content, "继续");
        let s = read(&child.replace("physical", "child"));
        assert!(s.title.starts_with("[partial]"));
        assert_eq!(s.messages.len(), 1);
    }
}
