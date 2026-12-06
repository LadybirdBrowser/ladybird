/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/Environments.h>

extern "C" {

// What the WebAssembly JavaScript Interface asks of LibWeb, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/web_assembly.
bool web_bindings_current_agent_cluster(u64* agent_cluster);

static bool write_agent_cluster(Optional<u64> agent_cluster_id, u64* agent_cluster)
{
    if (!agent_cluster_id.has_value())
        return false;
    *agent_cluster = *agent_cluster_id;
    return true;
}

// The current Realm's corresponding agent cluster.
bool web_bindings_current_agent_cluster(u64* agent_cluster)
{
    return write_agent_cluster(Web::HTML::current_settings_object().agent_cluster_id(), agent_cluster);
}
}
