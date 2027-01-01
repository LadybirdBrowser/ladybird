/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CompositorContextNesting.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

static Optional<Web::CompositorContextId> context_of(CanonicalTraversable const& tab, CanonicalNavigable const& navigable, RefPtr<WebContentPage>& host)
{
    auto const& state = navigable.hosted_state();
    if (!state.has_value() || !state->compositor_context_id.has_value())
        return {};
    host = tab.page_hosting(navigable);
    if (!host || !host->client().owns_compositor_context(*state->compositor_context_id))
        return {};
    return state->compositor_context_id;
}

void CompositorContextNesting::frame_may_have_moved(CanonicalNavigable const& navigable)
{
    if (!Application::is_initialized())
        return;
    auto& context_nesting = Application::the().compositor_context_nesting();
    auto const& tab = navigable.top_level_traversable();
    // A frame's move changes its own nesting, and that of each frame directly inside it.
    context_nesting.nest(tab, navigable);
    for (auto const& child : navigable.children())
        context_nesting.nest(tab, *child);
}

void CompositorContextNesting::frames_will_be_removed(CanonicalNavigable const& navigable)
{
    if (!Application::is_initialized())
        return;
    auto& context_nesting = Application::the().compositor_context_nesting();
    auto tab_id = navigable.top_level_traversable().id();
    auto nestings = context_nesting.m_nestings_of_tab.find(tab_id);
    if (nestings == context_nesting.m_nestings_of_tab.end())
        return;
    navigable.for_each_in_inclusive_subtree([&](CanonicalNavigable const& frame) {
        if (auto nesting = nestings->value.take(frame.id()); nesting.has_value())
            context_nesting.send_nesting(nesting->context_id, {});
        return IterationDecision::Continue;
    });
    if (nestings->value.is_empty())
        context_nesting.m_nestings_of_tab.remove(tab_id);
}

// Only the frames of the active document are nested.
void CompositorContextNesting::nest(CanonicalTraversable const& tab, CanonicalNavigable const& frame)
{
    Optional<Nesting> nesting;
    if (auto const* parent = frame.parent(); parent && frame.container_document() == &parent->active_document()) {
        RefPtr<WebContentPage> frame_host;
        RefPtr<WebContentPage> parent_host;
        auto context = context_of(tab, frame, frame_host);
        auto parent_context = context_of(tab, *parent, parent_host);
        if (context.has_value() && parent_context.has_value() && frame_host != parent_host)
            nesting = Nesting { *context, *parent_context };
    }

    auto nestings = m_nestings_of_tab.find(tab.id());
    Optional<Nesting> previous;
    if (nestings != m_nestings_of_tab.end()) {
        if (auto it = nestings->value.find(frame.id()); it != nestings->value.end())
            previous = it->value;
    }
    if (previous.has_value() && (!nesting.has_value() || previous->context_id != nesting->context_id))
        send_nesting(previous->context_id, {});
    if (!nesting.has_value()) {
        if (nestings != m_nestings_of_tab.end()) {
            nestings->value.remove(frame.id());
            if (nestings->value.is_empty())
                m_nestings_of_tab.remove(tab.id());
        }
        return;
    }
    if (!previous.has_value() || previous->context_id != nesting->context_id || previous->parent_context_id != nesting->parent_context_id)
        send_nesting(nesting->context_id, nesting->parent_context_id);
    m_nestings_of_tab.ensure(tab.id()).set(frame.id(), *nesting);
}

void CompositorContextNesting::send_nesting(Web::CompositorContextId context_id, Optional<Web::CompositorContextId> parent_context_id)
{
    if (on_nest_for_testing)
        on_nest_for_testing(context_id, parent_context_id);
    Application::the().nest_compositor_context(context_id, parent_context_id);
}

size_t CompositorContextNesting::nesting_count() const
{
    size_t count = 0;
    for (auto const& [tab_id, nestings] : m_nestings_of_tab)
        count += nestings.size();
    return count;
}

// A new compositor knows of no nesting, and a context that was destroyed there took its parent and the contexts nested
// in it along. The contexts are created there anew before this, on the same connection.
void CompositorContextNesting::nest_contexts_made_anew()
{
    for (auto const& [tab_id, nestings] : m_nestings_of_tab) {
        for (auto const& [frame_id, nesting] : nestings)
            send_nesting(nesting.context_id, nesting.parent_context_id);
    }
}

}
