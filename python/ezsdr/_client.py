"""The server process and the frames of ezsdr.protocol 2 (spec 16 EA-2, EA-3, EA-5, A8)."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sysconfig
from typing import Any, Optional, Tuple

PROTOCOL = 2


class Error(Exception):
    """Base class of every ezsdr exception."""


class ServerError(Error):
    """The server refused a request (EA-5); ``kind`` is the protocol's error kind."""

    def __init__(self, kind: str, message: str, reply: dict):
        super().__init__(f"{kind}: {message}")
        self.kind = kind
        self.message = message
        self.reply = reply


class ProtocolError(ServerError):
    """A frame or request out of the protocol, or a version the server does not speak."""


class RunEnded(ServerError):
    """The Run has ended; ``termination`` says how. From ``run``, ``result`` is the ``RunResult`` of the Run that failed."""

    def __init__(self, kind: str, message: str, reply: dict):
        super().__init__(kind, message, reply)
        self.termination = reply.get("termination")
        self.result: Any = None


def _raise(error: dict) -> None:
    kind, message = error["kind"], error["message"]
    if kind == "ended":
        raise RunEnded(kind, message, error)
    if kind in ("protocol", "unsupported_protocol"):
        raise ProtocolError(kind, message, error)
    raise ServerError(kind, message, error)


def _check_integers(node: Any) -> None:
    """Refuses an integer the server's JSON reader would round to a float (SB-4)."""
    if isinstance(node, dict):
        node = node.values()
    elif isinstance(node, int):
        if not -(2**63) <= node < 2**64:
            raise ValueError(f"the integer {node} does not fit in 64 bits")
        return
    elif not isinstance(node, (list, tuple)):
        return
    for item in node:
        _check_integers(item)


def encode_header(request: dict, body: bytes) -> bytes:
    """The header line's bytes of a request (EA-2): what ``Connection.call`` writes, and what ``ezsdr.run`` tries before it
    spawns a server, so a document that cannot be encoded raises before any process exists."""
    _check_integers(request)
    return json.dumps({"request": request, "body_bytes": len(body)}, separators=(",", ":"), allow_nan=False, ensure_ascii=False).encode("utf-8")


def find_server(server: Optional[str] = None) -> str:
    """``server``, else ``EZSDR_SERVER``, else ``ezsdr-server`` on ``PATH``, else the one in the installed package (A8). A bare
    name is looked up on ``PATH``, then beside this Python, where a package installed in an environment that is not activated puts its commands."""
    named = server or os.environ.get("EZSDR_SERVER")
    if named:
        named = os.fspath(named)
        if os.path.dirname(named):
            return named
        path = shutil.which(named) or shutil.which(named, path=sysconfig.get_path("scripts"))
        if not path:
            raise Error(f"the server {named!r} was not found on PATH")
        return path
    path = shutil.which("ezsdr-server") or shutil.which(os.path.join(os.path.dirname(__file__), "bin", "ezsdr-server"))
    if not path:
        raise Error(
            "ezsdr-server was not found: build it with `cargo build -p ezsdr-server` "
            "and set EZSDR_SERVER to the binary, or put it on PATH"
        )
    return path


class Connection:
    """One server process, spoken to one request at a time (EA-2). It runs in a session of its
    own, so a signal to this process's group (a terminal's Ctrl-C) does not reach it; a call that
    ends while its reply is awaited closes both pipes, which ends the Session (EA-15, EA-16)."""

    def __init__(self, server: Optional[str] = None, runs_dir: Optional[str] = None):
        args = [find_server(server)]
        if runs_dir is not None:
            args += ["--runs-dir", os.fspath(runs_dir)]
        self.abandoned = False
        self._interrupted = False
        # shortcut: an interrupt between `Popen` returning and the `try` below leaves the server unwaited; `Popen` keeps the lost one, so it ends with this process.
        self._process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, start_new_session=True)
        try:
            self.call({"op": "hello", "protocol": PROTOCOL})
        except BaseException:
            self.close()
            raise

    def call(self, request: dict, body: bytes = b"", into: Optional[bytearray] = None) -> Tuple[dict, Any]:
        """Sends one request and returns the result and the reply's body: ``into`` itself, filled, when the body
        has its length; with ``into`` and another length, the body is read through in bounded chunks and discarded and the
        second item is its byte count, an ``int`` (EA-13: the caller sees that it is not ``into``); else a new ``bytes``."""
        stdin, stdout = self._process.stdin, self._process.stdout
        if self._interrupted:
            raise ProtocolError("protocol", "the connection ended when a call was interrupted (Ctrl-C); connect or run again", {})
        if stdin is None or stdout is None or stdin.closed:
            raise ProtocolError("protocol", "the connection is closed", {})
        # Encoded after the closed check (a later call raises ProtocolError, EA-16) and before the exchange: a string
        # that is not Unicode text (a lone surrogate) raises UnicodeEncodeError here and the Session stays; escaped,
        # it would end the server (#112).
        header = encode_header(request, body)
        try:
            try:
                stdin.write(header + b"\n" + body)
                stdin.flush()
            except BrokenPipeError:
                raise ProtocolError("protocol", "the server has exited", {}) from None
            line = stdout.readline()
            if not line:
                raise ProtocolError("protocol", f"the server closed its output (exit {self._process.poll()})", {})
            frame = json.loads(line)
            size = frame.get("body_bytes", 0)
            if into is not None and size == len(into):
                _readinto_exactly(stdout, into)
                data: Any = into
            elif into is not None:
                _discard(stdout, size)  # no allocation in proportion to what the header advertises (EA-13)
                data = size
            else:
                data = _read_exactly(stdout, size)
            reply = frame["reply"]
        except BaseException as error:
            self._interrupted = isinstance(error, KeyboardInterrupt)
            self._abandon()
            raise
        if "error" in reply:
            _raise(reply["error"])
        return reply["result"], data

    def _abandon(self) -> None:
        """An exchange that cannot complete is a departure (EA-16): closing both pipes ends the
        server's input, and its output too, so a server writing a large reply is not left blocked.
        Every later call is refused by the closed input."""
        self.abandoned = True
        for stream in (self._process.stdin, self._process.stdout):
            try:
                stream.close()
            except (OSError, ValueError):
                pass

    def close(self) -> Optional[int]:
        """Closes the server's input and waits for it to exit, whatever closing the input raises (an ``OSError`` that is
        not a broken pipe then propagates after the wait)."""
        try:
            if self._process.stdin is not None and not self._process.stdin.closed:
                try:
                    self._process.stdin.close()
                except BrokenPipeError:
                    pass
        finally:
            code = self._wait()
        return code

    def _wait(self) -> Optional[int]:
        try:
            return self._process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self._process.kill()
            return self._process.wait()
        finally:
            if self._process.stdout is not None:
                self._process.stdout.close()


def _read_exactly(stream: Any, count: int) -> bytes:
    chunks, remaining = [], count
    while remaining > 0:
        chunk = stream.read(remaining)
        if not chunk:
            raise ProtocolError("protocol", "the server's output ended inside a body", {})
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def _discard(stream: Any, count: int) -> None:
    while count > 0:
        chunk = stream.read(min(count, 64 << 10))
        if not chunk:
            raise ProtocolError("protocol", "the server's output ended inside a body", {})
        count -= len(chunk)


def _readinto_exactly(stream: Any, buffer: bytearray) -> None:
    view, filled = memoryview(buffer), 0
    while filled < len(buffer):
        count = stream.readinto(view[filled:])
        if not count:
            raise ProtocolError("protocol", "the server's output ended inside a body", {})
        filled += count
