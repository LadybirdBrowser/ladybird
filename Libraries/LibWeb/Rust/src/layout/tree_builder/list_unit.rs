/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The child list of a box that keeps its box, built again: the planner plans the list as a fresh build plans it, but
//! keeps the boxes of the children that stay as they are, without walking below them. The plan is then reconciled with
//! the boxes the list had: the anonymous boxes the list makes again take over the ones it had where they hold the same
//! kept boxes, every box the list no longer has goes, before any new box is bound to its node, and the new boxes are
//! committed as a fresh build commits them, labeled in pre-order between the boxes the list kept.

use super::planned_build::{UnitCommit, commit_plan, run_post_commit_events};
use super::*;
use crate::layout::counters::CounterOwner;
use crate::layout::layout_node_arena::PlannedLinks;
use crate::layout::tree_plan::box_fact;
use crate::layout::tree_plan::planner::{ListWindow, PlanContext, Planner, SubtreePlan, UnitPlanning};

/// Where in the tree the box whose child list a build plans again is, as the walk that plans the list needs to know.
pub(super) struct UnitPlace {
    /// Whether the box is the viewport, whose list is the box of the document element and those of the top layer.
    pub(super) is_viewport: bool,
    /// Whether the box is inside an `<svg>`, and not inside a `<foreignObject>` in it.
    pub(super) has_svg_root: bool,
    /// The boxes above the box, outermost first.
    pub(super) ancestor_rows: Vec<NodeSlotId>,
    /// The marked nodes whose boxes go in the list, each once: see `bounded_window`.
    pub(super) marked_children: Vec<StyleNodeID>,
}

/// Plans the child list of `root`, the box of `element`, again, and reconciles the list with the boxes it had.
pub(super) fn update_child_list(
    host: &mut TreeBuilderHost<'_>,
    state: &mut TreeBuilderState,
    root: LayoutNode,
    element: StyleNodeID,
    place: &UnitPlace,
) {
    // NB: The first letter of a box at or above the list may move with the list, so it is split out again once the
    //     build is over, where the list changed at or before it.
    let is_element = !place.is_viewport;
    let mut first_letter_owners = Vec::new();
    host.arena().with_style_store(|engine| {
        if !is_element {
            return;
        }
        first_letter_owners.extend(
            first_letter_owners_at_or_above(engine, element)
                .filter(|owner| !state.first_letter_owners_to_split_again.contains(owner)),
        );
    });
    // NB: The list is planned from the box's style, which a style change of the element left to the build.
    let reasons = host.arena().layout_tree_update_reuse_reasons(element);
    let restyled = reasons
        & (layout_tree_update_reuse_reason::PSEUDO_ELEMENT_CHANGE | layout_tree_update_reuse_reason::RESTYLE)
        != 0;
    let mut lays_out_children_another_way = false;
    if is_element {
        let host_calls = host.host_calls();
        let arena = host.arena_mut();
        let layout_before = arena.layout_children_were_built_for(root);
        // NB: The host may have installed the style in the list's box alone, and left the anonymous boxes to the build.
        if !arena.install_published_style_in_kept_box(host_calls, element, root) && restyled {
            arena.reinherit_anonymous_descendants(host_calls, root);
        }
        lays_out_children_another_way = arena.layout_children_were_built_for(root) != layout_before;
        if lays_out_children_another_way {
            take_fresh_box_kind(host_calls, arena, root, element);
        }
        // NB: What the box derives from where it is follows its style too: an absolutely positioned box is no flex item.
        let parent = arena.data(root).parent.get();
        if reasons & layout_tree_update_reuse_reason::RESTYLE != 0 && !parent.is_invalid() {
            arena.note_kept_child_moved(parent, root);
        }
    }
    let mut unit = UnitPlanning {
        keeps_pseudo_element_boxes: !restyled,
        fresh_from_entry: u32::MAX,
        verifies_kept_boxes: cfg!(debug_assertions) || kept_box_verification_is_enabled(),
        window: bounded_window(host, root, element, reasons, &place.marked_children),
    };
    let mut plan = plan_child_list(host, root, element, unit, place);
    // NB: A block that goes among the inline boxes of the list wraps the boxes before the window too, or those after it
    //     where it goes before the box the window ends at.
    if unit.window.is_some_and(|window| {
        plan.tree.moved_stand_in
            || window
                .end
                .is_some_and(|end| plan.tree.node(root).last_child() != host.arena().bound_row(end))
    }) {
        let free_slots = plan.discard();
        host.arena_mut().give_back_free_slots(free_slots);
        unit.window = None;
        plan = plan_child_list(host, root, element, unit, place);
    }
    // NB: Counters and quotes are resolved for the new boxes alone, so a new box that changes them before a kept one,
    //     or one the list no longer has, has every entry after it built again, which resolves them again. A window
    //     that ends before kept boxes changes them for those too, and the whole list, planned again, tells from where.
    //     A list item that comes, goes or changes moves the `list-item` value of the kept boxes after it, which are
    //     only built again where one of them shows a counter value: the others keep the values they had, which the
    //     document is told, so that a box that shows one later is not built from them.
    let mut keeps_stale_list_item_counters;
    loop {
        let mut stale_from_entry = None;
        let fresh_from_entry = [
            first_entry_after_changed_generated_content(host, element, &plan, &mut stale_from_entry),
            first_entry_after_dropped_generated_content(host, root, element, &plan, unit.window, &mut stale_from_entry),
        ]
        .into_iter()
        .flatten()
        .min();
        let Some(fresh_from_entry) = fresh_from_entry else {
            keeps_stale_list_item_counters = stale_from_entry.is_some();
            break;
        };
        keeps_stale_list_item_counters = stale_from_entry.is_some_and(|stale| stale < fresh_from_entry);
        let free_slots = plan.discard();
        host.arena_mut().give_back_free_slots(free_slots);
        let window_ends_before_kept_boxes = unit.window.is_some_and(|window| window.end.is_some());
        unit.window = None;
        if !window_ends_before_kept_boxes {
            unit.fresh_from_entry = fresh_from_entry;
        }
        plan = plan_child_list(host, root, element, unit, place);
        if !window_ends_before_kept_boxes {
            break;
        }
    }
    // NB: The report goes ahead of those of the boxes the list builds, which tell the document where a counter value
    //     shows.
    if keeps_stale_list_item_counters && is_element {
        state.reports.push(crate::layout::commit::FfiCommitMessage::new(
            element.raw(),
            crate::layout::commit::FfiCommitMessageKind::ListItemCountersLeftStale,
        ));
    }
    // NB: The quotes of the new boxes read the depth before the list from the boxes the builds before made.
    let entry = match unit.window.and_then(|window| window.start) {
        Some(start) => Some(start),
        None => (!place.is_viewport).then_some(element),
    };
    let arena = host.arena();
    let mut quotes = UnitQuotes {
        arena,
        cursor: &mut state.quote_depth_cursor,
        entry,
        lost_its_place: false,
    };
    arena.with_style_store(|engine| plan.fill_generated_content(engine, arena, &mut quotes));
    if quotes.lost_its_place {
        state.asks_for_every_box_again = true;
    }
    let first_letters: Vec<NodeSlotId> = first_letter_owners
        .iter()
        .map(|&owner| host.arena().bound_pseudo_element_row(owner, GENERATED_FOR_FIRST_LETTER))
        .collect();
    let changed_at_or_before = reconcile(
        host,
        state,
        root,
        plan,
        unit.window,
        lays_out_children_another_way,
        &first_letters,
    );
    // NB: A style change of the list's box, or of its pseudo-elements, may change the style the first letter derives.
    for (owner, changed) in first_letter_owners.into_iter().zip(changed_at_or_before) {
        if restyled || changed {
            state.first_letter_owners_to_split_again.push(owner);
        }
    }
}

/// Gives `root`, the box of `element` that the list it is an entry of kept, the kind a fresh build gives it: a box that
/// came to lay out its children another way may be of another kind.
fn take_fresh_box_kind(host_calls: HostCalls<'_>, arena: &mut LayoutNodeArena, root: LayoutNode, element: StyleNodeID) {
    let kind = arena.data(root).kind.get();
    if !matches!(kind, NodeKind::BlockContainer | NodeKind::Box) {
        return;
    }
    let Some(fresh_kind) =
        arena.with_style_store(|engine| crate::layout::tree_plan::planner::fresh_box_kind(engine, arena, element))
    else {
        return;
    };
    if fresh_kind != kind {
        assert!(
            matches!(fresh_kind, NodeKind::BlockContainer | NodeKind::Box),
            "a kept box becomes one of another kind only where just the layout of its children differs"
        );
        arena.write_shape(root).set_kind(fresh_kind);
        arena.notify_shell_of_style_change(host_calls, root, false);
    }
}

/// The elements at or above `element` that style a first letter, innermost first. The first letter of each may move
/// with the child list of the box of `element`.
pub(super) fn first_letter_owners_at_or_above(
    engine: &RetainedState,
    element: StyleNodeID,
) -> impl Iterator<Item = StyleNodeID> + '_ {
    std::iter::successors(Some(element), |&current| {
        engine
            .assigned_slot_of(current)
            .or_else(|| engine.parent_element_or_host(current))
    })
    .filter(|&current| engine.has_published_first_letter_style(current))
}

/// Whether `LIBWEB_VERIFY_KEPT_LAYOUT_BOXES=1` asks the walk to check every box it keeps against a fresh build, read once.
fn kept_box_verification_is_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("LIBWEB_VERIFY_KEPT_LAYOUT_BOXES").is_ok_and(|value| value == "1"))
}

/// What the quotes of a child list planned again read of the boxes the builds before made: the depth before the list,
/// from the walk of the document the build goes along, and what each box the list keeps does to it.
struct UnitQuotes<'a> {
    arena: &'a LayoutNodeArena,
    cursor: &'a mut Option<crate::layout::quote_depth::QuoteDepthCursor>,
    /// The node the walk of the list starts at, or none where the list is the viewport's, which nothing precedes.
    entry: Option<StyleNodeID>,
    /// Whether the walk of the document is past the list already, which only a build of the whole tree tells again.
    lost_its_place: bool,
}

impl crate::layout::tree_plan::content_items::RetainedQuotes for UnitQuotes<'_> {
    fn entry_depth(&mut self) -> u32 {
        let Some(entry) = self.entry else {
            return 0;
        };
        if let Some(depth) = self
            .cursor
            .as_mut()
            .and_then(|cursor| cursor.depth_before_node(self.arena, entry))
        {
            return depth;
        }
        *self.cursor = None;
        self.lost_its_place = true;
        0
    }

    fn after_kept_element(&mut self, element: StyleNodeID, depth: u32) -> u32 {
        crate::layout::quote_depth::QuoteDepthCursor::depth_after_subtree(self.arena, element, depth)
    }

    fn after_kept_pseudo_element(&mut self, element: StyleNodeID, generated_for: u8, depth: u32) -> u32 {
        crate::layout::quote_depth::pseudo_element_quote_transfer(self.arena, element, generated_for).apply(depth)
    }
}

/// Whether the child list of `root`, the box of `element`, may change in part, planned from a window of it, as far as
/// the list's box tells: it is a block container, a box, a list item or an inline box, whose list holds blocks or inline
/// content, and no button, part of a table, shadow host, slot, SVG element, element whose clip path is an SVG resource
/// or element whose contents are skipped, nor the parent of the text a writing suggestion is in. The anonymous boxes
/// of a box that lays its contents out in some, and the lists of shadow hosts and slots, which hold nodes of other
/// parents, need the whole list.
fn list_may_change_in_part(host: &TreeBuilderHost<'_>, root: LayoutNode, element: StyleNodeID) -> bool {
    let arena = host.arena();
    let root_data = arena.data(root);
    let children_are_inline = node_facts::has_flag(root_data, NodeFlag::ChildrenAreInline);
    if !matches!(
        root_data.kind.get(),
        NodeKind::BlockContainer | NodeKind::Box | NodeKind::ListItemBox | NodeKind::InlineNode
    ) || (root_data.kind.get() == NodeKind::InlineNode && !children_are_inline)
        || node_facts::has_flag(root_data, NodeFlag::UsesButtonLayout)
        || is_tabular_container(host, root)
    {
        return false;
    }
    arena.with_style_store(|engine| {
        engine.shadow_root_of(element).is_none()
            && engine.assigned_node_count(element) == 0
            && engine.element_adjustment_facts(element)
                & (element_adjustment_fact::IS_SVG_ELEMENT | element_adjustment_fact::IS_SVG_SWITCH_ELEMENT)
                == 0
            && arena
                .style_node_svg_attribute_facts(element)
                .style_references()
                .mask_reference_atom
                == 0
            && arena.style_node_css_box_mask_layer_references(element).is_empty()
            && arena
                .style_node_svg_attribute_facts(element)
                .style_references()
                .clip_path_reference_atom
                == 0
            && engine
                .element_published_box_facts(element)
                .is_some_and(|facts| facts.content_visibility == content_visibility::VISIBLE)
            && arena
                .writing_suggestion()
                .is_none_or(|suggestion| engine.text_parent(suggestion.text) != Some(element))
    })
}

/// Where a change of the list of `root`, the box of `element`, lies in it: at a box of the list, right after one, or
/// before every box of it.
#[derive(Clone, Copy)]
enum ListChangeAt {
    Box(NodeSlotId),
    After(NodeSlotId),
    Start,
}

/// The part of the child list of `root`, the box of `element`, that the walk plans, where the list only gained or lost
/// children: from the last box the list keeps before the changes that is like the boxes of the list, blocks in a list
/// of blocks or inline-level boxes in a list of inline content, both in flow, or from the start of the list where none
/// is, to the first such box after them, or to the end of the list. In a list of inline content, the window may also
/// start at a text with more than white space. What a fresh walk decides after such a box reads nothing before it: a
/// block ends a run of inline content, and white space after an inline-level box or a text reads that box alone. A
/// block that goes among inline content wraps the boxes before the window, which the walk notes, and a change that moves
/// a counter or a quote depth moves them for the boxes after the window, which the plan tells: the list is then planned
/// whole. A new list item moves the `list-item` value of the list items after it, which the plan does not tell, so it
/// needs a window that runs to the end of the list. The lists `list_may_change_in_part` refuses need the whole list, as
/// does a window that would run from the start of the list to its end.
// OPTIMIZATION: A list that gains or loses a child among others then costs what changed, not what the list holds.
fn bounded_window(
    host: &TreeBuilderHost<'_>,
    root: LayoutNode,
    element: StyleNodeID,
    reasons: u8,
    marked_children: &[StyleNodeID],
) -> Option<ListWindow> {
    use layout_tree_update_reuse_reason::{CHILD_LIST_INSERTION, CHILD_LIST_REMOVAL};
    let arena = host.arena();
    if reasons == 0 || reasons & !(CHILD_LIST_INSERTION | CHILD_LIST_REMOVAL) != 0 {
        return None;
    }
    if !list_may_change_in_part(host, root, element) {
        return None;
    }
    let root_data = arena.data(root);
    let children_are_inline = node_facts::has_flag(root_data, NodeFlag::ChildrenAreInline);
    let marks = arena.layout_tree_update_marks();
    arena.with_style_store(|engine| {
        let parent_of = |node: StyleNodeID| match node.text_index() {
            Some(_) => engine.text_parent(node),
            None => engine.dom_parent(node),
        };
        // NB: The box a row of the list is, or is in, among the children of `root`.
        let child_of_root = |row: NodeSlotId| {
            let mut child = arena.list_entry_top_row(row);
            loop {
                let parent = arena.data(child).parent.get();
                if parent == root {
                    return Some(child);
                }
                if parent.is_invalid() || !arena.is_list_closure_wrapper(parent) {
                    return None;
                }
                child = parent;
            }
        };
        // NB: Whether a row of the list, neither an anonymous box the list made nor a pseudo-element box, is the box of
        //     a node that is still in the list.
        let row_stays = |row: NodeSlotId| {
            !node_facts::has_flag(arena.data(row), NodeFlag::Anonymous)
                && arena.dom_node_style_node(row).is_some_and(|node| {
                    arena.bound_row(node) == row
                        && (parent_of(node) == Some(element) || arena.layout_parent_with_box(node) == Some(element))
                })
        };
        // OPTIMIZATION: Where the first and the last box of the list, past its own pseudo-element boxes, are boxes of
        //               nodes that left it, the window runs from the start of the list to its end, see below, so the
        //               list is planned whole without each marked child and each box that left being looked at first.
        //               So it is where all children of the element were replaced.
        if reasons & CHILD_LIST_REMOVAL != 0 {
            let edge_box_left = |mut row: NodeSlotId, toward_end: bool| {
                while !row.is_invalid() && arena.data(row).generated_for.get() != 0 {
                    row = if toward_end {
                        arena.data(row).next_sibling.get()
                    } else {
                        arena.data(row).previous_sibling.get()
                    };
                }
                !row.is_invalid() && !arena.is_list_closure_wrapper(row) && !row_stays(row)
            };
            if edge_box_left(root_data.first_child.get(), true) && edge_box_left(root_data.last_child.get(), false) {
                return None;
            }
        }
        // NB: What the new boxes do to counters and quotes, and what the boxes that go did, is read once the walk
        //     planned them, see `first_entry_after_changed_generated_content`.
        let marked: HashSet<StyleNodeID> = marked_children.iter().copied().collect();
        let mut changes = Vec::new();
        let mut gains_list_item = false;
        for &child in marked_children {
            // NB: A node flattened into the list, such as a child of a `display: contents` child, needs the whole list.
            if parent_of(child) != Some(element) {
                return None;
            }
            if child.element_index().is_some() {
                if marks.generated_content_changed(child) || marks.list_item_changed(child) {
                    return None;
                }
                gains_list_item |= engine
                    .element_published_box_facts(child)
                    .is_some_and(|facts| facts.display.is_list_item());
            }
            let row = arena.bound_row(child);
            if !row.is_invalid()
                && let Some(box_of_row) = child_of_root(row)
            {
                changes.push(ListChangeAt::Box(box_of_row));
            }
            // NB: The new box goes after the box of the last child before it that has one in the list, or first in the
            //     list where none has one. A marked child before it without one finds that box itself.
            let mut previous = engine.previous_sibling_in_dom_order(child);
            loop {
                let Some(current) = previous else {
                    changes.push(ListChangeAt::Start);
                    break;
                };
                let row = arena.bound_row(current);
                if let Some(box_of_row) = (!row.is_invalid()).then(|| child_of_root(row)).flatten() {
                    changes.push(ListChangeAt::After(box_of_row));
                    break;
                }
                if marked.contains(&current) {
                    break;
                }
                previous = engine.previous_sibling_in_dom_order(current);
            }
        }
        // NB: The boxes of the nodes that left the list are still in it, and no mark names them.
        if reasons & CHILD_LIST_REMOVAL != 0 {
            for row in old_rows_between(arena, root_data.first_child.get(), NodeSlotId::INVALID) {
                // NB: The list's own pseudo-element boxes go first and last in it, outside every window.
                let data = arena.data(row.slot);
                if row.is_wrapper || data.generated_for.get() != 0 {
                    continue;
                }
                if row_stays(row.slot) {
                    continue;
                }
                changes.push(ListChangeAt::Box(child_of_root(row.slot)?));
            }
        }
        if changes.is_empty() {
            return None;
        }
        let changed_boxes: HashSet<NodeSlotId> = changes
            .iter()
            .filter_map(|change| match *change {
                ListChangeAt::Box(row) => Some(row),
                ListChangeAt::After(_) | ListChangeAt::Start => None,
            })
            .collect();
        // NB: A box in flow like the boxes of the list that the list keeps: the box of a child element of `element`, a
        //     child of `root`.
        let bounds = |row: NodeSlotId| {
            let data = arena.data(row);
            !node_facts::has_flag(data, NodeFlag::Anonymous)
                && data.generated_for.get() == 0
                && !changed_boxes.contains(&row)
                && arena.style_view(row).is_some_and(|style| {
                    let display = style.display();
                    (if children_are_inline {
                        display.is_inline_outside()
                    } else {
                        display.is_block_outside()
                    }) && !style.is_floating()
                        && !style.is_absolutely_positioned()
                })
                && arena.dom_node_style_node(row).is_some_and(|node| {
                    node.element_index().is_some()
                        && arena.bound_row(node) == row
                        && !marks.needs(node)
                        && engine.dom_parent(node) == Some(element)
                })
        };
        // NB: The nearest such box before the first change goes before every change, and the nearest one after the last
        //     change after every change, so the window runs between those two. It runs from the start of the list
        //     where no such box goes before the first change, and to its end where none goes after the last one.
        let position = |change: &ListChangeAt| match *change {
            ListChangeAt::Start => (0, 0, 0),
            ListChangeAt::Box(row) => (1, arena.node_pre_order_label(row), 0),
            ListChangeAt::After(row) => (1, arena.node_pre_order_label(row), 1),
        };
        let mut before = match changes.iter().min_by_key(|change| position(change))? {
            ListChangeAt::Box(row) => arena.data(*row).previous_sibling.get(),
            ListChangeAt::After(row) => *row,
            ListChangeAt::Start => NodeSlotId::INVALID,
        };
        let mut after = match changes.iter().max_by_key(|change| position(change))? {
            ListChangeAt::Box(row) | ListChangeAt::After(row) => arena.data(*row).next_sibling.get(),
            ListChangeAt::Start => root_data.first_child.get(),
        };
        let starts_window = |row: NodeSlotId| {
            bounds(row)
                || (children_are_inline
                    && !changed_boxes.contains(&row)
                    && !arena.text_has_source_range(row)
                    && arena.dom_node_style_node(row).is_some_and(|node| {
                        node.text_index().is_some()
                            && arena.bound_row(node) == row
                            && !marks.needs(node)
                            && engine.text_parent(node) == Some(element)
                            && !engine.text_is_ascii_whitespace(node)
                    }))
        };
        while !before.is_invalid() && !starts_window(before) {
            before = arena.data(before).previous_sibling.get();
        }
        while !after.is_invalid() && !bounds(after) {
            after = arena.data(after).next_sibling.get();
        }
        let (from_start, to_end) = (before.is_invalid(), after.is_invalid());
        // NB: The list's own pseudo-element boxes go first and last in it, and stay as they are, so a window that runs
        //     from the start of the list or to its end needs a list without them there. A window that runs from the
        //     start to the end is the whole list.
        let has_pseudo_element_box =
            |generated_for: u8| !arena.bound_pseudo_element_row(element, generated_for).is_invalid();
        if (from_start && to_end)
            || (gains_list_item && !to_end)
            || (from_start
                && (has_pseudo_element_box(GENERATED_FOR_BEFORE) || has_pseudo_element_box(GENERATED_FOR_MARKER)))
            || (to_end && has_pseudo_element_box(GENERATED_FOR_AFTER))
        {
            return None;
        }
        let start = if from_start {
            None
        } else {
            Some(arena.dom_node_style_node(before)?)
        };
        let end = if to_end {
            None
        } else {
            Some(arena.dom_node_style_node(after)?)
        };
        Some(ListWindow { start, end })
    })
}

fn plan_child_list(
    host: &mut TreeBuilderHost<'_>,
    root: LayoutNode,
    element: StyleNodeID,
    unit: UnitPlanning,
    place: &UnitPlace,
) -> SubtreePlan {
    let free_slots = host.arena_mut().take_free_slots();
    let arena = host.arena();
    arena.with_style_store(|engine| {
        Planner::plan_unit(
            engine,
            arena,
            root,
            element,
            place.is_viewport,
            unit,
            PlanContext {
                has_svg_root: place.has_svg_root,
                enclosing_ancestor_rows: &place.ancestor_rows,
                free_slots,
            },
        )
    })
}

/// The entry of the list from which every entry has to be planned afresh, where a new element before a kept box sets,
/// resets or increments a counter or opens or closes a quote: the entry after the first such element, or every entry
/// where a counter that counts down from its last item is reset in the list, whose start value counts the items before
/// the element too. An element whose box is built again only changes that where its style changed it, and a list item
/// box only changes what a kept box after it shows the `list-item` counter value of. Where it changes the `list-item`
/// value of kept boxes after it that show none, `stale_from_entry` is lowered to the entry after it.
fn first_entry_after_changed_generated_content(
    host: &TreeBuilderHost<'_>,
    element: StyleNodeID,
    plan: &SubtreePlan,
    stale_from_entry: &mut Option<u32>,
) -> Option<u32> {
    let last_kept_entry = plan.last_kept_entry?;
    let mut note_stale_after = |entry: u32| {
        if entry < last_kept_entry {
            *stale_from_entry = Some(stale_from_entry.map_or(entry + 1, |stale| stale.min(entry + 1)));
        }
    };
    let arena = host.arena();
    let marks = arena.layout_tree_update_marks();
    arena.with_style_store(|engine| {
        // NB: Read only for a list item, as it reads every child of the list.
        let resets_reversed_counter = std::cell::OnceCell::new();
        let resets_reversed_counter = || {
            *resets_reversed_counter.get_or_init(|| {
                (element.element_index().is_some() && engine.element_counter_reset_has_reversed_counter(element))
                    || engine.dom_children(element).any(|child| {
                        child.element_index().is_some() && engine.element_counter_reset_has_reversed_counter(child)
                    })
            })
        };
        // NB: Read once, as it reads the boxes of the kept entries.
        let last_showing = std::cell::OnceCell::new();
        let kept_entries_show_counter_values = |from: u32| {
            last_showing
                .get_or_init(|| last_kept_entry_showing_counter_value(arena, element, plan))
                .is_some_and(|last| last >= from)
        };
        let mut first = None;
        let mut increments_or_sets_counters = false;
        for &(entry, child) in &plan.fresh_element_entries {
            let Some(facts) = engine
                .element_published_box_facts(child)
                .filter(|facts| !facts.display.is_none())
            else {
                continue;
            };
            // NB: The box built again, or restyled and not kept, does to what follows what the old one did, unless the
            //     style changed it.
            if !arena.bound_row(child).is_invalid() && marks.may_build_box_again(child) {
                if marks.generated_content_changed(child)
                    || (marks.list_item_changed(child)
                        && (resets_reversed_counter() || kept_entries_show_counter_values(entry)))
                {
                    first.get_or_insert(entry);
                    increments_or_sets_counters = true;
                } else if marks.list_item_changed(child) {
                    note_stale_after(entry);
                }
                continue;
            }
            // NB: The children of a `display: contents` element are entries of the list of their own.
            if facts.display.is_contents() {
                if engine
                    .published_style_view(child, None)
                    .is_some_and(|style| style.affects_generated_content_state())
                {
                    first.get_or_insert(entry);
                    increments_or_sets_counters = true;
                }
                continue;
            }
            let effects = engine.subtree_generated_content_effects(child);
            // NB: A list item counts down the items before it in a reversed list.
            let increments = effects.increments_or_sets_counters
                || (facts.display.is_list_item()
                    && (resets_reversed_counter() || kept_entries_show_counter_values(entry)));
            if facts.display.is_list_item() && !increments {
                note_stale_after(entry);
            }
            if effects.has_element_with_unbalanced_quotes || effects.resets_counters || increments {
                first.get_or_insert(entry);
                increments_or_sets_counters |= increments;
            }
        }
        let first = first?;
        if increments_or_sets_counters && resets_reversed_counter() {
            return Some(0);
        }
        (first < last_kept_entry).then_some(first + 1)
    })
}

/// The first entry the list keeps after a box it no longer has that moved a counter or a quote depth, or was a list
/// item a kept box after it shows the `list-item` counter value of: the box of a node that left, or that has none now,
/// or of one whose style changed that. Another box built again for its node is the new entry's to answer for. A list
/// planned from `window` loses boxes inside it alone. Where a list item goes before kept boxes that show no counter
/// value, `stale_from_entry` is lowered to the first of them.
fn first_entry_after_dropped_generated_content(
    host: &TreeBuilderHost<'_>,
    root: LayoutNode,
    element: StyleNodeID,
    plan: &SubtreePlan,
    window: Option<ListWindow>,
    stale_from_entry: &mut Option<u32>,
) -> Option<u32> {
    let arena = host.arena();
    // NB: A window that runs to the end of a list that lost no children only gains boxes.
    if window.is_some_and(|window| window.end.is_none())
        && arena.layout_tree_update_reuse_reasons(element) & layout_tree_update_reuse_reason::CHILD_LIST_REMOVAL == 0
    {
        return None;
    }
    let last_kept = plan.kept_entries.last()?.1;
    let marks = arena.layout_tree_update_marks();
    let last_kept_label = arena.node_pre_order_label(last_kept);
    let last_showing = std::cell::OnceCell::new();
    let kept_entries_show_counter_values = |from: u32| {
        last_showing
            .get_or_init(|| last_kept_entry_showing_counter_value(arena, element, plan))
            .is_some_and(|last| last >= from)
    };
    let old_rows = match window {
        Some(window) => old_rows_between(
            arena,
            window
                .start
                .map_or_else(|| arena.data(root).first_child.get(), |start| arena.bound_row(start)),
            window.end.map_or(NodeSlotId::INVALID, |end| arena.bound_row(end)),
        ),
        None => old_rows_between(arena, arena.data(root).first_child.get(), NodeSlotId::INVALID),
    };
    let mut first_stale_label = None;
    let first_dropped_label = old_rows
        .filter(|row| {
            if row.is_wrapper
                || plan.tree.stands_in_for(row.slot)
                || arena.node_pre_order_label(row.slot) >= last_kept_label
            {
                return false;
            }
            let node = arena.dom_node_style_node(row.slot);
            let label = arena.node_pre_order_label(row.slot);
            // NB: The boxes after a window may show counter values the plan does not see.
            let kept_after_show_counter_values = || {
                window.is_some()
                    || plan
                        .kept_entries
                        .iter()
                        .find(|&&(_, kept)| arena.node_pre_order_label(kept) > label)
                        .is_some_and(|&(entry, _)| kept_entries_show_counter_values(entry))
            };
            if node.is_some_and(|node| marks.generated_content_changed(node)) {
                return true;
            }
            if node.is_some_and(|node| marks.list_item_changed(node)) && kept_after_show_counter_values() {
                return true;
            }
            // NB: A node that has no box now leaves with everything its box did.
            if node.is_some_and(|node| {
                plan.fresh_element_entries.iter().any(|&(_, fresh)| fresh == node)
                    && arena.with_style_store(|engine| {
                        engine
                            .element_published_box_facts(node)
                            .is_some_and(|facts| !facts.display.is_none())
                    })
            }) {
                return false;
            }
            match box_subtree_numbering(arena, row.slot) {
                BoxSubtreeNumbering::None => false,
                BoxSubtreeNumbering::CountersOrQuotes => true,
                BoxSubtreeNumbering::ListItems => {
                    let shows = kept_after_show_counter_values();
                    if !shows {
                        first_stale_label.get_or_insert(label);
                    }
                    shows
                }
            }
        })
        .map(|row| arena.node_pre_order_label(row.slot))
        .next();
    let first_kept_entry_after = |label| {
        plan.kept_entries
            .iter()
            .find(|&&(_, row)| arena.node_pre_order_label(row) > label)
            .map(|&(entry, _)| entry)
    };
    if let Some(stale) = first_stale_label.and_then(first_kept_entry_after) {
        *stale_from_entry = Some(stale_from_entry.map_or(stale, |entry| entry.min(stale)));
    }
    first_kept_entry_after(first_dropped_label?)
}

/// What a box subtree does to the numbering of what follows it.
enum BoxSubtreeNumbering {
    None,
    /// It holds list items, and changes no counter otherwise.
    ListItems,
    /// It moves a counter or a quote depth.
    CountersOrQuotes,
}

fn box_subtree_numbering(arena: &LayoutNodeArena, root: NodeSlotId) -> BoxSubtreeNumbering {
    use crate::layout::counters::style_resets_forward_list_item_counter;

    // A descendant's reset goes out of scope with the removed element. Require an element
    // above the reset too, since the root may be an anonymous wrapper around that element.
    let is_nested_element = |node| {
        node != root
            && arena.dom_node_style_node(node).is_some()
            && arena.dom_node_style_node(arena.data(node).parent.get()).is_some()
    };
    let mut numbering = BoxSubtreeNumbering::None;
    let mut only_nested_lists = !arena.may_have_counters_without_boxes;
    let rows = std::iter::successors(Some(root), |&row| {
        arena.next_node_in_layout_subtree_in_pre_order(root, row)
    });
    for row in rows {
        let data = arena.data(row);
        let Some(style) = node_facts::node_style_view(data) else {
            continue;
        };
        if style.affects_generated_content_state() {
            numbering = BoxSubtreeNumbering::CountersOrQuotes;
            only_nested_lists = only_nested_lists
                && is_nested_element(row)
                && style.counter_set().is_empty()
                && style.counter_increment().is_empty()
                && !style.content_opens_or_closes_quotes()
                && style.counter_reset().len() == 1
                && style_resets_forward_list_item_counter(style);
        }
        if style.display().is_list_item() {
            if matches!(numbering, BoxSubtreeNumbering::None) {
                numbering = BoxSubtreeNumbering::ListItems;
            }
            let parent = data.parent.get();
            only_nested_lists = only_nested_lists
                && row != root
                && arena.dom_node_style_node(row).is_some()
                && is_nested_element(parent)
                && node_facts::node_style_view(arena.data(parent)).is_some_and(style_resets_forward_list_item_counter);
        }
        if !only_nested_lists && matches!(numbering, BoxSubtreeNumbering::CountersOrQuotes) {
            return numbering;
        }
    }
    if !only_nested_lists || matches!(numbering, BoxSubtreeNumbering::None) {
        return numbering;
    }

    // A table wrapper also goes when its table gets a fresh box. Check the new table's counters too.
    if arena.data(root).kind.get() == NodeKind::TableWrapper {
        let Some(table) = arena.dom_node_style_node(arena.data(root).first_child.get()) else {
            return numbering;
        };
        if arena.with_style_store(|engine| {
            let effects = engine.subtree_generated_content_effects(table);
            effects.resets_counters
                || effects.increments_or_sets_counters
                || effects.has_element_with_unbalanced_quotes
                || engine
                    .element_published_box_facts(table)
                    .is_some_and(|facts| facts.display.is_list_item())
        }) {
            return numbering;
        }
    }
    BoxSubtreeNumbering::None
}

/// The last entry of the list whose kept box shows the value of a counter, which the `list-item` counter value a list
/// item before it moves, or `u32::MAX` where the list's own `::after` box shows one. The boxes of the entries from the
/// entry `from` on show one where this is `from` or later.
fn last_kept_entry_showing_counter_value(
    arena: &LayoutNodeArena,
    element: StyleNodeID,
    plan: &SubtreePlan,
) -> Option<u32> {
    let generated_content = arena.generated_content();
    if !generated_content.any_content_shows_counter_value() {
        return None;
    }
    if generated_content.shows_counter_value(CounterOwner {
        element,
        generated_for: crate::layout::node_data::GENERATED_FOR_AFTER,
    }) {
        return Some(u32::MAX);
    }
    let shows_counter_value = |row: NodeSlotId| {
        let generated_for = arena.data(row).generated_for.get();
        generated_for != 0
            && arena
                .node_style_node(row)
                .is_some_and(|element| generated_content.shows_counter_value(CounterOwner { element, generated_for }))
    };
    plan.kept_entries.iter().rev().find_map(|&(entry, kept)| {
        let mut shows = false;
        arena.for_each_node_in_layout_subtree_in_pre_order(kept, |row| shows |= shows_counter_value(row));
        shows.then_some(entry)
    })
}

/// What a row of the planned list is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlannedRole {
    /// The box of an entry the list keeps.
    Kept,
    /// An anonymous box the list makes around some of its entries.
    Wrapper,
    /// The new box of an entry.
    New,
}

/// A row of the planned list, as the plan links it.
#[derive(Clone, Copy)]
struct PlannedRow {
    slot: NodeSlotId,
    role: PlannedRole,
    depth: u32,
    parent: NodeSlotId,
    previous_sibling: NodeSlotId,
    next_sibling: NodeSlotId,
    first_child: NodeSlotId,
    last_child: NodeSlotId,
    flags: u32,
    facts: u32,
    kind: NodeKind,
    /// For a kept box, the box it was a child of.
    old_parent: NodeSlotId,
}

/// The rows of the planned list in pre-order: the children of the list's box, and those of the anonymous boxes the list
/// makes, down to the box of each entry.
fn read_planned_list(
    arena: &LayoutNodeArena,
    plan: &SubtreePlan,
    root: LayoutNode,
) -> (Vec<PlannedRow>, (NodeSlotId, NodeSlotId)) {
    let tree = &plan.tree;
    let root_box = tree.node(root);
    let mut rows = Vec::new();
    let mut slot = root_box.first_child();
    let mut depth = 0;
    while !slot.is_invalid() {
        let (planned, is_kept) = tree.node_and_is_stand_in(slot);
        let role = if is_kept {
            PlannedRole::Kept
        } else if planned.has_flag(NodeFlag::Anonymous)
            && planned.generated_for() == 0
            && planned.kind() == NodeKind::BlockContainer
        {
            PlannedRole::Wrapper
        } else {
            PlannedRole::New
        };
        // NB: A box the list keeps stands in for a box whose children stay as they are.
        assert!(
            role != PlannedRole::Kept || planned.first_child().is_invalid(),
            "a child list planned again placed boxes below a box it keeps: kept {:?} {:?} child {:?} flags {:x} root {:?}",
            planned.kind(),
            arena.dom_node_style_node(slot),
            tree.node(planned.first_child()).kind(),
            tree.node(planned.first_child()).flags(),
            arena.data(root).kind.get(),
        );
        rows.push(PlannedRow {
            slot,
            role,
            depth,
            parent: planned.parent(),
            previous_sibling: planned.previous_sibling(),
            next_sibling: planned.next_sibling(),
            first_child: planned.first_child(),
            last_child: planned.last_child(),
            flags: planned.flags(),
            facts: planned.facts(),
            kind: planned.kind(),
            old_parent: if role == PlannedRole::Kept {
                arena.data(slot).parent.get()
            } else {
                NodeSlotId::INVALID
            },
        });
        if role == PlannedRole::Wrapper && !planned.first_child().is_invalid() {
            slot = planned.first_child();
            depth += 1;
            continue;
        }
        // Only a wrapper can have more rows of the list below it.
        let mut current = planned;
        while current.next_sibling().is_invalid() && depth != 0 {
            current = tree.node(current.parent());
            depth -= 1;
        }
        slot = current.next_sibling();
    }
    (rows, (root_box.first_child(), root_box.last_child()))
}

/// A row of the list as it was, with the box it was a child of.
#[derive(Clone, Copy)]
struct OldRow {
    slot: NodeSlotId,
    parent: NodeSlotId,
    is_wrapper: bool,
}

/// The old rows from `start` through its sibling `last` (or to the end of the list if invalid), in pre-order.
/// Only descend into the anonymous boxes the list made, see [`LayoutNodeArena::is_list_closure_wrapper`].
fn old_rows_between(arena: &LayoutNodeArena, start: NodeSlotId, last: NodeSlotId) -> impl Iterator<Item = OldRow> + '_ {
    let mut next = start;
    let mut depth = 0;
    std::iter::from_fn(move || {
        let slot = next;
        if slot.is_invalid() {
            return None;
        }
        let data = arena.data(slot);
        let is_wrapper = arena.is_list_closure_wrapper(slot);
        if is_wrapper && !data.first_child.get().is_invalid() {
            next = data.first_child.get();
            depth += 1;
        } else {
            let mut current = slot;
            let mut row = data;
            while row.next_sibling.get().is_invalid() && depth != 0 {
                current = row.parent.get();
                row = arena.data(current);
                depth -= 1;
            }
            next = if current == last {
                NodeSlotId::INVALID
            } else {
                row.next_sibling.get()
            };
        }
        Some(OldRow {
            slot,
            parent: data.parent.get(),
            is_wrapper,
        })
    })
}

/// The owners of counters of the first boxes the list keeps after each place where `planned` holds other boxes than
/// `old_rows`, what the list held before.
fn counter_owners_kept_after_changes(
    arena: &LayoutNodeArena,
    planned: &[PlannedRow],
    old_rows: &[OldRow],
) -> Vec<CounterOwner> {
    let mut previous = None;
    let previous_in_old_list: HashMap<NodeSlotId, Option<NodeSlotId>> = old_rows
        .iter()
        .filter(|row| !row.is_wrapper)
        .map(|row| (row.slot, previous.replace(row.slot)))
        .collect();
    let mut owners = Vec::new();
    let mut previous = None;
    let mut list_changed = false;
    for row in planned.iter().filter(|row| row.role != PlannedRole::Wrapper) {
        let previous = previous.replace(row.slot);
        list_changed |= previous_in_old_list.get(&row.slot) != Some(&previous);
        if row.role != PlannedRole::Kept || !list_changed {
            continue;
        }
        // NB: The top box of a table is its anonymous wrapper. The box of a text owns no counters.
        let mut slot = row.slot;
        if arena.data(slot).kind.get() == NodeKind::TableWrapper {
            slot = arena.data(slot).first_child.get();
        }
        let data = arena.data(slot);
        let generated_for = data.generated_for.get();
        if let Some(element) = arena.node_style_node(slot)
            && element.element_index().is_some()
            && (generated_for != 0 || !node_facts::has_flag(data, NodeFlag::Anonymous))
        {
            owners.push(CounterOwner { element, generated_for });
            list_changed = false;
        }
    }
    owners
}

/// The facts of a box's display that tell an anonymous box of a list from another.
const WRAPPER_KEY_FACTS: u32 = box_fact::INLINE_OUTSIDE
    | box_fact::FLOW_INSIDE
    | box_fact::FLEX_OR_GRID_INSIDE
    | box_fact::TABLE_INSIDE
    | box_fact::TABULAR_CONTAINER
    | box_fact::TABLE_NON_ROOT;

fn wrapper_matches(arena: &LayoutNodeArena, old: NodeSlotId, planned: &PlannedRow) -> bool {
    arena.data(old).kind.get() == planned.kind
        && arena.style_view(old).is_some_and(|style| {
            crate::layout::tree_plan::box_facts_of_style(style) & WRAPPER_KEY_FACTS == planned.facts & WRAPPER_KEY_FACTS
        })
}

/// How the child list of a box changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListChange {
    Unchanged,
    /// New boxes went into the list, and every box it had stays where it was.
    InsertedOnly,
    /// Boxes left the list, and every box it kept stays where it was.
    RemovedOnly,
    Restructured,
}

/// Reconciles the child list of `root` with `plan`, answering for each of the `watched` boxes whether the list changed at
/// or before it in pre-order, or it is not in the tree. Where `lays_out_children_another_way`, the children the list keeps
/// count as moved to another box.
fn reconcile(
    host: &mut TreeBuilderHost<'_>,
    state: &mut TreeBuilderState,
    root: LayoutNode,
    mut plan: SubtreePlan,
    window: Option<ListWindow>,
    lays_out_children_another_way: bool,
    watched: &[NodeSlotId],
) -> Vec<bool> {
    let (planned, (planned_first_child, planned_last_child)) = read_planned_list(host.arena(), &plan, root);
    let root_flags_before = host.data(root).flags.get();
    // NB: A list planned from a window starts at the box it keeps first, or at the start of the list. The list keeps the
    //     boxes before that as they are.
    let start = match window {
        Some(window) if window.start.is_some() => planned.first().expect("a window starts at a kept box").slot,
        _ => host.data(root).first_child.get(),
    };
    let before_start = if start.is_invalid() {
        NodeSlotId::INVALID
    } else {
        host.data(start).previous_sibling.get()
    };
    // NB: A window that ends at a box the list keeps keeps the boxes after it as they are.
    let end = window
        .and_then(|window| window.end)
        .map_or(NodeSlotId::INVALID, |end| host.arena().bound_row(end));
    let after_end = if end.is_invalid() {
        NodeSlotId::INVALID
    } else {
        host.data(end).next_sibling.get()
    };
    assert!(
        end.is_invalid()
            || planned
                .last()
                .is_some_and(|row| row.slot == end && row.role == PlannedRole::Kept && row.depth == 0),
        "a window ends at a box the list keeps"
    );
    let old_rows: Vec<_> = old_rows_between(host.arena(), start, end).collect();
    if !host.arena().has_no_counters() {
        state.counter_owners_kept_after_changes = counter_owners_kept_after_changes(host.arena(), &planned, &old_rows);
    }

    // The anonymous boxes the list makes again take over those it had: the one that held the first box below them the
    // list keeps, under the same parent, or else the next one under that parent, in the order of the list, that is
    // like it.
    let mut taken_over: HashMap<NodeSlotId, NodeSlotId> = HashMap::default();
    let mut taken: HashSet<NodeSlotId> = HashSet::default();
    let mut new_wrappers_with_kept_rows = HashSet::default();
    {
        let arena = host.arena();
        let old_wrappers: HashSet<NodeSlotId> = old_rows
            .iter()
            .filter(|row| row.is_wrapper)
            .map(|row| row.slot)
            .collect();
        // NB: Where the search for the next anonymous box under each parent goes on from, as an index into the old rows.
        let mut next_old_wrapper: HashMap<NodeSlotId, usize> = HashMap::default();
        for (index, wrapper) in planned.iter().enumerate() {
            if wrapper.role != PlannedRole::Wrapper {
                continue;
            }
            let parent = taken_over.get(&wrapper.parent).copied().unwrap_or(wrapper.parent);
            if parent != root && !taken.contains(&parent) {
                continue;
            }
            let first_kept = planned[index + 1..]
                .iter()
                .take_while(|row| row.depth > wrapper.depth)
                .find(|row| row.role == PlannedRole::Kept)
                .map(|row| row.slot);
            let anchored = first_kept
                .and_then(|kept_row| {
                    // NB: The rows are linked as the list had them until the planned links are written below.
                    let mut ancestor = kept_row;
                    loop {
                        let ancestor_parent = arena.data(ancestor).parent.get();
                        if ancestor_parent == parent {
                            return (ancestor != kept_row).then_some(ancestor);
                        }
                        if ancestor_parent == root || !old_wrappers.contains(&ancestor_parent) {
                            return None;
                        }
                        ancestor = ancestor_parent;
                    }
                })
                .filter(|old| {
                    old_wrappers.contains(old) && !taken.contains(old) && wrapper_matches(arena, *old, wrapper)
                });
            let candidate = anchored.or_else(|| {
                let start = next_old_wrapper.entry(parent).or_insert(0);
                let found = old_rows[*start..].iter().position(|old| {
                    old.is_wrapper
                        && old.parent == parent
                        && !taken.contains(&old.slot)
                        && wrapper_matches(arena, old.slot, wrapper)
                })?;
                *start += found + 1;
                Some(old_rows[*start - 1].slot)
            });
            if let Some(old) = candidate {
                taken_over.insert(wrapper.slot, old);
                taken.insert(old);
            } else if first_kept.is_some() {
                // This new wrapper sits directly under the root or a reused wrapper. It is
                // one of the new top rows below, but its subtree is not entirely new.
                new_wrappers_with_kept_rows.insert(wrapper.slot);
            }
        }
    }
    let map = |slot: NodeSlotId| taken_over.get(&slot).copied().unwrap_or(slot);
    let dropped: Vec<OldRow> = old_rows
        .iter()
        .filter(|row| !taken.contains(&row.slot) && !plan.tree.stands_in_for(row.slot))
        .copied()
        .collect();

    // A box has another list to paint once a row that stays goes to another parent, or to another place under the same
    // one. That's noted before the links change, since they tell which box it is.
    for (index, row) in planned.iter().enumerate() {
        let slot = map(row.slot);
        if row.role != PlannedRole::Kept && slot == row.slot {
            continue;
        }
        let previous_sibling = if index == 0 && !before_start.is_invalid() {
            before_start
        } else {
            map(row.previous_sibling)
        };
        let data = host.data(slot);
        if data.parent.get() != map(row.parent) || data.previous_sibling.get() != previous_sibling {
            host.arena_mut().note_enclosing_paint_order_change(slot);
        }
    }

    // The rows of the plan go to the arena. Nothing below binds them to their nodes yet.
    let descendant_count = adopt_planned_rows(host, &mut plan);

    // Every box the list no longer has goes, before the new boxes are bound to their nodes. A new box for the same node
    // takes over the fragments of the one that goes, as a box replaced in place does.
    // NB: A box that goes and moved the quote depth changes the quotes after its list, which only a build of the whole
    //     tree finds again.
    if dropped
        .iter()
        .any(|row| !row.is_wrapper && crate::layout::quote_depth::box_subtree_moves_quote_depth(host.arena(), row.slot))
    {
        state.asks_for_every_box_again = true;
    }
    // OPTIMIZATION: Absolutely positioned boxes that leave the box that contains them leave the rest of its layout as
    //               it was.
    //               So does an anonymous box that held only such boxes, as an absolutely positioned box that is
    //               inline-level in flow has among block-level siblings.
    let drops_contained_abspos_boxes_only = !dropped.is_empty() && {
        let arena = host.arena();
        let dropped_slots: HashSet<NodeSlotId> = dropped.iter().map(|row| row.slot).collect();
        let is_contained_abspos_box = |row: &OldRow| {
            !row.is_wrapper
                && (row.parent == root || dropped_slots.contains(&row.parent))
                && node_kind_is_node_with_style(arena.data(row.slot).kind.get())
                && node_facts::node_style_view(arena.data(row.slot))
                    .is_some_and(|style| style.position() == crate::css::css_enums::positioning::ABSOLUTE)
                && arena.containing_block_by_walking_ancestors(row.slot) == root
        };
        dropped.iter().all(|row| {
            if !row.is_wrapper {
                return is_contained_abspos_box(row);
            }
            row.parent == root
                && old_rows
                    .iter()
                    .filter(|child| child.parent == row.slot)
                    .all(|child| dropped_slots.contains(&child.slot) && is_contained_abspos_box(child))
        })
    };
    if drops_contained_abspos_boxes_only {
        for row in dropped.iter().filter(|row| !row.is_wrapper) {
            host.arena_mut().note_contained_abspos_child_removal(root, row.slot);
        }
    }
    // NB: Whether the list changed at or before each of the watched boxes, in pre-order: a box the list no longer has
    //     goes before it, or it has none in the tree.
    let mut changed_at_or_before: Vec<bool> = {
        let arena = host.arena();
        watched
            .iter()
            .map(|&row| {
                if row.is_invalid() || !arena.slot_is_live(row) || arena.data(row).parent.get().is_invalid() {
                    return true;
                }
                let label = arena.node_pre_order_label(row);
                dropped.iter().any(|old| arena.node_pre_order_label(old.slot) <= label)
            })
            .collect()
    };
    let fieldset_overflow = if host.data(root).kind.get() == NodeKind::FieldSetBox {
        dropped
            .iter()
            .filter(|row| row.parent == root && row.is_wrapper)
            .find_map(|row| {
                let style = host.style(row.slot)?;
                node_facts::node_is_fieldset_content_wrapper(host.data(row.slot), Some(style))
                    .then_some((style.overflow_x(), style.overflow_y()))
            })
    } else {
        None
    };
    let replaced_fragments = drop_list_rows(host, &dropped);

    // The list links its rows as the plan does, with the anonymous boxes it had in place of the ones that took them
    // over, whose rows go.
    {
        let arena = host.arena_mut();
        link_planned_list(
            arena,
            root,
            &planned,
            &map,
            (before_start, planned_first_child),
            (end, after_end, planned_last_child),
        );
        for &planned_wrapper in taken_over.keys() {
            let mut shape = arena.write_shape(planned_wrapper);
            shape.set_parent(NodeSlotId::INVALID);
            shape.set_previous_sibling(NodeSlotId::INVALID);
            shape.set_next_sibling(NodeSlotId::INVALID);
            shape.set_first_child(NodeSlotId::INVALID);
            shape.set_last_child(NodeSlotId::INVALID);
        }
    }
    if let Some((x, y)) = fieldset_overflow {
        let host_calls = host.host_calls();
        let arena = host.arena_mut();
        arena.update_layout_style(host_calls, root, |style, _| style.set_overflow(x, y));
        arena.refresh_has_scroll_offset_flag(root);
    }
    for (&planned_wrapper, &wrapper) in &taken_over {
        host.free_subtree(planned_wrapper);
        // NB: Whether an anonymous box is a flex or grid item depends on what it holds now.
        host.arena_mut().derive_flex_or_grid_item_flags(wrapper);
    }

    let unit = UnitCommit {
        taken_over: &taken_over,
        reused_wrappers: &taken,
        kept: &|slot| plan.tree.stands_in_for(slot),
    };
    commit_plan(host, state, root, &plan, descendant_count, false, Some(&unit));

    // Visit each child that its parent gained, whether the child is new or moved from another parent.
    let mut kept_moved = false;
    let mut new_top_rows = Vec::new();
    let mut changed_wrappers: HashSet<NodeSlotId> = HashSet::default();
    for row in &planned {
        let reused_parent = taken_over.get(&row.parent).copied();
        let parent = reused_parent.unwrap_or(row.parent);
        if row.role == PlannedRole::Kept {
            if row.old_parent == parent && !(lays_out_children_another_way && parent == root) {
                continue;
            }
            kept_moved = true;
            host.arena_mut().note_kept_child_moved(parent, row.slot);
        } else {
            // A reused anonymous wrapper stays under the same parent.
            if let Some(&wrapper) = taken_over.get(&row.slot) {
                if lays_out_children_another_way && parent == root {
                    kept_moved = true;
                    host.arena_mut().note_kept_child_moved(parent, wrapper);
                }
                continue;
            }
            if row.parent == root || reused_parent.is_some() {
                new_top_rows.push(row.slot);
            }
        }
        if taken.contains(&parent) {
            changed_wrappers.insert(parent);
        }
        // A move also changes the wrapper the child left.
        if row.role == PlannedRole::Kept && taken.contains(&row.old_parent) {
            changed_wrappers.insert(row.old_parent);
        }
    }
    let first_labeled = if before_start.is_invalid() {
        host.first_child(root)
    } else {
        map(planned[0].slot)
    };
    label_planned_list(host.arena_mut(), root, first_labeled, end, &taken);

    for (node, old_row, link, containing_block) in replaced_fragments {
        let arena = host.arena_mut();
        let new_row = arena.bound_row(node);
        if new_row.is_invalid() || !node_facts::kind_is_box(arena.data(new_row).kind.get()) {
            continue;
        }
        if let Some(link) = link {
            arena.set_committed_fragment_link(new_row, link, None);
        }
        if let Some(containing_block) = containing_block {
            arena.transfer_fragments_to_replacement_node(containing_block, old_row, new_row);
        }
    }

    // What the change invalidates: the new boxes of a list that only gained boxes, or the whole list.
    let children_are_inline_changed =
        (root_flags_before ^ host.data(root).flags.get()) & NodeFlag::ChildrenAreInline as u32 != 0;
    let change = if kept_moved || children_are_inline_changed {
        ListChange::Restructured
    } else if drops_contained_abspos_boxes_only && new_top_rows.is_empty() {
        ListChange::Unchanged
    } else if dropped.iter().any(|row| row.is_wrapper || row.parent != root) {
        ListChange::Restructured
    } else if !dropped.is_empty() && new_top_rows.is_empty() {
        ListChange::RemovedOnly
    } else if !dropped.is_empty() {
        ListChange::Restructured
    } else if new_top_rows.is_empty() {
        ListChange::Unchanged
    } else {
        ListChange::InsertedOnly
    };
    // NB: A new box goes before a watched box, or the list moved its boxes around.
    for (changed, &row) in changed_at_or_before.iter_mut().zip(watched) {
        *changed = *changed || change == ListChange::Restructured || !host.arena().slot_is_live(row) || {
            let label = host.arena().node_pre_order_label(row);
            new_top_rows
                .iter()
                .any(|&new_row| host.arena().node_pre_order_label(new_row) <= label)
        };
    }
    // NB: A new anonymous box that holds a kept box, at any depth, is not new as a whole: the kept box noted its move
    //     above.
    let first_fresh = state.fresh_subtree_roots.len();
    state.fresh_subtree_roots.extend(
        new_top_rows
            .iter()
            .copied()
            .filter(|row| !new_wrappers_with_kept_rows.contains(row)),
    );
    host.arena_mut()
        .note_new_layout_subtrees_attached(state.fresh_subtree_roots[first_fresh..].iter().copied());
    // An anonymous box that took another over and whose children changed lays out again, as its list's box does.
    for row in &dropped {
        if taken.contains(&row.parent) {
            changed_wrappers.insert(row.parent);
        }
    }
    for wrapper in changed_wrappers {
        host.arena_mut().note_child_list_restructured(wrapper);
    }
    invalidate_layout_for_list_change(host, state, root, change, &new_top_rows);
    if !new_top_rows.is_empty() {
        state.child_lists_that_gained_boxes.push((root, new_top_rows));
    }

    finish_planned_list(host, state, root, &plan);
    changed_at_or_before
}

/// Hands the rows of `plan` to the arena, where nothing binds them to their nodes yet, and answers how many there are.
fn adopt_planned_rows(host: &mut TreeBuilderHost<'_>, plan: &mut SubtreePlan) -> u64 {
    let mut descendant_count = 0;
    plan.for_each_plan(&mut |plan| descendant_count += plan.tree.row_count() as u64);
    let (filled, reused) = plan.take_rows();
    host.arena_mut()
        .give_back_free_slots(plan.tree.claims().take_free_slots());
    host.arena_mut().adopt_filled_chunks(filled, None);
    host.arena_mut().adopt_reused_rows(reused, None);
    plan.for_each_plan(&mut |plan| {
        for &(previous, next) in &plan.sibling_links_between_runs {
            host.arena_mut().link_planned_siblings(previous, next);
        }
    });
    descendant_count
}

/// Links the rows `planned` of the list of `root` as the plan links them, each as the row `map` answers for it: the
/// rows from `before_start`, the box before the first planned row that the list keeps as it is, or from the start of
/// the list, where the plan's first child goes first, to `end`, the box after which the list stays as it is, followed
/// by `after_end`, or to the end of the list, where the plan's last child goes last.
fn link_planned_list(
    arena: &mut LayoutNodeArena,
    root: LayoutNode,
    planned: &[PlannedRow],
    map: &dyn Fn(NodeSlotId) -> NodeSlotId,
    (before_start, planned_first_child): (NodeSlotId, NodeSlotId),
    (end, after_end, planned_last_child): (NodeSlotId, NodeSlotId, NodeSlotId),
) {
    let root_data = arena.data(root);
    let first_child = if before_start.is_invalid() {
        map(planned_first_child)
    } else {
        root_data.first_child.get()
    };
    let last_child = if end.is_invalid() {
        map(planned_last_child)
    } else {
        root_data.last_child.get()
    };
    if root_data.first_child.get() != first_child || root_data.last_child.get() != last_child {
        let mut shape = arena.write_shape(root);
        shape.set_first_child(first_child);
        shape.set_last_child(last_child);
    }
    for (index, row) in planned.iter().enumerate() {
        let slot = map(row.slot);
        let previous_sibling = if index == 0 && !before_start.is_invalid() {
            before_start
        } else {
            map(row.previous_sibling)
        };
        let next_sibling = if slot == end { after_end } else { map(row.next_sibling) };
        arena.link_planned_row(
            slot,
            PlannedLinks {
                parent: map(row.parent),
                previous_sibling,
                next_sibling,
                children: (row.role == PlannedRole::Wrapper).then(|| (map(row.first_child), map(row.last_child))),
            },
        );
        if slot != row.slot {
            const CHILDREN_ARE_INLINE: u32 = NodeFlag::ChildrenAreInline as u32;
            let flags = arena.data(slot).flags.get();
            let planned_flags = (flags & !CHILDREN_ARE_INLINE) | (row.flags & CHILDREN_ARE_INLINE);
            if flags != planned_flags {
                arena.write_shape(slot).set_flags(planned_flags);
            }
        }
    }
}

/// What the commit of a planned child list of `root` does once its rows are linked and labeled: the plan's events, the
/// quotes a new box moves, the fixup of the table the list is in, and what the walk reports.
fn finish_planned_list(
    host: &mut TreeBuilderHost<'_>,
    state: &mut TreeBuilderState,
    root: LayoutNode,
    plan: &SubtreePlan,
) {
    run_post_commit_events(host, plan);
    // NB: A new box that moves the quote depth changes the quotes after its list, which only a build of the whole tree
    //     finds again. The walk listed the elements it planned a new pseudo-element box with quotes for.
    let mut moves_quote_depth = false;
    plan.for_each_plan(&mut |plan| {
        moves_quote_depth = moves_quote_depth
            || plan.tree.quote_generators.iter().any(|&generator| {
                crate::layout::quote_depth::pseudo_element_boxes_move_quote_depth(host.arena(), generator)
            });
    });
    if moves_quote_depth {
        state.asks_for_every_box_again = true;
    }
    let table_roots: Vec<LayoutNode> = child_list_change_fixes_table_up_again(display_for_table_fixup(host, root))
        .then(|| nearest_table_root(host, root))
        .flatten()
        .into_iter()
        .collect();
    super::planned_build::finish_table_fixup(host, plan, table_roots);
    state.reports.extend(plan.reports_in_walk_order());
    state.reached_unstyled_element |= plan.reached_unstyled_element;
}

/// Marks for layout what the change `change` of the list of `root` invalidates: the new boxes `new_top_rows` of a list
/// that only gained boxes, or the list's box.
fn invalidate_layout_for_list_change(
    host: &mut TreeBuilderHost<'_>,
    state: &mut TreeBuilderState,
    root: LayoutNode,
    change: ListChange,
    new_top_rows: &[NodeSlotId],
) {
    // NB: The viewport's list holds the boxes of the top layer, whose changes no partial relayout confines.
    if change != ListChange::Unchanged && host.data(root).kind.get() == NodeKind::Viewport {
        state.layout_tree_update_escaped_rebuild_roots = true;
    }
    match change {
        ListChange::Unchanged => {}
        ListChange::InsertedOnly => state.rebuilt_subtree_roots.extend(new_top_rows.iter().copied()),
        // NB: Boxes that left the list leave the boxes that stay as they were, so the list's box lays out again with them.
        ListChange::RemovedOnly => host
            .arena_mut()
            .set_needs_layout_update_for_child_list_change(root, true),
        ListChange::Restructured => {
            host.arena_mut().note_child_list_restructured(root);
            state.rebuilt_subtree_roots.push(root);
        }
    }
}

/// The fragments of a box that leaves its list, for a new box of the same node to take over: the node, the box, its
/// committed fragment link, and the box that holds the lines it was on.
type ReplacedFragments = (
    StyleNodeID,
    NodeSlotId,
    Option<crate::layout::fragment_tree::FragmentLink>,
    Option<NodeSlotId>,
);

/// Takes the boxes `dropped`, which their list no longer has, out of the tree, and frees them with their subtrees: what
/// they painted is damaged, and what a new box of the same node takes over of their fragments is answered. The rows of
/// the list around them are left to the caller to link again.
fn drop_list_rows(host: &mut TreeBuilderHost<'_>, dropped: &[OldRow]) -> Vec<ReplacedFragments> {
    let mut replaced_fragments = Vec::new();
    if !dropped.is_empty() {
        let arena = host.arena_mut();
        if arena.paintable_row_count() > 0 {
            for row in dropped {
                arena.note_enclosing_paint_order_change(row.slot);
            }
        }
        for row in dropped {
            let data = arena.data(row.slot);
            if !node_facts::kind_is_box(data.kind.get()) {
                continue;
            }
            let Some(node) = arena.dom_node_style_node(row.slot) else {
                continue;
            };
            if arena.bound_row(node) != row.slot {
                continue;
            }
            let containing_block = arena.containing_block_by_walking_ancestors(row.slot);
            let has_lines = !containing_block.is_invalid() && {
                let paintable_rows = arena.paintable_rows();
                paintable_rows.paintable_row_is_populated(containing_block)
                    && crate::painting::node_painting::has_lines(&paintable_rows, containing_block)
            };
            let link = arena.take_committed_fragment_link(row.slot);
            if link.is_some() || has_lines {
                replaced_fragments.push((node, row.slot, link, has_lines.then_some(containing_block)));
            }
        }
        for row in dropped {
            let mut shape = arena.write_shape(row.slot);
            shape.set_parent(NodeSlotId::INVALID);
            shape.set_previous_sibling(NodeSlotId::INVALID);
            shape.set_next_sibling(NodeSlotId::INVALID);
            if row.is_wrapper {
                shape.set_first_child(NodeSlotId::INVALID);
                shape.set_last_child(NodeSlotId::INVALID);
            }
        }
        for row in dropped {
            let host_calls = host.host_calls();
            host_calls.retire_subtree(host.arena_mut(), row.slot);
        }
    }
    replaced_fragments
}

/// Labels the new rows of the list `root` planned again in pre-order, from `first` up to `last`, a box the list kept, or
/// to the end of the list: each run of new rows between two rows that keep their labels, the boxes the list kept with
/// their subtrees and the anonymous boxes that took over others, takes labels between theirs. Where a run does not fit,
/// the subtree of `root`, or of an ancestor, is labeled again.
fn label_planned_list(
    arena: &mut LayoutNodeArena,
    root: LayoutNode,
    first: NodeSlotId,
    last: NodeSlotId,
    taken: &HashSet<NodeSlotId>,
) {
    let end = arena.pre_order_label_of_subtree_successor(root);
    let mut lower = arena.node_pre_order_label(root);
    let mut run = Vec::new();
    let mut fits = true;
    let mut cursor = first;
    while !cursor.is_invalid() && fits {
        let node = cursor;
        // NB: A new row is unlabeled as the arena adopts it, and every other row below the root has a label.
        let is_new = arena.node_pre_order_label(node) == 0;
        let is_kept = !is_new && !taken.contains(&node);
        let keeps_label = !is_new;
        if keeps_label {
            let label = arena.node_pre_order_label(node);
            fits = arena.label_rows_between(&run, lower, label, true);
            run.clear();
            lower = label;
            if node == last {
                break;
            }
        } else {
            run.push(node);
        }
        // NB: The rows below a kept box keep their labels with it.
        let descends = !is_kept;
        if is_kept {
            lower = arena.last_pre_order_label_of_subtree(node);
        }
        let first_child = arena.data(node).first_child.get();
        cursor = if descends && !first_child.is_invalid() {
            first_child
        } else {
            let mut current = node;
            loop {
                let next = arena.data(current).next_sibling.get();
                if !next.is_invalid() {
                    break next;
                }
                current = arena.data(current).parent.get();
                if current == root {
                    break NodeSlotId::INVALID;
                }
            }
        };
    }
    if fits {
        fits = arena.label_rows_between(&run, lower, end, false);
    }
    if !fits {
        arena.spread_pre_order_labels_below(root);
    }
}

/// Splits the first letter of `owner`, a box planned fresh or one whose `::first-letter` a child list planned again may
/// have moved, out of its text again: the split there was goes, its text renders whole again, and the letter is looked
/// for anew. A letter of generated content, which comes before everything a list holds, stays where it is.
pub(super) fn split_first_letter_again(host: &mut TreeBuilderHost<'_>, owner: StyleNodeID) {
    let owner_row = host.arena().bound_row(owner);
    if owner_row.is_invalid() || !node_facts::kind_is_block_container(host.data(owner_row).kind.get()) {
        return;
    }
    let first_letter = host.arena().bound_pseudo_element_row(owner, GENERATED_FOR_FIRST_LETTER);
    if !first_letter.is_invalid() {
        let remainder = host.next_sibling(first_letter);
        let remainder_kind = (!remainder.is_invalid()).then(|| host.data(remainder).kind.get());
        let letter = host.first_child(first_letter);
        let whole = if remainder_kind == Some(NodeKind::TextNode) && host.arena().text_has_source_range(remainder) {
            let Some(text) = host.arena().node_style_node(remainder) else {
                return;
            };
            let whole = host.create_text_box(text);
            host.arena_mut().enroll_built_text_rows_for_content_sync(&[whole]);
            whole
        } else if remainder_kind == Some(NodeKind::GeneratedTextNode)
            && !letter.is_invalid()
            && host.data(letter).kind.get() == NodeKind::GeneratedTextNode
        {
            // NB: A letter split out of generated text goes back into one generated text with the text after it.
            let mut source = host
                .arena()
                .published_text_source(letter, false)
                .data
                .to_utf16()
                .into_owned();
            source.extend_from_slice(&host.arena().published_text_source(remainder, false).data.to_utf16());
            host.stamp_generated_text_box(&source)
        } else {
            return;
        };
        let parent = host.parent(first_letter);
        host.attach_child(parent, host.created(whole), remainder);
        host.arena_mut().detach_child(parent, remainder);
        host.free_subtree(remainder);
        host.arena_mut()
            .clear_pseudo_element_box(owner, GENERATED_FOR_FIRST_LETTER);
        host.arena_mut().detach_child(parent, first_letter);
        host.free_subtree(first_letter);
        host.arena_mut().note_child_list_restructured(parent);
        host.arena_mut()
            .set_needs_layout_update_for_child_list_change(parent, true);
    }
    if let FirstLetterSearch::Found(target) = find_first_letter_in_block(host, owner_row) {
        create_first_letter_boxes(host, owner, target);
        // NB: The box that holds the first letter now lays out again, as it would after any other change of its
        //     list.
        let first_letter = host.arena().bound_pseudo_element_row(owner, GENERATED_FOR_FIRST_LETTER);
        if !first_letter.is_invalid() {
            let parent = host.parent(first_letter);
            host.arena_mut().note_child_list_restructured(parent);
            host.arena_mut()
                .set_needs_layout_update_for_child_list_change(parent, true);
        }
    }
}
