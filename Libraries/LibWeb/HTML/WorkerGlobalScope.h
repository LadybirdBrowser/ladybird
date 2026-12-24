/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/Utf16String.h>
#include <LibCore/Socket.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>
#include <LibWebCommon/HTML/Scripting/SerializedEnvironmentSettingsObject.h>
#include <LibWebCommon/HTML/WorkerTypes.h>

namespace Web::HTML {

class WorkerGlobalScope;

}

namespace Web::Bindings {

WEB_API void initialize_worker_web_interfaces(HTML::WorkerGlobalScope&);

}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/workers.html#the-workerglobalscope-common-interface
// WorkerGlobalScope is the base class of each real WorkerGlobalScope that will be created when the
// user agent runs the run a worker algorithm.
class WEB_API WorkerGlobalScope : public DOM::EventTarget {
    WEB_WRAPPABLE(WorkerGlobalScope, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(WorkerGlobalScope);

public:
    using Owner = Variant<SerializedDocument, SerializedWorkerGlobalScope>;

    virtual ~WorkerGlobalScope() override;

    // Following methods are from the WorkerGlobalScope IDL definition
    // https://html.spec.whatwg.org/multipage/workers.html#the-workerglobalscope-common-interface

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-self
    GC::Ref<WorkerGlobalScope const> self() const { return *this; }

    virtual Optional<URL::Origin> extract_an_origin() const override;

    virtual PerformTheFetchHook import_scripts_perform_the_fetch_hook() { return nullptr; }

    // Non-IDL public methods

    GC::Ref<GC::ForeignCell> state() const { return m_state; }

    URL::URL url() const;
    void set_url(URL::URL const&);

    // https://html.spec.whatwg.org/multipage/workers.html#concept-workerglobalscope-cross-origin-isolated-capability
    bool cross_origin_isolated_capability() const;
    void set_cross_origin_isolated_capability(bool);

    void set_name(Utf16String const&);
    void set_type(WorkerType);
    void set_internal_port(GC::Ref<MessagePort>);

    Web::Page* page();

    NonnullRefPtr<PolicyContainer> policy_container() const;

    bool is_closing() const;

    void terminate_a_worker();

    void initialize_policy_container(GC::Ref<Fetch::Infrastructure::ResponseView const> response, GC::Ref<EnvironmentSettingsObject> environment);
    void set_policy_container(NonnullRefPtr<PolicyContainer>);
    [[nodiscard]] bool check_embedder_policy(EmbedderPolicy const& owner_policy) const;
    [[nodiscard]] ContentSecurityPolicy::Directives::Directive::Result run_csp_initialization() const;

    URL::Origin site_for_cookies() const;

    void append_to_owner_set(Owner const&);
    void clear_owner_set();
    bool owner_is_secure_context(size_t index) const;

protected:
    explicit WorkerGlobalScope(GC::Ref<Web::Page>);

    virtual void visit_edges(Cell::Visitor&) override;

    void close_a_worker();

private:
    // The WorkerGlobalScope of Bindings/Rust/src/html/worker_global_scope.rs.
    GC::Ref<GC::ForeignCell> m_state;
};

}
