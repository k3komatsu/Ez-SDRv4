"""Smoke tests of the examples (python/examples/), each run on the Mock in its quick configuration and held to its key result.

    cargo build -p ezsdr-server -p ezsdr-acceptance --bin ezsdr-server --bin ezsdr-example-server
    EZSDR_SERVER=<target>/debug/ezsdr-server EZSDR_EXAMPLE_SERVER=<target>/debug/ezsdr-example-server python3 -m unittest discover -s python/tests

Both servers are required (the example server only by ``gated_frames``, which fails, not skips, without it). The examples run in virtual time on the Mock (no profile named, no figure), so no result here depends on a
wall clock: the noise is seeded (``sim.seed``) and the faults are at fixed instants.
"""

from __future__ import annotations

import contextlib
import importlib
import io
import json
import os
import re
import sys
import tempfile
import unittest
import unittest.mock
import warnings
from pathlib import Path

PYTHON_DIR = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(PYTHON_DIR), str(PYTHON_DIR / "examples")]

import numpy as np  # noqa: E402

import ezsdr  # noqa: E402


def example(name: str, **kwargs: object) -> dict:
    """Runs ``examples/<name>.py``'s ``main`` quickly, its Sessions' directories in a temporary directory."""
    with tempfile.TemporaryDirectory(prefix="ezsdr-example-") as runs, contextlib.redirect_stdout(io.StringIO()):
        return importlib.import_module(name).main(quick=True, runs_dir=runs, figures=False, **kwargs)


SESSIONS = Path(tempfile.gettempdir())


def leftovers() -> set:
    """What an example would leave outside its own runs directory: Session directories in the temporary directory, an ``ezsdr-runs`` in the working directory."""
    return {str(p) for p in SESSIONS.glob("session-*")} | {str(p) for p in Path("ezsdr-runs").glob("*")}


class Examples(unittest.TestCase):
    def setUp(self) -> None:
        # An example runs with no warning of the package: one would be an example that does not do what it asks (EA-16c).
        caught = warnings.catch_warnings()
        caught.__enter__()
        self.addCleanup(caught.__exit__, None, None, None)
        warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)
        # These tests are the simulation's: the profile and the gains the caller's environment names must not reach the examples (nor outlive them).
        patch = unittest.mock.patch.dict(os.environ)
        patch.start()
        self.addCleanup(patch.stop)
        for name in ("EZSDR_PROFILE", "EZSDR_TX_GAIN_DB", "EZSDR_RX_GAIN_DB", "EZSDR_TX_GAINS", "EZSDR_RATE", "EZSDR_FIGURES"):
            os.environ.pop(name, None)
        before = leftovers()
        self.addCleanup(lambda: self.assertEqual(leftovers(), before, "an example wrote outside its runs directory"))

    def test_the_readme_s_programs_run(self) -> None:
        blocks = re.findall(r"```python\n(.*?)```", (PYTHON_DIR.parent / "README.md").read_text(), re.S)
        self.assertGreaterEqual(len(blocks), 3)
        connect = ezsdr.connect
        with tempfile.TemporaryDirectory(prefix="ezsdr-readme-") as runs, contextlib.redirect_stdout(io.StringIO()) as out:
            with unittest.mock.patch.object(ezsdr, "connect", lambda *a, **k: connect(*a, runs_dir=runs, **k)):
                for block in blocks:
                    if "connect(" in block:  # a whole program
                        exec(block, {})
                    else:  # the lines about one Session, which show a coercion warning
                        with warnings.catch_warnings(), ezsdr.connect(rx={0: 0}, tx={0: 0}) as sdr:
                            warnings.filterwarnings("ignore", category=ezsdr.CoercionWarning)
                            exec(block, {"sdr": sdr, "ezsdr": ezsdr, "x": np.full(1000, 0.25 + 0j)})
        # The sweep's three peaks: 6 dB more transmit gain, twice the amplitude.
        peaks = [float(line.split()[1]) for line in out.getvalue().splitlines() if line.split()[0] in ("0", "6", "12")]
        np.testing.assert_allclose(peaks, [0.25, 0.5, 1.0], rtol=0.01)
        # Two captures asked for by instant: each begins where it was asked to.
        self.assertEqual([line for line in out.getvalue().splitlines() if line.endswith(" s")], ["0.01 s: 0.01 s", "0.02 s: 0.02 s"])

    def test_the_v3_guide_s_program_runs_and_its_profile_connects(self) -> None:
        text = (PYTHON_DIR.parent / "MIGRATING_FROM_V3.md").read_text()
        program, streams = re.findall(r"```python\n(.*?)```", text, re.S)
        connect = ezsdr.connect
        with tempfile.TemporaryDirectory(prefix="ezsdr-guide-") as runs, contextlib.redirect_stdout(io.StringIO()) as out:
            with unittest.mock.patch.object(ezsdr, "connect", lambda *a, **k: connect(*a, runs_dir=runs, **k)):
                exec(program, {})
                # The hardware profile, with the simulated radio in the USRP's place.
                (profile,) = map(json.loads, re.findall(r"```json\n(.*?)```", text, re.S))
                radio = profile["bindings"]["radio"]
                radio["module"] = {"id": "ezsdr.radio.mock"}
                for key in ("args", "clock_source", "time_source"):
                    self.assertEqual(len(radio["selector"].pop(key)), 1)
                profile["bindings"]["sim"] = {"module": {"id": "ezsdr.sim-engine"}, "selector": {}}
                profile["bindings"]["rec"]["selector"]["dir"] = runs
                profile["authority"], profile["environment"]["ezsdr.time"]["class"] = "sim", "simulation"
                with eval(streams, {"ezsdr": ezsdr, "profile": profile}) as sdr:
                    self.assertEqual([sdr.effective["radio"][f"radio.tx.c{c}.frequency_hz"] for c in (0, 1)], [0.0, 2.4e9])
        self.assertEqual(out.getvalue().split(), ["45"] * 3)

    def test_timed_loopback_finds_the_chirp_at_the_same_sample_every_time(self) -> None:
        r = example("timed_loopback")
        # The channel's 25 samples (25 us at 1 MS/s) and the Mock X3x0's 45-sample transmit path delay (MR-44).
        self.assertEqual(r["peaks"], [70] * len(r["peaks"]))
        self.assertEqual(r["expected"], 70)

    def test_sweep_power_follows_the_gain_and_a_rerun_reproduces_its_capture(self) -> None:
        r = example("sweep")
        # The noise is referred to the receiver's input (MR-35): +10 dB of gain is +10 dB of power.
        np.testing.assert_allclose(np.diff(r["power_db"]), 10.0, atol=0.5)
        self.assertTrue(r["rerun_spec_same"])
        self.assertTrue(r["rerun_capture_same"])
        self.assertEqual(len({p["spec"] for p in r["points"]}), len(r["points"]), "each gain is its own Spec")
        self.assertEqual(len({p["capture"] for p in r["points"]}), len(r["points"]), "and its own capture")
        self.assertEqual([p["effective_gain"] for p in r["points"]], r["gains"], "the Manifest records the gain the radio ran with")
        # #143: every Run's capture file is in the runs directory's `captures`, not in the Session directory of the connection that read the profile.
        self.assertEqual({os.path.basename(os.path.dirname(p["uri"])) for p in r["points"]}, {"captures"}, [p["uri"] for p in r["points"]])

    def test_scheduled_run_finds_its_burst_at_the_sample_the_document_names(self) -> None:
        r = example("scheduled_run")
        self.assertEqual(r["found"], 70)
        self.assertGreater(r["drop_db"], 20)

    def test_the_receiver_estimates_what_the_channel_was_set_to_and_the_software_radio_refuses_what_an_x310_refuses(self) -> None:
        r = example("simulation_then_hardware")
        self.assertEqual(len(r["rows"]), 2)
        for (want_snr, want_delay, delay, gain, snr), tx_gain in zip(r["rows"], (0, 12)):
            self.assertEqual(delay, want_delay)
            self.assertAlmostEqual(gain, r["expect"]["coupling_db"] + tx_gain, delta=0.1)
            self.assertAlmostEqual(snr, want_snr, delta=0.5)
        self.assertIn("RM-8: 100 is outside 0..31.5", r["refusal"])

    def test_gated_frames_joins_a_frame_across_two_captures_by_time_and_survives_cancelled_requests(self) -> None:
        # Needs the example embedding server (README); it fails, not skips, without it. The squelch and the Mock are deterministic, so the numbers are exact.
        r = example("gated_frames")
        found = [f["at"] for f in r["found"]]
        self.assertEqual(len(found), 12, "every frame the transmitter sent in the observed time, none twice")
        self.assertEqual([b - a for a, b in zip(found, found[1:])], [r["period"]] * 11, "each frame is one period after the one before, on the SampleClock: the joins are by time")
        self.assertTrue(all(f["spans"] for f in r["found"]), "each frame crossed the boundary of two captures (a capture is shorter than a frame)")
        self.assertEqual((r["runs"], r["timeouts"], r["omitted"]), (12, 12, 11))
        # The one request the example gave up before it started: a Warning, the Manifest's record of a cancel (HD-11), which fails neither the Run nor the example (F5-5).
        ((severity, reason),) = r["cancelled"]
        self.assertEqual(severity, "warning")
        self.assertTrue(reason.startswith("HD-11: cancelled by action"), reason)
        self.assertEqual(example("gated_frames"), r, "a rerun is the same")

    def test_cfo_estimate_finds_the_tuned_offset(self) -> None:
        r = example("cfo_estimate")
        rows = r["rows"]
        self.assertGreaterEqual(len(rows), 2)
        self.assertTrue(any(row["applied_hz"] > 0 for row in rows) and any(row["applied_hz"] < 0 for row in rows), "both signs were applied")
        # 100 Hz is far above a lag-1 estimate's spread at N = 10 000 and 40 dB (well under 1 Hz), yet far below the smallest offset (1 kHz).
        for row in rows:
            self.assertLessEqual(abs(row["applied_hz"] - row["set_hz"]), 1, row)
            self.assertLessEqual(abs(row["estimate_hz"] - row["applied_hz"]), 100, row)

    def test_a_gap_is_reported_with_its_pieces(self) -> None:
        r = example("gaps")
        self.assertTrue(r["gap"], "CaptureGap was raised")
        self.assertEqual(len(r["lengths"]), 2)
        self.assertEqual(sum(r["lengths"]), r["n"], "the pieces hold the samples asked for")
        self.assertIsNone(r["gaps"][0])
        self.assertGreater(r["gaps"][1], 0)
        self.assertEqual(r["span"], sum(r["lengths"]) + r["gaps"][1], "the capture spans its pieces and the gap between them")

    def test_replay_capture_finds_the_marker_at_the_expected_sample(self) -> None:
        r = example("replay_capture")
        self.assertEqual(r["expected"], 45)
        self.assertEqual(r["peak"], r["expected"])

    def test_the_ofdm_link_is_error_free_at_high_snr_and_near_theory_at_mid_snr(self) -> None:
        rows = {row["tx_gain"]: row for row in example("ofdm_ber")["rows"]}
        self.assertEqual(rows[15]["errors"], 0)
        mid = rows[3]
        # The channel estimate of four training symbols costs about 1 dB: at 3.4 dB (QPSK: 7e-2) the measured BER is 1 to 1.6 times QPSK's theory at the estimated Es/N0.
        self.assertGreater(mid["errors"], 0)
        self.assertLess(mid["ber"], 2 * mid["theory"])
        self.assertGreater(mid["ber"], 0.8 * mid["theory"])
        self.assertAlmostEqual(mid["snr"], mid["conf"], delta=0.5, msg="the estimated Es/N0 is the one the gain law gives")

    def test_the_ofdm_receiver_finds_no_frame_in_silence_or_noise(self) -> None:
        import ofdm_ber

        frame, train, bits = ofdm_ber.build_frame()
        noise = (np.random.default_rng(0).standard_normal((2, 2 * len(frame))) * [[0.03], [0.03]]).astype(np.float32)
        for y in (np.zeros(2 * len(frame), np.complex64), (noise[0] + 1j * noise[1]).astype(np.complex64)):
            self.assertIsNone(ofdm_ber.receive(y, frame, train, bits, 4))

    def test_without_a_gain_named_a_hardware_run_is_one_point_at_the_default_gain(self) -> None:
        from _common import tx_gains

        os.environ["EZSDR_PROFILE"] = "/nonexistent.json"  # on hardware: nothing chooses a gain for the caller
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(tx_gains([0, 3, 6]), [0.0])
            os.environ["EZSDR_TX_GAIN_DB"] = "-2"
            self.assertEqual(tx_gains([0, 3, 6]), [-2.0])
            os.environ["EZSDR_TX_GAINS"] = "1,2"
            self.assertEqual(tx_gains([0, 3, 6]), [1.0, 2.0])


if __name__ == "__main__":
    unittest.main()
