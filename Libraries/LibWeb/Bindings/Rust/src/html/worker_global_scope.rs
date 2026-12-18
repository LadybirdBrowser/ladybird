/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of WorkerGlobalScope that are implemented in Rust, https://html.spec.whatwg.org/multipage/workers.html#workerglobalscope

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Root, Throw, Value, Vm};
use libweb_rust::dom::bindings::HookException;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::hook_exception;
use crate::bindings::global_object::CppWorkerGlobalScope;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::css::font_face_set::FontFaceSet;
pub(crate) use crate::html::create_image_bitmap::{create_image_bitmap, create_image_bitmap_with_source_rectangle};
use crate::html::running_scripts::run_a_classic_script;
pub(crate) use crate::html::window_or_worker_global_scope::{
    atob, btoa, caches, clear_interval, clear_timeout, cross_origin_isolated, crypto, fetch, indexed_db,
    is_secure_context, origin, performance, queue_microtask, report_error, set_interval, set_timeout,
    structured_clone_member as structured_clone, trusted_types_member as trusted_types,
};
use crate::html::window_or_worker_global_scope::{
    global_scope_cell, global_scope_object_in, relevant_settings_object_of, wrapped_global_scope_object,
};
use crate::html::worker_location::WorkerLocation;
use crate::html::worker_navigator::WorkerNavigator;

unsafe extern "C" {
    fn web_html_worker_global_scope_import_scripts(
        exception: *mut HookException,
        worker_global_scope: *mut c_void,
        urls: *const usize,
        count: usize,
        run_classic_script: unsafe extern "C" fn(context: *mut c_void, script: NonNull<c_void>) -> bool,
        context: *mut c_void,
    ) -> bool;
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-self
pub(crate) fn self_(_: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The self attribute must return the WorkerGlobalScope object itself.
    // NB: The object is the global object of its realm.
    Ok(Value::from_object(cx.realm().global_object()))
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-location
pub(crate) fn location(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The location attribute must return the WorkerLocation object whose associated WorkerGlobalScope object is the WorkerGlobalScope object.
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.worker_location,
        |vm, _| WorkerLocation::create(vm, worker_global_scope(this)),
    )
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-worker-navigator
pub(crate) fn navigator(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The navigator attribute of the WorkerGlobalScope interface must return an instance of the WorkerNavigator interface,
    // which represents the identity and state of the user agent (the client).
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.worker_navigator,
        |vm, _| WorkerNavigator::create(vm, worker_global_scope(this)),
    )
}

/// The WorkerGlobalScope that the event target is.
fn worker_global_scope(this: &DomEventTarget) -> CppWorkerGlobalScope {
    // SAFETY: The event target is a live WorkerGlobalScope.
    unsafe { CppWorkerGlobalScope::from_raw(global_scope_cell(this)) }
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-importscripts
pub(crate) fn import_scripts(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    urls: Vec<UsvString>,
) -> WebIdlResult<()> {
    let urls: Vec<usize> = urls.iter().map(|url| url.as_utf16_string().raw_identity()).collect();
    let mut exception = HookException::new();
    let mut rethrown: Option<Root<'static, Value>> = None;
    // SAFETY: The slot holds no exception, the global scope is live, the URLs are lent for the call, and the context
    //         is the slot for what a script rethrows, which outlives the call.
    let completed = unsafe {
        web_html_worker_global_scope_import_scripts(
            &raw mut exception,
            global_scope_cell(this),
            urls.as_ptr(),
            urls.len(),
            run_classic_script_rethrowing_errors,
            (&raw mut rethrown).cast(),
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    if let Some(rethrown) = rethrown {
        return Err(Exception::Thrown(Throw::new(rethrown.value())));
    }
    Ok(())
}

/// Step 6.2 of importing scripts: runs the classic script script, with rethrow errors set to true. Returns false,
/// putting what it rethrew into the slot that the context points to, if it did, which aborts the steps.
unsafe extern "C" fn run_classic_script_rethrowing_errors(context: *mut c_void, script: NonNull<c_void>) -> bool {
    let vm = Vm::of_this_thread();
    let Err(exception) = run_a_classic_script(vm, script, true, None) else {
        return true;
    };
    // SAFETY: The context is the slot for what a script rethrows, which outlives the call.
    let rethrown = unsafe { &mut *context.cast::<Option<Root<'static, Value>>>() };
    *rethrown = Some(Root::new(vm, exception.value()));
    false
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontfacesource-fonts
pub(crate) fn fonts(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<FontFaceSet>> {
    let vm = cx.vm();
    let settings_object = relevant_settings_object_of(this);
    let realm = settings_object.realm();
    Ok(global_scope_object_in(
        vm,
        realm,
        |objects| &objects.fonts,
        || {
            // SAFETY: The settings object is live.
            let fonts = FontFaceSet::create(vm, realm, unsafe { CppCell::from_raw(settings_object.as_ptr()) });
            // NB: A worker has no document to wait for, so its font source is never pending on the environment.
            fonts.set_is_pending_on_the_environment(vm, false);
            fonts
        },
    ))
}
