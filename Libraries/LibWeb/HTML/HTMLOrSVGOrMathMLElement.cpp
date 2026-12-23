/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/HTML/HTMLOrSVGOrMathMLElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/dom.html#dom-dataset-dev
GC::Ref<DOMStringMap> HTMLOrSVGOrMathMLElement::dataset(DOM::Element& element)
{
    auto& dataset = element.ensure_element_rare_data().ensure_additional_data().dataset;
    if (!dataset)
        dataset = DOMStringMap::create(element);
    return *dataset;
}

Utf16String const& HTMLOrSVGOrMathMLElement::nonce(DOM::Element const& element)
{
    static NeverDestroyed<Utf16String> empty_nonce;
    auto const* rare_data = element.element_rare_data();
    return rare_data && rare_data->additional_data ? rare_data->additional_data->cryptographic_nonce : *empty_nonce;
}

void HTMLOrSVGOrMathMLElement::set_nonce(DOM::Element& element, Utf16View nonce)
{
    if (nonce.is_empty()) {
        if (auto* rare_data = element.element_rare_data(); rare_data && rare_data->additional_data)
            rare_data->additional_data->cryptographic_nonce = {};
        return;
    }
    element.ensure_element_rare_data().ensure_additional_data().cryptographic_nonce = Utf16String::from_utf16(nonce);
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
void HTMLOrSVGOrMathMLElement::attribute_changed(DOM::Element& element, Utf16FlyString const& local_name, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    // 1. If element does not include HTMLOrSVGOrMathMLElement, then return.
    // 2. If localName is not nonce or namespace is not null, then return.
    if (local_name != HTML::AttributeNames::nonce || namespace_.has_value())
        return;

    // 3. If value is null, then set element's [[CryptographicNonce]] to the empty string.
    if (!value.has_value()) {
        set_nonce(element, {});
    }

    // 4. Otherwise, set element's [[CryptographicNonce]] to value.
    else {
        set_nonce(element, *value);
    }
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
void HTMLOrSVGOrMathMLElement::cloned(DOM::Element const& node, DOM::Element& copy)
{
    // The cloning steps for elements that include HTMLOrSVGOrMathMLElement given node, copy, and subtree
    // are to set copy's [[CryptographicNonce]] to node's [[CryptographicNonce]].
    set_nonce(copy, nonce(node));
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
void HTMLOrSVGOrMathMLElement::inserted(DOM::Element& element)
{
    // NB: libweb_rust leaves out the call for an HTML element with neither a nonce nor an autofocus attribute, among
    //     others, see connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs.

    // Whenever an element including HTMLOrSVGOrMathMLElement becomes browsing-context connected, the user
    // agent must execute the following steps on the element:

    // "A node becomes browsing-context connected when the insertion steps are invoked with it as the argument
    // and it is now browsing-context connected."
    // https://html.spec.whatwg.org/multipage/infrastructure.html#becomes-browsing-context-connected
    if (!element.is_browsing_context_connected())
        return;

    // 1. Let CSP list be element's shadow-including root's policy container's CSP list.
    // NB: A browsing-context connected element's shadow-including root is its node document. The list is read below,
    //     only for an element that has a nonce attribute.

    // 2. If CSP list contains a header-delivered Content Security Policy, and element has a
    //    nonce content attribute whose value is not the empty string, then:
    // OPTIMIZATION: Most elements have no nonce attribute, which is cheaper to rule out than to find the CSP list. The
    //               subtree attribute name filter rules it out for most elements without a lookup.
    // NB: The bit of a name comes from the hash of its code units, so it is worked out once.
    static u64 const s_nonce_name_filter_bit = DOM::Element::name_filter_bit(HTML::AttributeNames::nonce);
    auto might_have_nonce = (element.subtree_name_filter() & s_nonce_name_filter_bit) != 0;
    if (might_have_nonce && element.has_attribute(HTML::AttributeNames::nonce) && element.document().policy_container()->csp_list.contains_header_delivered_policy()) {
        // 2.1. Let nonce be element's [[CryptographicNonce]].
        auto nonce = HTMLOrSVGOrMathMLElement::nonce(element);

        // 2.2. Set an attribute value for element using "nonce" and the empty string.
        element.set_attribute_value(HTML::AttributeNames::nonce, Utf16String {});

        // 2.3. Set element's [[CryptographicNonce]] to nonce.
        set_nonce(element, nonce);
    }

    // https://html.spec.whatwg.org/multipage/interaction.html#the-autofocus-attribute
    // OPTIMIZATION: The subtree attribute name filter rules out the attribute for most elements without a lookup.
    static u64 const s_autofocus_name_filter_bit = DOM::Element::name_filter_bit(HTML::AttributeNames::autofocus);
    auto might_have_autofocus = (element.subtree_name_filter() & s_autofocus_name_filter_bit) != 0;
    if (might_have_autofocus && element.has_attribute(HTML::AttributeNames::autofocus)) {
        // When an element with the autofocus attribute specified is inserted into a document, run the following steps:

        // FIXME: 1. If the user has indicated (for example, by starting to type in a form control) that they do not
        //           wish focus to be changed, then optionally return.

        // 2. Let target be the element's node document.
        auto& target = element.document();

        // 3. If target is not fully active, then return.
        if (!target.is_fully_active())
            return;

        // 4. If target's active sandboxing flag set has the sandboxed automatic features browsing
        //    context flag, then return.
        if (has_flag(target.active_sandboxing_flag_set(), HTML::SandboxingFlagSet::SandboxedAutomaticFeatures))
            return;

        // 5. If the allow focus steps given target return false, then return.
        if (!target.allow_focus())
            return;

        // AD-HOC: Match Chromium, Firefox, and WebKit by excluding autofocus candidates with a cross-origin ancestor.
        for (auto ancestor = target.navigable()->parent(); ancestor; ancestor = ancestor->parent()) {
            auto ancestor_origin = ancestor->active_document_origin();
            if (!ancestor_origin.has_value() || !target.origin().is_same_origin(*ancestor_origin))
                return;
        }

        // 6. Let topDocument be target's node navigable's top-level traversable's active document.
        // FIXME: The candidates of a top-level document hosted by another process are kept there. Only an element same
        //        origin with that document is flushed, which a document isolated from it never is, save for a
        //        same-origin document under a cross-site one.
        auto* top_level_traversable = as_if<LocalTraversableNavigable>(*target.navigable()->top_level_traversable());
        if (!top_level_traversable)
            return;
        auto top_document = top_level_traversable->active_document();

        // 7. If topDocument's autofocus processed flag is false, then remove the element from topDocument's autofocus
        //    candidates, and append the element to topDocument's autofocus candidates.
        DOM::RustFFI::rust_html_add_autofocus_candidate(top_document.ptr(), &element);
    }
}

}

// Called by Rust/src/svg/svg_element.rs.
void Web::DOM::RustFFI::web_svg_element_nonce_attribute_changed(Node* element, size_t value)
{
    HTML::HTMLOrSVGOrMathMLElement::attribute_changed(as<Element>(*element), HTML::AttributeNames::nonce, value ? Utf16String::from_raw(value) : Optional<Utf16String> {}, {});
}

void Web::DOM::RustFFI::web_svg_element_html_or_svg_insertion_steps(Node* element)
{
    HTML::HTMLOrSVGOrMathMLElement::inserted(as<Element>(*element));
}

void Web::DOM::RustFFI::web_svg_element_html_or_svg_cloning_steps(Node* node, Node* copy)
{
    HTML::HTMLOrSVGOrMathMLElement::cloned(as<Element>(*node), as<Element>(*copy));
}
