/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/Scripting/WindowEnvironmentSettingsObject.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(BrowsingContext);

namespace {

// NB: Laid out as NewBrowsingContextInitializationAbi in Bindings/Rust/src/html/browsing_context.rs.
struct NewBrowsingContextInitializationABI {
    URL::FFI::FfiOrigin const* origin;
    CrossProcessId const* document_id;
    EnvironmentId const* environment_id;
    SandboxingFlagSet popup_sandboxing_flags;
};

}

extern "C" {
// Defined in Bindings/Rust/src/html/browsing_context.rs.
DOM::Document* web_html_create_a_new_auxiliary_browsing_context_and_document(Page&, BrowsingContext& opener, NewBrowsingContextInitializationABI);
DOM::Document* web_html_create_a_new_browsing_context_and_document(Page&, DOM::Document* creator, DOM::Element* embedder, WindowProxy* existing_window_proxy, NewBrowsingContextInitializationABI);

// Called by Bindings/Rust/src/html/browsing_context.rs.
BrowsingContext* web_html_allocate_browsing_context(Page&);
void web_html_determine_the_origin_of_a_new_browsing_context(Page&, SandboxingFlagSet, URL::FFI::FfiOrigin const* source_origin, CrossProcessId const* child_document_id, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_html_set_up_the_settings_object_of_a_new_browsing_context(Page&, GC::Cell* realm_execution_context, URL::FFI::RustUrl const& top_level_creation_url, URL::FFI::FfiOrigin const* top_level_origin, u64 const* agent_cluster_id, CrossOriginIsolationMode, EnvironmentId const*, CrossProcessId const* child_document_id);
}

template<typename Callback>
static BrowsingContext::BrowsingContextAndDocument create_with_initialization(Optional<URL::Origin> const& origin, Optional<CrossProcessId> const& document_id, Optional<EnvironmentId> const& environment_id, SandboxingFlagSet popup_sandboxing_flags, Callback create)
{
    GC::Ptr<DOM::Document> document;
    auto create_with_origin = [&](URL::FFI::FfiOrigin const* origin) {
        document = create({
            .origin = origin,
            .document_id = document_id.has_value() ? &*document_id : nullptr,
            .environment_id = environment_id.has_value() ? &*environment_id : nullptr,
            .popup_sandboxing_flags = popup_sandboxing_flags,
        });
    };
    if (origin.has_value()) {
        URL::RustIntegration::lend_origin_to_ffi(*origin, [&](auto const& origin) { create_with_origin(&origin); });
    } else {
        create_with_origin(nullptr);
    }
    return { *document->browsing_context(), *document };
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-auxiliary-browsing-context
BrowsingContext::BrowsingContextAndDocument BrowsingContext::create_a_new_auxiliary_browsing_context_and_document(GC::Ref<Page> page, GC::Ref<HTML::BrowsingContext> opener, Optional<URL::Origin> determined_origin, Optional<CrossProcessId> document_id, Optional<EnvironmentId> environment_id, SandboxingFlagSet popup_sandboxing_flags)
{
    return create_with_initialization(determined_origin, document_id, environment_id, popup_sandboxing_flags, [&](NewBrowsingContextInitializationABI initialization) {
        return web_html_create_a_new_auxiliary_browsing_context_and_document(page, opener, initialization);
    });
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#creating-a-new-browsing-context
BrowsingContext::BrowsingContextAndDocument BrowsingContext::create_a_new_browsing_context_and_document(GC::Ref<Page> page, GC::Ptr<DOM::Document> creator, GC::Ptr<DOM::Element> embedder, GC::Ptr<WindowProxy> existing_window_proxy, Optional<URL::Origin> determined_origin, Optional<CrossProcessId> document_id, Optional<EnvironmentId> environment_id, SandboxingFlagSet popup_sandboxing_flags)
{
    return create_with_initialization(determined_origin, document_id, environment_id, popup_sandboxing_flags, [&](NewBrowsingContextInitializationABI initialization) {
        return web_html_create_a_new_browsing_context_and_document(page, creator.ptr(), embedder.ptr(), existing_window_proxy.ptr(), initialization);
    });
}

BrowsingContext* web_html_allocate_browsing_context(Page& page)
{
    return GC::Heap::the().allocate<BrowsingContext>(page).ptr();
}

void web_html_determine_the_origin_of_a_new_browsing_context(Page& page, SandboxingFlagSet sandbox_flags, URL::FFI::FfiOrigin const* source_origin, CrossProcessId const* child_document_id, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    Optional<URL::Origin::OpaqueData::Nonce> sandboxed_origin_nonce;
    if (child_document_id) {
        sandboxed_origin_nonce = page.client().derive_sandboxed_origin_nonce(*child_document_id);
    }

    Optional<URL::Origin> creator_origin;
    if (source_origin) {
        creator_origin = URL::RustIntegration::origin_from_ffi(*source_origin);
    }
    auto determined_origin = determine_the_origin(URL::about_blank(), sandbox_flags, move(creator_origin), sandboxed_origin_nonce);
    URL::RustIntegration::lend_origin_to_ffi(determined_origin, [&](auto const& ffi_origin) { on_origin(origin, &ffi_origin); });
}

void web_html_set_up_the_settings_object_of_a_new_browsing_context(Page& page, GC::Cell* realm_execution_context, URL::FFI::RustUrl const& top_level_creation_url, URL::FFI::FfiOrigin const* top_level_origin, u64 const* agent_cluster_id, CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, EnvironmentId const* determined_environment_id, CrossProcessId const* child_document_id)
{
    Optional<EnvironmentId> environment_id;
    if (determined_environment_id) {
        environment_id = *determined_environment_id;
    } else if (child_document_id) {
        environment_id = page.client().derive_environment_id(*child_document_id);
    }

    URL::URL url;
    url.set_from_rust(top_level_creation_url);
    WindowEnvironmentSettingsObject::setup(
        page,
        URL::about_blank(),
        *realm_execution_context,
        url,
        URL::RustIntegration::origin_from_ffi(*top_level_origin),
        agent_cluster_id ? Optional<u64> { *agent_cluster_id } : Optional<u64> {},
        agent_cluster_cross_origin_isolation_mode,
        move(environment_id));
}

BrowsingContext::BrowsingContext(GC::Ref<Page> page)
    : m_page(page)
{
    // NB: Rust reads a BrowsingContext as the BrowsingContextPrefix it starts with.
    static_assert(offsetof(BrowsingContext, m_core) == offsetof(DOM::RustFFI::BrowsingContextPrefix, core));
    static_assert(offsetof(BrowsingContext, m_core) >= sizeof(GC::Cell));
}

BrowsingContext::~BrowsingContext() = default;

Optional<CrossProcessId> BrowsingContext::opener_navigable_id() const
{
    if (auto navigable = opener_navigable())
        return navigable->id();
    return {};
}

GC::Ptr<Navigable> BrowsingContext::opener_navigable() const
{
    return DOM::RustFFI::rust_html_browsing_context_opener_navigable(const_cast<BrowsingContext*>(this));
}

Optional<CrossProcessId> BrowsingContext::one_permitted_sandboxed_navigator_navigable_id() const
{
    if (auto* navigable = DOM::RustFFI::rust_html_browsing_context_one_permitted_sandboxed_navigator_navigable(const_cast<BrowsingContext*>(this))) {
        return navigable->id();
    }
    return {};
}

// NB: The browsing context active in a navigable another process hosts is there, and its WindowProxy stands for it.
void BrowsingContext::set_opener_browsing_context(Navigable& navigable)
{
    m_core.opener_browsing_context_window_proxy = navigable.active_window_proxy();
}

void BrowsingContext::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    DOM::RustFFI::rust_html_trace_browsing_context(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
    visitor.visit(m_page);
}

// https://html.spec.whatwg.org/multipage/document-sequences.html#bc-tlbc
GC::Ptr<BrowsingContext> BrowsingContext::top_level_browsing_context() const
{
    return DOM::RustFFI::rust_html_browsing_context_top_level_browsing_context(const_cast<BrowsingContext*>(this));
}

// https://html.spec.whatwg.org/multipage/browsers.html#active-document
DOM::Document const* BrowsingContext::active_document() const
{
    return m_core.active_document.ptr();
}

// https://html.spec.whatwg.org/multipage/browsers.html#active-document
DOM::Document* BrowsingContext::active_document()
{
    return m_core.active_document.ptr();
}

// https://html.spec.whatwg.org/multipage/browsers.html#active-window
HTML::Window* BrowsingContext::active_window()
{
    // A browsing context's active window is its WindowProxy object's [[Window]] internal slot value.
    return m_core.window_proxy->window().ptr();
}

// https://html.spec.whatwg.org/multipage/browsers.html#active-window
HTML::Window const* BrowsingContext::active_window() const
{
    // A browsing context's active window is its WindowProxy object's [[Window]] internal slot value.
    return m_core.window_proxy->window().ptr();
}

HTML::WindowProxy* BrowsingContext::window_proxy()
{
    return m_core.window_proxy.ptr();
}

HTML::WindowProxy const* BrowsingContext::window_proxy() const
{
    return m_core.window_proxy.ptr();
}

void BrowsingContext::set_active_window(GC::Ref<HTML::Window> window)
{
    m_core.window_proxy->set_window(window);
}

// https://html.spec.whatwg.org/multipage/browsers.html#determining-the-creation-sandboxing-flags
// Given the navigable whose container is embedder, which reads the container's facts wherever the element is.
SandboxingFlagSet determine_the_creation_sandboxing_flags(BrowsingContext const& browsing_context, Navigable const& navigable)
{
    // To determine the creation sandboxing flags for browsing context (a browsing context), given embedder (null or an
    // element), return the union of the flags that are present in the following sandboxing flag sets:
    SandboxingFlagSet sandboxing_flags {};

    // - If embedder is null, then the flags set on browsing context's popup sandboxing flag set.
    if (!navigable.container_local_name().has_value()) {
        sandboxing_flags |= browsing_context.popup_sandboxing_flag_set();
    } else {
        // - If embedder is an element, then the flags set on embedder's iframe sandboxing flag set.
        sandboxing_flags |= navigable.container_iframe_sandboxing_flag_set();

        // - If embedder is an element, then the flags set on embedder's node document's active sandboxing flag set.
        sandboxing_flags |= navigable.container_document_active_sandboxing_flag_set();
    }

    return sandboxing_flags;
}

bool BrowsingContext::has_navigable_been_destroyed() const
{
    auto const* document = active_document();
    if (!document)
        return true;
    auto navigable = document->navigable();
    return !navigable || navigable->has_been_destroyed();
}

}
