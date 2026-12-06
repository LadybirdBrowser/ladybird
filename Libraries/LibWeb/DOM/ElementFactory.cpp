/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/NodeClassHeadersGenerated.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/CustomElements/CustomElementAlgorithms.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementName.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/Namespace.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::DOM {

// How a new element starts out where that is not as the constructors of its class make it: the ELEMENT_* flags of its
// core, and its custom element state.
struct NewElementState {
    u8 core_flags { 0 };
    CustomElementState custom_element_state { CustomElementState::Undefined };
};

// A new element of the class T with the node document `document`, the name `qualified_name` and the state `state`, and
// otherwise as T's constructor makes it. libweb_rust allocates every element (see Rust/src/dom/element_objects.rs), and
// makes it whole, or makes its prefix, over which C++ then constructs the payload of T.
template<typename T>
static GC::Ref<T> allocate_element(Document& document, QualifiedName const& qualified_name, NewElementState state)
{
    auto custom_element_state = to_underlying(state.custom_element_state);
    auto& element = *RustFFI::rust_dom_create_element(&document, NodeClassTraits<T>::id, qualified_name.identity(), state.core_flags, custom_element_state);
    // OPTIMIZATION: The constructor of DOM::Element gives an element with a payload the state that libweb_rust gave it
    //               again, so the state is not set once more after the payload is constructed. Setting it would compare
    //               the states and call the style invalidation for the change, which does nothing for a new element.
    if constexpr (element_class_has_payload<T>)
        return GC::CellConstructionHook<T>::construct_payload_over(element, RustMadePrefix { .custom_element_state = custom_element_state });
    else
        return static_cast<T&>(element);
}

// Whether the class T keeps the initialize_element() of DOM::Element, which does nothing. A class that overrides it, or
// one that derives from a class that does, has an initialize_element() of another type, and one that overrides it out of
// reach of this file is found to override it as well.
template<typename T>
static constexpr bool keeps_initialize_element_of_element = requires {
    requires IsSame<decltype(&T::initialize_element), void (Element::*)()>;
};

template<typename ElementType>
static GC::Ref<ElementType> create_element_on_heap(Document& document, QualifiedName const& qualified_name, NewElementState state = {})
{
    auto element = allocate_element<ElementType>(document, qualified_name, state);
    // NB: A class whose objects libweb_rust makes whole keeps the initialize_element() of DOM::Element, which does
    //     nothing, see GC::CellConstructionHook::adds_nothing_to().
    if constexpr (element_class_has_payload<ElementType>) {
        // OPTIMIZATION: Most classes with a payload keep it too, such as HTMLInputElement, so the call through the table
        //               of virtual functions, which would do nothing, is left out for them.
        if constexpr (!keeps_initialize_element_of_element<ElementType>)
            static_cast<Element&>(*element).initialize_element();
    }
    return element;
}

// NB: libweb_rust has the lists, see Rust/src/dom/element_interface.rs.
ErrorOr<FixedArray<Utf16FlyString>> valid_local_names_for_given_html_element_interface(StringView html_element_interface_name)
{
    Vector<Utf16FlyString> names;
    RustFFI::rust_dom_valid_local_names_for_given_html_element_interface(html_element_interface_name.bytes(), &names, [](void* context, ReadonlyBytes name) {
        static_cast<Vector<Utf16FlyString>*>(context)->append(Utf16FlyString::from_ascii_without_validation(StringView { name }));
    });
    return FixedArray<Utf16FlyString>::create(names.span());
}

// https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface
bool is_unknown_html_element(Utf16FlyString const& tag_name)
{
    // NOTE: This is intentionally case-sensitive.

    // 1. If name is applet, bgsound, blink, isindex, keygen, multicol, nextid, or spacer, then return HTMLUnknownElement.
    if (tag_name.is_one_of(HTML::TagNames::applet, HTML::TagNames::bgsound, HTML::TagNames::blink, HTML::TagNames::isindex, HTML::TagNames::keygen, HTML::TagNames::multicol, HTML::TagNames::nextid, HTML::TagNames::spacer))
        return true;

    // 2. If name is acronym, basefont, big, center, nobr, noembed, noframes, plaintext, rb, rtc, strike, or tt, then return HTMLElement.
    // 3. If name is listing or xmp, then return HTMLPreElement.
    // 4. Otherwise, if this specification defines an interface appropriate for the element type corresponding to the local name name, then return that interface.
    // 5. If other applicable specifications define an appropriate interface for name, then return the interface they define.
#define __ENUMERATE_HTML_TAG(name, tag)   \
    if (tag_name == HTML::TagNames::name) \
        return false;
    ENUMERATE_HTML_TAGS
#undef __ENUMERATE_HTML_TAG

    // 6. If name is a valid custom element name, then return HTMLElement.
    if (HTML::is_valid_custom_element_name(tag_name))
        return false;

    // 7. Return HTMLUnknownElement.
    return true;
}

template<typename T>
static GC::Ref<Element> create_element_of_class_on_heap(Document& document, QualifiedName const& qualified_name, NewElementState state)
{
    if constexpr (IsBaseOf<Element, T> && !__is_abstract(T))
        return create_element_on_heap<T>(document, qualified_name, state);
    else
        VERIFY_NOT_REACHED();
}

static GC::Ref<Element> create_element_of_class(NodeClassId class_id, Document& document, QualifiedName const& qualified_name, NewElementState state = {})
{
    switch (class_id) {
#define __CREATE_ELEMENT_OF_CLASS(T) \
    case NodeClassTraits<T>::id:     \
        return create_element_of_class_on_heap<T>(document, qualified_name, state);
        ENUMERATE_NODE_CLASSES(__CREATE_ELEMENT_OF_CLASS)
#undef __CREATE_ELEMENT_OF_CLASS
    default:
        VERIFY_NOT_REACHED();
    }
}

// https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom%3Aelement-interface
// NB: libweb_rust finds the element interface for a name, see Rust/src/dom/element_interface.rs.
static GC::Ref<Element> create_html_element(Document& document, QualifiedName const& qualified_name)
{
    auto class_id = RustFFI::rust_dom_html_element_interface(qualified_name.identity());
    return create_element_of_class(class_id, document, qualified_name);
}

static GC::Ref<Element> create_svg_element(Document& document, QualifiedName const& qualified_name)
{
    auto class_id = RustFFI::rust_dom_svg_element_interface(qualified_name.identity());
    return create_element_of_class(class_id, document, qualified_name);
}

static GC::Ref<Element> create_mathml_element(Document& document, QualifiedName const& qualified_name)
{
    auto class_id = RustFFI::rust_dom_mathml_element_interface(qualified_name.identity());
    return create_element_of_class(class_id, document, qualified_name);
}

// https://dom.spec.whatwg.org/#create-an-element-internal
template<typename Interface>
GC::Ref<Element> create_element_internal(Document& document, Interface interface, Utf16FlyString local_name, Optional<Utf16FlyString> namespace_, Optional<Utf16FlyString> prefix, CustomElementState custom_element_state, Optional<Utf16FlyString> is_value, GC::Ptr<HTML::CustomElementRegistry> registry)
{
    // 1. Let element be a new element that implements interface, with namespace set to namespace, namespace prefix set
    //    to prefix, local name set to localName, custom element registry set to registry, custom element state set to
    //    state, custom element definition set to null, is value set to is, and node document set to document.
    auto qualified_name = QualifiedName { local_name, prefix, namespace_ };
    auto element = interface(document, qualified_name);
    element->set_custom_element_registry(registry);
    element->set_custom_element_state(custom_element_state);
    element->set_is_value(move(is_value));
    // NB: Document is set in the call to `interface()` above. Custom element definition is null by default.

    // 2. Assert: element’s attribute list is empty.
    VERIFY(!element->has_attributes());

    // 3. Return element.
    return element;
}

HTMLElementInterface html_element_interface_for(Utf16FlyString const& local_name)
{
    auto qualified_name = QualifiedName { local_name, {}, Namespace::HTML };
    auto class_id = RustFFI::rust_dom_html_element_interface(qualified_name.identity());
    return { move(qualified_name), class_id };
}

NewElementRegistry new_element_registry(Document const& document, GC::Ptr<HTML::CustomElementRegistry> registry)
{
    // NB: This is the test of Element::set_custom_element_registry().
    return { registry, HTML::is_a_global_custom_element_registry(registry) && registry == document.custom_element_registry() };
}

GC::Ref<Element> create_uncustomized_html_element(Document& document, HTMLElementInterface const& interface, NewElementRegistry const& registry)
{
    // OPTIMIZATION: The element is made with the custom element state "uncustomized", and with the flag that stands for
    //               the document's global registry where that is its registry, as setting them would give it. Any other
    //               registry is set as it is for every element.
    NewElementState state {
        .core_flags = registry.is_global_registry_of_document ? RustFFI::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY : static_cast<u8>(0),
        .custom_element_state = CustomElementState::Uncustomized,
    };
    auto element = create_element_of_class(interface.class_id, document, interface.qualified_name, state);
    if (!registry.is_global_registry_of_document && registry.registry)
        element->set_custom_element_registry(registry.registry);
    return element;
}

// https://dom.spec.whatwg.org/#concept-create-element
WebIDL::ExceptionOr<GC::Ref<Element>> create_element(Document& document, Utf16FlyString local_name, Optional<Utf16FlyString> namespace_, Optional<Utf16FlyString> prefix, Optional<Utf16FlyString> is_value, bool synchronous_custom_elements_flag, Variant<GC::Ptr<HTML::CustomElementRegistry>, Default> initial_registry)
{
    // 1. Let result be null.
    GC::Ptr<Element> result;

    // 2. If registry is "default", then set registry to the result of looking up a custom element registry given
    //    document.
    GC::Ptr<HTML::CustomElementRegistry> registry = initial_registry.visit(
        [&document](Default const&) {
            return HTML::look_up_a_custom_element_registry(document);
        },
        [](GC::Ptr<HTML::CustomElementRegistry> pointer) {
            return pointer;
        });

    // 3. Let definition be the result of looking up a custom element definition given registry, namespace, localName,
    //    and is.
    // OPTIMIZATION: Autonomous custom element names must contain a hyphen, and customized built-in elements require `is`.
    bool const may_be_custom_element = is_value.has_value() || local_name.view().contains('-');
    GC::Ptr<HTML::CustomElementDefinition> definition;
    if (may_be_custom_element)
        definition = HTML::look_up_a_custom_element_definition(registry, namespace_, local_name, is_value);

    // 4. If definition is non-null, and definition’s name is not equal to its local name (i.e., definition represents
    //    a customized built-in element):
    if (definition && definition->name() != definition->local_name()) {
        // 1. Let interface be the element interface for localName and the HTML namespace.
        // 2. Set result to the result of creating an element internal given document, interface, localName, the HTML
        //    namespace, prefix, "undefined", is, and registry.
        result = create_element_internal(document, create_html_element, local_name, Namespace::HTML, prefix, CustomElementState::Undefined, is_value, registry);

        // 3. If synchronousCustomElements is true, then run this step while catching any exceptions:
        if (synchronous_custom_elements_flag) {
            // 1. Upgrade result using definition.
            // If this step threw an exception exception:
            // 1. Report exception for definition’s constructor’s corresponding JavaScript object’s associated
            //    realm’s global object.
            if (web_html_upgrade_an_element_and_report(result.ptr(), definition.ptr())) {
                // 2. Set result’s custom element state to "failed".
                result->set_custom_element_state(CustomElementState::Failed);
            }
        }

        // 4. Otherwise, enqueue a custom element upgrade reaction given result and definition.
        else {
            result->enqueue_a_custom_element_upgrade_reaction(*definition);
        }
    }

    // 5. Otherwise, if definition is non-null, then:
    else if (definition) {
        // 1. If synchronousCustomElements is true:
        if (synchronous_custom_elements_flag) {
            // 3. Run these steps while catching any exceptions:
            // If any of these steps threw an exception, then:
            // 1. Report exception for definition’s constructor’s corresponding JavaScript object’s associated
            //    realm’s global object.
            auto* constructed_element = web_html_construct_autonomous_custom_element_and_report(
                &document,
                local_name.raw_identity(),
                prefix.has_value() ? prefix->raw_identity() : 0,
                registry.ptr(),
                definition.ptr());

            if (!constructed_element) {
                // 2. Set result to the result of creating an element internal given document, HTMLUnknownElement,
                //    localName, the HTML namespace, prefix, "failed", null, and registry.
                result = create_element_internal(document, [](auto& document, auto qualified_name) { return create_element_on_heap<HTML::HTMLUnknownElement>(document, qualified_name); }, local_name, Namespace::HTML, prefix, CustomElementState::Failed, {}, registry);
            }

            else {
                result = constructed_element;
            }
        }

        // 2. Otherwise:
        else {
            // 1. Set result to the result of creating an element internal given document, HTMLElement, localName, the HTML
            //    namespace, prefix, "undefined", null, and registry.
            result = create_element_internal(document, [](auto& document, auto qualified_name) { return create_element_on_heap<HTML::HTMLElement>(document, qualified_name); }, local_name, Namespace::HTML, prefix, CustomElementState::Undefined, {}, registry);

            // 2. Enqueue a custom element upgrade reaction given result and definition.
            result->enqueue_a_custom_element_upgrade_reaction(*definition);
        }
    }

    // 6. Otherwise:
    else {
        // 1. Let interface be the element interface for localName and namespace.
        // 2. Set result to the result of creating an element internal given document, interface, localName, namespace,
        //    prefix, "uncustomized", is, and registry.
        if (namespace_ == Namespace::HTML) {
            result = create_element_internal(document, create_html_element, local_name, namespace_, prefix, CustomElementState::Uncustomized, is_value, registry);

            // 3. If namespace is the HTML namespace, and either localName is a valid custom element name or is is
            //    non-null, then set result’s custom element state to "undefined".
            if (may_be_custom_element && (is_value.has_value() || HTML::is_valid_custom_element_name(local_name)))
                result->set_custom_element_state(CustomElementState::Undefined);
        }

        else if (namespace_ == Namespace::SVG) {
            result = create_element_internal(document, create_svg_element, local_name, namespace_, prefix, CustomElementState::Uncustomized, is_value, registry);
        }

        else if (namespace_ == Namespace::MathML) {
            result = create_element_internal(document, create_mathml_element, local_name, namespace_, prefix, CustomElementState::Uncustomized, is_value, registry);
        }

        else {
            // https://dom.spec.whatwg.org/#concept-element-interface
            // The element interface for any name and namespace is Element, unless stated otherwise.
            result = create_element_internal(document, [](auto& document, auto qualified_name) { return create_element_on_heap<DOM::Element>(document, qualified_name); }, local_name, namespace_, prefix, CustomElementState::Uncustomized, is_value, registry);
        }
    }

    // 7. Return result.
    return GC::Ref { *result };
}

// NB: The elements that the legacy factory functions of HTML create, for Libraries/LibWeb/Bindings/Rust/src/html.
enum class LegacyFactoryFunctionElement : u8 {
    Audio,
    Image,
    Option,
};

extern "C" WEB_API Element* web_dom_create_element_for_legacy_factory_function(Document&, LegacyFactoryFunctionElement);

// Creates an element given the document, the local name of the element, and the HTML namespace.
// NB: Without an is value and with the synchronous custom elements flag unset, creating an element whose local name is
//     not a valid custom element name cannot throw.
Element* web_dom_create_element_for_legacy_factory_function(Document& document, LegacyFactoryFunctionElement element)
{
    auto local_name = [&] {
        switch (element) {
        case LegacyFactoryFunctionElement::Audio:
            return HTML::TagNames::audio;
        case LegacyFactoryFunctionElement::Image:
            return HTML::TagNames::img;
        case LegacyFactoryFunctionElement::Option:
            return HTML::TagNames::option;
        }
        VERIFY_NOT_REACHED();
    }();
    return MUST(create_element(document, local_name, Namespace::HTML)).ptr();
}

}
