/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The input state and the input sources of WebDriver, https://w3c.github.io/webdriver/#input-state

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use ak::Utf16String;
use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};

use crate::ui_events::platform_event::{
    KEY_MODIFIER_ALT, KEY_MODIFIER_CTRL, KEY_MODIFIER_SHIFT, KEY_MODIFIER_SUPER, PointerType,
};
use crate::webdriver::action_objects::{Action, ActionObject, PointerFields, PointerUpDownFields};
use crate::webdriver::json::{ErrorCode, Json, JsonObject, WebDriverError};
use crate::webdriver::properties::invalid_argument;

/// The id of an input source.
pub(super) type InputId = Rc<[u8]>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputSourceType {
    None,
    Key,
    Pointer,
    Wheel,
}

impl InputSourceType {
    pub(super) fn from_string(string: &[u8]) -> Option<Self> {
        Some(match string {
            b"none" => Self::None,
            b"key" => Self::Key,
            b"pointer" => Self::Pointer,
            b"wheel" => Self::Wheel,
            _ => return None,
        })
    }
}

pub(super) fn pointer_type_from_string(string: &[u8]) -> Option<PointerType> {
    Some(match string {
        b"mouse" => PointerType::Mouse,
        b"pen" => PointerType::Pen,
        b"touch" => PointerType::Touch,
        _ => return None,
    })
}

/// https://w3c.github.io/webdriver/#dfn-key-input-source
#[derive(Default)]
pub(super) struct KeyInputSource {
    pub(super) pressed: HashSet<Cow<'static, str>>,
    pub(super) alt: bool,
    pub(super) ctrl: bool,
    pub(super) meta: bool,
    pub(super) shift: bool,
}

/// https://w3c.github.io/webdriver/#dfn-pointer-input-source
pub(super) struct PointerInputSource {
    pub(super) subtype: PointerType,
    pub(super) pointer_id: u32,
    /// UIEvents::MouseButton flags.
    pub(super) pressed: u32,
    pub(super) position: CssPixelPoint,

    // A press of the same button, at the same place, soon after the last release continues that release's click
    // sequence. Each press's click count is kept by its button number until its release, which carries the same count.
    pub(super) pressed_click_counts: [i32; 5],
    pub(super) last_release_click_count: i32,
    pub(super) last_released_button: u32,
    pub(super) last_release_position: CssPixelPoint,
    pub(super) last_release_time: MonotonicTime,
}

/// https://w3c.github.io/webdriver/#dfn-input-source
pub(super) enum InputSource {
    /// https://w3c.github.io/webdriver/#dfn-null-input-source
    Null,
    Key(KeyInputSource),
    Pointer(PointerInputSource),
    /// https://w3c.github.io/webdriver/#dfn-wheel-input-source
    Wheel,
}

impl InputSource {
    fn source_type(&self) -> InputSourceType {
        match self {
            Self::Null => InputSourceType::None,
            Self::Key(_) => InputSourceType::Key,
            Self::Pointer(_) => InputSourceType::Pointer,
            Self::Wheel => InputSourceType::Wheel,
        }
    }
}

/// https://w3c.github.io/webdriver/#dfn-global-key-state
// NB: The state has no pressed item, which nothing reads.
#[derive(Clone, Copy, Default)]
pub(super) struct GlobalKeyState {
    alt_key: bool,
    ctrl_key: bool,
    meta_key: bool,
    shift_key: bool,
}

impl GlobalKeyState {
    /// The UIEvents::KeyModifier flags.
    pub(super) fn modifiers(self) -> u32 {
        [
            (self.ctrl_key, KEY_MODIFIER_CTRL),
            (self.shift_key, KEY_MODIFIER_SHIFT),
            (self.alt_key, KEY_MODIFIER_ALT),
            (self.meta_key, KEY_MODIFIER_SUPER),
        ]
        .iter()
        .filter(|(is_down, _)| *is_down)
        .fold(0, |modifiers, (_, modifier)| modifiers | modifier)
    }
}

/// https://w3c.github.io/webdriver/#dfn-input-state
#[derive(Default)]
pub(super) struct InputState {
    /// https://w3c.github.io/webdriver/#dfn-input-state-map
    input_state_map: HashMap<InputId, InputSource>,
    /// https://w3c.github.io/webdriver/#dfn-input-cancel-list
    pub(super) input_cancel_list: Vec<ActionObject>,
    /// https://w3c.github.io/webdriver/#dfn-actions-queue
    pub(super) actions_queue: VecDeque<Utf16String>,
}

impl InputState {
    /// https://w3c.github.io/webdriver/#dfn-get-a-pointer-id
    fn get_pointer_id(&self, subtype: PointerType) -> u32 {
        // 1. Let minimum id be 0 if subtype is "mouse", or 2 otherwise.
        let minimum_id = if subtype == PointerType::Mouse { 0 } else { 2 };

        // 2. Let pointer ids be an empty set.
        // 3. Let sources be the result of getting the values with input state's input state map.
        // 4. For each source in sources:
        let pointer_ids: HashSet<u32> = self
            .input_state_map
            .values()
            .filter_map(|source| match source {
                // 1. If source is a pointer input source, append source's pointerId to pointer ids.
                InputSource::Pointer(source) => Some(source.pointer_id),
                _ => None,
            })
            .collect();

        // 5. Return the smallest integer that is greater than or equal to minimum id and that is not contained in
        //    pointer ids.
        (minimum_id..)
            .find(|id| !pointer_ids.contains(id))
            .expect("there are fewer pointers than integers")
    }

    /// https://w3c.github.io/webdriver/#dfn-create-a-pointer-input-source
    fn create_a_pointer_input_source(&self, subtype: PointerType) -> PointerInputSource {
        // To create a pointer input source object given input state, and subtype, return a new pointer input source with
        // subtype set to subtype, pointerId set to get a pointer id with input state and subtype, and the other items
        // set to their default values.
        PointerInputSource {
            subtype,
            pointer_id: self.get_pointer_id(subtype),
            pressed: 0,
            position: CssPixelPoint::default(),
            pressed_click_counts: [0; 5],
            last_release_click_count: 0,
            last_released_button: 0,
            last_release_position: CssPixelPoint::default(),
            last_release_time: MonotonicTime::now_coarse(),
        }
    }

    /// https://w3c.github.io/webdriver/#dfn-create-an-input-source
    pub(super) fn create_an_input_source(&self, source_type: InputSourceType, subtype: PointerType) -> InputSource {
        // Run the substeps matching the first matching value of type:
        match source_type {
            // "none"
            //     Let source be the result of create a null input source.
            InputSourceType::None => InputSource::Null,
            // "key"
            //     Let source be the result of create a key input source.
            InputSourceType::Key => InputSource::Key(KeyInputSource::default()),
            // "pointer"
            //     Let source be the result of create a pointer input source with input state and subtype.
            InputSourceType::Pointer => InputSource::Pointer(self.create_a_pointer_input_source(subtype)),
            // "wheel"
            //     Let source be the result of create a wheel input source.
            InputSourceType::Wheel => InputSource::Wheel,
        }
        // Otherwise:
        //     Return error with error code invalid argument.
        // NB: The callers return that error as they parse the type.
    }

    /// https://w3c.github.io/webdriver/#dfn-add-an-input-source
    pub(super) fn add_an_input_source(&mut self, input_id: InputId, source: InputSource) {
        // 1. Let input state map be input state's input state map.
        // 2. Set input state map[input id] to source.
        self.input_state_map.insert(input_id, source);
    }

    /// https://w3c.github.io/webdriver/#dfn-remove-an-input-source
    pub(super) fn remove_an_input_source(&mut self, input_id: &[u8]) {
        // 1. Assert: None of the items in input state's input cancel list has id equal to input id.
        // FIXME: Spec issue: This assertion cannot be correct. For example, when Element Click is executed, the initial
        //        pointer down action will append a pointer up action to the input cancel list, and the input cancel list
        //        is never subsequently cleared. So instead of performing this assertion, we remove any action from the
        //        input cancel list with the provided input ID.
        //        https://github.com/w3c/webdriver/issues/1809
        self.input_cancel_list.retain(|action| *action.id != *input_id);

        // 2. Let input state map be input state's input state map.
        // 3. Remove input state map[input id].
        self.input_state_map.remove(input_id);
    }

    /// https://w3c.github.io/webdriver/#dfn-get-an-input-source
    pub(super) fn get_an_input_source(&mut self, input_id: &[u8]) -> Option<&mut InputSource> {
        // 1. Let input state map be input state's input state map.
        // 2. If input state map[input id] exists, return input state map[input id].
        // 3. Return undefined.
        self.input_state_map.get_mut(input_id)
    }

    /// https://w3c.github.io/webdriver/#dfn-get-or-create-an-input-source
    pub(super) fn get_or_create_an_input_source(
        &mut self,
        source_type: InputSourceType,
        input_id: &InputId,
        subtype: PointerType,
    ) -> Result<&InputSource, WebDriverError> {
        // 1. Let source be get an input source with input state and input id.
        match self.input_state_map.get(input_id) {
            // 2. If source is not undefined and source's type is not equal to type, or source is a pointer input source,
            //    return error with error code invalid argument.
            // FIXME: Spec issue: It does not make sense to check if "source is a pointer input source". This would
            //        errantly prevent the ability to perform two pointer actions in a row.
            //        https://github.com/w3c/webdriver/issues/1810
            Some(source) if source.source_type() != source_type => {
                return Err(invalid_argument(
                    "Property 'type' does not match existing input source type",
                ));
            }
            Some(_) => {}
            // 3. If source is undefined, set source to the result of trying to create an input source with input state
            //    and type.
            // FIXME: Spec issue: The spec doesn't say to add the source to the input state map, but it is explicitly
            //        expected when we reach the `dispatch tick actions` AO.
            //        https://github.com/w3c/webdriver/issues/1810
            None => {
                let source = self.create_an_input_source(source_type, subtype);
                self.input_state_map.insert(input_id.clone(), source);
            }
        }

        // 4. Return success with data source.
        Ok(&self.input_state_map[input_id])
    }

    /// https://w3c.github.io/webdriver/#dfn-get-the-global-key-state
    pub(super) fn get_the_global_key_state(&self) -> GlobalKeyState {
        // 1. Let input state map be input state's input state map.
        // 2. Let sources be the result of getting the values with input state map.
        // 3. Let key state be a new global key state with pressed set to an empty set, altKey, ctrlKey, metaKey, and
        //    shiftKey set to false.
        let mut key_state = GlobalKeyState::default();

        // 4. For each source in sources:
        for source in self.input_state_map.values() {
            // 1. If source is not a key input source, continue to the first step of this loop.
            let InputSource::Key(source) = source else {
                continue;
            };

            // 2. Set key state's pressed item to the union of its current value and source's pressed item.
            // 3. If source's alt item is true, set key state's altKey item to true.
            key_state.alt_key |= source.alt;

            // 4. If source's ctrl item is true, set key state's ctrlKey item to true.
            key_state.ctrl_key |= source.ctrl;

            // 5. If source's meta item is true, set key state's metaKey item to true.
            key_state.meta_key |= source.meta;

            // 6. If source's shift item is true, set key state's shiftKey item to true.
            key_state.shift_key |= source.shift;
        }

        // 5. Return key state.
        key_state
    }
}

// NB: The browser treats the snapshot of an input state as opaque. Sources carry their type and state; cancellation
//     records carry an id, a type (key or pointer), and the fields of the corresponding keyUp or pointerUp action.
//     Pointer positions use raw CSS fixed-point values so that moving between processes does not round their
//     coordinates.

fn pointer_type_name(pointer_type: PointerType) -> Json {
    Json::string(match pointer_type {
        PointerType::Mouse => "mouse",
        PointerType::Pen => "pen",
        PointerType::Touch => "touch",
    })
}

fn object<const N: usize>(members: [(&str, Json); N]) -> JsonObject {
    JsonObject(
        members
            .into_iter()
            .map(|(key, value)| (key.as_bytes().to_vec(), value))
            .collect(),
    )
}

fn serialize_source(id: &InputId, source: &InputSource) -> Json {
    let id = Json::String(id.to_vec());
    Json::Object(match source {
        InputSource::Null => object([("id", id), ("type", Json::string("none"))]),
        InputSource::Wheel => object([("id", id), ("type", Json::string("wheel"))]),
        InputSource::Key(key) => object([
            ("id", id),
            ("type", Json::string("key")),
            (
                "pressed",
                Json::Array(key.pressed.iter().map(|key| Json::string(key)).collect()),
            ),
            ("alt", Json::Boolean(key.alt)),
            ("ctrl", Json::Boolean(key.ctrl)),
            ("meta", Json::Boolean(key.meta)),
            ("shift", Json::Boolean(key.shift)),
        ]),
        InputSource::Pointer(pointer) => object([
            ("id", id),
            ("type", Json::string("pointer")),
            ("pointerType", pointer_type_name(pointer.subtype)),
            ("pointerId", Json::Integer(pointer.pointer_id.into())),
            ("pressed", Json::Integer(pointer.pressed.into())),
            ("x", Json::Integer(pointer.position.x.raw_value().into())),
            ("y", Json::Integer(pointer.position.y.raw_value().into())),
            (
                "pressedClickCounts",
                Json::Array(
                    pointer
                        .pressed_click_counts
                        .map(|count| Json::Integer(count.into()))
                        .into(),
                ),
            ),
            (
                "lastReleaseClickCount",
                Json::Integer(pointer.last_release_click_count.into()),
            ),
            ("lastReleasedButton", Json::Integer(pointer.last_released_button.into())),
            (
                "lastReleaseX",
                Json::Integer(pointer.last_release_position.x.raw_value().into()),
            ),
            (
                "lastReleaseY",
                Json::Integer(pointer.last_release_position.y.raw_value().into()),
            ),
            (
                "lastReleaseTime",
                Json::Integer(pointer.last_release_time.nanoseconds()),
            ),
        ]),
    })
}

fn serialize_cancellation(action: &ActionObject) -> Json {
    let id = Json::String(action.id.to_vec());
    Json::Object(match &action.action {
        Action::KeyUp { value } => object([
            ("id", id),
            ("type", Json::string("key")),
            ("value", Json::Integer((*value).into())),
        ]),
        Action::PointerUp(PointerUpDownFields { button, pointer }) => {
            let mut object = object([
                ("id", id),
                ("type", Json::string("pointer")),
                ("pointerType", pointer_type_name(pointer.pointer_type)),
                ("button", Json::Integer((*button).into())),
            ]);
            let optional_fields = [
                ("width", pointer.width.map(Json::Number)),
                ("height", pointer.height.map(Json::Number)),
                ("pressure", pointer.pressure.map(Json::Number)),
                ("tangentialPressure", pointer.tangential_pressure.map(Json::Number)),
                ("tiltX", pointer.tilt_x.map(|tilt| Json::Integer(tilt.into()))),
                ("tiltY", pointer.tilt_y.map(|tilt| Json::Integer(tilt.into()))),
                ("twist", pointer.twist.map(|twist| Json::Integer(twist.into()))),
                ("altitudeAngle", pointer.altitude_angle.map(Json::Number)),
                ("azimuthAngle", pointer.azimuth_angle.map(Json::Number)),
            ];
            for (name, value) in optional_fields {
                if let Some(value) = value {
                    object.set(name, value);
                }
            }
            object
        }
        _ => unreachable!("only the releases of keys and buttons are in the input cancel list"),
    })
}

fn integer<T: TryFrom<i64>>(value: Option<&Json>) -> Option<T> {
    T::try_from(value?.as_integer()?).ok()
}

fn boolean(value: Option<&Json>) -> Option<bool> {
    match value? {
        Json::Boolean(boolean) => Some(*boolean),
        _ => None,
    }
}

fn array(value: Option<&Json>) -> Option<&[Json]> {
    match value? {
        Json::Array(items) => Some(items),
        _ => None,
    }
}

/// A field that a cancellation record may leave out, or none if the record holds something else than such a field.
fn optional_field<T>(value: Option<&Json>, parse: impl FnOnce(Option<&Json>) -> Option<T>) -> Option<Option<T>> {
    if value.is_none() {
        return Some(None);
    }
    parse(value).map(Some)
}

fn restore_source(restored: &InputState, object: &JsonObject) -> Option<InputSource> {
    Some(match object.get_string("type")? {
        b"none" => InputSource::Null,
        b"wheel" => InputSource::Wheel,
        b"key" => InputSource::Key(KeyInputSource {
            pressed: array(object.get("pressed"))?
                .iter()
                .map(|key| match key {
                    Json::String(key) => String::from_utf8(key.clone()).ok().map(Cow::Owned),
                    _ => None,
                })
                .collect::<Option<_>>()?,
            alt: boolean(object.get("alt"))?,
            ctrl: boolean(object.get("ctrl"))?,
            meta: boolean(object.get("meta"))?,
            shift: boolean(object.get("shift"))?,
        }),
        b"pointer" => {
            let subtype = pointer_type_from_string(object.get_string("pointerType")?)?;
            let buttons = |name| integer::<u32>(object.get(name)).filter(|buttons| *buttons <= 31);
            let position = |x, y| {
                Some(CssPixelPoint::new(
                    CssPixels::from_raw(integer(object.get(x))?),
                    CssPixels::from_raw(integer(object.get(y))?),
                ))
            };
            let mut source = restored.create_a_pointer_input_source(subtype);
            let pressed_click_counts = array(object.get("pressedClickCounts"))?;
            if pressed_click_counts.len() != source.pressed_click_counts.len() {
                return None;
            }
            for (count, value) in source.pressed_click_counts.iter_mut().zip(pressed_click_counts) {
                *count = integer(Some(value))?;
            }
            InputSource::Pointer(PointerInputSource {
                pointer_id: integer(object.get("pointerId"))?,
                pressed: buttons("pressed")?,
                position: position("x", "y")?,
                last_release_click_count: integer(object.get("lastReleaseClickCount"))?,
                last_released_button: buttons("lastReleasedButton")?,
                last_release_position: position("lastReleaseX", "lastReleaseY")?,
                last_release_time: MonotonicTime::from_nanoseconds(integer(object.get("lastReleaseTime"))?),
                ..source
            })
        }
        _ => return None,
    })
}

fn restore_cancellation(object: &JsonObject) -> Option<Action> {
    // NB: Classic commands can remove a temporary source while its cancellation record remains in the list.
    Some(match object.get_string("type")? {
        b"key" => Action::KeyUp {
            value: integer(object.get("value"))?,
        },
        b"pointer" => {
            let number = |name| {
                optional_field(object.get(name), |value| {
                    value?.as_number().filter(|number| number.is_finite())
                })
            };
            Action::PointerUp(PointerUpDownFields {
                button: integer(object.get("button")).filter(|button| [0, 1, 2, 4, 8, 16].contains(button))?,
                pointer: PointerFields {
                    pointer_type: pointer_type_from_string(object.get_string("pointerType")?)?,
                    width: number("width")?,
                    height: number("height")?,
                    pressure: number("pressure")?,
                    tangential_pressure: number("tangentialPressure")?,
                    tilt_x: optional_field(object.get("tiltX"), integer)?,
                    tilt_y: optional_field(object.get("tiltY"), integer)?,
                    twist: optional_field(object.get("twist"), integer)?,
                    altitude_angle: number("altitudeAngle")?,
                    azimuth_angle: number("azimuthAngle")?,
                },
            })
        }
        _ => return None,
    })
}

impl InputState {
    /// The snapshot of the sources and cancellation records, never of live action queue tokens, which a command takes
    /// from process to process.
    pub(super) fn serialize(&self) -> Json {
        let sources = self
            .input_state_map
            .iter()
            .map(|(id, source)| serialize_source(id, source));
        let cancel = self.input_cancel_list.iter().map(serialize_cancellation);
        Json::Object(object([
            ("sources", Json::Array(sources.collect())),
            ("cancel", Json::Array(cancel.collect())),
        ]))
    }

    pub(super) fn restore(&mut self, snapshot: &Json) -> Result<(), WebDriverError> {
        if !self.actions_queue.is_empty() {
            let message = "Cannot restore input state during action dispatch";
            return Err(WebDriverError::new(ErrorCode::UnknownError, message));
        }
        let restored = Self::of_snapshot(snapshot)
            .ok_or_else(|| WebDriverError::new(ErrorCode::UnknownError, "Invalid internal input state snapshot"))?;
        self.input_state_map = restored.input_state_map;
        self.input_cancel_list = restored.input_cancel_list;
        Ok(())
    }

    fn of_snapshot(snapshot: &Json) -> Option<Self> {
        let mut restored = Self::default();
        let snapshot = match snapshot {
            Json::Null => return Some(restored),
            Json::Object(snapshot) => snapshot,
            _ => return None,
        };
        for value in array(snapshot.get("sources"))? {
            let Json::Object(object) = value else {
                return None;
            };
            let source = restore_source(&restored, object)?;
            let id = object.get_string("id")?.into();
            if restored.input_state_map.insert(id, source).is_some() {
                return None;
            }
        }
        for value in array(snapshot.get("cancel"))? {
            let Json::Object(object) = value else {
                return None;
            };
            restored.input_cancel_list.push(ActionObject {
                id: object.get_string("id")?.into(),
                action: restore_cancellation(object)?,
            });
        }
        Some(restored)
    }
}
