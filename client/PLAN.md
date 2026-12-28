# Two clients, one lab

Dyno Lab has a Mac app and, from this branch, a Rust client for Windows and Linux. This is how both keep moving without breaking each other.

## Where things live

| | Mac app | Rust client |
| --- | --- | --- |
| Branch | `main` | `rust-client` |
| Code | everything outside `client/` | `client/` and `.github/workflows/client.yml` only |
| Version | `pyproject.toml` | `client/Cargo.toml` |
| Tags | `v0.6.21` | `client-v0.1.0-preview.5` |
| CI and releases | `ci.yml`, `release.yml` | `client.yml` |
| Updates | Sparkle, from the latest release | downloaded by hand for now |

- Merge `main` into `rust-client` weekly and before each client release. The two touch different files, so this should not conflict.
- Never merge `rust-client` into `main` until the client is at 1.0. That merge is a decision, not routine.
- **Client releases must stay prereleases.** The Mac app updates from `releases/latest`. If a client release became "latest", Mac updates would stop working. `client.yml` creates drafts with `--prerelease --latest=false`; keep the prerelease box ticked when publishing.

## What both share

Tasks, rules, sandbox image and evidence format belong to `dynolab-harness`. Change them there first. Each client then pins a commit and updates when ready.

The Rust client can't drift unnoticed: `tools/conformance.py` labels test episodes with the Python code, and `cargo test` fails if the Rust labels differ in any field.

## Milestones

1. **Agent audits.** Done in preview 1. Command line, one machine per task, goose.
2. **The app, and models.** Done in preview 2, on Windows and Linux: Agents, Evals, Models, Discover, Chat and Performance over the same engine.
3. **Same agent tests as the Mac.** Multi-machine environments (`t4` to `t7`), your own goals and rules, teams of agents, alerts. Second and third agents. gVisor on Windows through its own WSL distribution.
4. **GPU pool built in (Pools).** Built in preview 3: the client can share this computer's GPU, or lead a pool. Tested with the Mac app's own pairing, discovery, tunnel and readings code, and on an NVIDIA GPU with both ends on one computer. Still to do: a real Mac.
5. **Installer.** Code signing and automatic updates, separate from the Mac's.
6. **The remaining screens.** Execution and Router first, since both only need the model server. Then Browser and the assistant. Lab last: it needs activation capture from llama.cpp.

MLX features stay on the Mac. Studies, probes and activation capture come to the Rust client through llama.cpp, where it supports them.

## Retiring `dynolab-windows-client`

It only shares a GPU with a Mac's pool. It is replaced, not extended:

1. Now: security fixes only, and a note in its README pointing here.
2. Milestone 4: the new client speaks the same pool protocol, so existing Macs connect without changes. This step is done once a real Mac has run a model on a GPU shared by the new client.
3. One release later: the Mac app's setup page offers the new client, and the new client can take over an existing pairing.
4. Then the old repository is archived. The Mac app needs no separate GPU client, because every full client can join a pool.
