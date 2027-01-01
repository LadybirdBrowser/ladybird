/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tree scopes of the names that the style of an element declares or references.
//! https://drafts.csswg.org/css-shadow-1/#shadow-names

use smallvec::SmallVec;

use super::cssom_view::forced_read;
use super::node_ref::NodeRef;
use super::queries::is_before;
use crate::css::style::engine_calls::with_engine;
use crate::render_state::BegunRead;
use crate::stage::MainThread;

/// The roots of the trees whose style sheets can style `element`, which is in the tree whose root is `root`: its own
/// tree and those around it, whose rules reach it with ::part(), the tree it hosts, with :host, and the trees that it is
/// slotted into, with ::slotted().
fn roots_of_trees_styling(element: NodeRef, root: NodeRef) -> SmallVec<[NodeRef; 4]> {
    let root_around = |root: &NodeRef| root.host().map(NodeRef::root);
    let mut roots: SmallVec<[NodeRef; 4]> = std::iter::successors(Some(root), root_around).collect();
    roots.extend(element.shadow_root());
    roots.extend(std::iter::successors(element.assigned_slot(), |slot| slot.assigned_slot()).map(NodeRef::root));
    roots
}

/// The root of the tree that the value of `property`, which `element` has, was declared in.
/// https://drafts.csswg.org/css-shadow-1/#css-tree-scoped-name
pub(crate) fn root_of_declaring_tree(
    _: &MainThread<'_>,
    read: Option<&BegunRead>,
    element: NodeRef,
    property: u16,
) -> NodeRef {
    let own_root = element.root();
    // OPTIMIZATION: Only the style sheets of shadow trees that an element is in, hosts, or is slotted into declare
    //               something else for it.
    if !own_root.is_shadow_root() && element.shadow_root().is_none() && element.assigned_slot().is_none() {
        return own_root;
    }
    let (Some(host), Some(node)) = (element.document_core().style_engine_host(), element.style_node_id()) else {
        return own_root;
    };
    let read = read.unwrap_or_else(|| host.begun_read_of_script_call(forced_read()));
    let Some(scope) = with_engine(read, host, |engine| engine.winning_declaration_scope(node, property)) else {
        return own_root;
    };
    roots_of_trees_styling(element, own_root)
        .into_iter()
        .find(|&root| host.engine_memo().style_nodes.tree_scope_of(root) == scope)
        .unwrap_or(own_root)
}

/// Whether `inner_root` is the root of the tree whose root is `outer_root`, or of a shadow tree in it.
pub(crate) fn is_tree_within(inner_root: NodeRef, outer_root: NodeRef) -> bool {
    std::iter::successors(Some(inner_root), |root| root.host().map(NodeRef::root)).any(|root| root == outer_root)
}

/// Whether `node` comes before `other` in shadow-including tree order.
/// https://dom.spec.whatwg.org/#concept-shadow-including-tree-order
pub(super) fn is_before_in_shadow_including_tree_order(node: NodeRef, other: NodeRef) -> bool {
    let hosts_around = |node: NodeRef| -> SmallVec<[NodeRef; 4]> {
        std::iter::successors(Some(node), |node| node.root().host()).collect()
    };
    for (depth, &node) in hosts_around(node).iter().enumerate() {
        for (other_depth, &other) in hosts_around(other).iter().enumerate() {
            if node == other {
                // NB: One is in a shadow tree that the other hosts.
                return depth < other_depth;
            }
            if node.root() == other.root() {
                return is_before(node, other);
            }
        }
    }
    false
}
