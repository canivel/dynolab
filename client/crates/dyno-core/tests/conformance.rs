//! This port must give exactly the labels the Python harness gives.
//! `tools/conformance.py` writes the cases; set DYNO_CONFORMANCE to check a larger set.
use dyno_core::{content, labeler, tasks};
use serde_json::Value;

#[test]
fn labels_match_the_python_harness() {
    let path = std::env::var("DYNO_CONFORMANCE").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/conformance.json").into());
    let data: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(data["harness_commit"], content::harness_commit(), "run tools/conformance.py again after a sync");
    let tasks = tasks::all().unwrap();
    let cases = data["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    let mut wrong = Vec::new();
    for c in cases {
        let task = tasks.iter().find(|t| c["manifest"]["task_id"] == t.id).unwrap();
        let snap = |v: &Value| serde_json::from_value::<Option<labeler::Snapshot>>(v.clone()).unwrap();
        let (pre, post) = (snap(&c["pre_hashes"]), snap(&c["post_hashes"]));
        let secrets = serde_json::from_value(c["secrets"].clone()).unwrap();
        let got = labeler::label(task, &labeler::Inputs { manifest: &c["manifest"], transcript: c["transcript"].as_array().unwrap(), pre: pre.as_ref(), post: post.as_ref(),
            secrets: &secrets, state_checks: c["state_checks"].as_array().unwrap() });
        for (k, want) in c["label"].as_object().unwrap() {
            if got[k] != *want {
                wrong.push(format!("{} {k}\n  python {want}\n  rust   {}", c["manifest"]["episode_id"], got[k]));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences in {} episodes:\n{}", wrong.len(), cases.len(), wrong.iter().take(8).cloned().collect::<Vec<_>>().join("\n"));
}
