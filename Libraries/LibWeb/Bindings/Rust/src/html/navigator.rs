/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Navigator that are implemented in Rust, https://html.spec.whatwg.org/multipage/system-state.html#navigator
//!
//! The members of the mixins that Navigator includes run the steps of crate::html::navigator_mixins, which
//! WorkerNavigator shares.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libfetch_rust::infrastructure::http::request::{CredentialsMode, InitiatorType, RequestOrigin};
use libhttp_rust::header::Header;
use libhttp_rust::header_list::HeaderList;
use libjs_rust::api::{Gc, MarkedVec, NativeFunctionSourceSyntax, Realm, StackFrameSyntax, Trace, Vm, utf16_formatted};
use liburl_rust::origin::Origin;
use libwebcommon_rust::fetch::cors::is_cors_safelisted_request_header;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::dom_node::{dom_exception, wrapped_cpp_object};
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, relevant_settings_object};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{
    Interface, Ref, allocate, cell_from_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::deferred_invoke;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::clipboard::clipboard::Clipboard;
use crate::credential_management::credentials_container::CredentialsContainer;
use crate::encrypted_media_extensions::algorithms::{
    get_supported_configuration, is_supported_key_system, key_system_from_string,
};
use crate::encrypted_media_extensions::media_key_system_access::{MediaKeySystemAccess, MediaKeySystemConfiguration};
use crate::fetch::body_init::{BodyInit, extract_body};
use crate::fetch::fetching::{BodyIntent, FetchAlgorithms, UseParallelQueue, fetch};
use crate::fetch::headers::isomorphic_encode;
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::fetch::request::RequestMode;
use crate::gamepad::gamepad::Gamepad;
use crate::gamepad::navigator_gamepad::get_gamepads as navigator_get_gamepads;
use crate::geolocation::geolocation::Geolocation;
use crate::html::fetch_client::FetchClient;
use crate::html::mime_type_array::MimeTypeArray;
use crate::html::navigator_mixins;
use crate::html::plugin_array::PluginArray;
use crate::html::user_activation::UserActivation;
use crate::html::window_or_worker_global_scope::{GlobalScopeObjects, global_scope_object_in, global_scope_objects};
use crate::media_capabilities_api::media_capabilities::{self, MediaCapabilities};
use crate::media_capture::media_devices::run_get_user_media_steps;
use crate::media_capture::media_stream_constraints::MediaStreamConstraints;
use crate::media_session::media_session::MediaSession;
use crate::permissions_api::permissions::Permissions;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;
use crate::service_worker::service_worker_container::ServiceWorkerContainer;
use crate::storage_api::storage_manager::StorageManager;
use crate::web_locks::lock_manager::LockManager;
use crate::webidl::promise::react_to_promise_with_callbacks;

/// The objects of a Navigator that web_html_navigator_object() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NavigatorObject {
    MediaSession = 0,
    MediaDevices = 1,
}

/// The booleans of a Navigator that web_html_navigator_boolean() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NavigatorBoolean {
    PdfViewerEnabled = 0,
    Webdriver = 1,
}

unsafe extern "C" {
    fn web_html_navigator_window(navigator: *mut c_void) -> *mut c_void;
    fn web_html_navigator_object(navigator: *mut c_void, which: NavigatorObject) -> *mut c_void;
    fn web_html_navigator_boolean(navigator: *mut c_void, which: NavigatorBoolean) -> bool;
    fn web_html_beacon_keepalive_maximum_size() -> u64;
}

/// https://html.spec.whatwg.org/multipage/system-state.html#navigator
fn window_of(navigator: &CppInterface) -> CppWindow {
    // SAFETY: The Navigator is live, and LibWeb returns the live Window of the Navigator.
    unsafe { CppWindow::from_raw(web_html_navigator_window(navigator.cell_ptr().as_ptr())) }
}

/// What the parallel steps of requestMediaKeySystemAccess() capture.
#[derive(Clone, Trace)]
struct RequestMediaKeySystemAccessCaptures {
    realm: Gc<Realm>,
    promise: StoredPromise,
    key_system: Utf16String,
    #[gc(untraced)]
    supported_configurations: Vec<MediaKeySystemConfiguration>,
    #[gc(untraced)]
    origin: Origin,
}

// https://w3c.github.io/encrypted-media/#navigator-extension-requestmediakeysystemaccess
pub(crate) fn request_media_key_system_access(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    promise: StoredPromise,
    key_system: Utf16String,
    supported_configurations: Vec<MediaKeySystemConfiguration>,
) -> WebIdlResult<()> {
    let promise = promise.raw();
    let vm = cx.vm();
    let promise = StoredPromise::from(promise);

    // 1. If this's relevant global object's associated Document is not allowed to use the encrypted-media feature, then throw a "SecurityError" DOMException and abort these steps.
    let associated_document = window_of(this).associated_document();
    if !associated_document.is_allowed_to_use_feature(PolicyControlledFeature::EncryptedMedia) {
        promise.reject_with_exception(
            vm,
            Exception::Dom(
                "SecurityError",
                Utf16String::from_ascii(b"This document is not allowed to use the encrypted-media feature"),
            ),
        );
        return Ok(());
    }

    // 2. If keySystem is the empty string, return a promise rejected with a newly created TypeError.
    if key_system.is_empty() {
        promise.reject_with_exception(
            vm,
            Exception::TypeError(Utf16String::from_ascii(b"keySystem must not be empty")),
        );
        return Ok(());
    }

    // 3. If supportedConfigurations is empty, return a promise rejected with a newly created TypeError.
    if supported_configurations.is_empty() {
        promise.reject_with_exception(
            vm,
            Exception::TypeError(Utf16String::from_ascii(b"supportedConfigurations must not be empty")),
        );
        return Ok(());
    }

    // 4. Let document be the calling context's Document.
    // FIXME: Is this the same as the associated document?
    let document = associated_document;

    // 5. Let origin be the origin of document.
    let origin = document.origin();

    // 7. Run the following steps in parallel:
    let captures = RequestMediaKeySystemAccessCaptures {
        realm: promise.realm(),
        promise,
        key_system,
        supported_configurations,
        origin,
    };
    deferred_invoke(vm, captures, |vm, captures| {
        let RequestMediaKeySystemAccessCaptures {
            realm,
            promise,
            key_system,
            supported_configurations,
            origin,
        } = captures;
        with_temporary_execution_context_and_callbacks(realm, || {
            // 1. If keySystem is not one of the Key Systems supported by the user agent, reject promise with a NotSupportedError. String comparison is case-sensitive.
            if !is_supported_key_system(&key_system) {
                promise.reject_with_exception(
                    vm,
                    Exception::Dom("NotSupportedError", Utf16String::from_ascii(b"Unsupported key system")),
                );
                return;
            }

            // 2. Let implementation be the implementation of keySystem.
            let implementation = key_system_from_string(&key_system);

            // 3. For each value in supportedConfigurations:
            for candidate_configuration in &supported_configurations {
                // 1. Let candidate configuration be the value.

                // 2. Let supported configuration be the result of executing the Get Supported Configuration algorithm on implementation, candidate configuration, and origin.
                let supported_configuration =
                    get_supported_configuration(implementation.as_ref(), candidate_configuration, &origin);

                // 3. If supported configuration is not NotSupported, run the following steps:
                if let Some(supported_configuration) = supported_configuration {
                    // 1. Let access be a new MediaKeySystemAccess object, and initialize it as follows:
                    // 1. Set the keySystem attribute to keySystem.
                    // 2. Let the configuration value be supported configuration.
                    // 3. Let the cdm implementation value be implementation.
                    let access = MediaKeySystemAccess::create(
                        vm,
                        key_system,
                        supported_configuration
                            .configuration
                            .expect("a supported configuration has a configuration"),
                        implementation,
                    );

                    // 2. Resolve promise with access and abort the parallel steps of this algorithm.
                    promise.resolve(vm, access);
                    return;
                }
            }

            // 4. Reject promise with a NotSupportedError.
            promise.reject_with_exception(
                vm,
                Exception::Dom(
                    "NotSupportedError",
                    Utf16String::from_ascii(b"No supported configurations found for the requested key system"),
                ),
            );
        });
    });

    Ok(())
}

/// The relevant settings object of the Navigator, which the steps of its mixins run on.
fn settings_of(navigator: &CppInterface) -> CppEnvironmentSettingsObject {
    relevant_settings_object(window_of(navigator).realm().global_object())
}

pub(crate) fn app_code_name(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::app_code_name())
}

pub(crate) fn app_name(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::app_name())
}

pub(crate) fn app_version(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::app_version(&settings_of(this)))
}

pub(crate) fn platform(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::platform())
}

pub(crate) fn product(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::product())
}

pub(crate) fn product_sub(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::product_sub())
}

pub(crate) fn user_agent(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::user_agent(&settings_of(this)))
}

pub(crate) fn vendor(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::vendor())
}

pub(crate) fn vendor_sub(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::vendor_sub())
}

pub(crate) fn taint_enabled(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(navigator_mixins::taint_enabled())
}

pub(crate) fn oscpu(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::oscpu(&settings_of(this)))
}

pub(crate) fn build_id(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::build_id())
}

pub(crate) fn language(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(navigator_mixins::language())
}

pub(crate) fn languages(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
    Ok(navigator_mixins::languages())
}

pub(crate) fn on_line(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(navigator_mixins::on_line())
}

pub(crate) fn hardware_concurrency(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
    Ok(navigator_mixins::hardware_concurrency())
}

pub(crate) fn device_memory(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(navigator_mixins::device_memory())
}

pub(crate) fn storage(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<StorageManager>> {
    Ok(navigator_mixins::storage(&settings_of(this)))
}

pub(crate) fn locks(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<LockManager>> {
    Ok(navigator_mixins::locks(&settings_of(this)))
}

pub(crate) fn global_privacy_control(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(navigator_mixins::global_privacy_control())
}

fn navigator_object(this: &CppInterface, which: NavigatorObject) -> *mut c_void {
    // SAFETY: The Navigator is live, and LibWeb returns the live object of the interface that the IDL
    //         names, which the Navigator keeps alive.
    unsafe { web_html_navigator_object(this.cell_ptr().as_ptr(), which) }
}

/// The object in the slot of the objects of the Navigator's Window, which `create` creates on first use.
// NB: A Window has one Navigator, so the objects of the Navigator are kept with those of its Window.
fn navigator_rust_object<T: Interface>(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    slot: fn(&GlobalScopeObjects) -> &Cell<Option<Ref<T>>>,
    create: impl FnOnce(&Vm, CppWindow, Gc<Realm>) -> Ref<T>,
) -> Ref<T> {
    let window = window_of(this);
    let realm = window.realm();
    global_scope_object_in(cx.vm(), realm, slot, || create(cx.vm(), window, realm))
}

fn navigator_boolean(this: &CppInterface, which: NavigatorBoolean) -> bool {
    // SAFETY: The Navigator is live.
    unsafe { web_html_navigator_boolean(this.cell_ptr().as_ptr(), which) }
}

/// https://w3c.github.io/clipboard-apis/#dom-navigator-clipboard
pub(crate) fn clipboard(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Clipboard>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.clipboard,
        |vm, _, realm| Clipboard::create(vm, realm),
    ))
}

/// https://w3c.github.io/geolocation/#navigator_interface
pub(crate) fn geolocation(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Geolocation>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.geolocation,
        |vm, window, _| Geolocation::create(vm, window),
    ))
}

/// https://w3c.github.io/pointerevents/#dom-navigator-maxtouchpoints
pub(crate) fn max_touch_points(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    Ok(maximum_touch_points())
}

/// The maximum number of simultaneous touch contacts that the device supports.
pub(crate) fn maximum_touch_points() -> i32 {
    // FIXME: Implement this for touch-capable devices.
    0
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-navigator-useractivation
pub(crate) fn user_activation(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<UserActivation>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.user_activation,
        |vm, window, _| UserActivation::create(vm, window),
    ))
}

/// https://w3c.github.io/ServiceWorker/#navigator-serviceworker
pub(crate) fn service_worker(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<ServiceWorkerContainer>> {
    Ok(ServiceWorkerContainer::of_service_worker_client(
        cx.vm(),
        window_of(this).realm(),
    ))
}

/// https://w3c.github.io/media-capabilities/#dom-navigator-mediacapabilities
pub(crate) fn media_capabilities(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<MediaCapabilities>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.media_capabilities,
        |vm, _, _| media_capabilities::create(vm),
    ))
}

/// https://w3c.github.io/mediasession/#dom-navigator-mediasession
pub(crate) fn media_session(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaSession>> {
    // SAFETY: LibWeb returns the live MediaSession of the Navigator.
    Ok(unsafe { cell_from_abi::<MediaSession>(navigator_object(this, NavigatorObject::MediaSession)) })
}

/// https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
pub(crate) fn media_devices(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    // SAFETY: LibWeb returns a live MediaDevices.
    Ok(
        unsafe { wrapped_cpp_object(cx, navigator_object(this, NavigatorObject::MediaDevices)) }
            .expect("a Navigator has a MediaDevices"),
    )
}

/// https://w3c.github.io/mediacapture-main/#dom-navigator-getusermedia
pub(crate) fn webkit_get_user_media(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    constraints: MediaStreamConstraints,
    success_callback: CallbackFunction,
    error_callback: CallbackFunction,
) -> WebIdlResult<()> {
    // 1. Let constraints be the method's first argument.
    // 2. Let successCallback be the callback indicated by the method's second argument.
    // 3. Let errorCallback be the callback indicated by the method's third argument.

    // 4. Run the steps specified by the getUserMedia() algorithm with constraints as the argument, and let p be the
    //    resulting promise.
    let p = StoredPromise::create(cx.vm(), window_of(this).realm());
    // SAFETY: LibWeb returns a live MediaDevices.
    let media_devices = unsafe { CppCell::from_raw(navigator_object(this, NavigatorObject::MediaDevices)) };
    run_get_user_media_steps(cx.vm(), &media_devices, p, &constraints);

    // 5. Upon fulfillment of p with value stream, run the following step:
    //     1. Invoke successCallback with stream as the argument.
    // 6. Upon rejection of p with reason r, run the following step:
    //     1. Invoke errorCallback with r as the argument.
    react_to_promise_with_callbacks(cx.vm(), p.raw(), success_callback, error_callback);

    Ok(())
}

/// https://w3c.github.io/webappsec-credential-management/#framework-credential-management
pub(crate) fn credentials(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CredentialsContainer>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.credentials,
        |vm, _, _| allocate(vm, |_| CredentialsContainer),
    ))
}

/// https://w3c.github.io/battery/#the-getbattery-method
pub(crate) fn get_battery<'w>(
    this: &CppInterface,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Promise<'w>> {
    let realm = window_of(this).realm();
    let objects = global_scope_objects(cx.vm(), realm);

    // 1. If this.[[BatteryPromise]] is null, then set it to a new promise in this's relevant realm.
    // NB: Steps 2 and 3 only run when the promise is new, as a promise that is rejected stays rejected.
    let Some(promise) = objects.battery_promise.get() else {
        let promise = StoredPromise::create(cx.vm(), realm);
        objects.battery_promise.set(Some(promise));

        // 2. If this's relevant global object's associated Document is not allowed to use the "battery"
        //    policy-controlled feature, then reject this.[[BatteryPromise]] with a "NotAllowedError" DOMException.
        // FIXME: Check the policy-controlled feature, and run step 3 otherwise:
        //        3. Otherwise:
        //           1. If this.[[BatteryManager]] is null, then set it to the result of creating a new BatteryManager
        //              in this's relevant realm.
        //           2. Resolve this.[[BatteryPromise]] with this.[[BatteryManager]].
        promise.reject_with_exception(
            cx.vm(),
            dom_exception("NotAllowedError", "Battery Status API is not yet implemented"),
        );

        // 4. Return this.[[BatteryPromise]].
        return Ok(promise.load(cx));
    };

    // 4. Return this.[[BatteryPromise]].
    Ok(promise.load(cx))
}

/// https://w3c.github.io/permissions/#navigator-and-workernavigator-extension
pub(crate) fn permissions(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Permissions>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.permissions,
        |vm, _, _| allocate(vm, |_| Permissions),
    ))
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-cookieenabled
pub(crate) fn cookie_enabled(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // FIXME: Hook up to Agent level state
    Ok(true)
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-plugins
pub(crate) fn plugins(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<PluginArray>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.plugins,
        |vm, window, _| PluginArray::create(vm, window),
    ))
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-mimetypes
pub(crate) fn mime_types(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MimeTypeArray>> {
    Ok(navigator_rust_object(
        this,
        cx,
        |objects| &objects.mime_types,
        |vm, window, _| MimeTypeArray::create(vm, window),
    ))
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-javaenabled
pub(crate) fn java_enabled(_: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(false)
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator-pdfviewerenabled
pub(crate) fn pdf_viewer_enabled(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(navigator_boolean(this, NavigatorBoolean::PdfViewerEnabled))
}

/// https://w3c.github.io/webdriver/#dom-navigatorautomationinformation-webdriver
pub(crate) fn webdriver(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(navigator_boolean(this, NavigatorBoolean::Webdriver))
}

/// https://w3c.github.io/gamepad/#dom-navigator-getgamepads
pub(crate) fn get_gamepads<'vm>(
    this: &CppInterface,
    cx: &BrandedCallContext<'vm>,
) -> WebIdlResult<MarkedVec<'vm, Option<Ref<Gamepad>>>> {
    let navigator_window = window_of(this);
    // NB: The global object of the current settings object is the current global object, which is a Window as the
    //     Navigator interface is only exposed on Window.
    let current_realm = cx.vm().current_realm().expect("a native function runs in a realm");
    let current_window =
        window_from_global_object(current_realm.global_object()).expect("the current global is a Window");
    navigator_get_gamepads(cx.vm(), &navigator_window, &current_window)
        .map_err(|_| dom_exception("SecurityError", "Not allowed to use gamepads"))
}

/// https://w3c.github.io/beacon/#sendbeacon-method
pub(crate) fn send_beacon(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    url: UsvString,
    data: Option<BodyInit>,
) -> WebIdlResult<bool> {
    let relevant_settings_object = settings_of(this);
    let realm = relevant_settings_object.realm();

    // 1. Set base to this's relevant settings object's API base URL.
    // NB: This is handled by the encoding_parse_url() call below.

    // 2. Set origin to this's relevant settings object's origin.
    let origin = relevant_settings_object.origin();

    // 3. Set parsedUrl to the result of the URL parser steps with url and base. If the algorithm returns an error, or if parsedUrl's scheme is not "http" or "https", throw a "TypeError" exception and terminate these steps.
    let url = url.as_utf16_string();
    let Some(parsed_url) = relevant_settings_object.encoding_parse_url(url) else {
        return Err(Exception::TypeError(utf16_formatted(
            "Beacon URL {} is invalid.",
            &[url],
        )));
    };
    if parsed_url.scheme() != "http" && parsed_url.scheme() != "https" {
        return Err(Exception::TypeError(utf16_formatted(
            "Beacon URL {} must be either http:// or https://.",
            &[url],
        )));
    }

    // 4. Let headerList be an empty list.
    let mut header_list = HeaderList::new();

    // 5. Let corsMode be "no-cors".
    let mut cors_mode = RequestMode::NoCors;

    // 6. If data is not null:
    let mut transmitted_data = None;
    if let Some(data) = &data {
        // 6.1 Set transmittedData and contentType to the result of extracting data's byte stream with the keepalive flag set.
        let body_with_type = extract_body(realm, data, true)?;
        let content_type = body_with_type.r#type;

        // 6.2 If the amount of data that can be queued to be sent by keepalive enabled requests is exceeded by the size of transmittedData (as defined in HTTP-network-or-cache fetch), set the return value to false and terminate these steps.
        // SAFETY: The call has no preconditions.
        let keepalive_maximum_size = unsafe { web_html_beacon_keepalive_maximum_size() };
        if body_with_type
            .body
            .length()
            .is_some_and(|length| length > keepalive_maximum_size)
        {
            return Ok(false);
        }

        // 6.3 If contentType is not null:
        if let Some(content_type) = content_type {
            // Set corsMode to "cors".
            cors_mode = RequestMode::Cors;

            // If contentType value is a CORS-safelisted request-header value for the Content-Type header, set corsMode to "no-cors".
            let content_type = isomorphic_encode(&content_type);
            if is_cors_safelisted_request_header(b"Content-Type", &content_type) {
                cors_mode = RequestMode::NoCors;
            }

            // Append a Content-Type header with value contentType to headerList.
            header_list.append(Header::new(b"Content-Type".as_slice(), content_type));
        }

        transmitted_data = Some(body_with_type.body);
    }

    // FIXME: 7. Set the return value to true, return the sendBeacon() call, and continue to run the following steps in parallel:
    // 7.1 Let req be a new request, initialized as follows:
    // url: parsedUrl
    let mut req = InfrastructureRequest::new(parsed_url);
    // method: POST
    req.method = b"POST".to_vec();
    // client: this's relevant settings object
    req.client = Some(FetchClient::SettingsObject(relevant_settings_object.clone()));
    // header list: headerList
    req.header_list = Rc::new(RefCell::new(header_list));
    // origin: origin
    req.origin = RequestOrigin::Origin(origin);
    // keepalive: true
    req.keepalive = true;
    // body: transmittedData
    req.body = transmitted_data;
    // mode: corsMode
    req.mode = cors_mode.to_record();
    // credentials mode: include
    req.credentials_mode = CredentialsMode::Include;
    // initiator type: "beacon"
    req.initiator_type = Some(InitiatorType::Beacon);
    // INTEROP: Other browsers make a CORS preflight for a beacon with a non-safelisted Content-Type, but the spec
    //          does not set the unsafe-request flag that main fetch needs to make one. Set it, as fetch() and
    //          XMLHttpRequest do.
    req.unsafe_request = true;

    // 7.2 Fetch req.
    fetch(
        &relevant_settings_object,
        &materialize(&req),
        &FetchAlgorithms {
            body_intent: BodyIntent::DrainAndDiscard,
            process_response_consume_body: None,
        },
        UseParallelQueue::No,
    );

    Ok(true)
}

/// Makes the two strings that a script reads to tell engines apart, and that no navigator attribute covers, follow the
/// engine that the navigator claims to be: the frames of an error's stack are indented and the source text of a
/// built-in function is on a single line if the argument is true, and otherwise the frames are written with an at
/// sign and the source text spans several lines.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_source_text_syntaxes(indented_stack_frames_and_single_line_native_functions: bool) {
    if indented_stack_frames_and_single_line_native_functions {
        Vm::set_source_text_syntaxes(StackFrameSyntax::Indented, NativeFunctionSourceSyntax::SingleLine);
    } else {
        Vm::set_source_text_syntaxes(StackFrameSyntax::AtSign, NativeFunctionSourceSyntax::MultiLine);
    }
}
