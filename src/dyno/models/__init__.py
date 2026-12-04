"""Model architectures Dyno runs before the bundled mlx-lm release has them.

`qwen4/`, `layers/` and `kernels/` are copied from mlx-lm's main branch (MIT, © Apple Inc.; commit 3c5fda5, with the
Qwen4 MoE checkpoint and config changes of ml-explore/mlx-lm#2140), with only the import paths changed. See NOTICE.

`register()` makes mlx-lm find them: `mlx_lm.load` imports `mlx_lm.models.<model_type>`, and a finder at the END of
`sys.meta_path` answers for the types below. An mlx-lm that ships its own module is found first and wins, so this
turns itself off once mlx-lm catches up. Nothing here imports MLX until such a model is loaded.
"""
from __future__ import annotations

import importlib
import importlib.abc
import importlib.util
import sys

# model type (as mlx-lm resolves it from config.json) -> the module here that implements it
ALIASES = {
    'mlx_lm.models.qwen4_moe': 'dyno.models.qwen4',  # Qwen4-35B-A3B
    'mlx_lm.models.qwen4_exp': 'dyno.models.qwen4',  # Qwen3.8-Flash-Next
}
# The MoE layers call mx.gather_qmm(global_scale=...), which older MLX lacks.
MIN_MLX = (0, 32, 3)


def _mlx_version():
    from importlib.metadata import PackageNotFoundError, version
    try:
        return tuple(int(part) for part in version('mlx').split('.')[:3] if part.isdigit())
    except PackageNotFoundError:
        return None


class _Finder(importlib.abc.MetaPathFinder, importlib.abc.Loader):
    def find_spec(self, name, path=None, target=None):
        if name in ALIASES:
            return importlib.util.spec_from_loader(name, self)
        return None

    def create_module(self, spec):
        found = _mlx_version()
        if found is not None and found < MIN_MLX:
            # mlx-lm reports an ImportError as "Model type ... not supported" and logs this message.
            raise ImportError(f'{spec.name.rsplit(".", 1)[-1]} needs MLX {".".join(map(str, MIN_MLX))} or newer; '
                              f'this runtime has {".".join(map(str, found))}. Update Dyno Lab, or `pip install -U mlx`.')
        return importlib.import_module(ALIASES[spec.name])

    def exec_module(self, module):
        pass


def register():
    """Idempotent. Safe without MLX installed."""
    if not any(isinstance(finder, _Finder) for finder in sys.meta_path):
        sys.meta_path.append(_Finder())


def supported_types():
    """Every MLX `model_type` this runtime loads, read from the files without importing MLX (so it is cheap enough for
    a model list). None when mlx-lm isn't installed: then nothing can be said."""
    import ast
    from pathlib import Path
    try:
        spec = importlib.util.find_spec('mlx_lm')
    except (ImportError, ValueError):
        spec = None
    if spec is None or not spec.origin:
        return None
    root = Path(spec.origin).parent
    names = {p.stem for p in (root / 'models').glob('*.py') if not p.stem.startswith('_')}
    names |= {p.parent.name for p in (root / 'models').glob('*/__init__.py')}
    found = _mlx_version()
    if found is None or found >= MIN_MLX:
        names |= {alias.rsplit('.', 1)[-1] for alias in ALIASES}
    types = set(names)
    try:
        for node in ast.parse((root / 'utils.py').read_text()).body:
            target = node.targets[0] if isinstance(node, ast.Assign) else getattr(node, 'target', None)
            if getattr(target, 'id', None) == 'MODEL_REMAPPING':
                types |= {k for k, v in ast.literal_eval(node.value).items() if v in names}
    except (OSError, SyntaxError, ValueError):
        pass
    return sorted(types)


def cached_snapshot(repo_id):
    """The Hugging Face cache snapshot of a repo id, read from the folders themselves. huggingface_hub refuses a
    snapshot it calls incomplete, and one downloaded without its README (as Dyno and mlx_lm download models) is that."""
    import os
    from pathlib import Path
    if not isinstance(repo_id, str) or repo_id.count('/') != 1 or '..' in repo_id:
        return None
    hub = os.environ.get('HF_HUB_CACHE') or os.path.join(os.environ.get('HF_HOME') or Path.home() / '.cache' / 'huggingface', 'hub')
    repo = Path(hub) / ('models--' + repo_id.replace('/', '--'))
    snapshots = repo / 'snapshots'
    try:
        candidates = sorted(snapshots.iterdir(), key=lambda p: p.stat().st_mtime, reverse=True)
        pinned = snapshots / (repo / 'refs' / 'main').read_text().strip()
        candidates.insert(0, pinned)
    except OSError:
        candidates = locals().get('candidates', [])
    return next((c for c in candidates if (c / 'config.json').is_file()), None)


def model_dir(reference):
    """The folder of a model given as a path or as a downloaded repo id; None when it isn't on disk."""
    from pathlib import Path
    try:
        path = Path(reference).expanduser()
    except (TypeError, ValueError, RuntimeError):
        return None
    return path if path.is_dir() else cached_snapshot(reference)


def unsupported(model_dir):
    """The `model_type` of the MLX model in this folder when this runtime can't load it, else None (also when unknown)."""
    import json
    from pathlib import Path
    try:
        kind = json.loads((Path(model_dir) / 'config.json').read_text()).get('model_type')
    except (OSError, ValueError, TypeError):
        return None
    types = supported_types()
    return kind if isinstance(kind, str) and types is not None and kind not in types else None


def mixture_of_experts(model_dir):
    """Whether the model's MLPs are mixtures of experts (Qwen3 MoE, Qwen4, ...): the Lab's MLP hooks can't read those."""
    import json
    from pathlib import Path
    try:
        config = json.loads((Path(model_dir) / 'config.json').read_text())
    except (OSError, ValueError, TypeError):
        return False
    text = config.get('text_config') if isinstance(config.get('text_config'), dict) else config
    return any(isinstance(text.get(k), int) and text[k] > 0 for k in ('num_experts', 'n_routed_experts', 'num_local_experts'))


def unsupported_message(kind):
    return (f"Dyno can't load model type {kind}: it isn't a language-model architecture this runtime knows. "
            'If the model is new, update Dyno Lab.')

