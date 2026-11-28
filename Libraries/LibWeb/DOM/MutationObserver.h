/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/Root.h>
#include <LibWeb/Bindings/MutationObserver.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/MutationRecord.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::HTML {

struct SimilarOriginWindowAgent;

}

namespace Web::DOM {

class RustDOMHooks;

// https://dom.spec.whatwg.org/#dictdef-mutationobserverinit
struct MutationObserverOptions {
    // NB: The attribute filter is present if has_attribute_filter is set.
    Vector<Utf16FlyString> attribute_filter;
    bool has_attribute_filter { false };
    Optional<bool> attribute_old_value;
    Optional<bool> attributes;
    Optional<bool> character_data;
    Optional<bool> character_data_old_value;
    bool child_list { false };
    bool subtree { false };
};

// https://dom.spec.whatwg.org/#mutationobserver
class MutationObserver final : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(MutationObserver, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(MutationObserver);

public:
    static GC::Ref<MutationObserver> create_for_constructor(JS::Object& relevant_global_object, GC::Ptr<WebIDL::CallbackType>);
    virtual ~MutationObserver() override;

    WebIDL::ExceptionOr<void> observe(Node& target, MutationObserverOptions options);
    WebIDL::ExceptionOr<void> observe(Node& target, Bindings::MutationObserverInit const& options);
    void disconnect();
    Vector<GC::Root<MutationRecord>> take_records();

    Vector<GC::Weak<Node>>& node_list() { return m_node_list; }
    Vector<GC::Weak<Node>> const& node_list() const { return m_node_list; }

    void append_to_transient_node_set(Badge<RustDOMHooks>, Node&);
    void remove_transient_registered_observers();

    WebIDL::CallbackType& callback() { return *m_callback; }

    u64 creation_index() const { return m_creation_index; }

    void enqueue_record(Badge<RustDOMHooks>, GC::Ref<MutationRecord> mutation_record)
    {
        m_record_queue.append(*mutation_record);
    }

private:
    MutationObserver(GC::Ptr<WebIDL::CallbackType>, HTML::SimilarOriginWindowAgent& relevant_agent);

    virtual void visit_edges(GC::Cell::Visitor&) override;

    // https://dom.spec.whatwg.org/#concept-mo-callback
    GC::Member<WebIDL::CallbackType> m_callback;

    // https://dom.spec.whatwg.org/#mutationobserver-creation-index
    u64 m_creation_index { 0 };

    // https://dom.spec.whatwg.org/#mutationobserver-node-list
    // Registered observers in a node’s registered observer list have a weak reference to the node.
    Vector<GC::Weak<Node>> m_node_list;

    // https://dom.spec.whatwg.org/#mutationobserver-transient-node-set
    Vector<GC::Weak<Node>> m_transient_node_set;

    // https://dom.spec.whatwg.org/#concept-mo-queue
    Vector<GC::Ref<MutationRecord>> m_record_queue;
};

WEB_API void queue_mutation_observer_microtask(HTML::SimilarOriginWindowAgent&);

}
