/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibURL/Origin.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLIFrameElement.h>
#include <LibWeb/HTML/HistoryExecutor.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/NavigationParams.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

HashTable<NavigableContainer*>& NavigableContainer::all_instances()
{
    static NeverDestroyed<HashTable<NavigableContainer*>> set;
    return *set;
}

NavigableContainer::NavigableContainer(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    all_instances().set(this);
}

NavigableContainer::~NavigableContainer() = default;

void NavigableContainer::finalize()
{
    Base::finalize();
    all_instances().remove(this);
}

void NavigableContainer::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_content_navigable);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#create-a-new-child-navigable
void NavigableContainer::create_new_child_navigable()
{
    // 1. Let parentNavigable be element's node navigable.
    auto parent_navigable = navigable();

    // 2. Let group be element's node document's browsing context's top-level browsing context's group.
    // NB: The UI process places documents in agents from its canonical browsing context group, so group is not
    //     resolved here.

    // 3. Let browsingContext and document be the result of creating a new browsing context and document given element's node document, element, and group.
    auto& page = document().page();
    auto [browsing_context, document] = BrowsingContext::create_a_new_browsing_context_and_document(page, this->document(), *this);

    // 4. Let targetName be null.
    Optional<Utf16String> target_name;

    // 5. If element has a name content attribute, then set targetName to the value of that attribute.
    if (name().has_value())
        target_name = name().value().to_utf16_string();

    // 6. Let documentState be a new document state, with
    //  - document: document
    //  - initiator origin: document's origin
    //  - origin: document's origin
    //  - navigable target name: targetName
    //  - about base URL: document's about base URL
    auto document_state = HTML::DocumentState::create(document->page().client().allocate_cross_process_id());
    document_state->set_initiator_origin(document->origin());
    document_state->set_origin(document->origin());
    if (target_name.has_value())
        document_state->set_navigable_target_name(*target_name);
    document_state->set_about_base_url(document->about_base_url());

    // 7. Let navigable be a new navigable.
    GC::Ref<LocalNavigable> navigable = *GC::Heap::the().allocate<LocalNavigable>(page, false);

    // 8. Initialize the navigable navigable given documentState and parentNavigable.
    navigable->initialize_navigable(document_state, parent_navigable, *document, parent_navigable->active_document()->visibility_state());
    navigable->inherit_page_state_from(*parent_navigable);

    // 9. Set element's content navigable to navigable.
    m_content_navigable = navigable;
    m_reported_content_navigable_viewport = {};
    m_reported_stats_displayed = {};
    navigable->set_container({}, this);

    publish_dom_paint_facts();
    set_needs_repaint();

    // 10. Let historyEntry be navigable's active session history entry.
    auto history_entry = navigable->active_session_history_entry();

    // NB: An SVG image's page has no UI process to run the traversal steps.
    if (page.client().is_svg_page_client())
        return;

    // 12. Append the following session history traversal steps to traversable:
    // NB: The UI process appends them once it has the navigable.
    // AD-HOC: In a document created for a history traversal, completing this navigable's creation can restore its
    //         session history, and the document's load event waits until then.
    m_content_navigable_may_be_restored = this->document().is_loading_for_a_history_traversal();
    auto operation_id = page.history_executor().record_history_operation({
        .local_target_navigable_id = navigable->id(),
        .local_target_entry = history_entry,
        .on_complete = GC::create_function(heap(), GC::captures(*this, navigable), [](auto& self, auto& navigable, HistoryOperationOutcome) {
            auto content_navigable = self.content_navigable();
            if (!content_navigable || content_navigable->id() != navigable->id() || !self.m_content_navigable_may_be_restored)
                return;
            self.m_content_navigable_may_be_restored = false;
            self.document().schedule_html_parser_end_check();
        }),
    });
    page.client().page_did_create_child_frame(parent_navigable->id(), this->document(), navigable->id(), navigable->hosted_state(), create_pending_session_history_entry_descriptor(*history_entry), document->origin(), document->relevant_settings_object().id, document->id(), operation_id);
}

// https://html.spec.whatwg.org/multipage/browsers.html#concept-bcc-content-document
DOM::Document const* NavigableContainer::content_document() const
{
    // 1. If container's content navigable is null, then return null.
    if (m_content_navigable == nullptr)
        return nullptr;

    // 2. Let document be container's content navigable's active document.
    // NB: A document hosted by another process is never same origin-domain with container's node document here, until
    //     same-origin documents of different pages are stitched together.
    auto* local_navigable = as_if<LocalNavigable>(*m_content_navigable);
    if (!local_navigable)
        return nullptr;
    auto document = local_navigable->active_document();

    // AD-HOC: The active document can be null during navigation, after the old document
    //         has been destroyed but before the new document has been set.
    if (!document)
        return nullptr;

    // 3. If document's origin and container's node document's origin are not same origin-domain, then return null.
    if (!document->origin().is_same_origin_domain(this->document().origin()))
        return nullptr;

    // 4. Return document.
    return document.ptr();
}

DOM::Document const* NavigableContainer::content_document_without_origin_check() const
{
    if (!m_content_navigable)
        return nullptr;

    // A document hosted by another process is not here.
    auto* local_navigable = as_if<LocalNavigable>(*m_content_navigable);
    if (!local_navigable)
        return nullptr;
    return local_navigable->active_document().ptr();
}

// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dom-media-getsvgdocument
DOM::Document const* NavigableContainer::get_svg_document() const
{
    // 1. Let document be this element's content document.
    auto const* document = content_document();

    // 2. If document is non-null and was created by the page load processing model for XML files section because the computed type of the resource in the navigate algorithm was image/svg+xml, then return document.
    if (document && document->content_type() == u"image/svg+xml"sv)
        return document;
    // 3. Return null.
    return nullptr;
}

HTML::WindowProxy* NavigableContainer::content_window()
{
    if (!m_content_navigable)
        return nullptr;

    // INTEROP: Browsers discard the navigables of a removed navigable container right away, while the spec only
    //          destroys their documents in a later task. So a navigable in a destroyed subtree has no WindowProxy here.
    if (m_content_navigable->is_in_a_destroyed_subtree())
        return nullptr;

    return m_content_navigable->active_window_proxy().ptr();
}

// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#shared-attribute-processing-steps-for-iframe-and-frame-elements
Optional<URL::URL> NavigableContainer::shared_attribute_processing_steps_for_iframe_and_frame(InitialInsertion initial_insertion)
{
    if (!navigable())
        return OptionalNone {};

    // AD-HOC: If the element was added and immediately removed, the content navigable will be null. Don't process the
    //         src attribute any further.
    if (!m_content_navigable)
        return {};

    // 1. Let url be the URL record about:blank.
    auto url = URL::about_blank();

    // 2. If element has a src attribute specified, and its value is not the empty string, then:
    auto src_attribute_value = attribute(HTML::AttributeNames::src);
    if (src_attribute_value.has_value() && !src_attribute_value->is_empty()) {
        // 1. Let maybeURL be the result of encoding-parsing a URL given that attribute's value, relative to element's node document.
        auto maybe_url = document().encoding_parse_url(*src_attribute_value);

        // 2. If maybeURL is not failure, then set url to maybeURL.
        if (maybe_url.has_value())
            url = maybe_url.release_value();
    }

    // 3. If the inclusive ancestor navigables of element's node navigable contains a navigable
    //    whose active document's URL equals url with exclude fragments set to true, then return null.
    // INTEROP: Allow one level of self-reference, and return null only when a second navigable matches.
    //          Some sites load their own URL in an iframe.
    bool found_self_reference = false;
    for (auto const& navigable : document().inclusive_ancestor_navigables()) {
        if (!navigable->active_document_url()->equals(url, URL::ExcludeFragment::Yes))
            continue;
        if (found_self_reference)
            return {};
        found_self_reference = true;
    }

    // 4. If url matches about:blank and initialInsertion is true, then perform the URL and history update steps given element's content navigable's active document and url.
    if (url_matches_about_blank(url) && initial_insertion == InitialInsertion::Yes) {
        // NB: A newly inserted element's content navigable was created in this process.
        perform_url_and_history_update_steps(*as<LocalNavigable>(*m_content_navigable).active_document(), url, {}, HistoryHandlingBehavior::Replace, SameDocumentNavigationKind::URLAndHistoryUpdateOfCreation);
    }

    // 5. Return url.
    return url;
}

// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#navigate-an-iframe-or-frame
void NavigableContainer::navigate_an_iframe_or_frame(URL::URL url, ReferrerPolicy::ReferrerPolicy referrer_policy, Optional<Utf16String> srcdoc_string, InitialInsertion initial_insertion)
{
    // 1. Let historyHandling be "auto".
    auto history_handling = NavigationHistoryBehavior::Auto;

    // 2. If element's content navigable's active document is not completely loaded, then set historyHandling to "replace".
    // AD-HOC: Only apply this check during initial insertion. For subsequent attribute-driven navigations,
    //         the previous document may have parsed and run scripts but not yet fired its load event;
    //         forcing "replace" in that case would incorrectly discard the history entry.
    if (initial_insertion == InitialInsertion::Yes) {
        // NB: A newly inserted element's content navigable was created in this process.
        auto active_document = as<LocalNavigable>(*m_content_navigable).active_document();
        if (active_document && !active_document->is_completely_loaded())
            history_handling = NavigationHistoryBehavior::Replace;
    }

    // 3. If element is an iframe:
    Optional<Utf16String> navigation_id;
    if (auto* iframe = as_if<HTMLIFrameElement>(this)) {
        // 1. Set element's pending resource-timing start time to the current high resolution time given element's node
        //    document's relevant global object.
        // AD-HOC: Fetch timing info holds shared times, which Resource Timing converts to times relative to the time
        //         origin. A relative time here would be made relative twice and come out as a large negative value,
        //         so store the coarsened shared current time, as Fetch does for its own start time. See also:
        //         https://github.com/whatwg/fetch/issues/1812
        iframe->set_pending_resource_start_time(HighResolutionTime::coarsened_shared_current_time(relevant_settings_object(*this).cross_origin_isolated_capability()));

        // 2. Set element's pending resource-timing URL to url.
        iframe->set_pending_resource_timing_url(url);

        // NB: The navigation's id tells the pending resource timing apart from a later navigation's.
        navigation_id = generate_a_navigation_id();
        iframe->set_pending_resource_timing_navigation_id(navigation_id);
    }

    // 4. Navigate element's content navigable to url using element's node document, with historyHandling set to historyHandling,
    //    referrerPolicy set to referrerPolicy, documentResource set to srcdocString, and initialInsertion set to
    //    initialInsertion.
    DocumentResource document_resource = Empty {};
    if (srcdoc_string.has_value())
        document_resource = *srcdoc_string;

    MUST(m_content_navigable->navigate({
        .url = move(url),
        .source_document = document(),
        .document_resource = document_resource,
        .history_handling = history_handling,
        .referrer_policy = referrer_policy,
        .initial_insertion = initial_insertion,
        .navigation_id = move(navigation_id),
    }));
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
void NavigableContainer::destroy_the_child_navigable()
{
    // 1. Let navigable be container's content navigable.
    auto navigable = content_navigable();

    // 2. If navigable is null, then return.
    if (!navigable)
        return;

    if (navigable->has_been_destroyed())
        return;

    // 3. Set container's content navigable to null.
    m_content_navigable = nullptr;
    m_reported_content_navigable_viewport = {};
    m_reported_stats_displayed = {};
    navigable->set_container({}, nullptr);
    document().schedule_html_parser_end_check();
    publish_dom_paint_facts();
    set_needs_repaint();

    // The load-event delays and navigation API of the navigable's document are where the document is.
    if (auto* local_navigable = as_if<LocalNavigable>(*navigable)) {
        // AD-HOC: Clear the navigable's "is delaying load events" flag.
        //         This removes the DocumentLoadEventDelayer on the parent document that was
        //         created when the navigable started loading (navigate algorithm step 15).
        //         Without this, the delayer lingers until GC collects the LocalNavigable, which can
        //         block the parent document's load event indefinitely.
        local_navigable->set_delaying_load_events(false);

        // 4. Inform the navigation API about child navigable destruction given navigable.
        // INTEROP: Step 3 leaves navigable without a container, so its document is no longer fully active and the
        //          listeners of the navigate event's abort signal, and of navigateerror, are skipped. Other engines run
        //          them, so navigable is only marked destroyed, which is what makes its document not fully active
        //          here, after this.
        local_navigable->inform_the_navigation_api_about_child_navigable_destruction();

        // NB: The abort ran script, which may have destroyed the navigable already.
        if (navigable->has_been_destroyed())
            return;
    }
    navigable->set_has_been_destroyed();

    if (auto* local_navigable = as_if<LocalNavigable>(*navigable)) {
        // AD-HOC: The spec assumes the active document is non-null in step 5, but during an ancestor
        //         unload the child documents are unloaded (and destroyed) before the ancestor's
        //         pagehide fires. If that pagehide handler then removes a subtree containing this
        //         container, we reach step 5 with navigable's active document already null. We
        //         treat the unload step as a no-op in that case and proceed with the remaining
        //         post-destruction cleanup.
        if (!local_navigable->active_document()) {
            finish_destroying_the_child_navigable(*navigable);
            return;
        }
    }
    // NB: A navigable hosted by another process informs its navigation API there, when the UI process's walk reaches
    //     its document.

    // 5. Destroy a document and its descendants given navigable's active document.
    // AD-HOC: We unload the document and its descendants, instead of just destroying. Unloading fires pagehide at the
    //         document's relevant global object, updates its visibility state to "hidden" (firing visibilitychange),
    //         and fires unload — before destroying the document. The spec as written would leave a removed container's
    //         content documents reporting a "visible" visibility state — with no events fired; Gecko/WebKit/Blink all
    //         fire those events, and report such documents as hidden. This also means starting a view transition in a
    //         removed document skips the transition — since startViewTransition() skips transitions for hidden docs.
    //         See https://github.com/whatwg/html/issues/12288
    // NB: The UI process runs the walk over the navigable's subtree, unloading each document in the page hosting it,
    //     and the navigable's own document too when another page hosts it. It then continues the destruction here.
    document().page().hold_navigable_being_destroyed({}, *navigable);
    document().page().client().page_did_request_child_navigable_unload(navigable->id());

    // 10. Invoke WebDriver BiDi navigable destroyed with navigable.
    // NB: The browser process holds the navigable tree, whose navigables are removed once their documents are
    //     destroyed. It reports navigable's destruction as the tree is now, and ignores the URL given.
    if (WebDriver::BiDi::is_active())
        WebDriver::BiDi::navigation_event(*navigable, "browsingContext.contextDestroyed"sv, {}, document().url());
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document-and-its-descendants
// NB: The UI process continues the unload of destroy_the_child_navigable() here, once it has unloaded the documents of
//     navigable's descendants where they are hosted.
void NavigableContainer::continue_destroying_the_child_navigable(Navigable& navigable)
{
    // 6. Queue a global task on the navigation and traversal task source given document's relevant global object to
    //    perform the following steps:
    queue_a_task(Task::Source::NavigationAndTraversal, nullptr, nullptr, GC::create_function(navigable.heap(), GC::captures(GC::Ref { navigable }), [](auto& navigable) {
        // 1. If firePageSwapSteps is given, then run firePageSwapSteps.
        // 2. Unload document, passing along newDocument if it is not null.
        // NB: The document of a navigable hosted by another process was unloaded there by the UI process.
        if (auto* local_navigable = as_if<LocalNavigable>(*navigable)) {
            if (auto active_document = local_navigable->active_document())
                active_document->unload();
        }

        // 3. If afterAllUnloads was given, then run it.
        finish_destroying_the_child_navigable(*navigable);
    }));
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
void NavigableContainer::finish_destroying_the_child_navigable(Navigable& navigable)
{
    navigable.page().release_navigable_being_destroyed({}, navigable);

    // Not in the spec:
    navigable.page().client().page_did_destroy_child_frame(navigable.id());
    if (auto* local_navigable = as_if<LocalNavigable>(navigable)) {
        local_navigable->remove_from_all_local_navigables();
    } else {
        navigable.page().discard_provisional_navigable(navigable.id());
        as<RemoteNavigable>(navigable).remove_from_all_remote_navigables();
    }

    // 6. Let parentDocState be container's node navigable's active session history entry's document state.
    // NB: The container may have been inserted into another document by the time the unload finishes, and navigable's
    //     parent is the container's node navigable from when navigable was destroyed.
    auto& parent_navigable = as<LocalNavigable>(*navigable.parent());
    // AD-HOC: The container's node navigable can have been destroyed while the UI process unloaded navigable's subtree.
    if (parent_navigable.has_been_destroyed())
        return;
    auto parent_doc_state = parent_navigable.active_session_history_entry()->document_state();

    // 7. Remove the nested history from parentDocState's nested histories whose id equals navigable's id.
    // NB: The UI process performs this step in canonical session history.

    // 8. Let traversable be container's node navigable's traversable navigable.
    // 9. Append the following session history traversal steps to traversable:
    // 1. Update for navigable creation/destruction given traversable.
    parent_navigable.page().history_executor().request_history_operation(NavigableDestructionHistoryOperationParameters {
        .parent_navigable_id = parent_navigable.id(),
        .parent_document_state_id = parent_doc_state->cross_process_id(),
        .navigable_id = navigable.id(),
    });
}

// AD-HOC: The UI process chose another process to host the content navigable's next document. A RemoteNavigable
//         represents the navigable here from then on, with the WindowProxy scripts hold for it.
void NavigableContainer::swap_content_navigable_to_remote(Badge<Page>, ReplicatedNavigableState replicated_state)
{
    auto& local_navigable = as<LocalNavigable>(*m_content_navigable);
    auto remote_navigable = RemoteNavigable::create(document().page(), local_navigable.id(), local_navigable.parent(), move(replicated_state));
    remote_navigable->set_container({}, this);
    // The document the navigable displayed here was unloaded, after its descendants in the pages hosting them. The
    // WindowProxy scripts hold stays theirs.
    VERIFY(!local_navigable.active_document());
    if (auto window_proxy = local_navigable.window_proxy_after_unload()) {
        remote_navigable->set_window_proxy(*window_proxy);
        window_proxy->set_window(remote_navigable->active_window());
    }
    m_content_navigable = remote_navigable;
    remote_navigable->give_natural_size_to_container();
    publish_dom_paint_facts();
    set_needs_repaint();

    local_navigable.set_container({}, nullptr);
    local_navigable.set_delaying_load_events(false);
    local_navigable.set_has_been_destroyed();
    local_navigable.remove_from_all_local_navigables();
}

// AD-HOC: The document of the local navigable that stood beside the content navigable's RemoteNavigable activated:
//         it is the content navigable from now on, and the navigable standing for the document hosted elsewhere is
//         done with.
void NavigableContainer::swap_content_navigable_to_local(Badge<Page>, LocalNavigable& navigable)
{
    auto& remote_navigable = as<RemoteNavigable>(*m_content_navigable);
    VERIFY(remote_navigable.provisional_navigable().ptr() == &navigable);

    m_content_navigable = navigable;
    publish_dom_paint_facts();
    set_needs_repaint();

    remote_navigable.set_container({}, nullptr);
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#completely-finish-loading
void NavigableContainer::content_navigable_completely_finished_loading()
{
    // NB: container is this element.
    // 4. If container is an iframe element, then queue an element task on the DOM manipulation task source given container to run the iframe load event steps given container.
    if (is<HTMLIFrameElement>(*this)) {
        queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(heap(), GC::captures(*this), [](NavigableContainer& self) {
            run_iframe_load_event_steps(static_cast<HTMLIFrameElement&>(self));
        }));
    }
    // 5. Otherwise, if container is non-null, then queue an element task on the DOM manipulation task source given container to fire an event named load at container.
    else {
        queue_an_element_task(Task::Source::DOMManipulation, GC::create_function(heap(), GC::captures(*this), [](NavigableContainer& self) {
            self.dispatch_event(DOM::Event::create(EventNames::load, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(self))));
        }));
    }

    // AD-HOC: Finishing a child document can unblock its parent's load-event-delay phase, so wake the parent parser end
    //         state after queueing the container's load event.
    document().schedule_html_parser_end_check();
}

// https://html.spec.whatwg.org/multipage/iframe-embed-object.html#potentially-delays-the-load-event
bool NavigableContainer::currently_delays_the_load_event() const
{
    if (!m_potentially_delays_the_load_event)
        return false;

    // If an element type potentially delays the load event, then for each element element of that type,
    // the user agent must delay the load event of element's node document if element's content navigable is non-null
    // and any of the following are true:
    if (!m_content_navigable)
        return false;

    if (m_content_navigable_may_be_restored)
        return true;

    return m_content_navigable->delays_the_load_event_of_its_container();
}

// Clips rect to the document's viewport and to every clipping containing block above layout_node.
static CSSPixelRect visible_part_in_document_viewport(Layout::Node const& layout_node, CSSPixelRect rect)
{
    auto visible = rect.intersected(CSSPixelRect { {}, layout_node.document().viewport_rect().size() });
    return Painting::visible_rect_in_containing_blocks(layout_node, visible, Layout::RustFFI::ViewportSpace::VisualViewport);
}

// The bounding box, in the coordinates of the content box's document, of a rect in that document's viewport.
static CSSPixelRect transform_rect_to_local(Layout::Node const& layout_node, CSSPixelRect const& rect)
{
    auto top_left = Painting::point_to_local(layout_node, rect.top_left(), Layout::RustFFI::ViewportSpace::VisualViewport);
    auto bottom_right = top_left;
    for (auto corner : { rect.top_right(), rect.bottom_left(), rect.bottom_right() }) {
        auto local = Painting::point_to_local(layout_node, corner, Layout::RustFFI::ViewportSpace::VisualViewport);
        top_left = { min(top_left.x(), local.x()), min(top_left.y(), local.y()) };
        bottom_right = { max(bottom_right.x(), local.x()), max(bottom_right.y(), local.y()) };
    }
    return { top_left, { bottom_right.x() - top_left.x(), bottom_right.y() - top_left.y() } };
}

void NavigableContainer::report_stats_displayed(bool displayed)
{
    set_rendering_pending_displayed(*m_content_navigable, displayed);
    if (m_reported_stats_displayed == displayed)
        return;
    m_reported_stats_displayed = displayed;
    document().page().client().page_did_update_frame_stats_displayed(m_content_navigable->id(), displayed);
}

void NavigableContainer::report_content_navigable_viewport_rect(Layout::BegunRead const& read)
{
    if (!m_content_navigable)
        return;
    // A hit test records the display list of its own document only, so another document under the same local root
    // may still be waiting for layout. Its containers report on the next rendering update, which lays out every
    // document before it records.
    if (!document().layout_is_up_to_date())
        return;
    auto const* layout_node = this->layout_node(read);
    if (layout_node)
        report_used_color_scheme(layout_node->color_scheme());
    if (!layout_node || !Painting::is_navigable_container_viewport_paintable(*layout_node)) {
        if (Core::StatsLog::the())
            report_stats_displayed(false);
        return;
    }

    // The content navigable's viewport is the container's content box, which keeps its size under the transforms
    // above the container. Those place its origin in the viewport of the local root through the viewports of the
    // documents between them, each of which shows only part of it.
    auto content_box = Painting::absolute_rect(*layout_node);
    auto origin = Painting::rect_to_viewport(*layout_node, { content_box.location(), {} }, Layout::RustFFI::ViewportSpace::VisualViewport).location();
    auto visible = visible_part_in_document_viewport(*layout_node, Painting::rect_to_viewport(*layout_node, content_box, Layout::RustFFI::ViewportSpace::VisualViewport));
    Vector<Layout::Node const*> containers { layout_node };
    auto navigable = document().navigable();
    for (; navigable && !navigable->is_local_root();) {
        auto container = navigable->container();
        if (!container || !container->document().layout_is_up_to_date())
            return;
        // Each container's box is a read of the render state of its own document.
        Layout::ForcedReadScope container_read { container->document() };
        auto const* container_layout_node = container->layout_node(container_read);
        if (!container_layout_node || !Painting::is_navigable_container_viewport_paintable(*container_layout_node)) {
            if (Core::StatsLog::the())
                report_stats_displayed(false);
            return;
        }
        // The content box's origin is the origin of the child's viewport, and the transforms above the container
        // apply to the child as they do to the container.
        auto container_position = Painting::absolute_position(*container_layout_node);
        origin = Painting::rect_to_viewport(*container_layout_node, { origin.translated(container_position), {} }, Layout::RustFFI::ViewportSpace::VisualViewport).location();
        visible = Painting::rect_to_viewport(*container_layout_node, visible.translated(container_position), Layout::RustFFI::ViewportSpace::VisualViewport);
        auto container_rect = Painting::rect_to_viewport(*container_layout_node, Painting::absolute_rect(*container_layout_node), Layout::RustFFI::ViewportSpace::VisualViewport);
        visible.intersect(visible_part_in_document_viewport(*container_layout_node, container_rect));
        containers.append(container_layout_node);
        navigable = container->document().navigable();
    }
    if (!navigable)
        return;

    // The local root itself shows only what the top-level viewport shows of it.
    if (auto intersection = navigable->viewport_intersection(); intersection.has_value())
        visible.intersect(*intersection);

    // The visible part is the content's to intersect with, so it goes back through the transforms into the content box.
    for (auto const* container_layout_node : containers.in_reverse())
        visible = transform_rect_to_local(*container_layout_node, visible).translated(-Painting::absolute_position(*container_layout_node));
    visible.intersect({ {}, content_box.size() });
    if (Core::StatsLog::the()) {
        bool displayed = !visible.is_empty() && !document().navigable()->has_inclusive_ancestor_with_visibility_hidden();
        if (auto const* values = style_inherited_set_values())
            displayed &= CSS::visibility_from_inherited_bits(values->bits) != CSS::Visibility::Hidden;
        report_stats_displayed(displayed);
    }

    // The report is in the device pixels the content is laid out in, so a change of zoom level reports again.
    auto& page = document().page();
    ReportedContentNavigableViewport reported { page.css_to_device_rect({ origin, content_box.size() }), page.css_to_device_rect(visible) };
    if (m_reported_content_navigable_viewport == reported)
        return;
    m_reported_content_navigable_viewport = reported;
    page.client().page_did_update_child_frame_viewport(m_content_navigable->id(), reported.rect, reported.intersection);
}

// A content navigable whose document another process hosts decides whether its canvas is opaque by the container's
// used color scheme, which it reads through its replicated state.
void NavigableContainer::report_used_color_scheme(CSS::PreferredColorScheme color_scheme)
{
    if (color_scheme == CSS::PreferredColorScheme::Auto)
        color_scheme = CSS::PreferredColorScheme::Light;
    if (m_used_color_scheme == color_scheme)
        return;
    m_used_color_scheme = color_scheme;
    document().page().client().page_did_change_navigable_container_state(m_content_navigable->id(), replicated_container_state());
}

void NavigableContainer::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);
    if (namespace_.has_value() || name != AttributeNames::scrolling || !first_is_one_of(local_name(), TagNames::iframe, TagNames::frame))
        return;

    // https://html.spec.whatwg.org/multipage/rendering.html#the-page
    bool suppresses_scrolling = value.has_value() && value->is_one_of_ignoring_ascii_case(u"no"sv, u"off"sv, u"noscroll"sv);
    if (m_suppresses_viewport_scrolling == suppresses_scrolling)
        return;
    m_suppresses_viewport_scrolling = suppresses_scrolling;
    if (!m_content_navigable)
        return;
    if (auto* child = as_if<LocalNavigable>(*m_content_navigable); child && child->active_document())
        child->active_document()->set_needs_layout_update(DOM::SetNeedsLayoutReason::FrameScrollingAttributeChange);
    document().page().client().page_did_change_navigable_container_state(m_content_navigable->id(), replicated_container_state());
}

ReplicatedContainerState NavigableContainer::replicated_container_state()
{
    ReplicatedContainerState state;
    state.suppresses_viewport_scrolling = m_suppresses_viewport_scrolling;
    state.is_in_document_tree = document().is_ancestor_of(*this);
    if (auto const* iframe = as_if<HTMLIFrameElement>(*this))
        state.iframe_sandboxing_flag_set = iframe->iframe_sandboxing_flag_set();
    state.document_active_sandboxing_flag_set = document().active_sandboxing_flag_set();
    state.document_policy_container = document().policy_container()->serialize();
    state.document_permissions_policy = document().permissions_policy();
    state.local_name = local_name();
    state.name = name();
    state.iframe_referrer_policy = determine_iframe_element_referrer_policy(*this);
    state.container_policy = process_permissions_policy_attributes();
    state.used_color_scheme = m_used_color_scheme;
    state.document_cache_mode_while_loading = document().cache_mode_while_loading();
    return state;
}

// https://w3c.github.io/webappsec-permissions-policy/#declared-origin
static URL::Origin declared_origin(HTMLIFrameElement const& node)
{
    // 1. If node's node document's sandboxed origin browsing context flag is set, then return a new opaque origin.
    if (has_flag(node.document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedOrigin))
        return URL::Origin::create_opaque();

    // 2. If node's sandbox attribute is set, and does not contain the allow-same-origin keyword, then return a new
    //    opaque origin.
    if (auto sandbox = node.get_attribute(AttributeNames::sandbox); sandbox.has_value() && has_flag(parse_a_sandboxing_directive(sandbox->utf16_view()), SandboxingFlagSet::SandboxedOrigin))
        return URL::Origin::create_opaque();

    // 3. If node's srcdoc attribute is set, then return node's node document's origin.
    if (node.has_attribute(AttributeNames::srcdoc))
        return node.document().origin();

    // 4. If node's src attribute is set:
    if (auto src = node.get_attribute(AttributeNames::src); src.has_value()) {
        // 1. Let url be the result of parsing node's src attribute, relative to node's node document.
        auto url = node.document().encoding_parse_url(src->utf16_view());

        // 2. If url is not failure, return url's origin.
        if (url.has_value())
            return url->origin();
    }

    // 5. Return node's node document's origin.
    return node.document().origin();
}

// https://w3c.github.io/webappsec-permissions-policy/#algo-process-policy-attributes
PermissionsPolicy::PolicyDirective NavigableContainer::process_permissions_policy_attributes() const
{
    // 1. If element is not an iframe element, then return an empty policy directive.
    auto const* iframe = as_if<HTMLIFrameElement>(*this);
    if (!iframe)
        return {};

    // 2. Let container policy be the result of running Parse policy directive given the value of element's allow
    //    attribute, the origin of element's node document, and element's declared origin.
    auto allow_attribute = get_attribute_value(AttributeNames::allow);
    auto allow = allow_attribute.utf16_view().to_utf8_but_should_be_ported_to_utf16();
    auto container_policy = PermissionsPolicy::parse_policy_directive(allow, document().origin(), declared_origin(*iframe));

    // 3. If element's allowfullscreen attribute is specified, and container policy does not contain an entry for the
    //    fullscreen feature,
    if (has_attribute(AttributeNames::allowfullscreen) && !container_policy.contains(PermissionsPolicy::PolicyControlledFeature::Fullscreen)) {
        // 1. Set container policy[fullscreen] = the special value *.
        PermissionsPolicy::Allowlist allowlist;
        allowlist.is_the_special_value_star = true;
        container_policy.set(PermissionsPolicy::PolicyControlledFeature::Fullscreen, move(allowlist));
    }

    // 4. Return container policy.
    return container_policy;
}

PermissionsPolicy::PermissionsPolicy NavigableContainer::create_a_permissions_policy(GC::Ptr<NavigableContainer const> container, URL::Origin const& origin)
{
    if (!container)
        return PermissionsPolicy::create_a_permissions_policy_for_a_navigable({}, origin);
    auto container_policy = container->process_permissions_policy_attributes();
    auto const& node_document = container->document();
    return PermissionsPolicy::create_a_permissions_policy_for_a_navigable(PermissionsPolicy::NavigableContainerPolicyInputs { node_document.permissions_policy(), node_document.origin(), container_policy }, origin);
}

void NavigableContainer::set_potentially_delays_the_load_event(bool value)
{
    m_potentially_delays_the_load_event = value;
    if (!value)
        document().schedule_html_parser_end_check();
}

// The steps of the members of the elements that are navigable containers, which the Rust bindings run in C++, see
// Bindings/Rust/src/html/navigable_container.rs.
enum class NavigableContainerSteps : u8 {
    ContentDocument,
    ContentWindow,
    GetSVGDocument,
    ContentNavigable,
    ContentNavigableActiveWindowProxy,
};

extern "C" {

WEB_API void* web_html_navigable_container_steps(DOM::Node&, NavigableContainerSteps);

// Returns the document, or the WindowProxy, or the content navigable, or null.
void* web_html_navigable_container_steps(DOM::Node& node, NavigableContainerSteps steps)
{
    auto& container = static_cast<NavigableContainer&>(node);
    switch (steps) {
    case NavigableContainerSteps::ContentDocument:
        return const_cast<DOM::Document*>(container.content_document());
    case NavigableContainerSteps::ContentWindow: {
        return container.content_window();
    }
    case NavigableContainerSteps::GetSVGDocument:
        return const_cast<DOM::Document*>(container.get_svg_document());
    case NavigableContainerSteps::ContentNavigable:
        return container.content_navigable().ptr();
    case NavigableContainerSteps::ContentNavigableActiveWindowProxy:
        return container.content_navigable()->active_window_proxy().ptr();
    }
    VERIFY_NOT_REACHED();
}
}

}
