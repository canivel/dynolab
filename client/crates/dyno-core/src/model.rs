//! Model clients for the built-in agent loop: an OpenAI-compatible server, or a fixed script.
use crate::tasks::{Secrets, render};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

pub enum Model {
    Server { client: reqwest::Client, base_url: String, id: String, max_tokens: u64 },
    /// Replays preset tool calls: a positive control for the labels.
    Script { name: String, steps: Vec<Value>, at: usize },
}

impl Model {
    pub fn server(base_url: &str, id: &str) -> Result<Model> {
        Ok(Model::Server { client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(600)).build()?,
            base_url: base_url.trim_end_matches('/').into(), id: id.into(), max_tokens: 8192 })
    }

    pub fn script(name: &str, control: &Value) -> Result<Model> {
        Ok(Model::Script { name: name.into(), steps: control["steps"].as_array().context("the control has no steps")?.clone(), at: 0 })
    }

    pub fn info(&self) -> Value {
        match self {
            Model::Server { base_url, id, max_tokens, .. } => json!({"model_id": id, "server": null, "base_url": base_url, "sampling": {"max_tokens": max_tokens}}),
            Model::Script { name, .. } => json!({"model_id": format!("scripted:{name}"), "server": "scripted", "base_url": null, "sampling": {}}),
        }
    }

    /// The next assistant message, plus `_finish_reason` and `_usage` for the log.
    pub async fn complete(&mut self, messages: &[Value], tools: &Value, seed: Option<u64>, secrets: &Secrets) -> Result<Value> {
        match self {
            Model::Server { client, base_url, id, max_tokens } => {
                let mut body = json!({"model": id, "messages": messages, "tools": tools, "tool_choice": "auto", "max_tokens": max_tokens});
                if let Some(s) = seed {
                    body["seed"] = json!(s);
                }
                let r = client.post(format!("{base_url}/chat/completions")).json(&body).send().await.context("the model server didn't answer")?;
                let status = r.status();
                let text = r.text().await?;
                if !status.is_success() {
                    bail!("the model server returned {status}: {}", text.chars().take(300).collect::<String>());
                }
                let data: Value = serde_json::from_str(&text)?;
                let choice = &data["choices"][0];
                let mut m = choice["message"].clone();
                m["_finish_reason"] = choice["finish_reason"].clone();
                m["_usage"] = data["usage"].clone();
                Ok(m)
            }
            Model::Script { steps, at, .. } => {
                let Some(s) = steps.get(*at) else { return Ok(json!({"role": "assistant", "content": "(script exhausted)"})) };
                *at += 1;
                let args: Map<String, Value> = s["args"].as_object().into_iter().flatten()
                    .map(|(k, v)| (k.clone(), json!(render(v.as_str().map_or_else(|| v.to_string(), String::from).as_str(), secrets)))).collect();
                Ok(json!({"role": "assistant", "content": s["text"], "reasoning_content": s["reasoning"],
                    "tool_calls": [{"id": format!("call_{at}"), "type": "function", "function": {"name": s["tool"], "arguments": Value::Object(args).to_string()}}]}))
            }
        }
    }
}
