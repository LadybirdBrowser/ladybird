/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The computed style, the fonts and the box of an element, as DevTools shows them.

use ak::Utf16FlyString;

use super::computed_style_read::computed_style_value;
use super::pipeline::Record;
use super::reaction_application::FfiStyleUpdateMode;
use super::style_update::update_style_for_element;
use crate::animations::bindings_api::pseudo_element_name;
use crate::css::css_pixels::CssPixels;
use crate::css::property_metadata::{
    FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, property_id, property_name,
};
use crate::css::resolved_value::has_committed_box;
use crate::css::serialize::serialize_style_value_to_utf16;
use crate::css::style_value::StyleValueData;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::{main_thread_and_node, may_run_script_and_node};
use crate::dom::cssom_view::{document_element, forced_read, host_of, layout_node};
use crate::dom::document::{UpdateLayoutReason, update_layout};
use crate::dom::node::NodeCell;
use crate::dom::pseudo_element::synthetic_pseudo_elements;
use crate::dom::render_state_testing::debug_description;
use crate::layout::node_facts::kind_is_box;
use crate::layout::script_entries::{box_model, content_size};
use crate::painting::paint_read::GeometryRead;
use crate::painting::paintable_data::FfiPixelBox;
use crate::stage::{MainThread, OnMainThread};

/// A property of a computed style, by its name and its serialized value.
pub type ComputedProperty = (String, String);

pub struct UsedFont {
    pub family: String,
    pub point_size: f32,
    pub weight: u16,
}

pub struct InspectedBox {
    pub content_width: CssPixels,
    pub content_height: CssPixels,
    pub margin: FfiPixelBox,
    pub padding: FfiPixelBox,
    pub border: FfiPixelBox,
    /// The computed values that explain the size and the place of the box.
    pub properties: Vec<ComputedProperty>,
}

/// The layout of an element that has some.
pub enum InspectedLayout {
    /// The element has no box of its own that layout laid out.
    NoBox,
    Box(InspectedBox),
}

fn serialized(value: &StyleValueData) -> String {
    String::from_utf16_lossy(&serialize_style_value_to_utf16(value))
}

fn string_of(name: &Utf16FlyString) -> String {
    String::from_utf16_lossy(&name.to_utf16())
}

fn computed_longhand(style: &Record, property: u16) -> ComputedProperty {
    let value = computed_style_value(style, property).expect("a longhand has a computed value");
    (property_name(property).to_owned(), serialized(&value))
}

/// Every longhand of the style of `element`, and then every custom property it has a value of.
fn computed_properties(main_thread: &MainThread<'_>, element: AbstractElement) -> Option<Vec<ComputedProperty>> {
    let style = element.installed_style(main_thread)?;
    let mut properties: Vec<_> = (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID)
        .map(|property| computed_longhand(style, property))
        .collect();
    if let Some(custom_properties) = element.custom_property_data(main_thread) {
        custom_properties.for_each_entry(|entry| {
            properties.push((string_of(&entry.name), serialized(entry.value.data())));
        });
    }
    Some(properties)
}

/// Brings the style and the layout of the element, or of its pseudo-element, up to date. Whether it has a style, and so
/// anything to inspect.
pub fn prepare_to_inspect(cx: impl OnMainThread, element: &NodeCell, pseudo_element: Option<u8>) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    let target = AbstractElement {
        element,
        pseudo_element,
    };
    update_style_for_element(&mut main_thread, target, FfiStyleUpdateMode::Normal);
    if target.installed_style(&main_thread).is_none() {
        return false;
    }
    update_layout(&mut main_thread, element.document(), UpdateLayoutReason::Debugging);
    true
}

/// The computed style of the element, or of its pseudo-element, if it has one.
pub fn inspected_computed_style(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
) -> Option<Vec<ComputedProperty>> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    computed_properties(
        &main_thread,
        AbstractElement {
            element,
            pseudo_element,
        },
    )
}

/// The fonts that the text of the element, or of its pseudo-element, is drawn with, but for faces that wait on their
/// load.
pub fn used_fonts(cx: impl OnMainThread, element: &NodeCell, pseudo_element: Option<u8>) -> Vec<UsedFont> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let target = AbstractElement {
        element,
        pseudo_element,
    };
    let Some(style) = target.installed_style(&main_thread) else {
        return Vec::new();
    };
    let fonts = style.computed_values().font().frozen_font_list.list();
    fonts
        .into_iter()
        .flat_map(|fonts| fonts.own_fonts())
        .map(|font| UsedFont {
            family: string_of(&font.typeface().facts().family),
            point_size: font.facts().request.point_size,
            weight: font.facts().style.weight,
        })
        .collect()
}

/// The layout of the element, which is up to date, if it is laid out, with computed values of the element or of its
/// pseudo-element.
pub fn inspected_layout(
    cx: impl OnMainThread,
    element: &NodeCell,
    pseudo_element: Option<u8>,
) -> Option<InspectedLayout> {
    let (main_thread, element) = main_thread_and_node(cx, element);
    let target = AbstractElement {
        element,
        pseudo_element,
    };
    let style = target.installed_style(&main_thread)?;
    let host = host_of(&main_thread, element)?;
    let node = layout_node(&main_thread, host, element)?;
    let is_box = host.read_rows(forced_read(), false, |rows| {
        rows.node_kind_if_live(node).is_some_and(kind_is_box)
    });
    if !is_box || !has_committed_box(host, node) {
        return Some(InspectedLayout::NoBox);
    }
    let size = content_size(host, node);
    let metrics = box_model(host, node);
    Some(InspectedLayout::Box(InspectedBox {
        content_width: size.width,
        content_height: size.height,
        margin: metrics.margin,
        padding: metrics.padding,
        border: metrics.border,
        properties: [
            property_id::BOX_SIZING,
            property_id::DISPLAY,
            property_id::FLOAT,
            property_id::LINE_HEIGHT,
            property_id::POSITION,
            property_id::Z_INDEX,
        ]
        .map(|property| computed_longhand(style, property))
        .into(),
    }))
}

/// Logs the computed style of every element of the document, and of its pseudo-elements, in tree order.
pub fn dump_computed_styles(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let Some(root) = document_element(document) else {
        return;
    };
    for element in root.inclusive_descendants().filter(|node| node.is_element()) {
        update_style_for_element(
            &mut main_thread,
            AbstractElement::of_element(element),
            FfiStyleUpdateMode::Normal,
        );
        let description = String::from_utf16_lossy(&debug_description(&main_thread, element));
        for pseudo_element in std::iter::once(None).chain(synthetic_pseudo_elements(element).map(Some)) {
            let target = AbstractElement {
                element,
                pseudo_element,
            };
            let Some(properties) = computed_properties(&main_thread, target) else {
                continue;
            };
            match pseudo_element {
                None => ak::dbgln!("+ Element {description}"),
                Some(kind) => ak::dbgln!("+ PseudoElement {description}::{}", pseudo_element_name(kind)),
            }
            for (name, value) in properties {
                ak::dbgln!("|  {name} = {value}");
            }
            ak::dbgln!("---");
        }
    }
}
