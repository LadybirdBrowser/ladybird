/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The elements whose style the highlights of a document affect: those that a highlight covers text of, and their
//! ancestors in the flat tree, from which the highlight pseudo-elements inherit. The style engine keeps the styles of
//! the highlight pseudo-elements of those elements only.

use std::collections::{HashMap, HashSet};

use super::document_highlights::{
    find_in_page_active_match, for_each_custom_highlight, for_each_find_in_page_highlighted_match, has_flag,
    highlights_of, range_is_paintable, set_flag,
};
use super::flat_tree::{Document, FlatRange};
use super::highlight_states::child_at_index;
use super::node_core::{
    DOCUMENT_EDITING_RUNNING_COMMAND_ACTION, DOCUMENT_HIGHLIGHT_ALL_STYLES_NEED_UPDATE,
    DOCUMENT_HIGHLIGHT_CUSTOM_OBSERVERS_READ_STATIC_RANGES, DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_IS_OBSERVED,
    DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE, DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_IS_OBSERVED,
    DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE, DOCUMENT_HIGHLIGHT_SELECTION_STYLE_IS_OBSERVED,
    DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE, DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_IS_OBSERVED,
    DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE, DOCUMENT_STYLE_HAS_SPELLING_MARKERS,
};
use super::node_ref::NodeRef;
use super::queries::flat_tree_parent;
use super::range::{RangeCell, range_boundary_points, range_common_ancestor, range_is_live};
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree_version::{character_data_version, dom_tree_version};
use crate::css::style::arrivals::queue_change_of_document;
use crate::css::style::boundary::StyleChange;
use crate::css::style::host_atoms::intern;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::tree::StyleNodeID;
use crate::editing::spelling::for_each_spelling_marked_text;
use crate::html::focus::focused_area;
use crate::html::text_control::{is_text_control, text_control_core};
use crate::layout::node_data::{
    SEARCH_TEXT_CURRENT_PSEUDO_KIND, SEARCH_TEXT_PSEUDO_KIND, SELECTION_PSEUDO_KIND, SPELLING_ERROR_PSEUDO_KIND,
};
use crate::render_state::DocumentHost;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// What a highlight covers: the subtree of `root`, or what `range`, whose common ancestor is `root`, intersects of it.
struct Covered<'a> {
    root: NodeRef,
    range: Option<CoveredRange<'a>>,
}

enum CoveredRange<'a> {
    Dom(&'a RangeCell),
    Selection(FlatRange),
}

/// The elements a highlight affects the style of, as the style engine names them, in the order they were found.
struct ObservingElements<'a, 'm> {
    main_thread: &'a MainThread<'m>,
    style_nodes: Vec<StyleNodeID>,
}

impl ObservingElements<'_, '_> {
    fn record(&mut self, node: NodeRef) {
        if node.is_element() {
            self.style_nodes.extend(node.style_node_id());
        }
    }

    fn record_shadow_including_inclusive_descendants(&mut self, root: NodeRef) {
        for_each_shadow_including_inclusive_descendant(root, &mut |node| self.record(node));
    }

    fn record_node_and_its_shadow_tree(&mut self, node: NodeRef) {
        self.record(node);
        if let Some(shadow_root) = node.shadow_root() {
            self.record_shadow_including_inclusive_descendants(shadow_root);
        }
    }

    fn record_siblings_until(&mut self, first_sibling: Option<NodeRef>, sibling_to_stop_at: Option<NodeRef>) {
        let mut sibling = first_sibling;
        while let Some(current) = sibling.filter(|_| sibling != sibling_to_stop_at) {
            self.record_shadow_including_inclusive_descendants(current);
            sibling = current.next_sibling();
        }
    }

    /// Records the elements that `range`, whose common ancestor is `common_ancestor`, intersects.
    ///
    /// NB: A range intersects the nodes on the paths from its common ancestor down to its boundary nodes and every node
    ///     between those paths. Testing each child of the common ancestor for intersection instead would walk its
    ///     preceding siblings every time, which is quadratic in a wide tree.
    fn record_elements_intersecting_range(&mut self, common_ancestor: NodeRef, range: &RangeCell) {
        let ((start_node, start_offset), (end_node, end_offset)) = range_boundary_points(self.main_thread, range);
        let (start_node, end_node) = (NodeRef::from(start_node), NodeRef::from(end_node));

        self.record_node_and_its_shadow_tree(common_ancestor);

        let first_child_between_paths = if start_node == common_ancestor {
            child_at_index(common_ancestor, start_offset)
        } else {
            self.record_node_and_its_shadow_tree(start_node);
            self.record_siblings_until(child_at_index(start_node, start_offset), None);
            let mut node_on_start_path = start_node;
            while let Some(parent) = node_on_start_path.parent().filter(|&parent| parent != common_ancestor) {
                self.record_node_and_its_shadow_tree(parent);
                self.record_siblings_until(node_on_start_path.next_sibling(), None);
                node_on_start_path = parent;
            }
            node_on_start_path.next_sibling()
        };

        let child_after_children_between_paths = if end_node == common_ancestor {
            child_at_index(common_ancestor, end_offset)
        } else {
            self.record_node_and_its_shadow_tree(end_node);
            self.record_siblings_until(end_node.first_child(), child_at_index(end_node, end_offset));
            let mut node_on_end_path = end_node;
            while let Some(parent) = node_on_end_path.parent().filter(|&parent| parent != common_ancestor) {
                self.record_node_and_its_shadow_tree(parent);
                self.record_siblings_until(parent.first_child(), Some(node_on_end_path));
                node_on_end_path = parent;
            }
            Some(node_on_end_path)
        };

        self.record_siblings_until(first_child_between_paths, child_after_children_between_paths);
    }

    fn record_node_and_its_internal_shadow_tree(&mut self, node: NodeRef) {
        self.record(node);
        if let Some(shadow_root) = node.shadow_root().filter(NodeRef::is_user_agent_internal_shadow_root) {
            self.record_shadow_including_inclusive_descendants(shadow_root);
        }
    }

    /// Records the elements that `range` intersects.
    fn record_elements_intersecting_selection(&mut self, range: &FlatRange) {
        self.record_node_and_its_internal_shadow_tree(range.common_ancestor());
        let start_path = range.start_path_below_common_ancestor().iter().copied();
        let end = range.end.container;
        let empty_end = end.first_child().is_none().then_some(end);
        for node in start_path.chain(range.nodes()).chain(empty_end) {
            self.record_node_and_its_internal_shadow_tree(node);
            // A range of the DOM leaves out the slots that its nodes inherit highlight styles through.
            if range.tree == Document::Dom && node.assigned_slot().is_some() {
                core::iter::successors(flat_tree_parent(node), |&ancestor| flat_tree_parent(ancestor))
                    .take_while(|&ancestor| ancestor != range.common_ancestor())
                    .for_each(|ancestor| self.record(ancestor));
            }
        }
    }

    fn record_covered(&mut self, covered: &Covered<'_>) {
        // NB: Ancestors supply inherited highlight styles, and text controls paint through
        //     their internal shadow trees. Neither requires visiting unrelated subtrees.
        let mut ancestor = flat_tree_parent(covered.root);
        while let Some(current) = ancestor {
            self.record(current);
            ancestor = flat_tree_parent(current);
        }
        match &covered.range {
            Some(CoveredRange::Dom(range)) => self.record_elements_intersecting_range(covered.root, range),
            Some(CoveredRange::Selection(range)) => self.record_elements_intersecting_selection(range),
            None => self.record_shadow_including_inclusive_descendants(covered.root),
        }
    }
}

fn is_collapsed(main_thread: &MainThread<'_>, range: &RangeCell) -> bool {
    let (start, end) = range_boundary_points(main_thread, range);
    start == end
}

/// Whether `node` is inside the subtree, shadow trees included, of one of `roots` other than itself.
fn is_inside_one_of(node: NodeRef, roots: &HashSet<NodeRef>) -> bool {
    core::iter::successors(node.parent_or_shadow_host(), |ancestor| {
        ancestor.parent_or_shadow_host()
    })
    .any(|ancestor| roots.contains(&ancestor))
}

fn covered_by_selection<'a>(main_thread: &MainThread<'_>, document: NodeRef) -> Vec<Covered<'a>> {
    let mut covered = Vec::new();
    if let Some((start, end)) = get_selection(document).and_then(|selection| selection.composed_points(main_thread))
        && let Some(range) = FlatRange::between(main_thread, start, end)
    {
        covered.push(Covered {
            root: range.common_ancestor(),
            range: Some(CoveredRange::Selection(range)),
        });
    }
    if let Some(text_control) = focused_area(document).filter(is_text_control) {
        let core = text_control_core(&text_control);
        if core.selection_start() != core.selection_end() {
            covered.push(Covered {
                root: text_control,
                range: None,
            });
        }
    }
    covered
}

fn covered_by_search_text<'a>(main_thread: &MainThread<'_>, document: NodeRef) -> Vec<Covered<'a>> {
    let mut covered = Vec::new();
    // SAFETY: The document keeps the match alive, and nothing changes it while the elements are collected.
    let active_match = find_in_page_active_match(document).map(|range| unsafe { &*range.as_ptr().cast_const() });
    if let Some(range) = active_match.filter(|range| !is_collapsed(main_thread, range)) {
        covered.push(Covered {
            root: range_common_ancestor(main_thread, range).into(),
            range: Some(CoveredRange::Dom(range)),
        });
    }
    let mut highlighted_roots = HashSet::new();
    for_each_find_in_page_highlighted_match(document, |range| {
        if is_collapsed(main_thread, range) {
            return;
        }
        let root = NodeRef::from(range_common_ancestor(main_thread, range));
        if highlighted_roots.insert(root) {
            covered.push(Covered { root, range: None });
        }
    });
    covered
}

fn covered_by_spelling_errors<'a>(main_thread: &MainThread<'_>, document: NodeRef) -> Vec<Covered<'a>> {
    let mut covered = Vec::new();
    if !document
        .document_core()
        .has_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS)
    {
        return covered;
    }
    let mut roots = HashSet::new();
    for_each_spelling_marked_text(main_thread, document, |text, _| {
        if let Some(parent) = text.parent()
            && roots.insert(parent)
        {
            covered.push(Covered {
                root: parent,
                range: None,
            });
        }
    });
    // A root inside another root's subtree adds nothing, since the outer root's walk visits all of it.
    covered.retain(|covered| !is_inside_one_of(covered.root, &roots));
    covered
}

/// Has the style engine keep the styles of the custom highlight pseudo-elements of the elements that the custom
/// highlights of `document` affect.
fn update_custom_highlight_styles(main_thread: &MainThread<'_>, host: Option<&DocumentHost>, document: NodeRef) {
    let mut elements = ObservingElements {
        main_thread,
        style_nodes: Vec::new(),
    };
    let mut names = Vec::new();
    let mut reads_static_ranges = false;
    for_each_custom_highlight(document, |highlight| {
        let mut covered: Vec<Covered<'_>> = Vec::new();
        let mut index_by_root: HashMap<NodeRef, usize> = HashMap::new();
        for range in highlight.ranges {
            let range = range.cell();
            reads_static_ranges |= !range_is_live(range);
            if !range_is_paintable(main_thread, document, range) {
                continue;
            }
            let root = NodeRef::from(range_common_ancestor(main_thread, range));
            // NB: A root that several ranges have in common is walked in full, once.
            match index_by_root.entry(root) {
                std::collections::hash_map::Entry::Occupied(index) => covered[*index.get()].range = None,
                std::collections::hash_map::Entry::Vacant(index) => {
                    index.insert(covered.len());
                    covered.push(Covered {
                        root,
                        range: Some(CoveredRange::Dom(range)),
                    });
                }
            }
        }
        if covered.is_empty() {
            return;
        }
        let roots_walked_in_full: HashSet<NodeRef> = covered
            .iter()
            .filter(|covered| covered.range.is_none())
            .map(|covered| covered.root)
            .collect();
        for covered in &covered {
            if !is_inside_one_of(covered.root, &roots_walked_in_full) {
                elements.record_covered(covered);
            }
        }
        if let Some(host) = host {
            let name = ak::Utf16FlyString::from_utf16_string(highlight.name);
            // SAFETY: The fly string is alive for the call.
            let name = unsafe { intern(host, name.raw_identity()) };
            names.resize(elements.style_nodes.len(), name);
        }
    });

    let was_observed = has_flag(document, DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_IS_OBSERVED);
    let is_observed = !elements.style_nodes.is_empty();
    set_flag(document, DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_IS_OBSERVED, is_observed);
    set_flag(
        document,
        DOCUMENT_HIGHLIGHT_CUSTOM_OBSERVERS_READ_STATIC_RANGES,
        reads_static_ranges,
    );
    if let Some(highlights) = highlights_of(&document) {
        highlights
            .custom_highlight_observers_character_data_version
            .set(character_data_version(document));
    }
    if let Some(host) = host.filter(|_| was_observed || is_observed) {
        let change = StyleChange::SetCustomHighlightObservingElements {
            nodes: elements.style_nodes.into(),
            names: names.into(),
        };
        queue_change_of_document(host, document, change);
    }
}

/// Has the style engine keep the styles of the highlight pseudo-elements of `kinds` of the elements that `covered`
/// names, which the highlight whose flag `is_observed_flag` is covers.
fn update_highlight_styles(
    main_thread: &MainThread<'_>,
    host: Option<&DocumentHost>,
    document: NodeRef,
    is_observed_flag: u16,
    kinds: &[u8],
    covered: &[Covered<'_>],
) {
    let was_observed = has_flag(document, is_observed_flag);
    let is_observed = !covered.is_empty();
    set_flag(document, is_observed_flag, is_observed);
    let Some(host) = host.filter(|_| was_observed || is_observed) else {
        return;
    };
    // NB: The style engine restyles the elements that start or stop showing the highlight, which
    //     are the only ones whose highlight styles a style update keeps.
    let mut elements = ObservingElements {
        main_thread,
        style_nodes: Vec::new(),
    };
    for covered in covered {
        elements.record_covered(covered);
    }
    for &kind in kinds {
        let change = StyleChange::SetHighlightObservingElements {
            kind,
            nodes: elements.style_nodes.as_slice().into(),
        };
        queue_change_of_document(host, document, change);
    }
}

fn custom_highlight_static_ranges_may_have_changed(document: NodeRef) -> bool {
    has_flag(document, DOCUMENT_HIGHLIGHT_CUSTOM_OBSERVERS_READ_STATIC_RANGES)
        && highlights_of(&document).is_some_and(|highlights| {
            highlights.custom_highlight_observers_character_data_version.get() != character_data_version(document)
        })
}

/// The DOCUMENT_HIGHLIGHT_*_STYLE_NEEDS_UPDATE flags of the highlights of `document` whose elements are to be found
/// again.
fn highlight_styles_that_need_update(document: NodeRef) -> u16 {
    let core = document.document_core();
    // NB: Inserted or moved content can enter a selection without moving its boundary points, so a change to the tree,
    //     which moves its version, leaves every highlight style needing an update. Rather than every change marking
    //     them, they need one once the version moved since they last were brought up to date.
    let mut flags = if core.highlight_styles_dom_tree_version().get() != dom_tree_version(document) {
        DOCUMENT_HIGHLIGHT_ALL_STYLES_NEED_UPDATE
    } else {
        core.highlight_flags().get() & DOCUMENT_HIGHLIGHT_ALL_STYLES_NEED_UPDATE
    };
    if custom_highlight_static_ranges_may_have_changed(document) {
        flags |= DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE;
    }
    flags
}

/// Whether a style update of `document` has highlight styles to bring up to date.
pub(crate) fn needs_highlight_style_update(document: NodeRef) -> bool {
    let core = document.document_core();
    // NB: An editing command's action leaves the selection's highlight style for after it, so no read in the action
    //     waits for it.
    let ignored_flags = match core.has_editing_flag(DOCUMENT_EDITING_RUNNING_COMMAND_ACTION) {
        true => DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE,
        false => 0,
    };
    highlight_styles_that_need_update(document) & !ignored_flags != 0
}

/// Finds the elements whose style each highlight of `document` that moved since the last call affects, and hands them to
/// the style engine.
pub(crate) fn update_styles_of_moved_highlights(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    if highlight_styles_that_need_update(document) != 0 {
        flush_deferred_style_change_event(main_thread, document);
    }
    let core = document.document_core();
    let host = core.style_engine_host();

    // OPTIMIZATION: Whatever moves what shows a highlight notes that it needs an update, so one that needs none has
    //               nothing to collect.
    let flags = highlight_styles_that_need_update(document);
    core.highlight_styles_dom_tree_version().set(dom_tree_version(document));
    set_flag(document, flags, true);
    let take = |flag: u16| {
        set_flag(document, flag, false);
        flags & flag != 0
    };

    // NB: Editing commands temporarily select content to restore its formatting. Style reads
    //     during the action must not activate selection styles throughout the document for these
    //     intermediate ranges. Observe the final selection after the action, including in input
    //     event handlers. Explicit ::selection queries can still compute their style on demand.
    if !core.has_editing_flag(DOCUMENT_EDITING_RUNNING_COMMAND_ACTION)
        && take(DOCUMENT_HIGHLIGHT_SELECTION_STYLE_NEEDS_UPDATE)
    {
        update_highlight_styles(
            main_thread,
            host,
            document,
            DOCUMENT_HIGHLIGHT_SELECTION_STYLE_IS_OBSERVED,
            &[SELECTION_PSEUDO_KIND],
            &covered_by_selection(main_thread, document),
        );
    }
    if take(DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_NEEDS_UPDATE) {
        update_highlight_styles(
            main_thread,
            host,
            document,
            DOCUMENT_HIGHLIGHT_SEARCH_TEXT_STYLE_IS_OBSERVED,
            &[SEARCH_TEXT_PSEUDO_KIND, SEARCH_TEXT_CURRENT_PSEUDO_KIND],
            &covered_by_search_text(main_thread, document),
        );
    }
    if take(DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_NEEDS_UPDATE) {
        update_highlight_styles(
            main_thread,
            host,
            document,
            DOCUMENT_HIGHLIGHT_SPELLING_ERROR_STYLE_IS_OBSERVED,
            &[SPELLING_ERROR_PSEUDO_KIND],
            &covered_by_spelling_errors(main_thread, document),
        );
    }
    if take(DOCUMENT_HIGHLIGHT_CUSTOM_STYLE_NEEDS_UPDATE) {
        update_custom_highlight_styles(main_thread, host, document);
    }
}
