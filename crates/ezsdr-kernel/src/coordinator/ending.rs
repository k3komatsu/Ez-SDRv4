use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::manifest::{ClocksSection, EventsSection, LinkRecord, Manifest, ModuleEntry, PrepareSection, RunSection, TerminationSection};
use crate::module_api::{Fidelity, ModuleRef, ProfileRef, Provider, StopMode, StopOutcome};
use crate::run::{CleanupFailure, CleanupMode, CleanupOps, CleanupStep, RunState, StopCause, Termination, run_cleanup};
use crate::spec::{Ident, Namespace};
use crate::time::ScheduleHandle;

use super::RunHandle;
use super::omitted_marks::{Span, applies};
use super::state::{Inst, Locked, Shared, contain, contain_all, lock, manifest_failure, try_slot};
use crate::manifest::ArtifactRef;

impl RunHandle {
    pub(super) fn settle(&mut self) {
        if self.shared.end.lock().is_some() && !matches!(self.shared.lock_machine().state(), RunState::CleanedUp { .. }) {
            self.cleanup();
        }
    }

    pub(super) fn cleanup(&mut self) {
        let Some(request) = self.shared.end.lock().clone() else {
            return;
        };
        let current = self.state();
        if matches!(current, RunState::CleanedUp { .. }) {
            return;
        }
        // The end is stored, but the thread that stored it may not have told the keep record yet: tell it here, before any cleanup step, so no stepped submission offers after step 5 (RS-44d).
        self.shared.keep.note_end();
        let transition = self.shared.sample_transition();
        self.shared.publish(RunState::Stopping { mode: request.mode }, transition);
        let order = self.shared.routing().map(|routing| routing.reverse.clone()).unwrap_or_default();
        let outcome = run_cleanup(Arc::new(Ops { shared: self.shared.clone() }), &order, request.mode, &|| {
            self.shared.end.lock().as_ref().is_some_and(|end| end.mode == CleanupMode::Abort).then_some(CleanupMode::Abort)
        });
        // Step 3 joined the data thread, unless a worker RS-8a abandoned took the join: then this returns at once, the thread may still run and the Manifest is assembled without its end. A Run with no fragment never ran step 3.
        super::paced::stop_data_thread(&self.shared);
        self.shared.closing.store(true, Ordering::Release);
        let termination = self.shared.end.lock().as_ref().map(|e| e.termination.clone()).unwrap_or(request.termination);
        let transition = self.shared.sample_transition();
        self.shared.publish(RunState::CleanedUp { termination: termination.clone() }, transition);
        self.manifest = Some(self.assemble_manifest(termination, outcome.failures));
        // The coordinator's last `Arc<dyn DataLink>` may drop here: supplied code, so after the guard (KC-24a).
        let dropped = std::mem::take(&mut *self.shared.links.lock());
        drop(dropped);
        self.links_by_ref.clear();
    }

    fn assemble_manifest(&self, termination: Termination, mut cleanup_failures: Vec<CleanupFailure>) -> Manifest {
        let mut fidelities = Vec::new();
        let mut manifest_failures = Vec::new();
        let mut module_sections = Vec::new();
        // KC-45: the profile each binding runs is the one its Provider reported at admission, which no wedged or panicking instance can lose.
        let profiles: BTreeMap<Ident, ProfileRef> = self
            .shared
            .providers
            .iter()
            .filter_map(|slot| Some((slot, slot.profile.as_ref()?)))
            .flat_map(|(slot, profile)| slot.names.iter().map(move |name| (name.clone(), profile.clone())))
            .collect();
        for (i, slot) in self.shared.providers.iter().enumerate() {
            let first = self.shared.first_fragment(Inst::Provider(i));
            match try_slot(&slot.object) {
                None => manifest_failures.push(manifest_failure(Some(first), "KC-44: the instance is still held by an abandoned cleanup step")),
                Some(guard) => match contain_all(|| {
                    let instance = guard.instance();
                    (instance.fidelity, instance.sections.clone())
                }) {
                    Err(()) => manifest_failures.push(manifest_failure(Some(first), "KC-44: a Module panicked while reading instance()")),
                    Ok((fidelity, sections)) => {
                        fidelities.push(fidelity);
                        let Some(owner) = Namespace::parse(slot.module.id.as_str()).ok() else {
                            if !sections.is_empty() {
                                manifest_failures.push(manifest_failure(Some(first), format!("KC-44: Module id {} is not a Namespace", slot.module.id)));
                            }
                            continue;
                        };
                        let source = self.shared.source_root(Inst::Provider(i), &first);
                        module_sections.push((owner, first, source, sections));
                    }
                },
            }
        }
        let fidelity = Fidelity::weakest(&fidelities);
        let run = RunSection {
            id: self.shared.ctx.id.clone(),
            kind: self.shared.ctx.kind,
            parent: self.parent.clone(),
            execution_class: self.shared.routing().map(|routing| routing.plan.class),
            fidelity,
            transitions: self.shared.lock_machine().transitions().to_vec(),
            deterministic: self.shared.routing().is_some_and(|routing| routing.plan.class == crate::module_api::ExecutionClass::Simulation),
            children: self.children.clone(),
            build: self.shared.ctx.build.clone(),
        };
        let plan = self.shared.routing().map(|routing| routing.plan.clone());
        let prepare = PrepareSection { reports: self.reports.clone().unwrap_or_default() };
        let mut modules = Vec::new();
        let mut selected: Vec<(ModuleRef, Option<ProfileRef>)> = Vec::new();
        // A requirement no version answers ran nothing and is not listed.
        for (name, binding) in &self.shared.ctx.profile.bindings {
            let Ok(module) = self.shared.ctx.registry.resolve(&binding.module) else {
                continue;
            };
            let key = (module, profiles.get(name).cloned());
            if !selected.contains(&key) {
                selected.push(key);
            }
        }
        for placement in &self.shared.ctx.profile.placements.links {
            let Ok(module) = self.shared.ctx.registry.resolve(&placement.link) else {
                continue;
            };
            let key = (module, None);
            if !selected.contains(&key) {
                selected.push(key);
            }
        }
        for (module, profile) in selected {
            let descriptor = self.shared.ctx.registry.modules().find(|d| d.id == module.id && d.version == module.version);
            modules.push(ModuleEntry { module, impl_hash: descriptor.and_then(|d| d.impl_hash.clone()), profile });
        }
        let mut vocabularies = BTreeMap::new();
        for module in &modules {
            if let Some(descriptor) = self.shared.ctx.registry.modules().find(|d| d.id == module.module.id && d.version == module.module.version) {
                for requirement in &descriptor.vocabularies {
                    if let Some(vocabulary) = self.shared.ctx.registry.vocabulary(&requirement.id) {
                        vocabularies.insert(requirement.id.clone(), vocabulary.version);
                    }
                }
            }
        }
        // SC-20: step 6's snapshot counts only when step 6 completed: after RS-8a abandoned it (or it failed) a late `drops()` return must not reach the Manifest.
        let drops_known = !cleanup_failures.iter().any(|failure| failure.step == CleanupStep::FlushEvents);
        let link_ids: Vec<_> = self.shared.links.lock().iter().map(|(decl, _)| decl.id).collect();
        let link_drops = self.shared.link_drops.lock().clone();
        let links = link_ids.into_iter().enumerate().map(|(i, link)| LinkRecord { link, drops: link_drops.get(i).copied().filter(|_| drops_known) }).collect();
        // The instant the `CleanedUp` transition sampled, which is also when the Run ended.
        let termination_at = run.transitions.last().and_then(|t| t.at);
        let relations = self.relations(&mut manifest_failures);
        // RS-34a: the list and the counters are one snapshot, the cut step 6 made or, failing that, this one; read whole, so no two locks are held together.
        super::stepping::seal(&self.shared, termination_at);
        // RS-30: the artifacts are taken once, so a Sink that returns one late is not written unmarked.
        let mut artifacts = self.shared.artifacts.lock().clone();
        record_marks(&self.shared, &mut artifacts);
        #[cfg(feature = "testing")]
        super::start_probe::reach_marked(&self.shared);
        let events = {
            let delivered = self.shared.delivered.lock();
            EventsSection { counters: delivered.rows.clone(), delivered: delivered.events.clone(), delivered_per_source_kind: delivered.bound.as_ref().map(|bound| bound.limit()) }
        };
        // KC-44: the keep record is closed before it is read, so a late answer is refused (RS-44d).
        let admitted = self.shared.generated_admitted.load(Ordering::SeqCst);
        let sealed = self.shared.keep.seal(admitted);
        cleanup_failures.extend(sealed.failures);
        cleanup_failures.extend(self.shared.cleanup_failures.lock().clone());
        cleanup_failures.extend(manifest_failures);
        let termination_host_utc = run.transitions.last().map_or(0, |t| t.host_utc_nanos);
        // One reading: a clock ended between two would run in one section and have ended in the other.
        let (domains, sample_clocks) = self.shared.ctx.clocks.snapshot();
        let mut manifest = Manifest {
            version: 1,
            run,
            policy: self.shared.policy.get().cloned(),
            spec: self.shared.ctx.spec_section.clone(),
            binding: self.shared.ctx.binding_section.clone(),
            plan,
            prepare,
            admission: self.admission.clone(),
            schedule: self.schedule.clone(),
            modules,
            vocabularies,
            components: self.components.clone(),
            inputs: self.inputs.clone(),
            generated_waveforms: crate::manifest::GeneratedWaveformsSection { admitted, kept: sealed.kept, not_kept: sealed.not_kept },
            clocks: ClocksSection { domains, relations, sample_clocks },
            links,
            events,
            action_log: self.log.entries().to_vec(),
            termination: TerminationSection {
                reason: termination,
                at: termination_at,
                host_utc_nanos: termination_host_utc,
                cleanup_failures,
                also: self.shared.also.lock().clone(),
                undelivered: self.shared.undelivered.lock().clone(),
            },
            artifacts,
            sections: Vec::new(),
            hash: None,
        };
        for (owner, fragment, source, entries) in module_sections {
            for (section, value) in entries {
                if let Err(error) = manifest.write_section(&owner, source.clone(), section, value) {
                    manifest.termination.cleanup_failures.push(manifest_failure(Some(fragment.clone()), format!("KC-44: {error}")));
                }
            }
        }
        if let Err(error) = manifest.seal() {
            manifest.termination.cleanup_failures.push(manifest_failure(None, format!("KC-44: the Manifest could not be sealed: {error}")));
            manifest.hash = None;
        }
        manifest
    }
}

impl RunHandle {
    /// KC-45's relations: the Authority's in a device-paced class, none in the
    /// Simulation class (KA-16), each with the primary root as its source (TM-18).
    fn relations(&self, failures: &mut Vec<CleanupFailure>) -> Vec<crate::time::ClockRelation> {
        if !self.shared.device_paced() {
            return Vec::new();
        }
        let published = contain_all(|| self.shared.authority.relations()).unwrap_or_default();
        let (kept, foreign): (Vec<_>, Vec<_>) = published.into_iter().partition(|relation| relation.source() == self.shared.primary);
        for _ in foreign {
            failures.push(manifest_failure(None, "TM-18: a relation whose source is not the primary root"));
        }
        if !kept.iter().any(|relation| relation.target() == crate::id::ClockDomainId::UTC) {
            failures.push(manifest_failure(None, "TM-18: the Authority published no relation of its root to utc"));
        }
        kept
    }
}

/// Requests orderly client finish when no other end was requested (KC-34).
pub(super) fn finish(run: &mut RunHandle) {
    if !matches!(run.state(), RunState::CleanedUp { .. }) {
        request(&run.shared, Termination::Stopped { cause: StopCause::Client {} }, CleanupMode::Orderly);
        run.cleanup();
    }
}

/// Sets the end if none is set. The one place a first end is decided (KC-32).
fn set_first(end: &mut Option<super::state::EndRequest>, termination: &Termination, mode: CleanupMode) -> bool {
    if end.is_some() {
        return false;
    }
    *end = Some(super::state::EndRequest { termination: termination.clone(), mode });
    true
}

/// The first-end attempt (KC-32, RS-34b): sets the end when none is set and says whether it did.
/// A call that loses changes nothing, not the termination, the mode nor `also`; `request`
/// is what records a later request, so the drain tries the end first, decides what to deliver,
/// and only then lets a body that did not set it be recorded (the notice's reaction comes before).
pub(super) fn first_end(end: &Locked<Option<super::state::EndRequest>>, keep: &super::keep::KeepRecord, termination: Termination, mode: CleanupMode) -> bool {
    let set = set_first(&mut end.lock(), &termination, mode);
    // R-3: with the end's lock released, a stepped keep wait learns of the end (RS-44d).
    if set {
        #[cfg(feature = "testing")]
        keep.reach_end_stored();
        keep.note_end();
    }
    set
}

/// Requests the Run's end; returns whether this request set it (KC-46b). The first
/// request fixes the Termination (KC-32); a later one is recorded in `also` when it
/// escalates `orderly` to `abort`, is a failure, or is a Policy reaction — the
/// reactions and failures an earlier end overrode — once each; a later completion or
/// client or disconnect stop that does not escalate says nothing new and is
/// dropped (RS-10).
pub(super) fn request(shared: &Shared, termination: Termination, mode: CleanupMode) -> bool {
    let set = record_request(shared, termination, mode);
    #[cfg(feature = "testing")]
    if set {
        shared.keep.reach_end_stored();
    }
    // R-3: with the end's lock released, a stepped keep wait learns of the end (RS-44d). A request that lost still notes: the end is set.
    shared.keep.note_end();
    set
}

fn record_request(shared: &Shared, termination: Termination, mode: CleanupMode) -> bool {
    let mut end = shared.end.lock();
    if set_first(&mut end, &termination, mode) {
        return true;
    }
    let current = end.as_mut().expect("set_first lost, so an end is set");
    let escalates = current.mode == CleanupMode::Orderly && mode == CleanupMode::Abort;
    if escalates {
        current.mode = CleanupMode::Abort;
    }
    let overridden = matches!(termination, Termination::Failed { .. } | Termination::Stopped { cause: StopCause::Policy { .. } });
    let mut also = shared.also.lock();
    if (escalates || overridden) && current.termination != termination && !also.contains(&termination) {
        also.push(termination);
    }
    false
}

/// The coordinator's cleanup operations: `run_cleanup`'s, and the data thread's
/// steps 1 and 2 (KC-39, KC-46b).
pub(super) struct Ops {
    shared: Arc<Shared>,
}

impl Ops {
    pub(super) fn new(shared: Arc<Shared>) -> Ops {
        Ops { shared }
    }

    /// The instance that owns `fragment`, when that fragment reached `prepare` and the
    /// plan routed it to an instance. The three per-fragment steps of RS-6 all ask it,
    /// and `prepared` is a pure read, so folding the two checks together changes no
    /// ordering that matters.
    fn routed(&self, fragment: Option<&Ident>) -> Option<Inst> {
        let fragment = fragment?;
        if !self.shared.prepared.lock().contains(fragment) {
            return None;
        }
        self.shared.routing().and_then(|routing| routing.fragment_of.get(fragment).copied())
    }

    /// RS-6 step 1 with the freeze gate held by the caller: the cleanup's `FreezeDispatch` (`last`, which also closes the wake list) and the data thread's early stop, which keeps the gate for its Provider stops (KC-24a, KC-46a, KC-46b).
    pub(super) fn freeze_held(&self, last: bool) -> Result<(), crate::module_api::ModuleError> {
        #[cfg(feature = "testing")]
        super::start_probe::reach_freeze(&self.shared, super::start_probe::FreezePoint::Serialised);
        // KC-24a: no Action admitted before the freeze is dispatched after it.
        let admission = self.shared.lock_admission();
        self.shared.frozen.store(true, Ordering::Release);
        // RS-16: what the queues held was admitted and never delivered.
        let mut undelivered: Vec<_> = self
            .shared
            .providers
            .iter()
            .map(|slot| &slot.queue)
            .chain(self.shared.sinks.iter().map(|slot| &slot.queue))
            .chain(self.shared.executors.iter().map(|slot| &slot.queue))
            .flat_map(|queue| queue.clear())
            .collect();
        // RS-16: the start's batch an end came before dispatching was admitted and never delivered.
        undelivered.extend(std::mem::take(&mut *self.shared.start_batch.lock()));
        undelivered.sort();
        self.shared.undelivered.lock().extend(undelivered);
        #[cfg(feature = "testing")]
        super::start_probe::reach_freeze(&self.shared, super::start_probe::FreezePoint::BeforeDrop);
        // The admission lock is released before any Authority call: a `cancel` that waits for a lock a Module's thread holds while it submits must not meet it.
        drop(admission);
        // KC-46a: the cleanup's performance, the last, also closes the list, so a wake that schedules after it holds no handle and stays scheduled as a no-op.
        let wake: Vec<ScheduleHandle> = {
            let mut list = self.shared.wake_list.lock();
            list.closed |= last;
            std::mem::take(&mut list.handles).into_iter().map(|wake| wake.handle).collect()
        };
        let pending: Vec<_> = self.shared.scheduled.lock().drain(..).chain(wake).collect();
        // Every handle is tried: `scheduled` is already drained, so stopping at
        // one panic would leave the rest neither cancelled nor kept. The panics
        // are reported together (F25). `wakes_cancelled` is set only when every cancel returned: one that panicked may have left its wake pending in the Authority, and the Simulation drain must not advance to it (KC-24b).
        let total = pending.len();
        let panicked = pending.into_iter().filter(|handle| self.shared.cancel(*handle).is_err()).count();
        if last && panicked == 0 {
            self.shared.wakes_cancelled.store(true, Ordering::Release);
        }
        #[cfg(feature = "testing")]
        super::start_probe::reach_freeze(&self.shared, super::start_probe::FreezePoint::Done);
        if panicked > 0 {
            return Err(crate::module_api::ModuleError::rejected(format!("KC-30: a Module panicked during cleanup: Authority cancel(), {panicked} of {total} handles")));
        }
        Ok(())
    }
}

impl CleanupOps for Ops {
    fn perform(&self, step: CleanupStep, fragment: Option<&Ident>, _mode: CleanupMode) -> Result<(), crate::module_api::ModuleError> {
        if (step as u8) > (CleanupStep::DrainAndStopConsumers as u8) || (step == CleanupStep::DrainAndStopConsumers && self.shared.drained.load(Ordering::Acquire)) {
            self.shared.closing.store(true, Ordering::Release);
        }
        match step {
            CleanupStep::WriteManifest => Ok(()),
            // RS-6 step 5: the marks of RS-30 are recorded at assembly, from the list the cut sealed (`record_marks`), so no body a later cut delivers misses an artifact.
            // RS-44d: and it waits for the keeper to answer every waveform it was offered, under RS-8a's deadline; the assembly closes the record.
            CleanupStep::FinaliseArtifacts => {
                self.shared.keep.wait_answered();
                Ok(())
            }
            CleanupStep::FreezeDispatch => {
                // KC-24a: the gate serialises this step with its other performances, with the data thread's stops and with the control loop's withdrawal; no Module's thread takes it.
                let _gate = self.shared.lock_freeze();
                self.freeze_held(true)
            }
            CleanupStep::RestoreBaseline => {
                let Some(instance) = self.routed(fragment) else {
                    return Ok(());
                };
                // RS-6 step 4: it stops and cleans a consumer step 3 did not reach; never while the data thread may still step it.
                if matches!(instance, Inst::Sink(_) | Inst::Executor(_)) && !super::paced::data_thread_ended(&self.shared) {
                    return Err(crate::module_api::ModuleError::rejected("RS-6 step 3: the join of the data thread has not returned"));
                }
                let mut done = self.shared.done.lock();
                if !done.insert((step as u8, instance)) {
                    return Ok(());
                }
                let stop_consumer = (CleanupStep::DrainAndStopConsumers as u8, instance);
                let needs_stop = matches!(instance, Inst::Sink(_) | Inst::Executor(_)) && !done.contains(&stop_consumer);
                let Some(mut guard) = slot_lock(&self.shared, instance) else {
                    return Err(crate::module_api::ModuleError::rejected("KC-39: the instance is still held by an abandoned cleanup step"));
                };
                if needs_stop {
                    done.insert(stop_consumer);
                }
                drop(done);
                let stopped = if needs_stop { finish_consumer(&self.shared, instance, &mut guard, current_stop_mode(&self.shared)) } else { Ok(()) };
                let cleanup = contain(|| {
                    guard.cleanup();
                    Ok(())
                });
                cleanup.and(stopped)
            }
            CleanupStep::StopProviders => {
                let Some(instance) = self.routed(fragment) else {
                    return Ok(());
                };
                let Inst::Provider(i) = instance else {
                    return Ok(());
                };
                let mut done = self.shared.done.lock();
                if done.contains(&(CleanupStep::RestoreBaseline as u8, instance)) || done.contains(&(step as u8, instance)) {
                    return Ok(());
                }
                done.insert((step as u8, instance));
                drop(done);
                let mode = current_stop_mode(&self.shared);
                let result = {
                    let mut guard = lock(&self.shared.providers[i].object);
                    contain(|| guard.stop(mode))
                };
                if let Err(error) = &result {
                    super::pipeline::emit_device_lost(&self.shared, instance, error);
                }
                result
            }
            CleanupStep::DrainAndStopConsumers => {
                let drain_owner = match super::stepping::drain_cleanup(&self.shared) {
                    Ok(owner) => owner,
                    // Only a consumer's fragment records it: a Provider's step 3 touches nothing the data thread steps.
                    Err(error) => return if matches!(self.routed(fragment), Some(Inst::Executor(_) | Inst::Sink(_))) { Err(error) } else { Ok(()) },
                };
                if drain_owner && self.shared.closing.load(Ordering::Acquire) {
                    return Ok(());
                }
                let Some(instance) = self.routed(fragment) else {
                    return Ok(());
                };
                if !matches!(instance, Inst::Executor(_) | Inst::Sink(_)) {
                    return Ok(());
                }
                let mode = current_stop_mode(&self.shared);
                let mut done = self.shared.done.lock();
                if done.contains(&(CleanupStep::RestoreBaseline as u8, instance)) || done.contains(&(step as u8, instance)) {
                    return Ok(());
                }
                let guard = match instance {
                    Inst::Executor(i) => try_slot(&self.shared.executors[i].object).map(CleanupGuard::Executor),
                    Inst::Sink(i) => try_slot(&self.shared.sinks[i].object).map(CleanupGuard::Sink),
                    Inst::Provider(_) => return Ok(()),
                };
                let Some(mut guard) = guard else {
                    return Err(crate::module_api::ModuleError::rejected("KC-39: the instance is still held by an abandoned cleanup step"));
                };
                done.insert((step as u8, instance));
                drop(done);
                finish_consumer(&self.shared, instance, &mut guard, mode)
            }
            CleanupStep::FlushEvents => {
                // The cut drains first, so that an event a thread RS-8a gave up on emits during
                // step 5 is delivered, not only counted (RS-35); nothing is drained after it.
                super::stepping::seal(&self.shared, None);
                // KC-24a: `drops()` is supplied code, called with no lock held: the links are copied out first, and the snapshot is stored whole.
                let links: Vec<_> = self.shared.links.lock().iter().map(|(_, link)| link.clone()).collect();
                let drops: Vec<u64> = links.iter().map(|link| link.drops()).collect();
                *self.shared.link_drops.lock() = drops;
                Ok(())
            }
        }
    }
}

/// RS-30: every mark the sealed list delivered, and what the omitted events leave, recorded on the artifacts whose span holds its instant (KC-42). Called after the Run's cut, so a mark a drain or a cut delivered last is among them.
fn record_marks(shared: &Shared, artifacts: &mut BTreeMap<Ident, Vec<ArtifactRef>>) {
    let marks = shared.marks.lock().clone();
    let omitted = std::mem::take(&mut shared.delivered.lock().omitted);
    let convert = |time| shared.ctx.clocks.convert(time, shared.primary).ok().and_then(|to| Some((to.floor().ticks_in(shared.primary).ok()?, to.remainder())));
    // Converted once, not per artifact.
    let marks: Vec<_> = marks.into_iter().map(|(kind, time)| (kind, time, convert(time))).collect();
    let mut spans = Vec::new();
    for artifact in artifacts.values_mut().flatten() {
        let span: Span = artifact.continuity.first().zip(artifact.continuity.last()).and_then(|(first, last)| {
            let start = shared.ctx.clocks.convert(first.first, shared.primary).ok()?.floor();
            let end = super::state::ceil_convert(&shared.ctx.clocks, last.end, shared.primary).ok()?;
            Some((start.ticks_in(shared.primary).ok()?, end.ticks_in(shared.primary).ok()?))
        });
        let closing = artifact.partial.then(|| artifact.continuity.last()).flatten().map(|map| map.end);
        for (kind, time, at) in &marks {
            if applies(span, closing, *time, *at) {
                crate::manifest::mark_open_artifacts(std::slice::from_mut(artifact), kind.clone(), *time);
            }
        }
        spans.push((span, closing));
    }
    omitted.mark(convert, spans.into_iter().zip(artifacts.values_mut().flatten().map(|artifact| &mut artifact.marks)));
}

/// Stops one consumer and keeps the artifacts it finished, whether or not the stop itself succeeded (MA-26, KC-41). One that panics returns none.
fn finish_consumer(shared: &Shared, instance: Inst, guard: &mut CleanupGuard<'_>, mode: StopMode) -> Result<(), crate::module_api::ModuleError> {
    let StopOutcome { artifacts, failure } = contain(|| Ok(guard.stop_consumer(mode))).unwrap_or_else(|panicked| StopOutcome { artifacts: Vec::new(), failure: Some(panicked) });
    keep_artifacts(shared, instance, artifacts);
    if let Some(error) = &failure {
        super::pipeline::emit_device_lost(shared, instance, error);
    }
    failure.map_or(Ok(()), Err)
}

/// RS-38: a Sink's artifacts are filed under its output; only a Sink returns any.
fn keep_artifacts(shared: &Shared, instance: Inst, artifacts: Vec<crate::manifest::ArtifactRef>) {
    if let Inst::Sink(i) = instance {
        if !artifacts.is_empty() {
            shared.artifacts.lock().entry(shared.sinks[i].output.clone()).or_default().extend(artifacts);
        }
    }
}

fn current_stop_mode(shared: &Shared) -> StopMode {
    match shared.end.lock().as_ref().map(|end| end.mode) {
        Some(CleanupMode::Abort) => StopMode::Abort,
        Some(CleanupMode::Orderly) | None => StopMode::Orderly,
    }
}

enum CleanupGuard<'a> {
    Provider(std::sync::MutexGuard<'a, Box<dyn Provider>>),
    Sink(std::sync::MutexGuard<'a, Box<dyn crate::module_api::Sink>>),
    Executor(std::sync::MutexGuard<'a, Box<dyn crate::module_api::Executor>>),
}

impl CleanupGuard<'_> {
    fn stop_consumer(&mut self, mode: StopMode) -> StopOutcome {
        match self {
            Self::Sink(g) => g.stop(mode),
            Self::Executor(g) => StopOutcome { artifacts: Vec::new(), failure: g.stop(mode).err() },
            Self::Provider(_) => StopOutcome { artifacts: Vec::new(), failure: None },
        }
    }

    fn cleanup(&mut self) {
        match self {
            Self::Provider(g) => g.cleanup(),
            Self::Sink(g) => g.cleanup(),
            Self::Executor(g) => g.cleanup(),
        }
    }
}

fn slot_lock(shared: &Shared, instance: Inst) -> Option<CleanupGuard<'_>> {
    match instance {
        Inst::Provider(i) => try_slot(&shared.providers[i].object).map(CleanupGuard::Provider),
        Inst::Sink(i) => try_slot(&shared.sinks[i].object).map(CleanupGuard::Sink),
        Inst::Executor(i) => try_slot(&shared.executors[i].object).map(CleanupGuard::Executor),
    }
}

#[cfg(test)]
mod tests {
    use super::super::GeneratedLimits;
    use super::super::keep::KeepRecord;
    use super::super::state::EndRequest;
    use super::*;

    fn policy(kind: &str) -> Termination {
        Termination::Stopped { cause: StopCause::Policy { event: crate::event::EventKind::parse(kind).expect("a test kind") } }
    }

    #[test]
    fn rs_32_the_first_end_attempt_has_no_side_effect_when_it_loses() {
        let end: Locked<Option<EndRequest>> = Locked::new(None);
        let keep = KeepRecord::new(GeneratedLimits::default());
        assert!(first_end(&end, &keep, Termination::Stopped { cause: StopCause::Client {} }, CleanupMode::Orderly));
        // A loser that asks for abort neither replaces the termination nor escalates the mode: `request` records it later, in `also`, in the order the drain decides.
        assert!(!first_end(&end, &keep, policy("test.a"), CleanupMode::Abort));
        let held = end.lock().clone().expect("the end stays set");
        assert_eq!((held.termination, held.mode), (Termination::Stopped { cause: StopCause::Client {} }, CleanupMode::Orderly));
    }

    #[test]
    fn rs_32_of_two_racing_first_end_attempts_exactly_one_wins() {
        for round in 0..1000 {
            let end: Locked<Option<EndRequest>> = Locked::new(None);
            let keep = KeepRecord::new(GeneratedLimits::default());
            let barrier = std::sync::Barrier::new(2);
            let wins = std::thread::scope(|scope| {
                let attempt = |kind: &'static str| {
                    let (end, keep, barrier) = (&end, &keep, &barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        first_end(end, keep, policy(kind), CleanupMode::Orderly)
                    })
                };
                let (a, b) = (attempt("test.a"), attempt("test.b"));
                [a.join().expect("no panic"), b.join().expect("no panic")]
            });
            assert_eq!(wins.iter().filter(|won| **won).count(), 1, "round {round}: {wins:?}");
            let winner = if wins[0] { "test.a" } else { "test.b" };
            assert_eq!(end.lock().as_ref().map(|held| held.termination.clone()), Some(policy(winner)), "round {round}: the cause is the winner's");
        }
    }
}
