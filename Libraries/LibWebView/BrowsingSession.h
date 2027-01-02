/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibRequests/CertificateError.h>
#include <LibWebView/AuthenticationStore.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace Web::Fetch::Engine {

class FetchExecutor;

}

namespace WebView {

enum class IsPrivate : u8 {
    No,
    Yes,
};

// A private session stops accepting new views when its last view and content process go away.
// Downloads already in progress may still need its RequestServers and cookies to finish.
class WEBVIEW_API BrowsingSession
    : public RefCounted<BrowsingSession>
    , public Weakable<BrowsingSession> {
public:
    static NonnullRefPtr<BrowsingSession> create(IsPrivate);
    ~BrowsingSession();

    IsPrivate is_private() const { return m_is_private; }

    void add_browsing_owner() { ++m_browsing_owners; }
    void remove_browsing_owner();
    bool may_start_download() const;
    bool is_known_hsts_host(StringView) const;
    bool browsing_has_ended() const { return m_browsing_has_ended; }

    // No two sessions of the application share an ID.
    u64 id() const { return m_id; }

    // NB: Null for the ordinary session until Application fills these in during startup.
    OwnPtr<CookieJar> cookie_jar;
    OwnPtr<StorageJar> storage_jar;
    OwnPtr<IndexedDBStore> indexed_db_store;
    OwnPtr<BlobURLStore> blob_url_store;
    // NB: Null if the store could not be created, which leaves the session without an origin private file system.
    OwnPtr<FileSystemStore> file_system_store;
    OwnPtr<HSTSStore> hsts_store;
    AuthenticationStore authentication_store;
    OwnPtr<DevToolsSiteStore> devtools_site_store;
    OwnPtr<ServiceWorkerStore> service_worker_store;
    OwnPtr<ServiceWorkerCacheStore> service_worker_cache_store;
    OwnPtr<PermissionManager> permission_manager;
    RefPtr<Web::Fetch::Engine::FetchExecutor> fetch_executor;

    struct CertificateException {
        ByteString host;
        u16 port { 0 };
        ByteString fingerprint;
        // Trust covers only the errors the user reviewed.
        Requests::CertificateError errors { Requests::CertificateError::None };
        // RequestServer's description of unnamed errors.
        ByteString error_details;

        bool operator==(CertificateException const&) const = default;
    };

    // Keep recent rejections until their warnings arrive, so users can only trust certificates actually presented.
    struct RejectedCertificate {
        CertificateException certificate;
        MonotonicTime rejected_at;
    };
    HashMap<ByteString, Vector<RejectedCertificate>> rejected_certificates;

    // Every RequestServer of the session accepts these, including those launched after the user trusted them.
    Vector<CertificateException> trusted_certificates;
    NonnullOwnPtr<ServiceWorkerRegistry> service_worker_registry;

private:
    explicit BrowsingSession(IsPrivate);

    size_t m_browsing_owners { 0 };
    bool m_browsing_has_ended { false };
    u64 m_id { 0 };
    IsPrivate m_is_private { IsPrivate::No };
};

// Settings can clear every session. An extension may include at most the private
// session it selected, even when a reset has left processes of an older one alive.
struct BrowsingDataScope {
    bool all_private_sessions { false };
    bool websites_only { false };
    Optional<u64> private_session_id {};

    bool includes(BrowsingSession const& session) const
    {
        return session.is_private() == IsPrivate::No || all_private_sessions || private_session_id == session.id();
    }
};

}
