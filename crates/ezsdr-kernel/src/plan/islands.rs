//! Validates declared Island placements and their links (MA-39, MA-40).

use std::collections::{BTreeMap, BTreeSet};

use crate::contract::PortRef;
use crate::id::MemoryDomainId;
use crate::module_api::{ComponentDescriptor, ExecutorDescriptor, IslandDecl, LinkDescriptor, ModuleError, ModuleRef, SinkDescriptor};
use crate::spec::Ident;
use crate::stream::BackPressure;

/// What an Island admission check needs to know about the Run (MA-39).
pub struct IslandContext<'a> {
    /// The Islands being admitted, each listing its components with their memory
    /// domains (MA-38, SB-25).
    pub islands: &'a [IslandDecl],
    /// Every component of the Spec's graph (SB-15).
    pub components: &'a BTreeMap<Ident, ComponentDescriptor>,
    /// The Executor instance behind each Island (MA-18).
    pub executors: &'a BTreeMap<Ident, ExecutorDescriptor>,
    /// The registered Link descriptors, keyed by Module id and version (MA-28).
    pub links: &'a BTreeMap<ModuleRef, LinkDescriptor>,
    /// The selected Link Module for each data link, named by its endpoints and
    /// resolved to its exact version: `(from, to, module)` (SB-25, D76).
    pub link_placements: &'a [(PortRef, PortRef, ModuleRef)],
    /// The graph's links (SB-15).
    pub graph_links: &'a [(PortRef, PortRef, BackPressure)],
    /// The links feeding the Spec's outputs, whose consumer end is `{output id,
    /// "in"}`. They need a Link like any other data link; they join no component, so
    /// they take no part in the cycle check, and their consumer's memory domains
    /// are the bound Sink's (SB-17, SB-25, D75, D81).
    pub feed_links: &'a [(PortRef, PortRef, BackPressure)],
    /// The bound Sink's descriptor per output id, for the feed half of the
    /// memory-domain check (MA-25, MA-39, D81).
    pub sinks: &'a BTreeMap<Ident, SinkDescriptor>,
    /// The memory domains of each Spec resource's actually matched Provider node
    /// (MA-10, MA-39). Resource endpoints are graph nodes but are placed in no Island.
    pub resource_domains: &'a BTreeMap<Ident, Vec<MemoryDomainId>>,
}

/// Island admission.
///
/// Checks: every component placed exactly once; `requires.executor_kind` is `any`
/// or the Executor's kind, `impl.kind` is among its `impl_kinds`, and the memory
/// domain its Island states for it is among its `memory_domains`; every data link —
/// graph link or output feed — has exactly one `LinkPlacement` naming its ends, whose
/// selected descriptor supports its policy and declares, for each producer domain, the
/// ordered pair to at least one consumer domain; MA-22's cycle rule; and
/// an Island with an `rt_policy` requires a declared budget on every component.
///
/// Admission **rejects**; it never creates, merges or moves an Island, and a
/// rejection names the rule it failed.
///
/// Admission checks only that a budget is declared; nothing at admission compares it
/// with a block period, and no Executor checks a budget at run time yet (spec 14).
///
/// Rule: MA-39, MA-40.
pub fn admit_islands(ctx: &IslandContext<'_>) -> Result<(), ModuleError> {
    // SB-25 / D76: a placement names its data link by its two ends. Coverage is
    // exact over graph links and output feeds, so neither an omitted nor a stale
    // placement is ignored, and a pair named twice is ambiguous rather than
    // first-wins.
    let pair = |from: &PortRef, to: &PortRef| format!("{}.{} -> {}.{}", from.component, from.port, to.component, to.port);
    let mut selected: BTreeMap<(&PortRef, &PortRef), &ModuleRef> = BTreeMap::new();
    for (from, to, link) in ctx.link_placements {
        if selected.insert((from, to), link).is_some() {
            return Err(ModuleError::rejected(format!("SB-25: link placement {} appears more than once", pair(from, to))));
        }
    }
    let mut expected: BTreeSet<(&PortRef, &PortRef)> = BTreeSet::new();
    for (from, to, policy) in ctx.graph_links.iter().chain(ctx.feed_links) {
        let key = pair(from, to);
        if !expected.insert((from, to)) {
            return Err(ModuleError::rejected(format!("SB-25: data link {key} is declared twice, so no placement can name one of them")));
        }
        let placement = selected.get(&(from, to)).ok_or_else(|| ModuleError::rejected(format!("SB-25: data link {key} has no link placement")))?;
        let descriptor = ctx
            .links
            .get(placement)
            .ok_or_else(|| ModuleError::rejected(format!("MA-28: link placement {key} names Module {} {}, which has no registered Link descriptor", placement.id, placement.version)))?;
        if descriptor.cross_process {
            return Err(ModuleError::rejected(format!("MA-28: link placement {key} selects Module {} {}, whose cross_process capability is unsupported in v4.0", placement.id, placement.version)));
        }
        if !descriptor.policies.contains(policy) {
            return Err(ModuleError::rejected(format!("MA-28: link placement {key} selects Module {} {}, which does not implement policy {policy:?}", placement.id, placement.version)));
        }
    }
    if let Some((from, to, _)) = ctx.link_placements.iter().find(|(from, to, _)| !expected.contains(&(from, to))) {
        return Err(ModuleError::rejected(format!("SB-25: link placement {} names no graph link or output feed", pair(from, to))));
    }

    // Every component placed exactly once.
    let mut placed: BTreeMap<&Ident, usize> = ctx.components.keys().map(|c| (c, 0)).collect();
    for island in ctx.islands {
        for c in island.components.iter().map(|entry| &entry.component) {
            match placed.get_mut(c) {
                Some(n) => *n += 1,
                None => {
                    return Err(ModuleError::rejected(format!("MA-39: island {} places unknown component {c}", island.id)));
                }
            }
        }
    }
    if let Some((c, n)) = placed.iter().find(|(_, n)| **n != 1) {
        return Err(ModuleError::rejected(format!("MA-39: component {c} is placed {n} times, not exactly once")));
    }

    for island in ctx.islands {
        let executor = ctx.executors.get(&island.executor).ok_or_else(|| ModuleError::rejected(format!("MA-39: island {} names unknown executor {}", island.id, island.executor)))?;
        for entry in &island.components {
            let name = &entry.component;
            let c = &ctx.components[name];
            if c.requires.executor_kind.as_str() != "any" && c.requires.executor_kind != executor.kind {
                return Err(ModuleError::rejected(format!("MA-39: {name} requires executor kind {} and island {} is {}", c.requires.executor_kind, island.id, executor.kind)));
            }
            if !executor.impl_kinds.contains(&c.implementation.kind) {
                return Err(ModuleError::rejected(format!("MA-39: {name}'s impl kind {} is not among executor {}'s impl_kinds", c.implementation.kind, island.executor)));
            }
            // The memory domain its Island states for it (SB-25, MA-39).
            if !executor.memory_domains.contains(&entry.memory_domain) {
                return Err(ModuleError::rejected(format!("MA-39: {name}'s memory domain {} is not among executor {}'s memory_domains", entry.memory_domain, island.executor)));
            }
            // An Island with an rt_policy requires a declared budget on every component.
            if island.rt_policy.is_some() && c.timing.budget.is_none() {
                return Err(ModuleError::rejected(format!("MA-39: island {} has an rt_policy and {name} declares no budget", island.id)));
            }
        }
    }

    // MA-22's cycle rule, which MA-39 names as one of its own checks. Every graph
    // link is a DataLink edge, so none of them may close a cycle.
    let nodes: Vec<Ident> = ctx.components.keys().chain(ctx.resource_domains.keys()).cloned().collect();
    let edges: Vec<(Ident, Ident)> = ctx.graph_links.iter().map(|(from, to, _)| (from.component.clone(), to.component.clone())).collect();
    super::graph::check_cycles(&nodes, &edges)?;

    // Every producer domain must reach at least one consumer domain through a pair the
    // selected Link declares (MA-39); component domains come from their Islands.
    let domains: BTreeMap<&Ident, MemoryDomainId> = ctx.islands.iter().flat_map(|island| &island.components).map(|entry| (&entry.component, entry.memory_domain)).collect();
    let endpoint_domains = |r: &PortRef| ctx.resource_domains.get(&r.component).cloned().or_else(|| domains.get(&r.component).map(|domain| vec![*domain]));
    // One reachability rule for graph links and Sink feeds (MA-39, D31/D81).
    for ((from, to, _), is_feed) in ctx.graph_links.iter().map(|link| (link, false)).chain(ctx.feed_links.iter().map(|link| (link, true))) {
        let producer = endpoint_domains(from)
            .ok_or_else(|| ModuleError::rejected(format!("MA-39: link {}:{} -> {}:{} has no producer memory-domain declaration", from.component, from.port, to.component, to.port)))?;
        let consumer = if is_feed {
            ctx.sinks.get(&to.component).map(|sink| sink.memory_domains.clone()).ok_or_else(|| ModuleError::rejected(format!("SB-22f: no Sink instance for output {}", to.component)))?
        } else {
            endpoint_domains(to)
                .ok_or_else(|| ModuleError::rejected(format!("MA-39: link {}:{} -> {}:{} has no consumer memory-domain declaration", from.component, from.port, to.component, to.port)))?
        };
        let placement = selected[&(from, to)];
        let descriptor = &ctx.links[placement];
        if !domains_connect(&producer, &consumer, &descriptor.connects) {
            let producer_label = format!("{}:{} has producer domains [{}]", from.component, from.port, producer.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "));
            let consumer_label = if is_feed {
                let sink = &ctx.sinks[&to.component];
                format!("output {}'s Sink reads [{}]", to.component, sink.memory_domains.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
            } else {
                format!("{}:{} has consumer domains [{}]", to.component, to.port, consumer.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
            };
            let pairs = |pairs: &mut dyn Iterator<Item = (MemoryDomainId, MemoryDomainId)>| pairs.map(|(a, b)| format!("({a}, {b})")).collect::<Vec<_>>().join(", ");
            return Err(ModuleError::rejected(format!(
                "MA-39: {producer_label} and {consumer_label}; selected Link Module {} {} does not connect them: for every producer domain it needs one of the (producer, consumer) pairs [{}]; it declares [{}]",
                placement.id,
                placement.version,
                pairs(&mut producer.iter().flat_map(|p| consumer.iter().map(move |c| (*p, *c)))),
                pairs(&mut descriptor.connects.iter().copied())
            )));
        }
    }
    Ok(())
}

fn domains_connect(producers: &[MemoryDomainId], consumers: &[MemoryDomainId], connects: &[(MemoryDomainId, MemoryDomainId)]) -> bool {
    producers.iter().all(|producer| consumers.iter().any(|consumer| connects.contains(&(*producer, *consumer))))
}
