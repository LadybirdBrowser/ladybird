/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Inserting nodes into a parent.
//! https://dom.spec.whatwg.org/#concept-node-insert

use std::borrow::Cow;

use super::adopt::adopt;
use super::cssom_view::document_element;
use super::element::CustomElementState;
use super::element::custom_element_state;
use super::element::is_custom;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_steps::ChildrenChangeKind;
use super::element_steps::WaitingOptions;
use super::element_steps::run_children_changed_steps;
use super::element_steps::run_class_insertion_steps;
use super::element_steps::run_common_insertion_steps;
use super::element_steps::run_insertion_steps;
use super::element_steps::run_post_connection_steps;
use super::hooks;
use super::id_map;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::has_display_contents;
use super::layout_invalidation::may_have_layout_box;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::links;
use super::links::SubtreeRoots;
use super::list_item_renumbering;
use super::mutation_observers::queue_a_tree_mutation_record;
use super::node_class::NODE_CLASS_HAS_POST_CONNECTION_STEPS;
use super::node_class::NodeClassId;
use super::node_core::CPP_NODE_STYLE_ARRIVAL_PENDING;
use super::node_core::NodeType;
use super::node_ref::NodeRef;
use super::node_ref::RawNodeRef;
use super::pre_insert::can_still_insert;
use super::range::{ReferenceChildIndex, adjust_live_ranges_for_insertion};
use super::remove::remove_all_children;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::slots::assign_slots_after_linking;
use super::steps::ConnectingSubtreeFacts;
use super::steps::ConnectionMode;
use super::steps::connecting_character_data_insertion_steps_do_nothing;
use super::steps::connecting_element_insertion_steps_do_nothing;
use super::steps::insertion_steps_do_nothing;
use super::steps::note_connected_auto_directionality;
use super::subtree_insertion_scope::SubtreeInsertionScope;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree::shadow_including_inclusive_descendants;
use super::tree::shadow_including_inclusive_descendants_from;
use super::tree_version::bump_dom_tree_version;
use crate::css::state_invalidation::invalidate_after_subtree_connecting;
use crate::css::style::arrivals::record_subtree_connecting;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::editing::algorithms::is_li;
use crate::html::custom_element_algorithms::try_to_upgrade;
use crate::html::custom_element_reactions::enqueue_a_custom_element_callback_reaction;
use crate::html::custom_element_registry::LifecycleCallback;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::focus::focused_area;
use crate::html::{keyboard_scroll, named_properties};
use crate::stage::MainThread;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;
use crate::stage::script_calls;

script_calls! {
    fn web_dom_run_content_scripts_whose_time_came(document: RawNodeRef);
}

/// Runs the content scripts of extensions that wait for `document` to come as far as it now has.
/// NB: Can run script.
pub(crate) fn run_content_scripts_whose_time_came(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_dom_run_content_scripts_whose_time_came(main_thread, document) };
}

/// What inserts nodes, which decides the steps of inserting that are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InsertionKind {
    /// The DOM's algorithms, which run every step.
    Dom,
    /// The HTML or XML parser, which inserts one node it has just created into a tree the style engine does not track.
    /// Script can hold such a tree, so observers, live ranges, collection caches and the post-connection steps are
    /// served, but the editing history, deferred style change events, the style engine's records, custom element
    /// reactions, layout tree marks and list numbering have nothing to do until the tree is tracked. The tree mutation
    /// record is queued only for an observer of tree mutations, DevTools or an assistive technology.
    Parser,
    /// The loader of a saved page, which puts a tree together again that was there when the page was saved. All that
    /// follows from where the nodes are is worked out, for the style engine and layout too. All that happens to a page
    /// because nodes are inserted happened before the page was saved and is left out: mutation records, children changed
    /// steps, post-connection steps, custom element reactions and the content scripts of extensions. Each class says
    /// what becomes of its insertion steps, see ClassStepsInLoadedPage. No script runs.
    LoadedPage,
}

impl InsertionKind {
    /// Whether the style engine and layout follow the tree that the nodes join, if it is connected.
    const fn is_into_rendered_tree(self) -> bool {
        matches!(self, Self::Dom | Self::LoadedPage)
    }

    /// Whether the page is to see what happens because nodes are inserted, and has not seen it before it was saved.
    pub(crate) const fn is_new_to_page(self) -> bool {
        matches!(self, Self::Dom | Self::Parser)
    }
}

/// The kind of insertion code is compiled for.
pub(crate) trait Inserter {
    const KIND: InsertionKind;
}

/// See InsertionKind::Dom.
enum DomInserter {}

impl Inserter for DomInserter {
    const KIND: InsertionKind = InsertionKind::Dom;
}

/// See InsertionKind::Parser.
enum ParserInserter {}

impl Inserter for ParserInserter {
    const KIND: InsertionKind = InsertionKind::Parser;
}

/// See InsertionKind::LoadedPage.
enum LoadedPageInserter {}

impl Inserter for LoadedPageInserter {
    const KIND: InsertionKind = InsertionKind::LoadedPage;
}

/// https://dom.spec.whatwg.org/#concept-node-insert
///
/// `nodes` are the nodes of step 1, which the caller collects with with_nodes_to_insert(). Answers which of them script
/// kept from joining `parent`.
pub(crate) fn insert(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    nodes: &[NodeRef],
    parent: NodeRef,
    child: Option<NodeRef>,
    suppress_observers: bool,
) -> LeftOut {
    // To insert a node node into a node parent before null or a node child, with an optional boolean suppressObservers
    // (default false):

    // 1. Let nodes be node’s children, if node is a DocumentFragment node; otherwise « node ».
    debug_assert!(node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE || nodes == [node]);

    // 2. Let count be nodes’s size.
    let count = nodes.len();

    // 3. If count is 0, then return.
    if count == 0 {
        return LeftOut::default();
    }

    // AD-HOC: The caller can have run script since it found child, see can_still_insert(). Nothing is inserted before a
    //         child that has left, and a DocumentFragment then keeps its children.
    if child.is_some_and(|child| child.parent() != Some(parent)) {
        return LeftOut(nodes.to_vec());
    }

    // 4. If node is a DocumentFragment node:
    //    1. Remove its children with suppressObservers set to true.
    if node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE {
        remove_all_children(main_thread, node, true);
    }
    begin_insertion(main_thread, parent, Some(node));
    hooks::prepare_to_change_children(main_thread, parent);

    //    2. Queue a tree mutation record for node with « », nodes, null, and null.
    //       NOTE: This step intentionally does not pay attention to suppressObservers.
    if node.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE {
        queue_a_tree_mutation_record(main_thread, node, &[], nodes, None, None);
    }

    // 5. If child is non-null:
    //    1. For each live range whose start node is parent and start offset is greater than child’s index: increase its
    //       start offset by count.
    //    2. For each live range whose end node is parent and end offset is greater than child’s index: increase its end
    //       offset by count.
    // NB: Done for each node as it joins parent, see insert_adopted_node(). Until then script can keep it from joining.

    insert_nodes::<DomInserter>(main_thread, parent, node, nodes, child, suppress_observers)
}

/// Calls `steps` with the nodes of step 1 of inserting. Only a fragment with more than one child
/// needs a list to root its children through removal. Reuse the caller's scratch list where it has one.
/// https://dom.spec.whatwg.org/#concept-node-insert
#[inline(always)]
pub(crate) fn with_nodes_to_insert<'host, T: MainThreadToken<'host>, R>(
    main_thread: &mut T,
    node: NodeRef,
    scratch: Option<&mut RootedNodes<'_>>,
    steps: impl FnOnce(&mut T, &[NodeRef]) -> R,
) -> R {
    // 1. Let nodes be node’s children, if node is a DocumentFragment node; otherwise « node ».
    if node.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE {
        return steps(main_thread, &[node]);
    }
    // NB: A single child stays rooted on the stack after removal from the fragment.
    let first = node.first_child();
    if first == node.last_child() {
        return steps(main_thread, first.as_slice());
    }

    let collect = |main_thread: &mut T, list: &mut RootedNodes<'_>| {
        let start = list.len();
        push_children(node, list);
        let result = steps(main_thread, &list.as_slice()[start..]);
        list.truncate(start);
        result
    };
    match scratch {
        Some(list) => collect(main_thread, list),
        None => with_rooted_nodes(main_thread, collect),
    }
}

/// Appends the children of `node` to `list`, in tree order.
pub(crate) fn push_children(node: NodeRef, list: &mut RootedNodes<'_>) {
    let mut children = node.children();
    while let Some(child) = children.next() {
        // Count the remaining children only when the list needs to grow.
        if list.len() == list.capacity() {
            list.reserve(1 + children.clone().count());
        }
        list.push(child);
    }
}

/// Inserts `node`, which the HTML or XML parser has just created, into `parent` before `child`, where the style engine
/// does not track `parent`'s tree, see InsertionKind::Parser.
/// https://dom.spec.whatwg.org/#concept-node-insert
pub(crate) fn parser_insert(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    parent: NodeRef,
    child: Option<NodeRef>,
) {
    // 1. Let nodes be node’s children, if node is a DocumentFragment node; otherwise « node ».
    // NB: The parser inserts no DocumentFragment.
    debug_assert!(node.node_type() != NodeType::DOCUMENT_FRAGMENT_NODE);
    let nodes = [node];

    // 2. Let count be nodes’s size.
    // 3. If count is 0, then return.
    // 4. If node is a DocumentFragment node: ...

    hooks::prepare_to_change_children(main_thread, parent);

    // 5. If child is non-null: ...
    // NB: Done as the node joins parent, see insert_adopted_node().

    insert_nodes::<ParserInserter>(main_thread, parent, node, &nodes, child, false);
}

/// Inserts `nodes`, which have no parent and are no DocumentFragment, into `parent` before null with suppressObservers
/// set to true, as inserting a DocumentFragment that holds them would, without making one no one can observe.
/// https://dom.spec.whatwg.org/#concept-node-insert
///
/// Answers which of `nodes` script kept from joining `parent`.
pub(crate) fn insert_as_children_of_unobservable_fragment(
    main_thread: &mut MayRunScript<'_>,
    nodes: &[NodeRef],
    parent: NodeRef,
) -> LeftOut {
    if nodes.is_empty() {
        return LeftOut::default();
    }
    begin_insertion(main_thread, parent, None);
    hooks::prepare_to_change_children(main_thread, parent);
    // NB: The parent stands in for the fragment.
    insert_nodes::<DomInserter>(main_thread, parent, parent, nodes, None, true)
}

/// Inserts `nodes`, the children that `root` had when its page was saved and the roots of complete subtrees, into `root`,
/// which has no children yet, see InsertionKind::LoadedPage. Answers whether `root` allows all of them as its children.
pub(super) fn insert_children_of_loaded_page(
    main_thread: &mut MayRunScript<'_>,
    root: NodeRef,
    nodes: &[NodeRef],
) -> bool {
    hooks::prepare_to_change_children(main_thread, root);
    // NB: The root stands in for the fragment.
    let left_out = insert_nodes::<LoadedPageInserter>(main_thread, root, root, nodes, None, true);
    left_out.0.is_empty()
}

/// The nodes of an insertion that script kept from joining the parent, which stay where script put them. For the steps
/// after, they are not among the nodes that were inserted.
#[derive(Default)]
pub(crate) struct LeftOut(Vec<NodeRef>);

impl LeftOut {
    /// Those of `nodes`, the nodes that were to be inserted, that have joined the parent.
    pub(crate) fn inserted_of<'a>(&self, nodes: &'a [NodeRef]) -> Cow<'a, [NodeRef]> {
        if self.0.is_empty() {
            return Cow::Borrowed(nodes);
        }
        // NB: The caller of the insertion keeps the nodes alive. Those left out are in the order of `nodes`.
        let mut left_out = self.0.iter().peekable();
        nodes
            .iter()
            .copied()
            .filter(|node| left_out.next_if_eq(&node).is_none())
            .collect()
    }
}

/// Steps 6 and on of inserting `node`, whose nodes are `nodes`, into `parent` before `child`.
/// https://dom.spec.whatwg.org/#concept-node-insert
fn insert_nodes<I: Inserter>(
    main_thread: &mut MayRunScript<'_>,
    parent: NodeRef,
    node: NodeRef,
    nodes: &[NodeRef],
    child: Option<NodeRef>,
    suppress_observers: bool,
) -> LeftOut {
    // 6. Let previousSibling be child’s previous sibling or parent’s last child if child is null.
    // AD-HOC: This is read right before the first node is inserted. Adopting a node comes first, and can take it from
    //         before child, or run script that changes the siblings.
    let sibling_before_insertion = || match child {
        Some(child) => child.previous_sibling(),
        None => parent.last_child(),
    };
    let mut previous_sibling = None;

    // NB: Set by the insertion steps below where a node they connected awaits its post-connection steps.
    let mut any_node_has_post_connection_steps = false;
    let mut left_out = LeftOut::default();
    let mut child_index = ReferenceChildIndex::default();

    // 7. For each node in nodes, in tree order:
    if let [only] = nodes
        && only.parent().is_none()
        && only.document() == parent.document()
    {
        // OPTIMIZATION: Adoption does nothing for a detached node in the same document.
        // NB: The parser keeps a node that the document does not allow as its child out on its own, see
        //     link_adopted_node().
        if I::KIND == InsertionKind::Parser || can_still_insert(main_thread, *only, parent, child) {
            previous_sibling = Some(sibling_before_insertion());
            insert_adopted_node::<I>(
                main_thread,
                parent,
                *only,
                child,
                None,
                &mut child_index,
                &mut any_node_has_post_connection_steps,
            );
        } else {
            left_out.0.push(*only);
        }
    } else {
        let scope =
            (I::KIND.is_into_rendered_tree() && parent.is_connected()).then(|| SubtreeInsertionScope::new(parent));
        let comes_alone = nodes == [node];
        for &node in nodes {
            // NB: Any other node than one that comes alone has a parent only where script inserted it meanwhile.
            if comes_alone || node.parent().is_none() {
                // 1. Adopt node into parent’s node document.
                adopt(main_thread, node, parent.document());
            }
            // NB: Script can run as node leaves its old parent and its old document, and in the steps of the nodes before
            //     it. A node that it leaves unable to join parent there stays where it is.
            if !can_still_insert(main_thread, node, parent, child) {
                left_out.0.push(node);
                continue;
            }
            // NB: Script can have moved parent to another document too. This runs none, as node has no parent.
            adopt(main_thread, node, parent.document());
            previous_sibling.get_or_insert_with(&sibling_before_insertion);
            insert_adopted_node::<I>(
                main_thread,
                parent,
                node,
                child,
                scope.as_ref(),
                &mut child_index,
                &mut any_node_has_post_connection_steps,
            );
        }
    }

    let inserted = left_out.inserted_of(nodes);
    let nodes = &*inserted;
    if nodes.is_empty() {
        return left_out;
    }

    // 8. If suppressObservers is false, then queue a tree mutation record for parent with nodes, « », previousSibling,
    //    and child.
    if !suppress_observers {
        queue_a_tree_mutation_record(main_thread, parent, nodes, &[], previous_sibling.flatten(), child);
    }

    // 9. Run the children changed steps for parent.
    if I::KIND.is_new_to_page() {
        run_children_changed_steps(main_thread, parent, ChildrenChangeKind::Inserted, None, None);
    }

    // AD-HOC: The content scripts of extensions that run at document_start run once the document has its document
    //         element, of whatever kind it is.
    if I::KIND == InsertionKind::Dom
        && parent.node_type() == NodeType::DOCUMENT_NODE
        && node.is_element()
        && document_element(parent).is_some()
    {
        run_content_scripts_whose_time_came(main_thread, parent);
    }

    if I::KIND.is_into_rendered_tree() {
        // NB: The marks are set before the post-connection steps, since those can run script that reads layout
        //     geometry and must find the inserted nodes waiting for their boxes.
        mark_layout_tree_for_inserted_nodes(main_thread, parent, nodes);
    }

    // https://html.spec.whatwg.org/multipage/infrastructure.html#html-insertion-steps
    // If insertedNode is an Element that is not on the stack of open elements of an HTML parser, then process internal
    // resource links given insertedNode's node document.
    // NB: Only an element that a URL's fragment may indicate can change what an internal resource link does, so the
    //     links are processed for those that this inserted. Processing them for an element that an HTML parser inserts
    //     leaves them as they are, as the element is still to be popped off the parser's stack of open elements.
    if parent.is_connected()
        && parent
            .document_core()
            .has_open_flag(crate::dom::node_core::DOCUMENT_OPEN_HAS_EXPECT_LINK)
    {
        let document = parent.document();
        for &node in nodes {
            for element in node
                .inclusive_descendants()
                .filter(|node| crate::html::link::may_be_indicated(main_thread, *node))
                .collect::<Vec<_>>()
            {
                crate::html::link::process_internal_resource_links_for_element(main_thread, document, element);
            }
        }
    }

    // 10. Let staticNodeList be a list of nodes, initially « ».
    // 11. For each node of nodes, in tree order:
    //     1. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree
    //        order: append inclusiveDescendant to staticNodeList.
    // 12. For each node of staticNodeList: if node is connected, then run the post-connection steps with node.
    // AD-HOC: staticNodeList holds only the nodes that this insertion connected, and still awaits the post-connection
    //         steps of, see run_insertion_steps_for_subtree(). A node that another insertion put in the subtree since,
    //         such as one made by the insertion steps or the children changed steps, got its post-connection steps
    //         from that insertion, and must not get them twice.
    // OPTIMIZATION: Without a node that awaits its post-connection steps, there is nothing to collect.
    if any_node_has_post_connection_steps {
        // 10. Let staticNodeList be a list of nodes, initially « ».
        // NOTE: We collect all nodes before calling the post-connection steps on any one of them, instead of calling
        //       the post-connection steps while we’re traversing the node tree. This is because the post-connection
        //       steps can modify the tree’s structure, making live traversal unsafe, possibly leading to the
        //       post-connection steps being called multiple times on the same node.
        with_rooted_nodes(main_thread, |main_thread, static_node_list| {
            // 11. For each node of nodes, in tree order:
            for &node in nodes {
                // NB: A subtree that has left the connected tree holds no node that awaits its connection steps.
                if !node.is_connected() {
                    continue;
                }

                // 1. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree
                //    order: append inclusiveDescendant to staticNodeList.
                // NB: By now, only nodes whose class has post-connection steps await their connection steps.
                for inclusive_descendant in shadow_including_inclusive_descendants(node) {
                    if inclusive_descendant.core().take_awaits_connection_steps() {
                        static_node_list.push(inclusive_descendant);
                    }
                }
            }

            // 12. For each node of staticNodeList: if node is connected, then run the post-connection steps with node.
            for index in 0..static_node_list.len() {
                let node = static_node_list.get(index);
                if node.is_connected() {
                    run_post_connection_steps(main_thread, node);
                }
            }
        });
    }

    // NB: Only an inserted li element can make the insertion renumber a list. The parser's insertions leave the list
    //     numbering alone, see InsertionKind::Parser.
    if I::KIND.is_into_rendered_tree()
        && let Some(item) = nodes.iter().copied().find(|&node| is_li(node))
    {
        list_item_renumbering::schedule_for_insertion(main_thread, item);
    }

    bump_dom_tree_version(main_thread, parent);
    drop(inserted);
    left_out
}

/// Tells the editing history that `node`, if any, goes into `parent`, and consumes deferred style change events.
///
/// Can run script, allocate and change the tree.
#[inline]
fn begin_insertion(main_thread: &mut MayRunScript<'_>, parent: NodeRef, node: Option<NodeRef>) {
    let parent_document = parent.document();
    // OPTIMIZATION: Geometry reads defer replayable selector facts, but a tree mutation changes
    //               authoritative relationships. Consume that style-change boundary while the old
    //               tree is still intact.
    if hooks::notify_editing_history_and_check_deferred_style_change_event(parent_document) {
        flush_deferred_style_change_event(main_thread, parent_document);
    }
    if let Some(node_document) = node
        .map(|node| node.document())
        .filter(|&document| document != parent_document)
    {
        flush_deferred_style_change_event(main_thread, node_document);
    }
}

/// What comes right before step 7.7 of inserting `node` into `parent`, which is connected.
fn joined_connected_children(tree: &mut TreeChange<'_, '_>, parent: NodeRef, node: NodeRef) {
    // NB: The nodes below node can have been left with the root they had until connect_subtree() gives them theirs, see
    //     SubtreeRoots::RootOnly. The steps before that read none of their roots, except where the walk up from a
    //     focused area that is not connected may pass through them. The nodes take their root before it.
    let document = parent.document();
    if focused_area(document).is_some_and(|focused_area| !focused_area.is_connected()) {
        links::set_descendant_roots(tree, node, |_| {});
    }

    // A subtree holding the focused area brings `:focus-within` to the chain it lands under.
    invalidate_after_subtree_connecting(node);

    record_subtree_connecting(node);

    // NB: The page hears of the change from the root of the subtree alone, here rather than from its insertion
    //     steps, which the walk can leave out, see node::insertion_steps(). Nothing the page reads changes before
    //     they would run. A node that the document does not allow as its child joins no tree.
    if node.parent() == Some(parent) {
        keyboard_scroll::dom_tree_changed(node);
    }
}

/// Marks the layout tree for `nodes`, which were inserted into `parent`.
#[inline(always)]
fn mark_layout_tree_for_inserted_nodes(main_thread: &mut MainThread<'_>, parent: NodeRef, nodes: &[NodeRef]) {
    if !parent.is_connected() {
        return;
    }
    let is_boxless_style_element = (parent.class_id().is_a(NodeClassId::HTMLStyleElement)
        || parent.class_id().is_a(NodeClassId::SVGStyleElement))
        && !may_have_layout_box(parent);
    if is_boxless_style_element {
        return;
    }
    // NB: Layout is not up to date here, so the installed style of the parent is read.
    if let Some(parent_element) = parent.parent().filter(|parent| parent.is_element())
        && has_display_contents(main_thread, parent)
    {
        set_needs_layout_tree_update(
            main_thread,
            parent_element,
            LayoutTreeUpdateReason::NodeInsertBeforeWithDisplayContents,
        );
    }
    set_needs_layout_tree_update(main_thread, parent, LayoutTreeUpdateReason::NodeInsertBefore);
    for &node in nodes {
        set_needs_layout_tree_update(main_thread, node, LayoutTreeUpdateReason::NodeInsertBefore);
    }
}

/// Link a node already adopted into the parent's document and run its insertion steps.
/// A scope can serve several subtrees that join a connected parent.
/// https://dom.spec.whatwg.org/#concept-node-insert
fn insert_adopted_node<I: Inserter>(
    main_thread: &mut MayRunScript<'_>,
    parent: NodeRef,
    node: NodeRef,
    child: Option<NodeRef>,
    scope: Option<&SubtreeInsertionScope>,
    child_index: &mut ReferenceChildIndex,
    any_node_has_post_connection_steps: &mut bool,
) {
    // OPTIMIZATION: What joined_connected_children() and the scope do, and when they do it:
    //               - It brings the state of the focused area of the document, which is connected, to the
    //                 ancestors of a subtree that holds it, which a subtree that joins a parent that is not
    //                 connected does not.
    //               - It records the arrival of the subtree for the style engine, where the style engine tracks
    //                 the parent, which is then connected.
    //               - The scope serves the insertion steps of the subtree, and remembers the form and
    //                 fieldset ancestors of the parent as they first ask, which the insertion steps of a subtree
    //                 that is not connected leave as they are, so that the scope gives the answers they would find
    //                 without it. The scope serves only the insertion steps of the subtrees, one at a time, and
    //                 nothing that runs between them. What it remembers of the parent's ancestors it finds again
    //                 once the parent's tree has changed, as script that the insertion steps run can move the
    //                 parent.
    //               The parser's insertions do none of it.
    // NB: A single subtree can open its scope here. So can a subtree whose parent only became connected during the
    //     insertion, after the point where a shared scope would open.
    let local_scope;
    let scope = match scope {
        _ if !I::KIND.is_into_rendered_tree() || !parent.is_connected() => None,
        Some(scope) => Some(scope),
        None => {
            local_scope = SubtreeInsertionScope::new(parent);
            Some(&local_scope)
        }
    };
    assert!(scope.is_none_or(|scope| scope.parent() == parent));

    let steps_left = main_thread.change_tree(|tree| {
        // NB: Step 5 of inserting, for this node.
        if let Some(child) = child {
            adjust_live_ranges_for_insertion(tree, parent, child, 1, child_index);
        }
        link_adopted_node(tree, parent, node, child, scope)
    });
    if steps_left == InsertionStepsLeft::None {
        return;
    }

    // 7. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree order:
    let mut run_steps = || {
        run_insertion_steps_for_subtree::<I>(main_thread, node, steps_left, scope, any_node_has_post_connection_steps);
    };
    match scope {
        Some(scope) => scope.serve(run_steps),
        None => run_steps(),
    }
}

/// Whose insertion steps are left to run for a subtree that has joined a parent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InsertionStepsLeft {
    None,
    /// Those of the root of the subtree alone.
    Root,
    /// Those of the shadow-including inclusive descendants of the root.
    Subtree,
}

/// Steps 7.2 to 7.6 of inserting `node` into `parent` before `child`, and what puts the subtree of `node` into the state
/// that it has in its new tree. `scope` serves the insertion steps of a subtree that joins a connected parent in an
/// insertion by the DOM's algorithms.
/// https://dom.spec.whatwg.org/#concept-node-insert
fn link_adopted_node(
    tree: &mut TreeChange<'_, '_>,
    parent: NodeRef,
    node: NodeRef,
    child: Option<NodeRef>,
    scope: Option<&SubtreeInsertionScope>,
) -> InsertionStepsLeft {
    // AD-HOC: A document leaves out a child it does not allow where the parser appends one.
    if child.is_some() || document_allows_child(parent, node) {
        // 2. If child is null, then append node to parent’s children.
        // 3. Otherwise, insert node into parent’s children before child’s index.
        // Give the descendants their roots as we check for slots or run insertion steps,
        // before any hook can read them.
        links::insert_child_with_subtree_roots(tree, parent, node, child, SubtreeRoots::RootOnly);

        // 4. If parent is a shadow host whose shadow root’s slot assignment is "named" and node is a slottable,
        //    then assign a slot for node.
        // 5. If parent’s root is a shadow root, and parent is a slot whose assigned nodes is the empty list, then
        //    run signal a slot change for parent.
        // 6. Run assign slottables for a tree with node’s root.
        if parent.shadow_root().is_some() || parent.root().is_shadow_root() {
            assign_slots_after_linking(tree, parent, node, SubtreeRoots::RootOnly);
        } else if node.first_child().is_some() && !parent.is_connected() && settle_disconnected_subtree(tree, node) {
            return InsertionStepsLeft::None;
        }
    }

    if let Some(scope) = scope {
        joined_connected_children(tree, parent, node);
        let mut steps_left = InsertionStepsLeft::None;
        // NB: The scope also tells the checks for insertion steps that do nothing of the parent's ancestors.
        scope.serve(|| steps_left = connect_subtree(tree, node, Some(scope)));
        return steps_left;
    }
    // A disconnected leaf often finishes here while building a subtree. Once a hook
    // can run we still have to walk any children it adds, even to a leaf.
    if node.first_child().is_none() && node.shadow_root().is_none() && insertion_steps_do_nothing(node) {
        return InsertionStepsLeft::None;
    }
    connect_subtree(tree, node, None)
}

/// Set every descendant's root before running any insertion hooks. Return true if we can skip
/// the insertion walk entirely. Shadow hosts always require that walk to reach their shadow trees.
#[inline]
fn settle_disconnected_subtree(tree: &mut TreeChange<'_, '_>, node: NodeRef) -> bool {
    let mut done = insertion_steps_do_nothing(node);
    links::set_descendant_roots(tree, node, |descendant| {
        done = done && insertion_steps_do_nothing(descendant);
    });
    done
}

/// Whether `parent` allows `node` as its last child, which every node but a document does for every node it can be
/// given: a document allows a comment, a processing instruction, and a doctype or an element where it has none yet.
#[inline(always)]
fn document_allows_child(parent: NodeRef, node: NodeRef) -> bool {
    if parent.node_type() != NodeType::DOCUMENT_NODE {
        return true;
    }
    let has_child_of_type = |node_type| {
        let mut child = parent.first_child();
        while let Some(current) = child {
            if current.node_type() == node_type {
                return true;
            }
            child = current.next_sibling();
        }
        false
    };
    match node.node_type() {
        NodeType::COMMENT_NODE | NodeType::PROCESSING_INSTRUCTION_NODE => true,
        NodeType::DOCUMENT_TYPE_NODE => !has_child_of_type(NodeType::DOCUMENT_TYPE_NODE),
        NodeType::ELEMENT_NODE => !has_child_of_type(NodeType::ELEMENT_NODE),
        _ => false,
    }
}

#[inline(always)]
fn connecting_steps_do_nothing(
    node: NodeRef,
    facts: &ConnectingSubtreeFacts,
    mode: ConnectionMode,
    subtree_root: NodeRef,
) -> bool {
    connecting_character_data_insertion_steps_do_nothing(node, facts, mode)
        || connecting_element_insertion_steps_do_nothing(node, facts, mode, subtree_root)
}

/// Whether `node` was recorded as waiting to arrive as it connected.
#[inline(always)]
fn waits_to_arrive(node: NodeRef) -> bool {
    node.cpp_flags().has(CPP_NODE_STYLE_ARRIVAL_PENDING)
}

#[inline(always)]
fn connecting_subtree_facts(
    subtree_root: NodeRef,
    scope: &SubtreeInsertionScope,
    subtree_root_waits_to_arrive: bool,
) -> ConnectingSubtreeFacts {
    ConnectingSubtreeFacts::of(
        subtree_root,
        scope.content_blocker_has_cosmetic_rules,
        subtree_root_waits_to_arrive,
    )
}

/// Connects the shadow-including inclusive descendants of `node`, which has just joined its parent's children, if the
/// parent is connected, and answers which insertion steps are left to run. `scope` serves the insertion steps of the
/// subtree, if one does, see link_adopted_node().
fn connect_subtree(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    scope: Option<&SubtreeInsertionScope>,
) -> InsertionStepsLeft {
    // NB: A subtree that joins a connected parent becomes connected as a whole, and the elements with IDs in it join
    //     the tree's map of elements by ID, see id_map.rs. Both happen for all of its nodes before any insertion steps
    //     run, since those can ask about nodes that come later in the subtree.
    if node.parent().is_none_or(|parent| !parent.is_connected()) {
        return InsertionStepsLeft::Subtree;
    }
    // What the tests for nodes that connect inside the scope read in common.
    let facts = scope.map(|scope| connecting_subtree_facts(node, scope, waits_to_arrive(node)));
    // OPTIMIZATION: A text or comment node has already taken its new root. There are no
    //               descendants to connect before its steps, custom element reactions or
    //               post-connection steps, so finish the insertion here even if it has steps to run.
    if matches!(node.node_type(), NodeType::TEXT_NODE | NodeType::COMMENT_NODE) {
        node.core().set_is_connected(true);
        if facts.as_ref().is_none_or(|facts| {
            !connecting_character_data_insertion_steps_do_nothing(node, facts, ConnectionMode::General)
        }) {
            return InsertionStepsLeft::Root;
        }
        return InsertionStepsLeft::None;
    }
    // A childless element that needs no steps has no shadow root either. It already
    // has its root and can finish here without starting a descendant walk.
    if node.first_child().is_none()
        && let Some(prefix) = &facts
        && connecting_element_insertion_steps_do_nothing(node, prefix, ConnectionMode::General, node)
    {
        node.core().set_is_connected(true);
        return InsertionStepsLeft::None;
    }
    let (old_root, root) = (node.pointer(), node.core().root());
    let mut first_pending = node;
    if node.first_child().is_some()
        && let Some(prefix) = &facts
    {
        // OPTIMIZATION: Every element we finish here has no shadow root. Until we reach one
        //               that needs insertion steps, ordinary tree order visits the same nodes
        //               and they all take the same root.
        loop {
            if !connecting_steps_do_nothing(first_pending, prefix, ConnectionMode::PlainPrefix, node) {
                break;
            }
            first_pending.core().set_is_connected(true);
            let Some(next) = first_pending.next_in_subtree(node) else {
                return InsertionStepsLeft::None;
            };
            next.core().set_root(tree, root);
            first_pending = next;
        }
    }
    // NB: Include the first pending node as it may itself host a shadow tree.
    for descendant in shadow_including_inclusive_descendants_from(node, first_pending) {
        links::settle_root(tree, descendant, old_root, root);
        descendant.core().set_connected_by_insertion();
        id_map::element_connected(tree, descendant);
        named_properties::element_connected(tree, descendant);
        note_connected_auto_directionality(tree, descendant);
    }
    InsertionStepsLeft::Subtree
}

/// Step 7.7 of inserting nodes: the walk over the shadow-including inclusive descendants of `node`, which has just
/// joined its parent's children, or the steps of `node` alone, as `steps_left` says. `scope` is the scope that serves the
/// insertion steps of the subtree, if one does, see link_adopted_node().
/// https://dom.spec.whatwg.org/#concept-node-insert
fn run_insertion_steps_for_subtree<I: Inserter>(
    main_thread: &mut MayRunScript<'_>,
    node: NodeRef,
    steps_left: InsertionStepsLeft,
    scope: Option<&SubtreeInsertionScope>,
    any_node_has_post_connection_steps: &mut bool,
) {
    // 7. For each shadow-including inclusive descendant inclusiveDescendant of node, in shadow-including tree order:
    //    1. If inclusiveDescendant is connected, inclusiveDescendant is an element, and inclusiveDescendant’s custom
    //       element registry is non-null:
    //       1. If inclusiveDescendant’s custom element registry’s is scoped is true, then append inclusiveDescendant’s
    //          node document to inclusiveDescendant’s custom element registry’s scoped document set.
    //       2. If inclusiveDescendant is custom, then enqueue a custom element callback reaction with
    //          inclusiveDescendant, callback name "connectedCallback", and « ».
    //       3. Otherwise, try to upgrade inclusiveDescendant.
    //    2. Otherwise, if inclusiveDescendant is connected, inclusiveDescendant is a shadow root, inclusiveDescendant’s
    //       custom element registry is non-null, and inclusiveDescendant’s custom element registry’s is scoped is true,
    //       then append inclusiveDescendant’s node document to inclusiveDescendant’s custom element registry’s scoped
    //       document set.
    //    3. Run the insertion steps with inclusiveDescendant.
    // AD-HOC: The insertion steps run first, and inclusiveDescendant's connectedness is read after them.
    let subtree_insertion_root = scope.map(|_| node);
    if steps_left == InsertionStepsLeft::Root {
        run_insertion_steps::<I>(main_thread, node, subtree_insertion_root);
        return;
    }
    let connects = node.parent().is_some_and(|parent| parent.is_connected());
    // NB: The walk can leave out the insertion steps of a plain HTML element at the root where there is no style engine
    //     or its arrival was recorded as it was linked. See node::insertion_steps() and
    //     connecting_element_insertion_steps_do_nothing().
    let subtree_root_waits_to_arrive = waits_to_arrive(node);
    // What the tests for nodes that connect inside the scope read in common, refreshed
    // after the insertion steps of each node, which can change it.
    // NB: The first node of the walk needs its steps.
    let mut facts = None;
    let mut waiting_options = WaitingOptions::default();
    for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
        let has_post_connection_steps = I::KIND.is_new_to_page()
            && inclusive_descendant.class_id().steps() & NODE_CLASS_HAS_POST_CONNECTION_STEPS != 0;
        if connects {
            // AD-HOC: The insertion steps of a node can insert other nodes into the subtree, as a use element does
            //         with the clone of the element it references. That insertion connects them and runs their
            //         insertion steps and post-connection steps, and this walk must not run them a second time. The
            //         nodes that await their connection steps are the ones connected above that are still in the
            //         subtree; a node that leaves the connected tree stops awaiting them.
            if !inclusive_descendant.core().awaits_connection_steps() {
                return;
            }
            // NB: A node whose class has post-connection steps awaits them until they are collected.
            if !has_post_connection_steps {
                inclusive_descendant.core().take_awaits_connection_steps();
            }
        }
        // OPTIMIZATION: The cores tell which nodes the insertion steps have nothing to do for, see steps.rs. A node that
        //               awaits its connection steps is connected, and the insertion steps of a connected node always
        //               have something to do.
        if !connects && insertion_steps_do_nothing(inclusive_descendant) {
            return;
        }
        // OPTIMIZATION: The cores also tell which Text nodes below the root of a subtree that connects inside the scope
        //               the insertion steps have nothing to do for, see steps.rs. Such a node has no post-connection
        //               steps. The same goes for plain HTML elements, the root among them, with what the scope knows of
        //               the content blocker. Such an element has no post-connection steps either. The root is the first
        //               node of the walk, so the facts say whether it waits to arrive before any steps run.
        if let Some(facts) = &facts
            && connecting_steps_do_nothing(inclusive_descendant, facts, ConnectionMode::General, node)
        {
            return;
        }
        run_common_insertion_steps::<I>(main_thread, inclusive_descendant, subtree_insertion_root);
        if !waiting_options.add(inclusive_descendant) {
            run_class_insertion_steps::<I>(main_thread, inclusive_descendant);
        }
        // NB: The parser's insertions leave out the custom element steps, see InsertionKind::Parser.
        if I::KIND.is_into_rendered_tree() && inclusive_descendant.is_connected() {
            run_custom_element_steps_of_insertion::<I>(main_thread, inclusive_descendant);
        }
        if let Some(scope) = scope {
            facts = Some(connecting_subtree_facts(node, scope, subtree_root_waits_to_arrive));
        }
        // NB: A node that is not connected has no post-connection steps to run.
        if connects && has_post_connection_steps {
            *any_node_has_post_connection_steps = true;
        }
    });
    waiting_options.run(main_thread, node, run_class_insertion_steps::<I>);
}

/// Steps 7.7.1 and 7.7.2 of inserting nodes, for `inclusive_descendant`, which is connected.
/// https://dom.spec.whatwg.org/#concept-node-insert
///
/// Runs no script, and leaves the tree as it is.
fn run_custom_element_steps_of_insertion<I: Inserter>(main_thread: &mut MainThread<'_>, inclusive_descendant: NodeRef) {
    // 1. If inclusiveDescendant is connected, inclusiveDescendant is an element, and inclusiveDescendant’s custom
    //    element registry is non-null:
    // INTEROP: Already-custom elements still receive connectedCallback after adoption into a document with
    //          no registry, as in Chromium and Firefox. Their definition supplies the callback independently of
    //          the registry available to upgrade new elements.
    if let Some(core) = inclusive_descendant.element_core() {
        // OPTIMIZATION: An uncustomized element is not custom and tries no upgrade, and the registry of an element that
        //               uses its document's effective global custom element registry is not scoped, so such an element,
        //               which most are, has nothing to do here, and its registry is not looked up.
        //               connecting_element_insertion_steps_do_nothing() in steps.rs relies on this.
        let uses_document_global_registry = core.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0;
        if uses_document_global_registry
            && custom_element_state(inclusive_descendant) == CustomElementState::Uncustomized
        {
            return;
        }

        let registry = look_up_a_custom_element_registry(inclusive_descendant);
        // 1. If inclusiveDescendant’s custom element registry’s is scoped is true, then append inclusiveDescendant’s
        //    node document to inclusiveDescendant’s custom element registry’s scoped document set.
        // OPTIMIZATION: The registry of an element that uses its document's effective global custom element registry is
        //               a global custom element registry, which is not scoped, so it is not asked.
        if let Some(registry) = registry
            && !uses_document_global_registry
            && registry.is_scoped()
        {
            registry.append_scoped_document(inclusive_descendant.document());
        }

        if !I::KIND.is_new_to_page() {
            return;
        }

        // 2. If inclusiveDescendant is custom, then enqueue a custom element callback reaction with
        //    inclusiveDescendant, callback name "connectedCallback", and « ».
        if is_custom(inclusive_descendant) {
            enqueue_a_custom_element_callback_reaction(
                main_thread,
                inclusive_descendant,
                LifecycleCallback::ConnectedCallback,
            );
        }
        // 3. Otherwise, try to upgrade inclusiveDescendant.
        else if registry.is_some() {
            try_to_upgrade(main_thread, inclusive_descendant);
        }
    }
    // 2. Otherwise, if inclusiveDescendant is connected, inclusiveDescendant is a shadow root, inclusiveDescendant’s
    //    custom element registry is non-null, and inclusiveDescendant’s custom element registry’s is scoped is true,
    //    then append inclusiveDescendant’s node document to inclusiveDescendant’s custom element registry’s scoped
    //    document set.
    else if inclusive_descendant.is_shadow_root()
        && let Some(registry) = look_up_a_custom_element_registry(inclusive_descendant)
        && registry.is_scoped()
    {
        registry.append_scoped_document(inclusive_descendant.document());
    }
}
