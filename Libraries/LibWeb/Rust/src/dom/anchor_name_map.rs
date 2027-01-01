/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.csswg.org/css-anchor-position-1/#typedef-anchor-name

use smallvec::SmallVec;
use std::cell::RefCell;

use super::element::as_element;
use super::node_ref::NodeRef;
use super::tree_scoped_names::root_of_declaring_tree;
use crate::css::computed_value_types::AnchorValues;
use crate::css::property_metadata::property_id;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::style::pipeline::Record;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::tree::StyleNodeID;
use crate::fast_hash::FastMap;
use crate::layout::AnchorTreeScopes;
use crate::layout::layout_changes::{
    AnchorChange, change_anchor_name, relayout_box_around, render_state_relayout_element_after_style_change,
    set_anchor_tree_scopes,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

#[derive(Default, PartialEq, Eq)]
struct Registration {
    scope_host: Option<StyleNodeID>,
    names: SmallVec<[RetainedUtf16FlyString; 1]>,
    scopes: AnchorTreeScopes,
    boxless_scope: Option<BoxlessScope>,
}

/// The anchor-scope of a display:contents element, whose change of style marks no box for layout.
#[derive(PartialEq, Eq)]
struct BoxlessScope {
    covers_all: bool,
    names: SmallVec<[RetainedUtf16FlyString; 1]>,
}

#[derive(Default)]
pub(crate) struct AnchorRegistrations(RefCell<FastMap<StyleNodeID, Registration>>);

impl AnchorRegistrations {
    pub(crate) fn heap_size(&self) -> usize {
        let entries = self.0.borrow();
        crate::heap_size::map_bytes(&entries)
            + entries
                .values()
                .map(|entry| {
                    let scope = entry.boxless_scope.as_ref();
                    crate::heap_size::small_vec_bytes(&entry.names)
                        + scope.map_or(0, |scope| crate::heap_size::small_vec_bytes(&scope.names))
                })
                .sum::<usize>()
    }
}

impl Registration {
    fn contains(&self, scope_host: Option<StyleNodeID>, name: usize) -> bool {
        self.scope_host == scope_host
            && self
                .names
                .binary_search_by_key(&name, RetainedUtf16FlyString::raw)
                .is_ok()
    }

    fn publish(self, host: &DocumentHost, node: StyleNodeID) {
        let mut entries = host.engine_memo().anchor_registrations.0.borrow_mut();
        let empty = Self::default();
        let old = entries.get(&node).unwrap_or(&empty);
        if *old == self {
            return;
        }
        for name in &old.names {
            let name = name.raw();
            if !self.contains(old.scope_host, name) {
                change_anchor_name(host, old.scope_host, name, AnchorChange::Remove(node));
            }
        }
        for name in &self.names {
            let name = name.raw();
            if !old.contains(self.scope_host, name) {
                change_anchor_name(host, self.scope_host, name, AnchorChange::Add(node));
            }
        }
        // A different rule can win without changing the computed name or causing any layout damage.
        if old.scope_host != self.scope_host && !old.names.is_empty() && !self.names.is_empty() {
            render_state_relayout_element_after_style_change(host, node.raw(), false);
        }
        if old.scopes != self.scopes {
            set_anchor_tree_scopes(host, node, self.scopes);
        }
        if old.boxless_scope != self.boxless_scope
            || (self.boxless_scope.is_some() && old.scopes.anchor_scope != self.scopes.anchor_scope)
        {
            relayout_box_around(host, node);
        }
        if !old.names.is_empty() && self.names.is_empty() {
            // Once the last name goes, the partial relayout planner can't see dependencies outside this subtree.
            crate::layout::layout_changes::render_state_record_partial_relayout_escape(host);
        }
        if self == Self::default() {
            entries.remove(&node);
        } else {
            entries.insert(node, self);
        }
    }
}

/// Whether `values` declare or reference anchor names.
pub(crate) fn holds_anchor_names(values: &AnchorValues) -> bool {
    !values.anchor_names.as_slice().is_empty() || holds_anchor_scope(values) || references_anchor_by_name(values)
}

pub(crate) fn holds_anchor_scope(values: &AnchorValues) -> bool {
    values.anchor_scope_all || !values.anchor_scope_names.raws().is_empty()
}

fn references_anchor_by_name(values: &AnchorValues) -> bool {
    values.position_anchor_type == 3
}

pub(crate) fn unregister(host: &DocumentHost, node: StyleNodeID) {
    if !host.engine_memo().anchor_registrations.0.borrow().is_empty() {
        Registration::default().publish(host, node);
    }
}

fn registration(style: &Record, element: NodeRef, root: impl Fn(u16) -> NodeRef) -> Registration {
    let values = style.computed_values().anchor();
    let mut names: SmallVec<[RetainedUtf16FlyString; 1]> = values.anchor_names.as_slice().iter().cloned().collect();
    let scope_host = if names.is_empty() {
        None
    } else {
        names.sort_unstable_by_key(RetainedUtf16FlyString::raw);
        names.dedup();
        let tree = root(property_id::ANCHOR_NAME);
        if tree.is_shadow_root() {
            let Some(host) = tree.host().and_then(NodeRef::style_node_id) else {
                return Registration::default();
            };
            Some(host)
        } else {
            None
        }
    };
    let scope_host_of = |property| {
        let root = root(property);
        (root != element.root()).then(|| root.host().and_then(NodeRef::style_node_id))
    };
    let scopes = AnchorTreeScopes {
        anchor_scope: holds_anchor_scope(values)
            .then(|| scope_host_of(property_id::ANCHOR_SCOPE))
            .flatten(),
        position_anchor: references_anchor_by_name(values)
            .then(|| scope_host_of(property_id::POSITION_ANCHOR))
            .flatten(),
    };
    let has_boxless_scope = holds_anchor_scope(values) && style.computed_values().display().is_contents();
    Registration {
        scope_host,
        names,
        scopes,
        boxless_scope: has_boxless_scope.then(|| BoxlessScope {
            covers_all: values.anchor_scope_all,
            names: values.anchor_scope_names.as_slice().iter().cloned().collect(),
        }),
    }
}

pub(super) fn update(main_thread: &MainThread<'_>, read: Option<&BegunRead>, element: NodeRef) {
    if !element.is_connected() {
        return;
    }
    let (Some(host), Some(node)) = (host_if_made(element.document()), element.style_node_id()) else {
        return;
    };
    let Some(style) = as_element(main_thread, element).installed_style() else {
        unregister(host, node);
        return;
    };
    registration(style, element, |property| {
        root_of_declaring_tree(main_thread, read, element, property)
    })
    .publish(host, node);
}

pub(super) fn register_again_after_move(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    moved_root: NodeRef,
    old_root: NodeRef,
) {
    let Some(style) = as_element(main_thread, element).installed_style() else {
        return;
    };
    let values = style.computed_values().anchor();
    if !holds_anchor_names(values) {
        return;
    }
    let (Some(host), Some(node)) = (host_if_made(element.document()), element.style_node_id()) else {
        return;
    };
    unregister(host, node);
    let tree_root = element.root();
    if tree_root != old_root && tree_root == moved_root.root() {
        // Until the cascade in the destination runs, the held style belongs to the element's own tree.
        registration(style, element, |_| tree_root).publish(host, node);
    } else {
        update(main_thread, None, element);
    }
}
