/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the reflecting IDL attributes of SVG elements return, which the element keeps from the first time
//! one is asked for, see libweb_rust's svg/reflected_objects.rs.
//! https://svgwg.org/svg2-draft/types.html#TermReflect

use core::ptr::NonNull;
use libweb_rust::dom::bindings::OnMainThreadByContract;

use ak::Utf16FlyString;
use libjs_rust::api::Vm;
use libweb_rust::dom::bindings::{SvgSynchronizeSteps, svg_reflected_object};

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Interface, Ref, cell_from_abi, cell_into_abi};
use crate::dom::element::CppElement;

/// The object of the reflecting IDL attribute of `this` that reflects `attribute`, the one that `slot` numbers among
/// those of the attribute, which `create` makes from the element and the name of the attribute the first time it is
/// asked for. `synchronize` runs on the object after each change to the attribute.
pub(crate) fn reflected_object<T: Interface>(
    this: &DomNode,
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SvgSynchronizeSteps>,
    create: impl FnOnce(&Vm, CppElement, Utf16FlyString) -> Ref<T>,
) -> Ref<T> {
    // SAFETY: The node is a live SVG element, and the bindings run on the main thread.
    let cell = unsafe {
        svg_reflected_object(
            OnMainThreadByContract::new(),
            this.cell(),
            attribute,
            slot,
            synchronize,
            || {
                // SAFETY: As above.
                let element = CppElement::from_raw(this.as_ptr());
                let object = create(Vm::of_this_thread(), element, Utf16FlyString::from_utf8(attribute));
                NonNull::new(cell_into_abi(object)).expect("an object has a cell")
            },
        )
    };
    // SAFETY: The element keeps the object that `create` made for the attribute and slot, which is of the interface.
    unsafe { cell_from_abi(cell.as_ptr()) }
}

/// Defines the getters of the IDL attributes that give an object which reflects a content attribute, from a line for each
/// with its name, the interface of the object, and what the interface's reflect() takes.
macro_rules! reflecting_attributes {
    ($($(#[$documentation:meta])* $name:ident: $interface:ident($($argument:expr),*);)*) => {$(
        $(#[$documentation])*
        pub(crate) fn $name(
            this: &crate::bindings::dom_node::DomNode,
            _: &crate::bindings::world::BrandedCallContext<'_>,
        ) -> crate::bindings::WebIdlResult<crate::bindings::interface::Ref<$interface>> {
            Ok($interface::reflect(this, $($argument),*))
        }
    )*};
}
pub(crate) use reflecting_attributes;
