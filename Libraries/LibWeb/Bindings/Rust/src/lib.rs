/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Rust code of LibWeb that runs on the LibJS runtime: the WebIDL bindings of the interfaces implemented in Rust,
//! and those implementations. The crate is the Rust part of LibWeb's library: it depends on the runtime and on
//! libweb_rust, and the library links its archive, so that the runtime is in a process once and this crate reaches it
//! as any Rust code reaches a crate it depends on.
//!
//! The crate's tests cover the code that does not touch the runtime. A test binary keeps every extern "C" function of
//! every crate it links, so linking the runtime would make it link every C function the runtime imports as well; the
//! modules that use the runtime are left out of the tests instead, as the runtime's own crate leaves out its engine.

// NB: The implementations of Serializable return concrete types where the trait has an opaque one. The trait is
//     pub(crate), so refining it exposes nothing.
#![allow(refining_impl_trait)]
#![cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the interfaces")
)]
#![allow(
    clippy::unnecessary_wraps,
    reason = "the bindings call every attribute and operation as one that can throw"
)]

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../RustPanic.rs"]
mod rust_panic;

pub(crate) mod ak_format;
#[cfg(not(test))]
pub(crate) mod animations;
#[cfg(test)]
#[path = "../../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;

#[cfg(not(test))]
#[allow(
    dead_code,
    reason = "the generated bindings use only the conversions their interfaces need"
)]
pub(crate) mod bindings;
pub(crate) mod canvas_2d;
#[cfg(not(test))]
pub(crate) mod clipboard;
#[cfg(not(test))]
pub(crate) mod compositor_connection;
#[cfg(not(test))]
pub(crate) mod compression;
#[cfg(not(test))]
pub(crate) mod content_security_policy;
#[cfg(not(test))]
pub(crate) mod cookie_store;
#[cfg(not(test))]
pub(crate) mod credential_management;
#[cfg(not(test))]
pub(crate) mod crypto;
#[cfg(not(test))]
pub(crate) mod css;
#[cfg(not(test))]
pub(crate) mod dom;
#[cfg(not(test))]
pub(crate) mod domurl;
pub(crate) mod encoding;
#[cfg(not(test))]
pub(crate) mod encrypted_media_extensions;
#[cfg(not(test))]
pub(crate) mod entries_api;
#[cfg(not(test))]
pub(crate) mod event_timing;
#[cfg(not(test))]
pub(crate) mod fetch;
#[cfg(not(test))]
pub(crate) mod file_api;
#[cfg(not(test))]
pub(crate) mod file_system;
#[cfg(not(test))]
pub(crate) mod gamepad;
#[cfg(not(test))]
pub(crate) mod geolocation;
pub(crate) mod geometry;
#[cfg(not(test))]
pub(crate) mod high_resolution_time;
#[cfg(not(test))]
pub(crate) mod html;
/// The part of it that the tests cover, which does not touch the runtime.
#[cfg(test)]
pub(crate) mod html {
    pub(crate) mod canvas_path;
    pub(crate) mod color_stops;
    pub(crate) mod predefined_color_space;
}
#[cfg(not(test))]
pub(crate) mod indexed_db;
#[cfg(not(test))]
pub(crate) mod infra;
#[cfg(not(test))]
pub(crate) mod internals;
#[cfg(not(test))]
pub(crate) mod intersection_observer;
#[cfg(not(test))]
pub(crate) mod largest_contentful_paint;
#[cfg(not(test))]
pub(crate) mod loader;
#[cfg(not(test))]
pub(crate) mod math_ml;
#[cfg(not(test))]
pub(crate) mod media_capabilities_api;
#[cfg(not(test))]
pub(crate) mod media_capture;
#[cfg(not(test))]
pub(crate) mod media_session;
#[cfg(not(test))]
pub(crate) mod media_source_extensions;
#[cfg(not(test))]
pub(crate) mod navigation_timing;
#[cfg(not(test))]
pub(crate) mod notifications_api;
#[cfg(not(test))]
pub(crate) mod page;
#[cfg(not(test))]
pub(crate) mod paint_timing;
#[cfg(not(test))]
pub(crate) mod performance_timeline;
#[cfg(not(test))]
pub(crate) mod permissions;
#[cfg(not(test))]
pub(crate) mod permissions_api;
#[cfg(not(test))]
pub(crate) mod permissions_policy;
#[cfg(not(test))]
pub(crate) mod picture_in_picture;
#[cfg(not(test))]
pub(crate) mod platform;
#[cfg(not(test))]
pub(crate) mod pointer_lock;
#[cfg(not(test))]
pub(crate) mod request_idle_callback;
#[cfg(not(test))]
pub(crate) mod resize_observer;
#[cfg(not(test))]
pub(crate) mod resource_timing;
#[cfg(not(test))]
pub(crate) mod selection;
pub(crate) mod server_timing;
#[cfg(not(test))]
pub(crate) mod service_worker;
#[cfg(not(test))]
mod snapshot;
#[cfg(not(test))]
pub(crate) mod speech;
pub(crate) mod storage_api;
#[cfg(not(test))]
pub(crate) mod streams;
/// The part of it that the tests cover, which does not touch the runtime.
#[cfg(test)]
pub(crate) mod streams {
    pub(crate) mod queuing_strategy_init;
}
#[cfg(not(test))]
pub(crate) mod svg;
#[cfg(not(test))]
pub(crate) mod trusted_types;
#[cfg(not(test))]
pub(crate) mod ui_events;
pub(crate) mod url_pattern;
#[cfg(not(test))]
pub(crate) mod user_timing;
#[cfg(not(test))]
pub(crate) mod view_transition;
#[cfg(not(test))]
pub(crate) mod web_assembly;
#[cfg(not(test))]
pub(crate) mod web_authentication;
#[cfg(not(test))]
#[cfg_attr(not(web_idl_bindings), allow(dead_code))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the bindings call every attribute and operation as one that can throw"
)]
pub(crate) mod web_codecs;
#[cfg(not(test))]
pub(crate) mod web_extensions;
pub(crate) mod web_gl;
#[cfg(not(test))]
pub(crate) mod web_locks;
#[cfg(not(test))]
pub(crate) mod web_rtc;
#[cfg(not(test))]
pub(crate) mod web_sockets;
#[cfg(not(test))]
pub(crate) mod web_vtt;
#[cfg(not(test))]
pub(crate) mod webdriver;
#[cfg(not(test))]
pub(crate) mod webidl;
#[cfg(not(test))]
pub(crate) mod x_path;
#[cfg(not(test))]
pub(crate) mod xhr;

#[cfg(not(test))]
pub(crate) mod web_audio;

/// The protocols that this crate speaks itself.
#[cfg(not(test))]
mod ipc_types {
    include!(concat!(env!("OUT_DIR"), "/GamepadSnapshot.rs"));
    include!(concat!(env!("OUT_DIR"), "/NotificationData.rs"));
    include!(concat!(env!("OUT_DIR"), "/AuthenticatorMessages.rs"));
    include!(concat!(env!("OUT_DIR"), "/Attribute.rs"));
    include!(concat!(env!("OUT_DIR"), "/Geolocation.rs"));
    include!(concat!(env!("OUT_DIR"), "/WebContentClient.rs"));
    include!(concat!(env!("OUT_DIR"), "/WebContentServer.rs"));
    include!(concat!(env!("OUT_DIR"), "/WebContentTestClient.rs"));
    include!(concat!(env!("OUT_DIR"), "/WebWorkerClient.rs"));

    use core::primitive::{i64 as Web_UniqueNodeID, u32 as Web_Gamepad_GamepadHandle, u64 as Web_PageId};

    use crate::bindings::interface::NavigatorCompatibilityMode as Web_NavigatorCompatibilityMode;
    use crate::clipboard::system_clipboard::Item as Web_Clipboard_SystemClipboardItem;
    use crate::html::visibility_state::VisibilityState as Web_HTML_VisibilityState;
    use crate::html::window::UserActivationConsumption as Web_HTML_UserActivationConsumption;
    use crate::internals::internals::SpellingMenuItem as Web_SpellingMenuActionForTesting;
    use crate::media_session::media_session::MediaSessionAction as Web_Bindings_MediaSessionAction;
    use crate::notifications_api::notification::NotificationDirection as Web_Bindings_NotificationDirection;
    use crate::page::media_context_menu::MediaContextMenuAction as Web_MediaContextMenuAction;
    use crate::page::pickers::ColorPickerUpdateState as Web_HTML_ColorPickerUpdateState;
    use crate::page::text_services::TextReplacement as Web_TextReplacement;
    use crate::page::translation::{
        LanguageSample as Web_TranslationLanguageSample, TranslationUnit as Web_TranslationUnit,
    };
    use crate::permissions_api::permission_status::PermissionState as Web_Permissions_EffectiveState;
    use crate::pointer_lock::PointerLockResponse as Web_PointerLockResponse;
    use crate::storage_api::storage_area_mirror::StorageEndpointType as Web_StorageAPI_StorageEndpointType;
    use crate::web_authentication::ceremony::{
        AuthenticatorAttachment as Web_WebAuthentication_AuthenticatorAttachment,
        GetAssertionRequest as Web_WebAuthentication_GetAssertionRequest,
        GetAssertionResult as Web_WebAuthentication_GetAssertionResult,
        MakeCredentialRequest as Web_WebAuthentication_MakeCredentialRequest,
        MakeCredentialResult as Web_WebAuthentication_MakeCredentialResult,
    };
    use libcompositing_rust::ipc_types::Gfx_ShareableBitmap;
    use libgfx_rust::{Color as Gfx_Color, IntRect as Web_DevicePixelRect, IntSize as Gfx_IntSize};
    use libhttp_rust::ipc_types::{HTTP_Cookie_Cookie, HTTP_Cookie_ParsedCookie};
    use libipc_rust::url::Url as URL_URL;
    use libipc_rust::wire::Utf8String as Web_HTML_EnvironmentId;
    use libscreencapture_rust::ipc_types::{
        ScreenCapture_BrowserPickerAnswerForTesting, ScreenCapture_DisplayCaptureOutcome,
        ScreenCapture_SelectionOptions, ScreenCapture_SourceEnd, ScreenCapture_SyntheticSelection,
    };
    use libweb_rust::dom::fullscreen::FullscreenRequestType as Web_Fullscreen_RequestType;
    use libweb_rust::editing::composition::InputMode as Web_HTML_InputMode;
    use libweb_rust::editing::spelling::SpellingError as Web_SpellingError;
    use libweb_rust::editing::writing_suggestions::Suggestion as Web_WritingSuggestion;
    use libweb_rust::translation::Run as Web_TranslationRun;
    use libwebcommon_rust::html::cross_process_id::CrossProcessId as Web_HTML_CrossProcessId;
}

// The generators of the build script, whose tests run with those of the crate.
#[cfg(test)]
#[path = "../generate/webgl_constants.rs"]
mod webgl_constants;
#[cfg(test)]
#[path = "../generate/webgl_proxy.rs"]
mod webgl_proxy;
#[cfg(test)]
#[allow(
    dead_code,
    reason = "the tests do not run the generators, which the model is for as well"
)]
#[path = "../../../../LibCompositing/Rust/generate/webgl_wire_model.rs"]
mod webgl_wire_model;

// NB: Little in this crate names libweb_rust, which C++ calls into. Linking it keeps its extern "C" functions in the
//     static library.
#[cfg(not(test))]
extern crate libweb_rust;

#[cfg(all(not(test), preparsed_ua_stylesheets))]
#[allow(clippy::all, dead_code, unused_imports)]
mod preparsed_ua_stylesheets {
    include!(env!("LIBWEB_PREPARSED_UA_STYLESHEETS"));
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_register_preparsed_user_agent_stylesheets() {
    #[cfg(preparsed_ua_stylesheets)]
    libweb_rust::ua_stylesheets::register_preparsed_ua_stylesheets(&preparsed_ua_stylesheets::PREPARSED_UA_STYLESHEETS);
}
