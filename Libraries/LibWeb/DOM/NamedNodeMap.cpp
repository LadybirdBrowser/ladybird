/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Alexander Narsudinov <a.narsudinov@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/NamedNodeMap.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(NamedNodeMap);

GC::Ref<NamedNodeMap> NamedNodeMap::create(Element& element)
{
    return GC::Heap::the().allocate<NamedNodeMap>(element);
}

NamedNodeMap::NamedNodeMap(Element& element)
    : m_element(element)
{
    // NB: libweb_rust finds the core of a map at this offset into its cell.
    static_assert(offsetof(NamedNodeMap, m_core) == RustFFI::NAMED_NODE_MAP_CORE_OFFSET);

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(NamedNodeMap, m_core) >= sizeof(Bindings::GCAllocatedWrappable));
    static_assert(sizeof(RustFFI::NamedNodeMapCore) == 16 && alignof(RustFFI::NamedNodeMapCore) == 8);
}

NamedNodeMap::~NamedNodeMap()
{
    RustFFI::rust_dom_named_node_map_core_destroy(&m_core);
}

void NamedNodeMap::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_element);
    RustFFI::rust_dom_trace_named_node_map_core(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

size_t NamedNodeMap::length() const
{
    return associated_element().attribute_list_size();
}

// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names%E2%91%A0
Vector<Utf16FlyString> NamedNodeMap::supported_property_names() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/attr.rs, and hands over the names the attribute list holds.
    Vector<size_t> raw_names;
    raw_names.resize(length());
    auto count = RustFFI::rust_dom_named_node_map_supported_property_names(&associated_element(), raw_names.data());
    Vector<Utf16FlyString> names;
    names.ensure_capacity(count);
    for (size_t index = 0; index < count; ++index)
        names.unchecked_append(Utf16FlyString::from_raw(raw_names[index]));
    return names;
}

// AD-HOC: DOM lists only lowercase property names for HTML elements in HTML documents, but sites also read
// attributes by mixed-case names. Apply the same lookup as getNamedItem() when looking up a single property.
bool NamedNodeMap::is_supported_property_name(Utf16FlyString const& name) const
{
    return associated_element().find_attribute_index(name).has_value();
}

static Attr* as_attr(Node const* node)
{
    return static_cast<Attr*>(const_cast<Node*>(node));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-item
GC::Ptr<Attr> NamedNodeMap::item(u32 index) const
{
    // NB: libweb_rust runs the method steps, see Rust/src/dom/attr.rs, as for the other methods below.
    return as_attr(RustFFI::rust_dom_named_node_map_item(&associated_element(), index));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-getnameditem
GC::Ptr<Attr> NamedNodeMap::get_named_item(Utf16FlyString const& qualified_name) const
{
    // The getNamedItem(qualifiedName) method steps are to return the result of getting an attribute given qualifiedName
    // and element.
    return as_attr(RustFFI::rust_dom_named_node_map_attribute_node_by_name(&associated_element(), qualified_name.raw_identity(), RustFFI::GetOrRemove::Get));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-getnameditemns
GC::Ptr<Attr> NamedNodeMap::get_named_item_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& local_name) const
{
    // The getNamedItemNS(namespace, localName) method steps are to return the result of getting an attribute given
    // namespace, localName, and element.
    return as_attr(RustFFI::rust_dom_named_node_map_attribute_node_by_namespace_and_local_name(&associated_element(), namespace_.has_value() ? namespace_->raw_identity() : 0, local_name.raw_identity(), RustFFI::GetOrRemove::Get));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-setnameditem
// https://dom.spec.whatwg.org/#dom-namednodemap-setnameditemns
WebIDL::ExceptionOr<GC::Ptr<Attr>> NamedNodeMap::set_named_item(Attr& attribute)
{
    // The setNamedItem(attr) and setNamedItemNS(attr) method steps are to return the result of setting an attribute
    // given attr and element.
    RustFFI::HookException exception {};
    GC::Ptr<Node> old_attribute;
    switch (RustFFI::rust_dom_set_an_attribute(&associated_element(), &attribute, &exception, &old_attribute)) {
    case RustFFI::SetAnAttributeResult::Done:
        return static_cast<Attr*>(old_attribute.ptr());
    case RustFFI::SetAnAttributeResult::InUseAttribute:
        return WebIDL::InUseAttributeError::create("Attribute must not already be in use"_utf16);
    case RustFFI::SetAnAttributeResult::Thrown:
        return take_hook_exception(exception);
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#dom-namednodemap-removenameditem
WebIDL::ExceptionOr<GC::Ref<Attr>> NamedNodeMap::remove_named_item(Utf16FlyString const& qualified_name)
{
    // 1. Let attr be the result of removing an attribute given qualifiedName and element.
    auto* attribute = as_attr(RustFFI::rust_dom_named_node_map_attribute_node_by_name(&associated_element(), qualified_name.raw_identity(), RustFFI::GetOrRemove::Remove));

    // 2. If attr is null, then throw a "NotFoundError" DOMException.
    if (!attribute)
        return WebIDL::NotFoundError::create(Utf16String::formatted("Attribute with name '{}' not found", qualified_name));

    // 3. Return attr.
    return GC::Ref { *attribute };
}

// https://dom.spec.whatwg.org/#dom-namednodemap-removenameditemns
WebIDL::ExceptionOr<GC::Ref<Attr>> NamedNodeMap::remove_named_item_ns(Optional<Utf16FlyString> const& namespace_, Utf16FlyString const& local_name)
{
    // 1. Let attr be the result of removing an attribute given namespace, localName, and element.
    auto* attribute = as_attr(RustFFI::rust_dom_named_node_map_attribute_node_by_namespace_and_local_name(&associated_element(), namespace_.has_value() ? namespace_->raw_identity() : 0, local_name.raw_identity(), RustFFI::GetOrRemove::Remove));

    // 2. If attr is null, then throw a "NotFoundError" DOMException.
    if (!attribute)
        return WebIDL::NotFoundError::create(Utf16String::formatted("Attribute with namespace '{}' and local name '{}' not found", namespace_, local_name));

    // 3. Return attr.
    return GC::Ref { *attribute };
}

void NamedNodeMap::move_attribute_nodes_to_document(Badge<Element>, Document& document)
{
    for (auto const& attribute : attribute_nodes())
        attribute->set_document(Badge<NamedNodeMap> {}, document);
}

// https://dom.spec.whatwg.org/#dom-element-removeattributenode
WebIDL::ExceptionOr<GC::Ref<Attr>> NamedNodeMap::remove_attribute_node(GC::Ref<Attr> attr)
{
    // 1. If this’s attribute list does not contain attr, then throw a "NotFoundError" DOMException.
    if (attr->owner_element() != &associated_element())
        return WebIDL::NotFoundError::create("Attribute not found"_utf16);

    auto index = associated_element().find_attribute_index_ns(attr->namespace_uri(), attr->local_name());
    if (!index.has_value())
        return WebIDL::NotFoundError::create("Attribute not found"_utf16);

    // 2. Remove attr.
    associated_element().remove_attribute_at(*index);

    // 3. Return attr.
    return attr;
}

}
