"""``ezsdr.run``: a declared Spec Run in a server of its own (#122; design/16-easy-api.md EA-14a, EA-16).

    cargo build -p ezsdr-server
    EZSDR_SERVER=<target>/debug/ezsdr-server python3 -m unittest discover -s python/tests

The classes over a mocked connection need no server; the ones against the real server fail naming how to build it (GY-7).
"""

from __future__ import annotations

import copy
import gc
import glob
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import unittest.mock
import warnings
from decimal import Decimal
from fractions import Fraction
from pathlib import Path
from unittest.mock import Mock

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

DOMAIN = {"node": 0, "local": 7}
CLAIM = "EA-7: radio: Failed to claim device 192.0.2.1"
HINT = "an earlier RunResult or Session of this process may still be open"

SPEC = {
    "version": 1,
    "requirements": {"vocabularies": [{"id": "radio", "major": 2}, {"id": "sink", "major": 1}]},
    "resources": {"radio": {"kind": "radio.device", "requires": {"radio.rx.c0.stream": {"kind": "eq", "value": 0}}}},
    "outputs": [{
        "id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 1000},
        "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64},
    }],
}


def infra(test: str, message: str) -> None:
    """A harness failure, marked so that the mutation runner does not count it as a kill."""
    os.write(2, f"EZSDR-INFRA: {test}: {message}\n".encode())


def whole(n: int = 5) -> dict:
    t = lambda k: {"domain": DOMAIN, "ticks": k}  # noqa: E731
    return {"id": "rec", "kind": "sink.capture", "uri": "file:///x/rec.sigmf-data", "size_bytes": n * 8, "contract": "ezsdr.stream.cf32",
            "continuity": [{"domain": DOMAIN, "channels": 1, "first": t(0), "end": t(n), "valid": [[{"start": t(0), "len": n}]], "gaps": [], "channel_gaps": []}]}


def manifest(artifacts: dict = None) -> dict:
    return {"termination": {"reason": {"kind": "completed"}}, "artifacts": artifacts or {}, "run": {"kind": "spec", "parent": None}}


class Bounded(unittest.TestCase):
    """A test that may block on the server ends the process, after the marker, when its bound expires (a hang is not a verdict)."""

    def setUp(self) -> None:
        name = self.id()

        def expire() -> None:
            infra(name, "the watchdog expired")
            os._exit(70)

        self._timer = threading.Timer(90, expire)
        self._timer.daemon = True
        self._timer.start()

    def tearDown(self) -> None:
        self._timer.cancel()


class Recording(ezsdr._client.Connection):
    """The real connection, remembered."""

    made: list = []

    def __init__(self, *args: object, **kwargs: object):
        super().__init__(*args, **kwargs)
        Recording.made.append(self)


class RunRequests(unittest.TestCase):
    def sent(self, *args: object, **kwargs: object) -> tuple:
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"manifest": manifest(), "path": "/runs/session-1-0/manifest.json"}, b"")
            result = ezsdr.run(*args, **kwargs)
            connection.assert_called_once()
            connection.return_value.call.assert_called_once()
            request, body = connection.return_value.call.call_args.args
            return result, request, body

    def test_the_request_is_one_run_op_after_hello(self) -> None:
        # P1: the connection is built once (its `hello` is its own); inputs go as sizes, `profile` and `duration_ns` only when given.
        result, request, body = self.sent(SPEC, inputs=[({}, b"abc"), ({}, b"de")])
        self.assertEqual(request, {"op": "run", "spec": SPEC, "inputs": [3, 2]})
        self.assertEqual(body, b"abcde")
        self.assertIsInstance(result, ezsdr.RunResult)
        self.assertEqual((result.manifest, result.path, result.entry), (manifest(), "/runs/session-1-0/manifest.json", None))
        self.assertEqual(result.termination, {"kind": "completed"})
        _, request, _ = self.sent(SPEC, {"version": 1}, duration=0.5)
        self.assertEqual(request, {"op": "run", "spec": SPEC, "inputs": [], "profile": {"version": 1}, "duration_ns": 500_000_000})
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"manifest": manifest()}, b"")
            self.assertIsNone(ezsdr.run(SPEC, server="/s", runs_dir="/r").path)
            connection.assert_called_once_with("/s", "/r")

    def test_ea_4_a_reply_member_left_out_is_read_as_null(self) -> None:
        # The server leaves `index`, `event` and `path` out when it has none (EA-4); `run`'s absent `path` is above.
        at = {"domain": DOMAIN, "ticks": 0}
        connected = {"run": "t", "dir": "", "profile": {"bindings": {}}, "start_instant": at, "now": at, "root_rate": {"num": 1, "den": 1},
                     "capture_memory_bytes": 1 << 30, "event_kinds": ["radio.TIME_ERROR"], "effective": {}}
        replies = {"wait_for": {"now": at, "horizon": at, "events": 0}, "run_child": {"entry": {"outcome": {"kind": "admitted"}}, "manifest": manifest()},
                   "finish": {"manifest": manifest()}, "status": {"now": at, "events": 0}, "events": {"events": [], "next": 0}}
        connection = Mock()
        connection.abandoned = False
        connection.call.side_effect = lambda request, *args: (replies[request["op"]], b"")
        sdr = ezsdr.Session(connection, connected)
        self.assertIsNone(sdr.wait_for(["radio.TIME_ERROR"], timeout=1))
        self.assertIsNone(sdr.run(SPEC, duration=1).path)
        sdr.close()
        self.assertEqual((sdr.manifest, sdr.manifest_path), (manifest(), None))

    def test_duration_is_rounded_as_session_run_rounds_it(self) -> None:
        # P2: one rounding, the one `Session.run` uses (both are ceil(s * 1e9) ns, EA-16 Seconds).
        at = {"domain": DOMAIN, "ticks": 0}
        connected = {"run": "t", "dir": "", "profile": {"bindings": {}}, "start_instant": at, "now": at, "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}}
        admitted = {"outcome": {"kind": "admitted"}}
        for duration in (0.02, 1.5e-9, Fraction(1, 3), Decimal("0.5"), 1, np.float32(0.1)):
            with self.subTest(duration=duration):
                connection = Mock()
                connection.abandoned = False
                connection.call.return_value = ({"entry": admitted, "manifest": manifest(), "path": None}, b"")
                ezsdr.Session(connection, connected).run(SPEC, duration=duration)
                child = connection.call.call_args.args[0]["duration_ns"]
                self.assertEqual(self.sent(SPEC, duration=duration)[1]["duration_ns"], child)

    def test_bad_arguments_raise_before_any_server_starts(self) -> None:
        # P3: the byte join and the duration are read before the server is spawned.
        cases = {
            "negative": {"duration": -1}, "nan": {"duration": float("nan")}, "string": {"duration": "1"}, "bool": {"duration": True},
            "past 2^64 ns": {"duration": 2e10}, "not pairs": {"inputs": [1]}, "data that is not bytes": {"inputs": [({}, "abc")]},
            # The request's own encoding (what `Connection.call` writes) is tried too: nothing is sent, so nothing is spawned.
            "a spec that is not JSON": {"spec": {"x": object()}}, "a NaN in the profile": {"profile": {"x": float("nan")}},
            "a lone surrogate": {"spec": {"x": "\ud800"}},
            "an integer above 64 bits": {"spec": {"x": [2**64]}}, "an integer below 64 bits": {"spec": {"x": -(2**63) - 1}},
        }
        for what, kwargs in cases.items():
            with self.subTest(what), unittest.mock.patch("ezsdr.session.Connection") as connection:
                with self.assertRaises((ValueError, TypeError)):
                    ezsdr.run(**{"spec": SPEC, **kwargs})
                connection.assert_not_called()


class RunOwnership(unittest.TestCase):
    def result(self) -> tuple:
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"manifest": manifest(), "path": None}, b"")
            return ezsdr.run(SPEC), connection.return_value

    def test_close_with_and_the_finalizer(self) -> None:
        # P4: one close, however it is reached; an OSError of it is not the caller's; the finalizer holds the connection, not the result.
        result, connection = self.result()
        result.close()
        result.close()
        connection.close.assert_called_once()
        result, connection = self.result()
        connection.close.side_effect = OSError(5, "EIO")
        result.close()
        connection.close.assert_called_once()
        result, connection = self.result()
        with result:
            connection.close.assert_not_called()
        connection.close.assert_called_once()
        result, connection = self.result()
        with self.assertRaises(RuntimeError):
            with result:
                raise RuntimeError("body")
        connection.close.assert_called_once()
        result, connection = self.result()
        del result
        gc.collect()
        connection.close.assert_called_once()
        result, connection = self.result()
        result.close()
        del result
        gc.collect()
        connection.close.assert_called_once()


    def test_an_interrupted_close_leaves_the_next_one_able_to_wait(self) -> None:
        # M4: the finalizer is consumed only once a close has waited, so a Ctrl-C inside the first wait does not make the server unreapable.
        result, connection = self.result()
        connection.close.side_effect = [KeyboardInterrupt(), None]
        with self.assertRaises(KeyboardInterrupt):
            result.close()
        result.close()
        result.close()
        self.assertEqual(connection.close.call_count, 2)


class RunRefusal(unittest.TestCase):
    def raised(self, error: BaseException, closing: BaseException = None) -> tuple:
        """What ``run`` raises when its ``call`` raises ``error``, and the order of the close and the raise."""
        events: list = []

        def close() -> None:
            events.append("closed")
            if closing is not None:
                raise closing

        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.side_effect = error
            connection.return_value.close.side_effect = close
            try:
                ezsdr.run(SPEC)
            except BaseException as caught:  # noqa: BLE001
                events.append("raised")
                return caught, events
        self.fail("run did not raise")

    def test_a_refusal_waits_for_the_exit_then_raises_with_the_claim_hint(self) -> None:
        # P5
        caught, events = self.raised(ezsdr.ServerError("refused", CLAIM, {}))
        self.assertEqual(events, ["closed", "raised"])
        self.assertIsInstance(caught, ezsdr.ServerError)
        self.assertEqual(caught.kind, "refused")
        self.assertTrue(str(caught).endswith("\n" + HINT), str(caught))
        caught, events = self.raised(ezsdr.ServerError("refused", "EA-14: a Run needs duration_ns", {}))
        self.assertEqual((str(caught), events), ("refused: EA-14: a Run needs duration_ns", ["closed", "raised"]))
        caught, events = self.raised(ezsdr.ProtocolError("protocol", "EA-4: " + CLAIM, {}))
        self.assertEqual((type(caught), str(caught), events), (ezsdr.ProtocolError, "protocol: EA-4: " + CLAIM, ["closed", "raised"]))

    def test_every_exception_waits_for_the_exit_before_it_propagates(self) -> None:
        # P6: also a KeyboardInterrupt, and a reply that lacks its manifest; a cleanup error never replaces the request's.
        for error in (KeyboardInterrupt(), RuntimeError("request")):
            for closing in (None, OSError(5, "EIO"), RuntimeError("close")):
                with self.subTest(error=error, closing=closing):
                    caught, events = self.raised(error, closing)
                    self.assertIs(caught, error)
                    self.assertEqual(events, ["closed", "raised"])
        events: list = []
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"path": None}, b"")
            connection.return_value.close.side_effect = lambda: events.append("closed")
            with self.assertRaises(KeyError):
                ezsdr.run(SPEC)
        self.assertEqual(events, ["closed"])


class RunReaders(unittest.TestCase):
    def test_read_pieces_and_capture_share_the_session_readers(self) -> None:
        # P7: the result reads through the one set of readers `Session` has, over the connection it owns.
        artifact = whole()
        data = np.arange(5, dtype=np.complex64).tobytes()
        sent: list = []
        cf32_spec = copy.deepcopy(SPEC)  # the output is fed from the cf32 view `rx0`: 8 bytes per sample
        cf32_spec["outputs"][0]["feed"]["port"]["port"] = "rx0"

        def call(request: dict, body: bytes = b"", into: object = None) -> tuple:
            sent.append(request)
            if request["op"] == "run":
                return {"manifest": {**manifest({"rec": [artifact]}), "spec": {"body": cf32_spec}}, "path": None}, b""
            if into is not None:
                into[:] = data
                return {"size": len(data)}, into
            return {"size": len(data)}, data

        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.side_effect = call
            result = ezsdr.run(SPEC)
            self.assertEqual(result.read(artifact), data)
            self.assertEqual(sent[-1], {"op": "read", "uri": artifact["uri"]})
            np.testing.assert_array_equal(result.capture("rec"), [np.arange(5, dtype=np.complex64)])
            pieces = result.pieces(artifact)
            self.assertEqual([(p.start["ticks"], p.samples.shape, p.invalid) for p in pieces], [(0, (1, 5), [[]])])
            np.testing.assert_array_equal(pieces[0].samples, [np.arange(5, dtype=np.complex64)])
            count = len(sent)
            with self.assertRaises(ezsdr.Error):
                result.capture("nothing")
            self.assertEqual(len(sent), count, "a wrong output name sends nothing")


class RunReadersSc16(unittest.TestCase):
    """What a result of a Spec reads an sc16 artifact as: the artifact says so, and the bytes are 4 per sample (EA-17)."""

    def test_a_result_reads_an_sc16_output_as_d_of_its_codes(self) -> None:
        n = 5
        codes = np.array([-32768, -1, 0, 1, 32767, 1234, -4321, 7, 32766, -32767], dtype="<i2")  # I and Q of five samples
        data = codes.tobytes()
        artifact = {**whole(n), "size_bytes": len(data), "contract": "ezsdr.stream.sc16"}
        step = np.uint32(0x38000100).view(np.float32)  # fl32(1/32767), written out here and not taken from the package
        expected = (codes.astype(np.float32) * step).view(np.complex64)
        self.assertEqual((len(data), len(expected)), (4 * n, n))

        def call(request: dict, body: bytes = b"", into: object = None) -> tuple:
            if request["op"] == "run":
                return {"manifest": {**manifest({"rec": [artifact]}), "spec": {"body": SPEC}}, "path": None}, b""
            into[:] = data
            return {"size": len(data)}, into

        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.side_effect = call
            result = ezsdr.run(SPEC)
            np.testing.assert_array_equal(result.capture("rec"), [expected])
            (piece,) = result.pieces(artifact)
            np.testing.assert_array_equal(piece.samples, [expected])
            self.assertEqual((piece.samples.dtype, result.capture("rec").dtype), (np.complex64, np.complex64))

    def test_two_outputs_of_different_views_are_read_each_at_its_own_width(self) -> None:
        # An sc16 and a cf32 artifact, both `capture_1`: nothing in their names tells which is which, and each states its contract.
        codes = np.array([-32768, -1, 0, 1, 32767, 1234, -4321, 7, 32766, -32767], dtype="<i2")
        step = np.uint32(0x38000100).view(np.float32)
        d = (codes.astype(np.float32) * step).view(np.complex64)
        cf32 = np.arange(5, dtype=np.complex64)
        wide = copy.deepcopy(SPEC)
        wide["outputs"].append({**copy.deepcopy(SPEC["outputs"][0]), "id": "x_rec"})
        wide["outputs"][1]["feed"]["port"]["port"] = "rx0"
        a16 = {**whole(5), "id": "capture_1", "uri": "mem:0:1:2-3/rec/capture_1", "size_bytes": 20, "contract": "ezsdr.stream.sc16"}
        a32 = {**whole(5), "id": "capture_1", "uri": "mem:0:1:2-3/x_rec/capture_1", "size_bytes": 40}
        x_own = {**whole(5), "id": "x_rec", "uri": "file:///x/x_rec.sigmf-data", "size_bytes": 40}
        bytes_of = {a16["uri"]: codes.tobytes(), a32["uri"]: cf32.tobytes(), x_own["uri"]: cf32.tobytes()}

        def call(request: dict, body: bytes = b"", into: object = None) -> tuple:
            if request["op"] == "run":
                return {"manifest": {**manifest({"rec": [a16], "x_rec": [a32, x_own]}), "spec": {"body": wide}}, "path": None}, b""
            data = bytes_of[request["uri"]]
            into[:] = data
            return {"size": len(data)}, into

        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.side_effect = call
            result = ezsdr.run(SPEC)
            np.testing.assert_array_equal(result.pieces(a16)[0].samples, [d])
            np.testing.assert_array_equal(result.pieces(a32)[0].samples, [cf32])
            np.testing.assert_array_equal(result.capture("x_rec", 1), [cf32])

    def test_an_artifact_the_run_did_not_write_is_refused_before_a_read(self) -> None:
        sent: list = []

        def call(request: dict, body: bytes = b"", into: object = None) -> tuple:
            sent.append(request["op"])
            return {"manifest": {**manifest({"rec": [whole()]}), "spec": {"body": SPEC}}, "path": None}, b""

        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.side_effect = call
            result = ezsdr.run(SPEC)
            with self.assertRaises(ezsdr.Error) as raised:
                result.pieces({**whole(), "uri": "file:///x/other.sigmf-data"})
            self.assertIn("is not an artifact this Run wrote", str(raised.exception))
            self.assertEqual(sent, ["run"], "nothing was read")

    def test_a_gap_in_a_result_capture_names_the_result_as_the_reader(self) -> None:
        partial = {**whole(), "partial": True}
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"manifest": {**manifest({"rec": [partial]}), "spec": {"body": SPEC}}, "path": None}, b"")
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                ezsdr.run(SPEC).capture("rec")
        self.assertIn("result.pieces(e.artifact)", str(raised.exception))
        self.assertNotIn("sdr.pieces", str(raised.exception))


class ConnectionClose(unittest.TestCase):
    def test_wait_runs_whatever_stdin_close_raises(self) -> None:
        # P13 (1): `wait` and the closing of `stdout` happen, and the error propagates after them.
        connection = object.__new__(ezsdr._client.Connection)
        connection._process = Mock()
        connection._process.stdin.closed = False
        connection._process.stdin.close.side_effect = OSError(5, "EIO")
        connection._process.wait.return_value = 0
        with self.assertRaises(OSError):
            connection.close()
        connection._process.wait.assert_called_once_with(timeout=30)
        connection._process.stdout.close.assert_called_once_with()
        connection._process.stdin.close.side_effect = BrokenPipeError()
        self.assertEqual(connection.close(), 0)


class Real(Bounded):
    def setUp(self) -> None:
        super().setUp()
        ezsdr._client.find_server()  # fails with the build instruction when absent
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")
        Recording.made = []
        patch = unittest.mock.patch("ezsdr.session.Connection", Recording)
        patch.start()
        self.addCleanup(patch.stop)
        self.addCleanup(self.reap)

    def reap(self) -> None:
        for connection in Recording.made:
            if connection._process.poll() is None:
                connection._process.kill()
                connection._process.wait()
        shutil.rmtree(self.runs, ignore_errors=True)

    def process(self, result: ezsdr.RunResult) -> subprocess.Popen:
        return result._session._connection._process


class RunReal(Real):
    def transmitting(self, schedule: list, reference: dict) -> dict:
        """SPEC with a transmit channel, a waveform and a schedule."""
        spec = copy.deepcopy(SPEC)
        spec["resources"]["radio"]["requires"]["radio.tx.c0.stream"] = {"kind": "eq", "value": 0}
        return dict(spec, inputs=[reference], schedule=schedule)

    def test_ea_14a_a_profile_that_writes_no_version_runs_and_the_manifest_says_what_ran(self) -> None:
        with ezsdr.connect(runs_dir=self.runs) as sdr:
            profile = copy.deepcopy(sdr.profile)
        del profile["bindings"]["rec"]["feed"]
        for binding in profile["bindings"].values():
            binding["module"].pop("version")
            binding.get("profile", {}).pop("version", None)
        for placement in profile["placements"]["links"]:
            placement["link"].pop("version")
        with ezsdr.run(SPEC, profile, duration=0.01, runs_dir=self.runs) as result:
            modules = result.manifest["modules"]
        ran = {m["module"]["id"]: (m["module"]["version"], m["profile"] and m["profile"]["version"]) for m in modules}
        self.assertEqual(ran["ezsdr.radio.mock"], ({"major": 2, "minor": 0, "patch": 0}, {"major": 0, "minor": 1, "patch": 0}))
        self.assertEqual(ran["ezsdr.sink.capture"], ({"major": 1, "minor": 2, "patch": 0}, None))

    def test_a_spec_run_and_its_capture_on_the_default_profile(self) -> None:
        # P8
        with ezsdr.run(SPEC, duration=0.01, runs_dir=self.runs) as result:
            self.assertEqual(result.capture("rec").shape, (1, 1000))
            self.assertEqual(result.termination, {"kind": "stopped", "cause": {"kind": "client"}})
            self.assertEqual((result.manifest["run"]["kind"], result.manifest["run"]["parent"]), ("spec", None))
            self.assertTrue(Path(result.path).is_file())
            self.assertEqual(Path(result.path).parent.parent, Path(self.runs))
        self.assertEqual(self.process(result).returncode, 0)

    def test_ea_16_a_waveform_document_is_a_run_input(self) -> None:
        reference, data = ezsdr.waveform(np.zeros(100, np.complex64))
        with ezsdr.run(dict(SPEC, inputs=[reference]), inputs=[(reference, data)], duration=0.01, runs_dir=self.runs) as result:
            self.assertEqual(result.manifest["inputs"], [reference])

    def test_rm_16_a_burst_past_the_end_raises_and_one_in_flight_is_sent(self) -> None:
        reference, data = ezsdr.waveform(np.zeros(100, np.complex64))
        for late, end in ((1_000_000, 0.02), (25_000, 0.02), (1_000_000, None)):
            burst = {"kind": "tx_burst", "target": ezsdr.Target.resource("radio", "tx/s0"), "waveform": reference, "repeat": False, "late_policy": "drop_and_flag"}
            schedule = [{"at": {"clock": "radio", "offset_ticks": late}, "action": burst}]
            schedule += [] if end else [{"at": {"clock": "radio", "offset_ticks": 5_000}, "action": {"kind": "stop"}}]
            with self.subTest(late=late, end=end):
                run = lambda: ezsdr.run(self.transmitting(schedule, reference), inputs=[(reference, data)], duration=end, runs_dir=self.runs)  # noqa: E731
                if late == 25_000:
                    # The radio had it in flight at the end (radio.timing.tx_in_flight_ns, 10 ms).
                    with run() as sent:
                        self.assertEqual([len(s["content"]) for s in sent.manifest["sections"] if s["name"] == "ezsdr.radio.mock.bursts"], [1])
                    continue
                with self.assertRaisesRegex(ezsdr.Rejected, r"^1 scheduled operation\(s\) were refused: RM-16: the Run ended before the burst began$") as raised:
                    run()
                raised.exception.result.close()
        with self.assertRaisesRegex(ezsdr.Rejected, r"^2 scheduled operation\(s\) were refused: RM-16: the Run ended before the burst began \(2 times\)$") as raised:
            ezsdr.run(self.transmitting([dict(schedule[0], at={"clock": "radio", "offset_ticks": k}) for k in (1_000_000, 2_000_000)], reference), inputs=[(reference, data)], duration=0.02, runs_dir=self.runs)
        raised.exception.result.close()

    def test_rm_16_a_session_closed_before_its_booked_send_warns(self) -> None:
        for stopped in (False, True):
            with self.subTest(stopped=stopped), warnings.catch_warnings(record=True) as given:
                warnings.simplefilter("always")
                with ezsdr.connect(runs_dir=self.runs, tx={0: 0}) as sdr:
                    sdr.tx.send(np.zeros(100, np.complex64), at=sdr.after(5), wait=False)
                    if stopped:
                        sdr.tx.stop()
                self.assertEqual(["the Run ended before the burst began" in str(w.message) for w in given], [] if stopped else [True])

    def test_the_same_spec_as_a_child_has_one_hash_and_the_same_samples(self) -> None:
        # P9
        with ezsdr.run(SPEC, duration=0.01, runs_dir=self.runs) as top:
            captured = top.capture("rec")
        with ezsdr.connect(runs_dir=self.runs, rx={0: 0}) as sdr:
            child = sdr.run(copy.deepcopy(SPEC), duration=0.01)
            self.assertEqual(child.manifest["spec"]["hash"], top.manifest["spec"]["hash"])
            np.testing.assert_array_equal(child.capture("rec"), captured)

    def test_a_refusal_ends_the_server_before_it_raises(self) -> None:
        # P10: no duration and no Stop; a document that does not parse.
        for spec, kwargs in ((SPEC, {}), ({}, {"duration": 0.01})):
            with self.subTest(spec=spec):
                with self.assertRaises(ezsdr.ServerError) as raised:
                    ezsdr.run(spec, runs_dir=self.runs, **kwargs)
                self.assertEqual(raised.exception.kind, "refused")
                self.assertEqual(Recording.made[-1]._process.returncode, 0)

    def test_a_dropped_result_ends_its_server(self) -> None:
        # P11
        result = ezsdr.run(SPEC, duration=0.01, runs_dir=self.runs)
        process = self.process(result)
        del result
        gc.collect()
        self.assertEqual(process.returncode, 0)

    def test_the_constructor_reaps_its_server_when_hello_is_interrupted(self) -> None:
        # What this pins is `Connection.__init__`'s own cleanup: an interrupt in its `hello`, after the process exists, leaves no server running. The window after the constructor returns is not exercised (it is bytecode-level and accepted, see the comment in `ezsdr.run`).
        class Interrupted(Recording):
            def call(self, request: dict, body: bytes = b"", into: object = None) -> tuple:
                Recording.made.append(self)
                raise KeyboardInterrupt

        with unittest.mock.patch("ezsdr.session.Connection", Interrupted):
            with self.assertRaises(KeyboardInterrupt):
                ezsdr.run(SPEC, duration=0.01, runs_dir=self.runs)
        self.assertEqual(Recording.made[-1]._process.returncode, 0)

    def test_a_cleanup_error_still_reaps_the_child(self) -> None:
        # P13 (2): the refusal reply leaves stdin open, so closing it is reached; it raises, the child is reaped all the same.
        class BadClose:
            def __init__(self, stream: object):
                self._stream = stream

            def __getattr__(self, name: str) -> object:
                return getattr(self._stream, name)

            def close(self) -> None:
                self._stream.close()
                raise OSError(5, "EIO")

        class Failing(Recording):
            def __init__(self, *args: object, **kwargs: object):
                super().__init__(*args, **kwargs)
                self._process.stdin = BadClose(self._process.stdin)

        with unittest.mock.patch("ezsdr.session.Connection", Failing):
            with self.assertRaises(ezsdr.ServerError):
                ezsdr.run(SPEC, runs_dir=self.runs)  # no duration and no Stop: refused
        self.assertEqual(Recording.made[-1]._process.returncode, 0)


class RunInterrupt(Real):
    def test_ctrl_c_mid_run_waits_for_the_server_and_leaves_a_client_disconnect_manifest(self) -> None:
        # P12: a virtual 10^6 s of a streaming receive cannot end by itself during the test, so the only end the Manifest can
        # carry is the client's departure; the signal goes once the capture's metadata shows that the Run is driving.
        name = self.id()
        sent = threading.Event()

        def interrupt() -> None:
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                if glob.glob(os.path.join(self.runs, "session-*", "*.sigmf-meta")):
                    sent.set()
                    os.kill(os.getpid(), signal.SIGINT)
                    return
                time.sleep(0.02)
            infra(name, "no capture metadata appeared within 60 s")
            os.kill(os.getpid(), signal.SIGINT)

        thread = threading.Thread(target=interrupt, daemon=True)
        thread.start()
        with self.assertRaises(KeyboardInterrupt):
            ezsdr.run(SPEC, duration=1e6, runs_dir=self.runs)
        thread.join()
        self.assertTrue(sent.is_set(), "the interrupt came from the helper's timeout")
        self.assertEqual(Recording.made[-1]._process.returncode, 0)
        written = json.loads(Path(glob.glob(os.path.join(self.runs, "session-*", "manifest.json"))[0]).read_text())
        self.assertEqual(written["termination"]["reason"], {"kind": "stopped", "cause": {"kind": "client_disconnect"}})
        with ezsdr.run(SPEC, duration=0.01, runs_dir=self.runs) as again:
            self.assertEqual(again.capture("rec").shape, (1, 1000))


if __name__ == "__main__":
    unittest.main()
