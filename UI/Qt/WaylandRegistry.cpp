/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <UI/Qt/WaylandRegistry.h>
#include <UI/Qt/WaylandWindow.h>

#include <QGuiApplication>

#include <wayland-client.h>

namespace Ladybird {

OwnPtr<WaylandRegistry> WaylandRegistry::create()
{
    auto* application = wayland_application();
    auto* display = application ? application->display() : nullptr;
    if (!display)
        return nullptr;
    return adopt_own(*new WaylandRegistry(display));
}

WaylandRegistry::WaylandRegistry(wl_display* display)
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
    wl_registry_add_listener(m_registry, &listener, &m_globals);
    roundtrip();
}

WaylandRegistry::~WaylandRegistry()
{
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

Optional<int> WaylandRegistry::output_scale(QString const& screen_name)
{
    struct Output {
        wl_output* proxy;
        QString name;
        int scale { 1 };
    };
    static wl_output_listener const listener {
        .geometry = [](void*, wl_output*, i32, i32, i32, i32, i32, char const*, char const*, i32) { },
        .mode = [](void*, wl_output*, u32, i32, i32, i32) { },
        .done = [](void*, wl_output*) { },
        .scale = [](void* data, wl_output*, i32 scale) { static_cast<Output*>(data)->scale = scale; },
        .name = [](void* data, wl_output*, char const* name) { static_cast<Output*>(data)->name = QString::fromUtf8(name); },
        .description = [](void*, wl_output*, char const*) { },
    };

    Vector<Output> outputs;
    for (auto const& global : m_globals) {
        if (global.interface != wl_output_interface.name)
            continue;
        auto* proxy = wl_registry_bind(m_registry, global.name, &wl_output_interface, min(global.version, 4u));
        outputs.append({ static_cast<wl_output*>(proxy), {} });
    }
    for (auto& output : outputs)
        wl_output_add_listener(output.proxy, &listener, &output);
    roundtrip();
    for (auto& output : outputs) {
        if (wl_output_get_version(output.proxy) >= WL_OUTPUT_RELEASE_SINCE_VERSION)
            wl_output_release(output.proxy);
        else
            wl_output_destroy(output.proxy);
    }

    for (auto const& output : outputs) {
        if (!output.name.isEmpty() && output.name == screen_name)
            return output.scale;
    }
    if (!outputs.is_empty() && all_of(outputs, [&](auto const& output) { return output.scale == outputs.first().scale; }))
        return outputs.first().scale;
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
