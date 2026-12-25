/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Parser.h>
#include <LibWebView/PermissionManager.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

using Web::Permissions::EffectiveState;
using Web::Permissions::PermissionName;
using Web::Permissions::PromptOutcome;

static FFI::PermissionName to_ffi(PermissionName name)
{
    return static_cast<FFI::PermissionName>(name);
}

NonnullOwnPtr<PermissionManager> PermissionManager::create_for_ordinary_session(ByteString persistence_path)
{
    return adopt_own(*new PermissionManager(FFI::webview_permissions_create_for_ordinary_session(ffi_bytes(persistence_path)), {}));
}

NonnullOwnPtr<PermissionManager> PermissionManager::create_for_private_session(PermissionManager& ordinary_session)
{
    auto manager = adopt_own(*new PermissionManager(FFI::webview_permissions_create_for_private_session(ordinary_session.m_store), ordinary_session.make_weak_ptr<PermissionManager>()));
    ordinary_session.register_observer(*manager);
    return manager;
}

PermissionManager::PermissionManager(FFI::PermissionStore const* store, WeakPtr<PermissionManager> ordinary_session)
    : m_store(store)
    , m_ordinary_session(move(ordinary_session))
{
}

PermissionManager::~PermissionManager()
{
    if (m_ordinary_session)
        m_ordinary_session->unregister_observer(*this);
    FFI::webview_permissions_destroy(m_store);
}

void PermissionManager::permissions_changed(PermissionManager const&)
{
    // The ordinary session changed, and a block there may change what this private session reports.
    notify_observers();
}

SitePermission PermissionManager::site_permission(PermissionName name, URL::Origin const& origin) const
{
    auto permission = FFI::webview_permissions_site_permission(m_store, to_ffi(name), ffi_bytes(origin.serialize()));
    return {
        .effective_state = static_cast<EffectiveState>(permission.effective_state),
        .decision = permission.has_decision ? static_cast<PermissionDecision>(permission.decision) : Optional<PermissionDecision> {},
        .decision_generation = permission.decision_generation,
        .dismissals = permission.dismissals,
    };
}

EffectiveState PermissionManager::global_default(PermissionName name) const
{
    return static_cast<EffectiveState>(FFI::webview_permissions_global_default(m_store, to_ffi(name)));
}

void PermissionManager::set_decision(PermissionName name, URL::Origin const& origin, Optional<PermissionDecision> decision)
{
    auto ffi_decision = decision.map([](auto decision) { return static_cast<FFI::PermissionDecision>(decision); });
    did_change(FFI::webview_permissions_set_decision(m_store, to_ffi(name), ffi_bytes(origin.serialize()), ffi_decision.ptr()));
}

void PermissionManager::reset_origin(URL::Origin const& origin)
{
    did_change(FFI::webview_permissions_reset_origin(m_store, ffi_bytes(origin.serialize())));
}

void PermissionManager::record_prompt_outcome(PermissionName name, URL::Origin const& origin, PromptOutcome outcome)
{
    did_change(FFI::webview_permissions_record_prompt_outcome(m_store, to_ffi(name), ffi_bytes(origin.serialize()), static_cast<FFI::PromptOutcome>(outcome)));
}

void PermissionManager::set_view_presence(u64 view_id, URL::Origin const& origin, bool visible)
{
    did_change(FFI::webview_permissions_set_view_presence(m_store, view_id, ffi_bytes(origin.serialize()), visible));
}

void PermissionManager::remove_view(u64 view_id)
{
    did_change(FFI::webview_permissions_remove_view(m_store, view_id));
}

void PermissionManager::set_global_default(PermissionName name, EffectiveState state)
{
    did_change(FFI::webview_permissions_set_global_default(m_store, to_ffi(name), static_cast<FFI::EffectiveState>(state)));
}

void PermissionManager::set_os_denies_geolocation(bool denies)
{
    did_change(FFI::webview_permissions_set_os_denies_geolocation(m_store, denies));
}

Web::Permissions::PermissionSnapshot PermissionManager::snapshot_for(Vector<URL::Origin> const& origins) const
{
    Web::Permissions::PermissionSnapshot snapshot;
    snapshot.origins = origins;
    snapshot.camera_default = global_default(PermissionName::Camera);
    snapshot.geolocation_default = global_default(PermissionName::Geolocation);
    snapshot.microphone_default = global_default(PermissionName::Microphone);
    snapshot.notifications_default = global_default(PermissionName::Notifications);

    Vector<String> serialized_origins;
    Vector<FFI::FfiBytes> ffi_origins;
    // NB: A short string holds its bytes itself, so it must not move once they are lent.
    serialized_origins.ensure_capacity(origins.size());
    ffi_origins.ensure_capacity(origins.size());
    for (auto const& origin : origins) {
        serialized_origins.unchecked_append(origin.serialize());
        ffi_origins.unchecked_append(ffi_bytes(serialized_origins.last()));
    }
    snapshot.revision = FFI::webview_permissions_snapshot(m_store, ffi_origins.data(), ffi_origins.size(), &snapshot, [](void* context, size_t origin_index, FFI::PermissionName name, FFI::EffectiveState state) {
        auto& snapshot = *static_cast<Web::Permissions::PermissionSnapshot*>(context);
        snapshot.entries.append({ snapshot.origins[origin_index], static_cast<PermissionName>(name), static_cast<EffectiveState>(state) });
    });
    return snapshot;
}

Vector<SiteDecision> PermissionManager::site_decisions(PermissionName name) const
{
    Vector<SiteDecision> decisions;
    FFI::webview_permissions_site_decisions(m_store, to_ffi(name), &decisions, [](void* context, FFI::FfiBytes origin, FFI::PermissionDecision decision) {
        static_cast<Vector<SiteDecision>*>(context)->append({ URL::Parser::basic_parse(string_view(origin))->origin(), static_cast<PermissionDecision>(decision) });
    });
    return decisions;
}

Optional<UnixDateTime> PermissionManager::next_deadline() const
{
    i64 nanoseconds = 0;
    if (!FFI::webview_permissions_next_deadline(m_store, &nanoseconds))
        return {};
    return UnixDateTime::from_nanoseconds_since_epoch(nanoseconds);
}

void PermissionManager::run_expiry()
{
    did_change(FFI::webview_permissions_run_expiry(m_store));
}

void PermissionManager::register_observer(PermissionManagerObserver& observer)
{
    m_observers.append(&observer);
}

void PermissionManager::unregister_observer(PermissionManagerObserver& observer)
{
    m_observers.remove_first_matching([&](auto* candidate) { return candidate == &observer; });
}

void PermissionManager::age_origin_for_testing(URL::Origin const& origin, AK::Duration duration)
{
    did_change(FFI::webview_permissions_age_origin(m_store, ffi_bytes(origin.serialize()), duration.to_milliseconds()));
}

void PermissionManager::did_change(FFI::PermissionChange change)
{
    if (change == FFI::PermissionChange::Permissions)
        notify_observers();
    else if (change == FFI::PermissionChange::Deadline && on_deadlines_changed)
        on_deadlines_changed();
}

void PermissionManager::notify_observers()
{
    auto observers = m_observers;
    for (auto* observer : observers)
        observer->permissions_changed(*this);
}

}
