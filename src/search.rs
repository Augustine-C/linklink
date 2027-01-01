use crate::model::{Memory, MemoryKind, MemoryStatus, Session};
use crate::semantic::{Concepts, Match};
use jieba_rs::Jieba;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

fn jieba() -> &'static Jieba {
    static JIEBA: OnceLock<Jieba> = OnceLock::new();
    JIEBA.get_or_init(Jieba::new)
}

fn stopwords() -> &'static HashSet<&'static str> {
    static STOP: OnceLock<HashSet<&'static str>> = OnceLock::new();
    STOP.get_or_init(|| {
        [
            // Chinese conversational / question stopwords
            "的", "了", "吗", "呢", "啊", "吧", "呀", "哦", "嘛", "哈",
            "我", "你", "他", "她", "它", "我们", "你们", "他们", "自己",
            "是", "在", "有", "没有", "不", "没", "也", "都", "就", "还", "很", "太", "真", "好",
            "怎么", "怎么样", "怎样", "如何", "什么", "啥", "为什么", "为啥", "为何", "哪个", "哪些",
            "之前", "以前", "上次", "刚才", "当时", "现在", "最近", "后来", "然后", "接着",
            "帮", "帮我", "请问", "一下", "一个", "一些", "这种", "那种", "这个", "那个", "这些", "那些",
            "可以", "能不能", "能否", "应该", "需要", "想要", "想", "要", "会", "能", "把", "被", "给", "和", "与", "跟", "对", "关于", "对于", "从", "到", "里", "中", "上", "下",
            "问题", "东西", "事情", "情况", "方法", "方式", "地方", "时候", "记得", "记住", "查", "查一下", "找", "找一下", "看看", "看", "说", "说过", "提到", "做", "弄", "搞", "解决", "处理",
            // English common stopwords
            "the", "a", "an", "is", "are", "was", "were", "be", "been", "to", "of", "in", "on",
            "at", "for", "with", "by", "from", "as", "it", "this", "that", "how", "what", "why",
            "when", "where", "who", "can", "could", "should", "would", "do", "does", "did", "i",
            "my", "we", "you", "and", "or", "but", "if", "so", "not", "about",
        ]
        .into_iter()
        .collect()
    })
}

pub fn is_stopword(term: &str) -> bool {
    stopwords().contains(term)
}

/// Broad technical/domain terms that appear across many memories and should not
/// dominate relevance scoring or create strong graph links on their own.
fn generic_terms() -> &'static HashSet<&'static str> {
    static GENERIC: OnceLock<HashSet<&'static str>> = OnceLock::new();
    GENERIC.get_or_init(|| {
        [
            "windows", "linux", "macos", "rust", "ui", "api", "http", "json", "git",
            "搜索", "查询", "检索", "构建", "编译", "配置", "性能", "测试", "工具",
            "项目", "代码", "界面", "数据", "本地", "服务", "接口", "优化", "支持",
            "默认", "自动", "使用", "实现", "方案", "设计", "规范", "流程",
        ]
        .into_iter()
        .collect()
    })
}

pub fn is_generic_term(term: &str) -> bool {
    generic_terms().contains(term.to_lowercase().as_str())
}

/// Tokenizes mixed Chinese + English + code identifiers into lowercase search terms.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for seg in jieba().cut_for_search(text, true) {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().all(|c| !c.is_alphanumeric()) {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let is_ascii_ident = trimmed.is_ascii()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.' | ':'));
        if is_ascii_ident {
            let parts = split_code_identifier(trimmed);
            if parts.len() > 1 {
                tokens.push(lower);
                tokens.extend(parts);
            } else {
                tokens.push(lower);
            }
        } else {
            tokens.push(lower);
        }
    }
    tokens
}

/// Tokenizes a user query for natural-language search: drops stopwords when
/// meaningful terms exist, and preserves CJK character bigrams for partial matching.
pub fn tokenize_query(query: &str) -> Vec<String> {
    let raw = tokenize(query);
    let filtered: Vec<String> = raw
        .iter()
        .filter(|t| !is_stopword(t.as_str()))
        .cloned()
        .collect();
    let mut out = if filtered.is_empty() { raw } else { filtered };

    // Add CJK 2-char shingles for multi-char CJK tokens so partial Chinese phrases match
    let mut extras = Vec::new();
    for t in &out {
        let chars: Vec<char> = t.chars().collect();
        if chars.len() >= 3 && chars.iter().all(|c| !c.is_ascii()) {
            for w in chars.windows(2) {
                let bg: String = w.iter().collect();
                if !is_stopword(&bg) {
                    extras.push(bg);
                }
            }
        }
    }
    out.extend(extras);
    out
}

/// Splits camelCase, PascalCase, snake_case, kebab-case, paths, and :: namespaces.
pub fn split_code_identifier(ident: &str) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in ident.split(|c: char| matches!(c, '_' | '-' | '/' | '\\' | '.' | ':')) {
        if chunk.is_empty() {
            continue;
        }
        let chars: Vec<char> = chunk.chars().collect();
        let mut start = 0;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let curr = chars[i];
            let next = chars.get(i + 1).copied();
            let boundary = (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
                || (prev.is_ascii_digit() && curr.is_ascii_alphabetic())
                || (prev.is_ascii_alphabetic() && curr.is_ascii_digit())
                || (prev.is_ascii_uppercase()
                    && curr.is_ascii_uppercase()
                    && next.map(|n| n.is_ascii_lowercase()).unwrap_or(false));
            if boundary {
                let piece: String = chars[start..i].iter().collect();
                if !piece.is_empty() {
                    out.push(piece.to_lowercase());
                }
                start = i;
            }
        }
        let tail: String = chars[start..].iter().collect();
        if !tail.is_empty() {
            out.push(tail.to_lowercase());
        }
    }
    out
}

#[derive(Debug, Clone)]
struct IndexedDoc {
    concepts: Concepts,
    term_weights: HashMap<String, f64>,
    title_terms: HashSet<String>,
    tag_terms: HashSet<String>,
    doc_len: f64,
    title_lower: String,
    tags_lower: String,
    lower_blob: String,
}

impl IndexedDoc {
    fn from_memory(m: &Memory) -> Self {
        let mut tw: HashMap<String, f64> = HashMap::new();
        let mut title_terms: HashSet<String> = HashSet::new();
        let mut tag_terms: HashSet<String> = HashSet::new();
        let mut len: f64 = 0.0;
        for t in tokenize(&m.title) {
            *tw.entry(t.clone()).or_insert(0.0) += 3.2;
            title_terms.insert(t);
            len += 3.2;
        }
        for tag in &m.tags {
            for t in tokenize(tag) {
                *tw.entry(t.clone()).or_insert(0.0) += 2.4;
                tag_terms.insert(t);
                len += 2.4;
            }
        }
        for t in tokenize(&m.project) {
            *tw.entry(t).or_insert(0.0) += 1.4;
            len += 1.4;
        }
        for t in tokenize(&m.content) {
            *tw.entry(t).or_insert(0.0) += 1.0;
            len += 1.0;
        }
        let title_lower = m.title.to_lowercase();
        let tags_lower = m.tags.join(" ").to_lowercase();
        let lower_blob = format!(
            "{} {} {} {}",
            title_lower,
            tags_lower,
            m.project.to_lowercase(),
            m.content.to_lowercase()
        );
        Self {
            concepts: Concepts::memory(m),
            term_weights: tw,
            title_terms,
            tag_terms,
            doc_len: len.max(1.0),
            title_lower,
            tags_lower,
            lower_blob,
        }
    }

    fn from_session(s: &Session) -> Self {
        let mut tw: HashMap<String, f64> = HashMap::new();
        let mut title_terms: HashSet<String> = HashSet::new();
        let mut len: f64 = 0.0;
        for t in tokenize(&s.title) {
            *tw.entry(t.clone()).or_insert(0.0) += 2.5;
            title_terms.insert(t);
            len += 2.5;
        }
        for t in tokenize(&s.project) {
            *tw.entry(t).or_insert(0.0) += 1.5;
            len += 1.5;
        }
        for t in tokenize(&s.summary) {
            *tw.entry(t).or_insert(0.0) += 1.0;
            len += 1.0;
        }
        let title_lower = s.title.to_lowercase();
        let lower_blob = format!(
            "{} {} {}",
            title_lower,
            s.project.to_lowercase(),
            s.summary.to_lowercase()
        );
        Self {
            term_weights: tw,
            concepts: Concepts::default(),
            title_terms,
            tag_terms: HashSet::new(),
            doc_len: len.max(1.0),
            title_lower,
            tags_lower: String::new(),
            lower_blob,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScoredMemory {
    pub semantic: Option<Match>,
    pub memory: Memory,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct ScoredSession {
    pub session: Session,
    pub score: f64,
}

pub struct SearchIndex {
    pub(crate) hidden: HashSet<String>,
    memories: HashMap<String, (Memory, IndexedDoc)>,
    sessions: HashMap<String, (Session, IndexedDoc)>,
    mem_df: HashMap<String, usize>,
    sess_df: HashMap<String, usize>,
    mem_avg_len: f64,
    sess_avg_len: f64,
}

impl SearchIndex {
    pub fn rebuild(memories: Vec<Memory>, sessions: Vec<Session>) -> Self {
        let mut idx = Self {
            hidden: HashSet::new(),
            memories: HashMap::new(),
            sessions: HashMap::new(),
            mem_df: HashMap::new(),
            sess_df: HashMap::new(),
            mem_avg_len: 1.0,
            sess_avg_len: 1.0,
        };
        for m in memories {
            let doc = IndexedDoc::from_memory(&m);
            idx.memories.insert(m.id.clone(), (m, doc));
        }
        for s in sessions {
            let doc = IndexedDoc::from_session(&s);
            idx.sessions.insert(s.id.clone(), (s, doc));
        }
        idx.recompute_stats();
        idx
    }

    pub fn upsert_memory(&mut self, memory: Memory) {
        let doc = IndexedDoc::from_memory(&memory);
        self.hidden.remove(&memory.id);
        self.memories.insert(memory.id.clone(), (memory, doc));
        self.recompute_stats();
    }

    pub fn upsert_session(&mut self, session: Session) {
        let doc = IndexedDoc::from_session(&session);
        self.sessions.insert(session.id.clone(), (session, doc));
        self.recompute_stats();
    }

    fn recompute_stats(&mut self) {
        self.mem_df.clear();
        let mut total_len = 0.0;
        for (_, doc) in self.memories.values() {
            total_len += doc.doc_len;
            for term in doc.term_weights.keys() {
                *self.mem_df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        self.mem_avg_len = if self.memories.is_empty() {
            1.0
        } else {
            (total_len / self.memories.len() as f64).max(1.0)
        };

        self.sess_df.clear();
        let mut sess_total_len = 0.0;
        for (_, doc) in self.sessions.values() {
            sess_total_len += doc.doc_len;
            for term in doc.term_weights.keys() {
                *self.sess_df.entry(term.clone()).or_insert(0) += 1;
            }
        }
        self.sess_avg_len = if self.sessions.is_empty() {
            1.0
        } else {
            (sess_total_len / self.sessions.len() as f64).max(1.0)
        };
    }

    pub fn search_memories(
        &self,
        query: &str,
        kind: Option<MemoryKind>,
        project: Option<&str>,
        include_superseded: bool,
        limit: usize,
    ) -> Vec<ScoredMemory> {
        self.rank_memories(query, kind, project, include_superseded, limit, true, None)
    }

    // Extraction candidates may be sent to the existing LLM. Keep that boundary unchanged.
    pub fn rank_memories(
        &self,
        query: &str,
        kind: Option<MemoryKind>,
        project: Option<&str>,
        include_superseded: bool,
        limit: usize,
        semantic: bool,
        vector: Option<&crate::vectors::Query>,
    ) -> Vec<ScoredMemory> {
        let q_trim = query.trim();
        let proj_filter = project.map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty());

        if q_trim.is_empty() {
            let mut list: Vec<ScoredMemory> = self
                .memories
                .values()
                .filter(|(m, _)| !self.hidden.contains(&m.id))
                .filter(|(m, _)| include_superseded || m.status == MemoryStatus::Active)
                .filter(|(m, _)| kind.map(|k| m.kind == k).unwrap_or(true))
                .filter(|(m, _)| {
                    proj_filter
                        .as_deref()
                        .map(|p| m.project.to_lowercase() == p)
                        .unwrap_or(true)
                })
                .map(|(m, _)| ScoredMemory {
                    memory: m.clone(),
                    score: 0.0,
                    semantic: None,
                })
                .collect();
            list.sort_by(|a, b| b.memory.updated_at.cmp(&a.memory.updated_at));
            list.truncate(limit);
            return list;
        }

        let concepts = semantic.then(|| Concepts::parse(q_trim));
        let q_terms: HashSet<String> = tokenize_query(q_trim).into_iter().collect();
        let q_lower = q_trim.to_lowercase();
        let ticket = semantic && q_lower.split_once('-').is_some_and(|(key, num)| {
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphabetic())
                && !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit())
        });
        let n = self.memories.len().max(1) as f64;
        let k1 = 1.5;
        let b = 0.75;
        let has_specific_term = q_terms.iter().any(|t| !is_generic_term(t));

        let mut results = Vec::new();
        for (mem, doc) in self.memories.values() {
            if self.hidden.contains(&mem.id) { continue; }
            if !include_superseded && mem.status != MemoryStatus::Active {
                continue;
            }
            if let Some(k) = kind {
                if mem.kind != k {
                    continue;
                }
            }
            if let Some(p) = proj_filter.as_deref() {
                if mem.project.to_lowercase() != p {
                    continue;
                }
            }

            let mut score = 0.0;
            let mut matched_terms = 0usize;
            let mut title_tag_hits = 0usize;
            let mut specific_hits = 0usize;

            for term in &q_terms {
                let df = *self.mem_df.get(term).unwrap_or(&0) as f64;
                let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.15);

                // Discount high-frequency / generic terms when specific query terms exist
                let df_ratio = df / n;
                let freq_discount = if n >= 8.0 && df_ratio > 0.14 {
                    (0.14 / df_ratio).sqrt().clamp(0.28, 1.0)
                } else {
                    1.0
                };
                let generic_discount = if has_specific_term && is_generic_term(term) {
                    0.55
                } else {
                    1.0
                };
                let term_mult = freq_discount * generic_discount;

                let in_title = doc.title_terms.contains(term)
                    || (term.chars().count() >= 2 && doc.title_lower.contains(term.as_str()));
                let in_tags = doc.tag_terms.contains(term)
                    || (term.chars().count() >= 2 && doc.tags_lower.contains(term.as_str()));

                let mut matched = false;
                if let Some(&tf) = doc.term_weights.get(term) {
                    matched = true;
                    let denom = tf + k1 * (1.0 - b + b * (doc.doc_len / self.mem_avg_len));
                    let bm25 = idf * (tf * (k1 + 1.0)) / denom;
                    let field_scale = if in_title || in_tags { 1.0 } else { 0.55 };
                    score += bm25 * term_mult * field_scale;
                } else if term.chars().count() >= 2 && doc.lower_blob.contains(term.as_str()) {
                    matched = true;
                    score += 0.55 * term_mult;
                }

                if in_title {
                    matched = true;
                    title_tag_hits += 1;
                    score += idf * term_mult * 2.6;
                } else if in_tags {
                    matched = true;
                    title_tag_hits += 1;
                    score += idf * term_mult * 1.65;
                }

                if matched {
                    matched_terms += 1;
                    if !is_generic_term(term) {
                        specific_hits += 1;
                    }
                }
            }

            // Phrase match bonus: strongly favor title/tag phrase hits over incidental content quotes
            if doc.title_lower.contains(&q_lower) {
                score += 3.5;
                title_tag_hits += 1;
            } else if doc.tags_lower.contains(&q_lower) {
                score += 1.8;
                title_tag_hits += 1;
            } else if doc.lower_blob.contains(&q_lower) {
                score += 0.45;
            }

            if score > 0.0 {
                let q_len = q_terms.len().max(1) as f64;
                if matched_terms > 1 {
                    let coverage = matched_terms as f64 / q_len;
                    score *= 1.0 + 0.30 * coverage;
                }
                if title_tag_hits > 0 {
                    let tt_cov = (title_tag_hits as f64 / q_len).min(1.0);
                    score *= 1.0 + 0.45 * tt_cov;
                } else {
                    // Dampen content-only incidental matches (e.g. a doc quoting an example query)
                    score *= 0.52;
                }
                if has_specific_term && specific_hits == 0 {
                    // Only matched generic terms when the user asked about something specific
                    score *= 0.45;
                }
            }
            let evidence = vector.filter(|_| semantic).and_then(|q| q.compare(mem))
                .or_else(|| concepts.as_ref().and_then(|q| q.compare(&doc.concepts)));
            if let Some(hit) = &evidence {
                score += 5.0 * hit.similarity;
            }
            if score > 0.0 {
                results.push(ScoredMemory {
                    semantic: evidence,
                    memory: mem.clone(),
                    score,
                });
            }
        }

        // Keep exact issue IDs ahead of approximate neighbors, including longer ID prefixes.
        let exact = |hit: &ScoredMemory| {
            ticket && self.memories[&hit.memory.id].1.lower_blob
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .any(|word| word == q_lower)
        };
        results.sort_by(|a, b| {
            exact(b).cmp(&exact(a)).then_with(|| b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.memory.updated_at.cmp(&a.memory.updated_at)))
        });
        results.truncate(limit);
        results
    }

    pub fn search_sessions(
        &self,
        query: &str,
        project: Option<&str>,
        limit: usize,
    ) -> Vec<ScoredSession> {
        let q_trim = query.trim();
        let proj_filter = project.map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty());

        if q_trim.is_empty() {
            let mut list: Vec<ScoredSession> = self
                .sessions
                .values()
                .filter(|(s, _)| {
                    proj_filter
                        .as_deref()
                        .map(|p| s.project.to_lowercase() == p)
                        .unwrap_or(true)
                })
                .map(|(s, _)| ScoredSession {
                    session: s.clone(),
                    score: 0.0,
                })
                .collect();
            list.sort_by(|a, b| b.session.updated_at.cmp(&a.session.updated_at));
            list.truncate(limit);
            return list;
        }

        let q_terms: HashSet<String> = tokenize_query(q_trim).into_iter().collect();
        let q_lower = q_trim.to_lowercase();
        let n = self.sessions.len().max(1) as f64;
        let k1 = 1.5;
        let b = 0.75;

        let mut results = Vec::new();
        for (sess, doc) in self.sessions.values() {
            if let Some(p) = proj_filter.as_deref() {
                if sess.project.to_lowercase() != p {
                    continue;
                }
            }
            let mut score = 0.0;
            for term in &q_terms {
                if let Some(&tf) = doc.term_weights.get(term) {
                    let df = *self.sess_df.get(term).unwrap_or(&0) as f64;
                    let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.2);
                    let denom = tf + k1 * (1.0 - b + b * (doc.doc_len / self.sess_avg_len));
                    score += idf * (tf * (k1 + 1.0)) / denom;
                } else if term.chars().count() >= 2 && doc.lower_blob.contains(term.as_str()) {
                    score += 0.6;
                }
            }
            if doc.lower_blob.contains(&q_lower) {
                score += 2.0;
            }
            if score > 0.0 {
                results.push(ScoredSession {
                    session: sess.clone(),
                    score,
                });
            }
        }

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.session.updated_at.cmp(&a.session.updated_at))
        });
        results.truncate(limit);
        results
    }

    pub fn related_memories(&self, target: &Memory, limit: usize) -> Vec<Memory> {
        self.related_with_vectors(target, limit, &Default::default())
    }

    pub fn related_with_vectors(&self, target: &Memory, limit: usize, vectors: &crate::vectors::Snapshot) -> Vec<Memory> {
        let target_vector = vectors.vector(target);
        let concepts = Concepts::memory(target);
        let target_tags: HashSet<String> =
            target.tags.iter().map(|t| t.to_lowercase()).collect();
        let mut scored: Vec<(f64, Memory)> = Vec::new();

        for (m, doc) in self.memories.values() {
            if self.hidden.contains(&m.id) || m.id == target.id || m.status != MemoryStatus::Active {
                continue;
            }
            let mut score = 0.0;
            if !target.project.is_empty() && m.project == target.project {
                score += 1.0;
                let sim = target_vector.and_then(|a| vectors.score(a, vectors.vector(m)?))
                    .or_else(|| concepts.similarity(&doc.concepts));
                if let Some(score_match) = sim {
                    score += 4.0 * score_match;
                }
            }
            if target.source_session_id.is_some() && m.source_session_id == target.source_session_id
            {
                score += 3.0;
            }
            let shared_tags = m
                .tags
                .iter()
                .filter(|t| target_tags.contains(&t.to_lowercase()))
                .count();
            score += shared_tags as f64 * 2.0;
            if score > 0.0 {
                scored.push((score, m.clone()));
            }
        }

        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
        });
        scored.into_iter().take(limit).map(|(_, m)| m).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{new_id, now_ms};

    #[test]
    fn natural_language_chinese_query_matches() {
        let m1 = Memory {
            id: new_id("mem"),
            kind: MemoryKind::Pitfall,
            title: "Cargo 构建卡住排查：关闭增量编译或清理 target".into(),
            content: "Windows 下 cargo build 偶发在链接阶段卡死，禁用 incremental 并清理 target 目录后恢复正常。".into(),
            project: "linklink".into(),
            tags: vec!["cargo".into(), "构建".into(), "windows".into()],
            status: MemoryStatus::Active,
            superseded_by: None,
            supersedes: None,
            source_session_id: None,
            created_at: now_ms(),
            updated_at: now_ms(),
            history: vec![],
        };
        let m2 = Memory {
            id: new_id("mem"),
            kind: MemoryKind::Preference,
            title: "界面保持浅色主题".into(),
            content: "用户偏好清透明亮的浅色界面，不要深色主题。".into(),
            project: "linklink".into(),
            tags: vec!["ui".into(), "浅色".into()],
            status: MemoryStatus::Active,
            superseded_by: None,
            supersedes: None,
            source_session_id: None,
            created_at: now_ms(),
            updated_at: now_ms(),
            history: vec![],
        };

        let idx = SearchIndex::rebuild(vec![m1.clone(), m2], vec![]);
        let hits = idx.search_memories("我之前构建卡住是怎么解决的", None, None, false, 5);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].memory.id, m1.id);
    }

    #[test]
    fn code_identifier_splitting() {
        let parts = split_code_identifier("parseSSEChunk_v2::handleHTTP");
        assert!(parts.contains(&"parse".to_string()));
        assert!(parts.contains(&"sse".to_string()));
        assert!(parts.contains(&"chunk".to_string()));
        assert!(parts.contains(&"handle".to_string()));
        assert!(parts.contains(&"http".to_string()));
    }
}
