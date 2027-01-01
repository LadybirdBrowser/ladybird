/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::{Span, Utf16String};
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{EmbedderCell, Root, Trace, Value, Vm};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::fullscreen::FullscreenRequestType;
use libweb_rust::editing::spelling::SpellingError;
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::text_services::{self, LentRequest, LentSuggestion};
use super::translation::{self, LentRun, LentUnit};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::dom::document::CppDocument;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::ImmutableBytes;
use crate::html::favicon::FaviconChangeCause;
use crate::html::navigable::CppBrowsingContext;
use crate::html::window::UserActivationConsumption;
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::PermissionState;
use crate::permissions_api::permissions::{DeviceIsNamed, PendingDecision, did_answer_permission_request};
use crate::webdriver::json::{ErrorSlot, JsonBuilder, JsonCloneSteps, Session, json_clone_steps};

/// Gamepad::ReceivedDualRumbleEffect.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ReceivedDualRumbleEffect {
    pub(crate) low_frequency_rumble: u16,
    pub(crate) high_frequency_rumble: u16,
}

/// Gamepad::ReceivedTriggerRumbleEffect.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ReceivedTriggerRumbleEffect {
    pub(crate) left_rumble: u16,
    pub(crate) right_rumble: u16,
}

#[derive(Default)]
pub(crate) struct ReceivedRumbleEffects {
    pub(crate) dual_rumble_effects: Vec<ReceivedDualRumbleEffect>,
    pub(crate) trigger_rumble_effects: Vec<ReceivedTriggerRumbleEffect>,
}

type ReceiveRumbleEffects =
    unsafe extern "C" fn(*mut c_void, Span<'_, ReceivedDualRumbleEffect>, Span<'_, ReceivedTriggerRumbleEffect>);

unsafe extern "C" {
    fn web_page_client_id(page_client: *mut c_void) -> u64;
    fn web_page_client_allocate_cross_process_id(page_client: *mut c_void, id: &mut CrossProcessId);
    fn web_page_client_device_pixels_per_css_pixel(page_client: *mut c_void) -> f64;
    fn web_page_client_audio_context_playback_group(page_client: *mut c_void) -> u64;
    fn web_page_client_maximum_frames_per_second(page_client: *mut c_void) -> f64;
    fn web_page_client_wait_for_display_tick(page_client: *mut c_void) -> bool;
    fn web_page_client_page_did_report_worker_exception(
        page_client: *mut c_void,
        message: usize,
        filename: usize,
        lineno: u32,
        colno: u32,
    );
    fn web_page_client_page_did_consume_user_activation(
        page_client: *mut c_void,
        consumption: UserActivationConsumption,
    );
    fn web_page_client_page_did_notify_about_user_activation(page_client: *mut c_void, document: *mut c_void);
    fn web_page_client_request_frame(page_client: *mut c_void);
    fn web_page_client_is_headless(page_client: *mut c_void) -> bool;
    fn web_page_client_has_active_devtools_client(page_client: *mut c_void) -> bool;
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_page_client_page_did_update_session_history_entry_navigation_api_state(
        page_client: *mut c_void,
        navigable_id: &CrossProcessId,
        entry: &SessionHistoryEntry,
        navigation_api_state: Span<'_, u8>,
    );
    fn web_page_client_page_did_request_storage_usage(page_client: *mut c_void, environment: *mut c_void) -> u64;
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_page_client_page_did_update_session_history_entry_scroll_restoration_mode(
        page_client: *mut c_void,
        navigable_id: &CrossProcessId,
        entry: &SessionHistoryEntry,
    );
    fn web_page_client_page_did_update_indexed_database(page_client: *mut c_void, update: ak::Span<'_, u8>);
    fn web_page_client_page_did_change_favicon(
        page_client: *mut c_void,
        document: *mut c_void,
        url: Option<&RustUrl>,
        frame: *const c_void,
        cause: FaviconChangeCause,
    );
    fn web_page_client_page_did_close_shared_worker(page_client: *mut c_void);
    fn web_page_client_page_did_import_service_worker_script(
        page_client: *mut c_void,
        url: &RustUrl,
        response: *mut c_void,
        body: &ImmutableBytes,
    );
    fn web_page_client_page_did_use_service_worker_script(page_client: *mut c_void, url: &RustUrl);
    fn web_page_client_page_did_fetch_imported_service_worker_script_from_network(page_client: *mut c_void);
    fn web_page_client_set_virtual_gamepad_button(page_client: *mut c_void, handle: u32, button: i32, down: bool);
    fn web_page_client_set_virtual_gamepad_axis(page_client: *mut c_void, handle: u32, axis: i32, value: i16);
    fn web_page_client_disconnect_virtual_gamepad(page_client: *mut c_void, handle: u32);
    fn web_page_client_virtual_gamepad_received_rumble_effects(
        page_client: *mut c_void,
        handle: u32,
        context: *mut c_void,
        receive: ReceiveRumbleEffects,
    );
    fn web_page_client_received_message_from_web_ui(
        page_client: *mut c_void,
        name: usize,
        context: *mut c_void,
        steps: JsonCloneSteps,
    );
    fn web_page_client_request_fullscreen(
        page_client: *mut c_void,
        request: u8,
        navigable_id: &CrossProcessId,
        request_type: FullscreenRequestType,
    );
    fn web_page_client_page_did_exit_picture_in_picture(page_client: *mut c_void);
    fn web_page_client_page_did_change_picture_in_picture_video_size(page_client: *mut c_void, video_size: &IntSize);
    fn web_page_client_request_geolocation(
        page_client: *mut c_void,
        request: GeolocationClientRequest,
        id: u64,
        document: *mut c_void,
    );
    fn web_page_client_request_permission(
        page_client: *mut c_void,
        document: *mut c_void,
        name: PermissionName,
        names_device: bool,
        request: *mut c_void,
        on_answer: unsafe extern "C" fn(&EmbedderCell<PendingDecision>, PermissionState),
    );
    fn web_page_client_request_spell_check(
        page_client: *mut c_void,
        text: usize,
        request: *mut c_void,
        on_answer: unsafe extern "C" fn(&LentRequest, Span<'_, SpellingError>),
    );
    fn web_page_client_request_writing_suggestion(
        page_client: *mut c_void,
        text: usize,
        caret_offset: u32,
        request: *mut c_void,
        on_answer: OnSuggestion,
    );
    fn web_page_client_request_text_replacement(
        page_client: *mut c_void,
        text: usize,
        request: *mut c_void,
        on_answer: OnSuggestion,
    );
    fn web_page_client_request_spelling_menu_action_for_testing(page_client: *mut c_void, action: u8, guess_index: u32);
    fn web_page_client_request_translation(
        page_client: *mut c_void,
        runs: Span<'_, LentRun<'_>>,
        unit: *mut c_void,
        on_answer: unsafe extern "C" fn(&LentUnit, Option<&Span<'_, LentRun<'_>>>),
    );
    fn web_page_client_request_page_translation_for_testing(page_client: *mut c_void, target_language: usize);
}

/// What the page asks its client to do for a request to enter or to exit fullscreen.
pub(super) enum FullscreenClientRequest {
    EnterWindow,
    ExitWindow,
    /// Makes the container of the navigable, which another process holds, fullscreen.
    EnterContainer(CrossProcessId, FullscreenRequestType),
    /// Has the document of the container of the navigable, which another process holds, exit fullscreen.
    ExitContainer(CrossProcessId),
    /// Tells the process of the navigable that the documents above it have left fullscreen.
    DidExitContainer(CrossProcessId),
}

/// What the page asks its client to do for a request for the position of the device.
#[repr(u8)]
pub(super) enum GeolocationClientRequest {
    Position,
    CancelPosition,
    StartWatch,
    StopWatch,
}

type OnSuggestion = unsafe extern "C" fn(&LentRequest, Option<&LentSuggestion<'_>>);

#[derive(Clone, Trace)]
pub(crate) struct CppPageClient(CppCell);

impl CppPageClient {
    pub(crate) fn from_lent(page_client: &LentCppCell<cpp_class::PageClient>) -> Self {
        Self(CppCell::from_lent(page_client))
    }

    /// # Safety
    ///
    /// `page_client` must be a live PageClient.
    pub(crate) unsafe fn from_raw(page_client: *mut c_void) -> Self {
        // SAFETY: The caller passes a live PageClient.
        Self(unsafe { CppCell::from_raw(page_client) })
    }

    pub(crate) fn id(&self) -> u64 {
        // SAFETY: The page client is live.
        unsafe { web_page_client_id(self.0.as_ptr()) }
    }

    pub(crate) fn allocate_cross_process_id(&self) -> CrossProcessId {
        let mut id = CrossProcessId::default();
        // SAFETY: The page client is live.
        unsafe { web_page_client_allocate_cross_process_id(self.0.as_ptr(), &mut id) };
        id
    }

    pub(crate) fn device_pixels_per_css_pixel(&self) -> f64 {
        // SAFETY: The page client is live.
        unsafe { web_page_client_device_pixels_per_css_pixel(self.0.as_ptr()) }
    }

    pub(crate) fn audio_context_playback_group(&self) -> PlaybackGroupId {
        // SAFETY: The page client is live.
        PlaybackGroupId::new(unsafe { web_page_client_audio_context_playback_group(self.0.as_ptr()) })
    }

    pub(crate) fn maximum_frames_per_second(&self) -> f64 {
        // SAFETY: The page client is live.
        unsafe { web_page_client_maximum_frames_per_second(self.0.as_ptr()) }
    }

    /// Whether the dedicated worker of the client will hear of a display tick, or of a refusal to wait for one.
    pub(crate) fn wait_for_display_tick(&self) -> bool {
        // SAFETY: The page client is live.
        unsafe { web_page_client_wait_for_display_tick(self.0.as_ptr()) }
    }

    pub(crate) fn page_did_report_worker_exception(
        &self,
        message: &Utf16String,
        filename: &Utf16String,
        lineno: u32,
        colno: u32,
    ) {
        // SAFETY: The page client is live, and the strings are lent for the call.
        unsafe {
            web_page_client_page_did_report_worker_exception(
                self.0.as_ptr(),
                message.raw_identity(),
                filename.raw_identity(),
                lineno,
                colno,
            );
        }
    }

    pub(crate) fn page_did_consume_user_activation(&self, consumption: UserActivationConsumption) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_page_did_consume_user_activation(self.0.as_ptr(), consumption) };
    }

    pub(crate) fn page_did_notify_about_user_activation(&self, document: &CppDocument) {
        // SAFETY: The page client and the document are live.
        unsafe { web_page_client_page_did_notify_about_user_activation(self.0.as_ptr(), document.as_ptr()) };
    }

    /// Has the event loop update the rendering again.
    pub(crate) fn request_frame(&self) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_request_frame(self.0.as_ptr()) };
    }

    pub(crate) fn is_headless(&self) -> bool {
        // SAFETY: The page client is live.
        unsafe { web_page_client_is_headless(self.0.as_ptr()) }
    }

    pub(crate) fn has_active_devtools_client(&self) -> bool {
        // SAFETY: The page client is live.
        unsafe { web_page_client_has_active_devtools_client(self.0.as_ptr()) }
    }

    /// Sends DevTools the update of what it shows of the databases of the page, which is JSON.
    pub(crate) fn page_did_update_indexed_database(&self, update: &str) {
        // SAFETY: The page client is live, and the update is lent for the call.
        unsafe {
            web_page_client_page_did_update_indexed_database(self.0.as_ptr(), ak::Span::new(update.as_bytes()));
        }
    }

    pub(crate) fn page_did_update_session_history_entry_navigation_api_state(
        &self,
        navigable_id: CrossProcessId,
        entry: &SessionHistoryEntry,
    ) {
        let state = entry.navigation_api_state();
        // SAFETY: The page client is live, and the rest is lent for the call.
        unsafe {
            web_page_client_page_did_update_session_history_entry_navigation_api_state(
                self.0.as_ptr(),
                &navigable_id,
                entry,
                Span::new(&state),
            );
        }
    }

    pub(crate) fn page_did_request_storage_usage(&self, environment: &CppEnvironmentSettingsObject) -> u64 {
        // SAFETY: The page client and the environment settings object are live.
        unsafe { web_page_client_page_did_request_storage_usage(self.0.as_ptr(), environment.as_ptr()) }
    }

    pub(crate) fn page_did_update_session_history_entry_scroll_restoration_mode(
        &self,
        navigable_id: CrossProcessId,
        entry: &SessionHistoryEntry,
    ) {
        // SAFETY: The page client is live, and the rest is lent for the call.
        unsafe {
            web_page_client_page_did_update_session_history_entry_scroll_restoration_mode(
                self.0.as_ptr(),
                &navigable_id,
                entry,
            );
        }
    }

    /// Shows the icon at the URL for the document, or none.
    pub(crate) fn page_did_change_favicon(
        &self,
        document: &CppDocument,
        icon: Option<(&Url, &ImageFrameHandle)>,
        cause: FaviconChangeCause,
    ) {
        let url = icon.map(|(url, _)| RustUrl::from_url(url));
        let frame = icon.map_or(core::ptr::null(), |(_, frame)| frame.as_raw());
        // SAFETY: The page client and the document are live, and the URL and the frame are lent for the call.
        unsafe {
            web_page_client_page_did_change_favicon(self.0.as_ptr(), document.as_ptr(), url.as_ref(), frame, cause);
        }
    }

    pub(crate) fn page_did_close_shared_worker(&self) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_page_did_close_shared_worker(self.0.as_ptr()) };
    }

    pub(crate) fn page_did_import_service_worker_script(
        &self,
        url: &Url,
        response: &CppResponseView,
        body: &ImmutableBytes,
    ) {
        // SAFETY: The page client and the response are live, and the URL and the body are lent for the call.
        unsafe {
            web_page_client_page_did_import_service_worker_script(
                self.0.as_ptr(),
                &RustUrl::from_url(url),
                response.as_ptr(),
                body,
            );
        }
    }

    pub(crate) fn page_did_use_service_worker_script(&self, url: &Url) {
        // SAFETY: The page client is live, and the URL is lent for the call.
        unsafe { web_page_client_page_did_use_service_worker_script(self.0.as_ptr(), &RustUrl::from_url(url)) };
    }

    pub(crate) fn page_did_fetch_imported_service_worker_script_from_network(&self) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_page_did_fetch_imported_service_worker_script_from_network(self.0.as_ptr()) };
    }

    pub(crate) fn set_virtual_gamepad_button(&self, handle: u32, button: i32, down: bool) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_set_virtual_gamepad_button(self.0.as_ptr(), handle, button, down) };
    }

    pub(crate) fn set_virtual_gamepad_axis(&self, handle: u32, axis: i32, value: i16) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_set_virtual_gamepad_axis(self.0.as_ptr(), handle, axis, value) };
    }

    pub(crate) fn disconnect_virtual_gamepad(&self, handle: u32) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_disconnect_virtual_gamepad(self.0.as_ptr(), handle) };
    }

    pub(crate) fn virtual_gamepad_received_rumble_effects(&self, handle: u32) -> ReceivedRumbleEffects {
        unsafe extern "C" fn receive(
            context: *mut c_void,
            dual_rumble_effects: Span<'_, ReceivedDualRumbleEffect>,
            trigger_rumble_effects: Span<'_, ReceivedTriggerRumbleEffect>,
        ) {
            // SAFETY: The context is the effects below, which nothing else refers to during the call.
            let effects = unsafe { &mut *context.cast::<ReceivedRumbleEffects>() };
            effects.dual_rumble_effects = dual_rumble_effects.as_slice().to_vec();
            effects.trigger_rumble_effects = trigger_rumble_effects.as_slice().to_vec();
        }

        let mut effects = ReceivedRumbleEffects::default();
        // SAFETY: The page client is live, and the effects outlive the call.
        unsafe {
            web_page_client_virtual_gamepad_received_rumble_effects(
                self.0.as_ptr(),
                handle,
                (&raw mut effects).cast(),
                receive,
            );
        }
        effects
    }

    pub(crate) fn received_message_from_web_ui(
        &self,
        vm: &Vm,
        browsing_context: &CppBrowsingContext,
        name: &Utf16String,
        data: Value,
    ) {
        let data = Root::new(vm, data);
        let mut steps = |builder: &JsonBuilder, error: &ErrorSlot| {
            let result = Session::new(vm, browsing_context.clone()).json_clone(builder, data.value());
            result.inspect_err(|failure| failure.set_in(error)).is_ok()
        };
        let (context, steps) = json_clone_steps(&mut steps);
        // SAFETY: The page client and the name are live, and the context outlives the call.
        unsafe {
            web_page_client_received_message_from_web_ui(self.0.as_ptr(), name.raw_identity(), context, steps);
        }
    }

    pub(super) fn request_fullscreen(&self, request: FullscreenClientRequest) {
        let standard = FullscreenRequestType::Standard;
        let (request, navigable_id, request_type) = match request {
            FullscreenClientRequest::EnterWindow => (0, CrossProcessId::default(), standard),
            FullscreenClientRequest::ExitWindow => (1, CrossProcessId::default(), standard),
            FullscreenClientRequest::EnterContainer(navigable_id, request_type) => (2, navigable_id, request_type),
            FullscreenClientRequest::ExitContainer(navigable_id) => (3, navigable_id, standard),
            FullscreenClientRequest::DidExitContainer(navigable_id) => (4, navigable_id, standard),
        };
        // SAFETY: The page client is live.
        unsafe { web_page_client_request_fullscreen(self.0.as_ptr(), request, &navigable_id, request_type) };
    }

    /// Closes the Picture-in-Picture window of the page.
    pub(crate) fn page_did_exit_picture_in_picture(&self) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_page_did_exit_picture_in_picture(self.0.as_ptr()) };
    }

    pub(crate) fn page_did_change_picture_in_picture_video_size(&self, video_size: IntSize) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_page_did_change_picture_in_picture_video_size(self.0.as_ptr(), &video_size) };
    }

    pub(super) fn request_geolocation(&self, request: GeolocationClientRequest, id: u64, document: &CppDocument) {
        // SAFETY: The page client and the document are live.
        unsafe { web_page_client_request_geolocation(self.0.as_ptr(), request, id, document.as_ptr()) };
    }

    // SAFETY (of each request): The page client is live, the strings are lent for the call, and the function that C++
    //                           hands the client keeps the request alive until the answer calls back with it.

    pub(crate) fn request_permission(
        &self,
        document: &CppDocument,
        name: PermissionName,
        device_is_named: DeviceIsNamed,
        request: &EmbedderCell<PendingDecision>,
    ) {
        // SAFETY: See above. The document is live.
        unsafe {
            web_page_client_request_permission(
                self.0.as_ptr(),
                document.as_ptr(),
                name,
                device_is_named == DeviceIsNamed::Yes,
                core::ptr::from_ref(request).cast_mut().cast(),
                did_answer_permission_request,
            );
        }
    }

    pub(super) fn request_spell_check(&self, text: &Utf16String, request: &CppCell) {
        // SAFETY: See above.
        unsafe {
            web_page_client_request_spell_check(
                self.0.as_ptr(),
                text.raw_identity(),
                request.as_ptr(),
                text_services::did_check_spelling,
            );
        }
    }

    pub(super) fn request_writing_suggestion(&self, text: &Utf16String, caret_offset: u32, request: &CppCell) {
        // SAFETY: See above.
        unsafe {
            web_page_client_request_writing_suggestion(
                self.0.as_ptr(),
                text.raw_identity(),
                caret_offset,
                request.as_ptr(),
                text_services::did_suggest_writing,
            );
        }
    }

    pub(super) fn request_text_replacement(&self, text: &Utf16String, request: &CppCell) {
        // SAFETY: See above.
        unsafe {
            web_page_client_request_text_replacement(
                self.0.as_ptr(),
                text.raw_identity(),
                request.as_ptr(),
                text_services::did_find_text_replacement,
            );
        }
    }

    pub(super) fn request_translation(&self, runs: &[LentRun<'_>], unit: &CppCell) {
        // SAFETY: See above.
        unsafe {
            web_page_client_request_translation(
                self.0.as_ptr(),
                Span::new(runs),
                unit.as_ptr(),
                translation::did_translate,
            );
        }
    }

    pub(super) fn request_page_translation_for_testing(&self, target_language: &Utf16String) {
        // SAFETY: The page client is live, and the string is lent for the call.
        unsafe {
            web_page_client_request_page_translation_for_testing(self.0.as_ptr(), target_language.raw_identity());
        }
    }

    pub(super) fn request_spelling_menu_action_for_testing(&self, action: u8, guess_index: u32) {
        // SAFETY: The page client is live.
        unsafe { web_page_client_request_spelling_menu_action_for_testing(self.0.as_ptr(), action, guess_index) };
    }
}
