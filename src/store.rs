use crate::model::{Memory, MemoryStatus, Message, PendingJob, Session};
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::Path;

const SESSIONS: TableDefinition<&str, &[u8]> = TableDefinition::new("sessions");
const MESSAGES: TableDefinition<&str, &[u8]> = TableDefinition::new("messages");
const MEMORIES: TableDefinition<&str, &[u8]> = TableDefinition::new("memories");
const PENDING_JOBS: TableDefinition<&str, &[u8]> = TableDefinition::new("pending_jobs");
#[path = "queue.rs"]
mod queue;
#[path = "dream/mod.rs"]
pub mod dream;
#[path = "history.rs"]
pub mod history;
pub use queue::JobResult;

const IMPORTED_INDEX: TableDefinition<&str, &[u8]> = TableDefinition::new("imported_index");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedEntry {
    pub session_id: String,
    pub source: String,
    pub external_id: String,
    pub updated_at: i64,
    pub message_count: usize,
    pub imported_at: i64,
    #[serde(default)]
    pub fingerprint: Option<String>,
}

pub struct Store {
    pub dream: dream::Runtime,
    db: Database,
    queue_runtime: std::sync::Mutex<queue::QueueRuntime>,
    counts_cache: std::sync::RwLock<StoreCounts>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct StoreCounts {
    pub memories_active: usize,
    pub memories_superseded: usize,
    pub sessions: usize,
    pub pending_jobs: usize,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {e}"))?;
        }
        let db = Database::create(path).map_err(|e| format!("打开 redb 失败: {e}"))?;
        let tx = db.begin_write().map_err(|e| e.to_string())?;
        {
            let _ = tx.open_table(SESSIONS).map_err(|e| e.to_string())?;
            let _ = tx.open_table(MESSAGES).map_err(|e| e.to_string())?;
            let _ = tx.open_table(MEMORIES).map_err(|e| e.to_string())?;
            let _ = tx.open_table(PENDING_JOBS).map_err(|e| e.to_string())?;
            let _ = tx.open_table(IMPORTED_INDEX).map_err(|e| e.to_string())?;
            queue::migrate_progress(&tx)?;
            dream::init(&tx)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        let mut runtime = queue::QueueRuntime::default();
        {
            let tx = db.begin_read().map_err(|e| e.to_string())?;
            let table = tx.open_table(PENDING_JOBS).map_err(|e| e.to_string())?;
            for item in table.iter().map_err(|e| e.to_string())? {
                let (_, v) = item.map_err(|e| e.to_string())?;
                if let Ok(j) = serde_json::from_slice::<PendingJob>(v.value()) {
                    runtime.sequence = runtime.sequence.max(j.revision);
                }
            }
        }
        Ok(Self {
            db,
            dream: Default::default(),
            queue_runtime: std::sync::Mutex::new(runtime),
            counts_cache: std::sync::RwLock::new(StoreCounts::default()),
        })
    }

    pub fn import_key(source: &str, external_id: &str) -> String {
        format!("{}:{}", source.trim(), external_id.trim())
    }

    pub fn get_imported_entry(
        &self,
        source: &str,
        external_id: &str,
    ) -> Result<Option<ImportedEntry>, String> {
        let key = Self::import_key(source, external_id);
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(IMPORTED_INDEX).map_err(|e| e.to_string())?;
        match table.get(key.as_str()).map_err(|e| e.to_string())? {
            Some(v) => Ok(Some(
                serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
            )),
            None => Ok(None),
        }
    }

    pub fn put_imported_entry(&self, entry: &ImportedEntry) -> Result<(), String> {
        let key = Self::import_key(&entry.source, &entry.external_id);
        let bytes = serde_json::to_vec(entry).map_err(|e| e.to_string())?;
        let tx = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            let mut table = tx.open_table(IMPORTED_INDEX).map_err(|e| e.to_string())?;
            table
                .insert(key.as_str(), bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn upsert_session(&self, session: &Session) -> Result<(), String> {
        let bytes = serde_json::to_vec(session).map_err(|e| e.to_string())?;
        let tx = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            dream::check_project(&tx,session)?;
            let mut table = tx.open_table(SESSIONS).map_err(|e| e.to_string())?;
            table
                .insert(session.id.as_str(), bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn get_session(&self, id: &str) -> Result<Option<Session>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(SESSIONS).map_err(|e| e.to_string())?;
        match table.get(id).map_err(|e| e.to_string())? {
            Some(v) => Ok(Some(
                serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
            )),
            None => Ok(None),
        }
    }

    pub fn list_sessions(&self) -> Result<Vec<Session>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(SESSIONS).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in table.iter().map_err(|e| e.to_string())? {
            let (_, val) = item.map_err(|e| e.to_string())?;
            if let Ok(s) = serde_json::from_slice::<Session>(val.value()) {
                out.push(s);
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(out)
    }

    /// Synchronize only rows owned by the rollout adapter. A restored parent
    /// can insert a prefix, and an edited thread can drop a previous suffix.
    pub fn sync_rollout(&self, session: &str, messages: &[Message]) -> Result<usize, String> {
        let tx = self.db.begin_write().map_err(|e| e.to_string())?;
        let mut changed = 0;
        {
            let mut table = tx.open_table(MESSAGES).map_err(|e| e.to_string())?;
            let prefix = format!("{session}:");
            let mut existing = std::collections::HashSet::new();
            for row in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
                let (key, value) = row.map_err(|e| e.to_string())?;
                if !key.value().starts_with(&prefix) {
                    break;
                }
                let m: Message = serde_json::from_slice(value.value()).map_err(|e| e.to_string())?;
                if m.session_id == session && m.id.starts_with("msg_rollout_") {
                    existing.insert(key.value().to_owned());
                }
            }
            for msg in messages {
                let key = format!("{prefix}{:016}:{}", msg.created_at.max(0), msg.id);
                if existing.remove(&key) {
                    continue;
                }
                let bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
                table.insert(key.as_str(), bytes.as_slice()).map_err(|e| e.to_string())?;
                changed += 1;
            }
            for key in existing {
                table.remove(key.as_str()).map_err(|e| e.to_string())?;
                changed += 1;
            }
        }
        // Rollouts bypass append_message. Queue Quick in the same transaction.
        if changed > 0 {
            dream::dirty_session(&tx, session)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(changed)
    }

    pub fn append_message(&self, msg: &Message) -> Result<bool, String> {
        let existing = self.list_session_messages(&msg.session_id)?;
        if let Some(ext_id) = &msg.external_id {
            if !ext_id.is_empty()
                && existing
                    .iter()
                    .any(|m| m.role == msg.role && m.external_id.as_deref() == Some(ext_id.as_str()))
            {
                return Ok(false);
            }
        }
        if let Some(last) = existing.last() {
            if last.role == msg.role
                && last.content == msg.content
                && (msg.created_at - last.created_at).abs() < 3000
            {
                return Ok(false);
            }
        }

        let key = format!("{}:{:016}:{}", msg.session_id, msg.created_at.max(0), msg.id);
        let bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
        let tx = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            dream::dirty_session(&tx, &msg.session_id)?;
            let mut table = tx.open_table(MESSAGES).map_err(|e| e.to_string())?;
            table
                .insert(key.as_str(), bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn list_session_messages(&self, session_id: &str) -> Result<Vec<Message>, String> {
        let prefix = format!("{}:", session_id);
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(MESSAGES).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in table.range(prefix.as_str()..).map_err(|e| e.to_string())? {
            let (k, val) = item.map_err(|e| e.to_string())?;
            if !k.value().starts_with(&prefix) {
                break;
            }
            if let Ok(m) = serde_json::from_slice::<Message>(val.value()) {
                if m.session_id == session_id { out.push(m); }
            }
        }
        out.sort_by_key(|m| m.created_at);
        Ok(out)
    }

    pub fn put_memory(&self, mem: &Memory) -> Result<(), String> {
        self.upsert_memory(mem)
    }

    pub fn upsert_memory(&self, mem: &Memory) -> Result<(), String> {
        let bytes = serde_json::to_vec(mem).map_err(|e| e.to_string())?;
        let tx = self.db.begin_write().map_err(|e| e.to_string())?;
        {
            dream::dirty_memory(&tx, &mem.id)?;
            let mut table = tx.open_table(MEMORIES).map_err(|e| e.to_string())?;
            table
                .insert(mem.id.as_str(), bytes.as_slice())
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn get_memory(&self, id: &str) -> Result<Option<Memory>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(MEMORIES).map_err(|e| e.to_string())?;
        match table.get(id).map_err(|e| e.to_string())? {
            Some(v) => Ok(Some(
                serde_json::from_slice(v.value()).map_err(|e| e.to_string())?,
            )),
            None => Ok(None),
        }
    }

    pub fn list_memories(&self) -> Result<Vec<Memory>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(MEMORIES).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in table.iter().map_err(|e| e.to_string())? {
            let (_, val) = item.map_err(|e| e.to_string())?;
            if let Ok(m) = serde_json::from_slice::<Memory>(val.value()) {
                out.push(m);
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(out)
    }

    pub fn list_due_jobs(&self, now_ms: i64) -> Result<Vec<PendingJob>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(PENDING_JOBS).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in table.iter().map_err(|e| e.to_string())? {
            let (_, val) = item.map_err(|e| e.to_string())?;
            if let Ok(j) = serde_json::from_slice::<PendingJob>(val.value()) {
                if j.next_run_at <= now_ms {
                    out.push(j);
                }
            }
        }
        out.sort_by_key(|j| j.next_run_at);
        Ok(out)
    }

    pub fn list_all_pending_jobs(&self) -> Result<Vec<PendingJob>, String> {
        let tx = self.db.begin_read().map_err(|e| e.to_string())?;
        let table = tx.open_table(PENDING_JOBS).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for item in table.iter().map_err(|e| e.to_string())? {
            let (_, val) = item.map_err(|e| e.to_string())?;
            if let Ok(j) = serde_json::from_slice::<PendingJob>(val.value()) {
                out.push(j);
            }
        }
        Ok(out)
    }

    pub fn cached_counts(&self) -> StoreCounts {
        self.counts_cache.read().unwrap().clone()
    }

    pub fn refresh_counts_cache(&self) {
        if let Ok(counts) = self.counts() {
            *self.counts_cache.write().unwrap() = counts;
        }
    }

    pub fn counts(&self) -> Result<StoreCounts, String> {
        let mems = self.list_memories()?;
        let memories_active = mems
            .iter()
            .filter(|m| m.status == MemoryStatus::Active)
            .count();
        let memories_superseded = mems.len() - memories_active;
        let sessions = self.list_sessions()?.len();
        let pending_jobs = self.list_all_pending_jobs()?.len();
        Ok(StoreCounts {
            memories_active,
            memories_superseded,
            sessions,
            pending_jobs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_id, now_ms, MemoryKind};

    #[test]
    fn store_roundtrip_and_dedupe() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data.redb")).unwrap();

        let sid = "ses_test_1".to_string();
        let s = Session {
            id: sid.clone(),
            source: "opencode".into(),
            external_id: Some("ext_1".into()),
            project: "linklink".into(),
            cwd: "/tmp/linklink".into(),
            title: "测试会话".into(),
            summary: String::new(),
            status: "active".into(),
            started_at: now_ms(),
            updated_at: now_ms(),
            ended_at: None,
            message_count: 0,
        };
        store.upsert_session(&s).unwrap();
        assert_eq!(store.get_session(&sid).unwrap().unwrap().title, "测试会话");

        let m1 = Message {
            id: new_id("msg"),
            session_id: sid.clone(),
            role: "user".into(),
            content: "请用纯 Rust 实现".into(),
            external_id: Some("ext_1".into()),
            created_at: 1000,
        };
        assert!(store.append_message(&m1).unwrap());
        assert!(!store.append_message(&m1).unwrap());
        assert_eq!(store.list_session_messages(&sid).unwrap().len(), 1);

        let mem = Memory {
            id: new_id("mem"),
            kind: MemoryKind::Decision,
            title: "使用 redb".into(),
            content: "采用纯 Rust 的 redb 作为唯一存储".into(),
            project: "linklink".into(),
            tags: vec!["rust".into(), "redb".into()],
            status: MemoryStatus::Active,
            superseded_by: None,
            supersedes: None,
            source_session_id: Some(sid.clone()),
            created_at: now_ms(),
            updated_at: now_ms(),
            history: vec![],
        };
        store.upsert_memory(&mem).unwrap();
        assert_eq!(store.list_memories().unwrap().len(), 1);

        let entry = ImportedEntry {
            session_id: sid.clone(),
            source: "opencode".into(),
            external_id: "ext_1".into(),
            updated_at: 1000,
            message_count: 1,
            imported_at: now_ms(),
            fingerprint: None,
        };
        store.put_imported_entry(&entry).unwrap();
        let loaded = store.get_imported_entry("opencode", "ext_1").unwrap().unwrap();
        assert_eq!(loaded.session_id, sid);
    }
}

// Derived data only. Old databases acquire this table on first opt-in.
const VECTOR_CACHE: TableDefinition<&str, &[u8]> = TableDefinition::new("vector_cache_v1");

impl Store {
    pub(crate) fn cached_vectors(&self) -> Result<Vec<(String, Vec<u8>)>, redb::Error> {
        let tx = self.db.begin_write()?;
        let mut rows = Vec::new();
        {
            let table = tx.open_table(VECTOR_CACHE)?;
            for item in table.iter()? {
                let (key, value) = item?;
                rows.push((key.value().to_owned(), value.value().to_vec()));
            }
        }
        tx.commit()?;
        Ok(rows)
    }

    pub(crate) fn update_vectors(&self, changes: &[(String, Option<Vec<u8>>)]) -> Result<(), redb::Error> {
        let tx = self.db.begin_write()?;
        {
            let mut table = tx.open_table(VECTOR_CACHE)?;
            for (id, value) in changes {
                if let Some(bytes) = value {
                    table.insert(id.as_str(), bytes.as_slice())?;
                } else {
                    table.remove(id.as_str())?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}
