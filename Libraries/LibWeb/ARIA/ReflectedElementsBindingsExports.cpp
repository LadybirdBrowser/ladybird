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

// NB: The engine functions that the Rust bindings of the reflected Element? and FrozenArray<Element>? attributes of
//     ARIAMixin call on an element. The content attribute that an attribute reflects says which of the element
//     references of ARIAMixin it gets and sets.

namespace Web::ARIA {

static GC::Ptr<DOM::Element> explicitly_set_attribute_element(DOM::Element const& element, Utf16FlyString const& content_attribute)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return element.attribute();
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

static void set_explicitly_set_attribute_element(DOM::Element& element, Utf16FlyString const& content_attribute, GC::Ptr<DOM::Element> attribute_element)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return element.set_##attribute(attribute_element);
    ENUMERATE_ARIA_ELEMENT_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

static Optional<Vector<GC::Weak<DOM::Element>> const&> explicitly_set_attribute_elements(DOM::Element const& element, Utf16FlyString const& content_attribute)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return element.attribute();
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

static void set_explicitly_set_attribute_elements(DOM::Element& element, Utf16FlyString const& content_attribute, Optional<Vector<GC::Weak<DOM::Element>>> elements)
{
#define __ENUMERATE_ARIA_ATTRIBUTE(attribute, referencing_attribute) \
    if (content_attribute == AttributeNames::referencing_attribute)  \
        return element.set_##attribute(move(elements));
    ENUMERATE_ARIA_ELEMENT_LIST_REFERENCING_ATTRIBUTES
#undef __ENUMERATE_ARIA_ATTRIBUTE
    VERIFY_NOT_REACHED();
}

// The element that a reflected Element? attribute of the element gets, or null.
static DOM::Element* reflected_element_attribute(DOM::Element& element, Utf16FlyString const& content_attribute)
{
    return element.get_the_attribute_associated_element(content_attribute, explicitly_set_attribute_element(element, content_attribute)).ptr();
}

using CreateFrozenArray = GC::ForeignCell* (*)(void* context, DOM::Element* const* elements, size_t count);

// The frozen array of the wrappers in the wrapper world of the elements that a reflected FrozenArray<Element>? attribute
// of the element gets, or null. The Rust bindings create a new array when this calls create_frozen_array.
static GC::ForeignCell* reflected_elements_attribute(DOM::Element& element, Bindings::WrapperWorld const& wrapper_world, Utf16FlyString const& content_attribute, void* context, CreateFrozenArray create_frozen_array)
{
    auto elements = element.get_the_attribute_associated_elements(content_attribute, explicitly_set_attribute_elements(element, content_attribute));

    if (!elements.has_value()) {
        Bindings::set_cached_reflected_element_array(element, wrapper_world, content_attribute, nullptr);
        return nullptr;
    }

    // NB: The getter returns the same frozen array for as long as it holds the same elements, as [SameObject] would.
    // AD-HOC: An empty list does not equal the initial cached attr-associated elements, whose object is null.
    //         https://github.com/whatwg/html/pull/12148
    auto cached_array = Bindings::cached_reflected_element_array(element, wrapper_world, content_attribute);
    if (Bindings::cached_reflected_element_array_contains_same_elements(cached_array, *elements))
        return cached_array.ptr();

    static_assert(sizeof(GC::Ref<DOM::Element>) == sizeof(DOM::Element*));
    auto array = create_frozen_array(context, reinterpret_cast<DOM::Element* const*>(elements->data()), elements->size());
    Bindings::set_cached_reflected_element_array(element, wrapper_world, content_attribute, array);
    return array;
}

// Sets a reflected Element? or FrozenArray<Element>? attribute of the element to null or to the elements.
static void set_reflected_element_attribute(DOM::Element& element, Utf16FlyString const& content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    if (!is_list) {
        if (is_null) {
            set_explicitly_set_attribute_element(element, content_attribute, {});
            element.remove_attribute_ns({}, content_attribute);
            return;
        }
        element.set_attribute_value(content_attribute, Utf16String {});
        set_explicitly_set_attribute_element(element, content_attribute, elements[0]);
        return;
    }

    if (is_null) {
        set_explicitly_set_attribute_elements(element, content_attribute, {});
        element.remove_attribute_ns({}, content_attribute);
        return;
    }

    element.set_attribute_value(content_attribute, Utf16String {});

    Vector<GC::Weak<DOM::Element>> weak_elements;
    weak_elements.ensure_capacity(count);
    for (size_t i = 0; i < count; ++i)
        weak_elements.unchecked_append(*elements[i]);
    set_explicitly_set_attribute_elements(element, content_attribute, move(weak_elements));
}

extern "C" {

// Called by Bindings/Rust/src/bindings/reflection.rs.
DOM::Element* web_aria_reflected_element_attribute(DOM::Element* element, FlatPtr content_attribute);
GC::ForeignCell* web_aria_reflected_elements_attribute(DOM::Element* element, Bindings::WrapperWorld const*, FlatPtr content_attribute, void* context, CreateFrozenArray);
void web_aria_set_reflected_element_attribute(DOM::Element* element, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count);

DOM::Element* web_aria_reflected_element_attribute(DOM::Element* element, FlatPtr content_attribute)
{
    return reflected_element_attribute(*element, Utf16FlyString::from_raw(content_attribute));
}

GC::ForeignCell* web_aria_reflected_elements_attribute(DOM::Element* element, Bindings::WrapperWorld const* wrapper_world, FlatPtr content_attribute, void* context, CreateFrozenArray create_frozen_array)
{
    return reflected_elements_attribute(*element, *wrapper_world, Utf16FlyString::from_raw(content_attribute), context, create_frozen_array);
}

void web_aria_set_reflected_element_attribute(DOM::Element* element, FlatPtr content_attribute, bool is_list, bool is_null, DOM::Element* const* elements, size_t count)
{
    set_reflected_element_attribute(*element, Utf16FlyString::from_raw(content_attribute), is_list, is_null, elements, count);
}
}

}
