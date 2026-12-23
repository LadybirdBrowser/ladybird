/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The style sharing cache: an element that agrees with one styled shortly before it on everything
//! its style could depend on takes that element's record instead of matching, cascading and
//! computing its own.
//!
//! Two elements agree when their parents are the same element or shared a style through this cache, which by
//! induction makes their ancestor chains indistinguishable to selectors, and they themselves have
//! the same tag, namespace, relevant attributes, classes and states, no id a selector tests for,
//! and the same element declarations. Rules that read anything beyond that, such as siblings or
//! attributes in any namespace, revalidate: they must match exactly as they matched the candidate.
//!
//! The children of two shadow roots can also agree. Selectors in a shadow tree see a featureless
//! host except through selectors such as `:host()`, which revalidate. Start the same induction
//! at roots with the same sheets and layers when their children inherit the same style.

use super::super::index::{AttributeFact, StateSet};
use super::super::pointer_key::PointerKey;
use super::super::*;
use super::invalidation::Trigger;
use super::matching::ElementMatch;
use super::projection::ElementFacts;
use super::records::{Record, Records};
use super::rules::{RuleIndex, ScopeGroupID};
use super::traversal::PassContext;
use smallvec::SmallVec;
use std::sync::{Arc, OnceLock};

/// One bit per candidate in a bucket.
const CAPACITY: usize = u64::BITS as usize;
const BUCKETS: usize = 32;

#[derive(Clone, PartialEq, Eq)]
enum Parents {
    /// The sharing identities of the parent and the inheritance parent. Keep the latter's
    /// own identity if it composes animations, which two elements sharing a record need not share.
    Elements {
        parent: StyleNodeID,
        inheritance_parent: StyleNodeID,
        inheritance_parent_composes: bool,
    },
    /// Shadow roots have no style of their own. The group identifies the rules that reach
    /// their children. Keeping the hosts in one tree also keeps the encapsulation depth the same.
    ShadowRoot {
        group: ScopeGroupID,
        host_scope: TreeScopeID,
        host_record: PointerKey<Arc<Record>>,
    },
}

/// Whether any selector tests an ID or class depends on the rule index alone.
/// Remember recent answers within this pass so repeated elements do not have
/// to search the segments of every sheet again for the same names.
#[derive(Default)]
pub(super) struct TestedNames {
    entries: [Option<(Trigger, bool)>; 32],
}

impl TestedNames {
    fn contains(&mut self, index: &RuleIndex, name: Trigger) -> bool {
        let (Trigger::Class(atom) | Trigger::Id(atom)) = name else {
            unreachable!("only IDs and classes enter the sharing key");
        };
        let slot = &mut self.entries[atom.0 as usize % self.entries.len()];
        if let Some((held, answer)) = *slot
            && held == name
        {
            return answer;
        }
        let answer = index.tests_name(name);
        *slot = Some((name, answer));
        answer
    }
}

/// What two elements must agree on, besides their lists, to share.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SharingKey {
    parents: Parents,
    host_group: Option<ScopeGroupID>,
    /// The last class tested by a selector and the number of classes preceding it.
    last_class: StyleAtomID,
    class_prefix_len: usize,
    tag: StyleAtomID,
    states: StateSet,
    heading_level: u8,
    /// SVG siblings often differ only in presentation hints such as their coordinates.
    declaration_row_hash: u8,
    adjustment_facts: u32,
    assigned_slot: Option<StyleNodeID>,
    /// The records of the highlight pseudo-elements of the inheritance parent, which those of the
    /// element inherit from.
    highlight_parents: [usize; 4],
    /// The highlights the host shows in the element, whose pseudo-elements a pass styles.
    highlight_observers: u8,
}

/// The matched entries that revalidate, with the scope proximity of each.
pub(super) type Revalidation = SmallVec<[(u32, u32); 4]>;

pub(super) fn revalidation_of<'a>(
    index: &'a RuleIndex,
    matches: &'a [ElementMatch],
) -> impl Iterator<Item = (u32, u32)> + Clone + 'a {
    matches
        .iter()
        .filter(move |matched| index.entries.view(matched.entry as usize).revalidates())
        .map(|matched| (matched.entry, matched.scope_proximity))
}

fn parents_of(
    context: &PassContext<'_>,
    node: StyleNodeID,
    parent: StyleNodeID,
    inheritance_parent: StyleNodeID,
) -> Option<Parents> {
    let state = context.state;
    let records = context.records;
    let inheritance_parent_composes = records.composition(inheritance_parent).is_some();
    if let Some(identity) = records.sharing_identity(parent) {
        return Some(Parents::Elements {
            parent: identity,
            inheritance_parent: if inheritance_parent_composes {
                inheritance_parent
            } else if inheritance_parent == parent {
                identity
            } else {
                records.sharing_identity(inheritance_parent)?
            },
            inheritance_parent_composes,
        });
    }

    let host = state.projection.host_of(parent)?;
    let scope = state.projection.tree_scope(node);
    if inheritance_parent != host
        || inheritance_parent_composes
        || records.sampled_custom_properties(host).is_some()
        || state.scope_root(scope) != Some(parent)
        || state.rules.scope_uses_document_sheets(scope)
        || state.font_feature_values_scope(node) != TreeScopeID::DOCUMENT
        || state.counter_style_environment_identity_of(node) != 0
    {
        return None;
    }
    // With display:contents we would also need the style of the ancestor that generates the parent box.
    let record = records.get_shared(host)?;
    if record.facts().display().is_contents() {
        return None;
    }
    Some(Parents::ShadowRoot {
        group: context.index.group_of(scope)?,
        host_scope: state.projection.tree_scope(host),
        host_record: PointerKey::new(record, ()),
    })
}

/// The key `node` shares under, or none where it cannot share: it has an id a selector tests for,
/// a shadow tree outside a sheet group, parts, a composition of its animations over its
/// record, or a parent this pass did not style.
pub(super) fn key_of(
    context: &PassContext<'_>,
    tested: &mut TestedNames,
    node: StyleNodeID,
    facts: &ElementFacts,
    parent: StyleNodeID,
    shadow_root: Option<StyleNodeID>,
    adjustment_facts: u32,
) -> Option<SharingKey> {
    let state = context.state;
    let index = context.index;
    let records = context.records;
    let id = facts.id();
    if state.is_quirks_table(node)
        || (id != StyleAtomID::NONE && tested.contains(index, Trigger::Id(id)))
        || !state.projection.part_hosts_of(node).is_empty()
        // https://drafts.csswg.org/css-pseudo-4/#treelike
        // An element sharing a style takes the records of its pseudo-elements too, which inherit
        // the composition of the element's own animations, as no other element's style tells.
        || records.composition(node).is_some()
        // NB: A pseudo-element's record substitutes the custom properties its own animations sampled, which are not the
        //     same for two elements with the same rules: their animations can stand at different times.
        || state.pseudo_element_samples_custom_properties(node)
        || !state.highlight_observers.custom_highlights_of(node).is_empty()
    {
        return None;
    }
    let assigned_slot = facts.assigned_slot();
    let inheritance_parent = state
        .projection
        .inheritance_parent_from_links(Some(parent), assigned_slot)?;
    let parents = parents_of(context, node, parent, inheritance_parent)?;
    // Ignore trailing classes no selector tests for. Selectors on the class attribute
    // revalidate separately. Keep the last tested class in the key to rule out most
    // mismatches without loading the other element's facts. Compare the preceding classes
    // as is, even if some are untested, to avoid building a filtered class list.
    let classes = facts.classes();
    let (last_class, class_prefix_len) = classes
        .iter()
        .rposition(|&class| tested.contains(index, Trigger::Class(class)))
        .map_or((StyleAtomID::NONE, 0), |i| (classes[i], i));
    Some(SharingKey {
        declaration_row_hash: if adjustment_facts & bridge::element_adjustment_fact::IS_SVG_ELEMENT != 0 {
            state.element_declarations.row_hash(node)
        } else {
            0
        },
        parents,
        // A host can also match its shadow tree's rules. Check the same
        // sheets and layers here, then revalidate their :host selectors.
        host_group: match shadow_root {
            Some(root) => Some(index.group_of(state.scope_by_root.get(root)?)?),
            None => None,
        },
        last_class,
        class_prefix_len,
        tag: facts.tag(),
        states: facts.states(),
        heading_level: facts.heading_level(),
        adjustment_facts,
        assigned_slot,
        // The pass generates built-in highlights only where the host shows one. A style
        // read elsewhere computes the highlight on demand, with its own inheritance parent.
        highlight_parents: if state.highlight_observers.observes_any_kind() {
            let parent_records = records.pseudo_element_records(inheritance_parent);
            super::HIGHLIGHT_KINDS.map(|kind| {
                parent_records
                    .iter()
                    .find(|(held, _)| *held == super::PseudoElementTarget::of_kind(kind))
                    .map_or(0, |(_, record)| Arc::as_ptr(record) as usize)
            })
        } else {
            [0; 4]
        },
        highlight_observers: state.highlight_observers.kinds_of(node),
    })
}

struct Candidate {
    key: SharingKey,
    names_shadow_tree: bool,
    /// The element that holds the candidate's records. Check its class prefix, custom states and
    /// parts when the key agrees.
    identity: StyleNodeID,
    revalidation: Revalidation,
}

/// The first candidates of each bucket in a parallel traversal are available to all its tasks.
/// A worker can give an element the identity of a sibling another worker styled, so their children
/// can agree on their parent too. Once published a candidate stays put until all the tasks finish.
#[derive(Default)]
pub(super) struct ParallelCandidates {
    buckets: [[OnceLock<Candidate>; 4]; BUCKETS],
}

impl ParallelCandidates {
    /// Elements that differ only in which selectors revalidate can fill a bucket on their own.
    /// Let a full bucket spill into its neighbor. Readers stop at the first unpublished slot,
    /// so they still search just one bucket in the usual case.
    fn slots(&self, bucket: usize) -> impl Iterator<Item = &OnceLock<Candidate>> {
        self.buckets[bucket].iter().chain(&self.buckets[(bucket + 1) % BUCKETS])
    }
}

#[derive(Default)]
pub(super) struct SharingCache {
    pub(super) parallel: Option<Arc<ParallelCandidates>>,
    candidates: Vec<Candidate>,
    buckets: [u64; BUCKETS],
    next: usize,
}

impl SharingKey {
    /// Elements exposed as parts cannot share. The key already describes the two remaining
    /// ways rules from another tree can reach this element.
    pub(super) fn is_reached_from_other_trees(&self) -> bool {
        self.host_group.is_some() || self.assigned_slot.is_some()
    }

    /// Lists interned together also hold the namespace, language, directionality and part exposure.
    /// The tag and last tested class are in the key already to select a bucket.
    fn same_lists(&self, state: &RetainedState, left: &ElementFacts, right: &ElementFacts) -> bool {
        if left.lists_identity() == right.lists_identity() {
            return true;
        }
        left.namespace() == right.namespace()
            && left.directionality() == right.directionality()
            && left.language() == right.language()
            && left.part_exposure() == right.part_exposure()
            && left.classes()[..self.class_prefix_len] == right.classes()[..self.class_prefix_len]
            && same_attributes(state, left, right)
            && left.custom_states() == right.custom_states()
            && left.parts() == right.parts()
    }

    /// Avoid looking through all the candidates with other parents, tags or classes.
    /// A collision just makes us check more keys.
    fn bucket(&self) -> usize {
        // A repeated subtree can give its parents a fixed stride in the identity space.
        let parent = match &self.parents {
            Parents::Elements { parent, .. } => parent.raw() ^ (parent.raw() >> BUCKETS.ilog2()),
            Parents::ShadowRoot { .. } => 0,
        };
        (parent ^ self.tag.0 ^ self.last_class.0) as usize % BUCKETS
    }

    /// The local ring can fill with siblings that differ in their presentation hints.
    /// Filter those before walking the candidates. Keep the parallel buckets as they
    /// are so one such family doesn't occupy the slots available to other workers.
    fn local_bucket(&self) -> usize {
        self.bucket() ^ (usize::from(self.declaration_row_hash) % BUCKETS)
    }
}

/// Compare attributes a selector could test once instead of matching all the rules
/// testing them again. Selectors with a namespace prefix, a mixed-case name
/// or the raw spelling of the id or class attribute still revalidate.
fn same_attributes(state: &RetainedState, left: &ElementFacts, right: &ElementFacts) -> bool {
    let revalidated = selector_analysis::revalidated_attributes();
    let tested = |attribute: &&AttributeFact| {
        !revalidated.contains(&attribute.name) && state.selector_tested_attribute_names().contains(&attribute.name)
    };
    left.attributes()
        .iter()
        .filter(tested)
        .eq(right.attributes().iter().filter(tested))
}

impl SharingCache {
    /// The record of a candidate an element with `facts` agrees with, asking `revalidate` for the
    /// element's matches among the entries that revalidate once some candidate agrees on
    /// everything else.
    pub(super) fn find<M: Iterator<Item = (u32, u32)> + Clone>(
        &mut self,
        state: &RetainedState,
        node: StyleNodeID,
        key: &SharingKey,
        facts: &ElementFacts,
        revalidate: impl FnOnce() -> Option<M>,
    ) -> Option<StyleNodeID> {
        let projection = &state.projection;
        // Match at most once. Each candidate reads the entries it needs from the same buffer.
        let revalidation = std::cell::LazyCell::new(revalidate);
        let bucket = key.bucket();
        let mut local = self.buckets[key.local_bucket()];
        let recent = std::iter::from_fn(|| {
            if local == 0 {
                return None;
            }
            let index = local.trailing_zeros() as usize;
            local &= local - 1;
            Some(&self.candidates[index])
        });
        let parallel = self
            .parallel
            .iter()
            .flat_map(|table| table.slots(bucket).map_while(OnceLock::get));
        for candidate in recent.chain(parallel) {
            if candidate.key != *key {
                continue;
            }
            let Some(held) = projection.facts(candidate.identity) else {
                continue;
            };
            // An animation name or a position fallback can refer to the tree the declaration
            // came from. A shared record, including one of a pseudo-element, would keep it.
            // Two hosts have different shadow trees even in the same scope.
            // A declaration naming one of them must stay with that tree.
            if candidate.names_shadow_tree && (key.host_group.is_some() || facts.tree_scope() != held.tree_scope()) {
                continue;
            }
            // Siblings such as SVG shapes often differ in their presentation
            // attributes. A different declaration row rules out the candidate
            // without walking either element's lists of attributes and classes.
            if !state.element_declarations.same_declarations(node, candidate.identity)
                || !key.same_lists(state, held, facts)
            {
                continue;
            }
            if revalidation
                .as_ref()?
                .clone()
                .eq(candidate.revalidation.iter().copied())
            {
                return Some(candidate.identity);
            }
        }
        None
    }

    pub(super) fn insert(
        &mut self,
        records: &Records<'_>,
        key: SharingKey,
        identity: StyleNodeID,
        revalidation: Revalidation,
    ) {
        let record = records.get(identity).expect("a candidate has a record");
        let mut candidate = Candidate {
            key,
            names_shadow_tree: record.rare().declaration_scopes.name_shadow_tree()
                || records
                    .pseudo_element_records(identity)
                    .iter()
                    .any(|(_, record)| record.rare().declaration_scopes.name_shadow_tree()),
            identity,
            revalidation,
        };
        // The traversal has installed the element's record, matches and pseudo-elements before
        // publishing the candidate here. A reader of the slot can now read them all by identity.
        if let Some(table) = &self.parallel {
            for slot in table.slots(candidate.key.bucket()) {
                if slot.get().is_none() {
                    match slot.set(candidate) {
                        Ok(()) => return,
                        Err(ours) => candidate = ours,
                    }
                }
            }
        }
        // Keep the most recent insertions in a ring. No candidate moves on a hit.
        let slot = self.next;
        self.next = (slot + 1) % CAPACITY;
        let bit = 1 << slot;
        if self.candidates.len() == CAPACITY {
            self.buckets[self.candidates[slot].key.local_bucket()] &= !bit;
            self.candidates[slot] = candidate;
        } else {
            self.candidates.push(candidate);
        }
        self.buckets[self.candidates[slot].key.local_bucket()] |= bit;
    }
}
