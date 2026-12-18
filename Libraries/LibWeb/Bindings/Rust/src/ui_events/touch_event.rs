/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TouchEvent, https://w3c.github.io/touch-events/#touchevent-interface

use core::cell::Cell;
use core::ffi::c_void;
use core::mem::offset_of;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, EventCell, EventTargetCell};
use libweb_rust::dom::event::EventKind;

use super::event_modifier::EventModifierInit;
use super::touch::Touch;
use super::touch_list::TouchList;
use super::ui_event::{UIEvent, UIEventData};
use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::event::{AnyEvent, EventInterface};

/// The dictionary TouchEventInit of UIEvents/TouchEvent.idl.
pub(crate) struct TouchEventInit<'vm> {
    pub(crate) parent: EventModifierInit,
    pub(crate) changed_touches: MarkedVec<'vm, Ref<Touch>>,
    pub(crate) target_touches: MarkedVec<'vm, Ref<Touch>>,
    pub(crate) touches: MarkedVec<'vm, Ref<Touch>>,
}

/// The modifier keys of a TouchEvent.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct TouchEventModifiers {
    alt_key: bool,
    meta_key: bool,
    ctrl_key: bool,
    shift_key: bool,
}

// https://w3c.github.io/touch-events/#touchevent-interface
#[derive(Trace)]
#[repr(C)]
pub(crate) struct TouchEvent {
    ui_event: UIEvent,
    touches: Cell<Ref<TouchList>>,
    target_touches: Cell<Ref<TouchList>>,
    changed_touches: Cell<Ref<TouchList>>,
    original_touches: Ref<TouchList>,
    original_target_touches: Ref<TouchList>,
    original_changed_touches: Ref<TouchList>,
    last_touch_targets: GcRefCell<Vec<Option<CppEventTarget>>>,
    #[gc(untraced)]
    modifiers: TouchEventModifiers,
}

impl Inherits<UIEvent> for TouchEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, ui_event) == 0;

    fn parent(&self) -> &UIEvent {
        &self.ui_event
    }
}

impl Wrappable for TouchEvent {}

fn is_same_target(target: Option<&CppEventTarget>, other: *mut c_void) -> bool {
    target.map_or(core::ptr::null_mut(), CppEventTarget::as_ptr) == other
}

impl TouchEvent {
    fn create(
        vm: &Vm,
        ui_event: UIEvent,
        touches: &[Ref<Touch>],
        target_touches: &[Ref<Touch>],
        changed_touches: &[Ref<Touch>],
        modifiers: TouchEventModifiers,
    ) -> Ref<Self> {
        let touch_targets: Vec<&EventTargetCell> = touches
            .iter()
            .chain(target_touches)
            .chain(changed_touches)
            // SAFETY: The touch keeps its target alive.
            .map(|touch| unsafe { &*touch.target_cell().as_ptr().cast() })
            .collect();
        let original_touches = TouchList::create(vm, touches);
        let original_target_touches = TouchList::create(vm, target_touches);
        let original_changed_touches = TouchList::create(vm, changed_touches);
        let object = allocate(vm, |_| Self {
            ui_event,
            touches: Cell::new(original_touches),
            target_touches: Cell::new(original_target_touches),
            changed_touches: Cell::new(original_changed_touches),
            original_touches,
            original_target_touches,
            original_changed_touches,
            last_touch_targets: GcRefCell::new(
                touches
                    .iter()
                    .chain(target_touches)
                    .chain(changed_touches)
                    .map(|touch| Some(touch.target_cell().clone()))
                    .collect(),
            ),
            modifiers,
        });
        dom_bindings::set_touch_target_list(on_main_thread(vm), object.event().core(), &touch_targets);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: TouchEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let modifiers = &event_init_dict.parent;
        let ui_event = UIEvent::new::<Self>(cx.realm(), &r#type, &modifiers.parent);
        Ok(Self::create(
            cx.vm(),
            ui_event,
            &event_init_dict.touches.values(),
            &event_init_dict.target_touches.values(),
            &event_init_dict.changed_touches.values(),
            TouchEventModifiers {
                alt_key: modifiers.alt_key,
                meta_key: modifiers.meta_key,
                ctrl_key: modifiers.ctrl_key,
                shift_key: modifiers.shift_key,
            },
        ))
    }

    // https://dom.spec.whatwg.org/#concept-event-dispatch
    // NB: Each event path entry has retargeted touch targets. Clone changed Touch objects so that snapshots retained by
    //     another listener remain immutable, and reuse each clone across the three lists.
    fn retarget_touch_lists(&self, vm: &Vm) {
        let targets: Vec<*mut c_void> = dom_bindings::touch_target_list(on_main_thread(vm), self.event().core())
            .into_iter()
            .map(|target| target.map_or(core::ptr::null_mut(), |target| target.as_ptr().cast()))
            .collect();
        {
            let last_touch_targets = self.last_touch_targets.borrow();
            if last_touch_targets.len() == targets.len()
                && last_touch_targets
                    .iter()
                    .zip(&targets)
                    .all(|(last, &target)| is_same_target(last.as_ref(), target))
            {
                return;
            }
        }
        *self.last_touch_targets.borrow_mut(vm) = targets
            .iter()
            .map(|&target| {
                // SAFETY: The targets of the event's touch target list are live EventTargets.
                (!target.is_null()).then(|| unsafe { CppEventTarget::from_raw(target) })
            })
            .collect();

        // NB: The clones, by the address of the Touch that each one is a clone of.
        let mut clone_indices = HashMap::<*mut c_void, usize>::new();
        let clones = MarkedVec::new(vm);
        let mut offset = 0;
        let mut retarget = |original: Ref<TouchList>| {
            let touches = MarkedVec::with_capacity(vm, original.touches().len());
            let mut changed = false;
            for &touch in original.touches() {
                let target = targets.get(offset).copied().unwrap_or(core::ptr::null_mut());
                offset += 1;
                // NB: A touch target is never null, but keep the touch if it is.
                if target.is_null() || target == touch.target_cell().as_ptr() {
                    touches.push(touch);
                    continue;
                }
                changed = true;
                let index = *clone_indices.entry(touch.as_ptr().cast()).or_insert_with(|| {
                    // SAFETY: The target is a live EventTarget.
                    let target = unsafe { CppEventTarget::from_raw(target) };
                    clones.push(touch.clone_with_target(vm, target));
                    clones.len() - 1
                });
                if let Some(clone) = clones.get(index) {
                    touches.push(clone);
                }
            }
            if changed {
                TouchList::create(vm, &touches.values())
            } else {
                original
            }
        };
        let touches = retarget(self.original_touches);
        self.touches.set(touches);
        let target_touches = retarget(self.original_target_touches);
        self.target_touches.set(target_touches);
        let changed_touches = retarget(self.original_changed_touches);
        self.changed_touches.set(changed_touches);
    }

    pub(crate) fn touches(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TouchList>> {
        Ok(self.touches.get())
    }

    pub(crate) fn target_touches(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TouchList>> {
        Ok(self.target_touches.get())
    }

    pub(crate) fn changed_touches(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TouchList>> {
        Ok(self.changed_touches.get())
    }

    pub(crate) fn alt_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.modifiers.alt_key)
    }

    pub(crate) fn meta_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.modifiers.meta_key)
    }

    pub(crate) fn ctrl_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.modifiers.ctrl_key)
    }

    pub(crate) fn shift_key(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.modifiers.shift_key)
    }
}

pub(crate) fn create_touch_event_for_create_event(vm: &Vm, time_stamp: f64) -> Ref<TouchEvent> {
    let modifiers = TouchEventModifiers {
        alt_key: false,
        meta_key: false,
        ctrl_key: false,
        shift_key: false,
    };
    let ui_event = UIEvent::new_for_create_event::<TouchEvent>(EventKind::Other, time_stamp);
    TouchEvent::create(vm, ui_event, &[], &[], &[], modifiers)
}

/// # Safety
///
/// The type and the view of `event` must be live.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn web_ui_events_create_touch_event(
    event: &UIEventData,
    touches: ak::Span<'_, NonNull<c_void>>,
    target_touches: ak::Span<'_, NonNull<c_void>>,
    changed_touches: ak::Span<'_, NonNull<c_void>>,
    modifiers: TouchEventModifiers,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let to_touches = |cells: ak::Span<'_, NonNull<c_void>>| {
        let touches = MarkedVec::with_capacity(vm, cells.as_slice().len());
        for &cell in cells.as_slice() {
            // SAFETY: C++ lends live Touch objects.
            touches.push(unsafe { cell_from_abi::<Touch>(cell.as_ptr()) });
        }
        touches
    };
    let touches = to_touches(touches);
    let target_touches = to_touches(target_touches);
    let changed_touches = to_touches(changed_touches);
    cell_into_abi(TouchEvent::create(
        vm,
        // SAFETY: Guaranteed by the caller.
        unsafe { UIEvent::from_data::<TouchEvent>(EventKind::Other, event) },
        &touches.values(),
        &target_touches.values(),
        &changed_touches.values(),
        modifiers,
    ))
}

#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_dom_retarget_touch_lists(event: &EventCell) {
    if let Some(event) = AnyEvent::of_cell(event).downcast::<TouchEvent>() {
        event.retarget_touch_lists(Vm::of_this_thread());
    }
}
