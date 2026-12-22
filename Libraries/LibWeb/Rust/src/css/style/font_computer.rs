/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a `Web::CSS::FontComputer` publishes for font resolution, and what it asks of the cascades resolved so far.

use super::bridge::borrow;
use super::font_cascade::{generic_font_uses_feature_values_for_family, names_any_family};
use super::font_cascade_memo::{ChangedCascade, FontCascadeMemo};
use super::font_face_snapshot::{
    FfiFontFace, FontFaceSnapshot, FontFeatureValuesByScope, FontFeatureValuesDeclaration,
};
use super::font_resolution::PublishedFontFaces;
use super::tree::TreeScopeID;
use crate::css::ffi_support::OwnedBox;
use crate::css::font_palette_values::DeclaredFontPaletteValues;
use crate::css::rule::{FfiRuleTraversalOrder, NativeRuleType};
use crate::css::style_sheet::{NativeStyleSheet, NativeStyleSheetFlag};
use ak::Utf16FlyString;
use libgfx_rust::font::FrozenFontList;
use std::ffi::c_void;
use std::sync::Arc;

/// The state of a font computer that font resolution reads. The thread of its document alone writes it, and what a style
/// pass reads of it on other threads is immutable or behind the lock of the memo.
#[derive(Default)]
pub struct FontComputerState {
    font_faces: PublishedFontFaces,
    feature_values: Arc<FontFeatureValuesByScope>,
}

impl FontComputerState {
    pub(crate) fn font_faces(&self) -> &PublishedFontFaces {
        &self.font_faces
    }

    fn memo(&self) -> &FontCascadeMemo {
        &self.font_faces.memo
    }
}

/// Takes in a `Gfx::FontCascadeList`, which lives until the call that hands it over returns.
type VisitFontList = unsafe extern "C" fn(context: *mut c_void, font_list: *const c_void);

fn visit_font_lists(font_lists: &[Arc<FrozenFontList>], context: *mut c_void, visit: VisitFontList) {
    for font_list in font_lists {
        // SAFETY: The caller of the export passes the context that the callback takes.
        unsafe { visit(context, Arc::as_ptr(font_list).cast()) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn font_computer_state_create() -> *mut FontComputerState {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub extern "C" fn font_computer_state_destroy(state: OwnedBox<FontComputerState>) {
    drop(state);
}

#[unsafe(no_mangle)]
pub extern "C" fn font_computer_state_forget_feature_values(state: &mut FontComputerState) {
    state.feature_values = Arc::default();
}

/// Adds what the effective `@font-feature-values` and `@font-palette-values` rules of a sheet, and of the enabled ones it
/// imports, declare in a tree scope, after what was added for the scope before. Answers whether they declare any.
#[unsafe(no_mangle)]
pub extern "C" fn font_computer_state_add_feature_values(
    state: &mut FontComputerState,
    tree_scope: u32,
    sheet: &NativeStyleSheet,
) -> bool {
    let mut declarations = Vec::new();
    let is_enabled = |imported: &NativeStyleSheet| !imported.flag(NativeStyleSheetFlag::Disabled);
    let preorder = FfiRuleTraversalOrder::Preorder;
    sheet.visit_effective_rule_data_with_imports(preorder, &[], &is_enabled, &mut |rule, _, _| {
        declarations.push(match rule.rule_type() {
            NativeRuleType::FontFeatureValues => FontFeatureValuesDeclaration::FeatureValues(
                rule.font_feature_values()
                    .expect("an @font-feature-values rule has values"),
            ),
            NativeRuleType::FontPaletteValues => {
                FontFeatureValuesDeclaration::Palette(DeclaredFontPaletteValues::of(rule))
            }
            _ => return,
        });
    });
    if declarations.is_empty() {
        return false;
    }
    let feature_values = Arc::get_mut(&mut state.feature_values)
        .expect("a font computer publishes no faces while it adds up its feature values");
    feature_values
        .entry(TreeScopeID(tree_scope))
        .or_default()
        .declarations
        .extend(declarations);
    true
}

/// Sets the tree scopes around a shadow tree scope that declares feature values, from the one its host is in outwards.
///
/// # Safety
/// `enclosing` must point at `enclosing_count` scopes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_set_enclosing_tree_scopes(
    state: &mut FontComputerState,
    tree_scope: u32,
    enclosing: *const u32,
    enclosing_count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let enclosing = unsafe { borrow(enclosing, enclosing_count) };
    Arc::get_mut(&mut state.feature_values)
        .and_then(|feature_values| feature_values.get_mut(&TreeScopeID(tree_scope)))
        .expect("the scope declares feature values")
        .enclosing = enclosing.iter().copied().map(TreeScopeID).collect();
}

/// Publishes the `@font-face` table of a font environment generation, with the feature values as they are.
///
/// # Safety
/// `faces` must point at `face_count` faces, the ones of a key in a row and in reverse order of definition, whose
/// pointers are live or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_publish_faces(
    state: &mut FontComputerState,
    generation: u64,
    faces: *const FfiFontFace<'_>,
    face_count: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let faces = unsafe { borrow(faces, face_count) };
    state.font_faces.snapshot = Arc::new(FontFaceSnapshot::new(generation, faces, state.feature_values.clone()));
}

/// Forgets the cascades of the requests that name a family, under a newer font environment generation, and visits the
/// forgotten cascades of the requests that only name it through a generic family.
///
/// # Safety
/// `visit` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_forget_family(
    state: &mut FontComputerState,
    generation: u64,
    family: &Utf16FlyString,
    context: *mut c_void,
    visit: VisitFontList,
) {
    let mut named_by_generic_family = Vec::new();
    state.memo().forget_matching(generation, |request, font_list| {
        if generic_font_uses_feature_values_for_family(request, family) {
            named_by_generic_family.push(font_list.clone());
            return true;
        }
        names_any_family(request, std::slice::from_ref(family))
    });
    visit_font_lists(&named_by_generic_family, context, visit);
}

/// Moves the memo of cascades on to a newer font environment generation, which changes the faces of some families.
/// Answers whether a cascade was resolved for any of them, which `font_computer_state_update_changed_cascades` updates.
///
/// # Safety
/// `families` must point at `family_count` families.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_begin_change(
    state: &mut FontComputerState,
    generation: u64,
    families: *const Utf16FlyString,
    family_count: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    state
        .memo()
        .begin_change(generation, unsafe { borrow(families, family_count) })
}

/// Compares the cascades of the requests that name any of some families with what the published faces resolve them to,
/// and visits the ones that differ: with a second cascade if filling the faces that loaded into the first makes it
/// select as the second, which it does only if `fills_loaded_faces`, and else with null, and forgotten.
///
/// # Safety
/// `families` must point at `family_count` families, and `visit` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_update_changed_cascades(
    state: &mut FontComputerState,
    families: *const Utf16FlyString,
    family_count: usize,
    fills_loaded_faces: bool,
    context: *mut c_void,
    visit: unsafe extern "C" fn(context: *mut c_void, font_list: *const c_void, resolved: *const c_void),
) {
    // SAFETY: Guaranteed by the caller.
    let families = unsafe { borrow(families, family_count) };
    let changed = state
        .memo()
        .update_changed_cascades(&state.font_faces.snapshot, families, fills_loaded_faces);
    for change in &changed {
        let (font_list, resolved) = match change {
            ChangedCascade::Invalidated(font_list) => (font_list, std::ptr::null()),
            ChangedCascade::Filled { font_list, resolved } => (font_list, Arc::as_ptr(resolved).cast()),
        };
        // SAFETY: Guaranteed by the caller.
        unsafe { visit(context, Arc::as_ptr(font_list).cast(), resolved) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn font_computer_state_has_resolutions_against_older_tables(state: &FontComputerState) -> bool {
    state.memo().has_resolutions_against_older_tables()
}

/// Takes in the cascades that a style update resolved against an older table than the published one, and visits the ones
/// that are not the memo's answer.
///
/// # Safety
/// `visit` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn font_computer_state_adopt_resolutions_against_older_tables(
    state: &mut FontComputerState,
    context: *mut c_void,
    visit: VisitFontList,
) {
    let not_adopted = state
        .memo()
        .adopt_resolutions_against_older_tables(&state.font_faces.snapshot);
    visit_font_lists(&not_adopted, context, visit);
}
