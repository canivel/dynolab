# Unreleased

Changes merged to `main` since the last release. Each PR adds its line here, under the heading for the part of Dyno it changes, written for the people who use Dyno. At release time this file becomes the new `release-notes.md`, and is reset to this header.

## Models

- **Qwen4.** Dyno now loads Qwen4 models in MLX format, such as `mlx-community/Qwen4-35B-A3B-4bit-text`: in Models, Chat, `dyno serve` and `dyno launch`, with tool calling, thinking and prompt caching. On an M5 Max the 4-bit 35B model generates about 70 tokens per second. The MLX library has no release with this architecture yet, so Dyno carries the model code from its main branch (about 150 KB; the weights are still a separate download). Qwen3.8-Flash-Next (`qwen4_exp`) loads the same way. Speculative decoding is off for these models: Dyno has no drafter for them yet, and the server says so when it starts. MLX itself is updated to 0.32.5.
- **A model Dyno can't load says so before you start it.** The Models list marks a downloaded model whose architecture this version doesn't have ("unsupported model type …"), and Start explains it, where before the server started and then failed. `dyno models` and `dyno launch` say the same.
- **GGUF load errors name the cause.** When llama.cpp can't load a GGUF file, Dyno now reports the reason and not llama.cpp's last log line. For a file newer than the llama.cpp in the app, it says so and what to do. Qwen4 GGUF files are in that group: the app's llama.cpp predates Qwen4, so use an MLX build of the model.
- **Drafters are found for models downloaded without their README.** Dyno and `mlx_lm` download only a model's weights and configuration, and the Hugging Face library now calls such a copy incomplete; Dyno then couldn't find the model's folder, so it looked for no drafter and used no tool-calling fix for it. It reads the cache folder itself now.

## Lab

- **Activations, interventions and probes on Qwen4.** `inspect`, `compare`, `probe`, `sae` and `patch_sweep` run on Qwen4 at `block_output` and `attn_output`, and a served Qwen4 model can be inspected in research mode. Qwen4 carries four residual streams side by side (hyper-connections), so a block output is all four: its width is four times the hidden size, and results say so (`hook_details.streams`). The logit lens reads a layer through the model's own stream mixer. The MLP hooks and Neurons jobs don't work on Qwen4, whose MLPs are mixtures of experts: the Neurons form says so when you pick such a model, and a job is refused before it's queued.
- **`attn_output` on linear-attention layers.** In hybrid models (Qwen3.5 to Qwen4) most layers have a linear-attention sublayer, and `attn_output` on one of those was refused. It reads that sublayer's output now.
- **A job on a model the runtime can't load is refused when you submit it**, with the model type named, where before it was queued and failed in the worker.
