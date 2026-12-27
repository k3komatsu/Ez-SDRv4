"""The warning a Run owes when a radio Provider or the Kernel left rows or event bodies out of the Manifest (RM-42, RS-34a; EA-16, note 55 decision 8).

Over a mocked connection: no server is needed.
"""

from __future__ import annotations

import sys
import unittest
import unittest.mock
import warnings
from pathlib import Path
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import ezsdr  # noqa: E402

AT = {"domain": {"node": 0, "local": 7}, "ticks": 0}


def manifest(sections: list = (), counters: list = ()) -> dict:
    return {"termination": {"reason": {"kind": "completed"}}, "artifacts": {}, "run": {"kind": "spec", "parent": None}, "sections": list(sections), "events": {"counters": list(counters)}}


def bound(provider: str, omitted: dict, source: str = "radio") -> dict:
    return {"source": source, "name": f"ezsdr.radio.{provider}.record_bound", "content": {"omitted": omitted}}


def limits(provider: str, rows: int = 2, source: str = "radio", **content: object) -> dict:
    return {"source": source, "name": f"ezsdr.radio.{provider}.limits", "content": {"record_rows_per_kind": rows, "tx_booked_bytes": 8, **content}}


def session(finished: dict) -> ezsdr.Session:
    connection = Mock()
    connection.abandoned = False
    connection.call.return_value = ({"manifest": finished, "path": "/r/manifest.json"}, b"")
    connected = {"run": "t", "dir": "", "profile": {"bindings": {}}, "start_instant": AT, "now": AT, "root_rate": {"num": 1, "den": 1}, "capture_memory_bytes": 1 << 30, "event_kinds": [], "effective": {}}
    return ezsdr.Session(connection, connected)


def caught(call) -> list:
    with warnings.catch_warnings(record=True) as seen:
        warnings.simplefilter("always")
        call()
    return [w for w in seen if issubclass(w.category, ezsdr.RecordBoundWarning)]


class RecordBoundWarning(unittest.TestCase):
    def test_a_session_past_n_warns_once_naming_the_radio_the_kinds_and_the_key(self) -> None:
        for provider in ("uhd", "mock"):
            with self.subTest(provider):
                sdr = session(manifest([bound(provider, {"bursts": {"s0": 3, "s1": 1}, "switches": {"switch": 4}})]))
                seen = caught(sdr.close)
                self.assertEqual(len(seen), 1, "one warning per close, not one per row")
                text = str(seen[0].message)
                for part in (f"ezsdr.radio.{provider}.record_bound", "radio", "bursts: s0 x3, s1 x1", "switches: switch x4", "record_rows_per_kind", "tx_switches_"):
                    self.assertIn(part, text)
                self.assertEqual(seen[0].filename, __file__, "attributed to the caller of close")
                self.assertEqual(caught(sdr.close), [], "a second close warns no more")

    def test_a_session_within_n_does_not_warn(self) -> None:
        for sections in ([], [bound("uhd", {})], [bound("mock", {})]):
            self.assertEqual(caught(session(manifest(sections)).close), [])

    def test_two_radios_are_one_warning(self) -> None:
        seen = caught(session(manifest([bound("uhd", {"bursts": {"s0": 1}}, "a"), bound("mock", {"rejected": {"tx_burst:MR-25": 2}}, "b")])).close)
        self.assertEqual(len(seen), 1)
        self.assertIn("tx_burst:MR-25 x2", str(seen[0].message))
        self.assertIn("bursts: s0 x1", str(seen[0].message))

    def test_omitted_event_bodies_warn_and_name_the_kernel_knob(self) -> None:
        row = {"source": {"kind": "node", "node": {"node": 0, "path": "radio/rx/s0"}}, "kind": "radio.TIME_ERROR", "count": 9, "dropped": 0, "omitted": 4}
        seen = caught(session(manifest(counters=[row, {**row, "kind": "radio.X", "omitted": 0}])).close)
        self.assertEqual(len(seen), 1)
        text = str(seen[0].message)
        self.assertIn("radio/rx/s0 radio.TIME_ERROR x4", text)
        self.assertIn("delivered_per_source_kind", text)
        self.assertNotIn("radio.X", text)
        self.assertNotIn("record_rows_per_kind", text, "no radio left rows out")

    def test_a_child_run_past_n_warns_at_its_result_and_the_close_does_not_repeat_it(self) -> None:
        # A child Run has its own Manifest (the parent keeps its hash): only its result can tell.
        child = manifest([bound("mock", {"bursts": {"s0": 2}})])
        sdr = session(manifest())
        sdr._connection.call.return_value = ({"entry": {"outcome": {"kind": "admitted"}}, "manifest": child, "path": None}, b"")
        seen = caught(lambda: sdr.run({"version": 1}))
        self.assertEqual(len(seen), 1)
        self.assertIn("bursts: s0 x2", str(seen[0].message))
        sdr._connection.call.return_value = ({"manifest": manifest(), "path": "/r/manifest.json"}, b"")
        self.assertEqual(caught(sdr.close), [], "the Session's own Manifest left nothing out")

    def test_the_warning_points_at_the_user_s_line_also_when_a_with_block_ends(self) -> None:
        def block() -> None:
            with session(manifest([bound("uhd", {"bursts": {"s0": 3}})])):
                pass

        seen = caught(block)
        self.assertEqual((len(seen), seen[0].filename), (1, __file__))

    def test_an_error_filter_does_not_leave_the_finished_run_s_server_open(self) -> None:
        with unittest.mock.patch("ezsdr.session.Connection") as connection:
            connection.return_value.call.return_value = ({"manifest": manifest([bound("uhd", {"bursts": {"s0": 3}})]), "path": None}, b"")
            with warnings.catch_warnings():
                warnings.simplefilter("error", ezsdr.RecordBoundWarning)
                try:
                    ezsdr.run({"version": 1})
                except ezsdr.RecordBoundWarning:
                    # Inside the handler the traceback still holds the result, so only an explicit close counts, not its finalizer.
                    connection.return_value.close.assert_called_once()
                else:
                    self.fail("the error filter did not raise")

    def test_a_component_or_output_source_keeps_its_identity_in_the_message(self) -> None:
        row = {"source": {"kind": "component", "island": {"node": 0, "local": "i"}, "component": "gen"}, "kind": "ezsdr.COMPONENT_ACTION_REFUSED", "count": 5, "dropped": 0, "omitted": 3}
        text = str(caught(session(manifest(counters=[row])).close)[0].message)
        self.assertIn('"component":"gen"', text)

    def test_an_error_filter_raises_at_the_end_of_a_with_block_when_no_exception_is_in_flight(self) -> None:
        with warnings.catch_warnings():
            warnings.simplefilter("error")
            with self.assertRaises(ezsdr.RecordBoundWarning):
                with session(manifest([bound("uhd", {"bursts": {"s0": 3}})])):
                    pass

    def test_a_parent_and_a_child_past_n_warn_twice_each_at_its_own_call(self) -> None:
        sdr = session(manifest([bound("uhd", {"bursts": {"s0": 1}})]))
        sdr._connection.call.return_value = ({"entry": {"outcome": {"kind": "admitted"}}, "manifest": manifest([bound("mock", {"bursts": {"s0": 2}})]), "path": None}, b"")
        child = caught(lambda: sdr.run({"version": 1}))
        sdr._connection.call.return_value = ({"manifest": manifest([bound("uhd", {"bursts": {"s0": 1}})]), "path": "/r/manifest.json"}, b"")
        parent = caught(sdr.close)
        self.assertEqual((len(child), len(parent)), (1, 1))
        self.assertIn("ezsdr.radio.mock.record_bound", str(child[0].message))
        self.assertIn("ezsdr.radio.uhd.record_bound", str(parent[0].message))

    def test_an_error_filter_does_not_replace_an_exception_in_flight(self) -> None:
        with warnings.catch_warnings():
            warnings.simplefilter("error")
            with self.assertRaises(ValueError):
                with session(manifest([bound("uhd", {"bursts": {"s0": 3}})])):
                    raise ValueError("user")

    def test_an_exception_in_flight_gets_no_warning_under_ordinary_filters(self) -> None:
        def block() -> None:
            with self.assertRaises(ValueError):
                with session(manifest([bound("uhd", {"bursts": {"s0": 3}})])):
                    raise ValueError("user")

        self.assertEqual(caught(block), [])

    def test_the_warning_reads_the_new_record_bound_shape_and_names_n_from_limits(self) -> None:
        for provider in ("uhd", "mock"):
            with self.subTest(provider):
                seen = caught(session(manifest([bound(provider, {"bursts": {"s0": 3}}), limits(provider, 2)])).close)
                self.assertEqual(len(seen), 1)
                text = str(seen[0].message)
                for part in ("radio", "bursts: s0 x3", "record_rows_per_kind", "keeps the first 2 rows of each kind"):
                    self.assertIn(part, text)

    def test_a_record_bound_without_a_limits_section_still_warns_without_n(self) -> None:
        seen = caught(session(manifest([bound("uhd", {"bursts": {"s0": 3}})])).close)
        self.assertEqual(len(seen), 1)
        text = str(seen[0].message)
        self.assertIn("record_rows_per_kind", text)
        self.assertNotIn("keeps the first", text)

    def test_two_radios_with_different_limits_match_their_own_record_bound(self) -> None:
        sections = [limits("uhd", 2, "a"), limits("mock", 5, "b"), bound("uhd", {"bursts": {"s0": 1}}, "a"), bound("mock", {"bursts": {"s0": 1}}, "b")]
        text = str(caught(session(manifest(sections)).close)[0].message)
        first, second = text.split("; radio ")[0], text.split("; radio ")[1]
        self.assertIn("keeps the first 2 rows", first)
        self.assertIn("keeps the first 5 rows", second)
        # A `limits` of another source, or of another namespace, never supplies N.
        for other in (limits("uhd", 9, "elsewhere"), limits("mock", 9, "a")):
            text = str(caught(session(manifest([other, bound("uhd", {"bursts": {"s0": 1}}, "a")])).close)[0].message)
            self.assertNotIn("keeps the first", text)

    def test_another_module_s_record_bound_section_is_opaque(self) -> None:
        # RM-42's form is `<namespace>.record_bound` with exactly `{omitted: {list: {kind: int}}}`; anything else is ignored, neither raising nor warning.
        for content in ([1], {}, {"omitted": {"bursts": {"s0": 0}}}, {"omitted": [1]}, {"omitted": {"bursts": 3}}, {"omitted": {"bursts": {}}}, {"omitted": {"bursts": {"s0": 3}}, "x": 1}, None,
                        {"rows_per_kind": 2, "omitted": {"bursts": {"s0": 3}}}):
            other = {"source": "x", "name": "org.example.record_bound", "content": content}
            self.assertEqual(caught(session(manifest([other])).close), [], content)
        shaped = {"source": "x", "name": "org.example.record_bound", "content": {"omitted": {"bursts": {"s0": 3}}}}
        self.assertEqual(len(caught(session(manifest([shaped])).close)), 1, "the form is the Radio Model's, whichever Module's namespace carries it")
        # A malformed `limits` never supplies N.
        for content in ({"record_rows_per_kind": "2", "tx_booked_bytes": 8}, {"record_rows_per_kind": 0, "tx_booked_bytes": 8}, {"record_rows_per_kind": True, "tx_booked_bytes": 8}, {"record_rows_per_kind": 2},
                        {"record_rows_per_kind": 2, "tx_booked_bytes": 8, "x": 1}, {"record_rows_per_kind": 2, "tx_booked_bytes": 0}, [2], None):
            foreign = {"source": "radio", "name": "ezsdr.radio.uhd.limits", "content": content}
            text = str(caught(session(manifest([foreign, bound("uhd", {"bursts": {"s0": 1}})])).close)[0].message)
            self.assertNotIn("keeps the first", text, content)

    def test_ezsdr_run_warns_once_at_its_return(self) -> None:
        def run(finished: dict) -> list:
            with unittest.mock.patch("ezsdr.session.Connection") as connection:
                connection.return_value.call.return_value = ({"manifest": finished, "path": None}, b"")
                spec = {"version": 1}
                return caught(lambda: ezsdr.run(spec).close())

        self.assertEqual(len(run(manifest([bound("uhd", {"bursts": {"s0": 3}})]))), 1)
        self.assertEqual(run(manifest([bound("uhd", {})])), [])


if __name__ == "__main__":
    unittest.main()
