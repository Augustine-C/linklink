//! Optional in-memory index of redacted transcript chunks. A daemon operator
//! must pin both the project and the literal loopback endpoint. Tool arguments
//! cannot enable indexing, redirect requests, or widen its scope.
use super::{digest, Provider, Query, Runtime};
use crate::{model::Message, redact::redact, store::Store};
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

#[derive(Default, Clone)]
pub(super) struct Index {
    provider: String,
    project: String,
    rows: HashMap<String, Arc<Vec<f32>>>,
}

impl Index {
    pub(super) fn available(&self, p: &Provider) -> bool {
        !self.rows.is_empty() && self.provider == p.fingerprint
    }
}

const CAP: usize = 2048;
const WIDTH: usize = 640;
const STEP: usize = 576;

fn chunks(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut rest = text;
    let mut pos = 0;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let current = pos;
        let chunk = if let Some((end, _)) = rest.char_indices().nth(WIDTH) {
            let slice = &rest[..end];
            rest = &rest[rest.char_indices().nth(STEP).unwrap().0..];
            pos += STEP;
            slice
        } else {
            std::mem::take(&mut rest)
        };
        Some((current, chunk))
    })
}

fn key(m: &Message, pos: usize, text: &str) -> String {
    digest(&(&m.session_id, &m.id, pos, text))
}

impl Query {
    pub fn message_match(&self, project: &str, m: &Message, min: f64) -> Option<(f64, usize)> {
        let index = self.history.as_ref()?;
        if project != index.project {
            return None;
        }
        let clean = redact(&m.content);
        chunks(&clean)
            .filter_map(|(pos, chunk)| {
                let v = index.rows.get(&key(m, pos, chunk))?;
                if v.len() != self.vector.len() {
                    return None;
                }
                let score = super::cosine(&self.vector, v);
                (score >= min).then_some((score, pos))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
    }
}

// Iterate by recently updated session and newest turn first. No database
// transaction is held across a model request.
fn collect(store: &Store, project: &str) -> Result<Vec<(String, String)>, String> {
    let mut pending = Vec::new();
    for s in store
        .list_sessions()?
        .into_iter()
        .filter(|s| s.project == project)
    {
        let messages = store.list_session_messages(&s.id)?;
        let turns = store.dream_turns(&s, &messages)?;
        let excluded = crate::store::dream::transient_ids(&turns);
        for m in messages.into_iter().rev() {
            if excluded.contains(m.id.as_str()) { continue; }
            if m.session_id != s.id || !matches!(m.role.as_str(), "user" | "assistant") {
                continue;
            }
            let clean = redact(&m.content);
            for (pos, chunk) in chunks(&clean) {
                if !chunk.trim().is_empty() {
                    pending.push((key(&m, pos, chunk), chunk.to_owned()));
                    if pending.len() == CAP {
                        return Ok(pending);
                    }
                }
            }
        }
    }
    Ok(pending)
}

fn pinned(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        matches!(u.host_str(), Some("127.0.0.1" | "[::1]"))
            && matches!(u.scheme(), "https" | "http")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    })
}

impl Runtime {
    pub(super) fn same_provider(&self, p: &Arc<Provider>) -> bool {
        self.provider()
            .is_some_and(|current| Arc::ptr_eq(&current, p))
            && self.usable.load(Ordering::SeqCst)
    }

    async fn refresh(&self, p: &Arc<Provider>, store: Arc<Store>, project: &str) -> bool {
        let scope = project.to_owned();
        let source = store.clone();
        let Ok(Ok(texts)) = tokio::task::spawn_blocking(move || collect(&source, &scope)).await
        else {
            return false;
        };
        let old = self.history.read().unwrap().clone();
        let mut next = Index {
            provider: p.fingerprint.clone(),
            project: project.to_owned(),
            ..Index::default()
        };
        for (id, _) in &texts {
            if old.provider == next.provider && old.project == project {
                if let Some(v) = old
                    .rows
                    .get(id)
                    .filter(|v| v.len() == p.dims.load(Ordering::SeqCst))
                {
                    next.rows.insert(id.clone(), v.clone());
                }
            }
        }
        let mut count = 0;
        for (id, text) in texts {
            if next.rows.contains_key(&id) {
                continue;
            }
            if !self.same_provider(p) {
                return false;
            }
            let _activity = store.dream.busy(false);
            let Some(v) = p.embed(&text).await else {
                return false;
            };
            if !self.same_provider(p) {
                return false;
            }
            next.rows.insert(id, Arc::new(v));
            count += 1;
            if count % super::BUDGET == 0 {
                *self.history.write().unwrap() = Arc::new(next.clone());
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        if !self.same_provider(p) {
            return false;
        }
        *self.history.write().unwrap() = Arc::new(next);
        true
    }
}

pub(super) fn spawn(
    rt: Arc<Runtime>,
    store: Arc<Store>,
    events: &tokio::sync::broadcast::Sender<crate::model::LiveEvent>,
) {
    let (Ok(url), Ok(project)) = (
        std::env::var("LINKLINK_HISTORY_LOCAL_URL"),
        std::env::var("LINKLINK_HISTORY_LOCAL_PROJECT"),
    ) else {
        return;
    };
    if !pinned(&url) || project.trim().is_empty() {
        return;
    }
    let mut updates = events.subscribe();
    tokio::spawn(async move {
        loop {
            let mut ready = false;
            if let Some(p) = rt
                .provider()
                .filter(|p| p.url == url.trim_end_matches('/') && rt.same_provider(p))
            {
                ready = rt.refresh(&p, store.clone(), &project).await;
            }
            if !ready {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
            let timer = tokio::time::sleep(Duration::from_secs(60));
            tokio::pin!(timer);
            loop {
                tokio::select! {
                    _=&mut timer=>break,
                    event=updates.recv()=>match event{
                        Ok(crate::model::LiveEvent::SessionUpdated{..})|Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>break,
                        Err(tokio::sync::broadcast::error::RecvError::Closed)=>return,
                        _=>{}
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemoryKind, MemoryStatus, Session};
    use serde_json::{json, Value};

    #[test]
    fn transcript_opt_in_rejects_non_loopback_or_redirectable_addresses() {
        for url in [
            "https://example.com/v1",
            "http://localhost/v1",
            "https://127.0.0.1.example.com",
            "http://127.0.0.1@evil.example",
            "https://127.0.0.1?key=a",
            "ftp://127.0.0.1",
        ] {
            assert!(!pinned(url), "{url}");
        }
        assert!(pinned("http://127.0.0.1:8888/v1"));
        assert!(pinned("http://[::1]/v1"));
    }

    #[tokio::test]
    async fn local_chunks_are_scoped_and_reused_without_exporting_metadata() {
        let (url, calls) = super::super::tests::mock().await;
        let rt = super::super::tests::runtime(&url, "ok", true, false);
        let p = rt.provider().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("test.redb")).unwrap());
        for (id, project, text) in [
            (
                "s",
                "alpha",
                "Reconcile with a fresh snapshot after reconnect",
            ),
            ("s:other", "beta", "FOREIGN"),
        ] {
            let session: Session = serde_json::from_value(
                json!({"id":id,"project":project,"started_at":1,"updated_at":2}),
            )
            .unwrap();
            store.upsert_session(&session).unwrap();
            let m = Message {
                id: "m".into(),
                session_id: id.into(),
                role: "assistant".into(),
                content: text.into(),
                external_id: None,
                created_at: 3,
            };
            store.append_message(&m).unwrap();
            store
                .append_message(&Message {
                    role: "system".into(),
                    content: "INTERNAL".into(),
                    created_at: 4,
                    ..m
                })
                .unwrap();
        }
        for _ in 0..2 {
            assert!(rt.refresh(&p, store.clone(), "alpha").await);
        }
        assert_eq!(calls.lock().unwrap().len(), 1);
        let q = rt.history_query("恢复网络后如何重新同步").await.unwrap();
        let search = |args: Value| {
            let request: crate::store::history::Query =
                serde_json::from_value(json!({"tool":"session_search","arguments":args})).unwrap();
            request.execute(&store, Some(&q)).unwrap()
        };
        let hit = search(json!({"query":"恢复网络后如何重新同步","kind":"unclassified"}));
        assert_eq!(hit["total_hits"], 1);
        assert_eq!(hit["items"][0]["match"], "embedding");
        assert_eq!(hit["items"][0]["field"], "message");
        let log = serde_json::to_string(&*calls.lock().unwrap()).unwrap();
        assert!(!log.contains("FOREIGN") && !log.contains("INTERNAL") && !log.contains("alpha"));
        let mut m = super::super::tests::mem("link", "掉线后补拉权威快照", "alpha");
        m.source_session_id = Some("s".into());
        m.kind = MemoryKind::Pitfall;
        m.tags = vec!["sync".into()];
        store.put_memory(&m).unwrap();
        super::super::Worker::load(&store)
            .step(&store, &rt)
            .await
            .unwrap();
        let q = rt.history_query("恢复网络后如何重新同步").await.unwrap();
        let req:crate::store::history::Query=serde_json::from_value(json!({"tool":"session_search","arguments":{"query":"恢复网络后如何重新同步","kind":"pitfall","tag":"sync"}})).unwrap();
        let result = req.execute(&store, Some(&q)).unwrap();
        assert_eq!(result["items"][1]["field"], "memory");
        assert_eq!(result["session_counts_by_kind"]["pitfall"], 1);
        m.status = MemoryStatus::Superseded;
        store.put_memory(&m).unwrap();
        assert_eq!(search(json!({"kind":"pitfall"}))["total_hits"], 0);
    }
}
