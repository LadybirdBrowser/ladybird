/*
 * Copyright (c) 2022, Jonah Shafran <jonahshafran@gmail.com>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/ARIA/ARIAMixin.h>
#include <LibWeb/ARIA/Roles.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWebCommon/Infra/CharacterTypes.h>

namespace Web::ARIA {

DOM::Element& ARIAMixin::to_element()
{
    return static_cast<DOM::Element&>(*this);
}

DOM::Element const& ARIAMixin::to_element() const
{
    return static_cast<DOM::Element const&>(*this);
}

#define __ENUMERATE_ARIA_ATTRIBUTE(name, attribute)                                \
    Optional<Utf16String> ARIAMixin::name##_or_default_semantics() const           \
    {                                                                              \
        auto const& element = to_element();                                        \
        if (auto value = element.name(); value.has_value())                        \
            return value;                                                          \
        return element.default_aria_state_or_property_value(AttributeNames::name); \
    }
ENUMERATE_ARIA_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

static void for_each_ascii_whitespace_separated_token(Utf16View input, Function<IterationDecision(Utf16View)> const& callback)
{
    size_t start = 0;
    for (size_t i = 0; i <= input.length_in_code_units(); ++i) {
        if (i != input.length_in_code_units() && !Infra::is_ascii_whitespace(input.code_unit_at(i)))
            continue;

        if (i > start && callback(input.substring_view(start, i - start)) == IterationDecision::Break)
            return;
        start = i + 1;
    }
}

// https://www.w3.org/TR/wai-aria-1.2/#introroles
Optional<Role> ARIAMixin::role_from_role_attribute_value() const
{
    // 1. Use the rules of the host language to detect that an element has a role attribute and to identify the attribute value string for it.
    return role_from_role_value(to_element().role(), RoleSource::RoleAttribute);
}

// NB: libweb_rust picks the role, see Rust/src/html/aria_role.rs.
Optional<Role> ARIAMixin::role_from_role_value(Optional<Utf16String> const& maybe_role_string, RoleSource source) const
{
    if (!maybe_role_string.has_value())
        return OptionalNone {};

    auto role = DOM::RustFFI::rust_aria_role_from_role_value(&to_element(), maybe_role_string->raw_identity(), static_cast<DOM::RustFFI::RoleSource>(source), DOM::RustFFI::NameCheck::ComputedName);
    if (role == DOM::RustFFI::ARIA_ROLE_NONE)
        return OptionalNone {};
    return static_cast<Role>(role);
}

Optional<Role> ARIAMixin::role_or_default() const
{
    if (auto role = role_from_role_attribute_value(); role.has_value())
        return role;
    return default_role();
}

// NB: libweb_rust picks the default role, see Rust/src/html/aria_role.rs.
Optional<Role> ARIAMixin::default_role() const
{
    auto role = DOM::RustFFI::AriaRole::alert;
    if (!DOM::RustFFI::rust_element_default_role(&to_element(), &role))
        return {};
    return static_cast<Role>(role);
}

// https://www.w3.org/TR/wai-aria-1.2/#global_states
bool ARIAMixin::has_global_aria_attribute() const
{
    auto const& element = to_element();
    return element.aria_atomic().has_value()
        || element.aria_braille_label().has_value()
        || element.aria_braille_role_description().has_value()
        || element.aria_busy().has_value()
        || element.aria_controls().has_value()
        || element.aria_current().has_value()
        || element.aria_described_by().has_value()
        || element.aria_description().has_value()
        || element.aria_details().has_value()
        || element.aria_disabled().has_value()
        || element.aria_drop_effect().has_value()
        || element.aria_error_message().has_value()
        || element.aria_flow_to().has_value()
        || element.aria_grabbed().has_value()
        || element.aria_has_popup().has_value()
        || element.aria_hidden().has_value()
        || element.aria_invalid().has_value()
        || element.aria_key_shortcuts().has_value()
        || element.aria_label().has_value()
        || element.aria_labelled_by().has_value()
        || element.aria_live().has_value()
        || element.aria_owns().has_value()
        || element.aria_relevant().has_value()
        || element.aria_role_description().has_value();
}

Vector<Utf16String> ARIAMixin::parse_id_reference_list(Optional<Utf16String> const& id_list) const
{
    Vector<Utf16String> result;
    if (!id_list.has_value())
        return result;

    for_each_ascii_whitespace_separated_token(id_list->utf16_view(), [&](auto id_reference_view) {
        if (to_element().id_reference_exists(id_reference_view))
            result.append(Utf16String::from_utf16(id_reference_view));
        return IterationDecision::Continue;
    });
    return result;
}

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)  \
    GC::Ptr<DOM::Element> ARIAMixin::attribute() const                \
    {                                                                 \
        auto const* rare_data = to_element().aria_rare_data();        \
        return rare_data ? rare_data->attribute.ptr() : nullptr;      \
    }                                                                 \
                                                                      \
    void ARIAMixin::set_##attribute(GC::Ptr<DOM::Element> value)      \
    {                                                                 \
        if (!value) {                                                 \
            if (auto* rare_data = to_element().aria_rare_data())      \
                rare_data->attribute = nullptr;                       \
            return;                                                   \
        }                                                             \
        to_element().ensure_aria_rare_data().attribute = value.ptr(); \
    }
ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute)                                       \
    Optional<Vector<GC::Weak<DOM::Element>> const&> ARIAMixin::attribute() const                           \
    {                                                                                                      \
        auto const* rare_data = to_element().aria_rare_data();                                             \
        if (!rare_data || !rare_data->attribute)                                                           \
            return {};                                                                                     \
        return *rare_data->attribute;                                                                      \
    }                                                                                                      \
                                                                                                           \
    void ARIAMixin::set_##attribute(Optional<Vector<GC::Weak<DOM::Element>>> value)                        \
    {                                                                                                      \
        if (!value.has_value()) {                                                                          \
            if (auto* rare_data = to_element().aria_rare_data())                                           \
                rare_data->attribute.clear();                                                              \
        } else {                                                                                           \
            to_element().ensure_aria_rare_data().attribute = make<Vector<GC::Weak<DOM::Element>>>(*value); \
        }                                                                                                  \
        /* NB: The referenced elements are cached per DOM tree version. */                                 \
        to_element().bump_dom_tree_version();                                                              \
    }
ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE

}
