/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/OwnPtr.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

class CrossOriginPropertyDescriptorMap;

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

    GC::Ptr<Window> window() const { return m_window; }
    void set_window(GC::Ref<Window>);
    GC::Ptr<RemoteWindow> remote_window() const { return m_remote_window; }
    void set_window(GC::Ref<RemoteWindow>);
    // The [[Window]] is a provisional navigable's, standing in until the document it populates activates. Scripts
    // keep reaching the document the remote navigable displays through the proxy until then.
    void set_remote_window_over_provisional_window(GC::Ref<RemoteWindow>);

    GC::Ptr<BrowsingContext> associated_browsing_context() const;
    GC::Ptr<Navigable> navigable() const;

    // NB: Script of each wrapper world sees a WindowProxy of its own for a browsing context, whose exotic object is in
    //     the realm that its [[Window]] has in that world. The WindowProxy of the main world keeps those of the other
    //     worlds, which follow its [[Window]], whether that is a Window of this process or one of another.
    WindowProxy& window_proxy_for(Bindings::WrapperWorld&);
    WindowProxy& main_world_window_proxy() { return m_main_world_window_proxy ? *m_main_world_window_proxy : *this; }

    // NB: The [[CrossOriginPropertyDescriptorMap]] of the exotic object while its [[Window]] is of another process,
    //     which has no Window object here to hold it. It is the map of this WindowProxy's world and [[Window]] only.
    CrossOriginPropertyDescriptorMap& remote_cross_origin_property_descriptor_map();

    // NB: The exotic object, which only the Rust bindings read and write.
    GC::Ptr<GC::Cell> object() const { return m_object; }
    void set_object(GC::Ref<GC::Cell> object) { m_object = object; }

private:
    WindowProxy() = default;

    void did_change_window();
    template<typename Callback>
    void for_each_other_world_window_proxy(Callback);

    virtual void visit_edges(GC::Cell::Visitor&) override;

    GC::Ptr<GC::Cell> m_object;

    // [[Window]], https://html.spec.whatwg.org/multipage/window-object.html#concept-windowproxy-window
    // A Window of this process, or the RemoteWindow standing for one hosted by another.
    GC::Ptr<Window> m_window;
    GC::Ptr<RemoteWindow> m_remote_window;

    // For the WindowProxy of another world, that of the main world, which keeps it.
    GC::Ptr<WindowProxy> m_main_world_window_proxy;
    // For the WindowProxy of the main world, those of the other worlds. One may be collected and created again once
    // script of its world holds it no longer.
    // NB: Behind a pointer, as the cache needs this class to be complete.
    OwnPtr<Bindings::WrapperWorldWeakValueCache<WindowProxy>> m_other_world_window_proxies;

    GC::Ptr<CrossOriginPropertyDescriptorMap> m_remote_cross_origin_property_descriptor_map;
};

}
