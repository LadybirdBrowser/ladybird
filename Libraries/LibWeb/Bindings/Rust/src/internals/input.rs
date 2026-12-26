/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The input that tests send through Internals, straight to the page or through the UI process as the user's.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::scrolling::{
    KeyCode, MouseButton, MouseEventType, ScrollGesturePhase as PlatformScrollGesturePhase, WheelDeltaPrecision,
};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, MarkedVec, Trace, Value, Vm};
use libweb_rust::dom::bindings::focus;
use libweb_rust::html::key_input::{TextEditingCommand, TextEditingCommandType};

use crate::bindings::conversions::CppInterface;
use crate::bindings::promise::{pending_steps, run_pending_steps, wait_for_all};
use crate::bindings::world::{BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::CppDocument;
use crate::html::navigable_scrolling::{wait_for_async_scroll_operation, wait_for_wheel_scrolls};
use crate::internals::internals::{
    Internals, MouseEventThroughUIProcessOptions, MouseEventThroughUIProcessType, PendingAnswer, ScrollGesturePhase,
    WheelTicks, document, node_of, page,
};
use crate::ui_events::platform_event::{
    KEY_MODIFIER_ALT, KEY_MODIFIER_CTRL, KEY_MODIFIER_SHIFT, KEY_MODIFIER_SUPER, PointerProperties, PointerType,
};
use crate::webdriver::action_dispatch::{
    KeyInput, PointerInput, code_point_of_key, key_code_data, web_webdriver_send_key_input,
    web_webdriver_send_pointer_input,
};

unsafe extern "C" {
    /// Handles the input in the page of the document as if it came from the UI process. That of a wheel comes once the
    /// compositor has what the page changed, and the scrolls of the navigable that the compositor scrolls for it are
    /// returned, with the ID of the scroll, or null.
    fn web_internals_dispatch_pointer_input(
        document: *mut c_void,
        input: &PointerInput<'_>,
        operation_id: &mut u64,
    ) -> *mut c_void;
    /// Sends the input of a key through the UI process to its focused page.
    fn web_internals_send_key_input_through_ui_process(document: *mut c_void, input: &KeyInput<'_>);
}

fn code_points(string: &Utf16String) -> Vec<u32> {
    char::decode_utf16(string.to_utf16().iter().copied())
        .map(|character| character.map_or_else(|error| error.unpaired_surrogate().into(), u32::from))
        .collect()
}

/// The key that types the character on a keyboard that has a key for it.
fn key_code_of_character(code_point: u32) -> KeyCode {
    macro_rules! key_codes {
        ($($letter:literal $small_letter:literal $letter_key:ident)* ; $($character:literal $key:ident)*) => {
            match char::from_u32(code_point) {
                $(Some($letter | $small_letter) => KeyCode::$letter_key,)*
                $(Some($character) => KeyCode::$key,)*
                _ => KeyCode::Key_Invalid,
            }
        };
    }
    key_codes! {
        'A' 'a' Key_A 'B' 'b' Key_B 'C' 'c' Key_C 'D' 'd' Key_D 'E' 'e' Key_E 'F' 'f' Key_F 'G' 'g' Key_G
        'H' 'h' Key_H 'I' 'i' Key_I 'J' 'j' Key_J 'K' 'k' Key_K 'L' 'l' Key_L 'M' 'm' Key_M 'N' 'n' Key_N
        'O' 'o' Key_O 'P' 'p' Key_P 'Q' 'q' Key_Q 'R' 'r' Key_R 'S' 's' Key_S 'T' 't' Key_T 'U' 'u' Key_U
        'V' 'v' Key_V 'W' 'w' Key_W 'X' 'x' Key_X 'Y' 'y' Key_Y 'Z' 'z' Key_Z ;
        '\u{8}' Key_Backspace '\t' Key_Tab '\n' Key_Return ' ' Key_Space
        '0' Key_0 '1' Key_1 '2' Key_2 '3' Key_3 '4' Key_4 '5' Key_5 '6' Key_6 '7' Key_7 '8' Key_8 '9' Key_9
        '!' Key_ExclamationPoint '"' Key_DoubleQuote '#' Key_Hashtag '$' Key_Dollar '%' Key_Percent
        '&' Key_Ampersand '\'' Key_Apostrophe '(' Key_LeftParen ')' Key_RightParen '*' Key_Asterisk '+' Key_Plus
        ',' Key_Comma '-' Key_Minus '.' Key_Period '/' Key_Slash ':' Key_Colon ';' Key_Semicolon '<' Key_LessThan
        '=' Key_Equal '>' Key_GreaterThan '?' Key_QuestionMark '@' Key_AtSign '[' Key_LeftBracket
        ']' Key_RightBracket '\\' Key_Backslash '^' Key_Circumflex '_' Key_Underscore '{' Key_LeftBrace
        '}' Key_RightBrace '|' Key_Pipe '~' Key_Tilde '`' Key_Backtick
    }
}

macro_rules! named_keys {
    ($($key:ident)*) => { &[$((stringify!($key), KeyCode::$key)),*] };
}

/// The keys that have a name of more than one character, which is that of the key code.
static NAMED_KEYS: &[(&str, KeyCode)] = named_keys! {
    Key_Backspace Key_Tab Key_Return Key_LeftShift Key_RightShift Key_LeftControl Key_RightControl Key_LeftAlt
    Key_RightAlt Key_AltGr Key_PauseBreak Key_CapsLock Key_Escape Key_Space Key_PageUp Key_PageDown Key_End Key_Home
    Key_Left Key_Up Key_Right Key_Down Key_PrintScreen Key_SysRq Key_Delete Key_F1 Key_F2 Key_F3 Key_F4 Key_F5
    Key_F6 Key_F7 Key_F8 Key_F9 Key_F10 Key_F11 Key_F12 Key_F13 Key_F14 Key_F15 Key_F16 Key_F17 Key_F18 Key_F19
    Key_Insert Key_NumLock Key_ScrollLock Key_LeftSuper Key_RightSuper Key_BrowserSearch Key_BrowserFavorites
    Key_BrowserHome Key_PreviousTrack Key_BrowserBack Key_BrowserForward Key_BrowserRefresh Key_BrowserStop
    Key_VolumeDown Key_VolumeUp Key_Wake Key_Sleep Key_NextTrack Key_MediaSelect Key_Email Key_MyComputer Key_Power
    Key_Stop Key_LeftGUI Key_Mute Key_RightGUI Key_Calculator Key_Apps Key_PlayPause Key_Menu Key_Copy Key_Cut
    Key_Paste
};

fn key_code_of_name(name: &Utf16String) -> WebIdlResult<KeyCode> {
    let key = match code_points(name)[..] {
        [character] => key_code_of_character(character),
        _ => NAMED_KEYS
            .iter()
            .find(|(key, _)| key.strip_prefix("Key_").is_some_and(|key| *name == *key))
            .map_or(KeyCode::Key_Invalid, |(_, key)| *key),
    };
    if key == KeyCode::Key_Invalid {
        return Err(Exception::type_error("Unknown key name"));
    }
    Ok(key)
}

macro_rules! named_commands {
    ($($command:ident)*) => { &[$((stringify!($command), TextEditingCommandType::$command)),*] };
}

static NAMED_COMMANDS: &[(&str, TextEditingCommandType)] = named_commands! {
    MoveBackward MoveForward MoveWordBackward MoveWordForward MoveUp MoveDown MoveToBeginningOfParagraph
    MoveToEndOfParagraph MoveToBeginningOfLine MoveToEndOfLine MoveToLeftEndOfLine MoveToRightEndOfLine PageUp PageDown
    DeleteBackward DeleteForward DeleteWordBackward DeleteWordForward DeleteToEndOfParagraph
};

fn command_type_of_name(name: &Utf16String) -> WebIdlResult<TextEditingCommandType> {
    NAMED_COMMANDS
        .iter()
        .find(|(command, _)| *name == **command)
        .map(|(_, command_type)| *command_type)
        .ok_or_else(|| Exception::type_error("Unknown text editing command"))
}

/// The UIEvents::KeyModifier flag of the modifier that the key is, or none.
fn modifier_of_key(key: KeyCode) -> u32 {
    match key {
        KeyCode::Key_LeftShift | KeyCode::Key_RightShift => KEY_MODIFIER_SHIFT,
        KeyCode::Key_LeftControl | KeyCode::Key_RightControl => KEY_MODIFIER_CTRL,
        KeyCode::Key_LeftAlt | KeyCode::Key_RightAlt => KEY_MODIFIER_ALT,
        KeyCode::Key_LeftSuper | KeyCode::Key_RightSuper => KEY_MODIFIER_SUPER,
        _ => 0,
    }
}

/// The press of the key that types the code point, or of the one that WebDriver has it stand for.
/// https://w3c.github.io/webdriver/#keyboard-actions
fn key_press_of_code_point(code_point: u32, modifiers: u32) -> KeyInput<'static> {
    let special_key = key_code_data(code_point).filter(|_| (0xE000..=0xE05D).contains(&code_point));
    let input = match special_key {
        Some(data) => {
            let modifiers = modifiers | data.modifiers | modifier_of_key(data.code);
            // NB: The Return key of the main keyboard types a line break too, which WebDriver leaves to the key.
            let code_point = if data.code == KeyCode::Key_Return {
                '\n'.into()
            } else {
                code_point_of_key(code_point)
            };
            KeyInput::press(data.code, modifiers, code_point)
        }
        None => KeyInput::press(key_code_of_character(code_point), modifiers, code_point),
    };
    KeyInput {
        should_insert_text: input.code_point != 0,
        ..input
    }
}

fn send_key_input(document: &CppDocument, input: &KeyInput<'_>) {
    // SAFETY: The document is live.
    unsafe { web_webdriver_send_key_input(document.as_ptr(), input) };
}

fn point(x: f64, y: f64) -> CssPixelPoint {
    CssPixelPoint::new(CssPixels::nearest_value_for(x), CssPixels::nearest_value_for(y))
}

/// The button that MouseEvent.button names.
fn mouse_button(button: u16) -> u8 {
    match button {
        1 => MouseButton::Middle.0,
        2 => MouseButton::Secondary.0,
        _ => MouseButton::Primary.0,
    }
}

fn mouse_input(event_type: MouseEventType, x: f64, y: f64, modifiers: u16) -> PointerInput<'static> {
    PointerInput::new(event_type, point(x, y), modifiers.into())
}

fn wheel_input(
    (x, y): (f64, f64),
    delta: (f64, f64),
    precise: bool,
    scroll_gesture_phase: ScrollGesturePhase,
    ticks: WheelTicks,
    modifiers: u16,
) -> PointerInput<'static> {
    let precision = if precise {
        WheelDeltaPrecision::Precise
    } else {
        WheelDeltaPrecision::Discrete
    };
    let mut input = PointerInput::new_wheel(point(x, y), delta, precision, modifiers.into());
    if let Some(ticks) = ticks.x {
        input.wheel_tick_120ths_x = ticks * 120.0;
    }
    if let Some(ticks) = ticks.y {
        input.wheel_tick_120ths_y = ticks * 120.0;
    }
    input.scroll_gesture_phase = match scroll_gesture_phase {
        ScrollGesturePhase::None => PlatformScrollGesturePhase::None,
        ScrollGesturePhase::Ongoing => PlatformScrollGesturePhase::Ongoing,
        ScrollGesturePhase::Momentum => PlatformScrollGesturePhase::Momentum,
        ScrollGesturePhase::Ended => PlatformScrollGesturePhase::Ended,
    };
    input
}

/// The inputs that the UI process has not handled yet, and the promise that is resolved once it has.
#[derive(Trace)]
struct UnhandledInputs {
    #[gc(untraced)]
    count: Cell<usize>,
    answer: PendingAnswer,
}

static UNHANDLED_INPUTS_CLASS: EmbedderClass<UnhandledInputs> = EmbedderClass::new("UnhandledInputs");

impl EmbedderValue for UnhandledInputs {
    const CLASS: &'static EmbedderClass<Self> = &UNHANDLED_INPUTS_CLASS;
}

impl Internals {
    /// Handles the input in the page, and returns the scrolls that the compositor makes a scroll for it in, if any, with
    /// the ID of that scroll.
    fn dispatch_pointer_input(cx: &BrandedCallContext<'_>, input: &PointerInput<'_>) -> Option<(NonNull<c_void>, u64)> {
        let mut operation_id = 0;
        // SAFETY: The document is live.
        let scrolling =
            unsafe { web_internals_dispatch_pointer_input(document(cx).as_ptr(), input, &mut operation_id) };
        Some((NonNull::new(scrolling)?, operation_id))
    }

    /// Sends the inputs, whose positions are in the viewport of the document, through the UI process as it sends the
    /// user's, and resolves the promise once the UI has handled every one of them.
    fn send_through_ui_process<const N: usize>(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        inputs: [PointerInput<'_>; N],
    ) -> WebIdlResult<()> {
        self.synchronize_compositor(cx)?;
        let unhandled = UNHANDLED_INPUTS_CLASS.allocate(cx.vm(), |_| UnhandledInputs {
            count: Cell::new(N),
            answer: PendingAnswer::of_operation(cx, promise),
        });
        for mut input in inputs {
            input.is_in_viewport_of_document = true;
            let on_handled = pending_steps(
                cx.vm(),
                unhandled,
                |vm, unhandled: Gc<EmbedderCell<UnhandledInputs>>| {
                    unhandled.count.update(|count| count - 1);
                    if unhandled.count.get() == 0 {
                        unhandled.answer.resolve(vm, Value::UNDEFINED);
                    }
                },
            );
            // SAFETY: The document and the cell of the steps are live.
            unsafe {
                web_webdriver_send_pointer_input(document(cx).as_ptr(), &input, on_handled, run_pending_steps);
            }
        }
        Ok(())
    }

    pub(crate) fn send_text(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        text: Utf16String,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        focus(cx, node_of(&target), false, None);
        for code_point in code_points(&text) {
            let press = key_press_of_code_point(code_point, modifiers.into());
            send_key_input(&document(cx), &press);
            send_key_input(&document(cx), &press.release());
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
        let command_type = command_type_of_name(&command_name)?;
        focus(cx, node_of(&target), false, None);
        let command = TextEditingCommand {
            command_type,
            extend_selection,
        };
        let input = KeyInput {
            editing_command: Some(&command),
            has_editing_binding: true,
            ..KeyInput::press(KeyCode::Key_A, KEY_MODIFIER_CTRL, 'a'.into())
        };
        send_key_input(&document(cx), &input);
        Ok(())
    }

    pub(crate) fn send_key(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        key_name: Utf16String,
        modifiers: u16,
        repeat_count: u32,
    ) -> WebIdlResult<()> {
        if repeat_count == 0 {
            return Ok(());
        }
        let mut press = KeyInput::press(key_code_of_name(&key_name)?, modifiers.into(), 0);
        focus(cx, node_of(&target), false, None);
        for _ in 0..repeat_count {
            send_key_input(&document(cx), &press);
            press.repeat = true;
        }
        send_key_input(&document(cx), &press.release());
        Ok(())
    }

    pub(crate) fn send_key_at_position(
        &self,
        cx: &BrandedCallContext<'_>,
        target: CppInterface,
        position_key_name: Utf16String,
        character: Utf16String,
        modifiers: u16,
        unmodified_character: Utf16String,
    ) -> WebIdlResult<()> {
        let physical_key = key_code_of_name(&position_key_name)?;
        let character = code_points(&character).first().copied().unwrap_or(0);
        let unmodified_character = code_points(&unmodified_character).first().copied().unwrap_or(0);
        // NB: With Ctrl, a letter key types the control character for that letter, as the UI reports it.
        let code_point = match u8::try_from(character) {
            Ok(letter) if u32::from(modifiers) & KEY_MODIFIER_CTRL != 0 && letter.is_ascii_alphabetic() => {
                (letter.to_ascii_uppercase() - b'@').into()
            }
            _ => character,
        };
        focus(cx, node_of(&target), false, None);
        let press = KeyInput {
            physical_key,
            unmodified_key: key_code_of_character(unmodified_character),
            ..KeyInput::press(key_code_of_character(character), modifiers.into(), code_point)
        };
        send_key_input(&document(cx), &press);
        send_key_input(&document(cx), &press.release());
        Ok(())
    }

    pub(crate) fn commit_text(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        let press = KeyInput {
            should_insert_text: true,
            ..KeyInput::press(KeyCode::Key_Return, 0, '\r'.into())
        };
        send_key_input(&document(cx), &press);
        Ok(())
    }

    fn send_key_through_the_ui_process(cx: &BrandedCallContext<'_>, press: KeyInput<'_>) {
        for input in [&press, &press.release()] {
            // SAFETY: The document is live.
            unsafe { web_internals_send_key_input_through_ui_process(document(cx).as_ptr(), input) };
        }
    }

    pub(crate) fn send_text_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        text: Utf16String,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        self.synchronize_compositor(cx)?;
        for code_point in code_points(&text) {
            let press = KeyInput {
                should_insert_text: true,
                ..KeyInput::press(key_code_of_character(code_point), modifiers.into(), code_point)
            };
            Self::send_key_through_the_ui_process(cx, press);
        }
        Ok(())
    }

    pub(crate) fn send_key_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        key_name: Utf16String,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        let key = key_code_of_name(&key_name)?;
        self.synchronize_compositor(cx)?;
        Self::send_key_through_the_ui_process(cx, KeyInput::press(key, modifiers.into(), 0));
        Ok(())
    }

    pub(crate) fn send_text_editing_key_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        key_name: Utf16String,
        command_name: Option<Utf16String>,
    ) -> WebIdlResult<()> {
        let key = key_code_of_name(&key_name)?;
        let command = match command_name {
            Some(name) => Some(TextEditingCommand {
                command_type: command_type_of_name(&name)?,
                extend_selection: false,
            }),
            None => None,
        };
        self.synchronize_compositor(cx)?;
        let press = KeyInput {
            editing_command: command.as_ref(),
            has_editing_binding: true,
            ..KeyInput::press(key, KEY_MODIFIER_CTRL, 0)
        };
        Self::send_key_through_the_ui_process(cx, press);
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn mouse_down(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
        buttons: Option<u16>,
    ) -> WebIdlResult<()> {
        let button = mouse_button(button);
        let input = PointerInput {
            button,
            buttons: buttons.map_or(button, |buttons| buttons as u8),
            click_count: click_count.into(),
            ..mouse_input(MouseEventType::MouseDown, x, y, modifiers)
        };
        Self::dispatch_pointer_input(cx, &input);
        Ok(())
    }

    pub(crate) fn mouse_up(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        button: u16,
        modifiers: u16,
        buttons: u16,
    ) -> WebIdlResult<()> {
        let input = PointerInput {
            button: mouse_button(button),
            buttons: buttons as u8,
            ..mouse_input(MouseEventType::MouseUp, x, y, modifiers)
        };
        Self::dispatch_pointer_input(cx, &input);
        Ok(())
    }

    pub(crate) fn mouse_move(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        modifiers: u16,
        buttons: u16,
    ) -> WebIdlResult<()> {
        let input = PointerInput {
            buttons: buttons as u8,
            ..mouse_input(MouseEventType::MouseMove, x, y, modifiers)
        };
        Self::dispatch_pointer_input(cx, &input);
        Ok(())
    }

    pub(crate) fn mouse_leave(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        Self::dispatch_pointer_input(cx, &mouse_input(MouseEventType::MouseLeave, 0.0, 0.0, 0));
        Ok(())
    }

    pub(crate) fn mouse_cancel(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        Self::dispatch_pointer_input(cx, &mouse_input(MouseEventType::MouseCancel, 0.0, 0.0, 0));
        Ok(())
    }

    pub(crate) fn click(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        self.click_and_hold(cx, x, y, click_count, button, modifiers)?;
        self.mouse_up(cx, x, y, button, modifiers, 0)
    }

    pub(crate) fn click_and_hold(
        &self,
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        click_count: u16,
        button: u16,
        modifiers: u16,
    ) -> WebIdlResult<()> {
        self.mouse_down(cx, x, y, click_count, button, modifiers, None)
    }

    pub(crate) fn click_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        x: f64,
        y: f64,
    ) -> WebIdlResult<()> {
        let input = |event_type, buttons| PointerInput {
            button: MouseButton::Primary.0,
            buttons,
            click_count: 1,
            ..mouse_input(event_type, x, y, 0)
        };
        let press = input(MouseEventType::MouseDown, MouseButton::Primary.0);
        let release = input(MouseEventType::MouseUp, 0);
        self.send_through_ui_process(cx, promise, [press, release])
    }

    pub(crate) fn mouse_event_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        r#type: MouseEventThroughUIProcessType,
        x: f64,
        y: f64,
        options: MouseEventThroughUIProcessOptions,
    ) -> WebIdlResult<()> {
        let event_type = match r#type {
            MouseEventThroughUIProcessType::Mousedown => MouseEventType::MouseDown,
            MouseEventThroughUIProcessType::Mouseup => MouseEventType::MouseUp,
            MouseEventThroughUIProcessType::Mousemove => MouseEventType::MouseMove,
            MouseEventThroughUIProcessType::Mouseleave => MouseEventType::MouseLeave,
        };
        let button = mouse_button(options.button);
        let mut input = PointerInput {
            button,
            buttons: match options.buttons {
                Some(buttons) => buttons as u8,
                None if event_type == MouseEventType::MouseDown => button,
                None => 0,
            },
            click_count: options.click_count.into(),
            locked_pointer_movement: options.locked_pointer_movement.as_ref(),
            ..mouse_input(event_type, x, y, options.modifiers)
        };
        let pointer_type = options
            .pointer
            .as_ref()
            .and_then(|pointer| match &pointer.pointer_type {
                name if *name == "pen" => Some(PointerType::Pen),
                name if *name == "touch" => Some(PointerType::Touch),
                _ => None,
            });
        if let Some(pointer) = &options.pointer
            && let Some(pointer_type) = pointer_type
        {
            input.properties = PointerProperties {
                pointer_id: pointer.pointer_id,
                pointer_type,
                width: pointer.width,
                height: pointer.height,
                pressure: pointer.pressure.into(),
                tangential_pressure: pointer.tangential_pressure.into(),
                tilt_x: pointer.tilt_x.unwrap_or(0),
                tilt_y: pointer.tilt_y.unwrap_or(0),
                twist: pointer.twist,
                altitude_angle: pointer
                    .altitude_angle
                    .unwrap_or(PointerProperties::OF_MOUSE.altitude_angle),
                azimuth_angle: pointer.azimuth_angle.unwrap_or(0.0),
            };
        }
        self.send_through_ui_process(cx, promise, [input])
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn wheel_through_ui_process(
        &self,
        cx: &BrandedCallContext<'_>,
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
        let input = wheel_input(
            (x, y),
            (delta_x, delta_y),
            precise,
            scroll_gesture_phase,
            ticks,
            modifiers,
        );
        self.send_through_ui_process(cx, promise, [input])
    }

    #[allow(clippy::too_many_arguments, reason = "the IDL operation has these arguments")]
    pub(crate) fn wheel(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
        precise: bool,
        scroll_gesture_phase: ScrollGesturePhase,
        ticks: WheelTicks,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let input = wheel_input((x, y), (delta_x, delta_y), precise, scroll_gesture_phase, ticks, 0);
        let scroll = Self::dispatch_pointer_input(cx, &input);
        let hosted_documents = page(cx).hosted_documents(vm);
        if let Some((scrolling, operation_id)) = scroll {
            wait_for_async_scroll_operation(vm, &hosted_documents.values(), scrolling, operation_id, promise);
            return Ok(());
        }

        let promises = MarkedVec::new(vm);
        for hosted_document in hosted_documents.values().iter() {
            wait_for_wheel_scrolls(hosted_document, &mut |promise| promises.push(promise.raw()));
        }
        let answer = PendingAnswer::of_operation(cx, promise);
        let resolve = |vm: &Vm, answer: PendingAnswer| answer.resolve(vm, Value::UNDEFINED);
        wait_for_all(
            vm,
            answer.realm(),
            &promises.values(),
            answer,
            resolve,
            |vm, answer, _| {
                answer.resolve(vm, Value::UNDEFINED);
            },
        );
        Ok(())
    }
}
