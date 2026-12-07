/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The prototypes that custom element constructors gave their elements, per definition and realm, which new wrappers
//! of custom elements get, in their realm.

use core::cell::RefCell;
use core::ffi::c_void;
use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use libjs_rust::api::{CellHeader, Gc, GcWeak, Object, Realm, Vm};

struct DefinitionPrototype {
    definition: GcWeak<CellHeader>,
    prototype: GcWeak<Object>,
}

impl DefinitionPrototype {
    fn is_dead(&self) -> bool {
        self.definition.get().is_none() || self.prototype.get().is_none()
    }

    fn prototype_for(&self, definition: NonNull<c_void>, realm: Gc<Realm>) -> Option<Gc<Object>> {
        let entry_definition = self.definition.get()?;
        let prototype = self.prototype.get()?;
        (entry_definition.as_non_null().cast() == definition && prototype.shape().realm() == realm).then_some(prototype)
    }
}

thread_local! {
    // NB: The weak references live as long as the heap of the thread, which they must not outlive.
    static DEFINITION_PROTOTYPES: ManuallyDrop<RefCell<Vec<DefinitionPrototype>>> =
        const { ManuallyDrop::new(RefCell::new(Vec::new())) };
}

/// Remembers the prototype that the constructor of the custom element definition, a HTML::CustomElementDefinition, gave
/// its element, for the realm of the prototype.
///
/// # Safety
///
/// `definition` must be a live HTML::CustomElementDefinition, and `prototype` a live object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_remember_custom_element_definition_prototype(
    definition: NonNull<c_void>,
    prototype: NonNull<c_void>,
) {
    let heap = Vm::of_this_thread().heap();
    // SAFETY: Guaranteed by the caller.
    let prototype = unsafe { Gc::<Object>::from_non_null(prototype.cast()) };
    let realm = prototype.shape().realm();
    DEFINITION_PROTOTYPES.with(|entries| {
        let mut entries = entries.borrow_mut();
        entries.retain(|entry| !entry.is_dead());
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.prototype_for(definition, realm).is_some())
        {
            entry.prototype = GcWeak::new(heap, prototype);
            return;
        }
        entries.push(DefinitionPrototype {
            // SAFETY: Guaranteed by the caller.
            definition: GcWeak::new(heap, unsafe { Gc::from_non_null(definition.cast()) }),
            prototype: GcWeak::new(heap, prototype),
        });
    });
}

/// The prototype that the constructor of the custom element definition, a HTML::CustomElementDefinition, gave its
/// element in the realm, if it has remembered one.
pub(crate) fn custom_element_definition_prototype(definition: NonNull<c_void>, realm: Gc<Realm>) -> Option<Gc<Object>> {
    DEFINITION_PROTOTYPES.with(|entries| {
        let mut entries = entries.borrow_mut();
        entries.retain(|entry| !entry.is_dead());
        entries.iter().find_map(|entry| entry.prototype_for(definition, realm))
    })
}
