"""What Python tells that did not go as asked (design/16-easy-api.md EA-16c, plan/maintenance/42-what-python-tells.md).

    cargo build -p ezsdr-server
    EZSDR_SERVER=<target>/debug/ezsdr-server python3 -m unittest discover -s python/tests

The classes over a scripted connection need no server; the others fail without it, naming how to build it (GY-7).
"""

from __future__ import annotations

import re
import copy
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
import unittest.mock
import warnings
from contextlib import contextmanager
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402
from ezsdr import session as S  # noqa: E402

ROOT = {"node": 0, "local": 2}


def point(ms: float) -> dict:
    return {"domain": ROOT, "ticks": int(ms * 1_000_000)}


def event(of: str, ms: float = 1, severity: str = "warning", stream: str = "radio/tx/s0", **payload: object) -> dict:
    return {"kind": of, "severity": severity, "time": point(ms), "source": {"kind": "node", "node": {"node": 0, "path": stream}}, "payload": payload}


def underflow(ms: float, resumes: float = None, cause: str = "starved", outcome: str = None) -> dict:
    outcome = outcome or ("ended" if resumes is None else "resumes")
    return event("radio.TX_UNDERFLOW", ms, cause=cause, outcome=outcome, **({} if resumes is None else {"resumes_at": point(resumes)}))


class Scripted:
    """A connection that holds the Run's events and answers the calls a warning test makes."""

    abandoned = False

    def __init__(self) -> None:
        self.events: list = []
        self.sent: list = []
        self.manifest: dict = None

    def call(self, request: dict, body: bytes = b"", into: object = None) -> tuple:
        op, count = request["op"], len(self.events)
        self.sent.append(op)
        if op == "events":
            return {"events": self.events[request["from"]:], "next": count}, b""
        if op == "advance":
            return {"now": point(0), "events": count}, b""
        if op == "status":
            return {"now": point(0), "events": count, "sample_clocks": [], "effective": {"radio": {}}}, b""
        if op == "wait_for":
            index = next((i for i in range(request["from"], count) if self.events[i]["kind"] in request["kinds"]), None)
            return {"index": index, "event": None if index is None else self.events[index], "now": point(0), "horizon": point(9), "events": count}, b""
        if op == "submit":
            return {"entry": {"outcome": {"kind": "admitted", "dispatched": [7]}, "action": request["action"]}, "refused": [], "now": point(0), "events": count}, b""
        if op == "finish":
            return {"manifest": self.manifest, "path": "/m"}, b""
        raise AssertionError(op)

    def close(self) -> None:
        pass


def scripted() -> tuple:
    connection = Scripted()
    connected = {
        "run": "r", "dir": "/nowhere", "profile": {}, "start_instant": point(0), "now": point(0), "root_rate": {"num": 1_000_000_000, "den": 1},
        "effective": {"radio": {}}, "capture_memory_bytes": 1 << 20, "event_kinds": ["radio.TX_UNDERFLOW", "radio.TIME_ERROR"],
    }
    return S.Session(connection, connected), connection


@contextmanager
def recorded(action: str = "always"):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter(action)
        yield caught


@contextmanager
def promoted():
    with warnings.catch_warnings():
        warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)
        yield


class Texts(unittest.TestCase):
    def told(self, *events: dict, **kw: object) -> list:
        when = S._When(ROOT, S.Fraction(10**9), S.Fraction(0), [])
        kw.setdefault("raised", set())
        return [(type(w), str(w)) for w in S._event_warnings(events, when, kw.pop("raised"), 1000, **kw)]

    def test_rm_16_an_end_of_the_run_is_told_of_the_callers_own_burst_only(self) -> None:
        refused = event("radio.COMMAND_REJECTED", severity="error", kind="tx_burst", action=7, reason="RM-16: the Run ended before the burst began")
        self.assertEqual(len(self.told(refused, own={7})), 1)
        self.assertEqual(self.told(refused, own={6}), [], "a component's")
        self.assertEqual(self.told(refused, own={7}, ended=True), [], "the failure tells it")

    def test_ea_16c_each_row_of_the_table(self) -> None:
        T, E, R = ezsdr.TransmitWarning, ezsdr.EzsdrWarning, ezsdr.RecordBoundWarning
        late = dict(cause="late", late_by_ns=2_000_000, target=point(1))
        rows = [
            (underflow(1, 2), T, "radio/tx/s0 ran out of samples at 0.001000 s and resumes at 0.002000 s: the host did not keep up. Lower the rate, or play the repeat from the device with \"tx_replay\": true; see KL-5"),
            (underflow(1, cause="lost"), T, "transmission on radio/tx/s0 ended at 0.001000 s (lost): start it again with repeat()"),
            (underflow(1, 2, "lost"), T, "radio/tx/s0 sent nothing, or not all, from 0.001000 s to 0.002000 s: the device got the samples late or lost some"),
            (underflow(1, cause="lost", outcome="unknown"), T, "samples may be missing on radio/tx/s0 at 0.001000 s (lost): the radio does not say whether the transmission goes on"),
            (underflow(1, outcome="a_later_one"), T, "samples may be missing on radio/tx/s0 at 0.001000 s (starved): the radio does not say whether the transmission goes on"),
            (underflow(2, 1), T, "radio/tx/s0 ran out of samples, as reported at 0.002000 s, and was to resume at 0.001000 s: the host did not keep up. Lower the rate, or play the repeat from the device with \"tx_replay\": true; see KL-5"),
            (underflow(2, 1, "lost"), T, "radio/tx/s0 sent nothing, or not all, until 0.001000 s or later, as reported at 0.002000 s: the device got the samples late or lost some"),
            (event("radio.TIME_ERROR", severity="error", outcome="send_asap", starts_at=point(3), **late), T, "radio/tx/s0 was asked to start at 0.001000 s and starts at 0.003000 s: it was 0.002000 s late; ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="send_asap", **late), T, "radio/tx/s0 was asked to start at 0.001000 s and starts as soon as it can: it was 0.002000 s late; ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="send_asap", cause="late", starts_at=point(3), target=point(1)), T, "radio/tx/s0 was asked to start at 0.001000 s and starts at 0.003000 s: ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="drop", cause="unclosed_burst", late_by_ns=2_000_000, target=point(1)), T, "a burst on radio/tx/s0 for 0.001000 s was not sent as asked (unclosed_burst, drop): ask further ahead and send it again"),
            (event("radio.TIME_ERROR", severity="error", cause="late", outcome="late_radiated", target=point(1)), T, "a repeat on radio/tx/s0 for 0.001000 s started late: samples went out, and the radio stopped it. Ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="late_at_device", resumes_at=point(3), **late), T,
             "the device reported a burst on radio/tx/s0 for 0.001000 s as late: it may not have been sent, or not on every channel, and is to resume at 0.003000 s; ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="late_at_device", **late), T,
             "the device reported a burst on radio/tx/s0 for 0.001000 s as late: it may not have been sent, or not on every channel; ask further ahead"),
            (event("radio.TIME_ERROR", severity="error", outcome="drop", **late), T, "a burst on radio/tx/s0 for 0.001000 s was not sent as asked (late, drop): it was 0.002000 s late; ask at least that much later and send it again"),
            (event("radio.TIME_ERROR", severity="error", outcome="drop", cause="late", late_by_ns=127_263_158, target=point(1)), T, "a burst on radio/tx/s0 for 0.001000 s was not sent as asked (late, drop): it was 0.127264 s late; ask at least that much later and send it again"),
            (event("radio.TIME_ERROR", severity="error", outcome="drop", cause="late", target=point(1)), T, "a burst on radio/tx/s0 for 0.001000 s was not sent as asked (late, drop): ask further ahead and send it again"),
            (event("radio.COMMAND_REJECTED", severity="error", action=3, kind="tx_burst", reason="RM-13: no"), E,
             "tx_burst on radio/tx/s0 was refused after its call returned: RM-13: no"),
            (event("radio.COMMAND_REJECTED", severity="error", kind="tx_flush", reason="UR-21: gone"), E, "tx_flush on radio/tx/s0 was refused after its call returned: UR-21: gone"),
            (event("radio.COMMAND_REJECTED", severity="error", stream="radio/rx/s0", kind="start", reason="UR-17: gone"), E, "start on radio/rx/s0 was refused after its call returned: UR-17: gone"),
            (event("radio.COMMAND_REJECTED", severity="error", action=3, kind="command", reason="UR-26: not supported"), E,
             "command on radio/tx/s0 was refused after its call returned: UR-26: not supported. It did not take effect; ask again"),
            ({**event("sink.REQUEST_REJECTED", action=3, kind="command", reason="HD-10: no"), "source": {"kind": "output", "output": "rec"}}, E,
             "a capture request on rec was refused after its call returned: HD-10: no. It did not take effect; ask again"),
            (event("ezsdr.EVENTS_OMITTED", source={"kind": "node", "node": {"node": 0, "path": "radio/rx/s0"}}, kind="radio.TX_UNDERFLOW"), R,
             "more than 1000 radio.TX_UNDERFLOW of radio/rx/s0: later ones are only counted. Raise delivered_per_source_kind; see KL-48"),
            (event("ezsdr.LINK_BACKPRESSURE", stream="radio/rx/s0"), E,
             "ezsdr.LINK_BACKPRESSURE from radio/rx/s0 at 0.001000 s: {}. See the event tables of the specifications for what to do"),
            (event("radio.LATE_COMMAND", applied=1), E, 'radio.LATE_COMMAND from radio/tx/s0 at 0.001000 s: {"applied": 1}. See the event tables of the specifications for what to do'),
            ({**event("radio.LATE_COMMAND", requested=point(1), applied=point(3)), "source": {"kind": "node", "node": {"node": 0, "path": "radio/rx/s0"}}}, E,
             "rx stream 0 of radio was asked to start at 0.001000 s and was moved to 0.003000 s: ask further ahead"),
            ({**event("radio.LATE_COMMAND", requested=point(1)), "source": {"kind": "node", "node": {"node": 0, "path": "radio/rx/s0"}}}, E,
             "rx stream 0 of radio was asked to start at 0.001000 s and did not start then: ask further ahead"),
        ]
        for given, cls, text in rows:
            with self.subTest(text=text):
                self.assertEqual(self.told(given), [(cls, text)])

    def test_ea_16c_a_late_start_and_a_device_miss_are_told_apart(self) -> None:
        source = {"kind": "node", "node": {"node": 0, "path": "radio2/rx/s1"}}
        start, miss = [{**event("radio.LATE_COMMAND", requested=point(a), applied=point(b)), "source": source} for a, b in ((1, 3), (3, 4))]
        refused = {**event("radio.LATE_COMMAND", requested=point(3)), "source": source}
        self.assertEqual([text for _, text in self.told(start, miss, refused)], [
            "rx stream 1 of radio2 was asked to start at 0.001000 s and was moved to 0.003000 s: ask further ahead",
            "rx stream 1 of radio2 was asked to start at 0.003000 s and was moved to 0.004000 s: ask further ahead",
            "rx stream 1 of radio2 was asked to start at 0.003000 s and did not start then: ask further ahead",
        ], "one asked instant with two answers is two warnings")

    def test_ea_16c_the_silent_events(self) -> None:
        for quiet in (
            event("sink.CAPTURE_WRITTEN", severity="info"), event("radio.RX_OVERFLOW"), event("radio.START_LEAD_SHORT"),
            event("radio.TIME_ERROR", severity="error", cause="late", outcome="refused", late_by_ns=1, target=point(1)), event("x.DEBUG", severity="debug"),
        ):
            with self.subTest(kind=quiet["kind"]):
                self.assertEqual(self.told(quiet), [])
        for check, warned in (("ezsdr.dispatch", 0), ("radio.gain", 1)):
            self.assertEqual(len(self.told(event("ezsdr.COMPONENT_ACTION_REFUSED", action=2, violations=1, check=check))), warned, check)
        fatal = event("radio.CLOCK_LOST", severity="fatal")
        self.assertEqual(len(self.told(fatal)), 1, "the Run went on after it")
        self.assertEqual(self.told(fatal, ended=True), [], "told as the Run's end")
        self.assertEqual(self.told(event("ezsdr.EVENTS_OMITTED"), omitted=False), [])
        raised = {3}
        self.assertEqual(self.told(event("radio.COMMAND_REJECTED", severity="error", action=3, kind="k", reason="r"), raised=raised), [])
        self.assertEqual(raised, set(), "the id is dropped once its event passed")

    def test_ea_16_a_sample_too_large_for_cf32_is_refused(self) -> None:
        for x in (np.array([0, 1e300]), np.array([[1e39j]])):
            with self.subTest(x=x), recorded() as caught:
                with self.assertRaisesRegex(ezsdr.Error, "too large for cf32"):
                    S._cf32(x)
                self.assertEqual(caught, [])

    def test_ea_16c_clipping_of_a_huge_sample_warns_only_that_it_clips(self) -> None:
        with recorded() as caught:
            S._clipping(np.array([1e35], dtype="<c8").tobytes())
        self.assertEqual([w.category for w in caught], [ezsdr.TransmitWarning])

    def test_ea_16c_the_instants_of_a_manifest_count_from_the_armed_transition(self) -> None:
        manifest = {
            "run": {"transitions": [{"state": {"kind": "armed"}, "at": point(1000)}, {"state": {"kind": "running"}, "at": point(1350)}]},
            "binding": {"body": {"environment": {"ezsdr.time": {"start_lead_ns": 2_000_000_000}}}},
        }
        self.assertEqual(S._manifest_when(manifest).seconds(point(3050)), "0.050000 s")

    def test_ea_16c_a_telling_lists_the_clocks_at_most_once(self) -> None:
        listed: list = []
        when = S._When(ROOT, S.Fraction(10**9), S.Fraction(0), [], lambda: listed.append(1) or [])
        for _ in range(3):
            self.assertEqual(when.seconds({"domain": {"node": 1, "local": 2}, "ticks": 5}), "tick 5")
        self.assertEqual(len(listed), 1)

    def test_ea_16c_an_order_across_clocks_lists_the_clocks_too(self) -> None:
        domain = {"node": 1, "local": 2}
        clock = {"domain": domain, "root": ROOT, "origin": point(0), "root_ticks_per_tick": {"num": 2, "den": 1}}
        when = S._When(ROOT, S.Fraction(10**9), S.Fraction(0), [], lambda: [clock])
        self.assertTrue(when.before({"domain": domain, "ticks": 500_000}, point(2)))
        self.assertFalse(when.before({"domain": domain, "ticks": 1_500_000}, point(2)))

    def test_ea_16c_clipping_is_the_radio_s_own_rule(self) -> None:
        def clips(value: float) -> bool:
            with recorded() as caught:
                S._clipping(np.array([0, value], dtype="<c8").tobytes())
            return bool(caught)

        for value, warned in ((1 + 0.4 / 32767, False), (-32768 / 32767, False), (-1.00003052, False), (1 + 0.6 / 32767, True), (-32769 / 32767, True), (1j * 2, True)):
            with self.subTest(value=value):
                self.assertEqual(clips(value), warned)

    def test_ea_16c_connect_s_values_are_compared_by_closeness(self) -> None:
        initial = {"radio": {"rx": [{"number": 0, "channels": [0], "frequency": {"0": 2.4e9}}]}}
        for applied, warned in ((2.4e9 * (1 + 1e-15), 0), (2.4e9 + 1, 1)):
            self.assertEqual(len(S._initial_coercions(initial, {"effective": {"radio": {"radio.rx.c0.frequency_hz": applied}}}, {})), warned)

    def test_ea_16c_two_causes_of_one_outcome_are_two_warnings(self) -> None:
        late = dict(severity="error", outcome="drop", late_by_ns=1, target=point(1))
        self.assertEqual(len(self.told(event("radio.TIME_ERROR", cause="late", **late), event("radio.TIME_ERROR", cause="unclosed_burst", **late))), 2)

    def test_ea_16c_one_warning_per_source_kind_and_cause(self) -> None:
        ((_, text),) = self.told(*(underflow(i + 1, i + 2) for i in range(1000)))
        self.assertIn("ran out of samples at 0.001000 s", text)
        self.assertTrue(text.endswith("; 1000 times, last at 1.000000 s"), text)
        self.assertEqual(len(self.told(underflow(1, 2), underflow(2), underflow(3, 4, "lost"), event("radio.TX_UNDERFLOW", stream="radio/tx/s1", cause="starved", outcome="ended"))), 4)


class Cursor(unittest.TestCase):
    def test_ea_16c_an_event_is_told_once_by_the_next_waiting_call_and_never_by_a_sending_one(self) -> None:
        sdr, connection = scripted()
        connection.events.append(underflow(1, 2))
        with recorded() as caught:
            sdr.set("radio", "radio.tx.c0.gain_db", 1.0)
            sdr.stop("radio/tx/s0", wait=False)
            self.assertEqual(sdr.events(), connection.events)
            self.assertEqual(caught, [], "sending calls and events() tell nothing")
            sdr.sleep(0.001)
            sdr.sleep(0.001)
            connection.events.append(underflow(3))
            sdr.wait_until(point(1))
            self.assertEqual(len(caught), 2, "wait_until tells")
            caught.pop()
        self.assertEqual([w.category for w in caught], [ezsdr.TransmitWarning])
        self.assertEqual(caught[0].filename, __file__, "it points at the caller")
        self.assertEqual(connection.sent.count("events"), 3, "the user's, and one for each new event")

    def test_ea_16c_the_answer_to_the_clients_own_cancel_is_not_told(self) -> None:
        sdr, connection = scripted()
        artifact = {"id": "a", "uri": "mem:a", "hash": "h", "continuity": []}
        connection.events += [event("sink.CAPTURE_WRITTEN", severity="info", action=3, artifact=artifact), event("sink.REQUEST_REJECTED", action=7, reason="HD-14: no queued request 3")]
        handle = S.CaptureRequest("rec", 100, 0, {"outcome": {"dispatched": [3]}}, sdr)
        self.assertEqual(sdr._cancel(handle, 0, 1.0), (artifact, False), "it filled before the cancel")
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual(caught, [])

    def test_ea_16c_a_refusal_the_wait_raised_is_not_told_after_an_earlier_event(self) -> None:
        sdr, connection = scripted()
        connection.events += [underflow(1), event("sink.REQUEST_REJECTED", action=3, reason="HD-8: stopped")]
        handle = S.CaptureRequest("rec", 100, 0, {"outcome": {"dispatched": [3]}}, sdr)
        with self.assertRaises(ezsdr.Rejected):
            sdr._await(handle, 1.0)
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual([w.category.__name__ for w in caught], ["TransmitWarning"])

    def test_ea_16c_a_warning_queued_earlier_carries_the_capture_of_the_call_that_gives_it(self) -> None:
        sdr, connection = scripted()
        first, second = ({"id": name, "contract": "ezsdr.stream.cf32", "continuity": [{"channels": 1, "first": point(ms), "end": point(ms + 1)}]} for name, ms in (("a", 10), ("b", 20)))
        connection.events += [underflow(1, 2), underflow(3)]
        sdr._status()  # the reply that counts the events
        given = []
        with promoted():
            for artifact in (first, second):
                with self.assertRaises(ezsdr.TransmitWarning) as raised:
                    sdr._tell(artifact=artifact)
                given.append(raised.exception)
        self.assertEqual([w.artifact["id"] for w in given], ["a", "b"])
        self.assertTrue(str(given[1]).endswith("; this capture is 0.020000 s to 0.021000 s"), str(given[1]))

    def test_ea_16c_two_pending_warnings_come_from_two_calls_under_an_error_filter(self) -> None:
        sdr, connection = scripted()
        connection.events += [underflow(1, 2), underflow(3)]
        with promoted():
            with self.assertRaises(ezsdr.TransmitWarning) as first:
                sdr.sleep(0.001)
            with self.assertRaises(ezsdr.TransmitWarning) as second:
                sdr.sleep(0.001)
            sdr.sleep(0.001)
        self.assertIn("ran out", str(first.exception))
        self.assertIn("ended", str(second.exception))
        self.assertIsNone(first.exception.artifact)
        self.assertIsNone(first.exception.result)

    def test_ea_16c_wait_for_tells_what_came_before_its_event_and_keeps_it_after_a_promoted_warning(self) -> None:
        sdr, connection = scripted()
        connection.events += [underflow(1, 2), event("radio.TIME_ERROR", severity="error", cause="late", outcome="drop", late_by_ns=1, target=point(3))]
        with promoted():
            with self.assertRaises(ezsdr.TransmitWarning):
                sdr.wait_for(["radio.TIME_ERROR"], 0.01)
            self.assertEqual(sdr.wait_for(["radio.TIME_ERROR"], 0.01)["kind"], "radio.TIME_ERROR")
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual(len(caught), 1, "the returned event may be told again")
        self.assertIn("was not sent as asked", str(caught[0].message))

    def test_ea_16c_the_callers_filter_wins_and_the_default_shows_every_time(self) -> None:
        sdr, connection = scripted()
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("ignore", ezsdr.EzsdrWarning)
            connection.events.append(underflow(1, 2))
            sdr.sleep(0.001)
        self.assertEqual(caught, [])
        # A filter set before the import wins too, and with none every occurrence shows.
        program = "import warnings\n{}import ezsdr\nfor _ in range(2): warnings.warn(ezsdr.EzsdrWarning('told'))"
        for filtering, shown in (("warnings.filterwarnings('ignore', category=UserWarning)\n", 0), ("", 2)):
            done = subprocess.run([sys.executable, "-c", program.format(filtering)], capture_output=True, text=True, cwd=Path(__file__).resolve().parents[1])
            self.assertEqual((done.returncode, done.stderr.count("EzsdrWarning: told")), (0, shown), done.stderr)

    def test_ea_16c_close_tells_the_rest_and_nothing_while_an_exception_is_in_flight(self) -> None:
        omitted = event("ezsdr.EVENTS_OMITTED", source={"kind": "kernel"}, kind="x.Y")  # the totals tell it
        fatal = event("radio.CLOCK_LOST", severity="fatal")  # told as the Run's end
        manifest = {
            "run": {"transitions": []}, "events": {"delivered": [underflow(1, 2), underflow(3), omitted, fatal], "counters": []},
            "termination": {"reason": {"kind": "stopped", "cause": {"kind": "abort", "message": "lost"}},
                            "cleanup_failures": [{"step": "stop", "fragment": "radio", "reason": "timeout", "timed_out": True}]},
        }
        sdr, connection = scripted()
        connection.manifest = manifest
        with recorded() as caught:
            with self.assertRaises(KeyError):
                with sdr:
                    raise KeyError("mine")
        self.assertEqual(caught, [])
        with recorded() as caught:
            sdr.close()
            sdr.close()
        self.assertEqual(
            [str(w.message).split(":")[0] for w in caught],
            ["radio/tx/s0 ran out of samples at 0.001000 s and resumes at 0.002000 s", "transmission on radio/tx/s0 ended at 0.003000 s (starved)",
             "the Session had ended before close()", "cleanup failed at stop of radio"],
        )

    def test_ea_16c_what_was_told_is_not_told_again_by_close(self) -> None:
        sdr, connection = scripted()
        connection.events.append(underflow(1, 2))
        connection.manifest = {"run": {"transitions": []}, "events": {"delivered": [underflow(1, 2), underflow(3)]}, "termination": {"reason": {"kind": "stopped", "cause": {"kind": "client"}}}}
        with recorded() as caught:
            sdr.sleep(0.001)
            connection.events.append(underflow(3))
            sdr.close()
        self.assertEqual(len(caught), 2)


def ran_manifest(delivered: list, timed: list, reason: dict = None, policies: dict = None, **extra: object) -> dict:
    return {
        "run": {"transitions": [{"state": {"kind": "running"}, "at": point(0)}]},
        "spec": {"body": {"schedule": timed, "policies": policies or {}}},
        "events": {"delivered": delivered, "counters": []},
        "artifacts": {},
        "termination": {"reason": reason or {"kind": "stopped", "cause": {"kind": "client"}}},
        **extra,
    }


def refused(action: int, reason: str) -> dict:
    return event("radio.COMMAND_REJECTED", severity="error", action=action, kind="tx_burst", reason=reason)


def answer(of: str, at: float = None, action: int = 7) -> dict:
    return event("radio.START_RESULT", severity="info", action=action, outcome=of, **({} if at is None else {"at": point(at)}))


def refusal(action: int = 7) -> dict:
    return event("radio.COMMAND_REJECTED", severity="error", action=action, kind="tx_burst", reason="RM-0: the radio's reason")


class Answering(Scripted):
    """A radio that answers a start (RM-44): ``reply`` is delivered by the submit, ``later`` by the next wait. A start is Action 7. Simulated time stands
    where ``advance`` left it."""

    def __init__(self, reply: list = (), later: list = (), *, admitted: bool = True, coerced: bool = False, ended: bool = False, per_ms: float = 1e6) -> None:
        super().__init__()
        self.reply, self.later, self.admitted, self.coerced, self.ended = list(reply), list(later), admitted, coerced, ended
        self.now, self.values, self.advanced, self.actions, self.per_ms = 0.0, [], [], [], per_ms
        self.ids: list = []  # the ids of the starts, each 7 when this runs out
        self.ends_after = 0  # the waits served before the Run ends
        self.effective = {"radio": {"radio.tx.c0.stream": 0, "radio.tx.c0.gain_db": 0.0, "radio.tx.s0.sample_rate_hz": 1e6, "radio.rx.c0.stream": 0, "radio.rx.s0.sample_rate_hz": 1e6}}

    def call(self, request: dict, body: bytes = b"", into: object = None) -> tuple:
        op = request["op"]
        if op == "status":
            return {"now": point(self.now), "events": len(self.events), "sample_clocks": [], "effective": self.effective}, b""
        if op == "advance":
            self.sent.append(op)
            self.events += self.later
            self.later = []
            self.now = request["to"]["ticks"] / self.per_ms if "to" in request else self.now + request["by"]["ticks"] / self.per_ms
            self.advanced.append(self.now)
            return {"now": point(self.now), "events": len(self.events)}, b""
        if op == "wait_for":
            if self.ended and self.sent.count("wait_for") >= self.ends_after:
                raise ezsdr.RunEnded("ended", "the Run ended", {})
            self.events += self.later
            self.later = []
        if op != "submit":
            result, data = super().call(request, body, into)
            return {**result, "now": point(self.now)}, data
        self.sent.append(op)
        action = request["action"]
        self.actions.append(action)
        if action["kind"] == "set_parameter":
            self.values.append(action["value"])
            coercions = [{"key": action["key"], "requested": action["value"], "applied": 1.0}] if self.coerced else []
            return {"entry": {"outcome": {"kind": "admitted", "dispatched": [100], "coercions": coercions}, "action": action}, "refused": [], "now": point(self.now), "events": len(self.events)}, b""
        refused: list = []
        if action["kind"] != "stop":
            self.events += self.reply
            refused, self.reply = [e for e in self.reply if e["kind"] == "radio.COMMAND_REJECTED" and e["payload"]["action"] == 7], []
        outcome = {"kind": "admitted", "dispatched": [self.ids.pop(0) if self.ids else 7], "at": point(self.now)} if self.admitted else {"kind": "rejected", "violations": []}
        return {"entry": {"outcome": outcome, "action": action}, "refused": refused, "now": point(self.now), "events": len(self.events)}, b""


def answering(*args: object, **kw: object) -> tuple:
    connection = Answering(*args, **kw)
    connected = {
        "run": "r", "dir": "/nowhere", "profile": {}, "start_instant": point(0), "now": point(0), "root_rate": {"num": int(connection.per_ms * 1000), "den": 1},
        "effective": connection.effective, "capture_memory_bytes": 1 << 20, "event_kinds": [],
        "envelopes": {"radio": {"timing": {"min_timed_command_lead_ns": 5_000_000, "tx_in_flight_ns": 10_000_000}}},
    }
    return S.Session(connection, connected), connection


class Answers(unittest.TestCase):
    """EA-16i over a scripted connection: the orders of reply and events that MockRadio does not make."""

    x = np.full(100, 0.5 + 0j)

    def repeat(self, sdr: ezsdr.Session, **kw: object) -> dict:
        return S.Tx(sdr, "radio", 0).repeat(self.x, gain={0: 3.0}, **kw)

    def test_ea_16i_the_answer_decides(self) -> None:
        rows = [
            # name, the connection, the text of what a waiting call raises, whether it was booked and failed (a booked call then warns), whether the values went back
            ("a Kernel refusal", dict(admitted=False), "rejected", "rejected", True),
            ("refused, in the reply", dict(reply=[refusal(), answer("refused")]), "RM-0", "RM-0", True),
            ("refused, its answer later", dict(reply=[refusal()], later=[answer("refused")]), "RM-0", "RM-0", True),
            ("refused, both later", dict(later=[refusal(), answer("refused")]), "RM-0", None, True),
            ("not started", dict(reply=[refusal()], later=[answer("not_started")]), "^radio.COMMAND_REJECTED: RM-0: the radio's reason$", None, False),
            ("uncertain", dict(reply=[refusal()], later=[answer("uncertain")]), "^it is not known whether any of this call went out: sdr.tx.stop\\(\\) before the next .*RM-0", None, False),
            ("an unknown outcome", dict(reply=[refusal()], later=[answer("half")]), "^it is not known whether any of this call went out", None, False),
            ("uncertain, no refusal", dict(later=[answer("uncertain")]), "^it is not known whether any of this call went out: sdr.tx.stop\\(\\) before the next$", None, False),
            ("a stop", dict(later=[answer("not_started")]), "^a stop reached sdr.tx before its first sample: this call started nothing$", None, False),
            ("a stranger's refusal", dict(later=[refusal(99), answer("refused", action=99), answer("started", 100)]), None, None, False),
        ]
        for name, script, waiting, booked, back in rows:
            for mode in ("waits", "booked", "block"):
                with self.subTest(name, mode=mode), recorded() as caught:
                    sdr, connection = answering(**copy.deepcopy(script))
                    wait = mode != "booked"
                    text = waiting if wait else booked

                    def call() -> None:
                        if mode != "block":
                            self.repeat(sdr, wait=wait)
                        else:
                            with sdr.aligned(point(50)):
                                self.repeat(sdr)

                    if text is None:
                        call()
                    else:
                        with self.assertRaisesRegex(ezsdr.Rejected, text):
                            call()
                    self.assertEqual(connection.values, [3.0, 0.0] if back and (wait or booked) else [3.0])
                    sdr.sleep(0.001)
                    sdr.sleep(0.001)
                    # What was raised is not warned of; what a booked call did not raise is, once. A stranger's refusal is told too.
                    later = waiting is not None and text is None and name != "a stop" and "no refusal" not in name
                    doubt = not wait and name in ("uncertain", "an unknown outcome", "uncertain, no refusal")
                    self.assertEqual(len(caught), (1 if later or name == "a stranger's refusal" else 0) + doubt, [str(w.message) for w in caught])

    def test_ea_16c_a_refused_start_claims_no_more_than_its_answer(self) -> None:
        # A refusal may follow samples that went out: it says why, and an answer in doubt that nobody waited for says so.
        reason = " was refused after its call returned: RM-0: the radio's reason"
        kinds = {
            "tx": (lambda sdr, **kw: S.Tx(sdr, "radio", 0).repeat(self.x, **kw), "tx_burst", ezsdr.TransmitWarning,
                   "after the call returned, it is not known whether any of this call went out: sdr.tx.stop() before the next"),
            "rx": (lambda sdr, **kw: S.Rx(sdr, "radio", 0).start(**kw), "command", ezsdr.EzsdrWarning,
                   "after the call returned, it is not known whether this start took effect: sdr.rx.stop() before the next sdr.rx.start()"),
        }
        for direction, (call, kind, category, doubt) in kinds.items():
            refused = {**refusal(), "payload": {**refusal()["payload"], "kind": kind}}
            for order in ((refused, answer("uncertain")), (answer("uncertain"), refused)):
                for replies, mode in ((1, "booked"), (2, "booked"), (1, "left"), (2, "left"), (1, "waits"), (2, "waits")):
                    with self.subTest(direction, first=order[0]["kind"], replies=replies, mode=mode), recorded() as caught:
                        sdr, connection = answering(reply=list(order[: 3 - replies]), later=list(order[3 - replies :]))
                        if mode == "booked":
                            call(sdr, wait=False)
                        elif mode == "left":
                            with self.assertRaises(KeyError), sdr.aligned(point(50)):
                                call(sdr)
                                raise KeyError
                        else:
                            with self.assertRaises(ezsdr.Rejected):
                                call(sdr)
                        sdr.sleep(0.001)
                        sdr.sleep(0.001)
                        want = [] if mode == "waits" else [(ezsdr.EzsdrWarning, f"{kind} on radio/tx/s0{reason}"), (category, doubt)]
                        self.assertEqual(sorted(((w.category, str(w.message)) for w in caught), key=str), sorted(want, key=str))
        for outcome in ("started", "planned", "not_started", "refused"):
            with self.subTest(outcome), recorded() as caught:
                sdr, _ = answering(later=[answer(outcome, 1)])
                self.repeat(sdr, wait=False)
                sdr.sleep(0.001)
                self.assertEqual(caught, [])
        moved = event("radio.TIME_ERROR", outcome="send_asap", target=point(1), starts_at=point(3), late_by_ns=2_000_000, cause="late")
        for later in (answer("uncertain"), {**refusal(), "payload": {**refusal()["payload"], "kind": "command"}}):
            with self.subTest("after a late start in the same reply", kind=later["kind"]), recorded() as caught:
                sdr, _ = answering(later=[moved, later])
                self.repeat(sdr, wait=False)
                sdr.sleep(0.001)
                self.assertEqual(len(caught), 2)
        with recorded() as caught:  # told by close() too
            sdr, connection = answering()
            self.repeat(sdr, wait=False)
            connection.manifest = ran_manifest([answer("uncertain")], [])
            sdr.close()
        self.assertEqual([w.category for w in caught], [ezsdr.TransmitWarning])

    def test_ea_16i_a_warning_made_an_error_leaves_no_half_state(self) -> None:
        for wait in (True, False):
            sdr, connection = answering(coerced=True)
            with promoted(), self.assertRaises(ezsdr.CoercionWarning):
                self.repeat(sdr, wait=wait)
            self.assertEqual((connection.values, [a["kind"] for a in connection.actions]), ([3.0, 0.0], ["set_parameter", "set_parameter"]))
        sdr, connection = answering(later=[answer("started", 1)])
        connection.events.append(underflow(1, 2))
        with promoted(), self.assertRaises(ezsdr.TransmitWarning):
            self.repeat(sdr)
        self.assertEqual(connection.values, [3.0], "it plays: the values stay")

    def test_ea_16i_a_start_answered_planned_and_then_refused_warns_once(self) -> None:
        for wait, when in ((True, "reply"), (False, "reply"), (True, "later")):
            with self.subTest(wait=wait, when=when), recorded() as caught:
                script = dict(reply=[answer("planned", 100), refusal()]) if when == "reply" else dict(reply=[answer("planned", 100)], later=[refusal()])
                sdr, connection = answering(**script)
                S.Rx(sdr, "radio", 0).start(samples=10, wait=wait)
                connection.events += connection.later
                sdr.sleep(0.001)
                sdr.sleep(0.001)
                self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning])

    def test_ea_16i_a_receive_start_refused_after_its_booking_says_to_stop(self) -> None:
        sdr, _ = answering(later=[refusal(), answer("not_started")])
        with self.assertRaisesRegex(ezsdr.Rejected, "RM-0: the radio's reason; call sdr.rx.stop\\(\\) before the next sdr.rx.start\\(\\)"):
            S.Rx(sdr, "radio", 0).start()

    def test_ea_16i_the_run_s_end_keeps_the_values(self) -> None:
        sdr, connection = answering(ended=True)
        with self.assertRaises(ezsdr.RunEnded):
            self.repeat(sdr)
        self.assertEqual(connection.values, [3.0])

    def test_ea_16i_a_call_waits_from_the_answer_and_a_stop_from_the_reply(self) -> None:
        # The reply stands at 7 ms and the first sample at 100: a repeat returns at 101, a send of 100 samples 104 us later.
        for call, until in (
            (lambda sdr: self.repeat(sdr), 101.0),
            (lambda sdr: S.Tx(sdr, "radio", 0).switch(self.x), 101.0),
            (lambda sdr: S.Tx(sdr, "radio", 0).send(self.x), 101.104),
            (lambda sdr: S.Rx(sdr, "radio", 0).start(), 101.0),
            (lambda sdr: S.Rx(sdr, "radio", 0).start(samples=10), 95.0),  # one command lead before the first sample, and no millisecond
            (lambda sdr: S.Tx(sdr, "radio", 0).stop(), 18.047),
            (lambda sdr: sdr.stop("radio"), 18.047),
        ):
            sdr, connection = answering(later=[answer("planned" if until == 95.0 else "started", 100)])
            connection.now = 7.0
            call(sdr)
            self.assertEqual(connection.advanced, [until])
        for call in (lambda sdr: S.Rx(sdr, "radio", 0).stop(), lambda sdr: sdr.stop(ezsdr.Target.output("rec")), lambda sdr: sdr.stop(ezsdr.Target.component("c")), lambda sdr: sdr.stop()):
            sdr, connection = answering()
            call(sdr)
            self.assertEqual(connection.advanced, [])

    def test_ea_16i_an_exception_in_a_block_leaves_a_failed_start_to_be_told_once(self) -> None:
        sdr, connection = answering(reply=[refusal(), answer("not_started")])
        with recorded() as caught:
            with self.assertRaisesRegex(KeyError, "mine"):
                with sdr.aligned(point(50)):
                    self.repeat(sdr)
                    raise KeyError("mine")
            self.assertEqual(connection.advanced, [])
            sdr.sleep(0.001)
            sdr.sleep(0.001)
        self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning])

    def test_ea_16i_the_run_s_end_at_a_block_s_end_keeps_the_reason(self) -> None:
        sdr, connection = answering(later=[refusal()], ended=True)
        connection.ends_after, ran = 1, []
        with self.assertRaisesRegex(ezsdr.RunEnded, "RM-0: the radio's reason"):
            with sdr.aligned(point(50)):
                self.repeat(sdr)
                ran.append(True)
        self.assertEqual(ran, [True], "raised by the block's end")
        # Start 7 was answered before the Run ended on start 8: its refusal is not the end's reason, and is told by a warning.
        sdr, connection = answering(reply=[answer("planned", 50), refusal()], ended=True)
        connection.ends_after, connection.ids = 1, [7, 8]
        with self.assertRaisesRegex(ezsdr.RunEnded, "the Run ended$"):
            with sdr.aligned(point(50)):
                S.Rx(sdr, "radio", 0).start(samples=10)
                self.repeat(sdr)
        connection.ended = False
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning])

    def test_ea_16i_a_refusal_that_ends_the_run_stands_on_run_ended(self) -> None:
        # A policy ends the Run for the refusal: the wait reads the refusal, then nothing more.
        sdr, connection = answering(later=[refusal()], ended=True)
        connection.ends_after = 1
        with self.assertRaisesRegex(ezsdr.RunEnded, "the Run ended\nradio.COMMAND_REJECTED: RM-0: the radio's reason$"):
            self.repeat(sdr)
        connection.ended = False
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual(caught, [], "told on the exception")
        # The end read before the refusal: what refused it is told later.
        sdr, connection = answering(ended=True)
        with self.assertRaises(ezsdr.RunEnded):
            self.repeat(sdr)
        connection.ended = False
        connection.events.append(refusal())
        with recorded() as caught:
            sdr.sleep(0.001)
        self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning])

    def test_ea_16i_a_receive_start_in_doubt_says_what_it_does_not_know(self) -> None:
        sdr, _ = answering(later=[answer("uncertain")])
        with self.assertRaisesRegex(ezsdr.Rejected, "^it is not known whether this start took effect: sdr.rx.stop\\(\\) before the next sdr.rx.start\\(\\)$"):
            S.Rx(sdr, "radio", 0).start()

    def test_ea_16i_a_stop_waits_for_the_stream_that_takes_longest(self) -> None:
        # At 200 001 S/s the gap is 4 samples, at 199 999 S/s 3: the faster stream ends later, 180 us against 175 us.
        sdr, connection = answering()
        connection.effective["radio"].update({"radio.tx.c1.stream": 1, "radio.tx.s0.sample_rate_hz": 199999.0, "radio.tx.s1.sample_rate_hz": 200001.0})
        sdr.stop("radio")
        self.assertEqual(connection.advanced, [11.18])

    def test_ea_16c_a_refused_stop_is_told_in_the_radio_s_words(self) -> None:
        # UR-28b: the port may still be transmitting, so "did not take effect; ask again" would be false.
        said = "UR-28b: transmit port 0 did not confirm your Stop and may still be transmitting."
        sdr, connection = answering()
        connection.later = [event("radio.COMMAND_REJECTED", severity="error", kind="stop", reason=said)]
        with recorded() as caught:
            S.Tx(sdr, "radio", 0).stop()
        self.assertEqual([str(w.message) for w in caught], [f"stop on radio/tx/s0: {said}"])

    def test_ea_16i_the_waits_count_the_root_s_ticks(self) -> None:
        # A root of 200 MHz, a USRP's: 200 000 ticks a millisecond.
        for call, outcome, until in (
            (lambda sdr: self.repeat(sdr), "started", 101.0),
            (lambda sdr: S.Rx(sdr, "radio", 0).start(samples=10), "planned", 95.0),
            (lambda sdr: sdr.stop("radio"), None, 11.047),
        ):
            sdr, connection = answering(later=[] if outcome is None else [event("radio.START_RESULT", severity="info", action=7, outcome=outcome, at={"domain": ROOT, "ticks": 20_000_000})], per_ms=2e5)
            call(sdr)
            self.assertEqual(connection.advanced, [until])

    def test_ea_16d_waiting_calls_tell(self) -> None:
        tx, rx = lambda sdr: S.Tx(sdr, "radio", 0), lambda sdr: S.Rx(sdr, "radio", 0)
        calls = {
            "repeat": (lambda sdr, **kw: tx(sdr).repeat(self.x, **kw), "started"),
            "switch": (lambda sdr, **kw: tx(sdr).switch(self.x, **kw), "started"),
            "send": (lambda sdr, **kw: tx(sdr).send(self.x, **kw), "started"),
            "start": (lambda sdr, **kw: rx(sdr).start(**kw), "started"),
            "start with samples": (lambda sdr, **kw: rx(sdr).start(samples=10, **kw), "planned"),
            "tx.stop": (lambda sdr, **kw: tx(sdr).stop(**kw), None),
            "sdr.stop": (lambda sdr, **kw: sdr.stop("radio", **kw), None),
        }
        for name, (call, outcome) in calls.items():
            for wait in (True, False):
                with self.subTest(name, wait=wait), recorded() as caught:
                    sdr, connection = answering(later=[] if outcome is None else [answer(outcome, 1)])
                    connection.events.append(underflow(1, 2))
                    call(sdr, wait=wait)
                    self.assertEqual(len(caught), 1 if wait else 0)
        for wait in (True, False):  # a block that starts something tells at its end
            with self.subTest("aligned", wait=wait), recorded() as caught:
                sdr, connection = answering(later=[answer("started", 1)])
                connection.events.append(underflow(1, 2))
                with sdr.aligned(point(1), wait=wait):
                    tx(sdr).repeat(self.x)
                    self.assertEqual(caught, [], "nothing is told inside")
                self.assertEqual(len(caught), 1 if wait else 0)
        with warnings.catch_warnings(), self.assertRaises(ezsdr.TransmitWarning):  # made an error: the block is left, its start stays
            warnings.simplefilter("error")
            sdr, connection = answering(later=[answer("started", 1)])
            connection.events.append(underflow(1, 2))
            with sdr.aligned(point(1)):
                tx(sdr).repeat(self.x)
        self.assertEqual((sdr._aligned, sdr._block), (None, None))
        with recorded() as caught:
            sdr, connection = answering()
            connection.events.append(underflow(1, 2))
            with sdr.aligned(point(1)):
                pass  # a block without a start waits for nothing
            self.assertEqual(caught, [], "nothing was waited for")
            rx(sdr).stop()
            sdr.stop("radio/rx/s0")
            self.assertEqual(caught, [], "nothing was waited for")

    def test_ea_16i_a_healthy_start_asks_only_for_its_answer(self) -> None:
        sdr, connection = answering(later=[answer("started", 100)])
        S.Tx(sdr, "radio", 0).repeat(self.x)
        self.assertEqual(connection.sent, ["submit", "wait_for", "advance"])


class Runs(unittest.TestCase):
    SCHEDULE = [{"action": {"kind": "stop"}}, {"action": {"kind": "tx_burst"}}, {"action": {"kind": "tx_burst", "target": {"resource": "radio"}}}]

    def tell(self, manifest: dict):
        result = ezsdr.RunResult(None, None, manifest, None)
        S._tell_run(result)
        return result

    def test_ea_16c_run_raises_for_refused_scheduled_work_only(self) -> None:
        manifest = ran_manifest([refused(2, "RM-16: two"), refused(3, "RM-16: three")], self.SCHEDULE)
        with recorded() as caught:
            with self.assertRaises(ezsdr.Rejected) as raised:
                self.tell(manifest)
        self.assertEqual(str(raised.exception), "1 scheduled operation(s) were refused: RM-16: two", "action 3 is not the schedule's: two entries are timed")
        self.assertIs(raised.exception.result.manifest, manifest)
        self.assertEqual([str(w.message).split(": ")[1] for w in caught], ["RM-16"], "the component's refusal is warned about, the schedule's is not")
        self.assertIs(caught[0].message.result, raised.exception.result)

    def test_ea_16c_run_raises_for_a_failed_run_unless_its_stop_was_asked(self) -> None:
        policy = {"kind": "stopped", "cause": {"kind": "policy", "event": "radio.RX_OVERFLOW"}}
        for reason, policies, text in (
            ({"kind": "failed", "stage": "run", "reason": "HD-10: x"}, {}, "EA-16: the Run failed: HD-10: x"),
            ({"kind": "stopped", "cause": {"kind": "abort", "message": "boom"}}, {}, "EA-16: the Run was aborted: boom"),
            (policy, {}, "EA-16: the Run was stopped by the policy on radio.RX_OVERFLOW"),
            (policy, {"failure": {"radio.RX_OVERFLOW": "abort"}}, "EA-16: the Run was stopped by the policy on radio.RX_OVERFLOW"),
            (policy, {"failure": {"radio.RX_OVERFLOW": "stop"}}, None),
            ({"kind": "completed"}, {}, None),
        ):
            with self.subTest(reason=reason, policies=policies):
                manifest = ran_manifest([], [], reason, policies)
                if text is None:
                    self.tell(manifest)
                    continue
                with self.assertRaises(ezsdr.RunEnded) as ended:
                    self.tell(manifest)
                self.assertEqual(ended.exception.message, text)
                self.assertEqual(ended.exception.termination, reason)
                self.assertIs(ended.exception.result.manifest, manifest)

    def test_ea_16c_a_failure_wins_over_a_promoted_warning_and_coercions_are_warned(self) -> None:
        coercion = {"key": "radio.rx.c0.gain_db", "requested": 7.77, "applied": 8.0, "reason": "RM-8: nearest grid value"}
        extra = {"prepare": {"reports": {"radio": {"coercions": [coercion]}}}, "schedule": [{"entry": 1, "coercions": [dict(coercion, key="radio.tx.c0.gain_db")]}]}
        with recorded() as caught:
            self.tell(ran_manifest([], self.SCHEDULE, **extra))
        self.assertEqual(
            [str(w.message) for w in caught],
            ["gain of rx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)", "gain of tx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)"],
        )
        accepting = {"coercion": {"radio.rx.c0.gain_db": "accept", "radio.tx.c0.gain_db": "accept"}}
        with recorded() as caught:
            self.tell(ran_manifest([], self.SCHEDULE, policies=accepting, **extra))
        self.assertEqual(caught, [])
        with promoted():
            with self.assertRaises(ezsdr.CoercionWarning) as first:
                self.tell(ran_manifest([], self.SCHEDULE, **extra))
            self.assertIsNotNone(first.exception.result)
            with self.assertRaises(ezsdr.RunEnded):
                self.tell(ran_manifest([], self.SCHEDULE, {"kind": "failed", "stage": "run", "reason": "x"}, **extra))


class Mock(unittest.TestCase):
    def setUp(self) -> None:
        ezsdr._client.find_server()
        self.runs = tempfile.mkdtemp(prefix="ezsdr-telling-")

    def tearDown(self) -> None:
        shutil.rmtree(self.runs, ignore_errors=True)

    def connect(self, profile: dict = None, **kw: object) -> ezsdr.Session:
        kw.setdefault("rx", {0: 0})
        return ezsdr.connect(profile, runs_dir=self.runs, **kw)

    def counted(self, sdr: ezsdr.Session) -> list:
        sent: list = []
        call = sdr._connection.call
        sdr._connection.call = lambda request, *args, **kw: (sent.append(request["op"]), call(request, *args, **kw))[1]
        return sent

    x = np.full(1000, 0.3 + 0j)

    def test_ea_16c_a_healthy_session_warns_nothing_and_asks_nothing_more(self) -> None:
        with promoted():
            with self.connect(tx={0: 0}) as sdr:
                tx, rx = sdr.tx, sdr.rx  # `sdr.tx` itself asks `status`, as before
                sent = self.counted(sdr)
                tx.repeat(self.x)
                self.assertEqual([op for op in sent if op != "status"], ["submit", "wait_for", "advance"])
                for _ in range(2):
                    del sent[:]
                    rx.capture(1000)
                    self.assertEqual([op for op in sent if op != "status"], ["submit", "wait_for", "read"])
                del sent[:]
                sdr.sleep(0.001)
                self.assertEqual(sent, ["advance"])
                sdr.stop("radio/rx/s0")
                del sent[:]
                sdr.set("radio", "radio.rx.c0.gain_db", 1.0)
                sdr.close()
                self.assertEqual(sent, ["submit", "finish"])

    def test_ea_16c_a_coercion_is_warned_by_set_start_repeat_and_connect(self) -> None:
        closed = unittest.mock.patch.object(ezsdr._client.Connection, "close", autospec=True, side_effect=ezsdr._client.Connection.close)
        with promoted(), closed as close:
            try:
                self.connect(rx={0: ezsdr.Stream(0, gain={0: 7.77})})
                self.fail("no warning")
            except ezsdr.CoercionWarning as warning:  # held with its traceback, as a notebook holds it: the frame keeps the Session, so no finalizer has ended the server
                at_connect = str(warning)
                self.assertEqual(close.call_count, 1, "its server has ended")
        self.assertEqual(at_connect, "gain of rx channel 0: asked 7.77, got 8.0")
        with self.connect(tx={0: 0}) as sdr:
            with recorded() as caught:
                sdr.tx_channels[0].gain = 7.77
            self.assertEqual([str(w.message) for w in caught], ["gain of tx channel 0: asked 7.77, got 8.0 (RM-8: nearest grid value)"])
            self.assertEqual(sdr.tx_channels[0].gain, 8.0)
            with promoted():
                with self.assertRaises(ezsdr.CoercionWarning):
                    sdr.tx_channels[0].gain = 3.33
                self.assertEqual(sdr.tx_channels[0].gain, 3.5, "a set's value stands")
                for call in (lambda: sdr.tx.repeat(self.x, gain={0: 7.77}), lambda: sdr.rx.start(gain={0: 7.77})):
                    sdr.rx.stop()
                    before = (sdr.tx_channels[0].gain, sdr.rx_channels[0].gain)
                    sent = len([e for e in sdr._call({"op": "events", "from": 0})[0]["events"]])
                    with self.assertRaises(ezsdr.CoercionWarning):
                        call()
                    self.assertEqual((sdr.tx_channels[0].gain, sdr.rx_channels[0].gain), before, "set back")
                    self.assertEqual(len(sdr.events()), sent)
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                sdr.close()
        self.assertEqual([e["action"]["kind"] for e in sdr.manifest["action_log"] if e["action"].get("verb") in ("start_repeat", "start_rx")], [], "nothing started")

    def test_ea_16c_clipping_is_warned_before_anything_is_sent(self) -> None:
        loud = self.x.copy()
        loud[:2] = [1.5 + 0j, -2j]
        text = "2 of 1000 samples are beyond full scale 1 (largest 2) and will be clipped: scale x"
        with self.connect(tx={0: 0}) as sdr:
            tx = sdr.tx
            sent = self.counted(sdr)
            with promoted():
                for call in (lambda: tx.repeat(loud), lambda: tx.switch(loud), lambda: ezsdr.waveform(loud)):
                    with self.assertRaises(ezsdr.TransmitWarning) as raised:
                        call()
                    self.assertEqual(str(raised.exception), text)
                self.assertEqual([op for op in sent if op != "status"], [])
                tx.repeat(self.x / 0.3)  # |x| = 1 is full scale, not beyond it
            sdr.sleep(0.01)
            with recorded() as caught:
                tx.switch(loud)
            self.assertEqual([str(w.message) for w in caught], [text])

    def refused_capture(self, sdr: ezsdr.Session) -> None:
        sdr.submit({"kind": "vocabulary", "ns": "sink", "verb": "capture", "target": ezsdr.Target.output("rec"), "at": None, "params": {}})

    def test_ea_16c_a_capture_tells_before_it_reads_and_a_promoted_warning_keeps_its_samples(self) -> None:
        with self.connect() as sdr:
            self.refused_capture(sdr)
            with promoted():
                with self.assertRaises(ezsdr.EzsdrWarning) as raised:
                    sdr.rx.capture(1000)
            self.assertIn("HD-14: a capture takes 1 sample or more", str(raised.exception))
            self.assertIn("; this capture is 0.0", str(raised.exception))
            (piece,) = sdr.pieces(raised.exception.artifact)
            self.assertEqual(piece.samples.shape, (1000,))
            handle = sdr.rx.request(1000)
            self.refused_capture(sdr)
            with promoted():
                with self.assertRaises(ezsdr.EzsdrWarning) as raised:
                    sdr.rx.pieces(handle)
            (piece,) = sdr.pieces(raised.exception.artifact)
            self.assertEqual(piece.samples.shape, (1000,), "a promoted warning left it in memory")

    def test_ea_16c_a_pending_event_survives_a_capture_timeout_and_the_own_cancel_is_not_told(self) -> None:
        with self.connect() as sdr:
            with promoted():
                with self.assertRaises(ezsdr.CaptureTimeout):
                    sdr.rx.capture(100_000, timeout=0.001)
                first = sdr.rx.request(100_000)
                second = sdr.rx.request(100)
                with self.assertRaises(ezsdr.CaptureTimeout):
                    sdr.rx.result(second, 0.001)  # not started: the recorder answers the request itself
                sdr.rx.result(first, 1.0)
                sdr.sleep(0.001)
            self.refused_capture(sdr)
            with promoted():
                with self.assertRaises(ezsdr.CaptureTimeout):
                    sdr.rx.capture(100_000, timeout=0.001)
                with self.assertRaises(ezsdr.EzsdrWarning):
                    sdr.sleep(0.001)
                with self.assertRaises(ezsdr.Rejected):
                    sdr.rx.capture(0)
                sdr.sleep(0.001)
                with self.assertRaises(ezsdr.Rejected):
                    sdr.rx_channels[0].gain = 1.0  # the stream is streaming: refused by the radio, and raised
                sdr.sleep(0.001)

    def test_ea_16c_a_late_capture_keeps_the_pending_event_and_its_pieces_warn(self) -> None:
        with self.connect() as sdr:
            first = sdr.rx.request(2000)
            late = sdr.rx.request(1000, at=sdr.after(0.0005))
            self.refused_capture(sdr)
            with promoted():
                with self.assertRaises(ezsdr.CaptureGap):
                    sdr.rx.result(late)
            with recorded() as caught:
                sdr.rx.request(2000)
                again = sdr.rx.request(100, at=sdr.after(0.0005))
                sdr.rx.pieces(again)
            self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning, ezsdr.EzsdrWarning])
            self.assertIn("ms after the asked instant: ask further ahead", str(caught[0].message))

    def test_ea_16c_a_late_timed_start_is_warned_of(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            sdr.sleep(0.01)
            with recorded() as caught:
                at = sdr.after(0.001)  # nearer than the start lead after a Stop
                sdr.rx.start(at=at)
                sdr.sleep(0.05)
            self.assertEqual([w.category for w in caught], [ezsdr.EzsdrWarning])
            self.assertRegex(str(caught[0].message), r"^rx stream 0 of radio was asked to start at [\d.]+ s and was moved to [\d.]+ s: ask further ahead$")
            with self.assertRaisesRegex(ezsdr.Error, "passed"):
                sdr.rx.capture(1000, at=at)

    def test_ea_16c_a_healthy_start_is_not_warned_of(self) -> None:
        with self.connect() as sdr:
            with recorded() as caught:
                sdr.rx.stop()
                sdr.rx.start(at=sdr.after(0.001), wait=False)  # nearer than the lead, and stopped before its origin: it never begins
                sdr.sleep(0.003)
                sdr.rx.stop()
                sdr.rx.start(at=sdr.after(0.05))
                sdr.rx.capture(1000)
                sdr.rx.stop()
                before = len(sdr.events())
                sdr.rx.start()
                sdr.sleep(0.05)
                self.assertEqual([event["kind"] for event in sdr.events()[before:] if event["kind"] != "radio.START_RESULT"], [], "nobody asked for an instant")
            self.assertEqual(caught, [])

    def test_ea_16c_a_request_the_session_ends_before_is_told_at_close(self) -> None:
        with recorded() as caught:
            with self.connect() as sdr:
                sdr.rx.request(1000, at=sdr.after(10.0))
        self.assertEqual(len(caught), 1, [str(w.message) for w in caught])
        self.assertIn("the Run ended before the capture began", str(caught[0].message))

    def test_ea_16_a_bare_start_stopped_at_once_leaves_the_stream_off(self) -> None:
        # RM-25: an untimed start takes effect at its receipt, so the `stop()` after it ends it; on a receive Replay radio with `samples` too.
        with self.connect() as sdr:
            replay = copy.deepcopy(sdr.profile)
        replay["bindings"]["radio"]["selector"].update(rx_replay=True, link_gbps=[10])
        for profile, kw in ((None, {}), (replay, {"samples": 1000})):
            with self.subTest(**kw), promoted(), self.connect(profile) as sdr:
                if not kw:
                    sdr.rx.stop()
                    sdr.sleep(0.02)
                sdr.rx.start(**kw)
                sdr.rx.stop()
                sdr.sleep(0.05)
                if not kw:
                    sdr.rx.start()  # refused while a start is booked or runs
                else:  # a finite segment refuses no start: the stopped one has made no SampleClock
                    self.assertEqual([c for c in sdr._status()["sample_clocks"] if "/rx/" in (c.get("stream") or {}).get("path", "")], [])

    def test_ea_16c_a_late_start_a_spec_scheduled_is_told_by_run(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        feed = profile["bindings"]["rec"].pop("feed")  # a Spec Run declares it in `outputs[]` (SB-22g), and only a linked stream runs
        spec, inputs = self.spec(5000)
        # A receive Replay stream is off until its first `start_rx` (RM-40); the second of two at one instant begins behind the first.
        profile["bindings"]["radio"]["selector"].update(rx_replay=True, link_gbps=[10])
        spec["requirements"]["vocabularies"].append({"id": "sink", "major": 1})
        spec["outputs"] = [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 100}, "feed": feed}]
        spec["resources"]["radio"]["requires"]["radio.rx.c0.stream"] = {"kind": "eq", "value": 0}
        spec["schedule"] += 2 * [{"at": {"clock": "radio", "offset_ticks": 0}, "action": {
            "kind": "command", "ns": "radio", "verb": "start_rx", "target": {"kind": "resource", "resource": "radio", "path": "rx/s0"}, "params": {"radio.rx.samples": 1000}}}]
        with recorded() as caught:
            ezsdr.run(spec, profile, inputs, duration=0.1, runs_dir=self.runs).close()
        self.assertEqual([str(w.message).split(" was asked")[0] for w in caught], ["rx stream 0 of radio"], [str(w.message) for w in caught])

    def test_ea_16c_the_user_s_own_cancel_is_not_told(self) -> None:
        with self.connect() as sdr:
            first = sdr.rx.request(100_000)
            second = sdr.rx.request(100)
            sdr.submit({"kind": "vocabulary", "ns": "sink", "verb": "cancel", "target": ezsdr.Target.output("rec"), "at": None,
                        "params": {"sink.request": second.entry["outcome"]["dispatched"][0]}})
            with promoted():
                sdr.rx.result(first, 1.0)
                sdr.sleep(0.001)

    def test_ea_16c_run_keeps_its_server_for_the_artifacts_it_raises_with(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        spec, inputs = self.spec(5000, 1000)
        feed = profile["bindings"]["rec"].pop("feed")  # a Spec Run declares the feed in `outputs[]` (SB-22g)
        spec["requirements"]["vocabularies"].append({"id": "sink", "major": 1})
        spec["outputs"] = [{"id": "rec", "kind": "sink.capture", "params": {"sink.capture_samples": 100}, "feed": feed}]
        spec["resources"]["radio"]["requires"]["radio.rx.c0.stream"] = {"kind": "eq", "value": 0}
        with self.assertRaises(ezsdr.Rejected) as raised:
            ezsdr.run(spec, profile, inputs, duration=0.05, runs_dir=self.runs)
        result = raised.exception.result
        self.assertEqual(result.capture("rec").shape, (1, 100))
        result.close()

    def test_ea_16c_close_tells_that_the_session_had_ended(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["environment"]["sim.faults"] = [{"at_ns": 10_000_000, "fault": "device_lost", "target": "radio"}]
        sdr = self.connect(profile)  # returns 1 ms in (EA-16i): the fault at 10 ms comes inside the sleeps
        with self.assertRaises(ezsdr.RunEnded):
            sdr.sleep(0.01)
            sdr.sleep(0.01)
        with promoted():
            sdr.close()  # the call that raised RunEnded told it
        sdr = self.connect(profile)
        with recorded() as caught:
            sdr.close()
        self.assertEqual(caught, [], "the fault had not happened yet")

    def test_ea_16c_a_capture_that_raised_run_ended_is_not_told_again_at_close(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["environment"]["sim.faults"] = [{"at_ns": 100_000_000, "fault": "device_lost", "target": "radio"}]
        sdr = self.connect(profile)
        with self.assertRaises(ezsdr.RunEnded):
            sdr.rx.capture(1000, at=sdr.after(10.0))
        with recorded() as caught:
            sdr.close()
        self.assertEqual([str(w.message) for w in caught], [])

    def test_ea_16c_the_record_bound_is_told_once_by_run_and_by_the_events_of_a_session(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["environment"]["ezsdr.events"] = {"delivered_per_source_kind": 1}
        profile["environment"]["sim.faults"] = [{"at_ns": ms * 1_000_000, "fault": "rx_overflow", "target": "radio"} for ms in (1, 300)]
        with self.connect(profile) as sdr:
            with recorded() as caught:
                sdr.sleep(0.5)
            self.assertEqual([w.category for w in caught], [ezsdr.RecordBoundWarning])
            self.assertIn("more than 1 radio.RX_OVERFLOW of radio/rx/s0", str(caught[0].message))
            with recorded() as caught:
                sdr.close()
            self.assertEqual([w.category for w in caught], [ezsdr.RecordBoundWarning], "the totals")

    def spec(self, *bursts: tuple) -> tuple:
        reference, data = ezsdr.waveform(self.x)
        spec = {
            "version": 1,
            "requirements": {"vocabularies": [{"id": "radio", "major": 2}]},
            "resources": {"radio": {"kind": "radio.device", "requires": {"radio.tx.c0.stream": {"kind": "eq", "value": 0}}}},
            "schedule": [
                {"at": {"clock": "radio", "offset_ticks": at}, "action": {
                    "kind": "tx_burst", "target": ezsdr.Target.resource("radio", "tx/s0"), "waveform": reference, "repeat": True,
                    "late_policy": "send_asap_and_flag", "metadata": {}}}
                for at in bursts
            ],
        }
        return spec, [(reference, data)]

    def test_ea_16c_run_and_session_run_raise_with_the_result(self) -> None:
        with self.connect() as sdr:
            profile = copy.deepcopy(sdr.profile)
        profile["bindings"].pop("rec")
        profile["placements"]["links"] = []
        spec, inputs = self.spec(5000, 1000)
        with self.assertRaises(ezsdr.Rejected) as raised:
            ezsdr.run(spec, profile, inputs, duration=0.05, runs_dir=self.runs)
        self.assertRegex(str(raised.exception), r"^1 scheduled operation\(s\) were refused: ")
        self.assertIsNotNone(raised.exception.result.manifest)
        self.assertFalse(raised.exception.result._finalizer.alive, "no artifact: its server has ended")
        with self.connect(rx=None) as sdr:
            with promoted():
                with self.assertRaises(ezsdr.Rejected) as raised:
                    sdr.run(spec, profile, inputs, duration=0.05)
            self.assertIsNotNone(raised.exception.result.entry)
            sdr.sleep(0.001)

    def test_ea_16_a_value_refused_on_a_running_stream_names_the_calls(self) -> None:
        with self.connect(tx={0: 0}) as sdr:
            for name, value in (("gain", 10.0), ("frequency", 2.4e9)):
                with self.assertRaises(ezsdr.Rejected) as caught:
                    setattr(sdr.rx_channels[0], name, value)
                self.assertIn(f"sdr.rx.stop(), then sdr.rx.start({name}={{0: ...}})", str(caught.exception))
                self.assertEqual(caught.exception.event["kind"], "radio.COMMAND_REJECTED")
            sdr.tx.repeat(self.x)
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.tx_channels[0].gain = 10
            self.assertIn("nothing is playing or booked on its stream: sdr.tx.stop() ends a repeat", str(caught.exception))
            sdr.tx.stop()  # the calls the texts name do work
            sdr.sleep(0.1)
            sdr.tx_channels[0].gain = 10
            sdr.rx.stop()
            sdr.rx.start(gain={0: 10})
            # A start that is only booked: a stop() sent now would not cancel it (KL-66), one sent while it runs does.
            sdr.rx.stop()
            sdr.rx.start(at=sdr.after(0.05))
            for use in (lambda: sdr.rx.start(), lambda: setattr(sdr.rx_channels[0], "gain", 5.0)):
                with self.assertRaisesRegex(ezsdr.Rejected, r"or has a start without samples booked.*: once it runs, sdr\.rx\.stop\(\)"):
                    use()
            sdr.sleep(0.1)
            sdr.rx.stop()
            sdr.rx.start(gain={0: 5})

    def test_ea_16_a_refusal_names_the_user_s_stream_and_radio(self) -> None:
        with self.connect(rx={"main": 0}) as sdr:
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.rx_channels[0].gain = 10
            self.assertIn("sdr.rx_streams['main'].stop()", str(caught.exception))
            # Two radios, one of them "radio": `sdr.rx` would be refused, so it is not what a text says.
            sdr._connected_effective["radio2"] = sdr._connected_effective["radio"]
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.radio("radio").rx_channels[0].gain = 10
            self.assertIn("sdr.radio('radio').rx_streams['main'].stop()", str(caught.exception))

    def test_ea_16_a_new_start_on_a_streaming_stream_names_stop(self) -> None:
        with self.connect() as sdr:
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.rx.start()
            self.assertIn("sdr.rx.stop(), then sdr.rx.start(...)", str(caught.exception))
            sdr.rx.stop()
            sdr.rx.start(samples=1000)
            sdr.sleep(0.1)
            sdr.rx.start()  # an ended segment is no streaming stream

    def test_ea_16_a_second_repeat_names_stop_and_switch_where_the_radio_switches(self) -> None:
        with self.connect(tx={0: 0}) as sdr:
            sdr.tx.repeat(self.x)
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.tx.repeat(self.x)
            self.assertIn("sdr.tx.stop() ends a repeat, sdr.tx.switch(x) replaces a playing repeat", str(caught.exception))
            profile = copy.deepcopy(sdr.profile)
        profile["bindings"]["radio"]["selector"].update(tx_replay=True, link_gbps=[10])
        with self.connect(profile, tx={0: 0}) as sdr:
            sdr.tx.repeat(self.x)
            with self.assertRaises(ezsdr.Rejected) as caught:
                sdr.tx.repeat(self.x)
            self.assertIn("sdr.tx.stop() ends a repeat", str(caught.exception))
            self.assertNotIn("switch", str(caught.exception))

    def test_ea_16_each_refusal_a_text_is_chosen_by(self) -> None:
        # Python picks a sentence by a phrase of the radio's reason: each sentence must be true for every refusal the sources write with it.
        crates = Path(__file__).resolve().parents[2] / "crates"
        sources = [path.read_text() for path in crates.glob("*/src/**/*.rs") if "tests" not in path.parts]
        for phrase, refusals in (
            ("is streaming; send Stop", ["RM-21: receive channel {channel}'s stream {stream} is streaming; send Stop first, then the value, then start_rx"]),
            ("the transmit stream is", ["RM-21: the transmit stream is busy until tick {end}; a value is taken once its last booked burst has ended",
                                        "RM-21: the transmit stream is repeating; send Stop, then the value once the in-flight window has passed"]),
            ("has a start without radio.rx.samples", ["RM-21: stream {stream} has a start without radio.rx.samples running or booked; send Stop at or after that start's origin, then start_rx"]),
            ("overlaps an accepted booking", ["MR-16: burst overlaps an accepted booking", "UR-21: the burst overlaps an accepted booking", "UR-21: the moved start overlaps an accepted booking"]),
            ("needs a playing repeat", ["MR-16: a repeat switch needs a playing repeat and no pending switch", "UR-21: a repeat switch needs a playing repeat and no pending switch"]),
        ):
            found = {text for source in sources for text in re.findall(rf'"((?:RM|MR|UR)-\d+: [^"]*{re.escape(phrase)}[^"]*)"', source)}
            self.assertEqual(sorted(found), refusals)

    def test_ea_17f_a_timeout_says_what_to_do_if_the_stream_is_stopped(self) -> None:
        with self.connect() as sdr:
            sdr.rx.stop()
            sent = self.counted(sdr)
            with self.assertRaises(ezsdr.CaptureTimeout) as caught:
                sdr.rx.capture(1000)
            self.assertEqual(sent[-1], "events", "the cancel's answers are read last: the text asks nothing")
        self.assertIn("If the receive stream is stopped", str(caught.exception))
        with self.connect() as sdr:
            recorder = next(name for name, binding in sdr._bindings.items() if (binding or {}).get("feed"))
            self.assertNotEqual(sdr._stopped_advice(recorder), "")
            envelopes = sdr._envelopes
            sdr._envelopes = {**envelopes, "radio": {**envelopes["radio"], "replay": {"rx": {}}}}
            self.assertEqual(sdr._stopped_advice(recorder), ". If a call between start(samples=...) and this one waited, put them into one block and ask with request",
                             "a receive Replay radio records nothing with a plain start(), but the block's advice holds there")
            sdr._envelopes = envelopes
            bindings, sdr._bindings = sdr._bindings, {recorder: {"feed": {"port": {"component": "squelch", "port": "rx0"}}}}
            self.assertEqual(sdr._stopped_advice(recorder), "", "a component's port is no receive stream, whatever its name")
            sdr._bindings = bindings

    def test_ea_16_a_use_after_close_says_the_session_is_closed(self) -> None:
        with self.connect() as sdr:
            handle, rx = sdr.rx.request(10), sdr.rx
        for use in (lambda: sdr.rx.capture(10), lambda: rx.result(handle)):
            with self.assertRaisesRegex(ezsdr.ProtocolError, "the Session is closed"):
                use()

    def test_ea_16_close_after_an_interrupt_keeps_the_interrupt_s_text(self) -> None:
        sdr = self.connect()
        sdr._connection._interrupted = True
        sdr._connection._abandon()
        sdr.close()
        with self.assertRaisesRegex(ezsdr.ProtocolError, "interrupted"):
            sdr.events()

if __name__ == "__main__":
    unittest.main()
