/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The handling of the keys the user presses, as the event handler of a navigable runs it: the key events it fires, the
//! elements that Space and Enter activate, the beforeinput, textInput and input events of typing and deleting, and the
//! default actions of the keys, from moving the caret of a text control to closing a dialog.
//!
//! The pointers of the navigable, see Bindings/Rust/src/page/pointers, call in once for each key, and the steps call back
//! through the hooks of `KeyInputHooks` for what they, the scrolls of the navigable and C++ keep. The steps read the
//! `KeyInputState` again after each event, whose listeners may have changed it.

use crate::dom::entry_node::EntryNode;
use crate::dom::entry_node::LentNode;
use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::character_types::is_ascii_space;

use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;

use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::dom::bindings;
use crate::dom::cssom_view::document_element;
use crate::dom::dispatch;
use crate::dom::dispatch::{
    DispatchOutcome, PlatformInputEvent, PlatformKeyboardEvent, UserInputEventType, create_beforeinput_event,
    create_keyboard_event, create_text_input_event, fire_user_input_event,
};
use crate::dom::document::is_fully_active;
use crate::dom::editability::{editing_host, is_editable_or_editing_host};
use crate::dom::element_core::{
    INPUT_TYPE_STATE_NUMBER, INPUT_TYPE_STATE_PASSWORD, INPUT_TYPE_STATE_RADIO_BUTTON, INPUT_TYPE_STATE_RANGE,
};
use crate::dom::fullscreen::fullscreen_element;
use crate::dom::hooks::{self, DIRECTIONALITY_LTR, SelectStep};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_STYLE_EDITING_FOLLOWS_CARET;
use crate::dom::node_ref::{NodeRef, NullableNodeRef, RawNullableNodeRef};
use crate::dom::prefix::{CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY, CONTENT_EDITABLE_STATE_TRUE};
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::editing::algorithms::{is_br, is_text};
use crate::editing::clipboard::{sanitize_clipboard_html, selected_html, selected_text};
use crate::editing::command_table::EditingCommand;
use crate::editing::deletion::backspace_start;
use crate::editing::exec_command::{insert_text_for_the_user, is_mutable, run_user_edit};
use crate::editing::history::{HistoryAction, perform_history_action};
use crate::editing::writing_suggestions;
use crate::html::body::body_element;
use crate::html::close_watcher::process_close_watchers;
use crate::html::data_list_suggestions;
use crate::html::date_time_fields::{self, DateTimeFieldKey};
use crate::html::directionality::directionality;
use crate::html::focus::{
    FocusChange, FocusTrigger, RequestedFocusVisibility, ScrollIntoViewOnFocus, SequentialFocusDirection, focused_area,
    keyboard_activation_target, navigate_focus_sequentially, radio_button_group_neighbor, run_focusing_steps,
};
use crate::html::input_activation;
use crate::html::input_interaction::{self, step_for_range_key, step_for_user_interaction};
use crate::html::input_state::{self, INPUT_FACT_HAS_DATE_PICKER, INPUT_FACT_HAS_SELECTABLE_TEXT};
use crate::html::key_input_hooks::{active_document, clipboard_hooks, pointers_hooks, pressed_activation_target};
use crate::html::media_controls;
use crate::html::navigable_container::container_of_node_navigable;
use crate::html::select_rendering::{self, DropDownKey, ListBoxKey};
use crate::html::text_control::{self, SELECTION_DIRECTION_NONE, SelectionSource, is_text_control, text_control_core};
use crate::html::text_control_editing;
use crate::html::window_hooks;
use crate::page;
use crate::selection::caret_navigation::{
    CharacterArrowStep, SelectionAlteration, SelectionDirection, SelectionGranularity, character_arrow_origin,
    character_arrow_step, grapheme_boundary, selection_runs_opposite,
};
use crate::selection::changes;
use crate::selection::core::{BoundaryPoint, get_selection};
use crate::selection::modifier::{
    collapsed_deletion_target, modify, move_editing_host_cursor, select_all_in_editing_host,
};
use crate::stage::MayRunScript;
use crate::stage::{MainThread, OnMainThread};

crate::stage::main_thread_ffi_entries!(without_host);

/// The UIEvents::KeyModifier flags of a key.
const MOD_ALT: u32 = 1 << 0;
pub(super) const MOD_CTRL: u32 = 1 << 1;
pub(super) const MOD_SHIFT: u32 = 1 << 2;
pub(super) const MOD_SUPER: u32 = 1 << 3;
const MOD_KEYPAD: u32 = 1 << 4;

/// The modifier of the platform's shortcuts, UIEvents::Mod_PlatformCtrl.
#[cfg(target_os = "macos")]
const MOD_PLATFORM_CTRL: u32 = MOD_SUPER;
#[cfg(not(target_os = "macos"))]
const MOD_PLATFORM_CTRL: u32 = MOD_CTRL;

/// The modifier with which the arrow keys and the delete keys move or delete by a word, UIEvents::Mod_PlatformWordJump.
#[cfg(target_os = "macos")]
const MOD_PLATFORM_WORD_JUMP: u32 = MOD_ALT;
#[cfg(not(target_os = "macos"))]
const MOD_PLATFORM_WORD_JUMP: u32 = MOD_CTRL;

/// https://w3c.github.io/uievents/#determine-keydown-keyup-keyCode
/// If an Input Method Editor is processing key input and the event is keydown, return 229.
const INPUT_METHOD_KEY_CODE: u32 = 229;

const FIRST_SUPPLEMENTARY_PLANE_CODE_POINT: u32 = 0x10000;

/// What handles the input events of a navigable: the cell of its pointers, see Bindings/Rust/src/page/pointers, which the
/// navigable keeps alive for as long as it handles an input event, or null. The steps only hand it back to the hooks.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EventHandlerRef(*mut c_void);

impl EventHandlerRef {
    pub const NULL: Self = Self(core::ptr::null_mut());

    /// # Safety
    ///
    /// `pointers` must be the start of the cell of the live pointers of a navigable.
    pub unsafe fn from_cell(pointers: NonNull<c_void>) -> Self {
        Self(pointers.as_ptr())
    }

    /// The start of the cell of the live pointers.
    pub fn cell(self) -> NonNull<c_void> {
        NonNull::new(self.0).expect("the steps only use the event handler of a navigable of this process")
    }

    pub(super) fn non_null(self) -> Option<Self> {
        (!self.0.is_null()).then_some(self)
    }
}

std::thread_local! {
    static HANDLES_KEY_PRESS_OR_PASTE_OF_USER: Cell<bool> = const { Cell::new(false) };
}

/// Notes that a key the user pressed or a paste is being handled, along with what the page does in response to it.
pub struct UserKeyPressOrPaste {
    was_handling_one: bool,
}

impl UserKeyPressOrPaste {
    #[expect(clippy::new_without_default, reason = "it takes effect as it is made")]
    pub fn new() -> Self {
        Self {
            was_handling_one: HANDLES_KEY_PRESS_OR_PASTE_OF_USER.replace(true),
        }
    }
}

impl Drop for UserKeyPressOrPaste {
    fn drop(&mut self) {
        HANDLES_KEY_PRESS_OR_PASTE_OF_USER.set(self.was_handling_one);
    }
}

/// Whether script may write to the clipboard, which it may do while the window of `document` has transient activation.
fn script_may_access_clipboard(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    document
        .window()
        .is_some_and(|window| (window_hooks::hooks(main_thread).has_transient_activation)(window.cell()))
}

/// Whether a script that edits `document` now edits for the user, such as with execCommand("insertText") from a keydown
/// handler, or from the click handler of a toolbar button, which gives the window transient activation. That edit is the
/// user's, unlike one a script makes on its own.
pub(crate) fn script_edits_for_the_user(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    // NB: Script may access the clipboard while the window has transient activation.
    HANDLES_KEY_PRESS_OR_PASTE_OF_USER.get() || script_may_access_clipboard(main_thread, document)
}

/// What handling an input event answers to the UI process, as Web::EventResult does, in its order.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EventResult {
    Accepted,
    Handled,
    Dropped,
    Cancelled,
    NothingToScroll,
}

/// Returns `result` from the function it is used in if it is Cancelled, as the C++ FIRE() macro does.
macro_rules! fire {
    ($expression:expr) => {
        if let result @ EventResult::Cancelled = $expression {
            return result;
        }
    };
}

/// The name of a key event that the steps fire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyEventName {
    Keydown,
    Keypress,
    Keyup,
}

impl KeyEventName {
    fn event_type(self) -> UserInputEventType {
        match self {
            KeyEventName::Keydown => UserInputEventType::Keydown,
            KeyEventName::Keypress => UserInputEventType::Keypress,
            KeyEventName::Keyup => UserInputEventType::Keyup,
        }
    }
}

/// The inputType of an input event.
/// https://w3c.github.io/input-events/#interface-InputEvent-Attributes
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputType {
    InsertText,
    InsertLineBreak,
    InsertParagraph,
    InsertFromPaste,
    InsertReplacementText,
    DeleteContentBackward,
    DeleteContentForward,
    DeleteWordBackward,
    DeleteWordForward,
    DeleteSoftLineBackward,
    DeleteHardLineForward,
    DeleteByCut,
    InsertCompositionText,
    HistoryUndo,
    HistoryRedo,
}

impl InputType {
    pub fn name(self) -> ak::Utf16FlyString {
        match self {
            Self::InsertText => ak::fly_string!("insertText"),
            Self::InsertLineBreak => ak::fly_string!("insertLineBreak"),
            Self::InsertParagraph => ak::fly_string!("insertParagraph"),
            Self::InsertFromPaste => ak::fly_string!("insertFromPaste"),
            Self::InsertReplacementText => ak::fly_string!("insertReplacementText"),
            Self::DeleteContentBackward => ak::fly_string!("deleteContentBackward"),
            Self::DeleteContentForward => ak::fly_string!("deleteContentForward"),
            Self::DeleteWordBackward => ak::fly_string!("deleteWordBackward"),
            Self::DeleteWordForward => ak::fly_string!("deleteWordForward"),
            Self::DeleteSoftLineBackward => ak::fly_string!("deleteSoftLineBackward"),
            Self::DeleteHardLineForward => ak::fly_string!("deleteHardLineForward"),
            Self::DeleteByCut => ak::fly_string!("deleteByCut"),
            Self::InsertCompositionText => ak::fly_string!("insertCompositionText"),
            Self::HistoryUndo => ak::fly_string!("historyUndo"),
            Self::HistoryRedo => ak::fly_string!("historyRedo"),
        }
    }
}

/// What kind of InputEventsTarget receives the edits of a document.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InputEventsTargetKind {
    /// The EditingHostManager of the document, which edits its active editing host.
    EditingHost,
    /// A focused input or textarea element, which edits its own value.
    TextControl,
}

/// What C++ tells of the page of a document as a key comes in, and again after each event, whose listeners may change it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KeyInputFacts {
    /// The focused navigable of the page, which the steps only compare.
    pub(crate) focused_navigable: usize,
}

/// What the event handler sees.
#[derive(Clone, Copy)]
struct KeyInputState {
    /// The active document of the event handler's navigable.
    active_document: Option<NodeRef>,
    /// Whether that document is fully active.
    fully_active: bool,
    /// The focused area of that document.
    focused_area: Option<NodeRef>,
    /// What handles the input events of the focused navigable of the page, or null if this process does not host it.
    focused_event_handler: EventHandlerRef,
    facts: KeyInputFacts,
}

/// The InputEventsTarget of a document, which the steps hold across events and compare to the one the document has
/// after them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct InputEventsTarget {
    pub(crate) kind: InputEventsTargetKind,
    pub(crate) node: NodeRef,
}

/// Whether `focused_area` is a text control that edits its own value: a textarea, or an input with text to select.
pub(crate) fn is_text_entry_control(focused_area: NodeRef) -> bool {
    is_text_control(&focused_area)
        && (!focused_area.class_id().is_a(NodeClassId::HTMLInputElement)
            || input_state::facts(input_state::type_state(focused_area)) & INPUT_FACT_HAS_SELECTABLE_TEXT != 0)
}

impl KeyInputState {
    fn active_document(&self) -> Option<NodeRef> {
        self.active_document
    }

    fn focused_area(&self) -> Option<NodeRef> {
        self.focused_area
    }

    /// The InputEventsTarget of the active document that the keys and the clipboard act on.
    fn input_events_target(&self, main_thread: &MainThread<'_>) -> Option<InputEventsTarget> {
        let document = self.active_document()?;
        let focused_area = self.focused_area()?;

        // NB: A focused text control edits its own value, even when it is also editable or an editing host (for example
        //     <input contenteditable> or an <input> inside a contenteditable element). So we check for it first. Inputs
        //     without text to select (such as checkboxes) edit nothing there either.
        if is_text_control(&focused_area) {
            return is_text_entry_control(focused_area).then_some(InputEventsTarget {
                kind: InputEventsTargetKind::TextControl,
                node: focused_area,
            });
        }

        selection_is_in_active_editing_host(main_thread, document).then_some(InputEventsTarget {
            kind: InputEventsTargetKind::EditingHost,
            node: document,
        })
    }

    /// Whether `document` is still the active document, and it is fully active.
    fn is_active_and_fully_active(&self, document: NodeRef) -> bool {
        self.active_document() == Some(document) && self.fully_active
    }
}

/// A key event that the steps fire at a node.
#[derive(Clone, Copy)]
struct KeyEventDescription {
    name: KeyEventName,
    // INTEROP: As in Blink and WebKit, a keypress and an activation click carry the time of the triggering input.
    unsafe_creation_time: f64,
    repeat: bool,
    /// Whether a keypress event follows a keydown event that is not canceled, without anything else in between: where
    /// the focused navigable stays the same, and the keypress goes to a focused area of the active document that is
    /// no navigable container, or to its body or root. Only a key that neither activates nor opens anything sets it.
    then_keypress: bool,
    /// Whether the event gets `key_code` as its keyCode, which an input method's keydown has.
    has_key_code: bool,
    key: u32,
    modifiers: u32,
    code_point: u32,
    key_code: u32,
    physical_key: u32,
    unmodified_key: u32,
}

impl KeyEventDescription {
    /// https://html.spec.whatwg.org/multipage/webappapis.html#fire-a-click-event
    fn fire_a_click_event(&self, main_thread: &mut MayRunScript<'_>, target: NodeRef) {
        // Firing a click event at target means firing a synthetic pointer event named click at target.
        dispatch::fire_a_synthetic_pointer_event_at(
            main_thread,
            target,
            ak::fly_string_raw!("click"),
            false,
            self.modifiers,
            self.unsafe_creation_time,
        );
    }
}

/// What firing a key event answers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyEventOutcome {
    /// The event was not canceled, and no keypress followed it.
    NotCanceled,
    /// The event was canceled.
    Canceled,
    /// The keydown event was not canceled, and the keypress event that followed it was not either.
    KeypressNotCanceled,
    /// The keydown event was not canceled, and the keypress event that followed it was.
    KeypressCanceled,
}

/// The data of an input event, a textInput event or an edit: the string whose raw word is `string`, if that is not
/// zero, or else the code point, where `has_code_point`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InputData {
    /// The raw word of a string, which the steps keep alive across the hook, or zero.
    string: usize,
    code_point: u32,
    has_code_point: bool,
    /// The raw word of the HTML that comes with pasted text, which the caller keeps alive across the hook, where
    /// `has_html`.
    html: usize,
    has_html: bool,
}

impl InputData {
    /// The data as a string: an empty one where there is none.
    fn to_utf16_string(self) -> ak::Utf16String {
        if self.string != 0 {
            // SAFETY: The steps keep the string alive.
            return unsafe { ak::Utf16String::from_raw_borrowed(self.string) };
        }
        if !self.has_code_point {
            return ak::Utf16String::from_ascii(b"");
        }
        // NB: As AK::Utf16String::from_code_point() does, a code point in the BMP takes one code unit, even where it is a
        //     surrogate.
        let code_point = self.code_point;
        if code_point <= 0xffff {
            return ak::Utf16String::from_utf16(&[code_point as u16]);
        }
        if code_point > 0x10ffff {
            return ak::Utf16String::from_ascii(b"");
        }
        let offset = code_point - 0x10000;
        ak::Utf16String::from_utf16(&[(0xd800 + (offset >> 10)) as u16, (0xdc00 + (offset & 0x3ff)) as u16])
    }

    fn code_point(code_point: u32) -> Self {
        Self {
            string: 0,
            code_point,
            has_code_point: true,
            html: 0,
            has_html: false,
        }
    }

    fn string(string: &ak::Utf16String) -> Self {
        Self {
            string: string.raw_identity(),
            code_point: 0,
            has_code_point: false,
            html: 0,
            has_html: false,
        }
    }

    fn none() -> Self {
        Self {
            string: 0,
            code_point: 0,
            has_code_point: false,
            html: 0,
            has_html: false,
        }
    }
}

/// The range of a StaticRange, which a hook creates for an input event's target ranges.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TargetRange {
    pub start_container: NullableNodeRef,
    pub start_offset: u32,
    pub end_container: NullableNodeRef,
    pub end_offset: u32,
}

impl TargetRange {
    pub(crate) fn none() -> Self {
        Self {
            start_container: None.into(),
            start_offset: 0,
            end_container: None.into(),
            end_offset: 0,
        }
    }

    pub(crate) fn new(start: (NodeRef, u32), end: (NodeRef, u32)) -> Self {
        Self {
            start_container: Some(start.0).into(),
            start_offset: start.1,
            end_container: Some(end.0).into(),
            end_offset: end.1,
        }
    }
}

/// A beforeinput event that the steps fire at a node.
struct BeforeInputEventDescription {
    input_type: InputType,
    /// The event's data, of which a control code point gives none.
    data: InputData,
    /// The event's target range, if it has one.
    target_range: TargetRange,
}

/// An edit that the InputEventsTarget of a document makes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputEventsTargetEdit {
    /// Inserts the data, and then asks for a replacement of the word that the typed code point ended, if it is not zero.
    Insert,
    /// Runs what the Enter key does, inserts the data where that did not handle the key, and then asks for a replacement
    /// of the word that the typed code point ended.
    ReturnKey {
        modifiers: u32,
    },
    Delete,
    /// Inserts the data as plain text, or its HTML, if any, where the target takes rich text.
    InsertFromClipboard,
}

/// A movement of the selection of the InputEventsTarget of a document, as the user moves its cursor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputEventsTargetMovement {
    Start,
    End,
    StartOfCurrentLine,
    EndOfCurrentLine,
    StartOfParagraph,
    EndOfParagraph,
    LeftEndOfLine,
    RightEndOfLine,
    StartOfDocument,
    EndOfDocument,
    PreviousPage,
    NextPage,
    NextCharacter,
    PreviousCharacter,
    NextWord,
    PreviousWord,
    NextLine,
    PreviousLine,
}

/// A step in the navigable of a document that C++ takes. A step that answers a question answers Handled for yes and
/// Accepted for no.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EventHandlerStep {
    /// Shows the context menu for the focused area of the document, as the Menu key does.
    ShowKeyboardContextMenu,
    /// Asks the page's client to fully exit fullscreen.
    RequestFullyExitFullscreen,
    /// Answers whether a middle button scroll is in progress.
    IsMiddleButtonScrolling,
    /// Stops the middle button scroll in progress.
    StopMiddleButtonScroll,
    /// Answers whether the document indicates a text fragment, and stops indicating it where it does.
    DismissTextFragmentIndication,
}

/// A command of the platform's text editing key bindings, as Web::TextEditingCommand, which this type is laid out as.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TextEditingCommand {
    pub command_type: TextEditingCommandType,
    pub extend_selection: bool,
}

/// The type of a TextEditingCommand, as Web::TextEditingCommand::Type, which this type is laid out as.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextEditingCommandType {
    MoveBackward,
    MoveForward,
    MoveWordBackward,
    MoveWordForward,
    MoveUp,
    MoveDown,
    MoveToBeginningOfParagraph,
    MoveToEndOfParagraph,
    MoveToBeginningOfLine,
    MoveToEndOfLine,
    MoveToLeftEndOfLine,
    MoveToRightEndOfLine,
    PageUp,
    PageDown,
    DeleteBackward,
    DeleteForward,
    DeleteWordBackward,
    DeleteWordForward,
    DeleteToEndOfParagraph,
}

/// A key that the user pressed or released. Laid out as KeyStroke in Page/Pointers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KeyStroke {
    pub key: u32,
    pub modifiers: u32,
    pub code_point: u32,
    pub physical_key: u32,
    pub unmodified_key: u32,
    pub repeat: bool,
    pub should_insert_text: bool,
    pub async_scroll_performed_default_action: bool,
    pub native_editing_binding_resolved: bool,
}

pub(super) fn is_key(key: u32, code: KeyCode) -> bool {
    key == code as u32
}

pub(crate) fn editing_follows_caret(document: NodeRef) -> bool {
    document
        .document_core()
        .has_style_flag(DOCUMENT_STYLE_EDITING_FOLLOWS_CARET)
}

fn is_input(node: Option<NodeRef>) -> Option<NodeRef> {
    node.filter(|node| node.class_id().is_a(NodeClassId::HTMLInputElement))
}

fn has_date_picker(input: NodeRef) -> bool {
    input_state::facts(input_state::type_state(input)) & INPUT_FACT_HAS_DATE_PICKER != 0
}

/// https://github.com/w3c/uievents/issues/183#issuecomment-448091687
fn is_enter_key_or_interoperable_enter_key_combo(key: u32, modifiers: u32) -> bool {
    if !is_key(key, KeyCode::Key_Return) {
        return false;
    }
    if modifiers & !MOD_KEYPAD == 0 {
        return true;
    }
    if modifiers & (MOD_SHIFT | MOD_CTRL) != 0 {
        return true;
    }
    false
}

fn should_ignore_keydown_event(code_point: u32, modifiers: u32, should_insert_text: bool) -> bool {
    if code_point == 0 || code_point == 27 {
        return true;
    }

    if modifiers & MOD_SUPER != 0 {
        return true;
    }

    if modifiers & MOD_CTRL != 0 && modifiers & MOD_ALT == 0 {
        return true;
    }

    if modifiers & MOD_ALT != 0 && !should_insert_text {
        return true;
    }

    false
}

fn is_unicode_surrogate(code_point: u32) -> bool {
    (0xd800..=0xdfff).contains(&code_point)
}

/// Whether the code point is in the "Other, Control" ("Cc") General Category, which never changes.
fn is_unicode_control(code_point: u32) -> bool {
    code_point <= 0x1f || (0x7f..=0x9f).contains(&code_point)
}

/// Whether a key event with the code point produces a keypress event.
pub fn produces_keypress(code_point: u32) -> bool {
    code_point < FIRST_SUPPLEMENTARY_PLANE_CODE_POINT
        && !is_unicode_surrogate(code_point)
        && !is_unicode_control(code_point)
}

fn input_type_for_delete_key(key: u32) -> Option<InputType> {
    if is_key(key, KeyCode::Key_Backspace) {
        return Some(InputType::DeleteContentBackward);
    }
    if is_key(key, KeyCode::Key_Delete) {
        return Some(InputType::DeleteContentForward);
    }
    None
}

/// Whether the selection collapses, rather than extends, for a key with the modifiers.
fn collapse_unless_shift(modifiers: u32) -> bool {
    modifiers & MOD_SHIFT == 0
}

fn key_input_state(main_thread: &mut MainThread<'_>, handler: EventHandlerRef) -> KeyInputState {
    let active_document = active_document(main_thread, handler);
    let mut facts = KeyInputFacts { focused_navigable: 0 };
    let focused_event_handler = active_document.map_or(EventHandlerRef::NULL, |document| {
        hooks::key_input_facts(main_thread, document, &mut facts)
    });
    KeyInputState {
        active_document,
        fully_active: active_document.is_some_and(is_fully_active),
        focused_area: active_document.and_then(focused_area),
        focused_event_handler,
        facts,
    }
}

/// Whether typing the code point ends a word, for which the user may have a replacement, see editing/text_replacement.rs.
pub(crate) fn ends_a_word(code_point: u32) -> bool {
    matches!(
        code_point,
        0x20 | 0x09 | 0x0a | 0xa0 | 0x2e | 0x2c | 0x3b | 0x3a | 0x21 | 0x3f
    )
}

impl InputEventsTarget {
    /// The InputEventsTarget whose node is `node`: the document whose active editing host it edits, or a text control.
    pub(crate) fn of_node(node: NodeRef) -> Self {
        let kind = if node.is_document() {
            InputEventsTargetKind::EditingHost
        } else {
            InputEventsTargetKind::TextControl
        };
        Self { kind, node }
    }

    /// Makes an edit with `input_type` and `data`, which runs script.
    fn edit(
        self,
        main_thread: &mut MayRunScript<'_>,
        edit: InputEventsTargetEdit,
        input_type: InputType,
        data: InputData,
        typed_code_point: u32,
    ) {
        match edit {
            InputEventsTargetEdit::Insert => {
                self.handle_insert(main_thread, input_type, &data.to_utf16_string());
                if typed_code_point != 0 {
                    self.replace_word_after_typing(main_thread, typed_code_point);
                }
            }
            InputEventsTargetEdit::ReturnKey { modifiers } => {
                if !self.handle_return_key(main_thread, input_type, modifiers) {
                    self.handle_insert(main_thread, input_type, &data.to_utf16_string());
                }
                self.replace_word_after_typing(main_thread, typed_code_point);
            }
            InputEventsTargetEdit::Delete => self.handle_delete(main_thread, input_type),
            InputEventsTargetEdit::InsertFromClipboard => {
                self.handle_insert_from_clipboard(main_thread, input_type, data);
            }
        }
    }

    /// Inserts the text that an input method composes, which runs script.
    pub(crate) fn insert_composition_text(self, main_thread: &mut MayRunScript<'_>, text: &ak::Utf16String) {
        let input_type = InputType::InsertCompositionText;
        let data = InputData::string(text);
        self.edit(main_thread, InputEventsTargetEdit::Insert, input_type, data, 0);
    }

    /// Asks the page for a replacement of the word that the typed code point ended, if it did.
    pub(crate) fn replace_word_after_typing(self, main_thread: &mut MayRunScript<'_>, typed_code_point: u32) {
        if ends_a_word(typed_code_point)
            && active_input_events_target(main_thread, self.node.document(), None)
                .is_some_and(|target| target.node == self.node)
        {
            (page::hooks().replace_word_after_typing.get(main_thread))(self.node.cell(), typed_code_point);
        }
    }

    fn handle_insert(self, main_thread: &mut MayRunScript<'_>, input_type: InputType, value: &ak::Utf16String) {
        match self.kind {
            InputEventsTargetKind::EditingHost => {
                let services = page::editing_services(self.node);
                insert_text_for_the_user(main_thread, self.node, value, &input_type.name(), services);
            }
            InputEventsTargetKind::TextControl => {
                text_control_editing::handle_insert(main_thread, self.node, &input_type.name(), value);
            }
        }
    }

    fn handle_insert_from_clipboard(self, main_thread: &mut MayRunScript<'_>, input_type: InputType, data: InputData) {
        let plain_text = data.to_utf16_string();
        if self.kind == InputEventsTargetKind::TextControl {
            self.handle_insert(main_thread, input_type, &plain_text);
            return;
        }
        let document = self.node;
        let selection = get_selection(document);
        let range = selection.and_then(|selection| selection.range());
        let accepts_rich_text = selection
            .and_then(|selection| selection.points(main_thread))
            .and_then(|(start, _)| editing_host(main_thread, start.0))
            .and_then(|host| host.html_element_prefix().map(|prefix| prefix.content_editable_state()))
            .is_none_or(|state| state != CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY);
        let (Some(range), true, true) = (range, data.has_html, accepts_rich_text) else {
            self.handle_insert(main_thread, input_type, &plain_text);
            return;
        };

        // SAFETY: The caller keeps the HTML alive.
        let html = unsafe { ak::Utf16String::from_raw_borrowed(data.html) };
        let fragment = sanitize_clipboard_html(main_thread, range, &html);
        if fragment.first_child().is_none() {
            self.handle_insert(main_thread, input_type, &plain_text);
            return;
        }

        // INTEROP: Rich editing hosts prefer text/html over text/plain when both clipboard representations are present.
        //          Run insertHTML as one user edit so its DOM mutations and final selection form one undo unit.
        // NB: insertHTML inserts the sanitized fragment itself. Serializing and reparsing it could produce a different
        //     tree from the one the sanitizer inspected.
        let services = page::editing_services(document);
        let _ = run_user_edit(
            main_thread,
            document,
            EditingCommand::InsertHTML,
            &ak::Utf16String::from_ascii(b""),
            Some(&input_type.name()),
            services,
            None,
            Some(fragment),
        );
    }

    /// Runs what the Enter key does in the target, and answers whether that handled it.
    fn handle_return_key(self, main_thread: &mut MayRunScript<'_>, input_type: InputType, modifiers: u32) -> bool {
        if self.kind == InputEventsTargetKind::TextControl {
            if self.node.class_id() == NodeClassId::HTMLInputElement {
                input_interaction::handle_return_key(main_thread, self.node, modifiers);
            } else {
                // NB: Avoid the platform code point.
                self.handle_insert(main_thread, input_type, &ak::Utf16String::from_ascii(b"\n"));
            }
            return true;
        }

        assert!(matches!(
            input_type,
            InputType::InsertParagraph | InputType::InsertLineBreak
        ));

        // https://w3c.github.io/editing/docs/execCommand/#additional-requirements
        // When the user instructs the user agent to insert a line break inside an editing host, such as by pressing the
        // Enter key while the cursor is in an editable node, the user agent must call execCommand("insertparagraph") on
        // the relevant document.
        // When the user instructs the user agent to insert a line break inside an editing host without breaking out of
        // the current block, such as by pressing Shift-Enter or Option-Enter while the cursor is in an editable node,
        // the user agent must call execCommand("insertlinebreak") on the relevant document.
        let command = if input_type == InputType::InsertParagraph {
            EditingCommand::InsertParagraph
        } else {
            EditingCommand::InsertLineBreak
        };
        // NB: Use the internal entry point like the other user edits, so that a script that focuses a text control
        //     during the key press does not redirect this edit to that text control.
        let services = page::editing_services(self.node);
        let empty = ak::Utf16String::from_ascii(b"");
        run_user_edit(main_thread, self.node, command, &empty, None, services, None, None) == Ok(true)
    }

    fn handle_delete(self, main_thread: &mut MayRunScript<'_>, input_type: InputType) {
        if self.kind == InputEventsTargetKind::TextControl {
            text_control_editing::handle_delete(main_thread, self.node, &input_type.name());
            return;
        }

        // https://w3c.github.io/editing/docs/execCommand/#additional-requirements
        // When the user instructs the user agent to delete the previous character inside an editing host, such as by
        // pressing the Backspace key while the cursor is in an editable node, the user agent must call
        // execCommand("delete") on the relevant document.
        // When the user instructs the user agent to delete the next character inside an editing host, such as by
        // pressing the Delete key while the cursor is in an editable node, the user agent must call
        // execCommand("forwarddelete") on the relevant document.
        //
        // NB: A cut deletes the selection like Backspace does, and passes its input type along so the input event fires
        //     with inputType "deleteByCut" and the cut forms its own undo unit.
        let granular = matches!(
            input_type,
            InputType::DeleteWordBackward
                | InputType::DeleteWordForward
                | InputType::DeleteSoftLineBackward
                | InputType::DeleteHardLineForward
        );
        let mut range = None;
        if granular {
            let Some(target) = self.editing_host_deletion_target_range(main_thread, input_type) else {
                return;
            };
            range = Some(target);
        }
        let forward = matches!(
            input_type,
            InputType::DeleteContentForward | InputType::DeleteWordForward | InputType::DeleteHardLineForward
        );
        let command = if forward {
            EditingCommand::ForwardDelete
        } else {
            EditingCommand::Delete
        };
        let services = page::editing_services(self.node);
        let empty = ak::Utf16String::from_ascii(b"");
        let _ = run_user_edit(
            main_thread,
            self.node,
            command,
            &empty,
            Some(&input_type.name()),
            services,
            range,
            None,
        );
    }

    fn deletion_target_range(self, main_thread: &mut MayRunScript<'_>, input_type: InputType) -> Option<TargetRange> {
        if self.kind == InputEventsTargetKind::EditingHost {
            let (start, end) = self.editing_host_deletion_target_range(main_thread, input_type)?;
            return Some(TargetRange::new(start, end));
        }
        let (start, end) = text_control_editing::deletion_target_range(main_thread, self.node, &input_type.name())?;
        let text = text_control::text_node(&self.node)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the offsets are those of the data of a text node"
        )]
        Some(TargetRange::new((text, start as u32), (text, end as u32)))
    }

    fn editing_host_deletion_target_range(
        self,
        main_thread: &mut MayRunScript<'_>,
        input_type: InputType,
    ) -> Option<(BoundaryPoint, BoundaryPoint)> {
        let document = self.node;
        let (start, end) = get_selection(document).and_then(|selection| selection.points(main_thread))?;
        let host = active_editing_host(main_thread, document)?;
        if !host.is_connected()
            || editing_host(main_thread, start.0) != Some(host)
            || editing_host(main_thread, end.0) != Some(host)
        {
            return None;
        }
        if start != end {
            return Some((start, end));
        }

        let direction = if matches!(
            input_type,
            InputType::DeleteContentBackward | InputType::DeleteWordBackward | InputType::DeleteSoftLineBackward
        ) {
            SelectionDirection::Backward
        } else {
            SelectionDirection::Forward
        };
        let granularity = match input_type {
            InputType::DeleteWordBackward | InputType::DeleteWordForward => SelectionGranularity::Word,
            InputType::DeleteSoftLineBackward => SelectionGranularity::LineBoundary,
            InputType::DeleteHardLineForward => SelectionGranularity::ParagraphBoundary,
            _ => SelectionGranularity::Character,
        };
        // NB: See selection/modifier.rs for where the deletion ends.
        collapsed_deletion_target(main_thread, document, host, start, direction, granularity)
    }

    /// Collapses the target's selection to (`node`, `offset`), with the upstream affinity where `affinity_is_upstream`.
    pub(crate) fn set_selection_anchor(
        self,
        main_thread: &mut MayRunScript<'_>,
        node: NodeRef,
        offset: u32,
        affinity_is_upstream: bool,
    ) {
        if self.kind == InputEventsTargetKind::EditingHost {
            set_editing_host_selection_anchor(main_thread, self.node, node, offset, affinity_is_upstream);
            return;
        }
        set_editing_host_selection_anchor(main_thread, self.node.document(), node, offset, false);
        if text_control::text_node(&self.node) != Some(node) {
            return;
        }
        text_control_editing::move_selection_end_to(
            main_thread,
            self.node,
            offset,
            u8::from(affinity_is_upstream),
            true,
        );
        text_control_editing::selection_was_changed_by_user(main_thread, self.node);
    }

    /// Extends the target's selection to (`node`, `offset`), with the upstream affinity where `affinity_is_upstream`.
    pub(crate) fn set_selection_focus(
        self,
        main_thread: &mut MayRunScript<'_>,
        node: NodeRef,
        offset: u32,
        affinity_is_upstream: bool,
    ) {
        if self.kind == InputEventsTargetKind::EditingHost {
            set_editing_host_selection_focus(main_thread, self.node, node, offset, affinity_is_upstream);
            return;
        }
        set_editing_host_selection_focus(main_thread, self.node.document(), node, offset, false);
        if text_control::text_node(&self.node) != Some(node) {
            return;
        }
        text_control_editing::move_selection_end_to(
            main_thread,
            self.node,
            offset,
            u8::from(affinity_is_upstream),
            false,
        );
        text_control_editing::selection_was_changed_by_user(main_thread, self.node);
    }

    /// The node that mouse-driven selection through the target is constrained to: the text node inside a text control,
    /// or the active editing host. Dragging outside it snaps the selection focus to its closest position.
    pub(crate) fn mouse_selection_scope(self, main_thread: &MainThread<'_>) -> Option<NodeRef> {
        match self.kind {
            InputEventsTargetKind::EditingHost => active_editing_host(main_thread, self.node),
            InputEventsTargetKind::TextControl => text_control::text_node(&self.node),
        }
    }

    pub(crate) fn select_all(self, main_thread: &mut MayRunScript<'_>) {
        if self.kind == InputEventsTargetKind::EditingHost {
            if let Some(host) = active_editing_host(main_thread, self.node) {
                select_all_in_editing_host(main_thread, host);
            }
            return;
        }
        let Some(text) = text_control::text_node(&self.node) else {
            return;
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the length of the data of a text node fits 32 bits"
        )]
        let length = text.read(main_thread).data().units().len() as u32;
        text_control::set_the_selection_range(
            main_thread,
            self.node,
            Some(0),
            Some(length),
            SELECTION_DIRECTION_NONE,
            SelectionSource::Dom,
        );
        text_control_editing::selection_was_changed_by_user(main_thread, self.node);
    }

    fn insert(self, main_thread: &mut MayRunScript<'_>, input_type: InputType, data: InputData, typed_code_point: u32) {
        self.edit(
            main_thread,
            InputEventsTargetEdit::Insert,
            input_type,
            data,
            typed_code_point,
        );
    }

    fn delete(self, main_thread: &mut MayRunScript<'_>, input_type: InputType) {
        self.edit(
            main_thread,
            InputEventsTargetEdit::Delete,
            input_type,
            InputData::none(),
            0,
        );
    }

    fn character_arrow_step(
        self,
        main_thread: &mut MayRunScript<'_>,
        rtl: bool,
        forward: bool,
    ) -> Option<CharacterArrowStep> {
        let (start, end, affinity) = if self.is_text_control() {
            let core = text_control_core(&self.node);
            let text = text_control::text_node(&self.node)?;
            (
                (text, core.selection_start()),
                (text, core.selection_end()),
                core.selection_end_affinity.get(),
            )
        } else {
            let selection = get_selection(self.node)?;
            let (start, end) = selection.points(main_thread)?;
            if start == end && !is_editable_or_editing_host(main_thread, start.0) {
                return None;
            }
            (start, end, selection.focus_affinity())
        };
        if start != end {
            return selection_runs_opposite(main_thread, start, end, rtl, self.is_text_control())
                .then_some(CharacterArrowStep::Reverse);
        }
        let downstream = affinity == text_control::TEXT_AFFINITY_DOWNSTREAM;
        let caret = character_arrow_origin(main_thread, (start.0, start.1 as usize, downstream));
        character_arrow_step(main_thread, caret, rtl, forward)
    }

    fn move_cursor(self, main_thread: &mut MayRunScript<'_>, movement: InputEventsTargetMovement, collapse: bool) {
        if self.is_text_control() {
            text_control_editing::move_cursor_for_user(main_thread, self.node, movement, collapse);
        } else {
            move_editing_host_cursor(main_thread, self.node, movement, collapse);
        }
    }

    fn is_text_control(&self) -> bool {
        self.kind == InputEventsTargetKind::TextControl
    }
}

fn set_editing_host_selection_anchor(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    node: NodeRef,
    offset: u32,
    affinity_is_upstream: bool,
) {
    let selection = get_selection(document).expect("a document with an input events target has a selection");
    selection
        .collapse(main_thread, Some(node), offset)
        .unwrap_or_else(|_| panic!("the anchor is a valid boundary point"));
    selection.set_focus_affinity(u8::from(affinity_is_upstream));
    document.document_core().reset_cursor_blink_cycle();
}

fn set_editing_host_selection_focus(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    node: NodeRef,
    offset: u32,
    affinity_is_upstream: bool,
) {
    if !active_editing_host(main_thread, document).is_some_and(|host| host.is_ancestor_of(node)) {
        return;
    }
    let selection = get_selection(document).expect("a document with an input events target has a selection");
    let Some(anchor) = selection.anchor_point(main_thread) else {
        return;
    };
    selection
        .set_base_and_extent(main_thread, anchor, (node, offset))
        .unwrap_or_else(|_| panic!("the focus is a valid boundary point"));
    selection.set_focus_affinity(u8::from(affinity_is_upstream));
    document.document_core().reset_cursor_blink_cycle();
}

/// The editing host of the focused area of `document`, whose selection the user edits.
fn active_editing_host(main_thread: &MainThread<'_>, document: NodeRef) -> Option<NodeRef> {
    editing_host(main_thread, focused_area(document)?)
}

/// Whether the selection of `document` is in the text of its active editing host. It can be elsewhere, since an element
/// inside an editing host can get the focus without the selection.
fn selection_is_in_active_editing_host(main_thread: &MainThread<'_>, document: NodeRef) -> bool {
    active_editing_host(main_thread, document).is_some_and(|host| {
        get_selection(document)
            .and_then(|selection| selection.points(main_thread))
            .is_some_and(|(start, end)| [start.0, end.0].map(|node| editing_host(main_thread, node)) == [Some(host); 2])
    })
}

/// The InputEventsTarget of `document` for `for_node`, or for no node, as C++'s Document::active_input_events_target()
/// gave it.
pub(crate) fn active_input_events_target(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    for_node: Option<NodeRef>,
) -> Option<InputEventsTarget> {
    let focused_area = focused_area(document)?;
    let is_within_focused_area =
        for_node.is_none_or(|for_node| is_shadow_including_inclusive_descendant_of(for_node, focused_area));
    // NB: A focused text control edits its own value, even when it is also editable or an editing host (for example
    //     <input contenteditable> or an <input> inside a contenteditable element). So we check for it first. Inputs
    //     without text to select (such as checkboxes) edit nothing there either.
    if is_text_control(&focused_area) && is_within_focused_area {
        return is_text_entry_control(focused_area).then_some(InputEventsTarget {
            kind: InputEventsTargetKind::TextControl,
            node: focused_area,
        });
    }
    if is_editable_or_editing_host(main_thread, focused_area)
        && for_node.is_none_or(|for_node| {
            active_editing_host(main_thread, document)
                .is_some_and(|active| is_shadow_including_inclusive_descendant_of(for_node, active))
        })
    {
        return Some(InputEventsTarget {
            kind: InputEventsTargetKind::EditingHost,
            node: document,
        });
    }
    None
}

/// The node of the InputEventsTarget of `document` for `for_node`, if not null: the document itself where it edits
/// its active editing host, or the text control that edits its own value.
///
/// The caller roots or wraps the node it gets before it next calls into C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_active_input_events_target(
    document: EntryNode<'_>,
    for_node: Option<&LentNode>,
) -> RawNullableNodeRef {
    let (main_thread, document) = document.enter();
    let for_node = for_node.map(|node| node.hold(&main_thread));
    active_input_events_target(&main_thread, document, for_node)
        .map(|target| target.node)
        .into()
}

/// Places the cursor in `element`, where it is a contenteditable element that received the focus, as `change` says.
pub(crate) fn editing_host_focus_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef, change: FocusChange) {
    if change != FocusChange::Received {
        return;
    }
    let Some(prefix) = element.html_element_prefix() else {
        return;
    };
    let state = prefix.content_editable_state();
    if state != CONTENT_EDITABLE_STATE_TRUE && state != CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY {
        return;
    }
    let document = element.document();

    // Don't update the selection if we're already part of the active range.
    if let Some((start, end)) = get_selection(document).and_then(|selection| selection.points(main_thread))
        && (element.is_inclusive_ancestor_of(start.0) || element.is_inclusive_ancestor_of(end.0))
    {
        return;
    }

    // AD-HOC: Place the cursor at the first valid caret position inside the editing host, matching other browsers:
    //         the start of the first non-whitespace text node, or before the first <br> when there is no text. This
    //         matters for editor frameworks (e.g. Draft.js) that only reconcile DOM mutations occurring inside their
    //         rendered leaf elements.
    let first_text = element.inclusive_descendants().find(|&node| {
        if !is_text(node) {
            return false;
        }
        let data = node.read(main_thread).data().units();
        !(0..data.len()).all(|index| is_ascii_space(data.code_unit_at(index)))
    });
    if let Some(first_text) = first_text {
        set_editing_host_selection_anchor(main_thread, document, first_text, 0, false);
        return;
    }

    let first_br = element.inclusive_descendants().find(|&node| is_br(node));
    if let Some(first_br) = first_br
        && let Some(parent) = first_br.parent()
    {
        let index = first_br.read(main_thread).index();
        #[expect(clippy::cast_possible_truncation, reason = "an index fits in an unsigned long")]
        set_editing_host_selection_anchor(main_thread, document, parent, index as u32, false);
        return;
    }

    set_editing_host_selection_anchor(main_thread, document, element, 0, false);
}

/// How a key scrolls the document, as its default action does where nothing else takes it.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyScroll {
    /// By the distance of an arrow key, up.
    Up,
    /// By the distance of an arrow key, down.
    Down,
    /// By the distance of an arrow key, left.
    Left,
    /// By the distance of an arrow key, right.
    Right,
    /// By the distance of a page, up.
    PageUp,
    /// By the distance of a page, down.
    PageDown,
    /// To the beginning.
    ToTheBeginning,
    /// To the end.
    ToTheEnd,
}

pub(super) fn focused_area_activates_on_space(focused_area: Option<NodeRef>) -> bool {
    focused_area.is_some_and(|focused_area| {
        let class_id = focused_area.class_id();
        class_id.is_a(NodeClassId::HTMLButtonElement)
            || class_id.is_a(NodeClassId::HTMLInputElement)
            || class_id.is_a(NodeClassId::HTMLSelectElement)
            || class_id.is_a(NodeClassId::HTMLSummaryElement)
    })
}

pub fn is_scroll_key(key: u32) -> bool {
    key_scroll(key, 0, None).is_some()
}

/// How the key with the modifiers scrolls a document whose focused area is `focused_area`, if it does.
fn key_scroll(key: u32, modifiers: u32, focused_area: Option<NodeRef>) -> Option<KeyScroll> {
    let modifiers_without_keypad = modifiers & !MOD_KEYPAD;
    if is_key(key, KeyCode::Key_Up) || is_key(key, KeyCode::Key_Down) {
        if modifiers_without_keypad != 0 && modifiers_without_keypad != MOD_PLATFORM_CTRL {
            return None;
        }
        if modifiers_without_keypad != 0 {
            return Some(if is_key(key, KeyCode::Key_Up) {
                KeyScroll::ToTheBeginning
            } else {
                KeyScroll::ToTheEnd
            });
        }
        return Some(if is_key(key, KeyCode::Key_Up) {
            KeyScroll::Up
        } else {
            KeyScroll::Down
        });
    }
    if is_key(key, KeyCode::Key_Left) || is_key(key, KeyCode::Key_Right) {
        if modifiers_without_keypad != 0 {
            return None;
        }
        return Some(if is_key(key, KeyCode::Key_Left) {
            KeyScroll::Left
        } else {
            KeyScroll::Right
        });
    }
    if is_key(key, KeyCode::Key_PageUp) || is_key(key, KeyCode::Key_PageDown) {
        if modifiers_without_keypad != 0 {
            return None;
        }
        return Some(if is_key(key, KeyCode::Key_PageUp) {
            KeyScroll::PageUp
        } else {
            KeyScroll::PageDown
        });
    }
    if is_key(key, KeyCode::Key_Space) {
        if modifiers_without_keypad & !MOD_SHIFT != 0 {
            return None;
        }
        // NB: Keyboard activation is handled after dispatching the key events.
        if focused_area_activates_on_space(focused_area) {
            return None;
        }
        return Some(if modifiers_without_keypad & MOD_SHIFT != 0 {
            KeyScroll::PageUp
        } else {
            KeyScroll::PageDown
        });
    }
    if is_key(key, KeyCode::Key_Home) {
        return Some(KeyScroll::ToTheBeginning);
    }
    if is_key(key, KeyCode::Key_End) {
        return Some(KeyScroll::ToTheEnd);
    }
    None
}

/// What triggers a clipboard action.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClipboardActionTrigger {
    User,
    Script,
}

/// What of the system clipboard a paste takes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PasteMode {
    AllMimeTypes,
    PlainTextOnly,
}

/// A clipboard action, and the name of the clipboard event that it fires.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClipboardAction {
    Copy,
    Cut,
}

/// What copying the selected contents to the clipboard found, and whether it copied them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectedContentsCopy {
    /// Nothing is selected.
    NothingSelected,
    /// Something is selected, which the copy was asked to leave alone.
    Left,
    /// Something is selected, and was copied.
    Copied,
}

// https://w3c.github.io/clipboard-apis/#clipboard-event-target
fn clipboard_event_target(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    focused_area: Option<NodeRef>,
) -> Option<NodeRef> {
    // If the context is editable, the clipboard event target is the element that contains the start of the selection
    // in document order; otherwise it is the focused node, falling back to the body or document element.
    if let Some(selection) = get_selection(document)
        && let Some(((start_container, _), _)) = selection.points(main_thread)
        && is_editable_or_editing_host(main_thread, start_container)
    {
        return Some(start_container);
    }
    focused_area
        .or_else(|| body_element(document))
        .or_else(|| document_element(document))
}

fn has_selected_password_input(focused_area: Option<NodeRef>) -> bool {
    focused_area.is_some_and(|focused_area| {
        focused_area.class_id().is_a(NodeClassId::HTMLInputElement)
            && input_state::type_state(focused_area) == INPUT_TYPE_STATE_PASSWORD
            && text_control_core(&focused_area).selection_start() != text_control_core(&focused_area).selection_end()
    })
}

/// The local navigable that a focused navigable container shows, as Ok of its event handler, or Err where the
/// container has a content navigable that another process hosts. None where it has none, or `node` is no container.
fn content_navigable_of(main_thread: &mut MainThread<'_>, node: NodeRef) -> Option<Result<EventHandlerRef, ()>> {
    node.class_id()
        .is_a(NodeClassId::NavigableContainer)
        .then(|| (pointers_hooks(main_thread).content_navigable)(node.cell()))
        .flatten()
}

/// The steps of an EventHandler, for one key or command at a time.
struct KeyInput<'a, 'b> {
    main_thread: &'a mut MayRunScript<'b>,
    handler: EventHandlerRef,
    /// What the event handler saw after the last hook that answered it.
    state: KeyInputState,
}

impl<'a, 'b> KeyInput<'a, 'b> {
    fn new(main_thread: &'a mut MayRunScript<'b>, handler: EventHandlerRef) -> Self {
        let state = key_input_state(main_thread, handler);
        Self {
            main_thread,
            handler,
            state,
        }
    }

    fn refresh_state(&mut self) {
        self.state = key_input_state(self.main_thread, self.handler);
    }

    /// Refreshes the state after an event was dispatched, unless the event did not go through its path: then neither
    /// a listener nor an activation behavior ran, and the state is as it was.
    fn refresh_state_after(&mut self, outcome: DispatchOutcome) {
        if outcome.went_through_path {
            self.refresh_state();
        }
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#activation-behavior
    // When the user triggers an element with a defined activation behavior in a manner other than clicking it,
    // the default action of the interaction event must be to fire a click event at the element.
    fn handle_keyboard_activation(
        &mut self,
        handler: EventHandlerRef,
        event: &KeyEventDescription,
        target: NodeRef,
        cancelled: bool,
    ) -> EventResult {
        let key = event.key;
        let name = event.name;
        let not_cancelled = if cancelled {
            EventResult::Cancelled
        } else {
            EventResult::Accepted
        };
        if !is_key(key, KeyCode::Key_Return) && !is_key(key, KeyCode::Key_Space) {
            return not_cancelled;
        }

        if is_key(key, KeyCode::Key_Return) && name == KeyEventName::Keyup {
            return not_cancelled;
        }

        if is_key(key, KeyCode::Key_Space) && name == KeyEventName::Keypress {
            if cancelled {
                return EventResult::Cancelled;
            }
            // NB: An activation keypress must not also insert text into an input button or checkbox.
            return if pressed_activation_target(self.main_thread, handler).is_some() {
                EventResult::Handled
            } else {
                EventResult::Accepted
            };
        }

        // NB: The target's document is fully active and the active document of the navigable of `handler`.
        let target_document = target.document();
        let target_document_is_active =
            |input: &mut Self| key_input_state_of(input, handler).is_active_and_fully_active(target_document);

        if is_key(key, KeyCode::Key_Space) && name == KeyEventName::Keyup {
            let activation_target = pressed_activation_target(self.main_thread, handler);
            (pointers_hooks(self.main_thread).set_keyboard_activation_target)(handler, None);
            if !cancelled
                && target_document_is_active(self)
                && let Some(activation_target) = activation_target
                && Some(activation_target) == keyboard_activation_target(self.main_thread, target, true)
            {
                event.fire_a_click_event(self.main_thread, activation_target);
                self.refresh_state();
                return EventResult::Handled;
            }
            return not_cancelled;
        }

        if is_key(key, KeyCode::Key_Space) && name == KeyEventName::Keydown && !event.repeat {
            (pointers_hooks(self.main_thread).set_keyboard_activation_target)(handler, None);
        }

        if cancelled {
            return EventResult::Cancelled;
        }

        if !target_document_is_active(self) {
            return EventResult::Dropped;
        }

        let main_thread = &mut *self.main_thread;

        let Some(activation_target) = keyboard_activation_target(main_thread, target, is_key(key, KeyCode::Key_Space))
            .filter(|node| node.is_element())
        else {
            return EventResult::Accepted;
        };

        // INTEROP: Buttons, checkboxes, radios, and summaries activate on Space release. Remember the press so that a
        //          canceled keydown or a focus change cannot cause a click on release, and key repeat only clicks once.
        if is_key(key, KeyCode::Key_Space) && name == KeyEventName::Keydown {
            (pointers_hooks(main_thread).set_keyboard_activation_target)(handler, Some(activation_target.cell()));
        }

        // INTEROP: Like Blink and WebKit, hyperlinks activate on Enter keydown. Other controls activate on keypress,
        //          allowing either keydown or keypress to cancel their click.
        if is_key(key, KeyCode::Key_Return) {
            let activation_event_name = if crate::html::hyperlink::creates_a_hyperlink(main_thread, activation_target) {
                KeyEventName::Keydown
            } else {
                KeyEventName::Keypress
            };
            if name != activation_event_name {
                return EventResult::Accepted;
            }
            event.fire_a_click_event(main_thread, activation_target);
            self.refresh_state();
            return EventResult::Handled;
        }

        EventResult::Accepted
    }

    fn fire_keyboard_event(&mut self, handler: EventHandlerRef, event: &KeyEventDescription) -> EventResult {
        self.fire_keyboard_events(handler, event).0
    }

    /// Fires the key event, and where it asks for one, the keypress event that follows it. Answers what each of them
    /// answers, of which the keypress event gives none where the hook left it to the steps.
    fn fire_keyboard_events(
        &mut self,
        handler: EventHandlerRef,
        event: &KeyEventDescription,
    ) -> (EventResult, Option<EventResult>) {
        let state = key_input_state_of(self, handler);
        let Some(document) = state.active_document() else {
            return (EventResult::Dropped, None);
        };
        if !state.fully_active {
            return (EventResult::Dropped, None);
        }

        let target = match state.focused_area() {
            Some(focused_area) => {
                match content_navigable_of(self.main_thread, focused_area) {
                    // FIXME: Route keyboard input to a navigable hosted by another process.
                    Some(Err(())) => return (EventResult::Dropped, None),
                    Some(Ok(content_handler)) => {
                        // NB: The keypress event of a key in another navigable goes there on its own.
                        let event = KeyEventDescription {
                            then_keypress: false,
                            ..*event
                        };
                        return (self.fire_keyboard_event(content_handler, &event), None);
                    }
                    None => focused_area,
                }
            }
            None => body_or_root(document),
        };

        // NB: The hook fires the keypress event for the event handler of the steps alone, whose state it has.
        let event = KeyEventDescription {
            then_keypress: event.then_keypress && handler == self.handler,
            ..*event
        };
        let outcome = match self.target_of_key_event(handler, &event, target) {
            Some(event_target) => self.fire_key_event(event_target, &event),
            None => KeyEventOutcome::NotCanceled,
        };
        let result = self.handle_keyboard_activation(handler, &event, target, outcome == KeyEventOutcome::Canceled);
        let keypress_result = match outcome {
            KeyEventOutcome::NotCanceled | KeyEventOutcome::Canceled => None,
            KeyEventOutcome::KeypressNotCanceled | KeyEventOutcome::KeypressCanceled => {
                // NB: The keypress event of a key that sets then_keypress activates nothing.
                Some(if outcome == KeyEventOutcome::KeypressCanceled {
                    EventResult::Cancelled
                } else {
                    EventResult::Accepted
                })
            }
        };
        (result, keypress_result)
    }

    /// The node to fire the key event at, where `target` has the focus, or none where the page is not to see the event.
    ///
    /// The focus may move into or out of media controls while a key is held. The page gets the release of the key if it
    /// saw a press or a repeat of it, and does not get it if the media controls kept all of them.
    fn target_of_key_event(
        &mut self,
        handler: EventHandlerRef,
        event: &KeyEventDescription,
        target: NodeRef,
    ) -> Option<NodeRef> {
        if event.name == KeyEventName::Keypress {
            return Some(target);
        }
        // NB: What a key types may change while it is held, where the platform tells which one it is.
        let key = if is_key(event.physical_key, KeyCode::Key_Invalid) {
            event.key
        } else {
            event.physical_key
        };
        let was_kept = (pointers_hooks(self.main_thread).take_key_kept_by_media_controls)(handler, key);
        let is_on_controls = media_controls::keep_press_on(self.main_thread, target);
        if event.name == KeyEventName::Keydown {
            if is_on_controls && (was_kept || !event.repeat) {
                (pointers_hooks(self.main_thread).add_key_kept_by_media_controls)(handler, key);
            }
            return Some(target);
        }
        if was_kept && !is_on_controls {
            return None;
        }
        Some(media_controls::target_of_release(self.main_thread, was_kept, target))
    }

    // https://w3c.github.io/uievents/#event-type-textInput
    // AD-HOC: The legacy textInput event is deprecated, but all major browsers still fire it between beforeinput and the
    //         actual text insertion, and cancelling it prevents the insertion. React sources its onBeforeInput synthetic
    //         event from textInput whenever the TextEvent interface is exposed, so controlled editors depend on it.
    fn fire_text_input_event(&mut self, handler: EventHandlerRef, data: InputData) -> EventResult {
        let state = key_input_state_of(self, handler);
        if state.active_document().is_none() || !state.fully_active {
            return EventResult::Dropped;
        }

        if let Some(focused_area) = state.focused_area() {
            match content_navigable_of(self.main_thread, focused_area) {
                // FIXME: Route text input to a navigable hosted by another process.
                Some(Err(())) => return EventResult::Dropped,
                Some(Ok(content_handler)) => return self.fire_text_input_event(content_handler, data),
                None => {}
            }

            return if self.fire_text_input_event_at(focused_area, data) {
                EventResult::Accepted
            } else {
                EventResult::Cancelled
            };
        }

        EventResult::Accepted
    }

    fn collapsed_delete_target_range(&mut self, start: (NodeRef, u32), input_type: InputType) -> Option<TargetRange> {
        let main_thread = &mut *self.main_thread;
        let (text_node, offset) = start;
        if !is_editable_or_editing_host(main_thread, text_node) {
            return None;
        }

        if !text_node.class_id().is_a(NodeClassId::Text) {
            return None;
        }

        let offset_in_units = offset as usize;
        if input_type == InputType::DeleteContentBackward && offset > 0 {
            let start_offset =
                grapheme_boundary(main_thread, text_node, offset_in_units, false).unwrap_or(offset_in_units - 1);
            let start_offset = backspace_start(main_thread, text_node, start_offset, offset_in_units);
            return Some(TargetRange::new((text_node, start_offset as u32), (text_node, offset)));
        }

        if input_type == InputType::DeleteContentForward && offset_in_units < text_node.read(main_thread).length() {
            let end_offset =
                grapheme_boundary(main_thread, text_node, offset_in_units, true).unwrap_or(offset_in_units + 1);
            return Some(TargetRange::new((text_node, offset), (text_node, end_offset as u32)));
        }

        None
    }

    fn target_range_for_input_event(&mut self, document: NodeRef, input_type: InputType) -> TargetRange {
        let Some(selection) = get_selection(document) else {
            return TargetRange::none();
        };
        let Some((start, end)) = selection.points(self.main_thread) else {
            return TargetRange::none();
        };
        if selection.is_collapsed_steps(self.main_thread) {
            if let Some(delete_target_range) = self.collapsed_delete_target_range(start, input_type) {
                return delete_target_range;
            }

            if input_type != InputType::InsertText {
                return TargetRange::none();
            }
        }

        TargetRange::new(start, end)
    }

    fn beforeinput_event(
        &mut self,
        document: NodeRef,
        state: &KeyInputState,
        input_type: InputType,
        data: InputData,
        deletion_range: Option<TargetRange>,
    ) -> BeforeInputEventDescription {
        // https://w3c.github.io/input-events/#dfn-target-ranges
        // If the editing host is a contenteditable node, the target ranges MUST represent the content that the event will
        // modify if it is not canceled. [..] Otherwise, the target ranges MUST be empty.
        let target_range = if state.focused_area().is_some_and(is_text_entry_control) {
            TargetRange::none()
        } else {
            deletion_range.unwrap_or_else(|| self.target_range_for_input_event(document, input_type))
        };

        let data = if data.has_code_point && is_unicode_control(data.code_point) {
            InputData::none()
        } else {
            data
        };

        BeforeInputEventDescription {
            input_type,
            data,
            target_range,
        }
    }

    /// Fires a beforeinput event of the input type with the data, then a textInput event with its own data, and then
    /// makes the edit with the target, as long as neither event is canceled.
    /// NB: Where the events go to the active document of the steps' own event handler, one hook fires them both and
    ///     makes the edit.
    fn fire_input_events_and_edit(
        &mut self,
        target: InputEventsTarget,
        input_type: InputType,
        data: InputData,
        text_input_data: InputData,
        edit: InputEventsTargetEdit,
        typed_code_point: u32,
    ) -> EventResult {
        let state = self.state;
        let beforeinput_target = match state.active_document() {
            Some(document) if state.fully_active => match state.focused_area() {
                Some(focused_area) => match content_navigable_of(self.main_thread, focused_area) {
                    None => Some((document, focused_area)),
                    Some(_) => None,
                },
                None => Some((document, body_or_root(document))),
            },
            _ => None,
        };

        let Some((document, beforeinput_target)) = beforeinput_target else {
            fire!(self.fire_beforeinput_event(self.handler, input_type, data, None));
            fire!(self.fire_text_input_event(self.handler, text_input_data));
            target.edit(self.main_thread, edit, input_type, data, typed_code_point);
            return EventResult::Handled;
        };

        let beforeinput = self.beforeinput_event(document, &state, input_type, data, None);
        if !self.fire_beforeinput_event_at(beforeinput_target, &beforeinput) {
            return EventResult::Cancelled;
        }

        // NB: A document that is gone or not fully active fires no textInput event, which leaves the edit to be made.
        if self.state.active_document().is_some()
            && self.state.fully_active
            && let Some(focused_area) = self.state.focused_area()
        {
            // NB: The textInput event of a navigable container with a content navigable goes to its document.
            if content_navigable_of(self.main_thread, focused_area).is_some() {
                fire!(self.fire_text_input_event(self.handler, text_input_data));
                target.edit(self.main_thread, edit, input_type, data, typed_code_point);
                return EventResult::Handled;
            }
            if !self.fire_text_input_event_at(focused_area, text_input_data) {
                return EventResult::Cancelled;
            }
        }

        target.edit(self.main_thread, edit, input_type, data, typed_code_point);
        EventResult::Handled
    }

    /// Fires the key event at `target`, and the keypress event that follows it where the event asks for one. The
    /// keypress event goes to the focused area of the active document, or else to its body or root, if the focused
    /// navigable is the same as before the key event, the active document is fully active, and the focused area is no
    /// navigable container with a content navigable.
    fn fire_key_event(&mut self, target: NodeRef, event: &KeyEventDescription) -> KeyEventOutcome {
        let focused_navigable_before = self.state.facts.focused_navigable;
        if !self.fire_key_event_named(target, event, event.name) {
            return KeyEventOutcome::Canceled;
        }
        if !event.then_keypress
            || self.state.facts.focused_navigable != focused_navigable_before
            || !self.state.fully_active
        {
            return KeyEventOutcome::NotCanceled;
        }
        let Some(document) = self.state.active_document() else {
            return KeyEventOutcome::NotCanceled;
        };

        let keypress_target = match self.state.focused_area() {
            Some(focused_area) if content_navigable_of(self.main_thread, focused_area).is_some() => {
                return KeyEventOutcome::NotCanceled;
            }
            Some(focused_area) => focused_area,
            None => body_or_root(document),
        };
        if self.fire_key_event_named(keypress_target, event, KeyEventName::Keypress) {
            KeyEventOutcome::KeypressNotCanceled
        } else {
            KeyEventOutcome::KeypressCanceled
        }
    }

    /// Fires the key event with the name at `target`, and answers whether it was not canceled.
    fn fire_key_event_named(&mut self, target: NodeRef, event: &KeyEventDescription, name: KeyEventName) -> bool {
        let platform_event = PlatformKeyboardEvent {
            event_type: name.event_type(),
            unsafe_creation_time: event.unsafe_creation_time,
            key: event.key,
            modifiers: event.modifiers,
            code_point: event.code_point,
            repeat: event.repeat,
            physical_key: event.physical_key,
            unmodified_key: event.unmodified_key,
            has_input_method_key_code: event.has_key_code,
            input_method_key_code: event.key_code,
        };
        // NB: The event, and the target, stay on the stack while listeners run, which keeps them alive.
        let key_event = create_keyboard_event(self.main_thread, target, &platform_event);
        let outcome = fire_user_input_event(self.main_thread, key_event, target);
        self.refresh_state_after(outcome);
        outcome.not_canceled
    }

    // https://w3c.github.io/uievents/#event-type-textInput
    /// Fires a textInput event with the data at `target`, and answers whether it was not canceled.
    fn fire_text_input_event_at(&mut self, target: NodeRef, data: InputData) -> bool {
        let data = data.to_utf16_string();
        // NB: The event, the data and the target stay on the stack while listeners run, which keeps them alive.
        let text_input_event = create_text_input_event(self.main_thread, target, &data);
        let outcome = fire_user_input_event(self.main_thread, text_input_event, target);
        self.refresh_state_after(outcome);
        outcome.not_canceled
    }

    /// Fires the beforeinput event at `target`, and answers whether it was not canceled.
    fn fire_beforeinput_event_at(&mut self, target: NodeRef, event: &BeforeInputEventDescription) -> bool {
        let data = (event.data.string != 0 || event.data.has_code_point).then(|| event.data.to_utf16_string());
        let platform_event = PlatformInputEvent {
            input_type: event.input_type,
            data: data.as_ref().map_or(0, ak::Utf16String::raw_identity),
            has_data: data.is_some(),
            is_composition: false,
            target_range: event.target_range,
        };
        // NB: The event, the data and the target stay on the stack while listeners run, which keeps them alive.
        let beforeinput_event = create_beforeinput_event(self.main_thread, target, &platform_event);
        let outcome = fire_user_input_event(self.main_thread, beforeinput_event, target);
        self.refresh_state_after(outcome);
        outcome.not_canceled
    }

    fn fire_beforeinput_event(
        &mut self,
        handler: EventHandlerRef,
        input_type: InputType,
        data: InputData,
        deletion_range: Option<TargetRange>,
    ) -> EventResult {
        let state = key_input_state_of(self, handler);
        let Some(document) = state.active_document() else {
            return EventResult::Dropped;
        };
        if !state.fully_active {
            return EventResult::Dropped;
        }

        let event = self.beforeinput_event(document, &state, input_type, data, deletion_range);
        let data = event.data;

        let target = match state.focused_area() {
            Some(focused_area) => match content_navigable_of(self.main_thread, focused_area) {
                // FIXME: Route input to a navigable hosted by another process.
                Some(Err(())) => return EventResult::Dropped,
                Some(Ok(content_handler)) => {
                    return self.fire_beforeinput_event(content_handler, input_type, data, None);
                }
                None => focused_area,
            },
            None => body_or_root(document),
        };

        if self.fire_beforeinput_event_at(target, &event) {
            EventResult::Accepted
        } else {
            EventResult::Cancelled
        }
    }

    /// Whether the focused text control, or else the document, has a selection that isn't collapsed.
    fn has_selected_content(&mut self, document: NodeRef) -> bool {
        match self.state.focused_area().filter(|area| is_text_entry_control(*area)) {
            Some(control) => {
                let core = text_control_core(&control);
                core.selection_start() != core.selection_end()
            }
            None => get_selection(document).is_some_and(|selection| !selection.is_collapsed_steps(self.main_thread)),
        }
    }

    fn handle_text_editing_command(&mut self, command: TextEditingCommand) -> EventResult {
        let Some(document) = self.state.active_document() else {
            return EventResult::Dropped;
        };
        if !self.state.fully_active {
            return EventResult::Dropped;
        }
        let Some(target) = self.state.input_events_target(self.main_thread) else {
            return EventResult::Accepted;
        };
        let Some(scope) = target
            .mouse_selection_scope(self.main_thread)
            .filter(|scope| scope.is_connected())
        else {
            return EventResult::Accepted;
        };
        let collapse = !command.extend_selection;
        use InputEventsTargetMovement as Movement;
        use TextEditingCommandType as Type;
        let movement = match command.command_type {
            Type::MoveBackward => Some(Movement::PreviousCharacter),
            Type::MoveForward => Some(Movement::NextCharacter),
            Type::MoveWordBackward => Some(Movement::PreviousWord),
            Type::MoveWordForward => Some(Movement::NextWord),
            Type::MoveUp => Some(Movement::PreviousLine),
            Type::MoveDown => Some(Movement::NextLine),
            Type::MoveToBeginningOfParagraph => Some(Movement::StartOfParagraph),
            Type::MoveToEndOfParagraph => Some(Movement::EndOfParagraph),
            Type::MoveToBeginningOfLine => Some(Movement::StartOfCurrentLine),
            Type::MoveToEndOfLine => Some(Movement::EndOfCurrentLine),
            Type::MoveToLeftEndOfLine => Some(Movement::LeftEndOfLine),
            Type::MoveToRightEndOfLine => Some(Movement::RightEndOfLine),
            Type::PageUp => Some(Movement::PreviousPage),
            Type::PageDown => Some(Movement::NextPage),
            Type::DeleteBackward
            | Type::DeleteForward
            | Type::DeleteWordBackward
            | Type::DeleteWordForward
            | Type::DeleteToEndOfParagraph => None,
        };
        if let Some(movement) = movement {
            target.move_cursor(self.main_thread, movement, collapse);
            return EventResult::Handled;
        }

        let input_type = match command.command_type {
            Type::DeleteForward => InputType::DeleteContentForward,
            Type::DeleteWordBackward => InputType::DeleteWordBackward,
            Type::DeleteWordForward => InputType::DeleteWordForward,
            Type::DeleteToEndOfParagraph => InputType::DeleteHardLineForward,
            _ => InputType::DeleteContentBackward,
        };
        self.delete_with_input_type(document, target, scope, input_type)
    }

    fn delete_with_input_type(
        &mut self,
        document: NodeRef,
        target: InputEventsTarget,
        scope: NodeRef,
        mut input_type: InputType,
    ) -> EventResult {
        let Some(range) = target.deletion_target_range(self.main_thread, input_type) else {
            return EventResult::Handled;
        };
        if self.has_selected_content(document) {
            input_type = if matches!(
                input_type,
                InputType::DeleteContentBackward | InputType::DeleteWordBackward | InputType::DeleteSoftLineBackward
            ) {
                InputType::DeleteContentBackward
            } else {
                InputType::DeleteContentForward
            };
        }
        let result = self.fire_beforeinput_event(self.handler, input_type, InputData::code_point(0), Some(range));
        if result != EventResult::Accepted {
            return result;
        }
        if !self.state.is_active_and_fully_active(document)
            || self.state.input_events_target(self.main_thread) != Some(target)
            || !scope.is_connected()
            || target.mouse_selection_scope(self.main_thread) != Some(scope)
        {
            return EventResult::Handled;
        }
        if target.deletion_target_range(self.main_thread, input_type).is_none() {
            return EventResult::Handled;
        }
        target.delete(self.main_thread, input_type);
        EventResult::Handled
    }

    fn handle_delete_key(&mut self, target: InputEventsTarget, input: &KeyStroke) -> Option<EventResult> {
        let key = input.key;
        let input_type = input_type_for_delete_key(key)?;
        if cfg!(target_os = "macos") && input.modifiers & (MOD_SUPER | MOD_ALT | MOD_CTRL) == MOD_SUPER {
            if is_key(key, KeyCode::Key_Delete) {
                return Some(EventResult::Handled);
            }
            let Some(scope) = target
                .mouse_selection_scope(self.main_thread)
                .filter(|scope| scope.is_connected())
            else {
                return Some(EventResult::Handled);
            };
            return Some(self.delete_with_input_type(
                scope.document(),
                target,
                scope,
                InputType::DeleteSoftLineBackward,
            ));
        }
        // Backspace and Delete with the platform's word modifier delete a word.
        if input.modifiers & MOD_PLATFORM_WORD_JUMP != 0 {
            let command_type = if is_key(key, KeyCode::Key_Backspace) {
                TextEditingCommandType::DeleteWordBackward
            } else {
                TextEditingCommandType::DeleteWordForward
            };
            return Some(self.handle_text_editing_command(TextEditingCommand {
                command_type,
                extend_selection: false,
            }));
        }

        let beforeinput_result =
            self.fire_beforeinput_event(self.handler, input_type, InputData::code_point(input.code_point), None);
        if beforeinput_result == EventResult::Cancelled {
            return Some(beforeinput_result);
        }

        target.delete(self.main_thread, input_type);
        Some(EventResult::Handled)
    }

    fn key_event(&self, name: KeyEventName, input: &KeyStroke, key_code: Option<u32>) -> KeyEventDescription {
        KeyEventDescription {
            name,
            unsafe_creation_time: unsafe_shared_current_time(),
            repeat: input.repeat,
            then_keypress: false,
            has_key_code: key_code.is_some(),
            key: input.key,
            modifiers: input.modifiers,
            code_point: input.code_point,
            key_code: key_code.unwrap_or(0),
            physical_key: input.physical_key,
            unmodified_key: input.unmodified_key,
        }
    }

    /// Inserts the text of the data, which the user pastes or which replaces what is selected, with the input type
    /// InsertFromPaste or InsertReplacementText, into the InputEventsTarget of the active document, after a
    /// beforeinput event.
    fn insert_text(&mut self, input_type: InputType, data: InputData) -> EventResult {
        if self.state.active_document().is_none() || !self.state.fully_active {
            return EventResult::Dropped;
        }
        let Some(target) = self.state.input_events_target(self.main_thread) else {
            return EventResult::Dropped;
        };

        fire!(self.fire_beforeinput_event(self.handler, input_type, data, None));
        let edit = if input_type == InputType::InsertFromPaste {
            InputEventsTargetEdit::InsertFromClipboard
        } else {
            InputEventsTargetEdit::Insert
        };
        target.edit(self.main_thread, edit, input_type, data, 0);
        EventResult::Handled
    }

    // https://w3c.github.io/clipboard-apis/#fire-a-clipboard-event
    fn fire_clipboard_event(&mut self, document: NodeRef, action: ClipboardAction, may_access_clipboard: bool) -> bool {
        let Some(target) = clipboard_event_target(self.main_thread, document, self.state.focused_area()) else {
            return true;
        };
        let event_was_not_canceled =
            (clipboard_hooks(self.main_thread)
                .fire_copy_or_cut_event
                .get(self.main_thread))(target.cell(), document.cell(), action, may_access_clipboard);
        self.refresh_state();
        event_was_not_canceled
    }

    /// Copies what is selected in `document`, the active document, to the clipboard, unless `leave_selected_contents`
    /// asks to leave it.
    fn copy_selected_contents(&mut self, document: NodeRef, leave_selected_contents: bool) -> SelectedContentsCopy {
        let text = selected_text(self.main_thread, document);
        let html = selected_html(self.main_thread, document);
        if text.is_empty() && html.is_empty() {
            return SelectedContentsCopy::NothingSelected;
        }
        if leave_selected_contents {
            return SelectedContentsCopy::Left;
        }
        (clipboard_hooks(self.main_thread).write_selected_contents)(document.cell(), &html, &text);
        SelectedContentsCopy::Copied
    }

    fn request_paste(&mut self, document: NodeRef, mode: PasteMode) -> EventResult {
        (clipboard_hooks(self.main_thread).request_paste)(document.cell(), mode)
    }

    // https://w3c.github.io/clipboard-apis/#the-copy-action
    fn perform_copy_action(&mut self, trigger: ClipboardActionTrigger) -> bool {
        let Some(document) = self.state.active_document() else {
            return false;
        };
        if !self.state.fully_active {
            return false;
        }

        // 1. If the script-triggered flag is set, then
        //    1. If the script-may-access-clipboard flag is unset, then
        //       1. Return false from the copy action, terminate this algorithm
        // INTEROP: Browsers fire the copy event before they check whether script may access the clipboard, so that web
        //          apps can implement their own editor. They do not change the clipboard in that case.
        let may_access_clipboard =
            trigger == ClipboardActionTrigger::User || script_may_access_clipboard(self.main_thread, document);

        // INTEROP: With clipboard access, a script clipboard command on a selected password input is a successful no-op.
        if trigger == ClipboardActionTrigger::Script
            && may_access_clipboard
            && has_selected_password_input(self.state.focused_area())
        {
            return true;
        }

        // 2. Fire a clipboard event named copy.
        let event_was_not_canceled = self.fire_clipboard_event(document, ClipboardAction::Copy, may_access_clipboard);

        // NB: The event listeners can make the document inactive, for example by removing its iframe.
        if !may_access_clipboard || !is_fully_active(document) {
            return false;
        }

        // 3. If the event was not canceled, then:
        if event_was_not_canceled {
            // 1. Copy the selected contents, if any, to the clipboard. Implementations should create alternate text/html
            //    and text/plain clipboard formats when content in a web page is selected.
            let copy = self.copy_selected_contents(document, false);

            // INTEROP: Browsers return false from a script-triggered copy if nothing is selected.
            if trigger == ClipboardActionTrigger::Script && copy == SelectedContentsCopy::NothingSelected {
                return false;
            }

            // FIXME: 2. Fire a clipboard event named clipboardchange.
        }
        // 4. Else, if the event was canceled, then:
        //    1. Call the write content to the clipboard algorithm, passing on the DataTransferItemList list items, a
        //       clear-was-called flag and a types-to-clear list.
        // NB: The hook that fired the event wrote its content to the clipboard.

        // 5. Return true from the copy action.
        true
    }

    // https://w3c.github.io/clipboard-apis/#the-cut-action
    fn perform_cut_action(&mut self, trigger: ClipboardActionTrigger) -> bool {
        let Some(document) = self.state.active_document() else {
            return false;
        };
        if !self.state.fully_active {
            return false;
        }

        // 1. If the script-triggered flag is set, then
        //    1. If the script-may-access-clipboard flag is unset, then
        //       1. Return false from the cut action, terminate this algorithm
        // INTEROP: Browsers fire the cut event before they check whether script may access the clipboard, so that web
        //          apps can implement their own editor. They do not change the clipboard or the document in that case.
        let may_access_clipboard =
            trigger == ClipboardActionTrigger::User || script_may_access_clipboard(self.main_thread, document);

        // INTEROP: With clipboard access, a script clipboard command on a selected password input is a successful no-op.
        if trigger == ClipboardActionTrigger::Script
            && may_access_clipboard
            && has_selected_password_input(self.state.focused_area())
        {
            return true;
        }

        // 2. Fire a clipboard event named cut.
        let event_was_not_canceled = self.fire_clipboard_event(document, ClipboardAction::Cut, may_access_clipboard);

        // NB: The event listeners can make the document inactive, for example by removing its iframe.
        if !may_access_clipboard || !is_fully_active(document) {
            return false;
        }

        // 3. If the event was not canceled, then:
        if event_was_not_canceled {
            // 1. If there is a selection in an editable context where cutting is enabled, then:
            let Some(target) = self.state.input_events_target(self.main_thread) else {
                return false;
            };
            // NB: A read-only text control and a target without a connected scope keep what is selected in them, which
            //     copying only finds out about.
            let read_only = self.state.focused_area().is_some_and(|focused_area| {
                is_text_control(&focused_area) && !is_mutable(self.main_thread, focused_area)
            });
            let scope = target.mouse_selection_scope(self.main_thread);
            let scope_is_gone = trigger == ClipboardActionTrigger::User && !scope.is_some_and(NodeRef::is_connected);

            // 1. Copy the selected contents, if any, to the clipboard. Implementations should create alternate
            //    text/html and text/plain clipboard formats when content in a web page is selected.
            match self.copy_selected_contents(document, read_only || scope_is_gone) {
                // 2. Else, if there is no selection or the context is not editable, then:
                //    1. Return false
                SelectedContentsCopy::NothingSelected => return false,
                SelectedContentsCopy::Left => return read_only,
                SelectedContentsCopy::Copied => {}
            }

            // 2. Remove the contents of the selection from the document and collapse the selection.
            // 4. Queue tasks to fire any events that should fire due to the modification.
            // INTEROP: Browsers do not fire a beforeinput event for a script-triggered cut.
            let mut target = target;
            if trigger == ClipboardActionTrigger::User {
                if self.fire_beforeinput_event(self.handler, InputType::DeleteByCut, InputData::none(), None)
                    == EventResult::Cancelled
                {
                    return true;
                }
                if !self.state.is_active_and_fully_active(document) {
                    return false;
                }
                let Some(current_target) = self.state.input_events_target(self.main_thread) else {
                    return false;
                };
                if current_target.node != target.node
                    || !scope.is_some_and(NodeRef::is_connected)
                    || current_target.mouse_selection_scope(self.main_thread) != scope
                {
                    return false;
                }
                target = current_target;
            }
            target.delete(self.main_thread, InputType::DeleteByCut);

            // FIXME: 3. Fire a clipboard event named clipboardchange.
        }
        // 4. Else, if the event was canceled, then:
        //    1. Call the write content to the clipboard algorithm, passing on the DataTransferItemList list items, a
        //       clear-was-called flag and a types-to-clear list.
        // NB: The hook that fired the event wrote its content to the clipboard.
        //    FIXME: 2. Fire a clipboard event named clipboardchange.

        // 5. Return true from the cut action.
        true
    }

    /// The steps between a keydown event that is not canceled and its keypress event, where the hook that fired the
    /// keydown event did not fire the keypress event: answers what the key gives where they end it.
    fn handle_keydown_before_keypress(
        &mut self,
        input: &KeyStroke,
        document_before_keydown: NodeRef,
        focused_navigable_before_keydown: usize,
    ) -> Option<EventResult> {
        // INTEROP: When keydown moves focus to another navigable, the key fires no keypress and has no default action.
        if self.state.facts.focused_navigable != focused_navigable_before_keydown {
            return Some(EventResult::Handled);
        }

        if is_key(input.key, KeyCode::Key_Menu) {
            if !input.repeat && self.state.is_active_and_fully_active(document_before_keydown) {
                hooks::event_handler_step(
                    self.main_thread,
                    document_before_keydown,
                    EventHandlerStep::ShowKeyboardContextMenu,
                    input.modifiers,
                );
            }
            return Some(EventResult::Handled);
        }

        // INTEROP: Space opens the picker of a date or time input on keydown, so it fires no keypress.
        // NB: The C++ code this replaces read the focused area of the active document without checking for one.
        if is_key(input.key, KeyCode::Key_Space)
            && input.modifiers & (MOD_CTRL | MOD_ALT | MOD_SUPER) == 0
            && let Some(input_element) = is_input(self.state.focused_area())
            && has_date_picker(input_element)
            && input_state::is_mutable(
                self.main_thread,
                input_element,
                input_state::facts(input_state::type_state(input_element)),
            )
        {
            input_activation::show_the_picker_if_applicable(self.main_thread, input_element);
            return Some(EventResult::Handled);
        }

        None
    }

    fn handle_keydown(&mut self, input: &KeyStroke, editing_commands: &[TextEditingCommand]) -> EventResult {
        let key = input.key;
        let mut modifiers = input.modifiers;
        let code_point = input.code_point;
        let Some(document) = self.state.active_document() else {
            return EventResult::Dropped;
        };
        if !self.state.fully_active {
            return EventResult::Dropped;
        }

        // A plain Tab types in a writing suggestion that's showing, rather than moving focus. The suggestion takes the key
        // ahead of the page, as an input method does — so the page sees the keydown but can't cancel it.
        if is_key(key, KeyCode::Key_Tab)
            && modifiers & (MOD_ALT | MOD_CTRL | MOD_SHIFT | MOD_SUPER) == 0
            && editing_follows_caret(document)
            && writing_suggestions::caret_is_at_showing_suggestion(self.main_thread, document)
        {
            let Some(target) = self.state.input_events_target(self.main_thread) else {
                return EventResult::Handled;
            };

            // https://w3c.github.io/uievents/#determine-keydown-keyup-keyCode
            // If an Input Method Editor is processing key input and the event is keydown, return 229.
            let event = self.key_event(KeyEventName::Keydown, input, Some(INPUT_METHOD_KEY_CODE));
            self.fire_keyboard_event(self.handler, &event);
            if !self.state.is_active_and_fully_active(document)
                || self.state.input_events_target(self.main_thread) != Some(target)
            {
                return EventResult::Handled;
            }

            // A keydown listener that moved the caret or changed the text leaves nothing to accept.
            let Some(suggestion) = writing_suggestions::accept_suggestion(self.main_thread, document) else {
                return EventResult::Handled;
            };

            fire!(self.fire_beforeinput_event(
                self.handler,
                InputType::InsertText,
                InputData::string(&suggestion),
                None
            ));
            fire!(self.fire_text_input_event(self.handler, InputData::string(&suggestion)));
            if !self.state.is_active_and_fully_active(document)
                || self.state.input_events_target(self.main_thread) != Some(target)
            {
                return EventResult::Handled;
            }
            target.insert(
                self.main_thread,
                InputType::InsertText,
                InputData::string(&suggestion),
                0,
            );
            return EventResult::Handled;
        }

        // https://html.spec.whatwg.org/multipage/interaction.html#close-requests
        // NB: Stopping autoscroll and dismissing a writing suggestion take Escape ahead of fullscreen, below.
        if is_key(key, KeyCode::Key_Escape) && !is_middle_button_scrolling(self.main_thread, document) {
            let suggestion_is_showing = editing_follows_caret(document) && writing_suggestions::is_showing(document);

            // AD-HOC: The spec checks only the document that the close request targets. But while an ancestor document's
            //         element is fullscreen (one containing this document's iframe, e.g.), this document has no fullscreen
            //         element of its own. So check the topmost ancestor document in this process instead — otherwise a
            //         page that cancels Escape in a focused iframe keeps the user in fullscreen.
            let mut topmost_document = document;
            while let Some(container_document) = container_document(topmost_document) {
                topmost_document = container_document;
            }

            // 1. If document's fullscreen element is not null, then:
            if !suggestion_is_showing && fullscreen_element(topmost_document).is_some() {
                // 1. Fully exit fullscreen given document's node navigable's top-level traversable's active document.
                // NB: That document runs the steps in the process holding the top-level traversable, which the chrome
                //     hands the request to.
                hooks::event_handler_step(
                    self.main_thread,
                    document,
                    EventHandlerStep::RequestFullyExitFullscreen,
                    0,
                );
                // 2. Return.
                // NOTE: This does not fire any relevant event, such as keydown; it only causes fullscreenchange to be
                //       eventually fired.
                return EventResult::Handled;
            }
        }

        let native_command_document = input.native_editing_binding_resolved.then_some(document);
        let document_before_keydown = document;
        let focused_area_before_keydown = self.state.focused_area();
        let focused_navigable_before_keydown = self.state.facts.focused_navigable;
        // https://w3c.github.io/uievents/#event-type-keypress
        // If supported by a user agent, this event MUST be dispatched when a key is pressed down, if and only if that key
        // normally produces a character value.
        // AD-HOC: The spec's character values cover only letters, numbers, punctuation and symbols. We fire keypress for
        //         any key that produces a non-control character in the BMP, matching other engines.
        // AD-HOC: For web compat and for interop with other engines, we make an exception here for the Enter key. See:
        //         https://github.com/w3c/uievents/issues/183#issuecomment-448091687 and
        //         https://github.com/w3c/uievents/issues/266#issuecomment-1887917756
        let fires_keypress = (produces_keypress(code_point)
            && !should_ignore_keydown_event(code_point, modifiers, input.should_insert_text))
            || is_enter_key_or_interoperable_enter_key_combo(key, modifiers);

        let mut focused_area_before_keypress = None;
        let mut event = self.key_event(KeyEventName::Keydown, input, None);
        // NB: The hook that fires the keydown event fires the keypress event right after it where nothing below stands
        //     between them, which leaves out the keys that activate or open something.
        event.then_keypress = fires_keypress
            && !is_key(key, KeyCode::Key_Return)
            && !is_key(key, KeyCode::Key_Space)
            && !is_key(key, KeyCode::Key_Menu);
        let (mut dispatch_result, keypress_result) = self.fire_keyboard_events(self.handler, &event);
        if dispatch_result != EventResult::Accepted {
            // A page that handles Tab or Escape itself gets the key, and the writing suggestion is dropped.
            if (is_key(key, KeyCode::Key_Tab) || is_key(key, KeyCode::Key_Escape))
                && let Some(document) = self.state.active_document()
                && editing_follows_caret(document)
            {
                writing_suggestions::dismiss_suggestion(self.main_thread, document);
            }
            return dispatch_result;
        }

        if let Some(keypress_result) = keypress_result {
            if keypress_result != EventResult::Accepted {
                return keypress_result;
            }
        } else if let Some(result) =
            self.handle_keydown_before_keypress(input, document_before_keydown, focused_navigable_before_keydown)
        {
            return result;
        } else if fires_keypress {
            focused_area_before_keypress = self.state.focused_area();
            let event = KeyEventDescription {
                name: KeyEventName::Keypress,
                then_keypress: false,
                ..event
            };
            dispatch_result = self.fire_keyboard_event(self.handler, &event);
            if dispatch_result != EventResult::Accepted {
                return dispatch_result;
            }
        }

        if let Some(native_command_document) = native_command_document {
            // NB: A binding that finds no text to edit, or that has no command that we support, leaves the key to the
            //     browser, which may have a shortcut for it.
            let mut binding_result = EventResult::Accepted;
            for command in editing_commands {
                if !self.state.is_active_and_fully_active(native_command_document) {
                    return EventResult::Dropped;
                }
                let Some(handler) = self.state.focused_event_handler.non_null() else {
                    return EventResult::Dropped;
                };
                let state = key_input_state(self.main_thread, handler);
                let mut command_input = KeyInput {
                    main_thread: &mut *self.main_thread,
                    handler,
                    state,
                };
                let result = command_input.handle_text_editing_command(*command);
                match result {
                    EventResult::Handled => binding_result = result,
                    EventResult::Accepted => {}
                    _ => return result,
                }
                self.refresh_state();
            }
            return binding_result;
        }

        // The compositor already performed this key's default action. Do not scroll twice, or insert text if focus has
        // since moved into an editor. DOM keydown/keypress dispatch above is still required.
        if input.async_scroll_performed_default_action {
            return EventResult::Handled;
        }

        // NB: The C++ code this replaces took the active document here without checking for one.
        let Some(document) = self.state.active_document() else {
            return EventResult::Dropped;
        };
        let focused_area = self.state.focused_area();

        if let Some(select) = focused_area.filter(|node| node.class_id().is_a(NodeClassId::HTMLSelectElement)) {
            // A drop-down box takes the keys that open it, and those that move through its options.
            let dropdown_modifiers = modifiers & !MOD_KEYPAD;
            let is_vertical_arrow = is_key(key, KeyCode::Key_Down) || is_key(key, KeyCode::Key_Up);
            // A space that continues a type-ahead search is part of the search.
            let opens_the_picker = (is_key(key, KeyCode::Key_Space)
                && dropdown_modifiers == 0
                && !hooks::select_step(self.main_thread, select, SelectStep::TypeAheadIsSearching))
                || (is_vertical_arrow && dropdown_modifiers == MOD_ALT)
                || (cfg!(target_os = "macos") && is_vertical_arrow && dropdown_modifiers == 0);
            let dropdown_key = match key {
                _ if opens_the_picker => Some(DropDownKey::Open),
                _ if dropdown_modifiers != 0 => None,
                _ if is_key(key, KeyCode::Key_Down) || is_key(key, KeyCode::Key_Right) => Some(DropDownKey::Down),
                _ if is_key(key, KeyCode::Key_Up) || is_key(key, KeyCode::Key_Left) => Some(DropDownKey::Up),
                _ if is_key(key, KeyCode::Key_PageDown) => Some(DropDownKey::PageDown),
                _ if is_key(key, KeyCode::Key_PageUp) => Some(DropDownKey::PageUp),
                _ if is_key(key, KeyCode::Key_Home) => Some(DropDownKey::Home),
                _ if is_key(key, KeyCode::Key_End) => Some(DropDownKey::End),
                _ => None,
            };
            if let Some(dropdown_key) = dropdown_key
                && Some(select) == focused_area_before_keydown
                && select_rendering::handle_dropdown_key(self.main_thread, select, dropdown_key)
            {
                return EventResult::Handled;
            }

            // NB: The default action of a key for the select element runs in Rust/src/html/select_rendering.rs. Only
            //     these keys, without a modifier key but Shift, move through the options of a list box.
            let list_box_modifiers = modifiers & !MOD_KEYPAD;
            let mut list_box_key = None;
            if list_box_modifiers == 0 || list_box_modifiers == MOD_SHIFT {
                list_box_key = match key {
                    _ if is_key(key, KeyCode::Key_Down) => Some(ListBoxKey::Down),
                    _ if is_key(key, KeyCode::Key_Up) => Some(ListBoxKey::Up),
                    _ if is_key(key, KeyCode::Key_Home) => Some(ListBoxKey::Home),
                    _ if is_key(key, KeyCode::Key_End) => Some(ListBoxKey::End),
                    _ => None,
                };
            }
            let types_a_character = code_point >= u32::from(b' ')
                && !(0x7f..=0x9f).contains(&code_point)
                && !is_unicode_surrogate(code_point)
                && !should_ignore_keydown_event(code_point, modifiers, input.should_insert_text);
            if (list_box_key.is_some() || types_a_character)
                && select_rendering::handle_key(
                    self.main_thread,
                    select,
                    list_box_key,
                    list_box_modifiers == MOD_SHIFT,
                    types_a_character,
                    code_point,
                )
            {
                return EventResult::Handled;
            }
        }

        if let Some(element) = is_input(focused_area)
            && Some(element) == focused_area_before_keydown
        {
            let handled = match modifiers & !MOD_KEYPAD {
                MOD_ALT if is_key(key, KeyCode::Key_Down) => {
                    data_list_suggestions::show_data_list_suggestions(self.main_thread, element)
                }
                0 if is_key(key, KeyCode::Key_Down) => {
                    data_list_suggestions::move_highlight(self.main_thread, element, true)
                }
                0 if is_key(key, KeyCode::Key_Up) => {
                    data_list_suggestions::move_highlight(self.main_thread, element, false)
                }
                0 if is_key(key, KeyCode::Key_Return) => {
                    data_list_suggestions::accept_highlighted_suggestion(self.main_thread, element)
                }
                0 if is_key(key, KeyCode::Key_Escape) => data_list_suggestions::close_data_list_suggestions(element),
                _ => false,
            };
            if handled {
                return EventResult::Handled;
            }
        }

        // NB: A focused date or time input edits its fields with the keyboard.
        if let Some(input_element) = is_input(focused_area).filter(|input| has_date_picker(*input)) {
            let field_key = match key {
                _ if is_key(key, KeyCode::Key_Tab) => DateTimeFieldKey::Tab,
                _ if is_key(key, KeyCode::Key_Left) => DateTimeFieldKey::Left,
                _ if is_key(key, KeyCode::Key_Right) => DateTimeFieldKey::Right,
                _ if is_key(key, KeyCode::Key_Home) => DateTimeFieldKey::Home,
                _ if is_key(key, KeyCode::Key_End) => DateTimeFieldKey::End,
                _ if is_key(key, KeyCode::Key_Up) => DateTimeFieldKey::Up,
                _ if is_key(key, KeyCode::Key_Down) => DateTimeFieldKey::Down,
                _ if is_key(key, KeyCode::Key_Backspace) => DateTimeFieldKey::Backspace,
                _ if is_key(key, KeyCode::Key_Delete) => DateTimeFieldKey::Delete,
                _ => DateTimeFieldKey::Other,
            };
            let has_command_modifier = modifiers & (MOD_CTRL | MOD_ALT | MOD_SUPER) != 0;
            if date_time_fields::handle_key(
                self.main_thread,
                input_element,
                field_key,
                has_command_modifier,
                modifiers & MOD_SHIFT != 0,
                code_point,
            ) {
                return EventResult::Handled;
            }
        }

        // AD-HOC: Like in other engines, the arrow and page keys step the value of a range input.
        if let Some(input_element) = is_input(focused_area)
            && Some(input_element) == focused_area_before_keydown
            && self.handle_range_key(input_element, key, modifiers & !MOD_KEYPAD)
        {
            return EventResult::Handled;
        }

        // AD-HOC: The spec leaves keyboard navigation within a radio button group to platform conventions. The arrow keys
        //         move the focus within the group, and check the radio button they move it to.
        if let Some(input_element) = is_input(focused_area)
            && Some(input_element) == focused_area_before_keydown
            && self.handle_radio_button_key(input_element, &event)
        {
            return EventResult::Handled;
        }

        if modifiers & MOD_CTRL == 0 && is_key(key, KeyCode::Key_Tab) {
            if !self.state.fully_active {
                return EventResult::Dropped;
            }
            let direction = if modifiers & MOD_SHIFT != 0 {
                SequentialFocusDirection::Backward
            } else {
                SequentialFocusDirection::Forward
            };
            return if navigate_focus_sequentially(self.main_thread, document, direction) {
                EventResult::Handled
            } else {
                EventResult::Dropped
            };
        }

        // https://html.spec.whatwg.org/multipage/interaction.html#close-requests
        // FIXME: Close requests should queue a global task on the user interaction task source, given `document`'s relevant global object.
        if is_key(key, KeyCode::Key_Escape) {
            // NB: Exit autoscroll if active before handling other close requests.
            if is_middle_button_scrolling(self.main_thread, document) {
                hooks::event_handler_step(self.main_thread, document, EventHandlerStep::StopMiddleButtonScroll, 0);
                return EventResult::Handled;
            }

            // AD-HOC: The spec treats any Escape keydown that the page doesn't cancel as a close request. But while a
            //         writing suggestion shows, Escape only dismisses it, as it does in native text fields — so dismissing
            //         a suggestion in a modal dialog doesn't also close the dialog.
            if editing_follows_caret(document) && writing_suggestions::is_showing(document) {
                writing_suggestions::dismiss_suggestion(self.main_thread, document);
                return EventResult::Handled;
            }

            // 7. Let closedSomething be the result of processing close watchers on document's relevant global object.
            // NB: A fully active document has a Window.
            let closed_something = document
                .window()
                .is_some_and(|window| process_close_watchers(self.main_thread, window));

            // 8. If closedSomething is true, then return.
            if closed_something {
                return EventResult::Handled;
            }

            // 9. Alternative processing: Otherwise, there was nothing watching for a close request. The user agent may
            //    instead interpret this interaction as some other action, instead of interpreting it as a close request.
            // https://wicg.github.io/scroll-to-text-fragment/#indicating-the-text-match
            // The UA should provide to the user some method of dismissing the match, such that the
            // matched text no longer appears visually indicated.
            if hooks::event_handler_step(
                self.main_thread,
                document,
                EventHandlerStep::DismissTextFragmentIndication,
                0,
            ) == EventResult::Handled
            {
                return EventResult::Handled;
            }

            // NB: Processing the close watchers runs script.
            self.refresh_state();
        }

        // https://w3c.github.io/clipboard-apis/#clipboard-actions
        // AD-HOC: These editing action shortcut keys are not specified anywhere, but the combinations are universal.
        if modifiers & MOD_PLATFORM_CTRL != 0 && modifiers & (MOD_SHIFT | MOD_ALT) == 0 {
            let step = match key {
                _ if is_key(key, KeyCode::Key_A) => {
                    self.select_all(document);
                    return EventResult::Handled;
                }
                _ if is_key(key, KeyCode::Key_C) || is_key(key, KeyCode::Key_X) => {
                    if self.state.active_document().is_none() || !self.state.fully_active {
                        return EventResult::Dropped;
                    }
                    if is_key(key, KeyCode::Key_C) {
                        self.perform_copy_action(ClipboardActionTrigger::User);
                    } else {
                        self.perform_cut_action(ClipboardActionTrigger::User);
                    }
                    return EventResult::Handled;
                }
                _ if is_key(key, KeyCode::Key_V) => return self.request_paste(document, PasteMode::AllMimeTypes),
                _ => None,
            };
            if let Some(step) = step {
                return hooks::event_handler_step(self.main_thread, document, step, 0);
            }
            if is_key(key, KeyCode::Key_Z) {
                perform_history_action(self.main_thread, document, HistoryAction::Undo);
                return EventResult::Handled;
            }
            // INTEROP: Chromium redoes on Ctrl+Y on Windows and Linux; on macOS Cmd+Y is not a redo shortcut.
            if !cfg!(target_os = "macos") && is_key(key, KeyCode::Key_Y) {
                perform_history_action(self.main_thread, document, HistoryAction::Redo);
                return EventResult::Handled;
            }
        }
        // AD-HOC: Nor are the clipboard shortcuts of the Insert and Delete keys, or the keyboard's own Copy, Cut, and Paste
        //         keys. Shift+Delete cuts only what is selected, and deletes forward otherwise.
        let held = modifiers & (MOD_ALT | MOD_CTRL | MOD_SHIFT | MOD_SUPER);
        if (is_key(key, KeyCode::Key_Insert) && held == MOD_SHIFT) || (is_key(key, KeyCode::Key_Paste) && held == 0) {
            return self.request_paste(document, PasteMode::AllMimeTypes);
        }
        let copies =
            (is_key(key, KeyCode::Key_Insert) && held == MOD_CTRL) || (is_key(key, KeyCode::Key_Copy) && held == 0);
        let cuts = (is_key(key, KeyCode::Key_Delete) && held == MOD_SHIFT && self.has_selected_content(document))
            || (is_key(key, KeyCode::Key_Cut) && held == 0);
        if copies || cuts {
            if self.state.active_document().is_none() || !self.state.fully_active {
                return EventResult::Dropped;
            }
            if copies {
                self.perform_copy_action(ClipboardActionTrigger::User);
            } else {
                self.perform_cut_action(ClipboardActionTrigger::User);
            }
            return EventResult::Handled;
        }
        if modifiers & MOD_PLATFORM_CTRL != 0 && modifiers & MOD_SHIFT != 0 && is_key(key, KeyCode::Key_V) {
            // INTEROP: On macOS the system-wide Paste and Match Style shortcut also holds Option. Gecko accepts it with and
            //          without Option, and Blink accepts it with Option.
            if cfg!(target_os = "macos") || modifiers & MOD_ALT == 0 {
                return self.request_paste(document, PasteMode::PlainTextOnly);
            }
        }
        if modifiers & MOD_PLATFORM_CTRL != 0
            && modifiers & MOD_SHIFT != 0
            && modifiers & MOD_ALT == 0
            && is_key(key, KeyCode::Key_Z)
        {
            perform_history_action(self.main_thread, document, HistoryAction::Redo);
            return EventResult::Handled;
        }

        // NB: Enter submits the form of an input without text to edit as well, such as a checkbox, but not if the input
        //     only got the focus from a listener of the keypress event.
        if is_key(key, KeyCode::Key_Return)
            && modifiers & !(MOD_KEYPAD | MOD_SHIFT) == 0
            && let Some(input_element) = is_input(self.state.focused_area())
            && !is_text_entry_control(input_element)
            && Some(input_element) == focused_area_before_keypress
        {
            input_interaction::handle_return_key(self.main_thread, input_element, modifiers);
            return EventResult::Handled;
        }

        if let Some(target) = self.state.input_events_target(self.main_thread) {
            return self.handle_key_for_input_events_target(target, document, input, &mut modifiers);
        }

        if let Some(selection) = get_selection(document)
            && !selection.is_composed_collapsed(self.main_thread)
            && modifiers & MOD_SHIFT != 0
        {
            let granularity = if modifiers & MOD_PLATFORM_WORD_JUMP != 0 {
                SelectionGranularity::Word
            } else {
                SelectionGranularity::Character
            };
            let direction = if is_key(key, KeyCode::Key_Right) {
                Some(SelectionDirection::Forward)
            } else if is_key(key, KeyCode::Key_Left) {
                Some(SelectionDirection::Backward)
            } else {
                None
            };
            if let Some(direction) = direction {
                modify(
                    self.main_thread,
                    document,
                    SelectionAlteration::Extend,
                    direction,
                    granularity,
                );
                return EventResult::Handled;
            }
        }

        self.scroll_for_key(document, key, modifiers)
    }

    /// The default action of a key for the InputEventsTarget of the document, and where it has none, scrolling.
    fn handle_key_for_input_events_target(
        &mut self,
        target: InputEventsTarget,
        document: NodeRef,
        input: &KeyStroke,
        modifiers: &mut u32,
    ) -> EventResult {
        let mut key = input.key;
        let code_point = input.code_point;
        if let Some(delete_result) = self.handle_delete_key(target, input) {
            return delete_result;
        }

        let focused_area = self.state.focused_area();
        use InputEventsTargetMovement as Movement;

        if cfg!(target_os = "macos") && *modifiers & MOD_SUPER != 0 {
            if is_key(key, KeyCode::Key_Left) {
                key = KeyCode::Key_Home as u32;
                *modifiers &= !MOD_SUPER;
            }
            if is_key(key, KeyCode::Key_Right) {
                key = KeyCode::Key_End as u32;
                *modifiers &= !MOD_SUPER;
            }
            if is_key(key, KeyCode::Key_Up) || is_key(key, KeyCode::Key_Down) {
                // On macOS, Command+Up/Down is the editing-host equivalent of document Home/End. Preserve Shift so
                // the same command extends the selection instead of collapsing it.
                let movement = if is_key(key, KeyCode::Key_Up) {
                    Movement::StartOfDocument
                } else {
                    Movement::EndOfDocument
                };
                target.move_cursor(self.main_thread, movement, collapse_unless_shift(*modifiers));
                return EventResult::Handled;
            }
        }
        let modifiers = *modifiers;

        if is_key(key, KeyCode::Key_Left) || is_key(key, KeyCode::Key_Right) {
            let left = is_key(key, KeyCode::Key_Left);
            let by_word = modifiers & MOD_PLATFORM_WORD_JUMP != 0;
            let collapse = collapse_unless_shift(modifiers);
            let rtl = focused_area.is_some_and(|element| {
                hooks::resolved_keyword(self.main_thread, element, property_id::DIRECTION) == Some(keyword::RTL)
            });
            let mut forward = left == rtl;
            if collapse
                && !by_word
                && let Some(step) = target.character_arrow_step(self.main_thread, rtl, forward)
            {
                match step {
                    CharacterArrowStep::Reverse => forward = !forward,
                    CharacterArrowStep::Position { node, offset, upstream } => {
                        target.set_selection_anchor(self.main_thread, node, offset, upstream);
                        if !target.is_text_control() {
                            changes::selection_moved_by_user(self.main_thread, document, false);
                        }
                        return EventResult::Handled;
                    }
                }
            }
            let movement = match (by_word, forward) {
                (false, false) => Movement::PreviousCharacter,
                (false, true) => Movement::NextCharacter,
                (true, false) => Movement::PreviousWord,
                (true, true) => Movement::NextWord,
            };
            target.move_cursor(self.main_thread, movement, collapse);
            return EventResult::Handled;
        }

        // AD-HOC: Like in other engines, the up and down arrow keys step the value of a number input.
        if (is_key(key, KeyCode::Key_Up) || is_key(key, KeyCode::Key_Down))
            && modifiers & !MOD_KEYPAD == 0
            && let Some(input_element) = is_input(focused_area)
            && input_state::type_state(input_element) == INPUT_TYPE_STATE_NUMBER
        {
            step_for_user_interaction(self.main_thread, input_element, is_key(key, KeyCode::Key_Down), true);
            return EventResult::Handled;
        }

        if is_key(key, KeyCode::Key_Up) || is_key(key, KeyCode::Key_Down) {
            let movement = if is_key(key, KeyCode::Key_Up) {
                Movement::PreviousLine
            } else {
                Movement::NextLine
            };
            target.move_cursor(self.main_thread, movement, collapse_unless_shift(modifiers));
            return EventResult::Handled;
        }

        if is_key(key, KeyCode::Key_PageUp) || is_key(key, KeyCode::Key_PageDown) {
            // Shift+Page Up/Down extends the selection by a page. A plain Page Up/Down moves the cursor by a page too in
            // multi-line text, except on macOS, where it only scrolls, as it does in the platform's own text views. In a
            // single-line input, it scrolls the page as if the input weren't focused.
            let collapse = if modifiers & MOD_SHIFT != 0 {
                Some(false)
            } else if !cfg!(target_os = "macos") && modifiers & !MOD_KEYPAD == 0 && is_input(focused_area).is_none() {
                Some(true)
            } else {
                None
            };
            if let Some(collapse) = collapse {
                let movement = if is_key(key, KeyCode::Key_PageUp) {
                    Movement::PreviousPage
                } else {
                    Movement::NextPage
                };
                target.move_cursor(self.main_thread, movement, collapse);
                return EventResult::Handled;
            }
        }

        if is_key(key, KeyCode::Key_Home) || is_key(key, KeyCode::Key_End) {
            let is_home = is_key(key, KeyCode::Key_Home);
            let collapse = collapse_unless_shift(modifiers);
            let modifiers_without_shift_or_keypad = modifiers & !(MOD_SHIFT | MOD_KEYPAD);
            let movement = if modifiers_without_shift_or_keypad == 0
                && focused_area.is_some_and(|node| node.class_id().is_a(NodeClassId::HTMLTextAreaElement))
            {
                // NB: The focused textarea moves its own cursor, whichever target edits.
                if let Some(textarea) = focused_area {
                    let movement = if is_home {
                        Movement::StartOfCurrentLine
                    } else {
                        Movement::EndOfCurrentLine
                    };
                    text_control_editing::move_cursor_for_user(self.main_thread, textarea, movement, collapse);
                }
                return EventResult::Handled;
            } else if modifiers_without_shift_or_keypad == MOD_CTRL {
                if is_home {
                    Movement::StartOfDocument
                } else {
                    Movement::EndOfDocument
                }
            } else if is_home {
                Movement::Start
            } else {
                Movement::End
            };
            target.move_cursor(self.main_thread, movement, collapse);
            return EventResult::Handled;
        }

        // Ignore Mod_Keypad when determining behavior - it only indicates key location (numpad vs standard).
        let significant_modifiers = modifiers & !MOD_KEYPAD;
        if is_key(key, KeyCode::Key_Return) && (significant_modifiers == 0 || significant_modifiers == MOD_SHIFT) {
            let mut input_type = if significant_modifiers == MOD_SHIFT {
                InputType::InsertLineBreak
            } else {
                InputType::InsertParagraph
            };

            // Form controls always use insertLineBreak rather than insertParagraph.
            if target.is_text_control() {
                input_type = InputType::InsertLineBreak;
            }
            // If the editing host is contenteditable="plaintext-only", we force a line break.
            // NB: We check the selection's editing host rather than focused_area because with nested
            //     contenteditable elements, the focused element may differ from where the selection is.
            else if let Some(selection) = get_selection(document)
                && let Some(((start_container, _), _)) = selection.points(self.main_thread)
                && let Some(editing_host) = editing_host(self.main_thread, start_container)
                && editing_host
                    .html_element_prefix()
                    .is_some_and(|prefix| prefix.content_editable_state() == CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY)
            {
                input_type = InputType::InsertLineBreak;
            }

            return self.fire_input_events_and_edit(
                target,
                input_type,
                InputData::code_point(code_point),
                InputData::code_point(u32::from(b'\n')),
                InputEventsTargetEdit::ReturnKey { modifiers },
                u32::from(b'\n'),
            );
        }

        // FIXME: Text editing shortcut keys (copy/paste etc.) should be handled here.
        if !should_ignore_keydown_event(code_point, modifiers, input.should_insert_text) {
            return self.fire_input_events_and_edit(
                target,
                InputType::InsertText,
                InputData::code_point(code_point),
                InputData::code_point(code_point),
                InputEventsTargetEdit::Insert,
                code_point,
            );
        }

        self.scroll_for_key(document, key, modifiers)
    }

    /// Selects everything that the user edits in `document`, or else all of it.
    fn select_all(&mut self, document: NodeRef) {
        let Some(selection) = get_selection(document) else {
            return;
        };
        if let Some(target) = self.state.input_events_target(self.main_thread) {
            target.select_all(self.main_thread);
        } else if let Some(host) = active_editing_host(self.main_thread, document) {
            select_all_in_editing_host(self.main_thread, host);
        } else if let Some(body) = body_element(document) {
            let _ = selection.select_all_children(self.main_thread, body);
        }
    }

    fn scroll_for_key(&mut self, document: NodeRef, key: u32, modifiers: u32) -> EventResult {
        // NB: Only Space asks for the focused area of the document, which script may have made inactive by now.
        let focused_area = if !is_key(key, KeyCode::Key_Space) || self.state.active_document() == Some(document) {
            self.state.focused_area()
        } else {
            focused_area(document)
        };
        let Some(scroll) = key_scroll(key, modifiers, focused_area) else {
            return EventResult::Accepted;
        };
        (pointers_hooks(self.main_thread).scroll_for_key.get(self.main_thread))(
            self.handler,
            document.cell(),
            key,
            scroll,
        );
        EventResult::Handled
    }

    fn handle_range_key(&mut self, input: NodeRef, key: u32, modifiers: u32) -> bool {
        if input_state::type_state(input) != INPUT_TYPE_STATE_RANGE {
            return false;
        }
        if modifiers & (MOD_ALT | MOD_CTRL | MOD_SUPER) != 0 {
            return false;
        }

        let (is_down, n) = match key {
            _ if is_key(key, KeyCode::Key_Left) || is_key(key, KeyCode::Key_Down) => (true, 1),
            _ if is_key(key, KeyCode::Key_PageDown) => (true, 10),
            _ if is_key(key, KeyCode::Key_Right) || is_key(key, KeyCode::Key_Up) => (false, 1),
            _ if is_key(key, KeyCode::Key_PageUp) => (false, 10),
            _ => return false,
        };
        step_for_range_key(self.main_thread, input, is_down, n)
    }

    fn handle_radio_button_key(&mut self, input: NodeRef, event: &KeyEventDescription) -> bool {
        if input_state::type_state(input) != INPUT_TYPE_STATE_RADIO_BUTTON {
            return false;
        }
        if event.modifiers & (MOD_ALT | MOD_CTRL | MOD_SUPER) != 0 {
            return false;
        }

        let key = event.key;
        let forward = match key {
            _ if is_key(key, KeyCode::Key_Down) => true,
            _ if is_key(key, KeyCode::Key_Up) => false,
            _ if is_key(key, KeyCode::Key_Right) || is_key(key, KeyCode::Key_Left) => {
                let left_to_right = match hooks::resolved_keyword(self.main_thread, input, property_id::DIRECTION) {
                    Some(direction) => direction == keyword::LTR,
                    None => directionality(self.main_thread, input) == DIRECTIONALITY_LTR,
                };
                is_key(key, KeyCode::Key_Right) == left_to_right
            }
            _ => return false,
        };

        let Some(neighbor) = radio_button_group_neighbor(self.main_thread, input, forward) else {
            return false;
        };
        run_focusing_steps(
            self.main_thread,
            Some(neighbor),
            None,
            FocusTrigger::Key,
            ScrollIntoViewOnFocus::Yes,
            RequestedFocusVisibility::Unspecified,
        );
        // NB: A focus event listener can have changed the input's type, and then the click mustn't activate it.
        if input_state::type_state(neighbor) == INPUT_TYPE_STATE_RADIO_BUTTON {
            event.fire_a_click_event(self.main_thread, neighbor);
        }
        true
    }
}

/// The state of `handler`: the one the steps have where it is theirs, and a fresh one for the handler of another
/// navigable.
fn key_input_state_of(input: &mut KeyInput<'_, '_>, handler: EventHandlerRef) -> KeyInputState {
    if handler == input.handler {
        return input.state;
    }
    key_input_state(input.main_thread, handler)
}

fn is_middle_button_scrolling(main_thread: &mut MayRunScript<'_>, document: NodeRef) -> bool {
    hooks::event_handler_step(main_thread, document, EventHandlerStep::IsMiddleButtonScrolling, 0)
        == EventResult::Handled
}

/// The body of `document`, or else its root.
pub(crate) fn body_or_root(document: NodeRef) -> NodeRef {
    body_element(document).unwrap_or(document)
}

/// The container document of `document`: the node document of the container of its node navigable, if that is in this
/// process. https://html.spec.whatwg.org/multipage/document-sequences.html#doc-container-document
pub(crate) fn container_document(document: NodeRef) -> Option<NodeRef> {
    container_of_node_navigable(document).map(NodeRef::document)
}

/// Handles a key that the user pressed in the navigable of `handler`. The editing commands are those that the platform's key
/// bindings resolved the key to, if `native_editing_binding_resolved`. Runs script.
pub fn handle_keydown(
    cx: impl OnMainThread,
    handler: EventHandlerRef,
    key: &KeyStroke,
    editing_commands: &[TextEditingCommand],
) -> EventResult {
    let mut main_thread = MayRunScript::of(cx);
    KeyInput::new(&mut main_thread, handler).handle_keydown(key, editing_commands)
}

/// Fires keyup for a key that the user released in the navigable of `handler`. Runs script.
pub fn handle_keyup(cx: impl OnMainThread, handler: EventHandlerRef, key: &KeyStroke) -> EventResult {
    let mut main_thread = MayRunScript::of(cx);
    let mut key_input = KeyInput::new(&mut main_thread, handler);
    let event = key_input.key_event(KeyEventName::Keyup, key, None);
    key_input.fire_keyboard_event(handler, &event)
}

/// Replaces what is selected in the navigable of `document` with `text`, by means of a spell checker, auto-correct,
/// writing suggestions or similar. Runs script.
/// https://w3c.github.io/input-events/#interface-InputEvent-Attributes
pub fn insert_replacement_text(cx: impl OnMainThread, document: &NodeCell, text: &ak::Utf16String) -> EventResult {
    let (mut main_thread, document) = bindings::may_run_script_and_node(cx, document);
    replace_selected_text(&mut main_thread, document, text)
}

/// See [`insert_replacement_text`].
pub(crate) fn replace_selected_text(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    text: &ak::Utf16String,
) -> EventResult {
    let Some(handler) = hooks::event_handler_of_document(main_thread, document).non_null() else {
        return EventResult::Dropped;
    };
    // FIXME: For an editing host, data should be null and dataTransfer should hold the text, but InputEvent has no
    //        dataTransfer yet.
    KeyInput::new(main_thread, handler).insert_text(InputType::InsertReplacementText, InputData::string(text))
}

/// Performs the clipboard action, copy or cut, in the navigable of `document`, as the trigger asks. Answers what the
/// action returns, or false where `document` is not the active document of a navigable. Runs script.
pub(crate) fn perform_clipboard_action(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    action: ClipboardAction,
    trigger: ClipboardActionTrigger,
) -> bool {
    let Some(handler) = hooks::event_handler_of_document(main_thread, document).non_null() else {
        return false;
    };
    let mut key_input = KeyInput::new(main_thread, handler);
    match action {
        ClipboardAction::Copy => key_input.perform_copy_action(trigger),
        ClipboardAction::Cut => key_input.perform_cut_action(trigger),
    }
}

/// Copies or cuts what is selected in the navigable of `document`, as the user does. Runs script.
pub fn copy_or_cut_selection(cx: impl OnMainThread, document: &NodeCell, action: ClipboardAction) {
    let (mut main_thread, document) = bindings::may_run_script_and_node(cx, document);
    perform_clipboard_action(&mut main_thread, document, action, ClipboardActionTrigger::User);
}

/// Selects everything in the navigable of `document`, as the user does. Runs script.
pub fn select_all(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = bindings::may_run_script_and_node(cx, document);
    if let Some(handler) = hooks::event_handler_of_document(&mut main_thread, document).non_null() {
        KeyInput::new(&mut main_thread, handler).select_all(document);
    }
}

/// The target of a clipboard event that `document` fires.
/// https://w3c.github.io/clipboard-apis/#clipboard-event-target
pub fn clipboard_event_target_of_document(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    clipboard_event_target(&mut main_thread, document, focused_area(document)).map(|node| NonNull::from(node.cell()))
}

/// What handles the input events of the navigable of `document`, or null if it is not the active document of one.
pub fn event_handler_of_document(cx: impl OnMainThread, document: &NodeCell) -> EventHandlerRef {
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    hooks::event_handler_of_document(&mut main_thread, document)
}

/// Inserts the content that the user pastes in the navigable of `handler`. Runs script.
pub fn insert_pasted_content(
    cx: impl OnMainThread,
    handler: EventHandlerRef,
    text: &ak::Utf16String,
    html: Option<&ak::Utf16String>,
) {
    let mut main_thread = MayRunScript::of(cx);
    // NB: The strings outlive the call, which keeps their references.
    let data = InputData {
        string: text.raw_identity(),
        code_point: 0,
        has_code_point: false,
        html: html.map_or(0, ak::Utf16String::raw_identity),
        has_html: html.is_some(),
    };
    KeyInput::new(&mut main_thread, handler).insert_text(InputType::InsertFromPaste, data);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypress_is_produced_by_characters_of_the_basic_multilingual_plane() {
        assert!(produces_keypress(u32::from(b'a')));
        assert!(produces_keypress(0xe9));
        assert!(!produces_keypress(0x1b));
        assert!(!produces_keypress(0x85));
        assert!(!produces_keypress(0xd800));
        assert!(!produces_keypress(0x1f600));
    }

    #[test]
    fn enter_with_shift_or_ctrl_is_an_enter_key_combo() {
        let enter = KeyCode::Key_Return as u32;
        assert!(is_enter_key_or_interoperable_enter_key_combo(enter, 0));
        assert!(is_enter_key_or_interoperable_enter_key_combo(enter, MOD_KEYPAD));
        assert!(is_enter_key_or_interoperable_enter_key_combo(enter, MOD_SHIFT));
        assert!(is_enter_key_or_interoperable_enter_key_combo(enter, MOD_CTRL));
        assert!(!is_enter_key_or_interoperable_enter_key_combo(enter, MOD_ALT));
        assert!(!is_enter_key_or_interoperable_enter_key_combo(
            KeyCode::Key_Space as u32,
            0
        ));
    }
}

const _: () = assert!(size_of::<EventResult>() == 1);
const _: () = assert!(size_of::<TextEditingCommand>() == 2);
