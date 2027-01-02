/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MouseEvent, https://w3c.github.io/uievents/#interface-mouseevent

use core::cell::Cell;
use core::mem::offset_of;

use ak::Utf16String;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventRef, MouseEventFacts};
use libweb_rust::dom::cssom_view::{PositionInEventTarget, mouse_event_position_in_target, with_mouse_event_geometry};
use libweb_rust::dom::direct_getters::{Field, FieldKind, flag16};
use libweb_rust::dom::event::EventKind;
use libweb_rust::dom::node::NodeCell;

use super::event_modifier::EventModifierInit;
use super::platform_event::create_synthetic_pointer_event;
use super::pointer_event::PointerEvent;
use super::ui_event::UIEvent;
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, wrap_wrappable};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::realm_data::wrapper_world_if_set_up;
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::event::inherits_event;
use crate::dom::event::{AnyEvent, EventInterface};

/// The modifier keys of a MouseEvent, https://w3c.github.io/uievents/#dictdef-eventmodifierinit, as flags of
/// MouseEventData::modifiers.
pub(super) const MODIFIER_CTRL: u16 = 1 << 0;
pub(super) const MODIFIER_SHIFT: u16 = 1 << 1;
pub(super) const MODIFIER_ALT: u16 = 1 << 2;
pub(super) const MODIFIER_META: u16 = 1 << 3;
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

/// The state of a MouseEvent.
#[derive(Clone, Copy, Default, Snapshot)]
pub(crate) struct MouseEventData {
    #[snapshot("screenX")]
    pub(super) screen_x: f64,
    #[snapshot("screenY")]
    pub(super) screen_y: f64,
    #[snapshot("pageX")]
    pub(super) page_x: f64,
    #[snapshot("pageY")]
    pub(super) page_y: f64,
    #[snapshot("clientX")]
    pub(super) client_x: f64,
    #[snapshot("clientY")]
    pub(super) client_y: f64,
    #[snapshot("offsetX")]
    pub(super) offset_x: f64,
    #[snapshot("offsetY")]
    pub(super) offset_y: f64,
    #[snapshot("movementX")]
    pub(super) movement_x: f64,
    #[snapshot("movementY")]
    pub(super) movement_y: f64,
    #[snapshot("layerX")]
    pub(super) layer_x: i32,
    #[snapshot("layerY")]
    pub(super) layer_y: i32,
    #[snapshot("button")]
    pub(super) button: i16,
    #[snapshot("buttons")]
    pub(super) buttons: u16,
    #[snapshot("modifiers")]
    pub(super) modifiers: u16,
    /// Whether script of a world other than the main one created the event.
    #[snapshot("created in an isolated world")]
    pub(super) created_in_isolated_world: bool,
    /// Whether the event occurred at a position, unlike one that a click() call makes.
    #[snapshot("has a position")]
    pub(super) has_position: bool,
}

impl MouseEventData {
    /// Puts the event, which has no target, at a position in the viewport.
    fn set_position(&mut self, client_x: f64, client_y: f64) {
        self.client_x = client_x;
        self.client_y = client_y;
        // https://drafts.csswg.org/cssom-view/#dom-mouseevent-pagex
        // For a newly constructed event, pageX/pageY default to clientX/clientY (scrollX/scrollY are 0).
        self.page_x = client_x;
        self.page_y = client_y;
        // https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx
        // For a newly constructed event with no target, offsetX/offsetY default to clientX/clientY.
        self.offset_x = client_x;
        self.offset_y = client_y;
        // https://w3c.github.io/pointerevents/#dom-mouseevent-layerx
        // NB: An event with no target is in no layer but the page, so layerX/layerY are pageX/pageY.
        self.layer_x = client_x.floor() as i32;
        self.layer_y = client_y.floor() as i32;
        self.has_position = true;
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
        let mut data = MouseEventData {
            screen_x: self.screen_x,
            screen_y: self.screen_y,
            movement_x: self.movement_x,
            movement_y: self.movement_y,
            button: self.button,
            buttons: self.buttons,
            modifiers: flags
                .iter()
                .filter(|(set, _)| *set)
                .fold(0, |flags, (_, flag)| flags | flag),
            ..MouseEventData::default()
        };
        data.set_position(self.client_x, self.client_y);
        data
    }

    /// The caller sets the related target once the object is allocated.
    pub(crate) fn create_event<T: EventInterface>(&self, r#type: &Utf16String, kind: EventKind) -> MouseEvent {
        MouseEvent::new(
            UIEvent::new_of_kind::<T>(kind, r#type, &self.parent.parent),
            self.data(),
        )
    }
}

// https://w3c.github.io/uievents/#interface-mouseevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct MouseEvent {
    #[snapshot("UIEvent")]
    ui_event: UIEvent,
    #[gc(untraced)]
    #[snapshot("MouseEvent")]
    data: Cell<MouseEventData>,
}

inherits_event!(MouseEvent, UIEvent, ui_event);

impl Wrappable for MouseEvent {}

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

    pub(crate) fn new(ui_event: UIEvent, data: MouseEventData) -> Self {
        let this = Self {
            ui_event,
            data: Cell::new(MouseEventData::default()),
        };
        this.set_data(data);
        this
    }

    fn set_data(&self, data: MouseEventData) {
        self.data.set(data);
        // https://w3c.github.io/uievents/#dom-uievent-which
        self.ui_event.set_which((i32::from(data.button) + 1) as u32);
    }

    pub(crate) fn create_for_create_event(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| {
            let ui_event = UIEvent::new_for_create_event::<Self>(EventKind::MouseEvent);
            Self::new(ui_event, MouseEventData::default())
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: MouseEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let mouse_event = event_init_dict.create_event::<Self>(&r#type, EventKind::MouseEvent);
        let mut data = mouse_event.data.get();
        // NB: Unlike a click that the page's own script dispatches, one that script of another world dispatches may open
        //     a link in a background tab.
        data.created_in_isolated_world =
            wrapper_world_if_set_up(cx.vm(), cx.realm()).is_some_and(|world| !world.is_main_world());
        mouse_event.data.set(data);
        let object = allocate(cx.vm(), |_| mouse_event);
        object
            .event()
            .set_related_target_to_wrapped(event_init_dict.related_target);
        Ok(object)
    }

    pub(crate) fn of_event(event: AnyEvent) -> Option<Ref<Self>> {
        match event.core().kind() {
            EventKind::Other => None,
            // SAFETY: The implementation of an event of these kinds starts with its MouseEvent.
            EventKind::MouseEvent | EventKind::PointerEvent => Some(unsafe { event.cast() }),
        }
    }

    fn is_pointer_event(&self) -> bool {
        self.event().core().kind() == EventKind::PointerEvent
    }

    /// Whether the coordinate attributes of the event floor their values.
    fn floors_coordinates(&self) -> bool {
        // https://w3c.github.io/pointerevents/#dom-pointerevent-screenx
        // NB: The coordinates of a PointerEvent are floored for click, auxclick, and contextmenu events, as those of a
        //     MouseEvent are. Other types of pointer events keep fractional coordinates.
        if self.is_pointer_event() {
            let r#type = Utf16String::from(self.event().core().r#type());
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

    /// Makes the coordinates of the event that are relative to its target relative to `target` instead, if that has a
    /// layout node. The layout of its document is up to date.
    fn move_to_target(&self, target: &NodeCell) {
        // NB: An event of the user agent is at the exact position of the pointer, and only its attributes floor that. The
        //     offset of one that script made is computed from what its attributes return, as in offset().
        let is_trusted = self.event().core().is_trusted();
        let source = if is_trusted { self.data.get() } else { self.attributes() };
        let viewport_position = CssPixelPoint::new(
            CssPixels::nearest_value_for(source.client_x),
            CssPixels::nearest_value_for(source.client_y),
        );
        let vm = Vm::of_this_thread();
        let document = DomNode::from(dom_bindings::node_document(on_main_thread(vm), target));
        let Some(position) = with_mouse_event_geometry(on_main_thread(vm), document.cell(), |geometry| {
            geometry.position_in_target(target, viewport_position)
        }) else {
            return;
        };
        let mut data = self.data.get();
        (data.offset_x, data.offset_y) = if is_trusted {
            (position.offset.x.to_double(), position.offset.y.to_double())
        } else {
            (
                position.offset.x.round().to_double(),
                position.offset.y.round().to_double(),
            )
        };
        data.layer_x = position.layer.x.floor().to_int();
        data.layer_y = position.layer.y.floor().to_int();
        self.data.set(data);
    }

    /// Whether the position of the event in its target is computed when script reads it. An event of the user agent keeps
    /// the position from the layout that its target was found in.
    fn computes_position_in_target(&self) -> bool {
        !self.event().core().is_trusted() && self.data.get().has_position
    }

    /// Where the event is relative to its target in up-to-date layout, or none if it has no target with a layout node.
    fn position_in_target(&self, cx: &BrandedCallContext<'_>) -> Option<PositionInEventTarget> {
        let data = self.data.get();
        let target = dom_bindings::target_of_event(cx, self.event().core())
            // SAFETY: The event keeps its target alive.
            .filter(|target| unsafe { dom_bindings::event_target_is_node(cx, target.as_ref()) })?;
        let viewport_position = CssPixelPoint::new(
            CssPixels::nearest_value_for(self.coordinate(data.client_x)),
            CssPixels::nearest_value_for(self.coordinate(data.client_y)),
        );
        // SAFETY: As above, and a node starts with its EventTarget.
        mouse_event_position_in_target(cx, unsafe { target.cast::<NodeCell>().as_ref() }, viewport_position)
    }

    /// The values of offsetX and offsetY.
    /// https://drafts.csswg.org/cssom-view/#dom-mouseevent-offsetx
    fn offset(&self, cx: &BrandedCallContext<'_>) -> (f64, f64) {
        let data = self.data.get();
        if !self.computes_position_in_target() {
            return (self.coordinate(data.offset_x), self.coordinate(data.offset_y));
        }

        // 1. If the event's dispatch flag is set, return the x-coordinate of the position where the event occurred
        //    relative to the origin of the padding edge of the target node, ignoring the transforms that apply to the
        //    element and its ancestors, and terminate these steps.
        // INTEROP: The offset stays relative to the target after the dispatch.
        if let Some(position) = self.position_in_target(cx) {
            let offset = position.offset;
            return if self.floors_coordinates() {
                (offset.x.round().to_double(), offset.y.round().to_double())
            } else {
                (offset.x.to_double(), offset.y.to_double())
            };
        }

        // 2. Return the value of the event's pageX attribute.
        (self.coordinate(data.page_x), self.coordinate(data.page_y))
    }

    /// The values of layerX and layerY.
    /// https://w3c.github.io/pointerevents/#dom-mouseevent-layerx
    fn layer(&self, cx: &BrandedCallContext<'_>) -> (i32, i32) {
        let data = self.data.get();
        if !self.computes_position_in_target() {
            return (data.layer_x, data.layer_y);
        }
        match self.position_in_target(cx) {
            Some(PositionInEventTarget { layer, .. }) => (layer.x.floor().to_int(), layer.y.floor().to_int()),
            // NB: An event whose target has no box is in no layer but the page.
            None => (data.page_x.floor() as i32, data.page_y.floor() as i32),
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

    pub(crate) fn offset_x(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.offset(cx).0)
    }

    pub(crate) fn offset_y(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.offset(cx).1)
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

    /// https://w3c.github.io/pointerevents/#dom-mouseevent-layerx
    pub(crate) fn layer_x(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.layer(cx).0)
    }

    /// https://w3c.github.io/pointerevents/#dom-mouseevent-layery
    pub(crate) fn layer_y(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
        Ok(self.layer(cx).1)
    }

    pub(crate) fn button(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<i16> {
        Ok(self.data.get().button)
    }

    pub(crate) fn buttons(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.data.get().buttons)
    }

    pub(crate) fn related_target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.event().related_target().map(|target| {
            // SAFETY: The event keeps its related target alive, an EventTarget, which is a
            //         Bindings::Wrappable.
            unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, target.cast())) }
        }))
    }

    fn legacy_endpoint(&self, cx: &BrandedCallContext<'_>, to_element: bool) -> Option<CppInterface> {
        // https://w3c.github.io/pointerevents/#attributes-and-default-actions
        // Many user agents expose non-standard attributes fromElement and toElement in MouseEvents to support legacy
        // content. We encourage those user agents to set the values of those (inherited) attributes in PointerEvents
        // to null to transition authors to the use of standardized alternates (target and relatedTarget).
        if self.is_pointer_event() {
            return None;
        }
        // INTEROP: The legacy mouse endpoints use the current dispatch targets, reversing direction for exit events.
        let r#type = Utf16String::from(self.event().core().r#type());
        let is_exit_event = r#type == "mouseout" || r#type == "mouseleave";
        let endpoint = if is_exit_event == to_element {
            self.event().related_target()
        } else {
            dom_bindings::target_of_event(cx, self.event().core())
        };
        // SAFETY: The event keeps its targets alive.
        let node = endpoint.filter(|endpoint| unsafe { dom_bindings::event_target_is_node(cx, endpoint.as_ref()) })?;
        // SAFETY: The node is live, and a Node is a Bindings::Wrappable.
        Some(unsafe { CppInterface::from_wrapper(wrap_wrappable(cx, node.cast())) })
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
        if self.event().core().dispatch() {
            return Ok(());
        }

        // 2. Initialize this with type, bubbles, and cancelable.
        self.event().initialize(&type_arg, bubbles_arg, cancelable_arg);

        // Implementation Defined: Initialise other values.
        self.ui_event.set_view(view_arg);
        self.ui_event.set_detail(detail_arg);
        let mut data = self.data.get();
        data.screen_x = f64::from(screen_x_arg);
        data.screen_y = f64::from(screen_y_arg);
        data.set_position(f64::from(client_x_arg), f64::from(client_y_arg));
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
        self.set_data(data);
        self.event().set_related_target_to_wrapped(related_target_arg);
        Ok(())
    }
}

/// What activation behaviors in libweb_rust read of the event, if it is a MouseEvent.
pub(crate) fn mouse_event_facts(event: &EventCell) -> Option<MouseEventFacts> {
    let event = MouseEvent::of_event(AnyEvent::of_cell(event))?;
    let data = event.attributes();
    let platform_ctrl_key = if cfg!(target_os = "macos") {
        MODIFIER_META
    } else {
        MODIFIER_CTRL
    };
    let modifier_keys = data.modifiers & (MODIFIER_CTRL | MODIFIER_SHIFT | MODIFIER_ALT | MODIFIER_META);
    Some(MouseEventFacts {
        detail: event.ui_event.detail_value(),
        platform_ctrl_key: modifier_keys & platform_ctrl_key != 0,
        other_modifier_key: modifier_keys & !platform_ctrl_key != 0,
        created_in_isolated_world: data.created_in_isolated_world,
        offset_x: data.offset_x,
        offset_y: data.offset_y,
    })
}

/// See [`libweb_rust::dom::bindings::EventHooks::create_click_for_labeled_control`].
pub(crate) fn create_click_for_labeled_control(target: &NodeCell, original: &EventCell) -> EventRef {
    let original = AnyEvent::of_cell(original);
    let mouse_event = MouseEvent::of_event(original).expect("the event is a mouse event");
    let pointer = original.downcast::<PointerEvent>();
    let detail = if pointer.is_some() {
        mouse_event.ui_event.detail_value()
    } else {
        0
    };
    // SAFETY: The type is a constant.
    let click = unsafe {
        create_synthetic_pointer_event(
            target,
            ak::fly_string_raw!("click"),
            original.unsafe_creation_time(),
            mouse_event.data.get(),
            detail,
            pointer,
        )
    };
    click.event().core().read_creation_time_as_that_of(original.core());
    click.event().core().set_is_trusted(original.core().is_trusted());
    let click = AnyEvent::from(click);
    MouseEvent::of_event(click)
        .expect("a PointerEvent is a MouseEvent")
        .move_to_target(target);
    click.event_ref()
}
