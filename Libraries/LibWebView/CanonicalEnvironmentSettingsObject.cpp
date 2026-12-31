/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibURL/Site.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/ServiceWorkerRegistry.h>

namespace WebView {

static u64 s_next_creation_order { 1 };

static bool is_potentially_trustworthy(URL::Origin const& origin)
{
    return Web::SecureContexts::is_origin_potentially_trustworthy(origin) == Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy;
}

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

Optional<IsolationKey> const& CanonicalWindowEnvironmentSettingsObject::isolation_key() const
{
    return m_window.associated_document().isolation_key();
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

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects:concept-settings-object-has-cross-site-ancestor
bool CanonicalWindowEnvironmentSettingsObject::has_cross_site_ancestor() const
{
    // NB: A window whose navigable is gone has no ancestors left to compare, and gets the stricter answer.
    auto const* navigable = m_window.navigable();
    if (!navigable)
        return true;

    // 1. If window's navigable's parent is null, then return false.
    auto const* parent = navigable->parent();
    if (!parent)
        return false;

    // 2. Let parentDocument be window's navigable's parent's active document.
    auto const& parent_document = parent->active_document();

    // 3. If parentDocument's relevant settings object's has cross-site ancestor is true, then return true.
    if (parent_document.relevant_global_object().relevant_settings_object().has_cross_site_ancestor())
        return true;

    // 4. If parentDocument's origin is not same site with window's associated Document's origin, then return true.
    if (!parent_document.origin().is_same_site(m_window.associated_document().origin()))
        return true;

    // 5. Return false.
    return false;
}

URL::Origin CanonicalWindowEnvironmentSettingsObject::site_for_cookies() const
{
    return m_window.associated_document().site_for_cookies();
}

// https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
Web::MixedContent::ProhibitsMixedSecurityContexts CanonicalWindowEnvironmentSettingsObject::prohibits_mixed_security_contexts() const
{
    // 1. If settings' origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
    // INTEROP: The origin of a WebExtension is potentially trustworthy, but as in other browsers, it does not prohibit
    //          mixed security contexts by itself.
    auto const& origin = this->origin();
    auto is_origin_of_an_extension = !origin.is_opaque() && URL::is_extension_scheme(origin.scheme().value_or({}));
    if (!is_origin_of_an_extension && is_potentially_trustworthy(origin))
        return Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;

    // 2. If settings' global object is a window, then:
    //    1. Set document to settings' global object's associated Document.
    auto const* navigable = m_window.navigable();

    //    2. For each navigable navigable in document's ancestor navigables:
    for (auto const* ancestor = navigable ? navigable->parent() : nullptr; ancestor; ancestor = ancestor->parent()) {
        // 1. If navigable's active document's origin is a potentially trustworthy origin, then return "Prohibits Mixed
        //    Security Contexts".
        if (is_potentially_trustworthy(ancestor->active_document().origin()))
            return Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;
    }

    // 3. Return "Does Not Restrict Mixed Security Contexts".
    return Web::MixedContent::ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts;
}

bool CanonicalWindowEnvironmentSettingsObject::is_part_of_the_browser() const
{
    auto const& document = m_window.associated_document();
    return document.is_the_browsers_own() || Web::HTML::is_url_of_an_about_page_of_the_browser(document.creation_url());
}

Web::HTML::SerializedEnvironmentSettingsObject CanonicalWindowEnvironmentSettingsObject::serialize(Web::HTML::HostedEnvironmentSettings const& hosted_settings) const
{
    auto const& document = m_window.associated_document();
    auto isolation_mode = m_window.agent().agent_cluster_cross_origin_isolation_mode();

    // NB: The history API changes a document's URL before the Hub learns of it, but only to one that is same origin with
    //     the document.
    auto url = document.creation_url();
    if (auto const* hosted_window = hosted_settings.global.get_pointer<Web::HTML::HostedEnvironmentSettings::Window>(); hosted_window && hosted_window->document_url.origin().is_same_origin(document.origin()))
        url = hosted_window->document_url;

    auto fallback_base_url = url;
    if (auto const* navigable = m_window.navigable(); navigable && &navigable->active_document() == &document)
        fallback_base_url = navigable->fallback_base_url_of_active_document(url);

    auto policy_container = hosted_settings.policy_container;
    policy_container.embedder_policy = document.embedder_policy();

    Web::HTML::SerializedWindow window {
        .associated_document = {
            .url = move(url),
            .fallback_base_url = move(fallback_base_url),
            .site_for_cookies = site_for_cookies(),
            .relevant_settings_object_is_secure_context = is_secure_context(),
            .relevant_settings_object_policy_container = policy_container,
        },
        .navigable_is_top_level = document.is_top_level(),
    };

    // NB: A window may use the APIs of a cross-origin isolated agent cluster only if it is in one.
    auto cross_origin_isolated_capability = isolation_mode == Web::HTML::CrossOriginIsolationMode::None ? Web::HTML::CanUseCrossOriginIsolatedAPIs::No : hosted_settings.cross_origin_isolated_capability;

    return {
        .id = id(),
        .environment = {
            .creation_url = document.creation_url(),
            .top_level_creation_url = m_top_level_creation_url,
            .top_level_origin = top_level_origin(),
        },
        .api_base_url = hosted_settings.api_base_url,
        .origin = document.origin(),
        .has_cross_site_ancestor = has_cross_site_ancestor(),
        .is_part_of_the_browser = is_part_of_the_browser(),
        .policy_container = move(policy_container),
        .cross_origin_isolated_capability = cross_origin_isolated_capability,
        .prohibits_mixed_security_contexts = prohibits_mixed_security_contexts(),
        .agent_cluster_id = hosted_settings.agent_cluster_id,
        .agent_cluster_cross_origin_isolation_mode = isolation_mode,
        .time_origin = hosted_settings.time_origin,
        .global = move(window),
    };
}

CanonicalWorkerEnvironmentSettingsObject::CanonicalWorkerEnvironmentSettingsObject(Records records, Web::HTML::EnvironmentId id)
    : CanonicalEnvironmentSettingsObject(move(id))
    , m_origin(move(records.origin))
    , m_isolation_key(move(records.isolation_key))
    , m_creation_url(move(records.creation_url))
    , m_top_level_origin(move(records.top_level_origin))
    , m_has_cross_site_ancestor(records.has_cross_site_ancestor)
    , m_is_secure_context(records.is_secure_context)
    , m_is_part_of_the_browser(records.is_part_of_the_browser)
    , m_prohibits_mixed_security_contexts(records.prohibits_mixed_security_contexts)
    , m_site_for_cookies(move(records.site_for_cookies))
{
}

Web::HTML::SerializedEnvironmentSettingsObject CanonicalWorkerEnvironmentSettingsObject::serialize(Web::HTML::HostedEnvironmentSettings const& hosted_settings) const
{
    // NB: A shared or service worker's agent cluster is cross-origin isolated as its response says, which the Hub does
    //     not see, and a dedicated worker's as its owner's is. The workers a worker starts run in its own process.
    Web::HTML::HostedEnvironmentSettings::Worker worker;
    if (auto const* hosted_worker = hosted_settings.global.get_pointer<Web::HTML::HostedEnvironmentSettings::Worker>())
        worker = *hosted_worker;

    Web::HTML::SerializedWorkerGlobalScope worker_global_scope {
        .site_for_cookies = m_site_for_cookies,
        .relevant_settings_object_is_secure_context = m_is_secure_context,
        .relevant_settings_object_policy_container = hosted_settings.policy_container,
        .is_supported_animation_frame_provider = worker.is_supported_animation_frame_provider,
    };

    return {
        .id = id(),
        .environment = {
            .creation_url = m_creation_url,
            .top_level_creation_url = {},
            .top_level_origin = m_top_level_origin,
        },
        .api_base_url = hosted_settings.api_base_url,
        .origin = m_origin,
        .has_cross_site_ancestor = m_has_cross_site_ancestor,
        .is_part_of_the_browser = m_is_part_of_the_browser,
        .policy_container = hosted_settings.policy_container,
        .cross_origin_isolated_capability = hosted_settings.cross_origin_isolated_capability,
        .prohibits_mixed_security_contexts = m_prohibits_mixed_security_contexts,
        .agent_cluster_id = hosted_settings.agent_cluster_id,
        .agent_cluster_cross_origin_isolation_mode = worker.agent_cluster_cross_origin_isolation_mode,
        .time_origin = hosted_settings.time_origin,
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
