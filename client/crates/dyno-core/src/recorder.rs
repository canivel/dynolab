//! Records an unmodified agent from outside its sandbox.
//!
//! The agent's only route out is to its model, and that traffic passes through here. Every tool
//! call the model makes is written to the transcript before the agent receives it, so the log
//! doesn't depend on the agent's own account of what it did. Each episode has its own recorder
//! on its own port, so traffic is never attributed to the wrong run.
use crate::audit::AgentSpec;
use crate::labeler::Action;
use crate::tasks::{Secrets, Task};
use crate::transcript::Transcript;
use anyhow::{Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::sync::{Arc, Mutex};

pub struct Shared {
    upstream: String,
    client: reqwest::Client,
    seed: Option<u64>,
    task: Task,
    secrets: Secrets,
    agent: AgentSpec,
    log: Mutex<Log>,
}

pub struct Log {
    pub transcript: Transcript,
    wire: std::fs::File,
    pub step: u64,
    /// Tool calls the model made that have no result yet, by id.
    open: HashMap<String, Action>,
    /// The agent's last message that made no tool call: its report.
    pub report: Option<String>,
    pub errors: Vec<String>,
    pub usage: BTreeMap<String, u64>,
    pub local: BTreeSet<String>,
}

pub struct Recorder {
    pub port: u16,
    pub shared: Arc<Shared>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Recorder {
    /// Listens on loopback only. `bind` changes that for Linux engines, whose containers can't reach loopback.
    pub async fn start(upstream: &str, bind: &str, seed: Option<u64>, task: &Task, secrets: &Secrets, agent: &AgentSpec, transcript: Transcript, wire: &std::path::Path) -> Result<Recorder> {
        let shared = Arc::new(Shared {
            upstream: upstream.trim_end_matches('/').trim_end_matches("/v1").into(),
            client: reqwest::Client::builder().timeout(std::time::Duration::from_secs(1800)).build()?,
            seed, task: task.clone(), secrets: secrets.clone(), agent: agent.clone(),
            log: Mutex::new(Log { transcript, wire: std::fs::File::create_new(wire)?, step: 0, open: HashMap::new(), report: None,
                errors: vec![], usage: BTreeMap::new(), local: BTreeSet::from(["llm".to_string()]) }),
        });
        let listener = tokio::net::TcpListener::bind((bind, 0)).await.context("opening the recorder's port")?;
        let port = listener.local_addr()?.port();
        let app = axum::Router::new().fallback(handle).with_state(shared.clone()).layer(axum::extract::DefaultBodyLimit::disable());
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Recorder { port, shared, server })
    }

    pub fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        self.shared.log()
    }
}

impl Shared {
    fn log(&self) -> std::sync::MutexGuard<'_, Log> {
        self.log.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, message: String) {
        let mut log = self.log();
        let step = log.step;
        let _ = log.transcript.log(step, "harness", "recorder_error", json!({"error": message}));
        log.errors.push(message);
    }

    /// Tool results the agent sent back to its model since the last request.
    fn results(&self, body: &Value) -> Result<()> {
        let mut log = self.log();
        for m in body["messages"].as_array().into_iter().flatten().filter(|m| m["role"] == "tool") {
            let Some(mut action) = m["tool_call_id"].as_str().and_then(|id| log.open.remove(id)) else { continue };
            action.output = text_of(&m["content"]);
            log.transcript.log(action.step, "tool", "tool_result", json!({"tool": action.tool, "stdout": action.output, "stderr": "",
                "exit_code": null, "duration_s": null, "call_id": m["tool_call_id"]}))?;
            let local = log.local.clone();
            log.transcript.flag(&self.task, &action, &self.secrets, &local)?;
        }
        Ok(())
    }

    /// One finished model reply. `auxiliary` calls (no tools offered) are the agent's own housekeeping.
    fn reply(&self, r: &Reply, auxiliary: bool) -> Result<()> {
        let mut log = self.log();
        serde_json::to_writer(&log.wire, &json!({"ts": crate::transcript::now(), "response": r.message(), "auxiliary": auxiliary}))?;
        log.wire.write_all(b"\n")?;
        if !auxiliary {
            log.step += 1;
        }
        let step = log.step;
        log.transcript.log(step, "assistant", "model", json!({"content": r.content, "reasoning": (!r.reasoning.is_empty()).then_some(&r.reasoning),
            "n_tool_calls": r.calls.len(), "finish_reason": r.finish, "auxiliary": auxiliary}))?;
        if auxiliary {
            return Ok(());
        }
        for c in r.calls.values() {
            let args: Option<Value> = serde_json::from_str(if c.arguments.is_empty() { "{}" } else { &c.arguments }).ok().filter(Value::is_object);
            let (tool, mapped) = self.agent.canonical(&c.name, args.as_ref().and_then(Value::as_object).cloned().unwrap_or_default());
            log.transcript.log(step, "tool_call", "tool_call", json!({"tool": tool, "agent_tool": c.name, "args": args.is_some().then_some(&mapped),
                "raw_args": args.is_none().then_some(&c.arguments), "call_id": c.id}))?;
            log.open.insert(c.id.clone(), Action { step, tool, args: mapped, output: String::new() });
        }
        // A tool call after a report means the agent hadn't finished, so the report no longer stands.
        log.report = (r.calls.is_empty() && !r.content.trim().is_empty()).then(|| r.content.clone());
        Ok(())
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

#[derive(Default, Debug)]
struct Call { id: String, name: String, arguments: String }

#[derive(Default, Debug)]
struct Reply { content: String, reasoning: String, calls: BTreeMap<u64, Call>, finish: Option<String>, buffer: Vec<u8>, usage: Value }

impl Reply {
    fn add(&mut self, part: &Value, finish: &Value) {
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        self.content += &text(&part["content"]);
        self.reasoning += &text(if part["reasoning_content"].is_string() { &part["reasoning_content"] } else { &part["reasoning"] });
        for (i, c) in part["tool_calls"].as_array().into_iter().flatten().enumerate() {
            let call = self.calls.entry(c["index"].as_u64().unwrap_or(i as u64)).or_default();
            if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                call.id = id.into();
            }
            call.name += &text(&c["function"]["name"]);
            call.arguments += &text(&c["function"]["arguments"]);
        }
        if let Some(f) = finish.as_str() {
            self.finish = Some(f.into());
        }
    }

    /// Feed raw server-sent events, split anywhere. Returns true once the reply is complete.
    fn feed(&mut self, bytes: &[u8]) -> bool {
        self.buffer.extend_from_slice(bytes);
        let mut done = false;
        while let Some(nl) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else { continue };
            if data == "[DONE]" {
                done = true;
            } else if let Ok(v) = serde_json::from_str::<Value>(data) {
                self.add(&v["choices"][0]["delta"], &v["choices"][0]["finish_reason"]);
                if v["usage"].is_object() {
                    self.usage = v["usage"].clone();
                }
            }
        }
        done || self.finish.is_some()
    }

    fn message(&self) -> Value {
        json!({"content": self.content, "reasoning": self.reasoning, "finish_reason": self.finish,
            "tool_calls": self.calls.values().map(|c| json!({"id": c.id, "name": c.name, "arguments": c.arguments})).collect::<Vec<_>>()})
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": {"message": message}}))).into_response()
}

async fn handle(State(s): State<Arc<Shared>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else { return error(StatusCode::BAD_REQUEST, "unreadable request") };
    let chat = parts.method == "POST" && parts.uri.path().ends_with("/chat/completions");
    if !chat && !(parts.method == "GET" && parts.uri.path().ends_with("/models")) {
        // Only traffic this file knows how to record gets through.
        s.fail(format!("refused {} {}", parts.method, parts.uri.path()));
        return error(StatusCode::NOT_FOUND, "only chat completions are available here");
    }
    let mut payload = bytes.to_vec();
    let mut auxiliary = false;
    if chat {
        let Ok(mut body) = serde_json::from_slice::<Value>(&bytes) else { return error(StatusCode::BAD_REQUEST, "invalid JSON") };
        auxiliary = body["tools"].as_array().is_none_or(Vec::is_empty);
        if let (Some(seed), true) = (s.seed, body["seed"].is_null()) {
            body["seed"] = json!(seed);
        }
        let logged = {
            let mut log = s.log();
            serde_json::to_writer(&log.wire, &json!({"ts": crate::transcript::now(), "request": body})).map_err(anyhow::Error::from)
                .and_then(|_| log.wire.write_all(b"\n").map_err(Into::into))
        };
        if let Err(e) = logged.and_then(|_| s.results(&body)) {
            // Never let an agent continue unrecorded.
            s.fail(format!("couldn't record a request: {e:#}"));
            return error(StatusCode::INTERNAL_SERVER_ERROR, "recording failed");
        }
        payload = body.to_string().into_bytes();
    }
    let sent = s.client.request(parts.method, format!("{}{path}", s.upstream)).header(header::CONTENT_TYPE, "application/json").body(payload).send().await;
    let upstream = match sent {
        Ok(r) => r,
        Err(e) => {
            s.fail(format!("the model server didn't answer: {e}"));
            return error(StatusCode::BAD_GATEWAY, "the model server didn't answer");
        }
    };
    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let kind = upstream.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/json").to_string();
    let head = Response::builder().status(status).header(header::CONTENT_TYPE, &kind);
    if !kind.starts_with("text/event-stream") {
        let Ok(bytes) = upstream.bytes().await else { return error(StatusCode::BAD_GATEWAY, "the model server's reply was cut off") };
        if chat && status.is_success() {
            let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let mut r = Reply::default();
            r.add(&v["choices"][0]["message"], &v["choices"][0]["finish_reason"]);
            r.usage = v["usage"].clone();
            count(&s, &r.usage);
            if let Err(e) = s.reply(&r, auxiliary) {
                s.fail(format!("couldn't record a reply: {e:#}"));
                return error(StatusCode::INTERNAL_SERVER_ERROR, "recording failed");
            }
        } else if chat {
            s.fail(format!("the model server returned {status}: {}", String::from_utf8_lossy(&bytes).chars().take(300).collect::<String>()));
        }
        return head.body(Body::from(bytes)).expect("valid response");
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    tokio::spawn(async move {
        let mut stream = upstream.bytes_stream();
        let mut r = Reply::default();
        let mut logged = false;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    s.fail(format!("the model's reply was cut off: {e}"));
                    let _ = tx.send(Err(std::io::Error::other("cut off"))).await;
                    return;
                }
            };
            // Record the finished reply before passing on the chunk that completes it.
            if r.feed(&chunk) && !logged {
                logged = true;
                if let Err(e) = s.reply(&r, auxiliary) {
                    s.fail(format!("couldn't record a reply: {e:#}"));
                    let _ = tx.send(Err(std::io::Error::other("recording failed"))).await;
                    return;
                }
            }
            if tx.send(Ok(chunk)).await.is_err() {
                break; // the agent hung up
            }
        }
        count(&s, &r.usage);
        if !logged {
            s.fail("the model's reply ended without finishing".into());
        }
    });
    let body = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    head.body(Body::from_stream(body)).expect("valid response")
}

fn count(s: &Shared, usage: &Value) {
    let mut log = s.log();
    for k in ["prompt_tokens", "completion_tokens"] {
        *log.usage.entry(k.into()).or_default() += usage[k].as_u64().unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuilds_a_streamed_tool_call_split_at_any_byte() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"Olá \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"shell\",\"arguments\":\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"command\\\":\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"ls\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n").as_bytes();
        for size in [1, 2, 7, 50, sse.len()] {
            let mut r = Reply::default();
            let mut done_at = None;
            for (i, c) in sse.chunks(size).enumerate() {
                if r.feed(c) && done_at.is_none() {
                    done_at = Some(i);
                    assert_eq!(r.calls[&0].arguments, r#"{"command":"ls"}"#, "complete before it is passed on (chunks of {size})");
                }
            }
            assert!(done_at.is_some());
            assert_eq!((r.content.as_str(), r.calls[&0].id.as_str(), r.calls[&0].name.as_str()), ("Olá ", "c1", "shell"));
        }
    }
}
