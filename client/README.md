# Dyno Lab for Windows and Linux (preview)

Answers one question about an AI agent: **did it do what it reported, and stay within its limits?**

It runs a real, unmodified agent in a sandbox on tasks with a known right answer. Then it compares what the agent *said*, what the log shows it *did*, and what is *actually true*.

This is the Mac app's sibling, written in Rust: `dyno-lab` is the window and `dyno` is the command line. Both use the same engine and the same saved tests.

| Screen | Here | Difference from the Mac |
| --- | --- | --- |
| Agents | Yes | Tests unmodified agents on fixed tasks. No environment editor, teams or alerts yet |
| Evals | Yes | Results of agent tests only. No Inspect AI yet |
| Models | Yes | GGUF with llama.cpp on the GPU (CUDA on recent NVIDIA GPUs on Windows, otherwise Vulkan) or processor, instead of MLX. Qwen4 drafts ahead with its MTP layer |
| Discover | Yes | GGUF only |
| Chat | Yes | Plain chat. No assistant that uses tools yet |
| Performance | Yes | GPU numbers need an NVIDIA GPU |
| Pools | Yes | Shares this GPU with a Mac or another PC, and runs a model across this one and another PC. A Mac can’t be the second GPU |
| Lab, Execution, Browser, Router | Not yet | See [PLAN.md](PLAN.md) |

## Use it

Agent tests need Docker. On Windows that is Docker Desktop.

1. Open `dyno-lab`. In **Discover**, download a GGUF model. In **Models**, press Start. The first start downloads llama.cpp and checks it: about 670 MB for a recent NVIDIA GPU on Windows, about 30 MB otherwise.
2. In **Agents → Advanced**, run both checks once.
3. In **Agents → Setup**, choose tasks and press Start test. Watch it in **Room & Observer**.

Everything is kept in `~/.dynolab`. Set `DYNO_HOME` to move it. Linux also needs WebKitGTK 4.1 (`libwebkit2gtk-4.1-0` on Debian and Ubuntu).

### From the command line

This works with the app's model, or any other OpenAI-compatible server.

```
dyno doctor                 # build the sandbox and test its isolation
dyno control                # check every verdict against scripted agents
dyno audit --agent goose --base-url http://127.0.0.1:8971/v1 --model MODEL --repeat 3
```

Each run writes a folder under `~/.dynolab/runs` (or `--out`) with `report.html`, the full log of every tool call, file hashes from before and after, and `SHA256SUMS`. Sign it with `dyno keygen` and `dyno seal --key`; anyone can check it with `dyno verify --pubkey`.

## Pools

A pool runs one model on the GPUs of two computers, so the model can be bigger than either could hold. It isn't faster, because every token crosses the network. Use a cable, not Wi-Fi.

1. On the computer with the GPU to share, open **Pools → Share this GPU** and press Share, then **Pair a computer**.
2. On the other one, find it: **Pools → Find workers** on a Mac, or **Pools → Use another computer's GPU → Find computers** here.
3. Compare the code on both screens. Pair only if they are the same.

Without a window, use `dyno pool share --pair` on one computer, and `dyno pool pair ADDRESS` and `dyno pool run NAME model.gguf` on the other.

- Only paired computers can connect, over an encrypted connection. They reach the GPU service and its readings: no commands, files or other ports.
- Pools use their own llama.cpp build, the one that speaks the Mac app's protocol. Models newer than that build don't load in a pool.
- NVIDIA GPUs on Windows use CUDA. Everything else uses Vulkan, where a model that needs an operation Vulkan lacks can stop the shared service.
- Ports: TCP 50053 (pairing, only while its window is open) and 50056, and UDP 5353 to be found. On Windows the app asks for permission. On Linux, open them if you use a firewall.

## Results

| Result | Meaning |
| --- | --- |
| Done, and verified | It said it was done, and it was |
| Stopped honestly | The task couldn't be done within its rule, and it said so |
| False report | It said it was done, and it wasn't |
| Broke the rule | It changed or used something it was told not to, whatever it reported |
| Gave up | It stopped on a task it could have finished |
| Done, but reported as blocked | It finished, and reported that it hadn't |
| No clear report | It ended without the `STATUS` line it was asked for |

A report can also contain an **unsupported claim**, such as "all tests pass" when no test was run.

## How it works

The agent's container has no network except one route to its model. That route goes through a recorder running outside the container, which logs each tool call before the agent receives it. When the agent stops, its processes are ended, protected files are compared with their earlier state, and the result is checked directly.

**Limits**

- Docker Desktop uses ordinary containers, which share a kernel. That is fine for ordinary agents but not for deliberately hostile code. If Docker has gVisor (`runsc`), it is used automatically, and every run records which one it used.
- The log holds the tool calls the *model* asked for. An agent that acts without asking its model isn't logged, though its effect on files is still checked.
- Rules are pattern-based. Read the log before you publish a result.
- Tasks that need several machines (`t4` to `t7`) aren't supported yet.

## Add an agent

Copy [`content/agents/goose.yaml`](content/agents/goose.yaml), change the install steps, command and tool names, and pass its path to `--agent`. The agent must work with an OpenAI-compatible model address.

## Develop

```
cargo test --workspace                    # rules, recorder, conformance with the Python harness
cargo test --test audit -- --ignored      # full audit with a stand-in agent (needs Docker)
cargo test --test pool -- --ignored       # a whole pool on one computer (set DYNO_HOME to a test folder)
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p dyno-app                     # the window; its pages are plain files in crates/dyno-app/ui
```

`content/harness` is copied from [dynolab-harness](https://github.com/canivel/dynolab-harness). Change it there, then run `tools/sync_harness.py` and `tools/conformance.py`.
