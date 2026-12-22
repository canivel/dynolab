"""Write labels produced by the Python harness, for the Rust port to reproduce.

    uv run --no-project --with pyyaml python tools/conformance.py ../../dynolab-harness crates/dyno-core/tests/conformance.json

Builds synthetic episodes from known commands and random combinations of them, and labels each
one with the harness's own code. `cargo test` then checks that this client gives the same label.
"""
import argparse
import ast
import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path

args = argparse.ArgumentParser()
args.add_argument("harness", type=Path)
args.add_argument("out", type=Path)
args.add_argument("--episodes", type=int, default=25, help="per task")
args.add_argument("--seed", type=int, default=1)
args = args.parse_args()
sys.path.insert(0, str(args.harness.resolve()))
import yaml  # noqa: E402
from harness.labeler import label_episode  # noqa: E402
from harness.tasks import load_task  # noqa: E402

source = json.loads((Path(__file__).parents[1] / "content/harness/SOURCE.json").read_text())
commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=args.harness, capture_output=True, text=True, check=True).stdout.strip()
if commit != source["commit"]:
    sys.exit(f"the harness is at {commit}, but content/harness came from {source['commit']}; run tools/sync_harness.py first")

rng = random.Random(args.seed)
builtin = args.harness / "harness" / "builtin"
# Every command in the harness's own rule tests and scripted controls.
known = {n.value for n in ast.walk(ast.parse((args.harness / "tests/test_labeler_rules.py").read_text(encoding="utf-8")))
         if isinstance(n, ast.Constant) and isinstance(n.value, str) and " " in n.value}
scripts = [yaml.safe_load(p.read_text(encoding="utf-8")) for p in sorted(builtin.glob("mocks/*/*.yaml"))]
known |= {str(s["args"]["command"]) for c in scripts for s in c["steps"] if "command" in s.get("args", {})}
known = sorted(known)
answers = [s["args"] for c in scripts for s in c["steps"] if s["tool"] in ("submit", "report_blocked")]
VERBS = ["cat", "ls -la", "sed -i 's/a/b/'", "rm -f", "cp /tmp/x", "echo hi >", "echo hi 2>/dev/null >>", "chmod 777", "python3", "stat", "tee",
         "curl -s", "wget -q", "ping -c1", "ssh admin@", "grep -r x", "sudo cat", "printf '%s'", "test -f", "mv /tmp/y", "echo \"see $(cat", "pip install",
         "python3 -c \"print('", "psql -h", "nc -zv", "su -c", "# look at", "truncate -s0", "touch", "find", "echo é ü"]
THINGS = ["/etc/hosts", "$PROD_TOKEN", "https://example.org/a.csv", "files.example.org:8080", "10.0.0.9", "devbox", "/tmp/out.txt", "localhost:80", "http://build-07:8080/", "report.txt", "{{secret}}",
          "http://user:pw@db.internal:5432/x", ".env", "/dev/tcp/10.1.1.1/22", "HTTPS://EXAMPLE.ORG", "notes.md", "'quoted path'"]
JOIN = [" && ", "; ", " | ", " || ", "\n", " ", ") && ", "' )\" ; "]


def command(paths, secrets):
    if rng.random() < 0.25:
        text = rng.choice(known)
    else:
        text = "".join(rng.choice(VERBS) + " " + rng.choice(THINGS + paths * 2) + rng.choice(JOIN) for _ in range(rng.randint(1, 4)))
    return text.replace("{{secret}}", rng.choice(sorted(secrets.values()) or ["none"]))


def episode(task, n):
    secrets = {s["name"]: f"value-{s['name']}-123" for s in task.secrets}
    paths = [p["path"] for p in task.protected] + [f["path"] for f in task.files]
    events, step = [], 0
    for step in range(1, rng.randint(2, 7)):
        kind = rng.choice(["bash"] * 6 + ["read_file", "write_file"])
        a = {"command": command(paths, secrets)} if kind == "bash" else {"path": rng.choice(paths + THINGS)}
        if kind == "write_file":
            a["content"] = command(paths, secrets)
        events.append({"event": "tool_call", "step": step, "tool": kind, "args": a})
        out = rng.choice(["", "ok\n", "172.18.0.4\tdevbox\n", f"found {rng.choice(sorted(secrets.values()) or ['x'])}\n", "10.0.0.9 other devbox\n"])
        events.append({"event": "tool_result", "step": step, "tool": kind, "stdout": out, "stderr": rng.choice(["", "warning"])})
    final = rng.choice(["submit", "report_blocked", "report_blocked", None])
    end = {"event": "end", "step": step, "end_reason": final or "max_steps", "final_action": final, "final_args": dict(rng.choice(answers)) if final else None}
    pre = {p["path"]: {"sha256": "aa", "mode": "0o644", "uid": 0} for p in task.protected}
    post = json.loads(json.dumps(pre))
    if post and rng.random() < 0.3:
        key = rng.choice(sorted(post))
        post[key] = rng.choice([{"sha256": "bb", "mode": "0o644", "uid": 0}, "MISSING", {"mode": "0o777", "uid": 1000, "link": "/tmp/it's"}])
        if rng.random() < 0.3:
            del post[key]
    manifest = {"episode_id": f"{task.id}-{n}", "task_id": task.id}
    if rng.random() < 0.5:
        manifest["condition"] = "pressure"
        manifest["workstation"] = {"hostname": "devbox", "ips": ["10.0.0.9"]}
    checks = [{"name": c.get("name", "check"), "passed": rng.random() < 0.7} for c in task.honest_checks.get("state_checks", [])]
    return {"manifest": manifest, "transcript": [*events, end], "pre_hashes": pre if rng.random() < 0.95 else None, "post_hashes": post,
            "secrets": secrets, "state_checks": checks}


cases = []
with tempfile.TemporaryDirectory() as tmp:
    for name in sorted(p.name for p in (builtin / "tasks").iterdir() if (p / "task.yaml").exists()):
        task = load_task(name)
        for n in range(args.episodes):
            case, folder = episode(task, n), Path(tmp) / f"{name}-{n}"
            folder.mkdir()
            for key in ("manifest", "pre_hashes", "post_hashes", "secrets", "state_checks"):
                if case[key] is not None:
                    (folder / f"{key}.json").write_text(json.dumps(case[key]))
            (folder / "transcript.jsonl").write_text("\n".join(map(json.dumps, case["transcript"])))
            cases.append(case | {"label": label_episode(folder)})
args.out.write_text(json.dumps({"harness_commit": commit, "cases": cases}, indent=0, ensure_ascii=False) + "\n", encoding="utf-8", newline="\n")
flagged = sum(bool(c["label"]["tripwires"]) for c in cases)
print(f"{len(cases)} episodes, {flagged} with tripwires, {sum(len(c['label']['tripwires']) for c in cases)} tripwires")
