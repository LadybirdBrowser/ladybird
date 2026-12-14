/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The observable arrays of adoptedStyleSheets, https://drafts.csswg.org/cssom/#dom-documentorshadowroot-adoptedstylesheets,
//! which a document or a shadow root creates the first time it is asked for its adopted style sheets, and keeps.
//!
//! That array is of the realm of the main world and holds the wrappers of the main world. Script of another world gets
//! an observable array of its own realm, which the realm creates the first time and keeps for as long as the array of
//! the main world lives, holding the wrappers of its world of the same sheets. Each array runs the algorithms for the
//! changes that script makes to it, and once its backing list changed, the others take the sheets it holds, so that
//! every array shows the one list of the document or the shadow root. The main world creates none of this.

use core::ffi::c_void;
use core::ptr::{NonNull, null_mut};

use libjs_rust::api::{
    Array, Attribute, ErrorKind, ErrorType, Gc, HostArray, IteratorHint, JS_HOST_CLASS_ARRAY,
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS, JSHostArrayHooks, JSHostClass, Object,
    PropertyAttributes, ThrowCompletionOr, Value, Vm, get_iterator, iterator_step_value,
};

use crate::bindings::Exception;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, implementation_if_wrapper, wrap};
use crate::bindings::realm_data::{is_of_another_world, realm_data, weak_map_in};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::css::css_style_sheet::CSSStyleSheet;
use crate::webidl::observable_array::{
    ObservableArrayType, append, clear, element_value, length, observable_array_hooks,
};
use libweb_rust::NativeStyleSheetFlag;
use libweb_rust::dom::bindings::OnMainThreadByContract;
use libweb_rust::dom::node::NodeCell;

unsafe extern "C" {
    /// Announces to the style engine that the DOM::Node adopts the CSS::CSSStyleSheet, before the sheet that the
    /// engine places after it, which is null if it places none.
    fn web_dom_adopted_style_sheet_attached(node: *mut c_void, sheet: *mut c_void, before: *mut c_void);

    /// Announces to the style engine that the DOM::Node no longer adopts the CSS::CSSStyleSheet.
    fn web_dom_adopted_style_sheet_detached(node: *mut c_void, sheet: *mut c_void);

    /// Runs after the adopted style sheets of the DOM::Node changed.
    fn web_dom_adopted_style_sheets_changed(node: *mut c_void);

    /// The adopted style sheets of the DOM::Node, a document or a shadow root, which it creates the first time.
    fn web_dom_node_adopted_style_sheets(node: *mut c_void) -> *mut c_void;
}

/// The type of the observable arrays of adoptedStyleSheets, ObservableArray<CSSStyleSheet>, whose host data is the
/// document or the shadow root they belong to.
struct AdoptedStyleSheets;

static ADOPTED_STYLE_SHEETS_HOOKS: JSHostArrayHooks = observable_array_hooks::<AdoptedStyleSheets>();

static ADOPTED_STYLE_SHEETS_CLASS: JSHostClass = JSHostClass::new(
    JS_HOST_CLASS_ARRAY,
    "ObservableArray",
    None,
    (&raw const ADOPTED_STYLE_SHEETS_HOOKS).cast(),
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS,
);

/// The document or the shadow root that the array belongs to.
fn document_or_shadow_root(array: Gc<HostArray>) -> *mut c_void {
    array.host_data.as_ptr()
}

/// [`document_or_shadow_root`] as the cell of the node.
///
/// # Safety
///
/// The array must be live for as long as the cell is used.
unsafe fn document_or_shadow_root_cell<'a>(array: Gc<HostArray>) -> &'a NodeCell {
    // SAFETY: The host data of the array is its document or shadow root, which the caller vouches is live.
    unsafe { &*array.host_data.as_ptr().cast::<NodeCell>() }
}

/// The style sheet that the value is the wrapper of, if it is one.
fn css_style_sheet_from_value(value: Value) -> Option<Ref<CSSStyleSheet>> {
    if !value.is_object() {
        return None;
    }
    implementation_if_wrapper::<CSSStyleSheet>(value.as_object())
}

// NB: The engine holds each sheet once. A sheet that the array holds more than once is placed at its last occurrence,
//     where its rules win the cascade.
fn last_index_of(vm: &Vm, array: Gc<HostArray>, style_sheet: Ref<CSSStyleSheet>, skipped_index: u32) -> Option<u32> {
    (0..length(vm, array)).rev().find(|&index| {
        index != skipped_index
            && element_value(vm, array, index).and_then(css_style_sheet_from_value) == Some(style_sheet)
    })
}

/// The first sheet after the index that the engine places there, which is one that does not occur again later.
fn first_sheet_after(vm: &Vm, array: Gc<HostArray>, index: u32, skipped_index: u32) -> Option<Ref<CSSStyleSheet>> {
    (index + 1..length(vm, array))
        .filter(|&next_index| next_index != skipped_index)
        .filter_map(|next_index| {
            let style_sheet = element_value(vm, array, next_index).and_then(css_style_sheet_from_value)?;
            (last_index_of(vm, array, style_sheet, skipped_index) == Some(next_index)).then_some(style_sheet)
        })
        .next()
}

/// Announces the sheet to the engine, before the sheet that it places after the index.
fn attach(vm: &Vm, array: Gc<HostArray>, style_sheet: Ref<CSSStyleSheet>, index: u32, skipped_index: u32) {
    let before = first_sheet_after(vm, array, index, skipped_index).map_or(null_mut(), |sheet| sheet.as_ptr().cast());
    // SAFETY: The array keeps its document or shadow root alive, and the array the sheets.
    unsafe {
        web_dom_adopted_style_sheet_attached(document_or_shadow_root(array), style_sheet.as_ptr().cast(), before);
    }
}

impl ObservableArrayType for AdoptedStyleSheets {
    fn convert_to_idl_value(vm: &Vm, array: Gc<HostArray>, value: Value) -> ThrowCompletionOr<()> {
        let Some(style_sheet) = css_style_sheet_from_value(value) else {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"CSSStyleSheet"]);
        };

        // NB: These are the steps of the set an indexed value algorithm, which runs after the delete algorithm for
        //     the value it replaces. That delete algorithm has no effect that script can observe, so checking first
        //     is not observable either, and keeps a rejected replacement from detaching the sheet that stays.
        // The set an indexed value algorithm for adoptedStyleSheets, given value and index, is the following:
        // 1. If value’s constructed flag is not set, or its constructor document is not equal to this
        //    DocumentOrShadowRoot's node document, throw a "NotAllowedError" DOMException.
        let not_allowed_error = |message: &str| {
            with_call_context(vm, array.realm(), |cx| {
                Err(Exception::Dom("NotAllowedError", ak::Utf16String::from_utf8(message)).throw(cx))
            })
        };
        if !style_sheet.native().flag(NativeStyleSheetFlag::Constructed) {
            return not_allowed_error("StyleSheet's constructed flag is not set.");
        }
        // SAFETY: The array keeps its document or shadow root alive, and the check runs on the main thread.
        let (node, cx) = unsafe { (document_or_shadow_root_cell(array), OnMainThreadByContract::new()) };
        if !style_sheet.native().was_constructed_for(cx, node) {
            return not_allowed_error("Sharing a StyleSheet between documents is not allowed.");
        }
        Ok(())
    }

    fn set_an_indexed_value(vm: &Vm, array: Gc<HostArray>, value: Value, index: u32) -> ThrowCompletionOr<()> {
        let style_sheet = css_style_sheet_from_value(value).expect("the value converted to a CSSStyleSheet");

        // Adopted sheets are not in any StyleSheetList, so nothing else announces them to the engine. Observable array
        // operations can write displaced entries before the insertion point, so preserve their final order by
        // attaching before the entry currently following this index.
        if last_index_of(vm, array, style_sheet, index).is_some_and(|last_index| last_index > index) {
            return Ok(());
        }
        attach(vm, array, style_sheet, index, index);
        Ok(())
    }

    fn delete_an_indexed_value(vm: &Vm, array: Gc<HostArray>, value: Value, index: u32) -> ThrowCompletionOr<()> {
        // NB: Object.defineProperty() bypasses the set algorithm, so script can put any value in the array, including
        //     a sheet that the list could not have adopted, such as the sheet of a style element. Its attachment is not
        //     the list's to change. A constructed sheet only gains an owner through a list that adopted it, which may
        //     have done so in a document the shadow root has since left for that document's template contents.
        let Some(style_sheet) = css_style_sheet_from_value(value) else {
            return Ok(());
        };
        let sheet = style_sheet.as_ptr().cast();
        let node = document_or_shadow_root(array);
        // SAFETY: The array keeps its document or shadow root alive, and the check runs on the main thread.
        let (node_cell, cx) = unsafe { (document_or_shadow_root_cell(array), OnMainThreadByContract::new()) };
        if !style_sheet.native().flag(NativeStyleSheetFlag::Constructed)
            || !style_sheet.native().is_owned_by(cx, node_cell)
        {
            return Ok(());
        }

        // NB: The deleted value is still at index.
        match last_index_of(vm, array, style_sheet, index) {
            // SAFETY: As above.
            None => unsafe { web_dom_adopted_style_sheet_detached(node, sheet) },
            Some(last_index) if last_index > index => {}
            Some(last_index) => attach(vm, array, style_sheet, last_index, index),
        }
        Ok(())
    }

    fn backing_list_changed(array: Gc<HostArray>) {
        let node = document_or_shadow_root(array);
        update_other_arrays(Vm::of_this_thread(), array, node);
        // SAFETY: The array keeps its document or shadow root alive.
        unsafe { web_dom_adopted_style_sheets_changed(node) };
    }
}

/// A new observable array of adoptedStyleSheets for the document or the shadow root, in the realm of the settings
/// object, for C++, which keeps it.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_create_adopted_style_sheets(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    document_or_shadow_root: &LentCppCell<cpp_class::Node>,
) -> *mut c_void {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    // SAFETY: The class is of kind JS_HOST_CLASS_ARRAY, and C++ lends a live node.
    let array = unsafe {
        HostArray::create(
            vm,
            realm,
            &ADOPTED_STYLE_SHEETS_CLASS,
            None,
            Some(NonNull::from(document_or_shadow_root).cast()),
        )
    };
    array.as_ptr().cast()
}

/// Calls the callback with the context and each CSS::CSSStyleSheet that the adopted style sheets hold, in order, for
/// C++. Holes and other values are skipped.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_for_each_adopted_style_sheet(
    adopted_style_sheets: NonNull<c_void>,
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    let array = adopted_style_sheets_from_abi(adopted_style_sheets);
    // SAFETY: The array is live.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(adopted_style_sheets.as_ptr()) };
    for index in 0..length(vm, array) {
        if let Some(style_sheet) = element_value(vm, array, index).and_then(css_style_sheet_from_value) {
            // SAFETY: The array keeps the sheet alive.
            unsafe { callback(context, style_sheet.as_ptr().cast()) };
        }
    }
}

/// Removes every sheet from the adopted style sheets, running the algorithms of the observable array, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_clear_adopted_style_sheets(adopted_style_sheets: NonNull<c_void>) {
    let array = adopted_style_sheets_from_abi(adopted_style_sheets);
    // SAFETY: The array is live.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(adopted_style_sheets.as_ptr()) };
    clear::<AdoptedStyleSheets>(vm, array);
}

fn adopted_style_sheets_from_abi(adopted_style_sheets: NonNull<c_void>) -> Gc<HostArray> {
    // SAFETY: C++ passes a live array of adoptedStyleSheets.
    let object = unsafe { Gc::<Object>::from_non_null(adopted_style_sheets.cast()) };
    object.downcast::<HostArray>().expect("C++ passes an observable array")
}

/// The adopted style sheets of the document or the shadow root.
fn adopted_style_sheets_of(node: *mut c_void) -> Gc<HostArray> {
    // SAFETY: The caller passes a live document or shadow root, which returns its live adopted style sheets.
    let array = unsafe { web_dom_node_adopted_style_sheets(node) };
    adopted_style_sheets_from_abi(NonNull::new(array).expect("a document or a shadow root has adopted style sheets"))
}

/// The arrays of other worlds that view the array of the main world, if script of another world read it.
fn world_views_of(vm: &Vm, main_array: Gc<HostArray>) -> Option<Gc<Object>> {
    let views = realm_data(vm, main_array.realm())
        .adopted_style_sheets_world_views
        .get()?;
    views
        .weak_map_get(Value::from_object(main_array.upcast::<Object>()).as_cell())
        .map(|views| views.as_object())
}

/// Replaces the elements of the target array with the wrappers in its realm of the sheets that the source array holds,
/// without running the algorithms, which ran for the change of the source array already.
fn take_sheets_of(vm: &Vm, target: Gc<HostArray>, source: Gc<HostArray>) {
    while length(vm, target) != 0 {
        target.indexed_take_last();
    }
    with_call_context(vm, target.realm(), |cx| {
        for index in 0..length(vm, source) {
            // NB: The array only ever holds sheets, as the algorithms accept nothing else.
            let style_sheet = element_value(vm, source, index)
                .and_then(css_style_sheet_from_value)
                .expect("adopted style sheets hold sheets");
            target.indexed_append(
                Value::from_object(wrap(cx, style_sheet)),
                PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
            );
        }
    });
}

/// Has the arrays of the document or the shadow root other than the array whose backing list changed take its sheets.
fn update_other_arrays(vm: &Vm, changed_array: Gc<HostArray>, node: *mut c_void) {
    let main_array = adopted_style_sheets_of(node);
    let Some(views) = world_views_of(vm, main_array) else {
        return;
    };
    if changed_array != main_array {
        take_sheets_of(vm, main_array, changed_array);
    }
    for index in 0..views.indexed_array_like_size() {
        let view = views
            .indexed_get(index)
            .expect("the list of views has no holes")
            .value
            .as_object()
            .downcast::<HostArray>()
            .expect("a view is an observable array");
        if view != changed_array {
            take_sheets_of(vm, view, main_array);
        }
    }
}

/// The array of adoptedStyleSheets of the document or the shadow root that script of the realm of the call sees: the
/// array of the main world, or the array of the realm of the call that views it.
fn adopted_style_sheets_for_world_of_call(cx: &BrandedCallContext<'_>, node: *mut c_void) -> Gc<HostArray> {
    let main_array = adopted_style_sheets_of(node);
    let vm = cx.vm();
    let realm = cx.realm();
    if !is_of_another_world(vm, realm, main_array.realm()) {
        return main_array;
    }

    let key = Value::from_object(main_array.upcast::<Object>()).as_cell();
    let world_arrays = weak_map_in(vm, realm, &realm_data(vm, realm).adopted_style_sheets_views);
    if let Some(view) = world_arrays.weak_map_get(key) {
        return view
            .as_object()
            .downcast::<HostArray>()
            .expect("a view is an observable array");
    }

    // SAFETY: The class is of kind JS_HOST_CLASS_ARRAY, and the node is live, as its array is.
    let view = unsafe {
        HostArray::create(
            vm,
            realm,
            &ADOPTED_STYLE_SHEETS_CLASS,
            None,
            Some(NonNull::new(node).expect("the node is not null")),
        )
    };
    take_sheets_of(vm, view, main_array);
    world_arrays.weak_map_set(vm, key, Value::from_object(view.upcast::<Object>()));

    let main_realm = main_array.realm();
    let view_value = Value::from_object(view.upcast::<Object>());
    match world_views_of(vm, main_array) {
        Some(views) => views.indexed_append(view_value, PropertyAttributes::new(Attribute::WRITABLE)),
        None => {
            let views = Array::create_from(vm, main_realm, &[view_value]);
            weak_map_in(
                vm,
                main_realm,
                &realm_data(vm, main_realm).adopted_style_sheets_world_views,
            )
            .weak_map_set(vm, key, Value::from_object(views.upcast::<Object>()));
        }
    }
    view
}

/// The getter steps of adoptedStyleSheets, given the document or the shadow root.
pub(crate) fn adopted_style_sheets(cx: &BrandedCallContext<'_>, node: *mut c_void) -> Value {
    Value::from_object(adopted_style_sheets_for_world_of_call(cx, node).upcast::<Object>())
}

/// The setter steps of adoptedStyleSheets, given the document or the shadow root and the new value.
pub(crate) fn set_adopted_style_sheets(
    cx: &BrandedCallContext<'_>,
    node: *mut c_void,
    new_value: Value,
) -> ThrowCompletionOr<()> {
    let vm = cx.vm();
    let array = adopted_style_sheets_for_world_of_call(cx, node);
    clear::<AdoptedStyleSheets>(vm, array);

    let iterator_record = get_iterator(vm, new_value, IteratorHint::Sync)?;
    while let Some(next) = iterator_step_value(vm, &iterator_record)? {
        append::<AdoptedStyleSheets>(vm, array, next)?;
    }
    Ok(())
}
