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

Optional<IsolationKey> IsolationKey::for_document(CanonicalDocument const& document, Optional<URL::Origin> const& creator_origin, Optional<IsolationKey> const& key_of_creators_process)
{
    // NB: An about:blank document can inherit a site's or a file's origin.
    auto const& url = document.creation_url();
    auto const& origin = document.origin();
    auto precursor = origin.precursor_origin();
    if (origin.is_opaque() && !precursor.has_value() && (Web::HTML::url_matches_about_blank(url) || url == URL::about_error()))
        return {};

    if (auto const& web_ui_host = document.web_ui_host(); web_ui_host.has_value())
        return IsolationKey { WebUI { *web_ui_host } };
    if (auto const& extension_uuid = document.extension_uuid(); extension_uuid.has_value())
        return IsolationKey { Extension { *extension_uuid } };

    if (document.is_sandboxed_with_content())
        return IsolationKey { SandboxedOrigin { precursor.value_or(origin) } };

    if (document.is_local_file_content() || origin.is_opaque_file_origin() || (!origin.is_opaque() && origin.is_file_origin()))
        return IsolationKey { LocalFiles {} };

    if (!origin.is_opaque()) {
        if (document.relevant_global_object().agent().agent_cluster_is_origin_keyed())
            return IsolationKey { origin };
        return IsolationKey { URL::Site::obtain(origin) };
    }

    if (key_of_creators_process.has_value() && !is_for_a_web_ui_or_extension(*key_of_creators_process))
        return key_of_creators_process;

    // NB: An opaque origin doesn't tell us whether its creator was sandboxed.
    if (!precursor.has_value() || (creator_origin.has_value() && creator_origin->is_opaque()))
        return IsolationKey { origin };
    return IsolationKey { URL::Site::obtain(*precursor) };
}

bool IsolationKey::allows_hosting(Optional<IsolationKey> const& key_of_process, CanonicalDocument const& document)
{
    auto const& key = document.isolation_key();
    if (key.has_value() && key_of_process.has_value())
        return key == key_of_process;
    // NB: Privileged documents and others never share a process, but for about:blank documents, which are empty.
    if (key.has_value())
        return !key->is_privileged();
    return !key_of_process.has_value() || !key_of_process->is_privileged() || Web::HTML::url_matches_about_blank(document.creation_url());
}

bool IsolationKey::is_privileged() const
{
    if (auto const* sandboxed = owner.get_pointer<SandboxedOrigin>(); sandboxed && sandboxed->origin.is_file_origin())
        return true;
    return owner.has<LocalFiles>() || is_for_a_web_ui_or_extension(*this);
}

}
