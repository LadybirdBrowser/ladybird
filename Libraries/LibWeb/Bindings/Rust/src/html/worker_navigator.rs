/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WorkerNavigator, https://html.spec.whatwg.org/multipage/workers.html#workernavigator
//!
//! The members of the mixins that WorkerNavigator includes run the steps of crate::html::navigator_mixins, which
//! Navigator shares.

use core::cell::OnceCell;
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::global_object::CppWorkerGlobalScope;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::html::navigator_mixins;
use crate::media_capabilities_api::media_capabilities::{self, MediaCapabilities};
use crate::permissions_api::permissions::Permissions;
use crate::service_worker::service_worker_container::ServiceWorkerContainer;
use crate::storage_api::storage_manager::StorageManager;
use crate::web_locks::lock_manager::LockManager;

// https://html.spec.whatwg.org/multipage/workers.html#workernavigator
#[derive(Trace)]
pub(crate) struct WorkerNavigator {
    global_scope: CppWorkerGlobalScope,

    // https://w3c.github.io/media-capabilities/#dom-workernavigator-mediacapabilities
    media_capabilities: OnceCell<Ref<MediaCapabilities>>,

    // https://w3c.github.io/permissions/#navigator-and-workernavigator-extension
    permissions: OnceCell<Ref<Permissions>>,
}

impl Wrappable for WorkerNavigator {}

impl WorkerNavigator {
    /// The relevant settings object of the WorkerNavigator, which the steps of its mixins run on: that of its
    /// WorkerGlobalScope, which is the global object of the realm that the bindings run its members in.
    fn settings(cx: &BrandedCallContext<'_>) -> CppEnvironmentSettingsObject {
        relevant_settings_object(cx.realm().global_object())
    }

    pub(crate) fn media_capabilities(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaCapabilities>> {
        Ok(*self
            .media_capabilities
            .get_or_init(|| media_capabilities::create(cx.vm())))
    }

    pub(crate) fn service_worker(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ServiceWorkerContainer>> {
        Ok(ServiceWorkerContainer::of_service_worker_client(
            cx.vm(),
            Self::settings(cx).realm(),
        ))
    }

    pub(crate) fn permissions(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Permissions>> {
        Ok(*self.permissions.get_or_init(|| allocate(cx.vm(), |_| Permissions)))
    }

    pub(crate) fn app_code_name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::app_code_name())
    }

    pub(crate) fn app_name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::app_name())
    }

    pub(crate) fn app_version(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::app_version(&Self::settings(cx)))
    }

    pub(crate) fn platform(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::platform())
    }

    pub(crate) fn product(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::product())
    }

    pub(crate) fn product_sub(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::product_sub())
    }

    pub(crate) fn user_agent(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::user_agent(&Self::settings(cx)))
    }

    pub(crate) fn vendor(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::vendor())
    }

    pub(crate) fn vendor_sub(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::vendor_sub())
    }

    pub(crate) fn oscpu(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::oscpu(&Self::settings(cx)))
    }

    pub(crate) fn build_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::build_id())
    }

    pub(crate) fn language(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(navigator_mixins::language())
    }

    pub(crate) fn languages(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
        Ok(navigator_mixins::languages())
    }

    pub(crate) fn on_line(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(navigator_mixins::on_line())
    }

    pub(crate) fn hardware_concurrency(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(navigator_mixins::hardware_concurrency())
    }

    pub(crate) fn storage(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<StorageManager>> {
        Ok(navigator_mixins::storage(&Self::settings(cx)))
    }

    pub(crate) fn locks(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<LockManager>> {
        Ok(navigator_mixins::locks(&Self::settings(cx)))
    }

    pub(crate) fn device_memory(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(navigator_mixins::device_memory())
    }

    pub(crate) fn taint_enabled(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(navigator_mixins::taint_enabled())
    }
}

/// A new WorkerNavigator of the WorkerGlobalScope.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_worker_navigator_create(global_scope: *mut c_void) -> *mut c_void {
    // SAFETY: LibWeb passes a live WorkerGlobalScope.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(global_scope) };
    // SAFETY: LibWeb passes a live WorkerGlobalScope.
    let global_scope = unsafe { CppWorkerGlobalScope::from_raw(global_scope) };
    cell_into_abi(allocate(vm, |_| WorkerNavigator {
        global_scope,
        media_capabilities: OnceCell::new(),
        permissions: OnceCell::new(),
    }))
}
