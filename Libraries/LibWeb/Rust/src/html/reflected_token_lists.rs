/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOMTokenLists of the reflected IDL attributes of the elements whose classes Rust defines no payload for: the
//! relList, sizes and blocking attributes of link elements, the blocking attributes of script and style elements, the
//! sandbox attribute of iframe elements, the relList attribute of SVG a elements, and the part attribute of every
//! element. Their node keeps them in its rarer extras, in the field of svg/reflected_objects.rs, from the first time
//! one is asked for, and the attribute change steps of every element keep them in step with their content attributes.
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;

use crate::dom::element_core::ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS;
use crate::dom::hooks;
use crate::dom::hooks::TokenListAttribute;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;
use crate::svg::reflected_objects::ReflectedObjectKey;

/// If a reflected IDL attribute has the type DOMTokenList, then its getter steps are to return a DOMTokenList object
/// whose associated element is this and associated attribute's local name is the reflected content attribute name.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn reflected_token_list(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: TokenListAttribute,
) -> NonNull<c_void> {
    // NB: The attributes are [SameObject], so the element keeps the list it made the first time.
    let key = ReflectedObjectKey::TokenList(attribute);
    if let Some(list) = rare_extras(element)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.reflected_objects.find(key))
    {
        return list;
    }
    // NB: The list is made before the element keeps it, as making it can collect garbage, which traces the objects.
    let list = hooks::create_dom_token_list(main_thread, element, attribute);
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .reflected_objects
        .add(key, None, list);
    let core = element.element_core().expect("only an element reflects attributes");
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS);
    list
}

/// The attribute change steps of the DOMTokenLists of the reflected IDL attributes of `element`, for a change to its
/// attribute without a namespace whose local name is `local_name`, which run for an element that has one.
pub(crate) fn attribute_changed(main_thread: &mut MainThread<'_>, element: NodeRef, local_name: Utf16StringUnits<'_>) {
    let lists = || {
        rare_extras(element)
            .and_then(|extras| extras.rarer())
            .map(|rarer| &rarer.reflected_objects)
    };
    // NB: The steps can make objects, which can collect garbage, so each entry is looked up again after the steps of
    //     the one before it.
    let mut index = 0;
    while let Some((key, _, list)) = lists().and_then(|lists| lists.entry(index)) {
        index += 1;
        if let ReflectedObjectKey::TokenList(attribute) = key
            && units_equal_ascii(local_name, attribute.local_name())
        {
            hooks::dom_token_list_attribute_changed(main_thread, list);
        }
    }
}
