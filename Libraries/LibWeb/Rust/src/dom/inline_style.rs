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
use super::bindings::{may_run_script_and_node, node};
use super::element::{inline_style_declarations, is_custom, with_inline_style_block};
use super::element_core::{
    ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK, ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY,
    ElementCore,
};
use super::mutation_observers::{
    MutationRecordFacts, MutationRecordType, attribute_mutation_reaches_an_observer, queue_a_mutation_record,
};
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_HAS_EDITING_HISTORY;
use super::node_object_hooks::hooks;
use super::node_ref::{NodeRef, RawNodeRef};
use super::strings::BorrowedString;
use super::trace::InterfaceObjectRef;
use super::tree_version::bump_dom_tree_version;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::{CssomDeclarationContext, DeclarationBlock, SharedDeclarationBlock};
use crate::css::parser::syntax_parser::{Nested, RuleContext, parse_shared_block};
use crate::css::parser::value_parser::{ParseContext, RandomFunctionIndex};
use crate::css::style::arrivals::{
    note_unpublished_inline_style_that_may_follow_scrolling, request_frame_for_first_non_replayable_input,
};
use crate::css::style::bridge::{FfiElementDeclarationDelta, set_element_inline_style_properties};
use crate::css::style::document_style::mark_style_attribute_dirty;
use crate::css::style::dom_inputs::published_host;
use crate::css::style::engine_calls::stage_element_declaration_delta;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::editing::history;
use crate::html::custom_element_registry::custom_element_definition;
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};
use crate::svg::use_element::svg_element_changed;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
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
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    // OPTIMIZATION: A geometry read can leave paint-only selector facts pending. An inline
    //               declaration is not a replayable fact, so consume the boundary while the old
    //               declaration block is still authoritative.
    flush_deferred_style_change_event(&mut main_thread, element.document());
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
    let (mut main_thread, owner_node) = may_run_script_and_node(cx, owner_node);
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
fn defer_style_attribute_update(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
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
    // NB: The copies of an SVG element that use elements show have its inline style.
    if element.class_id().is_a(NodeClassId::SVGElement) {
        svg_element_changed(main_thread, element);
    }
    bump_dom_tree_version(main_thread, element);
}

/// Has the style engine hear that the inline style of `element` changed. What that changes is which declaration wins
/// on this element, never which elements match, so it reaches the element and nothing else.
pub(crate) fn record_inline_style_changed(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    had_declarations: bool,
    has_declarations: bool,
) {
    let document = element.document();
    flush_deferred_style_change_event(main_thread, document);
    if !had_declarations && !has_declarations {
        return;
    }
    let Some((host, style_node)) = published_host(&element) else {
        note_unpublished_inline_style_that_may_follow_scrolling(main_thread, element);
        return;
    };

    // The block's contents moved even where the CSSOM object did not, so the identity that makes
    // this a change is a version rather than the object's address. The engine mints it as it
    // applies the delta.
    request_frame_for_first_non_replayable_input(host, document);
    let delta = FfiElementDeclarationDelta {
        node: style_node.raw(),
        old_block: had_declarations.into(),
        new_block: has_declarations.into(),
    };
    stage_element_declaration_delta(host, &delta);
    publish_inline_style(main_thread, element);
}

/// Gives `element` the declarations that `value`, the value of its style attribute, parses as, or an empty block where
/// the element takes no declarations from the attribute.
pub(super) fn set_inline_style_from_attribute(
    _: &mut MainThread<'_>,
    element: NodeRef,
    value: Option<BorrowedString<'_>>,
) {
    let core = element.element_core().expect("only an element has an inline style");
    if let Some(style) = core.inline_style().get() {
        let text = value.map_or_else(Utf16String::default, |value| value.to_utf16_string());
        set_declarations_from_text(element, style, &text);
        return;
    }
    let (declarations, are_shareable) = match value.filter(|value| !value.units().is_empty()) {
        Some(value) => parse_style_attribute(element.document(), value.units().into()),
        None => (SharedDeclarationBlock::default(), value.is_some()),
    };
    let declarations = Box::into_raw(Box::new(DeclarationBlock::new(declarations)));
    // SAFETY: The block is new, and nothing borrows the declarations the element had.
    unsafe { core.data().set_inline_declarations(declarations, are_shareable) };
}

/// The declarations that the value of the style attribute of `element` parses as, or none at all where it has no such
/// attribute.
pub(super) fn declarations_of_style_attribute(element: NodeRef) -> SharedDeclarationBlock {
    let core = element.element_core().expect("only an element has a style attribute");
    match style_attribute_index(core) {
        Some(index) => parse_style_attribute(element.document(), core.attributes()[index].value().units().into()).0,
        None => SharedDeclarationBlock::default(),
    }
}

/// The declarations that `text` parses as, and whether every element of the document that writes the text gets the same
/// block, which an edit through CSSOM replaces rather than changes.
fn parse_style_attribute(document: NodeRef, text: TokenizerInput<'_>) -> (SharedDeclarationBlock, bool) {
    let core = document.document_core();
    let in_quirks_mode = core.in_quirks_mode();
    let blocks = &core.style().ensure().inline_style_blocks;
    if let Some(shared) = blocks.borrow().find(text, in_quirks_mode) {
        return (shared, true);
    }
    let random_function_index = RandomFunctionIndex::default();
    let context = ParseContext {
        in_quirks_mode,
        random_function_index: Some(&random_function_index),
        ..ParseContext::default()
    };
    let parse = parse_shared_block(text, vec![RuleContext::Style], Nested::No, Some(&context), false);
    let declarations = parse.block_declarations();
    let is_shared = blocks.borrow_mut().insert(text, in_quirks_mode, &declarations);
    (declarations, is_shared)
}

fn set_declarations_from_text(element: NodeRef, style: InterfaceObjectRef, text: &Utf16String) {
    let in_quirks_mode = element.document().document_core().in_quirks_mode();
    (hooks().with_css_style_properties_block)(style, &mut |block| {
        block.cssom_set_text(text, CssomDeclarationContext::Style, in_quirks_mode);
    });
}

/// Gives `element`, which has no inline style, the declarations that `text` parses as. It gets no style attribute, so
/// no Content Security Policy blocks them.
pub(super) fn set_inline_style_without_an_attribute(main_thread: &mut MayRunScript<'_>, element: NodeRef, text: &str) {
    set_declarations_from_text(element, super::element::style(element), &Utf16String::from_utf8(text));
    record_inline_style_changed(main_thread, element, false, true);
}

/// Has `copy`, whose attributes are those of `source`, take the inline style declarations of `source`.
pub(super) fn clone_inline_style(main_thread: &mut MainThread<'_>, source: NodeRef, copy: NodeRef) {
    let source_core = source.element_core().expect("only an element has an inline style");
    let copy_core = copy.element_core().expect("the copy of an element is an element");
    // NB: A source whose style attribute still awaits its check leaves the copy to make that check once connected. So
    //     does a source in another document, whose declarations were checked against another policy.
    const AWAITS_CHECK: u8 = ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK;
    if !copy_core.has_inline_style() || source_core.has_state_flag(AWAITS_CHECK) || source.document() != copy.document()
    {
        return;
    }
    let Some(declarations) = inline_style_declarations(main_thread, source) else {
        return;
    };
    replace_inline_style(copy, &DeclarationBlock::new(declarations));
    copy_core.set_state_flag(AWAITS_CHECK, false);
}

/// Has `element`, which has an inline style, take `declarations`, a new block, in place of those of its style attribute.
pub(super) fn replace_inline_style(element: NodeRef, declarations: &DeclarationBlock) {
    let core = element.element_core().expect("only an element has an inline style");
    if let Some(style) = core.inline_style().get() {
        (hooks().with_css_style_properties_block)(style, &mut |block| {
            block.cssom_replace(declarations);
        });
    } else {
        // SAFETY: Nothing borrows the declarations of the element, and the other block is new.
        unsafe { core.data().replace_inline_declarations(declarations) };
    }
}

/// Publishes the declarations of the inline style of `element`, which it can arrive with.
pub(crate) fn publish_inline_style(main_thread: &MainThread<'_>, element: NodeRef) {
    if let Some((host, style_node)) = published_host(&element) {
        with_inline_style_block(main_thread, element, |block| {
            set_element_inline_style_properties(host, style_node, block);
        });
    }
}
