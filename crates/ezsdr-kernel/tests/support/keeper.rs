//! A test `WaveformKeeper` (RS-44d): no server, no file. It labels a waveform by its first byte (`wave(len, fill)` is `fill` all through) and appends `offer(n)`, `written(n)` and `failed(n)` to one
//! ordered log, so "A is written before B is offered" is a fact of the log, not of timing. Modes: `Immediate` answers `written` inside `offer`; `Hold` queues the offer, and its own thread `tk` answers when
//! the test releases that label (a *gated* keeper is released, a *silent* one never is); `FailingAt(k)` answers `failed` inside the k-th `offer`, `written` inside every other; `Dropping` drops the
//! `KeptWaveform` unanswered. Each `offer` also records the calling thread's coordinator locks and the keep record's counters at that instant.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration as Wall;

use ezsdr_kernel::coordinator::lock_record::{self, Held};
use ezsdr_kernel::coordinator::start_probe;
use ezsdr_kernel::module_api::{KeptWaveform, WaveformKeeper};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Immediate,
    Hold,
    FailingAt(usize),
    Dropping,
}

/// What one `offer` saw on its calling thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct OfferSeen {
    pub label: u8,
    pub held: Held,
    pub keep_record_held: bool,
    /// The keep record's `unwritten` at the offer.
    pub unwritten: u64,
}

enum Command {
    Written(u8),
    Failed(u8, String),
}

struct Inner {
    mode: Mode,
    log: Mutex<Vec<String>>,
    seen: Mutex<Vec<OfferSeen>>,
    offers: Mutex<usize>,
    probe: Mutex<Option<start_probe::Probe>>,
    held: Mutex<BTreeMap<u8, KeptWaveform>>,
    offered: Mutex<Sender<u8>>,
    answered: Mutex<Sender<(u8, bool)>>,
}

impl Inner {
    fn note(&self, line: String) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).push(line);
    }

    /// The log line comes first: the Kernel acts on the answer once it returns, so a later `offer` can never be logged before the `written` that let it through.
    fn answer_written(&self, label: u8, kept: KeptWaveform) -> bool {
        self.note(format!("written({label})"));
        kept.written(format!("mem:{label}"))
    }

    fn answer_failed(&self, label: u8, kept: KeptWaveform, reason: &str) {
        self.note(format!("failed({label})"));
        kept.failed(reason);
    }
}

impl WaveformKeeper for Inner {
    fn offer(&self, kept: KeptWaveform) {
        let label = kept.bytes()[0];
        let probe = self.probe.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (keep_record_held, unwritten) = probe.map_or((false, 0), |probe| (probe.read().is_some_and(|reading| reading.keep_record_held), probe.keep().map_or(0, |keep| keep.unwritten)));
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).push(OfferSeen { label, held: lock_record::held(), keep_record_held, unwritten });
        self.note(format!("offer({label})"));
        let nth = {
            let mut offers = self.offers.lock().unwrap_or_else(|e| e.into_inner());
            *offers += 1;
            *offers
        };
        match self.mode {
            Mode::Immediate => {
                self.answer_written(label, kept);
            }
            Mode::FailingAt(k) if nth == k => self.answer_failed(label, kept, "test: the write failed"),
            Mode::FailingAt(_) => {
                self.answer_written(label, kept);
            }
            Mode::Dropping => drop(kept),
            Mode::Hold => {
                self.held.lock().unwrap_or_else(|e| e.into_inner()).insert(label, kept);
            }
        }
        let _ = self.offered.lock().unwrap_or_else(|e| e.into_inner()).send(label);
    }
}

/// The channels of a keeper's test side, behind mutexes so that a hook, which is `Sync`, can release and wait.
struct Hub {
    commands: Mutex<Sender<Command>>,
    offered: Mutex<Receiver<u8>>,
    answered: Mutex<Receiver<(u8, bool)>>,
}

/// The test's handle on a keeper: `keeper()` goes into the Assembly, the rest observes and releases. Cloning shares the keeper.
#[derive(Clone)]
pub struct TestKeeper {
    inner: Arc<Inner>,
    hub: Arc<Hub>,
}

impl TestKeeper {
    pub fn new(mode: Mode) -> TestKeeper {
        let (offered_tx, offered) = mpsc::channel();
        let (answered_tx, answered) = mpsc::channel();
        let inner = Arc::new(Inner {
            mode,
            log: Mutex::default(),
            seen: Mutex::default(),
            offers: Mutex::new(0),
            probe: Mutex::default(),
            held: Mutex::default(),
            offered: Mutex::new(offered_tx),
            answered: Mutex::new(answered_tx),
        });
        let (commands, received) = mpsc::channel();
        // `tk`: answers the offers a test releases, on its own thread, and says so after the answer returned.
        let worker = inner.clone();
        std::thread::Builder::new()
            .name("tk".to_owned())
            .spawn(move || {
                for command in received {
                    let (label, failure) = match command {
                        Command::Written(label) => (label, None),
                        Command::Failed(label, reason) => (label, Some(reason)),
                    };
                    let Some(kept) = worker.held.lock().unwrap_or_else(|e| e.into_inner()).remove(&label) else {
                        let _ = worker.answered.lock().unwrap_or_else(|e| e.into_inner()).send((label, false));
                        continue;
                    };
                    let ok = match failure {
                        None => worker.answer_written(label, kept),
                        Some(reason) => {
                            worker.answer_failed(label, kept, &reason);
                            false
                        }
                    };
                    let _ = worker.answered.lock().unwrap_or_else(|e| e.into_inner()).send((label, ok));
                }
            })
            .expect("the keeper's answering thread starts");
        TestKeeper { inner, hub: Arc::new(Hub { commands: Mutex::new(commands), offered: Mutex::new(offered), answered: Mutex::new(answered) }) }
    }

    pub fn keeper(&self) -> Arc<dyn WaveformKeeper> {
        self.inner.clone()
    }

    /// Lets every `offer` read the Run's counters (call once the Run has started).
    pub fn watch(&self, probe: &start_probe::Probe) {
        *self.inner.probe.lock().unwrap_or_else(|e| e.into_inner()) = Some(probe.clone());
    }

    pub fn log(&self) -> Vec<String> {
        self.inner.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn seen(&self) -> Vec<OfferSeen> {
        self.inner.seen.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Tells `tk` to answer `written` for the held offer `label`.
    pub fn release(&self, label: u8) {
        self.hub.commands.lock().unwrap_or_else(|e| e.into_inner()).send(Command::Written(label)).expect("tk lives as long as the keeper");
    }

    /// Tells `tk` to answer `failed` for the held offer `label`.
    pub fn release_failed(&self, label: u8, reason: &str) {
        self.hub.commands.lock().unwrap_or_else(|e| e.into_inner()).send(Command::Failed(label, reason.to_owned())).expect("tk lives as long as the keeper");
    }

    /// The next offered label, within 10 s: a hang bound that fails the test with a plain assertion, never an oracle.
    pub fn next_offered(&self) -> u8 {
        self.hub.offered.lock().unwrap_or_else(|e| e.into_inner()).recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("the 10 s bound: no offer reached the keeper"))
    }

    /// The next answer `tk` gave, within 10 s: the label and whether `written` returned true.
    pub fn next_answered(&self) -> (u8, bool) {
        self.hub.answered.lock().unwrap_or_else(|e| e.into_inner()).recv_timeout(Wall::from_secs(10)).unwrap_or_else(|_| panic!("the 10 s bound: tk gave no answer"))
    }
}
