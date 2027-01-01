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
import warnings
from pathlib import Path
from typing import Any, Optional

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
        with ezsdr.connect(runs_dir=self.runs, rx={0: 0}) as sdr:
            self.base = copy.deepcopy(sdr.profile)

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self, threshold: Any = 0.1, **kwargs: Any) -> ezsdr.Session:
        profile, spec = squelch_documents(self.base, threshold)
        return ezsdr.connect(profile, server=self.server, runs_dir=self.runs, rx={0: 0}, tx={0: [0]}, session_spec=spec, **kwargs)

    def listening(self) -> ezsdr.Session:
        sdr = self.connect()
        sdr.tx.repeat(TONE)
        # `repeat` returned with the tone out, 7 ms into the Run (connect's 1 ms, the 5 ms lead, 1 ms after the first sample): on to 8 ms, a boundary of the squelch's 2 ms blocks.
        sdr.sleep(0.001)
        return sdr

    def test_ea_16c_a_session_with_a_component_warns_nothing(self) -> None:
        with warnings.catch_warnings():
            warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)
            with self.listening() as sdr:
                sdr.output("rec").capture(1000, timeout=1.0)
                sdr.sleep(0.001)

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
            self.assertEqual(out.capture(1000, timeout=1.0).shape, (1, 1000))
        verbs = [e["action"].get("verb") for e in sdr.manifest["action_log"] if e["action"].get("kind") == "vocabulary"]
        self.assertEqual(verbs.count("cancel"), 1, "the one request that timed out was cancelled")
        self.assertEqual(len(sdr.manifest["artifacts"]["rec"]), 2, "and wrote nothing")

    def test_nx_11_a_value_of_the_wrong_kind_is_refused_and_the_run_goes_on(self) -> None:
        with self.assertWarns(ezsdr.EzsdrWarning) as told:
            with self.listening() as sdr:
                out = sdr.output("rec")
                before = sdr.effective
                sdr.set(ezsdr.Target.component("sq"), THRESHOLD, "loud")
                self.assertEqual(out.capture(1000, timeout=1.0).shape, (1, 1000), "the threshold before it stays")
                self.assertEqual(sdr.effective, before)
        self.assertIn("ezsdr.parameter_value", str(told.warning))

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
            self.assertEqual(out.result(r1, 1.0).shape, (1, BLOCK))
            self.assertEqual(out.result(r2, 1.0).shape, (1, BLOCK))
            with self.assertRaises(ezsdr.CaptureGap) as refused:
                out.result(r3, 1.0)
            self.assertIn("every gap is Omitted", str(refused.exception))
            gapped = refused.exception.artifact
            (piece,) = sdr.pieces(gapped)
            self.assertEqual(piece.samples.shape, (1, BLOCK))
        first, second, third = (a["continuity"][0] for a in sdr.manifest["artifacts"]["rec"][-3:])
        self.assertEqual((second["first"], third["first"]), (first["end"], second["end"]), "each request starts where the one before ended")
        (gap,) = third["gaps"]
        self.assertEqual((gap["start"], gap["cause"]["kind"]), (third["first"], "omitted"))
        self.assertEqual(piece.start["ticks"], gap["start"]["ticks"] + gap["len"], "the piece begins where the omission ends")

    def test_ea_17j_a_passed_instant_behind_a_component_is_taken(self) -> None:
        # Its samples can still come out of the component: the client does not judge it.
        with self.listening() as sdr:
            out = sdr.output("rec")
            out.request(BLOCK, at={**sdr.now, "ticks": sdr.now["ticks"] - 1_000_000})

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
        asked = (at["ticks"] - sdr.start_instant["ticks"]) // 1000  # root ticks at 1 GHz to samples at 1 MS/s, both from T0
        self.assertEqual(gap["start"]["ticks"], asked, "`at`, not the first block the squelch passed")
        self.assertEqual(piece.start["ticks"], gap["start"]["ticks"] + gap["len"], "the piece begins where the omission ends")

    def test_a_cancel_that_comes_after_the_capture_filled_leaves_a_warning_and_fails_nothing(self) -> None:
        # F5-5: the cancel of a request the recorder no longer holds is answered under the cancel's own Action (HD-14): a Warning in the Manifest, not a failure.
        with self.listening() as sdr:
            out = sdr.output("rec")
            handle = out.request(BLOCK)
            self.assertEqual(out.result(handle, 1.0).shape, (1, BLOCK))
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
            with self.assertRaises(ezsdr.CaptureTimeout):
                out.pieces(out.request(BLOCK), 0.02)
            sdr.set(ezsdr.Target.component("sq"), THRESHOLD, 0.1)
            (piece,) = out.pieces(out.request(BLOCK), 1.0)
            self.assertEqual(piece.samples.shape, (1, BLOCK))

    def test_sdr_output_of_a_component_needs_a_timeout(self) -> None:
        with self.listening() as sdr:
            out = sdr.output("rec")
            with self.assertRaises(ezsdr.Error) as raised:
                out.capture(100)
            self.assertIn("timeout", str(raised.exception))
            self.assertEqual(out.capture(100, timeout=1.0).shape, (1, 100))

    def test_run_ended_guidance_for_a_component_on_the_shipped_server(self) -> None:
        profile, spec = squelch_documents(self.base)
        with self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(profile, runs_dir=self.runs, rx={0: 0}, tx={0: [0]}, session_spec=spec)
        self.assertEqual(raised.exception.termination["stage"], "prepare")
        self.assertIn("NX-3", raised.exception.termination["reason"])
        self.assertIn("EZSDR_SERVER", str(raised.exception))

    def test_a_top_level_run_of_a_component_spec_on_the_shipped_server_returns_a_failed_manifest(self) -> None:
        # KL-24: the shipped server has no component implementation; `ezsdr.run` raises `RunEnded`, whose result says what happened.
        profile, session_spec = squelch_documents(self.base)
        feed = profile["bindings"]["rec"].pop("feed")  # a Spec Run declares the feed in `outputs[]` (SB-22g)
        spec = {
            **session_spec,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
            "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000}, "feed": feed}],
        }
        with self.assertRaises(ezsdr.RunEnded) as failed:
            ezsdr.run(spec, profile, runs_dir=self.runs, duration=0.01)
        result = failed.exception.result
        reason = result.termination
        self.assertEqual(reason["kind"], "failed", result.manifest["termination"])
        self.assertEqual(reason["stage"], "prepare")
        self.assertIn("NX-3", reason["reason"])


POLYNOMIAL = {"model": "lab.memory_polynomial", "version": "lab.memory_polynomial 1", "coefficients": [[[1, 0]], [[0, 0]], [[-0.4, 0]]]}


class StageModels(unittest.TestCase):
    """A stage model the profile names (EA-7, EA-10d): the example server compiles in ``lab.*`` stages, the shipped one none. The profile's ``sim.radios`` is the tests' to write."""

    def setUp(self) -> None:
        ezsdr._client.find_server()
        self.server = example_server()
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")
        with ezsdr.connect(runs_dir=self.runs, rx={0: 0}) as sdr:
            self.base = copy.deepcopy(sdr.profile)

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def stage_profile(self, stage: dict) -> dict:
        profile = copy.deepcopy(self.base)
        profile["environment"]["sim.radios"] = {"radio": {"tx": {"0": {"stages": [stage]}}}}
        return profile

    def amplitude(self, profile: dict, server: Any) -> float:
        with ezsdr.connect(profile, server=server, runs_dir=self.runs, rx={0: 0}, tx={0: [0]}) as sdr:
            sdr.tx.repeat(TONE)
            sdr.sleep(0.006)  # the repeat is out (EA-17)
            y = sdr.rx.capture(4000)
        return float(np.median(np.abs(y[1000:])))  # the first samples are the radio's head (KL-47)

    def ended(self, profile: dict, server: Any = None) -> ezsdr.RunEnded:
        with self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(profile, server=server, runs_dir=self.runs, rx={0: 0}, tx={0: [0]})
        return raised.exception

    def test_a_stage_model_runs_on_the_example_server(self) -> None:
        # 0.5 - 0.4 * 0.5 * 0.5^2 = 0.45: the amplitude of the burst is 0.9 of what a Session without the stage hears.
        plain = self.amplitude(self.base, self.server)
        self.assertGreater(plain, 0.1)
        self.assertAlmostEqual(self.amplitude(self.stage_profile(POLYNOMIAL), self.server) / plain, 0.9, delta=1e-3)

    def test_run_ended_guidance_for_a_stage_on_the_shipped_server(self) -> None:
        name = "sim.radios.radio.tx.0.stages[0]"
        ended = self.ended(self.stage_profile(POLYNOMIAL))
        self.assertEqual(ended.termination["stage"], "validate")
        self.assertIn(f"CH-13: {name}: model lab.memory_polynomial is not in this server (see the server's --list-stages)", ended.termination["reason"])
        self.assertIn("EZSDR_SERVER", str(ended))
        self.assertIn(ezsdr.session.STAGE_HINT, str(ended))
        # The example server compiles the model in, under another version: the same note.
        ended = self.ended(self.stage_profile({**POLYNOMIAL, "version": "lab.memory_polynomial 0"}), self.server)
        self.assertEqual(ended.termination["stage"], "validate")
        # (the server's reason carries the violation in Debug form: its quotes are escaped)
        self.assertIn(f"CH-13: {name}: model lab.memory_polynomial has version", ended.termination["reason"])
        self.assertIn("lab.memory_polynomial 0", ended.termination["reason"])
        self.assertIn("(see the server's --list-stages)", ended.termination["reason"])
        self.assertIn(ezsdr.session.STAGE_HINT, str(ended))
        # No version: the stage is refused with its own sentence and no note (there is no `--list-stages` in it).
        ended = self.ended(self.stage_profile({k: v for k, v in POLYNOMIAL.items() if k != "version"}), self.server)
        self.assertEqual(ended.termination["stage"], "validate")
        self.assertIn(f"CH-13: {name}: version is required for model lab.memory_polynomial", ended.termination["reason"])
        self.assertNotIn(ezsdr.session.STAGE_HINT, str(ended))
        # A parameter the stage refuses ends the Session at prepare, with the stage's own sentence and no note.
        ended = self.ended(self.stage_profile({**POLYNOMIAL, "coefficients": []}), self.server)
        self.assertEqual(ended.termination["stage"], "prepare")
        self.assertIn("MR-44: sim.radios.radio.tx.0.stages[0] (lab.memory_polynomial): coefficients must be", ended.termination["reason"])
        self.assertNotIn(ezsdr.session.STAGE_HINT, str(ended))

    def front_end_profile(self, front_end: Optional[dict]) -> dict:
        profile = copy.deepcopy(self.base)
        if front_end is not None:
            profile["environment"]["sim.radios"] = {"radio": {"frontend": front_end}}
        profile["environment"]["sim.channel"] = {"couplings": [{"tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 0, "gain_db": 0.0}]}
        return profile

    def leak(self, profile: dict, server: Any) -> float:
        # Channel 0 repeats a constant (the local oscillator); channel 1 (the IQ channel, in a stream of its own because a coupled port needs one) sends nothing. The receiver's tune is at its least, 10 MHz,
        # away from the oscillator's carrier, which is half the rate, so the leak sits on the edge of the receiver's band (CH-15): the band-limiting kernel passes the overlap of the two bands, half of one
        # rate wide, and half the amplitude of a tone on its edge.
        rx, tx = {0: ezsdr.Stream(0, sample_rate=20e6, frequency={0: 10e6})}, {0: [0], 1: ezsdr.Stream([1], sample_rate=20e6)}
        with ezsdr.connect(profile, server=server, runs_dir=self.runs, rx=rx, tx=tx) as sdr:
            sdr.tx.repeat(TONE)
            sdr.sleep(0.006)  # the repeat is out (EA-17)
            y = sdr.rx.capture(4000)
        return float(np.median(np.abs(y[1000:])))  # the first samples are the radio's head (KL-47)

    def test_a_front_end_runs_on_the_example_server(self) -> None:
        # The mixer's local oscillator leaks into the receiver (-20 dBc of a constant of modulus 0.5 turned to unit size is 0.1, and half of that on the edge of the receiver's band, 0.05) although the IQ channel
        # sends nothing; without the front end nothing is heard.
        mixer = {"model": "lab.iq_mixer", "version": "lab.iq_mixer 1", "lo_channel": 0, "iq_channel": 1, "lo_leak_dbc": -20.0}
        self.assertAlmostEqual(self.leak(self.front_end_profile(mixer), self.server), 0.05, delta=1e-3)
        self.assertLess(self.leak(self.front_end_profile(None), self.server), 1e-3)
        # The shipped server has no front end: the same note as for a stage the server lacks (EA-10d).
        with self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(self.front_end_profile(mixer), runs_dir=self.runs, rx={0: 0}, tx={0: [0], 1: [1]})
        ended = raised.exception
        self.assertEqual(ended.termination["stage"], "validate")
        self.assertIn("CH-13: sim.radios.radio.frontend: model lab.iq_mixer is not in this server (see the server's --list-stages)", ended.termination["reason"])
        self.assertIn(ezsdr.session.STAGE_HINT, str(ended))
        # A model of the other kind: its own sentence, naming where it goes, and no note (the server has it).
        ended = self.ended(self.front_end_profile({**POLYNOMIAL}), self.server)
        self.assertEqual(ended.termination["stage"], "validate")
        self.assertIn("CH-13: sim.radios.radio.frontend: model lab.memory_polynomial is a stage, not a front end; put it in a channel's stages", ended.termination["reason"])
        self.assertNotIn(ezsdr.session.STAGE_HINT, str(ended))
        ended = self.ended(self.stage_profile(mixer), self.server)
        self.assertEqual(ended.termination["stage"], "validate")
        self.assertIn("CH-13: sim.radios.radio.tx.0.stages[0]: model lab.iq_mixer is a front end, not a stage; put it in sim.radios.radio.frontend", ended.termination["reason"])
        self.assertNotIn(ezsdr.session.STAGE_HINT, str(ended))

    def test_a_top_level_run_of_an_unknown_stage_returns_a_failed_manifest(self) -> None:
        # KL-24: `run` raises `RunEnded` and adds no note to a Run's reason; the Manifest says what happened.
        profile = self.stage_profile(POLYNOMIAL)
        feed = profile["bindings"]["rec"].pop("feed")  # a Spec Run declares the feed in `outputs[]` (SB-22g)
        spec = {
            "version": 1,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
            "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000}, "feed": feed}],
        }
        with self.assertRaises(ezsdr.RunEnded) as failed:
            ezsdr.run(spec, profile, runs_dir=self.runs, duration=0.01)
        result = failed.exception.result
        reason = result.termination
        self.assertEqual(reason["kind"], "failed", result.manifest["termination"])
        self.assertIn("--list-stages", reason["reason"])
        self.assertNotIn(ezsdr.session.STAGE_HINT, reason["reason"])
        self.assertEqual(reason["stage"], "validate")


if __name__ == "__main__":
    unittest.main()
