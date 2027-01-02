/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of an inline style that the style attribute of its element does not say as it is.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, Snapshot};

use crate::css::css_string::CssString;
use crate::css::declaration_block::{
    DeclarationBlock, DeclarationBlockBuilder, DeclarationRef, DeclaredProperty, SharedDeclarationBlock,
};
use crate::css::property_metadata::{property_id, property_is_shorthand, property_name};
use crate::css::serialize::{SerializationMode, TextSink, serialize_style_value};
use crate::css::style_compute::expand_shorthands_with;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::typed_om::{parse_declaration_value, property_from_name};
use crate::dom::attributes::synchronize_style_attribute;
use crate::dom::bindings::node;
use crate::dom::element::inline_style_declarations;
use crate::dom::inline_style::{declarations_of_style_attribute, replace_inline_style};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::stage::{MainThread, OnMainThread};

/// The declarations of an inline style, in their order. Once script has set one of them, the style attribute has the
/// text of CSSOM, which rounds numbers, and has nothing of a shorthand with variables that script has set a part of.
#[derive(Snapshot)]
pub struct SavedInlineStyle {
    #[snapshot("declarations")]
    declarations: Vec<SavedDeclaration>,
}

#[derive(Snapshot)]
struct SavedDeclaration {
    #[snapshot("property")]
    property: Utf16String,
    #[snapshot("value")]
    value: Utf16String,
    #[snapshot("important flag")]
    is_important: bool,
    /// What the inline style still has of a shorthand with variables. None for any other property.
    #[snapshot("parts of the shorthand")]
    parts_of_shorthand: Vec<Utf16String>,
}

impl SavedInlineStyle {
    /// None if the style attribute says all of it.
    pub(super) fn of(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<Self> {
        synchronize_style_attribute(main_thread, element);
        let declarations = inline_style_declarations(main_thread, element)?;
        let is_said_by_attribute = declarations_of_style_attribute(element).declares_the_same_as(&declarations);
        (!is_said_by_attribute).then(|| Self {
            declarations: SavedDeclaration::all_of(&declarations),
        })
    }

    /// Whether the element gets the same declarations again.
    pub(super) fn makes_inline_style_of(&self, main_thread: &MainThread<'_>, element: NodeRef) -> bool {
        let made_again = self.make(element);
        let declarations = inline_style_declarations(main_thread, element);
        made_again
            .zip(declarations)
            .is_some_and(|(made_again, declarations)| made_again.declares_the_same_as(&declarations))
    }

    /// Gives `element`, which has its attributes, the declarations. Runs no script.
    pub fn restore(&self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let element = node(cx, element);
        let has_inline_style = element.element_core().is_some_and(|core| core.has_inline_style());
        match self.make(element).filter(|_| has_inline_style) {
            Some(declarations) => {
                replace_inline_style(element, &DeclarationBlock::new(declarations));
                Ok(())
            }
            None => Err(Refusal::damaged("an inline style that the element can't have")),
        }
    }

    fn make(&self, element: NodeRef) -> Option<SharedDeclarationBlock> {
        let in_quirks_mode = element.document().document_core().in_quirks_mode();
        let mut block = DeclarationBlockBuilder::default();
        for declaration in &self.declarations {
            declaration.append_to(&mut block, in_quirks_mode)?;
        }
        Some(block.finish())
    }
}

impl SavedDeclaration {
    fn new(property: Utf16String, value: &StyleValueData, is_important: bool) -> Self {
        let mut text = TextSink::new();
        serialize_style_value(&mut text, value, SerializationMode::NormalForReparse);
        let text = text.into_utf16_string();
        // NB: A custom property can be empty, and no text at all parses as no value.
        let value = if text.is_empty() {
            Utf16String::from_utf8(" ")
        } else {
            text
        };
        Self {
            property,
            value,
            is_important,
            parts_of_shorthand: Vec::new(),
        }
    }

    fn all_of(block: &SharedDeclarationBlock) -> Vec<Self> {
        let custom_properties = block.custom_properties().iter().map(|property| {
            let DeclarationRef { value, important, .. } = property.declaration;
            Self::new(Utf16String::from_utf16(property.name.units()), value, important)
        });
        let mut all: Vec<_> = custom_properties.collect();
        let name_of = |property| Utf16String::from_utf8(property_name(property));
        let mut shorthand_before = None;
        for declaration in block.properties() {
            let (property, value) = as_written(declaration);
            if !property_is_shorthand(property) {
                all.push(Self::new(name_of(property), value, declaration.important));
                shorthand_before = None;
                continue;
            }
            let shorthand = Some((property, value, declaration.important));
            if shorthand != shorthand_before {
                all.push(Self::new(name_of(property), value, declaration.important));
                shorthand_before = shorthand;
            }
            let saved = all.last_mut().expect("the shorthand is there by now");
            saved.parts_of_shorthand.push(name_of(declaration.property_id));
        }
        all
    }

    /// Fails for what this build does not parse.
    fn append_to(&self, block: &mut DeclarationBlockBuilder, in_quirks_mode: bool) -> Option<()> {
        let (name, property) = property_from_name(&self.property)?;
        let value = parse_declaration_value(property, &name, &self.value, in_quirks_mode)?;
        let declare = |property_id, value: &RetainedStyleValueData| DeclaredProperty {
            property_id,
            important: self.is_important,
            value: value.clone().into_arc(),
        };
        if property == property_id::CUSTOM {
            let name = CssString::from_utf16(&name.to_utf16());
            block.set_custom_property(name, declare(property, &value));
            return Some(());
        }
        if !property_is_shorthand(property) {
            block.properties.push(declare(property, &value));
            return Some(());
        }
        let mut all_parts = Vec::new();
        expand_shorthands_with(property, &value, false, &mut |part, value, _| {
            all_parts.push(declare(part, value));
        });
        for name in &self.parts_of_shorthand {
            let (_, part) = property_from_name(name)?;
            let part = all_parts.iter().find(|declared| declared.property_id == part)?;
            block.properties.push(part.clone());
        }
        Some(())
    }
}

/// The property and the value that the declaration comes from: those of the shorthand, if it waits for the variables of
/// one, and its own otherwise.
fn as_written(declaration: DeclarationRef<'_>) -> (u16, &StyleValueData) {
    let (mut property, mut value): (_, &StyleValueData) = (declaration.property_id, declaration.value);
    while let StyleValueData::PendingSubstitution {
        original_shorthand,
        original_shorthand_value,
    } = value
    {
        property = *original_shorthand;
        value = original_shorthand_value.data();
    }
    (property, value)
}
