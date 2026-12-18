/*
 * Copyright (c) 2022, Jonah Shafran <jonahshafran@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Weak.h>
#include <LibWeb/ARIA/AttributeNames.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::ARIA {

#define ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_active_descendant_element, aria_active_descendant)

#define ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES                      \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_controls_elements, aria_controls)           \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_described_by_elements, aria_described_by)   \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_details_elements, aria_details)             \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_error_message_elements, aria_error_message) \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_flow_to_elements, aria_flow_to)             \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_labelled_by_elements, aria_labelled_by)     \
    __ENUMERATE_ARIA_ATTRIBUTE(aria_owns_elements, aria_owns)

// OPTIMIZATION: DOM::Element, the only subclass, declares the ARIA attributes, the default semantics and the hooks this
//               calls, so that this has no virtual functions, and adds no vtable pointer to every element.
class WEB_API ARIAMixin {
public:
    // The value of the given ARIA attribute, falling back to the default ARIA state and property semantics.
#define __ENUMERATE_ARIA_ATTRIBUTE(name, attribute) \
    Optional<Utf16String> name##_or_default_semantics() const;
    ENUMERATE_ARIA_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

    DOM::Element& to_element();
    DOM::Element const& to_element() const;

    Optional<Role> role_from_role_attribute_value() const;
    enum class RoleSource : u8 {
        RoleAttribute,
        DefaultSemantics,
    };
    Optional<Role> role_from_role_value(Optional<Utf16String> const&, RoleSource) const;
    Optional<Role> role_or_default() const;
    Optional<Role> default_role() const;

    bool has_global_aria_attribute() const;

    // https://www.w3.org/TR/wai-aria-1.2/#valuetype_idref_list
    Vector<Utf16String> parse_id_reference_list(Optional<Utf16String> const&) const;

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    GC::Ptr<DOM::Element> attribute() const;                         \
    void set_##attribute(GC::Ptr<DOM::Element> value);
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)   \
    Optional<Vector<GC::Weak<DOM::Element>> const&> attribute() const; \
    void set_##attribute(Optional<Vector<GC::Weak<DOM::Element>>>);
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

protected:
    struct RareData {
        AK_ALLOC_WITH_KMALLOC;

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    GC::Weak<DOM::Element> attribute;
        ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    OwnPtr<Vector<GC::Weak<DOM::Element>>> attribute;
        ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    };

    ARIAMixin() = default;
    ~ARIAMixin() = default;
};

}
