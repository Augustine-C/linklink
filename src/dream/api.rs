use super::*;
use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
    routing::get as route,
    Json, Router,
};
use scheduler::{progress, settings, Settings};
pub fn routes() -> Router<AppState> {
    Router::new().route("/dreaming", route(status).post(control))
}
pub async fn track(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path().trim_start_matches("/api");
    let active = matches!(
        path,
        "/ingest"
            | "/memories"
            | "/sessions"
            | "/history/query"
            | "/graph/query"
            | "/import/start"
            | "/settings/llm"
    ) || path.starts_with("/memories/")
        || path.starts_with("/sessions/");
    let _guard = active.then(|| state.store.dream.busy(true));
    next.run(req).await
}
type HttpResult = std::result::Result<Json<Value>, (StatusCode, String)>;
fn error(_: String) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, "整理数据不可用".into())
}
fn snapshot(state: &AppState) -> Result<Value> {
    let tx = state.store.read()?;
    let mut opt = settings(&tx)?;
    let cfg = state.config.read().unwrap().clone();
    let configured = cfg.is_llm_configured();
    if !opt.allowed(&cfg) {
        opt.memories = false;
        opt.projects.clear()
    }
    opt.provider = scheduler::provider(&cfg);
    let p = progress(&tx)?;
    let mut turns = all::<Vec<Turn>>(&tx, QUALITY)?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let processed = turns.len();
    turns.retain(|t| t.transient() || t.method == "manual");
    let mut proposals = vec![];
    let hidden_ids = hidden(&tx)?;
    for a in all::<Proposal>(&tx, PROPOSALS)? {
        if (a.status == "pending" && !hidden_ids.contains(&a.target) && valid(&tx, &a)?)
            || (a.status == "hidden" && hidden_ids.contains(&a.target))
        {
            let target = get::<Memory>(&tx, MEMORIES, &a.target)?;
            let peer = if let Some(id) = &a.related {
                get::<Memory>(&tx, MEMORIES, id)?
            } else {
                None
            };
            let mut value = json!(a);
            value["text"] = json!(target.map(|m| redact(&m.content)));
            value["peer"] = json!(peer.map(|m| redact(&m.content)));
            proposals.push(value);
        }
    }
    let jobs = all::<Job>(&tx, JOBS)?;
    let pending = jobs.len();
    let next_retry = jobs.iter().map(|j| j.due).filter(|t| *t > now_ms()).min();
    let mut reports = all::<Value>(&tx, REPORTS)?;
    reports.reverse();
    let limited = opt.memories
        && p.calls >= opt.budget
        && jobs
            .iter()
            .any(|j| matches!(j.stage.as_str(), "light" | "rem" | "deep"));
    let note = if p.paused {
        "已暂停".into()
    } else if limited {
        "模型预算已用完".into()
    } else {
        state.store.dream.note.lock().unwrap().clone()
    };
    let endpoint = reqwest::Url::parse(&cfg.llm.base_url)
        .ok()
        .map(|u| u.origin().ascii_serialization());
    Ok(json!({
        "settings":opt, "configured":configured, "endpoint":endpoint, "model":cfg.llm.model,
        "progress":p, "status":note, "pending":pending, "next_retry":next_retry,
        "turns":turns, "processed":processed, "insights":insights(&tx)?,
        "proposals":proposals, "reports":reports
    }))
}
async fn status(State(state): State<AppState>) -> HttpResult {
    tokio::task::spawn_blocking(move || snapshot(&state))
        .await
        .map_err(|_| error(String::new()))?
        .map(Json)
        .map_err(error)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    action: String,
    settings: Option<Settings>,
    id: Option<String>,
    session: Option<String>,
    revision: Option<String>,
}
async fn control(State(state): State<AppState>, Json(a): Json<Action>) -> HttpResult {
    let store = &state.store;
    let rt = &store.dream;
    let cfg = state.config.read().unwrap().clone();
    let id = a.id.as_deref().unwrap_or("");
    let bad = |s: String| (StatusCode::BAD_REQUEST, s);
    let action = a.action.as_str();
    if action == "preview" {
        return status(State(state)).await;
    }
    let mut changed = None;
    store
        .change(|tx| {
            match action {
                "settings" => {
                    let opt = a.settings.ok_or("缺少参数")?;
                    if opt.light < 1
                        || opt.rem <= opt.light
                        || opt.deep <= opt.rem
                        || opt.deep > 1440
                        || opt.budget > 1000
                        || opt.projects.iter().any(|p| p.trim().is_empty())
                        || !opt.memories && !opt.projects.is_empty()
                        || opt.memories && !opt.allowed(&cfg)
                    {
                        return Err("请检查阶段间隔、模型授权和项目范围".into());
                    }
                    let old = current::<Settings>(tx, STATE, "settings")?.unwrap_or_default();
                    if (old.memories, &old.projects, &old.provider)
                        != (opt.memories, &opt.projects, &opt.provider)
                    {
                        seed(tx)?
                    }
                    put(tx, STATE, "settings", &opt)?;
                }
                "pause" | "resume" | "run" | "cancel" => update_control(tx, action)?,
                "hide" | "ignore" | "restore" => {
                    let mut p = current::<Proposal>(tx, PROPOSALS, id)?.ok_or("建议已失效")?;
                    if !current::<Memory>(tx, MEMORIES, &p.target)?
                        .is_some_and(|m| revision(&m) == p.revision)
                    {
                        return Err("记忆已更新".into());
                    }
                    if action != "restore" {
                        if p.status != "pending" {
                            return Err("已处理".into());
                        }
                        if let Some(other) = &p.related {
                            if !current::<Memory>(tx, MEMORIES, other)?
                                .is_some_and(|m| Some(revision(&m)) == p.peer_revision)
                            {
                                return Err("相关记忆已变化".into());
                            }
                        }
                    } else if p.status != "hidden" {
                        return Err("未隐藏".into());
                    }
                    p.status = if action == "hide" {
                        "hidden"
                    } else {
                        "ignored"
                    }
                    .into();
                    put(tx, PROPOSALS, id, &p)?;
                    dirty_memory(tx, &p.target)?;
                    changed = Some(p.target);
                }
                "retain" | "transient" | "reset" => {
                    let sid = a.session.as_deref().ok_or("缺少会话")?;
                    let mut turns = current::<Vec<Turn>>(tx, QUALITY, sid)?.ok_or("找不到会话")?;
                    let t = turns
                        .iter_mut()
                        .find(|t| t.id == id && Some(&t.revision) == a.revision.as_ref())
                        .ok_or("轮次已变化")?;
                    t.quality = if action == "reset" {
                        "uncertain"
                    } else {
                        action
                    }
                    .into();
                    t.method = if action == "reset" { "rule" } else { "manual" }.into();
                    t.reason = "人工标记".into();
                    t.confidence = None;
                    put(tx, QUALITY, sid, &turns)?;
                    dirty_session(tx, sid)?;
                }
                _ => return Err("无效操作".into()),
            }
            Ok(())
        })
        .map_err(bad)?;
    rt.interrupt();
    if action == "run" {
        rt.manual.store(true, Ordering::SeqCst)
    }
    if let Some(id) = changed {
        let ids = hidden(&store.read().map_err(error)?).map_err(error)?;
        state.search.write().unwrap().hidden = ids;
        let _ = state.events.send(LiveEvent::MemoryUpdated { id });
    }
    if let Some(id) = a.session {
        let _ = state.events.send(LiveEvent::SessionUpdated { id });
    }
    rt.wake.notify_one();
    Ok(Json(json!({"ok":true})))
}
fn update_control(tx: &WriteTransaction, action: &str) -> Result<()> {
    scheduler::update(tx, |p| {
        p.paused = matches!(action, "pause" | "cancel");
        if action == "cancel" {
            p.idle = 0
        }
        Ok(())
    })
}
