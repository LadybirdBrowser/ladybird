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

    GC::Ptr<DOM::Element> item(size_t index) const;
    Variant<GC::Ref<DOM::HTMLCollection>, GC::Ref<DOM::Element>, Empty> named_item(Utf16View name) const;

    // The HTMLCollection of the elements whose name or ID is the name, which getting the "all"-named element(s)
    // returns where there is more than one.
    GC::Ref<DOM::HTMLCollection> named_collection(Utf16View name) const;

    virtual Vector<Utf16FlyString> supported_property_names() const override;

protected:
    explicit HTMLAllCollection(DOM::ParentNode& root);

private:
    virtual void visit_edges(GC::Cell::Visitor&) override;

    GC::Ref<DOM::ParentNode> m_root;
};

}
