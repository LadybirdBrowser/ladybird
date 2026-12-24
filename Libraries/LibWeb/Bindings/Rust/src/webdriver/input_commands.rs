/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands of WebDriver and WebDriver BiDi that send input to a page.

use core::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use ak::{Span, Utf16String};
use libcompositing_rust::css_pixels::CssPixelPoint;
use libjs_rust::api::{GcRefCell, Trace, Utf16View, Vm};
use libweb_rust::crypto::crypto::generate_random_uuid;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::interface::{Ref, with_temporary_execution_context};
use crate::bindings::promise::deferred_invoke;
use crate::bindings::world::StoredPromise;
use crate::html::navigable::{CppBrowsingContext, CppNavigable};
use crate::internals::internals::Internals;
use crate::page::state::PageStateRef;
use crate::ui_events::platform_event::{PRIMARY_BUTTON, PointerType};
use crate::webdriver::action_dispatch::{ActionExecutorRef, dispatch_actions, is_shifted_character};
use crate::webdriver::action_objects::{
    Action, ActionObject, ActionsOptions, Origin, PointerFields, PointerMoveFields, PointerUpDownFields,
    extract_an_action_sequence,
};
use crate::webdriver::bidi::complete_command;
use crate::webdriver::element_references::get_or_create_a_reference;
use crate::webdriver::input_state::{InputId, InputSourceType, InputState};
use crate::webdriver::json::{ErrorCode, ErrorSlot, Json, JsonBuilder, JsonNode, WebDriverError};

/// The input that WebDriver sends to a page.
#[derive(Default, Trace)]
pub(crate) struct WebDriverInput {
    /// https://w3c.github.io/webdriver/#dfn-browsing-context-input-state-map
    // NB: Every process hosting a frame of a tab has a page for it, whose state is that of the top-level browsing
    //     context.
    #[gc(untraced = "it holds no GC cells")]
    input_state: RefCell<Rc<RefCell<InputState>>>,
    /// The actions that have not finished yet.
    pub(super) running_actions: GcRefCell<Vec<ActionExecutorRef>>,
    /// The commands of BiDi sessions, the first of which is running.
    // NB: The actions of a top-level traversable wait in its input state's actions queue until the actions before them
    //     are dispatched. Commands for a traversable run one at a time here, so that only one of them waits in the
    //     queue.
    bidi_commands: GcRefCell<VecDeque<BidiInputCommand>>,
}

impl WebDriverInput {
    /// https://w3c.github.io/webdriver/#dfn-get-the-input-state
    pub(super) fn input_state(&self) -> Rc<RefCell<InputState>> {
        Rc::clone(&self.input_state.borrow())
    }

    /// https://w3c.github.io/webdriver/#dfn-reset-the-input-state
    pub(super) fn reset_the_input_state(&self) {
        self.input_state.take();
    }
}

/// What the actions of a command do to the input state once they have finished.
pub(super) enum Afterwards {
    Nothing,
    RemoveInputSource(InputId),
    ResetInputState,
}

/// Who hears of the result of the actions once they have finished.
#[derive(Clone, Trace)]
pub(crate) enum Completion {
    /// The completion steps of a command, a GC::Function<void(WebDriver::Response)>.
    Command(CppCell),
    /// The completion steps of a command of a BiDi session.
    BidiCommand(CppCell),
    Internals {
        internals: Ref<Internals>,
        promise: StoredPromise,
    },
}

impl Completion {
    pub(super) fn complete(&self, vm: &Vm, page: PageStateRef, result: Result<(), WebDriverError>) {
        match self {
            Self::Command(on_complete) => complete(on_complete, &result),
            Self::BidiCommand(on_complete) => {
                complete(on_complete, &result);
                let commands = &page.webdriver_input.bidi_commands;
                commands.borrow_mut(vm).pop_front();
                if !commands.borrow().is_empty() {
                    // NB: An empty action sequence completes before dispatch_actions() dequeues its action queue token.
                    deferred_invoke(vm, page, run_the_first_bidi_command);
                }
            }
            Self::Internals { internals, promise } => {
                with_temporary_execution_context(promise.realm(), || {
                    match result {
                        Ok(()) => promise.resolve(vm, ()),
                        Err(error) => promise.reject(vm, Utf16String::from_utf8(error.message())),
                    }
                    // NB: The reactions to the promise run as the context ends, and may start actions.
                    internals.did_finish_actions(vm);
                });
            }
        }
    }
}

/// Runs the completion steps of a command.
fn complete(on_complete: &CppCell, result: &Result<(), WebDriverError>) {
    complete_command(on_complete.as_ptr(), |builder, error| match result {
        Ok(()) => {
            Json::Null.append_to(builder);
            true
        }
        Err(failure) => {
            failure.set_in(error);
            false
        }
    });
}

/// https://w3c.github.io/webdriver/#perform-actions, from getting the input state on
pub(crate) fn perform_actions(
    vm: &Vm,
    page: PageStateRef,
    browsing_context: CppBrowsingContext,
    parameters: &Json,
    actions_options: ActionsOptions,
    completion: Completion,
) {
    // 3. Let input state be the result of get the input state with session and session's current top-level browsing
    //    context.
    let input_state = page.webdriver_input.input_state();

    // 4. Let actions options be a new actions options with the is element origin steps set to represents a web element,
    //    and the get element origin steps set to get a WebElement origin.
    // 5. Let actions by tick be the result of trying to extract an action sequence with input state, parameters, and
    //    actions options.
    let result = extract_an_action_sequence(&mut input_state.borrow_mut(), parameters, actions_options);
    let actions_by_tick = match result {
        Ok(actions_by_tick) => actions_by_tick,
        Err(error) => return completion.complete(vm, page, Err(error)),
    };

    // 6. Dispatch actions with input state, actions by tick, current browsing context, and actions options. If this
    //    results in an error return that error.
    dispatch_actions(
        vm,
        page,
        actions_by_tick,
        browsing_context,
        actions_options,
        Afterwards::Nothing,
        completion,
    );
}

/// https://w3c.github.io/webdriver/#release-actions, from getting the input state on
pub(crate) fn release_actions(
    vm: &Vm,
    page: PageStateRef,
    browsing_context: CppBrowsingContext,
    actions_options: ActionsOptions,
    completion: Completion,
) {
    // 3. Let input state be the result of get the input state with session and current top-level browsing context.
    let input_state = page.webdriver_input.input_state();

    // 4. Let actions options be a new actions options with the is element origin steps set to represents a web element,
    //    and the get element origin steps set to get a WebElement origin.

    // 5. Wait for an action queue token with input state.
    // FIXME: Spec issue: The token we just enqueued must be dequeued, otherwise another token enqueued by dispatching
    //        the undo actions below will never be at the head of the queue.
    //        https://github.com/w3c/webdriver/issues/1878

    // 6. Let undo actions be input state's input cancel list in reverse order.
    let undo_actions = input_state.borrow().input_cancel_list.iter().rev().cloned().collect();

    // 7. Try to dispatch actions with input state, undo actions, current browsing context, and actions options.
    // 8. Reset the input state with session and session's current top-level browsing context.
    dispatch_actions(
        vm,
        page,
        vec![undo_actions],
        browsing_context,
        actions_options,
        Afterwards::ResetInputState,
        completion,
    );
}

/// A command of a BiDi session that waits for the commands before it.
#[derive(Clone, Trace)]
struct BidiInputCommand {
    navigable: CppNavigable,
    on_complete: CppCell,
    /// The parameters of input.performActions, or none for input.releaseActions.
    #[gc(untraced = "it holds no GC cells")]
    parameters: Option<Rc<Json>>,
}

fn run_the_first_bidi_command(vm: &Vm, page: PageStateRef) {
    let Some(command) = page.webdriver_input.bidi_commands.borrow().front().cloned() else {
        return;
    };
    let completion = Completion::BidiCommand(command.on_complete);

    // 1. Let navigable id be the value of the context field of command parameters.
    // 2. Let navigable be the result of trying to get a navigable with navigable id.
    let browsing_context = command.navigable.active_browsing_context();
    let Some(browsing_context) = browsing_context.filter(|context| !context.is_no_longer_open()) else {
        let error = WebDriverError::new(ErrorCode::NoSuchFrame, "Browsing context not found");
        return completion.complete(vm, page, Err(error));
    };

    let options = ActionsOptions::InputElementOrigins;
    match command.parameters {
        // https://w3c.github.io/webdriver-bidi/#command-input-performActions
        Some(parameters) => perform_actions(vm, page, browsing_context, &parameters, options, completion),
        // https://w3c.github.io/webdriver-bidi/#command-input-releaseActions
        None => release_actions(vm, page, browsing_context, options, completion),
    }
}

fn new_input_id() -> InputId {
    Utf16View::of_string(&generate_random_uuid()).to_wtf8().into()
}

/// Performs the command input.performActions of a BiDi session with the parameters, or input.releaseActions without.
#[unsafe(no_mangle)]
pub extern "C" fn web_bidi_enqueue_input_command(
    page: PageStateRef,
    navigable: &LentCppCell<cpp_class::LocalNavigable>,
    parameters: Option<&Span<'_, JsonNode<'_>>>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = Vm::of_this_thread();
    let commands = &page.webdriver_input.bidi_commands;
    commands.borrow_mut(vm).push_back(BidiInputCommand {
        navigable: CppNavigable::from_lent(navigable),
        on_complete: CppCell::from_lent(on_complete),
        parameters: parameters.map(|parameters| Rc::new(Json::of_nodes(&mut parameters.as_slice().iter()))),
    });
    if commands.borrow().len() == 1 {
        run_the_first_bidi_command(vm, page);
    }
}

/// Performs the command Perform Actions with the parameters, or Release Actions without.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_run_actions_command(
    page: PageStateRef,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    parameters: Option<&Span<'_, JsonNode<'_>>>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = Vm::of_this_thread();
    let browsing_context = CppBrowsingContext::from_lent(browsing_context);
    let completion = Completion::Command(CppCell::from_lent(on_complete));
    let options = ActionsOptions::WebElementOrigins;
    match parameters {
        Some(parameters) => {
            let parameters = Json::of_nodes(&mut parameters.as_slice().iter());
            perform_actions(vm, page, browsing_context, &parameters, options, completion);
        }
        None => release_actions(vm, page, browsing_context, options, completion),
    }
}

/// Clicks the element, https://w3c.github.io/webdriver/#dfn-element-click: the steps for an element that is no option
/// element.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_click_element(
    page: PageStateRef,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    element: &NodeCell,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    let vm = Vm::of_this_thread();
    let browsing_context = CppBrowsingContext::from_lent(browsing_context);

    // 1. Let input state be the result of get the input state given current session and current top-level browsing
    //    context.
    let input_state = page.webdriver_input.input_state();

    // 2. Let actions options be a new actions options with the is element origin steps set to represents a web element,
    //    and the get element origin steps set to get a WebElement origin.
    let actions_options = ActionsOptions::WebElementOrigins;

    // 3. Let input id be a the result of generating a UUID.
    let input_id = new_input_id();

    // 4. Let source be the result of create an input source with input state, and "pointer".
    let source = input_state
        .borrow()
        .create_an_input_source(InputSourceType::Pointer, PointerType::Mouse);

    // 5. Add an input source with input state, input id and source.
    input_state.borrow_mut().add_an_input_source(input_id.clone(), source);

    // 6. Let click point be the element’s in-view center point.
    // FIXME: Spec-issue: This parameter is unused. Note that it would not correct to set the mouse move action position
    //        to this click point. The [0,0] specified below is ultimately interpreted as an offset from the element's
    //        center position.
    //        https://github.com/w3c/webdriver/issues/1563

    // 7. Let pointer move action be an action object constructed with arguments input id, "pointer", and "pointerMove".
    // 8. Set a property x to 0 on pointer move action.
    // 9. Set a property y to 0 on pointer move action.
    // 10. Set a property origin to element on pointer move action.
    let reference = match get_or_create_a_reference(vm, &browsing_context, element.into()) {
        Ok(reference) => reference,
        Err(error) => {
            input_state.borrow_mut().remove_an_input_source(&input_id);
            return Completion::Command(CppCell::from_lent(on_complete)).complete(vm, page, Err(error));
        }
    };
    let pointer_move_action = Action::PointerMove(PointerMoveFields {
        duration: None,
        origin: Origin::Element(reference.into_bytes().into()),
        position: CssPixelPoint::default(),
        pointer: PointerFields::of_type(PointerType::Mouse),
    });

    // 11. Let pointer down action be an action object constructed with arguments input id, "pointer", and
    //     "pointerDown".
    // 12. Set a property button to 0 on pointer down action.
    // 13. Let pointer up action be an action object constructed with arguments input id, "pointer", and "pointerUp" as
    //     arguments.
    // 14. Set a property button to 0 on pointer up action.
    let press = PointerUpDownFields {
        button: PRIMARY_BUTTON,
        pointer: PointerFields::of_type(PointerType::Mouse),
    };
    let pointer_down_action = Action::PointerDown(press.clone());
    let pointer_up_action = Action::PointerUp(press);

    // 15. Let actions be the list «pointer move action, pointer down action, pointer up action».
    let actions = [pointer_move_action, pointer_down_action, pointer_up_action]
        .map(|action| ActionObject {
            id: input_id.clone(),
            action,
        })
        .into();

    // 16. Dispatch a list of actions with input state, actions, current browsing context, and actions options.
    // 17. Remove an input source with input state and input id.
    dispatch_actions(
        vm,
        page,
        vec![actions],
        browsing_context,
        actions_options,
        Afterwards::RemoveInputSource(input_id),
        Completion::Command(CppCell::from_lent(on_complete)),
    );
}

/// https://w3c.github.io/webdriver/#dfn-dispatch-the-events-for-a-typeable-string, as the actions by tick to dispatch
fn actions_for_a_typeable_string(input_id: &InputId, text: &str) -> Vec<Vec<ActionObject>> {
    let action_object = |action| ActionObject {
        id: input_id.clone(),
        action,
    };
    const LEFT_SHIFT: u32 = 0xE008;

    // NOTE: Rather than dispatching each action list individually below, we collect a list of "actions by tick" to
    //       dispatch, to make handling the asynchronous nature of actions simpler.
    let mut actions_by_tick = Vec::new();
    let mut source_is_shifted = false;

    // 1. Let actions options be a new actions options with the is element origin steps set to represents a web element,
    //    and the get element origin steps set to get a WebElement origin.

    // 2. For each char of text:
    for char in text.chars() {
        let value = char.into();
        let char_is_shifted = is_shifted_character(value);

        // 1. Let global key state be the result of get the global key state with input state.

        // 2. If char is a shifted character, and the shifted state of source is false:
        if char_is_shifted && !source_is_shifted {
            // 1. Let action be an action object constructed with input id, "key", and "keyDown", and set its value
            //    property to U+E008 ("left shift").
            // 2. Let actions be the list «action».
            // 3. Dispatch a list of actions with input state, actions, and browsing context.
            actions_by_tick.push(vec![action_object(Action::KeyDown { value: LEFT_SHIFT })]);
            source_is_shifted = true;
        }

        // 3. If char is not a shifted character and the shifted state of source is true:
        if !char_is_shifted && source_is_shifted {
            // 1. Let action be an action object constructed with input id, "key", and "keyUp", and set its value
            //    property to U+E008 ("left shift").
            // 2. Let tick actions be the list «action».
            // 3. Dispatch a list of actions with input state, actions, browsing context, and actions options.
            actions_by_tick.push(vec![action_object(Action::KeyUp { value: LEFT_SHIFT })]);
            source_is_shifted = false;
        }

        // 4. Let keydown action be an action object constructed with arguments input id, "key", and "keyDown".
        // 5. Set the value property of keydown action to char.
        // 6. Let keyup action be a copy of keydown action with the subtype property changed to "keyUp".
        // 7. Let actions be the list «keydown action, keyup action».
        // 8. Dispatch a list of actions with input state, actions, browsing context, and actions options.
        actions_by_tick.push(vec![
            action_object(Action::KeyDown { value }),
            action_object(Action::KeyUp { value }),
        ]);
    }
    actions_by_tick
}

/// Types the text, https://w3c.github.io/webdriver/#dfn-element-send-keys: the steps from getting the input state on.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_type_text(
    page: PageStateRef,
    browsing_context: &LentCppCell<cpp_class::BrowsingContext>,
    text: Span<'_, u8>,
    on_complete: &LentCppCell<cpp_class::Cell>,
) {
    // 9. Let input state be the result of get the input state with session and session's current top-level browsing
    //    context.
    let input_state = page.webdriver_input.input_state();

    // 10. Let input id be a the result of generating a UUID.
    let input_id = new_input_id();

    // 11. Let source be the result of create an input source with input state, and "key".
    let source = input_state
        .borrow()
        .create_an_input_source(InputSourceType::Key, PointerType::Mouse);

    // 12. Add an input source with input state, input id and source.
    input_state.borrow_mut().add_an_input_source(input_id.clone(), source);

    // 13. Dispatch actions for a string with arguments input state, input id, and source, text, and session's current
    //     browsing context.
    // https://w3c.github.io/webdriver/#dfn-dispatch-actions-for-a-string
    // FIXME: 1. Let clusters be an array created by breaking text into extended grapheme clusters.
    // FIXME: 2. Let undo actions be an empty map.
    // FIXME: 3. Let current typeable text be an empty list.
    // FIXME: 4. For each cluster corresponding to an indexed property in clusters run the substeps of the first
    //           matching statement:
    // FIXME: -> cluster is the null key
    // FIXME:    1. Dispatch the events for a typeable string with input state, input id, source, current typeable text,
    //              and browsing context. Empty current typeable text.
    // FIXME:    2. Try to clear the modifier key state with input state, input id, source, undo actions and browsing
    //              context.
    // FIXME:    3. Clear undo actions.
    // FIXME: -> cluster is a modifier key
    // FIXME:    1. Dispatch the events for a typeable string with input state, input id, source, current typeable text,
    //              and browsing context.
    // FIXME:    2. Empty current typeable text.
    // FIXME:    3. Let keydown action be an action object constructed with arguments input id, "key", and "keyDown".
    // FIXME:    4. Set the value property of keydown action to cluster.
    // FIXME:    5. Let actions be the list «keydown action»
    // FIXME:    6. Dispatch a list of actions with input state, actions, browsing context, and actions options.
    // FIXME:    7. Add an entry to undo actions with key cluster and value being a copy of keydown action with the
    //              subtype property modified to "keyUp".
    // FIXME: -> cluster is typeable
    // FIXME:    Append cluster to current typeable text.
    // FIXME: -> Otherwise
    // FIXME:    1. Dispatch the events for a typeable string with input state, input id, source, current typeable text,
    //              and browsing context.
    // FIXME:    2. Empty current typeable text.
    // FIXME:    3. Dispatch a composition event with arguments "compositionstart", undefined, and browsing context.
    // FIXME:    4. Dispatch a composition event with arguments "compositionupdate", cluster, and browsing context.
    // FIXME:    5. Dispatch a composition event with arguments "compositionend", cluster, and browsing context.

    // FIXME: We currently only support sending single code points to Page. Much of the above loop would break the the
    //        text into segments, broken by graphemes / modifier keys / null keys. Until we need such support, we take
    //        the easy road here and dispatch the string as a single list of actions. When we do implement the above
    //        steps, we will likely need to implement a completely asynchronous driver (like ActionExecutor).

    // 5. Dispatch the events for a typeable string with input state, input id and source, current typeable text, and
    //    browsing context.
    // FIXME: 6. Try to clear the modifier key state with input state, input id, source, undo actions, and browsing
    //           context.

    // 14. Remove an input source with input state and input id.
    dispatch_actions(
        Vm::of_this_thread(),
        page,
        actions_for_a_typeable_string(&input_id, &String::from_utf8_lossy(text.as_slice())),
        CppBrowsingContext::from_lent(browsing_context),
        ActionsOptions::WebElementOrigins,
        Afterwards::RemoveInputSource(input_id),
        Completion::Command(CppCell::from_lent(on_complete)),
    );
}

/// Appends the snapshot of the input state to the builder.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_serialize_input_state(page: PageStateRef, builder: &JsonBuilder) {
    let input_state = page.webdriver_input.input_state();
    let snapshot = input_state.borrow().serialize();
    snapshot.append_to(builder);
}

/// Replaces the input state by that of the snapshot, or returns false and the error in the slot.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_restore_input_state(
    error: &ErrorSlot,
    page: PageStateRef,
    snapshot: Span<'_, JsonNode<'_>>,
) -> bool {
    let snapshot = Json::of_nodes(&mut snapshot.as_slice().iter());
    let input_state = page.webdriver_input.input_state();
    let result = input_state.borrow_mut().restore(&snapshot);
    result.inspect_err(|failure| failure.set_in(error)).is_ok()
}

/// Forgets the input state and the actions that have not finished, for the next test.
#[unsafe(no_mangle)]
pub extern "C" fn web_webdriver_reset_input(page: PageStateRef) {
    let vm = Vm::of_this_thread();
    let input = &page.webdriver_input;
    input.reset_the_input_state();
    input.running_actions.borrow_mut(vm).clear();
    input.bidi_commands.borrow_mut(vm).clear();
}
