/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
use crate::css::ffi_support::FfiUtf16View;
use crate::css::parser::value_parser::equals_ascii_case_insensitive;
use crate::css::style::bridge::FontResolutionFeatureInput;
use crate::css::style_value::{FunctionPayload, StyleValueData};
use libgfx_rust::font::{FfiShapeFeature, FfiVariationAxis};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FontFeatureValuesRuleKind {
    Annotation,
    CharacterVariant,
    HistoricalForms,
    Ornaments,
    Styleset,
    Stylistic,
    Swash,
}

#[derive(Clone)]
pub(crate) struct FeatureValueEntry {
    name: Arc<[u16]>,
    values: Vec<u32>,
}

#[derive(Clone, Default)]
pub(crate) struct FeatureValueMap {
    entries: Vec<FeatureValueEntry>,
    indices: HashMap<Arc<[u16]>, usize>,
}

#[derive(Clone, Default)]
pub struct FontFeatureValuesData {
    pub(crate) families: Vec<CssString>,
    pub(crate) maps: [FeatureValueMap; 7],
}

impl FontFeatureValuesData {
    pub(crate) fn set(&mut self, kind: FontFeatureValuesRuleKind, name: &[u16], values: Vec<u32>) {
        let map = &mut self.maps[kind as usize];
        if let Some(&index) = map.indices.get(name) {
            map.entries[index].values = values;
        } else {
            let name: Arc<[u16]> = name.into();
            map.indices.insert(name.clone(), map.entries.len());
            map.entries.push(FeatureValueEntry { name, values });
        }
    }

    pub(crate) fn get(&self, kind: FontFeatureValuesRuleKind, name: &[u16]) -> Option<&[u32]> {
        let map = &self.maps[kind as usize];
        Some(&map.entries[*map.indices.get(name)?].values)
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FontFeatureValuesData>();
};

// Document-local consumers retain the same mutable owner. Independent sheets
// share only the immutable parsed data and copy it on mutation.
pub struct FontFeatureValuesRule {
    data: RefCell<Arc<FontFeatureValuesData>>,
}

impl FontFeatureValuesRule {
    pub(crate) fn snapshot(&self) -> Arc<FontFeatureValuesData> {
        self.data.borrow().clone()
    }
    pub(crate) fn families_text(&self) -> Vec<ak::Utf16String> {
        let data = self.data.borrow();
        data.families
            .iter()
            .map(|family| ak::Utf16String::from_utf16(family.units()))
            .collect()
    }

    pub(crate) fn set_families_text(&self, families: Vec<ak::Utf16String>) {
        let families = families
            .iter()
            .map(|family| CssString::from_utf16(&family.to_utf16()))
            .collect();
        Arc::make_mut(&mut self.data.borrow_mut()).families = families;
    }

    pub(crate) fn set_value(&self, kind: FontFeatureValuesRuleKind, name: &[u16], values: Vec<u32>) {
        Arc::make_mut(&mut self.data.borrow_mut()).set(kind, name, values);
    }

    pub(crate) fn remove_value(&self, kind: FontFeatureValuesRuleKind, name: &[u16]) -> bool {
        let mut data = self.data.borrow_mut();
        let Some(&index) = data.maps[kind as usize].indices.get(name) else {
            return false;
        };
        let map = &mut Arc::make_mut(&mut data).maps[kind as usize];
        map.indices.remove(name);
        map.entries.remove(index);
        for (index, entry) in map.entries.iter().enumerate().skip(index) {
            *map.indices.get_mut(&entry.name).unwrap() = index;
        }
        true
    }

    pub(crate) fn clear_values(&self, kind: FontFeatureValuesRuleKind) {
        let mut data = self.data.borrow_mut();
        if !data.maps[kind as usize].entries.is_empty() {
            let map = &mut Arc::make_mut(&mut data).maps[kind as usize];
            map.entries.clear();
            map.indices.clear();
        }
    }

    pub(crate) fn entries_of(&self, kind: FontFeatureValuesRuleKind) -> Vec<(ak::Utf16String, Vec<u32>)> {
        let data = self.data.borrow();
        data.maps[kind as usize]
            .entries
            .iter()
            .map(|entry| (ak::Utf16String::from_utf16(&entry.name), entry.values.clone()))
            .collect()
    }

    pub(crate) fn new(data: Arc<FontFeatureValuesData>) -> Self {
        Self {
            data: RefCell::new(data),
        }
    }
}

#[cfg(test)]
#[repr(C)]
pub struct FfiFeatureValueEntry<'a> {
    pub name: FfiUtf16View<'a>,
    pub values: *const u32,
    pub count: usize,
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_font_feature_values_family_count(owner: &FontFeatureValuesRule) -> usize {
    owner.data.borrow().families.len()
}

/// # Safety
/// The caller must not change the rule's values while it uses the returned view.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_font_feature_values_family_at(
    owner: &FontFeatureValuesRule,
    index: usize,
) -> FfiUtf16View<'_> {
    // SAFETY: The caller reads the family before it next changes the rule's values.
    let data = unsafe { owner.data.try_borrow_unguarded() }.expect("the values are not being changed");
    FfiUtf16View::from_utf16(data.families[index].units())
}

#[cfg(test)]
pub(crate) unsafe fn rust_font_feature_values_set_families(
    owner: &FontFeatureValuesRule,
    families: *const FfiUtf16View,
    count: usize,
) {
    let families = (0..count)
        .map(|index| CssString::from_utf16(&unsafe { (*families.add(index)).to_utf16() }.unwrap()))
        .collect();
    Arc::make_mut(&mut owner.data.borrow_mut()).families = families;
}

#[cfg(test)]
pub extern "C" fn rust_font_feature_values_count(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
) -> usize {
    owner.data.borrow().maps[kind as usize].entries.len()
}

#[cfg(test)]
pub extern "C" fn rust_font_feature_values_find(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
    name: FfiUtf16View,
) -> usize {
    let name = name.to_utf16().unwrap();
    owner.data.borrow().maps[kind as usize]
        .indices
        .get(name.as_slice())
        .copied()
        .unwrap_or(usize::MAX)
}

/// # Safety
/// The caller must not change the rule's values while it uses the returned entry.
#[cfg(test)]
pub unsafe extern "C" fn rust_font_feature_values_at(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
    index: usize,
) -> FfiFeatureValueEntry<'_> {
    // SAFETY: The caller reads the entry before it next changes the rule's values.
    let data = unsafe { owner.data.try_borrow_unguarded() }.expect("the values are not being changed");
    let entry = &data.maps[kind as usize].entries[index];
    FfiFeatureValueEntry {
        name: FfiUtf16View::from_utf16(&entry.name),
        values: entry.values.as_ptr(),
        count: entry.values.len(),
    }
}

#[cfg(test)]
pub unsafe extern "C" fn rust_font_feature_values_set(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
    name: FfiUtf16View,
    values: *const u32,
    count: usize,
) {
    let name = name.to_utf16().unwrap();
    // Copy borrowed inputs before COW can release or replace their storage.
    let values = (0..count)
        .map(|index| unsafe { *values.add(index) })
        .collect::<Vec<_>>();
    owner.set_value(kind, &name, values);
}

#[cfg(test)]
pub extern "C" fn rust_font_feature_values_remove(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
    name: FfiUtf16View,
) -> bool {
    owner.remove_value(kind, &name.to_utf16().unwrap())
}

#[cfg(test)]
pub extern "C" fn rust_font_feature_values_clear(owner: &FontFeatureValuesRule, kind: FontFeatureValuesRuleKind) {
    owner.clear_values(kind);
}

/// The OpenType features that a style asks of a font. A later setting of a tag wins.
#[derive(Default)]
pub(crate) struct ShapeFeatures {
    pub(crate) features: Vec<FfiShapeFeature>,
    /// For each of the features, whether only the features enabled by default set it.
    pub(crate) set_by_default: Vec<bool>,
}

impl ShapeFeatures {
    fn set(&mut self, tag: &[u8; 4], value: u32) {
        self.store(tag, value, false, false);
    }

    /// Sets a feature that is enabled by default, which the font-feature-settings descriptor of an
    /// @font-face rule may change.
    fn set_by_default(&mut self, tag: &[u8; 4], value: u32) {
        self.store(tag, value, false, true);
    }

    fn store(&mut self, tag: &[u8; 4], value: u32, set_by_feature_settings: bool, set_by_default: bool) {
        // NB: A later setting of the feature changes its value, but font-variant-caps still asks for it.
        match self.features.iter().position(|feature| feature.tag == *tag) {
            Some(index) => {
                let feature = &mut self.features[index];
                (feature.value, feature.set_by_feature_settings) = (value, set_by_feature_settings);
                self.set_by_default[index] = set_by_default;
            }
            None => {
                self.features.push(FfiShapeFeature {
                    tag: *tag,
                    value,
                    set_by_feature_settings,
                    requested_by_font_variant_caps: false,
                });
                self.set_by_default.push(set_by_default);
            }
        }
    }

    /// Turns on a feature that font-variant-caps asks for.
    fn request_for_font_variant_caps(&mut self, tag: &[u8; 4]) {
        self.set(tag, 1);
        if let Some(feature) = self.features.iter_mut().find(|feature| feature.tag == *tag) {
            feature.requested_by_font_variant_caps = true;
        }
    }
}

/// The keywords a computed `font-variant-*` tuple holds, in its slot order: absent ones are `None`.
fn tuple_keywords(value: Option<&StyleValueData>) -> impl Iterator<Item = Option<u16>> + '_ {
    let slots = match value {
        Some(StyleValueData::Tuple { values }) => values.as_slice(),
        _ => &[],
    };
    slots.iter().map(|slot| match slot.optional_data() {
        Some(StyleValueData::Keyword { keyword }) => Some(*keyword),
        _ => None,
    })
}

fn keyword_of(value: Option<&StyleValueData>) -> Option<u16> {
    match value {
        Some(StyleValueData::Keyword { keyword }) => Some(*keyword),
        _ => None,
    }
}

fn integer_of(value: &StyleValueData) -> Option<i32> {
    match value {
        StyleValueData::Integer { value } => Some(*value),
        calculated @ StyleValueData::Calculated { .. } => {
            crate::css::calc::resolve_calculated_integer_without_context(calculated)
        }
        _ => None,
    }
}

/// The OpenType features that the computed values of a font resolution request ask for, each none for a property with
/// its initial value. `lookup` finds the names in `font-variant-alternates` in the `@font-feature-values` of a family.
/// https://drafts.csswg.org/css-fonts-4/#feature-variation-precedence
pub(crate) fn font_shape_features<'values>(
    value: impl Fn(FontResolutionFeatureInput) -> Option<&'values StyleValueData>,
    lookup: impl Fn(FontFeatureValuesRuleKind, &[u16]) -> Option<&'values [u32]>,
) -> ShapeFeatures {
    use crate::css::css_enums::keyword::*;
    use FontResolutionFeatureInput as Input;
    let mut shape = ShapeFeatures::default();

    // 10. Font features implied by the value of the font-variant property, the related font-variant
    //     subproperties and any other CSS property that uses OpenType features (e.g. the
    //     font-kerning property) are applied.
    // https://drafts.csswg.org/css-fonts/#font-variant-ligatures-prop
    let optimize_speed = keyword_of(value(Input::TextRendering)) == Some(OPTIMIZESPEED);
    let ligatures = value(Input::FontVariantLigatures).filter(|ligatures| keyword_of(Some(ligatures)) != Some(NORMAL));
    if keyword_of(ligatures) == Some(NONE) {
        for tag in [b"liga", b"clig", b"dlig", b"hlig", b"calt"] {
            shape.set(tag, 0);
        }
    } else if ligatures.is_none() && optimize_speed {
        // AD-HOC: text-rendering: optimizeSpeed disables the ligatures normal enables.
        for tag in [b"liga", b"clig", b"dlig", b"hlig", b"calt"] {
            shape.set_by_default(tag, 0);
        }
    } else if ligatures.is_none() {
        // A value of normal specifies that common default features are enabled.
        shape.set_by_default(b"liga", 1);
        shape.set_by_default(b"clig", 1);
    }
    for keyword in tuple_keywords(ligatures).flatten() {
        let (tags, value): (&[&[u8; 4]], u32) = match keyword {
            COMMON_LIGATURES => (&[b"liga", b"clig"], 1),
            NO_COMMON_LIGATURES => (&[b"liga", b"clig"], 0),
            DISCRETIONARY_LIGATURES => (&[b"dlig"], 1),
            NO_DISCRETIONARY_LIGATURES => (&[b"dlig"], 0),
            HISTORICAL_LIGATURES => (&[b"hlig"], 1),
            NO_HISTORICAL_LIGATURES => (&[b"hlig"], 0),
            CONTEXTUAL => (&[b"calt"], 1),
            NO_CONTEXTUAL => (&[b"calt"], 0),
            _ => continue,
        };
        tags.iter().for_each(|tag| shape.set(tag, value));
    }

    // https://drafts.csswg.org/css-fonts/#font-variant-position-prop
    // https://drafts.csswg.org/css-fonts/#font-variant-caps-prop
    // https://drafts.csswg.org/css-fonts/#font-variant-numeric-prop
    // https://drafts.csswg.org/css-fonts/#font-variant-east-asian-prop
    let keywords = [Input::FontVariantPosition, Input::FontVariantCaps]
        .into_iter()
        .map(|input| keyword_of(value(input)))
        .chain(tuple_keywords(value(Input::FontVariantNumeric)))
        .chain(tuple_keywords(value(Input::FontVariantEastAsian)));
    for keyword in keywords.flatten() {
        let tags: &[&[u8; 4]] = match keyword {
            SUB => &[b"subs"],
            SUPER => &[b"sups"],
            SMALL_CAPS => &[b"smcp"],
            ALL_SMALL_CAPS => &[b"c2sc", b"smcp"],
            PETITE_CAPS => &[b"pcap"],
            ALL_PETITE_CAPS => &[b"c2pc", b"pcap"],
            UNICASE => &[b"unic"],
            TITLING_CAPS => &[b"titl"],
            OLDSTYLE_NUMS => &[b"onum"],
            LINING_NUMS => &[b"lnum"],
            PROPORTIONAL_NUMS => &[b"pnum"],
            TABULAR_NUMS => &[b"tnum"],
            DIAGONAL_FRACTIONS => &[b"frac"],
            STACKED_FRACTIONS => &[b"afrc"],
            ORDINAL => &[b"ordn"],
            SLASHED_ZERO => &[b"zero"],
            JIS78 => &[b"jp78"],
            JIS83 => &[b"jp83"],
            JIS90 => &[b"jp90"],
            JIS04 => &[b"jp04"],
            SIMPLIFIED => &[b"smpl"],
            TRADITIONAL => &[b"trad"],
            FULL_WIDTH => &[b"fwid"],
            PROPORTIONAL_WIDTH => &[b"pwid"],
            RUBY => &[b"ruby"],
            _ => continue,
        };
        if matches!(
            keyword,
            SMALL_CAPS | ALL_SMALL_CAPS | PETITE_CAPS | ALL_PETITE_CAPS | UNICASE | TITLING_CAPS
        ) {
            tags.iter().for_each(|tag| shape.request_for_font_variant_caps(tag));
        } else {
            tags.iter().for_each(|tag| shape.set(tag, 1));
        }
    }

    // https://drafts.csswg.org/css-fonts/#font-variant-alternates-prop
    // FIXME: These values never apply to generic font families
    let alternates = match value(Input::FontVariantAlternates) {
        Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
        _ => &[],
    };
    for alternate in alternates.iter().map(|alternate| alternate.data()) {
        let StyleValueData::Function(function_payload) = alternate else {
            if keyword_of(Some(alternate)) == Some(HISTORICAL_FORMS) {
                shape.set(b"hist", 1);
            }
            continue;
        };
        let FunctionPayload { name, value } = &**function_payload;
        let Some(kind) = [
            ("stylistic", FontFeatureValuesRuleKind::Stylistic),
            ("styleset", FontFeatureValuesRuleKind::Styleset),
            ("character-variant", FontFeatureValuesRuleKind::CharacterVariant),
            ("swash", FontFeatureValuesRuleKind::Swash),
            ("ornaments", FontFeatureValuesRuleKind::Ornaments),
            ("annotation", FontFeatureValuesRuleKind::Annotation),
        ]
        .into_iter()
        .find_map(|(function, kind)| equals_ascii_case_insensitive(name.units(), function.as_bytes()).then_some(kind)) else {
            continue;
        };
        let names = match value.data() {
            StyleValueData::ValueList { values, .. } => values.as_slice(),
            _ => &[],
        };
        for feature_name in names {
            let feature_name = match feature_name.data() {
                StyleValueData::CustomIdent { custom_ident } => custom_ident.units(),
                StyleValueData::String { string, .. } => string.units(),
                _ => continue,
            };
            let Some(feature_values) = lookup(kind, feature_name) else {
                continue;
            };
            let Some(&first) = feature_values.first() else {
                continue;
            };
            match kind {
                // https://drafts.csswg.org/css-fonts/#multi-value-features
                // Values between 1 and 99 enable OpenType features ss01 through ss99 and cv01
                // through cv99; greater ones and 0 enable none. A second character-variant value
                // is the value passed for the feature.
                FontFeatureValuesRuleKind::Styleset => {
                    for &index in feature_values.iter().filter(|&&index| (1..=99).contains(&index)) {
                        shape.set(&numbered_tag(b"ss", index), 1);
                    }
                }
                FontFeatureValuesRuleKind::CharacterVariant if (1..=99).contains(&first) => {
                    shape.set(&numbered_tag(b"cv", first), feature_values.get(1).copied().unwrap_or(1));
                }
                FontFeatureValuesRuleKind::CharacterVariant => {}
                FontFeatureValuesRuleKind::Swash => {
                    shape.set(b"swsh", first);
                    shape.set(b"cswh", first);
                }
                FontFeatureValuesRuleKind::Stylistic => shape.set(b"salt", first),
                FontFeatureValuesRuleKind::Ornaments => shape.set(b"ornm", first),
                _ => shape.set(b"nalt", first),
            }
        }
    }

    // FIXME: vkrn should be enabled for vertical text.
    // AD-HOC: Kerning is off with text-rendering: optimizeSpeed unless font-kerning asks for it.
    match keyword_of(value(Input::FontKerning)) {
        Some(NONE) => shape.set(b"kern", 0),
        Some(NORMAL) => shape.set(b"kern", 1),
        _ => shape.set_by_default(b"kern", u32::from(!optimize_speed)),
    }

    // 13. Font features implied by the value of font-feature-settings property are applied.
    for (tag, setting) in font_feature_settings(value(Input::FontFeatureSettings)) {
        shape.store(&tag, setting, true, false);
    }
    shape
}

/// The features that a font-feature-settings value sets.
pub(crate) fn font_feature_settings(value: Option<&StyleValueData>) -> impl Iterator<Item = ([u8; 4], u32)> + '_ {
    let settings = match value {
        Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
        _ => &[],
    };
    settings.iter().filter_map(|setting| match setting.data() {
        // NB: A feature setting is kept as one byte.
        StyleValueData::OpenTypeTagged(open_type_tagged) => integer_of(open_type_tagged.value.data())
            .map(|setting| (open_type_tagged.packed_tag.to_be_bytes(), u32::from(setting as u8))),
        _ => None,
    })
}

/// `ss01` through `ss99` and `cv01` through `cv99`.
fn numbered_tag(prefix: &[u8; 2], index: u32) -> [u8; 4] {
    [
        prefix[0],
        prefix[1],
        b'0' + (index / 10) as u8,
        b'0' + (index % 10) as u8,
    ]
}

/// The axes that a computed `font-variation-settings` value sets, in order.
pub(crate) fn font_variation_axes(value: Option<&StyleValueData>) -> impl Iterator<Item = FfiVariationAxis> + '_ {
    let settings = match value {
        Some(StyleValueData::ValueList { values, .. }) => values.as_slice(),
        _ => &[],
    };
    settings.iter().filter_map(|setting| {
        let StyleValueData::OpenTypeTagged(open_type_tagged) = setting.data() else {
            return None;
        };
        let value = match open_type_tagged.value.data() {
            StyleValueData::Number { value } => *value,
            calculated => crate::css::calc::resolve_calculated_number_without_context(calculated)?,
        };
        Some(FfiVariationAxis {
            tag: open_type_tagged.packed_tag.to_be_bytes(),
            value: value as f32,
        })
    })
}
