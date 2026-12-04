# Copyright © 2026 Apple Inc.

# Qwen3.8-Flash-Next: qwen3_next with QSA sparse attention, hyper-connections
# and an n-gram embedding (PLE).

from dyno.models.qwen4.config import ModelArgs
from dyno.models.qwen4.model import Model

__all__ = [
    "Model",
    "ModelArgs",
]
