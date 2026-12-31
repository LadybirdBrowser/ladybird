/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/IsolationKey.h>

namespace WebView {

static bool is_for_a_web_ui_or_extension(IsolationKey const& key)
{
    if (auto const* sandboxed = key.owner.get_pointer<IsolationKey::SandboxedOrigin>())
        return !sandboxed->origin.is_opaque() && URL::is_extension_scheme(sandboxed->origin.scheme().value_or({}));
    return key.owner.has<IsolationKey::WebUI>() || key.owner.has<IsolationKey::Extension>();
}

static Optional<IsolationKey::Owner> owner_for_document(CanonicalDocument const& document, Optional<DocumentCreator> const& creator)
{
    auto const& url = document.creation_url();
    auto const& origin = document.origin();
    if (origin.is_opaque() && creator.has_value() && creator->isolation_key.has_value() && origin.is_same_origin(creator->origin))
        return creator->isolation_key->owner;

    auto precursor = origin.precursor_origin();
    if (origin.is_opaque() && !precursor.has_value() && (Web::HTML::url_matches_about_blank(url) || url == URL::about_error()))
        return {};

    if (auto const& web_ui_host = document.web_ui_host(); web_ui_host.has_value())
        return IsolationKey::WebUI { *web_ui_host };
    if (auto const& extension_uuid = document.extension_uuid(); extension_uuid.has_value())
        return IsolationKey::Extension { *extension_uuid };

    if (document.is_sandboxed_with_content())
        return IsolationKey::SandboxedOrigin { precursor.value_or(origin) };

    if (url.scheme() == "file"sv || origin.is_opaque_file_origin() || (!origin.is_opaque() && origin.is_file_origin()))
        return IsolationKey::LocalFiles {};

    if (!origin.is_opaque()) {
        if (document.relevant_global_object().agent().agent_cluster_is_origin_keyed())
            return origin;
        return URL::Site::obtain(origin);
    }

    if (creator.has_value() && creator->isolation_key.has_value() && !is_for_a_web_ui_or_extension(*creator->isolation_key))
        return creator->isolation_key->owner;

    // NB: An opaque origin doesn't tell us whether its creator was sandboxed.
    if (!precursor.has_value() || (creator.has_value() && creator->origin.is_opaque()))
        return origin;
    return URL::Site::obtain(*precursor);
}

Optional<IsolationKey> IsolationKey::for_document(CanonicalDocument const& document, Optional<DocumentCreator> const& creator)
{
    auto owner = owner_for_document(document, creator);
    if (!owner.has_value())
        return {};

    auto const& agent = document.relevant_global_object().agent();
    bool const is_cross_origin_isolated = agent.agent_cluster_cross_origin_isolation_mode() != Web::HTML::CrossOriginIsolationMode::None;
    return IsolationKey { owner.release_value(), is_cross_origin_isolated };
}

bool IsolationKey::allows_hosting(Optional<IsolationKey> const& key_of_process, CanonicalDocument const& document)
{
    auto const& key = document.isolation_key();
    if (key.has_value() && key_of_process.has_value())
        return key == key_of_process;
    if (key.has_value())
        return !key->is_privileged();
    // NB: The only unkeyed document a privileged process can host is about:blank.
    return !key_of_process.has_value() || !key_of_process->is_privileged() || Web::HTML::url_matches_about_blank(document.creation_url());
}

Optional<Utf16String> IsolationKey::site_for_image_decoder() const
{
    if (auto const* site = owner.get_pointer<URL::Site>())
        return Utf16String::from_utf8(site->serialize());
    if (auto const* origin = owner.get_pointer<URL::Origin>())
        return URL::Site::serialize_for_partitioning(*origin);
    if (owner.has<LocalFiles>())
        return "file://"_utf16;
    return {};
}

bool IsolationKey::is_privileged() const
{
    return may_read_local_files() || is_for_a_web_ui_or_extension(*this);
}

bool IsolationKey::may_read_local_files() const
{
    if (auto const* sandboxed = owner.get_pointer<SandboxedOrigin>())
        return sandboxed->origin.is_file_origin();
    return owner.has<LocalFiles>();
}

}
