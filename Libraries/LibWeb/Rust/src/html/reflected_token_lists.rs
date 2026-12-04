/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOMTokenLists of the reflected IDL attributes of the elements whose classes Rust defines no payload for: the
//! relList, sizes and blocking attributes of link elements, the blocking attributes of script and style elements, the
//! sandbox attribute of iframe elements and the relList attribute of SVG a elements. Their node keeps them in its
//! rarer extras, see dom/rare_extras.rs, from the first time one is asked for, and the attribute change steps of every
//! element keep them in step with their content attributes.
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes

use core::cell::Cell;
use core::cell::OnceCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use libgc_api::Trace;

use crate::dom::element_core::ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS;
use crate::dom::hooks;
use crate::dom::hooks::TokenListAttribute;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::stage::MainThread;

/// The most DOMTokenLists of reflected IDL attributes that an element of one class has, those of a link element.
const MAX_REFLECTED_TOKEN_LISTS: usize = 3;

/// A DOMTokenList of a reflected IDL attribute, and the attribute it reflects, or none in a slot that holds no list yet.
struct ReflectedTokenList {
    attribute: Cell<Option<TokenListAttribute>>,
    list: WrappableMember,
}

/// The field of the rarer extras of an element that holds its DOMTokenLists of reflected IDL attributes, from the
/// first time one is asked for.
#[derive(Default)]
pub(crate) struct ReflectedTokenListsField(OnceCell<Box<[ReflectedTokenList; MAX_REFLECTED_TOKEN_LISTS]>>);

// SAFETY: Visits the lists in place, in memory that the node owns, which only reflected_token_list() writes while it
//         lives, never a finalizer or sweep callback.
unsafe impl Trace for ReflectedTokenListsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(lists) = self.0.get() else {
            return;
        };
        for entry in lists.iter() {
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(&entry.list) };
        }
    }
}

/// If a reflected IDL attribute has the type DOMTokenList, then its getter steps are to return a DOMTokenList object
/// whose associated element is this and associated attribute's local name is the reflected content attribute name.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn reflected_token_list(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: TokenListAttribute,
) -> NonNull<c_void> {
    // NB: The attributes are [SameObject], so the element keeps the list it made the first time.
    let lists = ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .reflected_token_lists
        .0
        .get_or_init(|| {
            Box::new(core::array::from_fn(|_| ReflectedTokenList {
                attribute: Cell::new(None),
                list: WrappableMember::null(),
            }))
        });
    let mut free_slot = None;
    for entry in lists.iter() {
        match entry.attribute.get() {
            Some(entry_attribute) if entry_attribute == attribute => {
                return entry.list.get().expect("a slot with an attribute holds a list");
            }
            Some(_) => {}
            None => {
                free_slot.get_or_insert(entry);
            }
        }
    }
    let entry = free_slot.expect("an element has no more reflected DOMTokenLists than MAX_REFLECTED_TOKEN_LISTS");
    let list = hooks::create_dom_token_list(main_thread, element, attribute);
    entry.list.set(list);
    entry.attribute.set(Some(attribute));
    let core = element.element_core().expect("only an element reflects attributes");
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS);
    list
}

/// The attribute change steps of the DOMTokenLists of the reflected IDL attributes of `element`, for a change to its
/// attribute without a namespace whose local name is `local_name`, which run for an element that has one.
pub(crate) fn attribute_changed(main_thread: &mut MainThread<'_>, element: NodeRef, local_name: Utf16StringUnits<'_>) {
    let Some(lists) = rare_extras(element)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.reflected_token_lists.0.get())
    else {
        return;
    };
    for entry in lists.iter() {
        if let Some(attribute) = entry.attribute.get()
            && units_equal_ascii(local_name, attribute.local_name())
            && let Some(list) = entry.list.get()
        {
            hooks::dom_token_list_attribute_changed(main_thread, list);
        }
    }
}
