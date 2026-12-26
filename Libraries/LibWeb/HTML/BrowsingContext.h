/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <LibGC/Cell.h>
#include <LibURL/Origin.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/SessionHistoryEntry.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>

namespace Web::HTML {

class WEB_API BrowsingContext final : public GC::Cell {
    GC_CELL(BrowsingContext, GC::Cell);
    GC_DECLARE_ALLOCATOR(BrowsingContext);

public:
    struct BrowsingContextAndDocument {
        GC::Ref<BrowsingContext> browsing_context;
        GC::Ref<DOM::Document> document;
    };

    static BrowsingContextAndDocument create_a_new_browsing_context_and_document(GC::Ref<Page> page, GC::Ptr<DOM::Document> creator, GC::Ptr<DOM::Element> embedder, GC::Ptr<WindowProxy> existing_window_proxy = {}, Optional<URL::Origin> determined_origin = {}, Optional<CrossProcessId> document_id = {}, Optional<EnvironmentId> environment_id = {}, SandboxingFlagSet popup_sandboxing_flags = {});
    static BrowsingContextAndDocument create_a_new_auxiliary_browsing_context_and_document(GC::Ref<Page> page, GC::Ref<HTML::BrowsingContext> opener, Optional<URL::Origin> determined_origin, Optional<CrossProcessId> document_id, Optional<EnvironmentId> environment_id, SandboxingFlagSet popup_sandboxing_flags);

    virtual ~BrowsingContext() override;

    bool is_auxiliary() const { return m_core.is_auxiliary; }

    DOM::Document const* active_document() const;
    DOM::Document* active_document();

    HTML::WindowProxy* window_proxy();
    HTML::WindowProxy const* window_proxy() const;
    // NB: The Rust bindings create the exotic object of a new WindowProxy of a wrapper world in the realm of the world
    //     that asked for it, and move it to the realm that its [[Window]] has in the world.
    void set_active_window(GC::Ref<HTML::Window>);

    void set_window_proxy(GC::Ptr<WindowProxy>);

    HTML::Window* active_window();
    HTML::Window const* active_window() const;

    Page& page() { return m_page; }
    Page const& page() const { return m_page; }

    GC::Ptr<BrowsingContext> top_level_browsing_context() const;

    Optional<u64> browsing_context_group_id() const { return m_browsing_context_group_id; }
    void set_browsing_context_group_id(Optional<u64> id) { m_browsing_context_group_id = id; }

    // https://html.spec.whatwg.org/multipage/browsers.html#one-permitted-sandboxed-navigator
    void set_the_one_permitted_sandboxed_navigator(GC::Ptr<BrowsingContext> browsing_context) { m_core.the_one_permitted_sandboxed_navigator = browsing_context; }
    Optional<CrossProcessId> one_permitted_sandboxed_navigator_navigable_id() const;

    bool has_navigable_been_destroyed() const;

    Optional<CrossProcessId> opener_navigable_id() const;
    GC::Ptr<Navigable> opener_navigable() const;
    void set_opener_browsing_context(GC::Ptr<BrowsingContext>);
    void set_opener_browsing_context(Navigable&);
    void set_is_auxiliary(bool is_auxiliary) { m_core.is_auxiliary = is_auxiliary; }

    SandboxingFlagSet popup_sandboxing_flag_set() const { return m_core.popup_sandboxing_flag_set; }
    void set_popup_sandboxing_flag_set(SandboxingFlagSet value) { m_core.popup_sandboxing_flag_set = value; }

private:
    explicit BrowsingContext(GC::Ref<Page>);

    virtual void visit_edges(Cell::Visitor&) override;

    // NB: libweb_rust defines this state, see Rust/src/html/browsing_context.rs.
    DOM::RustFFI::BrowsingContextCore m_core {};

    GC::Ref<Page> m_page;

    // https://html.spec.whatwg.org/multipage/browsers.html#tlbc-group
    Optional<u64> m_browsing_context_group_id;
};

SandboxingFlagSet determine_the_creation_sandboxing_flags(BrowsingContext const&, GC::Ptr<DOM::Element> embedder);
SandboxingFlagSet determine_the_creation_sandboxing_flags(BrowsingContext const&, Navigable const&);

}
