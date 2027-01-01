//! Deterministic regression set. Tests the rule layer, not model accuracy.
use super::super::history::Query;
use super::*;
#[test]
fn controlled_history_200_turns() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("db")).unwrap();
    let mut rows = vec![];
    let mut excluded = 0;
    let mut protected = 0;
    let words="alpha amber anchor angle arch arrow atlas autumn azure badge basket beach beam bell berry birch bloom boat book brass brick bridge brush button cable cactus candle canyon carbon castle cedar chalk cherry circle cloud coast coral cotton crane crown crystal dawn delta desert diamond dove dragon dream dusk eagle";
    let mut queries = vec![];
    for (i, word) in words.split_whitespace().enumerate() {
        queries.push(word);
        for (n, (q, a)) in [
            (format!("项目 {word} 的连接恢复策略"), "改用权威快照"),
            (format!("{word} 是什么意思？"), "这是一个词义。"),
            (format!("{}+2等于多少？", i + 1), "计算结果。"),
            (
                [
                    "可以",
                    "不要在 Windows 上运行",
                    "TQ-4317 已回滚",
                    "默认用 pnpm",
                    "以后请用中文回答",
                    "我刚才说的这个是什么意思？",
                    "已验证",
                    "API_KEY 不应写入日志",
                    "这个方案怎么修复？",
                    "下周要发布",
                ]
                .get(i % 10)
                .unwrap()
                .to_string(),
                "收到",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("s{i}-{n}");
            let session = Session {
                id: id.clone(),
                source: "test".into(),
                project: "demo".into(),
                title: String::new(),
                summary: String::new(),
                cwd: String::new(),
                status: "ended".into(),
                started_at: 0,
                updated_at: n as i64,
                ended_at: None,
                message_count: 2,
                external_id: None,
            };
            s.upsert_session(&session).unwrap();
            for (k, text) in [q.as_str(), a].iter().enumerate() {
                s.append_message(&Message {
                    session_id: id.clone(),
                    id: format!("{id}-{k}"),
                    content: text.to_string(),
                    role: if k == 0 { "user" } else { "assistant" }.into(),
                    created_at: k as i64,
                    external_id: None,
                })
                .unwrap();
            }
            let turns = s
                .dream_turns(&session, &s.list_session_messages(&id).unwrap())
                .unwrap();
            if turns[0].transient() {
                excluded += 1;
                if n == 0 || n == 3 {
                    protected += 1
                }
            }
            rows.push((id, turns));
        }
    }
    let run = || {
        let started = Instant::now();
        let (mut recall, mut noise) = (0, 0);
        for (i, word) in queries.iter().enumerate() {
            let q:Query=serde_json::from_value(json!({"tool":"session_search","arguments":{"query":word,"limit":5,"project":"demo"}})).unwrap();
            let result = q.execute(&s, None).unwrap();
            for item in result["items"].as_array().unwrap() {
                if item["session_id"] == format!("s{i}-0") {
                    recall += 1
                } else {
                    noise += 1
                }
            }
        }
        (recall, noise, started.elapsed())
    };
    let before = run();
    s.change(|tx| {
        for (id, t) in &rows {
            put(tx, QUALITY, id, t)?
        }
        Ok(())
    })
    .unwrap();
    let after = run();
    println!("{} turns, {} queries, excluded {excluded}, protected mistakes {protected}, before/after (recall, noise, elapsed) {before:?} {after:?}",rows.len(),queries.len());
    assert_eq!(rows.len(), 200);
    assert_eq!(protected, 0);
    assert_eq!(excluded, 100);
    assert_eq!(after.0, 50);
    assert!(after.0 >= before.0 && after.1 * 10 <= before.1 * 7);
}

#[test]
fn derived_topics_track_both_sources_and_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db");
    let db = Store::open(&path).unwrap();
    let mut evidence = vec![];
    for id in ["a", "b"] {
        let session: Session = serde_json::from_value(json!({
            "id":id, "project":"demo", "message_count":1, "started_at":1, "updated_at":2
        }))
        .unwrap();
        db.upsert_session(&session).unwrap();
        let m: Memory = serde_json::from_value(json!({
            "id":id, "project":"demo","kind":"decision","title":"snapshot","content":format!("recover {id}"),
            "source_session_id":id,"created_at":1,"updated_at":2,"status":"active"
        })).unwrap();
        db.put_memory(&m).unwrap();
        evidence.push(Evidence {
            memory_id: id.into(),
            session_id: id.into(),
            quote: m.content.clone(),
            kind: m.kind,
            revision: revision(&m),
        });
    }
    let i = Insight {
        id: "ins_a".into(),
        title: "恢复策略".into(),
        summary: "核对快照".into(),
        model: "test".into(),
        category: "solution".into(),
        project: "demo".into(),
        generated_at: 3,
        evidence,
    };
    db.change(|tx| put(tx, INSIGHTS, &i.id, &i)).unwrap();
    assert_eq!(db.dream_insights().unwrap().len(), 1);
    let remove_first = Proposal {
        id: "p".into(),
        target: "a".into(),
        status: "hidden".into(),
        reason: "test".into(),
        related: None,
        peer_revision: None,
        project: "demo".into(),
        title: "example".into(),
        revision: i.evidence[0].revision.clone(),
    };
    db.change(|tx| put(tx, PROPOSALS, "p", &remove_first))
        .unwrap();
    assert!(db.dream_insights().unwrap().is_empty());
    db.change(|tx| remove(tx, PROPOSALS, "p")).unwrap();
    assert_eq!(db.dream_insights().unwrap().len(), 1);
    let mut changed = db.get_memory("b").unwrap().unwrap();
    changed.content = "changed without changing timestamp".into();
    db.put_memory(&changed).unwrap();
    assert!(db.dream_insights().unwrap().is_empty());
    db.change(|tx| remove(tx, MEMORIES, "a")).unwrap();
    drop(db);
    let reopened = Store::open(&path).unwrap();
    assert!(reopened.dream_insights().unwrap().is_empty());
}
