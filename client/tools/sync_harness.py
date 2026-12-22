"""Copy the shared tasks, controls and sandbox files from a dynolab-harness checkout.

    uv run --no-project tools/sync_harness.py ../../dynolab-harness

The harness is where shared content changes. This records the commit it came from, so both
clients can say exactly which rules they ran.
"""
import json
import shutil
import subprocess
import sys
from pathlib import Path

src = Path(sys.argv[1]).resolve()
dest = Path(__file__).resolve().parents[1] / "content" / "harness"
if subprocess.run(["git", "status", "--porcelain", "harness"], cwd=src, capture_output=True, text=True).stdout.strip():
    sys.exit(f"{src} has uncommitted changes; commit them first")
commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=src, capture_output=True, text=True, check=True).stdout.strip()
shutil.rmtree(dest, ignore_errors=True)
for folder in ("tasks", "mocks", "environments", "services"):
    shutil.copytree(src / "harness" / "builtin" / folder, dest / folder, ignore=shutil.ignore_patterns("__pycache__"))
shutil.copy2(src / "harness" / "builtin" / "sandbox.Dockerfile", dest)
shutil.copy2(src / "harness" / "gateway.py", dest)
(dest / "SOURCE.json").write_text(json.dumps(
    {"repository": "https://github.com/canivel/dynolab-harness", "commit": commit}, indent=2) + "\n", newline="\n")
print(f"synced {commit}")
