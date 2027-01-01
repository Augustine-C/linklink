use crate::config::LlmConfig;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
    max_tokens: u32,
    temperature: f32,
}

#[derive(Debug, Deserialize)]
struct SseChunk {
    #[serde(default)]
    choices: Vec<SseChoice>,
}

#[derive(Debug, Deserialize)]
struct SseChoice {
    #[serde(default)]
    delta: SseDelta,
}

#[derive(Debug, Default, Deserialize)]
struct SseDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    reasoning_content: Option<String>,
}

/// Incremental SSE parser that safely handles UTF-8 multi-byte characters split across network chunks.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    pub content: String,
    pub done: bool,
}

impl SseParser {
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            self.process_line(line.trim());
        }
    }

    pub fn finish(&mut self) {
        if !self.buf.is_empty() {
            let rest = std::mem::take(&mut self.buf);
            let line = String::from_utf8_lossy(&rest);
            self.process_line(line.trim());
        }
    }

    fn process_line(&mut self, line: &str) {
        if line.is_empty() || line.starts_with(':') {
            return;
        }
        let Some(data) = line.strip_prefix("data:") else {
            return;
        };
        let payload = data.trim();
        if payload == "[DONE]" {
            self.done = true;
            return;
        }
        if let Ok(chunk) = serde_json::from_str::<SseChunk>(payload) {
            for choice in chunk.choices {
                if let Some(text) = choice.delta.content {
                    self.content.push_str(&text);
                }
            }
        }
    }
}

pub struct LlmClient {
    http: reqwest::Client,
    cfg: LlmConfig,
    exact_max_tokens: bool,
}

impl LlmClient {
    pub(crate) fn for_dream(cfg: LlmConfig) -> Result<Self, String> {
        let http = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15)).build()
            .map_err(|_| "无法创建整理客户端".to_string())?;
        Ok(Self { http, cfg, exact_max_tokens: true })
    }

    pub fn new(cfg: LlmConfig) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http, cfg, exact_max_tokens: false }
    }

    pub async fn test_chat(mut self, messages: Vec<ChatMessage>) -> Result<String, String> {
        self.exact_max_tokens = true;
        self.chat_stream(messages).await
    }

    pub async fn chat_stream(&self, messages: Vec<ChatMessage>) -> Result<String, String> {
        let endpoint = format!(
            "{}/chat/completions",
            self.cfg.base_url.trim_end_matches('/')
        );
        let body = ChatRequest {
            model: self.cfg.model.clone(),
            messages,
            stream: true,
            max_tokens: if self.exact_max_tokens { self.cfg.max_tokens } else { self.cfg.max_tokens.max(512) },
            temperature: 0.2,
        };

        let mut req = self.http.post(&endpoint).json(&body);
        if !self.cfg.api_key.trim().is_empty() {
            req = req.bearer_auth(self.cfg.api_key.trim());
        }

        let resp = req
            .send()
            .await
            .map_err(|e| format!("LLM 请求失败: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let err_body = resp.text().await.unwrap_or_default();
            let snippet: String = err_body.chars().take(300).collect();
            return Err(format!("LLM 返回错误 {}: {}", status.as_u16(), snippet));
        }

        let mut parser = SseParser::default();
        let mut stream = resp.bytes_stream();
        while let Some(item) = stream.next().await {
            let chunk = item.map_err(|e| format!("读取 LLM 流失败: {e}"))?;
            parser.push_bytes(&chunk);
            if parser.done {
                break;
            }
        }
        parser.finish();

        let text = parser.content.trim().to_string();
        if text.is_empty() {
            return Err("LLM 返回内容为空（可能仅输出了推理过程）".to_string());
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_utf8_and_ignores_reasoning_content() {
        let mut parser = SseParser::default();
        let full = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"先思考一下\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"连连看\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"记忆服务\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let bytes = full.as_bytes();
        // Feed 5 bytes at a time so multi-byte Chinese UTF-8 characters are split across chunks
        for chunk in bytes.chunks(5) {
            parser.push_bytes(chunk);
        }
        parser.finish();
        assert!(parser.done);
        assert_eq!(parser.content, "连连看记忆服务");
    }
}
