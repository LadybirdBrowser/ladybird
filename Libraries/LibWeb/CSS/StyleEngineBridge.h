/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/CSS/StyleEngineIdentifiers.h>
#include <LibWeb/CSS/StyleRecordID.h>
#include <LibWeb/ComputedValuesRustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS::StyleEngineFFI {

using Layout::RustFFI::BegunRead;
using Layout::RustFFI::DocumentHost;

// The entries of the table in Rust/src/css/style/boundary.rs, which cbindgen cannot see: a macro expands to them. A
// test there checks each declaration against its row. An AK Span crosses by value as the table's FfiSpan.
extern "C" {
void style_engine_set_view_transition_classes(DocumentHost const*, StyleNodeID document_element, ReadonlySpan<StyleAtomID> names, ReadonlySpan<StyleAtomID> classes);
void style_engine_set_fold_id_and_class_name_case(DocumentHost const*, bool fold);
void style_engine_mark_relation_only_style_node(DocumentHost const*, StyleNodeID node);
void style_engine_set_node_dom_paint_facts(DocumentHost const*, StyleNodeID node, u8 facts);
void style_engine_set_element_unique_node_id(DocumentHost const*, StyleNodeID node, u64 unique_node_id);
void style_engine_record_environment_change(DocumentHost const*, u8 changes);
void style_engine_record_custom_property_registration_change(DocumentHost const*);
void style_engine_flush(DocumentHost const*);
void style_engine_end_deferred_geometry_transaction_flush(DocumentHost const*);
void style_engine_record_derived_element_style_input(DocumentHost const*, StyleNodeID node, u8 reaction, u8 inherited_style_groups);
void style_engine_record_font_input_changes(DocumentHost const*, ReadonlySpan<u32> family_name_lengths, ReadonlySpan<u16> family_name_units, ReadonlySpan<u64> font_lists);
void style_engine_fill_loaded_font_faces(DocumentHost const*, ReadonlySpan<u64> fills);
void style_engine_set_element_replaced_content_input(DocumentHost const*, StyleNodeID node, u8 kind, u8 present, u32 const* values);
void style_engine_note_size_container_needs_evaluation_after_layout(DocumentHost const*, StyleNodeID node);
void style_engine_record_size_container_query_dependents(DocumentHost const*, StyleNodeID container);
void style_engine_evaluate_size_containers_needing_evaluation_after_layout(DocumentHost const*);
u32 style_engine_connected_element_count(DocumentHost const*, BegunRead const*);
bool style_engine_self_check_is_enabled(DocumentHost const*);
bool style_engine_flown_update_awaits_self_check(DocumentHost const*);
bool style_engine_pending_transaction_may_affect_layout_geometry(DocumentHost const*, BegunRead const*);
void style_engine_defer_pending_transaction_for_geometry_read(DocumentHost const*, BegunRead const*);
bool style_engine_begin_deferred_geometry_transaction_flush(DocumentHost const*, BegunRead const*);
bool style_engine_has_deferred_geometry_transaction(DocumentHost const*, BegunRead const*);
}

}

namespace Web::CSS {

enum class StyleRecordDependencyFlag : u8;

class CustomPropertyData;
class StyleComputer;
class StyleUpdateInputs;
class RustDeclarationBlock;
struct PresentationalHint;

// Owns one document's StyleEngine. The engine itself lives entirely on the Rust side: selector
// evaluation, cascade, computed values, and every index and identity they are keyed by. C++ keeps
// what only C++ can own -- DOM and CSSOM object identity, mutation semantics, document lifecycle,
// and the observation barriers -- and holds no second copy of the style state.
//
// Most input crosses in one flat batch per style flush. Neighbour-relation changes are published
// immediately because the DOM mutation path already has the old relations in hand.
class WEB_API StyleEngine {
    AK_MAKE_NONCOPYABLE(StyleEngine);
    AK_MAKE_NONMOVABLE(StyleEngine);

public:
    explicit StyleEngine(StyleComputer* = nullptr);
    ~StyleEngine();

    void visit_edges(GC::Cell::Visitor&);

    // The document's style node identities are minted here, without asking the engine, and the engine is told of each
    // mint ahead of anything recorded about its node. Identity 0 is never minted; it means "no node".
    StyleNodeID mint_style_node();
    void note_element_awaiting_preparation_for_style_computation(DOM::Element&);
    // Whether any element waits to have its initial features published, or to be prepared for style computation.
    [[nodiscard]] bool has_elements_awaiting_initial_style_work() const { return StyleEngineFFI::style_engine_has_elements_awaiting_initial_style_work(host()); }
    Vector<StyleNodeID> take_elements_awaiting_preparation_for_style_computation();

    // Which longhand properties one of an element's own declarations covers, their canonical
    // specified values and their authored aliases, and whether the inventory has complete
    // continuation semantics.
    void set_element_inline_style_properties(StyleNodeID node, Parser::ValueParserFFI::DeclarationBlock const*);
    void set_element_presentational_hint_properties(StyleNodeID node, StyleEngineFFI::FfiElementDeclarationKind, ReadonlySpan<PresentationalHint>);

    // Interns one selector-mentioned name and returns its process-global atom, retained by this
    // document.
    //
    // Utf16FlyString is already interned, so its one-word raw form is the identity: the document host answers a name
    // it interned before with one hash lookup on that word. No string is copied, and neither side pays an ASCII or
    // UTF-16 conversion for a fact a u32 comparison answers.
    StyleAtomID intern_atom(Utf16FlyString const&);
    // What a read of an element's style made before the next style update asks of the style engine.
    using RecordDemand = StyleEngineFFI::FfiRecordDemand;
    // Answers a record demand of an element: the record the engine derived from the document as it is now, or zero
    // where the read is C++'s.
    [[nodiscard]] StyleEngineFFI::FfiRecordDemandAnswer answer_record_demand(Layout::BegunRead const& read, StyleNodeID, RecordDemand);
    [[nodiscard]] bool has_starting_style_rules();
    [[nodiscard]] bool has_size_dependent_starting_style();

    // A name both a selector and the DOM produce as text, with no interned identity on either side:
    // a language subtag and a `:dir()` keyword. Matched ASCII case-insensitively.

    // Interns the name an attribute fact is published under. The document host works out the other names it answers to
    // once per name, as demand expansion revisits every live attribute.
    StyleAtomID intern_attribute_name(Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_uri)
    {
        auto namespace_identity = namespace_uri.has_value() && !namespace_uri->is_empty() ? namespace_uri->raw_identity() : 0;
        return StyleAtomID { StyleEngineFFI::document_host_intern_attribute_name(host(), local_name.raw_identity(), namespace_identity) };
    }

    // Interns an attribute value and hands the engine what it spells unless the host knows that no selector and no
    // attr() reads this name. The engine keeps the text only where something reads it.
    StyleAtomID intern_attribute_value(StyleAtomID name, Utf16String const& value)
    {
        return StyleAtomID { StyleEngineFFI::document_host_intern_attribute_value(host(), name.value(), Utf16FlyString { value }.raw_identity()) };
    }
    // Whether the document host knows that no selector and no attr() reads the attribute name `name`.
    bool attribute_is_known_unread(StyleAtomID name) const
    {
        return StyleEngineFFI::document_host_attribute_is_known_unread(host(), name.value());
    }

    // What an element arrives with that the host knows nothing reads is withheld from the engine: whether a link is a
    // local link where no selector tests `:local-link`, a control's validity where none tests that, and each attribute
    // no selector and no attr() reads. Each
    // withheld fact notes the element it was withheld from, so that once something may read it, it is published for
    // those elements alone.
    struct WithheldAttributeName {
        Utf16FlyString local_name;
        Optional<Utf16FlyString> namespace_uri;
    };
    // NB: An element's identity may have been retired, or taken by another element, by the time a fact withheld from
    //     it is published: what is published is read from whatever element holds the identity then.
    // What was withheld that something may read now, which is withheld no longer, with the elements it was withheld
    // from.
    struct WithheldFeaturesNowRead {
        StyleEngineFFI::FfiWithheldStatesNowRead states {};
        Vector<WithheldAttributeName> attributes;
    };
    WithheldFeaturesNowRead take_withheld_features_now_read(Layout::BegunRead const&);

    void record_local_feature_delta(StyleEngineFFI::FfiLocalFeatureDelta const&);
    // The value of one of an identified element's attributes changed: the engine stages it as a fact where
    // `is_published` says the element's initial features are, which they say what it is until. An attribute name
    // nothing reads is withheld instead.
    // NB: libweb_rust stages a change of an element's ID or classes itself, see Rust/src/dom/attributes.rs.
    void record_element_attribute_change(DOM::Element const&, bool is_published, Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_uri, Optional<Utf16String> const& value);
    // Requests a frame for the first input libweb_rust staged since the last barrier, unless an arrival does.
    void note_staged_first_input();
    // The hover moves to `target`, or off the document for none, as the events of a mouse move hover it, once the rest
    // of the recorded input is in place.
    void record_element_declaration_delta(StyleEngineFFI::FfiElementDeclarationDelta const&);
    enum StyleReaction : u8 {
        PublishedStyle = 1 << 0,
        RecomputeStyle = 1 << 1,
        ViewportMoved = 1 << 5,
    };
    // A style reaction of one element, for the engine to settle where it can. It names what moved,
    // not who computes the element's style again.
    void record_derived_element_style_input_change(StyleNodeID style_node, u8 reaction, u8 inherited_style_groups = 0);
    // The classes of the elements a view transition captured, each with the view transition name of its element at the
    // same index in `names`. The named view transition pseudo-elements of the document element are restyled.
    void set_view_transition_classes(StyleNodeID document_element, ReadonlySpan<StyleAtomID> names, ReadonlySpan<StyleAtomID> classes);
    // Records every element whose style a size query or container-relative unit decided against the container.
    void record_size_container_query_dependents(StyleNodeID container);
    // Records the dependents of every container a style computation asked about before it had a box.
    void evaluate_size_containers_needing_evaluation_after_layout(Layout::BegunRead const& read);
    // The style nodes whose style depends on the axes of the viewport moved_axes names, as DOM::StyleEnvironmentChange bits.
    [[nodiscard]] Vector<StyleNodeID> viewport_dependent_style_nodes(Layout::BegunRead const& read, u8 moved_axes);
    [[nodiscard]] bool has_recorded_input() const;
    void defer_element_validity_states(DOM::Element&);
    void record_deferred_validity_states();
    [[nodiscard]] bool has_pending_transaction(Layout::BegunRead const& read) const;
    [[nodiscard]] bool has_deferred_geometry_transaction(Layout::BegunRead const& read) const;
    // Whether a geometry read deferred a transaction that has_deferred_geometry_transaction() may still find, which the
    // host knows without reading the render state.
    [[nodiscard]] bool may_have_deferred_geometry_transaction() const;
    [[nodiscard]] bool pending_transaction_may_affect_layout_geometry(Layout::BegunRead const& read);
    void defer_pending_transaction_for_geometry_read(Layout::BegunRead const& read);
    [[nodiscard]] bool begin_deferred_geometry_transaction_flush(Layout::BegunRead const& read);
    [[nodiscard]] bool css_transitions_may_observe_style_changes() const { return StyleEngineFFI::style_engine_css_transitions_may_observe_style_changes(host()); }

    // Submits everything recorded since the last flush as one transaction and normalizes it.
    void flush();

    struct StyleUpdateTimings {
        u64 submission_microseconds { 0 };
        u64 bridge_microseconds { 0 };
    };

    // Takes pending inputs, and answers how long that took.
    StyleUpdateTimings run_style_update(Layout::BegunRead const& read, StyleNodeID root);
    // Lets the pending style update under root, taken against `inputs`, fly beside the event loop where `blocker` is
    // none, and answers whether it flies. The next style update drains it first, with drain_flown_style_update().
    [[nodiscard]] bool let_style_update_fly(StyleUpdateInputs const& inputs, StyleNodeID root, Layout::RustFFI::FfiFlightBlocker blocker);
    // Whether a style update flew whose reactions have not been drained yet, which its document knows.
    [[nodiscard]] bool has_flown_style_update() const;
    // Takes the style update that flew in, waiting for it to land, to drain its reactions against the inputs it
    // was sealed with. What was written beside it waits for end_flown_style_drain(): it is the next transaction's.
    StyleUpdateTimings drain_flown_style_update(Layout::BegunRead const& read);

    void end_flown_style_drain();
    // Queues what a drain that ended while the host's writes were set aside left to wait behind them.
    void did_queue_writes_set_aside();
    // Takes in the fonts passes resolved against a table older than the document's. Those of a transaction that flew wait
    // for the end of its drain, as what was written beside it does; a drain's own later passes publish the newer table
    // ahead of that.
    void take_in_fonts_resolved_against_older_tables();
    void discard_style_update_outputs();

    // Give the engine the document's @font-face table and cascade memo, when they moved since it was last given them.
    void publish_font_faces(DOM::Document const&);

    // The render state that owns the engine, which the document's layout node arena shares.
    [[nodiscard]] Layout::RenderDocument& render_document() { return *m_render_document; }
    [[nodiscard]] Layout::RenderDocument const& render_document() const { return *m_render_document; }

    // The host of the document's render state, which every entry into the document's style engine goes through.
    [[nodiscard]] Layout::RustFFI::DocumentHost* host() const { return m_render_document->host(); }

private:
    void submit_recorded_input();
    void publish_attribute_value_texts_if_requirements_moved(Layout::BegunRead const& read);

    void queue_changes_that_waited_for_flown_style_drain();

    NonnullRefPtr<Layout::RenderDocument> m_render_document;
    GC::Ptr<StyleComputer> m_style_computer;
};

}
