"""Dyno's own model architectures (Qwen4) and the "can this runtime load it" checks. No MLX needed, except where skipped."""
import importlib.machinery
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from dyno import models

try:
    import mlx.core as mx
    import mlx_lm  # noqa: F401
except ImportError:
    mx = None


def fake_mlx_lm(root):
    """A folder laid out like mlx-lm, with two architectures and one remapping."""
    package = Path(root) / 'mlx_lm'
    (package / 'models' / 'newlayout').mkdir(parents=True)
    (package / '__init__.py').write_text('')
    (package / 'models' / 'llama.py').write_text('')
    (package / 'models' / '_private.py').write_text('')
    (package / 'models' / 'newlayout' / '__init__.py').write_text('')
    (package / 'utils.py').write_text('import os\nMODEL_REMAPPING = {"mistral": "llama", "ghost": "missing"}\n')
    return importlib.machinery.ModuleSpec('mlx_lm', None, origin=str(package / '__init__.py'))


def model_folder(root, name, config):
    folder = Path(root) / name
    folder.mkdir(parents=True)
    (folder / 'config.json').write_text(json.dumps(config))
    return folder


class SupportTests(unittest.TestCase):
    def test_types_come_from_the_runtime_files_the_remapping_and_dynos_own(self):
        with tempfile.TemporaryDirectory() as root:
            spec = fake_mlx_lm(root)
            with patch('importlib.util.find_spec', return_value=spec), patch.object(models, '_mlx_version', return_value=(0, 32, 5)):
                types = models.supported_types()
                self.assertEqual(types, ['llama', 'mistral', 'newlayout', 'qwen4_exp', 'qwen4_moe'])
                known = model_folder(root, 'a', dict(model_type='qwen4_moe'))
                unknown = model_folder(root, 'b', dict(model_type='whisper'))
                self.assertIsNone(models.unsupported(known))
                self.assertEqual(models.unsupported(unknown), 'whisper')
                self.assertIsNone(models.unsupported(Path(root) / 'nowhere'))
                self.assertIsNone(models.unsupported(None))
            # An MLX too old for Qwen4's MoE call: Dyno's own architectures are not offered.
            with patch('importlib.util.find_spec', return_value=spec), patch.object(models, '_mlx_version', return_value=(0, 32, 2)):
                self.assertEqual(models.supported_types(), ['llama', 'mistral', 'newlayout'])

    def test_without_mlx_lm_nothing_is_claimed(self):
        with tempfile.TemporaryDirectory() as root, patch('importlib.util.find_spec', return_value=None):
            self.assertIsNone(models.supported_types())
            self.assertIsNone(models.unsupported(model_folder(root, 'a', dict(model_type='whisper'))))

    def test_mixture_of_experts(self):
        with tempfile.TemporaryDirectory() as root:
            self.assertTrue(models.mixture_of_experts(model_folder(root, 'a', dict(text_config=dict(num_experts=256)))))
            self.assertTrue(models.mixture_of_experts(model_folder(root, 'b', dict(n_routed_experts=8))))
            self.assertFalse(models.mixture_of_experts(model_folder(root, 'c', dict(num_experts=0))))
            self.assertFalse(models.mixture_of_experts(None))

    def test_a_snapshot_downloaded_without_its_readme_is_still_found(self):
        with tempfile.TemporaryDirectory() as root, patch.dict(os.environ, {'HF_HUB_CACHE': root}):
            repo = Path(root) / 'models--org--name'
            old = model_folder(repo / 'snapshots', 'a' * 40, {})
            new = model_folder(repo / 'snapshots', 'b' * 40, {})
            os.utime(old, (1, 1))
            self.assertEqual(models.cached_snapshot('org/name'), new)  # no refs: the newest
            (repo / 'refs').mkdir()
            (repo / 'refs' / 'main').write_text('a' * 40 + '\n')
            self.assertEqual(models.cached_snapshot('org/name'), old)
            self.assertEqual(models.model_dir('org/name'), old)
            self.assertEqual(models.model_dir(str(new)), new)
            for missing in ('org/other', '../etc', 'name', None):
                self.assertIsNone(models.cached_snapshot(missing))

    def test_the_finder_is_registered_once_and_last(self):
        models.register(); models.register()
        finders = [f for f in sys.meta_path if isinstance(f, models._Finder)]
        self.assertEqual(len(finders), 1)
        self.assertIs(sys.meta_path[-1], finders[0])  # an mlx-lm with its own module is found first
        self.assertIsNone(finders[0].find_spec('mlx_lm.models.llama'))
        self.assertIsNotNone(finders[0].find_spec('mlx_lm.models.qwen4_moe'))

    def test_an_old_mlx_says_what_to_do(self):
        finder = models._Finder()
        with patch.object(models, '_mlx_version', return_value=(0, 32, 2)):
            with self.assertRaisesRegex(ImportError, 'needs MLX 0.32.3 or newer'):
                finder.create_module(finder.find_spec('mlx_lm.models.qwen4_moe'))


class LabRefusalTests(unittest.TestCase):
    def test_a_job_on_a_model_the_runtime_cannot_load_is_refused_before_it_is_queued(self):
        from dyno.lab.server import validate
        with tempfile.TemporaryDirectory() as root:
            spec = fake_mlx_lm(root)
            whisper = model_folder(root, 'whisper', dict(model_type='whisper'))
            moe = model_folder(root, 'moe', dict(model_type='qwen4_moe', text_config=dict(num_experts=256)))
            with patch('importlib.util.find_spec', return_value=spec), patch.object(models, '_mlx_version', return_value=(0, 32, 5)):
                with self.assertRaisesRegex(ValueError, "can't load model type whisper"):
                    validate(dict(operation='inspect', model=str(whisper), prompt='hi'))
                validate(dict(operation='inspect', model=str(moe), prompt='hi'))
                validate(dict(operation='inspect', model=str(moe), prompt='hi', hook='attn_output'))
                with self.assertRaisesRegex(ValueError, 'mixtures of experts'):
                    validate(dict(operation='inspect', model=str(moe), prompt='hi', hook='mlp_hidden'))


CONFIG = dict(model_type='qwen4_moe', text_config=dict(
    hidden_size=64, num_hidden_layers=4, num_attention_heads=4, num_key_value_heads=2, head_dim=32, vocab_size=128,
    rms_norm_eps=1e-6, full_attention_interval=4, num_experts=8, num_experts_per_tok=2, moe_intermediate_size=32,
    shared_expert_intermediate_size=32, linear_num_key_heads=2, linear_num_value_heads=4, linear_key_head_dim=16,
    linear_value_head_dim=16, linear_conv_kernel_dim=4, hc_count=4, hc_lowrank=16, indexer_n_heads=2, indexer_kv_heads=1,
    indexer_head_dim=16, indexer_budget=8, indexer_compress_ratio=4, ngram_size=3, heads_per_ngram=2,
    ngram_vocab_size_base=101, ple_embed_dim=128, ple_layer_ids=[2], eos_token_id=127,
    # As transformers saves a Qwen4 MoE: the sparse-attention layers are "indexed_attention".
    layer_types=['linear_attention'] * 3 + ['indexed_attention'],
    rope_parameters=dict(rope_theta=10000000, partial_rotary_factor=0.25)))


@unittest.skipIf(mx is None, 'MLX runtime required')
class Qwen4Tests(unittest.TestCase):
    def test_mlx_lm_finds_dynos_qwen4_for_both_model_types(self):
        from mlx_lm.utils import _get_classes
        for kind in ('qwen4_moe', 'qwen4_exp'):
            model_class, args_class = _get_classes(dict(model_type=kind))
            self.assertEqual(model_class.__module__, 'dyno.models.qwen4.model')
        model = model_class(args_class.from_dict(CONFIG))
        self.assertEqual([layer.layer_type for layer in model.layers], ['linear_attention'] * 3 + ['full_attention'])

    def test_cached_decoding_matches_a_full_forward_pass(self):
        from dyno.models.qwen4 import Model, ModelArgs
        mx.random.seed(3)
        model = Model(ModelArgs.from_dict(CONFIG))
        tokens = mx.array([[5, 9, 2, 44, 17, 80, 3, 61]])
        full = model(tokens)
        cache = model.make_cache()
        steps = mx.concatenate([model(tokens[:, :5], cache=cache)] + [model(tokens[:, i:i + 1], cache=cache) for i in range(5, 8)], axis=1)
        self.assertEqual(full.shape, (1, 8, 128))
        # Prefill attends densely and decoding reads the indexer's picked keys, so the two agree to about 1e-3 on a
        # random model (logits here are of order 1). mlx-lm's main branch gives the same numbers to the last digit.
        self.assertTrue(bool(mx.allclose(full[:, :5], steps[:, :5], atol=1e-6)))
        self.assertTrue(bool(mx.allclose(full, steps, atol=5e-3)))

    def test_lab_jobs_read_and_steer_the_hyper_connection_streams(self):
        from dyno.lab.worker import run
        from dyno.models.qwen4 import Model, ModelArgs

        class Tokenizer:
            eos_token_id = 127
            eos_token_ids = {127}
            def encode(self, text, **kwargs):
                return [1 + sum(map(ord, word)) % 125 for word in text.split()]
            def decode(self, tokens):
                return ' '.join(f'token-{i}' for i in tokens)

        def load(*args, **kwargs):
            mx.random.seed(11)
            return Model(ModelArgs.from_dict(CONFIG)), Tokenizer(), CONFIG

        def job(**config):
            with tempfile.TemporaryDirectory() as root, patch('mlx_lm.load', side_effect=load):
                run(dict(config, model=root), Path(root))
                return json.loads((Path(root) / 'result.json').read_text()), dict(mx.load(str(Path(root) / 'activations.npz'))) if config['operation'] == 'inspect' else None

        result, saved = job(operation='inspect', prompt='a small example here', layers=[0, 3])
        details = result['provenance']['hook_details']
        self.assertEqual(details['streams'], 4)
        self.assertEqual(saved['layer_3'].shape, (1, 4, 4 * 64))  # four streams of the hidden size, side by side
        # The lens reads a layer through the model's own mixer; after the last layer that is the model's prediction.
        self.assertEqual(result['layers'][1]['predictions'][-1][0]['token_id'], result['next_tokens'][0]['token_id'])

        result, _ = job(operation='inspect', prompt='a small example here', layers=[0, 3], hook='attn_output')
        self.assertEqual(result['provenance']['hook_details']['module_path'], 'layers[i].self_attn')  # layer 3; layer 0 is linear_attn
        with self.assertRaisesRegex(ValueError, 'Mixture-of-experts'):
            job(operation='inspect', prompt='a small example here', layers=[0], hook='mlp_hidden')

        result, _ = job(operation='compare', prompt='a small example here', layers=[1], intervention='steer',
                        positive='good happy text', negative='bad sad text', strengths=[2], max_tokens=4, intervention_controls=True)
        trial = result['trials'][0]
        self.assertNotEqual(trial['delta'], 0)
        self.assertEqual(trial['controls']['restored_max_logit_drift'], 0)


if __name__ == '__main__':
    unittest.main()
