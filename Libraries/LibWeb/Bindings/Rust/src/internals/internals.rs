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

use ak::time::Duration;
use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::display_list::commands::UniqueNodeId;
use libcompositing_rust::ipc_types::Web_InputTraceStage as InputTraceStage;
use libcompositing_rust::scrolling::{
    AsyncScrollNodeKind, AsyncScrollNodeStableID, FirstWheelStepRouteForTesting, InputRoutingDecision,
};
use libhttp_rust::hsts::{ParsedHstsPolicy, parse_header};
use libipc_rust::cpp_connection::CppConnection;
use libipc_rust::wire::{AsyncMessage, Decode, Encode, EndpointMessage, SyncMessage, Utf8String};
use libjs_rust::api::{
    Array, CellRoot, DEFAULT_ATTRIBUTES, EmbedderClass, EmbedderValue, ErrorKind, ErrorType, Gc, GcRefCell, MarkedVec,
    Object, PropertyKey, Realm, Strict, Throw, Trace, Utf16View, Value, Vm, can_be_held_weakly,
    compile_function_now as js_compile_function_now, functions_share_code as js_functions_share_code, wrappable_of,
};
use libscreencapture_rust::ipc_types::{
    ScreenCapture_BrowserPickerAnswerForTesting as BrowserPickerAnswer,
    ScreenCapture_DisplayCaptureDenial as DisplayCaptureDenial,
    ScreenCapture_DisplayCaptureOutcome as DisplayCaptureOutcome, ScreenCapture_SelectionOptions as SelectionOptions,
    ScreenCapture_SourceEnd as SourceEnd, ScreenCapture_SurfaceKind as SurfaceKind,
    ScreenCapture_SyntheticSelection as SyntheticSelection,
};
use liburl_rust::url::{ExcludeFragment, HostKind};
use liburl_rust::{BasicParseOptions, RustUrl, Url, basic_parse};
use libweb_rust::dom::bindings::{self as dom_bindings, AccessibilityReport, MediaFlag};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::render_state_testing::{self, FrameHold, StyleRecordsDumpFacts};
use libweb_rust::html::decoded_image::AnimatedImageFactsForTesting;
use libweb_rust::html::navigable_container::content_navigable_id;
use libweb_rust::html::pointer_input;
use libweb_rust::scope_sheets::{self, FfiInjectedOrigin};

use crate::animations::animation::{Animation, existing_animation_object};
use crate::animations::animation_timeline::{AnyAnimationTimeline, timeline_object_of_record};
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{BufferSource, ByteString, CppInterface, UsvString, window_proxy_from_object};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm, wrap_wrappable, wrapped_cpp_object};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::{
    CppWindow, realm_window_associated_document, window_cell_of_global_object, window_from_global_object,
};
use crate::bindings::interface::{
    InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, with_temporary_execution_context, wrap,
};
use crate::bindings::promise::{OnceSteps, WaitingSteps, promise_from_abi, promise_object};
use crate::bindings::world::{
    self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue, ValueOfOtherWorlds, with_call_context,
};
use crate::bindings::world_realms::{principal_realm_of_window, realm_execution_context_of_world_for_window};
use crate::bindings::wrapper_world::extension_world;
use crate::clipboard::clipboard_actions::ContentToPaste;
use crate::clipboard::system_clipboard::{Data, Representation};
use crate::compositor_connection::CompositorContext;
use crate::css::font_computer::FontComputerRef;
use crate::css::font_face::FontFace;
use crate::dom::abstract_range::cell_of_range;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::document_or_shadow_root::query_selector_all_nodes;
use crate::dom::element::CppElement;
use crate::dom::event::AnyEvent;
use crate::dom::html_collection::AnyHTMLCollection;
use crate::dom::node_iterator::node_of_wrapper;
use crate::dom::range::Range;
use crate::geolocation::geolocation_coordinates::GeolocationCoordinates;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;
use crate::geometry::dom_point_read_only::DOMPointReadOnly;
use crate::geometry::dom_rect::DOMRect;
use crate::html::animation_frame_callbacks::has_animation_frame_callbacks;
use crate::html::autoplay::{AutoplayPolicy, set_autoplay_policy};
use crate::html::console_input_completion;
use crate::html::decoded_image_data::{animated_facts_for_testing, data_from_ref};
use crate::html::devtools_object_table::{DebuggerObjectProperties, LoggedObjects, OwnedObjectTable, PropertiesError};
use crate::html::favicon::active_favicon;
use crate::html::message_port::MessagePort;
use crate::html::navigable::CppBrowsingContext;
use crate::html::scripts::javascript_state_of;
use crate::html::selected_file::{FileOrContents, SelectedFile};
use crate::html::shared_resource_request::for_each_shared_resource_request_of;
use crate::html::timers::{GlobalTimersRef, timers_of, timers_of_window_if_any, unsafe_shared_current_time};
use crate::html::visibility_state::VisibilityState;
use crate::html::window_proxy::{window_in_this_process, window_proxy_core};
use crate::infra::json::utf16_string_of_utf8;
use crate::internals::byte_stream::stream_of_bytes;
use crate::internals::internal_animation_timeline::InternalAnimationTimeline;
use crate::internals::internal_gamepad::InternalGamepad;
use crate::internals::session_history;
use crate::ipc_types::web_content_client::messages::*;
use crate::ipc_types::web_content_test_client::messages::*;
use crate::ipc_types::{web_content_client, web_content_test_client};
use crate::loader::source_highlighter::highlight_source;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::media_session::active_media_session::{self, FfiMediaSessionState};
use crate::media_session::media_session::{MediaSessionAction, MediaSessionActionDetails};
use crate::notifications_api::notification::Notification;
use crate::page::editing_commands;
use crate::page::find_in_page::{self, SearchDirection};
use crate::page::geolocation::EmulatedPositionData;
use crate::page::media_context_menu::{
    MediaContextMenuAction, run_media_context_menu_action, set_media_context_menu_playback_rate,
};
use crate::page::media_elements::document_is_playing_audio;
use crate::page::page_client::response_to;
use crate::page::state::{PageState, PageStateRef};
use crate::page::text_services::{TextService, editing_services};
use crate::permissions::permissions::PermissionName;
use crate::permissions_api::permission_status::PermissionState;
use crate::permissions_api::permission_store::cached_origins_for_testing;
use crate::permissions_api::permissions::{DeviceIsNamed, request_permission_to_use};
use crate::service_worker::service_worker::ServiceWorker;
use crate::storage_api::storage_area_mirror::StorageEndpointType;
use crate::streams::readable_stream::ReadableStream;
use crate::web_assembly::is_object_of_webassembly;
use crate::web_rtc::rtc_encoded_audio_frame::{self, RTCEncodedAudioFrame};
use crate::web_rtc::rtc_encoded_video_frame::{self, RTCEncodedVideoFrame};
use crate::webdriver::action_objects::ActionsOptions;
use crate::webdriver::element_references::get_or_create_a_reference;
use crate::webdriver::input_commands::{Completion, perform_actions, release_actions};
use crate::webdriver::json::{
    ErrorSlot, Json, JsonBuilder, JsonCloneSteps, JsonNode, JsonNodeSteps, JsonObject, js_value_of_json_nodes,
    json_clone_steps, json_node_steps,
};
use crate::xhr::xml_http_request::XMLHttpRequest;
use libweb_rust::dom::collection::has_valid_cache;
use libweb_rust::dom::node_directory::live_node_from_unique_id;
use libweb_rust::editing::document_editing::{EDITING_SERVICE_SPELL_CHECKING, EDITING_SERVICE_WRITING_SUGGESTIONS};
use libweb_rust::editing::spelling;
use libweb_rust::web_animations::{
    self, TimelineDescription, TimelineRecordRef, associated_animations, pseudo_element_name,
};
use libweb_rust::{AnimationRecordRef, domurl};

/// Laid out as SpellingMenuActionForTesting.
#[repr(u8)]
#[derive(Clone, Copy, Encode, Decode)]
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

#[derive(Clone, Copy)]
pub(crate) enum InternalsCSSOrigin {
    Author,
    User,
}

impl From<InternalsCSSOrigin> for FfiInjectedOrigin {
    fn from(origin: InternalsCSSOrigin) -> Self {
        match origin {
            InternalsCSSOrigin::Author => Self::Author,
            InternalsCSSOrigin::User => Self::User,
        }
    }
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
    /// A classic script of the source, an AK::Utf16String that the caller gives up, of the realm, which the global
    /// object of the settings object has in a wrapper world other than the main one.
    fn web_internals_create_world_script(
        settings_object: *mut c_void,
        world_realm: *mut c_void,
        source: usize,
    ) -> NonNull<c_void>;

    /// Lends the scrolling state of the compositor to the steps, and returns the document that it names, if any.
    fn web_internals_compositor_scroll_state(
        window: *mut c_void,
        scroller: *mut c_void,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );

    fn web_internals_take_context_menu_request(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);
    fn web_internals_media_session_state(
        state: Option<&FfiMediaSessionState>,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );
    fn web_internals_now_playing_state_for_testing(window: *mut c_void, context: *mut c_void, steps: JsonNodeSteps);

    fn web_internals_image_animation_state(
        window: *mut c_void,
        facts: &AnimatedImageFactsForTesting,
        context: *mut c_void,
        steps: JsonNodeSteps,
    );

    /// A reference to the text of the JSON value that the steps append.
    fn web_internals_json_text(context: *mut c_void, steps: JsonCloneSteps) -> usize;
    fn web_internals_did_receive_reference_test_metadata(
        window: *mut c_void,
        context: *mut c_void,
        steps: JsonCloneSteps,
    );
    fn web_internals_take_input_trace(
        window: *mut c_void,
        records: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, &InputTraceRecord),
    );
    /// Writes where the compositor routes the wheel, with the document that decided it as the target, if it answers.
    fn web_internals_compositor_wheel_target_at(
        window: *mut c_void,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        route: &mut InputTraceRecord,
    );
    /// A reference to the text of what DevTools lists when an object is expanded, which the steps list: the names of
    /// its own properties, and if asked for, the class of its prototype.
    fn web_internals_devtools_properties_text(
        context: *mut c_void,
        steps: DevToolsPropertiesSteps,
        with_prototype: bool,
    ) -> usize;

    fn web_internals_pinch(window: *mut c_void, x: f64, y: f64, scale_delta: f64, modifiers: u16);
    fn web_internals_pinch_through_ui_process(
        window: *mut c_void,
        x: f64,
        y: f64,
        scale_delta: f64,
        continues_gesture: bool,
    );
    fn web_internals_reset_zoom(window: *mut c_void);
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
    fn web_internals_simulate_drag_start(window: *mut c_void, x: f64, y: f64, mime_type: usize, contents: usize);
    fn web_internals_simulate_drag_move(window: *mut c_void, x: f64, y: f64);
    fn web_internals_simulate_drop(window: *mut c_void, x: f64, y: f64);
    fn web_internals_set_accessibility_interested(window: *mut c_void);
    fn web_internals_set_listen_for_dom_mutations(window: *mut c_void);
    fn web_internals_delete_all_cookies(window: *mut c_void) -> *mut c_void;
    safe fn web_internals_set_http_memory_cache_enabled(enabled: bool) -> bool;
    fn web_internals_compiled_script_cache_contains(window: *mut c_void, url: usize) -> bool;
    safe fn web_internals_set_disk_cache_enabled_for_navigations(enabled: bool) -> bool;
    safe fn web_internals_disconnect_from_request_server();
    fn web_internals_simulate_request_server_connection_loss(window: *mut c_void);
    fn web_internals_send_bad_ipc_message_for_testing(window: *mut c_void);
    // These answer the message of an OperationError, a raw AK::Utf16String, or 0.
    fn web_internals_set_content_blockers(window: *mut c_void, patterns: usize) -> usize;
    fn web_internals_set_site_compatibility_data(window: *mut c_void, source: usize) -> usize;
    fn web_internals_set_content_blocking_enabled(window: *mut c_void, enabled: bool);
    fn web_internals_get_echo_server_port() -> u16;
    fn web_internals_get_https_echo_server_port() -> u16;
    fn web_internals_is_known_hsts_host(window: *mut c_void, domain: usize) -> *mut c_void;
    fn web_internals_copy_context_menu_image(window: *mut c_void);
    safe fn web_internals_audio_capture_is_pending() -> bool;
    safe fn web_internals_camera_capture_stream_count() -> u32;
    safe fn web_internals_audio_capture_stream_count() -> u64;
    safe fn web_internals_disconnect_media_server();
    safe fn web_internals_disconnect_audio_server();
    /// Brings the layout of the document of the node and of the documents nested in it up to date.
    fn web_internals_update_layout_of_hosted_documents(node: *mut c_void);
    fn web_internals_dump_gc_graph() -> usize;
    fn web_internals_heap_census() -> usize;
    fn web_internals_flush_session_history_traversal_queue(window: *mut c_void) -> *mut c_void;
    fn web_internals_document_source(document: *mut c_void) -> usize;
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
    fn web_internals_last_frame_presented_by(document: *mut c_void) -> usize;
    fn web_internals_display_list_window_scroll_positions(document: *mut c_void) -> usize;
    fn web_internals_last_frame_keyboard_scroll_state_is_current(window: *mut c_void) -> bool;
    safe fn web_internals_release_held_frame();
    fn web_internals_rendering_update_holds_tasks_of(document: *mut c_void) -> bool;
    fn web_internals_set_browser_zoom(window: *mut c_void, factor: f64);
    fn web_internals_set_device_pixel_ratio(window: *mut c_void, ratio: f64);
    fn web_internals_reset_cookie_versions(window: *mut c_void);
    fn web_internals_clear_input_state(window: *mut c_void);
    fn web_internals_set_force_dark_enabled(window: *mut c_void, enabled: bool);
    fn web_internals_set_show_line_box_borders(window: *mut c_void, enabled: bool);
    fn web_internals_set_force_dark_thresholds(window: *mut c_void, foreground: i32, background: i32);
    fn web_internals_send_mismatched_visual_context_tree_update_to_compositor(window: *mut c_void);
    fn web_internals_still_images_await_pixels(window: *mut c_void) -> bool;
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
    fn web_internals_screen_wake_lock_active(window: *mut c_void) -> bool;
    fn web_internals_set_user_style(window: *mut c_void, source: usize);
    fn web_internals_set_preferred_color_scheme(window: *mut c_void, color_scheme: usize);
    fn web_internals_set_page_focus(window: *mut c_void, has_focus: bool);
    fn web_internals_freeze_page(window: *mut c_void);
    fn web_internals_begin_freezing_page(window: *mut c_void);
    fn web_internals_has_page_settled(window: *mut c_void) -> bool;
    fn web_internals_try_to_save_page(window: *mut c_void, limit_in_milliseconds: u32);
    safe fn web_internals_why_page_could_not_be_saved() -> usize;
    fn web_internals_resume_page(window: *mut c_void);
    safe fn web_internals_task_queue_length() -> u64;
    fn web_internals_dictionary_lookup_at(window: *mut c_void, x: f64, y: f64) -> usize;
    safe fn web_internals_gc();
    safe fn web_internals_gc_young();
    safe fn web_internals_disconnect_image_decoder();
    safe fn web_internals_release_memory();
    fn web_internals_gc_async(move_cells: bool, promise: *mut c_void);
    safe fn web_internals_worker_agent_count() -> u32;
    safe fn web_internals_network_body_pump_count() -> u32;
    safe fn web_internals_speculative_request_count() -> u64;
    // Answers the message of an OperationError, a raw AK::Utf16String, or 0.
    fn web_internals_set_time_zone(time_zone: usize, previous_time_zone: &mut usize) -> usize;
    fn web_internals_current_caret_rect(window: *mut c_void) -> *mut c_void;
    fn web_internals_set_blocks_pop_ups(window: *mut c_void, blocks: bool);
    fn web_internals_spoof_current_url(window: *mut c_void, url: usize);
    safe fn web_internals_set_navigator_compatibility_mode(mode: InternalsNavigatorCompatibilityMode);
    fn web_internals_load_url(window: *mut c_void, url: usize);
    fn web_internals_has_cookie_for_url(window: *mut c_void, url: *const RustUrl, name: usize, value: usize) -> bool;
    fn web_internals_set_permission(window: *mut c_void, name: usize, state: usize) -> *mut c_void;
    fn web_internals_advance_permission_clock(window: *mut c_void, milliseconds: u64) -> *mut c_void;
    fn web_internals_decoded_image_frame_size(image: *mut c_void) -> usize;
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
    /// Lends the JSON value that the text is to the steps, unless it is none.
    fn web_internals_lend_json(text: usize, context: *mut c_void, steps: JsonNodeSteps);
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
    // Answers null where the media has no video track that can be read.
    fn web_internals_create_encoded_video_track(
        media: ak::Span<'_, u8>,
        answers_key_frame_requests: bool,
    ) -> *mut c_void;
}

/// The report that the given C++ function lends, as a script reads it, whose objects have the prototype, with the
/// result of the function. The unique ID of a node at one of the node keys of the report stands for the node, which C++
/// keeps alive while it lends the report.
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
            replace_node_ids(cx, value.as_object(), node_keys);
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
    Value::from_utf16_string(cx.vm(), Utf16String::from_utf8(text))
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
        Some(node) => Value::from_object(wrap_node_in_realm(cx.realm(), node.cell())),
        None => Value::NULL,
    }
}

/// As node_with_id_or_null(), but null for no ID as well.
fn node_with_id_or_none(cx: &BrandedCallContext<'_>, node_id: Option<i64>) -> Value {
    node_id.map_or(Value::NULL, |node_id| node_with_id_or_null(cx, node_id))
}

/// Defines what was decided about an input event on its report, with the scroller, if any: the document for its viewport,
/// or the element whose box scrolls, with the pseudo-element that generated the box, if any.
fn define_route_on_report(
    cx: &BrandedCallContext<'_>,
    report: Gc<Object>,
    decision: InputRoutingDecision,
    scroller: Option<AsyncScrollNodeStableID>,
) {
    define_on_report(cx, report, "decision", js_text(cx, &decision.name()));
    let scroller_node_id = scroller.as_ref().map(|scroller| scroller.node_id.0);
    define_on_report(cx, report, "scroller", node_with_id_or_none(cx, scroller_node_id));
    if let Some(scroller) = scroller.filter(|scroller| scroller.kind == AsyncScrollNodeKind::PseudoElement) {
        let name = pseudo_element_name(scroller.pseudo_element_type);
        define_on_report(cx, report, "scrollerPseudoElement", js_text(cx, name));
    }
}

/// The report of where the first step of a wheel gesture goes, which the scrolling state of the document decided.
fn wheel_route_report<'w>(
    cx: &BrandedCallContext<'w>,
    decision: InputRoutingDecision,
    scroller: Option<AsyncScrollNodeStableID>,
    document_id: Option<i64>,
) -> world::Value<'w> {
    let report = Object::create(cx.vm(), cx.realm(), None);
    define_route_on_report(cx, report, decision, scroller);
    define_on_report(cx, report, "document", node_with_id_or_none(cx, document_id));
    of_world_of_call(cx, report)
}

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

/// Runs the function with the steps that append the JSON value, given their context.
fn with_json_clone_steps<R>(json: &Json, run: impl FnOnce(*mut c_void, JsonCloneSteps) -> R) -> R {
    let mut append = |builder: &JsonBuilder, _: &ErrorSlot| {
        json.append_to(builder);
        true
    };
    let (context, steps) = json_clone_steps(&mut append);
    run(context, steps)
}

/// The text of the JSON value.
fn json_text(json: &Json) -> Utf16String {
    // SAFETY: The steps outlive the call, and C++ transfers a reference to the string.
    with_json_clone_steps(json, |context, steps| unsafe {
        Utf16String::from_raw_owned(web_internals_json_text(context, steps))
    })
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

/// The Window of the object, a WindowProxy or a Window, if it has one.
fn window_of_object(object: Gc<Object>) -> Option<CppWindow> {
    let Some(window_proxy) = window_proxy_from_object(object) else {
        return window_from_global_object(object);
    };
    // SAFETY: The WindowProxy keeps its Window alive.
    window_proxy_core(&window_proxy)
        .window()
        .map(|window| unsafe { CppWindow::from_raw(window.as_ptr()) })
}

/// The timers of the window of the object, a WindowProxy or a Window, if it has one that armed any.
fn timers_of_window_object(vm: &Vm, object: Gc<Object>) -> Option<GlobalTimersRef> {
    timers_of_window_if_any(vm, &window_of_object(object)?)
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
    unsafe { &*core::ptr::from_ref(document(cx).cell()) }
}

pub(super) fn node_of(node: &CppInterface) -> &NodeCell {
    // SAFETY: The IDL names the interface of a node where this is used, and the wrapper keeps the node alive.
    unsafe { node.cell_ptr().cast::<NodeCell>().as_ref() }
}

pub(super) fn document(cx: &BrandedCallContext<'_>) -> CppDocument {
    realm_window_associated_document(cx.realm())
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

fn text(value: impl Display) -> Utf16String {
    Utf16String::from_utf8(&value.to_string())
}

fn utf8(text: &Utf16String) -> Utf8String {
    text.into()
}

fn utf16(text: &Utf8String) -> Utf16String {
    Utf16String::from_wtf8(text.as_bytes()).expect("a Utf8String has valid bytes")
}

fn store_hsts_policy(cx: &BrandedCallContext<'_>, domain: Utf8String, policy: ParsedHstsPolicy) -> WebIdlResult<()> {
    run_on_test_client(cx, |_| DidStoreHstsPolicyForTesting {
        domain,
        max_age: policy.max_age,
        include_sub_domains: policy.include_sub_domains,
    })
}

/// Posts the message of a test, made for the ID of the page, to the Browser.
fn tell<Message>(cx: &BrandedCallContext<'_>, message: impl FnOnce(u64) -> Message)
where
    Message: EndpointMessage<Endpoint = web_content_client::Endpoint>,
{
    let client = &page(cx).client;
    client.post_to_browser(message(client.id()));
}

fn ask_browser<Request>(cx: &BrandedCallContext<'_>, request: impl FnOnce(u64) -> Request) -> Request::Response
where
    Request: SyncMessage<Endpoint = web_content_client::Endpoint>,
{
    let client = &page(cx).client;
    let response = client.ask_browser(request(client.id()));
    response.expect("a window is in a page of a tab")
}

/// The connection to what runs the tests in the Browser.
fn test_client(cx: &BrandedCallContext<'_>) -> WebIdlResult<CppConnection> {
    let connection = page(cx).client.test_connection();
    connection.ok_or_else(|| Exception::dom("InvalidStateError", "The browser does not run tests"))
}

pub(super) fn tell_test_client<Message>(
    cx: &BrandedCallContext<'_>,
    message: impl FnOnce(u64) -> Message,
) -> WebIdlResult<()>
where
    Message: EndpointMessage<Endpoint = web_content_test_client::Endpoint>,
{
    test_client(cx)?.post(message(page(cx).client.id()));
    Ok(())
}

pub(super) fn ask_test_client<Request>(
    cx: &BrandedCallContext<'_>,
    request: impl FnOnce(u64) -> Request,
) -> WebIdlResult<Request::Response>
where
    Request: SyncMessage<Endpoint = web_content_test_client::Endpoint>,
{
    Ok(response_to(&test_client(cx)?, request(page(cx).client.id())))
}

/// The same for a request whose response says nothing but that the Browser is done.
fn run_on_test_client<Request>(cx: &BrandedCallContext<'_>, request: impl FnOnce(u64) -> Request) -> WebIdlResult<()>
where
    Request: SyncMessage<Endpoint = web_content_test_client::Endpoint>,
{
    ask_test_client(cx, request).map(drop)
}

/// A promise in the realm of the window of the Internals object that the answer of the browser to a request of a test
/// resolves, with an execution context of that realm on the stack.
#[derive(Clone, Copy, Trace)]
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

    /// The promise of an operation, which is resolved later.
    pub(super) fn of_operation(cx: &BrandedCallContext<'_>, promise: StoredPromise) -> Self {
        // SAFETY: The window is live.
        let realm = unsafe { principal_realm_of_window(window(cx)) };
        Self { realm, promise }
    }

    pub(super) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    pub(crate) fn resolve(&self, vm: &Vm, answer: impl ToWorldValue) {
        with_temporary_execution_context(self.realm, || self.promise.resolve(vm, answer));
    }
}

/// The promise that the answer of the Browser to the request of a test resolves.
fn promise_of_answer<'w, Request>(
    cx: &BrandedCallContext<'w>,
    request: impl FnOnce(u64) -> Request,
    answer: impl FnOnce(Request::Response) -> Utf8String + 'static,
) -> world::Promise<'w>
where
    Request: AsyncMessage<Endpoint = web_content_client::Endpoint>,
{
    let vm = Vm::of_this_thread();
    let pending = PendingAnswer::new(cx);
    let promise = pending.promise;
    let pending = CellRoot::new(PENDING_ANSWER_CLASS.allocate(vm, |_| pending));
    let client = &page(cx).client;
    client.request_from_browser(request(client.id()), move |response| {
        let answer = response.map_or_else(|| "The page is gone".into(), answer);
        pending.cell().resolve(vm, utf16(&answer));
    });
    promise.load(cx)
}

fn change_extensions<'w>(cx: &BrandedCallContext<'w>, action: &str, argument: &Utf16String) -> world::Promise<'w> {
    let request = |page_id| DidRequestExtensionChangeForTesting {
        page_id,
        action: action.into(),
        argument: utf8(argument),
    };
    promise_of_answer(cx, request, |response| response.answer)
}

/// The state of the page of the window of the Internals object.
pub(super) fn page(cx: &BrandedCallContext<'_>) -> PageStateRef {
    PageState::of_document(&document(cx))
}

/// The promise that the steps resolve, which `wait` holds on to until then.
fn promise_of_steps<'w>(cx: &BrandedCallContext<'w>, wait: impl FnOnce(OnceSteps)) -> world::Promise<'w> {
    let pending = PendingAnswer::new(cx);
    let promise = pending.promise;
    wait(OnceSteps::new(cx.vm(), TestRequestSettled { pending }));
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

/// The result of steps of the Internals object that answer the message of an OperationError, or 0.
///
/// # Safety
///
/// `error_message` must be 0 or the raw word of a string, whose reference passes to this function.
unsafe fn operation_result(error_message: usize) -> WebIdlResult<()> {
    if error_message == 0 {
        return Ok(());
    }
    // SAFETY: Guaranteed by the caller.
    Err(Exception::Dom("OperationError", unsafe {
        Utf16String::from_raw_owned(error_message)
    }))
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

/// The URL of a string that the caller of an operation promises to be one.
fn parsed_url(url: UsvString) -> Url {
    domurl::parse(Utf16String::from(url).as_units(), None, None).expect("the URL parses")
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

/// What was decided about an input event at one stage of its way, laid out as InternalsInputTraceRecord in
/// Internals.cpp.
#[repr(C)]
#[derive(Clone, Copy)]
struct InputTraceRecord {
    input_event_id: u64,
    dom_target: i64,
    scroller: i64,
    has_dom_target: bool,
    has_scroller: bool,
    scroller_kind: AsyncScrollNodeKind,
    scroller_pseudo_element_type: u8,
    stage: InputTraceStage,
    decision: InputRoutingDecision,
}

impl Default for InputTraceRecord {
    fn default() -> Self {
        Self {
            input_event_id: 0,
            dom_target: 0,
            scroller: 0,
            has_dom_target: false,
            has_scroller: false,
            scroller_kind: AsyncScrollNodeKind::Element,
            scroller_pseudo_element_type: 0,
            stage: InputTraceStage::WebContent,
            decision: InputRoutingDecision::NoAnswerFromCompositor,
        }
    }
}

impl InputTraceRecord {
    fn dom_target(&self) -> Option<i64> {
        self.has_dom_target.then_some(self.dom_target)
    }

    fn scroller(&self) -> Option<AsyncScrollNodeStableID> {
        self.has_scroller.then_some(AsyncScrollNodeStableID {
            node_id: UniqueNodeId(self.scroller),
            kind: self.scroller_kind,
            pseudo_element_type: self.scroller_pseudo_element_type,
        })
    }
}

/// The dump of the layout tree of the node, whose own layout is not brought up to date.
fn dump_layout_tree(cx: impl dom_bindings::OnMainThread, node: &NodeCell) -> Utf16String {
    // SAFETY: The node is live.
    unsafe { web_internals_update_layout_of_hosted_documents(core::ptr::from_ref(node).cast_mut().cast()) };
    render_state_testing::dump_layout_tree(cx, node).unwrap_or_else(|| Utf16String::from_ascii(b"(no layout node)"))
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
        let document = document(cx);
        let dump_layout_tree = || {
            render_state_testing::update_layout(&*cx, document.cell());
            dump_layout_tree(&*cx, document.cell())
        };

        let incremental = dump_layout_tree();
        render_state_testing::tear_down_layout_tree(&*cx, document.cell());
        let full = dump_layout_tree();

        let report = Object::create(cx.vm(), cx.realm(), None);
        let matches = incremental == full;
        define_on_report(cx, report, "matches", Value::from_bool(matches));
        if !matches {
            for (name, dump) in [("incremental", incremental), ("full", full)] {
                define_on_report(cx, report, name, Value::from_utf16_string(cx.vm(), dump));
            }
        }
        Ok(of_world_of_call(cx, report))
    }

    pub(crate) fn style_engine_counters<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        let counters = render_state_testing::style_engine_counters(&*cx, associated_document(cx));
        let statistics = render_state_testing::style_update_statistics(&*cx, associated_document(cx));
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
        unsafe extern "C" fn append(records: *mut c_void, record: &InputTraceRecord) {
            // SAFETY: The context is the vector of records.
            unsafe { &mut *records.cast::<Vec<InputTraceRecord>>() }.push(*record);
        }
        let mut records: Vec<InputTraceRecord> = Vec::new();
        // SAFETY: The window is live, and the vector outlives the call.
        unsafe { web_internals_take_input_trace(self.window.as_ptr(), (&raw mut records).cast(), append) };

        // The compositor sees each input event from the UI before this process does. Events in UI order, and within an
        // event the compositor's records first, read as the way the event went. Input that did not come from the UI goes
        // last.
        records.sort_by_key(|record| match record.input_event_id {
            0 => u64::MAX,
            id => id,
        });

        let reports = MarkedVec::with_capacity(cx.vm(), records.len());
        for record in records {
            let report = Object::create(cx.vm(), cx.realm(), None);
            define_on_report(cx, report, "id", Value::from_f64(record.input_event_id as f64));
            define_on_report(cx, report, "stage", js_text(cx, &record.stage.name()));
            define_route_on_report(cx, report, record.decision, record.scroller());
            define_on_report(cx, report, "target", node_with_id_or_none(cx, record.dom_target()));
            reports.push(Value::from_object(report));
        }
        let reports = Array::create_from_list(cx.vm(), cx.realm(), &reports);
        Ok(Value::from_object(reports).to_world_value(cx))
    }

    pub(crate) fn compositor_wheel_target_at<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> WebIdlResult<world::Value<'w>> {
        let mut route = InputTraceRecord::default();
        // SAFETY: The window is live.
        unsafe {
            web_internals_compositor_wheel_target_at(self.window.as_ptr(), x, y, delta_x, delta_y, &mut route);
        }
        Ok(wheel_route_report(
            cx,
            route.decision,
            route.scroller(),
            route.dom_target(),
        ))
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
        Ok(wheel_route_report(
            cx,
            decision,
            scroller,
            document_id.map(|document_id| document_id.0),
        ))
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
        let page = PageState::of_document(&self.window.associated_document());
        // SAFETY: The state and the steps outlive the call.
        let report = active_media_session::with_state(page, cx.vm(), |state| {
            media_session_state(cx, |context, steps| unsafe {
                web_internals_media_session_state(state, context, steps);
            })
        });
        Ok(report.to_world_value(cx))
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
        let type_error = |message: &str| Exception::type_error(&format!("{message}: '{}'", url.to_utf8()));
        let document = document(cx);
        let parsed_url = document
            .encoding_parse_url(&url)
            .ok_or_else(|| type_error("Invalid URL"))?;
        let mut found_request = None;
        for_each_shared_resource_request_of(&document, |request| {
            if *request.url() == parsed_url {
                found_request = Some(request);
            }
        });
        let facts = found_request
            .ok_or_else(|| type_error("URL doesn't have any associated shared resource requests"))?
            .image_data()
            .ok_or_else(|| type_error("URL's shared resource request doesn't have any associated image data"))
            .map(|image_data| animated_facts_for_testing(&data_from_ref(image_data)))?
            .ok_or_else(|| type_error("URL's associated image is not an animated bitmap"))?;

        let window = self.window.as_ptr();
        // SAFETY: The window is live, and the facts and the steps outlive the call.
        let (report, ()) = lent_report(cx, None, &[], |context, steps| unsafe {
            web_internals_image_animation_state(window, &facts, context, steps);
        });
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
        cx: &mut BrandedCallContext<'w>,
        object: world::Object<'w>,
        document: Option<CppInterface>,
    ) -> WebIdlResult<bool> {
        let object = object.raw();
        // SAFETY: The wrapper keeps its wrappable alive.
        let Some(target) =
            wrappable_of(&object).filter(|&target| unsafe { dom_bindings::wrappable_is_event_target(target) })
        else {
            return Ok(false);
        };
        let global = match document {
            Some(document) => match document_of(cx.vm(), node_of(&document)).window() {
                Some(window) => window.relevant_settings_object(),
                None => return Ok(false),
            },
            None => settings_object_of_realm(cx.vm(), object.shape().realm()),
        };
        // SAFETY: The wrapper keeps alive what it wraps, which is an event target.
        let target = unsafe { CppEventTarget::from_raw(target.as_ptr()) };
        Ok(target.has_pending_activity(global.realm()))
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
        Ok(window_from_global_object(realm.global_object())
            .is_some_and(|window| window.associated_document().has_been_destroyed()))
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
        // SAFETY: The window is live.
        let realm_execution_context = unsafe {
            realm_execution_context_of_world_for_window(
                vm,
                extension_world(vm, &world_name),
                NonNull::new_unchecked(self.window.as_ptr()),
            )
        };
        let execution_context = realm_execution_context.context();
        let realm = realm_execution_context.realm();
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
            AnyHTMLCollection::HTMLFormControlsCollection(collection) => collection.collection(),
            AnyHTMLCollection::HTMLOptionsCollection(collection) => collection.collection(),
        };
        Ok(has_valid_cache(cx, collection))
    }

    pub(crate) fn create_internal_animation_timeline(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Ref<InternalAnimationTimeline>> {
        let record = TimelineRecordRef::new(associated_document(cx), TimelineDescription::Internal);
        let AnyAnimationTimeline::InternalAnimationTimeline(timeline) = timeline_object_of_record(cx.vm(), &record)
        else {
            unreachable!("the record is of an internal timeline");
        };
        Ok(timeline)
    }

    pub(crate) fn has_animation_frame_callbacks(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        let window = window_from_global_object(cx.realm().global_object()).expect("the global object is a Window");
        Ok(has_animation_frame_callbacks(&window))
    }

    pub(crate) fn web_content_process_id(&self, _cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(std::process::id() as i32)
    }

    pub(crate) fn is_window_in_this_process(
        &self,
        _cx: &BrandedCallContext<'_>,
        window: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(window_in_this_process(window_proxy_core(&window)).is_some())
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

    pub(crate) fn disconnect_compositor(
        &self,
        _: &BrandedCallContext<'_>,
        including_workers: bool,
    ) -> WebIdlResult<()> {
        if including_workers {
            libweb_rust::compositor::registered_resources::close_connections_of_every_thread();
        } else if let Some(connection) = CompositorContext::of(self.window.associated_document().cell().into())
            .and_then(|context| context.connection)
        {
            connection.lose_compositor();
        }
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
        Ok(change_extensions(cx, &action.to_utf8(), &id))
    }

    pub(crate) fn change_history_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        action: Utf16String,
        json: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        if ![
            "history-visit",
            "history-title",
            "history-remove",
            "history-hold-clear",
            "history-finish-clear",
            "bookmarks-set",
            "bookmarks-import",
            "bookmarks-change",
            "bookmarks-edit-folder",
            "bookmarks-last-modified",
            "sessions-close",
            "sessions-keep-values",
            "sessions-release-values",
        ]
        .iter()
        .any(|known| action == *known)
        {
            let pending = PendingAnswer::new(cx);
            pending.resolve(cx.vm(), Utf16String::from_utf8("Unknown action"));
            return Ok(pending.promise.load(cx));
        }
        Ok(change_extensions(cx, &action.to_utf8(), &json))
    }

    pub(crate) fn set_test_timeout(&self, cx: &BrandedCallContext<'_>, milliseconds: f64) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidSetTestTimeout { page_id, milliseconds })
    }

    pub(crate) fn copy_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestCopySelectionForTesting { page_id });
        Ok(())
    }

    pub(crate) fn cut_selection(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestCutSelectionForTesting { page_id });
        Ok(())
    }

    pub(crate) fn paste_from_clipboard(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestPasteFromClipboardForTesting { page_id });
        Ok(())
    }

    pub(crate) fn expire_cookies_with_time_offset(
        &self,
        cx: &BrandedCallContext<'_>,
        seconds: i64,
    ) -> WebIdlResult<()> {
        let offset = Duration::from_seconds(seconds);
        ask_test_client(cx, |_| DidExpireCookiesWithTimeOffset { offset })?;
        // NB: The documents read their cookies again, which the Browser has expired by now.
        // SAFETY: The window is live.
        unsafe { web_internals_reset_cookie_versions(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn simulate_worker_request_server_connection_loss(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| DidSimulateWorkerRequestServerConnectionLoss { page_id })
    }

    pub(crate) fn terminate_service_worker(
        &self,
        cx: &BrandedCallContext<'_>,
        worker: Ref<ServiceWorker>,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| DidRequestServiceWorkerTerminationForTesting {
            page_id,
            service_worker_id: worker.id(),
            kill_process: false,
        })
    }

    pub(crate) fn kill_service_worker_process(
        &self,
        cx: &BrandedCallContext<'_>,
        worker: Ref<ServiceWorker>,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| DidRequestServiceWorkerTerminationForTesting {
            page_id,
            service_worker_id: worker.id(),
            kill_process: true,
        })
    }

    pub(crate) fn reload_stored_service_worker_registrations(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| {
            DidRequestReloadOfStoredServiceWorkerRegistrationsForTesting { page_id }
        })
    }

    pub(crate) fn set_browser_zoom(&self, _: &BrandedCallContext<'_>, factor: f64) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_browser_zoom(self.window.as_ptr(), factor) };
        Ok(())
    }

    pub(crate) fn set_device_pixel_ratio(&self, _: &BrandedCallContext<'_>, ratio: f64) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_device_pixel_ratio(self.window.as_ptr(), ratio) };
        Ok(())
    }

    pub(crate) fn dump_ui_process_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestUiProcessSessionHistoryForTesting { page_id })?.session_history,
        ))
    }

    pub(crate) fn dump_ui_process_session_history_without_update(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Utf16String> {
        self.dump_ui_process_session_history(cx)
    }

    pub(crate) fn capture_session_history_snapshot(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(
            ask_test_client(cx, |page_id| DidRequestCaptureSessionHistorySnapshotForTesting {
                page_id,
            })?
            .captured,
        )
    }

    pub(crate) fn restore_captured_session_history_snapshot(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(
            ask_test_client(cx, |page_id| DidRequestRestoreSessionHistorySnapshotForTesting {
                page_id,
            })?
            .restored,
        )
    }

    pub(crate) fn record_reported_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(
            ask_test_client(cx, |page_id| DidRequestRecordReportedSessionHistoryForTesting {
                page_id,
            })?
            .registered,
        )
    }

    pub(crate) fn dump_reported_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestReportedSessionHistoryForTesting { page_id })?.state,
        ))
    }

    pub(crate) fn get_echo_server_hostname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestEchoServerHostname { page_id })?.hostname,
        ))
    }

    pub(crate) fn dump_site_isolation_process_tree(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestSiteIsolationProcessTreeForTesting { page_id })?.process_tree,
        ))
    }

    pub(crate) fn crash_remote_frame_processes(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestCrashOfRemoteFrameProcessesForTesting {
            page_id,
        })
    }

    pub(crate) fn close_tab_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        prompt_to_unload: bool,
    ) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestCloseTabForTesting {
            page_id,
            prompt_to_unload,
        })
    }

    pub(crate) fn stop_loading_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestStopLoadingForTesting { page_id })
    }

    pub(crate) fn reload_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestReloadForTesting {
            page_id,
            bypass_cache: false,
        })
    }

    pub(crate) fn reload_bypassing_cache_through_ui_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestReloadForTesting {
            page_id,
            bypass_cache: true,
        })
    }

    pub(crate) fn unload_and_load_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        give_wrong_key: bool,
        stop_at_first: bool,
    ) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestUnloadAndLoadForTesting {
            page_id,
            give_wrong_key,
            stop_at_first,
        })
    }

    pub(crate) fn traverse_history_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        delta: i32,
    ) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| DidRequestTraverseHistoryByDeltaForTesting {
            page_id,
            delta,
        })
    }

    pub(crate) fn set_next_permission_prompt_outcome(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        outcome: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetNextPermissionPromptOutcomeForTesting {
            page_id,
            name: utf8(&name),
            outcome: utf8(&outcome),
            held,
        })
    }

    pub(crate) fn set_paste_popup_answer(
        &self,
        cx: &BrandedCallContext<'_>,
        answer: Utf16String,
        reads: u32,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetPasteConfirmationAnswerForTesting {
            page_id,
            answer: utf8(&answer),
            reads,
        })
    }

    pub(crate) fn set_system_microphone_authorization(
        &self,
        cx: &BrandedCallContext<'_>,
        authorization: Utf16String,
        answer: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetSystemMicrophoneAuthorizationForTesting {
            page_id,
            authorization: utf8(&authorization),
            answer: utf8(&answer),
            held,
        })
    }

    pub(crate) fn release_system_microphone_answer(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| ReleaseSystemMicrophoneAnswerForTesting { page_id })
    }

    pub(crate) fn microphone_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestMicrophoneStateForTesting { page_id })?.state,
        ))
    }

    pub(crate) fn set_system_camera_authorization(
        &self,
        cx: &BrandedCallContext<'_>,
        authorization: Utf16String,
        answer: Utf16String,
        held: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetSystemCameraAuthorizationForTesting {
            page_id,
            authorization: utf8(&authorization),
            answer: utf8(&answer),
            held,
        })
    }

    pub(crate) fn release_system_camera_answer(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| ReleaseSystemCameraAnswerForTesting { page_id })
    }

    pub(crate) fn camera_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestCameraStateForTesting { page_id })?.state,
        ))
    }

    pub(crate) fn release_held_permission_prompt(&self, cx: &BrandedCallContext<'_>, waiters: u32) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| ReleaseHeldPermissionPromptForTesting { page_id, waiters })
    }

    pub(crate) fn set_next_display_capture_selection(
        &self,
        cx: &BrandedCallContext<'_>,
        selection: Utf16String,
    ) -> WebIdlResult<()> {
        let selection = match selection.to_utf8().as_str() {
            "monitor" => SyntheticSelection::Monitor,
            "window" => SyntheticSelection::Window,
            "cancelled-by-user" => SyntheticSelection::CancelledByUser,
            "failure" => SyntheticSelection::Failure,
            "window-whose-streams-fail-to-open" => SyntheticSelection::WindowWhoseStreamsFailToOpen,
            "stays-pending" => SyntheticSelection::StaysPending,
            _ => return Err(Exception::type_error("Unknown selection")),
        };
        run_on_test_client(cx, |page_id| SetNextSyntheticDisplayCaptureSelectionForTesting {
            page_id,
            selection,
        })
    }

    pub(crate) fn display_capture_session_count(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(ask_test_client(cx, |page_id| DidRequestDisplayCaptureSessionCountForTesting { page_id })?.count)
    }

    pub(crate) fn end_display_capture_sources(
        &self,
        cx: &BrandedCallContext<'_>,
        end: Utf16String,
    ) -> WebIdlResult<()> {
        let end = match end.to_utf8().as_str() {
            "gone" => SourceEnd::Gone,
            "stopped-by-system" => SourceEnd::StoppedBySystem,
            "failed" => SourceEnd::Failed,
            _ => return Err(Exception::type_error("Unknown end of a source")),
        };
        run_on_test_client(cx, |page_id| EndDisplayCaptureSourcesForTesting { page_id, end })
    }

    pub(crate) fn set_display_capture_sources_muted(
        &self,
        cx: &BrandedCallContext<'_>,
        muted: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetDisplayCaptureSourcesMutedForTesting { page_id, muted })
    }

    pub(crate) fn resize_display_capture_sources(
        &self,
        cx: &BrandedCallContext<'_>,
        width: u32,
        height: u32,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| ResizeDisplayCaptureSourcesForTesting {
            page_id,
            width,
            height,
        })
    }

    pub(crate) fn stop_display_capture(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| StopDisplayCaptureForTesting { page_id })
    }

    pub(crate) fn display_sharing_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_test_client(cx, |page_id| DidRequestDisplaySharingStateForTesting { page_id })?.state,
        ))
    }

    pub(crate) fn set_next_display_capture_choice(
        &self,
        cx: &BrandedCallContext<'_>,
        answer: Utf16String,
    ) -> WebIdlResult<()> {
        let answer = match answer.to_utf8().as_str() {
            "monitor" => BrowserPickerAnswer::Monitor,
            "window" => BrowserPickerAnswer::Window,
            "cancel" => BrowserPickerAnswer::Cancel,
            "stays-open" => BrowserPickerAnswer::StaysOpen,
            _ => return Err(Exception::type_error("Unknown answer")),
        };
        run_on_test_client(cx, |page_id| SetNextDisplayCaptureChoiceForTesting { page_id, answer })
    }

    pub(crate) fn display_capture_choice_is_open(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(ask_test_client(cx, |page_id| DidRequestDisplayCaptureChoiceIsOpenForTesting { page_id })?.is_open)
    }

    pub(crate) fn virtual_authenticator_command_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        command: Utf16String,
        parameters: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_browser(cx, |page_id| DidRequestVirtualAuthenticatorCommandForTesting {
                page_id,
                command: utf8(&command),
                parameters: utf8(&parameters),
            })
            .result,
        ))
    }

    pub(crate) fn notifications_state_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_browser(cx, |page_id| DidRequestNotificationsStateForTesting { page_id }).json,
        ))
    }

    pub(crate) fn extension_popup_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(utf16(
            &ask_browser(cx, |page_id| DidRequestExtensionPopupStateForTesting { page_id }).json,
        ))
    }

    pub(crate) fn click_notification_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        notification: Ref<Notification>,
    ) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestClickNotificationForTesting {
            page_id,
            notification_id: notification.id.get(),
        });
        Ok(())
    }

    pub(crate) fn click_notification_by_id_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        browser_notification_id: u64,
    ) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestClickNotificationByIdForTesting {
            page_id,
            browser_notification_id,
        });
        Ok(())
    }

    pub(crate) fn dismiss_notification_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        notification: Ref<Notification>,
    ) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestDismissNotificationForTesting {
            page_id,
            notification_id: notification.id.get(),
        });
        Ok(())
    }

    pub(crate) fn hold_next_notification_show_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestHoldNextNotificationShowForTesting { page_id });
        Ok(())
    }

    pub(crate) fn fail_held_notification_show_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        tell(cx, |page_id| DidRequestFailHeldNotificationShowForTesting { page_id });
        Ok(())
    }

    pub(crate) fn tab_is_playing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(ask_test_client(cx, |page_id| DidRequestTabIsPlayingAudioForTesting { page_id })?.is_playing_audio)
    }

    pub(crate) fn tab_is_heard_playing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(
            ask_test_client(cx, |page_id| DidRequestTabIsHeardPlayingAudioForTesting { page_id })?
                .is_heard_playing_audio,
        )
    }

    pub(crate) fn tab_is_using_microphone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(ask_test_client(cx, |page_id| DidRequestTabIsUsingMicrophoneForTesting { page_id })?.is_using_microphone)
    }

    pub(crate) fn tab_is_capturing_video(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(ask_test_client(cx, |page_id| DidRequestTabIsCapturingVideoForTesting { page_id })?.is_capturing_video)
    }

    pub(crate) fn tab_is_capturing_audio(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(ask_test_client(cx, |page_id| DidRequestTabIsCapturingAudioForTesting { page_id })?.is_capturing_audio)
    }

    pub(crate) fn report_audio_capture_of_unknown_page(
        &self,
        cx: &BrandedCallContext<'_>,
        capturing: bool,
    ) -> WebIdlResult<()> {
        self.report_audio_capture_of_page(cx, u64::MAX, capturing)
    }

    pub(crate) fn report_audio_capture_of_page(
        &self,
        cx: &BrandedCallContext<'_>,
        labelled_page_id: u64,
        capturing: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| ReportAudioCaptureForTesting {
            page_id,
            labelled_page_id,
            capturing,
        })
    }

    pub(crate) fn retire_picture_in_picture_window(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| RetirePictureInPictureWindowForTesting { page_id })
    }

    pub(crate) fn set_system_visibility_state(
        &self,
        cx: &BrandedCallContext<'_>,
        state: Utf16String,
    ) -> WebIdlResult<()> {
        let visibility_state = if state == "hidden" {
            VisibilityState::Hidden
        } else {
            VisibilityState::Visible
        };
        tell(cx, |page_id| DidRequestSetSystemVisibilityState {
            page_id,
            visibility_state,
        });
        Ok(())
    }

    pub(crate) fn load_test_extension<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        name: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "load", &name))
    }

    pub(crate) fn unload_extension<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "unload", &id))
    }

    pub(crate) fn enable_extension<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "enable", &id))
    }

    pub(crate) fn set_extension_idle_time_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        seconds: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        let prefix = text(format_args!("{seconds} "));
        let argument = Utf16String::from_units_concatenation([prefix.as_units(), id.as_units()]);
        Ok(change_extensions(cx, "idle-time", &argument))
    }

    pub(crate) fn set_extension_private_browsing_allowed<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        allowed: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(
            cx,
            if allowed { "allow-private" } else { "deny-private" },
            &id,
        ))
    }

    pub(crate) fn extension_uninstall_url<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "uninstall-url", &id))
    }

    pub(crate) fn forget_extension_and_load_again<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "forget-and-load", &id))
    }

    pub(crate) fn restart_extension_as_at_browser_start<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "restart-at-start", &id))
    }

    pub(crate) fn start_extension_background_page<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "start-background", &id))
    }

    pub(crate) fn extension_request_held_at_start<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "wait-held", &Utf16String::default()))
    }

    pub(crate) fn no_extension_event_waits_for_request<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        url: UsvString,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "wait-no-event", &url.into()))
    }

    pub(crate) fn click_extension_action<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        button: u32,
        modifiers: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        let prefix = text(format_args!("{button} {modifiers} "));
        let argument = Utf16String::from_units_concatenation([prefix.as_units(), id.as_units()]);
        Ok(change_extensions(cx, "click-action", &argument))
    }

    pub(crate) fn set_extension_pinned<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
        pinned: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(
            cx,
            if pinned { "pin-action" } else { "unpin-action" },
            &id,
        ))
    }

    pub(crate) fn extension_omnibox_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        action: Utf16String,
        query: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        let argument = Utf16String::from_units_concatenation([
            action.as_units(),
            ak::Utf16StringUnits::Ascii(b" "),
            query.as_units(),
        ]);
        Ok(change_extensions(cx, "omnibox", &argument))
    }

    pub(crate) fn extension_action_state<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "action-state", &id))
    }

    pub(crate) fn extension_background_page_loaded<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "wait", &id))
    }

    pub(crate) fn set_vertical_tabs_enabled_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        enabled: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        let action = if enabled { "vertical-tabs" } else { "horizontal-tabs" };
        Ok(change_extensions(cx, action, &Utf16String::default()))
    }

    pub(crate) fn set_window_startup_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        starting: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        let action = if starting { "window-starting" } else { "window-started" };
        Ok(change_extensions(cx, action, &Utf16String::default()))
    }

    pub(crate) fn report_window_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        report: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "window-report", &report))
    }

    pub(crate) fn window_request_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "window-request", &Utf16String::default()))
    }

    pub(crate) fn answer_window_request_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        answer: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "window-request-done", &answer))
    }

    pub(crate) fn hold_tab_placement_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "tab-placement-hold", &Utf16String::default()))
    }

    pub(crate) fn release_tab_placement_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        tab_id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "tab-placement-release", &tab_id))
    }

    pub(crate) fn extension_menu_items_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        context: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "menu-items", &context))
    }

    pub(crate) fn extension_menu_item_click_for_testing<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        id: u64,
        modifiers: u32,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(
            cx,
            "menu-click",
            &text(format_args!("{id} {modifiers}")),
        ))
    }

    pub(crate) fn before_unload_prompt_requested<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "beforeunload-prompted", &origin))
    }

    pub(crate) fn hold_before_unload_prompts<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "beforeunload-hold", &origin))
    }

    pub(crate) fn wait_for_before_unload_prompt<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(change_extensions(cx, "beforeunload-wait", &origin))
    }

    pub(crate) fn answer_before_unload_prompt<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        origin: Utf16String,
        accept: bool,
    ) -> WebIdlResult<world::Promise<'w>> {
        let action = if accept {
            "beforeunload-accept"
        } else {
            "beforeunload-refuse"
        };
        Ok(change_extensions(cx, action, &origin))
    }

    pub(crate) fn open_extension_popup<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        extension_id: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(promise_of_answer(
            cx,
            |page_id| DidRequestOpenExtensionPopupForTesting {
                page_id,
                extension_id: utf8(&extension_id),
            },
            |response| response.answer,
        ))
    }

    pub(crate) fn extension_popup_state_change<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        state: Utf16String,
    ) -> WebIdlResult<world::Promise<'w>> {
        Ok(promise_of_answer(
            cx,
            |page_id| DidRequestExtensionPopupStateChangeForTesting {
                page_id,
                state: utf8(&state),
            },
            |response| response.answer,
        ))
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

    pub(crate) fn paste(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        dom_bindings::focus(cx, node_of(&target), false, None);
        editing_commands::paste(page(cx), None, ContentToPaste::Text(text));
        Ok(())
    }

    pub(crate) fn set_marked_text_from_input_method(
        &self,
        cx: &BrandedCallContext<'_>,
        text: Utf16String,
    ) -> WebIdlResult<()> {
        editing_commands::set_marked_text(page(cx), &text);
        Ok(())
    }

    pub(crate) fn commit_text_from_input_method(
        &self,
        cx: &BrandedCallContext<'_>,
        text: Utf16String,
        replacement_start: i32,
        replacement_length: i32,
    ) -> WebIdlResult<()> {
        editing_commands::commit_text(page(cx), &text, replacement_start, replacement_length);
        Ok(())
    }

    pub(crate) fn unmark_text_from_input_method(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        editing_commands::unmark_text(page(cx));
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

    pub(crate) fn theme_color(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(render_state_testing::theme_color(cx, associated_document(cx)))
    }

    pub(crate) fn selected_text_for_clipboard(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(editing_commands::selected_text(page(cx)))
    }

    pub(crate) fn find_in_page(
        &self,
        cx: &BrandedCallContext<'_>,
        query: Utf16String,
        highlight_all: bool,
        case_sensitive: bool,
        dim_page: bool,
    ) -> WebIdlResult<()> {
        let query = find_in_page::Query {
            string: query,
            is_case_sensitive: case_sensitive,
            highlights_all_matches: highlight_all,
            dims_page: dim_page,
        };
        find_in_page::find(page(cx), query);
        Ok(())
    }

    pub(crate) fn find_in_page_next_match(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        find_in_page::find_again(page(cx), SearchDirection::Forward);
        Ok(())
    }

    pub(crate) fn find_in_page_end(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        find_in_page::end(page(cx));
        Ok(())
    }

    pub(crate) fn is_dimmed_for_find_in_page(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(find_in_page::is_dimmed(&document(cx)))
    }

    pub(crate) fn set_clipboard_file(
        &self,
        cx: &BrandedCallContext<'_>,
        name: Utf16String,
        mime_type: Utf16String,
        data: Utf16String,
    ) -> WebIdlResult<()> {
        let file = SelectedFile {
            name: (&name).into(),
            file_or_contents: FileOrContents::Contents(data.to_utf8().into_bytes()),
            last_modified: None,
        };
        let representation = Representation {
            name: mime_type.to_utf8().into(),
            data: Data::File(file),
        };
        // NB: This stands in for another application writing to the clipboard, so no origin wrote it.
        let client = &page(cx).client;
        client.did_insert_clipboard_item(vec![representation], "unspecified", None);
        Ok(())
    }

    pub(crate) fn set_clipboard_text(&self, cx: &BrandedCallContext<'_>, text: Utf16String) -> WebIdlResult<()> {
        let representation = Representation::of_bytes("text/plain", text.to_utf8().into_bytes());
        let client = &page(cx).client;
        client.did_insert_clipboard_item(vec![representation], "unspecified", None);
        Ok(())
    }

    pub(crate) fn simulate_drag_start(
        &self,
        _: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        mime_type: Utf16String,
        contents: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the strings are lent for the call.
        unsafe {
            web_internals_simulate_drag_start(
                self.window.as_ptr(),
                x,
                y,
                mime_type.raw_identity(),
                contents.raw_identity(),
            );
        };
        Ok(())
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
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<()> {
        dom_bindings::set_accessibility_focus_target(cx, node_of_wrapper(element).cell());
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

    pub(crate) fn clear_storage_for_testing(&self, cx: &BrandedCallContext<'_>, kind: Utf16String) -> WebIdlResult<()> {
        let storage_endpoint = match kind.to_utf8().as_str() {
            "local" => StorageEndpointType::LocalStorage,
            "session" => StorageEndpointType::SessionStorage,
            "media-device-id" => StorageEndpointType::MediaDeviceIdSalt,
            _ => return Err(Exception::type_error("Unknown storage")),
        };
        // Synchronous, so the browser has relayed the change before the page reads again; the mirror applies it once this
        // task yields, like any other change made elsewhere.
        run_on_test_client(cx, |page_id| DidRequestClearStorageForTesting {
            page_id,
            storage_endpoint,
            environment_id: self.window.relevant_settings_object().id().into(),
        })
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

    pub(crate) fn remove_css_by_handle(&self, cx: &BrandedCallContext<'_>, handle: u64) -> WebIdlResult<bool> {
        Ok(scope_sheets::remove_injected_sheet(cx, associated_document(cx), handle))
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
        cx: &BrandedCallContext<'_>,
        enabled: bool,
    ) -> WebIdlResult<bool> {
        tell(cx, |page_id| DidSetDiskCacheEnabledForNavigationsForTesting {
            page_id,
            enabled,
        });
        Ok(web_internals_set_disk_cache_enabled_for_navigations(enabled))
    }

    pub(crate) fn disconnect_from_request_server(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_disconnect_from_request_server();
        Ok(())
    }

    pub(crate) fn simulate_request_server_connection_loss(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_simulate_request_server_connection_loss(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn send_bad_ipc_message_for_testing(
        &self,
        _: &BrandedCallContext<'_>,
        kind: Utf16String,
    ) -> WebIdlResult<()> {
        if kind != "cookie-request-unknown-page-id" {
            return Err(Exception::type_error(&format!(
                "Unknown bad IPC message kind: '{}'",
                kind.to_utf8()
            )));
        }
        // SAFETY: The window is live.
        unsafe { web_internals_send_bad_ipc_message_for_testing(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn set_content_blockers(&self, _: &BrandedCallContext<'_>, patterns: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the patterns are lent for the call.
        unsafe {
            operation_result(web_internals_set_content_blockers(
                self.window.as_ptr(),
                patterns.raw_identity(),
            ))
        }
    }

    pub(crate) fn set_site_compatibility_data(
        &self,
        _: &BrandedCallContext<'_>,
        source: Utf16String,
    ) -> WebIdlResult<()> {
        // SAFETY: The window is live, and the source is lent for the call.
        unsafe {
            operation_result(web_internals_set_site_compatibility_data(
                self.window.as_ptr(),
                source.raw_identity(),
            ))
        }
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
        // NB: Clamp to i64::MAX as the HSTS header parser does.
        let max_age = Duration::from_seconds(i64::try_from(max_age).unwrap_or(i64::MAX));
        store_hsts_policy(
            cx,
            utf8(&domain),
            ParsedHstsPolicy {
                max_age,
                include_sub_domains,
            },
        )
    }

    pub(crate) fn ingest_hsts_header(
        &self,
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        header_value: Utf16String,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        let Some(url) = basic_parse(url.as_units(), BasicParseOptions::new()) else {
            return Ok(());
        };

        // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
        // If the substring matching the host production from the Request-URI (of the message to which the host responded)
        // syntactically matches the IP-literal or IPv4address productions from Section 3.2.2 of [RFC3986], then the UA
        // MUST NOT note this host as a Known HSTS Host.
        let Some(host) = url.serialized_host().filter(|_| url.host_kind() == HostKind::Domain) else {
            return Ok(());
        };

        let Some(policy) = parse_header(header_value.to_utf8().as_bytes()) else {
            return Ok(());
        };
        store_hsts_policy(cx, host.into(), policy)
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

    pub(crate) fn toggle_media_context_menu_picture_in_picture(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        let page = PageState::of_document(&document(cx));
        run_media_context_menu_action(page, cx.vm(), MediaContextMenuAction::TogglePictureInPicture);
        Ok(())
    }

    pub(crate) fn set_media_context_menu_playback_rate(
        &self,
        cx: &BrandedCallContext<'_>,
        playback_rate: f64,
    ) -> WebIdlResult<()> {
        set_media_context_menu_playback_rate(PageState::of_document(&document(cx)), cx.vm(), playback_rate);
        Ok(())
    }

    pub(crate) fn set_autoplay_policy(&self, _: &BrandedCallContext<'_>, policy: Utf16String) -> WebIdlResult<()> {
        if let Some(policy) = AutoplayPolicy::from_name(&policy) {
            set_autoplay_policy(policy);
        }
        Ok(())
    }

    pub(crate) fn picture_in_picture_window_state(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(PageState::of_document(&document(cx)).picture_in_picture.window_state())
    }

    pub(crate) fn audio_capture_is_pending(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(web_internals_audio_capture_is_pending())
    }

    pub(crate) fn media_element_is_fetching(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::media_element_is_fetching(cx, node_of(&element)))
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
        let promise = StoredPromise::create(cx.vm(), cx.realm());
        let page = PageState::of_document(&self.window.associated_document());
        active_media_session::when_artwork_settled(page, cx.vm(), promise);
        Ok(promise.load_as_operation_result(cx))
    }

    pub(crate) fn document_is_playing_audio(
        &self,
        cx: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<bool> {
        let document = document_of(cx.vm(), node_of(&document));
        Ok(document_is_playing_audio(cx.vm(), &document))
    }

    pub(crate) fn camera_capture_stream_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(web_internals_camera_capture_stream_count())
    }

    pub(crate) fn picture_in_picture_window_page_id(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        let page = PageState::of_document(&document(cx));
        Ok(page
            .picture_in_picture
            .window_page_id()
            .expect("the test opened a window"))
    }

    pub(crate) fn audio_capture_stream_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(web_internals_audio_capture_stream_count())
    }

    pub(crate) fn tab_audibility_transitions(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Vec<Utf16String>> {
        let response = ask_test_client(cx, |page_id| DidRequestTabAudibilityTransitionsForTesting { page_id })?;
        let name = |shown| text(if shown { "shown" } else { "hidden" });
        Ok(response.transitions.into_iter().map(name).collect())
    }

    pub(crate) fn media_element_video_sink_is_ticking(
        &self,
        cx: &BrandedCallContext<'_>,
        element: CppInterface,
    ) -> WebIdlResult<bool> {
        Ok(dom_bindings::video_sink_is_ticking(cx, node_of(&element)))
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

    pub(crate) fn dump_layout_tree(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<Utf16String> {
        Ok(dump_layout_tree(cx, node_of(&node)))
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

    pub(crate) fn dump_session_history(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let Some(navigable) = document(cx).navigable() else {
            return Ok(text("(no navigable)"));
        };
        let history = self.dump_ui_process_session_history(cx)?.to_utf8();
        Ok(text(session_history::dump(&history, &navigable)))
    }

    pub(crate) fn has_populated_document(
        &self,
        cx: &BrandedCallContext<'_>,
        iframe: CppInterface,
    ) -> WebIdlResult<bool> {
        let Some(navigable_id) = content_navigable_id(cx, node_of(&iframe)) else {
            return Ok(false);
        };
        Ok(ask_test_client(cx, |page_id| DidRequestHasPopulatedDocumentForTesting {
            page_id,
            navigable_id,
        })?
        .has_populated_document)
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

    pub(crate) fn documents_in_this_process(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Vec<UsvString>> {
        Ok(dom_bindings::serialized_urls_of_documents_of_event_loop(cx)
            .into_iter()
            .map(UsvString::from_ascii_string)
            .collect())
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
        if let Some(navigable) = self.window.associated_document().navigable() {
            navigable
                .as_local_navigable_ref()
                .navigation_rate_limit()
                .exhaust_for_testing();
        }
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
        // SAFETY: The document is live, and the callee gives up the string.
        let source = unsafe { Utf16String::from_raw_owned(web_internals_document_source(document.cell().as_ptr())) };
        // SAFETY: The document is live.
        let document = unsafe { CppDocument::from_raw(document.cell().as_ptr()) };
        Ok(highlight_source(
            source.as_units().into(),
            &document.url(),
            &document.base_url(),
        ))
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

    pub(crate) fn update_compositor_animations(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_animations::update_compositor_animations(cx, self.window.associated_document().cell());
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
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<bool> {
        Ok(web_animations::run_empty_animation_style_update_for_testing(
            cx,
            self.window.associated_document().cell(),
        ))
    }

    pub(crate) fn arm_compositor_animation_timers_for_testing(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_animations::arm_compositor_animation_timers_for_testing(cx, self.window.associated_document().cell());
        Ok(())
    }

    pub(crate) fn fire_compositor_animation_wakeup_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        frame_time_ms: f64,
    ) -> WebIdlResult<()> {
        let document = self.window.associated_document();
        web_animations::fire_compositor_animation_wakeup_for_testing(cx, document.cell(), frame_time_ms);
        Ok(())
    }

    pub(crate) fn force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        web_animations::force_visual_context_tree_rebuild_on_next_compositor_animation_update_for_testing(
            cx,
            self.window.associated_document().cell(),
        );
        Ok(())
    }

    pub(crate) fn request_reentrant_animation_style_flush_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        node: CppInterface,
    ) -> WebIdlResult<()> {
        web_animations::request_reentrant_animation_style_flush_for_testing(cx, node_of_wrapper(node).cell());
        Ok(())
    }

    pub(crate) fn request_full_layout_tree_update(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::request_full_layout_tree_update(cx, document(cx).cell());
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

        let page = PageState::of_document(&self.window.associated_document());
        page.reset_gamepad_access_for_testing();
        // SAFETY: The window is live.
        unsafe { web_internals_clear_input_state(self.window.as_ptr()) };

        let page_id = page.client.id();
        page.client.post_to_browser(DidRequestSetSystemVisibilityState {
            page_id,
            visibility_state: VisibilityState::Visible,
        });
        if let Some(connection) = page.client.test_connection() {
            connection.post(DidFinishTest {
                page_id,
                text: utf8(&text),
            });
        }
    }

    pub(crate) fn force_incompatible_visual_context_tree_rebuild(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<()> {
        render_state_testing::rebuild_visual_contexts(cx, associated_document(cx));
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
        let (wakeup_is_armed, observation_is_armed) =
            web_animations::armed_compositor_animation_timers(cx, self.window.associated_document().cell());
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
        // https://web-platform-tests.org/writing-tests/reftests.html#components-of-a-reftest
        let document = document(cx);
        let attribute_values = |selector: &str, name: &Utf16FlyString| {
            let elements = query_selector_all_nodes(
                cx.vm(),
                DomNode::from(document.cell()),
                &Utf16String::from_utf8(selector),
            )
            .expect("the selector is valid");
            let values: Vec<_> = elements
                .values()
                .iter()
                // SAFETY: The selector matches live elements.
                .map(|element| unsafe { CppElement::from_raw(element.as_ptr()) })
                .map(|element| element.get_attribute(name).unwrap_or_default())
                .collect();
            values
        };
        let references = |selector| {
            let urls = attribute_values(selector, &ak::fly_string!("href"))
                .into_iter()
                .map(|href| {
                    let url = document.encoding_parse_url(&href).ok_or_else(|| {
                        Exception::dom(
                            "OperationError",
                            &format!(
                                "Failed to construct URL for '{}'",
                                String::from_utf16_lossy(&href.to_utf16())
                            ),
                        )
                    })?;
                    Ok(Json::string(url.as_str()))
                });
            urls.collect::<WebIdlResult<Vec<_>>>().map(Json::Array)
        };

        let mut metadata = JsonObject::default();
        metadata.set("match_references", references("link[rel=match i]")?);
        metadata.set("mismatch_references", references("link[rel=mismatch i]")?);

        let mut fuzzy_configurations = Vec::new();
        for content in attribute_values("meta[name=fuzzy i]", &ak::fly_string!("content")) {
            let content = String::from_utf16_lossy(&content.to_utf16());
            let mut configuration = JsonObject::default();
            let content = match content.split_once(':') {
                Some((reference, content)) => {
                    let url = document
                        .encoding_parse_url(&Utf16String::from_utf8(reference))
                        .ok_or_else(|| {
                            Exception::dom("OperationError", &format!("Failed to construct URL for '{reference}'"))
                        })?;
                    configuration.set("reference", Json::string(url.as_str()));
                    content
                }
                None => &content,
            };
            configuration.set("content", Json::string(content));
            fuzzy_configurations.push(Json::Object(configuration));
        }
        metadata.set("fuzzy", Json::Array(fuzzy_configurations));

        // SAFETY: The window is live, and the steps outlive the call.
        with_json_clone_steps(&Json::Object(metadata), |context, steps| unsafe {
            web_internals_did_receive_reference_test_metadata(self.window.as_ptr(), context, steps);
        });
        Ok(())
    }

    pub(crate) fn has_completed_initial_paint(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(font_computer(cx).has_completed_initial_paint())
    }

    pub(crate) fn initial_paint_had_pending_fonts(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(font_computer(cx).initial_paint_had_pending_fonts())
    }

    pub(crate) fn has_pending_image_loads(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // NB: A shared resource request stays in its fetching state until its image has decoded.
        let document = document(cx);
        let mut is_fetching = false;
        for_each_shared_resource_request_of(&document, |request| is_fetching |= request.is_fetching());
        // NB: An image that is decoded once it is drawn is shown once it is decoded.
        // SAFETY: The window is live.
        Ok(is_fetching || unsafe { web_internals_still_images_await_pixels(self.window.as_ptr()) })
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
        Ok(self.window.page_client().is_headless())
    }

    pub(crate) fn screen_wake_lock_active(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_screen_wake_lock_active(self.window.as_ptr()) })
    }

    pub(crate) fn needs_repaint(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(render_state_testing::needs_repaint(cx, associated_document(cx)))
    }

    pub(crate) fn needs_display_list_record(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(render_state_testing::needs_display_list_record(
            cx,
            associated_document(cx),
        ))
    }

    pub(crate) fn style_memory_of_frames(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(render_state_testing::style_memory_of_frames(cx, associated_document(cx)) as u64)
    }

    pub(crate) fn style_engine_matched_rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        self.update_style(cx)?;
        Ok(render_state_testing::style_engine_matched_rules(
            cx,
            associated_document(cx),
        ))
    }

    pub(crate) fn update_style(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        render_state_testing::update_style(cx, associated_document(cx));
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

    pub(crate) fn set_page_focus(&self, cx: &BrandedCallContext<'_>, has_focus: bool) -> WebIdlResult<()> {
        // Publish before dispatching events so a handler's later focus change supersedes this one.
        ask_browser(cx, |page_id| DidRequestSetSystemFocus {
            page_id,
            has_system_focus: has_focus,
        });
        // SAFETY: The window is live.
        unsafe { web_internals_set_page_focus(self.window.as_ptr(), has_focus) };
        Ok(())
    }

    pub(crate) fn freeze_page(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_freeze_page(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn begin_freezing_page(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_begin_freezing_page(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn has_page_settled(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // SAFETY: The window is live.
        Ok(unsafe { web_internals_has_page_settled(self.window.as_ptr()) })
    }

    pub(crate) fn try_to_save_page(&self, _: &BrandedCallContext<'_>, limit_in_milliseconds: u32) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_try_to_save_page(self.window.as_ptr(), limit_in_milliseconds) };
        Ok(())
    }

    pub(crate) fn why_page_could_not_be_saved(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        // SAFETY: C++ transfers a reference to the string.
        Ok(unsafe { nullable_string(web_internals_why_page_could_not_be_saved()) })
    }

    pub(crate) fn resume_page(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_resume_page(self.window.as_ptr()) };
        Ok(())
    }

    pub(crate) fn task_queue_length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(web_internals_task_queue_length())
    }

    pub(crate) fn canvas_color_scheme(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let preferred = document(cx).page().preferred_color_scheme();
        let scheme = render_state_testing::canvas_color_scheme(cx, associated_document(cx), preferred);
        Ok(Utf16String::from_utf8(scheme))
    }

    pub(crate) fn viewport_overflow_x(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        let value = render_state_testing::viewport_overflow_x(cx, document(cx).cell());
        Ok(Utf16String::from_utf8(value))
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
            return Err(Exception::dom("IndexSizeError", "No text to flag in that range"));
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

    pub(crate) fn gc_young(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        web_internals_gc_young();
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
        _: &BrandedCallContext<'_>,
        time_zone: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        let mut previous_time_zone = 0;
        // SAFETY: The time zone is lent for the call.
        unsafe {
            operation_result(web_internals_set_time_zone(
                time_zone.raw_identity(),
                &mut previous_time_zone,
            ))
        }?;
        // SAFETY: The callee gives up the string when it succeeds.
        Ok(unsafe { Utf16String::from_raw_owned(previous_time_zone) })
    }

    pub(crate) fn generate_text_fragment_url(
        &self,
        cx: &BrandedCallContext<'_>,
        range: Ref<Range>,
        current_url: UsvString,
    ) -> WebIdlResult<Option<Utf16String>> {
        let current_url = Utf16String::from(current_url);
        let document = self.window.associated_document();
        let url = domurl::parse(current_url.as_units(), None, None)
            .and_then(|url| dom_bindings::generate_text_fragment_url(cx, document.cell(), cell_of_range(&range), url));
        Ok(url.map(|url| Utf16String::from_ascii(url.as_str().as_bytes())))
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
        page(cx).activate_spelling_menu_item(cx.vm(), item, guess_index, pending);
        Ok(promise.load_as_operation_result(cx))
    }

    pub(crate) fn grant_transient_activation(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        self.window.state().notify_about_user_activation();
        Ok(())
    }

    pub(crate) fn set_blocks_pop_ups(&self, _: &BrandedCallContext<'_>, blocks: bool) -> WebIdlResult<()> {
        // SAFETY: The window is live.
        unsafe { web_internals_set_blocks_pop_ups(self.window.as_ptr(), blocks) };
        Ok(())
    }

    pub(crate) fn set_blocks_pop_ups_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        blocks: bool,
    ) -> WebIdlResult<()> {
        run_on_test_client(cx, |page_id| SetBlocksPopUpsForTesting { page_id, blocks })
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
        self.window.associated_document().set_origin(parsed_url(url).origin());
        Ok(())
    }

    pub(crate) fn spoof_current_url_in_this_process(
        &self,
        cx: &BrandedCallContext<'_>,
        url: UsvString,
    ) -> WebIdlResult<()> {
        dom_bindings::set_the_url(cx, associated_document(cx), parsed_url(url));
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
        _: &BrandedCallContext<'_>,
        url: Utf16String,
        name: ByteString,
        value: ByteString,
    ) -> WebIdlResult<bool> {
        let name = Utf16String::from_latin1(name.as_bytes());
        let value = Utf16String::from_latin1(value.as_bytes());
        let Some(parsed_url) = basic_parse(url.as_units(), BasicParseOptions::new()) else {
            return Err(Exception::type_error(&format!("Invalid URL: '{}'", url.to_utf8())));
        };
        let parsed_url = RustUrl::from_url(&parsed_url);
        // SAFETY: The window is live, and the URL and the strings are lent for the call.
        Ok(unsafe {
            web_internals_has_cookie_for_url(
                self.window.as_ptr(),
                &raw const parsed_url,
                name.raw_identity(),
                value.raw_identity(),
            )
        })
    }

    pub(crate) fn set_environments_top_level_url(
        &self,
        _: &BrandedCallContext<'_>,
        url: UsvString,
    ) -> WebIdlResult<()> {
        let url = Utf16String::from(url);
        self.window
            .relevant_settings_object()
            .core()
            .set_top_level_creation_url(basic_parse(url.as_units(), BasicParseOptions::new()));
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
        let Some(name) = PermissionName::from_name(&name) else {
            return Err(Exception::type_error("Unknown permission"));
        };
        let pending = PendingAnswer::new(cx);
        let settings = self.window.relevant_settings_object();
        request_permission_to_use(
            cx.vm(),
            name,
            &settings,
            DeviceIsNamed::No,
            pending,
            |vm, pending, state| {
                let state = match state {
                    PermissionState::Granted => "granted",
                    PermissionState::Denied => "denied",
                    PermissionState::Prompt => "prompt",
                };
                pending.resolve(vm, Utf16String::from_utf8(state));
            },
        );
        Ok(pending.promise.load_as_operation_result(cx))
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
        if !monitors && !windows {
            return Err(Exception::type_error(
                "A display capture request offers monitors, windows, or both",
            ));
        }
        let answer = PendingAnswer::new(cx);
        let promise = answer.promise;
        let answer = CellRoot::new(PENDING_ANSWER_CLASS.allocate(cx.vm(), |_| answer));
        let options = SelectionOptions {
            offer_monitors: monitors,
            offer_windows: windows,
        };
        let document = self.window.associated_document();
        let client = self.window.page_client();
        client.request_display_capture(&document, options, true, move |outcome| {
            let description = match outcome {
                DisplayCaptureOutcome::Granted(grant) => match grant.kind {
                    SurfaceKind::Monitor => "granted monitor",
                    SurfaceKind::Window => "granted window",
                },
                DisplayCaptureOutcome::Denied(denial) => match denial {
                    DisplayCaptureDenial::CancelledByUser => "denied cancelled-by-user",
                    DisplayCaptureDenial::NotAllowed => "denied not-allowed",
                    DisplayCaptureDenial::NotAvailable => "denied not-available",
                    DisplayCaptureDenial::AnotherRequestPending => "denied another-request-pending",
                    DisplayCaptureDenial::Failed => "denied failed",
                },
            };
            answer
                .cell()
                .resolve(Vm::of_this_thread(), Utf16String::from_utf8(description));
        });
        Ok(promise.load_as_operation_result(cx))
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
        Ok(cached_origins_for_testing())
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
        _: &BrandedCallContext<'_>,
        target: CppInterface,
        event: AnyEvent,
    ) -> WebIdlResult<bool> {
        event.core().set_is_trusted(true);
        // SAFETY: The IDL names the interface EventTarget, and the wrapper keeps the target alive.
        let target = unsafe { CppEventTarget::from_raw(target.cell().as_ptr()) };
        Ok(target.dispatch_event(event))
    }

    pub(crate) fn clear_element(&self, cx: &BrandedCallContext<'_>, element: CppInterface) -> WebIdlResult<()> {
        dom_bindings::run_clear_algorithm(cx, node_of(&element));
        Ok(())
    }

    pub(crate) fn active_favicon(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        let favicon = active_favicon(&realm_window_associated_document(cx.realm()))
            .map_or(core::ptr::null_mut(), |link| link.as_ptr());
        // SAFETY: A DomNode is a live node.
        Ok(unsafe { wrapped_cpp_object(cx, favicon) })
    }

    pub(crate) fn image_request_urls(
        &self,
        _: &BrandedCallContext<'_>,
        document: CppInterface,
    ) -> WebIdlResult<Vec<UsvString>> {
        // SAFETY: The interface is a live Document.
        let document = unsafe { CppDocument::from_raw(document.cell().as_ptr()) };
        let mut urls = Vec::new();
        for_each_shared_resource_request_of(&document, |request| {
            urls.push(request.url().serialize(ExcludeFragment::No).to_owned());
        });
        urls.sort_unstable();
        Ok(urls
            .iter()
            .map(|url| UsvString::from_ascii_string(Utf16String::from_utf8(url)))
            .collect())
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
        cx: &BrandedCallContext<'_>,
        css: Utf16String,
        origin: InternalsCSSOrigin,
    ) -> WebIdlResult<u64> {
        Ok(scope_sheets::add_injected_sheet(
            cx,
            associated_document(cx),
            css,
            origin.into(),
        ))
    }

    pub(crate) fn remove_css(
        &self,
        cx: &BrandedCallContext<'_>,
        css: Utf16String,
        origin: InternalsCSSOrigin,
    ) -> WebIdlResult<bool> {
        let document = associated_document(cx);
        Ok(scope_sheets::remove_injected_sheets(cx, document, &css, origin.into()))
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
        cx: &BrandedCallContext<'_>,
        node: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        render_state_testing::set_highlighted_node(cx, associated_document(cx), node.as_ref().map(node_of));
        Ok(())
    }

    pub(crate) fn dump_style_records(
        &self,
        cx: &BrandedCallContext<'_>,
        root: Option<CppInterface>,
        options: StyleRecordsDumpOptions,
    ) -> WebIdlResult<Utf16String> {
        if !options.layout {
            render_state_testing::update_style(cx, associated_document(cx));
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
            .map_err(|_| Exception::dom("InvalidStateError", "The window is closed"))?;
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
        _: &BrandedCallContext<'_>,
        media: BufferSource,
        answers_key_frame_requests: bool,
    ) -> WebIdlResult<AnyMediaStreamTrack> {
        // SAFETY: Copying the bytes neither runs script nor allocates a cell.
        let media = unsafe { media.with_bytes(<[u8]>::to_vec) };
        // SAFETY: The media is lent for the call.
        let track =
            unsafe { web_internals_create_encoded_video_track(ak::Span::new(&media), answers_key_frame_requests) };
        if track.is_null() {
            return Err(Exception::type_error("The media has no video track that can be read"));
        }
        // SAFETY: C++ returns a live track.
        Ok(AnyMediaStreamTrack::from_abi(unsafe { InterfaceCell::from_raw(track) }))
    }

    pub(crate) fn connect_virtual_gamepad(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<InternalGamepad>> {
        let gamepad = InternalGamepad::create(cx, self.window.page_client())?;
        self.gamepads.borrow_mut(cx.vm()).push(gamepad);
        Ok(gamepad)
    }

    pub(crate) fn trigger_now_playing_action_for_testing(
        &self,
        cx: &BrandedCallContext<'_>,
        action: MediaSessionAction,
        details: InternalMediaSessionActionDetails,
    ) -> WebIdlResult<()> {
        tell_test_client(cx, |page_id| TriggerNowPlayingActionForTesting {
            page_id,
            action,
            seek_offset: details.seek_offset,
            seek_time: details.seek_time,
            fast_seek: details.fast_seek,
        })
    }

    pub(crate) fn trigger_media_session_action(
        &self,
        cx: &BrandedCallContext<'_>,
        action: MediaSessionAction,
        details: InternalMediaSessionActionDetails,
    ) -> WebIdlResult<()> {
        let details = MediaSessionActionDetails {
            action,
            seek_offset: details.seek_offset,
            seek_time: details.seek_time,
            fast_seek: details.fast_seek,
        };
        active_media_session::queue_action(page(cx), details);
        Ok(())
    }

    pub(crate) fn create_stream_pulling_from_bytes(
        &self,
        cx: &BrandedCallContext<'_>,
        bytes: ByteString,
        pull_size: u32,
    ) -> WebIdlResult<Ref<ReadableStream>> {
        // SAFETY: The window is live.
        let realm = unsafe { principal_realm_of_window(window(cx)) };
        Ok(stream_of_bytes(cx.vm(), realm, bytes.as_bytes(), pull_size))
    }
}

/// Resolve the pending request for Internals.
#[derive(Clone, Trace)]
struct TestRequestSettled {
    pending: PendingAnswer,
}

impl WaitingSteps for TestRequestSettled {
    fn run(self, vm: &Vm) {
        self.pending.resolve(vm, Value::UNDEFINED);
    }
}
