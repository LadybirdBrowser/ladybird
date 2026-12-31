/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of dispatching an event that the bindings have, which the dispatch in libweb_rust calls.

use libweb_rust::dom::bindings::EventHooks;
use libweb_rust::dom::bindings::ScriptHook;

use crate::animations::animation::dispatch_pending_animation_event;
use crate::css::content_visibility_auto_state_change_event::create_content_visibility_auto_state_change_event;
use crate::dom::event::create_trusted_event;
use crate::dom::event_handlers::add_event_handler_listener;
use crate::dom::event_listener_invocation::{listener_is_of_world_of_event, run_listener};
use crate::event_timing::event_timing::{finalize_event_timing_of_dispatch, initialize_event_timing_of_dispatch};
use crate::gamepad::navigator_gamepad::notify_page_that_window_listens_for_gamepad_events;
use crate::html::before_unload_event::{beforeunload_return_value_is_empty, create_beforeunload_event};
use crate::html::command_event::create_command_event;
use crate::html::form_data_event::create_formdata_event;
use crate::html::page_transition_event::create_page_transition_event;
use crate::html::storage::connect_storage_for_storage_event_listener;
use crate::html::submit_event::create_submit_event;
use crate::html::toggle_event::create_toggle_event;
use crate::ui_events::composition_event::create_composition_event;
use crate::ui_events::focus_event::create_focus_event;
use crate::ui_events::input_event::{create_beforeinput_event, create_input_event};
use crate::ui_events::keyboard_event::create_keyboard_event;
use crate::ui_events::mouse_event::{create_click_for_labeled_control, mouse_event_facts};
use crate::ui_events::platform_event::fire_a_synthetic_pointer_event;
use crate::ui_events::pointer_event::{is_mouse_pointer_event, set_target_of_coalesced_events};
use crate::ui_events::text_event::create_text_input_event;
use crate::ui_events::touch_event::retarget_touch_lists;
use crate::webidl::callback_type::listen_for_events;

pub(crate) const HOOKS: EventHooks = EventHooks {
    run_listener: ScriptHook::new(run_listener),
    listener_is_of_world_of_event,
    is_mouse_pointer_event,
    key_code: crate::ui_events::keyboard_event::key_code,
    retarget_touch_lists,
    set_target_of_coalesced_events,
    initialize_event_timing: initialize_event_timing_of_dispatch,
    finalize_event_timing: ScriptHook::new(finalize_event_timing_of_dispatch),
    create_keyboard_event,
    create_text_input_event,
    create_composition_event,
    create_beforeinput_event,
    create_input_event,
    create_event: create_trusted_event,
    create_focus_event,
    create_command_event,
    create_formdata_event,
    create_submit_event,
    create_toggle_event,
    create_beforeunload_event,
    beforeunload_return_value_is_empty,
    create_page_transition_event,
    create_content_visibility_auto_state_change_event,
    fire_a_synthetic_pointer_event: ScriptHook::new(fire_a_synthetic_pointer_event),
    mouse_event_facts,
    create_click_for_labeled_control,
    add_event_handler_listener,
    listen_for_events,
    connect_storage_for_storage_event_listener,
    notify_page_that_window_listens_for_gamepad_events,
    dispatch_pending_animation_event: ScriptHook::new(dispatch_pending_animation_event),
};
