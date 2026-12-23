/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the C++ code of LibWeb asks of the interfaces of CSS, declared in Libraries/LibWeb/CSS/MediaList.cpp.

use core::ffi::c_void;

use ak::Utf16String;
use libcompositing_rust::css_pixels::{CssPixelRect, FfiCssPixelPoint, FfiCssPixelRect};
use libjs_rust::api::Vm;
use libweb_rust::{NativeMediaList, NativeRule, NativeRuleType, NativeStyleSheet};

use super::css_import_rule::CSSImportRule;
use super::css_rule::RuleText;
use super::css_style_sheet::CSSStyleSheet;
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

/// The text of the rules of the CSSStyleSheet and their selectors, which developers read.
#[unsafe(no_mangle)]
pub extern "C" fn web_css_style_sheet_dump(sheet: &InterfaceCell) -> usize {
    fn push_line(text: &mut RuleText, indentation: usize, label: &str, line: &Utf16String) {
        (0..indentation).for_each(|_| text.push_str("  "));
        text.push_str(label);
        text.push(line);
        text.push_str("\n");
    }

    let vm = sheet.vm();
    let sheet: Ref<CSSStyleSheet> = sheet.object();
    let rules = sheet.rule_list(vm);
    let mut text = RuleText::new(&format!(
        "CSSStyleSheet{{{:p}}}: {} rule(s)\n",
        sheet.native().companion(),
        rules.native_length()
    ));
    for index in 0..rules.native_length() {
        let rule = rules.rule_at(vm, index);
        push_line(&mut text, 1, "", &rule.serialized(vm));
        if rule.native_rule().cssom_type() != NativeRuleType::Style {
            continue;
        }
        for selector in rule.native_rule().style_selector_texts() {
            push_line(&mut text, 2, "CSS::Selector: ", &selector);
        }
        text.push_str("    Absolutized selectors:\n");
        for selector in rule.native_rule().absolutized_selector_texts() {
            push_line(&mut text, 3, "CSS::Selector: ", &selector);
        }
    }
    text.finish().into_raw()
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
