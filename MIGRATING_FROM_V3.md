# Coming from Ez-SDR v3

v4 is a rewrite. Nothing of v3's protocol, `config.json` or client carries over, but every measurement v3's cyclic controllers did has a counterpart, usually shorter. Nothing below needs a radio: without a profile, v4 simulates one.

## What is different

- **No server to start.** `ezsdr.connect()` starts its own and ends it with the Session. There is no port and no second client.
- **A transmission lives as long as its program.** In v3 a loop went on after the script ended. In v4 it stops when the Session is closed, the program ends or is killed. To hold a signal on the air for a spectrum analyser, keep the program running: `while True: sdr.sleep(1)`, ended by Ctrl-C.
- **One program for one USRP at a time.** A second program that opens a USRP in use takes it away from the first (KL-56).
- **Calls wait for you.** `repeat` returns when the signal is out, and `capture` takes samples from then on: the `time.sleep` after `transmit` goes. What v4 cannot know stays yours to wait for, such as an external analogue circuit that settles.
- **The time is never reset.** All streams of a Session share one clock, so nothing like `syncUSRPLoopTXRX` is needed: give an instant.
- **Frequency, gain and rate belong to the program**, not to a server's configuration.

## Call by call

| v3 | v4 |
|---|---|
| `EzSDRClient(ip, port)` | `sdr = ezsdr.connect(profile, rx=..., tx=...)`, best as `with ... as sdr:` |
| `CyclicTransmitter(client, "TX_A")` | `sdr.tx_streams["TX_A"]`, with `tx={"TX_A": 0}` at `connect` |
| `CyclicReceiver(client, "RX_A")` | `sdr.rx_streams["RX_A"]`, with `rx={"RX_A": 0}` |
| `tx.transmit([x])`, the first time | `tx.repeat(x)` |
| `tx.transmit([x])` on a running loop | `tx.switch(x)`: no gap. On a `tx_replay` radio, `tx.stop()` then `tx.repeat(x)` |
| `tx.stopTransmitLoop()` | `tx.stop()` |
| `tx.startTransmitLoop(onTime(t))` | `tx.repeat(x, at=sdr.after(t))` |
| `rx.receive(n)` | `rx.capture(n)`: shape `(n,)` for a stream of one channel given as `{"RX_A": 0}`, else `(channels, n)` |
| `rx.receiveRequestOnly(n)`, `rx.receiveResponseOnly()` | `r = rx.request(n)`, `rx.result(r)` |
| `rx.startReceiveLoop()`, `rx.stopReceiveLoop()` | `rx.start()`, `rx.stop()`. A stream receives from `connect` on (not with `rx_replay`) |
| `rx.changeAlignSize(p)` then `rx.receive(n)` | `rx.capture(n, at=rx.next_at(t0, p))`, with `t0` the instant the repeat began |
| `syncUSRPLoopTXRX(...)` | `with sdr.aligned(sdr.after(0.05)):` around the `repeat` and `request` calls |
| `client.setParamToDevice(...)` | `tx.repeat(x, frequency={"TX_A": 2.4e9}, gain={"TX_A": 10})`, `rx.start(...)` alike, or `sdr.tx_channels["TX_A"].gain = 10`, on a stream at rest. The sample rate is set at `connect` |
| `y.tofile(path)`, `np.fromfile(path, np.complex64)` | the same |

A waveform may not exceed full scale 1: v4 clips it and warns.

## Aligned captures

Every capture begins at the first sample of the waveform, plus the delay of the path, which is the same each time:

```python
import ezsdr, numpy as np
rng = np.random.default_rng(0)
x = (0.1 * (rng.normal(size=1000) + 1j * rng.normal(size=1000))).astype(np.complex64)
with ezsdr.connect(tx={"TX_A": 0}, rx={"RX_A": 0}) as sdr:
    tx, rx = sdr.tx_streams["TX_A"], sdr.rx_streams["RX_A"]
    t0 = sdr.after(0.05)
    tx.repeat(x, at=t0)                                       # returns after t0
    for _ in range(3):
        y = rx.capture(10 * len(x), at=rx.next_at(t0, len(x)))   # ten whole periods
        delay = np.argmax(np.abs(np.fft.ifft(np.fft.fft(y[:len(x)]) * np.conj(np.fft.fft(x)))))
        print(delay)                                          # 45, each time
```

A plain `rx.capture(n)` begins anywhere in the period. Averaging such captures gives nonsense without a warning. Restarting the receiver (`rx.stop()`, `rx.start()`) keeps `t0` valid and the delay, but turns the phase of the carrier; a new `repeat` needs its own `t0`.

## From `config.json` to a profile

A **profile** says which radio, recorder and environment a Session uses. For a real X310 give `connect` this document, as a dict or from a file with `json.load`. This is one USRP with an LF board in slot A and a UBX in slot B, repeating from the USRP's own memory as v3's `replay` streamers did:

```json
{
  "version": 1,
  "authority": "radio",
  "bindings": {
    "radio": {
      "module": {"id": "ezsdr.radio.uhd"},
      "profile": {"name": "x3xx"},
      "selector": {
        "args": ["addr=192.168.40.2"],
        "clock_source": ["internal"],
        "time_source": ["internal"],
        "link_gbps": [10],
        "tx_replay": true,
        "tx": ["0:A:lf_tx:0#TX_A", "0:B:ubx:0#TX_LO"],
        "rx": ["0:A:lf_rx:0#RX_A"]
      }
    },
    "rec": {
      "module": {"id": "ezsdr.sink.capture"},
      "selector": {"dir": "/tmp/captures"},
      "feed": {"port": {"component": "radio", "port": "rx0_sc16"}, "policy": "drop_oldest", "capacity": 64}
    }
  },
  "placements": {
    "links": [{
      "link": {"id": "ezsdr.link.host"},
      "from": {"component": "radio", "port": "rx0_sc16"},
      "to": {"component": "rec", "port": "in"}
    }]
  },
  "environment": {
    "ezsdr.time": {"class": "hardware", "start_lead_ns": 2000000000},
    "radio.rf_envelope": {
      "allowed_bands": [{"lo_hz": 0, "hi_hz": 100e6}, {"lo_hz": 2.30e9, "hi_hz": 2.50e9}],
      "max_gain_db": 0
    }
  }
}
```

| `selector` key | Meaning |
|---|---|
| `args` | UHD's device string, a list with one entry per USRP |
| `tx`, `rx` | the channels, numbered from 0 in this order: `"<USRP>:<slot>:<board>:<front end>"`, then `#<name>` if you want to call it by name. Both keys are needed: `[]` for a direction you do not use |
| board | `ubx`, `obx` or `cbx` for both directions; `basic_tx`, `lf_tx` to transmit; `basic_rx`, `lf_rx` to receive, with front ends 0 and 1 |
| `clock_source`, `time_source` | the 10 MHz and the PPS, one entry per USRP: `internal`, `external` or `gpsdo`. Every USRP after the first is `external` in both |
| `link_gbps` | 1 (the default) or 10, one entry per USRP. Above 25 MS/s, summed over the channels of one direction, a 10 GbE link must be declared (KL-14) |
| `tx_replay` | `true`: repeats play from the USRP's memory. Needed to repeat at 200 MS/s (KL-5). Such a radio refuses `switch`, `send` and a waveform of odd length |
| `rx_replay` | `true`: `rx.start(samples=n)` records into the USRP's memory and reads out afterwards; `n` is even, and nothing is received before that call. Each USRP has two Replay ports for both directions together |

`port` in `feed` and `from` is `rx<k>_sc16` for receive stream `k`; each stream you capture needs its own recorder and link. `!COMPUTE(...)`, `controllers`, `port` and `tx-bw` have no counterpart: compute in Python, and name the streams at `connect`:

```python
ezsdr.connect(profile, tx={"TX_A": ezsdr.Stream("TX_A", sample_rate=200e6, frequency={"TX_A": 0}),
                           "TX_LO": ezsdr.Stream("TX_LO", sample_rate=200e6, frequency={"TX_LO": 2.4e9}, gain={"TX_LO": 0})},
              rx={"RX_A": ezsdr.Stream("RX_A", sample_rate=200e6, frequency={"RX_A": 0})})
```

`radio.rf_envelope` is required to transmit: what each channel radiates, its centre plus and minus half its sample rate, must lie in an allowed band (below 0 Hz the same distance above it counts), and its gain must not exceed `max_gain_db` if you give one.

### Several USRPs

- **On a common 10 MHz and PPS**: one radio. Give `args` one entry for each, write `0:…` and `1:…` in `tx` and `rx`, and one `link_gbps` entry each. With a distributor (an OctoClock) `clock_source` and `time_source` are both `["external", "external"]`; with the first USRP's REF and PPS outputs feeding the second, `["internal", "external"]`. All streams then start on one instant, to within a few 5 ns ticks that depend on the wiring (KL-50). A stream's channels are all on one USRP. The channel rates of one direction are added up over all USRPs and compared with the slowest link (KL-14); Replay's directions are not counted.
- **On its own clock**: a Session of its own, `connect` with a second profile in the same program. Instants of the two do not go together.

What has and has not been tried on real hardware is in [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) (KL-6 lists the boards and references still untried).
