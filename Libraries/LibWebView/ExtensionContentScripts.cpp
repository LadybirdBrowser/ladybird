/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionContentScripts {

// NB: An about:blank or about:srcdoc frame inherits its origin from its parent, if the origin is the same.
// FIXME: Match a top-level about:blank document against the URL of the document that it inherits its origin from.
static Optional<URL::URL> principal_url_of(CanonicalNavigable const& navigable, URL::Origin const& origin)
{
    auto const* parent = navigable.parent();
    if (parent && !origin.is_opaque() && parent->active_document().origin().is_same_origin(origin))
        return parent->active_document_url();
    return {};
}

// Whether the extensions may put anything into the document that the page hosts. Nothing goes into the documents of
// private sessions, or into an error page or the PDF viewer, which are the browser's own.
static bool may_put_content_into(WebContentPage const& page, CanonicalDocument const& document)
{
    return page.client().is_private() == IsPrivate::No && !document.is_the_browsers_own();
}

void add_to_population(WebContentPage& page, CanonicalDocument const* populated_document, Web::HTML::NavigationPopulation& population)
{
    if (!population.document.has_value() || !populated_document || populated_document->id() != population.document->initialization.document_id)
        return;
    auto& document = *population.document;
    if (!may_put_content_into(page, *populated_document))
        return;
    auto const& extensions = Application::extension_registry().extensions();
    if (extensions.is_empty())
        return;
    auto navigable = page.traversable().find(population.navigable_id);
    if (!navigable.has_value())
        return;

    auto& initialization = document.initialization;
    auto principal_url = principal_url_of(*navigable, initialization.origin);
    for (auto const& extension : extensions) {
        if (auto scripts = extension->content_scripts_of_document(initialization.creation_url, principal_url, !navigable->parent()); scripts.has_value())
            initialization.content_scripts.append(scripts.release_value());
    }
}

// NB: The document has the content scripts that matched the URL it was created with, so that URL decides.
bool run_in(Extension const& extension, WebContentPage const& page, CanonicalNavigable const& navigable)
{
    auto const& document = navigable.active_document();
    if (!may_put_content_into(page, document))
        return false;
    return extension.content_scripts_run_in_document(document.creation_url(), principal_url_of(navigable, document.origin()), !navigable.parent());
}

void for_each_document(Extension const& extension, Function<void(WebContentPage&, CanonicalNavigable const&)> const& callback)
{
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.is_open() || client.is_private() == IsPrivate::Yes)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            // NB: A page that is not open never answers, and one that closed has no traversable.
            if (!page.is_open() || !page.has_traversable())
                return IterationDecision::Continue;
            page.for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& navigable) {
                if (run_in(extension, page, navigable))
                    callback(page, navigable);
                return IterationDecision::Continue;
            });
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

}
