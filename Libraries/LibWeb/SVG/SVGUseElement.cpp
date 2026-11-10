/*
 * Copyright (c) 2023, Preston Taylor <95388976+PrestonLTaylor@users.noreply.github.com>
 * Copyright (c) 2024-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapHashTable.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/SVG/AttributeNames.h>
#include <LibWeb/SVG/FragmentIdentifier.h>
#include <LibWeb/SVG/SVGForeignObjectElement.h>
#include <LibWeb/SVG/SVGResourceDocument.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGSymbolElement.h>
#include <LibWeb/SVG/SVGUseElement.h>

namespace Web::SVG {

SVGUseElement::SVGUseElement(DOM::RustMadePrefix prefix)
    : SVGGraphicsElement(prefix)
{
}

void SVGUseElement::initialize_element()
{
    // NOTE: The spec says "The shadow tree is open (inspectable by script), but read-only."
    //       This doesn't actually match other browsers, and there's a spec issue to change it.
    //       Spec bug: https://github.com/w3c/svgwg/issues/875
    auto shadow_root = DOM::ShadowRoot::create(document(), *this, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);

    // The user agent must create a use-element shadow tree whose host is the ‘use’ element itself
    set_shadow_root(shadow_root);

    m_document_observer = DOM::DocumentObserver::create(document());
    m_document_observer->set_document_readiness_observer(GC::create_function(GC::Heap::the(), GC::captures(*this), [](SVGUseElement& self, HTML::DocumentReadyState readiness) {
        if (readiness != HTML::DocumentReadyState::Interactive)
            return;
        // The href processing path already populated the shadow tree for resolved references,
        // unless the referenced subtree changed while the document was still being parsed.
        if (self.instance_root() && !self.m_needs_parsing_complete_reclone)
            return;
        self.m_needs_parsing_complete_reclone = false;
        self.clone_element_tree_as_our_shadow_tree(self.referenced_element());
    }));
}

void SVGUseElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    SVGURIReferenceMixin::visit_edges(visitor);
    visitor.visit(m_document_observer);
    visitor.visit(m_resource_document);
}

void SVGUseElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    m_document_observer->retarget_for_adoption(document());

    // Adoption removed us from our tree, so nothing of ours renders, and our shadow tree is a clone made for the old
    // document; our href may resolve to something else in this one. Drop it, and leave the new clone to inserted(),
    // once we're in a document tree again. A clone made here would join the tree being adopted — so a nested use
    // element in it would then run the adopting steps as if it had come from the old document.
    discard_the_url();
}

void SVGUseElement::inserted()
{
    Base::inserted();

    // Only use elements in the document's node tree react to changes of the elements they reference, mirroring the
    // document-wide traversal this registry replaced.
    if (root().is_document())
        register_for_referenced_element_changes();

    // The insertion that connected us may have inserted our referenced element along with us, with its insertion
    // steps running before ours, i.e. before we were registered to be notified about changes to it. Adoption also
    // drops our shadow tree (see adopted_from()), we may now be in an author's shadow tree, and an external document
    // may have finished loading while we were disconnected. If our shadow tree has not been populated yet, or was
    // copied from an element our reference no longer resolves to, try resolving the reference again.
    if (!is_connected())
        return;
    if (auto instance_root = this->instance_root()) {
        if (instance_root->corresponding_element().ptr() != referenced_element().ptr())
            request_reclone();
        return;
    }

    if (!m_href.has_value()) {
        process_the_url(href_value());
        return;
    }

    if (auto to_clone = referenced_element())
        clone_element_tree_as_our_shadow_tree(to_clone);
}

void SVGUseElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);

    if (old_root.is_document())
        unregister_for_referenced_element_changes();

    // NB: The request of a disconnected use element must not delay the load event, which matters for an instance in a
    //     shadow tree that is being discarded. inserted() processes the URL again.
    if (!is_connected() && m_load_event_delayer.has_value()) {
        stop_using_resource_document();
        m_href = {};
    }
}

void SVGUseElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);

    if (!old_ancestor)
        return;

    auto was_in_document_tree = old_ancestor->root().is_document();
    auto is_in_document_tree = root().is_document();
    if (was_in_document_tree && !is_in_document_tree)
        unregister_for_referenced_element_changes();
    else if (!was_in_document_tree && is_in_document_tree)
        register_for_referenced_element_changes();

    // A move into another node tree may change the element our reference resolves to.
    if (auto instance_root = this->instance_root()) {
        if (instance_root->corresponding_element().ptr() != referenced_element().ptr())
            request_reclone();
        return;
    }

    if (auto to_clone = referenced_element())
        clone_element_tree_as_our_shadow_tree(to_clone);
}

void SVGUseElement::finalize()
{
    Base::finalize();

    // A GC'ed "use" element may never run its removal steps. So, unlink it from the document's list of use elements
    // here — to avoid destroying a still-linked list node.
    unregister_for_referenced_element_changes();
}

void SVGUseElement::register_for_referenced_element_changes()
{
    if (m_list_node.is_in_list())
        return;
    document().register_svg_use_element({}, *this);
}

void SVGUseElement::unregister_for_referenced_element_changes()
{
    if (!m_list_node.is_in_list())
        return;
    document().unregister_svg_use_element({}, *this);
}

void SVGUseElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name == SVG::AttributeNames::href || name == SVG::AttributeNames::xlink_href) {
        // AD-HOC: A disconnected use element processes the URL once it is inserted. By then, an instance is linked to
        //         its corresponding element, and cycle checks can see its enclosing instances.
        if (!is_connected()) {
            discard_the_url();
            return;
        }
        // When the ‘href’ attribute is set (or, in the absence of an ‘href’ attribute, an ‘xlink:href’ attribute), the user agent must process the URL.
        process_the_url(value);
    }

    if ((name == AttributeNames::width || name == AttributeNames::height) && !namespace_.has_value()) {
        if (auto instance_root = this->instance_root())
            override_size_of_instance_root(*instance_root, name);
    }
}

Optional<Utf16String> SVGUseElement::href_value() const
{
    if (auto href = get_attribute_ns(Optional<Utf16FlyString> {}, AttributeNames::href); href.has_value())
        return href;
    return get_attribute_ns(Namespace::XLink, AttributeNames::href);
}

DOM::Document const& SVGUseElement::document_containing_reference() const
{
    if (auto source = corresponding_element())
        return source->document();
    return document();
}

// https://www.w3.org/TR/SVG2/linking.html#processingURL
void SVGUseElement::process_the_url(Optional<Utf16String> const& href)
{
    // NB: A request for a document that is no longer referenced must neither update the shadow tree nor delay the load
    //     event.
    stop_using_resource_document();

    // In all other cases, the URL is for a resource to be used in this SVG document. The user agent
    // must parse the URL to separate out the target fragment from the rest of the URL, and compare
    // it with the document base URL. If all parts other than the target fragment are equal, this is
    // a same-document URL reference, and processing the URL must continue as indicated in Identifying
    // the target element with the current document as the referenced document.
    m_href = document_containing_reference().encoding_parse_url(href.value_or({}));
    if (m_href.has_value() && is_referenced_element_same_document()) {
        clone_element_tree_as_our_shadow_tree(referenced_element());
        return;
    }

    // If either the ‘use’ element or the referenced element is altered in a way that causes the ‘use’ element’s URL
    // reference to become unresolved again, then the entire shadow tree for that use element is discarded.
    clone_element_tree_as_our_shadow_tree(nullptr);

    if (m_href.has_value())
        fetch_the_document(*m_href);
}

bool SVGUseElement::is_referenced_element_same_document() const
{
    auto const& document = document_containing_reference();
    if (m_href->equals(document.base_url(), URL::ExcludeFragment::Yes))
        return true;

    return m_href->equals(document.url(), URL::ExcludeFragment::Yes);
}

void SVGUseElement::svg_element_changed(SVGElement& svg_element)
{
    if (m_reclone_pending)
        return;

    auto to_clone = referenced_element();
    if (!to_clone) {
        return;
    }

    // NOTE: We need to check the ancestor because attribute_changed of a child doesn't call children_changed on the parent(s)
    if (to_clone == GC::Ref { svg_element } || to_clone->is_ancestor_of(svg_element))
        request_reclone();
}

void SVGUseElement::element_instance_changed(Badge<SVGElement>)
{
    if (is_connected() && document().readiness() == HTML::DocumentReadyState::Loading) {
        m_needs_parsing_complete_reclone = true;
        return;
    }

    if (!m_reclone_pending)
        request_reclone();
}

void SVGUseElement::request_reclone()
{
    m_reclone_pending = true;
    if (!is_connected())
        return;
    document().style_computer().style_engine().note_element_awaiting_preparation_for_style_computation(*this);
    set_needs_layout_tree_update(true, DOM::SetNeedsLayoutTreeUpdateReason::SVGUseElementShadowTreeRebuild);
}

void SVGUseElement::prepare_for_style_computation()
{
    if (m_reclone_pending)
        clone_element_tree_as_our_shadow_tree(referenced_element());
}

void SVGUseElement::svg_element_changed_before_parsing_complete(SVGElement& svg_element)
{
    auto to_clone = referenced_element();
    if (!to_clone)
        return;

    // NOTE: We need to check the ancestor because attribute_changed of a child doesn't call children_changed on the parent(s)
    if (to_clone == GC::Ref { svg_element } || to_clone->is_ancestor_of(svg_element))
        m_needs_parsing_complete_reclone = true;
}

void SVGUseElement::svg_element_removed(SVGElement& svg_element)
{
    if (!m_href.has_value() || !m_href->fragment().has_value() || !is_referenced_element_same_document()) {
        return;
    }

    auto id = decode_fragment_identifier(*m_href->fragment());
    if (svg_element.get_attribute_value("id"_utf16_fly_string) == id) {
        shadow_root()->remove_all_children();
    }
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-target
GC::Ptr<DOM::Element> SVGUseElement::referenced_element() const
{
    if (!m_href.has_value())
        return nullptr;

    if (!m_href->fragment().has_value())
        return nullptr;

    if (is_referenced_element_same_document()) {
        auto id = decode_fragment_identifier(*m_href->fragment());
        // NB: A same-document reference resolves in the node tree that contains the use element, so a use element in
        //     a shadow tree references elements in that shadow tree. An element instance resolves its reference in the
        //     tree of its corresponding element, or, once unlinked from it, in the tree of the use element whose
        //     shadow tree it is in.
        DOM::Node const* node_containing_reference = corresponding_element() ? static_cast<DOM::Node const*>(corresponding_element().ptr()) : this;
        auto const* shadow_root = as_if<DOM::ShadowRoot>(node_containing_reference->root());
        while (shadow_root && shadow_root->host() && is<SVGUseElement>(*shadow_root->host()))
            shadow_root = as_if<DOM::ShadowRoot>(shadow_root->host()->root());
        if (shadow_root)
            return shadow_root->get_element_by_id(id);
        return document_containing_reference().get_element_by_id(id);
    }

    if (!m_resource_document || !m_resource_document->document())
        return nullptr;

    return m_resource_document->document()->get_element_by_id(decode_fragment_identifier(*m_href->fragment()));
}

void SVGUseElement::discard_the_url()
{
    clone_element_tree_as_our_shadow_tree(nullptr);
    stop_using_resource_document();
    m_href = {};
}

void SVGUseElement::stop_using_resource_document()
{
    if (m_resource_document && m_resource_document_callback_id.has_value())
        m_resource_document->remove_callback(*m_resource_document_callback_id);
    m_resource_document_callback_id = {};
    m_resource_document = nullptr;
    m_load_event_delayer.clear();
}

// https://svgwg.org/svg2-draft/linking.html#processingURL-fetch
void SVGUseElement::fetch_the_document(URL::URL const& url)
{
    // AD-HOC: An element in a temporary document for fragment parsing does not fetch anything, so that markup parsed
    //         into such a document, for example by the Sanitizer API, causes no network requests for elements that
    //         are never inserted anywhere. The document is fetched once the element is inserted into another document.
    if (document().is_temporary_document_for_fragment_parsing())
        return;

    // NB: The fragment only identifies the target element within the fetched document, so every reference to the same
    //     external document shares one fetch and one parsed document. The spec allows this re-use under "Processing
    //     the subresource document".
    auto document_url = url;
    document_url.set_fragment({});

    stop_using_resource_document();

    // https://svgwg.org/svg2-draft/struct.html#UseElement
    // User agents may restrict external resource documents for security reasons. In particular, this specification
    // does not allow cross-origin and data URL resource requests in ‘use’.
    if (document_url.scheme() == "data"sv)
        return;

    // For all other references, the "no-cors" state.
    // AD-HOC: Set the same-origin fallback flag, as HTML does for track elements, so that Fetch enforces the ‘use’
    //         origin restriction before sending a request and across redirects.
    auto request = HTML::create_potential_CORS_request(document_url, Fetch::Infrastructure::Request::Destination::Image, HTML::CORSSettingAttribute::NoCORS, HTML::SameOriginFallbackFlag::Yes);
    request->set_client(document().relevant_settings_object().address());

    m_load_event_delayer.emplace(document());
    m_resource_document = SVGResourceDocument::get_or_create(document(), document_url);
    m_resource_document_callback_id = m_resource_document->add_callback(GC::create_function(GC::Heap::the(), GC::captures(*this), [](SVGUseElement& self) {
        // Only a connected use element builds its shadow tree; inserted() builds it otherwise.
        if (self.is_connected())
            self.clone_element_tree_as_our_shadow_tree(self.referenced_element());
        self.m_load_event_delayer.clear();
    }));

    if (m_resource_document->needs_fetching())
        m_resource_document->fetch(request);
}

// https://svgwg.org/svg2-draft/struct.html#UseShadowTree
void SVGUseElement::clone_element_tree_as_our_shadow_tree(GC::Ptr<Element> to_clone)
{
    m_reclone_pending = false;
    shadow_root()->remove_all_children();

    // https://svgwg.org/svg2-draft/struct.html#UseStyleInheritance
    // When the referenced element is from the same document as the ‘use’ element, the same document stylesheets will
    // apply in both the original document and the shadow tree document fragment.
    shadow_root()->set_uses_document_style_sheets(to_clone && &to_clone->document() == &document());

    if (to_clone && is_valid_reference_element(*to_clone)) {
        // The ‘use’ element references another element, a copy of which is rendered in place of the ‘use’ in the document.
        // Each node in the shadow tree is an instance of a corresponding node from the referenced document subtree.
        // FIXME: If the referenced element is in an external file, then all URL references in attributes and style
        //        properties must be made absolute as described in Generating the absolute URL, before copying the value
        //        to the element instances. The shadow tree itself uses the same document base URL as the document that
        //        includes it.
        auto cloned_reference_node = clone_as_element_instance(*to_clone, nullptr);
        auto& cloned_element = as<SVGElement>(*cloned_reference_node);
        override_size_of_instance_root(cloned_element, AttributeNames::width);
        override_size_of_instance_root(cloned_element, AttributeNames::height);
        shadow_root()->append_child(cloned_reference_node).release_value_but_fixme_should_propagate_errors();
    }
}

// https://svgwg.org/svg2-draft/struct.html#UseLayout
void SVGUseElement::override_size_of_instance_root(SVGElement& instance_root, Utf16FlyString const& name) const
{
    if (!is<SVGSVGElement>(instance_root) && !is<SVGSymbolElement>(instance_root))
        return;

    // The width and height properties on the ‘use’ element override the values for the corresponding
    // properties on a referenced ‘svg’ or ‘symbol’ element when determining the used value for that property
    // on the instance root element. However, if the computed value for the property on the ‘use’ element is
    // auto, then the property is computed as normal for the element instance.
    // NB: The override follows the use element's attribute as it changes, and without one, the instance root takes
    //     the value of its corresponding element again.
    // NB: An attribute that isn't a valid value of the property leaves the property auto, as the keyword itself does.
    if (auto value = get_attribute(name); value.has_value()) {
        CSS::Parser::ParsingParams parsing_params { document(), CSS::Parser::ParsingMode::SVGPresentationAttribute };
        auto property = name == AttributeNames::width ? CSS::PropertyID::Width : CSS::PropertyID::Height;
        auto parsed_value = parse_css_value(parsing_params, *value, property);
        if (parsed_value && !(parsed_value->is_keyword() && parsed_value->to_keyword() == CSS::Keyword::Auto)) {
            instance_root.set_attribute_value(name, *value);
            return;
        }
    }
    auto corresponding_element = instance_root.corresponding_element();
    if (auto value = corresponding_element ? corresponding_element->get_attribute(name) : Optional<Utf16String> {}; value.has_value())
        instance_root.set_attribute_value(name, *value);
    else
        instance_root.remove_attribute(name);
}

static bool is_allowed_in_use_element_shadow_tree(DOM::Node const& node)
{
    if (!node.is_element())
        return true;

    // AD-HOC: The spec lets a use element copy any element. Content that is not SVG can run script when it enters the
    //         shadow tree, so it is left out, along with the foreignObject elements that hold it.
    return is<SVGElement>(node) && !is<SVGForeignObjectElement>(node);
}

// https://svgwg.org/svg2-draft/struct.html#TermCorrespondingElement
GC::Ref<DOM::Node> SVGUseElement::clone_as_element_instance(DOM::Node& original, GC::Ptr<DOM::Node> parent)
{
    auto instance = MUST(original.clone_node(&document(), false, parent));
    if (auto* original_element = as_if<SVGElement>(original))
        as<SVGElement>(*instance).set_corresponding_element({}, *original_element);

    for (auto* child = original.first_child(); child; child = child->next_sibling()) {
        if (is_allowed_in_use_element_shadow_tree(*child))
            clone_as_element_instance(*child, instance);
    }
    return instance;
}

bool SVGUseElement::is_valid_reference_element(Element const& reference_element) const
{
    // If the referenced element that results from resolving the URL is not an SVG element, then the reference is invalid and the ‘use’ element is in error.
    // AD-HOC: So is a reference to a foreignObject element, whose content is not copied.
    if (!is_allowed_in_use_element_shadow_tree(reference_element))
        return false;

    // https://svgwg.org/svg2-draft/struct.html#UseShadowTree
    // When a ‘use’ references another element which is another ‘use’ or whose content contains a ‘use’ element, then
    // the shadow DOM cloning approach described above is recursive. However, a set of references that directly or
    // indirectly reference a element to create a circular dependency is an invalid circular reference. The ‘use’
    // element or element instance whose shadow tree would create the circular reference is in error and must not be
    // rendered by the user agent.
    return !would_create_circular_reference(reference_element);
}

bool SVGUseElement::would_create_circular_reference(Element const& target) const
{
    auto visited = GC::Heap::the().allocate<GC::HeapHashTable<GC::Ref<Element const>>>();
    for (auto* shadow_root = as_if<DOM::ShadowRoot>(root()); shadow_root && shadow_root->host(); shadow_root = as_if<DOM::ShadowRoot>(shadow_root->host()->root())) {
        if (auto const* use = as_if<SVGUseElement>(*shadow_root->host())) {
            if (auto instance = use->instance_root()) {
                if (auto source = instance->corresponding_element())
                    visited->table().set(*source);
            }
        }
    }
    return would_create_circular_reference_impl(target, visited);
}

bool SVGUseElement::would_create_circular_reference_impl(
    Element const& target,
    GC::HeapHashTable<GC::Ref<Element const>>& visited) const
{
    // FIXME: I am certain there is a much more efficient way of keeping track of cycles here!
    if (visited.table().contains(target))
        return true;

    visited.table().set(target);

    bool found_circular_reference = false;
    target.for_each_in_inclusive_subtree_of_type<SVGUseElement>([&](auto& element) {
        auto referenced = element.referenced_element();
        if (!referenced)
            return TraversalDecision::Continue;

        if (would_create_circular_reference_impl(*referenced, visited)) {
            found_circular_reference = true;
            return TraversalDecision::Break;
        }

        return TraversalDecision::Continue;
    });

    visited.table().remove(target);

    return found_circular_reference;
}

// https://svgwg.org/svg2-draft/struct.html#TermInstanceRoot
GC::Ptr<SVGElement> SVGUseElement::instance_root() const
{
    return const_cast<DOM::ShadowRoot&>(*shadow_root()).first_child_of_type<SVGElement>();
}

}
