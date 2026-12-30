"""A capture held in the Session's memory, and what is done with it (note 53, S4; spec 16 EA-16, EA-17), run against ezsdr-server.

    cargo build -p ezsdr-server
    EZSDR_SERVER=<target>/debug/ezsdr-server python3 -m unittest discover -s python/tests

``CaptureInMemory`` goes through the server; ``WholeCapture`` and ``Pieces`` judge hand-built artifacts and read no server.
"""

from __future__ import annotations

import copy
import json
import shutil
import sys
import tempfile
import time
import types
import unittest
import unittest.mock
import warnings
from pathlib import Path
from unittest.mock import Mock

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

CHUNK = 64 * 1024
SAMPLES_PER_CHUNK = CHUNK // 4  # the default recorder is fed from the sc16 view: 4 bytes per sample (EA-9)
CF32_PER_CHUNK = CHUNK // 8  # a recorder fed from the cf32 view: 8 bytes per sample
SC16_STEP = np.uint32(0x38000100).view(np.float32)  # fl32(1/32767), written out so that a rule change turns the tests red


def d_of(raw: bytes) -> np.ndarray:
    """The complex64 values of sc16 bytes by ``D(q) = q · fl32(1/32767)``, written here and not taken from the package (RM-2)."""
    return (np.frombuffer(raw, dtype="<i2").astype(np.float32) * SC16_STEP).view(np.complex64)


def failing_once(name: str) -> unittest.mock._patch:
    """``ezsdr.session.np`` with ``name`` raising ``MemoryError`` on its first call: the array a result is decoded into cannot be allocated."""
    class Proxy:
        failed = False

        def __getattr__(self, attribute: str) -> object:
            return getattr(np, attribute)

    def fail_first(*args: object, **kwargs: object) -> object:
        if not Proxy.failed:
            Proxy.failed = True
            raise MemoryError
        return getattr(np, name)(*args, **kwargs)

    setattr(Proxy, name, staticmethod(fail_first))
    return unittest.mock.patch.object(ezsdr.session, "np", Proxy())


def ops_sent(sdr: ezsdr.Session) -> list:
    """The ops the Session sends from now on, in order."""
    sent: list = []
    call = sdr._connection.call
    sdr._connection.call = lambda request, *args, **kw: (sent.append(request["op"]), call(request, *args, **kw))[1]
    return sent


class CaptureInMemory(unittest.TestCase):
    def setUp(self) -> None:
        ezsdr._client.find_server()  # fails with the build instruction when absent
        self.runs = tempfile.mkdtemp(prefix="ezsdr-python-")

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self, profile: dict = None, **kwargs: object) -> ezsdr.Session:
        kwargs.setdefault("rx", {0: 0})
        return ezsdr.connect(profile, runs_dir=self.runs, **kwargs)

    def two_recorders(self) -> dict:
        """The default profile (its recorder is fed from ``rx0_sc16``) with a second recorder fed from the cf32 view of ``rx1``."""
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        binding = copy.deepcopy(profile["bindings"]["rec"])
        binding["selector"]["dir"] = str(Path(self.runs) / "captures-1")
        binding["feed"]["port"]["port"] = "rx1"
        profile["bindings"]["rec1"] = binding
        link = copy.deepcopy(profile["placements"]["links"][0])
        link["from"]["port"], link["to"]["component"] = "rx1", "rec1"
        profile["placements"]["links"].append(link)
        return profile

    def cf32_recorder(self) -> dict:
        """The default profile with its recorder fed from the cf32 view ``rx0``."""
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["bindings"]["rec"]["feed"]["port"]["port"] = "rx0"
        profile["placements"]["links"][0]["from"]["port"] = "rx0"
        return profile

    def faulted(self, *faults: dict) -> dict:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["environment"]["sim.faults"] = list(faults)
        return profile

    def written(self, sdr: ezsdr.Session) -> list:
        return [e["payload"]["artifact"] for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]

    def test_ea_17_a_capture_is_held_in_memory_by_default(self) -> None:
        with self.connect() as sdr:
            y = sdr.rx.capture(1000)
            self.assertEqual((y.shape, y.dtype), ((1000,), np.complex64))
            self.assertEqual([p.name for p in Path(sdr.dir).rglob("*") if p.is_file()], [], "no file in the Session directory")
        self.assertEqual([e["action"].get("verb") for e in sdr.manifest["action_log"]], ["capture"])
        self.assertEqual(sdr.manifest["action_log"][0]["action"]["params"], {"sink.capture_samples": 1000, "sink.in_memory": True})
        (artifact,) = sdr.manifest["artifacts"]["rec"]
        self.assertRegex(artifact["uri"], "^mem:[^/]+/rec/")

    def test_ea_17_keep_writes_a_file(self) -> None:
        with self.connect() as sdr:
            y = sdr.rx.capture(1000, keep=True)
            self.assertEqual(y.shape, (1000,))
            self.assertEqual(sorted(p.suffix for p in Path(sdr.dir).rglob("*") if p.is_file()), [".sigmf-data", ".sigmf-meta"])
        self.assertEqual([e["action"].get("verb") for e in sdr.manifest["action_log"]], ["capture"])
        self.assertEqual(sdr.manifest["action_log"][0]["action"]["params"], {"sink.capture_samples": 1000})
        (artifact,) = sdr.manifest["artifacts"]["rec"]
        self.assertTrue(artifact["uri"].startswith("file://"), artifact["uri"])

    def test_ea_17_a_request_in_memory_and_one_to_a_file_share_one_queue(self) -> None:
        with self.connect() as sdr:
            first, second = sdr.rx.request(1000), sdr.rx.request(1500, keep=True)
            b, a = sdr.rx.result(second), sdr.rx.result(first)
            self.assertEqual((a.shape, b.shape), ((1000,), (1500,)))
        spans = [(c["first"]["ticks"], c["end"]["ticks"]) for c in (art["continuity"][0] for art in sdr.manifest["artifacts"]["rec"])]
        self.assertEqual(spans[0][1], spans[1][0], "the file capture starts where the capture in memory ends")

    def test_ea_17_pipelined_requests_over_half_the_memory_are_all_returned(self) -> None:
        # Fable M1, as a user writes it: a capture is charged for what it has written, so the second request's start does not evict the first.
        n = 6 * SAMPLES_PER_CHUNK  # 6 of 10 chunks each
        with self.connect(capture_memory=10 * CHUNK) as sdr:
            h1, h2 = sdr.rx.request(n), sdr.rx.request(n)
            self.assertEqual(sdr.rx.result(h1).shape, (n,))
            self.assertEqual(sdr.rx.result(h2).shape, (n,))

    def test_ea_17_a_capture_over_the_memory_is_refused_before_it_is_sent(self) -> None:
        # Charged in whole 64 KiB chunks against ⌊capture_memory / 64 KiB⌋ chunks, with every channel of the stream.
        tail = "can hold; pass keep=True to write it to a file, or connect(capture_memory=...)"
        cases = [
            (2 * CHUNK, 1, 2 * SAMPLES_PER_CHUNK, None),
            (2 * CHUNK, 1, 2 * SAMPLES_PER_CHUNK + 1, "EA-17: a capture of 32769 samples × 1 channel needs 131076 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 131072 bytes (2 chunks of 64 KiB) "),
            # 65 540 bytes < 66 536, but two chunks in one
            (CHUNK + 1000, 1, SAMPLES_PER_CHUNK + 1, "EA-17: a capture of 16385 samples × 1 channel needs 65540 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 66536 bytes (1 chunk of 64 KiB) "),
            (CHUNK + 1000, 1, SAMPLES_PER_CHUNK, None),
            # a memory below one chunk holds nothing
            (CHUNK - 1, 1, 1, "EA-17: a capture of 1 sample × 1 channel needs 4 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65535 bytes (0 chunks of 64 KiB) "),
            # both channels count
            (CHUNK, 2, SAMPLES_PER_CHUNK, "EA-17: a capture of 16384 samples × 2 channels needs 131072 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65536 bytes (1 chunk of 64 KiB) "),
            (2 * CHUNK, 2, SAMPLES_PER_CHUNK, None),
        ]
        for memory, channels, n, refused in cases:
            with self.subTest(memory=memory, channels=channels, n=n):
                with self.connect(rx={0: list(range(channels))}, capture_memory=memory) as sdr:
                    rx = sdr.rx  # reaching it asks the server; the refusal itself sends no frame
                    sent = ops_sent(sdr)
                    if refused:
                        with self.assertRaises(ezsdr.Error) as raised:
                            rx.request(n)
                        self.assertEqual(str(raised.exception), refused + tail)
                        self.assertEqual(sent, [], "not a frame reaches the server")
                    else:
                        self.assertEqual(rx.result(rx.request(n)).shape, (channels, n))
                if refused:
                    self.assertEqual(sdr.manifest["action_log"], [], "nothing is logged")

    def test_ea_17_the_charge_is_the_bytes_per_sample_of_the_view_the_recorder_is_fed_from(self) -> None:
        # EA-17b: the default recorder (rx0_sc16) is charged 4 bytes a sample, a recorder fed from the cf32 view 8, in whole chunks.
        tail = "can hold; pass keep=True to write it to a file, or connect(capture_memory=...)"
        with self.connect(capture_memory=CHUNK) as sdr:
            self.assertEqual(sdr.rx.result(sdr.rx.request(SAMPLES_PER_CHUNK)).shape, (SAMPLES_PER_CHUNK,), "a chunk of sc16 samples fits one chunk")
        with self.connect(self.cf32_recorder(), capture_memory=CHUNK) as sdr:
            rx = sdr.rx
            with self.assertRaises(ezsdr.Error) as raised:
                rx.request(CF32_PER_CHUNK + 1)
            self.assertEqual(
                str(raised.exception),
                "EA-17: a capture of 8193 samples × 1 channel needs 65544 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65536 bytes (1 chunk of 64 KiB) " + tail,
            )
            self.assertEqual(rx.result(rx.request(CF32_PER_CHUNK)).shape, (CF32_PER_CHUNK,))

    def test_ea_17_the_same_capture_is_sent_with_keep(self) -> None:
        n = 2 * SAMPLES_PER_CHUNK + 1
        with self.connect(capture_memory=2 * CHUNK) as sdr:
            with self.assertRaises(ezsdr.Error):
                sdr.rx.capture(n)
            events = sdr._status()["events"]
            self.assertEqual(sdr.rx.capture(n, keep=True).shape, (n,))
            self.assertGreater(sdr._status()["events"], events)
        self.assertEqual([e["action"]["verb"] for e in sdr.manifest["action_log"]], ["capture"])

    def test_ea_17_a_gap_is_a_capture_gap_and_nothing_is_read(self) -> None:
        profile = self.faulted({"at_ns": 4_000_000, "fault": "rx_overflow", "target": "radio"})
        with self.connect(profile) as sdr:
            sdr.sleep(0.001)  # connect returned 1 ms in (EA-16i): now at a block boundary, 2 ms before the fault at 4 ms
            handle = sdr.rx.request(5000)
            sent = ops_sent(sdr)
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.result(handle)
            self.assertNotIn("read", sent)
            self.assertIsInstance(raised.exception, ezsdr.Error)
            artifact = raised.exception.artifact
            self.assertRegex(artifact["uri"], "^mem:[^/]+/rec/")
            self.assertIn("gap", str(raised.exception))
            pieces = sdr.pieces(artifact)  # the bytes were still in the store
            self.assertEqual([p.samples.shape for p in pieces], [(2000,), (3000,)])

    def test_ea_17_a_partial_capture_is_a_capture_gap_and_pieces_returns_what_was_taken(self) -> None:
        with self.connect() as sdr:
            handle = sdr.rx.request(20_000)
            sdr.sleep(0.005)
            sdr.stop(ezsdr.Target.output("rec"))
            sent = ops_sent(sdr)
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.result(handle)
            self.assertNotIn("read", sent)
            self.assertIn("partial", str(raised.exception))
            (piece,) = sdr.pieces(raised.exception.artifact)
            self.assertTrue(0 < len(piece.samples) < 20_000)
            self.assertEqual(piece.invalid, [[]])

    def test_ea_17_pieces_split_at_a_gap_and_at_a_restart(self) -> None:
        profile = self.faulted({"at_ns": 4_000_000, "fault": "rx_overflow", "target": "radio"})
        with self.connect(profile) as sdr:
            sdr.sleep(0.001)  # connect returned 1 ms in (EA-16i): now at a block boundary, 2 ms before the fault at 4 ms
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.capture(5000, keep=True)
            artifact = raised.exception.artifact
            (m,) = artifact["continuity"]
            gap = m["gaps"][0]
            pieces = sdr.pieces(artifact)
            self.assertEqual([(p.start["ticks"], len(p.samples)) for p in pieces], [(m["first"]["ticks"], 2000), (gap["start"]["ticks"] + gap["len"], 3000)])
            self.assertEqual({json.dumps(p.start["domain"], sort_keys=True) for p in pieces}, {json.dumps(m["domain"], sort_keys=True)})
            np.testing.assert_array_equal(np.concatenate([p.samples for p in pieces]), d_of(sdr.read(artifact)))
        with self.connect() as sdr:
            handle = sdr.rx.request(20_000, keep=True)
            sdr.sleep(0.005)
            sdr.rx.stop()
            sdr.sleep(0.002)
            sdr.rx.start()
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.result(handle)
            artifact = raised.exception.artifact
            self.assertIn("SampleClocks", str(raised.exception))
            first, second = artifact["continuity"]
            pieces = sdr.pieces(artifact)
            self.assertEqual([p.start for p in pieces], [first["first"], second["first"]])
            self.assertNotEqual(pieces[0].start["domain"], pieces[1].start["domain"])
            self.assertEqual(sum(len(p.samples) for p in pieces) * 4, artifact["size_bytes"])
            np.testing.assert_array_equal(np.concatenate([p.samples for p in pieces]), d_of(sdr.read(artifact)))

    def test_ea_17_pieces_of_a_capture_in_memory_are_read_once_and_of_a_file_again(self) -> None:
        with self.connect() as sdr:
            sdr.rx.request(1000)
            memory = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            sdr.rx.request(1000, keep=True)
            kept = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            (piece,) = sdr.pieces(memory)
            self.assertEqual(piece.samples.shape, (1000,))
            with self.assertRaises(ezsdr.ServerError) as raised:
                sdr.pieces(memory)
            self.assertEqual(raised.exception.kind, "not_held")
            self.assertIn("read once", str(raised.exception))
            np.testing.assert_array_equal(sdr.pieces(kept)[0].samples, sdr.pieces(kept)[0].samples)
            self.assertFalse(sdr._connection.abandoned, "the Session continues")

    def test_ea_13_a_capture_in_memory_is_read_once_by_result(self) -> None:
        with self.connect() as sdr:
            handle = sdr.rx.request(1000)
            self.assertEqual(sdr.rx.result(handle).shape, (1000,))
            with self.assertRaises(ezsdr.ServerError) as raised:
                sdr.rx.result(handle)
            self.assertEqual(raised.exception.kind, "not_held")
            self.assertIn("read once", raised.exception.message)
            with self.assertRaises(ezsdr.ServerError) as again:
                sdr.read(self.written(sdr)[0])
            self.assertEqual(again.exception.kind, "not_held")

    def test_ea_13_an_evicted_capture_is_not_held_even_after_a_capture_gap(self) -> None:
        # Fable m1: a capture the client was refused can be evicted before `pieces` reads it, and says so.
        profile = self.faulted({"at_ns": 2_000_000, "fault": "rx_overflow", "target": "radio"})
        with self.connect(profile, capture_memory=2 * CHUNK) as sdr:
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.result(sdr.rx.request(5000))  # one chunk, held
            later = [sdr.rx.request(5000), sdr.rx.request(5000)]  # one chunk each, read by nobody: the second needs the oldest's
            sdr.sleep(0.5)
            self.assertEqual(len(self.written(sdr)), 3)
            with self.assertRaises(ezsdr.ServerError) as lost:
                sdr.pieces(raised.exception.artifact)
            self.assertEqual(lost.exception.kind, "not_held")
            self.assertIn("evicted", lost.exception.message)
            self.assertEqual(len(later), 2)

    def test_ea_17_a_timed_out_request_that_never_started_is_cancelled_on_the_server(self) -> None:
        # Q1: the request is cancelled, so it produces no artifact now or later; the Manifest records the cancel and the refusal it caused (HD-11, HD-14).
        with self.connect() as sdr:
            sdr.sleep(0.001)  # to the 2 ms block boundary (connect returned 1 ms in): the timeout ends before the next block is delivered
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                sdr.rx.capture(20_000, timeout=0.001)
            self.assertIsNone(raised.exception.artifact)
            self.assertEqual(sdr.rx.capture(100).shape, (100,), "the queue is empty: the next request is its own")
            self.assertEqual(len(self.written(sdr)), 1, "the cancelled request wrote nothing")
            refused = [e["payload"] for e in sdr.events() if e["kind"] == ezsdr.session.REQUEST_REJECTED]
        self.assertEqual([r["reason"] for r in refused], ["HD-11: cancelled by action 2"])
        log = [(e["action"].get("verb"), e["action"].get("params")) for e in sdr.manifest["action_log"]]
        self.assertEqual(log[:2], [("capture", {"sink.capture_samples": 20_000, "sink.in_memory": True}), ("cancel", {"sink.request": 1})])

    def test_ea_17_a_timed_out_request_that_had_started_returns_the_partial_in_the_exception(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                sdr.rx.capture(20_000, timeout=0.005)
            artifact = raised.exception.artifact
            self.assertTrue(artifact["partial"])
            self.assertLess(artifact["size_bytes"], 20_000 * 4)
            (piece,) = sdr.pieces(artifact)
            self.assertEqual(piece.samples.shape, (artifact["size_bytes"] // 4,))
            end = artifact["continuity"][0]["end"]["ticks"]
            status = sdr._status()
            (clock,) = [c for c in status["sample_clocks"] if (c.get("stream") or {}).get("path") == "radio/rx/s0"]
            per = clock["root_ticks_per_tick"]["num"] // clock["root_ticks_per_tick"]["den"]
            now = -(-(status["now"]["ticks"] - clock["origin"]["ticks"]) // per)  # the sample the request's instant is at
            self.assertEqual(sdr.rx.capture(100).shape, (100,))
        second = sdr.manifest["artifacts"]["rec"][1]["continuity"][0]["first"]["ticks"]
        self.assertEqual(second, max(end, now), "the next request starts where the partial ended, or at its own instant when that is later: never inside the partial")

    def test_ea_17_a_cancel_is_deterministic_and_comes_a_timeout_after_the_request(self) -> None:
        # RS-42: the same script cancels at the same Run time and records the same bytes; the cancel is admitted `timeout` after the request (the wait advanced the Run by it).
        def run(pause: float) -> tuple:
            with self.connect() as sdr:
                sdr.rx.request(500)  # another requester's, answered inside the wait: a foreign answer before the deadline
                with self.assertRaises(ezsdr.CaptureTimeout):
                    sdr.rx.capture(20_000, timeout=0.005)
                time.sleep(pause)  # host time passes, once longer than the timeout and once not at all, inside the script: the Run's time does not (F1-17b)
                sdr.rx.capture(100)
            log = [(e["time"], e["action"], e["outcome"]["kind"]) for e in sdr.manifest["action_log"]]
            return log, [{k: a[k] for k in ("id", "hash", "size_bytes", "partial", "continuity")} for a in sdr.manifest["artifacts"]["rec"]]

        first, second = run(0), run(0.02)
        self.assertEqual(first, second)
        request, cancel = first[0][1:3]
        self.assertEqual((request[1]["verb"], cancel[1]["verb"]), ("capture", "cancel"))
        self.assertEqual(request[1]["params"], {"sink.capture_samples": 20_000, "sink.in_memory": True}, "the request that timed out, not the foreign one")
        self.assertEqual(cancel[0]["ticks"] - request[0]["ticks"], 5_000_000, "5 ms of the 1 GHz root")

    def test_ea_17_repeated_timeouts_leave_one_rejection_each(self) -> None:
        # KL-48: each cancelled request that had not started is answered once, under its own id; a Stop of the output discards what is left (HD-11).
        with self.connect() as sdr:
            later = sdr.after(10)
            for _ in range(3):
                with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                    sdr.rx.capture(100, at=later, timeout=0.05)
                self.assertIsNone(raised.exception.artifact)
            refused = [e for e in sdr.events() if e["kind"] == ezsdr.session.REQUEST_REJECTED]
            self.assertEqual(len(refused), 3)
            self.assertEqual({e["severity"] for e in refused}, {"warning"})
            self.assertEqual(len({e["payload"]["action"] for e in refused}), 3, "one answer for each request")
            leftover = sdr.rx.request(100, at=later)
            sdr.stop(ezsdr.Target.output("rec"))
            with self.assertRaises(ezsdr.Rejected) as discarded:
                sdr.rx.result(leftover, 1.0)
            self.assertIn("Stop", str(discarded.exception))
            self.assertEqual(len([e for e in sdr.events() if e["kind"] == ezsdr.session.REQUEST_REJECTED]), 4)

    def test_ea_17_a_late_event_of_a_cancelled_request_does_not_come(self) -> None:
        with self.connect() as sdr:
            sdr.sleep(0.001)  # to the 2 ms block boundary (connect returned 1 ms in): the timeout ends before the next block is delivered
            with self.assertRaises(ezsdr.CaptureTimeout):
                sdr.rx.capture(20_000, timeout=0.001)
            self.assertIsNone(sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0), "the cancelled request writes nothing later")

    def test_ea_17_another_sessions_artifact_is_refused_before_a_read_and_leaves_the_capture_held(self) -> None:
        # Two Sessions write `capture_1` with other bytes (a waveform apart): the identity is id, uri, hash and continuity, each enough to refuse.
        def tone(amplitude: float) -> np.ndarray:
            return (amplitude * np.exp(1j * 0.01 * np.arange(1000))).astype(np.complex64)

        with self.connect(tx={0: [0]}) as a:
            a.tx.repeat(tone(0.25))
            a.sleep(0.006)
            a.rx.request(100)
            from_a = a.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
        with self.connect(tx={0: [0]}) as b:
            b.tx.repeat(tone(0.5))
            b.sleep(0.006)
            b.rx.request(100)
            own = b.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            self.assertEqual(own["id"], from_a["id"])
            self.assertNotEqual(own["uri"], from_a["uri"], "a memory URI names its Run")
            self.assertNotEqual(own["hash"], from_a["hash"], "other bytes under one name")
            sent = ops_sent(b)
            with self.assertRaises(ezsdr.Error) as raised:
                b.pieces(from_a)
            self.assertIn("no event and no child Run of this Session reported it", str(raised.exception))
            with self.assertRaises(ezsdr.Error):
                b.pieces({**own, "hash": from_a["hash"]})  # one URI, other bytes: a file two Sessions wrote in one directory
            self.assertEqual(sent, [], "refused before anything is sent")
            (piece,) = b.pieces(own)  # still held: the refusal consumed nothing
            self.assertEqual(piece.samples.shape, (100,))

    def test_ea_17_another_sessions_silent_capture_is_refused_by_its_continuity(self) -> None:
        # Nothing transmitted: both Sessions write the same bytes (so the same hash) under `capture_1`; only the first tick of the continuity differs.
        with self.connect() as a:
            a.rx.request(100)
            fa = a.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
        with self.connect() as b:
            b.sleep(0.01)
            b.rx.request(100)
            fb = b.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            self.assertEqual((fa["id"], fa["hash"]), (fb["id"], fb["hash"]))
            self.assertNotEqual(fa["continuity"][0]["first"], fb["continuity"][0]["first"])
            sent = ops_sent(b)
            with self.assertRaises(ezsdr.Error):
                b.pieces(fa)
            with self.assertRaises(ezsdr.Error):
                b.pieces({**fb, "continuity": fa["continuity"]})  # one URI and the same bytes, at another instant
            self.assertEqual(sent, [], "refused before anything is sent")
            (piece,) = b.pieces(fb)
            self.assertEqual(piece.samples.shape, (100,))

    def test_ea_17_the_recorder_and_its_width_are_those_the_session_connected_with(self) -> None:
        # `Session.profile` is the caller's to change: the request below is still the default recorder's, 4 bytes a sample.
        with self.connect(capture_memory=CHUNK) as sdr:  # one chunk holds the request at 4 bytes a sample, not at 8
            handle = sdr.rx.request(100)
            feed = sdr.profile["bindings"]["rec"]["feed"]
            feed["port"]["port"] = "rx0"
            self.assertEqual(sdr.rx.result(handle).shape, (100,))
            self.assertEqual(sdr.rx.capture(SAMPLES_PER_CHUNK).shape, (SAMPLES_PER_CHUNK,))
            del sdr.profile["bindings"]["rec"]["feed"]
            self.assertEqual(sdr.rx.capture(SAMPLES_PER_CHUNK).shape, (SAMPLES_PER_CHUNK,))

    def test_ea_16_capture_memory_is_what_the_session_reports(self) -> None:
        with self.connect() as sdr:
            self.assertEqual(sdr.capture_memory, 1 << 30)
        with self.connect(capture_memory=3 * CHUNK + 17) as sdr:
            self.assertEqual(sdr.capture_memory, 3 * CHUNK + 17)

    def test_ea_16_capture_memory_is_a_positive_int_checked_before_the_server_starts(self) -> None:
        with unittest.mock.patch.object(ezsdr.session, "Connection", Mock(side_effect=AssertionError("the server was started"))):
            for bad in (0, -1, True, "1", 1.5, 2**64):
                with self.subTest(value=bad):
                    with self.assertRaises(ezsdr.Error) as raised:
                        ezsdr.connect(capture_memory=bad)
                    self.assertIn(f"EA-16: capture_memory must be a positive int of bytes, not {bad!r}", str(raised.exception))

    def test_ea_16_capture_memory_refuses_a_numpy_timedelta(self) -> None:
        # EA-17b: numpy.timedelta64 is not accepted, as bool is not; Error before the server starts (#160).
        bad = np.timedelta64(1, "s")
        with unittest.mock.patch.object(ezsdr.session, "Connection", Mock(side_effect=AssertionError("the server was started"))):
            with self.assertRaises(ezsdr.Error) as raised:
                ezsdr.connect(capture_memory=bad)
            self.assertIn(f"EA-16: capture_memory must be a positive int of bytes, not {bad!r}", str(raised.exception))

    def test_ea_16_aligned_gives_a_capture_in_memory_and_a_file_the_block_instant(self) -> None:
        with self.connect() as sdr:
            at = sdr.after(0.2)
            with sdr.aligned(at):
                memory, kept = sdr.rx.request(500), sdr.rx.request(500, keep=True)
            self.assertEqual((memory.entry["action"]["at"], kept.entry["action"]["at"]), (at, at))
            self.assertEqual((memory.entry["action"]["verb"], kept.entry["action"]["verb"]), ("capture", "capture"))
            self.assertEqual((memory.entry["action"]["params"].get("sink.in_memory"), kept.entry["action"]["params"].get("sink.in_memory")), (True, None))
            self.assertEqual(sdr.rx.result(memory).shape, (500,))
            with self.assertRaises(ezsdr.CaptureGap) as late:  # the second is behind the first, so it starts after the instant
                sdr.rx.result(kept)
            (piece,) = sdr.pieces(late.exception.artifact)
            self.assertEqual(piece.samples.shape, (500,))
        first = [art["continuity"][0]["first"]["ticks"] for art in sdr.manifest["artifacts"]["rec"]]
        self.assertEqual(first[0], (at["ticks"] - sdr.start_instant["ticks"]) // 1000, "the first starts at the instant")

    def test_ea_16_a_failed_allocation_leaves_a_capture_in_memory_to_be_read(self) -> None:
        with self.connect() as sdr:
            handle = sdr.rx.request(1000)
            sent = ops_sent(sdr)
            with unittest.mock.patch.object(ezsdr.session, "_allocate", Mock(side_effect=MemoryError)):
                with self.assertRaises(MemoryError):
                    sdr.rx.result(handle)
            self.assertNotIn("read", sent)
            self.assertFalse(sdr._connection.abandoned, "the Session stays")
            self.assertEqual(sdr.rx.result(handle).shape, (1000,), "the bytes are still held")

    def test_ea_17_the_capture_memory_is_read_only(self) -> None:
        with self.connect(capture_memory=CHUNK) as sdr:
            with self.assertRaises(AttributeError):
                sdr.capture_memory = 2 * CHUNK
            rx = sdr.rx
            with self.assertRaises(ezsdr.Error):
                rx.request(SAMPLES_PER_CHUNK + 1)
            self.assertEqual(sdr.capture_memory, CHUNK)

    def test_ea_17_the_check_charges_the_stream_the_capture_is_taken_from(self) -> None:
        # Stream 1 holds both channels and stream 0 none: a check against stream 0's membership would charge nothing.
        with self.connect(self.two_recorders(), rx={1: [0, 1]}, capture_memory=CHUNK) as sdr:
            rx = sdr.rx_streams[1]
            self.assertEqual((rx._number, rx.channels, sdr.rx_streams[0].channels), (1, [0, 1], []))
            sent = ops_sent(sdr)
            with self.assertRaises(ezsdr.Error):
                rx.request(CF32_PER_CHUNK)
            self.assertEqual(sent, [])
            self.assertEqual(rx.result(rx.request(CF32_PER_CHUNK // 2)).shape, (2, CF32_PER_CHUNK // 2))

    def test_ea_16_aligned_gives_each_recorder_its_capture_at_the_block_instant_in_either_mode(self) -> None:
        for first_in_memory in (True, False):
            with self.subTest(first_in_memory=first_in_memory):
                with self.connect(self.two_recorders(), rx={0: 0, 1: 1}) as sdr:
                    at = sdr.after(0.2)
                    with sdr.aligned(at):
                        a = sdr.rx_streams[0].request(500, keep=not first_in_memory)
                        b = sdr.rx_streams[1].request(500, keep=first_in_memory)
                    self.assertEqual((sdr.rx_streams[0].result(a).shape, sdr.rx_streams[1].result(b).shape), ((500,), (500,)))
                firsts = {name: art[0]["continuity"][0]["first"]["ticks"] for name, art in sdr.manifest["artifacts"].items()}
                self.assertEqual(firsts, {"rec": (at["ticks"] - sdr.start_instant["ticks"]) // 1000, "rec1": (at["ticks"] - sdr.start_instant["ticks"]) // 1000})
                uris = {name: art[0]["uri"][:4] for name, art in sdr.manifest["artifacts"].items()}
                self.assertEqual(uris, {"rec": "mem:" if first_in_memory else "file", "rec1": "file" if first_in_memory else "mem:"})

    def test_ea_16_a_failed_output_allocation_leaves_a_multi_channel_capture_to_be_read(self) -> None:
        with self.connect(rx={0: [0, 1]}) as sdr:
            handle = sdr.rx.request(1000)
            sent = ops_sent(sdr)
            with failing_once("empty"):
                with self.assertRaises(MemoryError):
                    sdr.rx.result(handle)
            at_failure = list(sent)
            self.assertFalse(sdr._connection.abandoned, "the Session stays")
            self.assertEqual(sdr.rx.result(handle).shape, (2, 1000), "the bytes are still held: a capture taken before the allocation is `not_held` now")
            self.assertNotIn("read", at_failure, "the array is allocated before the capture is taken")

    def test_ea_16_a_failed_output_allocation_leaves_the_pieces_of_a_capture_to_be_read(self) -> None:
        with self.connect(rx={0: [0, 1]}) as sdr:
            sdr.rx.request(1000)
            artifact = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            sent = ops_sent(sdr)
            with failing_once("empty"):
                with self.assertRaises(MemoryError):
                    sdr.pieces(artifact)
            at_failure = list(sent)
            (piece,) = sdr.pieces(artifact)  # a capture taken before the allocation is `not_held` now
            self.assertEqual(piece.samples.shape, (2, 1000))
            self.assertNotIn("read", at_failure)

    def test_ea_17_pieces_of_a_capture_read_from_the_event_list_and_a_set_asks_for_none(self) -> None:
        # A capture is no setting: `set` of its count is refused and records nothing. The event list `events()` returns tells the Session whose capture it is as `wait_for` does.
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.Rejected) as raised:
                sdr.set(ezsdr.Target.output("rec"), "sink.capture_samples", 100)
            self.assertIn('RS-52: sink.capture_samples declares no update class; an operation asks for it: {"kind": "vocabulary", "target": ..., "ns": "sink", "verb": ..., "params": {"sink.capture_samples": ...}}, its verb one of capture, cancel', str(raised.exception))
            sdr.sleep(0.1)
            self.assertEqual([e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN], [])
            self.assertNotIn("sink.capture_samples", str(sdr.effective))
        with self.connect() as sdr:
            sdr.rx.request(100, keep=True)
            sdr.sleep(0.1)
            (event,) = [e for e in sdr.events() if e["kind"] == ezsdr.session.CAPTURE_WRITTEN]
            (piece,) = sdr.pieces(event["payload"]["artifact"])
            self.assertEqual(piece.samples.shape, (100,))

    def test_ea_16_a_failed_output_allocation_leaves_a_one_channel_sc16_capture_to_be_read(self) -> None:
        # The default recorder is fed from `rx0_sc16`: its array is `D` of the codes, a new one at any channel count, and allocated before `read` is sent.
        with self.connect() as sdr:
            handle = sdr.rx.request(1000)
            sent = ops_sent(sdr)
            with failing_once("empty"):
                with self.assertRaises(MemoryError):
                    sdr.rx.result(handle)
            at_failure = list(sent)
            self.assertFalse(sdr._connection.abandoned, "the Session stays")
            self.assertEqual(sdr.rx.result(handle).shape, (1000,), "the bytes are still held: a capture taken before the allocation is `not_held` now")
            self.assertNotIn("read", at_failure, "the array is allocated before the capture is taken")

    def test_ea_16_a_failed_output_allocation_leaves_the_pieces_of_a_one_channel_sc16_capture_to_be_read(self) -> None:
        with self.connect() as sdr:
            sdr.rx.request(1000)
            artifact = sdr.wait_for([ezsdr.session.CAPTURE_WRITTEN], 1.0)["payload"]["artifact"]
            sent = ops_sent(sdr)
            with failing_once("empty"):
                with self.assertRaises(MemoryError):
                    sdr.pieces(artifact)
            at_failure = list(sent)
            (piece,) = sdr.pieces(artifact)  # a capture taken before the allocation is `not_held` now
            self.assertEqual(piece.samples.shape, (1000,))
            self.assertNotIn("read", at_failure)


def piece_artifact(maps: list, size: int, partial: bool = False, contract: str = "ezsdr.stream.cf32") -> dict:
    return {"contract": contract, "id": "capture_1", "kind": "sink.capture", "uri": "mem:0:1:2-3/rec/capture_1", "size_bytes": size, "partial": partial, "continuity": maps}


DOMAIN_A, DOMAIN_B = {"node": 0, "local": 3}, {"node": 0, "local": 4}


def tick(domain: dict, k: int) -> dict:
    return {"domain": domain, "ticks": k}


def clean_map(domain: dict = DOMAIN_A, channels: int = 1, first: int = 0, end: int = 5) -> dict:
    segment = {"start": tick(domain, first), "len": end - first}
    return {"domain": domain, "channels": channels, "first": tick(domain, first), "end": tick(domain, end), "valid": [[segment]] * channels, "gaps": [], "channel_gaps": []}


class WholeCapture(unittest.TestCase):
    """The one judgement of what one array may be (EA-17), before any byte is read."""

    def hand_built(self) -> dict:
        return piece_artifact([clean_map()], 40)

    def test_ea_17_a_whole_capture_is_not_refused(self) -> None:
        artifact = self.hand_built()
        self.assertEqual(ezsdr.samples(bytes(40), artifact).shape, (1, 5))

    def test_ea_17_every_reason_a_capture_is_not_whole_is_a_capture_gap(self) -> None:
        def with_gap() -> dict:
            m = clean_map()
            m["gaps"] = [{"start": tick(DOMAIN_A, 2), "len": 1}]
            return piece_artifact([m], 40)
        def with_channel_gap() -> dict:
            m = clean_map(channels=2)
            m["channel_gaps"] = [{"channel": 1, "start": tick(DOMAIN_A, 2), "len": 1}]
            return piece_artifact([m], 80)
        cases = {
            "is partial": piece_artifact([clean_map()], 40, partial=True),
            "does not have one channel count": piece_artifact([clean_map(channels=1), clean_map(channels=2, domain=DOMAIN_A)], 120),
            "spans 2 SampleClocks": piece_artifact([clean_map(), clean_map(DOMAIN_B)], 80),
            "has a gap or an invalid stretch": with_gap(),
            "has a gap or an invalid stretch (a channel's)": with_channel_gap(),
        }
        for reason, artifact in cases.items():
            with self.subTest(reason=reason):
                with self.assertRaises(ezsdr.CaptureGap) as raised:
                    ezsdr.samples(bytes(artifact["size_bytes"]), artifact)
                self.assertIs(raised.exception.artifact, artifact)
                self.assertIsInstance(raised.exception, ezsdr.Error)
                self.assertIn(f"EA-17: capture_1 {reason.split(' (')[0]}", str(raised.exception))
                self.assertIn("sdr.pieces(e.artifact)", str(raised.exception))
                self.assertIn("result.pieces(e.artifact)", str(raised.exception), "`samples` does not know which reader owns the artifact: it names both")

    def test_ea_16h_full_scale_is_judged_by_code_view_and_validity(self) -> None:
        class Held(ezsdr.session._Readers):
            data = b""

            def _read_into(self, artifact: dict) -> bytearray:
                return bytearray(self.data)

        def read(call: object, data: bytes) -> tuple:
            held = Held()
            held.data = data
            with warnings.catch_warnings(record=True) as given:
                warnings.simplefilter("always")
                got = call(held)
            return got, [w.message for w in given]

        whole = piece_artifact([clean_map()], 20, contract="ezsdr.stream.sc16")
        for code, warned in ((32766, False), (32767, True), (-32766, False), (-32767, True), (-32768, True)):
            for place in (4, 5):  # I and Q of sample 2
                codes = np.zeros(10, "<i2")
                codes[place] = code
                got, told = read(lambda held: held._read_capture(whole, bare=True), codes.tobytes())
                self.assertEqual([str(m).split(" are at")[0] for m in told], ["1 of 5 received samples"] if warned else [], (code, place))
                if warned:
                    self.assertIs(told[0].samples, got)
                    self.assertEqual(got.shape, (5,))
        # A cf32 view is not judged.
        loud = np.full(5, 2 + 0j, "<c8").tobytes()
        self.assertEqual(read(lambda held: held._read_capture(piece_artifact([clean_map()], 40)), loud)[1], [])
        self.assertEqual(read(lambda held: held._pieces(piece_artifact([clean_map()], 40), dict), loud)[1], [])
        # A Run's result.
        result = types.SimpleNamespace(manifest={"artifacts": {"rec": [whole]}}, _session=None)

        def run_capture(held: Held) -> np.ndarray:
            result._session = held
            return ezsdr.RunResult.capture(result, "rec")

        self.assertEqual(len(read(run_capture, np.full(10, 32767, "<i2").tobytes())[1]), 1)
        # Two pieces, one warning; what a channel did not receive is not counted.
        m = self.gapped(["overflow_restart"], channels=2)  # ticks 0 and 2 to 9
        m["valid"][1] = [{"start": tick(DOMAIN_A, 0), "len": 1}, {"start": tick(DOMAIN_A, 4), "len": 6}]
        artifact = piece_artifact([m], 9 * 2 * 4, contract="ezsdr.stream.sc16")
        codes = np.zeros((9, 2, 2), "<i2")
        codes[1:3, 1] = 32767  # ticks 2 and 3 of channel 1: invalid
        self.assertEqual(read(lambda held: held._pieces(artifact, dict), codes.tobytes())[1], [])
        codes[0, 0] = codes[5, 0] = 32767
        got, told = read(lambda held: held._pieces(artifact, dict), codes.tobytes())
        self.assertEqual([str(t).split(" are at")[0] for t in told], ["2 of 16 received samples (row 0)"])
        self.assertIs(told[0].samples, got)

    @staticmethod
    def gapped(kinds: list, domain: dict = DOMAIN_A, channels: int = 1) -> dict:
        """A map of 10 ticks whose gaps (one tick each, from tick 1, 3, ...) have these causes and whose valid stretches tile the rest, as a Sink builds one."""
        m = clean_map(domain, channels, 0, 10)
        starts = [1 + 2 * i for i in range(len(kinds))]
        m["gaps"] = [{"start": tick(domain, at), "len": 1, "lost": 1, "cause": {"kind": kind}, "link_dropped": 0} for at, kind in zip(starts, kinds)]
        edges = [0] + [x for at in starts for x in (at, at + 1)] + [10]
        m["valid"] = [[{"start": tick(domain, a), "len": b - a} for a, b in zip(edges[::2], edges[1::2]) if b > a] for _ in range(channels)]
        return m

    def refusal(self, artifact: dict) -> str:
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            ezsdr.samples(bytes(artifact["size_bytes"]), artifact)
        return str(raised.exception)

    def test_ea_17_an_omitted_gap_is_a_capture_gap_that_names_omitted(self) -> None:
        clause = " (every gap is Omitted: samples a component left out on purpose)"
        reader = "sdr.pieces(e.artifact) (result.pieces(e.artifact) for a result's)"

        def message(reason: str, extra: str = "") -> str:
            return f"EA-17: capture_1 {reason}{extra}: one array would hide it; {reader} returns its pieces (once, for a capture in memory)"

        def piece(maps: list, **kwargs: object) -> dict:
            return piece_artifact(maps, 8 * sum(10 - sum(g["len"] for g in m["gaps"]) for m in maps), **kwargs)

        omitted = self.gapped(["omitted"])
        # Each refusal reason carries the clause (S-M6).
        positive = {
            "has a gap or an invalid stretch": piece([omitted]),
            "is partial (cut short by a Stop, a cancel or the Run's end)": piece([omitted], partial=True),
            "spans 2 SampleClocks": piece([omitted, self.gapped(["omitted"], DOMAIN_B)]),
            "does not have one channel count": piece([omitted, self.gapped(["omitted"], DOMAIN_A, 2)]),
        }
        for reason, artifact in positive.items():
            with self.subTest(reason=reason):
                self.assertEqual(self.refusal(artifact), message(reason, clause))
        # Anything else keeps today's text exactly (N-M5).
        plain = "has a gap or an invalid stretch"
        invalid_stretch = self.gapped(["omitted"])  # the valid stretches no longer tile the map: an invalid stretch, no channel gap
        invalid_stretch["valid"] = [[{"start": tick(DOMAIN_A, 0), "len": 1}, {"start": tick(DOMAIN_A, 3), "len": 5}]]
        defence = self.gapped(["omitted"])  # no real builder produces it (a channel gap removes those samples from `valid`): a defence fixture for the check
        defence["channel_gaps"] = [{"channel": 0, "start": tick(DOMAIN_A, 5), "len": 1}]
        with_channel_gap = self.gapped(["omitted"])  # as a Sink builds it: the channel gap's tick leaves that channel's `valid`
        with_channel_gap["channel_gaps"] = [{"channel": 0, "start": tick(DOMAIN_A, 6), "len": 1}]
        with_channel_gap["valid"] = [[{"start": tick(DOMAIN_A, a), "len": b - a} for a, b in ((0, 1), (2, 6), (7, 10))]]
        no_cause, null_cause = self.gapped(["omitted"]), self.gapped(["omitted"])
        del no_cause["gaps"][0]["cause"]
        null_cause["gaps"][0]["cause"] = None
        missing_list = self.gapped(["omitted"], DOMAIN_A, 2)
        missing_list["valid"] = missing_list["valid"][:1]
        negative = {
            "loss only": piece([self.gapped(["overflow_restart"])]),
            "omitted beside a loss": piece([self.gapped(["omitted", "overflow_restart"])]),
            "omitted and a channel gap": piece([with_channel_gap]),
            "omitted and a gap without a cause": piece([no_cause]),
            "omitted and a gap whose cause is None": piece([null_cause]),
            "omitted and an invalid stretch": piece([invalid_stretch]),
            "omitted and a hand-built channel gap over tiling valid lists": piece([defence]),
            "omitted and a missing valid list": piece([missing_list]),
        }
        for name, artifact in negative.items():
            with self.subTest(name=name):
                self.assertEqual(self.refusal(artifact), message(plain))
        # No gap at all, or loss in one of two maps: no clause, the reason's text exactly (a capture with no gap has no "every gap").
        no_gap = {
            "is partial (cut short by a Stop, a cancel or the Run's end)": piece_artifact([clean_map()], 40, partial=True),
            "spans 2 SampleClocks": piece_artifact([clean_map(), clean_map(DOMAIN_B)], 80),
            "does not have one channel count": piece_artifact([clean_map(channels=1), clean_map(channels=2, domain=DOMAIN_A)], 120),
        }
        for reason, artifact in no_gap.items():
            with self.subTest(no_gap=reason):
                self.assertEqual(self.refusal(artifact), message(reason))
        mixed = piece([self.gapped(["omitted"]), self.gapped(["overflow_restart"], DOMAIN_B)])
        self.assertEqual(self.refusal(mixed), message("spans 2 SampleClocks"))
        self.assertEqual(ezsdr.samples(bytes(40), piece_artifact([clean_map()], 40)).shape, (1, 5))  # a capture with no gap raises nothing

    def test_ea_17_the_omitted_clause_is_judged_before_any_read(self) -> None:
        # Through the real entry points: `Rx.result` and `RunResult.capture` refuse an all-Omitted capture before `read` (a capture in memory is read once).
        artifact = {**piece_artifact([self.gapped(["omitted"])], 72), "id": "rec"}
        at = tick(DOMAIN_A, 0)
        sdr = ezsdr.Session(Mock(), {"run": "t", "dir": "", "profile": {"bindings": {"rec": {"feed": {"port": {"component": "radio", "port": "rx0"}}}}}, "start_instant": at, "now": at,
                                     "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}})
        sdr._connection.call = Mock(return_value=({"index": 0, "horizon": 1, "event": {"kind": ezsdr.session.CAPTURE_WRITTEN, "payload": {"action": "a1", "artifact": artifact}}}, b""))
        sdr._read_capture = Mock()
        handle = ezsdr.session.CaptureRequest("rec", 9, 0, {"outcome": {"dispatched": ["a1"]}}, sdr)
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            ezsdr.session.Rx(sdr, "radio", 0).result(handle, 1.0)
        self.assertIn("every gap is Omitted", str(raised.exception))
        self.assertEqual([c.args[0]["op"] for c in sdr._connection.call.call_args_list], ["wait_for"])  # no `read` was sent
        sdr._read_capture.assert_not_called()
        session = Mock()
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            ezsdr.session.RunResult(session, {}, {"artifacts": {"rec": [artifact]}}, None).capture("rec")
        self.assertIn("result.pieces(e.artifact)", str(raised.exception))
        self.assertIn("every gap is Omitted", str(raised.exception))
        session._read_capture.assert_not_called()

    def test_ea_17_a_partial_run_result_capture_is_refused_before_its_read(self) -> None:
        session = Mock()
        artifact = {**piece_artifact([clean_map()], 40, partial=True), "id": "rec"}
        with self.assertRaises(ezsdr.CaptureGap):
            ezsdr.session.RunResult(session, {}, {"artifacts": {"rec": [artifact]}}, None).capture("rec")
        session._read_capture.assert_not_called()


class Any_(dict):
    """`Session._artifacts` of a hand-built Session: every artifact counts as told of, none of a bare stream."""

    def get(self, key: object, default: object = None) -> bool:
        return False


class Pieces(unittest.TestCase):
    """``Session.pieces`` over hand-built artifacts and the bytes a mocked ``read`` gives."""

    def session(self, data: bytes = b"") -> ezsdr.Session:
        """A Session which counts every hand-built artifact as one it was told of."""
        at = tick(DOMAIN_A, 0)
        bindings = {"rec": {"feed": {"port": {"component": "radio", "port": "rx0"}}}}
        sdr = ezsdr.Session(Mock(), {"run": "t", "dir": "", "profile": {"bindings": bindings}, "start_instant": at, "now": at,
                                     "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}})
        sdr._read_into = Mock(return_value=bytearray(data))
        sdr._connection.call.return_value = ({"now": at, "sample_clocks": []}, b"")  # a `status` that knows no other clock
        # What these tests pin is the reading; the identity (id, uri, hash, continuity) has tests of its own.
        sdr._artifacts = Any_()
        return sdr

    def test_ea_17_an_omitted_refusal_sends_no_read_and_pieces_then_reads(self) -> None:
        # A real Session over a connection that records every op: `Rx.result` refuses before `read`, then `pieces` of the refused artifact sends the reads and returns the bytes.
        artifact = piece_artifact([WholeCapture.gapped(["omitted"])], 72)
        sdr = self.session()
        del sdr._read_into
        sent: list = []

        def call(request: dict, body: bytes = b"", into: bytearray = None) -> tuple:
            sent.append(request["op"])
            if request["op"] == "wait_for":
                return {"index": 0, "horizon": 1, "event": {"kind": ezsdr.session.CAPTURE_WRITTEN, "payload": {"action": "a1", "artifact": artifact}}}, b""
            into[:] = np.arange(9, dtype="<c8").tobytes()
            return {}, into

        sdr._connection.call = call
        handle = ezsdr.session.CaptureRequest("rec", 9, 0, {"outcome": {"dispatched": ["a1"]}}, sdr)
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            ezsdr.session.Rx(sdr, "radio", 0).result(handle, 1.0)
        self.assertIn("every gap is Omitted", str(raised.exception))
        self.assertEqual(sent, ["wait_for"])  # no `read` before the refusal
        pieces = sdr.pieces(raised.exception.artifact)
        self.assertEqual(sent, ["wait_for", "read"])
        self.assertEqual([p.samples.shape for p in pieces], [(1, 1), (1, 8)])

    def test_ea_17_pieces_of_a_gated_capture_split_at_each_omitted_gap(self) -> None:
        # `pieces` reads no cause: an Omitted gap splits like any other, a leading one leaves no empty piece, and a cause kind the client has never seen is no error (SC-31).
        def gap(at: int, kind: str) -> dict:
            return {"start": tick(DOMAIN_A, at), "len": 5, "lost": 5, "cause": {"kind": kind}, "link_dropped": 0}
        leading = clean_map(DOMAIN_A, 1, 0, 100)
        leading["gaps"] = [gap(0, "omitted")]
        leading["valid"] = [[{"start": tick(DOMAIN_A, 5), "len": 95}]]
        middle = clean_map(DOMAIN_A, 1, 0, 100)
        middle["gaps"] = [gap(40, "omitted"), gap(60, "a_cause_from_the_future")]
        middle["valid"] = [[{"start": tick(DOMAIN_A, 0), "len": 40}, {"start": tick(DOMAIN_A, 45), "len": 15}, {"start": tick(DOMAIN_A, 65), "len": 35}]]
        for name, m, starts, counts in (("leading", leading, [5], [95]), ("middle", middle, [0, 45, 65], [40, 15, 35])):
            with self.subTest(name):
                pieces = self.session(np.arange(sum(counts), dtype="<c8").tobytes()).pieces(piece_artifact([m], 8 * sum(counts)))
                self.assertEqual([p.start["ticks"] for p in pieces], starts)
                self.assertEqual([p.samples.shape[-1] for p in pieces], counts)

    def test_ea_17_pieces_are_the_runs_between_gaps_and_between_clocks(self) -> None:
        # A two-channel map, then a restart on another clock whose map has a leading gap, a gap and a zero-length gap at the end
        # (SC-30b, SC-30c): the runs after a two-channel run start where its bytes end.
        b = clean_map(DOMAIN_B, 2, 0, 4)
        b["valid"] = [[{"start": tick(DOMAIN_B, 0), "len": 4}], [{"start": tick(DOMAIN_B, 0), "len": 2}, {"start": tick(DOMAIN_B, 3), "len": 1}]]
        a = clean_map(DOMAIN_A, 1, 100, 130)
        a["gaps"] = [{"start": tick(DOMAIN_A, 100), "len": 5}, {"start": tick(DOMAIN_A, 110), "len": 3}, {"start": tick(DOMAIN_A, 130), "len": 0}]
        a["valid"] = [[{"start": tick(DOMAIN_A, 105), "len": 5}, {"start": tick(DOMAIN_A, 113), "len": 17}]]
        values = np.arange(30, dtype="<c8")
        sdr = self.session(values.tobytes())
        pieces = sdr.pieces(piece_artifact([b, a], 240))
        self.assertEqual([p.start for p in pieces], [tick(DOMAIN_B, 0), tick(DOMAIN_A, 105), tick(DOMAIN_A, 113)])
        self.assertEqual([p.samples.shape for p in pieces], [(2, 4), (1, 5), (1, 17)])
        np.testing.assert_array_equal(pieces[0].samples, [values[0:8:2], values[1:8:2]])
        np.testing.assert_array_equal(pieces[1].samples, [values[8:13]])
        np.testing.assert_array_equal(pieces[2].samples, [values[13:30]])
        self.assertEqual([p.invalid for p in pieces], [[[], [(2, 3)]], [[]], [[]]])
        self.assertTrue(all(p.samples.dtype == np.complex64 and p.samples.flags.writeable for p in pieces))
        sdr._read_into.assert_called_once()

    def test_ea_17_pieces_of_an_sc16_capture_are_d_of_its_codes(self) -> None:
        # The same runs as above at 4 bytes a sample, as the artifact's contract says.
        b = clean_map(DOMAIN_B, 2, 0, 4)
        a = clean_map(DOMAIN_A, 1, 100, 130)
        a["gaps"] = [{"start": tick(DOMAIN_A, 100), "len": 5}, {"start": tick(DOMAIN_A, 110), "len": 3}]
        a["valid"] = [[{"start": tick(DOMAIN_A, 105), "len": 5}, {"start": tick(DOMAIN_A, 113), "len": 17}]]
        codes = np.arange(-30, 30, dtype="<i2") * 1000  # I and Q of 30 samples
        d = d_of(codes.tobytes())
        self.assertEqual(len(d), 30)
        artifact = piece_artifact([b, a], 120, contract="ezsdr.stream.sc16")
        pieces = self.session(codes.tobytes()).pieces(artifact)
        self.assertEqual([p.samples.shape for p in pieces], [(2, 4), (1, 5), (1, 17)])
        np.testing.assert_array_equal(pieces[0].samples, [d[0:8:2], d[1:8:2]])
        np.testing.assert_array_equal(pieces[1].samples, [d[8:13]])
        np.testing.assert_array_equal(pieces[2].samples, [d[13:30]])
        self.assertTrue(all(p.samples.dtype == np.complex64 and p.samples.flags.writeable for p in pieces))
        # The same bytes of an artifact that states cf32: 8 bytes a sample, so the continuity does not account for them.
        with self.assertRaises(ezsdr.Error) as raised:
            self.session(codes.tobytes()).pieces({**artifact, "contract": "ezsdr.stream.cf32"})
        self.assertIn("accounts for 240 bytes of cf32, its size is 120", str(raised.exception))

    def test_ea_17_an_artifact_no_run_of_the_session_owns_is_refused_before_a_read(self) -> None:
        # An artifact no event and no child Run of the Session reported, whatever its contract says.
        sdr = self.session()
        sdr._artifacts = {}
        for uri in ("file:///x/unrelated.sigmf-data", "mem:0:1:2-3/rec/capture_2", "mem:0:1:2-3/rec3/capture_1"):
            with self.subTest(uri=uri):
                with self.assertRaises(ezsdr.Error) as raised:
                    sdr.pieces({**piece_artifact([clean_map()], 40), "uri": uri})
                self.assertNotIsInstance(raised.exception, ezsdr.CaptureGap)
                self.assertIn("no event and no child Run of this Session reported it", str(raised.exception))
        sdr._read_into.assert_not_called()

    def test_ea_17_a_channel_that_was_not_valid_is_marked_and_the_values_are_not_changed(self) -> None:
        values = np.arange(2 * 5000, dtype="<c8") + 1
        for name, valid, marked in [
            ("a stretch in the middle", [{"start": tick(DOMAIN_A, 100), "len": 2000}, {"start": tick(DOMAIN_A, 3100), "len": 2000}], [(2000, 3000)]),
            ("the head", [{"start": tick(DOMAIN_A, 600), "len": 4500}], [(0, 500)]),
            ("the tail", [{"start": tick(DOMAIN_A, 100), "len": 4000}], [(4000, 5000)]),
            ("two stretches", [{"start": tick(DOMAIN_A, 300), "len": 100}, {"start": tick(DOMAIN_A, 1100), "len": 100}], [(0, 200), (300, 1000), (1100, 5000)]),
            ("all of it, as no segment", [], [(0, 5000)]),
        ]:
            with self.subTest(name):
                m = clean_map(DOMAIN_A, 2, 100, 5100)
                m["valid"] = [m["valid"][0], valid]
                (piece,) = self.session(values.tobytes()).pieces(piece_artifact([m], values.nbytes))
                self.assertEqual(piece.invalid, [[], marked])
                np.testing.assert_array_equal(piece.samples, [values[0::2], values[1::2]])

    def test_ea_17_a_valid_list_missing_for_a_channel_marks_it_all(self) -> None:
        m = clean_map(DOMAIN_A, 2, 0, 10)
        m["valid"] = m["valid"][:1]
        (piece,) = self.session(bytes(160)).pieces(piece_artifact([m], 160))
        self.assertEqual(piece.invalid, [[], [(0, 10)]])

    def test_ea_17_pieces_refuses_a_size_the_continuity_does_not_account_for_before_the_read(self) -> None:
        sdr = self.session(bytes(48))
        for size in (48, 32):
            with self.assertRaises(ezsdr.Error) as raised:
                sdr.pieces(piece_artifact([clean_map()], size))
            self.assertNotIsInstance(raised.exception, ezsdr.CaptureGap)
            self.assertIn(f"accounts for 40 bytes of cf32, its size is {size}", str(raised.exception))
        sdr._read_into.assert_not_called()

    def test_ea_17_a_result_refuses_a_size_the_continuity_does_not_account_for_before_the_read(self) -> None:
        # `_read_capture` as `_pieces` does: the capture in memory is not consumed by a refusal the artifact itself shows.
        for bps, size in ((8, 32), (8, 48), (4, 40)):
            with self.subTest(bps=bps, size=size):
                sdr = self.session(bytes(size))
                with self.assertRaises(ezsdr.Error) as raised:
                    sdr._read_capture(piece_artifact([clean_map()], size, contract="ezsdr.stream.cf32" if bps == 8 else "ezsdr.stream.sc16"))
                self.assertIn(f"accounts for {5 * bps} bytes of {'cf32' if bps == 8 else 'sc16'}, there are {size}", str(raised.exception))
                sdr._read_into.assert_not_called()

    def test_ea_17_a_capture_without_a_sample_has_no_piece(self) -> None:
        m = clean_map(DOMAIN_A, 1, 7, 7)
        m["valid"] = [[]]
        self.assertEqual(self.session().pieces(piece_artifact([m], 0)), [])

    def test_ea_16_a_failed_allocation_sends_no_read_for_pieces(self) -> None:
        sdr = self.session(bytes(40))
        sdr._read_into = ezsdr.Session._read_into.__get__(sdr)
        sdr._call = Mock()
        with unittest.mock.patch.object(ezsdr.session, "_allocate", Mock(side_effect=MemoryError)):
            with self.assertRaises(MemoryError):
                sdr.pieces(piece_artifact([clean_map()], 40))
        sdr._call.assert_not_called()

    def test_ea_17_a_capture_of_many_pieces_marks_each_one_by_its_own_segment(self) -> None:
        # 2 000 runs of 3 samples, each valid for its first two samples (correctness of the ordered pass; no timing).
        runs, m = 2000, clean_map(DOMAIN_A, 1, 0, 4 * 2000)
        m["gaps"] = [{"start": tick(DOMAIN_A, 4 * k + 3), "len": 1} for k in range(runs)]
        m["valid"] = [[{"start": tick(DOMAIN_A, 4 * k), "len": 2} for k in range(runs)]]
        pieces = self.session(bytes(8 * 3 * runs)).pieces(piece_artifact([m], 8 * 3 * runs))
        self.assertEqual([p.start["ticks"] for p in pieces], [4 * k for k in range(runs)])
        self.assertTrue(all(p.invalid == [[(2, 3)]] for p in pieces))


if __name__ == "__main__":
    unittest.main()
