/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/ReplicatedNavigableState.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/WebContentClient.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/browsers.html#determining-the-creation-sandboxing-flags
Web::HTML::SandboxingFlagSet determine_the_creation_sandboxing_flags(CanonicalBrowsingContext const& browsing_context, Optional<CanonicalNavigableContainer const&> embedder)
{
    // To determine the creation sandboxing flags for a browsing context browsing context, given null or an element
    // embedder, return the union of the flags that are present in the following sandboxing flag sets:

    // - If embedder is null, then: the flags set on browsing context's popup sandboxing flag set.
    if (!embedder.has_value())
        return browsing_context.popup_sandboxing_flag_set();

    // - If embedder is an element, then: the flags set on embedder's iframe sandboxing flag set.
    // - If embedder is an element, then: the flags set on embedder's node document's active sandboxing flag set.
    return embedder->element.iframe_sandboxing_flag_set | embedder->node_document->active_sandboxing_flag_set();
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-browsing-context
CanonicalBrowsingContext::BrowsingContextAndDocument CanonicalBrowsingContext::create_a_new_browsing_context_and_document(CanonicalDocument const* creator, Optional<CanonicalNavigableContainer const&> embedder, CanonicalBrowsingContextGroup& group, Web::HTML::CrossProcessId document_id, Optional<Web::HTML::EnvironmentId> environment_id, Optional<URL::Origin> given_origin, Web::HTML::SandboxingFlagSet popup_sandboxing_flags)
{
    // 1. Let browsingContext be a new browsing context.
    auto browsing_context = adopt_ref(*new CanonicalBrowsingContext);
    if (embedder.has_value())
        browsing_context->m_top_level_browsing_context = creator->browsing_context().top_level_browsing_context();

    // AD-HOC: Set before the sandboxing flags below are determined. See https://github.com/whatwg/html/issues/13334
    browsing_context->set_popup_sandboxing_flag_set(popup_sandboxing_flags);

    // 3. Let creatorOrigin be null.
    Optional<URL::Origin> creator_origin;

    // 5. If creator is non-null:
    if (creator) {
        // 1. Set creatorOrigin to creator's origin.
        creator_origin = creator->origin();

        // 3. Set browsingContext's virtual browsing context group ID to creator's browsing context's top-level browsing context's virtual browsing context group ID.
        browsing_context->m_virtual_browsing_context_group_id = creator->browsing_context().top_level_browsing_context().virtual_browsing_context_group_id();
    }

    // 6. Let sandboxFlags be the result of determining the creation sandboxing flags given browsingContext and embedder.
    auto sandbox_flags = determine_the_creation_sandboxing_flags(browsing_context, embedder);

    // 7. Let origin be the result of determining the origin given about:blank, sandboxFlags, and creatorOrigin.
    // NB: An origin determined earlier, by the UI process for a traversable's first document or by a process creating
    //     the document before the UI process hears of it, is taken when determining the origin could have given it:
    //     creatorOrigin, or a new opaque origin that no document holds. Only its identity is taken: the rest of the
    //     origin is what determining the origin gave here, since the process that sent it may be compromised.
    // FIXME: Every origin a WebContent process sends can carry an opaque origin's type and precursor origin that the
    //        UI process never gave it, and is_same_origin() only compares nonces. Resolve such origins against the
    //        origins the UI process has given that process, instead of checking them at each place that takes one.
    auto about_blank = URL::about_blank();
    auto is_a_new_opaque_origin = has_flag(sandbox_flags, Web::HTML::SandboxingFlagSet::SandboxedOrigin) || !creator_origin.has_value();
    auto origin = Web::HTML::determine_the_origin(about_blank, sandbox_flags, move(creator_origin));
    if (given_origin.has_value() && is_a_new_opaque_origin && given_origin->is_opaque() && !CanonicalTraversable::is_origin_held_by_a_document(*given_origin)) {
        VERIFY(origin.is_opaque());
        auto opaque_data = origin.opaque_data();
        opaque_data.nonce = given_origin->opaque_data().nonce;
        origin = URL::Origin { move(opaque_data) };
    }
    // NB: Otherwise, a given origin that could have been determined is creatorOrigin, which origin already is.

    // 8. Let permissionsPolicy be the result of creating a permissions policy given embedder and origin.
    // NB: embedder's node document is creator, and the process holding embedder reports its container policy.
    Optional<Web::PermissionsPolicy::NavigableContainerPolicyInputs> container;
    if (embedder.has_value())
        container.emplace(creator->permissions_policy(), creator->origin(), embedder->element.container_policy);
    auto permissions_policy = Web::PermissionsPolicy::create_a_permissions_policy_for_a_navigable(container, origin);

    // 9. Let agent be the result of obtaining a similar-origin window agent given origin, group, and false.
    auto agent = group.obtain_similar_origin_window_agent(origin, false);

    // 10. Let realm execution context be the result of creating a new realm given agent and the following customizations:
    //     - For the global object, create a new Window object.
    //     - For the global this binding, use browsingContext's WindowProxy object.
    // NB: The realm is in the process creating the document, which hosts agent once it holds the document.
    auto window = CanonicalWindow::create(agent);

    // 11. Let topLevelCreationURL be the return value of running these steps:
    //     1. If embedder is non-null, then return embedder's relevant settings object's top-level creation URL.
    //     2. If creator is non-null, then return creator's relevant settings object's top-level creation URL.
    //     3. Return about:blank.
    // AD-HOC: A popup does not take its creator's top-level creation URL: https://github.com/whatwg/html/pull/13110
    // NB: An embedder's relevant settings object is that of its node document, which is creator.
    auto top_level_creation_url = embedder.has_value() ? creator->relevant_global_object().relevant_settings_object().top_level_creation_url().value() : about_blank;

    // 13. Set up a window environment settings object with about:blank, realm execution context, null,
    //     topLevelCreationURL, and topLevelOrigin.
    window->set_up_a_window_environment_settings_object(move(environment_id), move(top_level_creation_url));

    // https://w3c.github.io/ServiceWorker/#control-and-use-window-client
    // When a window client is created in the process of a browsing context creation:
    // If the browsing context's initial active document's origin is an opaque origin, the window client's active
    // service worker is set to null. Otherwise, it is set to the creator document's service worker client's active
    // service worker.
    if (creator && !origin.is_opaque())
        (void)ServiceWorkerRegistry::client_inherits_active_service_worker(window->relevant_settings_object().id(), creator->relevant_global_object().relevant_settings_object().id());

    // 15. Let document be a new Document, with:
    //     origin: origin
    //     browsing context: browsingContext
    //     permissions policy: permissionsPolicy
    //     active sandboxing flag set: sandboxFlags
    //     is initial about:blank: true
    auto document = CanonicalDocument::create(document_id, URL::about_blank(), origin, browsing_context, window, sandbox_flags, CanonicalDocument::IsInitialAboutBlank::Yes);
    document->set_permissions_policy(move(permissions_policy));

    // 16. Let iframeReferrerPolicy be the result of determining the iframe element referrer policy given embedder.
    // NB: The process holding embedder reports that policy with its container state.
    if (embedder.has_value())
        document->set_iframe_referrer_policy(embedder->element.iframe_referrer_policy);

    // 19. If creator is non-null:
    //     2. Set document's policy container to a clone of creator's policy container.
    //     3. If creator's origin is same origin with creator's relevant settings object's top-level origin, then set
    //        document's opener policy to creator's browsing context's top-level browsing context's active document's
    //        opener policy.
    // NB: The UI process holds the embedder policy of a document's policy container. creator is fully active, so its
    //     relevant settings object's top-level origin is its top-level browsing context's active document's origin.
    if (creator) {
        document->set_embedder_policy(creator->embedder_policy());

        auto top_level_document = creator->browsing_context().top_level_browsing_context().active_document();
        if (creator->origin().is_same_origin(top_level_document->origin()))
            document->set_opener_policy(top_level_document->opener_policy());
    }

    // 23. Make active document.
    document->make_active();

    // 24. Completely finish loading document.
    document->set_completely_loaded();

    // 25. Return browsingContext and document.
    return { browsing_context, document };
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-top-level-browsing-context
// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-browsing-context-group-and-document
CanonicalBrowsingContext::BrowsingContextAndDocument CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document(Web::HTML::CrossProcessId document_id, Optional<URL::Origin> given_origin, Optional<Web::HTML::EnvironmentId> environment_id, Web::HTML::SandboxingFlagSet popup_sandboxing_flags)
{
    // NB: A group is kept alive by the browsing contexts in its browsing context set, so creating a new browsing context
    //     group and document is folded in here, where the browsing context holding the group is returned.

    // 1. Let group be a new browsing context group.
    auto group = CanonicalBrowsingContextGroup::create();

    // 2. Append group to the user agent's browsing context group set.
    CanonicalBrowsingContextGroup::append_to_user_agent_browsing_context_group_set(*group);

    // 3. Let browsingContext and document be the result of creating a new browsing context and document with null, null, and group.
    auto browsing_context_and_document = create_a_new_browsing_context_and_document(nullptr, {}, *group, document_id, move(environment_id), move(given_origin), popup_sandboxing_flags);

    // 4. Append browsingContext to group.
    group->append(*browsing_context_and_document.browsing_context);

    // 5. Return group and document.
    // 2. Return group's browsing context set[0] and document.
    return browsing_context_and_document;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-auxiliary-browsing-context
CanonicalBrowsingContext::BrowsingContextAndDocument CanonicalBrowsingContext::create_a_new_auxiliary_browsing_context_and_document(CanonicalNavigable& opener, Web::HTML::CrossProcessId document_id, Web::HTML::SandboxingFlagSet popup_sandboxing_flags)
{
    // 1. Let openerTopLevelBrowsingContext be opener's top-level traversable's active browsing context.
    auto& opener_top_level_browsing_context = opener.top_level_traversable().active_browsing_context();

    // 2. Let group be openerTopLevelBrowsingContext's group.
    auto group = opener_top_level_browsing_context.group();

    // 3. Assert: group is non-null, as navigating invokes this directly.
    VERIFY(group);

    // 4. Let browsingContext and document be the result of creating a new browsing context and document with opener's active document, null, and group.
    auto browsing_context_and_document = create_a_new_browsing_context_and_document(&opener.active_document(), {}, *group, document_id, {}, {}, popup_sandboxing_flags);

    // 5. Set browsingContext's is auxiliary to true.
    browsing_context_and_document.browsing_context->m_is_auxiliary = true;

    // 6. Append browsingContext to group.
    group->append(*browsing_context_and_document.browsing_context);

    // 7. Set browsingContext's opener browsing context to opener.
    browsing_context_and_document.browsing_context->m_opener_browsing_context = opener.active_browsing_context();

    // 8. Set browsingContext's virtual browsing context group ID to openerTopLevelBrowsingContext's virtual browsing context group ID.
    browsing_context_and_document.browsing_context->m_virtual_browsing_context_group_id = opener_top_level_browsing_context.virtual_browsing_context_group_id();

    // 9. Set browsingContext's opener origin at creation to opener's active document's origin.
    browsing_context_and_document.browsing_context->m_opener_origin_at_creation = opener.active_document().origin();

    // 10. Return browsingContext and document.
    return browsing_context_and_document;
}

CanonicalBrowsingContext::~CanonicalBrowsingContext()
{
    remove();
}

void CanonicalBrowsingContext::remove()
{
    if (m_group)
        m_group->remove(*this);
}

NonnullRefPtr<CanonicalDocument> CanonicalBrowsingContext::active_document() const
{
    return *m_active_document.strong_ref();
}

void CanonicalBrowsingContext::set_active_document(Badge<CanonicalDocument>, CanonicalDocument& document)
{
    m_active_document = document;
}

CanonicalWindow& CanonicalBrowsingContext::active_window() const
{
    VERIFY(m_window_proxy_window);
    return *m_window_proxy_window.ptr();
}

void CanonicalBrowsingContext::set_active_window(Badge<CanonicalDocument>, CanonicalWindow& window)
{
    m_window_proxy_window = window;
}

CanonicalBrowsingContext& CanonicalBrowsingContext::top_level_browsing_context()
{
    if (m_top_level_browsing_context)
        return *m_top_level_browsing_context;
    return *this;
}

RefPtr<CanonicalBrowsingContext> CanonicalBrowsingContext::opener_browsing_context() const
{
    if (!m_opener_browsing_context || m_opener_browsing_context->has_been_discarded())
        return nullptr;
    return m_opener_browsing_context;
}

void CanonicalBrowsingContext::set_opener_browsing_context(RefPtr<CanonicalBrowsingContext> opener)
{
    m_opener_browsing_context = opener;
}

RefPtr<CanonicalBrowsingContextGroup> CanonicalBrowsingContext::group() const
{
    return m_group;
}

void CanonicalBrowsingContext::set_group(Badge<CanonicalBrowsingContextGroup>, CanonicalBrowsingContextGroup* group)
{
    m_group = group;
}

}
