/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <UI/Qt/WaylandRegistry.h>
#include <UI/Qt/WaylandWindow.h>

#include <QGuiApplication>

#include <string.h>
#include <wayland-client.h>

namespace Ladybird {

struct WaylandRegistry::Output {
    AK_ALLOC_WITH_KMALLOC;

    Output(u32 name, wl_output* output)
        : global_name(name)
        , proxy(output)
        , done(wl_output_get_version(output) < WL_OUTPUT_DONE_SINCE_VERSION)
    {
    }

    ~Output()
    {
        if (wl_output_get_version(proxy) >= WL_OUTPUT_RELEASE_SINCE_VERSION)
            wl_output_release(proxy);
        else
            wl_output_destroy(proxy);
    }

    u32 global_name;
    wl_output* proxy;
    QString name;
    int scale { 1 };
    bool done;
};

OwnPtr<WaylandRegistry> WaylandRegistry::create()
{
    auto* application = wayland_application();
    auto* display = application ? application->display() : nullptr;
    if (!display)
        return nullptr;
    return make<WaylandRegistry>(display, BindOutputs::No);
}

WaylandRegistry::WaylandRegistry(wl_display* display, BindOutputs bind_outputs)
    : m_display(display)
    , m_queue(wl_display_create_queue(display))
    , m_display_on_queue(static_cast<wl_display*>(wl_proxy_create_wrapper(display)))
{
    wl_proxy_set_queue(reinterpret_cast<wl_proxy*>(m_display_on_queue), m_queue);
    m_registry = wl_display_get_registry(m_display_on_queue);

    static wl_registry_listener const listener {
        .global = [](void* data, wl_registry*, uint32_t name, char const* interface, uint32_t version) { static_cast<Vector<Global>*>(data)->append({ name, interface, version }); },
        .global_remove = [](void*, wl_registry*, uint32_t) { },
    };
    static wl_registry_listener const output_listener {
        .global = [](void* data, wl_registry*, u32 name, char const* interface, u32 version) {
            if (strcmp(interface, wl_output_interface.name) == 0)
                static_cast<WaylandRegistry*>(data)->bind_output(name, version); },
        .global_remove = [](void* data, wl_registry*, u32 name) { static_cast<WaylandRegistry*>(data)->remove_output(name); },
    };
    if (bind_outputs == BindOutputs::Yes)
        wl_registry_add_listener(m_registry, &output_listener, this);
    else
        wl_registry_add_listener(m_registry, &listener, &m_globals);
    roundtrip();
}

WaylandRegistry::~WaylandRegistry()
{
    m_outputs.clear();
    wl_registry_destroy(m_registry);
    wl_proxy_wrapper_destroy(m_display_on_queue);
    wl_event_queue_destroy(m_queue);
}

void* WaylandRegistry::bind_proxy(wl_interface const& interface, u32 version)
{
    for (auto const& global : m_globals) {
        if (global.interface == interface.name && global.version >= version)
            return wl_registry_bind(m_registry, global.name, &interface, version);
    }
    return nullptr;
}

void WaylandRegistry::bind_output(u32 name, u32 version)
{
    static wl_output_listener const listener {
        .geometry = [](void*, wl_output*, i32, i32, i32, i32, i32, char const*, char const*, i32) { },
        .mode = [](void*, wl_output*, u32, i32, i32, i32) { },
        .done = [](void* data, wl_output*) { static_cast<Output*>(data)->done = true; },
        .scale = [](void* data, wl_output*, i32 scale) { static_cast<Output*>(data)->scale = scale; },
        .name = [](void* data, wl_output*, char const* name) { static_cast<Output*>(data)->name = QString::fromUtf8(name); },
        .description = [](void*, wl_output*, char const*) { },
    };

    auto* proxy = static_cast<wl_output*>(wl_registry_bind(m_registry, name, &wl_output_interface, min(version, 4u)));
    if (!proxy)
        return;
    auto output = make<Output>(name, proxy);
    wl_output_add_listener(proxy, &listener, output.ptr());
    m_outputs.append(move(output));
}

void WaylandRegistry::remove_output(u32 name)
{
    auto index = m_outputs.find_first_index_if([&](auto const& output) { return output->global_name == name; });
    if (!index.has_value())
        return;

    // Qt's queue can still have surface enter and leave events naming this output. Destroying the proxy turns
    // their argument into null, which crashes Qt before 6.10.3. Wait for a sync on that queue before releasing it.
    static wl_callback_listener const listener {
        .done = [](void* data, wl_callback* callback, u32) {
            wl_callback_destroy(callback);
            delete static_cast<Output*>(data);
        },
    };
    auto* output = m_outputs.take(*index).leak_ptr();
    if (auto* callback = wl_display_sync(m_display))
        wl_callback_add_listener(callback, &listener, output);
}

Optional<int> WaylandRegistry::output_scale(QString const& screen_name)
{
    roundtrip();
    if (!all_of(m_outputs, [](auto const& output) { return output->done; }))
        roundtrip();
    if (wl_display_get_error(m_display))
        return {};

    for (auto const& output : m_outputs) {
        if (output->done && !output->name.isEmpty() && output->name == screen_name)
            return output->scale;
    }
    if (!m_outputs.is_empty() && all_of(m_outputs, [&](auto const& output) { return output->done && output->scale == m_outputs.first()->scale; }))
        return m_outputs.first()->scale;
    return {};
}

void WaylandRegistry::roundtrip()
{
    wl_display_roundtrip_queue(m_display, m_queue);
}

void WaylandRegistry::move_to_qt_queue(void* proxy)
{
    wl_proxy_set_queue(static_cast<wl_proxy*>(proxy), nullptr);
}

}
