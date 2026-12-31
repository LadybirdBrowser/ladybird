/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matching one element against the rule index: gather the bucket candidates its keys reach,
//! reject those whose required ancestor keys the filter lacks, and evaluate the rest.

use super::super::component_matching::EntrySelector;
use super::super::input_types::TransactionFactSide;
use super::super::selector_evaluation::StructuralRead;
use super::super::*;
use super::bloom::{AncestorBits, AncestorFilter, SiblingFilter, SiblingKey};
use super::extent_map::KeyHash;
use super::projection::{ElementFacts, Projection, ProjectionEvaluator};
use super::rules::{BucketSlot, BucketSource, Buckets, RuleIndex, ScopeGroupID, ScopeIndex};
use crate::css::selector::Specificity;
use ak::{SmallGeneration, SmallGenerationAdvance, SmallGenerationCounter};
use smallvec::SmallVec;

/// One rule entry matching the element.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ElementMatch {
    /// The entry in the rule index.
    pub(super) entry: u32,
    pub(super) rule: RuleID,
    pub(super) specificity: Specificity,
    pub(super) scope_proximity: u32,
    /// The kind of pseudo-element the entry styles, or `ELEMENT_PSEUDO_KIND` for the element itself.
    pub(super) pseudo_kind: u8,
    /// Where the encapsulation context the entry's rule decides from stands among the element's,
    /// which its cascade weighs the match by.
    pub(super) context_depth: u32,
    /// The tree scope whose sheets the entry's rule decides from: the document for the document's
    /// sheets, and otherwise the shadow tree the entry reached the element from.
    pub(super) scope: TreeScopeID,
}

impl ElementMatch {
    /// What of the match decides a cascade, whichever tree the element is in: an entry reaches an element from one
    /// of its encapsulation contexts, which stand at different depths.
    pub(super) fn in_any_tree(&self) -> (u32, RuleID, Specificity, u32, u8, u32) {
        (
            self.entry,
            self.rule,
            self.specificity,
            self.scope_proximity,
            self.pseudo_kind,
            self.context_depth,
        )
    }

    /// Whether the entry styles the pseudo-element `target`, or the element itself, where `target` names it. A named view
    /// transition pseudo-element is an only child where `is_only_child`.
    pub(super) fn styles(
        &self,
        state: &RetainedState,
        index: &RuleIndex,
        target: super::PseudoElementTarget,
        is_only_child: bool,
    ) -> bool {
        use super::super::publication::pseudo_kind;
        self.pseudo_kind == target.kind
            && match target.kind {
                pseudo_kind::HIGHLIGHT => index.entry_styles_custom_highlight(self.entry, target.name),
                kind if pseudo_kind::is_named_view_transition(kind) => {
                    index.entry_styles_view_transition(
                        self.entry,
                        target.name,
                        state.view_transition_classes(target.name),
                    ) && (is_only_child || !index.entry_styles_only_child_view_transition_pseudo_element(self.entry))
                }
                _ => true,
            }
    }

    /// Whether the entry styles a pseudo-element.
    #[cfg(test)]
    pub(super) fn pseudo_element(&self) -> bool {
        self.pseudo_kind != super::rules::ELEMENT_PSEUDO_KIND
    }
}

/// Which of a scope's bucket families an element is matched against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Family {
    Own,
    OwnRevalidation,
    Host,
    Slotted,
    Part,
}

impl ScopeIndex {
    fn family(&self, family: Family) -> &Buckets {
        match family {
            Family::Own => &self.own,
            Family::OwnRevalidation => &self.own_revalidation,
            Family::Host => &self.host,
            Family::Slotted => &self.slotted,
            Family::Part => &self.part,
        }
    }
}

/// How an element is reached by the entries of one bucket family of a scope.
#[derive(Clone, Copy)]
struct Reach<'a> {
    scope: TreeScopeID,
    family: Family,
    /// Encapsulation depth for the cascade. Compute it on the first match unless the
    /// caller supplied the special depth for the host's own shadow tree.
    scope_depth: Option<u32>,
    /// The filter of the element's ancestors, for the entries of its own tree, whose ancestors it
    /// holds.
    filter: Option<&'a AncestorFilter>,
    /// The tree scope the element is exposed to as a part, for the rules of a `::part()` reaching it.
    part_exposure: Option<TreeScopeID>,
}

/// The dispatch bloom bits of the element being matched, or every bit where its ids and classes
/// compare to the selectors' folded, which the bits the selectors carry are not.
fn element_bloom_of(facts: &ElementFacts, is_document_root: bool, folds_ids_and_classes: bool) -> u64 {
    match folds_ids_and_classes {
        true => u64::MAX,
        false => facts.dispatch_bloom(is_document_root) | super::bloom::namespace_bit(facts.namespace()),
    }
}

#[derive(Default)]
pub(super) struct MatchCounters {
    pub(super) candidates: u64,
    pub(super) bloom_rejections: u64,
    pub(super) evaluations: u64,
    pub(super) matches: u64,
    /// The walks of the argument of a `:has()` that answered it for an anchor.
    pub(super) relative_walks: u64,
}

impl MatchCounters {
    pub(super) fn add(&mut self, other: &Self) {
        self.candidates += other.candidates;
        self.bloom_rejections += other.bloom_rejections;
        self.evaluations += other.evaluations;
        self.matches += other.matches;
        self.relative_walks += other.relative_walks;
    }
}

/// Which sheet segments supply a family of buckets. A group of shadow trees shares its own
/// segments. Whether it draws on the author's document sheets as well can differ per tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SheetSources {
    Document,
    Shadow {
        group: Option<ScopeGroupID>,
        non_author: bool,
    },
}

/// The sources of the family matched last. Elements in the same scope draw from the same
/// sheet segments for the entire pass.
#[derive(Default)]
struct FamilySources<'a> {
    key: Option<(TreeScopeID, Family, SheetSources)>,
    sources: SmallVec<[BucketSource<'a>; 4]>,
    key_bits: u64,
}

/// The entries reached by one element's dispatch keys that passed the subject and
/// ancestor filters. The index and projection stay fixed during a matcher's lifetime.
struct ReachedEntries<'a> {
    sheets: SheetSources,
    family: Family,
    facts: &'a ElementFacts,
    is_document_root: bool,
    /// Each entry and its source's index in FamilySources. The same family and sheets
    /// give the same sources in the same order, even after matching other trees.
    entries: SmallVec<[(BucketSlot<'a>, usize); 8]>,
    ancestors: Option<AncestorBits>,
}

impl ReachedEntries<'_> {
    fn applies(&self, sheets: SheetSources, reach: Reach<'_>, facts: &ElementFacts, is_document_root: bool) -> bool {
        // These are all the inputs to Projection::for_each_dispatch_key. The lists include
        // the tag, id, classes, attributes, directionality, custom states, part names
        // and the namespace used by the subject filter.
        self.family == reach.family
            && self.sheets == sheets
            && self.is_document_root == is_document_root
            && self.facts.lists_identity() == facts.lists_identity()
            && self.facts.states() == facts.states()
            && self.facts.heading_level() == facts.heading_level()
            // Equal ancestor bits give identical answers to every ancestor probe.
            && self.ancestors.as_ref() == reach.filter.map(AncestorFilter::bits)
    }
}

pub(super) struct Matcher<'a> {
    index: &'a RuleIndex,
    /// The buckets elements reach entries of `index` by: its own, or those of a part of it.
    buckets: &'a RuleIndex,
    family_sources: FamilySources<'a>,
    recent: Vec<ReachedEntries<'a>>,
    next_recent: usize,
    state: &'a RetainedState,
    evaluator: ProjectionEvaluator<'a>,
    projection: &'a Projection,
    /// The generation each entry was last offered in, one for each node, so an entry in several buckets an element
    /// reaches is evaluated once.
    offered: Vec<SmallGeneration>,
    offered_offset: usize,
    offered_generation: SmallGenerationCounter,
    /// The filter of the element asked for last, which its candidates ask for one after another.
    last_earlier_siblings: Option<(StyleNodeID, SiblingFilter)>,
    last_previous_sibling: Option<(StyleNodeID, u32)>,

    pub(super) statistics: MatchCounters,
}

impl<'a> Matcher<'a> {
    pub(super) fn new(index: &'a RuleIndex, state: &'a RetainedState) -> Self {
        Self::reaching(index, index, state)
    }

    /// A matcher of the entries of `index` that the buckets of `buckets` hold alone.
    pub(super) fn reaching(index: &'a RuleIndex, buckets: &'a RuleIndex, state: &'a RetainedState) -> Self {
        Self::reaching_from(index, buckets, state, 0)
    }

    /// Like [`Self::reaching`], when every entry in `buckets` has number `>= first_entry`.
    pub(super) fn reaching_from(
        index: &'a RuleIndex,
        buckets: &'a RuleIndex,
        state: &'a RetainedState,
        first_entry: usize,
    ) -> Self {
        let projection = &state.projection;
        let offered_offset = if buckets.user_agent_buckets().is_some() {
            0
        } else {
            first_entry.min(index.entries.len())
        };
        Self {
            index,
            buckets,
            family_sources: FamilySources::default(),
            recent: Vec::new(),
            next_recent: 0,
            state,
            // NB: A matcher lives for one pass, over which the projection holds still, so its
            //     evaluator keeps the sibling positions and positional answers it finds for the
            //     elements after: a long sibling list costs one walk, not one per element.
            evaluator: projection.evaluator().with_owned_match_workspace(),
            projection,
            offered: vec![SmallGeneration::NEVER; index.entries.len() - offered_offset],
            offered_offset,
            offered_generation: SmallGenerationCounter::new(),
            last_earlier_siblings: None,
            last_previous_sibling: None,

            statistics: MatchCounters::default(),
        }
    }

    /// What the matcher measured, with the walks its evaluator took.
    pub(super) fn counters(&self) -> MatchCounters {
        MatchCounters {
            relative_walks: self.evaluator.relative_walks(),
            ..self.statistics
        }
    }

    /// Append the element's matches to `out`, in index order.
    pub(super) fn match_element(
        &mut self,
        node: StyleNodeID,
        facts: &ElementFacts,
        filter: &AncestorFilter,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        let other_trees = self.is_reached_from_other_trees(node, facts);
        self.match_in(Family::Own, node, facts, filter, other_trees, out)
    }

    /// Append the element's matches among the entries that revalidate to `out`, in index order.
    pub(super) fn match_revalidation_entries(
        &mut self,
        node: StyleNodeID,
        facts: &ElementFacts,
        filter: &AncestorFilter,
        other_trees: bool,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        debug_assert_eq!(other_trees, self.is_reached_from_other_trees(node, facts));
        self.match_in(Family::OwnRevalidation, node, facts, filter, other_trees, out)
    }

    /// The filter of the keys of the earlier siblings of `node`. The traversal styles siblings one
    /// after another, so this mostly adds the keys of the sibling before to the filter of the element
    /// asked for last; an element that does not follow it has its earlier siblings gathered again, up
    /// to a bound past which the filter holds every key.
    fn earlier_siblings(&mut self, node: StyleNodeID) -> SiblingFilter {
        if let Some((last, filter)) = self.last_earlier_siblings
            && last == node
        {
            return filter;
        }
        let previous = self.projection.previous_element_sibling(node);
        let projection = self.projection;
        let add_keys = |filter: &mut SiblingFilter, sibling| {
            if let Some(row) = projection.row_of(sibling) {
                for key in super::ancestor_keys_of(row) {
                    filter.insert(key);
                }
            }
        };
        let filter = match self.last_earlier_siblings {
            Some((last, filter)) if previous == Some(last) => {
                let mut filter = filter;
                add_keys(&mut filter, last);
                filter
            }
            _ => {
                const MAX_GATHERED_SIBLINGS: usize = 32;
                let mut filter = SiblingFilter::default();
                let mut sibling = previous;
                for _ in 0..MAX_GATHERED_SIBLINGS {
                    let Some(current) = sibling else {
                        break;
                    };
                    add_keys(&mut filter, current);
                    sibling = self.projection.previous_element_sibling(current);
                }
                if sibling.is_some() {
                    filter.fill();
                }
                filter
            }
        };
        self.last_earlier_siblings = Some((node, filter));
        filter
    }

    /// One subject can reach several adjacent sibling selectors. Ask for the previous
    /// element's dispatch bits once for all of them. Missing facts cannot reject a match.
    fn previous_sibling_bits(&mut self, node: StyleNodeID) -> u32 {
        if let Some((last, bits)) = self.last_previous_sibling
            && node == last
        {
            return bits;
        }
        let bits = self.projection.previous_element_sibling(node).map_or(0, |previous| {
            self.projection.facts(previous).map_or(u32::MAX, |facts| {
                SiblingKey::previous_bits(element_bloom_of(
                    facts,
                    false,
                    self.state.document_matching().fold_ids_and_classes,
                ))
            })
        });
        self.last_previous_sibling = Some((node, bits));
        bits
    }

    fn rejected_by_siblings(&mut self, node: StyleNodeID, key: SiblingKey) -> bool {
        let read = match key {
            SiblingKey::Earlier(hash) if !self.earlier_siblings(node).might_contain(hash) => {
                StructuralRead::EarlierSiblings
            }
            SiblingKey::Previous(bits) if bits & !self.previous_sibling_bits(node) != 0 => {
                StructuralRead::PreviousSibling
            }
            _ => return false,
        };
        // Changing the preceding elements can make the selector match.
        self.projection
            .note_structural_read(TransactionFactSide::After, node, read);
        true
    }

    /// Whether `node`, with `facts`, matches the entry, outside the buckets and the ancestor filter.
    /// An entry whose rule does not decide in the element's own tree matches nothing.
    pub(super) fn matches_entry(&mut self, node: StyleNodeID, entry: u32) -> Result<bool, Incomplete> {
        // NB: The invalidation map of a segment goes on naming the entries that died for this index.
        let indexed = self.index.entries.view(entry as usize);
        if !indexed.live() {
            return Ok(false);
        }
        let scope = self.projection.tree_scope(node);
        let placement = self.index.entries.placement_of(indexed);
        let applies = self.index.group_of(scope) == Some(placement.group)
            || (placement.group == ScopeGroupID::DOCUMENT
                && (self.state.rules.scope_uses_document_sheets(scope)
                    || matches!(placement.origin, CascadeOrigin::UserAgent | CascadeOrigin::User)));
        if !applies {
            return Ok(false);
        }
        // An element is rejected on the keys of its earlier siblings as a candidate of the buckets is.
        let selector = self.index.entry_selector_of_view(entry, indexed);
        if !indexed.scoped()
            && let Some(key) = SiblingKey::required_left_of(selector.selector)
            && self.rejected_by_siblings(node, key)
        {
            return Ok(false);
        }
        self.enter_scope(scope, None);
        self.statistics.evaluations += 1;
        self.evaluator
            .matches_entry_selector(selector, node, self.state.document_matching())
    }

    /// The match of an unscoped entry of the own tree of `node`.
    pub(super) fn element_match(&self, node: StyleNodeID, entry: u32) -> ElementMatch {
        let indexed = self.index.entries.view(entry as usize);
        let scope = match self.index.entries.placement_of(indexed).group {
            ScopeGroupID::DOCUMENT => TreeScopeID::DOCUMENT,
            _ => self.projection.tree_scope(node),
        };
        ElementMatch {
            entry,
            rule: self.index.rule_of_view(indexed),
            specificity: indexed.specificity(),
            scope_proximity: u32::MAX,
            pseudo_kind: indexed.pseudo_kind(),
            context_depth: self.state.tree_scope_depth(scope),
            scope,
        }
    }

    /// Evaluate the rules of `scope` from here on, for a part exposed to `part_exposure` if any.
    fn enter_scope(&mut self, scope: TreeScopeID, part_exposure: Option<TreeScopeID>) {
        let shadow_root = match scope {
            TreeScopeID::DOCUMENT => None,
            _ => self.state.scope_root(scope),
        };
        self.evaluator.set_scope_shadow_root(shadow_root);
        self.evaluator.set_part_exposure_scope(part_exposure);
    }

    /// Whether the rules of trees other than the element's own can match it: it hosts a shadow
    /// tree, is slotted, or is a part exposed outside its tree.
    pub(super) fn is_reached_from_other_trees(&self, node: StyleNodeID, facts: &ElementFacts) -> bool {
        self.projection.is_reached_from_other_trees(node, facts)
    }

    /// Append the element's matches among the entries of the trees other than its own that reach
    /// it to `out`. Both matching and revalidation check `:host` rules of the element's shadow
    /// tree and `::slotted()` rules of the trees it is slotted into. Only matching also checks
    /// `::part()` rules of the trees it is exposed to.
    ///
    /// https://drafts.csswg.org/css-scoping-1/#shadow-cascading
    fn match_other_trees(
        &mut self,
        node: StyleNodeID,
        scope: TreeScopeID,
        facts: &ElementFacts,
        revalidation: bool,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        let state = self.state;
        let inner_scope = self
            .projection
            .shadow_root_of(node)
            .and_then(|shadow_root| state.scope_by_root.get(shadow_root))
            .filter(|&inner| inner != scope);
        let slotted_scopes: SmallVec<[TreeScopeID; 2]> = state.scopes_slotted_into(node).collect();
        if let Some(inner_scope) = inner_scope {
            let reach = Reach {
                scope: inner_scope,
                family: Family::Host,
                // The host's own shadow tree comes after every tree it is slotted into.
                scope_depth: Some(state.tree_scope_depth(scope) + slotted_scopes.len() as u32 + 1),
                filter: None,
                part_exposure: None,
            };
            self.match_family(reach, node, facts, out)?;
        }
        for &slotted_scope in &slotted_scopes {
            if slotted_scope == scope || Some(slotted_scope) == inner_scope {
                continue;
            }
            let reach = Reach {
                scope: slotted_scope,
                family: Family::Slotted,
                scope_depth: None,
                filter: None,
                part_exposure: None,
            };
            self.match_family(reach, node, facts, out)?;
        }
        if revalidation {
            return Ok(());
        }
        for part_scope in state
            .part_exposure_scopes(node)
            .filter(|&exposed| exposed != scope && Some(exposed) != inner_scope && !slotted_scopes.contains(&exposed))
        {
            let reach = Reach {
                scope: part_scope,
                family: Family::Part,
                scope_depth: None,
                filter: None,
                part_exposure: Some(part_scope),
            };
            self.match_family(reach, node, facts, out)?;
        }
        Ok(())
    }

    fn match_in(
        &mut self,
        family: Family,
        node: StyleNodeID,
        facts: &ElementFacts,
        filter: &AncestorFilter,
        other_trees: bool,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        let start = out.len();
        let scope = facts.tree_scope();
        debug_assert_eq!(scope, self.projection.tree_scope(node));
        let reach = Reach {
            scope,
            family,
            scope_depth: None,
            filter: Some(filter),
            part_exposure: None,
        };
        let mut result = self.match_family(reach, node, facts, out);
        if result.is_ok() && other_trees {
            result = self.match_other_trees(node, scope, facts, family == Family::OwnRevalidation, out);
        }
        if result.is_err() {
            out.truncate(start);
        }
        result?;
        let slice = &mut out[start..];
        // A strictly increasing run is already in index order and has no duplicates.
        if !slice.is_sorted_by(|left, right| left.entry < right.entry) {
            if other_trees {
                slice.sort_unstable_by_key(|matched| (matched.entry, matched.scope));
            } else {
                slice.sort_unstable_by_key(|matched| matched.entry);
            }
            // An entry of the document's sheets can reach an element from more than one tree. One of a
            // group of shadow trees decides from each tree of the group that reaches the element.
            let mut kept = start;
            for index in start..out.len() {
                if kept == start || (out[kept - 1].entry, out[kept - 1].scope) != (out[index].entry, out[index].scope) {
                    out[kept] = out[index];
                    kept += 1;
                }
            }
            out.truncate(kept);
        }
        Ok(())
    }

    fn gather_sources(&mut self, scope: TreeScopeID, family: Family) -> SheetSources {
        let index = self.buckets;
        let held = &mut self.family_sources;
        if let Some((previous_scope, previous_family, sheets)) = held.key
            && previous_scope == scope
            && previous_family == family
        {
            return sheets;
        }
        // https://drafts.csswg.org/css-scoping-1/#shadow-cascading
        // NB: A shadow tree decides with the document's user agent and user sheets, and with its
        //     author sheets as well where it is built from the document's styles. Those sheets
        //     do not name the host of such a tree.
        let sheets = match scope {
            TreeScopeID::DOCUMENT => SheetSources::Document,
            _ => SheetSources::Shadow {
                group: index.group_of(scope),
                non_author: family == Family::Host || !self.state.rules.scope_uses_document_sheets(scope),
            },
        };
        if let Some((_, previous_family, previous_sheets)) = held.key.replace((scope, family, sheets))
            && previous_family == family
            && previous_sheets == sheets
        {
            return sheets;
        }
        held.sources.clear();
        held.key_bits = 0;
        let mut add_source = |source: BucketSource<'a>| {
            let bits = source.buckets.family(family).key_bits();
            if bits != 0 {
                held.sources.push(source);
                held.key_bits |= bits;
            }
        };
        match sheets {
            SheetSources::Document => index
                .bucket_sources(ScopeGroupID::DOCUMENT, false)
                .for_each(&mut add_source),
            SheetSources::Shadow { group, non_author } => {
                if let Some(group) = group {
                    index.bucket_sources(group, false).for_each(&mut add_source);
                }
                index
                    .bucket_sources(ScopeGroupID::DOCUMENT, non_author)
                    .for_each(&mut add_source);
            }
        }
        if let Some(source) = index.user_agent_buckets() {
            add_source(source);
        }
        sheets
    }

    /// Append the element's matches among the entries of one bucket family of `scope` to `out`:
    /// those of the scope's own sheets, and of the document's sheets that decide in it.
    fn match_family(
        &mut self,
        mut reach: Reach<'_>,
        node: StyleNodeID,
        facts: &ElementFacts,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        let (scope, family) = (reach.scope, reach.family);
        let sheets = self.gather_sources(scope, family);
        let projection = self.projection;
        // Only elements with a parent have a sharing key and revalidate.
        let is_document_root = family != Family::OwnRevalidation && projection.parent(node).is_none();
        debug_assert_eq!(is_document_root, projection.parent(node).is_none());
        // OPTIMIZATION: The element already summarizes every key for_each_dispatch_key will visit.
        let reachable = self.family_sources.key_bits & facts.dispatch_bloom(is_document_root);
        if reachable == 0 {
            return Ok(());
        }
        // Skip preparing the matcher altogether if every bucket failed a
        // filter. For the others, still test siblings and selectors and record
        // the dependencies of matching this element in its own tree.
        let recent = self
            .recent
            .iter()
            .position(|held| held.applies(sheets, reach, facts, is_document_root));
        if recent.is_some_and(|i| self.recent[i].entries.is_empty()) {
            return Ok(());
        }
        self.enter_scope(scope, reach.part_exposure);
        // NB: A tag that is its own ASCII-lowercase form has no folding of its own.
        let lowercase_tag_namespace = facts.folded_tag().is_none().then(|| facts.namespace());
        let scope_group = self.index.group_of(scope);
        if let Some(i) = recent {
            for j in 0..self.recent[i].entries.len() {
                let (entry, source) = self.recent[i].entries[j];
                self.statistics.candidates += 1;
                self.evaluate_candidate(
                    entry,
                    self.family_sources.sources[source],
                    node,
                    &mut reach,
                    scope_group,
                    lowercase_tag_namespace,
                    out,
                )?;
            }
            return Ok(());
        }
        let missing_bloom = !element_bloom_of(
            facts,
            is_document_root,
            self.state.document_matching().fold_ids_and_classes,
        );
        // NB: An entry is offered once for each tree that reaches the element: the shadow trees of
        //     one group share their entries.
        if self.offered_generation.advance() == SmallGenerationAdvance::StartedOver {
            self.offered.fill(SmallGeneration::NEVER);
        }
        // NB: Each source is asked for the same keys, which are read from the element and hashed once.
        let mut probes: SmallVec<[(DispatchKey, KeyHash, u64); 16]> = SmallVec::new();
        projection.for_each_dispatch_key(facts, is_document_root, reachable, |key| {
            let bit = crate::css::style::index::dispatch_bloom_bit(key);
            if reachable & bit != 0 {
                probes.push((key, Buckets::hash_of(&key), bit));
            }
        });
        let mut reached = SmallVec::new();
        let mut fits = true;
        for i in 0..self.family_sources.sources.len() {
            let source = self.family_sources.sources[i];
            let buckets = source.buckets.family(family);
            let bucket_bits = buckets.key_bits();
            if bucket_bits & reachable == 0 {
                continue;
            }
            for (key, hash, bit) in &probes {
                if bucket_bits & *bit == 0 {
                    continue;
                }
                let Some(bucket) = buckets.get_hashed(key, *hash) else {
                    continue;
                };
                for bucket_entry in bucket {
                    if !self.can_offer(bucket_entry, source, reach.filter, missing_bloom) {
                        continue;
                    }
                    if reached.len() < reached.inline_size() {
                        reached.push((bucket_entry, i));
                    } else {
                        fits = false;
                    }
                    self.evaluate_candidate(
                        bucket_entry,
                        source,
                        node,
                        &mut reach,
                        scope_group,
                        lowercase_tag_namespace,
                        out,
                    )?;
                }
            }
        }
        // Bound both the number of elements and the storage for any one element.
        if fits && let Some(held) = projection.facts(node).filter(|held| std::ptr::eq(*held, facts)) {
            const CAPACITY: usize = 8;
            let selection = ReachedEntries {
                sheets,
                family,
                facts: held,
                is_document_root,
                entries: reached,
                ancestors: reach.filter.map(|filter| *filter.bits()),
            };
            if self.recent.len() < CAPACITY {
                self.recent.push(selection);
            } else {
                self.recent[self.next_recent] = selection;
                self.next_recent = (self.next_recent + 1) % CAPACITY;
            }
        }
        Ok(())
    }

    /// These checks give the same answer for all elements to which the selection applies.
    fn can_offer(
        &mut self,
        slot: BucketSlot<'_>,
        source: BucketSource<'_>,
        filter: Option<&AncestorFilter>,
        missing_bloom: u64,
    ) -> bool {
        self.statistics.candidates += 1;
        if slot.subject_bloom() & missing_bloom != 0
            || filter.is_some_and(|filter| !filter.might_contain_all(&slot.ancestor_hashes()))
        {
            self.statistics.bloom_rejections += 1;
            return false;
        }
        let entry = source.first + slot.entry();
        if source
            .binding_with_dead_entries()
            .is_some_and(|bound| bound.is_dead(entry))
        {
            return false;
        }
        if slot.in_other_buckets()
            && let Some(offered) = (entry as usize)
                .checked_sub(self.offered_offset)
                .and_then(|index| self.offered.get_mut(index))
        {
            let generation = self.offered_generation.current();
            if *offered == generation {
                return false;
            }
            *offered = generation;
        }
        true
    }

    /// The checks on a candidate that still depend on the element and its position in the tree.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_candidate(
        &mut self,
        bucket_entry: BucketSlot<'_>,
        source: BucketSource<'_>,
        node: StyleNodeID,
        reach: &mut Reach<'_>,
        scope_group: Option<ScopeGroupID>,
        lowercase_tag_namespace: Option<StyleAtomID>,
        out: &mut Vec<ElementMatch>,
    ) -> Result<(), Incomplete> {
        let scope = reach.scope;
        let entry = source.first + bucket_entry.entry();
        // An element of the entry's own tree is rejected on the keys of its earlier siblings as on those of its
        // ancestors.
        if reach.filter.is_some()
            && let Some(key) = bucket_entry.sibling_key()
            && self.rejected_by_siblings(node, key)
        {
            self.statistics.bloom_rejections += 1;
            return Ok(());
        }
        // NB: An entry its bucket's key proves matches without its selector being read, and
        //     matches unscoped.
        let scope_proximity = match bucket_entry.covered(lowercase_tag_namespace) {
            true => u32::MAX,
            false => {
                let selector = match bucket_entry.scoped() {
                    true => self.index.entry_selector(entry),
                    false => EntrySelector::unscoped(source.space.resolve(bucket_entry.selector())),
                };
                self.statistics.evaluations += 1;
                let matches = if bucket_entry.subject_covered(lowercase_tag_namespace.is_some()) {
                    self.evaluator
                        .matches_left_of_subject(selector, node, self.state.document_matching())?
                } else {
                    self.evaluator
                        .matches_entry_selector(selector, node, self.state.document_matching())?
                };
                if !matches {
                    return Ok(());
                }
                self.evaluator.scope_proximity_of_match(node)
            }
        };
        // NB: The entry is read once, in place from the segment holding it where the buckets are one's.
        let matched = source.matched(self.index, entry);
        let (group, rule) = (matched.group, matched.rule);
        // A document sheet the scope holds too decides from the scope.
        if scope_group != Some(group)
            && self
                .state
                .rules
                .attachment_in_scope(self.state.rules.rule_sheet(rule), scope)
                .is_some()
        {
            return Ok(());
        }
        self.statistics.matches += 1;
        out.push(ElementMatch {
            entry,
            rule,
            specificity: matched.specificity,
            scope_proximity,
            pseudo_kind: matched.pseudo_kind,
            context_depth: match group {
                ScopeGroupID::DOCUMENT => 0,
                _ => *reach
                    .scope_depth
                    .get_or_insert_with(|| self.state.tree_scope_depth(scope)),
            },
            scope: match group {
                ScopeGroupID::DOCUMENT => TreeScopeID::DOCUMENT,
                _ => scope,
            },
        });
        Ok(())
    }
}

impl crate::css::style::RetainedState {
    /// Every scope a `::part()` rule can address this element from, nearest host first.
    ///
    /// One per level of `exportparts` forwarding: the tree each forwarding host stands in holds
    /// rules that can name the element under the name that host exposed it by. Duplicates are
    /// dropped because two levels can stand in one tree.
    pub(in crate::css::style) fn part_exposure_scopes(
        &self,
        node: StyleNodeID,
    ) -> impl Iterator<Item = TreeScopeID> + '_ {
        let mut seen: Vec<TreeScopeID> = Vec::new();
        self.projection
            .part_hosts_of(node)
            .iter()
            .map(|&(_, host)| self.projection.tree_scope(host))
            .filter(move |scope| match seen.contains(scope) {
                true => false,
                false => {
                    seen.push(*scope);
                    true
                }
            })
    }
}
