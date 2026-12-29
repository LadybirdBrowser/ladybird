/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What an update of the rule index changed, and the elements those changes can restyle: the ones
//! that matched an entry that died or moved in the cascade order, and the ones that match an entry
//! that arrived.
//!
//! NB: An element is restyled only where it matches one of those rules, or matched one, rather than
//!     wherever the features of the rules a sheet change adds or removes reach in the tree scope.

use super::super::*;
use super::bloom::AncestorFilter;
use super::matching::{ElementMatch, Matcher};
use super::records::{MatchList, RetainedRecords};
use super::rules::{BoundSegment, RuleIndex, ScopeGroupID};
use crate::css::property_metadata::{
    FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, longhand_is_logical_alias, property_logical_group,
};
use crate::css::style_value::StyleValueData;
use smallvec::SmallVec;
use std::collections::hash_map::Entry;

/// A set of rule index entries, by their number.
#[derive(Default)]
pub(super) struct EntrySet {
    holds: Vec<bool>,
    first: usize,
}

impl EntrySet {
    pub(super) fn of(entries: impl Iterator<Item = u32> + Clone) -> Self {
        let Some(last) = entries.clone().max() else {
            return Self::default();
        };
        let first = entries.clone().min().unwrap() as usize;
        let mut holds = vec![false; last as usize - first + 1];
        for entry in entries {
            holds[entry as usize - first] = true;
        }
        Self { holds, first }
    }

    pub(super) fn contains(&self, entry: u32) -> bool {
        (entry as usize)
            .checked_sub(self.first)
            .is_some_and(|index| self.holds.get(index) == Some(&true))
    }

    /// Whether the set starts after every entry of `matched`, which is in index order.
    pub(super) fn starts_after(&self, matched: &[u32]) -> bool {
        matched.last().is_none_or(|&entry| (entry as usize) < self.first)
    }

    /// Whether the set holds any entry of `matched`, which is in index order.
    ///
    /// OPTIMIZATION: Rules that arrive are indexed last, so those a script or a media query keeps changing are at the
    ///               end. Only the entries from the first one of the set on are looked up.
    pub(super) fn contains_any(&self, matched: &[u32]) -> bool {
        debug_assert!(matched.is_sorted());
        matched
            .iter()
            .rev()
            .take_while(|&&entry| entry as usize >= self.first)
            .any(|&entry| self.contains(entry))
    }
}

/// The entries of the rule index an update changed.
#[derive(Default)]
pub(super) struct RuleIndexChanges {
    /// The entries that died or moved against another in the cascade order: an element that matched
    /// one is restyled.
    before: EntrySet,
    /// Whether `before` holds any entry.
    left_any: bool,
    /// The entries that arrived, in the buckets the index holds them in: an element that matches
    /// one now is restyled.
    arrived: RuleIndex,
    /// The entries that died, whose numbers a user agent index the document shares instead may
    /// give to other selectors.
    died: Vec<u32>,
    /// Whether the document shares another user agent index, whose entries the invalidation map
    /// takes in only as it is built again.
    pub(super) user_agent_moved: bool,
    /// How many entries arrived.
    pub(super) arrived_entries: usize,
    /// The first entry that arrived. Those after it arrived too, or pad a page of entries.
    pub(super) first_arrived_entry: Option<u32>,
    /// The tree scopes of the entries that changed, and those that moved to another group, in no
    /// order, each once.
    pub(super) scopes: Vec<TreeScopeID>,
    /// The shadow trees that stopped deciding with the entries of one group, or started deciding
    /// with those of another that was there before.
    regrouped: Vec<Regrouped>,
    /// Whether the entries that died declared what their rules declare now, and those that stayed
    /// stand as they stood, which lets what they decide be told from their rules.
    pub(super) conditions_moved_alone: bool,
    /// The segments the update let go of, which alone still tell what their entries were.
    pub(super) let_go: Vec<BoundSegment>,
}

/// What the changes of the rule index do to an element they reach.
pub(super) enum Restyled {
    /// It is restyled, and has to be matched anew.
    Anew,
    /// It is restyled, and matches these of the entries that arrived, which with what left its
    /// matches are all that moved of them.
    Arrived(SmallVec<[u32; 4]>),
    /// It keeps its style, and matches these now.
    Kept(MatchList),
}

/// One thread's walk over elements for what the changes of the rule index do to them.
struct RestyleWalk<'a> {
    changes: &'a RuleIndexChanges,
    state: &'a RetainedState,
    index: &'a RuleIndex,
    records: &'a RetainedRecords,
    matcher: Matcher<'a>,
    ancestors: super::bloom::AncestorPath,
    matches: Vec<ElementMatch>,
    /// NB: Match lists are interned, and a run of alike elements holds one of them.
    last_list: Option<(&'a MatchList, bool)>,
    keeps_styles: bool,
    /// NB: Elements alike hold lists alike, and what arrives for them is alike too.
    kept_lists: KeptLists<'a>,
    reaching_bits: u64,
}

impl<'a> RestyleWalk<'a> {
    fn new(
        changes: &'a RuleIndexChanges,
        state: &'a RetainedState,
        index: &'a RuleIndex,
        records: &'a RetainedRecords,
    ) -> Self {
        Self {
            changes,
            state,
            index,
            records,
            matcher: Matcher::reaching_from(
                index,
                &changes.arrived,
                state,
                changes.first_arrived_entry.unwrap_or(0) as usize,
            ),
            ancestors: super::bloom::AncestorPath::new(),
            matches: Vec::new(),
            last_list: None,
            // NB: Entries numbered anew leave no list of them to keep.
            keeps_styles: changes.conditions_moved_alone && !index.wants_compaction(),
            kept_lists: HashMap::default(),
            // NB: An element sharing no bit with these reaches no bucket of the entries that
            //     arrived, and so matches none of them. Elements compare to selectors folded where
            //     ids and classes do, which the bits are not.
            reaching_bits: match state.document_matching().fold_ids_and_classes {
                true => u64::MAX,
                false => changes.arrived.bucket_key_bits(),
            },
        }
    }

    fn walk(&mut self, elements: &[StyleNodeID]) -> Vec<(StyleNodeID, Restyled)> {
        elements
            .iter()
            .filter_map(|&node| Some((node, self.restyle_of(node)?)))
            .collect()
    }

    /// Whether the element `node`, which matched the entries `matched`, matched an entry that left
    /// or matches one that arrived.
    fn moves_element(&mut self, node: StyleNodeID, matched: &[u32]) -> bool {
        let changes = self.changes;
        let Some(facts) = self.state.projection.facts(node) else {
            return true;
        };
        if changes.left_any && changes.before.contains_any(matched) {
            return true;
        }
        if changes.arrived_entries == 0 || facts.dispatch_bloom(true) & self.reaching_bits == 0 {
            return false;
        }
        self.ancestors
            .enter_parent(&self.state.projection, self.state.projection.parent(node));
        self.matches.clear();
        let matching = self
            .matcher
            .match_element(node, facts, &self.ancestors.filter, &mut self.matches);
        matching.is_err() || !self.matches.is_empty()
    }

    fn restyle_of(&mut self, node: StyleNodeID) -> Option<Restyled> {
        let changes = self.changes;
        let facts = self.state.projection.facts(node)?;
        // An element holding no record is under one that is not displayed, or arrived and is
        // styled for it.
        self.records.get(node)?;
        let held = self.records.matches_of(node);
        let mut matched_one = false;
        if changes.left_any {
            matched_one = match (held, self.last_list) {
                (Some(matched), Some((list, answer))) if std::sync::Arc::ptr_eq(matched, list) => answer,
                (Some(matched), _) => {
                    let answer = changes.before.contains_any(matched);
                    self.last_list = Some((matched, answer));
                    answer
                }
                (None, _) => return Some(Restyled::Anew),
            };
        }
        self.matches.clear();
        if changes.arrived_entries > 0 && facts.dispatch_bloom(true) & self.reaching_bits != 0 {
            self.ancestors
                .enter_parent(&self.state.projection, self.state.projection.parent(node));
            // NB: An element whose match is not known is restyled, which finds out.
            if self
                .matcher
                .match_element(node, facts, &self.ancestors.filter, &mut self.matches)
                .is_err()
            {
                return Some(Restyled::Anew);
            }
        }
        if !matched_one && self.matches.is_empty() {
            return None;
        }
        let arrived: SmallVec<[u32; 4]> = self.matches.iter().map(|arrived| arrived.entry).collect();
        if let Some(matched) = held.filter(|_| self.keeps_styles) {
            let matched: &'a [u32] = matched;
            let list = match self.kept_lists.entry((matched, arrived.clone())) {
                Entry::Occupied(found) => found.into_mut(),
                Entry::Vacant(vacant) => {
                    let list = changes.matches_keeping_style(self.state, self.index, matched, &vacant.key().1);
                    vacant.insert(list)
                }
            };
            if let Some(list) = list {
                return Some(Restyled::Kept(list.clone()));
            }
        }
        Some(Restyled::Arrived(arrived))
    }
}

/// The list an element holding one list comes to hold as the given entries arrive, if it keeps its style.
type KeptLists<'a> = HashMap<(&'a [u32], SmallVec<[u32; 4]>), Option<MatchList>>;

/// A shadow tree whose sheets or layers moved, which decides with the entries of another group of
/// trees: the elements that matched an entry of the group it left, or that match one of the
/// group it joined, are restyled.
pub(super) struct Regrouped {
    pub(super) scope: TreeScopeID,
    pub(super) left: Option<ScopeGroupID>,
    /// The group it joined, where it held entries before; the entries of a new one arrived.
    pub(super) joined: Option<ScopeGroupID>,
}

/// An entry an update kept, with the ranks it held before it.
pub(super) struct StayedEntry {
    id: u32,
    ranks: Ranks,
}

impl StayedEntry {
    pub(super) fn of(id: u32, entries: &super::rules::IndexEntries) -> Self {
        Self {
            id,
            ranks: Ranks::of(entries, id),
        }
    }
}

/// Where an entry's layer, sheet and rule stand.
#[derive(Clone, Copy)]
struct Ranks {
    layer: u64,
    sheet: u64,
    rule: u64,
}

impl Ranks {
    fn of(entries: &super::rules::IndexEntries, id: u32) -> Self {
        Self::of_view(entries, entries.view(id as usize))
    }

    fn of_view(entries: &super::rules::IndexEntries, view: super::rules::EntryView<'_>) -> Self {
        let placement = entries.placement_of(view);
        Self {
            layer: placement.layer_rank,
            sheet: placement.sheet_rank,
            rule: view.rule_rank(),
        }
    }
}

/// Note in `moved` the entries of `stayed` that moved against another of them in the cascade
/// order, where `entries` holds the ranks they hold now.
pub(super) fn note_moved(entries: &super::rules::IndexEntries, stayed: &[StayedEntry], moved: &mut Vec<u32>) {
    // The entries that stayed decide against one another as they did where they keep their
    // order, for declarations of either importance: of those that do not, as few as can be
    // are taken to have moved.
    for important in [false, true] {
        let mut order: Vec<&StayedEntry> = stayed
            .iter()
            .filter(|stayed| !important || entries.entry(stayed.id as usize).declares_important())
            .collect();
        let view = |stayed: &StayedEntry| entries.view(stayed.id as usize);
        let now = |stayed: &StayedEntry| cascade_key(entries, view(stayed), Ranks::of(entries, stayed.id), important);
        let before = |stayed: &StayedEntry| cascade_key(entries, view(stayed), stayed.ranks, important);
        order.sort_unstable_by_key(|stayed| (now(stayed), before(stayed)));
        let keys: Vec<_> = order.iter().map(|stayed| before(stayed)).collect();
        let kept = longest_ordered_run(&keys);
        for (position, stayed) in order.iter().enumerate() {
            // NB: An entry that moved matches the elements it matched.
            if !kept[position] {
                moved.push(stayed.id);
            }
        }
    }
}

impl RuleIndexChanges {
    /// The changes of an update of `index` that killed `died`, moved `moved` and added `added`.
    pub(super) fn new(
        index: &RuleIndex,
        died: Vec<u32>,
        moved: &[u32],
        added: &[u32],
        user_agent_moved: bool,
        regrouped: Vec<Regrouped>,
        conditions_moved_alone: bool,
    ) -> Self {
        let mut scopes: Vec<TreeScopeID> = Vec::new();
        let mut groups: Vec<ScopeGroupID> = Vec::new();
        for &id in died.iter().chain(moved).chain(added) {
            // NB: A user agent entry that died may have no entry of its number any more.
            let group = index
                .entries
                .get(id as usize)
                .map_or(ScopeGroupID::DOCUMENT, |_| index.entries.placement(id as usize).group);
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        // NB: The trees of a group that died moved to other groups, as `regrouped` says.
        for scope in groups
            .iter()
            .flat_map(|&group| index.scopes_of(group).iter().copied())
            .chain(regrouped.iter().map(|regrouped| regrouped.scope))
        {
            if !scopes.contains(&scope) {
                scopes.push(scope);
            }
        }
        Self {
            left_any: !died.is_empty() || !moved.is_empty(),
            before: EntrySet::of(died.iter().chain(moved).copied()),
            arrived: match added.is_empty() {
                true => RuleIndex::default(),
                false => index.buckets_of(added),
            },
            died,
            user_agent_moved,
            arrived_entries: added.len(),
            first_arrived_entry: added.iter().copied().min(),
            scopes,
            regrouped,
            conditions_moved_alone,
            let_go: Vec::new(),
        }
    }

    /// Each entry as itself where it lives and did not die in this update, and none otherwise:
    /// the number of a user agent entry that died may stand for another selector now.
    pub(super) fn numbering(&self, index: &RuleIndex) -> Vec<Option<u32>> {
        let mut numbering = index.live_numbering();
        for &id in &self.died {
            numbering[id as usize] = None;
        }
        numbering
    }

    /// Whether any entry died.
    pub(super) fn any_died(&self) -> bool {
        !self.died.is_empty()
    }

    /// Whether `entry` died or moved against another in the cascade order.
    pub(super) fn entry_left(&self, entry: u32) -> bool {
        self.before.contains(entry)
    }

    /// The entries that died.
    pub(super) fn died(&self) -> &[u32] {
        &self.died
    }

    /// Whether no entry changed.
    pub(super) fn is_empty(&self) -> bool {
        self.scopes.is_empty()
    }

    /// What tells whether the changes reach an element no walk of the records finds, by what it matched.
    pub(super) fn moves_element<'a>(
        &'a self,
        state: &'a RetainedState,
        index: &'a RuleIndex,
        records: &'a RetainedRecords,
    ) -> impl FnMut(StyleNodeID, &[u32]) -> bool + 'a {
        let mut walk = RestyleWalk::new(self, state, index, records);
        move |node, matched| walk.moves_element(node, matched)
    }

    /// Visit each element under `roots` in the flat tree that the changes restyle, or that takes new
    /// matches alone, where `records` holds what the elements matched against the index before and
    /// `index` is the updated one, in tree order.
    ///
    /// NB: No other entry's answer depends on the sheets: its selector and `@scope` levels are
    ///     its own. What an entry that died matched leaves the element's matches as it is renumbered.
    pub(super) fn for_each_restyled(
        &self,
        state: &RetainedState,
        index: &RuleIndex,
        records: &RetainedRecords,
        roots: &[StyleNodeID],
        pool: Option<&rayon::ThreadPool>,
        mut visit: impl FnMut(StyleNodeID, Restyled),
    ) {
        // The roots cover the affected scopes with retained styles to check, including
        // regrouped trees. The style traversal itself handles any already rematching in full.
        if roots.is_empty() {
            return;
        }
        if self.arrived_entries == 0 && self.regrouped.is_empty() {
            if !self.left_any {
                return;
            }
            let keeps_styles = self.conditions_moved_alone && !index.wants_compaction();
            // NB: Match lists are interned, so elements sharing a MatchList pointer have identical
            //     left/kept outcomes when no new entries arrived.
            enum LeftOutcome {
                Unchanged,
                Restyle,
                Kept(MatchList),
            }
            let mut by_list: HashMap<usize, LeftOutcome> = HashMap::default();
            let mut interned: HashSet<MatchList> = HashSet::default();
            let mut intern = |matches: MatchList| match interned.get(&matches) {
                Some(held) => held.clone(),
                None => {
                    interned.insert(matches.clone());
                    matches
                }
            };
            for &root in roots {
                for node in state.projection.style_preorder(root) {
                    if records.get(node).is_none() {
                        continue;
                    }
                    let Some(matched) = records.matches_of(node) else {
                        visit(node, Restyled::Anew);
                        continue;
                    };
                    let key = std::sync::Arc::as_ptr(matched) as *const () as usize;
                    let outcome = by_list.entry(key).or_insert_with(|| {
                        if !self.before.contains_any(matched) {
                            return LeftOutcome::Unchanged;
                        }
                        if keeps_styles && let Some(kept) = self.matches_keeping_style(state, index, matched, &[]) {
                            return LeftOutcome::Kept(intern(kept));
                        }
                        LeftOutcome::Restyle
                    });
                    match outcome {
                        LeftOutcome::Unchanged => {}
                        LeftOutcome::Restyle => visit(node, Restyled::Arrived(SmallVec::new())),
                        LeftOutcome::Kept(kept) => visit(node, Restyled::Kept(kept.clone())),
                    }
                }
            }
            return;
        }
        const ELEMENTS_PER_TASK: usize = 128;
        let elements: Vec<StyleNodeID> = roots
            .iter()
            .flat_map(|&root| state.projection.style_preorder(root))
            .collect();
        let walk = || RestyleWalk::new(self, state, index, records);
        let found: Vec<Vec<(StyleNodeID, Restyled)>> = match pool {
            Some(pool) if elements.len() > ELEMENTS_PER_TASK => {
                use rayon::prelude::*;
                pool.install(|| {
                    elements
                        .par_chunks(ELEMENTS_PER_TASK)
                        .map_init(walk, |walk, elements| walk.walk(elements))
                        .collect()
                })
            }
            _ => vec![walk().walk(&elements)],
        };
        // NB: Each walk finds its own lists, which elements alike hold one of across them.
        let mut interned: HashSet<MatchList> = HashSet::default();
        let mut intern = |matches: MatchList| match interned.get(&matches) {
            Some(held) => held.clone(),
            None => {
                interned.insert(matches.clone());
                matches
            }
        };
        for (node, restyled) in found.into_iter().flatten() {
            visit(
                node,
                match restyled {
                    Restyled::Kept(matches) => Restyled::Kept(intern(matches)),
                    restyled => restyled,
                },
            );
        }
        let mut filter = AncestorFilter::new();
        filter.fill();
        let mut joined_buckets = HashMap::default();
        for regrouped in &self.regrouped {
            Self::for_each_regrouped(
                regrouped,
                state,
                index,
                records,
                &filter,
                &mut joined_buckets,
                &mut |node| {
                    visit(node, Restyled::Anew);
                },
            );
        }
    }

    /// The entries an element holding the record of `matched` matches, where those that died left
    /// it and `arrived` joined it, if its style stays as it is for all of them.
    fn matches_keeping_style(
        &self,
        state: &RetainedState,
        index: &RuleIndex,
        matched: &[u32],
        arrived: &[u32],
    ) -> Option<MatchList> {
        let stayed: SmallVec<[u32; 16]> = matched
            .iter()
            .copied()
            .filter(|&entry| !self.before.contains(entry))
            .collect();
        let left = matched.iter().copied().filter(|&entry| self.before.contains(entry));
        if !all_lose_every_longhand(state, index, &self.let_go, left.chain(arrived.iter().copied()), &stayed) {
            return None;
        }
        let mut now: Vec<u32> = stayed.iter().chain(arrived).copied().collect();
        now.sort_unstable();
        now.dedup();
        Some(std::sync::Arc::new(now.into_boxed_slice()))
    }

    /// Visit each element the shadow tree of `regrouped` reaches whose matches can have moved with
    /// the group its entries are of: one that matched an entry of the group it left, or that
    /// matches one of the group it joined.
    fn for_each_regrouped(
        regrouped: &Regrouped,
        state: &RetainedState,
        index: &RuleIndex,
        records: &RetainedRecords,
        filter: &AncestorFilter,
        joined_buckets: &mut HashMap<ScopeGroupID, RuleIndex>,
        visit: &mut impl FnMut(StyleNodeID),
    ) {
        let tree = &state.projection;
        // NB: A tree with no root, or a root with no host, holds no element the flat tree reaches.
        let Some(host) = state
            .scope_root(regrouped.scope)
            .and_then(|root| tree.host_of(root))
            .filter(|&host| tree.is_live(host))
        else {
            return;
        };
        // The elements of the tree that hold a record, with whether each matched an entry of the group the tree left.
        // NB: A tree that just arrived holds none, and many trees arriving at once join one group: the buckets of a
        //     group are made once, and only where an element is there to match against them.
        let held: Vec<(StyleNodeID, bool)> = tree
            .style_preorder(host)
            .filter(|&node| tree.facts(node).is_some() && records.get(node).is_some())
            .map(|node| {
                let left_one = regrouped.left.is_some_and(|left| {
                    records.matches_of(node).is_none_or(|matched| {
                        matched.iter().any(|&entry| {
                            index
                                .entries
                                .get(entry as usize)
                                .is_none_or(|_| index.entries.placement(entry as usize).group == left)
                        })
                    })
                });
                (node, left_one)
            })
            .collect();
        let joined = match held.iter().all(|&(_, left_one)| left_one) {
            true => None,
            false => regrouped.joined.map(|group| {
                &*joined_buckets
                    .entry(group)
                    .or_insert_with(|| index.buckets_of(&index.live_entries_of(group)))
            }),
        };
        let mut matcher = joined.map(|joined| Matcher::reaching(index, joined, state));
        let mut matches = Vec::new();
        for (node, left_one) in held {
            if left_one {
                visit(node);
                continue;
            }
            let (Some(matcher), Some(facts)) = (matcher.as_mut(), tree.facts(node)) else {
                continue;
            };
            matches.clear();
            if matcher
                .match_element(node, facts, filter, &mut matches)
                .map_or(true, |()| !matches.is_empty())
            {
                visit(node);
            }
        }
    }
}

/// How many matches and declarations a check of what moved of an element's matches reads at most. Past
/// that the check costs more than the cascade it would save, and the element is restyled.
const MOST_READ_FOR_KEEPING_A_STYLE: usize = 1 << 14;

/// Whether an element matching the entries of `stayed` cascades alike with `moved` and without them, as
/// [`loses_every_longhand`] says of each, as far as is worth reading to tell. The update of the rule
/// index let go of the segments `let_go`, if any.
pub(super) fn all_lose_every_longhand(
    state: &RetainedState,
    index: &RuleIndex,
    let_go: &[BoundSegment],
    moved: impl IntoIterator<Item = u32>,
    stayed: &[u32],
) -> bool {
    let mut reads_left = MOST_READ_FOR_KEEPING_A_STYLE;
    moved
        .into_iter()
        .all(|entry| loses_every_longhand(state, index, let_go, entry, stayed, &mut reads_left))
}

/// Whether an element matching the entries of `stayed` cascades alike with `entry` and without it:
/// each longhand it declares goes to an entry of `stayed` above it, and it declares nothing else.
/// Answers no once it has read all of `reads_left`.
///
/// NB: A `revert` or `revert-layer` that rolls back past the entry above, as declared or substituted,
///     rolls back past this one in the layer they share too, which then decides nothing either.
fn loses_every_longhand(
    state: &RetainedState,
    index: &RuleIndex,
    let_go: &[BoundSegment],
    entry: u32,
    stayed: &[u32],
    reads_left: &mut usize,
) -> bool {
    let entries = &index.entries;
    let Some(view) = entries.try_view_before(let_go, entry as usize) else {
        return false;
    };
    // NB: The entries that apply under container conditions leave what they read in the record, and
    //     may not apply. Those of a pseudo-element decide for it alone.
    let holds_by_its_rule =
        |view: super::rules::EntryView<'_>| !view.pseudo_element() && !view.scoped() && !view.gated();
    let placement = entries.placement_of(view);
    if !holds_by_its_rule(view)
        || view.declares_custom_properties()
        || view.declares_important()
        || placement.group != ScopeGroupID::DOCUMENT
    {
        return false;
    }
    let rule = index.rule_of_view(view);
    let declared = state.rules.declared_properties_of(rule);
    if declared.is_empty()
        || !declared.iter().all(|declaration| {
            (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&declaration.property())
        })
    {
        return false;
    }
    // NB: Entries of one group, origin and layer cascade by these alone.
    let order = |placement: &super::rules::EntryPlacement, view: super::rules::EntryView<'_>| {
        (view.specificity(), placement.sheet_rank, view.rule_rank())
    };
    let own_order = order(placement, view);
    // OPTIMIZATION: Most entries that lose do so to one of the first above them, so stop as soon as each
    //               longhand is taken rather than find everything above `entry` first.
    // NB: Another entry of the same rule may stay. Above `entry`, it counts as those of other rules do. Below it,
    //     the rule still loses each longhand to the same entries without `entry`.
    let mut kept: SmallVec<[u16; 8]> = declared.iter().map(|declaration| declaration.property()).collect();
    for &other in stayed.iter().rev() {
        if *reads_left == 0 {
            return false;
        }
        *reads_left -= 1;
        let other_view = entries.view(other as usize);
        let other_placement = entries.placement_of(other_view);
        if !holds_by_its_rule(other_view)
            || other_placement.group != placement.group
            || other_placement.origin != placement.origin
            || other_placement.layer_rank != placement.layer_rank
            || order(other_placement, other_view) <= own_order
        {
            continue;
        }
        let above_rule = index.rule_of_view(other_view);
        let above = state.rules.declared_properties_of(above_rule);
        *reads_left = reads_left.saturating_sub(above.len() * kept.len());
        kept.retain(|property| !takes_longhand(state, above_rule, above, *property));
        if kept.is_empty() {
            return true;
        }
    }
    false
}

/// Whether the longhand `property` goes to `rule`, which declares `declared`, or to what is above it.
fn takes_longhand(state: &RetainedState, rule: RuleID, declared: &[DeclarationEntry], property: u16) -> bool {
    // NB: Of a logical property and its physical counterpart, a rule decides both with the later one. Which of its
    //     group is the counterpart depends on the writing mode, so take each of the other kind for it.
    let may_decide = |other: u16| {
        other == property
            || (property_logical_group(property).is_some()
                && property_logical_group(property) == property_logical_group(other)
                && longhand_is_logical_alias(property) != longhand_is_logical_alias(other))
    };
    // `revert-rule` leaves the longhand to the next rule below, and a value may become it once substituted.
    let may_revert_rule = |index: usize, declaration: &DeclarationEntry| match declaration.operator() {
        CascadeOperator::RevertRule => true,
        CascadeOperator::Declared => matches!(
            state.rules.declarations_of(rule).written(index).data(),
            StyleValueData::Unresolved(_) | StyleValueData::PendingSubstitution { .. }
        ),
        _ => false,
    };
    declared
        .iter()
        .any(|declaration| declaration.property() == property && !declaration.important())
        && !declared
            .iter()
            .enumerate()
            .any(|(index, declaration)| may_decide(declaration.property()) && may_revert_rule(index, declaration))
}

/// Where the declarations of `entry` of the given importance stand in the cascade order against
/// those of the other entries of its tree scope. Entries of different scopes reach an element
/// from different encapsulation contexts, which the tree orders, or from different origins.
fn cascade_key(
    entries: &super::rules::IndexEntries,
    entry: super::rules::EntryView<'_>,
    ranks: Ranks,
    important: bool,
) -> (ScopeGroupID, CascadePriority) {
    let placement = entries.placement_of(entry);
    (
        placement.group,
        CascadePriority::new(PriorityInputs {
            origin: placement.origin,
            important,
            context_depth: 0,
            element_attachment: ElementAttachment::Rule,
            layer_rank: ranks.layer,
            specificity: entry.specificity(),
            scope_proximity: u32::MAX,
            sheet_rank: ranks.sheet,
            rule_rank: ranks.rule,
        }),
    )
}

/// Whether each element of `keys` is in a longest run of them that never decreases.
fn longest_ordered_run<T: Ord>(keys: &[T]) -> Vec<bool> {
    // The index of the element ending the least-keyed run of each length, and the element before
    // each one in its run.
    let mut ends: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = Vec::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        let length = ends.partition_point(|&end| keys[end] <= *key);
        previous.push(length.checked_sub(1).map(|shorter| ends[shorter]));
        match ends.get_mut(length) {
            Some(end) => *end = index,
            None => ends.push(index),
        }
    }
    let mut kept = vec![false; keys.len()];
    for index in std::iter::successors(ends.last().copied(), |&index| previous[index]) {
        kept[index] = true;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_entries_only_allocate_their_span() {
        let entries = EntrySet::of([10002, 10000, 10002].into_iter());
        assert_eq!(entries.holds.len(), 3);
        assert!(entries.contains(10000) && entries.contains(10002));
        assert!(!entries.contains(9999) && !entries.contains(10001) && !entries.contains(10003));
    }

    #[test]
    fn the_longest_ordered_run_keeps_the_most_elements_in_order() {
        assert_eq!(longest_ordered_run::<u32>(&[]), Vec::<bool>::new());
        assert_eq!(longest_ordered_run(&[1, 2, 3]), [true, true, true]);
        assert_eq!(longest_ordered_run(&[2, 1]).iter().filter(|&&kept| kept).count(), 1);
        assert_eq!(longest_ordered_run(&[1, 5, 2, 3, 4]), [true, false, true, true, true]);
        assert_eq!(longest_ordered_run(&[1, 1, 2]), [true, true, true]);
    }
}
