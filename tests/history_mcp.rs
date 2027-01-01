//! Exercise the real stdio transport and loopback daemon with isolated data.
use serde_json::{json, Value};
use std::{
    io::Write,
    net::TcpListener,
    process::{Command, Stdio},
    time::Duration,
};

struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn rpc(mut command: Command, args: &[&str], requests: Vec<Value>) -> Vec<Value> {
    let mut child = command
        .arg("mcp")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, mut request) in requests.into_iter().enumerate() {
        request["jsonrpc"] = json!("2.0");
        request["id"] = json!(id);
        writeln!(stdin, "{request}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let response: Value = serde_json::from_str(line).unwrap();
            assert_eq!(response["id"], i);
            response["result"].clone()
        })
        .collect()
}

fn call(tool: &str, args: Value) -> Value {
    json!({"method":"tools/call","params":{"name":tool,"arguments":args}})
}

#[tokio::test]
async fn read_only_history_is_scoped_and_searches_unextracted_turns() {
    let temp = tempfile::tempdir().unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    std::fs::write(
        temp.path().join("config.toml"),
        "auto_check_updates = false\n[llm]\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key = \"\"\n",
    )
    .unwrap();
    let command = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_linklink"));
        c.env("LINKLINK_DATA_DIR", temp.path())
            .env("LINKLINK_PORT", port.to_string())
            .env_remove("LINKLINK_LLM_API_KEY")
            .env_remove("LINKLINK_LLM_BASE_URL");
        c
    };
    let mut server = Server(
        command()
            .arg("serve")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    for _ in 0..150 {
        assert!(server.0.try_wait().unwrap().is_none());
        if http.get(format!("{base}/health")).send().await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for (id, project) in [("s", "alpha"), ("s:other", "beta")] {
        for event in [
            json!({"event":"session_start","session_id":id,"project":project,"title":"历史测试","cwd":"/private-dir"}),
            json!({"event":"user_prompt","session_id":id,"content":format!("重连 TQ-4317 {project} <private>do-not-share</private>")}),
            json!({"event":"assistant_text","session_id":id,"content":"重连后同步快照"}),
        ] {
            http.post(format!("{base}/ingest"))
                .json(&event)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
            // Turn ordering uses millisecond timestamps, then the message ID.
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let list = json!({"method":"tools/list"});
    let original = rpc(command(), &[], vec![list.clone()]);
    assert_eq!(original[0]["tools"].as_array().unwrap().len(), 3);
    let responses = rpc(
        command(),
        &["--history-only", "--project", "alpha"],
        vec![
            json!({"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            list,
            call("session_search", json!({"query":"tq-4317"})),
            call("session_search", json!({"query":"重连","limit":1})),
            call("session_search", json!({"query":"重连","offset":1})),
            call("session_read", json!({"session_id":"s"})),
            call("session_read", json!({"session_id":"s:other"})),
            call("session_search", json!({"query":"重连","project":"beta"})),
            call("memory_save", json!({})),
            call("memory_get", json!({"id":"s:other"})),
            call("session_search", json!({"query":"  "})),
            call("session_search", json!({"query":"重连","limit":21})),
            call("session_read", json!({"session_id":"../settings"})),
            call("session_search", json!({"query":"重连","unexpected":true})),
        ],
    );
    assert_eq!(responses.len(), 14);
    assert_eq!(responses[0]["protocolVersion"], "2025-06-18");
    let tools = responses[1]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools
        .iter()
        .all(|t| t["annotations"]["readOnlyHint"] == true));
    for response in &responses[2..6] {
        let data: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(data, response["structuredContent"]);
        for secret in ["do-not-share", "beta", "private-dir", "s:other"] {
            assert!(!data.to_string().contains(secret));
        }
    }
    let hit = &responses[2]["structuredContent"]["items"][0];
    assert_eq!(hit["session_id"], "s");
    assert_eq!(hit["role"], "user");
    assert_eq!(responses[3]["structuredContent"]["next_offset"], 1);
    assert_eq!(
        responses[4]["structuredContent"]["items"][0]["role"],
        "assistant"
    );
    assert_eq!(
        responses[5]["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for denied in &responses[6..] {
        assert_eq!(denied["isError"], true, "{denied}");
    }

    // Multiple active notes may classify one session, but a kind and a tag
    // must be supported by the same eligible note.
    for (kind, tag, project) in [
        ("pitfall", "network", "alpha"),
        ("decision", "design", "alpha"),
        ("todo", "other", "beta"),
    ] {
        http.post(format!("{base}/memories"))
            .json(&json!({
                "source_session_id":"s","project":project,"kind":kind,
                "title":"记录","content":"分类测试","tags":[tag]
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    for text in ["TQ-43170", "EADDRINUSE"] {
        http.post(format!("{base}/ingest"))
            .json(&json!({
                "event":"assistant_text","content":text,"session_id":"s"
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let out = rpc(
        command(),
        &["--history-only", "--project", "alpha"],
        vec![
            call(
                "session_search",
                json!({"query":"端口被占用","kind":"pitfall","tag":"NETWORK"}),
            ),
            call(
                "session_search",
                json!({"query":"端口被占用","mode":"literal"}),
            ),
            call("session_search", json!({"kind":"decision","tag":"network"})),
            call("session_search", json!({"kind":"decision"})),
            call("session_search", json!({"kind":"unclassified"})),
            call("session_read", json!({"session_id":"s"})),
            call("session_search", json!({"query":"TQ-4317"})),
            call("session_search", json!({"kind":"unsupported"})),
            call(
                "session_search",
                json!({"query":"端口被占用","min_similarity":0.1}),
            ),
            call("session_search", json!({"query":"端口被占用","embed":true})),
        ],
    );
    let data = |i: usize| &out[i]["structuredContent"];
    assert_eq!(data(0)["items"][0]["match"], "concept");
    assert_eq!(data(0)["items"][0]["snippet"], "EADDRINUSE");
    assert_eq!(data(0)["embedding_used"], false);
    assert_eq!(
        data(0)["session_counts_by_kind"],
        json!({"decision":1,"pitfall":1})
    );
    for i in [1, 2, 4] {
        assert_eq!(data(i)["total_hits"], 0);
    }
    assert_eq!(data(3)["total_hits"], 1);
    assert_eq!(
        data(5)["session"]["session_kinds"],
        json!(["decision", "pitfall"])
    );
    assert_eq!(
        data(5)["session"]["session_tags"],
        json!(["design", "network"])
    );
    assert_eq!(data(6)["total_hits"], 1);
    for denied in &out[7..] {
        assert_eq!(denied["isError"], true);
    }
}

#[tokio::test]
async fn codex_cli_then_desktop_incremental_import_and_history() {
    let temp = tempfile::tempdir().unwrap();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = format!("http://127.0.0.1:{port}/api");
    std::fs::write(
        temp.path().join("config.toml"),
        "auto_check_updates = false\n[llm]\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key = \"\"\n",
    )
    .unwrap();
    let command = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_linklink"));
        c.env("LINKLINK_DATA_DIR", temp.path())
            .env("LINKLINK_PORT", port.to_string())
            .env("HOME", temp.path())
            .env("CODEX_HOME", temp.path().join("empty"))
            .env_remove("LINKLINK_LLM_API_KEY")
            .env_remove("LINKLINK_LLM_BASE_URL");
        c
    };
    let home = temp.path().join("custom");
    let active = home.join("sessions/2026/04/01");
    let archive = home.join("archived_sessions");
    std::fs::create_dir_all(&active).unwrap();
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::write(
        archive.join("rollout-2026-04-01T00-00-00-parent_physical.jsonl"),
        include_str!("fixtures/codex-parent.jsonl"),
    )
    .unwrap();
    let file = active.join("rollout-child.jsonl");
    let fixture = include_str!("fixtures/codex-child.jsonl");
    std::fs::write(&file, format!("{fixture}{{\"ordinal\":12,")).unwrap();
    for (index, args) in [vec!["--dry-run"], vec![], vec![]].into_iter().enumerate() {
        let result = command()
            .env("CODEX_HOME", &home)
            .args(["import", "--source", "codex"])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let output = String::from_utf8(result.stdout).unwrap();
        assert!(
            output.contains(if index == 2 {
                "已导入 2 条"
            } else {
                "新增 2 条"
            }),
            "{output}"
        );
    }
    let archived = archive.join("rollout-child.jsonl");
    std::fs::rename(&file, &archived).unwrap();
    std::fs::write(&file, fixture).unwrap();
    std::fs::OpenOptions::new().append(true).open(&archived).unwrap()
        .write_all(r#""timestamp":"2026-04-01T00:00:06Z","type":"event_msg","payload":{"type":"agent_message","message":"再见"}}"#.as_bytes()).unwrap();
    let mut server = Server(
        command()
            .arg("serve")
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    for _ in 0..150 {
        assert!(server.0.try_wait().unwrap().is_none());
        if http.get(format!("{base}/health")).send().await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let scan: Value = http
        .get(format!("{base}/import/scan"))
        .query(&[("codex_home", &home)])
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let src = scan["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["source"] == "codex")
        .unwrap();
    assert_eq!(src["new_count"], 1);
    assert_eq!(src["preview"][0]["message_count_hint"], 4);
    assert!(!src.to_string().contains("hidden"));
    http.post(format!("{base}/import/start"))
        .json(&json!({"sources":["codex"],"codex_home":home}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    for _ in 0..100 {
        let status: Value = http
            .get(format!("{base}/import/status"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if status["status"] != "running" {
            assert_eq!(status["imported"], 1, "{status}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let dreaming = format!("{base}/dreaming");
    let initial: Value = http
        .get(&dreaming)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial["settings"]["memories"], false);
    assert_eq!(initial["settings"]["projects"], json!([]));
    assert!(initial["pending"].as_u64().unwrap() >= 2);
    http.post(&dreaming)
        .json(&json!({"action":"run"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut report = initial;
    for _ in 0..200 {
        report = http
            .get(&dreaming)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if report["pending"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(report["pending"], 0, "{report}");
    assert_eq!(report["progress"]["calls"], 0);
    assert_eq!(report["processed"], 4);
    let id = "imp_codex_child";
    http.post(format!("{base}/memories"))
        .json(&json!({"source_session_id":id,"project":"sample",
        "kind":"decision","title":"记录","content":"分类测试","tags":["cx"]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let out = rpc(
        command(),
        &["--history-only", "--project", "sample"],
        vec![
            call(
                "session_search",
                json!({"query":"CX4317","source":"codex","kind":"decision","tag":"cx"}),
            ),
            call("session_read", json!({"session_id":id})),
        ],
    );
    assert_eq!(
        out[0]["structuredContent"]["items"][0]["session_id"], id,
        "{out:?}"
    );
    let data = &out[1]["structuredContent"];
    assert_eq!(data["session"]["source"], "codex");
    assert!(!data.to_string().contains("hidden"));
    assert!(!data.to_string().contains("excluded"));
    assert_eq!(data["items"].as_array().unwrap().len(), 4);
    assert_eq!(data["items"][1]["content"], "完成");
    assert_eq!(data["items"][2]["content"], "继续");
    assert_eq!(data["items"][3]["content"], "再见");
    assert!(data["items"][0]["quality_reason"].is_string());
    assert!(data["items"][3]["quality_reason"].is_string());
}
