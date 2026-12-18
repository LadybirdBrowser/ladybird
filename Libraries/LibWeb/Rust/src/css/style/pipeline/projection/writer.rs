/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The host's side of the projection: the rows, which the host writes as its DOM changes and nothing else writes, and
//! the catalogs that spell their atoms. At each barrier the host publishes them to the render owner's [`Projection`]:
//! a generation of the rows that shares every chunk the host does not write again (the copy-on-write spine of a
//! [`CowColumn`]), with the elements written since the last barrier. The render owner reads only what was published,
//! so the host's writes beside a transaction in flight stay out of it without a copy.
//!
//! An element that left the tree is retired and forgotten here as its departure is published: the generations
//! published before keep its facts, which is where the render owner reads what a departed element carried.

use super::super::super::index::AttributeFact;
use super::super::super::index::AttributeNameForms;
use super::super::super::index::StyleAtomID;
use super::super::super::input_types::StateFact;
use super::super::super::input_types::TreeRelations;
use super::super::super::instrumentation::Counter;
use super::super::super::instrumentation::Counters;
use super::super::super::tree::StyleNodeID;

use super::super::super::element_declarations::{
    InlineDeclarationColumn, InlineDeclarationSnapshot, InlineDeclarations,
};
use super::super::super::element_host_facts::HostFactSet;
use super::super::super::element_host_facts::HostFactSetID;
use super::super::super::element_host_facts::HostFactSets;
use super::ArrivalFacts;
use super::Catalogs;
use super::ElementFacts;
use super::Links;
use super::ROWS_PER_CHUNK;
use super::Row;
use super::ShadowColumn;
use super::ShadowLinks;
use super::ShadowSnapshot;
use super::SharedList;
use super::fact_lists::FactLists;
use super::fact_lists::RecentFactLists;
use super::fact_lists::{EditedList, FactListsEdit};
use super::relations_of;
use super::subtree_keys_of;
use crate::cow_column::ColumnSnapshot;
use crate::cow_column::CowColumn;
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use smallvec::SmallVec;
use std::sync::Arc;

/// The counters a host's writes count, which a publication carries to the render owner's.
const WRITE_COUNTERS: [Counter; 8] = [
    Counter::RawMutationRecords,
    Counter::TreeDeltas,
    Counter::LocalFeatureDeltas,
    Counter::StateDeltas,
    Counter::ArrivingNodeFactsFolded,
    Counter::TreeDepartureDeltas,
    Counter::SlotAssignedNodeListsPublished,
    Counter::LanguageTextsPublished,
];

/// The rows of a document's elements as its host writes them.
#[derive(Clone, Default)]
pub(in crate::css::style) struct ProjectionWriter {
    rows: CowColumn<Row, ROWS_PER_CHUNK>,
    /// The elements' shadow relations, made only as far as the last element that held any.
    shadows: ShadowColumn,
    /// The elements' inline declarations.
    inline_declarations: InlineDeclarationColumn,
    /// The elements whose inline declarations were written since the last publication, which the rows written do
    /// not list: what a transaction takes of them the host says beside its rows.
    inline_declarations_written: Vec<StyleNodeID>,
    /// The rows as the host last published them.
    published: ColumnSnapshot<Row, ROWS_PER_CHUNK>,
    /// One past the greatest element slot written.
    slot_count: usize,
    catalogs: Catalogs,
    /// The distinct sets of host facts the rows name.
    host_fact_sets: Arc<HostFactSets>,
    recent_lists: RecentFactLists,
    /// A slotted text node's slot. Text nodes have no rows, and a slotted one is rare.
    text_assigned_slots: crate::cow_map::CowMap<StyleNodeID, StyleNodeID>,
    /// The elements the host wrote since the last publication.
    written: PendingWrites,
    /// Whether the catalogs or the slots of text nodes were written since the last publication, which no row says.
    catalogs_written: bool,
    /// Whether the host facts of an element were written since the last publication, which the rows written do not
    /// list: no transaction takes them.
    host_facts_written: bool,
    /// The elements the host took out of the tree since the last publication.
    departures: Vec<StyleNodeID>,
    /// What the writes since the last publication counted.
    pub(in crate::css::style) counters: Counters,
}

/// Which rows to send at the next publication, each list in order of first write. The writer
/// never shares the membership bits with a reader. Keep the three bits per element together
/// so that a write to an element's relations can record the change to its links at the same time.
#[derive(Default)]
struct PendingWrites {
    nodes: Vec<StyleNodeID>,
    links: Vec<StyleNodeID>,
    /// Changes to the element's own relations, beyond just a change to its first element child.
    relations: Vec<StyleNodeID>,
    words: Vec<WriteBits>,
}

#[derive(Clone, Copy, Default)]
struct WriteBits {
    nodes: u64,
    links: u64,
    relations: u64,
}

impl Clone for PendingWrites {
    fn clone(&self) -> Self {
        // After publication the words are only scratch space. A fork of a settled document
        // can start with empty lists without copying a document-sized array of zeroes.
        if self.nodes.is_empty() && self.links.is_empty() {
            return Self::default();
        }
        Self {
            nodes: self.nodes.clone(),
            links: self.links.clone(),
            relations: self.relations.clone(),
            words: self.words.clone(),
        }
    }
}

impl PendingWrites {
    fn bits(&mut self, slot: usize) -> (&mut WriteBits, u64) {
        let word = slot / 64;
        if word >= self.words.len() {
            self.words.resize(word + 1, WriteBits::default());
        }
        (&mut self.words[word], 1_u64 << (slot % 64))
    }

    fn note_row(&mut self, node: StyleNodeID, slot: usize) {
        let (bits, bit) = self.bits(slot);
        if bits.nodes & bit == 0 {
            bits.nodes |= bit;
            self.nodes.push(node);
        }
    }

    fn note_links(&mut self, node: StyleNodeID, own_relations: bool) {
        let (bits, bit) = self.bits(node.element_slot());
        let new_links = bits.links & bit == 0;
        let new_relations = own_relations && bits.relations & bit == 0;
        bits.links |= bit;
        if new_relations {
            bits.relations |= bit;
            self.relations.push(node);
        }
        if new_links {
            self.links.push(node);
        }
    }

    fn contains_relations(&self, slot: usize) -> bool {
        self.words
            .get(slot / 64)
            .is_some_and(|bits| bits.relations & (1_u64 << (slot % 64)) != 0)
    }

    /// Clear a sparse set of writes without going over the entire document.
    fn clear_bits(&mut self) {
        if self.words.len() <= self.nodes.len() + self.links.len() {
            self.words.fill(WriteBits::default());
        } else {
            for node in self.nodes.iter().chain(&self.links) {
                self.words[node.element_slot() / 64] = WriteBits::default();
            }
        }
    }
}

/// What the host published of its rows at a barrier: the rows as written, which share every chunk with the host's
/// until it writes there again, with the catalogs, and the elements written since the barrier before.
pub(in crate::css::style) struct ProjectionPublication {
    pub(super) rows: ColumnSnapshot<Row, ROWS_PER_CHUNK>,
    pub(super) shadows: ShadowSnapshot,
    pub(in crate::css::style) inline_declarations: InlineDeclarationSnapshot,
    pub(super) slot_count: usize,
    pub(super) catalogs: Catalogs,
    pub(super) host_fact_sets: Arc<HostFactSets>,
    pub(super) text_assigned_slots: crate::cow_map::CowMap<StyleNodeID, StyleNodeID>,
    pub(super) written: Vec<StyleNodeID>,
    pub(super) links_written: Vec<StyleNodeID>,
    pub(super) relations_written: Vec<StyleNodeID>,
    /// What the writes counted.
    pub(in crate::css::style) counts: SmallVec<[(Counter, u64); 4]>,
}

impl ProjectionPublication {
    /// How many elements' links the publication wrote, each of which may deepen the tree by a level.
    #[must_use]
    pub(in crate::css::style) fn link_rows_written(&self) -> usize {
        self.links_written.len()
    }

    /// Whether the publication moves elements in the tree, or their shadow relations.
    #[must_use]
    pub(in crate::css::style) fn moves_links(&self) -> bool {
        !self.links_written.is_empty()
    }
}

impl ProjectionWriter {
    /// Counts what the host's rows hold beside the projection: the chunks, shadow relations and
    /// catalogs it wrote since the barrier, as those it shares with the published projection are
    /// counted where they are seen first, and the lists of what it wrote. Like the generations a
    /// transaction in flight holds, how much that is depends on when the report runs.
    pub(in crate::css::style) fn report_memory(&self, report: &mut crate::css::style::memory_report::MemoryReport) {
        let sizer = &mut report.sizer;
        let mut bytes = self.rows.heap_size(sizer, Row::heap_size)
            + self.shadows.heap_size(sizer, |shadow, sizer| {
                super::shadow_links_heap_size(shadow.as_ref(), sizer)
            })
            + self.inline_declarations.heap_size(sizer, InlineDeclarations::heap_size)
            + self.published.heap_size(sizer, Row::heap_size);
        if sizer.arc_shallow(&self.host_fact_sets) != 0 {
            bytes += crate::heap_size::ARC_HEADER_BYTES + size_of::<HostFactSets>() + self.host_fact_sets.heap_size();
        }
        let catalogs = &self.catalogs;
        bytes += catalogs.name_forms.heap_size(sizer);
        bytes += catalogs.value_texts.heap_size(sizer);
        for texts in [&catalogs.substitution_names, &catalogs.language_texts] {
            bytes += texts.heap_size(sizer);
            bytes += texts.values().map(|text| size_of_val::<[u16]>(text)).sum::<usize>();
        }
        bytes += self.text_assigned_slots.heap_size();
        bytes += crate::heap_size::vec_bytes(&self.written.nodes);
        bytes += crate::heap_size::vec_bytes(&self.written.links);
        bytes += crate::heap_size::vec_bytes(&self.written.relations);
        bytes += crate::heap_size::vec_bytes(&self.written.words);
        bytes += crate::heap_size::vec_bytes(&self.departures);
        report.add(
            crate::css::style::memory_report::MemoryOwner::ProjectionGenerations,
            bytes,
        );
    }

    /// The writes the host makes, with what they mean.
    pub(in crate::css::style) fn writes(&mut self) -> super::super::super::projection_writes::ProjectionWrites<'_> {
        super::super::super::projection_writes::ProjectionWrites { projection: self }
    }

    #[must_use]
    pub(in crate::css::style) fn has_unpublished_catalog_writes(&self) -> bool {
        self.catalogs_written
    }

    #[must_use]
    pub(in crate::css::style) fn has_unpublished_element_writes(&self) -> bool {
        !self.written.nodes.is_empty() || self.host_facts_written || !self.inline_declarations_written.is_empty()
    }

    /// Whether the unpublished writes in this writer may affect any element in `chain` (an element and its
    /// ancestors up to the document root), assuming the document has no `:has()` relational selectors.
    #[must_use]
    pub(in crate::css::style) fn unpublished_writes_may_affect_chain(&self, chain: &[u32]) -> bool {
        if self.catalogs_written || self.host_facts_written {
            return true;
        }
        if self
            .inline_declarations_written
            .iter()
            .any(|node| chain.contains(&(node.element_slot() as u32)))
        {
            return true;
        }
        for &node in &self.written.nodes {
            let slot = node.element_slot();
            if self.published.get(slot) == self.rows.get(slot) && self.shadows.get(slot).is_none_or(Option::is_none) {
                continue;
            }
            if chain.contains(&(slot as u32)) {
                return true;
            }
            if self.shadows.get(slot).is_some_and(Option::is_some) {
                return true;
            }
            let old_parent = self.published.get(slot).and_then(|row| row.links.parent);
            let new_parent = self.rows.get(slot).and_then(|row| row.links.parent);
            if old_parent.is_none() && new_parent.is_none() {
                return true;
            }
            if old_parent.is_some_and(|parent| chain.contains(&(parent.element_slot() as u32))) {
                return true;
            }
            if new_parent.is_some_and(|parent| chain.contains(&(parent.element_slot() as u32))) {
                return true;
            }
        }
        false
    }

    /// Publish the rows as written: the barrier the render owner takes them at. The elements that left the tree are
    /// retired and forgotten as their departure is published.
    pub(in crate::css::style) fn publish(&mut self) -> ProjectionPublication {
        let mut departed = std::mem::take(&mut self.departures);
        departed.retain(|&node| {
            self.row(node)
                .is_some_and(|row| row.live() && relations_of(row).is_none())
        });
        // NB: Nothing routes from a departed element's facts but the generations published before, which keep them.
        for &node in &departed {
            self.retire(node);
            if let Some(mut row) = self.rows.row_mut(node.element_slot()) {
                row.facts = row.facts.forgotten();
            }
        }
        self.summarize_written_subtrees();
        let rows = self.rows.publish();
        self.catalogs_written = false;
        self.host_facts_written = false;
        self.inline_declarations_written.clear();
        let counts = WRITE_COUNTERS
            .into_iter()
            .filter_map(|counter| {
                let count = self.counters.get(counter);
                self.counters.set(counter, 0);
                (count != 0).then_some((counter, count))
            })
            .collect();
        self.written.clear_bits();
        let publication = ProjectionPublication {
            rows: rows.clone(),
            shadows: self.shadows.publish(),
            inline_declarations: self.inline_declarations.publish(),
            slot_count: self.slot_count,
            catalogs: self.catalogs.clone(),
            host_fact_sets: Arc::clone(&self.host_fact_sets),
            text_assigned_slots: self.text_assigned_slots.clone(),
            written: std::mem::take(&mut self.written.nodes),
            links_written: std::mem::take(&mut self.written.links),
            relations_written: std::mem::take(&mut self.written.relations),
            counts,
        };
        self.published = rows;
        publication
    }

    /// Bring the summaries of the keys below each element up to date with the rows written. A summary changes only as
    /// the keys or the parent of a descendant do, both of which write the descendant's row. Each written element
    /// hands its keys and its summary up to its ancestors, as far as one that holds them all already: that one's
    /// ancestors hold them too.
    fn summarize_written_subtrees(&mut self) {
        let mut rows = self.rows.writer();
        for &node in &self.written.nodes {
            let Some(row) = rows.get(node.element_slot()).filter(|row| row.live()) else {
                continue;
            };
            let keys = row.subtree_keys | subtree_keys_of(&row.facts.lists, &self.catalogs.name_forms);
            if keys == 0 {
                continue;
            }
            let mut ancestor = row.links.parent;
            while let Some(current) = ancestor {
                let slot = current.element_slot();
                let Some((held, parent)) = rows.get(slot).map(|row| (row.subtree_keys, row.links.parent)) else {
                    break;
                };
                if held & keys == keys {
                    break;
                }
                // The row exists and gains at least one key.
                rows.row_mut(slot).subtree_keys = held | keys;
                ancestor = parent;
            }
        }
    }

    /// How many times the rows were written where an edit changed them, which a test reads to see that an edit that
    /// changes nothing copies no chunk.
    #[cfg(test)]
    pub(super) fn rows_version(&self) -> u64 {
        self.rows.version()
    }

    fn row(&self, node: StyleNodeID) -> Option<&Row> {
        self.rows.get(node.element_slot())
    }

    pub(in crate::css::style) fn is_live(&self, node: StyleNodeID) -> bool {
        self.row(node).is_some_and(|row| row.live())
    }

    /// The element's facts as written, or none where nothing was written of it.
    #[must_use]
    pub(in crate::css::style) fn written_facts(&self, node: StyleNodeID) -> Option<&ElementFacts> {
        self.row(node).map(|row| &row.facts).filter(|facts| facts.resident())
    }

    /// How the element stands in the tree as written, or none where it stands in no tree.
    #[must_use]
    #[inline]
    pub(in crate::css::style) fn written_relations(&self, node: StyleNodeID) -> Option<TreeRelations> {
        self.row(node).and_then(relations_of)
    }

    /// Whether the relations of `node` were written since the last publication.
    #[must_use]
    pub(in crate::css::style) fn relations_were_written(&self, node: StyleNodeID) -> bool {
        node.element_index().is_some() && self.written.contains_relations(node.element_slot())
    }

    /// Whether `node` arrives in the publication to come: it stood in no tree as last published, and stands in one as
    /// written.
    #[must_use]
    pub(in crate::css::style) fn arrival_is_pending(&self, node: StyleNodeID) -> bool {
        node.element_index().is_some()
            && self.published.get(node.element_slot()).and_then(relations_of).is_none()
            && self.written_relations(node).is_some()
    }

    #[must_use]
    pub(in crate::css::style) fn shadow_root_of(&self, host: StyleNodeID) -> Option<StyleNodeID> {
        self.shadow(host)?.shadow_root
    }

    #[must_use]
    pub(in crate::css::style) fn host_of(&self, shadow_root: StyleNodeID) -> Option<StyleNodeID> {
        self.shadow(shadow_root)?.host
    }

    fn assigned_nodes_of(&self, slot: StyleNodeID) -> &[StyleNodeID] {
        self.shadow(slot).map_or(&[], |shadow| shadow.assigned_nodes.as_slice())
    }

    /// Edit the row of an element, making room for it first.
    fn edit<R>(&mut self, node: StyleNodeID, edit: impl FnOnce(&mut Row) -> R) -> R {
        let slot = node.element_slot();
        assert!(node.element_index().is_some(), "only an element has a projection row");
        self.written.note_row(node, slot);
        self.rows.grow_to(slot + 1);
        self.slot_count = self.slot_count.max(slot + 1);
        let mut row = self.rows.row_mut(slot).expect("the row was just made room for");
        let answer = edit(&mut row);
        drop(row);
        answer
    }

    fn edit_facts(&mut self, node: StyleNodeID, edit: impl FnOnce(&mut ElementFacts)) {
        let slot = node.element_slot();
        assert!(node.element_index().is_some(), "only an element has a projection row");
        self.written.note_row(node, slot);
        self.rows.grow_to(slot + 1);
        self.slot_count = self.slot_count.max(slot + 1);
        let mut row = self.rows.row_mut(slot).expect("the row was just made room for");
        row.facts.set_flag(ElementFacts::RESIDENT, true);
        edit(&mut row.facts);
        row.facts.refresh_dispatch_bloom();
        drop(row);
    }

    /// Update the assigned slot without changing the element's local facts.
    fn write_assigned_slot(&mut self, node: StyleNodeID, slot: Option<StyleNodeID>) {
        let empty = FactLists::default();
        let held = self
            .rows
            .get(node.element_slot())
            .map_or(&empty, |row| &row.facts.lists);
        // Most insertions and removals leave the slot alone. Avoid unpacking the
        // classes, attributes and other facts just to put them back unchanged.
        if held.assigned_slot() == slot {
            return;
        }
        let mut lists = held.edit();
        lists.assigned_slot = slot;
        let lists = Self::make_lists(&mut self.recent_lists, &self.catalogs, lists);
        self.edit(node, |row| row.facts.lists = lists);
    }

    /// Edit the fact lists of an element, which `edit` says whether it changed. Lists made the same
    /// as ones made recently share their allocation.
    fn edit_lists(&mut self, node: StyleNodeID, edit: impl FnOnce(&mut FactListsEdit) -> bool) {
        let empty = FactLists::default();
        let mut lists = self
            .rows
            .get(node.element_slot())
            .map_or_else(|| empty.edit(), |row| row.facts.lists.edit());
        if !edit(&mut lists) {
            self.edit_facts(node, |_| {});
            return;
        }
        let lists = Self::make_lists(&mut self.recent_lists, &self.catalogs, lists);
        self.edit_facts(node, |facts| facts.lists = lists);
    }

    /// Fact lists holding what `lists` holds, with the Bloom summary of their dispatch keys, shared with any made the
    /// same.
    fn make_lists(recent_lists: &mut RecentFactLists, catalogs: &Catalogs, mut lists: FactListsEdit) -> FactLists {
        recent_lists.make(&mut lists, catalogs, &crate::render_state::process_style().fact_lists)
    }

    fn shadow(&self, node: StyleNodeID) -> Option<&ShadowLinks> {
        self.shadows.get(node.element_slot())?.as_deref()
    }

    fn edit_shadow<R>(&mut self, node: StyleNodeID, edit: impl FnOnce(&mut ShadowLinks) -> R) -> R {
        // NB: The element's row is written too, so that the publication lists the element.
        self.edit(node, |_| ());
        let slot = node.element_slot();
        let mut shadow = self.shadow(node).cloned().unwrap_or_default();
        let result = edit(&mut shadow);
        let shadow = (shadow != ShadowLinks::default()).then(|| Arc::new(shadow));
        if shadow.is_some() || self.shadows.get(slot).is_some_and(Option::is_some) {
            self.shadows.grow_to(slot + 1);
            self.shadows.set(slot, shadow);
        }
        result
    }

    /// Take the element's shadow relations, leaving it none.
    fn take_shadow(&mut self, node: StyleNodeID) -> Option<Arc<ShadowLinks>> {
        let slot = node.element_slot();
        let shadow = self.shadows.get(slot).cloned().flatten()?;
        self.shadows.set(slot, None);
        Some(shadow)
    }

    #[cfg(test)]
    pub(in crate::css::style) fn mint(&mut self, node: StyleNodeID) {
        self.mint_elements([node]);
    }

    /// Make the element identities live, with no links yet. The host usually mints a subtree
    /// together in consecutive slots, and each row changes at least its live bit.
    pub(in crate::css::style) fn mint_elements(&mut self, nodes: impl IntoIterator<Item = StyleNodeID>) {
        let mut rows = self.rows.writer();
        for node in nodes {
            let Some(slot) = node.element_index() else { continue };
            let slot = slot as usize;
            self.written.note_row(node, slot);
            self.slot_count = self.slot_count.max(slot + 1);
            let row = rows.row_mut(slot);
            assert!(!row.live(), "minting an element identity that is live");
            row.links = Links::default();
            row.subtree_keys = 0;
            row.facts.set_flag(ElementFacts::LIVE, true);
            row.facts.set_flag(ElementFacts::CONNECTED, false);
            // NB: A departed element keeps its host facts until its identity is minted again, which may hand it to a
            //     shadow root or the document, which publish none of their own.
            row.facts.host_facts = Default::default();
        }
    }

    /// Whether the inline declarations currently stored in the projection for `node` declare any custom properties.
    pub(in crate::css::style) fn inline_declarations_has_custom_properties(&self, node: StyleNodeID) -> bool {
        self.inline_declarations
            .get(node.element_slot())
            .and_then(InlineDeclarations::block)
            .is_some_and(|block| !block.custom_properties().is_empty())
    }

    /// Have the inline declarations of `node` be `block`, answering those it held. The render owner reads them from the
    /// next publication on.
    pub(in crate::css::style) fn write_inline_declarations(
        &mut self,
        node: StyleNodeID,
        block: Option<SharedDeclarationBlock>,
    ) -> Option<SharedDeclarationBlock> {
        let slot = node.element_slot();
        if block.is_none()
            && !self
                .inline_declarations
                .get(slot)
                .is_some_and(InlineDeclarations::is_some)
        {
            return None;
        }
        self.inline_declarations.grow_to(slot + 1);
        if self.inline_declarations_written.last() != Some(&node) {
            self.inline_declarations_written.push(node);
        }
        self.inline_declarations
            .replace(slot, InlineDeclarations::new(block))
            .and_then(InlineDeclarations::into_block)
    }

    /// Retire the element identity `node`, dropping its links and every shadow relation that names
    /// it. Its facts stay until [`Self::forget`].
    pub(in crate::css::style) fn retire(&mut self, node: StyleNodeID) {
        self.write_inline_declarations(node, None);
        let slot = self.edit(node, |row| {
            assert!(row.live(), "retiring an identity that is not live");
            row.links = Links::default();
            row.facts.set_flag(ElementFacts::LIVE, false);
            row.facts.set_flag(ElementFacts::CONNECTED, false);
            row.facts.lists.assigned_slot()
        });
        if slot.is_some() {
            self.write_assigned_slot(node, None);
        }
        let shadow = self.take_shadow(node);
        if let Some(slot) = slot {
            self.remove_assigned_node(slot, node);
        }
        let Some(shadow) = shadow else {
            return;
        };
        for &assigned in shadow.assigned_nodes.as_slice() {
            if assigned.text_index().is_some() {
                if self.text_assigned_slots.get(&assigned) == Some(&node) {
                    self.text_assigned_slots.remove(&assigned);
                }
            } else if self.row(assigned).and_then(|row| row.facts.lists.assigned_slot()) == Some(node) {
                self.write_assigned_slot(assigned, None);
            }
        }
        if let Some(root) = shadow.shadow_root {
            self.edit_shadow(root, |links| links.host = None);
        }
        if let Some(host) = shadow.host {
            self.edit_shadow(host, |links| links.shadow_root = None);
        }
    }

    /// Retire text identities, dropping them from the slot each was assigned to.
    pub(in crate::css::style) fn retire_texts(&mut self, nodes: impl IntoIterator<Item = StyleNodeID>) {
        for node in nodes {
            let Some(slot) = self.text_assigned_slots.remove(&node) else {
                continue;
            };
            self.remove_assigned_node(slot, node);
        }
    }

    fn remove_assigned_node(&mut self, slot: StyleNodeID, node: StyleNodeID) {
        if !self.assigned_nodes_of(slot).contains(&node) {
            return;
        }
        self.edit_shadow(slot, |links| {
            let remaining: Vec<_> = links
                .assigned_nodes
                .as_slice()
                .iter()
                .copied()
                .filter(|&assigned| assigned != node)
                .collect();
            links.assigned_nodes = SharedList::new(&remaining);
        });
    }

    #[cfg(test)]
    /// Drop the facts of an element that departed, now that nothing can still route from them.
    /// They leave what style reads when the transaction is released.
    pub(in crate::css::style) fn forget(&mut self, node: StyleNodeID) {
        if self.row(node).is_some_and(|row| row.facts.resident()) {
            self.edit(node, |row| row.facts = row.facts.forgotten());
        }
    }

    /// Give a node a row without publishing a fact of it, as a shadow root, which is featureless,
    /// still has to be readable.
    pub(in crate::css::style) fn ensure_facts(&mut self, node: StyleNodeID) {
        self.edit_facts(node, |_| {});
    }

    pub(in crate::css::style) fn set_tag(&mut self, node: StyleNodeID, tag: StyleAtomID) {
        self.edit_lists(node, |lists| std::mem::replace(&mut lists.tag, tag) != tag);
    }

    /// A folding equal to the name itself carries no information and is dropped.
    pub(in crate::css::style) fn set_folded_tag(&mut self, node: StyleNodeID, folded: StyleAtomID) {
        self.edit_lists(node, |lists| {
            let folded = if folded == lists.tag { StyleAtomID::NONE } else { folded };
            std::mem::replace(&mut lists.folded_tag, folded) != folded
        });
    }

    #[cfg(test)]
    pub(in crate::css::style) fn set_namespace(&mut self, node: StyleNodeID, namespace: StyleAtomID) {
        self.edit_lists(node, |lists| {
            std::mem::replace(&mut lists.namespace, namespace) != namespace
        });
    }

    pub(in crate::css::style) fn set_id(&mut self, node: StyleNodeID, id: StyleAtomID) {
        self.edit_lists(node, |lists| std::mem::replace(&mut lists.id, id) != id);
    }

    pub(in crate::css::style) fn set_state(&mut self, node: StyleNodeID, fact: StateFact, value: bool) {
        self.edit_facts(node, |facts| match value {
            true => facts.states.insert(fact),
            false => facts.states.remove(fact),
        });
    }

    pub(in crate::css::style) fn set_language(&mut self, node: StyleNodeID, language: StyleAtomID) {
        self.edit_lists(node, |lists| {
            std::mem::replace(&mut lists.language, language) != language
        });
    }

    pub(in crate::css::style) fn set_directionality(&mut self, node: StyleNodeID, directionality: StyleAtomID) {
        self.edit_lists(node, |lists| {
            std::mem::replace(&mut lists.directionality, directionality) != directionality
        });
    }

    pub(in crate::css::style) fn set_part_exposure(&mut self, node: StyleNodeID, exposure: StyleAtomID) {
        self.edit_lists(node, |lists| {
            std::mem::replace(&mut lists.part_exposure, exposure) != exposure
        });
    }

    fn host_fact_set_id(&mut self, set: HostFactSet) -> HostFactSetID {
        if set == HostFactSet::default() {
            return HostFactSetID::default();
        }
        match self.host_fact_sets.id_of(&set) {
            Some(id) => id,
            None => Arc::make_mut(&mut self.host_fact_sets).intern(set),
        }
    }

    /// The host facts of the element as written.
    #[must_use]
    pub(in crate::css::style) fn written_host_facts(&self, node: StyleNodeID) -> HostFactSet {
        let id = self.row(node).map(|row| row.facts.host_facts).unwrap_or_default();
        self.host_fact_sets.get(id)
    }

    /// Change the host facts of the element with `edit`, without noting its row written for a transaction, but where
    /// the element-backed pseudo-element it stands for moves, which is a key of the element: the host facts change
    /// nothing a transaction reads. Answers the facts as they were.
    pub(in crate::css::style) fn edit_host_facts(
        &mut self,
        node: StyleNodeID,
        edit: impl FnOnce(&mut HostFactSet),
    ) -> HostFactSet {
        assert!(node.element_index().is_some(), "only an element has host facts");
        let previous = self.written_host_facts(node);
        let mut set = previous;
        edit(&mut set);
        if set == previous {
            return previous;
        }
        let id = self.host_fact_set_id(set);
        let slot = node.element_slot();
        self.rows.grow_to(slot + 1);
        self.slot_count = self.slot_count.max(slot + 1);
        self.rows
            .row_mut(slot)
            .expect("the row was just made room for")
            .facts
            .host_facts = id;
        self.host_facts_written = true;
        if previous.associated_pseudo_kind() != set.associated_pseudo_kind() {
            self.written.note_row(node, slot);
        }
        previous
    }

    pub(in crate::css::style) fn set_heading_level(&mut self, node: StyleNodeID, level: u8) {
        self.edit_facts(node, |facts| facts.heading_level = level);
    }

    pub(in crate::css::style) fn set_has_text_content(&mut self, node: StyleNodeID, has_text_content: bool) {
        self.edit_facts(node, |facts| {
            facts.set_flag(ElementFacts::HAS_TEXT_CONTENT, has_text_content);
        });
    }

    pub(in crate::css::style) fn set_class(&mut self, node: StyleNodeID, class: StyleAtomID, present: bool) {
        self.edit_lists(node, |lists| {
            match (present, lists.classes.binary_search(&class)) {
                (true, Err(index)) => lists.classes.to_mut().insert(index, class),
                (false, Ok(index)) => {
                    lists.classes.to_mut().remove(index);
                }
                _ => return false,
            }
            true
        });
    }

    pub(in crate::css::style) fn set_attribute(
        &mut self,
        node: StyleNodeID,
        name: StyleAtomID,
        value: StyleAtomID,
        present: bool,
    ) {
        self.edit_lists(node, |lists| {
            let attributes = &mut lists.attributes;
            match (
                present,
                attributes.binary_search_by_key(&name, |attribute| attribute.name),
            ) {
                (true, Ok(index)) if attributes[index].value == value => return false,
                (true, Ok(index)) => attributes.to_mut()[index].value = value,
                (true, Err(index)) => attributes.to_mut().insert(index, AttributeFact { name, value }),
                (false, Ok(index)) => {
                    attributes.to_mut().remove(index);
                }
                (false, Err(_)) => return false,
            }
            true
        });
    }

    /// Write every fact an element arrives with in one edit of its row: the facts it names are
    /// set, its classes and attributes join any its row holds, and its states join those set.
    /// Relations it arrives with are written in the same edit, as [`Self::write_relations`] writes them.
    pub(in crate::css::style) fn write_arrival_facts(&mut self, node: StyleNodeID, arrival: &ArrivalFacts<'_>) {
        let mut lists = self
            .rows
            .get(node.element_slot())
            .map_or_else(FactListsEdit::default, |row| row.facts.lists.edit());
        // Most elements arrive with no earlier writes. Borrow any lists
        // already in the order the selector index uses, with no duplicates.
        if lists.classes.is_empty() && arrival.classes.is_sorted_by(|left, right| left < right) {
            lists.classes = EditedList::Held(arrival.classes);
        } else {
            for &class in arrival.classes {
                if let Err(index) = lists.classes.binary_search(&class) {
                    lists.classes.to_mut().insert(index, class);
                }
            }
        }
        if lists.attributes.is_empty() && arrival.attributes.is_sorted_by(|left, right| left.name < right.name) {
            lists.attributes = EditedList::Held(arrival.attributes);
        } else {
            for &attribute in arrival.attributes {
                match lists
                    .attributes
                    .binary_search_by_key(&attribute.name, |written| written.name)
                {
                    Ok(index) => lists.attributes.to_mut()[index].value = attribute.value,
                    Err(index) => lists.attributes.to_mut().insert(index, attribute),
                }
            }
        }
        lists.custom_states = EditedList::Held(arrival.custom_states);
        lists.tag = arrival.tag;
        lists.namespace = arrival.namespace;
        if !arrival.id.is_none() {
            lists.id = arrival.id;
        }
        if !arrival.language.is_none() {
            lists.language = arrival.language;
        }
        if !arrival.directionality.is_none() {
            lists.directionality = arrival.directionality;
        }
        lists.folded_tag = match arrival.folded_tag == arrival.tag {
            true => StyleAtomID::NONE,
            false => arrival.folded_tag,
        };
        if let Some(relations) = arrival.relations {
            lists.assigned_slot = relations.assigned_slot;
        }
        let lists = Self::make_lists(&mut self.recent_lists, &self.catalogs, lists);
        if arrival.relations.is_some() {
            self.written.note_links(node, true);
        }
        // The arrival already records the row as written, including any change of pseudo-element.
        let host_facts = self.host_fact_set_id(arrival.host_facts);
        let host_facts_changed = self.edit(node, |row| {
            if let Some(relations) = arrival.relations {
                assert!(row.live(), "linking an identity that is not live");
                row.facts.tree_scope = relations.tree_scope;
                row.links.parent = relations.parent;
                row.links.previous_element_sibling = relations.previous_element_sibling;
                row.links.next_element_sibling = relations.next_element_sibling;
                row.facts.set_flag(ElementFacts::CONNECTED, true);
            }
            let facts = &mut row.facts;
            facts.set_flag(ElementFacts::RESIDENT, true);
            facts.set_flag(ElementFacts::IS_SLOT, arrival.is_slot);
            facts.set_flag(ElementFacts::HAS_TEXT_CONTENT, arrival.has_text_content);
            facts.states.0 |= arrival.states.0;
            if arrival.heading_level != 0 {
                facts.heading_level = arrival.heading_level;
            }
            facts.lists = lists;
            facts.refresh_dispatch_bloom();
            std::mem::replace(&mut facts.host_facts, host_facts) != host_facts
        });
        self.host_facts_written |= host_facts_changed;
    }

    pub(in crate::css::style) fn set_parts(&mut self, node: StyleNodeID, parts: &[StyleAtomID]) {
        self.edit_lists(node, |lists| {
            if &*lists.parts == parts {
                return false;
            }
            lists.parts = EditedList::Changed(SmallVec::from_slice(parts));
            true
        });
    }

    pub(in crate::css::style) fn set_custom_states(&mut self, node: StyleNodeID, states: &[StyleAtomID]) {
        self.edit_lists(node, |lists| {
            if &*lists.custom_states == states {
                return false;
            }
            lists.custom_states = EditedList::Changed(SmallVec::from_slice(states));
            true
        });
    }

    /// Record the other names an attribute name answers to, where the two atoms are minted.
    pub(in crate::css::style) fn note_attribute_name_forms(&mut self, name: StyleAtomID, forms: AttributeNameForms) {
        if self.catalogs.name_forms.get(&name) != Some(&forms) {
            self.catalogs.name_forms.insert(name, forms);
            self.recent_lists.attribute_catalog_changed();
            self.catalogs_written = true;
        }
    }

    /// Record the local name an `attr()` reads the attribute `name` by, which is in no namespace.
    pub(in crate::css::style) fn note_attribute_substitution_name(&mut self, name: StyleAtomID, local_name: &[u16]) {
        if self.catalogs.substitution_names.get(&name).map(AsRef::as_ref) != Some(local_name) {
            self.catalogs.substitution_names.insert(name, local_name.into());
            self.catalogs_written = true;
        }
    }

    /// Record what one attribute-value atom spells. The first spelling stands for as long as the
    /// atom does.
    pub(in crate::css::style) fn set_attribute_value_text(&mut self, value: StyleAtomID, text: RetainedUtf16FlyString) {
        if !value.is_none() && !self.catalogs.value_texts.contains_key(&value) {
            self.catalogs.value_texts.insert(value, text);
            self.recent_lists.attribute_catalog_changed();
            self.catalogs_written = true;
        }
    }

    /// Record what one language atom spells. The first spelling stands for as long as the atom
    /// does.
    pub(in crate::css::style) fn set_language_text(&mut self, language: StyleAtomID, text: &[u16]) {
        if !language.is_none() && !self.catalogs.language_texts.contains_key(&language) {
            self.catalogs.language_texts.insert(language, text.into());
            self.catalogs_written = true;
        }
    }

    /// Drop everything the catalogs hold of atoms that are reclaimed, before an identity can be
    /// reused to spell something else.
    pub(in crate::css::style) fn forget_atoms(&mut self, atoms: &[StyleAtomID]) {
        self.catalogs.name_forms.forget(atoms);
        self.recent_lists.attribute_catalog_changed();
        self.catalogs.substitution_names.forget(atoms);
        self.catalogs.value_texts.forget(atoms);
        self.catalogs.language_texts.forget(atoms);
    }

    /// Edit the relations of an element, which are all its links but its first element child.
    fn edit_links(&mut self, node: StyleNodeID, edit: impl FnOnce(&mut Row)) {
        self.edit_any_links(node, true, edit);
    }

    fn edit_any_links(&mut self, node: StyleNodeID, own_relations: bool, edit: impl FnOnce(&mut Row)) {
        self.written.note_links(node, own_relations);
        self.edit(node, |row| {
            assert!(row.live(), "linking an identity that is not live");
            edit(row);
        });
    }

    #[cfg(test)]
    pub(in crate::css::style) fn set_parent(&mut self, node: StyleNodeID, parent: Option<StyleNodeID>) {
        self.edit_links(node, |row| row.links.parent = parent);
    }

    pub(in crate::css::style) fn set_first_element_child(&mut self, node: StyleNodeID, child: Option<StyleNodeID>) {
        self.edit_any_links(node, false, |row| row.links.first_element_child = child);
    }

    pub(in crate::css::style) fn set_previous_element_sibling(
        &mut self,
        node: StyleNodeID,
        sibling: Option<StyleNodeID>,
    ) {
        self.edit_links(node, |row| row.links.previous_element_sibling = sibling);
    }

    pub(in crate::css::style) fn set_next_element_sibling(&mut self, node: StyleNodeID, sibling: Option<StyleNodeID>) {
        self.edit_links(node, |row| row.links.next_element_sibling = sibling);
    }

    #[cfg(test)]
    pub(in crate::css::style) fn set_connected(&mut self, node: StyleNodeID, connected: bool) {
        self.edit_links(node, |row| row.facts.set_flag(ElementFacts::CONNECTED, connected));
    }

    #[cfg(test)]
    /// Assign an element to `slot`, or to no slot.
    pub(in crate::css::style) fn set_assigned_slot(&mut self, node: StyleNodeID, slot: Option<StyleNodeID>) {
        self.written.note_links(node, true);
        self.write_assigned_slot(node, slot);
    }

    /// Write how an element stands in the tree, or that it stands in none, leaving the links of
    /// its neighbors to their own writes. An element leaving keeps its tree scope.
    ///
    /// The write is noted even where the row holds these relations already: the host moved them,
    /// and an element it took out of a tree has to be settled as departed.
    pub(in crate::css::style) fn write_relations(&mut self, node: StyleNodeID, relations: Option<TreeRelations>) {
        self.edit_links(node, |row| {
            let links = &mut row.links;
            match relations {
                Some(relations) => {
                    row.facts.tree_scope = relations.tree_scope;
                    links.parent = relations.parent;
                    links.previous_element_sibling = relations.previous_element_sibling;
                    links.next_element_sibling = relations.next_element_sibling;
                }
                None => {
                    links.parent = None;
                    links.previous_element_sibling = None;
                    links.next_element_sibling = None;
                }
            }
            row.facts.set_flag(ElementFacts::CONNECTED, relations.is_some());
        });
        if let Some(relations) = relations {
            self.write_assigned_slot(node, relations.assigned_slot);
        } else {
            self.write_assigned_slot(node, None);
            self.departures.push(node);
        }
    }

    /// Record that `host` hosts `shadow_root`, unpairing whichever root or host either had before.
    pub(in crate::css::style) fn set_shadow_root(&mut self, host: StyleNodeID, shadow_root: StyleNodeID) {
        let previous_root = self.edit_shadow(host, |links| links.shadow_root.replace(shadow_root));
        if let Some(previous_root) = previous_root
            && previous_root != shadow_root
            && self.host_of(previous_root) == Some(host)
        {
            self.edit_shadow(previous_root, |links| links.host = None);
        }
        let previous_host = self.edit_shadow(shadow_root, |links| links.host.replace(host));
        if let Some(previous_host) = previous_host
            && previous_host != host
            && self.shadow_root_of(previous_host) == Some(shadow_root)
        {
            self.edit_shadow(previous_host, |links| links.shadow_root = None);
        }
    }

    /// Make `root` the root of the view transition tree of `host`, or leave `host` none where `root` is none. The
    /// shadow root of `host` stays as it is.
    pub(in crate::css::style) fn set_view_transition_root(&mut self, host: StyleNodeID, root: Option<StyleNodeID>) {
        let previous_root = self.edit_shadow(host, |links| std::mem::replace(&mut links.view_transition_root, root));
        if let Some(previous_root) = previous_root
            && Some(previous_root) != root
            && self.host_of(previous_root) == Some(host)
        {
            self.edit_shadow(previous_root, |links| links.host = None);
        }
        if let Some(root) = root {
            self.edit_shadow(root, |links| links.host = Some(host));
        }
    }

    /// Replace the ordered list of nodes `slot` has assigned to it. An element's own slot arrives
    /// with its links; a text node has none, so this is where its slot comes from.
    pub(in crate::css::style) fn set_assigned_nodes(&mut self, slot: StyleNodeID, nodes: &[StyleNodeID]) {
        if nodes == self.assigned_nodes_of(slot) && nodes.is_empty() {
            return;
        }
        let previous: Vec<_> = self.assigned_nodes_of(slot).to_vec();
        let text_slots = &mut self.text_assigned_slots;
        // A tree-wide assignment can have moved a departing text node to another slot already,
        // and this slot must not take that newer assignment away again.
        for node in &previous {
            if text_slots.get(node) == Some(&slot) {
                text_slots.remove(node);
            }
        }
        for &node in nodes {
            if node.text_index().is_some() {
                text_slots.insert(node, slot);
            }
        }
        self.edit_shadow(slot, |links| links.assigned_nodes = SharedList::new(nodes));
    }

    pub(in crate::css::style) fn set_part_hosts(&mut self, node: StyleNodeID, pairs: &[(StyleAtomID, StyleNodeID)]) {
        self.edit_shadow(node, |links| links.part_hosts = SharedList::new(pairs));
    }
}
