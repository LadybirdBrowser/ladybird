/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

class HTMLAllCollection : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(HTMLAllCollection, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(HTMLAllCollection);

public:
    [[nodiscard]] static GC::Ref<HTMLAllCollection> create(DOM::ParentNode& root);

    virtual ~HTMLAllCollection() override;

    size_t length() const;
    GC::Ptr<DOM::Element> item(size_t index) const;
    Variant<GC::Ref<DOM::HTMLCollection>, GC::Ref<DOM::Element>, Empty> item(Optional<Utf16String> const& name_or_index) const;
    Variant<GC::Ref<DOM::HTMLCollection>, GC::Ref<DOM::Element>, Empty> named_item(Utf16View name) const;

    virtual Vector<Utf16FlyString> supported_property_names() const override;

protected:
    explicit HTMLAllCollection(DOM::ParentNode& root);

private:
    enum class AllowIndex : bool {
        No,
        Yes,
    };
    Variant<GC::Ref<DOM::HTMLCollection>, GC::Ref<DOM::Element>, Empty> get_the_all_indexed_or_named_elements(Utf16View name_or_index, AllowIndex) const;

    virtual void visit_edges(GC::Cell::Visitor&) override;

    GC::Ref<DOM::ParentNode> m_root;
};

}
