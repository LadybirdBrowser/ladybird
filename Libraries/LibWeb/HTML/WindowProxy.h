/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// 7.2.3 The WindowProxy exotic object, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object
// The exotic object is a host object whose internal methods are those of a WindowProxy, which the Rust bindings create
// and define in Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs. This cell is its companion: it holds the
// internal slots, and the object and the cell keep each other alive.
class WEB_API WindowProxy final : public GC::Cell {
    GC_CELL(WindowProxy, GC::Cell);
    GC_DECLARE_ALLOCATOR(WindowProxy);

public:
    // Scripts see the exotic object, never this cell.
    using JSValueConversionIsForbidden = void;

    // A WindowProxy whose exotic object the Rust bindings create in the realm that first hands it to script.
    static GC::Ref<WindowProxy> create();
    // A WindowProxy of a Window of another process, whose exotic object belongs to no realm.
    static GC::Ref<WindowProxy> create(GC::Ref<RemoteWindow>);

    virtual ~WindowProxy() override;

    GC::Ptr<Window> window() const { return m_core.window; }
    void set_window(GC::Ref<Window>);
    GC::Ptr<RemoteWindow> remote_window() const { return m_core.remote_window; }
    void set_window(GC::Ref<RemoteWindow>);
    // The [[Window]] is a provisional navigable's, standing in until the document it populates activates. Scripts
    // keep reaching the document the remote navigable displays through the proxy until then.
    void set_remote_window_over_provisional_window(GC::Ref<RemoteWindow>);

    GC::Ptr<BrowsingContext> associated_browsing_context() const;
    GC::Ptr<Navigable> navigable() const;

    // NB: The wrapper world is not the main one.
    GC::Ref<WindowProxy> window_proxy_for(GC::ForeignCell& wrapper_world);

private:
    WindowProxy();

    virtual void finalize() override;
    virtual void visit_edges(GC::Cell::Visitor&) override;

    DOM::RustFFI::WindowProxyCore m_core {};
};

}
