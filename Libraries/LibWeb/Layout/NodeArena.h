/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWebCommon/PixelUnits.h>

namespace Web::Layout {

class Node;

// A document's layout node arena, in the render state the document's style engine created, which the host reaches
// only through the document's host. It is kept alive by the layout shells and paint objects that reach the arena.
class WEB_API NodeArena : public RefCounted<NodeArena> {
    AK_MAKE_NONCOPYABLE(NodeArena);
    AK_MAKE_NONMOVABLE(NodeArena);

public:
    explicit NodeArena(RenderDocument&);
    ~NodeArena();

    Node* node_if_live(Layout::BegunRead const& read, Compositing::RustFFI::NodeSlotId) const;
    RustFFI::DocumentHost* host() const { return m_render_document->host(); }
    RenderDocument const& render_document() const { return *m_render_document; }

    DOM::Document* document() const { return m_document.ptr(); }

    // The size that the content of the document asks for, for a page that is as big as its content, as the popup of an
    // extension is, if the last full layout measured it: as wide as the content's max-content width, or as its
    // positioned boxes reach at that width, and as tall as the content is at the width the page has. The layout of the
    // document has to be up to date.
    Optional<CSSPixelSize> size_of_content() const;
    void set_document(Badge<DOM::Document>, DOM::Document* document) { m_document = document; }
    void visit_edges(GC::Cell::Visitor&) const;

    // The arena reports to each DOM node whether it has a layout node, and whether that layout node has a committed
    // box, as it changes them. Only the arena writes those bits onto the node.
    void start_reporting_box_presence(Badge<DOM::Document>);
    void stop_reporting_box_presence(Badge<DOM::Document>);
    void commit_box_presence(DOM::Node&);

private:
    NonnullRefPtr<RenderDocument> m_render_document;
    GC::Ptr<DOM::Document> m_document;
};

}
