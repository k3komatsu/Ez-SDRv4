"""A timed-out capture request is cancelled, ``out.pieces``, ``sdr.output`` and ``connect(session_spec=...)`` (Phase 10 stage F4; spec 16 EA-10, EA-17),
over a scripted connection: no server, so a race (a capture that fills between the wait and the cancel) and a Run that ends during the cancel can be made.

    python3 -m unittest discover -s python/tests
"""

from __future__ import annotations

import json
import sys
import unittest
import unittest.mock
import warnings
from pathlib import Path
from typing import Any, Callable, Dict, List, Optional

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

ROOT = {"node": 0, "local": 1}
CLOCK = {"node": 0, "local": 5}
WRITTEN, REJECTED = ezsdr.session.CAPTURE_WRITTEN, ezsdr.session.REQUEST_REJECTED
SC16_STEP = np.float32(np.uint32(0x38000100).view(np.float32))  # fl32(1/32767), written out so that a rule change turns the tests red
SC16_PORT = {"name": "out", "direction": "out", "contract": "ezsdr.stream.sc16"}


def at(ticks: int, domain: dict = ROOT) -> dict:
    return {"domain": domain, "ticks": ticks}


def artifact(n: int, first: int = 0, *, partial: bool = False, gaps: tuple = (), bps: int = 4, name: str = "capture_5") -> dict:
    """The ``ArtifactRef`` of a capture of ``n`` samples on the clock ``CLOCK`` from tick ``first``; ``gaps`` are ``(start, len)`` of samples left out (``Omitted``)."""
    held = n - sum(length for _, length in gaps)
    valid, begin = [], first
    for start, length in list(gaps) + [(first + n, 0)]:
        if start > begin:
            valid.append({"start": at(begin, CLOCK), "len": start - begin})
        begin = start + length
    return {
        "id": name, "uri": f"mem:0:1:2-3/rec/{name}", "hash": f"h-{name}", "size_bytes": held * bps, "partial": partial, "contract": {4: "ezsdr.stream.sc16", 8: "ezsdr.stream.cf32"}[bps],
        "continuity": [{
            "domain": CLOCK, "channels": 1, "first": at(first, CLOCK), "end": at(first + n, CLOCK), "valid": [valid],
            "gaps": [{"start": at(s, CLOCK), "len": length, "lost": length, "link_dropped": 0, "cause": {"kind": "omitted"}} for s, length in gaps],
            "channel_gaps": [],
        }],
    }


def written(action: int, art: dict) -> dict:
    return {"kind": WRITTEN, "source": {"kind": "output", "output": "rec"}, "payload": {"action": action, "artifact": art}}


def rejected(action: int, reason: str) -> dict:
    return {"kind": REJECTED, "payload": {"action": action, "kind": "capture", "reason": reason}}


CANCELLED = "HD-11: cancelled by action 6"
NOT_QUEUED = "HD-14: no queued request 5"


class Fake:
    """A connection that answers from ``handler(request)`` and keeps every request it was sent (and the bodies it was asked to fill)."""

    abandoned = False

    def __init__(self, handler: Callable[[dict], dict], fill: Optional[bytes] = None):
        self.handler, self.sent, self.fill = handler, [], fill

    def call(self, request: dict, body: bytes = b"", into: Optional[bytearray] = None) -> Any:
        self.sent.append(request)
        reply = self.handler(request)
        if request["op"] == "read":
            data = self.fill if self.fill is not None else bytes(len(into))
            into[: len(data)] = data
            return reply, into
        return reply, b""

    def close(self) -> None:
        pass

    def ops(self) -> List[str]:
        """The ops sent, without ``status`` (which a call reads the Session's state with, any number of times)."""
        return [request["op"] for request in self.sent if request["op"] != "status"]


def connected(feed_port: str = "rx0_sc16", feed_component: str = "radio") -> dict:
    return {
        "run": "test", "dir": "", "start_instant": at(0), "now": at(0), "root_rate": {"num": 1_000_000_000, "den": 1},
        "capture_memory_bytes": 1 << 30, "event_kinds": ["sink.CAPTURE_WRITTEN", "sink.REQUEST_REJECTED"], "streams": {},
        "profile": {"bindings": {"radio": {}, "rec": {"feed": {"port": {"component": feed_component, "port": feed_port}, "policy": "drop_oldest", "capacity": 64}}}},
        "effective": {"radio": {"radio.rx.c0.stream": 0, "radio.rx.s0.sample_rate_hz": 1.0e6}},
    }


class Script:
    """The server's replies to a Session that makes one capture request (Action 5) and, on a timeout, one cancel (Action 6)."""

    def __init__(self, events: Optional[List[dict]] = None, timeout_first: bool = True, cancel_error: Optional[Exception] = None, wait: Optional[List[dict]] = None):
        self.events, self.cancel_error = events or [], cancel_error
        self.waits = list(wait or ([{"index": None, "now": at(1000), "horizon": at(1000)}] if timeout_first else []))
        self.submits = 0

    def __call__(self, request: dict) -> dict:
        op = request["op"]
        if op == "status":
            return {"now": at(0), "events": 0, "effective": {"radio": {"radio.rx.c0.stream": 0, "radio.rx.s0.sample_rate_hz": 1.0e6}}}
        if op == "submit":
            self.submits += 1
            if self.submits == 2 and self.cancel_error is not None:
                raise self.cancel_error
            return {"entry": {"outcome": {"kind": "admitted", "dispatched": [4 + self.submits]}}, "refused": [], "now": at(1000)}
        if op == "wait_for":
            return self.waits.pop(0) if self.waits else {"index": None, "now": at(1), "horizon": at(1)}  # a wait the test did not plan is one more `wait_for` its assertion sees
        if op == "read":
            return {}
        if op == "events":
            return {"events": self.events, "next": len(self.events)}
        raise AssertionError(f"unexpected {request}")


def session(script: Callable[[dict], dict], fill: Optional[bytes] = None, **kwargs: Any) -> ezsdr.Session:
    spec_ports = kwargs.pop("spec_ports", None)
    sdr = ezsdr.Session(Fake(script, fill), connected(**kwargs), bare=[("radio", "rx", 0)], **({} if spec_ports is None else {"session_spec": {"version": 1, "graph": {"components": {"sq": {"ports": spec_ports}}}}}))
    return sdr


class StopReadsItsAnswer(unittest.TestCase):
    """RM-46: ``stop(b)`` reads the radio's one answer out of what came with the ``submit`` and waits for nothing (RM-44, KC-21a)."""

    @staticmethod
    def told(action: int, outcome: str = "planned", ticks: Optional[int] = 50_000_000) -> dict:
        return {"kind": ezsdr.session.START_RESULT, "payload": {"action": action, "outcome": outcome, **({} if ticks is None else {"at": at(ticks)})}}

    @staticmethod
    def radio(*events: dict, ends: Optional[Exception] = None) -> ezsdr.Session:
        """A Session whose ``start()`` is Action 5 and whose ``stop(b)`` is Action 6, with ``events`` after it or ending the Run."""

        def handler(request: dict) -> dict:
            if request["op"] == "events":
                return {"events": list(events)}
            if request["op"] != "submit":
                return Script()(request)
            stop = request["action"]["verb"] == "stop_rx"
            if stop and ends is not None:
                raise ends
            return {"entry": {"action": request["action"], "outcome": {"kind": "admitted", "dispatched": [6 if stop else 5], "at": at(0)}}, "refused": [], "now": at(0)}

        return session(handler)

    def test_rm_46_the_one_answer_among_others_is_read_without_a_wait(self) -> None:
        for ticks, said in ((50_000_000, ["0.050000 s"]), (None, [])):
            sdr = self.radio(self.told(4), self.told(6, ticks=ticks), self.told(5, "not_started", None))
            self.assertEqual(sdr.rx.stop(sdr.rx.start(wait=False))["outcome"]["dispatched"], [6])
            self.assertEqual(sdr._connection.ops(), ["submit", "submit", "events"])
            with warnings.catch_warnings(record=True) as told:
                warnings.simplefilter("always")
                sdr.rx.start(wait=False)
            self.assertEqual([said for w in told for said in str(w.message).split(" after ")[1].split(":")[:1]], said, "the instant the radio gave, or none")

    def test_rm_46_a_missing_or_second_answer_is_an_error_and_nothing_is_waited_for(self) -> None:
        for what, events, said in (("none", [], "nothing"), ("another's", [self.told(4), self.told(5, "started")], "nothing"), ("no such outcome", [self.told(6, "uncertain")], "uncertain"),
                                    ("two", [self.told(6), self.told(6)], "planned and planned"), ("two that differ", [self.told(6), self.told(6, "refused", None)], "planned and refused")):
            with self.subTest(what):
                sdr = self.radio(*events)
                b = sdr.rx.start(wait=False)
                with self.assertRaisesRegex(ezsdr.Error, rf"^the stop was sent, but the radio answered {said}, not planned once: .*\(RM-46\)$"):
                    sdr.rx.stop(b)
                self.assertEqual(sdr._connection.ops(), ["submit", "submit", "events"])

    def test_rm_46_a_run_that_ends_in_the_stop_says_so(self) -> None:
        sdr = self.radio(ends=ezsdr.RunEnded("ended", "the Run is ending", {}))
        b = sdr.rx.start(wait=False)
        with self.assertRaisesRegex(ezsdr.RunEnded, "the Run is ending"):
            sdr.rx.stop(b)
        self.assertEqual(sdr._connection.ops(), ["submit", "submit"])


def cancel_action(request: int = 5, output: str = "rec") -> dict:
    return {"kind": "vocabulary", "ns": "sink", "verb": "cancel", "target": {"kind": "output", "output": output}, "at": None, "params": {"sink.request": request}}


class TimeoutCancels(unittest.TestCase):
    def test_ea_17_a_timed_out_request_that_never_started_is_cancelled_and_has_no_artifact(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        with self.assertRaises(ezsdr.CaptureTimeout) as raised:
            sdr.rx.capture(100, timeout=0.001)
        self.assertIsNone(raised.exception.artifact)
        sent = sdr._connection.sent
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for", "submit", "events"], "one cancel, and then no wait")
        submits = [r for r in sent if r["op"] == "submit"]
        self.assertEqual(submits[1]["action"], cancel_action())
        self.assertEqual([r["from"] for r in sent if r["op"] == "events"], [0], "the answers are read from the request's own start")

    def test_ea_17_a_timed_out_request_that_had_started_returns_the_partial_in_the_exception(self) -> None:
        partial = artifact(40, 10, partial=True)
        sdr = session(Script([written(5, partial)]), fill=bytes(160))
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.CaptureTimeout) as raised:
            sdr.rx.result(handle, 0.001)
        self.assertEqual(raised.exception.artifact, partial)
        (piece,) = sdr.pieces(raised.exception.artifact)
        self.assertEqual((piece.samples.shape, piece.start), ((40,), at(10, CLOCK)))
        with self.assertRaises(ezsdr.Error) as dead:
            sdr.rx.result(handle, 0.001)
        self.assertIs(type(dead.exception), ezsdr.Error, "a partial ends the handle too")

    def test_ea_17_a_request_filled_between_the_wait_and_the_cancel_returns_its_samples(self) -> None:
        whole = artifact(100)
        samples = (np.arange(100) + 1j * np.arange(100)).astype(np.complex64)
        sdr = session(Script([written(5, whole), rejected(6, NOT_QUEUED)]), fill=np.array([samples.real, samples.imag]).T.astype("<i2").tobytes())
        y = sdr.rx.capture(100, timeout=0.001)
        self.assertTrue(np.array_equal(y, (samples.view(np.float32) * SC16_STEP).view(np.complex64)), "the bytes of the capture, decoded")
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for", "submit", "events", "read"], "no advancing wait after the cancel")
        self.assertEqual([r for r in sdr._connection.sent if r["op"] == "wait_for"].__len__(), 1)

    def test_ea_17_a_capture_filled_in_the_race_with_a_gap_raises_capture_gap_before_read(self) -> None:
        gapped = artifact(100, gaps=((20, 10),))
        sdr = session(Script([written(5, gapped), rejected(6, NOT_QUEUED)]))
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            sdr.rx.capture(100, timeout=0.001)
        self.assertEqual(raised.exception.artifact, gapped)
        self.assertNotIn("read", sdr._connection.ops(), "a capture in memory is read once: not by a refusal")

    def test_ea_17_run_ended_during_the_cancel_propagates(self) -> None:
        ended = ezsdr.RunEnded("ended", "KC-21a: the data thread is blocked", {"termination": {"kind": "failed", "stage": "run", "reason": "KC-21a"}})
        sdr = session(Script(cancel_error=ended))
        with self.assertRaises(ezsdr.RunEnded) as raised:
            sdr.rx.capture(100, timeout=0.001)
        self.assertIs(raised.exception, ended)

    def test_ea_17_a_handle_is_dead_after_its_timeout(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.CaptureTimeout):
            sdr.rx.result(handle, 0.001)
        sent = len(sdr._connection.ops())
        for call in (lambda: sdr.rx.result(handle, 0.001), lambda: sdr.output("rec").pieces(handle, 0.001), lambda: sdr.output("rec").result(handle, 0.001)):
            with self.assertRaises(ezsdr.Error) as raised:
                call()
            self.assertIs(type(raised.exception), ezsdr.Error, "an Error, not another CaptureTimeout a loop would catch again")
            self.assertIn("timed out", str(raised.exception))
            self.assertIn("wait_for", str(raised.exception))
        self.assertEqual(len(sdr._connection.ops()), sent, "nothing is sent for a dead handle")

    def test_ea_17_a_completed_handle_is_not_dead(self) -> None:
        script = Script([written(5, artifact(100))], timeout_first=False, wait=[{"index": 0, "event": written(5, artifact(100)), "now": at(1), "horizon": at(1)}] * 2)
        sdr = session(script)
        handle = sdr.rx.request(100)
        sdr.rx.result(handle, 1.0)
        sdr.rx.result(handle, 1.0)  # the server says what it holds (``not_held`` for a capture in memory); the client does not refuse it
        self.assertEqual(sdr._connection.ops().count("read"), 2)

    def test_ea_17_a_handle_of_another_session_is_refused_before_waiting_or_cancelling(self) -> None:
        a, b = session(Script([rejected(5, CANCELLED)])), session(Script([]))
        handle = a.rx.request(100)
        sent_b = len(b._connection.ops())
        for call in (lambda: b.rx.result(handle, 0.001), lambda: b.output("rec").pieces(handle, 0.001)):
            with self.assertRaises(ezsdr.Error) as raised:
                call()
            self.assertIn("another Session", str(raised.exception))
        self.assertEqual((len(b._connection.ops()), a._connection.ops()), (sent_b, ["submit"]), "neither Session waited or cancelled")

    def test_ea_17_the_default_timeout_is_the_samples_a_block_and_a_second(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        with self.assertRaises(ezsdr.CaptureTimeout):
            sdr.rx.capture(500_000)
        (wait,) = [r for r in sdr._connection.sent if r["op"] == "wait_for"]
        self.assertEqual(wait["within"], at(1_502_000_000))  # 500 000 samples and a block of 2 000 at 1 MS/s, and one second

    def test_ea_17_the_default_timeout_counts_from_an_at_still_ahead(self) -> None:
        for call in ("result", "pieces"):
            with self.subTest(call=call):
                sdr = session(Script([rejected(5, CANCELLED)]))
                now = sdr.now["ticks"]
                instant = at(now + 2_000_000_000)
                handle = sdr.rx.request(500_000, at=instant)
                instant["ticks"] = 0  # the caller's own dict
                with self.assertRaises(ezsdr.CaptureTimeout):
                    getattr(sdr.rx, call)(handle)
                (wait,) = [r for r in sdr._connection.sent if r["op"] == "wait_for"]
                self.assertEqual(wait["within"], at(3_502_000_000))

    def test_ea_17_after_a_cancel_python_does_not_wait_again(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        with self.assertRaises(ezsdr.CaptureTimeout):
            sdr.rx.capture(100, timeout=0.5)
        self.assertEqual(sdr._connection.ops()[-2:], ["submit", "events"])
        self.assertEqual(len([r for r in sdr._connection.sent if r["op"] == "wait_for"]), 1)

    def test_ea_17_the_post_cancel_scan_starts_at_the_outstanding_cursor_and_skips_foreign_events(self) -> None:
        # Another requester's answer (Action 4) comes first and is read by the wait (index 3): the scan starts after it and goes past foreign events to this request's own.
        foreign = written(4, artifact(10, name="capture_4"))
        waits = [
            {"index": 3, "event": foreign, "now": at(10), "horizon": at(500)},
            {"index": None, "now": at(500), "horizon": at(500)},
        ]
        sdr = session(Script([written(7, artifact(10, name="capture_7")), written(5, artifact(100)), rejected(6, NOT_QUEUED)], wait=waits))
        y = sdr.rx.capture(100, timeout=0.001)
        self.assertEqual(y.shape, (100,))
        events = [r for r in sdr._connection.sent if r["op"] == "events"]
        self.assertEqual([r["from"] for r in events], [4])
        waits = [r for r in sdr._connection.sent if r["op"] == "wait_for"]
        self.assertEqual(waits[1]["until"], at(500), "the second wait keeps the first deadline")

    def test_ea_4_a_capture_wait_reply_without_index_is_a_timeout(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)], wait=[{"now": at(1000), "horizon": at(1000)}]))
        with self.assertRaises(ezsdr.CaptureTimeout):
            sdr.rx.capture(100, timeout=0.5)

    def test_ea_17_a_rejected_request_after_stop_stays_rejected(self) -> None:
        wait = [{"index": 2, "event": rejected(5, "HD-11: discarded by a Stop"), "now": at(10), "horizon": at(10)}]
        sdr = session(Script(wait=wait))
        with self.assertRaises(ezsdr.Rejected):
            sdr.rx.capture(100, timeout=1.0)
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for"], "nothing to cancel")

    def test_ea_17_a_request_the_stop_discarded_is_rejected_at_the_cancel_too(self) -> None:
        sdr = session(Script([rejected(5, "HD-11: discarded by a Stop"), rejected(6, NOT_QUEUED)]))
        with self.assertRaises(ezsdr.Rejected):
            sdr.rx.capture(100, timeout=0.001)

    def test_ea_17_a_keyboard_interrupt_while_waiting_sends_no_cancel(self) -> None:
        def interrupt(request: dict) -> dict:
            if request["op"] == "wait_for":
                raise KeyboardInterrupt
            return Script()(request)

        sdr = session(interrupt)
        with self.assertRaises(KeyboardInterrupt):
            sdr.rx.capture(100, timeout=1.0)
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for"])


class CancelMissed(unittest.TestCase):
    """The cancel's own answer (HD-14: no queued request, under the cancel's own Action id 6) says the request had left the queue before the cancel (P-3d)."""

    def test_ea_17_a_stop_that_cut_the_started_request_short_before_the_cancel_is_a_capture_gap_and_leaves_the_handle(self) -> None:
        partial = artifact(40, 10, partial=True)
        sdr = session(Script([written(5, partial), rejected(6, NOT_QUEUED)]), fill=bytes(160))
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.CaptureGap) as raised:
            sdr.rx.result(handle, 0.001)
        self.assertEqual(raised.exception.artifact, partial)
        self.assertIsNone(handle._ended, "the cancel did not end it")
        self.assertNotIn("read", sdr._connection.ops())

    def test_ea_17_the_cancels_own_answer_may_come_before_the_requests(self) -> None:
        # The client reads every answer before it decides, so the order of the two does not matter.
        sdr = session(Script([rejected(6, NOT_QUEUED), written(5, artifact(100))]))
        self.assertEqual(sdr.rx.capture(100, timeout=0.001).shape, (100,))

    def test_ea_17_another_actors_cancel_of_the_request_is_rejected_not_a_timeout(self) -> None:
        sdr = session(Script([rejected(5, "HD-11: cancelled by action 99"), rejected(6, NOT_QUEUED)]))
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.Rejected):
            sdr.rx.result(handle, 0.001)
        self.assertIsNone(handle._ended)
        out = session(Script([rejected(5, "HD-11: cancelled by action 99"), rejected(6, NOT_QUEUED)])).output("rec")
        with self.assertRaises(ezsdr.Rejected):
            out.pieces(out.request(100), 0.001)

    def test_ea_17_a_cancel_the_server_does_not_admit_is_rejected_and_the_handle_stays(self) -> None:
        refused = {"entry": {"outcome": {"kind": "rejected", "violations": []}}, "refused": [], "now": at(1000)}

        def script(request: dict) -> dict:
            if request["op"] == "submit" and request["action"]["verb"] == "cancel":
                return refused
            return Script()(request) if request["op"] != "submit" else {"entry": {"outcome": {"kind": "admitted", "dispatched": [5]}}, "refused": [], "now": at(0)}

        sdr = session(script)
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.Rejected):
            sdr.rx.result(handle, 0.001)
        self.assertIsNone(handle._ended)


class Pieces(unittest.TestCase):
    def test_out_pieces_a_whole_capture_is_one_piece_with_its_time(self) -> None:
        sdr = session(Script(wait=[{"index": 0, "event": written(5, artifact(100, 40)), "now": at(1), "horizon": at(1)}]))
        out = sdr.output("rec")
        pieces = out.pieces(out.request(100), 1.0)
        self.assertEqual([(p.start, p.samples.shape) for p in pieces], [(at(40, CLOCK), (100,))])

    def test_out_pieces_splits_at_gaps(self) -> None:
        gapped = artifact(100, 40, gaps=((60, 10),))
        sdr = session(Script(wait=[{"index": 0, "event": written(5, gapped), "now": at(1), "horizon": at(1)}]))
        out = sdr.output("rec")
        pieces = out.pieces(out.request(100), 1.0)
        self.assertEqual([(p.start, p.samples.shape) for p in pieces], [(at(40, CLOCK), (20,)), (at(70, CLOCK), (70,))])

    def test_out_pieces_an_unstarted_timeout_cancels_once_raises_and_kills_the_handle(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        out = sdr.output("rec")
        handle = out.request(100)
        with self.assertRaises(ezsdr.CaptureTimeout) as timed_out:
            out.pieces(handle, 0.001)
        self.assertIsNone(timed_out.exception.artifact)
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for", "submit", "events"])
        for call in (lambda: out.pieces(handle, 0.001), lambda: sdr.rx.result(handle, 0.001)):
            with self.assertRaises(ezsdr.Error):
                call()
        self.assertEqual(sdr._connection.ops().count("submit"), 2, "one cancel")

    def test_out_pieces_a_started_timeout_raises_with_the_partial_in_the_exception(self) -> None:
        sdr = session(Script([written(5, artifact(40, 10, partial=True))]))
        out = sdr.output("rec")
        with self.assertRaises(ezsdr.CaptureTimeout) as timed_out:
            out.pieces(out.request(100), 0.001)
        pieces = sdr.pieces(timed_out.exception.artifact)
        self.assertEqual([p.samples.shape for p in pieces], [(40,)])
        self.assertLess(sum(p.samples.shape[0] for p in pieces), 100, "a short sum is how a caller knows it was cut")

    def test_out_pieces_a_request_the_stop_discarded_is_rejected(self) -> None:
        sdr = session(Script(wait=[{"index": 2, "event": rejected(5, "HD-11: discarded by a Stop"), "now": at(1), "horizon": at(1)}]))
        out = sdr.output("rec")
        with self.assertRaises(ezsdr.Rejected):
            out.pieces(out.request(100), 1.0)

    def test_out_a_capture_that_is_no_longer_held_is_the_servers_refusal(self) -> None:
        def evicted(request: dict) -> dict:
            if request["op"] == "read":
                raise ezsdr.ServerError("not_held", "the capture was evicted", {})
            return Script(wait=[{"index": 0, "event": written(5, artifact(100)), "now": at(1), "horizon": at(1)}])(request)

        sdr = session(evicted)
        out = sdr.output("rec")
        with self.assertRaises(ezsdr.ServerError) as raised:
            out.pieces(out.request(100), 1.0)
        self.assertEqual(raised.exception.kind, "not_held")

    def test_out_request_inside_aligned_takes_the_instant_and_every_call_that_waits_is_refused_before_any_frame(self) -> None:
        # A call that waits advances the Run past the block's instant and may cancel: refused before anything is sent, the handle left usable (EA-16, P-8e).
        script = Script(wait=[{"index": 0, "event": written(5, artifact(100)), "now": at(1), "horizon": at(1)}])
        sdr = session(script)
        out, rx = sdr.output("rec"), sdr.rx  # (`sdr.rx` reads the Session's state)
        with sdr.aligned(at(5)):
            handle = out.request(100)
            (submit,) = [r for r in sdr._connection.sent if r["op"] == "submit"]
            self.assertEqual(submit["action"]["at"], at(5))
            before = len(sdr._connection.sent)
            for call in (lambda: out.pieces(handle, 1.0), lambda: out.result(handle, 1.0), lambda: rx.result(handle, 1.0), lambda: out.capture(1, timeout=1.0), lambda: rx.capture(1, timeout=1.0)):
                with self.assertRaises(ezsdr.Error) as raised:
                    call()
                self.assertIn("refused inside aligned", str(raised.exception))
            self.assertEqual(len(sdr._connection.sent), before, "no frame, `status` included")
        self.assertEqual(out.result(handle, 1.0).shape, (100,), "the handle is usable after the block")

    def test_rx_pieces_a_whole_capture_is_one_piece_with_its_time(self) -> None:
        sdr = session(Script(wait=[{"index": 0, "event": written(5, artifact(100, 40)), "now": at(1), "horizon": at(1)}]))
        pieces = sdr.rx.pieces(sdr.rx.request(100), 1.0)
        self.assertEqual([(p.start, p.samples.shape) for p in pieces], [(at(40, CLOCK), (100,))])

    def test_rx_pieces_a_timeout_raises_and_kills_the_handle(self) -> None:
        sdr = session(Script([rejected(5, CANCELLED)]))
        handle = sdr.rx.request(100)
        with self.assertRaises(ezsdr.CaptureTimeout):
            sdr.rx.pieces(handle, 0.001)
        self.assertEqual(sdr._connection.ops(), ["submit", "wait_for", "submit", "events"])
        for call in (lambda: sdr.rx.pieces(handle, 0.001), lambda: sdr.rx.result(handle, 0.001)):
            with self.assertRaises(ezsdr.Error):
                call()
        self.assertEqual(sdr._connection.ops().count("submit"), 2, "one cancel")

    def test_rx_pieces_inside_aligned_is_refused_before_any_frame(self) -> None:
        script = Script(wait=[{"index": 0, "event": written(5, artifact(100)), "now": at(1), "horizon": at(1)}])
        sdr = session(script)
        rx = sdr.rx  # (`sdr.rx` reads the Session's state)
        with sdr.aligned(at(5)):
            handle = rx.request(100)
            before = len(sdr._connection.sent)
            with self.assertRaises(ezsdr.Error) as raised:
                rx.pieces(handle, 1.0)
            self.assertIn("refused inside aligned", str(raised.exception))
            self.assertEqual(len(sdr._connection.sent), before, "no frame, `status` included")
        self.assertEqual(rx.result(handle, 1.0).shape, (100,), "the handle is usable after the block")


class OutputWidth(unittest.TestCase):
    PCM = np.array([1, -2, -32768, 32767], dtype="<i2").tobytes()  # two sc16 samples: (+1, -2) and (-32768, 32767)

    def test_sdr_output_decodes_by_the_ports_contract(self) -> None:
        sc16 = session(Script(wait=[{"index": 0, "event": written(5, artifact(2, partial=False)), "now": at(1), "horizon": at(1)}]), fill=self.PCM, feed_component="sq", feed_port="out", spec_ports=[SC16_PORT])
        y = sc16.output("rec").capture(2, timeout=1.0)
        expected = (np.array([1, -2, -32768, 32767], dtype=np.float32) * SC16_STEP).view(np.complex64)[None]
        self.assertTrue(np.array_equal(y, expected), y)
        cf32 = np.array([1 + 2j, -3 + 0.5j], dtype=np.complex64)
        port = {"name": "out", "direction": "out", "contract": "ezsdr.stream.cf32"}
        wide = session(Script(wait=[{"index": 0, "event": written(5, artifact(2, bps=8)), "now": at(1), "horizon": at(1)}]), fill=cf32.tobytes(), feed_component="sq", feed_port="out", spec_ports=[port])
        self.assertTrue(np.array_equal(wide.output("rec").capture(2, timeout=1.0), cf32[None]))
        # A radio's receive port keeps the rule it has: the sc16 view by its name, any other the cf32 view.
        radio = session(Script(wait=[{"index": 0, "event": written(5, artifact(2)), "now": at(1), "horizon": at(1)}]), fill=self.PCM)
        self.assertTrue(np.array_equal(radio.output("rec").capture(2), expected[0]))

    def test_sdr_output_of_an_unknown_width_is_refused_before_anything_is_sent(self) -> None:
        pdu = {"name": "out", "direction": "out", "contract": "ezsdr.pdu.bytes"}
        sdr = session(Script(), feed_component="sq", feed_port="out", spec_ports=[pdu])
        with self.assertRaises(ezsdr.Error) as raised:
            sdr.output("rec")
        self.assertIn("ezsdr.pdu.bytes", str(raised.exception))
        self.assertEqual(sdr._connection.sent, [])

    def test_sdr_output_requires_a_timeout_unless_it_is_a_radio_receive_stream(self) -> None:
        sdr = session(Script(), feed_component="sq", feed_port="out", spec_ports=[SC16_PORT])
        out = sdr.output("rec")
        handle = ezsdr.session.CaptureRequest("rec", 10, 0, {"outcome": {"kind": "admitted", "dispatched": [5]}}, sdr)
        for call in (lambda: out.capture(10), lambda: out.result(handle), lambda: out.pieces(handle)):
            with self.assertRaises(ezsdr.Error) as raised:
                call()
            self.assertIn("timeout", str(raised.exception))
        self.assertEqual(sdr._connection.sent, [], "nothing is sent before the check")
        radio = session(Script([rejected(5, CANCELLED)]))
        with self.assertRaises(ezsdr.CaptureTimeout):
            radio.output("rec").capture(10, timeout=0.5)

    def test_ea_17_a_handle_of_another_output_is_refused_and_never_gets_a_default_timeout(self) -> None:
        sdr = session(Script(), feed_component="sq", feed_port="out", spec_ports=[SC16_PORT])
        sdr._bindings["rx"] = {"feed": {"port": {"component": "radio", "port": "rx0_sc16"}}}  # the radio's own recorder, beside the component's
        handle = sdr.output("rec").request(100)
        sent = len(sdr._connection.ops())
        with self.assertRaises(ezsdr.Error) as raised:
            sdr.rx.result(handle)
        self.assertIn("output rec", str(raised.exception))
        self.assertEqual(len(sdr._connection.ops()), sent, "no wait, no cancel, and no default timeout from the radio's rate")

    def test_ea_17b_a_radio_output_capture_over_the_memory_sends_not_even_status(self) -> None:
        sdr = session(Script())
        with self.assertRaises(ezsdr.Error) as raised:
            sdr.output("rec").capture(1 << 40)
        self.assertIn("EA-17", str(raised.exception))
        self.assertEqual(sdr._connection.sent, [])

    def test_ea_17_a_session_spec_changed_while_connect_waits_changes_nothing(self) -> None:
        # The request and the Session hold one snapshot: the caller's dict changes while the server answers, and the Session still decodes what the server was sent.
        spec = {"version": 1, "graph": {"components": {"sq": {"ports": [dict(SC16_PORT)]}}}}
        sent: list = []

        class Conn:
            def __init__(self, *args: Any) -> None:
                pass

            def call(self, request: dict, body: bytes = b"", into: Any = None) -> Any:
                sent.append(json.loads(json.dumps(request)))
                spec["graph"]["components"]["sq"]["ports"][0]["contract"] = "ezsdr.stream.cf32"  # while `connect` waits for the reply
                return connected(feed_component="sq", feed_port="out"), b""

            def close(self) -> None:
                pass

        with unittest.mock.patch.object(ezsdr.session, "Connection", Conn):
            sdr = ezsdr.connect(session_spec=spec)
        self.assertEqual(sent[0]["session_spec"]["graph"]["components"]["sq"]["ports"][0]["contract"], "ezsdr.stream.sc16")
        self.assertEqual(sdr._feed_bps("rec"), 4, "the width of what the server was sent")

    def test_ea_17_a_spec_runs_readers_and_the_sessions_read_a_components_port_by_its_contract(self) -> None:
        # One sc16 fixture, three readers: `RunResult.capture`, `RunResult.pieces` and `Session.pieces` of the child Run's artifact. The port is named `out`, not `..._sc16`.
        art = {**artifact(2, bps=4, name="rec"), "uri": "file:///x/rec.sigmf-data"}
        body = {"version": 1, "graph": {"components": {"sq": {"ports": [dict(SC16_PORT)]}}}, "outputs": [{"id": "rec", "feed": {"port": {"component": "sq", "port": "out"}}}]}

        def handler(request: dict) -> dict:
            if request["op"] == "run_child":
                return {"entry": {"outcome": {"kind": "admitted", "dispatched": []}}, "manifest": {"artifacts": {"rec": [art]}, "spec": {"body": body}}, "path": None, "now": at(1)}
            return Script()(request)

        sdr = ezsdr.Session(Fake(handler, self.PCM), connected())
        result = sdr.run({"version": 1})
        expected = (np.array([1, -2, -32768, 32767], dtype=np.float32) * SC16_STEP).view(np.complex64)[None]
        def got(call: Callable[[], Any]) -> Any:
            try:
                return call()
            except ezsdr.Error as error:  # a refusal is the wrong outcome, told by the assertion below
                return str(error)

        for name, call in (("RunResult.capture", lambda: result.capture("rec")), ("RunResult.pieces", lambda: result.pieces(art)[0].samples), ("Session.pieces", lambda: sdr.pieces(art)[0].samples)):
            read = got(call)
            self.assertTrue(np.array_equal(read, expected), f"{name}: {read}")

    def test_ea_17_a_spec_run_output_of_a_contract_python_does_not_know_is_refused_by_every_reader(self) -> None:
        # An artifact of another contract is not decoded: every reader refuses it before a read.
        art = {**artifact(2, bps=4, name="rec"), "uri": "file:///x/rec.sigmf-data", "contract": "ezsdr.pdu.bytes"}
        port = {**SC16_PORT, "contract": "ezsdr.pdu.bytes"}
        body = {"version": 1, "graph": {"components": {"sq": {"ports": [port]}}}, "outputs": [{"id": "rec", "feed": {"port": {"component": "sq", "port": "out"}}}]}

        def handler(request: dict) -> dict:
            if request["op"] == "run_child":
                return {"entry": {"outcome": {"kind": "admitted", "dispatched": []}}, "manifest": {"artifacts": {"rec": [art]}, "spec": {"body": body}}, "path": None, "now": at(1)}
            return Script()(request)

        sdr = ezsdr.Session(Fake(handler, self.PCM), connected())
        result = sdr.run({"version": 1})
        before = len(sdr._connection.sent)
        for call in (lambda: result.capture("rec"), lambda: result.pieces(art), lambda: sdr.pieces(art)):
            with self.assertRaises(ezsdr.Error) as raised:
                call()
            self.assertIn("ezsdr.stream.cf32 or ezsdr.stream.sc16", str(raised.exception))
        self.assertEqual(len(sdr._connection.sent), before, "nothing is read")

    def test_ea_17_a_session_spec_changed_after_connect_changes_nothing(self) -> None:
        for sent, changed in (("ezsdr.stream.sc16", "ezsdr.pdu.bytes"), ("ezsdr.pdu.bytes", "ezsdr.stream.sc16")):
            with self.subTest(sent=sent):
                spec = {"version": 1, "graph": {"components": {"sq": {"ports": [{**SC16_PORT, "contract": sent}]}}}}
                fake = Fake(Script())
                fake.call = lambda request, body=b"", into=None: (connected(feed_component="sq", feed_port="out"), b"")
                fake.close = lambda: None
                with unittest.mock.patch.object(ezsdr.session, "Connection", lambda *args: fake):
                    sdr = ezsdr.connect(session_spec=spec)
                spec["graph"]["components"]["sq"]["ports"][0]["contract"] = changed
                if sent == "ezsdr.stream.sc16":
                    sdr.output("rec")  # the server was sent sc16
                else:
                    with self.assertRaises(ezsdr.Error) as raised:
                        sdr.output("rec")
                    self.assertIn(sent, str(raised.exception))

    def test_sdr_output_validates_before_any_io(self) -> None:
        sdr = session(Script())
        for name in ("unknown", "radio"):  # no such output; a binding with no feed
            with self.assertRaises(ezsdr.Error):
                sdr.output(name)
        self.assertEqual(sdr._connection.sent, [])


class ArtifactContract(unittest.TestCase):
    """The width is the artifact's ``contract`` and nothing else: of a capture no call of the Session asked for (EA-17)."""

    CF32 = np.array([1 + 2j, -3 + 0.5j], dtype=np.complex64)

    def test_ea_17_pieces_reads_a_capture_anyone_asked_for_by_its_contract(self) -> None:
        # Action 99 is none of the Session's (a schedule's, a component's, a raw request of an output fed otherwise): the recorder's feed says sc16, and the cf32 artifact is read as cf32.
        for bps, fill, want in ((8, self.CF32.tobytes(), self.CF32), (4, OutputWidth.PCM, (np.array([1, -2, -32768, 32767], dtype=np.float32) * SC16_STEP).view(np.complex64))):
            with self.subTest(bps=bps):
                art = artifact(2, bps=bps)
                sdr = session(Script(wait=[{"index": 0, "event": written(99, art), "now": at(1), "horizon": at(1)}]), fill=fill)
                event = sdr.wait_for([WRITTEN], timeout=1.0)
                (piece,) = sdr.pieces(event["payload"]["artifact"])
                np.testing.assert_array_equal(piece.samples, want)
                (again,) = ezsdr.session.RunResult(sdr, None, {"artifacts": {"rec": [art]}}, None).pieces(art)
                np.testing.assert_array_equal(again.samples, [want])

    def test_ea_17_an_artifact_of_another_or_no_contract_is_refused_before_anything_is_sent(self) -> None:
        for contract, stated in (("ezsdr.pdu.bytes", "states the contract ezsdr.pdu.bytes"), (None, "states no contract")):
            with self.subTest(contract=contract):
                art = {**artifact(2, name="rec"), "contract": contract}
                if contract is None:
                    del art["contract"]
                sdr = session(Script(wait=[{"index": 0, "event": written(99, art), "now": at(1), "horizon": at(1)}]))
                sdr.wait_for([WRITTEN], timeout=1.0)
                result = ezsdr.session.RunResult(sdr, None, {"artifacts": {"rec": [art]}}, None)
                before = len(sdr._connection.sent)
                for call in (lambda: sdr.pieces(art), lambda: result.pieces(art), lambda: result.capture("rec")):
                    with self.assertRaises(ezsdr.Error) as raised:
                        call()
                    self.assertIn(f"EA-17: rec {stated}, not ezsdr.stream.cf32 or ezsdr.stream.sc16", str(raised.exception))
                self.assertEqual(len(sdr._connection.sent), before)

    def test_ea_17_a_partial_capture_of_another_contract_is_an_error_not_a_capture_gap(self) -> None:
        art = {**artifact(2, name="rec", partial=True), "contract": "ezsdr.pdu.bytes"}
        sdr = session(Script(wait=[{"index": 0, "event": written(5, art), "now": at(1), "horizon": at(1)}]))
        result = ezsdr.session.RunResult(sdr, None, {"artifacts": {"rec": [art]}}, None)
        handle = ezsdr.session.CaptureRequest("rec", 2, 0, {"outcome": {"kind": "admitted", "dispatched": [5]}}, sdr)
        for name, call in (("samples", lambda: ezsdr.samples(b"", art)), ("RunResult.capture", lambda: result.capture("rec")), ("result", lambda: sdr._result(handle, 1.0))):
            with self.subTest(call=name), self.assertRaises(ezsdr.Error) as raised:
                call()
            self.assertNotIsInstance(raised.exception, ezsdr.CaptureGap)
            self.assertIn("states the contract ezsdr.pdu.bytes", str(raised.exception))

    def test_ea_17_samples_refuses_an_sc16_that_contradicts_the_contract(self) -> None:
        data = bytes(16)
        for bps, sc16 in ((8, True), (4, False)):
            with self.subTest(bps=bps), self.assertRaises(ezsdr.Error) as raised:
                ezsdr.samples(data[: 2 * bps], artifact(2, bps=bps), sc16=sc16)
            self.assertIn(f"sc16={sc16} contradicts its contract", str(raised.exception))
        for bps in (8, 4):  # agreeing, or not said
            for sc16 in (None, bps == 4):
                self.assertEqual(ezsdr.samples(data[: 2 * bps], artifact(2, bps=bps), sc16=sc16).shape, (1, 2))


class Connect(unittest.TestCase):
    """``connect``'s ``session_spec`` and ``inputs`` over a patched ``Connection``: the frame and what is sent, never a process."""

    def patched(self, reply: Optional[Exception] = None) -> tuple:
        calls: List[tuple] = []

        class Conn:
            def __init__(self, *args: Any) -> None:
                calls.append(("spawn",))

            def call(self, request: dict, body: bytes = b"", into: Any = None) -> Any:
                calls.append((request, body))
                if reply is not None:
                    raise reply
                return connected_reply(), b""

            def close(self) -> None:
                pass

        return unittest.mock.patch.object(ezsdr.session, "Connection", Conn), calls

    def test_connect_session_spec_and_inputs_have_the_shape_of_run(self) -> None:
        patch, calls = self.patched()
        spec = {"version": 1, "graph": {"components": {}, "links": []}}
        with patch:
            ezsdr.connect(session_spec=spec, inputs=[({"id": "a"}, b"abc"), ({"id": "b"}, b"de")])
            ezsdr.connect()
        (first, body), (advance, _), (plain, plain_body), (again, _) = calls[1], calls[2], calls[4], calls[5]
        # A connect whose radio has a receive stream returns 1 ms after T0 (EA-16i): one `advance` behind each.
        self.assertEqual(advance, {"op": "advance", "to": at(1_000_000)})
        self.assertEqual(again, advance)
        self.assertEqual(len(calls), 6, "nothing else is sent")
        self.assertEqual((first["session_spec"], first["inputs"], body), (spec, [3, 2], b"abcde"))
        self.assertEqual((plain, plain_body), ({"op": "connect"}, b""), "no session_spec and no inputs: no key, as today")

    def test_connect_does_not_add_a_version_and_refuses_bad_documents_before_a_server_starts(self) -> None:
        patch, calls = self.patched()
        with patch:
            ezsdr.connect(session_spec={"graph": {}})
            self.assertEqual(calls[1][0]["session_spec"], {"graph": {}}, "the server says `version` is required (SB-10); Python does not add it")
            calls.clear()
            for bad in ({"graph": float("nan")}, {"graph": "\ud800"}):
                with self.assertRaises(ValueError):
                    ezsdr.connect(session_spec=bad)
            with self.assertRaises(Exception):
                ezsdr.connect(session_spec={"version": 1}, inputs=[({"id": "a"}, "not bytes")])
        self.assertEqual(calls, [], "no server was started")

    def test_run_ended_guidance_for_a_component_on_the_shipped_server(self) -> None:
        reason = "KC-12: fragment island_0: NX-3: component sq names implementation ezsdr.acceptance.squelch, which this Executor does not have"
        ended = ezsdr.RunEnded("ended", "EA-10: the Session ended while it was being connected", {"termination": {"kind": "failed", "stage": "prepare", "reason": reason}})
        patch, _ = self.patched(ended)
        with patch, self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(session_spec={"version": 1})
        self.assertIn("NX-3", str(raised.exception))
        self.assertIn("EZSDR_SERVER", str(raised.exception), "it says where a component's implementation is: a server that embeds it")
        other = ezsdr.RunEnded("ended", "EA-10: the Session ended while it was being connected", {"termination": {"kind": "failed", "stage": "plan", "reason": "SB-25: a link has no placement"}})
        patch, _ = self.patched(other)
        with patch, self.assertRaises(ezsdr.RunEnded) as raised:
            ezsdr.connect(session_spec={"version": 1})
        self.assertNotIn("EZSDR_SERVER", str(raised.exception))

    def test_stage_hint(self) -> None:
        # EA-10d: a reason that points to `--list-stages` gets the stage note, one that does not gets none, and a reason with the NX-3 token as well gets both.
        def message(reason: str) -> str:
            ended = ezsdr.RunEnded("ended", "EA-10: the Session ended while it was being connected", {"termination": {"kind": "failed", "stage": "validate", "reason": reason}})
            patch, _ = self.patched(ended)
            with patch, self.assertRaises(ezsdr.RunEnded) as raised:
                ezsdr.connect(session_spec={"version": 1})
            return str(raised.exception)

        listed = "CH-13: sim.radios.radio.tx.0.stages[0]: model lab.memory_polynomial is not in this server (see the server's --list-stages)"
        text = message(listed)
        self.assertIn(ezsdr.session.STAGE_HINT, text)
        self.assertNotIn("NX-3", text)
        text = message("MR-44: sim.radios.radio.tx.0.stages[0] (lab.phase_noise): unknown field `--list-stages`")
        self.assertNotIn(ezsdr.session.STAGE_HINT, text, "a refusal that merely contains the word is not a missing stage")
        text = message("CH-13: sim.radios.radio.tx.0.stages[0]: version is required for model lab.memory_polynomial (this server's is \"lab.memory_polynomial 1\")")
        self.assertNotIn(ezsdr.session.STAGE_HINT, text)
        self.assertNotIn("EZSDR_SERVER", text)
        text = message(f"KC-12: fragment island_0: NX-3: component sq names implementation ezsdr.acceptance.squelch, which this Executor does not have; {listed}")
        self.assertIn(ezsdr.session.NX3_HINT, text)
        self.assertIn(ezsdr.session.STAGE_HINT, text)


def connected_reply() -> dict:
    reply = connected()
    reply["profile"] = {"bindings": {}}
    return reply


if __name__ == "__main__":
    unittest.main()
