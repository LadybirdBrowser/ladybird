/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16FlyString.h>
#include <LibGC/RootVector.h>
#include <LibGC/WeakInlines.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Array.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/ARIA/AttributeNames.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/ElementInternals.h>

// NB: The engine functions that the Rust bindings of the reflected Element? and FrozenArray<Element>? attributes of
//     ARIAMixin call, on an element or on an ElementInternals object. The content attribute that an attribute reflects
//     says which of the element references of ARIAMixin it gets and sets.

namespace Web::ARIA {

template<typename T>
static GC::Ptr<DOM::Element> explicitly_set_attribute_element(T const& object, Utf16FlyString const& content_attribute)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return object.attribute();
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

template<typename T>
static void set_explicitly_set_attribute_element(T& object, Utf16FlyString const& content_attribute, GC::Ptr<DOM::Element> element)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return object.set_##attribute(element);
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

template<typename T>
static Optional<Vector<GC::Weak<DOM::Element>> const&> explicitly_set_attribute_elements(T const& object, Utf16FlyString const& content_attribute)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return object.attribute();
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

template<typename T>
static void set_explicitly_set_attribute_elements(T& object, Utf16FlyString const& content_attribute, Optional<Vector<GC::Weak<DOM::Element>>> elements)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return object.set_##attribute(move(elements));
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

// The value of a reflected Element? or FrozenArray<Element>? attribute of the object, whose wrapper is in the realm.
template<typename T>
static JS::Value reflected_element_attribute(T& object, JS::Realm& realm, Utf16FlyString const& content_attribute, bool is_list)
{
    auto& wrapper_world = Bindings::host_defined_wrapper_world(realm);
    if (!is_list) {
        auto element = object.get_the_attribute_associated_element(content_attribute, explicitly_set_attribute_element(object, content_attribute));
        if (!element)
            return JS::js_null();
        return wrap(wrapper_world, realm, GC::Ref { *element }).ptr();
    }

    auto elements = object.get_the_attribute_associated_elements(content_attribute, explicitly_set_attribute_elements(object, content_attribute));

    // NB: The getter returns the same frozen array for as long as it holds the same elements, as [SameObject] would.
    auto cached_array = Bindings::cached_reflected_element_array(object, wrapper_world, content_attribute);
    if (Bindings::cached_reflected_element_array_contains_same_elements(cached_array, elements))
        return cached_array ? JS::Value(cached_array.ptr()) : JS::js_null();

    if (!elements.has_value())
        return JS::js_null();

    auto array = MUST(JS::Array::create(realm, elements->size()));
    for (size_t i = 0; i < elements->size(); ++i)
        MUST(array->create_data_property(JS::PropertyKey { i }, wrap(wrapper_world, realm, elements->at(i)).ptr()));
    MUST(array->set_integrity_level(JS::Object::IntegrityLevel::Frozen));
    Bindings::set_cached_reflected_element_array(object, wrapper_world, content_attribute, array);
    return array;
}

// Sets a reflected Element? or FrozenArray<Element>? attribute of the object, whose wrapper is in the realm, to null or
// to the elements.
template<typename T>
static void set_reflected_element_attribute(T& object, JS::Realm& realm, Utf16FlyString const& content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    auto remove_content_attribute = [&] {
        if constexpr (IsSame<T, DOM::Element>)
            object.remove_attribute_ns({}, content_attribute);
        else
            object.remove_attribute(content_attribute);
    };

    if (!is_list) {
        if (is_null) {
            set_explicitly_set_attribute_element(object, content_attribute, {});
            remove_content_attribute();
            return;
        }
        object.set_attribute_value(content_attribute, Utf16String {});
        set_explicitly_set_attribute_element(object, content_attribute, elements[0]);
        return;
    }

    Bindings::set_cached_reflected_element_array(object, Bindings::host_defined_wrapper_world(realm), content_attribute, nullptr);

    if (is_null) {
        set_explicitly_set_attribute_elements(object, content_attribute, {});
        remove_content_attribute();
        return;
    }

    object.set_attribute_value(content_attribute, Utf16String {});

    Vector<GC::Weak<DOM::Element>> weak_elements;
    weak_elements.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        weak_elements.unchecked_append(*elements[i]);
    set_explicitly_set_attribute_elements(object, content_attribute, move(weak_elements));
}

extern "C" {

// Called by Bindings/Rust/src/bindings/reflection.rs.
JSValue web_aria_reflected_element_attribute(DOM::Element*, JS::Realm*, FlatPtr content_attribute, bool is_list);
bool web_aria_element_internals_reflected_element_attribute(JSObject* wrapper, FlatPtr content_attribute, bool is_list, JSValue* value);
void web_aria_set_reflected_element_attribute(DOM::Element*, JS::Realm*, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count);
void web_aria_element_internals_set_reflected_element_attribute(HTML::ElementInternals*, JS::Realm*, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count);

JSValue web_aria_reflected_element_attribute(DOM::Element* element, JS::Realm* realm, FlatPtr content_attribute, bool is_list)
{
    return JS::HostABI::value_to_abi(reflected_element_attribute(*element, *realm, Utf16FlyString::from_raw(content_attribute), is_list));
}

bool web_aria_element_internals_reflected_element_attribute(JSObject* wrapper, FlatPtr content_attribute, bool is_list, JSValue* value)
{
    *value = JS::HostABI::value_to_abi(JS::js_undefined());
    auto* object = JS::HostABI::object_from_abi(wrapper);
    auto* element_internals = Bindings::impl_from<HTML::ElementInternals>(object);
    if (!element_internals)
        return false;
    *value = JS::HostABI::value_to_abi(reflected_element_attribute(*element_internals, object->shape().realm(), Utf16FlyString::from_raw(content_attribute), is_list));
    return true;
}

void web_aria_set_reflected_element_attribute(DOM::Element* element, JS::Realm* realm, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    set_reflected_element_attribute(*element, *realm, Utf16FlyString::from_raw(content_attribute), is_list, is_null, elements, count);
}

void web_aria_element_internals_set_reflected_element_attribute(HTML::ElementInternals* element_internals, JS::Realm* realm, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    set_reflected_element_attribute(*element_internals, *realm, Utf16FlyString::from_raw(content_attribute), is_list, is_null, elements, count);
}
}

}
