/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>

class QString;
struct wl_display;
struct wl_event_queue;
struct wl_interface;
struct wl_registry;

namespace Ladybird {

// The registry and the objects bound from it use their own event queue. Events on Qt's surfaces still go to Qt.
class WaylandRegistry {
    AK_MAKE_NONCOPYABLE(WaylandRegistry);
    AK_MAKE_NONMOVABLE(WaylandRegistry);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Off Wayland, there is no registry.
    static OwnPtr<WaylandRegistry> create();

    enum class BindOutputs {
        No,
        Yes,
    };
    WaylandRegistry(wl_display*, BindOutputs);
    ~WaylandRegistry();

    // Null if the compositor lacks the global, or has only an older version of it.
    template<typename T>
    T* bind(wl_interface const& interface, u32 version) { return static_cast<T*>(bind_proxy(interface, version)); }

    Optional<int> output_scale(QString const& screen_name);

    // Waits until the compositor has sent every event for our queue that it sends in response to what we asked so far.
    void roundtrip();

    // An object that outlives the registry has to be dispatched by Qt, on the main thread.
    static void move_to_qt_queue(void* proxy);

private:
    struct Output;
    void bind_output(u32 name, u32 version);
    void remove_output(u32 name);

    void* bind_proxy(wl_interface const&, u32 version);

    struct Global {
        u32 name { 0 };
        ByteString interface;
        u32 version { 0 };
    };

    wl_display* m_display { nullptr };
    wl_event_queue* m_queue { nullptr };
    wl_display* m_display_on_queue { nullptr };
    wl_registry* m_registry { nullptr };
    Vector<Global> m_globals;
    Vector<NonnullOwnPtr<Output>> m_outputs;
};

}
