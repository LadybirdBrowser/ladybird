/*
 * Copyright (c) 2026-present, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/Origin.h>
#include <LibURL/RustIntegration.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Navigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/PreparedNavigationDescriptor.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/SourceSnapshotParams.h>
#include <LibWeb/HTML/TokenizedFeatures.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWebCommon/HTML/ActivateTab.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/HTML/WebViewHints.h>

namespace Web::HTML {

Navigable::Navigable(GC::Ref<Page> page, IsLocal is_local)
    : m_page(page)
{
    // NB: Rust reads a Navigable as the NavigablePrefix it starts with.
    static_assert(offsetof(Navigable, m_core) == offsetof(DOM::RustFFI::NavigablePrefix, core));
    static_assert(offsetof(Navigable, m_core) >= sizeof(GC::Cell));
    static_assert(sizeof(Navigable) == sizeof(DOM::RustFFI::NavigablePrefix));

    m_core.is_local = is_local == IsLocal::Yes;
}

Navigable::~Navigable() = default;

void Navigable::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    DOM::RustFFI::rust_html_trace_navigable(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
    visitor.visit(m_page);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
GC::Ptr<NavigableContainer> Navigable::container() const
{
    // The container of a navigable navigable is the navigable container whose nested navigable is navigable, or null if there is no such element.
    return static_cast<NavigableContainer*>(m_core.container.ptr());
}

void Navigable::set_container(GC::Ptr<NavigableContainer> container)
{
    m_core.container = container;
}

void Navigable::set_has_been_destroyed()
{
    m_core.has_been_destroyed = true;
    DOM::Document::invalidate_full_activity();
}

// The name content attribute of this navigable's container, which another process reports when it holds the container.
Optional<Utf16FlyString> Navigable::container_name() const
{
    if (auto container = this->container())
        return container->name();
    return container_state().element.name;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container-document
GC::Ptr<DOM::Document> Navigable::container_document() const
{
    auto container = this->container();

    // 1. If navigable's container is null, then return null.
    if (!container)
        return nullptr;

    // 2. Return navigable's container's node document.
    return container->document();
}

PermissionsPolicy::PermissionsPolicy Navigable::create_a_permissions_policy_from_a_response(URL::Origin const& origin, HTTP::HeaderList const& response_header_list) const
{
    if (!parent())
        return PermissionsPolicy::create_a_permissions_policy_for_a_navigable_from_response({}, origin, response_header_list);

    // NB: The container's node document is the parent's active document. An origin not yet replicated is same origin
    //     with nothing, which withholds features whose default allowlist is 'self'.
    auto container_document_origin = parent()->active_document_origin().value_or_lazy_evaluated([] { return URL::Origin::create_opaque(); });
    auto container_state = this->container_state();
    PermissionsPolicy::NavigableContainerPolicyInputs container { container_state.document.permissions_policy, container_document_origin, container_state.element.container_policy };
    return PermissionsPolicy::create_a_permissions_policy_for_a_navigable_from_response(container, origin, response_header_list);
}

bool Navigable::is_ancestor_of(Navigable const& other) const
{
    return DOM::RustFFI::rust_html_navigable_is_ancestor_of(const_cast<Navigable*>(this), const_cast<Navigable*>(&other));
}

// The currently focused area of the walk from this navigable down, as far as this page holds it. Other processes can
// host the documents on the way to the tab's focused navigable. The walk then resumes at the nearest navigable above the
// focused navigable that this page hosts, or ends at the nearest container this page holds.
GC::Ptr<DOM::Node> Navigable::currently_focused_area_shown_by_focused_navigable()
{
    if (!page().client().has_focus())
        return nullptr;
    return focused_area_shown_by_focused_navigable_regardless_of_system_focus();
}

GC::Ptr<DOM::Node> Navigable::focused_area_shown_by_focused_navigable_regardless_of_system_focus()
{
    auto focused_navigable = page().focused_navigable();
    if (!focused_navigable || (focused_navigable.ptr() != this && !is_ancestor_of(*focused_navigable)))
        return nullptr;

    for (auto navigable = focused_navigable; navigable; navigable = navigable->parent()) {
        if (auto* local_navigable = as_if<LocalNavigable>(*navigable))
            return local_navigable->focused_area_regardless_of_system_focus();
        if (navigable.ptr() == this)
            return nullptr;
        if (auto container = navigable->container())
            return container;
    }
    return nullptr;
}

void append_navigable(void* navigables, Navigable* navigable)
{
    static_cast<Vector<GC::Root<Navigable>>*>(navigables)->append(*navigable);
}

Vector<GC::Root<Navigable>> Navigable::active_document_inclusive_descendant_navigables()
{
    Vector<GC::Root<Navigable>> navigables;
    DOM::RustFFI::rust_html_navigable_active_document_inclusive_descendant_navigables(this, &navigables, append_navigable);
    return navigables;
}

void Navigable::set_parent(GC::Ptr<Navigable> parent)
{
    m_core.parent = parent;
    DOM::Document::invalidate_full_activity();
}

bool Navigable::is_in_a_destroyed_subtree() const
{
    return DOM::RustFFI::rust_html_navigable_is_in_a_destroyed_subtree(const_cast<Navigable*>(this));
}

GC::Ptr<Navigable> Navigable::find(CrossProcessId id)
{
    // AD-HOC: Step 3 of destroy a child navigable, after which the navigable is no longer a child, is deferred until
    //         its document has unloaded. A destroyed navigable is not found, although
    //         Document::document_tree_child_navigables() still includes it until then.
    if (has_been_destroyed())
        return nullptr;
    if (this->id() == id)
        return this;

    for (auto container : all_navigable_containers()) {
        auto child = content_navigable(*container);
        if (!child || !active_document_is(container->document()))
            continue;
        if (auto navigable = child->find(id))
            return navigable;
    }
    return nullptr;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-traversable
GC::Ref<Navigable> Navigable::traversable_navigable()
{
    // 1. Let navigable be inputNavigable.
    GC::Ref<Navigable> navigable = *this;

    // 2. While navigable is not a traversable navigable, set navigable to navigable's parent.
    while (!navigable->is_traversable())
        navigable = *navigable->parent();

    // 3. Return navigable.
    return navigable;
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-top
GC::Ref<Navigable> Navigable::top_level_traversable()
{
    // 1. Let navigable be inputNavigable.
    GC::Ref<Navigable> navigable = *this;

    // 2. While navigable's parent is not null, set navigable to navigable's parent.
    while (navigable->parent())
        navigable = *navigable->parent();

    // 3. Return navigable.
    return navigable;
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate
WebIDL::ExceptionOr<void> Navigable::navigate(NavigateParams params)
{
    auto url = params.url.to_rust();
    DOM::RustFFI::NavigateParams rust_params {
        .cxx_params = &params,
        .srcdoc = 0,
        .navigation_id = params.navigation_id.has_value() ? params.navigation_id->raw_identity() : 0,
        .referrer_policy = static_cast<size_t>(params.referrer_policy),
        .source_element = params.source_element,
        .history_handling = static_cast<DOM::RustFFI::NavigationHistoryBehavior>(params.history_handling),
        .user_involvement = static_cast<DOM::RustFFI::UserNavigationInvolvement>(params.user_involvement),
        .is_initial_insertion = params.initial_insertion == InitialInsertion::Yes,
        .exceptions_enabled = params.exceptions_enabled,
        .has_cxx_document_resource = !params.document_resource.has<Empty>(),
        .has_response = params.response != nullptr,
        .has_form_data_entry_list = params.form_data_entry_list.has_value(),
    };
    if (!DOM::RustFFI::rust_html_navigate(this, &url, params.source_document.ptr(), &rust_params))
        return WebIDL::SecurityError::create("Source document's node navigable is not allowed to navigate"_utf16);
    return {};
}

static DOM::RustFFI::SourceSnapshotParams source_snapshot_params_to_rust(SourceSnapshotParams const& params)
{
    return {
        .cell = const_cast<SourceSnapshotParams*>(&params),
        .has_transient_activation = params.has_transient_activation,
        .sandboxing_flags = to_underlying(params.sandboxing_flags),
    };
}

// https://html.spec.whatwg.org/multipage/browsing-the-web.html#allowed-to-navigate
bool Navigable::allowed_by_sandboxing_to_navigate(Navigable const& target, SourceSnapshotParams const& source_snapshot_params) const
{
    auto rust_source_snapshot_params = source_snapshot_params_to_rust(source_snapshot_params);
    return DOM::RustFFI::rust_html_navigable_allowed_by_sandboxing_to_navigate(const_cast<Navigable*>(this), const_cast<Navigable*>(&target), &rust_source_snapshot_params);
}

GC::Ptr<Navigable> navigable_with_id_in_any_page(Page const& preferred_page, CrossProcessId id)
{
    // A local navigable is the navigable itself, so scanning those first stands one in another page ahead of any
    // proxy of it.
    GC::Ptr<Navigable> match;
    auto consider = [&](Navigable& navigable) {
        if (navigable.id() != id || navigable.has_been_destroyed())
            return false;
        if (&navigable.page() == &preferred_page) {
            match = navigable;
            return true;
        }
        if (!match)
            match = navigable;
        return false;
    };

    for (auto& navigable : all_local_navigables()) {
        if (consider(navigable))
            return match;
    }
    for (auto& navigable : all_remote_navigables()) {
        if (consider(navigable))
            return match;
    }
    return match;
}

// The top-level browsing contexts of a group, as the navigables they are active in: the traversables this process
// hosts, and its stand-ins for those other processes host. A traversable hosted here stands ahead of any stand-in.
// A provisional traversable is not active yet: the stand-in for the traversable another process hosts represents it.
Vector<GC::Root<Navigable>> top_level_navigables_in_browsing_context_group(Optional<u64> browsing_context_group_id)
{
    Vector<GC::Root<Navigable>> navigables;
    if (!browsing_context_group_id.has_value())
        return navigables;
    auto consider = [&](Navigable& navigable) {
        if (!navigable.is_top_level_traversable() || navigable.has_been_destroyed() || navigable.browsing_context_group_id() != browsing_context_group_id)
            return;
        if (auto* local_navigable = as_if<LocalNavigable>(navigable); local_navigable && local_navigable->is_provisional())
            return;
        if (any_of(navigables, [&](auto const& seen) { return seen->id() == navigable.id(); }))
            return;
        navigables.append(navigable);
    };
    for (auto& navigable : all_local_navigables())
        consider(navigable);
    for (auto& navigable : all_remote_navigables())
        consider(navigable);
    return navigables;
}

}

// NB: What Rust/src/html/navigable.rs asks of C++.
namespace Web::DOM::RustFFI {

void web_html_navigable_set_has_been_destroyed(HTML::Navigable* navigable)
{
    navigable->set_has_been_destroyed();
}

void web_html_local_navigable_report_state_to_remote_container(HTML::LocalNavigable* navigable)
{
    navigable->report_state_to_remote_container();
}

void web_html_local_navigable_report_navigation_stopped(HTML::LocalNavigable* navigable, size_t raw_navigation_id)
{
    navigable->page().client().navigation_stopped(navigable->id(), Utf16String::from_raw(raw_navigation_id));
}

bool web_html_local_navigable_should_block_pop_ups(HTML::LocalNavigable* navigable)
{
    return navigable->page().should_block_pop_ups();
}

struct RequestedWebView {
    AK_ALLOC_WITH_KMALLOC;

public:
    PageClient::NewWebViewResult new_web_view;
    GC::Root<Page> page;
};

void* web_html_local_navigable_request_a_new_web_view(HTML::LocalNavigable* navigable, size_t raw_name, bool no_opener, ActivateTab activate_tab, FfiWebViewHints const* ffi_hints, HTML::WindowType* window_type)
{
    auto device_pixels = [](i32 const* value) -> Optional<DevicePixels> {
        if (!value)
            return {};
        return DevicePixels { *value };
    };
    HTML::WebViewHints hints;
    hints.popup = ffi_hints->popup;
    hints.width = device_pixels(ffi_hints->width);
    hints.height = device_pixels(ffi_hints->height);
    hints.screen_x = device_pixels(ffi_hints->screen_x);
    hints.screen_y = device_pixels(ffi_hints->screen_y);

    auto new_web_view = navigable->page().client().page_did_request_new_web_view(static_cast<HTML::ActivateTab>(activate_tab), hints, navigable->id(), Utf16String::from_raw(raw_name), no_opener ? HTML::TokenizedFeature::NoOpener::Yes : HTML::TokenizedFeature::NoOpener::No, navigable->active_document()->base_url());
    if (!new_web_view.page)
        return nullptr;

    *window_type = new_web_view.window_type;
    GC::Root<Page> page { new_web_view.page };
    return new RequestedWebView { move(new_web_view), move(page) };
}

HTML::LocalNavigable* web_html_create_a_new_top_level_traversable(void* requested_web_view, HTML::BrowsingContext* opener, HTML::SandboxingFlagSet popup_sandboxing_flags)
{
    auto web_view = adopt_own(*static_cast<RequestedWebView*>(requested_web_view));
    return HTML::LocalTraversableNavigable::create_for_new_web_view(move(web_view->new_web_view), opener, popup_sandboxing_flags).ptr();
}

void web_html_local_navigable_set_is_created_by_web_content(HTML::LocalNavigable* navigable, bool is_created_by_web_content)
{
    as<HTML::LocalTraversableNavigable>(*navigable).set_is_created_by_web_content(is_created_by_web_content);
}

size_t web_html_navigable_target_name(HTML::Navigable* navigable)
{
    return Utf16String { navigable->target_name() }.to_raw_leaked();
}

void web_html_navigable_for_each_top_level_navigable_in_browsing_context_group(HTML::Navigable* navigable, void* context, ReceiveNavigable receive)
{
    for (auto const& top_level_navigable : HTML::top_level_navigables_in_browsing_context_group(navigable->browsing_context_group_id()))
        receive(context, top_level_navigable.ptr());
}

bool web_html_remote_navigable_active_browsing_context_is_auxiliary(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_browsing_context_is_auxiliary();
}

HTML::Navigable* web_html_remote_navigable_active_browsing_context_opener_navigable(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_browsing_context_opener_navigable().ptr();
}

bool web_html_remote_navigable_active_document_is_fully_active(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_document_is_fully_active();
}

void web_html_remote_navigable_for_each_child_navigable(HTML::Navigable* navigable, void* context, ReceiveNavigable receive)
{
    for (auto const& child : as<HTML::RemoteNavigable>(*navigable).children())
        receive(context, child.ptr());
}

void* web_html_remote_navigable_active_window_proxy(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_window_proxy().ptr();
}

bool web_html_remote_navigable_delays_the_load_event_of_its_container(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).delays_the_load_event_of_its_container();
}

static_assert(to_underlying(NavigationHistoryBehavior::Auto) == to_underlying(Bindings::NavigationHistoryBehavior::Auto));
static_assert(to_underlying(NavigationHistoryBehavior::Push) == to_underlying(Bindings::NavigationHistoryBehavior::Push));
static_assert(to_underlying(NavigationHistoryBehavior::Replace) == to_underlying(Bindings::NavigationHistoryBehavior::Replace));
static_assert(to_underlying(CspNavigationType::FormSubmission) == to_underlying(ContentSecurityPolicy::Directives::NavigationType::FormSubmission));
static_assert(to_underlying(CspNavigationType::Other) == to_underlying(ContentSecurityPolicy::Directives::NavigationType::Other));
static_assert(to_underlying(UserNavigationInvolvement::BrowserUI) == to_underlying(HTML::UserNavigationInvolvement::BrowserUI));
static_assert(to_underlying(UserNavigationInvolvement::Activation) == to_underlying(HTML::UserNavigationInvolvement::Activation));
static_assert(to_underlying(UserNavigationInvolvement::None) == to_underlying(HTML::UserNavigationInvolvement::None));

void web_html_remote_navigable_active_document_url(HTML::Navigable* navigable, void* context, ReceiveLentValue receive)
{
    if (auto url = as<HTML::RemoteNavigable>(*navigable).active_document_url(); url.has_value()) {
        auto rust_url = url->to_rust();
        receive(context, &rust_url);
    }
}

void web_html_remote_navigable_active_document_origin(HTML::Navigable* navigable, void* context, ReceiveLentValue receive)
{
    if (auto origin = as<HTML::RemoteNavigable>(*navigable).active_document_origin(); origin.has_value())
        URL::RustIntegration::lend_origin_to_ffi(*origin, [&](auto const& ffi_origin) { receive(context, &ffi_origin); });
}

Node* web_html_navigable_currently_focused_area_shown_by_focused_navigable(HTML::Navigable* navigable)
{
    return navigable->currently_focused_area_shown_by_focused_navigable().ptr();
}

HTML::SandboxingFlagSet web_html_remote_navigable_active_document_sandboxing_flag_set(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_document_sandboxing_flag_set();
}

bool web_html_remote_navigable_active_document_has_cross_site_ancestor(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_document_has_cross_site_ancestor();
}

bool web_html_remote_navigable_active_window_has_sticky_activation(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_window_has_sticky_activation();
}

HTML::Navigable* web_html_remote_navigable_one_permitted_sandboxed_navigator(HTML::Navigable* navigable)
{
    return as<HTML::RemoteNavigable>(*navigable).active_browsing_context_one_permitted_sandboxed_navigator().ptr();
}

SourceSnapshotParams web_html_snapshot_source_snapshot_params(Node* source_document)
{
    return HTML::source_snapshot_params_to_rust(HTML::snapshot_source_snapshot_params(static_cast<Document*>(source_document)));
}

void web_html_retain_blob_url_entry(Node* source_document, HTML::Navigable* navigable, void const* raw_url)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    if (auto const* blob = url.blob_url_entry()->object.get_pointer<URL::BlobURLEntry::Blob>())
        as<Document>(*source_document).page().client().page_did_retain_blob_url_token(navigable->id(), blob->token);
}

void web_html_continue_navigation(HTML::Navigable* navigable, void const* raw_url, NavigateParams const* params, NavigationSnapshots const* snapshots)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    URL::URL initiator_base_url;
    initiator_base_url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(snapshots->initiator_base_url));

    HTML::NavigateParams params_of_rust_caller;
    if (params->srcdoc != 0)
        params_of_rust_caller.document_resource = Utf16String::from_raw(params->srcdoc);
    auto& cxx_params = params->cxx_params ? *static_cast<HTML::NavigateParams*>(params->cxx_params) : params_of_rust_caller;

    navigable->continue_navigation_in_active_document_agent({
        .url = move(url),
        .document_resource = move(cxx_params.document_resource),
        .response = cxx_params.response,
        .history_handling = static_cast<Bindings::NavigationHistoryBehavior>(params->history_handling),
        .navigation_api_state = move(cxx_params.navigation_api_state),
        .form_data_entry_list = move(cxx_params.form_data_entry_list),
        .referrer_policy = static_cast<ReferrerPolicy::ReferrerPolicy>(params->referrer_policy),
        .user_involvement = static_cast<HTML::UserNavigationInvolvement>(params->user_involvement),
        .navigation_id = Utf16String::from_raw(snapshots->navigation_id),
        .source_element = as_if<Element>(params->source_element.ptr()),
        .initial_insertion = params->is_initial_insertion ? HTML::InitialInsertion::Yes : HTML::InitialInsertion::No,
        .api_method_tracker = cxx_params.api_method_tracker,
        .csp_navigation_type = static_cast<ContentSecurityPolicy::Directives::NavigationType>(snapshots->csp_navigation_type),
        .source_snapshot_params = *static_cast<HTML::SourceSnapshotParams*>(snapshots->source_snapshot_params),
        .initiator_origin_snapshot = URL::RustIntegration::origin_from_ffi(*static_cast<URL::FFI::FfiOrigin const*>(snapshots->initiator_origin)),
        .initiator_base_url_snapshot = move(initiator_base_url),
    });
}

}
