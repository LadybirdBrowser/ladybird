/*
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementRareData.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLOrSVGOrMathMLElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/MathML/MathMLElement.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWebCommon/ContentSecurityPolicy/PolicyList.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>

namespace Web::HTML {

template<typename ElementBase>
GC::Ptr<DOMStringMap>& HTMLOrSVGOrMathMLElement<ElementBase>::dataset_storage()
{
    return static_cast<ElementBase*>(this)->ensure_element_rare_data().dataset;
}

template<typename ElementBase>
Utf16String* HTMLOrSVGOrMathMLElement<ElementBase>::cryptographic_nonce_storage()
{
    auto* rare_data = static_cast<ElementBase*>(this)->element_rare_data();
    return rare_data ? &rare_data->cryptographic_nonce : nullptr;
}

template<typename ElementBase>
Utf16String const* HTMLOrSVGOrMathMLElement<ElementBase>::cryptographic_nonce_storage() const
{
    auto const* rare_data = static_cast<ElementBase const*>(this)->element_rare_data();
    return rare_data ? &rare_data->cryptographic_nonce : nullptr;
}

template<typename ElementBase>
Utf16String& HTMLOrSVGOrMathMLElement<ElementBase>::ensure_cryptographic_nonce_storage()
{
    return static_cast<ElementBase*>(this)->ensure_element_rare_data().cryptographic_nonce;
}

// https://html.spec.whatwg.org/multipage/dom.html#dom-dataset-dev
template<typename ElementBase>
GC::Ref<DOMStringMap> HTMLOrSVGOrMathMLElement<ElementBase>::dataset()
{
    auto& dataset = dataset_storage();
    if (!dataset)
        dataset = DOMStringMap::create(*static_cast<ElementBase*>(this));
    return *dataset;
}

template<typename ElementBase>
Utf16String const& HTMLOrSVGOrMathMLElement<ElementBase>::nonce() const
{
    static NeverDestroyed<Utf16String> empty_nonce;
    auto const* nonce = cryptographic_nonce_storage();
    return nonce ? *nonce : *empty_nonce;
}

template<typename ElementBase>
void HTMLOrSVGOrMathMLElement<ElementBase>::set_nonce(Utf16View nonce)
{
    if (nonce.is_empty()) {
        if (auto* storage = cryptographic_nonce_storage())
            *storage = {};
        return;
    }
    ensure_cryptographic_nonce_storage() = Utf16String::from_utf16(nonce);
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-focus
static DOM::RustFFI::ScrollIntoViewOnFocus scroll_into_view_on_focus(FocusOptions const& options)
{
    return options.prevent_scroll ? DOM::RustFFI::ScrollIntoViewOnFocus::No : DOM::RustFFI::ScrollIntoViewOnFocus::Yes;
}

static DOM::RustFFI::RequestedFocusVisibility requested_focus_visibility(FocusOptions const& options)
{
    if (!options.focus_visible.has_value())
        return DOM::RustFFI::RequestedFocusVisibility::Unspecified;
    return *options.focus_visible ? DOM::RustFFI::RequestedFocusVisibility::Visible : DOM::RustFFI::RequestedFocusVisibility::NotVisible;
}

template<typename ElementBase>
void HTMLOrSVGOrMathMLElement<ElementBase>::focus(FocusOptions const& options)
{
    auto& element = *static_cast<ElementBase*>(this);

    // 1. If the allow focus steps given this's node document return false, then return.
    if (!element.document().allow_focus())
        return;

    // AD-HOC: Focusing a label that is not itself focusable focuses its labeled control instead, whether or not the
    //         label is inert, matching other engines.
    if constexpr (IsSame<ElementBase, HTMLElement>) {
        if (element.local_name() == TagNames::label && !DOM::RustFFI::rust_html_is_focusable_area(&element)) {
            if (auto* control = const_cast<DOM::Node*>(DOM::RustFFI::rust_html_label_control(&element)); control && control != &element) {
                // NB: The focusing steps run for the control directly rather than through its focus(), so labels that
                //     label each other can't forward focus in a cycle.
                DOM::RustFFI::rust_html_run_focusing_steps(control, nullptr, DOM::RustFFI::FocusTrigger::Script, scroll_into_view_on_focus(options), requested_focus_visibility(options));
            }
            return;
        }
    }

    // OPTIMIZATION: Checking whether an element is focusable may update its style. WebKit and Blink
    // also return before that check when focus() is called on the already-focused element.
    if (auto navigable = element.document().navigable()) {
        if (navigable->top_level_traversable()->currently_focused_area() == GC::Ptr<DOM::Node> { element }) {
            // NB: Step 3 still applies to an element that already has focus, since it doesn't depend on the focusing
            //     steps having moved focus.
            if (options.focus_visible.has_value())
                element.document().request_focus_visibility_for_focused_element(*options.focus_visible);
            return;
        }
    }

    // 2. Run the focusing steps for this.
    // 4. If options["preventScroll"] is false, then scroll a target into view given this, "auto", "center", and
    //    "center".
    // NB: The scroll into view of step 4 is performed by the focus update steps, which scroll the newly focused
    //     element into  view for every way of focusing it.
    // 3. If options["focusVisible"] is true, or does not exist but in an implementation-defined way the user agent
    //    determines it would be best to do so, then indicate focus.
    // NB: The focusing steps record the option, and Element::should_indicate_focus() answers with it while the element
    //     stays focused.
    DOM::RustFFI::rust_html_run_focusing_steps(&element, nullptr, DOM::RustFFI::FocusTrigger::Script, scroll_into_view_on_focus(options), requested_focus_visibility(options));
}

// https://html.spec.whatwg.org/multipage/interaction.html#dom-blur
template<typename ElementBase>
void HTMLOrSVGOrMathMLElement<ElementBase>::blur()
{
    // 1. The user agent should run the unfocusing steps given this.
    //    User agents may instead selectively or uniformly do nothing, for usability reasons.
    DOM::RustFFI::rust_html_run_unfocusing_steps(static_cast<ElementBase*>(this));
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
template<typename ElementBase>
void HTMLOrSVGOrMathMLElement<ElementBase>::attribute_changed(Utf16FlyString const& local_name, Optional<Utf16String> const&, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    // 1. If element does not include HTMLOrSVGOrMathMLElement, then return.
    // 2. If localName is not nonce or namespace is not null, then return.
    if (local_name != HTML::AttributeNames::nonce || namespace_.has_value())
        return;

    // 3. If value is null, then set element's [[CryptographicNonce]] to the empty string.
    if (!value.has_value()) {
        set_nonce({});
    }

    // 4. Otherwise, set element's [[CryptographicNonce]] to value.
    else {
        set_nonce(*value);
    }
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
template<typename ElementBase>
WebIDL::ExceptionOr<void> HTMLOrSVGOrMathMLElement<ElementBase>::cloned(DOM::Node& copy, bool) const
{
    // The cloning steps for elements that include HTMLOrSVGOrMathMLElement given node, copy, and subtree
    // are to set copy's [[CryptographicNonce]] to node's [[CryptographicNonce]].
    static_cast<ElementBase&>(copy).set_nonce(nonce());
    return {};
}

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#dom-noncedelement-nonce
template<typename ElementBase>
void HTMLOrSVGOrMathMLElement<ElementBase>::inserted()
{
    // NB: libweb_rust leaves out the call for an HTML element with neither a nonce nor an autofocus attribute, among
    //     others, see connecting_element_insertion_steps_do_nothing() in Rust/src/dom/steps.rs.

    // Whenever an element including HTMLOrSVGOrMathMLElement becomes browsing-context connected, the user
    // agent must execute the following steps on the element:
    DOM::Element& element = *static_cast<ElementBase*>(this);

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
        auto nonce = this->nonce();

        // 2.2. Set an attribute value for element using "nonce" and the empty string.
        element.set_attribute_value(HTML::AttributeNames::nonce, Utf16String {});

        // 2.3. Set element's [[CryptographicNonce]] to nonce.
        set_nonce(nonce);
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
        if (!top_document->autofocus_processed_flag()) {
            auto& candidates = top_document->autofocus_candidates();
            candidates.remove_first_matching([&element](auto const& other) { return other.ptr() == &element; });
            candidates.append(GC::Ref { element });
        }
    }
}

template class HTMLOrSVGOrMathMLElement<HTMLElement>;
template class HTMLOrSVGOrMathMLElement<MathML::MathMLElement>;
template class HTMLOrSVGOrMathMLElement<SVG::SVGElement>;

}
