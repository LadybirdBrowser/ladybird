/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Site.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/ServiceWorkerRegistry.h>

namespace WebView {

static u64 s_next_creation_order { 1 };

CanonicalEnvironmentSettingsObject::CanonicalEnvironmentSettingsObject(Web::HTML::EnvironmentId id)
    : m_id(move(id))
    , m_creation_order(s_next_creation_order++)
{
}

CanonicalEnvironmentSettingsObject::~CanonicalEnvironmentSettingsObject()
{
    ServiceWorkerRegistry::environment_was_discarded(m_id);
}

bool CanonicalEnvironmentSettingsObject::may_use_cookies_of(URL::URL const& url) const
{
    // AD-HOC: Ignore the renderer-supplied blob URL entry when determining the URL's origin.
    auto url_without_claimed_entry = url;
    url_without_claimed_entry.set_blob_url_entry({});
    return !origin().is_opaque() && url_without_claimed_entry.origin().is_same_origin(origin());
}

CanonicalWindowEnvironmentSettingsObject::CanonicalWindowEnvironmentSettingsObject(CanonicalWindow& window, Web::HTML::EnvironmentId id, URL::URL top_level_creation_url)
    : CanonicalEnvironmentSettingsObject(move(id))
    , m_window(window)
    , m_top_level_creation_url(move(top_level_creation_url))
{
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-origin
URL::Origin const& CanonicalWindowEnvironmentSettingsObject::origin() const
{
    // Return the origin of window's associated Document.
    return m_window.associated_document().origin();
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
Optional<URL::URL> CanonicalWindowEnvironmentSettingsObject::creation_url() const
{
    // 6. Set settings object's creation URL to creationURL, [...]
    // AD-HOC: This is the URL that the window's associated Document was created with, also for a window that a
    //         navigation reuses, as in the document's process.
    //         https://github.com/whatwg/html/issues/2456
    if (!m_window.has_associated_document())
        return {};
    return m_window.associated_document().creation_url();
}

Optional<URL::Origin> CanonicalWindowEnvironmentSettingsObject::top_level_origin() const
{
    // NB: The top-level origin of a window's settings object is that of the top-level document of its associated
    //     Document's browsing context.
    return m_window.associated_document().top_level_origin();
}

// https://html.spec.whatwg.org/multipage/webappapis.html#secure-context
bool CanonicalWindowEnvironmentSettingsObject::is_secure_context() const
{
    // NB: A window's environment is neither a worker's nor a worklet's, so only the steps that LibWebCommon runs apply.
    return Web::HTML::is_secure_context(m_top_level_creation_url, top_level_origin());
}

CanonicalWorkerEnvironmentSettingsObject::CanonicalWorkerEnvironmentSettingsObject(Records records, Web::HTML::EnvironmentId id)
    : CanonicalEnvironmentSettingsObject(move(id))
    , m_origin(move(records.origin))
    , m_creation_url(move(records.creation_url))
    , m_top_level_origin(move(records.top_level_origin))
    , m_has_cross_site_ancestor(records.has_cross_site_ancestor)
    , m_is_secure_context(records.is_secure_context)
    , m_is_part_of_the_browser(records.is_part_of_the_browser)
    , m_prohibits_mixed_security_contexts(records.prohibits_mixed_security_contexts)
    , m_site_for_cookies(move(records.site_for_cookies))
{
}

Web::HTML::SerializedEnvironmentSettingsObject CanonicalWorkerEnvironmentSettingsObject::serialize(Web::HTML::SerializedEnvironmentSettingsObject const& snapshot) const
{
    auto const* claimed_worker_global_scope = snapshot.global.get_pointer<Web::HTML::SerializedWorkerGlobalScope>();
    Web::HTML::SerializedWorkerGlobalScope worker_global_scope {
        .site_for_cookies = m_site_for_cookies,
        .relevant_settings_object_is_secure_context = m_is_secure_context,
        .relevant_settings_object_policy_container = claimed_worker_global_scope ? claimed_worker_global_scope->relevant_settings_object_policy_container : snapshot.policy_container,
        .is_supported_animation_frame_provider = claimed_worker_global_scope && claimed_worker_global_scope->is_supported_animation_frame_provider,
    };

    // NB: A shared or service worker's agent cluster is cross-origin isolated as its response says, which the Hub does
    //     not see, and a dedicated worker's as its owner's is. The workers a worker starts run in its own process.
    return {
        .id = id(),
        .environment = {
            .creation_url = m_creation_url,
            .top_level_creation_url = {},
            .top_level_origin = m_top_level_origin,
        },
        .api_base_url = snapshot.api_base_url,
        .origin = m_origin,
        .has_cross_site_ancestor = m_has_cross_site_ancestor,
        .is_part_of_the_browser = m_is_part_of_the_browser,
        .policy_container = snapshot.policy_container,
        .cross_origin_isolated_capability = snapshot.cross_origin_isolated_capability,
        .prohibits_mixed_security_contexts = m_prohibits_mixed_security_contexts,
        .agent_cluster_id = snapshot.agent_cluster_id,
        .agent_cluster_cross_origin_isolation_mode = snapshot.agent_cluster_cross_origin_isolation_mode,
        .time_origin = snapshot.time_origin,
        .global = move(worker_global_scope),
    };
}

Optional<Utf16String> network_isolation_top_level_site(CanonicalEnvironmentSettingsObject const& environment)
{
    auto top_level_origin = environment.top_level_origin();
    if (!top_level_origin.has_value())
        return {};
    return URL::Site::serialize_for_partitioning(*top_level_origin);
}

// https://storage.spec.whatwg.org/#obtain-a-storage-key-for-non-storage-purposes
Web::StorageAPI::StorageKey obtain_a_storage_key_for_non_storage_purposes(CanonicalEnvironmentSettingsObject const& environment)
{
    // 1. Let origin be environment’s origin if environment is an environment settings object; otherwise environment’s
    //    creation URL’s origin.
    // 2. Return a tuple consisting of origin.
    return Web::StorageAPI::obtain_a_storage_key_for_non_storage_purposes(environment.origin());
}

// https://storage.spec.whatwg.org/#obtain-a-storage-key
Optional<Web::StorageAPI::StorageKey> obtain_a_storage_key(CanonicalEnvironmentSettingsObject const& environment)
{
    // 1. Let key be the result of running obtain a storage key for non-storage purposes with environment.
    auto key = obtain_a_storage_key_for_non_storage_purposes(environment);

    // 2-4. The rest is the same for every origin; see the overload taking one.
    return Web::StorageAPI::obtain_a_storage_key(key.origin);
}

}
