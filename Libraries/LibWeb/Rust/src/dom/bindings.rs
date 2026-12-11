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
use super::attr::AttrCore;
use super::attr::GetOrRemove;
use super::attr::NAMED_NODE_MAP_CORE_OFFSET;
use super::attr::NamedNodeMapCore;
use super::attr::attr_value as attr_core_value;
use super::attr::get_or_remove_attribute_node;
use super::attr::named_node_map_item as attr_named_node_map_item;
use super::attr::set_an_attribute_node;
use super::attr::set_an_existing_attribute_value;
use super::attributes::HTML_NAMESPACE;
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
use super::collection::CollectionCell;
pub use super::collection::CollectionFilter;
use super::collection::cached_collection;
pub use super::dispatch::EVENT_TYPES_CONSIDERED_FOR_EVENT_TIMING;
pub use super::dispatch::PlatformInputEvent;
pub use super::dispatch::PlatformKeyboardEvent;
pub use super::dispatch::UserInputEventType;
use super::dispatch::event_composed_path as dispatch_event_composed_path;
use super::dispatch::retarget_node;
pub use super::event::EventCell;
use super::event::EventRef;
use super::event_listeners::callback_object_identity;
use super::event_listeners::contains_matching_event_listener;
use super::event_listeners::default_passive_value_of_type;
use super::event_listeners::remove_matching_event_listener;
use super::event_target::EVENT_TARGET_IS_WINDOW;
pub use super::event_target::EventTargetCell;
use super::event_target::EventTargetRef;
use super::hooks;
pub use super::hooks::FallbackRegistry;
pub use super::hooks::HookException;
pub use super::hooks::TokenListAttribute;
use super::id_map::get_an_element_by_id;
use super::insert::with_nodes_to_insert;
use super::node::Node;
use super::node::NodeCell;
use super::node::decompress;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::DocumentCore;
use super::node_core::NodeCore;
use super::node_core::NodeType;
use super::node_interface::node_value as node_interface_node_value;
use super::node_interface::set_node_value as node_interface_set_node_value;
use super::node_interface::set_text_content as node_interface_set_text_content;
use super::node_interface::string_or_empty;
use super::node_interface::text_content as node_interface_text_content;
pub use super::node_mixins::NodeOrString;
pub use super::node_mixins::NodeOrStringKind;
pub use super::node_mixins::NodesOrStringsMethod;
use super::node_mixins::insert_nodes_or_strings as node_mixins_insert_nodes_or_strings;
use super::node_objects::DOM_IMPLEMENTATION_DOCUMENT_OFFSET;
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
use super::prefix::AttrPrefix;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::DocumentPrefix;
use super::prefix::ElementPrefix;
use super::prefix::NodePrefix;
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
use super::range::RANGE_CORE_OFFSET;
pub use super::range::RangeCell;
pub use super::range::RangeComparison;
use super::range::RangeCore;
pub use super::range::RangeException;
pub use super::range::RangeInterface;
pub use super::range::RelativeBoundaryPointPosition;
pub use super::range::SetBoundaryPoints;
use super::range::position_of_boundary_point as range_position_of_boundary_point;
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
use super::remove::pre_remove as remove_pre_remove;
use super::remove::remove;
use super::replace::replace;
use super::replace::replace_all_collecting;
use super::rooted_nodes::with_rooted_node_list;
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
pub use super::xml_serialization::XmlSerializationException;
use super::xml_serialization::serialize_to_string as xml_serialization_serialize_to_string;
use crate::html::all_collection;
use crate::html::all_collection::AllNamedElements;
use crate::html::all_collection::HTML_ALL_COLLECTION_ROOT_OFFSET;
use crate::html::attr_associated;
pub use crate::html::attr_associated::ReflectedElementAttribute;
use crate::html::autocomplete as html_autocomplete;
use crate::html::button;
pub use crate::html::close_watcher::CloseWatcherException;
pub use crate::html::close_watcher::CloseWatcherId;
pub use crate::html::close_watcher::CloseWatcherScriptOps;
pub use crate::html::close_watcher::close_for_script as close_watcher_close;
pub use crate::html::close_watcher::destroy_for_script as close_watcher_destroy;
pub use crate::html::close_watcher::establish_for_script as close_watcher_establish;
pub use crate::html::close_watcher::request_to_close_for_script as close_watcher_request_close;
use crate::html::constraint_validation;
use crate::html::constraint_validation::ELEMENT_INTERNALS_TARGET_ELEMENT_OFFSET;
pub use crate::html::constraint_validation::{
    VALIDITY_ALL, VALIDITY_BAD_INPUT, VALIDITY_CUSTOM_ERROR, VALIDITY_PATTERN_MISMATCH, VALIDITY_RANGE_OVERFLOW,
    VALIDITY_RANGE_UNDERFLOW, VALIDITY_STEP_MISMATCH, VALIDITY_STOP_AT_FIRST, VALIDITY_TOO_LONG, VALIDITY_TOO_SHORT,
    VALIDITY_TYPE_MISMATCH, VALIDITY_VALUE_MISSING,
};
use crate::html::dialog;
pub use crate::html::dialog::DialogException;
use crate::html::form;
pub use crate::html::form::RequestSubmitError;
use crate::html::form_owner;
use crate::html::form_submission;
pub use crate::html::form_submission::EntryListOps;
pub use crate::html::form_submission::EntryListSerialization;
pub use crate::html::form_submission::FormDataError;
pub use crate::html::form_submission::register_entry_list_ops;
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
use crate::html::input_state;
pub use crate::html::key_input::InputType;
pub use crate::html::key_input::TargetRange;
pub use crate::html::key_input::produces_keypress;
use crate::html::label;
use crate::html::legend;
use crate::html::marquee;
pub use crate::html::media::MediaException;
use crate::html::option;
pub use crate::html::option::OptionMember;
use crate::html::options_collection;
use crate::html::options_collection::AddBefore;
pub use crate::html::options_collection::OptionsException;
use crate::html::output;
use crate::html::popover;
pub use crate::html::popover::PopoverException;
use crate::html::radio_button_group;
use crate::html::radio_node_list;
use crate::html::reflected_token_lists;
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
use crate::html::title;
use crate::stage::MainThread;
use crate::svg::reflected_objects;
pub use crate::svg::reflected_objects::SynchronizeSteps as SvgSynchronizeSteps;

crate::stage::main_thread_ffi_entries!(without_host);

// The offsets that the engine follows from a node to the node a direct getter returns, and on to that node's wrapper
// in the main world, which it returns without calling the getter. See JS::DirectGetterConfiguration.

/// The offset of Bindings::Wrappable::m_main_world_wrapper, a GC::Weak, in a node.
pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
/// The offset of the GC::Member that names the parent of a node.
pub const NODE_PARENT_NODE_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::PARENT_OFFSET;
/// The offset of the GC::Member that names the first child of a node.
pub const NODE_FIRST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::FIRST_CHILD_OFFSET;
/// The offset of the GC::Member that names the last child of a node.
pub const NODE_LAST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::LAST_CHILD_OFFSET;
/// The offset of the GC::Member that names the previous sibling of a node.
pub const NODE_PREVIOUS_SIBLING_OFFSET: usize =
    core::mem::offset_of!(NodePrefix, core) + NodeCore::PREVIOUS_SIBLING_OFFSET;
/// The offset of the GC::Member that names the next sibling of a node.
pub const NODE_NEXT_SIBLING_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::NEXT_SIBLING_OFFSET;
/// The offset of the GC::Member that names the script element that a document's currentScript returns.
pub const DOCUMENT_CURRENT_SCRIPT_OFFSET: usize =
    core::mem::offset_of!(DocumentPrefix, core) + DocumentCore::CURRENT_SCRIPT_OFFSET;
/// The offset of the GC::Member that names the element of an Attr node.
pub const ATTR_OWNER_ELEMENT_OFFSET: usize = core::mem::offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET;

/// The offset of the GC::Member that names the target of an event.
pub const EVENT_TARGET_OFFSET: usize = crate::dom::event::EVENT_TARGET_MEMBER_OFFSET;

/// The booleans of an event that its cancelBubble, bubbles, cancelable, returnValue, defaultPrevented and composed
/// attributes return.
#[derive(Clone, Copy)]
pub enum EventBoolean {
    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    CancelBubble,
    /// https://dom.spec.whatwg.org/#dom-event-bubbles
    Bubbles,
    /// https://dom.spec.whatwg.org/#dom-event-cancelable
    Cancelable,
    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    ReturnValue,
    /// https://dom.spec.whatwg.org/#dom-event-defaultprevented
    DefaultPrevented,
    /// https://dom.spec.whatwg.org/#dom-event-composed
    Composed,
    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    IsTrusted,
    /// https://dom.spec.whatwg.org/#dispatch-flag
    Dispatch,
}

/// The boolean `which` of `this`, an event.
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_boolean(this: &EventCell, which: EventBoolean) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    let core = event.core();
    match which {
        // The cancelBubble getter steps are to return true if this's stop propagation flag is set; otherwise false.
        EventBoolean::CancelBubble => core.stop_propagation(),
        EventBoolean::Bubbles => core.bubbles(),
        EventBoolean::Cancelable => core.cancelable(),
        // The returnValue getter steps are to return false if this's canceled flag is set; otherwise true.
        EventBoolean::ReturnValue => !core.canceled(),
        // The defaultPrevented getter steps are to return true if this's canceled flag is set; otherwise false.
        EventBoolean::DefaultPrevented => core.canceled(),
        EventBoolean::Composed => core.composed(),
        // The isTrusted attribute must return the value it was initialized to.
        EventBoolean::IsTrusted => core.is_trusted(),
        EventBoolean::Dispatch => core.dispatch(),
    }
}

/// https://dom.spec.whatwg.org/#dom-event-type
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_type(this: &EventCell) -> Utf16FlyString {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The event holds a reference to its type, which this takes one of its own of.
    unsafe { Utf16FlyString::from_raw_borrowed(event.type_raw()) }
}

/// https://dom.spec.whatwg.org/#dom-event-timestamp
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_time_stamp(this: &EventCell) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    unsafe { EventRef::from_cell(this, &main_thread) }.time_stamp()
}

/// The steps of an event that its methods and attribute setters run.
#[derive(Clone, Copy)]
pub enum EventSteps {
    /// https://dom.spec.whatwg.org/#dom-event-stoppropagation
    StopPropagation,
    /// https://dom.spec.whatwg.org/#dom-event-stopimmediatepropagation
    StopImmediatePropagation,
    /// https://dom.spec.whatwg.org/#dom-event-preventdefault
    PreventDefault,
    /// https://dom.spec.whatwg.org/#dom-event-cancelbubble
    SetCancelBubble(bool),
    /// https://dom.spec.whatwg.org/#dom-event-returnvalue
    SetReturnValue(bool),
}

/// Runs the steps `which` of `this`, an event.
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn run_event_steps(this: &EventCell, which: EventSteps) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    let core = event.core();
    match which {
        // The stopPropagation() method steps are to set this's stop propagation flag.
        EventSteps::StopPropagation => core.set_stop_propagation(),
        // The stopImmediatePropagation() method steps are to set this's stop propagation flag and this's stop immediate
        // propagation flag.
        EventSteps::StopImmediatePropagation => {
            core.set_stop_propagation();
            core.set_stop_immediate_propagation();
        }
        // The preventDefault() method steps are to set the canceled flag with this.
        EventSteps::PreventDefault => core.set_the_canceled_flag(),
        // The cancelBubble setter steps are to set this's stop propagation flag if the given value is true; otherwise
        // do nothing.
        EventSteps::SetCancelBubble(value) => {
            if value {
                core.set_stop_propagation();
            }
        }
        // The returnValue setter steps are to set the canceled flag with this if the given value is false; otherwise do
        // nothing.
        EventSteps::SetReturnValue(value) => {
            if !value {
                core.set_the_canceled_flag();
            }
        }
    }
}

/// A flag or attribute of an event that the bindings set, see set_event_state().
#[derive(Clone, Copy)]
pub enum EventState {
    /// Initializes the event's isTrusted attribute to the value.
    /// https://dom.spec.whatwg.org/#dom-event-istrusted
    IsTrusted(bool),
    /// Sets or unsets the event's initialized flag.
    /// https://dom.spec.whatwg.org/#initialized-flag
    Initialized(bool),
    /// Sets the event's canceled flag, whatever its cancelable attribute and in passive listener flag.
    /// https://dom.spec.whatwg.org/#canceled-flag
    Canceled,
    /// Makes the event one that is dispatched only to the listeners of one wrapper world.
    ForOneWorld,
    /// Sets or unsets the event's in passive listener flag.
    /// https://dom.spec.whatwg.org/#in-passive-listener-flag
    InPassiveListener(bool),
}

/// Sets the state `which` of `this`, an event.
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_event_state(this: &EventCell, which: EventState) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    let core = event.core();
    match which {
        EventState::IsTrusted(is_trusted) => core.set_is_trusted(is_trusted),
        EventState::Initialized(initialized) => core.set_initialized(initialized),
        EventState::Canceled => core.set_canceled(),
        EventState::ForOneWorld => core.set_for_one_world(),
        EventState::InPassiveListener(in_passive_listener) => core.set_in_passive_listener(in_passive_listener),
    }
}

/// Sets the target of `this`, an event, to `target`.
/// https://dom.spec.whatwg.org/#event-target
///
/// # Safety
///
/// The event, and the target if given, must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_event_target(this: &EventCell, target: Option<&EventTargetCell>) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The target is live.
    let target = target.map(|target| unsafe { EventTargetRef::from_cell(target, &main_thread) });
    event.core().set_target(target);
}

/// The relatedTarget of `this`, an event, unretargeted.
/// https://dom.spec.whatwg.org/#event-relatedtarget
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_related_target(this: &EventCell) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The event is live, and keeps its related target alive.
    let related_target = unsafe { event.core().related_target() }?;
    NonNull::new(related_target.as_ptr().cast_mut())
}

/// Sets the relatedTarget of `this`, an event, to `related_target`.
/// https://dom.spec.whatwg.org/#event-relatedtarget
///
/// # Safety
///
/// The event, and the related target if given, must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_event_related_target(this: &EventCell, related_target: Option<&EventTargetCell>) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The related target is live.
    let related_target = related_target.map(|target| unsafe { EventTargetRef::from_cell(target, &main_thread) });
    event.core().set_related_target(related_target);
}

/// Why dispatchEvent() threw an "InvalidStateError" DOMException.
pub enum DispatchEventError {
    /// The event's dispatch flag is set.
    BeingDispatched,
    /// The event's initialized flag is not set.
    NotInitialized,
}

/// Steps 1 and 2 of dispatchEvent(), which come before dispatching the event.
/// https://dom.spec.whatwg.org/#dom-eventtarget-dispatchevent
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn prepare_to_dispatch_event_for_bindings(event: &EventCell) -> Result<(), DispatchEventError> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(event, &main_thread) };
    let core = event.core();

    // 1. If event's dispatch flag is set, or if its initialized flag is not set, then throw an "InvalidStateError"
    //    DOMException.
    if core.dispatch() {
        return Err(DispatchEventError::BeingDispatched);
    }
    if !core.initialized() {
        return Err(DispatchEventError::NotInitialized);
    }

    // 2. Initialize event's isTrusted attribute to false.
    core.set_is_trusted(false);
    Ok(())
}

/// Dispatches `event`, which prepare_to_dispatch_event_for_bindings() made not trusted, to `target`, for
/// dispatchEvent(), and returns false if the event's canceled flag is set, and true otherwise. `is_mouse_event` tells
/// whether the event is a MouseEvent object.
/// https://dom.spec.whatwg.org/#concept-event-dispatch
///
/// # Safety
///
/// The event and the target must be live, which the caller keeps them for as long as the call takes, and the call must
/// be made on the main thread.
pub unsafe fn dispatch_untrusted_event(
    event: &EventCell,
    target: &EventTargetCell,
    is_mouse_event: impl FnOnce() -> bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The event and the target are live.
    let (event, target) = unsafe {
        (
            EventRef::from_cell(event, &main_thread),
            EventTargetRef::from_cell(target, &main_thread),
        )
    };
    super::dispatch::dispatch_untrusted_event(&mut main_thread, event, target, is_mouse_event)
}

/// https://w3c.github.io/uievents/#dom-uievent-detail
///
/// # Safety
///
/// The event must be a live UIEvent.
#[inline(always)]
pub unsafe fn ui_event_detail(this: &EventCell) -> i32 {
    // SAFETY: A UIEvent keeps its detail UI_EVENT_DETAIL_OFFSET bytes into its cell, which UIEvent.cpp asserts, and the
    //         caller passes a live one.
    unsafe {
        core::ptr::from_ref(this)
            .byte_add(crate::dom::event::UI_EVENT_DETAIL_OFFSET)
            .cast::<i32>()
            .read()
    }
}

/// https://dom.spec.whatwg.org/#dom-event-eventphase
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_phase(this: &EventCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    u16::from(event.core().event_phase())
}

/// https://dom.spec.whatwg.org/#dom-event-target
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_target_attribute(this: &EventCell) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The event is live, and keeps its target alive.
    let target = unsafe { event.core().target() }?;
    NonNull::new(target.as_ptr().cast_mut())
}

/// https://dom.spec.whatwg.org/#dom-event-composedpath
///
/// The event keeps the targets alive until it is dispatched anew, which no step that does not run script does.
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
pub unsafe fn event_composed_path(this: &EventCell) -> Vec<NonNull<EventTargetCell>> {
    // SAFETY: Guaranteed by the caller.
    let composed_path = unsafe { dispatch_event_composed_path(this) };
    composed_path
        .into_iter()
        .filter_map(|target| NonNull::new(target.as_ptr().cast_mut()))
        .collect()
}

/// https://dom.spec.whatwg.org/#dom-event-currenttarget
///
/// # Safety
///
/// The event must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_current_target(this: &EventCell) -> Option<NonNull<EventTargetCell>> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event is live.
    let event = unsafe { EventRef::from_cell(this, &main_thread) };
    // SAFETY: The event is live, and keeps its current target alive.
    let current_target = unsafe { event.core().current_target() }?;
    NonNull::new(current_target.as_ptr().cast_mut())
}

/// The offset of the GC::Member that names the start node of a range.
pub const ABSTRACT_RANGE_START_CONTAINER_OFFSET: usize = RANGE_CORE_OFFSET + RangeCore::START_CONTAINER_OFFSET;
/// The offset of the GC::Member that names the end node of a range.
pub const ABSTRACT_RANGE_END_CONTAINER_OFFSET: usize = RANGE_CORE_OFFSET + RangeCore::END_CONTAINER_OFFSET;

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

/// Whether the C++ object that a wrapper wraps is a range that implements `interface`.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn wrappable_is_range(wrappable: NonNull<c_void>, interface: RangeInterface) -> bool {
    // NB: A range keeps its embedder type id where a node keeps its class id, see DOM::AbstractRange.
    // SAFETY: Guaranteed by the caller.
    let type_id = unsafe { node_class_id_of_wrappable(wrappable) }.index();
    u16::try_from(type_id).is_ok_and(|type_id| interface.is_implemented_by(type_id))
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
///
/// # Safety
///
/// The event target must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_target_is_node(this: &EventTargetCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { event_target(this) };
    target.as_node().is_some()
}

/// The Window object that the C++ object a wrapper wraps is, as an event target, if it is one.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn wrappable_as_window(wrappable: NonNull<c_void>) -> Option<NonNull<EventTargetCell>> {
    // NB: A Window is an event target whose cell starts where the Window's does, as EventTarget is its primary base
    //     class, and which has the EVENT_TARGET_IS_WINDOW flag from its construction on.
    // SAFETY: Guaranteed by the caller.
    let is_window = unsafe {
        wrappable_is_event_target(wrappable) && event_target_is_window(wrappable.cast::<EventTargetCell>().as_ref())
    };
    is_window.then_some(wrappable.cast())
}

/// Whether the event target is a Window object.
///
/// # Safety
///
/// The event target must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_target_is_window(this: &EventTargetCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { event_target(this) };
    target.core().flags() & EVENT_TARGET_IS_WINDOW != 0
}

/// Whether the event target's core has the flag, one of the EVENT_TARGET_* flags.
///
/// # Safety
///
/// The event target must be live, and the call must be made on the main thread of its agent.
#[inline(always)]
pub unsafe fn event_target_has_flag(this: &EventTargetCell, flag: u8) -> bool {
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { event_target(this) };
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
/// The event target and the callback must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn event_listener_to_append(
    this: &EventTargetCell,
    event_type: &ak::Utf16FlyString,
    callback: NonNull<c_void>,
    capture: bool,
    passive: Option<bool>,
) -> Option<bool> {
    // SAFETY: Guaranteed by the caller.
    let target = unsafe { event_target(this) };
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
/// The event target, and the callback where it is not none, must be live, and the call must be made on the main
/// thread.
#[inline(always)]
pub unsafe fn remove_event_listener(
    this: &EventTargetCell,
    event_type: &ak::Utf16FlyString,
    callback: Option<NonNull<c_void>>,
    capture: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The event target is live.
    let target = unsafe { EventTargetRef::from_cell(this, &main_thread) };
    remove_matching_event_listener(
        &mut main_thread,
        target,
        event_type.raw_identity(),
        callback.map(callback_object_identity),
        capture,
    );
}

/// The event target, as the steps of a member of EventTarget hold it.
///
/// # Safety
///
/// The event target must be live, and the call must be made on the main thread.
#[inline(always)]
unsafe fn event_target(this: &EventTargetCell) -> EventTargetRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The event target is live.
    unsafe { EventTargetRef::from_cell(this, &main_thread) }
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
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
unsafe fn node(node: &NodeCell) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    unsafe { NodeRef::from_cell(node, &main_thread) }
}

/// https://dom.spec.whatwg.org/#dom-node-nodetype
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_type(this: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The nodeType getter steps are to return the first matching statement, switching on the interface this
    // implements:
    // NB: The core keeps the node's type as the value these steps return.
    this.node_type().value()
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_connected(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The isConnected getter steps are to return true, if this is connected; otherwise false.
    this.is_connected()
}

/// The cell of a node that the DOM keeps alive for as long as it keeps `this` alive, which the caller holds.
#[inline(always)]
fn cell_of(_this: &NodeCell, node: NodeRef) -> &NodeCell {
    // SAFETY: The node lives as long as the node the caller holds, for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn owner_document(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_root_node(this: &NodeCell, composed: bool) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The nodes must be live, and the call must be made on the main thread.
pub unsafe fn pointer_lock_element<'a>(this: &'a NodeCell, pointer_lock_target: &NodeCell) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let (this_node, target) = unsafe { (node(this), node(pointer_lock_target)) };
    // While the pointer is locked, returns the result of retargeting the element, which is the target for mouse events,
    // against this element if the result and this element are in the same tree, otherwise returns null.
    let candidate = retarget_node(target, this_node);
    (candidate.root() == this_node.root()).then(|| cell_of(this, candidate))
}

/// https://dom.spec.whatwg.org/#concept-node-document
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_document(this: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    cell_of(this, node.document())
}

/// https://dom.spec.whatwg.org/#concept-node-length
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_length(this: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    unsafe { Node::from_cell(this, &main_thread) }.length()
}

/// The number of children of the node.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn child_count(this: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    core::iter::successors(node.first_child(), |child| child.next_sibling()).count()
}

/// The position of the boundary point (`node_a`, `offset_a`) relative to (`node_b`, `offset_b`).
/// https://dom.spec.whatwg.org/#concept-range-bp-position
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn position_of_boundary_point(
    node_a: &NodeCell,
    offset_a: u32,
    node_b: &NodeCell,
    offset_b: u32,
) -> RelativeBoundaryPointPosition {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live, and nothing changes the DOM while the token is borrowed.
    let (node_a, node_b) = unsafe {
        (
            Node::from_cell(node_a, &main_thread),
            Node::from_cell(node_b, &main_thread),
        )
    };
    range_position_of_boundary_point((node_a, offset_a), (node_b, offset_b))
}

/// Whether `this` is a shadow-including inclusive ancestor of `other`.
/// https://dom.spec.whatwg.org/#concept-shadow-including-inclusive-ancestor
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_shadow_including_inclusive_ancestor_of(this: &NodeCell, other: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (this, other) = unsafe { (node(this), node(other)) };
    is_shadow_including_inclusive_descendant_of(other, this)
}

/// The behavior of the direct getter of a tree link of the node, which the engine calls only when it does not follow
/// the link itself, see NODE_PARENT_NODE_OFFSET and the others.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn tree_link(this: &NodeCell, link: TreeLink) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn parent_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The parentElement getter steps are to return this’s parent element.
    node.parent()
        .filter(|parent| parent.is_element())
        .map(|parent| cell_of(this, parent))
}

/// https://dom.spec.whatwg.org/#dom-node-haschildnodes
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_child_nodes(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The hasChildNodes() method steps are to return true if this has children; otherwise false.
    node.first_child().is_some()
}

/// https://dom.spec.whatwg.org/#dom-node-isequalnode
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_equal_node(this: &NodeCell, other_node: Option<&NodeCell>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // The isEqualNode(otherNode) method steps are to return true if otherNode is non-null and this equals otherNode;
    // otherwise false.
    let Some(other_node) = other_node else {
        return false;
    };
    // SAFETY: The nodes are live.
    let [this, other_node] = [this, other_node].map(|cell| unsafe { NodeRef::from_cell(cell, &main_thread) });
    equals(&mut main_thread, this, other_node)
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn compare_document_position(this: &NodeCell, other: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let [this, other] = [this, other].map(|cell| unsafe { node(cell) });
    node_compare_document_position(this, other)
}

/// https://dom.spec.whatwg.org/#dom-node-contains
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn contains(this: &NodeCell, other: Option<&NodeCell>) -> bool {
    // The contains(other) method steps are to return true if other is an inclusive descendant of this; otherwise false
    // (including when other is null).
    let Some(other) = other else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    let [this, other] = [this, other].map(|cell| unsafe { node(cell) });
    core::iter::successors(Some(other), |node| node.parent()).any(|ancestor| ancestor == this)
}

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn first_element_child(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The firstElementChild getter steps are to return the first child that is an element; otherwise null.
    core::iter::successors(node.first_child(), |child| child.next_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn last_element_child(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The lastElementChild getter steps are to return the last child that is an element; otherwise null.
    core::iter::successors(node.last_child(), |child| child.previous_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-childelementcount
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn child_element_count(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The childElementCount getter steps are to return the number of children of this that are elements.
    let count = core::iter::successors(node.first_child(), |child| child.next_sibling())
        .filter(|child| child.is_element())
        .count();
    // NB: The bindings return the count as an unsigned long, as the C++ ones did.
    count as u32
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-previouselementsibling
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn previous_element_sibling(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn next_element_sibling(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The nextElementSibling getter steps are to return the first following sibling that is an element; otherwise
    // null.
    core::iter::successors(node.next_sibling(), |sibling| sibling.next_sibling())
        .find(|sibling| sibling.is_element())
        .map(|sibling| cell_of(this, sibling))
}

/// https://dom.spec.whatwg.org/#dom-characterdata-length
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn character_data_length(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The length getter steps are to return this’s length.
    // NB: The bindings return the length as an unsigned long, as the C++ ones did.
    node.read(&main_thread).length() as u32
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
///
/// # Safety
///
/// The node must be a live Text node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn whole_text(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    text_whole_text(&main_thread, node)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-base-href
///
/// # Safety
///
/// The node must be a live base element, and the call must be made on the main thread.
pub unsafe fn base_element_href(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };

    // 1. Let document be this's node document.
    let document = element.document();

    // 2. Let url be the value of this's href content attribute, if present, or the empty string otherwise.
    let href = ReflectedAttribute::short("href").expect("href is a short string");
    let url = get_the_content_attribute(&mut main_thread, element, href)
        .map_or_else(ak::Utf16String::default, |index| attribute_value_at(element, index));

    // 3. Let urlRecord be the result of parsing url with document's fallback base URL, and document's character
    //    encoding. (Thus, the base element isn't affected by other base elements or itself.)
    // 4. If urlRecord is failure, return url.
    // 5. Return the serialization of urlRecord.
    hooks::parse_and_serialize_url_with_fallback_base_url(&mut main_thread, document, &url).unwrap_or(url)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-legend-form
///
/// # Safety
///
/// The node must be a live legend element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn legend_element_form(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let legend = unsafe { NodeRef::from_cell(this, &main_thread) };
    let form = legend::form(legend)?;
    Some(cell_of(this, form))
}

/// The element of the constraint validation API whose cell is `this`.
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
#[inline(always)]
unsafe fn constraint_validation_element(this: &NodeCell) -> (MainThread<'static>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    (main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-willvalidate
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_will_validate(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, element) = unsafe { constraint_validation_element(this) };
    // The willValidate attribute's getter must return true, if this element is a candidate for constraint validation,
    // and false otherwise (i.e., false if any conditions are barring it from constraint validation).
    constraint_validation::is_candidate_for_constraint_validation(&main_thread, element)
}

/// Which of the VALIDITY_* bits of html/constraint_validation.rs in `wanted` the element is suffering from, for its
/// ValidityState.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#validitystate
///
/// # Safety
///
/// The node must be a live form-associated element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_validity_flags(this: &NodeCell, wanted: u16) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    constraint_validation::validity_flags(&mut main_thread, element, wanted)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-validationmessage
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_validation_message(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    constraint_validation::validation_message(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-checkvalidity
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_check_validity(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    // The checkValidity() method, when invoked, must run the check validity steps on this element.
    constraint_validation::check_validity_steps(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-reportvalidity
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_report_validity(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    // The reportValidity() method, when invoked, must run the report validity steps on this element.
    constraint_validation::report_validity_steps(&mut main_thread, element)
}

/// The root of the HTMLAllCollection whose cell starts at `collection`.
///
/// # Safety
///
/// `collection` must be the start of the cell of a live HTMLAllCollection.
#[inline(always)]
pub unsafe fn html_all_collection_root<'a>(collection: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: An HTMLAllCollection holds a pointer to its root HTML_ALL_COLLECTION_ROOT_OFFSET bytes into its cell, which
    //         keeps the root alive, and the caller passes a live one.
    unsafe {
        &**collection
            .as_ptr()
            .cast_const()
            .byte_add(HTML_ALL_COLLECTION_ROOT_OFFSET)
            .cast::<*const NodeCell>()
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-length
///
/// # Safety
///
/// The node must be the live root of an HTMLAllCollection, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_all_collection_length(root: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    all_collection::length(unsafe { node(root) })
}

/// What getting the "all"-indexed or named element(s) of an HTMLAllCollection finds.
pub enum AllIndexedOrNamed<'a> {
    /// Null.
    None,
    /// The element to return.
    One(&'a NodeCell),
    /// More than one element, whose HTMLCollection is to be returned.
    Many,
}

/// The result of getting the "all"-indexed or named element(s) of the HTMLAllCollection rooted at `root` given
/// `name_or_index` where `allow_index` is true, or of getting the "all"-named element(s) given it where it is false.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed-or-named
///
/// # Safety
///
/// The node must be the live root of an HTMLAllCollection, and the call must be made on the main thread.
pub unsafe fn html_all_collection_indexed_or_named<'a>(
    root: &'a NodeCell,
    name_or_index: &ak::Utf16String,
    allow_index: bool,
) -> AllIndexedOrNamed<'a> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The root is live.
    let root_ref = unsafe { NodeRef::from_cell(root, &main_thread) };
    match all_collection::get_the_all_indexed_or_named_elements(
        &main_thread,
        root_ref,
        name_or_index.as_units(),
        allow_index,
    ) {
        AllNamedElements::None => AllIndexedOrNamed::None,
        AllNamedElements::One(element) => AllIndexedOrNamed::One(cell_of(root, element)),
        AllNamedElements::Many => AllIndexedOrNamed::Many,
    }
}

/// The associated document of the DOMImplementation whose cell starts at `implementation`.
/// https://dom.spec.whatwg.org/#interface-domimplementation
///
/// # Safety
///
/// `implementation` must be the start of the cell of a live DOMImplementation.
#[inline(always)]
pub unsafe fn dom_implementation_document<'a>(implementation: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: A DOMImplementation holds a pointer to its associated document DOM_IMPLEMENTATION_DOCUMENT_OFFSET bytes
    //         into its cell, which keeps the document alive, and the caller passes a live one.
    unsafe {
        &**implementation
            .as_ptr()
            .cast_const()
            .byte_add(DOM_IMPLEMENTATION_DOCUMENT_OFFSET)
            .cast::<*const NodeCell>()
    }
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
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_document_type<'a>(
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
    let name = fly_string_of(borrowed(name));
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document_ref = unsafe { NodeRef::from_cell(document, &main_thread) };
    let doctype = node_objects_create_document_type(&mut main_thread, document_ref, name, public_id, system_id);
    Some(cell_of(document, doctype))
}

/// The target element of the ElementInternals whose cell starts at `internals`.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internals-target
///
/// # Safety
///
/// `internals` must be the start of the cell of a live ElementInternals.
#[inline(always)]
pub unsafe fn element_internals_target_element<'a>(internals: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: An ElementInternals holds a pointer to its target element ELEMENT_INTERNALS_TARGET_ELEMENT_OFFSET bytes
    //         into its cell, which keeps the element alive, and the caller passes a live one.
    unsafe {
        &**internals
            .as_ptr()
            .cast_const()
            .byte_add(ELEMENT_INTERNALS_TARGET_ELEMENT_OFFSET)
            .cast::<*const NodeCell>()
    }
}

/// Whether the element is a form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#form-associated-custom-element
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_form_associated_custom_element(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { constraint_validation_element(this) };
    form_owner::is_form_associated_custom_element(element)
}

/// The validation message of the form-associated custom element.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#face-validation-message
///
/// # Safety
///
/// The node must be a live form-associated custom element, and the call must be made on the main thread.
pub unsafe fn face_validation_message(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { constraint_validation_element(this) };
    constraint_validation::face_validation_message(element)
}

/// Steps 6 to 8 of the setValidity() method of ElementInternals, with the VALIDITY_* bits of
/// html/constraint_validation.rs of the flags that are true.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#dom-elementinternals-setvalidity
///
/// # Safety
///
/// The node must be a live form-associated custom element, and the call must be made on the main thread.
pub unsafe fn set_face_validity(this: &NodeCell, flags: u16, message: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    constraint_validation::set_face_validity(&mut main_thread, element, flags, message);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-cva-setcustomvalidity
///
/// # Safety
///
/// The node must be a live submittable element, and the call must be made on the main thread.
pub unsafe fn constraint_validation_set_custom_validity(this: &NodeCell, error: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { constraint_validation_element(this) };
    constraint_validation::set_custom_validity(&mut main_thread, element, &error.to_utf16());
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_value_as_number(this: &NodeCell) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, input) = unsafe { constraint_validation_element(this) };
    input::value_as_number(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasnumber
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_value_as_number(this: &NodeCell, value: f64) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    input::set_value_as_number(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// The time value of the Date object, or none for null.
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_value_as_date(this: &NodeCell) -> Option<f64> {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, input) = unsafe { constraint_validation_element(this) };
    input::value_as_date(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-valueasdate
///
/// `value` is the time value of the Date object, or none for null.
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_value_as_date(this: &NodeCell, value: Option<f64>) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    input::set_value_as_date(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepup
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-stepdown
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_step_up_or_down(this: &NodeCell, is_down: bool, n: i32) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    input::step_up_or_down(&mut main_thread, input, is_down, n, false).map(|_| ())
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_checked(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, input) = unsafe { constraint_validation_element(this) };
    // The checked IDL attribute allows scripts to manipulate the checkedness of an input element. On getting, it must
    // return the current checkedness of the element; and on setting, it must set the element's checkedness to the new
    // value and set the element's dirty checkedness flag to true.
    radio_button_group::is_checked(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-checked
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_checked(this: &NodeCell, checked: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    radio_button_group::set_checkedness(&mut main_thread, input, checked);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_indeterminate(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, input) = unsafe { constraint_validation_element(this) };
    // The indeterminate getter steps are to return this's indeterminateness.
    radio_button_group::is_indeterminate(input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-indeterminate
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_indeterminate(this: &NodeCell, indeterminate: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    // The indeterminate setter steps are to set this's indeterminateness to the given value.
    radio_button_group::set_indeterminateness(&mut main_thread, input, indeterminate);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-type
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_type(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    // The type IDL attribute must reflect the respective content attribute of the same name, limited to only known
    // values.
    let local_name = ak::Utf16FlyString::from_utf8("type");
    set_an_attribute_value(&mut main_thread, input, local_name.raw_identity(), value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-width
/// https://html.spec.whatwg.org/multipage/input.html#dom-input-height
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_dimension(this: &NodeCell, is_height: bool, value: u32) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    // On setting, they must act as if they reflected the respective content attributes of the same name.
    // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
    let value = if value > 2147483647 { 0 } else { value };
    let local_name = ak::Utf16FlyString::from_utf8(if is_height { "height" } else { "width" });
    let value = ak::Utf16String::from_utf8(&value.to_string());
    set_an_attribute_value(&mut main_thread, input, local_name.raw_identity(), value, 0, 0);
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    input_state::value(&mut main_thread, input)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-input-value
///
/// # Safety
///
/// The node must be a live input element, and the call must be made on the main thread.
pub unsafe fn input_set_value(this: &NodeCell, value: ak::Utf16String) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, input) = unsafe { constraint_validation_element(this) };
    input_state::set_value_binding(&mut main_thread, input, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-select
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_select(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::select(&mut main_thread, text_control);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_selection_start(this: &NodeCell) -> Option<u32> {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::selection_start_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionstart
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_set_selection_start(this: &NodeCell, value: Option<u32>) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::set_selection_start_binding(&mut main_thread, text_control, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_selection_end(this: &NodeCell) -> Option<u32> {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::selection_end_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectionend
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_set_selection_end(this: &NodeCell, value: Option<u32>) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::set_selection_end_binding(&mut main_thread, text_control, value)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_selection_direction(this: &NodeCell) -> Option<&'static str> {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::selection_direction_binding(text_control)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-selectiondirection
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_set_selection_direction(
    this: &NodeCell,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::set_selection_direction_binding(&mut main_thread, text_control, direction)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setrangetext
/// `range` holds the second, third and fourth arguments, where the method has more than one.
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_set_range_text(
    this: &NodeCell,
    replacement: &ak::Utf16String,
    range: Option<(u32, u32, SelectionMode)>,
) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::set_range_text_binding(&mut main_thread, text_control, replacement, range)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-textarea/input-setselectionrange
///
/// # Safety
///
/// The node must be a live input or textarea element, and the call must be made on the main thread.
pub unsafe fn text_control_set_selection_range(
    this: &NodeCell,
    start: u32,
    end: u32,
    direction: Option<&ak::Utf16String>,
) -> Result<(), InputException> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_control) = unsafe { constraint_validation_element(this) };
    text_control::set_selection_range(&mut main_thread, text_control, Some(start), Some(end), direction)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
///
/// # Safety
///
/// The node must be a live textarea element, and the call must be made on the main thread.
pub unsafe fn text_area_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, text_area) = unsafe { constraint_validation_element(this) };
    text_area::api_value(text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-value
///
/// # Safety
///
/// The node must be a live textarea element, and the call must be made on the main thread.
pub unsafe fn text_area_set_value(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_area) = unsafe { constraint_validation_element(this) };
    text_area::set_value(&mut main_thread, text_area, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
///
/// # Safety
///
/// The node must be a live textarea element, and the call must be made on the main thread.
pub unsafe fn text_area_default_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, text_area) = unsafe { constraint_validation_element(this) };
    text_area::default_value(&main_thread, text_area)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-defaultvalue
///
/// # Safety
///
/// The node must be a live textarea element, and the call must be made on the main thread.
pub unsafe fn text_area_set_default_value(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, text_area) = unsafe { constraint_validation_element(this) };
    // SAFETY: The value lives for the call.
    let value = unsafe { BorrowedString::from_raw(value.raw_identity()) };
    // SAFETY: The list lives on the stack of rooted node lists for the call.
    unsafe {
        with_rooted_node_list(|list| text_area::set_default_value(&mut main_thread, text_area, value, list));
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-textarea-textlength
///
/// # Safety
///
/// The node must be a live textarea element, and the call must be made on the main thread.
pub unsafe fn text_area_text_length(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, text_area) = unsafe { constraint_validation_element(this) };
    text_area::text_length(text_area)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fae-form
///
/// # Safety
///
/// The node must be a live listed form-associated element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn form_associated_element_form(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // Listed form-associated elements except for form-associated custom elements have a form IDL attribute, which, on
    // getting, must return the element's form owner, or null if there isn't one.
    let form = form_owner::form_owner(element)?;
    Some(cell_of(this, form))
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
///
/// # Safety
///
/// The node must be a live button or input element, and the call must be made on the main thread.
pub unsafe fn form_associated_element_form_action(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    form::form_action(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-formaction
///
/// # Safety
///
/// The node must be a live button or input element, and the call must be made on the main thread.
pub unsafe fn set_form_associated_element_form_action(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    form::set_form_action(&mut main_thread, element, value);
}

/// The getter steps of the IDL attribute of type Element? of the element that reflects `attribute`, which return the
/// result of running its get the attr-associated element.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
///
/// # Safety
///
/// The node must be a live element whose interface has the IDL attribute, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_associated_element(this: &NodeCell, attribute: ReflectedElementAttribute) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    let associated = attr_associated::get_the_attr_associated_element(&main_thread, element, attribute)?;
    Some(cell_of(this, associated))
}

/// The setter steps of the IDL attribute of type Element? of the element that reflects `attribute`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
///
/// # Safety
///
/// The nodes must be live, `this` an element whose interface has the IDL attribute, `value` an element, and the call
/// must be made on the main thread.
#[inline(always)]
pub unsafe fn set_attr_associated_element(
    this: &NodeCell,
    attribute: ReflectedElementAttribute,
    value: Option<&NodeCell>,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (element, value) = unsafe {
        (
            NodeRef::from_cell(this, &main_thread),
            value.map(|value| NodeRef::from_cell(value, &main_thread)),
        )
    };
    attr_associated::set_the_attr_associated_element(&mut main_thread, element, attribute, value);
}

pub use crate::html::button::ButtonMember;

/// The value of the member `member` of `this`, a button element.
///
/// # Safety
///
/// The node must be a live button element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn button_member(this: &NodeCell, member: ButtonMember) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    button::member(&main_thread, element, member)
}

/// Sets the member `member` of `this`, a button element, to `value`.
///
/// # Safety
///
/// The node must be a live button element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_button_member(this: &NodeCell, member: ButtonMember, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    button::set_member(&mut main_thread, element, member, value);
}

/// The closedBy IDL attribute of `this`, a dialog element.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_closed_by(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::closed_by(&main_thread, element)
}

/// Sets the closedBy IDL attribute of `this`, a dialog element, to `value`.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_dialog_element_closed_by(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::set_closed_by(&mut main_thread, element, value);
}

/// The returnValue IDL attribute of `this`, a dialog element.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_return_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::return_value(element)
}

/// Sets the returnValue IDL attribute of `this`, a dialog element, to `value`.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_dialog_element_return_value(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::set_return_value(element, value);
}

/// Runs the show() method steps for `this`, a dialog element.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_show(this: &NodeCell) -> Result<(), DialogException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::show(&mut main_thread, element)
}

/// Runs the showModal() method steps for `this`, a dialog element.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_show_modal(this: &NodeCell) -> Result<(), DialogException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::show_modal(&mut main_thread, element)
}

/// Runs the close() method steps for `this`, a dialog element, with `return_value`.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_close(this: &NodeCell, return_value: Option<ak::Utf16String>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::close(&mut main_thread, element, return_value);
}

/// Runs the requestClose() method steps for `this`, a dialog element, with `return_value`.
///
/// # Safety
///
/// The node must be a live dialog element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn dialog_element_request_close(this: &NodeCell, return_value: Option<ak::Utf16String>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    dialog::request_close(&mut main_thread, element, return_value);
}

/// The member `member` of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_boolean_member(this: &NodeCell, member: HTMLElementBooleanMember) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::boolean_member(&mut main_thread, element, member)
}

/// Sets the member `member` of `this`, an HTML element, to `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_html_element_boolean_member(this: &NodeCell, member: HTMLElementBooleanMember, value: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::set_boolean_member(&mut main_thread, element, member, value);
}

/// The member `member` of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_string_member(this: &NodeCell, member: HTMLElementStringMember) -> &'static str {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::string_member(&main_thread, element, member)
}

/// Sets the member `member` of `this`, an HTML element, to `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_html_element_string_member(this: &NodeCell, member: HTMLElementStringMember, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::set_string_member(&mut main_thread, element, member, value);
}

/// The contentEditable IDL attribute of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_content_editable(this: &NodeCell) -> &'static str {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::content_editable(element)
}

/// Sets the contentEditable IDL attribute of `this`, an HTML element, to `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_html_element_content_editable(
    this: &NodeCell,
    value: ak::Utf16String,
) -> Result<(), InvalidContentEditableValue> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::set_content_editable(&mut main_thread, element, value)
}

/// The isContentEditable IDL attribute of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_is_content_editable(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::is_content_editable(&mut main_thread, element)
}

/// The accessKeyLabel IDL attribute of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_access_key_label(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::access_key_label(&main_thread, element)
}

/// Runs the click() method steps for `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_click(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::click(&mut main_thread, element);
}

/// The dir IDL attribute of `this`, a document.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_dir(this: &NodeCell) -> &'static str {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::document_dir(&main_thread, document)
}

/// Sets the dir IDL attribute of `this`, a document, to `value`.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_document_dir(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::set_document_dir(&mut main_thread, document, value);
}

/// The hidden IDL attribute of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_hidden(this: &NodeCell) -> Hidden {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::hidden(&main_thread, element)
}

/// Sets the hidden IDL attribute of `this`, an HTML element, to `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_html_element_hidden(this: &NodeCell, value: HiddenValue) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_element::set_hidden(&mut main_thread, element, value);
}

/// The popover IDL attribute of `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_popover(this: &NodeCell) -> Option<&'static str> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    popover::popover(&main_thread, element)
}

/// Sets the popover IDL attribute of `this`, an HTML element, to `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_html_element_popover(this: &NodeCell, value: Option<ak::Utf16String>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    popover::set_popover(&mut main_thread, element, value);
}

/// Runs the set the inner text steps for `this`, an HTML element, with `value`, as the innerText setter does.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_set_inner_text(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    inner_text::set_the_inner_text_steps(&mut main_thread, element, value.as_units());
}

/// Runs the outerText setter steps for `this`, an HTML element, with `value`.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_set_outer_text(this: &NodeCell, value: &ak::Utf16String) -> Result<(), OuterTextException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    inner_text::set_outer_text(&mut main_thread, element, value.as_units())
}

/// Runs the showPopover() method steps for `this`, an HTML element, with `source` as options["source"].
///
/// # Safety
///
/// The nodes must be live HTML elements, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_show_popover(this: &NodeCell, source: Option<&NodeCell>) -> Result<(), PopoverException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (element, source) = unsafe {
        (
            NodeRef::from_cell(this, &main_thread),
            source.map(|source| NodeRef::from_cell(source, &main_thread)),
        )
    };
    popover::show_popover_method(&mut main_thread, element, source)
}

/// Runs the hidePopover() method steps for `this`, an HTML element.
///
/// # Safety
///
/// The node must be a live HTML element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_hide_popover(this: &NodeCell) -> Result<(), PopoverException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    popover::hide_popover_method(&mut main_thread, element)
}

/// Runs the togglePopover() method steps for `this`, an HTML element, with `force` and `source` as the options give
/// them.
///
/// # Safety
///
/// The nodes must be live HTML elements, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_element_toggle_popover(
    this: &NodeCell,
    force: Option<bool>,
    source: Option<&NodeCell>,
) -> Result<bool, PopoverException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (element, source) = unsafe {
        (
            NodeRef::from_cell(this, &main_thread),
            source.map(|source| NodeRef::from_cell(source, &main_thread)),
        )
    };
    popover::toggle_popover_method(&mut main_thread, element, force, source)
}

/// The member `member` of `this`, an option element.
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn option_member(this: &NodeCell, member: OptionMember) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    option::member(&main_thread, option, member)
}

/// Sets the member `member` of `this`, an option element, to `value`.
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_option_member(this: &NodeCell, member: OptionMember, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    option::set_member(&mut main_thread, option, member, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn option_selected(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The selected getter steps are to return this's selectedness.
    option::selectedness(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-selected
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_option_selected(this: &NodeCell, selected: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    option::set_selected(&mut main_thread, option, selected);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-index
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn option_index(this: &NodeCell) -> i32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The index IDL attribute must return the element's index.
    option::index(option)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option-form
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn option_form(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    let form = option::form(option)?;
    Some(cell_of(this, form))
}

/// The legacy factory function's step that sets the selectedness of `this`, a new option element, to `selected`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-option
///
/// # Safety
///
/// The node must be a live option element, and the call must be made on the main thread.
pub unsafe fn option_set_selectedness(this: &NodeCell, selected: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let option = unsafe { NodeRef::from_cell(this, &main_thread) };
    option::set_selectedness(&mut main_thread, option, selected);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_selected_index(this: &NodeCell) -> i32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::selected_index(select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-selectedindex
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_select_selected_index(this: &NodeCell, index: i32) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::set_selected_index(&mut main_thread, select, index);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::value(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-value
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_select_value(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::set_value(&mut main_thread, select, value);
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
///
/// # Safety
///
/// The node must be a live input, select or textarea element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn autocomplete(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    html_autocomplete::autocomplete(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-type
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_type(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::type_(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_size(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::size(&main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-size
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_select_size(this: &NodeCell, size: u32) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select::set_size(&mut main_thread, select, size);
}

/// The HTMLCollection whose cell starts at `collection`, if C++ keeps no state of its own for it, which C++ otherwise
/// needs to find the elements it represents.
///
/// # Safety
///
/// The collection must be a live HTMLCollection, which the caller holds for as long as it holds the reference, and the
/// call must be made on the main thread.
#[inline(always)]
pub unsafe fn html_collection_without_cpp_state<'a>(collection: NonNull<c_void>) -> Option<&'a CollectionCell> {
    // SAFETY: Guaranteed by the caller.
    let collection = unsafe { collection.cast::<CollectionCell>().as_ref() };
    (!collection.has_cpp_state()).then_some(collection)
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
///
/// # Safety
///
/// The collection must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn collection_length(collection: &CollectionCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    collection::length(&mut main_thread, collection)
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
///
/// # Safety
///
/// The collection must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn collection_item(collection: &CollectionCell, index: u32) -> Option<&NodeCell> {
    // NB: A collection never represents as many nodes as its length then tells it does not know.
    if index == COLLECTION_LENGTH_UNKNOWN {
        return None;
    }
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let node = collection::item(&mut main_thread, collection, index)?;
    // SAFETY: The collection keeps the nodes it represents alive for as long as the caller holds the collection.
    Some(unsafe { &*core::ptr::from_ref(node.cell()) })
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
///
/// # Safety
///
/// The list must be a live RadioNodeList whose nodes C++ brought up to date, and the call must be made on the main
/// thread.
#[inline(always)]
pub unsafe fn radio_node_list_value(list: NonNull<c_void>) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: A RadioNodeList is a collection, see DOM::LiveNodeList.
    radio_node_list::value(&mut main_thread, unsafe { list.cast::<CollectionCell>().as_ref() })
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
///
/// # Safety
///
/// The list must be a live RadioNodeList whose nodes C++ brought up to date, and the call must be made on the main
/// thread.
#[inline(always)]
pub unsafe fn set_radio_node_list_value(list: NonNull<c_void>, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: A RadioNodeList is a collection, see DOM::LiveNodeList.
    radio_node_list::set_value(
        &mut main_thread,
        unsafe { list.cast::<CollectionCell>().as_ref() },
        value.as_units(),
    );
}

/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
///
/// # Safety
///
/// The node must be a live HTML script element.
#[inline(always)]
pub unsafe fn script_element_force_async(this: &NodeCell) -> bool {
    script::force_async(this)
}

/// Sets the force async of the HTML script element.
/// https://html.spec.whatwg.org/multipage/scripting.html#script-force-async
///
/// # Safety
///
/// The node must be a live HTML script element.
#[inline(always)]
pub unsafe fn set_script_element_force_async(this: &NodeCell, value: bool) {
    script::set_force_async(this, value);
}

/// https://dom.spec.whatwg.org/#concept-child-text-content
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn child_text_content(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    queries::child_text_content(&main_thread, node)
}

/// The select element on which the options collection whose cell starts at `collection` is rooted.
///
/// # Safety
///
/// The collection must be a live HTMLOptionsCollection, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn options_collection_select<'a>(collection: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: Guaranteed by the caller.
    let select = unsafe { collection.cast::<CollectionCell>().as_ref() }.root();
    // SAFETY: The collection keeps its root alive for as long as the caller holds the collection.
    unsafe { &*core::ptr::from_ref(select.cell()) }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_length(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    options_collection::length(&mut main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-length
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_select_length(this: &NodeCell, value: u32) -> Result<(), OptionsException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    options_collection::set_length(&mut main_thread, select, value)
}

/// https://html.spec.whatwg.org/multipage/input.html#dom-select-showpicker
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_show_picker(this: &NodeCell) -> Result<(), ShowPickerException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    select_rendering::show_picker(&mut main_thread, select)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-item
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_item(this: &NodeCell, index: u32) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    let option = options_collection::item(&mut main_thread, select, index)?;
    Some(cell_of(this, option))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-select-nameditem
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_named_item<'a>(this: &'a NodeCell, name: &ak::Utf16String) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The nodes must be live, `this` a select element and `element` an option or optgroup element, and the call must be
/// made on the main thread.
#[inline(always)]
pub unsafe fn select_options_add(
    this: &NodeCell,
    element: &NodeCell,
    before: OptionsAddBefore<'_>,
    of_select: bool,
) -> Result<(), OptionsException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live select element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn select_options_remove(this: &NodeCell, index: i32) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let select = unsafe { NodeRef::from_cell(this, &main_thread) };
    options_collection::remove_an_option(&mut main_thread, select, index);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-control
///
/// # Safety
///
/// The node must be a live label element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn label_element_control(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let label = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The control IDL attribute must return the label element's labeled control, if any, or null if there isn't one.
    let control = label::control(&main_thread, label)?;
    Some(cell_of(this, control))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
///
/// # Safety
///
/// The node must be a live label element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn label_element_form(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let label = unsafe { NodeRef::from_cell(this, &main_thread) };
    let form = label::form(&main_thread, label)?;
    Some(cell_of(this, form))
}

/// The collection rooted at `this` with the filter `filter`, which `this` keeps and returns each time, as the start of
/// its cell, a Bindings::GCAllocatedWrappable.
///
/// # Safety
///
/// The node must be live, the filter one that a collection that the node keeps can have, and the call must be made on
/// the main thread.
#[inline(always)]
pub unsafe fn kept_collection(this: &NodeCell, filter: CollectionFilter) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let root = unsafe { NodeRef::from_cell(this, &main_thread) };
    cached_collection(&mut main_thread, root, filter).cast()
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
/// The node must be a live table element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn table_child(this: &NodeCell, child: TableChild) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let table_element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The nodes must be live, `this` a table element, the value an element of the interface of the attribute, and the call
/// must be made on the main thread.
#[inline(always)]
pub unsafe fn set_table_child(
    this: &NodeCell,
    child: TableChild,
    value: Option<&NodeCell>,
) -> Result<(), TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (table_element, value) = unsafe {
        (
            NodeRef::from_cell(this, &main_thread),
            value.map(|value| NodeRef::from_cell(value, &main_thread)),
        )
    };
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
/// The node must be a live table element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_table_child(this: &NodeCell, child: TableChild) -> Result<&NodeCell, TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let table_element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live table element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn delete_table_child(this: &NodeCell, child: TableChild) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let table_element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be a live table element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_t_body(this: &NodeCell) -> Result<&NodeCell, TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let table_element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be a live element of the kind `rows_of` says, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn insert_row(this: &NodeCell, rows_of: RowsOf, index: i32) -> Result<&NodeCell, TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    let row = match rows_of {
        RowsOf::Table => table::insert_row_into_table(&mut main_thread, node, index),
        RowsOf::Section => table::insert_row_into_section(&mut main_thread, node, index),
    }?;
    Ok(cell_of(this, row))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
///
/// # Safety
///
/// The node must be a live element of the kind `rows_of` says, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn delete_row(this: &NodeCell, rows_of: RowsOf, index: i32) -> Result<(), TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    match rows_of {
        RowsOf::Table => table::delete_row_from_table(&mut main_thread, node, index),
        RowsOf::Section => table::delete_row_from_section(&mut main_thread, node, index),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
///
/// # Safety
///
/// The node must be a live tr element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn insert_cell(this: &NodeCell, index: i32) -> Result<&NodeCell, TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let row = unsafe { NodeRef::from_cell(this, &main_thread) };
    let cell = table::insert_cell(&mut main_thread, row, index)?;
    Ok(cell_of(this, cell))
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
///
/// # Safety
///
/// The node must be a live tr element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn delete_cell(this: &NodeCell, index: i32) -> Result<(), TableException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let row = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live element of the interface of the attribute, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn table_index(this: &NodeCell, index: TableIndex) -> i32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be a live slot, and the call must be made on the main thread. `callback` may not call into C++.
#[inline(always)]
pub unsafe fn slot_element_assigned_nodes<'a>(
    this: &'a NodeCell,
    flatten: bool,
    elements_only: bool,
    mut callback: impl FnMut(&'a NodeCell),
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let slot = unsafe { NodeRef::from_cell(this, &main_thread) };
    slots::for_each_assigned_node(&mut main_thread, slot, flatten, |node| {
        // NB: assignedElements() filters the nodes to contain only Element nodes.
        if !elements_only || node.is_element() {
            callback(cell_of(this, node));
        }
    });
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assign
///
/// # Safety
///
/// The node must be a live slot, the nodes of `nodes` live elements and Text nodes that stay alive for the call, and
/// the call must be made on the main thread.
#[inline(always)]
pub unsafe fn slot_element_assign(this: &NodeCell, nodes: &[&NodeCell]) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (slot, nodes) = unsafe {
        (
            NodeRef::from_cell(this, &main_thread),
            nodes
                .iter()
                .map(|&node| NodeRef::from_cell(node, &main_thread))
                .collect::<Vec<_>>(),
        )
    };
    slots::assign(&mut main_thread, slot, &nodes);
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-template-content
///
/// # Safety
///
/// The node must be a live template element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn template_element_content(this: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let template = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live title element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn title_element_text(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    title::text(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/semantics.html#dom-title-text
///
/// # Safety
///
/// The node must be a live title element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_title_element_text(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // SAFETY: The value lives for the call.
    let value = unsafe { BorrowedString::from_raw(value.raw_identity()) };
    title::set_text(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-htmlfor, as the start of the cell of the
/// DOMTokenList, which the element keeps alive.
///
/// # Safety
///
/// The node must be a live output element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn output_element_html_for(this: &NodeCell) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    output::html_for(&mut main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
///
/// # Safety
///
/// The node must be a live output element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn output_element_default_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    output::default_value(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-defaultvalue
///
/// # Safety
///
/// The node must be a live output element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_output_element_default_value(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    output::set_default_value(&mut main_thread, element, value);
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
///
/// # Safety
///
/// The node must be a live output element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn output_element_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    output::value(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-output-value
///
/// # Safety
///
/// The node must be a live output element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_output_element_value(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    output::set_value(&mut main_thread, element, value);
}

/// A member of HyperlinkElementUtils or HTMLHyperlinkElementUtils that reads or writes the url of an element that
/// creates hyperlinks.
pub use crate::html::gauges::MeterMember;
pub use crate::html::gauges::ProgressMember;

/// The value of the member `member` of `this`, a meter element.
///
/// # Safety
///
/// The node must be a live meter element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn meter_member(this: &NodeCell, member: MeterMember) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let meter = unsafe { NodeRef::from_cell(this, &main_thread) };
    gauges::meter_member(&main_thread, meter, member)
}

/// Sets the member `member` of `this`, a meter element, to `value`, which `serialize` serializes.
///
/// # Safety
///
/// The node must be a live meter element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_meter_member(
    this: &NodeCell,
    member: MeterMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let meter = unsafe { NodeRef::from_cell(this, &main_thread) };
    gauges::set_meter_member(&mut main_thread, meter, member, value, serialize);
}

/// The value of the member `member` of `this`, a progress element.
///
/// # Safety
///
/// The node must be a live progress element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn progress_member(this: &NodeCell, member: ProgressMember) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let progress = unsafe { NodeRef::from_cell(this, &main_thread) };
    gauges::progress_member(&main_thread, progress, member)
}

/// Sets the member `member` of `this`, a progress element, to `value`, which `serialize` serializes.
///
/// # Safety
///
/// The node must be a live progress element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_progress_member(
    this: &NodeCell,
    member: ProgressMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let progress = unsafe { NodeRef::from_cell(this, &main_thread) };
    gauges::set_progress_member(&mut main_thread, progress, member, value, serialize);
}

/// The loop IDL attribute of `this`, a marquee element.
/// https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop
///
/// # Safety
///
/// The node must be a live marquee element, and the call must be made on the main thread.
pub unsafe fn marquee_loop(this: &NodeCell) -> i32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let marquee = unsafe { NodeRef::from_cell(this, &main_thread) };
    marquee::loop_count(&main_thread, marquee)
}

/// Sets the loop IDL attribute of `this`, a marquee element, to `value`.
///
/// # Safety
///
/// The node must be a live marquee element, and the call must be made on the main thread.
pub unsafe fn set_marquee_loop(this: &NodeCell, value: i32) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let marquee = unsafe { NodeRef::from_cell(this, &main_thread) };
    marquee::set_loop(&mut main_thread, marquee, value);
}

/// Turns `this`, a marquee element, on, where `start` is true, or off.
///
/// # Safety
///
/// The node must be a live marquee element, and the call must be made on the main thread.
pub unsafe fn turn_marquee_on_or_off(this: &NodeCell, start: bool) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let marquee = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live a, area, SVG a or MathML a element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn hyperlink_member(this: &NodeCell, member: HyperlinkMember) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live a, area, SVG a or MathML a element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_hyperlink_member(this: &NodeCell, member: HyperlinkMember, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live a or area element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn hyperlink_element_rel_list(this: &NodeCell) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    hyperlink::rel_list(&mut main_thread, element)
}

/// The DOMTokenList of the reflected IDL attribute of `this` that reflects `attribute`, as the start of its cell.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
///
/// # Safety
///
/// The node must be a live element of a class whose payload Rust does not define, and the call must be made on the main
/// thread.
#[inline(always)]
pub unsafe fn reflected_token_list(this: &NodeCell, attribute: TokenListAttribute) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    reflected_token_lists::reflected_token_list(&mut main_thread, element, attribute)
}

/// The object that the reflecting IDL attribute of `this` returns that reflects `attribute`, the one that `slot`
/// numbers among those of the attribute, which `create` makes the first time it is asked for, as the start of its
/// cell. `synchronize` runs on the object after each change to the attribute.
/// https://svgwg.org/svg2-draft/types.html#TermReflect
///
/// # Safety
///
/// The node must be a live SVG element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn svg_reflected_object(
    this: &NodeCell,
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SvgSynchronizeSteps>,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    reflected_objects::reflected_object(&mut main_thread, element, attribute, slot, synchronize, create)
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
///
/// # Safety
///
/// The node must be a live a element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn anchor_element_text(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    hyperlink::text(&main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/text-level-semantics.html#dom-a-text
///
/// # Safety
///
/// The node must be a live a element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_anchor_element_text(this: &NodeCell, value: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    hyperlink::set_text(&mut main_thread, element, value);
}

/// https://dom.spec.whatwg.org/#dom-processinginstruction-target
///
/// # Safety
///
/// The node must be a live processing instruction, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn processing_instruction_target(this: &NodeCell) -> ak::Utf16FlyString {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
///
/// # Safety
///
/// The node must be a live doctype, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_type_string(this: &NodeCell, string: DocumentTypeString) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
///
/// # Safety
///
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_name_part(this: &NodeCell, part: AttrNamePart) -> Option<ak::Utf16FlyString> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_owner_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
///
/// # Safety
///
/// The target must be live, and the call must be made on the main thread.
pub unsafe fn generate_a_css_selector(target: &EventTargetCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The target is live.
    let target_ref = unsafe { EventTargetRef::from_cell(target, &main_thread) };

    // 1. If target is a Node, run the following steps:
    let Some(node) = target_ref.as_node() else {
        // 2. Otherwise, return an empty string.
        return ak::Utf16String::from_ascii(b"");
    };

    // 1. Let selector be a string with an initial value of target's nodeName.
    // SAFETY: A node starts with its event target.
    let selector = unsafe { node_name(&*core::ptr::from_ref(target).cast::<NodeCell>()) };

    // 2. If target is an Element, run the following steps:
    if node.node_type() == NodeType::ELEMENT_NODE {
        let attribute = |main_thread: &mut MainThread<'_>, name: &[u8]| {
            let index = get_an_attribute_by_name(main_thread, node, borrowed(&ak::Utf16String::from_ascii(name)))?;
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
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_name(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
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

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-xmlserializer-serializetostring
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn xml_serializer_serialize_to_string(
    root: &NodeCell,
) -> Result<ak::Utf16String, XmlSerializationException> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let root = unsafe { NodeRef::from_cell(root, &main_thread) };
    xml_serialization_serialize_to_string(&mut main_thread, root)
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
/// NB: The algorithm only matches ASCII characters, so it runs on the UTF-8 bytes of `string` as they are.
pub fn parse_floating_point_number(string: &str) -> Option<f64> {
    crate::html::microsyntaxes::parse_floating_point_number(string.as_bytes())
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn text_content(this: &NodeCell) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    node_interface_text_content(&mut main_thread, node)
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
///
/// Answers false where setting the value of an Attr node threw, whose exception `exception` then holds.
///
/// # Safety
///
/// The node must be live, `exception` must hold no exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_text_content(
    this: &NodeCell,
    value: Option<&ak::Utf16String>,
    exception: &mut HookException,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    let empty = ak::Utf16String::default();
    // SAFETY: The value lives for the call.
    let value = unsafe { string_or_empty(value.map_or(0, ak::Utf16String::raw_identity), &empty) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| node_interface_set_text_content(&mut main_thread, exception, node, value, list))
    }
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_value(this: &NodeCell) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    node_interface_node_value(&mut main_thread, node)
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
///
/// Answers false where setting the value of an Attr node threw, whose exception `exception` then holds.
///
/// # Safety
///
/// The node must be live, `exception` must hold no exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_node_value(this: &NodeCell, value: Option<&ak::Utf16String>, exception: &mut HookException) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    let empty = ak::Utf16String::default();
    // SAFETY: The value lives for the call.
    let value = unsafe { string_or_empty(value.map_or(0, ak::Utf16String::raw_identity), &empty) };
    node_interface_set_node_value(&mut main_thread, exception, node, value)
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn normalize(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // NB: The list holds the descendant exclusive Text nodes as the steps remove them.
    // SAFETY: Guaranteed by the caller.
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
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
unsafe fn locate_namespace(this: &NodeCell, prefix: Option<&ak::Utf16String>) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // SAFETY: The prefix lives for the call.
    let prefix = prefix.map(|prefix| unsafe { BorrowedString::from_raw(prefix.raw_identity()) });
    located_namespace(locate_a_namespace(node, prefix))
}

/// The string, or null where it is null or the empty string.
#[inline(always)]
fn null_if_empty(string: Option<&ak::Utf16String>) -> Option<&ak::Utf16String> {
    string.filter(|string| !string.is_empty())
}

/// https://dom.spec.whatwg.org/#dom-node-lookupprefix
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn lookup_prefix(this: &NodeCell, namespace: Option<&ak::Utf16String>) -> Option<ak::Utf16String> {
    // 1. If namespace is null or the empty string, then return null.
    let namespace = null_if_empty(namespace)?;
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // NB: queries::lookup_prefix() runs step 2.
    // SAFETY: The namespace lives for the call.
    located_namespace(queries_lookup_prefix(node, unsafe {
        BorrowedString::from_raw(namespace.raw_identity())
    }))
}

/// https://dom.spec.whatwg.org/#dom-node-lookupnamespaceuri
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn lookup_namespace_uri(this: &NodeCell, prefix: Option<&ak::Utf16String>) -> Option<ak::Utf16String> {
    // 1. If prefix is the empty string, then set it to null.
    // 2. Return the result of running locate a namespace for this using prefix.
    // SAFETY: Guaranteed by the caller.
    unsafe { locate_namespace(this, null_if_empty(prefix)) }
}

/// https://dom.spec.whatwg.org/#dom-node-isdefaultnamespace
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_default_namespace(this: &NodeCell, namespace: Option<&ak::Utf16String>) -> bool {
    // 1. If namespace is the empty string, then set it to null.
    let namespace = null_if_empty(namespace);
    // 2. Let defaultNamespace be the result of running locate a namespace for this using null.
    // SAFETY: Guaranteed by the caller.
    let default_namespace = unsafe { locate_namespace(this, None) };
    // 3. Return true if defaultNamespace is the same as namespace; otherwise false.
    default_namespace.as_ref() == namespace
}

/// https://dom.spec.whatwg.org/#dom-characterdata-data
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn character_data_data(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The data getter steps are to return this’s data.
    node.read(&main_thread).data().to_utf16_string()
}

/// The length of the CharacterData node.
/// https://dom.spec.whatwg.org/#concept-node-length
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn character_data_length_in_code_units(this: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    unsafe { NodeRef::from_cell(this, &main_thread) }
        .read(&main_thread)
        .length()
}

/// Replaces data with node `this`, offset `offset`, count `count`, and data `data`, and answers false where that throws
/// an "IndexSizeError" DOMException. A replacement of the whole data shares `data` where `shares_data` says so.
/// https://dom.spec.whatwg.org/#concept-cd-replace
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn replace_data(
    this: &NodeCell,
    offset: usize,
    count: usize,
    data: &ak::Utf16String,
    shares_data: bool,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // SAFETY: The data lives for the call.
    let data_string = shares_data.then(|| unsafe { BorrowedString::from_raw(data.raw_identity()) });
    character_data_replace_data(&mut main_thread, node, offset, count, data.as_units(), data_string)
}

/// https://dom.spec.whatwg.org/#concept-cd-substring
///
/// Answers none where it throws an "IndexSizeError" DOMException.
///
/// # Safety
///
/// The node must be a live CharacterData node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn substring_data(this: &NodeCell, offset: usize, count: usize) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be a live Text node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn split_text(this: &NodeCell, offset: usize) -> Result<&NodeCell, SplitTextError> {
    // https://dom.spec.whatwg.org/#concept-text-split
    // 1. Let length be node’s length.
    // SAFETY: Guaranteed by the caller.
    let length = unsafe { character_data_length_in_code_units(this) };

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if offset > length {
        return Err(SplitTextError::OffsetIsGreaterThanLength);
    }

    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // NB: split_text_after_checking_offset() runs steps 3 to 9.
    let new_node = split_text_after_checking_offset(&mut main_thread, node, offset)
        .ok_or(SplitTextError::ReplacementOffsetOutOfRange)?;
    Ok(cell_of(this, new_node))
}

/// https://dom.spec.whatwg.org/#dom-attr-value
///
/// # Safety
///
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_value(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let attr = unsafe { NodeRef::from_cell(this, &main_thread) };
    attr_core_value(
        &mut main_thread,
        attr.attr_core().expect("an Attr node has an Attr core"),
    )
}

/// https://dom.spec.whatwg.org/#dom-attr-value
///
/// Answers false where it threw, whose exception `exception` then holds.
///
/// # Safety
///
/// The node must be a live Attr node, `exception` must hold no exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_attr_value(this: &NodeCell, value: ak::Utf16String, exception: &mut HookException) -> bool {
    // The value setter steps are to set an existing attribute value with this and the given value.
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let attr = unsafe { NodeRef::from_cell(this, &main_thread) };
    set_an_existing_attribute_value(&mut main_thread, exception, attr, value)
}

/// https://dom.spec.whatwg.org/#concept-node-pre-insert
///
/// Answers which DOMException to throw, if it throws one.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn pre_insert(parent: &NodeCell, node: &NodeCell, child: Option<&NodeCell>) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, node, child) = (reference(parent), reference(node), child.map(reference));
    // NB: The validity checks run no script, so the nodes are the same before and after them.
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| {
            with_nodes_to_insert(node, list, |nodes| {
                pre_insert_nodes(&mut main_thread, node, parent, child, nodes)
            })
        })
    }
}

/// https://dom.spec.whatwg.org/#concept-node-replace
///
/// Answers which DOMException to throw, if it throws one.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn replace_child(parent: &NodeCell, node: &NodeCell, child: &NodeCell) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, node, child) = (reference(parent), reference(node), reference(child));
    // 8. Let nodes be node’s children if node is a DocumentFragment node; otherwise « node ».
    // NB: Collected before step 1, see replace::replace().
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| {
            with_nodes_to_insert(node, list, |nodes| {
                replace(&mut main_thread, child, node, parent, nodes)
            })
        })
    }
}

/// https://dom.spec.whatwg.org/#concept-node-pre-remove
///
/// Answers false where it throws a "NotFoundError" DOMException.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn pre_remove(parent: &NodeCell, child: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, child) = (reference(parent), reference(child));
    remove_pre_remove(&mut main_thread, child, parent)
}

/// https://dom.spec.whatwg.org/#dom-childnode-remove
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_from_parent(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be live, `exception` must hold no exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn clone_node<'a>(
    this: &'a NodeCell,
    subtree: bool,
    exception: &mut HookException,
) -> Result<&'a NodeCell, CloneNodeError> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };

    // 1. If this is a shadow root, then throw a "NotSupportedError" DOMException.
    if node.class_id().is_a(NodeClassId::ShadowRoot) {
        return Err(CloneNodeError::IsAShadowRoot);
    }

    // 2. Return the result of cloning a node given this with subtree set to subtree.
    // NB: Cloning a node without a document clones it into node's node document, with a null parent and a null
    //     fallbackRegistry. The list holds the nodes whose children it clones, and their copies.
    let mut cloning = Cloning {
        exception,
        fallback_registry: FallbackRegistry::null(),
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
/// The node must be live, the nodes and strings of `nodes` live for the call, and the call must be made on the main
/// thread.
#[inline(always)]
pub unsafe fn insert_nodes_or_strings(
    this: &NodeCell,
    method: NodesOrStringsMethod,
    nodes: &[NodeOrString],
) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let node = unsafe { NodeRef::from_cell(this, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        with_rooted_node_list(|list| node_mixins_insert_nodes_or_strings(&mut main_thread, node, method, nodes, list))
    }
}

/// A part of the qualified name of an element that an attribute of Element returns.
#[derive(Clone, Copy)]
pub enum ElementNamePart {
    Namespace,
    Prefix,
    LocalName,
}

/// https://dom.spec.whatwg.org/#dom-element-namespaceuri
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn element_name_part(this: &NodeCell, part: ElementNamePart) -> Option<ak::Utf16FlyString> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn tag_name(this: &NodeCell) -> ak::Utf16FlyString {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The tagName getter steps are to return this’s HTML-uppercased qualified name.
    html_uppercased_qualified_name(node)
}

/// The string, borrowed for as long as the caller lends it.
#[inline(always)]
fn borrowed(string: &ak::Utf16String) -> BorrowedString {
    // SAFETY: The caller lends the string for the call.
    unsafe { BorrowedString::from_raw(string.raw_identity()) }
}

/// The value of the attribute at `index` in the element's attribute list.
#[inline(always)]
fn attribute_value_at(element: NodeRef, index: usize) -> ak::Utf16String {
    element
        .element_core()
        .expect("only an element has attributes")
        .attributes()[index]
        .value()
        .to_utf16_string()
}

/// https://dom.spec.whatwg.org/#dom-element-getattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_attribute(this: &NodeCell, qualified_name: &ak::Utf16String) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // 1. Let attr be the result of getting an attribute given qualifiedName and this.
    // 2. If attr is null, return null.
    let index = get_an_attribute_by_name(&mut main_thread, element, borrowed(qualified_name))?;
    // 3. Return attr’s value.
    Some(attribute_value_at(element, index))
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
    let namespace = namespace.map(|namespace| fly_string_of(borrowed(namespace)));
    let local_name = fly_string_of(borrowed(local_name));
    // SAFETY: The interned strings live for the call.
    let (namespace_string, local_name_string) = unsafe {
        (
            namespace
                .as_ref()
                .map(|namespace| BorrowedString::from_raw(namespace.raw_identity())),
            BorrowedString::from_raw(local_name.raw_identity()),
        )
    };
    get_an_attribute_by_namespace_and_local_name(main_thread, element, namespace_string, local_name_string)
}

/// https://dom.spec.whatwg.org/#dom-element-getattributens
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_attribute_ns(
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // 1. Let attr be the result of getting an attribute given namespace, localName, and this.
    // 2. If attr is null, return null.
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name)?;
    // 3. Return attr’s value.
    Some(attribute_value_at(element, index))
}

/// https://dom.spec.whatwg.org/#dom-element-hasattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_attribute(this: &NodeCell, qualified_name: &ak::Utf16String) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // 1. If this is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII lowercase.
    // 2. Return true if this has an attribute whose qualified name is qualifiedName; otherwise false.
    // NB: Getting an attribute by name runs both steps.
    get_an_attribute_by_name(&mut main_thread, element, borrowed(qualified_name)).is_some()
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributens
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_attribute_ns(
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // 1. If namespace is the empty string, then set it to null.
    // 2. Return true if this has an attribute whose namespace is namespace and local name is localName; otherwise
    //    false.
    // NB: Getting an attribute by namespace and local name runs both steps.
    find_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace, local_name).is_some()
}

/// https://dom.spec.whatwg.org/#dom-element-hasattributes
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_attributes(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_attribute_names(this: &NodeCell) -> Vec<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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

/// https://dom.spec.whatwg.org/#dom-element-removeattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_attribute(this: &NodeCell, qualified_name: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The removeAttribute(qualifiedName) method steps are to remove an attribute given qualifiedName and this, and then
    // return undefined.
    remove_an_attribute_by_name(&mut main_thread, element, borrowed(qualified_name));
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributens
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_attribute_ns(this: &NodeCell, namespace: Option<&ak::Utf16String>, local_name: &ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The removeAttributeNS(namespace, localName) method steps are to remove an attribute given namespace, localName,
    // and this, and then return undefined.
    let namespace = namespace.map(|namespace| fly_string_of(borrowed(namespace)));
    let local_name = fly_string_of(borrowed(local_name));
    // SAFETY: The interned strings live for the call.
    let (namespace_string, local_name_string) = unsafe {
        (
            namespace
                .as_ref()
                .map(|namespace| BorrowedString::from_raw(namespace.raw_identity())),
            BorrowedString::from_raw(local_name.raw_identity()),
        )
    };
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_string, local_name_string);
}

/// https://dom.spec.whatwg.org/#valid-attribute-local-name
#[inline(always)]
pub fn is_valid_attribute_local_name(name: &ak::Utf16String) -> bool {
    qualified_name_is_valid_attribute_local_name(name.as_units())
}

/// Steps 2 to 6 of toggleAttribute(qualifiedName, force). The caller runs step 1 before.
/// https://dom.spec.whatwg.org/#dom-element-toggleattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn toggle_attribute(this: &NodeCell, qualified_name: &ak::Utf16String, force: Option<bool>) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    attributes_toggle_attribute(&mut main_thread, element, borrowed(qualified_name), force)
}

/// `qualified_name`, in ASCII lowercase where step 2 of setAttribute(qualifiedName, value) sets it so.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn qualified_name_to_set(this: &NodeCell, qualified_name: &ak::Utf16String) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { node(this) };
    attributes_qualified_name_to_set(element, qualified_name)
}

/// Steps 2 and 4 to 7 of setAttribute(qualifiedName, value), with the verified value. The caller runs steps 1 and 3
/// before.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_attribute(this: &NodeCell, qualified_name: &ak::Utf16String, verified_value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    attributes_set_attribute(&mut main_thread, element, borrowed(qualified_name), verified_value);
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
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread. `verify` may call into C++, which
/// may run script.
#[inline(always)]
pub unsafe fn set_attribute_ns<E>(
    this: &NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
    verify: impl FnOnce(&ak::Utf16String, Option<&ak::Utf16String>) -> Result<ak::Utf16String, E>,
) -> Result<(), SetAttributeNsError<E>> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(borrowed(namespace)));
    let qualified_name = fly_string_of(borrowed(qualified_name));

    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "attribute".
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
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
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
#[derive(Clone, Copy)]
pub struct ReflectedAttribute(usize);

impl ReflectedAttribute {
    /// The content attribute of a local name that is a short string, which is its own interned string, if it is one.
    #[inline(always)]
    pub const fn short(local_name: &str) -> Option<Self> {
        match ak::utf16_short_string_raw(local_name) {
            Some(raw) => Some(Self(raw)),
            None => None,
        }
    }

    /// The content attribute of an interned local name, which is never released.
    pub fn leak(local_name: ak::Utf16FlyString) -> Self {
        let raw = local_name.raw_identity();
        core::mem::forget(local_name);
        Self(raw)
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
    fn local_name(self) -> BorrowedString {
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
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn reflected_attribute(this: &NodeCell, attribute: ReflectedAttribute) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // 1. Let element be the result of running this's get the element.
    // 2. Let contentAttributeValue be the result of running this's get the content attribute.
    let index = get_the_content_attribute(&mut main_thread, element, attribute);
    // 5. If contentAttributeValue is null, then return the empty string.
    // 6. Return contentAttributeValue.
    index.map_or_else(ak::Utf16String::default, |index| attribute_value_at(element, index))
}

/// Whether the element has its content attribute `attribute`, which the getter steps of a reflected IDL attribute of
/// type boolean return.
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn has_reflected_attribute(this: &NodeCell, attribute: ReflectedAttribute) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    get_the_content_attribute(&mut main_thread, element, attribute).is_some()
}

/// Calls `callback` with the value of the element's content attribute `attribute`, if it has one, for the getter steps
/// of a reflected IDL attribute that parse the value.
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn with_reflected_attribute_value<R>(
    this: &NodeCell,
    attribute: ReflectedAttribute,
    callback: impl FnOnce(Option<&StringField>) -> R,
) -> R {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    let Some(index) = get_the_content_attribute(&mut main_thread, element, attribute) else {
        return callback(None);
    };
    let core = element.element_core().expect("only an element has attributes");
    callback(Some(core.attributes()[index].value()))
}

/// The setter steps of an IDL attribute of type DOMString that reflects the element's content attribute `attribute`,
/// which set the content attribute to the given value.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_reflected_attribute(this: &NodeCell, attribute: ReflectedAttribute, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // If a reflected IDL attribute has the type DOMString, then its setter steps are to run this's set the content
    // attribute with the given value.
    set_an_attribute_value(&mut main_thread, element, attribute.raw(), value, 0, 0);
}

/// "Delete the content attribute" `attribute` of the element, which removes an attribute given null, the local name
/// and the element.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_reflected_attribute(this: &NodeCell, attribute: ReflectedAttribute) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, None, attribute.local_name());
}

/// The start of the cell of the element's NamedNodeMap, or none while it has none.
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attribute_map(this: &NodeCell) -> Option<NonNull<c_void>> {
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { node(this) };
    element.attribute_map_cell().map(NonNull::cast)
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenode
///
/// # Safety
///
/// The node must be a live element that has a NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_attribute_node<'a>(this: &'a NodeCell, qualified_name: &ak::Utf16String) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The getAttributeNode(qualifiedName) method steps are to return the result of getting an attribute given
    // qualifiedName and this.
    let index = get_an_attribute_by_name(&mut main_thread, element, borrowed(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element, index, GetOrRemove::Get)?;
    Some(cell_of(this, attr))
}

/// https://dom.spec.whatwg.org/#dom-element-getattributenodens
///
/// # Safety
///
/// The node must be a live element that has a NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_attribute_node_ns<'a>(
    this: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The nodes must be live, `this` an element that has a NamedNodeMap and `attr` an Attr node, `exception` must hold no
/// exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_attribute_node<'a>(
    this: &'a NodeCell,
    attr: &NodeCell,
    exception: &mut HookException,
) -> Result<Option<&'a NodeCell>, SetAnAttributeResult> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (element, attr) = (reference(this), reference(attr));
    // The setAttributeNode(attr) and setAttributeNodeNS(attr) methods steps are to return the result of setting an
    // attribute given attr and this.
    let old_attr = set_an_attribute_node(&mut main_thread, exception, attr, element)?;
    Ok(old_attr.map(|old_attr| cell_of(this, old_attr)))
}

/// The element whose attribute list the NamedNodeMap whose cell starts at `map` is.
///
/// # Safety
///
/// `map` must be the start of the cell of a live NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn named_node_map_element<'a>(map: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: A NamedNodeMap embeds its core NAMED_NODE_MAP_CORE_OFFSET bytes into its cell, which NamedNodeMap.cpp
    //         asserts, and the caller passes a live one.
    let core = unsafe {
        &*map
            .as_ptr()
            .cast_const()
            .byte_add(NAMED_NODE_MAP_CORE_OFFSET)
            .cast::<NamedNodeMapCore>()
    };
    // SAFETY: The map keeps its element alive.
    unsafe { decompress(core.element()).as_ref() }
}

/// The size of the attribute list of the element whose NamedNodeMap the bindings run on.
/// https://dom.spec.whatwg.org/#dom-namednodemap-length
///
/// # Safety
///
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attribute_list_size(element: &NodeCell) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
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
/// The node must be a live element that has a NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn named_node_map_item(element: &NodeCell, index: u32) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element_ref = unsafe { NodeRef::from_cell(element, &main_thread) };
    let attr = attr_named_node_map_item(&mut main_thread, element_ref, index as usize)?;
    Some(cell_of(element, attr))
}

/// The Attr node of the attribute that removing an attribute given `qualified_name` and the element removes, if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
///
/// # Safety
///
/// The node must be a live element that has a NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_attribute_node_by_name<'a>(
    element: &'a NodeCell,
    qualified_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element_ref = unsafe { NodeRef::from_cell(element, &main_thread) };
    let index = get_an_attribute_by_name(&mut main_thread, element_ref, borrowed(qualified_name));
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(cell_of(element, attr))
}

/// The Attr node of the attribute that removing an attribute given `namespace`, `local_name` and the element removes,
/// if any.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
///
/// # Safety
///
/// The node must be a live element that has a NamedNodeMap, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_attribute_node_by_namespace_and_local_name<'a>(
    element: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    local_name: &ak::Utf16String,
) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let element_ref = unsafe { NodeRef::from_cell(element, &main_thread) };
    let index = find_attribute_by_namespace_and_local_name(&mut main_thread, element_ref, namespace, local_name);
    let attr = get_or_remove_attribute_node(&mut main_thread, element_ref, index, GetOrRemove::Remove)?;
    Some(cell_of(element, attr))
}

/// https://dom.spec.whatwg.org/#dom-element-removeattributenode
///
/// Answers false where it throws a "NotFoundError" DOMException.
///
/// # Safety
///
/// The nodes must be live, `this` an element and `attr` an Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn remove_attribute_node(this: &NodeCell, attr: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (element, attr) = (reference(this), reference(attr));
    let core = attr.attr_core().expect("the node is an Attr node");

    // 1. If this’s attribute list does not contain attr, then throw a "NotFoundError" DOMException.
    if core.owner_element() != Some(element) {
        return false;
    }
    // NB: The attribute list holds attr's attribute, whose Attr node attr is, under attr's namespace and local name.
    let name = core.qualified_name().parts();
    // SAFETY: The Attr node keeps its name alive, and nothing runs script before the lookup ends.
    let (namespace, local_name) = unsafe {
        (
            name.namespace()
                .map(|namespace| BorrowedString::from_raw(namespace.raw_identity())),
            BorrowedString::from_raw(name.local_name().raw_identity()),
        )
    };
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
/// The node must be a live document or DocumentFragment node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn get_element_by_id<'a>(this: &'a NodeCell, element_id: &ak::Utf16String) -> Option<&'a NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The getElementById(elementId) method steps are to return the result of getting an element by ID given this and
    // elementId.
    get_an_element_by_id(node, element_id.as_units()).map(|element| cell_of(this, element))
}

/// https://dom.spec.whatwg.org/#dom-document-doctype
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn doctype(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The doctype getter steps are to return the child of this that is a doctype; otherwise null.
    core::iter::successors(node.first_child(), |child| child.next_sibling())
        .find(|child| child.node_type() == NodeType::DOCUMENT_TYPE_NODE)
        .map(|child| cell_of(this, child))
}

/// https://dom.spec.whatwg.org/#dom-document-documentelement
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The documentElement getter steps are to return this’s document element.
    // NB: The document element of a document is the element whose parent is that document, if it exists; otherwise
    //     null.
    core::iter::successors(node.first_child(), |child| child.next_sibling())
        .find(|child| child.is_element())
        .map(|child| cell_of(this, child))
}

/// The script element that the document's currentScript returns, and whether it is an HTML script element rather
/// than an SVG one.
/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-currentscript
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_current_script(this: &NodeCell) -> Option<(&NodeCell, bool)> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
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
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_document_fragment(this: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The createDocumentFragment() method steps are to return a new DocumentFragment node whose node document is
    // this.
    let fragment = node_objects_create_document_fragment(&mut main_thread, document);
    cell_of(this, fragment)
}

/// https://dom.spec.whatwg.org/#dom-document-createtextnode
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_text_node(this: &NodeCell, data: ak::Utf16String) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    // The createTextNode(data) method steps are to return a new Text node whose data is data and node document is
    // this.
    let text = create_text(&mut main_thread, document, data);
    cell_of(this, text)
}

/// https://dom.spec.whatwg.org/#dom-document-createcomment
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_comment(this: &NodeCell, data: ak::Utf16String) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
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
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_cdata_section(
    this: &NodeCell,
    data: ak::Utf16String,
) -> Result<&NodeCell, CreateCDATASectionError> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };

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
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_processing_instruction<'a>(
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
    let target = fly_string_of(borrowed(target));
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    let processing_instruction = node_objects_create_processing_instruction(&mut main_thread, document, data, target);
    Ok(cell_of(this, processing_instruction))
}

/// https://dom.spec.whatwg.org/#dom-document-createattribute
///
/// Answers none where it throws an "InvalidCharacterError" DOMException.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_attribute<'a>(this: &'a NodeCell, local_name: &ak::Utf16String) -> Option<&'a NodeCell> {
    // 1. If localName is not a valid attribute local name, then throw an "InvalidCharacterError" DOMException.
    if !qualified_name_is_valid_attribute_local_name(local_name.as_units()) {
        return None;
    }

    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };

    // 2. If this is an HTML document, then set localName to localName in ASCII lowercase.
    // NB: The parts of a qualified name are interned strings.
    let local_name = match document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0 {
        true => fly_string_of(borrowed(&local_name.to_ascii_lowercase())),
        false => fly_string_of(borrowed(local_name)),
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
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn create_attribute_ns<'a>(
    this: &'a NodeCell,
    namespace: Option<&ak::Utf16String>,
    qualified_name: &ak::Utf16String,
) -> Result<&'a NodeCell, u8> {
    // NB: The parts of a qualified name are interned strings.
    let namespace = namespace.map(|namespace| fly_string_of(borrowed(namespace)));
    let qualified_name = fly_string_of(borrowed(qualified_name));

    // 1. Let (namespace, prefix, localName) be the result of validating and extracting namespace and qualifiedName
    //    given "attribute".
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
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
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    // NB: The reference to the name that validating and extracting passes on passes to the attribute.
    let attr = create_attr(&mut main_thread, document, name, ak::Utf16String::default(), None);
    Ok(cell_of(this, attr))
}

/// Why adoptNode() threw.
pub enum AdoptNodeError {
    /// A "NotSupportedError" DOMException: node is a document.
    IsADocument,
    /// A "HierarchyRequestError" DOMException: node is a shadow root.
    IsAShadowRoot,
}

/// https://dom.spec.whatwg.org/#dom-document-adoptnode
///
/// # Safety
///
/// The nodes must be live, `this` a document, and the call must be made on the main thread. Adopting the node calls
/// into C++, which may enqueue custom element reactions.
#[inline(always)]
pub unsafe fn adopt_node(this: &NodeCell, node: &NodeCell) -> Result<(), AdoptNodeError> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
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
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn open_shadow_root(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { node(this) };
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
/// The node must be a live element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn shadow_root(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { node(this) };
    Some(cell_of(this, element.shadow_root()?))
}

/// https://dom.spec.whatwg.org/#dom-shadowroot-mode
///
/// Answers whether the mode is "closed", rather than "open".
///
/// # Safety
///
/// The node must be a live shadow root, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn shadow_root_mode_is_closed(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let shadow_root = unsafe { node(this) };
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
/// The node must be a live shadow root, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn shadow_root_host(this: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let shadow_root = unsafe { node(this) };
    // The host getter steps are to return this’s host.
    let host = shadow_root.host().expect("a shadow root has a host");
    cell_of(this, host)
}

/// Whether the node is an object of the C++ class `class`, or of a class that descends from it.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_is_a(this: &NodeCell, class: NodeClassId) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe { node(this) }.class_id().is_a(class)
}

/// https://html.spec.whatwg.org/multipage/scripting.html#template-contents
///
/// # Safety
///
/// The node must be a live template element, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn template_contents(this: &NodeCell) -> &NodeCell {
    // SAFETY: Guaranteed by the caller.
    let template = unsafe { node(this) };
    cell_of(this, template::template_contents(template))
}

/// https://dom.spec.whatwg.org/#concept-documentfragment-host
///
/// # Safety
///
/// The node must be a live DocumentFragment node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_fragment_host(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let fragment = unsafe { node(this) };
    fragment.host().map(|host| cell_of(this, host))
}

/// https://dom.spec.whatwg.org/#concept-node-replace-all
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn replace_all(parent: &NodeCell, node: Option<&NodeCell>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (parent, node) = (reference(parent), node.map(reference));
    // SAFETY: Guaranteed by the caller.
    unsafe { with_rooted_node_list(|list| replace_all_collecting(&mut main_thread, node, parent, list)) };
}

/// The form element `this` and the main thread, for the members of HTMLFormElement below.
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
#[inline(always)]
unsafe fn form_element(this: &NodeCell) -> (MainThread<'static>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let form = unsafe { NodeRef::from_cell(this, &main_thread) };
    (main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_action(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::action(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fs-action
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn set_form_element_action(this: &NodeCell, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::set_action(&mut main_thread, form, value);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-rellist
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_rel_list(this: &NodeCell) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::rel_list(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-elements
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_elements(this: &NodeCell) -> NonNull<c_void> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::elements(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-length
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_length(this: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::length(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-submit
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_submit(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::submit(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-requestsubmit
///
/// # Safety
///
/// The node must be a live form element, the submitter a live node, and the call must be made on the main thread.
pub unsafe fn form_element_request_submit(
    this: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<(), RequestSubmitError> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    // SAFETY: The submitter is live.
    let submitter = submitter.map(|submitter| unsafe { NodeRef::from_cell(submitter, &main_thread) });
    form::request_submit(&mut main_thread, form, submitter)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reset
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_reset(this: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::reset(&mut main_thread, form);
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-checkvalidity
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_check_validity(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::check_validity(&mut main_thread, form)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-form-reportvalidity
///
/// # Safety
///
/// The node must be a live form element, and the call must be made on the main thread.
pub unsafe fn form_element_report_validity(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(this) };
    form::report_validity(&mut main_thread, form)
}

/// The entry list that the FormData constructor sets its entry list to, given `form` and `submitter`, a handle that
/// the caller takes, see Bindings/Rust/src/html/form_submission.rs.
/// https://xhr.spec.whatwg.org/#dom-formdata
///
/// # Safety
///
/// The nodes must be live, the form must be a form element, and the call must be made on the main thread.
pub unsafe fn form_data_entry_list(
    form: &NodeCell,
    submitter: Option<&NodeCell>,
) -> Result<NonNull<c_void>, FormDataError> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, form) = unsafe { form_element(form) };
    // SAFETY: The submitter is live.
    let submitter = submitter.map(|submitter| unsafe { NodeRef::from_cell(submitter, &main_thread) });
    form_submission::form_data_entry_list(&mut main_thread, form, submitter).map(form_submission::EntryList::into_raw)
}

pub use crate::html::title::SetBodyError;

/// The title IDL attribute of `this`, a document.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_title(this: &NodeCell) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    crate::html::title::document_title(&main_thread, document)
}

/// Sets the title IDL attribute of `this`, a document, to `value`, answering which DOMException to throw, if it throws
/// one.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_document_title(this: &NodeCell, value: &ak::Utf16String) -> PreInsertValidity {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    // SAFETY: The caller's string lives for the call.
    let value = unsafe { BorrowedString::from_raw(value.raw_identity()) };
    match crate::html::title::set_document_title(&mut main_thread, document, value) {
        Ok(()) => PreInsertValidity::Valid,
        Err(validity) => validity,
    }
}

/// The body IDL attribute of `this`, a document.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_body(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { node(this) };
    crate::html::title::body_element(document).map(|body| cell_of(this, body))
}

/// Sets the body IDL attribute of `this`, a document, to `new_body`.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_document_body(this: &NodeCell, new_body: Option<&NodeCell>) -> Result<(), SetBodyError> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let reference = |cell| unsafe { NodeRef::from_cell(cell, &main_thread) };
    let (document, new_body) = (reference(this), new_body.map(reference));
    crate::html::title::set_document_body(&mut main_thread, document, new_body)
}

pub use crate::html::body::DocumentBodyColor;

/// The member `color` of `this`, a document, which reflects a content attribute of its body element.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn document_body_color(this: &NodeCell, color: DocumentBodyColor) -> ak::Utf16String {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
    crate::html::body::document_body_color(&main_thread, document, color)
}

/// Sets the member `color` of `this`, a document, which reflects a content attribute of its body element, to `value`.
///
/// # Safety
///
/// The node must be a live document, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn set_document_body_color(this: &NodeCell, color: DocumentBodyColor, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    let document = unsafe { NodeRef::from_cell(this, &main_thread) };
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
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { media_core_of(this) }.has(flag)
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
