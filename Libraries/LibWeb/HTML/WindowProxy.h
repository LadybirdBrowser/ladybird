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
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

struct JSObject;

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

    virtual ~WindowProxy() override = default;

    GC::Ptr<Window> window() const { return m_window; }
    void set_window(GC::Ref<Window>);
    GC::Ptr<RemoteWindow> remote_window() const { return m_remote_window; }
    void set_window(GC::Ref<RemoteWindow>);
    // The [[Window]] is a provisional navigable's, standing in until the document it populates activates. Scripts
    // keep reaching the document the remote navigable displays through the proxy until then.
    void set_remote_window_over_provisional_window(GC::Ref<RemoteWindow>);

    GC::Ptr<BrowsingContext> associated_browsing_context() const;
    GC::Ptr<Navigable> navigable() const;

    // NB: The exotic object, which only the Rust bindings read and write.
    GC::Ptr<GC::Cell> object() const { return m_object; }
    void set_object(GC::Ref<GC::Cell> object) { m_object = object; }

private:
    WindowProxy() = default;

    void did_change_window();

    virtual void visit_edges(GC::Cell::Visitor&) override;

    GC::Ptr<GC::Cell> m_object;

    // [[Window]], https://html.spec.whatwg.org/multipage/window-object.html#concept-windowproxy-window
    // A Window of this process, or the RemoteWindow standing for one hosted by another.
    GC::Ptr<Window> m_window;
    GC::Ptr<RemoteWindow> m_remote_window;
};

// The WindowProxy whose exotic object the object is, or null for any other object, for the generated C++ bindings.
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/window_proxy.rs.
extern "C" WindowProxy* web_html_window_proxy_of_object(JSObject*);

}
