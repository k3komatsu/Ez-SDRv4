"""A Session whose graph has a component, on the example embedding server (Phase 10 stage F4; spec 16 EA-7, EA-10, EA-17; F3-3b), run against ezsdr-example-server:

    cargo build -p ezsdr-server -p ezsdr-acceptance --bin ezsdr-server --bin ezsdr-example-server
    EZSDR_SERVER=<target>/debug/ezsdr-server EZSDR_EXAMPLE_SERVER=<target>/debug/ezsdr-example-server python3 -m unittest discover -s python/tests

The example server is the shipped server with the squelch component compiled in (``ezsdr_acceptance::squelch``): it passes the 2 000-sample blocks of the radio's receive
stream in which a sample's power is above its ``threshold``, and reports the blocks it leaves out as an omission. The tests fail, not skip, without the binary: the gate
names it (``EZSDR_EXAMPLE_SERVER``), and a skipped test would pass for a feature nobody ran.
"""

from __future__ import annotations

import copy
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "examples"))

import ezsdr  # noqa: E402
from _squelch import BLOCK, THRESHOLD, documents as squelch_documents, example_server  # noqa: E402

TONE = np.full(1000, 0.5, dtype=np.complex64)  # power 0.25: above the threshold 0.1, and silence (power 0) is below it


class ExampleServer(unittest.TestCase):
    def setUp(self) -> None:
        ezsdr._client.find_server()
        self.server = example_server()
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")
        with ezsdr.connect(runs_dir=self.runs, rx={0: [0]}) as sdr:
            self.base = copy.deepcopy(sdr.profile)

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self, threshold: Any = 0.1, **kwargs: Any) -> ezsdr.Session:
        profile, spec = squelch_documents(self.base, threshold)
        return ezsdr.connect(profile, server=self.server, runs_dir=self.runs, rx={0: [0]}, tx={0: [0]}, session_spec=spec, **kwargs)

    def listening(self) -> ezsdr.Session:
        sdr = self.connect()
        sdr.tx.repeat(TONE)
        sdr.sleep(0.006)  # the repeat is out (EA-17: an untimed repeat is admitted 5 ms after its Action)
        return sdr

    def test_f3_3b_sdr_set_on_the_example_binary_changes_the_captured_interval(self) -> None:
        with self.listening() as sdr:
            out = sdr.output("rec")
            y = out.capture(1000, timeout=1.0)
            np.testing.assert_allclose(np.abs(y), 0.5, atol=1e-3)  # the burst the squelch let through
            component = ezsdr.Target.component("sq")
            sdr.set(component, THRESHOLD, 10)  # nothing is that loud: the squelch leaves every block out
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                out.capture(1000, timeout=0.02)
            self.assertIsNone(raised.exception.artifact, "nothing was recorded")
            sdr.set(component, THRESHOLD, 0.1)
            self.assertEqual(out.capture(1000, timeout=1.0).shape, (1000,))
        verbs = [e["action"].get("verb") for e in sdr.manifest["action_log"] if e["action"].get("kind") == "vocabulary"]
        self.assertEqual(verbs.count("cancel"), 1, "the one request that timed out was cancelled")
        self.assertEqual(len(sdr.manifest["artifacts"]["rec"]), 2, "and wrote nothing")

    def test_ea_17_queued_captures_record_the_gap_between_them_and_pieces_skips_it(self) -> None:
        # Q2 (S1): R3 is queued behind R1 and R2 when the squelch closes, and takes R2's end as its start: the blocks the squelch left out are the gap at its head, cause Omitted.
        with self.listening() as sdr:
            out = sdr.output("rec")
            r1, r2, r3 = out.request(BLOCK), out.request(BLOCK), out.request(BLOCK)
            sdr.sleep(0.0021)  # R1's block has passed (R1 and R2 are being served), the next block (R3's) has not
            component = ezsdr.Target.component("sq")
            sdr.set(component, THRESHOLD, 10)
            sdr.sleep(0.03)
            sdr.set(component, THRESHOLD, 0.1)
            self.assertEqual(out.result(r1, 1.0).shape, (BLOCK,))
            self.assertEqual(out.result(r2, 1.0).shape, (BLOCK,))
            with self.assertRaises(ezsdr.CaptureGap) as refused:
                out.result(r3, 1.0)
            self.assertIn("every gap is Omitted", str(refused.exception))
            gapped = refused.exception.artifact
            (piece,) = sdr.pieces(gapped)
            self.assertEqual(piece.samples.shape, (BLOCK,))
        first, second, third = (a["continuity"][0] for a in sdr.manifest["artifacts"]["rec"][-3:])
        self.assertEqual((second["first"], third["first"]), (first["end"], second["end"]), "each request starts where the one before ended")
        (gap,) = third["gaps"]
        self.assertEqual((gap["start"], gap["cause"]["kind"]), (third["first"], "omitted"))
        self.assertEqual(piece.start["ticks"], gap["start"]["ticks"] + gap["len"], "the piece begins where the omission ends")

    def test_ea_17_a_timed_capture_whose_at_is_in_an_omitted_stretch_records_it_as_a_leading_gap(self) -> None:
        # KL-22: a single timed request, `at` inside what the squelch left out: the gap runs from `at`, cause Omitted; `capture()` raises CaptureGap; `pieces` starts where it ends.
        with self.listening() as sdr:
            component = ezsdr.Target.component("sq")
            sdr.set(component, THRESHOLD, 10)  # every block is left out
            sdr.sleep(0.01)
            at = sdr.after(0.002)
            sdr.sleep(0.01)
            sdr.set(component, THRESHOLD, 0.1)
            out = sdr.output("rec")
            handle = out.request(BLOCK, at=at)
            with self.assertRaises(ezsdr.CaptureGap) as refused:
                out.result(handle, 1.0)
            self.assertIn("every gap is Omitted", str(refused.exception))
            (piece,) = sdr.pieces(refused.exception.artifact)
        (continuity,) = sdr.manifest["artifacts"]["rec"][-1]["continuity"]
        (gap,) = continuity["gaps"]
        self.assertEqual((gap["start"], gap["cause"]["kind"]), (continuity["first"], "omitted"), "the capture's known interval opens with the gap")
        self.assertEqual(gap["start"]["ticks"], 18_000, "`at` (18 ms into the Run at the 1 MS/s sample clock), not the first block the squelch passed")
        self.assertEqual(piece.start["ticks"], gap["start"]["ticks"] + gap["len"], "the piece begins where the omission ends")

    def test_a_cancel_that_comes_after_the_capture_filled_leaves_a_warning_and_fails_nothing(self) -> None:
        # F5-5: the cancel of a request the recorder no longer holds is answered under the cancel's own Action (HD-14): a Warning in the Manifest, not a failure.
        with self.listening() as sdr:
            out = sdr.output("rec")
            handle = out.request(BLOCK)
            self.assertEqual(out.result(handle, 1.0).shape, (BLOCK,))
            cancel = {"kind": "vocabulary", "ns": "sink", "verb": "cancel", "target": ezsdr.Target.output("rec"), "at": None, "params": {"sink.request": handle.entry["outcome"]["dispatched"][0]}}
            entry = sdr.submit(cancel)
            sdr.sleep(0.01)
            (refusal,) = [e for e in sdr.events() if e["kind"] == ezsdr.session.REQUEST_REJECTED]
        self.assertEqual((refusal["severity"], refusal["payload"]["action"]), ("warning", entry["outcome"]["dispatched"][0]))
        self.assertTrue(refusal["payload"]["reason"].startswith("HD-14:"), refusal)
        self.assertEqual(sdr.manifest["termination"]["reason"]["kind"], "stopped", "a Warning answer ends nothing")

    def test_ea_17_pieces_of_a_timed_out_unstarted_request_is_empty_and_the_next_request_is_served(self) -> None:
        with self.listening() as sdr:
            out = sdr.output("rec")
            sdr.set(ezsdr.Target.component("sq"), THRESHOLD, 10)
            self.assertEqual(out.pieces(out.request(BLOCK), 0.02), [])
            sdr.set(ezsdr.Target.component("sq"), THRESHOLD, 0.1)
            (piece,) = out.pieces(out.request(BLOCK), 1.0)
            self.assertEqual(piece.samples.shape, (BLOCK,))

    def test_sdr_output_of_a_component_needs_a_timeout(self) -> None:
        with self.listening() as sdr:
            out = sdr.output("rec")
            with self.assertRaises(ezsdr.Error) as raised:
                out.capture(100)
            self.assertIn("timeout", str(raised.exception))
            self.assertEqual(out.capture(100, timeout=1.0).shape, (100,))

    def test_run_ended_guidance_for_a_component_on_the_shipped_server(self) -> None:
        profile, spec = squelch_documents(self.base)
        with self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(profile, runs_dir=self.runs, rx={0: [0]}, tx={0: [0]}, session_spec=spec)
        self.assertEqual(raised.exception.termination["stage"], "prepare")
        self.assertIn("NX-3", raised.exception.termination["reason"])
        self.assertIn("EZSDR_SERVER", str(raised.exception))

    def test_a_top_level_run_of_a_component_spec_on_the_shipped_server_returns_a_failed_manifest(self) -> None:
        # KL-24: the shipped server has no component implementation; `ezsdr.run` does not raise, the Manifest says what happened.
        profile, session_spec = squelch_documents(self.base)
        feed = profile["bindings"]["rec"].pop("feed")  # a Spec Run declares the feed in `outputs[]` (SB-22g)
        spec = {
            **session_spec,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
            "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000}, "feed": feed}],
        }
        result = ezsdr.run(spec, profile, runs_dir=self.runs, duration=0.01)
        reason = result.termination
        self.assertEqual(reason["kind"], "failed", result.manifest["termination"])
        self.assertEqual(reason["stage"], "prepare")
        self.assertIn("NX-3", reason["reason"])


if __name__ == "__main__":
    unittest.main()
