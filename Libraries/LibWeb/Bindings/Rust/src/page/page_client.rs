/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr::NonNull;

use ak::{Span, Utf16String};
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libcore_rust::process::terminate_immediately;
use libgfx_rust::image_frame::ImageFrameHandle;
use libgfx_rust::{IntRect, IntSize};
use libhttp_rust::cookie::ParsedCookie;
use libhttp_rust::ipc_types::HTTP_Cookie_Cookie;
use libipc_rust::cpp_connection::{CppConnection, FfiConnection, RawAttachment, RawMessage};
use libipc_rust::url::Url as WireUrl;
use libipc_rust::wire::{AsyncMessage, Decode, EndpointMessage, SyncMessage};
use libjs_rust::api::{Root, Trace, Value, Vm};
use libscreencapture_rust::ipc_types::{
    ScreenCapture_DisplayCaptureDenial as DisplayCaptureDenial,
    ScreenCapture_DisplayCaptureOutcome as DisplayCaptureOutcome, ScreenCapture_SelectionOptions as SelectionOptions,
};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::fullscreen::FullscreenRequestType;
use libweb_rust::editing::composition::InputMethodState;
use libweb_rust::editing::spelling::SpellingError;
use libweb_rust::editing::writing_suggestions::Suggestion;
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libweb_rust::translation::Run;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::find_in_page::FindInPageResult;
use super::platform_image::shareable_copy;
use super::text_services::TextReplacement;
use super::translation::TranslationUnit;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::clipboard::system_clipboard::{Item, Representation};
use crate::dom::document::CppDocument;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::ImmutableBytes;
use crate::html::favicon::FaviconChangeCause;
use crate::html::navigable::CppBrowsingContext;
use crate::html::window::UserActivationConsumption;
use crate::internals::internals::SpellingMenuItem;
use crate::ipc_types::web_content_client::messages::*;
use crate::ipc_types::{
    Web_NotificationsAPI_NotificationData as NotificationData, web_content_client, web_worker_client,
};
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::PermissionState;
use crate::permissions_api::permissions::DeviceIsNamed;
use crate::pointer_lock::PointerLockResponse;
use crate::web_authentication::ceremony::{
    AuthenticatorError, CeremonyResult, GetAssertionRequest, GetAssertionResponse, MakeCredentialRequest,
    MakeCredentialResponse,
};
use crate::webdriver::json::{ErrorSlot, JsonBuilder, JsonCloneSteps, Session, json_clone_steps};

unsafe extern "C" {
    fn web_page_client_id(page_client: *mut c_void) -> u64;
    fn web_page_client_allocate_cross_process_id(page_client: *mut c_void, id: &mut CrossProcessId);
    fn web_page_client_connection_to_browser(
        page_client: *mut c_void,
        connection: &mut MaybeUninit<FfiConnection>,
    ) -> bool;
    fn web_page_client_test_connection(page_client: *mut c_void, connection: &mut MaybeUninit<FfiConnection>) -> bool;
    fn web_page_client_worker_connection_to_browser(
        page_client: *mut c_void,
        connection: &mut MaybeUninit<FfiConnection>,
    ) -> bool;
    fn web_page_client_request_from_browser(
        page_client: *mut c_void,
        request: Span<'_, u8>,
        attachments: Span<'_, RawAttachment>,
        response_message_id: i32,
        scope: *mut c_void,
        context: *mut c_void,
        on_reply: unsafe extern "C" fn(*mut c_void, *const RawMessage<'_>),
        destroy_context: unsafe extern "C" fn(*mut c_void),
    );
    fn web_page_client_create_request_scope() -> NonNull<c_void>;
    fn web_page_client_delete_request_scope(scope: NonNull<c_void>);
    fn web_page_client_device_pixels_per_css_pixel(page_client: *mut c_void) -> f64;
    fn web_page_client_audio_playback_group(page_client: *mut c_void) -> u64;
    fn web_page_client_maximum_frames_per_second(page_client: *mut c_void) -> f64;
    fn web_page_client_wait_for_display_tick(page_client: *mut c_void) -> bool;
    fn web_page_client_page_did_report_worker_exception(
        page_client: *mut c_void,
        message: usize,
        filename: usize,
        lineno: u32,
        colno: u32,
    );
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
    #[expect(improper_ctypes, reason = "C++ reads the entry through its own declaration")]
    fn web_page_client_page_did_update_session_history_entry_scroll_restoration_mode(
        page_client: *mut c_void,
        navigable_id: &CrossProcessId,
        entry: &SessionHistoryEntry,
    );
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
    fn web_page_client_received_message_from_web_ui(
        page_client: *mut c_void,
        name: usize,
        context: *mut c_void,
        steps: JsonCloneSteps,
    );
    fn web_page_client_page_did_complete_container_unfullscreen(
        page_client: *mut c_void,
        requesting_navigable_id: &CrossProcessId,
    );
}

/// Ends the requests that were sent in it as it is dropped: Their callbacks are dropped without a call, and the Browser
/// hears that the requests it did not answer yet are cancelled.
pub(crate) struct RequestScope(NonNull<c_void>);

impl RequestScope {
    pub(crate) fn new() -> Self {
        // SAFETY: The scope is this one's until it is dropped.
        Self(unsafe { web_page_client_create_request_scope() })
    }
}

impl Drop for RequestScope {
    fn drop(&mut self) {
        // SAFETY: new() made the scope, and nothing else deletes it.
        unsafe { web_page_client_delete_request_scope(self.0) };
    }
}

type OnReply<Response> = Option<Box<dyn FnOnce(Option<Response>)>>;

/// # Safety
///
/// `context` must be a live `OnReply<Response>` that nothing else refers to, and `reply` what
/// `IPC::RawMessage::hand_to_rust()` hands over, or null.
unsafe extern "C" fn run_on_reply<Response: EndpointMessage + Decode>(
    context: *mut c_void,
    reply: *const RawMessage<'_>,
) {
    // SAFETY: Guaranteed by the caller. The message is read once, so it is handed over once.
    let (on_reply, response) = unsafe {
        let response = (!reply.is_null()).then(|| reply.read().into_response()).flatten();
        ((*context.cast::<OnReply<Response>>()).take(), response)
    };
    on_reply.expect("a request gets one reply")(response);
}

/// # Safety
///
/// `context` must be an `OnReply<Response>` in a Box that the caller gives up.
unsafe extern "C" fn destroy_on_reply<Response>(context: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Box::from_raw(context.cast::<OnReply<Response>>()) });
}

#[derive(Clone, Trace)]
pub(crate) struct CppPageClient(CppCell);

/// Waits for the response of the Browser. This process has nothing left to do once the Browser is gone.
pub(crate) fn response_to<Request: SyncMessage>(connection: &CppConnection, request: Request) -> Request::Response {
    let response = connection.send_sync(request);
    response.unwrap_or_else(|| terminate_immediately(0))
}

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

    /// Posts the message, which is lost once the Browser is gone, and if the client is not that of a page of a tab.
    pub(crate) fn post_to_browser(&self, message: impl EndpointMessage<Endpoint = web_content_client::Endpoint>) {
        if let Some(connection) = self.connection_to_browser() {
            connection.post(message);
        }
    }

    /// Waits for the response of the Browser. None if the client is not that of a page of a tab.
    pub(crate) fn ask_browser<Request>(&self, request: Request) -> Option<Request::Response>
    where
        Request: SyncMessage<Endpoint = web_content_client::Endpoint>,
    {
        let connection = self.connection_to_browser()?;
        Some(response_to(&connection, request))
    }

    /// The connection to the Browser, if this is the client of a page of a tab.
    pub(crate) fn connection_to_browser(&self) -> Option<CppConnection> {
        self.connection(web_page_client_connection_to_browser)
    }

    /// The connection to the Browser, if this is the client of the page of a worker.
    fn worker_connection_to_browser(&self) -> Option<CppConnection> {
        self.connection(web_page_client_worker_connection_to_browser)
    }

    /// The connection that the Browser makes when it runs tests. What the page sent the Browser before arrives first.
    pub(crate) fn test_connection(&self) -> Option<CppConnection> {
        self.connection(web_page_client_test_connection)
    }

    fn connection(
        &self,
        connection_of: unsafe extern "C" fn(*mut c_void, &mut MaybeUninit<FfiConnection>) -> bool,
    ) -> Option<CppConnection> {
        let mut connection = MaybeUninit::uninit();
        // SAFETY: The page client is live, and hands over a reference to a connection of this thread if it has one.
        unsafe {
            connection_of(self.0.as_ptr(), &mut connection).then(|| CppConnection::adopt(connection.assume_init()))
        }
    }

    /// The cookies that scripts of the environment may read for the URL.
    // NB: The request fails once a worker is terminated or loses its connection, which then gets no cookies.
    pub(crate) fn cookies_for_script(
        &self,
        environment: &CppEnvironmentSettingsObject,
        url: &Url,
    ) -> Vec<HTTP_Cookie_Cookie> {
        let environment_id = environment.id().into();
        let url = WireUrl::from_serialization(url.as_str());
        let cookies = if let Some(connection) = self.worker_connection_to_browser() {
            let request = web_worker_client::messages::DidRequestAllCookiesCookiestore { environment_id, url };
            connection.send_sync(request).map(|response| response.cookies)
        } else {
            let request = DidRequestAllCookiesCookiestore {
                page_id: self.id(),
                environment_id,
                url,
            };
            self.ask_browser(request).map(|response| response.cookies)
        };
        cookies.unwrap_or_default()
    }

    /// Has the Browser store a cookie that a script of the environment sets.
    // NB: The Browser stores the cookie before it replies, so a request made after this observes it.
    pub(crate) fn set_cookie_from_script(
        &self,
        environment: &CppEnvironmentSettingsObject,
        url: &Url,
        cookie: ParsedCookie,
    ) {
        let environment_id = environment.id().into();
        let url = WireUrl::from_serialization(url.as_str());
        let cookie = cookie.into();
        if let Some(connection) = self.worker_connection_to_browser() {
            connection.send_sync(web_worker_client::messages::DidSetCookie {
                environment_id,
                url,
                cookie,
            });
        } else {
            self.ask_browser(DidSetCookie {
                page_id: self.id(),
                environment_id,
                url,
                cookie,
            });
        }
    }

    /// Sends the request, and calls back with the response, or with None once the page or the Browser is gone. The
    /// callback is dropped without a call if the client is not that of a page of a tab.
    pub(crate) fn request_from_browser<Request>(
        &self,
        request: Request,
        on_reply: impl FnOnce(Option<Request::Response>) + 'static,
    ) where
        Request: AsyncMessage<Endpoint = web_content_client::Endpoint>,
    {
        self.request_in_scope(request, None, on_reply);
    }

    /// The same for a request that ends with the scope, if there is one.
    fn request_in_scope<Request>(
        &self,
        request: Request,
        scope: Option<&RequestScope>,
        on_reply: impl FnOnce(Option<Request::Response>) + 'static,
    ) where
        Request: AsyncMessage<Endpoint = web_content_client::Endpoint>,
    {
        let context: Box<OnReply<Request::Response>> = Box::new(Some(Box::new(on_reply)));
        let (bytes, attachments) = request.encode_message().expect("the requests of a page encode");
        let attachments: Vec<_> = attachments.into_iter().map(RawAttachment::from_attachment).collect();
        // SAFETY: The page client is live, and takes over the attachments and the context, which is of the type that
        //         both functions expect. The rest is lent for the call.
        unsafe {
            web_page_client_request_from_browser(
                self.0.as_ptr(),
                Span::new(&bytes),
                Span::new(&attachments),
                <Request::Response as EndpointMessage>::MESSAGE_ID,
                scope.map_or(core::ptr::null_mut(), |scope| scope.0.as_ptr()),
                Box::into_raw(context).cast(),
                run_on_reply::<Request::Response>,
                destroy_on_reply::<Request::Response>,
            );
        }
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

    pub(crate) fn audio_playback_group(&self) -> PlaybackGroupId {
        // SAFETY: The page client is live.
        PlaybackGroupId::new(unsafe { web_page_client_audio_playback_group(self.0.as_ptr()) })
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
        let page_id = self.id();
        self.post_to_browser(DidConsumeUserActivation { page_id, consumption });
    }

    pub(crate) fn page_did_notify_about_user_activation(&self, document: &CppDocument) {
        self.post_to_browser(DidNotifyAboutUserActivation {
            page_id: self.id(),
            document_id: document.cross_process_id(),
        });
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
        self.post_to_browser(DidUpdateIndexedDatabase {
            page_id: self.id(),
            update: update.into(),
        });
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
        let request = DidRequestStorageUsage {
            page_id: self.id(),
            environment_id: environment.id().into(),
        };
        self.ask_browser(request).map_or(0, |response| response.usage)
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

    /// Asks for the window to become fullscreen, or to leave it.
    pub(super) fn request_fullscreen_window(&self, is_fullscreen: bool) {
        let page_id = self.id();
        if is_fullscreen {
            self.post_to_browser(DidRequestFullscreenWindow { page_id });
        } else {
            self.post_to_browser(DidRequestExitFullscreen { page_id });
        }
    }

    /// Makes the container of the navigable, which another process holds, fullscreen.
    pub(super) fn request_container_fullscreen(
        &self,
        navigable_id: CrossProcessId,
        requesting_navigable_id: CrossProcessId,
        request_type: FullscreenRequestType,
    ) {
        self.post_to_browser(RequestNavigableContainerFullscreen {
            page_id: self.id(),
            navigable_id,
            requesting_navigable_id,
            request_type,
        });
    }

    /// Has the document of the container of the navigable, which another process holds, exit fullscreen.
    pub(super) fn request_container_unfullscreen(&self, navigable_id: CrossProcessId) {
        let page_id = self.id();
        self.post_to_browser(RequestNavigableContainerUnfullscreen { page_id, navigable_id });
    }

    /// Tells the process of the navigable that the documents above it have left fullscreen.
    pub(super) fn page_did_complete_container_unfullscreen(&self, requesting_navigable_id: CrossProcessId) {
        // SAFETY: The page client is live, and the ID is lent for the call.
        unsafe {
            web_page_client_page_did_complete_container_unfullscreen(self.0.as_ptr(), &requesting_navigable_id);
        }
    }

    /// Closes the Picture-in-Picture window of the page.
    pub(crate) fn page_did_exit_picture_in_picture(&self) {
        self.post_to_browser(DidExitPictureInPicture { page_id: self.id() });
    }

    pub(crate) fn page_did_change_picture_in_picture_video_size(&self, video_size: IntSize) {
        let page_id = self.id();
        self.post_to_browser(DidChangePictureInPictureVideoSize { page_id, video_size });
    }

    pub(crate) fn page_did_release_pointer_lock(&self, released_by_document: bool) {
        self.post_to_browser(DidReleasePointerLock {
            page_id: self.id(),
            released_by_document,
        });
    }

    /// Calls `on_reply` with whether the Browser has shown the notification.
    pub(crate) fn request_show_notification(
        &self,
        notification_id: u64,
        document: &CppDocument,
        data: NotificationData,
        icon: Option<ImageFrameHandle>,
        on_reply: impl FnOnce(bool) + 'static,
    ) {
        let request = DidRequestShowNotification {
            page_id: self.id(),
            notification_id,
            document_id: document.cross_process_id(),
            data,
            icon: icon.as_ref().map(shareable_copy),
        };
        self.request_from_browser(request, |reply| on_reply(reply.is_some_and(|reply| reply.shown)));
    }

    pub(crate) fn page_did_request_close_notification(&self, notification_id: u64) {
        let page_id = self.id();
        self.post_to_browser(DidRequestCloseNotification {
            page_id,
            notification_id,
        });
    }

    pub(crate) fn page_did_abandon_notification(&self, notification_id: u64) {
        let page_id = self.id();
        self.post_to_browser(DidAbandonNotification {
            page_id,
            notification_id,
        });
    }

    pub(crate) fn page_did_handle_notification_click(&self, notification_id: u64, into_focus: bool) {
        self.post_to_browser(DidHandleNotificationClick {
            page_id: self.id(),
            notification_id,
            into_focus,
        });
    }

    /// The page did not start capturing a session that a request of it was granted, and is done with it.
    pub(crate) fn page_did_fail_to_start_display_capture(&self, session_id: u64) {
        let page_id = self.id();
        self.post_to_browser(DidFailToStartDisplayCapture { page_id, session_id });
    }

    pub(crate) fn stop_gamepad_effects(&self, handle: u32) {
        self.post_to_browser(GamepadStopEffects { handle });
    }

    /// Has the system clipboard hold the representations, as its one item. The document that writes them is None if it is
    /// not a page that does.
    pub(crate) fn did_insert_clipboard_item(
        &self,
        system_clipboard_representations: Vec<Representation>,
        presentation_style: &str,
        writing_document_id: Option<CrossProcessId>,
    ) {
        self.post_to_browser(DidInsertClipboardItem {
            page_id: self.id(),
            item: Item {
                system_clipboard_representations,
            },
            presentation_style: presentation_style.into(),
            writing_document_id,
        });
    }

    /// Asks for what the system clipboard holds, which the callback gets None for if the page may not read it.
    pub(crate) fn request_clipboard_entries(
        &self,
        reading_document_id: CrossProcessId,
        on_reply: impl FnOnce(Option<Vec<Item>>) + 'static,
    ) {
        let request = DidRequestClipboardEntries {
            page_id: self.id(),
            reading_document_id,
        };
        self.request_from_browser(request, |reply| on_reply(reply.and_then(|reply| reply.items)));
    }

    pub(crate) fn request_clipboard_entries_for_paste(&self, on_reply: impl FnOnce(Option<Vec<Item>>) + 'static) {
        let request = DidRequestClipboardEntriesForPaste { page_id: self.id() };
        self.request_from_browser(request, |reply| on_reply(reply.and_then(|reply| reply.items)));
    }

    pub(super) fn did_run_clipboard_command(&self) {
        self.post_to_browser(DidRunClipboardCommand { page_id: self.id() });
    }

    pub(super) fn did_update_primary_selection(&self, text: &Utf16String) {
        self.post_to_browser(DidUpdatePrimarySelection {
            page_id: self.id(),
            text: text.into(),
        });
    }

    pub(super) fn did_update_input_method_state(&self, caret_rect: Option<IntRect>, state: InputMethodState) {
        self.post_to_browser(DidUpdateInputMethodState {
            page_id: self.id(),
            caret_rect,
            is_enabled: state.is_enabled,
            is_sensitive: state.is_sensitive,
            cursor_position: state.cursor,
            anchor_position: state.anchor,
            text_before_cursor: (&state.text_before_cursor).into(),
            text_after_cursor: (&state.text_after_cursor).into(),
            input_mode: state.input_mode,
        });
    }

    pub(super) fn did_find_in_page(&self, result: FindInPageResult) {
        self.post_to_browser(DidFindInPage {
            page_id: self.id(),
            current_match_index: result.current_match_index,
            total_match_count: result.total_match_count,
        });
    }

    pub(super) fn request_geolocation_position(
        &self,
        request_id: u64,
        document: &CppDocument,
        scope: &RequestScope,
        on_reply: impl FnOnce(Option<DidRequestGeolocationPositionResponse>) + 'static,
    ) {
        let request = DidRequestGeolocationPosition {
            page_id: self.id(),
            request_id,
            document_id: document.cross_process_id(),
        };
        self.request_in_scope(request, Some(scope), on_reply);
    }

    pub(super) fn start_geolocation_position_watch(&self, request_id: u64, document: &CppDocument) {
        self.post_to_browser(DidStartGeolocationPositionWatch {
            page_id: self.id(),
            request_id,
            document_id: document.cross_process_id(),
        });
    }

    pub(super) fn stop_geolocation_position_watch(&self, request_id: u64) {
        let page_id = self.id();
        self.post_to_browser(DidStopGeolocationPositionWatch { page_id, request_id });
    }

    pub(crate) fn request_permission(
        &self,
        document: &CppDocument,
        name: PermissionName,
        device_is_named: DeviceIsNamed,
        on_reply: impl FnOnce(PermissionState) + 'static,
    ) {
        let request = DidRequestPermission {
            page_id: self.id(),
            document_id: document.cross_process_id(),
            name: name.as_str().into(),
            names_device: device_is_named == DeviceIsNamed::Yes,
        };
        self.request_from_browser(request, |reply| {
            on_reply(reply.map_or(PermissionState::Denied, |reply| reply.outcome));
        });
    }

    /// Asks the Browser to have the user select a display to capture for the document, of the kinds of surface given, of
    /// which there is at least one, and says whether the page wants the cursor in the frames. A grant names the session
    /// that the process may open streams of on its connection to its ScreenCaptureServer, and never the source.
    pub(crate) fn request_display_capture(
        &self,
        document: &CppDocument,
        options: SelectionOptions,
        show_cursor: bool,
        on_reply: impl FnOnce(DisplayCaptureOutcome) + 'static,
    ) {
        let request = DidRequestDisplayCapture {
            page_id: self.id(),
            document_id: document.cross_process_id(),
            options,
            show_cursor,
        };
        self.request_from_browser(request, |reply| {
            let failed = DisplayCaptureOutcome::Denied(DisplayCaptureDenial::Failed);
            on_reply(reply.map_or(failed, |reply| reply.outcome));
        });
    }

    pub(super) fn request_spell_check(&self, text: &Utf16String, on_reply: impl FnOnce(Vec<SpellingError>) + 'static) {
        let (page_id, text) = (self.id(), text.into());
        self.request_from_browser(DidRequestSpellCheck { page_id, text }, |reply| {
            on_reply(reply.map(|reply| reply.errors).unwrap_or_default());
        });
    }

    pub(super) fn request_writing_suggestion(
        &self,
        text: &Utf16String,
        caret_offset: u32,
        on_reply: impl FnOnce(Option<Suggestion>) + 'static,
    ) {
        let request = DidRequestWritingSuggestion {
            page_id: self.id(),
            text: text.into(),
            caret_offset,
        };
        self.request_from_browser(request, |reply| on_reply(reply.and_then(|reply| reply.suggestion)));
    }

    pub(super) fn request_text_replacement(
        &self,
        text: &Utf16String,
        on_reply: impl FnOnce(Option<TextReplacement>) + 'static,
    ) {
        let (page_id, text) = (self.id(), text.into());
        self.request_from_browser(DidRequestTextReplacement { page_id, text }, |reply| {
            on_reply(reply.and_then(|reply| reply.replacement));
        });
    }

    pub(super) fn request_translation(&self, unit: TranslationUnit, on_reply: impl FnOnce(Option<Vec<Run>>) + 'static) {
        let page_id = self.id();
        self.request_from_browser(DidRequestTranslation { page_id, unit }, |reply| {
            on_reply(reply.and_then(|reply| reply.runs));
        });
    }

    pub(crate) fn has_user_verifying_platform_authenticator(&self) -> bool {
        let request = DidRequestIsUserVerifyingPlatformAuthenticatorAvailable { page_id: self.id() };
        self.ask_browser(request).is_some_and(|response| response.is_available)
    }

    pub(crate) fn request_make_credential(
        &self,
        document_id: CrossProcessId,
        request: MakeCredentialRequest,
        scope: &RequestScope,
        on_reply: impl FnOnce(Result<MakeCredentialResponse, AuthenticatorError>) + 'static,
    ) {
        let page_id = self.id();
        let message = DidRequestMakeCredential {
            page_id,
            document_id,
            request,
        };
        self.request_in_scope(message, Some(scope), |reply| {
            on_reply(CeremonyResult::into_result(reply.map(|reply| reply.result)));
        });
    }

    pub(crate) fn request_get_assertion(
        &self,
        document_id: CrossProcessId,
        request: GetAssertionRequest,
        scope: &RequestScope,
        on_reply: impl FnOnce(Result<GetAssertionResponse, AuthenticatorError>) + 'static,
    ) {
        let page_id = self.id();
        let message = DidRequestGetAssertion {
            page_id,
            document_id,
            request,
        };
        self.request_in_scope(message, Some(scope), |reply| {
            on_reply(CeremonyResult::into_result(reply.map(|reply| reply.result)));
        });
    }

    pub(crate) fn request_pointer_lock(
        &self,
        document: &CppDocument,
        has_transient_activation: bool,
        on_reply: impl FnOnce(PointerLockResponse) + 'static,
    ) {
        let request = DidRequestPointerLock {
            page_id: self.id(),
            document_id: document.cross_process_id(),
            has_transient_activation,
        };
        self.request_from_browser(request, |reply| {
            on_reply(reply.map_or(PointerLockResponse::Denied, |reply| reply.response));
        });
    }

    pub(super) fn request_page_translation_for_testing(&self, target_language: &Utf16String) {
        self.post_to_browser(DidRequestPageTranslationForTesting {
            page_id: self.id(),
            target_language: target_language.to_utf8().into(),
        });
    }

    pub(super) fn request_spelling_menu_action_for_testing(&self, action: SpellingMenuItem, guess_index: u32) {
        self.post_to_browser(DidRequestSpellingMenuActionForTesting {
            page_id: self.id(),
            action,
            guess_index,
        });
    }
}
