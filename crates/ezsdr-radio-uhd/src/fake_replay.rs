//! The Replay block of [`FakeDevice`](super::FakeDevice) (the fake's Replay model, spec 18 UR-2b): one shared DRAM, a record state per port, an event-stepped timeline per port (command queue, read-ahead, radio and
//! DUC state) and one report queue for the block, advanced from the host clock before every call, as the rest of the fake is lazy. Child module of `device`, so that it reaches the fake's state and its loss check. Exact timings are model choices unless a
//! rule says VERIFIED (plan 8c-2a, section 3).

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

#[path = "fake_replay_rx.rs"]
pub(crate) mod rx;
use rx::{Content, RxLine, RxModel};

use super::{DeviceError, FakeDevice, FakeFault, Iq, TxCode, TxReport, no_replay};
use crate::replay::{
    PlayOutcome, REPLAY_QUEUE, ReplayInfo, ReplayPlay, ReplayPoll, ReplayRecv, ReplayRole, SAMPLE_BYTES, check_connected, check_play, check_port, check_record, check_recv_buffer, check_roles,
    check_rx_count, check_same_roles, check_send_role, check_streamer_channels, role,
};

/// The pending commands one port's FIFO holds (U4: 32 entries, the command the radio runs and those the block has read ahead are not counted; VERIFIED `axi_fifo_short.v:8,82`).
const FIFO_DEPTH: usize = 32;

/// What the fake's Replay block is like (the fake's Replay model, spec 18 UR-2b); the defaults are the X300 HG numbers of bench B1.
#[derive(Clone, Debug)]
pub struct FakeReplayConfig {
    /// The DRAM in bytes (1 GiB on the X300 HG). The fake stores one map entry per written sample and a play scans its whole region, so a test that uploads or plays uses a few MiB here, never the default.
    pub mem_bytes: u64,
    /// The memory word.
    pub word_bytes: u32,
    /// The block's ports.
    pub ports: usize,
    /// How fast a `replay_send` moves bytes: the upload link (a value of the test, not a claim about a link).
    pub link_bytes_per_s: u64,
    /// The `sc16` samples of one play packet (2 032 in the probe2 runs).
    pub packet_samples: usize,
    /// The radio's samples per packet on a receive port (bench RX-0).
    pub rx_spp: u32,
    /// The samples of one packet of the readout streamer (bench RX-0: not the radio's).
    pub rx_recv_max: usize,
    /// How early a starving chain reports its UNDERFLOW, in device ticks; `None`: the measured value of the nearest rate (U14).
    pub starve_early_ticks: Option<i64>,
    /// Ports a killed process left playing, before `replay_open` stops them (R12; INFERRED: what a dead client leaves; bench 12-08 step 4 saw `moving=0` only after a reopen).
    pub left_playing: Vec<(usize, LeftPlaying)>,
    /// The samples the radio still emits after a STOP (`STOP_SAMPLES` by default); a range on the bench (B6: 66 560 at 1 and 200 MS/s, up to 70 177 at 5 MS/s and 71 122 at 200 MS/s). Below one packet is a test error.
    pub stop_samples: i64,
    /// Device ticks between the host's issue of a command and its arrival at an idle port's radio (0 by default: an on-time issue arrives on time; the bench saw late arrivals after an issue a millisecond
    /// ahead, 65 in 20 port-trials at 1 MS/s, item08, so a test that needs the Provider's pre-issue check to pass and the command to be late sets a value; any non-zero default is a bench value and the owner's).
    pub issue_delay_ticks: i64,
    /// The fixed cost of an upload, in nanoseconds (RM-40's `C`): the booking's first record on an idle link keeps the link busy this long before its first byte moves, whatever that record's port; the booking's other ports add nothing (the rule's `C` is once a booking).
    pub upload_fixed_ns: i64,
    /// Nanoseconds between the host's `replay_stop` and the radio acting on it (0 by default; the rule's `T` is `tx_in_flight_ns` = 10 ms, which a test of the Stop bound types in as its model of the device).
    pub stop_in_flight_ns: i64,
    /// Nanoseconds a send's samples stay on the block's input after `send` returns (0 by default: they land before it returns). The recorder's restart resets its address and counters but keeps what is on
    /// the input (VERIFIED `axis_replay.v:638-666`), so a restart does not drop these: they land in whatever record is current when the time comes (INFERRED: the delay on the bench).
    pub input_tail_ns: i64,
    /// The receive link's rate: how fast a readout's packets arrive, shared by the ports.
    pub readout_bytes_per_s: u64,
    /// The packets a readout still delivers after a STOP, at least 1: it ends with its end of burst (16 was seen once on the bench; no bound).
    pub read_after_stop: u64,
    /// The samples of a radio's packets a port's input holds behind a full record before the radio overruns; `None`: one radio packet, `rx_spp` (INFERRED).
    pub rx_input_samples: Option<u32>,
    /// How long after a port's next `record` the words stuck behind a radio's overrun land (bench 2026-12-23, X300: nothing 0.1 ms after the record, all of them 0.2 ms after it).
    pub overrun_behind_ns: i64,
    /// Radios a killed process left streaming into a port since the device was made, until the open's STOP, which comes before it rewires. A radio at `ratio` 1 fills a small memory in milliseconds and then
    /// overruns and stops by itself: give it a low rate or little time before the open.
    pub left_recording: Vec<LeftRecording>,
    /// Old words that reach a port's input this long after the first open: `(port, after, samples)`, an even number of samples.
    pub left_input: Vec<(usize, Duration, Vec<Iq>)>,
}

/// A receive radio left streaming (`FakeReplayConfig::left_recording`), decimating by `ratio`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LeftRecording {
    /// The daughterboard slot.
    pub slot: usize,
    /// The slot's front end.
    pub frontend: usize,
    /// The port the last process had wired it to.
    pub port: usize,
    /// Device ticks of one output sample.
    pub ratio: u32,
}

/// What a port was left doing: a continuous play (a STOP ends it with an EOB ACK) or a no-EOB chain (a STOP ends it with an UNDERFLOW and leaves the DUC without a time).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeftPlaying {
    /// A continuous play (it ends with an EOB): a STOP ends it with an EOB ACK.
    Continuous,
    /// A chain of commands without EOB: a STOP ends it with an UNDERFLOW.
    Chain,
}

/// The samples the radio still emits after a STOP (U5, U11: 66 560 at every rate, VERIFIED at 1 and 200 MS/s, B6).
const STOP_SAMPLES: i64 = 66_560;

impl Default for FakeReplayConfig {
    fn default() -> Self {
        FakeReplayConfig {
            mem_bytes: 1 << 30,
            word_bytes: 8,
            ports: 2,
            link_bytes_per_s: 380_000_000,
            packet_samples: 2_032,
            rx_spp: 2_032,
            rx_recv_max: 1_996,
            starve_early_ticks: None,
            left_playing: Vec::new(),
            stop_samples: STOP_SAMPLES,
            issue_delay_ticks: 0,
            upload_fixed_ns: 0,
            stop_in_flight_ns: 0,
            input_tail_ns: 0,
            readout_bytes_per_s: 800_000_000,
            read_after_stop: 16,
            rx_input_samples: None,
            overrun_behind_ns: 200_000,
            left_recording: Vec::new(),
            left_input: Vec::new(),
        }
    }
}

/// One thing the block did, in the order it did it (test oracle; `FakeDevice::replay_log`).
#[derive(Clone, PartialEq, Debug)]
pub enum ReplayEvent {
    /// `replay_open` wired the ports for these roles.
    Open { roles: Vec<ReplayRole> },
    /// A STOP of a port, at a device tick.
    Stop { port: usize, tick: i64 },
    /// An untimed STOP of a receive radio (its slot and front end).
    RadioStop { slot: usize, frontend: usize },
    /// A timed start of a receive radio, `samples` before decimation.
    RadioStart { slot: usize, frontend: usize, samples: u64, at: i64 },
    /// A play accepted on a receive port: the readout of `num_samps` from `offset_bytes`.
    Readout { port: usize, offset_bytes: u64, num_samps: u64 },
    /// A `replay_recv` call.
    Recv { port: usize },
    /// A `record` call.
    Record { port: usize, offset: u64, bytes: u64 },
    /// A `record_restart`.
    Restart { port: usize },
    /// A play accepted into the FIFO: when it was issued, when it dequeues, when it streams and when it ends (device ticks), whether the region had bytes never written.
    Play { port: usize, issue: i64, dequeue: i64, start: i64, end: i64, offset_bytes: u64, buffer_bytes: u64, num_samps: u64, no_eob: bool, garbage: bool, time_ignored: bool, dropped_first: bool },
    /// A report entered the queue; `queued_after` is how many commands of the port were queued behind it at its tick.
    Report { port: usize, code: TxCode, tick: i64, queued_after: usize },
}

/// A command as the host issued it: what is known at the issue. What the radio does with it is `Res`, decided when it happens.
#[derive(Clone, Copy)]
struct Cmd {
    id: u64,
    issue: i64,
    num: i64,
    at: Option<i64>,
    eob: bool,
    ratio: i64,
    /// How early its starvation reports against its computed end (U14).
    early: i64,
    /// Input samples of one packet (what a late command drops).
    packet: i64,
    /// A STOP left the block this many samples of it to read: it is cut there.
    limit: Option<i64>,
    /// `FakeFault::ReplayDramUnderflow`: the DRAM goes dry this many ticks into its run.
    fault_after: Option<i64>,
    offset_bytes: u64,
    buffer_bytes: u64,
}

impl Cmd {
    /// The samples of it the block will read: what the host asked for, or less where a STOP cut it (a STOP only ever shortens). Every reader of a command's length uses this.
    fn len(&self) -> i64 {
        self.limit.unwrap_or(self.num)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
/// What became of a command (test oracle, `replay_log` and `replay_emitted`): filled in as the radio decides it.
#[derive(Clone, Copy)]
struct Res {
    port: usize,
    arrive: i64,
    start: i64,
    end: i64,
    skip: i64,
    ratio: i64,
    offset_bytes: u64,
    buffer_bytes: u64,
    time_ignored: bool,
    dropped_first: bool,
}

/// What the DUC in front of the radio holds of the burst's time (`axi_rate_change.v:401-432`: it latches the time of the first packet and only accumulates after it; the first packet without a time clears it for
/// the rest of the burst, and only an EOB resets it). VERIFIED from the source (Opus and Neon, 2a-3 plan re-check); that a timed command after a starvation finds it so is INFERRED on the bench.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Duc {
    /// After an EOB (or never used): the next command's own time is taken.
    Fresh,
    /// The time is gone: the next command streams on arrival, whatever its `at`, nothing dropped (#142, item06).
    Untimed,
    /// Every command since the last EOB was one timed packet: the DUC goes on stamping its running time, so the next command arrives with a time in the past.
    Timed,
}

/// Where a running command is against its threshold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The threshold has not come (or a STOP moved it).
    Pending,
    /// A successor was queued at the threshold: it takes over at the end.
    Chaining,
    /// The UNDERFLOW was reported (or the DRAM fault ended the command): nothing more is reported, and a STOP never reports a second one.
    Starved,
}

/// A command the radio is transmitting.
#[derive(Clone, Copy)]
struct Run {
    cmd: Cmd,
    start: i64,
    end: i64,
    /// The one threshold of chaining and starvation: a successor in the queue at this tick takes over at `end`; otherwise the UNDERFLOW comes (`max(end - early, start + 1)`; a cut command: its end).
    dry: i64,
    phase: Phase,
    /// The tick the DRAM goes dry (`FakeFault::ReplayDramUnderflow`), replacing the natural threshold.
    fault: Option<i64>,
}

/// A late command's first packet going through the DUC and being dropped, in device time: one TimeError per radio packet (`DROP_TICKS` apart, F13), the rest of the command streaming when it is through.
#[derive(Clone, Copy)]
struct Dropping {
    cmd: Cmd,
    /// The tick the command reached the radio (its first TimeError).
    c: i64,
    /// The input samples dropped.
    skip: i64,
    /// TimeErrors in all, `ceil(skip * ratio / 2032)` (one for an untimed command under a `Timed` DUC); `k` of them reported.
    n: i64,
    k: i64,
}

/// The ticks between two TimeErrors of a drop (F13, VERIFIED at 10 MS/s: 2 034, bench `b7.jsonl`) and the radio words one of them drops (2 032).
const DROP_TICKS: i64 = 2_034;
const DROP_WORDS: i64 = 2_032;

impl Dropping {
    /// `untimed_under_timed`: an untimed command reaching a DUC that still holds a time: only the first radio packet carries it (`axi_rate_change.v:411-419`, INFERRED), so one TimeError and `2 032 / ratio` input samples are dropped.
    fn new(cmd: Cmd, c: i64, untimed_under_timed: bool) -> Dropping {
        let skip = cmd.len().min(cmd.packet);
        if untimed_under_timed {
            let skip = skip.min(ceil_div(DROP_WORDS, cmd.ratio));
            return Dropping { cmd, c, skip, n: 1, k: 0 };
        }
        Dropping { cmd, c, skip, n: ceil_div(skip * cmd.ratio, DROP_WORDS), k: 0 }
    }

    /// The tick the drop is through: one word per tick and 2 ticks a radio packet (`radio_tx_core.v:399-426`), which is `n * 2 034` for whole packets (VERIFIED at 10 MS/s) and a model convention for a partial one (INFERRED).
    fn end(&self) -> i64 {
        self.c + self.skip * self.cmd.ratio + 2 * self.n
    }

    fn te_left(&self) -> i64 {
        self.n - self.k
    }

    /// The tick of its next event: a TimeError, or (all reported) the end of the drop.
    fn next(&self) -> i64 {
        if self.k < self.n { self.c + self.k * DROP_TICKS } else { self.end() }
    }

    /// The input samples of the dropped packet the DUC has taken by `now`: its remainder is what a STOP still finds in the block (a model convention; the bench has no row).
    fn done(&self, now: i64) -> i64 {
        let total = self.end() - self.c;
        self.skip * (now - self.c).clamp(0, total) / total
    }
}

#[derive(Clone)]
enum Radio {
    /// Nothing is transmitting; a command issued at `t` reaches the radio at `max(t, since)`, one tick later when `after_eob` and that is `since` (convention E: the ACK comes first).
    Idle {
        since: i64,
        after_eob: bool,
        /// After an EOB: the ticks past `since` before a timed command may start (`close_gap_samples`, the host-TX fake's rule, UR-33b); a timed command that is not that far ahead is late.
        gap: i64,
    },
    /// A timed command waits for its time.
    Waiting {
        cmd: Cmd,
        at: i64,
    },
    /// A late command's packet being dropped.
    Dropping(Dropping),
    Tx(Run),
    /// A port left playing by a killed process: no natural end; the open's STOP ends it.
    Cont {
        eob: bool,
        id: u64,
    },
}

#[derive(Clone)]
struct Port {
    radio: Radio,
    /// The commands behind the current one, in order.
    q: VecDeque<Cmd>,
    duc: Duc,
    /// The samples the open burst has played since its start (an EOB closes it): its length decides the gap after the close.
    burst: i64,
}

/// The block's timeline: per-port command queues, the radio's state and the DUC's, advanced event by event up to the host clock before every call (`advance`), so no decision is taken ahead of its instant.
#[derive(Clone)]
pub(crate) struct Line {
    ports: Vec<Port>,
    /// The block's one report queue; an entry carries the command whose end it is.
    reports: VecDeque<(TxReport, Option<u64>)>,
    /// The commands whose end was not read through `replay_poll` (UR-33d), per port.
    unconf: Vec<Vec<u64>>,
    res: Vec<Res>,
    next_id: u64,
    /// The ids of the `Play` events of the log, in order.
    play_ids: Vec<u64>,
    /// `FakeFault::DropBurstAck`: an EOB ACK is not queued.
    drop_acks: bool,
    /// `FakeFault::ReplayDropAckOfPlay`: the plays (by their position among the accepted ones) whose EOB ACK is not queued.
    drop_ack_of: Vec<usize>,
    /// The samples left in the block after a STOP (`FakeReplayConfig::stop_samples`).
    depth: i64,
    log: Vec<ReplayEvent>,
    /// The master clock rate, for the gap after a closed burst.
    mcr: u64,
    /// Device ticks between a `replay_stop` and the radio acting on it (`FakeReplayConfig::stop_in_flight_ns`).
    stop_delay: i64,
}

fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1).div_euclid(b)
}

impl Line {
    fn new(ports: usize, drop_acks: bool, drop_ack_of: Vec<usize>, depth: i64, mcr: u64) -> Line {
        let idle = Port { radio: Radio::Idle { since: i64::MIN / 4, after_eob: false, gap: 0 }, q: VecDeque::new(), duc: Duc::Fresh, burst: 0 };
        Line {
            ports: vec![idle; ports],
            reports: VecDeque::new(),
            unconf: vec![Vec::new(); ports],
            res: Vec::new(),
            next_id: 0,
            play_ids: Vec::new(),
            drop_acks,
            drop_ack_of,
            depth,
            log: Vec::new(),
            mcr,
            stop_delay: 0,
        }
    }

    fn new_id(&mut self, res: Res) -> u64 {
        self.next_id += 1;
        self.res.push(res);
        self.next_id
    }

    fn res_mut(&mut self, id: u64) -> &mut Res {
        &mut self.res[id as usize - 1]
    }

    /// Queues `cmd` behind the port's current command.
    fn issue(&mut self, port: usize, mut cmd: Cmd, now: i64) -> u64 {
        cmd.id = self.new_id(Res {
            port,
            arrive: now,
            start: now,
            end: now,
            skip: 0,
            ratio: cmd.ratio,
            offset_bytes: cmd.offset_bytes,
            buffer_bytes: cmd.buffer_bytes,
            time_ignored: false,
            dropped_first: false,
        });
        self.unconf[port].push(cmd.id);
        self.ports[port].q.push_back(cmd);
        cmd.id
    }

    /// The port's left-playing command (`FakeReplayConfig::left_playing`, R12).
    fn left_playing(&mut self, port: usize, eob: bool) {
        let id = self.new_id(Res { port, arrive: 0, start: 0, end: i64::MAX / 4, skip: 0, ratio: 0, offset_bytes: 0, buffer_bytes: 0, time_ignored: false, dropped_first: false });
        self.unconf[port].push(id);
        self.ports[port].radio = Radio::Cont { eob, id };
    }

    /// The first port with a command whose end was not read through `replay_poll`: UR-33d.
    fn unconfirmed(&self) -> Option<usize> {
        (0..self.unconf.len()).find(|&p| !self.unconf[p].is_empty())
    }

    /// What `replay_poll` hands out: the whole queue, its commands' ends now read.
    fn drain(&mut self) -> Vec<TxReport> {
        let drained: Vec<_> = self.reports.drain(..).collect();
        for (_, id) in &drained {
            if let Some(id) = id {
                self.unconf.iter_mut().for_each(|u| u.retain(|x| x != id));
            }
        }
        drained.into_iter().map(|(r, _)| r).collect()
    }

    /// A report enters the queue at its tick, dropping the oldest when the queue is full (U6). `queued_after` is how many commands of the port are queued behind the current one.
    fn report(&mut self, port: usize, code: TxCode, tick: i64, id: Option<u64>) {
        let dropped_play = id.is_some_and(|id| self.play_ids.iter().position(|p| *p == id).is_some_and(|n| self.drop_ack_of.contains(&n)));
        if code == TxCode::BurstAck && (self.drop_acks || dropped_play) {
            return;
        }
        if self.reports.len() == REPLAY_QUEUE {
            self.reports.pop_front();
        }
        self.reports.push_back((TxReport { code, tick: Some(tick), channel: port }, id));
        let queued_after = self.ports[port].q.len();
        self.log.push(ReplayEvent::Report { port, code, tick, queued_after });
    }

    fn silent_end(&mut self, port: usize, id: u64) {
        self.unconf[port].retain(|x| *x != id);
    }

    /// What the DUC holds after `cmd` went through it.
    fn duc_after(before: Duc, cmd: &Cmd) -> Duc {
        if cmd.eob {
            Duc::Fresh
        } else if cmd.len() > cmd.packet || cmd.at.is_none() {
            Duc::Untimed
        } else if before == Duc::Fresh {
            Duc::Timed
        } else {
            before
        }
    }

    /// `cmd` starts transmitting at `start`, after `skip` input samples of it were dropped.
    fn begin(&mut self, port: usize, cmd: Cmd, start: i64, skip: i64, time_ignored: bool, dropped_first: bool) {
        let end = start + (cmd.len() - skip) * cmd.ratio;
        let dry = if cmd.limit.is_some() { end } else { (end - cmd.early).max(start + 1) };
        let fault = if cmd.eob { None } else { cmd.fault_after.map(|a| start + a).filter(|f| *f < end) };
        *self.res_mut(cmd.id) = Res { start, end, skip, time_ignored, dropped_first, ..self.res[cmd.id as usize - 1] };
        self.ports[port].radio = Radio::Tx(Run { cmd, start, end, dry, phase: Phase::Pending, fault });
    }

    /// The tick and order of the port's next event: 0 a timed command's time, 1 the threshold or the DRAM fault, 2 the end, 3 a command reaching an idle radio.
    fn next_event(&self, p: usize) -> Option<(i64, u8)> {
        let port = &self.ports[p];
        match &port.radio {
            Radio::Idle { since, after_eob, .. } => port.q.front().map(|c| {
                let j = c.issue.max(*since);
                (j + i64::from(*after_eob && j == *since), 3)
            }),
            Radio::Waiting { at, .. } => Some((*at, 0)),
            Radio::Dropping(d) => Some((d.next(), 0)),
            Radio::Tx(r) => {
                let end = (if r.cmd.eob { r.end + 1 } else { r.end }, 2);
                if r.cmd.eob || r.phase != Phase::Pending { Some(end) } else { Some(((r.fault.unwrap_or(r.dry)), 1).min(end)) }
            }
            Radio::Cont { .. } => None,
        }
    }

    fn apply(&mut self, p: usize, tick: i64, order: u8) {
        match order {
            0 => match self.ports[p].radio.clone() {
                Radio::Waiting { cmd, at } => self.begin(p, cmd, at, 0, false, false),
                Radio::Dropping(mut d) if d.k < d.n => {
                    self.report(p, TxCode::TimeError, tick, None);
                    d.k += 1;
                    self.ports[p].radio = Radio::Dropping(d);
                }
                Radio::Dropping(d) => {
                    // The drop is through: what is left of the command streams, and a command of no more than the packet is gone, its EOB with it.
                    let (cmd, skip) = (d.cmd, d.skip);
                    if cmd.len() <= skip {
                        self.ports[p].duc = Self::duc_after(self.ports[p].duc, &cmd);
                        self.ports[p].burst = if cmd.eob { 0 } else { self.ports[p].burst + cmd.len() };
                        *self.res_mut(cmd.id) = Res { start: tick, end: tick, skip, dropped_first: true, ..self.res[cmd.id as usize - 1] };
                        self.silent_end(p, cmd.id);
                        self.ports[p].radio = Radio::Idle { since: tick, after_eob: false, gap: 0 };
                    } else {
                        self.begin(p, cmd, tick, skip, false, true);
                    }
                }
                _ => unreachable!(),
            },
            3 => {
                let Radio::Idle { since, after_eob, gap } = self.ports[p].radio else { unreachable!() };
                let cmd = self.ports[p].q.pop_front().expect("an arrival has a command");
                let j = cmd.issue.max(since);
                self.res_mut(cmd.id).arrive = tick;
                let duc = self.ports[p].duc;
                if duc == Duc::Untimed {
                    // The DUC has no time: the command streams on arrival, nothing dropped (#142).
                    self.begin(p, cmd, tick, 0, cmd.at.is_some(), false);
                } else if duc == Duc::Timed || cmd.at.is_some_and(|at| at <= j || (after_eob && at < since + gap)) {
                    // Late (`time_past` is `>=`, `radio_tx_core.v:284`): the first packet is dropped, one TimeError per radio packet, starting now (F13).
                    let mut d = Dropping::new(cmd, tick, duc == Duc::Timed && cmd.at.is_none());
                    self.report(p, TxCode::TimeError, tick, None);
                    d.k = 1;
                    self.ports[p].radio = Radio::Dropping(d);
                } else if let Some(at) = cmd.at.filter(|at| *at > tick) {
                    self.ports[p].radio = Radio::Waiting { cmd, at };
                } else {
                    self.begin(p, cmd, tick, 0, false, false);
                }
            }
            1 => {
                let Radio::Tx(mut r) = self.ports[p].radio.clone() else { unreachable!() };
                if let Some(f) = r.fault.take() {
                    // The DRAM runs dry: the command ends here and its UNDERFLOW is not cancelled by a successor (R11).
                    r.end = f;
                    r.phase = Phase::Starved;
                    self.res_mut(r.cmd.id).end = f;
                    self.ports[p].radio = Radio::Tx(r);
                    self.report(p, TxCode::Underflow, tick, Some(r.cmd.id));
                } else {
                    r.phase = Phase::Chaining;
                    if self.ports[p].q.is_empty() {
                        r.phase = Phase::Starved;
                        self.report(p, TxCode::Underflow, tick, Some(r.cmd.id));
                    }
                    self.ports[p].radio = Radio::Tx(r);
                }
            }
            _ => {
                let Radio::Tx(r) = self.ports[p].radio.clone() else { unreachable!() };
                let burst = self.finish_duc(p, &r);
                if r.cmd.eob {
                    self.report(p, TxCode::BurstAck, tick, Some(r.cmd.id));
                    let gap = crate::device::close_gap_samples(burst, self.mcr as i64, r.cmd.ratio) * r.cmd.ratio;
                    self.ports[p].radio = Radio::Idle { since: r.end, after_eob: true, gap };
                } else if r.phase == Phase::Chaining {
                    // Chained (F5): the next command streams on at once, its `at` ignored.
                    let next = self.ports[p].q.pop_front().expect("a chain has its successor");
                    self.silent_end(p, r.cmd.id);
                    self.res_mut(next.id).arrive = r.end;
                    self.begin(p, next, r.end, 0, next.at.is_some(), false);
                } else {
                    self.ports[p].radio = Radio::Idle { since: r.end, after_eob: false, gap: 0 };
                }
            }
        }
    }

    /// The device clock was set so that `delta` ticks were added to it, `new_now` being the new count (after `advance` to the old clock's now): what the block already scheduled on its own clock moves with the new
    /// count, so no old-epoch tick is left in the timeline or the log. A timed command's `at` is the host's value on the new clock and stays; one that is waiting for an `at` the new count has passed is late
    /// (the radio's time check, `radio_tx_core.v:337-356`): its first packet is dropped from the new now, as for a command that reached the radio late.
    pub(crate) fn rebase(&mut self, delta: i64, new_now: i64) {
        let (mut moved, mut arrived) = (Vec::new(), Vec::new());
        for p in 0..self.ports.len() {
            match self.ports[p].radio.clone() {
                Radio::Idle { since, after_eob, gap } if since > i64::MIN / 8 => self.ports[p].radio = Radio::Idle { since: since + delta, after_eob, gap },
                Radio::Dropping(mut d) => {
                    d.c += delta;
                    arrived.push(d.cmd.id);
                    self.ports[p].radio = Radio::Dropping(d);
                }
                Radio::Tx(mut r) => {
                    r.start += delta;
                    r.end += delta;
                    r.dry += delta;
                    r.fault = r.fault.map(|f| f + delta);
                    moved.push(r.cmd.id);
                    self.ports[p].radio = Radio::Tx(r);
                }
                Radio::Waiting { cmd, at } if at <= new_now => {
                    arrived.push(cmd.id);
                    let mut d = Dropping::new(cmd, new_now, self.ports[p].duc == Duc::Timed && cmd.at.is_none());
                    self.report(p, TxCode::TimeError, new_now, None);
                    d.k = 1;
                    self.ports[p].radio = Radio::Dropping(d);
                }
                Radio::Waiting { cmd, .. } => arrived.push(cmd.id),
                _ => {}
            }
            for cmd in &mut self.ports[p].q {
                cmd.issue += delta;
            }
        }
        for id in moved {
            let r = self.res_mut(id);
            (r.start, r.end, r.arrive) = (r.start + delta, r.end + delta, r.arrive + delta);
        }
        // A command that has arrived and not yet run keeps no `start` or `end` of its own (they are set when it begins); its dequeue is the one tick the log holds.
        for id in arrived {
            self.res_mut(id).arrive += delta;
        }
    }

    /// What the DUC holds after the run that ends now, decided from what actually played: the command's samples up to where a STOP or a DRAM fault cut it (UR-33c), not from what it was issued for. Returns the samples
    /// the open burst has played, this run's included (an EOB closes the burst and its count).
    fn finish_duc(&mut self, p: usize, r: &Run) -> i64 {
        let played = (self.res[r.cmd.id as usize - 1].skip + ceil_div((r.end - r.start).max(0), r.cmd.ratio)).min(r.cmd.len());
        let ended = Cmd { limit: Some(played), ..r.cmd };
        self.ports[p].duc = Self::duc_after(self.ports[p].duc, &ended);
        let burst = self.ports[p].burst + played;
        self.ports[p].burst = if r.cmd.eob { 0 } else { burst };
        burst
    }

    /// Advances every port event by event up to `now`, earliest tick first (ties: port, then order; across calls a report made at `now` by a play follows another port's already applied at `now`); returns the events taken. The loop ends because each event consumes a command or moves its port's radio to a
    /// later state, and `cap` bounds it (a model bug is a panic here, not a hang).
    fn advance_bounded(&mut self, now: i64, cap: usize) -> usize {
        let mut steps = 0;
        while let Some((tick, p, order)) = (0..self.ports.len()).filter_map(|p| self.next_event(p).map(|(t, o)| (t, p, o))).min() {
            if tick > now {
                break;
            }
            steps += 1;
            debug_assert!(steps <= cap, "the Replay timeline took {steps} events (cap {cap})");
            self.apply(p, tick, order);
        }
        steps
    }

    pub(crate) fn advance(&mut self, now: i64) {
        let cap = self.cap();
        self.advance_bounded(now, cap);
    }

    /// Five events a command at most (arrival, time, threshold or fault, end, a chained successor's start), the TimeErrors a late command may give (each queued command's worst case, the running drop's rest), and a few for each port.
    fn cap(&self) -> usize {
        let drops: i64 = self.ports.iter().map(|p| p.q.iter().map(|c| Dropping::new(*c, 0, false).n).sum::<i64>() + if let Radio::Dropping(d) = &p.radio { d.te_left() } else { 0 }).sum();
        16 + 8 * self.ports.iter().map(|p| p.q.len() + usize::from(!matches!(p.radio, Radio::Idle { .. }))).sum::<usize>() + 6 * self.ports.len() + drops as usize
    }

    /// The samples of the port's commands the radio still has to transmit, from `now`.
    fn current_left(radio: &Radio, now: i64) -> i64 {
        match radio {
            Radio::Idle { .. } => 0,
            Radio::Waiting { cmd, .. } => cmd.len(),
            Radio::Dropping(d) => d.cmd.len() - d.done(now),
            Radio::Tx(r) => ceil_div((r.end - r.start.max(now)).max(0), r.cmd.ratio),
            Radio::Cont { .. } => i64::MAX / 4,
        }
    }

    /// How many of the port's queued commands the block has started reading, given the `left` samples of the current command: a command is read once the samples ahead of it (the current command's, and the commands
    /// before it) leave room in the read-ahead (`axis_replay.v:878-893, 933`). The one rule of admission (`unread`) and of what a STOP keeps.
    fn read_count(left: i64, depth: i64, q: &VecDeque<Cmd>) -> usize {
        let mut ahead = left;
        q.iter()
            .take_while(|c| {
                let read = ahead < depth;
                ahead = ahead.saturating_add(c.len());
                read
            })
            .count()
    }

    /// How many commands of `port` the block has not started reading; UHD's 32-entry FIFO holds these (`replay_block_control.cpp:454-457`).
    fn unread(&self, port: usize, now: i64) -> usize {
        let p = &self.ports[port];
        p.q.len() - Self::read_count(Self::current_left(&p.radio, now), self.depth, &p.q)
    }

    /// A STOP of `port` at `now` (after `advance(now)`), the one path of `replay_stop` and of the STOP `replay_open` ends with (U5, U11). The commands the block has not started reading are purged (F1); what it has read
    /// is in the read-ahead, at most 66 560 samples counted in samples (VERIFIED `axis_replay.v:930-934`, the unit of B6; that a wait for `at` does not drain it is INFERRED): they are walked in order from the radio's
    /// position, and the one whose samples reach the budget is cut there (cut-inclusive: a command with exactly the budget left is cut at its own end) and keeps its EOB (F3). A STOP only shortens: a command a
    /// STOP cut keeps its cut, and a command never ends later than it did. `ratio` is for a command with no rate of its own.
    fn stop(&mut self, port: usize, now: i64, ratio: i64) {
        let mut budget = self.depth;
        let mut radio = self.ports[port].radio.clone();
        let keep = Self::read_count(Self::current_left(&radio, now), self.depth, &self.ports[port].q);
        match &mut radio {
            Radio::Idle { .. } => {}
            Radio::Waiting { cmd, .. } => charge(&mut budget, cmd, 0),
            Radio::Dropping(d) => {
                // One formula (a model convention): the block still holds what the DUC has not taken of the dropped packet, charged like any read command's remainder; a cut leaves `budget` samples after the taken ones.
                let done = d.done(now);
                charge(&mut budget, &mut d.cmd, done);
            }
            Radio::Tx(r) => {
                let from = r.start.max(now);
                let left = Self::current_left(&Radio::Tx(*r), now);
                if left >= budget {
                    r.end = r.end.min(from + budget * r.cmd.ratio);
                    r.dry = r.end;
                    if r.phase == Phase::Chaining {
                        r.phase = Phase::Pending;
                    }
                    r.fault = r.fault.filter(|f| *f < r.end);
                    self.res_mut(r.cmd.id).end = r.end;
                    budget = 0;
                } else {
                    budget -= left;
                }
            }
            Radio::Cont { eob, id } => {
                let end = now + budget * ratio;
                let cmd = Cmd { id: *id, issue: 0, num: i64::MAX / 4, at: None, eob: *eob, ratio, early: 0, packet: 1, limit: None, fault_after: None, offset_bytes: 0, buffer_bytes: 0 };
                self.ports[port].duc = if *eob { Duc::Fresh } else { Duc::Untimed };
                radio = Radio::Tx(Run { cmd, start: now, end, dry: end, phase: Phase::Pending, fault: None });
                budget = 0;
            }
        }
        self.ports[port].radio = radio;
        for c in self.ports[port].q.iter_mut().take(keep) {
            charge(&mut budget, c, 0);
        }
        let purged: Vec<Cmd> = self.ports[port].q.drain(keep..).collect();
        for c in purged {
            self.silent_end(port, c.id);
        }
        self.log.push(ReplayEvent::Stop { port, tick: now });
    }
}

/// Spends what is left of a read command (all of it but the `done` samples the DUC has taken) against a STOP's budget; the command whose samples reach it is cut `budget` samples after those.
fn charge(budget: &mut i64, cmd: &mut Cmd, done: i64) {
    let left = cmd.len() - done;
    if left >= *budget {
        cmd.limit = Some(done + *budget);
        *budget = 0;
    } else {
        *budget -= left;
    }
}

#[derive(Clone, Copy)]
struct Rec {
    bytes: u64,
    /// The bytes sends in flight or done have claimed since the record or the restart.
    reserved: u64,
}

/// How early, in device ticks, a starving chain's UNDERFLOW reports against the computed end of its last command, at the nearest of the three measured rates (U14: VERIFIED at 1, 10 and 200 MS/s, 30
/// forced starvations, X300 #1, one port, a lease of 0.2 s with two commands queued; other leases and rates INFERRED: the nearest listed rate). The fake alone needs it: the Module classifies a starvation
/// by what it has queued, not by this tick.
fn starve_early_ticks(rate: f64) -> i64 {
    const MEASURED: [(f64, i64); 3] = [(1e6, 1_342), (10e6, 814), (200e6, 1_198)];
    MEASURED.iter().min_by(|a, b| (a.0.ln() - rate.ln()).abs().total_cmp(&(b.0.ln() - rate.ln()).abs())).map_or(0, |m| m.1)
}

/// The block's state (inside `Fake`).
pub(crate) struct ReplayState {
    info: Option<ReplayInfo>,
    /// The roles the block is wired for, one per port; `None` until it is opened.
    pub(crate) roles: Option<Vec<ReplayRole>>,
    /// Sample index (from the DRAM's start) to the sample written there: the one store both ports share.
    dram: HashMap<u64, Iq>,
    rec: Vec<Option<Rec>>,
    /// The Replay timeline and its log (cloned and advanced to a horizon for the tests' resolved view).
    pub(crate) line: Line,
    /// Bumped by every `record` and `record_restart`: a send whose record changed while its chunk was on the link lands nothing.
    rec_gen: Vec<u64>,
    sends: usize,
    /// The host time the upload link is busy until: sends take the link one after the other.
    link_free: Duration,
    /// The bytes sent since the current booking's first record: the link takes `ceil(cumulative bytes / rate)` over the booking, as RM-40's `upload_ns` has it, not a ceiling for each chunk.
    link_sent: u64,
    /// The ports recorded since the current booking began. The Fake is not told a booking's ports, so a record starts a booking when none is begun or its port is already in the set (a booking records each of its ports once); a
    /// restart ends it. A booking on ports none of the previous booking's used joins that booking's cumulative ceiling and pays no fixed term: the Fake is faster than the rule there, never slower (UR-33b).
    booked: Vec<bool>,
    plays: usize,
    short_fired: Vec<bool>,
    /// The receive side: radios, inputs, record ranges and readouts.
    rx: RxLine,
    /// The `replay_recv` calls made (the `FakeFault::ReplayRecv*` ordinals).
    recvs: usize,
    /// Whether a drop of the device checks that no port is playing (UR-33d); a test that takes the flag clears it.
    pub(crate) check_drop: bool,
}

impl ReplayState {
    pub(crate) fn new(config: Option<&FakeReplayConfig>, faults: &[FakeFault], mcr: u64) -> ReplayState {
        let drop_acks = faults.contains(&FakeFault::DropBurstAck);
        let drop_ack_of = faults.iter().filter_map(|f| if let FakeFault::ReplayDropAckOfPlay(n) = f { Some(*n) } else { None }).collect();
        let ports = config.map_or(0, |c| c.ports);
        let info = config.map(|c| ReplayInfo { mem_bytes: c.mem_bytes, word_bytes: c.word_bytes, ports: c.ports, rx_packet: None, rx_recv_max: None });
        assert!(config.is_none_or(|c| c.read_after_stop > 0), "FakeReplayConfig::read_after_stop is 0: a STOPped readout would end with no end of burst");
        assert!(config.is_none_or(|c| c.packet_samples > 0 && c.stop_samples >= c.packet_samples as i64), "FakeReplayConfig::stop_samples is below one packet (or packet_samples is zero)");
        assert!(
            config.is_none_or(|c| c.rx_spp > 0 && c.rx_recv_max > 0 && c.readout_bytes_per_s > 0),
            "FakeReplayConfig::rx_spp, rx_recv_max or readout_bytes_per_s is 0: the receive line could not advance"
        );
        let mut line = Line::new(ports, drop_acks, drop_ack_of, config.map_or(STOP_SAMPLES, |c| c.stop_samples), mcr);
        line.stop_delay = config.map_or(0, |c| (i128::from(c.stop_in_flight_ns) * i128::from(mcr) / 1_000_000_000) as i64);
        for &(port, kind) in config.map_or(&[][..], |c| &c.left_playing) {
            line.left_playing(port, kind == LeftPlaying::Continuous);
        }
        let mut rx = config.map_or_else(RxLine::default, |c| {
            RxLine::new(RxModel {
                ports,
                mem_bytes: c.mem_bytes,
                word_samples: u64::from(c.word_bytes) / SAMPLE_BYTES,
                spp: u64::from(c.rx_spp),
                recv_max: c.rx_recv_max as u64,
                mcr,
                readout_bytes_per_s: c.readout_bytes_per_s,
                read_after_stop: c.read_after_stop,
                input_samples: u64::from(c.rx_input_samples.unwrap_or(c.rx_spp)),
                overrun: faults.iter().filter_map(|f| if let FakeFault::ReplayRecordOverrun(p, m) = f { Some((*p, *m)) } else { None }).collect(),
                head_loss: faults.iter().filter_map(|f| if let FakeFault::ReplayRecordHeadLoss(p, n) = f { Some((*p, *n)) } else { None }).collect(),
                spare_first: true,
                deaf: faults.iter().filter_map(|f| if let FakeFault::ReplayRadioStopIgnored(s, f) = f { Some((*s, *f)) } else { None }).collect(),
                behind_ticks: (i128::from(c.overrun_behind_ns) * i128::from(mcr) / 1_000_000_000) as i64,
            })
        });
        for left in config.map_or(&[][..], |c| &c.left_recording) {
            assert!(left.port < ports, "FakeReplayConfig::left_recording names port {} of {ports}", left.port);
            rx.left_recording((left.slot, left.frontend), left.port, 0, i64::from(left.ratio));
        }
        ReplayState {
            info,
            rx,
            recvs: 0,
            roles: None,
            dram: HashMap::new(),
            rec: vec![None; ports],
            line,
            rec_gen: vec![0; ports],
            sends: 0,
            link_free: Duration::ZERO,
            link_sent: 0,
            booked: vec![false; ports],
            plays: 0,
            short_fired: vec![false; ports],
            check_drop: true,
        }
    }

    pub(super) fn rx_rebase(&mut self, delta: i64, new_now: i64) {
        self.rx.rebase(delta, new_now);
    }

    /// The first port with a command whose end was not read through `replay_poll` (running, cut by a STOP that nobody read, or whose report the queue dropped): UR-33d. Brought up to `now` first.
    pub(crate) fn unconfirmed(&mut self, now: i64) -> Option<usize> {
        self.line.advance(now);
        self.line.unconfirmed()
    }
}

impl FakeDevice {
    /// A Replay call's first steps, under the state lock: the loss check (`lost_at`, naming the call), then the block and its registers.
    fn rp_enter<'a>(&'a self, call: &'static str) -> Result<(std::sync::MutexGuard<'a, super::Fake>, ReplayInfo, i64), DeviceError> {
        let mut st = self.lock();
        // UR-29a: a device already marked lost refuses a Replay call before the native call, as `UhdDevice`'s own loss check does (`reached: false`). A loss this call is the first to answer (a `Lost` fault coming due,
        // `LostOnCall`) is the call's own answer and keeps `reached: true`, as does one inside a running call (`replay_send`'s mid-upload loss).
        if self.marked_lost.load(std::sync::atomic::Ordering::Acquire) {
            return Err(DeviceError::lost_before_call());
        }
        self.lost_at(&mut st, call)?;
        // A PPS-armed set whose edge has passed is folded (and the line moved with it) before the call reads the count, at the same host instant: the count it goes on with is the one after the fold.
        let now = self.fold_now(&mut st)?;
        let info = st.replay.info.ok_or_else(no_replay)?;
        self.rp_advance_rx(&mut st, now);
        Ok((st, info, now))
    }

    /// One step of the receive line with the DRAM and the fake's signal (`sample_at`, the host path's).
    fn rp_rx(&self, st: &mut super::Fake, step: impl FnOnce(&mut RxLine, &mut HashMap<u64, Iq>, Content)) {
        let (mut rx, mut dram) = (std::mem::take(&mut st.replay.rx), std::mem::take(&mut st.replay.dram));
        step(&mut rx, &mut dram, &|chan, tick, ratio| self.sample_at(st, chan, tick, ratio, (None, None)));
        (st.replay.rx, st.replay.dram) = (rx, dram);
    }

    pub(super) fn rp_advance_rx(&self, st: &mut super::Fake, now: i64) {
        self.rp_rx(st, |rx, dram, content| rx.advance(now, dram, content));
    }

    fn rp_port(st: &super::Fake, info: &ReplayInfo, port: usize) -> Result<(), DeviceError> {
        if st.replay.roles.is_none() {
            return Err(DeviceError::failed("fake: Replay is not open"));
        }
        check_port(info, port)
    }

    /// The role of `port` in the open block.
    fn rp_role(st: &super::Fake, port: usize) -> ReplayRole {
        role(st.replay.roles.as_deref().unwrap_or_default(), port)
    }

    /// The device ticks of one sample of the transmit channel `port` plays into (the channel of the same number without a transmit role), at its rate now.
    fn rp_ratio(&self, st: &super::Fake, port: usize) -> i64 {
        let chan = match Self::rp_role(st, port) {
            ReplayRole::Tx { tx_channel, .. } => tx_channel,
            _ => port,
        };
        self.ratio(st.settings[1].get(chan).map_or(1e6, |c| c.rate))
    }

    /// Every radio of the device's receive front end table, or the one of receive port `port`, STOPped.
    fn rp_stop_radios(&self, st: &mut super::Fake, port: Option<usize>) -> Result<(), DeviceError> {
        let radios: Vec<(usize, usize)> = match port {
            None => self.table(super::Dir::Rx).into_iter().map(|(slot, fe)| (slot, fe as usize)).collect(),
            Some(port) => match Self::rp_role(st, port) {
                ReplayRole::Rx { slot, frontend, .. } => vec![(slot, frontend)],
                _ => return Err(DeviceError::failed(format!("UR-3b: Replay port {port} has no receive role"))),
            },
        };
        let now = self.fold_now(st)?;
        for (slot, frontend) in radios {
            self.rp_rx(st, |rx, dram, content| rx.stop((slot, frontend), now, dram, content));
            st.replay.line.log.push(ReplayEvent::RadioStop { slot, frontend });
        }
        if port.is_none() {
            // Every radio is stopped, so the host's receive streams are too, a closed streamer's queued start with them.
            st.rx.values_mut().for_each(|streamer| super::stop_streamer(streamer, now));
            st.orphans.clear();
        }
        Ok(())
    }

    pub(crate) fn rp_open(&self, roles: &[ReplayRole]) -> Result<ReplayInfo, DeviceError> {
        let (mut st, mut info, now) = self.rp_enter("replay_open")?;
        match &st.replay.roles {
            Some(held) => check_same_roles(held, roles)?,
            None => {
                for dir in [super::Dir::Rx, super::Dir::Tx] {
                    check_streamer_channels(roles, dir, &st.hosted[dir as usize])?;
                }
                let places = |dir: super::Dir| st.spec[dir as usize].iter().map(|&(slot, fe)| Some((slot, fe as usize))).collect::<Vec<_>>();
                check_roles(&info, roles, &places(super::Dir::Tx), &places(super::Dir::Rx))?;
            }
        }
        let table: Vec<ReplayRole> = (0..info.ports).map(|port| role(roles, port)).collect();
        if table.iter().any(|r| matches!(r, ReplayRole::Rx { .. })) {
            let config = self.config.replay.as_ref().ok_or_else(no_replay)?;
            if u64::from(config.rx_spp) * SAMPLE_BYTES % u64::from(info.word_bytes) != 0 {
                return Err(DeviceError::failed(format!("fake: a radio has a packet of {} samples, not a whole number of memory words", config.rx_spp)));
            }
            (info.rx_packet, info.rx_recv_max) = (Some(config.rx_spp), Some(config.rx_recv_max));
        }
        st.replay.line.log.push(ReplayEvent::Open { roles: table.clone() });
        let first = st.replay.roles.is_none();
        st.replay.roles = Some(table.clone());
        for port in 0..info.ports {
            let ratio = self.rp_ratio(&st, port);
            st.replay.line.advance(now);
            st.replay.line.stop(port, now, ratio);
            st.replay.rx.stop_readout(port);
        }
        // The radios stop before the wiring changes: a cut packet goes where the radio was wired.
        self.rp_stop_radios(&mut st, None)?;
        st.replay.rx.wire(&table);
        if first {
            for (port, after, samples) in self.config.replay.iter().flat_map(|c| &c.left_input) {
                st.replay.rx.arrive_later(now + self.ticks_of(*after), *port, samples.clone());
            }
        }
        Ok(info)
    }

    pub(crate) fn rp_rx_stop(&self, port: Option<usize>) -> Result<(), DeviceError> {
        let (mut st, info, _) = self.rp_enter("replay_rx_stop")?;
        if st.replay.roles.is_none() {
            return Err(DeviceError::failed("fake: Replay is not open"));
        }
        if let Some(port) = port {
            check_port(&info, port)?;
        }
        self.rp_stop_radios(&mut st, port)
    }

    pub(crate) fn rp_record(&self, port: usize, offset_bytes: u64, bytes: u64) -> Result<(), DeviceError> {
        let (mut st, info, _) = self.rp_enter("replay_record")?;
        Self::rp_port(&st, &info, port)?;
        check_record(&info, offset_bytes, bytes)?;
        let fixed = self.config.replay.as_ref().map_or(0, |c| c.upload_fixed_ns);
        let now = self.host.now();
        // A receive port's record is no upload: it takes no part in a booking.
        if !matches!(Self::rp_role(&st, port), ReplayRole::Rx { .. }) {
            if !st.replay.booked.iter().any(|b| *b) || st.replay.booked[port] {
                st.replay.booked.fill(false);
                st.replay.link_sent = 0;
                if fixed > 0 && st.replay.link_free <= now {
                    st.replay.link_free = now + Duration::from_nanos(fixed as u64);
                }
            }
            st.replay.booked[port] = true;
        }
        st.replay.rec[port] = Some(Rec { bytes, reserved: 0 });
        st.replay.rec_gen[port] += 1;
        st.replay.line.log.push(ReplayEvent::Record { port, offset: offset_bytes, bytes });
        st.replay.line.log.push(ReplayEvent::Restart { port });
        let replay = &mut st.replay;
        replay.rx.record(port, offset_bytes, bytes, &mut replay.dram);
        Ok(())
    }

    pub(crate) fn rp_send(&self, port: usize, samples: &[Iq], timeout: Duration) -> Result<usize, DeviceError> {
        let (sent, wait, generation) = {
            let (mut st, info, _) = self.rp_enter("replay_send")?;
            let config = self.config.replay.clone().ok_or_else(no_replay)?;
            // An empty send is nothing, whatever the record (as on the native device), and counts as no send.
            Self::rp_port(&st, &info, port)?;
            check_send_role(st.replay.roles.as_deref().unwrap_or_default(), port)?;
            if samples.is_empty() {
                return Ok(0);
            }
            let rec = st.replay.rec[port].ok_or_else(|| DeviceError::failed("fake: no record on this port"))?;
            let n = st.replay.sends;
            st.replay.sends += 1;
            if self.config.faults.contains(&FakeFault::ReplayUploadFails(n)) {
                return Err(DeviceError::failed("fake: the upload failed"));
            }
            let bytes = samples.len() as u64 * SAMPLE_BYTES;
            // The space is reserved here, under the state lock, so two sends in flight never write past the region (`axis_replay.v:654-665`); a send is admitted against what is already reserved.
            if rec.reserved + bytes > rec.bytes {
                return Err(DeviceError::failed(format!("fake: {bytes} bytes past the {} recorded", rec.bytes)));
            }
            // The link takes ceil(bytes / rate) nanoseconds; past `timeout` (the whole call's deadline, from when the link is free to this send) the send is short, by whole words (a short send is the caller's
            // to handle, not an error).
            let terms = ezsdr_radio::x3xx::ReplayTxTerms { tx_upload_bytes_per_s: config.link_bytes_per_s, tx_upload_fixed_ns: 0, tx_stop_held_samples: 0, tx_issue_lead_ns: 0, tx_prepare_ns: 0 };
            let (done, total) = (st.replay.link_sent, st.replay.link_sent + bytes);
            let need = (ezsdr_radio::replay::upload_ns(&terms, total) - ezsdr_radio::replay::upload_ns(&terms, done)) as u128;
            let (sent, transfer) = if need > timeout.as_nanos() {
                let words = (bytes as u128 * timeout.as_nanos() / need) as u64 / u64::from(info.word_bytes);
                ((words * u64::from(info.word_bytes) / SAMPLE_BYTES) as usize, timeout)
            } else {
                (samples.len(), Duration::from_nanos(need as u64))
            };
            let (sent, transfer) = if self.config.faults.contains(&FakeFault::ReplaySendShort(n)) {
                let word_samples = (u64::from(info.word_bytes) / SAMPLE_BYTES) as usize;
                let half = samples.len() / 2 / word_samples * word_samples;
                (half, transfer / 2)
            } else {
                (sent, transfer)
            };
            // One link: a send starts when the sends before it are through, as the native path's one send mutex has it (UR-3b), whichever port it is for.
            let at = self.host.now();
            let start = st.replay.link_free.max(at);
            st.replay.link_free = start + transfer;
            st.replay.link_sent += sent as u64 * SAMPLE_BYTES;
            let wait = start + transfer - at;
            if self.config.faults.contains(&FakeFault::ReplayUploadLost(n)) {
                let word_samples = (u64::from(info.word_bytes) / SAMPLE_BYTES) as usize;
                let half = samples.len() / 2 / word_samples * word_samples;
                Self::rp_land(&mut st, port, &samples[..half]);
                st.gone = true;
                self.marked_lost.store(true, std::sync::atomic::Ordering::Release);
                return Err(DeviceError { lost: true, message: "fake: the device is gone (lost in an upload)".to_owned(), device: None, reached: true });
            }
            if let Some(rec) = st.replay.rec[port].as_mut() {
                rec.reserved += sent as u64 * SAMPLE_BYTES;
            }
            (sent, wait, st.replay.rec_gen[port])
        };
        // The state lock is not held across the wait: another call (a poll, a STOP) goes through while a chunk is on the link.
        self.host.sleep(wait);
        let mut st = self.lock();
        self.lost(&st)?;
        if st.replay.rec_gen[port] != generation {
            return Err(DeviceError::failed("fake: the record changed while the chunk was on the link"));
        }
        // A send that moved nothing is UHD's `op_timeout` (error 47), as the native layer answers it: not a short send, not a loss (UR-3b).
        if sent == 0 && !samples.is_empty() {
            return Err(DeviceError::failed("fake: the upload send moved nothing within its timeout (UHD error 47, op_timeout)"));
        }
        // The readout's packets that arrived during the wait were read before these words are written.
        let now = self.fold_now(&mut st)?;
        self.rp_advance_rx(&mut st, now);
        let tail = self.config.replay.as_ref().map_or(0, |c| c.input_tail_ns);
        if tail > 0 {
            st.replay.rx.arrive_later(now + self.ticks_of(Duration::from_nanos(tail as u64)), port, samples[..sent].to_vec());
        } else {
            Self::rp_land(&mut st, port, &samples[..sent]);
        }
        Ok(sent)
    }

    /// An upload's samples reach the port's input, as a radio's words do.
    fn rp_land(st: &mut super::Fake, port: usize, samples: &[Iq]) {
        let replay = &mut st.replay;
        replay.rx.arrive(port, samples, &mut replay.dram);
    }

    pub(crate) fn rp_fullness(&self, port: usize) -> Result<u64, DeviceError> {
        let (mut st, info, _) = self.rp_enter("replay_fullness")?;
        Self::rp_port(&st, &info, port)?;
        let landed = st.replay.rx.fullness(port);
        if st.replay.rec[port].is_some_and(|r| landed == r.bytes) && !st.replay.short_fired[port] && self.config.faults.contains(&FakeFault::ReplayUploadShort(port)) {
            st.replay.short_fired[port] = true;
            return Ok(landed - u64::from(info.word_bytes));
        }
        Ok(landed)
    }

    pub(crate) fn rp_restart(&self, port: usize) -> Result<(), DeviceError> {
        let (mut st, info, _) = self.rp_enter("replay_record_restart")?;
        Self::rp_port(&st, &info, port)?;
        if let Some(rec) = st.replay.rec[port].as_mut() {
            rec.reserved = 0;
        }
        st.replay.rec_gen[port] += 1;
        if !matches!(Self::rp_role(&st, port), ReplayRole::Rx { .. }) {
            st.replay.booked.fill(false);
            st.replay.link_sent = 0;
        }
        st.replay.line.log.push(ReplayEvent::Restart { port });
        let replay = &mut st.replay;
        replay.rx.restart(port, &mut replay.dram);
        Ok(())
    }

    pub(crate) fn rp_play(&self, play: &ReplayPlay) -> Result<PlayOutcome, DeviceError> {
        let (mut st, info, now) = self.rp_enter("replay_play")?;
        let config = self.config.replay.clone().ok_or_else(|| no_replay().unsent())?;
        Self::rp_port(&st, &info, play.port).map_err(DeviceError::unsent)?;
        check_play(&info, play).map_err(DeviceError::unsent)?;
        let of_port = Self::rp_role(&st, play.port);
        check_connected(play.port, of_port != ReplayRole::Unused).map_err(DeviceError::unsent)?;
        let nth = st.replay.plays;
        st.replay.plays += 1;
        st.replay.line.advance(now);
        let ReplayRole::Tx { tx_channel, .. } = of_port else {
            // A receive port's play is the readout (no radio, so no report and no end to confirm); `at` is only the first packet's stamp.
            if self.config.faults.contains(&FakeFault::ReplayOpFailed(nth)) || !st.replay.rx.play(play, now, FIFO_DEPTH) {
                return Ok(PlayOutcome::QueueFull);
            }
            st.replay.line.log.push(ReplayEvent::Readout { port: play.port, offset_bytes: play.offset_bytes, num_samps: play.num_samps });
            return Ok(PlayOutcome::Queued);
        };
        if self.config.faults.contains(&FakeFault::ReplayOpFailed(nth)) || st.replay.line.unread(play.port, now) >= FIFO_DEPTH {
            return Ok(PlayOutcome::QueueFull);
        }
        // The rate is the port's channel's at play time, not at the open (the chain's length in ticks follows it).
        let rate = st.settings[1].get(tx_channel).map_or(1e6, |c| c.rate);
        let ratio = self.ratio(rate);
        // R11 (INFERRED): the Nth no-EOB command of the port, if a fault names it, finds the DRAM dry `after` into its run; the commands queued behind it go on.
        let earlier = st.replay.line.log.iter().filter(|e| matches!(e, ReplayEvent::Play { port, no_eob: true, .. } if *port == play.port)).count();
        let fault_after = self.config.faults.iter().find_map(|f| match f {
            FakeFault::ReplayDramUnderflow(p, after) if *p == play.port && earlier == 0 && !play.eob => Some(self.ticks_of(*after)),
            FakeFault::ReplayDramUnderflowNth(p, n, after) if *p == play.port && earlier == *n && !play.eob => Some(self.ticks_of(*after)),
            _ => None,
        });
        let first = play.offset_bytes / SAMPLE_BYTES;
        let garbage = (0..play.buffer_bytes / SAMPLE_BYTES).any(|i| !st.replay.dram.contains_key(&(first + i)));
        let early = config.starve_early_ticks.unwrap_or_else(|| starve_early_ticks(rate));
        let cmd = Cmd {
            id: 0,
            issue: now + config.issue_delay_ticks,
            num: play.num_samps as i64,
            at: play.at,
            eob: play.eob,
            ratio,
            early,
            packet: config.packet_samples as i64,
            limit: None,
            fault_after,
            offset_bytes: play.offset_bytes,
            buffer_bytes: play.buffer_bytes,
        };
        let id = st.replay.line.issue(play.port, cmd, now);
        st.replay.line.play_ids.push(id);
        // What the radio does with it (when it reaches the radio, where it starts and ends) is decided when it happens; `replay_log` fills the rest in.
        st.replay.line.log.push(ReplayEvent::Play {
            port: play.port,
            issue: now,
            dequeue: now,
            start: now,
            end: now,
            offset_bytes: play.offset_bytes,
            buffer_bytes: play.buffer_bytes,
            num_samps: play.num_samps,
            no_eob: !play.eob,
            garbage,
            time_ignored: false,
            dropped_first: false,
        });
        if self.config.faults.contains(&FakeFault::ReplayPlayUnanswered(nth)) {
            return Err(DeviceError::failed("fake: replay_play: the control response failed (UHD error 47, op_failed)"));
        }
        Ok(PlayOutcome::Queued)
    }

    pub(crate) fn rp_stop(&self, port: usize) -> Result<(), DeviceError> {
        let (mut st, info, now) = self.rp_enter("replay_stop")?;
        Self::rp_port(&st, &info, port)?;
        let ratio = self.rp_ratio(&st, port);
        st.replay.line.advance(now);
        let acts = now + st.replay.line.stop_delay;
        st.replay.line.stop(port, acts, ratio);
        st.replay.rx.stop_readout(port);
        Ok(())
    }

    pub(crate) fn rp_poll(&self) -> Result<ReplayPoll, DeviceError> {
        let (mut st, _, now) = self.rp_enter("replay_poll")?;
        if st.replay.roles.is_none() {
            return Err(DeviceError::failed("fake: Replay is not open"));
        }
        st.replay.line.advance(now);
        let drained = st.replay.line.drain();
        let mut poll = ReplayPoll::from_drained(drained);
        poll.record = st.replay.rx.drain_reports();
        Ok(poll)
    }

    pub(crate) fn rp_rx_start(&self, port: usize, radio_samples: u64, at: i64) -> Result<(), DeviceError> {
        let (mut st, info, now) = self.rp_enter("replay_rx_start")?;
        Self::rp_port(&st, &info, port)?;
        check_rx_count(radio_samples)?;
        let ReplayRole::Rx { slot, frontend, rx_channel } = Self::rp_role(&st, port) else {
            return Err(DeviceError::failed(format!("UR-3b: Replay port {port} has no receive role")));
        };
        let ratio = self.ratio(st.settings[0].get(rx_channel).map_or(1e6, |c| c.rate));
        let ratio = if self.config.faults.contains(&FakeFault::ReplayHalfDecimation) { (ratio / 2).max(1) } else { ratio };
        st.replay.line.log.push(ReplayEvent::RadioStart { slot, frontend, samples: radio_samples, at });
        if !st.replay.rx.start((slot, frontend), at, radio_samples / ratio as u64, ratio, now) {
            return Err(DeviceError::failed(format!("fake: the radio of Replay port {port} already has a command")));
        }
        Ok(())
    }

    pub(crate) fn rp_recv(&self, port: usize, buf: &mut [Iq], timeout: Duration) -> Result<ReplayRecv, DeviceError> {
        let nth = {
            let (mut st, info, _) = self.rp_enter("replay_recv")?;
            Self::rp_port(&st, &info, port)?;
            if !matches!(Self::rp_role(&st, port), ReplayRole::Rx { .. }) {
                return Err(DeviceError::failed(format!("UR-3b: Replay port {port} has no receive role")));
            }
            check_recv_buffer(buf.len(), self.config.replay.as_ref().map_or(0, |c| c.rx_recv_max))?;
            st.replay.line.log.push(ReplayEvent::Recv { port });
            let nth = st.replay.recvs;
            st.replay.recvs += 1;
            if self.config.faults.contains(&FakeFault::ReplayRecvLost(nth)) {
                st.gone = true;
                self.lost(&st)?;
            }
            nth
        };
        // As the native call: UHD waits in whole milliseconds, and never not at all.
        let wait = timeout.max(Duration::from_millis(1));
        if self.config.faults.contains(&FakeFault::ReplayRecvTimeout(nth)) {
            self.host.sleep(wait);
            return Ok(ReplayRecv::Timeout);
        }
        let deadline = self.host.now() + wait;
        loop {
            // The state lock is held for a look only, never across the wait.
            let (now, next) = {
                let mut st = self.lock();
                self.lost(&st)?;
                let now = self.fold_now(&mut st)?;
                self.rp_advance_rx(&mut st, now);
                if let Some(packet) = st.replay.rx.take(port) {
                    if self.config.faults.contains(&FakeFault::ReplayRecvSequence(nth)) {
                        return Ok(ReplayRecv::Sequence);
                    }
                    buf[..packet.data.len()].copy_from_slice(&packet.data);
                    let wrong = i64::from(self.config.faults.contains(&FakeFault::ReplayRecvWrongTime(nth)));
                    return Ok(ReplayRecv::Packet { samples: packet.data.len(), tick: packet.tick.map(|t| t + wrong), eob: packet.eob });
                }
                (now, st.replay.rx.next_arrival())
            };
            let left = deadline.saturating_sub(self.host.now());
            if left.is_zero() {
                return Ok(ReplayRecv::Timeout);
            }
            let step = next.map_or(Duration::from_millis(1), |t| Duration::from_nanos(((i128::from(t - now) * 1_000_000_000) / i128::from(self.mcr())).max(1_000) as u64));
            // Never more than a millisecond: a play, a STOP or a loss made meanwhile is seen at the next look.
            self.host.sleep(step.min(left).min(Duration::from_millis(1)));
        }
    }

    /// The next process's device on `old`'s hardware (tests): the DRAM, the record ranges, the ports' inputs, the readouts and the receive radios go on; the handle and the roles are new.
    #[cfg(test)]
    pub(crate) fn reopened(old: &FakeDevice) -> FakeDevice {
        let mut config = old.config.clone();
        if let Some(replay) = config.replay.as_mut() {
            replay.left_recording.clear();
            replay.left_input.clear();
            replay.left_playing.clear();
        }
        let new = FakeDevice::on_clock(config, old.host.clone());
        {
            let (from, mut st) = (old.lock(), new.lock());
            (st.zero, st.offset, st.pps_edge, st.pps_last) = (from.zero, from.offset, from.pps_edge, from.pps_last);
            st.replay.dram = from.replay.dram.clone();
            st.replay.rec = (0..from.replay.rec.len()).map(|p| from.replay.rec[p].map(|r| Rec { reserved: from.replay.rx.fullness(p), ..r })).collect();
            st.replay.rx = from.replay.rx.clone();
        }
        new
    }

    /// Words of the last process that reach port `port`'s input `after` from now (tests).
    #[cfg(test)]
    pub(crate) fn arrive_old_words(&self, port: usize, after: Duration, samples: Vec<Iq>) {
        let mut st = self.lock();
        let due = self.fold_now(&mut st).expect("a count in range") + self.ticks_of(after);
        st.replay.rx.arrive_later(due, port, samples);
    }

    /// Writes the DRAM directly (tests).
    #[cfg(test)]
    pub(crate) fn replay_fill(&self, offset_bytes: u64, samples: &[Iq]) {
        let mut st = self.lock();
        // What has arrived by now was read before the overwrite.
        let now = self.fold_now(&mut st).expect("a count in range");
        self.rp_advance_rx(&mut st, now);
        st.replay.dram.extend(samples.iter().enumerate().map(|(i, s)| (offset_bytes / SAMPLE_BYTES + i as u64, *s)));
    }

    /// The block's connections in the form `UhdDevice::replay_routes` lists them (the rehearsal of `hw_8c_replay_roles`): a transmit port to its radio, a receive port from its radio through its DDC.
    pub fn replay_routes(&self) -> String {
        let st = self.lock();
        let edges = st.replay.roles.iter().flatten().enumerate().map(|(port, role)| match *role {
            ReplayRole::Unused => String::new(),
            ReplayRole::Tx { slot, .. } => format!("0/Replay#0:{port} -> 0/Radio#{slot}:0\n"),
            ReplayRole::Rx { slot, frontend, .. } => format!("0/Radio#{slot}:{frontend} -> 0/DDC#{slot}:{frontend}\n0/DDC#{slot}:{frontend} -> 0/Replay#0:{port}\n"),
        });
        edges.collect()
    }

    /// The block's log, oldest first, with each `Play` filled in with what became of it: the timeline cloned and advanced to a horizon past every end, on the assumption that nothing else is issued (tests).
    #[cfg(test)]
    pub(crate) fn replay_log(&self) -> Vec<ReplayEvent> {
        let mut st = self.lock();
        let _ = self.fold(&mut st);
        let line = Self::rp_resolved(&st.replay.line);
        let mut nth = 0;
        st.replay
            .line
            .log
            .iter()
            .cloned()
            .map(|e| match e {
                ReplayEvent::Play { port, issue, offset_bytes, buffer_bytes, num_samps, no_eob, garbage, .. } => {
                    let r = line.res[st.replay.line.play_ids[nth] as usize - 1];
                    nth += 1;
                    ReplayEvent::Play {
                        port,
                        issue,
                        dequeue: r.arrive,
                        start: r.start,
                        end: r.end,
                        offset_bytes,
                        buffer_bytes,
                        num_samps,
                        no_eob,
                        garbage,
                        time_ignored: r.time_ignored,
                        dropped_first: r.dropped_first,
                    }
                }
                other => other,
            })
            .collect()
    }

    #[cfg(test)]
    fn rp_resolved(line: &Line) -> Line {
        let mut line = line.clone();
        line.advance(i64::MAX / 8);
        line
    }

    /// The sample the receive radio of channel `chan` takes at device tick `tick`, `ratio` ticks a sample: what a record holds there (tests).
    #[cfg(test)]
    pub(crate) fn rx_content(&self, chan: usize, tick: i64, ratio: i64) -> Iq {
        let st = self.lock();
        self.sample_at(&st, chan, tick, ratio, (None, None))
    }

    /// Writes the DRAM from byte `offset_bytes` (tests).
    #[cfg(test)]
    pub(crate) fn replay_poke(&self, offset_bytes: u64, samples: &[Iq]) {
        let mut st = self.lock();
        for (i, sample) in samples.iter().enumerate() {
            st.replay.dram.insert(offset_bytes / SAMPLE_BYTES + i as u64, *sample);
        }
    }

    /// `n` samples of the DRAM from byte `offset_bytes`, `None` where nothing was ever written (tests).
    #[cfg(test)]
    pub(crate) fn replay_dram(&self, offset_bytes: u64, n: usize) -> Vec<Option<Iq>> {
        let st = self.lock();
        (0..n as u64).map(|i| st.replay.dram.get(&(offset_bytes / SAMPLE_BYTES + i)).copied()).collect()
    }

    /// The `k`th sample port `port` emits, read from the DRAM as it is now: the port's commands in order (a STOP's purged ones are gone, a cut one ends where it was cut), each reading its own region cyclically
    /// from its own base after the packet it dropped, so a command that is not a whole number of buffers restarts the buffer at the seam (`axis_replay.v:906`) (tests).
    #[cfg(test)]
    pub(crate) fn replay_emitted(&self, port: usize, k: u64) -> Option<Iq> {
        let mut st = self.lock();
        let _ = self.fold(&mut st);
        let line = Self::rp_resolved(&st.replay.line);
        drop(st);
        let mut before = 0;
        for c in line.res.iter().filter(|c| c.port == port && c.buffer_bytes != 0) {
            let n = ((c.end - c.start).max(0) as u64).div_ceil(c.ratio as u64);
            if k < before + n {
                let cycle = c.buffer_bytes / SAMPLE_BYTES;
                return self.replay_dram(c.offset_bytes + (c.skip as u64 + k - before) % cycle * SAMPLE_BYTES, 1)[0];
            }
            before += n;
        }
        None
    }

    /// Whether port `port` has a command streaming right now (tests).
    #[cfg(test)]
    pub(crate) fn replay_playing(&self, port: usize) -> bool {
        let mut st = self.lock();
        let now = self.fold_now(&mut st).unwrap_or(i64::MAX);
        st.replay.line.advance(now);
        match &st.replay.line.ports[port].radio {
            Radio::Tx(r) => r.start <= now && now < r.end,
            Radio::Cont { .. } => true,
            _ => false,
        }
    }

    /// The first port that has not confirmed its end, and the flag cleared so that the drop does not fail the test that leaves a port playing on purpose (UR-33d), like `take_abort`.
    pub fn take_replay_unconfirmed(&self) -> Option<usize> {
        let mut st = self.lock();
        st.replay.check_drop = false;
        let now = self.fold_now(&mut st).unwrap_or(i64::MAX);
        st.replay.unconfirmed(now)
    }

    /// Whether the state lock is free right now (tests: a call that sleeps must not hold it).
    #[cfg(test)]
    pub(crate) fn state_is_free(&self) -> bool {
        self.state.try_lock().is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::device::{Device, Dir, FakeConfig, Settings};
    use crate::host::{ClockMode, Driver};
    use crate::replay::ReplayWatch;

    const MIB: u64 = 1 << 20;
    /// Device ticks of one microsecond at 200 MHz, which is one sample at 1 MS/s.
    const US: i64 = 200;

    /// The TimeErrors of a drop that began at `c`: `n` of them, 2 034 ticks apart (F13).
    fn tes(c: i64, n: i64) -> Vec<TxReport> {
        (0..n).map(|k| TxReport { code: TxCode::TimeError, tick: Some(c + 2034 * k), channel: 0 }).collect()
    }

    /// What one poll returns of `all` reports made since the last one: the queue holds 128, the newest (U6).
    fn newest(mut all: Vec<TxReport>) -> Vec<TxReport> {
        all.drain(..all.len().saturating_sub(128));
        all
    }

    // Every test drives the manual host clock from the test thread and moves it with `advance_for_test`: no sleep or park off a participant (mech `wall-clock-test-oracle`).

    fn with(replay: Option<FakeReplayConfig>, faults: Vec<FakeFault>) -> (Arc<FakeDevice>, Driver) {
        let d = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, faults, replay, ..FakeConfig::default() }));
        let drive = d.host().drive();
        d.set_time_now(0).unwrap();
        // Most tests leave a port playing; the drop check has its own tests (rp2_30), which build their fakes with `checked`.
        let _ = d.take_replay_unconfirmed();
        (d, drive)
    }

    fn checked() -> (Arc<FakeDevice>, Driver) {
        let d = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, replay: Some(small()), ..FakeConfig::default() }));
        let drive = d.host().drive();
        d.set_time_now(0).unwrap();
        d.replay_open(&both()).unwrap();
        (d, drive)
    }

    /// The transmit role of port `p`: channel `p`, slot `p`.
    fn tx(p: usize) -> ReplayRole {
        ReplayRole::Tx { slot: p, tx_channel: p }
    }

    fn both() -> [ReplayRole; 2] {
        [tx(0), tx(1)]
    }

    fn small() -> FakeReplayConfig {
        FakeReplayConfig { mem_bytes: 4 * MIB, ..FakeReplayConfig::default() }
    }

    fn dev(faults: Vec<FakeFault>) -> (Arc<FakeDevice>, Driver) {
        with(Some(small()), faults)
    }

    /// Open with port 0 for transmit channel 0 (slot A) and port 1 for channel 1 (slot B).
    fn ready(faults: Vec<FakeFault>) -> (Arc<FakeDevice>, Driver) {
        let (d, g) = dev(faults);
        d.replay_open(&both()).unwrap();
        (d, g)
    }

    fn ready_with(config: FakeReplayConfig) -> (Arc<FakeDevice>, Driver) {
        let (d, g) = with(Some(config), vec![]);
        d.replay_open(&both()).unwrap();
        (d, g)
    }

    fn tick(d: &FakeDevice) -> i64 {
        d.time_now().unwrap()
    }

    fn advance_us(d: &FakeDevice, us: u64) {
        d.host().advance_for_test(Duration::from_micros(us));
    }

    fn ramp(n: usize, base: i16) -> Vec<Iq> {
        (0..n).map(|i| [base.wrapping_add(i as i16), (i as i16).wrapping_neg()]).collect()
    }

    fn upload(d: &FakeDevice, port: usize, offset: u64, samples: &[Iq]) {
        d.replay_record(port, offset, samples.len() as u64 * 4).unwrap();
        assert_eq!(d.replay_send(port, samples, Duration::from_secs(1)).unwrap(), samples.len());
        assert_eq!(d.replay_fullness(port).unwrap(), samples.len() as u64 * 4);
    }

    fn play(port: usize, offset_bytes: u64, buffer_bytes: u64, num_samps: u64, at: Option<i64>, eob: bool) -> ReplayPlay {
        ReplayPlay { port, offset_bytes, buffer_bytes, num_samps, at, eob }
    }

    fn plays(d: &FakeDevice) -> Vec<ReplayEvent> {
        d.replay_log().into_iter().filter(|e| matches!(e, ReplayEvent::Play { .. })).collect()
    }

    fn span(e: &ReplayEvent) -> (i64, i64, i64) {
        match e {
            ReplayEvent::Play { issue, start, end, .. } => (*issue, *start, *end),
            other => panic!("not a play: {other:?}"),
        }
    }

    fn set_rate(d: &FakeDevice, rate: f64) {
        for chan in 0..2 {
            d.apply(Dir::Tx, chan, &Settings { rate: Some(rate), ..Settings::default() }).unwrap();
        }
    }

    #[test]
    fn rp2_01_open_stops_every_port_after_discovery() {
        let (d, _g) = dev(vec![]);
        // Nothing may be used before the open, and a refused call writes nothing.
        let early = d.replay_rx_stop(None).unwrap_err();
        assert!(!early.lost);
        assert!(d.replay_log().is_empty());
        advance_us(&d, 7);
        let t = tick(&d);
        assert_eq!(d.replay_open(&both()).unwrap(), ReplayInfo { mem_bytes: 4 * MIB, word_bytes: 8, ports: 2, rx_packet: None, rx_recv_max: None });
        let radio = |slot| ReplayEvent::RadioStop { slot, frontend: 0 };
        assert_eq!(
            d.replay_log(),
            vec![ReplayEvent::Open { roles: both().to_vec() }, ReplayEvent::Stop { port: 0, tick: t }, ReplayEvent::Stop { port: 1, tick: t }, radio(0), radio(1)],
            "info, then STOP of port 0 and of port 1 and of each receive radio"
        );
        let (one, _g1) = with(Some(FakeReplayConfig { ports: 1, ..small() }), vec![]);
        one.replay_open(&[tx(0)]).unwrap();
        assert_eq!(one.replay_log().iter().filter(|e| matches!(e, ReplayEvent::Stop { .. })).count(), 1);
    }

    #[test]
    fn rp2_02_info_gives_the_block_registers() {
        let (d, _g) = with(Some(FakeReplayConfig { mem_bytes: 8 * MIB, word_bytes: 16, ports: 1, ..small() }), vec![]);
        assert_eq!(d.replay_open(&[tx(0)]).unwrap(), ReplayInfo { mem_bytes: 8 * MIB, word_bytes: 16, ports: 1, rx_packet: None, rx_recv_max: None });
        // The default is the X300 HG block, and the Mock's plan (8c-1) reads the same numbers from it.
        let (x, _g) = with(Some(FakeReplayConfig::default()), vec![]);
        let info = x.replay_open(&both()).unwrap();
        let plan = |tx| ezsdr_radio::replay::plan_dram(info.mem_bytes, u64::from(info.word_bytes), tx, 0, info.ports as u64);
        assert_eq!(plan(1).unwrap().repeat_max_samples(), 268_427_264);
        assert_eq!(plan(2).unwrap().repeat_max_samples(), 134_213_632);
        assert_eq!(plan(3), Err(ezsdr_radio::replay::DramRefusal::PortsExceeded { needed: 3, ports: 2 }));
    }

    #[test]
    fn rp2_03_a_send_takes_its_bytes_over_the_link() {
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, 3 * MIB).unwrap();
        let chunk = vec![[1i16, 2]; (MIB / 4) as usize];
        // 1 MiB at 380 MB/s is 2 759 410.5 ns: the booking's k-th MiB ends at the ceiling of k MiB (RM-40's `upload_ns` of the whole), never the floor and not a ceiling for each chunk.
        let upto = |k: u64| (u128::from(k * MIB) * 1_000_000_000).div_ceil(380_000_000) as u64;
        assert_ne!(u128::from(MIB) * 1_000_000_000 % 380_000_000, 0);
        for k in 1..=3u64 {
            let before = d.host().now();
            assert_eq!(d.replay_send(0, &chunk, Duration::from_secs(1)).unwrap(), chunk.len());
            assert_eq!(d.host().now() - before, Duration::from_nanos(upto(k) - upto(k - 1)), "send {k} ends at the cumulative ceiling");
            assert_eq!(d.replay_fullness(0).unwrap(), k * MIB);
        }
    }

    #[test]
    fn rp2_03d_a_booking_takes_c_plus_one_ceiling_whatever_its_port_order() {
        // UR-33b: every booking, ports listed [1, 0] twice and then port 1 alone, takes `C + ceil(bytes / U)` of the booking's bytes; the second booking does not continue the first's ceiling.
        let fixed = 10_000_000u64;
        let (d, _g) = ready_with(FakeReplayConfig { upload_fixed_ns: fixed as i64, ..small() });
        let chunk = vec![[1i16, 2]; (MIB / 4) as usize];
        let upto = |bytes: u64| (u128::from(bytes) * 1_000_000_000).div_ceil(380_000_000) as u64;
        for (ports, name) in [(vec![1usize, 0], "[1, 0]"), (vec![1, 0], "[1, 0] again"), (vec![1], "port 1 alone"), (vec![1], "port 1 alone again")] {
            let before = d.host().now();
            for port in &ports {
                d.replay_record(*port, 0, MIB).unwrap();
                d.replay_send(*port, &chunk, Duration::from_secs(1)).unwrap();
            }
            assert_eq!(d.host().now() - before, Duration::from_nanos(fixed + upto(ports.len() as u64 * MIB)), "{name}");
            advance_us(&d, 1_000);
        }
    }

    #[test]
    fn rp2_03b_the_state_lock_is_free_while_a_chunk_is_on_the_link() {
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, MIB).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let sender = d.clone();
        d.host()
            .spawn("sender", move || {
                let chunk = vec![[0i16, 0]; (MIB / 4) as usize];
                let _ = done.send(sender.replay_send(0, &chunk, Duration::from_secs(1)));
            })
            .unwrap();
        // The test thread is a busy participant, so the clock cannot reach the sender's deadline: the sender stays inside its wait for as long as the assertions need.
        let started = std::time::Instant::now();
        while d.host().blocked() < 1 {
            assert!(started.elapsed() < Duration::from_secs(10), "the sender never reached its wait");
            std::thread::yield_now();
        }
        assert!(d.state_is_free(), "the state lock is not held across the wait");
        assert!(d.replay_poll().unwrap().reports.is_empty(), "another call goes through meanwhile");
        d.host().sleep(Duration::from_millis(10));
        assert_eq!(result.recv_timeout(Duration::from_secs(10)).expect("the send's result").unwrap(), (MIB / 4) as usize);
        assert_eq!(d.replay_fullness(0).unwrap(), MIB);
    }

    #[test]
    fn rp2_04_fullness_short_and_failed_uploads() {
        let (d, _g) = ready(vec![FakeFault::ReplayUploadShort(0)]);
        upload_after_short(&d);
        let (d, _g) = ready(vec![FakeFault::ReplayUploadFails(1)]);
        d.replay_record(0, 0, 4096 * 3).unwrap();
        let chunk = ramp(1024, 5);
        d.replay_send(0, &chunk, Duration::from_secs(1)).unwrap();
        let err = d.replay_send(0, &chunk, Duration::from_secs(1)).unwrap_err();
        assert!(!err.lost, "{err:?}");
        assert_eq!(d.replay_fullness(0).unwrap(), 4096, "the first chunk's bytes stay landed, the failed one's do not");
        assert_eq!(d.replay_dram(0, 1024), chunk.iter().map(|s| Some(*s)).collect::<Vec<_>>());
        d.replay_record_restart(0).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), 0);
        d.replay_record(0, 0, 4096).unwrap();
        d.replay_send(0, &chunk, Duration::from_secs(1)).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), 4096, "a new record starts clean");
    }

    fn upload_after_short(d: &FakeDevice) {
        d.replay_record(0, 0, 4096).unwrap();
        d.replay_send(0, &ramp(1024, 0), Duration::from_secs(1)).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), 4096 - 8, "short once: one word fewer than has landed");
        assert_eq!(d.replay_fullness(0).unwrap(), 4096);
    }

    #[test]
    fn rp2_05_a_play_over_unwritten_bytes_is_garbage() {
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, 4096).unwrap();
        d.replay_send(0, &ramp(512, 0), Duration::from_secs(1)).unwrap();
        let garbage = |d: &FakeDevice| match plays(d).last() {
            Some(ReplayEvent::Play { garbage, .. }) => *garbage,
            other => panic!("{other:?}"),
        };
        assert_eq!(d.replay_play(&play(0, 0, 4096, 1024, None, true)).unwrap(), PlayOutcome::Queued);
        assert!(garbage(&d), "half the region was never written");
        d.replay_send(0, &ramp(512, 512), Duration::from_secs(1)).unwrap();
        d.replay_play(&play(0, 0, 4096, 1024, None, true)).unwrap();
        assert!(!garbage(&d), "fully written");
    }

    #[test]
    fn rp2_05b_dram_is_shared() {
        let (d, _g) = ready(vec![]);
        // The region at the top of the memory, uploaded through port 0 and played by port 1 with no second upload.
        let top = 4 * MIB - 4000;
        let zero = ramp(1000, 100);
        upload(&d, 0, top, &zero);
        d.replay_play(&play(1, top, 4000, 1000, None, true)).unwrap();
        assert!(matches!(plays(&d).last(), Some(ReplayEvent::Play { garbage: false, .. })));
        // Port 1 records over it: the overwrite is visible to what port 0 plays.
        let over = ramp(1000, -500);
        upload(&d, 1, top, &over);
        assert_eq!(d.replay_emitted(1, 3), Some(over[3]));
        // Adjacent aligned regions each play their own content.
        let (a, b) = (ramp(1000, 1), ramp(1000, 2000));
        upload(&d, 0, 0, &a);
        upload(&d, 1, 4000, &b);
        d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
        d.replay_play(&play(1, 4000, 4000, 1000, None, true)).unwrap();
        // Port 1's first command (the top region) is 1000 samples, so its second command's first sample is index 1000.
        assert_eq!((d.replay_emitted(0, 999), d.replay_emitted(1, 1000)), (Some(a[999]), Some(b[0])));
        assert_ne!(a[999], b[0]);
    }

    #[test]
    fn rp2_06_the_queue_has_32_unread() {
        let (d, _g) = ready(vec![]);
        let next = |d: &FakeDevice, port| d.replay_play(&play(port, 0, 4000, 1_000_000, None, false)).unwrap();
        let t = tick(&d);
        // One command timed 10 ms ahead: the block takes it at once and waits for `at`; it is the active command, not a pending one. It is longer than the 66 560-sample read-ahead, so the block reads nothing
        // behind it and every later command is unread (a short one would be read at once and leave the FIFO: rp2_t_25).
        assert_eq!(d.replay_play(&play(0, 0, 4000, 100_000, Some(t + 10_000 * US), false)).unwrap(), PlayOutcome::Queued);
        for i in 0..32 {
            assert_eq!(next(&d, 0), PlayOutcome::Queued, "pending {i}");
        }
        assert_eq!(next(&d, 0), PlayOutcome::QueueFull, "the 33rd");
        // Port 1 holds 3 pending of its own.
        for _ in 0..4 {
            assert_eq!(next(&d, 1), PlayOutcome::Queued);
        }
        // STOP is accepted with the FIFO full, purges port 0's pending commands only, and its space is back.
        d.replay_stop(0).unwrap();
        assert_eq!(next(&d, 0), PlayOutcome::Queued, "after the STOP");
        for _ in 0..29 {
            assert_eq!(next(&d, 1), PlayOutcome::Queued);
        }
        assert_eq!(next(&d, 1), PlayOutcome::QueueFull, "port 1 kept its 3 pending: 3 + 29 = 32");
        // A dequeue frees a slot: past the first command's end the second is active and one slot is free.
        let (d, _g) = ready(vec![]);
        let t = tick(&d);
        d.replay_play(&play(0, 0, 4000, 100_000, Some(t + 10_000 * US), false)).unwrap();
        for _ in 0..32 {
            next(&d, 0);
        }
        assert_eq!(next(&d, 0), PlayOutcome::QueueFull);
        advance_us(&d, 10_000 + 100_000 + 1);
        assert_eq!(next(&d, 0), PlayOutcome::Queued, "a slot is free once the second command is dequeued");
        assert_eq!(next(&d, 0), PlayOutcome::QueueFull);
    }

    #[test]
    fn rp2_07_op_failed_fault() {
        let (d, _g) = ready(vec![FakeFault::ReplayOpFailed(0)]);
        let p = play(0, 0, 4000, 1000, None, false);
        assert_eq!(d.replay_play(&p).unwrap(), PlayOutcome::QueueFull, "the FIFO is empty and the answer is still full");
        assert!(plays(&d).is_empty(), "nothing was queued");
        assert_eq!(d.replay_play(&p).unwrap(), PlayOutcome::Queued);
        let (issue, start, _) = span(&plays(&d)[0]);
        assert_eq!(start, issue, "no slot was consumed by the refused one");
    }

    /// A chain of commands over one 1 000-sample buffer, each a second long at 1 MS/s; returns the start tick of the first.
    fn chain_setup(d: &FakeDevice) -> i64 {
        upload(d, 0, 0, &ramp(1000, 7));
        let t0 = tick(d) + 1_000 * US;
        d.replay_play(&play(0, 0, 4000, 1_000_000, Some(t0), false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        t0
    }

    #[test]
    fn rp2_08_n1_a_chain_abuts() {
        let (d, _g) = ready(vec![]);
        let t0 = chain_setup(&d);
        for _ in 0..30 {
            advance_us(&d, 1_000_000);
            d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        }
        let log = plays(&d);
        assert_eq!(log.len(), 32);
        assert_eq!(span(&log[0]).1, t0, "the first command starts at its `at`");
        for (k, e) in log.iter().enumerate() {
            let (_, start, end) = span(e);
            assert_eq!(end - start, 1_000_000 * US, "command {k}: 1 s of samples");
            if k > 0 {
                assert_eq!(start, span(&log[k - 1]).2, "command {k} starts exactly where the last one ended");
            }
            if let ReplayEvent::Play { num_samps, .. } = e {
                assert_eq!(num_samps % 1000, 0, "a whole number of periods, so the phase never restarts");
            }
        }
        let buffer = ramp(1000, 7);
        for k in [0u64, 999, 1000, 999_999, 1_000_000, 1_000_001] {
            assert_eq!(d.replay_emitted(0, k), Some(buffer[(k % 1000) as usize]), "sample {k}, and the continuation across the seam");
        }
        assert!(d.replay_poll().unwrap().reports.is_empty(), "a chain that is fed starves never");
    }

    #[test]
    fn rp2_08b_sub_period_parts() {
        let (d, _g) = ready(vec![]);
        let (p1, p2) = (ramp(500, 10), ramp(250, 3000));
        upload(&d, 0, 0, &p1);
        upload(&d, 0, 2000, &p2);
        let t0 = tick(&d) + 100 * US;
        d.replay_play(&play(0, 0, 2000, 500, Some(t0), false)).unwrap();
        d.replay_play(&play(0, 2000, 1000, 250, None, false)).unwrap();
        let log = plays(&d);
        assert_eq!(span(&log[1]).1, span(&log[0]).2, "no seam between the parts");
        assert!(matches!(log[0], ReplayEvent::Play { offset_bytes: 0, buffer_bytes: 2000, .. }));
        assert!(matches!(log[1], ReplayEvent::Play { offset_bytes: 2000, buffer_bytes: 1000, .. }));
        assert_eq!((d.replay_emitted(0, 7), d.replay_emitted(0, 500 + 7)), (Some(p1[7]), Some(p2[7])), "each command reads its own region");
    }

    #[test]
    fn rp2_09_n1_a_late_refill_starves() {
        // U14 (VERIFIED, 30 trials, X300 #1, one port, lease 0.2 s x 2 in the records, here 1 s commands: the UNDERFLOW arrives a constant number of ticks before the computed end, per rate; the 1 s lease is INFERRED).
        for (rate, early) in [(1e6, 1_342), (10e6, 814), (200e6, 1_198)] {
            let (d, _g) = ready(vec![]);
            set_rate(&d, rate);
            let num = rate as u64;
            upload(&d, 0, 0, &ramp(1000, 0));
            let t0 = tick(&d) + 1_000 * US;
            d.replay_play(&play(0, 0, 4000, num, Some(t0), false)).unwrap();
            d.replay_play(&play(0, 0, 4000, num, None, false)).unwrap();
            let end = t0 + 2 * (200_000_000 / rate as i64) * num as i64;
            let reported = end - early;
            // Up to the last whole microsecond before the report: nothing yet; one more and it is due (the device's tick is not on the microsecond grid after an upload).
            advance_us(&d, ((reported - tick(&d) - 1).div_euclid(US)) as u64);
            assert!(tick(&d) < reported);
            assert!(d.replay_poll().unwrap().reports.is_empty(), "rate {rate}: before the report");
            advance_us(&d, 1);
            let poll = d.replay_poll().unwrap();
            assert_eq!(poll.reports, vec![TxReport { code: TxCode::Underflow, tick: Some(reported), channel: 0 }], "rate {rate}: one UNDERFLOW, {early} ticks before the end, not at it");
            assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { port: 0, tick, queued_after: 0, .. } if *tick == reported)), "no command was queued behind it");
            advance_us(&d, 2_000_000);
            assert!(d.replay_poll().unwrap().reports.is_empty(), "rate {rate}: no EOB ACK, nothing more");
        }
    }

    #[test]
    fn rp2_09b_a_refill_after_the_chain_ran_dry_starts_when_it_is_sent() {
        // The first command is longer than a packet, so the DUC has lost the time when it ends (2a-3: a single timed packet would leave it stamping, rp2_t_04): the refill streams at once, nothing dropped.
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp(1000, 0));
        let t0 = tick(&d) + 100 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(t0), false)).unwrap();
        let end0 = t0 + 4000 * US;
        advance_us(&d, 5_000);
        let late = tick(&d);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1, "the chain starved");
        d.replay_play(&play(0, 0, 4000, 4000, None, false)).unwrap();
        let (issue, start, end) = span(&plays(&d)[1]);
        assert_eq!((issue, start, end), (late, late, late + 4000 * US), "it starts when it was sent, not at the old end ({end0})");
        assert!(matches!(plays(&d)[1], ReplayEvent::Play { dropped_first: false, time_ignored: false, .. }));
        advance_us(&d, 4_100);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(end - 1_342), channel: 0 }], "the refill starves at its own end");
        // Sent after the UNDERFLOW's tick but before the end (3 us short of it): still a starvation; the command waits for the old end and then streams at once.
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp(1000, 0));
        let t0 = tick(&d) + 100 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(t0), false)).unwrap();
        let end0 = t0 + 4000 * US;
        advance_us(&d, 100 + 4000 - 3);
        assert_eq!(tick(&d), end0 - 3 * US);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        assert_eq!(span(&plays(&d)[1]).1, end0, "the second command waits for the first's end");
        assert!(matches!(plays(&d)[1], ReplayEvent::Play { dropped_first: false, .. }), "the starvation was reported at end - 1 342: the DUC has no time, nothing is dropped");
        advance_us(&d, 10);
        let reports = d.replay_poll().unwrap().reports;
        assert_eq!(reports.len(), 1, "the refill was too late for the block: one UNDERFLOW");
        assert_eq!(reports[0].tick, Some(end0 - 1_342));
        assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { queued_after: 0, .. })));
    }

    #[test]
    fn rp2_10_a_chain_at_two_rates() {
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp(1000, 0));
        // Connected at 1 MS/s; the rate changes afterwards, and the command's length follows the rate at play time.
        set_rate(&d, 200e6);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        set_rate(&d, 1e6);
        d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
        let log = plays(&d);
        let ((_, s0, e0), (_, s1, e1)) = (span(&log[0]), span(&log[1]));
        assert_eq!((e0 - s0, e1 - s1), (1000, 1000 * US));
    }

    #[test]
    fn rp2_11_the_open_wires_each_port_to_its_slot() {
        // The destination radio is named by the role's slot, never by the port: A+B, then a reordered markup, then B alone; a port with no role is not played.
        let routes = |spec: &str, roles: &[ReplayRole]| {
            let (d, _g) = dev(vec![]);
            d.set_subdev_spec(Dir::Tx, spec).unwrap();
            d.replay_open(roles).unwrap();
            d.replay_routes()
        };
        let role = |slot, tx_channel| ReplayRole::Tx { slot, tx_channel };
        assert_eq!(routes("A:0 B:0", &[role(0, 0), role(1, 1)]), "0/Replay#0:0 -> 0/Radio#0:0\n0/Replay#0:1 -> 0/Radio#1:0\n");
        assert_eq!(routes("B:0 A:0", &[role(1, 0), role(0, 1)]), "0/Replay#0:0 -> 0/Radio#1:0\n0/Replay#0:1 -> 0/Radio#0:0\n");
        assert_eq!(routes("B:0", &[role(1, 0)]), "0/Replay#0:0 -> 0/Radio#1:0\n");
        let (d, _g) = dev(vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        assert!(d.replay_play(&play(1, 0, 4000, 1000, None, true)).unwrap_err().message.contains("not connected"));
    }

    /// Plays `n` EOB commands of 100 samples on `port`, back to back, and moves the clock past the last ACK.
    fn flood(d: &FakeDevice, port: usize, n: usize) {
        for _ in 0..n {
            assert_eq!(d.replay_play(&play(port, 0, 4000, 100, None, true)).unwrap(), PlayOutcome::Queued);
            advance_us(d, 100);
        }
        advance_us(d, 1_000);
    }

    #[test]
    fn rp2_12_f4_the_shared_queue_drops_its_oldest() {
        // 130 reports with no poll: one block-wide queue of 128, so the two OLDEST go, whichever port they belong to; a port-0 flood loses port 1's old confirmation.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(1, 0, 4000, 100, None, true)).unwrap();
        advance_us(&d, 1);
        flood(&d, 0, 129);
        let poll = d.replay_poll().unwrap();
        let produced: Vec<(usize, i64)> = d.replay_log().into_iter().filter_map(|e| if let ReplayEvent::Report { port, tick, .. } = e { Some((port, tick)) } else { None }).collect();
        assert_eq!(produced.len(), 130);
        assert_eq!(poll.reports.len(), 128);
        assert!(poll.full);
        assert_eq!(poll.reports[0].tick, Some(produced[2].1), "the first two are gone");
        assert_eq!(produced[0].0, 1, "port 1's confirmation was the oldest");
        assert!(poll.reports.iter().all(|r| r.channel == 0), "so a flood on port 0 dropped port 1's report");
        let again = d.replay_poll().unwrap();
        assert!(again.reports.is_empty() && !again.full);
        for (n, full) in [(127, false), (128, true)] {
            let (d, _g) = ready(vec![]);
            flood(&d, 0, n);
            let poll = d.replay_poll().unwrap();
            assert_eq!((poll.reports.len(), poll.full), (n, full), "{n} reports");
        }
    }

    #[test]
    fn rp2_12b_the_poll_carries_code_port_and_tick_in_order() {
        // The raw reports as the native poll gives them, one queue for the block: port 0's UNDERFLOW (stale, from before) and port 1's fresh one come out together, oldest tick first, each with its own port.
        let (d, _g) = ready(vec![]);
        let t = tick(&d);
        d.replay_play(&play(0, 0, 4000, 1000, Some(t + 100 * US), false)).unwrap();
        // Port 1's command is longer than a packet, so its end leaves the DUC without a time.
        d.replay_play(&play(1, 0, 4000, 3000, Some(t + 500 * US), false)).unwrap();
        advance_us(&d, 3_600);
        assert_eq!(
            d.replay_poll().unwrap().reports,
            vec![TxReport { code: TxCode::Underflow, tick: Some(t + 1_100 * US - 1_342), channel: 0 }, TxReport { code: TxCode::Underflow, tick: Some(t + 3_500 * US - 1_342), channel: 1 }]
        );
        // A closing ACK that has not come yet is not in the poll; it comes one tick after the command's end, and a no-EOB command never gives one.
        let t = tick(&d);
        d.replay_play(&play(1, 0, 4000, 3000, Some(t + 10 * US), true)).unwrap();
        let end = span(&last_play(&d)).2;
        assert_eq!(end, t + 3_000 * US, "port 1's DUC has no time: the command streams at once, nothing dropped");
        advance_us(&d, 2_900);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "the command is still playing");
        advance_us(&d, 100);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "at its end there is no ACK yet");
        one_tick(&d);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 1 }]);
    }

    #[test]
    fn rp2_14_a_valid_stretch_ends_at_the_last_clean_poll() {
        let clean = ReplayPoll::from_drained(Vec::new());
        let full = ReplayPoll::from_drained(vec![TxReport { code: TxCode::Underflow, tick: None, channel: 0 }; REPLAY_QUEUE]);
        let mut w = ReplayWatch::default();
        assert_eq!(w.valid_until(), None);
        w.observe(10, &clean);
        w.observe(20, &clean);
        assert_eq!(w.valid_until(), Some(20));
        w.observe(30, &full);
        assert_eq!(w.valid_until(), Some(20), "a full poll may have lost reports: the stretch ends at the poll before it");
        w.observe(40, &clean);
        assert_eq!(w.valid_until(), Some(20), "a later clean poll does not give them back");
    }

    #[test]
    fn rp2_13_poll_rule_is_one_function() {
        let r = TxReport { code: TxCode::Underflow, tick: None, channel: 0 };
        assert!(!ReplayPoll::from_drained(vec![r; REPLAY_QUEUE - 1]).full);
        assert!(ReplayPoll::from_drained(vec![r; REPLAY_QUEUE]).full);
        assert!(ReplayPoll::from_drained(vec![r; REPLAY_QUEUE + 1]).full);
    }

    type Call = Box<dyn Fn(&FakeDevice) -> Result<(), DeviceError>>;
    fn calls() -> Vec<(&'static str, Call)> {
        vec![
            ("replay_open", Box::new(|d| d.replay_open(&both()).map(|_| ()))),
            ("replay_rx_start", Box::new(|d| d.replay_rx_start(0, 2, i64::MAX / 2))),
            ("replay_recv", Box::new(|d| d.replay_recv(0, &mut vec![[0; 2]; 1996], Duration::ZERO).map(|_| ()))),
            ("replay_rx_stop", Box::new(|d| d.replay_rx_stop(None))),
            ("replay_record", Box::new(|d| d.replay_record(0, 0, 4096))),
            ("replay_send", Box::new(|d| d.replay_send(0, &ramp(100, 0), Duration::from_secs(1)).map(|_| ()))),
            ("replay_fullness", Box::new(|d| d.replay_fullness(0).map(|_| ()))),
            ("replay_record_restart", Box::new(|d| d.replay_record_restart(0))),
            ("replay_play", Box::new(|d| d.replay_play(&play(0, 0, 4096, 1024, None, true)).map(|_| ()))),
            ("replay_stop", Box::new(|d| d.replay_stop(0))),
            ("replay_poll", Box::new(|d| d.replay_poll().map(|_| ()))),
        ]
    }

    #[test]
    fn rp2_15_loss_in_each_call() {
        let after_loss = |d: &FakeDevice, what: &str| {
            let log = d.replay_log().len();
            for (name, call) in calls() {
                // UR-29a: a call on a device already marked lost is refused before the native call, as `UhdDevice` refuses it.
                let e = call(d).unwrap_err();
                assert!(e.lost && !e.reached, "{name} after {what}: {e:?}");
            }
            assert_eq!(d.replay_log().len(), log, "no Replay event after the loss ({what})");
            assert!(d.marked_lost.load(std::sync::atomic::Ordering::Acquire));
        };
        for (name, call) in calls() {
            // A loss on the first call of each method, the call's own error first.
            // The setup calls each of open and record once, so the lost call is the second of those and the first of the others.
            let nth = usize::from(["replay_open", "replay_record"].contains(&name));
            let (d, _g) = dev(vec![FakeFault::LostOnCall(name, nth)]);
            d.replay_open(&[tx(0)]).unwrap();
            d.replay_record(0, 0, 4096).unwrap();
            let e = call(&d).unwrap_err();
            assert!(e.lost && e.reached, "{name}: the named call's own loss reached the device: {e:?}");
            after_loss(&d, name);
        }
        // A later ordinal: the first send succeeds, the second is lost.
        let (d, _g) = ready(vec![FakeFault::LostOnCall("replay_send", 1)]);
        d.replay_record(0, 0, 4096).unwrap();
        d.replay_send(0, &ramp(100, 0), Duration::from_secs(1)).unwrap();
        let e = d.replay_send(0, &ramp(100, 0), Duration::from_secs(1)).unwrap_err();
        assert!(e.lost && e.reached, "{e:?}");
        after_loss(&d, "send 1");
        // A loss in the middle of an upload leaves half the chunk in memory.
        let (d, _g) = ready(vec![FakeFault::ReplayUploadLost(1)]);
        d.replay_record(0, 0, 4096).unwrap();
        d.replay_send(0, &ramp(100, 1), Duration::from_secs(1)).unwrap();
        let e = d.replay_send(0, &ramp(100, 1), Duration::from_secs(1)).unwrap_err();
        assert!(e.lost && e.reached, "a loss inside the running call: {e:?}");
        assert_eq!(d.replay_dram(400, 50).iter().flatten().count(), 50);
        assert_eq!(d.replay_dram(600, 50).iter().flatten().count(), 0, "only the first half of the second chunk landed");
        after_loss(&d, "an upload lost half way");
        // The device is lost during a chain.
        let (d, _g) = ready(vec![FakeFault::Lost(Duration::from_millis(10))]);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 11_000);
        let e = d.replay_poll().unwrap_err();
        assert!(e.lost && e.reached, "the first call to find a `Lost` fault due answers it itself: {e:?}");
        after_loss(&d, "Lost(10 ms)");
        // `mark_lost` (the Provider's own flag) refuses the next call before the device, the same as an answered loss.
        let (d, _g) = ready(vec![]);
        d.mark_lost();
        after_loss(&d, "mark_lost");
    }

    #[test]
    fn rp2_16_a_device_without_the_block_refuses() {
        let (d, _g) = with(None, vec![]);
        assert!(d.replay_open(&both()).is_err());
        let e = d.replay_poll().unwrap_err();
        assert!(!e.lost && e.message.contains("has no Replay block"), "{e:?}");
    }

    #[test]
    fn rp2_17_alignment_and_bounds() {
        let (d, _g) = ready(vec![]);
        let mem = 4 * MIB;
        let refused = |p: ReplayPlay| {
            let e = d.replay_play(&p).unwrap_err();
            assert!(!e.lost, "{p:?}: {e:?}");
        };
        refused(play(0, 4, 4096, 1024, None, true));
        refused(play(0, 0, 0, 1024, None, true));
        refused(play(0, 0, 12, 1024, None, true));
        refused(play(0, mem - 4096, 8192, 1024, None, true));
        refused(play(0, u64::MAX - 7, 16, 1024, None, true));
        refused(play(0, 0, 4096, 3, None, true));
        refused(play(0, 0, 4096, 0, None, true));
        assert!(plays(&d).is_empty(), "a refused play queues nothing");
        // The neighbours that are right: the last bytes of the memory, and the smallest command.
        assert_eq!(d.replay_play(&play(0, mem - 4096, 4096, 1024, None, true)).unwrap(), PlayOutcome::Queued);
        assert_eq!(d.replay_play(&play(0, 0, 8, 2, None, true)).unwrap(), PlayOutcome::Queued);
        for (offset, bytes) in [(4, 4096), (0, 0), (0, 12), (mem - 4096, 8192), (u64::MAX - 7, 16)] {
            assert!(!d.replay_record(0, offset, bytes).unwrap_err().lost, "record {offset}+{bytes}");
        }
        d.replay_record(0, mem - 4096, 4096).unwrap();
    }

    #[test]
    fn rp2_18_a_record_is_one_call() {
        let (d, _g) = ready(vec![]);
        let before = (d.host().now(), d.replay_log().len());
        d.replay_record(0, 0, 4096).unwrap();
        assert_eq!(d.host().now(), before.0, "no waiting loop");
        assert_eq!(&d.replay_log()[before.1..], [ReplayEvent::Record { port: 0, offset: 0, bytes: 4096 }, ReplayEvent::Restart { port: 0 }]);
    }

    #[test]
    fn rp2_16b_every_call_of_a_lost_device_without_the_block_answers_lost() {
        // Loss comes before "no Replay block" in all nine calls, so a `LostOnCall` on such a device is counted and a lost device is never taken for a refusal.
        let (d, _g) = with(None, vec![FakeFault::Lost(Duration::from_millis(1))]);
        advance_us(&d, 2_000);
        for (name, call) in calls() {
            assert!(call(&d).unwrap_err().lost, "{name}");
        }
        let (d, _g) = with(None, vec![]);
        for (name, call) in calls() {
            let e = call(&d).unwrap_err();
            assert!(!e.lost && e.message.contains("has no Replay block"), "{name}: {e:?}");
        }
    }

    #[test]
    fn rp2_08c_a_seam_restarts_the_buffer() {
        // Each command reads its buffer from its base (`axis_replay.v:906`): two commands of 1 500 samples over a 1 000-sample buffer are buffer[0..1000], buffer[0..500], then buffer[0..1000]...,
        // so sample 1 500 is buffer[0], not buffer[500]. Only a command that is a whole number of buffers continues the waveform (N1: the feeder's rule).
        let (d, _g) = ready(vec![]);
        let buffer = ramp(1000, 7);
        upload(&d, 0, 0, &buffer);
        d.replay_play(&play(0, 0, 4000, 1500, Some(tick(&d) + 100 * US), false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1500, None, false)).unwrap();
        for (k, at) in [(1499u64, 499usize), (1500, 0), (1501, 1), (2499, 999), (2500, 0)] {
            assert_eq!(d.replay_emitted(0, k), Some(buffer[at]), "sample {k}");
        }
    }

    #[test]
    fn rp2_09c_a_poll_does_not_decide_a_running_command() {
        // A poll while a command still runs, with a successor queued, reports nothing: the chain's one UNDERFLOW is the last command's (what a poll must not decide, with a STOP after it, is pinned by rp2_09f).
        let (d, _g) = ready(vec![]);
        let t = tick(&d);
        d.replay_play(&play(0, 0, 4000, 1000, Some(t + 100 * US), false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        advance_us(&d, 500);
        assert!(d.replay_poll().unwrap().reports.is_empty());
        advance_us(&d, 2_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(t + 1_100 * US + 1_000 * US - 1_342), channel: 0 }]);
    }

    #[test]
    fn rp2_09d_a_short_command_starves_no_earlier_than_it_starts() {
        // At 200 MS/s the offset is 1 198 ticks, longer than a 1 000-sample command: the UNDERFLOW is never before the command's start, and a queued successor cancels it.
        let (d, _g) = ready(vec![]);
        set_rate(&d, 200e6);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        assert!(d.replay_poll().unwrap().reports.is_empty(), "a successor was queued at the same tick");
        let (d, _g) = ready(vec![]);
        set_rate(&d, 200e6);
        let at = tick(&d) + 10_100;
        d.replay_play(&play(0, 0, 4000, 1000, Some(at), false)).unwrap();
        advance_us(&d, 50);
        assert!(tick(&d) < at && tick(&d) > at + 1000 - 1198, "after the offset's tick, before `at`");
        assert!(d.replay_poll().unwrap().reports.is_empty(), "nothing is due before the command starts");
        advance_us(&d, 5);
        assert_eq!(
            d.replay_poll().unwrap().reports,
            vec![TxReport { code: TxCode::Underflow, tick: Some(at + 1), channel: 0 }],
            "it starved after it ran, one tick after its start (the one threshold, `start + 1`)"
        );
    }

    #[test]
    fn rp2_09e_a_timed_command_behind_a_running_one_ignores_its_time() {
        // The radio checks a timestamp only from idle (`radio_tx_core.v:337-374`): behind a running no-EOB command a timed one streams straight after it, whatever its `at`; behind an EOB command it is honoured.
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 100 * US;
        d.replay_play(&play(0, 0, 4000, 1000, Some(t), false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, Some(t + 4_000 * US), false)).unwrap();
        let log = plays(&d);
        assert_eq!(span(&log[1]).1, t + 1_000 * US, "it starts where the first ended, not at its `at`");
        assert!(matches!(log[1], ReplayEvent::Play { time_ignored: true, .. }));
        assert!(matches!(log[0], ReplayEvent::Play { time_ignored: false, .. }));
        advance_us(&d, 2_200);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(t + 2_000 * US - 1_342), channel: 0 }], "its end is where the radio ends it");
        // Behind an EOB command the second one is a new burst and its time counts.
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 100 * US;
        d.replay_play(&play(0, 0, 4000, 1000, Some(t), true)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, Some(t + 4_000 * US), true)).unwrap();
        assert_eq!(span(&plays(&d)[1]).1, t + 4_000 * US);
        assert!(matches!(plays(&d)[1], ReplayEvent::Play { time_ignored: false, .. }));
    }

    #[test]
    fn rp2_01b_a_second_open_stops_the_ports_through_the_stop_path() {
        let (d, _g) = ready(vec![]);
        for _ in 0..3 {
            d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        }
        d.replay_open(&both()).unwrap();
        for i in 0..32 {
            assert_eq!(d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap(), PlayOutcome::Queued, "pending {i}: the two pending ones of before are gone");
        }
        assert_eq!(d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap(), PlayOutcome::QueueFull);
    }

    #[test]
    fn rp2_04c_a_send_that_moves_nothing_is_op_timeout_not_a_short_send() {
        // 1 MB/s: 32 bytes need 32 us, and 1 us carries not even one 8-byte word. The native layer answers that as `op_timeout` (UHD error 47, UR-3b): the same here, not lost, nothing landed.
        let (d, _g) = with(Some(FakeReplayConfig { link_bytes_per_s: 1_000_000, ..small() }), vec![]);
        d.replay_open(&both()).unwrap();
        d.replay_record(0, 0, 4096).unwrap();
        let error = d.replay_send(0, &ramp(8, 0), Duration::from_micros(1)).unwrap_err();
        assert!(!error.lost && error.message.contains("error 47"), "{error}");
        assert_eq!(d.replay_fullness(0).unwrap(), 0);
        assert_eq!(d.replay_send(0, &[], Duration::ZERO).unwrap(), 0, "nothing to send is not a timeout");
    }

    #[test]
    fn rp2_04b_a_send_past_its_timeout_is_short_by_whole_words() {
        // 1 MB/s: 4 096 bytes need 4.096 ms; with 1.004 ms the link carries 1 004 bytes: 125 whole words (1 000 bytes, 250 samples) and a part word that is not taken.
        let (d, _g) = with(Some(FakeReplayConfig { link_bytes_per_s: 1_000_000, ..small() }), vec![]);
        d.replay_open(&both()).unwrap();
        d.replay_record(0, 0, 4096).unwrap();
        let before = d.host().now();
        let taken = d.replay_send(0, &ramp(1024, 0), Duration::from_micros(1_004)).unwrap();
        assert_eq!(taken, 250);
        assert_eq!(d.host().now() - before, Duration::from_micros(1_004), "it waited the timeout, not the whole chunk");
        assert_eq!(d.replay_fullness(0).unwrap(), 1000);
        assert_eq!((d.replay_dram(0, 251)[249].is_some(), d.replay_dram(0, 251)[250].is_some()), (true, false));
    }

    #[test]
    fn rp2_04c_a_short_fullness_fault_is_per_port() {
        let (d, _g) = ready(vec![FakeFault::ReplayUploadShort(0), FakeFault::ReplayUploadShort(1)]);
        upload_after_short_on(&d, 0);
        upload_after_short_on(&d, 1);
    }

    fn upload_after_short_on(d: &FakeDevice, port: usize) {
        d.replay_record(port, port as u64 * 4096, 4096).unwrap();
        d.replay_send(port, &ramp(1024, 0), Duration::from_secs(1)).unwrap();
        assert_eq!(d.replay_fullness(port).unwrap(), 4096 - 8, "port {port}: short once");
        assert_eq!(d.replay_fullness(port).unwrap(), 4096);
    }

    #[test]
    fn rp2_09f_a_poll_before_the_end_does_not_decide_a_chained_command() {
        // A command with a successor queued is decided only at its own end, whatever a poll did before: the STOP that follows still counts its tail from the STOP.
        for rate in [200e6, 1e6] {
            let (d, _g) = ready(vec![]);
            set_rate(&d, rate);
            let t = tick(&d);
            let at = (rate == 1e6).then_some(t + 100 * US);
            d.replay_play(&play(0, 0, 4000, 1000, at, false)).unwrap();
            d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
            let ratio = 200_000_000 / rate as i64;
            let (end, early) = if rate == 1e6 { (t + 220_000, 1_342) } else { (t + 1_000, 1_198) };
            let reported = (end - early).max(at.unwrap_or(t));
            // The poll at the UNDERFLOW's tick, before the command's end.
            advance_us(&d, if rate == 1e6 { 1_099 } else { 0 });
            assert!(tick(&d) >= reported && tick(&d) < end, "rate {rate}: in [tick, end)");
            assert!(d.replay_poll().unwrap().reports.is_empty());
            let stop = tick(&d);
            d.replay_stop(0).unwrap();
            advance_us(&d, 400_000);
            assert_eq!(span(&plays(&d)[1]).1, end);
            assert_eq!(
                d.replay_poll().unwrap().reports,
                vec![TxReport { code: TxCode::Underflow, tick: Some(stop + 66_560 * ratio), channel: 0 }],
                "rate {rate}: a STOP inside the first command's last {early} ticks counts its tail from the STOP, not from the seam"
            );
        }
    }

    #[test]
    fn rp2_09h_a_command_issued_at_the_end_of_a_chain_that_ends_at_its_underflow_is_not_chained() {
        // With no offset (`starve_early_ticks: Some(0)`) the UNDERFLOW is at the end itself. A timed command sent at that instant is not chained (nothing is running) and leaves a gap: the UNDERFLOW stays.
        let (d, _g) = with(Some(FakeReplayConfig { starve_early_ticks: Some(0), ..small() }), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        let t = tick(&d);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        advance_us(&d, 1_000);
        assert_eq!(tick(&d), t + 1_000 * US);
        d.replay_play(&play(0, 0, 4000, 1000, Some(tick(&d) + 50 * US), false)).unwrap();
        advance_us(&d, 100);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(t + 1_000 * US), channel: 0 }]);
        assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { queued_after: 0, .. })), "the command sent at the tick is not queued behind it");
    }

    #[test]
    fn rp2_09i_a_play_after_the_starvation_report_does_not_chain() {
        // 1 342 ticks before its end the command's UNDERFLOW is out and read: the radio is no longer in its burst, so a command sent before the end does not chain: it reaches the radio at the end, and the DUC
        // (an untimed packet cleared the time) lets it stream whole: its EOB ACK comes (2a-3; before, it was dropped).
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        advance_us(&d, 997);
        assert_eq!(tick(&d), 199_400);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(198_658), channel: 0 }]);
        d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }), "nothing is dropped");
        assert_eq!(span(&last_play(&d)).1, 200_000, "it waits for the old end: not chained");
        advance_us(&d, 5_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(400_001), channel: 0 }]);
    }

    // ---- Sub-step 2a-2: the STOP model, #142 Untimed DUC, late plays, DRAM underflow, a port left playing, the drop check ----

    /// Port `port` is left with an `Untimed` DUC by a STOP: a one-second no-EOB command, stopped after 1 ms, its UNDERFLOW read.
    fn stale(d: &FakeDevice, port: usize) {
        upload(d, port, port as u64 * 16_384, &ramp(1000, 1));
        d.replay_play(&play(port, port as u64 * 16_384, 4000, 1_000_000, None, false)).unwrap();
        advance_us(d, 1_000);
        d.replay_stop(port).unwrap();
        advance_us(d, 66_560);
        let reports = d.replay_poll().unwrap().reports;
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!((reports[0].code, reports[0].channel), (TxCode::Underflow, port));
    }

    /// An 8 192-sample region of zeros at byte 65 536 (longer than a 2 032-sample packet): the closing zero play's region.
    fn zeros(d: &FakeDevice) {
        upload(d, 0, 65_536, &vec![[0i16, 0]; 8192]);
    }

    fn zero_play(at: Option<i64>) -> ReplayPlay {
        play(0, 65_536, 32_768, 8192, at, true)
    }

    fn last_play(d: &FakeDevice) -> ReplayEvent {
        plays(d).last().cloned().unwrap()
    }

    fn time_ignored(e: &ReplayEvent) -> bool {
        matches!(e, ReplayEvent::Play { time_ignored: true, .. })
    }

    fn one_tick(d: &FakeDevice) {
        d.host().advance_for_test(Duration::from_nanos(5));
    }

    #[test]
    fn rp2_20_n3_stop_unconfirmed_until_underflow() {
        let (d, _g) = ready(vec![]);
        chain_setup(&d);
        advance_us(&d, 1_500);
        assert!(d.replay_playing(0));
        let s = tick(&d);
        d.replay_stop(0).unwrap();
        assert!(d.replay_poll().unwrap().reports.is_empty(), "the STOP is not confirmed by the call");
        assert!(d.replay_playing(0), "the radio is still emitting");
        d.host().advance_for_test(Duration::from_nanos(66_560_000 - 5));
        let at = s + 66_560 * US;
        assert_eq!(tick(&d), at - 1);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "one tick before s + 66 560 samples");
        one_tick(&d);
        assert_eq!(tick(&d), at);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(at), channel: 0 }], "one UNDERFLOW, no ACK");
        assert!(!d.replay_playing(0));
        advance_us(&d, 3_000_000);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "the queued command was purged: nothing more");
        // The ACK of a still-playing zero play is absent until its end + 1 tick.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 3000, None, true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        advance_us(&d, 3_000);
        assert_eq!(tick(&d), end);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "at its end the ACK is not there yet");
        one_tick(&d);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }]);
    }

    #[test]
    fn rp2_20b_a_withheld_ack_is_not_in_the_poll() {
        let (d, _g) = ready(vec![FakeFault::DropBurstAck]);
        d.replay_play(&play(0, 0, 4000, 3000, None, true)).unwrap();
        advance_us(&d, 4_000);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "the closing play's ACK never comes");
        assert_eq!(d.take_replay_unconfirmed(), Some(0), "and the port is not confirmed");
    }

    #[test]
    fn rp2_19_reports_keep_port_and_order() {
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp(1000, 1));
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        let t1 = tick(&d);
        advance_us(&d, 3_000);
        d.replay_stop(0).unwrap();
        upload(&d, 1, 16_384, &ramp(1000, 2));
        d.replay_play(&play(1, 16_384, 4000, 1000, None, false)).unwrap();
        let t2 = tick(&d);
        advance_us(&d, 5_000);
        // Port 0's UNDERFLOW was never read; a STOP of it, and port 1's fresh one, change neither the port nor the tick of any record.
        let reports = d.replay_poll().unwrap().reports;
        let early = 1_342;
        assert_eq!(
            reports,
            vec![TxReport { code: TxCode::Underflow, tick: Some(t1 + 1000 * US - early), channel: 0 }, TxReport { code: TxCode::Underflow, tick: Some(t2 + 1000 * US - early), channel: 1 },],
            "generation order, each with its own port and tick"
        );
    }

    #[test]
    fn rp2_21_stop_delay_follows_the_rate() {
        for rate in [1e6, 10e6, 200e6] {
            let (d, _g) = ready(vec![]);
            set_rate(&d, rate);
            let ratio = 200_000_000 / rate as i64;
            upload(&d, 0, 0, &ramp(1000, 3));
            d.replay_play(&play(0, 0, 4000, rate as u64, None, false)).unwrap();
            advance_us(&d, 1_000);
            let s = tick(&d);
            d.replay_stop(0).unwrap();
            advance_us(&d, 500_000);
            let reports = d.replay_poll().unwrap().reports;
            assert_eq!(reports.len(), 1, "rate {rate}");
            let delay = reports[0].tick.unwrap() - s;
            assert_eq!(delay, 66_560 * ratio, "rate {rate}: 66 560 samples, whatever the rate");
            let window = ezsdr_radio::replay::stop_window_ticks(0, ezsdr_radio::x3xx::replay_terms(10).tx_stop_held_samples, ezsdr_kernel::time::Rational::new(ratio as u64, 1).unwrap());
            assert!(delay <= window, "rate {rate}: inside the Stop window W = T + N / rate");
            if rate == 200e6 {
                assert_eq!(delay * 5, 332_800, "0.333 ms at 200 MS/s");
            }
        }
    }

    #[test]
    fn rp2_22_a_stop_near_the_end_gives_what_is_left() {
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        let end = span(&plays(&d)[0]).2;
        advance_us(&d, 99_000);
        let s = tick(&d);
        d.replay_stop(0).unwrap();
        advance_us(&d, 500_000);
        let reports = d.replay_poll().unwrap().reports;
        assert_eq!(
            reports,
            vec![TxReport { code: TxCode::Underflow, tick: Some(end - 1_342), channel: 0 }],
            "it ends where the command ends (as a starvation would), not 66 560 samples after the STOP"
        );
        assert!(reports[0].tick.unwrap() - s <= 1_000 * US);
        assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { queued_after: 0, .. })), "nothing was queued behind it");
        // A STOP 1 000 samples before a seam: the block has already taken the next command, so the UNDERFLOW comes 66 560 samples after the STOP, not at the seam.
        let (d, _g) = ready(vec![]);
        let t0 = chain_setup(&d);
        advance_us(&d, ((t0 + 999_000 * US - tick(&d)) / US) as u64);
        let s = tick(&d);
        d.replay_stop(0).unwrap();
        advance_us(&d, 200_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(s + 66_560 * US), channel: 0 }]);
        assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { queued_after: 0, .. })));
    }

    #[test]
    fn rp2_23_n3_142_without_the_zero_play_streams_at_once() {
        let (d, _g) = ready(vec![]);
        chain_setup(&d);
        advance_us(&d, 1_200);
        d.replay_stop(0).unwrap();
        advance_us(&d, 66_560);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1, "the UNDERFLOW is read");
        let at = tick(&d) + 50_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        let (issue, start, _) = span(&last_play(&d));
        assert_eq!(start, issue, "without the zero play the first command streams at once, not at {at}");
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, time_ignored: true, .. }), "nothing is dropped (item06: the closing play streams whole)");
        advance_us(&d, 10_000);
        let reports = d.replay_poll().unwrap().reports;
        assert!(reports.iter().all(|r| r.code != TxCode::TimeError), "no TimeError: the time was ignored, not late: {reports:?}");
        // With the zero play first, the same command starts at `at` to the tick.
        let (d, _g) = ready(vec![]);
        chain_setup(&d);
        advance_us(&d, 1_200);
        d.replay_stop(0).unwrap();
        advance_us(&d, 66_560);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
        zeros(&d);
        d.replay_play(&zero_play(None)).unwrap();
        let end = span(&last_play(&d)).2;
        advance_us(&d, 8_200);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }]);
        let at = tick(&d) + 50_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        assert_eq!(span(&last_play(&d)).1, at);
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, time_ignored: false, .. }));
    }

    #[test]
    fn rp2_24b_stale_state_is_per_port() {
        let (d, _g) = ready(vec![]);
        stale(&d, 0);
        stale(&d, 1);
        zeros(&d);
        d.replay_play(&zero_play(None)).unwrap();
        advance_us(&d, 8_200);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1, "the zero play's ACK");
        let at = tick(&d) + 50_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        assert!(!time_ignored(&last_play(&d)), "port 0 is closed: on time");
        d.replay_play(&play(1, 16_384, 4000, 4000, Some(at), false)).unwrap();
        assert!(time_ignored(&last_play(&d)), "port 1 is still stale: streams at once");
        let (issue, start, _) = span(&last_play(&d));
        assert_eq!(start, issue);
    }

    #[test]
    fn rp2_24_the_zero_play_closes_the_burst() {
        let (d, _g) = ready(vec![]);
        stale(&d, 0);
        zeros(&d);
        d.replay_play(&zero_play(None)).unwrap();
        let end = span(&last_play(&d)).2;
        advance_us(&d, 8_192);
        assert_eq!(tick(&d), end, "all 8 192 samples stream: nothing is dropped (item06)");
        assert!(d.replay_poll().unwrap().reports.is_empty());
        one_tick(&d);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }], "one EOB ACK at its end + 1 tick");
        let at = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        assert_eq!(span(&last_play(&d)).1, at, "Fresh DUC: the next timed play starts at `at` to the tick");
        // A region of no more than one packet streams whole too, and its ACK closes the burst.
        let (d, _g) = ready(vec![]);
        stale(&d, 0);
        upload(&d, 0, 65_536, &vec![[0i16, 0]; 2032]);
        d.replay_play(&play(0, 65_536, 8128, 2032, None, true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }));
        advance_us(&d, 10_000);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1, "its ACK");
        let at = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        assert_eq!(span(&last_play(&d)).1, at);
    }

    /// A device whose port 0 has ended in one of the three ways without EOB, its report read: a STOP, the natural end, a DRAM underflow.
    fn ended(kind: usize) -> (Arc<FakeDevice>, Driver) {
        let faults = if kind == 2 { vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(400))] } else { vec![] };
        let (d, g) = ready(faults);
        upload(&d, 0, 0, &ramp(1000, 5));
        match kind {
            0 => stale(&d, 0),
            1 => {
                d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
                advance_us(&d, 2_000);
                assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
            }
            _ => {
                d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
                advance_us(&d, 500_000);
                assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
            }
        }
        zeros(&d);
        (d, g)
    }

    #[test]
    fn rp2_25_every_end_without_eob_leaves_the_state() {
        for kind in 0..3 {
            let (d, _g) = ended(kind);
            let at = tick(&d) + 50_000 * US;
            d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
            assert!(time_ignored(&last_play(&d)), "end {kind}: streams at once without the zero play");
            assert_eq!(span(&last_play(&d)).1, span(&last_play(&d)).0);
            let (d, _g) = ended(kind);
            d.replay_play(&zero_play(None)).unwrap();
            advance_us(&d, 8_200);
            assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
            let at = tick(&d) + 50_000 * US;
            d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
            assert_eq!(span(&last_play(&d)).1, at, "end {kind}: the zero play closed it");
        }
    }

    #[test]
    fn rp2_26_dram_underflow_fault() {
        let (d, _g) = ready(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(400))]);
        upload(&d, 0, 0, &ramp(1000, 1));
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        let log = plays(&d);
        let (_, start, end) = span(&log[0]);
        assert_eq!(end - start, 400_000 * US, "the command is cut: a 400 000-sample segment");
        // What the command behind it does after the cut (a seamless start, or a dropped packet) is INFERRED and not pinned.
        assert!(span(&log[1]).2 - span(&log[1]).1 > 400_000 * US, "only the port's first command is cut");
        advance_us(&d, 400_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(end), channel: 0 }]);
        assert!(d.replay_log().iter().any(|e| matches!(e, ReplayEvent::Report { tick, queued_after, .. } if *tick == end && *queued_after >= 1)), "a successor was queued behind it");
    }

    #[test]
    fn rp2_26b_dram_underflow_inside_the_starvation_window() {
        // 500 ticks before the command's end: inside the 1 342-tick window in which a starvation reports.
        let command = 100_000 * US;
        let (d, _g) = ready(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_nanos(100_000_000 - 2_500))]);
        upload(&d, 0, 0, &ramp(1000, 1));
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        let (_, start, cut) = span(&plays(&d)[0]);
        assert_eq!(cut, start + command - 500);
        advance_us(&d, 100_000);
        d.replay_poll().unwrap();
        let queued = |d: &FakeDevice| d.replay_log().into_iter().find_map(|e| if let ReplayEvent::Report { tick, queued_after, .. } = e { Some((tick, queued_after)) } else { None }).unwrap();
        let (tick_dram, queued_dram) = queued(&d);
        assert_eq!(tick_dram, cut);
        assert!(queued_dram >= 1);
        // A starvation at that same tick has nothing queued: the two are told apart by the queue, not by the tick.
        let (d, _g) = with(Some(FakeReplayConfig { starve_early_ticks: Some(500), ..small() }), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        upload(&d, 0, 0, &ramp(1000, 1));
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        let start2 = span(&plays(&d)[0]).1;
        advance_us(&d, 100_000);
        d.replay_poll().unwrap();
        assert_eq!(queued(&d), (start2 + command - 500, 0));
    }

    #[test]
    fn rp2_27_late_play() {
        // `at <= now` is late (`radio_tx_core.v:284`): one TimeError at the issue instant, the first packet (2 032 samples) dropped, the rest streams from the issue instant.
        let (d, _g) = ready(vec![]);
        advance_us(&d, 100_000);
        let now = tick(&d);
        d.replay_play(&play(0, 0, 4000, 10_000, Some(now - 50_000 * US), true)).unwrap();
        let (issue, start, end) = span(&last_play(&d));
        // The drop takes device time: 200 radio packets at 1 MS/s, 2 034 ticks apart, and the rest streams after them (F13, 2a-4).
        assert_eq!((issue, start, end), (now, now + 200 * 2034, now + 200 * 2034 + (10_000 - 2_032) * US));
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, time_ignored: false, .. }));
        advance_us(&d, 12_000);
        let mut all = tes(now, 200);
        all.push(TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, newest(all), "a TimeError per packet from the issue instant, the oldest of the 200 evicted by the queue, then the EOB's ACK");
        advance_us(&d, 100);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "the TimeErrors are reported once");
        // `at == now` is late as well; one tick later is on time.
        let (d, _g) = ready(vec![]);
        let now = tick(&d);
        d.replay_play(&play(0, 0, 4000, 10_000, Some(now), true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "at == now");
        let (d, _g) = ready_with(FakeReplayConfig { issue_delay_ticks: 0, ..small() });
        let now = tick(&d);
        d.replay_play(&play(0, 0, 4000, 10_000, Some(now + 1), true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }), "at == now + 1 tick");
        assert_eq!(span(&last_play(&d)).1, now + 1);
        // A late command with less than the dropped packet and a few samples more starves no earlier than it was issued (its offset is 1 342 ticks, longer than its 4 samples).
        let (d, _g) = ready(vec![]);
        advance_us(&d, 100_000);
        let now = tick(&d);
        d.replay_play(&play(0, 0, 4000, 2_036, Some(now - 10), false)).unwrap();
        advance_us(&d, 3_000);
        let mut all = tes(now, 200);
        all.push(TxReport { code: TxCode::Underflow, tick: Some(now + 200 * 2034 + 1), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, newest(all));
    }

    #[test]
    fn rp2_27b_a_timed_play_behind_an_eob_command_is_judged_at_the_predecessors_end() {
        // The radio looks at the time only when the command reaches it, after the predecessor's end (Opus F1).
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 3000, Some(t), true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        d.replay_play(&play(0, 0, 4000, 3000, Some(end - 1_000), true)).unwrap();
        let (_, start, _) = span(&last_play(&d));
        assert_eq!(start, end + 1 + 200 * 2034, "its `at` was in the future at the issue but is past when the command reaches the radio; the drop takes 200 packets");
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }));
        let second_end = span(&last_play(&d)).2;
        goto(&d, end + 1);
        assert_eq!(
            d.replay_poll().unwrap().reports,
            vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }, TxReport { code: TxCode::TimeError, tick: Some(end + 1), channel: 0 }],
            "the radio looks at the next command's time after the ACK of the one before: the TimeError follows it"
        );
        advance_us(&d, 20_000);
        let mut all = tes(end + 1 + 2034, 199);
        all.push(TxReport { code: TxCode::BurstAck, tick: Some(second_end + 1), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, newest(all), "the other 199 TimeErrors, then the second ACK (the oldest evicted)");
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 3000, Some(t), true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        // A closed burst of more than 32 samples leaves three samples before the next timed start (the host-TX fake's rule, UR-33b).
        let gap = 3 * (end - span(&plays(&d)[0]).1) / 3000;
        d.replay_play(&play(0, 0, 4000, 3000, Some(end + gap - 1), true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "inside the gap it is late");
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 3000, Some(t), true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        d.replay_play(&play(0, 0, 4000, 3000, Some(end + gap), true)).unwrap();
        assert_eq!(span(&last_play(&d)).1, end + gap, "at the gap it is on time");
    }

    #[test]
    fn rp2_28_stop_between_issue_and_at() {
        for rate in [1e6, 200e6] {
            let ratio = 200_000_000 / rate as i64;
            let (d, _g) = ready(vec![]);
            set_rate(&d, rate);
            upload(&d, 0, 0, &ramp(1000, 4));
            let at = tick(&d) + 200_000 * US;
            d.replay_play(&play(0, 0, 4000, rate as u64, Some(at), false)).unwrap();
            advance_us(&d, 10_000);
            d.replay_stop(0).unwrap();
            assert!(!d.replay_playing(0));
            advance_us(&d, 400_000);
            let cut = at + 66_560 * ratio;
            assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(cut), channel: 0 }], "rate {rate}: 66 560 samples stream from `at`");
            let again = tick(&d) + 50_000 * US;
            d.replay_play(&play(0, 0, 4000, 4000, Some(again), false)).unwrap();
            assert!(time_ignored(&last_play(&d)), "rate {rate}: Untimed DUC");
            // An EOB command gives its ACK and a Fresh DUC instead.
            let (d, _g) = ready(vec![]);
            set_rate(&d, rate);
            upload(&d, 0, 0, &ramp(1000, 4));
            let at = tick(&d) + 200_000 * US;
            d.replay_play(&play(0, 0, 4000, rate as u64, Some(at), true)).unwrap();
            advance_us(&d, 10_000);
            d.replay_stop(0).unwrap();
            advance_us(&d, 400_000);
            assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(at + 66_560 * ratio + 1), channel: 0 }]);
            let again = tick(&d) + 50_000 * US;
            d.replay_play(&play(0, 0, 4000, 4000, Some(again), false)).unwrap();
            assert!(!time_ignored(&last_play(&d)), "rate {rate}: Fresh DUC");
        }
        // A STOP well after `at` streams what is left of the buffer's worth from the STOP, not from `at`.
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp(1000, 4));
        let at = tick(&d) + 1_000 * US;
        d.replay_play(&play(0, 0, 4000, 1_000_000, Some(at), false)).unwrap();
        advance_us(&d, 101_000);
        let s = tick(&d);
        d.replay_stop(0).unwrap();
        advance_us(&d, 500_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(s + 66_560 * US), channel: 0 }]);
    }

    #[test]
    fn rp2_29_left_playing_is_stopped_by_open() {
        let config = FakeReplayConfig { left_playing: vec![(0, LeftPlaying::Continuous), (1, LeftPlaying::Chain)], ..small() };
        let (d, _g) = with(Some(config), vec![]);
        advance_us(&d, 1_000);
        assert!(d.replay_playing(0) && d.replay_playing(1), "both stream before the open");
        advance_us(&d, 1_000_000);
        assert!(d.replay_playing(0) && d.replay_playing(1), "and go on streaming: nothing else stops them");
        d.replay_open(&both()).unwrap();
        let s = tick(&d);
        advance_us(&d, 66_560);
        assert!(!d.replay_playing(0) && !d.replay_playing(1), "each stopped at its STOP tick plus 66 560 samples");
        let cut = s + 66_560 * US;
        one_tick(&d);
        assert_eq!(
            d.replay_poll().unwrap().reports,
            vec![TxReport { code: TxCode::Underflow, tick: Some(cut), channel: 1 }, TxReport { code: TxCode::BurstAck, tick: Some(cut + 1), channel: 0 }],
            "port 0 (continuous) gives an EOB ACK, port 1 (a chain) an UNDERFLOW"
        );
        let at = tick(&d) + 50_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        assert!(!time_ignored(&last_play(&d)), "port 0 is Fresh");
        d.replay_play(&play(1, 0, 4000, 4000, Some(at), false)).unwrap();
        assert!(time_ignored(&last_play(&d)), "the open does not clear port 1's Untimed DUC: the Provider's closing zero play does");
    }

    fn drop_panics(d: Arc<FakeDevice>) -> Option<String> {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(d)));
        result.err().map(|e| e.downcast_ref::<String>().cloned().unwrap_or_default())
    }

    #[test]
    fn rp2_30_drop_while_playing_fails() {
        // A fake dropped while a port is playing fails the test (UR-33d); a port that is idle, or whose STOP was confirmed, does not.
        let (d, _g) = checked();
        let message = drop_panics(d).unwrap_or_default();
        assert_eq!(message, "", "ports that never played");
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 1_000);
        let message = drop_panics(d).expect("a playing port fails the drop");
        assert!(message.starts_with("UR-33d: Replay port 0"), "{message}");
        // A STOP is not enough: it is confirmed by the UNDERFLOW read.
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.replay_stop(0).unwrap();
        assert!(drop_panics(d).is_some(), "STOP issued, not confirmed");
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.replay_stop(0).unwrap();
        advance_us(&d, 66_560);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
        assert_eq!(drop_panics(d), None, "after the UNDERFLOW was read");
        // The UNDERFLOW must be read: a STOP whose confirmation was never polled (the fake does not decide it inside the drop), a play never stopped, and a confirmation lost to the queue.
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.replay_stop(0).unwrap();
        advance_us(&d, 66_560);
        assert!(drop_panics(d).is_some(), "STOP confirmed by the clock only");
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        advance_us(&d, 2_000_000);
        assert!(drop_panics(d).is_some(), "a command that ended on its own and was never read");
        let (d, _g) = checked();
        d.replay_play(&play(1, 0, 4000, 100, None, true)).unwrap();
        advance_us(&d, 1);
        flood(&d, 0, 128);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 128);
        let message = drop_panics(d).expect("port 1's ACK was dropped by the full queue: it was never read");
        assert!(message.starts_with("UR-33d: Replay port 1"), "{message}");
        // A chain that ran dry and a command dropped whole have nothing more to read than their reports.
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        advance_us(&d, 3_000);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1);
        assert_eq!(drop_panics(d), None, "a chain read to its UNDERFLOW");
        let (d, _g) = checked();
        advance_us(&d, 100_000);
        d.replay_play(&play(1, 0, 4000, 1000, Some(tick(&d) - 10), true)).unwrap();
        advance_us(&d, 1_100);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 99);
        assert_eq!(drop_panics(d), None, "a late command dropped whole, its TimeError read");
        // A test that leaves a port playing on purpose takes the flag.
        let (d, _g) = checked();
        d.replay_play(&play(1, 0, 4000, 1_000_000, None, false)).unwrap();
        assert_eq!(d.take_replay_unconfirmed(), Some(1));
        assert_eq!(drop_panics(d), None);
        // A device that is lost has no port to check.
        let d = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, replay: Some(small()), faults: vec![FakeFault::Lost(Duration::from_millis(1))], ..FakeConfig::default() }));
        let _g = d.host().drive();
        d.set_time_now(0).unwrap();
        d.replay_open(&[tx(0)]).unwrap();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 2_000);
        assert_eq!(drop_panics(d), None, "lost by fault");
        let (d, _g) = checked();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.mark_lost();
        assert_eq!(drop_panics(d), None, "marked lost");
    }

    #[test]
    fn rp2_03c_a_record_that_changed_during_a_send_lands_nothing() {
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, MIB).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let sender = d.clone();
        d.host()
            .spawn("sender", move || {
                let chunk = vec![[9i16, 9]; (MIB / 4) as usize];
                let _ = done.send(sender.replay_send(0, &chunk, Duration::from_secs(1)));
            })
            .unwrap();
        let started = std::time::Instant::now();
        while d.host().blocked() < 1 {
            assert!(started.elapsed() < Duration::from_secs(10), "the sender never reached its wait");
            std::thread::yield_now();
        }
        // A second participant starts another record on the port while the chunk is on the link.
        d.replay_record(0, 2 * MIB, 4096).unwrap();
        d.host().sleep(Duration::from_millis(10));
        let err = result.recv_timeout(Duration::from_secs(10)).expect("the send's result").unwrap_err();
        assert!(!err.lost, "{err:?}");
        assert_eq!(d.replay_fullness(0).unwrap(), 0, "nothing of the old chunk landed in the new record");
        assert_eq!(d.replay_dram(2 * MIB, 1), vec![None]);
        // The same record started again over the same region: also another upload (ABA on offset, length and landed).
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, MIB).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        let sender = d.clone();
        d.host()
            .spawn("sender", move || {
                let chunk = vec![[9i16, 9]; (MIB / 4) as usize];
                let _ = done.send(sender.replay_send(0, &chunk, Duration::from_secs(1)));
            })
            .unwrap();
        let started = std::time::Instant::now();
        while d.host().blocked() < 1 {
            assert!(started.elapsed() < Duration::from_secs(10), "the sender never reached its wait");
            std::thread::yield_now();
        }
        d.replay_record_restart(0).unwrap();
        d.host().sleep(Duration::from_millis(10));
        assert!(result.recv_timeout(Duration::from_secs(10)).expect("the send's result").is_err());
        assert_eq!(d.replay_fullness(0).unwrap(), 0, "a restart cancels the chunk on the link");
    }

    #[test]
    fn rp2_27c_a_late_one_packet_command_without_eob_leaves_the_radio_idle() {
        let (d, _g) = ready(vec![]);
        advance_us(&d, 100_000);
        let now = tick(&d);
        d.replay_play(&play(0, 0, 4000, 1000, Some(now - 10 * US), false)).unwrap();
        advance_us(&d, 1_100);
        assert_eq!(d.replay_poll().unwrap().reports, tes(now, 99), "dropped whole: 99 packets of 1 000 samples at 1 MS/s, no UNDERFLOW");
        // The radio is idle again, but the DUC in front of it saw a timed packet and no EOB: it goes on stamping its running time (2a-3, INFERRED), so the next timed command arrives late: a TimeError, and
        // its first packet is dropped.
        let at = tick(&d) + 50_000 * US;
        d.replay_play(&play(0, 0, 4000, 4000, Some(at), false)).unwrap();
        let issue = tick(&d);
        assert_eq!(span(&last_play(&d)).1, issue + 200 * 2034, "it reaches an idle radio at once, drops its packet, and streams the rest");
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, time_ignored: false, .. }));
        advance_us(&d, 2_100);
        assert_eq!(d.replay_poll().unwrap().reports, newest(tes(issue, 200)));
    }

    #[test]
    fn rp2_32_a_play_sent_after_a_stop_chains_behind_the_tail() {
        // The block reads the new command behind the tail the STOP leaves, so the radio does not underrun: no UNDERFLOW, only the new command's ACK.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 1_000);
        d.replay_stop(0).unwrap();
        zeros(&d);
        d.replay_play(&zero_play(None)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }));
        let end = span(&last_play(&d)).2;
        advance_us(&d, 200_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }]);
    }

    #[test]
    fn rp2_33_emitted_follows_stops_cuts_and_dropped_packets() {
        let ramp1000 = ramp(1000, 40);
        // A dropped first packet: the rest of the buffer's cycle streams from sample 2 032.
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp1000);
        advance_us(&d, 100_000);
        d.replay_play(&play(0, 0, 4000, 4000, Some(tick(&d) - 10), false)).unwrap();
        assert_eq!(d.replay_emitted(0, 0), Some(ramp1000[2032 % 1000]));
        assert!(d.replay_emitted(0, 4000 - 2032 - 1).is_some());
        assert_eq!(d.replay_emitted(0, 4000 - 2032), None, "only the samples after the dropped packet");
        // A STOP: what streams ends 66 560 samples after it; the purged command is not read.
        let (d, _g) = ready(vec![]);
        upload(&d, 0, 0, &ramp1000);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 1_000);
        d.replay_stop(0).unwrap();
        assert!(d.replay_emitted(0, 67_559).is_some());
        assert_eq!(d.replay_emitted(0, 67_560), None);
        // A DRAM underflow: the command ends at the fault.
        let (d, _g) = ready(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(400))]);
        upload(&d, 0, 0, &ramp1000);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        assert!(d.replay_emitted(0, 399_999).is_some());
        assert_eq!(d.replay_emitted(0, 400_000), None);
        // A port left playing has no samples to read, and no division by zero.
        let (d, _g) = with(Some(FakeReplayConfig { left_playing: vec![(0, LeftPlaying::Chain)], ..small() }), vec![]);
        assert_eq!(d.replay_emitted(0, 0), None);
    }

    #[test]
    fn rp2_09j_the_outcome_at_the_starvation_tick_does_not_depend_on_a_poll() {
        // The UNDERFLOW tick is 200 ticks before the end. A command sent exactly then does not chain, whether or not the report was read first: one UNDERFLOW, and the command streams from the end.
        for polled in [true, false] {
            let (d, _g) = with(Some(FakeReplayConfig { starve_early_ticks: Some(200), ..small() }), vec![]);
            d.replay_open(&[tx(0)]).unwrap();
            d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
            advance_us(&d, 999);
            assert_eq!(tick(&d), 199_800);
            if polled {
                assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(199_800), channel: 0 }]);
            }
            d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
            assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }), "polled {polled}: nothing is dropped");
            advance_us(&d, 5_000);
            let ack = TxReport { code: TxCode::BurstAck, tick: Some(400_001), channel: 0 };
            let reports = d.replay_poll().unwrap().reports;
            assert_eq!(
                reports,
                if polled { vec![ack] } else { vec![TxReport { code: TxCode::Underflow, tick: Some(199_800), channel: 0 }, ack] },
                "polled {polled}: the UNDERFLOW once; not chained, so the command starts at the end"
            );
        }
    }

    #[test]
    fn rp2_27d_a_short_late_command_behind_an_eob_command_reports_after_the_ack() {
        let (d, _g) = ready(vec![]);
        let t = tick(&d) + 10_000 * US;
        d.replay_play(&play(0, 0, 4000, 3_000, Some(t), true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        d.replay_play(&play(0, 0, 4000, 2_036, Some(end - 1_000), false)).unwrap();
        goto(&d, end + 1);
        assert_eq!(
            d.replay_poll().unwrap().reports,
            vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }, TxReport { code: TxCode::TimeError, tick: Some(end + 1), channel: 0 }],
            "the ACK, then the time check"
        );
        advance_us(&d, 20_000);
        let mut all = tes(end + 1 + 2034, 199);
        all.push(TxReport { code: TxCode::Underflow, tick: Some(end + 1 + 200 * 2034 + 1), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, newest(all), "then the rest of the drop and the run that follows, whose threshold is one tick after its start (the oldest evicted)");
        // Behind an EOB command dropped whole (a late one of one packet) there is no ACK to wait for.
        let (d, _g) = ready(vec![]);
        advance_us(&d, 100_000);
        upload(&d, 0, 65_536, &vec![[0i16, 0]; 2032]);
        let now = tick(&d);
        d.replay_play(&play(0, 65_536, 8128, 2032, Some(now - 10), true)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, Some(now - 10), false)).unwrap();
        advance_us(&d, 3_100);
        let c = span(&plays(&d)[0]).0;
        let mut all = tes(c, 200);
        all.extend(tes(c + 200 * 2034, 99));
        assert_eq!(d.replay_poll().unwrap().reports, newest(all), "each is late at the tick it reaches the radio: nothing to wait for, no ACK between the drops");
    }

    #[test]
    fn rp2_28b_the_stop_depth_is_samples_not_time() {
        // The block has read the closing play and the head of a timed command behind it: 66 560 samples in all, however long the radio waits for `at`.
        for at_ms in [100, 50] {
            let (d, _g) = ready(vec![]);
            d.replay_play(&zero_play(None)).unwrap();
            let at = tick(&d) + at_ms * 1_000 * US;
            d.replay_play(&play(0, 0, 4000, 1_000_000, Some(at), false)).unwrap();
            let ack = span(&plays(&d)[0]).2 + 1;
            d.replay_stop(0).unwrap();
            advance_us(&d, 300_000);
            assert_eq!(
                d.replay_poll().unwrap().reports,
                vec![TxReport { code: TxCode::BurstAck, tick: Some(ack), channel: 0 }, TxReport { code: TxCode::Underflow, tick: Some(at + (66_560 - 8_192) * US), channel: 0 }],
                "`at` {at_ms} ms: the 58 368 samples that fit after the closing play stream from `at`"
            );
        }
    }

    #[test]
    fn rp2_32b_a_stop_cut_after_a_dram_cut_is_a_stop_cut() {
        // The command's DRAM fault is at 400 ms; the STOP cuts it at 67 ms. A play sent in the tail chains behind it as after any STOP: no UNDERFLOW.
        let (d, _g) = ready(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(400))]);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        advance_us(&d, 1_000);
        d.replay_stop(0).unwrap();
        zeros(&d);
        d.replay_play(&zero_play(None)).unwrap();
        let end = span(&last_play(&d)).2;
        advance_us(&d, 200_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }]);
        // Past the fault's own tick (400 ms) the cut command's fault does not come: the STOP cancelled it.
        advance_us(&d, 300_000);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "no UNDERFLOW at the fault's tick");
    }

    // ---- The transition table (2a-3, test-plan-2a3.md section 2): every row runs as written and again with a poll at every tick of interest; both must give the same reports, spans and admissions.

    #[derive(Clone, Copy)]
    enum Op {
        Play(usize, u64, Option<i64>, bool),
        Stop(usize),
        Poll,
        Playing(usize),
    }

    type Got = (TxCode, i64, usize);
    /// (play index, start, end, dropped_first, time_ignored)
    type Sp = (usize, i64, i64, bool, bool);

    struct Row {
        name: &'static str,
        rate: f64,
        faults: Vec<FakeFault>,
        ops: Vec<(i64, Op)>,
        reports: Vec<Got>,
        spans: Vec<Sp>,
        /// Indices (in play order) answered `QueueFull`.
        full: Vec<usize>,
    }

    fn row(name: &'static str, rate: f64, ops: Vec<(i64, Op)>, reports: Vec<Got>, spans: Vec<Sp>) -> Row {
        Row { name, rate, faults: vec![], ops, reports, spans, full: vec![] }
    }

    fn goto(d: &FakeDevice, t: i64) {
        let dt = t - tick(d);
        assert!(dt >= 0, "ticks go forward");
        if dt > 0 {
            d.host().advance_for_test(Duration::from_nanos(dt as u64 * 5));
        }
    }

    /// A poll: what it returns is added to `got`; with `want` (the row's whole expected list), `got` must then be exactly the expected reports up to this tick, so a report delivered early or late is seen at once.
    fn collect(d: &FakeDevice, got: &mut Vec<Got>, want: Option<&[Got]>, more: bool) {
        got.extend(d.replay_poll().unwrap().reports.into_iter().map(|r| (r.code, r.tick.unwrap(), r.channel)));
        if let Some(want) = want {
            let now = tick(d);
            // The poll brings the line up to this tick, so every report up to it is in, exactly; only when an op at this same tick is still to come (`more`) may a report of this tick be missing (a later op adds it).
            let (strict, due) = (want.iter().filter(|g| g.1 < now).count(), want.iter().filter(|g| g.1 <= now).count());
            let strict = if more { strict } else { due };
            assert!(got.len() >= strict && got.len() <= due && *got == want[..got.len()], "the reports polled up to tick {now}: {got:?} of {want:?}");
        }
    }

    /// One run of a row: `interesting` is empty for the run as written, and the ticks to poll at (each also +-1) for the polled run.
    fn run_row(r: &Row, interesting: &[i64], want: Option<&[Got]>) -> (Vec<Got>, Vec<Sp>, Vec<usize>) {
        let (d, _g) = ready(r.faults.clone());
        set_rate(&d, r.rate);
        let (mut got, mut full) = (Vec::new(), Vec::new());
        let mut nplay = 0;
        for (i, &(x, op)) in r.ops.iter().enumerate() {
            let later = r.ops[i + 1..].iter().any(|o| o.0 == x);
            for &e in interesting.iter().filter(|e| **e > tick(&d) && **e <= x) {
                goto(&d, e);
                collect(&d, &mut got, want, e == x);
            }
            goto(&d, x);
            match op {
                Op::Play(port, num, at, eob) => {
                    if d.replay_play(&play(port, 0, 4000, num, at, eob)).unwrap() == PlayOutcome::QueueFull {
                        full.push(nplay);
                    }
                    nplay += 1;
                }
                Op::Stop(port) => d.replay_stop(port).unwrap(),
                Op::Poll => collect(&d, &mut got, want, later),
                Op::Playing(port) => {
                    let _ = d.replay_playing(port);
                }
            }
            if !interesting.is_empty() {
                collect(&d, &mut got, want, later);
            }
        }
        for &e in interesting.iter().filter(|e| **e > tick(&d) && **e < 400_000_000) {
            goto(&d, e);
            collect(&d, &mut got, want, false);
        }
        goto(&d, 400_000_000);
        collect(&d, &mut got, want, false);
        let spans = plays(&d)
            .iter()
            .enumerate()
            .map(|(k, e)| match e {
                ReplayEvent::Play { start, end, dropped_first, time_ignored, .. } => (k, *start, *end, *dropped_first, *time_ignored),
                _ => unreachable!(),
            })
            .collect();
        (got, spans, full)
    }

    fn check_row(r: Row) {
        let (got, spans, full) = run_row(&r, &[], None);
        assert_eq!(got, r.reports, "{}: reports as written", r.name);
        for want in &r.spans {
            assert_eq!(spans[want.0], *want, "{}: span of play {}", r.name, want.0);
        }
        assert_eq!(full, r.full, "{}: admissions", r.name);
        let mut interesting: Vec<i64> = Vec::new();
        let early = starve_early_ticks(r.rate);
        for t in r.reports.iter().map(|g| g.1).chain(spans.iter().flat_map(|s| [s.1, s.1 + 1, s.2 - early, s.2, s.2 + 1])).chain(r.ops.iter().map(|o| o.0)) {
            interesting.extend([t - 1, t, t + 1]);
        }
        interesting.sort_unstable();
        interesting.dedup();
        let (got2, spans2, full2) = run_row(&r, &interesting, Some(&r.reports));
        assert_eq!(got2, got, "{}: a poll at every tick of interest changes the reports", r.name);
        assert_eq!(spans2, spans, "{}: a poll changes a span", r.name);
        assert_eq!(full2, full, "{}: a poll changes an admission", r.name);
    }

    use TxCode::{BurstAck as A, TimeError as TE, Underflow as U};
    const R200: f64 = 200e6;
    const R1: f64 = 1e6;
    const D: i64 = 66_560;
    fn pl(port: usize, num: u64, at: Option<i64>, eob: bool) -> Op {
        Op::Play(port, num, at, eob)
    }

    #[test]
    fn rp2_t_01_a_chain_abuts_and_a_poll_does_not_decide_it() {
        // T1/T3 at 200 MS/s: the first command's one threshold is max(1000 - 1198, 0 + 1) = 1; the second is sent before it, so it chains.
        for polled in [false, true] {
            let mut ops = vec![(0, pl(0, 1000, None, false))];
            if polled {
                ops.push((0, Op::Poll));
                ops.push((0, Op::Playing(0)));
            }
            ops.push((0, pl(0, 1000, None, false)));
            check_row(row("T1/T3", R200, ops, vec![(U, 1001, 0)], vec![(0, 0, 1000, false, false), (1, 1000, 2000, false, false)]));
        }
        // A timed successor behind a running command ignores its time.
        check_row(row("T1 timed", R200, vec![(0, pl(0, 1000, None, false)), (0, pl(0, 1000, Some(500_000), false))], vec![(U, 1001, 0)], vec![(1, 1000, 2000, false, true)]));
    }

    #[test]
    fn rp2_t_02_a_refill_at_the_threshold() {
        // T2 at 1 MS/s: A is 10 000 samples, [0, 2 000 000), threshold 2 000 000 - 1 342 = 1 998 658.
        let dry = 1_998_658;
        let a = pl(0, 10_000, None, false);
        let b = pl(0, 10_000, None, false);
        check_row(row("T2a dry-1", R1, vec![(0, a), (dry - 1, b)], vec![(U, 3_998_658, 0)], vec![(1, 2_000_000, 4_000_000, false, false)]));
        for x in [dry, dry + 1] {
            // Starved: A's UNDERFLOW, then B reaches the radio at A's end. A longer than a packet leaves no time on the DUC, so B streams at once whatever its `at`.
            check_row(row("T2b", R1, vec![(0, a), (x, b)], vec![(U, dry, 0), (U, 3_998_658, 0)], vec![(1, 2_000_000, 4_000_000, false, false)]));
            check_row(row("T2b timed", R1, vec![(0, a), (x, pl(0, 10_000, Some(100_000_000), false))], vec![(U, dry, 0), (U, 3_998_658, 0)], vec![(1, 2_000_000, 4_000_000, false, true)]));
        }
    }

    #[test]
    fn rp2_t_04_what_the_duc_remembers() {
        // A longer than a packet: the DUC has lost the time, B streams at once and C chains behind it with its `at` ignored.
        check_row(row(
            "T4 multi-packet A",
            R200,
            vec![(0, pl(0, 4000, Some(20_000), false)), (23_000, pl(0, 1000, None, false)), (23_000, pl(0, 4000, Some(10_021_000), false))],
            vec![(U, 22_802, 0), (U, 27_802, 0)],
            vec![(0, 20_000, 24_000, false, false), (1, 24_000, 25_000, false, false), (2, 25_000, 29_000, false, true)],
        ));
        // A single timed packet: the DUC goes on stamping its running time, so B arrives with a past time (a TimeError, dropped whole) and so does C.
        check_row(row(
            "T4 single-packet A, a timed single packet B",
            R200,
            vec![(0, pl(0, 1000, Some(20_000), false)), (20_500, pl(0, 1000, Some(50_000), false)), (20_500, pl(0, 4000, Some(10_021_000), false))],
            vec![(U, 20_001, 0), (TE, 21_000, 0), (TE, 22_002, 0), (U, 24_806, 0)],
            vec![(0, 20_000, 21_000, false, false), (1, 22_002, 22_002, true, false), (2, 24_036, 26_004, true, false)],
        ));
        // An untimed single packet after it (`axi_rate_change.v:410-419`): the DUC has no time from then on, so B is dropped whole and C streams on at once with nothing dropped.
        check_row(row(
            "T4 single-packet A, an untimed single packet B",
            R200,
            vec![(0, pl(0, 1000, Some(20_000), false)), (20_500, pl(0, 1000, None, false)), (20_500, pl(0, 4000, Some(10_021_000), false))],
            vec![(U, 20_001, 0), (TE, 21_000, 0), (U, 24_804, 0)],
            vec![(0, 20_000, 21_000, false, false), (1, 22_002, 22_002, true, false), (2, 22_002, 26_002, false, true)],
        ));
    }

    #[test]
    fn rp2_t_05_a_stop_purges_what_the_block_has_not_read() {
        // T5 at 1 MS/s: a late command behind a running EOB command is not read: the STOP purges it and no TimeError comes.
        check_row(row("T5", R1, vec![(0, pl(0, 1_000_000, None, true)), (0, pl(0, 1000, Some(1), false)), (200_000, Op::Stop(0))], vec![(A, 13_512_001, 0)], vec![(0, 0, 13_512_000, false, false)]));
    }

    #[test]
    fn rp2_t_06_an_untimed_command_behind_an_eob_command_starts_after_the_ack() {
        check_row(row(
            "T6",
            R200,
            vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1000, None, false))],
            vec![(A, 8193, 0), (U, 8194, 0)],
            vec![(0, 0, 8192, false, false), (1, 8193, 9193, false, false)],
        ));
    }

    #[test]
    fn rp2_t_07_late_on_an_idle_radio() {
        let x = 1_000_000;
        check_row(row("T7 at = now", R200, vec![(x, pl(0, 100_000, Some(x), false))], vec![(TE, x, 0), (U, x + 2034 + 97_968 - 1198, 0)], vec![(0, x + 2034, x + 2034 + 97_968, true, false)]));
        check_row(row("T7 at = now + 1", R1, vec![(x, pl(0, 100_000, Some(x + 1), false))], vec![(U, 20_998_659, 0)], vec![(0, x + 1, 21_000_001, false, false)]));
    }

    #[test]
    fn rp2_t_08_the_eob_handoff() {
        // Convention E at 200 MS/s: the closing play ends at 8 192, its ACK is at 8 193, and the next command is judged at 8 192 and acts at 8 193.
        // The closed burst of 8 192 samples leaves three samples before a timed start (`close_gap_samples`): `at` below 8 195 is late.
        for at in [8191, 8192, 8193, 8194] {
            check_row(row("T8 late", R200, vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1000, Some(at), true))], vec![(A, 8193, 0), (TE, 8193, 0)], vec![(1, 8193 + 1002, 8193 + 1002, true, false)]));
        }
        check_row(row("T8 on time", R200, vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1000, Some(8195), true))], vec![(A, 8193, 0), (A, 9196, 0)], vec![(1, 8195, 9195, false, false)]));
        check_row(row("T8 waits", R200, vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1000, Some(8196), true))], vec![(A, 8193, 0), (A, 9197, 0)], vec![(1, 8196, 9196, false, false)]));
        // T8b: the ACK, the TimeError, then the run of what is left, whose threshold is one tick after its start.
        check_row(row("T8b", R200, vec![(0, pl(0, 3000, None, true)), (0, pl(0, 2036, Some(2000), false))], vec![(A, 3001, 0), (TE, 3001, 0), (U, 5036, 0)], vec![(1, 5035, 5039, true, false)]));
    }

    #[test]
    fn rp2_t_09_a_stop_in_a_long_command() {
        check_row(row("T9", R1, vec![(0, pl(0, 1_000_000, None, false)), (200_000, Op::Stop(0))], vec![(U, 13_512_000, 0)], vec![(0, 0, 13_512_000, false, false)]));
        check_row(row("T9 EOB", R1, vec![(0, pl(0, 1_000_000, None, true)), (200_000, Op::Stop(0))], vec![(A, 13_512_001, 0)], vec![(0, 0, 13_512_000, false, false)]));
    }

    #[test]
    fn rp2_t_10_the_depth_at_the_budget() {
        // 200 MS/s, a 200 000-sample command, `left` samples to go at the STOP: D - 1 is not cut, D and D + 1 are.
        let play0 = (0, pl(0, 200_000, None, false));
        check_row(row("T10 D-1", R200, vec![play0, (200_000 - (D - 1), Op::Stop(0))], vec![(U, 198_802, 0)], vec![]));
        check_row(row("T10 D", R200, vec![play0, (200_000 - D, Op::Stop(0))], vec![(U, 200_000, 0)], vec![(0, 0, 200_000, false, false)]));
        check_row(row("T10 D+1", R200, vec![play0, (200_000 - (D + 1), Op::Stop(0))], vec![(U, 199_999, 0)], vec![(0, 0, 199_999, false, false)]));
    }

    #[test]
    fn rp2_t_11_the_budget_is_spent_in_order() {
        check_row(row(
            "T11",
            R200,
            vec![(0, pl(0, 1000, None, false)), (0, pl(0, 30_000, None, false)), (0, pl(0, 1_000_000, None, false)), (0, pl(0, 5000, None, false)), (0, Op::Stop(0))],
            vec![(U, 66_560, 0)],
            vec![(0, 0, 1000, false, false), (1, 1000, 31_000, false, false), (2, 31_000, 66_560, false, false)],
        ));
        // Exactly D left in the second command: it is cut at its end (cut-inclusive) and the third is purged.
        check_row(row(
            "T11b",
            R200,
            vec![(0, pl(0, 20_000, None, false)), (0, pl(0, 46_560, None, false)), (0, pl(0, 10_000, None, false)), (0, Op::Stop(0))],
            vec![(U, 66_560, 0)],
            vec![(1, 20_000, 66_560, false, false), (2, 0, 0, false, false)],
        ));
        for (at, cut) in [(10_000_000, 21_673_600), (20_000_000, 31_673_600)] {
            check_row(row(
                "T11c",
                R1,
                vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1_000_000, Some(at), false)), (0, Op::Stop(0))],
                vec![(A, 1_638_401, 0), (U, cut, 0)],
                vec![(1, at, cut, false, false)],
            ));
        }
    }

    #[test]
    fn rp2_t_12_a_stop_while_waiting() {
        let at = 10_000_000;
        check_row(row("T12", R1, vec![(0, pl(0, 1_000_000, Some(at), false)), (1_000_000, Op::Stop(0))], vec![(U, at + D * 200, 0)], vec![(0, at, at + D * 200, false, false)]));
        check_row(row("T12 EOB", R1, vec![(0, pl(0, 1_000_000, Some(at), true)), (1_000_000, Op::Stop(0))], vec![(A, at + D * 200 + 1, 0)], vec![(0, at, at + D * 200, false, false)]));
    }

    #[test]
    fn rp2_t_13_a_stop_after_a_starvation_adds_no_report() {
        for s in [500, 2000] {
            check_row(row("T13", R200, vec![(0, pl(0, 1000, None, false)), (s, Op::Stop(0))], vec![(U, 1, 0)], vec![(0, 0, 1000, false, false)]));
        }
    }

    #[test]
    fn rp2_t_14_a_play_in_a_stops_tail() {
        let cut = 13_512_000;
        let z = pl(0, 8192, None, true);
        // Sent 500 ticks before the cut: it chains behind the tail and the STOP's UNDERFLOW goes.
        check_row(row(
            "T14 chains",
            R1,
            vec![(0, pl(0, 1_000_000, None, false)), (200_000, Op::Stop(0)), (cut - 500, z)],
            vec![(A, cut + 8192 * 200 + 1, 0)],
            vec![(1, cut, cut + 8192 * 200, false, false)],
        ));
        // Sent at the cut: the UNDERFLOW comes first and the play follows it.
        check_row(row(
            "T14 at the cut",
            R1,
            vec![(0, pl(0, 1_000_000, None, false)), (200_000, Op::Stop(0)), (cut, z)],
            vec![(U, cut, 0), (A, cut + 8192 * 200 + 1, 0)],
            vec![(1, cut, cut + 8192 * 200, false, false)],
        ));
    }

    #[test]
    fn rp2_t_15_after_a_stop_a_timed_play_streams_at_once_unless_an_eob_closed_the_burst() {
        // 200 MS/s: the STOP at 1 000 cuts the 100 000 samples at 67 560. Without the closing play the timed command streams at once (#142), nothing dropped.
        let head = vec![(0, pl(0, 100_000, None, false)), (1000, Op::Stop(0))];
        let mut a = head.clone();
        a.push((70_000, pl(0, 50_000, Some(1_000_000), false)));
        check_row(row("T15 without", R200, a, vec![(U, 67_560, 0), (U, 118_802, 0)], vec![(1, 70_000, 120_000, false, true)]));
        // With it, the DUC is clean and the timed command waits for its `at`.
        let mut b = head;
        b.push((70_000, pl(0, 8192, None, true)));
        b.push((70_000, pl(0, 50_000, Some(1_000_000), false)));
        check_row(row("T15 with", R200, b, vec![(U, 67_560, 0), (A, 78_193, 0), (U, 1_048_802, 0)], vec![(1, 70_000, 78_192, false, false), (2, 1_000_000, 1_050_000, false, false)]));
    }

    #[test]
    fn rp2_t_16_a_dram_fault_inside_the_starvation_window() {
        // 200 MS/s, the fault 99 500 ticks into a 100 000-sample command (threshold 98 802): the fault's UNDERFLOW replaces the starvation's, the successor was queued behind it and streams from the fault.
        let mut r = row(
            "T16",
            R200,
            vec![(0, pl(0, 100_000, None, false)), (0, pl(0, 100_000, None, false))],
            vec![(U, 99_500, 0), (U, 198_302, 0)],
            vec![(0, 0, 99_500, false, false), (1, 99_500, 199_500, false, false)],
        );
        r.faults = vec![FakeFault::ReplayDramUnderflow(0, Duration::from_nanos(497_500))];
        check_row(r);
    }

    #[test]
    fn rp2_t_17_reports_in_device_order_across_ports() {
        check_row(row("T17 port 1 first", R200, vec![(0, pl(0, 5000, None, false)), (0, pl(1, 3000, None, false))], vec![(U, 1802, 1), (U, 3802, 0)], vec![]));
        check_row(row("T17 tie", R200, vec![(0, pl(0, 5000, None, false)), (0, pl(1, 5000, None, false))], vec![(U, 3802, 0), (U, 3802, 1)], vec![]));
    }

    #[test]
    fn rp2_t_22_a_stop_counts_from_the_stop_whatever_was_polled() {
        // A's report is due at 198 658 (1 MS/s); a poll inside [due, end), then the STOP: the successor (chained, 1 s) is cut D - 3 samples in, so the UNDERFLOW is D samples after the STOP.
        check_row(row("T22 1 MS/s", R1, vec![(0, pl(0, 1000, None, false)), (0, pl(0, 1_000_000, None, false)), (199_000, Op::Poll), (199_400, Op::Stop(0))], vec![(U, 199_400 + D * 200, 0)], vec![]));
        check_row(row("T22 200 MS/s", R200, vec![(0, pl(0, 1000, None, false)), (0, pl(0, 1_000_000, None, false)), (500, Op::Poll), (500, Op::Stop(0))], vec![(U, 500 + D, 0)], vec![]));
    }

    #[test]
    fn rp2_t_25_admission_counts_what_the_block_has_not_read() {
        // 200 MS/s, 1 000-sample commands: all of them fit in the 66 560-sample read-ahead, so the FIFO holds none and 34 are accepted.
        let ops: Vec<(i64, Op)> = (0..34).map(|_| (0, pl(0, 1000, None, false))).collect();
        check_row(row("T25 short", R200, ops, vec![(U, 33_001, 0)], vec![]));
        // 100 000-sample commands: one is being read and 32 wait unread; the 34th is refused.
        let ops: Vec<(i64, Op)> = (0..34).map(|_| (0, pl(0, 100_000, None, false))).collect();
        let mut r = row("T25 long", R200, ops, vec![(U, 3_300_000 - 1198, 0)], vec![]);
        r.full = vec![33];
        check_row(r);
    }

    #[test]
    fn rp2_t_26_a_stop_of_one_port_leaves_the_other_playing() {
        check_row(row(
            "T26",
            R1,
            vec![(0, pl(0, 1_000_000, None, false)), (0, pl(1, 1_000_000, None, false)), (200_000, Op::Stop(0)), (300_000, Op::Stop(0))],
            vec![(U, 13_512_000, 0), (U, 199_998_658, 1)],
            vec![(0, 0, 13_512_000, false, false), (1, 0, 200_000_000, false, false)],
        ));
    }

    #[test]
    fn rp2_t_27_a_lease_stopped_before_its_time_and_closed() {
        // 1 MS/s: a two-command lease timed 10 ms ahead, a STOP at 1 ms (the first is cut D samples from its start, the second purged), the closing play sent behind it chains behind the tail: no UNDERFLOW, one ACK.
        let at = 2_000_000;
        check_row(row(
            "T27",
            R1,
            vec![(0, pl(0, 100_000, Some(at), false)), (0, pl(0, 100_000, None, false)), (200_000, Op::Stop(0)), (400_000, pl(0, 8192, None, true))],
            vec![(A, at + D * 200 + 8192 * 200 + 1, 0)],
            vec![(0, at, at + D * 200, false, false), (2, at + D * 200, at + D * 200 + 8192 * 200, false, false)],
        ));
    }

    #[test]
    fn rp2_t_classifier_pair() {
        // What the Provider sees is `(code, tick, channel)` and `full` (`replay.rs:60`); `queued_after` is the test log's. A DRAM fault 500 ticks before the end of a command with nothing behind it and a natural
        // starvation `early = 500` before it give the same poll: the Provider cannot tell them apart from the poll alone (the 8c-2b brief decides what it does with that case). The fault with a successor behind it differs
        // only in the log. A fault is not cancelled by a successor, and a STOP that cuts before it cancels it (rp2_32b).
        let poll = |faults: Vec<FakeFault>, early: Option<i64>, second: bool| {
            let (d, _g) = with(Some(FakeReplayConfig { starve_early_ticks: early, ..small() }), faults);
            d.replay_open(&[tx(0)]).unwrap();
            set_rate(&d, 200e6);
            d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
            if second {
                d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
            }
            advance_us(&d, 500);
            let p = d.replay_poll().unwrap();
            let queued: Vec<usize> = d.replay_log().iter().filter_map(|e| if let ReplayEvent::Report { queued_after, .. } = e { Some(*queued_after) } else { None }).collect();
            ((p.reports, p.full), queued)
        };
        let fault = vec![FakeFault::ReplayDramUnderflow(0, Duration::from_nanos(497_500))];
        let (lone_fault, q_lone) = poll(fault.clone(), None, false);
        let (starved, q_starved) = poll(vec![], Some(500), false);
        let (with_successor, q_with) = poll(fault, None, true);
        assert_eq!(lone_fault, starved, "the poll cannot tell a fault from an early starvation");
        assert_eq!(lone_fault.0, vec![TxReport { code: TxCode::Underflow, tick: Some(99_500), channel: 0 }]);
        assert_eq!(with_successor, lone_fault, "a successor behind the fault is not in the poll");
        assert_eq!((q_lone, q_starved, q_with), (vec![0], vec![0], vec![1]), "only the test log carries `queued_after`");
    }

    #[test]
    fn rp2_t_left_playing_has_no_scheduled_end() {
        // A port left playing is advanced over any span: no event is scheduled for it before the open's STOP (it has no natural end).
        let (d, _g) = with(Some(FakeReplayConfig { left_playing: vec![(0, LeftPlaying::Continuous), (1, LeftPlaying::Chain)], ..small() }), vec![]);
        d.host().advance_for_test(Duration::from_secs(3_600 * 24 * 365));
        assert!(d.replay_playing(0) && d.replay_playing(1));
        d.replay_open(&both()).unwrap();
        advance_us(&d, 66_561);
        let reports: Vec<_> = d.replay_poll().unwrap().reports.iter().map(|r| (r.code, r.channel)).collect();
        assert!(reports.contains(&(TxCode::BurstAck, 0)) && reports.contains(&(TxCode::Underflow, 1)));
        assert!(!d.replay_playing(0) && !d.replay_playing(1));
    }

    #[test]
    fn rp2_t_advance_terminates() {
        // The longest sequences, both ports, a fault and a port left playing, advanced over an enormous span: the events taken stay within the cap, and the cap is tight enough to see: `steps` passes, `steps - 1` does not.
        let (d, _g) = with(Some(FakeReplayConfig { left_playing: vec![(1, LeftPlaying::Chain)], ..small() }), vec![FakeFault::ReplayDramUnderflow(0, Duration::from_millis(2))]);
        d.replay_open(&[tx(0)]).unwrap();
        set_rate(&d, 200e6);
        for k in 0..32 {
            d.replay_play(&play(0, 0, 4000, 1000 + 2 * k, if k == 3 { Some(5_000) } else { None }, k % 7 == 6)).unwrap();
        }
        let line = d.lock().replay.line.clone();
        let (cap, mut run) = (line.cap(), line.clone());
        let steps = run.advance_bounded(1_000_000_000_000_000, usize::MAX);
        assert!(steps > 0 && steps <= cap, "{steps} events, cap {cap}");
        assert_eq!(line.clone().advance_bounded(1_000_000_000_000_000, steps), steps, "the cap `steps` is exactly enough");
        let _ = d.take_replay_unconfirmed();
    }

    #[test]
    #[should_panic(expected = "the Replay timeline took")]
    fn rp2_t_advance_cap_panics() {
        let (d, _g) = with(Some(small()), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        let mut line = d.lock().replay.line.clone();
        line.advance_bounded(1_000_000_000_000, 1);
    }

    #[test]
    fn rp2_t_28_a_second_stop_only_shortens() {
        // A second STOP during a wait for `at` does not give the command its budget back (Opus M1): the first STOP left 58 368 of T, the second adds nothing.
        let at = 10_000_000;
        check_row(row(
            "T28 STOP, then STOP in the wait",
            R1,
            vec![(0, pl(0, 8192, None, true)), (0, pl(0, 1_000_000, Some(at), false)), (0, Op::Stop(0)), (2_000_000, Op::Stop(0))],
            vec![(A, 1_638_401, 0), (U, at + (D - 8192) * 200, 0)],
            vec![(1, at, at + (D - 8192) * 200, false, false)],
        ));
        // The same with a cut command queued (Neon M3): B was cut to 16 560 by the first STOP, and waits when the second comes.
        check_row(row(
            "T28 B cut to 16 560",
            R200,
            vec![(0, pl(0, 50_000, None, true)), (0, pl(0, 100_000, Some(100_000), false)), (0, Op::Stop(0)), (60_000, Op::Stop(0))],
            vec![(A, 50_001, 0), (U, 116_560, 0)],
            vec![(1, 100_000, 116_560, false, false)],
        ));
        // A third command behind the cut one, sent after the first STOP, is read behind B's 16 560 and cut to what the second STOP leaves (50 000).
        check_row(row(
            "T28 C behind cut B",
            R200,
            vec![(0, pl(0, 50_000, None, true)), (0, pl(0, 100_000, Some(100_000), false)), (0, Op::Stop(0)), (10, pl(0, 100_000, None, false)), (60_000, Op::Stop(0))],
            vec![(A, 50_001, 0), (U, 166_560, 0)],
            vec![(1, 100_000, 116_560, false, false), (2, 116_560, 166_560, false, false)],
        ));
    }

    #[test]
    fn rp2_t_29_a_late_command_cut_by_a_stop() {
        // B was cut to 1 000 samples (at most a packet) by a STOP and arrives late: it is dropped whole (its EOB with it, had it one) (Neon M2).
        check_row(row(
            "T29 cut to one packet",
            R200,
            vec![(0, pl(0, 65_560, None, true)), (0, pl(0, 10_000, Some(100), false)), (0, Op::Stop(0))],
            vec![(A, 65_561, 0), (TE, 65_561, 0)],
            vec![(1, 65_561 + 1002, 65_561 + 1002, true, false)],
        ));
        // Cut to 5 000: the first packet is dropped out of the cut, 2 968 samples stream, and the UNDERFLOW is at their end.
        check_row(row(
            "T29 cut to 5 000",
            R200,
            vec![(0, pl(0, 61_560, None, true)), (0, pl(0, 10_000, Some(100), false)), (0, Op::Stop(0))],
            vec![(A, 61_561, 0), (TE, 61_561, 0), (U, 61_561 + 2034 + 2_968, 0)],
            vec![(1, 61_561 + 2034, 61_561 + 2034 + 2_968, true, false)],
        ));
    }

    #[test]
    fn rp2_t_30_a_stop_after_a_starvation_or_near_the_end() {
        // The command starved 100 000 ticks in (an early offset longer than the budget); a STOP then cuts it but adds no second UNDERFLOW (Neon M4).
        let (d, _g) = with(Some(FakeReplayConfig { starve_early_ticks: Some(100_000), ..small() }), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 200_000, None, false)).unwrap();
        goto(&d, 100_000);
        d.replay_stop(0).unwrap();
        goto(&d, 400_000);
        let mut got = Vec::new();
        collect(&d, &mut got, None, false);
        assert_eq!(got, vec![(U, 100_000, 0)]);
        // A STOP that cuts a command before its DRAM fault cancels the fault, and the cut gives its own UNDERFLOW (no tail play to hide it).
        check_row(Row {
            faults: vec![FakeFault::ReplayDramUnderflow(0, Duration::from_micros(500))],
            ..row("T30 fault cancelled", R200, vec![(0, pl(0, 200_000, None, false)), (0, Op::Stop(0))], vec![(U, D, 0)], vec![(0, 0, D, false, false)])
        });
        // A STOP at a mid-sample tick never extends a command past its natural end.
        check_row(row("T30 end", R1, vec![(0, pl(0, 66_560, None, false)), (1, Op::Stop(0))], vec![(U, 13_312_000, 0)], vec![(0, 0, 13_312_000, false, false)]));
    }

    #[test]
    fn rp2_t_31_calls_advance_the_line() {
        // `replay_playing` right after a play: the command has reached the radio (no poll between).
        let (d, _g) = ready(vec![]);
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        assert!(d.replay_playing(0));
        // A late one-packet command dropped whole is no longer unconfirmed once the clock passed its drop, with no call in between.
        let (d, _g) = ready(vec![]);
        set_rate(&d, R200);
        goto(&d, 100);
        d.replay_play(&play(0, 0, 4000, 1000, Some(10), false)).unwrap();
        goto(&d, 2_200);
        assert_eq!(d.take_replay_unconfirmed(), None);
        // A command that took over at the threshold is confirmed by its predecessor's end with no call in between: only the running one is left unconfirmed.
        let (d, _g) = ready(vec![]);
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap();
        goto(&d, 1500);
        d.lock().replay.line.advance(1500);
        assert_eq!(d.lock().replay.line.unconf[0], vec![2], "the chained predecessor is confirmed at its end");
        let _ = d.take_replay_unconfirmed();
        // A second open advances first: the STOP counts from its own tick.
        let (d, _g) = ready(vec![]);
        set_rate(&d, R1);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
        goto(&d, 200_000);
        d.replay_open(&both()).unwrap();
        assert_eq!(span(&plays(&d)[0]).2, 200_000 + D * 200);
        let _ = d.take_replay_unconfirmed();
    }

    // ---- 2a-4: a late command drops in device time, one TimeError per radio packet (F13); a STOP during a drop; the deadline rows of 8c-2b.

    /// A late play of `num` samples issued at the current tick on an idle port at `rate`: the issue tick.
    fn late(d: &FakeDevice, rate: f64, num: u64, eob: bool) -> i64 {
        set_rate(d, rate);
        let c = tick(d);
        d.replay_play(&play(0, 0, 4000, num, Some(c - 10), eob)).unwrap();
        c
    }

    #[test]
    fn rp2_a4_01_a_late_play_at_10_msps_drops_for_20_packets() {
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, 10e6, 100_000, false);
        // 2 032 samples at 20 ticks each: 40 640 ticks, 20 radio packets, a TimeError every 2 034 ticks from the issue; the rest streams when the last is through (40 680).
        assert_eq!((span(&last_play(&d)).1, span(&last_play(&d)).2), (c + 40_680, c + 40_680 + (100_000 - 2_032) * 20));
        // A poll inside the drop sees the TimeErrors due so far, and no radio output yet.
        goto(&d, c + 5 * 2_034);
        assert_eq!(d.replay_poll().unwrap().reports, tes(c, 6));
        assert!(!d.replay_playing(0));
        goto(&d, c + 40_680 + 1_000);
        assert!(d.replay_playing(0), "the rest streams once the drop is through");
        let end = c + 40_680 + 97_968 * 20;
        goto(&d, end + 1_000);
        let mut want = tes(c, 20)[6..].to_vec();
        want.push(TxReport { code: TxCode::Underflow, tick: Some(end - starve_early_ticks(10e6)), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, want, "the other 14 TimeErrors, 2 034 apart, then the UNDERFLOW");
        let _ = d.take_replay_unconfirmed();
    }

    #[test]
    fn rp2_a4_02_at_200_msps_the_drop_is_one_packet() {
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, R200, 100_000, true);
        assert_eq!(span(&last_play(&d)).1, c + 2_034);
        goto(&d, c + 200_000);
        let got = d.replay_poll().unwrap().reports;
        assert_eq!(got[0], TxReport { code: TxCode::TimeError, tick: Some(c), channel: 0 });
        assert_eq!(got[1], TxReport { code: TxCode::BurstAck, tick: Some(span(&last_play(&d)).2 + 1), channel: 0 });
        assert_eq!(got.len(), 2, "one TimeError, then the EOB's ACK");
    }

    #[test]
    fn rp2_a4_03_at_1_msps_200_timeerrors_overflow_the_queue_and_the_end_survives() {
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, R1, 5_000, false);
        goto(&d, c + 200 * 2_034 + 5_000 * 200);
        let got = d.replay_poll().unwrap().reports;
        let all = tes(c, 200);
        assert_eq!(got.len(), 128, "the queue keeps the newest 128 of 200 TimeErrors and the UNDERFLOW");
        assert_eq!(got[..127], all[73..200], "the 73 oldest TimeErrors are evicted");
        assert_eq!(got[127].code, TxCode::Underflow, "a terminal report is still there");
        assert_eq!(d.take_replay_unconfirmed(), None, "the evicted TimeErrors carry no command: the port is not left unconfirmed");
    }

    #[test]
    fn rp2_a4_05_a_one_packet_late_eob_command_drops_whole_in_time() {
        // 1 000 samples at 10 MS/s: 20 000 ticks, 10 TimeErrors; the command and its EOB are gone, no ACK.
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, 10e6, 1_000, true);
        assert_eq!((span(&last_play(&d)).1, span(&last_play(&d)).2), (c + 20_020, c + 20_020));
        goto(&d, c + 100_000);
        assert_eq!(d.replay_poll().unwrap().reports, tes(c, 10));
        assert_eq!(d.take_replay_unconfirmed(), None);
    }

    #[test]
    fn rp2_a4_06_a_stale_zero_play_gives_no_timeerror() {
        // After a starvation the DUC has no time: the zero play streams at once with whatever `at` it carries, no drop and no TimeError (#142).
        let (d, _g) = ready(vec![]);
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 4000, None, false)).unwrap();
        goto(&d, 100_000);
        let c = tick(&d);
        d.replay_play(&zero_play(Some(c - 1_000))).unwrap();
        assert_eq!((span(&last_play(&d)).1, time_ignored(&last_play(&d))), (c, true));
        goto(&d, c + 100_000);
        let codes: Vec<_> = d.replay_poll().unwrap().reports.iter().map(|r| r.code).collect();
        assert_eq!(codes, vec![TxCode::Underflow, TxCode::BurstAck], "no TimeError");
    }

    #[test]
    fn rp2_a4_04_a_stop_during_a_drop() {
        // (a) 10 MS/s, a late P(100 000), STOP after the 6th TimeError: the 14 left still come (their packet is in the block), the DUC has taken 508 of the 2 032 samples, and the rest of the 66 560 is
        // charged from there: the cut leaves 65 036 samples after the drop, an UNDERFLOW at their end. Uncharged (66 560 after the drop) it would come 1 524 samples later (a model convention).
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, 10e6, 100_000, false);
        goto(&d, c + 5 * 2_034);
        d.replay_stop(0).unwrap();
        let end = c + 40_680 + 65_036 * 20;
        assert_eq!((span(&last_play(&d)).1, span(&last_play(&d)).2), (c + 40_680, end));
        goto(&d, end + 1_000);
        let mut all = tes(c, 20);
        all.push(TxReport { code: TxCode::Underflow, tick: Some(end), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, all);
        // (b) a late play of one packet or less: its packet is in the block, so the STOP does not hide a TimeError or the samples.
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, 10e6, 1_000, true);
        goto(&d, c + 2 * 2_034);
        d.replay_stop(0).unwrap();
        goto(&d, c + 100_000);
        assert_eq!(d.replay_poll().unwrap().reports, tes(c, 10), "all ten TimeErrors, no ACK");
        assert_eq!(d.take_replay_unconfirmed(), None);
    }

    #[test]
    fn rp2_a4_10_a_play_that_reaches_the_radio_late_then_one_stop() {
        // S9 at 10 MS/s: the second play passes the lead check at its issue (`at` is ahead) but its predecessor's end moves it past `at`: 20 TimeErrors from the ACK, then one STOP at the 66 560-sample cut.
        let (d, _g) = ready(vec![]);
        set_rate(&d, 10e6);
        d.replay_play(&play(0, 0, 4000, 10_000, None, true)).unwrap();
        d.replay_play(&play(0, 0, 4000, 100_000, Some(150_000), false)).unwrap();
        goto(&d, 250_000);
        d.replay_stop(0).unwrap();
        goto(&d, 5_000_000);
        let mut all = vec![TxReport { code: TxCode::BurstAck, tick: Some(200_001), channel: 0 }];
        all.extend(tes(200_001, 20));
        all.push(TxReport { code: TxCode::Underflow, tick: Some(250_000 + 66_560 * 20), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, all);
    }

    #[test]
    fn rp2_a4_11_a_loss_while_the_first_lease_runs_leaves_the_accepted_ones_playing() {
        // S11/F1: two accepted plays, the device is lost 10 ms in: calls are refused from then on, but the commands go on to their end (witnessed by the emitted samples).
        let (d, _g) = ready(vec![FakeFault::Lost(Duration::from_millis(10))]);
        set_rate(&d, R1);
        upload(&d, 0, 0, &ramp(1000, 1));
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 100_000, None, false)).unwrap();
        advance_us(&d, 20_000);
        assert!(d.replay_poll().unwrap_err().lost);
        assert!(d.replay_play(&play(0, 0, 4000, 1000, None, false)).unwrap_err().lost, "further calls are refused");
        assert!(d.replay_emitted(0, 150_000).is_some(), "the second command runs on");
        assert!(d.replay_emitted(0, 199_999).is_some() && d.replay_emitted(0, 200_000).is_none(), "to its end, and nothing more");
    }

    #[test]
    fn rp2_a4_12_the_close_against_the_stop_bound() {
        // S8: STOP at t0, the UNDERFLOW 66 560 samples later, the Provider's zero play after it is read, the ACK 8 193 ticks after that. W(rate) = T + N / rate (the owner's T = 10 ms and N = 74 752, 01-replay-decisions
        // 2026-12-08): at 200 MS/s the ACK is inside it for an observation delay up to 1 999 999 ticks and outside from 2 000 000.
        let w = ezsdr_radio::replay::stop_window_ticks(2_000_000, ezsdr_radio::x3xx::replay_terms(10).tx_stop_held_samples, ezsdr_kernel::time::Rational::new(1, 1).unwrap());
        for (delay, inside) in [(1_999_999, true), (2_000_000, false)] {
            let (d, _g) = ready(vec![]);
            set_rate(&d, R200);
            d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
            goto(&d, 100);
            d.replay_stop(0).unwrap();
            let u = 100 + 66_560;
            goto(&d, u + delay);
            assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(u), channel: 0 }]);
            d.replay_play(&zero_play(None)).unwrap();
            goto(&d, u + delay + 10_000);
            let a = d.replay_poll().unwrap().reports;
            assert_eq!(a, vec![TxReport { code: TxCode::BurstAck, tick: Some(u + delay + 8_193), channel: 0 }]);
            assert_eq!(a[0].tick.unwrap() - 100 <= w, inside, "delay {delay}");
        }
        // The ACK may be missing (DropBurstAck) or pushed out of the 128-entry queue by the other port: the poll then has no ACK of port 0.
        let (d, _g) = ready(vec![FakeFault::DropBurstAck]);
        set_rate(&d, R200);
        d.replay_play(&zero_play(None)).unwrap();
        goto(&d, 100_000);
        assert!(d.replay_poll().unwrap().reports.is_empty());
        let (d, _g) = ready(vec![]);
        set_rate(&d, R200);
        d.replay_play(&zero_play(None)).unwrap();
        goto(&d, 9_000);
        for _ in 0..128 {
            d.replay_play(&play(1, 0, 4000, 100, None, true)).unwrap();
            goto(&d, tick(&d) + 200);
        }
        goto(&d, tick(&d) + 100_000);
        let got = d.replay_poll().unwrap().reports;
        assert!(got.len() == 128 && got.iter().all(|r| r.channel == 1), "port 0's ACK was evicted by port 1's");
    }

    #[test]
    fn rp2_a4_13_at_1_msps_the_stops_underflow_survives_after_200_timeerrors() {
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, R1, 1_000_000, false);
        goto(&d, c + 100 * 2_034);
        d.replay_stop(0).unwrap();
        // The DUC took 1 016 of the 2 032 samples at the STOP: the cut leaves 66 560 - 1 016 = 65 544 after the drop.
        let end = c + 200 * 2_034 + 65_544 * 200;
        goto(&d, end + 1_000);
        let got = d.replay_poll().unwrap().reports;
        assert_eq!(got.len(), 128);
        assert_eq!(got[127], TxReport { code: TxCode::Underflow, tick: Some(end), channel: 0 });
        assert_eq!(got[..127], tes(c, 200)[73..200]);
    }

    #[test]
    fn rp2_t_advance_counts_the_drops() {
        // 32 late EOB commands at 1 MS/s behind each other give 6 400 TimeErrors: the cap counts them, and the loop takes all of them (a drop is an event per TimeError).
        let (d, _g) = ready(vec![]);
        set_rate(&d, R1);
        for _ in 0..32 {
            d.replay_play(&play(0, 0, 4000, 2_032, Some(-1), true)).unwrap();
        }
        let line = d.lock().replay.line.clone();
        let cap = line.cap();
        let steps = line.clone().advance_bounded(1_000_000_000_000_000, usize::MAX);
        assert!(steps >= 32 * 200 && steps <= cap, "{steps} events, cap {cap}");
        let _ = d.take_replay_unconfirmed();
    }

    #[test]
    fn rp2_a4_07_08_09_the_stop_depth_is_configurable() {
        // (rate, depth): item06's top at 5 MS/s, item09's top at 200 MS/s, and a value between at 1 MS/s.
        for (rate, depth) in [(5e6, 70_177), (200e6, 71_122), (1e6, 70_100)] {
            let ratio = (200e6 / rate) as i64;
            let (d, _g) = with(Some(FakeReplayConfig { stop_samples: depth, ..small() }), vec![]);
            d.replay_open(&[tx(0)]).unwrap();
            set_rate(&d, rate);
            // T10's shape: one long command, the STOP at 0: the UNDERFLOW `depth` samples on.
            d.replay_play(&play(0, 0, 4000, 1_000_000, None, false)).unwrap();
            d.replay_stop(0).unwrap();
            goto(&d, depth * ratio + 1_000);
            assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(depth * ratio), channel: 0 }], "rate {rate}");
            // T11b's shape: the second command reaches the budget (cut at its own end for an even depth, one sample before it for the odd one); the third is purged.
            let (d, _g) = with(Some(FakeReplayConfig { stop_samples: depth, ..small() }), vec![]);
            d.replay_open(&[tx(0)]).unwrap();
            set_rate(&d, rate);
            let first = 20_000;
            d.replay_play(&play(0, 0, 4000, first, None, false)).unwrap();
            d.replay_play(&play(0, 0, 4000, (depth as u64 - first + 1) & !1, None, false)).unwrap();
            d.replay_play(&play(0, 0, 4000, 10_000, None, false)).unwrap();
            d.replay_stop(0).unwrap();
            goto(&d, depth * ratio + 1_000);
            assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(depth * ratio), channel: 0 }], "rate {rate}: the cut is at the budget");
        }
    }

    #[test]
    #[should_panic(expected = "below one packet")]
    fn rp2_a4_09b_a_stop_depth_below_one_packet_is_refused() {
        let _ = with(Some(FakeReplayConfig { stop_samples: 2_031, ..small() }), vec![]);
    }

    #[test]
    fn rp2_a4_09c_the_configured_depth_decides_what_is_read() {
        // 200 MS/s, depth 71 122: the second command has 68 000 samples ahead of it, fewer than the depth though more than 66 560: it is read, and cut at the rest of the budget (3 122); with the default depth it
        // would have been purged.
        let (d, _g) = with(Some(FakeReplayConfig { stop_samples: 71_122, ..small() }), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 68_000, None, false)).unwrap();
        d.replay_play(&play(0, 0, 4000, 10_000, None, false)).unwrap();
        d.replay_stop(0).unwrap();
        goto(&d, 100_000);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::Underflow, tick: Some(71_122), channel: 0 }]);
        // Admission counts the same unread commands: behind 68 000 samples the first 1 000-sample command is read (fewer than the depth ahead), the second has 69 000 ahead (still fewer), the third 70 000, and the
        // fourth 71 000; from the fifth on the commands wait unread: 32 of them fit, the 37th play is refused.
        let (d, _g) = with(Some(FakeReplayConfig { stop_samples: 71_122, ..small() }), vec![]);
        d.replay_open(&[tx(0)]).unwrap();
        set_rate(&d, R200);
        d.replay_play(&play(0, 0, 4000, 68_000, None, false)).unwrap();
        let outcomes: Vec<bool> = (0..40).map(|_| d.replay_play(&play(0, 0, 4000, 1_000, None, false)).unwrap() == PlayOutcome::QueueFull).collect();
        assert_eq!(outcomes.iter().position(|full| *full), Some(36), "{outcomes:?}");
        let _ = d.take_replay_unconfirmed();
    }

    #[test]
    fn rp2_a4_09d_a_stop_depth_of_one_packet_is_accepted() {
        let _ = with(Some(FakeReplayConfig { stop_samples: 2_032, ..small() }), vec![]);
    }

    #[test]
    #[should_panic(expected = "below one packet")]
    fn rp2_a4_09e_a_zero_packet_is_refused() {
        let _ = with(Some(FakeReplayConfig { packet_samples: 0, stop_samples: 0, ..small() }), vec![]);
    }

    #[test]
    fn rp2_a4_14_an_untimed_command_under_a_timed_duc_drops_one_radio_packet() {
        // At 10 MS/s: a single timed packet leaves the DUC `Timed`; an untimed command after it has only its first radio packet timed (`axi_rate_change.v:411-419`, INFERRED): one TimeError and 2 032 / 20 = 102
        // input samples dropped (against 20 TimeErrors and 2 032 samples for a timed late command).
        let (d, _g) = ready(vec![]);
        set_rate(&d, 10e6);
        d.replay_play(&play(0, 0, 4000, 1_000, Some(100_000), false)).unwrap();
        goto(&d, 1_000_000);
        let c = tick(&d);
        d.replay_play(&play(0, 0, 4000, 4_000, None, false)).unwrap();
        let (start, end) = (span(&plays(&d)[1]).1, span(&plays(&d)[1]).2);
        assert_eq!((start, end), (c + 102 * 20 + 2, c + 102 * 20 + 2 + (4_000 - 102) * 20));
        goto(&d, end + 100_000);
        let got: Vec<_> = d.replay_poll().unwrap().reports.iter().map(|r| (r.code, r.tick.unwrap())).collect();
        assert_eq!(got.iter().filter(|r| r.0 == TxCode::TimeError).collect::<Vec<_>>(), vec![&(TxCode::TimeError, c)]);
    }

    #[test]
    fn rp2_a4_15_a_stop_during_a_drop_with_a_successor_and_room_left() {
        // 10 MS/s: a late P(67 000) and a queued P(10 000); the STOP after 10 TimeErrors finds 67 000 - 1 016 = 65 984 samples in the block (fewer than the budget): the first command is not cut, the successor is read
        // and cut to the 576 that are left, and its UNDERFLOW is at its end.
        let (d, _g) = ready(vec![]);
        goto(&d, 1_000_000);
        let c = late(&d, 10e6, 67_000, false);
        d.replay_play(&play(0, 0, 4000, 10_000, None, false)).unwrap();
        goto(&d, c + 10 * 2_034);
        d.replay_stop(0).unwrap();
        let end1 = c + 40_680 + (67_000 - 2_032) * 20;
        let end = end1 + 576 * 20;
        goto(&d, end + 1_000);
        let mut want = tes(c, 20);
        want.push(TxReport { code: TxCode::Underflow, tick: Some(end), channel: 0 });
        assert_eq!(d.replay_poll().unwrap().reports, want);
        assert_eq!((span(&plays(&d)[0]).2, span(&plays(&d)[1]).1, span(&plays(&d)[1]).2), (end1, end1, end));
    }

    #[test]
    fn rp2_s01_two_sends_in_flight_never_write_past_the_record() {
        // A record of exactly two chunks: two concurrent sends both fit, land one after the other, and a third (or a send that would not fit) is refused before it takes the link.
        let (d, _g) = ready(vec![]);
        d.replay_record(0, 0, 2 * MIB).unwrap();
        let (done, result) = std::sync::mpsc::channel();
        for k in 0..2i16 {
            let (sender, done) = (d.clone(), done.clone());
            d.host()
                .spawn("sender", move || {
                    let chunk = vec![[k + 1, 0]; (MIB / 4) as usize];
                    let _ = done.send(sender.replay_send(0, &chunk, Duration::from_secs(1)));
                })
                .unwrap();
        }
        let started = std::time::Instant::now();
        while d.host().blocked() < 2 {
            assert!(started.elapsed() < Duration::from_secs(10), "both senders reach their wait");
            std::thread::yield_now();
        }
        let over = d.replay_send(0, &[[0, 0]], Duration::from_secs(1)).unwrap_err();
        assert!(over.message.contains("past the"), "the space is reserved at the start of a send: {over:?}");
        d.host().sleep(Duration::from_millis(20));
        for _ in 0..2 {
            assert_eq!(result.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(), (MIB / 4) as usize);
        }
        assert_eq!(d.replay_fullness(0).unwrap(), 2 * MIB);
        let mut halves = {
            let st = d.lock();
            [st.replay.dram.get(&0).copied(), st.replay.dram.get(&(MIB / 4)).copied()]
        };
        halves.sort_unstable();
        assert_eq!(halves, [Some([1, 0]), Some([2, 0])], "each chunk landed in a place of its own");
    }

    #[test]
    fn rp2_s02_sends_of_two_ports_share_one_link() {
        let (d, _g) = ready(vec![]);
        let (done, result) = std::sync::mpsc::channel();
        for port in 0..2 {
            d.replay_record(port, 0, MIB).unwrap();
            let (sender, done) = (d.clone(), done.clone());
            d.host()
                .spawn("sender", move || {
                    let chunk = vec![[1i16, 1]; (MIB / 4) as usize];
                    let _ = done.send(sender.replay_send(port, &chunk, Duration::from_secs(1)));
                })
                .unwrap();
        }
        let started = std::time::Instant::now();
        while d.host().blocked() < 2 {
            assert!(started.elapsed() < Duration::from_secs(10), "both senders reach their wait");
            std::thread::yield_now();
        }
        let before = d.host().now();
        d.host().sleep(Duration::from_millis(20));
        for _ in 0..2 {
            result.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        }
        let need = Duration::from_nanos((u128::from(MIB) * 1_000_000_000).div_ceil(380_000_000) as u64);
        assert!(d.host().now() - before >= 20 * Duration::from_millis(1) && d.lock().replay.link_free - before >= 2 * need, "the second chunk starts when the first is through");
    }

    #[test]
    fn rp2_s03_the_issue_to_arrival_delay_makes_a_checked_play_late() {
        // `at` is 50 000 ticks (250 us) ahead of the issue: on time with no delay, late when the command takes 100 000 ticks to reach the radio.
        for (delay, late) in [(0, false), (100_000, true)] {
            let (d, _g) = with(Some(FakeReplayConfig { issue_delay_ticks: delay, ..small() }), vec![]);
            d.replay_open(&[tx(0)]).unwrap();
            let at = tick(&d) + 50_000;
            d.replay_play(&play(0, 0, 4000, 1000, Some(at), true)).unwrap();
            goto(&d, at + 10_000_000);
            assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first, .. } if dropped_first == late), "delay {delay}");
        }
    }

    /// A fake whose port 0 is connected, at 200 MS/s (ratio 1), with one packet of STOP depth.
    fn at_200_with(faults: Vec<FakeFault>) -> (Arc<FakeDevice>, Driver, i64) {
        let packet = FakeReplayConfig::default().packet_samples as i64;
        let (d, g) = with(Some(FakeReplayConfig { stop_samples: packet, ..small() }), faults);
        d.replay_open(&[tx(0)]).unwrap();
        set_rate(&d, 200e6);
        (d, g, packet)
    }

    #[test]
    fn rp2_s04_the_duc_follows_what_played_after_a_stop_cut() {
        // A timed command issued for far more than one packet leaves the DUC untimed. The STOP comes when the command is on the radio (`at` reached), so it cuts the run, not the queued command: the DUC
        // holds the time of one packet that played, and the next timed command is late (#142).
        let (d, _g, packet) = at_200_with(vec![]);
        let at = tick(&d) + 10_000;
        d.replay_play(&play(0, 0, 4000, 100_000, Some(at), false)).unwrap();
        goto(&d, at);
        d.replay_stop(0).unwrap();
        let cut_end = span(&plays(&d)[0]).2;
        assert!(cut_end <= at + packet + 1, "the first command was cut to one packet: {cut_end}");
        goto(&d, cut_end + 1_000);
        d.replay_play(&play(0, 0, 4000, 1000, Some(tick(&d) + 1_000_000), true)).unwrap();
        goto(&d, tick(&d) + 100_000_000);
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "the cut command played one packet: the DUC holds its time");
    }

    #[test]
    fn rp2_s04b_the_duc_follows_what_played_after_a_dram_cut() {
        // The other cut: the DRAM runs dry 1 000 ticks into a timed command of 100 000 samples; one packet played, so the DUC holds its time.
        let (d, _g, _) = at_200_with(vec![FakeFault::ReplayDramUnderflow(0, Duration::from_micros(5))]);
        let at = tick(&d) + 10_000;
        d.replay_play(&play(0, 0, 4000, 100_000, Some(at), false)).unwrap();
        goto(&d, at + 100_000);
        assert_eq!(d.replay_poll().unwrap().reports.len(), 1, "the UNDERFLOW of the dry DRAM");
        d.replay_play(&play(0, 0, 4000, 1000, Some(tick(&d) + 1_000_000), true)).unwrap();
        goto(&d, tick(&d) + 100_000_000);
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "1 000 samples played: the DUC holds the time");
    }

    #[test]
    fn rp2_s05_a_time_preset_moves_the_timeline() {
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1_000_000, None, true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        goto(&d, end / 2);
        let delta = 7_000_000_000;
        d.set_time_now(tick(&d) + delta).unwrap();
        goto(&d, end + delta + 10);
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1 + delta), channel: 0 }], "the run ends where its remainder puts it on the new count");
        assert_eq!(span(&plays(&d)[0]).2, end + delta, "the log reads the run on the new count too");
    }

    #[test]
    fn rp2_s05c_a_backward_preset_does_not_leave_the_idle_radio_in_the_old_epoch() {
        // An EOB command ends at tick ~2 000 000; the clock is then set back to 0; a timed play 100 000 ticks ahead must wait for its time, not be held past a stale idle mark.
        let (d, _g) = ready(vec![]);
        goto(&d, 2_000_000);
        d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
        goto(&d, 4_000_000);
        d.replay_poll().unwrap();
        d.set_time_now(0).unwrap();
        goto(&d, 1_000);
        d.replay_play(&play(0, 0, 4000, 1000, Some(tick(&d) + 100_000), true)).unwrap();
        goto(&d, 100_000_000);
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: false, .. }), "on time after the preset");
        assert_eq!(span(&last_play(&d)).1, 101_000);
    }

    #[test]
    fn rp2_s05d_a_forward_preset_over_a_waiting_time_makes_the_command_late() {
        // The radio's time check sees the new count past `at` (`radio_tx_core.v:337-356`): a TimeError at the new now, the first packet dropped.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1000, Some(500_000), true)).unwrap();
        advance_us(&d, 100);
        d.set_time_now(2_000_000).unwrap();
        goto(&d, 3_000_000);
        let reports = d.replay_poll().unwrap().reports;
        assert_eq!((reports[0].code, reports[0].tick), (TxCode::TimeError, Some(2_000_000)), "{reports:?}");
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }));
    }

    #[test]
    fn rp2_s05e_a_pps_armed_set_moves_the_timeline_at_its_edge() {
        // A timed command waits for 400 000 000; the clock is armed to hold 1 000 000 000 from the next PPS edge: the radio is late at the edge, a TimeError at the new count.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1000, Some(400_000_000), true)).unwrap();
        d.set_time_next_pps(1_000_000_000).unwrap();
        d.host().advance_for_test(Duration::from_millis(1_100));
        let reports = d.replay_poll().unwrap().reports;
        assert_eq!((reports.first().map(|r| r.code), reports.first().and_then(|r| r.tick)), (Some(TxCode::TimeError), Some(1_000_000_000)), "{reports:?}");
    }

    #[test]
    fn rp2_s05b_a_command_that_ended_before_a_preset_keeps_its_old_ticks_whether_or_not_it_was_polled() {
        let mut outcomes = Vec::new();
        for poll_first in [false, true] {
            let (d, _g) = ready(vec![]);
            d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
            let end = span(&plays(&d)[0]).2;
            goto(&d, end + 100);
            let mut got = Vec::new();
            if poll_first {
                got.extend(d.replay_poll().unwrap().reports);
            }
            d.set_time_now(tick(&d) + 7_000_000_000).unwrap();
            got.extend(d.replay_poll().unwrap().reports);
            assert_eq!(got, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }], "poll_first {poll_first}: the ACK was before the preset, at its old tick");
            outcomes.push(got);
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }

    #[test]
    fn rp2_s05f_a_command_that_ended_before_a_pps_edge_keeps_its_old_ticks() {
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 1000, None, true)).unwrap();
        let end = span(&plays(&d)[0]).2;
        d.set_time_next_pps(1_000_000_000).unwrap();
        d.host().advance_for_test(Duration::from_millis(1_100));
        assert_eq!(d.replay_poll().unwrap().reports, vec![TxReport { code: TxCode::BurstAck, tick: Some(end + 1), channel: 0 }], "the ACK was before the edge, at its old tick");
    }

    /// A timed command waits for 400 000 000 and the clock is armed to hold 1 000 000 000 from the next PPS edge; 1.1 s pass, so the edge is behind the fake and nobody has called a Replay call since.
    fn across_an_edge(d: &FakeDevice) {
        d.replay_play(&play(0, 0, 4000, 1000, Some(400_000_000), true)).unwrap();
        d.set_time_next_pps(1_000_000_000).unwrap();
        d.host().advance_for_test(Duration::from_millis(1_100));
    }

    #[test]
    fn rp2_s05g_every_path_that_reads_the_timeline_folds_a_passed_pps_arm_first() {
        // The outcome of the poll is the same whichever of these ran before it, across the edge: the command is late at the edge (a TimeError at the new count), never played in the old epoch.
        // Each path has its own device and its own edge, so the reader under test is the first call after it.
        for path in ["none", "take_replay_unconfirmed", "replay_playing", "replay_log", "replay_emitted"] {
            let (d, _g) = ready(vec![]);
            upload(&d, 0, 0, &ramp(1000, 1));
            across_an_edge(&d);
            // What a reader shows: the plays of the log, or the first emitted sample; read once before the poll and once after it, the same on the folded timeline (dropped whole: nothing emitted).
            let view = |d: &FakeDevice| match path {
                "replay_log" => format!("{:?}", plays(d)),
                "replay_emitted" => format!("{:?}", d.replay_emitted(0, 0)),
                _ => String::new(),
            };
            let before = match path {
                "take_replay_unconfirmed" => format!("{:?}", d.take_replay_unconfirmed()),
                "replay_playing" => format!("{:?}", d.replay_playing(0)),
                _ => view(&d),
            };
            let reports = d.replay_poll().unwrap().reports;
            assert_eq!((reports.first().map(|r| r.code), reports.first().and_then(|r| r.tick)), (Some(TxCode::TimeError), Some(1_000_000_000)), "{path}: {reports:?}");
            assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "{path}");
            let after = match path {
                "take_replay_unconfirmed" => "None".to_string(),
                "replay_playing" => "false".to_string(),
                _ => view(&d),
            };
            assert_eq!(before, after, "{path}: read before the poll, the same as after it");
        }
    }

    #[test]
    fn rp2_s05h_a_drop_after_a_pps_edge_reads_the_folded_timeline() {
        // The late command is dropped whole at the edge (no EOB left unconfirmed): dropping the fake unpolled is quiet; read in the old epoch it would be a finished, unread burst.
        let (d, _g) = checked();
        across_an_edge(&d);
        assert_eq!(drop_panics(d), None);
    }

    #[test]
    fn rp2_s05i_a_pps_fold_past_the_tick_range_is_an_error_not_a_panic() {
        let (d, _g) = ready(vec![]);
        d.set_time_now(i64::MAX - 10).unwrap();
        d.set_time_next_pps(0).unwrap();
        d.host().advance_for_test(Duration::from_millis(1_100));
        assert!(d.set_time_now(0).is_err(), "the count at the edge is not a tick count");
    }

    #[test]
    fn rp2_s05j_a_preset_moves_the_dequeue_of_a_waiting_or_dropping_command_in_the_log() {
        let dequeue = |d: &FakeDevice| match last_play(d) {
            ReplayEvent::Play { dequeue, .. } => dequeue,
            other => panic!("not a play: {other:?}"),
        };
        // `to`: a preset that leaves the command waiting for its `at`, and one past it (the command is late, a drop from the new now).
        for (to, name) in [(1_000_000, "still waiting"), (15_000_000, "late")] {
            let (d, _g) = ready(vec![]);
            let t0 = tick(&d);
            d.replay_play(&play(0, 0, 4000, 1000, Some(t0 + 10_000_000), true)).unwrap();
            let before = dequeue(&d);
            d.set_time_now(t0 + to).unwrap();
            assert_eq!(dequeue(&d), before + to, "{name}: the dequeue moves with the count");
        }
        // A command already dropping (it arrived late) when the preset comes.
        let (d, _g) = ready(vec![]);
        goto(&d, 100_000);
        d.replay_play(&play(0, 0, 4000, 1000, Some(50_000), true)).unwrap();
        let before = dequeue(&d);
        d.set_time_now(tick(&d) + 7_000).unwrap();
        assert_eq!(dequeue(&d), before + 7_000, "dropping: the dequeue moves with the count");
    }

    #[test]
    fn rp2_s09_a_command_queued_behind_a_dropped_one_is_judged_when_it_reaches_the_radio() {
        // A is late and dropped whole with its EOB: the radio is idle again, no gap, DUC fresh. B was issued while A was dropping, with an `at` after its issue and before A's drop ended: at B's arrival that `at` has passed, so B is late too. Judged at its issue it would stream.
        let (d, _g) = ready(vec![]);
        goto(&d, 100_000);
        let t0 = tick(&d);
        d.replay_play(&play(0, 0, 4000, 20, Some(50_000), true)).unwrap();
        d.replay_play(&play(0, 0, 4000, 1000, Some(t0 + 1_000), true)).unwrap();
        goto(&d, t0 + 100_000_000);
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "B is late when it reaches the radio");
    }

    #[test]
    fn rp2_s06_an_empty_send_on_a_bad_port_is_refused() {
        let (d, _g) = ready(vec![]);
        assert!(d.replay_send(2, &[], Duration::from_secs(1)).is_err());
        // On a valid port with no record an empty send is 0, as on the native device (and no send is counted).
        assert_eq!(d.replay_send(0, &[], Duration::from_secs(1)).unwrap(), 0);
    }

    #[test]
    fn rp2_s07_the_gap_after_an_eob_follows_the_burst_length_on_the_replay_line() {
        // At 1 MS/s (ratio 200) a closed burst of at most 32 samples leaves 15 samples (3 000 ticks), a longer one 3 samples (600 ticks); the burst counts across a chain.
        let late = |d: &FakeDevice| matches!(last_play(d), ReplayEvent::Play { dropped_first: true, .. });
        let after = |d: &FakeDevice, first: &[(u64, bool)], gap: i64| {
            let mut t = tick(d) + 10_000 * US;
            for (n, eob) in first {
                d.replay_play(&play(0, 0, 4000, *n, if t > 0 { Some(t) } else { None }, *eob)).unwrap();
                t = 0;
            }
            let end = span(&plays(d)[first.len() - 1]).2;
            d.replay_play(&play(0, 0, 4000, 20, Some(end + gap), true)).unwrap();
            late(d)
        };
        let (d, _g) = ready(vec![]);
        assert!(after(&d, &[(20, true)], 2_999), "20 samples: inside the short gap");
        let (d, _g) = ready(vec![]);
        assert!(!after(&d, &[(20, true)], 3_000), "20 samples: at the short gap");
        let (d, _g) = ready(vec![]);
        assert!(!after(&d, &[(20, false), (20, true)], 1_000), "a chain of 40 samples is a long burst: three samples");
        let (d, _g) = ready(vec![]);
        assert!(after(&d, &[(20, false), (20, true)], 599), "inside the three samples");
    }

    #[test]
    fn rp2_s08_a_command_dropped_whole_with_its_eob_closes_the_burst_count() {
        // A: timed, 20 samples, no EOB (DUC holds the time). B: any command is late, dropped whole with its EOB. C: 20 samples with EOB. The burst is C's own 20 (short gap, 3 000 ticks), not A's and C's.
        let (d, _g) = ready(vec![]);
        d.replay_play(&play(0, 0, 4000, 20, Some(tick(&d) + 10_000 * US), false)).unwrap();
        goto(&d, tick(&d) + 100_000_000);
        d.replay_poll().unwrap();
        d.replay_play(&play(0, 0, 4000, 100, Some(tick(&d) + 10_000 * US), true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }) && span(&last_play(&d)).1 == span(&last_play(&d)).2, "B is dropped whole");
        goto(&d, tick(&d) + 100_000_000);
        d.replay_poll().unwrap();
        d.replay_play(&play(0, 0, 4000, 20, None, true)).unwrap();
        let end = span(&last_play(&d)).2;
        d.replay_play(&play(0, 0, 4000, 20, Some(end + 1_000), true)).unwrap();
        assert!(matches!(last_play(&d), ReplayEvent::Play { dropped_first: true, .. }), "inside the short gap of C's 20 samples");
    }
}
