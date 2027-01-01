//! Read-only history, one redb snapshot per page. Only user and assistant turns are visible.
use super::{Message, Session, Store, MESSAGES, SESSIONS};
use crate::redact::redact;
#[path = "history_search.rs"]
mod search;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(
    tag = "tool",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Query {
    SessionSearch(search::Search),
    SessionRead {
        session_id: String,
        project: Option<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default)]
        char_offset: usize,
        limit: Option<usize>,
    },
}

#[derive(Debug)]
pub enum Error {
    Invalid,
    NotFound,
    Database,
}

fn metadata(s: &Session) -> Value {
    json!({
        "session_id": s.id, "project": redact(&s.project), "source": redact(&s.source),
        "title": redact(&s.title).chars().take(160).collect::<String>(),
        "updated_at": s.updated_at
    })
}

fn visible(s: &Session, project: Option<&str>) -> bool {
    project.is_none_or(|p| p == s.project)
}

// A session ID can itself contain ':'. Never rely solely on the key prefix.
pub(super) fn visit_messages(
    tx: &redb::ReadTransaction,
    id: &str,
    mut visit: impl FnMut(usize, Message) -> bool,
) -> Result<(), Error> {
    let prefix = format!("{id}:");
    let table = tx.open_table(MESSAGES).map_err(|_| Error::Database)?;
    let mut index = 0;
    for row in table
        .range(prefix.as_str()..)
        .map_err(|_| Error::Database)?
    {
        let (key, bytes) = row.map_err(|_| Error::Database)?;
        if !key.value().starts_with(&prefix) {
            break;
        }
        let msg: Message = serde_json::from_slice(bytes.value()).map_err(|_| Error::Database)?;
        if msg.session_id != id || !matches!(msg.role.as_str(), "user" | "assistant") {
            continue;
        }
        if !visit(index, msg) {
            break;
        }
        index += 1;
    }
    Ok(())
}

impl Query {
    pub fn embedding_text(&self) -> Result<Option<String>, Error> {
        if let Self::SessionSearch(search) = self {
            search.validate()?;
            return Ok(search.vector_text());
        }
        Ok(None)
    }

    pub fn execute(
        self,
        store: &Store,
        vector: Option<&crate::vectors::Query>,
    ) -> Result<Value, Error> {
        let tx = store.db.begin_read().map_err(|_| Error::Database)?;
        match &self {
            Self::SessionSearch(search) => search.search(&tx, vector),
            Self::SessionRead {
                session_id,
                offset,
                char_offset,
                project,
                limit,
            } => {
                let mut items = Vec::new();
                let limit = limit.unwrap_or(8);
                let project = project.as_deref();
                if !(1..=20).contains(&limit)
                    || project.is_some_and(|p| p.trim().is_empty())
                    || session_id.trim().is_empty()
                {
                    return Err(Error::Invalid);
                }
                let sessions = tx.open_table(SESSIONS).map_err(|_| Error::Database)?;
                let bytes = sessions
                    .get(session_id.as_str())
                    .map_err(|_| Error::Database)?
                    .ok_or(Error::NotFound)?;
                let s: Session =
                    serde_json::from_slice(bytes.value()).map_err(|_| Error::Database)?;
                if !visible(&s, project) {
                    return Err(Error::NotFound);
                }
                let turns = super::dream::quality(&tx, &s.id).map_err(|_| Error::Database)?;
                let mut next = Value::Null;
                let mut budget = 12000usize;
                let mut invalid = false;
                visit_messages(&tx, &s.id, |i, m| {
                    if i < *offset {
                        return true;
                    }
                    if items.len() == limit || budget == 0 {
                        next = json!({"offset":i,"char_offset":0});
                        return false;
                    }
                    let start = if i == *offset { *char_offset } else { 0 };
                    let clean = redact(&m.content);
                    let mut chars = clean.chars().skip(start);
                    let text: String = chars.by_ref().take(budget).collect();
                    if start > 0 && text.is_empty() {
                        invalid = true;
                        return false;
                    }
                    let length = text.chars().count();
                    budget -= length;
                    let mark = turns.iter().find(|t| t.ids.contains(&m.id));
                    items.push(
                        json!({"quality":mark.map_or("uncertain",|t|t.quality.as_str()),"quality_reason":mark.map(|t|&t.reason),"message_id":m.id,"role":m.role,"created_at":m.created_at,
                        "offset":i,"char_offset":start,"content":text}),
                    );
                    if chars.next().is_some() {
                        next = json!({"offset":i,"char_offset":start+length});
                        return false;
                    }
                    true
                })?;
                if invalid || (*char_offset > 0 && items.is_empty()) {
                    return Err(Error::Invalid);
                }
                let mut session = metadata(&s);
                let labels = search::linked(&tx, Some(&s.project), Some(&s.id))?;
                search::classify(
                    &mut session,
                    labels.get(&s.id).map(Vec::as_slice).unwrap_or_default(),
                );
                session["summary"] =
                    json!(redact(&s.summary).chars().take(1000).collect::<String>());
                Ok(json!({"session":session,"items":items,"next":next}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn execute(store: &Store, name: &str, args: Value) -> Value {
        let query: Query = serde_json::from_value(json!({"tool":name,"arguments":args})).unwrap();
        query.execute(store, None).unwrap()
    }

    #[test]
    fn persisted_history_is_literal_filtered_and_resumable() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.redb");
        let store = Store::open(&path).unwrap();
        let session: Session = serde_json::from_value(json!({
            "id":"first","title":"凭据 <private>hidden-title</private>","source":"json",
            "summary":"部署与回滚","started_at":1,"updated_at":2
        }))
        .unwrap();
        store.upsert_session(&session).unwrap();
        let long = format!("{}C++ [a.b] 🐈", "中".repeat(12001));
        for (i, (role, content)) in [
            ("system", "system-only"),
            ("tool", "tool-only"),
            ("user", long.as_str()),
            ("assistant", "结束 <private>hidden-body</private>"),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append_message(&Message {
                    id: i.to_string(),
                    role: role.into(),
                    session_id: "first".into(),
                    content: content.into(),
                    created_at: i as i64,
                    external_id: None,
                })
                .unwrap();
        }
        drop(store);
        let db = Store::open(&path).unwrap();
        let search = |args| execute(&db, "session_search", args);
        for q in [
            "system-only",
            "tool-only",
            "hidden-title",
            "hidden-body",
            "[aXb]",
        ] {
            assert_eq!(search(json!({"query":q}))["items"], json!([]));
        }
        assert_eq!(
            search(json!({"query":"部署","source":"other"}))["items"],
            json!([])
        );
        assert_eq!(
            search(json!({"query":"部署","source":"json"}))["items"][0]["field"],
            "summary"
        );
        let hits = search(json!({"query":"c++ [a.b]"}));
        let hit = &hits["items"][0];
        assert_eq!(hit["offset"], 0);
        assert_eq!(hit["char_offset"], 11941);
        assert!(hit["snippet"].as_str().unwrap().contains("🐈"));
        let read = |offset, start| {
            execute(
                &db,
                "session_read",
                json!({"session_id":"first","offset":offset,"char_offset":start}),
            )
        };
        let page = read(0, 0);
        assert_eq!(page["next"], json!({"offset":0,"char_offset":12000}));
        let rest = read(0, 12000);
        assert_eq!(rest["items"][0]["content"], "中C++ [a.b] 🐈");
        assert_eq!(rest["items"][1]["role"], "assistant");
        assert!(rest["next"].is_null());
        assert!(!rest.to_string().contains("hidden-"));
    }
}
