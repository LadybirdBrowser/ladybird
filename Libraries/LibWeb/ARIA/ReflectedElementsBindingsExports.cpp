/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16FlyString.h>
#include <LibGC/RootVector.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/ARIA/AttributeNames.h>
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

// The element that a reflected Element? attribute of the object gets, or null.
template<typename T>
static DOM::Element* reflected_element_attribute(T& object, Utf16FlyString const& content_attribute)
{
    return object.get_the_attribute_associated_element(content_attribute, explicitly_set_attribute_element(object, content_attribute)).ptr();
}

using CreateFrozenArray = GC::ForeignCell* (*)(void* context, DOM::Element* const* elements, size_t count);

// The frozen array of the wrappers in the wrapper world of the elements that a reflected FrozenArray<Element>? attribute
// of the object gets, or null. The Rust bindings create a new array when this calls create_frozen_array.
template<typename T>
static GC::ForeignCell* reflected_elements_attribute(T& object, Bindings::WrapperWorld const& wrapper_world, Utf16FlyString const& content_attribute, void* context, CreateFrozenArray create_frozen_array)
{
    auto elements = object.get_the_attribute_associated_elements(content_attribute, explicitly_set_attribute_elements(object, content_attribute));

    // NB: The getter returns the same frozen array for as long as it holds the same elements, as [SameObject] would.
    auto cached_array = Bindings::cached_reflected_element_array(object, wrapper_world, content_attribute);
    if (Bindings::cached_reflected_element_array_contains_same_elements(cached_array, elements))
        return cached_array.ptr();

    if (!elements.has_value())
        return nullptr;

    static_assert(sizeof(GC::Ref<DOM::Element>) == sizeof(DOM::Element*));
    auto array = create_frozen_array(context, reinterpret_cast<DOM::Element* const*>(elements->data()), elements->size());
    Bindings::set_cached_reflected_element_array(object, wrapper_world, content_attribute, array);
    return array;
}

// Sets a reflected Element? or FrozenArray<Element>? attribute of the object, whose wrapper is in the wrapper world, to
// null or to the elements.
template<typename T>
static void set_reflected_element_attribute(T& object, Bindings::WrapperWorld const& wrapper_world, Utf16FlyString const& content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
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

    Bindings::set_cached_reflected_element_array(object, wrapper_world, content_attribute, nullptr);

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

// Called by Bindings/Rust/src/bindings/reflection.rs, with an element, or with an ElementInternals object if
// is_element_internals is true.
DOM::Element* web_aria_reflected_element_attribute(void* object, bool is_element_internals, FlatPtr content_attribute);
GC::ForeignCell* web_aria_reflected_elements_attribute(void* object, bool is_element_internals, Bindings::WrapperWorld const*, FlatPtr content_attribute, void* context, CreateFrozenArray);
void web_aria_set_reflected_element_attribute(void* object, bool is_element_internals, Bindings::WrapperWorld const*, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count);

DOM::Element* web_aria_reflected_element_attribute(void* object, bool is_element_internals, FlatPtr content_attribute)
{
    if (is_element_internals)
        return reflected_element_attribute(*static_cast<HTML::ElementInternals*>(object), Utf16FlyString::from_raw(content_attribute));
    return reflected_element_attribute(*static_cast<DOM::Element*>(object), Utf16FlyString::from_raw(content_attribute));
}

GC::ForeignCell* web_aria_reflected_elements_attribute(void* object, bool is_element_internals, Bindings::WrapperWorld const* wrapper_world, FlatPtr content_attribute, void* context, CreateFrozenArray create_frozen_array)
{
    if (is_element_internals)
        return reflected_elements_attribute(*static_cast<HTML::ElementInternals*>(object), *wrapper_world, Utf16FlyString::from_raw(content_attribute), context, create_frozen_array);
    return reflected_elements_attribute(*static_cast<DOM::Element*>(object), *wrapper_world, Utf16FlyString::from_raw(content_attribute), context, create_frozen_array);
}

void web_aria_set_reflected_element_attribute(void* object, bool is_element_internals, Bindings::WrapperWorld const* wrapper_world, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    if (is_element_internals)
        return set_reflected_element_attribute(*static_cast<HTML::ElementInternals*>(object), *wrapper_world, Utf16FlyString::from_raw(content_attribute), is_list, is_null, elements, count);
    set_reflected_element_attribute(*static_cast<DOM::Element*>(object), *wrapper_world, Utf16FlyString::from_raw(content_attribute), is_list, is_null, elements, count);
}
}

}
