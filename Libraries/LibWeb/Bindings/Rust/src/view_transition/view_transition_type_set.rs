/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ViewTransitionTypeSet, https://drafts.csswg.org/css-view-transitions-2/#viewtransitiontypeset

use core::cell::RefCell;

use ak::Utf16FlyString;
use libjs_rust::api::{Gc, PrimitiveString, Set, Trace, Value, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::setlike::{Setlike, WorldEntries, WritableSetlike};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::CppDocument;

/// The type of a value of the set, a JS string that the bindings converted the value to.
fn type_of_value(value: Value) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(value.as_string().utf16_string_in_place())
}

// https://drafts.csswg.org/css-view-transitions-2/#viewtransitiontypeset
#[derive(Trace)]
pub(crate) struct ViewTransitionTypeSet {
    /// The document of the view transition whose active types these are.
    document: CppDocument,

    /// The types, in insertion order.
    #[gc(untraced)]
    types: RefCell<Vec<Utf16FlyString>>,

    set_entries: WorldEntries<Set>,
}

impl Wrappable for ViewTransitionTypeSet {}

impl ViewTransitionTypeSet {
    /// A new ViewTransitionTypeSet, with `types` as a set.
    pub(super) fn create(vm: &Vm, document: CppDocument, types: Vec<Utf16FlyString>) -> Ref<Self> {
        let mut unique_types: Vec<Utf16FlyString> = Vec::with_capacity(types.len());
        for r#type in types {
            if !unique_types.contains(&r#type) {
                unique_types.push(r#type);
            }
        }
        allocate(vm, |_| ViewTransitionTypeSet {
            document,
            types: RefCell::new(unique_types),
            set_entries: WorldEntries::default(),
        })
    }

    pub(super) fn types(&self) -> Vec<Utf16FlyString> {
        self.types.borrow().clone()
    }
}

impl Setlike for ViewTransitionTypeSet {
    fn set_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Set> {
        self.set_entries.get_or_create(cx, || {
            let set = Set::create(cx.vm(), cx.realm());
            for r#type in self.types() {
                let value = Value::from_string(PrimitiveString::create_from_fly_string(cx.vm(), &r#type));
                set.set_add(cx.vm(), value);
            }
            set
        })
    }

    fn set_entries_size(&self) -> usize {
        self.types.borrow().len()
    }

    fn set_entries_contain(&self, value: Value) -> bool {
        self.types.borrow().contains(&type_of_value(value))
    }
}

impl WritableSetlike for ViewTransitionTypeSet {
    fn set_add(&self, cx: &BrandedCallContext<'_>, value: Value) {
        let r#type = type_of_value(value);
        if self.types.borrow().contains(&r#type) {
            return;
        }
        self.types.borrow_mut().push(r#type);
        self.set_entries
            .for_each_live(cx.vm(), |_, set| set.set_add(cx.vm(), value));
        self.document.publish_active_view_transition_types(cx.vm());
    }

    fn set_remove(&self, cx: &BrandedCallContext<'_>, value: Value) -> bool {
        let r#type = type_of_value(value);
        let Some(position) = self.types.borrow().iter().position(|existing| *existing == r#type) else {
            return false;
        };
        self.types.borrow_mut().remove(position);
        self.set_entries.for_each_live(cx.vm(), |_, set| {
            set.set_remove(cx.vm(), value);
        });
        self.document.publish_active_view_transition_types(cx.vm());
        true
    }

    fn set_clear(&self, cx: &BrandedCallContext<'_>) {
        self.types.borrow_mut().clear();
        self.set_entries.for_each_live(cx.vm(), |_, set| set.set_clear(cx.vm()));
        self.document.publish_active_view_transition_types(cx.vm());
    }
}
