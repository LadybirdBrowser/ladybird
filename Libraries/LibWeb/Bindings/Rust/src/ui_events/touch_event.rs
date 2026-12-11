/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! TouchEvent, https://w3c.github.io/touch-events/#touchevent-interface
//!
//! A TouchEvent owns the UIEvent of the C++ code that it is, a Bindings::RustUIEvent. The event's touch target list
//! holds the targets of its touches, which dispatch retargets for each event path entry; dispatch then has this module
//! retarget the touch lists. C++ creates the touch events of the platform with create_touch_event() of
//! UIEvents/Touch.h, which calls into this module.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Vm};

use super::event_modifier::EventModifierInit;
use super::touch::Touch;
use super::touch_list::TouchList;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::event_target::{CppEvent, CppEventTarget, UIEventKind};
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_ui_events_set_touch_target_list(event: *mut c_void, touch_targets: ak::Span<'_, *mut c_void>);
}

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
pub(crate) struct TouchEvent {
    event: CppEvent,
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

impl Wrappable for TouchEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

fn is_same_target(target: Option<&CppEventTarget>, other: *mut c_void) -> bool {
    target.map_or(core::ptr::null_mut(), CppEventTarget::as_ptr) == other
}

impl TouchEvent {
    /// Makes the object of `event`, a RustUIEvent, a TouchEvent, and sets the event's touch target list to the
    /// targets of its touches.
    fn create(
        vm: &Vm,
        event: CppEvent,
        touches: &[Ref<Touch>],
        target_touches: &[Ref<Touch>],
        changed_touches: &[Ref<Touch>],
        modifiers: TouchEventModifiers,
    ) -> Ref<Self> {
        let touch_targets: Vec<*mut c_void> = touches
            .iter()
            .chain(target_touches)
            .chain(changed_touches)
            .map(|touch| touch.target_cell().as_ptr())
            .collect();
        let original_touches = TouchList::create(vm, touches);
        let original_target_touches = TouchList::create(vm, target_touches);
        let original_changed_touches = TouchList::create(vm, changed_touches);
        let object = allocate(vm, |_| Self {
            event,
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
        // SAFETY: The event is the RustUIEvent of the object, whose which attribute is the one of UIEvent.
        unsafe { object.event.set_ui_event_owner(object, None) };
        // SAFETY: The event and the targets, which its touches keep alive, are live.
        unsafe { web_ui_events_set_touch_target_list(object.event.as_ptr(), ak::Span::new(&touch_targets)) };
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: TouchEventInit<'_>,
    ) -> WebIdlResult<Ref<Self>> {
        let modifiers = &event_init_dict.parent;
        let ui = &modifiers.parent;
        let event = CppEvent::create_ui_event_for_owner(
            cx.realm(),
            &r#type,
            ui.parent.bubbles,
            ui.parent.cancelable,
            ui.parent.composed,
            ui.view,
            ui.detail,
            UIEventKind::UIEvent,
        );
        Ok(Self::create(
            cx.vm(),
            event,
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

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://dom.spec.whatwg.org/#concept-event-dispatch
    // NB: Each event path entry has retargeted touch targets. Clone changed Touch objects so that snapshots retained by
    //     another listener remain immutable, and reuse each clone across the three lists.
    fn retarget_touch_lists(&self, vm: &Vm, targets: &[*mut c_void]) {
        {
            let last_touch_targets = self.last_touch_targets.borrow();
            if last_touch_targets.len() == targets.len()
                && last_touch_targets
                    .iter()
                    .zip(targets)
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

/// Makes the RustUIEvent a TouchEvent whose touch lists are empty and whose modifier keys are not pressed, for
/// createEvent().
pub(crate) fn initialize_touch_event_for_create_event(vm: &Vm, event: CppEvent) {
    let modifiers = TouchEventModifiers {
        alt_key: false,
        meta_key: false,
        ctrl_key: false,
        shift_key: false,
    };
    TouchEvent::create(vm, event, &[], &[], &[], modifiers);
}

/// Makes the RustUIEvent a TouchEvent with the touch lists, whose Touch objects C++ lends, and the modifier keys.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_initialize_touch_event(
    event: &LentCppCell<cpp_class::Event>,
    touches: ak::Span<'_, NonNull<c_void>>,
    target_touches: ak::Span<'_, NonNull<c_void>>,
    changed_touches: ak::Span<'_, NonNull<c_void>>,
    modifiers: TouchEventModifiers,
) {
    let vm = event.vm();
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
    TouchEvent::create(
        vm,
        CppEvent::from_lent(event),
        &touches.values(),
        &target_touches.values(),
        &changed_touches.values(),
        modifiers,
    );
}

/// Retargets the touch lists of the TouchEvent to the event's touch target list, which C++ lends.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn web_ui_events_touch_event_retarget_touch_lists(
    owner: &InterfaceCell,
    touch_targets: ak::Span<'_, *mut c_void>,
) {
    let vm = owner.vm();
    if let Some(touch_event) = owner.implementation_if::<TouchEvent>() {
        touch_event.retarget_touch_lists(vm, touch_targets.as_slice());
    }
}
