/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/Namespace.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(HTMLCollection);

// NB: The Rust definition of the core asserts the same layout.
static_assert(sizeof(RustFFI::CollectionCore) == 56 && alignof(RustFFI::CollectionCore) == 8);
static_assert(offsetof(RustFFI::CollectionCore, stamp) == 32);
static_assert(offsetof(RustFFI::CollectionCore, filter) == 40);
static_assert(offsetof(RustFFI::CollectionCore, list) == 48);
static_assert(sizeof(RustFFI::CollectionNames) == 24 && alignof(RustFFI::CollectionNames) == 8);
static_assert(offsetof(RustFFI::CollectionNames, class_names) == 16);

extern "C" {
// Called by Bindings/Rust/src/dom/html_collection.rs.
WEB_API Node const* web_dom_html_collection_named_item(HTMLCollection const*, FlatPtr key);
}

Node const* web_dom_html_collection_named_item(HTMLCollection const* collection, FlatPtr key)
{
    return collection->named_item(Utf16String::from_raw(key));
}

GC::Ref<HTMLCollection> HTMLCollection::create(ParentNode& root, Scope scope, Filter filter)
{
    return GC::Heap::the().allocate<HTMLCollection>(root, scope, move(filter));
}

HTMLCollection::HTMLCollection(ParentNode& root, Scope scope, Filter filter)
    : GC::WeakContainer(heap())
    , m_names {
        .name = move(filter.name),
        .other_name = move(filter.other_name),
        .class_names = move(filter.class_names),
    }
{
    // NB: libweb_rust finds the core and the names of a collection at these offsets into the collection's cell.
    static_assert(offsetof(HTMLCollection, m_core) == RustFFI::COLLECTION_CORE_OFFSET);

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(HTMLCollection, m_core) >= sizeof(Bindings::GCAllocatedWrappable));
    static_assert(offsetof(HTMLCollection, m_names) == RustFFI::COLLECTION_NAMES_OFFSET);

    RustFFI::rust_dom_collection_construct_core(&m_core, &root, static_cast<RustFFI::CollectionScope>(to_underlying(scope)), filter.filter, filter.in_quirks_mode ? RustFFI::COLLECTION_IN_QUIRKS_MODE : 0);
}

HTMLCollection::~HTMLCollection()
{
    RustFFI::rust_dom_collection_forget_nodes(this);
}

void HTMLCollection::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    RustFFI::rust_dom_trace_collection_core(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

HTMLCollection::RareData& HTMLCollection::ensure_rare_data() const
{
    if (!m_rare_data)
        m_rare_data = make<RareData>();
    return *m_rare_data;
}

GC::Cell const& HTMLCollection::owner_cell(Badge<GC::Heap>) const
{
    return *this;
}

// NB: The collection holds the elements it found weakly. While the versions they were found at are current, they are
//     all in the tree below the root, which it keeps alive, so one that died means the collection has to find them
//     again anyway.
void HTMLCollection::remove_dead_cells(Badge<GC::Heap>)
{
    auto is_dead = [&](Node const* node) { return node && (!heap().is_live_cell(node) || !node->is_marked()); };
    bool found_dead_node = is_dead(m_core.cursor.ptr());
    for (u32 index = 0; m_core.list && !found_dead_node && index < m_core.length; ++index)
        found_dead_node = is_dead(m_core.list[index].ptr());
    if (found_dead_node)
        RustFFI::rust_dom_collection_forget_nodes(this);
    if (m_rare_data && m_rare_data->name_to_element_mappings.has_value()) {
        m_rare_data->name_to_element_mappings->map.remove_all_matching([](Utf16FlyString const&, GC::Weak<Element> const& element) {
            return !element;
        });
    }
}

GC::Ref<ParentNode> HTMLCollection::root()
{
    return as<ParentNode>(*m_core.root);
}

GC::Ref<ParentNode const> HTMLCollection::root() const
{
    return as<ParentNode>(*m_core.root);
}

bool HTMLCollection::cache_is_valid() const
{
    return RustFFI::rust_dom_collection_has_valid_cache(this);
}

void HTMLCollection::update_name_to_element_mappings_if_needed() const
{
    auto length = this->length();
    auto id_or_name_version = root()->document().collection_attribute_version(RustFFI::CollectionAttributeType::IdOrName);
    auto& rare_data = ensure_rare_data();
    if (rare_data.name_to_element_mappings.has_value()
        && rare_data.name_to_element_mappings->tree_version == m_core.tree_version
        && rare_data.name_to_element_mappings->attribute_version == m_core.attribute_version
        && rare_data.name_to_element_mappings->id_or_name_version == id_or_name_version) {
        return;
    }
    rare_data.name_to_element_mappings = NameToElementMappings {};
    auto& mappings = rare_data.name_to_element_mappings->map;
    for (size_t index = 0; index < length; ++index) {
        auto& element = *item(index);

        // 1. If element has an ID which is not in result, append element’s ID to result.
        if (auto const& id = element.id(); id.has_value()) {
            if (!id.value().is_empty() && !mappings.contains(id.value()))
                mappings.set(id.value(), element);
        }

        // 2. If element is in the HTML namespace and has a name attribute whose value is neither the empty string nor is in result, append element’s name attribute value to result.
        if (element.namespace_uri() == Namespace::HTML && element.name().has_value()) {
            auto element_name = element.name().value();
            if (!element_name.is_empty() && !mappings.contains(element_name))
                mappings.set(move(element_name), element);
        }
    }
    rare_data.name_to_element_mappings->tree_version = m_core.tree_version;
    rare_data.name_to_element_mappings->attribute_version = m_core.attribute_version;
    rare_data.name_to_element_mappings->id_or_name_version = id_or_name_version;
}

GC::RootVector<GC::Ref<Element>> HTMLCollection::collect_matching_elements() const
{
    GC::RootVector<GC::Ref<Element>> elements;
    auto length = this->length();
    elements.ensure_capacity(length);
    for (size_t index = 0; index < length; ++index)
        elements.unchecked_append(*item(index));
    return elements;
}

// https://dom.spec.whatwg.org/#dom-htmlcollection-length
size_t HTMLCollection::length() const
{
    // The length getter steps are to return the number of nodes represented by the collection.
    return RustFFI::rust_dom_collection_length(this);
}

// https://dom.spec.whatwg.org/#dom-htmlcollection-item
Element* HTMLCollection::item(size_t index) const
{
    // The item(index) method steps are to return the indexth element in the collection. If there is no indexth element in the collection, then the method must return null.
    if (index >= RustFFI::COLLECTION_LENGTH_UNKNOWN)
        return nullptr;
    return static_cast<Element*>(const_cast<Node*>(RustFFI::rust_dom_collection_item(this, index)));
}

// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
Element* HTMLCollection::named_item(Utf16View key) const
{
    // 1. If key is the empty string, return null.
    if (key.is_empty())
        return nullptr;

    update_name_to_element_mappings_if_needed();
    if (auto it = m_rare_data->name_to_element_mappings->map.get(key); it.has_value())
        return it.value().ptr().ptr();
    return nullptr;
}

// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
bool HTMLCollection::is_supported_property_name(Utf16FlyString const& name) const
{
    update_name_to_element_mappings_if_needed();
    return m_rare_data->name_to_element_mappings->map.contains(name);
}

// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
Vector<Utf16FlyString> HTMLCollection::supported_property_names() const
{
    // 1. Let result be an empty list.
    Vector<Utf16FlyString> result;

    // 2. For each element represented by the collection, in tree order:
    update_name_to_element_mappings_if_needed();
    for (auto const& it : m_rare_data->name_to_element_mappings->map) {
        result.append(it.key);
    }

    // 3. Return result.
    return result;
}

}
