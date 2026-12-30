/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings, which make the objects that script has of nodes, do with these objects for the algorithms in
//! this crate. The bindings depend on this crate, and so register it.

use core::ptr::NonNull;
use std::sync::OnceLock;

use super::collection::{CollectionCell, CollectionRecipe};
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::trace::InterfaceObjectRef;
use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::html::html_track_element::TrackElementAttribute;
use crate::html::reflected_token_lists::TokenListAttribute;
use crate::stage::MainThread;

pub struct NodeObjectHooks {
    /// Preserves the wrapper of the node in the main world, so that the node keeps the realm it was created in.
    /// https://dom.spec.whatwg.org/#create-a-node
    pub preserve_main_world_wrapper: fn(&NodeCell),
    /// Invalidates the property lookup caches of the wrapper of the node in the main world, if it has one, as a
    /// supported property name of the node joins.
    pub invalidate_property_lookup_caches_of_main_world_wrapper: fn(&NodeCell),
    /// A new HTMLCollection or NodeList that is rooted at the node.
    pub create_collection: fn(root: &NodeCell, CollectionRecipe) -> NonNull<CollectionCell>,
    /// A new DOMTokenList of the element for the attribute.
    pub create_dom_token_list: fn(element: &NodeCell, TokenListAttribute) -> InterfaceObjectRef,
    /// Runs the attribute change steps of the DOMTokenList, whose attribute was set or removed.
    pub dom_token_list_attribute_changed: fn(list: InterfaceObjectRef),
    /// A new CSSStyleProperties of the declarations of the style attribute of the element.
    pub create_css_style_properties: fn(element: &NodeCell, DeclarationBlock) -> InterfaceObjectRef,
    pub css_style_properties_declarations: fn(properties: InterfaceObjectRef) -> SharedDeclarationBlock,
    /// https://drafts.csswg.org/cssom/#cssstyledeclaration-updating-flag
    pub css_style_properties_is_updating: fn(properties: InterfaceObjectRef) -> bool,
    /// A new StylePropertyMap of the declarations of the CSSStyleProperties.
    pub create_style_property_map: fn(properties: InterfaceObjectRef) -> InterfaceObjectRef,
    /// A new TextTrack of the track element.
    pub create_text_track: fn(track: &NodeCell) -> InterfaceObjectRef,
    /// Runs the steps of a track element whose attribute was changed to the value, or removed.
    pub track_element_attribute_changed:
        fn(text_track: InterfaceObjectRef, TrackElementAttribute, value: Option<ak::Utf16String>),
    /// Runs the steps of a track element that was inserted, given the TextTrackList of its parent if that is a media
    /// element.
    pub track_element_inserted: fn(text_track: InterfaceObjectRef, parent_text_tracks: Option<InterfaceObjectRef>),
    /// Runs the steps of a track element whose parent changed, given the TextTrackLists of those of the old and the new
    /// parent that are media elements.
    pub track_element_parent_changed: fn(
        text_track: InterfaceObjectRef,
        old_text_tracks: Option<InterfaceObjectRef>,
        new_text_tracks: Option<InterfaceObjectRef>,
    ),
    /// Removes every sheet from the adopted style sheets of the shadow root, which detaches them.
    pub clear_adopted_style_sheets: fn(shadow_root: &NodeCell),
    /// Gives the bitmap of the canvas the size that its dimensions have now, and resets its context.
    pub canvas_dimensions_changed: fn(canvas: &NodeCell),
    /// Gives up the canvas of the canvas element in the Compositor, as the collector finalizes the element.
    pub finalize_canvas: fn(canvas: &NodeCell),
    /// Runs the steps with a temporary execution context of the relevant realm of the node document of the node.
    pub with_temporary_execution_context: fn(&NodeCell, steps: &mut dyn FnMut()),
}

static HOOKS: OnceLock<NodeObjectHooks> = OnceLock::new();

pub(crate) fn hooks() -> &'static NodeObjectHooks {
    HOOKS
        .get()
        .expect("the bindings register the node object hooks before any node exists")
}

/// Registers what the bindings do with the objects of nodes, which each agent does as it starts. All of them register
/// the same hooks, of which the first stay.
pub fn register_node_object_hooks(hooks: NodeObjectHooks) {
    HOOKS.get_or_init(|| hooks);
}

/// Runs `steps` with a temporary execution context of the relevant realm of the node document of `node`.
pub(crate) fn with_temporary_execution_context<'m, F: FnOnce(&mut MainThread<'m>)>(
    main_thread: &mut MainThread<'m>,
    node: NodeRef,
    steps: F,
) {
    let mut steps = Some(steps);
    (hooks().with_temporary_execution_context)(node.cell(), &mut || {
        (steps.take().expect("the steps run once"))(main_thread);
    });
}
