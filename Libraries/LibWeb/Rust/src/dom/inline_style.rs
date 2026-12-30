/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps an inline style runs around a change of its declarations.

use std::cell::Cell;

use ak::Utf16String;

use super::attributes::{
    add_to_subtree_name_filter, literal_name_filter_bit, set_an_attribute_value, synchronize_style_attribute,
};
use super::bindings::{main_thread_and_node, node};
use super::element::{is_custom, with_inline_style_block};
use super::element_core::{ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY, ElementCore};
use super::entry_node::EntryNode;
use super::mutation_observers::{
    MutationRecordFacts, MutationRecordType, attribute_mutation_reaches_an_observer, queue_a_mutation_record,
};
use super::node::NodeCell;
use super::node_core::DOCUMENT_HAS_EDITING_HISTORY;
use super::node_ref::{NodeRef, RawNodeRef};
use super::strings::BorrowedString;
use super::tree_version::bump_dom_tree_version;
use crate::css::style::bridge::{FfiElementDeclarationDelta, set_element_inline_style_properties};
use crate::css::style::document_style::mark_style_attribute_dirty;
use crate::css::style::dom_inputs::published_host;
use crate::css::style::engine_calls::stage_element_declaration_delta;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::editing::history;
use crate::html::custom_element_registry::custom_element_definition;
use crate::stage::{MainThread, OnMainThread};

unsafe extern "C" {
    /// Whether the page of `document` tells DevTools of each DOM mutation.
    fn web_dom_page_listens_for_dom_mutations(document: RawNodeRef) -> bool;
}

const STYLE: BorrowedString<'static> = BorrowedString::constant("style");

/// Whether the text of the inline style of the element is parsed in quirks mode.
pub fn in_quirks_mode(cx: impl OnMainThread, element: &NodeCell) -> bool {
    node(cx, element).document().document_core().in_quirks_mode()
}

/// Whether each change to the inline style of `element` has to show in its style attribute as it is made: a custom
/// element whose definition observes the attribute is told of each one, as whoever listens for DOM mutations is.
fn style_attribute_is_watched_as_it_changes(element: NodeRef) -> bool {
    let document = element.document();
    let definition_observes_it = || {
        is_custom(element)
            && custom_element_definition(element).is_some_and(|definition| definition.observes_attribute(STYLE))
    };
    // SAFETY: The document is live.
    let page_listens = || unsafe { web_dom_page_listens_for_dom_mutations(document) };
    document.document_core().observes_removals.get() || definition_observes_it() || page_listens()
}

pub fn prepare_to_update_style_attribute(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    // OPTIMIZATION: A geometry read can leave paint-only selector facts pending. An inline
    //               declaration is not a replayable fact, so consume the boundary while the old
    //               declaration block is still authoritative.
    flush_deferred_style_change_event(element.document());
    if style_attribute_is_watched_as_it_changes(element) || attribute_mutation_reaches_an_observer(element, STYLE) {
        synchronize_style_attribute(&mut main_thread, element);
    }
}

/// Steps 3 to 6 of https://drafts.csswg.org/cssom/#update-style-attribute-for, for an owner node that is not null.
pub fn update_style_attribute(
    cx: impl OnMainThread,
    owner_node: &NodeCell,
    serialize: impl FnOnce() -> Utf16String,
    updating: &Cell<bool>,
) {
    let (mut main_thread, owner_node) = main_thread_and_node(cx, owner_node);
    // OPTIMIZATION: Keep the parsed declaration block authoritative and serialize it only when
    //               something observes the textual attribute value.
    if !style_attribute_is_watched_as_it_changes(owner_node) {
        defer_style_attribute_update(&mut main_thread, owner_node);
        return;
    }

    // 4. Set declaration block’s updating flag.
    updating.set(true);

    // 5. Set an attribute value for owner node using "style" and the result of serializing declaration block.
    set_an_attribute_value(&mut main_thread, owner_node, STYLE, serialize(), None, None);

    // 6. Unset declaration block’s updating flag.
    updating.set(false);
}

/// The index of the style attribute in the attribute list of an element.
pub(super) fn style_attribute_index(core: &ElementCore) -> Option<usize> {
    core.attributes().iter().position(|attribute| {
        let name = attribute.name();
        name.namespace().is_none() && name.local_name().raw_identity() == STYLE.raw()
    })
}

/// Records that the declarations of the inline style of `element` changed, which its style attribute follows later.
fn defer_style_attribute_update(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let core = element.element_core().expect("only an element has an inline style");
    let was_dirty = core.style_attribute_is_dirty();
    let old_value = style_attribute_index(core).map(|index| core.attributes()[index].value().to_utf16_string());

    if element.document_core().flags() & DOCUMENT_HAS_EDITING_HISTORY != 0 {
        history::notify_dom_mutation(element.document());
    }

    if !was_dirty {
        mark_style_attribute_dirty(main_thread, element);
        core.set_state_flag(ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY, true);
        // The style attribute is appended when it is next synchronized, but a selector query may skip this subtree
        // before.
        add_to_subtree_name_filter(element, const { literal_name_filter_bit("style") });
    }
    let facts = MutationRecordFacts {
        name: STYLE.raw(),
        namespace_uri: 0,
        old_value: old_value.as_ref().map_or(0, Utf16String::raw_identity),
        record_type: MutationRecordType::Attributes,
        old_value_is_null: old_value.is_none(),
    };
    queue_a_mutation_record(main_thread, element, &facts, &[], &[], None, None);

    record_inline_style_changed(main_thread, element, was_dirty || old_value.is_some(), true);
    bump_dom_tree_version(main_thread, element);
}

/// Has the style engine hear that the inline style of `element` changed. What that changes is which declaration wins
/// on this element, never which elements match, so it reaches the element and nothing else.
pub(crate) fn record_inline_style_changed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    had_declarations: bool,
    has_declarations: bool,
) {
    let document = element.document();
    flush_deferred_style_change_event(document);
    if !had_declarations && !has_declarations {
        return;
    }
    let Some((host, style_node)) = published_host(&element) else {
        return;
    };

    // The block's contents moved even where the CSSOM object did not, so the identity that makes
    // this a change is a version rather than the object's address. The engine mints it as it
    // applies the delta.
    host.engine_memo()
        .arrivals
        .request_frame_for_first_recorded_input(host, document, true);
    let delta = FfiElementDeclarationDelta {
        node: style_node.raw(),
        old_block: had_declarations.into(),
        new_block: has_declarations.into(),
    };
    stage_element_declaration_delta(host, &delta);
    publish_inline_style(main_thread, element);
}

/// See [`record_inline_style_changed`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_inline_style_changed(
    element: EntryNode<'_>,
    had_declarations: bool,
    has_declarations: bool,
) {
    let (mut main_thread, element) = element.enter();
    record_inline_style_changed(&mut main_thread, element, had_declarations, has_declarations);
}

/// Publishes the declarations of the inline style of `element`, which it can arrive with.
pub(crate) fn publish_inline_style(main_thread: &MainThread<'_>, element: NodeRef) {
    if let Some((host, style_node)) = published_host(&element) {
        with_inline_style_block(main_thread, element, |block| {
            set_element_inline_style_properties(host, style_node, block);
        });
    }
}
