/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <AK/kmalloc.h>
#include <LibURL/Origin.h>
#include <LibWebCommon/Permissions/Permissions.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView::FFI {

struct PermissionStore;
enum class PermissionChange : u8;

}

namespace WebView {

// A decision the user made for a site. AllowOnce lasts only while the site is in use; the others last until the user
// changes them.
enum class PermissionDecision : u8 {
    Allow,
    AllowOnce,
    Block,
};

// What a session holds of a site for one permission.
struct SitePermission {
    Web::Permissions::EffectiveState effective_state;
    // A private session has the blocks of the ordinary session as decisions of its own, since they bind it as well.
    Optional<PermissionDecision> decision;
    // Moves with every decision made for the site, however it was made, so an answer given to a prompt can tell if
    // anything was decided while the prompt was up.
    u64 decision_generation { 0 };
    u8 dismissals { 0 };
};

struct SiteDecision {
    URL::Origin origin;
    PermissionDecision decision;
};

class WEBVIEW_API PermissionManagerObserver {
public:
    virtual ~PermissionManagerObserver() = default;
    virtual void permissions_changed(PermissionManager const&) = 0;
};

// Every permission decision of one browsing session, keyed by the top-level origin it was made for. The ordinary
// session's decisions persist in a file; a private session's live in memory only, and it also honors every block the
// ordinary session holds.
class WEBVIEW_API PermissionManager final
    : public PermissionManagerObserver
    , public Weakable<PermissionManager> {
    AK_MAKE_NONCOPYABLE(PermissionManager);
    AK_MAKE_NONMOVABLE(PermissionManager);

public:
    AK_ALLOC_WITH_KMALLOC;

    static NonnullOwnPtr<PermissionManager> create_for_ordinary_session(ByteString persistence_path);
    static NonnullOwnPtr<PermissionManager> create_for_private_session(PermissionManager& ordinary_session);

    virtual ~PermissionManager() override;

    SitePermission site_permission(Web::Permissions::PermissionName, URL::Origin const& top_level_origin) const;
    Web::Permissions::EffectiveState global_default(Web::Permissions::PermissionName) const;

    // An empty decision returns the site to asking.
    void set_decision(Web::Permissions::PermissionName, URL::Origin const& top_level_origin, Optional<PermissionDecision>);
    void reset_origin(URL::Origin const& top_level_origin);
    void record_prompt_outcome(Web::Permissions::PermissionName, URL::Origin const& top_level_origin, Web::Permissions::PromptOutcome);

    // Each view reports the origin of the top-level document it shows, and if it's visible; one-time grants end by these.
    void set_view_presence(u64 view_id, URL::Origin const& top_level_origin, bool visible);
    void remove_view(u64 view_id);

    // What a site with no decision of its own gets: Prompt, or Denied when the user has turned the feature off.
    void set_global_default(Web::Permissions::PermissionName, Web::Permissions::EffectiveState);
    void set_os_denies_geolocation(bool);

    // Only the given sites' states, for a process that shows those sites and no others.
    Web::Permissions::PermissionSnapshot snapshot_for(Vector<URL::Origin> const& top_level_origins) const;
    Vector<SiteDecision> site_decisions(Web::Permissions::PermissionName) const;

    // The earliest time at which run_expiry() has something to expire.
    Optional<UnixDateTime> next_deadline() const;
    Function<void()> on_deadlines_changed;
    void run_expiry();

    // A settings page shows the decisions itself.
    FFI::PermissionStore const& store_for_page(Badge<SettingsUI>) const { return *m_store; }

    void register_observer(PermissionManagerObserver&);
    void unregister_observer(PermissionManagerObserver&);

    // Makes the given time pass for one origin's entries only, so concurrently running tests don't disturb each other.
    void age_origin_for_testing(URL::Origin const&, AK::Duration);

private:
    PermissionManager(FFI::PermissionStore const*, WeakPtr<PermissionManager> ordinary_session);

    virtual void permissions_changed(PermissionManager const&) override;

    void did_change(FFI::PermissionChange);
    void notify_observers();

    FFI::PermissionStore const* m_store { nullptr };
    // The ordinary session's manager, which a private session's observes. Weak, since the two sessions are torn down in
    // no set order.
    WeakPtr<PermissionManager> m_ordinary_session;
    Vector<PermissionManagerObserver*> m_observers;
};

}
