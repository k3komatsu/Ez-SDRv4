"""Ez-SDR v4 Easy API (design/16-easy-api.md).

    import ezsdr

    with ezsdr.connect(rx={0: 0}, tx={0: 0}) as sdr:
        sdr.tx.repeat(x)
        y = sdr.rx.capture(100_000)

``connect()`` opens a Session on ``ezsdr-server``, which runs it in software unless its
profile binds hardware; the Session's Manifest is ``sdr.manifest`` afterwards.

What was asked and not done raises; what was done otherwise is warned (``EzsdrWarning``)::

    try:
        sdr.tx.repeat(x, at=sdr.after(0.001))
    except ezsdr.Rejected as refused:
        print(refused)                               # nothing was sent
    sdr.tx_channels[0].gain = 7.77                   # CoercionWarning: ... asked 7.77, got 8.0
    warnings.filterwarnings("error", category=ezsdr.EzsdrWarning)
"""

from ._client import Error, ProtocolError, RunEnded, ServerError
from .session import (
    CaptureGap,
    CaptureRequest,
    CaptureTimeout,
    CoercionWarning,
    EzsdrWarning,
    Instant,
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
    TransmitWarning,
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
    "CoercionWarning",
    "Error",
    "EzsdrWarning",
    "Instant",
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
    "TransmitWarning",
    "Tx",
    "connect",
    "run",
    "samples",
    "waveform",
]
