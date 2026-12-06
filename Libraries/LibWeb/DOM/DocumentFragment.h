/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

// NB: libweb_rust defines, allocates and destroys every DocumentFragment that is no shadow root, see
//     Rust/src/dom/node_objects.rs.
class WEB_API DocumentFragment
    : public ParentNode {
    WEB_WRAPPABLE(DocumentFragment, ParentNode);

public:
    [[nodiscard]] static GC::Ref<DocumentFragment> create(Document&);

    virtual Utf16FlyString node_name() const override { return "#document-fragment"_utf16_fly_string; }

    Element* host() { return m_document_fragment_core.host.ptr(); }
    Element const* host() const { return m_document_fragment_core.host.ptr(); }

    void set_host(Element*);

    // The version counters of the tree the fragment heads, see Node::dom_tree_version().
    RustFFI::TreeVersions const& tree_versions() const { return m_tree_versions; }

protected:
    explicit DocumentFragment(VtableProbe);
    explicit DocumentFragment(RustMadePrefix);
    virtual ~DocumentFragment() override = default;

    // NB: In unions, so that DocumentFragment(RustMadePrefix) can leave them as libweb_rust made them.
    // The counters behind Node::dom_tree_version() and Node::character_data_version(), for the tree rooted here, whose
    // layout libweb_rust defines (see Rust/src/dom/tree_version.rs), which reads and moves them in place.
    union {
        RustFFI::TreeVersions m_tree_versions;
    };
    union {
        RustFFI::DocumentFragmentCore m_document_fragment_core;
    };

private:
    friend struct RustNodeObjectHooks;
};

}
