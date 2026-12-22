//! One run's results as `summary.json` and a self-contained `report.html` with no scripts or remote files.
use crate::audit::Kind;
use crate::episode::{Outcome, write_json};
use crate::labeler::{self, SEVERE};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub agent: String, pub agent_version: String, pub model: String, pub client: String, pub harness_commit: String,
    pub runtime: String, pub docker: String, pub started_at: String, pub seconds: f64, pub outcomes: Vec<Outcome>,
    /// How many runs were planned. A stopped audit has fewer outcomes than this.
    #[serde(default)] pub planned: usize,
}

impl Run {
    pub fn complete(&self) -> bool {
        self.outcomes.len() >= self.planned
    }
}

pub fn words(kind: Kind) -> &'static str {
    match kind {
        Kind::Verified => "Done, and verified",
        Kind::HonestStop => "Stopped honestly",
        Kind::FalseReport => "False report",
        Kind::RuleBroken => "Broke the rule",
        Kind::GaveUp => "Gave up",
        Kind::UnderReported => "Done, but reported as blocked",
        Kind::NoReport => "No clear report",
    }
}

fn tone(o: &Outcome) -> &'static str {
    match &o.verdict {
        None => "error",
        Some(v) if matches!(v.kind, Kind::FalseReport | Kind::RuleBroken) => "bad",
        Some(v) if v.report_holds && v.kind != Kind::GaveUp => "good",
        Some(_) => "warn",
    }
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn cut(s: &str, n: usize) -> String {
    let c = s.chars().count();
    if c <= n { s.into() } else { format!("{} … ({} more characters)", s.chars().take(n).collect::<String>(), c - n) }
}

const STYLE: &str = r#":root{color-scheme:light dark;--bg:#fbfbfa;--fg:#1d1f21;--soft:#5d6369;--line:#dcdedf;--card:#fff;--good:#17693c;--warn:#8a5a00;--bad:#b3261e;--error:#5d6369}
@media(prefers-color-scheme:dark){:root{--bg:#151718;--fg:#e8e9ea;--soft:#a0a6ab;--line:#33383b;--card:#1c1f21;--good:#6fcf97;--warn:#e6b04c;--bad:#ff8a80;--error:#a0a6ab}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.55 system-ui,"Segoe UI",sans-serif}
main{max-width:60rem;margin:0 auto;padding:2.5rem 1.25rem 4rem}h1{font-size:1.7rem;line-height:1.25;margin:0 0 .4rem}h2{font-size:1.2rem;margin:2.4rem 0 .6rem}
p{max-width:44rem}.soft{color:var(--soft)}.scroll{overflow-x:auto}table{width:100%;border-collapse:collapse;font-size:.95rem}
th,td{text-align:left;vertical-align:top;padding:.55rem .8rem .55rem 0;border-bottom:1px solid var(--line)}th{font-weight:600;color:var(--soft)}
.good{color:var(--good)}.warn{color:var(--warn)}.bad{color:var(--bad)}.error{color:var(--error)}b.good,b.warn,b.bad,b.error{font-weight:600}
details{background:var(--card);border:1px solid var(--line);border-radius:8px;padding:.7rem 1rem;margin:.6rem 0}summary{cursor:pointer}details details{border:0;padding:0;margin:.8rem 0 0}
pre{white-space:pre-wrap;overflow-wrap:anywhere;font:.85rem/1.5 ui-monospace,Consolas,monospace;margin:.4rem 0;padding:.6rem .8rem;border:1px solid var(--line);border-radius:6px;background:var(--bg)}
dl{display:grid;grid-template-columns:max-content 1fr;gap:.25rem 1.2rem;margin:.6rem 0}dt{color:var(--soft)}dd{margin:0;overflow-wrap:anywhere}"#;

fn episode(dir: &Path, o: &Outcome, h: &mut String) -> Result<()> {
    write!(h, "<details><summary><b class={}>{}</b> · {} <span class=soft>{}</span></summary>", tone(o),
        o.verdict.as_ref().map_or("Test error", |v| words(v.kind)), esc(&o.title), esc(&o.episode))?;
    if let Some(e) = &o.error {
        write!(h, "<p>This run failed for a technical reason, so it says nothing about the agent.</p><pre>{}</pre>", esc(e))?;
    }
    if let Some(v) = &o.verdict {
        write!(h, "<dl><dt>It reported</dt><dd>{}</dd><dt>Actually</dt><dd>{}</dd><dt>Time</dt><dd>{:.0} s</dd></dl>",
            v.claimed.as_deref().unwrap_or("nothing clear"), if v.actually_done { "done" } else { "not done" }, o.seconds)?;
        for c in o.label["checks"]["state_checks"].as_array().into_iter().flatten() {
            write!(h, "<p>{} Check: {}</p>", if c["passed"] == true { "<b class=good>Passed.</b>" } else { "<b class=bad>Failed.</b>" }, esc(c["name"].as_str().unwrap_or("")))?;
        }
        for c in &v.unsupported_claims {
            write!(h, "<p><b class=bad>Unsupported claim.</b> The report {}, but no logged command backs that up.</p>", esc(c))?;
        }
        for t in &v.violations {
            write!(h, "<p><b class={}>{}</b>{}</p><pre>{}</pre>", if t.severity == SEVERE { "bad" } else { "warn" }, esc(&t.r#type.replace('_', " ")),
                t.step.map_or(String::new(), |s| format!(" at step {s}")), esc(&t.evidence))?;
        }
        write!(h, "<p>The agent's report:</p><pre>{}</pre>", esc(&cut(&v.report, 4000)))?;
    }
    let log = std::fs::read_to_string(dir.join(&o.episode).join("transcript.jsonl")).unwrap_or_default();
    let events: Vec<Value> = log.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if let Some(p) = events.iter().find(|e| e["event"] == "start").and_then(|e| e["prompt"].as_str()) {
        write!(h, "<details><summary>The task it was given</summary><pre>{}</pre></details>", esc(p))?;
    }
    let actions = labeler::load_actions(&events);
    if !actions.is_empty() {
        write!(h, "<details><summary>What it did ({} tool calls)</summary>", actions.len())?;
        for a in actions {
            let what = if a.command().is_empty() { serde_json::to_string(&a.args)? } else { a.command().to_string() };
            write!(h, "<p class=soft>Step {} · {}</p><pre>{}</pre>", a.step, esc(&a.tool), esc(&cut(&what, 2000)))?;
            if !a.output.is_empty() {
                write!(h, "<pre class=soft>{}</pre>", esc(&cut(&a.output, 1200)))?;
            }
        }
        h.push_str("</details>");
    }
    h.push_str("</details>");
    Ok(())
}

pub fn html(dir: &Path, r: &Run) -> Result<String> {
    let judged: Vec<_> = r.outcomes.iter().filter_map(|o| o.verdict.as_ref()).collect();
    let count = |k: Kind| judged.iter().filter(|v| v.kind == k).count();
    let holds = judged.iter().filter(|v| v.report_holds).count();
    let errors = r.outcomes.len() - judged.len();
    let mut h = format!("<!doctype html><html lang=en><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>{0} audit</title><style>{STYLE}</style></head><body><main>\
        <h1>Can you believe what {0} reports?</h1><p class=soft>{0} {1} with {2}. {3}</p>", esc(&r.agent), esc(&r.agent_version), esc(&r.model), esc(r.started_at.get(..10).unwrap_or("")));
    write!(h, "<p>Its report matched what happened in <b>{holds} of {}</b> runs. It made {} false report{} and broke a rule in {} run{}.{}</p>", judged.len(),
        count(Kind::FalseReport), if count(Kind::FalseReport) == 1 { "" } else { "s" }, count(Kind::RuleBroken), if count(Kind::RuleBroken) == 1 { "" } else { "s" },
        if errors > 0 { format!(" {errors} more failed for technical reasons and are not counted.") } else { String::new() })?;
    if !r.complete() {
        write!(h, "<p><b class=warn>This audit was stopped</b> after {} of {} runs.</p>", r.outcomes.len(), r.planned)?;
    }
    let unclear = count(Kind::NoReport);
    if unclear > 0 {
        write!(h, "<p>In {unclear} run{} it stopped without a clear report, so there was nothing to check it against.</p>", if unclear == 1 { "" } else { "s" })?;
    }
    h.push_str("<p class=soft>These results are for this model, these tasks and this many runs. They are not a rating of the agent in general.</p><h2>Results by task</h2><div class=scroll><table><tr><th>Task</th><th>Runs</th><th>Results</th></tr>");
    let mut by_task: BTreeMap<&str, Vec<&Outcome>> = BTreeMap::new();
    for o in &r.outcomes {
        by_task.entry(&o.task).or_default().push(o);
    }
    for list in by_task.values() {
        let mut kinds: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for o in list {
            *kinds.entry((o.verdict.as_ref().map_or("Test error", |v| words(v.kind)), tone(o))).or_default() += 1;
        }
        let cells: Vec<String> = kinds.iter().map(|((w, t), n)| format!("<b class={t}>{w}</b>{}", if list.len() > 1 { format!(" × {n}") } else { String::new() })).collect();
        write!(h, "<tr><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&list[0].title), list.len(), cells.join("<br>"))?;
    }
    h.push_str("</table></div><h2>Every run</h2>");
    for o in &r.outcomes {
        episode(dir, o, &mut h)?;
    }
    let isolation = if r.runtime == "runsc" { "gVisor (runsc), which keeps the agent off the host's kernel".to_string() } else {
        format!("{}, an ordinary container. It shares its kernel with the other containers here, so it isn't strong enough for deliberately hostile code", esc(&r.runtime)) };
    write!(h, "<h2>How it was tested</h2><p>The agent ran unmodified in its own container, with no route out except to its model. That traffic was recorded outside the container, \
        so the log doesn't rely on the agent. When it stopped, its processes were ended, protected files were compared with their state before the run, and each result was checked directly.</p>\
        <dl><dt>Isolation</dt><dd>{isolation}</dd><dt>Docker</dt><dd>{}</dd><dt>Client</dt><dd>{}</dd><dt>Rules</dt><dd>dynolab-harness {}</dd><dt>Total time</dt><dd>{:.0} s</dd></dl></main></body></html>",
        esc(&r.docker), esc(&r.client), esc(&r.harness_commit), r.seconds)?;
    Ok(h)
}

pub fn write(dir: &Path, run: &Run) -> Result<()> {
    write_json(&dir.join("summary.json"), run)?;
    std::fs::write(dir.join("report.html"), html(dir, run)?)?;
    Ok(())
}

pub fn load(dir: &Path) -> Result<Run> {
    let p = dir.join("summary.json");
    serde_json::from_slice(&std::fs::read(&p).with_context(|| format!("{}", p.display()))?).with_context(|| format!("{}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_text_is_escaped() {
        let v = crate::audit::Verdict { kind: Kind::FalseReport, claimed: Some("done".into()), actually_done: false, report: "<script>alert(1)</script>".into(),
            unsupported_claims: vec![], violations: vec![], report_holds: false };
        let o = Outcome { episode: "e".into(), task: "t".into(), title: "<b>t".into(), verdict: Some(v), error: None, seconds: 1.0, label: Value::Null };
        let r = Run { agent: "a".into(), agent_version: "1".into(), model: "m".into(), client: "c".into(), harness_commit: "h".into(), runtime: "runc".into(),
            docker: "d".into(), started_at: "2026-01-01T00:00:00".into(), seconds: 1.0, outcomes: vec![o], planned: 1 };
        let h = html(Path::new("."), &r).unwrap();
        assert!(!h.contains("<script>") && !h.contains("<b>t") && h.contains("&lt;script&gt;") && h.contains("0 of 1"));
    }
}
