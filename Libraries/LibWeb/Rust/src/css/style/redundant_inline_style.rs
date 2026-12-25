/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which declarations of the inline style of an element repeat what the element computes without them, which the
//! selection replacement removes from pasted content.

use super::bridge::{FfiRecordDemand, retain_host_record};
use super::computed::ViewLonghands;
use super::engine_calls::style_engine_answer_record_demand;
use super::pipeline::Record;
use crate::css::declaration_block::{DeclarationBlockBuilder, DeclarationRef};
use crate::css::property_metadata::{expanded_longhands_for_shorthand, property_is_shorthand};
use crate::css::serialize::{SerializationMode, TextSink, serialize_a_css_declaration_block, serialize_style_value};
use crate::css::style_value::StyleValueData;
use crate::dom::cssom_view::{forced_read, host_of};
use crate::dom::document::{UpdateLayoutReason, update_layout_if_needed_for_node};
use crate::dom::element::{as_element, inline_style_declarations};
use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;
use ak::Utf16String;

/// What is left of the inline style of an element once the declarations that repeat what the element computes without
/// them are removed.
pub(crate) enum InlineStyleRedundancy {
    /// None of them do, or the element has no inline style or computed style to compare.
    None,
    /// The serialization of the declarations that do not.
    Some(Utf16String),
    All,
}

/// The value of a longhand in a computed style, as its base record holds it, or as its animated overlay holds it where
/// that overrides the record.
fn effective_value(style: &Record, property: u16) -> &StyleValueData {
    let (base, overlay) = match style.sample_of_animations() {
        Some(sample) => (&*sample.base, Some(&*sample.animated_overlay)),
        None => (style, None),
    };
    ViewLonghands::of_record(base).effective_value(overlay, property).data()
}

fn computed_property_values_are_equivalent(
    property: u16,
    with_inline_style: &Record,
    without_inline_style: &Record,
) -> bool {
    let value_with_inline_style = effective_value(with_inline_style, property);
    let value_without_inline_style = effective_value(without_inline_style, property);
    if value_with_inline_style == value_without_inline_style {
        return true;
    }

    // Computed values can retain different internal representations after reconstruction even when their canonical
    // CSS serialization is identical. Editing style comparison treats those representations as equivalent.
    let serialized = |value| {
        let mut sink = TextSink::new();
        serialize_style_value(&mut sink, value, SerializationMode::Normal);
        sink.into_utf16_string()
    };
    serialized(value_with_inline_style) == serialized(value_without_inline_style)
}

// NB: A shorthand written with an arbitrary substitution function is a declaration beside the longhands pending it, and
//     only the longhands compute. They stay or go together, as a pending longhand alone would serialize to nothing.
fn inline_declaration_is_redundant(
    declaration: DeclarationRef<'_>,
    with_inline_style: &Record,
    without_inline_style: &Record,
) -> bool {
    let mut property = declaration.property_id;
    let mut value: &StyleValueData = declaration.value;
    while let StyleValueData::PendingSubstitution {
        original_shorthand,
        original_shorthand_value,
    } = value
    {
        property = *original_shorthand;
        value = original_shorthand_value.data();
    }
    if !property_is_shorthand(property) {
        return computed_property_values_are_equivalent(property, with_inline_style, without_inline_style);
    }
    expanded_longhands_for_shorthand(property)
        .iter()
        .all(|&longhand| computed_property_values_are_equivalent(longhand, with_inline_style, without_inline_style))
}

/// Compares what `element` computes with and without its inline style, as the selection replacement does to remove
/// the declarations of pasted content that merely repeat its cascade context.
///
/// Brings the style and the layout of `element` up to date. Runs no script, and leaves the tree as it is.
// INTEROP: Blink and WebKit remove styles supplied by matched rules and the insertion context after inserting the
//          fragment. Comparing the two cascades directly gives us the same property-level decision without making
//          speculative live DOM mutations, which would be observable and would create bogus undo commands.
pub(crate) fn inline_style_without_redundant_declarations(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> InlineStyleRedundancy {
    let Some(inline_style) = inline_style_declarations(main_thread, element) else {
        return InlineStyleRedundancy::None;
    };
    update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::NavigableSelectedText);
    let Some(with_inline_style) = as_element(main_thread, element).installed_style() else {
        return InlineStyleRedundancy::None;
    };

    // What the element would compute to without its inline declaration, which the style engine answers privately
    // without touching the live element. An element it gives no answer for keeps its inline style.
    let without_inline_style = host_of(main_thread, element)
        .zip(element.style_node_id())
        .and_then(|(host, node)| {
            let answer = style_engine_answer_record_demand(
                host,
                host.begun_read_of_script_call(forced_read()),
                node.raw(),
                FfiRecordDemand::ElementReadWithoutInlineStyle as u32,
            );
            // SAFETY: The engine holds the record it answers with until the element's styles are next read or settled.
            unsafe { retain_host_record(answer.record.host_record.cast()) }
        });
    let Some(without_inline_style) = without_inline_style else {
        return InlineStyleRedundancy::None;
    };

    let mut retained = DeclarationBlockBuilder::default();
    let mut some_are_redundant = false;
    for declaration in inline_style.properties() {
        if inline_declaration_is_redundant(declaration, with_inline_style, &without_inline_style) {
            some_are_redundant = true;
        } else {
            retained.append_in_specified_order(declaration.to_declared());
        }
    }
    if !some_are_redundant {
        return InlineStyleRedundancy::None;
    }
    for property in inline_style.custom_properties().iter() {
        retained.set_custom_property(property.name.clone(), property.declaration.to_declared());
    }

    let serialized = serialize_a_css_declaration_block(&retained.finish()).into_utf16_string();
    if serialized.is_empty() {
        InlineStyleRedundancy::All
    } else {
        InlineStyleRedundancy::Some(serialized)
    }
}
