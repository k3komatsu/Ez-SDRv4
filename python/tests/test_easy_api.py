"""Phase 6's Python carriers (plan/phase6/00-overview.md §8), run against ezsdr-server.

    cargo build -p ezsdr-server
    EZSDR_SERVER=<target>/debug/ezsdr-server python3 -m unittest discover -s python/tests

The server is required: without it every test fails, naming how to build it (GY-7).
"""

from __future__ import annotations

import copy
import faulthandler
import gc
import hashlib
import json
import math
import os
import pickle
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import types
import unittest
import warnings
from contextlib import suppress
from decimal import Decimal
from fractions import Fraction
from typing import Any, Optional
import unittest.mock
from unittest.mock import Mock
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

PYTHON_DIR = Path(__file__).resolve().parents[1]


def ramp(n: int = 1000, channel: int = 0) -> np.ndarray:
    """A waveform whose magnitude grows sample by sample, so an offset is unambiguous."""
    k = np.arange(n)
    return (((k + 1) / (2 * n)) * np.exp(1j * (0.01 * k + channel))).astype(np.complex64)


SC16_STEP = np.float32(np.uint32(0x38000100).view(np.float32))  # fl32(1/32767), written out so that a rule change turns the tests red

# A capture is D(Q(.)) of a rotated D(Q(x)): each quantization is off by at most half a step, h = 0.5 / 32767 = 1.53e-5 per component, so the
# error of one sample is at most e = 2 sqrt(2) h = 4.3e-5 in magnitude (the transmit error rotated, plus the receive error). The least-squares
# phasor p = <x, y> / <x, x> then differs from the true one by at most e sum|x| / sum|x|^2 <= e sqrt(N) / ||x|| (Cauchy-Schwarz, N samples), and a
# residual component is at most e plus |x|max times that, plus 1e-6 of float32 slack. Both bounds are computed from the waveform and the capture.
SAMPLE_ERROR = 2 * np.sqrt(2) * 0.5 / 32767


def rotation(y: np.ndarray, x: np.ndarray) -> tuple:
    """The offset and phasor for a non-silent repeated ``x`` (MR-34), checked within the quantization bound: the residual per sample and a phasor
    magnitude of 1 (a 0 dB loopback), so a wrong gain fails even when the residual is zero."""
    assert np.min(np.abs(y)) > 1e-6, "capture is silent"
    offset = int(np.argmin(np.abs(np.abs(x) - np.abs(y[0]))))
    shifted = np.resize(np.roll(x, -offset), y.shape)
    # A least-squares phasor over the whole capture: y[0] / shifted[0] carries one sample's quantization error into every sample.
    phasor = np.vdot(shifted, y) / np.vdot(shifted, shifted)
    phasor_error = SAMPLE_ERROR * np.sqrt(y.size) / np.linalg.norm(shifted)
    assert abs(abs(phasor) - 1) <= phasor_error + 1e-6, f"phasor magnitude {abs(phasor)} is not 1 within {phasor_error}"
    bound = SAMPLE_ERROR + np.max(np.abs(shifted)) * phasor_error + 1e-6
    residual = y - shifted * phasor
    assert np.max(np.abs(residual)) <= bound, f"residual {np.max(np.abs(residual))} beyond {bound}"
    return offset, phasor


def on_grid(x: np.ndarray) -> np.ndarray:
    """``x`` as the sc16 wire carries it (RM-2): ``D(Q(x))`` per component, independently of the Mock's code."""
    q = np.clip(np.rint(x.view(np.float32) * np.float32(32767)), -32768, 32767).astype(np.float32)
    return (q * SC16_STEP).view(np.complex64).reshape(x.shape)


def d_of(raw: bytes) -> np.ndarray:
    """The complex64 values of sc16 bytes by ``D(q) = q · fl32(1/32767)``, written here and not taken from the package (RM-2)."""
    return (np.frombuffer(raw, dtype="<i2").astype(np.float32) * SC16_STEP).view(np.complex64)


class EasyApi(unittest.TestCase):
    def setUp(self) -> None:
        ezsdr._client.find_server()  # fails with the build instruction when absent
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self, profile: dict = None, **streams: object) -> ezsdr.Session:
        streams.setdefault("rx", {0: 0})  # a Session receives only through the streams it asks for (RM-30)
        return ezsdr.connect(profile, runs_dir=self.runs, **streams)

    def default_profile(self) -> dict:
        with self.connect() as sdr:
            return copy.deepcopy(sdr.profile)

    def cf32_profile(self) -> dict:
        """The default profile with its recorder fed from the cf32 view ``rx0`` (the default feeds ``rx0_sc16``, EA-9)."""
        profile = self.default_profile()
        profile["bindings"]["rec"]["feed"]["port"]["port"] = "rx0"
        profile["placements"]["links"][0]["from"]["port"] = "rx0"
        return profile

    def replay_profile(self, link_gbps: int = 10) -> dict:
        """The default profile's Mock radio as a receive Replay radio on one link."""
        profile = self.default_profile()
        selector = profile["bindings"]["radio"]["selector"]
        selector["rx_replay"] = True
        selector["link_gbps"] = [link_gbps]
        return profile

    def add_second_replayer(self, profile: dict) -> str:
        """Adds a recorder fed from ``radio``'s ``rx1_sc16`` beside the default recorder."""
        binding = copy.deepcopy(profile["bindings"]["rec"])
        binding["feed"]["port"]["port"] = "rx1_sc16"
        profile["bindings"]["rec1"] = binding
        link = copy.deepcopy(profile["placements"]["links"][0])
        link["from"]["port"] = "rx1_sc16"
        link["to"]["component"] = "rec1"
        profile["placements"]["links"].append(link)
        return "rec1"

    def wait_for_tx_signal(self, sdr: ezsdr.Session) -> None:
        # An untimed repeat is admitted at the declared command lead, 5 ms after its Action (KC-28; RS-19's
        # earliest instant), and x3xx's TX path is 45 samples (46 µs at 1 Msps): after 6 ms of Run time the waveform is out.
        sdr.sleep(0.006)

    def add_recorder(self, profile: dict, stream: int) -> str:
        name = f"rec{stream}"
        binding = copy.deepcopy(profile["bindings"]["rec"])
        binding["selector"]["dir"] = str(Path(self.runs) / f"captures-{stream}")
        binding["feed"]["port"]["port"] = f"rx{stream}"
        profile["bindings"][name] = binding
        link = copy.deepcopy(profile["placements"]["links"][0])
        link["from"]["port"] = f"rx{stream}"
        link["to"]["component"] = name
        profile["placements"]["links"].append(link)
        return name

    def test_ea_16_a_waveform_document_is_an_input_that_a_session_accepts(self) -> None:
        x = ramp()
        reference, data = ezsdr.waveform(x)
        self.assertEqual(set(reference), {"id", "kind", "uri", "hash", "size_bytes", "channels", "contract"})
        self.assertEqual(reference["contract"], "ezsdr.stream.cf32")
        self.assertEqual((reference["channels"], ezsdr.waveform(np.stack([x, x]))[0]["channels"]), (1, 2))
        spec = {"version": 1, "inputs": [reference]}
        with self.connect(tx={0: [0]}, session_spec=spec, inputs=[(reference, data)]) as sdr:
            pass
        self.assertEqual(sdr.manifest["inputs"], [reference])

    # -- Vision §57 and §58 #13

    def test_v57_repeat_then_capture_in_software(self) -> None:
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(x)
            # The transmit clock starts with the Session and the untimed repeat is admitted 5 ms after its
            # Action (the declared command lead, KC-28; RS-19, RM-25); 60 ms of Run time puts the waveform on the air.
            sdr.sleep(0.06)
            y = sdr.rx.capture(3000)
        self.assertEqual((y.shape, y.dtype), ((3000,), np.complex64))
        _, phasor = rotation(y, x)
        self.assertAlmostEqual(abs(phasor), 1.0, places=5)
        manifest = sdr.manifest
        self.assertEqual([e for e in manifest["events"]["delivered"] if e["kind"] == "radio.TIME_ERROR"], [])
        # The action log: every call, in order.
        log = manifest["action_log"]
        self.assertEqual([entry["seq"] for entry in log], [0, 1])
        self.assertEqual([entry["action"]["kind"] for entry in log], ["vocabulary", "vocabulary"])
        self.assertEqual([entry["action"].get("verb") for entry in log], ["start_repeat", "capture"])
        # The waveform hash.
        digest = "sha256:" + hashlib.sha256(x.astype("<c8").tobytes()).hexdigest()
        self.assertEqual([item["hash"] for item in manifest["inputs"]], [digest])
        self.assertEqual(ezsdr.waveform(x)[0]["hash"], digest)
        # The capture's first sample time and validity flags.
        (artifact,) = manifest["artifacts"]["rec"]
        continuity = artifact["continuity"][0]
        self.assertIn("ticks", continuity["first"])
        self.assertEqual(continuity["valid"], [[{"start": continuity["first"], "len": 3000}]])
        # The effective configuration, in the `radio` fragment's own report (SB-41).
        report = manifest["prepare"]["reports"]["radio"]
        self.assertIn("radio.rx.s0.sample_rate_hz", report["effective"])

    def test_v58_13_the_session_manifest_is_written_and_complete(self) -> None:
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(ramp())
            with self.assertRaises(ezsdr.Rejected):
                sdr.set("radio", "radio.rx.s0.sample_rate_hz", 1e12)
            sdr.rx.capture(100)
        self.assertIsNotNone(sdr.manifest["hash"], "the Manifest is sealed")
        self.assertEqual(Path(sdr.manifest_path), Path(sdr.dir) / "manifest.json")
        self.assertEqual(json.loads(Path(sdr.manifest_path).read_text()), sdr.manifest)
        outcomes = [entry["outcome"]["kind"] for entry in sdr.manifest["action_log"]]
        self.assertEqual(outcomes, ["admitted", "rejected", "admitted"], "the rejected call is logged too")
        # Generated waveforms (RS-44b..RS-44c): a Session places no component, so nothing is admitted, and the implicit Spec states the default mode.
        self.assertEqual(sdr.manifest["generated_waveforms"], {"admitted": 0, "kept": [], "not_kept": 0})
        self.assertEqual(sdr.manifest["spec"]["body"]["policies"]["generated_waveforms"], "count")

    def test_v58_16_a_rejected_call_raises_and_is_logged(self) -> None:
        # A transmit value outside the RF envelope is refused at admission, on the stream it is judged for (RM-19, RM-21).
        profile = self.default_profile()
        profile["environment"]["radio.rf_envelope"] = {"allowed_bands": [{"lo_hz": 2.4e9, "hi_hz": 2.5e9}]}
        with self.connect(profile, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.set("radio", "radio.tx.c0.frequency_hz", 2.6e9)
            self.assertTrue(any(v["check"] == "radio.rf_envelope" and v["key"] == "radio.tx.c0.frequency_hz" for v in raised.exception.violations), raised.exception.violations)
            self.assertEqual(sdr.tx_channels[0].frequency, 2.45e9, "the rejected value was never applied")
        self.assertEqual(sdr.manifest["action_log"][-1], raised.exception.entry)

    def test_ea_16_a_lone_surrogate_fails_before_a_request_and_the_session_stays(self) -> None:
        # A str that is not Unicode text cannot go on the wire; escaped as "\ud800" it ended the server (#112).
        def strings(value: object) -> list:
            """Every string key and value in ``value``, at any depth."""
            if isinstance(value, str):
                return [value]
            if isinstance(value, dict):
                return [text for key, item in value.items() for text in strings(key) + strings(item)]
            if isinstance(value, list):
                return [text for item in value for text in strings(item)]
            return []

        with self.connect() as sdr:
            for value in ["\ud800", {"\udfff": 1}]:
                try:
                    sdr.set("radio", "radio.rx.c0.gain_db", value)
                except Exception as caught:
                    self.assertIsInstance(caught, UnicodeEncodeError)
                else:
                    self.fail(f"a lone surrogate in {value!r} was sent")
            with self.assertRaises(ezsdr.Rejected):  # a non-ASCII key is Unicode text: it reaches the Kernel and is logged
                sdr.set("radio", "radio.rx.c0.gain_db", {"é": 1})
            sdr.sleep(0.001)  # the Session still answers
        log = sdr.manifest["action_log"]
        self.assertEqual(len(log), 1, f"only the Unicode-keyed set was sent and logged; the advance is no SessionAction: {log}")
        self.assertEqual(log[0]["action"]["kind"], "set_parameter")
        self.assertEqual(log[0]["action"]["value"], {"é": 1}, "the set that reached the Kernel is the non-ASCII one")
        self.assertEqual(log[0]["outcome"]["kind"], "rejected")
        for text in strings(log):
            self.assertFalse(any(0xD800 <= ord(ch) <= 0xDFFF for ch in text), f"a lone surrogate reached the Manifest: {text!r}")

    # -- Vision §3's second snippet

    def test_v3_parameters_through_attributes(self) -> None:
        # A receive channel's frequency, gain and antenna are asked for at connect, read through the attributes, and set on a stopped stream
        # (RM-21, EA-16); the rate waits for the bench, and a transmit value is taken while its bursts do not hold it (note 47 stage 4).
        stream = ezsdr.Stream(0, sample_rate=19.5e6, frequency={0: 2.45e9}, gain={0: 20}, antenna={0: "RX2"})
        with self.connect(rx={0: stream}, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            channel = sdr.rx_channels[0]
            self.assertEqual((channel.frequency, sdr.rx.sample_rate, channel.gain, channel.antenna), (2.45e9, 20e6, 20.0, "RX2"), "19.5 Msps is coerced to the x3xx grid at connect")
            # While the stream streams the Provider refuses what the Kernel admits (KC-27): `Rejected`, with its event.
            for name, value in (("frequency", 2.4e9), ("gain", 10), ("antenna", "RX2")):
                with self.assertRaises(ezsdr.Rejected) as refused:
                    setattr(channel, name, value)
                self.assertEqual(refused.exception.event["kind"], "radio.COMMAND_REJECTED")
                self.assertIn("streaming", str(refused.exception))
            with self.assertRaises(AttributeError) as refused:
                sdr.rx.sample_rate = 10e6
            self.assertIn("held-open streamer", str(refused.exception))
            sdr.tx_channels[0].frequency = 2.4e9
            self.assertEqual(sdr.tx_channels[0].frequency, 2.4e9, "a transmit value on an idle stream is taken")
            self.assertEqual(sdr.rx.sample_rate, 20e6, "nothing changed")
        self.assertEqual([entry["action"]["kind"] for entry in sdr.manifest["action_log"]], ["set_parameter"] * 4, "the client refusals submit nothing")

    def test_ea_16_channel_keys_and_stream_membership(self) -> None:
        # The channels' values and stream membership are asked for at connect; the setters refuse during the Run
        # (a client Error naming connect), and the Kernel's refusal stays pinned through `set` (RS-52).
        tx = ezsdr.Stream([0], frequency={0: 2.45e9}, gain={0: 10}, antenna={0: "TX/RX"})
        with self.connect(rx={1: ezsdr.Stream([0], sample_rate=20e6, frequency={0: 2.45e9}, gain={0: 10}, antenna={0: "RX2"})}, tx={0: tx}) as sdr:
            rx, tx = sdr.rx_channels[0], sdr.tx_channels[0]
            self.assertEqual((rx.frequency, rx.gain, rx.antenna, rx.stream), (2.45e9, 10.0, "RX2", 1))
            self.assertEqual((tx.frequency, tx.gain, tx.antenna, tx.stream), (2.45e9, 10.0, "TX/RX", 0))
            self.assertEqual((sdr.rx_streams[0].channels, sdr.rx_streams[1].channels), ([], [0]))
            self.assertEqual((sdr.tx_streams[0].channels, sdr.tx_streams[1].channels), ([0], []))
            self.assertEqual(sdr.rx_streams[1].sample_rate, 20e6)
            for setter in (lambda: setattr(rx, "stream", 0), lambda: setattr(sdr.tx_streams[0], "sample_rate", 10e6), lambda: setattr(sdr.rx_streams[1], "sample_rate", 10e6)):
                with self.assertRaises(AttributeError):
                    setter()
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.set("radio", "radio.rx.c0.stream", 0)
            self.assertTrue(any(v["check"] == "ezsdr.update_class" and v["key"] == "radio.rx.c0.stream" for v in raised.exception.violations), raised.exception.violations)
            self.assertEqual(rx.stream, 1, "the rejected value was never applied")
        self.assertEqual([entry["action"]["kind"] for entry in sdr.manifest["action_log"]], ["set_parameter"])
        self.assertEqual(sdr.manifest["action_log"][-1]["outcome"]["kind"], "rejected")

    def test_ea_16_repeat_with_a_frequency_on_a_busy_stream_raises_and_sends_no_burst(self) -> None:
        # S13 (EA-16, RM-21): the Provider refuses a transmit value for a stream that is playing, so the call raises before its burst; the
        # playing burst is not stopped and no second burst is logged.
        with self.connect(tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            sdr.tx.repeat(ramp())
            sdr.sleep(0.01)
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx.repeat(ramp(), frequency={0: 2.46e9})
            self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
        self.assertEqual([entry["action"].get("verb") for entry in sdr.manifest["action_log"]].count("start_repeat"), 1, "no second burst is logged")

    def test_ea_16_a_replay_radio_refuses_an_odd_repeat_and_a_switch_with_rejected(self) -> None:
        # 8c-1 (EA-16, RM-13): on a Replay radio (the Mock's `tx_replay` selector key) an odd-length repeat and a switch are refused by the Provider with the Action's id, so the
        # call raises `Rejected` carrying the reason; the Session goes on and the next, even repeat is taken.
        profile = self.default_profile()
        profile["bindings"]["radio"]["selector"]["tx_replay"] = True
        with self.connect(profile, tx={0: [0]}) as sdr:
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx.repeat(ramp(1001))
            event = raised.exception.event
            self.assertEqual(event["kind"], "radio.COMMAND_REJECTED")
            self.assertIn(event["payload"]["action"], raised.exception.entry["outcome"]["dispatched"])
            self.assertIn("alignment of 2 samples", event["payload"]["reason"])
            sdr.tx.repeat(ramp(1000))
            sdr.sleep(0.05)
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx.switch(ramp(1000))
            self.assertIn("does not switch a repeat", raised.exception.event["payload"]["reason"])

    def test_ea_16_a_session_past_the_record_bound_warns_once_from_the_real_manifest(self) -> None:
        # RM-42, note 55 decision 8: N = 1 and two refused switches (no repeat plays, one rejected kind): the second row is counted, not listed, and `close()` warns once.
        import warnings

        profile = self.default_profile()
        profile["bindings"]["radio"]["selector"]["record_rows_per_kind"] = 1
        sdr = self.connect(profile, tx={0: [0]})
        for _ in range(2):
            with self.assertRaises(ezsdr.Rejected):
                sdr.tx.switch(ramp(1000))
        with warnings.catch_warnings(record=True) as seen:
            warnings.simplefilter("always")
            sdr.close()
        seen = [w for w in seen if issubclass(w.category, ezsdr.RecordBoundWarning)]
        self.assertEqual(len(seen), 1)
        (bound,) = [s["content"] for s in sdr.manifest["sections"] if s["name"] == "ezsdr.radio.mock.record_bound"]
        (limits,) = [s["content"] for s in sdr.manifest["sections"] if s["name"] == "ezsdr.radio.mock.limits"]
        self.assertEqual(limits["record_rows_per_kind"], 1)
        self.assertIn("keeps the first 1 row of each kind", str(seen[0].message))
        self.assertEqual(list(bound["omitted"]), ["rejected"])
        for part in ("ezsdr.radio.mock.record_bound", "rejected: ", "record_rows_per_kind"):
            self.assertIn(part, str(seen[0].message))

    def test_ea_16_a_transmit_value_on_an_empty_stream_is_used_by_the_next_repeat(self) -> None:
        # S1 (EA-16, RM-21): after a repeat stops and its in-flight window passes, a transmit value is taken and the next repeat radiates it.
        x = ramp()
        with self.retune_session() as sdr:
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            sdr.tx.stop()
            sdr.sleep(0.02)  # past the 10 ms window (x3xx tx_in_flight_ns)
            sdr.tx_channels[0].frequency = 2.0e9
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            y = sdr.rx.capture(1000)
        rotation(y, x)

    def test_ea_16_a_transmit_value_for_a_booked_stream_is_rejected_and_the_burst_keeps_its_value(self) -> None:
        # S2 (EA-16, RM-21): a repeat booked for the future holds the stream; a value before its start is refused, and the burst radiates the value it had.
        x = ramp()
        with self.connect(rx={0: ezsdr.Stream(0, frequency={0: 2.45e9})}, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            at = sdr.after(0.05)
            sdr.tx.repeat(x, at=at, wait=False)
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx_channels[0].frequency = 2.0e9
            self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
            y = sdr.rx.capture(3000, at=dict(at, ticks=at["ticks"] - 1_000_000))
        offset, _ = rotation(y[1000 + 45:], x)
        self.assertEqual(offset, 0)

    def test_ea_16_a_transmit_value_after_a_stop_waits_for_the_in_flight_window(self) -> None:
        # S3 (EA-16, RM-16, RM-21): a value is refused while the repeat plays and within the in-flight window after its Stop, and taken after it.
        with self.retune_session() as sdr:
            sdr.tx.repeat(ramp())
            sdr.sleep(0.01)
            with self.assertRaises(ezsdr.Rejected):
                sdr.tx_channels[0].frequency = 2.0e9
            sdr.tx.stop(wait=False)
            sdr.sleep(0.001)
            with self.assertRaises(ezsdr.Rejected):
                sdr.tx_channels[0].frequency = 2.0e9
            sdr.sleep(0.02)
            sdr.tx_channels[0].frequency = 2.0e9
            self.assertEqual(sdr.tx_channels[0].frequency, 2.0e9)
            sdr.tx.repeat(ramp())
            sdr.tx.stop()
            sdr.tx_channels[0].frequency = 2.1e9

    def test_ea_16_the_last_transmit_value_before_a_repeat_is_the_one_it_transmits(self) -> None:
        # S4 (EA-16, RM-21): two values on an empty stream; the repeat radiates the last one, and the connect value is not heard.
        x = ramp()
        with self.retune_session(rx={0: ezsdr.Stream(0, frequency={0: 2.1e9})}) as sdr:
            sdr.tx_channels[0].frequency = 2.2e9
            sdr.tx_channels[0].frequency = 2.1e9
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            y = sdr.rx.capture(1000)
        rotation(y, x)

    def test_ea_16_a_value_for_an_empty_transmit_stream_leaves_the_busy_one_undisturbed(self) -> None:
        # S6 (EA-16, RM-21): stream 0 repeats while stream 1 is empty; a value for stream 1 is taken and the repeat on stream 0 radiates its own waveform.
        x = ramp()
        with self.connect(rx={0: ezsdr.Stream(0, frequency={0: 2.45e9})}, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9}), 1: [1]}) as sdr:
            sdr.tx_streams[0].repeat(x)
            sdr.sleep(0.01)
            sdr.tx_channels[1].frequency = 2.0e9
            self.assertEqual(sdr.tx_channels[1].frequency, 2.0e9)
            y = sdr.rx.capture(1000)
        rotation(y, x)

    def test_ea_16_repeat_validates_every_channel_before_sending(self) -> None:
        # Sol 8 (EA-16): every channel and value is checked before the first request, so a bad argument sends nothing.
        bad = [
            {"frequency": {0: 2.46e9, 5: 2.47e9}},  # channel 5 is not in the stream
            {"frequency": {0: 2.46e9}, "gain": {0: "loud"}},  # a gain is a number
            {"antenna": {0: 3}},  # an antenna is a string
        ]
        with self.connect(tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            for kwargs in bad:
                with self.assertRaises(ezsdr.Error, msg=str(kwargs)):
                    sdr.tx.repeat(ramp(), **kwargs)
            with self.assertRaises(ezsdr.Error):
                sdr.tx.repeat(np.zeros((2, 100), dtype=np.complex64), frequency={0: 2.46e9})
        self.assertEqual(sdr.manifest["action_log"], [], "nothing was sent")

    def test_ea_16_an_admitted_first_value_followed_by_a_refused_second_sends_no_burst(self) -> None:
        # Sol 8 (EA-16, RM-19): the frequency is admitted; the gain the envelope refuses stops the call before the burst, and the frequency is set back (D20).
        profile = self.default_profile()
        profile["environment"]["radio.rf_envelope"] = {"allowed_bands": [{"lo_hz": 2.4e9, "hi_hz": 2.5e9}], "max_gain_db": 10.0}
        with self.connect(profile, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx.repeat(ramp(), frequency={0: 2.46e9}, gain={0: 20.0})
            self.assertTrue(any(v["check"] == "radio.rf_envelope" for v in raised.exception.violations), raised.exception.violations)
            self.assertEqual(sdr.tx_channels[0].frequency, 2.45e9, "a refused call changes nothing")
        actions = [(entry["action"].get("key") or entry["action"].get("verb"), entry["outcome"]["kind"]) for entry in sdr.manifest["action_log"]]
        self.assertEqual(actions, [("radio.tx.c0.frequency_hz", "admitted"), ("radio.tx.c0.gain_db", "rejected"), ("radio.tx.c0.frequency_hz", "admitted")], "no burst is sent")

    def test_ea_16_a_channel_gain_on_an_empty_stream_is_accepted_before_a_repeat(self) -> None:
        with self.connect(tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            sdr.tx_channels[0].gain = 5.0
            self.assertEqual(sdr.tx_channels[0].gain, 5.0)
            sdr.tx.repeat(ramp())
        self.assertEqual([entry["outcome"]["kind"] for entry in sdr.manifest["action_log"]], ["admitted", "admitted"])

    def test_ea_16_a_transmit_sample_rate_names_the_bench_condition(self) -> None:
        with self.connect(tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})}) as sdr:
            with self.assertRaises(AttributeError) as refused:
                sdr.tx_streams[0].sample_rate = 10e6
        self.assertIn("held-open streamer", str(refused.exception))
        self.assertEqual(sdr.manifest["action_log"], [], "nothing was sent")

    def test_ea_16_stream_channels_are_read_only(self) -> None:
        with self.connect() as sdr:
            stream = sdr.rx_streams[0]
            self.assertEqual(stream.channels, [0])
            with self.assertRaises(AttributeError):
                stream.channels = [1]
            with self.assertRaises(AttributeError):
                sdr.rx_channels[1].stream = 0
            self.assertEqual(stream.channels, [0], "membership is fixed during the Run")

    def test_ea_16_radio_side_is_stream_zero(self) -> None:
        # The streams differ in rate at connect (the setters refuse during the Run), so an alias of another stream shows.
        rx = {0: ezsdr.Stream([0], sample_rate=2e6), 1: ezsdr.Stream([1], sample_rate=20e6)}
        tx = {0: ezsdr.Stream([0], sample_rate=2e6), 1: ezsdr.Stream([1], sample_rate=20e6)}
        with self.connect(rx=rx, tx=tx) as sdr:
            radio = sdr.radio()
            self.assertIs(radio.rx, radio.rx_streams[0])
            self.assertIs(radio.tx, radio.tx_streams[0])
            self.assertEqual((sdr.rx.sample_rate, sdr.tx.sample_rate), (2e6, 2e6))
            self.assertEqual((sdr.rx_streams[1].sample_rate, sdr.tx_streams[1].sample_rate), (20e6, 20e6))
            self.assertEqual(sdr.rx_channels[0].stream, radio.rx_channels[0].stream)
            self.assertEqual(sdr.rx_streams[0].channels, radio.rx_streams[0].channels)

    def test_ea_16_alias_without_stream_zero_raises_error(self) -> None:
        profile = self.default_profile()
        profile["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
        profile["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 1, "tx": 0}
        profile["environment"]["sim.channel"]["couplings"] = []
        with self.connect(profile) as sdr:
            with self.assertRaises(ezsdr.Error):
                _ = sdr.tx

    def test_ea_16_stream_one_actions_target_their_nodes(self) -> None:
        with self.connect(rx={0: 0, 1: 1}, tx={1: [1]}) as sdr:
            stopped = sdr.rx_streams[1].stop()
            started = sdr.rx_streams[1].start()
            repeated = sdr.tx_streams[1].repeat(ramp())
        self.assertEqual(started["action"]["target"]["path"], "rx/s1")
        self.assertEqual(stopped["action"]["target"]["path"], "rx/s1")
        self.assertEqual(repeated["action"]["target"]["path"], "tx/s1")

    def test_ea_16_repeat_refuses_a_channel_count_mismatch_before_submit(self) -> None:
        with self.connect(tx={0: [0]}) as sdr:
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.tx_streams[0].repeat(np.stack([ramp(), ramp()]))
            self.assertIn("1 channels", str(raised.exception))
            self.assertIn("waveform has 2", str(raised.exception))
        actions = [entry["action"] for entry in sdr.manifest["action_log"]]
        self.assertEqual(actions, [], "the stream's channels were set at connect, and the refused call sent nothing")

    def test_ea_09_without_a_profile_every_receive_stream_has_a_recorder(self) -> None:
        with ezsdr.connect(rx={"a": 0, "b": 1}, tx={0: 0}, runs_dir=self.runs) as sdr:
            self.assertEqual([stream.capture(100).shape for stream in sdr.rx_streams], [(100,), (100,)])
            used = sdr.profile
            spec = {
                "version": 1, "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
                "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
                "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 100}, "feed": used["bindings"]["rec"]["feed"]}],
            }
            self.assertEqual(sdr.run(spec, duration=0.001).capture("rec").shape, (1, 100), "a child Run names its own outputs")
        self.assertEqual(set(sdr.manifest["artifacts"]), {"rec", "rec1"})
        self.assertEqual(sorted(name for name, binding in used["bindings"].items() if binding.get("feed")), ["rec", "rec1"])
        self.assertEqual(used["bindings"]["rec1"]["feed"]["port"]["port"], "rx1_sc16")
        # One stream of both channels gets no second recorder, and a profile the caller gives gets none it does not name.
        with ezsdr.connect(rx={0: [0, 1]}, tx={1: 1}, runs_dir=self.runs) as sdr:
            self.assertNotIn("rec1", sdr.profile["bindings"])
            own = sdr.profile
        with self.connect(own, rx={0: 0, 1: 1}) as sdr:
            self.assertNotIn("rec1", sdr.profile["bindings"])
            with self.assertRaisesRegex(ezsdr.Error, "no recorder is fed from radio's receive port rx1 .*add a recorder to the profile's `bindings`.*`placements.links`"):
                sdr.rx_streams[1].capture(100)

    def test_ea_17_stream_one_capture_uses_its_recorder(self) -> None:
        profile = self.default_profile()
        name = self.add_recorder(profile, 1)
        with self.connect(profile, rx={0: 0, 1: 1}) as sdr:
            self.assertEqual(sdr.rx_streams[1].capture(100).shape, (100,))
        self.assertEqual(set(sdr.manifest["artifacts"]), {name})

    # -- Vision §54

    def test_v54_a_sweep_of_child_runs(self) -> None:
        spec = {
            "version": 1,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
            "outputs": [{
                "id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000},
                "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64},
            }],
        }
        results = []
        with self.connect() as sdr:
            for gain in (0.0, 10.0, 20.0):
                child = copy.deepcopy(spec)
                child["resources"]["radio"]["requires"]["radio.rx.c0.gain_db"] = {"kind": "eq", "value": gain}
                result = sdr.run(child, duration=0.01)
                self.assertEqual(result.manifest["run"]["parent"], sdr.run_id)
                self.assertEqual(result.termination, {"kind": "stopped", "cause": {"kind": "client"}})
                self.assertEqual(result.capture("rec").shape, (1, 1000))
                results.append(result)
        children = sdr.manifest["run"]["children"]
        self.assertEqual([c["seq"] for c in children], [r.entry["seq"] for r in results])
        self.assertEqual([c["run"] for c in children], [r.manifest["run"]["id"] for r in results])

    def cf32_child(self, sdr: "ezsdr.Session") -> tuple:
        """A Spec whose output `rec` is fed from `rx0` (cf32), and the Session's profile placing that link as the Spec says (SB-25: a stale placement is refused)."""
        spec = {
            "version": 1,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
            "outputs": [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000},
                          "feed": {"port": {"component": "radio", "port": "rx0"}, "policy": "drop_oldest", "capacity": 64}}],
        }
        profile = copy.deepcopy(sdr.profile)
        profile["bindings"]["rec"].pop("feed", None)
        profile["placements"]["links"][0]["from"]["port"] = "rx0"
        return spec, profile

    def test_ea_16j_instants_order_and_count_in_seconds(self) -> None:
        with self.connect() as sdr:
            t = sdr.after(0.05)
            for point in (t, sdr.now, sdr.start_instant, sdr.sleep(0.001), sdr.wait_until(sdr.after(0.001)), sdr.rx.next_at(sdr.start_instant, 1000)):
                self.assertIsInstance(point, ezsdr.Instant)
            later = t + 0.0000000011  # 1.1 ticks of 1 ns
            self.assertEqual((later["ticks"] - t["ticks"], later["domain"]), (2, t["domain"]))
            self.assertEqual([(t - 0.0000000011)["ticks"] - t["ticks"], (np.float32(0.1) + t)["ticks"] - t["ticks"]], [-1, 100_000_000])
            self.assertEqual((later - t, t - later, t + 0.1 - t), (2e-9, -2e-9, 0.1))
            self.assertEqual(sorted([later, t]), [t, later])
            self.assertEqual([t < later, t <= t, t < t, later > t, t >= t, t > t], [True, True, False, True, True, False])
            plain = {**t, "ticks": t["ticks"] + 1}
            self.assertEqual((type(plain), t < plain, plain < later, later - plain, plain - later), (dict, True, True, 1e-9, -1e-9))
            self.assertEqual((json.loads(json.dumps(t)), t), (dict(t), dict(t)))
            self.assertEqual((type(t.copy()), str(dict(t) - t)), (ezsdr.Instant, "0.0"))
            for wrong in (lambda: {} - t, lambda: t + "1", lambda: t + True, lambda: t + t, lambda: t < 1, lambda: t - {}, lambda: 1 - t):
                self.assertRaises(TypeError, wrong)
            self.assertEqual(sdr.rx.capture(100, at=t + 0.01).shape, (100,))
        for kept in (pickle.loads(pickle.dumps(t)), copy.deepcopy(t)):
            self.assertEqual((kept + 0.1 - t, kept < later), (0.1, True), "after the Session's end")

    def test_ea_16j_a_pieces_start_goes_with_the_sessions_instants(self) -> None:
        with self.connect() as sdr:
            t = sdr.after(0.01)
            (first,) = sdr.rx.pieces(sdr.rx.request(100, at=t))
            self.assertNotEqual(first.start["domain"], t["domain"])
            self.assertEqual((first.start - t, t - first.start, first.start <= t, first.start >= t), (0.0, 0.0, True, True))
            self.assertEqual((first.start - (t - 0.01), (t - 0.01) - first.start), (0.01, -0.01))
            self.assertEqual((first.start + 0.0000015)["ticks"] - first.start["ticks"], 2, "1.5 samples at 1 MS/s, rounded up")
            sdr.rx.stop()
            sdr.rx.start()
            (second,) = sdr.rx.pieces(sdr.rx.request(100))
            self.assertNotEqual(second.start["domain"], first.start["domain"])
            self.assertTrue(t < second.start and first.start < second.start)
            self.assertEqual(second.start - first.start, second.start - t, "two receive starts, through their root")
            changed = first.start.copy()
            changed["domain"] = dict(t["domain"])
            for wrong in (lambda: changed - t, lambda: t < changed, lambda: changed + 0.1):
                with self.assertRaisesRegex(ezsdr.Error, "was changed since"):
                    wrong()
            with self.assertRaisesRegex(ezsdr.Error, "relation of the clocks"):
                first.start < {"domain": {"node": 9, "local": 9}, "ticks": 0}

    def test_ea_16j_instants_of_two_runs_do_not_go_together(self) -> None:
        with self.connect() as sdr:
            spec, profile = self.cf32_child(sdr)
            result = sdr.run(spec, profile=profile, duration=0.01)
            (artifact,) = result.manifest["artifacts"]["rec"]
            (piece,), (again,) = result.pieces(artifact), sdr.pieces(artifact)
            self.assertEqual((again.start - piece.start, (piece.start + 0.001)["ticks"] - piece.start["ticks"]), (0.0, 1000))
            clock = next(c for c in result.manifest["clocks"]["sample_clocks"] if c["domain"] == piece.start["domain"])
            self.assertEqual(piece.start - clock["origin"], piece.start["ticks"] / 1e6, "placed by the child's Manifest")
            for mix in (lambda: sdr.now < again.start, lambda: again.start - sdr.now, lambda: max(sdr.now, piece.start)):
                with self.assertRaisesRegex(ezsdr.Error, "two Runs"):
                    mix()

    def test_ea_17_a_child_runs_artifact_is_read_by_the_session_and_by_its_result(self) -> None:
        # The Session's default recorder is fed from `rx0_sc16`, the child's from `rx0`: the Session knows the view of the artifacts of a child Run it
        # started from that child's Manifest, as `result.pieces` does; an artifact no Run of the Session owns is refused before anything is sent.
        with self.connect() as sdr:
            spec, profile = self.cf32_child(sdr)
            result = sdr.run(spec, profile=profile, duration=0.01)
            (artifact,) = result.manifest["artifacts"]["rec"]
            self.assertEqual(artifact["size_bytes"], 1000 * 8)
            (piece,) = sdr.pieces(artifact)
            np.testing.assert_array_equal(piece.samples, ezsdr.samples(result.read(artifact), artifact))
            (again,) = result.pieces(artifact)
            np.testing.assert_array_equal(again.samples, piece.samples)
            self.assertEqual((piece.samples.shape, result.capture("rec").shape), ((1, 1000), (1, 1000)))
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "the Session's own capture is its own view")
            sent: list = []
            call = sdr._connection.call
            sdr._connection.call = lambda request, *args, **kw: (sent.append(request["op"]), call(request, *args, **kw))[1]
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.pieces({**artifact, "uri": artifact["uri"] + ".other"})
            self.assertIn("no event and no child Run of this Session reported it", str(raised.exception))
            self.assertEqual(sent, [], "refused before anything is sent")

    def test_ea_17_a_capture_a_schedule_asked_for_is_read_by_the_session_and_by_its_result(self) -> None:
        # The request is a scheduled command of the output: no call of the client made it, and the artifact's contract says how to read it.
        with self.connect() as sdr:
            for view, width in (("rx0", 8), ("rx0_sc16", 4)):
                with self.subTest(view=view):
                    spec, profile = self.cf32_child(sdr)
                    spec["outputs"][0].pop("params")
                    spec["outputs"][0]["feed"]["port"]["port"] = view
                    profile["placements"]["links"][0]["from"]["port"] = view
                    spec["schedule"] = [{"at": {"clock": "radio", "offset_ticks": 0}, "action": {
                        "kind": "command", "target": ezsdr.Target.output("rec"), "ns": "sink", "verb": "capture", "params": {"sink.capture_samples": 500}}}]
                    result = sdr.run(spec, profile=profile, duration=0.05)
                    (artifact,) = result.manifest["artifacts"]["rec"]
                    self.assertEqual(artifact["size_bytes"], 500 * width, result.termination)
                    (piece,) = sdr.pieces(artifact)
                    (again,) = result.pieces(artifact)
                    np.testing.assert_array_equal(piece.samples, again.samples)
                    self.assertEqual(piece.samples.shape, (1, 500))

    def ran_refused(self, refused: bool, spec: dict, **kw) -> "ezsdr.RunResult":
        """The result of ``ezsdr.run``, which raises ``Rejected`` when the radio refused scheduled work (EA-16c)."""
        if not refused:
            return ezsdr.run(spec, **kw)
        with self.assertRaises(ezsdr.Rejected) as raised:
            ezsdr.run(spec, **kw)
        return raised.exception.result

    def two_channel_spec(self, reference: dict) -> dict:
        """A Spec whose transmit stream 0 holds c0 and c1, with one scheduled burst of ``reference``."""
        return {
            "version": 1,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {
                "radio.tx.c0.stream": {"kind": "eq", "value": 0}, "radio.tx.c1.stream": {"kind": "eq", "value": 0}}}},
            "schedule": [{"at": {"clock": "radio", "offset_ticks": 0}, "action": {
                "kind": "tx_burst", "target": ezsdr.Target.resource("radio", "tx/s0"), "waveform": reference, "repeat": False,
                "late_policy": "send_asap_and_flag", "metadata": {}}}],
        }

    def test_ea_16_a_one_channel_waveform_on_a_two_channel_stream_is_refused_by_the_radio(self) -> None:
        x = np.zeros(2000, dtype=np.complex64)  # a whole number of two-channel samples: only its stated count tells
        profile = self.default_profile()
        profile["bindings"].pop("rec")
        profile["placements"]["links"] = []
        reference, data = ezsdr.waveform(x)
        silent = {key: value for key, value in reference.items() if key != "channels"}
        for given, refused in ((reference, True), (silent, False)):
            with self.subTest(refused=refused):
                result = self.ran_refused(refused, self.two_channel_spec(given), profile=profile, inputs=[(given, data)], duration=0.05, runs_dir=self.runs)
                reasons = [e["payload"]["reason"] for e in result.manifest["events"]["delivered"] if e["kind"] == "radio.COMMAND_REJECTED"]
                self.assertEqual(reasons, ["RM-13: the input's channel count is 1 and transmit stream s0's is 2"] if refused else [], result.termination)
                result.close()

    def test_ea_16_a_recorded_sc16_capture_listed_as_an_input_is_refused_by_the_radio(self) -> None:
        # The default recorder writes sc16; its file is silence here, which read as cf32 would be sent without any error.
        with self.connect(rx={0: 0}) as sdr:
            sdr.rx.capture(2000, keep=True)
            (artifact,) = [e["payload"]["artifact"] for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]
            data = sdr.read(artifact)
        self.assertEqual(artifact["contract"], "ezsdr.stream.sc16")
        reference = {key: artifact[key] for key in ("id", "kind", "uri", "hash", "size_bytes", "contract")}
        profile = self.default_profile()
        profile["bindings"].pop("rec")
        profile["placements"]["links"] = []
        spec = self.two_channel_spec(reference)
        spec["resources"]["radio"]["requires"].pop("radio.tx.c1.stream")
        result = self.ran_refused(True, spec, profile=profile, inputs=[(reference, data)], duration=0.05, runs_dir=self.runs)
        with result:
            reasons = [e["payload"]["reason"] for e in result.manifest["events"]["delivered"] if e["kind"] == "radio.COMMAND_REJECTED"]
        self.assertEqual(reasons, ["RM-13: the input's contract is ezsdr.stream.sc16 and a transmit stream takes ezsdr.stream.cf32: convert it with waveform(samples(data, artifact))"], result.termination)

    def test_ea_16_bytes_sent_with_an_action_state_no_channel_count(self) -> None:
        # A declared one-channel input and a two-channel repeat of silence have the same bytes: the Session's Action must not carry the declared count or contract.
        reference, data = ezsdr.waveform(np.zeros(2000, dtype=np.complex64))
        reference["contract"] = "ezsdr.stream.sc16"
        with self.connect(tx={0: [0, 1]}, session_spec={"version": 1, "inputs": [reference]}, inputs=[(reference, data)]) as sdr:
            sdr.tx.repeat(np.zeros((2, 1000), dtype=np.complex64))

    def test_ea_09_a_spec_run_on_the_default_profile_feeding_the_cf32_view_is_refused_by_the_link_placement(self) -> None:
        # SB-25: the default profile places `radio.rx0_sc16 -> rec.in`; a Spec that feeds `rx0` has no placement there (EA-9).
        with self.connect() as sdr:
            spec, _ = self.cf32_child(sdr)
            with self.assertRaises(ezsdr.RunEnded) as failed:
                sdr.run(spec, duration=0.01)
            result = failed.exception.result
            self.assertEqual(
                result.termination, {"kind": "failed", "stage": "plan", "reason": "SB-25: data link radio.rx0 -> rec.in has no link placement"},
                "the child ends `failed` at the plan stage, as any Spec the placements do not cover",
            )
            self.assertEqual(result.manifest["artifacts"], {})
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "the Session continues")

    def test_ea_05_a_failed_child_preserves_the_session(self) -> None:
        # An output id needs no derived address (SB-22), so this long one is valid; its
        # capture file's name is not, and the child fails while running (HD-10).
        with self.connect() as sdr:
            name = "a" * 252
            profile = copy.deepcopy(sdr.profile)
            profile["bindings"][name] = profile["bindings"].pop("rec")
            profile["bindings"][name].pop("feed", None)
            for link in profile["placements"]["links"]:
                if link["to"]["component"] == "rec":
                    link["to"]["component"] = name
            spec = {
                "version": 1,
                "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
                "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
                "outputs": [{"id": name, "kind": "sink.capture", "params": {"sink.capture_samples": 1},
                              "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}}],
            }
            with self.assertRaises(ezsdr.RunEnded) as failed:
                sdr.run(spec, profile=profile, duration=0.001)
            result = failed.exception.result
            self.assertEqual((result.termination["kind"], result.termination["stage"]), ("failed", "run"))
            self.assertTrue(result.termination["reason"], result.termination)
            self.assertEqual(result.manifest["artifacts"], {})
            self.assertEqual(sdr.rx.capture(1).shape, (1,), "parent Session is still usable")

    def test_v54_sleep_is_run_time(self) -> None:
        with self.connect() as sdr:
            before = sdr.now
            sdr.sleep(10.0)
            after = sdr.now
        self.assertEqual(after["ticks"] - before["ticks"], 10_000_000_000, "10 s on the Simulation Engine's nanosecond root")

    def test_v58_02_virtual_time_runs_faster_than_the_wall_clock(self) -> None:
        # §58 #2 on a scene with nothing to compute: with the receive stream stopped, a
        # free-running Authority crosses 10 s at once and a wall-paced one takes 10 s.
        with self.connect() as sdr:
            sdr.rx.stop()
            before = sdr.now
            began = time.monotonic()
            sdr.sleep(10.0)
            elapsed = time.monotonic() - began
            after = sdr.now
        self.assertEqual(after["ticks"] - before["ticks"], 10_000_000_000)
        self.assertLess(elapsed, 10.0, "virtual time runs faster than the wall clock (§58 #2)")

    # -- Vision §58 #3, #1 and #10

    def test_v58_03_the_same_calls_give_the_same_samples(self) -> None:
        def session() -> np.ndarray:
            with self.connect(tx={0: [0]}) as sdr:
                sdr.tx.repeat(ramp())
                sdr.sleep(0.003)
                return sdr.rx.capture(2000)

        np.testing.assert_array_equal(session(), session())

    def test_v58_01_the_same_script_under_another_profile(self) -> None:
        def script(sdr: ezsdr.Session) -> np.ndarray:
            sdr.tx.repeat(x)
            self.wait_for_tx_signal(sdr)
            return sdr.rx.capture(2000)

        x = ramp()  # off the sc16 grid: the ideal profile's capture is exactly D(Q(x)), computed here, so a bypassed receive conversion fails (a transmit-only bypass is the Rust gain-4 tests')
        with self.connect(tx={0: [0]}) as sdr:
            rotated = script(sdr)
        ideal = self.default_profile()
        ideal["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
        # `ideal` uses channel counts rather than an X3xx physical layout (design 33 D5).
        ideal["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 1, "tx": 2}
        with self.connect(ideal, tx={0: [0]}) as sdr:
            self.assertEqual((len(sdr.rx_channels), len(sdr.tx_channels), len(sdr.tx_streams)), (1, 2, 2))
            exact = script(sdr)
        rotation(rotated, x)
        offset, _ = rotation(exact, x)
        np.testing.assert_array_equal(exact, np.resize(np.roll(on_grid(x), -offset), exact.shape), "the ideal profile draws no LO phase and adds only the sc16 quantization")

    # -- EA-16, EA-17

    def test_ea_17_two_channels_round_trip(self) -> None:
        profile = self.default_profile()
        profile["environment"]["sim.channel"]["couplings"].append(
            {"tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 1, "gain_db": 0.0}
        )
        x = np.stack([ramp(channel=0), ramp(channel=1) * 0.5])
        with self.connect(profile, rx={0: [0, 1]}, tx={0: [0, 1]}) as sdr:
            sdr.tx.repeat(x)
            self.assertEqual(sdr.tx_streams[0].channels, [0, 1])
            self.wait_for_tx_signal(sdr)
            y = sdr.rx.capture(2000)
        self.assertEqual(y.shape, (2, 2000))
        for channel in range(2):
            rotation(y[channel], x[channel])

    def test_ea_16_events_and_wait_for(self) -> None:
        with self.connect() as sdr:
            entry = sdr.submit({
                "kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "output", "output": "rec"},
                "at": None, "params": {"sink.capture_samples": 500},
            })
            self.assertEqual(entry["outcome"]["kind"], "admitted")
            event = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], timeout=1.0)
            self.assertEqual(event["payload"]["artifact"]["size_bytes"], 2000, "500 samples of the default recorder's sc16 view, 4 bytes each")
            self.assertIn(event, sdr.events())
            self.assertIsNone(sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], timeout=0.01), "each event is returned once")

    def test_ea_10_connect_takes_no_lease(self) -> None:
        with self.assertRaisesRegex(TypeError, "unexpected keyword argument 'lease'"):
            self.connect(lease={"mode": {"kind": "attached"}})

    def test_ea_16_errors(self) -> None:
        with self.assertRaises(ezsdr.ServerError) as refused:
            ezsdr.connect({"version": 1}, runs_dir=self.runs)
        self.assertEqual(refused.exception.kind, "refused")
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(10_000_000, timeout=0.001)
            sdr.stop()
            with self.assertRaises(ezsdr.RunEnded) as ended:
                sdr.set("radio", "radio.rx.c0.gain_db", 1)
            self.assertEqual(ended.exception.termination, {"kind": "stopped", "cause": {"kind": "client"}})
            # An error reply is read whole and abandons nothing (EA-16).
            self.assertIsInstance(sdr.events(), list)
        self.assertEqual(sdr.manifest["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client"}})

    def written_artifact(self, sdr: ezsdr.Session) -> dict:
        return [e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN][-1]["payload"]["artifact"]

    def test_ea_17_a_one_channel_capture_is_not_copied(self) -> None:
        # The buffer is allocated at the artifact's size before `read` is sent, the body is read into it, and the array
        # of a recorder fed from the cf32 view is a view of it (EA-13, EA-17); `Session.read` still returns `bytes` (EA-16).
        order: list = []
        allocated: list = []

        def allocate(size: int) -> bytearray:
            order.append("allocate")
            allocated.append(bytearray(size))
            return allocated[-1]

        with self.connect(self.cf32_profile()) as sdr:
            call = sdr._connection.call
            sdr._connection.call = lambda request, *args, **kw: (order.append(request["op"]), call(request, *args, **kw))[1]
            with unittest.mock.patch.object(ezsdr.session, "_allocate", allocate):
                array = sdr.rx.capture(100)
            self.assertEqual(order[-3:], ["wait_for", "allocate", "read"], "the buffer exists before the read is sent")
            artifact = self.written_artifact(sdr)
            self.assertEqual((len(allocated), len(allocated[0])), (1, artifact["size_bytes"]))
            self.assertTrue(np.shares_memory(array, np.frombuffer(allocated[0], dtype=np.uint8)), "one channel is a view of the buffer")
            self.assertEqual("sha256:" + hashlib.sha256(allocated[0]).hexdigest(), artifact["hash"])
            sdr.rx.capture(100, keep=True)
            kept = self.written_artifact(sdr)
            read = sdr.read(kept)
            self.assertIs(type(read), bytes)
            self.assertEqual("sha256:" + hashlib.sha256(read).hexdigest(), kept["hash"])

    def test_ea_17_an_sc16_capture_is_decoded_into_an_array_of_its_own(self) -> None:
        # The default recorder is fed from `rx0_sc16` (EA-9): 4 bytes a sample are read into a buffer allocated before the read, and the array is `D` of its codes.
        allocated: list = []

        def allocate(size: int) -> bytearray:
            allocated.append(bytearray(size))
            return allocated[-1]

        with self.connect() as sdr:
            with unittest.mock.patch.object(ezsdr.session, "_allocate", allocate):
                array = sdr.rx.capture(100)
            artifact = self.written_artifact(sdr)
            self.assertEqual((len(allocated), len(allocated[0]), artifact["size_bytes"]), (1, 400, 400))
            self.assertEqual((array.shape, array.dtype), ((100,), np.complex64))
            np.testing.assert_array_equal(array, d_of(allocated[0]))
            self.assertFalse(np.shares_memory(array, np.frombuffer(allocated[0], dtype=np.uint8)), "the decoded array is not the buffer")
            self.assertTrue(array.flags.writeable)

    def test_ea_17_both_views_of_one_stream_give_the_same_capture(self) -> None:
        # The cf32 view is D of the sc16 view's codes, sample for sample (RM-2): two recorders on one stream, one per view, captured at one instant.
        profile = self.default_profile()
        sc16 = copy.deepcopy(profile["bindings"]["rec"])
        sc16["selector"]["dir"] = str(Path(self.runs) / "captures-sc16")
        sc16["feed"]["port"]["port"] = "rx0_sc16"
        profile["bindings"]["rec"]["feed"]["port"]["port"] = "rx0"
        profile["bindings"]["rec_sc16"] = sc16
        link = copy.deepcopy(profile["placements"]["links"][0])
        profile["placements"]["links"][0]["from"]["port"] = "rx0"
        link["to"]["component"] = "rec_sc16"
        profile["placements"]["links"].append(link)
        with self.connect(profile, tx={0: [0]}) as sdr:
            sdr.tx.repeat(ramp())
            self.wait_for_tx_signal(sdr)
            at = sdr.after(0.01)
            for output in ("rec", "rec_sc16"):
                request = {"kind": "vocabulary", "ns": "sink", "verb": "capture", "target": ezsdr.Target.output(output), "at": at, "params": {"sink.capture_samples": 2000}}
                self.assertEqual(sdr.submit(request)["outcome"]["kind"], "admitted")
            written = [sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], timeout=1.0)["payload"]["artifact"] for _ in range(2)]
            a16, a32 = sorted(written, key=lambda artifact: artifact["size_bytes"])
            self.assertEqual((a32["size_bytes"], a16["size_bytes"]), (2000 * 8, 2000 * 4))
            self.assertEqual(a32["continuity"][0]["first"], a16["continuity"][0]["first"])
            raw16 = sdr.read(a16)
            y32 = ezsdr.samples(sdr.read(a32), a32)
            self.assertEqual((len(raw16), y32.shape), (2000 * 4, (1, 2000)))
            np.testing.assert_array_equal(y32[0], d_of(raw16))
            np.testing.assert_array_equal(ezsdr.samples(raw16, a16, sc16=True), y32)
            np.testing.assert_array_equal(ezsdr.samples(raw16, a16), y32)
            self.assertGreater(np.abs(y32).max(), 0.1, "the capture is not silent")
            # Each artifact states its contract, and the Session reads what a raw request wrote by it.
            self.assertEqual((a32["contract"], a16["contract"]), ("ezsdr.stream.cf32", "ezsdr.stream.sc16"))
            np.testing.assert_array_equal(sdr.pieces(a16)[0].samples, y32[0])  # the stream was asked bare: (n,)
            np.testing.assert_array_equal(sdr.pieces(a32)[0].samples, y32[0])

    def test_ea_16_a_failed_allocation_sends_no_read(self) -> None:
        with self.connect() as sdr:
            sent: list = []
            call = sdr._connection.call
            sdr._connection.call = lambda request, *args, **kw: (sent.append(request["op"]), call(request, *args, **kw))[1]
            with unittest.mock.patch.object(ezsdr.session, "_allocate", Mock(side_effect=MemoryError)):
                with self.assertRaises(MemoryError):
                    sdr.rx.capture(100)
            self.assertNotIn("read", sent)
            self.assertFalse(sdr._connection.abandoned, "the Session stays")
            artifact = self.written_artifact(sdr)
            self.assertEqual(len(sdr.read(artifact)), artifact["size_bytes"])

    def test_ea_13_a_body_of_another_size_raises_and_keeps_the_session(self) -> None:
        with self.connect() as sdr:
            sdr.rx.capture(100, keep=True)  # a capture in memory is read once, and the body of another size takes it
            artifact = self.written_artifact(sdr)
            for wrong in (artifact["size_bytes"] + 8, artifact["size_bytes"] - 8, 0):
                with self.subTest(size_bytes=wrong):
                    with self.assertRaises(ezsdr.Error) as raised:
                        sdr._read_into({**artifact, "size_bytes": wrong})
                    self.assertNotIsInstance(raised.exception, ezsdr.ServerError)
                    self.assertFalse(sdr._connection.abandoned)
                    self.assertEqual(sdr.rx.capture(100).shape, (100,), "the body was read through, the next reply is whole")
            self.assertEqual(len(sdr._read_into(artifact)), artifact["size_bytes"])

    def test_ea_13_a_large_body_of_another_size_is_drained_in_bounded_reads(self) -> None:
        # The mismatched body is read through in chunks of at most 64 KiB and discarded: no allocation in proportion to what
        # the header advertises, so the Session continues and the error names the advertised count.
        with self.connect() as sdr:
            sdr.rx.capture(100, keep=True)  # the file is made longer
            artifact = self.written_artifact(sdr)
            os.truncate(artifact["uri"].removeprefix("file://"), 4 << 20)
            process = sdr._connection._process
            sizes: list = []
            process.stdout = _Recording(process.stdout, sizes)
            with self.assertRaises(ezsdr.Error) as raised:
                sdr._read_into(artifact)
            self.assertIn(str(4 << 20), str(raised.exception))
            self.assertLessEqual(max(sizes), 64 << 10, "no read asks for the whole body")
            self.assertFalse(sdr._connection.abandoned)
            self.assertEqual(sdr.rx.capture(100).shape, (100,))

    def test_ea_17_each_capture_gets_its_own_samples(self) -> None:
        # The recorder's answer names the Action it answers, and a capture waits for its own
        # (Review H, P0-2; spec 27 §3).
        with self.connect() as sdr:
            self.assertEqual(sdr.rx.capture(100).shape, (100,))
            self.assertEqual(sdr.rx.capture(200).shape, (200,))
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(1_000_000, timeout=0.001)
            self.assertEqual(sdr.rx.capture(100, timeout=3.0).shape, (100,), "the timed-out request was cancelled: the next one is its own")
            raw = sdr.submit({
                "kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "output", "output": "rec"},
                "at": None, "params": {"sink.capture_samples": 777},
            })
            self.assertEqual(raw["outcome"]["kind"], "admitted")
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "not the raw request's 777")
            # A SetParameter of sink.capture_samples on the output asks for nothing. A capture
            # naming a resource goes to that resource (#54), whose radio refuses the command.
            set_count = {"kind": "set_parameter", "target": {"kind": "output", "output": "rec"}, "key": "sink.capture_samples", "value": 555}
            self.assertEqual(sdr.submit(set_count)["outcome"]["kind"], "rejected")
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "not set_parameter's request")
            elsewhere = sdr.submit({"kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "resource", "resource": "radio", "path": "rx/s0"}, "at": None, "params": {"sink.capture_samples": 333}})
            answer = sdr.wait_for(["radio.COMMAND_REJECTED"], 1.0)["payload"]
            self.assertEqual((answer["action"], answer["kind"]), (elsewhere["outcome"]["dispatched"][0], "command"))
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "not the radio's")
            rejected = sdr.submit({"kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "output", "output": "rec"}, "at": None, "params": {}})
            (refused,) = [e["payload"] for e in sdr.events() if e["kind"] == ezsdr.session.REQUEST_REJECTED and e["payload"]["action"] in rejected["outcome"]["dispatched"]]
            self.assertEqual((refused["action"], refused["reason"]), (rejected["outcome"]["dispatched"][0], "HD-14: a capture takes 1 sample or more (sink.capture_samples, a positive Int)"))
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "after a rejected capture")

    def test_ea_17_a_capture_keeps_its_first_deadline(self) -> None:
        # Another request's announcement inside the timeout does not restart it (Review H,
        # P2-5; Review I, P1-D): the raw 10 000-sample request is written at ~10 ms, this
        # capture's at ~16 ms, and 12 ms is the whole budget.
        with self.connect() as sdr:
            raw = sdr.submit({"kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "output", "output": "rec"}, "at": None, "params": {"sink.capture_samples": 10_000}})
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                sdr.rx.capture(5000, timeout=0.012)
            written = [e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]
            # The foreign announcement came inside the timeout and did not restart it: the capture was cut at 12 ms, a partial that begins where the raw capture ended
            # (the cancel records what it had, HD-11); had the deadline restarted, the capture (16 ms) would have been returned whole.
            own = raised.exception.artifact
            self.assertEqual([e["payload"]["action"] for e in written][:1], raw["outcome"]["dispatched"])
            self.assertTrue(own["partial"] and own["size_bytes"] < 5000 * 4, own)
            self.assertEqual(own["continuity"][0]["first"], written[0]["payload"]["artifact"]["continuity"][0]["end"])
            self.assertEqual([e["payload"]["artifact"] for e in written], [written[0]["payload"]["artifact"], own])

    def test_ea_17_a_capture_across_a_gap_is_refused(self) -> None:
        # §23: a gap is a flag and a time jump, which one array would hide (Review I, P1-C).
        profile = self.default_profile()
        profile["environment"]["sim.faults"] = [{"at_ns": 2_000_000, "fault": "rx_overflow", "target": "radio"}]
        with self.connect(profile) as sdr:
            with self.assertRaises(ezsdr.Error) as refused:
                sdr.rx.capture(5000)
            self.assertIn("gap", str(refused.exception))

    def test_ea_17_requests_made_ahead_capture_contiguous_samples(self) -> None:
        # Two back-to-back `capture` calls lose the samples between them; requests made
        # before the first is answered are served one after another (HD-10), as v3's
        # receiveRequestOnly/receiveResponseOnly split did.
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(ramp())
            self.wait_for_tx_signal(sdr)
            first, second = sdr.rx.request(1000), sdr.rx.request(1500)
            self.assertNotEqual(first.entry["outcome"]["dispatched"], second.entry["outcome"]["dispatched"])
            b = sdr.rx.result(second)
            a = sdr.rx.result(first)
            self.assertEqual((a.shape, b.shape), ((1000,), (1500,)))
            # One continuous stretch of the repeated waveform across the boundary.
            rotation(np.concatenate([a, b]), ramp())
        spans = [(c["first"]["ticks"], c["end"]["ticks"]) for c in (art["continuity"][0] for art in sdr.manifest["artifacts"]["rec"])]
        self.assertEqual(spans[0][1], spans[1][0], "the second capture starts where the first ends")

    def test_ea_17_a_capture_the_recorder_refuses_raises(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.capture(0)
            self.assertEqual(raised.exception.event["kind"], "sink.REQUEST_REJECTED")
            self.assertEqual(raised.exception.entry["outcome"]["kind"], "admitted", "the Kernel admitted it; the recorder refused it")

    def bounded_profile(self, bound: object, **sections: object) -> dict:
        """The default profile with ``environment["ezsdr.events"]`` at ``bound`` and any other environment sections (RS-34a)."""
        profile = self.default_profile()
        profile["environment"]["ezsdr.events"] = {"delivered_per_source_kind": bound}
        profile["environment"].update(sections)
        return profile

    def spaced_overflows(self) -> dict:
        """Four ``rx_overflow`` faults 1, 300, 600 and 900 ms into the Run, far enough apart that each is reported on its own block (x3xx's restart bound is 140 ms plus one packet's wait, 145 ms at 1 MS/s)."""
        return {"sim.faults": [{"at_ns": ms * 1_000_000, "fault": "rx_overflow", "target": "radio"} for ms in (1, 300, 600, 900)]}

    def counted(self, manifest: dict, kind: str) -> list:
        """``(count, dropped, omitted)`` of every counter row of ``kind`` that counted something."""
        return [(row["count"], row["dropped"], row["omitted"]) for row in manifest["events"]["counters"] if row["kind"] == kind and row["count"]]

    def test_ea_17_captures_past_the_events_bound_all_return(self) -> None:
        # S4, EA-13: at N = 1 each capture's announcement is the answer to its request, so none is omitted and every capture returns.
        with self.connect(self.bounded_profile(1)) as sdr:
            for _ in range(3):
                self.assertEqual(sdr.rx.capture(500).shape, (500,))
        self.assertEqual(self.counted(sdr.manifest, ezsdr.session.CAPTURE_WRITTEN), [(3, 0, 0)])

    def test_ea_17_a_refused_capture_past_the_bound_raises_rejected_each_time(self) -> None:
        # S5, EA-11: at N = 1 each refusal of `capture(0)` is the answer to its own request and reaches its caller as `Rejected`.
        with self.connect(self.bounded_profile(1)) as sdr:
            for _ in range(3):
                with self.assertRaises(ezsdr.Rejected) as raised:
                    sdr.rx.capture(0)
                event = raised.exception.event
                self.assertEqual(event["kind"], ezsdr.session.REQUEST_REJECTED)
                self.assertIn(event["payload"]["action"], raised.exception.entry["outcome"]["dispatched"])

    def test_ea_16_a_provider_refusal_past_the_bound_raises_rejected(self) -> None:
        # S5, EA-11: at N = 1 each refused value on the streaming stream raises `Rejected` with the Provider's `radio.COMMAND_REJECTED` naming that call's own Action. The id is
        # what makes it a Provider refusal: a Kernel rejection raises `Rejected` too.
        with self.connect(self.bounded_profile(1)) as sdr:
            for hz in (1.1e9, 1.2e9, 1.3e9):
                with self.assertRaises(ezsdr.Rejected) as raised:
                    sdr.set("radio", "radio.rx.c0.frequency_hz", hz)
                event = raised.exception.event
                self.assertEqual(event["kind"], "radio.COMMAND_REJECTED")
                self.assertIn(event["payload"]["action"], raised.exception.entry["outcome"]["dispatched"])

    def test_ea_16_wait_for_sees_the_notice_not_the_omitted_event(self) -> None:
        # S9: at N = 2 the third and fourth overflows are omitted. A wait for the kind returns the two delivered ones and then nothing; a wait that also names the notice returns
        # the first omission's notice in the third overflow's place. Every wait has a horizon that reaches past the last fault.
        profile = self.bounded_profile(2, **self.spaced_overflows())
        overflow = "radio.RX_OVERFLOW"
        with self.connect(profile) as sdr:
            self.assertEqual([sdr.wait_for([overflow], 1.5) is not None for _ in range(3)], [True, True, False])
        self.assertEqual(self.counted(sdr.manifest, overflow), [(4, 0, 2)])
        with self.connect(profile) as sdr:
            events = [sdr.wait_for([overflow, "ezsdr.EVENTS_OMITTED"], 1.5) for _ in range(3)]
        self.assertEqual([event["kind"] for event in events], [overflow, overflow, "ezsdr.EVENTS_OMITTED"])
        # RS-32d: an event recorded on the hot path reaches the client, and the Manifest, as its kind's named object.
        self.assertEqual((events[0]["payload"]["cause"], sorted(events[0]["payload"])), ("overrun", ["cause", "lost"]))
        recorded = [e["payload"] for e in sdr.manifest["events"]["delivered"] if e["kind"] == overflow]
        self.assertEqual(recorded[0], events[0]["payload"])
        self.assertEqual(events[2]["payload"], {"source": events[0]["source"], "kind": overflow})

    def test_ea_16_a_bad_events_bound_ends_the_connect_in_the_plan_stage(self) -> None:
        # S12: a bound outside 1..=100000 or of another type fails the Run at plan, before any Module prepares: the server answers `ended` (a failed Run with its Manifest), which the
        # client raises as `RunEnded`, not the `refused` reply of an error before any Run exists.
        for bound in (0, -1, 100_001, 1.5, "1000"):
            with self.subTest(bound=bound):
                with self.assertRaises(ezsdr.RunEnded) as ended:
                    self.connect(self.bounded_profile(bound))
                reason = ended.exception.termination
                self.assertEqual((reason["kind"], reason["stage"]), ("failed", "plan"), reason)

    def test_ea_16_a_misspelt_environment_section_ends_the_connect(self) -> None:
        # SB-31: kept as information, `sim.chanel` gave captures of zeros and `radio.rf_envelop` an unchecked transmitter.
        for name, vocabulary, there_are in (("sim.chanel", "sim", "sim.channel, sim.faults, sim.radios, sim.seed"), ("radio.rf_envelop", "radio", "radio.rf_envelope")):
            with self.subTest(name=name):
                profile = self.default_profile()
                profile["environment"][name] = {}
                with self.assertRaises(ezsdr.RunEnded) as ended:
                    self.connect(profile)
                reason = ended.exception.termination
                self.assertEqual((reason["kind"], reason["stage"]), ("failed", "validate"), reason)
                self.assertIn(f"SB-31: the `{vocabulary}` Vocabulary has no environment section `{name}`; it has {there_are}", reason["reason"])

    def test_ea_16_the_manifest_names_the_bound_in_effect(self) -> None:
        # S12: the Manifest records the N the Run used, the default when the profile names none.
        with self.connect(self.bounded_profile(7)) as sdr:
            pass
        self.assertEqual(sdr.manifest["events"]["delivered_per_source_kind"], 7)
        with self.connect() as sdr:
            pass
        self.assertEqual(sdr.manifest["events"]["delivered_per_source_kind"], 1000)

    def test_ea_17_capture_at_an_instant(self) -> None:
        with self.connect() as sdr:
            at = dict(sdr.now)
            at["ticks"] += 5_000_000
            sdr.rx.capture(1000, at=at)
            t0 = sdr.start_instant["ticks"]
        (artifact,) = sdr.manifest["artifacts"]["rec"]
        self.assertEqual(artifact["continuity"][0]["first"]["ticks"], (at["ticks"] - t0) // 1000, "the first sample at `at`, 1 Msps from T0")

    def test_ea_16_repeat_at_an_instant(self) -> None:
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            at = sdr.after(0.2)
            entry = sdr.tx.repeat(x, at=at, wait=False)
            y = sdr.rx.capture(3000, at=dict(at, ticks=at["ticks"] - 1_000_000))
        self.assertEqual(entry["action"]["at"], at)
        # Silence until `at`, then the waveform from its first sample (1 Msps on a 1 GHz root),
        # after the `x3xx` 45-sample transmit path delay (MR-44); on time, so no TIME_ERROR.
        start = 1000 + 45
        np.testing.assert_allclose(y[:start], 0, atol=1e-6)
        offset, _ = rotation(y[start:], x)
        self.assertEqual(offset, 0)
        counts = {c["kind"]: c["count"] for c in sdr.manifest["events"]["counters"] if c["source"] == {"kind": "node", "node": {"node": 0, "path": "radio"}}}
        self.assertEqual(counts["radio.TIME_ERROR"], 0)

    def test_ea_16_a_repeat_that_cannot_start_at_its_instant_raises_and_sends_nothing(self) -> None:
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            gain = sdr.tx_channels[0].gain
            at = sdr.after(0.001)  # inside the 2 ms the radio needs from receipt
            with self.assertRaises(ezsdr.Rejected) as refused:
                sdr.tx.repeat(x, at=at, gain={0: 3.0})
            self.assertEqual(sdr.tx_channels[0].gain, gain, "the value sent before is set back")
            with self.assertRaises(ezsdr.Rejected):
                with sdr.aligned(at):
                    sdr.tx.repeat(x)
            untimed = sdr.tx.repeat(x)
            sdr.sleep(0.02)
        self.assertEqual(
            refused.exception.event["payload"]["reason"],
            "RM-14: the transmission cannot start at its instant: the radio is 1.000 ms too late for it; give a later at, or none to start as soon as possible",
        )
        self.assertNotIn("radio.tx.start", untimed["action"]["params"], "an untimed repeat carries no mark")
        delivered = sdr.manifest["events"]["delivered"]
        self.assertEqual([e for e in delivered if e["kind"] == "radio.TIME_ERROR"], [])
        (stats,) = [s["content"] for s in sdr.manifest["sections"] if s["name"] == "ezsdr.radio.mock.stats"]
        self.assertEqual(stats["tx_bursts"], 1, "only the untimed one was sent")

    def test_ea_17_a_capture_behind_another_that_starts_after_its_at_raises(self) -> None:
        with self.connect() as sdr:
            r1 = sdr.rx.request(2000)
            r2 = sdr.rx.request(1000, at=sdr.after(0.0005))
            self.assertEqual(sdr.rx.result(r1).shape, (2000,))
            with self.assertRaises(ezsdr.CaptureGap) as late:
                sdr.rx.result(r2)
            (piece,) = sdr.pieces(late.exception.artifact)
            self.assertEqual(piece.samples.shape, (1000,))
            # A capture at a piece's start (an instant on the SampleClock) that can still be met is not late.
            at = dict(piece.start, ticks=piece.start["ticks"] + 100_000)
            self.assertEqual(sdr.rx.capture(1000, at=at).shape, (1000,))
        self.assertRegex(
            str(late.exception),
            r"^EA-17: \S+ starts [0-9.]+ ms after the asked instant: ask further ahead, or after the earlier requests; sdr\.pieces\(e\.artifact\) returns what it holds$",
        )

    def test_ea_17_a_capture_before_the_first_segment_of_a_session_raises(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.rx.capture(1000, at={"domain": sdr.now["domain"], "ticks": sdr.start_instant["ticks"] - 1_000_000})
            self.assertRegex(str(raised.exception), "^EA-17j: the instant asked for passed [0-9.]+ ms ago")
            sdr.rx.stop()
            at = sdr.after(0.02)
            sdr.rx.start(at=at, wait=False)
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.capture(1000, at={**at, "ticks": at["ticks"] - 1_000_000})
            self.assertIn("starts 1.000 ms after the asked instant", str(raised.exception))

    def test_ea_17_a_capture_of_a_segment_that_began_on_time_is_not_late_after_a_stop_or_a_later_start(self) -> None:
        for rate in (3e6, 30.72e6):
            with self.subTest(rate=rate):
                profile = self.default_profile()
                profile["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
                profile["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 1, "tx": 2}
                with self.connect(profile, rx={0: ezsdr.Stream(0, sample_rate=rate)}) as sdr:
                    # Stopped before the result is read.
                    sdr.rx.stop()
                    at = sdr.after(0.0500001)  # off both sample lattices: the segment begins a part of a period later, and is on time
                    sdr.rx.start(at=at, wait=False)
                    request = sdr.rx.request(1000, at=at)
                    sdr.sleep(0.06)
                    sdr.rx.stop()
                    self.assertEqual(sdr.rx.result(request).shape, (1000,))
                    # Two finite segments booked ahead, the first read after the second was booked.
                    first, second = sdr.after(0.0500001), sdr.after(0.1000001)
                    sdr.rx.start(at=first, samples=5000, wait=False)
                    one = sdr.rx.request(5000, at=first)
                    sdr.rx.start(at=second, samples=5000, wait=False)
                    two = sdr.rx.request(5000, at=second)
                    self.assertEqual((sdr.rx.result(one).shape, sdr.rx.result(two).shape), ((5000,), (5000,)))

    def test_ea_17_a_capture_of_an_earlier_segment_s_instant_served_by_the_next_is_late(self) -> None:
        profile = self.default_profile()
        profile["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
        profile["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 1, "tx": 2}
        with self.connect(profile, rx={0: ezsdr.Stream(0, sample_rate=30.72e6)}) as sdr:
            sdr.rx.stop()
            first = sdr.after(0.05)
            first["ticks"] += -first["ticks"] % 3125  # 96 samples are 3 125 ns: on the lattice
            sdr.rx.start(at=first, samples=191, wait=False)  # ends 6 218 ns on
            one = sdr.rx.request(191, at=first)
            sdr.rx.start(at={**first, "ticks": first["ticks"] + 6250}, samples=5000, wait=False)
            two = sdr.rx.request(100, at={**first, "ticks": first["ticks"] + 3126})  # less than 3 125 ns before the second segment
            sdr.rx.result(one)
            with self.assertRaises(ezsdr.CaptureGap):
                sdr.rx.result(two)

    def test_ea_17_a_capture_at_the_start_s_instant_is_not_late(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            t = sdr.after(0.0523456)  # off the sample lattice: the segment begins within a sample after it
            sdr.rx.start(at=t, wait=False)
            self.assertEqual(sdr.rx.capture(1000, at=t).shape, (1000,))
            sdr.rx.stop()
            t = sdr.after(0.0123456)  # nearer than the restart: the start is late, and the capture with it
            sdr.rx.start(at=t, wait=False)
            with self.assertRaises(ezsdr.CaptureGap):
                sdr.rx.capture(1000, at=t)
            sdr.rx.stop()
            t = sdr.after(0.005)
            sdr.rx.start()  # untimed: it returns when the stream receives, long after `t`
            with self.assertRaises(ezsdr.Error) as passed:
                sdr.rx.capture(1000, at=t)
            self.assertNotIsInstance(passed.exception, ezsdr.CaptureGap)

    def test_ea_16_aligned_gives_its_calls_one_instant(self) -> None:
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            at = sdr.after(0.2)
            with sdr.aligned(at):
                sent = sdr.tx.repeat(x)
                request = sdr.rx.request(3000)
                with self.assertRaises(ezsdr.Error):
                    sdr.rx.capture(10)
                with self.assertRaises(ezsdr.Error):
                    with sdr.aligned(at):
                        pass
            y = sdr.rx.result(request)
            # The stream is still playing `sent`; `later` is untimed, so it starts after the Stop's region (RM-15, F36).
            sdr.tx.stop()
            later = sdr.tx.repeat(x)
        self.assertEqual((sent["action"]["at"], request.entry["action"]["at"]), (at, at))
        self.assertIsNone(later["action"]["at"], "the block's instant ends with it")
        # Both begin at `at`: the waveform's first sample after the 45-sample path delay.
        np.testing.assert_allclose(y[:45], 0, atol=1e-6)
        offset, _ = rotation(y[45:], x)
        self.assertEqual(offset, 0)

    def test_ea_16_switch_inside_aligned_takes_the_block_instant(self) -> None:
        # F35 (EA-16, RM-37): `switch` takes the block's instant like `repeat`, and the Provider accepts it on a playing repeat.
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            at = sdr.after(0.1)
            with sdr.aligned(at):
                switched = sdr.tx.switch(ramp(channel=1))
        self.assertEqual(switched["action"]["at"], at)
        self.assertEqual(switched["outcome"]["kind"], "admitted")

    def test_ea_16_a_repeat_right_after_stop_transmits(self) -> None:
        # F36 (EA-16, RM-15, RM-16): after `stop()` the next `repeat` is untimed. It starts at the end of the Stop's region, with no
        # TIME_ERROR, so it transmits and is not refused.
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(x)
            sdr.tx.stop()
            later = sdr.tx.repeat(x)
            sdr.sleep(0.06)
            y = sdr.rx.capture(3000)
        self.assertIsNone(later["action"]["at"])
        self.assertEqual([e for e in sdr.manifest["events"]["delivered"] if e["kind"] == "radio.TIME_ERROR"], [])
        _, phasor = rotation(y, x)
        self.assertAlmostEqual(abs(phasor), 1.0, places=5)

    def test_ea_16_second_repeat_on_a_playing_stream_raises_rejected(self) -> None:
        # RM-15 (sequence 2): an untimed repeat on a playing repeat is refused with the overlap reason, and no TIME_ERROR.
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(x)
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.tx.repeat(x)
        self.assertIn("overlaps an accepted booking", str(raised.exception))
        self.assertEqual([e for e in sdr.manifest["events"]["delivered"] if e["kind"] == "radio.TIME_ERROR"], [])

    def test_ea_16_a_dropped_session_ends_with_its_manifest(self) -> None:
        # A notebook cell run twice drops the first Session without a close: `Popen` alone would keep its server running, and transmitting.
        sdr = self.connect(tx={0: 0})
        sdr.tx.repeat(ramp())
        process, written = sdr._connection._process, Path(sdr.dir) / "manifest.json"
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            del sdr
            gc.collect()
        self.assertEqual(caught, [])
        self.assertEqual(process.returncode, 0)
        self.assertTrue(written.is_file())
        sdr = self.connect()
        sdr.close()
        self.assertFalse(sdr._finalizer.alive, "nothing left to end")

    def test_ea_16_a_close_whose_wait_was_interrupted_is_finished_by_the_next(self) -> None:
        sdr = self.connect()
        process = sdr._connection._process
        with unittest.mock.patch.object(sdr._connection, "_wait", side_effect=KeyboardInterrupt):
            with self.assertRaises(KeyboardInterrupt):
                sdr.close()
        self.assertTrue(sdr._finalizer.alive)
        self.assertIsNotNone(sdr.close())
        self.assertEqual((process.returncode, sdr._finalizer.alive), (0, False))
        # An `OSError` that closing the pipe raises comes after the wait, and is not the caller's.
        sdr = self.connect()
        close = sdr._connection.close
        with unittest.mock.patch.object(sdr._connection, "close", side_effect=lambda: close() and None or self.eio()):
            self.assertIsNotNone(sdr.close())
        self.assertFalse(sdr._finalizer.alive)

    @staticmethod
    def eio() -> None:
        raise OSError(5, "EIO")

    def test_ea_16_a_device_an_open_session_holds_is_refused(self) -> None:
        # The simulated radio takes no `args`, so the open Session's are written after it is up; the refusal comes before any server starts.
        def naming(*args: str) -> dict:
            return {"bindings": {"rec": {}, "radio": {"selector": {"args": list(args)}}}}

        opened = unittest.mock.patch("ezsdr.session.Connection", side_effect=InterruptedError("opened"))
        spec = {"version": 1}
        with self.connect() as sdr:
            sdr._bindings["radio"]["selector"]["args"] = ["addr=192.0.2.1", "addr=192.0.2.2"]
            with opened:
                for call in (lambda: ezsdr.connect(naming("addr=192.0.2.3", "addr=192.0.2.2"), rx={0: 0}), lambda: ezsdr.run(spec, naming("addr=192.0.2.2"))):
                    with self.assertRaisesRegex(ezsdr.Error, r"holds addr=192\.0\.2\.2 .*sdr\.close\(\)"):
                        call()
                with self.assertRaisesRegex(ezsdr.Error, r"holds addr=192\.0\.2\.1"):  # a child Run of a simulated Session opens its own profile's device
                    sdr.run(spec, naming("addr=192.0.2.1"), duration=0.01)
                path = Path(self.runs) / "default.json"
                path.write_text(json.dumps(naming("addr=192.0.2.1")))
                with unittest.mock.patch.dict(os.environ, EZSDR_PROFILE=str(path)):  # the profile that no `profile` means
                    with self.assertRaisesRegex(ezsdr.Error, r"holds addr=192\.0\.2\.1"):
                        ezsdr.connect(rx={0: 0})
                    path.write_text("not JSON")  # the server's to refuse
                    with self.assertRaises(InterruptedError):
                        ezsdr.connect(rx={0: 0})
                for profile in (naming("addr=192.0.2.3"), None, {"bindings": {"radio": {"selector": {"args": 3}}}}):
                    with self.assertRaises(InterruptedError):
                        ezsdr.connect(profile, rx={0: 0})
        with opened, self.assertRaises(InterruptedError):  # closed: the device is free
            ezsdr.connect(naming("addr=192.0.2.2"), rx={0: 0})

    def test_ea_16_the_server_of_an_interrupted_session_is_waited_for_before_its_device_is_opened(self) -> None:
        sdr = self.connect()
        sdr._bindings["radio"]["selector"]["args"] = ["addr=192.0.2.1"]
        process, seen = sdr._connection._process, []
        sdr._connection._abandon()  # what an interrupted call does
        with self.connect() as other:  # one still open is told of before anything is waited for
            other._bindings["radio"]["selector"]["args"] = ["addr=192.0.2.1"]
            with self.assertRaisesRegex(ezsdr.Error, f"its Run is {other.run_id}"):
                ezsdr.connect({"bindings": {"radio": {"selector": {"args": ["addr=192.0.2.1"]}}}}, rx={0: 0})
            self.assertIsNone(process.returncode)
        with unittest.mock.patch("ezsdr.session.Connection", side_effect=lambda *_: seen.append(process.returncode) or self.fail("stop here")):
            with self.assertRaisesRegex(AssertionError, "stop here"):
                ezsdr.connect({"bindings": {"radio": {"selector": {"args": ["addr=192.0.2.1"]}}}}, rx={0: 0})
        self.assertEqual(seen, [0], "the old server has exited before the new one starts")
        self.assertIsNotNone(sdr.close(), "its Manifest is still read")

    def test_ea_16_next_at_finds_the_waveform_s_start_again(self) -> None:
        x = ramp()
        with self.connect(tx={0: [0]}) as sdr:
            at0 = sdr.after(0.2)
            with sdr.aligned(at0):
                sdr.tx.repeat(x)
            before = sdr.sleep(0.3713)
            at = sdr.rx.next_at(at0, len(x))
            y = sdr.rx.capture(len(x), at=at)
            sdr.rx.stop()
            with self.assertRaisesRegex(ezsdr.Error, "is stopped"):
                sdr.rx.next_at(at0, len(x))
            # A receive restart begins a new SampleClock; the transmitter has gone on.
            sdr.sleep(0.0001234567)
            sdr.rx.start()
            again = sdr.rx.capture(len(x), at=sdr.rx.next_at(at0, len(x)))
        self.assertEqual(rotation(again, x)[0], len(x) - 45)
        self.assertEqual((at["ticks"] - at0["ticks"]) % (len(x) * 1000), 0, "whole periods of 1 000 samples, 1 000 ticks each")
        self.assertGreaterEqual(at["ticks"], before["ticks"] + 50_000_000, "at least 50 ms ahead")
        # The waveform's start, 45 samples later after the path delay.
        offset, _ = rotation(y, x)
        self.assertEqual(offset, len(x) - 45)

    # -- Phase 7, VE-6

    def test_sleep_returns_the_instant(self) -> None:
        with self.connect() as sdr:
            t = sdr.sleep(0.01)
            self.assertEqual(sdr.now, t)
            later = dict(t, ticks=t["ticks"] + 1_234_567)
            self.assertEqual(sdr.wait_until(later), later)
            self.assertEqual(sdr.now, later)

    def test_ea_16_next_pps_is_refused_in_simulation(self) -> None:
        # The default profile's simulated root has an `arbitrary` epoch, which `connected`
        # names (EA-10): its tick zero is no PPS edge.
        with self.connect() as sdr:
            self.assertEqual(sdr._epoch["kind"], "arbitrary")
            with self.assertRaises(ezsdr.Error):
                sdr.next_pps()

    def test_after_names_an_instant_ahead(self) -> None:
        with self.connect() as sdr:
            at = sdr.after(0.001)
            self.assertEqual(at["ticks"], sdr.now["ticks"] + 1_000_000, "a thousandth, not the float nearest it")
            tiny = sdr.after(1.5e-9)
            self.assertEqual(tiny["ticks"], sdr.now["ticks"] + 2, "the ceiling of 1.5 ticks")
            sdr.rx.capture(1000, at=at)
            t0 = sdr.start_instant["ticks"]
        (artifact,) = sdr.manifest["artifacts"]["rec"]
        self.assertEqual(artifact["continuity"][0]["first"]["ticks"], (at["ticks"] - t0) // 1000, "the capture starts at `after`'s instant")

    def test_ea_16_sleep_reaches_the_instant_after_names(self) -> None:
        # EA-16, EA-12 (spec 20, VF-2): one reading and one rounding, so `sleep(d)` stands where
        # `after(d)` names from the same `now`; the float product put 0.0041 a tick later.
        with self.connect() as sdr:
            a = sdr.after(0.0041)
            t = sdr.sleep(0.0041)
        self.assertEqual(t, a)

    def test_ea_17h_the_last_of_many_queued_segments_is_captured(self) -> None:
        # The radio waits 3·w_r + 10 ms around each segment of a stream, 81 ms at this rate: 16 segments of 10 ms take more than their records, readouts and 1 s.
        n, rate, count = 1_000, 1e5, 16
        with self.connect(self.replay_profile(), rx={0: ezsdr.Stream(0, sample_rate=rate)}) as sdr:
            t = sdr.after(0.05)
            for _ in range(count):
                sdr.rx.start(at=t, samples=n, wait=False)
            asked = [sdr.rx.request(n) for _ in range(count)]
            self.assertEqual(sdr.rx.result(asked[-1]).shape, (n,))
            took = (sdr.now["ticks"] - t["ticks"]) / float(sdr._rate)
            self.assertGreater(took, count * (n / rate + 0.005) + 1, "without the 0.1 s a segment it would have been cancelled")

    def test_ea_16_a_finite_segment_on_a_host_radio_ends_itself(self) -> None:
        with self.connect(rx={0: ezsdr.Stream(0, sample_rate=1e6)}) as sdr:
            sdr.rx.stop()
            t = sdr.after(0.05)
            sdr.rx.start(at=t, samples=5_000)
            y = sdr.rx.capture(5_000, at=t)
            self.assertEqual(y.shape, (5_000,))
            # A finite segment ends by itself and does not make the stream streaming, so a second start is admitted without a stop between.
            t2 = sdr.after(0.01)
            entry = sdr.rx.start(at=t2, samples=5_000)
            self.assertEqual(entry["outcome"]["kind"], "admitted")

    def test_ea_17_a_capture_on_a_very_slow_stream_needs_no_timeout(self) -> None:
        # #179: the block of 2 000 samples the capture ends with takes 2 s at 1 kS/s, over n / rate + 1 = 1.01 s.
        with self.connect(self.ideal_profile(), rx={0: ezsdr.Stream(0, sample_rate=1e3)}) as sdr:
            self.assertEqual(sdr.rx.capture(10).shape, (10,))

    def test_ea_17h_a_receive_replay_capture_needs_no_timeout(self) -> None:
        # 12 500 000 samples a channel at 200 MS/s is 62.5 ms of record; two channels read out at 80 MB/s (1 GbE) take 15 ms + 1.25 s = 1.265 s,
        # so record plus readout is 1.3275 s, over the old default n / rate + 1 = 1.0625 s.
        n, rate = 12_500_000, 200e6
        profile = self.replay_profile(1)
        old = n / rate + 1.0
        with self.connect(profile, rx={0: ezsdr.Stream([0, 1], sample_rate=rate)}) as sdr:
            t = sdr.after(0.05)
            sdr.rx.start(at=t, samples=n)
            asked = sdr.now["ticks"]
            y = sdr.rx.capture(n, at=t)
            self.assertEqual(y.shape, (2, n))
            self.assertGreater((sdr.now["ticks"] - asked) / float(sdr._rate), old, "the old default would have cancelled it")

    def test_ea_17h_two_queued_segments_are_both_captured(self) -> None:
        # Two receive streams of one radio at 1 GbE: stream 0's 20 000 000 samples (80 MB) take 1.015 s to read out at 80 MB/s, and stream 1's short segment
        # waits for them, beyond what its own record and readout allow (1.015 s and its 20 us of record).
        n0, n1, rate1 = 20_000_000, 2_000, 100e6
        profile = self.replay_profile(1)
        self.add_second_replayer(profile)
        with self.connect(profile, rx={0: ezsdr.Stream(0, sample_rate=200e6), 1: ezsdr.Stream(1, sample_rate=rate1)}) as sdr:
            t = sdr.after(0.05)
            sdr.rx_streams[0].start(at=t, samples=n0, wait=False)
            sdr.rx_streams[1].start(at=t, samples=n1, wait=False)
            r0 = sdr.rx_streams[0].request(n0, at=t)
            r1 = sdr.rx_streams[1].request(n1, at=t)
            asked = sdr.now["ticks"]
            y1 = sdr.rx_streams[1].result(r1)
            self.assertGreater((sdr.now["ticks"] - asked) / float(sdr._rate), 1.015 + n1 / rate1 + 0.001, "its own terms alone would have cancelled it")
            y0 = sdr.rx_streams[0].result(r0)
            self.assertEqual(y0.shape, (n0,))
            self.assertEqual(y1.shape, (n1,))

    def test_ea_17_a_capture_across_a_restart_is_refused(self) -> None:
        with self.connect() as sdr:
            sdr.submit({
                "kind": "vocabulary", "ns": "sink", "verb": "capture", "target": {"kind": "output", "output": "rec"},
                "at": None, "params": {"sink.capture_samples": 20_000},
            })
            sdr.sleep(0.005)
            sdr.rx.stop()
            sdr.sleep(0.002)
            sdr.rx.start()
            event = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], timeout=1.0)
            artifact = event["payload"]["artifact"]
            self.assertEqual(len(artifact["continuity"]), 2)
            # `CaptureGap`, not any `Error`: the length check would refuse these bytes as well, so only the gap check's own refusal answers EA-17's "one array would hide it".
            with self.assertRaises(ezsdr.CaptureGap):
                ezsdr.samples(sdr.read(artifact), artifact, sc16=True)

    @staticmethod
    def silence(y: np.ndarray) -> int:
        """The length of ``y`` when it is all zeros: nothing is transmitted in this Run, so a restarted stream records silence (the capture's place is checked by its continuity, below)."""
        assert not y.any(), "the restarted stream's capture is not silent"
        return len(y)

    def received(self, sdr: ezsdr.Session) -> list:
        """The receive segments of a closed Session, as (first sample, end) in ms after the Run's start."""
        zero, ms = sdr.start_instant["ticks"], float(sdr._rate) / 1e3
        clocks = [c for c in sdr.manifest["clocks"]["sample_clocks"] if "/rx/" in c["stream"]["path"]]
        return [(round((c["origin"]["ticks"] - zero) / ms, 3), round((c["ended_at"]["ticks"] - zero) / ms, 3)) for c in clocks]

    def test_rm_46_stop_ends_one_start_and_leaves_the_others(self) -> None:
        # Three segments of 10 ms queued at 1 MS/s begin at 16, 41 and 66 ms: 15 ms after each other's end.
        queue = [(0.0, 1.0), (16.0, 26.0), (41.0, 51.0), (66.0, 76.0)]
        for when, left in ((0.002, None), (0.045, (41.0, 45.0)), (0.055, queue[2])):
            with self.subTest(when), self.connect() as sdr, warnings.catch_warnings():
                warnings.simplefilter("error")  # a stopped start says nothing
                sdr.rx.stop()
                b = [sdr.rx.start(samples=10_000, gain={0: 10 * i}, wait=False) for i in range(1, 4)][1]
                sdr.wait_until(sdr.start_instant + when)
                if left == queue[2]:  # it reached its end, and says so every time
                    for _ in range(2):
                        with self.assertRaisesRegex(ezsdr.Rejected, r"its segment reached its scheduled end \(RM-46\)"):
                            sdr.rx.stop(b)
                else:
                    self.assertEqual([sdr.rx.stop(b)["action"]["verb"] for _ in range(2)], ["stop_rx"] * 2)
                self.assertEqual(sdr.rx_channels[0].gain, 30.0, "no value is set back")
                sdr.sleep(0.1)
                if left != queue[2]:
                    sdr.rx.stop(b)  # the radio has long forgotten it
            self.assertEqual(self.received(sdr), [segment for segment in queue[:2] + [left] + queue[3:] if segment])

    def test_rm_46_a_plain_stop_then_each(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            starts = [sdr.rx.start(samples=10_000, wait=False) for _ in range(4)]
            requests = [sdr.rx.request(10_000) for _ in starts]
            sdr.wait_until(sdr.start_instant + 0.020)
            sdr.rx.stop()
            sdr.sleep(0.005)
            for start in starts:  # the first was cut by the plain stop, and is not complained about
                sdr.rx.stop(start)
            kept = [sdr.rx.cancel(request) for request in requests]
            self.assertEqual([piece.samples.size for piece in sdr.pieces(kept[0])], [4_000])
            self.assertEqual(kept[1:], [None] * 3)
            sdr.sleep(0.2)
        self.assertEqual(self.received(sdr), [(0.0, 1.0), (16.0, 20.0)])

    def test_rm_46_a_start_without_samples(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            booked = sdr.rx.start(sdr.after(0.05), wait=False)
            sdr.rx.stop(booked)
            with self.assertWarnsRegex(ezsdr.EzsdrWarning, "begins only after 0.051000 s"):
                running = sdr.rx.start()
            sdr.rx.stop(running)
            sdr.sleep(0.05)
        self.assertEqual(self.received(sdr), [(0.0, 1.0), (66.0, 68.0)])

    def test_rm_46_no_start_begins_before_the_instant_of_a_stopped_one(self) -> None:
        # KL-75: b at 51 ms; the next begins 15 ms later, as behind a segment, however early it was asked.
        for asked, first in ((0.0, 66.0), (-0.03, 66.0), (None, 66.0), (0.02, 71.0)):
            with self.subTest(asked), warnings.catch_warnings(record=True) as told, self.connect() as sdr:
                warnings.simplefilter("always")
                sdr.rx.stop()
                t = sdr.after(0.05)
                sdr.rx.stop(sdr.rx.start(t, samples=10_000, wait=False))
                at = None if asked is None else t + asked
                sdr.rx.start(at, samples=10_000, wait=False)
                if first == 66.0 and at is not None:
                    with self.assertRaisesRegex(ezsdr.CaptureGap, "ms after the asked instant"):
                        sdr.rx.capture(10_000, at=at)
                else:
                    sdr.rx.capture(10_000, at=at)
            self.assertEqual(self.received(sdr), [(0.0, 1.0), (first, first + 10)])
            said = [("asked to start" if "was asked to start at" in str(w.message) else "held" if "(KL-75)" in str(w.message) else str(w.message)) for w in told]
            self.assertEqual(said, ["held"] if at is None else ["asked to start"] * (first == 66.0), "one warning, its own, for each that waits")

    def test_kl_75_only_a_start_that_waits_for_a_stopped_one_warns(self) -> None:
        def queue(sdr: ezsdr.Session, *starts: tuple) -> list:
            return [sdr.rx.start(None if ahead is None else sdr.start_instant + ahead, samples=samples, wait=False) for ahead, samples in starts]

        def ended(sdr: ezsdr.Session) -> None:
            sdr.rx.stop(queue(sdr, (0.051, 10_000))[0])

        def ran(sdr: ezsdr.Session) -> None:
            b = queue(sdr, (None, 50_000))[0]
            sdr.sleep(0.03)
            sdr.rx.stop(b)

        def passed(sdr: ezsdr.Session) -> None:
            ended(sdr)
            sdr.sleep(0.06)

        def stopped_plainly_too(sdr: ezsdr.Session) -> None:
            ended(sdr)
            sdr.rx.stop()

        def one_behind_it(sdr: ezsdr.Session) -> None:
            sdr.rx.stop(queue(sdr, (0.051, 10_000), (None, 10_000))[0])

        def two_of_three(sdr: ezsdr.Session) -> None:  # queued without an instant: 16, 41 and 66 ms
            _, b, c = queue(sdr, *[(None, 10_000)] * 3)
            sdr.rx.stop(c)
            sdr.rx.stop(b)

        def without_samples(sdr: ezsdr.Session) -> None:
            sdr.rx.stop(queue(sdr, (0.051, None))[0])

        def without_either(sdr: ezsdr.Session) -> None:  # right behind the one before it: only the radio knows where
            sdr.rx.stop(queue(sdr, (None, 10_000), (None, None))[1])

        def moved_behind_a_long_one(sdr: ezsdr.Session) -> None:  # which is stopped too, so that nothing else tells why the next waits
            a, b = queue(sdr, (None, 50_000), (0.02, None))
            sdr.sleep(0.03)
            sdr.rx.stop(b)
            sdr.rx.stop(a)
            sdr.rx.stop(b)  # again: what is known of it stays

        def refused_behind_it(sdr: ezsdr.Session) -> None:  # the refused one stood nowhere
            b = queue(sdr, (0.051, None))[0]
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start(sdr.start_instant + 0.151)
            sdr.rx.stop(b)
            sdr.rx.stop(raised.exception.entry)

        for what, at in ((ended, 0.051), (ran, None), (passed, None), (stopped_plainly_too, 0.051), (one_behind_it, None), (two_of_three, 0.066), (without_samples, 0.051), (without_either, 0.041), (moved_behind_a_long_one, 0.081), (refused_behind_it, 0.051)):
            with self.subTest(what.__name__), self.connect(rx={0: 0, 1: 1}) as sdr, warnings.catch_warnings(record=True) as told:
                warnings.simplefilter("always")
                for stream in sdr.rx_streams:
                    stream.stop()
                what(sdr)
                self.assertEqual(told, [], "the stop itself says nothing")
                sdr.rx_streams[1].start(samples=10, wait=False)
                self.assertEqual(told, [], "nor does another stream's start")
                sdr.rx.start(samples=10, wait=False)
                text = f"this sdr.rx.start() begins only after {at:.6f} s: a start that sdr.rx.stop(...) ended was to begin then, and no new one begins before it (KL-75)" if at else None
                self.assertEqual([str(w.message) for w in told], [text] if at else [])
                told.clear()
                sdr.rx.start(samples=10, wait=False)
                self.assertEqual(told, [], "the one behind it waits for it")

    def test_kl_75_it_is_told_once_the_start_is_booked_and_before_the_wait(self) -> None:
        with self.connect() as sdr, warnings.catch_warnings():
            warnings.simplefilter("error")
            sdr.rx.stop()
            sdr.rx.stop(sdr.rx.start(sdr.after(0.05), samples=10_000, wait=False))
            before = sdr.now["ticks"]
            with self.assertRaisesRegex(ezsdr.EzsdrWarning, "KL-75"):
                sdr.rx.start(samples=10_000, gain={0: 20})
            self.assertEqual(sdr.now["ticks"], before, "before the wait")
            self.assertEqual(sdr.rx_channels[0].gain, 20.0, "made an error, it is raised with the start booked")
            sdr.sleep(0.1)
        self.assertEqual(self.received(sdr), [(0.0, 1.0), (66.0, 76.0)])

    def test_kl_75_a_start_the_radio_refuses_is_not_told_to_wait(self) -> None:
        with self.connect(self.replay_profile(10), rx={0: ezsdr.Stream(0, sample_rate=200e6)}) as sdr, warnings.catch_warnings(record=True) as told:
            warnings.simplefilter("always")
            sdr.rx.stop(sdr.rx.start(sdr.after(0.5), samples=2_000, wait=False))
            with self.assertRaisesRegex(ezsdr.Rejected, "samples"):
                sdr.rx.start(gain={0: 20})  # a receive Replay radio needs `samples`
            self.assertEqual(([str(w.message) for w in told], sdr.rx_channels[0].gain), ([], 0.0))

    def test_kl_75_a_start_made_with_submit_is_not_counted(self) -> None:
        # The next start() is told the stopped one's instant, which it waits for too.
        with self.connect() as sdr, warnings.catch_warnings(record=True) as told:
            warnings.simplefilter("always")
            sdr.rx.stop()
            sdr.rx.stop(sdr.rx.start(sdr.after(0.05), samples=10_000, wait=False))
            sdr.submit({"kind": "vocabulary", "ns": "radio", "verb": "start_rx", "target": ezsdr.Target.resource("radio", "rx/s0"), "at": None, "params": {"radio.rx.samples": 10_000}})
            sdr.rx.start(samples=10, wait=False)
            self.assertEqual(["begins only after 0.051000 s" in str(w.message) for w in told], [True])

    def test_rm_46_what_is_no_start_of_this_stream_is_refused_before_anything_is_sent(self) -> None:
        with self.connect(rx={0: 0, 1: 1}) as sdr, self.connect() as other:
            one, two = sdr.rx_streams[0], sdr.rx_streams[1]
            plain = [stream.stop() for stream in (one, two, other.rx, other.rx)][0]
            a, b, theirs = [stream.start(samples=10, wait=False) for stream in (one, two, other.rx)]
            self.assertEqual(a["outcome"]["dispatched"], theirs["outcome"]["dispatched"], "the same Action id in both Sessions")
            rejected = copy.deepcopy(a)  # as the Kernel's own rejection comes
            rejected["outcome"] = {"kind": "rejected", "violations": []}
            with self.assertRaises(ezsdr.Rejected) as raised:
                other.rx.start({**sdr.now, "ticks": 2**63 - 1}, samples=10)
            sent = len(sdr.events(0)), sdr.now["ticks"]
            for wrong, said in ((3, "takes nothing, or the entry a start.* not int"), (None, "not NoneType"), (sdr.after(1), "not Instant"), (plain, "not dict"), (a.copy(), "not dict"), (dict(a), "not dict"),
                                (json.loads(json.dumps(a)), "not dict"), (rejected, "was refused and booked nothing"), (raised.exception.entry, "another Session"),
                                (b, r"another receive stream: sdr\.rx_streams\[1\]\.stop"), (theirs, "another Session"), (copy.deepcopy(theirs), "another Session")):
                with self.subTest(said), self.assertRaisesRegex(ezsdr.Error, said + r".*\(RM-46\)$"):
                    one.stop(wrong)
            with self.assertRaisesRegex(ezsdr.Error, "EA-16: stop acts at the call"), sdr.aligned(sdr.after(0.1)):
                two.stop(b)
            self.assertEqual((len(sdr.events(0)), sdr.now["ticks"]), sent)
            self.assertEqual(one.stop(copy.deepcopy(a))["action"]["verb"], "stop_rx", "a copy made of the object knows its Run too")

    def test_rm_46_the_entry_of_a_rejected_start_is_taken(self) -> None:
        # A start that raised may be booked all the same: its entry ends it, and one the radio refused ends nothing.
        with self.connect() as sdr:
            sdr.rx.stop()
            running = sdr.rx.start()
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start(samples=10)
            sdr.rx.stop(raised.exception.entry)
            sdr.sleep(0.002)
            sdr.rx.stop(running)
        first, last = self.received(sdr)[-1]
        self.assertGreater(last - first, 2.0, "the one that ran went on until its own stop")
        # The refused one is the only start() of its Session: connect() started the stream.
        with self.connect() as sdr, warnings.catch_warnings():
            warnings.simplefilter("error")
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start(sdr.after(1.0))
            sdr.rx.stop(raised.exception.entry)
            sdr.rx.stop()
            sdr.rx.start()
        self.assertLess(self.received(sdr)[-1][0], 50.0, "nothing waits for the instant of a refused start")

    def test_ea_17k_cancel_withdraws_one_request(self) -> None:
        with self.connect(rx={0: 0, 1: 1}) as sdr, self.connect() as other:
            long, short, later = (sdr.rx.request(n) for n in (100_000, 1_000, 1_000))
            sdr.sleep(0.03)
            kept = sdr.rx.cancel(long)
            self.assertTrue(kept["partial"])
            self.assertEqual([piece.samples.size for piece in sdr.pieces(kept)], [kept["size_bytes"] // 4])
            self.assertIsNone(sdr.rx.cancel(later), "not begun: nothing recorded")
            self.assertEqual(sdr.rx.result(short).size, 1_000)
            for dead in (long, later):
                self.assertIsNone(sdr.rx.cancel(dead), "a second time changes nothing")
                with self.assertRaisesRegex(ezsdr.Error, "EA-17: this request was cancelled, so its handle is no longer usable"):
                    sdr.rx.result(dead)
            filled = sdr.rx.request(1_000)
            sdr.sleep(0.01)
            whole = sdr.rx.cancel(filled)
            self.assertFalse(whole["partial"])
            self.assertEqual(sdr.rx.result(filled).size, 1_000)
            late = sdr.rx.request(100_000)
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.result(late, timeout=0.01)
            self.assertIsNone(sdr.rx.cancel(late), "its timeout cancelled it")
            with self.assertRaisesRegex(ezsdr.Error, "EA-17: this request timed out after 0.01 s and was cancelled"):
                sdr.rx.result(late)
            by_output = sdr.output("rec").request(100_000)
            sdr.sleep(0.01)
            self.assertTrue(sdr.output("rec").cancel(by_output)["partial"], "the same through the output")
            discarded = sdr.rx.request(10, at=sdr.after(0.1))
            sdr.stop(ezsdr.Target.output("rec"))
            for call in (sdr.rx.cancel, sdr.output("rec").cancel):
                with self.assertRaisesRegex(ezsdr.Rejected, "discarded|stop"):  # the recorder's own refusal, not a cancellation
                    call(discarded)
            mine = sdr.rx.request(10)
            for handle in (mine, long):  # whose it is comes first, also of one cancelled before
                with self.assertRaisesRegex(ezsdr.Error, "another Session; use it there"):
                    other.rx.cancel(handle)
                with self.assertRaisesRegex(ezsdr.Error, "of output rec, not rec1; use it on that output"):
                    sdr.rx_streams[1].cancel(handle)
            other.rx.stop()
            for wrong, said in ((other.rx.start(samples=10, wait=False), r"not the entry of a start, which stop\(b\) ends"), (kept, "not dict"), (None, "not NoneType")):
                for call in (sdr.rx.cancel, sdr.rx.result, sdr.rx.pieces):
                    with self.assertRaisesRegex(ezsdr.Error, r"EA-17: this takes what request\(\) returned, " + said):
                        call(wrong)
            with self.assertRaisesRegex(ezsdr.Error, "EA-16: cancel acts at the call"), sdr.aligned(sdr.after(0.1)):
                sdr.rx.cancel(mine)
            self.assertEqual(sdr.rx.result(mine).size, 10, "a refused cancel leaves it")

    def test_ea_17k_requests_with_at_keep_a_stopped_segment_out_of_the_next(self) -> None:
        # What b had begun to receive comes before c: on a Replay radio after the cancel, so only `at` keeps it out of c's capture.
        replay = self.replay_profile(10)
        for profile, rate, n in ((None, 1e6, 10_000), (replay, 200e6, 2_000_000)):
            for begun in (False, True):
                with self.subTest(rate=rate, begun=begun), self.connect(profile, rx={0: ezsdr.Stream(0, sample_rate=rate)}) as sdr:
                    if profile is None:
                        sdr.rx.stop()
                    t = sdr.after(0.05)
                    starts = [sdr.rx.start(at, samples=n, wait=False) for at in (t, t + 0.1)]
                    requests = [sdr.rx.request(n, at=at) for at in (t, t + 0.1)]
                    if begun:
                        sdr.wait_until(t + 0.0043)
                    sdr.rx.stop(starts[0])
                    sdr.rx.cancel(requests[0])
                    self.assertEqual(sdr.rx.result(requests[1]).shape, (n,))

    def test_ea_16_rx_stop_then_start(self) -> None:
        # EA-16, RM-12, RM-21 (spec 22, VH-1, VH-6): after rx.stop() nothing starts the stream;
        # rx.start() starts it again on a new SampleClock at the configuration in force, and
        # is refused while the stream streams; calls act in the order made.
        with self.connect() as sdr:
            sdr.rx.stop()
            sdr.sleep(0.062)
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(1000, timeout=0.2)
            sdr.rx.start()
            self.assertEqual(self.silence(sdr.rx.capture(1000)), 1000)
            sdr.rx.stop()
            sdr.sleep(0.01)
            # Booked nearer than the start lead (10 ms on the Mock), so that the lead decides the origin and `at` does not.
            at = sdr.after(0.005)
            sdr.rx.start(at=at)
            self.assertEqual(self.silence(sdr.rx.capture(1000)), 1000)
            # RM-21: the stream is streaming, so a start is refused with the Provider's reason and changes nothing.
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start()
            self.assertIn("without radio.rx.samples", str(raised.exception))
            sdr.rx.stop()
            sdr.sleep(0.1)
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(1000, timeout=0.2)
            sdr.rx.stop()
            sdr.rx.start(wait=False)
            self.assertEqual(self.silence(sdr.rx.capture(1000)), 1000)
            # The two requests that timed out were cancelled: only the three that returned wrote a capture (a request left queued would be served late).
            self.assertEqual(len([e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]), 3)
            self.assertEqual(len(sdr.effective["radio"]), 20)
        # The first segment, stopped at T0 before its first sample, has no clock (RM-25); the
        # three others end at their cuts, the last at the Session's close.
        clocks = [c for c in sdr.manifest["clocks"]["sample_clocks"] if c["stream"]["path"] == "radio/rx/s0"]
        self.assertEqual(len(clocks), 4, clocks)
        self.assertTrue(all(c.get("ended_at") is not None for c in clocks), clocks)
        self.assertEqual([c["root_ticks_per_tick"]["num"] for c in clocks], [1000, 1000, 1000, 1000], clocks)
        # Each capture after a start takes the new SampleClock's first samples: its continuity begins at that clock's sample 0, not at a block left over from before.
        written = sdr.manifest["artifacts"]["rec"]
        self.assertEqual([(a["continuity"][0]["domain"], a["continuity"][0]["first"]["ticks"]) for a in written], [(c["domain"], first) for c, first in zip(clocks[1:], (2000, 2000, 0))])
        # The start, received 5 ms before its `at`, is ready then: its clock begins the start
        # lead (the Mock's envelope declares it) after its receipt, the later of that and `at` (RM-25).
        (envelope,) = [s["content"] for s in sdr.manifest["sections"] if s["name"] == "ezsdr.radio.mock.envelope"]
        lead, received = envelope["timing"]["rx_start_lead_ns"], at["ticks"] - 5_000_000
        self.assertLess(lead + 5_000_000, 62_000_000, "the wait after the first stop is longer than the start lead, one receive call and the allowance")
        self.assertGreater(received + lead, at["ticks"], "the lead, not `at`, decides this origin")
        self.assertLessEqual(abs(clocks[2]["origin"]["ticks"] - (received + lead)), 1000, (clocks, at))

    def ms_of(self, sdr: ezsdr.Session, call: Any) -> float:
        """The milliseconds of Run time ``call`` takes, from a whole millisecond (which every sample rate here puts a sample on)."""
        now = sdr.now
        sdr.wait_until({**now, "ticks": -(-now["ticks"] // 1_000_000) * 1_000_000})
        before = sdr.now["ticks"]
        call()
        return round((sdr.now["ticks"] - before) / 1e6, 3)

    def ideal_profile(self) -> dict:
        profile = self.default_profile()
        profile["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
        profile["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 1, "tx": 1}
        return profile

    def test_ea_16i_a_call_returns_after_its_effect(self) -> None:
        x, y = np.full(1000, 0.5 + 0j), np.full(1000, 0.1 + 0j)
        level = lambda got: (round(float(np.abs(got).min()), 3), round(float(np.abs(got).max()), 3))
        with self.connect(tx={0: 0}) as sdr:
            self.assertEqual(sdr.now["ticks"] - sdr.start_instant["ticks"], 1_000_000, "connect: the receive stream began")
            self.assertEqual(self.ms_of(sdr, lambda: sdr.tx.repeat(x)), 6.0)
            self.assertEqual(level(sdr.rx.capture(1000)), (0.5, 0.5), "repeat")
            sdr.tx.switch(y)
            self.assertEqual(level(sdr.rx.capture(1000)), (0.1, 0.1), "switch")
            self.assertEqual(self.ms_of(sdr, sdr.tx.stop), 11.047)
            self.assertEqual(level(sdr.rx.capture(1000)), (0.0, 0.0), "stop")
            sdr.tx_channels[0].gain = 1.0
            for n, ms in ((1, 6.019), (32, 6.047), (33, 6.037)):
                self.assertEqual(self.ms_of(sdr, lambda: sdr.tx.send(x[:n])), ms, n)
                sdr.tx_channels[0].gain = 0.0  # taken at once
            self.assertEqual(self.ms_of(sdr, sdr.rx.stop), 0.0)
            self.assertEqual(self.ms_of(sdr, lambda: sdr.stop(ezsdr.Target.output("rec"))), 0.0)
            self.assertEqual(self.ms_of(sdr, sdr.rx.start), 16.999)  # the answer comes with the first block, of 2 000 samples
            self.assertEqual(sdr.rx.capture(1000).shape, (1000,))
            # A finite segment: one command lead before its first sample.
            sdr.rx.stop()
            sdr.rx.start(samples=2000)
            (planned,) = [e for e in sdr.events() if e["kind"] == "radio.START_RESULT" and e["payload"]["outcome"] == "planned"]
            self.assertEqual(planned["payload"]["at"]["ticks"] - sdr.now["ticks"], 5_000_000)

    def test_ea_16i_an_answer_already_listed_and_two_starts_in_flight(self) -> None:
        x = np.full(1000, 0.5 + 0j)
        with self.connect(rx={0: 0}, tx={0: 0, 1: 1}) as sdr:
            booked = sdr.tx_streams[0].repeat(x, at=sdr.after(0.02), wait=False)
            later = sdr.tx_streams[1].repeat(x, at=sdr.after(0.05), wait=False)
            sdr.sleep(0.03)
            answers = {e["payload"]["action"] for e in sdr.events() if e["kind"] == "radio.START_RESULT"}
            self.assertIn(booked["outcome"]["dispatched"][0], answers, "the first start's answer was listed")
            self.assertNotIn(later["outcome"]["dispatched"][0], answers)
            sdr.rx.stop()
            self.assertGreater(self.ms_of(sdr, sdr.rx.start), 15.0, "its own answer, not one that was there")

    def test_ea_16i_a_stream_nothing_reads_is_not_waited_for_and_a_send_counts_samples_per_channel(self) -> None:
        with self.connect(rx={}, tx={0: [0, 1]}) as sdr:
            self.assertEqual(self.ms_of(sdr, sdr.rx_streams[0].start), 0.0, "a stream of no channel receives nothing")
            self.assertEqual(self.ms_of(sdr, lambda: sdr.tx.send(np.full((2, 1000), 0.5 + 0j))), 7.004)

    def refusal(self, call) -> str:
        with self.assertRaises(ezsdr.Error) as raised:
            call()
        return str(raised.exception)

    def answered(self, sdr: ezsdr.Session, entry: dict) -> list:
        ours = entry["outcome"]["dispatched"][0]
        return [e["payload"]["outcome"] for e in sdr.events() if e["kind"] == "radio.START_RESULT" and e["payload"]["action"] == ours]

    def test_ea_16i_a_block_waits(self) -> None:
        x = np.full(1000, 0.5 + 0j)
        two = dict(rx={0: 0}, tx={0: 0, 1: 1})
        after = lambda sdr, t: (sdr.now["ticks"] - t["ticks"]) / 1e6  # ms

        with self.connect(**two) as sdr:  # a near start fails under a far one: raised before the far instant, which stays booked
            a, b = sdr.tx_streams[0], sdr.tx_streams[1]
            far = sdr.after(1.0)
            with self.assertRaisesRegex(ezsdr.Rejected, "^a stop reached .* this call started nothing$"):
                with sdr.aligned(sdr.after(0.05)):
                    booked = a.repeat(x, at=far)
                    b.repeat(x)
                    sdr._submit({"kind": "stop", "target": ezsdr.Target.resource("radio", "tx/s1")})
            self.assertLess(after(sdr, far), -900)
            self.assertEqual(self.answered(sdr, booked), [], "still booked")
            sdr.wait_until(far)
            sdr.sleep(0.01)
            self.assertEqual(self.answered(sdr, booked), ["started"])

        with self.connect(**two) as sdr:  # the answers in reverse order of the calls, a call's own `at`: the latest decides
            far = sdr.after(0.3)
            with sdr.aligned(sdr.after(0.05)) as at:
                first = sdr.tx_streams[0].repeat(x, at=far)
                second = sdr.tx_streams[1].repeat(x)
                self.assertLess(after(sdr, at), 0, "in the block a call only books")
            self.assertEqual(after(sdr, far), 1.0)
            self.assertEqual((self.answered(sdr, first), self.answered(sdr, second)), (["started"], ["started"]))

        with self.connect(**two) as sdr:  # wait=False on one call
            with sdr.aligned(sdr.after(0.05)) as at:
                sdr.tx_streams[0].repeat(x, at=sdr.after(0.3), wait=False)
                sdr.tx_streams[1].repeat(x)
            self.assertEqual(after(sdr, at), 1.0)

        with self.connect(**two) as sdr:  # the block's wait=False over wait=True
            t = sdr.now
            with sdr.aligned(sdr.after(0.05), wait=False):
                sdr.tx.repeat(x, wait=True)
                sdr.rx.request(10)
            self.assertEqual(after(sdr, t), 0.0)

        profile = self.default_profile()  # two radios, one stopped before the instant: its answer is found, the other's stays booked
        second = copy.deepcopy(profile["bindings"]["radio"])
        second["selector"]["id"] = "rb"
        profile["bindings"]["rb"] = second
        real = ezsdr.session.Connection.call

        def both_set_up(connection, request, *args):  # `connect` sets one radio up; the protocol takes both
            if request["op"] == "connect":
                request["initial"]["rb"] = request["initial"]["radio"]
            return real(connection, request, *args)

        with unittest.mock.patch.object(ezsdr.session.Connection, "call", both_set_up):
            with self.connect(profile, tx={0: 0}) as sdr:
                with self.assertRaisesRegex(ezsdr.Rejected, "^a stop reached .* this call started nothing$"):
                    with sdr.aligned(sdr.after(0.05)):
                        booked = sdr.radio("radio").tx.repeat(x)
                        sdr.radio("rb").tx.repeat(x)
                        sdr._submit({"kind": "stop", "target": ezsdr.Target.resource("rb", "tx/s0")})
                sdr.wait_until(sdr.after(0.1))
                self.assertEqual(self.answered(sdr, booked), ["started"])
            with self.connect(profile, tx={0: 0}) as sdr:
                with sdr.aligned(sdr.after(0.05)) as at:
                    both = [sdr.radio("radio").tx.repeat(x), sdr.radio("rb").tx.repeat(x)]
                self.assertEqual(after(sdr, at), 1.0)
                self.assertEqual([self.answered(sdr, entry) for entry in both], [["started"], ["started"]])

        profile = self.default_profile()
        profile["environment"]["ezsdr.events"] = {"delivered_per_source_kind": 3}
        with warnings.catch_warnings(record=True) as caught, self.connect(profile, tx={0: 0}) as sdr:
            warnings.simplefilter("always")
            with sdr.aligned(sdr.after(0.05)):
                sent = [sdr.tx.send(x, at=sdr.after(0.05 + 0.01 * i)) for i in range(8)]
            sdr.sleep(0.01)
        self.assertEqual(len(sent), 8)
        self.assertEqual([str(w.message) for w in caught], [], "every start answered, and nothing was left out")

        with self.connect(tx={0: 0}) as sdr:  # the end of a send, and the block of a switch and of a receive start
            with sdr.aligned(sdr.after(0.05)) as at:
                sdr.tx.send(x)
            self.assertEqual(after(sdr, at), 2.004)
            sdr.tx.repeat(x)
            with sdr.aligned(sdr.after(0.05)) as at:
                switched = sdr.tx.switch(x)
            self.assertEqual(self.answered(sdr, switched), ["started"])
            self.assertGreaterEqual(after(sdr, at), 1.0)
            sdr.rx.stop()
            with sdr.aligned(sdr.after(0.05)) as at:
                sdr.rx.start()
            self.assertGreaterEqual(after(sdr, at), 1.0)

        with self.connect(tx={0: 0}) as sdr:  # requests are not waited for; a finite segment returns a lead before it
            t = sdr.now
            with sdr.aligned(sdr.after(0.05)):
                first = sdr.rx.request(100)
            self.assertEqual(after(sdr, t), 0.0)
            sdr.rx.result(first)
            sdr.rx.stop()
            with sdr.aligned(sdr.after(0.05)) as at:
                sdr.rx.start(samples=100)
                request = sdr.rx.request(100)
            self.assertEqual(after(sdr, at), -5.0)
            self.assertEqual(sdr.rx.result(request).shape, (100,))

        with self.connect(**two) as sdr:  # an exception inside is raised at once, over a start that has failed
            t = sdr.now
            with self.assertRaisesRegex(KeyError, "mine"):
                with sdr.aligned(sdr.after(0.05)):
                    sdr.tx.repeat(x)
                    sdr._submit({"kind": "stop", "target": ezsdr.Target.resource("radio", "tx/s0")})
                    raise KeyError("mine")
            self.assertEqual(after(sdr, t), 0.0)
            with sdr.aligned(sdr.after(0.05)):  # and leaves nothing behind for the next block
                pass
            self.assertEqual(after(sdr, t), 0.0)

    def test_ea_16i_what_only_waits_is_refused_in_a_block(self) -> None:
        x = np.full(1000, 0.5 + 0j)
        with self.connect() as sdr:
            tx, rx = sdr.tx, sdr.rx
            sent = []
            call = sdr._connection.call
            sdr._connection.call = lambda request, *args: (sent.append(request["op"]), call(request, *args))[1]
            waits = {
                "sleep": lambda: sdr.sleep(0.1),
                "wait_until": lambda: sdr.wait_until(sdr.start_instant),
                "wait_for": lambda: sdr.wait_for(["sink.CAPTURE_WRITTEN"], 1.0),
                "run": lambda: sdr.run({}),
            }
            with sdr.aligned(sdr.start_instant):
                for name, wait in waits.items():
                    with self.subTest(name):
                        self.assertEqual(self.refusal(wait), f"{name} waits, so it is refused inside aligned, whose calls only book: call it after the block (EA-16)")
            self.assertEqual(sent, [])
            calls = {
                "repeat": lambda w: tx.repeat(x, wait=w),
                "send": lambda w: tx.send(x, wait=w),
                "switch": lambda w: tx.switch(x, wait=w),
                "rx.start": lambda w: rx.start(wait=w),
                "tx.stop": lambda w: tx.stop(wait=w),
                "sdr.stop": lambda w: sdr.stop("radio", wait=w),
                "aligned": lambda w: sdr.aligned(sdr.start_instant, wait=w).__enter__(),
            }
            for name, take in calls.items():
                for bad in ("no", 0, None):
                    with self.subTest(name, wait=bad):
                        self.assertEqual(self.refusal(lambda: take(bad)), f"EA-16i: wait is True or False, not {bad!r}")
            with sdr.aligned(sdr.after(0.1)):
                for name, take in calls.items():
                    if name not in ("tx.stop", "sdr.stop", "aligned"):  # refused in a block whatever they are given
                        with self.subTest(name, block=True):
                            self.assertIn("wait is True or False", self.refusal(lambda: take("no")))
            self.assertEqual([op for op in sent if op != "status"], [])

    def test_ea_16_two_blocks_whose_instants_come_in_either_order(self) -> None:
        for first, second in ((0.05, 0.10), (0.10, 0.05)):
            with self.subTest(first=first), self.connect(tx={0: 0}) as sdr:
                t1, t2 = sdr.after(first), sdr.after(second)
                with sdr.aligned(t1, wait=False):
                    sdr.tx.repeat(np.full(1000, 0.5, np.complex64))
                with sdr.aligned(t2, wait=False):
                    r = sdr.rx.request(1000)
                heard = np.abs(sdr.rx.result(r)).max()
                self.assertEqual(heard > 0.4, first < second, "the request hears the repeat only when it comes after it")
                sdr.wait_until(t1)

    def test_ea_17j_a_passed_instant(self) -> None:
        text = ("EA-17j: the instant asked for passed 1.000 ms ago, and nothing was booked: a call waits until what it asked for has happened. Put the calls that share an instant into one "
                "block, with sdr.aligned(sdr.after(0.05)): ..., or give a later one, sdr.after(...) rather than sdr.now")
        tail = ". When the call or block before this one has another instant, give that one wait=False, so that it only books"
        in_capture = " (inside the block use request, and result after it)"
        with self.connect(tx={0: 0}) as sdr:
            sdr.sleep(0.01)
            at = lambda ms: {**sdr.now, "ticks": sdr.now["ticks"] + int(ms * 1e6)}
            calls = {
                "rx.capture": (lambda t: sdr.rx.capture(10, at=t), text + in_capture + tail),
                "rx.request": (lambda t: sdr.rx.request(10, at=t), text + in_capture + tail),
                "output.request": (lambda t: sdr.output("rec").request(10, at=t), text + in_capture + tail),
                "output.capture": (lambda t: sdr.output("rec").capture(10, at=t, timeout=1.0), text + in_capture + tail),
            }
            sdr.sleep(0.001)
            for name, (call, want) in calls.items():
                with self.subTest(name):
                    self.assertEqual(self.refusal(lambda: call(at(-1))), want)
                    self.assertRegex(self.refusal(lambda: call(at(-0.000001))), "passed 0.001 ms ago")
                    block = sdr.aligned(at(-1))
                    with block:
                        if "capture" not in name:
                            self.assertEqual(self.refusal(lambda: call(None)), want)
            sdr.rx.request(10, at=sdr.now)  # an instant exactly now has not passed
            clock = sdr._status()["sample_clocks"][0]
            past = {"domain": clock["domain"], "ticks": 0}  # on the receive SampleClock, converted exactly
            self.assertRegex(self.refusal(lambda: sdr.rx.request(10, at=past)), "^EA-17j")
            out = sdr.output("rec")
            sdr._clocks = []  # one the client does not know is looked up
            sent = []
            call = sdr._connection.call
            sdr._connection.call = lambda request, *args: (sent.append(request["op"]), call(request, *args))[1]
            for statuses in (["status"], []):  # once: then it is known
                self.assertRegex(self.refusal(lambda: out.request(10, at=past)), "^EA-17j")
                self.assertEqual(sent, statuses)
                del sent[:]
            for domain in ("host.monotonic", None, {}):  # what is no domain is the server's to refuse
                with self.assertRaises(ezsdr.Error):
                    sdr.rx.request(10, at={"domain": domain, "ticks": 0})
            self.assertEqual(sent.count("submit"), 3)
            del sent[:]
            with suppress(ezsdr.Error):  # and one nobody knows goes to the server, as before
                sdr.rx.request(10, at={"domain": {"node": 0, "local": 999}, "ticks": 0})
            self.assertEqual((sent.count("submit"), sent.count("status") >= 1), (1, True))
            sdr.rx.stop()
            past_at, rx = at(-1), sdr.rx
            del sent[:]
            self.assertEqual(self.refusal(lambda: rx.start(at=past_at, gain={0: 1.0})), text + tail)
            self.assertEqual(sent, [], "judged before any request")
            self.assertNotIn("EA-17j", self.refusal(lambda: sdr.rx.request(10, at={"domain": sdr._root, "ticks": False})), "a bool is no number of ticks")
            past_at = at(-1)
            with sdr.aligned(past_at):
                del sent[:]
                self.assertEqual(self.refusal(lambda: rx.start()), text + tail)
                self.assertEqual(sent, [])
                with self.assertRaisesRegex(ezsdr.Rejected, "cannot start at its instant"):  # a transmit call keeps the radio's own refusal
                    sdr.tx.repeat(np.full(100, 0.5 + 0j))
            self.assertEqual(sent.count("submit"), 1, "only the transmit call was sent")
            self.assertIn("sdr.after(", self.refusal(lambda: sdr.aligned(None).__enter__()), "a block has an instant")
            self.assertIsNone(sdr._block)
            bindings, sdr._bindings = sdr._bindings, {"rec": {"feed": {"port": {"component": "squelch", "port": "out"}}}}
            sdr._request("rec", None, 10, at(-1), False)  # behind a component the samples can still come: sent, not judged
            sdr._bindings = bindings
        profile = self.default_profile()
        profile["bindings"]["radio"]["selector"]["rx_replay"] = True
        with self.connect(profile) as sdr:
            sdr.sleep(0.01)
            past = {**sdr.now, "ticks": sdr.now["ticks"] - 1_000_000}
            sdr.rx.start(samples=100)
            sdr.rx.request(100, at=past)  # its samples can still come from the recording
            past = {**sdr.now, "ticks": sdr.now["ticks"] - 1_000_000}
            self.assertEqual(self.refusal(lambda: sdr.rx.start(samples=100, at=past)), text + tail)

    def test_ea_17j_what_the_session_hands_out_is_the_caller_s_to_change(self) -> None:
        with self.connect() as sdr:
            rx = sdr.rx
            rx.stop()
            for hand_out in (lambda: sdr.now, lambda: sdr.sleep(0.1), lambda: sdr.wait_until(sdr.after(0.1))):
                t = hand_out()
                domain = dict(t["domain"])  # asked again after the change would refresh what is judged against
                t["ticks"] -= 1_000_000
                t["domain"]["local"] += 100
                with self.assertRaisesRegex(ezsdr.Error, "^EA-17j"):
                    rx.start(at={**t, "domain": domain}, wait=False)
            sdr._epoch = {"kind": "pps"}  # `next_pps` names the root itself
            edge = sdr.next_pps()
            edge["domain"]["local"] += 100
            self.assertNotEqual(sdr.next_pps()["domain"], edge["domain"])
            started = copy.deepcopy(sdr.start_instant)
            sdr.start_instant["ticks"] += 10**9
            sdr.start_instant["domain"]["local"] += 100
            self.assertEqual(sdr._start, started, "the warnings count from the Run's own start")
            at = sdr.after(0.1)
            with sdr.aligned(at) as given:
                given["ticks"] = 0
                entry = rx.start(samples=10)
            self.assertNotEqual(entry["action"]["at"]["ticks"], 0, "the block's instant is its own")

    def test_ea_16i_a_stop_and_a_send_count_the_rate(self) -> None:
        x = np.full(1000, 0.5 + 0j)
        with self.connect(self.ideal_profile(), rx={0: ezsdr.Stream(0, sample_rate=1000)}, tx={0: ezsdr.Stream(0, sample_rate=1000)}) as sdr:
            for n, ms in ((1, 8.0), (20, 24.0), (100, 105.0)):
                self.assertEqual(self.ms_of(sdr, lambda: sdr.tx.send(x[:n])), ms, n)
            self.assertEqual(self.ms_of(sdr, sdr.tx.stop), 36.0)
        replay = self.default_profile()
        replay["bindings"]["radio"]["selector"]["tx_replay"] = True
        with self.connect(replay, tx={0: 0}) as sdr:
            self.assertEqual(self.ms_of(sdr, sdr.tx.stop), 90.753)
            with self.assertRaisesRegex(ezsdr.Rejected, r"^this radio transmits from its memory \(tx_replay\), which can only repeat: use sdr.tx.repeat\(x\) and sdr.tx.stop\(\)"):
                sdr.tx.send(x)
        for rates in ((1e6, 10e6), (10e6, 1e6)):
            with self.connect(tx={k: ezsdr.Stream(k, sample_rate=rate) for k, rate in enumerate(rates)}) as sdr:
                self.assertEqual(self.ms_of(sdr, lambda: sdr.stop("radio")), 11.047, rates)

    def test_ea_16i_the_next_operation_at_the_returned_instant_is_taken(self) -> None:
        x = np.full(1000, 0.5 + 0j)
        for rate in (500, 1000):
            with self.subTest(rate=rate), self.connect(self.ideal_profile(), rx={0: ezsdr.Stream(0, sample_rate=rate)}, tx={0: ezsdr.Stream(0, sample_rate=rate)}) as sdr:
                sdr.tx.send(x[:1])
                sdr.tx.send(x[:40], at=sdr.now)  # behind the gap a radio keeps after a short burst (RM-15)
                sdr.tx.send(x[:32], wait=False)
                sdr.sleep(0.002)  # it has just begun
                sdr.tx.stop()
                sdr.tx.send(x[:1], at=sdr.now)
                sdr.tx.stop()
                sdr.tx_channels[0].gain = 1.0
                sdr.tx.repeat(x, at=sdr.now)
                for gain in (0.0, 6.0, 12.0):  # a sweep without a sleep
                    sdr.tx.stop()
                    sdr.tx.repeat(0.4 * x, gain={0: gain})  # 0.2, so that 12 dB does not clip
                    # The Mock's block of 2 000 samples lasts seconds at these rates.
                    self.assertAlmostEqual(float(np.abs(sdr.rx.capture(10, timeout=20)).max()), 0.2 * 10 ** (gain / 20), 3)

    def test_ea_16i_a_repeat_returns_after_its_own_first_sample(self) -> None:
        a, b = np.full(40_000, 0.4 + 0j), np.full(1000, 0.1 + 0j)
        with self.connect(tx={0: 0}) as sdr:
            sdr.tx.send(np.full(85_000, 0.3 + 0j), wait=False)
            self.assertEqual(self.ms_of(sdr, lambda: sdr.tx.repeat(b)), 91.004)
            np.testing.assert_allclose(np.abs(sdr.rx.capture(1000)), 0.1, rtol=1e-3)
            sdr.tx.stop()
            sdr.tx.repeat(a)  # a period of 40 ms
            self.assertGreater(self.ms_of(sdr, lambda: sdr.tx.switch(b)), 30.0)
            np.testing.assert_allclose(np.abs(sdr.rx.capture(1000)), 0.1, rtol=1e-3)

    def test_ea_16i_a_send_that_cannot_start_raises_and_sends_nothing(self) -> None:
        with warnings.catch_warnings():
            warnings.simplefilter("error", ezsdr.EzsdrWarning)
            with self.connect(tx={0: 0}) as sdr:
                with self.assertRaisesRegex(ezsdr.Rejected, "RM-14: the transmission cannot start at its instant"):
                    sdr.tx.send(ramp(), at=sdr.after(0.001))
                sdr.tx.repeat(ramp())
                with self.assertRaisesRegex(ezsdr.Rejected, r"^this transmit stream already has a transmission playing or booked: sdr.tx.stop\(\) ends a repeat \("):
                    sdr.tx.send(ramp())
        self.assertNotIn("radio.TIME_ERROR", [e["kind"] for e in sdr.manifest["events"]["delivered"]])

    def test_ea_16_a_transmit_call_that_has_nothing_to_act_on_says_what_to_do(self) -> None:
        with self.connect(tx={0: 0}) as sdr:
            with self.assertRaisesRegex(ezsdr.Rejected, r"^sdr.tx.switch\(x\) replaces a repeat that is playing, and none is, .* sdr.tx.repeat\(x\) starts one \("):
                sdr.tx.switch(ramp())
        with self.connect(rx={0: 0}) as sdr:
            with self.assertRaisesRegex(ezsdr.Error, r"tx stream s0 holds no channel; give connect\(tx=...\)"):
                sdr.tx.repeat(ramp())

    def test_ea_16h_received_samples_at_full_scale_are_warned_of(self) -> None:
        x = 0.5 * np.exp(2j * np.pi * np.arange(1000) / 100)
        with self.connect(rx={0: [0, 1]}, tx={0: 0}) as sdr:
            for gain, clipped in ((6, False), (7, True)):
                sdr.rx.stop()
                sdr.tx.stop()
                sdr.tx.repeat(x)
                sdr.rx.start(gain={0: gain})
                for read in (sdr.rx.capture, lambda n: sdr.rx.pieces(sdr.rx.request(n))[0].samples):
                    with warnings.catch_warnings(record=True) as given:
                        warnings.simplefilter("always")
                        y = read(1000)
                    self.assertEqual([str(w.message) for w in given if "of 1000" in str(w.message)], [])
                    if not clipped:
                        self.assertEqual([str(w.message) for w in given], [])
                        continue
                    over = int((np.maximum(np.abs(y[0].real), np.abs(y[0].imag)) >= 0.99999).sum())
                    self.assertGreater(over, 500)
                    self.assertEqual([str(w.message) for w in given], [f"{over} of 2000 received samples (row 0) are at full scale 1 in I or Q and are probably clipped: lower the receive gain or the level at the input"])
                    self.assertEqual(given[0].filename, __file__)
            with warnings.catch_warnings():
                warnings.simplefilter("error", ezsdr.EzsdrWarning)
                with self.assertRaises(ezsdr.EzsdrWarning) as raised:
                    sdr.rx.capture(1000)
            self.assertEqual(raised.exception.samples.shape, (2, 1000), "the capture in memory is read once: the warning holds it")

    def test_ea_16_a_number_for_an_instant_and_an_empty_waveform_are_named(self) -> None:
        with self.connect(tx={0: 0}) as sdr:
            calls = (lambda: sdr.rx.capture(10, at=1.0), lambda: sdr.rx.request(10, at=1.0), lambda: sdr.rx.start(at=1.0), lambda: sdr.tx.repeat(ramp(), at=1.0),
                     lambda: sdr.tx.send(ramp(), at=1.0), lambda: sdr.aligned(1.0).__enter__(), lambda: sdr.wait_until(1.0),
                     lambda: sdr.set("radio", "radio.tx.c0.gain_db", 0, at=1.0))
            for call in calls:
                with self.assertRaisesRegex(ezsdr.Error, r"an instant is what sdr.after\(seconds\) returns, .*, not 1.0$"):
                    call()
            with self.assertRaisesRegex(ezsdr.Error, "the waveform is empty"):
                sdr.tx.repeat(ramp()[:0])
        with self.connect(self.replay_profile()) as sdr:
            with self.assertRaisesRegex(ezsdr.Error, r"an instant is what sdr.after"):
                sdr.rx.request(10, at=1.0)

    def test_ea_16i_a_receive_start_and_the_next_line(self) -> None:
        n, x = 20_000, np.full(1000, 0.5 + 0j)
        with self.connect(tx={0: 0}) as sdr:
            sdr.rx.stop()
            sdr.rx.start(samples=n)
            self.assertEqual(sdr.rx.capture(n).shape, (n,), "whole, from sample 0")
            sdr.rx.start(samples=n)
            sent = sdr.rx.request(n)
            sdr.tx.send(x)
            self.assertEqual(int((np.abs(sdr.rx.result(sent)) > 0.4).sum()), 1000, "an untimed send falls into the segment")
            sdr.rx.start(samples=n)
            sdr.tx.send(x)
            with self.assertRaises(ezsdr.CaptureTimeout) as late:
                sdr.rx.capture(n)
            self.assertIn("If a call between start(samples=...) and this one waited, put them into one block and ask with request", str(late.exception))
        noisy = self.default_profile()
        noisy["environment"]["sim.channel"]["noise_dbfs_at_0db_gain"] = {"radio": -46}
        with self.connect(noisy) as sdr:
            self.assertGreater(float(np.abs(sdr.rx.capture(24)).min()), 0.0, "no settling zeros at the head")
        for quiet in (dict(rx=None, tx={0: 0}), dict(profile=self.replay_profile())):
            with self.connect(**quiet) as sdr:
                self.assertEqual(sdr.now, sdr.start_instant)
        with self.connect(self.ideal_profile()) as sdr:
            sdr.rx.stop()
            sdr.rx.start(samples=n)
            self.assertEqual(sdr.rx.capture(n).shape, (n,), "no millisecond is added before the first sample")
            t = sdr.after(0.02)
            self.assertNotEqual(t["ticks"] % 1000, 0, "between two samples: the segment begins at the next one")
            sdr.rx.start(at=t, samples=n)
            self.assertEqual(sdr.rx.capture(n, at=t).shape, (n,))
        # RM-25: a segment begins on a lattice step of root ticks, 3125 at 30.72 MS/s and 1000 at 3 MS/s, which is many samples.
        for rate in (30.72e6, 3e6):
            with self.subTest(rate), self.connect(self.ideal_profile(), rx={0: ezsdr.Stream(0, sample_rate=rate)}) as sdr:
                sdr.rx.stop()
                for past in (1, 500):  # ticks after a step of the lattice
                    t = sdr.after(0.02)
                    t = {**t, "ticks": t["ticks"] // 100_000 * 100_000 + past}
                    sdr.rx.start(at=t, samples=100)
                    self.assertEqual(sdr.rx.capture(100, at=t).shape, (100,))
        with self.connect(self.ideal_profile(), rx={0: ezsdr.Stream(0, sample_rate=3e6)}) as sdr:
            clock = sdr._status()["sample_clocks"][0]  # an instant on a SampleClock, between two samples of the stream it starts
            sdr.rx.stop()
            t = {"domain": clock["domain"], "ticks": 60_001}
            sdr.rx.start(at=t, samples=100)
            self.assertEqual(sdr.rx.capture(100, at=t).shape, (100,))
        # 200 MHz / 300 has no finite decimal. The start is far later than asked: the call returns before the segment, not before the asked instant.
        with self.connect(rx={0: ezsdr.Stream(0, sample_rate=200e6 / 300)}) as sdr:
            sdr.rx.stop()
            sdr.rx.start(at=sdr.after(0.05), samples=100_000, wait=False)  # 150 ms
            t = sdr.after(0.06)
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")  # the late start is told
                sdr.rx.start(at=t, samples=100)
            self.assertGreater(sdr.now["ticks"], t["ticks"] + 100_000_000)

    def test_ea_16_repeat_uses_stream_membership_without_setting_it(self) -> None:
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(ramp())
            sdr.sleep(0.01)
            sdr.tx.switch(ramp(500))
        actions = [entry["action"] for entry in sdr.manifest["action_log"]]
        self.assertEqual([action["kind"] for action in actions], ["vocabulary", "vocabulary"])
        self.assertEqual([action.get("verb") for action in actions], ["start_repeat", "start_repeat"])
        self.assertEqual([action.get("key") for action in actions], [None, None])
        self.assertEqual(actions[0]["target"], {"kind": "resource", "resource": "radio", "path": "tx/s0"})
        self.assertEqual(actions[1]["params"], {"radio.tx.start": "switch", "radio.report_start": True}, "the switch's mark, and the question")

    # -- connect's initial streams (EA-10, EA-16, RM-30)

    def test_ea_16_default_connect_has_no_stream(self) -> None:
        # RM-30: no channel is in a stream unless connect says so; the default profile's recorder is
        # linked to rx0 all the same, and the Session connects and nothing flows.
        with ezsdr.connect(runs_dir=self.runs) as sdr:
            self.assertEqual([c.stream for c in sdr.rx_channels], [-1, -1])
            self.assertEqual([c.stream for c in sdr.tx_channels], [-1, -1])
            self.assertEqual((sdr.rx_streams[0].channels, sdr.tx_streams[0].channels), ([], []))
            self.assertEqual(sdr._status()["sample_clocks"], [])
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.rx  # the alias reads a receive stream that holds no channel
            self.assertIn("connect(rx=", str(raised.exception))
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.rx.capture(10)
            self.assertIn("connect(rx=", str(raised.exception))
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.tx.repeat(ramp())
            self.assertIn("holds no channel; give connect(tx=...)", str(raised.exception))
            sdr.sleep(0.1)
        self.assertEqual(sdr.manifest["action_log"], [])
        self.assertEqual(sdr.manifest["artifacts"], {})

    def test_ea_16_connect_direction_maps(self) -> None:
        # A direction's map is its whole channel set; a direction left out, `{}` and `[]` are in no stream.
        def sets(**streams: object) -> tuple:
            with ezsdr.connect(runs_dir=self.runs, **streams) as sdr:
                return (
                    [c.stream for c in sdr.rx_channels], [c.stream for c in sdr.tx_channels],
                    [s.channels for s in sdr.rx_streams], [s.channels for s in sdr.tx_streams],
                )
        self.assertEqual(sets(tx={0: [0, 1]}), ([-1, -1], [0, 0], [[], []], [[0, 1], []]))
        self.assertEqual(sets(tx={}), ([-1, -1], [-1, -1], [[], []], [[], []]))
        self.assertEqual(sets(rx={}, tx={}), ([-1, -1], [-1, -1], [[], []], [[], []]))
        self.assertEqual(sets(rx={1: [1]}), ([-1, 1], [-1, -1], [[], [1]], [[], []]))
        self.assertEqual(sets(rx={1: [1], 0: [0]}, tx={0: []}), ([0, 1], [-1, -1], [[0], [1]], [[], []]))

    def test_ea_16_a_transmit_rate_below_1_msps_is_refused_at_connect(self) -> None:
        # KL-40: transmit rates start at 1 MS/s on x3xx (RM-8: 0.5 MS/s is outside the transmit grid, never coerced to 1 MS/s); receive keeps 0.5 MS/s.
        with self.assertRaises(ezsdr.Error):
            self.connect(tx={0: ezsdr.Stream([0], sample_rate=0.5e6)})
        with self.connect(tx={0: ezsdr.Stream([0], sample_rate=1e6)}) as sdr:
            self.assertEqual(sdr.tx.sample_rate, 1e6)
        with self.connect(rx={0: ezsdr.Stream(0, sample_rate=0.5e6)}) as sdr:
            self.assertEqual(sdr.rx.sample_rate, 0.5e6)

    def test_ea_16_connect_names_a_stream(self) -> None:
        # A name is the Easy API's: the server numbers it, the reply carries the table, and the
        # Kernel's Actions and the log keep numbers.
        with ezsdr.connect(rx={"main": ezsdr.Stream([0], sample_rate=2e6), 0: [1]}, tx={"out": [0]}, runs_dir=self.runs) as sdr:
            main = sdr.rx_streams["main"]
            self.assertEqual((main.channels, main.sample_rate), ([0], 2e6))
            self.assertIs(type(main), ezsdr.Rx)
            self.assertEqual(main._number, 1, "the explicit 0 is kept and the name takes the next number")
            self.assertEqual(sdr.rx_streams[0].channels, [1])
            self.assertEqual(sdr.tx_streams["out"]._number, 0)
            with self.assertRaises(KeyError):
                sdr.rx_streams["out"]  # a transmit name is not a receive stream
            with self.assertRaises(KeyError):
                sdr.tx_streams["nobody"]
            entry = main.stop()
            self.assertEqual(entry["action"]["target"]["path"], "rx/s1", "the log names the number")

    def test_ea_16_a_stream_name_is_used_once_across_both_directions(self) -> None:
        with self.assertRaises(ezsdr.Error) as raised:
            ezsdr.connect(rx={"main": [0]}, tx={"main": [0]}, runs_dir=self.runs)
        self.assertIn("used twice", str(raised.exception))
        with ezsdr.connect(rx={"main": [0]}, tx={"out": [0]}, runs_dir=self.runs) as sdr:
            self.assertEqual((sdr.rx_streams["main"]._number, sdr.tx_streams["out"]._number), (0, 0))

    def test_ea_16_connect_orders_samples_by_logical_channel(self) -> None:
        # RM-3: a stream's samples come in logical channel order; another order is refused at connect.
        profile = self.default_profile()
        profile["bindings"]["radio"]["profile"] = {"name": "ideal", "version": {"major": 2, "minor": 0, "patch": 0}}
        profile["bindings"]["radio"]["selector"] = {"id": "radio", "rx": 3, "tx": 2}
        profile["environment"]["sim.channel"]["couplings"] = [
            {"tx": "radio", "tx_channel": 0, "rx": "radio", "rx_channel": 0, "gain_db": 0.0},
            {"tx": "radio", "tx_channel": 1, "rx": "radio", "rx_channel": 2, "gain_db": 0.0},
        ]
        x = np.stack([ramp(channel=0), ramp(channel=1) * 0.5])
        with ezsdr.connect(profile, rx={0: [0, 2]}, tx={0: [0, 1]}, runs_dir=self.runs) as sdr:
            self.assertEqual((sdr.rx_streams[0].channels, sdr.tx_streams[0].channels), ([0, 2], [0, 1]))
            sdr.tx.repeat(x)
            self.wait_for_tx_signal(sdr)
            y = sdr.rx.capture(2000)
        self.assertEqual(y.shape, (2, 2000))
        for row in range(2):
            rotation(y[row], x[row])

    def test_ea_16_a_refusal_says_what_there_is(self) -> None:
        # A wrong name or value is answered with the ones there are; a profile that is no document is refused before a server starts.
        spec = {"spec": "not sent"}
        for call in (lambda: ezsdr.connect("bench.json", rx={0: 0}, server="/nowhere"), lambda: ezsdr.run(spec, "bench.json", server="/nowhere")):
            with self.assertRaisesRegex(ezsdr.Error, r"EA-16: profile is a dict, not str; .*json\.load"):
                call()
        with self.connect(rx={0: 0}) as sdr:
            with self.assertRaisesRegex(ezsdr.Error, "profile is a dict, not str"):
                sdr.run(spec, "bench.json")
            with self.assertRaisesRegex(KeyError, r"no radio is named 'x310'; the Session has \['radio'\]"):
                sdr.radio("x310")
            self.assertEqual(sdr.radio("radio").name, "radio")
            with self.assertRaisesRegex(ezsdr.Rejected, r'RX9 is not an antenna of this channel, whose antennas are \["RX2", "TX/RX"\]'):
                sdr.rx_channels[0].antenna = "RX9"
        with self.assertRaisesRegex(ezsdr.Error, r'SB-7: the values there are, "RX2", "TX/RX", do not satisfy it'):
            self.connect(rx={0: ezsdr.Stream(0, antenna={0: "RX9"})})

    def named_profile(self, rx: list, tx: list, couplings: list) -> dict:
        """The default profile with the radio's layout lists and the simulated channel replaced (RM-28)."""
        profile = self.default_profile()
        profile["bindings"]["radio"]["selector"]["rx"] = rx
        profile["bindings"]["radio"]["selector"]["tx"] = tx
        profile["environment"]["sim.channel"]["couplings"] = [
            {"tx": "radio", "tx_channel": t, "rx": "radio", "rx_channel": r, "gain_db": 0.0} for t, r in couplings
        ]
        return profile

    def test_ea_16_a_channel_is_reached_by_its_name_through_a_server(self) -> None:
        profile = self.named_profile(["0:A:ubx:0#loop-rx", "0:B:ubx:0"], ["0:A:ubx:0#loop-tx", "0:B:ubx:0#spare-tx"], [(0, 0)])
        stream = ezsdr.Stream(["loop-rx"], gain={"loop-rx": 12}, frequency={0: 2.45e9})
        with self.connect(profile, rx={"main": stream}, tx={0: ["loop-tx"]}) as sdr:
            self.assertEqual(sdr.rx_channels["loop-rx"].stream, 0)
            self.assertEqual((sdr.rx_channels["loop-rx"].gain, sdr.rx_channels["loop-rx"].frequency), (12.0, 2.45e9))
            self.assertEqual((sdr.rx_channels[1].stream, sdr.tx_channels["loop-tx"].stream, sdr.tx_channels["spare-tx"].stream), (-1, 0, -1))
            self.assertEqual(sdr.rx_channels["loop-rx"]._number, sdr.rx_channels[0]._number)
            with self.assertRaises(KeyError) as raised:
                sdr.rx_channels["nowhere"]
            self.assertIn("['loop-rx']", str(raised.exception), "only the named entry is known; the second is reached by number")
            with self.assertRaises(KeyError):
                sdr.rx_channels["loop-tx"]
            self.assertEqual(sdr.rx_streams["main"].channels, [0])
        # A name the server does not know is refused with its text, before any Run.
        for streams, message in (({"rx": {0: ["nowhere"]}}, "no channel is named \"nowhere\""), ({"rx": {0: ["loop-tx"]}}, "is a transmit channel, not a receive channel")):
            with self.subTest(streams=streams):
                with self.assertRaises(ezsdr.Error) as raised:
                    self.connect(profile, **streams)
                self.assertIn(message, str(raised.exception))

    def test_ea_16_one_program_of_names_runs_on_two_layouts(self) -> None:
        def program(sdr: ezsdr.Session) -> np.ndarray:
            sdr.tx_streams["out"].repeat(ramp())
            self.wait_for_tx_signal(sdr)
            return sdr.rx_streams["main"].capture(2000)

        streams = {"rx": {"main": ezsdr.Stream("loop-rx")}, "tx": {"out": ["loop-tx"]}}
        first = self.named_profile(["0:A:ubx:0#loop-rx", "0:B:ubx:0#spare-rx"], ["0:A:ubx:0#loop-tx", "0:B:ubx:0#spare-tx"], [(0, 0)])
        # The same names on other numbers, and the coupling that is the same wire on them.
        second = self.named_profile(["0:B:ubx:0#spare-rx", "0:A:ubx:0#loop-rx"], ["0:B:ubx:0#spare-tx", "0:A:ubx:0#loop-tx"], [(1, 1)])
        for profile, number in ((first, 0), (second, 1)):
            with self.subTest(loop_rx=number):
                with self.connect(profile, **streams) as sdr:
                    self.assertEqual((sdr.rx_channels["loop-rx"]._number, sdr.tx_channels["loop-tx"]._number), (number, number))
                    self.assertEqual((sdr.rx_streams["main"].channels, sdr.tx_streams["out"].channels), ([number], [number]), "the stream holds the named channel, whatever its number")
                    _, phasor = rotation(program(sdr), ramp())
                    self.assertAlmostEqual(abs(phasor), 1.0, places=5)

    def test_ea_16_connect_initial_values(self) -> None:
        # The values a Session asks for are its first ones: no logged call, and the effective
        # configuration holds them as asked, a rate the grid lacks coerced like a SetParameter's.
        stream = ezsdr.Stream(0, sample_rate=19.5e6, frequency={0: 2.45e9}, gain={0: 10}, antenna={0: "TX/RX"})
        with ezsdr.connect(rx={0: stream}, runs_dir=self.runs) as sdr:
            channel = sdr.rx_channels[0]
            self.assertEqual((channel.frequency, channel.gain, channel.antenna, channel.stream), (2.45e9, 10.0, "TX/RX", 0))
            self.assertEqual(sdr.rx.sample_rate, 20e6, "19.5 Msps is coerced to the x3xx grid, as a SetParameter's would be")
            self.assertEqual(len(sdr.rx.capture(100)), 100)
        self.assertEqual([entry["action"].get("verb") for entry in sdr.manifest["action_log"]], ["capture"])
        preview = sdr.manifest["admission"]["coercions_preview"]
        self.assertTrue(any(p["coercion"]["key"] == "radio.rx.s0.sample_rate_hz" and p["coercion"]["requested"] == 19.5e6 and p["coercion"]["applied"] == 20e6 for p in preview), preview)

    def test_ea_16_a_grid_rate_written_in_python_reaches_the_server_exactly(self) -> None:
        # 200e6 / 14 is on the x3xx grid; its 17-digit JSON text must parse to the same double, or the server reads it one ulp low and coerces it.
        rate = 200e6 / 14
        with ezsdr.connect(rx={0: ezsdr.Stream(0, sample_rate=rate)}, tx={}, runs_dir=self.runs) as sdr:
            self.assertEqual(sdr.rx.sample_rate, rate)
        preview = sdr.manifest["admission"]["coercions_preview"]
        self.assertEqual([p for p in preview if p["coercion"]["key"] == "radio.rx.s0.sample_rate_hz"], [], "a rate on the grid is not coerced")

    def test_ea_16_a_rate_one_ulp_off_a_grid_point_is_that_grid_point(self) -> None:
        # RM-8: a rate computed in Python, 1/(11/200e6), is one ulp off 200e6/11 and is that grid rate: nothing is coerced, and the Manifest's Spec still holds what was written (so no client rounding made it pass).
        rate = 1 / (11 / 200e6)
        self.assertNotEqual(rate, 200e6 / 11)
        with ezsdr.connect(rx={0: ezsdr.Stream(0, sample_rate=rate)}, tx={}, runs_dir=self.runs) as sdr:
            self.assertEqual(sdr.rx.sample_rate, 200e6 / 11)
        manifest = sdr.manifest
        self.assertEqual([p for p in manifest["admission"]["coercions_preview"] if p["coercion"]["key"] == "radio.rx.s0.sample_rate_hz"], [])
        self.assertEqual(manifest["spec"]["body"]["resources"]["radio"]["requires"]["radio.rx.s0.sample_rate_hz"]["value"], rate)

    def test_ea_16_connect_refuses_the_duplex_antenna_conflict(self) -> None:
        # RM-31: a transmit channel in a stream and its board's receive antenna on TX/RX.
        with self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(rx={0: ezsdr.Stream(0, antenna={0: "TX/RX"})}, tx={0: [0]}, runs_dir=self.runs)
        self.assertEqual(raised.exception.termination["kind"], "failed")
        self.assertEqual(raised.exception.termination["stage"], "validate")
        self.assertIn("RM-31", raised.exception.termination["reason"])
        with ezsdr.connect(rx={0: ezsdr.Stream(0, antenna={0: "TX/RX"})}, tx={}, runs_dir=self.runs) as sdr:
            self.assertEqual(sdr.rx_channels[0].antenna, "TX/RX")

    def test_ea_16_a_refused_connect_leaves_no_session(self) -> None:
        with self.assertRaises(ezsdr.ServerError) as raised:
            ezsdr.connect(rx={0: [7]}, runs_dir=self.runs)
        self.assertIn("no such channel c7", str(raised.exception))
        with ezsdr.connect(rx={0: [1]}, runs_dir=self.runs) as sdr:
            self.assertEqual(sdr.rx_streams[0].channels, [1], "the next connect is a new Session")

    def test_ea_16_connect_receive_only(self) -> None:
        with self.connect(tx={}) as sdr:
            self.assertEqual(sdr.tx_streams[0].channels, [])
            self.assertEqual(len(sdr.rx.capture(100)), 100)
            with self.assertRaises(ezsdr.Error):
                sdr.tx.repeat(ramp())

    def test_ea_16_close_after_the_server_exited(self) -> None:
        sdr = self.connect()
        sdr._connection._process.stdin.write(b"not json\n")
        sdr._connection._process.stdin.flush()
        sdr._connection._process.wait(timeout=30)
        manifest = sdr.close()
        self.assertEqual(manifest["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client_disconnect"}})
        self.assertEqual(Path(sdr.manifest_path), Path(sdr.dir) / "manifest.json")

    # -- EA-19

    def test_ea_19_the_examples_run(self) -> None:
        env = dict(os.environ, PYTHONPATH=str(PYTHON_DIR), PYTHONDONTWRITEBYTECODE="1")
        for example in ("minimal.py", "sweep.py"):
            done = subprocess.run(
                [sys.executable, str(PYTHON_DIR / "examples" / example)],
                cwd=self.runs, env=env, capture_output=True, text=True, timeout=300,
            )
            self.assertEqual(done.returncode, 0, f"{example}: {done.stderr}")

    # -- note 47 stage 3: receive values on a stopped stream (RM-21, EA-16)

    def retune_session(self, **rx_streams: object) -> ezsdr.Session:
        """A loopback whose transmitter radiates at 2.45 GHz and whose receiver is tuned to 2 GHz at connect (CH-4: it hears nothing)."""
        rx = rx_streams.pop("rx", {0: ezsdr.Stream(0, frequency={0: 2.0e9})})
        return self.connect(rx=rx, tx={0: ezsdr.Stream([0], frequency={0: 2.45e9})})

    def test_ea_16_rx_start_retunes_a_stopped_stream(self) -> None:
        x = ramp()
        with self.retune_session() as sdr:
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            np.testing.assert_allclose(sdr.rx.capture(1000), 0, atol=1e-9)
            sdr.rx.stop()
            sdr.rx.start(frequency={0: 2.45e9})
            y = sdr.rx.capture(1000)
            self.assertEqual(sdr.rx_channels[0].frequency, 2.45e9)
        # The start returned when the stream received: the settling head of its rate is over (MR-35), and the repeat is heard from sample 0.
        rotation(y, x)
        kinds = [(entry["action"]["kind"], entry["action"].get("key") or entry["action"].get("verb")) for entry in sdr.manifest["action_log"] if str(entry["action"].get("verb")) not in ("capture", "cancel")]
        self.assertEqual(kinds[-3:], [("stop", None), ("set_parameter", "radio.rx.c0.frequency_hz"), ("vocabulary", "start_rx")])

    def test_ea_16_a_value_for_a_streaming_stream_is_rejected_and_the_old_value_reads_back(self) -> None:
        # S2 and KC-27: the Kernel admits the value and the Provider refuses it; the exception carries its event, matched by the Action's id; the
        # refused value is not kept, so the earlier one reads back and a later start uses it.
        x = ramp()
        with self.retune_session() as sdr:
            sdr.tx.repeat(x)
            sdr.sleep(0.01)
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx_channels[0].frequency = 2.45e9
            entry, event = raised.exception.entry, raised.exception.event
            self.assertEqual(event["kind"], "radio.COMMAND_REJECTED")
            self.assertIn(event["payload"]["action"], entry["outcome"]["dispatched"])
            self.assertIn("streaming", str(raised.exception))
            self.assertEqual(sdr.rx_channels[0].frequency, 2.0e9, "the refused value is not kept (KC-27)")
            sdr.rx.stop()
            sdr.rx.start()
            np.testing.assert_allclose(sdr.rx.capture(1000), 0, atol=1e-9)  # the stream uses 2 GHz: the refused value was not kept
        self.assertEqual(sdr.manifest["action_log"][-4]["action"]["kind"], "set_parameter")
        self.assertEqual(sdr.manifest["action_log"][-4], entry)

    def test_ea_16_a_raw_submit_does_not_raise_for_a_provider_refusal(self) -> None:
        with self.retune_session() as sdr:
            entry = sdr.submit({"kind": "set_parameter", "target": ezsdr.Target.resource("radio"), "key": "radio.rx.c0.frequency_hz", "value": 2.45e9})
            self.assertEqual(entry["outcome"]["kind"], "admitted")
            self.assertEqual(sdr.events(0)[-1]["kind"], "radio.COMMAND_REJECTED")
            self.assertEqual(sdr.rx_channels[0].frequency, 2.0e9, "submit raises nothing and the refused value is still not kept")
            sdr.rx.stop()
            with self.assertRaises(ezsdr.Rejected):  # a radio refuses a value with a time
                sdr.set("radio", "radio.rx.c0.frequency_hz", 2.45e9, at=sdr.now)
            self.assertEqual(sdr.rx_channels[0].frequency, 2.0e9)

    def test_ea_16_start_stops_on_a_provider_refusal_of_an_admitted_value(self) -> None:
        # The Kernel admits the first value, the Provider refuses it (the stream streams): no second value and no start_rx are sent.
        stream = ezsdr.Stream([0, 1], frequency={0: 2.0e9, 1: 2.0e9})
        with self.retune_session(rx={0: stream}) as sdr:
            before = len(sdr.manifest["action_log"]) if sdr.manifest else 0
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start(frequency={0: 2.1e9, 1: 2.2e9})
            self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
            first = raised.exception.entry
            self.assertIn(raised.exception.event["payload"]["action"], first["outcome"]["dispatched"])
            with self.assertRaises(ezsdr.Rejected):
                sdr.rx.start(frequency={0: 2.1e9}, gain={0: 3.0})
            self.assertEqual((sdr.rx_channels[0].frequency, sdr.rx_channels[1].frequency), (2.0e9, 2.0e9), "the refused value is not kept and the second was never sent")
            refusals = [e for e in sdr.events(0) if e["kind"] == "radio.COMMAND_REJECTED"]
            self.assertEqual(len(refusals), 2)
        log = [entry["action"] for entry in sdr.manifest["action_log"]]
        self.assertEqual([a["kind"] for a in log], ["set_parameter", "set_parameter"], log)
        self.assertEqual([a["key"] for a in log], ["radio.rx.c0.frequency_hz"] * 2, "no gain, no second channel and no start_rx")

    def test_ea_16_a_refused_value_stops_the_start_and_puts_back_the_ones_already_taken(self) -> None:
        # D20: the Kernel refuses the second value (beyond the board's range) at admission; the first, already taken, is put back.
        stream = ezsdr.Stream([0, 1], frequency={0: 2.0e9, 1: 2.0e9})
        x = ramp()
        with self.retune_session(rx={0: stream}) as sdr:
            sdr.tx.repeat(x)
            sdr.rx.stop()
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.rx.start(frequency={0: 2.45e9, 1: 9.0e12})
            self.assertEqual(raised.exception.violations[0]["key"], "radio.rx.c1.frequency_hz")
            self.assertEqual((sdr.rx_channels[0].frequency, sdr.rx_channels[1].frequency), (2.0e9, 2.0e9), "a refused call changes nothing")
            sdr.sleep(0.1)
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(1000, timeout=0.2)
            sdr.rx.start(frequency={0: 2.45e9})
            y = sdr.rx.capture(1000)
        # The timed-out request was cancelled, so this capture is the first after the start: MR-35's 24 exact zeros, then the repeat heard on its own samples.
        y0 = y[0] if y.ndim == 2 else y
        rotation(y0, x)
        log = [(entry["action"]["kind"], entry["outcome"]["kind"]) for entry in sdr.manifest["action_log"] if str(entry["action"].get("verb")) not in ("capture", "cancel")]
        self.assertEqual(
            log[-6:],
            [("stop", "admitted"), ("set_parameter", "admitted"), ("set_parameter", "rejected"), ("set_parameter", "admitted"), ("set_parameter", "admitted"), ("vocabulary", "admitted")],
            "the first value, the refused one, the value put back, then the corrected start",
        )

    def test_ea_16_a_refused_start_or_repeat_puts_the_values_back(self) -> None:
        # D20: the values are taken and what follows them is refused.
        with self.retune_session() as sdr:
            sdr.rx.stop()
            with self.assertRaises(ezsdr.Rejected):
                sdr.rx.start(at={"domain": {"node": 0, "local": 99}, "ticks": 0}, frequency={0: 2.45e9}, gain={0: 3.0})
            with self.assertRaises(ezsdr.Rejected):
                sdr.tx.repeat(ramp(), frequency={0: 2.1e9}, antenna={0: "none"})
            with self.assertRaises(ezsdr.Error):  # ticks that are no number: found by the server, after the values were sent
                sdr.tx.repeat(ramp(), at={**sdr.now, "ticks": "x"}, frequency={0: 2.1e9}, gain={0: 3.0})
            self.assertEqual((sdr.rx_channels[0].frequency, sdr.rx_channels[0].gain, sdr.tx_channels[0].frequency), (2.0e9, 0.0, 2.45e9))

    def test_ea_16_a_set_back_that_is_refused_hides_neither_the_first_refusal_nor_the_other_values(self) -> None:
        with self.retune_session() as sdr:
            sdr.rx.stop()
            sent, real = [], sdr._set

            def failing(radio, key, value):
                sent.append((key, value))
                if (key, value) == ("radio.rx.c0.gain_db", 0.0):
                    sdr._raised.add(99)  # as `_checked` and `_call` would
                    sdr._ended_raised = True
                    raise ezsdr.Rejected({"outcome": {"kind": "rejected", "violations": []}, "action": {}})
                return real(radio, key, value)

            with unittest.mock.patch.object(ezsdr.session.Session, "_set", side_effect=failing):
                with self.assertRaises(ezsdr.Rejected) as raised:
                    sdr.rx.start(frequency={0: 2.45e9}, gain={0: 3.0}, antenna={0: "none"})
            self.assertIn("antenna", str(raised.exception.entry))
            self.assertEqual([key.rsplit(".", 1)[1] for key, _ in sent], ["frequency_hz", "gain_db", "antenna", "gain_db", "frequency_hz"], "set back in the reverse order")
            self.assertEqual(sdr.rx_channels[0].frequency, 2.0e9)
            self.assertEqual((sdr._raised & {99}, sdr._ended_raised), (set(), False), "what the set-back swallowed stays to be told")

    def test_ea_16_a_value_set_while_finite_segments_run_and_wait_is_for_the_next_start(self) -> None:
        x = ramp()
        with self.retune_session() as sdr:
            sdr.tx.repeat(x)
            sdr.rx.stop()
            sdr.rx.start(samples=200_000, frequency={0: 2.45e9})
            sdr.rx.start(samples=200_000, wait=False)
            sdr.rx_channels[0].frequency = 2.0e9
            self.assertEqual(sdr.rx_channels[0].frequency, 2.0e9)
            sdr.sleep(0.25)  # past the running segment, into the waiting one
            self.assertGreater(np.abs(sdr.rx.capture(1000)).max(), 0.1, "the segment already queued keeps the value it was started with")

    def test_ea_16_a_refusal_that_ends_the_run_raises_run_ended(self) -> None:
        with ezsdr.connect(rx={0: [0]}, tx={}, runs_dir=self.runs, session_spec={"version": 1, "policies": {"failure": {"radio.COMMAND_REJECTED": "stop"}}}) as sdr:
            with self.assertRaises(ezsdr.RunEnded):
                sdr.rx.start(gain={0: 3.0})  # the stream streams
        with ezsdr.connect(rx={0: [0]}, tx={}, runs_dir=self.runs, session_spec={"version": 1, "policies": {"failure": {"radio.COMMAND_REJECTED": "stop"}}}) as sdr:
            with self.assertRaises(ezsdr.RunEnded):
                sdr.submit({"kind": "set_parameter", "target": ezsdr.Target.resource("radio"), "key": "radio.rx.c0.gain_db", "value": 3.0})

    def test_ea_16_the_channel_setters_send_one_update_on_a_stopped_stream(self) -> None:
        with self.retune_session() as sdr:
            sdr.rx.stop()
            sdr.rx_channels[0].frequency = 2.3e9
            sdr.rx_channels[0].gain = 6.0
            sdr.rx_channels[0].antenna = "RX2"  # TX/RX would meet RM-31's duplex rule beside the transmit stream
            self.assertEqual((sdr.rx_channels[0].frequency, sdr.rx_channels[0].gain, sdr.rx_channels[0].antenna), (2.3e9, 6.0, "RX2"))
        self.assertEqual([entry["action"]["key"] for entry in sdr.manifest["action_log"][-3:]], ["radio.rx.c0.frequency_hz", "radio.rx.c0.gain_db", "radio.rx.c0.antenna"])

    def test_ea_16_a_rate_cannot_change_before_the_bench_confirms_it(self) -> None:
        with self.retune_session() as sdr:
            sdr.rx.stop()
            sent = len(sdr.manifest["action_log"]) if sdr.manifest else 0
            with self.assertRaises(TypeError):
                sdr.rx.start(sample_rate=1e6)
            with self.assertRaises(AttributeError) as refused:
                sdr.rx.sample_rate = 1e6
            self.assertIn("held-open streamer", str(refused.exception))
            with self.assertRaises(ezsdr.Rejected) as raw:
                sdr.set("radio", "radio.rx.s0.sample_rate_hz", 1e6)
            self.assertTrue(any(v["check"] == "ezsdr.update_class" for v in raw.exception.violations))
        self.assertEqual([entry["action"]["kind"] for entry in sdr.manifest["action_log"]], ["stop", "set_parameter"], "the client refusals sent nothing")

    def test_ea_16_start_inside_aligned_gives_the_start_the_block_s_instant_and_the_values_none(self) -> None:
        with self.retune_session() as sdr:
            sdr.rx.stop()
            at = sdr.after(0.2)
            with sdr.aligned(at):
                sdr.rx.start(frequency={0: 2.45e9})
        log = sdr.manifest["action_log"]
        self.assertIsNone(log[-2]["action"].get("at"), "a staged value takes no instant (RM-21)")
        self.assertEqual(log[-1]["action"]["at"], at)

    def test_ea_16_a_scheduled_receive_value_is_refused_by_the_provider(self) -> None:
        # Values change through Session actions only: a Spec's scheduled one carries an instant, which RM-21 refuses at run time.
        with self.retune_session() as sdr:
            entry, refused = sdr._submit({"kind": "set_parameter", "target": ezsdr.Target.resource("radio"), "key": "radio.rx.c0.frequency_hz", "value": 2.1e9})
            self.assertEqual(entry["outcome"]["kind"], "admitted")
            self.assertEqual(len(refused), 1)


class ClientSays(unittest.TestCase):
    """What was asked and not done is an exception; a setting that is accepted takes effect (EA-16, EA-17)."""

    def setUp(self) -> None:
        self.runs = tempfile.mkdtemp(prefix="ezsdr-says-")
        self.addCleanup(shutil.rmtree, self.runs, True)

    def connect(self, profile: dict = None, **kwargs: object) -> ezsdr.Session:
        kwargs.setdefault("rx", {0: 0})
        return ezsdr.connect(profile, runs_dir=self.runs, **kwargs)

    def refusal(self, call: object, exception: type = ezsdr.Error) -> str:
        with self.assertRaises(exception) as raised:
            call()
        return str(raised.exception)

    def test_ea_16_channels_out_of_order_are_refused(self) -> None:
        for direction, index in (("rx", "y[[1, 0]]"), ("tx", "x[[1, 0]]")):
            with self.subTest(direction):
                text = self.refusal(lambda: ezsdr.connect(runs_dir=self.runs, **{direction: {0: [1, 0]}}), ezsdr.ServerError)
                self.assertIn("lists its channels as [1, 0]", text)
                self.assertIn("write [0, 1]", text)
                self.assertIn(index, text)
        self.assertEqual(os.listdir(self.runs), [], "refused before a Session directory is made")

    def test_ea_17_a_list_gives_rows_and_a_bare_channel_gives_one(self) -> None:
        x = ramp()
        for rx, shape in (({0: [0]}, (1, 100)), ({0: 0}, (100,)), ({"m": 0}, (100,)), ({0: ezsdr.Stream(0)}, (100,))):
            with self.subTest(rx=rx):
                with self.connect(rx=rx, tx={0: 0}) as sdr:
                    sdr.tx.repeat(x)
                    self.assertEqual(sdr.rx.capture(100).shape, shape)
                    handle = sdr.rx.request(100)
                    (piece,) = sdr.rx.pieces(handle)
                    self.assertEqual(piece.samples.shape, shape)
                    sdr.rx.capture(100, keep=True)
                    artifact = [e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN][-1]["payload"]["artifact"]
                    self.assertEqual(sdr.pieces(artifact)[0].samples.shape, shape)
        with self.connect(tx={0: [0]}) as sdr:
            sdr.tx.repeat(x[None])  # one row and a 1-D waveform are both accepted for a stream of one channel

    def test_ea_16_names_of_another_radio_connect_and_give_their_shape(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        first = profile["bindings"]["radio"]
        first["selector"]["rx"] = ["0:A:ubx:0#a", "0:B:ubx:0#b"]
        second = copy.deepcopy(first)
        second["selector"]["rx"] = ["0:A:ubx:0#c", "0:B:ubx:0#d"]
        second["selector"].update(id="second", tx=["0:A:ubx:0"])
        profile["bindings"]["radio2"] = second
        profile["bindings"]["rec2"] = copy.deepcopy(profile["bindings"]["rec"])
        link = copy.deepcopy(profile["placements"]["links"][0])
        profile["bindings"]["rec2"]["feed"]["port"]["component"] = link["from"]["component"] = "radio2"
        link["to"]["component"] = "rec2"
        profile["placements"]["links"].append(link)
        profile["environment"]["sim.channel"]["couplings"] = []
        for rx, shape in (({0: ["c", "d"]}, (2, 100)), ({0: "d"}, (100,)), ({"m": "c"}, (100,))):
            with self.subTest(rx=rx):
                with self.connect(profile, rx=rx) as sdr:
                    stream = sdr.radio("radio2").rx_streams[0]
                    (piece,) = stream.pieces(stream.request(100), 1.0)
                    self.assertEqual(piece.samples.shape, shape)
        # A profile whose only radio is not called "radio".
        renamed = json.loads(json.dumps(profile).replace('"component": "radio"', '"component": "sdr0"'))
        renamed["bindings"]["sdr0"] = renamed["bindings"].pop("radio")
        del renamed["bindings"]["radio2"], renamed["bindings"]["rec2"], renamed["placements"]["links"][1]
        with self.connect(renamed, rx={0: "a"}) as sdr:
            self.assertEqual(sdr.rx.capture(100).shape, (100,))

    def test_ea_16_wait_for_does_not_read_again_what_it_has_passed(self) -> None:
        written, rejected = ezsdr.session.CAPTURE_WRITTEN, ezsdr.session.REQUEST_REJECTED
        with self.connect() as sdr:
            for _ in range(20):
                sdr.rx.request(10)
            sdr.sleep(0.01)
            with unittest.mock.patch.object(sdr, "_call", wraps=sdr._call) as call:
                for _ in range(20):
                    self.assertEqual(sdr.wait_for([written, rejected], 0.01)["kind"], written)
                self.assertIsNone(sdr.wait_for([written, rejected], 0.001))
            self.assertEqual([c.args[0]["op"] for c in call.call_args_list].count("wait_for"), 21)

    def test_ea_13_a_memory_capture_belongs_to_its_run(self) -> None:
        with self.connect() as first:
            first.rx.request(100)
            old = first.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
        with self.connect() as second:
            second.rx.request(100)
            own = second.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            self.assertEqual(self.refusal(lambda: second.read(old), ezsdr.ServerError).split(":")[0], "not_found")
            self.assertEqual(len(second.read(own["uri"])), own["size_bytes"], "and a plain URI string still reads")

    def test_ea_17_a_timed_out_pieces_raises(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                sdr.rx.pieces(sdr.rx.request(10_000_000), 0.05)
            (piece,) = sdr.pieces(raised.exception.artifact)
            self.assertGreater(len(piece.samples), 0)

    def test_ea_16_an_assignment_without_effect_raises(self) -> None:
        with self.connect(tx={0: 0}) as sdr:
            radio = sdr.radio()
            for target, name, where in (
                (sdr, "gain", "sdr.rx_channels[0].gain"), (radio, "freq", "sdr.rx_channels[0].frequency"), (sdr.rx, "gain_db", "rx_channels[0].gain"),
                (sdr.rx, "rate", "sample_rate=..."), (sdr.tx, "frequency", "tx_channels[0].frequency"), (sdr.rx_channels[0], "gian", "cannot be assigned"),
                (sdr.rx_channels, "gain", "sdr.rx_channels[0].gain"), (sdr.rx_streams, "sample_rate", "sample_rate=..."), (radio, "rx_channels", "cannot be assigned"),
                (sdr, "profile", "cannot be assigned"), (sdr, "start_instant", "cannot be assigned"), (sdr.output("rec"), "name", "cannot be assigned"),
                (sdr.rx_channels[0], "gain_db", "use .gain"), (sdr.rx.request(1), "n", "cannot be assigned"),
                (sdr.rx_channels[0], "sample_rate", "stream's"), (sdr.output("rec"), "gain", "nothing to set"), (sdr, "now", "cannot be assigned"),
            ):
                with self.subTest(target=type(target).__name__, name=name):
                    self.assertIn(where, self.refusal(lambda: setattr(target, name, 1), AttributeError))
            sdr.rx.stop()
            sdr.rx_channels[0].gain = 1  # a name that exists is assigned as before
        self.assertEqual([e["action"]["kind"] for e in sdr.manifest["action_log"]], ["vocabulary", "stop", "set_parameter"])

    def test_ea_16_a_sample_count_is_a_whole_number(self) -> None:
        with self.connect() as sdr:
            for bad in (1000.7, True, "1000", float("nan")):
                for call in (sdr.rx.capture, sdr.rx.request, lambda n: sdr.rx.start(samples=n)):
                    with self.subTest(n=bad):
                        self.assertIn("whole number", self.refusal(lambda: call(bad)))
            self.assertEqual(sdr.rx.capture(1e3).shape, (1000,))
            self.assertEqual(sdr.rx.capture(np.int64(10)).shape, (10,))
        self.assertEqual(len(sdr.manifest["action_log"]), 2, "a refused count sends nothing")

    def test_ea_16_wait_for_takes_a_list_of_registered_kinds_and_skips_no_event(self) -> None:
        written, rejected = ezsdr.session.CAPTURE_WRITTEN, ezsdr.session.REQUEST_REJECTED
        with self.connect() as sdr:
            self.assertIn(f"wait_for([{written!r}]", self.refusal(lambda: sdr.wait_for(written, 0.01)))
            self.assertIn("no event kind", self.refusal(lambda: sdr.wait_for(["sink.CAPTURE_WRITEN"], 0.01)))
            sdr.rx.request(10)
            sdr.sleep(0.01)  # the capture is written before the refusal
            sdr.rx.request(0)
            sdr.sleep(0.01)
            self.assertEqual(sdr.wait_for([rejected], 0.01)["kind"], rejected)
            self.assertEqual(sdr.wait_for([written, rejected], 0.01)["kind"], written, "the earlier event of the other kind is still to return")
            self.assertIsNone(sdr.wait_for([written, rejected], 0.01))

    def test_ea_16_stop_and_set_are_refused_inside_aligned(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            with sdr.aligned(sdr.after(0.1)):
                for call in (sdr.stop, sdr.rx.stop, lambda: sdr.set("radio", "radio.rx.c0.gain_db", 1), lambda: setattr(sdr.rx_channels[0], "gain", 1)):
                    self.assertIn("refused inside aligned", self.refusal(call))
                sdr.rx.start(gain={0: 1})  # a value `start` sends before it is not a `set` of the caller's
        self.assertEqual([e["action"]["kind"] for e in sdr.manifest["action_log"]], ["stop", "set_parameter", "vocabulary"])

    def test_ea_10_a_refused_connect_says_why(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["environment"]["radio.rf_envelope"] = {"allowed_bands": [{"lo_hz": 2.4e9, "hi_hz": 2.48e9}], "max_gain_db": 0.0, "tx_enabled": [True, False]}
        text = self.refusal(lambda: ezsdr.connect(profile, runs_dir=self.runs, rx={0: 0}, tx={0: ezsdr.Stream(0, frequency={0: 2.49e9})}), ezsdr.RunEnded)
        self.assertRegex(text, "the connection was refused: .*2490000000")

    def test_ea_16_a_call_after_ctrl_c_says_so(self) -> None:
        sdr = self.connect()
        process = sdr._connection._process
        real, process.stdout = process.stdout, _Interrupting(process.stdout, "readline")
        with self.assertRaises(KeyboardInterrupt):
            sdr.sleep(0.01)
        process.stdout = real
        self.assertIn("the connection ended when a call was interrupted (Ctrl-C); connect or run again", self.refusal(lambda: sdr.sleep(0.01), ezsdr.ProtocolError))
        sdr.close()


class ConnectRequests(unittest.TestCase):
    """What ``connect`` sends and what it refuses before sending anything, over a mocked
    connection (EA-10, EA-16)."""

    ROOT = {"node": 0, "local": 1}

    def frame(self, **kwargs: object) -> dict:
        """The request ``connect`` makes for ``kwargs``, with the connection mocked."""
        at = {"domain": self.ROOT, "ticks": 0}
        connected = {"run": "test", "dir": "", "profile": {"bindings": {}}, "start_instant": at, "now": at, "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}}
        # The stream names the call writes, under the radio it writes them to: the numbers a server would give them.
        target = kwargs.get("radio") or "radio"
        connected["streams"] = {target: {direction: {key: n for n, key in enumerate(k for k in (kwargs.get(direction) or {}) if isinstance(k, str))} for direction in ("rx", "tx")}}
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = (connected, b"")
            connection.return_value.abandoned = False
            ezsdr.connect(**kwargs)
            connection.return_value.call.assert_called_once()
            return connection.return_value.call.call_args.args[0]

    def refused(self, **kwargs: object) -> str:
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            with self.assertRaises(ezsdr.Error) as raised:
                ezsdr.connect(**kwargs)
            connection.assert_not_called()  # not even the server was started
        return str(raised.exception)

    def test_ea_16_connect_sends_nothing_without_streams(self) -> None:
        self.assertEqual(self.frame(), {"op": "connect"})

    def test_ea_16_connect_sends_every_direction_it_was_given(self) -> None:
        # `{}` is sent as an empty list, not dropped: a direction that was written is a direction.
        self.assertEqual(self.frame(rx={})["initial"], {"radio": {"rx": [], "tx": []}})
        self.assertEqual(self.frame(tx={})["initial"], {"radio": {"rx": [], "tx": []}})
        stream = ezsdr.Stream([0, 1], sample_rate=20e6, frequency={0: 2.45e9, 1: 2.46e9}, gain={0: 10}, antenna={1: "RX2"})
        frame = self.frame(rx={0: stream, "aux": [2]}, tx={1: [0]})
        self.assertEqual(frame["initial"]["radio"]["rx"], [
            {"number": 0, "channels": [0, 1], "sample_rate": 20e6, "frequency": {"0": 2.45e9, "1": 2.46e9}, "gain": {"0": 10.0}, "antenna": {"1": "RX2"}},
            {"name": "aux", "channels": [2]},
        ])
        self.assertEqual(frame["initial"]["radio"]["tx"], [{"number": 1, "channels": [0]}])

    def test_ea_16_a_name_is_the_same_rule_as_the_servers(self) -> None:
        # Full-width digits are not the digits 0-9, so `"１２"` is a name (the server's rule, EA-10a).
        self.assertEqual(self.frame(rx={"\uff11\uff12": [0]})["initial"]["radio"]["rx"], [{"name": "\uff11\uff12", "channels": [0]}])

    def test_ea_16_connect_radio_names_the_target(self) -> None:
        self.assertEqual(list(self.frame(rx={0: 0}, radio="second")["initial"]), ["second"])
        self.assertEqual(list(self.frame(rx={0: 0})["initial"]), ["radio"])

    def test_ea_16_connect_refuses_a_bad_map_before_any_request(self) -> None:
        cases = {
            "a channel in two streams": ({"rx": {0: [0], 1: [0]}}, "c0 is in two places"),
            "a channel twice": ({"rx": {0: [1, 1]}}, "c1 is in two places"),
            "a bool channel": ({"rx": {0: [True]}}, "non-negative integer"),
            "a float channel": ({"rx": {0: [0.0]}}, "non-negative integer"),
            "a negative channel": ({"tx": {0: [-1]}}, "non-negative integer"),
            "a channel name that is no name": ({"rx": {0: ["a b"]}}, "'a b' is not a channel name"),
            "a digit-only channel name": ({"rx": {0: ["12"]}}, "'12' is not a channel name"),
            "a channel name twice": ({"rx": {0: ["loop-rx", "loop-rx"]}}, "'loop-rx' is in two places"),
            "a channel name in two streams": ({"rx": {0: ["loop-rx"], 1: ["loop-rx"]}}, "'loop-rx' is in two places"),
            "a negative stream": ({"rx": {-1: [0]}}, "non-negative integer"),
            "a bool stream": ({"rx": {True: [0]}}, "non-negative integer"),
            "an empty name": ({"rx": {"": [0]}}, "is not a stream name"),
            "a digit-only name": ({"rx": {"3": [0]}}, "is not a stream name"),
            "a name with a colon": ({"rx": {"a:b": [0]}}, "is not a stream name"),
            "a name with a hash": ({"rx": {"a#b": [0]}}, "is not a stream name"),
            "a name with a space": ({"rx": {"a b": [0]}}, "is not a stream name"),
            "a name with a tab": ({"rx": {"a\tb": [0]}}, "is not a stream name"),
            "a name with a file separator": ({"rx": {"\x1c": [0]}}, "is not a stream name"),
            "a name of an ideographic space": ({"rx": {"\u3000": [0]}}, "is not a stream name"),
            "a name with a next-line control": ({"rx": {"a\x85": [0]}}, "is not a stream name"),
            "a name with DEL": ({"rx": {"a\x7f": [0]}}, "is not a stream name"),
            "a name of the ten digits": ({"rx": {"0123456789": [0]}}, "is not a stream name"),
            "a radio that is empty": ({"rx": {0: [0]}, "radio": ""}, "non-empty string"),
            "a radio that is not text": ({"rx": {0: [0]}, "radio": 3}, "non-empty string"),
            "a radio with no stream to set up": ({"radio": "second"}, "none was given"),
            "one name in both directions": ({"rx": {"main": [0]}, "tx": {"main": [0]}}, "used twice"),
            "a stream that is a float": ({"rx": {0: 3.0}}, "a channel or a list"),
            "channels that are a digit-only string": ({"rx": {0: "01"}}, "is not a channel name"),
            "a direction that is a list": ({"rx": [0]}, "dict"),
            "a value outside the stream": ({"rx": {0: ezsdr.Stream([0], gain={1: 5})}}, "not a channel of rx stream 0"),
            "a value keyed by a name no channel of the stream is": ({"rx": {0: ezsdr.Stream(["x"], gain={"y": 5})}}, "names 'y', which is not a channel of rx stream 0"),
            "a value keyed by a bad name": ({"rx": {0: ezsdr.Stream(["x"], gain={"a b": 5})}}, "'a b' is not a channel name"),
            "a bool value key": ({"rx": {0: ezsdr.Stream(["x"], gain={True: 5})}}, "non-negative integer"),
            "a bool frequency": ({"rx": {0: ezsdr.Stream([0], frequency={0: True})}}, "finite number"),
            "a NaN rate": ({"rx": {0: ezsdr.Stream([0], sample_rate=float("nan"))}}, "finite number"),
            "an infinite gain": ({"tx": {0: ezsdr.Stream([0], gain={0: float("inf")})}}, "finite number"),
            "a string frequency": ({"rx": {0: ezsdr.Stream([0], frequency={0: "2.4e9"})}}, "finite number"),
            "an antenna that is not text": ({"rx": {0: ezsdr.Stream([0], antenna={0: 1})}}, "must be a string"),
            "frequencies that are a list": ({"rx": {0: ezsdr.Stream([0], frequency=[1.0])}}, "dict keyed by channel"),
        }
        for what, (streams, message) in cases.items():
            with self.subTest(what):
                self.assertIn(message, self.refused(**streams))

    def test_ea_16_connect_takes_channel_names(self) -> None:
        # A `str` is a name and an `int` a number, anywhere a channel is written (RM-28, EA-16).
        stream = ezsdr.Stream([0, "loop-rx"], gain={"loop-rx": 5, 0: 6}, antenna={"loop-rx": "RX2"})
        frame = self.frame(rx={"main": stream}, tx={0: ["loop-tx"]})
        self.assertEqual(frame["initial"]["radio"]["rx"], [{"name": "main", "channels": [0, "loop-rx"], "gain": {"loop-rx": 5.0, "0": 6.0}, "antenna": {"loop-rx": "RX2"}}])
        self.assertEqual(frame["initial"]["radio"]["tx"], [{"number": 0, "channels": ["loop-tx"]}])

    def test_ea_16_connect_leaves_a_mixed_reference_to_the_server(self) -> None:
        # Whether a number and a name are one channel only the selector says, so neither is refused here.
        for stream in (ezsdr.Stream([0], gain={"loop-rx": 5}), ezsdr.Stream(["loop-rx"], gain={0: 5}), ezsdr.Stream([0, "loop-rx"], gain={"loop-rx": 5, 0: 6})):
            with self.subTest(stream=stream):
                self.assertEqual(len(self.frame(rx={0: stream})["initial"]["radio"]["rx"]), 1)

    def test_ea_16_the_name_rule_matches_the_server(self) -> None:
        # One case list for the Rust parser, the server and this client (crates/ezsdr-radio/tests/fixtures/names.json).
        cases = json.loads((Path(__file__).resolve().parents[2] / "crates/ezsdr-radio/tests/fixtures/names.json").read_text())
        for name in cases["good"]:
            with self.subTest(good=name):
                self.assertEqual(self.frame(rx={0: [name]})["initial"]["radio"]["rx"][0]["channels"], [name])
                self.assertEqual(self.frame(rx={name: [0]})["initial"]["radio"]["rx"][0]["name"], name)
        for name in cases["bad"]:
            with self.subTest(bad=name):
                self.assertIn("is not a channel name", self.refused(rx={0: [name]}))
                self.assertIn("is not a stream name", self.refused(rx={name: [0]}))

    def test_ea_16_a_channel_is_reached_by_its_name(self) -> None:
        at = {"domain": self.ROOT, "ticks": 0}
        session = ezsdr.Session(Mock(), {
            "run": "test", "dir": "", "profile": {"bindings": {}}, "start_instant": at, "now": at, "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {},
            "channels": {"radio": {"rx": {"loop-rx": 0, "late": 2}, "tx": {"loop-tx": 1}}, "second": {"rx": {}, "tx": {}}},
        })
        effective = {f"radio.{d}.c{n}.stream": -1 for d in ("rx", "tx") for n in range(3)}
        session._call = Mock(return_value=({"effective": {"radio": effective, "second": {"radio.rx.c0.stream": -1}}}, b""))
        radio = session.radio("radio")
        self.assertEqual((radio.rx_channels["loop-rx"]._number, radio.rx_channels["late"]._number, radio.tx_channels["loop-tx"]._number), (0, 2, 1))
        self.assertEqual((radio.rx_channels["loop-rx"]._direction, radio.tx_channels["loop-tx"]._direction), ("rx", "tx"))
        self.assertEqual((radio.rx_channels[1]._number, len(radio.rx_channels), [c._number for c in radio.tx_channels]), (1, 3, [0, 1, 2]), "numbers, length and iteration are the list's")
        with self.assertRaises(KeyError) as raised:
            radio.rx_channels["nowhere"]
        self.assertIn("['late', 'loop-rx']", str(raised.exception))
        with self.assertRaises(KeyError):
            radio.rx_channels["loop-tx"]  # a transmit name is no receive channel
        with self.assertRaises(KeyError):
            radio.tx_channels["loop-rx"]
        self.assertEqual(session.radio("second").rx_channels._names, {}, "a radio that names nothing is reached by number only")

    def test_ea_16_a_name_is_looked_up_in_its_own_direction(self) -> None:
        session = ezsdr.Session(Mock(), {
            "run": "test", "dir": "", "profile": {"bindings": {}}, "start_instant": {"domain": self.ROOT, "ticks": 0}, "now": {"domain": self.ROOT, "ticks": 0},
            "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}, "streams": {"radio": {"rx": {"main": 1}, "tx": {"main": 0}}},
        })
        session._call = Mock(return_value=({"effective": {"radio": {
            "radio.rx.c0.stream": 0, "radio.rx.s0.sample_rate_hz": 1e6, "radio.rx.s1.sample_rate_hz": 1e6,
            "radio.tx.c0.stream": 0, "radio.tx.s0.sample_rate_hz": 1e6, "radio.tx.s1.sample_rate_hz": 1e6,
        }}}, b""))
        self.assertEqual((session.radio("radio").rx_streams["main"]._number, session.radio("radio").tx_streams["main"]._number), (1, 0))


class DurationRequests(unittest.TestCase):
    """Seconds as the package reads them, and the requests they become, over a mocked
    connection (EA-16; spec 20, VF-2)."""

    ROOT = {"node": 0, "local": 1}

    def session(self, reply: dict, rate: tuple = (1_000_000_000, 1), epoch: dict = None) -> ezsdr.Session:
        connection = Mock()
        connection.abandoned = False
        connection.call.return_value = (reply, b"")
        fed = {"feed": {"port": {"component": "radio", "port": "rx0"}, "policy": "drop_oldest", "capacity": 64}}
        at = {"domain": self.ROOT, "ticks": 0}
        connected = {
            "run": "test", "dir": "", "profile": {"bindings": {"radio": {}, "rec": fed}},
            "start_instant": at, "now": at, "root_rate": {"num": rate[0], "den": rate[1]}, "capture_memory_bytes": 1 << 30, "event_kinds": ["test.EVENT"], "effective": {},
        }
        if epoch is not None:
            connected["root_epoch"] = epoch
        return ezsdr.Session(connection, connected)

    def callers(self, sdr: ezsdr.Session, seconds: object) -> dict:
        handle = ezsdr.session.CaptureRequest("rec", 0, 1, {"outcome": {"kind": "admitted", "dispatched": [5]}}, sdr)
        rx = ezsdr.session.Rx(sdr, "radio", 0)
        return {
            "sleep": lambda: sdr.sleep(seconds),
            "wait_for": lambda: sdr.wait_for(["test.EVENT"], seconds),
            "result": lambda: rx.result(handle, seconds),
            "run": lambda: sdr.run({}, duration=seconds),
            "capture": lambda: rx.capture(1, timeout=seconds),
            "after": lambda: sdr.after(seconds),
        }

    def test_ea_16_durations_go_as_root_durations(self) -> None:
        # One exact reading and one rounding up, sent as ticks of the 1 GHz root (`run` as
        # nanoseconds); the last two cases are read under numpy's legacy printing, where `str`
        # would write 0.3 for the first.
        reply = {"now": {"domain": self.ROOT, "ticks": 0}, "index": None, "entry": {"outcome": {"kind": "admitted"}}, "manifest": {}, "path": "", "events": []}
        cases = [
            (0.0, 0, False), (1e-12, 1, False), (1e-9, 1, False), (1.0000000001e-9, 2, False),
            (0.0041, 4_100_000, False), (np.float64(0.0041), 4_100_000, False),
            (np.float32(0.001), 1_000_000, False), (np.float32(0.1), 100_000_000, False),
            (np.int64(2), 2_000_000_000, False), (Fraction(1, 3), 333_333_334, False),
            (Decimal("9223372036.854775807"), 2**63 - 1, False),
            (np.float64(0.1) + np.float64(0.2), 300_000_001, True),
            # Under legacy printing `repr(np.float64(0.1))` is 0.10000000000000001 on numpy 1
            # and 2 alike; its own shortest decimal is 0.1.
            (np.float64(0.1), 100_000_000, True),
        ]
        for seconds, expected, legacy in cases:
            for caller, field in [("sleep", "by"), ("wait_for", "within"), ("result", "within"), ("run", "duration_ns")]:
                with self.subTest(seconds=repr(seconds), caller=caller):
                    sdr = self.session(reply)
                    call = self.callers(sdr, seconds)[caller]
                    with np.printoptions(legacy="1.13" if legacy else False):
                        if caller == "result":
                            with self.assertRaises(ezsdr.CaptureTimeout):
                                call()
                        else:
                            call()
                    # A `result` that times out sends its `wait_for`, then the cancel and a read of the answers (EA-17); every other caller sends one request.
                    self.assertEqual(sdr._connection.call.call_count, 3 if caller == "result" else 1)
                    sent = sdr._connection.call.call_args_list[0].args[0][field]
                    self.assertEqual(sent, expected if caller == "run" else {"domain": self.ROOT, "ticks": expected})

    def test_ea_16_bad_seconds_fail_before_a_request(self) -> None:
        # A value of another type, a non-finite or negative duration, and one past its field
        # raise before anything is sent, `capture`'s timeout and `after` included.
        six = ["sleep", "wait_for", "result", "run", "capture", "after"]
        cases = [(value, TypeError, six) for value in ["1", True, np.bool_(True), np.timedelta64(1, "s")]]
        cases += [(None, TypeError, ["sleep", "wait_for", "after"])]
        cases += [(value, ValueError, six) for value in [float("nan"), float("inf"), -float("inf"), Decimal("NaN"), Decimal("-Infinity")]]
        cases += [(value, ValueError, six[:5]) for value in [-1.0, -1e-12, 1e308]]
        cases += [(Decimal("9223372036.854775808"), ValueError, ["sleep", "wait_for", "result", "capture"])]
        cases += [(Decimal("18446744073.709551616"), ValueError, ["run"])]
        for seconds, error, callers in cases:
            for caller in callers:
                with self.subTest(seconds=repr(seconds), caller=caller):
                    sdr = self.session({})
                    with self.assertRaises(error):
                        self.callers(sdr, seconds)[caller]()
                    sdr._connection.call.assert_not_called()

    def test_ea_16_after_reads_the_decimal(self) -> None:
        for seconds, ticks in [(0.0041, 4_100_000), (np.float64(0.0041), 4_100_000), (np.float32(0.0041), 4_100_000), (Decimal("0.0041"), 4_100_000), (-0.001, -1_000_000)]:
            with self.subTest(seconds=repr(seconds)):
                sdr = self.session({"now": {"domain": self.ROOT, "ticks": 0}})
                self.assertEqual(sdr.after(seconds), {"domain": self.ROOT, "ticks": ticks})

    def test_ea_16_sleep_reaches_after_on_any_root(self) -> None:
        # 5.42e-9 s of a 184.32 MHz root is one tick; through 6 ns it would be two (issue #40).
        sdr = self.session({"now": {"domain": self.ROOT, "ticks": 0}}, rate=(184_320_000, 1))
        sdr.sleep(5.42e-9)
        self.assertEqual(sdr._connection.call.call_args.args[0]["by"], {"domain": self.ROOT, "ticks": 1})
        self.assertEqual(sdr.after(5.42e-9), {"domain": self.ROOT, "ticks": 1})

    def test_ea_16_a_rational_root_rate_is_read_exactly(self) -> None:
        # A root of 10⁹/3 ticks per second: `num // den` loses a tick at 1 s, a float rate at 10⁷ s.
        for seconds, ticks in [(1, 333_333_334), (10_000_000, 3_333_333_333_333_334)]:
            with self.subTest(seconds=seconds):
                sdr = self.session({"now": {"domain": self.ROOT, "ticks": 0}}, rate=(1_000_000_000, 3))
                sdr.sleep(seconds)
                self.assertEqual(sdr._connection.call.call_args.args[0]["by"], {"domain": self.ROOT, "ticks": ticks})
                self.assertEqual(sdr.after(seconds), {"domain": self.ROOT, "ticks": ticks})

    def test_ea_16_next_at_counts_samples_at_a_fractional_rate(self) -> None:
        # 3 MS/s on a 1 GHz root: 1 000/3 ticks a sample, origin at tick 7. A start at tick 100
        # is sample 1; now + 50 ms is tick 50 010 000, first reached by sample 150 030. Periods
        # of 10 samples from sample 1 give sample 150 031, named by tick 7 + floor(150 031 · 1 000/3):
        # the recorder rounds a tick up to a sample, so one tick later would be sample 150 032.
        other = {"stream": {"node": 0, "path": "radio/rx/s0"}, "root_ticks_per_tick": {"num": 100, "den": 1},
                 "origin": {"domain": self.ROOT, "ticks": 0}, "ended_at": None}
        clock = {"stream": {"node": 0, "path": "radio/rx/s1"}, "root_ticks_per_tick": {"num": 1000, "den": 3},
                 "origin": {"domain": self.ROOT, "ticks": 7}, "ended_at": None}
        sdr = self.session({"now": {"domain": self.ROOT, "ticks": 10_000}, "sample_clocks": [clock, other]})
        rx = ezsdr.session.Rx(sdr, "radio", 1)
        at = rx.next_at({"domain": self.ROOT, "ticks": 100}, 10)
        self.assertEqual(at, {"domain": self.ROOT, "ticks": 50_010_340})
        # A clock that began after the start (a receive restart): its grid is counted back. The start is sample 0, and
        # now + 50 ms is first reached by sample 150 030, at tick 200 + 150 030 · 1 000/3.
        clock["origin"]["ticks"] = 200
        self.assertEqual(rx.next_at({"domain": self.ROOT, "ticks": 100}, 10), {"domain": self.ROOT, "ticks": 50_010_200})
        clock["origin"]["ticks"] = 2_000  # the start is sample -5, and now + 50 ms sample 150 024: sample 150 025
        self.assertEqual(rx.next_at({"domain": self.ROOT, "ticks": 100}, 10), {"domain": self.ROOT, "ticks": 50_010_333})
        clock["ended_at"] = {"domain": self.ROOT, "ticks": 9_000}
        with self.assertRaisesRegex(ezsdr.Error, "is stopped"):
            rx.next_at({"domain": self.ROOT, "ticks": 100}, 10)

    def test_ea_16_next_at_names_the_sample_the_recorder_starts_at(self) -> None:
        # The recorder starts at sample ceil((t - origin) / per) (HD-10): that must be a whole number
        # of periods from start's sample, at least `ahead` after now, at any rate and origin.
        start, period, ahead = 1_000_003, 7, 50_000_000
        for num, den in [(1000, 3), (1000, 7), (100, 1), (625, 3), (3, 2), (1, 1)]:
            for origin in (0, 1, 7, 999_999):
                for now in range(10_000, 10_040):
                    clock = {"stream": {"node": 0, "path": "radio/rx/s0"}, "root_ticks_per_tick": {"num": num, "den": den},
                             "origin": {"domain": self.ROOT, "ticks": origin}, "ended_at": None}
                    sdr = self.session({"now": {"domain": self.ROOT, "ticks": now}, "sample_clocks": [clock]})
                    ticks = ezsdr.session.Rx(sdr, "radio", 0).next_at({"domain": self.ROOT, "ticks": start}, period)["ticks"]
                    per = Fraction(num, den)
                    index, first = math.ceil((ticks - origin) / per), math.ceil((start - origin) / per)
                    self.assertEqual((index - first) % period, 0, (num, den, origin, now))
                    self.assertGreaterEqual(ticks, now + ahead)
                    self.assertLess(index - period, math.ceil((now + ahead - origin) / per), "the first such sample")

    def test_ea_16_next_at_refuses_a_sample_no_root_tick_names(self) -> None:
        # Two samples a tick: a tick selects only even samples, so an odd one is refused.
        clock = {"stream": {"node": 0, "path": "radio/rx/s0"}, "root_ticks_per_tick": {"num": 1, "den": 2},
                 "origin": {"domain": self.ROOT, "ticks": 0}, "ended_at": None}
        sdr = self.session({"now": {"domain": self.ROOT, "ticks": 1}, "sample_clocks": [clock]})
        rx = ezsdr.session.Rx(sdr, "radio", 0)
        self.assertEqual(rx.next_at({"domain": self.ROOT, "ticks": 0}, 2, 0), {"domain": self.ROOT, "ticks": 1})
        with self.assertRaises(ezsdr.Error):
            rx.next_at({"domain": self.ROOT, "ticks": 0}, 3, 0)

    def test_ea_16_next_at_ignores_a_component_clock(self) -> None:
        # A component's out-port SampleClock names a `port`, not a `stream` (TM-13a): next_at passes it by.
        port = {"port": {"component": "decim", "port": "out"}, "root_ticks_per_tick": {"num": 1, "den": 1},
                "origin": {"domain": self.ROOT, "ticks": 9_000}, "ended_at": None}
        clock = {"stream": {"node": 0, "path": "radio/rx/s1"}, "root_ticks_per_tick": {"num": 1000, "den": 3},
                 "origin": {"domain": self.ROOT, "ticks": 7}, "ended_at": None}
        sdr = self.session({"now": {"domain": self.ROOT, "ticks": 10_000}, "sample_clocks": [dict(port), clock, dict(port)]})
        rx = ezsdr.session.Rx(sdr, "radio", 1)
        self.assertEqual(rx.next_at({"domain": self.ROOT, "ticks": 100}, 10), {"domain": self.ROOT, "ticks": 50_010_340})

    def test_ea_16_collections_follow_effective_keys_without_selector(self) -> None:
        effective = {
            "radio.rx.c0.stream": 0,
            "radio.rx.c1.stream": 1,
            "radio.rx.s0.sample_rate_hz": 1e6,
            "radio.rx.s1.sample_rate_hz": 2e6,
            "radio.tx.c0.stream": 0,
            "radio.tx.s0.sample_rate_hz": 1e6,
        }
        sdr = self.session({"effective": {"radio": effective}})
        sdr.profile["bindings"]["radio"]["selector"] = {}
        radio = sdr.radio("radio")
        self.assertEqual((len(radio.rx_channels), len(radio.rx_streams), len(radio.tx_channels), len(radio.tx_streams)), (2, 2, 1, 1))
        self.assertIs(radio.tx, radio.tx_streams[0])
        sdr._connection.call.assert_called_once_with({"op": "status"}, b"")
        sdr._connection.reset_mock()
        self.assertEqual(radio.rx_streams[0].channels, [0])
        sdr._connection.call.assert_called_once_with({"op": "status"}, b"")

    def test_ea_16_missing_layout_key_raises_error(self) -> None:
        sdr = self.session({"effective": {"radio": {"radio.full_duplex": True}}})
        with self.assertRaisesRegex(ezsdr.Error, "EA-16: radio has no key radio.rx.s0.sample_rate_hz"):
            ezsdr.session.Rx(sdr, "radio", 0).sample_rate

    PPS = {"kind": "pps", "set_by": "ezsdr.radio.uhd.set_time_next_pps:addr=192.0.2.1"}

    def test_ea_16_next_pps_counts_whole_seconds_of_a_pps_root(self) -> None:
        # A 200 MHz root whose tick zero is a PPS edge: now 3.97 s; the edge at least `ahead`
        # after it, inclusive, then k − 1 seconds later.
        for now_s, k, ahead, edge_s in [(Fraction(397, 100), 1, 0.05, 5), (Fraction(397, 100), 3, 0.05, 7),
                                        (Fraction(397, 100), 1, 0.02, 4), (Fraction(395, 100), 1, 0.05, 4)]:
            with self.subTest(now=now_s, k=k, ahead=ahead):
                sdr = self.session({"now": {"domain": self.ROOT, "ticks": int(now_s * 200_000_000)}}, rate=(200_000_000, 1), epoch=self.PPS)
                self.assertEqual(sdr.next_pps(k, ahead=ahead), {"domain": self.ROOT, "ticks": edge_s * 200_000_000})

    def test_ea_16_next_pps_refuses_a_root_that_no_pps_set(self) -> None:
        # Refused before a request: no epoch, an epoch not set by a PPS, a second that is not a
        # whole number of ticks, and a k that is not a positive integer (EA-16).
        arbitrary = {"kind": "arbitrary", "set_by": "ezsdr.sim.virtual"}
        for epoch, rate, k in [(None, (200_000_000, 1), 1), (arbitrary, (200_000_000, 1), 1),
                               (self.PPS, (1_000_000_000, 3), 1), (self.PPS, (200_000_000, 1), 0),
                               (self.PPS, (200_000_000, 1), 1.5)]:
            with self.subTest(epoch=epoch, rate=rate, k=k):
                sdr = self.session({"now": {"domain": self.ROOT, "ticks": 0}}, rate=rate, epoch=epoch)
                with self.assertRaises(ezsdr.Error):
                    sdr.next_pps(k)
                sdr._connection.call.assert_not_called()

    def test_a_child_without_duration_omits_the_field(self) -> None:
        sdr = self.session({"entry": {"outcome": {"kind": "admitted"}}, "manifest": {}, "path": ""})
        sdr.run({})
        self.assertEqual(sdr._connection.call.call_args.args[0], {"op": "run_child", "spec": {}, "inputs": []})

    def test_capture_waits_again_with_the_first_horizon(self) -> None:
        # The first answer is another requester's, a component's say (action 4): it is skipped,
        # not counted, and the wait goes on for this request's own (HD-16).
        sdr = self.session({})
        horizon = {"domain": {"node": 0, "path": "clock"}, "ticks": 12}
        sdr._connection.call.side_effect = [
            ({"index": 3, "horizon": horizon, "event": {"source": {"kind": "output", "output": "rec"}, "payload": {"action": 4}}}, b""),
            ({"index": None}, b""),
            ({"entry": {"outcome": {"kind": "admitted", "dispatched": [6]}}, "refused": []}, b""),  # the cancel (EA-17)
            ({"events": []}, b""),
        ]
        handle = ezsdr.session.CaptureRequest("rec", 1, 2, {"outcome": {"kind": "admitted", "dispatched": [5]}}, sdr)
        with self.assertRaises(ezsdr.CaptureTimeout):
            ezsdr.session.Rx(sdr, "radio", 0).result(handle, 1e-12)
        requests = [call.args[0] for call in sdr._connection.call.call_args_list]
        self.assertEqual(requests[:2], [
            {"op": "wait_for", "kinds": [ezsdr.session.CAPTURE_WRITTEN, ezsdr.session.REQUEST_REJECTED], "from": 2, "within": {"domain": self.ROOT, "ticks": 1}},
            {"op": "wait_for", "kinds": [ezsdr.session.CAPTURE_WRITTEN, ezsdr.session.REQUEST_REJECTED], "from": 4, "until": horizon},
        ])
        self.assertEqual([r["op"] for r in requests[2:]], ["submit", "events"], "the cancel, then the answers from the cursor, and no wait")
        self.assertEqual(requests[3]["from"], 4)


class LateCapture(unittest.TestCase):
    """EA-17: how late a capture is, from its artifact alone, at a fractional ratio of root ticks a sample."""

    ROOT = {"node": 0, "local": 0}
    CLOCK = {"node": 0, "local": 5}

    def late(self, at: Optional[dict], first: int, origin: int, gaps: list = [], end: int = 10_000, known: bool = True, port: bool = False, rate: int = 3_000_000, earlier: object = "none") -> Optional[str]:
        owner = {"port": {"component": "comp", "port": "out"}} if port else {"stream": {"node": 0, "path": "radio/rx/s0"}}
        clock = {**owner, "domain": self.CLOCK, "root": self.ROOT, "origin": {"domain": self.ROOT, "ticks": origin}, "root_ticks_per_tick": {"num": 1000, "den": 3},
                 "nominal_rate": {"num": rate, "den": 1}}
        session = types.SimpleNamespace(_clocks=[])
        before = [] if earlier == "none" else [{**owner, "domain": {"node": 0, "local": 4}, "root": self.ROOT, "origin": {"domain": self.ROOT, "ticks": 0},
                  "root_ticks_per_tick": {"num": 1000, "den": 1}, "ended_at": None if earlier is None else {"domain": self.ROOT, "ticks": earlier}}]
        session._status = lambda: session._clocks.extend(before + [clock] if known else [])
        artifact = {
            "id": "rec.0",
            "contract": "ezsdr.stream.cf32",
            "continuity": [{"channels": 1, "first": {"domain": self.CLOCK, "ticks": first}, "end": {"domain": self.CLOCK, "ticks": end}, "gaps": gaps}],
        }
        return ezsdr.Session._late_ms(session, at, artifact)

    def test_ea_17_the_asked_sample_is_the_first_at_or_after_at(self) -> None:
        at = lambda ticks: {"domain": self.ROOT, "ticks": ticks}
        # Origin 1000: sample 3 is at root tick 2000, and tick 1999 asks for it too.
        for ticks in (1999, 2000):
            self.assertIsNone(self.late(at(ticks), first=3, origin=1000))
        self.assertEqual(self.late(at(2001), first=5, origin=1000), "0.001", "asked sample 4")
        self.assertEqual(self.late(at(2000), first=3003, origin=1000), "1.000")
        self.assertIsNone(self.late({"domain": self.CLOCK, "ticks": 7}, first=7, origin=1000), "an instant on the capture's own clock")
        self.assertEqual(self.late({"domain": self.CLOCK, "ticks": 7}, first=3007, origin=1000), "1.000")

    def test_ea_17_a_clock_that_begins_after_at(self) -> None:
        at = lambda ticks: {"domain": self.ROOT, "ticks": ticks}
        # A radio's clock begins on a multiple of 1 000 root ticks, the ratio's numerator: less than that after `at`, sample 0 is the first there could be.
        for ticks in (2001, 2500, 3000):
            self.assertIsNone(self.late(at(ticks), first=0, origin=3000))
        self.assertEqual(self.late(at(2000), first=0, origin=3000), "0.001", "a segment could have begun at 2 000")
        self.assertEqual(self.late(at(2500), first=3, origin=3000), "0.002")
        # A component output's clock begins where its input's does, on no lattice of its own: sample 0 only when it begins less than one of its samples after `at`.
        self.assertIsNone(self.late(at(2999), first=0, origin=3000, port=True))
        self.assertEqual(self.late(at(2500), first=0, origin=3000, port=True), "0.001")

    def test_ea_17_an_earlier_segment_with_a_sample_at_or_after_at_leaves_no_allowance(self) -> None:
        at = {"domain": self.ROOT, "ticks": 2500}
        # An earlier clock of the stream at 1 000 root ticks a sample, from 0: sample 3, at tick 3 000, is the first at or after 2 500.
        for ended, late in ((None, "0.001"), (3001, "0.001"), (3000, None), (2000, None)):
            with self.subTest(ended=ended):
                self.assertEqual(self.late(at, first=0, origin=3000, earlier=ended), late)

    def test_ea_17_the_first_stored_sample_counts(self) -> None:
        at = {"domain": self.ROOT, "ticks": 0}
        leading = [{"start": {"domain": self.CLOCK, "ticks": 0}, "len": 3000}]
        self.assertEqual(self.late(at, first=0, origin=0, gaps=leading), "1.000", "a leading gap")
        self.assertEqual(self.late(at, first=0, origin=0, gaps=leading, rate=600_000), "5.000", "in the seconds of the capture's own root, here 200 MHz")
        self.assertIsNone(self.late(at, first=0, origin=0, gaps=[{"start": {"domain": self.CLOCK, "ticks": 0}, "len": 10_000}]), "no stored sample")
        self.assertIsNone(self.late(None, first=9, origin=0), "no at")
        self.assertIsNone(self.late(at, first=9, origin=0, known=False), "a clock the Run does not have")


class StartValues(unittest.TestCase):
    """`Rx.start`'s values over a mocked connection (EA-16): what is checked before the first request, and what is sent in which order."""

    AT = {"domain": {"node": 0, "local": 1}, "ticks": 0}

    def session(self, refused_on: int = 0) -> tuple:
        """A Session over a connection that answers `status` with a radio holding rx channels 0 and 1 in stream 0, channel 2 in stream 1, a
        named channel `loop-rx` (number 1), and every other request with an admitted entry; the `refused_on`-th submit (1-based) also
        returns a Provider refusal."""
        sent: list = []
        effective = {
            "radio.rx.c0.stream": 0, "radio.rx.c1.stream": 0, "radio.rx.c2.stream": 1, "radio.rx.s0.sample_rate_hz": 1e6, "radio.rx.s1.sample_rate_hz": 1e6,
            "radio.tx.c0.stream": 0, "radio.tx.s0.sample_rate_hz": 1e6,
        }

        def call(request: dict, body: bytes = b"") -> tuple:
            sent.append(request)
            if request["op"] == "status":
                return ({"now": self.AT, "effective": {"radio": effective}, "events": 0, "sample_clocks": []}, b"")
            submits = [r for r in sent if r["op"] == "submit"]
            event = {"kind": "radio.COMMAND_REJECTED", "payload": {"action": len(submits), "kind": "update_parameter", "reason": "streaming"}}
            if request["op"] == "wait_for":
                return ({"index": len(submits), "event": {"kind": "radio.START_RESULT", "payload": {"action": len(submits), "outcome": "refused" if len(submits) == refused_on else "started", "at": self.AT}}, "now": self.AT, "events": 0}, b"")
            if request["op"] == "advance":
                return ({"now": self.AT, "events": 0}, b"")
            refused = [event] if len(submits) == refused_on else []
            return ({"entry": {"outcome": {"kind": "admitted", "dispatched": [len(submits)], **({} if request["action"].get("at") else {"at": self.AT})}, "action": request["action"]}, "refused": refused, "now": self.AT, "events": 0}, b"")

        connection = Mock()
        connection.call.side_effect = call
        sdr = ezsdr.Session(connection, {"run": "t", "dir": "", "profile": {"bindings": {}}, "start_instant": self.AT, "now": self.AT, "root_rate": {"num": 1_000_000_000, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {},
                                         "channels": {"radio": {"rx": {"loop-rx": 1}, "tx": {"loop-tx": 0}}}, "envelopes": {"radio": {"timing": {"min_timed_command_lead_ns": 4_000_000}}}})
        return sdr, sent

    def submits(self, sent: list) -> list:
        return [r["action"] for r in sent if r["op"] == "submit"]

    def test_ea_16_start_samples_is_checked_before_anything_is_sent(self) -> None:
        for bad in [True, np.bool_(True), np.timedelta64(1, "s"), np.timedelta64(1, "ns"), 0, -1, 1.5, "8", 2**63]:
            with self.subTest(samples=bad):
                sdr, sent = self.session()
                with self.assertRaises(ezsdr.Error) as raised:
                    ezsdr.session.Rx(sdr, "radio", 0).start(samples=bad, frequency={0: 1.0e9})
                self.assertNotIsInstance(raised.exception, ezsdr.Rejected)
                self.assertTrue(str(raised.exception).startswith("EA-16: samples"), str(raised.exception))
                self.assertEqual(sent, [], "no request is sent, not even status")
        for given in [np.int64(8), 8]:
            with self.subTest(samples=repr(given)):
                sdr, sent = self.session()
                ezsdr.session.Rx(sdr, "radio", 0).start(samples=given)
                (action,) = self.submits(sent)
                self.assertEqual(action["params"], {"radio.rx.samples": 8, "radio.report_start": True})
                self.assertIs(type(action["params"]["radio.rx.samples"]), int, "a JSON int")
        sdr, sent = self.session()
        ezsdr.session.Rx(sdr, "radio", 0).start()
        (action,) = self.submits(sent)
        self.assertEqual(action["params"], {"radio.report_start": True}, "no samples sends only the question")

    def test_ea_16_start_checks_everything_before_sending(self) -> None:
        bad = {
            "a channel in another stream": {"frequency": {0: 1e9, 2: 1e9}},
            "a channel the radio does not have": {"frequency": {0: 1e9, 9: 1e9}},
            "a name of another direction": {"frequency": {0: 1e9, "loop-tx": 1e9}},
            "one channel twice": {"gain": {1: 3.0, "loop-rx": 4.0}},
            "a string frequency": {"frequency": {0: 1e9, 1: "2.4e9"}},
            "a non-finite gain": {"gain": {0: 1.0, 1: float("nan")}},
            "a bool frequency": {"frequency": {0: True}},
            "a number as antenna": {"antenna": {0: "RX2", 1: 5}},
            "a list for frequency": {"frequency": [1e9]},
            "a bool channel": {"frequency": {True: 1e9}},
            # `channels[-2]` is channel 1 by list position: a negative number must not reach another channel.
            "a negative channel number": {"frequency": {0: 1e9, -2: 2e9}},
            "a float channel": {"frequency": {0: 1e9, 1.0: 2e9}},
            "a None channel": {"frequency": {0: 1e9, None: 2e9}},
        }
        for what, values in bad.items():
            with self.subTest(what):
                sdr, sent = self.session()
                with self.assertRaises(ezsdr.Error) as raised:
                    ezsdr.session.Rx(sdr, "radio", 0).start(**values)
                self.assertNotIsInstance(raised.exception, ezsdr.Rejected)
                self.assertEqual(self.submits(sent), [], "nothing was sent, not even the first valid value")
        with self.assertRaises(TypeError):
            sdr, sent = self.session()
            ezsdr.session.Rx(sdr, "radio", 0).start(sample_rate=1e6)
        self.assertEqual(self.submits(sent), [])

    def test_ea_16_start_takes_values_keyed_by_channel_number_or_name_and_sends_them_in_order(self) -> None:
        sdr, sent = self.session()
        ezsdr.session.Rx(sdr, "radio", 0).start(frequency={1: 2.0e9, 0: 1.0e9}, gain={"loop-rx": 5.0}, antenna={0: "RX2"})
        actions = self.submits(sent)
        self.assertEqual([(a["key"], a["value"]) for a in actions[:-1]], [
            ("radio.rx.c0.frequency_hz", 1.0e9), ("radio.rx.c1.frequency_hz", 2.0e9), ("radio.rx.c1.gain_db", 5.0), ("radio.rx.c0.antenna", "RX2"),
        ], "frequencies, then gains, then antennas, each by channel number; a name is its channel")
        self.assertEqual((actions[-1]["kind"], actions[-1]["verb"]), ("vocabulary", "start_rx"))
        self.assertTrue(all(a["target"] == ezsdr.Target.resource("radio") for a in actions[:-1]))
        self.assertTrue(all("at" not in a for a in actions[:-1]), "a value carries no instant")

    def test_a_rejected_call_says_which_key_was_asked_what(self) -> None:
        def text(**more: object) -> str:
            return str(ezsdr.Rejected({"outcome": {"violations": [{"check": "a.b", "reason": "SB-46: no", **more}]}}))
        self.assertEqual(text(key="test.grid", requested=19.5), "a.b: test.grid = 19.5: SB-46: no")
        self.assertEqual(text(key="test.grid", requested=None), "a.b: test.grid: SB-46: no")
        self.assertEqual(text(key=None, requested=None), "a.b: SB-46: no")

    def test_ea_16_set_sends_a_time_only_when_given(self) -> None:
        sdr, sent = self.session()
        at = {**self.AT, "ticks": 5}
        sdr.set("radio", "radio.rx.c0.gain_db", 1.0)
        sdr.set(ezsdr.Target.component("c"), "ext.k", 2, at=at)
        bare, timed = self.submits(sent)
        self.assertNotIn("at", bare)
        self.assertEqual((timed["value"], timed["at"]), (2, at))

    def test_ea_16_start_stops_at_the_first_rejected_call(self) -> None:
        sdr, sent = self.session(refused_on=2)
        with self.assertRaises(ezsdr.Rejected) as raised:
            ezsdr.session.Rx(sdr, "radio", 0).start(frequency={0: 1.0e9, 1: 2.0e9}, gain={0: 1.0})
        self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
        self.assertEqual(raised.exception.event["payload"]["action"], 2)
        self.assertEqual([a["key"] for a in self.submits(sent)], ["radio.rx.c0.frequency_hz", "radio.rx.c1.frequency_hz"], "no gain and no start_rx after the refusal")

    def test_ea_16_switch_sends_a_marked_repeat(self) -> None:
        sdr, sent = self.session()
        ezsdr.session.Tx(sdr, "radio", 0).switch(np.ones(100, dtype=np.complex64))
        (action,) = self.submits(sent)
        self.assertEqual((action["kind"], action["ns"], action["verb"]), ("vocabulary", "radio", "start_repeat"))
        self.assertEqual(action["target"], ezsdr.Target.resource("radio", "tx/s0"))
        self.assertEqual(action["params"], {"radio.tx.start": "switch", "radio.report_start": True}, "the mark and the question")

    def test_ea_16_switch_refuses_non_finite_and_wrong_channels_before_sending(self) -> None:
        for what, x in {
            "a NaN sample": np.array([1.0, np.nan], dtype=np.complex64),
            "an infinite sample": np.array([1.0, np.inf], dtype=np.complex64),
            "two channels for one channel": np.ones((2, 100), dtype=np.complex64),
        }.items():
            with self.subTest(what):
                sdr, sent = self.session()
                with self.assertRaises(ezsdr.Error) as raised:
                    ezsdr.session.Tx(sdr, "radio", 0).switch(x)
                self.assertNotIsInstance(raised.exception, ezsdr.Rejected)
                self.assertEqual(self.submits(sent), [], "nothing was sent")

    def test_ea_16_a_switch_the_provider_refuses_raises_rejected(self) -> None:
        # F34 (EA-16, RM-37): a switch the Provider refuses at booking raises `Rejected` with its event, as a repeat does.
        sdr, sent = self.session(refused_on=1)
        with self.assertRaises(ezsdr.Rejected) as raised:
            ezsdr.session.Tx(sdr, "radio", 0).switch(np.ones(100, dtype=np.complex64), wait=False)
        self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
        self.assertEqual([a["verb"] for a in self.submits(sent)], ["start_repeat"])

    def test_ea_16_second_plain_repeat_on_a_playing_stream_raises_rejected(self) -> None:
        sdr, sent = self.session(refused_on=2)
        tx = ezsdr.session.Tx(sdr, "radio", 0)
        tx.repeat(np.ones(100, dtype=np.complex64), wait=False)
        with self.assertRaises(ezsdr.Rejected) as raised:
            tx.repeat(np.ones(100, dtype=np.complex64), wait=False)
        self.assertEqual(raised.exception.event["kind"], "radio.COMMAND_REJECTED")
        self.assertEqual([a["verb"] for a in self.submits(sent)], ["start_repeat", "start_repeat"])

    def test_ea_16_a_provider_refusal_raises_rejected_with_its_event_and_the_entry_is_the_admitted_one(self) -> None:
        sdr, _ = self.session(refused_on=1)
        with self.assertRaises(ezsdr.Rejected) as raised:
            sdr.set("radio", "radio.rx.c0.frequency_hz", 1.0e9)
        self.assertEqual(raised.exception.entry["outcome"]["kind"], "admitted")
        self.assertEqual(raised.exception.event["payload"]["reason"], "streaming")
        self.assertIn("streaming", str(raised.exception))
        sdr, _ = self.session(refused_on=1)
        self.assertEqual(sdr.submit({"kind": "stop", "target": None})["outcome"]["kind"], "admitted", "a raw submit returns the entry and does not raise")

    def test_ea_16_a_run_that_ended_during_a_value_raises_run_ended(self) -> None:
        sdr, _ = self.session()
        sdr._connection.call.side_effect = ezsdr.RunEnded("ended", "the Run has ended", {"termination": {"kind": "stopped"}})
        with self.assertRaises(ezsdr.RunEnded):
            sdr.set("radio", "radio.rx.c0.frequency_hz", 1.0e9)


class ReceiveReplayTimeouts(unittest.TestCase):
    """The default timeout of a receive Replay radio and the root-tick bookings it counts (EA-17h), over a mocked connection."""

    ROOT = {"node": 0, "local": 1}
    AT = {"domain": ROOT, "ticks": 10_000_000}
    TERMS = {"record_max_samples": 268_427_264, "record_align_samples": 2, "rx_readout_bytes_per_s": 400_000_000, "rx_readout_fixed_ns": 5_000_000}
    EFFECTIVE = {
        "radio.rx.c0.stream": 0, "radio.rx.c1.stream": 0, "radio.rx.c2.stream": 1,
        "radio.rx.s0.sample_rate_hz": 200_000_000, "radio.rx.s1.sample_rate_hz": 100_000_000,
    }

    def session(self, *, replay: bool = True, refused_on: Optional[int] = None, effective: Optional[dict] = None):
        """A Session over a connection that admits each submit (the `refused_on`-th with one Provider refusal), at 10 ms of a 1 GHz root."""
        sent: list = []
        effective = dict(self.EFFECTIVE if effective is None else effective)
        envelopes = {name: {"timing": {"min_timed_command_lead_ns": 4_000_000}, **({"replay": {"rx": self.TERMS}} if replay else {})} for name in ("radio", "other")}
        submits = 0

        def call(request: dict, body: bytes = b"") -> tuple:
            nonlocal submits
            sent.append(request)
            if request["op"] == "status":
                return ({"now": dict(self.AT), "effective": {"radio": effective, "other": effective}, "events": 0, "sample_clocks": []}, b"")
            if request["op"] == "submit":
                submits += 1
                refused = [{"kind": "radio.COMMAND_REJECTED", "payload": {"action": submits, "kind": "start", "reason": "streaming"}}] if submits == refused_on else []
                return ({"entry": {"outcome": {"kind": "admitted", "dispatched": [submits]}, "action": request["action"]}, "refused": refused, "now": dict(self.AT), "events": 0}, b"")
            if request["op"] == "wait_for":
                return ({"index": 0, "event": {"kind": "radio.START_RESULT", "payload": {"action": submits, "outcome": "refused"}}, "now": dict(self.AT), "events": 0}, b"")
            raise AssertionError(f"unexpected {request}")

        connection = Mock()
        connection.call.side_effect = call
        connected = {
            "run": "test", "dir": "", "profile": {"bindings": {
                "radio": {},
                "rec": {"feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}},
                "rec1": {"feed": {"port": {"component": "radio", "port": "rx1_sc16"}, "policy": "drop_oldest", "capacity": 64}},
                "other": {}, "rec2": {"feed": {"port": {"component": "other", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}},
            }},
            "start_instant": self.AT, "now": dict(self.AT), "root_rate": {"num": 1_000_000_000, "den": 1},
            "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {"radio": effective, "other": effective}, "envelopes": envelopes,
        }
        return ezsdr.Session(connection, connected), sent

    def ticks(self, sdr: ezsdr.Session, out: ezsdr.Output, n: int) -> int:
        return sdr._duration(out._timeout(n, None))["ticks"]

    def test_ea_17h_the_default_timeout_counts_what_is_booked(self) -> None:
        at = self.AT
        # Each booked segment also owes 0.1 s (100 000 000 ticks) for the radio's own waits. One segment at now: 10 000 samples on stream 0 (2 channels at
        # 200 MS/s) end at 10 050 000 ticks and are read out by 115 250 000. A capture of 5 000 000 samples has the first term 1.13 s, over the owed term's 1.10525 s.
        sdr, _ = self.session()
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        out = rx0._output()
        rx0.start(at=at, samples=10_000, wait=False)
        self.assertEqual(self.ticks(sdr, out, 5_000_000), 1_130_000_000)
        self.assertEqual(repr(out._timeout(5_000_000, None)), "1.13", "seconds as CaptureTimeout prints them")

        # An `at` in the future sets the segment's begin: from 50 000 000 it owes 155 250 000, so the owed term is 1.14525 s.
        sdr, _ = self.session()
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        rx0.start(at={"domain": self.ROOT, "ticks": 50_000_000}, samples=10_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx0._output(), 20_000), 1_145_250_000)

        # An `at` on another domain is no root instant: the segment counts from now.
        sdr, _ = self.session()
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        rx0.start(at={"domain": {"node": 0, "local": 7}, "ticks": 50_000_000}, samples=10_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx0._output(), 20_000), 1_105_250_000)

        # Two segments on one stream: the second begins at the first's readout (125 250 000), ends at 125 400 000 and is read out by 231 000 000.
        sdr, _ = self.session()
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        rx0.start(at={"domain": self.ROOT, "ticks": 20_000_000}, samples=10_000, wait=False)
        rx0.start(at={"domain": self.ROOT, "ticks": 15_000_000}, samples=30_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx0._output(), 40_000), 1_221_000_000)

        # Two streams of one radio, with different samples, rates and channel counts: stream 1 (1 channel at 100 MS/s) is booked after stream 0,
        # so its readout waits for stream 0's (to 230 450 000 ticks) while stream 0's own stays 125 250 000. Another radio's stream owes nothing.
        sdr, _ = self.session()
        rx0, rx1 = ezsdr.session.Rx(sdr, "radio", 0), ezsdr.session.Rx(sdr, "radio", 1)
        rx0.start(at={"domain": self.ROOT, "ticks": 20_000_000}, samples=10_000, wait=False)
        rx1.start(at={"domain": self.ROOT, "ticks": 12_000_000}, samples=20_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx1._output(), 50_000), 1_220_450_000)
        self.assertEqual(self.ticks(sdr, rx0._output(), 40_000), 1_115_250_000)
        other = ezsdr.session.Rx(sdr, "other", 0)
        other.start(at=at, samples=10_000, wait=False)
        self.assertEqual(self.ticks(sdr, other._output(), 20_000), 1_105_250_000)

        # A rejected start books nothing: its capture keeps only the first term 1 005 025 000 ticks (had it booked, 1 105 250 000).
        sdr, _ = self.session(refused_on=1)
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        with self.assertRaises(ezsdr.Rejected):
            rx0.start(at=at, samples=10_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx0._output(), 1_000), 1_005_025_000)

        # Stream 1's own rate and channel count: 2 000 000 samples at 100 MS/s end 20 ms after its start, past stream 0's readout, and take 25 ms to read out.
        sdr, _ = self.session()
        rx0, rx1 = ezsdr.session.Rx(sdr, "radio", 0), ezsdr.session.Rx(sdr, "radio", 1)
        rx0.start(at={"domain": self.ROOT, "ticks": 20_000_000}, samples=10_000, wait=False)
        rx1.start(at={"domain": self.ROOT, "ticks": 200_000_000}, samples=2_000_000, wait=False)
        self.assertEqual(self.ticks(sdr, rx1._output(), 50_000), 1_335_000_000)

        # What a caller does to an instant it was given changes no timeout.
        sdr, _ = self.session()
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        rx0.start(at={"domain": self.ROOT, "ticks": 50_000_000}, samples=10_000, wait=False)
        sdr.now["ticks"] += 10_000_000_000
        self.assertEqual(self.ticks(sdr, rx0._output(), 20_000), 1_145_250_000)
        sdr._now["ticks"] += 10_000_000_000  # an old last reply neither: the instant is asked anew
        self.assertEqual(self.ticks(sdr, rx0._output(), 20_000), 1_145_250_000)

        # `timeout=` wins over the default.
        self.assertEqual(out._timeout(20_000, 0.25), 0.25)

        # A capture's own `at` still ahead is waited for: 40 ms on. One that has passed, or is on another domain, adds nothing.
        sdr, _ = self.session()
        out = ezsdr.session.Rx(sdr, "radio", 0)._output()
        for ticks, domain, seconds in [(50_000_000, self.ROOT, 1.17), (5_000_000, self.ROOT, 1.13), (50_000_000, {"node": 0, "local": 7}, 1.13)]:
            self.assertEqual(out._timeout(5_000_000, None, {"domain": domain, "ticks": ticks}), seconds)

        # A host radio's: 500 000 samples and a block of 2 000 at 1 MS/s, plus 1 s.
        sdr, _ = self.session(replay=False, effective={"radio.rx.c0.stream": 0, "radio.rx.s0.sample_rate_hz": 1_000_000})
        rx0 = ezsdr.session.Rx(sdr, "radio", 0)
        self.assertEqual(rx0._output()._timeout(500_000, None), 1.502)


class Targets(unittest.TestCase):
    """The typed targets the wire carries (KC-23, EA-16; spec 27)."""

    def test_ea_16_set_and_stop_take_a_target_or_a_resource_string(self) -> None:
        self.assertEqual(ezsdr.Target.resource("radio", "rx/s0"), {"kind": "resource", "resource": "radio", "path": "rx/s0"})
        self.assertEqual(ezsdr.Target.output("rec"), {"kind": "output", "output": "rec"})
        self.assertEqual(ezsdr.Target.component("c1"), {"kind": "component", "component": "c1"})
        sdr = DurationRequests.session(DurationRequests(), {"entry": {"outcome": {"kind": "admitted"}}})
        sent = lambda: sdr._connection.call.call_args.args[0]["action"]["target"]
        # A string is always a resource target, never a role read from a prefix.
        for string, target in [("radio", ezsdr.Target.resource("radio")), ("radio/rx/s0", ezsdr.Target.resource("radio", "rx/s0")),
                               ("sink/rec", ezsdr.Target.resource("sink", "rec"))]:
            sdr.set(string, "radio.rx.c0.gain_db", 1.0)
            self.assertEqual(sent(), target)
            sdr.stop(string)
            self.assertEqual(sent(), target)
        sdr.stop(ezsdr.Target.output("rec"))
        self.assertEqual(sent(), {"kind": "output", "output": "rec"})
        sdr.stop()
        self.assertIsNone(sent())


class RecorderChoice(unittest.TestCase):
    """EA-17's recorder over a mocked connection, as ``DurationRequests`` builds one."""

    def test_ea_17_capture_needs_exactly_one_recorder(self) -> None:
        # EA-17 (spec 20, VF-1): exactly one binding fed from the radio's receive port, or
        # an Error before any request; the helper never chooses among recorders.
        def fed(component: str, port: str = "rx0") -> dict:
            return {"feed": {"port": {"component": component, "port": port}, "policy": "drop_oldest", "capacity": 64}}
        several = "EA-17: 2 recorders are fed from radio's receive port rx0 or rx0_sc16 ['rec_a', 'rec_b']; submit sink.capture naming one"
        none = "EA-17: no recorder is fed from radio's receive port rx0 or rx0_sc16 in the Session's profile: add a recorder to the profile's `bindings`, with a `feed` from that port, and the link between them to `placements.links`"
        for bindings, error in [
            ({"rec_b": fed("radio"), "rec_a": fed("radio")}, several),
            ({"radio": {}, "rec": {"feed": None}}, none),
            ({"rec_b": fed("other"), "rec_a": fed("radio")}, None),
            # Either view of the stream is its recorder's feed (EA-17); another stream's view is not.
            ({"rec_b": fed("radio", "rx0_sc16"), "rec_a": fed("radio")}, several),
            ({"rec_b": fed("other"), "rec_a": fed("radio", "rx0_sc16")}, None),
            ({"radio": {}, "rec": fed("radio", "rx1_sc16")}, none),
        ]:
            with self.subTest(bindings=list(bindings)):
                connection = Mock()
                connection.call.return_value = ({"events": 0, "effective": {"radio": {"radio.rx.c0.stream": 0}}, "entry": {"outcome": {"kind": "admitted"}}}, b"")
                at = {"domain": {"node": 0, "local": 1}, "ticks": 0}
                sdr = ezsdr.Session(connection, {
                    "run": "test", "dir": "", "profile": {"bindings": bindings}, "start_instant": at, "now": at,
                    "root_rate": {"num": 1_000_000_000, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {},
                })
                rx = ezsdr.session.Rx(sdr, "radio", 0)
                if error is None:
                    self.assertEqual(rx.request(100).recorder, "rec_a")
                    action = connection.call.call_args.args[0]["action"]
                    self.assertEqual((action["ns"], action["verb"], action["target"]), ("sink", "capture", {"kind": "output", "output": "rec_a"}))
                    self.assertEqual(action["params"], {"sink.capture_samples": 100, "sink.in_memory": True})
                else:
                    with self.assertRaises(ezsdr.Error) as raised:
                        rx.request(100)
                    self.assertEqual(str(raised.exception), error)
                    connection.call.assert_not_called()


class ChildCapture(unittest.TestCase):
    def test_run_result_capture_names_one_of_the_output_s_captures(self) -> None:
        # HD-10: whoever asked for it. One is returned as it is; several need an index, and nothing is read before one is named.
        session = Mock()
        domain = {"node": 0, "local": 7}
        t = lambda k: {"domain": domain, "ticks": k}  # noqa: E731
        whole = {"domain": domain, "channels": 1, "first": t(0), "end": t(5), "valid": [[{"start": t(0), "len": 5}]], "gaps": [], "channel_gaps": []}
        rows = [{"id": name, "kind": "sink.capture", "contract": "ezsdr.stream.cf32", "continuity": [whole]} for name in ("rec", "capture_7", "capture_2")]
        result = lambda *of: ezsdr.session.RunResult(session, {}, {"artifacts": {"rec": list(of)}}, None)  # noqa: E731
        for one in rows:
            result(one).capture("rec")
            session._read_capture.assert_called_once_with(one)
            session.reset_mock()
        for index, one in enumerate(rows):
            for named in (index, np.int64(index)):
                result(*rows).capture("rec", named)
                session._read_capture.assert_called_once_with(one)
                session.reset_mock()
        for of, args, text in (
            (rows, ("rec",), r"wrote 3 captures: name one, from result\.capture\('rec', 0\) to result\.capture\('rec', 2\)"),
            (rows, ("rec", 3), "there is no capture 3"), (rows, ("rec", -1), "there is no capture -1"), (rows, ("rec", True), "there is no capture True"), (rows, ("rec", np.timedelta64(0)), "there is no capture"), (rows, ("rec", "capture_2"), "there is no capture 'capture_2'"),
            ([], ("rec",), "wrote no capture: none was asked for"), (rows, ("other", 0), "output other of this Run wrote no capture"),
        ):
            with self.subTest(args=args), self.assertRaisesRegex(ezsdr.Error, text):
                result(*of).capture(*args)
        session._read_capture.assert_not_called()


class Sc16Codes(unittest.TestCase):
    """The sc16 view's codes and the cf32 waveform that carries them, for every one of the 65 536 codes (EA-16, EA-17, RM-2)."""

    CODES = np.arange(-32768, 32768, dtype=np.int64)

    def artifact(self, n: int, channels: int = 1) -> dict:
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        return {"id": "rec", "continuity": [{"domain": domain, "channels": channels, "first": t(0), "end": t(n),
                                             "valid": [[{"start": t(0), "len": n}]] * channels, "gaps": [], "channel_gaps": []}]}

    def test_ea_17_every_sc16_code_reads_as_d_of_it(self) -> None:
        # I is every code once, in order; Q is every code once, rolled by a number coprime to 65 536.
        i, q = self.CODES, np.roll(self.CODES, 9973)
        raw = np.stack([i, q], axis=1).astype("<i2").tobytes()
        self.assertEqual(len(raw), 65536 * 4)
        want = np.stack([i, q], axis=1).astype(np.float32) * SC16_STEP
        for channels in (1, 2):
            n = 65536 // channels
            with self.subTest(channels=channels):
                got = ezsdr.samples(raw, self.artifact(n, channels), sc16=True)
                self.assertEqual((got.dtype, got.shape), (np.complex64, (channels, n)))
                flat = got.T.reshape(-1)
                self.assertEqual(len(flat), 65536)
                # The bit patterns, so that a `-0.0` where `+0.0` is wanted is a failure too.
                bits = lambda x: np.ascontiguousarray(x).view(np.uint32)  # noqa: E731
                np.testing.assert_array_equal(bits(flat.real), bits(want[:, 0]))
                np.testing.assert_array_equal(bits(flat.imag), bits(want[:, 1]))
        # The bytes of an sc16 capture are not cf32's: without `sc16=True` the length says so before anything is decoded.
        with self.assertRaises(ezsdr.Error) as raised:
            ezsdr.samples(raw, self.artifact(65536))
        self.assertIn("accounts for 524288 bytes of cf32, there are 262144", str(raised.exception))
        # And the other way, which a decoder would read without a sound: cf32 bytes (8 a sample) read as sc16 are twice the continuity's, and the half it
        # would take is not what the capture holds.
        cf32 = np.arange(1000, dtype=np.complex64).tobytes()
        with self.assertRaises(ezsdr.Error) as raised:
            ezsdr.samples(cf32, self.artifact(1000), sc16=True)
        self.assertIn("accounts for 4000 bytes of sc16, there are 8000", str(raised.exception))

    def test_ea_16_a_waveform_of_q_over_32767_is_sent_as_code_q(self) -> None:
        # A sample `q / 32767` of an integer code `q` is sent as the cf32 value whose code is `q` (EA-16): the float32 the waveform's bytes hold,
        # quantized by `Q(x) = clamp(rne(fl32(x · 32767)), -32768, 32767)` (RM-2, written here), is `q`. Through `Q` directly: the Mock's loopback
        # rotates a waveform by LO phases a client cannot set (MR-34), so it cannot return all the codes unchanged.
        x = np.stack([self.CODES / 32767.0, np.roll(self.CODES, 9973) / 32767.0], axis=1)
        sent = np.frombuffer(ezsdr.waveform(x[:, 0] + 1j * x[:, 1])[1], dtype="<f4").reshape(-1, 2)
        self.assertEqual(sent.shape, (65536, 2))
        codes = np.clip(np.rint(sent * np.float32(32767)), -32768, 32767)
        np.testing.assert_array_equal(codes[:, 0], self.CODES)
        np.testing.assert_array_equal(codes[:, 1], np.roll(self.CODES, 9973))


class SampleValidity(unittest.TestCase):
    def test_ea_17_a_channel_count_decides_the_copy(self) -> None:
        # Two channels are one transpose copy, C-contiguous; one channel read from `bytes` is a writable copy of shape
        # `(n,)` (`ezsdr.samples` of `Session.read`'s bytes is independent of them).
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        def artifact(channels: int) -> dict:
            return {"id": "rec", "continuity": [{"domain": domain, "channels": channels, "first": t(0), "end": t(5),
                                                 "valid": [[{"start": t(0), "len": 5}]] * channels, "gaps": [], "channel_gaps": []}]}
        values = np.arange(10, dtype=np.complex64)
        two = bytearray(values.tobytes())
        got = ezsdr.samples(two, artifact(2))
        self.assertEqual(got.shape, (2, 5))
        np.testing.assert_array_equal(got, [values[0::2], values[1::2]])  # channel c is every second sample from c
        self.assertTrue(got.flags.c_contiguous)
        self.assertFalse(np.shares_memory(got, np.frombuffer(two, dtype=np.uint8)))
        one = bytes(np.arange(5, dtype=np.complex64).tobytes())
        got = ezsdr.samples(one, artifact(1))
        self.assertEqual(got.shape, (1, 5))
        np.testing.assert_array_equal(got, [np.arange(5, dtype=np.complex64)])
        self.assertTrue(got.flags.writeable)
        self.assertFalse(np.shares_memory(got, np.frombuffer(one, dtype=np.uint8)))

    def test_samples_requires_full_validity_on_every_channel(self) -> None:
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        data = np.arange(10, dtype=np.complex64).tobytes()
        for start, length in [(2, 3), (0, 3), (0, 5)]:
            with self.subTest(start=start, length=length):
                artifact = {"id": "rec", "continuity": [{
                    "domain": domain, "channels": 2, "first": t(0), "end": t(5),
                    "valid": [[{"start": t(0), "len": 5}], [{"start": t(start), "len": length}]],
                    "gaps": [], "channel_gaps": [],
                }]}
                if (start, length) == (0, 5):
                    np.testing.assert_array_equal(ezsdr.samples(data, artifact),
                        np.arange(10, dtype=np.complex64).reshape(5, 2).T)
                else:
                    with self.assertRaises(ezsdr.Error):
                        ezsdr.samples(data, artifact)

    def test_ea_17_a_channel_with_no_valid_stretch_is_refused(self) -> None:
        # EA-17, §23: a channel with no valid stretch is a channel gap; one array
        # would hide it.
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        data = np.arange(8, dtype=np.complex64).tobytes()
        artifact = {"id": "rec", "continuity": [{
            "domain": domain, "channels": 2, "first": t(0), "end": t(4),
            "valid": [[{"start": t(0), "len": 4}], []],
            "gaps": [], "channel_gaps": [],
        }]}
        with self.assertRaises(ezsdr.Error):
            ezsdr.samples(data, artifact)

    def test_ea_17_two_valid_stretches_on_a_channel_are_refused(self) -> None:
        # EA-17: a channel with more than one valid stretch holds a break between
        # them; one array would hide it.
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        data = np.arange(4, dtype=np.complex64).tobytes()
        artifact = {"id": "rec", "continuity": [{
            "domain": domain, "channels": 1, "first": t(0), "end": t(4),
            "valid": [[{"start": t(0), "len": 2}, {"start": t(2), "len": 2}]],
            "gaps": [], "channel_gaps": [],
        }]}
        with self.assertRaises(ezsdr.Error):
            ezsdr.samples(data, artifact)

    def test_ea_17_a_channel_count_change_is_refused(self) -> None:
        # EA-17, SC-30a: a capture whose continuity spans two channel counts would
        # read as one shape; the channel count of its maps must be one.
        domain = {"node": 0, "local": 7}
        def t(k): return {"domain": domain, "ticks": k}
        data = np.arange(2, dtype=np.complex64).tobytes()  # the first map's two one-channel samples: only the channel count refuses it, not the length
        one = {"domain": domain, "channels": 1, "first": t(0), "end": t(2),
               "valid": [[{"start": t(0), "len": 2}]], "gaps": [], "channel_gaps": []}
        two = {"domain": domain, "channels": 2, "first": t(0), "end": t(2),
               "valid": [[{"start": t(0), "len": 2}], [{"start": t(0), "len": 2}]],
               "gaps": [], "channel_gaps": []}
        artifact = {"id": "rec", "continuity": [one, two]}
        with self.assertRaises(ezsdr.CaptureGap):
            ezsdr.samples(data, artifact)


class _Recording:
    """A pass-through to a pipe that records the size every ``read`` and ``readinto`` asks for."""

    def __init__(self, stream: object, sizes: list):
        self._stream, self._sizes = stream, sizes

    def __getattr__(self, name: str) -> object:
        return getattr(self._stream, name)

    def read(self, count: int) -> bytes:
        self._sizes.append(count)
        return self._stream.read(count)

    def readinto(self, buffer: object) -> int:
        self._sizes.append(len(buffer))
        return self._stream.readinto(buffer)


class _Interrupting:
    """A pass-through to one of the server's pipes that raises ``KeyboardInterrupt`` once, at the
    first call of ``on`` (``readline``, ``read`` or ``write``; a ``write`` first passes half of
    its bytes on)."""

    def __init__(self, stream: object, on: str):
        self._stream, self._on, self._armed = stream, on, True

    @property
    def closed(self) -> bool:
        return self._stream.closed

    def close(self) -> None:
        self._stream.close()

    def flush(self) -> None:
        self._stream.flush()

    def readline(self) -> bytes:
        self._hit("readline")
        return self._stream.readline()

    def read(self, count: int) -> bytes:
        self._hit("read")
        return self._stream.read(count)

    def readinto(self, buffer: bytearray) -> int:
        self._hit("readinto")
        return self._stream.readinto(buffer)

    def write(self, data: bytes) -> int:
        if self._armed and self._on == "write":
            self._armed = False
            self._stream.write(data[: len(data) // 2])
            raise KeyboardInterrupt
        return self._stream.write(data)

    def _hit(self, name: str) -> None:
        if self._armed and self._on == name:
            self._armed = False
            raise KeyboardInterrupt


class Departure(unittest.TestCase):
    """An exception while a reply is awaited is the client's departure: both pipes close, the
    Session ends, and ``close()`` sends no ``finish`` (EA-15, EA-16), against the real server."""

    def setUp(self) -> None:
        ezsdr._client.find_server()  # fails with the build instruction when absent
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")
        # A hung mutant ends the process rather than the run (the guard is only the backstop).
        faulthandler.dump_traceback_later(60, exit=True)

    def tearDown(self) -> None:
        faulthandler.cancel_dump_traceback_later()
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self) -> ezsdr.Session:
        return ezsdr.connect(runs_dir=self.runs, rx={0: 0})

    def interrupt(self, sdr: ezsdr.Session, pipe: str, on: str) -> object:
        """Installs the interrupting wrapper on ``pipe`` and returns the real pipe."""
        process = sdr._connection._process
        real = getattr(process, pipe)
        setattr(process, pipe, _Interrupting(real, on))
        return real

    def departed(self, sdr: ezsdr.Session, stdin: object, stdout: object) -> dict:
        self.assertTrue(stdin.closed and stdout.closed, "both pipes are closed when the call ends")
        manifest = sdr.close()
        self.assertEqual(manifest["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client_disconnect"}})
        self.assertEqual(Path(sdr.manifest_path), Path(sdr.dir) / "manifest.json")
        return manifest

    def test_ea_16_an_interrupted_call_closes_both_pipes_and_ends_the_session(self) -> None:
        sdr = self.connect()
        stdin, stdout = sdr._connection._process.stdin, self.interrupt(sdr, "stdout", "readline")
        with self.assertRaises(KeyboardInterrupt):
            sdr.sleep(10**6)
        self.assertTrue(stdin.closed and stdout.closed, "both pipes are closed when the call ends")
        with self.assertRaises(ezsdr.ProtocolError):
            sdr.events()
        manifest = sdr.close()
        self.assertEqual(manifest["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client_disconnect"}})
        self.assertEqual(Path(sdr.manifest_path), Path(sdr.dir) / "manifest.json")
        self.assertEqual(sdr._connection._process.returncode, 0)
        self.assertEqual(sdr.close(), manifest, "close() is repeatable after an abandon")

    def test_ea_16_a_lone_surrogate_after_an_abandoned_exchange_raises_protocol_error(self) -> None:
        # After the departure the connection is closed, so a later call is refused before anything is encoded
        # (EA-16); the lone surrogate must not be reported as UnicodeEncodeError (#112 review F2).
        sdr = self.connect()
        stdin, stdout = sdr._connection._process.stdin, self.interrupt(sdr, "stdout", "readline")
        with self.assertRaises(KeyboardInterrupt):
            sdr.sleep(10**6)
        self.assertTrue(stdin.closed and stdout.closed, "both pipes are closed when the call ends")
        try:
            sdr.set("radio", "radio.rx.c0.gain_db", "\ud800")
        except Exception as caught:
            self.assertIsInstance(caught, ezsdr.ProtocolError)
        else:
            self.fail("a call after the departure was not refused")
        manifest = sdr.close()
        self.assertEqual(manifest["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client_disconnect"}})
        self.assertEqual(Path(sdr.manifest_path), Path(sdr.dir) / "manifest.json")
        self.assertEqual(sdr._connection._process.returncode, 0)
        self.assertEqual(sdr.close(), manifest, "close() is repeatable after an abandon")

    def test_ea_16_an_exception_while_the_request_is_written_abandons_too(self) -> None:
        sdr = self.connect()
        stdin, stdout = self.interrupt(sdr, "stdin", "write"), sdr._connection._process.stdout
        with self.assertRaises(KeyboardInterrupt):
            sdr.sleep(1)
        # The server saw half a header and then the end of its input.
        self.departed(sdr, stdin, stdout)

    def test_ea_16_an_interruption_while_the_reply_body_is_read_abandons(self) -> None:
        sdr = self.connect()
        sdr.rx.capture(100, keep=True)  # a file can be read again; a capture in memory was read by `capture`
        written = [e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]
        stdin, stdout = sdr._connection._process.stdin, self.interrupt(sdr, "stdout", "read")
        with self.assertRaises(KeyboardInterrupt):
            sdr.read(written[0]["payload"]["artifact"])
        self.departed(sdr, stdin, stdout)

    def test_ea_16_an_interruption_while_the_body_is_read_into_the_buffer_abandons(self) -> None:
        sdr = self.connect()
        handle = sdr.rx.request(100)
        stdin, stdout = sdr._connection._process.stdin, self.interrupt(sdr, "stdout", "readinto")
        with self.assertRaises(KeyboardInterrupt):
            sdr.rx.result(handle)
        self.departed(sdr, stdin, stdout)

    def test_ea_16_close_after_an_interrupt_keeps_no_manifest_that_is_elsewhere(self) -> None:
        sdr = self.connect()
        self.interrupt(sdr, "stdout", "readline")
        with self.assertRaises(KeyboardInterrupt):
            sdr.sleep(10**6)
        sdr.__dict__["dir"] = os.path.join(self.runs, "on-another-host")  # the server's host holds its Manifest, not this one
        self.assertIsNone(sdr.close())
        self.assertIsNone(sdr.manifest_path)
        self.assertEqual(sdr._connection._process.returncode, 0)

    def test_ea_16_the_server_runs_in_a_session_of_its_own(self) -> None:
        with self.connect() as sdr:
            pid = sdr._connection._process.pid
            self.assertEqual(os.getsid(pid), pid, "the server leads a session of its own")
            self.assertNotEqual(os.getsid(pid), os.getsid(0))

    def test_ea_16_ctrl_c_to_the_client_group_does_not_kill_the_server(self) -> None:
        script = (
            "import ezsdr, sys\n"
            "with ezsdr.connect(runs_dir=sys.argv[1], rx={0: 0}) as sdr:\n"
            "    print(sdr.dir, flush=True)\n"
            "    sdr.sleep(10**6)\n"
        )
        env = dict(os.environ, PYTHONPATH=str(PYTHON_DIR), PYTHONDONTWRITEBYTECODE="1")
        child = subprocess.Popen(
            [sys.executable, "-c", script, self.runs], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, start_new_session=True,
        )
        try:
            directory = child.stdout.readline().strip()
            self.assertTrue(directory, "the child connected")
            # A SIGINT that lands just before the child blocks in its read is deferred until that read returns
            # (CPython sets a flag and does not wake the syscall), so Ctrl-C is pressed again until the child ends,
            # as a user would. The server holds the child's stderr, so `communicate` returns after both have exited.
            for _ in range(15):
                os.killpg(child.pid, signal.SIGINT)
                try:
                    child.communicate(timeout=3)
                    break
                except subprocess.TimeoutExpired:
                    continue
            self.assertIsNotNone(child.returncode, "the child ended")
        finally:
            if child.poll() is None:
                child.kill()
                child.communicate()
        # `client` when the signal came before the advance was written: either way the server lived to write it.
        written = json.loads((Path(directory) / "manifest.json").read_text(encoding="utf-8"))
        self.assertEqual(written["termination"]["reason"]["kind"], "stopped")
        self.assertIn(written["termination"]["reason"]["cause"]["kind"], ("client_disconnect", "client"))


class DepartureClose(unittest.TestCase):
    """What ``Session.close`` does after a call that ended while its reply was awaited, over a
    mocked connection (EA-16)."""

    ROOT = {"node": 0, "local": 1}
    DISCONNECTED = {"termination": {"reason": {"kind": "stopped", "cause": {"kind": "client_disconnect"}}}}

    def setUp(self) -> None:
        self.dir = tempfile.mkdtemp(prefix="ezsdr-python-")

    def tearDown(self) -> None:
        shutil.rmtree(self.dir, ignore_errors=True)

    def session(self, connection: object) -> ezsdr.Session:
        at = {"domain": self.ROOT, "ticks": 0}
        connected = {"run": "test", "dir": self.dir, "profile": {"bindings": {}}, "start_instant": at, "now": at, "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}}
        return ezsdr.Session(connection, connected)

    def writing(self, text: str) -> Mock:
        """A connection whose ``close`` (the wait for the server's exit) writes ``manifest.json``."""
        connection = Mock()
        connection.close.side_effect = lambda: (Path(self.dir) / "manifest.json").write_text(text, encoding="utf-8")
        return connection

    def test_ea_16_close_after_an_abandon_sends_no_finish_and_reads_after_the_exit(self) -> None:
        connection = self.writing(json.dumps(self.DISCONNECTED))
        connection.abandoned = True
        sdr = self.session(connection)
        self.assertEqual(sdr.close(), self.DISCONNECTED)
        connection.call.assert_not_called()
        connection.close.assert_called_once()

    def test_ea_16_close_reads_the_manifest_after_the_server_exited(self) -> None:
        connection = self.writing(json.dumps(self.DISCONNECTED))
        connection.abandoned = False
        connection.call.side_effect = ezsdr.ProtocolError("protocol", "the server has exited", {})
        sdr = self.session(connection)
        self.assertEqual(sdr.close(), self.DISCONNECTED)
        self.assertEqual(sdr.manifest_path, os.path.join(self.dir, "manifest.json"))

    def test_ea_16_close_after_an_abandon_leaves_no_manifest_when_none_is_readable(self) -> None:
        for written in (None, "{"):
            with self.subTest(written=written):
                connection = Mock() if written is None else self.writing(written)
                connection.abandoned = True
                sdr = self.session(connection)
                self.assertIsNone(sdr.close())
                self.assertIsNone(sdr.manifest_path)
                self.assertIsNone(sdr.close(), "and again")
                connection.call.assert_not_called()

    def test_ea_16_a_close_whose_own_finish_fails_raises_unless_a_manifest_was_written(self) -> None:
        connection = Mock()
        connection.abandoned = False
        connection.call.side_effect = ezsdr.ProtocolError("protocol", "the server has exited", {})
        with self.assertRaises(ezsdr.ProtocolError):
            self.session(connection).close()
        connection.close.assert_called_once()

    def test_ea_16_a_server_that_does_not_exit_is_killed_and_close_keeps_no_manifest(self) -> None:
        connection = object.__new__(ezsdr._client.Connection)
        connection.abandoned = True
        connection._process = Mock()
        connection._process.wait.side_effect = [subprocess.TimeoutExpired("ezsdr-server", 30), -9]
        sdr = self.session(connection)
        self.assertIsNone(sdr.close())
        connection._process.kill.assert_called_once_with()
        self.assertEqual(connection._process.wait.call_args_list, [unittest.mock.call(timeout=30), unittest.mock.call()])
        connection._process.stdout.close.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
