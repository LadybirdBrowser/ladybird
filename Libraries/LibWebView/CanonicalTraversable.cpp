/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Find.h>
#include <AK/NeverDestroyed.h>
#include <AK/NumericLimits.h>
#include <AK/StringBuilder.h>
#include <AK/TemporaryChange.h>
#include <LibCore/EventLoop.h>
#include <LibURL/Site.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalBrowsingContext.h>
#include <LibWebView/CanonicalBrowsingContextGroup.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/ExtensionWebNavigation.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebDriverBiDi.h>

namespace WebView {

struct HistoryOperation : public Weakable<HistoryOperation> {
    AK_ALLOC_WITH_KMALLOC;

    // A traversal from the browser's UI, to the step selected at its queue position.
    struct BrowserTraversal {
        i32 target_step { 0 };
        bool check_for_cancelation { false };
        Function<void()> on_ready;
    };

    struct NavigableCreation {
        Web::HTML::CrossProcessId navigable_id;
    };

    struct NavigableDestruction { };

    struct TraversableClose {
        bool steps_started { false };
        Optional<Web::PageId> unloading_page;
        RefPtr<ResponsivenessWatch> responsiveness_watch;
    };

    using Parameters = FlattenVariant<Web::HistoryOperationParameters, Variant<BrowserTraversal, NavigableCreation, NavigableDestruction, TraversableClose>>;

    HistoryOperation(Web::HTML::CrossProcessId operation_id, Parameters parameters, u64 sequence_number, RefPtr<WebContentPage> requesting_page = {}, RefPtr<CanonicalSessionHistoryEntry> target_entry = {})
        : operation_id(operation_id)
        , parameters(move(parameters))
        , target_entry(move(target_entry))
        , requesting_page(move(requesting_page))
        , sequence_number(sequence_number)
    {
    }

    Web::HTML::CrossProcessId operation_id;
    Parameters parameters;
    // The entry synchronous navigation steps finalize, a created navigable's initial entry, or the reloaded entry.
    RefPtr<CanonicalSessionHistoryEntry> target_entry;
    Optional<CanonicalTraversable::ReloadRequest> reload_request;
    Optional<CanonicalTraversable::PausedTraversal> resumed_traversal;
    // Jobs resolve their endpoints at dispatch. The requesting page owns the process-local operation state.
    RefPtr<WebContentPage> requesting_page;
    // The document the initiator's source snapshot named when the operation was accepted.
    Optional<WebContentPage::SourceOfNavigation> source;
    Vector<NonnullRefPtr<WebContentPage>> completion_endpoints;
    u64 sequence_number;
    Optional<Web::HTML::CrossProcessId> beforeunload_check_id;
    // The view is showing a load for the top-level document this operation has yet to activate.
    bool has_unactivated_load { false };

    ChangingNavigable* pending_changing_job(Web::HTML::CrossProcessId navigable_id) const
    {
        auto* changing_navigable = algorithm ? algorithm->changing_navigable(navigable_id) : nullptr;
        return changing_navigable && changing_navigable->has_pending_job() ? changing_navigable : nullptr;
    }

    OwnPtr<ApplyHistoryStep> algorithm;
    RefPtr<Core::Promise<Empty>> queue_promise;

    bool is_close() const { return parameters.has<TraversableClose>(); }
    TraversableClose& close() { return parameters.get<TraversableClose>(); }
    bool is_browser_traversal() const { return parameters.has<BrowserTraversal>(); }
    BrowserTraversal& browser_traversal() { return parameters.get<BrowserTraversal>(); }
    BrowserTraversal const& browser_traversal() const { return parameters.get<BrowserTraversal>(); }
    bool is_reload() const { return parameters.has<Web::ReloadHistoryOperationParameters>(); }
    bool is_script_traversal() const { return parameters.has<Web::TraverseByDeltaHistoryOperationParameters>() || parameters.has<Web::NavigationAPITraverseHistoryOperationParameters>(); }
};

// https://html.spec.whatwg.org/multipage/document-sequences.html#top-level-traversable-set
static Vector<NonnullOwnPtr<CanonicalTraversable>>& user_agent_top_level_traversable_set()
{
    static NeverDestroyed<Vector<NonnullOwnPtr<CanonicalTraversable>>> set;
    return *set;
}

CanonicalTraversable::CanonicalTraversable(Web::HTML::CrossProcessId id, NonnullRefPtr<CanonicalSessionHistoryEntry> initial_history_entry)
    : CanonicalNavigable(id)
    , m_session_history(move(initial_history_entry))
    , m_session_storage(StorageJar::create())
{
}

void CanonicalTraversable::clone_session_storage_from(CanonicalTraversable const& other)
{
    // https://storage.spec.whatwg.org/#legacy-clone-a-traversable-storage-shed
    // 1. For each key → shelf of A's storage shed:
    //    1. Let newShelf be the result of running create a storage shelf with "session".
    //    2. Set newShelf's bucket map["default"]'s bottle map["sessionStorage"]'s map to a clone of
    //       shelf's bucket map["default"]'s bottle map["sessionStorage"]'s map.
    //    3. Set B's storage shed[key] to newShelf.
    m_session_storage->clone_from(*other.m_session_storage);
}

// https://html.spec.whatwg.org/multipage/interaction.html#system-visibility-state
void CanonicalTraversable::set_system_visibility_state(Web::HTML::VisibilityState visibility_state)
{
    if (m_system_visibility_state == visibility_state)
        return;
    m_system_visibility_state = visibility_state;
    for_each_hosting_page([&](WebContentPage& page) {
        page.async_set_system_visibility_state(visibility_state);
        page.client().did_change_visibility_of_a_tab();
    });

    // When a user agent determines that the system visibility state for
    // traversable navigable traversable has changed to newState, it must run the following steps:

    // 1. Let navigables be the inclusive descendant navigables of traversable's active document.
    // 2. For each navigable of navigables:
    for_each_in_inclusive_subtree([&](CanonicalNavigable& navigable) {
        // 1. Let document be navigable's active document.
        // 2. Queue a global task on the user interaction task source given document's relevant global object
        //    to update the visibility state of document with newState.
        // NB: The page hosting document runs the task.
        if (auto const& host = navigable.active_document().host())
            host->async_update_visibility_state(navigable.id(), visibility_state);
        return IterationDecision::Continue;
    });
}

// https://html.spec.whatwg.org/multipage/interaction.html#system-focus
void CanonicalTraversable::set_has_system_focus(bool has_system_focus, RefPtr<WebContentPage> requesting_page)
{
    m_has_system_focus = has_system_focus;

    if (has_system_focus) {
        auto focused_navigable = m_focused_navigable_id.has_value() ? find(*m_focused_navigable_id) : Optional<CanonicalNavigable&> {};
        if (focused_navigable.has_value())
            focused_navigable->did_gain_focus();
        else
            did_gain_focus();
    }

    // https://w3c.github.io/pointerlock/#requirements
    // Pointer lock must be exited if the pointer-lock target becomes disconnected, or the user agent, window, or tab
    // loses focus.
    if (!has_system_focus) {
        if (auto view = this->view(); view.has_value())
            view->exit_pointer_lock();
    }

    // NB: Every page holding part of the tab answers for the traversable's system focus. A page asking for the change
    //     made it when it asked.
    for_each_hosting_page([&](WebContentPage& page) {
        if (page != requesting_page)
            page.async_set_has_focus(has_system_focus);
    });
}

// https://html.spec.whatwg.org/multipage/interaction.html#user-attention
bool CanonicalTraversable::has_user_attention() const
{
    // A top-level traversable has user attention when its system visibility state is "visible", and it either has
    // system focus or user agent widgets directly related to it can receive keyboard input channeled from the
    // operating system.
    // FIXME: Also give the traversable user attention while a user agent widget related to it, such as the location bar,
    //        can receive keyboard input.
    return m_system_visibility_state == Web::HTML::VisibilityState::Visible && m_has_system_focus;
}

void CanonicalTraversable::set_focused_navigable(CanonicalNavigable& navigable, WebContentPage& requesting_page)
{
    if (m_focused_navigable_id == navigable.id())
        return;
    m_focused_navigable_id = navigable.id();
    if (m_has_system_focus)
        navigable.did_gain_focus();

    // The page that moved focus ran the focus update steps for the documents it hosts. The other pages run them for
    // theirs.
    for_each_hosting_page([&](WebContentPage& page) {
        if (&page != &requesting_page)
            page.async_set_focused_navigable(navigable.id());
    });
}

// The page keyboard and text input go to.
RefPtr<WebContentPage> CanonicalTraversable::focused_navigable_host() const
{
    if (m_focused_navigable_id.has_value()) {
        if (auto navigable = find(*m_focused_navigable_id); navigable.has_value()) {
            if (auto page = page_hosting(*navigable); page && page->is_open())
                return page;
        }
    }
    return page_hosting(*this);
}

// The origin, in the view's viewport, of the viewport of the local root holding the focused navigable in its page.
Web::DevicePixelPoint CanonicalTraversable::focused_navigable_host_offset() const
{
    if (!m_focused_navigable_id.has_value())
        return {};
    auto navigable = find(*m_focused_navigable_id);
    if (!navigable.has_value())
        return {};
    return local_root_offset(*navigable);
}

// The origin, in the view's viewport, of the viewport of the local root holding the navigable in its page.
Web::DevicePixelPoint CanonicalTraversable::local_root_offset(CanonicalNavigable const& navigable) const
{
    Web::DevicePixelPoint offset;
    for (auto const* ancestor = &navigable; ancestor; ancestor = ancestor->parent()) {
        if (ancestor->has_remote_host() && ancestor->viewport_rect().has_value())
            offset.translate_by(ancestor->viewport_rect()->location());
    }
    return offset;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
void CanonicalTraversable::insert(NonnullRefPtr<WebContentPage> reporting_page, CanonicalNavigable& parent, Web::HTML::CrossProcessId frame_id, CanonicalNavigableContainer container, Web::HTML::HostedNavigableState hosted_state, NonnullRefPtr<CanonicalSessionHistoryEntry> active_session_history_entry, NonnullRefPtr<CanonicalDocument> document, Web::HTML::CrossProcessId operation_id)
{
    VERIFY(!find(frame_id).has_value());

    document->set_host(reporting_page);
    active_session_history_entry->document_state->document = move(document);

    // 7. Let navigable be a new navigable.
    auto navigable = make<CanonicalNavigable>(frame_id, move(container));

    // 8. Initialize the navigable navigable given documentState and parentNavigable.
    navigable->set_current_session_history_entry(active_session_history_entry);
    navigable->set_active_session_history_entry(move(active_session_history_entry));

    auto& navigable_ref = parent.append_child(move(navigable));
    navigable_ref.set_hosted_state(move(hosted_state));
    m_navigable_index.set(navigable_ref.id(), navigable_ref.make_weak_ptr());

    for_each_page_representing(navigable_ref, [&](WebContentPage& page) {
        page.async_insert_remote_navigable({ .id = navigable_ref.id(), .parent_id = parent.id(), .replicated_state = *navigable_ref.replicated_state() });
    });

    // 10. Let historyEntry be navigable's active session history entry.
    NonnullRefPtr history_entry = *navigable_ref.active_session_history_entry();

    // 11. Let traversable be parentNavigable's traversable navigable.
    // 12. Append the following session history traversal steps to traversable:
    auto operation = make<HistoryOperation>(operation_id, HistoryOperation::NavigableCreation { frame_id }, next_sequence_number(), move(reporting_page), move(history_entry));

    // AD-HOC: When restoring a child from session history, the traversal populates its existing entry. Cancel the
    //         navigation started by the container before it fetches anything.
    if (m_session_history.get_the_target_history_entry(navigable_ref, m_session_history.current_step()))
        navigable_ref.set_ongoing_navigation_to_traversal(operation_id);
    enqueue_history_operation(move(operation));

    // 13. Invoke WebDriver BiDi navigable created with traversable.
    // NB: This means the navigable that was created.
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->navigable_created(navigable_ref);
}

// INTEROP: Reloading rebuilds child frames from the new document instead of restoring their previous entries.
void CanonicalTraversable::adopt_nested_history_for_created_child(CanonicalNavigable const& parent, CanonicalDocument const& container_document, Web::HTML::CrossProcessId child_navigable_id)
{
    if (container_document.is_completely_loaded())
        return;
    RefPtr<CanonicalDocumentState> document_state;
    parent.for_each_populated_document_state([&](CanonicalDocumentState& populated_document_state) {
        if (populated_document_state.populated_document == &container_document)
            document_state = populated_document_state;
    });
    if (!document_state && &parent.active_document() == &container_document)
        document_state = parent.active_session_history_entry()->document_state;
    if (!document_state)
        return;

    size_t position = 0;
    for (auto const& child : parent.children()) {
        if (child->container_document() == &container_document)
            ++position;
    }
    auto nested_histories = m_session_history.nested_histories(*document_state);
    if (position >= nested_histories.size() || find(nested_histories[position].id).has_value())
        return;
    m_session_history.set_nested_history_id(*document_state, nested_histories[position].id, child_navigable_id);
}

Vector<Web::HTML::RemoteNavigableDescriptor> CanonicalTraversable::remote_navigable_graph() const
{
    Vector<Web::HTML::RemoteNavigableDescriptor> graph;
    for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        VERIFY(navigable.replicated_state().has_value());
        graph.append({
            .id = navigable.id(),
            .parent_id = navigable.parent() ? Optional<Web::HTML::CrossProcessId> { navigable.parent()->id() } : Optional<Web::HTML::CrossProcessId> {},
            .replicated_state = *navigable.replicated_state(),
        });
        return IterationDecision::Continue;
    });
    return graph;
}

void CanonicalTraversable::for_each_hosting_page(Function<void(WebContentPage&)> const& callback) const
{
    Vector<NonnullRefPtr<WebContentPage>> pages;
    auto visit = [&](WebContentPage& page) {
        if (!page.is_open() || any_of(pages, [&](auto const& visited) { return visited.ptr() == &page; }))
            return;
        pages.append(page);
        callback(page);
    };
    if (auto page = display_page(); page)
        visit(*page);
    for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        // The page hosting a navigable's document holds the tab's graph, and a page chosen to host its next document
        // from the moment it is chosen.
        if (auto const& host = navigable.active_document().host())
            visit(*host);
        navigable.for_each_pending_host(visit);
        return IterationDecision::Continue;
    });
    for (auto const& page : m_representing_pages)
        visit(page);
}

CanonicalTraversable* CanonicalTraversable::traversable_containing(Web::HTML::CrossProcessId navigable_id)
{
    CanonicalTraversable* traversable = nullptr;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (!view.traversable().find(navigable_id).has_value())
            return IterationDecision::Continue;
        traversable = &view.traversable();
        return IterationDecision::Break;
    });
    return traversable;
}

CanonicalNavigable* CanonicalTraversable::navigable_with_active_browsing_context(CanonicalBrowsingContext const& browsing_context)
{
    CanonicalNavigable* result = nullptr;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        view.traversable().for_each_in_inclusive_subtree([&](CanonicalNavigable& navigable) {
            if (&navigable.active_browsing_context() != &browsing_context)
                return IterationDecision::Continue;
            result = &navigable;
            return IterationDecision::Break;
        });
        return result ? IterationDecision::Break : IterationDecision::Continue;
    });
    return result;
}

// A process holding part of a tab holds every tab of the tab's browsing context group, in pages hosting none of
// them, so that a document here finds the group's navigables by target name and reaches an opener's WindowProxy.
void CanonicalTraversable::represent_group_in(WebContentClient& client)
{
    auto group = active_browsing_context().group();
    if (!group)
        return;
    for (auto* top_level_browsing_context : group->browsing_context_set()) {
        auto* navigable = navigable_with_active_browsing_context(*top_level_browsing_context);
        if (!navigable)
            continue;
        auto& traversable = navigable->top_level_traversable();
        if (client.page_for_traversable(traversable))
            continue;
        auto page_id = Application::the().allocate_page_id();
        client.async_create_representing_page(page_id, traversable.remote_navigable_graph());
        auto page = client.register_embedded_page(page_id, traversable);
        page->view().send_tab_state(page);
        traversable.m_representing_pages.append(move(page));
    }
}

// Every process holding part of a tab of the group holds the tab that joined it.
void CanonicalTraversable::represent_group_everywhere()
{
    auto group = active_browsing_context().group();
    if (!group)
        return;
    Vector<NonnullRefPtr<WebContentClient>> clients;
    for (auto* top_level_browsing_context : group->browsing_context_set()) {
        auto* navigable = navigable_with_active_browsing_context(*top_level_browsing_context);
        if (!navigable)
            continue;
        navigable->top_level_traversable().for_each_hosting_page([&](WebContentPage& page) {
            if (!any_of(clients, [&](auto const& client) { return client.ptr() == &page.client(); }))
                clients.append(page.client());
        });
    }
    for (auto& client : clients)
        represent_group_in(*client);
}

void CanonicalTraversable::did_switch_browsing_context_group()
{
    for (auto& page : Vector { m_representing_pages })
        release_page_if_unused(page);

    Vector<NonnullRefPtr<WebContentClient>> clients;
    for_each_hosting_page([&](WebContentPage& page) {
        if (!any_of(clients, [&](auto const& client) { return client.ptr() == &page.client(); }))
            clients.append(page.client());
    });
    for (auto& client : clients)
        client->release_unneeded_representing_pages();

    represent_group_everywhere();
}

void CanonicalTraversable::forget_representing_page(WebContentPage& page)
{
    m_representing_pages.remove_all_matching([&](auto const& representing_page) { return representing_page.ptr() == &page; });
}

void CanonicalTraversable::discard_representing_pages()
{
    for (auto& page : exchange(m_representing_pages, {})) {
        if (page->is_open())
            page->discard();
    }
}

void CanonicalTraversable::for_each_page_representing(CanonicalNavigable const& navigable, Function<void(WebContentPage&)> const& callback) const
{
    for_each_hosting_page([&](WebContentPage& page) {
        if (represents(navigable, page))
            callback(page);
    });
}

bool CanonicalTraversable::represents(CanonicalNavigable const& navigable, WebContentPage const& page) const
{
    if (hosts(navigable, page))
        return false;
    // The view's page holds the traversable's node from the moment it displays the tab.
    if (&navigable == this)
        return display_page().ptr() != &page;
    if (auto const* container_document = navigable.container_document(); container_document && container_document->host() == &page)
        return true;
    auto const& parent = *navigable.parent();
    if (hosts(parent, page) || parent.pending_host_matches(page) || (&parent == this && display_page().ptr() == &page))
        return false;
    return represents(parent, page);
}

bool CanonicalTraversable::hosts(CanonicalNavigable const& navigable, WebContentPage const& page) const
{
    if (auto const& host = navigable.active_document().host())
        return host == &page;
    return page_hosting(navigable) == &page;
}

bool CanonicalTraversable::page_hosts_any(WebContentPage const& page) const
{
    bool hosts_any = false;
    for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        if (hosts(navigable, page) || navigable.pending_host_matches(page)) {
            hosts_any = true;
            return IterationDecision::Break;
        }
        return IterationDecision::Continue;
    });
    return hosts_any;
}

void CanonicalTraversable::stop_hosting_in_page(CanonicalNavigable& navigable, NonnullRefPtr<WebContentPage> page)
{
    // The page retired the local navigable that displayed the document when it unloaded it. This is the state the
    // navigable's next document activated with.
    VERIFY(navigable.replicated_state().has_value());
    page->async_stop_hosting_navigable(navigable.id(), *navigable.replicated_state());

    if (!page_hosts_any(page)) {
        release_page_if_unused(move(page));
        return;
    }

    // The page represents the navigable's subtree from now on, which its next document's host reported while the
    // page hosted the displaced document.
    navigable.for_each_in_subtree([&](CanonicalNavigable const& descendant) {
        if (represents(descendant, page)) {
            VERIFY(descendant.replicated_state().has_value());
            page->async_insert_remote_navigable({ .id = descendant.id(), .parent_id = descendant.parent()->id(), .replicated_state = *descendant.replicated_state() });
        }
        return IterationDecision::Continue;
    });
}

void CanonicalTraversable::release_page_if_unused(NonnullRefPtr<WebContentPage> page)
{
    // A closed page has been let go of already, and the client of one whose process was lost can be gone, e.g. when
    // recovering from the crash abandons a history job that populated a document in the page.
    if (!page->is_open())
        return;
    if (page_hosts_any(page))
        return;
    if (auto* bidi = WebDriverBiDi::the())
        bidi->push_session_state_for_client(page->client());
    if (auto view = this->view(); view.has_value())
        view->did_release_page({});
    page->client().revoke_audio_playback(page->id());
    // A page left hosting none of the tab's documents goes on representing the tab to a process holding part of
    // another tab of its group, whose documents can hold the tab's WindowProxies.
    if (page->client().holds_part_of_a_tab_in_the_group_of(*this)) {
        if (!is_representing_page(page))
            m_representing_pages.append(page);
        return;
    }
    if (is_representing_page(page))
        forget_representing_page(page);
    page->discard();
    did_lose_page(page, WebContentProcessLost::No);
}

Optional<ViewImplementation&> CanonicalTraversable::view() const
{
    if (!m_view)
        return {};
    return *m_view;
}

void CanonicalTraversable::set_view(Badge<ViewImplementation>, ViewImplementation& view)
{
    m_view = &view;
}

RefPtr<WebContentPage> CanonicalTraversable::display_page() const
{
    // The tab is displayed by the page hosting the traversable's document, or by the page standing in for the document
    // a crashed process destroyed until a document activates.
    auto entry = active_session_history_entry();
    if (entry && entry->document_state->document && entry->document_state->document->host())
        return entry->document_state->document->host();
    return m_page_standing_in_for_lost_document;
}

void CanonicalTraversable::set_page_standing_in_for_lost_document(Badge<ViewImplementation>, NonnullRefPtr<WebContentPage> page)
{
    did_lose_active_document();
    m_page_standing_in_for_lost_document = move(page);
    if (auto* bidi = WebDriverBiDi::the())
        bidi->push_session_state_for_client(m_page_standing_in_for_lost_document->client());
    continue_navigations_waiting_for_handoff();
}

void CanonicalTraversable::did_activate_document_in(Badge<CanonicalNavigable>, WebContentPage& host)
{
    // The page that stood in for the lost document is done, unless the document activated in it.
    auto stand_in_page = move(m_page_standing_in_for_lost_document);
    if (stand_in_page && stand_in_page != &host && stand_in_page->is_open())
        stop_hosting_in_page(*this, stand_in_page.release_nonnull());
}

ErrorOr<NonnullRefPtr<WebContentPage>> CanonicalTraversable::obtain_page_to_host_traversable(RefPtr<WebContentClient> host)
{
    auto view = this->view();
    if (!view.has_value())
        return Error::from_string_literal("No view displays the traversable");
    auto display_page = this->display_page();
    if (host && display_page && display_page->is_open() && host == &display_page->client())
        return display_page.release_nonnull();

    auto current_entry = m_session_history.entry_descriptor(m_session_history.current_entry());
    auto page = TRY(obtain_page_for_navigable(*this, move(host), move(current_entry), view->is_private()));
    give_stand_in_its_opener(page);
    view->prepare_page_for_tab(page);
    return page;
}

ErrorOr<NonnullRefPtr<WebContentPage>> CanonicalTraversable::obtain_page_for_navigable(CanonicalNavigable& navigable, RefPtr<WebContentClient> host, Web::HTML::SessionHistoryEntryDescriptor current_entry, IsPrivate is_private)
{
    RefPtr<WebContentPage> page;
    if (host) {
        page = host->page_for_traversable(*this);
        if (page) {
            page->async_begin_hosting_navigable(navigable.id(), move(current_entry), system_visibility_state());
            return page.release_nonnull();
        }
        auto page_id = Application::the().allocate_page_id();
        host->async_create_embedded_page(page_id, remote_navigable_graph(), navigable.id(), move(current_entry), system_visibility_state());
        page = host->register_embedded_page(page_id, *this);
    } else {
        page = TRY(Application::the().open_page_for_navigable_in_new_process(navigable, move(current_entry), is_private));
    }

    represent_group_in(page->client());
    return page.release_nonnull();
}

Optional<CanonicalNavigable&> CanonicalTraversable::find(Web::HTML::CrossProcessId navigable_id)
{
    if (id() == navigable_id)
        return *this;

    auto navigable = m_navigable_index.get(navigable_id);
    if (!navigable.has_value() || !navigable.value())
        return {};

    return *navigable.value();
}

Optional<CanonicalNavigable const&> CanonicalTraversable::find(Web::HTML::CrossProcessId navigable_id) const
{
    if (id() == navigable_id)
        return *this;

    auto navigable = m_navigable_index.get(navigable_id);
    if (!navigable.has_value() || !navigable.value())
        return {};

    return *navigable.value();
}

void CanonicalTraversable::remove(CanonicalNavigable& navigable, Optional<Web::HTML::CrossProcessId> parent_document_state_id)
{
    VERIFY(&navigable != this);

    // https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
    if (parent_document_state_id.has_value()) {
        // 7. Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
        remove_nested_history(*navigable.parent(), *parent_document_state_id, navigable.id());

        // 8. Let traversable be container's node navigable's traversable navigable.
        // 9. Append the following session history traversal steps to traversable:
        auto operation_id = Application::the().allocate_ui_process_cross_process_id();
        enqueue_history_operation(make<HistoryOperation>(operation_id, HistoryOperation::NavigableDestruction {}, next_sequence_number()));
    }

    // 10. Invoke WebDriver BiDi navigable destroyed with navigable.
    // NB: Only the navigable whose container went away is destroyed, while the documents of its descendants are. It is
    //     reported before its descendants are removed, as it was. The navigables of a closing traversable go away with
    //     it, which reports its own destruction.
    if (auto* webdriver_bidi = WebDriverBiDi::the(); webdriver_bidi && !m_removing_navigable_descendants) {
        auto const& traversable_state = hosted_state();
        if (!traversable_state.has_value() || !traversable_state->is_closing)
            webdriver_bidi->navigable_destroyed(navigable);
        else
            webdriver_bidi->top_level_traversable_is_closing(*this);
    }

    {
        TemporaryChange removing_descendants { m_removing_navigable_descendants, true };
        while (!navigable.children().is_empty())
            remove(*navigable.children().last());
    }

    end_history_jobs(navigable);
    navigable.clear_ongoing_navigation();
    navigable.discard_pending_host();

    // The page hosting the navigable's document, when that is not the page holding its container, retires the
    // navigable's node when told, unloading the document if it still displays it; it holds the tab's graph without the
    // navigable from then on, or is released once it hosts nothing of the tab.
    RefPtr<WebContentPage> host = navigable.has_remote_host() ? &navigable.remote_host() : nullptr;
    if (host && host->is_open()) {
        VERIFY(navigable.replicated_state().has_value());
        host->async_stop_hosting_navigable(navigable.id(), *navigable.replicated_state());
    } else {
        host = nullptr;
    }

    // Every page holding the tab drops the navigable, but the page holding its container, which drops it on its own:
    // it reported the destruction, or the navigable is a child of a host on its way out.
    for_each_hosting_page([&](WebContentPage& page) {
        if (page == navigable.reporting_page())
            return;
        page.async_remove_remote_navigable(navigable.id());
    });
    remove_from_index(navigable);
    // The pages of the tab forget a destroyed focused navigable on their own.
    if (m_focused_navigable_id.has_value() && !find(*m_focused_navigable_id).has_value())
        m_focused_navigable_id.clear();

    auto reporting_page = navigable.reporting_page();
    auto* parent = navigable.parent();
    VERIFY(parent);
    (void)parent->remove_child(navigable);
    if (host)
        release_page_if_unused(*host);

    // Whether a process may capture audio depends on the documents it hosts.
    for (auto const& page : { host, reporting_page }) {
        if (page && page->is_open())
            page->client().update_capture_permissions();
    }
}

void CanonicalTraversable::remove_page(WebContentPage& page)
{
    forget_representing_page(page);

    // The final unload task destroys the traversable in the page we sent it to.
    m_history_operations.remove_all_matching([&](auto const&, auto const& operation) {
        return operation->is_close() && operation->close().unloading_page == page.id();
    });

    Vector<Web::HTML::CrossProcessId> reported_by_page;
    Vector<Web::HTML::CrossProcessId> hosted_by_page;
    Vector<Web::HTML::CrossProcessId> pending_in_page;
    for_each_in_subtree([&](CanonicalNavigable const& navigable) {
        if (navigable.reporting_page().ptr() == &page)
            reported_by_page.append(navigable.id());
        if (navigable.has_remote_host() && &navigable.remote_host() == &page)
            hosted_by_page.append(navigable.id());
        if (navigable.pending_host_matches(page))
            pending_in_page.append(navigable.id());
        return IterationDecision::Continue;
    });

    for (auto navigable_id : pending_in_page) {
        if (auto navigable = find(navigable_id); navigable.has_value())
            navigable->discard_pending_host(page);
    }

    // The documents the page hosted are destroyed, their child navigables first.
    for (auto navigable_id : reported_by_page) {
        if (auto navigable = find(navigable_id); navigable.has_value())
            remove(*navigable);
    }

    for (auto navigable_id : hosted_by_page) {
        if (auto navigable = find(navigable_id); navigable.has_value())
            stand_in_for_lost_document(*navigable);
    }
}

// NB: A navigable whose document another page hosts has a parent, whose document's page stands in for the lost one.
void CanonicalTraversable::stand_in_for_lost_document(CanonicalNavigable& navigable)
{
    auto reporting_page = navigable.reporting_page();
    navigable.hand_pending_webdriver_commands_to(*reporting_page);
    navigable.did_lose_active_document();
    if (auto state = navigable.replicated_state(); state.has_value())
        reporting_page->async_update_remote_navigable(navigable.id(), *state);
    // NB: The canonical session history can still lack the nested history of a newly created navigable.
    auto const* current_entry = m_session_history.get_the_target_history_entry(navigable, m_session_history.current_step());
    if (!current_entry)
        return;
    reporting_page->async_begin_hosting_navigable(navigable.id(), m_session_history.entry_descriptor(*current_entry), system_visibility_state());
}

// The page's process holds the opener's tab once it represents the tab's group.
void CanonicalTraversable::give_stand_in_its_opener(WebContentPage& page)
{
    if (auto state = replicated_state(); state.has_value() && state->opener_navigable_id.has_value())
        page.async_set_opener_of_navigable(id(), *state->opener_navigable_id);
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#destroy-a-document-and-its-descendants
// Remove any children left after unloading the document. Its nested histories are kept for future traversals.
void CanonicalTraversable::remove_child_navigables_of(CanonicalNavigable& navigable, CanonicalDocument const& document)
{
    Vector<Web::HTML::CrossProcessId> child_navigable_ids;
    for (auto const& child : navigable.children()) {
        if (child->container_document() == &document)
            child_navigable_ids.append(child->id());
    }
    for (auto child_navigable_id : child_navigable_ids) {
        if (auto child = find(child_navigable_id); child.has_value())
            remove(*child);
    }
}

void CanonicalTraversable::remove_from_index(CanonicalNavigable& navigable)
{
    CompositorContextNesting::frames_will_be_removed(navigable);
    navigable.for_each_in_inclusive_subtree([&](CanonicalNavigable& child) {
        m_navigable_index.remove(child.id());
        return IterationDecision::Continue;
    });
}

void CanonicalTraversable::session_history_changed()
{
    // The traversable's replicated state carries its session history entries's size.
    send_replicated_state();

    if (on_session_history_changed)
        on_session_history_changed();
}

Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> CanonicalTraversable::queued_same_document_session_history_entries(CanonicalNavigable const& navigable) const
{
    Vector<NonnullRefPtr<CanonicalSessionHistoryEntry>> entries;
    m_history_traversal_queue.for_each_synchronous_navigation_target_entry(navigable.id(), [&](CanonicalSessionHistoryEntry& entry) {
        entries.append(entry);
    });
    return entries;
}

ByteString CanonicalTraversable::queued_same_document_session_history_entries_for_debug() const
{
    StringBuilder builder;
    builder.append('[');
    bool first = true;
    for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        for (auto const& entry : queued_same_document_session_history_entries(navigable)) {
            if (!first)
                builder.append(", "sv);
            first = false;
            builder.appendff("{{navigable={}, url={}, document_state={}, navigation_id={}}}",
                navigable.id(), entry->url, entry->document_state->id, entry->navigation_api_id);
        }
        return IterationDecision::Continue;
    });
    builder.append(']');
    return builder.to_byte_string();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
// NB: This is a reload from the browser's UI. One by script fires the navigate event in the process hosting the active
//     document, which then asks for the reload history step.
void CanonicalTraversable::reload(BypassCache bypass_cache, Optional<Utf16String> navigation_id, Optional<Web::HTML::CrossProcessId> only_document)
{
    auto user_involvement = Web::HTML::UserNavigationInvolvement::BrowserUI;

    end_earlier_traversals();

    // NB: A reload from the browser's UI is the newest navigation. The navigation under way is abandoned, and the
    //     active document's load is no longer the one tracked.
    if (has_uncommitted_navigation())
        clear_ongoing_navigation();
    clear_active_document_load();

    // 2. Set navigable's active session history entry's document state's reload pending to true.
    // AD-HOC: Deferred to apply_the_reload_history_step().
    ReloadRequest reload_request {
        .document = {},
        .bypasses_cache = bypass_cache == BypassCache::Yes,
    };
    if (only_document.has_value())
        reload_request.document = ReloadRequest::Document { .id = *only_document, .entry_url = {} };

    // 3. Let traversable be navigable's traversable navigable.
    // 4. Append the following session history traversal steps to traversable:
    //    1. Apply the reload history step to traversable given userInvolvement.
    auto parameters = Web::ReloadHistoryOperationParameters {
        .navigable_id = id(),
        .entry = active_session_history_entry()->identity(),
        .navigation_api_state = {},
        .user_involvement = user_involvement,
    };
    auto operation_id = Application::the().allocate_ui_process_cross_process_id();
    if (navigation_id.has_value())
        m_reload_navigation_ids.set(operation_id, { navigation_id.release_value() });
    enqueue_history_operation(operation_id, parameters, {}, move(reload_request));
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#nav-stop
void CanonicalTraversable::stop_loading()
{
    // NB: The page runs all of these steps in one task, so it hears of the stop before step 2 ends its navigation.
    if (auto page = display_page(); page && page->is_open())
        page->async_stop_loading();

    // 1. Let document be navigable's active document.
    // 2. If document's unload counter is 0, and navigable's ongoing navigation is a navigation ID, then set the ongoing
    //    navigation for navigable to null.
    auto stopped_navigation = active_document().unload_counter() == 0 && has_uncommitted_navigation();
    if (stopped_navigation)
        clear_ongoing_navigation();
    else
        clear_active_document_load();

    // AD-HOC: A traversal still fetching its document is abandoned, so that the document does not replace the page after
    //         the user stopped the load.
    abandon_traversal_load();

    // AD-HOC: Navigations waiting for this navigable to change pages are canceled, so that none loads after the user
    //         stopped.
    cancel_navigations_waiting_for_handoff();

    // 3. Abort a document and its descendants given document.
    // NB: The page hosting document runs this step.

    if (auto view = this->view(); view.has_value())
        view->did_stop_loading({}, stopped_navigation);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-top-level-traversable
CanonicalTraversable& CanonicalTraversable::create_a_new_top_level_traversable(Web::HTML::CrossProcessId id, Optional<CanonicalNavigable&> opener, Web::HTML::SessionHistoryEntryDescriptor initial_history_entry, Web::HTML::CrossProcessId document_id, Optional<Web::HTML::EnvironmentId> environment_id, Web::HTML::SandboxingFlagSet popup_sandboxing_flags)
{
    // 1. Let document be null.
    RefPtr<CanonicalDocument> document;

    // 2. If opener is null, then set document to the second return value of creating a new top-level browsing context and document.
    if (!opener.has_value()) {
        document = CanonicalBrowsingContext::create_a_new_top_level_browsing_context_and_document(document_id, initial_history_entry.document_state.origin, move(environment_id), popup_sandboxing_flags).document;
    }
    // 3. Otherwise, set document to the second return value of creating a new auxiliary browsing context and document given opener.
    else {
        document = CanonicalBrowsingContext::create_a_new_auxiliary_browsing_context_and_document(*opener, document_id, popup_sandboxing_flags).document;
    }

    // 4. Let documentState be a new document state, with
    //    document: document
    //    initiator origin: null if opener is null; otherwise, document's origin
    //    origin: document's origin
    //    navigable target name: targetName
    //    about base URL: document's about base URL
    // NB: initialHistoryEntry carries targetName, document's about base URL, and the entry's navigation API key and ID.
    auto initiator = opener.has_value() ? Optional<DocumentCreator> { document->as_creator() } : Optional<DocumentCreator> {};
    auto history_entry = MUST(CanonicalSessionHistoryEntry::create_from_descriptor(initial_history_entry, move(initiator)));
    history_entry->document_state->document = document;
    history_entry->document_state->origin = document->origin();

    // 5. Let traversable be a new traversable navigable.
    // NB: Its session history entries start out as steps 7-9 leave them.
    auto traversable = make<CanonicalTraversable>(id, history_entry);

    // 6. Initialize the navigable traversable given documentState.
    traversable->set_current_session_history_entry(history_entry);
    traversable->set_active_session_history_entry(history_entry);
    // NB: The initial document is active from the traversable's creation, before a process hosts it.
    traversable->set_hosted_state({
        .active_document_is_fully_active = true,
        .is_closing = false,
        .delays_the_load_event_of_its_container = false,
        // The process hosting the traversable reports the compositor context it paints through.
        .compositor_context_id = {},
        .natural_size_of_active_document = {},
    });

    // 7. Let initialHistoryEntry be traversable's active session history entry.
    // 8. Set initialHistoryEntry's step to 0.
    // 9. Append initialHistoryEntry to traversable's session history entries.
    // NB: Done as traversable was created.

    // 10. If opener is non-null, then legacy-clone a traversable storage shed given opener's top-level traversable and traversable. [STORAGE]
    if (opener.has_value())
        traversable->clone_session_storage_from(opener->top_level_traversable());

    // 11. Append traversable to the user agent's top-level traversable set.
    auto& traversable_ref = *traversable;
    user_agent_top_level_traversable_set().append(move(traversable));

    // 12. Invoke WebDriver BiDi navigable created with traversable and openerNavigableForWebDriver.
    // NB: openerNavigableForWebDriver is the opener of a traversable that has one.
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->navigable_created(traversable_ref, opener);

    // 13. Return traversable.
    return traversable_ref;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-top-level-traversable
void CanonicalTraversable::remove_from_user_agent_top_level_traversable_set(CanonicalTraversable& traversable)
{
    // 5. Remove traversable from the user agent's top-level traversable set.
    // NB: The process hosting the traversable's document runs the other steps.
    user_agent_top_level_traversable_set().remove_first_matching([&](auto const& entry) { return entry.ptr() == &traversable; });
}

// The entry of navigable's session history entries that the process hosting navigable's active document names, or a
// same-document entry it created whose finalization is still queued.
RefPtr<CanonicalSessionHistoryEntry> CanonicalTraversable::session_history_entry_named(CanonicalNavigable const& navigable, Function<bool(CanonicalSessionHistoryEntry const&)> const& matches)
{
    VERIFY(&navigable.top_level_traversable() == this);

    // NB: A synchronous navigation's entry waits with the steps finalizing it before it is among navigable's session
    //     history entries.
    for (auto const& entry : queued_same_document_session_history_entries(navigable)) {
        if (matches(*entry))
            return entry;
    }
    // NB: Until its creation steps run, a new child navigable's active entry can be missing from session history.
    if (auto const& active_entry = navigable.active_session_history_entry(); active_entry && matches(*active_entry))
        return active_entry;
    auto entries = m_session_history.get_session_history_entries(navigable);
    if (!entries.has_value())
        return nullptr;
    for (auto const& entry : *entries) {
        if (matches(*entry))
            return entry;
    }
    return nullptr;
}

RefPtr<CanonicalSessionHistoryEntry> CanonicalTraversable::session_history_entry_named(CanonicalNavigable const& navigable, Web::HTML::SessionHistoryEntryIdentity const& entry_identity)
{
    return session_history_entry_named(navigable, [&](auto const& entry) { return entry.identity() == entry_identity; });
}

bool CanonicalTraversable::update_session_history_entry_navigation_api_state(CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryIdentity const& entry_identity, Web::HTML::StorageSerializationRecord navigation_api_state)
{
    auto entry = session_history_entry_named(navigable, entry_identity);
    if (!entry)
        return false;
    entry->navigation_api_state = move(navigation_api_state);
    session_history_changed();
    return true;
}

bool CanonicalTraversable::update_session_history_entry_scroll_restoration_mode(CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryIdentity const& entry_identity, Web::HTML::ScrollRestorationMode scroll_restoration_mode)
{
    auto entry = session_history_entry_named(navigable, entry_identity);
    if (!entry)
        return false;
    entry->scroll_restoration_mode = scroll_restoration_mode;
    session_history_changed();
    return true;
}

bool CanonicalTraversable::update_session_history_entry_persisted_state(CanonicalNavigable& navigable, Web::HTML::SessionHistoryEntryPersistedState const& persisted_state)
{
    auto entry = session_history_entry_named(navigable, persisted_state.entry_identity);
    if (!entry)
        return false;
    entry->scroll_position_data = persisted_state.scroll_position_data;
    session_history_changed();
    return true;
}

void CanonicalTraversable::set_navigable_target_name(CanonicalNavigable& navigable, Web::HTML::CrossProcessId document_id, Utf16String name)
{
    if (navigable.active_document().id() != document_id)
        return;

    // A currententrychange handler can set window.name before the new entry has reached the Hub.
    navigable.active_session_history_entry()->document_state->navigable_target_name = move(name);
    navigable.send_replicated_state();
    session_history_changed();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#reload
// NB: The page reloading navigable ran these steps for its own copy of the entry.
Optional<CanonicalTraversable::ReloadRequest> CanonicalTraversable::prepare_to_reload(CanonicalNavigable const& navigable, Web::HTML::SessionHistoryEntryIdentity const& entry_identity, Optional<Web::HTML::StorageSerializationRecord> const& navigation_api_state)
{
    auto entry = session_history_entry_named(navigable, entry_identity);
    if (!entry || !navigable.active_document_is(*entry))
        return {};

    // NB: The entry takes the navigation API state that the reloading page gave its own copy.
    if (navigation_api_state.has_value())
        entry->navigation_api_state = *navigation_api_state;

    session_history_changed();

    // 2. Set navigable's active session history entry's document state's reload pending to true.
    // AD-HOC: Deferred to apply_the_reload_history_step().
    // NB: A page's own reload never bypasses the HTTP cache.
    return ReloadRequest {
        .document = ReloadRequest::Document { .id = navigable.active_document().id(), .entry_url = entry->url },
        .bypasses_cache = false,
    };
}

bool CanonicalTraversable::remove_nested_history(CanonicalNavigable const& parent_navigable, Web::HTML::CrossProcessId parent_document_state_id, Web::HTML::CrossProcessId child_navigable_id)
{
    VERIFY(&parent_navigable.top_level_traversable() == this);

    auto removed = m_session_history.remove_nested_history(parent_navigable, parent_document_state_id, child_navigable_id);
    if (removed)
        session_history_changed();
    return removed;
}

void CanonicalTraversable::reconstruct_the_history_to_step(i32 step)
{
    m_history_traversal_queue.append_session_history_traversal_steps([this, step](NonnullRefPtr<Core::Promise<Empty>> promise) {
        if (!m_session_history.used_steps().contains_slow(step)) {
            promise->resolve({});
            return;
        }
        set_current_session_history_entry({});
        run_browser_history_traversal_at_queue_position(step, false, nullptr, move(promise));
    },
        SessionHistoryTraversalQueue::WaitFor::RunningTraversal);
}

ErrorOr<URL::URL> CanonicalTraversable::restore_session_history_from_ui_snapshot(SessionHistorySnapshot snapshot)
{
    TRY(m_session_history.restore_from_ui_snapshot(move(snapshot.entries), move(snapshot.used_steps), snapshot.current_used_step_index, [] { return Application::the().allocate_ui_process_cross_process_id(); }, snapshot.document_states_holding_local_file_content));
    session_history_changed();

    return m_session_history.current_entry().url;
}

void CanonicalTraversable::copy_session_history_from(CanonicalTraversable const& source)
{
    m_session_history = source.m_session_history.copy_with_fresh_ids([] { return Application::the().allocate_ui_process_cross_process_id(); });
    session_history_changed();
}

void CanonicalTraversable::reset_session_history_for_testing(
    Web::HTML::SessionHistoryEntryDescriptor active_entry)
{
    abandon_history_operations();
    auto entry = MUST(CanonicalSessionHistoryEntry::create_from_descriptor(active_entry));
    entry->document_state->document = active_document();
    set_current_session_history_entry(entry);
    set_active_session_history_entry(entry);
    m_session_history = TraversableSessionHistory(move(entry));
    session_history_changed();
}

bool CanonicalTraversable::initialize_session_history_for_testing(Vector<Web::HTML::SessionHistoryEntryDescriptor> entries, Vector<i32> used_steps, size_t current_used_step_index)
{
    abandon_history_operations();
    if (!m_session_history.initialize_for_testing(move(entries), move(used_steps), current_used_step_index))
        return false;
    auto& active_entry = m_session_history.current_entry();
    if (auto const& previous_active_entry = active_session_history_entry())
        active_entry.document_state->document = previous_active_entry->document_state->document;
    set_current_session_history_entry(active_entry);
    set_active_session_history_entry(active_entry);
    session_history_changed();
    return true;
}

StringView CanonicalTraversable::browser_history_traversal_stage_to_string(BrowserHistoryTraversalDiagnostic::Stage stage)
{
    switch (stage) {
    case BrowserHistoryTraversalDiagnostic::Stage::ApplyingInWebContent:
        return "applying-in-webcontent"sv;
    case BrowserHistoryTraversalDiagnostic::Stage::CheckingCancelation:
        return "checking-cancelation"sv;
    }
    VERIFY_NOT_REACHED();
}

CanonicalTraversable::~CanonicalTraversable()
{
    // https://html.spec.whatwg.org/multipage/document-sequences.html#discard-a-browsing-context
    // The closed tab's browsing context is discarded, and removed from its group. It lives on as the opener browsing
    // context of the browsing contexts it opened.
    if (auto entry = active_session_history_entry(); entry && entry->document_state->document)
        entry->document_state->document->browsing_context().remove();

    // The tab closed the pages that held it before letting go of its traversable, so no open page names it.
    WebContentClient::for_each_client([&](WebContentClient& client) {
        client.for_each_page([&](WebContentPage& page) {
            VERIFY(&page.traversable() != this);
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

// The step the user asked for last, if a traversal is to reach it, which the browser's controls show.
Optional<i32> CanonicalTraversable::browser_ui_target_step() const
{
    if (!m_running_traversal)
        return {};
    // NB: Once the traversal has made its step the current one, a write can have followed it.
    if (m_running_traversal->is_browser_traversal() && !(m_running_traversal->algorithm && m_running_traversal->algorithm->committed_step().has_value()))
        return m_running_traversal->browser_traversal().target_step;
    return {};
}

size_t CanonicalTraversable::effective_current_session_history_step_index() const
{
    if (auto target_step = browser_ui_target_step(); target_step.has_value()) {
        if (auto target = m_session_history.traversal_target_for_step(*target_step); target.has_value())
            return target->target_step_index;
    }
    return m_session_history.current_used_step_index();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
void CanonicalTraversable::traverse_the_history_by_delta(int delta, Function<void()> on_ready)
{
    // A press on Back or Forward takes priority over a traversal that is applying. It supersedes that traversal, so
    // that a slow load can't hold the press up, and counts from the step that traversal was to reach, so that how far
    // two presses go doesn't depend on how fast the first one loads.
    if (m_running_traversal) {
        auto pending_step = browser_ui_target_step().value_or_lazy_evaluated([&] { return m_running_traversal->algorithm->target_step(); });
        auto target_step = m_session_history.step_at_delta_from(pending_step, delta);
        if (!target_step.has_value()) {
            if (on_ready)
                on_ready();
            return;
        }
        supersede_running_traversal(*target_step, move(on_ready));
        return;
    }

    // 1. Let sourceSnapshotParams and initiatorToCheck be null.
    // 2. Let userInvolvement be "browser UI".
    // 4. Append the following session history traversal steps to traversable:
    // NB: step_at_delta() runs the first four of them, and the traversal of the step it selects runs the fifth.
    append_browser_ui_traversal_steps([this, delta](i32 used_step) { return m_session_history.step_at_delta_from(used_step, delta); }, move(on_ready));
}

void CanonicalTraversable::traverse_the_history_to_step(i32 step, Function<void()> on_ready)
{
    if (m_running_traversal) {
        if (!m_session_history.used_steps().contains_slow(step)) {
            if (on_ready)
                on_ready();
            return;
        }
        supersede_running_traversal(step, move(on_ready));
        return;
    }

    append_browser_ui_traversal_steps([this, step](i32) -> Optional<i32> {
        if (!m_session_history.used_steps().contains_slow(step))
            return {};
        return step;
    },
        move(on_ready));
}

void CanonicalTraversable::append_browser_ui_traversal_steps(TargetStepSelector select_target_step, Function<void()> on_ready)
{
    drop_queued_script_traversals();
    auto press_id = next_sequence_number();
    m_queued_presses.set(press_id, move(select_target_step));
    m_history_traversal_queue.append_session_history_traversal_steps([this, press_id, on_ready = move(on_ready)](NonnullRefPtr<Core::Promise<Empty>> promise) mutable {
        auto select_target_step = m_queued_presses.take(press_id);
        // NB: The recovery from a crash takes the presses that are still waiting, and goes where they lead to.
        if (!select_target_step.has_value()) {
            if (on_ready)
                on_ready();
            promise->resolve({});
            return;
        }
        run_browser_ui_traversal_at_queue_position(*select_target_step, move(on_ready), move(promise));
    });
}

// The steps a traversal from the browser's UI appends. Its step is selected at the queue position, once a navigation
// the traversal cancels is gone.
void CanonicalTraversable::run_browser_ui_traversal_at_queue_position(TargetStepSelector const& select_target_step, Function<void()> on_ready, NonnullRefPtr<Core::Promise<Empty>> promise)
{
    auto view = this->view();
    VERIFY(view.has_value());
    auto canceled_uncommitted_navigation = has_uncommitted_navigation();
    if (canceled_uncommitted_navigation)
        stop_loading();

    auto current_step = m_session_history.current_step();
    auto target_step = select_target_step(browser_ui_target_step().value_or(m_session_history.get_the_used_step(current_step)));
    // The press takes priority over what was queued ahead of it, and is loading now.
    if (m_running_traversal && target_step.has_value())
        finish_history_operation(m_running_traversal->operation_id, Web::HistoryTraversalAborted {});
    if (!target_step.has_value() || target_step == current_step) {
        auto reason = canceled_uncommitted_navigation
            ? "traverse-canceled-pending-navigation"sv
            : target_step == current_step ? "traverse-net-zero"sv
                                          : "traverse-no-entry"sv;
        view->dump_session_history(reason);
        view->update_navigation_action_state();
        if (on_ready)
            on_ready();
        if (view->on_browser_history_traversal_complete)
            view->on_browser_history_traversal_complete();
        promise->resolve({});
        return;
    }

    run_browser_history_traversal_at_queue_position(*target_step, true, move(on_ready), move(promise));
}

// The press takes its turn in the queue behind what was queued before it. The controls show its target from now on.
void CanonicalTraversable::supersede_running_traversal(i32 target_step, Function<void()> on_ready)
{
    drop_queued_script_traversals();
    if (has_uncommitted_navigation())
        stop_loading();

    auto* superseded = exchange(m_running_traversal, nullptr);
    auto& press = enqueue_browser_history_traversal(target_step, true, move(on_ready));
    if (!superseded)
        return;

    // AD-HOC: A navigable that is switching to its target entry finishes, but loads for others are canceled.
    if (superseded->algorithm && superseded->algorithm->is_switching_a_navigable()) {
        superseded->algorithm->end_loading_jobs();
        return;
    }

    // NB: The tab goes on loading until the press has its turn, so that Stop ends that one too.
    press.has_unactivated_load = exchange(superseded->has_unactivated_load, false);
    finish_history_operation(superseded->operation_id, Web::HistoryTraversalAborted {});
}

Optional<CanonicalTraversable::BrowserHistoryTraversalDiagnostic> CanonicalTraversable::browser_history_traversal_for_testing() const
{
    auto target_step = browser_ui_target_step();
    if (!target_step.has_value())
        return {};
    auto target = m_session_history.traversal_target_for_step(*target_step);
    if (!target.has_value())
        return {};
    return BrowserHistoryTraversalDiagnostic {
        .target_step = *target_step,
        .target_step_index = target->target_step_index,
        .changes_top_level_entry = target->changes_top_level_entry,
        .stage = m_running_traversal->beforeunload_check_id.has_value()
            ? BrowserHistoryTraversalDiagnostic::Stage::CheckingCancelation
            : BrowserHistoryTraversalDiagnostic::Stage::ApplyingInWebContent,
    };
}

// The navigation a cross-document navigation's finalization finalizes.
RefPtr<CanonicalNavigation> CanonicalTraversable::finalized_navigation(HistoryOperation const& operation) const
{
    auto const* parameters = operation.parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>();
    if (!parameters)
        return nullptr;
    auto navigable = find(parameters->navigable_id);
    if (!navigable.has_value())
        return nullptr;
    auto navigation = navigable->navigation_with_id(parameters->navigation_id);
    return navigation && navigation->is_finalizing() ? navigation : nullptr;
}

Optional<Utf16String> CanonicalTraversable::finalized_navigation_id(HistoryOperation const& operation, Web::HTML::CrossProcessId navigable_id) const
{
    if (auto const* reload = operation.parameters.get_pointer<Web::ReloadHistoryOperationParameters>(); reload && reload->navigable_id == navigable_id)
        return reload_navigation_id(operation.operation_id);
    if (auto const* parameters = operation.parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>(); parameters && parameters->navigable_id == navigable_id)
        return parameters->navigation_id;
    return {};
}

void CanonicalTraversable::recover_from_web_content_process_crash()
{
    if (has_uncommitted_navigation())
        clear_ongoing_navigation();
    clear_active_document_load();

    // The step a traversal the crash interrupted was applying is applied again, otherwise the current step is.
    auto target_step = m_session_history.current_step();
    if (auto step = browser_ui_target_step(); step.has_value())
        target_step = m_session_history.get_the_used_step(*step);
    // Presses on Back and Forward that waited for their turn count from there.
    for (auto const& press : exchange(m_queued_presses, {}))
        target_step = press.value(m_session_history.get_the_used_step(target_step)).value_or(target_step);
    abandon_history_operations();

    // The tab's document is reloaded, the crashed process having destroyed the one its entry holds. That reload never
    // bypasses the HTTP cache, even when what the crash cut short was a reload that did.
    auto* reloading_entry = m_session_history.get_the_target_history_entry(*this, target_step);
    VERIFY(reloading_entry);
    reloading_entry->document_state->reload_pending = true;
    reloading_entry->document_state->reload_bypasses_cache = false;
    session_history_changed();
    enqueue_browser_history_traversal(target_step, false);
}

RefPtr<WebContentPage> CanonicalTraversable::page_hosting(CanonicalNavigable const& navigable) const
{
    // A remote child is reported by the process containing its frame, but its active document lives in the
    // embedded page. Apply and commit work must follow the active document.
    if (navigable.has_remote_host())
        return navigable.remote_host();

    if (auto page = navigable.reporting_page())
        return page;

    // NB: The traversable is the view's root navigable; the process hosting its documents is the view's client
    //     rather than a reporting client recorded in the tree.
    if (&navigable == this) {
        // An unloaded tab retains the closed page's identity until it needs another page.
        if (auto page = display_page(); page && page->is_open())
            return page;
    }
    return {};
}

// NB: A history step that was running when the display page closed can go on until crash recovery repeats it. What it
//     sends to the closed page gets no reply.
RefPtr<WebContentPage> CanonicalTraversable::page_hosting_or_closed_display_page(CanonicalNavigable const& navigable) const
{
    if (auto page = page_hosting(navigable))
        return page;
    return &navigable == this ? display_page() : nullptr;
}

// The tab's document is unloaded before the page of the next one activates that, so the tab has neither if the process of
// that page is lost in between. It goes on to the next document all the same, which then is the one that it lost.
void CanonicalTraversable::activate_next_document_of_lost_page(WebContentPage& page)
{
    if (page.displays_tab())
        return;
    auto operation = find_value(m_history_operations, [&](auto const& entry) {
        auto const* changing_navigable = entry.value->pending_changing_job(id());
        if (!changing_navigable || !changing_navigable->continuation.has_value())
            return false;
        auto const& next_document = changing_navigable->target_entry->document_state->populated_document;
        return next_document && next_document->host() == &page;
    });
    if (operation.has_value())
        did_receive_changing_navigable_continuation_applied(page, operation->key, id(), Web::HTML::HostedNavigableState {}, {});
}

void CanonicalTraversable::did_lose_page(WebContentPage& page, WebContentProcessLost process_lost)
{
    // NB: A dialog goes away with the page that opened it.
    if (m_dialog.has_value() && m_dialog->origin == &page) {
        m_dialog->check_id.clear();
        close_dialog(m_dialog->kind, m_dialog->kind == Web::PendingDialog::BeforeUnload);
        if (auto view = this->view(); view.has_value() && view->on_withdraw_dialog)
            view->on_withdraw_dialog();
    }
    m_paused_traversals.remove_all_matching([&](auto const&, auto const& paused_traversal) { return paused_traversal.page == &page; });
    if (auto view = this->view(); view.has_value())
        view->did_lose_page({}, page, process_lost);
}

HistoryOperation* CanonicalTraversable::find_history_operation(Web::HTML::CrossProcessId operation_id)
{
    auto operation = m_history_operations.find(operation_id);
    if (operation == m_history_operations.end())
        return nullptr;
    return operation->value.ptr();
}

ApplyHistoryStep* CanonicalTraversable::find_history_step_run(Web::HTML::CrossProcessId operation_id)
{
    auto* operation = find_history_operation(operation_id);
    return operation ? operation->algorithm.ptr() : nullptr;
}

void CanonicalTraversable::add_history_operation_completion_endpoint(HistoryOperation& operation, NonnullRefPtr<WebContentPage> endpoint)
{
    if (any_of(operation.completion_endpoints, [&](auto const& completion_endpoint) { return completion_endpoint == endpoint; }))
        return;
    operation.completion_endpoints.append(move(endpoint));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step
// 12.8. If targetEntry's document is null, or targetEntry's document state's reload pending is true:
// NB: The job replies after step 7, including a snapshot of the active document only if step 4 needs one.
void CanonicalTraversable::did_receive_changing_navigable_history_job_reached_population(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::NavigationSourceSnapshot> active_document_source_snapshot_params)
{
    auto* operation = find_history_operation(operation_id);
    auto* changing_navigable = operation ? operation->pending_changing_job(navigable_id) : nullptr;
    if (!changing_navigable)
        return;
    if (!changing_navigable->population.has<ChangingNavigable::AwaitingPopulation>()) {
        did_fail_history_navigation_population(*operation, *changing_navigable);
        return;
    }
    auto& navigable = changing_navigable->navigable();

    // 1. Let navTimingType be "back_forward" if targetEntry's document is null; otherwise "reload".
    auto navigation_timing_type = changing_navigable->target_entry->document_state->document ? Web::Bindings::NavigationTimingType::Reload : Web::Bindings::NavigationTimingType::BackForward;

    // 2. Let targetSnapshotParams be the result of snapshotting target snapshot params given navigable.
    auto target_snapshot_params = navigable.snapshot_target_snapshot_params();

    // 3. Let potentiallyTargetSpecificSourceSnapshotParams be sourceSnapshotParams.
    auto potentially_target_specific_source_snapshot_params = operation->algorithm->source_snapshot_params();
    auto source = potentially_target_specific_source_snapshot_params.has_value() ? operation->source : Optional<WebContentPage::SourceOfNavigation> {};

    // 4. If potentiallyTargetSpecificSourceSnapshotParams is null, then set it to the result of snapshotting source snapshot params given navigable's active document.
    // NB: A page standing in for another page's document, or for one a crashed process lost, has no source document.
    if (!potentially_target_specific_source_snapshot_params.has_value()) {
        if (source_page.hosts_active_document_of(navigable)) {
            if (!active_document_source_snapshot_params.has_value()) {
                did_fail_history_navigation_population(*operation, *changing_navigable);
                source_page.client().did_misbehave("changing_navigable_history_job_reached_population"sv, "no source snapshot for a job that asked for one"sv);
                return;
            }
            if (auto const& fetch_client = active_document_source_snapshot_params->fetch_client; fetch_client.has_value())
                source = WebContentPage::source_of_navigation(navigable, source_page, *fetch_client);
            potentially_target_specific_source_snapshot_params = move(active_document_source_snapshot_params);
        } else {
            potentially_target_specific_source_snapshot_params = Web::HTML::create_navigation_source_snapshot_without_a_source_document();
        }
    }
    // NB: The Hub's record of the source document says whether it allows downloading, which its process does not.
    if (operation->algorithm->source_snapshot_params().has_value())
        potentially_target_specific_source_snapshot_params->allows_downloading = source.has_value() && source->allows_downloading();
    else
        potentially_target_specific_source_snapshot_params->allows_downloading = navigable.active_document().allows_downloading();

    // 5. Set targetEntry's document state's reload pending to false.
    changing_navigable->target_entry->document_state->reload_pending = false;
    changing_navigable->target_entry->document_state->reload_bypasses_cache = false;
    session_history_changed();

    // 6. Let allowPOST be targetEntry's document state's reload pending.
    // AD-HOC: A document another page displayed, or a crashed process lost, is loaded again with its POST
    //         resource, as the process that displayed it would have kept it.
    auto allow_POST = changing_navigable->target_entry_reload_pending || !source_page.hosts_active_document_of(navigable);

    // 7. In parallel, attempt to populate the history entry's document for targetEntry, given navigable, potentiallyTargetSpecificSourceSnapshotParams,
    //    targetSnapshotParams, userInvolvement, with allowPOST set to allowPOST and completionSteps set to
    //    queue a global task on the navigation and traversal task source given navigable's active window to
    //    run afterDocumentPopulated.
    auto history_entry = Web::HTML::create_pending_session_history_entry_descriptor(changing_navigable->target_entry_descriptor(m_session_history));

    // AD-HOC: A reload fetches the URL its document's entry had when it was requested, which targetEntry then takes.
    auto const& reload_request = operation->reload_request;
    auto is_reloaded_entry = changing_navigable->target_entry.ptr() == operation->target_entry.ptr();
    if (is_reloaded_entry && reload_request.has_value() && reload_request->document.has_value() && reload_request->document->entry_url.has_value() && history_entry.url != *reload_request->document->entry_url) {
        history_entry.url = *reload_request->document->entry_url;
        history_entry.classic_history_api_state = Web::HTML::storage_serialization_record_for_null();
        changing_navigable->reload_url = history_entry.url;
    }

    // NB: A traversal, or a reload, that loads a document starts no navigation, so extensions learn of its start here.
    if (!finalized_navigation(*operation)) {
        ExtensionWebNavigation::navigation_did_start(navigable, history_entry.url);
        changing_navigable->extensions_saw_load_start = true;
    }

    Web::HTML::NavigationPopulationRequest request {
        .navigable_id = navigable_id,
        .history_entry = move(history_entry),
        .source_snapshot_params = potentially_target_specific_source_snapshot_params.release_value(),
        .target_snapshot_params = target_snapshot_params,
        .csp_navigation_type = Web::ContentSecurityPolicy::Directives::NavigationType::Other,
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = operation->algorithm->user_involvement(),
        .navigation_id = finalized_navigation_id(*operation, navigable_id),
        .navigation_timing_type = navigation_timing_type,
    };
    // NB: The UI process reads an entry's file if its document state held local file content, or if the process running
    //     the job may read local files.
    auto may_read_local_file = changing_navigable->target_entry->document_state->held_local_file_content || source_page.client().may_read_local_files()
        ? MayReadLocalFile::Yes
        : MayReadLocalFile::No;
    auto loader = NavigationLoader::create(move(request));
    changing_navigable->population = ChangingNavigable::Populating { loader };

    // AD-HOC: The redirects reach targetEntry when its document is activated.
    // NB: A traversal loads the files of an extension only as the entry's document state held them, see
    //     extension_navigation_access().
    auto initiator = source.has_value() ? WebContentPage::NavigationInitiator { source.release_value() } : WebContentPage::NavigationInitiator { WebContentPage::UserAgent {} };
    auto started = loader->attempt_to_populate_the_history_entrys_document(*changing_navigable->target_entry, navigable, source_page, initiator, allow_POST ? AllowPOST::Yes : AllowPOST::No, may_read_local_file,
        [this, operation_id, navigable_id, job_page = NonnullRefPtr { source_page }](RefPtr<WebContentPage> host) {
            continue_history_navigation_population(operation_id, navigable_id, job_page, move(host));
        });

    // A population that fetches with a source document the UI process cannot find ends without its navigation params.
    if (!started) {
        did_fail_history_navigation_population(*operation, *changing_navigable);
        return;
    }

    // NB: The run can have only loads left to wait for now.
    if (auto* run = find_history_step_run(operation_id))
        run->process_changing_navigable_continuations();
}

void CanonicalTraversable::ongoing_navigation_changed(CanonicalNavigable const& navigable)
{
    for (auto const& [operation_id, operation] : m_history_operations) {
        auto* changing_navigable = operation->pending_changing_job(navigable.id());
        auto* populating = changing_navigable ? changing_navigable->population.get_pointer<ChangingNavigable::Populating>() : nullptr;
        if (!populating || !populating->loader->navigation_params_creation())
            continue;

        // NB: The creation's completion steps run the history step job, which waits until the change is done.
        Core::deferred_invoke([creation = populating->loader->navigation_params_creation()->make_weak_ptr()] {
            if (creation)
                creation->ongoing_navigation_changed();
        });
    }
}

void CanonicalTraversable::did_fail_history_navigation_population(HistoryOperation& operation, ChangingNavigable& changing_navigable)
{
    operation.algorithm->end_changing_navigable_job(changing_navigable);
    operation.algorithm->process_changing_navigable_continuations();
}

void CanonicalTraversable::continue_history_navigation_population(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, WebContentPage& job_page, RefPtr<WebContentPage> host)
{
    auto* operation = find_history_operation(operation_id);
    auto* changing_navigable = operation ? operation->pending_changing_job(navigable_id) : nullptr;
    auto* populating = changing_navigable ? changing_navigable->population.get_pointer<ChangingNavigable::Populating>() : nullptr;
    if (!populating)
        return;
    if (!host) {
        did_fail_history_navigation_population(*operation, *changing_navigable);
        return;
    }
    NonnullRefPtr loader = populating->loader;

    add_history_operation_completion_endpoint(*operation, *host);
    auto population = loader->take_population();
    if (auto document = loader->take_populated_document())
        changing_navigable->populated_document = move(document);

    if (host == &job_page) {
        host->async_continue_history_navigation_population(operation_id, move(population),
            host->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), host, operation_id, navigable_id](IPC::ReplyOr<Messages::WebContentServer::ContinueHistoryNavigationPopulationResponse> reply) {
                if (!weak_this)
                    return;
                if (reply.is_error() || !host->is_open())
                    return weak_this->changing_navigable_job_did_not_reply(operation_id, navigable_id);
                weak_this->did_receive_changing_navigable_history_job_ready(operation_id, navigable_id, reply.value().disposition(), reply.value().update_only());
            }));
        return;
    }
    // NB: The job's steps ran in the process displaying the navigable's document. Another process hosts the document
    //     the population creates, and creates it there.
    host->async_populate_history_entry_document(operation_id, m_session_history.entry_descriptor(*changing_navigable->target_entry), operation->algorithm->navigation_type(),
        changing_navigable->navigable().ongoing_navigation().has<OngoingTraversal>(), move(population),
        host->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), host, operation_id, navigable_id](IPC::ReplyOr<Messages::WebContentServer::PopulateHistoryEntryDocumentResponse> reply) {
            if (!weak_this)
                return;
            if (reply.is_error() || !host->is_open())
                return weak_this->changing_navigable_job_did_not_reply(operation_id, navigable_id);
            weak_this->did_receive_changing_navigable_history_job_ready(operation_id, navigable_id, reply.value().disposition(), reply.value().update_only());
        }));
}

bool CanonicalTraversable::run_changing_navigable_history_step_job(ApplyHistoryStep& run, ChangingNavigable& changing_navigable)
{
    auto& operation = run.operation();
    auto navigable_id = changing_navigable.id;
    auto& navigable = changing_navigable.navigable();
    auto endpoint = changing_job_endpoint(changing_navigable);
    if (!endpoint->is_open())
        return false;

    if (navigable.is_top_level_traversable()) {
        if (!operation.parameters.has<Web::ReloadHistoryOperationParameters>()
            && changing_navigable.target_entry->document_state->document.ptr() != &navigable.active_document()) {
            if (auto view = this->view(); view.has_value())
                view->reset_blocked_resources();
        }
        if (operation.is_browser_traversal()) {
            if (auto callback = move(operation.browser_traversal().on_ready))
                callback();
        }
    }

    add_history_operation_completion_endpoint(operation, *endpoint);

    if (auto const* parameters = operation.parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>(); parameters && parameters->navigable_id == navigable_id) {
        changing_navigable.populated_document = changing_navigable.target_entry->document_state->populated_document;
    }

    // 8. If targetEntry's document is null, or targetEntry's document state's reload pending is true:
    auto population = Web::HTML::HistoryStepPopulation::None;
    if (!changing_navigable.target_document(*endpoint) || changing_navigable.target_entry_reload_pending) {
        changing_navigable.population = ChangingNavigable::AwaitingPopulation {};
        population = run.source_snapshot_params().has_value()
            ? Web::HTML::HistoryStepPopulation::UseProvidedSource
            : Web::HTML::HistoryStepPopulation::SnapshotActiveDocument;
    }

    // NB: A reload, or a traversal whose top-level job populates the view's document, loads it. Begin the recorded load
    //     where the job is dispatched instead of having the job echo it back. A navigation being finalized began its
    //     load when it started.
    auto is_reload = operation.parameters.has<Web::ReloadHistoryOperationParameters>();
    auto is_traversal_load = !is_reload && population != Web::HTML::HistoryStepPopulation::None && !operation.parameters.has<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>();
    if (auto view = this->view(); view.has_value() && navigable.is_top_level_traversable() && (is_reload || is_traversal_load)) {
        // NB: A traversal's load returns to a page already visited. A reload's visit transition is the reload's own.
        if (is_traversal_load)
            view->set_next_history_visit_transition(HistoryVisitTransition::Restore);
        operation.has_unactivated_load = true;

        // NB: A load a history operation starts, rather than a navigation, is tracked as the active document's.
        clear_active_document_load();
        endpoint->begin_top_level_load(changing_navigable.target_entry->url);
    }

    endpoint->async_run_changing_navigable_history_job(
        operation.operation_id, navigable_id,
        changing_navigable.target_entry_descriptor(m_session_history), run.user_involvement(),
        run.navigation_type(),
        finalized_navigation_id(operation, navigable_id),
        navigable.ongoing_navigation().has<OngoingTraversal>(),
        population,
        endpoint->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), endpoint, operation_id = operation.operation_id, navigable_id](IPC::ReplyOr<Messages::WebContentServer::RunChangingNavigableHistoryJobResponse> reply) {
            if (!weak_this)
                return;
            if (reply.is_error() || !endpoint->is_open())
                return weak_this->changing_navigable_job_did_not_reply(operation_id, navigable_id);
            if (!reply.value().disposition().has_value())
                return weak_this->did_receive_changing_navigable_history_job_reached_population(*endpoint, operation_id, navigable_id, reply.value().take_source_snapshot());
            weak_this->did_receive_changing_navigable_history_job_ready(operation_id, navigable_id, *reply.value().disposition(), reply.value().update_only());
        }));
    return true;
}

void CanonicalTraversable::send_changing_navigable_continuation_task(HistoryOperation& operation, ChangingNavigable& changing_navigable)
{
    VERIFY(changing_navigable.has_pending_job());
    VERIFY(changing_navigable.continuation.has_value());
    auto endpoint = changing_job_endpoint(changing_navigable);
    auto continuation = *changing_navigable.continuation;
    changing_navigable.hold_parser_start = changing_navigable.populated_document && ExtensionWebNavigation::hold_parser_start(operation.operation_id, changing_navigable.navigable(), *endpoint, *changing_navigable.populated_document);
    endpoint->async_apply_changing_navigable_continuation(
        operation.operation_id, changing_navigable.id, changing_navigable.target_entry->identity(),
        continuation.history_object_length_and_index.script_history_length,
        continuation.history_object_length_and_index.script_history_index,
        move(continuation.entries_for_navigation_api),
        changing_navigable.history_entry_updates,
        changing_navigable.hold_parser_start,
        endpoint->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), endpoint, operation_id = operation.operation_id, navigable_id = changing_navigable.id](IPC::ReplyOr<Messages::WebContentServer::ApplyChangingNavigableContinuationResponse> reply) {
            if (!weak_this)
                return;
            if (reply.is_error() || !endpoint->is_open())
                return weak_this->changing_navigable_job_did_not_reply(operation_id, navigable_id);
            weak_this->did_receive_changing_navigable_continuation_applied(*endpoint, operation_id, navigable_id, reply.value().take_activated_navigable_state(), reply.value().take_previous_entry_persisted_state());
        }));
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document-and-its-descendants
// 6. Queue a global task on the navigation and traversal task source given document's relevant global object to perform
//    the following steps:
//    1. If firePageSwapSteps is given, then run firePageSwapSteps.
//    2. Unload document, passing along newDocument if it is not null.
//    3. If afterAllUnloads was given, then run it.
// NB: For displayedDocument, in the process running the changing navigable's job, where afterPotentialUnloads runs.
void CanonicalTraversable::send_displayed_document_unload_task(HistoryOperation& operation, ChangingNavigable& changing_navigable)
{
    VERIFY(changing_navigable.has_pending_job());
    VERIFY(changing_navigable.continuation.has_value());
    auto endpoint = changing_job_endpoint(changing_navigable);

    auto const& document_state = *changing_navigable.target_entry->document_state;
    if (changing_navigable.target_entry_reload_pending && operation.parameters.has<Web::ReloadHistoryOperationParameters>()) {
        // INTEROP: Reloading rebuilds the child history tree from the replacement document, as in WebKit.
        //          Keep the old entries until population succeeds so an abandoned reload preserves them.
        for (auto const& nested_history : m_session_history.nested_histories(document_state))
            remove_nested_history(changing_navigable.navigable(), document_state.id, nested_history.id);
    }

    auto continuation = *changing_navigable.continuation;
    changing_navigable.hold_parser_start = changing_navigable.populated_document && ExtensionWebNavigation::hold_parser_start(operation.operation_id, changing_navigable.navigable(), *endpoint, *changing_navigable.populated_document);
    endpoint->async_unload_displayed_document_and_apply_changing_navigable_continuation(
        operation.operation_id, changing_navigable.id, changing_navigable.target_entry->identity(),
        continuation.history_object_length_and_index.script_history_length,
        continuation.history_object_length_and_index.script_history_index,
        move(continuation.entries_for_navigation_api),
        changing_navigable.history_entry_updates,
        changing_navigable.hold_parser_start,
        endpoint->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), endpoint, operation_id = operation.operation_id, navigable_id = changing_navigable.id](IPC::ReplyOr<Messages::WebContentServer::UnloadDisplayedDocumentAndApplyChangingNavigableContinuationResponse> reply) {
            if (!weak_this)
                return;
            // NB: The connection can be lost just before the loss of its page is handled. The tab goes on to the document then.
            if (navigable_id == weak_this->id() && reply.is_error() && endpoint->is_open() && !endpoint->client().is_open())
                return;
            if (reply.is_error() || !endpoint->is_open())
                return weak_this->changing_navigable_job_did_not_reply(operation_id, navigable_id);
            weak_this->did_receive_changing_navigable_continuation_applied(*endpoint, operation_id, navigable_id, reply.value().take_activated_navigable_state(), reply.value().take_previous_entry_persisted_state());
        }));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#deactivate-a-document-for-a-cross-document-navigation
void CanonicalTraversable::deactivate_a_document_for_cross_document_navigation(HistoryOperation& operation, ChangingNavigable& changing_navigable)
{
    // 1. Let navigable be displayedDocument's node navigable.
    // 2. Let potentiallyTriggerViewTransition be false.
    // FIXME: 3. Let isBrowserUINavigation be true if userNavigationInvolvement is "browser UI"; otherwise false.
    // FIXME: 4. Set potentiallyTriggerViewTransition to the result of calling can navigation trigger a
    //           cross-document view-transition? given displayedDocument, targetEntry's document, navigationType,
    //           and isBrowserUINavigation.

    // 5. If potentiallyTriggerViewTransition is false, then:
    // FIXME: 1. Let firePageSwapBeforeUnload be the following step:
    //            1. Fire the pageswap event given displayedDocument, targetEntry, navigationType, and null.

    // 2. Set navigable's ongoing navigation to null.
    // NB: The process running the job also clears its projection of the navigable's ongoing navigation, before it runs
    //     any unload task step 3 sends it.
    changing_navigable.navigable().clear_ongoing_navigation_traversal(operation.operation_id);
    auto endpoint = changing_job_endpoint(changing_navigable);
    endpoint->async_clear_ongoing_history_traversal(operation.operation_id, changing_navigable.id);

    // NB: The page hosting displayedDocument unloads it, and another page activates targetEntry's document.
    if (auto displayed_document_host = page_hosting(changing_navigable.navigable()); displayed_document_host && displayed_document_host != endpoint)
        changing_navigable.navigable().begin_handoff(operation.operation_id);

    // 3. Unload a document and its descendants given displayedDocument, targetEntry's document,
    //    afterPotentialUnloads, and firePageSwapBeforeUnload.
    unload_a_document_and_its_descendants(changing_navigable.navigable(), endpoint, UnloadReason::Navigation, [this, operation_id = operation.operation_id, navigable_id = changing_navigable.id] {
        // NB: The process running the job unloads the document it displays: displayedDocument, or the stand-in of a
        //     host chosen for the new document.
        auto* operation = find_history_operation(operation_id);
        if (auto* changing_navigable = operation ? operation->pending_changing_job(navigable_id) : nullptr)
            send_displayed_document_unload_task(*operation, *changing_navigable);
    });

    // FIXME: 6. Otherwise, queue a global task on the navigation and traversal task source given navigable's active window to run the steps:
    //            1. Let proceedWithNavigationAfterViewTransitionCapture be the following step:
    //               1. Append the following session history traversal steps to navigable's traversable navigable:
    //                  1. Set navigable's ongoing navigation to null.
    //                  2. Unload a document and its descendants given displayedDocument, targetEntry's document, and afterPotentialUnloads.
    //            2. Let viewTransition be the result of setting up a cross-document view-transition given displayedDocument,
    //               targetEntry's document, navigationType, and proceedWithNavigationAfterViewTransitionCapture.
    //            3. Fire the pageswap event given displayedDocument, targetEntry, navigationType, and viewTransition.
    //            4. If viewTransition is null, then run proceedWithNavigationAfterViewTransitionCapture.
}

// The process running a changing navigable's job activated targetEntry's document and applied the continuation's
// remaining steps.
void CanonicalTraversable::did_activate_history_entry(HistoryOperation& operation, ChangingNavigable& changing_navigable, NonnullRefPtr<WebContentPage> source_page, Web::HTML::HostedNavigableState activated_navigable_state, RefPtr<NavigationLoader> population_loader)
{
    auto& navigable = changing_navigable.navigable();
    auto& target_entry = *changing_navigable.target_entry;

    Optional<Utf16String const&> navigation_id;
    auto navigation = finalized_navigation(operation);
    if (navigation)
        navigation_id = navigation->navigation_id;
    else if (auto reload = m_reload_navigation_ids.find(operation.operation_id); reload != m_reload_navigation_ids.end() && navigable.is_top_level_traversable()) {
        navigation_id = reload->value.id;
        reload->value.activated = true;
    }
    auto const* replaced_document = &navigable.active_document();
    auto replaced_document_id = replaced_document->id();
    // NB: A traversal to another document that it did not have to load starts no navigation either, so extensions learn of
    //     its start as the document becomes active.
    if (!navigation && !changing_navigable.extensions_saw_load_start && target_entry.document_state->populated_document && target_entry.document_state->populated_document.ptr() != replaced_document)
        ExtensionWebNavigation::navigation_did_start(navigable, target_entry.url);
    // NB: The page that activated the document hosts it: the job's, which hosts the document the job populated, or else
    //     the navigable's.
    CanonicalNavigable::NavigationTransition transition {
        .type = operation.algorithm->navigation_type(),
        .loader = navigation ? navigation->loader() : move(population_loader),
    };
    navigable.did_commit_navigation(target_entry, changing_navigable.history_entry_updates, move(activated_navigable_state), operation.sequence_number, navigation_id, move(source_page), move(transition));

    // NB: Another operation's job for the document this replaced cannot run: destroying the document drops its tasks.
    //     This operation's job has ended already.
    if (&navigable.active_document() != replaced_document) {
        navigable.active_document().set_page_cover_hold(nullptr);
        if (navigable.is_top_level_traversable())
            operation.has_unactivated_load = false;
        end_history_jobs(navigable);
        ServiceWorkerRegistry::navigable_did_activate_document(navigable, navigation_id);
    }

    if (&navigable == this) {
        if (auto view = this->view(); view.has_value()) {
            if (&navigable.active_document() != replaced_document) {
                if (operation.is_browser_traversal())
                    view->did_traverse_to_another_document({}, replaced_document_id);
                view->did_change_active_document({});
            }
            // NB: The address bar can already show a pending navigation's URL while the old document
            //     is still visible. Only apply the destination's zoom after its document is activated.
            view->apply_zoom_for_current_host();
            view->send_force_dark_to_embedded_pages();
            view->m_external_url_request_policy.clear_page_request_allowance();
            if (view->on_top_level_navigation_commit)
                view->on_top_level_navigation_commit();
        }
    }
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document-and-its-descendants
void CanonicalTraversable::unload_a_document_and_its_descendants(CanonicalNavigable& navigable, RefPtr<WebContentPage> continuing_endpoint, UnloadReason reason, Function<void()> queue_document_unload_task)
{
    // 1. Assert: this is running within document's node navigable's traversable navigable's session history
    //    traversal queue.
    // NB: The UI process owns that queue. The recursion runs here because the descendant subtrees can be hosted by
    //     other WebContent processes.

    // NB: A document is unloaded in the page hosting it, whichever that is, before the document replacing it
    //     activates. That is the page continuing the invoking algorithm for the traversable's document, unless another
    //     page displays it while the view's process populates the document replacing it.
    NonnullRefPtr document = navigable.active_document();
    auto document_host = page_hosting(navigable);
    document->increment_unload_counter();

    unload_the_documents_of_child_navigables(navigable, reason, [this, document, navigable_id = navigable.id(), continuing_endpoint = move(continuing_endpoint), reason, document_host = move(document_host), queue_document_unload_task = move(queue_document_unload_task)] mutable {
        // 6. Queue a global task on the navigation and traversal task source given document's relevant global object
        //    to perform the following steps:
        //    1. If firePageSwapSteps is given, then run firePageSwapSteps.
        //    2. Unload document, passing along newDocument if it is not null.
        //    3. If afterAllUnloads was given, then run it.
        // NB: queue_document_unload_task dispatches this task to the page continuing the invoking algorithm. When
        //     another page hosts the document, that page unloads it first.
        if (!document_host || document_host == continuing_endpoint) {
            document->decrement_unload_counter();
            queue_document_unload_task();
            return;
        }
        // NB: Another page replaces or destroys the document. This one represents the navigable remotely from the
        //     moment the document is unloaded.
        run_document_unload_task(move(document_host), navigable_id, reason, Web::HTML::StopHostingAfterUnload::Yes, [document, queue_document_unload_task = move(queue_document_unload_task)] {
            document->decrement_unload_counter();
            queue_document_unload_task();
        });
    });
}

namespace {

// numberUnloaded, and the steps waiting until it equals the number of child navigables.
struct ChildNavigableUnloads : RefCounted<ChildNavigableUnloads> {
    ChildNavigableUnloads(size_t child_navigable_count, Function<void()> after_child_navigable_unloads)
        : child_navigable_count(child_navigable_count)
        , after_child_navigable_unloads(move(after_child_navigable_unloads))
    {
    }

    size_t number_unloaded { 0 };
    size_t child_navigable_count { 0 };
    Function<void()> after_child_navigable_unloads;
};

}

// Steps 2 to 5 of unload a document and its descendants, for navigable's active document.
void CanonicalTraversable::unload_the_documents_of_child_navigables(CanonicalNavigable const& navigable, UnloadReason reason, Function<void()> after_child_navigable_unloads)
{
    // 2. Let childNavigables be document's child navigables.
    Vector<Web::HTML::CrossProcessId> child_navigables;
    for (auto const& child_navigable : navigable.children())
        child_navigables.append(child_navigable->id());
    if (child_navigables.is_empty()) {
        after_child_navigable_unloads();
        return;
    }

    // 3. Let numberUnloaded be 0.
    auto unloads = adopt_ref(*new ChildNavigableUnloads(child_navigables.size(), move(after_child_navigable_unloads)));

    // 4. For each childNavigable of childNavigables [[ in what order? ]], queue a global task on the navigation and
    //    traversal task source given childNavigable's active window to perform the following steps:
    for (auto child_navigable_id : child_navigables) {
        // 1. Let incrementUnloaded be an algorithm step which increments numberUnloaded.
        auto increment_unloaded = [unloads] {
            ++unloads->number_unloaded;

            // 5. Wait until numberUnloaded equals childNavigable's size.
            if (unloads->number_unloaded == unloads->child_navigable_count)
                unloads->after_child_navigable_unloads();
        };

        // 2. Unload a document and its descendants given childNavigable's active document, null, and
        //    incrementUnloaded.
        // NB: A child navigable that is gone by then counts as unloaded.
        auto child_navigable = find(child_navigable_id);
        if (!child_navigable.has_value()) {
            increment_unloaded();
            continue;
        }
        // NB: A page unloads the documents it hosts even when an operation's jobs left it for the process replacing it.
        auto endpoint = page_hosting(*child_navigable);
        unload_the_documents_of_child_navigables(*child_navigable, reason, [this, endpoint = move(endpoint), child_navigable_id, reason, increment_unloaded = move(increment_unloaded)] mutable {
            // 6. Queue a global task on the navigation and traversal task source given document's relevant global
            //    object to perform the following steps:
            //    1. If firePageSwapSteps is given, then run firePageSwapSteps.
            //    2. Unload document, passing along newDocument if it is not null.
            //    3. If afterAllUnloads was given, then run it.
            run_document_unload_task(move(endpoint), child_navigable_id, reason, Web::HTML::StopHostingAfterUnload::No, move(increment_unloaded));
        });
    }
}

// The task step 6 of unload a document and its descendants queues, in the page hosting the document.
void CanonicalTraversable::run_document_unload_task(RefPtr<WebContentPage> endpoint, Web::HTML::CrossProcessId navigable_id, UnloadReason reason, Web::HTML::StopHostingAfterUnload stop_hosting_after_unload, Function<void()> after_unload)
{
    // A descendant or the beforeunload check may already have waited for this process.
    bool closing = reason == UnloadReason::TraversableClose;
    if (!endpoint || !endpoint->is_open() || (closing && ResponsivenessWatch::is_unresponsive(endpoint->client()))) {
        after_unload();
        return;
    }
    struct Completion : RefCounted<Completion> {
        AK_ALLOC_WITH_KMALLOC;
        Function<void()> after_unload;
    };
    auto completion = adopt_ref(*new Completion);
    completion->after_unload = move(after_unload);
    auto finish = [weak_this = make_weak_ptr<CanonicalTraversable>(), completion] {
        if (auto steps = move(completion->after_unload); weak_this && steps)
            steps();
    };
    RefPtr<ResponsivenessWatch> watch;
    if (closing)
        watch = ResponsivenessWatch::create(*endpoint, [finish] { finish(); });

    auto child_navigable_destruction = reason == UnloadReason::ChildNavigableDestruction && stop_hosting_after_unload == Web::HTML::StopHostingAfterUnload::Yes
        ? Web::HTML::ChildNavigableDestruction::Yes
        : Web::HTML::ChildNavigableDestruction::No;
    endpoint->async_run_descendant_unload_task(navigable_id, child_navigable_destruction, stop_hosting_after_unload, endpoint->history_requests().track([finish, watch = move(watch)](IPC::ReplyOr<void>) {
        finish();
    }));
}

void CanonicalTraversable::run_webdriver_commands_waiting_for_a_document()
{
    if (auto view = this->view(); view.has_value())
        view->run_webdriver_commands_waiting_for_a_document({});
}

RefPtr<WebContentPage> CanonicalTraversable::changing_job_endpoint(CanonicalNavigable const& navigable, CanonicalDocumentState const& target_document_state) const
{
    if (auto const& populated_document = target_document_state.populated_document; populated_document && populated_document->host())
        return populated_document->host();
    return page_hosting_or_closed_display_page(navigable);
}

// NB: A pending job's navigable is in the tree, so its document's page, or the page holding its container, is there: a
//     navigable whose container's page is lost is removed with it, ending its job.
NonnullRefPtr<WebContentPage> CanonicalTraversable::changing_job_endpoint(ChangingNavigable const& changing_navigable) const
{
    auto endpoint = changing_job_endpoint(changing_navigable.navigable(), *changing_navigable.target_entry->document_state);
    VERIFY(endpoint);
    return endpoint.release_nonnull();
}

void CanonicalTraversable::did_receive_child_navigable_unload_request(WebContentPage& source_page, Web::HTML::CrossProcessId navigable_id)
{
    auto navigable = find(navigable_id);
    if (!navigable.has_value()) {
        source_page.async_continue_child_navigable_destruction(navigable_id);
        return;
    }

    // AD-HOC: Child removal unloads the document tree before continuing the destroy a child navigable algorithm.
    // NB: The container holds a local navigable exactly when the requesting page hosts the document, so that page
    //     unloads it as it continues, having informed its navigation API itself; a remote navigable's document is
    //     unloaded in its host, which informs the navigation API there first.
    unload_a_document_and_its_descendants(*navigable, source_page, UnloadReason::ChildNavigableDestruction, [source_page = NonnullRefPtr<WebContentPage>(source_page), navigable_id] {
        source_page->async_continue_child_navigable_destruction(navigable_id);
    });
}

void CanonicalTraversable::end_history_jobs(CanonicalNavigable const& navigable, CanonicalDocument const* populated_document)
{
    // NB: A job ends now, but its run goes on later: It can go on to dispatch other jobs, which must not see the tree
    //     mid-change. An update of a nonchanging navigable needs no ending: the page it was sent to replies to it even
    //     if the navigable is gone, or is closed, which ends it.
    Vector<Web::HTML::CrossProcessId> operations_with_ended_jobs;
    for (auto& entry : m_history_operations) {
        auto& operation = *entry.value;
        if (auto* changing_navigable = operation.pending_changing_job(navigable.id()); changing_navigable && (!populated_document || changing_navigable->populated_document == populated_document)) {
            operation.algorithm->end_changing_navigable_job(*changing_navigable);
            operations_with_ended_jobs.append(operation.operation_id);
        }
    }
    if (operations_with_ended_jobs.is_empty())
        return;

    Core::deferred_invoke([this, weak_this = make_weak_ptr<CanonicalTraversable>(), operations_with_ended_jobs = move(operations_with_ended_jobs)] {
        if (!weak_this)
            return;
        for (auto operation_id : operations_with_ended_jobs) {
            if (auto* operation = find_history_operation(operation_id))
                operation->algorithm->process_changing_navigable_continuations();
        }
    });
}

void CanonicalTraversable::check_if_unloading_is_canceled(ApplyHistoryStep& run, Vector<Web::HTML::CrossProcessId> navigables_that_need_before_unload, Function<void(Web::HTML::CheckIfUnloadingIsCanceledResult)> on_complete)
{
    auto& operation = run.operation();
    PendingBeforeunloadCheck check;
    check.on_complete = [this, operation_id = operation.operation_id, on_complete = move(on_complete)](Web::HTML::CheckIfUnloadingIsCanceledResult result) {
        auto* operation = find_history_operation(operation_id);
        if (!operation)
            return;
        operation->beforeunload_check_id.clear();
        on_complete(result);
    };
    auto check_id = check_if_unloading_is_canceled(move(navigables_that_need_before_unload), move(check), &run);
    // NB: A check that finishes before it returns has no ID left to record. The operation it may have finished is not
    //     destroyed until later.
    operation.beforeunload_check_id = check_id;
}

void CanonicalTraversable::queue_navigation_api_state_clear_task(ApplyHistoryStep& run, ChangingNavigable& changing_navigable)
{
    auto endpoint = page_hosting_or_closed_display_page(changing_navigable.navigable());
    VERIFY(endpoint);
    add_history_operation_completion_endpoint(run.operation(), *endpoint);
    endpoint->async_queue_navigation_api_state_clear_task(changing_navigable.id);
}

bool CanonicalTraversable::update_nonchanging_navigable_history_step_state(ApplyHistoryStep& run, Web::HTML::CrossProcessId navigable_id, Web::HTML::HistoryObjectLengthAndIndex history_object_length_and_index)
{
    auto& operation = run.operation();
    auto navigable = find(navigable_id);
    RefPtr<WebContentPage> endpoint = navigable.has_value() ? page_hosting(*navigable) : nullptr;
    if (!endpoint || !endpoint->is_open())
        return false;
    add_history_operation_completion_endpoint(operation, *endpoint);
    Optional<Web::HTML::SessionHistoryEntryIdentity> oldest_entry;
    if (auto entries = m_session_history.get_session_history_entries(*navigable); entries.has_value() && !entries->is_empty())
        oldest_entry = entries->first()->identity();
    endpoint->async_update_nonchanging_navigable_history_state(navigable_id,
        history_object_length_and_index.script_history_length, history_object_length_and_index.script_history_index, oldest_entry,
        endpoint->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), operation_id = operation.operation_id, endpoint](IPC::ReplyOr<void> reply) {
            if (!weak_this || ((reply.is_error() || !endpoint->is_open()) && !weak_this->display_page()->is_open()))
                return;
            if (auto* run = weak_this->find_history_step_run(operation_id))
                run->nonchanging_navigable_updated();
        }));
    return true;
}

HistoryOperation* CanonicalTraversable::register_history_operation(NonnullOwnPtr<HistoryOperation> owned_operation)
{
    auto* operation = owned_operation.ptr();
    auto operation_id = operation->operation_id;

    // Operation IDs are namespaced per initiating process. Never replace a live operation with a duplicate.
    if (m_history_operations.set(operation_id, move(owned_operation), AK::HashSetExistingEntryBehavior::Keep) == HashSetResult::KeptExistingEntry) {
        dbgln("Refusing history operation with duplicate id {}", operation_id);
        return nullptr;
    }
    return operation;
}

void CanonicalTraversable::run_history_operation_at_queue_position(HistoryOperation* operation, NonnullRefPtr<Core::Promise<Empty>> promise)
{
    if (!operation) {
        promise->resolve({});
        return;
    }

    // The traversal queue can outlive the page that appended the steps.
    if (operation->requesting_page && !operation->requesting_page->is_open()) {
        if (auto const* parameters = operation->parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>()) {
            if (auto navigable = find(parameters->navigable_id); navigable.has_value())
                navigable->did_finish_finalizing_navigation(parameters->navigation_id);
        }
        m_history_operations.remove(operation->operation_id);
        promise->resolve({});
        return;
    }
    operation->queue_promise = move(promise);
    run_history_operation(*operation);
}

bool CanonicalTraversable::has_history_queue_turn(HistoryOperation const& operation) const
{
    return operation.queue_promise;
}

bool CanonicalTraversable::has_run_outside_the_queue() const
{
    return any_of(m_history_operations, [](auto const& entry) { return entry.value->algorithm && !entry.value->queue_promise; });
}

bool CanonicalTraversable::has_to_wait_for(SessionHistoryTraversalQueue::WaitFor wait_for) const
{
    // NB: A press that has yet to begin has its own place in the queue, behind what was queued before it.
    if (m_running_traversal && m_running_traversal->algorithm)
        return true;
    return wait_for == SessionHistoryTraversalQueue::WaitFor::AllLoads && has_run_outside_the_queue();
}

// The operation has only loads left to wait for. Writes and navigations that are ready don't wait for them.
void CanonicalTraversable::end_history_queue_turn(HistoryOperation& operation)
{
    if (operation.algorithm->committed_step().has_value()) {
        if (auto view = this->view(); view.has_value())
            view->did_commit_history_step();
    }
    session_history_changed();

    // NB: Resolving the queue promise can synchronously start the next queued operation.
    operation.queue_promise.release_nonnull()->resolve({});
}

void CanonicalTraversable::append_history_queue_turn(HistoryOperation& operation)
{
    m_history_traversal_queue.append_session_history_traversal_steps([this, operation_id = operation.operation_id](NonnullRefPtr<Core::Promise<Empty>> promise) {
        auto* operation = find_history_operation(operation_id);
        if (!operation) {
            promise->resolve({});
            return;
        }
        operation->queue_promise = move(promise);
        operation->algorithm->go_on_in_a_later_turn();
    });
}

HistoryOperation& CanonicalTraversable::begin_browser_history_traversal(i32 target_step, bool check_for_cancelation, Function<void()> on_ready)
{
    auto operation_id = Application::the().allocate_ui_process_cross_process_id();
    auto owned_operation = make<HistoryOperation>(operation_id, HistoryOperation::BrowserTraversal { target_step, check_for_cancelation, move(on_ready) }, next_sequence_number());
    auto* operation = owned_operation.ptr();
    m_history_operations.set(operation_id, move(owned_operation));
    VERIFY(!m_running_traversal);
    m_running_traversal = operation;
    auto view = this->view();
    VERIFY(view.has_value());
    view->will_apply_history_traversal_step(operation_id);
    return *operation;
}

void CanonicalTraversable::run_browser_history_traversal_at_queue_position(i32 target_step, bool check_for_cancelation, Function<void()> on_ready, NonnullRefPtr<Core::Promise<Empty>> promise)
{
    auto& operation = begin_browser_history_traversal(target_step, check_for_cancelation, move(on_ready));
    run_history_operation_at_queue_position(&operation, move(promise));
}

void CanonicalTraversable::append_history_queue_steps(SessionHistoryTraversalSteps steps)
{
    m_history_traversal_queue.append_session_history_traversal_steps(move(steps), SessionHistoryTraversalQueue::WaitFor::AllLoads);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
// 3. Let newEntry be a new session history entry, with
//      document state: activeEntry's document state
// NB: Navigating to a fragment does the same. The process hosting the navigable's active document reports the entry's
//     other fields.
NonnullRefPtr<CanonicalSessionHistoryEntry> CanonicalTraversable::session_history_entry_for(CanonicalNavigable const& navigable, Web::HTML::SameDocumentNavigationEntry const& same_document_entry) const
{
    auto entry = CanonicalSessionHistoryEntry::create(navigable.active_session_history_entry()->document_state);
    entry->url = same_document_entry.url;
    entry->directive_state_id = same_document_entry.directive_state_id;
    entry->directive_state_value = same_document_entry.directive_state_value;
    entry->classic_history_api_state = same_document_entry.classic_history_api_state;
    entry->navigation_api_state = same_document_entry.navigation_api_state;
    entry->navigation_api_key = same_document_entry.navigation_api_key;
    entry->navigation_api_id = same_document_entry.navigation_api_id;
    entry->scroll_restoration_mode = same_document_entry.scroll_restoration_mode;
    entry->scroll_position_data = same_document_entry.scroll_position_data;
    return entry;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
// NB: The page conducting a navigation asks to finalize it after the navigation and traversal task runs.
//     The UI process already has the history entry for navigations it prepared.
void CanonicalTraversable::did_attempt_to_populate_the_history_entry_document(WebContentPage& source_page, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const& parameters)
{
    auto navigable = find(parameters.navigable_id);
    if (!navigable.has_value())
        return;
    auto navigation = navigable->navigation_with_id(parameters.navigation_id);
    if (!navigation || navigation->is_finalizing() || navigation->host() != &source_page)
        return;

    if (navigation->state.has<CanonicalNavigation::EvaluatingJavaScriptURL>()) {
        // NB: Step 3 clears the ongoing navigation before the Hub knows whether it can accept the document.
        auto tracked_load_id = navigable->tracked_load_navigation_id();
        if (parameters.javascript_url_history_entry.has_value() && parameters.document_id.has_value())
            navigate_to_a_javascript_url(source_page, *navigable, *navigation, parameters);
        if (!navigation->history_entry) {
            navigable->did_cancel_navigation(parameters.navigation_id, move(tracked_load_id));
            return;
        }
    }

    RefPtr<NavigationLoader> loader;
    if (auto* populating = navigation->state.get_pointer<CanonicalNavigation::Populating>())
        loader = move(populating->loader);
    navigation->page = source_page;
    navigation->state = CanonicalNavigation::Finalizing { move(loader) };

    if (auto finalizing_loader = navigation->loader(); finalizing_loader && navigation->history_entry)
        navigable->apply_history_entry_updates(*navigation->history_entry, finalizing_loader->history_entry_updates());
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#evaluate-a-javascript:-url
static NonnullRefPtr<CanonicalDocument> evaluate_javascript_url(CanonicalNavigable& target_navigable, URL::URL const& url, URL::Origin const& new_document_origin, Web::HTML::TargetSnapshotParams const& target_snapshot_params, Web::HTML::CrossProcessId document_id, Optional<Web::HTML::EnvironmentId> const& environment_id)
{
    // NB: The renderer runs steps 1-9, and reports only a result that is a String.

    // 10. Let response be a new response with
    //     URL: targetNavigable's active document's URL
    //     header list: « (`Content-Type`, `text/html;charset=utf-8`) »
    //     body: the UTF-8 encoding of result, as a body
    // NB: Only the renderer's newDocument reads the header list and body.
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ target_navigable.active_document_url() });

    // 11. Let policyContainer be targetNavigable's active document's policy container.
    // NB: The Hub records only the embedder policy and CSP-derived sandboxing flags of a document's policy container.
    auto policy_container = Web::HTML::PolicyContainer::create();
    policy_container->embedder_policy = target_navigable.active_document().embedder_policy();

    // 12. Let finalSandboxFlags be policyContainer's CSP list's CSP-derived sandboxing flags.
    // AD-HOC: Include the target's sandbox at navigation start. See https://github.com/whatwg/html/issues/12563
    auto csp_derived_sandboxing_flags = target_navigable.active_document().csp_derived_sandboxing_flags();
    auto final_sandbox_flags = target_snapshot_params.sandboxing_flags | csp_derived_sandboxing_flags;

    // 13. Let coop be targetNavigable's active document's opener policy.
    auto const& coop = target_navigable.active_document().opener_policy();

    // 14. Let coopEnforcementResult be a new opener policy enforcement result with
    //     url: url
    //     origin: newDocumentOrigin
    //     opener policy: coop
    Web::HTML::OpenerPolicyEnforcementResult coop_enforcement_result { .url = url, .origin = new_document_origin, .opener_policy = coop };

    // 15. Let navigationParams be a new navigation params, with
    //     id: navigationId
    //     navigable: targetNavigable
    //     request: null
    //     response: response
    //     fetch controller: null
    //     commit early hints: null
    //     COOP enforcement result: coopEnforcementResult
    //     reserved environment: null
    //     origin: newDocumentOrigin
    //     policy container: policyContainer
    //     final sandboxing flag set: finalSandboxFlags
    //     iframe element referrer policy: targetSnapshotParams's iframe element referrer policy
    //     opener policy: coop
    //     navigation timing type: "navigate"
    //     about base URL: targetNavigable's active document's about base URL
    //     user involvement: userInvolvement
    NavigationParams navigation_params {
        .request = {},
        .response = move(response),
        .fetch_timing_info = {},
        .coop_enforcement_result = move(coop_enforcement_result),
        .reserved_environment = {},
        .origin = new_document_origin,
        .policy_container = move(policy_container),
        .final_sandboxing_flag_set = final_sandbox_flags,
        .iframe_element_referrer_policy = target_snapshot_params.iframe_element_referrer_policy,
        .opener_policy = coop,
        .about_base_url = target_navigable.active_session_history_entry()->document_state->about_base_url,
    };

    // 16. Return the result of loading an HTML document given navigationParams.
    auto new_document = target_navigable.create_and_initialize_a_document(navigation_params, document_id, CanonicalNavigable::ReuseInitialWindow::Yes, environment_id).document;
    new_document->set_csp_derived_sandboxing_flags(csp_derived_sandboxing_flags);
    return new_document;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-to-a-javascript:-url
void CanonicalTraversable::navigate_to_a_javascript_url(WebContentPage& source_page, CanonicalNavigable& target_navigable, CanonicalNavigation& navigation, Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const& parameters)
{
    auto const& reported_entry = *parameters.javascript_url_history_entry;
    auto const& target = navigation.state.get<CanonicalNavigation::EvaluatingJavaScriptURL>().target;

    // 3. Set the ongoing navigation for targetNavigable to null.
    // AD-HOC: A later navigation may have superseded this one.
    if (auto ongoing_navigation_id = target_navigable.ongoing_navigation_id(); ongoing_navigation_id.has_value() && *ongoing_navigation_id == parameters.navigation_id)
        target_navigable.clear_ongoing_navigation();

    // 4. If initiatorOrigin is not same origin-domain with targetNavigable's active document's origin, then return.
    if (!reported_entry.initiator_origin.is_same_origin_domain(target_navigable.active_document().origin()))
        return;

    // AD-HOC: The new document would inherit initiatorOrigin even though the target requires an opaque origin.
    if (has_flag(target.target_snapshot_params.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedOrigin))
        return;

    // AD-HOC: Without document.domain, an initiatorOrigin that passes is the active document's origin, so use the Hub's.
    // FIXME: Once document.domain exists, take initiatorOrigin from a source document that the start request names.
    auto const& initiator_origin = target_navigable.active_document().origin();

    // NB: The new document has the environment of the active document's window, which it reuses, or one the renderer derived.
    if (parameters.environment_id.has_value()) {
        auto const& environment_id = *parameters.environment_id;
        auto is_active_window_environment = target_navigable.active_document().relevant_global_object().relevant_settings_object().id() == environment_id;
        if (!is_active_window_environment && environment_id != Web::HTML::derive_environment_id(*source_page.client().renderer_seed(), *parameters.document_id))
            return;
    }

    // 5. If the result of should navigation request of type be blocked by Content Security Policy? given request and cspNavigationType is "Blocked", then return.
    // NB: The renderer runs step 5, and step 7 for a null newDocument.

    // 6. Let newDocument be the result of evaluating a javascript: URL given targetNavigable, request's URL, initiatorOrigin, userInvolvement, and navigationId.
    auto new_document = evaluate_javascript_url(target_navigable, navigation.url, initiator_origin, target.target_snapshot_params, *parameters.document_id, parameters.environment_id);

    // 8. Assert: initiatorOrigin is newDocument's origin.
    VERIFY(initiator_origin == new_document->origin());

    // 9. Let entryToReplace be targetNavigable's active session history entry.
    // NB: The active entry's same-document navigation may still be queued in the Hub.
    auto entry_to_replace = target_navigable.active_session_history_entry();
    for (auto const& entry : queued_same_document_session_history_entries(target_navigable)) {
        if (entry->identity() == reported_entry.entry_to_replace && entry->document_state->document == &target_navigable.active_document())
            entry_to_replace = entry;
    }

    // 10. Let oldDocState be entryToReplace's document state.
    auto const& old_doc_state = *entry_to_replace->document_state;

    // 11. Let documentState be a new document state with
    //     document: newDocument
    //     history policy container: a clone of the oldDocState's history policy container if it is non-null; null otherwise
    //     request referrer: oldDocState's request referrer
    //     request referrer policy: oldDocState's request referrer policy
    //     initiator origin: initiatorOrigin
    //     origin: initiatorOrigin
    //     about base URL: oldDocState's about base URL
    //     resource: null
    //     ever populated: true
    //     navigable target name: oldDocState's navigable target name
    // NB: newDocument becomes documentState's document when historyEntry is activated.
    auto document_state = CanonicalDocumentState::create(reported_entry.document_state_id);
    document_state->history_policy_container = old_doc_state.history_policy_container;
    document_state->request_referrer = old_doc_state.request_referrer;
    document_state->request_referrer_policy = old_doc_state.request_referrer_policy;
    document_state->initiator = target_navigable.active_document().as_creator();
    document_state->origin = initiator_origin;
    document_state->about_base_url = old_doc_state.about_base_url;
    document_state->ever_populated = true;
    document_state->navigable_target_name = old_doc_state.navigable_target_name;
    // NB: Preserve the original navigation's fetch metadata.
    document_state->user_agent_initiated = old_doc_state.user_agent_initiated;
    document_state->navigation_same_site_status = old_doc_state.navigation_same_site_status;

    // 12. Let historyEntry be a new session history entry, with
    //     URL: entryToReplace's URL
    //     document state: documentState
    auto history_entry = CanonicalSessionHistoryEntry::create(move(document_state));
    history_entry->url = entry_to_replace->url;
    history_entry->classic_history_api_state = Web::HTML::storage_serialization_record_for_null();
    history_entry->navigation_api_state = Web::HTML::storage_serialization_record_for_undefined();
    history_entry->navigation_api_key = reported_entry.navigation_api_key;
    history_entry->navigation_api_id = reported_entry.navigation_api_id;
    history_entry->directive_state_id = reported_entry.directive_state_id;

    // 13. Append session history traversal steps to targetNavigable's traversable navigable to finalize a
    //     cross-document navigation with targetNavigable, historyHandling, userInvolvement, and historyEntry.
    target_navigable.populate_document_for_javascript_url(navigation, move(history_entry), move(new_document));
}

void CanonicalTraversable::enqueue_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationParameters request, RefPtr<WebContentPage> requesting_page, Optional<ReloadRequest> reload_request)
{
    // A page resumes the traversal that the navigate event it fired paused, once.
    Optional<PausedTraversal> resumed_traversal;
    if (auto const* resume = request.get_pointer<Web::ResumeTraverseHistoryOperationParameters>()) {
        auto paused_traversal = m_paused_traversals.find(resume->check_id);
        if (paused_traversal == m_paused_traversals.end() || paused_traversal->value.page != requesting_page.ptr()) {
            if (requesting_page)
                requesting_page->async_complete_history_operation(operation_id, {}, {}, m_session_history.size());
            return;
        }
        resumed_traversal = m_paused_traversals.take(resume->check_id);
    }

    auto sequence_number = next_sequence_number();

    if (auto const* parameters = request.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>(); parameters && requesting_page)
        did_attempt_to_populate_the_history_entry_document(*requesting_page, *parameters);

    RefPtr<CanonicalSessionHistoryEntry> target_entry;
    if (auto const* parameters = request.get_pointer<Web::FinalizeSameDocumentNavigationHistoryOperationParameters>()) {
        // https://html.spec.whatwg.org/multipage/browsing-the-web.html#url-and-history-update-steps
        // NB: The process hosting navigable's active document ran these steps, and reports newEntry with the
        //     synchronous navigation steps it appended. Those steps make newEntry navigable's active entry here: the
        //     steps creating navigable's nested history can still be ahead of them in the queue, and until those have
        //     run there is no session history to hold newEntry.
        if (auto navigable = find(parameters->navigable_id); navigable.has_value()) {
            if (parameters->previous_entry_persisted_state.has_value())
                update_session_history_entry_persisted_state(*navigable, *parameters->previous_entry_persisted_state);
            target_entry = session_history_entry_for(*navigable, parameters->target_entry);
            session_history_changed();
        }
    }

    // A traversal's source document is in the process that requested it, which need not host the navigables whose
    // entries the traversal populates.
    Optional<WebContentPage::SourceOfNavigation> source;
    auto const* source_snapshot_params = request.visit(
        [](Web::TraverseByDeltaHistoryOperationParameters const& parameters) { return &parameters.source_snapshot_params; },
        [](Web::NavigationAPITraverseHistoryOperationParameters const& parameters) { return &parameters.source_snapshot_params; },
        [](auto const&) -> Web::HTML::NavigationSourceSnapshot const* { return nullptr; });
    if (source_snapshot_params && source_snapshot_params->fetch_client.has_value() && requesting_page) {
        source = WebContentPage::find_source_of_navigation(requesting_page->client(), *source_snapshot_params->fetch_client);
        if (source.has_value() && source->client_context->top_level_traversable_id != id())
            source.clear();
    }

    auto operation = make<HistoryOperation>(operation_id, move(request), sequence_number, move(requesting_page), move(target_entry));
    operation->source = move(source);
    operation->reload_request = move(reload_request);
    operation->resumed_traversal = move(resumed_traversal);
    enqueue_history_operation(move(operation));
}

void CanonicalTraversable::enqueue_history_operation(NonnullOwnPtr<HistoryOperation> owned_operation)
{
    auto& operation = *owned_operation;

    // A close or a traversal resumption can be canceled before its steps run. Register it now so that
    // removing it from the table cancels those steps. The queue owns all other operations until they run.
    if (operation.is_close() || operation.parameters.has<Web::ResumeTraverseHistoryOperationParameters>()) {
        auto* registered = register_history_operation(move(owned_operation));
        if (!registered)
            return;
        m_history_traversal_queue.append_session_history_traversal_steps([this, operation = registered->make_weak_ptr()](NonnullRefPtr<Core::Promise<Empty>> promise) {
            run_history_operation_at_queue_position(operation.ptr(), move(promise));
        },
            registered->is_close() ? SessionHistoryTraversalQueue::WaitFor::Nothing : SessionHistoryTraversalQueue::WaitFor::RunningTraversal);
        if (registered->is_close())
            watch_history_steps_ahead_of_close(*registered);
        return;
    }

    auto steps = [this, owned_operation = move(owned_operation)](NonnullRefPtr<Core::Promise<Empty>> promise) mutable {
        run_history_operation_at_queue_position(register_history_operation(move(owned_operation)), move(promise));
    };

    if (auto const* parameters = operation.parameters.get_pointer<Web::FinalizeSameDocumentNavigationHistoryOperationParameters>()) {
        m_history_traversal_queue.append_session_history_synchronous_navigation_steps(parameters->navigable_id, operation.target_entry, move(steps));
        return;
    }

    auto wait_for = SessionHistoryTraversalQueue::WaitFor::Nothing;
    if (operation.is_script_traversal() || operation.is_reload() || operation.parameters.has<Web::FlushSessionHistoryTraversalQueueOperationParameters>())
        wait_for = operation.requesting_page ? SessionHistoryTraversalQueue::WaitFor::AllLoads : SessionHistoryTraversalQueue::WaitFor::RunningTraversal;
    m_history_traversal_queue.append_session_history_traversal_steps(move(steps), wait_for);
}

// Finishes the history steps ahead of a close once a page that owes a reply stops responding.
void CanonicalTraversable::watch_history_steps_ahead_of_close(HistoryOperation& close)
{
    auto pages_owing_a_reply = [this] {
        Vector<NonnullRefPtr<WebContentPage>> pages;
        for_each_hosting_page([&](WebContentPage& page) {
            if (!page.history_requests().is_empty())
                pages.append(page);
        });
        return pages;
    };
    close.close().responsiveness_watch = ResponsivenessWatch::create_following(move(pages_owing_a_reply), [this, close = close.make_weak_ptr()] {
        // Finishing an operation starts the next queued steps, which can be those of the close.
        while (close && !close->close().steps_started) {
            if (!finish_a_running_history_operation()) {
                watch_history_steps_ahead_of_close(*close);
                return;
            }
        }
    });
}

void CanonicalTraversable::revoke_history_operation(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id)
{
    // Only the page that intercepted the traversal can revoke its resumption, and only before the steps start.
    auto* operation = find_history_operation(operation_id);
    if (!operation || operation->requesting_page != &source_page)
        return;
    if (operation->queue_promise || operation->algorithm || !operation->parameters.has<Web::ResumeTraverseHistoryOperationParameters>())
        return;
    m_history_operations.remove(operation_id);
    source_page.async_complete_history_operation(operation_id, {}, {}, m_session_history.size());
}

// NB: The browser's controls show the target from now on.
HistoryOperation& CanonicalTraversable::enqueue_browser_history_traversal(i32 target_step, bool check_for_cancelation, Function<void()> on_ready)
{
    auto& operation = begin_browser_history_traversal(target_step, check_for_cancelation, move(on_ready));
    m_history_traversal_queue.append_session_history_traversal_steps([this, operation_id = operation.operation_id](NonnullRefPtr<Core::Promise<Empty>> promise) {
        auto* operation = find_history_operation(operation_id);
        // A navigation that is newer than the press goes on instead.
        if (operation && operation->browser_traversal().check_for_cancelation && has_uncommitted_navigation()) {
            finish_history_operation(operation_id, Web::HistoryTraversalAborted {});
            operation = nullptr;
        }
        run_history_operation_at_queue_position(operation, move(promise));
    });
    return operation;
}

void CanonicalTraversable::apply_history_step(HistoryOperation& operation, i32 step, bool check_for_cancelation, Optional<Web::HTML::CrossProcessId> initiator_to_check, Web::HTML::UserNavigationInvolvement user_involvement, Optional<Web::Bindings::NavigationType> navigation_type, Optional<Web::HTML::NavigationSourceSnapshot> source_snapshot_params)
{
    VERIFY(!operation.algorithm);
    operation.algorithm = make<ApplyHistoryStep>(*this, operation, operation.operation_id, operation.sequence_number, step, check_for_cancelation, initiator_to_check, move(source_snapshot_params), user_involvement, navigation_type);
    operation.algorithm->apply_the_history_step();
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-push/replace-history-step
void CanonicalTraversable::apply_the_push_or_replace_history_step(HistoryOperation& operation, i32 step, Web::HTML::HistoryHandlingBehavior history_handling, Web::HTML::UserNavigationInvolvement user_involvement)
{
    auto navigation_type = history_handling == Web::HTML::HistoryHandlingBehavior::Push
        ? Web::Bindings::NavigationType::Push
        : Web::Bindings::NavigationType::Replace;

    // 1. Return the result of applying the history step step to traversable given false, null, null, userInvolvement, and historyHandling.
    apply_history_step(operation, step, false, {}, user_involvement, navigation_type);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-reload-history-step
void CanonicalTraversable::apply_the_reload_history_step(HistoryOperation& operation, Web::ReloadHistoryOperationParameters const& parameters)
{
    // 1. Let step be traversable's current session history step.
    auto step = m_session_history.current_step();

    // AD-HOC: Reload sets reload pending before queueing these steps, on a document state that pushState() and fragment
    //         entries share, so a traversal to one of them queued ahead of the reload would fetch its URL instead. It is
    //         set here, and a reload of one document only while navigable still displays that document.
    auto navigable = find(parameters.navigable_id);
    RefPtr entry = navigable.has_value() ? navigable->active_session_history_entry() : nullptr;
    auto const& reload_request = operation.reload_request;
    auto is_of_another_document = entry && reload_request.has_value() && reload_request->document.has_value() && navigable->active_document().id() != reload_request->document->id;
    if (!entry || !reload_request.has_value() || is_of_another_document) {
        // NB: This reload has not set reload pending yet, so any that is set is left alone.
        did_not_apply_reload(parameters.navigable_id, nullptr, reload_navigation_id(operation.operation_id));
        finish_history_operation(operation.operation_id);
        return;
    }
    entry->document_state->reload_pending = true;
    entry->document_state->reload_bypasses_cache = reload_request->bypasses_cache;
    operation.target_entry = entry;
    session_history_changed();

    if (auto navigation_id = reload_navigation_id(operation.operation_id); navigation_id.has_value()) {
        if (auto* bidi = WebDriverBiDi::the())
            bidi->navigation_started(*this, { .id = navigation_id, .status = WebDriverBiDi::NavigationStatusType::Pending, .url = active_document_url() });
    }

    // 2. Return the result of applying the history step step to traversable given true, null, null, userInvolvement, and "reload".
    apply_history_step(operation, step, true, {}, parameters.user_involvement, Web::Bindings::NavigationType::Reload);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-traverse-history-step
void CanonicalTraversable::apply_the_traverse_history_step(HistoryOperation& operation, i32 step, Optional<Web::HTML::NavigationSourceSnapshot> source_snapshot_params, Optional<Web::HTML::CrossProcessId> initiator_to_check, Web::HTML::UserNavigationInvolvement user_involvement)
{
    // 1. Return the result of applying the history step step to traversable given true, sourceSnapshotParams, initiatorToCheck, userInvolvement, and "traverse".
    apply_history_step(operation, step, true, initiator_to_check, user_involvement, Web::Bindings::NavigationType::Traverse, move(source_snapshot_params));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#resume-applying-the-traverse-history-step
void CanonicalTraversable::resume_applying_the_traverse_history_step(HistoryOperation& operation, i32 step, Web::HTML::UserNavigationInvolvement user_involvement)
{
    // Apply step to traversable given false, null, null, userInvolvement, and "traverse".
    apply_history_step(operation, step, false, {}, user_involvement, Web::Bindings::NavigationType::Traverse);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#update-for-navigable-creation/destruction
void CanonicalTraversable::update_for_navigable_creation_or_destruction(HistoryOperation& operation)
{
    // 1. Let step be traversable's current session history step.
    auto step = m_session_history.current_step();

    // 2. Return the result of applying the history step step to traversable given false, null, null, "none", and null.
    apply_history_step(operation, step, false, {}, Web::HTML::UserNavigationInvolvement::None, {});
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta
// NB: The session history traversal steps that step 4 appends. The page holding sourceDocument ran the steps before it.
void CanonicalTraversable::traverse_the_history_by_a_delta_at_queue_position(HistoryOperation& operation, Web::TraverseByDeltaHistoryOperationParameters const& request)
{
    // NB: step_at_delta() runs steps 1 to 4.
    auto target_step = m_session_history.step_at_delta(request.delta);
    if (!target_step.has_value()) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // 5. Apply the traverse history step allSteps[targetStepIndex] to traversable, given sourceSnapshotParams,
    //    initiatorToCheck, and userInvolvement.
    apply_the_traverse_history_step(operation, *target_step, request.source_snapshot_params, request.initiator_to_check, Web::HTML::UserNavigationInvolvement::None);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#performing-a-navigation-api-traversal
void CanonicalTraversable::perform_a_navigation_api_traversal_at_queue_position(HistoryOperation& operation, Web::NavigationAPITraverseHistoryOperationParameters const& request)
{
    // The substeps of steps 12.2 and 12.3:
    // 1. Queue a global task on the navigation and traversal task source given navigation's relevant global object to
    //    reject the finished promise for apiMethodTracker with an "InvalidStateError" DOMException.
    // 2. Abort these steps.
    auto reject_and_abort = [&] {
        finish_history_operation(operation.operation_id, Web::NavigationAPITraversalRejected {});
    };

    // 12.1. Let navigableSHEs be the result of getting session history entries given navigable.
    // 12.2. Let targetSHE be the session history entry in navigableSHEs whose navigation API key is key. If no such
    //       entry exists, then:
    // NB: The requesting process can still have a navigable this session history no longer has.
    auto navigable = find(request.navigable_id);
    RefPtr<CanonicalSessionHistoryEntry> target_entry;
    if (navigable.has_value()) {
        if (auto navigable_session_history_entries = m_session_history.get_session_history_entries(*navigable); navigable_session_history_entries.has_value()) {
            auto entry = navigable_session_history_entries->find_if([&](auto const& entry) {
                return entry->navigation_api_key == request.key;
            });
            if (entry != navigable_session_history_entries->end())
                target_entry = *entry;
        }
    }
    if (!target_entry) {
        reject_and_abort();
        return;
    }

    // 12.3. If targetSHE is navigable's active session history entry, then:
    if (auto const& active_entry = navigable->active_session_history_entry(); active_entry && active_entry->identity() == target_entry->identity()) {
        reject_and_abort();
        return;
    }

    // INTEROP: targetSHE stays navigable's current entry for every step until navigable's next entry. When going
    //          back, traverse to the nearest of those steps instead of targetSHE's step, so that other navigables
    //          are not traversed along with it.
    auto target_step = *m_session_history.step_of(*target_entry);
    if (target_step < m_session_history.current_step()) {
        target_step = *m_session_history.used_steps().last_matching([&](auto step) {
            auto const* entry_at_step = m_session_history.get_the_target_history_entry(*navigable, step);
            return step < m_session_history.current_step() && entry_at_step && entry_at_step->identity() == target_entry->identity();
        });
    }

    // 12.4. Let result be the result of applying the traverse history step given by targetSHE's step to traversable,
    //       given sourceSnapshotParams, navigable, and "none".
    apply_the_traverse_history_step(operation, target_step, request.source_snapshot_params, request.navigable_id, Web::HTML::UserNavigationInvolvement::None);

    // Steps 12.5-12.6 are handled in Navigation's relevant realm when the requesting process learns the result.
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-same-document-navigation
void CanonicalTraversable::finalize_a_same_document_navigation(HistoryOperation& operation, Web::FinalizeSameDocumentNavigationHistoryOperationParameters const& request)
{
    VERIFY(request.entry_to_replace.has_value() == (request.history_handling == Web::HTML::HistoryHandlingBehavior::Replace));
    auto target_navigable = find(request.navigable_id);
    if (!target_navigable.has_value()) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // 1. Assert: this is running on traversable's session history traversal queue.
    VERIFY(operation.queue_promise);
    VERIFY(!operation.queue_promise->is_resolved() && !operation.queue_promise->is_rejected());
    VERIFY(&target_navigable->top_level_traversable() == this);

    auto target_entry = operation.target_entry;

    // 2. If targetNavigable's active session history entry is not targetEntry, then return.
    // AD-HOC: WebContent performs this object-identity check synchronously before enqueueing. Repeating
    // it against the later canonical active entry would incorrectly discard back-to-back synchronous pushState()
    // calls; Firefox and Chromium preserve both entries.
    //
    // AD-HOC: The document that made the navigation can still have been replaced by the time this queue position
    //         is reached: a cross-document navigation that committed ahead of it unloads that document, and that
    //         document can push entries until it is destroyed (e.g. from pagehide, or from a timer that fires
    //         during the commit). Such a stale finalization must not be applied. Its target entry belongs to a
    //         document that is no longer active, so applying it would traverse across documents and populate the
    //         unloaded document again, replacing the one that just committed. A reload commits a new document into
    //         the same document state, so it is the document that is compared.
    auto const& active_document = target_navigable->active_session_history_entry()->document_state->document;
    if (!target_entry || !active_document || active_document->id() != request.document_id) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // 3. Let targetStep be null.
    Optional<i32> target_step;

    // 4. Let targetEntries be the result of getting session history entries for targetNavigable.
    auto target_entries = m_session_history.get_session_history_entries(*target_navigable);
    if (!target_entries.has_value()) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // AD-HOC: The active entry of a navigable whose history is being reconstructed, which is that of its initial
    //         about:blank, is not among its session history entries.
    if (!any_of(*target_entries, [&](auto const& entry) { return entry->document_state == target_entry->document_state; })) {
        finish_history_operation(operation.operation_id);
        return;
    }

    auto current_step = m_session_history.current_step();

    // 5. If entryToReplace is null:
    if (!request.entry_to_replace.has_value()) {
        // 5.1. Clear the forward session history of traversable.
        // 5.2. Set targetStep to traversable's current session history step + 1.
        // 5.3. Set targetEntry's step to targetStep.
        // 5.4. Append targetEntry to targetEntries.
        target_step = m_session_history.push_session_history_entry(*target_navigable, *target_entry);
    }
    // Otherwise:
    else {
        auto entry_to_replace = target_entries->find_if([&](auto const& entry) {
            return entry->identity() == *request.entry_to_replace;
        });
        if (entry_to_replace == target_entries->end()) {
            finish_history_operation(operation.operation_id);
            return;
        }

        auto replaces_current_entry = target_navigable->current_session_history_entry_is(**entry_to_replace);

        // 5.1. Replace entryToReplace with targetEntry in targetEntries.
        // 5.2. Set targetEntry's step to entryToReplace's step.
        auto replaced = m_session_history.replace_session_history_entry(*target_navigable, **entry_to_replace, *target_entry);
        VERIFY(replaced);

        // AD-HOC: A traversal that runs while this replacement waits can move targetNavigable away from
        //         entryToReplace. Applying the history step would then move targetNavigable to targetEntry, so
        //         the replacement happens in place only.
        if (!replaces_current_entry) {
            m_session_history.update_directive_state_value(target_entry->directive_state_id, target_entry->directive_state_value);
            finish_history_operation(operation.operation_id);
            return;
        }

        // 5.3. Set targetStep to traversable's current session history step.
        target_step = current_step;

        // NB: That step has another entry for a navigable that a traversal got no document for, so applying it doesn't
        //     make targetEntry the navigable's current entry.
        if (m_session_history.get_the_target_history_entry(*target_navigable, current_step) != target_entry.ptr())
            target_navigable->set_current_session_history_entry(target_entry);
    }

    // Canonical entries carry a stable ID and a copied value for a directive state shared across
    // history entries. Keep those copies synchronized when the shared state is mutated.
    m_session_history.update_directive_state_value(target_entry->directive_state_id, target_entry->directive_state_value);

    auto previous_url = target_navigable->active_document_url();
    target_navigable->set_active_session_history_entry(target_entry);
    target_navigable->send_replicated_state();
    // NB: Extensions hear nothing of an initial about:blank document before they are told of its load, which tells of it
    //     as a navigation. The update that is part of its creation is part of that load, which a process can only hide.
    //     Other updates before it, as of history.replaceState() or document.open(), are told of right after it, unless
    //     extensions heard of the navigable already from a navigation that it started, as a new window's first one.
    auto& document = target_navigable->active_document();
    auto is_update_of_creation = request.kind == Web::SameDocumentNavigationKind::URLAndHistoryUpdateOfCreation;
    if (document.is_initial_about_blank() && !document.extensions_were_told_of_completion() && (is_update_of_creation || !target_navigable->ongoing_navigation_id().has_value())) {
        if (!is_update_of_creation)
            document.keep_url_update_before_completion({ target_navigable->active_document_url(), request.kind == Web::SameDocumentNavigationKind::Fragment });
    } else if (!is_update_of_creation) {
        ExtensionWebNavigation::navigation_did_commit(*target_navigable, previous_url,
            request.kind == Web::SameDocumentNavigationKind::Fragment ? ExtensionWebNavigation::Commit::Fragment : ExtensionWebNavigation::Commit::URLAndHistoryUpdate);
    }

    // AD-HOC: Not if the page has gone on to the entry of a traversal since this navigation. Applying the step would take
    //         it back. The navigation is only recorded then, and the traversal updates the page.
    if (any_of(m_history_operations, [&](auto const& entry) { return entry.value->algorithm && entry.value->algorithm->is_switching(*target_navigable); })) {
        target_navigable->set_current_session_history_entry(target_entry);
        m_session_history.set_current_session_history_step(*target_step);
        finish_history_operation(operation.operation_id);
        return;
    }

    // 6. Apply the push/replace history step targetStep to traversable given historyHandling and userInvolvement.
    apply_the_push_or_replace_history_step(operation, *target_step, request.history_handling, request.user_involvement);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
// NB: The session history traversal steps that step 12 appends.
void CanonicalTraversable::create_a_new_child_navigable(HistoryOperation& operation, Web::HTML::CrossProcessId navigable_id)
{
    auto child_navigable = find(navigable_id);
    if (!child_navigable.has_value()) {
        finish_history_operation(operation.operation_id);
        return;
    }
    auto& parent_navigable = *child_navigable->parent();

    // NB: A child created by a document repopulated for its entry already has the nested history that entry kept.
    if (!m_session_history.get_session_history_entries(*child_navigable).has_value()) {
        // 1. Let parentDocState be parentNavigable's active session history entry's document state.
        auto& parent_document_state = *parent_navigable.active_session_history_entry()->document_state;

        // 2. Let parentNavigableEntries be the result of getting session history entries for parentNavigable.
        // 3. Let targetStepSHE be the first session history entry in parentNavigableEntries whose document state equals parentDocState.
        // 4. Set historyEntry's step to targetStepSHE's step.
        // 5. Let nestedHistory be a new nested history whose id is navigable's id and entries list is « historyEntry ».
        // 6. Append nestedHistory to parentDocState's nested histories.
        if (!m_session_history.add_nested_history(parent_navigable, parent_document_state, navigable_id, *operation.target_entry)) {
            finish_history_operation(operation.operation_id);
            return;
        }
        session_history_changed();
    }

    // 7. Update for navigable creation/destruction given traversable.
    update_for_navigable_creation_or_destruction(operation);
}

void CanonicalTraversable::run_history_operation(HistoryOperation& operation)
{
    if (operation.requesting_page)
        add_history_operation_completion_endpoint(operation, *operation.requesting_page);

    if (operation.is_script_traversal() || operation.is_reload() || operation.parameters.has<Web::ResumeTraverseHistoryOperationParameters>()) {
        // What the user did since takes priority, such as a press that is behind this in the queue.
        if (m_running_traversal || operation.sequence_number < m_last_user_action) {
            finish_history_operation(operation.operation_id, Web::HistoryTraversalAborted {});
            return;
        }
        m_running_traversal = &operation;
    }

    operation.parameters.visit(
        [&](Web::ReloadHistoryOperationParameters const& parameters) {
            apply_the_reload_history_step(operation, parameters);
        },
        [&](Web::TraverseByDeltaHistoryOperationParameters const& request) {
            traverse_the_history_by_a_delta_at_queue_position(operation, request);
        },
        [&](HistoryOperation::BrowserTraversal const& traversal) {
            if (!page_hosting(*this)) {
                finish_history_operation(operation.operation_id);
                return;
            }

            // Session restoration and crash recovery skip the unload check.
            if (!traversal.check_for_cancelation) {
                apply_history_step(operation, traversal.target_step, false, {}, Web::HTML::UserNavigationInvolvement::BrowserUI, Web::Bindings::NavigationType::Traverse);
                return;
            }

            apply_the_traverse_history_step(operation, traversal.target_step, {}, {}, Web::HTML::UserNavigationInvolvement::BrowserUI);
        },
        [&](Web::NavigationAPITraverseHistoryOperationParameters const& request) {
            perform_a_navigation_api_traversal_at_queue_position(operation, request);
        },
        [&](Web::FinalizeSameDocumentNavigationHistoryOperationParameters const& request) {
            finalize_a_same_document_navigation(operation, request);
        },
        [&](HistoryOperation::NavigableCreation const& parameters) {
            create_a_new_child_navigable(operation, parameters.navigable_id);
        },
        [&](HistoryOperation::NavigableDestruction const&) {
            // 9.1. Update for navigable creation/destruction given traversable.
            update_for_navigable_creation_or_destruction(operation);
        },
        [&](HistoryOperation::TraversableClose const&) {
            // https://html.spec.whatwg.org/multipage/document-sequences.html#definitely-close-a-top-level-traversable
            // 3.1. Let afterAllUnloads be an algorithm step which destroys traversable.
            // 3.2. Unload a document and its descendants given traversable's active document, null, and afterAllUnloads.
            // NB: What is still loading doesn't replace a document that is unloading.
            for (auto operation_id : m_history_operations.keys()) {
                if (auto* other = find_history_operation(operation_id); other && (other->algorithm || other == m_running_traversal))
                    finish_history_operation(operation_id, Web::HistoryTraversalAborted {});
            }
            operation.close().steps_started = true;
            operation.close().responsiveness_watch = nullptr;
            unload_a_document_and_its_descendants(*this, display_page(), UnloadReason::TraversableClose, [this, operation_id = operation.operation_id] {
                auto* operation = find_history_operation(operation_id);
                if (!operation)
                    return;
                auto host = display_page();
                if (!host || !host->is_open()) {
                    finish_history_operation(operation_id);
                    return;
                }

                // The queue steps end once the task is dispatched. The close remains pending until the page goes away.
                auto promise = operation->queue_promise.release_nonnull();
                operation->close().unloading_page = host->id();
                host->async_run_traversable_close_unload_task();

                // Finish the close in the Hub if the page cannot acknowledge its final unload.
                auto finish_close = [host, weak_operation = operation->make_weak_ptr()] {
                    if (weak_operation && host->is_open() && host->displays_tab())
                        host->did_close_browsing_context();
                };
                if (ResponsivenessWatch::is_unresponsive(host->client()))
                    Core::deferred_invoke(move(finish_close));
                else
                    operation->close().responsiveness_watch = ResponsivenessWatch::create(*host, move(finish_close));
                promise->resolve({});
            });
        },
        [&](Web::FlushSessionHistoryTraversalQueueOperationParameters const&) {
            // Flush is a queue barrier; completing at the queue position is the whole operation.
            finish_history_operation(operation.operation_id);
        },
        [&](Web::ResumeTraverseHistoryOperationParameters const&) {
            auto& resumed_traversal = *operation.resumed_traversal;
            resumed_traversal.previous_step_index = m_session_history.current_used_step_index();
            resume_applying_the_traverse_history_step(operation, resumed_traversal.target_step, resumed_traversal.user_involvement);
        },
        [&](Web::FinalizeCrossDocumentNavigationHistoryOperationParameters const&) {
            finalize_a_cross_document_navigation(operation);
        });
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#finalize-a-cross-document-navigation
void CanonicalTraversable::finalize_a_cross_document_navigation(HistoryOperation& operation)
{
    auto const& parameters = operation.parameters.get<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>();

    // NB: A navigation that ended before its completion steps appended this, or that another page hosts, has nothing to
    //     finalize. historyEntry is the navigation's. A javascript: URL navigation whose document was refused has none.
    //     The UI process appends this for a navigation whose historyEntry's document it found to be null.
    auto navigation = finalized_navigation(operation);
    auto const& requesting_page = operation.requesting_page;
    if (!navigation || (requesting_page && navigation->host() != requesting_page.ptr()) || !navigation->history_entry) {
        finish_history_operation(operation.operation_id);
        return;
    }
    auto navigable = find(parameters.navigable_id);
    VERIFY(navigable.has_value());
    NonnullRefPtr history_entry = *navigation->history_entry;
    auto history_change = navigation->history_change.value_or(CanonicalNavigation::HistoryChange {
        .history_handling = Web::HTML::HistoryHandlingBehavior::Replace,
        .user_involvement = parameters.user_involvement.value_or(Web::HTML::UserNavigationInvolvement::None),
    });

    // 1. Assert: this is running on navigable's traversable navigable's session history traversal queue.
    VERIFY(operation.queue_promise);
    VERIFY(!operation.queue_promise->is_resolved() && !operation.queue_promise->is_rejected());
    VERIFY(&navigable->top_level_traversable() == this);

    // 2. Set navigable's is delaying load events to false.
    // NB: The page that populated historyEntry's document performs this step: when it reports that there is no
    //     document, or as it activates the document. The page running a navigation that no page populated a document
    //     for performs it when told here.
    if (!requesting_page) {
        if (auto host = navigation->host(); host && host->is_open())
            host->async_navigation_ended(navigable->id(), parameters.navigation_id);
    }

    // 3. If historyEntry's document is null, then return.
    // NB: The document populated for historyEntry waits in its document state until historyEntry is activated.
    auto document = history_entry->document_state->populated_document;
    if (!document) {
        // NB: A navigation that ends without a document, as one to a 204 response does, ends with an error for
        //     extensions, as other browsers do, under the URL that it was redirected to.
        auto loader = navigation->loader();
        auto response_url = loader ? loader->response_url() : Optional<URL::URL> {};
        ExtensionWebNavigation::navigation_did_fail(*navigable, response_url.value_or(history_entry->url));
        navigable->did_cancel_navigation(parameters.navigation_id);
        finish_history_operation(operation.operation_id);
        return;
    }

    // 4. If all of the following are true:
    //    - navigable's parent is null;
    //    - historyEntry's document's browsing context is not an auxiliary browsing context whose opener browsing
    //      context is non-null; and
    //    - historyEntry's document's origin is not same origin with navigable's active document's origin,
    //    then set historyEntry's document state's navigable target name to the empty string.
    // AD-HOC: Don't clear the name when leaving an initial about:blank in the same browsing context. A noopener popup's
    //         initial about:blank has an opaque origin, so its first navigation would always lose the name it was
    //         opened with.
    auto& browsing_context = document->browsing_context();
    if (navigable->parent() == nullptr
        && !(browsing_context.is_auxiliary() && browsing_context.opener_browsing_context())
        && document->origin() != navigable->active_document().origin()
        && (!navigable->active_document().is_initial_about_blank() || &browsing_context != &navigable->active_browsing_context())) {
        history_entry->document_state->navigable_target_name = {};
    }

    // 5. Let entryToReplace be navigable's active session history entry if historyHandling is "replace", otherwise null.
    RefPtr<CanonicalSessionHistoryEntry> entry_to_replace;
    if (history_change.history_handling == Web::HTML::HistoryHandlingBehavior::Replace)
        entry_to_replace = navigable->active_session_history_entry();
    if (history_change.history_handling == Web::HTML::HistoryHandlingBehavior::Replace && !entry_to_replace) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // 6. Let traversable be navigable's traversable navigable.
    // NB: This CanonicalTraversable is navigable's traversable navigable.

    // 7. Let targetStep be null.
    Optional<i32> target_step;

    // 8. Let targetEntries be the result of getting session history entries for navigable.
    auto target_entries = m_session_history.get_session_history_entries(*navigable);
    if (!target_entries.has_value()) {
        finish_history_operation(operation.operation_id);
        return;
    }

    // 9. If entryToReplace is null:
    if (!entry_to_replace) {
        // 1. Clear the forward session history of traversable.
        // 2. Set targetStep to traversable's current session history step + 1.
        // 3. Set historyEntry's step to targetStep.
        // 4. Append historyEntry to targetEntries.
        target_step = m_session_history.push_session_history_entry(*navigable, move(history_entry));
    }
    // Otherwise:
    else {
        // 1. Replace entryToReplace with historyEntry in targetEntries.
        // 2. Set historyEntry's step to entryToReplace's step.
        if (!m_session_history.replace_session_history_entry(*navigable, *entry_to_replace, history_entry)) {
            finish_history_operation(operation.operation_id);
            return;
        }

        // 3. If historyEntry's document state's origin is same origin with entryToReplace's document state's origin,
        //    then set historyEntry's navigation API key to entryToReplace's navigation API key.
        if (history_entry->document_state->origin.has_value()
            && entry_to_replace->document_state->origin.has_value()
            && history_entry->document_state->origin->is_same_origin(*entry_to_replace->document_state->origin)) {
            history_entry->navigation_api_key = entry_to_replace->navigation_api_key;
        }

        // 4. Set targetStep to traversable's current session history step.
        target_step = m_session_history.current_step();
    }

    // 10. Apply the push/replace history step targetStep to traversable given historyHandling and userInvolvement.
    apply_the_push_or_replace_history_step(operation, *target_step, history_change.history_handling, history_change.user_involvement);
}

Optional<Utf16String> CanonicalTraversable::reload_navigation_id(Web::HTML::CrossProcessId operation_id) const
{
    auto it = m_reload_navigation_ids.find(operation_id);
    if (it == m_reload_navigation_ids.end())
        return {};
    return it->value.id;
}

void CanonicalTraversable::did_not_apply_reload(Web::HTML::CrossProcessId navigable_id, CanonicalSessionHistoryEntry* reloading_entry, Optional<Utf16String> const& navigation_id)
{
    // AD-HOC: The spec leaves reload pending set when the reload does not apply, so a later history step would reload
    //         the document anyway.
    if (reloading_entry) {
        reloading_entry->document_state->reload_pending = false;
        reloading_entry->document_state->reload_bypasses_cache = false;
    }

    if (navigable_id != id())
        return;
    if (auto* webdriver_bidi = WebDriverBiDi::the())
        webdriver_bidi->reload_did_not_apply(*this, navigation_id);
    if (auto view = this->view(); view.has_value())
        view->did_not_apply_reload();
}

// The operation is over: its apply the history step returned result, or its steps ended without applying one.
void CanonicalTraversable::finish_history_operation(Web::HTML::CrossProcessId operation_id, Web::HistoryOperationOutcome outcome)
{
    auto taken_operation = m_history_operations.take(operation_id);
    if (!taken_operation.has_value())
        return;
    auto operation = taken_operation.release_value();

    if (m_running_traversal == operation.ptr())
        m_running_traversal = nullptr;
    if (auto check_id = operation->beforeunload_check_id; check_id.has_value()) {
        // A prompt for a superseded traversal can still be on its way from the page.
        if (m_pending_beforeunload_checks.remove(*check_id))
            m_paused_traversals.remove(*check_id);
    }

    // A changing job still pending when its operation finishes never activates the document it populated.
    if (operation->algorithm)
        operation->algorithm->abandon();
    if (auto const* parameters = operation->parameters.get_pointer<HistoryOperation::NavigableCreation>()) {
        if (auto navigable = find(parameters->navigable_id); navigable.has_value())
            navigable->clear_ongoing_navigation_traversal(operation_id);
    }
    if (auto const* parameters = operation->parameters.get_pointer<Web::FinalizeCrossDocumentNavigationHistoryOperationParameters>()) {
        if (auto navigable = find(parameters->navigable_id); navigable.has_value())
            navigable->did_finish_finalizing_navigation(parameters->navigation_id);
    }

    // A load the operation began ends with it if the document it was for was never activated.
    auto const* result = outcome.get_pointer<Web::HTML::HistoryStepResult>();
    auto const* reload = operation->parameters.get_pointer<Web::ReloadHistoryOperationParameters>();
    if (reload && ((result && *result != Web::HTML::HistoryStepResult::Applied) || outcome.has<Web::HistoryTraversalAborted>() || operation->has_unactivated_load)) {
        did_not_apply_reload(reload->navigable_id, operation->target_entry.ptr(), reload_navigation_id(operation_id));
    } else if (operation->has_unactivated_load) {
        if (auto view = this->view(); view.has_value())
            view->did_not_activate_history_traversal_load();
    }

    // NB: A skipped reload job can finish with "applied" without activating a document.
    if (auto reload_navigation = m_reload_navigation_ids.take(operation_id); reload_navigation.has_value() && !reload_navigation->activated) {
        if (auto* bidi = WebDriverBiDi::the())
            bidi->reload_did_not_apply(*this, reload_navigation->id);
    }

    auto committed_step = operation->algorithm ? operation->algorithm->committed_step() : Optional<i32> {};
    if (committed_step.has_value()) {
        if (auto view = this->view(); view.has_value()) {
            view->did_commit_history_step();
            if (operation->resumed_traversal.has_value() && operation->resumed_traversal->from_browser_ui)
                view->did_resume_history_traversal(operation->resumed_traversal->previous_step_index);
        }
    }

    // The step of the entry the requesting page's operation targets: the committed step, or for a created child's
    // initial entry, its step while the child's history still holds it.
    auto target_entry_step = committed_step;
    if (auto const* parameters = operation->parameters.get_pointer<HistoryOperation::NavigableCreation>(); parameters && committed_step.has_value()) {
        target_entry_step.clear();
        if (find(parameters->navigable_id).has_value())
            target_entry_step = m_session_history.step_of(*operation->target_entry);
    }

    // Only the requesting page learns the operation's outcome.
    for (auto& endpoint : operation->completion_endpoints) {
        auto endpoint_outcome = endpoint == operation->requesting_page ? outcome : Web::HistoryOperationOutcome {};
        endpoint->async_complete_history_operation(operation_id, move(endpoint_outcome), target_entry_step, m_session_history.size());
    }

    // All apply-driven mutations have settled at operation completion.
    session_history_changed();

    // What waited for the operation's traversal to be over runs now.
    if (operation->is_browser_traversal()) {
        if (auto callback = move(operation->browser_traversal().on_ready))
            callback();
        if (auto view = this->view(); view.has_value())
            view->did_finish_history_traversal(operation_id);
    }

    // A write can clear the entry that a traversal is loading a document for. That traversal is over then, and what waits
    // for it doesn't wait for the server.
    if (m_running_traversal && m_running_traversal->algorithm && !m_running_traversal->queue_promise)
        m_running_traversal->algorithm->end_jobs_without_a_target();

    // NB: Resolving the queue promise can synchronously start the next queued operation.
    if (operation->queue_promise)
        operation->queue_promise->resolve({});
    else
        m_history_traversal_queue.schedule_processing();

    run_webdriver_commands_waiting_for_a_document();

    // NB: The run of apply the history step that finished the operation can be on the stack; destroy the operation
    //     only once the stack has unwound.
    Core::deferred_invoke([operation = move(operation)] { });
}

// What the user does last has the last word, so a reload or a new address doesn't wait for an earlier traversal to load.
// That traversal ends, and what script asked for before now doesn't run. A navigable that is switching to its target
// entry finishes.
void CanonicalTraversable::end_earlier_traversals()
{
    drop_queued_script_traversals();

    auto* traversal = m_running_traversal;
    if (!traversal)
        return;

    if (traversal->algorithm && traversal->algorithm->has_begun_to_switch()) {
        traversal->algorithm->end_loading_jobs();
        traversal->algorithm->process_changing_navigable_continuations();
        return;
    }
    finish_history_operation(traversal->operation_id, Web::HistoryTraversalAborted {});
}

void CanonicalTraversable::abandon_traversal_load()
{
    auto* traversal = m_running_traversal;
    if (!traversal)
        return;

    // A press that waits for its first turn in the queue doesn't get one.
    if (traversal->is_browser_traversal() && traversal->browser_traversal().check_for_cancelation && !traversal->algorithm) {
        finish_history_operation(traversal->operation_id, Web::HistoryTraversalAborted {});
        return;
    }

    if (!traversal->has_unactivated_load)
        return;

    // NB: Once the job has a continuation to apply, the displayed document may already be unloading.
    auto* changing_navigable = traversal->pending_changing_job(id());
    if (!changing_navigable || changing_navigable->continuation.has_value())
        return;

    finish_history_operation(traversal->operation_id, Web::HistoryTraversalAborted {});
}

bool CanonicalTraversable::has_unactivated_load() const
{
    return any_of(m_history_operations, [](auto const& entry) { return entry.value->has_unactivated_load; });
}

void CanonicalTraversable::abandon_history_operations()
{
    // Discard a queued close before finishing a running operation, which can start the next queued steps.
    // A queued traversal resumption can still run if its requesting page survives.
    m_history_operations.remove_all_matching([](auto const&, auto const& operation) {
        return operation->is_close() && !operation->queue_promise;
    });
    while (finish_a_running_history_operation()) { }
}

bool CanonicalTraversable::finish_a_running_history_operation()
{
    if (m_running_traversal) {
        finish_history_operation(m_running_traversal->operation_id);
        return true;
    }
    auto running = find_value(m_history_operations, [](auto const& entry) { return entry.value->queue_promise || entry.value->algorithm; });
    if (!running.has_value())
        return false;
    finish_history_operation(running->key);
    return true;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
Optional<Web::HTML::CrossProcessId> CanonicalTraversable::check_if_unloading_is_canceled(CanonicalNavigable& root, Function<void(Web::HTML::CheckIfUnloadingIsCanceledResult)> on_complete, Optional<Utf16String> navigation_id)
{
    Vector<Web::HTML::CrossProcessId> inclusive_descendants;
    root.for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        inclusive_descendants.append(navigable.id());
        return IterationDecision::Continue;
    });

    PendingBeforeunloadCheck check;
    check.navigation_id = move(navigation_id);
    check.on_complete = move(on_complete);
    return check_if_unloading_is_canceled(move(inclusive_descendants), move(check));
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#checking-if-unloading-is-canceled
Optional<Web::HTML::CrossProcessId> CanonicalTraversable::check_if_unloading_is_canceled(Vector<Web::HTML::CrossProcessId> navigables_that_need_before_unload, PendingBeforeunloadCheck check, ApplyHistoryStep const* traversal)
{
    // 1. Let documentsToFireBeforeunload be the active document of each item in navigablesThatNeedBeforeUnload.
    Vector<CanonicalDocument const&> documents_to_fire_beforeunload;
    for (auto navigable_id : navigables_that_need_before_unload) {
        if (auto navigable = find(navigable_id); navigable.has_value())
            documents_to_fire_beforeunload.append(navigable->active_document());
    }

    // 2. Let unloadPromptShown be false.
    // 3. Let finalStatus be "continue".
    // NB: Both are initialized in PendingBeforeunloadCheck.

    // 4. If traversable was given:
    if (traversal) {
        // 1. Assert: targetStep and userInvolvementForNavigateEvent were given.
        // 2. Let targetEntry be the result of getting the target history entry given traversable and targetStep.
        check.target_step = traversal->target_step();
        check.target_entry = m_session_history.get_the_target_history_entry(*this, check.target_step);
        VERIFY(check.target_entry);

        // 3. If targetEntry is not traversable's current session history entry, and targetEntry's document state's
        //    origin is the same as traversable's current session history entry's document state's origin:
        auto const& current_entry = current_session_history_entry();
        auto host = active_document().host();
        if (host && current_entry && check.target_entry != current_entry
            && check.target_entry->document_state->origin.has_value()
            && current_entry->document_state->origin.has_value()
            && check.target_entry->document_state->origin->is_same_origin(*current_entry->document_state->origin)) {
            // 1. Let eventsFired be false.
            BeforeunloadGroup group { host.release_nonnull(), {}, traversal->user_involvement() };

            // 2. Let needsBeforeunload be true if navigablesThatNeedBeforeUnload contains traversable; otherwise false.
            // 3. If needsBeforeunload is true, then remove traversable's active document from documentsToFireBeforeunload.
            if (documents_to_fire_beforeunload.remove_first_matching([&](auto const& document) { return &document == &active_document(); }))
                group.document_ids.append(active_document().id());
            check.groups.append(move(group));
        }
    }

    for (auto const& document : documents_to_fire_beforeunload) {
        auto endpoint = document.host();
        // After a crash the document has no host, but a page stands in for it to run the navigation.
        if (!endpoint && check.navigation_id.has_value() && &document == &documents_to_fire_beforeunload.first()) {
            if (auto target = find(navigables_that_need_before_unload.first()); target.has_value())
                endpoint = page_hosting(*target);
        }
        if (!endpoint)
            continue;
        auto group = check.groups.find_if([&](auto const& group) {
            return !group.user_involvement_for_navigate_event.has_value() && group.endpoint == endpoint;
        });
        if (group == check.groups.end())
            check.groups.append({ endpoint.release_nonnull(), { document.id() } });
        else
            group->document_ids.append(document.id());
    }

    // Navigate, steps 25.2-3. The navigating page runs last so it can check the ongoing navigation and
    // queue the abort only if all pages agreed. The first ID in its group names the document being navigated away from.
    if (check.navigation_id.has_value()) {
        if (check.groups.is_empty() || check.groups.first().document_ids.first() != documents_to_fire_beforeunload.first().id()) {
            check.on_complete(Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate);
            return {};
        }
        check.groups.append(check.groups.take_first());
    }

    if (check.groups.is_empty()) {
        check.on_complete(check.final_status);
        return {};
    }

    auto check_id = Application::the().allocate_ui_process_cross_process_id();
    m_pending_beforeunload_checks.set(check_id, move(check));
    dispatch_next_beforeunload_group(check_id);
    if (!m_pending_beforeunload_checks.contains(check_id))
        return {};
    return check_id;
}

bool CanonicalTraversable::is_close_under_way() const
{
    auto is_checking_if_unloading_is_canceled = m_close_check_id.has_value() && m_pending_beforeunload_checks.contains(*m_close_check_id);
    return is_checking_if_unloading_is_canceled || any_of(m_history_operations, [](auto const& entry) { return entry.value->is_close(); });
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#close-a-top-level-traversable
// NB: The browser runs these steps itself, as the page that displays the tab can make way for one of another process
//     before it would hear of a request to run them.
void CanonicalTraversable::close_top_level_traversable(bool prompt_to_unload)
{
    // 1. If traversable's is closing is true, then return.
    // AD-HOC: A forced close must be able to supersede an in-progress prompted close.
    if (prompt_to_unload && is_close_under_way())
        return;

    // AD-HOC: The is closing flag makes window.closed true, and keeps a script from closing the traversable as well.
    if (auto page = display_page())
        page->async_traversable_close_requested();

    // 2. Definitely close traversable.
    definitely_close_top_level_traversable(prompt_to_unload);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#definitely-close-a-top-level-traversable
void CanonicalTraversable::definitely_close_top_level_traversable(bool prompt_to_unload)
{
    // NB: A script can ask to close the traversable before its page hears that the user is closing it.
    if (prompt_to_unload && is_close_under_way())
        return;

    // 1. Let toUnload be traversable's active document's inclusive descendant navigables.
    // 2. If the result of checking if unloading is canceled for toUnload is not "continue", then return.
    auto after_check = [this](Web::HTML::CheckIfUnloadingIsCanceledResult result) {
        // NB: The page that was asked can have made way for one of another process meanwhile.
        auto page = display_page();
        if (!page || !page->is_open())
            return;

        // A forced close may have superseded the prompted close while the check was pending.
        if (any_of(m_history_operations, [](auto const& entry) { return entry.value->is_close(); }))
            return;
        if (result != Web::HTML::CheckIfUnloadingIsCanceledResult::Continue) {
            page->async_traversable_close_canceled();
            return;
        }

        // 3. Append the following session history traversal steps to traversable:
        auto operation_id = Application::the().allocate_ui_process_cross_process_id();
        enqueue_history_operation(make<HistoryOperation>(operation_id, HistoryOperation::TraversableClose {}, next_sequence_number()));
    };
    if (prompt_to_unload)
        m_close_check_id = check_if_unloading_is_canceled(*this, move(after_check));
    else
        after_check(Web::HTML::CheckIfUnloadingIsCanceledResult::Continue);
}

Vector<Web::HTML::CrossProcessId> CanonicalTraversable::active_document_ids() const
{
    Vector<Web::HTML::CrossProcessId> ids;
    for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
        ids.append(navigable.active_document().id());
        return IterationDecision::Continue;
    });
    return ids;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#definitely-close-a-top-level-traversable
void CanonicalTraversable::request_close_preflight(Function<void(bool)> on_complete)
{
    // 1. Let toUnload be traversable's active document's inclusive descendant navigables.
    // 2. If the result of checking if unloading is canceled for toUnload is not "continue", then return.
    if (!has_open_dialog()) {
        (void)check_if_unloading_is_canceled(*this, [on_complete = move(on_complete)](auto result) {
            on_complete(result == Web::HTML::CheckIfUnloadingIsCanceledResult::Continue);
        });
        return;
    }

    // A window close can take over a beforeunload prompt already open in any page of this tab.
    if (m_dialog->check_id.has_value()) {
        auto check = m_pending_beforeunload_checks.find(*m_dialog->check_id);
        if (check != m_pending_beforeunload_checks.end() && !check->value.close_preflight) {
            // A later Back or Forward can supersede the traversal while the close still needs the page's reply.
            if (m_running_traversal && m_running_traversal->beforeunload_check_id == check->key)
                m_running_traversal->beforeunload_check_id.clear();
            check->value.close_preflight = move(on_complete);
            return;
        }
    }
    on_complete(false);
}

// Ends the checks that only ask whether the tab may close. Their callbacks are destroyed without a call.
void CanonicalTraversable::drop_close_checks()
{
    Vector<PendingBeforeunloadCheck> dropped_checks;
    Vector<Function<void(bool)>> dropped_preflights;
    for (auto check_id : m_pending_beforeunload_checks.keys()) {
        auto& check = *m_pending_beforeunload_checks.get(check_id);
        // NB: A close can have joined the check of a navigation or a traversal, which goes on without it.
        if (check.close_preflight)
            dropped_preflights.append(move(check.close_preflight));
        if (check.is_for_close())
            dropped_checks.append(m_pending_beforeunload_checks.take(check_id).release_value());
    }
}

void CanonicalTraversable::open_dialog(WebContentPage& origin, Web::PendingDialog kind, Utf16String const& message, DialogReply reply, Optional<Web::HTML::CrossProcessId> check_id)
{
    // Only a beforeunload prompt takes the place of an open dialog, whose page then goes on without an answer.
    if (m_dialog.has_value() && m_dialog->origin != &origin)
        origin.async_did_open_dialog_in_another_process(Web::PendingDialog::None, Utf16View {});
    m_dialog = Dialog { &origin, kind, move(reply), check_id };
    // A dialog blocks the whole tab, so the other pages must know about it too.
    for_each_hosting_page([&](WebContentPage& page) {
        if (&page != &origin)
            page.async_did_open_dialog_in_another_process(kind, message);
    });
    if (check_id.has_value()) {
        // While the prompt is open we are waiting for the user.
        if (auto check = m_pending_beforeunload_checks.find(*check_id); check != m_pending_beforeunload_checks.end())
            check->value.responsiveness_watch = nullptr;
    }
}

void CanonicalTraversable::close_dialog(Web::PendingDialog kind, bool accepted, Optional<Utf16String> const& response, Optional<Web::HTML::CrossProcessId> check_id)
{
    if (!m_dialog.has_value() || m_dialog->kind != kind || (check_id.has_value() && m_dialog->check_id != check_id))
        return;
    auto dialog = m_dialog.release_value();
    if (dialog.check_id.has_value())
        accepted = answer_beforeunload_prompt(*dialog.check_id, accepted);
    for_each_hosting_page([&](WebContentPage& page) {
        if (&page != dialog.origin)
            page.async_did_open_dialog_in_another_process(Web::PendingDialog::None, Utf16View {});
    });
    dialog.reply.visit(
        [](IPC::Reply<>& reply) { reply(); },
        [&](IPC::Reply<bool>& reply) { reply(accepted); },
        [&](IPC::Reply<Optional<Utf16String>>& reply) { reply(response); });
}

bool CanonicalTraversable::answer_beforeunload_prompt(Web::HTML::CrossProcessId check_id, bool accepted)
{
    auto check = m_pending_beforeunload_checks.find(check_id);
    if (check == m_pending_beforeunload_checks.end() || !check->value.is_for_close())
        return accepted;

    auto& pending = check->value;
    watch_page_for_close(check_id, pending);
    if (!pending.close_preflight) {
        // Keep the user's answer even if the page stops responding before it sends its result.
        pending.unload_prompt_shown = Web::HTML::UnloadPromptShown::Yes;
        if (!accepted)
            pending.final_status = Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByBeforeUnload;
        return accepted;
    }

    // The page finishes every task in its current group. The answer belongs to the close, so cancel the
    // original operation and check only the documents that have not yet been asked.
    HashTable<Web::HTML::CrossProcessId> dispatched;
    for (size_t i = 0; i < pending.next_group; ++i) {
        for (auto id : pending.groups[i].document_ids)
            dispatched.set(id);
    }

    pending.groups.shrink(pending.next_group);
    pending.on_complete = [weak_this = make_weak_ptr<CanonicalTraversable>(), original = move(pending.on_complete), preflight = move(pending.close_preflight), dispatched = move(dispatched), accepted](auto) mutable {
        using Result = Web::HTML::CheckIfUnloadingIsCanceledResult;
        original(accepted ? Result::CanceledByNavigate : Result::CanceledByBeforeUnload);
        if (!weak_this) {
            preflight(false);
            return;
        }

        // The frame may have navigated since its page was asked. Only the same document can be skipped.
        Vector<Web::HTML::CrossProcessId> remaining;
        weak_this->for_each_in_inclusive_subtree([&](CanonicalNavigable const& navigable) {
            if (!dispatched.contains(navigable.active_document().id()))
                remaining.append(navigable.id());
            return IterationDecision::Continue;
        });

        PendingBeforeunloadCheck close;
        close.unload_prompt_shown = Web::HTML::UnloadPromptShown::Yes;
        close.final_status = accepted ? Result::Continue : Result::CanceledByBeforeUnload;
        close.on_complete = [preflight = move(preflight)](Result result) { preflight(result == Result::Continue); };
        (void)weak_this->check_if_unloading_is_canceled(move(remaining), move(close));
    };
    return false;
}

// A close asks one page at a time. If its process cannot respond, let the other pages decide.
bool CanonicalTraversable::is_waiting_for_beforeunload(WebContentPage const& page, Web::HTML::CrossProcessId check_id) const
{
    auto check = m_pending_beforeunload_checks.get(check_id);
    return check.has_value() && check->groups[check->next_group - 1].endpoint.ptr() == &page;
}

void CanonicalTraversable::watch_page_for_close(Web::HTML::CrossProcessId check_id, PendingBeforeunloadCheck& check)
{
    auto const& page = check.groups[check.next_group - 1].endpoint;
    check.responsiveness_watch = ResponsivenessWatch::create(*page, [weak_this = make_weak_ptr<CanonicalTraversable>(), check_id, next_group = check.next_group] {
        if (weak_this)
            weak_this->did_receive_beforeunload_check_result(check_id, next_group, Web::HTML::CheckIfUnloadingIsCanceledResult::Continue, Web::HTML::UnloadPromptShown::No);
    });
}

void CanonicalTraversable::dispatch_next_beforeunload_group(Web::HTML::CrossProcessId check_id)
{
    auto check = m_pending_beforeunload_checks.find(check_id);
    if (check == m_pending_beforeunload_checks.end())
        return;

    check->value.responsiveness_watch = nullptr;

    // 7. For each document of documentsToFireBeforeunload, queue a global task on the navigation and traversal task
    //    source given document's relevant global object to run the steps:
    // NB: Each page runs these for the documents it hosts, and the next page is asked once it has replied.
    while (check->value.next_group < check->value.groups.size()) {
        auto const& group = check->value.groups[check->value.next_group++];
        // A refusal suppresses the navigation continuation, but every remaining document still fires beforeunload.
        Optional<Utf16String> navigation_id;
        if (check->value.next_group == check->value.groups.size() && check->value.final_status == Web::HTML::CheckIfUnloadingIsCanceledResult::Continue)
            navigation_id = check->value.navigation_id;
        if (!group.endpoint->is_open()) {
            if (navigation_id.has_value())
                check->value.final_status = Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate;
            continue;
        }
        if (check->value.is_for_close())
            watch_page_for_close(check_id, check->value);
        Optional<Web::HTML::SessionHistoryEntryDescriptor> target_entry;
        if (group.user_involvement_for_navigate_event.has_value()) {
            target_entry = m_session_history.entry_descriptor(*check->value.target_entry);

            // https://html.spec.whatwg.org/multipage/nav-history-apis.html#commit-a-navigate-event
            // 7.2. Switch on event's navigationType:
            //      "traverse":
            //          2. Let userInvolvement be "none".
            //          3. If event's userInitiated is true, then set userInvolvement to "activation".
            auto user_involvement = *group.user_involvement_for_navigate_event == Web::HTML::UserNavigationInvolvement::None
                ? Web::HTML::UserNavigationInvolvement::None
                : Web::HTML::UserNavigationInvolvement::Activation;
            m_paused_traversals.set(check_id, PausedTraversal { check_id, group.endpoint.ptr(), check->value.target_step, user_involvement, *group.user_involvement_for_navigate_event == Web::HTML::UserNavigationInvolvement::BrowserUI });
        }
        group.endpoint->async_run_beforeunload_check(check_id, group.document_ids, navigation_id, target_entry, group.user_involvement_for_navigate_event, check->value.unload_prompt_shown,
            group.endpoint->history_requests().track([weak_this = make_weak_ptr<CanonicalTraversable>(), check_id, next_group = check->value.next_group](IPC::ReplyOr<Messages::WebContentServer::RunBeforeunloadCheckResponse> reply) {
                if (!weak_this)
                    return;
                auto check = weak_this->m_pending_beforeunload_checks.find(check_id);
                if (check == weak_this->m_pending_beforeunload_checks.end() || check->value.next_group != next_group)
                    return;
                if (!reply.is_error() && check->value.groups[next_group - 1].endpoint->is_open())
                    return weak_this->did_receive_beforeunload_check_result(check_id, next_group, reply.value().result(), reply.value().prompt_shown());
                if (check->value.target_entry && !weak_this->display_page()->is_open()) {
                    weak_this->m_pending_beforeunload_checks.remove(check);
                    return;
                }
                auto preflight = move(check->value.close_preflight);
                if (check->value.navigation_id.has_value() && next_group == check->value.groups.size())
                    check->value.final_status = Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate;
                weak_this->dispatch_next_beforeunload_group(check_id);
                if (preflight)
                    preflight(false);
            }));
        return;
    }

    // 8. Wait for completedTasks to be totalTasks.
    // 9. Return finalStatus.
    auto completed_check = m_pending_beforeunload_checks.take(check_id);
    completed_check->on_complete(completed_check->final_status);
}

void CanonicalTraversable::did_receive_beforeunload_check_result(Web::HTML::CrossProcessId check_id, size_t next_group, Web::HTML::CheckIfUnloadingIsCanceledResult result, Web::HTML::UnloadPromptShown unload_prompt_shown)
{
    auto check = m_pending_beforeunload_checks.find(check_id);
    if (check == m_pending_beforeunload_checks.end() || check->value.next_group != next_group)
        return;
    if (unload_prompt_shown == Web::HTML::UnloadPromptShown::Yes)
        check->value.unload_prompt_shown = Web::HTML::UnloadPromptShown::Yes;

    // 4.3.5. Wait until eventsFired is true.
    auto const& group = check->value.groups[check->value.next_group - 1];

    // NB: A navigate event that did not cancel the traversal did not pause it.
    if (group.user_involvement_for_navigate_event.has_value()) {
        if (result == Web::HTML::CheckIfUnloadingIsCanceledResult::CanceledByNavigate)
            m_paused_traversals.remove_all_matching([&](auto const& paused_check_id, auto const&) { return paused_check_id != check_id; });
        else
            m_paused_traversals.remove(check_id);
    }

    // 4.3.6. If finalStatus is not "continue", then return finalStatus.
    if (group.user_involvement_for_navigate_event.has_value() && result != Web::HTML::CheckIfUnloadingIsCanceledResult::Continue) {
        auto completed_check = m_pending_beforeunload_checks.take(check_id);
        completed_check->on_complete(result);
        return;
    }

    // 7.3. If unloadPromptCanceledByThisDocument is true, then set finalStatus to "canceled-by-beforeunload".
    if (result != Web::HTML::CheckIfUnloadingIsCanceledResult::Continue)
        check->value.final_status = result;
    dispatch_next_beforeunload_group(check_id);
}

void CanonicalTraversable::changing_navigable_job_did_not_reply(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id)
{
    // Crash recovery repeats an interrupted step if the displayed page is gone.
    if (display_page()->is_open())
        did_receive_changing_navigable_history_job_ready(operation_id, navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped, false);
}

void CanonicalTraversable::did_receive_changing_navigable_history_job_ready(Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Web::HTML::ChangingNavigableHistoryStepJobDisposition disposition, bool update_only)
{
    auto* operation = find_history_operation(operation_id);
    auto* changing_navigable = operation ? operation->pending_changing_job(navigable_id) : nullptr;
    if (!changing_navigable)
        return;

    switch (disposition) {
    case Web::HTML::ChangingNavigableHistoryStepJobDisposition::Ready:
        operation->algorithm->after_document_populated(*changing_navigable, update_only);
        return;
    case Web::HTML::ChangingNavigableHistoryStepJobDisposition::Skipped:
        operation->algorithm->end_changing_navigable_job(*changing_navigable);
        operation->algorithm->process_changing_navigable_continuations();
        return;
    }
    VERIFY_NOT_REACHED();
}

void CanonicalTraversable::did_receive_changing_navigable_continuation_applied(WebContentPage& source_page, Web::HTML::CrossProcessId operation_id, Web::HTML::CrossProcessId navigable_id, Optional<Web::HTML::HostedNavigableState> activated_navigable_state, Optional<Web::HTML::SessionHistoryEntryPersistedState> previous_entry_persisted_state)
{
    auto* operation = find_history_operation(operation_id);
    if (auto* changing_navigable = operation ? operation->pending_changing_job(navigable_id) : nullptr) {
        auto& navigable = changing_navigable->navigable();
        if (activated_navigable_state.has_value() && previous_entry_persisted_state.has_value())
            operation->algorithm->record_writes_before_switch(*changing_navigable, previous_entry_persisted_state->entry_identity);
        auto document = move(changing_navigable->populated_document);
        // Ending the job clears its loader. Retain the transition details for reloads and history loads.
        auto population_loader = changing_navigable->population_loader();
        // The job ends first, so that activating its document does not end it as one for the document it replaces.
        // NB: A load whose document becomes active does not end with an error for extensions.
        auto extensions_saw_load_start = activated_navigable_state.has_value() && exchange(changing_navigable->extensions_saw_load_start, false);
        operation->algorithm->end_changing_navigable_job(*changing_navigable);
        changing_navigable->extensions_saw_load_start = extensions_saw_load_start;
        // NB: A page stays at its entry if it no longer has the one to switch to.
        if (activated_navigable_state.has_value() || operation->algorithm->navigation_type() != Web::Bindings::NavigationType::Traverse)
            operation->algorithm->did_switch_navigable(*changing_navigable);
        if (activated_navigable_state.has_value())
            did_activate_history_entry(*operation, *changing_navigable, source_page, activated_navigable_state.release_value(), move(population_loader));
        else if (document)
            navigable.abandon_populated_document(changing_navigable->target_entry->document_state, *document);
        if (changing_navigable->hold_parser_start)
            ExtensionWebNavigation::continuation_with_held_parser_start_did_apply(source_page, operation_id, navigable_id, navigable.active_document().id());
        if (previous_entry_persisted_state.has_value())
            update_session_history_entry_persisted_state(navigable, *previous_entry_persisted_state);
        // A replacement document's creation operation also applies a top-level continuation, but it runs before
        // the document has accepted the UI-owned history state. Only the browser traversal itself reaches the
        // observable top-level completion point here.
        if (navigable_id == id() && operation->is_browser_traversal()) {
            if (auto view = this->view(); view.has_value())
                view->did_apply_top_level_history_traversal_step(operation_id);
        }
        operation->algorithm->process_changing_navigable_continuations();
    } else {
        // NB: The page applied the continuation all the same, and may hold the parser start of its document.
        ExtensionWebNavigation::continuation_with_held_parser_start_did_apply(source_page, operation_id, navigable_id, {});
    }

    run_webdriver_commands_waiting_for_a_document();
}

}
