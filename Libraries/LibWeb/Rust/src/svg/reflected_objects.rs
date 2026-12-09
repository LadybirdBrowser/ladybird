/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the reflecting IDL attributes of SVG elements return, such as SVGAnimatedNumber and
//! SVGAnimatedLength, which the bindings make. The attributes are [SameObject], or behave as if they were, so an element
//! keeps each object it made in its rarer extras, see dom/rare_extras.rs, from the first time one is asked for, and
//! the attribute change steps of every element tell the objects that follow their content attribute of each change.
//! https://svgwg.org/svg2-draft/types.html#TermReflect

use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use libgc_api::Trace;

use crate::dom::element_core::ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::stage::MainThread;

/// The steps that an object runs after a change to the content attribute it reflects, given the start of its cell.
pub type SynchronizeSteps = fn(NonNull<c_void>);

/// An object that a reflecting IDL attribute of an element returned, the local name of the attribute without a
/// namespace that it reflects, and which of the objects of the attribute it is, as an attribute that takes two numbers
/// has one for each.
struct ReflectedObject {
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SynchronizeSteps>,
    object: WrappableMember,
}

/// The field of the rarer extras of an element that holds the objects of its reflecting IDL attributes, from the first
/// time one is asked for.
#[derive(Default)]
pub(crate) struct ReflectedObjectsField(OnceCell<Box<UnsafeCell<Vec<ReflectedObject>>>>);

impl ReflectedObjectsField {
    /// The objects. Only reflected_object() adds to them, which holds no reference to them while it makes an object.
    fn objects(&self) -> Option<&[ReflectedObject]> {
        // SAFETY: Nothing changes the objects while a reference to them lives, see reflected_object().
        self.0.get().map(|objects| unsafe { (*objects.get()).as_slice() })
    }
}

// SAFETY: Visits the objects in place, in memory that the element owns, which only reflected_object() grows while it
//         lives, never a finalizer or sweep callback, and never while a collection runs.
unsafe impl Trace for ReflectedObjectsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(objects) = self.objects() else {
            return;
        };
        for entry in objects {
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(&entry.object) };
        }
    }
}

/// The object that the reflecting IDL attribute of `element` returns that reflects `attribute`, the one that `slot`
/// numbers among those of the attribute, which `create` makes the first time it is asked for, as the start of its
/// cell. `synchronize` runs on the object after each change to the attribute.
pub(crate) fn reflected_object(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SynchronizeSteps>,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    let existing = rare_extras(element)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.svg_reflected_objects.objects())
        .and_then(|objects| {
            objects
                .iter()
                .find(|entry| entry.slot == slot && entry.attribute == attribute)
        });
    if let Some(entry) = existing {
        return entry.object.get().expect("an entry holds an object");
    }

    // NB: The object is made before the element keeps it, as making it can collect garbage, which traces the objects.
    let object = create();
    let objects = ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .svg_reflected_objects
        .0
        .get_or_init(Box::default);
    let entry = ReflectedObject {
        attribute,
        slot,
        synchronize,
        object: WrappableMember::null(),
    };
    // SAFETY: Nothing else references the objects while this adds one, see ReflectedObjectsField::objects().
    let objects = unsafe { &mut *objects.get() };
    objects.push(entry);
    objects.last().expect("the entry was just added").object.set(object);
    let core = element.element_core().expect("only an element reflects attributes");
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS);
    object
}

/// The attribute change steps of the objects of the reflecting IDL attributes of `element`, for a change to its
/// attribute without a namespace whose local name is `local_name`, which run for an element that has one.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
pub(crate) fn attribute_changed(element: NodeRef, local_name: Utf16StringUnits<'_>) {
    let objects = || {
        rare_extras(element)
            .and_then(|extras| extras.rarer())
            .and_then(|rarer| rarer.svg_reflected_objects.objects())
            .unwrap_or_default()
    };
    // NB: The steps can make objects, which reflected_object() never does here, but which can collect garbage, so each
    //     entry is looked up again after the steps of the one before it.
    let mut index = 0;
    while let Some(entry) = objects().get(index) {
        index += 1;
        if let Some(synchronize) = entry.synchronize
            && units_equal_ascii(local_name, entry.attribute)
            && let Some(object) = entry.object.get()
        {
            synchronize(object);
        }
    }
}
