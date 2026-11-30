/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The IDL attributes of type Element? that reflect a content attribute, and the explicitly set attr-elements that the
//! elements keep for them.
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
//!
//! An element keeps its explicitly set attr-elements in the rarer state of its rare extras, see dom/rare_extras.rs, as
//! weak references, which the collector clears as their elements die.

use core::cell::Cell;
use core::ptr::NonNull;

use libgc_api::WeakImpl;

use crate::dom::attributes::remove_an_attribute_by_namespace_and_local_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::BorrowedString;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A content attribute that an IDL attribute of type Element? reflects, for which the element keeps an explicitly set
/// attr-element.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflectedElementAttribute {
    /// https://html.spec.whatwg.org/multipage/popover.html#attr-popovertarget
    PopoverTarget,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-commandfor
    CommandFor,
}

const REFLECTED_ELEMENT_ATTRIBUTE_COUNT: usize = 2;

impl ReflectedElementAttribute {
    /// The local name of the content attribute.
    const fn local_name(self) -> &'static str {
        match self {
            Self::PopoverTarget => "popovertarget",
            Self::CommandFor => "commandfor",
        }
    }

    /// The interned local name of the content attribute.
    fn interned_local_name(self) -> ak::Utf16FlyString {
        ak::Utf16FlyString::from_utf8(self.local_name())
    }
}

/// The explicitly set attr-elements of an element, by the content attribute they are for, each a weak reference to an
/// element or null.
#[derive(Default)]
pub(crate) struct ExplicitlySetAttrElements([Cell<Option<WeakImpl>>; REFLECTED_ELEMENT_ATTRIBUTE_COUNT]);

impl ExplicitlySetAttrElements {
    /// The explicitly set attr-element for `attribute`, or none where it is null or its element died.
    fn get(&self, attribute: ReflectedElementAttribute) -> Option<NodeRef> {
        // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
        let weak = unsafe { &*self.0[attribute as usize].as_ptr() };
        // SAFETY: The cell of a live weak reference is a live element.
        weak.as_ref()?
            .cell()
            .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
    }

    fn set(&self, _main_thread: &mut MainThread<'_>, attribute: ReflectedElementAttribute, element: Option<NodeRef>) {
        // SAFETY: The element is a live cell, and the caller is on the main thread, which owns the heap.
        let weak = element.map(|element| unsafe { WeakImpl::for_cell(NonNull::from(element.cell()).cast()) });
        drop(self.0[attribute as usize].replace(weak));
    }
}

/// The explicitly set attr-element of `element` for `attribute`, if it is not null and its element lives.
fn explicitly_set_attr_element(element: NodeRef, attribute: ReflectedElementAttribute) -> Option<NodeRef> {
    rare_extras(element)?
        .rarer()?
        .explicitly_set_attr_elements
        .get(attribute)
}

/// Whether `attr_element` is a descendant of any of `element`'s shadow-including ancestors.
fn is_descendant_of_any_shadow_including_ancestor(attr_element: NodeRef, element: NodeRef) -> bool {
    // NB: attrElement is a descendant of its root, so this holds exactly when that root is a shadow-including ancestor
    //     of element.
    let root = attr_element.root();
    root != attr_element && root != element && is_shadow_including_inclusive_descendant_of(element, root)
}

/// Runs `element`'s get the attr-associated element for `attribute`, whose reflected IDL attribute has the type
/// Element?.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-element
pub(crate) fn get_the_attr_associated_element(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    attribute: ReflectedElementAttribute,
) -> Option<NodeRef> {
    // 1. Let element be the result of running reflectedTarget's get the element.
    // 2. Let contentAttributeValue be the result of running reflectedTarget's get the content attribute.
    let content_attribute_value = attribute_in_no_namespace(
        element
            .read(main_thread)
            .as_element()
            .expect("an element reflects the attribute"),
        attribute.local_name(),
    );

    // 3. If reflectedTarget's explicitly set attr-element is not null:
    if let Some(attr_element) = explicitly_set_attr_element(element, attribute) {
        // 1. If reflectedTarget's explicitly set attr-element is a descendant of any of element's shadow-including
        //    ancestors, then return reflectedTarget's explicitly set attr-element.
        if is_descendant_of_any_shadow_including_ancestor(attr_element, element) {
            return Some(attr_element);
        }

        // 2. Return null.
        return None;
    }

    // 4. Otherwise, if contentAttributeValue is not null, return the first element candidate, in tree order, that meets
    //    the following criteria:
    //     * candidate's root is the same as element's root;
    //     * candidate's ID is contentAttributeValue; and
    //     * candidate implements T.
    //    If no such element exists, then return null.
    // NB: T is Element for every attribute here.
    if let Some(content_attribute_value) = content_attribute_value {
        return get_an_element_by_id(element.root(), content_attribute_value.units());
    }

    // 5. Return null.
    None
}

/// The setter steps of the IDL attribute of type Element? of `element` that reflects `attribute`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn set_the_attr_associated_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: ReflectedElementAttribute,
    value: Option<NodeRef>,
) {
    // 1. If the given value is null:
    let Some(value) = value else {
        // 1. Set this's explicitly set attr-element to null.
        clear_explicitly_set_attr_element(main_thread, element, attribute);

        // 2. Run this's delete the content attribute.
        let local_name = attribute.interned_local_name();
        // SAFETY: The interned local name lives for the call.
        let borrowed_local_name = unsafe { BorrowedString::from_raw(local_name.raw_identity()) };
        remove_an_attribute_by_namespace_and_local_name(main_thread, element, None, borrowed_local_name);

        // 3. Return.
        return;
    };

    // 2. Run this's set the content attribute with the empty string.
    let local_name = attribute.interned_local_name();
    set_an_attribute_value(
        main_thread,
        element,
        local_name.raw_identity(),
        ak::Utf16String::default(),
        0,
        0,
    );

    // 3. Set this's explicitly set attr-element to a weak reference to the given value.
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .explicitly_set_attr_elements
        .set(main_thread, attribute, Some(value));
}

/// Sets the explicitly set attr-element of `element` for `attribute` to null, as the attribute change steps of an
/// element that keeps one do for a change to the attribute, and as the setter steps do.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
pub(crate) fn clear_explicitly_set_attr_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: ReflectedElementAttribute,
) {
    if let Some(rarer) = rare_extras(element).and_then(|extras| extras.rarer()) {
        rarer.explicitly_set_attr_elements.set(main_thread, attribute, None);
    }
}

/// The attribute change steps of an element that keeps an explicitly set attr-element for `attribute`, for a change to
/// that attribute, for C++.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_clear_explicitly_set_attr_element(
    element: &NodeCell,
    attribute: ReflectedElementAttribute,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    clear_explicitly_set_attr_element(&mut main_thread, element, attribute);
}
