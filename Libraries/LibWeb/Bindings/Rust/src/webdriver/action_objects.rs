/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The action objects of WebDriver, and extracting them from the parameters of a command,
//! https://w3c.github.io/webdriver/#processing-actions

use core::f64::consts::PI;

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};

use crate::ui_events::platform_event::{PRIMARY_BUTTON, PointerType};
use crate::webdriver::element_references::WEB_ELEMENT_IDENTIFIER;
use crate::webdriver::input_state::{InputId, InputSource, InputSourceType, InputState, pointer_type_from_string};
use crate::webdriver::json::{Json, JsonObject, WebDriverError};
use crate::webdriver::properties::{
    get_optional_property, get_optional_property_with_limits, get_property, get_property_with_limits, invalid_argument,
    object_of,
};

/// Where the coordinates of an action are relative to.
#[derive(Clone)]
pub(super) enum Origin {
    Viewport,
    Pointer,
    /// The element that the reference names, which is as the actions options extracted it.
    Element(Box<[u8]>),
}

#[derive(Clone)]
pub(super) struct PointerFields {
    pub(super) pointer_type: PointerType,
    pub(super) width: Option<f64>,
    pub(super) height: Option<f64>,
    pub(super) pressure: Option<f64>,
    pub(super) tangential_pressure: Option<f64>,
    pub(super) tilt_x: Option<i32>,
    pub(super) tilt_y: Option<i32>,
    pub(super) twist: Option<u32>,
    pub(super) altitude_angle: Option<f64>,
    pub(super) azimuth_angle: Option<f64>,
}

impl PointerFields {
    pub(super) fn of_type(pointer_type: PointerType) -> Self {
        Self {
            pointer_type,
            width: None,
            height: None,
            pressure: None,
            tangential_pressure: None,
            tilt_x: None,
            tilt_y: None,
            twist: None,
            altitude_angle: None,
            azimuth_angle: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct PointerUpDownFields {
    /// A UIEvents::MouseButton.
    pub(super) button: u32,
    pub(super) pointer: PointerFields,
}

#[derive(Clone)]
pub(super) struct PointerMoveFields {
    /// In milliseconds.
    pub(super) duration: Option<u64>,
    pub(super) origin: Origin,
    pub(super) position: CssPixelPoint,
    pub(super) pointer: PointerFields,
}

#[derive(Clone)]
pub(super) struct ScrollFields {
    /// In milliseconds.
    pub(super) duration: Option<u64>,
    pub(super) origin: Origin,
    pub(super) x: i64,
    pub(super) y: i64,
    pub(super) delta_x: i64,
    pub(super) delta_y: i64,
}

/// The subtype of an action object, with the properties that an action of the subtype has.
#[derive(Clone)]
pub(super) enum Action {
    Pause {
        /// In milliseconds.
        duration: Option<u64>,
    },
    KeyUp {
        value: u32,
    },
    KeyDown {
        value: u32,
    },
    PointerUp(PointerUpDownFields),
    PointerDown(PointerUpDownFields),
    PointerMove(PointerMoveFields),
    PointerCancel,
    Scroll(ScrollFields),
}

/// https://w3c.github.io/webdriver/#dfn-action-object
// NB: The type of an action object is that of the input source with its id.
#[derive(Clone)]
pub(super) struct ActionObject {
    pub(super) id: InputId,
    pub(super) action: Action,
}

/// https://w3c.github.io/webdriver/#dfn-actions-options
#[derive(Clone, Copy)]
pub(crate) enum ActionsOptions {
    /// The is element origin steps are represents a web element, and the get element origin steps are get a WebElement
    /// origin.
    WebElementOrigins,
    /// The is element origin steps are is input.ElementOrigin, and the get element origin steps are get Element from
    /// input.ElementOrigin steps.
    InputElementOrigins,
}

/// https://w3c.github.io/webdriver-bidi/#is-inputelementorigin, and the shared id of the element that the origin names,
/// which the actions keep.
fn shared_id_of_input_element_origin(object: &JsonObject) -> Option<&[u8]> {
    // input.ElementOrigin = {
    //   type: "element",
    //   element: script.SharedReference
    // }

    // 1. If object is a map matching the input.ElementOrigin production, return true.
    // 2. Return false.
    if object.get_string("type")? != b"element" {
        return None;
    }
    let element = object.get_object("element")?;
    if !matches!(element.get("handle"), None | Some(Json::String(_))) {
        return None;
    }
    element.get_string("sharedId")
}

impl ActionsOptions {
    /// The reference that the get element origin steps take, if the is element origin steps return true.
    fn reference_of_element_origin(self, origin: &JsonObject) -> Result<Option<&[u8]>, WebDriverError> {
        match self {
            Self::InputElementOrigins => Ok(shared_id_of_input_element_origin(origin)),
            Self::WebElementOrigins => get_optional_property(origin, WEB_ELEMENT_IDENTIFIER),
        }
    }

    fn determine_origin(self, action_item: &JsonObject) -> Result<Option<Origin>, WebDriverError> {
        Ok(match action_item.get("origin") {
            None => Some(Origin::Viewport),
            Some(Json::String(origin)) if origin == b"viewport" => Some(Origin::Viewport),
            Some(Json::String(origin)) if origin == b"pointer" => Some(Origin::Pointer),
            Some(Json::Object(origin)) => self
                .reference_of_element_origin(origin)?
                .map(|reference| Origin::Element(reference.into())),
            Some(_) => None,
        })
    }
}

/// https://w3c.github.io/webdriver/#dfn-process-pointer-parameters
fn process_pointer_parameters(parameters_data: Option<&Json>) -> Result<PointerType, WebDriverError> {
    // 1. Let parameters be the default pointer parameters.
    let parameters = PointerType::Mouse;

    // 2. If parameters data is undefined, return success with data parameters.
    let Some(parameters_data) = parameters_data else {
        return Ok(parameters);
    };

    // 3. If parameters data is not an Object, return error with error code invalid argument.
    let Json::Object(parameters_data) = parameters_data else {
        return Err(invalid_argument("Property 'parameters' is not an Object"));
    };

    // 4. Let pointer type be the result of getting a property named "pointerType" from parameters data.
    // 5. If pointer type is not undefined:
    let Some(pointer_type) = get_optional_property(parameters_data, "pointerType")? else {
        // 6. Return success with data parameters.
        return Ok(parameters);
    };

    // 1. If pointer type does not have one of the values "mouse", "pen", or "touch", return error with error code
    //    invalid argument.
    // 2. Set the pointerType property of parameters to pointer type.
    pointer_type_from_string(pointer_type)
        .ok_or_else(|| invalid_argument("Property 'pointerType' must be one of 'mouse', 'pen', or 'touch'"))
}

/// Gets the duration of an action item, an Integer greater than or equal to 0 in milliseconds.
fn get_duration(action_item: &JsonObject) -> Result<Option<u64>, WebDriverError> {
    let duration = get_optional_property_with_limits::<i64>(action_item, "duration", 0, None)?;
    Ok(duration.map(i64::cast_unsigned))
}

/// https://w3c.github.io/webdriver/#dfn-process-a-pause-action
fn process_a_pause_action(action_item: &JsonObject) -> Result<Action, WebDriverError> {
    // 1. Let duration be the result of getting the property "duration" from action item.
    // 2. If duration is not undefined and duration is not an Integer greater than or equal to 0, return error with error
    //    code invalid argument.
    // 3. Set the duration property of action to duration.
    // 4. Return success with data action.
    Ok(Action::Pause {
        duration: get_duration(action_item)?,
    })
}

/// https://w3c.github.io/webdriver/#dfn-process-a-null-action
fn process_a_null_action(action_item: &JsonObject) -> Result<Action, WebDriverError> {
    // 1. Let subtype be the result of getting a property named "type" from action item.
    // 2. If subtype is not "pause", return error with error code invalid argument.
    if get_property::<&[u8]>(action_item, "type")? != b"pause" {
        return Err(invalid_argument("Property 'type' must be 'pause'"));
    }

    // 3. Let action be an action object constructed with arguments id, "none", and subtype.
    // 4. Let result be the result of trying to process a pause action with arguments action item and action.
    // 5. Return result.
    process_a_pause_action(action_item)
}

/// https://w3c.github.io/webdriver/#dfn-process-a-key-action
fn process_a_key_action(action_item: &JsonObject) -> Result<Action, WebDriverError> {
    // 1. Let subtype be the result of getting a property named "type" from action item.
    let is_key_up = match get_property::<&[u8]>(action_item, "type")? {
        // 4. If subtype is "pause", let result be the result of trying to process a pause action with arguments action
        //    item and action, and return result.
        b"pause" => return process_a_pause_action(action_item),
        b"keyUp" => true,
        b"keyDown" => false,
        // 2. If subtype is not one of the values "keyUp", "keyDown", or "pause", return an error with error code invalid
        //    argument.
        _ => {
            return Err(invalid_argument(
                "Property 'type' must be one of 'keyUp', 'keyDown', or 'pause'",
            ));
        }
    };

    // 3. Let action be an action object constructed with arguments id, "key", and subtype.

    // 5. Let key be the result of getting a property named "value" from action item.
    let key = get_property::<&[u8]>(action_item, "value")?;

    // 6. If key is not a String containing a single unicode code point [or grapheme cluster?] return error with error
    //    code invalid argument.
    // FIXME: The spec seems undecided on whether grapheme clusters should be supported. Update this step to check for
    //        graphemes if we end up needing to support them. We would also need to update Page's key event handlers to
    //        support multi-code point events.
    let key = String::from_utf8_lossy(key);
    let mut code_points = key.chars();
    let (Some(key), None) = (code_points.next(), code_points.next()) else {
        return Err(invalid_argument("Property 'value' must be a single code point"));
    };

    // 7. Set the value property on action to key.
    // 8. Return success with data action.
    let value = key.into();
    Ok(if is_key_up {
        Action::KeyUp { value }
    } else {
        Action::KeyDown { value }
    })
}

/// Common steps between:
/// https://w3c.github.io/webdriver/#dfn-process-a-pointer-up-or-pointer-down-action
/// https://w3c.github.io/webdriver/#dfn-process-a-pointer-move-action
fn process_pointer_action_common(
    action_item: &JsonObject,
    pointer_type: PointerType,
) -> Result<PointerFields, WebDriverError> {
    let number = |name, min, max| get_optional_property_with_limits::<f64>(action_item, name, min, max);

    Ok(PointerFields {
        pointer_type,

        // 4. Let width be the result of getting the property width from action item.
        // 5. If width is not undefined and width is not a Number greater than or equal to 0 return error with error code invalid argument.
        // 6. Set the width property of action to width.
        width: number("width", 0.0, None)?,

        // 7. Let height be the result of getting the property height from action item.
        // 8. If height is not undefined and height is not a Number greater than or equal to 0 return error with error code invalid argument.
        // 9. Set the height property of action to height.
        height: number("height", 0.0, None)?,

        // 10. Let pressure be the result of getting the property pressure from action item.
        // 11. If pressure is not undefined and pressure is not a Number greater than or equal to 0 and less than or equal to 1 return error with error code invalid argument.
        // 12. Set the pressure property of action to pressure.
        pressure: number("pressure", 0.0, Some(1.0))?,

        // 13. Let tangentialPressure be the result of getting the property tangentialPressure from action item.
        // 14. If tangentialPressure is not undefined and tangentialPressure is not a Number greater than or equal to -1 and less than or equal to 1 return error with error code invalid argument.
        // 15. Set the tangentialPressure property of action to tangentialPressure.
        tangential_pressure: number("tangentialPressure", -1.0, Some(1.0))?,

        // 16. Let tiltX be the result of getting the property tiltX from action item.
        // 17. If tiltX is not undefined and tiltX is not an Integer greater than or equal to -90 and less than or equal to 90 return error with error code invalid argument.
        // 18. Set the tiltX property of action to tiltX.
        tilt_x: get_optional_property_with_limits(action_item, "tiltX", -90, Some(90))?,

        // 19. Let tiltY be the result of getting the property tiltY from action item.
        // 20. If tiltY is not undefined and tiltY is not an Integer greater than or equal to -90 and less than or equal to 90 return error with error code invalid argument.
        // 21. Set the tiltY property of action to tiltY.
        tilt_y: get_optional_property_with_limits(action_item, "tiltY", -90, Some(90))?,

        // 22. Let twist be the result of getting the property twist from action item.
        // 23. If twist is not undefined and twist is not an Integer greater than or equal to 0 and less than or equal to 359 return error with error code invalid argument.
        // 24. Set the twist property of action to twist.
        twist: get_optional_property_with_limits(action_item, "twist", 0, Some(359))?,

        // 25. Let altitudeAngle be the result of getting the property altitudeAngle from action item.
        // 26. If altitudeAngle is not undefined and altitudeAngle is not a Number greater than or equal to 0 and less than or equal to π/2 return error with error code invalid argument.
        // 27. Set the altitudeAngle property of action to altitudeAngle.
        altitude_angle: number("altitudeAngle", 0.0, Some(PI / 2.0))?,

        // 28. Let azimuthAngle be the result of getting the property azimuthAngle from action item.
        // 29. If azimuthAngle is not undefined and azimuthAngle is not a Number greater than or equal to 0 and less than or equal to 2π return error with error code invalid argument.
        // 30. Set the azimuthAngle property of action to azimuthAngle.
        azimuth_angle: number("azimuthAngle", 0.0, Some(PI * 2.0))?,
        // 31. Return success with data null.
    })
}

/// The UIEvents::MouseButton that the value of the button attribute stands for.
/// https://w3c.github.io/pointerevents/#the-button-property
fn mouse_button_of_code(button: i16) -> u32 {
    match button {
        0 => PRIMARY_BUTTON,
        1 => 4,
        2 => 2,
        3 => 8,
        4 => 16,
        _ => 0,
    }
}

/// https://w3c.github.io/webdriver/#dfn-process-a-pointer-up-or-pointer-down-action
fn process_a_pointer_up_or_pointer_down_action(
    action_item: &JsonObject,
    pointer_type: PointerType,
) -> Result<PointerUpDownFields, WebDriverError> {
    // 1. Let button be the result of getting the property button from action item.
    // 2. If button is not an Integer greater than or equal to 0 return error with error code invalid argument.
    // 3. Set the button property of action to button.
    let button = get_property_with_limits(action_item, "button", 0, None)?;
    Ok(PointerUpDownFields {
        button: mouse_button_of_code(button),
        pointer: process_pointer_action_common(action_item, pointer_type)?,
    })
}

/// https://w3c.github.io/webdriver/#dfn-process-a-pointer-move-action
fn process_a_pointer_move_action(
    action_item: &JsonObject,
    pointer_type: PointerType,
    actions_options: ActionsOptions,
) -> Result<Action, WebDriverError> {
    // 1. Let duration be the result of getting the property duration from action item.
    // 2. If duration is not undefined and duration is not an Integer greater than or equal to 0, return error with error
    //    code invalid argument.
    // 3. Set the duration property of action to duration.
    let duration = get_duration(action_item)?;

    // 4. Let origin be the result of getting the property origin from action item.
    // 5. If origin is undefined let origin equal "viewport".
    // 6. If origin is not equal to "viewport" or "pointer", and actions options is element origin steps given origin
    //    return false, return error with error code invalid argument.
    // 7. Set the origin property of action to origin.
    let origin = actions_options
        .determine_origin(action_item)?
        .ok_or_else(|| invalid_argument("Property 'origin' must be 'viewport', 'pointer', or an element origin"))?;

    // 8. Let x be the result of getting the property x from action item.
    // 9. If x is not a Number, return error with error code invalid argument.
    // 10. Set the x property of action to x.
    let x = CssPixels::nearest_value_for(get_property(action_item, "x")?);

    // 11. Let y be the result of getting the property y from action item.
    // 12. If y is not a Number, return error with error code invalid argument.
    // 13. Set the y property of action to y.
    let y = CssPixels::nearest_value_for(get_property(action_item, "y")?);

    Ok(Action::PointerMove(PointerMoveFields {
        duration,
        origin,
        position: CssPixelPoint::new(x, y),
        pointer: process_pointer_action_common(action_item, pointer_type)?,
    }))
}

/// https://w3c.github.io/webdriver/#dfn-process-a-pointer-action
fn process_a_pointer_action(
    parameters: PointerType,
    action_item: &JsonObject,
    actions_options: ActionsOptions,
) -> Result<Action, WebDriverError> {
    // 1. Let subtype be the result of getting a property named "type" from action item.
    // 3. Let action be an action object constructed with arguments id, "pointer", and subtype.
    // 5. Set the pointerType property of action equal to the pointerType property of parameters.
    // 9. Return success with data action.
    match get_property::<&[u8]>(action_item, "type")? {
        // 4. If subtype is "pause", let result be the result of trying to process a pause action with arguments action
        //    item, action, and actions options, and return result.
        b"pause" => process_a_pause_action(action_item),

        // 6. If subtype is "pointerUp" or "pointerDown", process a pointer up or pointer down action with arguments
        //    action item and action. If doing so results in an error, return that error.
        b"pointerUp" => process_a_pointer_up_or_pointer_down_action(action_item, parameters).map(Action::PointerUp),
        b"pointerDown" => process_a_pointer_up_or_pointer_down_action(action_item, parameters).map(Action::PointerDown),

        // 7. If subtype is "pointerMove" process a pointer move action with arguments action item, action, and actions
        //    options. If doing so results in an error, return that error.
        b"pointerMove" => process_a_pointer_move_action(action_item, parameters, actions_options),

        // 8. If subtype is "pointerCancel" process a pointer cancel action. If doing so results in an error, return
        //    that error.
        // NB: No additional properties are defined for pointerCancel.
        b"pointerCancel" => Ok(Action::PointerCancel),

        // 2. If subtype is not one of the values "pause", "pointerUp", "pointerDown", "pointerMove", or "pointerCancel",
        //    return an error with error code invalid argument.
        _ => Err(invalid_argument(
            "Property 'type' must be one of 'pause', 'pointerUp', 'pointerDown', 'pointerMove', or 'pointerCancel'",
        )),
    }
}

/// https://w3c.github.io/webdriver/#dfn-process-a-wheel-action
fn process_a_wheel_action(action_item: &JsonObject, actions_options: ActionsOptions) -> Result<Action, WebDriverError> {
    // 1. Let subtype be the result of getting a property named "type" from action item.
    // 3. Let action be an action object constructed with arguments id, "wheel", and subtype.
    match get_property::<&[u8]>(action_item, "type")? {
        // 4. If subtype is "pause", let result be the result of trying to process a pause action with arguments action
        //    item and action, and return result.
        b"pause" => return process_a_pause_action(action_item),
        b"scroll" => {}
        // 2. If subtype is not the value "pause", or "scroll", return an error with error code invalid argument.
        _ => return Err(invalid_argument("Property 'type' must be one of 'pause' or 'scroll'")),
    }

    // 5. Let duration be the result of getting a property named "duration" from action item.
    // 6. If duration is not undefined and duration is not an Integer greater than or equal to 0, return error with error
    //    code invalid argument.
    // 7. Set the duration property of action to duration.
    let duration = get_duration(action_item)?;

    // 8. Let origin be the result of getting the property origin from action item.
    // 9. If origin is undefined let origin equal "viewport".
    // 10. If origin is not equal to "viewport", or actions options' is element origin steps given origin return false,
    //     return error with error code invalid argument.
    // 11. Set the origin property of action to origin.
    let origin = actions_options
        .determine_origin(action_item)?
        .filter(|origin| !matches!(origin, Origin::Pointer))
        .ok_or_else(|| invalid_argument("Property 'origin' must be 'viewport' or an element origin"))?;

    Ok(Action::Scroll(ScrollFields {
        duration,
        origin,

        // 12. Let x be the result of getting the property x from action item.
        // 13. If x is not an Integer, return error with error code invalid argument.
        // 14. Set the x property of action to x.
        x: get_property(action_item, "x")?,

        // 15. Let y be the result of getting the property y from action item.
        // 16. If y is not an Integer, return error with error code invalid argument.
        // 17. Set the y property of action to y.
        y: get_property(action_item, "y")?,

        // 18. Let deltaX be the result of getting the property deltaX from action item.
        // 19. If deltaX is not an Integer, return error with error code invalid argument.
        // 20. Set the deltaX property of action to deltaX.
        delta_x: get_property(action_item, "deltaX")?,

        // 21. Let deltaY be the result of getting the property deltaY from action item.
        // 22. If deltaY is not an Integer, return error with error code invalid argument.
        // 23. Set the deltaY property of action to deltaY.
        delta_y: get_property(action_item, "deltaY")?,
    }))

    // 24. Return success with data action.
}

/// https://w3c.github.io/webdriver/#dfn-process-an-input-source-action-sequence
fn process_an_input_source_action_sequence(
    input_state: &mut InputState,
    action_sequence: &Json,
    actions_options: ActionsOptions,
) -> Result<Vec<ActionObject>, WebDriverError> {
    let action_sequence = object_of(action_sequence)?;

    // 1. Let type be the result of getting a property named "type" from action sequence.
    // 2. If type is not "key", "pointer", "wheel", or "none", return an error with error code invalid argument.
    let source_type = InputSourceType::from_string(get_property(action_sequence, "type")?)
        .ok_or_else(|| invalid_argument("Property 'type' must be one of 'key', 'pointer', 'wheel', or 'none'"))?;

    // 3. Let id be the result of getting the property "id" from action sequence.
    // 4. If id is undefined or is not a String, return error with error code invalid argument.
    let id: InputId = get_property::<&[u8]>(action_sequence, "id")?.into();

    // 5. If type is equal to "pointer", let parameters data be the result of getting the property "parameters" from
    //    action sequence. Then let parameters be the result of trying to process pointer parameters with argument
    //    parameters data.
    // NB: The pointer type is all that the parameters hold, and only a source of type "pointer" uses it.
    let parameters = if source_type == InputSourceType::Pointer {
        process_pointer_parameters(action_sequence.get("parameters"))?
    } else {
        PointerType::Mouse
    };

    // 6. Let source be the result of trying to get or create an input source given input state, type and id.
    let source = input_state.get_or_create_an_input_source(source_type, &id, parameters)?;

    // 7. If parameters is not undefined, then if its pointerType property is not equal to source's subtype property,
    //    return an error with error code invalid argument.
    if matches!(source, InputSource::Pointer(source) if source.subtype != parameters) {
        return Err(invalid_argument("Invalid 'pointerType' property"));
    }

    // 8. Let action items be the result of getting a property named "actions" from action sequence.
    // 9. If action items is not an Array, return error with error code invalid argument.
    let action_items = get_property::<&[Json]>(action_sequence, "actions")?;

    // 10. Let actions be a new list.
    // 11. For each action item in action items:
    // 12. Return success with data actions.
    action_items
        .iter()
        .map(|action_item| {
            // 1. If action item is not an Object return error with error code invalid argument.
            let Json::Object(action_item) = action_item else {
                return Err(invalid_argument("Property 'actions' item is not an Object"));
            };
            let action = match source_type {
                // 2. If type is "none" let action be the result of trying to process a null action with parameters id,
                //    and action item.
                InputSourceType::None => process_a_null_action(action_item),

                // 3. Otherwise, if type is "key" let action be the result of trying to process a key action with
                //    parameters id, and action item.
                InputSourceType::Key => process_a_key_action(action_item),

                // 4. Otherwise, if type is "pointer" let action be the result of trying to process a pointer action
                //    with parameters id, parameters, action item, and actions options.
                InputSourceType::Pointer => process_a_pointer_action(parameters, action_item, actions_options),

                // 5. Otherwise, if type is "wheel" let action be the result of trying to process a wheel action with
                //    parameters id, and action item, and actions options.
                InputSourceType::Wheel => process_a_wheel_action(action_item, actions_options),
            }?;

            // 6. Append action to actions.
            Ok(ActionObject { id: id.clone(), action })
        })
        .collect()
}

/// https://w3c.github.io/webdriver/#dfn-extract-an-action-sequence
pub(super) fn extract_an_action_sequence(
    input_state: &mut InputState,
    parameters: &Json,
    actions_options: ActionsOptions,
) -> Result<Vec<Vec<ActionObject>>, WebDriverError> {
    // 1. Let actions be the result of getting a property named "actions" from parameters.
    // 2. If actions is undefined or is not an Array, return error with error code invalid argument.
    let actions = get_property::<&[Json]>(object_of(parameters)?, "actions")?;

    // 3. Let actions by tick be an empty List.
    let mut actions_by_tick = Vec::new();

    // 4. For each value action sequence corresponding to an indexed property in actions:
    for action_sequence in actions {
        // 1. Let source actions be the result of trying to process an input source action sequence given input state,
        //    action sequence, and actions options.
        let source_actions = process_an_input_source_action_sequence(input_state, action_sequence, actions_options)?;

        // 2. For each action in source actions:
        // 1. Let i be the zero-based index of action in source actions.
        for (i, action) in source_actions.into_iter().enumerate() {
            // 2. If the length of actions by tick is less than i + 1, append a new List to actions by tick.
            if actions_by_tick.len() < i + 1 {
                actions_by_tick.push(Vec::new());
            }

            // 3. Append action to the List at index i in actions by tick.
            actions_by_tick[i].push(action);
        }
    }

    // 5. Return success with data actions by tick.
    Ok(actions_by_tick)
}
