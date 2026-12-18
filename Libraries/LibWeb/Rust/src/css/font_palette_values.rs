/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The @font-palette-values rule, https://drafts.csswg.org/css-fonts-4/#font-palette-values

use crate::css::css_enums::keyword;
use crate::css::css_string::CssString;
use crate::css::descriptor_block::{DescriptorBlockData, FfiDescriptorBlock};
use crate::css::descriptor_metadata::descriptor_metadata;
use crate::css::ffi_support::FfiUtf16View;
use crate::css::parser::descriptor_parser::resolve_descriptor_integer;
use crate::css::rule::read::NativeRuleView;
use crate::css::style_value::StyleValueData;
use std::ffi::c_void;
use std::sync::Arc;

use crate::css::static_data::StaticArc;

/// The id of @font-palette-values among the at-rules with descriptors, AtRuleID::FontPaletteValues.
pub(crate) const FONT_PALETTE_VALUES_AT_RULE: u8 = 5;

pub struct FontPaletteValuesData {
    pub(crate) name: CssString,
    pub(crate) descriptors: StaticArc<DescriptorBlockData>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FontPaletteValuesData>();
};

pub struct FfiFontPaletteValues {
    name: CssString,
    descriptors: FfiDescriptorBlock,
}

impl FfiFontPaletteValues {
    pub(crate) fn new(data: Arc<FontPaletteValuesData>) -> Self {
        Self {
            name: data.name.clone(),
            descriptors: FfiDescriptorBlock::new(data.descriptors.clone()),
        }
    }

    pub(crate) fn name(&self) -> CssString {
        self.name.clone()
    }

    pub(crate) fn descriptors(&self) -> StaticArc<DescriptorBlockData> {
        self.descriptors.data()
    }

    pub(crate) fn descriptor_block(&self) -> &FfiDescriptorBlock {
        &self.descriptors
    }
}

/// What the base-palette descriptor of a rule selects.
/// https://drafts.csswg.org/css-fonts-4/#descdef-font-palette-values-base-palette
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontPaletteValuesBasePalette {
    /// The rule has no base-palette descriptor.
    None,
    Light,
    Dark,
    Index,
}

#[repr(C)]
pub struct FfiFontPaletteValuesBase {
    pub kind: FontPaletteValuesBasePalette,
    pub index: u16,
}

fn descriptor_value<'a>(descriptors: &'a DescriptorBlockData, name: &str) -> Option<&'a StyleValueData> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let id = descriptor_metadata(FONT_PALETTE_VALUES_AT_RULE, &name)?.id;
    descriptors
        .descriptors
        .iter()
        .find(|descriptor| descriptor.id == id)
        .map(|descriptor| &*descriptor.value)
}

/// The items of a comma-separated list, which a list of one collapses to.
fn list_items(value: &StyleValueData) -> Vec<&StyleValueData> {
    match value {
        StyleValueData::ValueList {
            separator: 1, values, ..
        } => values
            .as_slice()
            .iter()
            .filter_map(|value| value.optional_data())
            .collect(),
        value => vec![value],
    }
}

fn palette_index(value: &StyleValueData) -> Option<u16> {
    // NB: A palette index past the last that a font can have selects no palette of it, as 65535 does.
    let index = resolve_descriptor_integer(value, None)?;
    Some(u16::try_from(index).unwrap_or(u16::MAX))
}

/// Reads an @font-palette-values rule: calls `name` with its name, `family` with each family it applies to and
/// `override_color` with each entry of its override-colors (an index and a color in ARGB), and answers its base-palette.
///
/// # Safety
/// The view must be of an @font-palette-values rule. The callbacks must not retain the views they are given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_rule_view_font_palette_values(
    view: &NativeRuleView<'_>,
    context: *mut c_void,
    name: unsafe extern "C" fn(*mut c_void, FfiUtf16View<'_>),
    family: unsafe extern "C" fn(*mut c_void, FfiUtf16View<'_>),
    override_color: unsafe extern "C" fn(*mut c_void, u16, u32),
) -> FfiFontPaletteValuesBase {
    let rule_name = view
        .rule
        .definition_name()
        .expect("a @font-palette-values rule has a name");
    // SAFETY: The caller passes a callback that does not retain the view.
    unsafe { name(context, FfiUtf16View::from_utf16(rule_name.units())) };

    let descriptors = view
        .rule
        .descriptors()
        .expect("a @font-palette-values rule has descriptors");
    if let Some(families) = descriptor_value(&descriptors, "font-family") {
        for item in list_items(families) {
            let units = match item {
                StyleValueData::CustomIdent { custom_ident } => custom_ident.units(),
                StyleValueData::String { string, .. } => string.units(),
                _ => continue,
            };
            // SAFETY: The caller passes a callback that does not retain the view.
            unsafe { family(context, FfiUtf16View::from_utf16(units)) };
        }
    }

    if let Some(overrides) = descriptor_value(&descriptors, "override-colors") {
        for item in list_items(overrides) {
            let StyleValueData::ValueList { values, .. } = item else {
                continue;
            };
            let [index, color] = values.as_slice() else {
                continue;
            };
            let (Some(index), Some(color)) = (
                index.optional_data().and_then(palette_index),
                color.optional_data().and_then(|color| {
                    crate::css::color_resolution::to_color(color, &crate::css::color_resolution::EMPTY_INPUT)
                }),
            ) else {
                continue;
            };
            let argb =
                u32::from(color.a) << 24 | u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b);
            // SAFETY: The caller passes a valid callback.
            unsafe { override_color(context, index, argb) };
        }
    }

    match descriptor_value(&descriptors, "base-palette") {
        Some(StyleValueData::Keyword {
            keyword: keyword::LIGHT,
        }) => FfiFontPaletteValuesBase {
            kind: FontPaletteValuesBasePalette::Light,
            index: 0,
        },
        Some(StyleValueData::Keyword { keyword: keyword::DARK }) => FfiFontPaletteValuesBase {
            kind: FontPaletteValuesBasePalette::Dark,
            index: 0,
        },
        value => match value.and_then(palette_index) {
            Some(index) => FfiFontPaletteValuesBase {
                kind: FontPaletteValuesBasePalette::Index,
                index,
            },
            None => FfiFontPaletteValuesBase {
                kind: FontPaletteValuesBasePalette::None,
                index: 0,
            },
        },
    }
}
