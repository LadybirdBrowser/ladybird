/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Site.h>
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

CanonicalWorkerEnvironmentSettingsObject::CanonicalWorkerEnvironmentSettingsObject(URL::Origin origin, Optional<URL::Origin> top_level_origin, bool has_cross_site_ancestor, Web::HTML::EnvironmentId id)
    : CanonicalEnvironmentSettingsObject(move(id))
    , m_origin(move(origin))
    , m_top_level_origin(move(top_level_origin))
    , m_has_cross_site_ancestor(has_cross_site_ancestor)
{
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
