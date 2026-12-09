//! The Replay block's hardware smoke checks (8c-2a, UR-2b, UR-3b), written once: `tests/hardware.rs` calls each on a real device and `tests/fake.rs` calls the same function
//! on a `FakeDevice` (the rehearsal), so a change of a rule the checks compute their expectations from turns the rehearsal red without hardware (AGENTS 9). None of them
//! transmits: nothing is played, and nothing is recorded to a connected radio's output.

use ezsdr_radio::replay::{DramRefusal, plan_dram};
use ezsdr_radio::x3xx;
use ezsdr_radio_uhd::replay::{ReplayInfo, ReplayLink};
use ezsdr_radio_uhd::{Device, Dir, Settings};
use std::sync::Arc;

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

/// `hw_8c_replay_open_info`.
pub fn smoke_info(device: &dyn Device) -> Result<ReplayInfo, String> {
    let info = device.replay_open().map_err(|e| e.to_string())?;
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
    let info = device.replay_open().map_err(|e| e.to_string())?;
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

/// `hw_8c_replay_connect`: under the transmit spec `B:0 A:0` (so that channel 0 is slot 1 and a slot hard-coded to 0 shows), port 0 is connected to channel 0's slot and port 1 to channel 1's;
/// `routes` (the device's active connections, `UhdDevice::replay_routes` or the Fake's) must show each port reaching that slot's radio and no other. A bad slot, a bad port (with a valid channel and slot), a second connect and a spec change are refused without
/// a loss, then the calls a Replay radio shares the graph with still work.
pub fn smoke_connect(device: &dyn Device, rate: f64, routes: &dyn Fn() -> Result<String, String>) -> Check {
    let info = device.replay_open().map_err(|e| e.to_string())?;
    device.set_subdev_spec(Dir::Tx, "B:0 A:0").map_err(|e| format!("set_subdev_spec: {e}"))?;
    let links = [ReplayLink { port: 0, slot: 1, tx_channel: 0 }, ReplayLink { port: 1, slot: 0, tx_channel: 1 }];
    for link in &links {
        device.replay_connect(link).map_err(|e| format!("connect {link:?}: {e}"))?;
    }
    let text = routes()?;
    for link in &links {
        let wanted = format!("0/Radio#{}:0", link.slot);
        match route_end(&text, link.port) {
            Some(end) if end == wanted => {}
            other => return Err(format!("port {} must reach {wanted}, reaches {other:?} in\n{text}", link.port)),
        }
    }
    for (what, link) in [("slot", ReplayLink { port: 0, slot: 2, tx_channel: 0 }), ("port", ReplayLink { port: info.ports, slot: 1, tx_channel: 0 }), ("second connect of a connected port", links[0])]
    {
        match device.replay_connect(&link) {
            Err(e) if !e.lost => {}
            other => return Err(format!("a connect to a bad {what} must be a refusal that is not a loss, got {other:?}")),
        }
    }
    // The transmit spec is fixed while a port is connected (UR-3b).
    match device.set_subdev_spec(Dir::Tx, "A:0 B:0") {
        Err(e) if !e.lost => {}
        other => return Err(format!("a transmit spec change with a port connected must be a refusal that is not a loss, got {other:?}")),
    }
    device.rx_open(0, &[0]).map_err(|e| format!("rx_open: {e}"))?;
    device.rx_close(0);
    device.apply(Dir::Tx, 0, &Settings { rate: Some(rate), ..Settings::default() }).map_err(|e| format!("apply: {e}"))?;
    device.time_now().map(|_| ()).map_err(|e| format!("time_now: {e}"))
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
        device.replay_open().map_err(|e| e.to_string())?
    };
    if let (Some(live), Some(before)) = (live, before) {
        if live() != before {
            return Err(format!("{} native handles after the drop, {before} before", live()));
        }
    }
    let second = open().replay_open().map_err(|e| format!("the second open: {e}"))?;
    if first != second {
        return Err(format!("the second open reads {second:?}, the first {first:?}"));
    }
    Ok(())
}
