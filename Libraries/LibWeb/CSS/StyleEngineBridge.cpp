/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <AK/Time.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/StyleValueRustFFI.h>

namespace Web::CSS {

static_assert(StyleEngineFFI::FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND == to_underlying(first_element_reference_pseudo_element));
static_assert(StyleEngineFFI::LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND == to_underlying(last_element_reference_pseudo_element));
static_assert(!IsMoveConstructible<StyleEngine>);
// NB: The engine reads the nodes a GC::Ref<DOM::Node> names as the pointers they hold.
static_assert(sizeof(GC::Ref<DOM::Node>) == sizeof(DOM::Node*));
static_assert(!IsMoveAssignable<StyleEngine>);

StyleEngine::StyleEngine(StyleComputer* style_computer)
    : m_render_document(Layout::RenderDocument::create())
    , m_style_computer(style_computer)
{
}

StyleEngine::~StyleEngine() = default;

void StyleEngine::visit_edges(GC::Cell::Visitor& visitor)
{
    visitor.visit(m_style_computer);
}

void StyleEngineFFI::web_css_trim_style_scratch(DOM::Node const* document_node)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*document_node));
    // NB: A destroyed document has nothing left to trim.
    if (document.has_been_destroyed())
        return;
    auto* host = document.style_computer().style_engine().host();
    if (style_engine_scratch_trim_is_due(host))
        style_engine_trim_scratch(host, Layout::ForcedReadScope { document });
}

StyleNodeID StyleEngine::mint_style_node()
{
    return StyleNodeID { StyleEngineFFI::style_engine_mint_style_node(m_render_document->host()) };
}

void StyleEngine::note_element_awaiting_preparation_for_style_computation(DOM::Element& element)
{
    StyleEngineFFI::style_engine_note_element_awaiting_preparation(host(), element.style_node_id().value());
}

Vector<StyleNodeID> StyleEngine::take_elements_awaiting_preparation_for_style_computation()
{
    Vector<StyleNodeID> nodes;
    StyleEngineFFI::style_engine_take_elements_awaiting_preparation(host(), &nodes, [](void* context, u32 node) {
        static_cast<Vector<StyleNodeID>*>(context)->append(StyleNodeID { node });
    });
    return nodes;
}

void StyleEngine::set_element_inline_style_properties(StyleNodeID node, Parser::ValueParserFFI::DeclarationBlock const* declarations)
{
    StyleEngineFFI::style_engine_set_element_inline_style_properties(host(), node.value(), declarations);
}

void StyleEngine::set_element_presentational_hint_properties(StyleNodeID node, StyleEngineFFI::FfiElementDeclarationKind kind, ReadonlySpan<PresentationalHint> hints)
{
    Vector<Parser::ValueParserFFI::FfiDeclaredProperty> declarations;
    declarations.ensure_capacity(hints.size());
    for (auto const& hint : hints) {
        declarations.unchecked_append({
            .property_id = to_underlying(hint.property_id),
            .important = false,
            .value = hint.value.data(),
            .name = {},
        });
    }
    StyleEngineFFI::style_engine_set_element_presentational_hint_properties(host(), node.value(), kind, declarations.data(), declarations.size());
}

#define ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(name) \
    static_assert(to_underlying(StyleEngineFFI::FfiDemandedPseudoElement::name) == to_underlying(PseudoElement::name));
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(After)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(SearchText)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(SearchTextCurrent)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(SpellingError)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(ViewTransition)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(WebkitColorSwatchWrapper)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(WebkitSearchCancelButton)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(ColorSwatch)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(DetailsContent)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(SliderTrack)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(ViewTransitionGroup)
ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND(ViewTransitionOld)
#undef ASSERT_DEMANDED_PSEUDO_ELEMENT_KIND

StyleEngineFFI::FfiRecordDemandAnswer StyleEngine::answer_record_demand(Layout::BegunRead const& read, StyleNodeID node, RecordDemand demand)
{
    return StyleEngineFFI::style_engine_answer_record_demand(m_render_document->host(), &read, node.value(), to_underlying(demand));
}

bool StyleEngine::has_starting_style_rules()
{
    return StyleEngineFFI::style_engine_document_has_starting_style_rules(&m_style_computer->document());
}

bool StyleEngine::has_size_dependent_starting_style()
{
    return StyleEngineFFI::style_engine_document_has_size_dependent_starting_style(&m_style_computer->document());
}

StyleAtomID StyleEngine::intern_atom(Utf16FlyString const& name)
{
    return StyleAtomID { StyleEngineFFI::document_host_intern_atom(host(), name.raw_identity()) };
}

StyleEngine::WithheldFeaturesNowRead StyleEngine::take_withheld_features_now_read(Layout::BegunRead const& read)
{
    WithheldFeaturesNowRead now_read;
    now_read.states = StyleEngineFFI::document_host_take_withheld_states_now_read(host(), &read);
    StyleEngineFFI::document_host_take_withheld_attribute_names_now_read(host(), &read, &now_read.attributes, [](void* context, size_t local_name, size_t namespace_uri) {
        static_cast<Vector<WithheldAttributeName>*>(context)->append({
            .local_name = Utf16FlyString::from_raw(local_name),
            .namespace_uri = namespace_uri ? Optional<Utf16FlyString> { Utf16FlyString::from_raw(namespace_uri) } : OptionalNone {},
        });
    });
    return now_read;
}

void StyleEngine::publish_attribute_value_texts_if_requirements_moved(Layout::BegunRead const& read)
{
    StyleEngineFFI::document_host_refresh_attribute_value_text_requirements(host(), &read);
}

// Recording input gives the next rendering update style work to do, but touches no layout tree
// and no paintable, so nothing else asks the page for a frame. On a quiet document a change made
// from a timer would otherwise sit unflushed indefinitely, and a transition it should start would
// not run until something unrelated woke the rendering loop. Only the first input needs the poke:
// the frame it schedules flushes everything recorded before it runs.
static void request_frame_for_first_recorded_input(StyleEngine const& style_engine, GC::Ptr<StyleComputer> style_computer)
{
    if (style_engine.has_recorded_input() || !style_computer)
        return;
    set_rendering_pending(style_computer->document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
    style_computer->document().page().client().request_frame();
}

// The same, after the fact, for an entry that answers whether it staged the host's first input since its last barrier.
static void request_frame_for_staged_first_input(StyleEngine const& style_engine, GC::Ptr<StyleComputer> style_computer, bool staged_first_input)
{
    if (!staged_first_input || StyleEngineFFI::style_engine_has_pending_arrivals(style_engine.host()) || !style_computer)
        return;
    set_rendering_pending(style_computer->document(), RenderingPendingReason::NeedsRenderingUpdate, 1);
    style_computer->document().page().client().request_frame();
}

static void flush_deferred_geometry_transaction_before_non_replayable_input(StyleEngine const& style_engine, GC::Ptr<StyleComputer> style_computer)
{
    // The flush asks the engine whether the transaction a geometry read deferred is still deferred, only where one may
    // be.
    if (style_computer && style_engine.may_have_deferred_geometry_transaction())
        style_computer->document().flush_deferred_style_change_event();
}

void StyleEngineFFI::web_css_request_frame_for_first_recorded_input(DOM::Node const* document_node, bool flush_deferred_geometry_transaction)
{
    auto& document = const_cast<DOM::Document&>(as<DOM::Document>(*document_node));
    auto* style_computer = document.style_computer_if_created();
    if (!style_computer)
        return;
    auto const& style_engine = style_computer->style_engine();
    if (flush_deferred_geometry_transaction)
        flush_deferred_geometry_transaction_before_non_replayable_input(style_engine, style_computer);
    request_frame_for_first_recorded_input(style_engine, style_computer);
}

// https://drafts.csswg.org/selectors-4/#useraction-pseudos
static bool element_matches_hover(DOM::Element const& element)
{
    auto* hovered_node = element.document().hovered_node();
    if (!hovered_node)
        return false;
    // NB: Match the top layer boundary used by the style engine's hover chain.
    bool is_hovered = false;
    for (auto const* node = hovered_node; node; node = node->flat_tree_parent()) {
        if (!node->is_connected())
            return false;
        if (node == &element)
            is_hovered = true;
        if (node->is_document())
            return is_hovered;
        if (auto const* ancestor = as_if<DOM::Element>(*node); ancestor && ancestor->rendered_in_top_layer())
            return is_hovered;
    }
    return false;
}

// NB: libweb_rust answers the other states, see Rust/src/css/element_states.rs.
bool StyleEngineFFI::web_css_element_matches_state_fact(DOM::Node const* node, u8 fact)
{
    auto const& element = as<DOM::Element>(*node);
    switch (static_cast<FfiStateFact>(fact)) {
    case FfiStateFact::Hover:
        return element_matches_hover(element);
    case FfiStateFact::LocalLink:
        return element.matches_local_link_pseudo_class();
    case FfiStateFact::Target:
        return element.is_target();
    case FfiStateFact::PictureInPicture:
        return element.is_picture_in_picture_element();
    default:
        break;
    }
    auto const* media = as_if<HTML::HTMLMediaElement>(element);
    if (!media)
        return false;
    switch (static_cast<FfiStateFact>(fact)) {
    case FfiStateFact::Buffering:
        return HTML::is_media_blocked(*media);
    case FfiStateFact::Muted:
        return HTML::is_media_muted(*media);
    case FfiStateFact::Paused:
        return HTML::is_media_paused(*media);
    // :playing tracks the paused attribute alone: it flips synchronously on play() and load(), and does not require a
    // playable media resource.
    case FfiStateFact::Playing:
        return !HTML::is_media_paused(*media);
    case FfiStateFact::Seeking:
        return HTML::is_media_seeking(*media);
    case FfiStateFact::Stalled:
        return HTML::is_media_stalled(*media);
    default:
        VERIFY_NOT_REACHED();
    }
}

void StyleEngine::record_local_feature_delta(StyleEngineFFI::FfiLocalFeatureDelta const& delta)
{
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_stage_local_feature_delta(host(), &delta);
}

void StyleEngine::record_element_attribute_change(DOM::Element const& element, bool is_published, Utf16FlyString const& local_name, Optional<Utf16FlyString> const& namespace_uri, Optional<Utf16String> const& value)
{
    auto namespace_identity = namespace_uri.has_value() && !namespace_uri->is_empty() ? namespace_uri->raw_identity() : 0;
    auto staged_first_input = StyleEngineFFI::style_engine_stage_element_attribute_change(host(), element.style_node_id().value(), is_published, local_name.raw_identity(), namespace_identity, value.has_value() ? &*value : nullptr);
    request_frame_for_staged_first_input(*this, m_style_computer, staged_first_input);
}

void StyleEngine::note_staged_first_input()
{
    request_frame_for_staged_first_input(*this, m_style_computer, true);
}

void StyleEngine::record_element_declaration_delta(StyleEngineFFI::FfiElementDeclarationDelta const& delta)
{
    flush_deferred_geometry_transaction_before_non_replayable_input(*this, m_style_computer);
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_stage_element_declaration_delta(host(), &delta);
}

void StyleEngine::record_derived_element_style_input_change(StyleNodeID style_node, u8 reaction, u8 inherited_style_groups)
{
    if (style_node != 0 && reaction != 0) {
        flush_deferred_geometry_transaction_before_non_replayable_input(*this, m_style_computer);
        request_frame_for_first_recorded_input(*this, m_style_computer);
        StyleEngineFFI::style_engine_record_derived_element_style_input(host(), style_node, reaction, inherited_style_groups);
    }
}

void StyleEngine::set_view_transition_classes(StyleNodeID document_element, ReadonlySpan<StyleAtomID> names, ReadonlySpan<StyleAtomID> classes)
{
    VERIFY(names.size() == classes.size());
    flush_deferred_geometry_transaction_before_non_replayable_input(*this, m_style_computer);
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_set_view_transition_classes(host(), document_element, names, classes);
}

void StyleEngine::record_size_container_query_dependents(StyleNodeID container)
{
    if (container == 0)
        return;
    flush_deferred_geometry_transaction_before_non_replayable_input(*this, m_style_computer);
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_record_size_container_query_dependents(host(), container);
}

void StyleEngine::evaluate_size_containers_needing_evaluation_after_layout(Layout::BegunRead const& read)
{
    if (!StyleEngineFFI::style_engine_has_size_containers_needing_evaluation_after_layout(host(), &read))
        return;
    flush_deferred_geometry_transaction_before_non_replayable_input(*this, m_style_computer);
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_evaluate_size_containers_needing_evaluation_after_layout(host());
}

Vector<StyleNodeID> StyleEngine::viewport_dependent_style_nodes(Layout::BegunRead const& read, u8 moved_axes)
{
    Vector<StyleNodeID> nodes;
    StyleEngineFFI::style_engine_viewport_dependent_nodes(m_render_document->host(), &read, moved_axes, &nodes, [](void* context, u32 node) {
        static_cast<Vector<StyleNodeID>*>(context)->append(StyleNodeID { node });
    });
    return nodes;
}

bool StyleEngine::has_recorded_input() const
{
    return StyleEngineFFI::style_engine_has_recorded_input(host());
}

void StyleEngine::defer_element_validity_states(DOM::Element& element)
{
    request_frame_for_first_recorded_input(*this, m_style_computer);
    StyleEngineFFI::style_engine_defer_element_validity_states(host(), element.style_node_id().value());
}

void StyleEngine::record_deferred_validity_states()
{
    StyleEngineFFI::style_engine_record_deferred_validity_states(&m_style_computer->document());
}

void StyleEngine::submit_recorded_input()
{
    if (m_style_computer) {
        DOM::RustFFI::rust_dom_document_assign_slottables_if_needed(&m_style_computer->document());
        record_deferred_validity_states();
    }
    Layout::ForcedReadScope read { render_document() };
    if (m_style_computer) {
        StyleEngineFFI::style_engine_take_in_and_publish_pending_style_arrivals(host(), &m_style_computer->document(), StyleEngineFFI::HiddenChildArrivals::MayWait, read);
        StyleEngineFFI::style_engine_publish_pending_element_features(host(), &m_style_computer->document(), read);
        publish_withheld_element_features(*this, *m_style_computer, read);
    }
    StyleEngineFFI::style_engine_submit_staged_input(host());

    // Selector demand can arrive while the program change and element facts are still staged.
    // Refresh after applying the fact batch, then backfill values before matching observes it.
    publish_attribute_value_texts_if_requirements_moved(read);
}

void StyleEngine::flush()
{
    submit_recorded_input();
    StyleEngineFFI::style_engine_flush(m_render_document->host());
}

void StyleEngine::discard_style_update_outputs()
{
    // The end of the transaction releases the identities no reader can name any more, which are minted again first.
    StyleEngineFFI::style_engine_end_style_update(m_render_document->host());
}

void StyleEngineFFI::web_css_lend_api_base_url(DOM::Node const* document, void* context, void (*call)(void*, ReadonlySpan<u8>))
{
    auto serialized_api_base_url = HTML::relevant_settings_object(*document).api_base_url().serialize();
    call(context, serialized_api_base_url.bytes());
}

void StyleEngineFFI::web_css_fill_document_computation_inputs(DOM::Node const* document_node, FfiDocumentStyleComputationInputs* inputs)
{
    auto const& document = as<DOM::Document>(*document_node);
    auto document_base_url = document.serialized_base_url();
    inputs->initial_font_size_raw = InitialValues::font_size().raw_value();
    inputs->default_font_size_raw = StyleComputer::default_user_font_size().raw_value();
    inputs->device_pixels_per_css_pixel = document.page().client().device_pixels_per_css_pixel();
    inputs->font_environment_generation = web_css_font_computer_environment_generation(document.font_computer());
    inputs->preferred_color_scheme = static_cast<u8>(to_underlying(document.page().preferred_color_scheme()));
    inputs->custom_property_registry = reinterpret_cast<FfiHostHandle>(document.rust_custom_property_registry());
    inputs->custom_property_registration_generation = document.custom_property_registration_generation();
    inputs->document_base_url = reinterpret_cast<FfiHostHandle>(document_base_url.bytes().data());
    inputs->document_base_url_length = document_base_url.bytes().size();
    if (auto supported = document.supported_color_schemes(); supported.has_value()) {
        inputs->has_document_supported_schemes = true;
        for (auto const& scheme : *supported) {
            auto preferred_scheme = preferred_color_scheme_from_string(scheme);
            if (preferred_scheme == PreferredColorScheme::Auto)
                continue;
            auto code = static_cast<u8>(to_underlying(preferred_scheme));
            auto supported_codes = Span<u8> { inputs->document_supported_scheme_codes };
            if (supported_codes.trim(inputs->document_supported_scheme_count).contains_slow(code))
                continue;
            VERIFY(inputs->document_supported_scheme_count < supported_codes.size());
            supported_codes[inputs->document_supported_scheme_count++] = code;
        }
    }
}

static StyleEngine::StyleUpdateTimings style_update_timings(MonotonicTime submission_started_at, MonotonicTime bridge_started_at)
{
    return {
        .submission_microseconds = static_cast<u64>((bridge_started_at - submission_started_at).to_microseconds()),
        .bridge_microseconds = static_cast<u64>((MonotonicTime::now() - bridge_started_at).to_microseconds()),
    };
}

StyleEngine::StyleUpdateTimings StyleEngine::run_style_update(Layout::BegunRead const& read, StyleNodeID root)
{
    auto submission_started_at = MonotonicTime::now();
    submit_recorded_input();
    auto* computation_inputs = m_style_computer ? StyleEngineFFI::style_engine_gather_computation_inputs(&m_style_computer->document()) : nullptr;
    auto bridge_started_at = MonotonicTime::now();
    if (m_style_computer)
        publish_font_faces(m_style_computer->document());
    StyleEngineFFI::style_engine_run_style_update(m_render_document->host(), &read, root.value(), computation_inputs);
    if (m_style_computer)
        StyleEngineFFI::style_engine_note_style_update_for_scratch_trim(&m_style_computer->document());
    return style_update_timings(submission_started_at, bridge_started_at);
}

StyleEngine::StyleUpdateTimings StyleEngine::drain_flown_style_update(Layout::BegunRead const& read)
{
    auto submission_started_at = MonotonicTime::now();
    // What was recorded beside the transaction is queued behind its drain, as the next transaction's input.
    submit_recorded_input();
    auto bridge_started_at = MonotonicTime::now();
    StyleEngineFFI::style_engine_drain_flown_style_update(m_render_document->host(), &read);
    if (m_style_computer)
        StyleEngineFFI::style_engine_note_style_update_for_scratch_trim(&m_style_computer->document());
    // The transaction's reactions were read inside the style record view epoch its seal opened.
    if (m_style_computer)
        m_style_computer->end_style_record_view_epoch();
    return style_update_timings(submission_started_at, bridge_started_at);
}

void StyleEngine::end_flown_style_drain()
{
    // NB: Where the host set its writes aside, those made beside the transaction are queued only once it queues them again.
    if (StyleEngineFFI::style_engine_end_flown_style_drain(m_render_document->host()))
        queue_changes_that_waited_for_flown_style_drain();
}

void StyleEngine::did_queue_writes_set_aside()
{
    if (StyleEngineFFI::style_engine_take_changes_wait_for_writes_set_aside(host()))
        queue_changes_that_waited_for_flown_style_drain();
}

void StyleEngine::queue_changes_that_waited_for_flown_style_drain()
{
    // Behind the writes made beside the transaction, the children it counted whose siblings changed beside it are
    // counted again.
    DOM::RustFFI::rust_dom_document_restyle_children_changed_beside_flown_transaction(&m_style_computer->document());
    // So are the elements whose styles use a font that resolves differently since the transaction flew.
    web_css_font_computer_did_end_flown_style_drain(m_style_computer->document().font_computer());
}

void StyleEngine::take_in_fonts_resolved_against_older_tables()
{
    if (m_style_computer)
        web_css_font_computer_take_in_resolutions_against_older_tables(m_style_computer->document().font_computer());
}

bool StyleEngine::has_flown_style_update() const
{
    return m_style_computer && m_style_computer->document().has_flown_style_update();
}

bool StyleEngine::let_style_update_fly(StyleUpdateInputs const&, StyleNodeID root, Layout::RustFFI::FfiFlightBlocker blocker)
{
    if (!m_style_computer)
        return false;
    submit_recorded_input();
    auto* computation_inputs = StyleEngineFFI::style_engine_gather_computation_inputs(&m_style_computer->document());
    publish_font_faces(m_style_computer->document());
    // The reactions are read inside the style record view epoch the transaction is taken in, which stays open until
    // run_style_update() takes them.
    m_style_computer->begin_style_record_view_epoch();
    if (StyleEngineFFI::style_engine_let_style_update_fly(m_render_document->host(), root.value(), computation_inputs, blocker))
        return true;
    m_style_computer->end_style_record_view_epoch();
    return false;
}

bool StyleEngine::has_pending_transaction(Layout::BegunRead const& read) const
{
    return has_recorded_input() || has_flown_style_update() || StyleEngineFFI::style_engine_has_pending_transaction(m_render_document->host(), &read);
}

bool StyleEngine::pending_transaction_may_affect_layout_geometry(Layout::BegunRead const& read)
{
    submit_recorded_input();
    return StyleEngineFFI::style_engine_pending_transaction_may_affect_layout_geometry(m_render_document->host(), &read);
}

bool StyleEngine::has_deferred_geometry_transaction(Layout::BegunRead const& read) const
{
    // Only a geometry read defers a transaction, so until one has, every input recorded meanwhile is spared the
    // question.
    if (!may_have_deferred_geometry_transaction())
        return false;
    auto has_deferred_transaction = StyleEngineFFI::style_engine_has_deferred_geometry_transaction(m_render_document->host(), &read);
    m_style_computer->document().set_may_have_deferred_style_change_event(has_deferred_transaction);
    return has_deferred_transaction;
}

bool StyleEngine::may_have_deferred_geometry_transaction() const
{
    return m_style_computer && m_style_computer->document().may_have_deferred_style_change_event();
}

void StyleEngine::defer_pending_transaction_for_geometry_read(Layout::BegunRead const& read)
{
    submit_recorded_input();
    if (m_style_computer)
        m_style_computer->document().set_may_have_deferred_style_change_event(true);
    StyleEngineFFI::style_engine_defer_pending_transaction_for_geometry_read(m_render_document->host(), &read);
}

bool StyleEngine::begin_deferred_geometry_transaction_flush(Layout::BegunRead const& read)
{
    submit_recorded_input();
    return StyleEngineFFI::style_engine_begin_deferred_geometry_transaction_flush(m_render_document->host(), &read);
}

static_assert(to_underlying(PseudoElement::KnownPseudoElementCount) <= 64);

// The engine resolves fonts against the @font-face table and cascade memo it was given, at the generation of the
// computation inputs it was given with them. It names the @font-feature-values of the nearest of the shadow tree scopes
// declaring some around an element, which the table carries.
void StyleEngine::publish_font_faces(DOM::Document const& document)
{
    web_css_font_computer_publish(document.font_computer());
}

}
