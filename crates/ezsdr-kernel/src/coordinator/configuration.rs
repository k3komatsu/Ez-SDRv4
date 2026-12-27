//! The Run's configuration and the view through which a Module takes a refused value out of it (KC-25, KC-27).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::event::{ActionId, Event, EventHandle, EventKind, EventSink, EventSource, Severity};
use crate::run::RunError;
use crate::spec::{Ident, Key, Value};
use crate::time::TimePoint;

use super::state::{Inst, Locked, Queue};

pub(super) type Values = BTreeMap<Ident, BTreeMap<Key, Value>>;

/// What the configuration holds (KC-27): `settled`, and on top of it the updates their target may still refuse. It takes no lock and calls nothing but the closure it is given.
#[derive(Default)]
pub(super) struct Configuration {
    /// `prepare`'s values and every update finished and not refused.
    pub(super) settled: Values,
    /// In dispatch order.
    pending: Vec<Pending>,
}

struct Pending {
    id: ActionId,
    inst: Inst,
    /// What `Queue::push` returned: the finished count at which the target is done with it (MA-14b).
    nth: u64,
    fragment: Ident,
    key: Key,
    value: Value,
}

fn put(values: &mut Values, fragment: &Ident, key: &Key, value: &Value) {
    values.entry(fragment.clone()).or_default().insert(key.clone(), value.clone());
}

impl Configuration {
    pub(super) fn new(settled: Values) -> Configuration {
        Configuration { settled, pending: Vec::new() }
    }

    /// The newest value left of each key.
    pub(super) fn shown(&self) -> Values {
        let mut shown = self.settled.clone();
        for p in &self.pending {
            put(&mut shown, &p.fragment, &p.key, &p.value);
        }
        shown
    }

    /// Settles what `inst` has finished with. `finished` is read once: `recv()` does not take this lock, so a second reading could differ and settle a newer value under an older pending one.
    fn fold(&mut self, inst: Inst, finished: impl FnOnce() -> u64) {
        let done = finished();
        let settled = &mut self.settled;
        self.pending.retain(|p| {
            let taken = p.inst == inst && p.nth <= done;
            if taken {
                put(settled, &p.fragment, &p.key, &p.value);
            }
            !taken
        });
    }

    /// Records an update just pushed to `inst` as its `nth` Action.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn dispatched(&mut self, id: ActionId, inst: Inst, nth: u64, fragment: Ident, key: Key, value: Value, finished: impl FnOnce() -> u64) {
        self.fold(inst, finished);
        self.pending.push(Pending { id, inst, nth, fragment, key, value });
    }

    /// Takes `id`'s value out, if `inst`, its target, has not finished with it. Folding first makes a late refusal change nothing whether or not another dispatch came between.
    pub(super) fn refuse(&mut self, id: ActionId, inst: Inst, finished: impl FnOnce() -> u64) {
        self.fold(inst, finished);
        self.pending.retain(|p| !(p.id == id && p.inst == inst));
    }
}

/// The `ctx.events` of one instance: its `emit_refusal` restores the configuration before the event can be seen (RS-32).
/// The check is per instance: an Executor that serves two Islands is one instance and may refuse for either.
pub(super) struct ActionView {
    pub(super) inner: Arc<dyn EventSink>,
    pub(super) configuration: Arc<Locked<Configuration>>,
    pub(super) queue: Arc<Queue>,
    pub(super) inst: Inst,
}

impl EventSink for ActionView {
    fn resolve(&self, source: &EventSource, kind: &EventKind) -> Result<EventHandle, RunError> {
        self.inner.resolve(source, kind)
    }

    fn emit(&self, handle: EventHandle, time: TimePoint, severity: Severity, payload: &[u8]) -> Result<(), RunError> {
        self.inner.emit(handle, time, severity, payload)
    }

    fn emit_control(&self, event: Event) -> Result<(), RunError> {
        self.inner.emit_control(event)
    }

    fn emit_answer(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.inner.emit_answer(action, event)
    }

    fn emit_refusal(&self, action: ActionId, event: Event) -> Result<(), RunError> {
        self.configuration.lock().refuse(action, self.inst, || self.queue.finished());
        self.inner.emit_refusal(action, event)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;

    use super::*;
    use crate::event::EventCollector;

    fn ident(s: &str) -> Ident {
        Ident::parse(s).unwrap()
    }

    fn key(s: &str) -> Key {
        Key::parse(s).unwrap()
    }

    fn v(n: i64) -> Value {
        Value::from(n)
    }

    const P: Inst = Inst::Provider(0);

    fn base() -> Configuration {
        Configuration::new(BTreeMap::from([(ident("f"), BTreeMap::from([(key("test.x"), v(0))]))]))
    }

    fn send(c: &mut Configuration, id: u64, k: &str, value: i64, nth: u64, finished: u64) {
        c.dispatched(ActionId(id), P, nth, ident("f"), key(k), v(value), || finished);
    }

    fn x(c: &Configuration) -> Value {
        c.shown()[&ident("f")][&key("test.x")].clone()
    }

    #[test]
    fn kc_27_the_boundary_cases_of_the_configuration() {
        let two = || {
            let mut c = base();
            send(&mut c, 1, "test.x", 1, 1, 0);
            send(&mut c, 2, "test.x", 2, 2, 0);
            c
        };
        assert_eq!(x(&two()), v(2), "(a) the newest wins");
        let mut c = two();
        c.refuse(ActionId(1), P, || 0);
        assert_eq!(x(&c), v(2), "(b) the older refused");
        let mut c = two();
        c.refuse(ActionId(2), P, || 0);
        assert_eq!(x(&c), v(1), "(b) the newer refused");
        c.refuse(ActionId(1), P, || 0);
        assert_eq!(x(&c), v(0), "(b) both refused");
        let mut c = base();
        send(&mut c, 1, "test.x", 1, 1, 0);
        send(&mut c, 2, "test.y", 7, 2, 0);
        c.refuse(ActionId(1), P, || 0);
        assert_eq!((x(&c), c.shown()[&ident("f")][&key("test.y")].clone()), (v(0), v(7)), "(c) the other key stays");
        let mut c = base();
        send(&mut c, 1, "test.x", 1, 1, 0);
        c.refuse(ActionId(1), P, || 1);
        assert_eq!(x(&c), v(1), "(d) finished, then refused");
        let mut c = two();
        c.refuse(ActionId(2), P, || 0);
        c.refuse(ActionId(2), P, || 0);
        assert_eq!(x(&c), v(1), "(e) refused twice");
    }

    #[test]
    fn kc_27_a_fold_reads_the_finished_count_once() {
        let mut c = base();
        send(&mut c, 1, "test.x", 1, 1, 0);
        send(&mut c, 2, "test.x", 2, 2, 0);
        let calls = AtomicU64::new(0);
        c.fold(P, || if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 { 0 } else { 2 });
        assert_eq!(calls.into_inner(), 1);
        assert_eq!(x(&c), v(2));
    }

    fn splitmix(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[test]
    fn kc_27_the_configuration_follows_a_reference_model() {
        // The model has no settled value, no folding and no count: a history of every dispatch, and per instance the ids queued and the one in hand.
        struct Record {
            id: u64,
            inst: usize,
            fragment: usize,
            key: usize,
            value: i64,
            refused: bool,
        }
        const INSTS: [Inst; 3] = [Inst::Provider(0), Inst::Sink(0), Inst::Executor(0)];
        // Two instances with one fragment each and one with two.
        const FRAGMENTS: [&[usize]; 3] = [&[0], &[1], &[2, 3]];
        let fragment = |f: usize| ident(["a", "b", "c", "d"][f]);
        let k = |k: usize| key(["test.x", "test.y", "test.z"][k]);
        let mut counts = [0u64; 7];
        for seed in 0..2_000u64 {
            let mut state = seed;
            let mut rnd = |n: usize| (splitmix(&mut state) % n as u64) as usize;
            let mut real = Configuration::new(BTreeMap::from([(fragment(0), BTreeMap::from([(k(0), v(-1))]))]));
            let mut history: Vec<Record> = Vec::new();
            let mut queued: [std::collections::VecDeque<u64>; 3] = Default::default();
            let mut hand: [Option<u64>; 3] = [None; 3];
            let (mut pushed, mut taken, mut finished) = ([0u64; 3], [0u64; 3], [0u64; 3]);
            let mut next = 0u64;
            let mut ops = Vec::new();
            for _ in 0..40 {
                let i = rnd(3);
                match rnd(8) {
                    0..=2 => {
                        next += 1;
                        pushed[i] += 1;
                        let (f, key_index, value) = (FRAGMENTS[i][rnd(FRAGMENTS[i].len())], rnd(3), rnd(1000) as i64);
                        ops.push(format!("update {next} to {i}: {f}.{key_index}={value}"));
                        history.push(Record { id: next, inst: i, fragment: f, key: key_index, value, refused: false });
                        queued[i].push_back(next);
                        real.dispatched(ActionId(next), INSTS[i], pushed[i], fragment(f), k(key_index), v(value), || finished[i]);
                    }
                    3 => {
                        next += 1;
                        pushed[i] += 1;
                        ops.push(format!("other Action {next} to {i}"));
                        queued[i].push_back(next);
                    }
                    4 | 5 => {
                        ops.push(format!("recv {i}"));
                        finished[i] = taken[i];
                        hand[i] = queued[i].pop_front();
                        taken[i] += u64::from(hand[i].is_some());
                    }
                    _ => {
                        // Refuse: the one in hand, or (no honest Module can) a queued one, any id, from any instance.
                        let id = match rnd(4) {
                            0 | 1 => hand[i],
                            2 => queued[i].front().copied(),
                            _ => Some(rnd(next as usize + 2) as u64),
                        };
                        let Some(id) = id else { continue };
                        let emitter = if rnd(5) == 0 { rnd(3) } else { i };
                        ops.push(format!("refuse {id} from {emitter}"));
                        let unfinished = |owner: usize| queued[owner].contains(&id) || hand[owner] == Some(id);
                        match history.iter_mut().find(|r| r.id == id) {
                            None => counts[0] += 1,
                            Some(r) if r.inst != emitter => counts[1] += 1,
                            Some(r) if !unfinished(emitter) => {
                                counts[2] += 1;
                                let _ = r;
                            }
                            Some(r) => {
                                counts[if r.refused {
                                    3
                                } else if hand[emitter] == Some(id) {
                                    4
                                } else {
                                    5
                                }] += 1;
                                r.refused = true;
                            }
                        }
                        real.refuse(ActionId(id), INSTS[emitter], || finished[emitter]);
                    }
                }
                let mut want: Values = BTreeMap::from([(fragment(0), BTreeMap::from([(k(0), v(-1))]))]);
                for r in history.iter().filter(|r| !r.refused) {
                    put(&mut want, &fragment(r.fragment), &k(r.key), &v(r.value));
                }
                assert_eq!(real.shown(), want, "seed {seed}: {ops:#?}");
                let in_flight: Vec<_> = history.iter().filter(|r| queued[r.inst].contains(&r.id) || hand[r.inst] == Some(r.id)).map(|r| (r.fragment, r.key)).collect();
                counts[6] += u64::from((1..in_flight.len()).any(|n| in_flight[..n].contains(&in_flight[n])));
            }
        }
        assert!(counts.iter().all(|n| *n > 0), "a kind of case never happened: {counts:?}");
    }

    /// Records each refusal with the `shown()` it could read, and answers what it is told to.
    struct Recorder {
        configuration: Arc<Locked<Configuration>>,
        read: Mutex<Vec<Value>>,
        answer: Result<(), RunError>,
    }

    impl EventSink for Recorder {
        fn resolve(&self, _: &EventSource, _: &EventKind) -> Result<EventHandle, RunError> {
            unreachable!("not used")
        }
        fn emit(&self, _: EventHandle, _: TimePoint, _: Severity, _: &[u8]) -> Result<(), RunError> {
            unreachable!("not used")
        }
        fn emit_control(&self, _: Event) -> Result<(), RunError> {
            unreachable!("not used")
        }
        fn emit_answer(&self, _: ActionId, _: Event) -> Result<(), RunError> {
            unreachable!("not used")
        }
        fn emit_refusal(&self, _: ActionId, _: Event) -> Result<(), RunError> {
            self.read.lock().unwrap().push(x(&self.configuration.lock()));
            self.answer.clone()
        }
    }

    #[test]
    fn kc_27_the_value_is_restored_before_the_event_is_sent() {
        let one = || {
            let configuration = Arc::new(Locked::new(base()));
            let queue = Arc::new(Queue::new(Arc::new(AtomicU64::new(0))));
            send(&mut configuration.lock(), 1, "test.x", 1, 1, 0);
            (configuration, queue)
        };
        let node = EventSource::Node { node: crate::id::ResourceId::parse("radio").unwrap() };
        let event = |source: &EventSource| Event {
            source: source.clone(),
            time: TimePoint::new(crate::id::ClockDomainId::HOST_MONOTONIC, 0),
            severity: Severity::Error,
            kind: EventKind::parse("test.custom").unwrap(),
            payload: serde_json::json!({}),
        };
        for answer in [Ok(()), Err(RunError::EventSourceOutsideRoot { root: node.clone(), source: node.clone() })] {
            let (configuration, queue) = one();
            let inner = Arc::new(Recorder { configuration: configuration.clone(), read: Mutex::new(Vec::new()), answer: answer.clone() });
            let view = ActionView { inner: inner.clone(), configuration: configuration.clone(), queue, inst: P };
            assert_eq!(view.emit_refusal(ActionId(1), event(&node)), answer, "the inner sink's answer is returned");
            assert_eq!(*inner.read.lock().unwrap(), [v(0)], "restored before the event is sent");
            assert_eq!(x(&configuration.lock()), v(0), "and stays restored");
        }
        // Over a real view, a source outside its root is refused; the Module has still said it does not use the value.
        let (configuration, queue) = one();
        let policy = crate::policy::EventKindRegistry::with_kernel_kinds().compile(&BTreeMap::new()).unwrap();
        let collector = Arc::new(EventCollector::new(&[], &[], 4, &policy));
        let view = ActionView { inner: collector.view(node.clone()), configuration: configuration.clone(), queue, inst: P };
        let outside = EventSource::Kernel {};
        assert_eq!(view.emit_refusal(ActionId(1), event(&outside)), Err(RunError::EventSourceOutsideRoot { root: node.clone(), source: outside.clone() }));
        assert_eq!(x(&configuration.lock()), v(0));
        assert!(collector.drain(TimePoint::new(crate::id::ClockDomainId::HOST_MONOTONIC, 0)).is_empty(), "no event");
    }
}
