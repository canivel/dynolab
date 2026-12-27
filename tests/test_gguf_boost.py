"""Qwen4 GGUF Boost policy and the llama.cpp metrics bridge. No model or GPU needed."""
import json
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from dyno.serve import gguf, gguf_boost as boost
from dyno.serve.cli import _take_speculative_flags
from dyno.serve.exporters import stats_json


class Qwen4BoostTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        env = patch.dict(os.environ, HF_HUB_CACHE=str(self.root))
        env.start()
        self.addCleanup(env.stop)
        home = patch.object(Path, "home", return_value=self.root)
        home.start()
        self.addCleanup(home.stop)
        self.drafts = self.root / "models--unsloth--Qwen4-35B-A3B-GGUF/snapshots" / boost.REVISION / "MTP"
        self.drafts.mkdir(parents=True)
        self.header = {"architecture": "qwen4exp", "name": "Qwen4-35B-A3B"}
        self.model = str(self.root / "Qwen4-35B-A3B-Q4_K_M.gguf")

    def select(self, *args, parallel="1"):
        argv, options = _take_speculative_flags(list(args))
        self.assertFalse(argv)
        return boost.configure(self.model, self.header, options, ["--parallel", parallel])

    def test_missing_auto_is_off_and_explicit_mode_is_actionable(self):
        self.assertEqual(self.select(), (None, []))
        with self.assertRaisesRegex(ValueError, "dyno pull"):
            self.select("--speculative", "mtp")
        with self.assertRaisesRegex(ValueError, "dyno pull"):
            self.select("--speculative=dflash")
        with self.assertRaisesRegex(ValueError, "GGUF draft file"):
            self.select("--speculative=dflash", "--dflash-drafter", "missing.gguf")

    def test_auto_does_not_pick_dflash_and_prefers_embedded_mtp(self):
        (self.drafts / boost.DFLASH[0]).write_bytes(b"GGUFdraft")
        self.assertEqual(self.select(), (None, []))
        file = self.drafts / boost.MTP
        file.write_bytes(b"GGUFhead")
        args = ["--spec-type", "draft-mtp", "--spec-draft-n-max", "3"]
        self.assertEqual(self.select(), ("mtp", args + ["--spec-draft-model", str(file)]))
        self.header["nextn"] = 1
        self.assertEqual(self.select(), ("mtp", args))
        self.assertEqual(self.select("--speculative=off"), (None, ["--spec-type", "none"]))
        self.assertEqual(self.select("--speculative=mtp", "--mtp-head", str(file))[1][-1], str(file))
        self.assertEqual(self.select(parallel="2"), (None, []))
        with self.assertRaisesRegex(ValueError, "decode-concurrency"):
            self.select("--speculative=mtp", parallel="2")

    def test_cli_can_change_the_draft_limit(self):
        self.header["nextn"] = 1
        flags = ["--parallel", "1"]
        _, options = _take_speculative_flags([])
        options["draft_tokens"] = "2"
        self.assertEqual(boost.configure(self.model, self.header, options, flags)[1][-2:], ["--spec-draft-n-max", "2"])
        for value in ("0", "-1", "three"):
            options["draft_tokens"] = value
            with self.assertRaisesRegex(ValueError, "num-draft-tokens"):
                boost.configure(self.model, self.header, options, flags)

    def test_both_dflash_variants_are_explicit_choices(self):
        for name in reversed(boost.DFLASH):
            file = self.drafts / name
            file.write_bytes(b"GGUFdraft")
            self.assertEqual(self.select("--speculative=dflash"), ("dflash", [
                "--spec-type", "draft-dflash2", "--spec-draft-n-max", "3", "--spec-draft-model", str(file)]))
        q8 = self.drafts / boost.DFLASH[1]
        self.assertEqual(self.select("--speculative=dflash", "--dflash-drafter", str(q8))[1][-1], str(q8))

    def test_only_supported_targets_are_enabled(self):
        self.header["nextn"] = 1
        self.header["architecture"] = "llama"
        self.assertEqual(self.select(), (None, []))
        self.header.update(architecture="qwen4exp", name="Qwen4-Other")
        self.assertEqual(self.select(), (None, []))
        self.assertTrue(boost.is_draft(boost.MTP))
        self.assertTrue(boost.is_draft(boost.DFLASH[0]))

    def test_embedded_layer_is_read_after_context(self):
        def string(s):
            return struct.pack("<Q", len(s)) + s.encode()
        fields = [string("general.architecture") + struct.pack("<I", 8) + string("qwen4exp"),
                  string("general.name") + struct.pack("<I", 8) + string("Qwen4-35B-A3B"),
                  string("qwen4exp.context_length") + struct.pack("<II", 4, 65536),
                  string("qwen4exp.nextn_predict_layers") + struct.pack("<II", 4, 1)]
        Path(self.model).write_bytes(b"GGUF" + struct.pack("<IQQ", 3, 0, len(fields)) + b"".join(fields))
        self.assertEqual(gguf.metadata(self.model)["nextn"], 1)

    def test_streamed_counts_are_cumulative(self):
        with patch.object(gguf, "registry", gguf.MetricsRegistry()), patch.object(gguf, "activity"):
            gguf.registry.speculative = "mtp"
            timing = gguf.Timing(self.model)
            for n, accepted in [(4, 2), (8, 6), (8, 6)]:
                timing._timings({"timings": {"predicted_n": 12, "draft_n": n, "draft_n_accepted": accepted}})
            timing.done("stop")
            stats = json.loads(stats_json(gguf.registry, model_path=self.model))["speculative"]
            self.assertEqual((stats["mode"], stats["drafted_tokens"], stats["accepted_tokens"], stats["acceptance"]),
                             ("mtp", 8, 6, .75))

    def test_automatic_retry_discards_failed_draft_and_clears_metrics(self):
        from unittest.mock import MagicMock
        Path(self.model).touch()
        self.header["nextn"] = 1
        failed, plain = MagicMock(), MagicMock()
        failed.wait_ready.return_value = "draft could not load"
        plain.wait_ready.return_value = None
        _, options = _take_speculative_flags([])
        with (patch.object(gguf, "Backend", side_effect=[failed, plain]) as start,
              patch.object(gguf, "metadata", return_value=self.header),
              patch.object(gguf, "find_llama_server", return_value="llama-server"),
              patch.object(gguf, "registry", gguf.MetricsRegistry()),
              patch.object(gguf, "GGUFHandler"), patch.object(gguf, "ThreadingHTTPServer"),
              patch.object(gguf.signal, "signal"), patch.object(gguf.threading, "Thread")):
            self.assertEqual(gguf.main(["--model", self.model], options, ""), 0)
            self.assertIsNone(gguf.registry.speculative)
            self.assertIn("draft-mtp", start.call_args_list[0].args[2])
            self.assertNotIn("--spec-type", start.call_args_list[1].args[2])
            failed.stop.assert_called_once()
            plain.stop.assert_called_once()

    def test_cli_lists_one_complete_split_target_and_no_accessories(self):
        from dyno.launch import gguf_downloaded
        prefix = Path(self.model).stem
        first = self.root / (prefix + "-00001-of-00002.gguf")
        last = self.root / (prefix + "-00002-of-00002.gguf")
        for file in (first, self.drafts / boost.MTP, self.drafts / boost.DFLASH[0]):
            file.write_bytes(b"GGUFweights")
        with patch.object(gguf, "metadata", return_value=self.header):
            self.assertEqual(gguf_downloaded([self.root]), [])
            last.write_bytes(b"GGUFweights")
            listed = gguf_downloaded([self.root])
            self.assertEqual([(m["path"], m["bytes"]) for m in listed], [(str(first), 22)])
