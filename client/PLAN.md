# Two clients, one lab

Dyno Lab has a Mac app and, from this branch, a Rust client for Windows and then Linux. This is how both keep moving without breaking each other.

## Where things live

| | Mac app | Rust client |
| --- | --- | --- |
| Branch | `main` | `rust-client` |
| Code | everything outside `client/` | `client/` and `.github/workflows/client.yml` only |
| Version | `pyproject.toml` | `client/Cargo.toml` |
| Tags | `v0.6.21` | `client-v0.1.0-preview.1` |
| CI and releases | `ci.yml`, `release.yml` | `client.yml` |
| Updates | Sparkle, from the latest release | downloaded by hand for now |

- Merge `main` into `rust-client` weekly and before each client release. The two touch different files, so this should not conflict.
- Never merge `rust-client` into `main` until the client is at 1.0. That merge is a decision, not routine.
- **Client releases must stay prereleases.** The Mac app updates from `releases/latest`. If a client release became "latest", Mac updates would stop working. `client.yml` creates drafts with `--prerelease --latest=false`; keep the prerelease box ticked when publishing.

## What both share

Tasks, rules, sandbox image and evidence format belong to `dynolab-harness`. Change them there first. Each client then pins a commit and updates when ready.

The Rust client can't drift unnoticed: `tools/conformance.py` labels test episodes with the Python code, and `cargo test` fails if the Rust labels differ in any field.

## Milestones

1. **Agent audits** (this preview). Command line, one machine per task, goose.
2. **Same tests as the Mac.** Multi-machine environments (`t4` to `t7`), then teams of agents. Second and third agents. gVisor on Windows through its own WSL distribution.
3. **The app.** A window over the same engine: set up, run, watch and read results. Installer, code signing and automatic updates.
4. **Models.** Download and run GGUF models with llama.cpp on NVIDIA, AMD or CPU. Serve the same `/v1` API as the Mac.
5. **GPU pool built in.** The client can share this computer's GPU with a pool, or lead one.
6. **Linux release.** CI already builds and tests the engine on Linux at every step.

MLX features stay on the Mac. Studies, probes and activation capture come to the Rust client through llama.cpp, where it supports them.

## Retiring `dynolab-windows-client`

It only shares a GPU with a Mac's pool. It is replaced, not extended:

1. Now: security fixes only, and a note in its README pointing here.
2. Milestone 5: the new client speaks the same pool protocol, so existing Macs connect without changes. Tested against a real Mac pool on this hardware.
3. One release later: the Mac app's setup page offers the new client, and the new client can take over an existing pairing.
4. Then the old repository is archived. The Mac app needs no separate GPU client, because every full client can join a pool.
