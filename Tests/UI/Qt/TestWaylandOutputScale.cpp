/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <UI/Qt/WaylandRegistry.h>

#include <QString>

#include <sys/socket.h>
#include <wayland-client.h>
#include <wayland-server.h>

TEST_CASE(output_survives_removal_until_the_surface_queue_is_dispatched)
{
    int sockets[2];
    VERIFY(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
    auto* server = wl_display_create();
    VERIFY(server);
    VERIFY(wl_client_create(server, sockets[0]));
    auto* display = wl_display_connect_to_fd(sockets[1]);
    VERIFY(display);

    struct Output {
        char const* name;
        int scale;
        int bindings { 0 };
        int releases { 0 };
    };
    auto add_output = [&](Output& output) {
        auto* global = wl_global_create(server, &wl_output_interface, 4, &output, [](wl_client* client, void* data, u32 version, u32 id) {
            auto& output = *static_cast<Output*>(data);
            ++output.bindings;
            auto* resource = wl_resource_create(client, &wl_output_interface, version, id);
            static struct wl_output_interface const implementation {
                .release = [](wl_client*, wl_resource* resource) {
                    ++static_cast<Output*>(wl_resource_get_user_data(resource))->releases;
                    wl_resource_destroy(resource);
                },
            };
            wl_resource_set_implementation(resource, &implementation, &output, nullptr);
            wl_output_send_name(resource, output.name);
            wl_output_send_scale(resource, output.scale);
            wl_output_send_done(resource);
        });
        VERIFY(global);
        return global;
    };
    auto run_with_server = [&](auto action) {
        auto thread = Threading::Thread::construct("Wayland server"sv, [server] {
            wl_display_run(server);
            return 0;
        });
        thread->start();
        action();
        wl_display_terminate(server);
        MUST(thread->join());
    };

    Output first { "DP-1", 1 };
    Output second { "DP-2", 2 };
    Output replacement { "DP-2", 3 };
    add_output(first);
    auto* removed = add_output(second);
    OwnPtr<Ladybird::WaylandRegistry> registry;
    run_with_server([&] {
        registry = make<Ladybird::WaylandRegistry>(display, Ladybird::WaylandRegistry::BindOutputs::Yes);
        EXPECT_EQ(registry->output_scale("DP-2").value_or(0), 2);
        EXPECT(!registry->output_scale("unknown").has_value());
    });

    wl_global_destroy(removed);
    add_output(replacement);
    run_with_server([&] {
        EXPECT_EQ(registry->output_scale("DP-2").value_or(0), 3);
        EXPECT_EQ(registry->output_scale("DP-1").value_or(0), 1);
    });
    EXPECT_EQ(first.bindings, 1);
    EXPECT_EQ(second.releases, 0);

    run_with_server([&] {
        EXPECT(wl_display_roundtrip(display) >= 0);
        EXPECT(wl_display_roundtrip(display) >= 0);
    });
    EXPECT_EQ(second.releases, 1);
    EXPECT_EQ(first.releases, 0);
    EXPECT_EQ(replacement.releases, 0);

    registry.clear();
    wl_display_disconnect(display);
    wl_display_destroy_clients(server);
    wl_display_destroy(server);
}
