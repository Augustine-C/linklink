pub mod codex;
pub mod generic_json;
pub mod grok_build;
pub mod opencode;
pub mod grok_daemon;
pub mod paths;

use crate::model::{new_id, now_ms, LiveEvent, Message, PendingJob, Session};
use crate::redact::redact;
use crate::search::SearchIndex;
use crate::store::{ImportedEntry, Store};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::{broadcast, Notify};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScanFilter {
    pub since_ms: Option<i64>,
    pub opencode_db_path: Option<String>,
    pub codex_home: Option<String>,
    pub grok_home: Option<String>,
    pub opencode_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredSession {
    pub source: String,
    pub external_id: String,
    pub title: String,
    pub project: String,
    pub cwd: String,
    pub started_at: i64,
    pub updated_at: i64,
    pub message_count_hint: usize,
    pub locator: String,
    pub already_imported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedMessage {
    pub role: String,
    pub content: String,
    pub external_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedSession {
    pub source: String,
    pub external_id: String,
    pub project: String,
    pub cwd: String,
    pub title: String,
    pub started_at: i64,
    pub updated_at: i64,
    pub messages: Vec<NormalizedMessage>,
}

pub trait SessionAdapter: Send + Sync {
    fn source_id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn discover(&self, filter: &ScanFilter) -> Result<Vec<DiscoveredSession>, String>;
    fn read_session(&self, item: &DiscoveredSession) -> Result<NormalizedSession, String>;
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceScanSummary {
    pub source: String,
    pub display_name: String,
    pub available: bool,
    pub detected_path: Option<String>,
    pub total_found: usize,
    pub new_count: usize,
    pub already_imported_count: usize,
    pub note: Option<String>,
    pub preview: Vec<DiscoveredSession>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanResult {
    pub sources: Vec<SourceScanSummary>,
    pub total_new: usize,
    pub total_found: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportRunState {
    pub run_id: String,
    pub status: String,
    pub total: usize,
    pub processed: usize,
    pub imported: usize,
    pub skipped: usize,
    pub failed: usize,
    pub current_title: String,
    pub errors: Vec<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

impl Default for ImportRunState {
    fn default() -> Self {
        Self {
            run_id: String::new(),
            status: "idle".to_string(),
            total: 0,
            processed: 0,
            imported: 0,
            skipped: 0,
            failed: 0,
            current_title: String::new(),
            errors: vec![],
            started_at: None,
            finished_at: None,
        }
    }
}

pub struct ImportManager {
    state: RwLock<ImportRunState>,
    cancel_flag: AtomicBool,
}

impl ImportManager {
    pub fn new() -> Self {
        Self {
            state: RwLock::new(ImportRunState::default()),
            cancel_flag: AtomicBool::new(false),
        }
    }

    pub fn status(&self) -> ImportRunState {
        self.state.read().unwrap().clone()
    }

    pub fn cancel(&self) -> bool {
        let st = self.state.read().unwrap();
        if st.status == "running" {
            self.cancel_flag.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    pub fn scan(&self, store: &Store, filter: &ScanFilter, source: &str) -> ScanResult {
        let mut sources = Vec::new();
        if matches!(source, "all" | "opencode") {
            sources.push(Self::scan_opencode(store, filter));
        }
        if matches!(source, "all" | "grok_build") {
            sources.push(Self::scan_grok(store, filter));
        }
        if matches!(source, "all" | "codex") {
            let cx = codex::CodexAdapter::new(filter);
            sources.push(scan_one_adapter(
                &cx, store, filter, cx.detected_path(),
                Some("只读扫描 .codex 下的 sessions 和 archived_sessions。标记 [partial] 表示历史不完整。".into()),
            ));
        }
        let total_new = sources.iter().map(|s| s.new_count).sum();
        let total_found = sources.iter().map(|s| s.total_found).sum();
        ScanResult {
            sources,
            total_new,
            total_found,
        }
    }

    fn scan_opencode(store: &Store, filter: &ScanFilter) -> SourceScanSummary {
        let oc_adapter = opencode::OpenCodeAdapter::new(
            filter.opencode_db_path.as_ref().map(PathBuf::from),
            filter.opencode_url.clone(),
        );
        let oc_candidates = oc_adapter.candidate_db_paths();
        let oc_path = oc_adapter.find_existing_db();
        let oc_note = match &oc_path {
            Some(_) => "以只读方式扫描本地 opencode.db，不会修改原数据".to_string(),
            None => format!(
                "未检测到本地 opencode.db。已检查：{}。可点击「选择目录…」手动指定 opencode.db 或其目录",
                paths::display_list(&oc_candidates)
            ),
        };
        scan_one_adapter(
            &oc_adapter,
            store,
            filter,
            oc_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            Some(oc_note),
        )
    }

    fn scan_grok(store: &Store, filter: &ScanFilter) -> SourceScanSummary {
        let gb_adapter = grok_build::GrokBuildAdapter::new(
            filter.grok_home.as_ref().map(PathBuf::from),
        );

        let gb_det = gb_adapter.detect();
        let daemon_stats: Vec<grok_daemon::DaemonScan> = gb_det
            .daemon_roots
            .iter()
            .map(|d| grok_daemon::scan(d, None, "grok_build"))
            .collect();
        let daemon_with: usize = daemon_stats.iter().map(|d| d.sessions.len()).sum();
        let daemon_without: usize = daemon_stats.iter().map(|d| d.without_transcript).sum();
        let gb_found = gb_det.sessions_root.is_some() || !gb_det.daemon_roots.is_empty();
        let gb_note = if !gb_det.daemon_roots.is_empty() {
            let roots = paths::display_list(&gb_det.daemon_roots);
            let mut note = format!(
                "已找到 Grok Build 数据目录 {}：{} 个会话有转录可导入",
                roots, daemon_with
            );
            if daemon_without > 0 {
                note.push_str(&format!("，另有 {} 个会话暂无转录（跳过）", daemon_without));
            }
            if gb_det.sessions_root.is_some() {
                note.push_str("；同时扫描旧版 sessions 目录");
            }
            note.push_str("。只读访问，不会修改原数据");
            note
        } else if let Some(root) = &gb_det.sessions_root {
            let n = gb_adapter.discover(filter).map(|v| v.len()).unwrap_or(0);
            if n == 0 {
                format!(
                    "已找到 {}，但在当前时间范围内没有可导入的会话（会话目录应包含 updates.jsonl 或 chat_history.jsonl）",
                    root.display()
                )
            } else {
                "以只读方式扫描旧版 summary.json 与 updates.jsonl / chat_history.jsonl，不会修改原数据".to_string()
            }
        } else if let Some(home) = &gb_det.home_without_sessions {
            format!(
                "已找到 Grok Build 目录 {}，但其中还没有可导入的会话数据。已检查：{}",
                home.display(),
                paths::display_list(&gb_det.checked)
            )
        } else {
            format!(
                "未检测到 Grok Build 会话目录。已检查：{}。可点击「选择目录…」手动指定 .grok 或 agent-host-daemon 目录",
                paths::display_list(&gb_det.checked)
            )
        };
        let gb_detected = gb_det
            .daemon_roots
            .first()
            .or(gb_det.sessions_root.as_ref())
            .or(gb_det.home_without_sessions.as_ref())
            .map(|p| p.to_string_lossy().to_string());
        let _ = gb_found;
        scan_one_adapter(
            &gb_adapter,
            store,
            filter,
            gb_detected,
            Some(gb_note),
        )
    }

    pub fn ingest_normalized(
        store: &Store,
        search: &Arc<RwLock<SearchIndex>>,
        events: &broadcast::Sender<LiveEvent>,
        norm: NormalizedSession,
        discovery: Option<&DiscoveredSession>,
        job_delay_ms: i64,
        queue_extraction: bool,
    ) -> Result<bool, String> {
        if norm.messages.is_empty() {
            return Ok(false);
        }

        // Generic JSON can claim any source or message ID. Only a native
        // discovery snapshot may reconcile previously imported rollout rows.
        let fingerprint = discovery.filter(|item| item.source == "codex")
            .map(|item| item.locator.clone());
        let rollout = fingerprint.is_some();
        if let Some(existing) = store.get_imported_entry(&norm.source, &norm.external_id)? {
            let unchanged = if rollout {
                existing.fingerprint == fingerprint
            } else {
                existing.updated_at >= norm.updated_at && existing.message_count >= norm.messages.len()
            };
            if unchanged {
                return Ok(false);
            }
        }

        let now = now_ms();
        let session_id = format!(
            "imp_{}_{}",
            norm.source.replace(|c: char| !c.is_alphanumeric(), "_"),
            norm.external_id
                .chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .take(48)
                .collect::<String>()
        );

        let mut stored_count = 0usize;
        let mut batch = Vec::new();
        for (position, msg) in norm.messages.iter().enumerate() {
            let clean = redact(&msg.content);
            if clean.trim().is_empty() {
                continue;
            }
            let m = Message {
                id: if rollout {
                    use sha2::{Digest, Sha256};
                    let hash = Sha256::digest(format!("{session_id}:{:?}", msg.external_id));
                    format!("msg_rollout_{position:012}_{hash:x}")
                } else {
                    new_id("msg")
                },
                session_id: session_id.clone(),
                role: msg.role.clone(),
                content: clean,
                external_id: msg.external_id.clone(),
                created_at: msg.created_at,
            };
            if rollout {
                batch.push(m);
            } else if store.append_message(&m)? {
                stored_count += 1;
            }
        }

        if rollout {
            stored_count = store.sync_rollout(&session_id, &batch)?;
        }
        let total_msgs = store.list_session_messages(&session_id)?.len();
        let session = Session {
            id: session_id.clone(),
            source: norm.source.clone(),
            external_id: Some(norm.external_id.clone()),
            project: norm.project.clone(),
            cwd: norm.cwd.clone(),
            title: norm.title.clone(),
            summary: String::new(),
            status: "ended".to_string(),
            started_at: norm.started_at,
            updated_at: norm.updated_at,
            ended_at: Some(norm.updated_at),
            message_count: total_msgs,
        };
        store.upsert_session(&session)?;
        {
            let mut idx = search.write().unwrap();
            idx.upsert_session(session);
        }

        store.put_imported_entry(&ImportedEntry {
            session_id: session_id.clone(),
            source: norm.source,
            external_id: norm.external_id,
            updated_at: norm.updated_at,
            message_count: norm.messages.len(),
            imported_at: now,
            fingerprint,
        })?;

        if queue_extraction && stored_count > 0 {
            let job = PendingJob {
                session_id: session_id.clone(),
                scheduled_at: now,
                attempts: 0,
                next_run_at: now + job_delay_ms,
                last_error: None,
                created_at: now, revision: 0,
            };
            store.upsert_pending_job(&job)?;
        }

        let _ = events.send(LiveEvent::SessionUpdated { id: session_id });
        Ok(stored_count > 0)
    }

    pub fn start_background_import(
        self: &Arc<Self>,
        store: Arc<Store>,
        search: Arc<RwLock<SearchIndex>>,
        events: broadcast::Sender<LiveEvent>,
        worker_notify: Arc<Notify>,
        selected_sources: Vec<String>,
        filter: ScanFilter,
        generic_json_payload: Option<String>,
    ) -> Result<String, String> {
        {
            let st = self.state.read().unwrap();
            if st.status == "running" {
                return Err("当前已有正在进行的导入任务，请等待完成或先取消".to_string());
            }
        }

        let run_id = new_id("imp");
        self.cancel_flag.store(false, Ordering::SeqCst);
        {
            let mut st = self.state.write().unwrap();
            *st = ImportRunState {
                run_id: run_id.clone(),
                status: "running".to_string(),
                started_at: Some(now_ms()),
                ..Default::default()
            };
        }

        let mgr = Arc::clone(self);
        let rid = run_id.clone();

        tokio::spawn(async move {
            let _import_batch = store.begin_import_batch();
            let mut queue_items: Vec<(String, Option<DiscoveredSession>, Option<NormalizedSession>)> =
                Vec::new();

            if let Some(raw_json) = generic_json_payload {
                match generic_json::parse_generic_json(&raw_json) {
                    Ok(list) => {
                        for norm in list {
                            queue_items.push((norm.title.clone(), None, Some(norm)));
                        }
                    }
                    Err(e) => {
                        mgr.fail_run(&events, e);
                        return;
                    }
                }
            }

            let oc_adapter = opencode::OpenCodeAdapter::new(
                filter.opencode_db_path.as_ref().map(PathBuf::from),
                filter.opencode_url.clone(),
            );
            let gb_adapter = grok_build::GrokBuildAdapter::new(
                filter.grok_home.as_ref().map(PathBuf::from),
            );

            let cx = codex::CodexAdapter::new(&filter);
            for src in &selected_sources {
                let items = match src.as_str() {
                    "opencode" => oc_adapter.discover(&filter).unwrap_or_default(),
                    "codex" => match cx.discover(&filter) {
                        Ok(items) => items,
                        Err(e) => return mgr.fail_run(&events, e),
                    },
                    "grok_build" => gb_adapter.discover(&filter).unwrap_or_default(),
                    _ => vec![],
                };
                for item in items {
                    queue_items.push((item.title.clone(), Some(item), None));
                }
            }

            let total = queue_items.len();
            {
                let mut st = mgr.state.write().unwrap();
                st.total = total;
            }
            mgr.emit_progress(&events);

            let mut imported_index = 0i64;
            for (title, disc_opt, norm_opt) in queue_items {
                if mgr.cancel_flag.load(Ordering::SeqCst) {
                    let mut st = mgr.state.write().unwrap();
                    st.status = "cancelled".to_string();
                    st.finished_at = Some(now_ms());
                    drop(st);
                    mgr.emit_progress(&events);
                    return;
                }

                {
                    let mut st = mgr.state.write().unwrap();
                    st.current_title = title;
                }
                mgr.emit_progress(&events);

                let norm_res = if let Some(n) = norm_opt {
                    Ok(n)
                } else if let Some(disc) = disc_opt.as_ref() {
                    match disc.source.as_str() {
                        "opencode" => oc_adapter.read_session(disc),
                        "codex" => cx.read_session(disc),
                        "grok_build" => gb_adapter.read_session(disc),
                        _ => Err(format!("未知来源: {}", disc.source)),
                    }
                } else {
                    Err("空导入项".to_string())
                };

                match norm_res {
                    Ok(norm) => {
                        let delay_ms = 2_500 * imported_index;
                        match Self::ingest_normalized(
                            &store,
                            &search,
                            &events,
                            norm,
                            disc_opt.as_ref(),
                            delay_ms,
                            true,
                        ) {
                            Ok(true) => {
                                imported_index += 1;
                                let mut st = mgr.state.write().unwrap();
                                st.imported += 1;
                                st.processed += 1;
                            }
                            Ok(false) => {
                                let mut st = mgr.state.write().unwrap();
                                st.skipped += 1;
                                st.processed += 1;
                            }
                            Err(e) => {
                                let mut st = mgr.state.write().unwrap();
                                st.failed += 1;
                                st.processed += 1;
                                if st.errors.len() < 20 {
                                    st.errors.push(e);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let mut st = mgr.state.write().unwrap();
                        st.failed += 1;
                        st.processed += 1;
                        if st.errors.len() < 20 {
                            st.errors.push(e);
                        }
                    }
                }
                mgr.emit_progress(&events);
                tokio::task::yield_now().await;
            }

            {
                let mut st = mgr.state.write().unwrap();
                st.status = "completed".to_string();
                st.current_title.clear();
                st.finished_at = Some(now_ms());
            }
            mgr.emit_progress(&events);

            let pending = store
                .list_all_pending_jobs()
                .map(|v| v.len())
                .unwrap_or(0);
            let _ = events.send(LiveEvent::StatusUpdated {
                pending_jobs: pending,
            });
            worker_notify.notify_one();
            let _ = rid;
        });

        Ok(run_id)
    }

    fn fail_run(&self, events: &broadcast::Sender<LiveEvent>, err: String) {
        {
            let mut st = self.state.write().unwrap();
            st.status = "failed".to_string();
            st.errors.push(err);
            st.finished_at = Some(now_ms());
        }
        self.emit_progress(events);
    }

    fn emit_progress(&self, events: &broadcast::Sender<LiveEvent>) {
        let st = self.state.read().unwrap().clone();
        let _ = events.send(LiveEvent::ImportProgress {
            run_id: st.run_id,
            status: st.status,
            total: st.total,
            processed: st.processed,
            imported: st.imported,
            skipped: st.skipped,
            failed: st.failed,
            current_title: st.current_title,
        });
    }
}

fn scan_one_adapter(
    adapter: &dyn SessionAdapter,
    store: &Store,
    filter: &ScanFilter,
    detected_path: Option<String>,
    default_note: Option<String>,
) -> SourceScanSummary {
    match adapter.discover(filter) {
        Ok(mut items) => {
            let mut already = 0usize;
            for item in &mut items {
                if let Ok(Some(entry)) = store.get_imported_entry(&item.source, &item.external_id) {
                    let unchanged = if item.source == "codex" {
                        entry.fingerprint.as_ref() == Some(&item.locator)
                    } else {
                        entry.updated_at >= item.updated_at
                    };
                    if unchanged {
                        item.already_imported = true;
                        already += 1;
                    }
                }
            }
            let total = items.len();
            let new_count = total.saturating_sub(already);
            let preview = items.into_iter().take(8).collect();
            SourceScanSummary {
                source: adapter.source_id().to_string(),
                display_name: adapter.display_name().to_string(),
                available: detected_path.is_some() || total > 0,
                detected_path,
                total_found: total,
                new_count,
                already_imported_count: already,
                note: default_note,
                preview,
            }
        }
        Err(err) => SourceScanSummary {
            source: adapter.source_id().to_string(),
            display_name: adapter.display_name().to_string(),
            available: false,
            detected_path,
            total_found: 0,
            new_count: 0,
            already_imported_count: 0,
            note: Some(err),
            preview: vec![],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_pipeline_is_idempotent_and_redacts_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("data.redb")).unwrap();
        let search = Arc::new(RwLock::new(SearchIndex::rebuild(vec![], vec![])));
        let (events, _) = broadcast::channel(16);

        let norm = NormalizedSession {
            source: "grok_build".into(),
            external_id: "sess_abc".into(),
            project: "linklink".into(),
            cwd: "/workspace/repos/linklink".into(),
            title: "密钥测试".into(),
            started_at: 1000,
            updated_at: 2000,
            messages: vec![
                NormalizedMessage {
                    role: "user".into(),
                    content: "我的 token 是 ghp_1234567890abcdef1234567890abcdef1234".into(),
                    external_id: Some("m1".into()),
                    created_at: 1100,
                },
                NormalizedMessage {
                    role: "assistant".into(),
                    content: "已收到，请不要在日志中明文保存 token。".into(),
                    external_id: Some("m2".into()),
                    created_at: 1200,
                },
            ],
        };

        assert!(ImportManager::ingest_normalized(&store, &search, &events, norm.clone(), None, 0, true).unwrap());
        assert!(!ImportManager::ingest_normalized(&store, &search, &events, norm, None, 0, true).unwrap());

        let sessions = store.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].source, "grok_build");
        let msgs = store.list_session_messages(&sessions[0].id).unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(!msgs[0].content.contains("ghp_1234567890"));
    }
}