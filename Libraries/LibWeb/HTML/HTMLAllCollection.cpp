/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/HTMLAllCollection.h>

namespace Web::HTML {

// NB: libweb_rust runs the algorithms of the collection, see Rust/src/html/all_collection.rs.

GC_DEFINE_ALLOCATOR(HTMLAllCollection);

GC::Ref<HTMLAllCollection> HTMLAllCollection::create(DOM::ParentNode& root)
{
    return GC::Heap::the().allocate<HTMLAllCollection>(root);
}

HTMLAllCollection::HTMLAllCollection(DOM::ParentNode& root)
    : m_root(root)
{
    // NB: The Rust bindings of HTMLAllCollection find the root at this offset into the cell.
    static_assert(offsetof(HTMLAllCollection, m_root) == DOM::RustFFI::HTML_ALL_COLLECTION_ROOT_OFFSET);
}

HTMLAllCollection::~HTMLAllCollection() = default;

void HTMLAllCollection::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_root);
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-nameditem
Variant<GC::Ref<DOM::HTMLCollection>, GC::Ref<DOM::Element>, Empty> HTMLAllCollection::named_item(Utf16View name) const
{
    // The namedItem(name) method steps are to return the result of getting the "all"-named element(s) from this given name.
    bool many = false;
    auto const* element = name.has_latin1_storage()
        ? DOM::RustFFI::rust_html_all_collection_named(m_root.ptr(), name.latin1_span().data(), nullptr, name.length_in_code_units(), &many)
        : DOM::RustFFI::rust_html_all_collection_named(m_root.ptr(), nullptr, reinterpret_cast<u16 const*>(name.utf16_span().data()), name.length_in_code_units(), &many);
    if (element)
        return GC::Ref { static_cast<DOM::Element&>(const_cast<DOM::Node&>(*element)) };
    if (!many)
        return Empty {};
    return named_collection(name);
}

// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
Vector<Utf16FlyString> HTMLAllCollection::supported_property_names() const
{
    Vector<Utf16FlyString> names;
    DOM::RustFFI::rust_html_all_collection_supported_property_names(m_root.ptr(), &names, [](void* names, size_t name) {
        static_cast<Vector<Utf16FlyString>*>(names)->append(Utf16FlyString::from_raw(name));
    });
    return names;
}

GC::Ptr<DOM::Element> HTMLAllCollection::item(size_t index) const
{
    if (index > NumericLimits<u32>::max())
        return nullptr;
    auto const* element = DOM::RustFFI::rust_html_all_collection_indexed_element(m_root.ptr(), static_cast<u32>(index));
    return static_cast<DOM::Element*>(const_cast<DOM::Node*>(element));
}

// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-named
GC::Ref<DOM::HTMLCollection> HTMLAllCollection::named_collection(Utf16View name) const
{
    // 2. Let subCollection be an HTMLCollection object rooted at the same Document as collection, whose filter matches only elements that are either:
    // 5. Otherwise, return subCollection.
    return DOM::HTMLCollection::create(*m_root, DOM::HTMLCollection::Scope::Descendants, GC::create_function(m_root->heap(), GC::captures(Utf16String::from_utf16(name)), [](Utf16String const& name, DOM::Element const& element) { return DOM::RustFFI::rust_html_all_collection_element_matches_name(&element, name.raw_identity()); }), DOM::HTMLCollection::AttributeInvalidationType::IdOrName);
}

extern "C" {

// Called by Bindings/Rust/src/html/html_all_collection.rs, where getting the "all"-named element(s) finds more than
// one element.
WEB_API DOM::HTMLCollection* web_html_all_collection_named_collection(HTMLAllCollection*, FlatPtr name);

DOM::HTMLCollection* web_html_all_collection_named_collection(HTMLAllCollection* collection, FlatPtr name)
{
    auto name_string = Utf16String::from_raw(name);
    return collection->named_collection(name_string.utf16_view()).ptr();
}
}

}
