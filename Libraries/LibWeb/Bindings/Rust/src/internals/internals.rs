/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Internals, the interface through which tests reach into the engine.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::fmt::Display;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::scrolling::{
    AsyncScrollNodeKind, FirstWheelStepRouteForTesting, InputRoutingDecision, UniqueNodeId,
};
use libjs_rust::api::{
    DEFAULT_ATTRIBUTES, EmbedderCell, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, GcRefCell, MarkedVec,
    Object, PrimitiveString, PropertyKey, Realm, Strict, Throw, Trace, Utf16View, Value, Vm, can_be_held_weakly,
    compile_function_now as js_compile_function_now, functions_share_code as js_functions_share_code, wrappable_of,
};
use libweb_rust::dom::bindings::{self as dom_bindings, AccessibilityReport, EventCell, HookException, MediaFlag};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::render_state_testing::{self, FrameHold, StyleRecordsDumpFacts};
use libweb_rust::html::pointer_input;

use crate::animations::animation::{Animation, existing_animation_object};
use crate::animations::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{
    BufferSource, ByteString, CppInterface, UsvString, window_proxy_cell, window_proxy_from_object,
};
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::{
    DomNode, dom_exception, hook_exception, wrap_node_in_realm, wrap_wrappable, wrapped_cpp_object,
};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::global_object::{
    CppWindow, realm_window_associated_document, window_cell_of_global_object, window_from_global_object,
};
use crate::bindings::interface::{
    Inherits, InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi, with_temporary_execution_context,
    wrap,
};
use crate::bindings::promise::{OnceSteps, promise_from_abi, promise_object};
use crate::bindings::world::{
    self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue, ValueOfOtherWorlds, with_call_context,
};
use crate::bindings::world_realms::principal_realm_of_window;
use crate::css::font_computer::FontComputerRef;
use crate::css::font_face::FontFace;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::dom::html_collection::AnyHTMLCollection;
use crate::dom::node_iterator::node_of_wrapper;
use crate::dom::range::Range;
use crate::geolocation::geolocation_coordinates::GeolocationCoordinates;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;
use crate::geometry::dom_point_read_only::DOMPointReadOnly;
use crate::geometry::dom_rect::DOMRect;
use crate::html::animation_frame_callbacks::web_html_global_scope_has_animation_frame_callbacks;
use crate::html::console_input_completion;
use crate::html::devtools_object_table::{DebuggerObjectProperties, LoggedObjects, OwnedObjectTable, PropertiesError};
use crate::html::environments::realm_execution_context_of_cell;
use crate::html::message_port::MessagePort;
use crate::html::navigable::CppBrowsingContext;
use crate::html::scripts::javascript_state_of;
use crate::html::timers::{GlobalTimersRef, timers_of, timers_of_window_if_any, unsafe_shared_current_time};
use crate::html::window_proxy::web_html_window_proxy_window;
use crate::infra::json::utf16_string_of_utf8;
use crate::internals::internal_animation_timeline::InternalAnimationTimeline;
use crate::internals::internal_gamepad::InternalGamepad;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::media_session::media_session::MediaSessionAction;
use crate::notifications_api::notification::Notification;
use crate::page::geolocation::EmulatedPositionData;
use crate::page::state::{PageState, PageStateRef};
use crate::page::text_services::{TextService, editing_services};
use crate::service_worker::service_worker::ServiceWorker;
use crate::streams::readable_stream::ReadableStream;
use crate::web_assembly::is_object_of_webassembly;
use crate::web_rtc::rtc_encoded_audio_frame::{self, RTCEncodedAudioFrame};
use crate::web_rtc::rtc_encoded_video_frame::{self, RTCEncodedVideoFrame};
use crate::webdriver::action_objects::ActionsOptions;
use crate::webdriver::element_references::get_or_create_a_reference;
use crate::webdriver::input_commands::{Completion, perform_actions, release_actions};
use crate::webdriver::json::{
    ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonNode, JsonNodeSteps, js_value_of_json_nodes, json_clone_steps,
    json_node_steps,
};
use crate::xhr::xml_http_request::XMLHttpRequest;
use libweb_rust::AnimationRecordRef;
use libweb_rust::dom::collection::has_valid_cache;
use libweb_rust::dom::node_directory::live_node_from_unique_id;
use libweb_rust::editing::document_editing::{EDITING_SERVICE_SPELL_CHECKING, EDITING_SERVICE_WRITING_SUGGESTIONS};
use libweb_rust::editing::spelling;
use libweb_rust::web_animations::{TimelineDescription, TimelineRecordRef, associated_animations, pseudo_element_name};

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum SpellingMenuItem {
    None,
    Guess,
    Ignore,
    Learn,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum InternalsNavigatorCompatibilityMode {
    Chrome,
    Gecko,
    Webkit,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum InternalsCSSOrigin {
    Author,
    User,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisplayListDumpFormat {
    Text,
    Jsonl,
}

pub(crate) struct StyleRecordsDumpOptions {
    pub(crate) custom_property_environments: bool,
    pub(crate) layout: bool,
    pub(crate) groups: bool,
}

pub(crate) struct DisplayListDumpOptions {
    pub(crate) owners: bool,
    pub(crate) text: bool,
    pub(crate) fonts: bool,
    pub(crate) record_ids: bool,
    pub(crate) chunks: bool,
    pub(crate) raw_node_indices: bool,
    pub(crate) format: DisplayListDumpFormat,
}

pub(crate) struct LayoutTraceOptions {
    pub(crate) tree_builds: bool,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum ScrollGesturePhase {
    None,
    Ongoing,
    Momentum,
    Ended,
}

#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum MouseEventThroughUIProcessType {
    Mousedown,
    Mouseup,
    Mousemove,
    Mouseleave,
}

pub(crate) struct WheelTicks {
    pub(crate) x: Option<f64>,
    pub(crate) y: Option<f64>,
}

pub(crate) struct InternalPointerInit {
    pub(crate) pointer_id: i32,
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) pressure: f32,
    pub(crate) tangential_pressure: f32,
    pub(crate) tilt_x: Option<i32>,
    pub(crate) tilt_y: Option<i32>,
    pub(crate) twist: i32,
    pub(crate) altitude_angle: Option<f64>,
    pub(crate) azimuth_angle: Option<f64>,
    pub(crate) pointer_type: Utf16String,
}

pub(crate) struct MouseEventThroughUIProcessOptions {
    pub(crate) pointer: Option<InternalPointerInit>,
    pub(crate) button: u16,
    pub(crate) buttons: Option<u16>,
    pub(crate) modifiers: u16,
    pub(crate) click_count: u16,
    pub(crate) locked_pointer_movement: Option<LockedPointerMovement>,
}

#[repr(C)]
pub(crate) struct LockedPointerMovement {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

pub(crate) struct InternalMediaSessionActionDetails {
    pub(crate) seek_offset: Option<f64>,
    pub(crate) seek_time: Option<f64>,
    pub(crate) fast_seek: Option<bool>,
}

unsafe extern "C" {
    /// Has the page client of the window make the request of a test with the arguments, AK::Utf16Strings that the
    /// caller gives up, and gives up the answer, an AK::Utf16String.
    fn web_page_client_make_request_for_testing(
        window: NonNull<c_void>,
        action: ak::Span<'_, u8>,
        arguments: ak::Span<'_, usize>,
    ) -> usize;

    /// Has the page client of the window make the request of a test that the browser answers later, with the action
    /// and the argument, AK::Utf16Strings that the caller gives up. The answer, an AK::Utf16String that the callee
    /// gives up, calls back with the cell, which lives until then.
    fn web_page_client_request_extension_change_for_testing(
        window: NonNull<c_void>,
        action: usize,
        argument: usize,
        cell: *mut c_void,
        on_answer: unsafe extern "C" fn(*mut c_void, usize),
    );

    /// The RealmExecutionContext cell of the realm that the window of the Internals object has in the world of the
    /// name, which the window keeps alive.
    fn web_internals_world_realm_execution_context(window: *mut c_void, world_name: usize) -> NonNull<c_void>;

    /// A classic script of the source, an AK::Utf16String that the caller gives up, of the realm, which the global
    /// object of the settings object has in a wrapper world other than the main one.
    fn web_internals_create_world_script(
        settings_object: *mut c_void,
        world_realm: *mut c_void,
        source: usize,
    ) -> NonNull<c_void>;

    /// Whether the wrappable is an event target that has pending activity in the window of the document, if it is not
    /// null, or else in the relevant global, the Window or WorkerGlobalScope of the realm of its wrapper.
    fn web_internals_has_pending_activity(
        wrappable: NonNull<c_void>,
        document: *mut c_void,
        relevant_global: NonNull<c_void>,
    ) -> bool;

    /// The HTML::Window of the HTML::WindowProxy, if it is not null, or else the wrappable if it is a Window, or null.
    fn web_internals_window_of(window_proxy: *mut c_void, wrappable: *mut c_void) -> *mut c_void;

    /// Whether the wrappable, a global object, is a Window whose associated document has been destroyed.
    fn web_internals_window_has_destroyed_document(global: NonNull<c_void>) -> bool;

    fn web_internals_compare_layout_tree_with_full_rebuild(
        window: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );

    /// Lends the scrolling state of the compositor to the steps, and returns the document that it names, if any.
    fn web_internals_compositor_scroll_state(
        window: *mut c_void,
        scroller: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );

    fn web_internals_take_input_trace(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_compositor_wheel_target_at(
        window: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_take_context_menu_request(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_active_media_session_state(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_now_playing_state_for_testing(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);

    fn web_internals_image_animation_state_for_url(
        exception: *mut HookException,
        window: *mut c_void,
        url: usize,
        context: *mut c_void,
        steps: JsonNodeSteps,
    ) -> bool;

    /// A reference to the text of the JSON value that the steps append.
    fn web_internals_json_text(context: *mut c_void, steps: JsonCloneSteps) -> usize;
    /// A reference to the text of what DevTools lists when an object is expanded, which the steps list: the names of
    /// its own properties, and if asked for, the class of its prototype.
    fn web_internals_devtools_properties_text(
        context: *mut c_void,
        steps: DevToolsPropertiesSteps,
        with_prototype: bool,
    ) -> usize;

    fn web_internals_mouse_down(
        window: *mut c_void,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
        buttons: Option<&u16>,
    );
    fn web_internals_mouse_up(window: *mut c_void, x: f64, y: f64, button: u16, modifiers: u16, buttons: u16);
    fn web_internals_mouse_move(window: *mut c_void, x: f64, y: f64, modifiers: u16, buttons: u16);
    fn web_internals_mouse_leave(window: *mut c_void);
    fn web_internals_mouse_cancel(window: *mut c_void);
    fn web_internals_click(window: *mut c_void, x: f64, y: f64, click_count: u16, button: u16, modifiers: u16);
    fn web_internals_click_and_hold(window: *mut c_void, x: f64, y: f64, click_count: u16, button: u16, modifiers: u16);
    fn web_internals_pinch(window: *mut c_void, x: f64, y: f64, scale_delta: f64, modifiers: u16);
    fn web_internals_pinch_through_ui_process(
        window: *mut c_void,
        x: f64,
        y: f64,
        scale_delta: f64,
        continues_gesture: bool,
    );
    fn web_internals_reset_zoom(window: *mut c_void);
    fn web_internals_send_text(window: *mut c_void, target: *mut c_void, text: usize, modifiers: u16);
    fn web_internals_send_text_through_ui_process(window: *mut c_void, text: usize);
    fn web_internals_send_key_through_ui_process(window: *mut c_void, key_name: usize, modifiers: u16);
    fn web_internals_send_key(
        window: *mut c_void,
        target: *mut c_void,
        key_name: usize,
        modifiers: u16,
        repeat_count: u32,
    );
    fn web_internals_send_key_at_position(
        window: *mut c_void,
        target: *mut c_void,
        position_key_name: usize,
        character: usize,
        modifiers: u16,
        unmodified_character: usize,
    );
    fn web_internals_send_text_editing_command(
        exception: *mut HookException,
        window: *mut c_void,
        target: *mut c_void,
        command_name: usize,
        extend_selection: bool,
    ) -> bool;
    fn web_internals_paste(window: *mut c_void, target: *mut c_void, text: usize);
    fn web_internals_commit_text(window: *mut c_void);
    fn web_internals_set_marked_text_from_input_method(window: *mut c_void, text: usize);
    fn web_internals_commit_text_from_input_method(
        window: *mut c_void,
        text: usize,
        replacement_start: i32,
        replacement_length: i32,
    );
    fn web_internals_unmark_text_from_input_method(window: *mut c_void);
    /// The labels of the datalist suggestions, an AK::Utf16String that the callee gives up.
    /// The labels of the items of the open select picker, an AK::Utf16String that the callee gives up.
    /// The hovered link, an AK::Utf16String that the callee gives up, or 0 for none.
    fn web_internals_hovered_link(window: *mut c_void) -> usize;
    /// The name of the current cursor, an AK::Utf16String that the callee gives up.
    fn web_internals_current_cursor(window: *mut c_void) -> usize;
    /// The color of the pixel of the cursor, an AK::Utf16String that the callee gives up, or 0 for none.
    fn web_internals_current_cursor_pixel(window: *mut c_void, x: i32, y: i32) -> usize;
    /// The rect of the drag image, an AK::Utf16String that the callee gives up, or 0 for none.
    fn web_internals_drag_image_rect(window: *mut c_void) -> usize;
    /// The color of the pixel of the drag image, an AK::Utf16String that the callee gives up, or 0 for none.
    fn web_internals_drag_image_pixel(window: *mut c_void, x: i32, y: i32) -> usize;
    /// The theme color, an AK::Utf16String that the callee gives up.
    fn web_internals_theme_color(window: *mut c_void) -> usize;
    /// The text a copy would place on the clipboard, an AK::Utf16String that the callee gives up.
    fn web_internals_selected_text_for_clipboard(window: *mut c_void) -> usize;
    fn web_internals_find_in_page(
        window: *mut c_void,
        query: usize,
        highlight_all: bool,
        case_sensitive: bool,
        dim_page: bool,
    );
    fn web_internals_find_in_page_next_match(window: *mut c_void);
    fn web_internals_find_in_page_end(window: *mut c_void);
    fn web_internals_is_dimmed_for_find_in_page(window: *mut c_void) -> bool;
    fn web_internals_set_clipboard_file(
        exception: *mut HookException,
        window: *mut c_void,
        name: usize,
        mime_type: usize,
        data: usize,
    ) -> bool;
    fn web_internals_set_clipboard_text(window: *mut c_void, text: usize);
    fn web_internals_simulate_drag_start(
        exception: *mut HookException,
        window: *mut c_void,
        x: f64,
        y: f64,
        mime_type: usize,
        contents: usize,
    ) -> bool;
    fn web_internals_simulate_drag_move(window: *mut c_void, x: f64, y: f64);
    fn web_internals_simulate_drop(window: *mut c_void, x: f64, y: f64);
    fn web_internals_set_accessibility_focus_target(element: *mut c_void);
    fn web_internals_set_accessibility_interested(window: *mut c_void);
    fn web_internals_set_listen_for_dom_mutations(window: *mut c_void);
    fn web_internals_clear_storage_for_testing(window: *mut c_void, kind: usize);
    fn web_internals_delete_all_cookies(window: *mut c_void) -> *mut c_void;
    safe fn web_internals_set_http_memory_cache_enabled(enabled: bool) -> bool;
    fn web_internals_remove_css_by_handle(window: *mut c_void, handle: u64) -> bool;
    fn web_internals_compiled_script_cache_contains(window: *mut c_void, url: usize) -> bool;
    fn web_internals_set_disk_cache_enabled_for_navigations(window: *mut c_void, enabled: bool) -> bool;
    fn web_internals_simulate_request_server_connection_loss(window: *mut c_void);
    fn web_internals_send_bad_ipc_message_for_testing(
        exception: *mut HookException,
        window: *mut c_void,
        kind: usize,
    ) -> bool;
    fn web_internals_set_content_blockers(exception: *mut HookException, window: *mut c_void, patterns: usize) -> bool;
    fn web_internals_set_site_compatibility_data(
        exception: *mut HookException,
        window: *mut c_void,
        source: usize,
    ) -> bool;
    fn web_internals_set_content_blocking_enabled(window: *mut c_void, enabled: bool);
    fn web_internals_get_echo_server_port() -> u16;
    fn web_internals_get_https_echo_server_port() -> u16;
    fn web_internals_set_hsts_policy(
        exception: *mut HookException,
        window: *mut c_void,
        domain: usize,
        max_age: u64,
        include_sub_domains: bool,
    ) -> bool;
    fn web_internals_ingest_hsts_header(
        exception: *mut HookException,
        window: *mut c_void,
        url: usize,
        header_value: usize,
    ) -> bool;
    fn web_internals_is_known_hsts_host(window: *mut c_void, domain: usize) -> *mut c_void;
    fn web_internals_copy_context_menu_image(window: *mut c_void);
    fn web_internals_toggle_media_context_menu_picture_in_picture(window: *mut c_void);
    fn web_internals_set_media_context_menu_playback_rate(window: *mut c_void, playback_rate: f64);
    fn web_internals_set_autoplay_policy(policy: usize);
    fn web_internals_picture_in_picture_window_state(window: *mut c_void) -> usize;
    safe fn web_internals_audio_capture_is_pending() -> bool;
    fn web_internals_media_element_is_fetching(element: *mut c_void) -> bool;
    fn web_internals_wait_for_media_session_artwork(window: *mut c_void) -> *mut c_void;
    fn web_internals_document_is_playing_audio(document: *mut c_void) -> bool;
    safe fn web_internals_camera_capture_stream_count() -> u32;
    fn web_internals_picture_in_picture_window_page_id(window: *mut c_void) -> u64;
    safe fn web_internals_audio_capture_stream_count() -> u64;
    fn web_internals_tab_audibility_transitions(
        window: *mut c_void,
        transitions: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, usize),
    );
    fn web_internals_media_element_video_sink_is_ticking(element: *mut c_void) -> bool;
    safe fn web_internals_disconnect_media_server();
    safe fn web_internals_disconnect_audio_server();
    fn web_internals_dump_layout_tree(node: *mut c_void) -> usize;
    fn web_internals_dump_gc_graph() -> usize;
    fn web_internals_heap_census() -> usize;
    fn web_internals_dump_session_history(window: *mut c_void) -> usize;
    fn web_internals_has_populated_document(window: *mut c_void, iframe: *mut c_void) -> bool;
    fn web_internals_documents_in_this_process(urls: *mut c_void, append: unsafe extern "C" fn(*mut c_void, usize));
    fn web_internals_flush_session_history_traversal_queue(window: *mut c_void) -> *mut c_void;
    fn web_internals_exhaust_navigation_rate_limit(window: *mut c_void);
    fn web_internals_document_source(document: *mut c_void) -> usize;
    fn web_internals_highlighted_source(document: *mut c_void) -> usize;
    fn web_internals_debugger_sources(
        document: *mut c_void,
        sources: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, usize),
    );
    fn web_internals_pump_gamepad_events(window: *mut c_void);
    safe fn web_internals_begin_rendering_trace();
    fn web_internals_take_rendering_trace() -> usize;
    fn web_internals_set_manual_rendering_opportunities(window: *mut c_void, enabled: bool);
    fn web_internals_inject_rendering_opportunity(
        window: *mut c_void,
        frame_time_ms: f64,
        cadence_ms: Option<&f64>,
        display_tick: bool,
    );
    fn web_internals_note_animated_content_moved_under_pointer(window: *mut c_void, frame_time_ms: f64);
    fn web_internals_queue_mouse_move(window: *mut c_void, x: f64, y: f64, buttons: u32) -> u64;
    fn web_internals_frame_scheduler_state() -> usize;
    fn web_internals_synchronize_compositor(window: *mut c_void);
    safe fn web_internals_hold_next_frame(layout: bool);
    fn web_internals_wheel_event_listener_state_generation(window: *mut c_void) -> u64;
    fn web_internals_compositor_animation_timers(
        window: *mut c_void,
        wakeup_is_armed: &mut bool,
        observation_is_armed: &mut bool,
    );
    fn web_internals_style_update_statistics(window: *mut c_void, statistics: &mut StyleUpdateStatistics);
    /// Hands `append` the active document of each local navigable of the document of the window and its descendants.
    fn web_internals_for_each_active_document_of_frames(
        window: *mut c_void,
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, NonNull<NodeCell>),
    );
    fn web_internals_last_frame_presented_by(document: *mut c_void) -> usize;
    fn web_internals_display_list_window_scroll_positions(document: *mut c_void) -> usize;
    fn web_internals_last_frame_keyboard_scroll_state_is_current(window: *mut c_void) -> bool;
    safe fn web_internals_release_held_frame();
    fn web_internals_rendering_update_holds_tasks_of(document: *mut c_void) -> bool;
    fn web_internals_update_compositor_animations(window: *mut c_void);
    fn web_internals_run_empty_animation_style_update_for_testing(window: *mut c_void) -> bool;
    fn web_internals_arm_compositor_animation_timers_for_testing(window: *mut c_void);
    fn web_internals_fire_compositor_animation_wakeup_for_testing(window: *mut c_void, frame_time_ms: f64);
    fn web_internals_force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(
        window: *mut c_void,
    );
    fn web_internals_request_reentrant_animation_style_flush_for_testing(window: *mut c_void, node: *mut c_void);
    fn web_internals_request_full_layout_tree_update(window: *mut c_void);
    fn web_internals_did_finish_test(window: *mut c_void, text: usize);
    fn web_internals_force_incompatible_visual_context_tree_rebuild(window: *mut c_void);
    fn web_internals_set_force_dark_enabled(window: *mut c_void, enabled: bool);
    fn web_internals_set_show_line_box_borders(window: *mut c_void, enabled: bool);
    fn web_internals_set_force_dark_thresholds(window: *mut c_void, foreground: i32, background: i32);
    fn web_internals_send_mismatched_visual_context_tree_update_to_compositor(window: *mut c_void);
    fn web_internals_load_reference_test_metadata(exception: *mut HookException, window: *mut c_void) -> bool;
    fn web_internals_has_pending_image_loads(window: *mut c_void) -> bool;
    fn web_internals_discard_pixels_of_still_images(window: *mut c_void, includes_needed_pixels: bool) -> u64;
    fn web_internals_set_delay_before_decoding_still_images_smaller(window: *mut c_void, milliseconds: u32);
    fn web_internals_describe_owners_of_visual_context_nodes(window: *mut c_void) -> u64;
    fn web_internals_begin_input_trace(window: *mut c_void);
    fn web_internals_record_display_list_for_testing(
        window: *mut c_void,
        paint_overlay: bool,
        cold: bool,
        finest_runs: bool,
    );
    fn web_internals_resize_window(window: *mut c_void, width: i32, height: i32);
    fn web_internals_headless(window: *mut c_void) -> bool;
    fn web_internals_screen_wake_lock_active(window: *mut c_void) -> bool;
    fn web_internals_needs_repaint(window: *mut c_void) -> bool;
    fn web_internals_needs_display_list_record(window: *mut c_void) -> bool;
    fn web_internals_update_style(window: *mut c_void);
    fn web_internals_set_user_style(window: *mut c_void, source: usize);
    fn web_internals_set_preferred_color_scheme(window: *mut c_void, color_scheme: usize);
    fn web_internals_set_page_focus(window: *mut c_void, has_focus: bool);
    safe fn web_internals_task_queue_length() -> u64;
    fn web_internals_canvas_color_scheme(window: *mut c_void) -> usize;
    fn web_internals_viewport_overflow_x(window: *mut c_void) -> usize;
    fn web_internals_dictionary_lookup_at(window: *mut c_void, x: f64, y: f64) -> usize;
    safe fn web_internals_gc();
    safe fn web_internals_disconnect_image_decoder();
    safe fn web_internals_release_memory();
    fn web_internals_gc_async(move_cells: bool, promise: *mut c_void);
    safe fn web_internals_worker_agent_count() -> u32;
    safe fn web_internals_network_body_pump_count() -> u32;
    safe fn web_internals_speculative_request_count() -> u64;
    fn web_internals_set_time_zone(
        exception: *mut HookException,
        time_zone: usize,
        previous_time_zone: &mut usize,
    ) -> bool;
    fn web_internals_generate_text_fragment_url(window: *mut c_void, range: *mut c_void, current_url: usize) -> usize;
    fn web_internals_current_caret_rect(window: *mut c_void) -> *mut c_void;
    fn web_internals_grant_transient_activation(window: *mut c_void);
    fn web_internals_set_blocks_pop_ups(window: *mut c_void, blocks: bool);
    fn web_internals_spoof_current_url(window: *mut c_void, url: usize);
    fn web_internals_spoof_current_origin_in_this_process(window: *mut c_void, url: usize);
    fn web_internals_spoof_current_url_in_this_process(window: *mut c_void, url: usize);
    safe fn web_internals_set_navigator_compatibility_mode(mode: InternalsNavigatorCompatibilityMode);
    fn web_internals_load_url(window: *mut c_void, url: usize);
    fn web_internals_has_cookie_for_url(
        exception: *mut HookException,
        window: *mut c_void,
        url: usize,
        name: usize,
        value: usize,
        has_cookie: &mut bool,
    ) -> bool;
    fn web_internals_set_environments_top_level_url(window: *mut c_void, url: usize);
    fn web_internals_request_permission(exception: *mut HookException, window: *mut c_void, name: usize)
    -> *mut c_void;
    fn web_internals_set_permission(window: *mut c_void, name: usize, state: usize) -> *mut c_void;
    fn web_internals_request_display_capture(
        exception: *mut HookException,
        window: *mut c_void,
        monitors: bool,
        windows: bool,
    ) -> *mut c_void;
    fn web_internals_advance_permission_clock(window: *mut c_void, milliseconds: u64) -> *mut c_void;
    fn web_internals_permission_cache_origins(strings: *mut c_void, append: unsafe extern "C" fn(*mut c_void, usize));
    fn web_internals_decoded_image_frame_size(image: *mut c_void) -> usize;
    fn web_internals_dispatch_user_activated_event(
        exception: *mut HookException,
        target: *mut c_void,
        event: &EventCell,
        dispatch_result: &mut bool,
    ) -> bool;
    fn web_internals_active_favicon(window: *mut c_void) -> *mut c_void;
    fn web_internals_image_request_urls(
        document: *mut c_void,
        strings: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, usize),
    );
    fn web_internals_insert_css(window: *mut c_void, css: usize, origin: InternalsCSSOrigin) -> u64;
    fn web_internals_remove_css(window: *mut c_void, css: usize, origin: InternalsCSSOrigin) -> bool;
    fn web_internals_dump_display_list(
        window: *mut c_void,
        owners: bool,
        text: bool,
        fonts: bool,
        record_ids: bool,
        chunks: bool,
        raw_node_indices: bool,
        jsonl: bool,
    ) -> usize;
    /// The dump of the display list as JSON lines, an AK::Utf16String that the callee gives up, and the ID of the
    /// document that it is of.
    fn web_internals_dump_display_list_for_changes(
        window: *mut c_void,
        raw_node_indices: bool,
        document_id: &mut i64,
    ) -> usize;
    fn web_internals_set_highlighted_node(window: *mut c_void, node: *mut c_void);
    fn web_internals_click_through_ui_process(window: *mut c_void, x: f64, y: f64, promise: *mut c_void);
    fn web_internals_mouse_event_through_ui_process(
        window: *mut c_void,
        r#type: MouseEventThroughUIProcessType,
        x: f64,
        y: f64,
        options: &MouseEventOptions<'_>,
        promise: *mut c_void,
    );
    /// Lends the JSON value that the text is to the steps, unless it is none.
    fn web_internals_lend_json(text: usize, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_wheel_through_ui_process(
        window: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        scroll_gesture_phase: ScrollGesturePhase,
        ticks_x: Option<&f64>,
        ticks_y: Option<&f64>,
        modifiers: u16,
        promise: *mut c_void,
    );
    fn web_internals_wheel(
        window: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        scroll_gesture_phase: ScrollGesturePhase,
        ticks_x: Option<&f64>,
        ticks_y: Option<&f64>,
        promise: *mut c_void,
    );
    fn web_internals_deliver_audio_frames(
        track: *mut c_void,
        sample_rate: u32,
        samples: ak::Span<'_, f32>,
        channels: u32,
    );
    fn web_internals_deliver_audio_frames_while_main_thread_is_blocked(
        track: *mut c_void,
        sample_rate: u32,
        samples: ak::Span<'_, f32>,
        channels: u32,
    );
    fn web_internals_create_encoded_video_track(
        exception: *mut HookException,
        media: ak::Span<'_, u8>,
        answers_key_frame_requests: bool,
    ) -> *mut c_void;
    fn web_internals_connect_virtual_gamepad(window: *mut c_void) -> *mut c_void;
    fn web_internals_trigger_now_playing_action_for_testing(
        window: *mut c_void,
        action: MediaSessionAction,
        seek_offset: Option<&f64>,
        seek_time: Option<&f64>,
        fast_seek: Option<&bool>,
    );
    fn web_internals_trigger_media_session_action(
        window: *mut c_void,
        action: MediaSessionAction,
        seek_offset: Option<&f64>,
        seek_time: Option<&f64>,
        fast_seek: Option<&bool>,
    );
    fn web_internals_create_stream_pulling_from_bytes(
        window: *mut c_void,
        bytes: ak::Span<'_, u8>,
        pull_size: u32,
    ) -> *mut c_void;
}

/// The report that the given C++ function lends, as a script reads it, whose objects have the prototype, with the
/// result of the function. The unique ID of a node at one of the node keys of the report, or of an item of it, stands
/// for the node, which C++ keeps alive while it lends the report.
pub(crate) fn report_value<R>(
    cx: &BrandedCallContext<'_>,
    prototype: Option<Gc<Object>>,
    node_keys: &[&str],
    lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R,
) -> (Value, R) {
    let (report, result) = lent_report(cx, prototype, node_keys, lend);
    (report.expect("C++ lends the report"), result)
}

/// As report_value(), but for a C++ function that may lend no report.
fn lent_report<R>(
    cx: &BrandedCallContext<'_>,
    prototype: Option<Gc<Object>>,
    node_keys: &[&str],
    lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R,
) -> (Option<Value>, R) {
    let vm = cx.vm();
    let realm = cx.realm();
    let mut report = None;
    let mut steps = |nodes: &[JsonNode<'_>]| {
        let value = js_value_of_json_nodes(vm, realm, nodes, prototype);
        if !node_keys.is_empty() && value.is_object() {
            let object = value.as_object();
            if object.is_array_exotic_object() {
                let length = get_own(cx, object, const { &PropertyKey::from_constant_string("length") }).as_f64();
                for index in 0..length as u64 {
                    let item = get_own(cx, object, &PropertyKey::from_number(index));
                    replace_node_ids(cx, item.as_object(), node_keys);
                }
            } else {
                replace_node_ids(cx, object, node_keys);
            }
        }
        report = Some(value);
    };
    let (context, steps) = json_node_steps(&mut steps);
    let result = lend(context, steps);
    (report, result)
}

/// The report that the given C++ function lends, as a script reads it: made of objects without a prototype, with the
/// result of the function.
fn report<R>(cx: &BrandedCallContext<'_>, lend: impl FnOnce(*mut c_void, JsonNodeSteps) -> R) -> (Gc<Object>, R) {
    let (report, result) = report_value(cx, None, &[], lend);
    (report.as_object(), result)
}

/// The value of a property of an object of a report, which reading does not run script.
fn get_own(cx: &BrandedCallContext<'_>, object: Gc<Object>, key: &PropertyKey) -> Value {
    object
        .get(cx.vm(), key)
        .expect("Get does not throw on the objects of a report")
}

/// Replaces the unique ID of a node at each of the keys of the object of a report with the node, or with null if the
/// node is gone.
fn replace_node_ids(cx: &BrandedCallContext<'_>, object: Gc<Object>, node_keys: &[&str]) {
    for key in node_keys {
        let key = PropertyKey::from_utf8(key);
        let node_id = get_own(cx, object, &key);
        if !node_id.is_number() {
            continue;
        }
        let node = node_with_id_or_null(cx, node_id.as_f64() as i64);
        object
            .create_data_property_or_throw(cx.vm(), &key, node)
            .expect("CreateDataPropertyOrThrow does not throw on the objects of a report");
    }
}

/// The object of a report, which is of the realm of the call, as a value of its world.
fn of_world_of_call<'w>(cx: &BrandedCallContext<'w>, report: Gc<Object>) -> world::Value<'w> {
    Value::from_object(report).to_world_value(cx)
}

/// The scrolling state that the JSON is, as a script reads it.
fn scrolling_state_of_json(cx: &BrandedCallContext<'_>, json: &str) -> Gc<Object> {
    let json = Utf16String::from_utf8(json);
    // SAFETY: The text is lent for the call, which the steps outlive.
    let (report, ()) = report(cx, |context, steps| unsafe {
        web_internals_lend_json(json.raw_identity(), context, steps);
    });
    report
}

/// A scrolling state report as a script reads it, with the document that its documentID names, if it is still around.
fn with_document_of_scrolling_state(cx: &BrandedCallContext<'_>, report: Gc<Object>) -> Gc<Object> {
    let document_id = get_own(cx, report, &PropertyKey::from_utf8("documentID"));
    let document = document_id
        .is_number()
        .then(|| node_with_id_or_null(cx, document_id.as_f64() as i64));
    define_on_report(cx, report, "document", document.unwrap_or(Value::NULL));
    report
}

/// Defines a property of an object of a report.
fn define_on_report(cx: &BrandedCallContext<'_>, object: Gc<Object>, name: &str, value: Value) {
    object
        .create_data_property_or_throw(cx.vm(), &PropertyKey::from_utf8(name), value)
        .expect("CreateDataPropertyOrThrow does not throw on the objects of a report");
}

fn js_text(cx: &BrandedCallContext<'_>, text: &str) -> Value {
    Value::from_string(PrimitiveString::create(cx.vm(), Utf16String::from_utf8(text)))
}

/// An object of a report with the names and the numbers as its properties.
fn report_of_numbers<'a>(cx: &BrandedCallContext<'_>, numbers: impl IntoIterator<Item = (&'a str, u64)>) -> Gc<Object> {
    let object = Object::create(cx.vm(), cx.realm(), None);
    for (name, value) in numbers {
        define_on_report(cx, object, name, Value::from_f64(value as f64));
    }
    object
}

/// The node with the unique ID, or null if it is gone.
fn node_with_id_or_null(cx: &BrandedCallContext<'_>, node_id: i64) -> Value {
    match live_node_from_unique_id(cx, node_id) {
        // SAFETY: The node directory names only live nodes.
        Some(node) => Value::from_object(wrap_node_in_realm(cx.realm(), unsafe { node.as_ref() })),
        None => Value::NULL,
    }
}

/// The keys of the input hooks' reports whose values are nodes.
const INPUT_NODE_KEYS: &[&str] = &["scroller", "target", "document"];

/// The state of a media session as a script reads it, made of ordinary objects, or null.
fn media_session_state(cx: &BrandedCallContext<'_>, lend: impl FnOnce(*mut c_void, JsonNodeSteps)) -> Value {
    let prototype = cx.realm().intrinsics().object_prototype(cx.vm());
    report_value(cx, Some(prototype), &[], lend).0
}

/// The objects that the DevTools methods keep.
#[derive(Default, Trace)]
struct DevToolsObjects {
    /// The objects of the latest devtoolsGrip() or devtoolsProperties().
    object_table: OwnedObjectTable,
    /// The objects of the messages of devtoolsLog() and devtoolsLogTable(), as for a document's console.
    logged_objects: LoggedObjects,
}

/// The text of the JSON value.
fn json_text(json: &Json) -> Utf16String {
    let mut append = |builder: &JsonBuilder, _: &ErrorSlot| {
        json.append_to(builder);
        true
    };
    let (context, steps) = json_clone_steps(&mut append);
    // SAFETY: The steps outlive the call, and C++ transfers a reference to the string.
    unsafe { Utf16String::from_raw_owned(web_internals_json_text(context, steps)) }
}

/// The steps that list the prototype and the own properties of an object into the result given their context.
type DevToolsPropertiesSteps = unsafe extern "C" fn(*mut c_void, &DebuggerObjectProperties) -> PropertiesError;

/// What DevTools lists when an object is expanded, which the steps list into the result.
fn properties_text<F: FnMut(&DebuggerObjectProperties) -> PropertiesError>(
    mut steps: F,
    with_prototype: bool,
) -> Utf16String {
    unsafe extern "C" fn run_steps<F: FnMut(&DebuggerObjectProperties) -> PropertiesError>(
        context: *mut c_void,
        result: &DebuggerObjectProperties,
    ) -> PropertiesError {
        // SAFETY: The context is the steps, which outlive the call.
        let steps = unsafe { &mut *context.cast::<F>() };
        steps(result)
    }
    let context = core::ptr::from_mut(&mut steps).cast();
    // SAFETY: The steps outlive the call, and C++ transfers a reference to the string.
    unsafe {
        Utf16String::from_raw_owned(web_internals_devtools_properties_text(
            context,
            run_steps::<F>,
            with_prototype,
        ))
    }
}

/// The HTML::Window of the object, a WindowProxy or a Window, if it has one.
fn window_of_object(object: Gc<Object>) -> Option<NonNull<c_void>> {
    let window_proxy = window_proxy_from_object(object).map_or(core::ptr::null_mut(), window_proxy_cell);
    let wrappable = wrappable_of(&object).map_or(core::ptr::null_mut(), NonNull::as_ptr);
    // SAFETY: The object keeps its WindowProxy or its wrappable alive.
    NonNull::new(unsafe { web_internals_window_of(window_proxy, wrappable) })
}

/// The timers of the window of the object, a WindowProxy or a Window, if it has one that armed any.
fn timers_of_window_object(vm: &Vm, object: Gc<Object>) -> Option<GlobalTimersRef> {
    let window = window_of_object(object)?;
    // SAFETY: The object keeps its window alive.
    timers_of_window_if_any(vm, &unsafe { CppWindow::from_raw(window.as_ptr()) })
}

/// The timers of the Window of the Internals object.
fn timers_of_internals_window(cx: &BrandedCallContext<'_>) -> GlobalTimersRef {
    // NB: The realm of the call is that of the Internals object, whose relevant global object is its window.
    let vm = cx.vm();
    timers_of(vm, settings_object_of_realm(vm, cx.realm()).global_object())
}

/// Defines the internals property of the global object of the realm, a Window, whose value is a new Internals object.
pub(crate) fn define_internals_property(realm: Gc<Realm>) {
    let vm = Vm::of_this_thread();
    let window = window_from_global_object(realm.global_object()).expect("the global object of the realm is a Window");
    let internals = allocate(vm, |_| Internals {
        window,
        actions_running: Cell::new(false),
        pending_action_test_result: RefCell::default(),
        display_list_dump_for_changes: RefCell::default(),
        gamepads: GcRefCell::default(),
        devtools_objects: DevToolsObjects::default(),
    });
    let wrapper = with_call_context(vm, realm, |cx| wrap(cx, internals));
    realm.global_object().define_direct_property(
        vm,
        &PropertyKey::from_utf8("internals"),
        Value::from_object(wrapper),
        DEFAULT_ATTRIBUTES,
    );
}

/// The associated Document of the window of the Internals object.
fn associated_document<'c>(cx: &'c BrandedCallContext<'_>) -> &'c NodeCell {
    // SAFETY: The window keeps its associated Document alive across the call.
    unsafe {
        &*realm_window_associated_document(cx.realm())
            .cast_const()
            .cast::<NodeCell>()
    }
}

fn node_of(node: &CppInterface) -> &NodeCell {
    // SAFETY: The IDL names the interface of a node where this is used, and the wrapper keeps the node alive.
    unsafe { node.cell_ptr().cast::<NodeCell>().as_ref() }
}

fn document(cx: &BrandedCallContext<'_>) -> CppDocument {
    // SAFETY: The window keeps its associated Document alive.
    unsafe { CppDocument::from_raw(realm_window_associated_document(cx.realm())) }
}

fn font_computer(cx: &BrandedCallContext<'_>) -> FontComputerRef {
    document(cx).font_computer()
}

/// The time `frame_time_ms` milliseconds after the time origin of the window of the Internals object, in nanoseconds.
fn frame_time_nanoseconds(cx: &BrandedCallContext<'_>, frame_time_ms: f64) -> i64 {
    let frame_time = settings_object_of_realm(cx.vm(), cx.realm()).time_origin() + frame_time_ms;
    (frame_time * 1_000_000.0) as i64
}

/// The Window of the Internals object, as the start of its cell.
fn window(cx: &BrandedCallContext<'_>) -> NonNull<c_void> {
    window_cell_of_global_object(cx.realm().global_object())
        .expect("the global object of the realm is a Window")
        .cast()
}

/// The text of a number or a boolean that a request of a test takes as an argument.
fn text(value: impl Display) -> Utf16String {
    Utf16String::from_utf8(&value.to_string())
}

/// Has the browser carry out the request of a test, named by the action, with the arguments, and gives its answer, see
/// PageClient::page_did_make_request_for_testing().
fn request<const N: usize>(cx: &BrandedCallContext<'_>, action: &str, arguments: [Utf16String; N]) -> Utf16String {
    let arguments = arguments.map(Utf16String::into_raw);
    // SAFETY: The window is live, the callee takes the arguments, and it gives up the answer.
    unsafe {
        Utf16String::from_raw_owned(web_page_client_make_request_for_testing(
            window(cx),
            ak::Span::new(action.as_bytes()),
            ak::Span::new(&arguments),
        ))
    }
}

/// A promise in the realm of the window of the Internals object that the answer of the browser to a request of a test
/// resolves, with an execution context of that realm on the stack.
#[derive(Clone, Trace)]
pub(crate) struct PendingAnswer {
    realm: Gc<Realm>,
    promise: StoredPromise,
}

static PENDING_ANSWER_CLASS: EmbedderClass<PendingAnswer> = EmbedderClass::new("PendingAnswer");

impl EmbedderValue for PendingAnswer {
    const CLASS: &'static EmbedderClass<Self> = &PENDING_ANSWER_CLASS;
}

impl PendingAnswer {
    fn new(cx: &BrandedCallContext<'_>) -> Self {
        // SAFETY: The window is live.
        let realm = unsafe { principal_realm_of_window(window(cx)) };
        Self {
            realm,
            promise: StoredPromise::create(cx.vm(), realm),
        }
    }

    pub(crate) fn resolve(&self, vm: &Vm, answer: impl ToWorldValue) {
        with_temporary_execution_context(self.realm, || self.promise.resolve(vm, answer));
    }
}

unsafe extern "C" fn did_answer(pending: *mut c_void, answer: usize) {
    // SAFETY: LibWeb passes the cell that ask() made, which it kept alive, and gives up the answer.
    let (vm, pending, answer) = unsafe {
        (
            vm_of_cell(pending),
            &*pending.cast::<EmbedderCell<PendingAnswer>>(),
            Utf16String::from_raw_owned(answer),
        )
    };
    pending.resolve(vm, answer);
}

/// Has the browser carry out the request of a test that it answers later, and gives the promise that its answer
/// resolves, as script of the world of the call sees it, see PageClient::page_did_request_extension_change_for_testing().
fn ask<'w>(cx: &BrandedCallContext<'w>, action: &str, argument: Utf16String) -> world::Promise<'w> {
    ask_with_action(cx, Utf16String::from_utf8(action), argument)
}

fn ask_with_action<'w>(cx: &BrandedCallContext<'w>, action: Utf16String, argument: Utf16String) -> world::Promise<'w> {
    let pending = PendingAnswer::new(cx);
    let promise = pending.promise;
    let pending = PENDING_ANSWER_CLASS.allocate(cx.vm(), |_| pending);
    // SAFETY: The window and the cell are live, the callee takes the strings, and the function that it hands the page
    //         client keeps the cell alive until the answer calls back.
    unsafe {
        web_page_client_request_extension_change_for_testing(
            window(cx),
            action.into_raw(),
            argument.into_raw(),
            pending.as_ptr().cast(),
            did_answer,
        );
    }
    promise.load(cx)
}

/// The state of the page of the window of the Internals object.
fn page(cx: &BrandedCallContext<'_>) -> PageStateRef {
    PageState::of_document(&document(cx))
}

/// The promise that the steps resolve, which `wait` holds on to until then.
fn promise_of_steps<'w>(cx: &BrandedCallContext<'w>, wait: impl FnOnce(OnceSteps)) -> world::Promise<'w> {
    let pending = PendingAnswer::new(cx);
    let promise = pending.promise;
    wait(OnceSteps::new(cx.vm(), pending, |vm, pending| {
        pending.resolve(vm, Value::UNDEFINED);
    }));
    promise.load_as_operation_result(cx)
}

fn text_service_settled<'w>(cx: &BrandedCallContext<'w>, service: TextService) -> world::Promise<'w> {
    promise_of_steps(cx, |steps| page(cx).when_settled(cx.vm(), service, steps))
}

/// The promise that the answer to a request of a text service resolves, if the page has the service.
fn ask_text_service<'w>(
    cx: &BrandedCallContext<'w>,
    is_available: bool,
    error: &str,
    ask: impl FnOnce(PageStateRef, PendingAnswer),
) -> world::Promise<'w> {
    let pending = PendingAnswer::new(cx);
    let promise = pending.promise;
    if is_available {
        ask(page(cx), pending);
    } else {
        promise.reject(cx.vm(), Utf16String::from_utf8(error));
    }
    promise.load_as_operation_result(cx)
}

/// Runs steps of the Internals object that can throw, which put what they threw into the slot.
fn run_internals_steps(
    cx: &BrandedCallContext<'_>,
    steps: impl FnOnce(*mut HookException) -> bool,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    if steps(&raw mut exception) {
        return Ok(());
    }
    Err(hook_exception(cx.vm(), &mut exception))
}

/// The string of the raw word, whose reference passes to the caller, or null for 0.
///
/// # Safety
///
/// `raw` must be 0 or the raw word of a string whose reference the caller owns.
unsafe fn nullable_string(raw: usize) -> Option<Utf16String> {
    // SAFETY: A raw word other than zero is that of a string whose reference passes to the caller.
    (raw != 0).then(|| unsafe { Utf16String::from_raw_owned(raw) })
}

/// The promise that C++ returns, as the result of an operation.
fn cpp_promise<'w>(cx: &BrandedCallContext<'w>, promise: *mut c_void) -> world::Promise<'w> {
    // SAFETY: C++ returns a live promise.
    cx.operation_promise(promise_object(unsafe { promise_from_abi(promise) }))
}

/// Appends a string that C++ gives up to a vector of strings.
unsafe extern "C" fn append_string(strings: *mut c_void, string: usize) {
    // SAFETY: The context is a vector of strings, and C++ gives up the string.
    unsafe { (*strings.cast::<Vec<Utf16String>>()).push(Utf16String::from_raw_owned(string)) };
}

/// The members of a MouseEventThroughUIProcessOptions, laid out as MouseEventOptions in Internals.cpp.
#[repr(C)]
struct MouseEventOptions<'a> {
    button: u16,
    modifiers: u16,
    click_count: u16,
    buttons: Option<&'a u16>,
    locked_pointer_movement: Option<&'a LockedPointerMovement>,
    pointer: Option<&'a PointerInit<'a>>,
}

/// The members of an InternalPointerInit, laid out as PointerInit in Internals.cpp.
#[repr(C)]
struct PointerInit<'a> {
    pointer_id: i32,
    twist: i32,
    width: f64,
    height: f64,
    pressure: f32,
    tangential_pressure: f32,
    tilt_x: Option<&'a i32>,
    tilt_y: Option<&'a i32>,
    altitude_angle: Option<&'a f64>,
    azimuth_angle: Option<&'a f64>,
    pointer_type: usize,
}

/// The statistics of the style updates of a document, laid out as InternalsStyleUpdateStatistics in Internals.cpp.
#[repr(C)]
#[derive(Default)]
struct StyleUpdateStatistics {
    reaction_batch_runs: u64,
    reaction_elements: u64,
    published_reactions: u64,
    transaction_setups: u64,
    transaction_setup_microseconds: u64,
    update_microseconds: u64,
    submission_microseconds: u64,
    bridge_microseconds: u64,
    apply_microseconds: u64,
    remainder_microseconds: u64,
}

struct DisplayListDumpForChanges {
    document_id: i64,
    jsonl: Utf16String,
}

#[derive(Trace)]
pub(crate) struct Internals {
    window: CppWindow,
    #[gc(untraced)]
    actions_running: Cell<bool>,
    #[gc(untraced)]
    pending_action_test_result: RefCell<Option<Utf16String>>,
    #[gc(untraced)]
    display_list_dump_for_changes: RefCell<Option<DisplayListDumpForChanges>>,
    gamepads: GcRefCell<Vec<Ref<InternalGamepad>>>,
    devtools_objects: DevToolsObjects,
}

impl Wrappable for Internals {}

impl Internals {
    pub(crate) fn compare_layout_tree_with_full_rebuild<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        let (report, ()) = report(cx, |context, steps| unsafe {
            web_internals_compare_layout_tree_with_full_rebuild(window, context, steps);
        });
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn style_engine_counters<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let counters = render_state_testing::style_engine_counters(&*cx, associated_document(cx));
        let mut statistics = StyleUpdateStatistics::default();
        // SAFETY: The window is live.
        unsafe { web_internals_style_update_statistics(self.window.as_ptr(), &mut statistics) };
        let statistics = [
            ("styleEngineReactionBatchRuns", statistics.reaction_batch_runs),
            ("styleEngineReactionElements", statistics.reaction_elements),
            ("styleEnginePublishedReactions", statistics.published_reactions),
            ("styleEngineTransactionSetups", statistics.transaction_setups),
            (
                "styleEngineTransactionSetupMicroseconds",
                statistics.transaction_setup_microseconds,
            ),
            ("styleUpdateMicroseconds", statistics.update_microseconds),
            ("styleUpdateSubmissionMicroseconds", statistics.submission_microseconds),
            ("styleUpdateBridgeMicroseconds", statistics.bridge_microseconds),
            ("styleUpdateApplyMicroseconds", statistics.apply_microseconds),
            ("styleUpdateRemainderMicroseconds", statistics.remainder_microseconds),
        ];
        let report = report_of_numbers(cx, counters.into_iter().chain(statistics));
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn style_memory_report<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let document = associated_document(cx);
        let memory = render_state_testing::style_memory(&*cx, document);
        // NB: A CSS animation or transition only has an object once script asks for it.
        let animation_objects = associated_animations(&*cx, document, true)
            .iter()
            .filter_map(existing_animation_object)
            .map(Animation::memory_size)
            .sum();
        let owners = memory.owners.into_iter().chain([
            ("cppInstalledStyles", memory.installed_styles),
            ("animationObjects", animation_objects),
            ("animationRecords", memory.animation_records),
        ]);
        let owners = report_of_numbers(cx, owners.map(|(name, bytes)| (name, bytes as u64)));
        let report = Object::create(cx.vm(), cx.realm(), None);
        define_on_report(cx, report, "owners", Value::from_object(owners));
        define_on_report(cx, report, "elements", Value::from_f64(memory.elements as f64));
        define_on_report(
            cx,
            report,
            "styledElements",
            Value::from_f64(memory.styled_elements as f64),
        );
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn layout_memory_report<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let memory = render_state_testing::layout_memory(&*cx, associated_document(cx));
        let owners = memory.owners.into_iter().map(|(name, bytes)| (name, bytes as u64));
        let owners = report_of_numbers(cx, owners);
        let report = Object::create(cx.vm(), cx.realm(), None);
        define_on_report(cx, report, "owners", Value::from_object(owners));
        define_on_report(cx, report, "slots", Value::from_f64(memory.slots as f64));
        define_on_report(cx, report, "liveRows", Value::from_f64(memory.live_rows as f64));
        define_on_report(cx, report, "layoutNodes", Value::from_f64(memory.layout_nodes as f64));
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn compositor_scroll_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        scroller: Option<CppInterface>,
    ) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        let scroller = scroller.map_or(core::ptr::null_mut(), |scroller| scroller.cell().as_ptr());
        // SAFETY: The window and the scroller are live, and the steps outlive the call.
        let (report, ()) = lent_report(cx, None, &[], |context, steps| unsafe {
            web_internals_compositor_scroll_state(window, scroller, context, steps);
        });
        let report = match report {
            Some(report) => report.as_object(),
            None => scrolling_state_of_json(cx, &render_state_testing::empty_async_scrolling_state()),
        };
        Ok(of_world_of_call(cx, with_document_of_scrolling_state(cx, report)))
    }

    pub(crate) fn recorded_async_scrolling_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Value<'w>> {
        let state = render_state_testing::recorded_async_scrolling_state(&*cx, associated_document(cx));
        let report = scrolling_state_of_json(cx, &state);
        Ok(of_world_of_call(cx, with_document_of_scrolling_state(cx, report)))
    }

    pub(crate) fn take_input_trace<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        let (report, ()) = report_value(cx, None, INPUT_NODE_KEYS, |context, steps| unsafe {
            web_internals_take_input_trace(window, context, steps);
        });
        Ok(report.to_world_value(cx))
    }

    pub(crate) fn compositor_wheel_target_at<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        let (report, ()) = report_value(cx, None, INPUT_NODE_KEYS, |context, steps| unsafe {
            web_internals_compositor_wheel_target_at(window, x, y, delta_x, delta_y, context, steps);
        });
        Ok(report.to_world_value(cx))
    }

    pub(crate) fn recorded_display_list_wheel_target_at<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> WebIdlResult<world::Value<'w>> {
        // SAFETY: The window is live.
        let generation = unsafe { web_internals_wheel_event_listener_state_generation(self.window.as_ptr()) };
        let route = render_state_testing::recorded_display_list_wheel_route(
            &*cx,
            associated_document(cx),
            generation,
            (x, y),
            (delta_x, delta_y),
        );
        let (decision, scroller, document_id) = match route {
            Some(FirstWheelStepRouteForTesting { route, document_id }) => (route.decision, route.scroller, document_id),
            None => (InputRoutingDecision::NoAsyncScrollingState, None, None),
        };
        let node_or_null = |id: Option<UniqueNodeId>| id.map_or(Value::NULL, |id| node_with_id_or_null(cx, id.0));
        let report = Object::create(cx.vm(), cx.realm(), None);
        define_on_report(cx, report, "decision", js_text(cx, &decision.name()));
        define_on_report(
            cx,
            report,
            "scroller",
            node_or_null(scroller.map(|scroller| scroller.node_id)),
        );
        if let Some(scroller) = scroller.filter(|scroller| scroller.kind == AsyncScrollNodeKind::PseudoElement) {
            let name = pseudo_element_name(scroller.pseudo_element_type);
            define_on_report(cx, report, "scrollerPseudoElement", js_text(cx, name));
        }
        define_on_report(cx, report, "document", node_or_null(document_id));
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn take_context_menu_request<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<Option<world::Value<'w>>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        let (report, ()) = report_value(cx, None, &["target"], |context, steps| unsafe {
            web_internals_take_context_menu_request(window, context, steps);
        });
        Ok(report.is_object().then(|| report.to_world_value(cx)))
    }

    pub(crate) fn active_media_session_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        Ok(media_session_state(cx, |context, steps| unsafe {
            web_internals_active_media_session_state(window, context, steps);
        })
        .to_world_value(cx))
    }

    pub(crate) fn now_playing_state_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Value<'w>> {
        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the steps outlive the call.
        Ok(media_session_state(cx, |context, steps| unsafe {
            web_internals_now_playing_state_for_testing(window, context, steps);
        })
        .to_world_value(cx))
    }

    pub(crate) fn hit_test<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        x: f64,
        y: f64,
    ) -> WebIdlResult<Option<world::Value<'w>>> {
        let position = CssPixelPoint {
            x: CssPixels::nearest_value_for(x),
            y: CssPixels::nearest_value_for(y),
        };
        let document = document(cx);
        // NB: The layout tree that is hit tested may not have been built yet.
        if !pointer_input::update_layout(&*cx, document.cell()) {
            return Ok(None);
        }
        let Some(hit) = pointer_input::hit_test(&*cx, document.cell(), position, None) else {
            return Ok(None);
        };
        let vm = cx.vm();
        // SAFETY: The node that was hit is live.
        let node = hit.node.map_or(Value::NULL, |node| {
            Value::from_object(wrap_node_in_realm(cx.realm(), unsafe { node.as_ref() }))
        });
        let report = Object::create(vm, cx.realm(), None);
        for (name, value) in [
            ("node", node),
            ("indexInNode", Value::from_f64(hit.index_in_node as f64)),
        ] {
            report
                .create_data_property_or_throw(vm, &PropertyKey::from_utf8(name), value)
                .expect("CreateDataPropertyOrThrow does not throw on a new ordinary object");
        }
        Ok(Some(of_world_of_call(cx, report)))
    }

    pub(crate) fn image_animation_state_for_url<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        url: UsvString,
    ) -> WebIdlResult<world::Value<'w>> {
        let url = Utf16String::from(url);
        let window = self.window.as_ptr();
        let mut exception = HookException::new();
        // SAFETY: The window is live, the slot holds no exception, the URL is lent for the call, and the steps
        // outlive the call.
        let (report, succeeded) = lent_report(cx, None, &[], |context, steps| unsafe {
            web_internals_image_animation_state_for_url(&raw mut exception, window, url.raw_identity(), context, steps)
        });
        if !succeeded {
            return Err(hook_exception(cx.vm(), &mut exception));
        }
        Ok(report.expect("C++ lends the report").to_world_value(cx))
    }

    /// The grip that the DevTools console shows for a value, from a new table.
    pub(crate) fn devtools_grip<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        value: world::Value<'w>,
    ) -> WebIdlResult<Utf16String> {
        let value = value.raw();
        let vm = cx.vm();
        let devtools_objects = &self.devtools_objects;
        devtools_objects.object_table.clear();
        Ok(json_text(&devtools_objects.object_table.grip(vm, value)))
    }

    /// What DevTools lists when an object is expanded: the names of its own properties, and the class of its prototype.
    pub(crate) fn devtools_properties<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        value: world::Value<'w>,
    ) -> WebIdlResult<Utf16String> {
        let Some(object) = value.as_object() else {
            return Ok(Utf16String::from_utf8("not an object"));
        };
        let object = object.raw();
        let vm = cx.vm();
        let devtools_objects = &self.devtools_objects;
        devtools_objects.object_table.clear();
        Ok(properties_text(
            |result| {
                devtools_objects
                    .object_table
                    .properties_for_new_object(vm, object, result)
            },
            true,
        ))
    }

    /// The grips that the DevTools console shows for the arguments of one logged message. The objects stay in the same
    /// table across calls, as they do for a document's console.
    pub(crate) fn devtools_log(
        &self,
        cx: &mut BrandedCallContext<'_>,
        arguments: MarkedVec<'_, StoredValue>,
    ) -> WebIdlResult<Utf16String> {
        let vm = cx.vm();
        let devtools_objects = &self.devtools_objects;
        let grips = devtools_objects
            .logged_objects
            .serialize_message_arguments(vm, StoredValue::raw_values(&arguments.values()));
        Ok(json_text(&Json::Array(grips)))
    }

    /// The names of the own properties of a logged object, if it's still kept.
    pub(crate) fn devtools_logged_properties(
        &self,
        cx: &BrandedCallContext<'_>,
        object_id: u64,
    ) -> WebIdlResult<Utf16String> {
        let vm = cx.vm();
        let devtools_objects = &self.devtools_objects;
        if !devtools_objects.logged_objects.contains(object_id) {
            return Ok(Utf16String::from_utf8("not kept"));
        }
        Ok(properties_text(
            |result| {
                devtools_objects
                    .logged_objects
                    .properties_for_object(vm, object_id, result)
                    .unwrap_or(PropertiesError::UnknownObject)
            },
            false,
        ))
    }

    /// The arguments of a console.table() message, from the rows and columns that the console made of the data.
    pub(crate) fn devtools_log_table<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        table_data: world::Object<'w>,
    ) -> WebIdlResult<Utf16String> {
        let table_data = table_data.raw();
        let vm = cx.vm();
        let devtools_objects = &self.devtools_objects;
        let arguments = devtools_objects
            .logged_objects
            .serialize_console_table_arguments(vm, table_data);
        Ok(json_text(&Json::Array(arguments)))
    }

    /// A new RTCEncodedAudioFrame whose data is a new ArrayBuffer of the bytes, without a connection that sends it.
    pub(crate) fn create_encoded_audio_frame(
        &self,
        cx: &BrandedCallContext<'_>,
        bytes: Vec<u8>,
    ) -> WebIdlResult<Ref<RTCEncodedAudioFrame>> {
        Ok(rtc_encoded_audio_frame::create_frame_of_bytes(
            cx.vm(),
            cx.realm(),
            &bytes,
        ))
    }

    /// A new RTCEncodedVideoFrame whose data is a new ArrayBuffer of the bytes, without a connection that sends it.
    pub(crate) fn create_encoded_video_frame(
        &self,
        cx: &BrandedCallContext<'_>,
        bytes: Vec<u8>,
    ) -> WebIdlResult<Ref<RTCEncodedVideoFrame>> {
        Ok(rtc_encoded_video_frame::create_frame_of_bytes(
            cx.vm(),
            cx.realm(),
            &bytes,
        ))
    }

    /// Whether the object is a wrapper that is preserved, so that it lives as long as the object it wraps.
    pub(crate) fn wrapper_is_preserved<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
    ) -> WebIdlResult<bool> {
        Ok(crate::bindings::wrapper::wrapper_is_preserved(cx.vm(), object.raw()))
    }

    /// Clears the binding of the variable and has the next collection treat its current cell as garbage. This finds only
    /// bindings of environments, not values that the bytecode generator keeps in optimized locals or registers.
    pub(crate) fn set_long_stack_traces_enabled(&self, cx: &BrandedCallContext<'_>, enabled: bool) -> WebIdlResult<()> {
        cx.vm().set_keeps_long_stack_traces(enabled);
        Ok(())
    }

    pub(crate) fn mark_as_garbage(&self, cx: &BrandedCallContext<'_>, variable_name: Utf16String) -> WebIdlResult<()> {
        let vm = cx.vm();
        let variable_name = Utf16FlyString::from_utf16_string(&variable_name);

        // NB: A native function has no lexical environment, so the binding resolves in that of the nearest execution
        //     context that has one.
        let outer_environment = vm
            .last_execution_context_matching(|execution_context| {
                // SAFETY: The contexts on the stack are live.
                unsafe { execution_context.as_ref() }
                    .lexical_environment
                    .get()
                    .is_some()
            })
            // SAFETY: The context is on the stack.
            .and_then(|execution_context| unsafe { execution_context.as_ref() }.lexical_environment.get());
        let Some(outer_environment) = outer_environment else {
            return Ok(vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::UnknownIdentifier,
                &[&variable_name],
            )?);
        };

        let reference = vm.resolve_binding(&variable_name, Strict::No, Some(outer_environment))?;
        if reference.is_unresolvable() {
            return Ok(vm.throw_completion(
                ErrorKind::ReferenceError,
                ErrorType::UnknownIdentifier,
                &[&variable_name],
            )?);
        }
        let environment = reference.base_environment();
        let value = environment.get_binding_value(vm, &variable_name, false)?;

        if !can_be_held_weakly(value) {
            return Ok(vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotBeHeldWeakly, &[&value])?);
        }

        environment.set_mutable_binding(vm, &variable_name, Value::UNDEFINED, false)?;
        environment.delete_binding(vm, &variable_name)?;
        vm.heap().uproot_cell(value.as_cell());
        // NB: A wrapper's wrappable is a cell of its own, so a stale stack word that points at it could still keep it
        //     alive.
        if value.is_object()
            && let Some(wrappable) = wrappable_of(&value.as_object())
        {
            // SAFETY: The wrappable of a live wrapper is a live cell.
            vm.heap().uproot_cell(unsafe { Gc::from_non_null(wrappable) });
        }
        Ok(())
    }

    /// Whether the object is an event target that has pending activity in the window of the document, if one is given,
    /// or else in its relevant global object.
    pub(crate) fn has_pending_activity<'w>(
        &self,
        _cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
        document: Option<CppInterface>,
    ) -> WebIdlResult<bool> {
        let object = object.raw();
        let Some(wrappable) = wrappable_of(&object) else {
            return Ok(false);
        };
        let document = document.map_or(core::ptr::null_mut(), |document| document.cell_ptr().as_ptr());
        let relevant_global = wrappable_of(&object.shape().realm().global_object())
            .expect("the global object of a realm of LibWeb is a wrapper");
        // SAFETY: The wrapper keeps its wrappable alive, the wrapper of the document its document, and the realm its global
        //         object.
        Ok(unsafe { web_internals_has_pending_activity(wrappable, document, relevant_global) })
    }

    /// Whether both values are ECMAScript functions that run the same compiled code.
    pub(crate) fn functions_share_code<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        a: world::Value<'w>,
        b: world::Value<'w>,
    ) -> WebIdlResult<bool> {
        let (a, b) = (a.raw(), b.raw());
        if !a.is_function() || !b.is_function() {
            return Ok(false);
        }
        Ok(js_functions_share_code(cx.vm(), a.as_function(), b.as_function()))
    }

    /// Compiles the function right away, unless it has code, and returns whether it has code afterwards.
    pub(crate) fn compile_function<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        function: world::Value<'w>,
    ) -> WebIdlResult<bool> {
        let function = function.raw();
        if !function.is_function() {
            return Ok(false);
        }
        Ok(js_compile_function_now(cx.vm(), function.as_function()))
    }

    /// Whether the object is in the realm of a window whose associated document has been destroyed.
    pub(crate) fn is_in_realm_of_destroyed_document<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
    ) -> WebIdlResult<bool> {
        let object = object.raw();
        // An object in the empty realm, such as the WindowProxy of a navigable that another process hosts, is in the realm
        // of no document.
        let realm = object.shape().realm();
        if realm == cx.vm().empty_realm() {
            return Ok(false);
        }
        let Some(global) = wrappable_of(&realm.global_object()) else {
            return Ok(false);
        };
        // SAFETY: The realm keeps its global object alive, and that its wrappable.
        Ok(unsafe { web_internals_window_has_destroyed_document(global) })
    }

    /// The number of active timers of the window of the object, a WindowProxy or a Window.
    pub(crate) fn active_timer_count<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
    ) -> WebIdlResult<u64> {
        Ok(timers_of_window_object(cx.vm(), object.raw()).map_or(0, |timers| timers.active_timer_count() as u64))
    }

    /// The IDs of the active timers of the window of the object, a WindowProxy or a Window.
    pub(crate) fn active_timer_ids<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
    ) -> WebIdlResult<Vec<i32>> {
        Ok(timers_of_window_object(cx.vm(), object.raw()).map_or_else(Vec::new, |timers| timers.active_timer_ids()))
    }

    /// Sets the interval between the wake-ups that the timers of the window wait for while its document is hidden.
    pub(crate) fn set_hidden_document_timer_wake_up_interval(
        &self,
        cx: &BrandedCallContext<'_>,
        milliseconds: f64,
    ) -> WebIdlResult<()> {
        timers_of_internals_window(cx).set_hidden_document_timer_wake_up_interval(milliseconds);
        Ok(())
    }

    /// Sets the interval between the rarer wake-ups of the chained timers of the window once its document has been hidden
    /// for the grace period, and the grace periods for a document that had or had not finished loading as it hid.
    pub(crate) fn set_hidden_document_intensive_timer_throttling(
        &self,
        cx: &BrandedCallContext<'_>,
        wake_up_interval: f64,
        grace_period_once_loaded: f64,
        grace_period_while_loading: f64,
    ) -> WebIdlResult<()> {
        timers_of_internals_window(cx).set_hidden_document_intensive_timer_throttling(
            wake_up_interval,
            grace_period_once_loaded,
            grace_period_while_loading,
        );
        Ok(())
    }

    /// The completion value of the script, run in the realm of the window of the Internals object in the world of the name,
    /// which script of the world of the call gets as it is: tests reach into another world through it, see
    /// [ReturnsValuesOfOtherWorlds] in Meta/Generators/libweb_bindings/REALM_POLICY.md. An object of WebAssembly is the
    /// exception: it reaches the world of the call as through any other way between worlds, as a clone or null, since the
    /// objects of WebAssembly of a world are not made for script of another (see is_object_of_webassembly()).
    pub(crate) fn evaluate_in_world(
        &self,
        cx: &mut BrandedCallContext<'_>,
        world_name: Utf16String,
        source: Utf16String,
    ) -> WebIdlResult<ValueOfOtherWorlds> {
        let vm = cx.vm();
        // SAFETY: The window is live, and the name is lent for the call.
        let cell =
            unsafe { web_internals_world_realm_execution_context(self.window.as_ptr(), world_name.raw_identity()) };
        // SAFETY: LibWeb returns the RealmExecutionContext cell of the world, which the window of the Internals object
        // keeps
        //         alive.
        let execution_context = unsafe { realm_execution_context_of_cell(cell) };
        // SAFETY: The window keeps the context and its realm alive.
        let realm = unsafe { execution_context.as_ref() }
            .realm()
            .expect("a realm execution context has a realm");
        // NB: The script is a classic script of the world, as the content script of an extension is, which is the
        //     referencing script of what it imports.
        let settings_object = settings_object_of_realm(vm, realm);
        // SAFETY: The settings object and the realm are live, and the source is given up.
        let script = unsafe {
            web_internals_create_world_script(settings_object.as_ptr(), realm.as_ptr().cast(), source.into_raw())
        };
        let state = javascript_state_of(script);
        let Some(script) = state.script_record() else {
            return Err(Throw::new(state.parse_error()).into());
        };
        vm.push_execution_context(execution_context);
        let result = vm.run_script(script, None);
        assert_eq!(vm.pop_execution_context(), execution_context);
        let for_world_of_call = |value: Value| {
            if value.is_object() && is_object_of_webassembly(value.as_object()) {
                return value.to_world_value(cx).raw();
            }
            value
        };
        match result {
            Ok(value) => Ok(ValueOfOtherWorlds::new(for_world_of_call(value))),
            Err(throw) => Err(Throw::new(for_world_of_call(throw.value())).into()),
        }
    }

    pub(crate) fn take_layout_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from_utf8(&render_state_testing::take_layout_trace(
            cx,
            associated_document(cx),
        )))
    }

    pub(crate) fn begin_display_list_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::set_recording_trace_enabled(cx, associated_document(cx), true);
        Ok(())
    }

    pub(crate) fn take_display_list_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let document = associated_document(cx);
        render_state_testing::set_recording_trace_enabled(cx, document, false);
        Ok(Utf16String::from_utf8(&render_state_testing::take_recording_traces(
            cx, document,
        )))
    }

    pub(crate) fn begin_visual_context_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::begin_visual_context_trace(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn take_visual_context_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(render_state_testing::take_visual_context_trace(
            cx,
            associated_document(cx),
        ))
    }

    pub(crate) fn style_self_check(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
        Ok(render_state_testing::style_self_check(cx, associated_document(cx))
            .iter()
            .map(|line| Utf16String::from_utf8(line))
            .collect())
    }

    pub(crate) fn begin_style_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::begin_style_trace(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn take_style_trace(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(render_state_testing::take_style_trace(cx, associated_document(cx)))
    }

    pub(crate) fn html_collection_has_valid_cache(
        &self,
        cx: &BrandedCallContext<'_>,
        collection: AnyHTMLCollection,
    ) -> WebIdlResult<bool> {
        let collection = match &collection {
            AnyHTMLCollection::HTMLCollection(collection) => collection.collection(),
            AnyHTMLCollection::HTMLFormControlsCollection(collection) => collection.parent().collection(),
            AnyHTMLCollection::HTMLOptionsCollection(collection) => collection.parent().collection(),
        };
        Ok(has_valid_cache(cx, collection))
    }

    pub(crate) fn create_internal_animation_timeline(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Ref<InternalAnimationTimeline>> {
        let record = TimelineRecordRef::new(
            NonNull::from(associated_document(cx)).cast(),
            TimelineDescription::Internal,
        );
        let AnyAnimationTimeline::InternalAnimationTimeline(timeline) = timeline_object_of_record(cx.vm(), &record)
        else {
            unreachable!("the record is of an internal timeline");
        };
        Ok(timeline)
    }

    pub(crate) fn has_animation_frame_callbacks(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        let window = window_cell_of_global_object(cx.realm().global_object()).expect("the global object is a Window");
        // SAFETY: The global object keeps its Window alive.
        Ok(web_html_global_scope_has_animation_frame_callbacks(unsafe {
            window.cast().as_ref()
        }))
    }

    pub(crate) fn web_content_process_id(&self, _cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(std::process::id() as i32)
    }

    pub(crate) fn is_window_in_this_process(
        &self,
        _cx: &BrandedCallContext<'_>,
        window: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The WindowProxy object keeps its WindowProxy alive.
        Ok(!unsafe { web_html_window_proxy_window(window_proxy_cell(window)) }.is_null())
    }

    pub(crate) fn force_parallel_layout(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::force_parallel_layout(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn verify_reused_layouts(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::verify_reused_layouts(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn panic_render_state_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::panic_render_state(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn disconnect_image_decoder(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_disconnect_image_decoder();
        Ok(())
    }

    pub(crate) fn discard_decoded_image_frames(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // SAFETY: The window is live.
        let discarded_by_compositor =
            unsafe { web_internals_discard_pixels_of_still_images(self.window.as_ptr(), true) };
        Ok(libweb_rust::html::bitmap_image::discard_all_discardable_frames(cx) as u64 + discarded_by_compositor)
    }

    pub(crate) fn discard_unneeded_image_frames(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // SAFETY: The window is live.
        let discarded_by_compositor =
            unsafe { web_internals_discard_pixels_of_still_images(self.window.as_ptr(), false) };
        Ok(libweb_rust::html::bitmap_image::discard_unneeded_frames(cx) as u64 + discarded_by_compositor)
    }

    pub(crate) fn inject_clock_tick(
        &self,
        cx: &BrandedCallContext<'_>,
        frame_time_ms: f64,
        viewport_scroll_y: Option<f64>,
    ) -> WebIdlResult<()> {
        let document = associated_document(cx);
        let scroll_offset = viewport_scroll_y.map(|y| (document, 0.0, y));
        render_state_testing::inject_clock_tick(cx, document, frame_time_nanoseconds(cx, frame_time_ms), scroll_offset);
        Ok(())
    }

    pub(crate) fn inject_clock_tick_scrolling_element(
        &self,
        cx: &BrandedCallContext<'_>,
        frame_time_ms: f64,
        scroller: CppInterface,
        x: f64,
        y: f64,
    ) -> WebIdlResult<()> {
        let scroller = node_of_wrapper(scroller);
        let scroll_offset = Some((scroller.cell(), x, y));
        render_state_testing::inject_clock_tick(
            cx,
            associated_document(cx),
            frame_time_nanoseconds(cx, frame_time_ms),
            scroll_offset,
        );
        Ok(())
    }

    pub(crate) fn inject_hover_pointer_left(
        &self,
        cx: &BrandedCallContext<'_>,
        frame_time_ms: f64,
    ) -> WebIdlResult<()> {
        render_state_testing::inject_pointer_left(
            cx,
            associated_document(cx),
            frame_time_nanoseconds(cx, frame_time_ms),
        );
        Ok(())
    }

    pub(crate) fn inject_pointer_rests_on_moving_content(
        &self,
        cx: &BrandedCallContext<'_>,
        frame_time_ms: f64,
    ) -> WebIdlResult<()> {
        render_state_testing::inject_pointer_rest(
            cx,
            associated_document(cx),
            frame_time_nanoseconds(cx, frame_time_ms),
        );
        Ok(())
    }

    pub(crate) fn clock_lane_state(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from_utf8(render_state_testing::clock_lane_state(
            cx,
            node_of_wrapper(document).cell(),
        )))
    }

    pub(crate) fn clock_lane_is_coming(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(render_state_testing::clock_lane_is_coming(
            cx,
            node_of_wrapper(document).cell(),
        ))
    }

    pub(crate) fn presented_color(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
        pseudo_element: Option<Utf16String>,
    ) -> WebIdlResult<Option<Utf16String>> {
        Ok(render_state_testing::presented_color(
            cx,
            node_of_wrapper(element).cell(),
            pseudo_element.as_ref(),
        ))
    }

    pub(crate) fn presented_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(render_state_testing::selection(cx, associated_document(cx), true))
    }

    pub(crate) fn painted_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(render_state_testing::selection(cx, associated_document(cx), false))
    }

    pub(crate) fn presented_border_box(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Option<Ref<DOMRect>>> {
        Ok(
            render_state_testing::presented_border_box(cx, node_of_wrapper(element).cell()).map(|rect| {
                allocate(cx.vm(), |_| {
                    DOMRect::new(
                        rect.x.to_double(),
                        rect.y.to_double(),
                        rect.width.to_double(),
                        rect.height.to_double(),
                    )
                })
            }),
        )
    }

    pub(crate) fn presented_scroll_offset(
        &self,
        cx: &BrandedCallContext<'_>,
        scroller: CppInterface,
    ) -> WebIdlResult<Option<Ref<DOMPointReadOnly>>> {
        Ok(
            render_state_testing::presented_scroll_offset(cx, node_of_wrapper(scroller).cell()).map(|offset| {
                allocate(cx.vm(), |_| {
                    DOMPointReadOnly::new(offset.x.to_double(), offset.y.to_double(), 0.0, 1.0)
                })
            }),
        )
    }

    pub(crate) fn presented_compositor_animations(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Option<Vec<Utf16String>>> {
        Ok(
            render_state_testing::presented_compositor_animations(cx, node_of_wrapper(element).cell())
                .map(|properties| properties.into_iter().map(Utf16String::from_utf8).collect()),
        )
    }

    pub(crate) fn presented_opacity(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Option<f64>> {
        Ok(render_state_testing::presented_opacity(cx, node_of_wrapper(element).cell()).map(f64::from))
    }

    pub(crate) fn answer_next_extension_permission_prompt<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        answer: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        let prefix = Utf16String::from_utf8("permission-");
        let action = Utf16String::from_units_concatenation([prefix.as_units(), answer.as_units()]);
        Ok(ask_with_action(cx, action, id))
    }

    pub(crate) fn change_history_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        action: Utf16String,
        json: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        if !["history-visit", "history-remove", "bookmarks-set", "sessions-close"]
            .iter()
            .any(|known| action == *known)
        {
            let pending = PendingAnswer::new(cx);
            pending.resolve(cx.vm(), Utf16String::from_utf8("Unknown action"));
            return Ok(pending.promise.load(cx));
        }
        Ok(ask_with_action(cx, action, json))
    }

    pub(crate) fn set_test_timeout(&self, cx: &BrandedCallContext<'_>, milliseconds: f64) -> WebIdlResult<()> {
        request(cx, "set-test-timeout", [text(milliseconds)]);
        Ok(())
    }

    pub(crate) fn copy_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "copy-selection", []);
        Ok(())
    }

    pub(crate) fn cut_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "cut-selection", []);
        Ok(())
    }

    pub(crate) fn paste_from_clipboard(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "paste-from-clipboard", []);
        Ok(())
    }

    pub(crate) fn expire_cookies_with_time_offset(
        &self,
        cx: &BrandedCallContext<'_>,
        seconds: i64,
    ) -> WebIdlResult<()> {
        request(cx, "expire-cookies-with-time-offset", [text(seconds)]);
        Ok(())
    }

    pub(crate) fn simulate_worker_request_server_connection_loss(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        request(cx, "simulate-worker-request-server-connection-loss", []);
        Ok(())
    }

    pub(crate) fn terminate_service_worker(
        &self,
        cx: &BrandedCallContext<'_>,
        worker: Ref<ServiceWorker>,
    ) -> WebIdlResult<()> {
        request(cx, "terminate-service-worker", [text(worker.id()), text(false)]);
        Ok(())
    }

    pub(crate) fn kill_service_worker_process(
        &self,
        cx: &BrandedCallContext<'_>,
        worker: Ref<ServiceWorker>,
    ) -> WebIdlResult<()> {
        request(cx, "terminate-service-worker", [text(worker.id()), text(true)]);
        Ok(())
    }

    pub(crate) fn reload_stored_service_worker_registrations(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "reload-stored-service-worker-registrations", []);
        Ok(())
    }

    pub(crate) fn set_browser_zoom(&self, cx: &BrandedCallContext<'_>, factor: f64) -> WebIdlResult<()> {
        request(cx, "set-browser-zoom", [text(factor)]);
        Ok(())
    }

    pub(crate) fn set_device_pixel_ratio(&self, cx: &BrandedCallContext<'_>, ratio: f64) -> WebIdlResult<()> {
        request(cx, "set-device-pixel-ratio", [text(ratio)]);
        Ok(())
    }

    pub(crate) fn dump_ui_process_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "ui-process-session-history", []))
    }

    pub(crate) fn dump_ui_process_session_history_without_update(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "ui-process-session-history", []))
    }

    pub(crate) fn capture_session_history_snapshot(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "capture-session-history-snapshot", []) == "true")
    }

    pub(crate) fn restore_captured_session_history_snapshot(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "restore-session-history-snapshot", []) == "true")
    }

    pub(crate) fn record_reported_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "record-reported-session-history", []) == "true")
    }

    pub(crate) fn dump_reported_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "reported-session-history", []))
    }

    pub(crate) fn get_echo_server_hostname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "echo-server-hostname", []))
    }

    pub(crate) fn dump_site_isolation_process_tree(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "site-isolation-process-tree", []))
    }

    pub(crate) fn crash_remote_frame_processes(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "crash-remote-frame-processes", []);
        Ok(())
    }

    pub(crate) fn close_tab_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "close-tab", []);
        Ok(())
    }

    pub(crate) fn stop_loading_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "stop-loading", []);
        Ok(())
    }

    pub(crate) fn reload_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "reload", [text(false)]);
        Ok(())
    }

    pub(crate) fn reload_bypassing_cache_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "reload", [text(true)]);
        Ok(())
    }

    pub(crate) fn traverse_history_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        delta: i32,
    ) -> WebIdlResult<()> {
        request(cx, "traverse-history-by-delta", [text(delta)]);
        Ok(())
    }

    pub(crate) fn set_next_permission_prompt_outcome(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        outcome: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        request(cx, "set-next-permission-prompt-outcome", [name, outcome, text(held)]);
        Ok(())
    }

    pub(crate) fn set_paste_popup_answer(
        &self,
        cx: &BrandedCallContext<'_>,
        answer: Utf16String,
        reads: u32,
    ) -> WebIdlResult<()> {
        request(cx, "set-paste-confirmation-answer", [answer, text(reads)]);
        Ok(())
    }

    pub(crate) fn set_system_microphone_authorization(
        &self,
        cx: &BrandedCallContext<'_>,
        authorization: Utf16String,
        answer: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        request(
            cx,
            "set-system-microphone-authorization",
            [authorization, answer, text(held)],
        );
        Ok(())
    }

    pub(crate) fn release_system_microphone_answer(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "release-system-microphone-answer", []);
        Ok(())
    }

    pub(crate) fn microphone_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "microphone-state", []))
    }

    pub(crate) fn set_system_camera_authorization(
        &self,
        cx: &BrandedCallContext<'_>,
        authorization: Utf16String,
        answer: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        request(
            cx,
            "set-system-camera-authorization",
            [authorization, answer, text(held)],
        );
        Ok(())
    }

    pub(crate) fn release_system_camera_answer(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "release-system-camera-answer", []);
        Ok(())
    }

    pub(crate) fn camera_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "camera-state", []))
    }

    pub(crate) fn release_held_permission_prompt(&self, cx: &BrandedCallContext<'_>, waiters: u32) -> WebIdlResult<()> {
        request(cx, "release-held-permission-prompt", [text(waiters)]);
        Ok(())
    }

    pub(crate) fn set_next_display_capture_selection(
        &self,
        cx: &BrandedCallContext<'_>,
        selection: Utf16String,
    ) -> WebIdlResult<()> {
        request(cx, "set-next-display-capture-selection", [selection]);
        Ok(())
    }

    pub(crate) fn display_capture_session_count(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        let count = request(cx, "display-capture-session-count", []);
        Ok(String::from_utf16_lossy(&count.to_utf16()).parse().unwrap_or(0))
    }

    pub(crate) fn end_display_capture_sources(
        &self,
        cx: &BrandedCallContext<'_>,
        end: Utf16String,
    ) -> WebIdlResult<()> {
        request(cx, "end-display-capture-sources", [end]);
        Ok(())
    }

    pub(crate) fn set_display_capture_sources_muted(
        &self,
        cx: &BrandedCallContext<'_>,
        muted: bool,
    ) -> WebIdlResult<()> {
        request(cx, "set-display-capture-sources-muted", [text(muted)]);
        Ok(())
    }

    pub(crate) fn resize_display_capture_sources(
        &self,
        cx: &BrandedCallContext<'_>,
        width: u32,
        height: u32,
    ) -> WebIdlResult<()> {
        request(cx, "resize-display-capture-sources", [text(width), text(height)]);
        Ok(())
    }

    pub(crate) fn stop_display_capture(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "stop-display-capture", []);
        Ok(())
    }

    pub(crate) fn display_sharing_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "display-sharing-state", []))
    }

    pub(crate) fn set_next_display_capture_choice(
        &self,
        cx: &BrandedCallContext<'_>,
        answer: Utf16String,
    ) -> WebIdlResult<()> {
        request(cx, "set-next-display-capture-choice", [answer]);
        Ok(())
    }

    pub(crate) fn display_capture_choice_is_open(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "display-capture-choice-is-open", []) == "true")
    }

    pub(crate) fn virtual_authenticator_command_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        command: Utf16String,
        parameters: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "virtual-authenticator-command", [command, parameters]))
    }

    pub(crate) fn notifications_state_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "notifications-state", []))
    }

    pub(crate) fn extension_popup_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(request(cx, "extension-popup-state", []))
    }

    pub(crate) fn click_notification_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        notification: Ref<Notification>,
    ) -> WebIdlResult<()> {
        request(cx, "click-notification", [text(notification.id.get())]);
        Ok(())
    }

    pub(crate) fn click_notification_by_id_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        browser_notification_id: u64,
    ) -> WebIdlResult<()> {
        request(cx, "click-notification-by-id", [text(browser_notification_id)]);
        Ok(())
    }

    pub(crate) fn dismiss_notification_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        notification: Ref<Notification>,
    ) -> WebIdlResult<()> {
        request(cx, "dismiss-notification", [text(notification.id.get())]);
        Ok(())
    }

    pub(crate) fn hold_next_notification_show_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "hold-next-notification-show", []);
        Ok(())
    }

    pub(crate) fn fail_held_notification_show_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "fail-held-notification-show", []);
        Ok(())
    }

    pub(crate) fn tab_is_playing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "tab-is-playing-audio", []) == "true")
    }

    pub(crate) fn tab_is_heard_playing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "tab-is-heard-playing-audio", []) == "true")
    }

    pub(crate) fn tab_is_using_microphone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "tab-is-using-microphone", []) == "true")
    }

    pub(crate) fn tab_is_capturing_video(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "tab-is-capturing-video", []) == "true")
    }

    pub(crate) fn tab_is_capturing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(request(cx, "tab-is-capturing-audio", []) == "true")
    }

    pub(crate) fn report_audio_capture_of_unknown_page(
        &self,
        cx: &BrandedCallContext<'_>,
        capturing: bool,
    ) -> WebIdlResult<()> {
        request(cx, "report-audio-capture", [text(u64::MAX), text(capturing)]);
        Ok(())
    }

    pub(crate) fn report_audio_capture_of_page(
        &self,
        cx: &BrandedCallContext<'_>,
        page_id: u64,
        capturing: bool,
    ) -> WebIdlResult<()> {
        request(cx, "report-audio-capture", [text(page_id), text(capturing)]);
        Ok(())
    }

    pub(crate) fn retire_picture_in_picture_window(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        request(cx, "retire-picture-in-picture-window", []);
        Ok(())
    }

    pub(crate) fn set_system_visibility_state(
        &self,
        cx: &BrandedCallContext<'_>,
        state: Utf16String,
    ) -> WebIdlResult<()> {
        request(cx, "set-system-visibility-state", [state]);
        Ok(())
    }

    pub(crate) fn load_test_extension<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "load", name))
    }

    pub(crate) fn unload_extension<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "unload", id))
    }

    pub(crate) fn set_extension_private_browsing_allowed<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        allowed: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, if allowed { "allow-private" } else { "deny-private" }, id))
    }

    pub(crate) fn extension_uninstall_url<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "uninstall-url", id))
    }

    pub(crate) fn forget_extension_and_load_again<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "forget-and-load", id))
    }

    pub(crate) fn restart_extension_as_at_browser_start<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "restart-at-start", id))
    }

    pub(crate) fn start_extension_background_page<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "start-background", id))
    }

    pub(crate) fn extension_request_held_at_start<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "wait-held", Utf16String::default()))
    }

    pub(crate) fn no_extension_event_waits_for_request<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        url: UsvString,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "wait-no-event", url.into()))
    }

    pub(crate) fn click_extension_action<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "click-action", id))
    }

    pub(crate) fn extension_action_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "action-state", id))
    }

    pub(crate) fn extension_background_page_loaded<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "wait", id))
    }

    pub(crate) fn report_window_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        report: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "window-report", report))
    }

    pub(crate) fn window_request_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "window-request", Utf16String::default()))
    }

    pub(crate) fn answer_window_request_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        answer: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "window-request-done", answer))
    }

    pub(crate) fn hold_tab_placement_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "tab-placement-hold", Utf16String::default()))
    }

    pub(crate) fn release_tab_placement_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        tab_id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "tab-placement-release", tab_id))
    }

    pub(crate) fn extension_menu_items_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        context: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "menu-items", context))
    }

    pub(crate) fn extension_menu_item_click_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: u64,
        modifiers: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "menu-click", text(format_args!("{id} {modifiers}"))))
    }

    pub(crate) fn before_unload_prompt_requested<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "beforeunload-prompted", origin))
    }

    pub(crate) fn hold_before_unload_prompts<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "beforeunload-hold", origin))
    }

    pub(crate) fn wait_for_before_unload_prompt<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "beforeunload-wait", origin))
    }

    pub(crate) fn answer_before_unload_prompt<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
        accept: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(
            cx,
            if accept {
                "beforeunload-accept"
            } else {
                "beforeunload-refuse"
            },
            origin,
        ))
    }

    pub(crate) fn open_extension_popup<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        extension_id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "open-popup", extension_id))
    }

    pub(crate) fn extension_popup_state_change<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        state: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(ask(cx, "popup-state-change", state))
    }

    #[expect(clippy::too_many_arguments, reason = "the arguments of mouseDown()")]
    pub(crate) fn mouse_down(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
        buttons: Option<u16>,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_mouse_down(
                self.window.as_ptr(),
                x,
                y,
                click_count,
                button,
                modifiers,
                buttons.as_ref(),
            );
        }
        Ok(())
    }

    pub(crate) fn mouse_up(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        button: u16,
        modifiers: u16,
        buttons: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_mouse_up(self.window.as_ptr(), x, y, button, modifiers, buttons) };
        Ok(())
    }

    pub(crate) fn mouse_move(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        modifiers: u16,
        buttons: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_mouse_move(self.window.as_ptr(), x, y, modifiers, buttons) };
        Ok(())
    }

    pub(crate) fn mouse_leave(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_mouse_leave(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn mouse_cancel(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_mouse_cancel(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn click(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_click(self.window.as_ptr(), x, y, click_count, button, modifiers) };
        Ok(())
    }

    pub(crate) fn click_and_hold(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_click_and_hold(self.window.as_ptr(), x, y, click_count, button, modifiers) };
        Ok(())
    }

    pub(crate) fn pinch(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        scale_delta: f64,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_pinch(self.window.as_ptr(), x, y, scale_delta, modifiers) };
        Ok(())
    }

    pub(crate) fn pinch_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        scale_delta: f64,
        continues_gesture: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_pinch_through_ui_process(self.window.as_ptr(), x, y, scale_delta, continues_gesture) };
        Ok(())
    }

    pub(crate) fn reset_zoom(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_reset_zoom(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn send_text(
        &self,
        _: &BrandedCallContext<'_>,
        target: CppInterface,
        text: Utf16String,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the target are live, and the text is lent for the call.
        unsafe {
            web_internals_send_text(
                self.window.as_ptr(),
                target.cell().as_ptr(),
                text.raw_identity(),
                modifiers,
            );
        }
        Ok(())
    }

    pub(crate) fn send_text_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the text is lent for the call.
        unsafe { web_internals_send_text_through_ui_process(self.window.as_ptr(), text.raw_identity()) };
        Ok(())
    }

    pub(crate) fn send_key_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        key_name: Utf16String,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the key name is lent for the call.
        unsafe { web_internals_send_key_through_ui_process(self.window.as_ptr(), key_name.raw_identity(), modifiers) };
        Ok(())
    }

    pub(crate) fn send_key(
        &self,
        _: &BrandedCallContext<'_>,
        target: CppInterface,
        key_name: Utf16String,
        modifiers: u16,
        repeat_count: u32,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the target are live, and the key name is lent for the call.
        unsafe {
            web_internals_send_key(
                self.window.as_ptr(),
                target.cell().as_ptr(),
                key_name.raw_identity(),
                modifiers,
                repeat_count,
            );
        }
        Ok(())
    }

    pub(crate) fn send_key_at_position(
        &self,
        _: &BrandedCallContext<'_>,
        target: CppInterface,
        position_key_name: Utf16String,
        character: Utf16String,
        modifiers: u16,
        unmodified_character: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the target are live, and the strings are lent for the call.
        unsafe {
            web_internals_send_key_at_position(
                self.window.as_ptr(),
                target.cell().as_ptr(),
                position_key_name.raw_identity(),
                character.raw_identity(),
                modifiers,
                unmodified_character.raw_identity(),
            );
        }
        Ok(())
    }

    pub(crate) fn send_text_editing_command(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        command_name: Utf16String,
        extend_selection: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the target are live, the slot holds no exception, and the command name is lent
        // for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_send_text_editing_command(
                exception,
                self.window.as_ptr(),
                target.cell().as_ptr(),
                command_name.raw_identity(),
                extend_selection,
            )
        })
    }

    pub(crate) fn paste(
        &self,
        _: &BrandedCallContext<'_>,
        target: CppInterface,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the target are live, and the text is lent for the call.
        unsafe { web_internals_paste(self.window.as_ptr(), target.cell().as_ptr(), text.raw_identity()) };
        Ok(())
    }

    pub(crate) fn commit_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_commit_text(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_marked_text_from_input_method(
        &self,
        _: &BrandedCallContext<'_>,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the text is lent for the call.
        unsafe { web_internals_set_marked_text_from_input_method(self.window.as_ptr(), text.raw_identity()) };
        Ok(())
    }

    pub(crate) fn commit_text_from_input_method(
        &self,
        _: &BrandedCallContext<'_>,
        text: Utf16String,
        replacement_start: i32,
        replacement_length: i32,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the text is lent for the call.
        unsafe {
            web_internals_commit_text_from_input_method(
                self.window.as_ptr(),
                text.raw_identity(),
                replacement_start,
                replacement_length,
            );
        }
        Ok(())
    }

    pub(crate) fn unmark_text_from_input_method(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_unmark_text_from_input_method(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn data_list_suggestions(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(page(cx).data_list_suggestions())
    }

    pub(crate) fn choose_data_list_suggestion(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<()> {
        let page = self::page(cx);
        if let Some(id) = page.data_list_suggestion_id(index as usize) {
            page.select_dropdown_closed(cx.vm(), page.select_dropdown_request_id(), Some(id));
        }
        Ok(())
    }

    pub(crate) fn select_picker_items(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(page(cx).select_dropdown_options())
    }

    pub(crate) fn last_select_picker_anchor(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
        let [x, y, width, height] = page(cx).select_dropdown_anchor();
        Ok(allocate(cx.vm(), |_| DOMRect::new(x, y, width, height)))
    }

    pub(crate) fn choose_select_picker_item(
        &self,
        cx: &BrandedCallContext<'_>,
        label: Utf16String,
    ) -> WebIdlResult<()> {
        let page = self::page(cx);
        let chosen_id = page.select_dropdown_option_id(&label, true);
        page.select_dropdown_closed(cx.vm(), page.select_dropdown_request_id(), chosen_id);
        Ok(())
    }

    pub(crate) fn select_picker_item_id(&self, cx: &BrandedCallContext<'_>, label: Utf16String) -> WebIdlResult<u32> {
        Ok(page(cx).select_dropdown_option_id(&label, false).unwrap_or(0))
    }

    pub(crate) fn select_picker_request_id(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(page(cx).select_dropdown_request_id())
    }

    pub(crate) fn complete_select_picker(
        &self,
        cx: &BrandedCallContext<'_>,
        request_id: u64,
        item_id: u32,
    ) -> WebIdlResult<()> {
        page(cx).select_dropdown_closed(cx.vm(), request_id, Some(item_id));
        Ok(())
    }

    pub(crate) fn hovered_link(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: The window is live, and the callee gives up the link, if any.
        Ok(unsafe { nullable_string(web_internals_hovered_link(self.window.as_ptr())) })
    }

    pub(crate) fn current_cursor(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the name.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_current_cursor(self.window.as_ptr())) })
    }

    pub(crate) fn current_cursor_pixel(
        &self,
        _: &BrandedCallContext<'_>,
        x: i32,
        y: i32,
    ) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: The window is live, and the callee gives up the color, if any.
        Ok(unsafe { nullable_string(web_internals_current_cursor_pixel(self.window.as_ptr(), x, y)) })
    }

    pub(crate) fn drag_image_rect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: The window is live, and the callee gives up the rect, if any.
        Ok(unsafe { nullable_string(web_internals_drag_image_rect(self.window.as_ptr())) })
    }

    pub(crate) fn drag_image_pixel(
        &self,
        _: &BrandedCallContext<'_>,
        x: i32,
        y: i32,
    ) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: The window is live, and the callee gives up the color, if any.
        Ok(unsafe { nullable_string(web_internals_drag_image_pixel(self.window.as_ptr(), x, y)) })
    }

    pub(crate) fn theme_color(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the color.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_theme_color(self.window.as_ptr())) })
    }

    pub(crate) fn selected_text_for_clipboard(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the text.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_selected_text_for_clipboard(self.window.as_ptr())) })
    }

    pub(crate) fn find_in_page(
        &self,
        _: &BrandedCallContext<'_>,
        query: Utf16String,
        highlight_all: bool,
        case_sensitive: bool,
        dim_page: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the query is lent for the call.
        unsafe {
            web_internals_find_in_page(
                self.window.as_ptr(),
                query.raw_identity(),
                highlight_all,
                case_sensitive,
                dim_page,
            );
        }
        Ok(())
    }

    pub(crate) fn find_in_page_next_match(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_find_in_page_next_match(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn find_in_page_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_find_in_page_end(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn is_dimmed_for_find_in_page(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_is_dimmed_for_find_in_page(self.window.as_ptr()) })
    }

    pub(crate) fn set_clipboard_file(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        mime_type: Utf16String,
        data: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the strings are lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_set_clipboard_file(
                exception,
                self.window.as_ptr(),
                name.raw_identity(),
                mime_type.raw_identity(),
                data.raw_identity(),
            )
        })
    }

    pub(crate) fn set_clipboard_text(&self, _: &BrandedCallContext<'_>, text: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the text is lent for the call.
        unsafe { web_internals_set_clipboard_text(self.window.as_ptr(), text.raw_identity()) };
        Ok(())
    }

    pub(crate) fn simulate_drag_start(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        mime_type: Utf16String,
        contents: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the strings are lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_simulate_drag_start(
                exception,
                self.window.as_ptr(),
                x,
                y,
                mime_type.raw_identity(),
                contents.raw_identity(),
            )
        })
    }

    pub(crate) fn simulate_drag_move(&self, _: &BrandedCallContext<'_>, x: f64, y: f64) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_simulate_drag_move(self.window.as_ptr(), x, y) };
        Ok(())
    }

    pub(crate) fn simulate_drop(&self, _: &BrandedCallContext<'_>, x: f64, y: f64) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_simulate_drop(self.window.as_ptr(), x, y) };
        Ok(())
    }

    pub(crate) fn get_computed_role(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        let element = node_of_wrapper(element);
        Ok(dom_bindings::computed_role(cx, element.cell())
            .map_or_else(Utf16String::default, |role| Utf16String::from_ascii(role.as_bytes())))
    }

    pub(crate) fn get_computed_label(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        let element = node_of_wrapper(element);
        Ok(dom_bindings::accessible_name(cx, element.cell()))
    }

    pub(crate) fn get_computed_aria_level(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        let element = node_of_wrapper(element);
        Ok(dom_bindings::computed_aria_level(cx, element.cell()))
    }

    pub(crate) fn set_accessibility_focus_target(
        &self,
        _: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<()> {
        // SAFETY: The element is live.
        unsafe { web_internals_set_accessibility_focus_target(element.cell().as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_accessibility_interested(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_accessibility_interested(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_listen_for_dom_mutations(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_listen_for_dom_mutations(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn clear_storage_for_testing(&self, _: &BrandedCallContext<'_>, kind: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the kind is lent for the call.
        unsafe { web_internals_clear_storage_for_testing(self.window.as_ptr(), kind.raw_identity()) };
        Ok(())
    }

    pub(crate) fn delete_all_cookies<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live.
        let promise = unsafe { web_internals_delete_all_cookies(self.window.as_ptr()) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn set_http_memory_cache_enabled(
        &self,
        _: &BrandedCallContext<'_>,
        enabled: bool,
    ) -> WebIdlResult<bool> {
        Ok(web_internals_set_http_memory_cache_enabled(enabled))
    }

    pub(crate) fn remove_css_by_handle(&self, _: &BrandedCallContext<'_>, handle: u64) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_remove_css_by_handle(self.window.as_ptr(), handle) })
    }

    pub(crate) fn compiled_script_cache_contains(
        &self,
        _: &BrandedCallContext<'_>,
        url: Utf16String,
    ) -> WebIdlResult<bool> {
        // SAFETY: The window is live, and the URL is lent for the call.
        Ok(unsafe { web_internals_compiled_script_cache_contains(self.window.as_ptr(), url.raw_identity()) })
    }

    pub(crate) fn set_disk_cache_enabled_for_navigations(
        &self,
        _: &BrandedCallContext<'_>,
        enabled: bool,
    ) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_set_disk_cache_enabled_for_navigations(self.window.as_ptr(), enabled) })
    }

    pub(crate) fn simulate_request_server_connection_loss(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_simulate_request_server_connection_loss(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn send_bad_ipc_message_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        kind: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the kind is lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_send_bad_ipc_message_for_testing(exception, self.window.as_ptr(), kind.raw_identity())
        })
    }

    pub(crate) fn set_content_blockers(&self, cx: &BrandedCallContext<'_>, patterns: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the patterns are lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_set_content_blockers(exception, self.window.as_ptr(), patterns.raw_identity())
        })
    }

    pub(crate) fn set_site_compatibility_data(
        &self,
        cx: &BrandedCallContext<'_>,
        source: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the source is lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_set_site_compatibility_data(exception, self.window.as_ptr(), source.raw_identity())
        })
    }

    pub(crate) fn set_content_blocking_enabled(&self, _: &BrandedCallContext<'_>, enabled: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_content_blocking_enabled(self.window.as_ptr(), enabled) };
        Ok(())
    }

    pub(crate) fn get_echo_server_port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // SAFETY: The callee has no preconditions.
        Ok(unsafe { web_internals_get_echo_server_port() })
    }

    pub(crate) fn get_https_echo_server_port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // SAFETY: The callee has no preconditions.
        Ok(unsafe { web_internals_get_https_echo_server_port() })
    }

    pub(crate) fn set_hsts_policy(
        &self,
        cx: &BrandedCallContext<'_>,
        domain: Utf16String,
        max_age: u64,
        include_sub_domains: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, the slot holds no exception, and the domain is lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_set_hsts_policy(
                exception,
                self.window.as_ptr(),
                domain.raw_identity(),
                max_age,
                include_sub_domains,
            )
        })
    }

    pub(crate) fn ingest_hsts_header(
        &self,
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        header_value: Utf16String,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, the slot holds no exception, and the strings are lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_ingest_hsts_header(
                exception,
                self.window.as_ptr(),
                url.raw_identity(),
                header_value.raw_identity(),
            )
        })
    }

    pub(crate) fn is_known_hsts_host<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        domain: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live, and the domain is lent for the call.
        let promise = unsafe { web_internals_is_known_hsts_host(self.window.as_ptr(), domain.raw_identity()) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn copy_context_menu_image(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_copy_context_menu_image(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn toggle_media_context_menu_picture_in_picture(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_toggle_media_context_menu_picture_in_picture(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_media_context_menu_playback_rate(
        &self,
        _: &BrandedCallContext<'_>,
        playback_rate: f64,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_media_context_menu_playback_rate(self.window.as_ptr(), playback_rate) };
        Ok(())
    }

    pub(crate) fn set_autoplay_policy(&self, _: &BrandedCallContext<'_>, policy: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The policy is lent for the call.
        unsafe { web_internals_set_autoplay_policy(policy.raw_identity()) };
        Ok(())
    }

    pub(crate) fn picture_in_picture_window_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the state.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_picture_in_picture_window_state(self.window.as_ptr())) })
    }

    pub(crate) fn audio_capture_is_pending(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(web_internals_audio_capture_is_pending())
    }

    pub(crate) fn media_element_is_fetching(
        &self,
        _: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The element is live.
        Ok(unsafe { web_internals_media_element_is_fetching(element.cell().as_ptr()) })
    }

    pub(crate) fn media_element_is_playing_audio(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::media_flag(
            cx,
            node_of(&element),
            MediaFlag::IsPlayingAudio,
        ))
    }

    pub(crate) fn wait_for_media_session_artwork<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live.
        let promise = unsafe { web_internals_wait_for_media_session_artwork(self.window.as_ptr()) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn document_is_playing_audio(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The document is live.
        Ok(unsafe { web_internals_document_is_playing_audio(document.cell().as_ptr()) })
    }

    pub(crate) fn camera_capture_stream_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(web_internals_camera_capture_stream_count())
    }

    pub(crate) fn picture_in_picture_window_page_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_picture_in_picture_window_page_id(self.window.as_ptr()) })
    }

    pub(crate) fn audio_capture_stream_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(web_internals_audio_capture_stream_count())
    }

    pub(crate) fn tab_audibility_transitions(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
        let mut transitions: Vec<Utf16String> = Vec::new();
        // SAFETY: The window is live, and the transitions are lent for the call.
        unsafe {
            web_internals_tab_audibility_transitions(
                self.window.as_ptr(),
                (&raw mut transitions).cast(),
                append_string,
            );
        }
        Ok(transitions)
    }

    pub(crate) fn media_element_video_sink_is_ticking(
        &self,
        _: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The element is live.
        Ok(unsafe { web_internals_media_element_video_sink_is_ticking(element.cell().as_ptr()) })
    }

    pub(crate) fn set_media_element_ready_state(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
        ready_state: u16,
    ) -> WebIdlResult<()> {
        let Some(ready_state) = u8::try_from(ready_state)
            .ok()
            .filter(|ready_state| *ready_state <= dom_bindings::HAVE_ENOUGH_DATA)
        else {
            return Ok(());
        };
        dom_bindings::set_media_ready_state(cx, node_of(&element), ready_state);
        Ok(())
    }

    pub(crate) fn set_media_element_paused(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
        paused: bool,
    ) -> WebIdlResult<()> {
        dom_bindings::set_media_paused(cx, node_of(&element), paused);
        Ok(())
    }

    pub(crate) fn set_media_element_seeking(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
        seeking: bool,
    ) -> WebIdlResult<()> {
        dom_bindings::set_media_seeking(cx, node_of(&element), seeking);
        Ok(())
    }

    pub(crate) fn disconnect_media_server(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_disconnect_media_server();
        Ok(())
    }

    pub(crate) fn disconnect_audio_server(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_disconnect_audio_server();
        Ok(())
    }

    pub(crate) fn dump_accessibility_tree(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::accessibility_report(
            cx,
            associated_document(cx),
            AccessibilityReport::Tree,
        ))
    }

    pub(crate) fn accessibility_character_offsets(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::accessibility_report(
            cx,
            node_of(&node),
            AccessibilityReport::CharacterOffsets,
        ))
    }

    pub(crate) fn dump_accessibility_node_data(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::accessibility_report(
            cx,
            node_of(&node),
            AccessibilityReport::NodeData,
        ))
    }

    pub(crate) fn accessibility_cached_text_mismatches(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        let document = associated_document(cx);
        Ok(dom_bindings::accessibility_report(
            cx,
            document,
            AccessibilityReport::KeptTextMismatches,
        ))
    }

    pub(crate) fn accessibility_cached_record_mismatches(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        let document = associated_document(cx);
        Ok(dom_bindings::accessibility_report(
            cx,
            document,
            AccessibilityReport::KeptRecordMismatches,
        ))
    }

    pub(crate) fn accessibility_cached_geometry_mismatches(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        let document = associated_document(cx);
        Ok(dom_bindings::accessibility_report(
            cx,
            document,
            AccessibilityReport::KeptGeometryMismatches,
        ))
    }

    pub(crate) fn accessibility_change_tracking_mismatches(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        let document = associated_document(cx);
        Ok(dom_bindings::accessibility_report(
            cx,
            document,
            AccessibilityReport::ChangeTrackingMismatches,
        ))
    }

    pub(crate) fn accessibility_last_change_size(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(dom_bindings::accessibility_report(
            cx,
            associated_document(cx),
            AccessibilityReport::LastChangeSize,
        ))
    }

    pub(crate) fn dump_layout_tree(&self, _: &BrandedCallContext<'_>, node: CppInterface) -> WebIdlResult<Utf16String> {
        // SAFETY: The node is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_dump_layout_tree(node.cell().as_ptr())) })
    }

    pub(crate) fn dump_stacking_context_tree(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(text(render_state_testing::dump_stacking_context_tree(
            cx,
            associated_document(cx),
        )))
    }

    pub(crate) fn stacking_context_structure_verification_report(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        Ok(text(
            render_state_testing::stacking_context_structure_verification_report(cx, associated_document(cx)),
        ))
    }

    pub(crate) fn dump_gc_graph(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_dump_gc_graph()) })
    }

    pub(crate) fn heap_census(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_heap_census()) })
    }

    pub(crate) fn dump_session_history(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_dump_session_history(self.window.as_ptr())) })
    }

    pub(crate) fn has_populated_document(
        &self,
        _: &BrandedCallContext<'_>,
        iframe: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The window and the iframe are live.
        Ok(unsafe { web_internals_has_populated_document(self.window.as_ptr(), iframe.cell().as_ptr()) })
    }

    pub(crate) fn canvas_has_unpresented_content(
        &self,
        cx: &BrandedCallContext<'_>,
        canvas: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::canvas_presentation(cx, node_of(&canvas))
            .has_unpresented_content
            .get())
    }

    pub(crate) fn documents_in_this_process(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<UsvString>> {
        let mut urls: Vec<Utf16String> = Vec::new();
        // SAFETY: The URLs are lent for the call.
        unsafe { web_internals_documents_in_this_process((&raw mut urls).cast(), append_string) };
        Ok(urls.into_iter().map(UsvString::from_ascii_string).collect())
    }

    pub(crate) fn flush_session_history_traversal_queue<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live.
        let promise = unsafe { web_internals_flush_session_history_traversal_queue(self.window.as_ptr()) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn exhaust_navigation_rate_limit(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_exhaust_navigation_rate_limit(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn document_source(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        // SAFETY: The document is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_document_source(document.cell().as_ptr())) })
    }

    pub(crate) fn highlighted_source(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<UsvString> {
        // SAFETY: The document is live, and the callee gives up the source.
        let source = unsafe { Utf16String::from_raw_owned(web_internals_highlighted_source(document.cell().as_ptr())) };
        Ok(UsvString::from_utf16_string(&source))
    }

    pub(crate) fn debugger_sources(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Vec<Utf16String>> {
        let mut sources: Vec<Utf16String> = Vec::new();
        // SAFETY: The document is live, and the sources are lent for the call.
        unsafe {
            web_internals_debugger_sources(document.cell().as_ptr(), (&raw mut sources).cast(), append_string);
        }
        Ok(sources)
    }

    pub(crate) fn has_html_parser_end_state(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::document_has_parser_end_state(cx, node_of(&document)))
    }

    pub(crate) fn html_parser_body_is_exhausted(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::document_parser_body_is_exhausted(cx, node_of(&document)))
    }

    pub(crate) fn has_shadow_root(&self, cx: &BrandedCallContext<'_>, element: CppInterface) -> WebIdlResult<bool> {
        Ok(dom_bindings::shadow_root(cx, node_of(&element)).is_some())
    }

    pub(crate) fn get_shadow_root(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Option<CppInterface>> {
        let element = node_of(&element);
        dom_bindings::ensure_input_shadow_tree(cx, element);
        // SAFETY: The shadow root is wrapped before anything calls into C++, and is wrapped as a ShadowRoot.
        Ok(dom_bindings::shadow_root(cx, element).map(|shadow_root| unsafe {
            CppInterface::from_wrapper(wrap_wrappable(cx, NonNull::from(shadow_root.cell()).cast()))
        }))
    }

    pub(crate) fn pump_gamepad_events(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_pump_gamepad_events(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn begin_rendering_trace(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_begin_rendering_trace();
        Ok(())
    }

    pub(crate) fn take_rendering_trace(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_take_rendering_trace()) })
    }

    pub(crate) fn set_manual_rendering_opportunities(
        &self,
        _: &BrandedCallContext<'_>,
        enabled: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_manual_rendering_opportunities(self.window.as_ptr(), enabled) };
        Ok(())
    }

    pub(crate) fn inject_rendering_opportunity(
        &self,
        _: &BrandedCallContext<'_>,
        frame_time_ms: f64,
        cadence_ms: Option<f64>,
        display_tick: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_inject_rendering_opportunity(
                self.window.as_ptr(),
                frame_time_ms,
                cadence_ms.as_ref(),
                display_tick,
            );
        }
        Ok(())
    }

    pub(crate) fn inject_hover_pointer(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        frame_time_ms: Option<f64>,
        input_event_id: Option<u64>,
        buttons: u32,
    ) -> WebIdlResult<()> {
        let frame_time = match frame_time_ms {
            Some(frame_time_ms) => frame_time_nanoseconds(cx, frame_time_ms),
            None => (unsafe_shared_current_time() * 1_000_000.0) as i64,
        };
        render_state_testing::inject_pointer(
            cx,
            associated_document(cx),
            (x, y),
            buttons,
            frame_time,
            input_event_id.unwrap_or(0),
        );
        Ok(())
    }

    pub(crate) fn note_animated_content_moved_under_pointer(
        &self,
        _: &BrandedCallContext<'_>,
        frame_time_ms: f64,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_note_animated_content_moved_under_pointer(self.window.as_ptr(), frame_time_ms) };
        Ok(())
    }

    pub(crate) fn queue_mouse_move(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        buttons: u32,
    ) -> WebIdlResult<u64> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_queue_mouse_move(self.window.as_ptr(), x, y, buttons) })
    }

    pub(crate) fn move_hover_pointer(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        input_event_id: Option<u64>,
    ) -> WebIdlResult<()> {
        render_state_testing::move_pointer(cx, associated_document(cx), (x, y), input_event_id.unwrap_or(0));
        Ok(())
    }

    pub(crate) fn frame_scheduler_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_frame_scheduler_state()) })
    }

    pub(crate) fn synchronize_compositor(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_synchronize_compositor(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn hold_next_frame(&self, cx: &BrandedCallContext<'_>, hold: Utf16String) -> WebIdlResult<()> {
        let part = if hold == "claim" {
            FrameHold::StyleClaim
        } else if hold == "style" {
            FrameHold::Style
        } else {
            FrameHold::Recording
        };
        render_state_testing::hold_next_frame(cx, part);
        if part != FrameHold::StyleClaim {
            web_internals_hold_next_frame(hold == "layout");
        }
        Ok(())
    }

    pub(crate) fn last_frame_presented_by(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        // SAFETY: The document is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_last_frame_presented_by(document.cell().as_ptr())) })
    }

    pub(crate) fn display_list_window_scroll_positions(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        // SAFETY: The document is live, and the callee gives up the string.
        Ok(unsafe {
            Utf16String::from_raw_owned(web_internals_display_list_window_scroll_positions(
                document.cell().as_ptr(),
            ))
        })
    }

    pub(crate) fn last_frame_keyboard_scroll_state_is_current(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_last_frame_keyboard_scroll_state_is_current(self.window.as_ptr()) })
    }

    pub(crate) fn release_held_frame(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::release_held_frame(cx);
        web_internals_release_held_frame();
        Ok(())
    }

    pub(crate) fn rendering_update_holds_tasks_of(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        // SAFETY: The document is live.
        Ok(unsafe { web_internals_rendering_update_holds_tasks_of(document.cell().as_ptr()) })
    }

    pub(crate) fn update_compositor_animations(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_update_compositor_animations(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn animation_can_skip_per_frame_style_update(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(associated_animations(cx, node_of(&element), false)
            .iter()
            .find_map(AnimationRecordRef::effect)
            .is_some_and(|effect| effect.can_skip_per_frame_style_update()))
    }

    pub(crate) fn run_empty_animation_style_update_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_run_empty_animation_style_update_for_testing(self.window.as_ptr()) })
    }

    pub(crate) fn arm_compositor_animation_timers_for_testing(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_arm_compositor_animation_timers_for_testing(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn fire_compositor_animation_wakeup_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
        frame_time_ms: f64,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_fire_compositor_animation_wakeup_for_testing(self.window.as_ptr(), frame_time_ms) };
        Ok(())
    }

    pub(crate) fn force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(
                self.window.as_ptr(),
            );
        }
        Ok(())
    }

    pub(crate) fn request_reentrant_animation_style_flush_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<()> {
        // SAFETY: The window and the node are live.
        unsafe {
            web_internals_request_reentrant_animation_style_flush_for_testing(
                self.window.as_ptr(),
                node.cell().as_ptr(),
            );
        }
        Ok(())
    }

    pub(crate) fn request_full_layout_tree_update(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_request_full_layout_tree_update(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn signal_test_is_done(&self, cx: &BrandedCallContext<'_>, text: Utf16String) -> WebIdlResult<()> {
        self.finish_test(cx.vm(), text);
        Ok(())
    }

    fn finish_test(&self, vm: &Vm, text: Utf16String) {
        // NB: A listener may finish a test while the UI still owns input from its action sequence.
        if self.actions_running.get() {
            self.pending_action_test_result.replace(Some(text));
            return;
        }

        // Detach any virtual gamepads
        loop {
            let gamepad = self.gamepads.borrow_mut(vm).pop();
            let Some(gamepad) = gamepad else {
                break;
            };
            gamepad.disconnect_if_connected();
        }

        // SAFETY: The window is live, and the text is lent for the call.
        unsafe { web_internals_did_finish_test(self.window.as_ptr(), text.raw_identity()) };
    }

    pub(crate) fn force_incompatible_visual_context_tree_rebuild(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_force_incompatible_visual_context_tree_rebuild(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_force_dark_enabled(&self, _: &BrandedCallContext<'_>, enabled: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_force_dark_enabled(self.window.as_ptr(), enabled) };
        Ok(())
    }

    pub(crate) fn set_show_line_box_borders(&self, _: &BrandedCallContext<'_>, enabled: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_show_line_box_borders(self.window.as_ptr(), enabled) };
        Ok(())
    }

    pub(crate) fn set_force_dark_thresholds(
        &self,
        _: &BrandedCallContext<'_>,
        foreground: i32,
        background: i32,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_force_dark_thresholds(self.window.as_ptr(), foreground, background) };
        Ok(())
    }

    pub(crate) fn dump_visual_context_nodes(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(text(render_state_testing::dump_visual_context_nodes(
            cx,
            node_of(&element),
        )))
    }

    pub(crate) fn dump_compositor_animations(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let animations = render_state_testing::dump_compositor_animations(cx, associated_document(cx));
        let (mut wakeup_is_armed, mut observation_is_armed) = (false, false);
        // SAFETY: The window is live.
        unsafe {
            web_internals_compositor_animation_timers(
                self.window.as_ptr(),
                &mut wakeup_is_armed,
                &mut observation_is_armed,
            );
        }
        let mut dump = animations.to_utf16().into_owned();
        if wakeup_is_armed {
            dump.extend("wakeup timer armed\n".encode_utf16());
        }
        if observation_is_armed {
            dump.extend("observation timer armed\n".encode_utf16());
        }
        Ok(Utf16String::from_utf16(&dump))
    }

    pub(crate) fn send_mismatched_visual_context_tree_update_to_compositor(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_send_mismatched_visual_context_tree_update_to_compositor(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn load_reference_test_metadata(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the slot holds no exception.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_load_reference_test_metadata(exception, self.window.as_ptr())
        })
    }

    pub(crate) fn has_completed_initial_paint(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(font_computer(cx).has_completed_initial_paint())
    }

    pub(crate) fn initial_paint_had_pending_fonts(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(font_computer(cx).initial_paint_had_pending_fonts())
    }

    pub(crate) fn has_pending_image_loads(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_has_pending_image_loads(self.window.as_ptr()) })
    }

    pub(crate) fn had_user_edits(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(dom_bindings::document_had_user_edits(cx, associated_document(cx)))
    }

    pub(crate) fn update_layout_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::update_layout(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn update_visual_contexts_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::update_visual_contexts(cx, associated_document(cx));
        Ok(())
    }

    pub(crate) fn describe_owners_of_visual_context_nodes(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_describe_owners_of_visual_context_nodes(self.window.as_ptr()) })
    }

    pub(crate) fn begin_input_trace(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_begin_input_trace(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn recorded_display_list_blocks_wheel_event_at(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
    ) -> WebIdlResult<bool> {
        Ok(render_state_testing::recorded_display_list_blocks_wheel_event_at(
            cx,
            associated_document(cx),
            (x, y),
        ))
    }

    pub(crate) fn record_display_list_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
        paint_overlay: bool,
        cold: bool,
        finest_runs: bool,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_record_display_list_for_testing(self.window.as_ptr(), paint_overlay, cold, finest_runs);
        };
        Ok(())
    }

    pub(crate) fn resize_window(&self, _: &BrandedCallContext<'_>, width: i32, height: i32) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_resize_window(self.window.as_ptr(), width, height) };
        Ok(())
    }

    pub(crate) fn headless(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_headless(self.window.as_ptr()) })
    }

    pub(crate) fn screen_wake_lock_active(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_screen_wake_lock_active(self.window.as_ptr()) })
    }

    pub(crate) fn needs_repaint(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_needs_repaint(self.window.as_ptr()) })
    }

    pub(crate) fn needs_display_list_record(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_needs_display_list_record(self.window.as_ptr()) })
    }

    pub(crate) fn style_memory_of_frames(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        unsafe extern "C" fn append(documents: *mut c_void, document: NonNull<NodeCell>) {
            // SAFETY: The context is the vector below.
            unsafe { (*documents.cast::<Vec<NonNull<NodeCell>>>()).push(document) };
        }
        let mut documents: Vec<NonNull<NodeCell>> = Vec::new();
        // SAFETY: The window is live, and the vector outlives the call.
        unsafe {
            web_internals_for_each_active_document_of_frames(self.window.as_ptr(), (&raw mut documents).cast(), append);
        }
        // SAFETY: The navigables keep their active documents alive, and measuring them runs no script.
        let documents = documents.iter().map(|document| unsafe { document.as_ref() });
        Ok(render_state_testing::style_memory_of_documents(cx, documents) as u64)
    }

    pub(crate) fn style_engine_matched_rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        self.update_style(cx)?;
        Ok(render_state_testing::style_engine_matched_rules(
            cx,
            associated_document(cx),
        ))
    }

    pub(crate) fn update_style(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_update_style(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_user_style(&self, _: &BrandedCallContext<'_>, source: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the source is lent for the call.
        unsafe { web_internals_set_user_style(self.window.as_ptr(), source.raw_identity()) };
        Ok(())
    }

    pub(crate) fn set_preferred_color_scheme(
        &self,
        _: &BrandedCallContext<'_>,
        color_scheme: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the color_scheme is lent for the call.
        unsafe { web_internals_set_preferred_color_scheme(self.window.as_ptr(), color_scheme.raw_identity()) };
        Ok(())
    }

    pub(crate) fn set_page_focus(&self, _: &BrandedCallContext<'_>, has_focus: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_page_focus(self.window.as_ptr(), has_focus) };
        Ok(())
    }

    pub(crate) fn task_queue_length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(web_internals_task_queue_length())
    }

    pub(crate) fn canvas_color_scheme(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_canvas_color_scheme(self.window.as_ptr())) })
    }

    pub(crate) fn viewport_overflow_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // SAFETY: The window is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_viewport_overflow_x(self.window.as_ptr())) })
    }

    pub(crate) fn message_port_pending_outgoing_message_count(
        &self,
        _: &BrandedCallContext<'_>,
        port: Ref<MessagePort>,
    ) -> WebIdlResult<u64> {
        Ok(port.pending_outgoing_message_count() as u64)
    }

    pub(crate) fn fail_next_message_port_transfer(
        &self,
        _: &BrandedCallContext<'_>,
        port: Ref<MessagePort>,
    ) -> WebIdlResult<()> {
        port.fail_next_transfer_for_testing();
        Ok(())
    }

    pub(crate) fn message_ports_are_directly_entangled(
        &self,
        _: &BrandedCallContext<'_>,
        first: Ref<MessagePort>,
        second: Ref<MessagePort>,
    ) -> WebIdlResult<bool> {
        Ok(first.entangled_port() == Some(second) && second.entangled_port() == Some(first))
    }

    pub(crate) fn message_port_entanglement_kind(
        &self,
        _: &BrandedCallContext<'_>,
        port: Ref<MessagePort>,
    ) -> WebIdlResult<Utf16String> {
        Ok(Utf16String::from_ascii(port.entanglement_kind().as_bytes()))
    }

    pub(crate) fn message_port_transport_is_closed(
        &self,
        _: &BrandedCallContext<'_>,
        port: Ref<MessagePort>,
    ) -> WebIdlResult<bool> {
        Ok(port.transport_is_closed())
    }

    pub(crate) fn dictionary_lookup_at(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
    ) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: The window is live, and the callee gives up the string, if any.
        Ok(unsafe { nullable_string(web_internals_dictionary_lookup_at(self.window.as_ptr(), x, y)) })
    }

    pub(crate) fn add_spelling_error_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
        start: u32,
        end: u32,
    ) -> WebIdlResult<()> {
        if !spelling::add_marker_for_testing(cx, node_of(&node), start as usize, end as usize) {
            return Err(dom_exception("IndexSizeError", "No text to flag in that range"));
        }
        Ok(())
    }

    pub(crate) fn spelling_error_ranges(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(spelling::marker_ranges_for_testing(cx, node_of(&node)))
    }

    pub(crate) fn check_spelling_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        text: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        let is_available = editing_services(&document(cx)) & EDITING_SERVICE_SPELL_CHECKING != 0;
        Ok(ask_text_service(
            cx,
            is_available,
            "Spellchecking is unavailable",
            |page, answer| {
                PageState::check_spelling_for_testing(page, cx.vm(), &text, answer);
            },
        ))
    }

    pub(crate) fn spell_check_settled<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(text_service_settled(cx, TextService::SpellChecking))
    }

    pub(crate) fn translate_page(&self, cx: &BrandedCallContext<'_>, target_language: Utf16String) -> WebIdlResult<()> {
        page(cx).request_translation_for_testing(&target_language);
        Ok(())
    }

    pub(crate) fn translation_settled<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        Ok(promise_of_steps(cx, |steps| {
            PageState::when_translation_settled(page(cx), cx.vm(), steps);
        }))
    }

    pub(crate) fn request_writing_suggestion_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        text: Utf16String,
        caret_offset: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        let is_available = editing_services(&document(cx)) & EDITING_SERVICE_WRITING_SUGGESTIONS != 0;
        Ok(ask_text_service(
            cx,
            is_available,
            "Writing suggestions are unavailable",
            |page, answer| {
                PageState::suggest_writing_for_testing(page, cx.vm(), &text, caret_offset, answer);
            },
        ))
    }

    pub(crate) fn writing_suggestion(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let suggestion = page(cx).showing_writing_suggestion(cx.vm());
        Ok(suggestion.unwrap_or_else(|| Utf16String::from_utf8("(none)")))
    }

    pub(crate) fn writing_suggestion_settled<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(text_service_settled(cx, TextService::WritingSuggestions))
    }

    pub(crate) fn writing_suggestion_request_sent<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(promise_of_steps(cx, |steps| {
            page(cx).when_writing_suggestion_requested(cx.vm(), steps);
        }))
    }

    pub(crate) fn text_replacement_settled<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(text_service_settled(cx, TextService::TextReplacement))
    }

    pub(crate) fn gc(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_gc();
        Ok(())
    }

    pub(crate) fn release_memory(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_release_memory();
        Ok(())
    }

    pub(crate) fn gc_async(
        &self,
        _: &BrandedCallContext<'_>,
        promise: StoredPromise,
        move_cells: bool,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // SAFETY: The promise is live.
        unsafe { web_internals_gc_async(move_cells, promise.as_ptr().cast()) };
        Ok(())
    }

    pub(crate) fn worker_agent_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(web_internals_worker_agent_count())
    }

    pub(crate) fn network_body_pump_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(web_internals_network_body_pump_count())
    }

    pub(crate) fn speculative_request_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(web_internals_speculative_request_count())
    }

    pub(crate) fn set_time_zone(
        &self,
        cx: &BrandedCallContext<'_>,
        time_zone: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        let mut previous_time_zone = 0;
        // SAFETY: The slot holds no exception, and the time zone is lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_set_time_zone(exception, time_zone.raw_identity(), &mut previous_time_zone)
        })?;
        // SAFETY: The callee gives up the string when it succeeds.
        Ok(unsafe { Utf16String::from_raw_owned(previous_time_zone) })
    }

    pub(crate) fn generate_text_fragment_url(
        &self,
        _: &BrandedCallContext<'_>,
        range: Ref<Range>,
        current_url: UsvString,
    ) -> WebIdlResult<Option<Utf16String>> {
        let current_url = Utf16String::from(current_url);
        // SAFETY: The window and the range are live, the URL is lent for the call, and the callee gives up the
        // string, if any.
        Ok(unsafe {
            nullable_string(web_internals_generate_text_fragment_url(
                self.window.as_ptr(),
                cell_into_abi(range),
                current_url.raw_identity(),
            ))
        })
    }

    pub(crate) fn complete_console_input(
        &self,
        cx: &BrandedCallContext<'_>,
        input: Utf16String,
    ) -> WebIdlResult<Option<Vec<Utf16String>>> {
        let realm = settings_object_of_realm(cx.vm(), cx.realm()).realm();
        let input = Utf16View::of_string(&input).to_wtf8();
        let completion = with_temporary_execution_context(realm, || {
            console_input_completion::complete_console_input(cx.vm(), realm, &input)
        });
        Ok(completion.map(|completion| {
            completion
                .matches
                .iter()
                .map(|name| utf16_string_of_utf8(ak::Span::new(name)))
                .collect()
        }))
    }

    pub(crate) fn current_caret_rect(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMRect>>> {
        // SAFETY: The window is live.
        let rect = unsafe { web_internals_current_caret_rect(self.window.as_ptr()) };
        // SAFETY: C++ returns a live DOMRect, or null.
        Ok((!rect.is_null()).then(|| unsafe { cell_from_abi(rect) }))
    }

    pub(crate) fn activate_spelling_menu_item<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        item: SpellingMenuItem,
        guess_index: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        let pending = PendingAnswer::new(cx);
        let promise = pending.promise;
        page(cx).activate_spelling_menu_item(cx.vm(), item as u8, guess_index, pending);
        Ok(promise.load_as_operation_result(cx))
    }

    pub(crate) fn grant_transient_activation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_grant_transient_activation(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_blocks_pop_ups(&self, _: &BrandedCallContext<'_>, blocks: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_blocks_pop_ups(self.window.as_ptr(), blocks) };
        Ok(())
    }

    pub(crate) fn spoof_current_url(&self, _: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, and the URL is lent for the call.
        unsafe { web_internals_spoof_current_url(self.window.as_ptr(), url.raw_identity()) };
        Ok(())
    }

    pub(crate) fn spoof_current_origin_in_this_process(
        &self,
        _: &BrandedCallContext<'_>,
        url: UsvString,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, and the URL is lent for the call.
        unsafe { web_internals_spoof_current_origin_in_this_process(self.window.as_ptr(), url.raw_identity()) };
        Ok(())
    }

    pub(crate) fn spoof_current_url_in_this_process(
        &self,
        _: &BrandedCallContext<'_>,
        url: UsvString,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, and the URL is lent for the call.
        unsafe { web_internals_spoof_current_url_in_this_process(self.window.as_ptr(), url.raw_identity()) };
        Ok(())
    }

    pub(crate) fn set_navigator_compatibility_mode(
        &self,
        _: &BrandedCallContext<'_>,
        mode: InternalsNavigatorCompatibilityMode,
    ) -> WebIdlResult<()> {
        web_internals_set_navigator_compatibility_mode(mode);
        Ok(())
    }

    pub(crate) fn load_url(&self, _: &BrandedCallContext<'_>, url: UsvString) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, and the URL is lent for the call.
        unsafe { web_internals_load_url(self.window.as_ptr(), url.raw_identity()) };
        Ok(())
    }

    pub(crate) fn has_cookie_for_url(
        &self,
        cx: &BrandedCallContext<'_>,
        url: Utf16String,
        name: ByteString,
        value: ByteString,
    ) -> WebIdlResult<bool> {
        let name = Utf16String::from_latin1(name.as_bytes());
        let value = Utf16String::from_latin1(value.as_bytes());
        let mut has_cookie = false;
        // SAFETY: The window is live, the slot holds no exception, and the strings are lent for the call.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_has_cookie_for_url(
                exception,
                self.window.as_ptr(),
                url.raw_identity(),
                name.raw_identity(),
                value.raw_identity(),
                &mut has_cookie,
            )
        })?;
        Ok(has_cookie)
    }

    pub(crate) fn set_environments_top_level_url(
        &self,
        _: &BrandedCallContext<'_>,
        url: UsvString,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        // SAFETY: The window is live, and the URL is lent for the call.
        unsafe { web_internals_set_environments_top_level_url(self.window.as_ptr(), url.raw_identity()) };
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn set_geolocation_emulated_position(
        &self,
        cx: &BrandedCallContext<'_>,
        latitude: f64,
        longitude: f64,
        accuracy: f64,
        altitude: Option<f64>,
        altitude_accuracy: Option<f64>,
        heading: Option<f64>,
        speed: Option<f64>,
    ) -> WebIdlResult<()> {
        let coordinates = allocate(cx.vm(), |_| GeolocationCoordinates {
            accuracy,
            latitude,
            longitude,
            altitude,
            altitude_accuracy,
            heading,
            speed,
        });
        page(cx).set_emulated_position_data(cx.vm(), EmulatedPositionData::Coordinates(coordinates));
        Ok(())
    }

    /// Every position request then fails with POSITION_UNAVAILABLE, as it does when no position can be found.
    pub(crate) fn set_geolocation_emulated_position_unavailable(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        let data = EmulatedPositionData::Error(GeolocationPositionErrorCode::PositionUnavailable);
        page(cx).set_emulated_position_data(cx.vm(), data);
        Ok(())
    }

    pub(crate) fn request_permission<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        let mut exception = HookException::new();
        // SAFETY: The window is live, the slot holds no exception, and the name is lent for the call.
        let promise =
            unsafe { web_internals_request_permission(&raw mut exception, self.window.as_ptr(), name.raw_identity()) };
        if promise.is_null() {
            return Err(hook_exception(cx.vm(), &mut exception));
        }
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn set_permission<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: Utf16String,
        state: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live, and the name and the state are lent for the call.
        let promise =
            unsafe { web_internals_set_permission(self.window.as_ptr(), name.raw_identity(), state.raw_identity()) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn request_display_capture<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        monitors: bool,
        windows: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        let mut exception = HookException::new();
        // SAFETY: The window is live, and the slot holds no exception.
        let promise = unsafe {
            web_internals_request_display_capture(&raw mut exception, self.window.as_ptr(), monitors, windows)
        };
        if promise.is_null() {
            return Err(hook_exception(cx.vm(), &mut exception));
        }
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn advance_permission_clock<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        milliseconds: u64,
    ) -> WebIdlResult<world::Promise<'w>> {
        // SAFETY: The window is live.
        let promise = unsafe { web_internals_advance_permission_clock(self.window.as_ptr(), milliseconds) };
        Ok(cpp_promise(cx, promise))
    }

    pub(crate) fn permission_cache_origins(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
        let mut strings: Vec<Utf16String> = Vec::new();
        // SAFETY: The strings are lent for the call.
        unsafe { web_internals_permission_cache_origins((&raw mut strings).cast(), append_string) };
        Ok(strings)
    }

    pub(crate) fn decoded_image_frame_size(
        &self,
        _: &BrandedCallContext<'_>,
        image: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        // SAFETY: The image is live, and the callee gives up the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_internals_decoded_image_frame_size(image.cell().as_ptr())) })
    }

    pub(crate) fn set_delay_before_decoding_images_smaller(
        &self,
        _: &BrandedCallContext<'_>,
        milliseconds: u32,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_delay_before_decoding_still_images_smaller(self.window.as_ptr(), milliseconds) };
        Ok(())
    }

    pub(crate) fn create_xml_http_request_for_document(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Ref<XMLHttpRequest>> {
        // SAFETY: The wrapper keeps the document alive.
        let document = unsafe { CppDocument::from_raw(document.cell_ptr().as_ptr()) };
        let window = document.window().expect("the document has a window");
        // SAFETY: The window is live.
        let realm =
            unsafe { principal_realm_of_window(NonNull::new(window.as_ptr()).expect("a CppWindow holds a Window")) };
        Ok(XMLHttpRequest::create(cx.vm(), realm))
    }

    pub(crate) fn dispatch_user_activated_event(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        event: AnyEvent,
    ) -> WebIdlResult<bool> {
        let mut dispatch_result = false;
        // SAFETY: The target and the event are live, and the slot holds no exception.
        run_internals_steps(cx, |exception| unsafe {
            web_internals_dispatch_user_activated_event(
                exception,
                target.cell().as_ptr(),
                event.cell(),
                &mut dispatch_result,
            )
        })?;
        Ok(dispatch_result)
    }

    pub(crate) fn clear_element(&self, cx: &BrandedCallContext<'_>, element: CppInterface) -> WebIdlResult<()> {
        dom_bindings::run_clear_algorithm(cx, node_of(&element));
        Ok(())
    }

    pub(crate) fn active_favicon(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        // SAFETY: The window is live.
        let favicon = unsafe { web_internals_active_favicon(self.window.as_ptr()) };
        // SAFETY: C++ returns a live node, or null.
        Ok(unsafe { wrapped_cpp_object(cx, favicon) })
    }

    pub(crate) fn image_request_urls(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Vec<UsvString>> {
        let mut urls: Vec<Utf16String> = Vec::new();
        // SAFETY: The document is live, and the URLs are lent for the call.
        unsafe {
            web_internals_image_request_urls(document.cell().as_ptr(), (&raw mut urls).cast(), append_string);
        }
        Ok(urls.into_iter().map(UsvString::from_ascii_string).collect())
    }

    pub(crate) fn set_font_display_time(
        &self,
        cx: &BrandedCallContext<'_>,
        font_face: Ref<FontFace>,
        milliseconds: u32,
    ) -> WebIdlResult<()> {
        font_face.set_font_display_time_for_testing(cx.vm(), milliseconds);
        Ok(())
    }

    pub(crate) fn insert_css(
        &self,
        _: &BrandedCallContext<'_>,
        css: Utf16String,
        origin: InternalsCSSOrigin,
    ) -> WebIdlResult<u64> {
        // SAFETY: The window is live, and the CSS is lent for the call.
        Ok(unsafe { web_internals_insert_css(self.window.as_ptr(), css.raw_identity(), origin) })
    }

    pub(crate) fn remove_css(
        &self,
        _: &BrandedCallContext<'_>,
        css: Utf16String,
        origin: InternalsCSSOrigin,
    ) -> WebIdlResult<bool> {
        // SAFETY: The window is live, and the CSS is lent for the call.
        Ok(unsafe { web_internals_remove_css(self.window.as_ptr(), css.raw_identity(), origin) })
    }

    pub(crate) fn begin_layout_trace(
        &self,
        cx: &BrandedCallContext<'_>,
        options: LayoutTraceOptions,
    ) -> WebIdlResult<()> {
        render_state_testing::begin_layout_trace(cx, associated_document(cx), options.tree_builds);
        Ok(())
    }

    pub(crate) fn dump_display_list(
        &self,
        _: &BrandedCallContext<'_>,
        options: DisplayListDumpOptions,
    ) -> WebIdlResult<Utf16String> {
        let jsonl = options.format == DisplayListDumpFormat::Jsonl;
        // SAFETY: The window is live, and the callee gives up the string.
        Ok(unsafe {
            Utf16String::from_raw_owned(web_internals_dump_display_list(
                self.window.as_ptr(),
                options.owners,
                options.text,
                options.fonts,
                options.record_ids,
                options.chunks,
                options.raw_node_indices,
                jsonl,
            ))
        })
    }

    pub(crate) fn dump_display_list_changes(
        &self,
        _: &BrandedCallContext<'_>,
        options: DisplayListDumpOptions,
    ) -> WebIdlResult<Utf16String> {
        let mut document_id = 0;
        // SAFETY: The window is live, and the callee gives up the string.
        let jsonl = unsafe {
            Utf16String::from_raw_owned(web_internals_dump_display_list_for_changes(
                self.window.as_ptr(),
                options.raw_node_indices,
                &mut document_id,
            ))
        };
        let previous = self
            .display_list_dump_for_changes
            .replace(Some(DisplayListDumpForChanges {
                document_id,
                jsonl: jsonl.clone(),
            }))
            .filter(|previous| previous.document_id == document_id);
        Ok(text(render_state_testing::display_list_dump_changes(
            previous
                .map(|previous| String::from_utf16_lossy(&previous.jsonl.to_utf16()))
                .as_deref(),
            &String::from_utf16_lossy(&jsonl.to_utf16()),
        )))
    }

    pub(crate) fn set_highlighted_node(
        &self,
        _: &BrandedCallContext<'_>,
        node: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        let node = node.map_or(core::ptr::null_mut(), |node| node.cell().as_ptr());
        // SAFETY: The window is live, and so is the node, if any.
        unsafe { web_internals_set_highlighted_node(self.window.as_ptr(), node) };
        Ok(())
    }

    pub(crate) fn dump_style_records(
        &self,
        cx: &BrandedCallContext<'_>,
        root: Option<CppInterface>,
        options: StyleRecordsDumpOptions,
    ) -> WebIdlResult<Utf16String> {
        if !options.layout {
            // SAFETY: The window is live.
            unsafe { web_internals_update_style(self.window.as_ptr()) };
        }
        Ok(render_state_testing::dump_style_records(
            cx,
            root.as_ref().map_or_else(|| associated_document(cx), node_of),
            StyleRecordsDumpFacts {
                custom_property_environments: options.custom_property_environments,
                layout: options.layout,
                groups: options.groups,
            },
        ))
    }

    pub(crate) fn click_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        promise: StoredPromise,
        x: f64,
        y: f64,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // SAFETY: The window and the promise are live.
        unsafe { web_internals_click_through_ui_process(self.window.as_ptr(), x, y, promise.as_ptr().cast()) };
        Ok(())
    }

    pub(crate) fn mouse_event_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        promise: StoredPromise,
        r#type: MouseEventThroughUIProcessType,
        x: f64,
        y: f64,
        options: MouseEventThroughUIProcessOptions,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        let pointer = options.pointer.as_ref().map(|pointer| PointerInit {
            pointer_id: pointer.pointer_id,
            twist: pointer.twist,
            width: pointer.width,
            height: pointer.height,
            pressure: pointer.pressure,
            tangential_pressure: pointer.tangential_pressure,
            tilt_x: pointer.tilt_x.as_ref(),
            tilt_y: pointer.tilt_y.as_ref(),
            altitude_angle: pointer.altitude_angle.as_ref(),
            azimuth_angle: pointer.azimuth_angle.as_ref(),
            pointer_type: pointer.pointer_type.raw_identity(),
        });
        let event_options = MouseEventOptions {
            button: options.button,
            modifiers: options.modifiers,
            click_count: options.click_count,
            buttons: options.buttons.as_ref(),
            locked_pointer_movement: options.locked_pointer_movement.as_ref(),
            pointer: pointer.as_ref(),
        };
        // SAFETY: The window and the promise are live, and the options are lent for the call.
        unsafe {
            web_internals_mouse_event_through_ui_process(
                self.window.as_ptr(),
                r#type,
                x,
                y,
                &event_options,
                promise.as_ptr().cast(),
            );
        }
        Ok(())
    }

    /// Runs an action sequence, which the steps start, unless one is running.
    fn run_actions(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        start: impl FnOnce(PageStateRef, CppBrowsingContext, Completion),
    ) {
        if this.actions_running.replace(true) {
            promise.reject(cx.vm(), Utf16String::from_utf8("An action sequence is already running"));
            return;
        }
        let browsing_context = this
            .window
            .browsing_context()
            .expect("a document that runs script has one");
        let completion = Completion::Internals {
            internals: *this,
            promise,
        };
        start(PageState::of_document(&document(cx)), browsing_context, completion);
    }

    /// Called once the actions of perform_actions() or release_actions() have finished and their promise is settled.
    pub(crate) fn did_finish_actions(&self, vm: &Vm) {
        self.actions_running.set(false);
        if let Some(text) = self.pending_action_test_result.take() {
            self.finish_test(vm, text);
        }
    }

    pub(crate) fn perform_actions(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        actions: Utf16String,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let mut parameters = None;
        let mut take_in = |nodes: &[JsonNode<'_>]| parameters = Some(Json::of_nodes(&mut nodes.iter()));
        let (context, steps) = json_node_steps(&mut take_in);
        // SAFETY: The actions are lent for the call, which the context outlives.
        unsafe { web_internals_lend_json(actions.raw_identity(), context, steps) };
        let Some(parameters) = parameters else {
            promise.reject(vm, Utf16String::from_utf8("Invalid action JSON"));
            return Ok(());
        };

        // SAFETY: The window is live.
        unsafe { web_internals_synchronize_compositor(this.window.as_ptr()) };
        let options = ActionsOptions::WebElementOrigins;
        Self::run_actions(this, cx, promise, |page, browsing_context, completion| {
            perform_actions(vm, page, browsing_context, &parameters, options, completion);
        });
        Ok(())
    }

    pub(crate) fn web_element_reference(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        let browsing_context = self
            .window
            .browsing_context()
            .expect("a document that runs script has one");
        // SAFETY: The element is live.
        let element = unsafe { DomNode::from_ptr(element.cell().as_ptr()) }.expect("the element is not null");
        let reference = get_or_create_a_reference(cx.vm(), &browsing_context, element)
            .map_err(|_| dom_exception("InvalidStateError", "The window is closed"))?;
        Ok(Utf16String::from_utf8(&reference))
    }

    /// https://w3c.github.io/webdriver/#release-actions
    pub(crate) fn release_actions(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
    ) -> WebIdlResult<()> {
        let options = ActionsOptions::WebElementOrigins;
        Self::run_actions(this, cx, promise, |page, browsing_context, completion| {
            release_actions(cx.vm(), page, browsing_context, options, completion);
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn wheel_through_ui_process(
        &self,
        _: &BrandedCallContext<'_>,
        promise: StoredPromise,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        scroll_gesture_phase: ScrollGesturePhase,
        ticks: WheelTicks,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // SAFETY: The window and the promise are live.
        unsafe {
            web_internals_wheel_through_ui_process(
                self.window.as_ptr(),
                x,
                y,
                delta_x,
                delta_y,
                precise,
                scroll_gesture_phase,
                ticks.x.as_ref(),
                ticks.y.as_ref(),
                modifiers,
                promise.as_ptr().cast(),
            );
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn wheel(
        &self,
        _: &BrandedCallContext<'_>,
        promise: StoredPromise,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        scroll_gesture_phase: ScrollGesturePhase,
        ticks: WheelTicks,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // SAFETY: The window and the promise are live.
        unsafe {
            web_internals_wheel(
                self.window.as_ptr(),
                x,
                y,
                delta_x,
                delta_y,
                precise,
                scroll_gesture_phase,
                ticks.x.as_ref(),
                ticks.y.as_ref(),
                promise.as_ptr().cast(),
            );
        }
        Ok(())
    }

    pub(crate) fn deliver_audio_frames(
        &self,
        _: &BrandedCallContext<'_>,
        track: AnyMediaStreamTrack,
        sample_rate: u32,
        samples: Vec<f32>,
        channels: u32,
    ) -> WebIdlResult<()> {
        // SAFETY: The track is live, and the samples are lent for the call.
        unsafe {
            web_internals_deliver_audio_frames(track.as_abi(), sample_rate, ak::Span::new(&samples), channels);
        }
        Ok(())
    }

    pub(crate) fn deliver_audio_frames_while_main_thread_is_blocked(
        &self,
        _: &BrandedCallContext<'_>,
        track: AnyMediaStreamTrack,
        sample_rate: u32,
        samples: Vec<f32>,
        channels: u32,
    ) -> WebIdlResult<()> {
        // SAFETY: The track is live, and the samples are lent for the call.
        unsafe {
            web_internals_deliver_audio_frames_while_main_thread_is_blocked(
                track.as_abi(),
                sample_rate,
                ak::Span::new(&samples),
                channels,
            );
        }
        Ok(())
    }

    pub(crate) fn create_encoded_video_track(
        &self,
        cx: &BrandedCallContext<'_>,
        media: BufferSource,
        answers_key_frame_requests: bool,
    ) -> WebIdlResult<AnyMediaStreamTrack> {
        // SAFETY: Copying the bytes neither runs script nor allocates a cell.
        let media = unsafe { media.with_bytes(<[u8]>::to_vec) };
        let mut exception = HookException::new();
        // SAFETY: The slot holds no exception, and the media is lent for the call.
        let track = unsafe {
            web_internals_create_encoded_video_track(
                &raw mut exception,
                ak::Span::new(&media),
                answers_key_frame_requests,
            )
        };
        if track.is_null() {
            return Err(hook_exception(cx.vm(), &mut exception));
        }
        // SAFETY: C++ returns a live track.
        Ok(AnyMediaStreamTrack::from_abi(unsafe { InterfaceCell::from_raw(track) }))
    }

    pub(crate) fn connect_virtual_gamepad(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<InternalGamepad>> {
        // SAFETY: The window is live, and C++ returns a live InternalGamepad.
        let gamepad = unsafe { cell_from_abi(web_internals_connect_virtual_gamepad(self.window.as_ptr())) };
        self.gamepads.borrow_mut(cx.vm()).push(gamepad);
        Ok(gamepad)
    }

    pub(crate) fn trigger_now_playing_action_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
        action: MediaSessionAction,
        details: InternalMediaSessionActionDetails,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_trigger_now_playing_action_for_testing(
                self.window.as_ptr(),
                action,
                details.seek_offset.as_ref(),
                details.seek_time.as_ref(),
                details.fast_seek.as_ref(),
            );
        }
        Ok(())
    }

    pub(crate) fn trigger_media_session_action(
        &self,
        _: &BrandedCallContext<'_>,
        action: MediaSessionAction,
        details: InternalMediaSessionActionDetails,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe {
            web_internals_trigger_media_session_action(
                self.window.as_ptr(),
                action,
                details.seek_offset.as_ref(),
                details.seek_time.as_ref(),
                details.fast_seek.as_ref(),
            );
        }
        Ok(())
    }

    pub(crate) fn create_stream_pulling_from_bytes(
        &self,
        _: &BrandedCallContext<'_>,
        bytes: ByteString,
        pull_size: u32,
    ) -> WebIdlResult<Ref<ReadableStream>> {
        // SAFETY: The window is live, the bytes are lent for the call, and C++ returns a live ReadableStream.
        Ok(unsafe {
            cell_from_abi(web_internals_create_stream_pulling_from_bytes(
                self.window.as_ptr(),
                ak::Span::new(bytes.as_bytes()),
                pull_size,
            ))
        })
    }
}
