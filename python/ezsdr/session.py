"""The Easy API: a Session and its radios (spec 16 EA-16, EA-17).

Every change is a Kernel ``SessionAction`` the server submits, and every advance of
time is the server's (EA-1). What this module adds are names for the Radio Model's
channel and stream keys, and ``capture``, composed of a submit, a wait and a read.
"""

from __future__ import annotations

import copy
import hashlib
import json
import math
import operator
import os
import re
import sys
import unicodedata
import warnings
import weakref
from collections import Counter
from contextlib import contextmanager, suppress
from dataclasses import dataclass
from decimal import Decimal
from fractions import Fraction
from typing import Any, Container, Dict, Iterable, Iterator, List, Mapping, Optional, Sequence, Set, Tuple, Union

import numpy as np

from ._client import Connection, Error, ProtocolError, RunEnded, ServerError, encode_header

CAPTURE_WRITTEN = "sink.CAPTURE_WRITTEN"
COMMAND_REJECTED = "radio.COMMAND_REJECTED"
# The radio's answer to a start that asked (RM-44), and what a waiting call adds after an effect: a receiver on a short cable has then heard it.
BURST_RUN_ENDED = "RM-16: the Run ended before the burst began"
START_RESULT, SETTLE = "radio.START_RESULT", Fraction(1, 1000)
REQUEST_REJECTED = "sink.REQUEST_REJECTED"
# The server holds a capture in memory in chunks of this many bytes and counts it whole (HD-17a).
CHUNK_BYTES = 64 << 10
# Bytes per sample of the two views of a receive stream: `rx<k>` is cf32, `rx<k>_sc16` is sc16 (HD-3, RM-2).
CF32_BYTES, SC16_BYTES = 8, 4
# What an artifact's `contract` says of its bytes per sample: the two this package decodes (EA-17).
_WIDTHS = {"ezsdr.stream.cf32": CF32_BYTES, "ezsdr.stream.sc16": SC16_BYTES}
# D(q) = q · fl32(1/32767), UHD's sc16 → fc32 conversion (RM-2): a capture of the sc16 view reads as the cf32 view's values, bit for bit.
SC16_STEP = np.float32(1.0 / 32767.0)
# The samples a default timeout adds on a host radio: a capture ends with the receive block its last sample is in, a simulated radio's being this long (MR-12; up to twice
# with the test switch `block_len_jitter`, where a stream below 2 kS/s needs `timeout`). shortcut: a constant, as a USRP's longer `block_len` takes less than the default's
# own second at every rate an X3x0 has; declare it in the envelope when a radio has a slower one.
_RX_BLOCK = 2000
# What the server says when a device is held by another process, and the line `run` adds to that refusal (EA-16).
CLAIM = "Failed to claim device"
CLAIM_HINT = "an earlier RunResult or Session of this process may still be open"
# What `connect` adds to a Run that ended because the server has no implementation of a component the `session_spec` names (NX-3, EA-10).
NX3_HINT = (
    "NX-3: the shipped ezsdr-server compiles in no component implementation; use a server that embeds the component's implementation "
    "(a program built on ezsdr_server::run_process, as ezsdr-example-server) by naming it in EZSDR_SERVER or server="
)
# What `connect` adds to a Run that ended because the server lacks a stage or front-end model the profile names, or has it under another version (EA-10d).
STAGE_HINT = (
    "a stage or front-end model the profile names is not compiled into this server, or has another version; use a server that compiles it in "
    "(a program built on ezsdr_server::run_process, as ezsdr-example-server) by naming it in EZSDR_SERVER or server=; its --list-stages lists what it has"
)


class EzsdrWarning(UserWarning):
    """Something was done, but not as asked: the base of every warning of this package (EA-16c). Read the text for what to do.
    ``warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)`` turns them into exceptions. ``artifact`` is the capture that was not yet read when a
    ``capture``, ``result`` or ``pieces`` gave the warning (``sdr.pieces(w.artifact)`` reads it), ``result`` the ``RunResult`` of ``run``, ``samples`` what the call
    would have returned, for the warning of samples at full scale, which only reading them shows; each else ``None``.

    Turned into an exception, a warning leaves the Session usable: ``capture``, ``result`` and ``pieces`` have not read the capture, except for the warning of
    samples at full scale, whose ``samples`` holds what was read; ``sleep`` and
    ``wait_until`` have advanced the Run; ``wait_for`` returns the same event next time; ``set`` and assignment have taken effect; a ``CoercionWarning`` of ``start``,
    ``repeat`` or ``send`` has started nothing and set their values back; the warning of a ``start`` that waits for a stopped one (KL-75) leaves the start booked and its
    values set, and its entry is not returned, so only a plain ``stop()`` once it has begun ends it; a clipping ``TransmitWarning`` of ``repeat``, ``send``, ``switch`` or ``waveform`` has sent
    nothing; a warning of an earlier event, given by a call that waited, comes after that call's effect (the signal plays or has stopped, the stream receives, and
    the values stay); ``connect`` has ended its server; ``close`` has ended the Session and a
    further ``close()`` gives the rest; ``run`` raises it with ``w.result``. Warnings still pending are given by the next such call."""

    def __init__(self, message: str, artifact: Optional[dict] = None, result: Any = None, samples: Any = None):
        super().__init__(message)
        self.artifact = artifact
        self.result = result
        self.samples = samples


class CoercionWarning(EzsdrWarning):
    """A radio used another value than the one asked: ask for a value on its grid, or set ``policies.coercion`` of the Spec to ``accept``."""


class TransmitWarning(EzsdrWarning):
    """A transmission was not sent as asked (late, paused, ended or clipped): do what the text says, and send it again if it ended."""


class RecordBoundWarning(EzsdrWarning):
    """The Run's Manifest left rows or event bodies out (RM-42, RS-34a): the counts remain, the rows past the bound do not. Raise the bound the text names."""


# Shown every time, and any filter of the user wins: appended behind them.
warnings.filterwarnings("always", category=EzsdrWarning, append=True)


def _warn(warning: Warning) -> None:
    """``warnings.warn`` pointing at the first frame outside this package."""
    here = os.path.dirname(_warn.__code__.co_filename) + os.sep
    level, frame = 1, sys._getframe()
    while frame is not None and frame.f_code.co_filename.startswith(here):
        level, frame = level + 1, frame.f_back
    warnings.warn(warning, stacklevel=level)


def _source_text(source: Any) -> str:
    """An event source as the Manifest writes it (``{"kind": "node", "node": {"path": ...}}``), as a path."""
    if isinstance(source, dict):
        node = source.get("node")
        # A component, output or island source keeps its identity: its whole JSON, not only its kind.
        return str(node.get("path", node)) if isinstance(node, dict) else json.dumps(source, sort_keys=True, separators=(",", ":"))
    return str(source)


def _posint(n: Any) -> bool:
    return isinstance(n, int) and not isinstance(n, bool) and n >= 1


def _omitted_of(section: dict) -> dict:
    """The ``omitted`` map of a ``<namespace>.record_bound`` section, the Radio Model's form (RM-42): its content is exactly ``{omitted: {list: {kind: int >= 1}}}``.
    Any other section of that suffix is another Module's opaque content (RS-39) and reads as nothing."""
    content = section.get("content")
    if not str(section.get("name", "")).endswith(".record_bound") or not isinstance(content, dict) or set(content) != {"omitted"}:
        return {}
    omitted = content["omitted"]
    kinds = isinstance(omitted, dict) and all(isinstance(kind, dict) and kind and all(_posint(n) for n in kind.values()) for kind in omitted.values())
    return omitted if kinds else {}


def _limits_rows(manifest: dict) -> dict:
    """``record_rows_per_kind`` of each ``<namespace>.limits`` section of the Radio Model's form (RM-42: exactly ``{record_rows_per_kind, tx_booked_bytes}``, both ints >= 1), keyed by the
    section's source and namespace, so a ``record_bound`` reads the N of the same Provider only. Any other content reads as nothing."""
    rows = {}
    for section in manifest.get("sections", []):
        content, name = section.get("content"), str(section.get("name", ""))
        if name.endswith(".limits") and isinstance(content, dict) and set(content) == {"record_rows_per_kind", "tx_booked_bytes"} and all(_posint(n) for n in content.values()):
            rows[(json.dumps(section.get("source"), sort_keys=True), name[: -len("limits")])] = content["record_rows_per_kind"]
    return rows


def _left_out_warning(manifest: Optional[dict]) -> Optional[str]:
    """The text of the one warning a Run owes when a radio Provider's ``record_bound.omitted`` or the Kernel's event ``omitted`` is not empty (RM-42, RS-34a), else ``None``."""
    if not manifest:
        return None
    parts: List[str] = []
    limits = _limits_rows(manifest)
    for section in manifest.get("sections", []):
        omitted = _omitted_of(section)
        if omitted:
            left = "; ".join(f"{name}: " + ", ".join(f"{kind} x{count}" for kind, count in sorted(kinds.items())) for name, kinds in sorted(omitted.items()))
            rows = limits.get((json.dumps(section.get("source"), sort_keys=True), section["name"][: -len("record_bound")]))
            kept = f", which keeps the first {rows} row{'' if rows == 1 else 's'} of each kind" if rows else ""
            parts.append(f"radio {_source_text(section.get('source'))} ({section['name']}{kept}) left rows out of {left}")
    events = [row for row in (manifest.get("events") or {}).get("counters", []) if row.get("omitted")]
    if not parts and not events:
        return None
    text = "the Manifest keeps only the first rows of each kind: " + "; ".join(parts) if parts else ""
    if parts:
        text += ". Raise `record_rows_per_kind` (at most 100000) in the radio binding's selector to keep more; the outcome counts stay in the section `stats` (`tx_switches_*`, `tx_bursts`)"
    if events:
        text += ("; " if parts else "") + "the Kernel omitted event bodies of " + ", ".join(f"{_source_text(row['source'])} {row['kind']} x{row['omitted']}" for row in events)
        text += ". Raise `delivered_per_source_kind` in the profile environment's `ezsdr.events` section (RS-34a)"
    return text


def _root_ticks(point: Optional[dict], root: dict, clocks: Mapping[Tuple[int, int], dict]) -> Optional[Fraction]:
    """``point`` in ticks of ``root``, through its SampleClock record of ``clocks`` (by ``(node, local)``); ``None`` for no instant or an unrelated clock."""
    if point is None:
        return None
    if point["domain"] == root:
        return Fraction(point["ticks"])
    clock = clocks.get((point["domain"]["node"], point["domain"]["local"]))
    if clock is None or clock["root"] != root:
        return None
    return clock["origin"]["ticks"] + point["ticks"] * Fraction(clock["root_ticks_per_tick"]["num"], clock["root_ticks_per_tick"]["den"])


def _placed(point: dict, root: dict, clock_of: Any) -> Optional[Fraction]:
    """``_root_ticks`` of ``point``, whose SampleClock record ``clock_of`` gives; ``None`` when it gives none."""
    if point["domain"] == root:
        return Fraction(point["ticks"])
    clock = clock_of(point["domain"])
    return None if clock is None else _root_ticks(point, root, {(point["domain"]["node"], point["domain"]["local"]): clock})


class _When:
    """Instants as seconds after the Run's start, for the warnings' texts. ``refresh`` lists the SampleClocks again for one not listed yet."""

    def __init__(self, root: dict, rate: Fraction, start: Fraction, clocks: List[dict], refresh: Any = None):
        self.root, self.rate, self.start, self.refresh = root, rate, start, refresh
        self._set(clocks)

    def _set(self, clocks: List[dict]) -> None:
        self.clocks = {(c["domain"]["node"], c["domain"]["local"]): c for c in clocks}

    def _ticks(self, point: dict) -> Optional[Fraction]:
        ticks = _root_ticks(point, self.root, self.clocks)
        if ticks is None and self.refresh is not None:
            refresh, self.refresh = self.refresh, None  # at most once per telling
            self._set(refresh())
            ticks = _root_ticks(point, self.root, self.clocks)
        return ticks

    def before(self, a: dict, b: dict) -> bool:
        """Whether ``a`` is known to lie before ``b``."""
        if a["domain"] == b["domain"]:
            return a["ticks"] < b["ticks"]
        first, second = self._ticks(a), self._ticks(b)
        return first is not None and second is not None and first < second

    def seconds(self, point: dict) -> str:
        ticks = self._ticks(point)
        return f"tick {point['ticks']}" if ticks is None else f"{float((ticks - self.start) / self.rate):.6f} s"


def _manifest_when(manifest: dict, start: Optional[dict] = None) -> _When:
    """``_When`` from a Manifest alone: the root is the one the Run was ``armed`` on, its start that instant plus the profile's start lead (the Kernel then rounds up to a sample instant)."""
    clocks = manifest.get("clocks") or {}
    at = {t["state"]["kind"]: t["at"] for t in manifest["run"]["transitions"] if t.get("at")}
    running = at.get("armed") or at.get("running")  # `running` is published after the devices have started
    root = (start or running or {"domain": None})["domain"]
    rate = next((Fraction(d["kind"]["tick_rate"]["num"], d["kind"]["tick_rate"]["den"]) for d in clocks.get("domains", []) if d["id"] == root and d["kind"]["kind"] == "root"), Fraction(10**9))
    if start is not None:
        t0 = Fraction(start["ticks"])
    else:
        environment = ((manifest.get("binding") or {}).get("body") or {}).get("environment") or {}
        lead = (environment.get("ezsdr.time") or {}).get("start_lead_ns", 0)
        t0 = (running or {"ticks": 0})["ticks"] + Fraction(lead) * rate / 10**9
    return _When(root, rate, t0, clocks.get("sample_clocks", []))


def _in_doubt(call: str, direction: str) -> str:
    """What to say of a start whose answer is ``uncertain``, or an outcome of a later version (RM-44); ``call`` is the stream's, ``sdr.tx``."""
    if direction == "rx":
        return f"it is not known whether this start took effect: {call}.stop() before the next {call}.start()"
    return f"it is not known whether any of this call went out: {call}.stop() before the next"


def _event_warnings(events: Iterable[dict], when: _When, raised: set, bound: int, omitted: bool = True, ended: bool = False, starts: Mapping = {},
                    own: Container[int] = ()) -> List[EzsdrWarning]:
    """One warning per class, source, kind and cause of ``events`` (EA-16c), with the count and the first and last instants. ``raised`` holds the ids of the actions an exception
    already told of, ``starts`` the Session's own starts by Action id, each as
    ``(call, direction)``, or ``None`` once an exception told what became of it; ``omitted`` is false where the totals of the record bound tell ``EVENTS_OMITTED``; ``ended`` is that the Run was ended by an event, so a fatal one is told as its end;
    ``own`` holds the ids of the Actions the caller asked for, not a component."""
    groups: Dict[tuple, list] = {}
    for event in events:
        kind, payload, severity = event["kind"], event.get("payload") or {}, event.get("severity")
        source = _source_text(event.get("source"))
        made: Optional[Tuple[type, str, Any]] = None  # class, text, cause
        # A start in doubt that no call raised for: `info` on the radio's side, told all the same.
        doubt = None
        if kind == START_RESULT and payload.get("outcome") not in ("started", "planned", "not_started", "refused"):
            doubt = starts.get(payload.get("action"))
        if not doubt and (kind in (CAPTURE_WRITTEN, "radio.RX_OVERFLOW", "radio.START_LEAD_SHORT") or severity not in ("warning", "error", "fatal") or (severity == "fatal" and ended)):
            continue
        if kind == "ezsdr.COMPONENT_ACTION_REFUSED" and payload.get("check") == "ezsdr.dispatch":
            continue  # refused only because the Run was ending (RS-6)
        if doubt:
            call, direction = doubt
            made = (TransmitWarning if direction == "tx" else EzsdrWarning, f"after the call returned, {_in_doubt(call, direction)}", call)
        elif kind == "radio.TX_UNDERFLOW":
            outcome, resumes, cause, at = payload.get("outcome"), payload.get("resumes_at"), payload.get("cause"), when.seconds(event["time"])
            if outcome == "ended":
                text = f"transmission on {source} ended at {at} ({cause}): start it again with repeat()"
            elif outcome == "resumes" and resumes is not None:
                # The device can report the underflow after the planned instant: no interval is named then.
                passed = when.before(resumes, event["time"])
                if cause == "starved":
                    span = f", as reported at {at}, and was to resume at {when.seconds(resumes)}" if passed else f" at {at} and resumes at {when.seconds(resumes)}"
                    text = f'{source} ran out of samples{span}: the host did not keep up. Lower the rate, or play the repeat from the device with "tx_replay": true; see KL-5'
                else:
                    span = f"until {when.seconds(resumes)} or later, as reported at {at}" if passed else f"from {at} to {when.seconds(resumes)}"
                    text = f"{source} sent nothing, or not all, {span}: the device got the samples late or lost some"
            else:
                text = f"samples may be missing on {source} at {at} ({cause}): the radio does not say whether the transmission goes on"
            made = (TransmitWarning, text, (cause, outcome))
        elif kind == "radio.TIME_ERROR":
            outcome, resumes, target = payload.get("outcome"), payload.get("resumes_at"), payload["target"]
            if outcome == "refused":
                continue
            behind = payload.get("late_by_ns") if payload.get("cause") == "late" else None
            # Rounded up to a microsecond: a booking later by what the text says is not late again by the rounding.
            late = f"it was {-(-behind // 1000) / 1e6:.6f} s late; " if behind is not None and behind > 0 else ""
            if outcome == "send_asap":
                at = payload.get("starts_at")
                start = "as soon as it can" if at is None else f"at {when.seconds(at)}"
                made = (TransmitWarning, f"{source} was asked to start at {when.seconds(target)} and starts {start}: {late}ask further ahead", outcome)
            elif outcome == "late_at_device":
                plan = "" if resumes is None else f", and is to resume at {when.seconds(resumes)}"
                made = (TransmitWarning, f"the device reported a burst on {source} for {when.seconds(target)} as late: it may not have been sent, or not on every channel{plan}; ask further ahead", (outcome, resumes is None))
            elif outcome == "late_radiated":
                made = (TransmitWarning, f"a repeat on {source} for {when.seconds(target)} started late: samples went out, and the radio stopped it. Ask further ahead", outcome)
            else:
                made = (TransmitWarning, f"a burst on {source} for {when.seconds(target)} was not sent as asked ({payload.get('cause')}, {outcome}): {late}ask {'at least that much later' if late else 'further ahead'} and send it again", (payload.get("cause"), outcome))
        elif kind == "radio.LATE_COMMAND" and re.fullmatch(r".+/rx/s\d+", source):
            radio, number = source.rsplit("/rx/s", 1)
            requested, applied = payload["requested"], payload.get("applied")
            moved = "did not start then" if applied is None else f"was moved to {when.seconds(applied)}"
            made = (EzsdrWarning, f"rx stream {number} of {radio} was asked to start at {when.seconds(requested)} and {moved}: ask further ahead", (str(requested), str(applied)))
        elif kind in ("radio.COMMAND_REJECTED", REQUEST_REJECTED):
            action = payload.get("action")
            if payload.get("reason") == BURST_RUN_ENDED and (ended or action not in own):
                continue  # the failure tells why the Run ended; and what a component books near an end nobody asked to be sent
            if action is not None and action in raised:
                raised.discard(action)
                continue
            what = "a capture request" if kind == REQUEST_REJECTED else payload.get("kind") or "a command"
            source = (event.get("source") or {}).get("output") or source
            text = f"{what} on {source} was refused after its call returned: {payload.get('reason')}"
            # Of a start or a transmit stream's failure the reason is all that is known: samples may have gone out, or come in.
            if not (what.startswith("tx_") or what == "start" or (what == "command" and action in starts)):
                text += ". It did not take effect; ask again"
            if what == "stop":  # the stream may still be transmitting: the radio's words alone say what is known (UR-28b)
                text = f"stop on {source}: {payload.get('reason')}"
            made = (EzsdrWarning, text, (what, payload.get("reason")))
        elif kind == "ezsdr.EVENTS_OMITTED":
            if not omitted:
                continue
            of = payload.get("source")
            made = (RecordBoundWarning, f"more than {bound} {payload.get('kind')} of {_source_text(of)}: later ones are only counted. Raise delivered_per_source_kind; see KL-48", (str(of), payload.get("kind")))
        else:
            made = (EzsdrWarning, f"{kind} from {source} at {when.seconds(event['time'])}: {json.dumps(payload, sort_keys=True)}. See the event tables of the specifications for what to do", None)
        key = (made[0], source, kind, made[2])
        if key in groups:
            groups[key][1] += 1
            groups[key][2] = event["time"]
        else:
            groups[key] = [made[1], 1, event["time"]]
    return [cls(text + (f"; {n} times, last at {when.seconds(last)}" if n > 1 else "")) for (cls, *_), (text, n, last) in groups.items()]


def _failure(reason: dict, policies: Mapping[str, Any]) -> Optional[str]:
    """How a Run that ended with ``reason`` failed, or ``None`` when it ended as asked (a policy ``stop`` the Spec's own ``policies.failure`` asks for included)."""
    cause = reason.get("cause") or {}
    if reason.get("kind") == "failed":
        return f"the Run failed: {reason.get('reason')}"
    if cause.get("kind") == "abort":
        return f"the Run was aborted: {cause.get('message')}"
    if cause.get("kind") == "policy" and (policies.get("failure") or {}).get(cause.get("event")) != "stop":
        return f"the Run was stopped by the policy on {cause.get('event')}"
    return None


def _cleanup_warnings(manifest: dict) -> List[EzsdrWarning]:
    return [
        EzsdrWarning(f"cleanup failed at {f['step']} of {f.get('fragment') or 'the Run'}: {f['reason']}. Check the device before the next Run")
        for f in (manifest.get("termination") or {}).get("cleanup_failures", [])
    ]


def _left_out_warnings(manifest: Optional[dict]) -> List[EzsdrWarning]:
    """One warning per Run end, never one per row."""
    text = _left_out_warning(manifest)
    return [] if text is None else [RecordBoundWarning(text)]


def _coercion_text(radio: str, coercion: dict) -> str:
    key, asked, applied = coercion["key"], coercion["requested"], coercion["applied"]
    found = re.fullmatch(r"radio\.(tx|rx)\.([cs])(\d+)\.(\w+)", key)
    what = key
    if found:
        direction, group, number, leaf = found.groups()
        name = next((name for name, suffix in _PARAMS.items() if suffix == leaf), leaf)
        what = f"{name} of {direction} {'channel' if group == 'c' else 'stream'} {number}"
    reason = f" ({coercion['reason']})" if coercion.get("reason") else ""
    return f"{'' if radio == 'radio' else radio + ': '}{what}: asked {asked}, got {applied}{reason}"


def _coercion_warnings(radio: str, coercions: Iterable[dict], policies: Mapping[str, Any]) -> List[CoercionWarning]:
    accepted = policies.get("coercion") or {}
    return [CoercionWarning(_coercion_text(radio, c)) for c in coercions if accepted.get(c["key"]) != "accept"]


def _clipping(data: bytes) -> None:
    """A ``TransmitWarning`` when a sample of the cf32 ``data`` is beyond full scale in I or Q (EA-16c)."""
    raw = np.frombuffer(data, dtype="<f4")
    if not raw.size or (raw.min() >= -1 and raw.max() <= 1):  # no copy for a waveform in range
        return
    with np.errstate(over="ignore"):  # a huge sample's code is inf, which counts as clipped
        codes = np.rint(raw.reshape(-1, 2) * np.float32(32767))  # RM-13: saturates only outside [-32768, 32767]
    over = int(((codes > 32767) | (codes < -32768)).any(axis=1).sum())
    if over:
        _warn(TransmitWarning(f"{over} of {len(codes)} samples are beyond full scale 1 (largest {float(np.abs(raw).max()):.6g}) and will be clipped: scale x"))


def _full_scale(pieces: List["Piece"], given: Any) -> None:
    """Warns when a validly received sample of the sc16 ``pieces`` is at full scale in I or Q (EA-16h). ``given`` is what the call returns: an error filter would lose it,
    since a capture in memory is read once."""
    rail = np.float32(32767) * SC16_STEP
    over = total = 0
    rows, several = set(), False
    for piece in pieces:
        array = np.atleast_2d(piece.samples)
        several = several or len(array) > 1
        for c, (row, invalid) in enumerate(zip(array, piece.invalid)):
            total += len(row) - sum(end - begin for begin, end in invalid)
            raw = np.ascontiguousarray(row).view(np.float32)
            if not raw.size or (raw.max() < rail and raw.min() > -rail):  # no copy for a capture in range
                continue
            at_rail = (np.abs(raw.reshape(-1, 2)) >= rail).any(axis=1)
            for begin, end in invalid:  # not received samples: the bytes there mean nothing
                at_rail[begin:end] = False
            if at_rail.any():
                over += int(at_rail.sum())
                rows.add(c)
    if over:
        where = f" (row {', '.join(map(str, sorted(rows)))})" if several else ""
        _warn(EzsdrWarning(f"{over} of {total} received samples{where} are at full scale 1 in I or Q and are probably clipped: lower the receive gain or the level at the input", samples=given))


def _violation_text(violation: dict) -> str:
    """The Kernel's own wording of a refusal (KC-7): ``<check>: <key> = <requested>: <reason>``."""
    parts = [violation["check"]]
    key, requested = violation.get("key"), violation.get("requested")
    asked = [part for part in (key, None if requested is None else json.dumps(requested, ensure_ascii=False)) if part is not None]
    if asked:
        parts.append(" = ".join(asked))
    return ": ".join([*parts, violation["reason"]])


class Rejected(Error):
    """A call was rejected and logged (Vision §3); ``entry`` is the log entry. The Kernel rejected
    it (``violations``), or admitted it and the Provider refused it: ``event`` is then that
    ``radio.COMMAND_REJECTED`` event, matched by the Action's id (EA-11, EA-16); of a start that failed without a refusal (a stop reached it first, or nobody
    knows whether it went out), ``event`` is the radio's ``radio.START_RESULT``, which has no ``reason``. A refused setting keeps its
    previous value; ``entry`` still says admitted when it was the radio that refused (``event`` tells). If the
    refusal ends the Run, ``RunEnded`` is raised instead. From ``run``, ``result`` is the ``RunResult`` and ``entry`` is empty."""

    def __init__(self, entry: dict, event: Optional[dict] = None, message: Optional[str] = None):
        self.result: Any = None
        outcome = entry.get("outcome", {}) if entry else {}
        self.entry = entry
        self.event = event
        self.violations = outcome.get("violations", [])
        reasons = "; ".join(_violation_text(v) for v in self.violations)
        if event is not None:
            reasons = f"{event['kind']}: {event['payload'].get('reason', event['payload'])}"
        super().__init__(message or reasons or "rejected")


class CaptureTimeout(Error):
    """No capture was written within the timeout, in Run time (EA-17). The request was cancelled: ``artifact`` is ``None`` when it had not started, and
    the ``ArtifactRef`` of what it had recorded (``partial``) when it had; ``Session.pieces(e.artifact)`` reads it.
    The recorder's answer is still an event ``wait_for`` returns: ``sink.CAPTURE_WRITTEN`` for that partial capture, else ``sink.REQUEST_REJECTED``. Its ``CaptureRequest`` is no longer usable."""

    def __init__(self, message: str, artifact: Optional[dict] = None):
        super().__init__(message)
        self.artifact = artifact


class CaptureGap(Error):
    """A capture that one array would hide something of (a gap, an invalid stretch, a restart, a change of channel
    count, a partial capture, or a first sample later than the request's ``at``), refused before any of its bytes is read (EA-17, EA-17i): ``artifact`` is its
    ``ArtifactRef``, and ``Session.pieces(artifact)`` (``RunResult.pieces`` for a result of ``ezsdr.run``) returns what it holds."""

    def __init__(self, message: str, artifact: dict):
        super().__init__(message)
        self.artifact = artifact


#: ``Rx.stop()`` without an argument; not ``None``, so that a booking a script never made does not stop what runs.
_RUNNING: Any = object()


class StartEntry(dict):
    """The entry of an ``Rx.start``: a ``dict`` that also knows its Run, so that ``Rx.stop`` takes no other (RM-46)."""

    def __init__(self, entry: dict, run: str):
        super().__init__(entry)
        self._run = run


class Instant(dict):
    """An instant as a ``TimePoint`` document, ``{"domain": ..., "ticks": n}``, that also compares and counts in seconds (EA-16j): ``t1 < t2`` (so ``sorted`` and ``max``),
    ``t + 0.1``, ``t - 0.1`` (rounded up to a tick, as ``Session.after`` does) and ``t2 - t1`` in seconds. The start of a ``Piece``, which counts samples, and the
    Run's own instants go together; instants of two Runs, or on clocks whose relation is not known, raise ``Error``. ``==`` compares the documents."""

    __array_ufunc__ = None  # a numpy number leaves ``+`` to this class

    def __init__(self, point: dict, run: Optional[str], rate: Optional[Fraction], root: Optional[Tuple[dict, Fraction, Fraction]] = None):
        """``rate`` is the ticks per second of ``point``'s clock, ``root`` a SampleClock's root, its origin there and the root ticks of one tick (``None``: ``point`` is on a root)."""
        super().__init__({**point, "domain": dict(point["domain"])})  # the caller's to change
        self._run, self._domain, self._rate, self._root = run, dict(point["domain"]), rate, root

    def copy(self) -> "Instant":
        return copy.deepcopy(self)

    def _unchanged(self) -> None:
        """What is known here is of the clock the instant was given on."""
        if self["domain"] != self._domain:
            raise Error(f"EA-16j: this instant was given on the clock {self._domain} and its `domain` was changed since")

    def _with(self, other: dict) -> Tuple[Fraction, Fraction, Optional[Fraction]]:
        """The ticks of both on one clock, and its rate."""
        if isinstance(other, Instant) and other._run != self._run:
            raise Error("EA-16j: these instants are of two Runs, whose clocks have no known relation")
        same, placed, rates = self["domain"] == other["domain"], [], []
        for t in (self, other):
            rate = root = None
            if isinstance(t, Instant):
                t._unchanged()
                rate, root = t._rate, t._root
            if root is None or same:
                placed.append((t["domain"], Fraction(t["ticks"])))
            else:
                placed.append((root[0], root[1] + t["ticks"] * root[2]))
                rate = rate * root[2]
            rates.append(rate)
        if placed[0][0] != placed[1][0]:
            raise Error(f"EA-16j: the relation of the clocks {self['domain']} and {other['domain']} is not known here")
        return placed[0][1], placed[1][1], rates[0] or rates[1]

    def _compare(self, other: Any, holds: Any) -> Any:
        if not _is_point(other):
            return NotImplemented
        a, b, _ = self._with(other)
        return holds(a, b)

    def __lt__(self, other: Any) -> bool:
        return self._compare(other, operator.lt)

    def __le__(self, other: Any) -> bool:
        return self._compare(other, operator.le)

    def __gt__(self, other: Any) -> bool:
        return self._compare(other, operator.gt)

    def __ge__(self, other: Any) -> bool:
        return self._compare(other, operator.ge)

    def __add__(self, seconds: Any) -> "Instant":
        if isinstance(seconds, dict):
            return NotImplemented
        s = _seconds(seconds)
        self._unchanged()
        return Instant({**self, "ticks": self["ticks"] + math.ceil(s * self._known(self._rate))}, self._run, self._rate, self._root)

    __radd__ = __add__

    def __sub__(self, other: Any) -> Any:
        if _is_point(other):
            a, b, rate = self._with(other)
            return float((a - b) / self._known(rate))
        return NotImplemented if isinstance(other, dict) else self + -_seconds(other)

    def __rsub__(self, other: Any) -> Any:
        return 0.0 - (self - other) if _is_point(other) else NotImplemented

    def _known(self, rate: Optional[Fraction]) -> Fraction:
        if rate is None:
            raise Error(f"EA-16j: the rate of the clock {self['domain']} is not known here")
        return rate


def _instant(point: dict, run: Optional[str], rates: Mapping[Tuple[int, int], Fraction], clock: Optional[dict]) -> Instant:
    """``point`` as an ``Instant``: ``rates`` are the known roots' ticks per second, ``clock`` its SampleClock record when it is on one."""
    if clock is None:
        return Instant(point, run, rates.get(_key(point["domain"])))
    per, rate = (Fraction(clock[k]["num"], clock[k]["den"]) for k in ("root_ticks_per_tick", "nominal_rate"))
    return Instant(point, run, rate, (dict(clock["root"]), Fraction(clock["origin"]["ticks"]), per))


def _manifest_instant(manifest: dict) -> Any:
    """What makes an ``Instant`` of a point of the Run whose Manifest this is."""
    clocks = manifest.get("clocks") or {}
    rates = {_key(d["id"]): Fraction(d["kind"]["tick_rate"]["num"], d["kind"]["tick_rate"]["den"]) for d in clocks.get("domains", []) if d["kind"]["kind"] == "root"}
    listed = {_key(c["domain"]): c for c in clocks.get("sample_clocks", [])}
    run = (manifest.get("run") or {}).get("id")
    return lambda point: _instant(point, run, rates, listed.get(_key(point["domain"])))


def _key(domain: dict) -> Tuple[int, int]:
    return domain["node"], domain["local"]


@dataclass(frozen=True)
class Piece:
    """One run of a capture without a gap on one SampleClock (EA-17): ``start`` is the ``TimePoint`` of its first sample,
    ``samples`` ``(channels, n)``, or ``(n,)`` when ``connect`` asked for the stream with a bare channel, and ``invalid`` per channel the stretches
    ``(begin, end)`` of the piece (sample numbers, ``end`` excluded) that channel did not receive validly: empty when valid."""

    start: Instant
    samples: np.ndarray
    invalid: List[List[Tuple[int, int]]]


class Target:
    """What an action addresses, as the Kernel's ``Target`` document (KC-23, EA-16): a
    resource with a sub-path below it, an output (a recorder) or a graph component. A
    plain string passed to ``Session.set`` or ``Session.stop`` is always a resource
    target, ``"radio/rx/s0"`` being ``Target.resource("radio", "rx/s0")``."""

    @staticmethod
    def resource(name: str, path: str = "") -> dict:
        return {"kind": "resource", "resource": name, "path": path}

    @staticmethod
    def output(name: str) -> dict:
        return {"kind": "output", "output": name}

    @staticmethod
    def component(name: str) -> dict:
        return {"kind": "component", "component": name}


def _target(target: Any) -> dict:
    """A ``Target`` document, or a string as a resource target (EA-16)."""
    if isinstance(target, str):
        name, _, path = target.partition("/")
        return Target.resource(name, path)
    return target


def _seconds(value: Any) -> Fraction:
    """``value`` seconds as an exact rational (EA-16, *Seconds*): a binary float as the
    shortest decimal that rounds to it in its own format, an integer, ``Decimal`` or
    ``Fraction`` as its exact value. Another type raises ``TypeError``, a NaN or an infinity
    ``ValueError`` (spec 20, VF-2; issue #40)."""
    if isinstance(value, (bool, np.bool_, np.timedelta64)):
        raise TypeError(f"seconds cannot be a {type(value).__name__}")
    if isinstance(value, np.floating):
        if not np.isfinite(value):
            raise ValueError(f"seconds must be finite, not {value}")
        return Fraction(np.format_float_positional(value, unique=True, trim="-"))
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ValueError(f"seconds must be finite, not {value}")
        return Fraction(repr(float(value)))
    if isinstance(value, Decimal):
        if not value.is_finite():
            raise ValueError(f"seconds must be finite, not {value}")
        return Fraction(value)
    if isinstance(value, Fraction):
        return value
    if isinstance(value, (int, np.integer)):
        return Fraction(int(value))
    raise TypeError(f"seconds must be a number, not {type(value).__name__}")


def _samples(value: Any, what: str = "samples", least: int = 1) -> int:
    """A sample count as an int in ``least``..=2**63 - 1 (EA-16): an integer, a numpy one, or a float that is a whole number (``1e3``);
    not a bool, a ``numpy.timedelta64`` or a string. Anything else raises ``Error`` before anything is sent."""
    whole = not isinstance(value, (bool, np.bool_, np.timedelta64)) and (
        isinstance(value, (int, np.integer)) or (isinstance(value, (float, np.floating)) and bool(np.isfinite(value)) and value == int(value))
    )
    if not whole or not least <= int(value) <= 2**63 - 1:
        raise Error(f"EA-16: {what} must be a whole number from {least} to 2**63 - 1, not {value!r}")
    return int(value)


def _readout_seconds(terms: dict, samples: int, channels: int) -> Fraction:
    """A receive Replay readout's time in seconds (EA-17h): ``C_r`` plus 4 bytes a sample and channel at ``U_r``."""
    return Fraction(int(terms["rx_readout_fixed_ns"]), 1_000_000_000) + Fraction(int(samples) * channels * 4, int(terms["rx_readout_bytes_per_s"]))


def _count(value: Any, rate: Fraction, most: int) -> int:
    """``ceil(s · rate)`` for a duration of ``value`` seconds (EA-16): a negative one, or one
    whose count exceeds ``most``, raises ``ValueError``."""
    s = _seconds(value)
    if s < 0:
        raise ValueError(f"a duration cannot be negative: {value} s")
    count = math.ceil(s * rate)
    if count > most:
        raise ValueError(f"a duration of {value} s exceeds its field's {most}")
    return count


def _plain_first(refused: "Rejected", text: str) -> None:
    """Puts what to do ahead of the radio's own words, which stay, as does ``refused.event``."""
    refused.args = (f"{text} ({refused})",)


def _front(n: int, rate: Fraction) -> int:
    """The samples from the start of a burst of ``n`` to the first at which another may start: a radio pads a burst below 4 samples and keeps a gap behind one of up to 32 (RM-15)."""
    return max(n, 4) + max(3, math.ceil(rate * 15 / 10**6)) if n <= 32 else n + 4


def _is_point(value: Any) -> bool:
    return isinstance(value, dict) and "domain" in value and "ticks" in value


def _is_instant(at: Any) -> None:
    """``Error`` unless ``at`` is ``None`` or a ``TimePoint`` document: a number of seconds is the likely mistake (EA-16)."""
    if at is not None and not _is_point(at):
        raise Error(f"EA-16: an instant is what sdr.after(seconds) returns, e.g. at=sdr.after(0.05), not {at!r}")


def _is_bool(wait: Any) -> None:
    """``Error`` unless ``wait`` is a ``bool``: a string or a number would be taken for one, silently (EA-16i)."""
    if not isinstance(wait, bool):
        raise Error(f"EA-16i: wait is True or False, not {wait!r}")


def _timed_out(handle: "CaptureRequest", timeout: float, artifact: Optional[dict]) -> CaptureTimeout:
    """The one ``CaptureTimeout`` of ``result`` and ``pieces`` (EA-17)."""
    kept = "" if artifact is None else ", and what it had recorded is in the exception's artifact (sdr.pieces(e.artifact) reads it)"
    kept += handle._session._stopped_advice(handle.recorder)
    return CaptureTimeout(f"no capture of {handle.n} samples was written within {timeout} s of Run time; the request was cancelled{kept}", artifact)


def _admitted(entry: dict, refused: Sequence[dict] = ()) -> dict:
    """``entry``, or ``Rejected`` when the Kernel rejected it or its Provider refused one of its Actions as the
    submit returned (``refused``, EA-11): admitted by the Kernel is not yet accepted by the radio (KC-27)."""
    if entry["outcome"]["kind"] != "admitted":
        raise Rejected(entry)
    if refused:
        raise Rejected(entry, refused[0])
    return entry


def waveform(x: Any, id: str = "waveform") -> Tuple[dict, bytes]:
    """An ``InputRef`` document for ``x`` and its bytes (EA-16, EA-17), for a Spec's
    ``inputs`` or schedule; the hash is the Kernel's (``sha256:`` of the bytes), ``channels`` is ``x``'s channel count (1 for a 1-D array) and ``contract`` is ``ezsdr.stream.cf32``."""
    channels, data = _cf32(x)
    _clipping(data)
    digest = "sha256:" + hashlib.sha256(data).hexdigest()
    reference = {
        "id": id,
        "kind": "ezsdr.input",
        "uri": f"mem:{digest}",
        "hash": digest,
        "size_bytes": len(data),
        "channels": channels,
        "contract": "ezsdr.stream.cf32",
    }
    return reference, data


def _cf32(x: Any) -> Tuple[int, bytes]:
    """The channel count and the little-endian, channel-interleaved cf32 bytes (EA-17)."""
    array = np.asarray(x)
    if array.ndim not in (1, 2):
        raise Error("a waveform is a 1-D array or a (channels, n) array")
    if not array.size:
        raise Error("EA-16: the waveform is empty: it holds no sample")
    with np.errstate(over="ignore"):
        cast = np.ascontiguousarray(array.T).astype("<c8")
    if not np.isfinite(cast).all():
        raise Error("EA-16: a waveform's samples must be finite, and none too large for cf32 (float32)")
    return 1 if array.ndim == 1 else array.shape[0], cast.tobytes()


def _allocate(size: int) -> bytearray:
    return bytearray(size)


def _omitted_clause(maps: List[dict]) -> str:
    """The clause EA-17e adds to a refusal when the only thing in the way is samples a component left out on purpose, or ``""``: at least one gap, every
    gap of every map ``omitted``, no channel gap, and every channel's valid lengths adding up to its map minus its gaps (no invalid stretch)."""
    gaps = [g for m in maps for g in m.get("gaps", [])]
    if not gaps or any((g.get("cause") or {}).get("kind") != "omitted" for g in gaps):
        return ""
    for m in maps:
        valid = m.get("valid", [])
        if m.get("channel_gaps") or len(valid) != int(m["channels"]):
            return ""
        samples = m["end"]["ticks"] - m["first"]["ticks"] - sum(g["len"] for g in m.get("gaps", []))
        if any(sum(v["len"] for v in segments) != samples for segments in valid):
            return ""
    return " (every gap is Omitted: samples a component left out on purpose)"


def _hides(artifact: dict) -> Optional[str]:
    """Why one array would hide something of ``artifact`` (EA-17), or ``None`` when it is one whole capture: the one
    judgement of ``Rx.result``, ``samples``, ``RunResult.capture`` and, before ``read``, of each of them. Each reason carries ``_omitted_clause``."""
    maps = artifact.get("continuity", [])
    omitted = _omitted_clause(maps)
    if artifact.get("partial"):
        return "is partial (cut short by a Stop, a cancel or the Run's end)" + omitted
    if len({int(m["channels"]) for m in maps}) != 1:
        return "does not have one channel count" + omitted
    domains = {json.dumps(m["domain"], sort_keys=True) for m in maps}
    if len(domains) != 1:
        return f"spans {len(domains)} SampleClocks" + omitted
    broken = any(
        m.get("gaps") or m.get("channel_gaps")
        or len(m.get("valid", [])) != int(m["channels"])
        or any(
            len(segments) != 1
            or segments[0]["start"] != m["first"]
            or segments[0]["len"] != m["end"]["ticks"] - m["first"]["ticks"]
            for segments in m.get("valid", [])
        )
        for m in maps
    )
    return "has a gap or an invalid stretch" + omitted if broken else None


def _bytes_per_sample(port: str) -> int:
    """The bytes per sample of a feed from receive port ``port``: the sc16 view is 4, any other is the cf32 view's 8 (EA-17, RM-2)."""
    return SC16_BYTES if port.endswith("_sc16") else CF32_BYTES


def _port_contract(graph: Optional[dict], port: Optional[dict]) -> Optional[str]:
    """The contract ``graph`` gives the component port ``port`` (``{component, port}``), or ``None`` when it names no such port (a radio's, say)."""
    port = port or {}
    descriptor = ((graph or {}).get("components") or {}).get(port.get("component")) or {}
    return next((p.get("contract") for p in descriptor.get("ports", []) if p.get("name") == port.get("port")), None)


def _width(artifact: dict) -> int:
    """The bytes per sample of ``artifact``, by the contract it states and nothing else (EA-17); ``Error`` when it states none this package decodes."""
    contract = artifact.get("contract")
    if contract not in _WIDTHS:
        stated = "no contract" if contract is None else f"the contract {contract}"
        raise Error(f"EA-17: {artifact.get('id')} states {stated}, not ezsdr.stream.cf32 or ezsdr.stream.sc16, so its samples are not decoded; read its bytes with read()")
    return _WIDTHS[contract]


def _identity(artifact: dict) -> Tuple[Any, Any, Any, str]:
    """What makes an artifact the one a Run wrote: its id, uri, hash and continuity. Two Sessions can write the same id and uri, and even the same bytes (silence),
    with another continuity (EA-17)."""
    # shortcut: relies on every capture being hashed; give an unhashed one (RS-44) another distinction when a recorder can make it.
    return artifact.get("id"), artifact.get("uri"), artifact.get("hash"), json.dumps(artifact.get("continuity"), sort_keys=True)


def _decode(buffer: Any, offset: int, n: int, channels: int, bps: int, into: Optional[np.ndarray] = None) -> np.ndarray:
    """``n`` samples of ``channels`` channels from byte ``offset`` of ``buffer`` as ``(n, channels)`` complex64: the cf32 view as it is (a view of
    ``buffer``), the sc16 view as ``D`` of its codes, computed in float32 as UHD does (EA-17, RM-2). With ``into`` (a ``(n, channels)`` array) the
    samples are written there and it is returned; the sc16 view needs it (the array is allocated before ``read``, EA-16)."""
    if bps == CF32_BYTES:
        flat = np.frombuffer(buffer, dtype="<c8", count=n * channels, offset=offset).reshape(n, channels)
        if into is None:
            return flat
        np.copyto(into, flat)
        return into
    iq = np.frombuffer(buffer, dtype="<i2", count=2 * n * channels, offset=offset).reshape(n, channels, 2)
    np.multiply(iq[..., 0], SC16_STEP, out=into.real, dtype=np.float32)
    np.multiply(iq[..., 1], SC16_STEP, out=into.imag, dtype=np.float32)
    return into


def _counted(k: int, noun: str) -> str:
    """``1 chunk`` or ``k chunks``, as the server writes its counts (EA-5a)."""
    return f"{k} {noun}" if k == 1 else f"{k} {noun}s"


def _whole_capture(artifact: dict, reader: str = "sdr.pieces(e.artifact)") -> None:
    """Raises ``CaptureGap`` unless ``artifact`` is one whole capture (EA-17); ``reader`` is the call of the reader that owns the artifact, which its text names."""
    reason = _hides(artifact)
    if reason is not None:
        raise CaptureGap(
            f"EA-17: {artifact['id']} {reason}: one array would hide it; {reader} returns its pieces (once, for a capture in memory)",
            artifact,
        )


def _accounted(artifact: dict) -> Tuple[int, int]:
    """The channel count and the samples per channel of the one map of a whole capture."""
    m = artifact["continuity"][0]
    return int(m["channels"]), m["end"]["ticks"] - m["first"]["ticks"]


def _check_length(artifact: dict, accounted: int, have: int, bps: int) -> None:
    """``Error`` when the bytes (``have``) are not those the continuity accounts for at ``bps`` bytes a sample (EA-17)."""
    if have != accounted:
        raise Error(f"EA-17: {artifact['id']}: its continuity accounts for {accounted} bytes of {'sc16' if bps == SC16_BYTES else 'cf32'}, there are {have}")


def samples(data: bytes, artifact: dict, _out: Optional[np.ndarray] = None, *, sc16: Optional[bool] = None) -> np.ndarray:
    """A capture artifact's bytes as ``complex64``: ``(channels, n)``, one channel included, with the channel count its continuity records (EA-17). The bytes are read by the artifact's ``contract``
    (``ezsdr.stream.cf32``, or ``ezsdr.stream.sc16`` as the cf32 view's values by ``D``); ``sc16`` says how the input bytes are
    to be read, not what comes back (always ``complex64``). It is for an artifact document
    without one, read as cf32 unless ``sc16=True``, and an ``sc16`` that contradicts the contract is ``Error``. The bytes must be
    as long as the continuity accounts for, or ``Error``. ``CaptureGap`` when ``artifact`` is not one
    whole capture. ``_out`` is the ``(channels, n)`` array ``Session`` allocated before it read (EA-16): always for sc16, and for more than one channel of cf32."""
    if artifact.get("contract") is not None:
        _width(artifact)  # a contract nobody decodes is Error here, not a CaptureGap that points at `pieces`
    _whole_capture(artifact, "sdr.pieces(e.artifact) (result.pieces(e.artifact) for a result's)")
    channels, n = _accounted(artifact)
    contract = artifact.get("contract")
    if contract is None:
        bps = SC16_BYTES if sc16 else CF32_BYTES
    else:
        bps = _width(artifact)
        if sc16 is not None and bool(sc16) != (bps == SC16_BYTES):
            raise Error(f"EA-17: {artifact['id']}: sc16={bool(sc16)} contradicts its contract {contract}")
    _check_length(artifact, n * channels * bps, len(data), bps)
    if channels != 1 or bps == SC16_BYTES:
        out = np.empty((channels, n), dtype=np.complex64) if _out is None else _out
        _decode(data, 0, n, channels, bps, into=out.T)
        return out
    # One channel of cf32 is a view of ``data`` when ``data`` is writable (a ``bytearray``, as ``result`` reads into): no copy (EA-17).
    row = _decode(data, 0, n, 1, bps).T
    return row if row.flags.writeable else row.copy()


def _runs(artifact: dict, bps: int) -> List[Tuple[dict, int, int, int, int]]:
    """The runs of ``artifact`` without a gap, in the order of its bytes, as ``(map, begin, end, offset, channels)``:
    ticks ``[begin, end)`` of the map's SampleClock, held from byte ``offset``, ``bps`` bytes to a sample (EA-17, HD-15: a gap's samples are not in the
    file, so a run starts at the map's first tick and after each gap, and an empty run is no run)."""
    runs, offset = [], 0
    for m in artifact.get("continuity", []):
        channels, begin, end = int(m["channels"]), m["first"]["ticks"], m["end"]["ticks"]
        for gap in sorted(m.get("gaps", []), key=lambda g: g["start"]["ticks"]) + [None]:
            stop = end if gap is None else gap["start"]["ticks"]
            if stop > begin:
                runs.append((m, begin, stop, offset, channels))
                offset += (stop - begin) * channels * bps
            if gap is not None:
                begin = gap["start"]["ticks"] + gap["len"]
    return runs


class _Validity:
    """The valid stretches of one channel of a map, walked once from the first run to the last (the runs of a map are in order)."""

    def __init__(self, m: dict, channel: int):
        valid = m.get("valid", [])
        self._stretches = sorted((v["start"]["ticks"], v["start"]["ticks"] + v["len"]) for v in (valid[channel] if channel < len(valid) else []))
        self._next = 0

    def invalid(self, begin: int, end: int) -> List[Tuple[int, int]]:
        """The stretches of ticks ``[begin, end)`` the valid ones do not cover, as numbers in the run (each call is for a later run than the last)."""
        stretches = self._stretches
        while self._next < len(stretches) and stretches[self._next][1] <= begin:
            self._next += 1
        gaps, at, i = [], begin, self._next
        while i < len(stretches) and stretches[i][0] < end:
            first, last = stretches[i]
            if first > at:
                gaps.append((at - begin, first - begin))
            at = max(at, last)
            i += 1
        if at < end:
            gaps.append((at - begin, end - begin))
        return gaps


_PARAMS = {
    "frequency": "frequency_hz",
    "sample_rate": "sample_rate_hz",
    "gain": "gain_db",
    "antenna": "antenna",
    "stream": "stream",
}

# What a channel's frequency, gain and antenna accept (RM-21, EA-16): the type check is the client's, before sending.
_CHANNEL_VALUES = {"frequency": "frequency_hz", "gain": "gain_db", "antenna": "antenna"}

BENCH_RATE = "a stream's rate cannot change during a Run until a held-open streamer is confirmed on the bench (note 47)"
# Spellings people write for a name (EA-16).
_SPELLINGS = {
    "freq": "frequency", "frequency_hz": "frequency", "center_freq": "frequency", "center_frequency": "frequency",
    "gain_db": "gain", "ant": "antenna", "rate": "sample_rate", "samp_rate": "sample_rate", "sample_rate_hz": "sample_rate", "fs": "sample_rate",
}


class _Strict:
    """An assignment that would take no effect raises ``AttributeError`` (EA-16): once the object is built (``_built``), only a property
    with a setter and a name beginning ``_`` can be assigned."""

    def __setattr__(self, name: str, value: Any) -> None:
        if name.startswith("_") or "_built" not in self.__dict__ or getattr(getattr(type(self), name, None), "fset", None):
            object.__setattr__(self, name, value)
            return
        known = _SPELLINGS.get(name, name)
        hint = self._hint(known)
        raise AttributeError(f"EA-16: {type(self).__name__}.{name} cannot be assigned" + (f": {hint}" if hint else ""))

    def _hint(self, name: str) -> Optional[str]:
        """Where the thing called ``name`` is set."""
        if name in _CHANNEL_VALUES:
            return f"a channel's {name} is set on the channel, sdr.rx_channels[0].{name} (or tx_channels)"
        if name == "sample_rate":
            return f"{BENCH_RATE}; ask for it at connect: connect(rx={{0: ezsdr.Stream(..., sample_rate=...)}})"
        return None


def _value(name: str, value: Any) -> Any:
    """``value`` as the receive value ``name`` takes: a finite number for a frequency or a gain, a string for an
    antenna (EA-16); anything else raises ``Error`` before a request is sent."""
    return _text(value, name) if name == "antenna" else _finite(value, name)


def _param(name: str) -> property:
    suffix = _PARAMS[name]

    def get(self: Any) -> Any:
        return _effective(self._session, self._radio, self._key(suffix))

    def set_(self: Any, value: Any) -> None:
        # RM-21: one UpdateParameter; the Provider takes it on a stopped stream and refuses it otherwise (a streaming receive stream, a booked or playing transmit one).
        self._session.set(self._radio, self._key(suffix), _value(name, value))

    return property(
        get,
        set_ if name in _CHANNEL_VALUES else None,
        doc="The value the next start or burst uses, not a measurement of the radio. A receive channel's frequency, "
        "gain and antenna can be set on a stopped stream (``connect()`` leaves it running: ``stop()`` it first) or "
        "while only finite segments run or wait, and then apply from the next ``start()``. A refused value "
        "raises ``Rejected`` and the earlier one stays. A transmit channel's can be set while no burst of its stream "
        "is booked or plays, and apply from the next burst. The rest is set at connect.",
    )


def _effective(session: "Session", radio: str, key: str) -> Any:
    try:
        return session.effective[radio][key]
    except KeyError as error:
        raise Error(f"EA-16: {radio} has no key {key}") from error


def _indices(effective: Dict[str, Any], direction: str, segment: str, leaf: str) -> List[int]:
    prefix = f"radio.{direction}.{segment}"
    numbers = set()
    for key in effective:
        stem, _, suffix = key.rpartition(".")
        number = stem[len(prefix):] if suffix == leaf and stem.startswith(prefix) else ""
        if number.isascii() and number.isdecimal():
            numbers.add(int(number))
    return sorted(numbers)


class _Channel(_Strict):
    def _hint(self, name: str) -> Optional[str]:
        if name in _CHANNEL_VALUES:
            return f"use .{name}"
        if name == "sample_rate":
            return f"the rate is the stream's and is fixed at connect: connect({self._direction}={{0: ezsdr.Stream(..., sample_rate=...)}})"
        if name == "stream":
            return f"a channel's stream is fixed at connect: connect({self._direction}={{stream: channels}})"
        return None

    def __init__(self, session: "Session", radio: str, direction: str, number: int):
        self._session = session
        self._radio = radio
        self._direction = direction
        self._number = number
        self._built = True

    def _key(self, suffix: str) -> str:
        return f"radio.{self._direction}.c{self._number}.{suffix}"

    frequency = _param("frequency")
    gain = _param("gain")
    antenna = _param("antenna")
    stream = _param("stream")


class _Stream(_Strict):
    def _hint(self, name: str) -> Optional[str]:
        call = "start" if self._direction == "rx" else "repeat"
        if name in _CHANNEL_VALUES:
            return f"a stream has no {name}; set it on a channel, radio.{self._direction}_channels[0].{name}, or give {call}({name}={{0: ...}})"
        if name == "sample_rate":
            return f"{BENCH_RATE}; ask for it at connect: connect({self._direction}={{0: ezsdr.Stream(..., sample_rate=...)}})"
        if name == "channels":
            return f"a stream's channels are fixed at connect: connect({self._direction}={{stream: channels}})"
        return None

    def __init__(self, session: "Session", radio: str, direction: str, number: int):
        self._session = session
        self._radio = radio
        self._direction = direction
        self._number = number
        self._built = True

    def _key(self, suffix: str) -> str:
        return f"radio.{self._direction}.s{self._number}.{suffix}"

    sample_rate = _param("sample_rate")

    def _sample_clocks(self, listed: List[dict]) -> List[dict]:
        """This stream's SampleClocks among those a ``status`` listed, oldest first."""
        path = f"{self._radio}/{self._direction}/s{self._number}"
        return [c for c in listed if (c.get("stream") or {}).get("path") == path]

    def _submit_after(self, values: List[Tuple[str, Any]], action: dict, waveform: Optional[bytes], wait: bool, length: Fraction = Fraction(0)) -> Tuple[dict, Optional[dict]]:
        """Sends ``values``, then the start ``action``, which asks what becomes of it (RM-44). Returns the entry and, when the call or the ``aligned`` block it is in
        waits, the start for ``Session._await_start``; ``length`` is the seconds its effect lasts past the first sample. Until the start is booked a failure changes
        nothing: the values already taken are set back (EA-16). Once it is, they stay."""
        # shortcut: a component's update of the same key in between is overwritten by the set-back; an atomic request of the server would end that.
        session = self._session
        wait = wait and (session._aligned is None or session._block is not None)
        action["params"]["radio.report_start"] = True
        before = session.effective[self._radio] if values else {}
        sent: List[str] = []

        def set_back() -> None:
            told = session._ended_raised, set(session._raised)
            for key in reversed(sent):
                if key in before:
                    with suppress(Error):  # the first failure is the one to raise
                        session._set(self._radio, key, before[key])
            session._ended_raised, session._raised = told  # what is swallowed here was not raised to the caller: it stays to be told

        try:
            coerced: List[dict] = []
            for key, value in values:
                coerced += session._set(self._radio, key, value)["outcome"].get("coercions", [])
                sent.append(key)
            for warning in _coercion_warnings(self._radio, coerced, session._policies):
                _warn(warning)  # promoted, it sets the values back and nothing starts
            since = session._seen
            entry, refused = session._submit(action, waveform)
            if self._direction == "rx":
                entry = StartEntry(entry, session.run_id)  # also the one a `Rejected` carries
            _admitted(entry)
        except RunEnded:
            raise
        except Exception:  # a refusal, or an `at` the server cannot read
            set_back()
            raise
        session._starts[entry["outcome"]["dispatched"][0]] = (session._stream_call(self._radio, self._direction, self._number), self._direction)
        if not (wait or refused):
            return entry, None

        def due(answer: dict, refusal: Optional[dict]) -> Optional[int]:
            """The root tick at which the call has had its effect, or ``None`` when there is nothing to wait for; raises for a start that failed."""
            outcome, at = answer["payload"]["outcome"], answer["payload"].get("at")
            if outcome == "refused":
                set_back()
            if outcome not in ("started", "planned"):
                raise self._not_started(entry, answer, refusal)
            if at is None:
                return None
            if outcome == "planned":  # a finite segment: the next line can still ask for its first sample
                lead = Fraction(session._envelopes[self._radio]["timing"]["min_timed_command_lead_ns"], 10**9)
                first, asked = at["ticks"], action["at"]
                # A segment begins on a lattice step of root ticks (RM-25): the next line can still name an instant asked less than one before it (EA-17j).
                t = None if asked is None else _placed(asked, session._root, session._clock)
                if t is not None and first > t:
                    # The step as the radio registered it, never from the rate's decimal. A receive Replay radio lists no clock before its first segment: its lead is longer than a step.
                    clocks = self._sample_clocks(session._clocks) or self._sample_clocks(session._status()["sample_clocks"])
                    if first - t < max((c["root_ticks_per_tick"]["num"] for c in clocks), default=0):
                        first = t
                return math.floor(first - lead * session._rate)
            return at["ticks"] + math.ceil((length + SETTLE) * session._rate)

        start = {"action": entry["outcome"]["dispatched"][0], "since": since, "refusal": next(iter(refused), None), "answer": None, "due": due}
        if refused:  # the answer follows the refusal: it tells whether the values stay
            next(session._answers([start]))
            if start["answer"]["payload"]["outcome"] == "refused":
                due(start["answer"], start["refusal"])
        return entry, start if wait else None

    def _not_started(self, entry: dict, answer: dict, refusal: Optional[dict]) -> Rejected:
        """The ``Rejected`` of a start whose answer says it did not start, or that nobody knows whether it did."""
        self._session._raised.update(entry["outcome"]["dispatched"])
        self._session._starts.update(dict.fromkeys(entry["outcome"]["dispatched"]))  # its answer is told by this exception
        outcome = answer["payload"]["outcome"]
        call = self._session._stream_call(self._radio, self._direction, self._number)
        refused = Rejected(entry, refusal or answer)
        if outcome == "refused" and refusal is None:
            refused.args = ("the radio refused this start",)
        elif outcome == "not_started" and refusal is None:
            refused.args = (f"a stop reached {call} before its first sample: this call started nothing",)
        elif outcome == "not_started" and self._direction == "rx":
            refused.args = (f"{refused}; call {call}.stop() before the next {call}.start()",)
        elif outcome not in ("refused", "not_started"):  # `uncertain`, or an outcome of a later version (RM-44)
            text = _in_doubt(call, self._direction)
            if refusal is None:
                refused.args = (text,)
            else:
                _plain_first(refused, text)
        return refused

    def _channel_values(self, given: Mapping[str, Optional[Mapping[Any, Any]]]) -> List[Tuple[str, Any]]:
        """The ``(key, value)`` pairs to send, in sending order, each checked (EA-16)."""
        channels = getattr(self._session.radio(self._radio), f"{self._direction}_channels")
        members = set(self.channels)
        pairs: List[Tuple[str, Any]] = []
        for name, leaf in _CHANNEL_VALUES.items():
            chosen = given[name]
            if chosen is None:
                continue
            if not isinstance(chosen, Mapping):
                raise Error(f"EA-16: {name} is a dict keyed by channel, not {type(chosen).__name__}")
            numbered: Dict[int, Any] = {}
            for key, value in chosen.items():
                if isinstance(key, bool) or not isinstance(key, (int, str)) or (isinstance(key, int) and key < 0):
                    raise Error(f"EA-16: a channel is a number or a name, not {key!r}")
                try:
                    number = channels[key]._number
                except (KeyError, IndexError) as error:
                    raise Error(f"EA-16: {self._direction} has no channel {key!r}") from error
                if number not in members:
                    raise Error(f"EA-16: {self._direction} channel {number} is not in stream s{self._number}, whose channels are {sorted(members)}")
                if number in numbered:
                    raise Error(f"EA-16: channel {number} is given twice in {name}")
                numbered[number] = _value(name, value)
            pairs.extend((f"radio.{self._direction}.c{number}.{leaf}", numbered[number]) for number in sorted(numbered))
        return pairs

    def _need_channels(self) -> None:
        if not self.channels:
            raise Error(f"EA-16: {self._direction} stream s{self._number} holds no channel; give connect({self._direction}=...) the channels it uses")

    def _members(self, radio_effective: Dict[str, Any]) -> List[int]:
        return [number for number in _indices(radio_effective, self._direction, "c", "stream")
                if radio_effective[f"radio.{self._direction}.c{number}.stream"] == self._number]

    @property
    def channels(self) -> List[int]:
        return self._members(self._session.effective[self._radio])

    def stop(self, start: dict = _RUNNING) -> dict:
        """Submits ``Stop`` for this receive stream and returns at once: it ends the segment that runs and
        cancels none that is booked: segments queued with ``start(samples=...)`` and a
        ``start(at=...)`` still to come begin all the same, those queued without ``at`` sooner (KL-66). With nothing booked the stream
        stays stopped, through every parameter change, until ``start()`` (RM-21; EA-16).

        ``stop(b)``, with what one ``start()`` returned (or the ``entry`` of the ``Rejected`` it raised), ends that start alone (RM-46): not begun, it receives nothing; running, it
        ends here; with ``samples`` or without. The others keep their instants, so a queue made without ``at`` has a hole where ``b`` was::

            b = sdr.rx.start(t, samples=n, gain={0: 30}, wait=False)
            rb = sdr.rx.request(n, at=t)
            c = sdr.rx.start(u, samples=n, wait=False)
            rc = sdr.rx.request(n, at=u)
            sdr.rx.stop(b)
            sdr.rx.cancel(rb)      # after the stop, before c begins

        ``rb`` left there would record ``c``: made with ``at`` it then raises ``CaptureGap``, made without it says nothing. Without ``at``, ``rc`` can also begin with the last samples
        of a ``b`` that was running. The gain stays 30, for ``c`` and for later starts, until ``gain`` is given again. No new ``start()`` begins before the instant ``b`` had, and one
        without ``at`` warns when it has to wait for it (KL-75).
        ``Rejected`` when ``b`` reached its scheduled end; its ``capture`` tells whether every sample came. Otherwise nothing is said, also when ``b`` was stopped before, and the return does not tell
        whether ``b`` had begun. A start without ``samples`` that the
        radio booked and could not begin leaves the stream on: a plain ``stop()`` after its instant ends that."""
        # shortcut: a Stop does not shorten the receive Replay readout the client booked; it only makes a capture that will never fill wait longer.
        session, target = self._session, Target.resource(self._radio, f"{self._direction}/s{self._number}")
        if start is _RUNNING:
            return session.stop(target)
        session._refuse_timeless("stop")
        if not isinstance(start, StartEntry):
            raise Error(f"stop() takes nothing, or the entry a start() of this stream returned (that object, not a copy), not {type(start).__name__} (RM-46)")
        if start._run != session.run_id:
            raise Error("this start() was made in another Session: stop it there (RM-46)")
        theirs, action = start["action"]["target"], next(iter(start["outcome"].get("dispatched", ())), None)
        if theirs != target:
            raise Error(f"this start() is of another receive stream: {session._stream_call(theirs['resource'], 'rx', int(theirs['path'][4:]))}.stop(...) ends it (RM-46)")
        if action is None:
            raise Error("this start() was refused and booked nothing: there is nothing to stop (RM-46)")
        params, since = {"radio.rx.start_action": action, "radio.report_start": True}, session._seen
        entry = session._checked(*session._submit({"kind": "vocabulary", "ns": "radio", "verb": "stop_rx", "target": target, "at": None, "params": params}))
        # The radio has answered inside the `submit` (KC-21a), so nothing is waited for. Only it knows where the start stood, for `_tell_held`; no instant when nothing of it was left: what an earlier stop was told stays.
        ours = entry["outcome"]["dispatched"][0]
        answers = [e["payload"] for e in session.events(since) if e["kind"] == START_RESULT and e["payload"]["action"] == ours]
        said = [answer["outcome"] for answer in answers]
        if said != ["planned"]:
            raise Error(f"the stop was sent, but the radio answered {' and '.join(said) or 'nothing'}, not planned once: it is not known whether it ended this start (RM-46)")
        at = answers[0].get("at")
        if at is not None:
            session._stopped.setdefault((self._radio, self._number), {})[action] = at["ticks"]
        return entry


class CaptureRequest(_Strict):
    """A capture request the recorder has been sent and not yet answered (EA-17):
    ``Rx.request`` makes one, ``Rx.result`` waits for its samples. The recorder's answer
    names the Action it answers, one of the entry's ``dispatched`` ids (HD-16). It belongs to the Session that made it, and a timeout or ``cancel`` ends it (EA-17)."""

    def __init__(self, recorder: str, n: int, start: int, entry: dict, session: Optional["Session"] = None, at: Optional[dict] = None):
        self.recorder = recorder
        self.n = n
        self.entry = entry
        self._start = start
        self._session = session
        self._at = at  # the instant asked for, which `result` judges the capture's start against (EA-17)
        # How it was cancelled, once it was (EA-17): the handle is not used again.
        self._ended: Optional[str] = None
        self._built = True


class Rx(_Stream):
    """A radio's receive stream. ``connect`` starts it when it has a recorder (a receive Replay radio records only with ``start(samples=...)``); a channel's
    frequency, gain or antenna does not change while it is streaming: ``stop()``, then ``start(gain={0: 10})``."""

    def __init__(self, session: "Session", radio: str, number: int = 0):
        super().__init__(session, radio, "rx", number)

    def start(
        self,
        at: Optional[dict] = None,
        *,
        wait: bool = True,
        samples: Any = None,
        frequency: Optional[Mapping[Any, Any]] = None,
        gain: Optional[Mapping[Any, Any]] = None,
        antenna: Optional[Mapping[Any, Any]] = None,
    ) -> dict:
        """Starts this receive stream with ``at``, a ``TimePoint`` as ``capture`` takes — without one, the
        start takes effect as soon as the radio can — and returns the ``start_rx`` entry, which ``stop`` takes. ``samples``, when given, is an int from 1 to 2**63 - 1 (a numpy integer is
        one, a bool is not) sent as ``radio.rx.samples``: the finite segment begins at ``at`` or, behind
        another one, as soon after it as the radio can, and ends by itself after that many samples. A further
        ``start`` is accepted while finite segments run or wait, without a ``stop()``, and is queued. On a receive Replay radio nothing is recorded until such a ``start``,
        and the recorded samples come after the record has been read out. ``frequency``, ``gain`` and
        ``antenna`` are dicts keyed by logical channel (a number, or a name its profile's selector gives):
        each value is sent as one ``UpdateParameter`` (all frequencies, then all gains, then all antennas,
        each by ascending channel number) before ``start_rx``, so that the new segment begins with them
        (RM-21). Everything is checked before the first request: a channel outside this stream, a value of the
        wrong type and a wrong ``samples`` raise ``Error`` with nothing
        sent; a value outside the radio's range is found only when it is sent. The call stops at its first
        ``Rejected`` (refused on admission, or by the radio, as a streaming stream does: ``event`` is then set), and
        the values already taken are set back, so a refused call changes none. A start that was booked and then failed (``Rejected`` too) keeps the values,
        and may leave the stream streaming until ``stop()``. A value taken while finite segments
        run or wait is for this start and later ones; segments already started or queued keep theirs. A receive stream ``stop()`` ended runs again from then,
        on a new SampleClock that begins the radio's start lead later; a start on a streaming stream (one whose segment
        without ``samples`` runs or is booked) is ``Rejected``, and so are values for it, until a ``stop()`` at
        or after that start's instant (KL-66), or a ``stop(b)`` of it. Calls act in the order of their instants, those of one instant
        in the order made (RM-12, RM-21; EA-16).

        The call returns when the stream receives, also with a later ``at``. With ``samples`` it returns a few milliseconds before the first of them (on a
        radio that needs no lead, at it), so that the next line can still capture all of them; then the stream stops by itself. A stream that nothing reads receives
        nothing, and the call returns at once. ``wait=False``, or a call inside ``aligned``, only books the start. An ``at`` that has passed raises ``Error`` with
        nothing sent."""
        _is_bool(wait)
        if samples is not None:
            samples = _samples(samples)
        at = at if at is not None else self._session._aligned
        self._session._refuse_passed(at)  # before the values' own requests (EA-17j)
        values = self._channel_values({"frequency": frequency, "gain": gain, "antenna": antenna})
        action = {
            "kind": "vocabulary",
            "ns": "radio",
            "verb": "start_rx",
            "target": Target.resource(self._radio, f"rx/s{self._number}"),
            "at": at,
            "params": {} if samples is None else {"radio.rx.samples": samples},
        }
        try:
            entry, start = self._submit_after(values, action, None, wait)
        except Rejected as refused:
            if refused.event is not None and "has a start without radio.rx.samples" in str(refused.event["payload"].get("reason")):
                call = self._session._stream_call(self._radio, "rx", self._number)
                _plain_first(refused, f"the receive stream is streaming (connect() starts it) or has a start without samples booked (stop(b) ends that, with the b its start() returned), and takes no new start: once it runs, {call}.stop(), then {call}.start(...)")
            raise
        if samples is not None:
            self._session._book_receive_segment(self, samples, entry["action"].get("at") or entry["outcome"]["at"])
        if at is None:
            self._tell_held(entry["outcome"]["dispatched"][0])  # one with an instant is told by the radio (RM-25)
        if start:
            self._session._await_start(start)
        return entry

    def _tell_held(self, ours: int) -> None:
        """Warns that the start ``ours``, just taken without an instant, has to wait for the one of a start ``stop`` ended (KL-75). Where another was booked behind that one, it waits for the other."""
        session, stopped = self._session, self._session._stopped.get((self._radio, self._number), {})
        held = max(stopped.values(), default=0)
        if held <= session._now["ticks"]:
            return
        call = session._stream_call(self._radio, "rx", self._number)
        if max([*stopped, *(action for action, of in session._starts.items() if of == (call, "rx") and action != ours)]) in stopped:
            at = float((held - session._start["ticks"]) / session._rate)
            _warn(EzsdrWarning(f"this {call}.start() begins only after {at:.6f} s: a start that {call}.stop(...) ended was to begin then, and no new one begins before it (KL-75)"))

    def next_at(self, start: dict, period: int, ahead: Any = 0.05) -> Instant:
        """The first instant ``start`` plus a whole number of ``period`` receive samples that
        is at least ``ahead`` seconds after the Run's current instant, as a ``TimePoint`` on
        the primary root — where a capture of a waveform repeated from ``start`` begins at its
        first sample again (v3's ``alignSize``; EA-16). The tick is the sample's instant rounded
        down, since the recorder starts at a tick's sample rounded up; with more than one sample
        per root tick a sample no tick selects raises ``Error``. At a rate whose samples miss the
        root ticks, a drop that ends just before the sample can make ``capture`` raise ``CaptureGap``
        with every sample there: read ``pieces``, or ask again. It counts on the receive SampleClock
        in force, so it is exact at any rate; ``start`` may lie before that clock began (a ``stop()`` and
        ``start()`` of the receive stream since). A stopped stream raises ``Error``."""
        period = _samples(period, "next_at's period")
        if start.get("domain") != self._session._root:
            raise Error("EA-16: next_at needs a start on the primary root, as after() names")
        ahead = self._session._duration(ahead)["ticks"]
        status = self._session._status()
        path = f"{self._radio}/rx/s{self._number}"
        clocks = self._sample_clocks(status["sample_clocks"])
        if not clocks:
            raise Error(f"EA-16: {path} has no SampleClock yet")
        clock = clocks[-1]
        origin = clock["origin"]["ticks"]
        if clock["ended_at"] is not None:
            raise Error(f"EA-16: {path} is stopped, so it has no sample ahead: start() makes it receive again")
        per = Fraction(clock["root_ticks_per_tick"]["num"], clock["root_ticks_per_tick"]["den"])
        first = math.ceil((start["ticks"] - origin) / per)
        earliest = math.ceil((status["now"]["ticks"] + ahead - origin) / per)
        index = first + max(0, math.ceil(Fraction(earliest - first, period))) * period
        ticks = math.floor(index * per)
        if math.ceil(ticks / per) != index:  # per < 1 only
            raise Error(f"EA-16: {path} has more than one sample per root tick, and no tick names sample {index}")
        return self._session._instant({"domain": start["domain"], "ticks": origin + ticks})

    def _output(self) -> "Output":
        return Output(self._session, self._session._recorder(self._radio, self._number), self)

    def capture(self, n: int, at: Optional[dict] = None, timeout: Optional[float] = None, *, keep: bool = False) -> np.ndarray:
        """Captures ``n`` samples from this stream's recorder and returns them (EA-17).
        ``at`` is a ``TimePoint``; ``timeout`` is in seconds of Run time. An ``at`` that has passed raises ``Error`` with nothing sent, except where the samples
        can still come (a receive Replay radio; a component's ``Output``). The capture is held in the Session's
        memory and read once (``keep=False``); ``keep=True`` writes it to a file instead, which can be read again.
        A request that is not answered within ``timeout`` is cancelled and ``CaptureTimeout`` raised (``result`` says what it carries);
        on a stream ``stop()`` ended, that is what happens.
        An exception that ends the call while it waits (``KeyboardInterrupt`` included) ends the Session, as
        ``close`` says."""
        return self._output().capture(n, at, timeout, keep=keep)

    def request(self, n: int, at: Optional[dict] = None, *, keep: bool = False) -> CaptureRequest:
        """Asks the recorder for ``n`` samples and returns at once (EA-17); an ``at`` that has passed raises ``Error``, as ``capture``'s. Requests are
        served one after another, each from the end of the one before it (HD-10), so
        requests made before the earlier ones are answered capture contiguous samples (with ``at``, one that starts later than it asked raises ``CaptureGap`` at ``result``).
        Held in the Session's memory unless ``keep=True`` (a file); a capture that alone is more than the Session's
        ``capture_memory`` raises ``Error`` before anything is sent."""
        return self._output().request(n, at, keep=keep)

    def result(self, handle: CaptureRequest, timeout: Optional[float] = None) -> np.ndarray:
        """Waits, in Run time, for ``handle``'s capture and returns its samples (EA-17);
        ``timeout`` defaults to ``(n + 2000) / rate + 1`` seconds (a radio delivers in blocks), counted from the request's ``at`` when that is still ahead, on a host radio, and on a receive Replay radio to
        one second past the end of the readout of what ``start(samples=...)`` has booked on this stream, and at
        least ``n / rate`` plus the readout of ``n`` samples plus 1, counted alike (EA-17h). It does not know a start this client did not
        book, nor an ``at`` on another clock than ``sdr.now``'s: give ``timeout`` then. A request not answered within it is cancelled and
        ``CaptureTimeout`` raised: its ``artifact`` is ``None`` when the request had not started and what it had recorded (``partial``) when it had, and ``handle`` is no longer
        usable (``Error``); to wait on, ``wait_for`` the capture's event instead. A capture that filled while it was being cancelled is returned.
        A capture whose first sample is later than the request's ``at`` raises ``CaptureGap``; ``sdr.pieces(e.artifact)`` returns what it holds. An exception that
        ends the call while it waits (``KeyboardInterrupt`` included) ends the Session, as ``close`` says."""
        return self._output().result(handle, timeout)

    def pieces(self, handle: CaptureRequest, timeout: Optional[float] = None) -> List[Piece]:
        """Waits as ``result`` does and returns what the capture holds as ``Piece`` s with their times (EA-17, EA-17g):
        one piece when it is whole, split at each gap. A timeout cancels the request and raises ``CaptureTimeout``,
        whose ``artifact`` holds what a request that had started recorded. A request the recorder refused is ``Rejected``. Where ``result`` would raise ``CaptureGap`` for a late start, this returns the pieces and warns."""
        return self._output().pieces(handle, timeout)

    def cancel(self, handle: CaptureRequest) -> Optional[dict]:
        """Withdraws ``handle``'s request at once, and no other: the next one takes the samples that follow (EA-17k). Returns what it had recorded, an artifact that
        ``sdr.pieces`` reads, or ``None`` when that is nothing: a request that had filled is returned whole. One cancelled before, or timed out, is left as it is."""
        return self._output().cancel(handle)


class Output(_Strict):
    """The captures of one output, a recorder (EA-17): ``request``, ``result``, ``capture``, ``pieces`` and ``cancel``; ``Rx``'s are this, for its stream's recorder. An output
    that is not a radio's receive stream has no rate to give a default timeout, so ``timeout`` is required for the calls that wait: ``Error`` before anything is sent."""

    def _hint(self, name: str) -> Optional[str]:
        return "an output has nothing to set; its stream and channels are sdr.rx and sdr.rx_channels" if name in _CHANNEL_VALUES or name == "sample_rate" else None

    def __init__(self, session: "Session", name: str, rx: Optional[Rx]):
        self._session = session
        self.name = name
        self._rx = rx
        self._built = True

    def _timeout(self, n: int, timeout: Optional[float], at: Optional[dict] = None) -> float:
        """``timeout``, or the default: what the capture takes from the later of now and ``at``, and a second (EA-17, EA-17h)."""
        if timeout is not None:
            return timeout
        if self._rx is None:
            raise Error(f"EA-17: output {self.name} is not a radio's receive stream, which has no rate to give a default timeout: pass timeout")
        replay = self._session._receive_replay(self._rx)
        owed = None if replay is None else self._session._owed.get((self._rx._radio, self._rx._number))
        on_root = at is not None and at["domain"] == self._session._root
        # Asked anew: an old instant would misjudge what is left of the wait.
        now = Fraction(int(self._session.now["ticks"])) if on_root or owed is not None else Fraction(0)
        ahead = max(Fraction(0), (at["ticks"] - now) / self._session._rate) if at is not None and on_root else Fraction(0)
        if replay is None:
            return (n + _RX_BLOCK) / float(self._rx.sample_rate) + 1.0 + float(ahead)
        terms, channels, rate = replay
        first = Fraction(int(n)) / rate + _readout_seconds(terms, int(n), channels) + 1 + ahead
        if owed is None:
            return float(first)
        return float(max(first, (owed - now) / self._session._rate + 1))

    def request(self, n: int, at: Optional[dict] = None, *, keep: bool = False) -> CaptureRequest:
        """Asks the recorder for ``n`` samples and returns at once, as ``Rx.request``."""
        n = _samples(n, "a capture's n", least=0)
        channels = None if self._rx is None else len(self._rx._members(self._session._connected_effective.get(self._rx._radio, {})))
        return self._session._request(self.name, channels, n, at, keep)

    def capture(self, n: int, at: Optional[dict] = None, timeout: Optional[float] = None, *, keep: bool = False) -> np.ndarray:
        """Requests ``n`` samples and returns them, as ``Rx.capture``."""
        self._session._refuse_inside_aligned("capture")
        n = _samples(n, "a capture's n", least=0)
        if timeout is not None:
            # Read before the request, which would otherwise be sent first (EA-16).
            self._session._duration(timeout)
        elif self._rx is None:
            self._timeout(n, timeout)  # the refusal, before anything is sent
        return self.result(self.request(n, at, keep=keep), timeout)

    def result(self, handle: CaptureRequest, timeout: Optional[float] = None) -> np.ndarray:
        """Waits for ``handle``'s capture and returns its samples, as ``Rx.result``."""
        self._session._refuse_inside_aligned("result")
        self._session._owns(handle, self.name)
        return self._session._result(handle, self._timeout(handle.n, timeout, handle._at))

    def pieces(self, handle: CaptureRequest, timeout: Optional[float] = None) -> List[Piece]:
        """Waits like ``result`` (``timeout``, the cancel, a dead handle) and returns what the capture holds as ``Piece`` s with their times (EA-17): one piece when it is whole, split
        at each gap. A timeout cancels the request and raises ``CaptureTimeout``, whose ``artifact`` holds what a request that had started recorded (``None`` otherwise).
        A request the recorder refused is ``Rejected``. Where ``result`` would raise ``CaptureGap`` for a late start, this returns the pieces and warns."""
        self._session._refuse_inside_aligned("pieces")
        self._session._owns(handle, self.name)
        return self._session._pieces_of(handle, self._timeout(handle.n, timeout, handle._at))

    def cancel(self, handle: CaptureRequest) -> Optional[dict]:
        """Withdraws ``handle``'s request, as ``Rx.cancel``."""
        self._session._refuse_timeless("cancel")
        self._session._owns(handle, self.name, ended=True)
        return None if handle._ended is not None else self._session._cancel(handle, handle._start, "was cancelled")[0]


class Tx(_Stream):
    """A radio's transmit stream. ``repeat`` plays until ``stop()``; ``switch`` replaces what plays (a transmit Replay radio refuses it); ``send`` transmits once. A channel's
    frequency, gain or antenna changes only while nothing is playing or booked."""

    def __init__(self, session: "Session", radio: str, number: int = 0):
        super().__init__(session, radio, "tx", number)

    def _check_channels(self, channels: int) -> None:
        assigned = len(self.channels)
        if not assigned:
            raise Error(f"EA-16: tx stream s{self._number} holds no channel; give connect(tx=...) the channels it uses")
        if assigned != channels:
            raise Error(f"EA-16: transmit stream s{self._number} has {assigned} channels, waveform has {channels}")

    def stop(self, *, wait: bool = True) -> dict:
        """Ends what this stream transmits and cancels what it has booked. The call returns when nothing sent before it is on the air any more, so that
        the next ``repeat`` or ``send``, or a new value, is taken. An idle stream takes as long. ``wait=False`` returns at once.
        One exception: a ``tx_replay`` radio whose port did not confirm the stop may still be transmitting; a warning then says so (KL-58)."""
        return self._session.stop(Target.resource(self._radio, f"tx/s{self._number}"), wait=wait)

    def send(self, x: Any, at: Optional[dict] = None, *, wait: bool = True, frequency: Any = None, gain: Any = None, antenna: Any = None) -> dict:
        """Transmits ``x`` once, at its exact length, and returns when its last sample is out. ``at``, the values and the refusals are as for ``repeat``: with an instant
        the first sample goes out at it or the call raises ``Rejected``; without one, at the first free place where ``x`` fits, which during a repeat there is none.
        ``Rejected`` means that nothing was sent, except when its text says that this is not known.
        ``wait=False``, or a call inside ``aligned``, only books it. A transmit Replay radio refuses ``send``. If something cuts the transmission short,
        the call still returns at its planned end, and a ``TransmitWarning`` tells a cut by the device."""
        return self._burst("send", x, at, wait, {"frequency": frequency, "gain": gain, "antenna": antenna})

    def repeat(self, x: Any, at: Optional[dict] = None, *, wait: bool = True, frequency: Any = None, gain: Any = None, antenna: Any = None) -> dict:
        """Transmits ``x`` repeatedly on this stream (EA-16). Its channel count must match
        this stream's membership: a 2-D array is ``(channels, n)``, and one signal is not copied to several channels.
        ``at`` is a ``TimePoint`` as ``capture`` takes, at which
        its first sample goes out — a whole second of a root whose epoch is ``pps`` is a PPS
        edge (UR-7, ``next_pps``); without one, ``aligned``'s instant inside its block, else
        the next instant the radio allows. ``frequency``, ``gain`` and ``antenna`` are dicts
        keyed by logical channel, sent as ``UpdateParameter``s before the burst (RM-21), as
        ``Rx.start`` does. A bad argument sends nothing. A second ``repeat`` on a playing stream is refused: ``switch`` replaces the waveform instead.

        ``Rejected`` means that nothing was sent, except when its text says that this is not known: then ``stop()`` before the next call. A refusal, of a value or
        of the burst, sets back the values this call had set. A burst that was booked and then failed keeps them.

        With an instant (``at``, or ``aligned``'s) the first sample goes out at it or the call raises ``Rejected`` (RM-14). A radio that takes the call and then finds
        the instant past (a USRP, when the host is late) starts at the next whole number of ``len(x)`` samples after it, told by a ``radio.TIME_ERROR``.

        The call returns when the first sample of ``x`` is out, also with a later ``at``; ``x`` repeats until ``stop()``. ``wait=False``, or a call inside
        ``aligned``, only books it."""
        return self._burst("start_repeat", x, at, wait, {"frequency": frequency, "gain": gain, "antenna": antenna})

    def _burst(self, verb: str, x: Any, at: Optional[dict], wait: bool, given: Mapping[str, Any]) -> dict:
        _is_bool(wait)
        channels, data = _cf32(x)
        self._check_channels(channels)
        _is_instant(at)
        values = self._channel_values(given)
        _clipping(data)
        at = at if at is not None else self._session._aligned
        action = {
            "kind": "vocabulary",
            "ns": "radio",
            "verb": verb,
            "target": Target.resource(self._radio, f"tx/s{self._number}"),
            "at": at,
            "params": {} if at is None else {"radio.tx.start": "on_time"},
        }
        length = Fraction(0)
        if verb == "send":
            rate = _seconds(self._session._connected_effective[self._radio][self._key("sample_rate_hz")])
            length = _front(len(data) // (8 * channels), rate) / rate
        try:
            entry, start = self._submit_after(values, action, data, wait, length)
        except Rejected as refused:
            reason = "" if refused.event is None else str(refused.event["payload"].get("reason"))
            call = self._session._stream_call(self._radio, "tx", self._number)
            if "transmits a repeat only" in reason:
                _plain_first(refused, f"this radio transmits from its memory (tx_replay), which can only repeat: use {call}.repeat(x) and {call}.stop(), or connect without tx_replay to send an exact length")
            if "overlaps an accepted booking" in reason:
                text = f"this transmit stream already has a transmission playing or booked: {call}.stop() ends a repeat"
                if verb == "start_repeat" and ((self._session._envelopes.get(self._radio) or {}).get("replay") or {}).get("tx") is None:  # a Replay radio refuses a switch
                    text += f", {call}.switch(x) replaces a playing repeat"
                _plain_first(refused, text)
            raise
        if start:
            self._session._await_start(start)
        return entry

    def switch(self, x: Any, *, wait: bool = True) -> dict:
        """Replaces the repeat playing on this stream with ``x`` (EA-16, RM-37): the new waveform starts at the
        next boundary of the playing repeat's period after the Provider's lead, and the old one stops there. ``x``
        must have this stream's channel count, and nothing else is sent: the stream keeps its values. Raises
        ``Rejected`` when the Provider refuses it at booking: no repeat plays on this stream (none, a stopped one, a
        finite burst), a switch is already pending, or the radio has not yet sent the repeat it would replace (a host
        or configure delay held its start back; retry once it sounds, KL-41). It is not refused while the radio has
        paused the repeat after a late drop or an underflow (UR-22): the new waveform then starts at the first safe
        boundary of the replaced repeat's period at or after the boundary the call would have had (of its own
        period from that boundary, for a switch that had already joined the radio's burst), and a
        ``radio.TIME_ERROR`` with ``outcome`` ``send_asap`` says how late it was. Past the Run's event bound
        (``wait_for``, KL-48) of ``radio.TIME_ERROR`` bodies of this stream, the switch's lateness is only counted
        in the Manifest's ``events.counters``. The outcome of a switch is one of
        ``applied``, ``cancelled`` or ``uncertain`` in the Manifest's ``switches`` section (read it from
        ``sdr.manifest``): ``uncertain`` means the send that carried the new waveform's first sample ended in an
        exception, so whether any of it was sent is unknown. The section keeps the first ``record_rows_per_kind``
        rows (RM-42, 1000 unless the radio binding's selector says more); past them only the counts remain, the
        ``tx_switches_applied``, ``tx_switches_cancelled`` and ``tx_switches_uncertain`` of the radio's ``stats``
        section, and ``close()`` warns once with ``RecordBoundWarning``.

        The call returns when the first sample of the new ``x`` is out; ``wait=False``, or a call inside ``aligned``, only books it. ``Rejected`` means that nothing
        of the new ``x`` was sent, except when its text says that this is not known: then ``stop()`` before the next call."""
        _is_bool(wait)
        channels, data = _cf32(x)
        self._check_channels(channels)
        _clipping(data)
        action = {
            "kind": "vocabulary",
            "ns": "radio",
            "verb": "start_repeat",
            "target": Target.resource(self._radio, f"tx/s{self._number}"),
            "at": self._session._aligned,
            "params": {"radio.tx.start": "switch"},
        }
        try:
            entry, start = self._submit_after([], action, data, wait)
        except Rejected as refused:
            if refused.event is not None and "needs a playing repeat" in str(refused.event["payload"].get("reason")):
                call = self._session._stream_call(self._radio, "tx", self._number)
                _plain_first(refused, f"{call}.switch(x) replaces a repeat that is playing, and none is, or another switch is still to come: {call}.repeat(x) starts one")
            raise
        if start:
            self._session._await_start(start)
        return entry


class _Streams(_Strict, list):
    """A radio's streams of one direction: ``streams[k]`` is stream ``k``, ``streams["main"]``
    the stream ``connect`` named ``"main"`` (EA-16)."""

    def __init__(self, streams: Iterable[Any], names: Mapping[str, int]):
        super().__init__(streams)
        self._names = dict(names)
        self._built = True

    def __getitem__(self, key: Any) -> Any:
        if isinstance(key, str):
            if key not in self._names:
                raise KeyError(f"no stream is named {key!r}; connect names {sorted(self._names)}")
            key = self._names[key]
        return super().__getitem__(key)


class _Channels(_Strict, list):
    """A radio's channels of one direction: ``channels[n]`` is channel ``n``, ``channels["loop-rx"]``
    the channel its BindingProfile selector names ``"loop-rx"`` (RM-28, EA-16)."""

    def __init__(self, channels: Iterable[Any], names: Mapping[str, int]):
        super().__init__(channels)
        self._names = dict(names)
        self._by_number = {channel._number: channel for channel in self}
        self._built = True

    def __getitem__(self, key: Any) -> Any:
        if isinstance(key, str):
            if key not in self._names:
                raise KeyError(f"no channel is named {key!r}; the selector names {sorted(self._names)}")
            return self._by_number[self._names[key]]
        return super().__getitem__(key)


def _radio_names(effective: Mapping[str, Mapping[str, Any]]) -> List[str]:
    return sorted(name for name, config in effective.items() if any(k.startswith("radio.") for k in config))


class Radio(_Strict):
    """A radio binding of the Session's profile."""

    def __init__(self, session: "Session", name: str):
        self.name = name
        fragments = session.effective
        if name not in fragments:
            raise KeyError(f"no radio is named {name!r}; the Session has {_radio_names(fragments)}")
        effective = fragments[name]
        names = session._stream_names.get(name, {})
        channel_names = session._channel_names.get(name, {})
        self.rx_channels = _Channels([_Channel(session, name, "rx", n) for n in _indices(effective, "rx", "c", "stream")], channel_names.get("rx", {}))
        self.tx_channels = _Channels([_Channel(session, name, "tx", n) for n in _indices(effective, "tx", "c", "stream")], channel_names.get("tx", {}))
        self.rx_streams = _Streams([Rx(session, name, k) for k in _indices(effective, "rx", "s", "sample_rate_hz")], names.get("rx", {}))
        self.tx_streams = _Streams([Tx(session, name, k) for k in _indices(effective, "tx", "s", "sample_rate_hz")], names.get("tx", {}))
        self._built = True

    def _first_stream(self, direction: str) -> Any:
        streams = self.rx_streams if direction == "rx" else self.tx_streams
        if not streams:
            raise Error(f"EA-16: radio {self.name} has no {direction} stream 0")
        if direction == "rx":
            streams[0]._need_channels()
        return streams[0]

    @property
    def rx(self) -> Rx:
        return self._first_stream("rx")

    @property
    def tx(self) -> Tx:
        return self._first_stream("tx")


class _Readers:
    """The reading of artifacts over a connection: one set of readers for ``Session`` and for the owning result of ``ezsdr.run`` (EA-13, EA-17)."""

    def _call(self, request: dict, body: bytes = b"", into: Optional[bytearray] = None) -> Tuple[dict, Any]:
        raise NotImplementedError

    def _read_into(self, artifact: dict) -> bytearray:
        """The bytes of ``artifact`` in a buffer of its ``size_bytes``, allocated before ``read`` is sent, so an
        allocation that fails sends nothing and the connection stays (EA-16). A body of another size is read through
        and raises ``Error``; the connection continues (EA-13)."""
        size = int(artifact["size_bytes"])
        buffer = _allocate(size)
        data = self._call({"op": "read", "uri": artifact["uri"]}, into=buffer)[1]
        # A body of another size comes back as its advertised byte count, already drained.
        if data is not buffer:
            raise Error(f"EA-13: the server sent {data} bytes of {artifact['uri']}, and the artifact says {size}")
        return buffer

    def _read_capture(self, artifact: dict, bare: bool = False) -> np.ndarray:
        """The samples of a whole capture, ``(channels, n)``, or ``(n,)`` when ``bare`` (a stream asked for with a bare channel), the array allocated before ``read`` is sent (of the sc16 view at any channel count, of
        the cf32 view for more than one channel): an allocation that fails sends nothing and a capture in memory stays held (EA-16)."""
        channels, n = _accounted(artifact)
        bps = _width(artifact)
        _check_length(artifact, n * channels * bps, int(artifact["size_bytes"]), bps)  # before `read`, as `_pieces` does: a capture in memory is not consumed by it
        out = None if channels == 1 and bps == CF32_BYTES else np.empty((channels, n), dtype=np.complex64)
        rows = samples(self._read_into(artifact), artifact, out)
        given = rows[0] if bare and channels == 1 else rows
        if bps == SC16_BYTES:  # the wire's own codes; a cf32 view may be a component's, which has no full scale
            _full_scale([Piece({}, rows, [[]] * channels)], given)
        return given

    def read(self, artifact: Any) -> bytes:
        """The bytes of an artifact (an ``ArtifactRef`` document or its URI) this Run produced. A ``file://`` artifact
        can be read again; a ``mem:`` one only once, by ``read`` or by ``pieces`` (``ServerError`` of kind ``not_held`` after that,
        or when it was evicted). A ``mem:`` URI names its Run, so another Session's is ``not_found``. Capture with ``keep=True`` for a file."""
        uri = artifact["uri"] if isinstance(artifact, dict) else artifact
        return self._call({"op": "read", "uri": uri})[1]

    def _pieces(self, artifact: dict, instant: Any, bare: bool = False) -> List[Piece]:
        """A capture's runs without a gap, read once (EA-17): one ``Piece`` for each run of its continuity on one SampleClock
        and channel count, with the channels it did not receive validly marked (``Piece.invalid``), as ``complex64``
        by its ``contract``. ``Error`` before anything is sent when it states no contract this package decodes or the
        continuity does not account for ``size_bytes``; ``instant`` makes the pieces' starts (EA-16j); the bytes of a capture in memory are read once (``not_held``
        after that), a file's again and again."""
        bps = _width(artifact)
        runs = _runs(artifact, bps)
        accounted = sum((end - begin) * channels * bps for _, begin, end, _, channels in runs)
        if accounted != int(artifact["size_bytes"]):
            raise Error(
                f"EA-17: {artifact['id']}: its continuity accounts for {accounted} bytes of {'sc16' if bps == SC16_BYTES else 'cf32'}, its size is {artifact['size_bytes']}; "
                "read its bytes with read()"
            )
        outs = [None if channels == 1 and bps == CF32_BYTES else np.empty((channels, end - begin), dtype=np.complex64) for _, begin, end, _, channels in runs]  # before the read
        starts = [instant({**m["first"], "ticks": begin}) for m, begin, *_ in runs]
        buffer = self._read_into(artifact)
        pieces, walks = [], {}
        for (m, begin, end, offset, channels), out, start in zip(runs, outs, starts):
            n = end - begin
            flat = _decode(buffer, offset, n, channels, bps, into=None if out is None else out.T)
            marks = []
            for c in range(channels):
                if (id(m), c) not in walks:
                    walks[(id(m), c)] = _Validity(m, c)
                marks.append(walks[(id(m), c)].invalid(begin, end))
            rows = flat.T if out is None else out
            pieces.append(Piece(start, rows[0] if bare and channels == 1 else rows, marks))
        if bps == SC16_BYTES:
            _full_scale(pieces, pieces)
        return pieces


class _Held(_Readers):
    """The readers of a Spec Run that owns its server, over that server's connection (EA-16)."""

    def __init__(self, connection: Connection):
        self._connection = connection

    def _call(self, request: dict, body: bytes = b"", into: Optional[bytearray] = None) -> Tuple[dict, Any]:
        return self._connection.call(request, body, into)


def _close_quietly(connection: Connection) -> None:
    """Ends a server and waits for it; what closing raises is not for the caller (the Manifest is in hand, EA-16)."""
    try:
        connection.close()
    except Exception:
        pass


# The Sessions not yet closed or collected.
_OPEN: "weakref.WeakSet[Session]" = weakref.WeakSet()


def _device_args(bindings: Any) -> set:
    """The device strings the bindings' selectors name (``args``); what is malformed is the server's to refuse."""
    found: set = set()
    for binding in bindings.values() if isinstance(bindings, Mapping) else ():
        selector = binding.get("selector") if isinstance(binding, Mapping) else None
        args = selector.get("args") if isinstance(selector, Mapping) else None
        if isinstance(args, (list, tuple)):
            found.update(a for a in args if isinstance(a, str))
    return found


def _refuse_held(profile: Any) -> None:
    """Refuses a profile that names a device an open Session of this process holds: a second server's open would take it from the first (KL-56). A Session that
    is ending (an interrupted call or ``close``) is waited for instead, since its server may still be letting the device go."""
    if profile is None and os.environ.get("EZSDR_PROFILE"):  # the server's default; what cannot be read here is the server's to refuse
        try:
            with open(os.environ["EZSDR_PROFILE"], encoding="utf-8") as file:
                profile = json.load(file)
        except (OSError, ValueError):
            return
    wanted = _device_args(profile.get("bindings")) if isinstance(profile, Mapping) else set()
    holding = [session for session in list(_OPEN) if wanted & _device_args(session._bindings)]
    for session in holding:
        if not (session._closed or session._connection.abandoned):
            held = ", ".join(sorted(wanted & _device_args(session._bindings)))
            raise Error(f"EA-16: an open Session of this Python holds {held} (its Run is {session.run_id}); close it first: sdr.close()")
    for session in holding:
        _close_quietly(session._connection)


class RunResult(_Strict):
    """What ``Session.run`` and ``ezsdr.run`` return: the Run's Manifest (and, for a child, the Session's log entry).
    The result of ``ezsdr.run`` has no entry and owns its server until ``close()``, the end of its ``with`` block or its
    collection (EA-16)."""

    def __init__(self, session: _Readers, entry: Optional[dict], manifest: dict, path: Optional[str], connection: Optional[Connection] = None):
        self._session = session
        self.entry = entry
        self.manifest = manifest
        self.path = path
        self._connection = connection
        # The finalizer holds the connection, never the result, so a dropped result closes its server once; it stays alive until a ``close()`` has waited.
        self._finalizer = None if connection is None else weakref.finalize(self, _close_quietly, connection)
        self._built = True

    @property
    def termination(self) -> dict:
        return self.manifest["termination"]["reason"]

    def read(self, artifact: Any) -> bytes:
        """The bytes of an artifact, as ``Session.read`` returns them; a child's result reads through its Session, which serves any artifact it holds."""
        return self._session.read(artifact)

    def pieces(self, artifact: dict) -> List[Piece]:
        """The runs of a capture without a gap, as ``Session.pieces`` returns them, of an artifact this Run wrote (``Error`` otherwise)."""
        if not any(_identity(a) == _identity(artifact) for listed in self.manifest.get("artifacts", {}).values() for a in listed):
            raise Error(f"EA-17: {artifact.get('id')} is not an artifact this Run wrote; read it with the result of the Run that wrote it")
        return self._session._pieces(artifact, _manifest_instant(self.manifest))

    def capture(self, output: str, index: Optional[int] = None) -> np.ndarray:
        """The capture the Run's output ``output`` wrote, always ``(channels, n)``, one channel included. With several captures (a schedule or a component can ask for more), ``index`` names one,
        in the order they finished; without it several are an ``Error``."""
        written = self.manifest["artifacts"].get(output, [])
        if not written:
            raise Error(f"output {output} of this Run wrote no capture: none was asked for (sink.capture_samples in its params, or a scheduled sink.capture), or none began")
        if index is None and len(written) > 1:
            raise Error(f"output {output} of this Run wrote {len(written)} captures: name one, from result.capture({output!r}, 0) to result.capture({output!r}, {len(written) - 1}), in the order they finished")
        if index is not None and (isinstance(index, (bool, np.timedelta64)) or not isinstance(index, (int, np.integer)) or not 0 <= index < len(written)):
            raise Error(f"output {output} of this Run wrote {len(written)} capture(s), counted from 0: there is no capture {index!r}")
        artifact = written[index or 0]
        _width(artifact)
        _whole_capture(artifact, "result.pieces(e.artifact)")
        return self._session._read_capture(artifact)

    def close(self) -> None:
        """Ends the server of a Spec Run and waits for it to exit (``kill`` after 30 s); raises nothing but an interrupt of the wait,
        after which a second ``close()`` waits again, and does nothing once it has waited or for a child's result."""
        if self._finalizer is not None and self._finalizer.alive:
            _close_quietly(self._connection)
            self._finalizer.detach()

    def __enter__(self) -> "RunResult":
        return self

    def __exit__(self, *exc: Any) -> None:
        self.close()


def _tell_run(result: RunResult) -> None:
    """Gives every warning of a Spec Run, then raises what failed in it (EA-16c): the failed Run or the refused scheduled work, else the first warning an error filter
    promoted. Each carries ``result``."""
    manifest = result.manifest
    body = (manifest.get("spec") or {}).get("body") or {}
    policies = body.get("policies") or {}
    schedule = body.get("schedule") or []
    reason = (manifest.get("termination") or {}).get("reason") or {}
    failure = _failure(reason, policies)
    delivered = (manifest.get("events") or {}).get("delivered", [])
    # The schedule's actions are 1 to m, the timed entries' count, in (instant, index) order (KC-17).
    timed = sum(1 for entry in schedule if entry["action"]["kind"] != "stop")
    refusals = [
        e for e in delivered
        if e["kind"] in ("radio.COMMAND_REJECTED", REQUEST_REJECTED) and isinstance((e.get("payload") or {}).get("action"), int) and 1 <= e["payload"]["action"] <= timed
    ]
    error: Optional[Error] = None
    raised: set = set()
    if failure is not None:
        error = RunEnded("ended", f"EA-16: {failure}", {"termination": reason})
    elif refusals:
        error = Rejected({}, message=f"{len(refusals)} scheduled operation(s) were refused: " + "; ".join(f"{why} ({n} times)" if n > 1 else why for why, n in Counter(str(e["payload"].get("reason")) for e in refusals).items()))
        raised = {e["payload"]["action"] for e in refusals}

    coercions: List[Tuple[str, dict]] = [(name, c) for name, report in ((manifest.get("prepare") or {}).get("reports") or {}).items() for c in report.get("coercions", [])]
    for row in manifest.get("schedule") or []:
        target = schedule[row["entry"]]["action"].get("target") or {}
        coercions += [(target.get("resource", "radio"), c) for c in row.get("coercions", [])]
    bound = (manifest.get("events") or {}).get("delivered_per_source_kind") or 1000
    given: List[EzsdrWarning] = []
    for name, coercion in coercions:
        given += _coercion_warnings(name, [coercion], policies)
    if delivered:
        given += _event_warnings(delivered, _manifest_when(manifest), raised, bound, omitted=False, ended=failure is not None, own=range(1, timed + 1))
    given += _cleanup_warnings(manifest) + _left_out_warnings(manifest)

    promoted: Optional[Warning] = None
    for warning in given:
        warning.result = result
        try:
            _warn(warning)
        except Warning as caught:
            promoted = promoted or caught
    if error is not None:
        error.result = result
        raise error
    if promoted is not None:
        raise promoted


class Session(_Strict, _Readers):
    """A Session: a Run whose Spec is implicit and whose Manifest records an action log
    (Vision §3). Leaving the ``with`` block ends it and keeps its Manifest: ``manifest`` is ``None`` until then. A call that ends
    while its reply is awaited (an exception such as ``KeyboardInterrupt``) closes the server's
    input and output, which ends the Session: later calls raise ``ProtocolError`` and ``close``
    sends no ``finish`` (EA-16). A Session dropped without ``close``, or still open when Python exits, ends as
    a disconnect: its server writes the Manifest and is waited for (``kill`` after 30 s), and no warning is given. It is used by one thread. A call that waits warns of what has not gone as asked since the last one (``EzsdrWarning``, EA-16d)."""

    def __init__(self, connection: Connection, connected: dict, session_spec: Optional[dict] = None, bare: Iterable[Tuple[str, str, int]] = ()):
        self._connection = connection
        # The streams `connect` was given as a bare channel, whose captures are (n,) (EA-17).
        self._bare = frozenset(bare)
        # The event kinds this Run registers, which `wait_for` may name (EA-10).
        self._event_kinds: List[str] = connected["event_kinds"]
        # The graph `connect` was given, from which `output` reads the contract of a component's port (EA-17).
        self._session_spec: Optional[dict] = session_spec  # `connect`'s snapshot, the one it sent
        self.run_id: str = connected["run"]
        self.dir: str = connected["dir"]
        self.profile: dict = connected["profile"]
        # The bindings as connected, which recorder selection and widths read: `profile` is the caller's to change (EA-17).
        self._bindings: Dict[str, dict] = copy.deepcopy(connected["profile"].get("bindings", {}))
        # Read once too: the record bound `N` (RS-34a).
        self._bound: int = ((connected["profile"].get("environment") or {}).get("ezsdr.events") or {}).get("delivered_per_source_kind", 1000)
        # What is kept and also handed out is copied: the caller's changes to it are the caller's alone.
        self._start: dict = connected["start_instant"]
        self._now: dict = dict(connected["now"])
        # The primary root and its nominal rate, on which a Duration's ticks count (EA-12).
        self._root: dict = dict(connected["now"]["domain"])
        self._rate = Fraction(connected["root_rate"]["num"], connected["root_rate"]["den"])
        self.start_instant: Instant = self._instant(connected["start_instant"])
        # What makes the pieces' starts of a child Run's captures, by artifact (EA-16j).
        self._child_instants: Dict[Tuple[Any, Any, Any, str], Any] = {}
        # What the primary root's tick zero is, the Kernel's EpochRef (TM-3, EA-10).
        self._epoch: Optional[dict] = connected.get("root_epoch")
        # The numbers the server gave the streams `connect` named, per radio (EA-10).
        self._stream_names: Dict[str, Dict[str, Dict[str, int]]] = connected.get("streams", {})
        # The channels the selectors name, per radio: name -> number by direction (RM-28, EA-10).
        self._channel_names: Dict[str, Dict[str, Dict[str, int]]] = connected.get("channels", {})
        # The RadioEnvelope documents the radios record, per radio (EA-10e).
        self._envelopes: Dict[str, Dict[str, Any]] = connected.get("envelopes", {})
        # The bytes of the Session's capture memory, as `connected` returns them (EA-10b).
        self._capture_memory: int = connected["capture_memory_bytes"]
        # The effective configuration at connect, from which a request counts the channels of its stream (EA-17b).
        self._connected_effective: Dict[str, Dict[str, Any]] = connected["effective"]
        # The root tick by which the last booked receive Replay segment of each radio and stream is read out (EA-17h).
        self._owed: Dict[Any, Fraction] = {}
        # Per kind, the index below which `wait_for` has no event left to return (EA-16).
        self._waited: Dict[str, int] = {}
        # The SampleClock records the last reply that listed them held (EA-17).
        self._clocks: List[dict] = []
        # The instant `aligned` gives the timed calls in its block (EA-16).
        self._aligned: Optional[dict] = None
        # The starts its end waits for; ``None`` outside a block and in one with ``wait=False``.
        self._block: Optional[List[dict]] = None
        # Telling (EA-16c): the events the server counts, the first one not yet read, the warnings not yet given, the actions an exception already told of.
        self._seen = 0
        self._cursor = 0
        self._queue: List[EzsdrWarning] = []
        self._raised: set = set()
        self._ended_raised = False
        self._starts: Dict[int, Optional[Tuple[str, str]]] = {}
        # Of each receive stream, the starts `stop` ended by themselves and the root ticks they began or were to begin at (KL-75).
        self._stopped: Dict[Tuple[str, int], Dict[int, int]] = {}
        self._own: set = set()  # the ids of every Action this Session submitted
        self._closed = False
        self.manifest: Optional[dict] = None
        self.manifest_path: Optional[str] = None
        # The artifacts the server has told this Session of, by (id, uri, hash, continuity): another Session's can have the same uri, whose bytes here are others (EA-17).
        # The value says whether its recorder's stream was asked for with a bare channel.
        self._artifacts: Dict[Tuple[Any, Any, Any, str], bool] = {}
        # `Popen` keeps itself and its pipes when it is collected with the server running: without this a dropped Session's server lived on, transmitting.
        self._finalizer = weakref.finalize(self, _close_quietly, connection)
        _OPEN.add(self)
        self._built = True

    # -- the protocol

    def _call(self, request: dict, body: bytes = b"", into: Optional[bytearray] = None) -> Tuple[dict, Any]:
        if self._closed and not self._connection._interrupted:  # an interrupted call keeps its own text (EA-16)
            raise ProtocolError("protocol", "the Session is closed (its with block ended, or close() was called): connect() again", {})
        try:
            result, data = self._connection.call(request, body) if into is None else self._connection.call(request, body, into)
        except RunEnded:
            self._ended_raised = True
            raise
        if isinstance(result.get("events"), int):
            self._seen = max(self._seen, result["events"])
        if "now" in result:
            self._now = result["now"]
        if "sample_clocks" in result:
            self._clocks = result["sample_clocks"]
        listed = result.get("events")  # `status` counts them (an int); `events` lists them
        for event in ([result["event"]] if result.get("event") else []) + (listed if isinstance(listed, list) else []):
            payload = event.get("payload") or {}
            if event.get("kind") == CAPTURE_WRITTEN and "artifact" in payload:
                self._artifacts[_identity(payload["artifact"])] = self._bare_output((event.get("source") or {}).get("output"))
        return result, data

    # -- telling

    @property
    def _policies(self) -> Mapping[str, Any]:
        return (self._session_spec or {}).get("policies") or {}

    def _flush(self, artifact: Optional[dict] = None, when: Optional[_When] = None) -> None:
        """Gives the pending warnings one by one: an error filter takes the first, and the rest stay for the next call. A capture's call puts its own unread ``artifact``
        and span on what it gives, whenever the warning was queued."""
        span = ""
        runs = _runs(artifact, _width(artifact)) if artifact is not None and self._queue else []
        if runs:
            ends = [{**m["first"], "ticks": tick} for m, tick in ((runs[0][0], runs[0][1]), (runs[-1][0], runs[-1][2]))]
            span = f"; this capture is {when.seconds(ends[0])} to {when.seconds(ends[1])}"
        while self._queue:
            warning = self._queue.pop(0)
            warning.artifact, warning.args = artifact, (str(warning) + span,)
            _warn(warning)

    def _tell(self, before: Optional[int] = None, artifact: Optional[dict] = None, first: Sequence[EzsdrWarning] = ()) -> None:
        """Warns of the events not yet read (those below index ``before`` only, when given), after ``first``, a call's own warnings (EA-16c)."""
        self._queue.extend(first)
        when = _When(self._root, self._rate, Fraction(self._start["ticks"]), self._clocks, lambda: (self._status(), self._clocks)[1])
        if self._seen > self._cursor and (before is None or before > self._cursor):
            events = self._call({"op": "events", "from": self._cursor})[0]["events"]
            if before is not None:
                events = events[: before - self._cursor]
            self._cursor += len(events)
            self._queue.extend(_event_warnings(events, when, self._raised, self._bound, starts=self._starts, own=self._own))
        self._flush(artifact, when)

    def _checked(self, entry: dict, refused: Sequence[dict] = ()) -> dict:
        """``_admitted``, remembering the refusals it raises for, which are not warned about again."""
        self._raised.update(a for a in (e["payload"].get("action") for e in refused) if a is not None)
        return _admitted(entry, refused)

    @property
    def capture_memory(self) -> int:
        """The bytes of capture memory the server holds for this Session, as ``connected`` returned them (EA-10b, EA-17b)."""
        return self._capture_memory

    def _port_contract(self, component: Any, port: Any) -> Optional[str]:
        """The contract the ``session_spec`` gives ``component``'s port ``port``, or ``None`` when it names no such port (a radio's, say)."""
        return _port_contract((self._session_spec or {}).get("graph"), {"component": component, "port": port})  # `output` tells a component's port from a radio's by it

    def _feed_bps(self, recorder: str) -> Optional[int]:
        """The bytes per sample of what ``recorder`` writes, or ``None`` when its feed is a component's port of a contract Python does not know (EA-17): a component's port
        by its contract (``ezsdr.stream.sc16`` 4, ``ezsdr.stream.cf32`` 8), a radio's by its name (the sc16 view is 4, any other 8)."""
        port = ((self._bindings.get(recorder) or {}).get("feed") or {}).get("port") or {}
        contract = self._port_contract(port.get("component"), port.get("port"))
        return _bytes_per_sample(port.get("port", "")) if contract is None else _WIDTHS.get(contract)

    def _bare_output(self, recorder: Optional[str]) -> bool:
        """Whether ``recorder`` is fed from a receive stream that was asked for with a bare channel."""
        port = ((self._bindings.get(recorder) or {}).get("feed") or {}).get("port") or {}
        found = re.fullmatch(r"rx(\d+)(?:_sc16)?", port.get("port", ""))
        return bool(found) and (port.get("component"), "rx", int(found[1])) in self._bare

    def _stopped_advice(self, recorder: str) -> str:
        """The end of a ``CaptureTimeout``'s text for a radio's receive stream: a condition, true whatever the stream does, from what ``connect`` returned."""
        port = ((self._bindings.get(recorder) or {}).get("feed") or {}).get("port") or {}
        radio = port.get("component")
        if not re.fullmatch(r"rx\d+(?:_sc16)?", port.get("port", "")) or not any(k.startswith("radio.") for k in self._connected_effective.get(radio, {})):
            return ""
        block = ". If a call between start(samples=...) and this one waited, put them into one block and ask with request"
        # On a receive Replay radio a start() without samples records nothing.
        if ((self._envelopes.get(radio) or {}).get("replay") or {}).get("rx") is not None:
            return block
        return ". If the receive stream is stopped (after stop(), or a start(samples=...) that has ended) and no start() is still to come, start() makes it receive again" + block

    def _await_start(self, start: dict) -> None:
        """Waits for ``start`` (``_submit_after``), or leaves it to the end of the ``aligned`` block."""
        if self._aligned is None:
            self._wait_starts([start])
        else:
            self._block.append(start)

    def _wait_starts(self, starts: List[dict]) -> None:
        """Returns when the last effect of ``starts`` has happened, then tells what is pending; raises for the first one found to have failed (EA-16i)."""
        due = [start["due"](start["answer"], start["refusal"]) for start in self._answers(starts)]
        self._advance_to(max((tick for tick in due if tick is not None), default=0))
        self._tell()

    def _answers(self, starts: List[dict]) -> Iterator[dict]:
        """Yields each start of ``starts`` with its ``answer`` (RM-44) and the ``refusal`` before it, or ``None``: those already read first, then as the answers arrive, in any order."""
        pending = {}
        for start in starts:
            if start["answer"] is None:
                pending[start["action"]] = start
            else:
                yield start
        since = min((start["since"] for start in pending.values()), default=0)
        while pending:
            try:
                result, _ = self._call({"op": "wait_for", "kinds": [START_RESULT, COMMAND_REJECTED], "from": since, "until": {"domain": self._root, "ticks": 2**62}})
            except RunEnded as ended:
                refused = [start for start in pending.values() if start["refusal"] is not None]
                if not refused:
                    raise  # close() tells what refused it, if anything did
                self._raised.update(start["action"] for start in refused)  # told here, on the exception
                reasons = [f"{start['refusal']['kind']}: {start['refusal']['payload']['reason']}" for start in refused]
                raise RunEnded(ended.kind, "\n".join([ended.message, *reasons]), ended.reply) from None
            event = result.get("event")
            if event is None:
                raise Error("the radio did not answer this start, so it is not known whether it took effect")
            since = result["index"] + 1
            if event["kind"] == START_RESULT and since == self._cursor + 1 and event["payload"]["outcome"] in ("started", "planned", "not_started", "refused"):
                self._cursor = since  # no news to warn of; one in doubt is, unless a call raises for it
            start = pending.get(event["payload"].get("action"))
            if start is None:
                continue
            if event["kind"] == START_RESULT:
                start["answer"] = event
                del pending[start["action"]]
                yield start
            else:
                start["refusal"] = event

    def _advance_to(self, ticks: int) -> None:
        """Advances the Run to the primary root's tick ``ticks``, when it is ahead."""
        if ticks > self._now["ticks"]:
            self._call({"op": "advance", "to": {"domain": self._root, "ticks": ticks}})

    def _stop_seconds(self, target: dict) -> Optional[Fraction]:
        """How long after a ``Stop`` of ``target`` something sent before it may still be on the air (RM-16, RM-40), or ``None`` when it stops no transmit stream."""
        radio, path = target.get("resource"), target.get("path") or ""
        envelope = self._envelopes.get(radio) or {}
        effective = self._connected_effective.get(radio, {})
        used = {effective[f"radio.tx.c{c}.stream"] for c in _indices(effective, "tx", "c", "stream")}
        rates = [_seconds(effective[f"radio.tx.s{k}.sample_rate_hz"]) for k in _indices(effective, "tx", "s", "sample_rate_hz") if k in used and path in ("", f"tx/s{k}")]
        if "timing" not in envelope or not rates:
            return None
        ns, replay = envelope["timing"]["tx_in_flight_ns"], (envelope.get("replay") or {}).get("tx")
        if replay is not None:
            ns += replay["tx_issue_lead_ns"]
        # On a host radio: one sample of rounding, the rest of a short burst handed over whole, and its gap. The slowest stream need not end last.
        return Fraction(ns, 10**9) + max((_front(32, rate) if replay is None else replay["tx_stop_held_samples"] + 1) / rate for rate in rates)

    def _refuse_inside_aligned(self, call: str) -> None:
        """``Error`` before anything is sent when ``call`` waits (and so advances the Run past the block's instant, and may cancel) inside ``aligned`` (EA-16)."""
        if self._aligned is not None:
            raise Error(f"EA-16: {call} waits, so it is refused inside aligned; use request, and its result or pieces after the block")

    def _refuse_waiting(self, call: str) -> None:
        """``Error`` before anything is sent when ``call``, which only waits or runs, is inside ``aligned`` (EA-16)."""
        if self._aligned is not None:
            raise Error(f"{call} waits, so it is refused inside aligned, whose calls only book: call it after the block (EA-16)")

    def _clock(self, domain: Any) -> Optional[dict]:
        """The listed SampleClock ``domain``; one the last listing did not have is looked up."""
        def listed() -> Optional[dict]:
            return next((c for c in self._clocks if c["domain"] == domain), None)

        if listed() is None and all(c["root"] != domain for c in self._clocks):
            self._status()
        return listed()

    def _instant(self, point: dict) -> Instant:
        """``point`` of this Run as an ``Instant`` (EA-16j). The Run's end does not raise here: only what is known already is used then, and the next call tells the end."""
        clock = None
        if point["domain"] != self._root:
            told = self._ended_raised
            try:
                clock = self._clock(point["domain"])
            except RunEnded:
                self._ended_raised = told
        return _instant(point, self.run_id, {_key(self._root): self._rate}, clock)

    def _refuse_passed(self, at: Any, capture: bool = False) -> None:
        """``Error`` before anything is sent when ``at`` is before the instant of the last reply (EA-17j). An instant this client cannot place on the primary root goes to the server."""
        _is_instant(at)
        if at is None or type(at["ticks"]) is not int:
            return
        tick = _placed(at, self._root, self._clock)
        if tick is None:
            return
        if tick >= self._now["ticks"]:
            return
        us = math.ceil((self._now["ticks"] - tick) / self._rate * 10**6)
        inside = " (inside the block use request, and result after it)" if capture else ""
        raise Error(f"EA-17j: the instant asked for passed {us // 1000}.{us % 1000:03} ms ago, and nothing was booked: a call waits until what it asked for has happened. "
                    f"Put the calls that share an instant into one block, with sdr.aligned(sdr.after(0.05)): ..., or give a later one, sdr.after(...) rather than sdr.now{inside}. "
                    "When the call or block before this one has another instant, give that one wait=False, so that it only books")

    def _refuse_timeless(self, call: str) -> None:
        """``Error`` before anything is sent when ``call``, which takes no instant from the block, is inside ``aligned`` (EA-16)."""
        if self._aligned is not None:
            raise Error(f"EA-16: {call} acts at the call, not at the block's instant, so it is refused inside aligned; call it before or after the block")

    def _owns(self, handle: CaptureRequest, recorder: str, ended: bool = False) -> None:
        """``Error`` unless ``handle`` is a request of this Session and ``recorder`` and, where ``ended`` is false, was not cancelled (EA-17): before anything is waited for or sent."""
        if not isinstance(handle, CaptureRequest):
            what = "the entry of a start, which stop(b) ends" if isinstance(handle, StartEntry) else type(handle).__name__
            raise Error(f"EA-17: this takes what request() returned, not {what}")
        if handle._session is not self:
            raise Error("EA-17: this request belongs to another Session; use it there")
        if handle.recorder != recorder:
            raise Error(f"EA-17: this request is of output {handle.recorder}, not {recorder}; use it on that output")
        if handle._ended is not None and not ended:
            raise Error(
                f"EA-17: this request {handle._ended}, so its handle is no longer usable; make a new request, "
                f"or wait for a capture you do not cancel with sdr.wait_for([{CAPTURE_WRITTEN!r}, {REQUEST_REJECTED!r}], timeout)"
            )

    def _receive_replay(self, rx: "Rx") -> Optional[Tuple[dict, int, Fraction]]:
        """A receive Replay stream's readout terms, channel count and sample rate (EA-17h); ``None`` on a host radio."""
        terms = ((self._envelopes.get(rx._radio) or {}).get("replay") or {}).get("rx")
        if terms is None:
            return None
        effective = self._connected_effective.get(rx._radio, {})
        return terms, len(rx._members(effective)), _seconds(effective[f"radio.rx.s{rx._number}.sample_rate_hz"])

    def _book_receive_segment(self, rx: "Rx", samples: int, at: dict) -> None:
        """EA-17h: once a ``start_rx`` with ``samples`` is admitted on a receive Replay radio, books its record and readout in the radio's root-tick queue."""
        replay = self._receive_replay(rx)
        if replay is None:
            return
        terms, channels, rate = replay
        now = Fraction(int(self._now["ticks"]))
        begin = now
        if at["domain"] == self._root:
            begin = max(begin, Fraction(int(at["ticks"])))
        stream_owed = self._owed.get((rx._radio, rx._number))
        if stream_owed is not None:
            begin = max(begin, stream_owed)
        end = begin + Fraction(samples) * self._rate / rate
        readout = _readout_seconds(terms, samples, channels) * self._rate
        radio_owed = self._owed.get(rx._radio)
        # 0.1 s a segment for what the radio waits around it: 3·w_r + the start lead, at most 81 ms (RM-25, RM-40).
        owed = (end if radio_owed is None else max(end, radio_owed)) + readout + self._rate / 10
        self._owed[rx._radio] = owed
        self._owed[(rx._radio, rx._number)] = owed

    def _request(self, recorder: str, channels: Optional[int], n: int, at: Optional[dict], keep: bool) -> CaptureRequest:
        """Sends the capture request of ``n`` samples to ``recorder`` (EA-17); ``channels`` is its stream's, when known, for the memory check."""
        at = copy.deepcopy(at if at is not None else self._aligned)  # the handle keeps it: the caller's dict may change
        _is_instant(at)
        # Only samples straight from a host radio are gone once their instant has passed: a receive Replay radio's recording and a component's output can still come (EA-17j).
        source = (((self._bindings.get(recorder) or {}).get("feed") or {}).get("port") or {}).get("component")
        if any(k.startswith("radio.") for k in self._connected_effective.get(source, {})) and ((self._envelopes.get(source) or {}).get("replay") or {}).get("rx") is None:
            self._refuse_passed(at, capture=True)
        if not keep and channels is not None:
            # The stream's channels are fixed for the Run (EA-16): the check sends nothing, not even `status`.
            self._fits_memory(int(n), channels, self._feed_bps(recorder) or CF32_BYTES)
        start = self._status()["events"]
        action = {
            "kind": "vocabulary",
            "ns": "sink",
            "verb": "capture",
            "target": Target.output(recorder),
            "at": at,
            "params": {"sink.capture_samples": int(n), **({} if keep else {"sink.in_memory": True})},
        }
        entry = self._checked(*self._submit(action))
        return CaptureRequest(recorder, int(n), start, entry, self, action["at"])

    def _await(self, handle: CaptureRequest, timeout: float) -> Tuple[Optional[dict], bool]:
        """Waits for ``handle``'s answer: ``(artifact, False)`` for a capture that finished; ``Rejected`` for a request the recorder refused. After ``timeout`` seconds of Run
        time the request is cancelled (``_cancel``) and the answer is ``(artifact or None, True)``, ``handle`` ended (EA-17)."""
        entry, start = handle.entry, handle._start
        dispatched = entry["outcome"]["dispatched"]
        wait = {"within": self._duration(timeout)}
        while True:
            request = {"op": "wait_for", "kinds": [CAPTURE_WRITTEN, REQUEST_REJECTED], "from": start}
            try:
                result, _ = self._call({**request, **wait})
            except RunEnded:
                self._raised.update(dispatched)  # raised here: close() says nothing more of this request
                raise
            if result.get("index") is None:
                return self._cancel(handle, start, f"timed out after {timeout} s and was cancelled")
            # Waiting again keeps the first wait's deadline (Review H, P2-5).
            wait = {"until": result["horizon"]}
            start = result["index"] + 1
            event = result["event"]
            # The answer names the Action it answers (HD-16).
            if event["payload"].get("action") not in dispatched:
                continue
            if start == self._cursor + 1:  # the answer was the only event not yet read
                self._cursor = start
            if event["kind"] == REQUEST_REJECTED:
                if self._cursor < start:  # else it is already passed
                    self._raised.update(dispatched)
                raise Rejected(entry, event)
            return event["payload"]["artifact"], False

    def _cancel(self, handle: CaptureRequest, start: int, ended: str) -> Tuple[Optional[dict], bool]:
        """Cancels ``handle``'s request once, for the reason ``ended``, and reads its answer from ``start`` (the first event not read for it) on, without waiting
        (EA-17): the Sink answers inside the ``submit`` (HD-11), so the answer is already delivered when it returns. A capture that filled before the cancel is ``(artifact,
        False)``; the request's ``partial`` capture or its cancellation is ``(artifact or None, True)`` and ends the handle; the request's own refusal (a Stop's) is ``Rejected``."""
        entry = handle.entry
        dispatched = entry["outcome"]["dispatched"]
        action = {"kind": "vocabulary", "ns": "sink", "verb": "cancel", "target": Target.output(handle.recorder), "at": None, "params": {"sink.request": dispatched[0]}}
        cancel, _ = self._submit(action)
        if (cancel.get("outcome") or {}).get("kind") != "admitted":
            raise Rejected(cancel)
        ours = cancel["outcome"].get("dispatched", [])
        self._raised.update(ours)  # the recorder's answer to the client's own cancel
        answers = [e for e in self.events(start) if (e.get("payload") or {}).get("action") in dispatched + ours]
        # The Sink answers a cancel of a request it does not hold under the cancel's own id (HD-14): the request had left the queue before the cancel, so what it was
        # answered with, whole or partial, is not the cancel's doing.
        missed = any(e.get("kind") == REQUEST_REJECTED and e["payload"]["action"] in ours for e in answers)
        for event in answers:
            payload = event["payload"]
            if payload["action"] not in dispatched:
                continue
            if event.get("kind") == CAPTURE_WRITTEN:
                artifact = payload["artifact"]
                if not missed and artifact.get("partial"):
                    handle._ended = ended
                return artifact, not missed and bool(artifact.get("partial"))
            if event.get("kind") == REQUEST_REJECTED:
                self._raised.update(dispatched)  # raised below: here, or as CaptureTimeout
                if missed:
                    raise Rejected(entry, event)
                break
        handle._ended = ended
        return None, True

    def _result(self, handle: CaptureRequest, timeout: float) -> np.ndarray:
        artifact, timed_out = self._await(handle, timeout)
        if timed_out:
            raise _timed_out(handle, timeout, artifact)
        _width(artifact)  # `pieces`, which a CaptureGap points at, needs it
        late = self._late_text(handle, artifact)
        if late is not None:
            raise CaptureGap(f"{late}: ask further ahead, or after the earlier requests; sdr.pieces(e.artifact) returns what it holds", artifact)
        _whole_capture(artifact)  # before `read`: a capture in memory is read once, and `pieces` still needs it
        self._tell(artifact=artifact)  # before `read`: a promoted warning leaves the capture in memory
        return self._read_capture(artifact, self._bare_output(handle.recorder))

    def _late_text(self, handle: CaptureRequest, artifact: dict) -> Optional[str]:
        late = self._late_ms(handle._at, artifact)
        if late is None:
            return None
        reason = _hides(artifact)
        return f"EA-17: {artifact['id']} starts {late} ms after the asked instant{'' if reason is None else f' and {reason}'}"

    def _late_ms(self, at: Optional[dict], artifact: dict) -> Optional[str]:
        """How many milliseconds after ``at`` the first stored sample of ``artifact`` is (EA-17i), or ``None`` when it is the asked sample: the first at or after ``at`` on the capture's own
        SampleClock. A radio's clock begins on a whole multiple of ``ratio.numerator`` root ticks (RM-25), so when it begins after ``at`` by less than that, and no earlier
        segment of the stream had a sample at or after ``at``, its sample 0 is the asked one; a component output's clock keeps no such lattice. ``None`` also with no ``at``, no stored sample or an instant on an unrelated clock."""
        runs = _runs(artifact, _width(artifact))
        if at is None or not runs:
            return None
        first_map, first = runs[0][0], runs[0][1]
        listed = False

        def clock_of(domain: dict) -> Optional[dict]:
            nonlocal listed
            found = next((c for c in self._clocks if c["domain"] == domain), None)
            if found is None and not listed and all(c["root"] != domain for c in self._clocks):
                self._status()  # a clock the last listing did not have
                listed = True
                return clock_of(domain)
            return found

        capture = clock_of(first_map["first"]["domain"])
        if capture is None:
            return None
        root, origin = capture["root"], capture["origin"]["ticks"]
        ratio = Fraction(capture["root_ticks_per_tick"]["num"], capture["root_ticks_per_tick"]["den"])

        t = _placed(at, root, clock_of)
        if t is None:
            return None
        k = math.ceil((t - origin) / ratio)
        if "stream" in capture and 0 < origin - t < ratio.numerator:
            def reached(c: dict) -> bool:  # an earlier segment of this stream with a sample at or after `t`: sample 0 here is not the asked one
                if c.get("stream") != capture["stream"] or c["root"] != root or c["origin"]["ticks"] >= origin:
                    return False
                start, per = c["origin"]["ticks"], Fraction(c["root_ticks_per_tick"]["num"], c["root_ticks_per_tick"]["den"])
                return c["ended_at"] is None or start + math.ceil(max(0, math.ceil((t - start) / per)) * per) < c["ended_at"]["ticks"]

            if not any(map(reached, self._clocks)):
                k = 0
        if first <= k:
            return None
        root_rate = ratio * Fraction(capture["nominal_rate"]["num"], capture["nominal_rate"]["den"])  # the capture's root may not be the primary one
        microseconds = math.ceil((origin + first * ratio - t) / root_rate * 1_000_000)
        return f"{microseconds // 1000}.{microseconds % 1000:03}"

    def _pieces_of(self, handle: CaptureRequest, timeout: float) -> List[Piece]:
        artifact, timed_out = self._await(handle, timeout)
        if timed_out:
            raise _timed_out(handle, timeout, artifact)
        _width(artifact)
        late = self._late_text(handle, artifact)
        self._tell(artifact=artifact, first=[] if late is None else [EzsdrWarning(f"{late}: ask further ahead, or after the earlier requests", artifact)])
        return self._pieces(artifact, self._instant, self._bare_output(handle.recorder))

    def output(self, name: str) -> "Output":
        """The captures of the output ``name``, a recorder of the Session's profile with a ``feed`` (EA-17): a radio's receive stream, or a component's output port when
        ``connect`` was given a ``session_spec``. ``Error`` before anything is sent when it is none of these, or when the port's contract is not ``ezsdr.stream.cf32``
        or ``ezsdr.stream.sc16``."""
        port = ((self._bindings.get(name) or {}).get("feed") or {}).get("port")
        if not port:
            raise Error(f"EA-17: {name} is no output of this Session's profile with a feed")
        component, port_name = port.get("component"), port.get("port", "")
        rx = None
        if any(k.startswith("radio.") for k in self._connected_effective.get(component, {})):
            found = re.fullmatch(r"rx(\d+)(?:_sc16)?", port_name)
            if not found:
                raise Error(f"EA-17: {name} is fed from {component}'s {port_name}, which is no receive stream")
            rx = Rx(self, component, int(found[1]))
        elif self._port_contract(component, port_name) is None:
            raise Error(f"EA-17: {name} is fed from {component}'s {port_name}, which is neither a radio's receive port nor a port of the connect's session_spec")
        if self._feed_bps(name) is None:
            raise Error(f"EA-17: {name} is fed from a port of contract {self._port_contract(component, port_name)}, whose samples are not ezsdr.stream.cf32 or ezsdr.stream.sc16")
        return Output(self, name, rx)

    def pieces(self, artifact: dict) -> List[Piece]:
        """A capture's runs without a gap, read once, as ``complex64`` whichever view its recorder is fed from (EA-17): of any capture this Session was told of,
        by an event (whoever asked for it) or by a child Run's Manifest; ``Error`` before anything is sent for any other artifact.
        A ``mem:`` capture can be read once, by ``pieces`` or ``read``; capture with ``keep=True`` for a file."""
        bare = self._artifacts.get(_identity(artifact))
        if bare is None:
            raise Error(f"EA-17: {artifact.get('id')}: no event and no child Run of this Session reported it, so it is not this Session's to read")
        return self._pieces(artifact, self._child_instants.get(_identity(artifact), self._instant), bare)

    def _fits_memory(self, n: int, channels: int, bps: int) -> None:
        """Raises ``Error`` when ``n`` samples of ``channels`` channels of ``bps`` bytes, charged in whole chunks, are more than
        the Session's capture memory can hold (EA-17): the server would not hold such a capture."""
        need = n * channels * bps
        if (need + CHUNK_BYTES - 1) // CHUNK_BYTES > self.capture_memory // CHUNK_BYTES:
            raise Error(
                f"EA-17: a capture of {_counted(n, 'sample')} × {_counted(channels, 'channel')} needs {need} bytes, counted in whole 64 KiB chunks, more than this Session's "
                f"capture_memory of {self.capture_memory} bytes ({_counted(self.capture_memory // CHUNK_BYTES, 'chunk')} of 64 KiB) can hold; "
                "pass keep=True to write it to a file, or connect(capture_memory=...)"
            )

    def _status(self) -> dict:
        return self._call({"op": "status"})[0]

    def _duration(self, seconds: Any) -> dict:
        """``seconds`` as a ``Duration`` on the primary root: ``ceil(s · root_rate)`` ticks,
        at most 2⁶³ − 1 (EA-12, EA-16)."""
        return {"domain": self._root, "ticks": _count(seconds, self._rate, 2**63 - 1)}

    # -- time and state

    @property
    def now(self) -> Instant:
        """The Run's current ``Instant``. Given back as an ``at`` it may have passed (on a device-paced Session it has): name an instant ahead with ``after``."""
        return self._instant(self._status()["now"])

    @property
    def effective(self) -> Dict[str, Dict[str, Any]]:
        """The values the next start or burst uses, per fragment, e.g. ``effective["radio"]["radio.rx.c0.gain_db"]``;
        not a measurement of the device. A value a radio refused is not kept."""
        return self._status()["effective"]

    @contextmanager
    def aligned(self, at: dict, *, wait: bool = True) -> Iterator[dict]:
        """Within the block, ``tx.repeat``, ``tx.send``, ``rx.start`` and ``rx.request`` of every radio that are given no ``at`` take this one, so that what they start begins
        at the same instant (EA-16): ``with sdr.aligned(at): tx1.send(x); r = rx1.request(n)``, then ``rx1.result(r)`` after it. A call inside the block, ``tx.switch`` too,
        only books. Leaving the block waits for each transmit call and receive start in it as that call would have outside, so the latest decides; it does not wait for
        requests, and what you need from the first sample of a start on is requested inside. A start that failed raises at the block's end, as soon as it is known, and the
        other calls stay booked. ``wait=False`` on the block, or on a call in it, only books:
        give it to each of two blocks whose instants may come in either order. An exception inside the block is raised at once; what was booked stays
        booked, and ``stop()`` ends it.

        ``capture``, ``result`` and ``pieces`` (``Rx`` and ``Output``), ``sleep``, ``wait_until``, ``wait_for`` and ``run``, which wait, are refused inside the block with
        ``ezsdr.Error``: the Run's time would pass ``at`` before the calls after it. So are ``stop`` and ``set`` (a channel's assignment too), which act at the call.
        A call the radio refuses raises and leaves the calls before it in the block booked: when the second radio's ``repeat`` raises ``Rejected``, the first's stays booked; ``stop()`` it."""
        _is_bool(wait)
        if at is None:
            raise Error("EA-16: aligned takes the instant its calls share, e.g. sdr.aligned(sdr.after(0.05))")
        _is_instant(at)
        if self._aligned is not None:
            raise Error("EA-16: aligned blocks do not nest")
        self._aligned, self._block = copy.deepcopy(at), [] if wait else None
        try:
            yield at
        finally:
            starts, self._aligned, self._block = self._block, None, None
        if starts:
            self._wait_starts(starts)

    def after(self, seconds: float) -> Instant:
        """The instant ``seconds`` after the Run's current one: ``now`` plus
        ``ceil(s · root_rate)`` ticks, with ``s`` read as EA-16's *Seconds* says before
        ``status`` is asked (so ``0.001`` is exactly a thousandth); it may be negative
        (EA-16, VE-6). On a device-paced Session a capture meant to start at an instant
        names one ahead, ``rx.capture(n, at=sdr.after(0.05))`` (EA-17)."""
        s = _seconds(seconds)
        now = self._status()["now"]
        return self._instant({**now, "ticks": now["ticks"] + math.ceil(s * self._rate)})

    def next_pps(self, k: int = 1, ahead: Any = 0.05) -> Instant:
        """The ``k``-th PPS edge at least ``ahead`` seconds after the Run's current instant, as
        a ``TimePoint`` on the primary root (EA-16): every whole second of the root is a PPS edge
        when its epoch is ``pps`` (the USRPs' time was set at one PPS edge and device 0's PPS comes
        from the source of its 10 MHz, UR-7f). Raises ``Error`` when the epoch is not ``pps`` (a
        time set at once, a PPS that does not come from the source of device 0's 10 MHz, a
        simulation) or a second is not a whole number of root ticks."""
        if int(k) != k or k < 1:
            raise Error(f"EA-16: next_pps needs k ≥ 1, not {k}")
        if (self._epoch or {}).get("kind") != "pps":
            raise Error(f"EA-16: the primary root is not a PPS root (epoch {self._epoch})")
        if self._rate.denominator != 1:
            raise Error(f"EA-16: a second is not a whole number of root ticks at {self._rate} ticks/s")
        second = self._rate.numerator
        earliest = self._duration(ahead)["ticks"] + self._status()["now"]["ticks"]
        return self._instant({"domain": self._root, "ticks": (-(-earliest // second) + int(k) - 1) * second})

    def sleep(self, seconds: float) -> Instant:
        """``run.wait_until(now + seconds)`` in the Run's time (Vision §54); never
        ``time.sleep``. Returns the instant the Run stands at (EA-16, VE-6). An exception that
        ends the call while it waits (``KeyboardInterrupt`` included) ends the Session, as
        ``close`` says. Refused inside ``aligned``."""
        self._refuse_waiting("sleep")
        now = self._call({"op": "advance", "by": self._duration(seconds)})[0]["now"]
        self._tell()
        return self._instant(now)

    def wait_until(self, t: dict) -> Instant:
        """Advances the Run to the ``TimePoint`` ``t`` (Vision §15) and returns the instant
        it stands at (EA-16, VE-6). An exception that ends the call while it waits
        (``KeyboardInterrupt`` included) ends the Session, as ``close`` says. Refused inside ``aligned``."""
        self._refuse_waiting("wait_until")
        _is_instant(t)
        now = self._call({"op": "advance", "to": t})[0]["now"]
        self._tell()
        return self._instant(now)

    def wait_for(self, kinds: Sequence[str], timeout: float) -> Optional[dict]:
        """Waits, in Run time, for the next event of one of ``kinds`` that this method has not
        yet returned (Vision §15); returns it, or ``None`` after ``timeout`` seconds. ``kinds`` is a list (``["sink.CAPTURE_WRITTEN"]``):
        a bare string is refused, as is a kind the Run does not have. The Run holds
        ``N`` slots per counter row (``environment["ezsdr.events"]["delivered_per_source_kind"]``, default 1 000,
        KL-48; unforeseen pairs share the fallback row's): a delivered body uses one, and a body that finds
        none free is omitted (and counted in the Manifest), so a wait for its kind does not return for it, and
        the first omission of the row is told once by an
        ``ezsdr.EVENTS_OMITTED`` event with the row's ``source`` and ``kind``: wait for it too
        (``["radio.RX_OVERFLOW", "ezsdr.EVENTS_OMITTED"]``) to learn that bodies are missing. The first refusal
        or ``sink.CAPTURE_WRITTEN`` that answers an Action this Session submitted is always delivered and uses no slot. An exception that ends the call while it waits
        (``KeyboardInterrupt`` included) ends the Session, as ``close`` says.
        It warns of what came before the event it returns, which a later call may warn of again. Refused inside ``aligned``."""
        self._refuse_waiting("wait_for")
        if isinstance(kinds, (str, bytes)):
            raise Error(f"EA-16: wait_for takes a list of event kinds, not the string {kinds!r}: wait_for([{kinds!r}], timeout)")
        kinds = list(kinds)
        for kind in kinds:
            if kind not in self._event_kinds:
                raise Error(f"EA-16: {kind!r} is no event kind of this Session; its kinds are {', '.join(sorted(self._event_kinds))}")
        # Each kind's events are returned in order, so one index per kind says which are still to return.
        start = min((self._waited.get(kind, 0) for kind in kinds), default=0)
        wait = {"within": self._duration(timeout)}
        while True:
            result, _ = self._call({"op": "wait_for", "kinds": kinds, "from": start, **wait})
            index, event = result.get("index"), result.get("event")
            if index is None or index >= self._waited.get(event["kind"], 0):
                # Nothing of any of `kinds` below here is still to return: the next call starts past it, for each of them.
                passed = start if index is None else index + 1
                self._tell(before=index)  # before the event is marked as returned: after a promoted warning the next call returns it
                for kind in kinds:
                    self._waited[kind] = max(self._waited.get(kind, 0), passed)
                return None if index is None else event
            # Returned before: waiting again keeps the first wait's deadline.
            wait = {"until": result["horizon"]}
            start = index + 1

    def events(self, start: int = 0) -> List[dict]:
        """The events the Run has delivered, from index ``start``. An ordinary body omitted past the Run's event
        bound (``wait_for``) has no index and is counted in the Manifest; the row's first omission is told by one
        ``ezsdr.EVENTS_OMITTED`` event. It neither warns of them nor marks them told: a later call may warn of one you read here."""
        return self._call({"op": "events", "from": start})[0]["events"]

    # -- actions

    def submit(self, action: dict, waveform: Optional[bytes] = None) -> dict:
        """Submits any ``SessionAction`` document and returns its log entry, admitted or rejected. It does not
        raise for a refusal by the radio; the Easy API's calls do (``Rejected``, EA-16). A value a radio refused is not kept. A refusal that ends the Run raises ``RunEnded``."""
        entry = self._submit(action, waveform)[0]
        if (action.get("ns"), action.get("verb")) == ("sink", "cancel") and entry["outcome"]["kind"] == "admitted":
            self._raised.add((action.get("params") or {}).get("sink.request"))  # cancelled as asked
        return entry

    def _submit(self, action: dict, waveform: Optional[bytes] = None) -> Tuple[dict, List[dict]]:
        """The log entry and the ``radio.COMMAND_REJECTED`` events the Provider answered the submit with (EA-11)."""
        result = self._call({"op": "submit", "action": action}, waveform or b"")[0]
        self._own.update(result["entry"]["outcome"].get("dispatched", ()))
        return result["entry"], result.get("refused", [])

    def set(self, target: Any, key: str, value: Any, at: Optional[dict] = None) -> dict:
        """``SetParameter`` of ``target``, a ``Target`` or a resource string; raises
        ``Rejected`` if the Kernel rejects it or a radio refuses it. ``at`` is the time a
        component's parameter takes effect at; a radio refuses a value with a time. A capture is
        no parameter: ask for one with ``capture`` or ``request``.
        ``aligned()`` does not fill it in, and ``set`` is refused inside its block: it acts at the call."""
        self._refuse_timeless("set")
        _is_instant(at)
        entry = self._set(target, key, value, at)
        radio = _target(target).get("resource", "radio")
        for warning in _coercion_warnings(radio, entry["outcome"].get("coercions", []), self._policies):
            _warn(warning)
        return entry

    def _set(self, target: Any, key: str, value: Any, at: Optional[dict] = None) -> dict:
        """``set``, also for the values ``start`` and ``repeat`` send before what they start, inside ``aligned`` too."""
        action = {"kind": "set_parameter", "target": _target(target), "key": key, "value": value}
        if at is not None:
            action["at"] = at
        try:
            return self._checked(*self._submit(action))
        except Rejected as refused:
            self._explain_value(refused, action["target"].get("resource"), key)
            raise

    def _stream_call(self, radio: str, direction: str, number: int) -> str:
        """How a user writes a stream: ``sdr.rx``, ``sdr.radio('b').tx_streams['aux']``."""
        radios = [r for r, config in self._connected_effective.items() if any(k.startswith("radio.") for k in config)]
        head = "sdr" if len(radios) == 1 else f"sdr.radio({radio!r})"
        name = next((name for name, k in self._stream_names.get(radio, {}).get(direction, {}).items() if k == number), None)
        if name is not None:
            return f"{head}.{direction}_streams[{name!r}]"
        return f"{head}.{direction}" if number == 0 else f"{head}.{direction}_streams[{number}]"

    def _explain_value(self, refused: Rejected, radio: str, key: str) -> None:
        """A channel value the radio refused because of what its stream does: says which calls change it."""
        found = re.fullmatch(r"radio\.(rx|tx)\.c(\d+)\.(\w+)", key)
        reason = "" if refused.event is None else str(refused.event["payload"].get("reason"))
        if not found or ("is streaming; send Stop" if found[1] == "rx" else "the transmit stream is") not in reason:
            return
        direction, channel = found[1], int(found[2])
        name = next((name for name, leaf in _PARAMS.items() if leaf == found[3]), found[3])
        number = self._connected_effective.get(radio, {}).get(f"radio.{direction}.c{channel}.stream")
        call = "its stream" if number is None else self._stream_call(radio, direction, number)
        stop, value = "stop()" if number is None else f"{call}.stop()", f"{name}={{{channel}: ...}}"
        if direction == "rx":
            text = f"{name} does not change while the receive stream is streaming (connect() starts it) or has a start without samples booked (stop(b) ends that, with the b its start() returned): once it runs, {stop}, then {'start' if number is None else call + '.start'}({value})"
        else:
            text = (f"{name} of tx channel {channel} changes only while nothing is playing or booked on its stream: {stop} ends a repeat, and a finite burst ends by itself; "
                    f"then set it, or give {'repeat' if number is None else call + '.repeat'}(x, {value})")
        _plain_first(refused, text)

    def stop(self, target: Any = None, *, wait: bool = True) -> dict:
        """``Stop``: of ``target``, a ``Target`` or a resource string, or of the Session
        itself when it is ``None``. Refused inside ``aligned``: it acts at the call.

        Of a radio or a transmit stream, the call returns when nothing sent before it is on the air any more (for a radio, on the stream that takes longest); ``wait=False``
        returns at once. Of a receive stream, a component or an output there is nothing to wait for. One exception: a ``tx_replay`` radio whose port did not
        confirm the stop may still be transmitting; a warning then says so (KL-58)."""
        _is_bool(wait)
        self._refuse_timeless("stop")
        document = None if target is None else _target(target)
        entry = self._checked(*self._submit({"kind": "stop", "target": document}))
        seconds = None if document is None or not wait else self._stop_seconds(document)
        if seconds is not None:
            self._advance_to(self._now["ticks"] + math.ceil((seconds + SETTLE) * self._rate))
            self._tell()
        return entry

    # -- radios

    def radios(self) -> List[str]:
        """The fragments whose effective configuration holds Radio Model keys."""
        return _radio_names(self.effective)

    def radio(self, name: Optional[str] = None) -> Radio:
        """The named radio, or the Session's only one."""
        if name is None:
            radios = self.radios()
            if len(radios) != 1:
                raise Error(f"the Session has {len(radios)} radios {radios}; name one")
            name = radios[0]
        return Radio(self, name)

    @property
    def rx(self) -> Rx:
        return self.radio().rx

    @property
    def tx(self) -> Tx:
        return self.radio().tx

    @property
    def rx_channels(self) -> List[_Channel]:
        return self.radio().rx_channels

    @property
    def tx_channels(self) -> List[_Channel]:
        return self.radio().tx_channels

    @property
    def rx_streams(self) -> List[Rx]:
        return self.radio().rx_streams

    @property
    def tx_streams(self) -> List[Tx]:
        return self.radio().tx_streams

    def _recorder(self, radio: str, stream: int) -> str:
        """The one binding whose feed starts at ``radio``'s ``rx<stream>`` port or its ``rx<stream>_sc16`` view (EA-17).
        With none or several it raises before any request is sent: the helper never chooses
        among recorders (spec 20, VF-1; issue #42)."""
        port_name = f"rx{stream}"
        found = []
        for name, binding in self._bindings.items():
            port = (binding.get("feed") or {}).get("port", {})
            if port.get("component") == radio and port.get("port") in (port_name, f"{port_name}_sc16"):
                found.append(name)
        if not found:
            raise Error(f"EA-17: no recorder is fed from {radio}'s receive port {port_name} or {port_name}_sc16 in the Session's profile: add a recorder to the profile's `bindings`, with a `feed` from that port, and the link between them to `placements.links`")
        if len(found) > 1:
            raise Error(f"EA-17: {len(found)} recorders are fed from {radio}'s receive port {port_name} or {port_name}_sc16 {sorted(found)}; submit sink.capture naming one")
        return found[0]

    # -- artifacts and child Runs

    def run(
        self,
        spec: dict,
        profile: Optional[dict] = None,
        inputs: Iterable[Tuple[dict, bytes]] = (),
        duration: Optional[float] = None,
    ) -> RunResult:
        """Runs ``spec`` as a child Run for this Session (Vision §54): for
        ``duration`` seconds after its start, or until its schedule stops it. Raises ``RunEnded`` when the Run failed, was aborted or was stopped by a policy the Spec
        does not ask for, else ``Rejected`` when the radio refused scheduled work; ``e.result`` is the ``RunResult``. What was done otherwise is warned (``EzsdrWarning``);
        this Session's own pending events are not told here. Refused inside ``aligned``."""
        self._refuse_waiting("run")
        request, body = _run_request("run_child", spec, profile, inputs, duration)
        if profile is not None:
            _refuse_held(profile)  # a simulated Session's child opens its own profile's devices
        result, _ = self._call(request, body)
        entry = _admitted(result["entry"])
        for listed in result["manifest"].get("artifacts", {}).values():
            self._artifacts.update({_identity(artifact): False for artifact in listed})
            self._child_instants.update({_identity(artifact): _manifest_instant(result["manifest"]) for artifact in listed})
        child = RunResult(self, entry, result["manifest"], result.get("path"))
        # The child's Manifest is its own document (the Session's keeps only its hash), so only its result can say what it left out.
        _tell_run(child)
        return child

    # -- the end

    def close(self) -> Optional[dict]:
        """Ends the Session and returns its Manifest, also kept in ``manifest`` (EA-15, EA-16).

        Then, the connection closed, warns of the events no call has told of, cleanup failures, a Run that had already ended, and once
        (``RecordBoundWarning``) of what was left out past a record bound (RM-42, RS-34a). What an error filter stops stays for the next ``close()``; what
        ``close`` could not tell is in the Manifest. A ``with`` block left by an exception warns nothing.

        After a call that ended while its reply was awaited (``KeyboardInterrupt`` or any other
        exception), the connection is closed and the Session has ended: ``close`` sends no
        ``finish``; it waits for the server to exit (``kill`` after 30 s) and keeps
        ``<dir>/manifest.json`` in ``manifest`` when it can read it, else ``manifest`` stays
        ``None`` and nothing is raised: the file is on the server's host, or was not written
        (the server was killed, or its write failed; every exit of a server with a Session writes
        the Manifest). ``close`` may be called again.
        When ``close``'s own ``finish`` fails it raises ``ProtocolError``, unless the server
        wrote the Manifest."""
        return self._end(True)

    def _end(self, tell: bool) -> Optional[dict]:
        """``close``'s body; ``tell`` is false when an exception is in flight, which gets no warning."""
        if self.manifest is None:
            failed: Optional[ProtocolError] = None
            try:
                if not self._connection.abandoned:
                    result, _ = self._call({"op": "finish"})
                    self.__dict__.update(manifest=result["manifest"], manifest_path=result.get("path"))
            except ProtocolError as error:
                failed = error
            finally:
                self._closed = True
                _close_quietly(self._connection)
                self._finalizer.detach()
            if self.manifest is None:
                # The server has gone; every exit of it writes the Manifest (EA-15), after its exit.
                written = os.path.join(self.dir, "manifest.json")
                try:
                    with open(written, encoding="utf-8") as file:
                        self.__dict__.update(manifest=json.load(file), manifest_path=written)
                except (OSError, ValueError):
                    if failed is not None:
                        raise failed from None
            if self.manifest is not None:
                self._queue.extend(self._closing_warnings(self.manifest))
        elif self._finalizer.alive:  # an interrupt ended the wait of an earlier close
            _close_quietly(self._connection)
            self._finalizer.detach()
            self._queue.extend(self._closing_warnings(self.manifest))
        if tell:
            self._flush()
        return self.manifest

    def _closing_warnings(self, manifest: dict) -> List[EzsdrWarning]:
        reason = (manifest.get("termination") or {}).get("reason") or {}
        failure = _failure(reason, self._policies)
        delivered = (manifest.get("events") or {}).get("delivered", [])
        rest, self._cursor = delivered[self._cursor:], max(self._cursor, len(delivered))
        told: List[EzsdrWarning] = []
        if rest:
            when = _manifest_when(manifest, self._start)
            told = _event_warnings(rest, when, self._raised, self._bound, omitted=False, ended=failure is not None, starts=self._starts, own=self._own)
        early = [] if failure is None or self._ended_raised else [EzsdrWarning(f"the Session had ended before close(): {failure}")]
        return told + early + _cleanup_warnings(manifest) + _left_out_warnings(manifest)

    def __enter__(self) -> "Session":
        return self

    def __exit__(self, *exc: Any) -> None:
        # An exception in flight gets no warning: it must neither be replaced (an error filter) nor accompanied.
        self._end(exc[0] is None)


@dataclass(frozen=True)
class Stream:
    """One stream ``connect`` sets up (EA-10, EA-16): its logical ``channels`` and the values
    it starts with. ``channels`` is a list, whose captures are ``(channels, n)``, or one bare channel, whose
    captures are ``(n,)``. A channel, and a key of ``frequency``, ``gain`` and ``antenna``, is a number
    (``int``) or a name (``str``) the radio's selector gives (RM-28), as in ``start()``;
    ``sample_rate`` is the stream's own."""

    channels: Union[int, str, Sequence[Union[int, str]]]
    sample_rate: Optional[float] = None
    frequency: Optional[Mapping[Union[int, str], float]] = None
    gain: Optional[Mapping[Union[int, str], float]] = None
    antenna: Optional[Mapping[Union[int, str], str]] = None


def _whole(value: Any, what: str) -> int:
    """A non-negative integer that is not a bool (EA-16)."""
    if isinstance(value, (bool, np.bool_)) or not isinstance(value, (int, np.integer)) or value < 0:
        raise Error(f"EA-16: {what} must be a non-negative integer, not {value!r}")
    return int(value)


def _finite(value: Any, what: str) -> float:
    if isinstance(value, (bool, np.bool_)) or not isinstance(value, (int, float, np.integer, np.floating)) or not math.isfinite(value):
        raise Error(f"EA-16: {what} must be a finite number, not {value!r}")
    return float(value)


def _name(name: str, kind: str) -> str:
    """A stream or channel name (EA-10a, RM-28): the one rule, the server's `name_error`."""
    if not name or all("0" <= c <= "9" for c in name) or any(c in ":#" or c.isspace() or unicodedata.category(c) == "Cc" for c in name):
        raise Error(f"EA-16: {name!r} is not a {kind} name: it is empty, only the digits 0-9, or holds ':', '#', white space or a control character")
    return name


def _channel(value: Any, what: str) -> Union[int, str]:
    """A channel: an ``int`` is its number and a ``str`` its name (EA-16)."""
    return _name(value, "channel") if isinstance(value, str) else _whole(value, what)


def _stream_inits(direction: str, streams: Optional[Mapping[Union[int, str], Any]], names: set, bare: list) -> List[dict]:
    """The wire's ``StreamInit`` of each stream of ``streams``, refusing what the client can
    judge alone before any request (EA-16)."""
    if streams is None:
        return []
    if not isinstance(streams, Mapping):
        raise Error(f"EA-16: connect's {direction} is a dict of stream -> Stream, channel or channel list, not {type(streams).__name__}")
    inits, seen = [], set()
    for key, value in streams.items():
        init: Dict[str, Any] = {}
        if isinstance(key, str):
            name = _name(key, "stream")
            if name in names:
                raise Error(f"EA-16: the stream name {name!r} is used twice")
            names.add(name)
            init["name"] = name
        else:
            init["number"] = _whole(key, f"{direction} stream number")
        stream = value if isinstance(value, Stream) else Stream(value)
        given = stream.channels
        if isinstance(given, (str, int, np.integer)) and not isinstance(given, bool):
            bare.append((direction, key, given))
            given = [given]
        elif not isinstance(given, (list, tuple, range)):
            raise Error(f"EA-16: the channels of {direction} stream {key!r} are a channel or a list, not {type(given).__name__}")
        channels = [_channel(c, f"{direction} channel") for c in given]
        for channel in channels:
            label = f"c{channel}" if isinstance(channel, int) else repr(channel)
            if channel in seen:
                raise Error(f"EA-16: {direction} channel {label} is in two places (a channel is in one stream)")
            seen.add(channel)
        init["channels"] = channels
        if stream.sample_rate is not None:
            init["sample_rate"] = _finite(stream.sample_rate, "sample_rate")
        for field, convert in (("frequency", _finite), ("gain", _finite), ("antenna", _text)):
            values = getattr(stream, field)
            if values is None:
                continue
            if not isinstance(values, Mapping):
                raise Error(f"EA-16: {field} is a dict keyed by channel, not {type(values).__name__}")
            out = {}
            numbers = [c for c in channels if isinstance(c, int)]
            names_in = [c for c in channels if isinstance(c, str)]
            for channel, item in values.items():
                ref = _channel(channel, f"{field} channel")
                # A number and a name may stand for one channel, which only the server can tell: refuse
                # here only a key no channel of the stream can be (EA-16).
                member, others = (ref in numbers, names_in) if isinstance(ref, int) else (ref in names_in, numbers)
                if not member and not others:
                    label = f"c{ref}" if isinstance(ref, int) else repr(ref)
                    raise Error(f"EA-16: {field} names {label}, which is not a channel of {direction} stream {key!r}")
                out[str(ref)] = convert(item, field)
            init[field] = out
        inits.append(init)
    return inits


def _document(profile: Any) -> Any:
    if not isinstance(profile, dict):
        raise Error(f"EA-16: profile is a dict, not {type(profile).__name__}; to read it from a file: json.load(open(path))")
    return profile


def _text(value: Any, what: str) -> str:
    if not isinstance(value, str):
        raise Error(f"EA-16: {what} must be a string, not {value!r}")
    return value


def _run_request(op: str, spec: dict, profile: Optional[dict], inputs: Iterable[Tuple[dict, bytes]], duration: Optional[float]) -> Tuple[dict, bytes]:
    """The request of a Run (``run_child`` or ``run``, EA-14) and its body, the one place that reads ``duration`` and the input pairs."""
    pairs = list(inputs)
    request: Dict[str, Any] = {"op": op, "spec": spec, "inputs": [len(data) for _, data in pairs]}
    if profile is not None:
        request["profile"] = _document(profile)
    if duration is not None:
        request["duration_ns"] = _count(duration, 10**9, 2**64 - 1)
    return request, b"".join(data for _, data in pairs)


def run(
    spec: dict,
    profile: Optional[dict] = None,
    inputs: Iterable[Tuple[dict, bytes]] = (),
    duration: Optional[float] = None,
    *,
    server: Optional[str] = None,
    runs_dir: Optional[str] = None,
) -> RunResult:
    """Runs ``spec`` as a Run of its own in a server of its own (EA-14a): for ``duration`` seconds after its start, or until
    its schedule stops it. ``profile`` is used as written and has no ``feed``; without it the server's default profile is used,
    its ``feed`` removed. The result owns the server until ``close()``, the end of its ``with`` block or its collection; the
    device is released before this returns, unless it was lost during the Run: a lost device's handle is kept until the server exits (UR-29), so close the result to free it. No Run (a document the server refuses, a device it cannot open) raises
    ``ServerError``; an exception while the Run is awaited ends it ``Stopped { client_disconnect }``, and the server has exited
    when it propagates (EA-16). Raises ``RunEnded`` when the Run failed, was aborted or was stopped by a policy the Spec does not ask for, else ``Rejected`` when the radio
    refused scheduled work; ``e.result`` is the ``RunResult``, to be closed when it holds artifacts. What was done otherwise is warned (``EzsdrWarning``)."""
    request, body = _run_request("run", spec, profile, inputs, duration)
    encode_header(request, body)  # an argument that cannot be sent raises before a server is spawned
    _refuse_held(profile)
    # shortcut: an interrupt between the constructor returning and the assignment below leaves `connection` unset and the server unwaited (a window of bytecode, not closable without masking signals); `Popen` keeps the lost one, so it ends with this process.
    connection = None
    try:
        connection = Connection(server, runs_dir)
        result, _ = connection.call(request, body)
        run_result = RunResult(_Held(connection), None, result["manifest"], result.get("path"), connection)
    except BaseException as error:
        if connection is not None:
            _close_quietly(connection)
        if isinstance(error, ServerError) and error.kind == "refused" and CLAIM in error.message:
            raise ServerError(error.kind, f"{error.message}\n{CLAIM_HINT}", error.reply) from None
        raise
    try:
        _tell_run(run_result)
    except BaseException as error:
        # The exception carries the result: its server lives only for artifacts it still holds.
        if getattr(error, "result", None) is not run_result or not any((run_result.manifest.get("artifacts") or {}).values()):
            run_result.close()
        raise
    return run_result


def connect(
    profile: Optional[dict] = None,
    *,
    server: Optional[str] = None,
    runs_dir: Optional[str] = None,
    radio: Optional[str] = None,
    rx: Optional[Mapping[Union[int, str], Union[Stream, int, str, Sequence[Union[int, str]]]]] = None,
    tx: Optional[Mapping[Union[int, str], Union[Stream, int, str, Sequence[Union[int, str]]]]] = None,
    capture_memory: Optional[int] = None,
    session_spec: Optional[dict] = None,
    inputs: Iterable[Tuple[dict, bytes]] = (),
) -> Session:
    """Opens a Session (Vision §3): the server's default profile when ``profile`` is
    ``None``. The server runs in a
    session of its own, so a signal to this process's group (a terminal's Ctrl-C) does not reach
    it; a wrapper that starts it (``ssh``) must not prompt. The server ends its Session when its
    input ends (EA-15). An exception during ``connect`` ends the
    server, which finishes the Session it had begun and waits (up to 30 s) for it. A profile that names a device (a selector's ``args``) an
    open Session of this Python holds raises ``Error`` before anything is opened: ``close()`` that Session first.

    ``rx`` and ``tx`` set the radio ``radio`` (default ``"radio"``) up: each maps a stream,
    by number or by name, to a ``Stream``, a list of channels or one bare channel, and a direction's map
    is its whole channel set — a channel it leaves out is in no stream, and so is every channel
    of a direction left out. ``sdr.rx_streams["main"]`` reaches a named stream; ``sdr.rx`` and ``sdr.tx`` are stream 0.

    The default profile is simulated: transmit channel 0 reaches receive channel 0 at 0 dB with no noise, 45 samples late
    at any sample rate, and no other receive channel hears anything. Gains start at 0 dB.

    A bare channel (``rx={0: 0}``) makes that stream's captures ``(n,)``; a list, even of one (``rx={0: [0]}``),
    ``(channels, n)``. Rows are in ascending channel number: a list in another order is refused.

    The receive streams given here are already receiving when this returns (except on a receive Replay radio,
    which records nothing until ``rx.start(samples=...)``), and a streaming stream refuses a new frequency,
    gain or antenna. Set them here (``ezsdr.Stream(0, gain={0: 10})``), or ``sdr.rx.stop()``,
    ``sdr.rx_channels[0].gain = 10``, ``sdr.rx.start()``.

    The Session stands 1 ms after T0, the instant its devices start, when a host radio has a receive stream with a channel: that stream then receives. Else
    (no receive stream, or only those of a receive Replay radio) it stands at T0.

    ``session_spec`` is the Session's own graph, inputs, policies and extensions, a Spec's document shape as ``run`` takes it (EA-10): ``version`` is required and
    is the caller's to write, and a component it names needs a server that embeds its implementation (the shipped one ends the Session at prepare, NX-3, which this
    raises as ``RunEnded`` with a note saying so; a stage or front-end model the profile names that the server lacks, or has under another version, ends it at validate, and the ``RunEnded`` says so the same way, EA-10d). ``inputs`` are the ``(reference, bytes)`` pairs the ``session_spec`` names, as ``run``'s. A document that cannot be
    sent raises before the server starts. ``Session.output(name)`` reaches the recorder a component's port feeds.

    ``capture_memory`` is the bytes the Session holds of the captures ``capture`` and ``request`` take in memory
    (a positive ``int``; ``None`` is the server's, 1 GiB); ``sdr.capture_memory`` is the value in force (EA-10b, EA-16)."""
    request: Dict[str, Any] = {"op": "connect"}
    session_spec = copy.deepcopy(session_spec)  # one value for the request and the Session: the caller's dict may change while the server answers (EA-17)
    if capture_memory is not None:
        if isinstance(capture_memory, (bool, np.bool_, np.timedelta64)) or not isinstance(capture_memory, (int, np.integer)) or not 0 < capture_memory < 2**64:
            raise Error(f"EA-16: capture_memory must be a positive int of bytes, not {capture_memory!r}")
        request["capture_memory_bytes"] = int(capture_memory)
    if radio is not None and (not isinstance(radio, str) or not radio):
        raise Error(f"EA-16: radio names a resource, a non-empty string, not {radio!r}")
    if radio is not None and rx is None and tx is None:
        raise Error("EA-16: radio= names the radio rx and tx set up, and none was given")
    target = "radio" if radio is None else radio
    # The streams given as a bare channel, whose captures are (n,).
    bare: List[Tuple[str, Any, Any]] = []
    if rx is not None or tx is not None:
        names: set = set()
        request["initial"] = {target: {"rx": _stream_inits("rx", rx, names, bare), "tx": _stream_inits("tx", tx, names, bare)}}
    if profile is not None:
        request["profile"] = _document(profile)
    if session_spec is not None:
        request["session_spec"] = session_spec
    pairs = list(inputs)
    if pairs:
        request["inputs"] = [len(data) for _, data in pairs]
    body = b"".join(data for _, data in pairs)
    encode_header(request, body)  # an argument that cannot be sent raises before a server is spawned (EA-10)
    _refuse_held(profile)
    connection = Connection(server, runs_dir)
    try:
        result, _ = connection.call(request, body)
    except BaseException as error:
        connection.close()
        if isinstance(error, RunEnded):
            termination = error.termination or {}
            reason = str(termination.get("reason", ""))
            hints = [hint for token, hint in (("NX-3", NX3_HINT), ("(see the server's --list-stages)", STAGE_HINT)) if token in reason]
            message = f"the connection was refused: {reason}" if reason else error.message
            raise RunEnded(error.kind, "\n".join([message, *hints]), error.reply) from None
        raise
    stream_numbers = []
    for direction, key, channel in bare:
        # The server puts a stream of a channel name under the radio that owns it (EA-10a).
        home = next((radio for radio, table in result.get("channels", {}).items() if channel in table.get(direction, {})), target)
        stream_numbers.append((home, direction, result["streams"][home][direction][key] if isinstance(key, str) else int(key)))
    session = Session(connection, result, session_spec, stream_numbers)
    try:
        # A host radio's receive streams began at T0: a capture asked from here on holds no settling head (MR-35).
        if any(re.fullmatch(r"radio\.rx\.c\d+\.stream", key) and stream >= 0
               for name, config in result["effective"].items() if ((session._envelopes.get(name) or {}).get("replay") or {}).get("rx") is None
               for key, stream in config.items()):
            session._advance_to(session.start_instant["ticks"] + math.ceil(SETTLE * session._rate))
        for warning in _initial_coercions(request.get("initial") or {}, result, session._policies):
            _warn(warning)
    except BaseException:
        session._closed = True
        _close_quietly(connection)
        session._finalizer.detach()
        raise
    return session


def _initial_coercions(initial: Mapping[str, dict], connected: dict, policies: Mapping[str, Any]) -> List[CoercionWarning]:
    """The values ``connect`` was given that are not the effective ones, by SB-6a's closeness. The reply carries no reason."""
    found: List[CoercionWarning] = []
    for target, directions in initial.items():
        for direction, inits in directions.items():
            for init in inits:
                # A stream or channel name is numbered by `connected`, under the radio that owns it (EA-10a).
                names = [c for c in init["channels"] if isinstance(c, str)]
                radio = next((r for r, table in connected.get("channels", {}).items() if any(c in table.get(direction, {}) for c in names)), target)
                asked: List[Tuple[str, Any]] = []
                named = connected.get("streams", {}).get(radio, {}).get(direction, {})
                number = init.get("number", named.get(init.get("name")))
                if "sample_rate" in init:
                    asked.append((f"radio.{direction}.s{number}.sample_rate_hz", init["sample_rate"]))
                for name, leaf in _CHANNEL_VALUES.items():
                    for ref, value in init.get(name, {}).items():
                        channel = ref if ref.isdigit() else connected.get("channels", {}).get(radio, {}).get(direction, {}).get(ref)
                        asked.append((f"radio.{direction}.c{channel}.{leaf}", value))
                for key, value in asked:
                    applied = connected["effective"].get(radio, {}).get(key)
                    if applied is None:
                        continue
                    same = applied == value if isinstance(value, str) else math.isclose(value, applied, rel_tol=1e-12, abs_tol=1e-12)
                    if not same:
                        found += _coercion_warnings(radio, [{"key": key, "requested": value, "applied": applied}], policies)
    return found
