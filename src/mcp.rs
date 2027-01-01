#[path = "history_mcp.rs"]
mod history;

use crate::config::Config;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::time::Duration;

fn spawn_daemon_background() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    cmd.spawn()?;
    Ok(())
}

async fn ensure_daemon(http: &reqwest::Client, base_url: &str) -> bool {
    let health_url = format!("{}/api/health", base_url);
    if let Ok(resp) = http
        .get(&health_url)
        .timeout(Duration::from_millis(600))
        .send()
        .await
    {
        if resp.status().is_success() {
            return true;
        }
    }
    let _ = spawn_daemon_background();
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if let Ok(resp) = http
            .get(&health_url)
            .timeout(Duration::from_millis(600))
            .send()
            .await
        {
            if resp.status().is_success() {
                return true;
            }
        }
    }
    false
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "memory_search",
            "description": "搜索用户的长期记忆（偏好、技术决策、项目约定、踩坑记录、待办）及历史会话摘要。当你接手之前的任务、排查以前遇到过的问题、确认用户偏好或项目约定、或者用户提到“之前/上次/以前”时，应先调用此工具检索。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "中文或英文搜索关键词（支持代码标识符、文件名、概念词）；留空则返回最新记忆"
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["preference", "decision", "convention", "pitfall", "todo"],
                        "description": "可选：按记忆类型筛选"
                    },
                    "project": {
                        "type": "string",
                        "description": "可选：按项目名筛选"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "返回条数上限，默认 8，最大 30"
                    },
                    "include_hidden":{"type":"boolean","default":false,"description":"同时查询人工确认隐藏的记忆"},
                    "include_sessions": {
                        "type": "boolean",
                        "description": "是否同时搜索历史会话摘要，默认 true"
                    }
                }
            }
        },
        {
            "name": "memory_get",
            "description": "获取某条记忆或某个历史会话的完整详情，包括记忆的来源对话上下文、历史合并/替代记录，或会话的完整对话记录与提取出的记忆列表。",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "记忆 ID（mem_...）或会话 ID"
                    },
                    "target": {
                        "type": "string",
                        "enum": ["memory", "session", "insight"],
                        "description": "可选：指定查询记忆还是会话；省略时按 ID 自动判断"
                    }
                }
            }
        },
        {
            "name": "memory_save",
            "description": "主动保存一条长期记忆。当用户明确要求“记住这个”，或在对话中达成了重要的技术选型、项目规范、踩坑结论、待办事项时调用。",
            "inputSchema": {
                "type": "object",
                "required": ["kind", "title", "content"],
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["preference", "decision", "convention", "pitfall", "todo"],
                        "description": "记忆类型：preference(偏好) / decision(决策) / convention(约定) / pitfall(踩坑) / todo(待办)"
                    },
                    "title": {
                        "type": "string",
                        "description": "简短清晰的标题（10~25字）"
                    },
                    "content": {
                        "type": "string",
                        "description": "完整具体的记忆内容，保留关键文件名、模块名或命令"
                    },
                    "project": {
                        "type": "string",
                        "description": "所属项目名称（可选）"
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "关键词标签列表（可选）"
                    }
                }
            }
        }
    ])
}

async fn handle_tool_call(
    http: &reqwest::Client,
    base_url: &str,
    name: &str,
    args: &Value,
) -> Result<String, String> {
    if !ensure_daemon(http, base_url).await {
        return Err(format!(
            "无法连接连连看守护进程（{}），请检查 linklink serve 是否正常运行",
            base_url
        ));
    }

    match name {
        "memory_search" => {
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let kind = args.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let project = args.get("project").and_then(|v| v.as_str()).unwrap_or("");
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .unwrap_or(8)
                .clamp(1, 30);
            let include_sessions = args
                .get("include_sessions")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let mut params = vec![
                ("q", query.to_string()),
                ("limit", limit.to_string()),
            ];
            if !kind.is_empty() {
                params.push(("kind", kind.to_string()));
            }
            if !project.is_empty() {
                params.push(("project", project.to_string()));
            }

            if args["include_hidden"] == true { params.push(("include_hidden","true".into())); }
            let mem_resp: Value = http
                .get(format!("{}/api/memories", base_url))
                .query(&params)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .json()
                .await
                .map_err(|e| e.to_string())?;

            let mut out = String::new();
            let items = mem_resp
                .get("items")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            if items.is_empty() {
                out.push_str("未找到匹配的长期记忆。
");
            } else {
                out.push_str(&format!("找到 {} 条相关记忆：
", items.len()));
                for item in &items {
                    // /api/memories flattens Memory. Also accept older nested responses.
                    let nested = item.get("memory");
                    let m = nested.unwrap_or(item);
                    if let Some(topic) = item["semantic"]["concept"].as_str() {
                        out.push_str(&format!("\n[语义推断 · {}]", topic));
                    }
                    let id = m["id"].as_str().unwrap_or("");
                    let k = m["kind"].as_str().unwrap_or("");
                    let title = m["title"].as_str().unwrap_or("");
                    // Flat search hits are previews. Read the full body only via memory_get.
                    if nested.is_none() {
                        out.push_str(&format!("\n- [{k}] {title} (id: {id})\n"));
                        continue;
                    }
                    let content = m["content"].as_str().unwrap_or("");
                    let proj = m["project"].as_str().unwrap_or("");
                    let sid = m["source_session_id"].as_str().unwrap_or("");
                    out.push_str(&format!(
                        "
- [{}] {} (id: {}, 项目: {}, 来源会话: {})
  {}
",
                        k,
                        title,
                        id,
                        if proj.is_empty() { "通用" } else { proj },
                        if sid.is_empty() { "手动保存" } else { sid },
                        content
                    ));
                }
            }

            if let Some(insights)=mem_resp["insights"].as_array(){
                for i in insights {
                    out.push_str(&format!("\n[自动归纳 · 请核实来源] {} {} (id: {}, 项目: {})\n",i["title"],i["summary"],i["id"],i["project"]));
                }
            }
            if include_sessions && !query.trim().is_empty() {
                let mut s_params = vec![("q", query.to_string()), ("limit", "5".to_string())];
                if !project.is_empty() {
                    s_params.push(("project", project.to_string()));
                }
                if let Ok(resp) = http
                    .get(format!("{}/api/sessions", base_url))
                    .query(&s_params)
                    .send()
                    .await
                {
                    if let Ok(s_json) = resp.json::<Value>().await {
                        let s_items = s_json
                            .get("items")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        if !s_items.is_empty() {
                            out.push_str(&format!("
相关历史会话（{} 条）：
", s_items.len()));
                            for item in &s_items {
                                let s = &item["session"];
                                out.push_str(&format!(
                                    "- {} (session_id: {}, 项目: {}): {}
",
                                    s["title"].as_str().unwrap_or("未命名会话"),
                                    s["id"].as_str().unwrap_or(""),
                                    s["project"].as_str().unwrap_or("默认"),
                                    s["summary"].as_str().unwrap_or("暂无摘要")
                                ));
                            }
                        }
                    }
                }
            }

            Ok(out)
        }
        "memory_get" => {
            let id = args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "缺少必需参数 id".to_string())?;
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            let is_memory = if target == "memory" || target=="insight" {
                true
            } else if target == "session" {
                false
            } else {
                id.starts_with("mem_") || id.starts_with("ins_")
            };

            let url = if is_memory {
                format!("{}/api/memories/{}", base_url, id)
            } else {
                format!("{}/api/sessions/{}", base_url, id)
            };

            let resp = http.get(&url).send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("未找到目标 {} (HTTP {})", id, resp.status()));
            }
            let val: Value = resp.json().await.map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&val).unwrap_or_default())
        }
        "memory_save" => {
            let resp = http
                .post(format!("{}/api/memories", base_url))
                .json(args)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                let err = resp.text().await.unwrap_or_default();
                return Err(format!("保存记忆失败: {}", err));
            }
            let saved: Value = resp.json().await.map_err(|e| e.to_string())?;
            Ok(format!(
                "已保存记忆：{} (id: {}, 类型: {})",
                saved["title"].as_str().unwrap_or(""),
                saved["id"].as_str().unwrap_or(""),
                saved["kind"].as_str().unwrap_or("")
            ))
        }
        _ => Err(format!("未知工具: {}", name)),
    }
}

pub async fn run_stdio_mcp(
    config: &Config,
    history_only: bool,
    project: Option<&str>,
) -> Result<(), String> {
    if project.is_some_and(|p| p.trim().is_empty()) {
        return Err("项目名不能为空".into());
    }
    let client = reqwest::Client::builder().no_proxy();
    let client = if history_only {
        if !matches!(config.host.as_str(), "localhost" | "127.0.0.1" | "[::1]") {
            return Err("历史查询仅允许连接本机守护进程".into());
        }
        client.redirect(reqwest::redirect::Policy::none())
    } else {
        client
    };
    let http = client
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let base_url = config.base_url();

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                });
                let _ = writeln!(stdout, "{}", err);
                let _ = stdout.flush();
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications have no id -> do not reply
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let id = id.unwrap();

        let response = match method {
            "initialize" => {
                let client_ver = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": client_ver,
                        "capabilities": {
                            "tools": {}
                        },
                        "serverInfo": {
                            "name": "linklink",
                            "title": "连连看 (linklink)",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": if history_only { history::tools() } else { tool_definitions() } }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let tool_args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = if history_only {
                    history::call(&http, &base_url, tool_name, tool_args, project)
                        .await
                        .map(|data| json!({
                            "content": [{"type":"text","text":data.to_string()}],
                            "structuredContent":data
                        }))
                } else {
                    handle_tool_call(&http, &base_url, tool_name, &tool_args)
                        .await
                        .map(|text| json!({"content": [{"type":"text","text":text}]}))
                };
                match result {
                    Ok(content) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": content
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "isError": true,
                            "content": [{ "type": "text", "text": err }]
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {}", method) }
            }),
        };

        let _ = writeln!(stdout, "{}", response);
        let _ = stdout.flush();
    }

    Ok(())
}
