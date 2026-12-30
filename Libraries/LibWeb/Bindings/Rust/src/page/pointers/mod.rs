/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pointers of a navigable, https://w3c.github.io/pointerevents/: the mouse, and the touches and pens that are in
//! contact with it or hover it, with what each of them is over, presses and is captured by, and the events they fire.
//!
//! A cell of this holds the state of an EventHandler, which C++ creates it for and traces once the first pointer reaches
//! its navigable. The input of the pointers is handled here from start to end, but for what the wheel of the mouse
//! scrolls, which the compositor does.

mod capture;
mod contact;
mod context_menu;
mod dragging;
mod exports;
mod hover;
pub(crate) mod key_input;
mod legacy_mouse;
mod list_box;
mod mouse;
mod mouse_input;
mod press;
mod slider_drag;
mod wheel;

pub(crate) use capture::{has_pointer_capture, release_pointer_capture, set_pointer_capture};
pub(crate) use context_menu::{context_menu_target_element, override_context_menu};

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::{HashMap, HashSet};

use libcompositing_rust::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::cssom_view::with_mouse_event_geometry;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::html::media_controls;
use libweb_rust::html::mouse_selection::MouseSelection;

use self::press::{MousePosition, MousePress, WeakNodeSlot};
use self::slider_drag::SliderDrag;
use self::wheel::WheelLatch;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::dom::event::AnyEvent;
use crate::dom::event_target;
use crate::html::drag_and_drop::DragAndDropOperationRef;
use crate::ui_events::platform_event::{PRIMARY_BUTTON, PlatformPointerInput, PointerProperties, PointerType};
use crate::ui_events::pointer_event::MOUSE_POINTER_ID;
use crate::ui_events::touch::Touch;

/// UIEvents::MouseButton.
const NO_BUTTON: u32 = 0;
const SECONDARY_BUTTON: u32 = 2;
const MIDDLE_BUTTON: u32 = 4;

unsafe extern "C" {
    /// The cell of the pointers of the navigable of `document`, or null if it has none yet.
    fn web_page_pointers_of_document(document: *mut c_void) -> *mut c_void;
    /// Calls back with the cell of the pointers of each navigable of the page of `document` that this process hosts and
    /// that has one.
    fn web_page_for_each_pointers(
        document: *mut c_void,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, NonNull<c_void>),
    );
}

/// Holds a node, which it keeps alive.
#[derive(Default, Trace)]
struct NodeSlot(GcRefCell<Option<DomNode>>);

impl NodeSlot {
    fn get(&self) -> Option<DomNode> {
        *self.0.borrow()
    }

    fn set(&self, node: Option<DomNode>) {
        self.0.replace(node);
    }

    fn take(&self) -> Option<DomNode> {
        self.0.replace(None)
    }
}

/// Where a mouse event is, https://drafts.csswg.org/cssom-view/#extensions-to-the-mouseevent-interface.
#[derive(Clone, Copy, Default)]
pub(crate) struct MouseEventCoordinates {
    page: FfiCssPixelPoint,
    visual_viewport: FfiCssPixelPoint,
    viewport: FfiCssPixelPoint,
    offset: FfiCssPixelPoint,
    layer: FfiCssPixelPoint,
}

impl MouseEventCoordinates {
    /// The same place, relative to `target` where it has a box in the layout of `document`.
    fn relative_to(self, vm: &Vm, document: DomNode, target: DomNode) -> Self {
        let viewport_position = CssPixelPoint::from(self.viewport);
        with_mouse_event_geometry(on_main_thread(vm), document.cell(), |geometry| {
            let position = geometry.position_in_target(target.cell(), viewport_position)?;
            Some(Self {
                page: add(viewport_position, geometry.scroll_offset).into(),
                offset: position.offset.into(),
                layer: position.layer.into(),
                ..self
            })
        })
        .unwrap_or(self)
    }

    /// What the platform tells of a pointer here, which holds `buttons` and `modifiers`.
    fn input(&self, screen: FfiCssPixelPoint, button: u32, buttons: u32, modifiers: u32) -> PlatformPointerInput {
        PlatformPointerInput {
            screen,
            page: self.page,
            client: self.viewport,
            offset: self.offset,
            layer: self.layer,
            movement: FfiCssPixelPoint::default(),
            button,
            buttons,
            modifiers,
            detail: 0,
        }
    }
}

/// Where a pointer event was fired.
#[derive(Clone, Copy)]
struct PointerEventPosition {
    coordinates: MouseEventCoordinates,
    screen: FfiCssPixelPoint,
}

/// The pointer event of a touch or a pen that was fired last.
#[derive(Clone, Copy)]
struct FiredPointerEvent {
    position: PointerEventPosition,
    properties: PointerProperties,
    is_primary: bool,
}

/// The presses of a pointer that media controls kept from the page, which are to keep what ends the press as well.
///
/// This is decided as the press is dispatched, as the controls may be replaced before it ends.
#[derive(Default)]
struct KeptPresses {
    /// Whether they kept the pointerdown event.
    pointer: Cell<bool>,
    /// The buttons whose mousedown event they kept.
    buttons: Cell<u32>,
}

impl KeptPresses {
    /// Forgets the presses, as the pointer holds no button any more.
    fn reset(&self) {
        self.pointer.set(false);
        self.buttons.set(0);
    }

    /// Notes the pointerdown event that is about to be dispatched at `target`.
    fn note_pointer_down(&self, vm: &Vm, target: DomNode) {
        self.pointer
            .set(media_controls::press_is_kept(on_main_thread(vm), target.cell()));
    }

    /// Notes the mousedown event of `button` that is about to be dispatched at `target`.
    fn note_mouse_down(&self, vm: &Vm, button: u32, target: DomNode) {
        let other_buttons = self.buttons.get() & !button;
        let is_kept = media_controls::press_is_kept(on_main_thread(vm), target.cell());
        self.buttons
            .set(if is_kept { other_buttons | button } else { other_buttons });
    }

    /// The node to fire a pointerup event at over `target`, or a pointercancel event that is not kept.
    fn target_of_pointer_up(&self, vm: &Vm, target: DomNode) -> DomNode {
        target_of_release(vm, self.pointer.get(), target)
    }

    /// The node to fire the mouseup event of `button` at over `target`.
    fn target_of_mouse_up(&self, vm: &Vm, button: u32, target: DomNode) -> DomNode {
        target_of_release(vm, self.buttons.get() & button != 0, target)
    }

    /// Whether the controls keep a pointercancel event, wherever the pointer is by then.
    fn keep_pointer_cancel(&self) -> bool {
        self.pointer.get()
    }

    /// Whether the controls keep the mouseup event that follows a pointercancel event, which releases all `held_buttons`.
    fn keep_mouse_up_of_cancel(&self, held_buttons: u32) -> bool {
        self.pointer.get() && held_buttons & !self.buttons.get() == 0
    }
}

#[derive(Trace)]
pub(crate) struct Pointer {
    #[gc(untraced)]
    properties: Cell<PointerProperties>,
    #[gc(untraced)]
    is_active: Cell<bool>,
    #[gc(untraced)]
    is_primary: Cell<bool>,
    /// The PREVENT MOUSE EVENT flag, https://w3c.github.io/pointerevents/#the-pointerdown-event
    #[gc(untraced)]
    prevents_mouse_events: Cell<bool>,
    /// Whether a canceled touch event or a gesture of several touches suppresses the click along with the mouse events.
    #[gc(untraced)]
    suppresses_click: Cell<bool>,
    /// Touch events can go on after the stream of the pointer events of the touch has been suppressed.
    #[gc(untraced)]
    is_event_stream_suppressed: Cell<bool>,
    #[gc(untraced)]
    buttons: Cell<u32>,
    #[gc(untraced)]
    modifiers: Cell<u32>,
    /// Where the pointer was as its last move was fired, which its next one is a movement from.
    #[gc(untraced)]
    previous_screen_position: Cell<Option<FfiCssPixelPoint>>,
    /// Where the last pointer event was fired, which a pointercancel event is fired at too.
    #[gc(untraced)]
    last_position: Cell<Option<PointerEventPosition>>,
    #[gc(untraced)]
    last_event: Cell<Option<FiredPointerEvent>>,
    last_event_target: NodeSlot,
    /// The node that a touch or a pen is over. The mouse is over that of the LegacyMouse.
    hovered_node: NodeSlot,
    /// The nearest connected ancestor of the hovered node as it was removed, which the pointer is still over.
    removed_hovered_node_ancestor: NodeSlot,
    down_target: NodeSlot,
    /// The navigable container whose content navigable a touch or a pen is in.
    nested_target: NodeSlot,
    /// https://w3c.github.io/pointerevents/#dfn-pending-pointer-capture-target-override
    pending_capture_target: NodeSlot,
    /// https://w3c.github.io/pointerevents/#dfn-pointer-capture-target-override
    capture_target: NodeSlot,
    slider_drag: GcRefCell<Option<SliderDrag>>,
    /// The list box in which the press that is going on chose an option, which the page has not been told of yet.
    list_box_with_unreported_choice: NodeSlot,
    #[gc(untraced)]
    kept_presses: KeptPresses,
    /// The latest Touch of a touch, which the touch lists of later touch events include.
    touch: GcRefCell<Option<Ref<Touch>>>,
}

static POINTER_CLASS: EmbedderClass<Pointer> = EmbedderClass::new("Pointer");

impl EmbedderValue for Pointer {
    const CLASS: &'static EmbedderClass<Self> = &POINTER_CLASS;
}

impl Pointer {
    fn new(properties: PointerProperties) -> Self {
        Self {
            properties: Cell::new(properties),
            is_active: Cell::new(false),
            is_primary: Cell::new(true),
            prevents_mouse_events: Cell::new(false),
            suppresses_click: Cell::new(false),
            is_event_stream_suppressed: Cell::new(false),
            buttons: Cell::new(0),
            modifiers: Cell::new(0),
            previous_screen_position: Cell::new(None),
            last_position: Cell::new(None),
            last_event: Cell::new(None),
            last_event_target: NodeSlot::default(),
            hovered_node: NodeSlot::default(),
            removed_hovered_node_ancestor: NodeSlot::default(),
            down_target: NodeSlot::default(),
            nested_target: NodeSlot::default(),
            pending_capture_target: NodeSlot::default(),
            capture_target: NodeSlot::default(),
            slider_drag: GcRefCell::new(None),
            list_box_with_unreported_choice: NodeSlot::default(),
            kept_presses: KeptPresses::default(),
            touch: GcRefCell::new(None),
        }
    }

    fn pointer_type(&self) -> PointerType {
        self.properties.get().pointer_type
    }

    fn is_captured(&self) -> bool {
        self.capture_target.get().is_some()
            || self.pending_capture_target.get().is_some()
            || self.media_controls_slider_drag().is_some()
    }

    /// Whether the pointer is that of the mouse, or a touch or a pen that is an active pointer,
    /// https://w3c.github.io/pointerevents/#dfn-active-pointer
    fn is_active_pointer(&self) -> bool {
        self.pointer_type() == PointerType::Mouse || (self.is_active.get() && !self.is_event_stream_suppressed.get())
    }

    /// Stops the mouse events and the click that follow the pointer events.
    fn suppress_mouse_events_and_click(&self) {
        self.prevents_mouse_events.set(true);
        self.suppresses_click.set(true);
    }
}

/// The mouse as the mouse events tell of it, whose position a touch or a pen moves as well.
#[derive(Default, Trace)]
struct LegacyMouse {
    /// https://w3c.github.io/pointerevents/#dfn-effective-legacy-mouse-pointer-position
    effective_position: NodeSlot,
    /// The type of the pointer that moved it last.
    #[gc(untraced)]
    pointer_type: Cell<PointerType>,
    /// The node that the mouse itself is over, which its pointer events are fired at.
    pointer_target: NodeSlot,
    /// The nearest connected ancestors of the two nodes above as they were removed, which the pointer is still over.
    removed_effective_position_ancestor: NodeSlot,
    removed_pointer_target_ancestor: NodeSlot,
    /// The ancestor of the removed effective position while the pointer boundary events toward a new target are fired,
    /// before the mouse ones.
    boundary_ancestor_in_dispatch: NodeSlot,
}

/// The touches and the pens by the ids of their pointers.
type Contacts = HashMap<i32, Gc<EmbedderCell<Pointer>>>;

#[derive(Trace)]
pub(crate) struct Pointers {
    active_document: NodeSlot,
    /// Present only during the dispatch of the contextmenu event for the browser's menu.
    #[gc(untraced)]
    context_menu_event: Cell<Option<context_menu::ContextMenuEvent>>,
    /// The last menu of this navigable. A removed target need not stay alive for extensions.
    context_menu_target: WeakNodeSlot,
    #[gc(untraced)]
    context_menu_target_id: Cell<u64>,
    mouse: Pointer,
    contacts: GcRefCell<Contacts>,
    legacy_mouse: LegacyMouse,
    /// The document whose resizer captured the mouse.
    resize_capture_document: NodeSlot,
    #[gc(untraced)]
    mouse_position: MousePosition,
    press: MousePress,
    wheel_latch: WheelLatch,
    /// The element that was pressed with Space, which the release of the key activates.
    keyboard_activation_target: WeakNodeSlot,
    /// The keys whose press media controls kept from the page, which are to keep the release as well.
    #[gc(untraced)]
    keys_kept_by_media_controls: RefCell<HashSet<u32>>,
    /// The navigable container whose content navigable the mouse is over.
    container_under_mouse: WeakNodeSlot,
    /// The selection that follows the mouse.
    selection: MouseSelection,
    /// Whether the selection started an auto scroll, which ends with it.
    #[gc(untraced)]
    has_started_auto_scroll: Cell<bool>,
    /// The drag-and-drop operation in progress.
    drag_and_drop: GcRefCell<Option<DragAndDropOperationRef>>,
}

static POINTERS_CLASS: EmbedderClass<Pointers> = EmbedderClass::new("Pointers");

impl EmbedderValue for Pointers {
    const CLASS: &'static EmbedderClass<Self> = &POINTERS_CLASS;
}

type PointersRef = Gc<EmbedderCell<Pointers>>;

impl Pointers {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "a new cell has no touches and pens")
    )]
    fn new(active_document: Option<DomNode>) -> Self {
        let active_document_slot = NodeSlot::default();
        active_document_slot.set(active_document);
        Self {
            active_document: active_document_slot,
            context_menu_event: Cell::new(None),
            context_menu_target: WeakNodeSlot::default(),
            context_menu_target_id: Cell::new(0),
            mouse: Pointer::new(PointerProperties::OF_MOUSE),
            contacts: GcRefCell::default(),
            legacy_mouse: LegacyMouse::default(),
            resize_capture_document: NodeSlot::default(),
            mouse_position: MousePosition::default(),
            press: MousePress::default(),
            wheel_latch: WheelLatch::default(),
            keyboard_activation_target: WeakNodeSlot::default(),
            keys_kept_by_media_controls: RefCell::default(),
            container_under_mouse: WeakNodeSlot::default(),
            selection: MouseSelection::idle(),
            has_started_auto_scroll: Cell::new(false),
            drag_and_drop: GcRefCell::new(None),
        }
    }

    /// Whether `document` is still the active document. An event that was just fired may have disturbed the world.
    fn is_active_document(&self, document: DomNode) -> bool {
        self.active_document.get() == Some(document)
    }

    fn contact(&self, pointer_id: i32) -> Option<Gc<EmbedderCell<Pointer>>> {
        self.contacts.borrow().get(&pointer_id).copied()
    }

    fn for_each_pointer(&self, mut body: impl FnMut(&Pointer)) {
        body(&self.mouse);
        for pointer in self.contacts.borrow().values() {
            body(pointer);
        }
    }

    /// Runs `body` with the pointer with the id, if there is one.
    fn with_pointer<R>(&self, pointer_id: i32, body: impl FnOnce(&Pointer) -> R) -> Option<R> {
        if pointer_id == MOUSE_POINTER_ID {
            return Some(body(&self.mouse));
        }
        self.contact(pointer_id).map(|pointer| body(&pointer))
    }
}

/// The cell of the pointers of the navigable of `document`, if it has a navigable that a pointer has reached.
fn pointers_of_document(document: DomNode) -> Option<PointersRef> {
    // SAFETY: The document is live.
    let pointers = NonNull::new(unsafe { web_page_pointers_of_document(document.as_ptr()) })?;
    // SAFETY: LibWeb answers the live cell of the pointers of the navigable.
    Some(unsafe { Gc::from_non_null(pointers.cast()) })
}

/// The cells of the pointers of the navigables of the page of `document` that this process hosts.
fn pointers_of_page(vm: &Vm, document: DomNode) -> MarkedVec<'_, PointersRef> {
    unsafe extern "C" fn append(context: *mut c_void, pointers: NonNull<c_void>) {
        // SAFETY: The context is the list below, and LibWeb calls back with live cells of pointers.
        unsafe {
            (*context.cast_const().cast::<MarkedVec<'_, PointersRef>>()).push(Gc::from_non_null(pointers.cast()));
        }
    }

    let pointers = MarkedVec::new(vm);
    // SAFETY: The document is live, and the list outlives the call.
    unsafe { web_page_for_each_pointers(document.as_ptr(), (&raw const pointers).cast_mut().cast(), append) };
    pointers
}

/// Whether the mouse was over a node of the page of `document` that was removed, and has not hovered what is there now,
/// which it does once a frame shows that.
pub(crate) fn mouse_has_yet_to_hover_after_removal(vm: &Vm, document: DomNode) -> bool {
    pointers_of_page(vm, document)
        .values()
        .iter()
        .any(|pointers| pointers.legacy_mouse.removed_pointer_target_ancestor.get().is_some())
}

fn add(a: CssPixelPoint, b: CssPixelPoint) -> CssPixelPoint {
    CssPixelPoint::new(a.x + b.x, a.y + b.y)
}

fn subtract(a: FfiCssPixelPoint, b: FfiCssPixelPoint) -> FfiCssPixelPoint {
    FfiCssPixelPoint {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

fn is_connected(vm: &Vm, node: DomNode) -> bool {
    dom_bindings::is_connected(on_main_thread(vm), node.cell())
}

fn node_document(vm: &Vm, node: DomNode) -> DomNode {
    DomNode::from(dom_bindings::node_document(on_main_thread(vm), node.cell()))
}

fn is_fully_active(document: DomNode) -> bool {
    // SAFETY: The node is a live document.
    unsafe { CppDocument::from_raw(document.as_ptr()) }.is_fully_active()
}

/// # Safety
///
/// `node` must be a live node.
unsafe fn dom_node(node: NonNull<NodeCell>) -> DomNode {
    // SAFETY: Guaranteed by the caller.
    DomNode::from(unsafe { node.as_ref() })
}

/// Dispatches `event` to `target`, and answers whether it was not canceled. Runs script.
fn dispatch(target: DomNode, event: &AnyEvent) -> bool {
    event_target::dispatch(
        Vm::of_this_thread(),
        dom_bindings::event_target_of_node(target.cell()),
        *event,
    )
}

/// The node to fire an event at that releases a press on `target`, where media controls kept the press or not.
fn target_of_release(vm: &Vm, press_was_kept: bool, target: DomNode) -> DomNode {
    // SAFETY: The function answers the live target, or the live host of the shadow tree that it is in.
    unsafe {
        dom_node(media_controls::target_of_pointer_release(
            on_main_thread(vm),
            press_was_kept,
            target.cell(),
        ))
    }
}

/// Dispatches `event` to the window of `document`, and answers whether it was not canceled. Runs script.
fn dispatch_to_window(document: DomNode, event: &AnyEvent) -> bool {
    // SAFETY: The node is a live document.
    let Some(window) = unsafe { CppDocument::from_raw(document.as_ptr()) }.window() else {
        return true;
    };
    window.as_event_target().dispatch_event(*event)
}
