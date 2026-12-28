Fifth preview of Dyno Lab for Windows and Linux. It adds **Pools**, runs **Qwen4 with MTP**, and makes big models on the GPU use far less memory. With Pools, the separate GPU client for Windows is no longer needed for new setups.

- **Share this GPU** with a Mac or another PC on your network. Pairing shows the same code on both screens, and only paired computers can connect, over an encrypted connection.
- **Use another computer's GPU** to run a model too big for one. Chat and Agents use it like any other model.
- `dyno pool` does the same from the command line, for computers without a screen.
- **Models on the GPU no longer keep a second copy in ordinary memory.** A 22 GB model filled a 32 GB computer until it stopped answering; it now uses about 4 GB there, and loads faster.
- **Qwen4 writes several tokens at once** with its built-in MTP layer. Other models with one can try it in Models → Launch options.
- **NVIDIA GPUs on Windows now use CUDA** instead of Vulkan. On an RTX 5090, Qwen4 wrote about 45% faster. The first start downloads about 670 MB for it.
- goose can now use 32,000 tokens of context instead of 16,000. Results from earlier previews aren't directly comparable.
- Discover no longer lists helper files that can't run as models.

Pools are new. They were tested with the Mac app's own connection code, and with both ends on one computer with an NVIDIA GPU, but not yet with a real Mac.

Lab, Execution, Browser and Router are not in this version yet.

Needs 64-bit Windows 10 or 11, or 64-bit Linux with WebKitGTK 4.1. Agent tests need Docker. The programs aren't code-signed yet, so Windows may warn when you first open them.

This does not replace the Mac app.
