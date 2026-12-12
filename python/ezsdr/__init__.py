"""Ez-SDR v4 Easy API (design/16-easy-api.md).

    import ezsdr

    with ezsdr.connect(rx={0: [0]}, tx={0: [0]}) as sdr:
        sdr.tx.repeat(x)
        y = sdr.rx.capture(100_000)

``connect()`` opens a Session on ``ezsdr-server``, which runs it in software unless its
profile binds hardware; the Session's Manifest is ``sdr.manifest`` afterwards.
"""

from ._client import Error, ProtocolError, RunEnded, ServerError
from .session import (
    CaptureGap,
    CaptureRequest,
    CaptureTimeout,
    Output,
    Piece,
    Radio,
    RecordBoundWarning,
    Rejected,
    RunResult,
    Rx,
    Session,
    Stream,
    Target,
    Tx,
    connect,
    run,
    samples,
    waveform,
)

__version__ = "0.8.0"

__all__ = [
    "CaptureGap",
    "CaptureRequest",
    "CaptureTimeout",
    "Error",
    "Output",
    "Piece",
    "ProtocolError",
    "Radio",
    "RecordBoundWarning",
    "Rejected",
    "RunEnded",
    "RunResult",
    "Rx",
    "ServerError",
    "Session",
    "Stream",
    "Target",
    "Tx",
    "connect",
    "run",
    "samples",
    "waveform",
]
