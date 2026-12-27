"""Qwen4 speculative decoding in llama.cpp. No network or MLX imports at launch."""
from __future__ import annotations

import os
import re
from pathlib import Path

REPO = "unsloth/Qwen4-35B-A3B-GGUF"
REVISION = "3260a77d6f04ad2a5b227b1915b6a1d148140fad"
MTP = "mtp-Qwen4-35B-A3B-Q8_0.gguf"
DFLASH = ("dflash-Qwen4-35B-A3B-Q4_K_M.gguf", "dflash-Qwen4-35B-A3B-Q8_0.gguf")
TARGET = re.compile(r"\bQwen4[ _-]35B[ _-]A3B\b", re.I)
DEFAULT_DRAFT_TOKENS = 3


def is_draft(path):
    return Path(path).name.lower().startswith(("mtp-", "dflash-", "mmproj-"))


def compatible(model, header):
    return (header.get("architecture") == "qwen4exp" and not is_draft(model)
            and bool(TARGET.search(header.get("name") or Path(model).name)))


def cached(names):
    """Accept Dyno's single-file downloads and the standard Hugging Face cache."""
    home = Path.home()
    hub = Path(os.getenv("HF_HUB_CACHE") or Path(os.getenv("HF_HOME") or home / ".cache/huggingface") / "hub")
    snapshots = hub / ("models--" + REPO.replace("/", "--")) / "snapshots"
    for name in names:
        for file in [snapshots / REVISION / "MTP" / name, *sorted(snapshots.glob("*/MTP/" + name)),
                     *sorted((home / ".mlx-dyno/gguf").glob("*/MTP/" + name))]:
            try:
                with file.open("rb") as stream:
                    if stream.read(4) == b"GGUF":
                        return file
            except OSError:
                continue
    return None


def configure(model, header, options, flags):
    """Return the selected mode and its flags. Auto may always fall back to ordinary generation."""
    mode = options["mode"]
    if mode == "off":
        return None, ["--spec-type", "none"] if compatible(model, header) else []
    if not compatible(model, header):
        if mode != "auto":
            raise ValueError("GGUF Boost requires a Qwen4-35B-A3B model.")
        return None, []
    if flags[flags.index("--parallel") + 1] != "1":
        if mode != "auto":
            raise ValueError("Dyno Boost needs --decode-concurrency 1 for Qwen4 GGUF.")
        print("Dyno Boost off: Qwen4 needs decode concurrency 1.", flush=True)
        return None, []

    dflash = mode == "dflash" or (mode == "auto" and bool(options.get("dflash")))
    method = "draft-dflash2" if dflash else "draft-mtp"
    try:
        limit = int(options.get("draft_tokens", DEFAULT_DRAFT_TOKENS))
    except ValueError:
        raise ValueError("--num-draft-tokens needs a positive integer.") from None
    if limit < 1:
        raise ValueError("Use a positive --num-draft-tokens value or --speculative off.")
    args = ["--spec-type", method, "--spec-draft-n-max", str(limit)]
    explicit = options.get("dflash" if dflash else "head")
    if not dflash and not explicit and header.get("nextn"):
        return "mtp", args  # embedded MTP head
    file = Path(explicit).expanduser() if explicit else cached(DFLASH if dflash else (MTP,))
    if file is None:
        filename = DFLASH[0] if dflash else MTP
        message = f"Missing draft file. Run dyno pull {REPO} --filename MTP/{filename} --revision {REVISION}"
        if mode != "auto":
            raise ValueError(message)
        print(f"Dyno Boost off: {message}", flush=True)
        return None, []
    if not file.is_file() or file.suffix.lower() != ".gguf" or file.resolve() == Path(model).resolve():
        raise ValueError(f"Expected a separate GGUF draft file, got {file}")
    return ("dflash" if dflash else "mtp"), args + ["--spec-draft-model", str(file)]
