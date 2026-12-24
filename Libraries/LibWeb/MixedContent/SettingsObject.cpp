/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MixedContent/SettingsObject.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>

namespace Web::MixedContent {

// https://w3c.github.io/webappsec-mixed-content/#categorize-settings-object
ProhibitsMixedSecurityContexts does_settings_prohibit_mixed_security_contexts(HTML::EnvironmentSettingsObject& settings)
{
    // 1. If settings’ origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
    // INTEROP: The origin of a WebExtension is potentially trustworthy, but as in other browsers, which restrict the
    //          requests of https: pages only, it does not prohibit mixed security contexts by itself. An extension
    //          such as a user script manager makes requests for http: URLs from its pages, on behalf of its scripts.
    //          A page of an extension that is framed by a potentially trustworthy page is still restricted below,
    //          and so are its workers, which have no ancestors of their own to tell.
    auto origin = settings.origin();
    auto is_origin_of_an_extension = !origin.is_opaque() && URL::is_extension_scheme(origin.scheme().value_or({}));
    if (!is_origin_of_an_extension
        && SecureContexts::is_origin_potentially_trustworthy(origin) == SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        return ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;
    if (auto const* worker_settings = as_if<HTML::WorkerEnvironmentSettingsObject>(settings); worker_settings && is_origin_of_an_extension)
        return worker_settings->outside_settings_prohibits_mixed_security_contexts();

    // 2. If settings’ global object is a window, then:
    if (auto* window = as_if<HTML::Window>(settings.global_object_impl())) {
        // 1. Set document to settings’ global object's associated Document.
        auto const& document = window->associated_document();

        // 2. For each navigable navigable in document’s ancestor navigables:
        for (auto const& navigable : document.ancestor_navigables()) {
            // 1. If navigable’s active document's origin is a potentially trustworthy origin, then return "Prohibits Mixed Security Contexts".
            if (SecureContexts::is_origin_potentially_trustworthy(*navigable->active_document_origin()) == SecureContexts::Trustworthiness::PotentiallyTrustworthy)
                return ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts;
        }
    }

    // 3. Return "Does Not Restrict Mixed Security Contexts".
    return ProhibitsMixedSecurityContexts::DoesNotRestrictMixedSecurityContexts;
}

}
