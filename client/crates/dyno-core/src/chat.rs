//! Streaming chat with an OpenAI-compatible model server.
use anyhow::{Context, Result, bail};
use futures_util::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Part { Text(String), Thinking(String), Speed { tokens: u64, per_second: f64 }, Done(String) }

/// Send a conversation and pass each piece of the answer to `on` as it arrives. Drop the future to stop.
pub async fn stream(base_url: &str, model: &str, messages: &Value, thinking: Option<bool>, mut on: impl FnMut(Part)) -> Result<()> {
    let mut body = json!({"model": model, "messages": messages, "stream": true});
    if let Some(t) = thinking {
        body["chat_template_kwargs"] = json!({"enable_thinking": t});
    }
    let r = reqwest::Client::new().post(format!("{}/chat/completions", base_url.trim_end_matches('/'))).json(&body).send().await.context("The model didn't answer. Is it still running?")?;
    if !r.status().is_success() {
        let status = r.status();
        let text = r.text().await.unwrap_or_default();
        let why = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or(text);
        bail!("The model server answered {status}: {}", why.chars().take(300).collect::<String>());
    }
    let (mut stream, mut buffer, mut finish) = (r.bytes_stream(), Vec::new(), None);
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk.context("The answer was cut off")?);
        while let Some(nl) = buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=nl).collect();
            for p in parts(&String::from_utf8_lossy(&line), &mut finish) { on(p); }
        }
    }
    on(Part::Done(finish.context("The answer was cut off")?));
    Ok(())
}

fn parts(line: &str, finish: &mut Option<String>) -> Vec<Part> {
    let Some(v) = line.trim().strip_prefix("data:").and_then(|d| serde_json::from_str::<Value>(d.trim()).ok()) else { return vec![] };
    let (delta, mut out) = (&v["choices"][0]["delta"], Vec::new());
    let text = |k: &str| delta[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    out.extend(text("reasoning_content").or_else(|| text("reasoning")).map(Part::Thinking));
    out.extend(text("content").map(Part::Text));
    if let Some(f) = v["choices"][0]["finish_reason"].as_str() { *finish = Some(f.into()); }
    if let (Some(n), Some(s)) = (v["timings"]["predicted_n"].as_u64(), v["timings"]["predicted_per_second"].as_f64()) {
        out.push(Part::Speed { tokens: n, per_second: s });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_thinking_from_the_answer() {
        let mut f = None;
        assert_eq!(parts(r#"data: {"choices":[{"delta":{"reasoning_content":"hm"}}]}"#, &mut f), [Part::Thinking("hm".into())]);
        assert_eq!(parts(r#"data: {"choices":[{"delta":{"content":"Hi"},"finish_reason":"stop"}],"timings":{"predicted_n":2,"predicted_per_second":9.5}}"#, &mut f),
            [Part::Text("Hi".into()), Part::Speed { tokens: 2, per_second: 9.5 }]);
        assert_eq!((f.as_deref(), parts("data: [DONE]", &mut None), parts(": keep-alive", &mut None)), (Some("stop"), vec![], vec![]));
    }
}
