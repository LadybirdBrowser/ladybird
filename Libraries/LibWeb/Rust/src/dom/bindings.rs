/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the WebIDL bindings of the DOM interfaces that libweb_bindings_rust implements in Rust, which
//! links this crate and calls them as Rust functions, without going through C++. Each mints the main thread token for
//! its call, so the bindings crate never holds one, and takes the nodes the bindings found behind their wrappers as the
//! starts of their cells.

use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16FlyString;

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
pub use super::collection::{ChildCollection, CollectionRecipe};
pub use super::collection::{elements_by_name_recipe, elements_by_tag_name_ns_recipe};
pub use super::dispatch::EVENT_INIT_BUBBLES;
pub use super::dispatch::EVENT_TYPES_CONSIDERED_FOR_EVENT_TIMING;
pub use super::dispatch::PlatformInputEvent;
pub use super::dispatch::PlatformKeyboardEvent;
pub use super::dispatch::UserInputEventType;
use super::dispatch::event_composed_path as dispatch_event_composed_path;
use super::dispatch::retarget;
use super::dispatch::retarget_node;
use super::document as document_steps;
pub use super::document::CreateElementError;
pub use super::document::ImportNodeError;
use super::element;
pub use super::element::CustomElementState;
use super::element_factory::create_element_in_html_namespace;
use super::element_factory::with_qualified_name;
pub use super::element_interface::valid_local_names_for_given_html_element_interface;
use super::element_objects::create_element_of_class;
pub use super::event::EventCell;
use super::event::EventCore;
use super::event::EventRef;
use super::event_handlers::erase_all_event_listeners_and_handlers;
use super::event_listeners::callback_object_identity;
use super::event_listeners::contains_matching_event_listener;
use super::event_listeners::default_passive_value_of_type;
use super::event_listeners::remove_matching_event_listener;
use super::event_target::EVENT_TARGET_IS_WINDOW;
pub use super::event_target::EventTargetCell;
use super::event_target::EventTargetRef;
use super::fullscreen;
use super::hooks;
pub use super::hooks::HookException;
pub use super::hooks::TokenListAttribute;
use super::id_map::get_an_element_by_id;
use super::insert::parser_insert;
use super::insert::with_nodes_to_insert;
use super::node::NodeCell;
use super::node::decompress;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_EDITING_CSS_STYLING_FLAG;
use super::node_core::DOCUMENT_EDITING_DEFAULT_SINGLE_LINE_CONTAINER_IS_P;
use super::node_core::DOCUMENT_EDITING_HAS_COMMAND_OVERRIDES;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::DOCUMENT_OPEN_WRITE_LIMIT_REACHED;
use super::node_core::DocumentLoadingFlag;
use super::node_core::DocumentReadyState;
use super::node_core::NodeType;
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
use super::slots;
use super::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::slots::ShadowRootCore;
use super::strings::BorrowedString;
use super::strings::StringField;
use super::strings::units_contain_ascii_string;
use super::strings::units_equal_ascii;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree::shadow_including_inclusive_descendants;
pub use super::xml_serialization::XmlSerializationException;
use super::xml_serialization::serialize_to_string as xml_serialization_serialize_to_string;
use crate::html::accessibility_testing;
use crate::html::accessible_name::{self, ShouldComputeRole};
use crate::html::all_collection;
use crate::html::aria_attributes;
use crate::html::aria_role;
use crate::html::attr_associated;
pub use crate::html::attr_associated::{ReflectedElementAttribute, ReflectedElementsAttribute, ReflectedTarget};
use crate::html::autocomplete as html_autocomplete;
use crate::html::button;
pub use crate::html::canvas::{CanvasContextMode, CanvasPresentation};
pub use crate::html::close_watcher::CloseWatcherException;
pub use crate::html::close_watcher::CloseWatcherId;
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
pub use crate::html::custom_element_registry::InitializeError;
use crate::html::custom_element_registry::RawCustomElementDefinition;
use crate::html::custom_element_registry::RawCustomElementRegistry;
use crate::html::dialog;
pub use crate::html::dialog::DialogException;
use crate::html::focus as html_focus;
use crate::html::form;
pub use crate::html::form::RequestSubmitError;
pub use crate::html::form_associated_custom_element::{FormValue, set_face_state, set_face_submission_value};
use crate::html::form_owner;
use crate::html::form_submission;
pub use crate::html::form_submission::EntryListOps;
pub use crate::html::form_submission::EntryListSerialization;
pub use crate::html::form_submission::FormDataError;
pub use crate::html::form_submission::register_entry_list_ops;
use crate::html::fragment_fast_path;
use crate::html::gauges;
use crate::html::html_element;
pub use crate::html::html_element::HTMLElementBooleanMember;
pub use crate::html::html_element::HTMLElementStringMember;
pub use crate::html::html_element::Hidden;
pub use crate::html::html_element::HiddenValue;
pub use crate::html::html_element::InvalidContentEditableValue;
use crate::html::hyperlink;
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
use crate::html::legend;
use crate::html::marquee;
pub use crate::html::media::{HAVE_ENOUGH_DATA, MediaException};
use crate::html::named_properties;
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
use crate::html::sanitizer_configuration::SanitizerConfiguration;
use crate::html::script;
use crate::html::select;
use crate::html::select_rendering;
pub use crate::html::select_rendering::ShowPickerException;
use crate::html::table;
pub use crate::html::table::TableException;
use crate::html::template;
use crate::html::text_area;
use crate::html::text_control;
pub use crate::html::text_control::SelectionMode;
use crate::html::the_end;
use crate::html::title;
use crate::stage::MainThread;
pub use crate::stage::OnMainThread;
use crate::svg::reflected_objects;
pub use crate::svg::reflected_objects::KeptObject;
pub use crate::svg::reflected_objects::SynchronizeSteps as SvgSynchronizeSteps;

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

/// https://dom.spec.whatwg.org/#concept-event-dispatch
pub fn dispatch_untrusted_event(cx: impl OnMainThread, event: &EventCell, target: &EventTargetCell) -> bool {
    let mut main_thread = main_thread(cx);
    // SAFETY: The reference to the cell is valid for the call, so the event is live.
    let event = unsafe { EventRef::from_cell(event, &main_thread) };
    super::dispatch::dispatch_untrusted_event(&mut main_thread, event, event_target(cx, target))
}

/// Fires an event of the type `event_type` at the node `target`, using Event, with its bubbles, cancelable and composed
/// attributes initialized as the EVENT_INIT_* bits `init` say, and answers false if its canceled flag is set.
/// https://dom.spec.whatwg.org/#concept-event-fire
pub fn fire_an_event(cx: impl OnMainThread, target: &NodeCell, event_type: &Utf16FlyString, init: u8) -> bool {
    let (mut main_thread, target) = main_thread_and_node(cx, target);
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
    element.custom_element_state.get() == CUSTOM_ELEMENT_STATE_CUSTOM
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

/// Whether the event target is a node.
#[inline(always)]
pub fn event_target_is_node(cx: impl OnMainThread, this: &EventTargetCell) -> bool {
    let target = event_target(cx, this);
    target.as_node().is_some()
}

/// The Window object that the C++ object a wrapper wraps is, as an event target, if it is one.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn wrappable_as_window(
    cx: impl OnMainThread,
    wrappable: NonNull<c_void>,
) -> Option<NonNull<EventTargetCell>> {
    // NB: A Window is an event target whose cell starts where the Window's does, as EventTarget is its primary base
    //     class, and which has the EVENT_TARGET_IS_WINDOW flag from its construction on.
    // SAFETY: Guaranteed by the caller.
    let is_window = unsafe {
        wrappable_is_event_target(wrappable) && event_target_is_window(cx, wrappable.cast::<EventTargetCell>().as_ref())
    };
    is_window.then_some(wrappable.cast())
}

/// Whether the event target is a Window object.
#[inline(always)]
pub fn event_target_is_window(cx: impl OnMainThread, this: &EventTargetCell) -> bool {
    let target = event_target(cx, this);
    target.core().flags() & EVENT_TARGET_IS_WINDOW != 0
}

/// Whether the event target's core has the flag, one of the EVENT_TARGET_* flags.
#[inline(always)]
pub fn event_target_has_flag(cx: impl OnMainThread, this: &EventTargetCell, flag: u8) -> bool {
    let target = event_target(cx, this);
    target.core().flags() & flag != 0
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

/// Step 2 of the removeEventListener() steps: if the event target's event listener list contains an event listener
/// whose type is `event_type`, whose callback is the JS object `callback`, or null, and whose capture is `capture`,
/// then removes an event listener with the target and that event listener.
/// https://dom.spec.whatwg.org/#dom-eventtarget-removeeventlistener
///
/// # Safety
///
/// `callback`, where it is not none, must be a live callback object.
#[inline(always)]
pub unsafe fn remove_event_listener(
    cx: impl OnMainThread,
    this: &EventTargetCell,
    event_type: &ak::Utf16FlyString,
    callback: Option<NonNull<c_void>>,
    capture: bool,
) {
    let mut main_thread = main_thread(cx);
    let target = event_target(cx, this);
    remove_matching_event_listener(
        &mut main_thread,
        target,
        event_type.raw_identity(),
        callback.map(callback_object_identity),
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
}

// SAFETY: Only made on the main thread, see new(), and neither Send nor Sync.
unsafe impl OnMainThread for OnMainThreadByContract {}

/// The main thread token of a call of the bindings.
#[inline(always)]
pub(crate) fn main_thread(cx: impl OnMainThread) -> MainThread<'static> {
    MainThread::of(cx)
}

/// The event target, as the steps of a member of EventTarget hold it.
#[inline(always)]
pub(crate) fn event_target(cx: impl OnMainThread, this: &EventTargetCell) -> EventTargetRef {
    // SAFETY: The reference to the cell is valid for the call, so the event target is live.
    unsafe { EventTargetRef::from_cell(this, &main_thread(cx)) }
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

/// Whether the Bindings::GCAllocatedWrappable whose cell starts at `wrappable` keeps its wrapper in the main world alive.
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

/// Makes the Bindings::GCAllocatedWrappable whose cell starts at `wrappable` keep its wrapper in the main world alive,
/// which its visit_edges() visits from now on.
///
/// # Safety
///
/// `wrappable` must be the start of the cell of a live Bindings::GCAllocatedWrappable that has a wrapper in the main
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
    // SAFETY: The reference to the cell is valid for the call, so the node is live.
    unsafe { NodeRef::from_cell(node, &main_thread(cx)) }
}

/// The main thread token of a call of the bindings, and the node, as the steps of a member of an interface it
/// implements hold it.
#[inline(always)]
pub(crate) fn main_thread_and_node(cx: impl OnMainThread, cell: &NodeCell) -> (MainThread<'static>, NodeRef) {
    (main_thread(cx), node(cx, cell))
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

/// The cell of a node that the DOM keeps alive for as long as it keeps `this` alive, which the caller holds.
#[inline(always)]
pub(crate) fn cell_of(_this: &NodeCell, node: NodeRef) -> &NodeCell {
    // SAFETY: The node lives as long as the node the caller holds, for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn owner_document(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The ownerDocument getter steps are to return null, if this is a document; otherwise this’s node document.
    if node.node_type() == NodeType::DOCUMENT_NODE {
        return None;
    }
    Some(cell_of(this, node.document()))
}

/// https://dom.spec.whatwg.org/#dom-node-getrootnode
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn get_root_node(cx: impl OnMainThread, this: &NodeCell, composed: bool) -> &NodeCell {
    let node = node(cx, this);
    // The getRootNode(options) method steps are to return this’s shadow-including root if options["composed"] is
    // true; otherwise this’s root.
    let root = match composed {
        true => shadow_including_root(node),
        false => node.root(),
    };
    cell_of(this, root)
}

/// https://w3c.github.io/pointerlock/#dom-documentorshadowroot-pointerlockelement
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
pub unsafe fn pointer_lock_element<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    pointer_lock_target: &NodeCell,
) -> Option<&'a NodeCell> {
    let (this_node, target) = (node(cx, this), node(cx, pointer_lock_target));
    // While the pointer is locked, returns the result of retargeting the element, which is the target for mouse events,
    // against this element if the result and this element are in the same tree, otherwise returns null.
    let candidate = retarget_node(target, this_node);
    (candidate.root() == this_node.root()).then(|| cell_of(this, candidate))
}

/// https://dom.spec.whatwg.org/#concept-node-document
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn node_document(cx: impl OnMainThread, this: &NodeCell) -> &NodeCell {
    let node = node(cx, this);
    cell_of(this, node.document())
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
pub unsafe fn find_shadow_including_descendant(
    cx: impl OnMainThread,
    this: &NodeCell,
    mut predicate: impl FnMut(&NodeCell) -> bool,
) -> Option<&NodeCell> {
    let descendant = shadow_including_inclusive_descendants(node(cx, this))
        .skip(1)
        .find(|descendant| predicate(cell_of(this, *descendant)))?;
    Some(cell_of(this, descendant))
}

/// The behavior of the direct getter of a tree link of the node, which the engine calls only when it does not follow
/// the link itself, see direct_getters::NODE_PARENT_NODE and the other tree links.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn tree_link(cx: impl OnMainThread, this: &NodeCell, link: TreeLink) -> Option<&NodeCell> {
    let node = node(cx, this);
    let linked = match link {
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
    };
    linked.map(|linked| cell_of(this, linked))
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn parent_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The parentElement getter steps are to return this’s parent element.
    node.parent()
        .filter(|parent| parent.is_element())
        .map(|parent| cell_of(this, parent))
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
    let mut main_thread = main_thread(cx);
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

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn first_element_child(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The firstElementChild getter steps are to return the first child that is an element; otherwise null.
    node.children()
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn last_element_child(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The lastElementChild getter steps are to return the last child that is an element; otherwise null.
    core::iter::successors(node.last_child(), |child| child.previous_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn previous_element_sibling(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The previousElementSibling getter steps are to return the first preceding sibling that is an element; otherwise
    // null.
    core::iter::successors(node.previous_sibling(), |sibling| sibling.previous_sibling())
        .find(|sibling| sibling.is_element())
        .map(|sibling| cell_of(this, sibling))
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-nextelementsibling
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn next_element_sibling(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The nextElementSibling getter steps are to return the first following sibling that is an element; otherwise
    // null.
    core::iter::successors(node.next_sibling(), |sibling| sibling.next_sibling())
        .find(|sibling| sibling.is_element())
        .map(|sibling| cell_of(this, sibling))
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn legend_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let legend = node(cx, this);
    let form = legend::form(legend)?;
    Some(cell_of(this, form))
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    constraint_validation::validation_message(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-checkvalidity
pub fn constraint_validation_check_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // The checkValidity() method, when invoked, must run the check validity steps on this element.
    constraint_validation::check_validity_steps(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-reportvalidity
pub fn constraint_validation_report_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // The reportValidity() method, when invoked, must run the report validity steps on this element.
    constraint_validation::report_validity_steps(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface:supported-property-names
pub fn html_all_collection_supported_property_names(
    cx: impl OnMainThread,
    collection: &Collection,
) -> Vec<Utf16FlyString> {
    let mut main_thread = main_thread(cx);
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

/// https://dom.spec.whatwg.org/#dom-domimplementation-createdocumenttype
///
/// `document` is the associated document of this. Answers none where it throws an "InvalidCharacterError" DOMException.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_document_type<'a>(
    cx: impl OnMainThread,
    document: &'a NodeCell,
    name: &ak::Utf16String,
    public_id: ak::Utf16String,
    system_id: ak::Utf16String,
) -> Option<&'a NodeCell> {
    // 1. If name is not a valid doctype name, then throw an "InvalidCharacterError" DOMException.
    if !is_valid_doctype_name(name.as_units()) {
        return None;
    }

    // 2. Return the result of creating a doctype given the associated document of this, name, publicId, and systemId.
    // NB: A doctype keeps its name as an interned string.
    let name = fly_string_of(BorrowedString::of(name));
    let (mut main_thread, document_ref) = main_thread_and_node(cx, document);
    let doctype = node_objects_create_document_type(&mut main_thread, document_ref, name, public_id, system_id);
    Some(cell_of(document, doctype))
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
    hooks::invalidate_style_after_validity_change(&mut main_thread, element);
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
    let (mut main_thread, input) = main_thread_and_node(cx, this);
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
    let (mut main_thread, input) = main_thread_and_node(cx, this);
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
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    input::step_up_or_down(&mut main_thread, input, is_down, n, false).map(|_| ())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-list
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
pub unsafe fn input_list(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let (main_thread, input) = main_thread_and_node(cx, this);
    // The list IDL attribute must return the current suggestions source element, if any, or null otherwise.
    let data_list = input_shadow_tree::suggestions_source_element(&main_thread, input)?;
    Some(cell_of(this, data_list))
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
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    // The type IDL attribute must reflect the respective content attribute of the same name, limited to only known
    // values.
    let local_name = ak::fly_string!("type");
    set_an_attribute_value(&mut main_thread, input, local_name.raw_identity(), value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
pub fn input_set_dimension(cx: impl OnMainThread, this: &NodeCell, is_height: bool, value: u32) {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    // On setting, they must act as if they reflected the respective content attributes of the same name.
    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
    let value = if value > 2147483647 { 0 } else { value };
    let local_name = if is_height {
        ak::fly_string_raw!("height")
    } else {
        ak::fly_string_raw!("width")
    };
    let value = ak::Utf16String::from_utf8(&value.to_string());
    set_an_attribute_value(&mut main_thread, input, local_name, value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub fn input_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    input_state::value(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
pub fn input_set_value(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) -> Result<(), InputException> {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    input_state::set_value_binding(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
pub fn text_control_select(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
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
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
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
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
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
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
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
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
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
    let (mut main_thread, text_control) = main_thread_and_node(cx, this);
    text_control::set_selection_range(&mut main_thread, text_control, Some(start), Some(end), direction)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub fn text_area_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (_main_thread, text_area) = main_thread_and_node(cx, this);
    text_area::api_value(text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
pub fn text_area_set_value(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, text_area) = main_thread_and_node(cx, this);
    text_area::set_value(&mut main_thread, text_area, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub fn text_area_default_value(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (main_thread, text_area) = main_thread_and_node(cx, this);
    text_area::default_value(&main_thread, text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
pub fn text_area_set_default_value(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, text_area) = main_thread_and_node(cx, this);
    let value = BorrowedString::of(value);
    // SAFETY: The list lives on the stack of rooted node lists for the call.
    unsafe {
        with_rooted_node_list(|list| text_area::set_default_value(&mut main_thread, text_area, value, list));
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
pub fn text_area_text_length(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (_main_thread, text_area) = main_thread_and_node(cx, this);
    text_area::text_length(text_area)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fae-form
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn form_associated_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let element = node(cx, this);
    // Listed form-associated elements except for form-associated custom elements have a form IDL attribute, which, on
    // getting, must return the element's form owner, or null if there isn't one.
    let form = form_owner::form_owner(element)?;
    Some(cell_of(this, form))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub fn form_associated_element_form_action(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    form::form_action(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
pub fn set_form_associated_element_form_action(cx: impl OnMainThread, this: &NodeCell, value: ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    form::set_form_action(&mut main_thread, element, value);
}

/// The result of running get the attr-associated element of the reflected target `target` of the element `this`, which
/// an IDL attribute of type Element? that reflects `attribute` returns.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-element
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn attr_associated_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
) -> Option<&NodeCell> {
    let (main_thread, element) = main_thread_and_node(cx, this);
    let associated = attr_associated::get_the_attr_associated_element(&main_thread, element, target, attribute)?;
    Some(cell_of(this, associated))
}

/// Hands `append` each of the attr-associated elements of the reflected target `target` of the element `this` for
/// `attribute`, and returns whether they are not null.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-elements
pub fn attr_associated_elements(
    cx: impl OnMainThread,
    this: &NodeCell,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    mut append: impl FnMut(&NodeCell),
) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, this);
    attr_associated::get_the_attr_associated_elements(&main_thread, element, target, attribute, |attr_element| {
        append(cell_of(this, attr_element));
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
    let mut main_thread = main_thread(cx);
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
    let mut main_thread = main_thread(cx);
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

/// What a test asks of the accessibility tree of `this`, a document or a node of one.
pub fn accessibility_report(cx: impl OnMainThread, this: &NodeCell, report: AccessibilityReport) -> ak::Utf16String {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    aria_role::role_or_default(&mut main_thread, element).map(aria_role::role_name)
}

/// The accessible name of `this`.
/// https://www.w3.org/TR/accname-1.2/#mapping_additional_nd_name
pub fn accessible_name(cx: impl OnMainThread, this: &NodeCell) -> ak::Utf16String {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    accessible_name::accessible_name(&mut main_thread, node, ShouldComputeRole::Yes).0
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    dialog::show(&mut main_thread, element)
}

/// Runs the showModal() method steps for `this`, a dialog element.
#[inline(always)]
pub fn dialog_element_show_modal(cx: impl OnMainThread, this: &NodeCell) -> Result<(), DialogException> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    dialog::show_modal(&mut main_thread, element)
}

/// Runs the close() method steps for `this`, a dialog element, with `return_value`.
#[inline(always)]
pub fn dialog_element_close(cx: impl OnMainThread, this: &NodeCell, return_value: Option<ak::Utf16String>) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    dialog::close(&mut main_thread, element, return_value);
}

/// Runs the requestClose() method steps for `this`, a dialog element, with `return_value`.
#[inline(always)]
pub fn dialog_element_request_close(cx: impl OnMainThread, this: &NodeCell, return_value: Option<ak::Utf16String>) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, document) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    popover::set_popover(&mut main_thread, element, value);
}

/// Runs the set the inner text steps for `this`, an HTML element, with `value`, as the innerText setter does.
#[inline(always)]
pub fn html_element_set_inner_text(cx: impl OnMainThread, this: &NodeCell, value: &ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    inner_text::set_the_inner_text_steps(&mut main_thread, element, value.as_units());
}

/// Runs the outerText setter steps for `this`, an HTML element, with `value`.
#[inline(always)]
pub fn html_element_set_outer_text(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: &ak::Utf16String,
) -> Result<(), OuterTextException> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    inner_text::set_outer_text(&mut main_thread, element, value.as_units())
}

/// Runs the showPopover() method steps for `this`, an HTML element, with `source` as options["source"].
#[inline(always)]
pub fn html_element_show_popover(
    cx: impl OnMainThread,
    this: &NodeCell,
    source: Option<&NodeCell>,
) -> Result<(), PopoverException> {
    let mut main_thread = main_thread(cx);
    let (element, source) = (node(cx, this), source.map(|source| node(cx, source)));
    popover::show_popover_method(&mut main_thread, element, source)
}

/// Runs the hidePopover() method steps for `this`, an HTML element.
#[inline(always)]
pub fn html_element_hide_popover(cx: impl OnMainThread, this: &NodeCell) -> Result<(), PopoverException> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let mut main_thread = main_thread(cx);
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
    let (mut main_thread, option) = main_thread_and_node(cx, this);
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
    let (mut main_thread, option) = main_thread_and_node(cx, this);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn option_form(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let option = node(cx, this);
    let form = option::form(option)?;
    Some(cell_of(this, form))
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
    let (mut main_thread, select) = main_thread_and_node(cx, this);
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
    let (mut main_thread, select) = main_thread_and_node(cx, this);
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
    let (mut main_thread, select) = main_thread_and_node(cx, this);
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
    let mut main_thread = main_thread(cx);
    collection::length(&mut main_thread, collection)
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
/// https://dom.spec.whatwg.org/#dom-nodelist-item
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn collection_item(cx: impl OnMainThread, collection: &Collection, index: u32) -> Option<&NodeCell> {
    // NB: A collection never represents as many nodes as its length then tells it does not know.
    if index == COLLECTION_LENGTH_UNKNOWN {
        return None;
    }
    let mut main_thread = main_thread(cx);
    let node = collection::item(&mut main_thread, collection, index)?;
    // SAFETY: The collection keeps the nodes it represents alive for as long as the caller holds the collection.
    Some(unsafe { &*core::ptr::from_ref(node.cell()) })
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
    let mut main_thread = main_thread(cx);
    let node = collection::named_item(&mut main_thread, collection, key)?;
    // SAFETY: The collection keeps the nodes it represents alive for as long as the caller holds the collection.
    Some(unsafe { &*core::ptr::from_ref(node.cell()) })
}

/// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
pub fn collection_supported_property_names(cx: impl OnMainThread, collection: &Collection) -> Vec<ak::Utf16FlyString> {
    let mut main_thread = main_thread(cx);
    collection::supported_property_names(&mut main_thread, collection)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub fn radio_node_list_value(cx: impl OnMainThread, list: &Collection) -> ak::Utf16String {
    let mut main_thread = main_thread(cx);
    radio_node_list::value(&mut main_thread, list)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub fn set_radio_node_list_value(cx: impl OnMainThread, list: &Collection, value: &ak::Utf16String) {
    let mut main_thread = main_thread(cx);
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
    let (mut main_thread, parent) = main_thread_and_node(cx, this);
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
    pub fn run(self, stop_at_insertion_point: bool) {
        self.parser().run(stop_at_insertion_point);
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
    pub fn run_and_record_source(self) {
        self.parser().run_and_record_source();
    }

    pub fn run_and_record_inserted_source(self, source: &ak::Utf16String) {
        let parser = self.parser();
        parser::set_document_source(parser.document(), source);
        parser.run_until_completion(false);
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
    pub fn run_the_end(self) {
        the_end::run_the_end(self.parser().document().cell(), self.parser());
    }

    /// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
    pub fn abort(self) {
        self.parser().abort(false);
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

/// A number that changes each time the document is associated with a parser.
#[inline(always)]
pub fn document_parser_generation(cx: impl OnMainThread, this: &NodeCell) -> u64 {
    node(cx, this).document_core().parser_generation()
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
#[cfg(not(test))]
pub fn document_create_parser_with_open_input_stream(cx: impl OnMainThread, this: &NodeCell) -> DocumentParser {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    DocumentParser(parser::create_parser_with_open_input_stream(
        &mut main_thread,
        document,
        parser::EncodingConfidence::Irrelevant,
    ))
}

/// Creates a parser of `this`, a document, whose input is `input`, the bytes of a resource.
#[cfg(not(test))]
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
pub fn document_run_the_end_without_an_html_parser(_cx: impl OnMainThread, this: &NodeCell) {
    the_end::run_the_end_without_an_html_parser(this);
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
    _cx: impl OnMainThread,
    this: &NodeCell,
    readiness: DocumentReadyState,
) {
    the_end::update_the_current_document_readiness(this, readiness);
}

/// Discards the scripts that the parser of `this`, a document, left to execute, as document.open() replaces the parser.
#[inline(always)]
pub fn document_discard_pending_scripts_for_open(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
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

/// Erases all event listeners and handlers given each shadow-including inclusive descendant of `this`, as step 9 of the
/// document open steps does.
/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#document-open-steps
pub fn erase_all_event_listeners_and_handlers_of_shadow_including_inclusive_descendants(
    cx: impl OnMainThread,
    this: &NodeCell,
) {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    for_each_shadow_including_inclusive_descendant(document, &mut |node| {
        erase_all_event_listeners_and_handlers(&mut main_thread, node.into());
    });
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
    let (mut main_thread, select) = main_thread_and_node(cx, select);
    // SAFETY: The caller holds the option.
    let option = option.map(|option| unsafe { NodeRef::from_cell(option, &main_thread) });
    options_collection::set_value_of_indexed_property(&mut main_thread, select, index, option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
#[inline(always)]
pub fn set_select_length(cx: impl OnMainThread, this: &NodeCell, value: u32) -> Result<(), OptionsException> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    options_collection::set_length(&mut main_thread, select, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-showpicker
#[inline(always)]
pub fn input_show_picker(cx: impl OnMainThread, this: &NodeCell) -> Result<(), ShowPickerException> {
    let (mut main_thread, input) = main_thread_and_node(cx, this);
    input_activation::show_picker(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
#[inline(always)]
pub fn select_show_picker(cx: impl OnMainThread, this: &NodeCell) -> Result<(), ShowPickerException> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    select_rendering::show_picker(&mut main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn select_item(cx: impl OnMainThread, this: &NodeCell, index: u32) -> Option<&NodeCell> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    let option = options_collection::item(&mut main_thread, select, index)?;
    Some(cell_of(this, option))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn select_named_item<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    let option = options_collection::named_item(&mut main_thread, select, name)?;
    Some(cell_of(this, option))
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
    let mut main_thread = main_thread(cx);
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
    let (mut main_thread, select) = main_thread_and_node(cx, this);
    options_collection::remove_an_option(&mut main_thread, select, index);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-control
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn label_element_control(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let (main_thread, label) = main_thread_and_node(cx, this);
    // The control IDL attribute must return the label element's labeled control, if any, or null if there isn't one.
    let control = label::control(&main_thread, label)?;
    Some(cell_of(this, control))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn label_element_form(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let (main_thread, label) = main_thread_and_node(cx, this);
    let form = label::form(&main_thread, label)?;
    Some(cell_of(this, form))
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
    collection::cached_collection_made_by(&mut main_thread, root, CollectionFilter::All, |_| make().cast()).cast()
}

/// The start of the cell of the collection `which` of `this`, which `this` keeps and returns each time, and which `make`
/// makes the first time.
#[inline(always)]
pub fn child_collection(
    cx: impl OnMainThread,
    this: &NodeCell,
    which: ChildCollection,
    make: impl FnOnce(CollectionRecipe) -> NonNull<c_void>,
) -> NonNull<c_void> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    collection::child_collection(&mut main_thread, node, which, |recipe| make(recipe).cast()).cast()
}

/// The start of the cell of the collection getElementsByTagName() returns with `this` as root, which `make` makes unless
/// `this` keeps one it may return again.
pub fn elements_by_tag_name(
    cx: impl OnMainThread,
    this: &NodeCell,
    qualified_name: Utf16FlyString,
    make: impl FnOnce(CollectionRecipe) -> NonNull<c_void>,
) -> NonNull<c_void> {
    let (mut main_thread, root) = main_thread_and_node(cx, this);
    collection::elements_by_tag_name(&mut main_thread, root, qualified_name, |recipe| make(recipe).cast()).cast()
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn table_child(cx: impl OnMainThread, this: &NodeCell, child: TableChild) -> Option<&NodeCell> {
    let (main_thread, table_element) = main_thread_and_node(cx, this);
    let child = match child {
        TableChild::Caption => table::caption(table_element),
        TableChild::THead => table::t_head(&main_thread, table_element),
        TableChild::TFoot => table::t_foot(&main_thread, table_element),
    }?;
    Some(cell_of(this, child))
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
    let mut main_thread = main_thread(cx);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_table_child(
    cx: impl OnMainThread,
    this: &NodeCell,
    child: TableChild,
) -> Result<&NodeCell, TableException> {
    let (mut main_thread, table_element) = main_thread_and_node(cx, this);
    let child = match child {
        TableChild::Caption => table::create_caption(&mut main_thread, table_element),
        TableChild::THead => table::create_t_head(&mut main_thread, table_element),
        TableChild::TFoot => table::create_t_foot(&mut main_thread, table_element),
    }?;
    Ok(cell_of(this, child))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletecaption
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletethead
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletetfoot
#[inline(always)]
pub fn delete_table_child(cx: impl OnMainThread, this: &NodeCell, child: TableChild) {
    let (mut main_thread, table_element) = main_thread_and_node(cx, this);
    match child {
        TableChild::Caption => table::delete_caption(&mut main_thread, table_element),
        TableChild::THead => table::delete_t_head(&mut main_thread, table_element),
        TableChild::TFoot => table::delete_t_foot(&mut main_thread, table_element),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtbody
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_t_body(cx: impl OnMainThread, this: &NodeCell) -> Result<&NodeCell, TableException> {
    let (mut main_thread, table_element) = main_thread_and_node(cx, this);
    let tbody = table::create_t_body(&mut main_thread, table_element)?;
    Ok(cell_of(this, tbody))
}

/// The element whose rows insertRow() and deleteRow() work on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowsOf {
    Table,
    Section,
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-insertrow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-insertrow
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn insert_row(
    cx: impl OnMainThread,
    this: &NodeCell,
    rows_of: RowsOf,
    index: i32,
) -> Result<&NodeCell, TableException> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    let row = match rows_of {
        RowsOf::Table => table::insert_row_into_table(&mut main_thread, node, index),
        RowsOf::Section => table::insert_row_into_section(&mut main_thread, node, index),
    }?;
    Ok(cell_of(this, row))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
#[inline(always)]
pub fn delete_row(cx: impl OnMainThread, this: &NodeCell, rows_of: RowsOf, index: i32) -> Result<(), TableException> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    match rows_of {
        RowsOf::Table => table::delete_row_from_table(&mut main_thread, node, index),
        RowsOf::Section => table::delete_row_from_section(&mut main_thread, node, index),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn insert_cell(cx: impl OnMainThread, this: &NodeCell, index: i32) -> Result<&NodeCell, TableException> {
    let (mut main_thread, row) = main_thread_and_node(cx, this);
    let cell = table::insert_cell(&mut main_thread, row, index)?;
    Ok(cell_of(this, cell))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
#[inline(always)]
pub fn delete_cell(cx: impl OnMainThread, this: &NodeCell, index: i32) -> Result<(), TableException> {
    let (mut main_thread, row) = main_thread_and_node(cx, this);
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
pub unsafe fn slot_element_assigned_nodes<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    flatten: bool,
    elements_only: bool,
    mut callback: impl FnMut(&'a NodeCell),
) {
    let (mut main_thread, slot) = main_thread_and_node(cx, this);
    slots::for_each_assigned_node(&mut main_thread, slot, flatten, |node| {
        // NB: assignedElements() filters the nodes to contain only Element nodes.
        if !elements_only || node.is_element() {
            callback(cell_of(this, node));
        }
    });
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assign
#[inline(always)]
pub fn slot_element_assign(cx: impl OnMainThread, this: &NodeCell, nodes: &[&NodeCell]) {
    let mut main_thread = main_thread(cx);
    let (slot, nodes) = (
        node(cx, this),
        nodes.iter().map(|&node| self::node(cx, node)).collect::<Vec<_>>(),
    );
    slots::assign(&mut main_thread, slot, &nodes);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-template-content
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn template_element_content(cx: impl OnMainThread, this: &NodeCell) -> &NodeCell {
    let template = node(cx, this);
    // 1. Assert: this's template contents is not a ShadowRoot node.
    let contents = template::template_contents(template);
    assert!(
        !contents.is_shadow_root(),
        "the template contents of a template element in a tree is no shadow root"
    );
    // 2. Return this's template contents.
    cell_of(this, contents)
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let value = BorrowedString::of(value);
    title::set_text(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-htmlfor, as the start of the cell of the
/// DOMTokenList, which the element keeps alive.
#[inline(always)]
pub fn output_element_html_for(cx: impl OnMainThread, this: &NodeCell) -> NonNull<c_void> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    output::html_for(&mut main_thread, element)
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, meter) = main_thread_and_node(cx, this);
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
    let (mut main_thread, progress) = main_thread_and_node(cx, this);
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
    let (mut main_thread, marquee) = main_thread_and_node(cx, this);
    marquee::set_loop(&mut main_thread, marquee, value);
}

/// Turns `this`, a marquee element, on, where `start` is true, or off.
pub fn turn_marquee_on_or_off(cx: impl OnMainThread, this: &NodeCell, start: bool) {
    let (mut main_thread, marquee) = main_thread_and_node(cx, this);
    if start {
        marquee::start(&mut main_thread, marquee);
    } else {
        marquee::stop(&mut main_thread, marquee);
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

/// Sets the member `member` of `this`, an element that creates hyperlinks, to `value`.
#[inline(always)]
pub fn set_hyperlink_member(cx: impl OnMainThread, this: &NodeCell, member: HyperlinkMember, value: ak::Utf16String) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
pub fn hyperlink_element_rel_list(cx: impl OnMainThread, this: &NodeCell) -> NonNull<c_void> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    hyperlink::rel_list(&mut main_thread, element)
}

/// The DOMTokenList of the reflected IDL attribute of `this` that reflects `attribute`, as the start of its cell.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn reflected_token_list(cx: impl OnMainThread, this: &NodeCell, attribute: TokenListAttribute) -> NonNull<c_void> {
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn svg_owner_svg_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let element = node(cx, this);
    crate::dom::svg_graphics_element::owner_svg_element(element).map(|owner| cell_of(this, owner))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGElement__viewportElement
///
/// # Safety
///
/// As for svg_owner_svg_element().
#[inline(always)]
pub unsafe fn svg_viewport_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let element = node(cx, this);
    crate::dom::svg_graphics_element::viewport_element(element).map(|viewport| cell_of(this, viewport))
}

/// The width and height of the ‘viewBox’ of the SVG element `svg`, where it is present and valid.
#[inline(always)]
pub fn svg_element_view_box_size(cx: impl OnMainThread, svg: &NodeCell) -> Option<(f64, f64)> {
    let (main_thread, svg) = main_thread_and_node(cx, svg);
    crate::svg::view_box::view_box_attribute(crate::dom::element::as_element(&main_thread, svg))
        .map(|view_box| (view_box.width, view_box.height))
}

/// Whether the svg element `svg` has a view box that its active SVG view, or else its ‘viewBox’, gives.
#[inline(always)]
pub fn svg_element_has_active_view_box(cx: impl OnMainThread, svg: &NodeCell) -> bool {
    let (main_thread, svg) = main_thread_and_node(cx, svg);
    crate::svg::svg_svg_element::active_view_box(&main_thread, svg).is_some()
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn attr_owner_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The ownerElement getter steps are to return this’s element.
    node.attr_core()
        .expect("the node is an Attr node")
        .owner_element()
        .map(|element| cell_of(this, element))
}

/// The names nodeName answers for the nodes of the types that have one name each, which the getter hands out as C++
/// handed out its interned strings, rather than making a string for each call. Made on first use.
struct ConstantNodeNames(UnsafeCell<Option<[ak::Utf16String; 5]>>);

// SAFETY: Only the main thread, which alone has nodes, reads or writes the names.
unsafe impl Sync for ConstantNodeNames {}

static CONSTANT_NODE_NAMES: ConstantNodeNames = ConstantNodeNames(UnsafeCell::new(None));

/// A name of CONSTANT_NODE_NAMES.
#[derive(Clone, Copy)]
enum ConstantNodeName {
    Text,
    CdataSection,
    Comment,
    Document,
    DocumentFragment,
}

fn constant_node_name(_main_thread: &MainThread<'_>, name: ConstantNodeName) -> ak::Utf16String {
    // SAFETY: Only the main thread, which the token stands for, uses the names, and nothing borrows them across this.
    let names = unsafe { &mut *CONSTANT_NODE_NAMES.0.get() }.get_or_insert_with(|| {
        ["#text", "#cdata-section", "#comment", "#document", "#document-fragment"]
            .map(|name| ak::Utf16String::from_ascii(name.as_bytes()))
    });
    names[name as usize].clone()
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
    if is_in_html_namespace && element.document().document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        return name.ascii_uppercased_as_string();
    }
    name.as_string().to_fly_string()
}

/// https://w3c.github.io/event-timing/#generate-a-css-selector
pub fn generate_a_css_selector(cx: impl OnMainThread, target: &EventTargetCell) -> ak::Utf16String {
    let mut main_thread = main_thread(cx);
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
        let attribute = |main_thread: &mut MainThread<'_>, name: &[u8]| {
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
    // The nodeName getter steps are to return the first matching statement, switching on the interface this
    // implements:
    match node.node_type() {
        // Element
        //     Its HTML-uppercased qualified name.
        NodeType::ELEMENT_NODE => html_uppercased_qualified_name(node).into(),
        // Attr
        //     Its qualified name.
        NodeType::ATTRIBUTE_NODE => node
            .attr_core()
            .expect("an Attr node has an Attr core")
            .qualified_name()
            .parts()
            .as_string()
            .to_fly_string()
            .into(),
        // An exclusive Text node
        //     "#text".
        NodeType::TEXT_NODE => constant_node_name(&main_thread, ConstantNodeName::Text),
        // CDATASection
        //     "#cdata-section".
        NodeType::CDATA_SECTION_NODE => constant_node_name(&main_thread, ConstantNodeName::CdataSection),
        // ProcessingInstruction
        //     Its target.
        NodeType::PROCESSING_INSTRUCTION_NODE => node
            .processing_instruction_core()
            .expect("the node is a processing instruction")
            .target()
            .to_fly_string()
            .into(),
        // Comment
        //     "#comment".
        NodeType::COMMENT_NODE => constant_node_name(&main_thread, ConstantNodeName::Comment),
        // Document
        //     "#document".
        NodeType::DOCUMENT_NODE => constant_node_name(&main_thread, ConstantNodeName::Document),
        // DocumentType
        //     Its name.
        NodeType::DOCUMENT_TYPE_NODE => node
            .document_type_core()
            .expect("the node is a doctype")
            .name()
            .to_fly_string()
            .into(),
        // DocumentFragment
        //     "#document-fragment".
        NodeType::DOCUMENT_FRAGMENT_NODE => constant_node_name(&main_thread, ConstantNodeName::DocumentFragment),
        _ => unreachable!("a node has one of the types of the interfaces that inherit from Node"),
    }
}

/// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
pub unsafe fn parse_html_fragment<'a>(
    cx: impl OnMainThread,
    target: &'a NodeCell,
    input: &ak::Utf16String,
    allow_declarative_shadow_roots: bool,
    scripting_mode: ParserScriptingMode,
    allow_fast_path: bool,
    configuration: Option<Box<SanitizerConfiguration>>,
) -> &'a NodeCell {
    let (mut main_thread, target_node) = main_thread_and_node(cx, target);
    let fragment = parser::parse_html_fragment(
        &mut main_thread,
        target_node,
        input.as_units().into(),
        allow_declarative_shadow_roots,
        scripting_mode,
        allow_fast_path,
        configuration,
    );
    cell_of(target, fragment)
}

/// See fragment_fast_path::try_replace_all_with_parsed_html().
pub fn replace_all_with_fast_parsed_html(cx: impl OnMainThread, element: &NodeCell, markup: &ak::Utf16String) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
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
    let (mut main_thread, node) = main_thread_and_node(cx, node);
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
    let (mut main_thread, node) = main_thread_and_node(cx, node);
    super::xml_serialization::fragment_xml_serialization(&mut main_thread, node, require_well_formed, children_only)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-serializetostring
#[inline(always)]
pub fn xml_serializer_serialize_to_string(
    cx: impl OnMainThread,
    root: &NodeCell,
) -> Result<ak::Utf16String, XmlSerializationException> {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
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
///
/// # Safety
///
/// The node must be live, `exception` must hold no exception.
#[inline(always)]
pub unsafe fn set_text_content(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<&ak::Utf16String>,
    exception: &mut HookException,
) -> bool {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
///
/// # Safety
///
/// The node must be live, `exception` must hold no exception.
#[inline(always)]
pub unsafe fn set_node_value(
    cx: impl OnMainThread,
    this: &NodeCell,
    value: Option<&ak::Utf16String>,
    exception: &mut HookException,
) -> bool {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    let empty = ak::Utf16String::default();
    // SAFETY: The value lives for the call.
    let value = unsafe { string_or_empty(value.map_or(0, ak::Utf16String::raw_identity), &empty) };
    node_interface_set_node_value(&mut main_thread, exception, node, value)
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
#[inline(always)]
pub fn normalize(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
    let main_thread = main_thread(cx);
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
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn split_text(cx: impl OnMainThread, this: &NodeCell, offset: usize) -> Result<&NodeCell, SplitTextError> {
    // https://dom.spec.whatwg.org/#concept-text-split
    // 1. Let length be node’s length.
    let length = character_data_length_in_code_units(cx, this);

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if offset > length {
        return Err(SplitTextError::OffsetIsGreaterThanLength);
    }

    let (mut main_thread, node) = main_thread_and_node(cx, this);
    // NB: split_text_after_checking_offset() runs steps 3 to 9.
    let new_node = split_text_after_checking_offset(&mut main_thread, node, offset)
        .ok_or(SplitTextError::ReplacementOffsetOutOfRange)?;
    Ok(cell_of(this, new_node))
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
    let (mut main_thread, attr) = main_thread_and_node(cx, this);
    set_an_existing_attribute_value(&mut main_thread, exception, attr, value)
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
    let mut main_thread = main_thread(cx);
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
    let mut main_thread = main_thread(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, node, child) = (reference(parent), reference(node), reference(child));
    // 8. Let nodes be node’s children if node is a DocumentFragment node; otherwise « node ».
    // NB: Collected before step 1, see replace::replace().
    with_nodes_to_insert(&mut main_thread, node, None, |main_thread, nodes| {
        replace(main_thread, child, node, parent, nodes)
    })
}

/// https://dom.spec.whatwg.org/#concept-node-pre-remove
///
/// Answers false where it throws a "NotFoundError" DOMException.
#[inline(always)]
pub fn pre_remove(cx: impl OnMainThread, parent: &NodeCell, child: &NodeCell) -> bool {
    let mut main_thread = main_thread(cx);
    let reference = |cell| self::node(cx, cell);
    let (parent, child) = (reference(parent), reference(child));
    remove_pre_remove(&mut main_thread, child, parent)
}

/// https://dom.spec.whatwg.org/#dom-childnode-remove
#[inline(always)]
pub fn remove_from_parent(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
    /// A step that C++ runs threw, whose exception the slot of the clone holds.
    Threw,
}

/// https://dom.spec.whatwg.org/#dom-node-clonenode
///
/// # Safety
///
/// The node must be live, `exception` must hold no exception.
#[inline(always)]
pub unsafe fn clone_node<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    subtree: bool,
    exception: &mut HookException,
) -> Result<&'a NodeCell, CloneNodeError> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);

    // 1. If this is a shadow root, then throw a "NotSupportedError" DOMException.
    if node.class_id().is_a(NodeClassId::ShadowRoot) {
        return Err(CloneNodeError::IsAShadowRoot);
    }

    // 2. Return the result of cloning a node given this with subtree set to subtree.
    // NB: Cloning a node without a document clones it into node's node document, with a null parent and a null
    //     fallbackRegistry. Deeper walks use the list to root suspended parents and their copies.
    let mut cloning = Cloning {
        exception,
        fallback_registry: RawCustomElementRegistry::null(),
        document: node.document(),
    };
    // SAFETY: Guaranteed by the caller.
    let copy = unsafe {
        with_rooted_node_list(|copies| clone_a_node(&mut main_thread, &mut cloning, node, subtree, None, false, copies))
    };
    match copy {
        Ok(copy) => Ok(cell_of(this, copy)),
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
    let (mut main_thread, node) = main_thread_and_node(cx, this);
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
    let (mut main_thread, this) = main_thread_and_node(cx, this);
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
    let (mut main_thread, this) = main_thread_and_node(cx, this);
    node_mixins_insert_adjacent_text(
        &mut main_thread,
        this,
        &BorrowedString::of(where_),
        BorrowedString::of(data),
    )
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

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-width
pub fn canvas_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::canvas::width(&main_thread, canvas)
}

/// https://html.spec.whatwg.org/multipage/canvas.html#dom-canvas-height
pub fn canvas_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::canvas::height(&main_thread, canvas)
}

/// The canvas context mode of the canvas element, and the cell of its context, if it has one.
pub fn canvas_context(cx: impl OnMainThread, this: &NodeCell) -> (CanvasContextMode, Option<NonNull<c_void>>) {
    crate::html::canvas::context(node(cx, this))
}

/// What the canvas element keeps about its canvas in the Compositor.
pub fn canvas_presentation(cx: impl OnMainThread, this: &NodeCell) -> &CanvasPresentation {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::canvas::presentation(&mut main_thread, canvas)
}

/// Sets the canvas context mode of the canvas element, whose mode is none, and binds the context of that mode to it.
pub fn set_canvas_context(
    cx: impl OnMainThread,
    this: &NodeCell,
    mode: CanvasContextMode,
    context: Option<NonNull<c_void>>,
) {
    let (mut main_thread, canvas) = main_thread_and_node(cx, this);
    crate::html::canvas::set_context(&mut main_thread, canvas, mode, context);
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-width
pub fn image_width(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, img) = main_thread_and_node(cx, this);
    crate::html::image::width(&mut main_thread, img)
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-height
pub fn image_height(cx: impl OnMainThread, this: &NodeCell) -> u32 {
    let (mut main_thread, img) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // 1. The user agent should run the unfocusing steps given this.
    //    User agents may instead selectively or uniformly do nothing, for usability reasons.
    html_focus::run_unfocusing_steps(&mut main_thread, element);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-tabindex
pub fn set_tab_index(cx: impl OnMainThread, this: &NodeCell, value: i32) {
    // NB: The tabIndex IDL attribute reflects the tabindex content attribute.
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let value = ak::Utf16String::from_ascii(value.to_string().as_bytes());
    html_element::set_attribute_value(&mut main_thread, element, ak::fly_string_raw!("tabindex"), value);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    let mut main_thread = main_thread(cx);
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
    let raw = |string: &Option<ak::Utf16FlyString>| string.as_ref().map_or(0, ak::Utf16FlyString::raw_identity);
    set_an_attribute_value(
        &mut main_thread,
        element,
        local_name.raw_identity(),
        verified_value,
        raw(&prefix),
        raw(&namespace),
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
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // If a reflected IDL attribute has the type DOMString, then its setter steps are to run this's set the content
    // attribute with the given value.
    set_an_attribute_value(&mut main_thread, element, attribute.raw(), value, 0, 0);
}

/// "Delete the content attribute" `attribute` of the element, which removes an attribute given null, the local name
/// and the element.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#[inline(always)]
pub fn remove_reflected_attribute(cx: impl OnMainThread, this: &NodeCell, attribute: ReflectedAttribute) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, None, attribute.local_name());
}

/// The start of the cell of the element's NamedNodeMap, or none while it has none.
#[inline(always)]
pub fn attribute_map(cx: impl OnMainThread, this: &NodeCell) -> Option<NonNull<c_void>> {
    let element = node(cx, this);
    element.attribute_map_cell().map(NonNull::cast)
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenode
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn get_attribute_node<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    qualified_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // The getAttributeNode(qualifiedName) method steps are to return the result of getting an attribute given
    // qualifiedName and this.
    let index = get_an_attribute_by_name(&mut main_thread, element, BorrowedString::of(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, GetOrRemove::Get)?;
    Some(cell_of(this, attr))
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenodens
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn get_attribute_node_ns<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    // The getAttributeNodeNS(namespace, localName) method steps are to return the result of getting an attribute given
    // namespace, localName, and this.
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, GetOrRemove::Get)?;
    Some(cell_of(this, attr))
}

pub use super::attr::SetAnAttributeResult;

/// https://dom.spec.whatwg.org/#dom-element-setattributenode
///
/// Answers the old attribute, or why it threw, where a step that C++ runs threw the exception that `exception` then
/// holds.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn set_attribute_node<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    attr: &NodeCell,
    exception: &mut HookException,
) -> Result<Option<&'a NodeCell>, SetAnAttributeResult> {
    let mut main_thread = main_thread(cx);
    let reference = |cell| self::node(cx, cell);
    let (element, attr) = (reference(this), reference(attr));
    // The setAttributeNode(attr) and setAttributeNodeNS(attr) methods steps are to return the result of setting an
    // attribute given attr and this.
    let old_attr = set_an_attribute_node(&mut main_thread, exception, attr, element)?;
    Ok(old_attr.map(|old_attr| cell_of(this, old_attr)))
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn named_node_map_item(cx: impl OnMainThread, element: &NodeCell, index: u32) -> Option<&NodeCell> {
    let (mut main_thread, element_ref) = main_thread_and_node(cx, element);
    let attr = attr_named_node_map_item(&mut main_thread, element_ref, index as usize)?;
    Some(cell_of(element, attr))
}

/// The Attr node of the attribute that removing an attribute given `qualified_name` and the element removes, if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn remove_attribute_node_by_name<'a>(
    cx: impl OnMainThread,
    element: &'a NodeCell,
    qualified_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let (mut main_thread, element_ref) = main_thread_and_node(cx, element);
    let index = get_an_attribute_by_name(&mut main_thread, element_ref, BorrowedString::of(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(cell_of(element, attr))
}

/// The Attr node of the attribute that removing an attribute given `namespace`, `local_name` and the element removes,
/// if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn remove_attribute_node_by_namespace_and_local_name<'a>(
    cx: impl OnMainThread,
    element: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let (mut main_thread, element_ref) = main_thread_and_node(cx, element);
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element_ref, namespace, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(cell_of(element, attr))
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributenode
///
/// Answers false where it throws a "NotFoundError" DOMException.
#[inline(always)]
pub fn remove_attribute_node(cx: impl OnMainThread, this: &NodeCell, attr: &NodeCell) -> bool {
    let mut main_thread = main_thread(cx);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn get_element_by_id<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    element_id: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    let node = node(cx, this);
    // The getElementById(elementId) method steps are to return the result of getting an element by ID given this and
    // elementId.
    get_an_element_by_id(node, element_id.as_units()).map(|element| cell_of(this, element))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-queryselector
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
pub unsafe fn query_selector<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    selectors: &ak::Utf16String,
) -> Result<Option<&'a NodeCell>, InvalidSelectors> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    // The querySelector(selectors) method steps are to return the first result of running scope-match a selectors
    // string selectors against this, if the result is not an empty list; otherwise null.
    let element = selector_query::query_selector(&mut main_thread, node, selectors)?;
    Ok(element.map(|element| cell_of(this, element)))
}

/// Runs `steps` with the elements that querySelectorAll() returns the static result of, which stay alive for the call.
/// https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall
pub fn with_query_selector_all<R>(
    cx: impl OnMainThread,
    this: &NodeCell,
    selectors: &ak::Utf16String,
    steps: impl FnOnce(&RootedNodes<'_>) -> R,
) -> Result<R, InvalidSelectors> {
    let (mut main_thread, node) = main_thread_and_node(cx, this);
    // The querySelectorAll(selectors) method steps are to return the static result of running scope-match a selectors
    // string selectors against this.
    selector_query::with_query_selector_all(&mut main_thread, node, selectors, steps)
}

/// https://dom.spec.whatwg.org/#dom-element-matches
pub fn matches(cx: impl OnMainThread, this: &NodeCell, selectors: &ak::Utf16String) -> Result<bool, InvalidSelectors> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    selector_query::matches(&mut main_thread, element, selectors)
}

/// https://dom.spec.whatwg.org/#dom-element-closest
///
/// # Safety
///
/// As for [`query_selector`].
pub unsafe fn closest<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    selectors: &ak::Utf16String,
) -> Result<Option<&'a NodeCell>, InvalidSelectors> {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    let found = selector_query::closest(&mut main_thread, element, selectors)?;
    Ok(found.map(|element| cell_of(this, element)))
}

/// https://dom.spec.whatwg.org/#dom-document-doctype
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn doctype(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The doctype getter steps are to return the child of this that is a doctype; otherwise null.
    node.children()
        .find(|child| child.node_type() == NodeType::DOCUMENT_TYPE_NODE)
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-document-documentelement
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn document_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let node = node(cx, this);
    // The documentElement getter steps are to return this’s document element.
    // NB: The document element of a document is the element whose parent is that document, if it exists; otherwise
    //     null.
    node.children()
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-head
///
/// # Safety
///
/// The returned cell must be held for as long as it is used.
pub unsafe fn document_head(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    // The head attribute, on getting, must return the head element of the document (a head element or null).
    crate::html::title::head_element(node(cx, this)).map(|head| cell_of(this, head))
}

/// https://svgwg.org/svg2-draft/struct.html#__svg__SVGDocument__rootElement
///
/// # Safety
///
/// The returned cell must be held for as long as it is used.
pub unsafe fn document_root_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    unsafe { document_element(cx, this) }
        .filter(|element| node(cx, element).class_id().is_a(NodeClassId::SVGSVGElement))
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
///
/// # Safety
///
/// The returned cell must be held for as long as it is used.
pub unsafe fn fullscreen_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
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
    (candidate.root() == this_node.root()).then(|| cell_of(this, candidate))
}

/// https://w3c.github.io/picture-in-picture/#dom-documentorshadowroot-pictureinpictureelement
///
/// # Safety
///
/// The returned cell must be held for as long as it is used.
pub unsafe fn picture_in_picture_element(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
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
        return Some(cell_of(this, candidate));
    }

    // AD-HOC: An element that was never inserted into this document is not in its tree, but the spec intends to
    //         return it all the same. This adds the step proposed in
    //         https://github.com/w3c/picture-in-picture/pull/253.
    // If this is a Document and candidate's node document is this, return candidate.
    if this_node.is_document() && candidate.document() == this_node {
        return Some(cell_of(this, candidate));
    }

    // 4. Return null.
    None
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn document_current_script(cx: impl OnMainThread, this: &NodeCell) -> Option<(&NodeCell, bool)> {
    let node = node(cx, this);
    let script = node.document_core().current_script()?;
    let is_html_script = script
        .element_core()
        .expect("a script is an element")
        .qualified_name()
        .parts()
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
    Some((cell_of(this, script), is_html_script))
}

/// https://dom.spec.whatwg.org/#dom-document-createdocumentfragment
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_document_fragment(cx: impl OnMainThread, this: &NodeCell) -> &NodeCell {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createDocumentFragment() method steps are to return a new DocumentFragment node whose node document is
    // this.
    let fragment = node_objects_create_document_fragment(&mut main_thread, document);
    cell_of(this, fragment)
}

/// https://dom.spec.whatwg.org/#dom-document-createtextnode
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_text_node(cx: impl OnMainThread, this: &NodeCell, data: ak::Utf16String) -> &NodeCell {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createTextNode(data) method steps are to return a new Text node whose data is data and node document is
    // this.
    let text = create_text(&mut main_thread, document, data);
    cell_of(this, text)
}

/// https://dom.spec.whatwg.org/#dom-document-createcomment
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_comment(cx: impl OnMainThread, this: &NodeCell, data: ak::Utf16String) -> &NodeCell {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // The createComment(data) method steps are to return a new Comment node whose data is data and node document is
    // this.
    let comment = node_objects_create_comment(&mut main_thread, document, data);
    cell_of(this, comment)
}

/// Why createCDATASection() threw.
pub enum CreateCDATASectionError {
    /// A "NotSupportedError" DOMException: this is an HTML document.
    IsAnHTMLDocument,
    /// An "InvalidCharacterError" DOMException: data contains "]]>".
    InvalidData,
}

/// https://dom.spec.whatwg.org/#dom-document-createcdatasection
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_cdata_section(
    cx: impl OnMainThread,
    this: &NodeCell,
    data: ak::Utf16String,
) -> Result<&NodeCell, CreateCDATASectionError> {
    let (mut main_thread, document) = main_thread_and_node(cx, this);

    // 1. If this is an HTML document, then throw a "NotSupportedError" DOMException.
    if document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        return Err(CreateCDATASectionError::IsAnHTMLDocument);
    }

    // 2. If data contains the string "]]>", then throw an "InvalidCharacterError" DOMException.
    if units_contain_ascii_string(data.as_units(), "]]>") {
        return Err(CreateCDATASectionError::InvalidData);
    }

    // 3. Return a new CDATASection node with its data set to data and node document set to this.
    let section = node_objects_create_cdata_section(&mut main_thread, document, data);
    Ok(cell_of(this, section))
}

/// Why createProcessingInstruction() threw.
pub enum CreateProcessingInstructionError {
    /// An "InvalidCharacterError" DOMException: target does not match the Name production.
    InvalidTarget,
    /// An "InvalidCharacterError" DOMException: data contains "?>".
    InvalidData,
}

/// https://dom.spec.whatwg.org/#dom-document-createprocessinginstruction
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_processing_instruction<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    target: &ak::Utf16String,
    data: ak::Utf16String,
) -> Result<&'a NodeCell, CreateProcessingInstructionError> {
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
    Ok(cell_of(this, processing_instruction))
}

/// https://dom.spec.whatwg.org/#dom-document-createattribute
///
/// Answers none where it throws an "InvalidCharacterError" DOMException.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_attribute<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    local_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    // 1. If localName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !qualified_name_is_valid_attribute_local_name(local_name.as_units()) {
        return None;
    }

    let (mut main_thread, document) = main_thread_and_node(cx, this);

    // 2. If this is an HTML document, then set localName to localName in ASCII lowercase.
    // NB: The parts of a qualified name are interned strings.
    let local_name = match document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        true => fly_string_of(BorrowedString::of(&local_name.to_ascii_lowercase())),
        false => fly_string_of(BorrowedString::of(local_name)),
    };

    // 3. Return a new attribute whose local name is localName and node document is this.
    // SAFETY: The interned string lives for the call.
    let name = unsafe { ensure_qualified_name(&mut main_thread, local_name.raw_identity(), 0, 0) };
    let attr = create_attr(&mut main_thread, document, name, ak::Utf16String::default(), None);
    Some(cell_of(this, attr))
}

/// https://dom.spec.whatwg.org/#dom-document-createattributens
///
/// Answers the VALIDATE_AND_EXTRACT_* value that names the DOMException it throws, if it throws one.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn create_attribute_ns<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
) -> Result<&'a NodeCell, u8> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let qualified_name = fly_string_of(BorrowedString::of(qualified_name));

    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "attribute".
    let mut main_thread = main_thread(cx);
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
    Ok(cell_of(this, attr))
}

/// Run the steps of a [CEReactions] construct. Pop the queue and invoke its reactions even when the steps
/// return an exception. https://html.spec.whatwg.org/multipage/custom-elements.html#cereactions
#[inline(always)]
pub fn with_custom_element_reactions<R>(cx: impl OnMainThread, original_steps: impl FnOnce() -> R) -> R {
    // 1. Push a new element queue onto this object's relevant agent's custom element reactions stack.
    let queue = custom_element_reactions::push_element_queue(&mut main_thread(cx));

    // 2. Run the originally-specified steps for this construct, catching any exceptions.
    let value_or_exception = original_steps();

    // 3. Let queue be the result of popping from this object's relevant agent's custom element reactions stack.
    // 4. Invoke custom element reactions in queue.
    custom_element_reactions::pop_element_queue_and_invoke_reactions(&mut main_thread(cx), queue);

    // 5. If an exception was thrown by the original steps, rethrow exception.
    // 6. If a value value was returned from the original steps, return value.
    value_or_exception
}

/// Steps 1 to 5 of https://html.spec.whatwg.org/multipage/custom-elements.html#concept-upgrade-an-element
///
/// Returns false if step 1 returns.
///
/// # Safety
///
/// `definition` must be live.
pub unsafe fn begin_upgrading_an_element(
    cx: impl OnMainThread,
    element: &NodeCell,
    definition: RawCustomElementDefinition,
) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    // SAFETY: Guaranteed by the caller.
    let definition = unsafe { definition.get() }.expect("an element is upgraded with a definition");
    custom_element_algorithms::begin_upgrading_an_element(&mut main_thread, element, definition)
}

/// The custom element registry of `element`, or null.
pub fn custom_element_registry_of_element(cx: impl OnMainThread, element: &NodeCell) -> RawCustomElementRegistry {
    custom_element_registry::look_up_a_custom_element_registry(node(cx, element)).into()
}

/// The custom element definition of `element`, or null.
pub fn custom_element_definition_of_element(cx: impl OnMainThread, element: &NodeCell) -> RawCustomElementDefinition {
    custom_element_registry::custom_element_definition(node(cx, element)).into()
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#look-up-a-custom-element-definition
pub fn look_up_a_custom_element_definition_of_element(
    cx: impl OnMainThread,
    element: &NodeCell,
) -> RawCustomElementDefinition {
    let element = node(cx, element);
    let core = element.element_core().expect("an element has an element core");
    let registry = custom_element_registry::look_up_a_custom_element_registry(element);
    custom_element_registry::look_up_a_custom_element_definition(registry, core.qualified_name().parts(), None).into()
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
///
/// # Safety
///
/// `registry` must be null or live.
pub unsafe fn finish_constructing_an_autonomous_custom_element(
    cx: impl OnMainThread,
    result: &NodeCell,
    document: &NodeCell,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    registry: RawCustomElementRegistry,
) -> Result<(), AutonomousCustomElementError> {
    let (mut main_thread, result) = main_thread_and_node(cx, result);
    let document = node(cx, document);
    // SAFETY: Guaranteed by the caller.
    let registry = unsafe { registry.get() };
    custom_element_algorithms::finish_constructing_an_autonomous_custom_element(
        &mut main_thread,
        result,
        document,
        local_name,
        prefix,
        registry,
    )
}

/// Steps 9.6 to 9.9 of https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors
///
/// # Safety
///
/// `registry` must be null or live, and `definition` live.
pub unsafe fn finish_html_element_constructor(
    cx: impl OnMainThread,
    element: &NodeCell,
    registry: RawCustomElementRegistry,
    definition: RawCustomElementDefinition,
    is_value: Option<&ak::Utf16FlyString>,
) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    // SAFETY: Guaranteed by the caller.
    let (registry, definition) = unsafe { (registry.get(), definition.get()) };
    custom_element_algorithms::finish_html_element_constructor(
        &mut main_thread,
        element,
        registry,
        definition.expect("a constructor has a definition"),
        is_value,
    );
}

/// Steps 9.1 to 9.5 of https://html.spec.whatwg.org/multipage/dom.html#html-element-constructors, for an element of the
/// class `class_id`.
///
/// # Safety
///
/// `document` must be a live document. The returned element is only guaranteed to stay alive until the caller next
/// calls into C++, which any entry point that takes a call context may do, so the caller must root it, as wrapping it
/// does, before then.
pub unsafe fn create_element_for_html_constructor<'a>(
    cx: impl OnMainThread,
    document: &'a NodeCell,
    class_id: NodeClassId,
    local_name: &ak::Utf16FlyString,
) -> &'a NodeCell {
    let (mut main_thread, document_node) = main_thread_and_node(cx, document);
    let element = with_qualified_name(
        &mut main_thread,
        local_name,
        None,
        Some(&crate::namespace::HTML),
        |main_thread, name| {
            create_element_of_class(
                main_thread,
                document_node,
                class_id,
                name,
                0,
                CUSTOM_ELEMENT_STATE_UNDEFINED,
            )
        },
    );
    cell_of(document, element)
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#upgrade-particular-elements-within-a-document
///
/// # Safety
///
/// `registry` and `definition` must be live.
pub unsafe fn upgrade_particular_elements_within_a_document(
    cx: impl OnMainThread,
    registry: RawCustomElementRegistry,
    document: &NodeCell,
    definition: RawCustomElementDefinition,
    local_name: &ak::Utf16FlyString,
    name: Option<&ak::Utf16FlyString>,
) {
    let (mut main_thread, document) = main_thread_and_node(cx, document);
    // SAFETY: Guaranteed by the caller.
    let (registry, definition) = unsafe { (registry.get(), definition.get()) };
    custom_element_registry::upgrade_particular_elements_within_a_document(
        &mut main_thread,
        registry.expect("the caller passes a registry"),
        document,
        definition.expect("the caller passes a definition"),
        local_name,
        name,
    );
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-upgrade
///
/// # Safety
///
/// `registry` must be live.
pub unsafe fn custom_element_registry_upgrade(
    cx: impl OnMainThread,
    registry: RawCustomElementRegistry,
    root: &NodeCell,
) {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
    // SAFETY: Guaranteed by the caller.
    let registry = unsafe { registry.get() }.expect("the caller passes a registry");
    custom_element_registry::upgrade(&mut main_thread, registry, root);
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-customelementregistry-initialize
///
/// # Safety
///
/// `registry` must be live.
pub unsafe fn custom_element_registry_initialize(
    cx: impl OnMainThread,
    registry: RawCustomElementRegistry,
    root: &NodeCell,
) -> Result<(), InitializeError> {
    let (mut main_thread, root) = main_thread_and_node(cx, root);
    // SAFETY: Guaranteed by the caller.
    let registry = unsafe { registry.get() }.expect("the caller passes a registry");
    custom_element_registry::initialize(&mut main_thread, registry, root)
}

/// The options that createElement() and createElementNS() get.
/// https://dom.spec.whatwg.org/#dictdef-elementcreationoptions
pub struct ElementCreationOptions<'a> {
    pub custom_element_registry: Option<RawCustomElementRegistry>,
    pub is: Option<&'a ak::Utf16String>,
}

impl ElementCreationOptions<'_> {
    /// # Safety
    ///
    /// The registry must be null or live.
    unsafe fn to_dictionary(&self) -> document_steps::ElementCreationOptions {
        document_steps::ElementCreationOptions {
            // SAFETY: Guaranteed by the caller.
            custom_element_registry: self.custom_element_registry.map(|registry| unsafe { registry.get() }),
            is: self.is.map(|is| fly_string_of(BorrowedString::of(is))),
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-document-createelement
///
/// # Safety
///
/// The registry of the options must be null or live. Creating the element may run script, and the returned element is
/// only guaranteed to stay alive until the caller next calls into C++, so the caller must root it before then.
pub unsafe fn create_element(
    cx: impl OnMainThread,
    this: &NodeCell,
    local_name: &ak::Utf16String,
    options: &ElementCreationOptions<'_>,
) -> Result<NonNull<NodeCell>, CreateElementError> {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // SAFETY: Guaranteed by the caller.
    let options = unsafe { options.to_dictionary() };
    document_steps::create_element(&mut main_thread, document, BorrowedString::of(local_name), options)
        .map(|element| NonNull::from(element.cell()))
}

/// https://dom.spec.whatwg.org/#dom-document-createelementns
///
/// # Safety
///
/// The registry of the options must be null or live. Creating the element may run script, and the returned element is
/// only guaranteed to stay alive until the caller next calls into C++, so the caller must root it before then.
pub unsafe fn create_element_ns(
    cx: impl OnMainThread,
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
    options: &ElementCreationOptions<'_>,
) -> Result<NonNull<NodeCell>, CreateElementError> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(BorrowedString::of(namespace)));
    let qualified_name = fly_string_of(BorrowedString::of(qualified_name));
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    // SAFETY: Guaranteed by the caller.
    let options = unsafe { options.to_dictionary() };
    document_steps::internal_create_element_ns(&mut main_thread, document, namespace.as_ref(), &qualified_name, options)
        .map(|element| NonNull::from(element.cell()))
}

/// https://dom.spec.whatwg.org/#dom-document-importnode
///
/// # Safety
///
/// `custom_element_registry` must be null or live, and `exception` must hold no exception. The returned node is only
/// guaranteed to stay alive until the caller next calls into C++, so the caller must root it before then.
pub unsafe fn import_node<'a>(
    cx: impl OnMainThread,
    this: &'a NodeCell,
    node: &NodeCell,
    custom_element_registry: RawCustomElementRegistry,
    self_only: bool,
    exception: &mut HookException,
) -> Result<&'a NodeCell, ImportNodeError> {
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    let node = self::node(cx, node);
    let options = document_steps::ImportNodeOptions {
        // SAFETY: Guaranteed by the caller.
        custom_element_registry: unsafe { custom_element_registry.get() },
        self_only,
    };
    // SAFETY: `cx` proves the call runs on the main thread.
    unsafe {
        with_rooted_node_list(|copies| {
            document_steps::import_node(&mut main_thread, document, node, &options, exception, copies)
        })
    }
    .map(|copy| cell_of(this, copy))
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
///
/// # Safety
///
/// The returned fragment is only guaranteed to stay alive until the caller next calls into C++, so the caller must root
/// it, as wrapping it does, before then.
pub unsafe fn create_cue_fragment(cx: impl OnMainThread, document: &NodeCell, nodes: Vec<CueNode>) -> &NodeCell {
    let (mut main_thread, document_node) = main_thread_and_node(cx, document);
    let fragment = with_rooted_nodes(&mut main_thread, |main_thread, tree| {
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
                    let element = create_element_in_html_namespace(main_thread, document_node, &local_name);
                    match kind {
                        CueNodeKind::Voice => {
                            html_element::set_attribute_value(
                                main_thread,
                                element,
                                ak::fly_string_raw!("title"),
                                node.value,
                            );
                        }
                        CueNodeKind::Language => {
                            html_element::set_attribute_value(
                                main_thread,
                                element,
                                ak::fly_string_raw!("lang"),
                                node.value,
                            );
                        }
                        _ => {}
                    }
                    if !node.classes.is_empty() {
                        html_element::set_attribute_value(
                            main_thread,
                            element,
                            ak::fly_string_raw!("class"),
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
    });
    cell_of(document, fragment)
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
    let mut main_thread = main_thread(cx);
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn open_shadow_root(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let element = node(cx, this);
    // 1. Let shadow be this’s shadow root.
    let shadow = element.shadow_root()?;

    // 2. If shadow is null or its mode is "closed", then return null.
    if shadow.is_closed_shadow_root() {
        return None;
    }

    // 3. Return shadow.
    Some(cell_of(this, shadow))
}

/// The shadow root of the element, which is null if the element is no shadow host.
/// https://dom.spec.whatwg.org/#concept-element-shadow-root
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn shadow_root(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let element = node(cx, this);
    Some(cell_of(this, element.shadow_root()?))
}

pub fn ensure_input_shadow_tree(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    if element.class_id() == NodeClassId::HTMLInputElement {
        crate::html::input_shadow_tree::create_shadow_tree_if_needed(&mut main_thread, element);
    }
}

/// https://w3c.github.io/webdriver/#dfn-clear-algorithm
pub fn run_clear_algorithm(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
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
    // SAFETY: Every shadow root starts with a ShadowRootPrefix, which ShadowRoot.cpp asserts, and the caller guarantees
    //         that the node is one.
    &unsafe { prefix_of::<ShadowRootPrefix, _>(core::ptr::from_ref(this)) }.core
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-host
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn shadow_root_host(cx: impl OnMainThread, this: &NodeCell) -> &NodeCell {
    let shadow_root = node(cx, this);
    // The host getter steps are to return this’s host.
    let host = shadow_root.host().expect("a shadow root has a host");
    cell_of(this, host)
}

/// Whether the node is an object of the C++ class `class`, or of a class that descends from it.
#[inline(always)]
pub fn node_is_a(cx: impl OnMainThread, this: &NodeCell, class: NodeClassId) -> bool {
    node(cx, this).class_id().is_a(class)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn template_contents(cx: impl OnMainThread, this: &NodeCell) -> &NodeCell {
    let template = node(cx, this);
    cell_of(this, template::template_contents(template))
}

/// https://dom.spec.whatwg.org/#concept-documentfragment-host
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn document_fragment_host(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let fragment = node(cx, this);
    fragment.host().map(|host| cell_of(this, host))
}

/// https://dom.spec.whatwg.org/#concept-node-replace-all
#[inline(always)]
pub fn replace_all(cx: impl OnMainThread, parent: &NodeCell, node: Option<&NodeCell>) {
    let mut main_thread = main_thread(cx);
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
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::set_action(&mut main_thread, form, value);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
pub fn form_element_rel_list(cx: impl OnMainThread, this: &NodeCell) -> NonNull<c_void> {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::rel_list(&mut main_thread, form)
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
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn form_element_item(cx: impl OnMainThread, this: &NodeCell, index: u32) -> Option<&NodeCell> {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    let element = form::item(&mut main_thread, form, index)?;
    Some(cell_of(this, element))
}

/// What the named property of a form element is.
pub enum FormNamedItem<'a> {
    None,
    One(&'a NodeCell),
    /// A live RadioNodeList of the elements of the form that the filter matches.
    Many(CollectionFilter),
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-nameditem
///
/// # Safety
///
/// As for collection_item().
pub unsafe fn form_element_named_item<'a>(
    cx: impl OnMainThread,
    form: &'a NodeCell,
    name: &ak::Utf16FlyString,
) -> FormNamedItem<'a> {
    let (main_thread, form_ref) = main_thread_and_node(cx, form);
    match form::named_item(&main_thread, form_ref, name) {
        form::NamedItem::None => FormNamedItem::None,
        form::NamedItem::One(node) => FormNamedItem::One(cell_of(form, node)),
        form::NamedItem::Many { images: true } => FormNamedItem::Many(CollectionFilter::NamedFormImages),
        form::NamedItem::Many { images: false } => FormNamedItem::Many(CollectionFilter::NamedFormControls),
    }
}

/// What the named property of a document or a window with a name is, of the elements that it can be.
pub enum NamedElement<'a> {
    /// The only element with the name.
    One(&'a NodeCell),
    /// None or several, which an HTMLCollection rooted at the document whose filter is this finds.
    Collection(CollectionFilter),
}

/// The named elements of the document with the name, which are in a document tree with the document as their root.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-nameditem
///
/// # Safety
///
/// As for collection_item().
pub unsafe fn document_named_element<'a>(
    cx: impl OnMainThread,
    document: &'a NodeCell,
    name: &ak::Utf16FlyString,
) -> NamedElement<'a> {
    let (main_thread, document_ref) = main_thread_and_node(cx, document);
    match named_properties::document_named_elements(&main_thread, document_ref, name.as_units()) {
        named_properties::NamedElements::One(element) => NamedElement::One(cell_of(document, element)),
        named_properties::NamedElements::NoneOrSeveral => {
            NamedElement::Collection(CollectionFilter::NamedElementsOfDocument)
        }
    }
}

/// The elements among the named objects of the window whose associated Document is the document with the name.
/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-window-nameditem-filter
///
/// # Safety
///
/// As for collection_item().
pub unsafe fn window_named_element<'a>(
    cx: impl OnMainThread,
    document: &'a NodeCell,
    name: &ak::Utf16FlyString,
) -> NamedElement<'a> {
    let (main_thread, document_ref) = main_thread_and_node(cx, document);
    match named_properties::window_named_elements(&main_thread, document_ref, name) {
        named_properties::NamedElements::One(element) => NamedElement::One(cell_of(document, element)),
        named_properties::NamedElements::NoneOrSeveral => {
            NamedElement::Collection(CollectionFilter::NamedElementsOfWindow)
        }
    }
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

/// Whether the element has either an id attribute or a name attribute equal to `name`.
pub fn has_id_or_name(cx: impl OnMainThread, element: &NodeCell, name: &ak::Utf16String) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);
    form::id_or_name_is(&main_thread, element, name.as_units())
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
pub fn form_element_submit(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::submit(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
pub fn form_element_request_submit(
    cx: impl OnMainThread,
    this: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<(), RequestSubmitError> {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    let submitter = submitter.map(|submitter| node(cx, submitter));
    form::request_submit(&mut main_thread, form, submitter)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
pub fn form_element_reset(cx: impl OnMainThread, this: &NodeCell) {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::reset(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
pub fn form_element_check_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::check_validity(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
pub fn form_element_report_validity(cx: impl OnMainThread, this: &NodeCell) -> bool {
    let (mut main_thread, form) = main_thread_and_node(cx, this);
    form::report_validity(&mut main_thread, form)
}

/// The entry list that the FormData constructor sets its entry list to, given `form` and `submitter`, a handle that
/// the caller takes, see Bindings/Rust/src/html/form_submission.rs.
/// https://xhr.spec.whatwg.org/#dom-formdata
pub fn form_data_entry_list(
    cx: impl OnMainThread,
    form: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<NonNull<c_void>, FormDataError> {
    let (mut main_thread, form) = main_thread_and_node(cx, form);
    let submitter = submitter.map(|submitter| node(cx, submitter));
    form_submission::form_data_entry_list(&mut main_thread, form, submitter).map(form_submission::EntryList::into_raw)
}

pub use crate::html::title::SetBodyError;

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
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    let value = BorrowedString::of(value);
    match crate::html::title::set_document_title(&mut main_thread, document, value) {
        Ok(()) => PreInsertValidity::Valid,
        Err(validity) => validity,
    }
}

/// The body IDL attribute of `this`, a document.
///
/// # Safety
///
/// The returned node is only guaranteed to stay alive until the caller next calls into C++, which any entry point that
/// takes a call context may do, so the caller must root it, as wrapping it does, before then.
#[inline(always)]
pub unsafe fn document_body(cx: impl OnMainThread, this: &NodeCell) -> Option<&NodeCell> {
    let document = node(cx, this);
    crate::html::title::body_element(document).map(|body| cell_of(this, body))
}

/// Sets the body IDL attribute of `this`, a document, to `new_body`.
#[inline(always)]
pub fn set_document_body(
    cx: impl OnMainThread,
    this: &NodeCell,
    new_body: Option<&NodeCell>,
) -> Result<(), SetBodyError> {
    let mut main_thread = main_thread(cx);
    let reference = |cell| self::node(cx, cell);
    let (document, new_body) = (reference(this), new_body.map(reference));
    crate::html::title::set_document_body(&mut main_thread, document, new_body)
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
    let (mut main_thread, document) = main_thread_and_node(cx, this);
    crate::html::body::set_document_body_color(&mut main_thread, document, color, value);
}

/// The MediaCore of `this`, a media element.
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
unsafe fn media_core_of(this: &NodeCell) -> &crate::html::media::MediaCore {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { crate::html::media::media_element(this) };
    let core: *const crate::html::media::MediaCore = crate::html::media::media_core(&element);
    // SAFETY: The MediaCore lives in the element, which outlives the borrow of its cell.
    unsafe { &*core }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn media_current_src(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    unsafe { media_core_of(this) }.current_src.to_utf16_string()
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn media_network_state(this: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    u16::from(unsafe { media_core_of(this) }.network_state.get())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn media_ready_state(this: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    u16::from(unsafe { media_core_of(this) }.ready_state.get())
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
}

/// Whether the flag `flag` of `this`, a media element, is set.
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn media_flag(this: &NodeCell, flag: MediaFlag) -> bool {
    let flag = match flag {
        MediaFlag::Seeking => crate::html::media::MEDIA_SEEKING,
        MediaFlag::Paused => crate::html::media::MEDIA_PAUSED,
        MediaFlag::Ended => crate::html::media::MEDIA_ENDED,
        MediaFlag::Muted => crate::html::media::MEDIA_MUTED,
        MediaFlag::IsPlayingAudio => crate::html::media::MEDIA_IS_PLAYING_AUDIO,
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { media_core_of(this) }.has(flag)
}

pub fn set_media_ready_state(cx: impl OnMainThread, this: &NodeCell, ready_state: u8) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::set_ready_state(&mut main_thread, element, ready_state);
}

pub fn set_media_paused(cx: impl OnMainThread, this: &NodeCell, paused: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::set_paused(&mut main_thread, element, paused);
}

pub fn set_media_seeking(cx: impl OnMainThread, this: &NodeCell, seeking: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, this);
    crate::html::media::set_seeking(&mut main_thread, element, seeking);
}

/// The numbers of a media element that its duration, defaultPlaybackRate, playbackRate and volume attributes return.
#[derive(Clone, Copy)]
pub enum MediaNumber {
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
    Duration,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
    DefaultPlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
    PlaybackRate,
    /// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
    Volume,
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
pub unsafe fn media_buffered_ranges(this: &NodeCell) -> Vec<(f64, f64)> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { crate::html::media::media_element(this) };
    crate::html::media::buffered_ranges(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
pub unsafe fn media_seekable_range(this: &NodeCell) -> Option<(f64, f64)> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { crate::html::media::media_element(this) };
    crate::html::media::seekable_range(&mut main_thread, element)
}

/// The number `number` of `this`, a media element.
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn media_number(this: &NodeCell, number: MediaNumber) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let core = unsafe { media_core_of(this) };
    match number {
        MediaNumber::Duration => core.duration.get(),
        // NB: A media element whose assigned media provider object is a MediaStream always plays at the rate 1.0.
        //     https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
        MediaNumber::DefaultPlaybackRate if core.has(crate::html::media::MEDIA_HAS_MEDIA_STREAM_PROVIDER) => 1.0,
        MediaNumber::PlaybackRate if core.has(crate::html::media::MEDIA_HAS_MEDIA_STREAM_PROVIDER) => 1.0,
        MediaNumber::DefaultPlaybackRate => core.default_playback_rate.get(),
        MediaNumber::PlaybackRate => core.playback_rate.get(),
        MediaNumber::Volume => core.volume.get(),
    }
}

/// The steps of a media element that its setters and its load(), fastSeek() and pause() methods run.
#[derive(Clone, Copy)]
pub enum MediaSteps {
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
///
/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
pub unsafe fn media_steps(this: &NodeCell, steps: MediaSteps, value: f64) -> MediaException {
    use crate::html::media;
    // SAFETY: Guaranteed by the caller.
    unsafe {
        match steps {
            MediaSteps::Load => media::rust_html_media_load_element(this, true),
            MediaSteps::SetCurrentTime => {
                media::rust_html_media_set_current_time(this, value);
                MediaException::None
            }
            MediaSteps::FastSeek => {
                media::rust_html_media_fast_seek(this, value);
                MediaException::None
            }
            MediaSteps::SetDefaultPlaybackRate => {
                let (mut main_thread, element) = media::media_element(this);
                media::set_default_playback_rate(&mut main_thread, element, value);
                MediaException::None
            }
            MediaSteps::SetPlaybackRate => {
                let (mut main_thread, element) = media::media_element(this);
                media::set_playback_rate(&mut main_thread, element, value)
            }
            MediaSteps::SetVolume => media::rust_html_media_set_volume(this, value),
            MediaSteps::SetMuted => {
                media::rust_html_media_set_muted(this, value != 0.0);
                MediaException::None
            }
            MediaSteps::Pause => {
                media::rust_html_media_pause(this);
                MediaException::None
            }
        }
    }
}
