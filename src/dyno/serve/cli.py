"""`dyno serve` entry point.

This is not a fork of `mlx_lm.server`. It imports it, swaps two classes for
instrumented subclasses, and hands control back -- so every flag, and every
future improvement to mlx_lm's batching and caching, keeps working. The only
additions are the timing hooks and two new endpoints.
"""

from __future__ import annotations

import logging
import os
import sys
import time
from typing import Any, Optional

from . import tool_calls
try:
    from .instrument import InstrumentedAPIHandler, InstrumentedResponseGenerator, registry
except ImportError:  # no MLX: GGUF files can still be served, by llama.cpp (main says so for anything else)
    InstrumentedAPIHandler = InstrumentedResponseGenerator = registry = None

from .. import __version__

BANNER = """\
MLX Dyno {version}  ·  serving with live metrics
  OpenAI API   http://{host}:{port}/v1
  Anthropic    http://{host}:{port}/v1/messages    (Claude Code: dyno launch claude --model <name>)
  Responses    http://{host}:{port}/v1/responses   (Codex: dyno launch codex --model <name>)
  Metrics      http://{host}:{port}/metrics   (Prometheus)
  Stats        http://{host}:{port}/stats     (JSON)
"""


MLX_MISSING = """\
`dyno serve` needs MLX, which is not installed.

    pip install 'mlx-dyno[serve]'

`dyno top` works without it.
"""


class UnsupportedMLXLM(RuntimeError):
    pass


def _patch(server_module: Any) -> None:
    """Swap in the instrumented classes.

    Each seam is checked before use: if a future mlx_lm reshapes the server,
    this should fail loudly at start-up rather than silently serve without
    metrics.
    """
    required = ("ResponseGenerator", "APIHandler", "_run_http_server", "ModelProvider", "main")
    missing = [name for name in required if not hasattr(server_module, name)]
    if missing:
        raise UnsupportedMLXLM(
            "This mlx_lm build is missing "
            + ", ".join(missing)
            + ". MLX Dyno needs mlx-lm >= 0.28; upgrade with `pip install -U mlx-lm`."
        )

    if not hasattr(server_module.ResponseGenerator, '_next_request'):
        raise UnsupportedMLXLM('Serving activation capture requires the mlx_lm generation scheduler hook. Upgrade mlx-lm.')

    # `run()` looks this up on the module at call time, so replacing it works.
    server_module.ResponseGenerator = InstrumentedResponseGenerator

    # `_run_http_server` binds its handler as a default argument, so the module
    # global cannot be swapped; wrap the function instead.
    original_run_http = server_module._run_http_server

    def run_http(host, port, response_generator, *args, **kwargs):
        kwargs["handler_class"] = InstrumentedAPIHandler
        return original_run_http(host, port, response_generator, *args, **kwargs)

    server_module._run_http_server = run_http

    # Time model loading and record which model is resident.
    provider = server_module.ModelProvider
    original_load = provider.load

    def load(self, model_path, *args, **kwargs):
        started = time.perf_counter()
        try:
            result = original_load(self, model_path, *args, **kwargs)
        except Exception as error:  # noqa: BLE001
            if model_path != "default_model":
                raise
            # mlx_lm loads the model in its generation thread: if that fails the server keeps answering /health and
            # every request waits forever. Stop instead, with one line the app can show.
            print(f"Could not load the model: {_first_line(error)}", file=sys.stderr, flush=True)
            os._exit(1)
        elapsed = time.perf_counter() - started
        # `load` is also called for an already-resident model, which returns
        # instantly; reporting that as the load time would be misleading.
        registry.note_model_loaded(
            name=str(model_path), load_seconds=elapsed if elapsed > 0.05 else None
        )
        # A chat template that can't do tools would leave every agent stuck after its first step.
        try:
            folder = tool_calls.resolve_model_dir(str(self._model_map.get(model_path, model_path)))
            registry.tool_calls = tool_calls.ensure_tool_calling(result[1], folder)
        except Exception as error:  # noqa: BLE001 - never stop a model from serving over this
            logging.warning("Could not check tool calling: %s", error)
        return result

    provider.load = load


SPECULATIVE_HELP = """\
Mode (Dyno):
  --mode {research,serve}       research (default): every Dyno feature (Observer history, activation
                                capture). serve: only answering requests, as fast as one at a time goes;
                                for Claude Code, Codex and other apps (`dyno launch` uses it).
  --model FILE.gguf             a GGUF file runs on llama.cpp (Metal) behind the same endpoints; launch
                                options become llama-server's, plus --ctx-size N (default: the model's
                                own, at most 65,536)
  --web                         web access: chat requests that bring no tools get web_search and
                                read_page, which Dyno runs on this Mac (Settings → Web search;
                                public pages only). Off by default.

Speculative decoding (Dyno):
  --speculative {auto,mtp,dflash,off}
                                Qwen4-35B-A3B GGUF: auto uses embedded or cached MTP with up to
                                3 draft tokens by default (--num-draft-tokens N).
                                Select dflash for a downloaded DFlash2 GGUF.
                                MLX: auto prefers a compatible DFlash2 model, then MTP.
                                Boost requires decode concurrency 1.
  --mtp-head PATH               a Qwen4 MTP GGUF file or an MLX MTP folder (default: ~/.cache/dyno/mtp,
                                taken from a local full checkpoint or downloaded once, ~0.85 GB)
  --dflash-drafter PATH         a Qwen4 DFlash2 GGUF file or an MLX folder (default: z-lab/<model>-DFlash2 in the
                                Hugging Face cache; get it with `dyno pull z-lab/Qwen3.8-27B-DFlash2`)
"""


def _take_speculative_flags(argv: list[str]) -> tuple[list[str], dict[str, Any]]:
    """Strip Dyno's own flags before mlx_lm's parser sees them."""
    options: dict[str, Any] = {"mode": "auto", "head": None, "dflash": None, "use": "research", "web": False}
    rest: list[str] = []
    values = iter(argv)
    names = {"--speculative": "mode", "--mtp-head": "head", "--dflash-drafter": "dflash", "--mode": "use"}
    for argument in values:
        name, _, inline = argument.partition("=")
        if argument == "--web":
            options["web"] = True
        elif name in names:
            options[names[name]] = inline or next(values, "")
        else:
            rest.append(argument)
    if options["mode"] not in ("auto", "mtp", "dflash", "off"):
        raise SystemExit(f"--speculative must be auto, mtp, dflash or off, not {options['mode']!r}")
    if options["use"] not in ("research", "serve"):
        raise SystemExit(f"--mode must be research or serve, not {options['use']!r}")
    return rest, options


def _serve_only(argv: list[str]) -> list[str]:
    """Serve-only mode: one request at a time on the fast single-stream path (with a drafter when there is one),
    and none of the research features: no Observer history, no activation capture."""
    from ..execution import ExecutionHTTPMixin

    registry.mode = "serve"
    ExecutionHTTPMixin.execution_history = False
    if _explicit_concurrency(argv) is None:
        argv = argv + ["--decode-concurrency", "1", "--prompt-concurrency", "1"]
    print("Mode: serve only (one request at a time; no Observer history or activation capture).", flush=True)
    return argv


def _explicit_concurrency(argv: list[str]) -> Optional[int]:
    for index, argument in enumerate(argv):
        if argument == "--decode-concurrency" and index + 1 < len(argv):
            return int(argv[index + 1])
        if argument.startswith("--decode-concurrency="):
            return int(argument.split("=", 1)[1])
    return None


def _single_stream_at_concurrency_one(server_module: Any, argv: list[str]) -> None:
    """With --decode-concurrency 1 (how the app starts models), serve each request with
    stream_generate instead of a one-slot BatchGenerator.

    mlx_lm batches every request a model can batch, even one at a time, and the batched path
    decodes about a third slower: Qwen3.8-27B 4-bit on an M5 Max ran 21-22 tok/s through it and
    31-33 tok/s through stream_generate, the same as mlx_lm's own library. Requests with a drafter
    already took the single-stream path; this covers models without one and --speculative off.
    """
    if _explicit_concurrency(argv) != 1:
        return
    provider = server_module.ModelProvider
    loaded = provider.load

    def load(self, model_path, adapter_path=None, draft_model_path=None):
        result = loaded(self, model_path, adapter_path, draft_model_path)
        self.is_batchable = False
        return result

    provider.load = load


def _enable_speculative(server_module: Any, options: dict[str, Any], argv: list[str]) -> None:
    """Attach an MTP drafter to every loaded model that ships a head.

    mlx_lm routes requests with a draft model through its single-stream path and calls
    `speculative_generate_step`, which `speculative.install` points at the MTP loop.
    """
    import importlib

    from . import mtp, speculative

    concurrency = _explicit_concurrency(argv)
    if options["mode"] == "off":
        return
    if options["mode"] == "auto" and concurrency is not None and concurrency > 1:
        print("Speculative decoding off: --decode-concurrency > 1 batches requests instead.", flush=True)
        return

    speculative.install(importlib.import_module("mlx_lm.generate"))
    _enable_nax_verify(speculative, argv)
    _remember_prompts(server_module)
    server_module._make_sampler = speculative.wrap_sampler_factory(server_module._make_sampler)

    provider = server_module.ModelProvider
    loaded = provider.load

    def load(self, model_path, adapter_path=None, draft_model_path=None):
        result = loaded(self, model_path, adapter_path, draft_model_path)
        if self.draft_model is None and getattr(self, "_dyno_mtp_for", None) is not self.model:
            self._dyno_mtp_for = self.model
            self._dyno_mtp = _load_drafter(self, mtp, options)
        if self.draft_model is None and getattr(self, "_dyno_mtp", None) is not None:
            self.draft_model = self._dyno_mtp
            self.is_batchable = False
        return result

    provider.load = load


def _remember_prompts(server_module: Any) -> None:
    """Copy drafting looks for the next tokens in the whole prompt, but the generate step only
    sees the part the prompt cache misses: keep each request's full prompt where it can look."""
    from . import copy_draft

    lru = server_module.LRUPromptCache
    fetch = lru.fetch_nearest_cache

    def fetch_nearest_cache(self, model, tokens):
        copy_draft.request_prompt = list(tokens)
        return fetch(self, model, tokens)

    lru.fetch_nearest_cache = fetch_nearest_cache


def _load_drafter(provider: Any, mtp: Any, options: dict[str, Any]) -> Any:
    model_ref = str(provider.model_key[0]) if provider.model_key else ""
    family = mtp.no_drafter(tool_calls.resolve_model_dir(model_ref))
    if family:
        print(f"Speculative decoding off: Dyno has no drafter for {family} models yet.", flush=True)
        return None
    if options["mode"] in ("auto", "dflash"):
        drafter = _load_dflash(provider, mtp, model_ref, options)
        if drafter is not None or options["mode"] == "dflash":
            return drafter
    try:
        model_dir = tool_calls.resolve_model_dir(model_ref)
        head = mtp.resolve_head(model_ref, model_dir, options["head"])
        if head is None:
            if options["mode"] == "mtp" or mtp.ships_mtp_head(model_dir):
                print(
                    "Speculative decoding off: no MTP head for this model "
                    "(pass --mtp-head, or allow Dyno to download it from Hugging Face).",
                    flush=True,
                )
            return None
        drafter = mtp.load_mtp_drafter(head, provider.model)
    except Exception as error:  # noqa: BLE001 - a missing head must never stop serving
        print(f"Speculative decoding off: {_first_line(error)}", flush=True)
        return None
    registry.speculative = "mtp"
    print(f"Speculative decoding: MTP head from {head}", flush=True)
    return drafter


def _load_dflash(provider: Any, mtp: Any, model_ref: str, options: dict[str, Any]) -> Any:
    from . import dflash_spec

    try:
        model_dir = tool_calls.resolve_model_dir(model_ref)
        base = mtp.base_name(model_ref) or mtp.base_name(str(model_dir))
        path = options["dflash"] or (base and dflash_spec.find_drafter(base))
        if not path:
            if options["mode"] == "dflash":
                print("Speculative decoding: no DFlash2 draft model for this model (pass --dflash-drafter).", flush=True)
            return None
        drafter = dflash_spec.load_dflash_drafter(path, provider.model)
    except Exception as error:  # noqa: BLE001 - a broken drafter must never stop serving
        print(f"Speculative decoding: DFlash2 draft model unusable ({_first_line(error)}).", flush=True)
        return None
    registry.speculative = "dflash"
    print(f"Speculative decoding: DFlash2 draft model from {path}", flush=True)
    return drafter


def _first_line(error: Exception) -> str:
    text = " ".join(str(error).split()) or type(error).__name__
    if text.startswith("Missing") and "parameters" in text:
        text = text.split(":", 1)[0] + " (a weight file is missing or incomplete: download the model again)"
    return text[:300]


def _announce(argv: list[str]) -> None:
    """Print where the endpoints live, before mlx_lm's own logging starts."""
    host, port = "127.0.0.1", "8080"
    for index, argument in enumerate(argv):
        if argument == "--host" and index + 1 < len(argv):
            host = argv[index + 1]
        elif argument.startswith("--host="):
            host = argument.split("=", 1)[1]
        elif argument == "--port" and index + 1 < len(argv):
            port = argv[index + 1]
        elif argument.startswith("--port="):
            port = argument.split("=", 1)[1]
    print(BANNER.format(version=__version__, host=host, port=port), flush=True)


NAX_DRAFT_TOKENS = 7


def _enable_nax_verify(speculative: Any, argv: list[str]) -> None:
    """On GPUs with neural accelerators, checking 8 drafted tokens costs little more than 4:
    let the draft-length policy go deeper unless --num-draft-tokens was given."""
    from . import nax_matmul

    if not nax_matmul.install():
        return
    from . import dflash_spec

    speculative.DraftPolicy.PRIOR = speculative.DraftPolicy.NAX_PRIOR
    if not any(a == "--num-draft-tokens" or a.startswith("--num-draft-tokens=") for a in argv):
        argv += ["--num-draft-tokens", str(NAX_DRAFT_TOKENS)]
        dflash_spec.DEPTH = dflash_spec.DEEP_DEPTH
        dflash_spec.TREES = True
    print("Speculative decoding: drafts are verified on the GPU's neural accelerators.", flush=True)


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    argv, speculative_options = _take_speculative_flags(argv)

    from . import gguf

    if gguf.is_gguf(argv) and "--help" not in argv and "-h" not in argv:
        return gguf.main(argv, speculative_options, BANNER.replace("{version}", __version__))

    try:
        import mlx_lm.server as server_module
    except ImportError:
        print(MLX_MISSING, file=sys.stderr, end="")
        return 1

    from ..launch import drafter_refusal

    if (refusal := drafter_refusal(argv)):
        print(refusal, file=sys.stderr)
        return 1

    try:
        _patch(server_module)
    except UnsupportedMLXLM as error:
        print(str(error), file=sys.stderr)
        return 1

    if "--help" in argv or "-h" in argv:
        print(SPECULATIVE_HELP)
    else:
        _announce(argv)
        if speculative_options["use"] == "serve":
            argv = _serve_only(argv)
        if speculative_options["web"]:
            from ..apis import CodingAPIsMixin

            CodingAPIsMixin.web_access = True
            print("Web access: on (chat requests without tools can search the web and read public pages).", flush=True)
        from . import checkpoints

        checkpoints.install(server_module)
        _single_stream_at_concurrency_one(server_module, argv)
        _enable_speculative(server_module, speculative_options, argv)

    # mlx_lm's main() reads sys.argv directly.
    sys.argv = [sys.argv[0] + " serve"] + argv
    try:
        server_module.main()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
