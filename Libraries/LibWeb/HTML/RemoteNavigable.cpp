/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/FetchClient.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/HTML/PostedMessageDescriptor.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(RemoteNavigable);

GC::WeakHashSet<RemoteNavigable>& all_remote_navigables()
{
    // NB: Worker agents have no navigables, and these are cells of the window agent's heap.
    static thread_local NeverDestroyed<GC::WeakHashSet<RemoteNavigable>> set;
    return *set;
}

GC::Ptr<RemoteNavigable> remote_navigable_with_id(Page const& page, CrossProcessId id)
{
    for (auto& navigable : all_remote_navigables()) {
        if (navigable.id() == id && &navigable.page() == &page)
            return navigable;
    }
    return nullptr;
}

GC::Ref<RemoteNavigable> RemoteNavigable::create(GC::Ref<Page> page, CrossProcessId id, GC::Ptr<Navigable> parent, ReplicatedNavigableState replicated_state)
{
    return GC::Heap::the().allocate<RemoteNavigable>(page, id, parent, move(replicated_state));
}

RemoteNavigable::RemoteNavigable(GC::Ref<Page> page, CrossProcessId id, GC::Ptr<Navigable> parent, ReplicatedNavigableState replicated_state)
    : Navigable(page, IsLocal::No)
    , m_replicated_state(move(replicated_state))
{
    set_id(id);
    set_parent(parent);
    page->client().after_context_registration(m_replicated_state.compositor_registration);
    all_remote_navigables().set(*this);
}

RemoteNavigable::~RemoteNavigable() = default;

void RemoteNavigable::remove_from_all_remote_navigables()
{
    all_remote_navigables().remove(*this);
}

void RemoteNavigable::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_children);
    visitor.visit(m_window_proxy);
    visitor.visit(m_provisional_navigable);
}

void RemoteNavigable::append_child(GC::Ref<Navigable> child)
{
    VERIFY(child->parent().ptr() == this);
    m_children.append(child);
}

void RemoteNavigable::remove_child(Navigable& child)
{
    auto removed = m_children.remove_first_matching([&](auto const& existing_child) { return existing_child.ptr() == &child; });
    VERIFY(removed);
}

void RemoteNavigable::replace_child(Navigable& child, GC::Ref<Navigable> replacement)
{
    VERIFY(replacement->id() == child.id());
    VERIFY(replacement->parent().ptr() == this);
    auto index = m_children.find_first_index_if([&](auto const& existing_child) { return existing_child.ptr() == &child; });
    VERIFY(index.has_value());
    m_children[*index] = replacement;
}

// The WindowProxy of a navigable hosted by another process answers every access on the cross-origin path, so it
// belongs to no realm.
GC::Ptr<WindowProxy> RemoteNavigable::active_window_proxy()
{
    if (!m_window_proxy) {
        m_window_proxy = WindowProxy::create(*this);
    }
    return m_window_proxy;
}

GC::Ptr<Navigable> RemoteNavigable::active_browsing_context_opener_navigable() const
{
    if (!m_replicated_state.opener_navigable_id.has_value())
        return nullptr;
    return navigable_with_id_in_any_page(page(), *m_replicated_state.opener_navigable_id);
}

GC::Ptr<Navigable> RemoteNavigable::active_browsing_context_one_permitted_sandboxed_navigator() const
{
    if (!m_replicated_state.one_permitted_sandboxed_navigator_navigable_id.has_value())
        return nullptr;
    return navigable_with_id_in_any_page(page(), *m_replicated_state.one_permitted_sandboxed_navigator_navigable_id);
}

static Optional<EnvironmentId> environment_of_another_shown_document_same_origin_with(EnvironmentSettingsObject const& settings)
{
    for (auto& navigable : all_local_navigables()) {
        auto document = navigable.active_document();
        if (!document || navigable.is_in_a_destroyed_subtree() || !document->origin().is_same_origin(settings.origin()))
            continue;
        auto const& document_settings = document->relevant_settings_object();
        if (document_settings.id() != settings.id())
            return document_settings.id();
    }
    return {};
}

extern "C" void web_window_post_message_send_remote(RemoteNavigable* target, EnvironmentSettingsObject* settings, SerializedTransferRecord* record, URL::FFI::FfiOrigin const* target_origin, WindowProxy* source);

void web_window_post_message_send_remote(RemoteNavigable* target, EnvironmentSettingsObject* settings, SerializedTransferRecord* record, URL::FFI::FfiOrigin const* target_origin, WindowProxy* source)
{
    Optional<CrossProcessId> source_navigable_id;
    // AD-HOC: The UI process takes the source only from a navigable this process hosts, so a source whose [[Window]] is
    //         in another process is null.
    // NB: A navigable in a destroyed subtree is discarded, like it is for the source's window.parent.
    if (auto window = source->window()) {
        if (auto source_navigable = window->navigable(); source_navigable && !source_navigable->is_in_a_destroyed_subtree())
            source_navigable_id = source_navigable->id();
    }
    Variant<Utf16String, URL::Origin> target_origin_value = u"*"_utf16;
    if (target_origin)
        target_origin_value = URL::RustIntegration::origin_from_ffi(*target_origin);
    PostedMessageDescriptor posted_message {
        .serialize_with_transfer_result = move(*record),
        .target_origin = move(target_origin_value),
        .incumbent_settings_id = settings->id(),
        .same_origin_settings_id = environment_of_another_shown_document_same_origin_with(*settings),
        .source_navigable_id = source_navigable_id,
    };
    target->page().client().request_post_message_to_remote_navigable(*target, move(posted_message));
}

void RemoteNavigable::set_replicated_state(ReplicatedNavigableState state)
{
    auto was_delaying_the_load_event_of_its_container = m_replicated_state.delays_the_load_event_of_its_container;
    auto previous_compositor_context_id = m_replicated_state.compositor_context_id;
    auto previous_natural_size = m_replicated_state.natural_size_of_active_document;
    page().client().after_context_registration(state.compositor_registration);
    m_replicated_state = move(state);
    DOM::Document::invalidate_full_activity();

    // A container here hears from the document through the replicated state what a document here tells it directly.
    auto container = this->container();
    if (!container)
        return;
    if (previous_compositor_context_id != m_replicated_state.compositor_context_id)
        DOM::RustFFI::rust_html_content_navigable_changed(container.ptr());
    if (was_delaying_the_load_event_of_its_container != m_replicated_state.delays_the_load_event_of_its_container)
        DOM::RustFFI::rust_html_navigable_container_schedule_parser_end_check(container.ptr());
    if (previous_natural_size != m_replicated_state.natural_size_of_active_document)
        give_natural_size_to_container();
}

void RemoteNavigable::give_natural_size_to_container()
{
    if (auto container = this->container())
        set_natural_size_of_content_document(*container, m_replicated_state.natural_size_of_active_document);
}

ReplicatedContainerState RemoteNavigable::container_state() const
{
    if (auto container = this->container())
        return replicated_container_state(*container);
    return m_replicated_state.container;
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#script-closable
bool RemoteNavigable::is_script_closable()
{
    // A navigable is script-closable if it is a top-level traversable, and any of the following are true:
    // - its is created by web content is true; or
    // - its session history entries's size is 1.
    if (!is_top_level_traversable())
        return false;

    return m_replicated_state.top_level_is_created_by_web_content
        || m_replicated_state.top_level_session_history_entry_count == 1;
}

bool RemoteNavigable::delays_the_load_event_of_its_container() const
{
    // A destroyed navigable's document is on its way out, as a local one's is once its delaying flag is cleared.
    return !has_been_destroyed() && m_replicated_state.delays_the_load_event_of_its_container;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
void RemoteNavigable::continue_navigation_in_active_document_agent(PreparedNavigation navigation)
{
    // 9. If the surrounding agent is equal to navigable's active document's relevant agent, then continue these
    //    steps. Otherwise, queue a global task on the navigation and traversal task source given navigable's active
    //    window to continue these steps.
    // NB: The active window lives in the process hosting the active document, so the task is a request to the UI
    //     process, which forwards it to that process.
    auto fetch_client = settings_object_of_fetch_client(navigation.source_snapshot_params->fetch_client);
    if (!fetch_client)
        return;
    auto& source_document = as_if<HTML::Window>(fetch_client->global_object_impl())->associated_document();
    auto source_navigable = source_document.navigable();
    if (!source_navigable)
        return;
    page().client().request_navigation_of_navigable(*this, *source_navigable, source_document, create_prepared_navigation_descriptor(navigation));
}

}
