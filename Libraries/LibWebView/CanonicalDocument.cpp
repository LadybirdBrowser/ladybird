/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/ExtensionScheme.h>
#include <LibURL/Site.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/Extension.h>
#include <LibWebView/PartitionedRequestServerClient.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebUI.h>

namespace WebView {

NonnullRefPtr<CanonicalDocument> CanonicalDocument::create(Web::HTML::CrossProcessId id, URL::URL creation_url, URL::Origin origin, NonnullRefPtr<CanonicalBrowsingContext> browsing_context, NonnullRefPtr<CanonicalWindow> relevant_global_object, Web::HTML::SandboxingFlagSet active_sandboxing_flag_set, IsInitialAboutBlank is_initial_about_blank)
{
    auto document = adopt_ref(*new CanonicalDocument(id, move(creation_url), move(origin), move(browsing_context), move(relevant_global_object), active_sandboxing_flag_set, is_initial_about_blank));

    // https://html.spec.whatwg.org/multipage/document-lifecycle.html#initialise-the-document-object
    // 10. Set window's associated Document to document.
    // AD-HOC: Make a window reused from an initial about:blank keep the about:blank as its associated Document until
    //         this document is made active, since the navigation creating this document can be abandoned before this
    //         document is made active. That leaves the about:blank active, and the origin of the about:blank's window's
    //         relevant settings object is then the origin of the window's associated Document. Blink, WebKit, and Gecko
    //         all hand a reused window over to the new document only when the new document commits: WebKit in
    //         DocumentWriter::begin() (takeDOMWindowFrom()), Gecko in nsGlobalWindowOuter::SetNewDocument(), and Blink
    //         in DocumentLoader::CommitNavigation() (ShouldReuseDOMWindow()).
    if (!document->m_relevant_global_object->has_associated_document())
        document->m_relevant_global_object->set_associated_document({}, document);
    return document;
}

CanonicalDocument::CanonicalDocument(Web::HTML::CrossProcessId id, URL::URL creation_url, URL::Origin origin, NonnullRefPtr<CanonicalBrowsingContext> browsing_context, NonnullRefPtr<CanonicalWindow> relevant_global_object, Web::HTML::SandboxingFlagSet active_sandboxing_flag_set, IsInitialAboutBlank is_initial_about_blank)
    : m_id(id)
    , m_creation_url(move(creation_url))
    , m_origin(move(origin))
    , m_browsing_context(move(browsing_context))
    , m_relevant_global_object(move(relevant_global_object))
    , m_active_sandboxing_flag_set(active_sandboxing_flag_set)
    , m_is_initial_about_blank(is_initial_about_blank)
    , m_extension_load_serial(Extension::last_load_serial())
{
    if (m_creation_url.scheme() == "about"sv && m_creation_url.path_segment_count() == 1) {
        if (auto page = WebUI::page_for_host(m_creation_url.path_segments().first()); page.has_value() && page->type != WebUI::PageType::Static)
            m_web_ui_host = MUST(String::from_utf8(page->host));
    }
    if (!m_origin.is_opaque() && URL::is_extension_scheme(m_origin.scheme().value_or({})))
        m_extension_uuid = m_origin.host().serialize();
}

CanonicalDocument::~CanonicalDocument() = default;

bool CanonicalDocument::is_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature feature) const
{
    return Web::PermissionsPolicy::check_permissions_policy(m_permissions_policy, feature, m_origin, m_origin) == Web::PermissionsPolicy::FeatureValue::Enabled;
}

Optional<URL::Origin> CanonicalDocument::top_level_origin() const
{
    auto& top_level_browsing_context = m_browsing_context->top_level_browsing_context();

    // NB: A top-level document is not yet its browsing context's active document when it is placed in a process.
    if (&top_level_browsing_context == m_browsing_context.ptr())
        return m_origin;
    if (top_level_browsing_context.has_been_discarded())
        return {};
    return top_level_browsing_context.active_document()->origin();
}

bool CanonicalDocument::is_top_level() const
{
    return &m_browsing_context->top_level_browsing_context() == m_browsing_context.ptr();
}

CanonicalNavigable* CanonicalDocument::navigable() const
{
    return m_navigable.ptr();
}

void CanonicalDocument::set_navigable(Badge<CanonicalNavigable>, CanonicalNavigable* navigable)
{
    m_navigable = navigable;
}

// https://datatracker.ietf.org/doc/html/draft-ietf-httpbis-rfc6265bis-22#document-requests
URL::Origin CanonicalDocument::site_for_cookies() const
{
    // NB: The URL of a document only changes to one of the same origin.
    auto origin_for_cookies = [](CanonicalDocument const& document) {
        if (has_flag(document.active_sandboxing_flag_set(), Web::HTML::SandboxingFlagSet::SandboxedOrigin))
            return document.creation_url().origin();
        return document.origin();
    };

    // NB: A document whose navigable is gone has no ancestors left to compare, and gets the stricter answer.
    auto const* navigable = this->navigable();
    if (!navigable)
        return URL::Origin::create_opaque();

    // NB: This document may be awaiting activation, and stands in for its navigable's active document.
    auto active_document_of = [&](CanonicalNavigable const& item) -> CanonicalDocument const& {
        return &item == navigable ? *this : item.active_document();
    };

    // 1. Let top-document be the active document in document's navigable's top-level traversable.
    auto const& top_document = active_document_of(navigable->top_level_traversable());

    // 2. Let top-origin be the origin of top-document's URI if top-document's sandboxed origin browsing context flag
    //    is set, and top-document's origin otherwise.
    auto top_origin = origin_for_cookies(top_document);

    // 3. Let documents be a list consisting of the active documents of document's inclusive ancestor navigables.
    // 4. For each item in documents:
    for (auto const* ancestor = navigable; ancestor; ancestor = ancestor->parent()) {
        // 1. Let origin be the origin of item's URI if item's sandboxed origin browsing context flag is set, and
        //    item's origin otherwise.
        // 2. If origin is not same-site with top-origin, return an origin set to an opaque origin.
        if (!origin_for_cookies(active_document_of(*ancestor)).is_same_site(top_origin))
            return URL::Origin::create_opaque();
    }

    // 5. Return top-origin.
    return top_origin;
}

bool CanonicalDocument::may_share_a_process_with_tabs_of_its_origin() const
{
    if (!is_top_level() || m_origin.is_opaque() || m_web_ui_host.has_value() || m_is_local_file_content)
        return false;

    auto const& scheme = m_origin.scheme();
    if (!scheme.has_value() || !scheme->is_one_of("http"sv, "https"sv))
        return false;

    auto const& agent = m_relevant_global_object->agent();
    return agent.agent_cluster_cross_origin_isolation_mode() == Web::HTML::CrossOriginIsolationMode::None
        && m_opener_policy.value != Web::HTML::OpenerPolicyValue::SameOriginPlusCOEP;
}

void CanonicalDocument::set_host(RefPtr<WebContentPage> host)
{
    m_host = move(host);
    if (m_host) {
        m_relevant_global_object->agent().set_hosting_process_if_unset(m_host->client());
        // The process makes the document's requests through the RequestServer of the document's top-level site.
        m_host->client().request_server_site_bindings().bind_sites_of(*this);
        if (auto site = URL::Site::serialize_for_partitioning(m_origin); site.has_value())
            m_host->client().did_host_document_of_site(site.release_value());
        m_host->client().note_hosted_document(*this);
    } else {
        m_navigation_client = nullptr;
    }
}

void CanonicalDocument::set_navigation_client(RefPtr<PartitionedRequestServerClient> client)
{
    m_navigation_client = move(client);
}

// NB: Only a navigation the UI process admitted to a file: URL creates a document from one.
void CanonicalDocument::determine_whether_it_is_local_file_content(BlobURLStore const* blob_url_store, URL::Origin const& resource_origin)
{
    m_is_local_file_content = m_creation_url.scheme() == "file"sv
        || (m_creation_url.scheme() == "blob"sv
            && blob_url_store
            && blob_url_store->is_entry_of_local_file_content(Utf16String::from_utf8(m_creation_url.serialize(URL::ExcludeFragment::Yes)), resource_origin));
}

void CanonicalDocument::determine_isolation_key(Optional<URL::Origin> const& creator_origin, WebContentClient const* creators_process)
{
    auto key_of_creators_process = creators_process ? creators_process->isolation_key() : Optional<IsolationKey> {};
    m_isolation_key = IsolationKey::for_document(*this, creator_origin, key_of_creators_process);
}

bool CanonicalDocument::is_sandboxed_with_content() const
{
    return m_origin.is_opaque()
        && has_flag(m_active_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedOrigin)
        && !Web::HTML::url_matches_about_blank(m_creation_url);
}

Optional<URL::Origin> CanonicalDocument::sandboxed_document_precursor() const
{
    if (!is_sandboxed_with_content())
        return {};
    return m_origin.precursor_origin();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#make-active
void CanonicalDocument::did_get_content_scripts(HashTable<u64> extensions_with_content_scripts)
{
    m_extension_load_serial = Extension::last_load_serial();
    m_extensions_with_content_scripts = move(extensions_with_content_scripts);
}

void CanonicalDocument::make_active()
{
    // 1. Let window be document's relevant global object.
    auto& window = relevant_global_object();

    // 2. Set document's browsing context's active document to document.
    m_browsing_context->set_active_document({}, *this);

    // 3. Set document's browsing context's WindowProxy's [[Window]] internal slot value to window.
    m_browsing_context->set_active_window({}, window);

    // 4. Set window's relevant settings object's execution ready flag.
    // NB: The process hosting the document sets it.

    // AD-HOC: Make a window reused from an initial about:blank take this document as its associated Document only now
    //         that this document is made active. See create().
    window.set_associated_document({}, *this);
}

}
