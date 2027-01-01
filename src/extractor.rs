use crate::config::Config;
use crate::import::ImportManager;
use std::path::PathBuf;
use crate::llm::{ChatMessage, LlmClient};
use crate::model::{
    new_id, now_ms, LiveEvent, Memory, MemoryKind, MemoryRevision, MemoryStatus, PendingJob,
};
use crate::search::SearchIndex;
use crate::store::Store;
use serde::Deserialize;
use std::sync::{Arc, RwLock};
use tokio::sync::{broadcast, Notify};

#[derive(Clone)]
pub struct AppState {
    pub vectors: Arc<crate::vectors::Runtime>,
    pub config: Arc<RwLock<Config>>,
    pub data_dir: PathBuf,
    pub store: Arc<Store>,
    pub search: Arc<RwLock<SearchIndex>>,
    pub events: broadcast::Sender<LiveEvent>,
    pub worker_notify: Arc<Notify>,
    pub import_manager: Arc<ImportManager>,
    pub update_state: Arc<RwLock<crate::updater::UpdateState>>,
}

#[derive(Debug, Deserialize)]
struct ExtractionOutput {
    #[serde(default)]
    session_summary: String,
    #[serde(default)]
    operations: Vec<ExtractionOp>,
}

#[derive(Debug, Deserialize)]
struct ExtractionOp {
    action: String,
    #[serde(default)]
    target_id: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    tags: Vec<String>,
}

pub fn spawn_worker(state: AppState) {
    tokio::spawn(async move {
        loop {
            let now = now_ms();
            let due = state.store.list_due_jobs(now).unwrap_or_default();
            if due.is_empty() {
                state.vectors.extraction_busy.store(false, std::sync::atomic::Ordering::SeqCst);
                state.vectors.wake_relations();
                tokio::select! {
                    _ = state.worker_notify.notified() => {},
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {},
                }
                continue;
            }

            let cfg_snapshot = state.config.read().unwrap().clone();
            if !cfg_snapshot.is_llm_configured() {
                state.vectors.extraction_busy.store(false, std::sync::atomic::Ordering::SeqCst);
                // Defer jobs gently until user configures LLM in Settings
                for job in due {
                    let deferred = PendingJob {
                        next_run_at: now_ms() + 60_000,
                        last_error: Some("尚未配置 LLM API Key，请在界面「设置」中配置后自动继续".to_string()),
                        ..job.clone()
                    };
                    let _ = state.store.reschedule_pending_job(&job, &deferred);
                }
                tokio::select! {
                    _ = state.worker_notify.notified() => {},
                    _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => {},
                }
                continue;
            }

            state.vectors.extraction_busy.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut active_llm: Option<(crate::config::LlmConfig, LlmClient)> = None;

            for queued in due {
                // Pick up settings saved while this batch was running.
                let cfg = state.config.read().unwrap().clone();
                if !cfg.is_llm_configured() {
                    break;
                }
                let changed = match &active_llm {
                    Some((previous, _)) => {
                        previous.base_url != cfg.llm.base_url
                            || previous.model != cfg.llm.model
                            || previous.api_key != cfg.llm.api_key
                            || previous.max_tokens != cfg.llm.max_tokens
                    }
                    None => true,
                };
                if changed {
                    active_llm = Some((cfg.llm.clone(), LlmClient::new(cfg.llm)));
                }
                let Some((_, llm)) = active_llm.as_ref() else {
                    break;
                };

                let Ok(Some(job)) = state.store.get_pending_job(&queued.session_id) else {
                    continue;
                };
                if job.next_run_at > now_ms() {
                    continue;
                }
                let Ok(Some(job)) = state.store.begin_pending_job(&job.session_id) else {
                    continue;
                };
                let outcome = match process_job(&state, llm, &job).await {
                    Ok(()) => state.store.finish_pending_job(&job, crate::store::JobResult::Success),
                    Err(err) => {
                        let next_attempts = job.attempts + 1;
                        tracing::warn!(
                            "会话 {} 记忆抽取失败（第 {} 次）: {}",
                            job.session_id,
                            next_attempts,
                            err
                        );
                        if next_attempts >= 8 {
                            tracing::error!(
                                "会话 {} 记忆抽取连续失败 {} 次，放弃该任务",
                                job.session_id,
                                next_attempts
                            );
                            state.store.finish_pending_job(
                                &job,
                                crate::store::JobResult::Failed { error: &err },
                            )
                        } else {
                            let backoff_secs =
                                (10_i64 * (1_i64 << next_attempts.min(6))).min(600);
                            let updated = PendingJob {
                                attempts: next_attempts,
                                next_run_at: now_ms() + backoff_secs * 1000,
                                last_error: Some(err.clone()),
                                ..job.clone()
                            };
                            state.store.finish_pending_job(
                                &job,
                                crate::store::JobResult::Retry {
                                    job: &updated,
                                    error: &err,
                                },
                            )
                        }
                    }
                };
                if let Err(err) = outcome {
                    tracing::error!("更新会话 {} 的整理进度失败: {}", job.session_id, err);
                    state.store.clear_in_flight();
                }

                let pending = state
                    .store
                    .list_all_pending_jobs()
                    .map(|v| v.len())
                    .unwrap_or(0);
                let _ = state
                    .events
                    .send(LiveEvent::StatusUpdated { pending_jobs: pending });
            }
        }
    });
}

pub async fn process_job(
    state: &AppState,
    llm: &LlmClient,
    job: &PendingJob,
) -> Result<(), String> {
    let Some(mut session) = state.store.get_session(&job.session_id)? else {
        return Ok(());
    };
    let mut messages = state.store.list_session_messages(&job.session_id)?;
    let turns = state.store.dream_turns(&session, &messages)?;
    let excluded = crate::store::dream::transient_ids(&turns);
    messages.retain(|m| !excluded.contains(m.id.as_str()));
    if messages.is_empty() {
        return Ok(());
    }

    // Build compact transcript (recent up to 16 messages, bounded to ~8000 chars)
    let start_idx = messages.len().saturating_sub(16);
    let mut transcript = String::new();
    for m in &messages[start_idx..] {
        let role = if m.role == "user" { "用户" } else { "助手" };
        let piece: String = m.content.chars().take(1200).collect();
        transcript.push_str(&format!("[{}]: {}

", role, piece));
        if transcript.len() > 8000 {
            break;
        }
    }
    if transcript.trim().len() < 12 {
        return Ok(());
    }

    // Find up to 6 related active memories so the LLM can merge or supersede
    let query_seed: String = messages[start_idx..]
        .iter()
        .map(|m| m.content.chars().take(120).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    let related = {
        let idx = state.search.read().unwrap();
        let proj = if session.project.is_empty() {
            None
        } else {
            Some(session.project.as_str())
        };
        idx.rank_memories(&query_seed, None, proj, false, 6, false, None)
    };

    let related_text = if related.is_empty() {
        "（暂无相关历史记忆）".to_string()
    } else {
        related
            .iter()
            .map(|h| {
                format!(
                    "- id={} | kind={} | title={} | content={}",
                    h.memory.id,
                    h.memory.kind.as_str(),
                    h.memory.title,
                    h.memory.content
                )
            })
            .collect::<Vec<_>>()
            .join("
")
    };

    let system_prompt = r#"你是「连连看 (linklink)」的长期记忆整理助手。
请阅读一段开发者与 AI 编程助手的对话，完成两件事：
1. 用简洁中文写一句会话摘要（session_summary，不超过 80 字）。
2. 提取少量高价值、长期有用的记忆（0~4 条），只保留以下 5 类：
   - preference（用户偏好，如语言、代码风格、工具习惯）
   - decision（技术选型、架构或产品决定）
   - convention（项目约定、目录规范、接口约定）
   - pitfall（踩过的坑、根因与避坑方法）
   - todo（明确遗留的待办事项）

不要记录寒暄、一次性调试细节或无长期价值的流水账。如果没有值得长期记住的内容，operations 返回空数组 []。

对比下方“已有相关记忆”，决定每条操作：
- "add": 全新记忆
- "merge": 补充或完善已有记忆（必须提供 target_id，输出合并后的完整 title 和 content）
- "supersede": 新结论推翻了旧记忆（必须提供 target_id，输出新记忆的完整 title 和 content）

必须严格输出纯 JSON（不要额外解释）：
{
  "session_summary": "一句话中文摘要",
  "operations": [
    {
      "action": "add",
      "target_id": null,
      "kind": "decision",
      "title": "简短标题（10~25字）",
      "content": "清晰完整的中文记忆内容，保留关键文件名、模块名或命令",
      "tags": ["标签1", "标签2"]
    }
  ]
}"#;

    let user_prompt = format!(
        "项目：{}
会话标题：{}

【已有相关记忆】
{}

【本轮对话】
{}",
        if session.project.is_empty() {
            "默认项目"
        } else {
            &session.project
        },
        if session.title.is_empty() {
            "未命名会话"
        } else {
            &session.title
        },
        related_text,
        transcript
    );

    let raw = llm
        .chat_stream(vec![
            ChatMessage {
                role: "system".into(),
                content: system_prompt.into(),
            },
            ChatMessage {
                role: "user".into(),
                content: user_prompt,
            },
        ])
        .await?;

    let parsed = parse_extraction_json(&raw)?;
    let now = now_ms();

    if !parsed.session_summary.trim().is_empty() {
        session.summary = parsed.session_summary.trim().to_string();
        session.updated_at = now;
        state.store.upsert_session(&session)?;
        {
            let mut idx = state.search.write().unwrap();
            idx.upsert_session(session.clone());
        }
        let _ = state.events.send(LiveEvent::SessionUpdated {
            id: session.id.clone(),
        });
    }

    for op in parsed.operations.into_iter().take(6) {
        let title = op.title.trim().to_string();
        let content = op.content.trim().to_string();
        if title.is_empty() || content.is_empty() {
            continue;
        }
        let kind = MemoryKind::parse(&op.kind).unwrap_or(MemoryKind::Decision);
        let tags: Vec<String> = op
            .tags
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .take(6)
            .collect();

        match op.action.trim().to_lowercase().as_str() {
            "merge" => {
                if let Some(target_id) = op.target_id.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(mut existing) = state.store.get_memory(target_id)? {
                        if existing.status == MemoryStatus::Active {
                            existing.history.push(MemoryRevision {
                                timestamp: now,
                                action: "merge".into(),
                                previous_title: existing.title.clone(),
                                previous_content: existing.content.clone(),
                                source_session_id: existing.source_session_id.clone(),
                            });
                            existing.title = title;
                            existing.content = content;
                            existing.kind = kind;
                            if !tags.is_empty() {
                                existing.tags = tags;
                            }
                            existing.source_session_id = Some(session.id.clone());
                            existing.updated_at = now;
                            state.store.put_memory(&existing)?;
                            state.search.write().unwrap().upsert_memory(existing.clone());
                            let _ = state
                                .events
                                .send(LiveEvent::MemoryUpdated { id: existing.id });
                            continue;
                        }
                    }
                }
                // Fall back to add if target not found
                create_memory(state, kind, title, content, &session, tags, None, now)?;
            }
            "supersede" => {
                let mut old_id_used = None;
                if let Some(target_id) = op.target_id.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(mut old) = state.store.get_memory(target_id)? {
                        if old.status == MemoryStatus::Active {
                            let new_mem = create_memory(
                                state,
                                kind,
                                title.clone(),
                                content.clone(),
                                &session,
                                tags.clone(),
                                Some(old.id.clone()),
                                now,
                            )?;
                            old.status = MemoryStatus::Superseded;
                            old.superseded_by = Some(new_mem.id.clone());
                            old.updated_at = now;
                            state.store.put_memory(&old)?;
                            state.search.write().unwrap().upsert_memory(old.clone());
                            let _ = state.events.send(LiveEvent::MemoryUpdated { id: old.id });
                            old_id_used = Some(new_mem.id);
                        }
                    }
                }
                if old_id_used.is_none() {
                    create_memory(state, kind, title, content, &session, tags, None, now)?;
                }
            }
            _ => {
                create_memory(state, kind, title, content, &session, tags, None, now)?;
            }
        }
    }

    Ok(())
}

fn create_memory(
    state: &AppState,
    kind: MemoryKind,
    title: String,
    content: String,
    session: &crate::model::Session,
    tags: Vec<String>,
    supersedes: Option<String>,
    now: i64,
) -> Result<Memory, String> {
    let mem = Memory {
        id: new_id("mem"),
        kind,
        title,
        content,
        project: session.project.clone(),
        tags,
        status: MemoryStatus::Active,
        superseded_by: None,
        supersedes,
        source_session_id: Some(session.id.clone()),
        created_at: now,
        updated_at: now,
        history: vec![],
    };
    state.store.put_memory(&mem)?;
    state.search.write().unwrap().upsert_memory(mem.clone());
    let _ = state
        .events
        .send(LiveEvent::MemoryUpdated { id: mem.id.clone() });
    Ok(mem)
}

fn parse_extraction_json(raw: &str) -> Result<ExtractionOutput, String> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<ExtractionOutput>(trimmed) {
        return Ok(v);
    }
    // Extract JSON block from markdown fence or surrounding text
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            if let Ok(v) = serde_json::from_str::<ExtractionOutput>(&trimmed[start..=end]) {
                return Ok(v);
            }
        }
    }
    Err(format!(
        "无法解析 LLM 返回的 JSON: {}",
        trimmed.chars().take(200).collect::<String>()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json() {
        let raw = r#"```json
{"session_summary":"决定使用 redb","operations":[{"action":"add","kind":"decision","title":"改用 redb","content":"纯 Rust 单文件","tags":["rust"]}]}
```"#;
        let out = parse_extraction_json(raw).unwrap();
        assert_eq!(out.session_summary, "决定使用 redb");
        assert_eq!(out.operations.len(), 1);
        assert_eq!(out.operations[0].action, "add");
    }
}
