/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/IsolationKey.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object
class WEBVIEW_API CanonicalEnvironmentSettingsObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~CanonicalEnvironmentSettingsObject();

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    Web::HTML::EnvironmentId const& id() const { return m_id; }

    u64 creation_order() const { return m_creation_order; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-execution-ready-flag
    bool execution_ready_flag() const { return m_execution_ready_flag; }
    void set_execution_ready_flag(bool value) const { m_execution_ready_flag = value; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-origin
    virtual URL::Origin const& origin() const = 0;

    virtual Optional<IsolationKey> const& isolation_key() const = 0;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    virtual Optional<URL::URL> creation_url() const = 0;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-creation-url
    virtual Optional<URL::URL> top_level_creation_url() const = 0;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    virtual Optional<URL::Origin> top_level_origin() const = 0;

    virtual bool is_secure_context() const = 0;
    virtual bool has_cross_site_ancestor() const = 0;
    virtual URL::Origin site_for_cookies() const = 0;
    virtual Web::MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts() const = 0;

    // Whether the environment is one of a page that the browser made itself.
    virtual bool is_part_of_the_browser() const = 0;

    // The settings that a worker or a service worker job takes from this environment.
    virtual Web::HTML::SerializedEnvironmentSettingsObject serialize(Web::HTML::HostedEnvironmentSettings const&) const = 0;

    bool may_use_cookies_of(URL::URL const&) const;

protected:
    explicit CanonicalEnvironmentSettingsObject(Web::HTML::EnvironmentId id);

private:
    Web::HTML::EnvironmentId m_id;
    u64 m_creation_order { 0 };
    mutable bool m_execution_ready_flag { true };
};

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-settings-for-window-objects
class WEBVIEW_API CanonicalWindowEnvironmentSettingsObject final : public CanonicalEnvironmentSettingsObject {
public:
    CanonicalWindowEnvironmentSettingsObject(CanonicalWindow&, Web::HTML::EnvironmentId id, URL::URL top_level_creation_url);

    virtual URL::Origin const& origin() const override;
    virtual Optional<IsolationKey> const& isolation_key() const override;
    virtual Optional<URL::URL> creation_url() const override;
    virtual Optional<URL::URL> top_level_creation_url() const override { return m_top_level_creation_url; }
    virtual Optional<URL::Origin> top_level_origin() const override;
    virtual bool is_secure_context() const override;
    virtual bool has_cross_site_ancestor() const override;
    virtual URL::Origin site_for_cookies() const override;
    virtual Web::MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts() const override;
    virtual bool is_part_of_the_browser() const override;
    virtual Web::HTML::SerializedEnvironmentSettingsObject serialize(Web::HTML::HostedEnvironmentSettings const&) const override;

private:
    CanonicalWindow& m_window;
    URL::URL m_top_level_creation_url;
};

// https://html.spec.whatwg.org/multipage/workers.html#script-settings-for-workers
class WEBVIEW_API CanonicalWorkerEnvironmentSettingsObject final : public CanonicalEnvironmentSettingsObject {
public:
    struct Records {
        URL::Origin origin;
        Optional<IsolationKey> isolation_key {};
        URL::URL creation_url;
        Optional<URL::Origin> top_level_origin;
        bool has_cross_site_ancestor { false };
        bool is_secure_context { false };
        bool is_part_of_the_browser { false };
        Web::MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts { Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts };
        URL::Origin site_for_cookies;
    };
    CanonicalWorkerEnvironmentSettingsObject(Records, Web::HTML::EnvironmentId id);

    virtual URL::Origin const& origin() const override { return m_origin; }
    virtual Optional<IsolationKey> const& isolation_key() const override { return m_isolation_key; }
    virtual Optional<URL::URL> creation_url() const override { return m_creation_url; }
    virtual Optional<URL::URL> top_level_creation_url() const override { return {}; }
    void set_creation_url(URL::URL url) { m_creation_url = move(url); }
    virtual Optional<URL::Origin> top_level_origin() const override { return m_top_level_origin; }
    // NB: A worker is a secure context if the first of its owners is.
    virtual bool is_secure_context() const override { return m_is_secure_context; }
    virtual bool has_cross_site_ancestor() const override { return m_has_cross_site_ancestor; }
    virtual URL::Origin site_for_cookies() const override { return m_site_for_cookies; }
    virtual Web::MixedContent::ProhibitsMixedSecurityContexts prohibits_mixed_security_contexts() const override { return m_prohibits_mixed_security_contexts; }
    virtual bool is_part_of_the_browser() const override { return m_is_part_of_the_browser; }
    virtual Web::HTML::SerializedEnvironmentSettingsObject serialize(Web::HTML::HostedEnvironmentSettings const&) const override;

    // The id of the environment settings object that started the worker, which is the client of the request for the
    // worker's script.
    Optional<Web::HTML::EnvironmentId> const& outside_settings_id() const { return m_outside_settings_id; }
    void set_outside_settings_id(Web::HTML::EnvironmentId id) { m_outside_settings_id = move(id); }

private:
    URL::Origin m_origin;
    Optional<IsolationKey> m_isolation_key;
    URL::URL m_creation_url;
    Optional<Web::HTML::EnvironmentId> m_outside_settings_id;
    Optional<URL::Origin> m_top_level_origin;
    bool m_has_cross_site_ancestor { false };
    bool m_is_secure_context { false };
    bool m_is_part_of_the_browser { false };
    Web::MixedContent::ProhibitsMixedSecurityContexts m_prohibits_mixed_security_contexts;
    URL::Origin m_site_for_cookies;
};

// The serialized site of the environment's top-level origin, by which its network state is partitioned, or nothing if
// that origin is opaque or unknown.
WEBVIEW_API Optional<Utf16String> network_isolation_top_level_site(CanonicalEnvironmentSettingsObject const&);

WEBVIEW_API Web::StorageAPI::StorageKey obtain_a_storage_key_for_non_storage_purposes(CanonicalEnvironmentSettingsObject const&);
WEBVIEW_API Optional<Web::StorageAPI::StorageKey> obtain_a_storage_key(CanonicalEnvironmentSettingsObject const&);

}
