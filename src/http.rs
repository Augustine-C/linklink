use crate::demo::demo_dataset;
use crate::extractor::AppState;
use crate::graph::{build_graph, expand_graph_query};
use crate::import::ScanFilter;
use crate::llm::{ChatMessage, LlmClient};
use crate::model::{
    new_id, now_ms, IngestEvent, LiveEvent, Memory, MemoryKind, MemoryStatus, Message, PendingJob,
    Session,
};
use crate::redact::redact;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::convert::Infallible;
use std::path::Path as StdPath;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

#[derive(Embed)]
#[folder = "web/dist"]
struct WebAssets;

pub fn build_router(state: AppState) -> Router {
    let api = Router::new()
        .merge(crate::store::dream::routes())
        .route("/health", get(health))
        .route("/ingest", post(ingest))
        .route("/memories", get(list_memories).post(create_memory_api))
        .route("/memories/{id}", get(get_memory))
        .route("/history/query", post(query_history))
        .route("/sessions", get(list_sessions))
        .route("/sessions/{id}", get(get_session))
        .route("/projects", get(list_projects))
        .route("/graph", get(get_graph))
        .route("/graph/query", get(query_graph))
        .route("/settings", get(get_settings))
        .route("/settings/llm", put(update_llm_settings))
        .route("/settings/llm/test", post(test_llm_settings))
        .route("/settings/theme", get(get_theme).put(update_theme))
        .route("/update/status", get(update_status))
        .route("/update/check", post(update_check))
        .route("/update/prefs", put(update_prefs))
        .route("/update/install", post(update_install))
        .route("/update/proxy", get(get_proxy_settings).put(update_proxy_settings))
        .route("/update/proxy/test", post(test_proxy_settings))
        .route("/import/scan", get(import_scan))
        .route("/import/start", post(import_start))
        .route("/import/status", get(import_status))
        .route("/queue/progress", get(queue_progress))
        .route("/import/cancel", post(import_cancel))
        .route("/import/pick-path", post(import_pick_path))
        .route("/events", get(sse_events))
        .layer(middleware::from_fn_with_state(state.clone(), crate::store::dream::track));

    Router::new()
        .nest("/api", api)
        .fallback(static_handler)
        .layer(middleware::from_fn(localhost_guard))
        .layer(middleware::from_fn(log_slow_requests))
        .with_state(state)
}

fn graph_build_limit() -> &'static tokio::sync::Semaphore {
    static LIMIT: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    LIMIT.get_or_init(|| tokio::sync::Semaphore::new(2))
}

async fn log_slow_requests(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(req).await;
    let elapsed = started.elapsed();
    if elapsed > std::time::Duration::from_secs(1) && path != "/api/events" {
        crate::lifecycle::log_event(&format!(
            "慢请求 {} {} ms status={}",
            path,
            elapsed.as_millis(),
            response.status().as_u16()
        ));
    }
    response
}

async fn localhost_guard(req: Request, next: Next) -> Response {
    if let Some(host) = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()) {
        let host_only = if host.starts_with('[') {
            host.split(']').next().unwrap_or(host).trim_start_matches('[')
        } else {
            host.split(':').next().unwrap_or(host)
        };
        if !matches!(host_only, "127.0.0.1" | "localhost" | "::1") {
            return (StatusCode::FORBIDDEN, "Forbidden host").into_response();
        }
    }

    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let allowed = origin.starts_with("http://127.0.0.1")
            || origin.starts_with("http://localhost")
            || origin.starts_with("http://[::1]");
        if !allowed {
            return (StatusCode::FORBIDDEN, "Forbidden origin").into_response();
        }
    }

    if let Some(site) = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
    {
        if site.eq_ignore_ascii_case("cross-site") {
            return (StatusCode::FORBIDDEN, "Cross-site request blocked").into_response();
        }
    }

    next.run(req).await
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    // Watchdog and UI poll this endpoint. Serve cached counts so the probe never
    // waits on redb or a long write.
    let counts = state.store.cached_counts();
    let cfg = state.config.read().unwrap().clone();
    Json(serde_json::json!({
        "status": "ok",
        "name": "linklink",
        "version": env!("CARGO_PKG_VERSION"),
        "port": cfg.port,
        "search_mode": "bm25_jieba_graph",
        "semantic_mode": "local_tech_v1",
        "embedding": state.vectors.status(),
        "llm": {
            "base_url": cfg.llm.base_url,
            "model": cfg.llm.model,
            "api_key_masked": cfg.masked_api_key(),
            "max_tokens": cfg.llm.max_tokens,
            "configured": cfg.is_llm_configured(),
        },
        "counts": counts,
    }))
}


async fn get_settings(State(state): State<AppState>) -> impl IntoResponse {
    let cfg = state.config.read().unwrap().clone();
    Json(serde_json::json!({
        "host": cfg.host,
        "port": cfg.port,
        "data_dir": state.data_dir.to_string_lossy(),
        "llm": {
            "base_url": cfg.llm.base_url,
            "model": cfg.llm.model,
            "api_key_masked": cfg.masked_api_key(),
            "api_key_set": !cfg.llm.api_key.trim().is_empty(),
            "max_tokens": cfg.llm.max_tokens,
            "embedding_model": cfg.llm.embedding_model,
            "configured": cfg.is_llm_configured(),
        },
        "embedding": state.vectors.status(),
    }))
}

#[derive(Deserialize)]
struct UpdateLlmRequest {
    base_url: String,
    model: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    clear_api_key: Option<bool>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    embedding_model: Option<String>,
}

async fn update_llm_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateLlmRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let base_url = req.base_url.trim().to_string();
    let model = req.model.trim().to_string();
    if base_url.is_empty() || model.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "base_url 和 model 不能为空".to_string(),
        ));
    }

    let updated_cfg = {
        let mut cfg = state.config.write().unwrap();
        state.store.dream.interrupt();
        cfg.llm.base_url = base_url;
        cfg.llm.model = model;
        if req.clear_api_key.unwrap_or(false) {
            cfg.llm.api_key.clear();
        } else if let Some(key) = req.api_key {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                cfg.llm.api_key = trimmed.to_string();
            }
        }
        if let Some(mt) = req.max_tokens {
            cfg.llm.max_tokens = mt.clamp(256, 131072);
        }
        if let Some(embedding_model) = req.embedding_model {
            cfg.llm.embedding_model = embedding_model.trim().to_string();
        }
        state.store.check_provider(&cfg).map_err(|_|(StatusCode::INTERNAL_SERVER_ERROR,"无法更新整理授权".to_string()))?;
        cfg.clone()
    };

    updated_cfg
        .save(&state.data_dir)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    if updated_cfg.is_llm_configured() {
        let now = now_ms();
        if let Ok(jobs) = state.store.list_all_pending_jobs() {
            for job in jobs {
                if job.next_run_at > now + 5000 {
                    let updated = PendingJob {
                        next_run_at: now,
                        last_error: None,
                        ..job.clone()
                    };
                    let _ = state.store.reschedule_pending_job(&job, &updated);
                }
            }
        }
        state.worker_notify.notify_one();
    }

    state.vectors.apply_settings(&updated_cfg);
    {
        let vectors = state.vectors.clone();
        tokio::spawn(async move {
            vectors.probe_if_needed().await;
        });
    }
    let _ = state.events.send(LiveEvent::SettingsUpdated);

    Ok(Json(serde_json::json!({
        "ok": true,
        "llm": {
            "base_url": updated_cfg.llm.base_url,
            "model": updated_cfg.llm.model,
            "api_key_masked": updated_cfg.masked_api_key(),
            "api_key_set": !updated_cfg.llm.api_key.trim().is_empty(),
            "max_tokens": updated_cfg.llm.max_tokens,
            "embedding_model": updated_cfg.llm.embedding_model,
            "configured": updated_cfg.is_llm_configured(),
        },
        "embedding": state.vectors.status(),
    })))
}

#[derive(Default, Deserialize)]
struct TestLlmRequest {
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    max_tokens: Option<u32>,
    #[serde(default)]
    embedding_model: Option<String>,
}

fn resolve_test_llm(
    saved: &crate::config::LlmConfig,
    req: TestLlmRequest,
) -> Result<crate::config::LlmConfig, String> {
    let mut llm = saved.clone();
    if let Some(url) = req.base_url {
        llm.base_url = url.trim().to_string();
    }
    if let Some(model) = req.model {
        llm.model = model.trim().to_string();
    }
    if let Some(embedding_model) = req.embedding_model {
        llm.embedding_model = embedding_model.trim().to_string();
    }
    if llm.base_url.trim().is_empty() || llm.model.trim().is_empty() {
        return Err("base_url 和 model 不能为空".to_string());
    }
    let same_endpoint = llm.base_url.trim().trim_end_matches('/')
        == saved.base_url.trim().trim_end_matches('/');
    llm.api_key = match req.api_key.as_deref().map(str::trim) {
        Some(key) if !key.is_empty() => key.to_string(),
        _ if same_endpoint => saved.api_key.clone(),
        _ => String::new(),
    };
    if let Some(mt) = req.max_tokens {
        if !(256..=131072).contains(&mt) {
            return Err("Max Tokens 需为 256 到 131072 之间的整数".to_string());
        }
        llm.max_tokens = mt;
    }
    Ok(llm)
}

async fn test_llm_settings(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let saved = state.config.read().unwrap().llm.clone();
    let llm_cfg = if body.iter().all(|b| b.is_ascii_whitespace()) {
        saved
    } else {
        let is_json = headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                let mime = v.split(';').next().unwrap_or("").trim();
                mime.eq_ignore_ascii_case("application/json")
                    || (mime.starts_with("application/") && mime.ends_with("+json"))
            })
            .unwrap_or(false);
        if !is_json {
            return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "需要 application/json 请求").into_response();
        }
        let req: TestLlmRequest = match serde_json::from_slice(&body) {
            Ok(req) => req,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, format!("测试配置格式错误: {e}")).into_response();
            }
        };
        match resolve_test_llm(&saved, req) {
            Ok(cfg) => cfg,
            Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
        }
    };

    let model = llm_cfg.model.clone();
    let embedding_model = llm_cfg.embedding_model.trim().to_string();
    let max_tokens = llm_cfg.max_tokens;
    let key = llm_cfg.api_key.trim().to_string();
    let embed_cfg = {
        let mut cfg = state.config.read().unwrap().clone();
        cfg.llm = llm_cfg.clone();
        cfg.llm.embedding_model = embedding_model.clone();
        cfg
    };
    let embedding_result = if embedding_model.is_empty() {
        None
    } else {
        let started = std::time::Instant::now();
        Some(match crate::vectors::test_embedding(&embed_cfg).await {
            Ok(dims) => serde_json::json!({
                "ok": true,
                "dimensions": dims,
                "latency_ms": started.elapsed().as_millis() as u64,
                "message": format!("Embedding 正常 · 维度 {}", dims),
            }),
            Err(err) => serde_json::json!({
                "ok": false,
                "latency_ms": started.elapsed().as_millis() as u64,
                "message": format!("Embedding 失败 · {}", err),
            }),
        })
    };
    let start = std::time::Instant::now();
    let client = LlmClient::new(llm_cfg);
    let messages = vec![
        ChatMessage {
            role: "system".to_string(),
            content: "Reply with OK only.".to_string(),
        },
        ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        },
    ];
    match client.test_chat(messages).await {
        Ok(reply) => Json(serde_json::json!({
            "ok": true,
            "model": model,
            "max_tokens": max_tokens,
            "latency_ms": start.elapsed().as_millis() as u64,
            "message": format!("摘要模型正常 · {:.1}s", start.elapsed().as_secs_f64()),
            "embedding": embedding_result,
        })).into_response(),
        Err(err) => {
            let safe_err = if key.len() >= 4 && key != "not-needed" {
                err.replace(&key, "****")
            } else {
                err
            };
            Json(serde_json::json!({
                "ok": false,
                "model": model,
                "max_tokens": max_tokens,
                "latency_ms": start.elapsed().as_millis() as u64,
                "message": format!("摘要模型失败 · {}", safe_err),
                "embedding": embedding_result,
            })).into_response()
        }
    }
}

async fn queue_progress(State(state): State<AppState>) -> Response {
    let configured = state.config.read().unwrap().is_llm_configured();
    match state.store.queue_progress(configured) {
        Ok(progress) => {
            let mut value = serde_json::to_value(&progress).unwrap_or_default();
            let title = progress
                .current_session_id
                .as_deref()
                .and_then(|id| state.store.get_session(id).ok().flatten())
                .map(|s| s.title);
            value["current_title"] = serde_json::json!(title);
            let mut resp = Json(value).into_response();
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

fn infer_project(project: &str, cwd: &str) -> String {
    let p = project.trim();
    if !p.is_empty() {
        return p.to_string();
    }
    let c = cwd.trim();
    if c.is_empty() {
        return String::new();
    }
    StdPath::new(c)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

fn ensure_session(
    state: &AppState,
    session_id: &str,
    source: Option<&str>,
    project: &str,
    cwd: &str,
    title: &str,
) -> Result<Session, String> {
    let now = now_ms();
    let mut session = match state.store.get_session(session_id)? {
        Some(s) => s,
        None => Session {
            id: session_id.to_string(),
            source: source.unwrap_or("opencode").to_string(),
            external_id: Some(session_id.to_string()),
            project: infer_project(project, cwd),
            cwd: cwd.to_string(),
            title: title.to_string(),
            summary: String::new(),
            status: "active".to_string(),
            started_at: now,
            updated_at: now,
            ended_at: None,
            message_count: 0,
        },
    };
    if session.project.is_empty() {
        session.project = infer_project(project, cwd);
    }
    if session.cwd.is_empty() && !cwd.is_empty() {
        session.cwd = cwd.to_string();
    }
    if !title.trim().is_empty() {
        session.title = title.trim().to_string();
    }
    session.updated_at = now;
    state.store.upsert_session(&session)?;
    state.search.write().unwrap().upsert_session(session.clone());
    Ok(session)
}

async fn ingest(
    State(state): State<AppState>,
    Json(event): Json<IngestEvent>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let now = now_ms();
    match event {
        IngestEvent::SessionStart {
            session_id,
            source,
            project,
            cwd,
            title,
        } => {
            let s = ensure_session(&state, &session_id, source.as_deref(), &project, &cwd, &title)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            let _ = state.events.send(LiveEvent::SessionUpdated { id: s.id });
        }
        IngestEvent::SessionRename { session_id, title } => {
            if let Some(mut s) = state
                .store
                .get_session(&session_id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
            {
                s.title = title.trim().to_string();
                s.updated_at = now;
                state
                    .store
                    .upsert_session(&s)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                state.search.write().unwrap().upsert_session(s.clone());
                let _ = state.events.send(LiveEvent::SessionUpdated { id: s.id });
            }
        }
        IngestEvent::UserPrompt {
            session_id,
            content,
            message_id,
            project,
            cwd,
        } => {
            let cleaned = redact(content.trim());
            if cleaned.is_empty() {
                return Ok(Json(serde_json::json!({ "ok": true, "ignored": true })));
            }
            let mut s = ensure_session(&state, &session_id, None, &project, &cwd, "")
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            if s.title.is_empty() {
                s.title = cleaned.chars().take(40).collect();
            }
            let inserted = state
                .store
                .append_message(&Message {
                    id: new_id("msg"),
                    session_id: session_id.clone(),
                    role: "user".to_string(),
                    content: cleaned,
                    external_id: message_id,
                    created_at: now,
                })
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            if inserted {
                s.message_count = state
                    .store
                    .list_session_messages(&session_id)
                    .map(|v| v.len())
                    .unwrap_or(s.message_count + 1);
                s.updated_at = now;
                state
                    .store
                    .upsert_session(&s)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                state.search.write().unwrap().upsert_session(s.clone());
                let _ = state.events.send(LiveEvent::SessionUpdated { id: s.id });
            }
        }
        IngestEvent::AssistantText {
            session_id,
            content,
            message_id,
            project,
            cwd,
        } => {
            let cleaned = redact(content.trim());
            if cleaned.is_empty() {
                return Ok(Json(serde_json::json!({ "ok": true, "ignored": true })));
            }
            let mut s = ensure_session(&state, &session_id, None, &project, &cwd, "")
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            let inserted = state
                .store
                .append_message(&Message {
                    id: new_id("msg"),
                    session_id: session_id.clone(),
                    role: "assistant".to_string(),
                    content: cleaned,
                    external_id: message_id,
                    created_at: now,
                })
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
            if inserted {
                s.message_count = state
                    .store
                    .list_session_messages(&session_id)
                    .map(|v| v.len())
                    .unwrap_or(s.message_count + 1);
                s.updated_at = now;
                state
                    .store
                    .upsert_session(&s)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                state.search.write().unwrap().upsert_session(s.clone());
                let _ = state.events.send(LiveEvent::SessionUpdated { id: s.id });
            }
        }
        IngestEvent::TurnCompleted { session_id } => {
            let debounce = state.config.read().unwrap().extract_debounce_secs;
            schedule_extraction(&state, &session_id, debounce)?;
        }
        IngestEvent::SessionEnd { session_id } => {
            if let Some(mut s) = state
                .store
                .get_session(&session_id)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
            {
                s.status = "ended".to_string();
                s.ended_at = Some(now);
                s.updated_at = now;
                state
                    .store
                    .upsert_session(&s)
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
                state.search.write().unwrap().upsert_session(s.clone());
                let _ = state.events.send(LiveEvent::SessionUpdated { id: s.id });
            }
            schedule_extraction(&state, &session_id, 1)?;
        }
    }

    Ok(Json(serde_json::json!({ "ok": true })))
}

fn schedule_extraction(
    state: &AppState,
    session_id: &str,
    delay_secs: u64,
) -> Result<(), (StatusCode, String)> {
    let now = now_ms();
    let job = PendingJob {
        session_id: session_id.to_string(),
        scheduled_at: now,
        attempts: 0,
        next_run_at: now + (delay_secs as i64) * 1000,
        last_error: None,
        created_at: now, revision: 0,
    };
    state
        .store
        .upsert_pending_job(&job)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let pending = state
        .store
        .list_all_pending_jobs()
        .map(|v| v.len())
        .unwrap_or(0);
    let _ = state
        .events
        .send(LiveEvent::StatusUpdated { pending_jobs: pending });
    state.worker_notify.notify_one();
    Ok(())
}

#[derive(Deserialize)]
struct ListMemoriesQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    include_superseded: bool,
    #[serde(default)]
    include_hidden: bool,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    demo: bool,
}

#[derive(Serialize)]
struct MemoryItemResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    semantic: Option<crate::semantic::Match>,
    #[serde(flatten)]
    memory: Memory,
    score: f64,
}

async fn list_memories(
    State(state): State<AppState>,
    Query(params): Query<ListMemoriesQuery>,
) -> impl IntoResponse {
    let kind = params.kind.as_deref().and_then(MemoryKind::parse);
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let hits = if params.demo {
        demo_dataset().search.search_memories(
            &params.q,
            kind,
            params.project.as_deref(),
            params.include_superseded,
            limit,
        )
    } else {
        let vector = state.vectors.query(&params.q).await;
        let temp;
        let index = state.search.read().unwrap();
        let idx = if params.include_hidden {
            temp = crate::search::SearchIndex::rebuild(state.store.list_memories().unwrap_or_default(), vec![]);
            &temp
        } else { &*index };
        idx.rank_memories(
            &params.q,
            kind,
            params.project.as_deref(),
            params.include_superseded,
            limit,
            true,
            vector.as_ref(),
        )
    };
    let items: Vec<MemoryItemResponse> = hits
        .into_iter()
        .map(|h| MemoryItemResponse {
            semantic: h.semantic,
            memory: h.memory,
            score: h.score,
        })
        .collect();
    let insights = if params.demo { vec![] } else {
        state.store.dream_insights().unwrap_or_default().into_iter().filter(|i|
            params.project.as_ref().is_none_or(|p| *p == i.project)
            && kind.is_none_or(|k| i.evidence.iter().any(|e|e.kind==k))
            && (format!("{} {}",i.title,i.summary).to_lowercase().contains(&params.q.to_lowercase())
                || i.evidence.iter().any(|e|items.iter().any(|m|m.memory.id==e.memory_id)))
        ).take(limit).collect()
    };
    Json(serde_json::json!({ "items": items, "insights":insights, "demo": params.demo }))
}

#[derive(Deserialize)]
struct CreateMemoryRequest {
    kind: String,
    title: String,
    content: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    source_session_id: Option<String>,
}

async fn create_memory_api(
    State(state): State<AppState>,
    Json(req): Json<CreateMemoryRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let Some(kind) = MemoryKind::parse(&req.kind) else {
        return Err((
            StatusCode::BAD_REQUEST,
            "kind 必须是 preference/decision/convention/pitfall/todo".to_string(),
        ));
    };
    let title = redact(req.title.trim());
    let content = redact(req.content.trim());
    if title.is_empty() || content.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "title 和 content 不能为空".to_string()));
    }
    let now = now_ms();
    let mem = Memory {
        id: new_id("mem"),
        kind,
        title,
        content,
        project: req.project.trim().to_string(),
        tags: req
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .take(8)
            .collect(),
        status: MemoryStatus::Active,
        superseded_by: None,
        supersedes: None,
        source_session_id: req.source_session_id,
        created_at: now,
        updated_at: now,
        history: vec![],
    };
    state
        .store
        .upsert_memory(&mem)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.search.write().unwrap().upsert_memory(mem.clone());
    let _ = state
        .events
        .send(LiveEvent::MemoryUpdated { id: mem.id.clone() });
    Ok((StatusCode::CREATED, Json(mem)))
}

#[derive(Deserialize)]
struct DemoFlagQuery {
    #[serde(default)]
    demo: bool,
}

// Only annotate IDs already included by the existing detail endpoint.
fn related_evidence(mem: &Memory, related: &[Memory], vectors: &crate::vectors::Snapshot) -> serde_json::Value {
    use crate::semantic::Concepts;
    let source = Concepts::memory(mem);
    let hits: Vec<_> = related.iter()
        .filter(|m| !mem.project.is_empty() && mem.project == m.project)
        .filter_map(|m| {
            let hit = vectors.compare(mem,m).or_else(|| source.compare(&Concepts::memory(m)))?;
            Some(serde_json::json!({"source": mem.id, "target": m.id, "semantic": hit}))
        })
        .collect();
    serde_json::Value::Array(hits)
}

async fn get_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DemoFlagQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if q.demo || id.starts_with("demo_") {
        let ds = demo_dataset();
        let Some(mem) = ds.memories.iter().find(|m| m.id == id).cloned() else {
            return Err((StatusCode::NOT_FOUND, "未找到该演示记忆".to_string()));
        };
        let related = ds.search.related_memories(&mem, 6);
        let source_session = mem
            .source_session_id
            .as_deref()
            .and_then(|sid| ds.sessions.iter().find(|s| s.id == sid).cloned());
        return Ok(Json(serde_json::json!({
            "memory": mem,
            "related": related,
            "semantic_related": related_evidence(&mem, &related, &Default::default()),
            "source_session": source_session,
            "source_messages": [],
            "demo": true,
        })));
    }

    if id.starts_with("ins_") {
        let i = state.store.dream_insights().map_err(|e|(StatusCode::INTERNAL_SERVER_ERROR,e))?
            .into_iter().find(|i|i.id==id).ok_or((StatusCode::NOT_FOUND,"归纳已失效".to_owned()))?;
        return Ok(Json(serde_json::json!({"insight":i,"generated":true})));
    }
    let Some(mem) = state
        .store
        .get_memory(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
    else {
        return Err((StatusCode::NOT_FOUND, "未找到该记忆".to_string()));
    };

    let vectors = state.vectors.snapshot();
    let related = state.search.read().unwrap().related_with_vectors(&mem, 6, &vectors);
    let source_session = match &mem.source_session_id {
        Some(sid) => state.store.get_session(sid).ok().flatten(),
        None => None,
    };
    let source_messages = match &mem.source_session_id {
        Some(sid) => state.store.list_session_messages(sid).unwrap_or_default(),
        None => vec![],
    };

    Ok(Json(serde_json::json!({
        "memory": mem,
        "related": related,
        "semantic_related": related_evidence(&mem, &related, &vectors),
        "source_session": source_session,
        "source_messages": source_messages,
        "demo": false,
    })))
}

#[derive(Deserialize)]
struct ListSessionsQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    demo: bool,
}

async fn query_history(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(query): Json<crate::store::history::Query>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    use crate::store::history::Error;
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let slot = SLOTS.try_acquire().map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let text = query.embedding_text().map_err(|_| StatusCode::BAD_REQUEST)?;
    let vector = match text {
        Some(text) if headers.get("x-linklink-embed-query").is_some_and(|v| v == "1") => {
            state.vectors.history_query(&text).await
        }
        _ => None,
    };
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        query.execute(&state.store, vector.as_ref())
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .map(Json)
    .map_err(|err| match err {
        Error::Invalid => StatusCode::BAD_REQUEST,
        Error::NotFound => StatusCode::NOT_FOUND,
        Error::Database => StatusCode::INTERNAL_SERVER_ERROR,
    })
}

async fn list_sessions(
    State(state): State<AppState>,
    Query(params): Query<ListSessionsQuery>,
) -> impl IntoResponse {
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let hits = if params.demo {
        demo_dataset()
            .search
            .search_sessions(&params.q, params.project.as_deref(), limit)
    } else {
        let idx = state.search.read().unwrap();
        let excluded=state.store.filtered_sessions().unwrap_or_default();
        idx.search_sessions(&params.q, params.project.as_deref(), limit+excluded.len())
            .into_iter().filter_map(|mut hit| {
                if let Some(turns)=excluded.get(&hit.session.id) {
                    if crate::store::dream::folded(turns) && turns.iter().map(|t|t.ids.len()).sum::<usize>()>=hit.session.message_count { return None; }
                    let first=turns.iter().find(|t|!t.transient()).map(|t|t.preview.as_str()).unwrap_or("");
                    hit.session.title=first.to_owned();
                    hit.session.summary.clear();
                    if !first.to_lowercase().contains(&params.q.to_lowercase()) {return None}
                }
                Some(hit)
            }).take(limit).collect()
    };
    let items: Vec<serde_json::Value> = hits
        .into_iter()
        .map(|h| {
            serde_json::json!({
                "session": h.session,
                "score": h.score,
            })
        })
        .collect();
    Json(serde_json::json!({ "items": items, "demo": params.demo }))
}


async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<DemoFlagQuery>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    if q.demo || id.starts_with("demo_") {
        let ds = demo_dataset();
        let Some(session) = ds.sessions.iter().find(|s| s.id == id).cloned() else {
            return Err((StatusCode::NOT_FOUND, "未找到该演示会话".to_string()));
        };
        let memories: Vec<Memory> = ds
            .memories
            .iter()
            .filter(|m| m.source_session_id.as_deref() == Some(id.as_str()))
            .cloned()
            .collect();
        return Ok(Json(serde_json::json!({
            "session": session,
            "messages": [],
            "memories": memories,
            "demo": true,
        })));
    }

    let Some(session) = state
        .store
        .get_session(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
    else {
        return Err((StatusCode::NOT_FOUND, "未找到该会话".to_string()));
    };
    let messages = state
        .store
        .list_session_messages(&id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let memories: Vec<Memory> = state
        .store
        .list_memories()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.source_session_id.as_deref() == Some(id.as_str()))
        .collect();

    Ok(Json(serde_json::json!({
        "session": session,
        "messages": messages,
        "memories": memories,
        "demo": false,
    })))
}

async fn list_projects(
    State(state): State<AppState>,
    Query(q): Query<DemoFlagQuery>,
) -> impl IntoResponse {
    let mut set = HashSet::new();
    if q.demo {
        for m in &demo_dataset().memories {
            if !m.project.is_empty() {
                set.insert(m.project.clone());
            }
        }
    } else {
        if let Ok(mems) = state.store.list_memories() {
            for m in mems {
                if !m.project.is_empty() {
                    set.insert(m.project);
                }
            }
        }
        if let Ok(sessions) = state.store.list_sessions() {
            for s in sessions {
                if !s.project.is_empty() {
                    set.insert(s.project);
                }
            }
        }
    }
    let mut projects: Vec<String> = set.into_iter().collect();
    projects.sort();
    Json(serde_json::json!({ "projects": projects }))
}

#[derive(Deserialize)]
struct GraphParams {
    #[serde(default)]
    semantic_only: bool,
    #[serde(default)]
    project: Option<String>,
    #[serde(default = "default_true")]
    include_superseded: bool,
    #[serde(default)]
    demo: bool,
}

fn default_true() -> bool {
    true
}

async fn get_graph(
    State(state): State<AppState>,
    Query(params): Query<GraphParams>,
) -> impl IntoResponse {
    if params.demo {
        let g = build_graph(
            &demo_dataset().memories,
            params.project.as_deref(),
            params.include_superseded,
            true,
        );
        return Json(g.filter_semantic(params.semantic_only)).into_response();
    }
    let permit = graph_build_limit().acquire().await.ok();
    let built = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mems = state.store.visible_memories().unwrap_or_default();
        crate::graph::build_indexed_graph(
            &mems,
            params.project.as_deref(),
            params.include_superseded,
            false,
            &state.vectors.snapshot(),
        )
        .filter_semantic(params.semantic_only)
    })
    .await;
    match built {
        Ok(g) => Json(g).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "图谱计算失败").into_response(),
    }
}

#[derive(Deserialize)]
struct GraphQueryParams {
    #[serde(default)]
    semantic_only: bool,
    #[serde(default)]
    q: String,
    #[serde(default)]
    focus_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    demo: bool,
    #[serde(default)]
    hops: Option<u8>,
}

async fn query_graph(
    State(state): State<AppState>,
    Query(params): Query<GraphQueryParams>,
) -> impl IntoResponse {
    let max_hops = params.hops.unwrap_or(2).clamp(1, 3);
    if params.demo {
        let ds = demo_dataset();
        let g = build_graph(&ds.memories, params.project.as_deref(), true, true).filter_semantic(params.semantic_only);
        let res = expand_graph_query(
            &g,
            &ds.search,
            &params.q,
            params.focus_id.as_deref(),
            params.project.as_deref(),
            max_hops,
        );
        return Json(res).into_response();
    }
    let query = if params.focus_id.is_none() {
        state.vectors.query(&params.q).await
    } else { None };
    let permit = graph_build_limit().acquire().await.ok();
    let built = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mems = state.store.visible_memories().unwrap_or_default();
        let g = crate::graph::build_indexed_graph(
            &mems,
            params.project.as_deref(),
            true,
            false,
            &state.vectors.snapshot(),
        )
        .filter_semantic(params.semantic_only);
        let idx = state.search.read().unwrap();
        crate::graph::expand_indexed_query(
            &g,
            &idx,
            &params.q,
            params.focus_id.as_deref(),
            params.project.as_deref(),
            max_hops,
            query.as_ref(),
        )
    })
    .await;
    match built {
        Ok(res) => Json(res).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "查询计算失败").into_response(),
    }
}

#[derive(Deserialize)]
struct ImportScanQuery {
    #[serde(default)]
    since_days: Option<i64>,
    #[serde(default)]
    opencode_db_path: Option<String>,
    #[serde(default)]
    grok_home: Option<String>,
    #[serde(default)]
    codex_home: Option<String>,
    #[serde(default)]
    opencode_url: Option<String>,
}

async fn import_scan(
    State(state): State<AppState>,
    Query(q): Query<ImportScanQuery>,
) -> Result<Json<crate::import::ScanResult>, StatusCode> {
    let since_ms = q
        .since_days
        .filter(|&d| d > 0)
        .map(|d| now_ms() - d * 86_400_000);
    let filter = ScanFilter {
        since_ms,
        opencode_db_path: q.opencode_db_path.filter(|s| !s.trim().is_empty()),
        grok_home: q.grok_home.filter(|s| !s.trim().is_empty()),
        codex_home: q.codex_home.filter(|s| !s.trim().is_empty()),
        opencode_url: q.opencode_url.filter(|s| !s.trim().is_empty()),
    };
    let result = tokio::task::spawn_blocking(move || {
        state.import_manager.scan(&state.store, &filter, "all")
    }).await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct ImportStartRequest {
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    since_days: Option<i64>,
    #[serde(default)]
    opencode_db_path: Option<String>,
    #[serde(default)]
    grok_home: Option<String>,
    #[serde(default)]
    codex_home: Option<String>,
    #[serde(default)]
    opencode_url: Option<String>,
    #[serde(default)]
    generic_json: Option<String>,
}

async fn import_start(
    State(state): State<AppState>,
    Json(req): Json<ImportStartRequest>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let since_ms = req
        .since_days
        .filter(|&d| d > 0)
        .map(|d| now_ms() - d * 86_400_000);
    let filter = ScanFilter {
        since_ms,
        opencode_db_path: req.opencode_db_path.filter(|s| !s.trim().is_empty()),
        grok_home: req.grok_home.filter(|s| !s.trim().is_empty()),
        codex_home: req.codex_home.filter(|s| !s.trim().is_empty()),
        opencode_url: req.opencode_url.filter(|s| !s.trim().is_empty()),
    };
    let generic = req.generic_json.filter(|s| !s.trim().is_empty());
    if req.sources.is_empty() && generic.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "请至少选择一个来源或提供通用 JSON 数据".to_string(),
        ));
    }

    let run_id = state
        .import_manager
        .start_background_import(
            state.store.clone(),
            state.search.clone(),
            state.events.clone(),
            state.worker_notify.clone(),
            req.sources,
            filter,
            generic,
        )
        .map_err(|e| (StatusCode::CONFLICT, e))?;

    Ok(Json(serde_json::json!({ "ok": true, "run_id": run_id })))
}

async fn import_status(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.import_manager.status())
}

async fn import_cancel(State(state): State<AppState>) -> impl IntoResponse {
    let cancelled = state.import_manager.cancel();
    Json(serde_json::json!({ "ok": true, "cancelled": cancelled }))
}

#[derive(Deserialize)]
struct PickPathRequest {
    /// "codex", "grok_build" or "opencode"
    #[serde(default)]
    source: String,
}

/// Opens a native folder picker (Windows) so the user can point the importer at
/// a Codex / Grok Build / OpenCode data directory manually.
async fn import_pick_path(Json(req): Json<PickPathRequest>) -> impl IntoResponse {
    let source = req.source.clone();
    let picked = tokio::task::spawn_blocking(move || pick_folder_native(&source))
        .await
        .unwrap_or_else(|e| Err(format!("目录选择失败: {e}")));
    match picked {
        Ok(Some(path)) => Json(serde_json::json!({ "ok": true, "supported": true, "path": path })),
        Ok(None) => Json(serde_json::json!({ "ok": true, "supported": true, "path": null })),
        Err(msg) => Json(serde_json::json!({ "ok": false, "supported": false, "path": null, "error": msg })),
    }
}

#[cfg(windows)]
fn pick_folder_native(source: &str) -> Result<Option<String>, String> {
    let title = match source {
        "codex" => "选择 Codex 数据目录（.codex、sessions 或 archived_sessions）",
        "opencode" => "选择 OpenCode 数据目录（包含 opencode.db）或 opencode.db 所在的上级目录",
        _ => "选择 Grok Build 数据目录（.grok 或其中的 sessions 目录）",
    };
    let mut dlg = rfd::FileDialog::new().set_title(title);
    if source == "grok_build" {
        if let Some(home) = crate::import::paths::home_candidates().into_iter().next() {
            let g = home.join(".grok");
            dlg = dlg.set_directory(if g.is_dir() { g } else { home });
        }
    }
    Ok(dlg.pick_folder().map(|p| p.to_string_lossy().to_string()))
}

#[cfg(not(windows))]
fn pick_folder_native(_source: &str) -> Result<Option<String>, String> {
    Err("当前平台不支持原生目录选择，请直接输入路径".to_string())
}

async fn sse_events(
    State(state): State<AppState>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(ev) => serde_json::to_string(&ev)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn static_handler(req: Request) -> Response {
    let path = req.uri().path().trim_start_matches('/');
    let asset_path = if path.is_empty() { "index.html" } else { path };

    if let Some(file) = WebAssets::get(asset_path) {
        let mime = mime_guess::from_path(asset_path).first_or_octet_stream();
        let mut resp = Response::new(axum::body::Body::from(file.data.into_owned()));
        if let Ok(hv) = HeaderValue::from_str(mime.as_ref()) {
            resp.headers_mut().insert(header::CONTENT_TYPE, hv);
        }
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return resp;
    }

    if let Some(index) = WebAssets::get("index.html") {
        let mut resp = Response::new(axum::body::Body::from(index.data.into_owned()));
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        return resp;
    }

    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::import::ImportManager;
    use crate::search::SearchIndex;
    use crate::store::Store;
    use axum::body::{to_bytes, Body};
    use std::sync::{Arc, Mutex, RwLock};
    use tokio::sync::{broadcast, Notify};
    use tower::ServiceExt;

    fn test_state(dir: &std::path::Path, base_url: &str) -> AppState {
        let mut config = Config::default();
        config.llm.base_url = base_url.to_string();
        config.llm.model = "saved-model".into();
        config.llm.api_key = "saved-test-key".into();
        config.llm.max_tokens = 4096;
        config.save(dir).unwrap();
        let (events, _) = broadcast::channel(64);
        AppState {
            vectors: Arc::new(crate::vectors::Runtime::disabled()),
            config: Arc::new(RwLock::new(config)),
            data_dir: dir.to_path_buf(),
            store: Arc::new(Store::open(&dir.join("data.redb")).unwrap()),
            search: Arc::new(RwLock::new(SearchIndex::rebuild(vec![], vec![]))),
            events,
            worker_notify: Arc::new(Notify::new()),
            import_manager: Arc::new(ImportManager::new()),
            update_state: Arc::new(std::sync::RwLock::new(crate::updater::UpdateState::new(true, None))),
        }
    }

    type Captured = Arc<Mutex<Vec<(serde_json::Value, Option<String>)>>>;

    async fn mock_llm() -> (String, Captured, tokio::task::JoinHandle<()>) {
        let captured: Captured = Arc::new(Mutex::new(Vec::new()));
        let sink = captured.clone();
        let app = Router::new().route(
            "/v1/chat/completions",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<serde_json::Value>| {
                    let sink = sink.clone();
                    async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let fail = body["model"] == "missing-model";
                        sink.lock().unwrap().push((body, auth));
                        if fail {
                            (StatusCode::NOT_FOUND, "model not found").into_response()
                        } else {
                            (
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                "data: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n",
                            )
                                .into_response()
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{}/v1", addr), captured, handle)
    }

    async fn call(
        state: &AppState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, String) {
        let mut req = axum::http::Request::builder().method(method).uri(path);
        let body = match body {
            Some(value) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let response = build_router(state.clone())
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn semantic_search_respects_scope_and_never_contacts_llm() {
        let dir = tempfile::tempdir().unwrap();
        let (url, captured, handle) = mock_llm().await;
        let state = test_state(dir.path(), &url);
        let mut ids = Vec::new();
        for (project, title) in [("alpha", "端口被占用"), ("beta", "EADDRINUSE"),
                                 ("alpha", "address already in use")] {
            let body = serde_json::json!({
                "kind":"pitfall", "title": title, "content": title, "project":project
            });
            let (status, raw) = call(&state, "POST", "/api/memories", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED);
            let m: serde_json::Value = serde_json::from_str(&raw).unwrap();
            ids.push(m["id"].as_str().unwrap().to_owned());
        }
        let (_, health) = call(&state, "GET", "/api/health", None).await;
        let health: serde_json::Value = serde_json::from_str(&health).unwrap();
        assert_eq!(health["search_mode"], "bm25_jieba_graph");
        assert_eq!(health["embedding"]["state"], "disabled");
        assert_eq!(health["embedding"]["queries"], false);
        assert_eq!(health["embedding"]["relations"], false);
        let (_, list) = call(&state, "GET", "/api/memories?project=beta", None).await;
        let list: serde_json::Value = serde_json::from_str(&list).unwrap();
        let first = &list["items"][0];
        assert_eq!(first["id"], ids[1]);
        assert_eq!(first["content"], "EADDRINUSE");
        assert_eq!(first["score"], 0.0);
        assert!(first.get("semantic").is_none());
        for model in ["missing-model", ""] {
            state.config.write().unwrap().llm.model = model.into();
            let (_, body) = call(&state, "GET",
                "/api/memories?q=EADDRINUSE&project=alpha", None).await;
            let result: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(result["items"].as_array().unwrap().len(), 2);
            assert_eq!(result["items"][0]["semantic"]["status"], "inferred");
            assert!(!body.contains(&ids[1]));
        }
        let (_, detail) = call(&state, "GET", &format!("/api/memories/{}", ids[0]), None).await;
        let result: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(result["semantic_related"][0]["target"], ids[2]);
        assert!(!detail.contains(&ids[1]));
        let (_, graph) = call(&state, "GET",
            "/api/graph/query?semantic_only=true&project=alpha&q=EADDRINUSE", None).await;
        assert!(graph.contains(&ids[0]) && graph.contains(&ids[2]));
        assert!(!graph.contains(&ids[1]));
        assert!(captured.lock().unwrap().is_empty());
        handle.abort();
    }

    #[tokio::test]
    async fn connection_test_uses_unsaved_form_without_persisting() {
        let (saved_url, saved_calls, h1) = mock_llm().await;
        let (other_url, other_calls, h2) = mock_llm().await;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path(), &saved_url);
        let before = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();

        let (status, body) = call(
            &state,
            "POST",
            "/api/settings/llm/test",
            Some(serde_json::json!({
                "base_url": saved_url,
                "model": " form-model ",
                "api_key": "",
                "max_tokens": 1024
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let result: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["model"], "form-model");
        assert!(result["message"].as_str().unwrap().contains("摘要模型正常"));
        {
            let calls = saved_calls.lock().unwrap();
            assert_eq!(calls[0].0["model"], "form-model");
            assert_eq!(calls[0].0["max_tokens"], 1024);
            assert_eq!(calls[0].1.as_deref(), Some("Bearer saved-test-key"));
        }

        for key in ["", "new-test-key"] {
            let (status, body) = call(
                &state,
                "POST",
                "/api/settings/llm/test",
                Some(serde_json::json!({
                    "base_url": other_url,
                    "model": "other-model",
                    "api_key": key,
                    "max_tokens": 2048
                })),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(serde_json::from_str::<serde_json::Value>(&body).unwrap()["ok"], true);
        }
        {
            let calls = other_calls.lock().unwrap();
            assert_eq!(calls[0].0["model"], "other-model");
            assert_eq!(calls[0].0["max_tokens"], 2048);
            assert_eq!(calls[0].1, None);
            assert_eq!(calls[1].1.as_deref(), Some("Bearer new-test-key"));
        }

        let (_, body) = call(&state, "POST", "/api/settings/llm/test", None).await;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap()["model"],
            "saved-model"
        );
        assert_eq!(saved_calls.lock().unwrap()[1].0["model"], "saved-model");

        let (_, body) = call(
            &state,
            "POST",
            "/api/settings/llm/test",
            Some(serde_json::json!({"model": "missing-model"})),
        )
        .await;
        let result: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(result["ok"], false);
        assert!(result["message"].as_str().unwrap().contains("摘要模型失败"));

        let (status, _) = call(
            &state,
            "POST",
            "/api/settings/llm/test",
            Some(serde_json::json!({"model": " "})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        assert_eq!(state.config.read().unwrap().llm.model, "saved-model");
        assert_eq!(state.config.read().unwrap().llm.base_url, saved_url);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            before
        );
        h1.abort();
        h2.abort();
    }

    fn job(id: &str) -> PendingJob {
        PendingJob {
            session_id: id.into(),
            scheduled_at: 0,
            attempts: 0,
            next_run_at: 0,
            last_error: None,
            created_at: 0,
            revision: 0,
        }
    }

    #[tokio::test]
    async fn queue_progress_tracks_retries_failures_and_persistence() {
        use crate::store::JobResult;
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path(), "http://127.0.0.1:1/v1");
        let store = state.store.clone();
        assert_eq!(store.queue_progress(true).unwrap().status, "idle");

        for id in ["a", "b", "c"] {
            store.upsert_pending_job(&job(id)).unwrap();
        }
        store.upsert_pending_job(&job("a")).unwrap();
        assert_eq!(store.queue_progress(true).unwrap().total, 3);
        assert_eq!(store.queue_progress(false).unwrap().status, "unconfigured");

        let a = store.begin_pending_job("a").unwrap().unwrap();
        let (_, body) = call(&state, "GET", "/api/queue/progress", None).await;
        let p: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(p["in_flight"], 1);
        assert_eq!(p["remaining"], 3);
        store.finish_pending_job(&a, JobResult::Success).unwrap();

        let b = store.begin_pending_job("b").unwrap().unwrap();
        let retry = PendingJob {
            attempts: 1,
            next_run_at: now_ms() + 60_000,
            last_error: Some("temporary error".into()),
            ..b.clone()
        };
        store
            .finish_pending_job(
                &b,
                JobResult::Retry {
                    job: &retry,
                    error: "temporary error",
                },
            )
            .unwrap();
        let p = store.queue_progress(true).unwrap();
        assert_eq!((p.total, p.done, p.remaining, p.retrying), (3, 1, 2, 1));

        let b = store.begin_pending_job("b").unwrap().unwrap();
        store
            .finish_pending_job(&b, JobResult::Failed { error: "gave up" })
            .unwrap();

        // New content arriving during extraction must remain queued.
        let c = store.begin_pending_job("c").unwrap().unwrap();
        store.upsert_pending_job(&job("c")).unwrap();
        store.finish_pending_job(&c, JobResult::Success).unwrap();
        let p = store.queue_progress(true).unwrap();
        assert_eq!((p.total, p.done, p.failed, p.remaining), (3, 1, 1, 1));

        let c = store.begin_pending_job("c").unwrap().unwrap();
        store.finish_pending_job(&c, JobResult::Success).unwrap();
        let p = store.queue_progress(true).unwrap();
        assert_eq!((p.done, p.failed, p.remaining, p.in_flight), (2, 1, 0, 0));
        assert_eq!(p.status, "failed");

        drop(store);
        drop(state);
        let reopened = Store::open(&dir.path().join("data.redb")).unwrap();
        let p = reopened.queue_progress(true).unwrap();
        assert_eq!((p.total, p.done, p.failed), (3, 2, 1));

        reopened.upsert_pending_job(&job("d")).unwrap();
        let p = reopened.queue_progress(true).unwrap();
        assert_eq!((p.total, p.done, p.failed), (1, 0, 0));
        let d = reopened.begin_pending_job("d").unwrap().unwrap();
        reopened.finish_pending_job(&d, JobResult::Success).unwrap();
        assert_eq!(reopened.queue_progress(true).unwrap().status, "completed");
    }

    #[test]
    fn queue_progress_migrates_existing_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.redb");
        {
            let store = Store::open(&path).unwrap();
            for id in ["done", "pending"] {
                store
                    .upsert_session(&Session {
                        id: id.into(),
                        source: "json".into(),
                        external_id: None,
                        project: String::new(),
                        cwd: String::new(),
                        title: id.into(),
                        summary: String::new(),
                        status: "ended".into(),
                        started_at: 0,
                        updated_at: 0,
                        ended_at: None,
                        message_count: 0,
                    })
                    .unwrap();
            }
            store.upsert_pending_job(&job("pending")).unwrap();
        }
        {
            let db = redb::Database::create(&path).unwrap();
            let tx = db.begin_write().unwrap();
            let table: redb::TableDefinition<&str, &[u8]> =
                redb::TableDefinition::new("queue_progress");
            tx.delete_table(table).unwrap();
            {
                let jobs: redb::TableDefinition<&str, &[u8]> =
                    redb::TableDefinition::new("pending_jobs");
                let mut t = tx.open_table(jobs).unwrap();
                let legacy = serde_json::json!({
                    "session_id": "pending",
                    "scheduled_at": 0,
                    "attempts": 0,
                    "next_run_at": 0,
                    "last_error": null,
                    "created_at": 0
                });
                t.insert("pending", serde_json::to_vec(&legacy).unwrap().as_slice())
                    .unwrap();
            }
            tx.commit().unwrap();
        }
        let store = Store::open(&path).unwrap();
        let p = store.queue_progress(true).unwrap();
        assert_eq!((p.total, p.done, p.remaining), (2, 1, 1));
    }

    #[tokio::test]
    async fn health_stays_fast_while_graph_is_built() {
        let dir = tempfile::tempdir().unwrap();
        let state = test_state(dir.path(), "http://127.0.0.1:9");
        let now = now_ms();
        for i in 0..180 {
            let mem = Memory {
                id: format!("mem_{i}"),
                kind: MemoryKind::Decision,
                title: format!("端口冲突处理 {i}"),
                content: "服务启动时端口被占用，构建卡住，连接超时后使用指数退避。内存泄漏导致内存持续增长。".repeat(4),
                project: format!("p{}", i % 4),
                tags: vec!["端口".into(), format!("t{}", i % 6)],
                status: MemoryStatus::Active,
                superseded_by: None,
                supersedes: None,
                source_session_id: Some(format!("s{}", i % 20)),
                created_at: now,
                updated_at: now,
                history: vec![],
            };
            state.store.put_memory(&mem).unwrap();
        }
        state.store.refresh_counts_cache();
        let app = build_router(state);
        let graph_app = app.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let graph_task = tokio::spawn(async move {
            while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                let req = Request::builder().uri("/api/graph").body(Body::empty()).unwrap();
                let _ = graph_app.clone().oneshot(req).await;
            }
        });
        let mut samples = Vec::new();
        for _ in 0..30 {
            let started = std::time::Instant::now();
            let req = Request::builder().uri("/api/health").body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert!(resp.status().is_success());
            samples.push(started.elapsed().as_millis());
            let started = std::time::Instant::now();
            let req = Request::builder().uri("/api/queue/progress").body(Body::empty()).unwrap();
            let resp = app.clone().oneshot(req).await.unwrap();
            assert!(resp.status().is_success());
            samples.push(started.elapsed().as_millis());
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = graph_task.await;
        samples.sort();
        let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
        assert!(p95 < 200, "p95 {p95} ms samples {samples:?}");
    }
}

// UI theme preference mirrored from the WebView so the native window can use a
// matching background colour on the next launch (avoids a white flash in dark mode).
// Stored as two lines in <data_dir>/ui-theme: preference and resolved mode.
#[derive(Deserialize)]
struct ThemeRequest {
    theme: String,
    #[serde(default)]
    palette: Option<String>,
    #[serde(default)]
    resolved: Option<String>,
}

fn read_theme_file(data_dir: &StdPath) -> (String, String) {
    let raw = std::fs::read_to_string(data_dir.join("ui-theme")).unwrap_or_default();
    let mut lines = raw.lines().map(|l| l.trim().to_string());
    let pref = lines.next().unwrap_or_default();
    let resolved = lines.next().unwrap_or_default();
    let pref = if matches!(pref.as_str(), "light" | "dark" | "system") { pref } else { "light".to_string() };
    let resolved = if matches!(resolved.as_str(), "light" | "dark") { resolved } else { pref.clone() };
    let resolved = if resolved == "system" { "light".to_string() } else { resolved };
    (pref, resolved)
}

async fn get_theme(State(state): State<AppState>) -> impl IntoResponse {
    let (theme, resolved) = read_theme_file(&state.data_dir);
    let palette = std::fs::read_to_string(state.data_dir.join("ui-palette")).unwrap_or_default();
    let palette = palette.trim();
    Json(serde_json::json!({
        "theme": theme,
        "resolved": resolved,
        "palette": if matches!(palette, "a" | "b" | "c") { palette } else { "" }
    }))
}

async fn update_theme(
    State(state): State<AppState>,
    Json(req): Json<ThemeRequest>,
) -> impl IntoResponse {
    if !matches!(req.theme.as_str(), "light" | "dark" | "system") {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "theme 必须是 light / dark / system" })),
        )
            .into_response();
    }
    if let Some(palette) = req.palette.as_deref() {
        if !matches!(palette, "a" | "b" | "c") {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "palette 必须是 a / b / c" })),
            ).into_response();
        }
        let _ = std::fs::create_dir_all(&state.data_dir);
        if let Err(e) = std::fs::write(state.data_dir.join("ui-palette"), palette) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("保存配色失败: {e}") })),
            ).into_response();
        }
    }
    let resolved = match req.resolved.as_deref() {
        Some("dark") => "dark",
        Some("light") => "light",
        _ => {
            if req.theme == "dark" {
                "dark"
            } else {
                "light"
            }
        }
    };
    let _ = std::fs::create_dir_all(&state.data_dir);
    if let Err(e) = std::fs::write(
        state.data_dir.join("ui-theme"),
        format!("{}\n{}\n", req.theme, resolved),
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("保存主题失败: {e}") })),
        )
            .into_response();
    }
    Json(serde_json::json!({ "theme": req.theme, "resolved": resolved })).into_response()
}


#[derive(Deserialize)]
struct UpdateCheckQuery {
    #[serde(default)]
    force: Option<bool>,
}

#[derive(Deserialize)]
struct UpdatePrefsRequest {
    auto_check: bool,
}

async fn update_status(State(state): State<AppState>) -> impl IntoResponse {
    let s = state.update_state.read().unwrap().clone();
    Json(s)
}

async fn update_check(
    State(state): State<AppState>,
    Query(q): Query<UpdateCheckQuery>,
) -> impl IntoResponse {
    let force = q.force.unwrap_or(true);
    let s = crate::updater::check_for_updates(
        state.update_state.clone(),
        state.data_dir.clone(),
        force,
    )
    .await;
    Json(s)
}

async fn update_prefs(
    State(state): State<AppState>,
    Json(req): Json<UpdatePrefsRequest>,
) -> impl IntoResponse {
    {
        let mut cfg = state.config.write().unwrap();
        cfg.auto_check_updates = req.auto_check;
        if let Err(e) = cfg.save(&state.data_dir) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response();
        }
    }
    let mut s = state.update_state.write().unwrap();
    s.auto_check = req.auto_check;
    Json(s.clone()).into_response()
}

async fn update_install(State(state): State<AppState>) -> impl IntoResponse {
    {
        let s = state.update_state.read().unwrap();
        if s.asset_url.is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "当前没有可下载的新版本，请先检查更新" })),
            )
                .into_response();
        }
    }
    let us = state.update_state.clone();
    let cfg = state.config.clone();
    let dd = state.data_dir.clone();
    tokio::spawn(async move {
        let _ = crate::updater::download_and_install_update(us, cfg, dd).await;
    });
    let s = state.update_state.read().unwrap().clone();
    Json(s).into_response()
}

async fn get_proxy_settings(State(state): State<AppState>) -> impl IntoResponse {
    match crate::proxy::load_config(&state.data_dir) {
        Ok(cfg) => {
            let view = tokio::task::spawn_blocking(move || crate::proxy::public_view(&cfg))
                .await
                .unwrap_or_else(|_| serde_json::json!({ "error": "读取代理配置失败" }));
            Json(view).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

// axum rejects malformed JSON with details that may echo input; keep errors generic.
async fn update_proxy_settings(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    let Ok(req) = serde_json::from_slice::<crate::proxy::ProxyRequest>(&body) else {
        return (StatusCode::BAD_REQUEST, "代理设置请求格式无效").into_response();
    };
    let next = {
        let mut cfg = state.config.write().unwrap();
        let saved = match crate::proxy::load_config(&state.data_dir) {
            Ok(c) => c,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        };
        let next = match crate::proxy::merge_request(&saved, req) {
            Ok(c) => c,
            Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
        };
        let mut updated = cfg.clone();
        updated.proxy = next.clone();
        if let Err(e) = updated.save(&state.data_dir) {
            return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response();
        }
        *cfg = updated;
        next
    };
    let view = crate::proxy::public_view(&next);
    crate::lifecycle::log_event_in(
        &state.data_dir,
        &format!(
            "已保存更新代理设置：模式={:?} 当前代理={} 来源={} 系统证书库={}",
            next.mode,
            view["effective_proxy"].as_str().unwrap_or(""),
            view["source"].as_str().unwrap_or(""),
            next.use_system_certs
        ),
    );
    Json(view).into_response()
}

async fn test_proxy_settings(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> Response {
    let saved = match crate::proxy::load_config(&state.data_dir) {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    let cfg = if body.is_empty() {
        saved
    } else {
        let Ok(req) = serde_json::from_slice::<crate::proxy::ProxyRequest>(&body) else {
            return (StatusCode::BAD_REQUEST, "代理设置请求格式无效").into_response();
        };
        match crate::proxy::merge_request(&saved, req) {
            Ok(c) => c,
            Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
        }
    };
    Json(crate::proxy::test_connection(&cfg, &state.data_dir).await).into_response()
}
