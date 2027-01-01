/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibURL/Origin.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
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
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

GC::Ptr<Navigable> content_navigable(NavigableContainer const& container)
{
    return DOM::RustFFI::rust_html_navigable_container_content_navigable(&container);
}

static void set_content_navigable(NavigableContainer& container, Navigable& navigable)
{
    DOM::RustFFI::rust_html_navigable_container_set_content_navigable(&container, &navigable);
}

static DOM::Document const* content_document_without_origin_check(NavigableContainer const& container)
{
    auto content_navigable = HTML::content_navigable(container);
    if (!content_navigable)
        return nullptr;

    // A document hosted by another process is not here.
    auto* local_navigable = as_if<LocalNavigable>(*content_navigable);
    if (!local_navigable)
        return nullptr;
    return local_navigable->active_document().ptr();
}

static void remove_from_the_navigables_of_this_process(Navigable& navigable)
{
    if (auto* local_navigable = as_if<LocalNavigable>(navigable)) {
        local_navigable->remove_from_all_local_navigables();
    } else {
        navigable.page().discard_provisional_navigable(navigable.id());
        as<RemoteNavigable>(navigable).remove_from_all_remote_navigables();
    }
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#destroy-a-child-navigable
static void finish_destroying_the_child_navigable(Navigable& navigable)
{
    navigable.page().release_navigable_being_destroyed(navigable);

    // 6. Let parentDocState be container's node navigable's active session history entry's document state.
    // NB: The container may have moved to another document while unloading. Use the original parent, if still live.
    auto& parent_navigable = as<LocalNavigable>(*navigable.parent());
    Optional<CrossProcessId> parent_document_state_id;
    if (!parent_navigable.has_been_destroyed())
        parent_document_state_id = parent_navigable.active_session_history_entry()->document_state()->cross_process_id();

    // NB: The Hub process runs steps 7 to 9 while removing the child from the canonical tree.
    navigable.page().client().page_did_destroy_child_frame(navigable.id(), parent_document_state_id);
    remove_from_the_navigables_of_this_process(navigable);
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document-and-its-descendants
// NB: The Hub process runs the walk over the navigable's subtree, unloading each document in the page hosting it, and
//     the navigable's own document too when another page hosts it. It then has
//     continue_destroying_the_child_navigable() run.
static void unload_the_child_navigable(Navigable& navigable)
{
    navigable.page().hold_navigable_being_destroyed(navigable);
    navigable.page().client().page_did_request_child_navigable_unload(navigable.id());
}

// https://html.spec.whatwg.org/multipage/document-lifecycle.html#unload-a-document-and-its-descendants
// NB: The Hub process continues unload_the_child_navigable() here, once it has unloaded the documents of navigable's
//     descendants where they are hosted.
void continue_destroying_the_child_navigable(Navigable& navigable)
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

// AD-HOC: The UI process chose another process to host the content navigable's next document. A RemoteNavigable
//         represents the navigable here from then on, with the WindowProxy scripts hold for it.
void swap_content_navigable_to_remote(Badge<Page>, NavigableContainer& container, ReplicatedNavigableState replicated_state)
{
    auto& local_navigable = as<LocalNavigable>(*content_navigable(container));
    auto remote_navigable = RemoteNavigable::create(container.document().page(), local_navigable.id(), local_navigable.parent(), move(replicated_state));
    remote_navigable->set_container(container);
    // The document the navigable displayed here was unloaded, after its descendants in the pages hosting them. The
    // WindowProxy scripts hold stays theirs.
    VERIFY(!local_navigable.active_document());
    if (auto window_proxy = local_navigable.window_proxy_after_unload()) {
        remote_navigable->set_window_proxy(*window_proxy);
        window_proxy->set_window(remote_navigable->active_window());
    }
    set_content_navigable(container, remote_navigable);
    remote_navigable->give_natural_size_to_container();
    DOM::RustFFI::rust_html_content_navigable_changed(&container);

    local_navigable.set_container(nullptr);
    local_navigable.set_delaying_load_events(false);
    local_navigable.set_has_been_destroyed();
    local_navigable.remove_from_all_local_navigables();
}

// AD-HOC: The document of the local navigable that stood beside the content navigable's RemoteNavigable activated:
//         it is the content navigable from now on, and the navigable standing for the document hosted elsewhere is
//         done with.
void swap_content_navigable_to_local(Badge<Page>, NavigableContainer& container, LocalNavigable& navigable)
{
    auto& remote_navigable = as<RemoteNavigable>(*content_navigable(container));
    VERIFY(remote_navigable.provisional_navigable().ptr() == &navigable);

    set_content_navigable(container, navigable);
    DOM::RustFFI::rust_html_content_navigable_changed(&container);

    remote_navigable.set_container(nullptr);
}

// https://w3c.github.io/webappsec-permissions-policy/#declared-origin
static URL::Origin declared_origin(HTMLIFrameElement const& node)
{
    // 1. If node's node document's sandboxed origin browsing context flag is set, then return a new opaque origin.
    if (has_flag(node.document().active_sandboxing_flag_set(), SandboxingFlagSet::SandboxedOrigin))
        return URL::Origin::create_opaque();

    // 2. If node's sandbox attribute is set, and does not contain the allow-same-origin keyword, then return a new
    //    opaque origin.
    if (auto sandbox = node.get_attribute(AttributeNames::sandbox); sandbox.has_value() && has_flag(parse_a_sandboxing_directive(*sandbox), SandboxingFlagSet::SandboxedOrigin))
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
static PermissionsPolicy::PolicyDirective process_permissions_policy_attributes(NavigableContainer const& container)
{
    // 1. If element is not an iframe element, then return an empty policy directive.
    auto const* iframe = as_if<HTMLIFrameElement>(container);
    if (!iframe)
        return {};

    // 2. Let container policy be the result of running Parse policy directive given the value of element's allow
    //    attribute, the origin of element's node document, and element's declared origin.
    auto allow_attribute = container.get_attribute_value(AttributeNames::allow);
    auto allow = allow_attribute.utf16_view().to_utf8_but_should_be_ported_to_utf16();
    auto container_policy = PermissionsPolicy::parse_policy_directive(allow, container.document().origin(), declared_origin(*iframe));

    // 3. If element's allowfullscreen attribute is specified, and container policy does not contain an entry for the
    //    fullscreen feature,
    if (container.has_attribute(AttributeNames::allowfullscreen) && !container_policy.contains(PermissionsPolicy::PolicyControlledFeature::Fullscreen)) {
        // 1. Set container policy[fullscreen] = the special value *.
        PermissionsPolicy::Allowlist allowlist;
        allowlist.is_the_special_value_star = true;
        container_policy.set(PermissionsPolicy::PolicyControlledFeature::Fullscreen, move(allowlist));
    }

    // 4. Return container policy.
    return container_policy;
}

ReplicatedContainerState replicated_container_state(NavigableContainer& container)
{
    ReplicatedContainerState state;
    state.element.suppresses_viewport_scrolling = DOM::RustFFI::rust_html_navigable_container_suppresses_viewport_scrolling(&container);
    state.element.is_in_document_tree = container.document().is_ancestor_of(container);
    if (auto const* iframe = as_if<HTMLIFrameElement>(container))
        state.element.iframe_sandboxing_flag_set = HTML::iframe_sandboxing_flag_set(*iframe);
    state.document.active_sandboxing_flag_set = container.document().active_sandboxing_flag_set();
    state.document.policy_container = container.document().policy_container()->serialize();
    state.document.permissions_policy = container.document().permissions_policy();
    state.element.local_name = container.local_name();
    state.element.name = container.name();
    state.element.iframe_referrer_policy = determine_iframe_element_referrer_policy(container);
    state.element.container_policy = process_permissions_policy_attributes(container);
    state.element.used_color_scheme = DOM::RustFFI::rust_html_navigable_container_used_color_scheme_is_dark(&container) ? CSS::PreferredColorScheme::Dark : CSS::PreferredColorScheme::Light;
    state.document.cache_mode_while_loading = container.document().cache_mode_while_loading();
    return state;
}

PermissionsPolicy::PermissionsPolicy create_a_permissions_policy(GC::Ptr<NavigableContainer const> container, URL::Origin const& origin)
{
    if (!container)
        return PermissionsPolicy::create_a_permissions_policy_for_a_navigable({}, origin);
    auto container_policy = process_permissions_policy_attributes(*container);
    auto const& node_document = container->document();
    return PermissionsPolicy::create_a_permissions_policy_for_a_navigable(PermissionsPolicy::NavigableContainerPolicyInputs { node_document.permissions_policy(), node_document.origin(), container_policy }, origin);
}

void set_natural_size_of_content_document(NavigableContainer& container, CSS::SizeWithAspectRatio const& size)
{
    Layout::RustFFI::FfiNaturalSize natural_size {
        .width = size.width,
        .height = size.height,
        .has_aspect_ratio = size.aspect_ratio.has_value(),
        .aspect_ratio_numerator = size.aspect_ratio.has_value() ? size.aspect_ratio->numerator() : 0,
        .aspect_ratio_denominator = size.aspect_ratio.has_value() ? size.aspect_ratio->denominator() : 0,
    };
    DOM::RustFFI::rust_html_navigable_container_set_natural_size_of_content_document(&container, &natural_size);
}

}

// NB: What Rust/src/html/navigable_container.rs asks of C++.
namespace Web::DOM::RustFFI {

void web_html_navigable_container_viewport_scrolling_changed(Node* node)
{
    auto& container = as<HTML::NavigableContainer>(*node);
    auto content_navigable = HTML::content_navigable(container);
    if (auto* child = as_if<HTML::LocalNavigable>(*content_navigable); child && child->active_document())
        child->active_document()->set_needs_layout_update(RustFFI::LayoutUpdateReason::FrameScrollingAttributeChange);
    container.document().page().client().page_did_change_navigable_container_state(content_navigable->id(), HTML::replicated_container_state(container));
}

void web_html_set_viewport_size_of_content_navigable(Node* container, CSSPixelSize const* size)
{
    auto* navigable = as_if<HTML::LocalNavigable>(HTML::content_navigable(as<HTML::NavigableContainer>(*container)).ptr());
    if (navigable && navigable->viewport_size() != *size)
        navigable->set_viewport_size(*size);
}

void web_html_navigable_container_report_state(Node* node)
{
    auto& container = as<HTML::NavigableContainer>(*node);
    container.document().page().client().page_did_change_navigable_container_state(HTML::content_navigable(container)->id(), HTML::replicated_container_state(container));
}

void web_html_navigable_container_report_rendering_displayed(Node* node, bool displayed, bool changed)
{
    if (!Core::StatsLog::the())
        return;
    auto& container = as<HTML::NavigableContainer>(*node);
    auto content_navigable = HTML::content_navigable(container);
    set_rendering_pending_displayed(*content_navigable, displayed);
    if (changed)
        container.document().page().client().page_did_update_frame_stats_displayed(content_navigable->id(), displayed);
}

void web_html_navigable_container_report_viewport(Node* node, ReportedContentNavigableViewport const* viewport)
{
    auto& container = as<HTML::NavigableContainer>(*node);
    auto to_rect = [](int const(&rect)[4]) { return DevicePixelRect { rect[0], rect[1], rect[2], rect[3] }; };
    container.document().page().client().page_did_update_child_frame_viewport(HTML::content_navigable(container)->id(), to_rect(viewport->rect), to_rect(viewport->intersection));
}

bool web_html_composited_context_of_content_navigable(Node* node, u64* id)
{
    auto& container = as<HTML::NavigableContainer>(*node);
    auto content_navigable = HTML::content_navigable(container);
    if (!content_navigable || content_navigable->has_been_destroyed())
        return false;
    Optional<Web::CompositorContextId> context_id;
    if (auto const* remote_navigable = as_if<HTML::RemoteNavigable>(*content_navigable)) {
        // The content is composited by the process hosting it.
        context_id = remote_navigable->compositor_context_id();
    } else {
        auto const& local_navigable = as<HTML::LocalNavigable>(*content_navigable);
        if (local_navigable.has_compositor_context()) {
            auto const* hosted_document = HTML::content_document_without_origin_check(container);
            if (!hosted_document || !hosted_document->is_render_blocked())
                context_id = local_navigable.compositor_context().id();
        }
    }
    if (!context_id.has_value())
        return false;
    *id = context_id->value();
    return true;
}

HTML::LocalNavigable* web_html_create_and_initialize_a_child_navigable(Node* node, size_t target_name, HTML::LocalNavigable* parent)
{
    auto& document = as<Document>(*node);

    auto document_state = HTML::DocumentState::create(document.page().client().allocate_cross_process_id());
    document_state->set_initiator_origin(document.origin());
    document_state->set_origin(document.origin());
    if (target_name != 0)
        document_state->set_navigable_target_name(Utf16String::from_raw(target_name));
    document_state->set_about_base_url(document.about_base_url());

    GC::Ref<HTML::LocalNavigable> navigable = *GC::Heap::the().allocate<HTML::LocalNavigable>(document.page(), false);
    navigable->initialize_navigable(document_state, document.page().client().allocate_cross_process_id(), *parent, document, parent->active_document()->visibility_state());
    navigable->inherit_page_state_from(*parent);
    return navigable.ptr();
}

void web_html_append_the_steps_for_creating_a_child_navigable(Node* node, HTML::LocalNavigable* raw_navigable)
{
    auto& container = as<HTML::NavigableContainer>(*node);
    auto& navigable = *raw_navigable;
    auto& container_document = container.document();
    auto& page = container_document.page();
    auto& document = *navigable.active_document();

    // AD-HOC: A navigable's first document is active in it from the navigable's initialization, before scripts may run
    //         for it, and WebDriver BiDi creates its realm and runs its preload scripts then.
    // NB: The preload scripts run once the Hub has heard of the navigable, as they can create objects the process
    //     introduces to the Hub, which requires the IDs it allocates to be introduced in order.
    auto run_preload_scripts = [&] {
        if (WebDriver::BiDi::is_active())
            WebDriver::BiDi::document_is_ready_for_scripts(document);
    };

    // NB: An SVG image's page has no UI process to run the traversal steps.
    if (page.client().is_svg_page_client()) {
        run_preload_scripts();
        return;
    }

    auto history_entry = navigable.active_session_history_entry();
    auto operation_id = page.history_executor().record_history_operation({
        .local_target_navigable_id = navigable.id(),
        .local_target_entry = history_entry,
        .on_complete = GC::create_function(container.heap(), GC::captures(container, navigable), [](auto& container, auto& navigable, HistoryOperationOutcome) {
            auto content_navigable = HTML::content_navigable(container);
            if (!content_navigable || content_navigable->id() != navigable.id())
                return;
            if (!rust_html_navigable_container_take_content_navigable_may_be_restored(&container))
                return;
            rust_html_navigable_container_schedule_parser_end_check(&container);
        }),
    });
    page.client().page_did_create_child_frame(navigable.parent()->id(), container_document, navigable.id(), HTML::replicated_container_state(container), navigable.hosted_state(), HTML::create_pending_session_history_entry_descriptor(*history_entry), document.id(), operation_id);
    run_preload_scripts();
}

void web_html_unload_the_child_navigable(HTML::Navigable* navigable)
{
    HTML::unload_the_child_navigable(*navigable);
}

void web_html_finish_destroying_the_child_navigable(HTML::Navigable* navigable)
{
    HTML::finish_destroying_the_child_navigable(*navigable);
}

void web_html_destroy_navigable_with_its_container_document(HTML::Navigable* navigable)
{
    // The document's nested histories are kept for a later traversal back to it.
    navigable->page().client().page_did_destroy_child_frame(navigable->id(), {});
    navigable->set_has_been_destroyed();
    HTML::remove_from_the_navigables_of_this_process(*navigable);
}

void web_html_invoke_webdriver_bidi_navigable_destroyed(Node* container, HTML::Navigable* navigable)
{
    if (WebDriver::BiDi::is_active())
        WebDriver::BiDi::navigation_event(*navigable, "browsingContext.contextDestroyed"sv, {}, container->document().url());
}

}
