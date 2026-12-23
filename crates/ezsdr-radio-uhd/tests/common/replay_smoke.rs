//! The Replay block's hardware smoke checks (8c-2a, UR-2b, UR-3b), written once: `tests/hardware.rs` calls each on a real device and `tests/fake.rs` calls the same function
//! on a `FakeDevice` (the rehearsal), so a change of a rule the checks compute their expectations from turns the rehearsal red without hardware (AGENTS 9). None of them
//! transmits: nothing is played, and nothing is recorded to a connected radio's output.

use ezsdr_radio::replay::{DramRefusal, plan_dram};
use ezsdr_radio::x3xx;
use ezsdr_radio_uhd::replay::{ReplayInfo, ReplayPlay, ReplayRecv, ReplayRole};
use ezsdr_radio_uhd::{Device, Dir, Settings};
use std::sync::Arc;
use std::time::Duration;

type Check = Result<(), String>;

/// The registers' numbers against the rules built on them: a whole number of words, a plan for one and for two transmit channels, and a refusal for one channel more than the block has ports.
pub fn check_info(info: &ReplayInfo) -> Check {
    let (mem, word, ports) = (info.mem_bytes, u64::from(info.word_bytes), info.ports as u64);
    if word == 0 || mem % word != 0 {
        return Err(format!("the memory ({mem} bytes) is not a whole number of {word}-byte words"));
    }
    if ports == 0 {
        return Err("the block has no port".to_owned());
    }
    for tx in 1..=2u64.min(ports) {
        plan_dram(mem, word, tx, 0, ports).map_err(|refusal| format!("{tx} transmit channel(s) on {ports} ports: {refusal:?}"))?;
    }
    match plan_dram(mem, word, ports + 1, 0, ports) {
        Err(DramRefusal::PortsExceeded { needed, ports: p }) if needed == ports + 1 && p == ports => Ok(()),
        other => Err(format!("{} channels on {ports} ports must be refused as too many, got {other:?}", ports + 1)),
    }
}

/// The role table of the checks that need no more than a port: port 0 transmits on slot A.
pub const ONE_TX: [ReplayRole; 1] = [ReplayRole::Tx { slot: 0, tx_channel: 0 }];

/// `hw_8c_replay_open_info`.
pub fn smoke_info(device: &dyn Device) -> Result<ReplayInfo, String> {
    let info = device.replay_open(&ONE_TX).map_err(|e| e.to_string())?;
    check_info(&info)?;
    Ok(info)
}

/// `hw_8c_replay_info_matches_the_vocabulary`: the plan the device's registers give is the plan the Vocabulary's constants give, for one and two channels.
pub fn vocabulary_matches(info: &ReplayInfo) -> Check {
    if (info.mem_bytes, u64::from(info.word_bytes), info.ports as u64) != (x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, x3xx::REPLAY_PORTS) {
        return Err(format!("the registers {info:?} are not the Vocabulary's {} bytes, {}-byte words, {} ports", x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, x3xx::REPLAY_PORTS));
    }
    for tx in 1..=2 {
        let device = plan_dram(info.mem_bytes, u64::from(info.word_bytes), tx, 0, info.ports as u64);
        let vocabulary = plan_dram(x3xx::REPLAY_DRAM_BYTES, x3xx::REPLAY_WORD_BYTES, tx, 0, x3xx::REPLAY_PORTS);
        if device != vocabulary {
            return Err(format!("{tx} channel(s): {device:?} against {vocabulary:?}"));
        }
    }
    Ok(())
}

/// `hw_8c_replay_open_stop`: after the open's STOPs, `polls` polls (a `pause` apart: a millisecond on hardware, nothing on the manual clock) find no report on idle ports; a further STOP
/// is answered and still silent; a STOP of a port the block does not have is a refusal that is not a loss.
pub fn smoke_open_stop(device: &dyn Device, polls: usize, pause: &dyn Fn()) -> Check {
    let info = device.replay_open(&ONE_TX).map_err(|e| e.to_string())?;
    let silent = |when: &str| match device.replay_poll() {
        Ok(poll) if poll.reports.is_empty() => Ok(()),
        Ok(poll) => Err(format!("{when}: reports on idle ports: {:?}", poll.reports)),
        Err(e) => Err(format!("{when}: {e}")),
    };
    for _ in 0..polls {
        silent("after open")?;
        pause();
    }
    device.replay_stop(0).map_err(|e| format!("a STOP of an idle port: {e}"))?;
    silent("after a further STOP")?;
    match device.replay_stop(info.ports) {
        Err(e) if !e.lost => Ok(()),
        other => Err(format!("a STOP of port {} must be a refusal that is not a loss, got {other:?}", info.ports)),
    }
}

/// Where the connections from Replay port `port` end: the radio block the chain of `routes` (one `<src block>:<port> -> <dst block>:<port>` per line) reaches, `None` when it reaches none.
fn route_end(routes: &str, port: usize) -> Option<String> {
    let edges: Vec<(&str, &str)> = routes.lines().filter_map(|line| line.split_once(" -> ")).collect();
    let mut at = format!("0/Replay#0:{port}");
    for _ in 0..8 {
        let (_, dst) = edges.iter().find(|(src, _)| *src == at)?;
        let block = dst.rsplit_once(':')?.0;
        if block.starts_with("0/Radio#") {
            return Some((*dst).to_owned());
        }
        // Through a block between (a DUC): the port the chain entered is the port it leaves by.
        at = (*dst).to_owned();
    }
    None
}

/// As `route_end`, backwards: the radio block the connections into Replay port `port` start at.
fn route_start(routes: &str, port: usize) -> Option<String> {
    let edges: Vec<(&str, &str)> = routes.lines().filter_map(|line| line.split_once(" -> ")).collect();
    let mut at = format!("0/Replay#0:{port}");
    for _ in 0..8 {
        let (src, _) = edges.iter().find(|(_, dst)| *dst == at)?;
        if src.starts_with("0/Radio#") {
            return Some((*src).to_owned());
        }
        at = (*src).to_owned();
    }
    None
}

/// `hw_8c_replay_roles`: under the transmit spec `B:0 A:0` (so that channel 0 is slot 1 and a slot hard-coded to 0 shows) the block is opened with `roles`; `routes` (the device's active
/// connections, `UhdDevice::replay_routes` or the Fake's) must show each transmit port reaching its slot's radio and each receive port coming from its front end's. A second open with other roles, a
/// receive STOP of a port that does not receive and a change of either spec are refused without a loss, then the calls a Replay radio shares the graph with still work.
pub fn smoke_roles(device: &dyn Device, roles: &[ReplayRole], rate: f64, routes: &dyn Fn() -> Result<String, String>) -> Check {
    device.set_subdev_spec(Dir::Tx, "B:0 A:0").map_err(|e| format!("set_subdev_spec: {e}"))?;
    let info = device.replay_open(roles).map_err(|e| format!("open {roles:?}: {e}"))?;
    let text = routes()?;
    for (port, role) in roles.iter().enumerate() {
        let (wanted, got) = match *role {
            ReplayRole::Unused => continue,
            ReplayRole::Tx { slot, .. } => (format!("0/Radio#{slot}:0"), route_end(&text, port)),
            ReplayRole::Rx { slot, frontend, .. } => (format!("0/Radio#{slot}:{frontend}"), route_start(&text, port)),
        };
        if got.as_deref() != Some(&wanted) {
            return Err(format!("port {port} must connect {wanted}, connects {got:?} in\n{text}"));
        }
    }
    device.replay_rx_stop(None).map_err(|e| format!("a STOP of every receive radio: {e}"))?;
    for port in 0..info.ports {
        let receives = matches!(roles.get(port), Some(ReplayRole::Rx { .. }));
        match device.replay_rx_stop(Some(port)) {
            Ok(()) if receives => {}
            Err(e) if !receives && !e.lost => {}
            other => return Err(format!("a receive STOP of port {port} (receives: {receives}), got {other:?}")),
        }
    }
    match device.replay_open(&[]) {
        Err(e) if !e.lost => {}
        other => return Err(format!("a second open with other roles must be a refusal that is not a loss, got {other:?}")),
    }
    // Both specs are fixed while a port has a role (UR-3b).
    for dir in [Dir::Tx, Dir::Rx] {
        match device.set_subdev_spec(dir, "A:0 B:0") {
            Err(e) if !e.lost => {}
            other => return Err(format!("a {dir:?} spec change with a role held must be a refusal that is not a loss, got {other:?}")),
        }
    }
    // A channel with a role takes no host streamer (UR-3b); one without still does.
    for role in roles {
        let refused = match *role {
            ReplayRole::Unused => continue,
            ReplayRole::Tx { tx_channel, .. } => device.tx_open(0, &[tx_channel]),
            ReplayRole::Rx { rx_channel, .. } => device.rx_open(0, &[rx_channel]),
        };
        match refused {
            Err(e) if !e.lost => {}
            other => return Err(format!("a host streamer on the channel of {role:?} must be refused, not as a loss, got {other:?}")),
        }
    }
    let free = (0..2).find(|&channel| !roles.iter().any(|r| matches!(*r, ReplayRole::Rx { rx_channel, .. } if rx_channel == channel))).ok_or("no receive channel without a role")?;
    device.rx_open(0, &[free]).map_err(|e| format!("rx_open: {e}"))?;
    device.rx_close(0);
    device.apply(Dir::Tx, 0, &Settings { rate: Some(rate), ..Settings::default() }).map_err(|e| format!("apply: {e}"))?;
    device.time_now().map(|_| ()).map_err(|e| format!("time_now: {e}"))
}

/// The role tables of the hardware test: two transmit ports, and a transmit port with a receive port on its own slot (the back edge) and on the other.
pub fn role_tables() -> [[ReplayRole; 2]; 3] {
    let tx = |slot, tx_channel| ReplayRole::Tx { slot, tx_channel };
    let rx = |slot, rx_channel| ReplayRole::Rx { slot, frontend: 0, rx_channel };
    [[tx(1, 0), tx(0, 1)], [tx(1, 0), rx(1, 1)], [tx(1, 0), rx(0, 0)]]
}

/// The radio packets of one record of the round trip, and the rates it runs at (decimation 1, 200 and 1 again of the X300's 200 MS/s).
const ROUNDTRIP_PACKETS: u64 = 4;
const ROUNDTRIP_DECIMATIONS: [u64; 3] = [1, 200, 1];

/// The transmit and receive channel of one slot, the receive on port 1 (the back edge).
pub fn roundtrip_roles(slot: usize) -> [ReplayRole; 2] {
    [ReplayRole::Tx { slot, tx_channel: slot }, ReplayRole::Rx { slot, frontend: 0, rx_channel: slot }]
}

/// One readout up to its end of burst: the samples of its packets. The first packet carries `stamp`, the others no time.
fn readout(device: &dyn Device, stamp: i64, buf: &mut [ezsdr_radio_uhd::Iq]) -> Result<u64, String> {
    let mut total = 0;
    loop {
        match device.replay_recv(1, buf, Duration::from_millis(100)).map_err(|e| format!("recv: {e}"))? {
            ReplayRecv::Packet { samples, tick, eob } => {
                let wanted = (total == 0).then_some(stamp);
                if tick != wanted {
                    return Err(format!("the packet after {total} samples carries {tick:?}, not {wanted:?}"));
                }
                total += samples as u64;
                if eob {
                    return Ok(total);
                }
            }
            other => return Err(format!("after {total} samples: {other:?}")),
        }
    }
}

/// `hw_8c_replay_rx_roundtrip`: for slot A and slot B, a transmit and a receive port on one slot (the back edge) and a receive port alone, one device's block is opened once and runs at decimation 1, 200 and 1 again,
/// with a host transmit streamer on a channel without a role opened and closed before each (nothing is sent). Each time: the routes, four radio packets recorded from a timed receive start into a range with room
/// for four times as many (nothing is played to a radio) and the exact count once the input has been quiet for 20 ms, then the readout's count, one time and one end of burst; then a readout is STOPped part way and read
/// again. The record is looked at every millisecond for two seconds of the device's time.
pub fn smoke_rx_roundtrip<D: Device>(open: &dyn Fn() -> Arc<D>, routes: &dyn Fn(&D) -> Result<String, String>) -> Check {
    for slot in [0, 1] {
        for back_edge in [true, false] {
            let device = open();
            let [tx, rx] = roundtrip_roles(slot);
            let (roles, host_tx) = if back_edge { ([tx, rx], 1 - slot) } else { ([ReplayRole::Unused, rx], slot) };
            let info = device.replay_open(&roles).map_err(|e| format!("slot {slot}: open {roles:?}: {e}"))?;
            for decimation in ROUNDTRIP_DECIMATIONS {
                let what = format!("slot {slot}, back edge {back_edge}, decimation {decimation}");
                roundtrip(device.as_ref(), &info, slot, host_tx, decimation).map_err(|e| format!("{what}: {e}"))?;
                let text = routes(device.as_ref())?;
                let ends = (route_start(&text, 1), route_end(&text, 0));
                if ends != (Some(format!("0/Radio#{slot}:0")), back_edge.then(|| format!("0/Radio#{slot}:0"))) {
                    return Err(format!("{what}: ports 1 and 0 connect {ends:?} in\n{text}"));
                }
            }
        }
    }
    Ok(())
}

/// One decimation of `smoke_rx_roundtrip` on the open block.
fn roundtrip(device: &dyn Device, info: &ReplayInfo, slot: usize, host_tx: usize, decimation: u64) -> Check {
    let fail = |e: ezsdr_radio_uhd::DeviceError| e.to_string();
    let mcr = device.master_clock_rate();
    device.tx_open(0, &[host_tx]).map_err(fail)?;
    device.tx_close(0);
    device.apply(Dir::Rx, slot, &Settings { rate: Some((mcr / decimation) as f64), ..Settings::default() }).map_err(fail)?;
    let (Some(spp), Some(packet)) = (info.rx_packet, info.rx_recv_max) else {
        return Err(format!("no packet sizes in {info:?}"));
    };
    let n = ROUNDTRIP_PACKETS * u64::from(spp);
    let bytes = n * 4;
    device.replay_record(1, 0, 4 * bytes).map_err(fail)?;
    let at = device.time_now().map_err(fail)? + mcr as i64 / 20;
    device.replay_rx_start(1, n * decimation, at).map_err(fail)?;
    let (end, window, limit) = (at + (n * decimation) as i64, mcr as i64 / 50, at + 2 * mcr as i64);
    let (mut full, mut since) = (0, at);
    loop {
        let (now, seen) = (device.time_now().map_err(fail)?, device.replay_fullness(1).map_err(fail)?);
        if seen != full {
            (full, since) = (seen, now);
        } else if now >= end.max(since) + window {
            break;
        }
        if now > limit {
            return Err(format!("the record did not go quiet: {seen} bytes"));
        }
        device.host().sleep(Duration::from_millis(1));
    }
    if full != bytes {
        return Err(format!("{full} bytes recorded, not {bytes}"));
    }
    let record = device.replay_poll().map_err(fail)?.record;
    if !record.is_empty() {
        return Err(format!("record reports {record:?}"));
    }
    let play = |stamp| device.replay_play(&ReplayPlay { port: 1, offset_bytes: 0, buffer_bytes: bytes, num_samps: n, at: Some(stamp), eob: true }).map_err(fail);
    let mut buf = vec![[0; 2]; packet];
    play(at)?;
    let got = readout(device, at, &mut buf)?;
    if got != n {
        return Err(format!("{got} samples read of {n}"));
    }
    // STOP part way: the packets still to come end (an end of burst or silence), and the next command's packets are its own.
    play(at + 1)?;
    match device.replay_recv(1, &mut buf, Duration::from_millis(100)).map_err(fail)? {
        ReplayRecv::Packet { tick: Some(tick), .. } if tick == at + 1 => {}
        other => return Err(format!("the first packet of the readout to STOP: {other:?}")),
    }
    device.replay_stop(1).map_err(fail)?;
    loop {
        match device.replay_recv(1, &mut buf, Duration::from_millis(100)).map_err(fail)? {
            ReplayRecv::Packet { eob: false, .. } => {}
            ReplayRecv::Packet { eob: true, .. } | ReplayRecv::Timeout => break,
            other => return Err(format!("after the STOP: {other:?}")),
        }
    }
    play(at + 2)?;
    let again = readout(device, at + 2, &mut buf)?;
    if again != n {
        return Err(format!("{again} samples read again of {n}"));
    }
    Ok(())
}

/// The checker's own two sides, for the rehearsal: a route that skips a block between, one that ends at the other radio, and one that ends nowhere.
pub fn route_end_cases() -> Check {
    let through = "0/Replay#0:0 -> 0/DUC#0:0\n0/DUC#0:0 -> 0/Radio#1:0\n";
    if route_end(through, 0).as_deref() != Some("0/Radio#1:0") {
        return Err(format!("a chain through a DUC: {:?}", route_end(through, 0)));
    }
    if route_end("0/Replay#0:0 -> 0/DUC#0:1\n0/DUC#0:0 -> 0/Radio#1:0\n", 0).is_some() {
        return Err("a chain that leaves a block by another port than it entered must reach none".to_owned());
    }
    if route_start("0/Radio#1:0 -> 0/DDC#1:0\n0/DDC#1:0 -> 0/Replay#0:1\n", 1).as_deref() != Some("0/Radio#1:0") || route_start(through, 0).is_some() {
        return Err("a receive chain starts at its radio, and a transmit one has none".to_owned());
    }
    if route_end(through, 1).is_some() || route_end("0/Replay#0:0 -> 0/DUC#0:0\n", 0).is_some() {
        return Err("a port with no route, or a chain that ends before a radio, must reach none".to_owned());
    }
    Ok(())
}

/// `hw_8c_replay_free`: a device opened, its block opened and the device dropped leaves no native handle (`live`, native-only, when the build has one); the block opens again and reads the same.
/// `live` counts every handle of the process: run the hardware test alone (`--test-threads=1`).
pub fn smoke_free(open: &dyn Fn() -> Arc<dyn Device>, live: Option<&dyn Fn() -> i64>) -> Check {
    let before = live.map(|live| live());
    let first = {
        let device = open();
        device.replay_open(&ONE_TX).map_err(|e| e.to_string())?
    };
    if let (Some(live), Some(before)) = (live, before) {
        if live() != before {
            return Err(format!("{} native handles after the drop, {before} before", live()));
        }
    }
    let second = open().replay_open(&ONE_TX).map_err(|e| format!("the second open: {e}"))?;
    if first != second {
        return Err(format!("the second open reads {second:?}, the first {first:?}"));
    }
    Ok(())
}
