//! Derived, reversible data. Jobs and their input revisions share the source transaction.
use super::{Store, MEMORIES, SESSIONS};
use crate::{extractor::AppState, model::*, redact::redact};
use redb::{
    ReadTransaction, ReadableTable, ReadableTableMetadata, TableDefinition, WriteTransaction,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

mod api;
mod scheduler;
mod worker;
pub use api::{routes, track};
pub use scheduler::{spawn, Runtime};
type Result<T> = std::result::Result<T, String>;
type Table = TableDefinition<'static, &'static str, &'static [u8]>;
const QUALITY: Table = TableDefinition::new("turn_quality");
const INSIGHTS: Table = TableDefinition::new("insights");
const PROPOSALS: Table = TableDefinition::new("cleanup_proposals");
const JOBS: Table = TableDefinition::new("dream_jobs");
const STATE: Table = TableDefinition::new("dream_state");
const REPORTS: Table = TableDefinition::new("dream_reports");
const VERSION: &str = "dream-v1";

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn hash(v: impl Serialize) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(&v).unwrap()))
}
fn decode<T: DeserializeOwned>(b: &[u8]) -> Result<T> {
    serde_json::from_slice(b).map_err(err)
}
fn get<T: DeserializeOwned>(tx: &ReadTransaction, t: Table, key: &str) -> Result<Option<T>> {
    let tab = tx.open_table(t).map_err(err)?;
    let row = tab.get(key).map_err(err)?;
    row.map(|r| decode(r.value())).transpose()
}
fn all<T: DeserializeOwned>(tx: &ReadTransaction, t: Table) -> Result<Vec<T>> {
    tx.open_table(t)
        .map_err(err)?
        .iter()
        .map_err(err)?
        .map(|row| decode(row.map_err(err)?.1.value()))
        .collect()
}
fn current<T: DeserializeOwned>(tx: &WriteTransaction, t: Table, key: &str) -> Result<Option<T>> {
    let tab = tx.open_table(t).map_err(err)?;
    let row = tab.get(key).map_err(err)?;
    row.map(|r| decode(r.value())).transpose()
}
fn put(tx: &WriteTransaction, t: Table, key: &str, v: &impl Serialize) -> Result<()> {
    let b = serde_json::to_vec(v).map_err(err)?;
    tx.open_table(t)
        .map_err(err)?
        .insert(key, b.as_slice())
        .map_err(err)?;
    Ok(())
}
fn remove(tx: &WriteTransaction, t: Table, key: &str) -> Result<()> {
    tx.open_table(t).map_err(err)?.remove(key).map_err(err)?;
    Ok(())
}
#[derive(Default, Serialize, Deserialize, Clone)]
struct Job {
    key: String,
    stage: String,
    id: String,
    revision: String,
    tries: u8,
    due: i64,
}
fn enqueue(tx: &WriteTransaction, stage: &str, id: &str) -> Result<()> {
    let key = format!("{stage}:{id}");
    put(
        tx,
        JOBS,
        &key,
        &Job {
            key: key.clone(),
            id: id.into(),
            stage: stage.into(),
            revision: new_id("rev"),
            tries: 0,
            due: 0,
        },
    )
}
pub(super) fn check_project(tx: &WriteTransaction, s: &Session) -> Result<()> {
    if current::<Session>(tx, SESSIONS, &s.id)?.is_some_and(|old| old.project != s.project) {
        remove(tx, QUALITY, &s.id)?;
        dirty_session(tx, &s.id)?;
    }
    Ok(())
}
pub(super) fn dirty_session(tx: &WriteTransaction, id: &str) -> Result<()> {
    enqueue(tx, "quick", id)?;
    // A later reply can change the meaning of an earlier acknowledgement.
    remove(tx, JOBS, &format!("light:{id}"))
}
pub(super) fn dirty_memory(tx: &WriteTransaction, id: &str) -> Result<()> {
    enqueue(tx, "exact", id)?;
    enqueue(tx, "rem", id)?;
    enqueue(tx, "deep", id)
}
fn seed(tx: &WriteTransaction) -> Result<()> {
    for (t, is_session) in [(SESSIONS, true), (MEMORIES, false)] {
        let rows = tx.open_table(t).map_err(err)?;
        for row in rows.iter().map_err(err)? {
            let (k, _) = row.map_err(err)?;
            if is_session {
                dirty_session(tx, k.value())?
            } else {
                dirty_memory(tx, k.value())?
            }
        }
    }
    Ok(())
}
pub(super) fn init(tx: &WriteTransaction) -> Result<()> {
    for t in [QUALITY, INSIGHTS, PROPOSALS, JOBS, STATE, REPORTS] {
        tx.open_table(t).map_err(err)?;
    }
    if current::<String>(tx, STATE, "version")?.as_deref() != Some(VERSION) {
        seed(tx)?;
        put(tx, STATE, "version", &VERSION)?;
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, Default, Debug)]
pub struct Turn {
    pub id: String,
    pub ids: Vec<String>,
    pub quality: String,
    pub reason: String,
    pub method: String,
    pub revision: String,
    pub preview: String,
    pub session: String,
    pub project: String,
    pub confidence: Option<f32>,
}
impl Turn {
    pub fn transient(&self) -> bool {
        self.quality == "transient"
    }
}
pub fn quality(tx: &ReadTransaction, id: &str) -> Result<Vec<Turn>> {
    Ok(get(tx, QUALITY, id)?.unwrap_or_default())
}
pub fn transient_ids(turns: &[Turn]) -> HashSet<&str> {
    turns
        .iter()
        .filter(|t| t.transient())
        .flat_map(|t| t.ids.iter().map(String::as_str))
        .collect()
}
fn classify(q: &str, a: &str, standalone: bool) -> (&'static str, &'static str) {
    use regex::Regex;
    use std::sync::LazyLock;
    static PROTECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)项目|记住|以后|偏好|决定|选择|改用|不要|禁止|改成|统一|必须|约定|回滚|报错|失败|修复|解决|验证|待办|部署|方案|命令|上下文|刚才|上次|这个|之前|[a-z]+-\d+|[/\\{}_=]|\b(?:todo|error|require|must|always|never|prefer|fix|project|use instead)\b" ).unwrap()
    });
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:请问\s*)?(?:(?:单词\s*)?[a-z]{2,24}\s*(?:是什么意思|什么意思|怎么读|怎么翻译|的中文意思)|(?:翻译单词|查单词)\s*[a-z]{2,24}|what does [a-z]{2,24} mean)[？?。!！]*$").unwrap()
    });
    static SIMPLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:今天(?:是)?(?:星期几|几号)|现在几点|what time is it|[0-9]{1,6}\s*[+×*-]\s*[0-9]{1,6}\s*(?:等于多少|是多少)?)[?？。!！]*$").unwrap()
    });
    if PROTECT.is_match(q) || PROTECT.is_match(a) || q.contains('`') || a.contains('`') {
        return ("retain", "项目线索或明确约束");
    }
    if a.is_empty() || a.chars().count() > 400 {
        return ("uncertain", "需保留上下文");
    }
    if !standalone && (q.starts_with("这个") || q.starts_with("那个")) {
        return ("retain", "上下文确认");
    }
    if WORD.is_match(q) {
        return ("transient", "单词查询");
    }
    if SIMPLE.is_match(q) {
        return ("transient", "即时问答");
    }
    if standalone
        && matches!(
            q.trim_end_matches(['。', '!', '！']),
            "你好" | "谢谢" | "hi" | "hello" | "thanks"
        )
    {
        return ("transient", "独立寒暄");
    }
    if q.chars().count() < 8 || !q.ends_with(['?', '？']) {
        return ("retain", "短确认或陈述");
    }
    ("uncertain", "待判断")
}
fn group(s: &Session, msgs: &[Message], old: &[Turn]) -> Vec<Turn> {
    let mut groups: Vec<Vec<&Message>> = vec![];
    let prior: BTreeMap<&str, &Turn> = old.iter().map(|t| (t.id.as_str(), t)).collect();
    for m in msgs
        .iter()
        .filter(|m| m.session_id == s.id && matches!(m.role.as_str(), "user" | "assistant"))
    {
        if m.role == "user" || groups.is_empty() {
            groups.push(vec![])
        }
        groups.last_mut().unwrap().push(m);
    }
    groups
        .iter()
        .map(|g| {
            let first = g[0];
            let revision = hash((VERSION, &s.project, g));
            if let Some(&t) = prior
                .get(first.id.as_str())
                .filter(|t| t.method == "manual" || t.revision == revision && t.method == "model")
            {
                let mut t = (*t).clone();
                t.ids = g.iter().map(|m| m.id.clone()).collect();
                t.revision = revision;
                t.project = s.project.clone();
                return t;
            }
            let q = first.content.trim();
            let a = g[1..]
                .iter()
                .map(|m| m.content.as_str())
                .collect::<String>();
            let (quality, reason) = if first.role == "user" {
                classify(q, a.trim(), groups.len() == 1)
            } else {
                ("uncertain", "缺少提问")
            };
            Turn {
                id: first.id.clone(),
                ids: g.iter().map(|m| m.id.clone()).collect(),
                quality: quality.into(),
                reason: reason.into(),
                method: "rule".into(),
                revision,
                preview: redact(q).chars().take(100).collect(),
                session: s.id.clone(),
                project: s.project.clone(),
                confidence: None,
            }
        })
        .collect()
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Evidence {
    pub memory_id: String,
    pub session_id: String,
    pub quote: String,
    pub revision: String,
    pub kind: MemoryKind,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Insight {
    pub id: String,
    pub project: String,
    pub title: String,
    pub summary: String,
    pub category: String,
    pub evidence: Vec<Evidence>,
    pub generated_at: i64,
    pub model: String,
}
#[derive(Serialize, Deserialize, Clone)]
struct Proposal {
    id: String,
    target: String,
    title: String,
    project: String,
    revision: String,
    reason: String,
    related: Option<String>,
    peer_revision: Option<String>,
    status: String,
}
fn revision(m: &Memory) -> String {
    hash((
        &m.id,
        &m.project,
        &m.title,
        &m.content,
        m.kind,
        &m.tags,
        m.status,
        &m.source_session_id,
        m.updated_at,
    ))
}
fn valid(tx: &ReadTransaction, p: &Proposal) -> Result<bool> {
    for (id, rev) in std::iter::once((&p.target, &p.revision))
        .chain(p.related.iter().zip(p.peer_revision.iter()))
    {
        if !get::<Memory>(tx, MEMORIES, id)?.is_some_and(|m| revision(&m) == *rev) {
            return Ok(false);
        }
    }
    Ok(true)
}
pub fn hidden(tx: &ReadTransaction) -> Result<HashSet<String>> {
    let mut out = HashSet::new();
    for p in all::<Proposal>(tx, PROPOSALS)? {
        if p.status == "hidden"
            && get::<Memory>(tx, MEMORIES, &p.target)?.is_some_and(|m| revision(&m) == p.revision)
        {
            out.insert(p.target);
        }
    }
    Ok(out)
}
fn valid_insight(tx: &ReadTransaction, item: &Insight, hidden: &HashSet<String>) -> Result<bool> {
    for e in &item.evidence {
        if hidden.contains(&e.memory_id)
            || !get::<Memory>(tx, MEMORIES, &e.memory_id)?
                .is_some_and(|m| revision(&m) == e.revision)
            || !get::<Session>(tx, SESSIONS, &e.session_id)?
                .is_some_and(|s| s.project == item.project)
            || folded(&quality(tx, &e.session_id)?)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
pub fn insights(tx: &ReadTransaction) -> Result<Vec<Insight>> {
    let hidden = hidden(tx)?;
    let mut out = vec![];
    for item in all::<Insight>(tx, INSIGHTS)? {
        if valid_insight(tx, &item, &hidden)? {
            out.push(item)
        }
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.generated_at));
    Ok(out)
}
pub fn folded(t: &[Turn]) -> bool {
    !t.is_empty() && t.iter().all(Turn::transient)
}
impl Store {
    pub(crate) fn read(&self) -> Result<ReadTransaction> {
        self.db.begin_read().map_err(err)
    }
    fn change(&self, f: impl FnOnce(&WriteTransaction) -> Result<()>) -> Result<()> {
        let tx = self.db.begin_write().map_err(err)?;
        f(&tx)?;
        tx.commit().map_err(err)
    }
    pub fn dream_turns(&self, s: &Session, msgs: &[Message]) -> Result<Vec<Turn>> {
        Ok(group(s, msgs, &quality(&self.read()?, &s.id)?))
    }
    pub fn visible_memories(&self) -> Result<Vec<Memory>> {
        let tx = self.read()?;
        let ids = hidden(&tx)?;
        Ok(all::<Memory>(&tx, MEMORIES)?
            .into_iter()
            .filter(|m| !ids.contains(&m.id))
            .collect())
    }
    pub fn dream_insights(&self) -> Result<Vec<Insight>> {
        insights(&self.read()?)
    }
    pub fn filtered_sessions(&self) -> Result<BTreeMap<String, Vec<Turn>>> {
        Ok(all::<Vec<Turn>>(&self.read()?, QUALITY)?
            .into_iter()
            .filter(|t| t.iter().any(Turn::transient))
            .map(|t| (t[0].session.clone(), t))
            .collect())
    }
    pub fn check_provider(&self, cfg: &crate::config::Config) -> Result<()> {
        let mut opt = scheduler::settings(&self.read()?)?;
        if opt.memories && !opt.allowed(cfg) {
            opt.memories = false;
            opt.projects.clear();
            opt.provider = String::new();
            self.change(|tx| put(tx, STATE, "settings", &opt))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod benchmark;
