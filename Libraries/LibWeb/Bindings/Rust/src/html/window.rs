/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Window that are implemented in Rust, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-window-object

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, PropertyDescriptor, PropertyKey, Realm,
    Trace, Value, Vm, is_host_instance_of,
};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;
use libweb_rust::NativeMediaList;
use libweb_rust::computed_style_read::computed_style_declarations;
use libweb_rust::dom::bindings::{CloseWatcherManager, HookException, OnMainThreadByContract};
use libweb_rust::dom::find_in_page;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::conversions::{window_proxy_in_realm, window_proxy_object};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_event_target::{DomEventTarget, WindowOrRemoteWindow};
use crate::bindings::dom_node::{DomNode, hook_exception};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::{CppEventTarget, current_high_resolution_time};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::cell_from_abi;
use crate::bindings::interface::{
    Interface, Ref, cell_into_abi, implementation_of, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::realm_data::{WrapperWorld, realm_data, wrapper_world_of};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::cookie_store::cookie_store::CookieStore;
use crate::css::css::ScrollToOptions;
use crate::css::css_style_properties::CSSStyleProperties;
use crate::css::media_query_list::MediaQueryList;
use crate::css::screen::Screen;
use crate::css::visual_viewport::VisualViewport;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::html::bar_prop::BarProp;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::external::External;
use crate::html::location::Location;
use crate::html::message_event::{MessageEvent, MessageEventInit, MessageEventSource};
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::html::mime_type::MimeType;
use crate::html::navigable::CppNavigable;
use crate::html::navigable_scrolling::{ScrollBehavior, window_scroll};
use crate::html::navigation::Navigation;
use crate::html::navigator::Navigator;
use crate::html::plugin::Plugin;
use crate::html::structured_serialize::transfer_record::{TransferRecord, TransferRecordRef};
use crate::html::structured_serialize::{
    TransferListEntry, structured_deserialize_with_transfer, structured_serialize_with_transfer,
};
use crate::html::window_or_worker_global_scope::{
    GlobalScopeObject, global_scope_object, objects_of_global_scope, wrapped_global_scope_object,
};
use crate::media_capture::media_devices::MediaDevices;
use crate::page::page::CppPage;
use crate::request_idle_callback::idle_callbacks;
use crate::request_idle_callback::idle_request::IdleRequestOptions;
use crate::selection::selection::Selection;
use crate::speech::speech_synthesis::SpeechSynthesis;

unsafe extern "C" {
    fn web_html_window_state(window: *mut c_void) -> NonNull<c_void>;
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window
#[derive(Trace)]
pub(crate) struct Window {
    window: CppWindow,

    // https://dom.spec.whatwg.org/#window-current-event
    current_event: Cell<Option<AnyEvent>>,
    // AD-HOC: The current event of each world other than the main one, as script of a world sees an event only while a
    //         listener of its own world runs. At least one other browser keeps the current event for each world too.
    current_event_of_other_worlds: GcRefCell<Vec<(CppCell, AnyEvent)>>,

    // https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    media_devices: Cell<Option<Ref<MediaDevices>>>,

    // https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager
    close_watcher_manager: CloseWatcherManager,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigation-api
    navigation: Cell<Option<Ref<Navigation>>>,

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-data-model
    last_activation_timestamp: Cell<f64>,

    // https://html.spec.whatwg.org/multipage/interaction.html#has-history-action-activation
    has_history_action_activation: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/interaction.html#has-sticky-activation
    has_sticky_activation: Cell<bool>,

    // The system clipboard data that the paste event this window is dispatching pastes, if it pastes the clipboard.
    #[gc(untraced)]
    system_clipboard_data_being_pasted: Cell<*const c_void>,

    // https://w3c.github.io/largest-contentful-paint/#has-dispatched-scroll-event
    // Each Window has has dispatched scroll event, a boolean which is initially set to false.
    has_dispatched_scroll_event: Cell<bool>,
}

pub(crate) type WindowRef = Gc<EmbedderCell<Window>>;

static WINDOW_CLASS: EmbedderClass<Window> = EmbedderClass::new("WindowState");

impl EmbedderValue for Window {
    const CLASS: &'static EmbedderClass<Self> = &WINDOW_CLASS;
}

/// Laid out as HTML::UserActivationConsumption.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum UserActivationConsumption {
    // https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    Transient = 0,
    // https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation
    HistoryAction = 1,
}

/// Laid out as HTML::Window::NotifyPageClient.
#[expect(dead_code, reason = "C++ makes No")]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NotifyPageClient {
    No = 0,
    Yes = 1,
}

impl Window {
    /// The state of the Window.
    ///
    /// # Safety
    ///
    /// `window` must be the start of the cell of a live Window.
    pub(crate) unsafe fn of(window: *mut c_void) -> WindowRef {
        // SAFETY: Guaranteed by the caller, and LibWeb returns the live cell that it holds.
        unsafe { Gc::from_non_null(web_html_window_state(window).cast()) }
    }

    pub(crate) fn current_event(&self, world: WrapperWorld) -> Option<AnyEvent> {
        if world.is_main_world() {
            return self.current_event.get();
        }
        self.current_event_of_other_worlds
            .borrow()
            .iter()
            .find(|(other_world, _)| other_world.as_ptr() == world.as_ptr())
            .map(|(_, event)| *event)
    }

    pub(crate) fn set_current_event(&self, vm: &Vm, world: WrapperWorld, event: Option<AnyEvent>) {
        if world.is_main_world() {
            self.current_event.set(event);
            return;
        }
        let mut events = self.current_event_of_other_worlds.borrow_mut(vm);
        events.retain(|(other_world, _)| other_world.as_ptr() != world.as_ptr());
        if let Some(event) = event {
            // SAFETY: The world is live.
            events.push((unsafe { CppCell::from_raw(world.as_ptr()) }, event));
        }
    }

    // https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    pub(crate) fn media_devices(&self, vm: &Vm) -> Ref<MediaDevices> {
        self.media_devices.get().unwrap_or_else(|| {
            let media_devices = MediaDevices::create(vm, self.window.clone());
            self.media_devices.set(Some(media_devices));
            media_devices
        })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation
    pub(crate) fn navigation(&self, vm: &Vm) -> Ref<Navigation> {
        // Upon creation of the Window object, its navigation API must be set
        // to a new Navigation object created in the Window object's relevant realm.
        let navigation = self.navigation.get().unwrap_or_else(|| {
            let navigation = Navigation::create(vm, self.window.clone());
            self.navigation.set(Some(navigation));
            navigation
        });

        // The navigation getter steps are to return this's navigation API.
        navigation
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    pub(crate) fn has_sticky_activation(&self) -> bool {
        // When W's has sticky activation is true, then W is said to have sticky activation.
        self.has_sticky_activation.get()
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    pub(crate) fn has_transient_activation(&self) -> bool {
        // The transient activation duration is expected be at most a few seconds, so that the user can possibly
        // perceive the link between an interaction with the page and the page calling the activation-gated API.
        const TRANSIENT_ACTIVATION_DURATION_MS: f64 = 5000.0;

        // When the current high resolution time given W
        let current_time = current_high_resolution_time(self.window.realm());

        // is greater than or equal to the last activation timestamp in W
        // and less than the last activation timestamp in W plus the transient activation duration
        // then W is said to have transient activation.
        let last_activation_timestamp = self.last_activation_timestamp.get();
        current_time >= last_activation_timestamp
            && current_time < last_activation_timestamp + TRANSIENT_ACTIVATION_DURATION_MS
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#history-action-activation
    pub(crate) fn has_history_action_activation(&self) -> bool {
        // When W's has history-action activation is true, then W is said to have history-action activation.
        self.has_history_action_activation.get()
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    // https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation
    // Steps 4 and 5 of both consumptions for the windows a page hosts. The Hub runs this in every page of the tab, since
    // the navigables of top's active document span its pages.
    fn consume_user_activation_of_windows_hosted_by(vm: &Vm, page: &CppPage, consumption: UserActivationConsumption) {
        // 4. Let windows be the list of Window objects constructed by taking the active window of each item in navigables.
        // NB: Those of the navigables whose documents this page hosts.
        let navigables = page.hosted_navigables(vm);
        for window in navigables.values().iter().filter_map(CppNavigable::active_window) {
            let window = window.state();
            match consumption {
                UserActivationConsumption::Transient => {
                    // 5. For each window of windows, if window's last activation timestamp is not positive infinity, then set window's last activation timestamp to negative infinity.
                    if window.last_activation_timestamp.get() != f64::INFINITY {
                        window.last_activation_timestamp.set(f64::NEG_INFINITY);
                    }
                }
                UserActivationConsumption::HistoryAction => {
                    // 5. For each window of windows, set window's has history-action activation to false.
                    window.has_history_action_activation.set(false);
                }
            }
        }
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation
    pub(crate) fn consume_user_activation(&self, vm: &Vm) {
        // 1. If W's navigable is null, then return.
        if self.window.associated_document().navigable().is_none() {
            return;
        }

        // 2. Let top be W's navigable's top-level traversable.
        // 3. Let navigables be the inclusive descendant navigables of top's active document.
        // NB: The windows this page hosts are consumed here, and the Hub has every other page of the tab consume those it
        //     hosts.
        let page = self.window.page();
        Self::consume_user_activation_of_windows_hosted_by(vm, &page, UserActivationConsumption::Transient);
        page.client()
            .page_did_consume_user_activation(UserActivationConsumption::Transient);
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation
    pub(crate) fn consume_history_action_user_activation(&self, vm: &Vm) {
        // 1. If W's navigable is null, then return.
        if self.window.associated_document().navigable().is_none() {
            return;
        }

        // 2. Let top be W's navigable's top-level traversable.
        // 3. Let navigables be the inclusive descendant navigables of top's active document.
        // NB: The windows this page hosts are consumed here, and the Hub has every other page of the tab consume those it
        //     hosts.
        let page = self.window.page();
        Self::consume_user_activation_of_windows_hosted_by(vm, &page, UserActivationConsumption::HistoryAction);
        page.client()
            .page_did_consume_user_activation(UserActivationConsumption::HistoryAction);
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
    // Steps 5.1 to 5.4 for one of the windows.
    fn notify_about_user_activation(&self) {
        // 5.1. Set window's last activation timestamp to the current high resolution time.
        self.last_activation_timestamp
            .set(current_high_resolution_time(self.window.realm()));

        // 5.2. Set window's has history-action activation to true.
        self.has_history_action_activation.set(true);

        // 5.3. Set window's has sticky activation to true.
        self.has_sticky_activation.set(true);

        // 5.4. Notify the close watcher manager about user activation given window.
        self.close_watcher_manager.notify_about_user_activation();
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
    fn run_activation_notification_steps(vm: &Vm, document: &CppDocument, notify_page_client: NotifyPageClient) {
        // 1. Assert: document is fully active.
        // AD-HOC: The spec asserts this, but we return instead — so input reaching a document as it's being torn down
        //         can't crash.
        if !document.is_fully_active() {
            return;
        }

        // 2. Let windows be « document's relevant global object ».
        // NB: That's the window of a fully active document.
        let document_window = document.window().expect("a fully active document has a window");
        let windows = MarkedVec::new(vm);
        windows.push(document_window.clone());

        // NB: Only the windows of the navigables this page hosts are notified here, and the Hub notifies those that other
        //     pages host.
        let mut reaches_navigables_other_pages_host = false;
        let mut active_window_of_hosted_navigable = |navigable: &CppNavigable| {
            if navigable.is_local() {
                return navigable.active_window();
            }
            reaches_navigables_other_pages_host = true;
            None
        };

        // 3. Extend windows with the active window of each of document's ancestor navigables.
        for ancestor in document.ancestor_navigables(vm).values().iter() {
            if let Some(window) = active_window_of_hosted_navigable(ancestor) {
                windows.push(window);
            }
        }

        // 4. Extend windows with the active window of each of document's descendant navigables, filtered to include only
        //    those navigables whose active document's origin is same origin with document's origin.
        let origin = document.origin();
        for descendant in document.descendant_navigables(vm).values().iter() {
            if let Some(window) = active_window_of_hosted_navigable(descendant)
                && window.associated_document().origin().is_same_origin(&origin)
            {
                windows.push(window);
            }
        }

        // NB: The Hub keeps each window's sticky activation for documents in other processes. It must learn of a window's
        //     first activation even if the activation reaches no other process.
        let gives_a_window_sticky_activation = windows.values().iter().any(|window| !window.has_sticky_activation());

        // 5. For each window of windows:
        for window in windows.values().iter() {
            // 1. Set window's last activation timestamp to the current high resolution time.
            // 2. Set window's has history-action activation to true.
            // 3. Set window's has sticky activation to true.
            // 4. Notify the close watcher manager about user activation given window.
            window.state().notify_about_user_activation();
        }

        if notify_page_client == NotifyPageClient::Yes
            && (reaches_navigables_other_pages_host || gives_a_window_sticky_activation)
        {
            document_window
                .page_client()
                .page_did_notify_about_user_activation(document);
        }
    }

    pub(crate) fn give_transient_activation(&self) {
        self.last_activation_timestamp
            .set(current_high_resolution_time(self.window.realm()));
        self.has_sticky_activation.set(true);
    }

    pub(crate) fn system_clipboard_data_being_pasted(&self) -> *const c_void {
        self.system_clipboard_data_being_pasted.get()
    }

    /// Sets the data, a Vector<SystemClipboardItem> or null, and returns the previous data.
    pub(crate) fn replace_system_clipboard_data_being_pasted(&self, data: *const c_void) -> *const c_void {
        self.system_clipboard_data_being_pasted.replace(data)
    }

    pub(crate) fn has_dispatched_scroll_event(&self) -> bool {
        self.has_dispatched_scroll_event.get()
    }
}

/// The Window that the event target is.
fn window_state(this: &DomEventTarget) -> WindowRef {
    // SAFETY: The bindings run the members of a Window on a live one.
    unsafe { Window::of(window_cell(this)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_create(window: &LentCppCell<cpp_class::Window>) -> WindowRef {
    WINDOW_CLASS.allocate(window.vm(), |_| Window {
        window: CppWindow::from_lent(window),
        current_event: Cell::new(None),
        current_event_of_other_worlds: GcRefCell::new(Vec::new()),
        media_devices: Cell::new(None),
        close_watcher_manager: CloseWatcherManager::default(),
        navigation: Cell::new(None),
        last_activation_timestamp: Cell::new(f64::INFINITY),
        has_history_action_activation: Cell::new(false),
        has_sticky_activation: Cell::new(false),
        system_clipboard_data_being_pasted: Cell::new(core::ptr::null()),
        has_dispatched_scroll_event: Cell::new(false),
    })
}

/// The MediaDevices of the Window, or null if it has not been created.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_media_devices_if_created(window: WindowRef) -> *mut c_void {
    window.media_devices.get().map_or(core::ptr::null_mut(), cell_into_abi)
}

/// The close watcher manager, which the Window keeps.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_close_watcher_manager(window: WindowRef) -> *const CloseWatcherManager {
    &raw const window.close_watcher_manager
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_navigation(window: WindowRef) -> *mut c_void {
    cell_into_abi(window.navigation(Vm::of_this_thread()))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_did_dispatch_scroll_event(window: WindowRef) {
    window.has_dispatched_scroll_event.set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_sticky_activation(window: WindowRef) -> bool {
    window.has_sticky_activation()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_transient_activation(window: WindowRef) -> bool {
    window.has_transient_activation()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_history_action_activation(window: WindowRef) -> bool {
    window.has_history_action_activation()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_consume_user_activation_of_windows_hosted_by(
    page: &LentCppCell<cpp_class::Page>,
    consumption: UserActivationConsumption,
) {
    Window::consume_user_activation_of_windows_hosted_by(page.vm(), &CppPage::from_lent(page), consumption);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_consume_history_action_user_activation(window: WindowRef) {
    window.consume_history_action_user_activation(Vm::of_this_thread());
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_notify_about_user_activation(window: WindowRef) {
    window.notify_about_user_activation();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_run_activation_notification_steps(
    document: &LentCppCell<cpp_class::Document>,
    notify_page_client: NotifyPageClient,
) {
    Window::run_activation_notification_steps(document.vm(), &CppDocument::from_lent(document), notify_page_client);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_consume_user_activation(window: WindowRef) {
    window.consume_user_activation(Vm::of_this_thread());
}

type ReceiveOrigin = unsafe extern "C" fn(*mut c_void, *const FfiOrigin);

unsafe extern "C" {
    fn web_window_post_message_incumbent_settings() -> *mut c_void;
    fn web_window_post_message_settings_origin(settings: *mut c_void, context: *mut c_void, receive: ReceiveOrigin);
    fn web_window_post_message_source(settings: *mut c_void) -> *mut c_void;
    fn web_window_post_message_parse_target_origin(target: usize, context: *mut c_void, receive: ReceiveOrigin);
    fn web_window_post_message_settings_object(window: *mut c_void) -> *mut c_void;
    fn web_window_post_message_document_origin(window: *mut c_void, context: *mut c_void, receive: ReceiveOrigin);
    fn web_window_post_message_send_remote(
        target: *mut c_void,
        settings: *mut c_void,
        record: *mut c_void,
        target_origin: *const FfiOrigin,
        source: *mut c_void,
    );
}

#[derive(Trace)]
pub(crate) struct PostedMessage {
    pub(crate) target_window: CppCell,
    pub(crate) serialize_with_transfer_result: TransferRecordRef,
    #[gc(untraced)]
    pub(crate) target_origin: Option<Origin>,
    #[gc(untraced)]
    pub(crate) origin: Origin,
    pub(crate) source: Option<CppCell>,
}

static POSTED_MESSAGE_CLASS: EmbedderClass<PostedMessage> = EmbedderClass::new("WindowPostedMessage");

impl EmbedderValue for PostedMessage {
    const CLASS: &'static EmbedderClass<Self> = &POSTED_MESSAGE_CLASS;
}

unsafe extern "C" fn receive_origin(context: *mut c_void, origin: *const FfiOrigin) {
    // SAFETY: Each caller lends its result slot, and C++ lends a valid origin for the call.
    unsafe { *context.cast::<Option<Origin>>() = Some((*origin).to_origin()) };
}

fn origin_of(cell: &CppCell, query: unsafe extern "C" fn(*mut c_void, *mut c_void, ReceiveOrigin)) -> Origin {
    let mut origin = None;
    // SAFETY: The cell is live, and the callback writes to the result slot while it is lent.
    unsafe { query(cell.as_ptr(), (&raw mut origin).cast(), receive_origin) };
    origin.expect("C++ lends the origin")
}

fn realm_of(window: &CppCell) -> Gc<Realm> {
    // SAFETY: The window is live, and C++ returns its live relevant settings object, whose realm is the principal realm
    //         of the window.
    unsafe { CppEnvironmentSettingsObject::from_raw(web_window_post_message_settings_object(window.as_ptr())) }.realm()
}

// https://html.spec.whatwg.org/multipage/web-messaging.html#window-post-message-steps
pub(crate) fn window_post_message_steps(
    cx: &BrandedCallContext<'_>,
    target_window: CppCell,
    remote: bool,
    message: Value,
    target_origin: &Utf16String,
    transfer: &[impl TransferListEntry],
) -> WebIdlResult<()> {
    // 1. Let targetRealm be targetWindow's realm.
    // NB: Taken from targetWindow when the queued task delivers the message.

    // 2. Let incumbentSettings be the incumbent settings object.
    // SAFETY: C++ returns the live incumbent settings object.
    let incumbent_settings = unsafe { CppCell::from_raw(web_window_post_message_incumbent_settings()) };

    // 3. Let targetOrigin be options["targetOrigin"].
    let target_origin_units = target_origin.to_utf16();
    let target_origin = if target_origin_units.as_ref() == [u16::from(b'/')] {
        // 4. If targetOrigin is a single U+002F SOLIDUS character (/), then set targetOrigin to incumbentSettings's origin.
        Some(origin_of(&incumbent_settings, web_window_post_message_settings_origin))
    }
    // 5. Otherwise, if targetOrigin is not a single U+002A ASTERISK character (*):
    else if target_origin_units.as_ref() != [u16::from(b'*')] {
        // 1. Let parsedURL be the result of running the URL parser on targetOrigin.
        let mut parsed_url_origin = None;
        // SAFETY: The string and the result slot are lent for the call.
        unsafe {
            web_window_post_message_parse_target_origin(
                target_origin.raw_identity(),
                (&raw mut parsed_url_origin).cast(),
                receive_origin,
            );
        }

        // 2. If parsedURL is failure, then throw a "SyntaxError" DOMException.
        let Some(parsed_url_origin) = parsed_url_origin else {
            return Err(Exception::Dom(
                "SyntaxError",
                Utf16String::from_utf8(&format!(
                    "Invalid URL for targetOrigin: '{}'",
                    String::from_utf16_lossy(&target_origin_units)
                )),
            ));
        };

        // 3. Set targetOrigin to parsedURL's origin.
        Some(parsed_url_origin)
    } else {
        None
    };

    // 6. Let transfer be options["transfer"].
    // 7. Let serializeWithTransferResult be StructuredSerializeWithTransfer(message, transfer). Rethrow any exceptions.
    let serialize_with_transfer_result = structured_serialize_with_transfer(cx, message, transfer)?;

    // NB: The task queued by step 8 reads incumbentSettings in its steps 2 and 3. Snapshot those values here.
    // 8.3. Let source be the WindowProxy object corresponding to incumbentSettings's global object (a Window object).
    // SAFETY: The settings object is live, and C++ returns its live WindowProxy.
    let source = unsafe { CppCell::from_raw(web_window_post_message_source(incumbent_settings.as_ptr())) };

    // 8. Queue a global task on the posted message task source given targetWindow to run the following steps:
    if remote {
        // NB: targetWindow lives in the process hosting this navigable's document, so the task is a request to the UI
        //     process, which forwards it there. That process represents the source's navigable, which names the source.
        //     A source whose [[Window]] has no navigable is null there.
        let serialize_with_transfer_result = TransferRecord::into_cpp(serialize_with_transfer_result, cx.vm());
        let send = |target_origin| {
            // SAFETY: Every cell and origin is live, and the call takes over the record's contents.
            unsafe {
                web_window_post_message_send_remote(
                    target_window.as_ptr(),
                    incumbent_settings.as_ptr(),
                    serialize_with_transfer_result.record().as_raw(),
                    target_origin,
                    source.as_ptr(),
                );
            }
        };
        match &target_origin {
            Some(target_origin) => FfiOrigin::with_origin(target_origin, |target_origin| send(target_origin)),
            None => send(core::ptr::null()),
        }
        return Ok(());
    }

    // 8.2. Let origin be incumbentSettings's origin.
    // NB: The Hub determines the origin of a message to a remote window.
    let origin = origin_of(&incumbent_settings, web_window_post_message_settings_origin);

    queue_posted_message(
        cx.vm(),
        PostedMessage {
            target_window,
            serialize_with_transfer_result,
            target_origin,
            origin,
            source: Some(source),
        },
    );
    Ok(())
}

pub(crate) fn queue_posted_message(vm: &Vm, posted_message: PostedMessage) {
    let posted_message = POSTED_MESSAGE_CLASS.allocate(vm, |_| posted_message);
    queue_a_global_task(
        vm,
        realm_of(&posted_message.target_window).global_object(),
        TaskSource::PostedMessage,
        posted_message,
        posted_message_task_steps,
    );
}

fn posted_message_task_steps(vm: &Vm, posted_message: Gc<EmbedderCell<PostedMessage>>) {
    let serialize_with_transfer_result = posted_message.serialize_with_transfer_result;

    // 1. Let targetRealm be targetWindow's realm.
    let target_realm = realm_of(&posted_message.target_window);

    // 1. If the targetOrigin argument is not a single literal U+002A ASTERISK character (*) and targetWindow's
    //    associated Document's origin is not same origin with targetOrigin, then return.
    // NB: Due to step 4 and 5 above, the only time it's not '*' is if target_origin contains an Origin.
    if let Some(target_origin) = &posted_message.target_origin
        && !origin_of(&posted_message.target_window, web_window_post_message_document_origin)
            .is_same_origin(target_origin)
    {
        TransferRecord::discard(serialize_with_transfer_result);
        return;
    }

    // 2. Let origin be incumbentSettings's origin.
    // 3. Let source be the WindowProxy object corresponding to incumbentSettings's global object (a Window object).
    // NB: Both were snapshotted before the task was queued.
    let origin = &posted_message.origin;
    let source = posted_message.source.as_ref().map(|source| {
        // SAFETY: The source is a live WindowProxy.
        MessageEventSource::WindowProxy(
            unsafe { window_proxy_object(source.as_ptr()) }.expect("the source is not null"),
        )
    });

    // 4. Let deserializeRecord be StructuredDeserializeWithTransfer(serializeWithTransferResult, targetRealm).
    // NB: The execution context must not stay on the stack while the event is dispatched, so that a microtask
    //     checkpoint can be performed after each listener.
    with_call_context(vm, target_realm, |cx| {
        let deserialize_record = with_temporary_execution_context_and_callbacks(target_realm, || {
            structured_deserialize_with_transfer(cx, serialize_with_transfer_result)
        });
        TransferRecord::discard(serialize_with_transfer_result);

        // SAFETY: The target is a live Window, which is an EventTarget.
        let target_window = unsafe { CppEventTarget::from_raw(posted_message.target_window.as_ptr()) };

        //    If this throws an exception, catch it, fire an event named messageerror at targetWindow, using MessageEvent,
        //    with its origin initialized to origin and the source attribute initialized to source, and then return.
        let Ok(deserialize_record) = deserialize_record else {
            let mut event_init = MessageEventInit::new(vm);
            event_init.source = source;
            let event = MessageEvent::create(
                vm,
                target_realm,
                &Utf16String::from_utf8("messageerror"),
                event_init,
                Some(origin.clone()),
            );
            target_window.dispatch_event(event);
            return;
        };

        // 5. Let messageClone be deserializeRecord.[[Deserialized]].
        let message_clone = deserialize_record.deserialized;

        // 6. Let newPorts be a new frozen array consisting of all MessagePort objects in deserializeRecord.[[TransferredValues]],
        //    if any, maintaining their relative order.
        // FIXME: Use a FrozenArray
        let new_ports = MarkedVec::new(vm);
        for &value in deserialize_record.transferred_values.values().iter() {
            if is_host_instance_of(&value, MessagePort::wrapper_class()) {
                new_ports.push(implementation_of::<MessagePort>(value));
            }
        }

        // 7. Fire an event named message at targetWindow, using MessageEvent, with its origin initialized to origin,
        //    the source attribute initialized to source, the data attribute initialized to messageClone, and the ports
        //    attribute initialized to newPorts.
        let mut event_init = MessageEventInit::new(vm);
        event_init.data = message_clone.into();
        event_init.source = source;
        event_init.ports = new_ports;
        let event = MessageEvent::create(
            vm,
            target_realm,
            &Utf16String::from_utf8("message"),
            event_init,
            Some(origin.clone()),
        );
        target_window.dispatch_event(event);
    });
}

/// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-plugin-names
pub(crate) const PDF_VIEWER_PLUGIN_NAMES: [&str; 5] = [
    "PDF Viewer",
    "Chrome PDF Viewer",
    "Chromium PDF Viewer",
    "Microsoft Edge PDF Viewer",
    "WebKit built-in PDF",
];

/// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-mime-types
pub(crate) const PDF_VIEWER_MIME_TYPES: [&str; 2] = ["application/pdf", "text/pdf"];

/// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-plugin-objects
pub(crate) fn with_pdf_viewer_plugin_objects<R>(
    vm: &Vm,
    window: &CppWindow,
    steps: impl FnOnce(&[Ref<Plugin>]) -> R,
) -> R {
    // Each Window object has a PDF viewer plugin objects list. If the user agent's PDF viewer supported is false, then
    // it is the empty list.
    if !window.pdf_viewer_supported() {
        return steps(&[]);
    }

    // Otherwise, it is a list containing five Plugin objects, whose names are, respectively:
    // 0. "PDF Viewer"
    // 1. "Chrome PDF Viewer"
    // 2. "Chromium PDF Viewer"
    // 3. "Microsoft Edge PDF Viewer"
    // 4. "WebKit built-in PDF"
    // The values of the above list form the PDF viewer plugin names list.
    let data = realm_data(vm, window.realm());
    if data.pdf_viewer_plugin_objects.borrow().is_empty() {
        let mut plugins = data.pdf_viewer_plugin_objects.borrow_mut(vm);
        for name in PDF_VIEWER_PLUGIN_NAMES {
            plugins.push(Plugin::create(vm, window.clone(), Utf16String::from_utf8(name)));
        }
    }
    steps(&data.pdf_viewer_plugin_objects.borrow())
}

/// https://html.spec.whatwg.org/multipage/system-state.html#pdf-viewer-mime-type-objects
pub(crate) fn with_pdf_viewer_mime_type_objects<R>(
    vm: &Vm,
    window: &CppWindow,
    steps: impl FnOnce(&[Ref<MimeType>]) -> R,
) -> R {
    // Each Window object has a PDF viewer mime type objects list. If the user agent's PDF viewer supported is false,
    // then it is the empty list.
    if !window.pdf_viewer_supported() {
        return steps(&[]);
    }

    // Otherwise, it is a list containing two MimeType objects, whose types are, respectively:
    // 0. "application/pdf"
    // 1. "text/pdf"
    // The values of the above list form the PDF viewer mime types list.
    let data = realm_data(vm, window.realm());
    if data.pdf_viewer_mime_type_objects.borrow().is_empty() {
        let mut mime_types = data.pdf_viewer_mime_type_objects.borrow_mut(vm);
        for r#type in PDF_VIEWER_MIME_TYPES {
            mime_types.push(MimeType::create(vm, window.clone(), Utf16String::from_utf8(r#type)));
        }
    }
    steps(&data.pdf_viewer_mime_type_objects.borrow())
}

/// The Window that a binding runs on, as LibWeb's exports for the bindings take it: the start of its cell.
#[inline(always)]
fn window_cell(this: &DomEventTarget) -> *mut c_void {
    core::ptr::from_ref(this.cell()).cast_mut().cast()
}

/// The layout and viewport metrics of a Window that web_html_window_metric() reads.
#[derive(Clone, Copy)]
#[repr(u8)]
enum WindowMetric {
    InnerWidth = 0,
    InnerHeight = 1,
    ScrollX = 2,
    ScrollY = 3,
    ScreenX = 4,
    ScreenY = 5,
    OuterWidth = 6,
    OuterHeight = 7,
    DevicePixelRatio = 8,
}

unsafe extern "C" {
    fn web_html_window_metric(window: *mut c_void, metric: WindowMetric) -> f64;
}

#[inline(always)]
fn metric(this: &DomEventTarget, metric: WindowMetric) -> f64 {
    // SAFETY: The Window is live.
    unsafe { web_html_window_metric(window_cell(this), metric) }
}

/// https://drafts.csswg.org/cssom-view/#dom-window-devicepixelratio
pub(crate) fn device_pixel_ratio_of(window: &CppWindow) -> f64 {
    // SAFETY: The Window is live.
    unsafe { web_html_window_metric(window.as_ptr(), WindowMetric::DevicePixelRatio) }
}

/// The scrollX and the scrollY of the window.
pub(crate) fn scroll_offset_of(window: &CppWindow) -> (f64, f64) {
    // SAFETY: The Window is live.
    let metric = |metric| unsafe { web_html_window_metric(window.as_ptr(), metric) };
    (metric(WindowMetric::ScrollX), metric(WindowMetric::ScrollY))
}

#[inline(always)]
fn integer_metric(this: &DomEventTarget, which: WindowMetric) -> WebIdlResult<i32> {
    // NB: LibWeb answers an integer metric as a double that holds it exactly.
    Ok(metric(this, which) as i32)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-innerwidth
pub(crate) fn inner_width(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::InnerWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-innerheight
pub(crate) fn inner_height(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::InnerHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrollx
pub(crate) fn scroll_x(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(metric(this, WindowMetric::ScrollX))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrolly
pub(crate) fn scroll_y(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(metric(this, WindowMetric::ScrollY))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-screenx
pub(crate) fn screen_x(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::ScreenX)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-screeny
pub(crate) fn screen_y(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::ScreenY)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-outerwidth
pub(crate) fn outer_width(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::OuterWidth)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-outerheight
pub(crate) fn outer_height(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    integer_metric(this, WindowMetric::OuterHeight)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-devicepixelratio
pub(crate) fn device_pixel_ratio(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(metric(this, WindowMetric::DevicePixelRatio))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-moveto
pub(crate) fn move_to(_: &DomEventTarget, _: &BrandedCallContext<'_>, _x: i32, _y: i32) -> WebIdlResult<()> {
    // 1. Optionally, return.
    // NB: For now, the other steps are unimplemented because we always return in step 1.
    // FIXME: Implement these for popup windows?
    // 2. Let target be this's relevant global object's browsing context.
    // 3. If target is not an auxiliary browsing context that was created by a script (as opposed to by an action of the user), then return.
    // 4. Optionally, clamp x and y in a user-agent-defined manner so that the window does not move outside the available space.
    // 5. Move target’s window such that the window’s top left corner is at coordinates (x, y) relative to the top left corner of the output device, measured in CSS pixels of target. The positive axes are rightward and downward.
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-moveby
pub(crate) fn move_by(_: &DomEventTarget, _: &BrandedCallContext<'_>, _x: i32, _y: i32) -> WebIdlResult<()> {
    // 1. Optionally, return.
    // NB: For now, the other steps are unimplemented because we always return in step 1.
    // FIXME: Implement these for popup windows?
    // 2. Let target be this's relevant global object's browsing context.
    // 3. If target is not an auxiliary browsing context that was created by a script (as opposed to by an action of the user), then return.
    // 4. Optionally, clamp x and y in a user-agent-defined manner so that the window does not move outside the available space.
    // 5. Move target’s window x CSS pixels of target rightward and y CSS pixels of target downward.
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-resizeto
pub(crate) fn resize_to(_: &DomEventTarget, _: &BrandedCallContext<'_>, _width: i32, _height: i32) -> WebIdlResult<()> {
    // 1. Optionally, return.
    // NB: For now, the other steps are unimplemented because we always return in step 1.
    // FIXME: Implement these for popup windows?
    // 2. Let target be this's relevant global object's browsing context.
    // 3. If target is not an auxiliary browsing context that was created by a script (as opposed to by an action of the user), then return.
    // 4. Optionally, clamp width and height in a user-agent-defined manner so that the window does not get too small or bigger than the available space.
    // 5. Resize target’s window by moving its right and bottom edges such that the distance between the left and right edges of the viewport are width CSS pixels of target and the distance between the top and bottom edges of the viewport are height CSS pixels of target.
    // 6. Optionally, move target’s window in a user-agent-defined manner so that it does not grow outside the available space.
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-resizeby
pub(crate) fn resize_by(_: &DomEventTarget, _: &BrandedCallContext<'_>, _x: i32, _y: i32) -> WebIdlResult<()> {
    // 1. Optionally, return.
    // NB: For now, the other steps are unimplemented because we always return in step 1.
    // FIXME: Implement these for popup windows?
    // 2. Let target be this's relevant global object's browsing context.
    // 3. If target is not an auxiliary browsing context that was created by a script (as opposed to by an action of the user), then return.
    // 4. Optionally, clamp x and y in a user-agent-defined manner so that the window does not get too small or bigger than the available space.
    // 5. Resize target’s window by moving its right edge x CSS pixels of target rightward and its bottom edge y CSS pixels of target downward.
    // 6. Optionally, move target’s window in a user-agent-defined manner so that it does not grow outside the available space.
    Ok(())
}

pub(crate) use crate::html::create_image_bitmap::{create_image_bitmap, create_image_bitmap_with_source_rectangle};
pub(crate) use crate::html::window_or_worker_global_scope::{
    atob, btoa, caches, cancel_animation_frame, clear_interval, clear_timeout, cross_origin_isolated, crypto, fetch,
    indexed_db, is_secure_context, origin, performance, queue_microtask, report_error, request_animation_frame,
    set_interval, set_timeout, structured_clone_member as structured_clone, trusted_types_member as trusted_types,
};

unsafe extern "C" {
    fn web_html_window_name(window: *mut c_void) -> usize;
    fn web_html_window_set_name(window: *mut c_void, name: usize);
    fn web_html_window_stop(window: *mut c_void);
    fn web_html_window_print(window: *mut c_void);
    fn web_html_window_origin_agent_cluster(window: *mut c_void) -> bool;
    fn web_html_window_associated_document_is_sandboxed_from_modals(window: *mut c_void) -> bool;
    fn web_html_event_loop_termination_nesting_level() -> usize;
    fn web_html_window_page_did_request_alert(window: *mut c_void, message: usize);
    fn web_html_window_page_did_request_confirm(window: *mut c_void, message: usize) -> bool;
    fn web_html_window_page_did_request_prompt(
        window: *mut c_void,
        message: usize,
        default: usize,
        result: *mut usize,
    ) -> bool;
    fn web_html_window_open(
        exception: *mut HookException,
        window: *mut c_void,
        url: usize,
        target: usize,
        features: usize,
        result: *mut *mut c_void,
    ) -> bool;
    fn web_html_window_get_selection(window: *mut c_void) -> *mut c_void;
    fn web_html_window_custom_elements(window: *mut c_void) -> *mut c_void;
}

macro_rules! object_attributes {
    ($($(#[$documentation:meta])* $name:ident => $object:ident,)*) => {
        $(
            $(#[$documentation])*
            pub(crate) fn $name(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
                global_scope_object(this, cx, GlobalScopeObject::$object)
            }
        )*
    };
}

object_attributes! {
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history
    history => History,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-frameelement
    frame_element => FrameElement,
    /// https://html.spec.whatwg.org/multipage/webstorage.html#dom-localstorage
    local_storage => LocalStorage,
    /// https://html.spec.whatwg.org/multipage/webstorage.html#dom-sessionstorage
    session_storage => SessionStorage,
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigation
pub(crate) fn navigation(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    Ok(Value::from_object(wrap(cx, window_state(this).navigation(cx.vm()))))
}

/// https://dom.spec.whatwg.org/#dom-window-event
pub(crate) fn event(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The event getter steps are to return this’s current event.
    let current_event = window_state(this).current_event(wrapper_world_of(cx.vm(), cx.realm()));
    Ok(current_event.map_or(Value::UNDEFINED, |event| Value::from_object(event.wrap(cx))))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-visualviewport
pub(crate) fn visual_viewport(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // If the associated document is fully active, the visualViewport attribute must return
    // the VisualViewport object associated with the Window object’s associated document.
    // Otherwise, it must return null.
    // SAFETY: The Window is live.
    let document = unsafe { CppWindow::from_raw(window_cell(this)) }.associated_document();
    if !document.is_fully_active() {
        return Ok(Value::NULL);
    }
    let visual_viewport = VisualViewport::of_document(cx.vm(), cx, &document);
    Ok(Value::from_object(wrap(cx, visual_viewport)))
}

/// https://cookiestore.spec.whatwg.org/#dom-window-cookiestore
pub(crate) fn cookie_store(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The cookieStore getter steps are to return this’s associated CookieStore.
    wrapped_global_scope_object(this, cx, |objects| &objects.cookie_store, CookieStore::create)
}

macro_rules! bar_prop_attributes {
    ($($(#[$documentation:meta])* $name:ident,)*) => {
        $(
            $(#[$documentation])*
            pub(crate) fn $name(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
                // SAFETY: The Window is live.
                let window = unsafe { CppWindow::from_raw(window_cell(this)) };
                wrapped_global_scope_object(this, cx, |objects| &objects.$name, |vm, _| BarProp::create(vm, window))
            }
        )*
    };
}

bar_prop_attributes! {
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-locationbar
    locationbar,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-menubar
    menubar,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-personalbar
    personalbar,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-scrollbars
    scrollbars,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-statusbar
    statusbar,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-toolbar
    toolbar,
}

/// https://drafts.csswg.org/cssom-view/#dom-window-screen
pub(crate) fn screen(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // SAFETY: The Window is live.
    let window = unsafe { CppCell::from_raw(window_cell(this)) };
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.screen,
        |vm, realm| Screen::create(vm, realm, window),
    )
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-external
pub(crate) fn external(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(this, cx, |objects| &objects.external, |vm, _| External::create(vm))
}

/// https://wicg.github.io/speech-api/#dom-window-speechsynthesis
pub(crate) fn speech_synthesis(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    wrapped_global_scope_object(
        this,
        cx,
        |objects| &objects.speech_synthesis,
        |vm, _| SpeechSynthesis::create(vm),
    )
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-window-customelements
pub(crate) fn custom_elements(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<CustomElementRegistry>>> {
    // AD-HOC: Script of a wrapper world other than the main one gets null, as at least one other browser does. Custom
    //         elements are those of the main world, whose constructors and registry state no other world shares.
    if !wrapper_world_of(cx.vm(), cx.realm()).is_main_world() {
        return Ok(None);
    }

    // SAFETY: The Window is live, and its associated Document keeps its custom element registry.
    let registry = unsafe { web_html_window_custom_elements(window_cell(this)) };
    // SAFETY: LibWeb returns the cell of a live CustomElementRegistry.
    Ok(Some(unsafe { cell_from_abi(registry) }))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The Window is live, and LibWeb returns an owned string.
    Ok(unsafe { Utf16String::from_raw_owned(web_html_window_name(window_cell(this))) })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-name
pub(crate) fn set_name(this: &DomEventTarget, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: The Window is live, and the name is lent for the call.
    unsafe { web_html_window_set_name(window_cell(this), value.raw_identity()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-status
pub(crate) fn status(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // the status attribute on the Window object must, on getting, return the last string it was set to
    Ok(objects_of_global_scope(this, cx.vm()).status.borrow().clone())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-status
pub(crate) fn set_status(this: &DomEventTarget, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // on setting, must set itself to the new value.
    *objects_of_global_scope(this, cx.vm()).status.borrow_mut() = value;
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/browsers.html#dom-originagentcluster
pub(crate) fn origin_agent_cluster(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    // SAFETY: The Window is live.
    Ok(unsafe { web_html_window_origin_agent_cluster(window_cell(this)) })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-stop
pub(crate) fn stop(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The Window is live.
    unsafe { web_html_window_stop(window_cell(this)) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-open
pub(crate) fn open(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    url: UsvString,
    target: Utf16String,
    features: Utf16String,
) -> WebIdlResult<Option<CppInterface>> {
    let mut exception = HookException::new();
    let mut window_proxy = core::ptr::null_mut();
    // SAFETY: The slot holds no exception, the Window is live, and the strings are lent for the call.
    let completed = unsafe {
        web_html_window_open(
            &raw mut exception,
            window_cell(this),
            url.as_utf16_string().raw_identity(),
            target.raw_identity(),
            features.raw_identity(),
            &raw mut window_proxy,
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    // SAFETY: LibWeb wrote null or a live WindowProxy where the call completed normally.
    Ok(unsafe { window_proxy_in_realm(cx, window_proxy) })
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-alert
pub(crate) fn alert(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    alert_with_message(this, cx, Utf16String::from_ascii(b""))
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#cannot-show-simple-dialogs
fn cannot_show_simple_dialogs(this: &DomEventTarget) -> bool {
    // 1. If the active sandboxing flag set of window's associated Document has the sandboxed modals flag set, then
    //    return true.
    // SAFETY: The Window is live.
    if unsafe { web_html_window_associated_document_is_sandboxed_from_modals(window_cell(this)) } {
        return true;
    }

    // 2. If window's relevant agent's event loop's termination nesting level is nonzero, then optionally return true.
    // SAFETY: A Window runs on the main thread, whose event loop is live.
    if unsafe { web_html_event_loop_termination_nesting_level() } != 0 {
        return true;
    }

    // 3. Optionally, return true.
    // 4. Return false.
    false
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-alert
pub(crate) fn alert_with_message(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    message: Utf16String,
) -> WebIdlResult<()> {
    // https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#simple-dialogs
    // Note: This method is defined using two overloads, instead of using an optional argument,
    //       for historical reasons. The practical impact of this is that alert(undefined) is
    //       treated as alert("undefined"), but alert() is treated as alert("").

    // 1. If we cannot show simple dialogs for this, then return.
    if cannot_show_simple_dialogs(this) {
        return Ok(());
    }

    // FIXME: Make the remaining steps fully spec compliant.
    // SAFETY: The Window is live, and the message is lent for the call.
    unsafe { web_html_window_page_did_request_alert(window_cell(this), message.raw_identity()) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-confirm
pub(crate) fn confirm(this: &DomEventTarget, _: &BrandedCallContext<'_>, message: Utf16String) -> WebIdlResult<bool> {
    // 1. If we cannot show simple dialogs for this, then return false.
    if cannot_show_simple_dialogs(this) {
        return Ok(false);
    }

    // FIXME: Make the remaining steps fully spec compliant.
    // SAFETY: The Window is live, and the message is lent for the call.
    Ok(unsafe { web_html_window_page_did_request_confirm(window_cell(this), message.raw_identity()) })
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-prompt
pub(crate) fn prompt(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    message: Utf16String,
    default: Utf16String,
) -> WebIdlResult<Option<Utf16String>> {
    // 1. If we cannot show simple dialogs for this, then return null.
    if cannot_show_simple_dialogs(this) {
        return Ok(None);
    }

    // FIXME: Make the remaining steps fully spec compliant.
    let mut result = 0;
    // SAFETY: The Window is live, and the strings are lent for the call.
    let answered = unsafe {
        web_html_window_page_did_request_prompt(
            window_cell(this),
            message.raw_identity(),
            default.raw_identity(),
            &raw mut result,
        )
    };
    // SAFETY: LibWeb writes an owned string where the prompt was answered.
    Ok(answered.then(|| unsafe { Utf16String::from_raw_owned(result) }))
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#dom-print
pub(crate) fn print(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The Window is live.
    unsafe { web_html_window_print(window_cell(this)) };
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-matchmedia
pub(crate) fn match_media(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    query: Utf16String,
) -> WebIdlResult<Ref<MediaQueryList>> {
    // 1. Let parsed media query list be the result of parsing query.
    let parsed_media_query_list = NativeMediaList::parse(query.as_units()).queries();

    // 2. Return a new MediaQueryList object, with this's associated Document as the document, with parsed media query list as its associated media query list.
    // SAFETY: The Window is live.
    let document = unsafe { CppWindow::from_raw(window_cell(this)) }.associated_document();
    Ok(MediaQueryList::create(cx.vm(), document, parsed_media_query_list))
}

/// https://w3c.github.io/selection-api/#dom-window-getselection
pub(crate) fn get_selection(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<Selection>>> {
    // SAFETY: The Window is live.
    let selection = unsafe { web_html_window_get_selection(window_cell(this)) };
    // SAFETY: LibWeb returns null or the cell of a live Selection.
    Ok((!selection.is_null()).then(|| unsafe { cell_from_abi(selection) }))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scroll
pub(crate) fn scroll(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
    options: ScrollToOptions,
) -> WebIdlResult<()> {
    let behavior = options.parent.behavior.into();
    window_scroll::scroll(
        window_cell(this),
        options.left,
        options.top,
        behavior,
        Some(promise),
        None,
    );
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scroll
pub(crate) fn scroll_coordinates(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
    x: f64,
    y: f64,
) -> WebIdlResult<()> {
    window_scroll::scroll(
        window_cell(this),
        Some(x),
        Some(y),
        ScrollBehavior::Auto,
        Some(promise),
        None,
    );
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrollby
pub(crate) fn scroll_by(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
    options: ScrollToOptions,
) -> WebIdlResult<()> {
    let behavior = options.parent.behavior.into();
    window_scroll::scroll_by(window_cell(this), options.left, options.top, behavior, Some(promise));
    Ok(())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrollby
pub(crate) fn scroll_by_coordinates(
    this: &DomEventTarget,
    _: &BrandedCallContext<'_>,
    promise: StoredPromise,
    x: f64,
    y: f64,
) -> WebIdlResult<()> {
    window_scroll::scroll_by(window_cell(this), Some(x), Some(y), ScrollBehavior::Auto, Some(promise));
    Ok(())
}

/// https://w3c.github.io/requestidlecallback/#dom-window-requestidlecallback
pub(crate) fn request_idle_callback(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    callback: CallbackFunction,
    options: IdleRequestOptions,
) -> WebIdlResult<u32> {
    // SAFETY: The Window is live.
    let window = unsafe { CppWindow::from_raw(window_cell(this)) };
    Ok(idle_callbacks::request_idle_callback(
        cx.vm(),
        &window,
        callback,
        options.timeout,
    ))
}

/// https://w3c.github.io/requestidlecallback/#dom-window-cancelidlecallback
pub(crate) fn cancel_idle_callback(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    handle: u32,
) -> WebIdlResult<()> {
    // SAFETY: The Window is live.
    let window = unsafe { CppWindow::from_raw(window_cell(this)) };
    idle_callbacks::cancel_idle_callback(cx.vm(), &window, handle);
    Ok(())
}

/// AD-HOC: Window.find(), which other browsers implement.
pub(crate) fn find(this: &DomEventTarget, _: &BrandedCallContext<'_>, string: Utf16String) -> WebIdlResult<bool> {
    // SAFETY: The Window is live, and its attributes and operations run on the main thread.
    let (document, cx) = unsafe {
        (
            CppWindow::from_raw(window_cell(this)).associated_document(),
            OnMainThreadByContract::new(),
        )
    };
    Ok(find_in_page::window_find(cx, document.cell(), &string.to_utf16()))
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-window-captureevents
pub(crate) fn capture_events(_: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-window-releaseevents
pub(crate) fn release_events(_: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Do nothing.
    Ok(())
}

/// The dictionary WindowPostMessageOptions of HTML/Window.idl, whose members the bindings convert.
pub(crate) struct WindowPostMessageOptions<'vm> {
    pub(crate) parent: StructuredSerializeOptions<'vm>,
    pub(crate) target_origin: UsvString,
}

/// The values of a Window, or of the RemoteWindow that stands for one, that cross-origin access allows.
#[derive(Clone, Copy)]
#[repr(u8)]
enum WindowCrossOriginValue {
    Window = 0,
    Self_ = 1,
    Closed = 2,
    Frames = 3,
    Length = 4,
    Top = 5,
    Opener = 6,
    Parent = 7,
}

/// The steps of a Window, or of the RemoteWindow that stands for one, that web_html_window_cross_origin_steps() runs,
/// which cross-origin access allows.
#[derive(Clone, Copy)]
#[repr(u8)]
enum WindowCrossOriginSteps {
    Close = 0,
    Focus = 1,
    Blur = 2,
}

unsafe extern "C" {
    fn web_html_window_cross_origin_window_proxy(
        window: *mut c_void,
        remote_window: *mut c_void,
        which: WindowCrossOriginValue,
    ) -> *mut c_void;
    fn web_html_remote_window_location(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_window_cross_origin_number(
        window: *mut c_void,
        remote_window: *mut c_void,
        which: WindowCrossOriginValue,
    ) -> u32;
    fn web_html_window_cross_origin_steps(
        window: *mut c_void,
        remote_window: *mut c_void,
        which: WindowCrossOriginSteps,
    );
    fn web_html_remote_window_navigable(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_window_set_opener_browsing_context_to_null(window: *mut c_void);
}

/// The value of the Window or the RemoteWindow, in the realm of the call context.
fn cross_origin_value(
    this: &WindowOrRemoteWindow,
    cx: &BrandedCallContext<'_>,
    which: WindowCrossOriginValue,
) -> WebIdlResult<Value> {
    let (window, remote_window) = this.to_abi();
    match which {
        WindowCrossOriginValue::Closed | WindowCrossOriginValue::Length => {
            // SAFETY: The Window or the RemoteWindow is live.
            let number = unsafe { web_html_window_cross_origin_number(window, remote_window, which) };
            if matches!(which, WindowCrossOriginValue::Closed) {
                return Ok(Value::from_bool(number != 0));
            }
            Ok(Value::from_f64(f64::from(number)))
        }
        _ => {
            // SAFETY: The Window or the RemoteWindow is live, and LibWeb returns null or a live WindowProxy.
            let window_proxy = unsafe { web_html_window_cross_origin_window_proxy(window, remote_window, which) };
            // NB: Scripts see the object of the WindowProxy of its browsing context in the wrapper world of the realm
            //     of the call, but the opener is the object of the WindowProxy itself.
            // SAFETY: As above.
            let window_proxy = unsafe {
                if matches!(which, WindowCrossOriginValue::Opener) {
                    window_proxy_object(window_proxy)
                } else {
                    window_proxy_in_realm(cx, window_proxy)
                }
            };
            Ok(window_proxy.map_or(Value::NULL, |window_proxy| Value::from_object(window_proxy.wrapper())))
        }
    }
}

fn cross_origin_steps(this: &WindowOrRemoteWindow, which: WindowCrossOriginSteps) -> WebIdlResult<()> {
    let (window, remote_window) = this.to_abi();
    // SAFETY: The Window or the RemoteWindow is live.
    unsafe { web_html_window_cross_origin_steps(window, remote_window, which) };
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window
pub(crate) fn window(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Window)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-self
pub(crate) fn self_(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Self_)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-document-2
pub(crate) fn document(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::Document)
}

/// https://html.spec.whatwg.org/multipage/system-state.html#dom-navigator
pub(crate) fn navigator(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Navigator>> {
    // The navigator and clientInformation getter steps are to return this's associated Navigator.
    // SAFETY: The Window is live.
    let window = unsafe { CppWindow::from_raw(window_cell(this)) };
    Ok(Navigator::of_window(cx.vm(), &window))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-location
pub(crate) fn location(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Location>> {
    // The Window object's location getter steps are to return this's Location object.
    Ok(match this {
        // SAFETY: The Window is live.
        WindowOrRemoteWindow::Window(window) => {
            Location::of_window(cx.vm(), unsafe { CppWindow::from_raw(window_cell(window)) })
        }
        // SAFETY: The RemoteWindow is live, and LibWeb returns the live cell of its Location.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            cell_from_abi(web_html_remote_window_location(remote_window.as_ptr()))
        },
    })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-close
pub(crate) fn close(this: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    cross_origin_steps(this, WindowCrossOriginSteps::Close)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-closed
pub(crate) fn closed(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Closed)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-window-focus
pub(crate) fn focus(this: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    cross_origin_steps(this, WindowCrossOriginSteps::Focus)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-window-blur
pub(crate) fn blur(this: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    cross_origin_steps(this, WindowCrossOriginSteps::Blur)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-frames
pub(crate) fn frames(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Frames)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-length
pub(crate) fn length(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Length)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-top
pub(crate) fn top(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Top)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-opener
pub(crate) fn opener<'w>(
    this: &WindowOrRemoteWindow,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    // NB: The opener is the object of the WindowProxy itself, which script of another world than the main one sees as
    //     the WindowProxy of its own world for the same browsing context.
    Ok(cross_origin_value(this, cx, WindowCrossOriginValue::Opener)?.to_world_value(cx))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-opener
pub(crate) fn set_opener<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    value: world::Value<'w>,
) -> WebIdlResult<()> {
    let value = value.raw();
    // 1. If the given value is null and this's browsing context is non-null, then set this's browsing context's opener
    //    browsing context to null.
    if value.is_null() {
        // SAFETY: The Window is live.
        unsafe { web_html_window_set_opener_browsing_context_to_null(window_cell(this)) };
    }

    // 2. If the given value is non-null, then perform ? DefinePropertyOrThrow(this, "opener", { [[Value]]: the given
    //    value, [[Writable]]: true, [[Enumerable]]: true, [[Configurable]]: true }).
    if !value.is_null() {
        // NB: This is the global object of the realm of the this value, which is the Window in the wrapper world of the
        //     call.
        let global = cx.realm().global_object();
        let mut descriptor = PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..Default::default()
        };
        global.define_property_or_throw(
            cx.vm(),
            const { &PropertyKey::from_constant_string("opener") },
            &mut descriptor,
        )?;
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-parent
pub(crate) fn parent(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    cross_origin_value(this, cx, WindowCrossOriginValue::Parent)
}

/// The target of the window post message steps: the Window, or the navigable whose Window the RemoteWindow stands for.
fn post_message_target(this: &WindowOrRemoteWindow) -> (CppCell, bool) {
    match *this {
        // SAFETY: The Window is a live C++ cell.
        WindowOrRemoteWindow::Window(window) => (unsafe { CppCell::from_raw(window_cell(&window)) }, false),
        WindowOrRemoteWindow::RemoteWindow(remote_window) => {
            // SAFETY: The RemoteWindow is live, and LibWeb returns its live navigable.
            (
                unsafe { CppCell::from_raw(web_html_remote_window_navigable(remote_window.as_ptr())) },
                true,
            )
        }
    }
}

/// https://html.spec.whatwg.org/multipage/web-messaging.html#dom-window-postmessage
pub(crate) fn post_message<'w>(
    this: &WindowOrRemoteWindow,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    target_origin: UsvString,
    transfer: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<()> {
    // The Window interface's postMessage(message, targetOrigin, transfer) method steps are to run the window post
    // message steps given this, message, and «[ "targetOrigin" → targetOrigin, "transfer" → transfer ]».
    let (target, remote) = post_message_target(this);
    window_post_message_steps(
        cx,
        target,
        remote,
        message.raw(),
        target_origin.as_utf16_string(),
        &transfer.values(),
    )
}

/// https://html.spec.whatwg.org/multipage/web-messaging.html#dom-window-postmessage-options
pub(crate) fn post_message_with_options<'w>(
    this: &WindowOrRemoteWindow,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    options: WindowPostMessageOptions<'_>,
) -> WebIdlResult<()> {
    // The Window interface's postMessage(message, options) method steps are to run the window post message steps given
    // this, message, and options.
    let (target, remote) = post_message_target(this);
    window_post_message_steps(
        cx,
        target,
        remote,
        message.raw(),
        options.target_origin.as_utf16_string(),
        &options.parent.transfer.values(),
    )
}

/// https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle
pub(crate) fn get_computed_style(
    _: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    elt: DomNode,
    pseudo_elt: Option<Option<Utf16String>>,
) -> WebIdlResult<Ref<CSSStyleProperties>> {
    let declarations = computed_style_declarations(cx, elt.cell(), pseudo_elt.flatten().as_ref());

    // 6. Return a live CSSStyleProperties object with the following properties:
    //    computed flag
    //        Set.
    //    readonly flag
    //        Set.
    //    declarations
    //        decls.
    //    parent CSS rule
    //        Null.
    //    owner node
    //        obj.
    // SAFETY: The node is a live element.
    let element = unsafe { CppCell::from_raw(elt.as_ptr()) };
    Ok(CSSStyleProperties::create_computed(cx.vm(), element, declarations))
}
