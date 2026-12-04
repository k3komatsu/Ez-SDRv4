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
import unittest
import unittest.mock
from pathlib import Path
from unittest.mock import Mock

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

CHUNK = 64 * 1024
SAMPLES_PER_CHUNK = CHUNK // 8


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
        kwargs.setdefault("rx", {0: [0]})
        return ezsdr.connect(profile, runs_dir=self.runs, **kwargs)

    def two_recorders(self) -> dict:
        """The default profile with a second recorder fed from the radio's receive port ``rx1``."""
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
        self.assertEqual([e["action"].get("verb") for e in sdr.manifest["action_log"]], ["capture_in_memory"])
        self.assertEqual(sdr.manifest["action_log"][0]["action"]["params"], {"sink.capture_in_memory_samples": 1000})
        (artifact,) = sdr.manifest["artifacts"]["rec"]
        self.assertTrue(artifact["uri"].startswith("mem:rec/"), artifact["uri"])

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
            (2 * CHUNK, 1, 2 * SAMPLES_PER_CHUNK + 1, "EA-17: a capture of 16385 samples × 1 channel needs 131080 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 131072 bytes (2 chunks of 64 KiB) "),
            # 65 544 bytes < 66 536, but two chunks in one
            (CHUNK + 1000, 1, SAMPLES_PER_CHUNK + 1, "EA-17: a capture of 8193 samples × 1 channel needs 65544 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 66536 bytes (1 chunk of 64 KiB) "),
            (CHUNK + 1000, 1, SAMPLES_PER_CHUNK, None),
            # a memory below one chunk holds nothing
            (CHUNK - 1, 1, 1, "EA-17: a capture of 1 sample × 1 channel needs 8 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65535 bytes (0 chunks of 64 KiB) "),
            # both channels count
            (CHUNK, 2, SAMPLES_PER_CHUNK, "EA-17: a capture of 8192 samples × 2 channels needs 131072 bytes, counted in whole 64 KiB chunks, more than this Session's capture_memory of 65536 bytes (1 chunk of 64 KiB) "),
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
                        self.assertEqual(rx.result(rx.request(n)).shape, (channels, n) if channels > 1 else (n,))
                if refused:
                    self.assertEqual(sdr.manifest["action_log"], [], "nothing is logged")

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
        profile = self.faulted({"at_ns": 2_000_000, "fault": "rx_overflow", "target": "radio"})
        with self.connect(profile) as sdr:
            handle = sdr.rx.request(5000)
            sent = ops_sent(sdr)
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.result(handle)
            self.assertNotIn("read", sent)
            self.assertIsInstance(raised.exception, ezsdr.Error)
            artifact = raised.exception.artifact
            self.assertTrue(artifact["uri"].startswith("mem:rec/"))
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
        profile = self.faulted({"at_ns": 2_000_000, "fault": "rx_overflow", "target": "radio"})
        with self.connect(profile) as sdr:
            with self.assertRaises(ezsdr.CaptureGap) as raised:
                sdr.rx.capture(5000, keep=True)
            artifact = raised.exception.artifact
            (m,) = artifact["continuity"]
            gap = m["gaps"][0]
            pieces = sdr.pieces(artifact)
            self.assertEqual([(p.start["ticks"], len(p.samples)) for p in pieces], [(m["first"]["ticks"], 2000), (gap["start"]["ticks"] + gap["len"], 3000)])
            self.assertEqual({json.dumps(p.start["domain"], sort_keys=True) for p in pieces}, {json.dumps(m["domain"], sort_keys=True)})
            np.testing.assert_array_equal(np.concatenate([p.samples for p in pieces]), np.frombuffer(sdr.read(artifact), dtype="<c8"))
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
            self.assertEqual(sum(len(p.samples) for p in pieces) * 8, artifact["size_bytes"])
            np.testing.assert_array_equal(np.concatenate([p.samples for p in pieces]), np.frombuffer(sdr.read(artifact), dtype="<c8"))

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

    def test_ea_17_a_timed_out_capture_has_no_handle_and_is_still_held(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.CaptureTimeout) as raised:
                sdr.rx.capture(20_000, timeout=0.001)
            self.assertFalse(hasattr(raised.exception, "request"))
            self.assertEqual(sdr.rx.capture(100).shape, (100,))
            abandoned = self.written(sdr)[0]
            self.assertEqual(len(sdr.read(abandoned)), abandoned["size_bytes"], "served first, and held until evicted")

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

    def test_ea_16_aligned_gives_a_capture_in_memory_and_a_file_the_block_instant(self) -> None:
        with self.connect() as sdr:
            at = sdr.after(0.2)
            with sdr.aligned(at):
                memory, kept = sdr.rx.request(500), sdr.rx.request(500, keep=True)
            self.assertEqual((memory.entry["action"]["at"], kept.entry["action"]["at"]), (at, at))
            self.assertEqual((memory.entry["action"]["verb"], kept.entry["action"]["verb"]), ("capture_in_memory", "capture"))
            self.assertEqual((sdr.rx.result(memory).shape, sdr.rx.result(kept).shape), ((500,), (500,)))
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
                rx.request(SAMPLES_PER_CHUNK)
            self.assertEqual(sent, [])
            self.assertEqual(rx.result(rx.request(SAMPLES_PER_CHUNK // 2)).shape, (2, SAMPLES_PER_CHUNK // 2))

    def test_ea_16_aligned_gives_each_recorder_its_capture_at_the_block_instant_in_either_mode(self) -> None:
        for first_in_memory in (True, False):
            with self.subTest(first_in_memory=first_in_memory):
                with self.connect(self.two_recorders(), rx={0: [0], 1: [1]}) as sdr:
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


def piece_artifact(maps: list, size: int, partial: bool = False) -> dict:
    return {"id": "capture_1", "kind": "sink.capture", "uri": "mem:rec/capture_1", "size_bytes": size, "partial": partial, "continuity": maps}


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
        self.assertEqual(ezsdr.samples(bytes(40), artifact).shape, (5,))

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

    def test_ea_17_a_partial_run_result_capture_is_refused_before_its_read(self) -> None:
        session = Mock()
        artifact = {**piece_artifact([clean_map()], 40, partial=True), "id": "rec"}
        with self.assertRaises(ezsdr.CaptureGap):
            ezsdr.session.RunResult(session, {}, {"artifacts": {"rec": [artifact]}}, None).capture("rec")
        session._read_capture.assert_not_called()


class Pieces(unittest.TestCase):
    """``Session.pieces`` over hand-built artifacts and the bytes a mocked ``read`` gives."""

    def session(self, data: bytes = b"") -> ezsdr.Session:
        at = tick(DOMAIN_A, 0)
        sdr = ezsdr.Session(Mock(), {"run": "t", "dir": "", "profile": {"bindings": {}}, "start_instant": at, "now": at,
                                     "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "effective": {}})
        sdr._read_into = Mock(return_value=bytearray(data))
        return sdr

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
        self.assertEqual([p.samples.shape for p in pieces], [(2, 4), (5,), (17,)])
        np.testing.assert_array_equal(pieces[0].samples, [values[0:8:2], values[1:8:2]])
        np.testing.assert_array_equal(pieces[1].samples, values[8:13])
        np.testing.assert_array_equal(pieces[2].samples, values[13:30])
        self.assertEqual([p.invalid for p in pieces], [[[], [(2, 3)]], [[]], [[]]])
        self.assertTrue(all(p.samples.dtype == np.complex64 and p.samples.flags.writeable for p in pieces))
        sdr._read_into.assert_called_once()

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
