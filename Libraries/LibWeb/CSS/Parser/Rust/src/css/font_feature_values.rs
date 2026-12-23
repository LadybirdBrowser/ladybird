/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_string::CssString;
#[cfg(test)]
use crate::css::ffi_support::FfiUtf16View;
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
pub struct FeatureValueMap {
    entries: Vec<FeatureValueEntry>,
    indices: HashMap<Arc<[u16]>, usize>,
}

#[derive(Clone, Default)]
pub struct FontFeatureValuesData {
    pub families: Vec<CssString>,
    pub maps: [FeatureValueMap; 7],
}

impl FontFeatureValuesData {
    pub fn set(&mut self, kind: FontFeatureValuesRuleKind, name: &[u16], values: Vec<u32>) {
        let map = &mut self.maps[kind as usize];
        if let Some(&index) = map.indices.get(name) {
            map.entries[index].values = values;
        } else {
            let name: Arc<[u16]> = name.into();
            map.indices.insert(name.clone(), map.entries.len());
            map.entries.push(FeatureValueEntry { name, values });
        }
    }

    pub fn get(&self, kind: FontFeatureValuesRuleKind, name: &[u16]) -> Option<&[u32]> {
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
    pub fn snapshot(&self) -> Arc<FontFeatureValuesData> {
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

    pub fn set_value(&self, kind: FontFeatureValuesRuleKind, name: &[u16], values: Vec<u32>) {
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

    pub fn entry_count(&self, kind: FontFeatureValuesRuleKind) -> usize {
        self.data.borrow().maps[kind as usize].entries.len()
    }

    pub fn entries_of(&self, kind: FontFeatureValuesRuleKind) -> Vec<(ak::Utf16String, Vec<u32>)> {
        let data = self.data.borrow();
        data.maps[kind as usize]
            .entries
            .iter()
            .map(|entry| (ak::Utf16String::from_utf16(&entry.name), entry.values.clone()))
            .collect()
    }

    pub fn new(data: Arc<FontFeatureValuesData>) -> Self {
        Self {
            data: RefCell::new(data),
        }
    }
}

#[cfg(test)]
#[repr(C)]
pub(crate) struct FfiFeatureValueEntry<'a> {
    pub name: FfiUtf16View<'a>,
    pub values: *const u32,
    pub count: usize,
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
pub(crate) extern "C" fn rust_font_feature_values_count(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
) -> usize {
    owner.data.borrow().maps[kind as usize].entries.len()
}

#[cfg(test)]
pub(crate) extern "C" fn rust_font_feature_values_find(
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
pub(crate) unsafe extern "C" fn rust_font_feature_values_at(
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
pub(crate) unsafe extern "C" fn rust_font_feature_values_set(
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
pub(crate) extern "C" fn rust_font_feature_values_remove(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
    name: FfiUtf16View,
) -> bool {
    owner.remove_value(kind, &name.to_utf16().unwrap())
}

#[cfg(test)]
pub(crate) extern "C" fn rust_font_feature_values_clear(
    owner: &FontFeatureValuesRule,
    kind: FontFeatureValuesRuleKind,
) {
    owner.clear_values(kind);
}
