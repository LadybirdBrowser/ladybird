/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Window that are implemented in Rust, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-window-object

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, Ordering};

use ak::{Utf16FlyString, Utf16String};
use indexmap::IndexSet;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, MarkedVec, PropertyDescriptor, PropertyKey,
    RecordedCell, Trace, Value, Vm, is_host_instance_of,
};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, Url};
use libweb_rust::NativeMediaList;
use libweb_rust::computed_style_read::computed_style_declarations;
use libweb_rust::dom::bindings::OnMainThread;
use libweb_rust::dom::bindings::{self as dom_bindings, CloseWatcherManager, OnMainThreadByContract};
use libweb_rust::dom::event_target::EventTargetCell;
use libweb_rust::dom::find_in_page;
use libweb_rust::domurl;
use libweb_rust::html::document_lifecycle::termination_nesting_level;
use libweb_rust::html::navigable::{LocalNavigableRef, NavigateParams, UserNavigationInvolvement, WindowType};
use libweb_rust::html::navigable_container::url_matches_about_blank;
use libweb_rust::html::tokenized_features::{
    TokenizedFeatures, check_if_a_popup_window_is_requested, parse_boolean_feature, tokenize_open_features,
};
use libweb_rust::html::web_view_hints::web_view_hints_from_tokenized_features;
use libweb_rust::html::window::WindowCore;
use libweb_rust::html::window_hooks::WindowHooks;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;
use libwebcommon_rust::referrer_policy::ReferrerPolicy as RequestReferrerPolicy;

use crate::bindings::callback::CallbackFunction;
use crate::bindings::conversions::{CppInterface, UsvString};
use crate::bindings::conversions::{window_proxy_in_realm, window_proxy_object};
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_event_target::{DomEventTarget, WindowOrRemoteWindow};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::{current_settings_object, settings_object_of_realm};
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::cell_from_abi;
use crate::bindings::interface::{
    Interface, Ref, cell_into_abi, implementation_of, realm_of_node_document,
    with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::lent_string::LentUtf16String;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::realm_data::{realm_data, wrapper_world_of};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::bindings::wrapper::main_world_wrapper;
use crate::bindings::wrapper_world::WrapperWorld;
use crate::bindings::{Exception, WebIdlResult};
use crate::cookie_store::cookie_store::CookieStore;
use crate::css::css::ScrollToOptions;
use crate::css::css_style_properties::CSSStyleProperties;
use crate::css::media_query_list::MediaQueryList;
use crate::css::screen::Screen;
use crate::css::visual_viewport::VisualViewport;
use crate::dom::document::{self, CppDocument, document_of};
use crate::dom::event::AnyEvent;
use crate::html::bar_prop::BarProp;
use crate::html::custom_element_registry::{CustomElementRegistry, registry_of};
use crate::html::environments::{entry_settings_object, incumbent_settings_object, incumbent_window};
use crate::html::external::External;
use crate::html::history::{History, HistoryHandlingBehavior};
use crate::html::location::Location;
use crate::html::message_event::{MessageEvent, MessageEventInit, MessageEventSource};
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::html::mime_type::MimeType;
use crate::html::navigable::{
    CppNavigable, NavigablesByTargetName, SameDocumentNavigationKind,
    document_tree_child_navigable_target_name_property_set, perform_url_and_history_update_steps,
};
use crate::html::navigable_scrolling::{ScrollBehavior, window_scroll};
use crate::html::navigation::Navigation;
use crate::html::navigator::Navigator;
use crate::html::plugin::Plugin;
use crate::html::scripts::about_blank;
use crate::html::storage::{Storage, StorageType};
use crate::html::structured_serialize::transfer_record::{TransferRecord, TransferRecordRef};
use crate::html::structured_serialize::{
    TransferListEntry, structured_deserialize_with_transfer, structured_serialize_with_transfer,
};
use crate::html::visibility_state_entry::queue_visibility_state_entry;
use crate::html::window_or_worker_global_scope::{
    objects_of_global_scope, relevant_settings_object_of, wrapped_global_scope_object,
};
use crate::html::window_proxy;
use crate::html::window_proxy::web_html_global_this_window_proxy_of_window;
use crate::media_capture::media_devices::MediaDevices;
use crate::navigation_timing::performance_navigation_timing::queue_navigation_timing_entry;
use crate::page::page::CppPage;
use crate::request_idle_callback::idle_callbacks;
use crate::request_idle_callback::idle_request::IdleRequestOptions;
use crate::selection::selection::Selection;
use crate::service_worker::service_worker_container::enable_client_message_queue;
use crate::speech::speech_synthesis::SpeechSynthesis;
use crate::storage_api::storage_area_mirror::StorageEndpointType;
use crate::storage_api::storage_bottle::{obtain_a_local_storage_bottle_map, obtain_a_session_storage_bottle_map};

unsafe extern "C" {
    fn web_html_create_window() -> NonNull<c_void>;
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window
#[derive(Trace)]
pub(crate) struct Window {
    window: CppWindow,

    // https://dom.spec.whatwg.org/#window-current-event
    current_event: RecordedCell<Option<AnyEvent>>,
    // AD-HOC: The current event of each world other than the main one, as script of a world sees an event only while a
    //         listener of its own world runs. At least one other browser keeps the current event for each world too.
    current_event_of_other_worlds: GcRefCell<Vec<(WrapperWorld, AnyEvent)>>,

    // https://w3c.github.io/mediacapture-main/#dom-navigator-mediadevices
    media_devices: RecordedCell<Option<Ref<MediaDevices>>>,

    // https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager
    close_watcher_manager: CloseWatcherManager,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigation-api
    navigation: RecordedCell<Option<Ref<Navigation>>>,

    // https://html.spec.whatwg.org/multipage/interaction.html#user-activation-data-model
    last_activation_timestamp: Cell<f64>,

    // https://html.spec.whatwg.org/multipage/interaction.html#has-history-action-activation
    has_history_action_activation: Cell<bool>,

    // https://html.spec.whatwg.org/multipage/interaction.html#has-sticky-activation
    has_sticky_activation: Cell<bool>,

    // The system clipboard data that the paste event this window is dispatching pastes, if it pastes the clipboard.
    #[gc(untraced)]
    system_clipboard_data_being_pasted: Cell<*const c_void>,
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
        // SAFETY: Guaranteed by the caller, and a Window keeps its state alive.
        unsafe { Gc::from_non_null(WindowCore::of(NonNull::new_unchecked(window)).state().cast()) }
    }

    pub(crate) fn current_event(&self, world: WrapperWorld) -> Option<AnyEvent> {
        if world.is_main_world() {
            return self.current_event.get();
        }
        self.current_event_of_other_worlds
            .borrow()
            .iter()
            .find(|(other_world, _)| *other_world == world)
            .map(|(_, event)| *event)
    }

    pub(crate) fn set_current_event(&self, vm: &Vm, world: WrapperWorld, event: Option<AnyEvent>) {
        if world.is_main_world() {
            self.current_event.set(event);
            return;
        }
        let mut events = self.current_event_of_other_worlds.borrow_mut(vm);
        events.retain(|(other_world, _)| *other_world != world);
        if let Some(event) = event {
            events.push((world, event));
        }
    }

    pub(crate) fn stop_all_media_sources(&self) {
        if let Some(media_devices) = self.media_devices.get() {
            media_devices.stop_all_sources();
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

    pub(crate) fn is_capturing_media(&self) -> bool {
        self.media_devices
            .get()
            .is_some_and(|media_devices| media_devices.is_capturing())
    }

    /// The navigation API of the Window, or none where nothing has asked for it yet.
    pub(crate) fn navigation_if_created(&self) -> Option<Ref<Navigation>> {
        self.navigation.get()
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

    // https://html.spec.whatwg.org/multipage/window-object.html#concept-document-window
    fn associated_document(&self) -> CppDocument {
        self.window.associated_document()
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-navigable
    fn navigable(&self) -> Option<CppNavigable> {
        // A Window's navigable is the navigable whose active document is the Window's associated Document's, or null if there is no such navigable.
        self.associated_document().navigable()
    }

    // https://html.spec.whatwg.org/multipage/window-object.html#dom-window
    // https://html.spec.whatwg.org/multipage/window-object.html#dom-frames
    // https://html.spec.whatwg.org/multipage/window-object.html#dom-self
    // NB: An HTML::WindowProxy.
    pub(crate) fn window(&self) -> *mut c_void {
        // The window, frames, and self getter steps are to return this's relevant realm.[[GlobalEnv]].[[GlobalThisValue]].
        // SAFETY: The Window is live.
        unsafe { web_html_global_this_window_proxy_of_window(self.window.non_null()) }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-close
    fn close(&self, vm: &Vm) {
        // 1. Let thisTraversable be this's navigable.
        // 2. If thisTraversable is not a top-level traversable, then return.
        let Some(this_traversable) = self.navigable().filter(CppNavigable::is_top_level_traversable) else {
            return;
        };

        // 3. If thisTraversable's is closing is true, then return.
        if this_traversable.is_closing() {
            return;
        }

        // 4. Let browsingContext be thisTraversable's active browsing context.
        // NB: Familiarity is checked on the navigables whose active browsing contexts these are.

        let incumbent_global_object = incumbent_window(vm);

        // 5. Let sourceSnapshotParams be the result of snapshotting source snapshot params given the incumbent global
        //    object's associated Document.
        let incumbent_document = incumbent_global_object.associated_document();
        let source_snapshot_params = incumbent_document.snapshot_source_snapshot_params();

        let Some(incumbent_navigable) = incumbent_document.navigable() else {
            return;
        };

        // 6. If all the following are true:
        //    - thisTraversable is script-closable;
        if this_traversable.is_script_closable()
            // - the incumbent global object's browsing context is familiar with browsingContext; and
            && incumbent_navigable.is_familiar_with(&this_traversable)
            // - the incumbent global object's navigable is allowed by sandboxing to navigate thisTraversable, given sourceSnapshotParams,
            && incumbent_navigable.is_allowed_by_sandboxing_to_navigate(&this_traversable, &source_snapshot_params)
        // then:
        {
            // 1. Set thisTraversable's is closing to true.
            this_traversable.set_closing(true);

            // 2. Queue a task on the DOM manipulation task source to definitely close thisTraversable.
            queue_a_global_task(
                vm,
                incumbent_global_object.realm().global_object(),
                TaskSource::DOMManipulation,
                this_traversable,
                |_, this_traversable| this_traversable.definitely_close(),
            );
        }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-closed
    fn closed(&self) -> bool {
        // The closed getter steps are to return true if this's navigable is null or its is closing is true; otherwise
        // false.
        self.navigable().is_none_or(|navigable| navigable.is_closing())
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#dom-window-focus
    fn focus(&self) {
        // 1. Let current be this's navigable.
        // 2. If current is null, then return.
        if self.navigable().is_none() {
            return;
        }

        // 3. If the allow focus steps given current's active document return false, then return.
        // NB: That's this's associated Document.
        let active_document = self.associated_document();
        if !active_document.allow_focus() {
            return;
        }

        // 4. Run the focusing steps with current.
        // FIXME: We should pass in the browsing context itself instead of the active document, however the focusing steps don't currently accept browsing contexts.
        //        Passing in a browsing context always makes it resolve to its active document for focus, so this is fine for now.
        // SAFETY: A Window is used on the main thread.
        dom_bindings::run_focusing_steps(
            unsafe { OnMainThreadByContract::new() },
            Some(active_document.cell()),
            None,
        );

        // FIXME: 5. If current is a top-level traversable, user agents are encouraged to trigger some sort of notification to
        //           indicate to the user that the page is attempting to gain focus.
    }

    // https://html.spec.whatwg.org/multipage/window-object.html#dom-length
    fn length(&self, vm: &Vm) -> u32 {
        // The length getter steps are to return this's associated Document's document-tree child navigables's size.
        self.associated_document().document_tree_child_navigables(vm).len() as u32
    }

    // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only destroys
    //          their documents in a later task. So we treat a navigable in a destroyed subtree as discarded, except while
    //          the document is being unloaded: browsers unload it during the removal, when it is not discarded yet.
    fn has_been_discarded(&self, navigable: &CppNavigable) -> bool {
        navigable.is_in_a_destroyed_subtree() && self.associated_document().unload_counter() == 0
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-top
    // NB: An HTML::WindowProxy, or null.
    fn top(&self) -> *mut c_void {
        // 1. If this's navigable is null, then return null.
        let Some(navigable) = self.navigable().filter(|navigable| !self.has_been_discarded(navigable)) else {
            return core::ptr::null_mut();
        };

        // 2. Return this's navigable's top-level traversable's active WindowProxy.
        navigable.top_level_traversable().active_window_proxy()
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-opener
    // NB: An HTML::WindowProxy, or null.
    fn opener(&self) -> *mut c_void {
        // 1. Let current be this's browsing context.
        // 2. If current is null, then return null.
        let Some(current) = self.window.browsing_context() else {
            return core::ptr::null_mut();
        };

        // 3. If current's opener browsing context is null, then return null.
        // 4. Return current's opener browsing context's WindowProxy object.
        current.opener_browsing_context_window_proxy()
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-parent
    // NB: An HTML::WindowProxy, or null.
    fn parent(&self) -> *mut c_void {
        // 1. Let navigable be this's navigable.
        // 2. If navigable is null, then return null.
        let Some(navigable) = self.navigable().filter(|navigable| !self.has_been_discarded(navigable)) else {
            return core::ptr::null_mut();
        };

        // 3. If navigable's parent is not null, then set navigable to navigable's parent.
        let navigable = navigable.parent().unwrap_or(navigable);

        // 4. Return navigable's active WindowProxy.
        navigable.active_window_proxy()
    }

    // https://html.spec.whatwg.org/multipage/webstorage.html#dom-localstorage
    pub(crate) fn local_storage(&self, vm: &Vm) -> WebIdlResult<Ref<Storage>> {
        // 1. If this's associated Document's local storage holder is non-null, then return this's associated Document's
        //    local storage holder.
        let associated_document = self.associated_document();
        if let Some(storage) = associated_document.storage_holder(StorageType::Local) {
            return Ok(storage);
        }

        // 2. Let map be the result of running obtain a local storage bottle map with this's relevant settings object and
        //    "localStorage".
        let realm = self.window.realm();
        let map =
            obtain_a_local_storage_bottle_map(&settings_object_of_realm(vm, realm), StorageEndpointType::LocalStorage);

        // 3. If map is failure, then throw a "SecurityError" DOMException.
        let map = map.ok_or_else(|| Exception::dom("SecurityError", "localStorage is not available"))?;

        // 4. Let storage be a new Storage object whose map is map.
        let storage = Storage::create(vm, realm, StorageType::Local, map);

        // 5. Set this's associated Document's local storage holder to storage.
        associated_document.set_storage_holder(StorageType::Local, storage);

        // 6. Return storage.
        Ok(storage)
    }

    // https://html.spec.whatwg.org/multipage/webstorage.html#dom-sessionstorage
    pub(crate) fn session_storage(&self, vm: &Vm) -> WebIdlResult<Ref<Storage>> {
        // 1. If this's associated Document's session storage holder is non-null, then return this's associated
        //    Document's session storage holder.
        let associated_document = self.associated_document();
        if let Some(storage) = associated_document.storage_holder(StorageType::Session) {
            return Ok(storage);
        }

        // 2. Let map be the result of running obtain a session storage bottle map with this's relevant settings object
        //    and "sessionStorage".
        let realm = self.window.realm();
        let map = obtain_a_session_storage_bottle_map(
            &settings_object_of_realm(vm, realm),
            StorageEndpointType::SessionStorage,
        );

        // 3. If map is failure, then throw a "SecurityError" DOMException.
        let map = map.ok_or_else(|| Exception::dom("SecurityError", "sessionStorage is not available"))?;

        // 4. Let storage be a new Storage object whose map is map.
        let storage = Storage::create(vm, realm, StorageType::Session, map);

        // 5. Set this's associated Document's session storage holder to storage.
        associated_document.set_storage_holder(StorageType::Session, storage);

        // 6. Return storage.
        Ok(storage)
    }

    // The viewport of a nested navigable has the size of the box of its container, which the layout of the container
    // document decides. This brings that layout up to date, outermost document first, for a read of the viewport's size.
    fn update_layout_that_sizes_viewport(&self, cx: impl OnMainThread) {
        libweb_rust::dom::document::update_layout_that_sizes_viewport(cx, self.associated_document().cell());
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#document-tree-child-navigable-target-name-property-set
    // NB: The children are the document-tree child navigables of the associated Document.
    fn document_tree_child_navigable_target_name_property_set<'a>(
        &self,
        vm: &Vm,
        children: &'a [CppNavigable],
    ) -> NavigablesByTargetName<'a> {
        document_tree_child_navigable_target_name_property_set(
            children,
            &settings_object_of_realm(vm, self.window.realm()).origin(),
        )
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object
    pub(crate) fn supported_property_names(&self, vm: &Vm) -> IndexSet<Utf16FlyString> {
        // The Window object supports named properties.
        // The supported property names of a Window object window at any moment consist of the following,
        // in tree order according to the element that contributed them, ignoring later duplicates:

        // - window's document-tree child navigable target name property set;
        let children = self.associated_document().document_tree_child_navigables(vm);
        let mut property_names = self
            .document_tree_child_navigable_target_name_property_set(vm, &children.values())
            .into_keys()
            .collect::<IndexSet<_>>();

        // - the value of the name content attribute for all embed, form, img, and object elements
        //   that have a non-empty name content attribute and are in a document tree with window's associated Document as their root; and
        // - the ID of all elements that have an ID and are in a document tree with window's associated Document as their root.
        // SAFETY: A Window is used on the main thread.
        property_names.extend(dom_bindings::window_named_element_names(
            unsafe { OnMainThreadByContract::new() },
            self.associated_document().cell(),
        ));

        property_names
    }

    pub(crate) fn is_supported_property_name(&self, vm: &Vm, name: &Utf16FlyString) -> bool {
        // OPTIMIZATION: Answer membership without constructing the full set of supported names.
        //               In particular, unrelated element IDs need not be visited for a property lookup.
        // SAFETY: A Window is used on the main thread.
        let main_thread = unsafe { OnMainThreadByContract::new() };
        if dom_bindings::window_has_named_element(main_thread, self.associated_document().cell(), name) {
            return true;
        }
        let children = self.associated_document().document_tree_child_navigables(vm);
        // OPTIMIZATION: Most documents have no child navigables, and so need no origin to compare theirs with.
        !children.values().is_empty()
            && self
                .document_tree_child_navigable_target_name_property_set(vm, &children.values())
                .contains_key(name)
    }

    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-window-innerwidth
    fn inner_width(&self) -> i32 {
        // The innerWidth attribute must return the viewport width including the size of a rendered scroll bar (if any),
        // or zero if there is no viewport.
        self.navigable()
            .map_or(0, |navigable| navigable.viewport_rect().width.to_int())
    }

    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-window-innerheight
    fn inner_height(&self) -> i32 {
        // The innerHeight attribute must return the viewport height including the size of a rendered scroll bar (if any),
        // or zero if there is no viewport.
        self.navigable()
            .map_or(0, |navigable| navigable.viewport_rect().height.to_int())
    }

    fn update_layout_for_viewport_scroll_offset(&self, cx: impl OnMainThread) {
        libweb_rust::dom::document::update_layout_for_viewport_scroll_offset(cx, self.associated_document().cell());
    }

    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-window-scrollx
    pub(crate) fn scroll_x(&self, cx: impl OnMainThread) -> f64 {
        // The scrollX attribute must return the x-coordinate, relative to the initial containing block origin,
        // of the left of the viewport, or zero if there is no viewport.
        self.update_layout_for_viewport_scroll_offset(cx);
        self.navigable()
            .map_or(0.0, |navigable| navigable.viewport_rect().x.to_double())
    }

    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-window-scrolly
    pub(crate) fn scroll_y(&self, cx: impl OnMainThread) -> f64 {
        // The scrollY attribute must return the y-coordinate, relative to the initial containing block origin,
        // of the top of the viewport, or zero if there is no viewport.
        self.update_layout_for_viewport_scroll_offset(cx);
        self.navigable()
            .map_or(0.0, |navigable| navigable.viewport_rect().y.to_double())
    }

    // https://w3c.github.io/csswg-drafts/cssom-view/#dom-window-devicepixelratio
    pub(crate) fn device_pixel_ratio(&self) -> f64 {
        // 1. If there is no output device, return 1 and abort these steps.
        // 2. Let CSS pixel size be the size of a CSS pixel at the current page zoom and using a scale factor of 1.0.
        // 3. Let device pixel size be the vertical size of a device pixel of the output device.
        // 4. Return the result of dividing CSS pixel size by device pixel size.
        // https://drafts.csswg.org/css-viewport/#zoom-om
        // The devicePixelRatio of a frame is multiplied by the effective zoom inherited by its parent frame.
        let zoom = self
            .navigable()
            .and_then(|navigable| navigable.as_navigable_ref().as_local())
            .map_or(1.0, LocalNavigableRef::zoom_from_containers);
        self.window.page_client().device_pixels_per_css_pixel() * zoom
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
        let current_time = self.window.relevant_settings_object().current_high_resolution_time();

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
        if self.navigable().is_none() {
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
        if self.navigable().is_none() {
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
    pub(crate) fn notify_about_user_activation(&self) {
        // 5.1. Set window's last activation timestamp to the current high resolution time.
        self.last_activation_timestamp
            .set(self.window.relevant_settings_object().current_high_resolution_time());

        // 5.2. Set window's has history-action activation to true.
        self.has_history_action_activation.set(true);

        // 5.3. Set window's has sticky activation to true.
        self.has_sticky_activation.set(true);

        // 5.4. Notify the close watcher manager about user activation given window.
        self.close_watcher_manager.notify_about_user_activation();
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#activation-notification
    pub(crate) fn run_activation_notification_steps(
        vm: &Vm,
        document: &CppDocument,
        notify_page_client: NotifyPageClient,
    ) {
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
            .set(self.window.relevant_settings_object().current_high_resolution_time());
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
        self.window.core().has_dispatched_scroll_event()
    }
}

/// The Windows of the thread's agent, in creation order.
struct Windows {
    windows: Vec<GcWeak<EmbedderCell<Window>>>,
    live_after_pruning: usize,
}

impl Windows {
    const WINDOWS_BEFORE_FIRST_PRUNING: usize = 128;

    fn add(&mut self, vm: &Vm, window: WindowRef) {
        if self.windows.len() >= (2 * self.live_after_pruning).max(Self::WINDOWS_BEFORE_FIRST_PRUNING) {
            self.windows.retain(|window| window.get().is_some());
            self.live_after_pruning = self.windows.len();
        }
        self.windows.push(GcWeak::new(vm.heap(), window));
    }
}

thread_local! {
    static WINDOWS: RefCell<Windows> = const {
        RefCell::new(Windows {
            windows: Vec::new(),
            live_after_pruning: 0,
        })
    };
}

pub(crate) fn forget_windows_of_agent() {
    WINDOWS.with_borrow_mut(|windows| {
        windows.windows.clear();
        windows.live_after_pruning = 0;
    });
}

/// The Windows of the thread's agent that `matches` answers true for, given each Window that has an associated Document
/// and that Document, in creation order. `matches` must make no Window.
pub(crate) fn windows_matching(
    vm: &Vm,
    matches: impl Fn(&CppWindow, &CppDocument) -> bool,
) -> MarkedVec<'_, CppWindow> {
    let matching_windows = MarkedVec::new(vm);
    WINDOWS.with_borrow(|windows| {
        for window in windows.windows.iter().filter_map(GcWeak::get) {
            if window
                .window
                .associated_document_if_any()
                .is_some_and(|document| matches(&window.window, &document))
            {
                matching_windows.push(window.window.clone());
            }
        }
    });
    matching_windows
}

pub(crate) fn active_windows(vm: &Vm) -> MarkedVec<'_, CppWindow> {
    windows_matching(vm, |_, document| document.is_fully_active())
}

static INTERNALS_OBJECT_EXPOSED: AtomicBool = AtomicBool::new(false);

pub(crate) fn is_internals_object_exposed() -> bool {
    INTERNALS_OBJECT_EXPOSED.load(Ordering::Relaxed)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_set_internals_object_exposed(exposed: bool) {
    INTERNALS_OBJECT_EXPOSED.store(exposed, Ordering::Relaxed);
}

/// The Window that the event target is.
fn window_state(this: &DomEventTarget) -> WindowRef {
    // SAFETY: The bindings run the members of a Window on a live one.
    unsafe { Window::of(window_cell(this)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_create(window: &LentCppCell<cpp_class::Window>) -> WindowRef {
    let vm = window.vm();
    let state = WINDOW_CLASS.allocate(vm, |_| Window {
        window: CppWindow::from_lent(window),
        current_event: RecordedCell::new(None),
        current_event_of_other_worlds: GcRefCell::new(Vec::new()),
        media_devices: RecordedCell::new(None),
        close_watcher_manager: CloseWatcherManager::default(),
        navigation: RecordedCell::new(None),
        last_activation_timestamp: Cell::new(f64::INFINITY),
        has_history_action_activation: Cell::new(false),
        has_sticky_activation: Cell::new(false),
        system_clipboard_data_being_pasted: Cell::new(core::ptr::null()),
    });
    WINDOWS.with_borrow_mut(|windows| windows.add(vm, state));
    state
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_set_associated_document(
    window: &LentCppCell<cpp_class::Window>,
    document: &LentCppCell<cpp_class::Document>,
) {
    set_associated_document(
        window.vm(),
        &CppWindow::from_lent(window),
        &CppDocument::from_lent(document),
    );
}

/// A new HTML::Window, which no realm has as its global object yet.
pub(crate) fn create_window() -> NonNull<c_void> {
    // SAFETY: LibWeb returns a live Window.
    unsafe { web_html_create_window() }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-document-window
pub(crate) fn set_associated_document(vm: &Vm, window: &CppWindow, document: &CppDocument) {
    if window
        .associated_document_if_any()
        .is_none_or(|associated_document| associated_document.as_ptr() != document.as_ptr())
    {
        // The main-world Window wrapper caches the document attribute's JS
        // value. Clear it before changing the native association so the next
        // access wraps the new Document.
        // SAFETY: The Window is live.
        if let Some(wrapper) = unsafe { main_world_wrapper(window.non_null()) } {
            wrapper.clear_cached_accessor_value(vm, &PropertyKey::from_utf8("document"));
        }
    }
    window.core().set_associated_document(document.cell());
}

/// The MediaDevices of the Window, or null if it has not been created.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_media_devices_if_created(window: WindowRef) -> *mut c_void {
    window.media_devices.get().map_or(core::ptr::null_mut(), cell_into_abi)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_navigation(window: WindowRef) -> *mut c_void {
    cell_into_abi(window.navigation(Vm::of_this_thread()))
}

fn window_of(target: &EventTargetCell) -> CppWindow {
    CppWindow::of_event_target(on_main_thread(Vm::of_this_thread()), target).expect("the event target is a Window")
}

pub(crate) const HOOKS: WindowHooks = WindowHooks {
    set_active_window: window_proxy::set_active_window,
    has_sticky_activation: |window| window_of(window).has_sticky_activation(),
    has_transient_activation: |window| window_of(window).has_transient_activation(),
    consume_user_activation: |window| window_of(window).consume_user_activation(),
    has_history_action_activation: |window| window_of(window).state().has_history_action_activation(),
    consume_history_action_user_activation: |window| {
        window_of(window)
            .state()
            .consume_history_action_user_activation(Vm::of_this_thread());
    },
    close_watcher_manager: |window| NonNull::from(&window_of(window).state().close_watcher_manager),
    inner_height: |window| window_of(window).state().inner_height(),
    time_origin: |window| super::window_environment_settings_object::time_origin(&window_of(window)),
    request_animation_frame: crate::html::animation_frame_callbacks::request_animation_frame_for_steps,
    queue_visibility_state_entry,
    queue_navigation_timing_entry,
    enable_client_message_queue: |document| {
        let vm = Vm::of_this_thread();
        enable_client_message_queue(vm, realm_of_node_document(document));
    },
};

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_sticky_activation(window: WindowRef) -> bool {
    window.has_sticky_activation()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_has_transient_activation(window: WindowRef) -> bool {
    window.has_transient_activation()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_consume_user_activation_of_windows_hosted_by(
    page: &LentCppCell<cpp_class::Page>,
    consumption: UserActivationConsumption,
) {
    Window::consume_user_activation_of_windows_hosted_by(page.vm(), &CppPage::from_lent(page), consumption);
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

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_focus(window: WindowRef) {
    window.focus();
}

/// Null if the localStorage getter throws.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_local_storage(window: WindowRef) -> *mut c_void {
    window
        .local_storage(Vm::of_this_thread())
        .map_or(core::ptr::null_mut(), cell_into_abi)
}

/// Null if the sessionStorage getter throws.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_session_storage(window: WindowRef) -> *mut c_void {
    window
        .session_storage(Vm::of_this_thread())
        .map_or(core::ptr::null_mut(), cell_into_abi)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_inner_width(window: WindowRef) -> i32 {
    window.inner_width()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_inner_height(window: WindowRef) -> i32 {
    window.inner_height()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_device_pixel_ratio(window: WindowRef) -> f64 {
    window.device_pixel_ratio()
}

unsafe extern "C" {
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
    pub(crate) target_window: CppWindow,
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
    let incumbent_settings = incumbent_settings_object(cx.vm());

    // 3. Let targetOrigin be options["targetOrigin"].
    let target_origin_units = target_origin.to_utf16();
    let target_origin = if target_origin_units.as_ref() == [u16::from(b'/')] {
        // 4. If targetOrigin is a single U+002F SOLIDUS character (/), then set targetOrigin to incumbentSettings's origin.
        Some(incumbent_settings.origin())
    }
    // 5. Otherwise, if targetOrigin is not a single U+002A ASTERISK character (*):
    else if target_origin_units.as_ref() != [u16::from(b'*')] {
        // 1. Let parsedURL be the result of running the URL parser on targetOrigin.
        let parsed_url = domurl::parse(target_origin.as_units(), None, None);

        // 2. If parsedURL is failure, then throw a "SyntaxError" DOMException.
        let Some(parsed_url) = parsed_url else {
            return Err(Exception::dom(
                "SyntaxError",
                &format!(
                    "Invalid URL for targetOrigin: '{}'",
                    String::from_utf16_lossy(&target_origin_units)
                ),
            ));
        };

        // 3. Set targetOrigin to parsedURL's origin.
        Some(parsed_url.origin())
    } else {
        None
    };

    // 6. Let transfer be options["transfer"].
    // 7. Let serializeWithTransferResult be StructuredSerializeWithTransfer(message, transfer). Rethrow any exceptions.
    let serialize_with_transfer_result = structured_serialize_with_transfer(cx, message, transfer)?;

    // NB: The task queued by step 8 reads incumbentSettings in its steps 2 and 3. Snapshot those values here.
    // 8.3. Let source be the WindowProxy object corresponding to incumbentSettings's global object (a Window object).
    // SAFETY: The WindowProxy of the incumbent Window is live.
    let source = unsafe { CppCell::from_raw(incumbent_window(cx.vm()).state().window()) };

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
    let origin = incumbent_settings.origin();

    queue_posted_message(
        cx.vm(),
        PostedMessage {
            // SAFETY: The target of a message to a Window of this process is that Window.
            target_window: unsafe { CppWindow::from_raw(target_window.as_ptr()) },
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
        posted_message.target_window.realm().global_object(),
        TaskSource::PostedMessage,
        posted_message,
        posted_message_task_steps,
    );
}

fn posted_message_task_steps(vm: &Vm, posted_message: Gc<EmbedderCell<PostedMessage>>) {
    let serialize_with_transfer_result = posted_message.serialize_with_transfer_result;

    // 1. Let targetRealm be targetWindow's realm.
    let target_realm = posted_message.target_window.realm();

    // 1. If the targetOrigin argument is not a single literal U+002A ASTERISK character (*) and targetWindow's
    //    associated Document's origin is not same origin with targetOrigin, then return.
    // NB: Due to step 4 and 5 above, the only time it's not '*' is if target_origin contains an Origin.
    if let Some(target_origin) = &posted_message.target_origin
        && !posted_message
            .target_window
            .associated_document()
            .origin()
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

        let target_window = posted_message.target_window.as_event_target();

        //    If this throws an exception, catch it, fire an event named messageerror at targetWindow, using MessageEvent,
        //    with its origin initialized to origin and the source attribute initialized to source, and then return.
        let Ok(deserialize_record) = deserialize_record else {
            let mut event_init = MessageEventInit::new(vm);
            event_init.source = source;
            let event = MessageEvent::create(
                vm,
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
        let event = MessageEvent::create(vm, &Utf16String::from_utf8("message"), event_init, Some(origin.clone()));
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

/// https://drafts.csswg.org/cssom-view/#dom-window-innerwidth
pub(crate) fn inner_width(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    let window = window_state(this);
    window.update_layout_that_sizes_viewport(cx);
    Ok(window.inner_width())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-innerheight
pub(crate) fn inner_height(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    let window = window_state(this);
    window.update_layout_that_sizes_viewport(cx);
    Ok(window.inner_height())
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrollx
pub(crate) fn scroll_x(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(window_state(this).scroll_x(cx))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-scrolly
pub(crate) fn scroll_y(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(window_state(this).scroll_y(cx))
}

/// https://drafts.csswg.org/cssom-view/#dom-window-screenx
pub(crate) fn screen_x(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The screenX and screenLeft attributes must return the x-coordinate, relative to the origin of the Web-exposed
    // screen area, of the left of the client window as number of CSS pixels, or zero if there is no such thing.
    Ok(window_state(this).window.page().window_position().x)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-screeny
pub(crate) fn screen_y(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The screenY and screenTop attributes must return the y-coordinate, relative to the origin of the screen of the
    // Web-exposed screen area, of the top of the client window as number of CSS pixels, or zero if there is no such thing.
    Ok(window_state(this).window.page().window_position().y)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-outerwidth
pub(crate) fn outer_width(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The outerWidth attribute must return the width of the client window. If there is no client window this
    // attribute must return zero.
    Ok(window_state(this).window.page().window_size().width)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-outerheight
pub(crate) fn outer_height(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The outerHeight attribute must return the height of the client window. If there is no client window this
    // attribute must return zero.
    Ok(window_state(this).window.page().window_size().height)
}

/// https://drafts.csswg.org/cssom-view/#dom-window-devicepixelratio
pub(crate) fn device_pixel_ratio(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    let window = window_state(this);
    // NB: The layout of the container document also hands the zoom of the container to the navigable.
    window.update_layout_that_sizes_viewport(cx);
    Ok(window.device_pixel_ratio())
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
    fn web_html_window_page_did_request_alert(window: *mut c_void, message: usize);
    fn web_html_window_page_did_request_confirm(window: *mut c_void, message: usize) -> bool;
    fn web_html_window_page_did_request_prompt(
        window: *mut c_void,
        message: usize,
        default: usize,
        result: *mut usize,
    ) -> bool;
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-history
pub(crate) fn history(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<History>> {
    // The history getter steps are to return this's associated Document's history object.
    Ok(window_state(this).associated_document().history())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-frameelement
pub(crate) fn frame_element(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // 1. Let current be this's node navigable.
    // 2. If current is null, then return null.
    let Some(current) = window_state(this).navigable() else {
        return Ok(None);
    };

    // 3. Let container be current's container.
    // 4. If container is null, then return null.
    let Some(container) = current.container() else {
        return Ok(None);
    };

    // 5. If container's node document's origin is not same origin-domain with the current settings object's origin, then return null.
    if !document_of(cx.vm(), container.cell())
        .origin()
        .is_same_origin_domain(&current_settings_object(cx.vm()).origin())
    {
        return Ok(None);
    }

    // 6. Return container.
    Ok(Some(container))
}

/// https://html.spec.whatwg.org/multipage/webstorage.html#dom-localstorage
pub(crate) fn local_storage(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Storage>> {
    window_state(this).local_storage(cx.vm())
}

/// https://html.spec.whatwg.org/multipage/webstorage.html#dom-sessionstorage
pub(crate) fn session_storage(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Storage>> {
    window_state(this).session_storage(cx.vm())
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

    // The Window customElements getter steps are:

    // 1. Assert: this's associated Document's custom element registry is a CustomElementRegistry object.
    // Note: A Window's associated Document is always created with a new CustomElementRegistry object.
    let document = window_state(this).associated_document();
    let registry = dom_bindings::look_up_a_custom_element_registry(cx, document.cell());

    // 2. Return this's associated Document's custom element registry.
    Ok(Some(registry_of(registry.expect("a Window's document has a registry"))))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // 1. If this's navigable is null, then return the empty string.
    let Some(navigable) = window_state(this).navigable() else {
        return Ok(Utf16String::from_ascii(b""));
    };

    // 2. Return this's navigable's target name.
    Ok(navigable.target_name())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-name
pub(crate) fn set_name(this: &DomEventTarget, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // 1. If this's navigable is null, then return.
    let Some(navigable) = window_state(this).navigable() else {
        return Ok(());
    };

    // 2. Set this's navigable's active session history entry's document state's navigable target name to the given value.
    if navigable.target_name() != value {
        navigable.set_target_name(&value);
    }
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
    // The originAgentCluster getter steps are to return the surrounding agent's agent cluster's is origin-keyed.
    Ok(relevant_settings_object_of(this).agent_cluster_is_origin_keyed())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-stop
pub(crate) fn stop(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // 1. If this's navigable is null, then return.
    let Some(navigable) = window_state(this).navigable() else {
        return Ok(());
    };

    // 2. Stop loading this's navigable.
    navigable.stop_loading();
    Ok(())
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#get-noopener-for-window-open
fn get_noopener_for_window_open(
    source_document: &CppDocument,
    tokenized_features: &TokenizedFeatures,
    url: Option<&Url>,
) -> bool {
    // 1. If url is not null and url's blob URL entry is not null:
    //    1. Let blobOrigin be url's blob URL entry's environment's origin.
    if let Some(blob_origin) = url.and_then(|url| {
        let window = source_document
            .window()
            .expect("sourceDocument is the associated Document of a Window");
        window.page().blob_url_entry_origin(url)
    }) {
        // 2. Let topLevelOrigin be sourceDocument's relevant settings object's top-level origin.
        let top_level_origin = source_document
            .relevant_settings_object()
            .top_level_origin()
            .expect("the settings object of a Window has a top-level origin");

        // 3. If blobOrigin is not same site with topLevelOrigin, then return true.
        if !blob_origin.is_same_site(&top_level_origin) {
            return true;
        }
    }

    // 2. Let noopener be false.
    let mut noopener = false;

    // 3. If tokenizedFeatures["noopener"] exists, then set noopener to the result of parsing tokenizedFeatures["noopener"] as a boolean feature.
    if let Some(value) = tokenized_features.get("noopener") {
        noopener = parse_boolean_feature(value);
    }

    // 4. Return noopener.
    noopener
}

// https://html.spec.whatwg.org/multipage/window-object.html#window-open-steps
// NB: Returns an HTML::WindowProxy or null, and targetNavigable, which WebDriver needs even if the WindowProxy is null.
pub(crate) fn window_open_steps(
    vm: &Vm,
    url: &Utf16String,
    target: &Utf16String,
    features: &Utf16String,
) -> WebIdlResult<(*mut c_void, Option<CppNavigable>)> {
    // 1. If the event loop's termination nesting level is nonzero, return null.
    if termination_nesting_level() != 0 {
        return Ok((core::ptr::null_mut(), None));
    }

    // 2. Let sourceDocument be the entry global object's associated Document.
    let entry_global_object = window_from_global_object(entry_settings_object(vm).realm().global_object())
        .expect("the entry global object is a Window");
    let source_document = entry_global_object.associated_document();

    // 3. Let urlRecord be null.
    let mut url_record = None;

    // 4. If url is not the empty string, then:
    if !url.is_empty() {
        // 1. Set urlRecord to the result of encoding-parsing a URL given url, relative to sourceDocument.
        url_record = source_document.encoding_parse_url(url);

        // 2. If urlRecord is failure, then throw a "SyntaxError" DOMException.
        if url_record.is_none() {
            return Err(Exception::dom(
                "SyntaxError",
                &format!("Invalid URL '{}'", String::from_utf16_lossy(&url.to_utf16())),
            ));
        }
    }

    // 5. If target is the empty string, then set target to "_blank".
    let target = if target.is_empty() {
        &Utf16String::from_ascii(b"_blank")
    } else {
        target
    };

    // 6. Let tokenizedFeatures be the result of tokenizing features.
    let mut tokenized_features = tokenize_open_features(features);

    // 7. Let noreferrer be false.
    let mut noreferrer = false;

    // 8. If tokenizedFeatures["noreferrer"] exists, then set noreferrer to the result of parsing tokenizedFeatures["noreferrer"] as a boolean feature.
    if let Some(value) = tokenized_features.get("noreferrer") {
        noreferrer = parse_boolean_feature(value);
    }

    // 9. Let noopener be the result of getting noopener for window open with sourceDocument, tokenizedFeatures, and urlRecord.
    let mut noopener = get_noopener_for_window_open(&source_document, &tokenized_features, url_record.as_ref());

    // 10. Remove tokenizedFeatures["noopener"] and tokenizedFeatures["noreferrer"].
    tokenized_features.remove("noopener");
    tokenized_features.remove("noreferrer");

    // 11. Let referrerPolicy be the empty string.
    let mut referrer_policy = RequestReferrerPolicy::EmptyString;

    // 12. If noreferrer is true, then set noopener to true and set referrerPolicy to "no-referrer".
    if noreferrer {
        noopener = true;
        referrer_policy = RequestReferrerPolicy::NoReferrer;
    }

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
    // The user involvement of a navigation initiated by window.open() is "activation" when the
    // source Window has transient activation, and "none" otherwise.
    let user_involvement = if entry_global_object.has_transient_activation() {
        UserNavigationInvolvement::Activation
    } else {
        UserNavigationInvolvement::None
    };

    // 13. Let targetNavigable and windowType be the result of applying the rules for choosing a navigable given target, sourceDocument's node navigable, and noopener.
    let source_navigable = source_document
        .navigable()
        .expect("the entry global object's associated Document has a node navigable");
    let hints = web_view_hints_from_tokenized_features(&tokenized_features);
    let (target_navigable, window_type) = source_navigable.choose_a_navigable(target, noopener, &hints);

    // 14. If targetNavigable is null, then return null.
    let Some(target_navigable) = target_navigable else {
        return Ok((core::ptr::null_mut(), None));
    };

    let navigate_params = NavigateParams {
        referrer_policy: referrer_policy as usize,
        exceptions_enabled: true,
        user_involvement,
        ..NavigateParams::default()
    };

    // 15. If windowType is either "new and unrestricted" or "new with no opener", then:
    if window_type != WindowType::ExistingOrNone {
        let browsing_context = target_navigable
            .active_browsing_context()
            .expect("a new top-level traversable has an active browsing context");

        // 1. Set targetNavigable's active browsing context's is popup to the result of checking if a popup window is requested, given tokenizedFeatures.
        browsing_context.set_is_popup(check_if_a_popup_window_is_requested(&tokenized_features));

        // 2. Set up browsing context features for target browsing context given tokenizedFeatures. [CSSOMVIEW]
        // NB: The hints that the rules for choosing a navigable take do this as the top-level traversable is created.

        // 3. If urlRecord is null, then set urlRecord to a URL record representing about:blank.
        // AD-HOC: Do the same for a URL that's too long.
        let url_record = url_record
            .filter(|url| !is_url_too_long_to_navigate_to(url))
            .unwrap_or_else(about_blank);

        // 4. If urlRecord matches about:blank, then perform the URL and history update steps given targetNavigable's active document and urlRecord.
        if url_matches_about_blank(&url_record) {
            let active_document = browsing_context
                .active_document()
                .expect("a new top-level traversable has an active document");

            // AD-HOC: Mark the initial about:blank for the new window as load complete
            // FIXME: We do this other places too when creating a new about:blank document. Perhaps it's worth a spec issue?
            // SAFETY: The bindings run on the main thread.
            dom_bindings::run_the_end_without_an_html_parser(
                unsafe { OnMainThreadByContract::new() },
                active_document.cell(),
            );

            perform_url_and_history_update_steps(
                vm,
                &active_document,
                url_record,
                None,
                HistoryHandlingBehavior::Replace,
                SameDocumentNavigationKind::UrlAndHistoryUpdateOfCreation,
            );
        }
        // 5. Otherwise, navigate targetNavigable to urlRecord using sourceDocument, with referrerPolicy set to referrerPolicy and exceptionsEnabled set to true.
        else {
            target_navigable.navigate(&url_record, &source_document, &navigate_params)?;
        }
    }
    // 16. Otherwise:
    else {
        // 1. If urlRecord is not null, then navigate targetNavigable to urlRecord using sourceDocument, with referrerPolicy set to referrerPolicy and exceptionsEnabled set to true.
        if let Some(url_record) = url_record {
            target_navigable.navigate(&url_record, &source_document, &navigate_params)?;
        }

        // 2. If noopener is false, then set targetNavigable's active browsing context's opener browsing context to sourceDocument's browsing context.
        if !noopener {
            if target_navigable.is_local() {
                target_navigable
                    .active_browsing_context()
                    .expect("a local navigable has an active browsing context")
                    .set_opener_browsing_context(entry_global_object.browsing_context().as_ref());
                target_navigable.report_opener_browsing_context();
            } else {
                // NB: That browsing context is in the process hosting targetNavigable, which the Hub process asks to set
                //     it to the one active in sourceDocument's node navigable. The request goes through the page holding
                //     targetNavigable's tab, which is not sourceDocument's when the two are different tabs.
                target_navigable.request_set_opener(&source_navigable);
            }
        }
    }

    // 17. If windowType is "new with no opener", then return null.
    if window_type == WindowType::NewWithNoOpener {
        return Ok((core::ptr::null_mut(), Some(target_navigable)));
    }

    // 18. If noopener is true and target is not an ASCII case-insensitive match for "_self", "_parent", or "_top", then
    //     return null.
    if noopener
        && !["_self", "_parent", "_top"]
            .iter()
            .any(|keyword| target.as_units().eq_ignore_ascii_case(keyword))
    {
        return Ok((core::ptr::null_mut(), Some(target_navigable)));
    }

    // 19. Return targetNavigable's active WindowProxy.
    Ok((target_navigable.active_window_proxy(), Some(target_navigable)))
}

/// The targetNavigable of the window open steps, or null if they choose none or throw.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_window_open_window(
    url: LentUtf16String<'_>,
    target: LentUtf16String<'_>,
    features: LentUtf16String<'_>,
) -> *mut c_void {
    let result = window_open_steps(
        Vm::of_this_thread(),
        &url.to_utf16_string(),
        &target.to_utf16_string(),
        &features.to_utf16_string(),
    );
    match result {
        Ok((_, Some(target_navigable))) => target_navigable.as_cell().as_ptr(),
        _ => core::ptr::null_mut(),
    }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-open
pub(crate) fn open(
    _: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    url: UsvString,
    target: Utf16String,
    features: Utf16String,
) -> WebIdlResult<Option<CppInterface>> {
    // The open(url, target, features) method steps are to run the window open steps with url, target, and features.
    let (window_proxy, _) = window_open_steps(cx.vm(), url.as_utf16_string(), &target, &features)?;
    // SAFETY: The WindowProxy is live, or null.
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
    let document = unsafe { CppWindow::from_raw(window_cell(this)) }.associated_document();
    if dom_bindings::document_active_sandboxing_flag_set(on_main_thread(Vm::of_this_thread()), document.cell())
        .contains(SandboxingFlagSet::SANDBOXED_MODALS)
    {
        return true;
    }

    // 2. If window's relevant agent's event loop's termination nesting level is nonzero, then optionally return true.
    if termination_nesting_level() != 0 {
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
    // 1. Let document be this's associated Document.
    let document = window_state(this).associated_document();

    // 2. If document is not fully active, then return.
    if !document.is_fully_active() {
        return Ok(());
    }

    // 3. If document's unload counter is greater than 0, then return.
    if document.unload_counter() > 0 {
        return Ok(());
    }

    // 4. If document is ready for post-load tasks, then run the printing steps for document.
    if document.is_ready_for_post_load_tasks() {
        document.run_the_printing_steps();
        return Ok(());
    }

    // 5. Otherwise, set document's print when loaded flag.
    document.set_print_when_loaded();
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
pub(crate) fn get_selection(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
) -> WebIdlResult<Option<Ref<Selection>>> {
    // The method must invoke and return the result of getSelection() on this's Window.document attribute.
    document::get_selection(&window_state(this).associated_document().node(), cx)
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

unsafe extern "C" {
    fn web_html_remote_window_window(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_remote_window_location(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_remote_window_close(remote_window: *mut c_void);
    fn web_html_remote_window_closed(remote_window: *mut c_void) -> bool;
    fn web_html_remote_window_focus(remote_window: *mut c_void);
    fn web_html_remote_window_length(remote_window: *mut c_void) -> u32;
    fn web_html_remote_window_top(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_remote_window_opener(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_remote_window_parent(remote_window: *mut c_void) -> *mut c_void;
    fn web_html_remote_window_navigable(remote_window: *mut c_void) -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window
pub(crate) fn window(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    let window_proxy = match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).window(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_window(remote_window.as_ptr())
        },
    };
    // SAFETY: The WindowProxy is live.
    Ok(unsafe { window_proxy_in_realm(cx, window_proxy) }.expect("a Window has a WindowProxy"))
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-self
pub(crate) fn self_(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    window(this, cx)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-document-2
pub(crate) fn document(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // The document getter steps are to return this's associated Document.
    Ok(window_state(this).associated_document().node())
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
pub(crate) fn close(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).close(cx.vm()),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_close(remote_window.as_ptr());
        },
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-closed
pub(crate) fn closed(this: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).closed(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_closed(remote_window.as_ptr())
        },
    })
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-window-focus
pub(crate) fn focus(this: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).focus(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_focus(remote_window.as_ptr());
        },
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-window-blur
pub(crate) fn blur(_: &WindowOrRemoteWindow, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // The Window blur() method steps are to do nothing.
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-frames
pub(crate) fn frames(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
    window(this, cx)
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-length
pub(crate) fn length(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    Ok(match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).length(cx.vm()),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_length(remote_window.as_ptr())
        },
    })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-top
pub(crate) fn top(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    let top = match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).top(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_top(remote_window.as_ptr())
        },
    };
    // SAFETY: The WindowProxy is live, or null.
    Ok(unsafe { window_proxy_in_realm(cx, top) })
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-opener
pub(crate) fn opener<'w>(
    this: &WindowOrRemoteWindow,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Value<'w>> {
    let opener = match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).opener(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_opener(remote_window.as_ptr())
        },
    };
    // NB: The opener is the object of the WindowProxy itself, which script of another world than the main one sees as
    //     the WindowProxy of its own world for the same browsing context.
    // SAFETY: The WindowProxy is live, or null.
    let opener = unsafe { window_proxy_object(opener) };
    Ok(opener
        .map_or(Value::NULL, |opener| Value::from_object(opener.wrapper()))
        .to_world_value(cx))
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
    let window = window_state(this);
    if value.is_null()
        && let Some(browsing_context) = window.window.browsing_context()
    {
        browsing_context.set_opener_browsing_context(None);
        if let Some(navigable) = window.navigable()
            && navigable
                .active_browsing_context()
                .is_some_and(|active_browsing_context| active_browsing_context.as_ptr() == browsing_context.as_ptr())
        {
            navigable.report_opener_browsing_context();
        }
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
pub(crate) fn parent(this: &WindowOrRemoteWindow, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
    let parent = match this {
        WindowOrRemoteWindow::Window(window) => window_state(window).parent(),
        // SAFETY: The RemoteWindow is live.
        WindowOrRemoteWindow::RemoteWindow(remote_window) => unsafe {
            web_html_remote_window_parent(remote_window.as_ptr())
        },
    };
    // SAFETY: The WindowProxy is live, or null.
    Ok(unsafe { window_proxy_in_realm(cx, parent) })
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
