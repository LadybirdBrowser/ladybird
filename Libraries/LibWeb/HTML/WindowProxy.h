/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/Cell.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

extern WEB_API JSHostClass const window_proxy_host_class;

// 7.2.3 The WindowProxy exotic object, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object
// The exotic object is a host object whose internal methods are those of a WindowProxy. This cell is its companion: it
// holds the internal slots, and the object and the cell keep each other alive.
class WEB_API WindowProxy final : public JS::Cell {
    GC_CELL(WindowProxy, JS::Cell);
    GC_DECLARE_ALLOCATOR(WindowProxy);

public:
    // Scripts see object(), never this cell.
    using JSValueConversionIsForbidden = void;

    static GC::Ref<WindowProxy> create(JS::Realm&);

    // The WindowProxy whose exotic object this is, or null for any other object.
    static WindowProxy* from_object(JS::Object const& object)
    {
        // Every platform object is a JS::HostObject, so its host class is read here without a virtual call. Every
        // generated EventTarget and Window binding reaches this through impl_from().
        if (!object.is_platform_object())
            return nullptr;
        auto const& host_object = static_cast<JS::HostObject const&>(object);
        if (&host_object.host_class() != &window_proxy_host_class)
            return nullptr;
        return static_cast<WindowProxy*>(host_object.host_data().ptr());
    }

    virtual ~WindowProxy() override = default;

    JS::HostObject& object() const { return *m_object; }
    JS::Realm& realm() const;

    GC::Ptr<Window> window() const { return m_window; }
    void set_window(GC::Ref<Window>);
    GC::Ptr<RemoteWindow> remote_window() const { return m_remote_window; }
    void set_window(GC::Ref<RemoteWindow>);
    // The [[Window]] is a provisional navigable's, standing in until the document it populates activates. Scripts
    // keep reaching the document the remote navigable displays through the proxy until then.
    void set_remote_window_over_provisional_window(GC::Ref<RemoteWindow>);

    GC::Ptr<BrowsingContext> associated_browsing_context() const;
    GC::Ptr<Navigable> navigable() const;

    // W's wrapper in the realm of this WindowProxy, whose [[CrossOriginPropertyDescriptorMap]] holds the cross-origin
    // property descriptors that this WindowProxy hands out.
    JS::HostObject& cross_origin_window_wrapper() const;

private:
    explicit WindowProxy(GC::Ref<JS::HostObject>);

    bool is_of_main_world() const;

    virtual void visit_edges(JS::Cell::Visitor&) override;

    GC::Ref<JS::HostObject> m_object;

    // [[Window]], https://html.spec.whatwg.org/multipage/window-object.html#concept-windowproxy-window
    // A Window of this process, or the RemoteWindow standing for one hosted by another.
    GC::Ptr<Window> m_window;
    GC::Ptr<RemoteWindow> m_remote_window;

    // Keeps the per-realm Window wrapper alive while cross-origin property descriptors cached on it can be reused
    // through this WindowProxy.
    mutable GC::Ptr<JS::HostObject> m_cross_origin_window_wrapper;
};

}
