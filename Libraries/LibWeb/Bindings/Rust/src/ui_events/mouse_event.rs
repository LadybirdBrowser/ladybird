/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MouseEvent, https://w3c.github.io/uievents/#interface-mouseevent
//!
//! A MouseEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent of the mouse event kind, so that
//! C++ tells a mouse event apart as cheaply as before. The objects of PointerEvent, WheelEvent and DragEvent hold a
//! MouseEvent as their parent. C++ creates the mouse events of the platform with the free functions of
//! UIEvents/MouseEvent.h, which call into this module and read the attributes of the events through it.

use core::cell::Cell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libweb_rust::dom::direct_getters::{Field, FieldKind, flag16};

use super::event_modifier::EventModifierInit;
use super::pointer_event::PointerEvent;
use super::wheel_event::WheelEvent;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::wrap_wrappable;
use crate::bindings::event_target::{CppEvent, UIEventKind};
use crate::bindings::interface::{Inherits, InterfaceCell, Ref, Wrappable, allocate};
use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::bindings::world::BrandedCallContext;
use crate::html::drag_event::DragEvent;

unsafe extern "C" {
    /// The legacy endpoint of a mouse event, fromElement or toElement, as a Node, if it is one.
    fn web_ui_events_mouse_event_legacy_endpoint(event: *mut c_void, to_element: bool) -> *mut c_void;
    fn web_ui_events_is_mouse_event(event: *mut c_void) -> bool;
}

/// https://w3c.github.io/uievents/#mouseevent
pub(crate) fn is_mouse_event(event: &CppEvent) -> bool {
    // SAFETY: The event is live.
    unsafe { web_ui_events_is_mouse_event(event.as_ptr()) }
}

/// The modifier keys of a MouseEvent, https://w3c.github.io/uievents/#dictdef-eventmodifierinit, as flags of
/// MouseEventData::modifiers, which UIEvents/MouseEvent.h defines as well.
pub(crate) const MODIFIER_CTRL: u16 = 1 << 0;
pub(crate) const MODIFIER_SHIFT: u16 = 1 << 1;
pub(crate) const MODIFIER_ALT: u16 = 1 << 2;
pub(crate) const MODIFIER_META: u16 = 1 << 3;
const MODIFIER_ALT_GRAPH: u16 = 1 << 4;
const MODIFIER_CAPS_LOCK: u16 = 1 << 5;
const MODIFIER_FN: u16 = 1 << 6;
const MODIFIER_FN_LOCK: u16 = 1 << 7;
const MODIFIER_HYPER: u16 = 1 << 8;
const MODIFIER_NUM_LOCK: u16 = 1 << 9;
const MODIFIER_SCROLL_LOCK: u16 = 1 << 10;
const MODIFIER_SUPER: u16 = 1 << 11;
const MODIFIER_SYMBOL: u16 = 1 << 12;
const MODIFIER_SYMBOL_LOCK: u16 = 1 << 13;

/// The state of a MouseEvent, which C++ passes as UIEvents::MouseEventData when it creates one, and receives with the
/// values of the attributes when it reads one.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct MouseEventData {
    screen_x: f64,
    screen_y: f64,
    page_x: f64,
    page_y: f64,
    client_x: f64,
    client_y: f64,
    offset_x: f64,
    offset_y: f64,
    movement_x: f64,
    movement_y: f64,
    button: i16,
    buttons: u16,
    modifiers: u16,
    /// Whether script of a world other than the main one created the event.
    created_in_isolated_world: bool,
}

impl MouseEventData {
    /// The state of a MouseEvent that the user agent creates for user interaction, with the movement left at zero.
    #[allow(clippy::too_many_arguments, reason = "the members of the state")]
    pub(crate) fn of_user_interaction(
        screen: (f64, f64),
        page: (f64, f64),
        client: (f64, f64),
        offset: (f64, f64),
        button: i16,
        buttons: u16,
        modifiers: u16,
    ) -> Self {
        Self {
            screen_x: screen.0,
            screen_y: screen.1,
            page_x: page.0,
            page_y: page.1,
            client_x: client.0,
            client_y: client.1,
            offset_x: offset.0,
            offset_y: offset.1,
            button,
            buttons,
            modifiers,
            ..Self::default()
        }
    }
}

/// The dictionary MouseEventInit of UIEvents/MouseEvent.idl.
pub(crate) struct MouseEventInit {
    pub(crate) parent: EventModifierInit,
    pub(crate) screen_x: f64,
    pub(crate) screen_y: f64,
    pub(crate) client_x: f64,
    pub(crate) client_y: f64,
    pub(crate) movement_x: f64,
    pub(crate) movement_y: f64,
    pub(crate) button: i16,
    pub(crate) buttons: u16,
    pub(crate) related_target: Option<CppInterface>,
}

impl MouseEventInit {
    /// The state of a new MouseEvent that the dictionary describes.
    fn data(&self) -> MouseEventData {
        let modifiers = &self.parent;
        let flags = [
            (modifiers.ctrl_key, MODIFIER_CTRL),
            (modifiers.shift_key, MODIFIER_SHIFT),
            (modifiers.alt_key, MODIFIER_ALT),
            (modifiers.meta_key, MODIFIER_META),
            (modifiers.modifier_alt_graph, MODIFIER_ALT_GRAPH),
            (modifiers.modifier_caps_lock, MODIFIER_CAPS_LOCK),
            (modifiers.modifier_fn, MODIFIER_FN),
            (modifiers.modifier_fn_lock, MODIFIER_FN_LOCK),
            (modifiers.modifier_hyper, MODIFIER_HYPER),
            (modifiers.modifier_num_lock, MODIFIER_NUM_LOCK),
            (modifiers.modifier_scroll_lock, MODIFIER_SCROLL_LOCK),
            (modifiers.modifier_super, MODIFIER_SUPER),
            (modifiers.modifier_symbol, MODIFIER_SYMBOL),
            (modifiers.modifier_symbol_lock, MODIFIER_SYMBOL_LOCK),
        ];
        // https://drafts.csswg.org/cssom-view/#dom-mouseevent-pagex
        // For a newly constructed event, pageX/pageY default to clientX/clientY (scrollX/scrollY are 0).
        // https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx
        // For a newly constructed event with no target, offsetX/offsetY default to clientX/clientY.
        MouseEventData {
            screen_x: self.screen_x,
            screen_y: self.screen_y,
            page_x: self.client_x,
            page_y: self.client_y,
            client_x: self.client_x,
            client_y: self.client_y,
            offset_x: self.client_x,
            offset_y: self.client_y,
            movement_x: self.movement_x,
            movement_y: self.movement_y,
            button: self.button,
            buttons: self.buttons,
            modifiers: flags
                .iter()
                .filter(|(set, _)| *set)
                .fold(0, |flags, (_, flag)| flags | flag),
            created_in_isolated_world: false,
        }
    }

    /// The UIEvent of a new object that the dictionary describes, of an interface that inherits from MouseEvent.
    pub(crate) fn create_event(&self, realm: Gc<Realm>, r#type: &Utf16String, kind: UIEventKind) -> CppEvent {
        let ui = &self.parent.parent;
        let event = CppEvent::create_ui_event_for_owner(
            realm,
            r#type,
            ui.parent.bubbles,
            ui.parent.cancelable,
            ui.parent.composed,
            ui.view,
            ui.detail,
            kind,
        );
        event.set_related_target(self.related_target);
        event
    }
}

// https://w3c.github.io/uievents/#interface-mouseevent
#[derive(Trace)]
pub(crate) struct MouseEvent {
    event: CppEvent,
    #[gc(untraced)]
    data: Cell<MouseEventData>,
    #[gc(untraced)]
    is_pointer_event: bool,
}

impl Wrappable for MouseEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

/// https://w3c.github.io/uievents/#dom-uievent-which
unsafe extern "C" fn mouse_event_which(owner: &InterfaceCell) -> u32 {
    // NB: The owner of the RustUIEvent of a mouse event is a MouseEvent, or an object of an interface inheriting from
    //     it.
    MouseEvent::of_owner(owner).map_or(0, |event| (i32::from(event.data.get().button) + 1) as u32)
}

impl MouseEvent {
    const DATA: usize = offset_of!(Self, data);
    const MODIFIERS: usize = Self::DATA + offset_of!(MouseEventData, modifiers);
    pub(crate) const MOVEMENT_X_GETTER: Field =
        Field::new(Self::DATA + offset_of!(MouseEventData, movement_x), FieldKind::Float64);
    pub(crate) const MOVEMENT_Y_GETTER: Field =
        Field::new(Self::DATA + offset_of!(MouseEventData, movement_y), FieldKind::Float64);
    pub(crate) const CTRL_KEY_GETTER: Field = flag16(Self::MODIFIERS, MODIFIER_CTRL);
    pub(crate) const SHIFT_KEY_GETTER: Field = flag16(Self::MODIFIERS, MODIFIER_SHIFT);
    pub(crate) const ALT_KEY_GETTER: Field = flag16(Self::MODIFIERS, MODIFIER_ALT);
    pub(crate) const META_KEY_GETTER: Field = flag16(Self::MODIFIERS, MODIFIER_META);
    pub(crate) const BUTTON_GETTER: Field =
        Field::new(Self::DATA + offset_of!(MouseEventData, button), FieldKind::Int16);
    pub(crate) const BUTTONS_GETTER: Field =
        Field::new(Self::DATA + offset_of!(MouseEventData, buttons), FieldKind::Uint16);

    /// The MouseEvent that the object of `event`, a RustUIEvent of the mouse event kind, is.
    pub(crate) fn new(event: CppEvent, data: MouseEventData, is_pointer_event: bool) -> Self {
        Self {
            event,
            data: Cell::new(data),
            is_pointer_event,
        }
    }

    /// Makes `object` the owner of the RustUIEvent of its MouseEvent.
    pub(crate) fn set_owner<T: crate::bindings::interface::Interface>(object: Ref<T>, mouse_event: &Self) {
        // SAFETY: The event is the RustUIEvent of the object, whose which attribute the function answers.
        unsafe { mouse_event.event.set_ui_event_owner(object, Some(mouse_event_which)) };
    }

    fn create(vm: &Vm, event: CppEvent, data: MouseEventData) -> Ref<Self> {
        let object = allocate(vm, |_| Self::new(event, data, false));
        Self::set_owner(object, &object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: MouseEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let event = event_init_dict.create_event(cx.realm(), &r#type, UIEventKind::MouseEvent);
        let mut data = event_init_dict.data();
        // NB: Unlike a click that the page's own script dispatches, one that script of another world dispatches may open
        //     a link in a background tab.
        data.created_in_isolated_world =
            wrapper_world_if_set_up(cx.vm(), cx.realm()).is_some_and(|world| !world.is_main_world());
        Ok(Self::create(cx.vm(), event, data))
    }

    /// The state of a new MouseEvent that the dictionary describes.
    pub(crate) fn data_from_init(init: &MouseEventInit) -> MouseEventData {
        init.data()
    }

    /// The MouseEvent that the owner of the RustUIEvent of a mouse event is, or holds as its parent.
    pub(crate) fn of_owner(owner: &InterfaceCell) -> Option<&Self> {
        if let Some(event) = owner.implementation_if::<Self>() {
            return Some(event);
        }
        if let Some(event) = owner.implementation_if::<PointerEvent>() {
            return Some(event.parent());
        }
        if let Some(event) = owner.implementation_if::<WheelEvent>() {
            return Some(event.parent());
        }
        owner.implementation_if::<DragEvent>().map(Inherits::parent)
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    /// Whether the coordinate attributes of the event floor their values.
    fn floors_coordinates(&self) -> bool {
        if self.event.is_trusted() {
            return false;
        }
        // https://w3c.github.io/pointerevents/#dom-pointerevent-screenx
        // For untrusted PointerEvents, coordinates are floored for click, auxclick, and
        // contextmenu events (via the MouseEvent base class). For all other pointer
        // event types, fractional coordinates are preserved.
        if self.is_pointer_event {
            let r#type = self.event.r#type();
            if r#type != "click" && r#type != "auxclick" && r#type != "contextmenu" {
                return false;
            }
        }
        true
    }

    /// The value of a coordinate attribute of the event.
    fn coordinate(&self, value: f64) -> f64 {
        if self.floors_coordinates() {
            value.floor()
        } else {
            value
        }
    }

    /// The state of the event, with the values of its coordinate attributes.
    fn attributes(&self) -> MouseEventData {
        let data = self.data.get();
        if !self.floors_coordinates() {
            return data;
        }
        MouseEventData {
            screen_x: data.screen_x.floor(),
            screen_y: data.screen_y.floor(),
            page_x: data.page_x.floor(),
            page_y: data.page_y.floor(),
            client_x: data.client_x.floor(),
            client_y: data.client_y.floor(),
            offset_x: data.offset_x.floor(),
            offset_y: data.offset_y.floor(),
            ..data
        }
    }

    fn has_modifier(&self, modifier: u16) -> bool {
        self.data.get().modifiers & modifier != 0
    }

    pub(crate) fn screen_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().screen_x))
    }

    pub(crate) fn screen_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().screen_y))
    }

    pub(crate) fn page_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().page_x))
    }

    pub(crate) fn page_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().page_y))
    }

    pub(crate) fn client_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().client_x))
    }

    pub(crate) fn client_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().client_y))
    }

    pub(crate) fn x(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        self.client_x(cx)
    }

    pub(crate) fn y(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        self.client_y(cx)
    }

    pub(crate) fn offset_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().offset_x))
    }

    pub(crate) fn offset_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.coordinate(self.data.get().offset_y))
    }

    pub(crate) fn ctrl_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_modifier(MODIFIER_CTRL))
    }

    pub(crate) fn shift_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_modifier(MODIFIER_SHIFT))
    }

    pub(crate) fn alt_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_modifier(MODIFIER_ALT))
    }

    pub(crate) fn meta_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_modifier(MODIFIER_META))
    }

    pub(crate) fn movement_x(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.get().movement_x)
    }

    pub(crate) fn movement_y(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.data.get().movement_y)
    }

    pub(crate) fn button(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i16> {
        Ok(self.data.get().button)
    }

    pub(crate) fn buttons(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.data.get().buttons)
    }

    pub(crate) fn related_target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.event.related_target().map(|target| {
            // SAFETY: The event keeps its related target alive, an EventTarget, which is a
            //         Bindings::GCAllocatedWrappable.
            unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target)) }
        }))
    }

    fn legacy_endpoint(&self, cx: &BrandedCallContext<'_>, to_element: bool) -> Option<CppInterface> {
        // https://w3c.github.io/pointerevents/#attributes-and-default-actions
        // Many user agents expose non-standard attributes fromElement and toElement in MouseEvents to support legacy
        // content. We encourage those user agents to set the values of those (inherited) attributes in PointerEvents
        // to null to transition authors to the use of standardized alternates (target and relatedTarget).
        if self.is_pointer_event {
            return None;
        }
        // SAFETY: The event is live, and LibWeb returns a Node that it keeps alive.
        let node = NonNull::new(unsafe { web_ui_events_mouse_event_legacy_endpoint(self.event.as_ptr(), to_element) })?;
        // SAFETY: The node is live, and a Node is a Bindings::GCAllocatedWrappable.
        Some(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, node)) })
    }

    #[allow(
        clippy::wrong_self_convention,
        reason = "the bindings call the getter of fromElement this"
    )]
    pub(crate) fn from_element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.legacy_endpoint(cx, false))
    }

    pub(crate) fn to_element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.legacy_endpoint(cx, true))
    }

    pub(crate) fn get_modifier_state(&self, _: &BrandedCallContext<'_>, key_arg: Utf16String) -> WebIdlResult<bool> {
        let modifier = if key_arg == "Control" {
            MODIFIER_CTRL
        } else if key_arg == "Shift" {
            MODIFIER_SHIFT
        } else if key_arg == "Alt" {
            MODIFIER_ALT
        } else if key_arg == "Meta" {
            MODIFIER_META
        } else if key_arg == "AltGraph" {
            MODIFIER_ALT_GRAPH
        } else if key_arg == "CapsLock" {
            MODIFIER_CAPS_LOCK
        } else if key_arg == "Fn" {
            MODIFIER_FN
        } else if key_arg == "FnLock" {
            MODIFIER_FN_LOCK
        } else if key_arg == "Hyper" {
            MODIFIER_HYPER
        } else if key_arg == "NumLock" {
            MODIFIER_NUM_LOCK
        } else if key_arg == "ScrollLock" {
            MODIFIER_SCROLL_LOCK
        } else if key_arg == "Super" {
            MODIFIER_SUPER
        } else if key_arg == "Symbol" {
            MODIFIER_SYMBOL
        } else if key_arg == "SymbolLock" {
            MODIFIER_SYMBOL_LOCK
        } else {
            return Ok(false);
        };
        Ok(self.has_modifier(modifier))
    }

    // https://w3c.github.io/uievents/#dom-mouseevent-initmouseevent
    #[allow(clippy::too_many_arguments, reason = "the arguments of the operation")]
    pub(crate) fn init_mouse_event(
        &self,
        _: &BrandedCallContext<'_>,
        type_arg: Utf16String,
        bubbles_arg: bool,
        cancelable_arg: bool,
        view_arg: Option<CppInterface>,
        detail_arg: i32,
        screen_x_arg: i32,
        screen_y_arg: i32,
        client_x_arg: i32,
        client_y_arg: i32,
        ctrl_key_arg: bool,
        alt_key_arg: bool,
        shift_key_arg: bool,
        meta_key_arg: bool,
        button_arg: i16,
        related_target_arg: Option<CppInterface>,
    ) -> WebIdlResult<()> {
        // Initializes attributes of a MouseEvent object. This method has the same behavior as UIEvent.initUIEvent().

        // 1. If this’s dispatch flag is set, then return.
        if self.event.dispatched() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event.initialize_event(&type_arg, bubbles_arg, cancelable_arg);

        // Implementation Defined: Initialise other values.
        // SAFETY: The event of a MouseEvent is a RustUIEvent.
        unsafe { self.event.set_ui_event_view_and_detail(view_arg, detail_arg) };
        let mut data = self.data.get();
        data.screen_x = f64::from(screen_x_arg);
        data.screen_y = f64::from(screen_y_arg);
        data.client_x = f64::from(client_x_arg);
        data.client_y = f64::from(client_y_arg);
        let keys = MODIFIER_CTRL | MODIFIER_SHIFT | MODIFIER_ALT | MODIFIER_META;
        data.modifiers &= !keys;
        for (set, flag) in [
            (ctrl_key_arg, MODIFIER_CTRL),
            (shift_key_arg, MODIFIER_SHIFT),
            (alt_key_arg, MODIFIER_ALT),
            (meta_key_arg, MODIFIER_META),
        ] {
            if set {
                data.modifiers |= flag;
            }
        }
        data.button = button_arg;
        self.data.set(data);
        self.event.set_related_target(related_target_arg);
        Ok(())
    }
}

/// Makes the RustUIEvent a MouseEvent whose members have their initial values, for createEvent().
pub(crate) fn initialize_mouse_event_for_create_event(vm: &Vm, event: CppEvent) {
    MouseEvent::create(vm, event, MouseEventData::default());
}

/// Makes the RustUIEvent a MouseEvent with the state.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_mouse_event(
    event: &LentCppCell<cpp_class::Event>,
    data: &MouseEventData,
) {
    let vm = event.vm();
    MouseEvent::create(vm, CppEvent::from_lent(event), *data);
}

/// Makes the RustUIEvent a MouseEvent with the state of the mouse event that `original` owns.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_mouse_event_from_mouse_event(
    event: &LentCppCell<cpp_class::Event>,
    original: &InterfaceCell,
) {
    let vm = event.vm();
    let Some(original) = MouseEvent::of_owner(original) else {
        return;
    };
    MouseEvent::create(vm, CppEvent::from_lent(event), original.data.get());
}

/// Writes the state of the mouse event that `owner` owns, with the values of its coordinate attributes, to `out`.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_mouse_event_attributes(owner: &InterfaceCell, out: &mut MouseEventData) {
    if let Some(event) = MouseEvent::of_owner(owner) {
        *out = event.attributes();
    }
}

/// Sets the offset of the mouse event that `owner` owns.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_mouse_event_set_offset(owner: &InterfaceCell, offset_x: f64, offset_y: f64) {
    if let Some(event) = MouseEvent::of_owner(owner) {
        let mut data = event.data.get();
        data.offset_x = offset_x;
        data.offset_y = offset_y;
        event.data.set(data);
    }
}
