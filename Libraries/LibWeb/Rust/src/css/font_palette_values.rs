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
use crate::css::parser::descriptor_parser::resolve_descriptor_integer;
use crate::css::rule::read::RuleRef;
use crate::css::style_value::StyleValueData;
use libgfx_rust::face_font::{BasePalette, RequestedPalette};
use libgfx_rust::font::FfiFontPaletteOverride;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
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

/// What an @font-palette-values rule declares, and the families it declares it for.
pub(crate) struct DeclaredFontPaletteValues {
    pub(crate) name: CssString,
    pub(crate) families: Vec<CssString>,
    pub(crate) palette: RequestedPalette,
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

/// The families that an @font-palette-values rule applies to.
pub(crate) fn font_palette_values_families(descriptors: &DescriptorBlockData) -> Vec<CssString> {
    let Some(families) = descriptor_value(descriptors, "font-family") else {
        return Vec::new();
    };
    list_items(families)
        .into_iter()
        .filter_map(|item| match item {
            StyleValueData::CustomIdent { custom_ident } => Some(custom_ident.clone()),
            StyleValueData::String { string, .. } => Some(string.clone()),
            _ => None,
        })
        .collect()
}

impl DeclaredFontPaletteValues {
    pub(crate) fn of(rule: RuleRef<'_>) -> Self {
        let descriptors = rule.descriptors().expect("a @font-palette-values rule has descriptors");

        // https://drafts.csswg.org/css-fonts-4/#descdef-font-palette-values-override-colors
        let mut overrides: Vec<FfiFontPaletteOverride> = Vec::new();
        let mut override_positions = HashMap::<u16, usize>::new();
        for item in descriptor_value(&descriptors, "override-colors").map_or_else(Vec::new, list_items) {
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
            // NB: A palette has at most 65535 entries, so the last index names none. Of the overrides of one entry, the
            //     last applies, so at most one per entry is kept.
            if index == u16::MAX {
                continue;
            }
            let color =
                u32::from(color.a) << 24 | u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b);
            match override_positions.entry(index) {
                Entry::Occupied(position) => overrides[*position.get()].color = color,
                Entry::Vacant(position) => {
                    position.insert(overrides.len());
                    overrides.push(FfiFontPaletteOverride { index, color });
                }
            }
        }

        // https://drafts.csswg.org/css-fonts-4/#descdef-font-palette-values-base-palette
        let base = match descriptor_value(&descriptors, "base-palette") {
            Some(StyleValueData::Keyword {
                keyword: keyword::LIGHT,
            }) => BasePalette::Light,
            Some(StyleValueData::Keyword { keyword: keyword::DARK }) => BasePalette::Dark,
            value => value
                .and_then(palette_index)
                .map_or(BasePalette::Normal, BasePalette::Index),
        };

        Self {
            name: rule.definition_name().expect("a @font-palette-values rule has a name"),
            families: font_palette_values_families(&descriptors),
            palette: RequestedPalette {
                base,
                overrides: overrides.into(),
            },
        }
    }
}
