/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings, which make the objects that script has of nodes, do with these objects for the algorithms in
//! this crate.

use core::ptr::NonNull;

use super::collection::{CollectionCell, CollectionRecipe};
use super::node::NodeCell;
use super::node_ref::NodeRef;
use super::trace::InterfaceObjectRef;
use crate::bindings_hooks::bindings_hooks;
use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::html::html_canvas_element::ShownCanvas;
use crate::html::html_track_element::TrackElementAttribute;
use crate::html::reflected_token_lists::TokenListAttribute;
use crate::stage::MainThreadToken;
use crate::stage::ScriptHook;

/// What is called with the declarations of a CSSStyleProperties.
pub type DeclarationBlockCallback<'a> = &'a mut dyn FnMut(&DeclarationBlock);

/// Only a ScriptHook can run script, or update style or layout.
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
    pub with_css_style_properties_block: fn(properties: InterfaceObjectRef, DeclarationBlockCallback<'_>),
    /// Sets the property to the text, or removes it if the text is empty.
    pub set_css_style_property: ScriptHook<fn(properties: InterfaceObjectRef, property: u16, value: &ak::Utf16String)>,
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
    pub shown_canvas: fn(canvas: &NodeCell) -> ShownCanvas,
    /// Gives up the canvas of the canvas element in the Compositor, as the collector finalizes the element.
    pub finalize_canvas: fn(canvas: &NodeCell),
    /// Runs the steps with a temporary execution context of the relevant realm of the node document of the node.
    pub with_temporary_execution_context: fn(&NodeCell, steps: &mut dyn FnMut()),
}

pub(crate) fn hooks() -> &'static NodeObjectHooks {
    &bindings_hooks().node_objects
}

/// Runs `steps` with a temporary execution context of the relevant realm of the node document of `node`.
pub(crate) fn with_temporary_execution_context<'host, T: MainThreadToken<'host>>(
    main_thread: &mut T,
    node: NodeRef,
    steps: impl FnOnce(&mut T),
) {
    let mut steps = Some(steps);
    (hooks().with_temporary_execution_context)(node.cell(), &mut || {
        (steps.take().expect("the steps run once"))(main_thread);
    });
}
