/*
 * Copyright (c) 2026, Niccolo Antonelli-Dziri <niccolo.antonelli-dziri@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PermissionsAPI/Permissions.h>

namespace Web::PermissionsAPI {

// Laid out as the structs of the same names in Bindings/Rust/src/permissions_api/permission_store.rs.
struct FfiPermissionSnapshotEntry {
    ReadonlyBytes top_level_origin;
    Permissions::PermissionName name;
    Permissions::EffectiveState state;
};

struct FfiPermissionSnapshot {
    u64 revision;
    ReadonlySpan<ReadonlyBytes> origins;
    ReadonlySpan<FfiPermissionSnapshotEntry> entries;
    Array<Permissions::EffectiveState, 4> defaults;
};

// The values are those of PermissionName and PermissionState in Rust.
static_assert(to_underlying(Permissions::PermissionName::Camera) == 0);
static_assert(to_underlying(Permissions::PermissionName::Geolocation) == 1);
static_assert(to_underlying(Permissions::PermissionName::Microphone) == 2);
static_assert(to_underlying(Permissions::PermissionName::Notifications) == 3);
static_assert(to_underlying(Permissions::EffectiveState::Granted) == 0);
static_assert(to_underlying(Permissions::EffectiveState::Denied) == 1);
static_assert(to_underlying(Permissions::EffectiveState::Prompt) == 2);

extern "C" {
// Defined in Bindings/Rust/src/permissions_api/exports.rs.
bool web_rust_permissions_api_store_snapshot(FfiPermissionSnapshot const&);
bool web_rust_permissions_api_apply_snapshot(FfiPermissionSnapshot const&);

void web_permissions_api_request_snapshot(HTML::EnvironmentSettingsObject&);
}

static bool lend_snapshot(Permissions::PermissionSnapshot const& snapshot, bool (*take)(FfiPermissionSnapshot const&))
{
    // NB: A short string holds its own bytes, so the strings must not move while their bytes are lent.
    Vector<String> strings;
    strings.ensure_capacity(snapshot.origins.size() + snapshot.entries.size());
    auto serialize = [&](URL::Origin const& origin) {
        strings.unchecked_append(origin.serialize());
        return strings.last().bytes();
    };

    Vector<ReadonlyBytes> origins;
    for (auto const& origin : snapshot.origins)
        origins.append(serialize(origin));
    Vector<FfiPermissionSnapshotEntry> entries;
    for (auto const& entry : snapshot.entries)
        entries.append({ serialize(entry.top_level_origin), entry.name, entry.state });

    return take({
        .revision = snapshot.revision,
        .origins = origins,
        .entries = entries,
        .defaults = { snapshot.camera_default, snapshot.geolocation_default, snapshot.microphone_default, snapshot.notifications_default },
    });
}

void apply_snapshot(Permissions::PermissionSnapshot const& snapshot)
{
    if (!lend_snapshot(snapshot, web_rust_permissions_api_apply_snapshot))
        return;

    // Only a window agent has documents.
    if (!HTML::surrounding_agent().is_similar_origin_window_agent())
        return;

    // A document whose microphone permission went away loses its live microphone tracks.
    for (auto& navigable : HTML::all_local_navigables()) {
        auto document = navigable.active_document();
        if (!document || !document->window())
            continue;
        if (auto media_devices = document->window()->media_devices_if_created())
            media_devices->end_tracks_without_permission();
    }
}

void web_permissions_api_request_snapshot(HTML::EnvironmentSettingsObject& settings)
{
    if (auto snapshot = settings.page().client().page_did_request_permission_snapshot(settings.id()); snapshot.has_value())
        lend_snapshot(*snapshot, web_rust_permissions_api_store_snapshot);
}

}
