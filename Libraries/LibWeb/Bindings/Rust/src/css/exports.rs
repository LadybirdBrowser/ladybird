/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the C++ code of LibWeb asks of the interfaces of CSS, declared in Libraries/LibWeb/CSS/MediaList.cpp.

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use std::rc::Rc;

use libcompositing_rust::css_pixels::{CssPixelRect, FfiCssPixelPoint, FfiCssPixelRect};
use libjs_rust::api::Vm;
use libweb_rust::{NativeMediaList, NativeRule, NativeRuleList, NativeStyleSheet};

use super::css_container_rule::CSSContainerRule;
use super::css_counter_style_rule::CSSCounterStyleRule;
use super::css_font_face_rule::CSSFontFaceRule;
use super::css_font_feature_values_rule::CSSFontFeatureValuesRule;
use super::css_font_palette_values_rule::CSSFontPaletteValuesRule;
use super::css_function_declarations::CSSFunctionDeclarations;
use super::css_function_rule::CSSFunctionRule;
use super::css_import_rule::CSSImportRule;
use super::css_keyframe_rule::CSSKeyframeRule;
use super::css_keyframes_rule::CSSKeyframesRule;
use super::css_layer_block_rule::CSSLayerBlockRule;
use super::css_layer_statement_rule::CSSLayerStatementRule;
use super::css_margin_rule::CSSMarginRule;
use super::css_media_rule::CSSMediaRule;
use super::css_namespace_rule::CSSNamespaceRule;
use super::css_nested_declarations::CSSNestedDeclarations;
use super::css_page_rule::CSSPageRule;
use super::css_position_try_rule::CSSPositionTryRule;
use super::css_property_rule::CSSPropertyRule;
use super::css_rule::AnyCSSRule;
use super::css_rule_list::CSSRuleList;
use super::css_scope_rule::CSSScopeRule;
use super::css_starting_style_rule::CSSStartingStyleRule;
use super::css_style_rule::CSSStyleRule;
use super::css_style_sheet::CSSStyleSheet;
use super::css_supports_rule::CSSSupportsRule;
use super::highlight_registry::HighlightRegistry;
use super::media_query_list::MediaQueryList;
use super::style_property_map::StylePropertyMap;
use super::visual_viewport::VisualViewport;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class, vm_of_cell};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{InterfaceCell, Ref, cell_from_abi, cell_into_abi};
use crate::dom::abstract_range::AnyAbstractRange;

/// A new MediaQueryList of the document, whose media query list shares the queries of the one that C++ passes.
#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    document: &LentCppCell<cpp_class::Document>,
    media: &NativeMediaList,
) -> *mut c_void {
    let vm = settings.vm();
    // NB: The relevant realm of the document.
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let document = CppCell::from_lent(document);
    cell_into_abi(MediaQueryList::create(vm, realm, document, media.queries()))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_has_change_listener(list: &InterfaceCell) -> bool {
    list.object::<MediaQueryList>().has_change_listener()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_query_list_evaluate_and_report_change(list: &InterfaceCell) {
    let vm = list.vm();
    let list = list.object::<MediaQueryList>();
    list.evaluate_and_report_change(vm);
}

/// A new HighlightRegistry of the document.
#[unsafe(no_mangle)]
pub extern "C" fn web_highlight_registry_create(document: &LentCppCell<cpp_class::Document>) -> *mut c_void {
    let vm = document.vm();
    let document = CppCell::from_lent(document);
    cell_into_abi(HighlightRegistry::create(vm, document))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_highlight_registry_has_highlights(registry: &InterfaceCell) -> bool {
    registry.object::<HighlightRegistry>().has_highlights()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_highlight_registry_has_ranges(registry: &InterfaceCell) -> bool {
    registry.object::<HighlightRegistry>().has_ranges()
}

/// # Safety
///
/// `registry` must be a live HighlightRegistry, and `range` a live AbstractRange.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_highlight_registry_contains_range(registry: &InterfaceCell, range: *mut c_void) -> bool {
    registry.object::<HighlightRegistry>().contains_range(range)
}

/// Calls back with the name and the ranges of each registered custom highlight, from the bottom of the stacking order
/// to the top. The callback adopts the name, and the ranges stay alive until it returns.
///
/// # Safety
///
/// `registry` must be a live HighlightRegistry, and `callback` a function that takes `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_highlight_registry_for_each_highlight_in_stacking_order(
    registry: &InterfaceCell,
    context: *mut c_void,
    callback: unsafe extern "C" fn(context: *mut c_void, name: usize, ranges: *const *mut c_void, range_count: usize),
) {
    let vm = registry.vm();
    let registry = registry.object::<HighlightRegistry>();
    for entry in registry.highlights_in_stacking_order(vm).values().iter() {
        let ranges = entry.highlight.ranges(vm);
        let range_cells: Vec<*mut c_void> = ranges.values().iter().map(AnyAbstractRange::as_ptr).collect();
        // SAFETY: The caller passes a callback that takes the context, and the marked list keeps the ranges alive.
        unsafe {
            callback(
                context,
                entry.name.clone().into_raw(),
                range_cells.as_ptr(),
                range_cells.len(),
            );
        }
    }
}

/// A new StylePropertyMap of the declaration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_style_property_map_create(declaration: *mut c_void) -> *mut c_void {
    // SAFETY: LibWeb passes the live cell of a CSSStyleProperties.
    let (vm, declaration) = unsafe { (vm_of_cell(declaration), cell_from_abi(declaration)) };
    cell_into_abi(StylePropertyMap::create(vm, declaration))
}

/// The object of the rule whose cell C++ holds, which C++ names by any of the interfaces it is an object of.
pub(crate) fn rule_from_abi(cell: &InterfaceCell) -> AnyCSSRule {
    macro_rules! decode {
        ($($interface:ident),+ $(,)?) => {
            $(
                if let Some(object) = cell.object_if::<$interface>() {
                    return AnyCSSRule::$interface(object);
                }
            )+
        };
    }
    decode!(
        CSSStyleRule,
        CSSNestedDeclarations,
        CSSMediaRule,
        CSSSupportsRule,
        CSSContainerRule,
        CSSScopeRule,
        CSSStartingStyleRule,
        CSSLayerBlockRule,
        CSSLayerStatementRule,
        CSSImportRule,
        CSSFontFaceRule,
        CSSKeyframesRule,
        CSSKeyframeRule,
        CSSPageRule,
        CSSMarginRule,
        CSSNamespaceRule,
        CSSPropertyRule,
        CSSCounterStyleRule,
        CSSFontFeatureValuesRule,
        CSSFontPaletteValuesRule,
        CSSFunctionRule,
        CSSFunctionDeclarations,
        CSSPositionTryRule,
    );
    unreachable!("nothing creates an object of an interface that only others inherit from")
}

/// The native rule of the rule, which the rule keeps alive.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_native(rule: &InterfaceCell) -> *const NativeRule {
    Rc::as_ptr(rule_from_abi(rule).native_rule())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_parent_rule(rule: &InterfaceCell) -> *mut c_void {
    let rule = rule_from_abi(rule);
    rule.parent_rule_object().map_or(null_mut(), AnyCSSRule::cell)
}

/// The CSS::StyleSheetState of the sheet that the rule is in.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_parent_style_sheet(rule: &InterfaceCell) -> *const c_void {
    let rule = rule_from_abi(rule);
    rule.parent_sheet().map_or(null(), |sheet| sheet.native().companion())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_serialized(rule: &InterfaceCell) -> usize {
    let vm = rule.vm();
    let rule = rule_from_abi(rule);
    rule.serialized(vm).into_raw()
}

/// The cell of the list of child rules of the rule.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_child_rules(rule: &InterfaceCell) -> *mut c_void {
    let vm = rule.vm();
    let rule = rule_from_abi(rule);
    cell_into_abi(rule.child_rules(vm).expect("C++ asks a rule with child rules"))
}

/// The native rules of the list, which the list keeps alive.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_list_native_rules(list: &InterfaceCell) -> *const NativeRuleList {
    Rc::as_ptr(list.implementation::<CSSRuleList>().native_rules())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_list_length(list: &InterfaceCell) -> usize {
    list.implementation::<CSSRuleList>().native_length()
}

/// The cell of the rule at the index, which has to be in the list.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_rule_list_item(list: &InterfaceCell, index: usize) -> *mut c_void {
    let vm = list.vm();
    let list = list.implementation::<CSSRuleList>();
    list.rule_at(vm, index).cell()
}

/// A new CSSImportRule for the import that `import` holds, in the sheet `sheet`, if it is not null.
///
/// # Safety
///
/// `rule` must be a live rule, and `import` the live cell of a StyleSheetImportCell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_css_import_rule_create(
    rule: *const NativeRule,
    import: &LentCppCell<cpp_class::StyleSheetImportCell>,
    sheet: Option<&InterfaceCell>,
) -> *mut c_void {
    let vm = import.vm();
    // SAFETY: The caller passes a live rule.
    let (rule, import) = unsafe { (NativeRule::retained_from_raw(rule), CppCell::from_lent(import)) };
    cell_into_abi(CSSImportRule::create(
        vm,
        rule,
        import,
        sheet.map(InterfaceCell::object),
    ))
}

/// The cell of the StyleSheetImportCell of the rule.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_import_rule_import(rule: &InterfaceCell) -> *mut c_void {
    let rule: Ref<CSSImportRule> = rule.object();
    rule.import_cell()
}

/// A new CSSStyleSheet for the native sheet and its CSS::StyleSheetState.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_create(sheet: &NativeStyleSheet) -> *mut c_void {
    cell_into_abi(CSSStyleSheet::create(Vm::of_this_thread(), sheet))
}

/// Sets the parent CSS style sheet and the owner CSS rule of the CSSStyleSheet, which it keeps alive.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_set_owners(
    sheet: &InterfaceCell,
    parent_style_sheet: Option<&InterfaceCell>,
    owner_rule: Option<&InterfaceCell>,
) {
    let vm = sheet.vm();
    let sheet: Ref<CSSStyleSheet> = sheet.object();
    sheet.style_sheet().set_owners(
        vm,
        parent_style_sheet.map(InterfaceCell::object),
        owner_rule.map(InterfaceCell::object),
    );
}

/// The cell of the list of the rules of the CSSStyleSheet.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_rule_list(sheet: &InterfaceCell) -> *mut c_void {
    let vm = sheet.vm();
    let sheet: Ref<CSSStyleSheet> = sheet.object();
    cell_into_abi(sheet.rule_list(vm))
}

/// A new VisualViewport of the document.
#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    document: &LentCppCell<cpp_class::Document>,
) -> *mut c_void {
    let vm = settings.vm();
    // NB: The relevant realm of the document.
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let document = CppCell::from_lent(document);
    cell_into_abi(VisualViewport::create(vm, realm, document))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_event_target(viewport: &InterfaceCell) -> *mut c_void {
    viewport.object::<VisualViewport>().event_target().as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_offset(viewport: &InterfaceCell) -> FfiCssPixelPoint {
    viewport.object::<VisualViewport>().offset().into()
}

/// A metric of a VisualViewport that C++ reads, see [`web_visual_viewport_metric`].
/// NB: Laid out as VisualViewportMetric in CSS/VisualViewport.cpp.
#[repr(u8)]
#[derive(Clone, Copy)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum VisualViewportMetric {
    OffsetLeft,
    OffsetTop,
    PageLeft,
    PageTop,
    Width,
    Height,
    Scale,
}

/// The value of `metric` of the viewport.
#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_metric(viewport: &InterfaceCell, metric: VisualViewportMetric) -> f64 {
    let viewport = viewport.object::<VisualViewport>();
    match metric {
        VisualViewportMetric::OffsetLeft => viewport.offset_left_value(),
        VisualViewportMetric::OffsetTop => viewport.offset_top_value(),
        VisualViewportMetric::PageLeft => viewport.page_left_value(),
        VisualViewportMetric::PageTop => viewport.page_top_value(),
        VisualViewportMetric::Width => viewport.width_value(),
        VisualViewportMetric::Height => viewport.height_value(),
        VisualViewportMetric::Scale => viewport.scale_value(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_scroll_by(viewport: &InterfaceCell, delta: FfiCssPixelPoint) {
    viewport.object::<VisualViewport>().scroll_by(delta.into());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_zoom(viewport: &InterfaceCell, position: FfiCssPixelPoint, scale_delta: f64) {
    viewport.object::<VisualViewport>().zoom(position.into(), scale_delta);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_set_scale_zoomed_by_compositor(viewport: &InterfaceCell, scale: f64) {
    viewport
        .object::<VisualViewport>()
        .set_scale_zoomed_by_compositor(scale);
}

/// Whether the scale changed since the compositor last heard of it, in which case `scale` receives it.
#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_take_scale_for_compositor(viewport: &InterfaceCell, scale: &mut f64) -> bool {
    let taken = viewport.object::<VisualViewport>().take_scale_for_compositor();
    if let Some(taken) = taken {
        *scale = taken;
    }
    taken.is_some()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_map_to_layout_viewport(
    viewport: &InterfaceCell,
    position: FfiCssPixelPoint,
) -> FfiCssPixelPoint {
    viewport
        .object::<VisualViewport>()
        .map_to_layout_viewport(position.into())
        .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_map_point_from_layout_viewport(
    viewport: &InterfaceCell,
    position: FfiCssPixelPoint,
) -> FfiCssPixelPoint {
    viewport
        .object::<VisualViewport>()
        .map_point_from_layout_viewport(position.into())
        .into()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_map_rect_from_layout_viewport(
    viewport: &InterfaceCell,
    rect: FfiCssPixelRect,
) -> FfiCssPixelRect {
    let viewport = viewport.object::<VisualViewport>();
    let mapped = viewport.map_rect_from_layout_viewport(CssPixelRect::new(rect.x, rect.y, rect.width, rect.height));
    FfiCssPixelRect {
        x: mapped.x,
        y: mapped.y,
        width: mapped.width,
        height: mapped.height,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_visual_viewport_reset(viewport: &InterfaceCell) {
    viewport.object::<VisualViewport>().reset();
}
