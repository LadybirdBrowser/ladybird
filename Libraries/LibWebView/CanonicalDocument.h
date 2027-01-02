/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/HashTable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibHTTP/HeaderList.h>
#include <LibURL/Origin.h>
#include <LibURL/URL.h>
#include <LibWebCommon/DOM/AncestorOrigins.h>
#include <LibWebCommon/HTML/CrossOrigin/OpenerPolicy.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/EmbedderPolicy.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/PermissionsPolicy/PermissionsPolicy.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/IsolationKey.h>
#include <LibWebView/PageCoverHold.h>

namespace WebView {

// https://dom.spec.whatwg.org/#concept-document
class WEBVIEW_API CanonicalDocument final
    : public RefCounted<CanonicalDocument>
    , public Weakable<CanonicalDocument> {
public:
    enum class IsInitialAboutBlank : bool {
        No,
        Yes,
    };

    static NonnullRefPtr<CanonicalDocument> create(Web::HTML::CrossProcessId id, URL::URL creation_url, URL::Origin, NonnullRefPtr<CanonicalBrowsingContext>, NonnullRefPtr<CanonicalWindow>, Web::HTML::SandboxingFlagSet active_sandboxing_flag_set, IsInitialAboutBlank);

    ~CanonicalDocument();

    Web::HTML::CrossProcessId id() const { return m_id; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    URL::URL const& creation_url() const { return m_creation_url; }

    Vector<URL::URL> const& favicon_redirect_sources() const { return m_favicon_redirect_sources; }
    void set_favicon_redirect_sources(Vector<URL::URL> sources) { m_favicon_redirect_sources = move(sources); }

    // https://dom.spec.whatwg.org/#concept-document-origin
    URL::Origin const& origin() const { return m_origin; }
    void set_origin_for_testing(URL::Origin origin) { m_origin = move(origin); }

    // https://html.spec.whatwg.org/multipage/document-sequences.html#concept-document-bc
    CanonicalBrowsingContext& browsing_context() const { return m_browsing_context; }

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
    CanonicalWindow& relevant_global_object() const { return m_relevant_global_object; }

    // https://html.spec.whatwg.org/multipage/browsers.html#active-sandboxing-flag-set
    Web::HTML::SandboxingFlagSet active_sandboxing_flag_set() const { return m_active_sandboxing_flag_set; }

    // https://html.spec.whatwg.org/multipage/browsing-the-web.html#snapshotting-source-snapshot-params
    // allows downloading: false if sourceDocument's active sandboxing flag set has the sandboxed downloads browsing
    //                     context flag set; otherwise true
    bool allows_downloading() const { return !has_flag(m_active_sandboxing_flag_set, Web::HTML::SandboxingFlagSet::SandboxedDownloads); }

    // https://html.spec.whatwg.org/multipage/dom.html#is-initial-about:blank
    bool is_initial_about_blank() const { return m_is_initial_about_blank == IsInitialAboutBlank::Yes; }

    // https://html.spec.whatwg.org/multipage/dom.html#concept-document-coop
    Web::HTML::OpenerPolicy const& opener_policy() const { return m_opener_policy; }
    void set_opener_policy(Web::HTML::OpenerPolicy opener_policy) { m_opener_policy = move(opener_policy); }

    // https://html.spec.whatwg.org/multipage/browsers.html#policy-container-embedder-policy
    // The embedder policy of the document's policy container.
    Web::HTML::EmbedderPolicy const& embedder_policy() const { return m_embedder_policy; }
    void set_embedder_policy(Web::HTML::EmbedderPolicy embedder_policy) { m_embedder_policy = move(embedder_policy); }

    Web::HTML::SandboxingFlagSet csp_derived_sandboxing_flags() const { return m_csp_derived_sandboxing_flags; }
    void set_csp_derived_sandboxing_flags(Web::HTML::SandboxingFlagSet flags) { m_csp_derived_sandboxing_flags = flags; }

    // https://html.spec.whatwg.org/multipage/dom.html#concept-document-permissions-policy
    Web::PermissionsPolicy::PermissionsPolicy const& permissions_policy() const { return m_permissions_policy; }
    void set_permissions_policy(Web::PermissionsPolicy::PermissionsPolicy permissions_policy) { m_permissions_policy = move(permissions_policy); }
    bool is_allowed_to_use(Web::PermissionsPolicy::PolicyControlledFeature) const;

    // https://html.spec.whatwg.org/multipage/dom.html#concept-document-internal-ancestor-origin-objects-list
    Vector<URL::Origin> const& internal_ancestor_origin_objects_list() const { return m_internal_ancestor_origin_objects_list; }
    void set_internal_ancestor_origin_objects_list(Vector<URL::Origin> list) { m_internal_ancestor_origin_objects_list = move(list); }
    Web::DOM::ContainerDocumentOrigins origins_as_container_document() const { return { m_origin, m_internal_ancestor_origin_objects_list }; }

    // https://html.spec.whatwg.org/multipage/dom.html#completely-loaded
    bool is_completely_loaded() const { return m_completely_loaded; }
    void set_completely_loaded() { m_completely_loaded = true; }
    bool has_dispatched_dom_content_loaded() const { return m_has_dispatched_dom_content_loaded; }
    void set_has_dispatched_dom_content_loaded() { m_has_dispatched_dom_content_loaded = true; }
    // Whether extensions were told that the document completely loaded, which they are once, as it is active.
    bool extensions_were_told_of_completion() const { return m_extensions_were_told_of_completion; }
    void set_extensions_were_told_of_completion() { m_extensions_were_told_of_completion = true; }
    // The URL updates of an initial about:blank document that came before extensions were told of its load, which they
    // are told of right after it. Only the first few are kept, as a page could make any number of them.
    struct URLUpdateBeforeCompletion {
        URL::URL url;
        bool is_fragment { false };
    };
    void keep_url_update_before_completion(URLUpdateBeforeCompletion update)
    {
        if (m_url_updates_before_completion.size() < 16)
            m_url_updates_before_completion.append(move(update));
    }
    Vector<URLUpdateBeforeCompletion> take_url_updates_before_completion() { return move(m_url_updates_before_completion); }

    // https://w3c.github.io/pointerlock/#dom-element-requestpointerlock
    // Whether the document has previously released a successful pointer lock with exitPointerLock(), and has not
    // locked the pointer since. It may then lock the pointer again without a transient activation.
    bool has_released_pointer_lock() const { return m_has_released_pointer_lock; }
    void set_has_released_pointer_lock(bool released) { m_has_released_pointer_lock = released; }

    // https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-counter
    // NB: Nonzero from when unload a document and its descendants starts for the document until the task that unloads
    //     it is queued, or until another page hosting it has unloaded it.
    u32 unload_counter() const { return m_unload_counter; }
    void increment_unload_counter() { ++m_unload_counter; }
    void decrement_unload_counter()
    {
        VERIFY(m_unload_counter > 0);
        --m_unload_counter;
    }

    // The origin of the top-level document of this document's browsing context, or nothing if that browsing context has
    // been discarded.
    Optional<URL::Origin> top_level_origin() const;

    RefPtr<WebContentPage> const& host() const { return m_host; }
    void set_host(RefPtr<WebContentPage>);

    RefPtr<PartitionedRequestServerClient> const& navigation_client() const { return m_navigation_client; }
    void set_navigation_client(RefPtr<PartitionedRequestServerClient>);

    void set_page_cover_hold(RefPtr<PageCoverHold> hold) { m_page_cover_hold = move(hold); }

    bool is_top_level() const;

    // The navigable whose active document this is, or which this is awaiting activation in, or null.
    CanonicalNavigable* navigable() const;
    void set_navigable(Badge<CanonicalNavigable>, CanonicalNavigable*);

    URL::Origin site_for_cookies() const;

    // Whether this top-level document may be hosted by one process with the tabs of its origin. A cross-origin isolated
    // document may not. Other opener policies only keep cross-origin windows away.
    bool may_share_a_process_with_tabs_of_its_origin() const;

    Optional<IsolationKey> const& isolation_key() const { return m_isolation_key; }
    void determine_isolation_key(Optional<DocumentCreator> const& creator) { m_isolation_key = IsolationKey::for_document(*this, creator); }
    DocumentCreator as_creator() const { return { m_origin, m_isolation_key }; }

    // The host of the WebUI the document displays, if it was created from the about: URL of a page with a channel to
    // the UI process.
    Optional<String> const& web_ui_host() const { return m_web_ui_host; }

    // Whether the document has content, and an opaque origin because it is sandboxed. An about:blank document has no
    // content, and only its initiator can script it.
    bool is_sandboxed_with_content() const;
    // Whether the browser made the document's content, as it does for an error page or the PDF viewer.
    bool is_the_browsers_own() const { return m_is_the_browsers_own; }
    void set_is_the_browsers_own() { m_is_the_browsers_own = true; }

    // The response that the document was loaded from, if it was.
    u16 response_status() const { return m_response_status; }
    RefPtr<HTTP::HeaderList const> const& response_headers() const { return m_response_headers; }
    void set_response(u16 status, NonnullRefPtr<HTTP::HeaderList const> headers)
    {
        m_response_status = status;
        m_response_headers = move(headers);
    }

    bool is_of_saved_page() const { return m_is_of_saved_page; }
    void set_is_of_saved_page() { m_is_of_saved_page = true; }

    // The UUID of the WebExtension whose page this is, if its origin is that of an extension: a document created from
    // one of its URLs, or one that inherited the origin of such a document.
    Optional<String> const& extension_uuid() const { return m_extension_uuid; }

    // The serial of the last extension that had loaded as the document got its content scripts, or as it was created if
    // it got none from the browser, so that no extension that loaded later counts its scripts as its own.
    u64 extension_load_serial() const { return m_extension_load_serial; }
    // The load serials of the extensions whose content scripts the document got from the browser, if it got any.
    Optional<HashTable<u64>> const& extensions_with_content_scripts() const { return m_extensions_with_content_scripts; }
    void did_get_content_scripts(HashTable<u64> extensions_with_content_scripts);

    // The load serials of the extensions that put scripts into the document as they ran.
    HashTable<u64> const& extensions_with_injected_scripts() const { return m_extensions_with_injected_scripts; }
    void did_get_injected_script(u64 extension_load_serial) { m_extensions_with_injected_scripts.set(extension_load_serial); }

    void make_active();

private:
    CanonicalDocument(Web::HTML::CrossProcessId id, URL::URL creation_url, URL::Origin, NonnullRefPtr<CanonicalBrowsingContext>, NonnullRefPtr<CanonicalWindow>, Web::HTML::SandboxingFlagSet active_sandboxing_flag_set, IsInitialAboutBlank);

    Web::HTML::CrossProcessId m_id;
    URL::URL m_creation_url;
    Vector<URL::URL> m_favicon_redirect_sources;
    URL::Origin m_origin;
    NonnullRefPtr<CanonicalBrowsingContext> m_browsing_context;
    WeakPtr<CanonicalNavigable> m_navigable;
    NonnullRefPtr<CanonicalWindow> m_relevant_global_object;
    Web::HTML::SandboxingFlagSet m_active_sandboxing_flag_set {};
    Web::HTML::SandboxingFlagSet m_csp_derived_sandboxing_flags {};
    IsInitialAboutBlank m_is_initial_about_blank { IsInitialAboutBlank::No };
    bool m_has_released_pointer_lock { false };
    Web::HTML::OpenerPolicy m_opener_policy;
    Web::HTML::EmbedderPolicy m_embedder_policy;
    Web::PermissionsPolicy::PermissionsPolicy m_permissions_policy { Web::PermissionsPolicy::PermissionsPolicy::empty_permissions_policy() };
    Vector<URL::Origin> m_internal_ancestor_origin_objects_list;
    bool m_completely_loaded { false };
    bool m_has_dispatched_dom_content_loaded { false };
    bool m_extensions_were_told_of_completion { false };
    Vector<URLUpdateBeforeCompletion> m_url_updates_before_completion;
    u32 m_unload_counter { 0 };
    Optional<IsolationKey> m_isolation_key;
    bool m_is_the_browsers_own { false };
    u16 m_response_status { 0 };
    RefPtr<HTTP::HeaderList const> m_response_headers;
    bool m_is_of_saved_page { false };
    Optional<String> m_web_ui_host;
    Optional<String> m_extension_uuid;
    u64 m_extension_load_serial { 0 };
    Optional<HashTable<u64>> m_extensions_with_content_scripts;
    HashTable<u64> m_extensions_with_injected_scripts;
    RefPtr<WebContentPage> m_host;
    RefPtr<PartitionedRequestServerClient> m_navigation_client;
    RefPtr<PageCoverHold> m_page_cover_hold;
};

}
