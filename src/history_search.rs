//! Session categories come exclusively from current memories attributed to
//! this session and project. A category describes the session, not every turn.
use super::{metadata, visible, visit_messages, Error, Message, Session};
use crate::store::dream;
use crate::{
    model::{Memory, MemoryKind, MemoryStatus},
    redact::redact,
    semantic::Concepts,
    vectors,
};
use redb::ReadableTable;

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Quality {
    #[default]
    Default,
    All,
    Transient,
}

use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Literal,
    #[default]
    Hybrid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    project: Option<String>,
    source: Option<String>,
    #[serde(default)]
    quality: Quality,
    include_insights: Option<bool>,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    mode: Mode,
    query: Option<String>,
    min_similarity: Option<f64>,
    kind: Option<String>,
    tag: Option<String>,
}

type BySession = HashMap<String, Vec<Memory>>;
pub(super) fn linked(
    tx: &redb::ReadTransaction,
    project: Option<&str>,
    id: Option<&str>,
) -> Result<BySession, Error> {
    let table = tx
        .open_table(super::super::MEMORIES)
        .map_err(|_| Error::Database)?;
    let hidden = dream::hidden(tx).map_err(|_| Error::Database)?;
    let mut map = BySession::new();
    for row in table.iter().map_err(|_| Error::Database)? {
        let (_, bytes) = row.map_err(|_| Error::Database)?;
        let mut m: Memory = serde_json::from_slice(bytes.value()).map_err(|_| Error::Database)?;
        let Some(sid) = m.source_session_id.as_deref() else {
            continue;
        };
        if hidden.contains(&m.id)
            || m.status != MemoryStatus::Active
            || sid.is_empty()
            || id.is_some_and(|v| v != sid)
            || project.is_some_and(|p| p != m.project)
        {
            continue;
        }
        m.history.clear();
        m.tags = m.tags.iter().map(|tag| redact(tag)).collect();
        map.entry(sid.to_owned()).or_default().push(m);
    }
    Ok(map)
}

pub(super) fn classify(meta: &mut Value, notes: &[Memory]) {
    let mut kinds = BTreeSet::new();
    let mut tags = BTreeSet::new();
    for note in notes {
        kinds.insert(note.kind.as_str());
        tags.extend(note.tags.iter());
    }
    if kinds.is_empty() {
        kinds.insert("unclassified");
    }
    meta["session_kinds"] = json!(kinds);
    meta["session_tags"] = json!(tags.into_iter().take(24).collect::<Vec<_>>());
}

struct Matcher {
    literal: Regex,
    concepts: Option<Concepts>,
    terms: Option<Regex>,
}

impl Matcher {
    fn new(q: &str, hybrid: bool) -> Result<Self, Error> {
        let build = |s: &str| {
            RegexBuilder::new(s)
                .case_insensitive(true)
                .build()
                .map_err(|_| Error::Invalid)
        };
        let concepts = hybrid
            .then(|| Concepts::parse(q))
            .filter(|c| c.similarity(c).is_some());
        let terms = if hybrid && (q.contains(char::is_whitespace) || !q.is_ascii()) {
            use crate::search::{is_generic_term, is_stopword, tokenize_query};
            let mut terms = tokenize_query(q)
                .into_iter()
                .filter(|s| s.chars().count() >= 2 && !is_stopword(s) && !is_generic_term(s))
                .map(|s| regex::escape(&s))
                .collect::<Vec<_>>();
            terms.sort_unstable();
            terms.dedup();
            if terms.len() >= 2 {
                Some(build(&terms.join("|"))?)
            } else {
                None
            }
        } else {
            None
        };
        Ok(Self {
            literal: if hybrid
                && q.split_once('-').is_some_and(|(key, num)| {
                    !key.is_empty()
                        && !num.is_empty()
                        && key.bytes().all(|c| c.is_ascii_alphabetic())
                        && num.bytes().all(|c| c.is_ascii_digit())
                }) {
                build(&format!(r"(?-u:\b){}(?-u:\b)", regex::escape(q)))?
            } else {
                build(&regex::escape(q))?
            },
            concepts,
            terms,
        })
    }

    fn evidence(&self, text: &str, vector: Option<(f64, usize)>) -> Option<(u32, Value)> {
        if vector.is_none()
            && self.concepts.is_none()
            && self.terms.is_none()
            && !self.literal.is_match(text)
        {
            return None;
        }
        let clean = redact(text);
        let mut result = json!({});
        let (score, byte) = if let Some(found) = self.literal.find(&clean) {
            result["match"] = json!("literal");
            (3000, found.start())
        } else if let Some((sim, pos)) = vector {
            result["match"] = json!("embedding");
            result["similarity"] = json!(sim);
            (
                2000 + (sim * 900.) as u32,
                clean.char_indices().nth(pos).map_or(0, |v| v.0),
            )
        } else if let Some(found) = self
            .concepts
            .as_ref()
            .and_then(|c| c.compare(&Concepts::parse(&clean)))
        {
            result["match"] = json!("concept");
            result["concept"] = json!(found.concept);
            result["similarity"] = json!(found.similarity);
            (
                1000 + (found.similarity * 900.) as u32,
                clean.find(&found.evidence[1]).unwrap_or(0),
            )
        } else {
            let terms = self.terms.as_ref()?;
            let mut matched = terms.find_iter(&clean);
            let first = matched.next()?;
            if !matched.any(|other| !other.as_str().eq_ignore_ascii_case(first.as_str())) {
                return None;
            }
            result["match"] = json!("keywords");
            (500, first.start())
        };
        let start = clean[..byte].chars().count().saturating_sub(60);
        result["snippet"] = json!(clean.chars().skip(start).take(260).collect::<String>());
        result["char_offset"] = json!(start);
        Some((score, result))
    }
}

impl Search {
    fn unclassified(&self) -> bool {
        matches!(self.kind.as_deref(), Some("unclassified" | "未分类"))
    }
    fn matches(&self, note: &Memory) -> bool {
        self.kind
            .as_ref()
            .is_none_or(|k| MemoryKind::parse(k) == Some(note.kind))
            && self
                .tag
                .as_ref()
                .is_none_or(|tag| note.tags.iter().any(|t| t.eq_ignore_ascii_case(tag.trim())))
    }
    pub fn validate(&self) -> Result<(), Error> {
        if self.query.is_none()
            && self.tag.is_none()
            && self.kind.is_none()
            && self.quality != Quality::Transient
            || self
                .query
                .as_ref()
                .is_some_and(|q| q.trim().is_empty() || q.chars().count() > 128)
            || [&self.source, &self.tag, &self.project]
                .iter()
                .any(|v| v.as_ref().is_some_and(|s| s.trim().is_empty()))
            || self
                .kind
                .as_ref()
                .is_some_and(|k| !self.unclassified() && MemoryKind::parse(k).is_none())
            || self.unclassified() && self.tag.is_some()
            || !(1..=20).contains(&self.limit.unwrap_or(8))
            || self
                .min_similarity
                .is_some_and(|s| !(0.3..=1.).contains(&s))
            || self.offset > 10000
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub fn vector_text(&self) -> Option<String> {
        if self.mode == Mode::Literal {
            return None;
        }
        self.query.as_ref().map(|q| redact(q.trim()))
    }

    pub fn search(
        &self,
        tx: &redb::ReadTransaction,
        vector: Option<&vectors::Query>,
    ) -> Result<Value, Error> {
        self.validate()?;
        let limit = self.limit.unwrap_or(8);
        let min = self.min_similarity.unwrap_or(0.55);
        let project = self.project.as_deref();
        let mut notes = linked(tx, project, None)?;
        let sessions = tx
            .open_table(super::super::SESSIONS)
            .map_err(|_| Error::Database)?;
        let mut candidates = Vec::new();
        for row in sessions.iter().map_err(|_| Error::Database)? {
            let (_, bytes) = row.map_err(|_| Error::Database)?;
            let s: Session = serde_json::from_slice(bytes.value()).map_err(|_| Error::Database)?;
            if visible(&s, project) && self.source.as_ref().is_none_or(|src| *src == s.source) {
                candidates.push(s);
            }
        }
        candidates.sort_unstable_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        let hybrid = self.mode == Mode::Hybrid;
        let vector = if hybrid { vector } else { None };
        let matcher = self
            .query
            .as_ref()
            .map(|q| Matcher::new(q.trim(), hybrid))
            .transpose()?;
        let mut counts = BTreeMap::<&str, usize>::new();
        // Keep a bounded page prefix. A sequence number preserves deterministic
        // session and message order within each relevance tier.
        let mut top = BTreeMap::new();
        let mut total = 0usize;
        let insights = if hybrid
            && self.quality != Quality::Transient
            && self.include_insights.unwrap_or(true)
            && self.source.is_none()
        {
            dream::insights(tx).map_err(|_| Error::Database)?
        } else {
            vec![]
        };
        let mut reported = BTreeSet::new();
        for s in candidates {
            let turns = dream::quality(tx, &s.id).map_err(|_| Error::Database)?;
            let excluded = dream::transient_ids(&turns);
            if (self.quality == Quality::Default
                && dream::folded(&turns)
                && excluded.len() >= s.message_count)
                || (self.quality == Quality::Transient && excluded.is_empty())
            {
                continue;
            }
            let mut active = notes.remove(&s.id).unwrap_or_default();
            active.retain(|m| m.project == s.project);
            if self.unclassified() {
                if !active.is_empty() {
                    continue;
                }
            } else if (self.kind.is_some() || self.tag.is_some())
                && !active.iter().any(|m| self.matches(m))
            {
                continue;
            }
            let mut meta = metadata(&s);
            classify(&mut meta, &active);
            let clean_meta = self.quality == Quality::All || excluded.is_empty();
            if !clean_meta {
                meta["title"] = json!("");
            }
            meta["transient_turns"] = json!(turns.iter().filter(|t| t.transient()).count());
            let before = total;
            let mut add = |score: u32, mut hit: Value| {
                total += 1;
                let key = (std::cmp::Reverse(score), total);
                if top.len() == self.offset + limit {
                    if top.last_key_value().is_some_and(|(last, _)| key > *last) {
                        return;
                    }
                    top.pop_last();
                }
                hit.as_object_mut()
                    .unwrap()
                    .extend(meta.as_object().unwrap().clone());
                top.insert(key, hit);
            };
            if let Some(matcher) = &matcher {
                for (field, text) in [("title", &s.title), ("summary", &s.summary)] {
                    if !clean_meta {
                        continue;
                    }
                    if let Some((score, mut hit)) = matcher.evidence(text, None) {
                        hit["field"] = json!(field);
                        add(score, hit);
                    }
                }
                visit_messages(tx, &s.id, |i, m: Message| {
                    let transient = excluded.contains(m.id.as_str());
                    if (self.quality == Quality::Default && transient)
                        || (self.quality == Quality::Transient && !transient)
                    {
                        return true;
                    }
                    let sim = vector.and_then(|v| v.message_match(&s.project, &m, min));
                    if let Some((score, mut hit)) = matcher.evidence(&m.content, sim) {
                        hit["field"] = json!("message");
                        hit["quality"] = json!(turns
                            .iter()
                            .find(|t| t.ids.contains(&m.id))
                            .map_or("uncertain", |t| t.quality.as_str()));
                        hit["role"] = json!(m.role);
                        hit["message_id"] = json!(m.id);
                        hit["created_at"] = json!(m.created_at);
                        hit["offset"] = json!(i);
                        add(score, hit);
                    }
                    true
                })?;
                if hybrid && self.quality != Quality::Transient {
                    for insight in insights.iter().filter(|i| i.project == s.project) {
                        if reported.contains(&insight.id)
                            || !active.iter().any(|m| {
                                self.matches(m)
                                    && insight.evidence.iter().any(|e| e.memory_id == m.id)
                            })
                        {
                            continue;
                        }
                        if let Some((score, mut hit)) = matcher
                            .evidence(&format!("{} {}", insight.title, insight.summary), None)
                        {
                            reported.insert(insight.id.clone());
                            hit["field"] = json!("insight");
                            hit["generated"] = json!(true);
                            hit["insight_id"] = json!(insight.id);
                            hit["source_sessions"] = json!(insight
                                .evidence
                                .iter()
                                .map(|e| &e.session_id)
                                .collect::<Vec<_>>());
                            add(score.min(2950), hit);
                        }
                    }
                    for m in active.iter().filter(|m| self.matches(m)) {
                        let sim = vector
                            .and_then(|v| v.memory_similarity(m, min))
                            .map(|score| (score, 0));
                        let text = format!("{}\n{}\n{}", m.title, m.content, m.tags.join(" "));
                        if let Some((score, mut hit)) = matcher.evidence(&text, sim) {
                            hit["field"] = json!("memory");
                            hit["memory_id"] = json!(m.id);
                            hit["kind"] = json!(m.kind);
                            hit["tags"] = json!(m.tags);
                            add(score, hit);
                        }
                    }
                }
            } else {
                add(0, json!({"field":"session","match":"category"}));
            }
            if total > before {
                if active.is_empty() {
                    *counts.entry("unclassified").or_default() += 1;
                }
                for k in active
                    .iter()
                    .map(|m| m.kind.as_str())
                    .collect::<BTreeSet<_>>()
                {
                    *counts.entry(k).or_default() += 1;
                }
            }
        }
        let items = top.into_values().skip(self.offset).collect::<Vec<_>>();
        let end = self.offset + limit;
        let next = (total > end && end <= 10000).then_some(end);
        Ok(
            json!({"items":items,"next_offset":next,"total_hits":total,"session_counts_by_kind":counts,
            "embedding_used":vector.is_some(),"min_similarity":min,"truncated":total>end && next.is_none()}),
        )
    }
}
