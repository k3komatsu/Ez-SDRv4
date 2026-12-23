//! The receive side of the fake's Replay block (spec 18 UR-33e): the receive radios, the input of each port, the record range it writes and the readout of a port over the device link. [`RxLine`] is pure:
//! it has no lock and no clock, the fake passes `now` (device ticks) and the DRAM, and a sample's value comes from the caller. The behaviour modelled is the one of bench RX-0 and of the FPGA sources
//! (design 8c RX §2.2 and §6): a port has one input and one write position, a full record stops taking words and they wait on the input, a restart sets the count and the address back and keeps the input,
//! a late command streams nothing.

use std::collections::{BTreeMap, HashMap, VecDeque};

use super::super::Iq;
use crate::replay::{REPLAY_QUEUE, ReplayPlay, ReplayRole, SAMPLE_BYTES};

/// The value of the sample receive channel `chan` produces at device tick `tick`, one sample `ratio` ticks.
pub(crate) type Content<'a> = &'a dyn Fn(usize, i64, i64) -> Iq;

/// What the line is built from (`FakeReplayConfig` and the receive faults).
#[derive(Clone, Default)]
pub(crate) struct RxModel {
    pub ports: usize,
    pub mem_bytes: u64,
    /// Samples of one memory word.
    pub word_samples: u64,
    /// Output samples of one packet of a radio.
    pub spp: u64,
    /// Samples of one packet of a readout.
    pub recv_max: u64,
    pub mcr: u64,
    pub readout_bytes_per_s: u64,
    pub read_after_stop: u64,
    /// The samples of a radio's packets a port's input holds behind a full record; a packet that does not fit overruns the radio (INFERRED: bench R9 saw the overrun, not the depth).
    pub input_samples: u64,
    /// `FakeFault::ReplayRecordOverrun`: (port, output sample index), each once.
    pub overrun: Vec<(usize, u64)>,
    /// `FakeFault::ReplayRecordHeadLoss`: (port, samples still to lose).
    pub head_loss: Vec<(usize, u64)>,
    /// A scripted overrun never takes a port's first command after the open: that one is the arm's proving record (UR-13d).
    pub spare_first: bool,
    /// `FakeFault::ReplayRadioStopIgnored`: (slot, front end).
    pub deaf: Vec<(usize, usize)>,
    /// How long after the next `record` or restart of a port that overran the words stuck behind the overrun land (bench 2026-12-23: the X300 read none right after the `record` and all 0.2 ms after it). 0: they land at the `record`, and a scripted overrun leaves none.
    pub behind_ticks: i64,
}

#[derive(Clone, Default)]
struct RxPort {
    /// The record range, bytes: offset 0 and the whole memory until a `record` sets one.
    offset: u64,
    bytes: u64,
    landed: u64,
    input: VecDeque<Iq>,
    /// A radio overran into this port since its last `record` or restart, and the words a scripted overrun left on the way.
    overran: bool,
    behind: Vec<Iq>,
    /// The radio commands this port's radio has taken.
    commands: u64,
    cmds: VecDeque<Readout>,
    ready: VecDeque<Packet>,
}

#[derive(Clone, Copy)]
struct Capture {
    /// The tick of sample 0.
    at: i64,
    ratio: i64,
    /// Output samples in all, and the ones that have left the radio.
    n: u64,
    sent: u64,
}

#[derive(Clone, Default)]
struct RxRadio {
    /// The port its samples go to; `None`: nowhere.
    port: Option<usize>,
    chan: usize,
    cmd: Option<Capture>,
}

#[derive(Clone, Copy)]
struct Readout {
    issued: i64,
    /// The first sample of its region and the region's length, in samples.
    first: u64,
    cycle: u64,
    num: u64,
    sent: u64,
    at: Option<i64>,
    eob: bool,
}

/// One packet of a readout that has reached the host, with what the DRAM held when it arrived (a never-written sample reads zero).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Packet {
    pub data: Vec<Iq>,
    pub tick: Option<i64>,
    pub eob: bool,
    /// The device tick it arrived at (test oracle).
    pub arrived: i64,
}

#[derive(Clone, Default)]
pub(crate) struct RxLine {
    model: RxModel,
    ports: Vec<RxPort>,
    radios: BTreeMap<(usize, usize), RxRadio>,
    /// The record side's report queue (UHD's `rx_metadata_t` codes).
    reports: VecDeque<i32>,
    /// Words that are still to reach a port's input: (tick, port, samples).
    pending: Vec<(i64, usize, Vec<Iq>)>,
    /// The tick the readout link is busy until, and the port it served last.
    link_free: i64,
    last_port: usize,
    /// The last instant `advance` was brought to.
    now: i64,
}

const LATE_COMMAND: i32 = 0x2;
const OVERFLOW: i32 = 0x8;

impl RxLine {
    pub fn new(model: RxModel) -> RxLine {
        assert!(model.head_loss.iter().all(|&(_, n)| n % model.word_samples == 0), "a head loss is whole words: the count a device shows is in words");
        let port = RxPort { bytes: model.mem_bytes, ..RxPort::default() };
        RxLine { ports: vec![port; model.ports], link_free: i64::MIN / 4, last_port: model.ports.saturating_sub(1), model, ..RxLine::default() }
    }

    fn report(&mut self, code: i32) {
        if self.reports.len() == REPLAY_QUEUE {
            self.reports.pop_front();
        }
        self.reports.push_back(code);
    }

    pub fn drain_reports(&mut self) -> Vec<i32> {
        self.reports.drain(..).collect()
    }

    /// The radios of the receive roles feed their ports, every other radio feeds nothing.
    pub fn wire(&mut self, roles: &[ReplayRole]) {
        self.radios.values_mut().for_each(|r| r.port = None);
        for (port, role) in roles.iter().enumerate() {
            if let ReplayRole::Rx { slot, frontend, rx_channel } = *role {
                let radio = self.radios.entry((slot, frontend)).or_default();
                (radio.port, radio.chan) = (Some(port), rx_channel);
            }
        }
    }

    /// Words reach `port`'s input at tick `due`.
    pub fn arrive_later(&mut self, due: i64, port: usize, samples: Vec<Iq>) {
        self.pending.push((due, port, samples));
    }

    /// Writes what the input holds in whole words, as far as the record range has room.
    fn land(&mut self, port: usize, dram: &mut HashMap<u64, Iq>) {
        let p = &mut self.ports[port];
        let word = self.model.word_samples;
        let n = ((p.bytes - p.landed) / SAMPLE_BYTES).min(p.input.len() as u64) / word * word;
        let first = (p.offset + p.landed) / SAMPLE_BYTES;
        for (i, sample) in p.input.drain(..n as usize).enumerate() {
            dram.insert(first + i as u64, sample);
        }
        p.landed += n * SAMPLE_BYTES;
    }

    /// Samples that reach a port's input now (an upload, or an old process's words): the input holds them all.
    pub fn arrive(&mut self, port: usize, samples: &[Iq], dram: &mut HashMap<u64, Iq>) {
        self.ports[port].input.extend(samples);
        self.land(port, dram);
    }

    pub fn record(&mut self, port: usize, offset: u64, bytes: u64, dram: &mut HashMap<u64, Iq>) {
        (self.ports[port].offset, self.ports[port].bytes) = (offset, bytes);
        self.restart(port, dram);
    }

    pub fn restart(&mut self, port: usize, dram: &mut HashMap<u64, Iq>) {
        let p = &mut self.ports[port];
        if std::mem::take(&mut p.overran) && self.model.behind_ticks > 0 {
            let mut held: Vec<Iq> = p.input.drain(..).collect();
            held.append(&mut p.behind);
            self.arrive_later(self.now + self.model.behind_ticks, port, held);
        }
        self.ports[port].landed = 0;
        self.land(port, dram);
    }

    /// The bytes written since the last record or restart.
    pub fn fullness(&self, port: usize) -> u64 {
        self.ports[port].landed
    }

    /// `NUM_SAMPS_AND_DONE` of `n` output samples from tick `at`; `false`: the radio already has a command.
    #[must_use]
    pub fn start(&mut self, radio: (usize, usize), at: i64, n: u64, ratio: i64, now: i64) -> bool {
        let r = self.radios.entry(radio).or_default();
        if r.cmd.is_some() {
            return false;
        }
        if at <= now {
            self.report(LATE_COMMAND);
        } else if n > 0 {
            r.cmd = Some(Capture { at, ratio, n, sent: 0 });
            if let Some(port) = r.port {
                self.ports[port].commands += 1;
            }
        }
        true
    }

    /// A radio a killed process left streaming into `port` since `at`, with no end.
    pub fn left_recording(&mut self, radio: (usize, usize), port: usize, at: i64, ratio: i64) {
        let r = self.radios.entry(radio).or_default();
        (r.port, r.cmd) = (Some(port), Some(Capture { at, ratio, n: u64::MAX / 8, sent: 0 }));
    }

    /// The tick of the radio's next packet, the samples it ends before, and whether an overrun ends it there.
    fn next_packet(&self, r: &RxRadio) -> Option<(i64, u64, bool)> {
        let c = r.cmd?;
        let full = (c.sent + self.model.spp).min(c.n);
        let trip = self
            .model
            .overrun
            .iter()
            .filter(|(port, m)| Some(*port) == r.port && !(self.model.spare_first && self.ports[*port].commands == 1) && *m >= c.sent && *m <= full && *m < c.n)
            .map(|o| o.1)
            .min();
        let end = trip.unwrap_or(full);
        Some((c.at + (end.max(c.sent + 1) - 1) as i64 * c.ratio, end, trip.is_some()))
    }

    /// The samples `[sent, end)` of the radio's command leave it as one packet; an odd end is made a whole word by repeating the last sample. `true`: the port's input could not hold it, what fits
    /// stays and the radio stops (as the radio ends its packet where it overruns, design 8c RX §2.2).
    #[must_use]
    fn emit(&mut self, radio: (usize, usize), end: u64, dram: &mut HashMap<u64, Iq>, content: Content) -> bool {
        let word = self.model.word_samples;
        let r = self.radios.get_mut(&radio).expect("a radio with a command");
        let c = r.cmd.as_mut().expect("a command");
        let (port, chan, capture) = (r.port, r.chan, *c);
        c.sent = end;
        if c.sent == c.n {
            r.cmd = None;
        }
        let Some(port) = port else { return false };
        let mut packet: Vec<Iq> = (capture.sent..end).map(|i| content(chan, capture.at + i as i64 * capture.ratio, capture.ratio)).collect();
        if let Some((_, left)) = self.model.head_loss.iter_mut().find(|(lossy, _)| *lossy == port) {
            let lost = (*left).min(packet.len() as u64);
            packet.drain(..lost as usize);
            *left -= lost;
        }
        if let Some(&last) = packet.last() {
            packet.resize((packet.len() as u64).div_ceil(word) as usize * word as usize, last);
        }
        let p = &self.ports[port];
        let free = ((p.bytes - p.landed) / SAMPLE_BYTES + self.model.input_samples).saturating_sub(p.input.len() as u64) / word * word;
        let overrun = packet.len() as u64 > free;
        packet.truncate(free as usize);
        self.ports[port].overran |= overrun;
        if overrun {
            self.radios.get_mut(&radio).expect("found above").cmd = None;
        }
        self.arrive(port, &packet, dram);
        overrun
    }

    /// An untimed STOP of a radio: a waiting command is dropped, a streaming one is cut inside its packet.
    pub fn stop(&mut self, radio: (usize, usize), now: i64, dram: &mut HashMap<u64, Iq>, content: Content) {
        self.advance(now, dram, content);
        if self.model.deaf.contains(&radio) {
            return;
        }
        let Some(c) = self.radios.get(&radio).and_then(|r| r.cmd) else { return };
        let taken = if now < c.at { 0 } else { (((now - c.at) / c.ratio) as u64 + 1).min(c.n) };
        if taken > c.sent && self.emit(radio, taken, dram, content) {
            self.report(OVERFLOW);
        }
        self.radios.get_mut(&radio).expect("found above").cmd = None;
    }

    fn packet_ticks(&self, samples: u64) -> i64 {
        (u128::from(samples * SAMPLE_BYTES) * u128::from(self.model.mcr)).div_ceil(u128::from(self.model.readout_bytes_per_s)) as i64
    }

    /// The next packet the readout link finishes: its arrival and port. The ports with a command take turns on the one link.
    fn next_transfer(&self) -> Option<(i64, usize)> {
        let ports = self.ports.len();
        let (start, _, port, c) = self
            .ports
            .iter()
            .enumerate()
            .filter_map(|(p, port)| port.cmds.front().map(|c| (self.link_free.max(c.issued), (p + ports - self.last_port - 1) % ports, p, c)))
            .min_by_key(|t| (t.0, t.1))?;
        Some((start + self.packet_ticks(self.model.recv_max.min(c.num - c.sent)), port))
    }

    /// The tick of the next readout packet's arrival, of any port.
    pub fn next_arrival(&self) -> Option<i64> {
        self.next_transfer().map(|t| t.0)
    }

    fn transfer(&mut self, arrived: i64, port: usize, dram: &HashMap<u64, Iq>) {
        let recv_max = self.model.recv_max;
        let p = &mut self.ports[port];
        let c = p.cmds.front_mut().expect("a transfer has a command");
        let samples = recv_max.min(c.num - c.sent);
        let data = (c.sent..c.sent + samples).map(|i| dram.get(&(c.first + i % c.cycle)).copied().unwrap_or_default()).collect();
        let packet = Packet { data, tick: c.at.filter(|_| c.sent == 0), eob: c.eob && c.sent + samples == c.num, arrived };
        c.sent += samples;
        if c.sent == c.num {
            p.cmds.pop_front();
        }
        p.ready.push_back(packet);
        (self.link_free, self.last_port) = (arrived, port);
    }

    /// Brings radios, pending words and the readout link up to `now`, earliest event first.
    pub fn advance(&mut self, now: i64, dram: &mut HashMap<u64, Iq>, content: Content) {
        self.now = now;
        loop {
            let word = self.pending.iter().enumerate().map(|(i, p)| (p.0, i)).min();
            let radio = self.radios.iter().filter_map(|(key, r)| self.next_packet(r).map(|(t, end, trip)| (t, *key, end, trip))).min();
            let link = self.next_transfer();
            let first = [word.map(|w| w.0), radio.map(|r| r.0), link.map(|l| l.0)].into_iter().flatten().min();
            let Some(tick) = first.filter(|t| *t <= now) else { break };
            if let Some((_, i)) = word.filter(|w| w.0 == tick) {
                let (_, port, samples) = self.pending.remove(i);
                self.arrive(port, &samples, dram);
            } else if let Some((_, key, end, trip)) = radio.filter(|r| r.0 == tick) {
                let port = self.radios[&key].port;
                let full = self.emit(key, end, dram, content);
                if let Some(port) = port.filter(|_| trip) {
                    let p = &mut self.ports[port];
                    p.overran = true;
                    // An open range takes what comes: a radio that overran before its first word left nothing behind.
                    if self.model.behind_ticks > 0 && end > 0 {
                        // A packet's worth, of no sample of the record.
                        p.behind = vec![[i16::MIN; 2]; (self.model.spp / self.model.word_samples * self.model.word_samples) as usize];
                    }
                }
                if trip {
                    self.radios.get_mut(&key).expect("just emitted").cmd = None;
                    if let Some(i) = self.model.overrun.iter().position(|o| Some(o.0) == port && o.1 == end) {
                        self.model.overrun.remove(i);
                    }
                }
                if trip || full {
                    self.report(OVERFLOW);
                }
            } else if let Some((arrived, port)) = link {
                self.transfer(arrived, port, dram);
            }
        }
    }

    /// The readout `play` asks for: packets over the link, the first stamped `at`, the last with the end of burst if the command closes one. `false`: the port's queue holds `depth` commands.
    #[must_use]
    pub fn play(&mut self, play: &ReplayPlay, now: i64, depth: usize) -> bool {
        let cmds = &mut self.ports[play.port].cmds;
        if cmds.len() >= depth {
            return false;
        }
        cmds.push_back(Readout { issued: now, first: play.offset_bytes / SAMPLE_BYTES, cycle: play.buffer_bytes / SAMPLE_BYTES, num: play.num_samps, sent: 0, at: play.at, eob: play.eob });
        true
    }

    /// A STOP of a port's readout: the queued commands go, and at most `read_after_stop` (at least 1) packets of the running one still arrive, the last with the end of burst.
    pub fn stop_readout(&mut self, port: usize) {
        let keep = self.model.read_after_stop * self.model.recv_max;
        let cmds = &mut self.ports[port].cmds;
        cmds.truncate(1);
        if let Some(c) = cmds.front_mut() {
            (c.num, c.eob) = (c.num.min(c.sent + keep), true);
        }
    }

    pub fn take(&mut self, port: usize) -> Option<Packet> {
        self.ports[port].ready.pop_front()
    }

    /// The device clock's count moved by `delta`, to `new_now`: what is under way moves with it. A command still waiting keeps its `at`, the host's value on the new clock, and is late if the count has passed it.
    pub fn rebase(&mut self, delta: i64, new_now: i64) {
        let mut late = 0;
        for r in self.radios.values_mut() {
            let Some(c) = r.cmd.as_mut() else { continue };
            if c.at <= new_now - delta {
                c.at += delta;
            } else if c.at <= new_now {
                r.cmd = None;
                late += 1;
            }
        }
        (0..late).for_each(|_| self.report(LATE_COMMAND));
        self.pending.iter_mut().for_each(|p| p.0 += delta);
        for p in &mut self.ports {
            p.cmds.iter_mut().for_each(|c| c.issued += delta);
            p.ready.iter_mut().for_each(|r| r.arrived += delta);
        }
        self.link_free += delta;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::device::{Device, DeviceError, Dir, FakeConfig, FakeDevice, FakeFault, Settings};
    use crate::host::{ClockMode, Driver};
    use crate::replay::ReplayRecv;
    use crate::{FakeReplayConfig, LeftRecording};

    /// The value a radio of the tests gives: it names the channel and the tick.
    fn signal(chan: usize, tick: i64, _ratio: i64) -> Iq {
        [(tick % 30_011) as i16, chan as i16 + 1]
    }

    const MEM_SAMPLES: u64 = 400;

    fn line(ports: usize, spp: u64) -> RxLine {
        let model = RxModel {
            ports,
            mem_bytes: MEM_SAMPLES * 4,
            word_samples: 2,
            spp,
            input_samples: spp,
            recv_max: 7,
            mcr: 200_000_000,
            readout_bytes_per_s: 800_000_000,
            read_after_stop: 3,
            ..RxModel::default()
        };
        let mut line = RxLine::new(model);
        line.wire(&[ReplayRole::Rx { slot: 0, frontend: 0, rx_channel: 0 }, ReplayRole::Rx { slot: 1, frontend: 0, rx_channel: 1 }][..ports]);
        line
    }

    // ------------------------------------------------ the reference model (written from the rules, not from RxLine)

    /// One port and its radio, in output samples: every word that ever reached the input, the next one to be written and the samples written since the last restart.
    #[derive(Default)]
    struct Model {
        arrived: Vec<Iq>,
        next: usize,
        offset: u64,
        len: u64,
        written: u64,
        dram: HashMap<u64, Iq>,
        /// (tick of sample 0, samples, samples that have left the radio)
        radio: Option<(i64, u64, u64)>,
        spp: u64,
        ratio: i64,
        /// The words of a radio's packets the input holds behind the range.
        holds: u64,
        /// (tick, samples) of old words on their way.
        coming: Vec<(i64, Vec<Iq>)>,
        overruns: usize,
    }

    impl Model {
        fn write(&mut self) {
            while self.written < self.len && self.next + 1 < self.arrived.len() {
                for k in 0..2 {
                    self.dram.insert(self.offset + self.written + k, self.arrived[self.next + k as usize]);
                }
                self.next += 2;
                self.written += 2;
            }
        }

        fn packet(&mut self, end: u64) {
            let (at, n, sent) = self.radio.expect("a radio");
            let before = self.arrived.len();
            self.arrived.extend((sent..end).map(|i| signal(0, at + i as i64 * self.ratio, self.ratio)));
            if (end - sent) % 2 == 1 {
                let last = *self.arrived.last().expect("a sample");
                self.arrived.push(last);
            }
            self.radio = (end < n).then_some((at, n, end));
            self.write();
            // What still waits is more than the input holds: the rest of this packet is lost and the radio stops.
            let most = before.max(self.next + self.holds as usize);
            if self.arrived.len() > most {
                self.arrived.truncate(most);
                self.radio = None;
                self.overruns += 1;
            }
        }

        /// Old words and packets in time order, the words first at one tick.
        fn advance(&mut self, now: i64) {
            loop {
                let word = self.coming.iter().map(|c| c.0).min();
                let packet = self.radio.map(|(at, n, sent)| {
                    let end = (sent + self.spp).min(n);
                    (at + (end - 1) as i64 * self.ratio, end)
                });
                match (word, packet) {
                    (Some(due), _) if due <= now && packet.is_none_or(|p| due <= p.0) => {
                        let i = self.coming.iter().position(|c| c.0 == due).expect("found");
                        let (_, samples) = self.coming.remove(i);
                        self.arrived.extend(samples);
                        self.write();
                    }
                    (_, Some((tick, end))) if tick <= now => self.packet(end),
                    _ => break,
                }
            }
        }

        fn stop(&mut self, now: i64) {
            self.advance(now);
            let Some((at, n, sent)) = self.radio else { return };
            let taken = (0..n).take_while(|i| at + *i as i64 * self.ratio <= now).count() as u64;
            if taken > sent {
                self.packet(taken);
            }
            self.radio = None;
        }
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    #[test]
    fn rx3_c01_record_matches_the_reference_model() {
        for seed in 1..=200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let spp = [8, 16, 32][rng.below(3) as usize];
            let ratio = [1, 4][rng.below(2) as usize];
            let mut line = line(1, spp);
            let mut dram = HashMap::new();
            let holds = [2, spp, 3 * spp][rng.below(3) as usize];
            line.model.input_samples = holds;
            let mut model = Model { len: MEM_SAMPLES, spp, ratio, holds, ..Model::default() };
            let mut now = 1_000;
            for step in 0..30 {
                let what = format!("seed {seed}, step {step}");
                match rng.below(7) {
                    0 => {
                        // Ranges shorter and longer than a command.
                        let most = if rng.below(2) == 0 { spp } else { 100 };
                        let (off, len) = (2 * rng.below(100), 2 * (1 + rng.below(most)));
                        line.record(0, off * 4, len * 4, &mut dram);
                        (model.offset, model.len, model.written) = (off, len, 0);
                        model.write();
                    }
                    1 => {
                        line.restart(0, &mut dram);
                        model.written = 0;
                        model.write();
                    }
                    2 => {
                        let n = [2, spp * (1 + rng.below(4)) + rng.below(5) - 2, 1 + rng.below(100)][rng.below(3) as usize];
                        let at = now - 10 + rng.below(60) as i64;
                        line.advance(now, &mut dram, &signal);
                        model.advance(now);
                        let free = model.radio.is_none();
                        assert_eq!(line.start((0, 0), at, n, ratio, now), free, "{what}");
                        if free && at > now {
                            model.radio = Some((at, n, 0));
                        }
                    }
                    6 => {
                        let due = now + rng.below(2 * spp * ratio as u64) as i64;
                        let old: Vec<Iq> = (0..2 * (1 + rng.below(20))).map(|i| [-(i as i16) - 1, step as i16]).collect();
                        line.arrive_later(due, 0, old.clone());
                        model.coming.push((due, old));
                    }
                    3 => {
                        line.stop((0, 0), now, &mut dram, &signal);
                        model.stop(now);
                    }
                    _ => {
                        now += rng.below(3 * spp * ratio as u64) as i64;
                        line.advance(now, &mut dram, &signal);
                        model.advance(now);
                    }
                }
                assert_eq!(line.fullness(0), model.written * 4, "{what}: fullness");
                let addresses = |d: &HashMap<u64, Iq>| d.keys().copied().collect::<std::collections::BTreeSet<_>>();
                assert_eq!(addresses(&dram), addresses(&model.dram), "{what}: written addresses");
                assert_eq!(line.reports.iter().filter(|c| **c == OVERFLOW).count(), model.overruns, "{what}: overruns");
            }
            assert_eq!(dram, model.dram, "seed {seed}: DRAM");
        }
    }

    #[test]
    fn rx3_c02_named_sequences() {
        let at = |i: u64, dram: &HashMap<u64, Iq>| dram.get(&i).copied();
        // A future start, then a STOP before its time: nothing ever.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        assert!(l.start((0, 0), 100, 16, 1, 0));
        assert!(!l.start((0, 0), 200, 16, 1, 0), "a waiting radio takes no second command");
        l.stop((0, 0), 50, &mut d, &signal);
        l.advance(1_000, &mut d, &signal);
        assert_eq!((l.fullness(0), d.len(), l.drain_reports()), (0, 0, vec![]));
        // A late command streams nothing and reports once.
        assert!(l.start((0, 0), 1_000, 16, 1, 1_000));
        l.advance(2_000, &mut d, &signal);
        assert_eq!((l.fullness(0), l.drain_reports()), (0, vec![LATE_COMMAND]));
        // A full range keeps the rest on the input, and the next restart takes it.
        l.record(0, 0, 8 * 4, &mut d);
        assert!(l.start((0, 0), 2_001, 16, 1, 2_000));
        l.advance(2_009, &mut d, &signal);
        assert_eq!((l.fullness(0), at(7, &d), at(8, &d)), (32, Some(signal(0, 2_008, 1)), None));
        l.advance(3_000, &mut d, &signal);
        assert_eq!(l.fullness(0), 32, "the range is full");
        l.restart(0, &mut d);
        assert_eq!((l.fullness(0), at(0, &d), at(7, &d)), (32, Some(signal(0, 2_009, 1)), Some(signal(0, 2_016, 1))));
        l.restart(0, &mut d);
        assert_eq!(l.fullness(0), 0, "and then nothing is left");
        // What is left of one packet after a range that filled: three words.
        l.record(0, 0, 2 * 4, &mut d);
        assert!(l.start((0, 0), 4_000, 8, 1, 3_000));
        l.advance(5_000, &mut d, &signal);
        l.record(0, 100 * 4, 100 * 4, &mut d);
        assert_eq!((l.fullness(0), at(100, &d), at(105, &d), at(106, &d)), (24, Some(signal(0, 4_002, 1)), Some(signal(0, 4_007, 1)), None));
        // An overrun at output sample m: m samples (rounded up to a word with a copy), one report, the radio stops; once. An even and an odd m.
        for m in [12u64, 13] {
            let mut l = line(2, 8);
            l.model.overrun = vec![(0, m)];
            let mut d = HashMap::new();
            assert!(l.start((0, 0), 10, 64, 4, 0));
            assert!(l.start((1, 0), 10, 16, 4, 0));
            l.record(1, 200 * 4, 100 * 4, &mut d);
            l.advance(100_000, &mut d, &signal);
            assert_eq!(l.fullness(0), m.div_ceil(2) * 2 * 4, "m {m}");
            assert_eq!(at(m - 1, &d), Some(signal(0, 10 + (m as i64 - 1) * 4, 4)));
            assert_eq!(at(m.div_ceil(2) * 2 - 1, &d), Some(signal(0, 10 + (m as i64 - 1) * 4, 4)), "the odd half is a copy");
            assert_eq!(l.fullness(1), 64, "the other port goes on");
            assert_eq!(at(200, &d), Some(signal(1, 10, 4)));
            assert_eq!(l.drain_reports(), [OVERFLOW]);
            assert!(l.start((0, 0), 200_000, 16, 4, 100_000), "the radio stopped");
            l.record(0, 0, 100 * 4, &mut d);
            l.advance(300_000, &mut d, &signal);
            assert_eq!(l.fullness(0), 64, "the fault fired once");
        }
        // A radio whose port went to another role feeds nothing.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        assert!(l.start((0, 0), 10, 64, 1, 0));
        l.wire(&[]);
        l.advance(1_000, &mut d, &signal);
        assert_eq!((l.fullness(0), d.len()), (0, 0));
        // Behind a full range the input holds one packet; the next one that does not fit stops the radio with one report.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        l.record(0, 0, 8 * 4, &mut d);
        assert!(l.start((0, 0), 10, 64, 1, 0));
        l.advance(25, &mut d, &signal);
        assert_eq!(l.drain_reports(), Vec::<i32>::new(), "one packet waits");
        l.advance(1_000, &mut d, &signal);
        assert_eq!(l.drain_reports(), [OVERFLOW]);
        assert!(l.start((0, 0), 2_000, 8, 1, 1_000), "the radio stopped");
        l.restart(0, &mut d);
        assert_eq!(at(7, &d), Some(signal(0, 25, 1)), "the packet that waited");
        // Words that reach a full port queue behind those already waiting.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        l.record(0, 0, 8, &mut d);
        l.arrive(0, &[[1, 1]; 4], &mut d);
        l.arrive(0, &[[2, 2]; 2], &mut d);
        l.record(0, 0, 64, &mut d);
        assert_eq!((l.fullness(0), at(0, &d), at(2, &d)), (16, Some([1, 1]), Some([2, 2])));
        // Two overruns of one port fire one each, the smaller first.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        l.model.overrun = vec![(0, 12), (0, 10)];
        for (start, m) in [(100, 10), (1_100, 12)] {
            assert!(l.start((0, 0), start, 64, 1, start - 100));
            l.record(0, 0, 100 * 4, &mut d);
            l.advance(start + 500, &mut d, &signal);
            assert_eq!((l.fullness(0), l.drain_reports()), (m * 4, vec![OVERFLOW]), "{m}");
        }
        // A STOP inside a packet lands the cut packet at its length.
        let (mut l, mut d) = (line(1, 8), HashMap::new());
        assert!(l.start((0, 0), 10, 64, 1, 0));
        l.stop((0, 0), 20, &mut d, &signal);
        assert_eq!((l.fullness(0), at(10, &d), at(11, &d), at(12, &d)), (48, Some(signal(0, 20, 1)), Some(signal(0, 20, 1)), None));
    }

    // ------------------------------------------------ through the FakeDevice

    fn rx(port: usize) -> ReplayRole {
        ReplayRole::Rx { slot: port, frontend: 0, rx_channel: port }
    }

    fn small() -> FakeReplayConfig {
        FakeReplayConfig { mem_bytes: 4 << 20, ..FakeReplayConfig::default() }
    }

    fn device(replay: FakeReplayConfig, faults: Vec<FakeFault>) -> (Arc<FakeDevice>, Driver) {
        let d = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, replay: Some(replay), faults, ..FakeConfig::default() }));
        let drive = d.host().drive();
        d.set_time_now(0).unwrap();
        for chan in 0..2 {
            d.apply(Dir::Rx, chan, &Settings { rate: Some(200e6), ..Settings::default() }).unwrap();
        }
        (d, drive)
    }

    fn advance_ms(d: &FakeDevice, ms: u64) {
        d.host().advance_for_test(Duration::from_millis(ms));
    }

    /// Records `n` samples into `port` at `offset` bytes, the radio starting a microsecond from now; the tick of sample 0.
    fn record(d: &FakeDevice, port: usize, offset: u64, n: u64) -> i64 {
        d.replay_record(port, offset, n * 4).unwrap();
        let at = d.time_now().unwrap() + 200;
        d.replay_rx_start(port, n, at).unwrap();
        advance_ms(d, 1);
        assert_eq!(d.replay_fullness(port).unwrap(), n * 4);
        at
    }

    fn play(d: &FakeDevice, port: usize, offset: u64, n: u64, at: i64) {
        d.replay_play(&ReplayPlay { port, offset_bytes: offset, buffer_bytes: n * 4, num_samps: n, at: Some(at), eob: true }).unwrap();
    }

    fn recv(d: &FakeDevice, port: usize) -> (ReplayRecv, Vec<Iq>) {
        let mut buf = vec![[0; 2]; 1_996];
        let got = d.replay_recv(port, &mut buf, Duration::from_millis(1)).unwrap();
        buf.truncate(if let ReplayRecv::Packet { samples, .. } = got { samples } else { 0 });
        (got, buf)
    }

    /// (samples, tick, eob) of a packet.
    type Head = (usize, Option<i64>, bool);

    /// Every packet up to the first EOB or non-packet answer: their heads and the data.
    fn drain(d: &FakeDevice, port: usize) -> (Vec<Head>, Vec<Iq>) {
        let (mut heads, mut data) = (Vec::new(), Vec::new());
        loop {
            let (got, samples) = recv(d, port);
            let ReplayRecv::Packet { samples: n, tick, eob } = got else { return (heads, data) };
            heads.push((n, tick, eob));
            data.extend(samples);
            if eob {
                return (heads, data);
            }
        }
    }

    fn dram(d: &FakeDevice, offset: u64, n: usize) -> Vec<Iq> {
        d.replay_dram(offset, n).into_iter().map(|s| s.expect("a written sample")).collect()
    }

    #[test]
    fn rx4_a03_what_an_overrun_leaves_lands_late_and_once() {
        // A full range and a full input (its own words, 8), and a scripted overrun after 4 samples of 16 or before the first (none or a packet of others').
        for (range, scripted, left) in [(8, None, 8), (32, Some(4), 8), (32, Some(0), 0)] {
            for restart in [false, true] {
                let what = format!("range {range}, scripted {scripted:?}, restart {restart}");
                let (mut l, mut d) = (line(1, 8), HashMap::new());
                l.model.behind_ticks = 100;
                l.model.overrun = scripted.map(|end| (0, end)).into_iter().collect();
                l.record(0, 0, range * 4, &mut d);
                assert!(l.start((0, 0), 100, 64, 1, 0));
                l.advance(1_000, &mut d, &signal);
                assert_eq!(l.drain_reports(), [OVERFLOW], "{what}");
                let mut again = |l: &mut RxLine| if restart { l.restart(0, &mut d) } else { l.record(0, 0, 100 * 4, &mut d) };
                again(&mut l);
                let mut seen = Vec::new();
                for now in [1_000, 1_099, 1_100, 5_000] {
                    l.advance(now, &mut HashMap::new(), &signal);
                    seen.push(l.fullness(0) / 4);
                }
                assert_eq!(seen, [0, 0, left, left], "{what}");
                // Once: the next record has none of it.
                again(&mut l);
                l.advance(9_000, &mut HashMap::new(), &signal);
                assert_eq!(l.fullness(0), 0, "{what}");
            }
        }
    }

    #[test]
    fn rx3_c03_a_readout_is_packets_with_one_time_and_one_eob() {
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        record(&d, 0, 0, 4_000);
        for (n, lengths) in [(1_000, vec![1_000]), (3_992, vec![1_996, 1_996]), (4_000, vec![1_996, 1_996, 8])] {
            play(&d, 0, 0, n, 777);
            let (heads, data) = drain(&d, 0);
            assert_eq!(heads.iter().map(|h| h.0).collect::<Vec<_>>(), lengths);
            assert_eq!(heads.iter().map(|h| h.1).collect::<Vec<_>>(), (0..lengths.len()).map(|i| (i == 0).then_some(777)).collect::<Vec<_>>());
            assert_eq!(heads.iter().map(|h| h.2).collect::<Vec<_>>(), (0..lengths.len()).map(|i| i + 1 == lengths.len()).collect::<Vec<_>>());
            assert_eq!(data, dram(&d, 0, n as usize), "{n}");
            assert_eq!(recv(&d, 0).0, ReplayRecv::Timeout);
        }
        // A command that closes no burst gives no end of burst; after a STOP the last packet has it.
        let open = ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 4_000 * 4, num_samps: 4_000, at: Some(5), eob: false };
        d.replay_play(&open).unwrap();
        let (heads, _) = drain(&d, 0);
        assert_eq!(heads, [(1_996, Some(5), false), (1_996, None, false), (8, None, false)]);
        d.replay_play(&open).unwrap();
        d.replay_stop(0).unwrap();
        assert_eq!(drain(&d, 0).0, [(1_996, Some(5), false), (1_996, None, false), (8, None, true)]);
        assert!(d.replay_poll().unwrap().reports.is_empty(), "a readout ends with no report");
        assert_eq!(d.take_replay_unconfirmed(), None, "and no end to confirm");
        assert!(d.replay_log().contains(&crate::device::fake_replay::ReplayEvent::Readout { port: 0, offset_bytes: 0, num_samps: 1_000 }));
    }

    #[test]
    fn rx3_c04_after_a_stop_the_old_packets_arrive_and_end() {
        let (d, _g) = device(FakeReplayConfig { read_after_stop: 3, ..small() }, vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        record(&d, 0, 0, 40_000);
        play(&d, 0, 0, 40_000, 1);
        play(&d, 0, 0, 40_000, 2);
        d.replay_stop(0).unwrap();
        let (heads, data) = drain(&d, 0);
        assert_eq!(heads, [(1_996, Some(1), false), (1_996, None, false), (1_996, None, true)]);
        assert_eq!(data, dram(&d, 0, 3 * 1_996));
        assert_eq!(recv(&d, 0).0, ReplayRecv::Timeout, "the queued command went");
        play(&d, 0, 0, 100, 3);
        assert_eq!(drain(&d, 0).0, [(100, Some(3), true)]);
        // A packet carries what the DRAM held when it arrived: an overwrite behind it shows only in the next command.
        let old = dram(&d, 0, 2 * 1_996);
        play(&d, 0, 0, 2 * 1_996, 5);
        advance_ms(&d, 1);
        d.replay_stop(0).unwrap();
        d.replay_fill(0, &[[9, 9]; 2 * 1_996]);
        assert_eq!(drain(&d, 0).1, old);
        play(&d, 0, 0, 2 * 1_996, 6);
        assert_eq!(drain(&d, 0).1, [[9, 9]; 2 * 1_996]);
        // The same for an upload that overwrites the region while the packet arrives.
        let (up, _h) = device(FakeReplayConfig { link_bytes_per_s: 1_000_000, ..small() }, vec![]);
        up.replay_open(&[rx(0), ReplayRole::Tx { slot: 0, tx_channel: 0 }]).unwrap();
        record(&up, 0, 0, 1_000);
        let old = dram(&up, 0, 1_000);
        up.replay_record(1, 0, 4_000).unwrap();
        play(&up, 0, 0, 1_000, 7);
        up.replay_send(1, &[[9, 9]; 1_000], Duration::from_secs(1)).unwrap();
        assert_eq!((drain(&up, 0).1, dram(&up, 0, 1_000)), (old, vec![[9, 9]; 1_000]));
        // A second open STOPs a readout too.
        play(&d, 0, 0, 40_000, 4);
        d.replay_open(&[rx(0)]).unwrap();
        assert_eq!(drain(&d, 0).0.len(), 3);
    }

    #[test]
    fn rx3_c05_scripted_read_faults() {
        // Three packets; the fault is on the second `recv`, once.
        let read = |fault: FakeFault| {
            let (d, _g) = device(small(), vec![fault]);
            d.replay_open(&[rx(0)]).unwrap();
            record(&d, 0, 0, 6_000);
            play(&d, 0, 0, 5_000, 9);
            (0..4)
                .map(|_| {
                    let mut buf = vec![[0; 2]; 1_996];
                    d.replay_recv(0, &mut buf, Duration::from_millis(1)).map_err(|e| (e.lost, e.reached))
                })
                .collect::<Vec<_>>()
        };
        let packet = |samples, tick, eob| Ok(ReplayRecv::Packet { samples, tick, eob });
        let timeout = Ok(ReplayRecv::Timeout);
        assert_eq!(read(FakeFault::ReplayRecvSequence(1)), [packet(1_996, Some(9), false), Ok(ReplayRecv::Sequence), packet(1_008, None, true), timeout]);
        assert_eq!(read(FakeFault::ReplayRecvTimeout(1)), [packet(1_996, Some(9), false), timeout, packet(1_996, None, false), packet(1_008, None, true)]);
        assert_eq!(read(FakeFault::ReplayRecvWrongTime(0)), [packet(1_996, Some(10), false), packet(1_996, None, false), packet(1_008, None, true), timeout]);
        assert_eq!(read(FakeFault::ReplayRecvLost(1))[..3], [packet(1_996, Some(9), false), Err((true, true)), Err((true, false))]);
    }

    #[test]
    fn rx3_c06_the_record_queue_drops_its_oldest() {
        let mut l = line(1, 8);
        l.report(OVERFLOW);
        (0..REPLAY_QUEUE).for_each(|_| l.report(LATE_COMMAND));
        assert_eq!(l.drain_reports(), vec![LATE_COMMAND; REPLAY_QUEUE]);
        assert!(l.drain_reports().is_empty());
        // Through the device: a late start is one report in `record`, and the play queue's `full` is not touched.
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        d.replay_record(0, 0, 4_096).unwrap();
        d.replay_rx_start(0, 8, d.time_now().unwrap()).unwrap();
        advance_ms(&d, 1);
        assert_eq!(d.replay_fullness(0).unwrap(), 0);
        let poll = d.replay_poll().unwrap();
        assert_eq!((poll.record, poll.full), (vec![LATE_COMMAND], false));
    }

    #[test]
    fn rx3_c07_a_recorded_sample_is_the_host_paths_sample() {
        for ratio in [1u64, 4] {
            let (d, _g) = device(small(), vec![]);
            let host = Arc::new(FakeDevice::new(FakeConfig { clock: ClockMode::Manual, ..FakeConfig::default() }));
            let _drive = host.host().drive();
            host.set_time_now(0).unwrap();
            for device in [&d, &host] {
                device.apply(Dir::Rx, 0, &Settings { rate: Some(200e6 / ratio as f64), ..Settings::default() }).unwrap();
            }
            d.replay_open(&[rx(0)]).unwrap();
            let at = 40_000;
            d.replay_record(0, 0, 4_000).unwrap();
            d.replay_rx_start(0, 1_000 * ratio + ratio - 1, at).unwrap();
            advance_ms(&d, 2);
            assert_eq!(d.replay_fullness(0).unwrap(), 4_000, "the part of a sample that does not divide is not emitted");
            d.replay_record_restart(0).unwrap();
            // What an overrun held would land a moment after the restart.
            advance_ms(&d, 1);
            assert_eq!(d.replay_fullness(0).unwrap(), 0, "nothing more than the decimated count left the radio");
            host.rx_open(0, &[0]).unwrap();
            host.rx_start(0, at).unwrap();
            advance_ms(&host, 2);
            let crate::device::RxRecv::Samples { first_tick, samples } = host.rx_recv(0, 1_000, Duration::from_millis(1), false) else { panic!("samples") };
            assert_eq!(first_tick, at);
            // The host path zeroes its settling head (KL-47); the record models none.
            let head = samples[0].iter().position(|s| *s != [0, 0]).expect("past the head");
            assert!(head < 100, "{head}");
            assert_eq!(dram(&d, 0, 1_000)[head..], samples[0][head..], "ratio {ratio}");
        }
    }

    /// Starts a `recv` of `wait` on a participant thread and returns when it is inside its wait.
    fn waiting_recv(d: &Arc<FakeDevice>, wait: Duration) -> std::sync::mpsc::Receiver<Result<ReplayRecv, DeviceError>> {
        let (done, result) = std::sync::mpsc::channel();
        let reader = d.clone();
        d.host()
            .spawn("reader", move || {
                let _ = done.send(reader.replay_recv(0, &mut vec![[0; 2]; 1_996], wait));
            })
            .unwrap();
        let started = std::time::Instant::now();
        while d.host().blocked() < 1 {
            assert!(started.elapsed() < Duration::from_secs(10), "the reader never reached its wait");
            std::thread::yield_now();
        }
        result
    }

    #[test]
    fn rx3_c08_a_waiting_recv_holds_no_state_lock() {
        let answer = |d: &FakeDevice, result: std::sync::mpsc::Receiver<Result<ReplayRecv, DeviceError>>| {
            d.host().sleep(Duration::from_millis(10));
            result.recv_timeout(Duration::from_secs(10)).expect("the answer")
        };
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        let result = waiting_recv(&d, Duration::from_millis(5));
        assert!(d.state_is_free(), "the state lock is not held across the wait");
        d.replay_stop(0).unwrap();
        assert_eq!(answer(&d, result).unwrap(), ReplayRecv::Timeout);
        // A play made while it waits is what it returns.
        record(&d, 0, 0, 100);
        let result = waiting_recv(&d, Duration::from_millis(5));
        play(&d, 0, 0, 100, 7);
        assert_eq!(answer(&d, result).unwrap(), ReplayRecv::Packet { samples: 100, tick: Some(7), eob: true });
        // A loss found by another call ends it.
        let (d, _g) = device(small(), vec![FakeFault::LostOnCall("replay_stop", 0)]);
        d.replay_open(&[rx(0)]).unwrap();
        let result = waiting_recv(&d, Duration::from_millis(5));
        assert!(d.replay_stop(0).is_err_and(|e| e.lost));
        assert!(answer(&d, result).is_err_and(|e| e.lost));
        // Within a millisecond or so, however far off the next arrival on the link (100 ms here) is.
        let (d, _g) = device(FakeReplayConfig { readout_bytes_per_s: 80_000, ..small() }, vec![FakeFault::LostOnCall("replay_stop", 0)]);
        d.replay_open(&[rx(0), rx(1)]).unwrap();
        record(&d, 1, 1 << 20, 4_000);
        play(&d, 1, 1 << 20, 4_000, 7);
        let result = waiting_recv(&d, Duration::from_millis(50));
        let lost_at = d.host().now();
        assert!(d.replay_stop(1).is_err_and(|e| e.lost));
        d.host().sleep(Duration::from_millis(3));
        assert!(result.try_recv().expect("answered by now").is_err_and(|e| e.lost), "since {lost_at:?}");
    }

    #[test]
    fn rx3_c09_the_readout_takes_the_links_time() {
        // 95 MB/s: 1 996 samples (7 984 bytes) take ceil(7 984 * 200e6 / 95e6) = 16 809 ticks; two ports take turns on the one link.
        let mut l = line(2, 8);
        l.model.recv_max = 1_996;
        l.model.readout_bytes_per_s = 95_000_000;
        assert!(l.play(&ReplayPlay { port: 0, offset_bytes: 0, buffer_bytes: 800, num_samps: 2 * 1_996, at: None, eob: true }, 1_000, 32));
        assert!(l.play(&ReplayPlay { port: 1, offset_bytes: 0, buffer_bytes: 800, num_samps: 2 * 1_996, at: None, eob: true }, 1_000, 32));
        l.advance(1_000_000, &mut HashMap::new(), &signal);
        let arrivals = |l: &mut RxLine, port| std::iter::from_fn(|| l.take(port)).map(|p| p.arrived).collect::<Vec<_>>();
        let t = 16_809;
        assert_eq!((arrivals(&mut l, 0), arrivals(&mut l, 1)), (vec![1_000 + t, 1_000 + 3 * t], vec![1_000 + 2 * t, 1_000 + 4 * t]));
        // Through the device: a packet is not there before the link has moved it.
        let (d, _g) = device(FakeReplayConfig { readout_bytes_per_s: 1_000_000, ..small() }, vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        record(&d, 0, 0, 2_000);
        let begun = d.host().now();
        play(&d, 0, 0, 1_996, 1);
        assert_eq!(recv(&d, 0).0, ReplayRecv::Timeout);
        while recv(&d, 0).0 == ReplayRecv::Timeout {}
        let took = d.host().now() - begun;
        assert!(took >= Duration::from_micros(7_984), "{took:?}");
    }

    #[test]
    fn rx3_c11_the_receive_calls_refuse_what_the_device_would() {
        let refused = |r: Result<(), DeviceError>, text: &str| {
            let e = r.expect_err(text);
            assert!(!e.lost && e.message.contains(text), "{e:?}");
        };
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0), ReplayRole::Tx { slot: 0, tx_channel: 0 }]).unwrap();
        for count in [0, 1 << 48] {
            refused(d.replay_rx_start(0, count, 1_000), "is not a count of 1 to 2^48 - 1");
        }
        refused(d.replay_rx_start(1, 8, 1_000), "no receive role");
        refused(d.replay_recv(1, &mut vec![[0; 2]; 1_996], Duration::ZERO).map(|_| ()), "no receive role");
        refused(d.replay_recv(0, &mut vec![[0; 2]; 1_995], Duration::ZERO).map(|_| ()), "shorter than a packet of 1996");
        d.replay_rx_start(0, (1 << 48) - 1, 1_000_000_000).unwrap();
        refused(d.replay_rx_start(0, 8, 2_000_000_000), "already has a command");
        d.replay_rx_stop(Some(0)).unwrap();
        d.replay_rx_start(0, 8, 1_000_000_000).unwrap();
    }

    #[test]
    fn rx3_c12_a_radio_and_words_of_the_last_process() {
        // A radio left streaming writes into its port until the open STOPs it; words on their way arrive after the open. Both are in the record unless it is swept.
        let old_words = vec![[-7, -7]; 100];
        let config =
            FakeReplayConfig { left_recording: vec![LeftRecording { slot: 0, frontend: 0, port: 0, ratio: 1 }], left_input: vec![(1, Duration::from_millis(1), old_words.clone())], ..small() };
        let (d, _g) = device(config.clone(), vec![]);
        advance_ms(&d, 1);
        let taken = d.time_now().unwrap() as u64 + 1;
        d.replay_open(&[rx(0), rx(1)]).unwrap();
        let stopped = d.replay_fullness(0).unwrap();
        assert!(stopped >= taken.next_multiple_of(2) * 4, "everything it streamed up to the STOP: {stopped}");
        assert_eq!(d.replay_fullness(1).unwrap(), 0, "the old words are not due");
        advance_ms(&d, 1);
        assert_eq!((d.replay_fullness(0).unwrap(), d.replay_fullness(1).unwrap()), (stopped, 400), "stopped");
        d.replay_record(1, 1 << 20, 4_096).unwrap();
        assert_eq!(d.replay_fullness(1).unwrap(), 0);
        // A radio that ignores its STOP keeps a port moving.
        let (d, _g) = device(config, vec![FakeFault::ReplayRadioStopIgnored(0, 0)]);
        d.replay_open(&[rx(0)]).unwrap();
        d.replay_record(0, 0, 4 << 20).unwrap();
        advance_ms(&d, 1);
        let first = d.replay_fullness(0).unwrap();
        d.replay_rx_stop(None).unwrap();
        advance_ms(&d, 1);
        assert!(d.replay_fullness(0).unwrap() > first);
    }

    #[test]
    fn rx3_c16_a_port_has_one_input_and_one_write_position() {
        // Old words wait on a transmit port; then a record and a send of zeros: the old words head the range, it fills exactly, and the zeros' tail enters after the next restart.
        let old = vec![[-7, -7]; 100];
        let config = FakeReplayConfig { left_input: vec![(0, Duration::from_millis(1), old.clone())], ..small() };
        let (d, _g) = device(config, vec![]);
        d.replay_open(&[ReplayRole::Tx { slot: 0, tx_channel: 0 }]).unwrap();
        d.replay_record(0, 3 << 20, 8).unwrap();
        advance_ms(&d, 1);
        d.replay_record(0, 0, 4_000).unwrap();
        assert_eq!(d.replay_send(0, &[[0, 0]; 1_000], Duration::from_secs(1)).unwrap(), 1_000);
        assert_eq!(d.replay_fullness(0).unwrap(), 4_000);
        assert_eq!(dram(&d, 0, 1_000), [&old[2..], &[[0, 0]; 902]].concat());
        d.replay_record_restart(0).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), 98 * 4);
        // Behind a full range the input holds one radio packet (`rx_spp`, 2 032 samples) by default.
        for (n, reports) in [(3_032, vec![]), (3_034, vec![OVERFLOW])] {
            let (d, _g) = device(small(), vec![]);
            d.replay_open(&[rx(0)]).unwrap();
            d.replay_record(0, 0, 4_000).unwrap();
            d.replay_rx_start(0, n, d.time_now().unwrap() + 200).unwrap();
            advance_ms(&d, 1);
            assert_eq!(d.replay_poll().unwrap().record, reports, "{n}");
        }
        // A port whose range was never set answers its fullness, whatever its role.
        assert_eq!(d.replay_fullness(1).unwrap(), 0);
        // Words are written whole: an odd one waits on the input.
        d.arrive_old_words(1, Duration::ZERO, vec![[3, 3]; 3]);
        assert_eq!(d.replay_fullness(1).unwrap(), 8);
    }

    #[test]
    fn rx3_c20_an_upload_s_tail_reaches_the_input_after_its_delay() {
        let (d, _g) = device(FakeReplayConfig { input_tail_ns: 5_000_000, ..small() }, vec![]);
        d.replay_open(&[ReplayRole::Tx { slot: 0, tx_channel: 0 }]).unwrap();
        d.replay_record(0, 0, 4_000).unwrap();
        d.replay_send(0, &[[1, 1]; 1_000], Duration::from_secs(1)).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), 0, "on the way");
        advance_ms(&d, 5);
        assert_eq!(d.replay_fullness(0).unwrap(), 4_000);
    }

    #[test]
    fn rx3_c17_a_receive_port_takes_no_part_in_an_upload_booking() {
        let replay = FakeReplayConfig { ports: 3, upload_fixed_ns: 5_000_000, link_bytes_per_s: 100_000_000, ..small() };
        let (d, _g) = device(replay, vec![]);
        d.replay_open(&[ReplayRole::Tx { slot: 0, tx_channel: 0 }, ReplayRole::Tx { slot: 1, tx_channel: 1 }, rx(0)]).unwrap();
        // 4 000 bytes at 100 MB/s: 40 us.
        let send = |port| {
            let begun = d.host().now();
            d.replay_send(port, &[[0, 0]; 1_000], Duration::from_secs(1)).unwrap();
            d.host().now() - begun
        };
        d.replay_record(2, 1 << 20, 4_000).unwrap();
        advance_ms(&d, 10);
        d.replay_record(0, 0, 4_000).unwrap();
        assert_eq!(send(0), Duration::from_micros(5_040), "the booking's fixed time is the transmit record's");
        d.replay_record_restart(2).unwrap();
        d.replay_record(1, 1 << 19, 4_000).unwrap();
        assert_eq!(send(1), Duration::from_micros(40), "the receive restart ends no booking");
    }

    #[test]
    fn rx3_c13_a_reopened_device_finds_what_the_last_one_left() {
        let (old, _g) = device(FakeReplayConfig { read_after_stop: 2, ..small() }, vec![]);
        old.replay_open(&[rx(0)]).unwrap();
        old.replay_fill(1 << 20, &[[5, 5]; 4]);
        // A full record with half a command still on the input, and a readout under way.
        old.replay_record(0, 0, 4_000 * 4).unwrap();
        old.replay_rx_start(0, 6_000, 200).unwrap();
        advance_ms(&old, 1);
        play(&old, 0, 0, 4_000, 3);
        // Under the receive role again the readout goes on: the open, before any packet has arrived, STOPs it and only its last packets arrive.
        let receiving = FakeDevice::reopened(&old);
        receiving.replay_open(&[rx(0)]).unwrap();
        let new = Arc::new(FakeDevice::reopened(&old));
        assert_eq!(new.time_now().unwrap(), old.time_now().unwrap());
        assert!(new.replay_fullness(0).is_err(), "no handle yet");
        new.replay_open(&[ReplayRole::Tx { slot: 0, tx_channel: 0 }, rx(1)]).unwrap();
        assert_eq!(dram(&new, 1 << 20, 4), [[5, 5]; 4]);
        assert_eq!(dram(&new, 0, 4_000), dram(&old, 0, 4_000));
        assert_eq!(drain(&new, 1).0, [], "port 1 has nothing");
        // Port 0 keeps its range and its input: a restart takes the rest, though the port now transmits.
        new.replay_record_restart(0).unwrap();
        assert_eq!(new.replay_fullness(0).unwrap(), 8_000);
        assert_eq!(drain(&receiving, 0).0, [(1_996, Some(3), false), (1_996, None, true)]);
        // A reopen while a radio records into a receive port that then transmits: the open STOPs the radio before it rewires, so the cut packet is on that port's input.
        let (old, _g) = device(small(), vec![]);
        old.replay_open(&[rx(0)]).unwrap();
        old.replay_record(0, 0, 1 << 20).unwrap();
        let at = old.time_now().unwrap() + 200;
        old.replay_rx_start(0, 1 << 30, at).unwrap();
        advance_ms(&old, 1);
        let taken = (old.time_now().unwrap() - at + 1) as u64;
        let new = FakeDevice::reopened(&old);
        new.replay_open(&[ReplayRole::Tx { slot: 0, tx_channel: 0 }]).unwrap();
        assert_eq!(new.replay_fullness(0).unwrap(), taken.next_multiple_of(2) * 4);
    }

    #[test]
    fn rx3_c15_a_clock_set_moves_what_is_under_way() {
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0), rx(1)]).unwrap();
        d.replay_record(0, 0, 3 << 20).unwrap();
        d.replay_record(1, 3 << 20, 4_096).unwrap();
        let now = d.time_now().unwrap();
        d.replay_rx_start(0, 1 << 30, now + 200).unwrap();
        d.replay_rx_start(1, 8, now + 1_000_000).unwrap();
        advance_ms(&d, 1);
        let before = d.replay_fullness(0).unwrap();
        // Ten seconds forward: the running capture goes on at its pace, the waiting one has been passed.
        d.set_time_now(2_000_000_000).unwrap();
        assert_eq!(d.replay_fullness(0).unwrap(), before);
        advance_ms(&d, 1);
        assert!(d.replay_fullness(0).unwrap() >= before + 700_000 && d.replay_fullness(0).unwrap() < 3 << 20);
        assert_eq!((d.replay_fullness(1).unwrap(), d.replay_poll().unwrap().record), (0, vec![LATE_COMMAND]));
    }

    #[test]
    fn rx3_c18_an_armed_time_moves_what_is_under_way() {
        // The same across a PPS edge: what was recorded before the edge keeps its ticks, the running capture goes on at its pace, a waiting one that the armed time passes is late.
        let (d, _g) = device(FakeReplayConfig { mem_bytes: 16 << 20, ..small() }, vec![]);
        d.apply(Dir::Rx, 0, &Settings { rate: Some(1e6), ..Settings::default() }).unwrap();
        d.replay_open(&[rx(0), rx(1)]).unwrap();
        d.replay_record(0, 0, 8 << 20).unwrap();
        let at = d.time_now().unwrap() + 200;
        d.replay_rx_start(0, 1 << 40, at).unwrap();
        d.replay_rx_start(1, 8, at + 300_000_000).unwrap();
        d.set_time_next_pps(2_000_000_000).unwrap();
        d.host().advance_for_test(Duration::from_millis(1_100));
        let samples = d.replay_fullness(0).unwrap() / 4;
        assert!((1_090_000..=1_100_000).contains(&samples), "{samples}");
        assert_eq!(dram(&d, 0, 1)[0], crate::device::idle_ramp(at / 200));
        assert_eq!(d.replay_poll().unwrap().record, [LATE_COMMAND]);
    }

    #[test]
    #[should_panic(expected = "read_after_stop is 0")]
    fn rx3_c19_a_stopped_readout_keeps_a_packet() {
        device(FakeReplayConfig { read_after_stop: 0, ..small() }, vec![]);
    }

    #[test]
    fn rx3_c21_a_receive_open_refuses_a_radio_packet_that_is_not_whole_words() {
        let odd = FakeReplayConfig { rx_spp: 2_031, left_recording: vec![LeftRecording { slot: 0, frontend: 0, port: 0, ratio: 1 }], ..small() };
        let (d, _g) = device(odd, vec![]);
        let refused = d.replay_open(&[rx(1)]);
        assert!(refused.is_err_and(|e| !e.lost && e.message.contains("2031 samples, not a whole number of memory words")));
        assert!(d.replay_log().is_empty(), "nothing was stopped or wired");
    }

    #[test]
    fn rx3_c22_a_packet_or_link_of_zero_is_refused_when_the_fake_is_made() {
        for replay in [FakeReplayConfig { rx_spp: 0, ..small() }, FakeReplayConfig { rx_recv_max: 0, ..small() }, FakeReplayConfig { readout_bytes_per_s: 0, ..small() }] {
            let what = format!("{} {} {}", replay.rx_spp, replay.rx_recv_max, replay.readout_bytes_per_s);
            let made = std::panic::catch_unwind(|| device(replay, vec![]).0);
            let message = made.err().and_then(|panic| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()));
            assert!(message.is_some_and(|m| m.contains("could not advance")), "{what}");
        }
    }

    #[test]
    fn rx3_c23_a_stop_of_every_radio_stops_the_host_receive_streams() {
        // Host channel 1 streams beside a transmit Replay port; the STOP of every radio, the call's and a second open's, ends it, keeps its tail, and cancels a start that has not come, a closed streamer's included.
        let tx = [ReplayRole::Tx { slot: 0, tx_channel: 0 }];
        for by_open in [false, true] {
            let (d, _g) = device(small(), vec![]);
            d.replay_open(&tx).unwrap();
            let stop = || if by_open { d.replay_open(&tx).map(|_| ()).unwrap() } else { d.replay_rx_stop(None).unwrap() };
            let recv = || d.rx_recv(0, 2_000, Duration::from_millis(1), false);
            d.rx_open(0, &[1]).unwrap();
            d.rx_start(0, d.time_now().unwrap() + 200).unwrap();
            advance_ms(&d, 1);
            assert!(matches!(recv(), crate::device::RxRecv::Samples { .. }), "it streams");
            stop();
            advance_ms(&d, 1);
            // The tail is about a millisecond at 200 MS/s; a bound, so that a stream that runs on fails rather than hangs.
            let tail = (0..200).filter(|_| matches!(recv(), crate::device::RxRecv::Samples { .. })).count();
            assert!(tail > 0 && tail < 200, "by_open {by_open}: {tail} calls had samples of the tail");
            assert!(matches!(recv(), crate::device::RxRecv::Timeout), "by_open {by_open}: the stream ended");
            // A start still to come, and one a closed streamer left queued.
            d.rx_start(0, d.time_now().unwrap() + 200_000).unwrap();
            stop();
            advance_ms(&d, 2);
            assert!(matches!(recv(), crate::device::RxRecv::Timeout), "by_open {by_open}: the queued start was cancelled");
            d.rx_start(0, d.time_now().unwrap() + 200_000).unwrap();
            d.rx_close(0);
            stop();
            d.rx_open(0, &[1]).unwrap();
            advance_ms(&d, 2);
            assert!(matches!(recv(), crate::device::RxRecv::Timeout), "by_open {by_open}: the closed streamer's start was cancelled");
        }
    }

    #[test]
    fn rx3_c14_the_log_names_the_receive_calls() {
        use crate::device::fake_replay::ReplayEvent as E;
        let (d, _g) = device(small(), vec![]);
        d.replay_open(&[rx(0)]).unwrap();
        let before = d.replay_log().len();
        d.replay_rx_start(0, 8, 1_000_000).unwrap();
        recv(&d, 0);
        assert_eq!(d.replay_log()[before..], [E::RadioStart { slot: 0, frontend: 0, samples: 8, at: 1_000_000 }, E::Recv { port: 0 }]);
    }
}
