/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the WebIDL bindings of the DOM interfaces that libweb_bindings_rust implements in Rust, which
//! links this crate and calls them as Rust functions, without going through C++. Each mints the main thread token for
//! its call, so the bindings crate never holds one, and takes the nodes the bindings found behind their wrappers as the
//! starts of their cells.

use core::ffi::c_void;
use core::ops::Range;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16FlyString;
use ak::time::Duration;
use libgc_api::ForeignCellRoot;
use libgfx_rust::IntSize;
use libgfx_rust::image_frame::ImageFrameHandle;
use liburl_rust::Url;
use liburl_rust::origin::Origin;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;
use libwebcommon_rust::html::sandboxing_flag_set::SandboxingFlagSet;

use super::adopt::adopt;
use super::attr::GetOrRemove;
pub use super::attr::NAMED_NODE_MAP_CORE_OFFSET;
pub use super::attr::NamedNodeMapCore;
use super::attr::attr_value as attr_core_value;
use super::attr::get_or_remove_attribute_node;
use super::attr::named_node_map_item as attr_named_node_map_item;
use super::attr::named_node_map_supported_property_names as attr_named_node_map_supported_property_names;
use super::attr::set_an_attribute_node;
use super::attr::set_an_existing_attribute_value;
use super::attributes::HTML_NAMESPACE;
use super::attributes::attribute_value_at;
use super::attributes::fly_string_of;
use super::attributes::get_an_attribute_by_name;
use super::attributes::get_an_attribute_by_namespace_and_local_name;
use super::attributes::qualified_name_to_set as attributes_qualified_name_to_set;
use super::attributes::release_qualified_name;
use super::attributes::remove_an_attribute;
use super::attributes::remove_an_attribute_by_name;
use super::attributes::remove_an_attribute_by_namespace_and_local_name;
use super::attributes::set_an_attribute_value;
use super::attributes::set_attribute as attributes_set_attribute;
use super::attributes::synchronize_attribute;
use super::attributes::toggle_attribute as attributes_toggle_attribute;
use super::character_data::normalize as normalize_node;
use super::character_data::replace_data as character_data_replace_data;
use super::character_data::split_text_after_checking_offset;
use super::character_data::substring_data as character_data_substring_data;
use super::character_data::whole_text as text_whole_text;
use super::clone::{CloneError, Cloning, clone_a_node};
use super::collection;
use super::collection::COLLECTION_LENGTH_UNKNOWN;
pub use super::collection::COLLECTION_OF_NODES;
pub use super::collection::COLLECTION_OFFSET;
pub use super::collection::Collection;
pub use super::collection::CollectionCore;
pub use super::collection::CollectionFilter;
pub use super::collection::CollectionNames;
pub use super::collection::CollectionScope;
use super::collection::cached_collection;
pub use super::collection::{ChildCollection, CollectionCell, CollectionRecipe};
pub use super::collection::{elements_by_name_recipe, elements_by_tag_name_ns_recipe};
pub use super::dispatch::EVENT_INIT_BUBBLES;
pub use super::dispatch::EVENT_TYPES_CONSIDERED_FOR_EVENT_TIMING;
pub use super::dispatch::EventTimingEntry;
pub use super::dispatch::PlatformInputEvent;
pub use super::dispatch::PlatformKeyboardEvent;
pub use super::dispatch::UserInputEventType;
use super::dispatch::event_composed_path as dispatch_event_composed_path;
use super::dispatch::retarget;
use super::dispatch::retarget_node;
pub use super::dispatch::{EventHooks, ListenerSteps, MouseEventFacts};
use super::document as document_steps;
pub use super::document::CreateElementError;
pub use super::document::ImportNodeError;
use super::element;
pub use super::element::CustomElementState;
pub use super::element::{
    note_intersection_observer_root, registered_intersection_observers, registered_resize_observers,
    set_registered_intersection_observers, set_registered_resize_observers,
};
use super::element_factory;
use super::element_factory::with_qualified_name;
pub use super::element_interface::{is_unknown_html_element, valid_local_names_for_given_html_element_interface};
use super::element_objects::create_element_of_class;
pub use super::event::EventCell;
use super::event::EventCore;
pub use super::event::EventRef;
use super::event_handlers::erase_all_event_listeners_and_handlers;
pub use super::event_listeners::EventListenerRef;
pub use super::event_listeners::ListenerCallback;
use super::event_listeners::append_event_listener as append_event_listener_to_list;
use super::event_listeners::callback_object_identity;
use super::event_listeners::contains_matching_event_listener;
use super::event_listeners::default_passive_value_of_type;
use super::event_listeners::event_listener_at as event_listener_in_list;
use super::event_listeners::has_event_listener_of_type_in;
use super::event_listeners::remove_an_event_listener as remove_an_event_listener_from_list;
use super::event_listeners::remove_matching_event_listener;
pub use super::event_target::EventTargetCell;
use super::event_target::EventTargetRef;
use super::fullscreen;
use super::hooks;
pub use super::hooks::HookException;
use super::id_map::get_an_element_by_id;
use super::insert;
use super::insert::parser_insert;
use super::insert::with_nodes_to_insert;
pub use super::move_node::MoveValidity;
use super::move_node::move_node;
use super::node::NodeCell;
use super::node::{compress, decompress};
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_EDITING_CSS_STYLING_FLAG;
use super::node_core::DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P;
use super::node_core::DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::DOCUMENT_OPEN_WRITE_LIMIT_REACHED;
use super::node_core::DocumentCell;
use super::node_core::DocumentLoadTimingInfo;
use super::node_core::DocumentLoadingFlag;
use super::node_core::DocumentReadyState;
use super::node_core::DocumentUnloadTimingInfo;
use super::node_core::NodeType;
use super::node_interface::node_name as node_interface_node_name;
use super::node_interface::node_value as node_interface_node_value;
use super::node_interface::set_node_value as node_interface_set_node_value;
use super::node_interface::set_text_content as node_interface_set_text_content;
use super::node_interface::string_or_empty;
use super::node_interface::string_replace_all as node_interface_string_replace_all;
use super::node_interface::text_content as node_interface_text_content;
pub use super::node_mixins::NodeOrString;
pub use super::node_mixins::NodeOrStringKind;
pub use super::node_mixins::NodesOrStringsMethod;
use super::node_mixins::insert_adjacent as node_mixins_insert_adjacent;
use super::node_mixins::insert_adjacent_text as node_mixins_insert_adjacent_text;
use super::node_mixins::insert_nodes_or_strings as node_mixins_insert_nodes_or_strings;
use super::node_objects::create_attr;
use super::node_objects::create_cdata_section as node_objects_create_cdata_section;
use super::node_objects::create_comment as node_objects_create_comment;
use super::node_objects::create_document_fragment as node_objects_create_document_fragment;
use super::node_objects::create_document_type as node_objects_create_document_type;
use super::node_objects::create_processing_instruction as node_objects_create_processing_instruction;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
pub use super::pre_insert::PreInsertValidity;
use super::pre_insert::pre_insert as pre_insert_nodes;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_UNDEFINED;
use super::prefix::ElementPrefix;
use super::prefix::ShadowRootPrefix;
use super::prefix::WrappablePrefix;
use super::prefix::prefix_of;
use super::promise::PromiseRef;
use super::qualified_name::ValidationContext;
use super::qualified_name::XML_NAMESPACE;
use super::qualified_name::ensure as ensure_qualified_name;
use super::qualified_name::is_valid_attribute_local_name as qualified_name_is_valid_attribute_local_name;
use super::qualified_name::is_valid_name;
use super::qualified_name::validate_and_extract;
use super::queries;
use super::queries::LocatedNamespace;
use super::queries::LocatedNamespaceKind;
use super::queries::XMLNS_NAMESPACE;
use super::queries::compare_document_position as node_compare_document_position;
use super::queries::equals;
use super::queries::is_shadow_including_inclusive_descendant_of;
use super::queries::locate_a_namespace;
use super::queries::lookup_prefix as queries_lookup_prefix;
use super::queries::shadow_including_root;
pub use super::range::BoundaryPointBesideNode;
pub use super::range::RangeCell;
pub use super::range::RangeComparison;
pub use super::range::RangeException;
pub use super::range::RelativeBoundaryPointPosition;
pub use super::range::SetBoundaryPoints;
pub use super::range::range_collapse;
pub use super::range::range_collapsed;
pub use super::range::range_common_ancestor_container;
pub use super::range::range_compare_boundary_points;
pub use super::range::range_compare_point;
pub use super::range::range_end_container;
pub use super::range::range_end_offset;
pub use super::range::range_intersects_node;
pub use super::range::range_is_point_in_range;
pub use super::range::range_set_boundary_points;
pub use super::range::range_start_container;
pub use super::range::range_start_offset;
pub use super::range::range_stringify;
pub use super::range_contents::RangeContentsMethod;
pub use super::range_contents::RangeOutcome;
pub use super::range_contents::range_change_contents;
use super::rare_extras::ensure_rare_extras;
use super::remove::pre_remove as remove_pre_remove;
use super::remove::remove;
use super::replace::replace;
use super::replace::replace_all_collecting;
pub use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_node_list;
use super::rooted_nodes::with_rooted_nodes;
use super::selector_query;
pub use super::selector_query::InvalidSelectors;
pub use super::shadow_root::AttachShadowRootError;
pub use super::shadow_root::ShadowRootInit;
pub use super::shadow_root::attach_shadow;
use super::slots;
use super::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::slots::ShadowRootCore;
use super::slots::find_a_slot;
use super::strings::BorrowedString;
use super::strings::StringField;
use super::strings::units_contain_ascii_string;
use super::strings::units_equal_ascii;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree::shadow_including_inclusive_descendants;
pub use super::xml_serialization::XmlSerializationException;
use super::xml_serialization::serialize_to_string as xml_serialization_serialize_to_string;
use crate::compositor::connection::CompositorConnection;
use crate::css::computed_value_types::ComputedSize;
use crate::css::css_pixels::CssPixels;
use crate::css::state_invalidation::invalidate_after_validity_change;
use crate::dom::document::is_active;
use crate::dom::editability;
use crate::dom::node_core::DocumentLifecycleFlag;
pub use crate::dom::trace::InterfaceObjectRef;
use crate::html::accessibility_actions::set_focus_target;
use crate::html::accessibility_testing;
use crate::html::accessible_name;
use crate::html::all_collection;
use crate::html::aria_attributes;
use crate::html::aria_role;
use crate::html::attr_associated;
pub use crate::html::attr_associated::{ReflectedElementAttribute, ReflectedElementsAttribute, ReflectedTarget};
use crate::html::autocomplete as html_autocomplete;
use crate::html::browsing_context::{self, BrowsingContextRef};
use crate::html::button;
pub use crate::html::close_watcher::CloseWatcherException;
pub use crate::html::close_watcher::CloseWatcherId;
pub use crate::html::close_watcher::CloseWatcherManager;
pub use crate::html::close_watcher::CloseWatcherScriptOps;
pub use crate::html::close_watcher::close_for_script as close_watcher_close;
pub use crate::html::close_watcher::destroy_for_script as close_watcher_destroy;
pub use crate::html::close_watcher::establish_for_script as close_watcher_establish;
pub use crate::html::close_watcher::request_to_close_for_script as close_watcher_request_close;
use crate::html::constraint_validation;
pub use crate::html::constraint_validation::{
    VALIDITY_ALL, VALIDITY_BAD_INPUT, VALIDITY_CUSTOM_ERROR, VALIDITY_PATTERN_MISMATCH, VALIDITY_RANGE_OVERFLOW,
    VALIDITY_RANGE_UNDERFLOW, VALIDITY_STEP_MISMATCH, VALIDITY_STOP_AT_FIRST, VALIDITY_TOO_LONG, VALIDITY_TOO_SHORT,
    VALIDITY_TYPE_MISMATCH, VALIDITY_VALUE_MISSING, set_face_validation_anchor, set_face_validation_message,
    set_face_validity_flags,
};
use crate::html::custom_element_algorithms;
pub use crate::html::custom_element_algorithms::AutonomousCustomElementError;
use crate::html::custom_element_reactions;
use crate::html::custom_element_registry;
use crate::html::custom_element_registry::CustomElementDefinition;
use crate::html::custom_element_registry::CustomElementRegistry;
pub use crate::html::custom_element_registry::InitializeError;
use crate::html::declarative_refresh;
use crate::html::dialog;
pub use crate::html::dialog::DialogException;
use crate::html::document_activation;
pub use crate::html::document_followers::{DocumentFollower, DocumentStateChange};
use crate::html::document_lifecycle::run_the_printing_steps;
pub use crate::html::event_loop::task::{TaskRetention, TaskSource, UniqueTaskSource};
use crate::html::file_input;
pub use crate::html::file_input::FileListOps;
use crate::html::focus as html_focus;
use crate::html::form;
pub use crate::html::form::RequestSubmitError;
pub use crate::html::form_associated_custom_element::{FormValue, set_face_state, set_face_submission_value};
use crate::html::form_owner;
use crate::html::form_submission;
pub use crate::html::form_submission::EntryList;
pub use crate::html::form_submission::EntryListOps;
pub use crate::html::form_submission::EntryListSerialization;
pub use crate::html::form_submission::FormDataError;
use crate::html::fragment_fast_path;
use crate::html::fragment_scrolling;
use crate::html::gauges;
pub use crate::html::html_canvas_element::{CanvasContextMode, CanvasPresentation, ShownCanvas};
use crate::html::html_element;
pub use crate::html::html_element::HTMLElementBooleanMember;
pub use crate::html::html_element::HTMLElementStringMember;
pub use crate::html::html_element::Hidden;
pub use crate::html::html_element::HiddenValue;
pub use crate::html::html_element::InvalidContentEditableValue;
use crate::html::html_or_svg_element;
use crate::html::html_text_area_element;
use crate::html::html_track_element;
pub use crate::html::html_track_element::TrackElementAttribute;
pub use crate::html::html_video_element::VideoFrameCallbackMetadata;
use crate::html::html_video_element::{self, VideoPlaybackQualityValues};
use crate::html::hyperlink;
use crate::html::iframe;
use crate::html::image_button;
use crate::html::inner_text;
pub use crate::html::inner_text::OuterTextException;
use crate::html::input;
pub use crate::html::input::InputException;
use crate::html::input_activation;
use crate::html::input_shadow_tree;
use crate::html::input_state;
pub use crate::html::key_input::InputType;
pub use crate::html::key_input::TargetRange;
pub use crate::html::key_input::produces_keypress;
use crate::html::label;
use crate::html::lazy_loading_element;
use crate::html::legend;
use crate::html::marquee;
pub use crate::html::media::{HAVE_ENOUGH_DATA, HAVE_NOTHING, MediaException, MediaProviderKind, MediaStreamPlayback};
pub use crate::html::media_data::{
    MEDIA_ERR_SRC_NOT_SUPPORTED, MediaElementOps, MediaResourceOrigin, MediaSourceFailureSteps, MediaTrackLists,
    RemoteFetchData, TimeMarchesOnReason,
};
use crate::html::media_presentation;
use crate::html::named_properties;
use crate::html::navigable::{
    self as html_navigable, ActivateTab, LocalNavigableRef, NavigableRef, NavigateParams, OngoingNavigation,
    SecurityError, WindowType,
};
use crate::html::navigable_container::{content_navigable, node_navigable};
use crate::html::option;
pub use crate::html::option::OptionMember;
use crate::html::options_collection;
use crate::html::options_collection::AddBefore;
pub use crate::html::options_collection::OptionsException;
use crate::html::output;
use crate::html::parser;
use crate::html::parser::HtmlParser;
pub use crate::html::parser::ParserScriptingMode;
use crate::html::popover;
pub use crate::html::popover::PopoverException;
use crate::html::radio_button_group;
use crate::html::radio_node_list;
use crate::html::reflected_token_lists;
pub use crate::html::reflected_token_lists::TokenListAttribute;
use crate::html::sanitizer_configuration::SanitizerConfiguration;
use crate::html::script;
use crate::html::select;
use crate::html::select_rendering;
pub use crate::html::select_rendering::ShowPickerException;
use crate::html::session_history_entry::SessionHistoryEntry;
use crate::html::table;
pub use crate::html::table::TableException;
use crate::html::template;
use crate::html::text_control;
pub use crate::html::text_control::SelectionMode;
use crate::html::the_end;
use crate::html::title;
use crate::html::web_view_hints::WebViewHints;
use crate::html::window::WindowCore;
use crate::html::xml_parser;
use crate::layout::tear_down_layout_tree;
use crate::painting::rasterize::{RasterImage, rasterize_image};
use crate::painting::vector_image_cache::{FfiVectorImageKey, VectorImageKey};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
pub use crate::stage::OnMainThread;
pub use crate::stage::ScriptHook;
use crate::svg::reflected_objects;
pub use crate::svg::reflected_objects::KeptObject;
pub use crate::svg::reflected_objects::SynchronizeSteps as SvgSynchronizeSteps;
pub use crate::svg::use_element::{ResourceDocumentHooks, resource_document_done};
use libcompositing_rust::video_frame_hold::VideoFrameHold;
use libweb_html_tokenizer::parser::QuirksMode;

/// https://dom.spec.whatwg.org/#event-target
#[inline(always)]
pub fn set_event_target(cx: impl OnMainThread, event: &EventCore, target: Option<&EventTargetCell>) {
    event.set_target(target.map(|target| event_target(cx, target)));
}

/// https://dom.spec.whatwg.org/#event-relatedtarget
#[inline(always)]
pub fn event_related_target(_: impl OnMainThread, event: &EventCore) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: The core is that of a live event, which keeps its related target alive.
    let related_target = unsafe { event.related_target() }?;
    NonNull::new(related_target.as_ptr().cast_mut())
}

/// https://dom.spec.whatwg.org/#event-relatedtarget
#[inline(always)]
pub fn set_event_related_target(cx: impl OnMainThread, event: &EventCore, related_target: Option<&EventTargetCell>) {
    event.set_related_target(related_target.map(|target| event_target(cx, target)));
}

/// https://dom.spec.whatwg.org/#event-touch-target-list
pub fn touch_target_list(_: impl OnMainThread, event: &EventCore) -> Vec<Option<NonNull<EventTargetCell>>> {
    // SAFETY: Nothing sets the list while this reads it, and the core is that of a live event, which keeps its touch
    //         targets alive.
    unsafe {
        event
            .touch_target_list()
            .as_slice()
            .iter()
            .map(|touch_target| NonNull::new(EventTargetRef::from_member(touch_target)?.as_ptr().cast_mut()))
            .collect()
    }
}

/// https://dom.spec.whatwg.org/#event-touch-target-list
pub fn set_touch_target_list(cx: impl OnMainThread, event: &EventCore, touch_targets: &[&EventTargetCell]) {
    event
        .touch_target_list()
        .set(touch_targets.iter().map(|target| Some(event_target(cx, target))));
}

pub fn event_target_of_node(node: &NodeCell) -> &EventTargetCell {
    // SAFETY: The cell of a node is that of the EventTarget that it is.
    unsafe { &*core::ptr::from_ref(node).cast() }
}

/// Dispatches `event` to `target`, and answers false if its canceled flag is set.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
///
/// Runs script.
pub fn dispatch_event(cx: impl OnMainThread, event: &EventCell, target: &EventTargetCell) -> bool {
    let mut main_thread = may_run_script(cx);
    let event = EventRef::from_cell(event, &main_thread);
    super::dispatch::dispatch_event_at(&mut main_thread, event, event_target(cx, target)).not_canceled
}

/// Dispatches `event` to `target`, and returns the legacyOutputDidListenersThrowFlag.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
///
/// Runs script.
pub fn dispatch_event_with_legacy_output_did_listeners_throw_flag(
    cx: impl OnMainThread,
    event: &EventCell,
    target: &EventTargetCell,
) -> bool {
    let mut main_thread = may_run_script(cx);
    let event = EventRef::from_cell(event, &main_thread);
    let target = event_target(cx, target);
    let mut legacy_output_did_listeners_throw = false;
    super::dispatch::dispatch_event(
        &mut main_thread,
        event,
        target,
        target,
        &mut legacy_output_did_listeners_throw,
    );
    legacy_output_did_listeners_throw
}

/// Whether a target on the path `event`, which is not being dispatched, would take from the node `target` has a listener
/// of its type that is not passive.
pub fn event_path_has_non_passive_listener(cx: impl OnMainThread, event: &EventCell, target: &NodeCell) -> bool {
    let (mut main_thread, target) = main_thread_and_node(cx, target);
    let event = EventRef::from_cell(event, &main_thread);
    super::dispatch::event_path_has_non_passive_listener(&mut main_thread, event, target.into())
}

/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub fn dispatch_untrusted_event(cx: impl OnMainThread, event: &EventCell, target: &EventTargetCell) -> bool {
    let mut main_thread = may_run_script(cx);
    let event = EventRef::from_cell(event, &main_thread);
    super::dispatch::dispatch_untrusted_event(&mut main_thread, event, event_target(cx, target))
}

/// Fires an event of the type `event_type` at the node `target`, using Event, with its bubbles, cancelable and composed
/// attributes initialized as the EVENT_INIT_* bits `init` say, and answers false if its canceled flag is set.
/// https://dom.spec.whatwg.org/#concept-event-fire
pub fn fire_an_event(cx: impl OnMainThread, target: &NodeCell, event_type: &Utf16FlyString, init: u8) -> bool {
    let (mut main_thread, target) = may_run_script_and_node(cx, target);
    super::dispatch::fire_an_event(&mut main_thread, target, event_type.raw_identity(), init)
}

/// https://dom.spec.whatwg.org/#event-target
#[inline(always)]
pub fn target_of_event(_: impl OnMainThread, event: &EventCore) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: The core is that of a live event, which keeps its target alive.
    let target = unsafe { event.target() }?;
    NonNull::new(target.as_ptr().cast_mut())
}

/// https://dom.spec.whatwg.org/#dom-event-composedpath
///
/// The event keeps the targets alive until it is dispatched anew, which no step that does not run script does.
pub fn event_composed_path(_: impl OnMainThread, event: &EventCore) -> Vec<NonNull<EventTargetCell>> {
    let composed_path = dispatch_event_composed_path(event);
    composed_path
        .into_iter()
        .filter_map(|target| NonNull::new(target.as_ptr().cast_mut()))
        .collect()
}

/// https://dom.spec.whatwg.org/#dom-event-currenttarget
#[inline(always)]
pub fn event_current_target(_: impl OnMainThread, event: &EventCore) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: The core is that of a live event, which keeps its current target alive.
    let current_target = unsafe { event.current_target() }?;
    NonNull::new(current_target.as_ptr().cast_mut())
}

/// https://dom.spec.whatwg.org/#retarget
pub fn retarget_against_current_target(
    cx: impl OnMainThread,
    event: &EventCore,
    target: &EventTargetCell,
) -> NonNull<EventTargetCell> {
    // SAFETY: The core is that of a live event, which keeps its current target alive.
    let current_target = unsafe { event.current_target() };
    let retargeted = retarget(Some(event_target(cx, target)), current_target).expect("a target is retargeted to one");
    NonNull::new(retargeted.as_ptr().cast_mut()).expect("a reference to a target is not null")
}

/// The class of the C++ object that a wrapper wraps, which is NodeClassId::NotANode for one that is no node.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn node_class_id_of_wrappable(wrappable: NonNull<c_void>) -> NodeClassId {
    // NB: Every GC::Cell keeps the class id in the embedder's bytes of its header, which are 0, NodeClassId::NotANode,
    //     for a cell that is no node. See Bindings::Wrappable::node_class_id().
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeClassId::of_cell(wrappable.as_ptr().cast_const()) }
}

/// Whether the element that a wrapper wraps is custom.
///
/// # Safety
///
/// `wrappable` must be the start of a live DOM::Element.
#[inline(always)]
pub unsafe fn element_of_wrappable_is_custom(wrappable: NonNull<c_void>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { prefix_of::<ElementPrefix, _>(wrappable.as_ptr()) };
    element.core.custom_element_state() == CUSTOM_ELEMENT_STATE_CUSTOM
}

/// Whether the C++ object that a wrapper wraps is an event target.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn wrappable_is_event_target(wrappable: NonNull<c_void>) -> bool {
    // SAFETY: Every wrappable starts with a WrappablePrefix, which Node.h asserts, and it is live.
    let prefix = unsafe { prefix_of::<WrappablePrefix, _>(wrappable.as_ptr()) };
    // SAFETY: As above.
    prefix.class_id().is_a(NodeClassId::Node) || unsafe { prefix.is_event_target_that_is_no_node() }
}

#[inline(always)]
pub fn event_target_as_node(cx: impl OnMainThread, this: &EventTargetCell) -> Option<NodeRef> {
    event_target(cx, this).as_node()
}

/// Whether the event target is a node.
#[inline(always)]
pub fn event_target_is_node(cx: impl OnMainThread, this: &EventTargetCell) -> bool {
    let target = event_target(cx, this);
    target.as_node().is_some()
}

/// The event target that the C++ object a wrapper wraps is, if it is one that has any of the EVENT_TARGET_* flags.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn wrappable_as_event_target_with_flag(
    cx: impl OnMainThread,
    wrappable: NonNull<c_void>,
    flags: u8,
) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: Guaranteed by the caller.
    let has_flag = unsafe {
        wrappable_is_event_target(wrappable)
            && event_target_has_flag(cx, wrappable.cast::<EventTargetCell>().as_ref(), flags)
    };
    has_flag.then_some(wrappable.cast())
}

/// Whether the event target is a Window object.
#[inline(always)]
pub fn event_target_is_window(cx: impl OnMainThread, this: &EventTargetCell) -> bool {
    event_target(cx, this).is_window()
}

/// The relevant global object of the event target, a node or a Window, if that is a Window.
pub fn relevant_window(cx: impl OnMainThread, this: &EventTargetCell) -> Option<NonNull<EventTargetCell>> {
    let window = super::dispatch::relevant_window(event_target(cx, this))?;
    Some(NonNull::from(window.cell()))
}

/// The Window of the document, if it has one.
pub fn document_window(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<EventTargetCell>> {
    Some(NonNull::from(node(cx, document).window()?.cell()))
}

/// Whether the event target's core has any of the flags, which are EVENT_TARGET_* flags.
#[inline(always)]
pub fn event_target_has_flag(cx: impl OnMainThread, this: &EventTargetCell, flags: u8) -> bool {
    let target = event_target(cx, this);
    target.core().flags() & flags != 0
}

/// Steps 4 and 5 of adding an event listener whose type is `event_type`, whose callback is the JS object `callback`,
/// whose capture is `capture` and whose passive is `passive` to the event target, short of appending it: answers the
/// listener's passive, set to the default passive value where it is null, if the target's event listener list does not
/// contain an event listener whose type, callback and capture are those, and none if it does, which leaves the steps
/// with nothing to do.
/// https://dom.spec.whatwg.org/#add-an-event-listener
///
/// # Safety
///
/// `callback` must be a live callback object.
#[inline(always)]
pub unsafe fn event_listener_to_append(
    cx: impl OnMainThread,
    this: &EventTargetCell,
    event_type: &ak::Utf16FlyString,
    callback: NonNull<c_void>,
    capture: bool,
    passive: Option<bool>,
) -> Option<bool> {
    let target = event_target(cx, this);
    let type_raw = event_type.raw_identity();
    // NB: Step 4 sets the listener's passive before step 5 looks for a match, which only the type, callback and
    //     capture of a listener decide, so the default is worked out only for a listener that is appended.
    if contains_matching_event_listener(target, type_raw, callback, capture) {
        return None;
    }
    Some(passive.unwrap_or_else(|| default_passive_value_of_type(type_raw, target)))
}

/// Appends the listener, which the event target's event listener list has no match for.
/// https://dom.spec.whatwg.org/#add-an-event-listener
#[inline(always)]
pub fn append_event_listener(cx: impl OnMainThread, this: &EventTargetCell, listener: EventListenerRef) {
    append_event_listener_to_list(&mut may_run_script(cx), event_target(cx, this), listener);
}

/// Whether the event target's event listener list has a listener of the type.
pub fn has_event_listener(cx: impl OnMainThread, this: &EventTargetCell, event_type: &ak::Utf16FlyString) -> bool {
    has_event_listener_of_type_in(event_target(cx, this), &[event_type.raw_identity()])
}

/// Whether the event target's event listener list is not empty.
pub fn has_event_listeners(cx: impl OnMainThread, this: &EventTargetCell) -> bool {
    let target = event_target(cx, this);
    target.core().capture_listener_types() | target.core().bubble_listener_types() != 0
}

/// https://dom.spec.whatwg.org/#remove-an-event-listener
pub fn remove_an_event_listener(cx: impl OnMainThread, this: &EventTargetCell, listener: EventListenerRef) {
    remove_an_event_listener_from_list(&mut MainThread::of(cx), event_target(cx, this), listener);
}

/// The listener at `index` in the event listener list of the event target, which has more than `index` listeners.
pub fn event_listener_at(cx: impl OnMainThread, this: &EventTargetCell, index: usize) -> EventListenerRef {
    event_listener_in_list(event_target(cx, this), index)
}

/// Step 2 of the removeEventListener() steps: if the event target's event listener list contains an event listener
/// whose type is `event_type`, whose callback is the JS object `callback`, and whose capture is `capture`, then removes
/// an event listener with the target and that event listener.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
///
/// # Safety
///
/// `callback` must be a live callback object.
#[inline(always)]
pub unsafe fn remove_event_listener(
    cx: impl OnMainThread,
    this: &EventTargetCell,
    event_type: &ak::Utf16FlyString,
    callback: NonNull<c_void>,
    capture: bool,
) {
    let mut main_thread = MainThread::of(cx);
    let target = event_target(cx, this);
    remove_matching_event_listener(
        &mut main_thread,
        target,
        event_type.raw_identity(),
        callback_object_identity(callback),
        capture,
    );
}

/// Proof that a call runs on the main thread, on its caller's word, for code that holds no context of a call of the
/// bindings, such as an entry point that C++ calls.
#[derive(Clone, Copy)]
pub struct OnMainThreadByContract {
    not_send_or_sync: core::marker::PhantomData<*const ()>,
}

impl OnMainThreadByContract {
    /// # Safety
    ///
    /// The call must be made on the main thread.
    #[inline(always)]
    pub unsafe fn new() -> Self {
        Self {
            not_send_or_sync: core::marker::PhantomData,
        }
    }

    /// The proof that `main_thread` gives.
    pub(crate) fn of(_main_thread: &MainThread<'_>) -> Self {
        Self {
            not_send_or_sync: core::marker::PhantomData,
        }
    }
}

// SAFETY: Only made on the main thread, see new(), and neither Send nor Sync.
unsafe impl OnMainThread for OnMainThreadByContract {}

/// The main thread token of a call of the bindings.
#[inline(always)]
pub(crate) fn may_run_script(cx: impl OnMainThread) -> MayRunScript<'static> {
    MayRunScript::of(cx)
}

/// The event target, as the steps of a member of EventTarget hold it.
#[inline(always)]
pub(crate) fn event_target(cx: impl OnMainThread, this: &EventTargetCell) -> EventTargetRef {
    EventTargetRef::from_cell(this, &MainThread::of(cx))
}

/// The wrapper of the Bindings::Wrappable whose cell starts at `wrappable` in the main world, or none while it has
/// none.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
#[inline(always)]
pub unsafe fn wrappable_main_world_wrapper(wrappable: NonNull<c_void>) -> Option<NonNull<c_void>> {
    // SAFETY: Every wrappable starts with a WrappablePrefix, which Node.h asserts, and it is live.
    unsafe { prefix_of::<WrappablePrefix, _>(wrappable.as_ptr()).main_world_wrapper() }
}

/// Makes the Bindings::Wrappable whose cell starts at `wrappable` remember `wrapper` as its wrapper in the main world,
/// weakly, or forget the wrapper it has there.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable, `wrapper` the start of a live cell, and the
/// call made on the thread that owns their heap.
#[inline]
pub unsafe fn set_wrappable_main_world_wrapper(wrappable: NonNull<c_void>, wrapper: Option<NonNull<c_void>>) {
    // SAFETY: As in wrappable_main_world_wrapper(), and guaranteed by the caller.
    unsafe { prefix_of::<WrappablePrefix, _>(wrappable.as_ptr()).set_main_world_wrapper(wrapper) }
}

/// Whether the Bindings::Wrappable whose cell starts at `wrappable` keeps its wrapper in the main world alive.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable.
#[inline(always)]
pub unsafe fn wrappable_main_world_wrapper_is_preserved(wrappable: NonNull<c_void>) -> bool {
    // SAFETY: As in wrappable_main_world_wrapper().
    unsafe {
        prefix_of::<WrappablePrefix, _>(wrappable.as_ptr())
            .has_preservation_flag(crate::dom::event_target::WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED)
    }
}

/// Makes the Bindings::Wrappable whose cell starts at `wrappable` keep its wrapper in the main world alive,
/// which its visit_edges() visits from now on.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::Wrappable that has a wrapper in the main
/// world, and the call made on the thread that owns its heap.
#[inline]
pub unsafe fn preserve_wrappable_main_world_wrapper(wrappable: NonNull<c_void>) {
    // SAFETY: As in wrappable_main_world_wrapper(), and guaranteed by the caller.
    unsafe {
        prefix_of::<WrappablePrefix, _>(wrappable.as_ptr())
            .set_preservation_flag(crate::dom::event_target::WRAPPABLE_MAIN_WORLD_WRAPPER_IS_PRESERVED);
    }
}

/// The node, as the steps of a member of an interface it implements hold it.
#[inline(always)]
pub(crate) fn node(cx: impl OnMainThread, node: &NodeCell) -> NodeRef {
    NodeRef::from_cell(node, &MainThread::of(cx))
}

/// The main thread token of a call of the bindings, and the node, as the steps of a member of an interface it
/// implements hold it.
#[inline(always)]
pub(crate) fn may_run_script_and_node(cx: impl OnMainThread, cell: &NodeCell) -> (MayRunScript<'static>, NodeRef) {
    (may_run_script(cx), node(cx, cell))
}

/// As [`may_run_script_and_node`], for a call that neither runs script nor updates style or layout.
#[inline(always)]
pub(crate) fn main_thread_and_node(cx: impl OnMainThread, cell: &NodeCell) -> (MainThread<'static>, NodeRef) {
    (MainThread::of(cx), node(cx, cell))
}

/// https://dom.spec.whatwg.org/#dom-node-nodetype
#[inline(always)]
pub fn node_type(cx: impl OnMainThread, this: &NodeCell) -> u16 {
    let this = node(cx, this);
    // The nodeType getter steps are to return the first matching statement, switching on the interface this
    // implements:
    // NB: The core keeps the node's type as the value these steps return.
    this.node_type().value()
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
#[inline(always)]
pub fn is_connected(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let this = node(cx, this);
    // The isConnected getter steps are to return true, if this is connected; otherwise false.
    this.is_connected()
}

/// Whether the node document of the node is the active document of its navigable.
/// https://html.spec.whatwg.org/multipage/document-sequences.html#active-document
pub fn is_in_an_active_document(cx: impl OnMainThread, this: &NodeCell) -> bool {
    is_active(node(cx, this).document())
}

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
#[inline(always)]
pub fn owner_document(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The ownerDocument getter steps are to return null, if this is a document; otherwise this’s node document.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return None;
    }
    Some(node.document())
}

/// https://dom.spec.whatwg.org/#dom-node-getrootnode
#[inline(always)]
pub fn get_root_node(cx: impl OnMainThread, this: &NodeCell, composed: bool) -> NodeRef {
    let node = node(cx, this);
    // The getRootNode(options) method steps are to return this’s shadow-including root if options["composed"] is
    // true; otherwise this’s root.

    match composed {
        true => shadow_including_root(node),
        false => node.root(),
    }
}

/// https://w3c.github.io/pointerlock/#dom-documentorshadowroot-pointerlockelement
pub fn pointer_lock_element(cx: impl OnMainThread, this: &NodeCell, pointer_lock_target: &NodeCell) -> Option<NodeRef> {
    let (this_node, target) = (node(cx, this), node(cx, pointer_lock_target));
    // While the pointer is locked, returns the result of retargeting the element, which is the target for mouse events,
    // against this element if the result and this element are in the same tree, otherwise returns null.
    let candidate = retarget_node(target, this_node);
    (candidate.root() == this_node.root()).then_some(candidate)
}

/// https://dom.spec.whatwg.org/#concept-node-document
#[inline(always)]
pub fn node_document(cx: impl OnMainThread, this: &NodeCell) -> NodeRef {
    let node = node(cx, this);
    node.document()
}

/// The parent of the node in the flat tree. https://drafts.csswg.org/css-shadow-1/#flat-tree
pub fn flat_tree_parent(cx: impl OnMainThread, this: &NodeCell) -> Option<NonNull<NodeCell>> {
    super::queries::flat_tree_parent(node(cx, this)).map(|parent| NonNull::from(parent.cell()))
}

/// Whether `this` is a shadow-including inclusive ancestor of `other`.
/// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-ancestor
#[inline(always)]
pub fn is_shadow_including_inclusive_ancestor_of(cx: impl OnMainThread, this: &NodeCell, other: &NodeCell) -> bool {
    let (this, other) = (node(cx, this), node(cx, other));
    is_shadow_including_inclusive_descendant_of(other, this)
}

/// The first shadow-including descendant of the node, in shadow-including tree order, for which the predicate, which
/// must not change the tree, holds.
/// https://dom.spec.whatwg.org/#concept-shadow-including-descendant
pub fn find_shadow_including_descendant(
    cx: impl OnMainThread,
    this: &NodeCell,
    mut predicate: impl FnMut(NodeRef) -> bool,
) -> Option<NodeRef> {
    shadow_including_inclusive_descendants(node(cx, this))
        .skip(1)
        .find(|descendant| predicate(*descendant))
}

/// The behavior of the direct getter of a tree link of the node, which the engine calls only when it does not follow
/// the link itself, see direct_getters::NODE_PARENT_NODE and the other tree links.
#[inline(always)]
pub fn tree_link(cx: impl OnMainThread, this: &NodeCell, link: TreeLink) -> Option<NodeRef> {
    let node = node(cx, this);

    match link {
        // https://dom.spec.whatwg.org/#dom-node-parentnode
        // The parentNode getter steps are to return this’s parent.
        TreeLink::Parent => node.parent(),
        // https://dom.spec.whatwg.org/#dom-node-firstchild
        // The firstChild getter steps are to return this’s first child.
        TreeLink::FirstChild => node.first_child(),
        // https://dom.spec.whatwg.org/#dom-node-lastchild
        // The lastChild getter steps are to return this’s last child.
        TreeLink::LastChild => node.last_child(),
        // https://dom.spec.whatwg.org/#dom-node-previoussibling
        // The previousSibling getter steps are to return this’s previous sibling.
        TreeLink::PreviousSibling => node.previous_sibling(),
        // https://dom.spec.whatwg.org/#dom-node-nextsibling
        // The nextSibling getter steps are to return this’s next sibling.
        TreeLink::NextSibling => node.next_sibling(),
    }
}

/// A tree link of a node that an attribute of Node returns.
#[derive(Clone, Copy)]
pub enum TreeLink {
    Parent,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
}

/// https://dom.spec.whatwg.org/#dom-node-parentelement
#[inline(always)]
pub fn parent_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The parentElement getter steps are to return this’s parent element.
    node.parent().filter(|parent| parent.is_element())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-documentorshadowroot-activeelement
pub fn active_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    crate::html::focus::active_element(node(cx, this))
}

/// https://dom.spec.whatwg.org/#dom-node-haschildnodes
#[inline(always)]
pub fn has_child_nodes(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let node = node(cx, this);
    // The hasChildNodes() method steps are to return true if this has children; otherwise false.
    node.first_child().is_some()
}

/// https://dom.spec.whatwg.org/#dom-node-isequalnode
#[inline(always)]
pub fn is_equal_node(cx: impl OnMainThread, this: &NodeCell, other_node: Option<&NodeCell>) -> bool {
    let mut main_thread = may_run_script(cx);
    // The isEqualNode(otherNode) method steps are to return true if otherNode is non-null and this equals otherNode;
    // otherwise false.
    let Some(other_node) = other_node else {
        return false;
    };
    let [this, other_node] = [this, other_node].map(|cell| node(cx, cell));
    equals(&mut main_thread, this, other_node)
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
#[inline(always)]
pub fn compare_document_position(cx: impl OnMainThread, this: &NodeCell, other: &NodeCell) -> u16 {
    let [this, other] = [this, other].map(|cell| node(cx, cell));
    node_compare_document_position(this, other)
}

/// https://dom.spec.whatwg.org/#dom-node-contains
#[inline(always)]
pub fn contains(cx: impl OnMainThread, this: &NodeCell, other: Option<&NodeCell>) -> bool {
    // The contains(cx, other) method steps are to return true if other is an inclusive descendant of this; otherwise false
    // (including when other is null).
    let Some(other) = other else {
        return false;
    };
    let [this, other] = [this, other].map(|cell| node(cx, cell));
    core::iter::successors(Some(other), |node| node.parent()).any(|ancestor| ancestor == this)
}

/// https://dom.spec.whatwg.org/#dom-slotable-assignedslot
pub fn assigned_slot(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    // The assignedSlot getter steps are to return the result of find a slot given this and true.
    find_a_slot(node(cx, this), true)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-movebefore
pub fn move_before(cx: impl OnMainThread, this: &NodeCell, node: &NodeCell, child: Option<&NodeCell>) -> MoveValidity {
    let reference = |cell| self::node(cx, cell);
    let (this, node) = (reference(this), reference(node));

    // 1. Let referenceChild be child.
    let mut reference_child = child.map(reference);

    // 2. If referenceChild is node, then set referenceChild to node’s next sibling.
    if reference_child == Some(node) {
        reference_child = node.next_sibling();
    }

    // 3. Move node into this before referenceChild.
    with_rooted_nodes(&mut may_run_script(cx), |main_thread, elements| {
        move_node(main_thread, node, this, reference_child, elements)
    })
}

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
#[inline(always)]
pub fn first_element_child(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The firstElementChild getter steps are to return the first child that is an element; otherwise null.
    node.children().find(|child| child.is_element())
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
#[inline(always)]
pub fn last_element_child(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The lastElementChild getter steps are to return the last child that is an element; otherwise null.
    core::iter::successors(node.last_child(), |child| child.previous_sibling()).find(|child| child.is_element())
}

/// https://dom.spec.whatwg.org/#dom-parentnode-childelementcount
#[inline(always)]
pub fn child_element_count(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let node = node(cx, this);
    // The childElementCount getter steps are to return the number of children of this that are elements.
    let count = node.children().filter(|child| child.is_element()).count();
    // NB: The bindings return the count as an unsigned long, as the C++ ones did.
    count as u32
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-previouselementsibling
#[inline(always)]
pub fn previous_element_sibling(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The previousElementSibling getter steps are to return the first preceding sibling that is an element; otherwise
    // null.
    node.previous_element_sibling()
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-nextelementsibling
#[inline(always)]
pub fn next_element_sibling(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The nextElementSibling getter steps are to return the first following sibling that is an element; otherwise
    // null.
    node.next_element_sibling()
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
#[inline(always)]
pub fn whole_text(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, node) = main_thread_and_node(cx, this);
    text_whole_text(&main_thread, node)
}

pub fn encoding_parse_url(
    cx: impl OnMainThread,
    this: &NodeCell,
    url: ak::Utf16StringUnits<'_>,
) -> Option<liburl_rust::Url> {
    node(cx, this).document_object().encoding_parse_url(url)
}

pub fn encoding_parse_and_serialize_url(
    cx: impl OnMainThread,
    this: &NodeCell,
    url: ak::Utf16StringUnits<'_>,
) -> Option<ak::Utf16String> {
    node(cx, this).document_object().encoding_parse_and_serialize_url(url)
}

/// https://wicg.github.io/scroll-to-text-fragment/#document-policy-integration
pub fn force_load_at_top(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let main_thread = &mut MayRunScript::of(cx);
    the_end::force_load_at_top(main_thread, node(cx, document))
}

/// Sets the pending text directives of `document` to the result of parsing `fragment_directive`.
pub fn set_pending_text_directives(cx: impl OnMainThread, document: &NodeCell, fragment_directive: &[u8]) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    fragment_scrolling::set_pending_text_directives(&mut main_thread, document, fragment_directive);
}

/// https://wicg.github.io/scroll-to-text-fragment/#check-if-a-text-directive-can-be-scrolled
pub fn check_if_a_text_directive_can_be_scrolled(
    cx: impl OnMainThread,
    document: &NodeCell,
    initiator_origin: Option<&liburl_rust::origin::Origin>,
    user_involvement: Option<html_navigable::UserNavigationInvolvement>,
) -> bool {
    let (_, document) = main_thread_and_node(cx, document);
    fragment_scrolling::check_if_a_text_directive_can_be_scrolled(document, initiator_origin, user_involvement)
}

/// See [`crate::html::text_directive::generate_text_fragment_url`].
pub fn generate_text_fragment_url(
    cx: impl OnMainThread,
    document: &NodeCell,
    range: &RangeCell,
    url: Url,
) -> Option<Url> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    crate::html::text_directive::generate_text_fragment_url(&mut main_thread, document, range, url)
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#try-to-scroll-to-the-fragment
pub fn try_to_scroll_to_the_fragment(cx: impl OnMainThread, document: &NodeCell, allow_text_directive_scroll: bool) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    fragment_scrolling::try_to_scroll_to_the_fragment(&mut main_thread, document, allow_text_directive_scroll);
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#scroll-to-the-fragment-identifier
pub fn scroll_to_the_fragment(cx: impl OnMainThread, document: &NodeCell, allow_text_directive_scroll: bool) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    fragment_scrolling::scroll_to_the_fragment(&mut main_thread, document, allow_text_directive_scroll);
}

pub fn has_text_fragment_ranges(cx: impl OnMainThread, document: &NodeCell) -> bool {
    fragment_scrolling::has_text_fragment_ranges(node(cx, document))
}

/// https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
pub fn clear_pending_text_directives(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    fragment_scrolling::clear_pending_text_directives(&mut main_thread, document);
}

/// https://wicg.github.io/scroll-to-text-fragment/#indicating-the-text-match
pub fn dismiss_text_fragment_indication(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    fragment_scrolling::dismiss_text_fragment_indication(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
pub fn base_element_href(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, element) = main_thread_and_node(cx, this);

    // 1. Let document be this's node document.
    let document = element.document_object();

    // 2. Let url be the value of this's href content attribute, if present, or the empty string otherwise.
    const HREF: ReflectedAttribute = ReflectedAttribute::new("href");
    let url = get_the_content_attribute(&mut main_thread, element, HREF)
        .map_or_else(ak::Utf16String::default, |index| attribute_value_at(element, index));

    // 3. Let urlRecord be the result of parsing url with document's fallback base URL, and document's character
    //    encoding. (Thus, the base element isn't affected by other base elements or itself.)
    let base_url = document.fallback_base_url();
    let encoding = document.encoding_or_default();
    let url_record = crate::domurl::parse(url.as_units(), Some(base_url.as_url_ref()), Some(encoding));

    // 4. If urlRecord is failure, return url.
    let Some(url_record) = url_record else {
        return url;
    };

    // 5. Return the serialization of urlRecord.
    ak::Utf16String::from_ascii(url_record.serialize(liburl_rust::url::ExcludeFragment::No).as_bytes())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-legend-form
#[inline(always)]
pub fn legend_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let legend = node(cx, this);
    let form = legend::form(legend)?;
    Some(form)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-willvalidate
pub fn constraint_validation_will_validate(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, this);
    // The willValidate attribute's getter must return true, if this element is a candidate for constraint validation,
    // and false otherwise (i.e., false if any conditions are barring it from constraint validation).
    constraint_validation::is_candidate_for_constraint_validation(&main_thread, element)
}

/// Which of the VALIDITY_* bits of html/constraint_validation.rs in `wanted` the element is suffering from, for its
/// ValidityState.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#validitystate
pub fn constraint_validation_validity_flags(cx: impl OnMainThread, this: &NodeCell, wanted: u16) -> u16 {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    constraint_validation::validity_flags(&mut main_thread, element, wanted)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validationmessage
pub fn constraint_validation_validation_message(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    constraint_validation::validation_message(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-checkvalidity
pub fn constraint_validation_check_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The checkValidity() method, when invoked, must run the check validity steps on this element.
    constraint_validation::check_validity_steps(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-reportvalidity
pub fn constraint_validation_report_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The reportValidity() method, when invoked, must run the report validity steps on this element.
    constraint_validation::report_validity_steps(&mut main_thread, element)
}

pub fn html_all_collection_has_name(cx: impl OnMainThread, collection: &Collection, name: &ak::Utf16String) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut main_thread = MainThread::of(cx);
    for index in 0..collection::length(&mut main_thread, collection) {
        let element = collection::item(&mut main_thread, collection, index).expect("the index is less than the length");
        if all_collection::matches_name(&main_thread, element, name.as_units()) {
            return true;
        }
    }
    false
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:supported-property-names
pub fn html_all_collection_supported_property_names(
    cx: impl OnMainThread,
    collection: &Collection,
) -> Vec<Utf16FlyString> {
    let mut main_thread = MainThread::of(cx);
    all_collection::supported_property_names(&mut main_thread, collection)
}

/// https://dom.spec.whatwg.org/#valid-doctype-name
fn is_valid_doctype_name(name: ak::Utf16StringUnits<'_>) -> bool {
    // A string is a valid doctype name if it does not contain ASCII whitespace, U+0000 NULL, or U+003E (>).
    let is_invalid = |unit: u16| matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20 | 0x00 | 0x3E);
    match name {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
            !units.iter().any(|&unit| is_invalid(u16::from(unit)))
        }
        ak::Utf16StringUnits::Utf16(units) => !units.iter().any(|&unit| is_invalid(unit)),
    }
}

/// A new document of the class `class_id`, whose URL is `url`, with the page and the relevant global object of
/// `associated_document`.
pub fn create_document(
    cx: impl OnMainThread,
    associated_document: &NodeCell,
    class_id: NodeClassId,
    url: &Url,
) -> NodeRef {
    let (mut main_thread, associated_document) = main_thread_and_node(cx, associated_document);
    document_steps::create_document(&mut main_thread, associated_document, class_id, url)
}

/// Makes the type of the document "html", https://dom.spec.whatwg.org/#concept-document-type
pub fn make_html_document(cx: impl OnMainThread, document: &NodeCell) {
    node(cx, document).document_core().add_flags(DOCUMENT_IS_HTML_DOCUMENT);
}

/// Removes the children of the node without queuing mutation records.
pub fn remove_all_children(cx: impl OnMainThread, node: &NodeCell) {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    super::remove::remove_all_children(&mut main_thread, node, true);
}

pub fn set_document_ready_for_post_load_tasks(cx: impl OnMainThread, document: &NodeCell) {
    document_steps::set_ready_for_post_load_tasks(node(cx, document), true);
}

/// https://dom.spec.whatwg.org/#dom-domimplementation-createdocumenttype
///
/// `document` is the associated document of this. Answers none where it throws an "InvalidCharacterError" DOMException.
#[inline(always)]
pub fn create_document_type(
    cx: impl OnMainThread,
    document: &NodeCell,
    name: &ak::Utf16String,
    public_id: ak::Utf16String,
    system_id: ak::Utf16String,
) -> Option<NodeRef> {
    // 1. If name is not a valid doctype name, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_doctype_name(name.as_units()) {
        return None;
    }

    // 2. Return the result of creating a doctype given the associated document of this, name, publicId, and systemId.
    // NB: A doctype keeps its name as an interned string.
    let name = fly_string_of(BorrowedString::of(name));
    let (mut main_thread, document_ref) = main_thread_and_node(cx, document);
    let doctype = node_objects_create_document_type(&mut main_thread, document_ref, name, public_id, system_id);
    Some(doctype)
}

/// Whether the element is a form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
#[inline(always)]
pub fn is_form_associated_custom_element(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (_, element) = main_thread_and_node(cx, this);
    form_owner::is_form_associated_custom_element(element)
}

/// The validation message of the form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-message
pub fn face_validation_message(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (_, element) = main_thread_and_node(cx, this);
    constraint_validation::face_validation_message(element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#custom-validity-error-message
pub fn set_custom_validity_error_message(cx: impl OnMainThread, this: &NodeCell, message: ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    constraint_validation::set_custom_validity_error_message(&mut main_thread, element, message);
}

pub fn invalidate_style_after_validity_change(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    invalidate_after_validity_change(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-setcustomvalidity
pub fn constraint_validation_set_custom_validity(cx: impl OnMainThread, this: &NodeCell, error: &ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    constraint_validation::set_custom_validity(&mut main_thread, element, &error.to_utf16());
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub fn input_value_as_number(cx: impl OnMainThread, this: &NodeCell) -> f64 {
    let (_main_thread, input) = main_thread_and_node(cx, this);
    input::value_as_number(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
pub fn input_set_value_as_number(cx: impl OnMainThread, this: &NodeCell, value: f64) -> Result<(), InputException> {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    input::set_value_as_number(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// The time value of the Date object, or none for null.
pub fn input_value_as_date(cx: impl OnMainThread, this: &NodeCell) -> Option<f64> {
    let (_main_thread, input) = main_thread_and_node(cx, this);
    input::value_as_date(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// `value` is the time value of the Date object, or none for null.
pub fn input_set_value_as_date(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<f64>,
) -> Result<(), InputException> {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    input::set_value_as_date(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepdown
pub fn input_step_up_or_down(
    cx: impl OnMainThread,
    this: &NodeCell,
    is_down: bool,
    n: i32,
) -> Result<(), InputException> {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    input::step_up_or_down(&mut main_thread, input, is_down, n, false).map(|_| ())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-list
pub fn input_list(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let (main_thread, input) = main_thread_and_node(cx, this);
    // The list IDL attribute must return the current suggestions source element, if any, or null otherwise.
    let data_list = input_shadow_tree::suggestions_source_element(&main_thread, input)?;
    Some(data_list)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-type
pub fn input_type(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16FlyString {
    let (_, input) = main_thread_and_node(cx, this);
    // The type IDL attribute must reflect the respective content attribute of the same name, limited to only known
    // values.
    input_state::type_keyword(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
pub fn input_checked(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (_, input) = main_thread_and_node(cx, this);
    // The checked IDL attribute allows scripts to manipulate the checkedness of an input element. On getting, it must
    // return the current checkedness of the element; and on setting, it must set the element's checkedness to the new
    // value and set the element's dirty checkedness flag to true.
    radio_button_group::is_checked(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
pub fn input_set_checked(cx: impl OnMainThread, this: &NodeCell, checked: bool) {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    radio_button_group::set_checkedness(&mut main_thread, input, checked);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
pub fn input_indeterminate(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (_, input) = main_thread_and_node(cx, this);
    // The indeterminate getter steps are to return this's indeterminateness.
    radio_button_group::is_indeterminate(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
pub fn input_set_indeterminate(cx: impl OnMainThread, this: &NodeCell, indeterminate: bool) {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    // The indeterminate setter steps are to set this's indeterminateness to the given value.
    radio_button_group::set_indeterminateness(&mut main_thread, input, indeterminate);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-type
pub fn input_set_type(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    // The type IDL attribute must reflect the respective content attribute of the same name, limited to only known
    // values.
    let local_name = ak::fly_string!("type");
    set_an_attribute_value(
        &mut main_thread,
        input,
        BorrowedString::of(&local_name),
        value,
        None,
        None,
    );
}

/// The FileList that the files attribute of the input element `this` returns, which the element keeps alive.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub fn input_files(cx: impl OnMainThread, this: &NodeCell) -> Option<InterfaceObjectRef> {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    file_input::files(&mut main_thread, input)
}

/// Sets the files attribute of the input element `this` to `files`, a FileList, if any.
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-files
pub fn input_set_files(cx: impl OnMainThread, this: &NodeCell, files: Option<InterfaceObjectRef>) {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    file_input::set_files(&mut main_thread, input, files);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
pub fn input_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    image_button::width(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub fn input_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    image_button::height(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub fn input_set_dimension(cx: impl OnMainThread, this: &NodeCell, is_height: bool, value: u32) {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    // On setting, they must act as if they reflected the respective content attributes of the same name.
    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
    let value = if value > 2147483647 { 0 } else { value };
    let local_name = if is_height {
        const { BorrowedString::constant("height") }
    } else {
        const { BorrowedString::constant("width") }
    };
    let value = ak::Utf16String::from_utf8(&value.to_string());
    set_an_attribute_value(&mut main_thread, input, local_name, value, None, None);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub fn input_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    input_state::value(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub fn input_set_value(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) -> Result<(), InputException> {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    input_state::set_value_binding(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
pub fn text_control_select(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::select(&mut main_thread, text_control);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub fn text_control_selection_start(cx: impl OnMainThread, this: &NodeCell) -> Option<u32> {
    let (_main_thread, text_control) = main_thread_and_node(cx, this);
    text_control::selection_start_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
pub fn text_control_set_selection_start(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<u32>,
) -> Result<(), InputException> {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::set_selection_start_binding(&mut main_thread, text_control, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub fn text_control_selection_end(cx: impl OnMainThread, this: &NodeCell) -> Option<u32> {
    let (_main_thread, text_control) = main_thread_and_node(cx, this);
    text_control::selection_end_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
pub fn text_control_set_selection_end(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<u32>,
) -> Result<(), InputException> {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::set_selection_end_binding(&mut main_thread, text_control, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub fn text_control_selection_direction(cx: impl OnMainThread, this: &NodeCell) -> Option<&'static str> {
    let (_main_thread, text_control) = main_thread_and_node(cx, this);
    text_control::selection_direction_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
pub fn text_control_set_selection_direction(
    cx: impl OnMainThread,
    this: &NodeCell,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::set_selection_direction_binding(&mut main_thread, text_control, direction)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
/// `range` holds the second, third and fourth arguments, where the method has more than one.
pub fn text_control_set_range_text(
    cx: impl OnMainThread,
    this: &NodeCell,
    replacement: &ak::Utf16String,
    range: Option<(u32, u32, SelectionMode)>,
) -> Result<(), InputException> {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::set_range_text_binding(&mut main_thread, text_control, replacement, range)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
pub fn text_control_set_selection_range(
    cx: impl OnMainThread,
    this: &NodeCell,
    start: u32,
    end: u32,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    let (mut main_thread, text_control) = may_run_script_and_node(cx, this);
    text_control::set_selection_range(&mut main_thread, text_control, Some(start), Some(end), direction)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub fn text_area_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (_main_thread, text_area) = main_thread_and_node(cx, this);
    html_text_area_element::api_value(text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub fn text_area_set_value(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, text_area) = may_run_script_and_node(cx, this);
    html_text_area_element::set_value(&mut main_thread, text_area, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub fn text_area_default_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, text_area) = main_thread_and_node(cx, this);
    html_text_area_element::default_value(&main_thread, text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub fn text_area_set_default_value(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, text_area) = may_run_script_and_node(cx, this);
    let value = BorrowedString::of(value);
    // SAFETY: The list lives on the stack of rooted node lists for the call.
    unsafe {
        with_rooted_node_list(|list| {
            html_text_area_element::set_default_value(&mut main_thread, text_area, value, list);
        });
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
pub fn text_area_text_length(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (_main_thread, text_area) = main_thread_and_node(cx, this);
    html_text_area_element::text_length(text_area)
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-n-noscript
pub fn is_scripting_disabled(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    hooks::scripting_is_disabled(&mut main_thread, node)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fae-form
#[inline(always)]
pub fn form_associated_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let element = node(cx, this);
    // Listed form-associated elements except for form-associated custom elements have a form IDL attribute, which, on
    // getting, must return the element's form owner, or null if there isn't one.
    let form = form_owner::form_owner(element)?;
    Some(form)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub fn form_associated_element_form_action(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    form::form_action(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub fn set_form_associated_element_form_action(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    form::set_form_action(&mut main_thread, element, value);
}

/// The result of running get the attr-associated element of the reflected target `target` of the element `this`, which
/// an IDL attribute of type Element? that reflects `attribute` returns.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-element
#[inline(always)]
pub fn attr_associated_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
) -> Option<NodeRef> {
    let (main_thread, element) = main_thread_and_node(cx, this);
    let associated = attr_associated::get_the_attr_associated_element(&main_thread, element, target, attribute)?;
    Some(associated)
}

/// Hands `append` each of the attr-associated elements of the reflected target `target` of the element `this` for
/// `attribute`, and returns whether they are not null.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-elements
pub fn attr_associated_elements(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    mut append: impl FnMut(NodeRef),
) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, this);
    attr_associated::get_the_attr_associated_elements(&main_thread, element, target, attribute, |attr_element| {
        append(attr_element);
    })
}

/// The setter steps of an IDL attribute of type Element? of the reflected target `target` of the element `this` that
/// reflects `attribute`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn set_attr_associated_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
    value: Option<&NodeCell>,
) {
    let mut main_thread = may_run_script(cx);
    let (element, value) = (node(cx, this), value.map(|value| node(cx, value)));
    attr_associated::set_the_attr_associated_element(&mut main_thread, element, target, attribute, value);
}

/// The setter steps of an IDL attribute of type FrozenArray<Element>? of the reflected target `target` of the element
/// `this` that reflects `attribute`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub fn set_attr_associated_elements(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    value: Option<&mut dyn Iterator<Item = &NodeCell>>,
) {
    let mut main_thread = may_run_script(cx);
    let element = node(cx, this);
    let mut value = value.map(|value| value.map(|value| node(cx, value)));
    attr_associated::set_the_attr_associated_elements(
        &mut main_thread,
        element,
        target,
        attribute,
        value.as_mut().map(|value| value as &mut dyn Iterator<Item = NodeRef>),
    );
}

/// The entry of the internal content attribute map of the element `this` for `attribute`, if it exists.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
pub fn internal_content_attribute(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: ReflectedAttribute,
) -> Option<ak::Utf16String> {
    attr_associated::internal_content_attribute(node(cx, this), attribute.raw())
}

/// Sets the entry of the internal content attribute map of the element `this` for `attribute` to `value`, or removes it.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
pub fn set_internal_content_attribute(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: ReflectedAttribute,
    value: Option<ak::Utf16String>,
) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // SAFETY: A ReflectedAttribute is the raw word of an interned name.
    let name = unsafe { ak::Utf16FlyString::from_raw_borrowed(attribute.raw()) };
    attr_associated::set_internal_content_attribute(&mut main_thread, element, name, value);
}

/// What accessibility_report() reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessibilityReport {
    /// The accessibility tree of a document, as JSON.
    Tree,
    /// The position where each character of a node starts.
    CharacterOffsets,
    /// The data that the platform accessibility bridges consume of a node and its subtree.
    NodeData,
    /// Where the names and descriptions that a document keeps differ from computing them again.
    KeptTextMismatches,
    /// Where the node data that a document keeps differs from computing it again.
    KeptRecordMismatches,
    /// Where the text geometry that a document keeps differs from computing it again.
    KeptGeometryMismatches,
    /// Where a tree that takes only the changes to that of a document differs from it.
    ChangeTrackingMismatches,
    /// The size of the change that the last report of ChangeTrackingMismatches applied.
    LastChangeSize,
}

/// Gives `element` the focus of an assistive technology.
pub fn set_accessibility_focus_target(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    set_focus_target(&mut main_thread, element.document(), Some(element));
}

/// What a test asks of the accessibility tree of `this`, a document or a node of one.
pub fn accessibility_report(cx: impl OnMainThread, this: &NodeCell, report: AccessibilityReport) -> ak::Utf16String {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    let main_thread = &mut main_thread;
    let report = match report {
        AccessibilityReport::Tree => return accessibility_testing::dump_tree(main_thread, node),
        AccessibilityReport::CharacterOffsets => accessibility_testing::character_offsets(main_thread, node),
        AccessibilityReport::NodeData => accessibility_testing::dump_node_data(main_thread, node),
        AccessibilityReport::KeptTextMismatches => accessibility_testing::kept_text_mismatches(main_thread, node),
        AccessibilityReport::KeptRecordMismatches => accessibility_testing::kept_record_mismatches(main_thread, node),
        AccessibilityReport::KeptGeometryMismatches => {
            accessibility_testing::kept_geometry_mismatches(main_thread, node)
        }
        AccessibilityReport::ChangeTrackingMismatches => {
            accessibility_testing::change_tracking_mismatches(main_thread, node)
        }
        AccessibilityReport::LastChangeSize => accessibility_testing::last_change_size(node),
    };
    ak::Utf16String::from_utf8(&report)
}

/// The name of the role of the element `this`, if it has one.
/// https://w3c.github.io/core-aam/#roleMappingComputedRole
pub fn computed_role(cx: impl OnMainThread, this: &NodeCell) -> Option<&'static str> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    aria_role::role_or_default(&mut main_thread, element).map(aria_role::role_name)
}

/// The accessible name of `this`.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name
pub fn accessible_name(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    accessible_name::accessible_name(&mut main_thread, node).0
}

/// The aria-level of the element `this` or its default semantics for it, as it serializes: its integer value, or the
/// empty string when it has none.
pub fn computed_aria_level(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    aria_attributes::aria_level(&main_thread, element).map_or_else(ak::Utf16String::default, |level| {
        ak::Utf16String::from_ascii(level.to_string().as_bytes())
    })
}

pub use crate::html::button::ButtonMember;

/// The value of the member `member` of `this`, a button element.
#[inline(always)]
pub fn button_member(cx: impl OnMainThread, this: &NodeCell, member: ButtonMember) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    button::member(&main_thread, element, member)
}

/// Sets the member `member` of `this`, a button element, to `value`.
#[inline(always)]
pub fn set_button_member(cx: impl OnMainThread, this: &NodeCell, member: ButtonMember, value: ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    button::set_member(&mut main_thread, element, member, value);
}

/// The closedBy IDL attribute of `this`, a dialog element.
#[inline(always)]
pub fn dialog_element_closed_by(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    dialog::closed_by(&main_thread, element)
}

/// Sets the closedBy IDL attribute of `this`, a dialog element, to `value`.
#[inline(always)]
pub fn set_dialog_element_closed_by(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    dialog::set_closed_by(&mut main_thread, element, value);
}

/// The returnValue IDL attribute of `this`, a dialog element.
#[inline(always)]
pub fn dialog_element_return_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let element = node(cx, this);
    dialog::return_value(element)
}

/// Sets the returnValue IDL attribute of `this`, a dialog element, to `value`.
#[inline(always)]
pub fn set_dialog_element_return_value(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let element = node(cx, this);
    dialog::set_return_value(element, value);
}

/// Runs the show() method steps for `this`, a dialog element.
#[inline(always)]
pub fn dialog_element_show(cx: impl OnMainThread, this: &NodeCell) -> Result<(), DialogException> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    dialog::show(&mut main_thread, element)
}

/// Runs the showModal() method steps for `this`, a dialog element.
#[inline(always)]
pub fn dialog_element_show_modal(cx: impl OnMainThread, this: &NodeCell) -> Result<(), DialogException> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    dialog::show_modal(&mut main_thread, element)
}

/// Runs the close() method steps for `this`, a dialog element, with `return_value`.
#[inline(always)]
pub fn dialog_element_close(cx: impl OnMainThread, this: &NodeCell, return_value: Option<ak::Utf16String>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    dialog::close(&mut main_thread, element, return_value);
}

/// Runs the requestClose() method steps for `this`, a dialog element, with `return_value`.
#[inline(always)]
pub fn dialog_element_request_close(cx: impl OnMainThread, this: &NodeCell, return_value: Option<ak::Utf16String>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    dialog::request_close(&mut main_thread, element, return_value);
}

/// The member `member` of `this`, an HTML element.
#[inline(always)]
pub fn html_element_boolean_member(cx: impl OnMainThread, this: &NodeCell, member: HTMLElementBooleanMember) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    html_element::boolean_member(&mut main_thread, element, member)
}

/// Sets the member `member` of `this`, an HTML element, to `value`.
#[inline(always)]
pub fn set_html_element_boolean_member(
    cx: impl OnMainThread,
    this: &NodeCell,
    member: HTMLElementBooleanMember,
    value: bool,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_element::set_boolean_member(&mut main_thread, element, member, value);
}

/// The member `member` of `this`, an HTML element.
#[inline(always)]
pub fn html_element_string_member(
    cx: impl OnMainThread,
    this: &NodeCell,
    member: HTMLElementStringMember,
) -> &'static str {
    let (main_thread, element) = main_thread_and_node(cx, this);
    html_element::string_member(&main_thread, element, member)
}

/// Sets the member `member` of `this`, an HTML element, to `value`.
#[inline(always)]
pub fn set_html_element_string_member(
    cx: impl OnMainThread,
    this: &NodeCell,
    member: HTMLElementStringMember,
    value: ak::Utf16String,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_element::set_string_member(&mut main_thread, element, member, value);
}

/// The contentEditable IDL attribute of `this`, an HTML element.
#[inline(always)]
pub fn html_element_content_editable(cx: impl OnMainThread, this: &NodeCell) -> &'static str {
    let element = node(cx, this);
    html_element::content_editable(element)
}

/// Sets the contentEditable IDL attribute of `this`, an HTML element, to `value`.
#[inline(always)]
pub fn set_html_element_content_editable(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: ak::Utf16String,
) -> Result<(), InvalidContentEditableValue> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_element::set_content_editable(&mut main_thread, element, value)
}

/// The isContentEditable IDL attribute of `this`, an HTML element.
#[inline(always)]
pub fn html_element_is_content_editable(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    html_element::is_content_editable(&mut main_thread, element)
}

/// The accessKeyLabel IDL attribute of `this`, an HTML element.
#[inline(always)]
pub fn html_element_access_key_label(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    html_element::access_key_label(&main_thread, element)
}

/// Runs the click() method steps for `this`, an HTML element.
#[inline(always)]
pub fn html_element_click(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_element::click(&mut main_thread, element);
}

/// The dir IDL attribute of `this`, a document.
#[inline(always)]
pub fn document_dir(cx: impl OnMainThread, this: &NodeCell) -> &'static str {
    let (main_thread, document) = main_thread_and_node(cx, this);
    html_element::document_dir(&main_thread, document)
}

/// Sets the dir IDL attribute of `this`, a document, to `value`.
#[inline(always)]
pub fn set_document_dir(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    html_element::set_document_dir(&mut main_thread, document, value);
}

/// The hidden IDL attribute of `this`, an HTML element.
#[inline(always)]
pub fn html_element_hidden(cx: impl OnMainThread, this: &NodeCell) -> Hidden {
    let (main_thread, element) = main_thread_and_node(cx, this);
    html_element::hidden(&main_thread, element)
}

/// Sets the hidden IDL attribute of `this`, an HTML element, to `value`.
#[inline(always)]
pub fn set_html_element_hidden(cx: impl OnMainThread, this: &NodeCell, value: HiddenValue) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_element::set_hidden(&mut main_thread, element, value);
}

/// The popover IDL attribute of `this`, an HTML element.
#[inline(always)]
pub fn html_element_popover(cx: impl OnMainThread, this: &NodeCell) -> Option<&'static str> {
    let (main_thread, element) = main_thread_and_node(cx, this);
    popover::popover(&main_thread, element)
}

/// Sets the popover IDL attribute of `this`, an HTML element, to `value`.
#[inline(always)]
pub fn set_html_element_popover(cx: impl OnMainThread, this: &NodeCell, value: Option<ak::Utf16String>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    popover::set_popover(&mut main_thread, element, value);
}

/// Runs the set the inner text steps for `this`, an HTML element, with `value`, as the innerText setter does.
#[inline(always)]
pub fn html_element_set_inner_text(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    inner_text::set_the_inner_text_steps(&mut main_thread, element, value.as_units());
}

/// Runs the outerText setter steps for `this`, an HTML element, with `value`.
#[inline(always)]
pub fn html_element_set_outer_text(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: &ak::Utf16String,
) -> Result<(), OuterTextException> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    inner_text::set_outer_text(&mut main_thread, element, value.as_units())
}

/// Runs the showPopover() method steps for `this`, an HTML element, with `source` as options["source"].
#[inline(always)]
pub fn html_element_show_popover(
    cx: impl OnMainThread,
    this: &NodeCell,
    source: Option<&NodeCell>,
) -> Result<(), PopoverException> {
    let mut main_thread = may_run_script(cx);
    let (element, source) = (node(cx, this), source.map(|source| node(cx, source)));
    popover::show_popover_method(&mut main_thread, element, source)
}

/// Runs the hidePopover() method steps for `this`, an HTML element.
#[inline(always)]
pub fn html_element_hide_popover(cx: impl OnMainThread, this: &NodeCell) -> Result<(), PopoverException> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    popover::hide_popover_method(&mut main_thread, element)
}

/// Runs the togglePopover() method steps for `this`, an HTML element, with `force` and `source` as the options give
/// them.
#[inline(always)]
pub fn html_element_toggle_popover(
    cx: impl OnMainThread,
    this: &NodeCell,
    force: Option<bool>,
    source: Option<&NodeCell>,
) -> Result<bool, PopoverException> {
    let mut main_thread = may_run_script(cx);
    let (element, source) = (node(cx, this), source.map(|source| node(cx, source)));
    popover::toggle_popover(&mut main_thread, element, force, source)
}

/// The member `member` of `this`, an option element.
#[inline(always)]
pub fn option_member(cx: impl OnMainThread, this: &NodeCell, member: OptionMember) -> ak::Utf16String {
    let (main_thread, option) = main_thread_and_node(cx, this);
    option::member(&main_thread, option, member)
}

/// Sets the member `member` of `this`, an option element, to `value`.
#[inline(always)]
pub fn set_option_member(cx: impl OnMainThread, this: &NodeCell, member: OptionMember, value: ak::Utf16String) {
    let (mut main_thread, option) = may_run_script_and_node(cx, this);
    option::set_member(&mut main_thread, option, member, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
#[inline(always)]
pub fn option_selected(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let option = node(cx, this);
    // The selected getter steps are to return this's selectedness.
    option::selectedness(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
#[inline(always)]
pub fn set_option_selected(cx: impl OnMainThread, this: &NodeCell, selected: bool) {
    let (mut main_thread, option) = may_run_script_and_node(cx, this);
    option::set_selected(&mut main_thread, option, selected);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-index
#[inline(always)]
pub fn option_index(cx: impl OnMainThread, this: &NodeCell) -> i32 {
    let option = node(cx, this);
    // The index IDL attribute must return the element's index.
    option::index(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-form
#[inline(always)]
pub fn option_form(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let option = node(cx, this);
    let form = option::form(option)?;
    Some(form)
}

/// The legacy factory function's step that sets the selectedness of `this`, a new option element, to `selected`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option
pub fn option_set_selectedness(cx: impl OnMainThread, this: &NodeCell, selected: bool) {
    let (mut main_thread, option) = main_thread_and_node(cx, this);
    option::set_selectedness(&mut main_thread, option, selected);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
#[inline(always)]
pub fn select_selected_index(cx: impl OnMainThread, this: &NodeCell) -> i32 {
    let select = node(cx, this);
    select::selected_index(select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
#[inline(always)]
pub fn set_select_selected_index(cx: impl OnMainThread, this: &NodeCell, index: i32) {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    select::set_selected_index(&mut main_thread, select, index);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
#[inline(always)]
pub fn select_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, select) = main_thread_and_node(cx, this);
    select::value(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
#[inline(always)]
pub fn set_select_value(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    select::set_value(&mut main_thread, select, value);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
#[inline(always)]
pub fn autocomplete(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    html_autocomplete::autocomplete(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
#[inline(always)]
pub fn select_type(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, select) = main_thread_and_node(cx, this);
    select::type_(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
#[inline(always)]
pub fn select_size(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, select) = main_thread_and_node(cx, this);
    select::size(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
#[inline(always)]
pub fn set_select_size(cx: impl OnMainThread, this: &NodeCell, size: u32) {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    select::set_size(&mut main_thread, select, size);
}

/// https://dom.spec.whatwg.org/#concept-collection
#[inline(always)]
pub fn collection_root(collection: &Collection) -> &NodeCell {
    // SAFETY: The collection keeps its root alive.
    unsafe { &*core::ptr::from_ref(collection.root().cell()) }
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
/// https://dom.spec.whatwg.org/#dom-nodelist-length
#[inline(always)]
pub fn collection_length(cx: impl OnMainThread, collection: &Collection) -> u32 {
    let mut main_thread = MainThread::of(cx);
    collection::length(&mut main_thread, collection)
}

/// The first of the indices at which the collection has the node, if there is one.
pub fn collection_index_of(
    cx: impl OnMainThread,
    collection: &Collection,
    node: &NodeCell,
    indices: Range<u32>,
) -> Option<u32> {
    let mut main_thread = MainThread::of(cx);
    let node = NodeRef::from_cell(node, &main_thread);
    collection::index_of(&mut main_thread, collection, node, indices)
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
/// https://dom.spec.whatwg.org/#dom-nodelist-item
#[inline(always)]
pub fn collection_item(cx: impl OnMainThread, collection: &Collection, index: u32) -> Option<NodeRef> {
    // NB: A collection never represents as many nodes as its length then tells it does not know.
    if index == COLLECTION_LENGTH_UNKNOWN {
        return None;
    }
    let mut main_thread = MainThread::of(cx);
    let node = collection::item(&mut main_thread, collection, index)?;
    Some(node)
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
///
/// # Safety
///
/// As for collection_item().
pub unsafe fn collection_named_item<'a>(
    cx: impl OnMainThread,
    collection: &'a Collection,
    key: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let mut main_thread = MainThread::of(cx);
    let node = collection::named_item(&mut main_thread, collection, key)?;
    // SAFETY: The collection keeps the nodes it represents alive for as long as the caller holds the collection.
    Some(unsafe { &*core::ptr::from_ref(node.cell()) })
}

/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
pub fn collection_supported_property_names(cx: impl OnMainThread, collection: &Collection) -> Vec<ak::Utf16FlyString> {
    let mut main_thread = MainThread::of(cx);
    collection::supported_property_names(&mut main_thread, collection)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub fn radio_node_list_value(cx: impl OnMainThread, list: &Collection) -> ak::Utf16String {
    let mut main_thread = MainThread::of(cx);
    radio_node_list::value(&mut main_thread, list)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub fn set_radio_node_list_value(cx: impl OnMainThread, list: &Collection, value: &ak::Utf16String) {
    let mut main_thread = MainThread::of(cx);
    radio_node_list::set_value(&mut main_thread, list, value.as_units());
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
///
/// # Safety
///
/// The node must be an HTML script element.
#[inline(always)]
pub unsafe fn script_element_force_async(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    script::force_async(&mut main_thread, element)
}

/// Sets the force async of the HTML script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
///
/// # Safety
///
/// The node must be an HTML script element.
#[inline(always)]
pub unsafe fn set_script_element_force_async(cx: impl OnMainThread, this: &NodeCell, value: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    script::set_force_async(&mut main_thread, element, value);
}

/// Marks `this` as ready given `script`, null if there is none. Can run script.
/// https://html.spec.whatwg.org/multipage/scripting.html#mark-as-ready
///
/// # Safety
///
/// The node must be a script element, and `script` a live HTML::Script.
pub unsafe fn mark_script_element_as_ready(cx: impl OnMainThread, this: &NodeCell, script: Option<NonNull<c_void>>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    script::mark_as_ready_given_script(&mut main_thread, element, script);
}

/// Sets the script text of `this`, an HTML script element.
/// https://www.w3.org/TR/trusted-types/#htmlscriptelement-script-text
///
/// # Safety
///
/// The node must be an HTML script element.
#[inline(always)]
pub unsafe fn set_script_element_script_text(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    script::set_script_text(&mut main_thread, element, value);
}

/// String replaces all with `value` within `this`.
/// https://dom.spec.whatwg.org/#string-replace-all
#[inline(always)]
pub fn string_replace_all(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, parent) = may_run_script_and_node(cx, this);
    // SAFETY: `cx` proves the call runs on the main thread.
    unsafe {
        with_rooted_node_list(|list| {
            node_interface_string_replace_all(&mut main_thread, parent, BorrowedString::of(value), list);
        });
    }
}

/// Whether the pending parsing-blocking script of `this`, a document, is non-null.
/// https://html.spec.whatwg.org/multipage/scripting.html#pending-parsing-blocking-script
#[inline(always)]
pub fn document_has_pending_parsing_blocking_script(cx: impl OnMainThread, this: &NodeCell) -> bool {
    script::pending_parsing_blocking_script(node(cx, this)).is_some()
}

/// Cancels "the end" of the parser of `this`, a document, as document.open() replaces the parser.
#[inline(always)]
pub fn document_cancel_parser_completion_for_open(_cx: impl OnMainThread, this: &NodeCell) {
    the_end::cancel(this);
    the_end::discard_speculative_preloads(this);
}

pub fn document_abort_pending_navigation_parser_for_open(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    crate::dom::document::abort_pending_navigation_parser_for_open(&mut main_thread, document);
}

/// Lets `this`, a document that says nothing about color schemes, be light or dark.
pub fn document_support_light_and_dark_color_schemes(cx: impl OnMainThread, this: &NodeCell) {
    let (_, document) = main_thread_and_node(cx, this);
    let schemes = vec![ak::fly_string!("light"), ak::fly_string!("dark")];
    crate::css::style::document_style::set_supported_color_schemes(document, Some(schemes), false);
}

/// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
pub fn document_set_ready_for_post_load_tasks(cx: impl OnMainThread, this: &NodeCell, ready: bool) {
    crate::dom::document::set_ready_for_post_load_tasks(node(cx, this), ready);
}

/// Runs `steps` with the active document of each navigable container in the document that this process hosts.
pub fn for_each_content_document(cx: impl OnMainThread, this: &NodeCell, mut steps: impl FnMut(&NodeCell)) {
    for container in node(cx, this).descendants() {
        if let Some(document) = content_navigable(container)
            .and_then(NavigableRef::as_local)
            .and_then(LocalNavigableRef::active_document)
        {
            steps(document.cell());
        }
    }
}

/// Runs `steps` when the document becomes active, inactive, visible or hidden, for as long as the returned value lives.
/// Nothing visits the cells that `steps` captures, so it must only hold weak references to them.
pub fn follow_document(
    cx: impl OnMainThread,
    this: &NodeCell,
    steps: impl Fn(DocumentStateChange) + 'static,
) -> DocumentFollower {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    DocumentFollower::new(&mut main_thread, document, steps)
}

/// Whether the Window of the document goes on to be that of another document once this one is unloaded.
pub fn document_window_is_taken_over_after_unload(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().window_is_taken_over_after_unload()
}

pub fn set_document_is_not_page_showing(cx: impl OnMainThread, this: &NodeCell) {
    node(cx, this)
        .document_core()
        .set_loading_flag(DocumentLoadingFlag::PageShowing, false);
}

pub fn document_reset_load_completion_for_open(cx: impl OnMainThread, this: &NodeCell) {
    crate::dom::document::reset_load_completion_for_open(node(cx, this));
}

pub fn document_set_ready_to_run_scripts_unless_parser_start_is_held(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    crate::dom::document::set_ready_to_run_scripts_unless_parser_start_is_held(&mut main_thread, document);
}

/// The HTML parser of a document, as the steps that run it hold it.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct DocumentParser(NonNull<HtmlParser>);

impl DocumentParser {
    fn parser(&self) -> &HtmlParser {
        // SAFETY: Whoever the parser was given to keeps it alive.
        unsafe { self.0.as_ref() }
    }

    /// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#script-created-parser
    pub fn is_script_created(self) -> bool {
        self.parser().is_script_created()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#script-nesting-level
    pub fn script_nesting_level(self) -> usize {
        self.parser().script_nesting_level()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#parser-pause-flag
    pub fn is_paused(self) -> bool {
        self.parser().is_paused()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#stop-parsing
    pub fn is_stopped(self) -> bool {
        self.parser().is_stopped()
    }

    pub fn is_input_stream_closed(self) -> bool {
        self.parser().is_input_stream_closed()
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#insertion-point
    pub fn is_insertion_point_defined(self) -> bool {
        self.parser().is_insertion_point_defined()
    }

    pub fn update_insertion_point(self) {
        self.parser().update_insertion_point();
    }

    pub fn insert_input_at_insertion_point(self, input: &ak::Utf16String) {
        self.parser().insert_input_at_insertion_point(input.as_units().into());
    }

    pub fn insert_eof(self) {
        self.parser().insert_eof();
    }

    /// Runs the parser until it has processed its input, or with `stop_at_insertion_point`, until the insertion point.
    /// NB: Can run script.
    pub fn run(self, cx: impl OnMainThread, stop_at_insertion_point: bool) {
        let main_thread = &mut MayRunScript::of(cx);
        self.parser().run(main_thread, stop_at_insertion_point);
    }

    pub fn is_aborted(self) -> bool {
        self.parser().is_aborted()
    }

    pub fn set_allow_declarative_shadow_roots(self, allow: bool) {
        self.parser().set_allow_declarative_shadow_roots(allow);
    }

    pub fn switch_the_tokenizer_to_the_plaintext_state(self) {
        self.parser().switch_the_tokenizer_to_the_plaintext_state();
    }

    /// Records the input the parser was created with as the source of its document, and runs the parser on it.
    /// NB: Can run script.
    pub fn run_and_record_source(self, cx: impl OnMainThread) {
        let main_thread = &mut MayRunScript::of(cx);
        self.parser().run_and_record_source(main_thread);
    }

    pub fn run_and_record_inserted_source(self, cx: impl OnMainThread, source: &ak::Utf16String) {
        let main_thread = &mut MayRunScript::of(cx);
        let parser = self.parser();
        parser::set_document_source(parser.document(), source);
        parser.run_until_completion(main_thread, false);
    }

    /// The cell of the parser.
    pub fn as_ptr(self) -> *mut c_void {
        self.0.as_ptr().cast()
    }

    /// # Safety
    ///
    /// `parser` must be a cell that as_ptr() returned, which is live for as long as the result is used.
    pub unsafe fn from_raw(parser: *mut c_void) -> Self {
        Self(NonNull::new(parser.cast()).expect("as_ptr() returns a parser"))
    }

    pub fn run_the_end_when_parsing_stops(self) {
        self.parser().run_the_end_when_parsing_stops();
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#the-end
    /// NB: Can run script.
    pub fn run_the_end(self, cx: impl OnMainThread) {
        the_end::run_the_end(
            &mut MayRunScript::of(cx),
            self.parser().document().cell(),
            self.parser(),
        );
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    pub fn abort(self, cx: impl OnMainThread) {
        let main_thread = &mut MayRunScript::of(cx);
        self.parser().abort(main_thread, false);
    }
}

/// The HTML parser associated with `this`, a document.
///
/// # Safety
///
/// The document only keeps the parser until another is associated with it, so the caller must hold the parser on the
/// stack for as long as it uses it.
#[inline(always)]
pub unsafe fn document_parser(cx: impl OnMainThread, this: &NodeCell) -> Option<DocumentParser> {
    node(cx, this).document_core().parser().map(DocumentParser)
}

/// https://html.spec.whatwg.org/multipage/dom.html#active-parser
///
/// # Safety
///
/// As for document_parser().
#[inline(always)]
pub unsafe fn document_active_parser(cx: impl OnMainThread, this: &NodeCell) -> Option<DocumentParser> {
    parser::active_parser(node(cx, this)).map(DocumentParser)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#script-created-parser
///
/// # Safety
///
/// As for document_parser().
pub unsafe fn document_create_script_created_parser(cx: impl OnMainThread, this: &NodeCell) -> DocumentParser {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    DocumentParser(parser::create_script_created_parser(&mut main_thread, document))
}

/// Creates a parser of `this`, a document, whose input stream is open, and empty.
pub fn document_create_parser_with_open_input_stream(cx: impl OnMainThread, this: &NodeCell) -> DocumentParser {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    DocumentParser(parser::create_parser_with_open_input_stream(
        &mut main_thread,
        document,
        crate::encoding_sniffing::EncodingConfidence::Irrelevant,
    ))
}

/// Creates a parser of `this`, a document, whose input is `input`, the bytes of a resource.
pub fn document_create_parser_with_uncertain_encoding(
    cx: impl OnMainThread,
    this: &NodeCell,
    input: &[u8],
    transport_layer_charset: Option<&str>,
) -> DocumentParser {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    DocumentParser(parser::create_parser_with_uncertain_encoding(
        &mut main_thread,
        document,
        input,
        transport_layer_charset,
    ))
}

/// Runs "the end" for `this`, a document that no HTML parser parses.
/// https://html.spec.whatwg.org/multipage/parsing.html#the-end
pub fn document_run_the_end_without_an_html_parser(cx: impl OnMainThread, this: &NodeCell) {
    the_end::run_the_end_without_an_html_parser(&mut MayRunScript::of(cx), this);
}

#[inline(always)]
pub fn document_has_loading_flag(cx: impl OnMainThread, this: &NodeCell, flag: DocumentLoadingFlag) -> bool {
    node(cx, this).document_core().has_loading_flag(flag)
}

#[inline(always)]
pub fn document_set_loading_flag(cx: impl OnMainThread, this: &NodeCell, flag: DocumentLoadingFlag, value: bool) {
    node(cx, this).document_core().set_loading_flag(flag, value);
}

/// https://html.spec.whatwg.org/multipage/dom.html#update-the-current-document-readiness
#[inline(always)]
pub fn document_update_the_current_document_readiness(
    cx: impl OnMainThread,
    this: &NodeCell,
    readiness: DocumentReadyState,
) {
    the_end::update_the_current_document_readiness(&mut MayRunScript::of(cx), this, readiness);
}

/// Discards the scripts that the parser of `this`, a document, left to execute, as document.open() replaces the parser.
#[inline(always)]
pub fn document_discard_pending_scripts_for_open(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    script::discard_pending_parser_scripts(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#ignore-destructive-writes-counter
#[inline(always)]
pub fn document_ignore_destructive_writes_counter(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    script::ignore_destructive_writes_counter(node(cx, this))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#throw-on-dynamic-markup-insertion-counter
#[inline(always)]
pub fn document_throw_on_dynamic_markup_insertion_counter(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    node(cx, this)
        .document_core()
        .throw_on_dynamic_markup_insertion_counter()
}

pub fn document_has_parser_end_state(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().parser_end_state().get().is_some()
}

pub fn document_parser_body_is_exhausted(cx: impl OnMainThread, this: &NodeCell) -> bool {
    // SAFETY: The parser is not used once something else can be associated with the document.
    unsafe { document_parser(cx, this) }.is_some_and(|parser| parser.parser().streaming_body_is_exhausted())
}

pub fn document_had_user_edits(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().had_user_edits()
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#active-parser-was-aborted
#[inline(always)]
pub fn document_active_parser_was_aborted(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this)
        .document_core()
        .has_loading_flag(DocumentLoadingFlag::ActiveParserWasAborted)
}

/// https://html.spec.whatwg.org/multipage/dom.html#is-initial-about:blank
#[inline(always)]
pub fn document_is_initial_about_blank(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this)
        .document_core()
        .has_loading_flag(DocumentLoadingFlag::IsInitialAboutBlank)
}

/// https://html.spec.whatwg.org/multipage/dom.html#is-initial-about:blank
#[inline(always)]
pub fn document_set_is_initial_about_blank(cx: impl OnMainThread, this: &NodeCell, value: bool) {
    node(cx, this)
        .document_core()
        .set_loading_flag(DocumentLoadingFlag::IsInitialAboutBlank, value);
}

/// Whether the visibility state of `this`, a document, is "hidden".
/// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
#[inline(always)]
pub fn document_is_hidden(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().is_hidden()
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#unload-counter
#[inline(always)]
pub fn document_unload_counter(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    node(cx, this).document_core().unload_counter()
}

/// How deeply calls of document.write() on `this`, a document, nest, and whether a nested call went past the limit.
#[inline(always)]
pub fn document_write_depth(cx: impl OnMainThread, this: &NodeCell) -> (u8, bool) {
    let document = node(cx, this);
    let core = document.document_core();
    (
        core.document_write_depth().get(),
        core.has_open_flag(DOCUMENT_OPEN_WRITE_LIMIT_REACHED),
    )
}

/// Sets how deeply calls of document.write() on `this`, a document, nest, and whether a nested call went past the
/// limit.
#[inline(always)]
pub fn set_document_write_depth(cx: impl OnMainThread, this: &NodeCell, depth: u8, limit_reached: bool) {
    let document = node(cx, this);
    let core = document.document_core();
    core.document_write_depth().set(depth);
    core.set_open_flag(DOCUMENT_OPEN_WRITE_LIMIT_REACHED, limit_reached);
}

/// Sets only the value of the current document readiness, unlike document_update_the_current_document_readiness().
pub fn set_document_readiness(cx: impl OnMainThread, this: &NodeCell, readiness: DocumentReadyState) {
    node(cx, this).document_core().set_readiness(readiness);
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document
pub fn document_has_been_destroyed(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this)
        .document_core()
        .has_lifecycle_flag(DocumentLifecycleFlag::HasBeenDestroyed)
}

/// Whether the DOCUMENT_OPEN_* flag `flag` of `this`, a document, is set.
#[inline(always)]
pub fn document_has_open_flag(cx: impl OnMainThread, this: &NodeCell, flag: u8) -> bool {
    node(cx, this).document_core().has_open_flag(flag)
}

/// Sets the DOCUMENT_OPEN_* flag `flag` of `this`, a document, where `value` holds, and clears it otherwise.
#[inline(always)]
pub fn set_document_open_flag(cx: impl OnMainThread, this: &NodeCell, flag: u8, value: bool) {
    node(cx, this).document_core().set_open_flag(flag, value);
}

/// Erases all event listeners and handlers given each shadow-including inclusive descendant of `this`, and given the
/// relevant global object that it is the associated Document of, as steps 9 and 10 of the document open steps do.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-open-steps
pub fn erase_all_event_listeners_and_handlers_for_document_open(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    for_each_shadow_including_inclusive_descendant(document, &mut |node| {
        erase_all_event_listeners_and_handlers(&mut main_thread, node.into());
    });
    if let Some(window) = document.relevant_window()
        && WindowCore::of_event_target(&window).associated_document() == Some(document)
    {
        erase_all_event_listeners_and_handlers(&mut main_thread, window);
    }
}

/// https://w3c.github.io/editing/docs/execCommand/#state-override
/// When document.open() is called and a document's singleton objects are all replaced by new instances of those
/// objects, editing state associated with that document (including the CSS styling flag, default single-line container
/// name, and any state overrides or value overrides) must be reset.
pub fn document_reset_editing_state_for_open(cx: impl OnMainThread, this: &NodeCell) {
    let document = node(cx, this);
    let core = document.document_core();
    core.set_editing_flag(DOCUMENT_EDITING_CSS_STYLING_FLAG, false);
    core.set_editing_flag(DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P, false);
    if core.has_editing_flag(DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES) {
        crate::editing::history::reset_overrides(document);
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-readystate
#[inline(always)]
pub fn document_ready_state(cx: impl OnMainThread, this: &NodeCell) -> DocumentReadyState {
    node(cx, this).document_core().readiness()
}

pub fn serialized_document_url(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    document_steps::serialized_document_url(node(cx, this))
}

/// https://dom.spec.whatwg.org/#concept-document-url
pub fn document_url(cx: impl OnMainThread, this: &NodeCell) -> Rc<Url> {
    node(cx, this).document_core().url.get()
}

/// The URLs of the documents of the event loop, without those of SVG images.
pub fn serialized_urls_of_documents_of_event_loop(cx: impl OnMainThread) -> Vec<ak::Utf16String> {
    let mut urls = Vec::new();
    crate::html::event_loop::documents::for_each_document(&MainThread::of(cx), |document| {
        if !document.document_core().is_decoded_svg() {
            urls.push(document_steps::serialized_document_url(document));
        }
    });
    urls
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#set-the-url
pub fn set_the_url(cx: impl OnMainThread, this: &NodeCell, url: Url) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    document_steps::set_the_url(&mut main_thread, document, url);
}

/// https://dom.spec.whatwg.org/#concept-document-origin
pub fn document_origin(cx: impl OnMainThread, this: &NodeCell) -> Rc<Origin> {
    node(cx, this).document_core().origin.get()
}

/// https://dom.spec.whatwg.org/#concept-document-origin
pub fn set_document_origin(cx: impl OnMainThread, this: &NodeCell, origin: Rc<Origin>) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    document_steps::set_document_origin(&mut main_thread, document, origin);
}

/// https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
pub fn document_internal_ancestor_origin_objects_list(
    cx: impl OnMainThread,
    this: &NodeCell,
) -> Option<Rc<Vec<Origin>>> {
    node(cx, this)
        .document_core()
        .internal_ancestor_origin_objects_list
        .get()
}

/// https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
pub fn set_document_internal_ancestor_origin_objects_list(cx: impl OnMainThread, this: &NodeCell, list: Vec<Origin>) {
    node(cx, this)
        .document_core()
        .set_internal_ancestor_origin_objects_list(list);
}

/// https://html.spec.whatwg.org/multipage/dom.html#concept-document-about-base-url
pub fn set_document_about_base_url(cx: impl OnMainThread, this: &NodeCell, url: Option<Url>) {
    node(cx, this).document_core().about_base_url.set(url.map(Rc::new));
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#latest-entry
pub fn document_latest_entry(cx: impl OnMainThread, this: &NodeCell) -> Option<Rc<SessionHistoryEntry>> {
    node(cx, this).document_core().latest_entry.get()
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#latest-entry
pub fn set_document_latest_entry(cx: impl OnMainThread, this: &NodeCell, entry: Rc<SessionHistoryEntry>) {
    node(cx, this).document_core().latest_entry.set(Some(entry));
}

/// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
pub fn set_document_active_sandboxing_flag_set(
    cx: impl OnMainThread,
    this: &NodeCell,
    sandboxing_flag_set: SandboxingFlagSet,
) {
    node(cx, this)
        .document_core()
        .set_active_sandboxing_flag_set(sandboxing_flag_set);
}

/// https://html.spec.whatwg.org/multipage/dom.html#was-created-via-cross-origin-redirects
pub fn set_document_was_created_via_cross_origin_redirects(cx: impl OnMainThread, this: &NodeCell, value: bool) {
    node(cx, this)
        .document_core()
        .set_was_created_via_cross_origin_redirects(value);
}

pub fn document_http_status(cx: impl OnMainThread, this: &NodeCell) -> u16 {
    node(cx, this).document_core().http_status.get()
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-document's-referrer
pub fn document_referrer(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    node(cx, this).document_core().referrer().to_utf16_string()
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-document's-referrer
pub fn set_document_referrer(cx: impl OnMainThread, this: &NodeCell, referrer: ak::Utf16String) {
    node(cx, this).document_core().set_referrer(referrer);
}

/// https://dom.spec.whatwg.org/#concept-document-content-type
pub fn document_content_type(cx: impl OnMainThread, this: &NodeCell) -> Utf16FlyString {
    node(cx, this).document_core().content_type().to_fly_string()
}

/// https://dom.spec.whatwg.org/#concept-document-content-type
pub fn set_document_content_type(cx: impl OnMainThread, this: &NodeCell, content_type: Utf16FlyString) {
    node(cx, this).document_core().set_content_type(content_type);
}

pub fn document_encoding_or_default(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    node(cx, this).document_core().encoding_or_default()
}

/// https://dom.spec.whatwg.org/#concept-document-encoding
pub fn document_character_encoding(cx: impl OnMainThread, this: &NodeCell) -> &'static str {
    node(cx, this).document_object().encoding_or_default()
}

pub fn document_last_modified(cx: impl OnMainThread, this: &NodeCell) -> Option<i64> {
    node(cx, this).document_core().last_modified()
}

pub fn set_document_last_modified(cx: impl OnMainThread, this: &NodeCell, milliseconds_since_epoch: i64) {
    node(cx, this)
        .document_core()
        .set_last_modified(milliseconds_since_epoch);
}

pub fn set_document_http_content_language(cx: impl OnMainThread, this: &NodeCell, language: ak::Utf16String) {
    node(cx, this).document_core().set_http_content_language(language);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#design-mode-enabled
pub fn document_design_mode_enabled(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (main_thread, document) = main_thread_and_node(cx, this);
    document.read(&main_thread).core().is_in_editable_subtree()
}

/// https://html.spec.whatwg.org/multipage/interaction.html#designMode
pub fn document_set_design_mode(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    editability::set_design_mode(&mut main_thread, document, value.as_units().into());
}

/// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
pub fn document_load_timing_info(cx: impl OnMainThread, this: &NodeCell) -> DocumentLoadTimingInfo {
    node(cx, this).document_core().load_timing_info()
}

/// https://html.spec.whatwg.org/multipage/dom.html#load-timing-info
pub fn set_document_load_timing_info(cx: impl OnMainThread, this: &NodeCell, load_timing_info: DocumentLoadTimingInfo) {
    node(cx, this).document_core().set_load_timing_info(load_timing_info);
}

/// https://html.spec.whatwg.org/multipage/dom.html#previous-document-unload-timing
pub fn document_previous_document_unload_timing(cx: impl OnMainThread, this: &NodeCell) -> DocumentUnloadTimingInfo {
    node(cx, this).document_core().previous_document_unload_timing()
}

/// https://html.spec.whatwg.org/multipage/parsing.html#ready-for-post-load-tasks
pub fn document_is_ready_for_post_load_tasks(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().is_ready_for_post_load_tasks()
}

pub fn document_is_decoded_svg(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().is_decoded_svg()
}

#[inline(always)]
pub fn document_cell(cx: impl OnMainThread, this: &NodeCell, which: DocumentCell) -> Option<NonNull<c_void>> {
    node(cx, this).document_core().cell(which)
}

/// # Safety
///
/// `cell` must be the start of a live cell of the kind that `which` names.
#[inline(always)]
pub unsafe fn set_document_cell(cx: impl OnMainThread, this: &NodeCell, which: DocumentCell, cell: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    unsafe { node(cx, this).document_core().set_cell(which, cell) };
}

/// https://dom.spec.whatwg.org/#concept-child-text-content
#[inline(always)]
pub fn child_text_content(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, node) = main_thread_and_node(cx, this);
    queries::child_text_content(&main_thread, node)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
#[inline(always)]
pub fn select_length(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    options_collection::length(&mut main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-setter
pub fn set_value_of_indexed_property_of_options(
    cx: impl OnMainThread,
    select: &NodeCell,
    index: u32,
    option: Option<&NodeCell>,
) -> Result<(), OptionsException> {
    let (mut main_thread, select) = may_run_script_and_node(cx, select);
    let option = option.map(|option| NodeRef::from_cell(option, &main_thread));
    options_collection::set_value_of_indexed_property(&mut main_thread, select, index, option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
#[inline(always)]
pub fn set_select_length(cx: impl OnMainThread, this: &NodeCell, value: u32) -> Result<(), OptionsException> {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    options_collection::set_length(&mut main_thread, select, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker
#[inline(always)]
pub fn input_show_picker(cx: impl OnMainThread, this: &NodeCell) -> Result<(), ShowPickerException> {
    let (mut main_thread, input) = may_run_script_and_node(cx, this);
    input_activation::show_picker(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
#[inline(always)]
pub fn select_show_picker(cx: impl OnMainThread, this: &NodeCell) -> Result<(), ShowPickerException> {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    select_rendering::show_picker(&mut main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
#[inline(always)]
pub fn select_item(cx: impl OnMainThread, this: &NodeCell, index: u32) -> Option<NodeRef> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    let option = options_collection::item(&mut main_thread, select, index)?;
    Some(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
#[inline(always)]
pub fn select_named_item(cx: impl OnMainThread, this: &NodeCell, name: &ak::Utf16String) -> Option<NodeRef> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    let option = options_collection::named_item(&mut main_thread, select, name)?;
    Some(option)
}

/// The before argument of add() of HTMLOptionsCollection and HTMLSelectElement.
#[derive(Clone, Copy)]
pub enum OptionsAddBefore<'a> {
    Null,
    Element(&'a NodeCell),
    Index(i32),
}

/// The add() method of the options collection of `this`, or of `this` itself, as `of_select` says.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-add
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-add
#[inline(always)]
pub fn select_options_add(
    cx: impl OnMainThread,
    this: &NodeCell,
    element: &NodeCell,
    before: OptionsAddBefore<'_>,
    of_select: bool,
) -> Result<(), OptionsException> {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (select, element) = (reference(this), reference(element));
    let before = match before {
        OptionsAddBefore::Null => AddBefore::Null,
        OptionsAddBefore::Element(before) => AddBefore::Element(reference(before)),
        OptionsAddBefore::Index(index) => AddBefore::Index(index),
    };
    match of_select {
        true => options_collection::select_add(&mut main_thread, select, element, before),
        false => options_collection::add(&mut main_thread, select, element, before),
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-remove
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-remove
#[inline(always)]
pub fn select_options_remove(cx: impl OnMainThread, this: &NodeCell, index: i32) {
    let (mut main_thread, select) = may_run_script_and_node(cx, this);
    options_collection::remove_an_option(&mut main_thread, select, index);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
pub fn labels(cx: impl OnMainThread, this: &NodeCell) -> Option<NonNull<c_void>> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    label::labels(&mut main_thread, element).map(NonNull::cast)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-control
#[inline(always)]
pub fn label_element_control(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let (main_thread, label) = main_thread_and_node(cx, this);
    // The control IDL attribute must return the label element's labeled control, if any, or null if there isn't one.
    let control = label::control(&main_thread, label)?;
    Some(control)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
#[inline(always)]
pub fn label_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let (main_thread, label) = main_thread_and_node(cx, this);
    let form = label::form(&main_thread, label)?;
    Some(form)
}

/// The start of the cell of the collection rooted at `this` with the filter `filter`, which `this` keeps and returns each
/// time.
#[inline(always)]
pub fn kept_collection(cx: impl OnMainThread, this: &NodeCell, filter: CollectionFilter) -> NonNull<c_void> {
    let (mut main_thread, root) = main_thread_and_node(cx, this);
    cached_collection(&mut main_thread, root, filter).cast()
}

/// The start of the cell of document.all of `this`, a document, which `this` keeps and returns each time, and which
/// `make` makes the first time.
#[inline(always)]
pub fn all_collection(
    cx: impl OnMainThread,
    this: &NodeCell,
    make: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    let (mut main_thread, root) = main_thread_and_node(cx, this);
    // NB: A document keeps no other collection with this filter.
    collection::cached_collection_made_by(&mut main_thread, root, CollectionFilter::All, || make().cast()).cast()
}

/// The start of the cell of the collection `which` of `this`, which `this` keeps and returns each time.
#[inline(always)]
pub fn child_collection(cx: impl OnMainThread, this: &NodeCell, which: ChildCollection) -> NonNull<c_void> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    collection::child_collection(&mut main_thread, node, which).cast()
}

/// The start of the cell of the collection getElementsByTagName() returns with `this` as root, which is one that `this`
/// keeps, if it may return that again.
pub fn elements_by_tag_name(cx: impl OnMainThread, this: &NodeCell, qualified_name: Utf16FlyString) -> NonNull<c_void> {
    let (mut main_thread, root) = main_thread_and_node(cx, this);
    collection::elements_by_tag_name(&mut main_thread, root, qualified_name).cast()
}

/// The collection of the named elements that a named property of a document or of its window is, for the filter that
/// `NamedElement::Collection` has.
pub fn named_elements_collection(
    cx: impl OnMainThread,
    document: &NodeCell,
    filter: CollectionFilter,
    name: &Utf16FlyString,
) -> NonNull<c_void> {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    collection::named_elements(&mut main_thread, document, filter, name).cast()
}

/// What the collection getElementsByClassName() returns with `this` as root is made with.
pub fn elements_by_class_name_recipe(
    cx: impl OnMainThread,
    this: &NodeCell,
    class_names: ak::Utf16StringUnits<'_>,
) -> CollectionRecipe {
    collection::elements_by_class_name_recipe(node(cx, this), class_names)
}

/// A child of a table that a member of HTMLTableElement gets, sets, creates or deletes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableChild {
    Caption,
    THead,
    TFoot,
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
#[inline(always)]
pub fn table_child(cx: impl OnMainThread, this: &NodeCell, child: TableChild) -> Option<NodeRef> {
    let (main_thread, table_element) = main_thread_and_node(cx, this);
    let child = match child {
        TableChild::Caption => table::caption(table_element),
        TableChild::THead => table::t_head(&main_thread, table_element),
        TableChild::TFoot => table::t_foot(&main_thread, table_element),
    }?;
    Some(child)
}

/// The setters of the caption, tHead and tFoot attributes.
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
#[inline(always)]
pub fn set_table_child(
    cx: impl OnMainThread,
    this: &NodeCell,
    child: TableChild,
    value: Option<&NodeCell>,
) -> Result<(), TableException> {
    let mut main_thread = may_run_script(cx);
    let (table_element, value) = (node(cx, this), value.map(|value| node(cx, value)));
    match child {
        TableChild::Caption => table::set_caption(&mut main_thread, table_element, value),
        TableChild::THead => table::set_t_head(&mut main_thread, table_element, value),
        TableChild::TFoot => table::set_t_foot(&mut main_thread, table_element, value),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createcaption
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createthead
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtfoot
#[inline(always)]
pub fn create_table_child(
    cx: impl OnMainThread,
    this: &NodeCell,
    child: TableChild,
) -> Result<NodeRef, TableException> {
    let (mut main_thread, table_element) = may_run_script_and_node(cx, this);
    let child = match child {
        TableChild::Caption => table::create_caption(&mut main_thread, table_element),
        TableChild::THead => table::create_t_head(&mut main_thread, table_element),
        TableChild::TFoot => table::create_t_foot(&mut main_thread, table_element),
    }?;
    Ok(child)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletecaption
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletethead
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletetfoot
#[inline(always)]
pub fn delete_table_child(cx: impl OnMainThread, this: &NodeCell, child: TableChild) {
    let (mut main_thread, table_element) = may_run_script_and_node(cx, this);
    match child {
        TableChild::Caption => table::delete_caption(&mut main_thread, table_element),
        TableChild::THead => table::delete_t_head(&mut main_thread, table_element),
        TableChild::TFoot => table::delete_t_foot(&mut main_thread, table_element),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtbody
#[inline(always)]
pub fn create_t_body(cx: impl OnMainThread, this: &NodeCell) -> Result<NodeRef, TableException> {
    let (mut main_thread, table_element) = may_run_script_and_node(cx, this);
    let tbody = table::create_t_body(&mut main_thread, table_element)?;
    Ok(tbody)
}

/// The element whose rows insertRow() and deleteRow() work on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsOf {
    Table,
    Section,
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-insertrow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-insertrow
#[inline(always)]
pub fn insert_row(
    cx: impl OnMainThread,
    this: &NodeCell,
    rows_of: RowsOf,
    index: i32,
) -> Result<NodeRef, TableException> {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    let row = match rows_of {
        RowsOf::Table => table::insert_row_into_table(&mut main_thread, node, index),
        RowsOf::Section => table::insert_row_into_section(&mut main_thread, node, index),
    }?;
    Ok(row)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
#[inline(always)]
pub fn delete_row(cx: impl OnMainThread, this: &NodeCell, rows_of: RowsOf, index: i32) -> Result<(), TableException> {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    match rows_of {
        RowsOf::Table => table::delete_row_from_table(&mut main_thread, node, index),
        RowsOf::Section => table::delete_row_from_section(&mut main_thread, node, index),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
#[inline(always)]
pub fn insert_cell(cx: impl OnMainThread, this: &NodeCell, index: i32) -> Result<NodeRef, TableException> {
    let (mut main_thread, row) = may_run_script_and_node(cx, this);
    let cell = table::insert_cell(&mut main_thread, row, index)?;
    Ok(cell)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
#[inline(always)]
pub fn delete_cell(cx: impl OnMainThread, this: &NodeCell, index: i32) -> Result<(), TableException> {
    let (mut main_thread, row) = may_run_script_and_node(cx, this);
    table::delete_cell(&mut main_thread, row, index)
}

/// An index of a table's row or cell that an attribute tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableIndex {
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-rowindex
    RowIndex,
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-sectionrowindex
    SectionRowIndex,
    /// https://html.spec.whatwg.org/multipage/tables.html#dom-tdth-cellindex
    CellIndex,
}

/// The rowIndex and sectionRowIndex attributes of a tr element, and the cellIndex attribute of a table cell.
#[inline(always)]
pub fn table_index(cx: impl OnMainThread, this: &NodeCell, index: TableIndex) -> i32 {
    let (main_thread, node) = main_thread_and_node(cx, this);
    match index {
        TableIndex::RowIndex => table::row_index(&main_thread, node),
        TableIndex::SectionRowIndex => table::section_row_index(&main_thread, node),
        TableIndex::CellIndex => table::cell_index(node),
    }
}

/// The nodes that the assignedNodes() method of `this`, a slot, returns, each passed to `callback` in order, or those
/// of them that are elements, for assignedElements(), where `elements_only` says so.
/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assignednodes
/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assignedelements
///
/// # Safety
///
/// `callback` runs while the slot's assigned nodes are iterated, so it must not call into C++, which any entry point
/// that takes a call context may do, and it must root each node it keeps past its own return.
#[inline(always)]
pub unsafe fn slot_element_assigned_nodes(
    cx: impl OnMainThread,
    this: &NodeCell,
    flatten: bool,
    elements_only: bool,
    mut callback: impl FnMut(NodeRef),
) {
    let (mut main_thread, slot) = main_thread_and_node(cx, this);
    slots::for_each_assigned_node(&mut main_thread, slot, flatten, |node| {
        // NB: assignedElements() filters the nodes to contain only Element nodes.
        if !elements_only || node.is_element() {
            callback(node);
        }
    });
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assign
#[inline(always)]
pub fn slot_element_assign(cx: impl OnMainThread, this: &NodeCell, nodes: &[&NodeCell]) {
    let mut main_thread = may_run_script(cx);
    let (slot, nodes) = (
        node(cx, this),
        nodes.iter().map(|&node| self::node(cx, node)).collect::<Vec<_>>(),
    );
    crate::css::style::sheet_input::flush_deferred_style_change_event(&mut main_thread, slot.document());
    slots::assign(&mut main_thread, slot, &nodes);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-template-content
#[inline(always)]
pub fn template_element_content(cx: impl OnMainThread, this: &NodeCell) -> NodeRef {
    let template = node(cx, this);
    // 1. Assert: this's template contents is not a ShadowRoot node.
    // AD-HOC: It is one if the constructor of a customized built-in template element handed out an element that the
    //         parser then turned into a declarative shadow root. Return that shadow root, rather than asserting.

    // 2. Return this's template contents.
    template::template_contents(template)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
#[inline(always)]
pub fn title_element_text(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    title::text(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
#[inline(always)]
pub fn set_title_element_text(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    let value = BorrowedString::of(value);
    title::set_text(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-htmlfor
#[inline(always)]
pub fn output_element_html_for(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    output::html_for(node(cx, this))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
#[inline(always)]
pub fn output_element_default_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    output::default_value(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
#[inline(always)]
pub fn set_output_element_default_value(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    output::set_default_value(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
#[inline(always)]
pub fn output_element_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    output::value(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
#[inline(always)]
pub fn set_output_element_value(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    output::set_value(&mut main_thread, element, value);
}

/// A member of HyperlinkElementUtils or HTMLHyperlinkElementUtils that reads or writes the url of an element that
/// creates hyperlinks.
pub use crate::html::gauges::MeterMember;
pub use crate::html::gauges::ProgressMember;

/// The value of the member `member` of `this`, a meter element.
#[inline(always)]
pub fn meter_member(cx: impl OnMainThread, this: &NodeCell, member: MeterMember) -> f64 {
    let (main_thread, meter) = main_thread_and_node(cx, this);
    gauges::meter_member(&main_thread, meter, member)
}

/// Sets the member `member` of `this`, a meter element, to `value`, which `serialize` serializes.
#[inline(always)]
pub fn set_meter_member(
    cx: impl OnMainThread,
    this: &NodeCell,
    member: MeterMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    let (mut main_thread, meter) = may_run_script_and_node(cx, this);
    gauges::set_meter_member(&mut main_thread, meter, member, value, serialize);
}

/// The value of the member `member` of `this`, a progress element.
#[inline(always)]
pub fn progress_member(cx: impl OnMainThread, this: &NodeCell, member: ProgressMember) -> f64 {
    let (main_thread, progress) = main_thread_and_node(cx, this);
    gauges::progress_member(&main_thread, progress, member)
}

/// Sets the member `member` of `this`, a progress element, to `value`, which `serialize` serializes.
#[inline(always)]
pub fn set_progress_member(
    cx: impl OnMainThread,
    this: &NodeCell,
    member: ProgressMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    let (mut main_thread, progress) = may_run_script_and_node(cx, this);
    gauges::set_progress_member(&mut main_thread, progress, member, value, serialize);
}

/// The loop IDL attribute of `this`, a marquee element.
/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
pub fn marquee_loop(cx: impl OnMainThread, this: &NodeCell) -> i32 {
    let (main_thread, marquee) = main_thread_and_node(cx, this);
    marquee::loop_count(&main_thread, marquee)
}

/// Sets the loop IDL attribute of `this`, a marquee element, to `value`.
pub fn set_marquee_loop(cx: impl OnMainThread, this: &NodeCell, value: i32) {
    let (mut main_thread, marquee) = may_run_script_and_node(cx, this);
    marquee::set_loop(&mut main_thread, marquee, value);
}

/// Turns `this`, a marquee element, on, where `start` is true, or off.
pub fn turn_marquee_on_or_off(cx: impl OnMainThread, this: &NodeCell, start: bool) {
    let (mut main_thread, marquee) = main_thread_and_node(cx, this);
    if start {
        marquee::start(&mut main_thread, marquee);
    } else {
        marquee::stop(marquee);
    }
}

/// https://html.spec.whatwg.org/multipage/links.html#api-for-a-and-area-elements
#[derive(Clone, Copy)]
pub enum HyperlinkMember {
    Href,
    Origin,
    Protocol,
    Username,
    Password,
    Host,
    Hostname,
    Port,
    Pathname,
    Search,
    Hash,
}

/// The value of the member `member` of `this`, an element that creates hyperlinks.
#[inline(always)]
pub fn hyperlink_member(cx: impl OnMainThread, this: &NodeCell, member: HyperlinkMember) -> ak::Utf16String {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let getter = match member {
        HyperlinkMember::Href => hyperlink::href,
        HyperlinkMember::Origin => hyperlink::origin,
        HyperlinkMember::Protocol => hyperlink::protocol,
        HyperlinkMember::Username => hyperlink::username,
        HyperlinkMember::Password => hyperlink::password,
        HyperlinkMember::Host => hyperlink::host,
        HyperlinkMember::Hostname => hyperlink::hostname,
        HyperlinkMember::Port => hyperlink::port,
        HyperlinkMember::Pathname => hyperlink::pathname,
        HyperlinkMember::Search => hyperlink::search,
        HyperlinkMember::Hash => hyperlink::hash,
    };
    getter(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin
pub fn element_extract_an_origin(cx: impl OnMainThread, this: &NodeCell) -> Option<liburl_rust::origin::Origin> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    if !hyperlink::is_a_hyperlink_element(element) {
        return None;
    }
    hyperlink::extract_an_origin(&mut main_thread, element)
}

/// Sets the member `member` of `this`, an element that creates hyperlinks, to `value`.
#[inline(always)]
pub fn set_hyperlink_member(cx: impl OnMainThread, this: &NodeCell, member: HyperlinkMember, value: ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    let setter = match member {
        HyperlinkMember::Href => return hyperlink::set_href(&mut main_thread, element, value),
        HyperlinkMember::Origin => unreachable!("origin is read only"),
        HyperlinkMember::Protocol => hyperlink::set_protocol,
        HyperlinkMember::Username => hyperlink::set_username,
        HyperlinkMember::Password => hyperlink::set_password,
        HyperlinkMember::Host => hyperlink::set_host,
        HyperlinkMember::Hostname => hyperlink::set_hostname,
        HyperlinkMember::Port => hyperlink::set_port,
        HyperlinkMember::Pathname => hyperlink::set_pathname,
        HyperlinkMember::Search => hyperlink::set_search,
        HyperlinkMember::Hash => hyperlink::set_hash,
    };
    setter(&mut main_thread, element, &value);
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-rellist
#[inline(always)]
pub fn hyperlink_element_rel_list(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    hyperlink::rel_list(node(cx, this))
}

/// https://dom.spec.whatwg.org/#dom-element-classlist
#[inline(always)]
pub fn class_list(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    element::class_list(&mut main_thread, element)
}

/// https://drafts.csswg.org/cssom/#dom-elementcssinlinestyle-style
#[inline(always)]
pub fn style(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: Script cannot reach the elements of a user agent shadow tree, which are exempt from the check.
    element::check_awaiting_style_attribute(&mut main_thread, element);
    element::style(element)
}

/// https://drafts.css-houdini.org/css-typed-om-1/#dom-elementcssinlinestyle-attributestylemap
#[inline(always)]
pub fn attribute_style_map(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: See style().
    element::check_awaiting_style_attribute(&mut main_thread, element);
    element::attribute_style_map(&mut main_thread, element)
}

/// The DOMTokenList of the reflected IDL attribute of `this` that reflects `attribute`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn reflected_token_list(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: TokenListAttribute,
) -> InterfaceObjectRef {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    reflected_token_lists::reflected_token_list(&mut main_thread, element, attribute)
}

/// The object that the reflecting IDL attribute of `this` returns that reflects `attribute`, the one that `slot`
/// numbers among those of the attribute, which `create` makes the first time it is asked for, as the start of its
/// cell. `synchronize` runs on the object after each change to the attribute.
/// https://svgwg.org/svg2-draft/types.html#TermReflect
///
/// # Safety
///
/// `create` must return the start of the cell of a live object of the interface of the attribute and slot.
#[inline(always)]
pub unsafe fn svg_reflected_object(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SvgSynchronizeSteps>,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    reflected_objects::reflected_object(&mut main_thread, element, attribute, slot, synchronize, create)
}

/// The object of `this` that `which` names, which `create` makes the first time it is asked for, as the start of its
/// cell.
///
/// # Safety
///
/// `create` must return the start of the cell of a live object of the kind that `which` names.
#[inline(always)]
pub unsafe fn kept_object(
    cx: impl OnMainThread,
    this: &NodeCell,
    which: KeptObject,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    reflected_objects::kept_object(&mut main_thread, node, which, create)
}

/// The object of `this` that `which` names, if it keeps it, as the start of its cell.
#[inline(always)]
pub fn kept_object_if_any(cx: impl OnMainThread, this: &NodeCell, which: KeptObject) -> Option<NonNull<c_void>> {
    reflected_objects::kept_object_if_any(node(cx, this), which)
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__ownerSVGElement
#[inline(always)]
pub fn svg_owner_svg_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let element = node(cx, this);
    crate::dom::svg_graphics_element::owner_svg_element(element)
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__viewportElement
#[inline(always)]
pub fn svg_viewport_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let element = node(cx, this);
    crate::dom::svg_graphics_element::viewport_element(element)
}

/// The width and height of the ‘viewBox’ of the SVG element `svg`, where it is present and valid.
#[inline(always)]
pub fn svg_element_view_box_size(cx: impl OnMainThread, svg: &NodeCell) -> Option<(f64, f64)> {
    let (main_thread, svg) = main_thread_and_node(cx, svg);
    crate::svg::view_box::view_box_attribute(crate::dom::element::as_element(&main_thread, svg))
        .map(|view_box| (view_box.width, view_box.height))
}

/// Whether the state of the image request of `image`, an SVG image element, is broken.
pub fn svg_image_is_broken(cx: impl OnMainThread, image: &NodeCell) -> bool {
    crate::svg::svg_image_element::is_broken(node(cx, image))
}

/// The width and height that the last computed style of `root`, the root element of an SVG image, gives the image as
/// absolute lengths.
/// https://svgwg.org/svg2-draft/coords.html#SizingSVGInCSS
pub fn svg_image_specified_size(cx: impl OnMainThread, root: &NodeCell) -> (Option<CssPixels>, Option<CssPixels>) {
    let (main_thread, root) = main_thread_and_node(cx, root);
    let style = crate::dom::element::as_element(&main_thread, root)
        .installed_style()
        .expect("the root element of an SVG image has a style");
    let sizing = style.computed_values().sizing();
    let absolute_length = |size: &ComputedSize| size.absolute_length_px().map(CssPixels::nearest_value_for);
    (absolute_length(&sizing.width), absolute_length(&sizing.height))
}

/// The host of the document of `root`, the root element of an SVG image, if it keeps a rendering of the image for `key`.
// NB: The lookup only reads the layout host and its render state, so the image document does not become the active one
//     for it.
pub fn svg_image_kept_rendering(
    cx: impl OnMainThread,
    root: &NodeCell,
    key: &FfiVectorImageKey,
) -> Option<NonNull<c_void>> {
    node(cx, root)
        .document_core()
        .style_engine_host()
        .filter(|host| host.vector_image(&VectorImageKey::of(key)).is_some())
        .map(|host| NonNull::from(host).cast())
}

/// Rasterizes the rendering of the SVG image with the root element `root` that its document keeps for `key` into a frame
/// of the size.
pub fn rasterize_svg_image(
    cx: impl OnMainThread,
    connection: &CompositorConnection,
    root: &NodeCell,
    key: &FfiVectorImageKey,
    size: IntSize,
) -> Option<ImageFrameHandle> {
    let records = node(cx, root)
        .document_core()
        .style_engine_host()?
        .vector_image(&VectorImageKey::of(key))?;
    rasterize_image(connection, RasterImage::Vector { records, size }, size)
}

/// Has the document of `root`, the root element of an SVG image, forget its renderings: what it shows changed.
pub fn svg_image_forget_renderings(cx: impl OnMainThread, root: &NodeCell) {
    if let Some(host) = node(cx, root).document_core().style_engine_host() {
        host.forget_shown_vector_image();
    }
}

/// Tears down the layout tree of the document of `root`, the root element of an SVG image that dies.
pub fn tear_down_svg_image(cx: impl OnMainThread, root: &NodeCell) {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
    tear_down_layout_tree(&mut main_thread, root.document());
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
#[inline(always)]
pub fn anchor_element_text(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, element) = main_thread_and_node(cx, this);
    hyperlink::text(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
#[inline(always)]
pub fn set_anchor_element_text(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    hyperlink::set_text(&mut main_thread, element, value);
}

/// https://dom.spec.whatwg.org/#dom-processinginstruction-target
#[inline(always)]
pub fn processing_instruction_target(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16FlyString {
    let node = node(cx, this);
    // The target getter steps are to return this’s target.
    node.processing_instruction_core()
        .expect("the node is a processing instruction")
        .target()
        .to_fly_string()
}

/// A string of a doctype that an attribute of DocumentType returns.
#[derive(Clone, Copy)]
pub enum DocumentTypeString {
    Name,
    PublicId,
    SystemId,
}

/// https://dom.spec.whatwg.org/#dom-documenttype-name
#[inline(always)]
pub fn document_type_string(cx: impl OnMainThread, this: &NodeCell, string: DocumentTypeString) -> ak::Utf16String {
    let node = node(cx, this);
    let core = node.document_type_core().expect("the node is a doctype");
    match string {
        // The name, publicId, and systemId getter steps are to return this’s name, public ID, and system ID,
        // respectively.
        DocumentTypeString::Name => core.name().to_fly_string().into(),
        DocumentTypeString::PublicId => core.public_id().to_utf16_string(),
        DocumentTypeString::SystemId => core.system_id().to_utf16_string(),
    }
}

/// A part of the name of an Attr node that an attribute of Attr returns.
#[derive(Clone, Copy)]
pub enum AttrNamePart {
    Namespace,
    Prefix,
    LocalName,
    QualifiedName,
}

/// https://dom.spec.whatwg.org/#dom-attr-namespaceuri
#[inline(always)]
pub fn attr_name_part(cx: impl OnMainThread, this: &NodeCell, part: AttrNamePart) -> Option<ak::Utf16FlyString> {
    let node = node(cx, this);
    let name = node
        .attr_core()
        .expect("the node is an Attr node")
        .qualified_name()
        .parts();
    match part {
        // The namespaceURI getter steps are to return this’s namespace.
        AttrNamePart::Namespace => name.namespace().map(|namespace| namespace.to_fly_string()),
        // The prefix getter steps are to return this’s namespace prefix.
        AttrNamePart::Prefix => name.prefix().map(|prefix| prefix.to_fly_string()),
        // The localName getter steps are to return this’s local name.
        AttrNamePart::LocalName => Some(name.local_name().to_fly_string()),
        // The name getter steps are to return this’s qualified name.
        AttrNamePart::QualifiedName => Some(name.as_string().to_fly_string()),
    }
}

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
#[inline(always)]
pub fn attr_owner_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The ownerElement getter steps are to return this’s element.
    node.attr_core().expect("the node is an Attr node").owner_element()
}

/// https://dom.spec.whatwg.org/#element-html-uppercased-qualified-name
#[inline(always)]
pub(crate) fn html_uppercased_qualified_name(element: NodeRef) -> ak::Utf16FlyString {
    let name = element
        .element_core()
        .expect("an element has an element core")
        .qualified_name()
        .parts();
    // 1. Let qualifiedName be this’s qualified name.
    // 2. If this is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII uppercase.
    // 3. Return qualifiedName.
    let is_in_html_namespace = name
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
    if is_in_html_namespace && element.document_core().is_html_document() {
        return name.ascii_uppercased_as_string();
    }
    name.as_string().to_fly_string()
}

/// https://w3c.github.io/event-timing/#generate-a-css-selector
pub fn generate_a_css_selector(cx: impl OnMainThread, target: &EventTargetCell) -> ak::Utf16String {
    let mut main_thread = may_run_script(cx);
    let target_ref = event_target(cx, target);

    // 1. If target is a Node, run the following steps:
    let Some(node) = target_ref.as_node() else {
        // 2. Otherwise, return an empty string.
        return ak::Utf16String::from_ascii(b"");
    };

    // 1. Let selector be a string with an initial value of target's nodeName.
    // SAFETY: A node starts with its event target.
    let selector = unsafe { node_name(cx, &*core::ptr::from_ref(target).cast::<NodeCell>()) };

    // 2. If target is an Element, run the following steps:
    if node.node_type() == NodeType::ELEMENT_NODE {
        let attribute = |main_thread: &mut MayRunScript<'_>, name: &[u8]| {
            let index = get_an_attribute_by_name(
                main_thread,
                node,
                BorrowedString::of(&ak::Utf16String::from_ascii(name)),
            )?;
            Some(attribute_value_at(node, index))
        };

        // 1. If target has an id attribute, set selector to the concatenation of « selector, "#", the value of the id
        //    attribute ».
        if let Some(id) = attribute(&mut main_thread, b"id") {
            return ak::Utf16String::from_units_concatenation([
                selector.as_units(),
                ak::Utf16StringUnits::Ascii(b"#"),
                id.as_units(),
            ]);
        }

        // 2. Otherwise, if target has a src attribute, set selector to the concatenation of « selector, "[src=", the
        //    value of the src attribute, "]" ».
        if let Some(src) = attribute(&mut main_thread, b"src") {
            return ak::Utf16String::from_units_concatenation([
                selector.as_units(),
                ak::Utf16StringUnits::Ascii(b"[src="),
                src.as_units(),
                ak::Utf16StringUnits::Ascii(b"]"),
            ]);
        }
    }

    // 3. Return selector.
    selector
}

/// https://dom.spec.whatwg.org/#dom-node-nodename
#[inline(always)]
pub fn node_name(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, node) = main_thread_and_node(cx, this);
    node_interface_node_name(&main_thread, node)
}

/// See [`parser::create_document_for_fragment_parsing`].
pub fn create_document_for_fragment_parsing(cx: impl OnMainThread, associated_document: &NodeCell) -> NodeRef {
    let (mut main_thread, associated_document) = may_run_script_and_node(cx, associated_document);
    parser::create_document_for_fragment_parsing(&mut main_thread, associated_document)
}

/// Whether the mode of the document is "quirks".
pub fn is_in_quirks_mode(cx: impl OnMainThread, document: &NodeCell) -> bool {
    node(cx, document).document_core().in_quirks_mode()
}

/// See [`parser::set_document_mode`].
pub fn set_document_mode(cx: impl OnMainThread, document: &NodeCell, mode: QuirksMode) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    parser::set_document_mode(&mut main_thread, document, mode);
}

/// Sets the parser cannot change the mode flag of the document.
pub fn set_parser_cannot_change_the_mode(cx: impl OnMainThread, document: &NodeCell) {
    node(cx, document)
        .document_core()
        .set_lifecycle_flag(DocumentLifecycleFlag::ParserCannotChangeTheMode, true);
}

/// See [`parser::context_element_of_contextual_fragment`].
pub fn context_element_of_contextual_fragment(cx: impl OnMainThread, node: &NodeCell) -> NodeRef {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    parser::context_element_of_contextual_fragment(&mut main_thread, node)
}

/// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
pub fn parse_html_fragment(
    cx: impl OnMainThread,
    target: &NodeCell,
    input: &ak::Utf16String,
    allow_declarative_shadow_roots: bool,
    scripting_mode: ParserScriptingMode,
    allow_fast_path: bool,
    configuration: Option<Box<SanitizerConfiguration>>,
) -> NodeRef {
    let (mut main_thread, target_node) = may_run_script_and_node(cx, target);

    parser::parse_html_fragment(
        &mut main_thread,
        target_node,
        input.as_units().into(),
        allow_declarative_shadow_roots,
        scripting_mode,
        allow_fast_path,
        configuration,
    )
}

/// https://html.spec.whatwg.org/multipage/xhtml.html#xml-fragment-parsing-algorithm
/// On failure, returns the message of the "SyntaxError" DOMException to throw.
pub fn parse_xml_fragment(
    cx: impl OnMainThread,
    target: &NodeCell,
    input: &ak::Utf16String,
) -> Result<NodeRef, String> {
    let (mut main_thread, target) = may_run_script_and_node(cx, target);
    xml_parser::parse_xml_fragment(&mut main_thread, target, input.as_units().into())
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parse-html-from-a-string
/// NB: Only a new document, which has no browsing context, is parsed this way.
pub fn parse_html_from_a_string(
    cx: impl OnMainThread,
    document: &NodeCell,
    html: &ak::Utf16String,
    configuration: Option<Box<SanitizerConfiguration>>,
) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    parser::parse_html_from_a_string(&mut main_thread, document, html, configuration);
}

/// See fragment_fast_path::try_replace_all_with_parsed_html().
pub fn replace_all_with_fast_parsed_html(cx: impl OnMainThread, element: &NodeCell, markup: &ak::Utf16String) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    fragment_fast_path::try_replace_all_with_parsed_html(&mut main_thread, element, markup.as_units().into())
}

/// The HTML fragment serialization of `node` given `serializable_shadow_roots` and `shadow_roots`, or with `outer`, the
/// serialization of the element `node` itself, which outerHTML returns.
/// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
pub fn html_fragment_serialization(
    cx: impl OnMainThread,
    node: &NodeCell,
    serializable_shadow_roots: bool,
    shadow_roots: &[&NodeCell],
    outer: bool,
) -> ak::Utf16String {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    let shadow_roots: Vec<NodeRef> = shadow_roots
        .iter()
        .map(|&shadow_root| self::node(cx, shadow_root))
        .collect();
    super::html_serialization::html_fragment_serialization_given(
        &mut main_thread,
        node,
        serializable_shadow_roots,
        &shadow_roots,
        outer,
    )
}

/// The XML serialization of `node` given `require_well_formed`, or with `children_only`, that of each of its children,
/// concatenated, as the fragment serializing algorithm steps take it.
/// https://w3c.github.io/DOM-Parsing/#dfn-xml-serialization
pub fn fragment_xml_serialization(
    cx: impl OnMainThread,
    node: &NodeCell,
    require_well_formed: bool,
    children_only: bool,
) -> Result<ak::Utf16String, XmlSerializationException> {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    super::xml_serialization::fragment_xml_serialization(&mut main_thread, node, require_well_formed, children_only)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-serializetostring
#[inline(always)]
pub fn xml_serializer_serialize_to_string(
    cx: impl OnMainThread,
    root: &NodeCell,
) -> Result<ak::Utf16String, XmlSerializationException> {
    let (mut main_thread, root) = may_run_script_and_node(cx, root);
    xml_serialization_serialize_to_string(&mut main_thread, root)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
/// NB: The algorithm only matches ASCII characters, so it runs on the UTF-8 bytes of `string` as they are.
pub fn parse_floating_point_number(string: &str) -> Option<f64> {
    crate::html::microsyntaxes::parse_floating_point_number(string.as_bytes())
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
#[inline(always)]
pub fn text_content(cx: impl OnMainThread, this: &NodeCell) -> Option<ak::Utf16String> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    node_interface_text_content(&mut main_thread, node)
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// Answers false where setting the value of an Attr node threw, whose exception `exception` then holds.
#[inline(always)]
pub fn set_text_content(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<&ak::Utf16String>,
    exception: &mut HookException,
) -> bool {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    let empty = ak::Utf16String::default();
    // SAFETY: The value lives for the call.
    let value = unsafe { string_or_empty(value.map_or(0, ak::Utf16String::raw_identity), &empty) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| node_interface_set_text_content(&mut main_thread, exception, node, value, list))
    }
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline(always)]
pub fn node_value(cx: impl OnMainThread, this: &NodeCell) -> Option<ak::Utf16String> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    node_interface_node_value(&mut main_thread, node)
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
///
/// Answers false where setting the value of an Attr node threw, whose exception `exception` then holds.
#[inline(always)]
pub fn set_node_value(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<&ak::Utf16String>,
    exception: &mut HookException,
) -> bool {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    let empty = ak::Utf16String::default();
    // SAFETY: The value lives for the call.
    let value = unsafe { string_or_empty(value.map_or(0, ak::Utf16String::raw_identity), &empty) };
    node_interface_set_node_value(&mut main_thread, exception, node, value)
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
#[inline(always)]
pub fn normalize(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // NB: The list holds the descendant exclusive Text nodes as the steps remove them.
    // SAFETY: `cx` proves the call runs on the main thread.
    unsafe { with_rooted_node_list(|nodes| normalize_node(&mut main_thread, node, nodes)) }
}

/// The namespace or prefix that locating one answered, as a string.
fn located_namespace(located: LocatedNamespace) -> Option<ak::Utf16String> {
    match located.kind {
        LocatedNamespaceKind::Null => None,
        LocatedNamespaceKind::Xml => Some(ak::Utf16String::from_ascii(XML_NAMESPACE.as_bytes())),
        LocatedNamespaceKind::Xmlns => Some(ak::Utf16String::from_ascii(XMLNS_NAMESPACE.as_bytes())),
        // SAFETY: The node keeps the string, which is live.
        LocatedNamespaceKind::String => Some(unsafe { ak::Utf16String::from_raw_borrowed(located.string) }),
    }
}

/// Runs locate a namespace for `this` using `prefix`.
/// https://dom.spec.whatwg.org/#locate-a-namespace
#[inline(always)]
fn locate_namespace(
    cx: impl OnMainThread,
    this: &NodeCell,
    prefix: Option<&ak::Utf16String>,
) -> Option<ak::Utf16String> {
    let node = node(cx, this);
    let prefix = prefix.map(BorrowedString::of);
    located_namespace(locate_a_namespace(node, prefix))
}

/// The string, or null where it is null or the empty string.
#[inline(always)]
fn null_if_empty(string: Option<&ak::Utf16String>) -> Option<&ak::Utf16String> {
    string.filter(|string| !string.is_empty())
}

/// https://dom.spec.whatwg.org/#dom-node-lookupprefix
#[inline(always)]
pub fn lookup_prefix(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
) -> Option<ak::Utf16String> {
    // 1. If namespace is null or the empty string, then return null.
    let namespace = null_if_empty(namespace)?;
    let node = node(cx, this);
    // NB: queries::lookup_prefix() runs step 2.
    located_namespace(queries_lookup_prefix(node, BorrowedString::of(namespace)))
}

/// https://dom.spec.whatwg.org/#dom-node-lookupnamespaceuri
#[inline(always)]
pub fn lookup_namespace_uri(
    cx: impl OnMainThread,
    this: &NodeCell,
    prefix: Option<&ak::Utf16String>,
) -> Option<ak::Utf16String> {
    // 1. If prefix is the empty string, then set it to null.
    // 2. Return the result of running locate a namespace for this using prefix.
    locate_namespace(cx, this, null_if_empty(prefix))
}

/// https://dom.spec.whatwg.org/#dom-node-isdefaultnamespace
#[inline(always)]
pub fn is_default_namespace(cx: impl OnMainThread, this: &NodeCell, namespace: Option<&ak::Utf16String>) -> bool {
    // 1. If namespace is the empty string, then set it to null.
    let namespace = null_if_empty(namespace);
    // 2. Let defaultNamespace be the result of running locate a namespace for this using null.
    let default_namespace = locate_namespace(cx, this, None);
    // 3. Return true if defaultNamespace is the same as namespace; otherwise false.
    default_namespace.as_ref() == namespace
}

/// https://dom.spec.whatwg.org/#dom-characterdata-data
#[inline(always)]
pub fn character_data_data(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, node) = main_thread_and_node(cx, this);
    // The data getter steps are to return this’s data.
    node.read(&main_thread).data().to_utf16_string()
}

/// The length of the CharacterData node.
/// https://dom.spec.whatwg.org/#concept-node-length
#[inline(always)]
pub fn character_data_length_in_code_units(cx: impl OnMainThread, this: &NodeCell) -> usize {
    let main_thread = MainThread::of(cx);
    node(cx, this).read(&main_thread).length()
}

/// Replaces data with node `this`, offset `offset`, count `count`, and data `data`, and answers false where that throws
/// an "IndexSizeError" DOMException. A replacement of the whole data shares `data` where `shares_data` says so.
/// https://dom.spec.whatwg.org/#concept-cd-replace
#[inline(always)]
pub fn replace_data(
    cx: impl OnMainThread,
    this: &NodeCell,
    offset: usize,
    count: usize,
    data: &ak::Utf16String,
    shares_data: bool,
) -> bool {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    let data_string = shares_data.then(|| BorrowedString::of(data));
    character_data_replace_data(&mut main_thread, node, offset, count, data.as_units(), data_string)
}

/// https://dom.spec.whatwg.org/#concept-cd-substring
///
/// Answers none where it throws an "IndexSizeError" DOMException.
#[inline(always)]
pub fn substring_data(cx: impl OnMainThread, this: &NodeCell, offset: usize, count: usize) -> Option<ak::Utf16String> {
    let (main_thread, node) = main_thread_and_node(cx, this);
    character_data_substring_data(&main_thread, node, offset, count)
}

/// Why splitting a Text node threw.
pub enum SplitTextError {
    /// An "IndexSizeError" DOMException: the offset is greater than the node's length.
    OffsetIsGreaterThanLength,
    /// An "IndexSizeError" DOMException: inserting the new node ran script that shortened the node's data.
    ReplacementOffsetOutOfRange,
}

/// https://dom.spec.whatwg.org/#dom-text-splittext
#[inline(always)]
pub fn split_text(cx: impl OnMainThread, this: &NodeCell, offset: usize) -> Result<NodeRef, SplitTextError> {
    // https://dom.spec.whatwg.org/#concept-text-split
    // 1. Let length be node’s length.
    let length = character_data_length_in_code_units(cx, this);

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if offset > length {
        return Err(SplitTextError::OffsetIsGreaterThanLength);
    }

    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // NB: split_text_after_checking_offset() runs steps 3 to 9.
    let new_node = split_text_after_checking_offset(&mut main_thread, node, offset)
        .ok_or(SplitTextError::ReplacementOffsetOutOfRange)?;
    Ok(new_node)
}

/// https://dom.spec.whatwg.org/#dom-attr-value
#[inline(always)]
pub fn attr_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, attr) = main_thread_and_node(cx, this);
    attr_core_value(
        &mut main_thread,
        attr.attr_core().expect("an Attr node has an Attr core"),
    )
}

/// https://dom.spec.whatwg.org/#dom-attr-value
///
/// Answers false where it threw, whose exception `exception` then holds.
#[inline(always)]
pub fn set_attr_value(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: ak::Utf16String,
    exception: &mut HookException,
) -> bool {
    // The value setter steps are to set an existing attribute value with this and the given value.
    let (mut main_thread, attr) = may_run_script_and_node(cx, this);
    set_an_existing_attribute_value(&mut main_thread, exception, attr, value)
}

/// Whether the node document of `this` is an HTML document.
/// https://dom.spec.whatwg.org/#html-document
pub fn is_in_html_document(cx: impl OnMainThread, this: &NodeCell) -> bool {
    node(cx, this).document_core().is_html_document()
}

/// https://dom.spec.whatwg.org/#concept-node-insert
pub fn insert(cx: impl OnMainThread, node: &NodeCell, parent: &NodeCell, child: Option<&NodeCell>) {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (node, parent, child) = (reference(node), reference(parent), child.map(reference));
    with_nodes_to_insert(&mut main_thread, node, None, |main_thread, nodes| {
        insert::insert(main_thread, node, nodes, parent, child, false);
    });
}

/// https://dom.spec.whatwg.org/#concept-node-pre-insert
///
/// Answers which DOMException to throw, if it throws one.
#[inline(always)]
pub fn pre_insert(
    cx: impl OnMainThread,
    parent: &NodeCell,
    node: &NodeCell,
    child: Option<&NodeCell>,
) -> PreInsertValidity {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, node, child) = (reference(parent), reference(node), child.map(reference));
    // NB: The validity checks run no script, so the nodes are the same before and after them.
    with_nodes_to_insert(&mut main_thread, node, None, |main_thread, nodes| {
        pre_insert_nodes(main_thread, node, parent, child, nodes)
    })
}

/// https://dom.spec.whatwg.org/#concept-node-replace
///
/// Answers which DOMException to throw, if it throws one.
#[inline(always)]
pub fn replace_child(cx: impl OnMainThread, parent: &NodeCell, node: &NodeCell, child: &NodeCell) -> PreInsertValidity {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, node, child) = (reference(parent), reference(node), reference(child));
    replace(&mut main_thread, child, node, parent)
}

/// https://dom.spec.whatwg.org/#concept-node-pre-remove
///
/// Answers false where it throws a "NotFoundError" DOMException.
#[inline(always)]
pub fn pre_remove(cx: impl OnMainThread, parent: &NodeCell, child: &NodeCell) -> bool {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, child) = (reference(parent), reference(child));
    remove_pre_remove(&mut main_thread, child, parent)
}

/// https://dom.spec.whatwg.org/#dom-childnode-remove
#[inline(always)]
pub fn remove_from_parent(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // 1. If this’s parent is null, then return.
    if node.parent().is_none() {
        return;
    }
    // 2. Remove this.
    remove(&mut main_thread, node, false);
}

/// Why cloneNode() threw.
pub enum CloneNodeError {
    /// A "NotSupportedError" DOMException: this is a shadow root.
    IsAShadowRoot,
    /// Appending a copy to its parent threw this DOMException.
    Append(PreInsertValidity),
    /// A step threw, whose exception the slot of the clone holds.
    Threw,
}

/// https://dom.spec.whatwg.org/#dom-node-clonenode
#[inline(always)]
pub fn clone_node(
    cx: impl OnMainThread,
    this: &NodeCell,
    subtree: bool,
    exception: &mut HookException,
) -> Result<NodeRef, CloneNodeError> {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);

    // 1. If this is a shadow root, then throw a "NotSupportedError" DOMException.
    if node.class_id().is_a(NodeClassId::ShadowRoot) {
        return Err(CloneNodeError::IsAShadowRoot);
    }

    // 2. Return the result of cloning a node given this with subtree set to subtree.
    // NB: Cloning a node without a document clones it into node's node document, with a null parent and a null
    //     fallbackRegistry. Deeper walks use the list to root suspended parents and their copies.
    let mut cloning = Cloning {
        exception,
        fallback_registry: None,
        document: node.document(),
    };
    // SAFETY: Guaranteed by the caller.
    let copy = unsafe {
        with_rooted_node_list(|copies| clone_a_node(&mut main_thread, &mut cloning, node, subtree, None, false, copies))
    };
    match copy {
        Ok(copy) => Ok(copy),
        Err(CloneError::Append(validity)) => Err(CloneNodeError::Append(validity)),
        Err(CloneError::Threw) => Err(CloneNodeError::Threw),
    }
}

/// Runs `method`, a method of the ParentNode or ChildNode mixin that takes nodes and strings, on `this` with `nodes`,
/// and answers which DOMException to throw, if it throws one.
///
/// # Safety
///
/// The node must be live, the nodes and strings of `nodes` live for the call.
#[inline(always)]
pub unsafe fn insert_nodes_or_strings(
    cx: impl OnMainThread,
    this: &NodeCell,
    method: NodesOrStringsMethod,
    nodes: &[NodeOrString],
) -> PreInsertValidity {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| node_mixins_insert_nodes_or_strings(&mut main_thread, node, method, nodes, list))
    }
}

/// https://dom.spec.whatwg.org/#dom-element-insertadjacentelement
///
/// Answers whether it returns `element` rather than null, or which DOMException to throw.
#[inline(always)]
pub fn insert_adjacent_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    where_: &ak::Utf16String,
    element: &NodeCell,
) -> Result<bool, PreInsertValidity> {
    // The insertAdjacentElement(where, element) method steps are to return the result of running insert adjacent, give
    // this, where, and element.
    let (mut main_thread, this) = may_run_script_and_node(cx, this);
    let element = node(cx, element);
    node_mixins_insert_adjacent(&mut main_thread, this, &BorrowedString::of(where_), element)
        .map(|inserted| inserted.is_some())
}

/// https://dom.spec.whatwg.org/#dom-element-insertadjacenttext
///
/// Answers which DOMException to throw, if it throws one.
#[inline(always)]
pub fn insert_adjacent_text(
    cx: impl OnMainThread,
    this: &NodeCell,
    where_: &ak::Utf16String,
    data: &ak::Utf16String,
) -> Result<(), PreInsertValidity> {
    let (mut main_thread, this) = may_run_script_and_node(cx, this);
    node_mixins_insert_adjacent_text(
        &mut main_thread,
        this,
        &BorrowedString::of(where_),
        BorrowedString::of(data),
    )
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub fn nonce(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    html_or_svg_element::nonce(node(cx, this))
}

/// The [[CryptographicNonce]] of the script element, where the element is nonceable.
/// https://w3c.github.io/webappsec-csp/#is-element-nonceable
pub fn cryptographic_nonce_if_nonceable(cx: impl OnMainThread, this: &NodeCell) -> Option<ak::Utf16String> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    script::cryptographic_nonce_if_nonceable(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#parser-inserted
pub fn script_element_is_parser_inserted(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    script::is_parser_inserted(&mut main_thread, element)
}

/// Whether the element is in a shadow tree whose content is that of the user agent, which the shadow tree of a use
/// element is not, as it holds clones of content of the document.
pub fn is_in_shadow_tree_with_user_agent_content(cx: impl OnMainThread, this: &NodeCell) -> bool {
    super::queries::containing_shadow_root(node(cx, this)).is_some_and(|shadow_root| {
        shadow_root.is_user_agent_internal_shadow_root()
            && shadow_root
                .host()
                .is_none_or(|host| !host.class_id().is_a(NodeClassId::SVGUseElement))
    })
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
pub fn set_nonce(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    html_or_svg_element::set_nonce(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
#[inline(always)]
pub fn tab_index(cx: impl OnMainThread, this: &NodeCell) -> i32 {
    let (main_thread, element) = main_thread_and_node(cx, this);
    html_focus::tab_index(&main_thread, element)
}

/// Whether the directionality of `this`, an element, is 'rtl'.
/// https://html.spec.whatwg.org/multipage/dom.html#the-directionality
pub fn element_directionality_is_rtl(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::directionality::directionality(&mut main_thread, element) == crate::dom::hooks::DIRECTIONALITY_RTL
}

/// The language that the text of `this`, an element, is shaped in.
/// https://html.spec.whatwg.org/multipage/dom.html#language
pub fn element_shaping_language(cx: impl OnMainThread, this: &NodeCell) -> libgfx_rust::text_layout::ShapingLanguage {
    use libgfx_rust::text_layout::ShapingLanguage;
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: Moves between disconnected parents don't drop the languages that the moved elements cached.
    if !element.is_connected() {
        crate::dom::language::invalidate_inclusive_ancestors(&mut main_thread, element);
    }
    crate::dom::language::language(&main_thread, element).map_or_else(ShapingLanguage::default, |language| {
        ShapingLanguage::from_tag(&language.to_utf16_string().to_utf16())
    })
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
pub fn canvas_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::width(&main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
pub fn canvas_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::height(&main_thread, canvas)
}

/// The canvas context mode of the canvas element, and the cell of its context, if it has one.
pub fn canvas_context(cx: impl OnMainThread, this: &NodeCell) -> (CanvasContextMode, Option<NonNull<c_void>>) {
    crate::html::html_canvas_element::context(node(cx, this))
}

/// What the canvas element keeps about its canvas in the Compositor.
pub fn canvas_presentation(cx: impl OnMainThread, this: &NodeCell) -> &CanvasPresentation {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::presentation(&mut main_thread, canvas)
}

/// Has the box of the canvas element, if it has one, paint what the element shows now.
pub fn push_canvas_paint_facts(cx: impl OnMainThread, this: &NodeCell) {
    let (main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::push_paint_facts(&main_thread, canvas);
}

/// Has the page and the captures of the canvas element show the content of its bitmap, which changed.
pub fn canvas_content_changed(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::content_changed(&mut main_thread, canvas);
}

/// Notes that the canvas element has backing storage in the Compositor behind the connection, if its page has one.
pub fn canvas_did_create_backing_storage(
    cx: impl OnMainThread,
    this: &NodeCell,
    connection: Option<&CompositorConnection>,
) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::did_create_backing_storage(&mut main_thread, canvas, connection);
}

/// Has the placeholder canvas element take the size of a frame that its OffscreenCanvas committed.
pub fn placeholder_canvas_frame_committed(cx: impl OnMainThread, this: &NodeCell, size: IntSize) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::placeholder_frame_committed(&mut main_thread, canvas, size);
}

/// Sets the canvas context mode of the canvas element, whose mode is none, and binds the context of that mode to it.
pub fn set_canvas_context(
    cx: impl OnMainThread,
    this: &NodeCell,
    mode: CanvasContextMode,
    context: Option<NonNull<c_void>>,
) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::html_canvas_element::set_context(&mut main_thread, canvas, mode, context);
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
pub fn image_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, img) = may_run_script_and_node(cx, this);
    crate::html::image::width(&mut main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
pub fn image_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, img) = may_run_script_and_node(cx, this);
    crate::html::image::height(&mut main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalwidth
pub fn image_natural_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, img) = main_thread_and_node(cx, this);
    crate::html::image::natural_width(&main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-naturalheight
pub fn image_natural_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, img) = main_thread_and_node(cx, this);
    crate::html::image::natural_height(&main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-complete
pub fn image_complete(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, img) = main_thread_and_node(cx, this);
    crate::html::image::complete(&mut main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
pub fn image_current_src(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (_, img) = main_thread_and_node(cx, this);
    crate::html::image::current_src(img)
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
pub fn focus(cx: impl OnMainThread, this: &NodeCell, prevent_scroll: bool, focus_visible: Option<bool>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    let scroll_into_view = if prevent_scroll {
        html_focus::ScrollIntoViewOnFocus::No
    } else {
        html_focus::ScrollIntoViewOnFocus::Yes
    };
    let focus_visible = match focus_visible {
        None => html_focus::RequestedFocusVisibility::Unspecified,
        Some(true) => html_focus::RequestedFocusVisibility::Visible,
        Some(false) => html_focus::RequestedFocusVisibility::NotVisible,
    };
    html_focus::focus(&mut main_thread, element, scroll_into_view, focus_visible);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-blur
pub fn blur(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // 1. The user agent should run the unfocusing steps given this.
    //    User agents may instead selectively or uniformly do nothing, for usability reasons.
    html_focus::run_unfocusing_steps(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub fn set_tab_index(cx: impl OnMainThread, this: &NodeCell, value: i32) {
    // NB: The tabIndex IDL attribute reflects the tabindex content attribute.
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    let value = ak::Utf16String::from_ascii(value.to_string().as_bytes());
    html_element::set_attribute_value(
        &mut main_thread,
        element,
        const { BorrowedString::constant("tabindex") },
        value,
    );
}

/// A part of the qualified name of an element that an attribute of Element returns.
#[derive(Clone, Copy)]
pub enum ElementNamePart {
    Namespace,
    Prefix,
    LocalName,
}

/// https://dom.spec.whatwg.org/#dom-element-namespaceuri
#[inline(always)]
pub fn element_name_part(cx: impl OnMainThread, this: &NodeCell, part: ElementNamePart) -> Option<ak::Utf16FlyString> {
    let node = node(cx, this);
    let name = node
        .element_core()
        .expect("the node is an element")
        .qualified_name()
        .parts();
    match part {
        // The namespaceURI getter steps are to return this’s namespace.
        ElementNamePart::Namespace => name.namespace().map(|namespace| namespace.to_fly_string()),
        // The prefix getter steps are to return this’s namespace prefix.
        ElementNamePart::Prefix => name.prefix().map(|prefix| prefix.to_fly_string()),
        // The localName getter steps are to return this’s local name.
        ElementNamePart::LocalName => Some(name.local_name().to_fly_string()),
    }
}

/// https://dom.spec.whatwg.org/#dom-element-tagname
#[inline(always)]
pub fn tag_name(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16FlyString {
    let node = node(cx, this);
    // The tagName getter steps are to return this’s HTML-uppercased qualified name.
    html_uppercased_qualified_name(node)
}

/// The index of the attribute that getting an attribute given `namespace` and `local_name` and the element finds, which
/// interns the strings for the lookup, as the attribute list holds interned names.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
#[inline(always)]
fn find_attribute_by_namespace_and_local_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<usize> {
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let local_name = fly_string_of(BorrowedString::of(local_name));
    let (namespace_string, local_name_string) = (
        namespace.as_ref().map(BorrowedString::of),
        BorrowedString::of(&local_name),
    );
    get_an_attribute_by_namespace_and_local_name(main_thread, element, namespace_string, local_name_string)
}

/// https://dom.spec.whatwg.org/#dom-element-getattributens
#[inline(always)]
pub fn get_attribute_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // 1. Let attr be the result of getting an attribute given namespace, localName, and this.
    // 2. If attr is null, return null.
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name)?;
    // 3. Return attr’s value.
    Some(attribute_value_at(element, index))
}

/// https://dom.spec.whatwg.org/#dom-element-hasattribute
#[inline(always)]
pub fn has_attribute(cx: impl OnMainThread, this: &NodeCell, qualified_name: &ak::Utf16String) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // 1. If this is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII lowercase.
    // 2. Return true if this has an attribute whose qualified name is qualifiedName; otherwise false.
    // NB: Getting an attribute by name runs both steps.
    get_an_attribute_by_name(&mut main_thread, element, BorrowedString::of(qualified_name)).is_some()
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributens
#[inline(always)]
pub fn has_attribute_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // 1. If namespace is the empty string, then set it to null.
    // 2. Return true if this has an attribute whose namespace is namespace and local name is localName; otherwise
    //    false.
    // NB: Getting an attribute by namespace and local name runs both steps.
    find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name).is_some()
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributes
#[inline(always)]
pub fn has_attributes(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: Script may have changed the declarations of the element's inline style since they were last written to its
    //     style attribute, which may then have to be appended first.
    synchronize_attribute(&mut main_thread, element, || true);
    // The hasAttributes() method steps are to return false if this’s attribute list is empty; otherwise true.
    !element
        .element_core()
        .expect("only an element has attributes")
        .attributes()
        .is_empty()
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenames
#[inline(always)]
pub fn get_attribute_names(cx: impl OnMainThread, this: &NodeCell) -> Vec<ak::Utf16String> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: See has_attributes().
    synchronize_attribute(&mut main_thread, element, || true);
    // The getAttributeNames() method steps are to return the qualified names of the attributes in this’s attribute
    // list, in order; otherwise a new list.
    element
        .element_core()
        .expect("only an element has attributes")
        .attributes()
        .iter()
        .map(|attribute| attribute.name().as_string().to_fly_string().into())
        .collect()
}

/// The qualified names and the values of the attributes in the element's attribute list, in order.
pub fn attribute_names_and_values(
    cx: impl OnMainThread,
    this: &NodeCell,
) -> Vec<(ak::Utf16FlyString, ak::Utf16String)> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // NB: See has_attributes().
    synchronize_attribute(&mut main_thread, element, || true);
    let attributes = element
        .element_core()
        .expect("only an element has attributes")
        .attributes();
    (0..attributes.len())
        .map(|index| {
            (
                attributes[index].name().as_string().to_fly_string(),
                attribute_value_at(element, index),
            )
        })
        .collect()
}

/// https://dom.spec.whatwg.org/#dom-element-removeattribute
#[inline(always)]
pub fn remove_attribute(cx: impl OnMainThread, this: &NodeCell, qualified_name: &ak::Utf16String) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The removeAttribute(qualifiedName) method steps are to remove an attribute given qualifiedName and this, and then
    // return undefined.
    remove_an_attribute_by_name(&mut main_thread, element, BorrowedString::of(qualified_name));
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributens
#[inline(always)]
pub fn remove_attribute_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The removeAttributeNS(namespace, localName) method steps are to remove an attribute given namespace, localName,
    // and this, and then return undefined.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let local_name = fly_string_of(BorrowedString::of(local_name));
    let (namespace_string, local_name_string) = (
        namespace.as_ref().map(BorrowedString::of),
        BorrowedString::of(&local_name),
    );
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_string, local_name_string);
}

/// Steps 2 to 6 of toggleAttribute(qualifiedName, force). The caller runs step 1 before.
/// https://dom.spec.whatwg.org/#dom-element-toggleattribute
#[inline(always)]
pub fn toggle_attribute(
    cx: impl OnMainThread,
    this: &NodeCell,
    qualified_name: &ak::Utf16String,
    force: Option<bool>,
) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    attributes_toggle_attribute(&mut main_thread, element, BorrowedString::of(qualified_name), force)
}

/// `qualified_name`, in ASCII lowercase where step 2 of setAttribute(qualifiedName, value) sets it so.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
#[inline(always)]
pub fn qualified_name_to_set(
    cx: impl OnMainThread,
    this: &NodeCell,
    qualified_name: &ak::Utf16String,
) -> ak::Utf16String {
    let element = node(cx, this);
    attributes_qualified_name_to_set(element, qualified_name)
}

/// Steps 2 and 4 to 7 of setAttribute(qualifiedName, value), with the verified value. The caller runs steps 1 and 3
/// before.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
#[inline(always)]
pub fn set_attribute(
    cx: impl OnMainThread,
    this: &NodeCell,
    qualified_name: &ak::Utf16String,
    verified_value: ak::Utf16String,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    attributes_set_attribute(
        &mut main_thread,
        element,
        BorrowedString::of(qualified_name),
        verified_value,
    );
}

/// Why setAttributeNS() threw.
pub enum SetAttributeNsError<E> {
    /// Validating and extracting the namespace and the qualified name threw the DOMException that this
    /// VALIDATE_AND_EXTRACT_* value names.
    ValidateAndExtract(u8),
    /// Getting the Trusted Types-compliant attribute value threw.
    Verify(E),
}

/// https://dom.spec.whatwg.org/#dom-element-setattributens
///
/// `verify` gets the Trusted Types-compliant attribute value, given the local name and the namespace.
#[inline(always)]
pub fn set_attribute_ns<E>(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
    verify: impl FnOnce(&ak::Utf16String, Option<&ak::Utf16String>) -> Result<ak::Utf16String, E>,
) -> Result<(), SetAttributeNsError<E>> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let qualified_name = fly_string_of(BorrowedString::of(qualified_name));

    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "attribute".
    let mut main_thread = may_run_script(cx);
    // SAFETY: The interned strings live for the call.
    let extracted = unsafe {
        validate_and_extract(
            &mut main_thread,
            namespace.as_ref().map_or(0, ak::Utf16FlyString::raw_identity),
            qualified_name.raw_identity(),
            ValidationContext::Attribute,
        )
    };
    let Some(name) = extracted.name else {
        return Err(SetAttributeNsError::ValidateAndExtract(extracted.error));
    };
    // NB: The reference to the name that validating and extracting passes on keeps its strings alive, until the
    //     strings are taken from it.
    // SAFETY: The reference is held.
    let parts = unsafe { name.as_ref() };
    let local_name = parts.local_name().to_fly_string();
    let prefix = parts.prefix().map(|prefix| prefix.to_fly_string());
    let namespace = parts.namespace().map(|namespace| namespace.to_fly_string());
    release_qualified_name(&mut main_thread, name);

    // 2. Let verifiedValue be the result of calling get Trusted Types-compliant attribute value with localName,
    //    namespace, this, and value.
    let verified_value = verify(&local_name.clone().into(), namespace.clone().map(Into::into).as_ref());
    let verified_value = verified_value.map_err(SetAttributeNsError::Verify)?;

    // 3. Set an attribute value for this using localName, verifiedValue, and also prefix and namespace.
    let element = node(cx, this);
    set_an_attribute_value(
        &mut main_thread,
        element,
        BorrowedString::of(&local_name),
        verified_value,
        prefix.as_ref().map(BorrowedString::of),
        namespace.as_ref().map(BorrowedString::of),
    );
    Ok(())
}

/// The content attribute of an element that an IDL attribute reflects, whose namespace is null: the raw word of its
/// interned local name, which lives for as long as the program does.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReflectedAttribute(usize);

impl ReflectedAttribute {
    /// The content attribute of `local_name`, a constant: a short string, or a static string.
    pub const fn new(local_name: &str) -> Self {
        Self(ak::utf16_constant_fly_string_raw(local_name).expect("the local name is a constant fly string"))
    }

    /// The raw word of the interned local name.
    #[inline(always)]
    pub const fn raw(self) -> usize {
        self.0
    }

    /// # Safety
    ///
    /// `raw` must be the raw word of a ReflectedAttribute.
    #[inline(always)]
    pub const unsafe fn from_raw(raw: usize) -> Self {
        Self(raw)
    }

    #[inline(always)]
    fn local_name(self) -> BorrowedString<'static> {
        // SAFETY: The interned local name lives for as long as the program does.
        unsafe { BorrowedString::from_raw(self.0) }
    }
}

/// The index of the element's content attribute `attribute` in its attribute list, if it has one: "get the content
/// attribute", which gets an attribute given null, the local name and the element.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
fn get_the_content_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: ReflectedAttribute,
) -> Option<usize> {
    get_an_attribute_by_namespace_and_local_name(main_thread, element, None, attribute.local_name())
}

/// The getter steps of an IDL attribute of type DOMString that reflects the element's content attribute `attribute`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn reflected_attribute(cx: impl OnMainThread, this: &NodeCell, attribute: ReflectedAttribute) -> ak::Utf16String {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // 1. Let element be the result of running this's get the element.
    // 2. Let contentAttributeValue be the result of running this's get the content attribute.
    let index = get_the_content_attribute(&mut main_thread, element, attribute);
    // 5. If contentAttributeValue is null, then return the empty string.
    // 6. Return contentAttributeValue.
    index.map_or_else(ak::Utf16String::default, |index| attribute_value_at(element, index))
}

/// Whether the element has its content attribute `attribute`, which the getter steps of a reflected IDL attribute of
/// type boolean return.
#[inline(always)]
pub fn has_reflected_attribute(cx: impl OnMainThread, this: &NodeCell, attribute: ReflectedAttribute) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    get_the_content_attribute(&mut main_thread, element, attribute).is_some()
}

/// Calls `callback` with the value of the element's content attribute `attribute`, if it has one, for the getter steps
/// of a reflected IDL attribute that parse the value.
///
/// # Safety
///
/// `callback` must not change the attributes of the element, which it borrows the value from.
#[inline(always)]
pub unsafe fn with_reflected_attribute_value<R>(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: ReflectedAttribute,
    callback: impl FnOnce(Option<&StringField>) -> R,
) -> R {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let Some(index) = get_the_content_attribute(&mut main_thread, element, attribute) else {
        return callback(None);
    };
    let core = element.element_core().expect("only an element has attributes");
    callback(Some(core.attributes()[index].value()))
}

/// The setter steps of an IDL attribute of type DOMString that reflects the element's content attribute `attribute`,
/// which set the content attribute to the given value.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn set_reflected_attribute(
    cx: impl OnMainThread,
    this: &NodeCell,
    attribute: ReflectedAttribute,
    value: ak::Utf16String,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // If a reflected IDL attribute has the type DOMString, then its setter steps are to run this's set the content
    // attribute with the given value.
    set_an_attribute_value(&mut main_thread, element, attribute.local_name(), value, None, None);
}

/// "Delete the content attribute" `attribute` of the element, which removes an attribute given null, the local name
/// and the element.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn remove_reflected_attribute(cx: impl OnMainThread, this: &NodeCell, attribute: ReflectedAttribute) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, None, attribute.local_name());
}

/// The start of the cell of the element's NamedNodeMap, or none while it has none.
#[inline(always)]
pub fn attribute_map(cx: impl OnMainThread, this: &NodeCell) -> Option<NonNull<c_void>> {
    let element = node(cx, this);
    element.attribute_map_cell().map(NonNull::cast)
}

/// Has the element, which has no NamedNodeMap, keep `map`.
///
/// # Safety
///
/// `map` must be the start of the live cell of a NamedNodeMap of the element.
pub unsafe fn set_attribute_map(cx: impl OnMainThread, this: &NodeCell, map: NonNull<c_void>) {
    let element = node(cx, this);
    // SAFETY: Guaranteed by the caller. A map is a cell like a node, which a compressed pointer names alike.
    let map = compress(unsafe { map.cast::<NodeCell>().as_ref() });
    element
        .element_core()
        .expect("only an element has a NamedNodeMap")
        .data()
        .ensure_attribute_map()
        .set(map.compressed());
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenode
#[inline(always)]
pub fn get_attribute_node(cx: impl OnMainThread, this: &NodeCell, qualified_name: &ak::Utf16String) -> Option<NodeRef> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The getAttributeNode(qualifiedName) method steps are to return the result of getting an attribute given
    // qualifiedName and this.
    let index = get_an_attribute_by_name(&mut main_thread, element, BorrowedString::of(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, GetOrRemove::Get)?;
    Some(attr)
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenodens
#[inline(always)]
pub fn get_attribute_node_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<NodeRef> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    // The getAttributeNodeNS(namespace, localName) method steps are to return the result of getting an attribute given
    // namespace, localName, and this.
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, GetOrRemove::Get)?;
    Some(attr)
}

pub use super::attr::SetAnAttributeResult;

/// https://dom.spec.whatwg.org/#dom-element-setattributenode
///
/// Answers the old attribute, or why it threw, where a step threw the exception that `exception` then
/// holds.
#[inline(always)]
pub fn set_attribute_node(
    cx: impl OnMainThread,
    this: &NodeCell,
    attr: &NodeCell,
    exception: &mut HookException,
) -> Result<Option<NodeRef>, SetAnAttributeResult> {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (element, attr) = (reference(this), reference(attr));
    // The setAttributeNode(attr) and setAttributeNodeNS(attr) methods steps are to return the result of setting an
    // attribute given attr and this.
    let old_attr = set_an_attribute_node(&mut main_thread, exception, attr, element)?;
    Ok(old_attr)
}

#[inline(always)]
pub fn named_node_map_element(map: &NamedNodeMapCore) -> &NodeCell {
    // SAFETY: The map keeps its element alive.
    unsafe { decompress(map.element()).as_ref() }
}

pub fn named_node_map_supported_property_names(cx: impl OnMainThread, element: &NodeCell) -> Vec<Utf16FlyString> {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    attr_named_node_map_supported_property_names(&mut main_thread, element)
}

/// The size of the attribute list of the element whose NamedNodeMap the bindings run on.
/// https://dom.spec.whatwg.org/#dom-namednodemap-length
#[inline(always)]
pub fn attribute_list_size(cx: impl OnMainThread, element: &NodeCell) -> usize {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    // NB: Script may have changed the declarations of the element's inline style since they were last written to its
    //     style attribute, which may then have to be appended first.
    synchronize_attribute(&mut main_thread, element, || true);
    element
        .element_core()
        .expect("only an element has attributes")
        .attributes()
        .len()
}

/// https://dom.spec.whatwg.org/#dom-namednodemap-item
#[inline(always)]
pub fn named_node_map_item(cx: impl OnMainThread, element: &NodeCell, index: u32) -> Option<NodeRef> {
    let (mut main_thread, element_ref) = main_thread_and_node(cx, element);
    let attr = attr_named_node_map_item(&mut main_thread, element_ref, index as usize)?;
    Some(attr)
}

/// The Attr node of the attribute that removing an attribute given `qualified_name` and the element removes, if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
#[inline(always)]
pub fn remove_attribute_node_by_name(
    cx: impl OnMainThread,
    element: &NodeCell,
    qualified_name: &ak::Utf16String,
) -> Option<NodeRef> {
    let (mut main_thread, element_ref) = may_run_script_and_node(cx, element);
    let index = get_an_attribute_by_name(&mut main_thread, element_ref, BorrowedString::of(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(attr)
}

/// The Attr node of the attribute that removing an attribute given `namespace`, `local_name` and the element removes,
/// if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
#[inline(always)]
pub fn remove_attribute_node_by_namespace_and_local_name(
    cx: impl OnMainThread,
    element: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<NodeRef> {
    let (mut main_thread, element_ref) = may_run_script_and_node(cx, element);
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element_ref, namespace, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(attr)
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributenode
///
/// Answers false where it throws a "NotFoundError" DOMException.
#[inline(always)]
pub fn remove_attribute_node(cx: impl OnMainThread, this: &NodeCell, attr: &NodeCell) -> bool {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (element, attr) = (reference(this), reference(attr));
    let core = attr.attr_core().expect("the node is an Attr node");

    // 1. If this’s attribute list does not contain attr, then throw a "NotFoundError" DOMException.
    if core.owner_element() != Some(element) {
        return false;
    }
    // NB: The attribute list holds attr's attribute, whose Attr node attr is, under attr's namespace and local name.
    let name = core.qualified_name().parts();
    let (namespace, local_name) = (
        name.namespace().map(BorrowedString::of),
        BorrowedString::of(name.local_name()),
    );
    let Some(index) = get_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name)
    else {
        return false;
    };

    // 2. Remove attr.
    remove_an_attribute(&mut main_thread, element, index);

    // 3. Return attr.
    true
}

/// https://dom.spec.whatwg.org/#dom-nonelementparentnode-getelementbyid
#[inline(always)]
pub fn get_element_by_id(cx: impl OnMainThread, this: &NodeCell, element_id: &ak::Utf16String) -> Option<NodeRef> {
    let node = node(cx, this);
    // The getElementById(elementId) method steps are to return the result of getting an element by ID given this and
    // elementId.
    get_an_element_by_id(node, element_id.as_units())
}

/// https://dom.spec.whatwg.org/#dom-parentnode-queryselector
pub fn query_selector(
    cx: impl OnMainThread,
    this: &NodeCell,
    selectors: &ak::Utf16String,
) -> Result<Option<NodeRef>, InvalidSelectors> {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // The querySelector(selectors) method steps are to return the first result of running scope-match a selectors
    // string selectors against this, if the result is not an empty list; otherwise null.
    let element = selector_query::query_selector(&mut main_thread, node, selectors)?;
    Ok(element)
}

/// Runs `steps` with the elements that querySelectorAll() returns the static result of, which stay alive for the call.
/// https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall
pub fn with_query_selector_all<R>(
    cx: impl OnMainThread,
    this: &NodeCell,
    selectors: &ak::Utf16String,
    steps: impl FnOnce(&RootedNodes<'_>) -> R,
) -> Result<R, InvalidSelectors> {
    let (mut main_thread, node) = may_run_script_and_node(cx, this);
    // The querySelectorAll(selectors) method steps are to return the static result of running scope-match a selectors
    // string selectors against this.
    selector_query::with_query_selector_all(&mut main_thread, node, selectors, steps)
}

/// https://dom.spec.whatwg.org/#dom-element-matches
pub fn matches(cx: impl OnMainThread, this: &NodeCell, selectors: &ak::Utf16String) -> Result<bool, InvalidSelectors> {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    selector_query::matches(&mut main_thread, element, selectors)
}

/// https://dom.spec.whatwg.org/#dom-element-closest
pub fn closest(
    cx: impl OnMainThread,
    this: &NodeCell,
    selectors: &ak::Utf16String,
) -> Result<Option<NodeRef>, InvalidSelectors> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let found = selector_query::closest(&mut main_thread, element, selectors)?;
    Ok(found)
}

/// https://dom.spec.whatwg.org/#dom-document-doctype
#[inline(always)]
pub fn doctype(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The doctype getter steps are to return the child of this that is a doctype; otherwise null.
    node.children()
        .find(|child| child.node_type() == NodeType::DOCUMENT_TYPE_NODE)
}

/// https://dom.spec.whatwg.org/#dom-document-documentelement
#[inline(always)]
pub fn document_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let node = node(cx, this);
    // The documentElement getter steps are to return this’s document element.
    // NB: The document element of a document is the element whose parent is that document, if it exists; otherwise
    //     null.
    node.children().find(|child| child.is_element())
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-head
pub fn document_head(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    // The head attribute, on getting, must return the head element of the document (a head element or null).
    crate::html::title::head_element(node(cx, this))
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGDocument__rootElement
pub fn document_root_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    document_element(cx, this).filter(|element| element.class_id().is_a(NodeClassId::SVGSVGElement))
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreen
pub fn document_fullscreen(cx: impl OnMainThread, this: &NodeCell) -> bool {
    // The fullscreen getter steps are to return false if this's fullscreen element is null, and true otherwise.
    fullscreen::fullscreen_element(node(cx, this)).is_some()
}

/// The document of `node`, a document or a shadow root, and whether `node` is a shadow root whose host is not
/// connected.
fn document_of_document_or_shadow_root(node: NodeRef) -> (NodeRef, bool) {
    if node.is_document() {
        return (node, false);
    }
    (node.document(), !node.host().is_some_and(NodeRef::is_connected))
}

/// https://fullscreen.spec.whatwg.org/#dom-document-fullscreenelement
pub fn fullscreen_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let this_node = node(cx, this);
    let (document, is_shadow_root_of_disconnected_host) = document_of_document_or_shadow_root(this_node);

    // 1. If this is a shadow root and its host is not connected, then return null.
    if is_shadow_root_of_disconnected_host {
        return None;
    }

    // 2. Let candidate be the result of retargeting fullscreen element against this.
    // NB: ShadowRoot does not have its own top layer. But the algorithm says to get the fullscreen element from the
    //     top layer, so it's grabbed from this' document.
    let candidate = retarget_node(fullscreen::fullscreen_element(document)?, this_node);

    // 3. If candidate and this are in the same tree, then return candidate.
    // 4. Return null.
    (candidate.root() == this_node.root()).then_some(candidate)
}

/// The Picture-in-Picture element of the node document of `this`, which is not retargeted against anything.
pub fn picture_in_picture_element_of_document(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    node(cx, this).document().document_core().picture_in_picture_element()
}

/// Sets the Picture-in-Picture element of `this`, a document, to the video element, or to none.
pub fn set_picture_in_picture_element(cx: impl OnMainThread, this: &NodeCell, element: Option<&NodeCell>) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    let element = element.map(|element| NodeRef::from_cell(element, &main_thread));
    crate::html::media_presentation::set_picture_in_picture_element(&mut main_thread, document, element);
}

/// https://w3c.github.io/picture-in-picture/#dom-documentorshadowroot-pictureinpictureelement
pub fn picture_in_picture_element(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let this_node = node(cx, this);
    let (document, is_shadow_root_of_disconnected_host) = document_of_document_or_shadow_root(this_node);

    // 1. If this is a shadow root and its host is not connected, return null and abort these steps.
    if is_shadow_root_of_disconnected_host {
        return None;
    }

    // 2. Let candidate be the result of retargeting Picture-in-Picture element against this.
    // NB: Only a document has its Picture-in-Picture element set, so this retargets the one of this' document.
    let candidate = retarget_node(document.document_core().picture_in_picture_element()?, this_node);

    // 3. If candidate and this are in the same tree, return candidate and abort these steps.
    if candidate.root() == this_node.root() {
        return Some(candidate);
    }

    // AD-HOC: An element that was never inserted into this document is not in its tree, but the spec intends to
    //         return it all the same. This adds the step proposed in
    //         https://github.com/w3c/picture-in-picture/pull/253.
    // If this is a Document and candidate's node document is this, return candidate.
    if this_node.is_document() && candidate.document() == this_node {
        return Some(candidate);
    }

    // 4. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#document-base-url
pub fn document_base_url(cx: impl OnMainThread, document: &NodeCell) -> liburl_rust::Url {
    node(cx, document).document_object().base_url()
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#fallback-base-url
pub fn document_fallback_base_url(cx: impl OnMainThread, document: &NodeCell) -> liburl_rust::Url {
    node(cx, document).document_object().fallback_base_url()
}

/// https://html.spec.whatwg.org/multipage/browsers.html#determining-the-creation-sandboxing-flags
pub fn determine_the_creation_sandboxing_flags(
    cx: impl OnMainThread,
    browsing_context: BrowsingContextRef,
    embedder: Option<&NodeCell>,
) -> SandboxingFlagSet {
    browsing_context::determine_the_creation_sandboxing_flags(
        browsing_context,
        embedder.map(|embedder| node(cx, embedder)),
    )
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-active
pub fn make_active(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    document_activation::make_active(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#completely-finish-loading
pub fn completely_finish_loading(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    document_activation::completely_finish_loading(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#fully-active
#[inline]
pub fn document_is_fully_active(cx: impl OnMainThread, document: &NodeCell) -> bool {
    super::document::is_fully_active(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/document-lifecycle.html#completely-loaded
pub fn document_is_completely_loaded(cx: impl OnMainThread, document: &NodeCell) -> bool {
    crate::html::fragment_scrolling::is_completely_loaded(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#node-navigable
#[inline]
pub fn document_node_navigable(cx: impl OnMainThread, document: &NodeCell) -> Option<NavigableRef> {
    node_navigable(node(cx, document)).map(|navigable| *navigable)
}

pub fn set_document_navigable_awaiting_activation(
    cx: impl OnMainThread,
    document: &NodeCell,
    navigable: LocalNavigableRef,
) {
    let (main_thread, document) = main_thread_and_node(cx, document);
    document
        .document_core()
        .navigable_awaiting_activation()
        .set(&main_thread, Some(navigable));
}

/// The navigable that the document will be the active document of, while a navigation is creating it.
pub fn document_navigable_awaiting_activation(cx: impl OnMainThread, document: &NodeCell) -> Option<NavigableRef> {
    node(cx, document)
        .document_core()
        .navigable_awaiting_activation()
        .get()
        .map(|navigable| *navigable)
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#ancestor-navigables
pub fn document_ancestor_navigables(cx: impl OnMainThread, document: &NodeCell) -> Vec<ForeignCellRoot> {
    super::document::ancestor_navigables(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#descendant-navigables
pub fn document_descendant_navigables(cx: impl OnMainThread, document: &NodeCell) -> Vec<ForeignCellRoot> {
    super::document::descendant_navigables(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#printing-steps
pub fn document_run_the_printing_steps(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    run_the_printing_steps(&mut main_thread, document);
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#document-tree-child-navigables
pub fn document_document_tree_child_navigables(cx: impl OnMainThread, document: &NodeCell) -> Vec<ForeignCellRoot> {
    super::document::document_tree_child_navigables(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/dom.html#cookie-averse-document-object
pub fn document_is_cookie_averse(cx: impl OnMainThread, document: &NodeCell) -> bool {
    super::document::is_cookie_averse(node(cx, document))
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
pub fn document_browsing_context(cx: impl OnMainThread, document: &NodeCell) -> Option<BrowsingContextRef> {
    node(cx, document).document_core().browsing_context()
}

pub fn document_has_browsing_context(cx: impl OnMainThread, document: &NodeCell) -> bool {
    node(cx, document).document_core().has_browsing_context()
}

/// Has `this` paint again, and asks for a frame that shows it.
pub fn set_needs_repaint(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    crate::dom::layout_invalidation::set_needs_repaint(&mut main_thread, node);
}

/// Asks for a frame that shows what changed in the painting of `document`.
pub fn request_frame_for_pending_repaint(cx: impl OnMainThread, document: &NodeCell) {
    crate::dom::document::request_frame_for_pending_repaint(node(cx, document));
}

/// https://html.spec.whatwg.org/multipage/interaction.html#has-focus-steps
pub fn document_has_focus(cx: impl OnMainThread, document: &NodeCell) -> bool {
    crate::html::focus::has_focus(node(cx, document))
}

/// Whether `element` is focused and is a descendant of `canvas`, a canvas element.
/// https://html.spec.whatwg.org/multipage/canvas.html#draw-focus-if-needed
pub fn is_focused_descendant_of_canvas(cx: impl OnMainThread, canvas: &NodeCell, element: &NodeCell) -> bool {
    let (canvas, element) = (node(cx, canvas), node(cx, element));
    html_focus::focused_area(element.document()) == Some(element)
        && element.ancestors().any(|ancestor| ancestor == canvas)
}

/// https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
pub fn document_active_sandboxing_flag_set(cx: impl OnMainThread, document: &NodeCell) -> SandboxingFlagSet {
    node(cx, document).document_core().active_sandboxing_flag_set()
}

/// https://dom.spec.whatwg.org/#dom-document-compatmode
pub fn document_compat_mode(cx: impl OnMainThread, this: &NodeCell) -> &'static str {
    // The compatMode getter steps are to return "BackCompat" if this's mode is "quirks"; otherwise "CSS1Compat".
    if node(cx, this).document_core().in_quirks_mode() {
        "BackCompat"
    } else {
        "CSS1Compat"
    }
}

/// The script element that the document's currentScript returns, and whether it is an HTML script element rather
/// than an SVG one.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-currentscript
#[inline(always)]
pub fn document_current_script(cx: impl OnMainThread, this: &NodeCell) -> Option<(NodeRef, bool)> {
    let node = node(cx, this);
    let script = node.document_core().current_script()?;
    let is_html_script = script
        .element_core()
        .expect("a script is an element")
        .qualified_name()
        .parts()
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
    Some((script, is_html_script))
}

/// https://dom.spec.whatwg.org/#dom-document-createdocumentfragment
#[inline(always)]
pub fn create_document_fragment(cx: impl OnMainThread, this: &NodeCell) -> NodeRef {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createDocumentFragment() method steps are to return a new DocumentFragment node whose node document is
    // this.

    node_objects_create_document_fragment(&mut main_thread, document)
}

/// https://dom.spec.whatwg.org/#dom-document-createtextnode
#[inline(always)]
pub fn create_text_node(cx: impl OnMainThread, this: &NodeCell, data: ak::Utf16String) -> NodeRef {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createTextNode(data) method steps are to return a new Text node whose data is data and node document is
    // this.

    create_text(&mut main_thread, document, data)
}

/// https://dom.spec.whatwg.org/#dom-document-createcomment
#[inline(always)]
pub fn create_comment(cx: impl OnMainThread, this: &NodeCell, data: ak::Utf16String) -> NodeRef {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createComment(data) method steps are to return a new Comment node whose data is data and node document is
    // this.

    node_objects_create_comment(&mut main_thread, document, data)
}

/// Why createCDATASection() threw.
pub enum CreateCDATASectionError {
    /// A "NotSupportedError" DOMException: this is an HTML document.
    IsAnHTMLDocument,
    /// An "InvalidCharacterError" DOMException: data contains "]]>".
    InvalidData,
}

/// https://dom.spec.whatwg.org/#dom-document-createcdatasection
#[inline(always)]
pub fn create_cdata_section(
    cx: impl OnMainThread,
    this: &NodeCell,
    data: ak::Utf16String,
) -> Result<NodeRef, CreateCDATASectionError> {
    let (mut main_thread, document) = main_thread_and_node(cx, this);

    // 1. If this is an HTML document, then throw a "NotSupportedError" DOMException.
    if document.document_core().is_html_document() {
        return Err(CreateCDATASectionError::IsAnHTMLDocument);
    }

    // 2. If data contains the string "]]>", then throw an "InvalidCharacterError" DOMException.
    if units_contain_ascii_string(data.as_units(), "]]>") {
        return Err(CreateCDATASectionError::InvalidData);
    }

    // 3. Return a new CDATASection node with its data set to data and node document set to this.
    let section = node_objects_create_cdata_section(&mut main_thread, document, data);
    Ok(section)
}

/// Why createProcessingInstruction() threw.
pub enum CreateProcessingInstructionError {
    /// An "InvalidCharacterError" DOMException: target does not match the Name production.
    InvalidTarget,
    /// An "InvalidCharacterError" DOMException: data contains "?>".
    InvalidData,
}

/// https://dom.spec.whatwg.org/#dom-document-createprocessinginstruction
#[inline(always)]
pub fn create_processing_instruction(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: &ak::Utf16String,
    data: ak::Utf16String,
) -> Result<NodeRef, CreateProcessingInstructionError> {
    // 1. If target does not match the Name production, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_name(target.as_units()) {
        return Err(CreateProcessingInstructionError::InvalidTarget);
    }

    // 2. If data contains the string "?>", then throw an "InvalidCharacterError" DOMException.
    if units_contain_ascii_string(data.as_units(), "?>") {
        return Err(CreateProcessingInstructionError::InvalidData);
    }

    // 3. Return a new ProcessingInstruction node, with target set to target, data set to data, and node document set
    //    to this.
    // NB: A processing instruction keeps its target as an interned string.
    let target = fly_string_of(BorrowedString::of(target));
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    let processing_instruction = node_objects_create_processing_instruction(&mut main_thread, document, data, target);
    Ok(processing_instruction)
}

/// https://dom.spec.whatwg.org/#dom-document-createattribute
///
/// Answers none where it throws an "InvalidCharacterError" DOMException.
#[inline(always)]
pub fn create_attribute(cx: impl OnMainThread, this: &NodeCell, local_name: &ak::Utf16String) -> Option<NodeRef> {
    // 1. If localName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !qualified_name_is_valid_attribute_local_name(local_name.as_units()) {
        return None;
    }

    let (mut main_thread, document) = main_thread_and_node(cx, this);

    // 2. If this is an HTML document, then set localName to localName in ASCII lowercase.
    // NB: The parts of a qualified name are interned strings.
    let local_name = match document.document_core().is_html_document() {
        true => fly_string_of(BorrowedString::of(&local_name.to_ascii_lowercase())),
        false => fly_string_of(BorrowedString::of(local_name)),
    };

    // 3. Return a new attribute whose local name is localName and node document is this.
    // SAFETY: The interned string lives for the call.
    let name = unsafe { ensure_qualified_name(&mut main_thread, local_name.raw_identity(), 0, 0) };
    let attr = create_attr(&mut main_thread, document, name, ak::Utf16String::default(), None);
    Some(attr)
}

/// https://dom.spec.whatwg.org/#dom-document-createattributens
///
/// Answers the VALIDATE_AND_EXTRACT_* value that names the DOMException it throws, if it throws one.
#[inline(always)]
pub fn create_attribute_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
) -> Result<NodeRef, u8> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let qualified_name = fly_string_of(BorrowedString::of(qualified_name));

    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "attribute".
    let mut main_thread = MainThread::of(cx);
    // SAFETY: The interned strings live for the call.
    let extracted = unsafe {
        validate_and_extract(
            &mut main_thread,
            namespace.as_ref().map_or(0, ak::Utf16FlyString::raw_identity),
            qualified_name.raw_identity(),
            ValidationContext::Attribute,
        )
    };
    let Some(name) = extracted.name else {
        return Err(extracted.error);
    };

    // 2. Return a new attribute whose namespace is namespace, namespace prefix is prefix, local name is localName, and
    //    node document is this.
    let document = node(cx, this);
    // NB: The reference to the name that validating and extracting passes on passes to the attribute.
    let attr = create_attr(&mut main_thread, document, name, ak::Utf16String::default(), None);
    Ok(attr)
}

/// Run the steps of a [CEReactions] construct. Pop the queue and invoke its reactions even when the steps
/// return an exception. https://html.spec.whatwg.org/multipage/custom-elements.html#cereactions
#[inline(always)]
pub fn with_custom_element_reactions<R>(cx: impl OnMainThread, original_steps: impl FnOnce() -> R) -> R {
    // 1. Push a new element queue onto this object's relevant agent's custom element reactions stack.
    let queue = custom_element_reactions::push_element_queue(&mut may_run_script(cx));

    // 2. Run the originally-specified steps for this construct, catching any exceptions.
    let value_or_exception = original_steps();

    // 3. Let queue be the result of popping from this object's relevant agent's custom element reactions stack.
    // 4. Invoke custom element reactions in queue.
    custom_element_reactions::pop_element_queue_and_invoke_reactions(&mut may_run_script(cx), queue);

    // 5. If an exception was thrown by the original steps, rethrow exception.
    // 6. If a value value was returned from the original steps, return value.
    value_or_exception
}

/// Steps 1 to 5 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
///
/// Returns false if step 1 returns.
pub fn begin_upgrading_an_element(
    cx: impl OnMainThread,
    element: &NodeCell,
    definition: CustomElementDefinition,
) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    custom_element_algorithms::begin_upgrading_an_element(&mut main_thread, element, definition)
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-registry
pub fn look_up_a_custom_element_registry(cx: impl OnMainThread, node: &NodeCell) -> Option<CustomElementRegistry> {
    custom_element_registry::look_up_a_custom_element_registry(self::node(cx, node))
}

/// https://html.spec.whatwg.org/multipage/document-sequences.html#the-rules-for-choosing-a-navigable
pub fn choose_a_navigable(
    cx: impl OnMainThread,
    navigable: LocalNavigableRef,
    name: &ak::Utf16String,
    no_opener: bool,
    hints: &WebViewHints,
) -> (Option<NavigableRef>, WindowType) {
    let mut main_thread = may_run_script(cx);
    navigable.choose_a_navigable(&mut main_thread, name, no_opener, ActivateTab::Yes, hints)
}

/// Navigates `navigable` to `url` using `source_document`. Can run script.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
pub fn navigate(
    cx: impl OnMainThread,
    navigable: NavigableRef,
    url: &liburl_rust::Url,
    source_document: &NodeCell,
    params: &NavigateParams,
) -> Result<(), SecurityError> {
    let (mut main_thread, source_document) = may_run_script_and_node(cx, source_document);
    html_navigable::navigate(&mut main_thread, navigable, url, Some(source_document), params)
}

/// Can run script.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#set-the-ongoing-navigation
pub fn set_the_ongoing_navigation(
    cx: impl OnMainThread,
    navigable: LocalNavigableRef,
    new_value: Option<OngoingNavigation>,
) {
    navigable.set_the_ongoing_navigation(&mut may_run_script(cx), new_value);
}

/// Can run script. Stops the ongoing navigation, but leaves load events delayed for the document that replaces its.
pub fn replace_ongoing_navigation(
    cx: impl OnMainThread,
    navigable: LocalNavigableRef,
    navigation_id: &ak::Utf16String,
) {
    navigable.replace_ongoing_navigation(&mut may_run_script(cx), navigation_id);
}

/// Runs script.
/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
pub fn check_if_unloading_is_canceled_without_a_prompt(cx: impl OnMainThread, navigable: LocalNavigableRef) -> bool {
    navigable.check_if_unloading_is_canceled_without_a_prompt(&mut may_run_script(cx))
}

/// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#will-lazy-load-element-steps
pub fn will_lazy_load_element(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    lazy_loading_element::will_lazy_load_element(&mut main_thread, element)
}

pub fn stop_lazy_loading(cx: impl OnMainThread, iframe: &NodeCell) {
    let (mut main_thread, iframe) = main_thread_and_node(cx, iframe);
    iframe::stop_lazy_loading(&mut main_thread, iframe);
}

/// Runs script.
/// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#iframe-load-event-steps
pub fn run_iframe_load_event_steps(cx: impl OnMainThread, iframe: &NodeCell) {
    let (mut main_thread, iframe) = may_run_script_and_node(cx, iframe);
    iframe::run_iframe_load_event_steps(&mut main_thread, iframe);
}

pub fn document_cross_process_id(cx: impl OnMainThread, document: &NodeCell) -> CrossProcessId {
    html_navigable::document_cross_process_id(node(cx, document))
}

/// Runs "the end" for `document`, which the user agent acts as if it had stopped parsing. Can run script.
/// https://html.spec.whatwg.org/multipage/parsing.html#the-end
pub fn run_the_end_without_an_html_parser(cx: impl OnMainThread, document: &NodeCell) {
    the_end::run_the_end_without_an_html_parser(&mut MayRunScript::of(cx), document);
}

/// Runs the focusing steps for `new_focus_target`, without a focus trigger or options.
/// https://html.spec.whatwg.org/multipage/interaction.html#focusing-steps
pub fn run_focusing_steps(
    cx: impl OnMainThread,
    new_focus_target: Option<&NodeCell>,
    fallback_target: Option<&NodeCell>,
) {
    let mut main_thread = may_run_script(cx);
    let new_focus_target = new_focus_target.map(|target| NodeRef::from_cell(target, &main_thread));
    let fallback_target = fallback_target.map(|target| NodeRef::from_cell(target, &main_thread));
    html_focus::run_focusing_steps(
        &mut main_thread,
        new_focus_target,
        fallback_target,
        html_focus::FocusTrigger::Other,
        html_focus::ScrollIntoViewOnFocus::Yes,
        html_focus::RequestedFocusVisibility::Unspecified,
    );
}

pub fn set_custom_element_registry_of_document(
    cx: impl OnMainThread,
    document: &NodeCell,
    registry: CustomElementRegistry,
) {
    custom_element_registry::set_custom_element_registry_of_document(node(cx, document), Some(registry));
}

/// https://wicg.github.io/scroll-to-text-fragment/#document-text-directive-user-activation
pub fn set_text_directive_user_activation(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    fragment_scrolling::set_text_directive_user_activation(&mut main_thread, document);
}

/// Runs the shared declarative refresh steps for the value of a `Refresh` header.
/// https://html.spec.whatwg.org/multipage/semantics.html#shared-declarative-refresh-steps
pub fn shared_declarative_refresh_steps(cx: impl OnMainThread, document: &NodeCell, input: &ak::Utf16String) {
    declarative_refresh::shared_declarative_refresh_steps(node(cx, document), input.as_units(), None);
}

/// Whether those steps are going to navigate the document.
pub fn document_has_scheduled_refresh(cx: impl OnMainThread, document: &NodeCell) -> bool {
    node(cx, document).document_core().active_refresh_timer.is_set()
}

/// The custom element definition of `element`, if it has one.
pub fn custom_element_definition_of_element(
    cx: impl OnMainThread,
    element: &NodeCell,
) -> Option<CustomElementDefinition> {
    custom_element_registry::custom_element_definition(node(cx, element))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
pub fn look_up_a_custom_element_definition_of_element(
    cx: impl OnMainThread,
    element: &NodeCell,
) -> Option<CustomElementDefinition> {
    let element = node(cx, element);
    let core = element.element_core().expect("an element has an element core");
    let registry = custom_element_registry::look_up_a_custom_element_registry(element);
    custom_element_registry::look_up_a_custom_element_definition(registry, core.qualified_name().parts(), None)
}

/// https://dom.spec.whatwg.org/#concept-element-is-value
pub fn is_value(cx: impl OnMainThread, element: &NodeCell) -> Option<ak::Utf16FlyString> {
    custom_element_registry::is_value(node(cx, element))
}

/// https://dom.spec.whatwg.org/#concept-element-custom-element-state
pub fn custom_element_state(cx: impl OnMainThread, element: &NodeCell) -> CustomElementState {
    element::custom_element_state(node(cx, element))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#attached-internals
pub fn attached_internals(cx: impl OnMainThread, element: &NodeCell) -> Option<NonNull<c_void>> {
    html_element::attached_internals(node(cx, element))
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#attached-internals
pub fn set_attached_internals(cx: impl OnMainThread, element: &NodeCell, internals: NonNull<c_void>) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    ensure_rare_extras(&mut main_thread, element)
        .ensure_rarer()
        .attached_internals
        .set(internals);
}

/// Step 9.2 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub fn precustomize_an_element(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    custom_element_algorithms::precustomize_an_element(&mut main_thread, element);
}

/// The steps of upgrading an element where the steps that construct it threw an exception, but for rethrowing it.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub fn fail_to_upgrade_an_element(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    custom_element_algorithms::fail_to_upgrade_an_element(&mut main_thread, element);
}

/// Steps 10 and 11 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
pub fn finish_upgrading_an_element(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    custom_element_algorithms::finish_upgrading_an_element(&mut main_thread, element);
}

/// Steps 5.1.3.3 to 5.1.3.11 of https://dom.spec.whatwg.org/#concept-create-element
pub fn finish_constructing_an_autonomous_custom_element(
    cx: impl OnMainThread,
    result: &NodeCell,
    document: &NodeCell,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    registry: Option<CustomElementRegistry>,
) -> Result<NodeRef, AutonomousCustomElementError> {
    let (mut main_thread, result) = main_thread_and_node(cx, result);
    let document = node(cx, document);
    custom_element_algorithms::finish_constructing_an_autonomous_custom_element(
        &mut main_thread,
        result,
        document,
        local_name,
        prefix,
        registry,
    )?;
    Ok(result)
}

/// Steps 9.6 to 9.9 of https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors
pub fn finish_html_element_constructor(
    cx: impl OnMainThread,
    element: &NodeCell,
    registry: Option<CustomElementRegistry>,
    definition: CustomElementDefinition,
    is_value: Option<&ak::Utf16FlyString>,
) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    custom_element_algorithms::finish_html_element_constructor(
        &mut main_thread,
        element,
        registry,
        definition,
        is_value,
    );
}

/// See [`element_factory::create_element_in_html_namespace`].
pub fn create_element_in_html_namespace(
    cx: impl OnMainThread,
    document: &NodeCell,
    local_name: &ak::Utf16FlyString,
) -> NodeRef {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    element_factory::create_element_in_html_namespace(&mut main_thread, document, local_name)
}

/// The keys of the user scroll something else in `document`.
pub fn invalidate_keyboard_scroll_state(cx: impl OnMainThread, document: &NodeCell) {
    crate::html::keyboard_scroll::invalidate_keyboard_scroll_state(node(cx, document));
}

/// See [`element_factory::create_body_element`].
pub fn create_body_element(cx: impl OnMainThread, node: &NodeCell, registry_node: Option<&NodeCell>) -> NodeRef {
    let (mut main_thread, node) = may_run_script_and_node(cx, node);
    element_factory::create_body_element(
        &mut main_thread,
        node.document(),
        registry_node.map(|node| self::node(cx, node)),
    )
}

/// Steps 9.1 to 9.5 of https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors, for an element of the
/// class `class_id`.
pub fn create_element_for_html_constructor(
    cx: impl OnMainThread,
    document: &NodeCell,
    class_id: NodeClassId,
    local_name: &ak::Utf16FlyString,
) -> NodeRef {
    let (mut main_thread, document_node) = main_thread_and_node(cx, document);

    with_qualified_name(
        &mut main_thread,
        local_name,
        None,
        Some(&crate::namespace::HTML),
        |main_thread, name| {
            create_element_of_class(
                main_thread,
                document_node,
                class_id.into(),
                name,
                0,
                CUSTOM_ELEMENT_STATE_UNDEFINED,
            )
        },
    )
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#upgrade-particular-elements-within-a-document
pub fn upgrade_particular_elements_within_a_document(
    cx: impl OnMainThread,
    registry: CustomElementRegistry,
    document: &NodeCell,
    definition: CustomElementDefinition,
    local_name: &ak::Utf16FlyString,
    name: Option<&ak::Utf16FlyString>,
) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    custom_element_registry::upgrade_particular_elements_within_a_document(
        &mut main_thread,
        registry,
        document,
        definition,
        local_name,
        name,
    );
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-upgrade
pub fn custom_element_registry_upgrade(cx: impl OnMainThread, registry: CustomElementRegistry, root: &NodeCell) {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
    custom_element_registry::upgrade(&mut main_thread, registry, root);
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-initialize
pub fn custom_element_registry_initialize(
    cx: impl OnMainThread,
    registry: CustomElementRegistry,
    root: &NodeCell,
) -> Result<(), InitializeError> {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
    custom_element_registry::initialize(&mut main_thread, registry, root)
}

/// The options that createElement() and createElementNS() get.
/// https://dom.spec.whatwg.org/#dictdef-elementcreationoptions
pub struct ElementCreationOptions<'a> {
    pub custom_element_registry: Option<Option<CustomElementRegistry>>,
    pub is: Option<&'a ak::Utf16String>,
}

impl ElementCreationOptions<'_> {
    fn to_dictionary(&self) -> document_steps::ElementCreationOptions {
        document_steps::ElementCreationOptions {
            custom_element_registry: self.custom_element_registry,
            is: self.is.map(|is| fly_string_of(BorrowedString::of(is))),
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createelement
///
/// Creating the element may run script.
pub fn create_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    local_name: &ak::Utf16String,
    options: &ElementCreationOptions<'_>,
) -> Result<NodeRef, CreateElementError> {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    let options = options.to_dictionary();
    document_steps::create_element(&mut main_thread, document, BorrowedString::of(local_name), options)
}

/// https://dom.spec.whatwg.org/#dom-document-createelementns
///
/// Creating the element may run script.
pub fn create_element_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
    options: &ElementCreationOptions<'_>,
) -> Result<NodeRef, CreateElementError> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let qualified_name = fly_string_of(BorrowedString::of(qualified_name));
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    let options = options.to_dictionary();
    document_steps::internal_create_element_ns(&mut main_thread, document, namespace.as_ref(), &qualified_name, options)
}

/// https://dom.spec.whatwg.org/#dom-document-importnode
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, so the caller must root it
/// before then.
pub unsafe fn import_node(
    cx: impl OnMainThread,
    this: &NodeCell,
    node: &NodeCell,
    custom_element_registry: Option<CustomElementRegistry>,
    self_only: bool,
    exception: &mut HookException,
) -> Result<NodeRef, ImportNodeError> {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    let node = self::node(cx, node);
    let options = document_steps::ImportNodeOptions {
        custom_element_registry,
        self_only,
    };
    // SAFETY: `cx` proves the call runs on the main thread.
    unsafe {
        with_rooted_node_list(|copies| {
            document_steps::import_node(&mut main_thread, document, node, &options, exception, copies)
        })
    }
}

/// What a WebVTT Node Object of a cue's text is, as it is turned into a DOM node.
#[derive(Clone, Copy, PartialEq)]
pub enum CueNodeKind {
    Text,
    Timestamp,
    Class,
    Italic,
    Bold,
    Underline,
    Ruby,
    RubyText,
    Voice,
    Language,
}

/// A WebVTT Node Object of a cue's text, which names its parent by its index plus one, or by zero for the fragment.
pub struct CueNode {
    pub kind: CueNodeKind,
    pub parent: usize,
    pub value: ak::Utf16String,
    pub classes: ak::Utf16String,
}

/// A new DocumentFragment of `document` that holds the DOM nodes of `nodes`, which are in tree order.
/// https://w3c.github.io/webvtt/#dom-construction-rules
pub fn create_cue_fragment(cx: impl OnMainThread, document: &NodeCell, nodes: Vec<CueNode>) -> NodeRef {
    let (mut main_thread, document_node) = may_run_script_and_node(cx, document);

    with_rooted_nodes(&mut main_thread, |main_thread, tree| {
        tree.push(node_objects_create_document_fragment(main_thread, document_node));
        for node in nodes {
            let child = match node.kind {
                CueNodeKind::Text => create_text(main_thread, document_node, node.value),
                CueNodeKind::Timestamp => node_objects_create_processing_instruction(
                    main_thread,
                    document_node,
                    node.value,
                    Utf16FlyString::from_utf8("timestamp"),
                ),
                kind => {
                    let local_name = match kind {
                        CueNodeKind::Italic => ak::fly_string!("i"),
                        CueNodeKind::Bold => ak::fly_string!("b"),
                        CueNodeKind::Underline => ak::fly_string!("u"),
                        CueNodeKind::Ruby => ak::fly_string!("ruby"),
                        CueNodeKind::RubyText => ak::fly_string!("rt"),
                        _ => ak::fly_string!("span"),
                    };
                    let element =
                        element_factory::create_element_in_html_namespace(main_thread, document_node, &local_name);
                    match kind {
                        CueNodeKind::Voice => {
                            html_element::set_attribute_value(
                                main_thread,
                                element,
                                const { BorrowedString::constant("title") },
                                node.value,
                            );
                        }
                        CueNodeKind::Language => {
                            html_element::set_attribute_value(
                                main_thread,
                                element,
                                const { BorrowedString::constant("lang") },
                                node.value,
                            );
                        }
                        _ => {}
                    }
                    if !node.classes.is_empty() {
                        html_element::set_attribute_value(
                            main_thread,
                            element,
                            const { BorrowedString::constant("class") },
                            node.classes,
                        );
                    }
                    element
                }
            };
            parser_insert(main_thread, child, tree.get(node.parent), None);
            tree.push(child);
        }
        tree.get(0)
    })
}

/// Why adoptNode() threw.
pub enum AdoptNodeError {
    /// A "NotSupportedError" DOMException: node is a document.
    IsADocument,
    /// A "HierarchyRequestError" DOMException: node is a shadow root.
    IsAShadowRoot,
}

/// https://dom.spec.whatwg.org/#dom-document-adoptnode
#[inline(always)]
pub fn adopt_node(cx: impl OnMainThread, this: &NodeCell, node: &NodeCell) -> Result<(), AdoptNodeError> {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (document, node) = (reference(this), reference(node));

    // 1. If node is a document, then throw a "NotSupportedError" DOMException.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return Err(AdoptNodeError::IsADocument);
    }

    // 2. If node is a shadow root, then throw a "HierarchyRequestError" DOMException.
    if node.is_shadow_root() {
        return Err(AdoptNodeError::IsAShadowRoot);
    }

    // 3. Adopt node into this.
    adopt(&mut main_thread, node, document);

    // 4. Return node.
    // NB: The caller holds node, which it returns.
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-element-shadowroot
#[inline(always)]
pub fn open_shadow_root(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let element = node(cx, this);
    // 1. Let shadow be this’s shadow root.
    let shadow = element.shadow_root()?;

    // 2. If shadow is null or its mode is "closed", then return null.
    if shadow.is_closed_shadow_root() {
        return None;
    }

    // 3. Return shadow.
    Some(shadow)
}

/// The shadow root of the element, which is null if the element is no shadow host.
/// https://dom.spec.whatwg.org/#concept-element-shadow-root
#[inline(always)]
pub fn shadow_root(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let element = node(cx, this);
    element.shadow_root()
}

pub fn ensure_input_shadow_tree(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    if element.class_id() == NodeClassId::HTMLInputElement {
        crate::html::input_shadow_tree::create_shadow_tree_if_needed(&mut main_thread, element);
    }
}

/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
pub fn run_clear_algorithm(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::form_controls::run_clear_algorithm(&mut main_thread, element);
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-mode
///
/// Answers whether the mode is "closed", rather than "open".
#[inline(always)]
pub fn shadow_root_mode_is_closed(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let shadow_root = node(cx, this);
    // The mode getter steps are to return this’s mode.
    shadow_root.is_closed_shadow_root()
}

/// A flag of a shadow root that an attribute of ShadowRoot returns.
#[derive(Clone, Copy)]
pub enum ShadowRootFlag {
    /// https://dom.spec.whatwg.org/#shadowroot-delegates-focus
    DelegatesFocus,
    /// https://dom.spec.whatwg.org/#shadowroot-serializable
    Serializable,
    /// https://dom.spec.whatwg.org/#shadowroot-clonable
    Clonable,
    /// https://dom.spec.whatwg.org/#shadowroot-available-to-element-internals
    AvailableToElementInternals,
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-delegatesfocus
///
/// # Safety
///
/// The node must be a live shadow root, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn shadow_root_flag(this: &NodeCell, flag: ShadowRootFlag) -> bool {
    // The delegatesFocus getter steps are to return this’s delegates focus.
    // The serializable getter steps are to return this’s serializable.
    // The clonable getter steps are to return this’s clonable.
    let bit = match flag {
        ShadowRootFlag::DelegatesFocus => SHADOW_ROOT_DELEGATES_FOCUS,
        ShadowRootFlag::Serializable => SHADOW_ROOT_SERIALIZABLE,
        ShadowRootFlag::Clonable => SHADOW_ROOT_CLONABLE,
        ShadowRootFlag::AvailableToElementInternals => SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS,
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { shadow_root_core_of(this) }.flags() & bit != 0
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-slotassignment
///
/// Answers whether the slot assignment is "manual", rather than "named".
///
/// # Safety
///
/// The node must be a live shadow root, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn shadow_root_slot_assignment_is_manual(this: &NodeCell) -> bool {
    // The slotAssignment getter steps are to return this’s slot assignment.
    // SAFETY: Guaranteed by the caller.
    unsafe { shadow_root_core_of(this) }.is_manual()
}

/// The core of the shadow root `this`, which the bindings found behind a ShadowRoot wrapper, read without checking the
/// node's class again.
///
/// # Safety
///
/// The node must be a live shadow root, and the call must be made on the main thread.
#[inline(always)]
unsafe fn shadow_root_core_of(this: &NodeCell) -> &ShadowRootCore {
    // SAFETY: Every shadow root starts with a ShadowRootPrefix, and the caller guarantees that the node is
    //         one.
    &unsafe { prefix_of::<ShadowRootPrefix, _>(core::ptr::from_ref(this)) }.core
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-host
#[inline(always)]
pub fn shadow_root_host(cx: impl OnMainThread, this: &NodeCell) -> NodeRef {
    let shadow_root = node(cx, this);
    // The host getter steps are to return this’s host.

    shadow_root.host().expect("a shadow root has a host")
}

/// Whether the node is an object of the C++ class `class`, or of a class that descends from it.
#[inline(always)]
pub fn node_is_a(cx: impl OnMainThread, this: &NodeCell, class: NodeClassId) -> bool {
    node(cx, this).class_id().is_a(class)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
#[inline(always)]
pub fn template_contents(cx: impl OnMainThread, this: &NodeCell) -> NodeRef {
    let template = node(cx, this);
    template::template_contents(template)
}

/// https://dom.spec.whatwg.org/#concept-documentfragment-host
#[inline(always)]
pub fn document_fragment_host(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let fragment = node(cx, this);
    fragment.host()
}

/// https://dom.spec.whatwg.org/#concept-node-replace-all
#[inline(always)]
pub fn replace_all(cx: impl OnMainThread, parent: &NodeCell, node: Option<&NodeCell>) {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, node) = (reference(parent), node.map(reference));
    // SAFETY: `cx` proves the call runs on the main thread.
    unsafe { with_rooted_node_list(|list| replace_all_collecting(&mut main_thread, node, parent, list)) };
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub fn form_element_action(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::action(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
pub fn set_form_element_action(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    form::set_action(&mut main_thread, form, value);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-track-track
pub fn track_element_text_track(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    html_track_element::text_track(node(cx, this))
}

pub fn track_element_fire_load_or_error_event(cx: impl OnMainThread, this: &NodeCell, loaded: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    html_track_element::fire_load_or_error_event(&mut main_thread, element, loaded);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
pub fn form_element_rel_list(cx: impl OnMainThread, this: &NodeCell) -> InterfaceObjectRef {
    form::rel_list(node(cx, this))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
pub fn form_element_elements(cx: impl OnMainThread, this: &NodeCell) -> NonNull<c_void> {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::elements(&mut main_thread, form).cast()
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-length
pub fn form_element_length(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::length(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-item
#[inline(always)]
pub fn form_element_item(cx: impl OnMainThread, this: &NodeCell, index: u32) -> Option<NodeRef> {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    let element = form::item(&mut main_thread, form, index)?;
    Some(element)
}

/// Calls `visit` with each submittable element whose form owner is the form, in tree order. It changes no form owner.
pub fn for_each_submittable_element(cx: impl OnMainThread, this: &NodeCell, visit: impl FnMut(NodeRef)) {
    form::submittable_elements(node(cx, this)).for_each(visit);
}

/// What the named property of a form element is.
pub enum FormNamedItem {
    None,
    One(NodeRef),
    /// A live RadioNodeList of the elements of the form that the filter matches.
    Many(CollectionFilter),
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
pub fn form_element_named_item(cx: impl OnMainThread, form: &NodeCell, name: &ak::Utf16FlyString) -> FormNamedItem {
    let (main_thread, form_ref) = main_thread_and_node(cx, form);
    match form::named_item(&main_thread, form_ref, name) {
        form::NamedItem::None => FormNamedItem::None,
        form::NamedItem::One(node) => FormNamedItem::One(node),
        form::NamedItem::Many { images: true } => FormNamedItem::Many(CollectionFilter::NamedFormImages),
        form::NamedItem::Many { images: false } => FormNamedItem::Many(CollectionFilter::NamedFormControls),
    }
}

/// What the named property of a document or a window with a name is, of the elements that it can be.
pub enum NamedElement {
    /// The only element with the name.
    One(NodeRef),
    /// None or several, which an HTMLCollection rooted at the document whose filter is this finds.
    Collection(CollectionFilter),
}

/// The named elements of the document with the name, which are in a document tree with the document as their root.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub fn document_named_element(cx: impl OnMainThread, document: &NodeCell, name: &ak::Utf16FlyString) -> NamedElement {
    let (main_thread, document_ref) = main_thread_and_node(cx, document);
    match named_properties::document_named_elements(&main_thread, document_ref, name.as_units()) {
        named_properties::NamedElements::One(element) => NamedElement::One(element),
        named_properties::NamedElements::NoneOrSeveral => {
            NamedElement::Collection(CollectionFilter::NamedElementsOfDocument)
        }
    }
}

/// The elements among the named objects of the window whose associated Document is the document with the name.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
pub fn window_named_element(cx: impl OnMainThread, document: &NodeCell, name: &ak::Utf16FlyString) -> NamedElement {
    let (main_thread, document_ref) = main_thread_and_node(cx, document);
    match named_properties::window_named_elements(&main_thread, document_ref, name) {
        named_properties::NamedElements::One(element) => NamedElement::One(element),
        named_properties::NamedElements::NoneOrSeveral => {
            NamedElement::Collection(CollectionFilter::NamedElementsOfWindow)
        }
    }
}

/// Whether an element is among the named objects of the window whose associated Document is the document with the name.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
pub fn window_has_named_element(cx: impl OnMainThread, document: &NodeCell, name: &ak::Utf16FlyString) -> bool {
    let (main_thread, document) = main_thread_and_node(cx, document);
    named_properties::window_has_named_element(&main_thread, document, name)
}

/// The names that elements contribute to the supported property names of the window whose associated Document is the
/// document. https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object
pub fn window_named_element_names(cx: impl OnMainThread, document: &NodeCell) -> Vec<ak::Utf16FlyString> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    named_properties::window_named_element_names(&main_thread, document)
}

/// The supported property names of the document.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub fn document_supported_property_names(cx: impl OnMainThread, document: &NodeCell) -> Vec<ak::Utf16FlyString> {
    let (main_thread, document) = main_thread_and_node(cx, document);
    named_properties::supported_property_names(&main_thread, document)
}

/// Whether the name is a supported property name of the document.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
pub fn document_is_supported_property_name(
    cx: impl OnMainThread,
    document: &NodeCell,
    name: &ak::Utf16FlyString,
) -> bool {
    let (main_thread, document) = main_thread_and_node(cx, document);
    named_properties::is_supported_property_name(&main_thread, document, name.as_units())
}

/// https://html.spec.whatwg.org/multipage/forms.html#the-form-element:supported-property-names
pub fn form_supported_property_names(cx: impl OnMainThread, form: &NodeCell) -> Vec<ak::Utf16FlyString> {
    let (main_thread, form) = main_thread_and_node(cx, form);
    form::supported_property_names(&main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#the-form-element:supported-property-names
pub fn form_is_supported_property_name(cx: impl OnMainThread, form: &NodeCell, name: &ak::Utf16FlyString) -> bool {
    let (main_thread, form) = main_thread_and_node(cx, form);
    form::is_supported_property_name(&main_thread, form, name.as_units())
}

/// Whether the element has either an id attribute or a name attribute equal to `name`.
pub fn has_id_or_name(cx: impl OnMainThread, element: &NodeCell, name: &ak::Utf16String) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    form::id_or_name_is(&main_thread, element, name.as_units())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
pub fn form_element_submit(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    form::submit(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
pub fn form_element_request_submit(
    cx: impl OnMainThread,
    this: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<(), RequestSubmitError> {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    let submitter = submitter.map(|submitter| node(cx, submitter));
    form::request_submit(&mut main_thread, form, submitter)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
pub fn form_element_reset(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    form::reset(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
pub fn form_element_check_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    form::check_validity(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
pub fn form_element_report_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, form) = may_run_script_and_node(cx, this);
    form::report_validity(&mut main_thread, form)
}

/// The entry list that the FormData constructor sets its entry list to, given `form` and `submitter`.
/// https://xhr.spec.whatwg.org/#dom-formdata
pub fn form_data_entry_list(
    cx: impl OnMainThread,
    form: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<Box<dyn EntryList>, FormDataError> {
    let (mut main_thread, form) = may_run_script_and_node(cx, form);
    let submitter = submitter.map(|submitter| node(cx, submitter));
    form_submission::form_data_entry_list(&mut main_thread, form, submitter)
}

pub use crate::html::body::SetBodyError;

/// The title IDL attribute of `this`, a document.
#[inline(always)]
pub fn document_title(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, document) = main_thread_and_node(cx, this);
    crate::html::title::document_title(&main_thread, document)
}

/// Sets the title IDL attribute of `this`, a document, to `value`, answering which DOMException to throw, if it throws
/// one.
#[inline(always)]
pub fn set_document_title(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) -> PreInsertValidity {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    let value = BorrowedString::of(value);
    match crate::html::title::set_document_title(&mut main_thread, document, value) {
        Ok(()) => PreInsertValidity::Valid,
        Err(validity) => validity,
    }
}

/// The body IDL attribute of `this`, a document.
#[inline(always)]
pub fn document_body(cx: impl OnMainThread, this: &NodeCell) -> Option<NodeRef> {
    let document = node(cx, this);
    crate::html::body::body_element(document)
}

/// Sets the body IDL attribute of `this`, a document, to `new_body`.
#[inline(always)]
pub fn set_document_body(
    cx: impl OnMainThread,
    this: &NodeCell,
    new_body: Option<&NodeCell>,
) -> Result<(), SetBodyError> {
    let mut main_thread = may_run_script(cx);
    let reference = |cell| self::node(cx, cell);
    let (document, new_body) = (reference(this), new_body.map(reference));
    crate::html::body::set_document_body(&mut main_thread, document, new_body)
}

pub use crate::html::body::DocumentBodyColor;

/// The member `color` of `this`, a document, which reflects a content attribute of its body element.
#[inline(always)]
pub fn document_body_color(cx: impl OnMainThread, this: &NodeCell, color: DocumentBodyColor) -> ak::Utf16String {
    let (main_thread, document) = main_thread_and_node(cx, this);
    crate::html::body::document_body_color(&main_thread, document, color)
}

/// Sets the member `color` of `this`, a document, which reflects a content attribute of its body element, to `value`.
#[inline(always)]
pub fn set_document_body_color(
    cx: impl OnMainThread,
    this: &NodeCell,
    color: DocumentBodyColor,
    value: ak::Utf16String,
) {
    let (mut main_thread, document) = may_run_script_and_node(cx, this);
    crate::html::body::set_document_body_color(&mut main_thread, document, color, value);
}

/// The MediaCore of `this`, a media element.
#[inline(always)]
fn media_core_of(cx: impl OnMainThread, this: &NodeCell) -> &crate::html::media::MediaCore {
    let element = node(cx, this);
    let core: *const crate::html::media::MediaCore = crate::html::media::media_core(&element);
    // SAFETY: The MediaCore lives in the element, which outlives the borrow of its cell.
    unsafe { &*core }
}

/// https://html.spec.whatwg.org/multipage/media.html#media-element-event-task-source
pub fn media_element_event_task_source(cx: impl OnMainThread, this: &NodeCell) -> &UniqueTaskSource {
    &media_core_of(cx, this).event_task_source
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
#[inline(always)]
pub fn media_current_src(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    media_core_of(cx, this).current_src.to_utf16_string()
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
pub fn media_can_play_type(r#type: ak::Utf16StringUnits<'_>) -> libmedia_rust::media_support::MediaSupport {
    crate::html::media::can_play_type(r#type)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
#[inline(always)]
pub fn media_network_state(cx: impl OnMainThread, this: &NodeCell) -> u16 {
    u16::from(media_core_of(cx, this).network_state.get())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
#[inline(always)]
pub fn media_ready_state(cx: impl OnMainThread, this: &NodeCell) -> u16 {
    u16::from(media_core_of(cx, this).ready_state.get())
}

/// The flags of a media element that its seeking, paused, ended and muted attributes return.
#[derive(Clone, Copy)]
pub enum MediaFlag {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
    Seeking,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-paused
    Paused,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
    Ended,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
    Muted,
    IsPlayingAudio,
    HasEnabledPreferredAudioTrack,
    HasSelectedPreferredVideoTrack,
    PlaysMediaStream,
    /// https://html.spec.whatwg.org/multipage/media.html#show-poster-flag
    ShowPoster,
    ShowsStatistics,
    HasCorsCrossOriginResponse,
}

impl MediaFlag {
    fn bit(self) -> u32 {
        match self {
            MediaFlag::Seeking => crate::html::media::MEDIA_SEEKING,
            MediaFlag::Paused => crate::html::media::MEDIA_PAUSED,
            MediaFlag::Ended => crate::html::media::MEDIA_ENDED,
            MediaFlag::Muted => crate::html::media::MEDIA_MUTED,
            MediaFlag::IsPlayingAudio => crate::html::media::MEDIA_IS_PLAYING_AUDIO,
            MediaFlag::HasEnabledPreferredAudioTrack => crate::html::media::MEDIA_HAS_ENABLED_PREFERRED_AUDIO_TRACK,
            MediaFlag::HasSelectedPreferredVideoTrack => crate::html::media::MEDIA_HAS_SELECTED_PREFERRED_VIDEO_TRACK,
            MediaFlag::PlaysMediaStream => crate::html::media::MEDIA_PLAYS_MEDIA_STREAM,
            MediaFlag::ShowPoster => crate::html::media::MEDIA_SHOW_POSTER,
            MediaFlag::ShowsStatistics => crate::html::media::MEDIA_SHOWS_STATISTICS,
            MediaFlag::HasCorsCrossOriginResponse => crate::html::media::MEDIA_HAS_CORS_CROSS_ORIGIN_RESPONSE,
        }
    }
}

#[inline(always)]
pub fn media_flag(cx: impl OnMainThread, this: &NodeCell, flag: MediaFlag) -> bool {
    media_core_of(cx, this).has(flag.bit())
}

pub fn media_element_is_fetching(cx: impl OnMainThread, this: &NodeCell) -> bool {
    crate::html::media_data::is_fetching(node(cx, this))
}

pub fn set_media_flag(cx: impl OnMainThread, this: &NodeCell, flag: MediaFlag, value: bool) {
    media_core_of(cx, this).set(flag.bit(), value);
}

/// The objects of a media element.
#[derive(Clone, Copy)]
pub enum MediaObject {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
    Error,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
    AudioTracks,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
    VideoTracks,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
    TextTracks,
    /// https://w3c.github.io/media-source/#mediasource-attach
    AttachedMediaSource,
}

/// The object `object` of `this`, a media element, if it has one.
#[inline(always)]
pub fn media_object(cx: impl OnMainThread, this: &NodeCell, object: MediaObject) -> Option<InterfaceObjectRef> {
    let core = media_core_of(cx, this);
    match object {
        MediaObject::Error => core.error.get(),
        MediaObject::AudioTracks => core.audio_tracks.get(),
        MediaObject::VideoTracks => core.video_tracks.get(),
        MediaObject::TextTracks => core.text_tracks.get(),
        MediaObject::AttachedMediaSource => core.attached_media_source.get(),
    }
}

/// The video track that the playback of `this`, a media element, shows, if any.
pub fn media_selected_video_track(cx: impl OnMainThread, this: &NodeCell) -> Option<InterfaceObjectRef> {
    media_core_of(cx, this).state.get()?.selected_video_track.get()
}

pub fn set_media_selected_video_track(cx: impl OnMainThread, this: &NodeCell, video_track: Option<InterfaceObjectRef>) {
    let selected_video_track = &media_core_of(cx, this).state.ensure().selected_video_track;
    match video_track {
        Some(video_track) => selected_video_track.set(video_track),
        None => selected_video_track.clear(),
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
#[inline(always)]
pub fn media_src_object(cx: impl OnMainThread, this: &NodeCell) -> Option<(MediaProviderKind, InterfaceObjectRef)> {
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider object, if any, or
    // null otherwise.
    let core = media_core_of(cx, this);
    let object = core.assigned_media_provider_object.get()?;
    Some((core.assigned_media_provider_object_kind.get(), object))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub fn set_media_src_object(
    cx: impl OnMainThread,
    this: &NodeCell,
    kind: MediaProviderKind,
    object: Option<InterfaceObjectRef>,
) -> MediaException {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media::set_src_object(&mut main_thread, element, kind, object)
}

pub fn set_media_ready_state(cx: impl OnMainThread, this: &NodeCell, ready_state: u8) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media::set_ready_state(&mut main_thread, element, ready_state);
}

pub fn set_media_paused(cx: impl OnMainThread, this: &NodeCell, paused: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::set_paused(&mut main_thread, element, paused);
}

pub fn set_media_seeking(cx: impl OnMainThread, this: &NodeCell, seeking: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media::set_seeking(&mut main_thread, element, seeking);
}

#[derive(Clone, Copy)]
pub enum MediaNumber {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
    CurrentTime,
    /// https://html.spec.whatwg.org/multipage/media.html#current-playback-position
    CurrentPlaybackPosition,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
    Duration,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
    DefaultPlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
    PlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
    Volume,
    /// https://html.spec.whatwg.org/multipage/media.html#timeline-offset
    TimelineOffset,
}

/// What getVideoPlaybackQuality() of `video` answers.
/// https://w3c.github.io/media-playback-quality/#dom-htmlvideoelement-getvideoplaybackquality
pub fn video_playback_quality_values(cx: impl OnMainThread, video: &NodeCell) -> VideoPlaybackQualityValues {
    html_video_element::playback_quality_values(node(cx, video))
}

/// The frame that `video` shows, if it shows one.
pub fn capture_video_frame(cx: impl OnMainThread, video: &NodeCell) -> Option<Rc<VideoFrameHold>> {
    let (mut main_thread, video) = main_thread_and_node(cx, video);
    media_presentation::capture_current_frame(&mut main_thread, video)
}

/// The frame that `video` shows, and the frame's time in the media, if it shows one.
pub fn capture_video_frame_and_media_time(
    cx: impl OnMainThread,
    video: &NodeCell,
) -> Option<(Rc<VideoFrameHold>, Duration)> {
    let (mut main_thread, video) = main_thread_and_node(cx, video);
    media_presentation::capture_current_frame_and_media_time(&mut main_thread, video)
}

/// Has the element show the video track of its playback manager with `track_identifier`.
pub fn attach_selected_video_track_sink(cx: impl OnMainThread, element: &NodeCell, track_identifier: u64) {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    media_presentation::attach_selected_video_track_sink(&mut main_thread, element, track_identifier);
}

/// Lets go of the video sink that the element shows, and answers whether there was one.
pub fn release_active_video_sink(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    media_presentation::release_active_video_sink(&mut main_thread, element)
}

pub fn video_sink_is_ticking(cx: impl OnMainThread, element: &NodeCell) -> bool {
    media_presentation::video_sink_is_ticking(node(cx, element))
}

pub fn update_media_audio_play_state(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    media_presentation::update_audio_play_state(&mut main_thread, element);
}

pub fn update_media_screen_wake_lock(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    media_presentation::update_screen_wake_lock(&mut main_thread, element);
}

/// Has the controls that play the media of `element` follow a change of its audio tracks.
pub fn media_audio_tracks_changed(cx: impl OnMainThread, element: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    crate::html::media_controls::volume_state_changed(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
pub fn media_buffered_ranges(cx: impl OnMainThread, this: &NodeCell) -> Vec<(f64, f64)> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::buffered_ranges(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
pub fn media_played_ranges(cx: impl OnMainThread, this: &NodeCell) -> Vec<(f64, f64)> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::played_ranges(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
pub fn media_seekable_range(cx: impl OnMainThread, this: &NodeCell) -> Option<(f64, f64)> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::seekable_range(&mut main_thread, element)
}

/// The number `number` of `this`, a media element.
#[inline(always)]
pub fn media_number(cx: impl OnMainThread, this: &NodeCell, number: MediaNumber) -> f64 {
    use crate::html::media;
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let core = media::media_core(&element);
    match number {
        MediaNumber::CurrentTime => media::current_time(&mut main_thread, element),
        MediaNumber::CurrentPlaybackPosition => media::current_playback_position(&mut main_thread, element),
        // FIXME: Handle unbounded media resources.
        MediaNumber::Duration => core.duration.get(),
        // NB: A media element whose assigned media provider object is a MediaStream always plays at the rate 1.0.
        //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
        MediaNumber::DefaultPlaybackRate if core.has_media_stream_provider() => 1.0,
        MediaNumber::DefaultPlaybackRate => core.default_playback_rate.get(),
        MediaNumber::PlaybackRate => core.effective_playback_rate(),
        MediaNumber::Volume => core.volume.get(),
        MediaNumber::TimelineOffset => core.timeline_offset.get(),
    }
}

/// Queues a timeupdate event at `this`, a media element, as the time marches on steps do.
/// https://html.spec.whatwg.org/multipage/media.html#time-marches-on
pub fn queue_media_time_update_event_if_due(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::queue_time_update_event_if_due(&mut main_thread, element);
}

/// Whether `this`, a media element, is potentially playing.
/// https://html.spec.whatwg.org/multipage/media.html#potentially-playing
pub fn media_is_potentially_playing(cx: impl OnMainThread, this: &NodeCell) -> bool {
    media_core_of(cx, this).potentially_playing()
}

/// Whether the assigned media provider object of `this`, a media element, is a MediaStream.
pub fn media_plays_a_media_stream(cx: impl OnMainThread, this: &NodeCell) -> bool {
    media_core_of(cx, this).has_media_stream_provider()
}

/// Shows or hides the statistics of `this`, a video element.
pub fn set_shows_media_statistics(cx: impl OnMainThread, this: &NodeCell, shows: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_controls::set_showing_statistics(&mut main_thread, element, shows);
}

/// Decides whether the video sink of `this`, a media element, ticks in a rendering update, which may have laid its
/// document out.
pub fn sync_video_sink_ticking(cx: impl OnMainThread, this: &NodeCell, document_was_laid_out: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    media_presentation::sync_video_sink_ticking(&mut main_thread, element, document_was_laid_out);
}

/// Has the compositor that the page of `this`, a media element, connected to present the frames of its video sink, if
/// it has one.
pub fn register_video_sink(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    media_presentation::register_video_sink(&mut main_thread, element);
}

/// Notes that the page of `this`, a media element, lost its compositor.
pub fn unregister_video_sink(cx: impl OnMainThread, this: &NodeCell) {
    media_presentation::unregister_video_sink(node(cx, this));
}

/// https://wicg.github.io/video-rvfc/#run-the-video-frame-request-callbacks
pub fn run_the_video_frame_request_callbacks(cx: impl OnMainThread, this: &NodeCell, now: f64) {
    let (mut main_thread, video) = may_run_script_and_node(cx, this);
    crate::html::html_video_element::run_the_video_frame_request_callbacks(&mut main_thread, video, now);
}

pub fn release_video_frame_held_for_callbacks(cx: impl OnMainThread, this: &NodeCell) {
    media_presentation::release_presented_video_frame_held_for_callbacks(node(cx, this));
}

/// https://html.spec.whatwg.org/multipage/media.html#allowed-to-play
pub fn media_is_allowed_to_play(cx: impl OnMainThread, this: &NodeCell) -> bool {
    crate::html::media::is_allowed_to_play(node(cx, this))
}

/// Updates whether `this`, a media element, keeps itself alive.
pub fn update_media_pending_activity(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media_data::update_pending_activity(&mut main_thread, element);
}

/// Updates what `this`, a media element, represents where it is a video element.
pub fn update_video_representation(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::update_representation(&mut main_thread, element);
}

/// Sets the natural size of the video of `this`, a media element, where it is a video element.
pub fn set_intrinsic_video_dimensions(cx: impl OnMainThread, this: &NodeCell, dimensions: Option<(u32, u32)>) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    if element.class_id() == NodeClassId::HTMLVideoElement {
        crate::html::html_video_element::set_intrinsic_video_dimensions(&mut main_thread, element, dimensions);
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videowidth
pub fn video_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    crate::html::html_video_element::video_width(node(cx, this))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-video-videoheight
pub fn video_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    crate::html::html_video_element::video_height(node(cx, this))
}

/// The PictureInPictureWindow of `this`, a video element, if it has one.
pub fn video_picture_in_picture_window(cx: impl OnMainThread, this: &NodeCell) -> Option<InterfaceObjectRef> {
    crate::html::html_video_element::picture_in_picture_window(node(cx, this))
}

pub fn set_video_picture_in_picture_window(cx: impl OnMainThread, this: &NodeCell, window: InterfaceObjectRef) {
    crate::html::html_video_element::set_picture_in_picture_window(node(cx, this), window);
}

/// Has no element show the frames of `this`, a video element, in place of its own anymore.
pub fn clear_visual_clones(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, video) = may_run_script_and_node(cx, this);
    crate::html::html_video_element::clear_visual_clones(&mut main_thread, video);
}

/// Whether `promise` is a pending promise of requestPictureInPicture() of `this`, a video element.
pub fn has_pending_picture_in_picture_promise(cx: impl OnMainThread, this: &NodeCell, promise: PromiseRef) -> bool {
    crate::html::html_video_element::has_pending_picture_in_picture_promise(node(cx, this), promise)
}

/// Removes `promise` from the pending promises of requestPictureInPicture() of `this`, a video element. Answers whether
/// it was one.
pub fn take_pending_picture_in_picture_promise(cx: impl OnMainThread, this: &NodeCell, promise: PromiseRef) -> bool {
    crate::html::html_video_element::take_pending_picture_in_picture_promise(node(cx, this), promise)
}

/// Adds `promise` to the pending promises of requestPictureInPicture() of `this`, a video element.
pub fn append_pending_picture_in_picture_promise(cx: impl OnMainThread, this: &NodeCell, promise: PromiseRef) {
    crate::html::html_video_element::append_pending_picture_in_picture_promise(node(cx, this), promise);
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-requestvideoframecallback
pub fn request_video_frame_callback(cx: impl OnMainThread, this: &NodeCell, callback: NonNull<c_void>) -> u32 {
    let (mut main_thread, video) = main_thread_and_node(cx, this);
    crate::html::html_video_element::request_video_frame_callback(&mut main_thread, video, callback)
}

/// https://wicg.github.io/video-rvfc/#dom-htmlvideoelement-cancelvideoframecallback
pub fn cancel_video_frame_callback(cx: impl OnMainThread, this: &NodeCell, handle: u32) {
    let (mut main_thread, video) = main_thread_and_node(cx, this);
    crate::html::html_video_element::cancel_video_frame_callback(&mut main_thread, video, handle);
}

/// Whether a callback that `this`, a video element, runs is at the index, and its live WebIDL::CallbackType, or none if
/// it was canceled.
#[allow(clippy::option_option)]
pub fn running_video_frame_request_callback(
    cx: impl OnMainThread,
    this: &NodeCell,
    index: usize,
) -> Option<Option<NonNull<c_void>>> {
    crate::html::html_video_element::running_video_frame_request_callback(node(cx, this), index)
}

/// Runs the steps for a change of the enabled audio tracks or the selected video track of `this`, a media element.
pub fn stop_suspending_media_download_after_a_track_change(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::stop_suspending_the_download_after_a_track_change(&mut main_thread, element);
}

pub fn on_media_stream_active_change(cx: impl OnMainThread, this: &NodeCell, active: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::on_media_stream_active_change(&mut main_thread, element, active);
}

/// https://w3c.github.io/media-source/#buffer-monitoring
pub fn update_media_ready_state(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::update_ready_state(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/media.html#durationChange
pub fn set_media_duration(
    cx: impl OnMainThread,
    this: &NodeCell,
    duration: f64,
    playback_position_before_the_change: f64,
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media::set_duration(
        &mut main_thread,
        element,
        duration,
        Some(playback_position_before_the_change),
    );
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
pub fn update_media_stream_ready_state(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::update_media_stream_ready_state(&mut main_thread, element);
}

/// Queues a media element task given `this` to run `steps`, which is kept until its document can run it.
/// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
pub fn queue_a_media_element_task_kept_until_runnable(
    cx: impl OnMainThread,
    this: &NodeCell,
    steps: impl FnOnce(&NodeCell) + 'static,
) {
    use crate::html::event_loop::task::{TaskRetention, queue_a_media_element_task};
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    queue_a_media_element_task(
        &mut main_thread,
        element,
        TaskRetention::KeptUntilRunnable,
        move |_, element| steps(element.cell()),
    );
}

/// Appends `promise` to the list of pending play promises of `this`, a media element.
/// https://html.spec.whatwg.org/multipage/media.html#list-of-pending-play-promises
pub fn append_media_pending_play_promise(cx: impl OnMainThread, this: &NodeCell, promise: PromiseRef) {
    crate::html::media::append_pending_play_promise(node(cx, this), promise);
}

/// The steps of a media element that its setters and its load(), fastSeek(), play() and pause() methods run.
#[derive(Clone, Copy)]
pub enum MediaSteps {
    /// https://html.spec.whatwg.org/multipage/media.html#internal-play-steps
    InternalPlaySteps,
    /// https://html.spec.whatwg.org/multipage/media.html#internal-pause-steps
    InternalPauseSteps,
    /// https://html.spec.whatwg.org/multipage/media.html#pending-text-track-change-notification-flag
    TextTrackModeChanged,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
    Load,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
    SetCurrentTime,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
    FastSeek,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
    SetDefaultPlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
    SetPlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
    SetVolume,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
    SetMuted,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
    Pause,
}

/// Runs the steps `steps` of `this`, a media element, with the number `value`, where they take one.
pub fn media_steps(cx: impl OnMainThread, this: &NodeCell, steps: MediaSteps, value: f64) -> MediaException {
    use crate::html::media;
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    match steps {
        MediaSteps::InternalPlaySteps => media::play_element(&mut main_thread, element),
        MediaSteps::InternalPauseSteps => media::pause_element(&mut main_thread, element),
        MediaSteps::TextTrackModeChanged => media::text_track_mode_changed(&mut main_thread, element),
        MediaSteps::Load => return media::load(&mut main_thread, element),
        MediaSteps::SetCurrentTime => media::set_current_time(&mut main_thread, element, value),
        MediaSteps::FastSeek => media::fast_seek(&mut main_thread, element, value),
        MediaSteps::SetDefaultPlaybackRate => media::set_default_playback_rate(&mut main_thread, element, value),
        MediaSteps::SetPlaybackRate => return media::set_playback_rate(&mut main_thread, element, value),
        MediaSteps::SetVolume => return media::set_volume(&mut main_thread, element, value),
        MediaSteps::SetMuted => media::set_muted(&mut main_thread, element, value != 0.0),
        MediaSteps::Pause => media::pause(&mut main_thread, element),
    }
    MediaException::None
}

/// The fetch of the media resource of `this`, a media element, where its resource fetch algorithm runs in its remote
/// mode.
pub fn media_remote_fetch_data(cx: impl OnMainThread, this: &NodeCell) -> Option<std::rc::Rc<RemoteFetchData>> {
    crate::html::media_data::remote_fetch_data(&node(cx, this))
}

/// Whether `fetch_generation` names the latest fetch of the media resource of `this`, a media element.
pub fn media_is_current_fetch_generation(
    cx: impl OnMainThread,
    this: &NodeCell,
    fetch_generation: ak::Generation,
) -> bool {
    crate::html::media_data::is_current_fetch_generation(&node(cx, this), fetch_generation)
}

/// Runs the steps that a failure of the resource fetch algorithm of `this`, a media element, returns to, with `message`
/// for the MediaError.
pub fn media_resource_fetch_failed(cx: impl OnMainThread, this: &NodeCell, message: ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media_data::media_data_cannot_be_used(&mut main_thread, element, message);
}

/// Fetches the media resource of `this`, a media element, from `first_byte` on again, from where a redirect led an
/// earlier request.
pub fn fetch_media_again_after_redirect(cx: impl OnMainThread, this: &NodeCell, first_byte: u64) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::fetch_again_after_redirect(&mut main_thread, element, first_byte);
}

/// Queues the steps for where the fetch of the media resource of `this`, a media element, was interrupted.
pub fn queue_media_interrupted_fetch_steps(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::queue_interrupted_fetch_steps(&mut main_thread, element);
}

/// The steps of updateMedia for `this`, a media element.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub fn update_media(
    cx: impl OnMainThread,
    this: &NodeCell,
    first_byte: u64,
    response_is_cors_cross_origin: bool,
    media_data: &[u8],
) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::update_media(
        &mut main_thread,
        element,
        first_byte,
        response_is_cors_cross_origin,
        media_data,
    );
}

/// The steps of processEndOfMedia for `this`, a media element.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub fn process_end_of_remote_media(cx: impl OnMainThread, this: &NodeCell, first_byte: u64, response_is_partial: bool) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::process_end_of_remote_media(&mut main_thread, element, first_byte, response_is_partial);
}

/// Queues the media data processing steps that the end of stream algorithm of the MediaSource attached to `this`, a
/// media element, runs.
/// https://w3c.github.io/media-source/#end-of-stream-algorithm
pub fn queue_media_source_failure_steps(
    cx: impl OnMainThread,
    this: &NodeCell,
    failure_steps: MediaSourceFailureSteps,
) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media_data::queue_media_source_failure_steps(&mut main_thread, element, failure_steps);
}

/// Runs the steps for where the metadata of the MediaSource attached to `this`, a media element, is known.
pub fn media_source_metadata_available(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = may_run_script_and_node(cx, this);
    crate::html::media_data::metadata_parsed(&mut main_thread, element, false);
}
