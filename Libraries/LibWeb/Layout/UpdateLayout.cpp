/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibWeb/Animations/RustFFI.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineBridge.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintFacts.h>

namespace Web::DOM {

// Whether the container of a navigable, which another process may host, is an embed or object element.
static bool is_shown_by_embed_or_object(HTML::LocalNavigable const& navigable)
{
    if (auto container = navigable.container())
        return is<HTML::HTMLObjectElement>(*container) || is<HTML::HTMLEmbedElement>(*container);
    if (!navigable.is_local_root() || !navigable.parent())
        return false;
    auto const& local_name = navigable.container_state().element.local_name;
    return local_name == HTML::TagNames::embed || local_name == HTML::TagNames::object;
}

// The document-side steps of the layout update, which the Rust loop drives through this table.
Layout::RustFFI::FfiLayoutUpdateHostCallbacks Document::layout_update_host_callbacks()
{
    return {
        .context = this,
        .update_style = [](void* context, Layout::BegunRead const*) { static_cast<Document*>(context)->update_style(); },
        .process_pending_list_item_renumbers = [](void* context, Layout::BegunRead const* read) { RustFFI::rust_dom_document_process_pending_list_item_renumbers(static_cast<Document*>(context), read); },
        .process_pending_top_layer_layout_changes = [](void* context, Layout::BegunRead const*) { RustFFI::rust_dom_document_process_pending_top_layer_changes(static_cast<Document*>(context)); },
        .document_facts = [](void* context, Layout::BegunRead const*) -> Layout::RustFFI::FfiLayoutUpdateDocumentFacts {
            auto& document = *static_cast<Document*>(context);
            auto navigable = document.navigable();
            bool document_is_active = navigable && navigable->active_document().ptr() == &document;
            auto viewport_rect = document_is_active ? navigable->viewport_rect() : CSSPixelRect {};
            return {
                .document_is_active = document_is_active,
                .document_needs_layout_tree_build = document.layout_node_arena_if_created() && Layout::RustFFI::render_state_layout_tree_update_marks_need_build(document.layout_node_arena_if_created()->host()),
                .top_layer_work_pending = RustFFI::rust_dom_document_has_pending_top_layer_changes(&document),
                .should_collect_devtools_layout_data = document.page().client().has_active_devtools_client(),
                .document_in_quirks_mode = document.in_quirks_mode(),
                .document_in_limited_quirks_mode = document.in_limited_quirks_mode(),
                .document_svg_fills_viewport = document.is_decoded_svg() || (document_is_active && is_shown_by_embed_or_object(*navigable)),
                .suppresses_viewport_scrolling = document_is_active && navigable->container_suppresses_viewport_scrolling(),
                .force_dark_enabled = document_is_active && navigable->force_dark_enabled(),
                .viewport_inline_size_raw = viewport_rect.width().raw_value(),
                .viewport_block_size_raw = viewport_rect.height().raw_value(),
                // NB: The popup of an extension is as big as its content, which its layout measures.
                .measures_content_inline_size = document_is_active && navigable->is_top_level_traversable() && document.page().is_extension_popup(),
                .document_style_node = document.style_node_id().value(),
                .has_stale_list_item_counters = RustFFI::rust_dom_document_has_stale_list_item_counters(&document),
            }; },
        .needs_style_update_after_layout = [](void* context, Layout::BegunRead const* read) -> bool { return static_cast<Document*>(context)->needs_style_update_after_layout(*read); },
        .prepare_layout_tree_build = [](void* context, Layout::BegunRead const* read, bool may_create_viewport) -> u64 {
            auto& document = *static_cast<Document*>(context);
            // The viewport's style is the document's, which the style computer makes rather than publishes, so a build
            // that may build the viewport is handed it before it starts.
            CSS::StyleRecordID document_style_record;
            if (may_create_viewport)
                document_style_record = document.style_computer().intern_document_style(*read);
            // The viewport's row holds what the navigable has scrolled the viewport to, which the navigable publishes as
            // it scrolls. A new document has not heard from it yet.
            if (auto navigable = document.navigable())
                Layout::RustFFI::render_state_set_viewport_scroll_offset(document.layout_node_arena().host(), navigable->viewport_scroll_offset());
            return document_style_record.value(); },
        .finish_layout_tree_build = [](void* context, bool replaced_tree) {
            auto& document = *static_cast<Document*>(context);
            if (auto navigable = document.navigable())
                navigable->invalidate_cached_background_darkness();
            Animations::RustFFI::animations_document_note_layout_tree_build(&document);
            if (replaced_tree)
                document.m_has_paint_state = true; },
        .reconcile_stale_list_item_counters_after_tree_build = [](void* context, Layout::RustFFI::FfiNodeIdentity const* rebuilt_roots, size_t count) -> bool { return RustFFI::rust_dom_document_reconcile_stale_list_item_counters_after_tree_build(static_cast<Document*>(context), rebuilt_roots, count); },
        .after_layout_commit = [](void* context, Layout::BegunRead const* read, bool layout_tree_changed) { static_cast<Document*>(context)->after_layout_commit(*read, layout_tree_changed ? LayoutTreeChanged::Yes : LayoutTreeChanged::No); },
        .evaluate_pending_container_queries = [](void* context, Layout::BegunRead const* read) { static_cast<Document*>(context)->style_computer().style_engine().evaluate_size_containers_needing_evaluation_after_layout(*read); },
        .record_stabilization_bound_failure = [](void* context, Layout::BegunRead const* read) -> Layout::RustFFI::FfiStabilizationBoundFailureHostFacts {
            auto& document = *static_cast<Document*>(context);
            auto navigable = document.navigable();
            return {
                .document_is_top_level = navigable && navigable->is_top_level_traversable(),
                .needs_animated_style_update = document.needs_animated_style_update(),
                .has_pending_style_update = document.style_computer().style_engine().has_pending_transaction(*read),
                .has_flown_style_update = document.has_flown_style_update(),
                .list_items_await_renumbering = RustFFI::rust_dom_document_has_pending_list_item_renumbers(&document),
                .top_layer_membership_changes_pending = RustFFI::rust_dom_document_has_pending_top_layer_changes(&document),
                .document_needs_layout_tree_update = document.needs_layout_tree_update(),
            }; },
        .owes_image_resources = [](void* context, Layout::BegunRead const* read, Compositing::RustFFI::NodeSlotId slot, u32 generator) -> bool {
            auto& document = *static_cast<Document*>(context);
            if (generator)
                return document.style_computer().element_for_style_node(CSS::StyleNodeID { generator }) != nullptr;
            auto* layout_node = static_cast<Layout::Node*>(Layout::RustFFI::render_state_node_shell_if_live(document.layout_node_arena().host(), read, slot));
            VERIFY(layout_node);
            return layout_node->is_anonymous() || layout_node->dom_node(); },
        .attach_generated_image = [](void* context, Compositing::RustFFI::NodeSlotId slot, void const* image) {
            auto& document = *static_cast<Document*>(context);
            if (Layout::RustFFI::layout_attach_generated_image(document.layout_node_arena().host(), slot, &document, &document.css_image_resources(), image, document.page().client().device_pixels_per_css_pixel_for_style()))
                document.m_owed_image_provider_arrived_with_image = true; },
        .attach_style_resources = [](void* context, Layout::BegunRead const* read, Compositing::RustFFI::NodeSlotId slot, Layout::RustFFI::FfiStyleImageFacts images) {
            auto& document = *static_cast<Document*>(context);
            auto& layout_node = as<Layout::NodeWithStyle>(*static_cast<Layout::Node*>(Layout::RustFFI::render_state_node_shell_if_live(document.layout_node_arena().host(), read, slot)));
            layout_node.attach_style_resources(CSS::StyleRecordID { images.style_record }, images.holds_image_values ? Painting::StyleHoldsImageValues::Yes : Painting::StyleHoldsImageValues::No, layout_node.dom_node()); },
        .attach_style_images = [](void* context, Compositing::RustFFI::NodeSlotId slot, CSS::ComputedValuesFFI::StyleRecordGroups const* style, DOM::Node const* element) {
            auto& document = *static_cast<Document*>(context);
            Layout::RustFFI::layout_attach_style_images(document.layout_node_arena().host(), slot, style, &document, &document.css_image_resources(), document.page().client().device_pixels_per_css_pixel_for_style(), element); },
    };
}

Layout::RustFFI::FfiLayoutUpdateInputs Document::first_layout_round_inputs() const
{
    return {
        .reason_is_inspect_devtools_layout_data = false,
        .is_template_contents_document = created_for_appropriate_template_contents(),
    };
}

// The style a rendering update's layout lays out is brought up to date first, as the layout update would: the round then
// reads it as it is, and what is written beside the round is the next layout update's. The round takes in the list items
// that wait to be renumbered and the top layer changes first, as the layout update's first round does.
bool Document::let_layout_fly(Layout::RustFFI::FfiFlightBlocker blocker)
{
    if (blocker != Layout::RustFFI::FfiFlightBlocker::None)
        return false;
    // The round views the style records the style update leaves it as a layout update does, inside an epoch that spans
    // both and ends behind the round.
    style_computer().begin_style_record_view_epoch();
    ScopeGuard end_style_record_view_epoch = [&] {
        style_computer().end_style_record_view_epoch();
    };
    update_style();
    return let_first_layout_round_fly() == FirstLayoutRound::Flies;
}

// What script writes beside a style update comes after the whole rendering update, so the update's layout goes on from the
// style as it flew: the writes wait, those of style held as they were beside the update, and the others set aside.
Document::LayoutOfFlownStyle Document::let_layout_of_flown_style_fly()
{
    auto& event_loop = HTML::main_thread_event_loop();
    auto navigable = this->navigable();
    if (!has_flown_style_update() || !m_layout_node_arena || !navigable || navigable->active_document().ptr() != this
        || event_loop.style_flight_blocker(*this) != Layout::RustFFI::FfiFlightBlocker::None)
        return LayoutOfFlownStyle::TakesInWritesBeside;
    auto* host = m_layout_node_arena->host();
    // NB: A read that waited for the style update but left it undrained had what was written before it applied, all but the
    //     style held for the drain.
    if (Layout::RustFFI::document_host_applied_writes_beside_flown_style(host))
        return LayoutOfFlownStyle::TakesInWritesBeside;
    // NB: The layout takes these in from the document rather than from its writes.
    auto has_changes_taken_in_from_document = [&] {
        return RustFFI::rust_dom_document_has_pending_top_layer_changes(this)
            || RustFFI::rust_dom_document_has_pending_list_item_renumbers(this)
            || RustFFI::rust_dom_document_has_stale_list_item_counters(this);
    };
    if (has_changes_taken_in_from_document())
        return LayoutOfFlownStyle::TakesInWritesBeside;

    style_computer().begin_style_record_view_epoch();
    ScopeGuard end_style_record_view_epoch = [&] {
        style_computer().end_style_record_view_epoch();
    };
    auto const svg_paint_resource_changes_beside_style = m_svg_paint_resource_changes - m_svg_paint_resource_changes_when_style_flew;
    // NB: The layout is not up to date until the round that flies here has landed, and the drain asks whether it is.
    WritesSetAside writes_set_aside { *this };
    {
        Layout::ForcedReadScope read { *this };
        drain_flown_style_update(read);
        // NB: What the drain published waits behind what script published beside the update, so they can not be told
        //     apart.
        if (Layout::RustFFI::document_host_holds_publication_of_style_drain(host))
            return LayoutOfFlownStyle::TakesInWritesBeside;
        if (has_changes_taken_in_from_document())
            return LayoutOfFlownStyle::TakesInWritesBeside;
    }
    auto record_last_remembered_sizes = [&] {
        Layout::RustFFI::render_state_record_last_remembered_sizes(host, false);
    };
    if (let_first_layout_round_fly() == FirstLayoutRound::Flies) {
        // NB: The changes script made to the paint resources beside the style update are not the layout's.
        m_svg_paint_resource_changes_when_layout_flew = m_svg_paint_resource_changes - svg_paint_resource_changes_beside_style;
        record_last_remembered_sizes();
        return LayoutOfFlownStyle::Flies;
    }
    if (event_loop.style_flight_blocker(*this) != Layout::RustFFI::FfiFlightBlocker::None || !layout_is_up_to_date())
        return LayoutOfFlownStyle::TakesInWritesBeside;
    m_flown_layout_may_go_on = false;
    // NB: Style alone may have made the focused area not focusable, as where it hides it in place.
    m_focus_fixup_rule_may_apply_after_flown_layout = DOM::RustFFI::rust_html_focus_fixup_rule_may_apply_after_layout(focused_area().ptr());
    m_svg_paint_resource_changes_when_layout_flew = m_svg_paint_resource_changes - svg_paint_resource_changes_beside_style;
    record_last_remembered_sizes();
    return LayoutOfFlownStyle::UpToDate;
}

Document::FirstLayoutRound Document::let_first_layout_round_fly()
{
    auto navigable = this->navigable();
    if (!navigable || navigable->active_document().ptr() != this || !m_layout_node_arena)
        return FirstLayoutRound::DoesNotFly;
    // The style update may have given the document what keeps its layout in step, such as the first animation that
    // names its timeline.
    auto blocker = HTML::main_thread_event_loop().style_flight_blocker(*this);
    if (blocker != Layout::RustFFI::FfiFlightBlocker::None)
        return FirstLayoutRound::DoesNotFly;
    Layout::ForcedReadScope read { *this };
    update_highlight_states_if_needed(read);
    bool focus_fixup_rule_may_apply = DOM::RustFFI::rust_html_focus_fixup_rule_may_apply_after_layout(focused_area().ptr());
    auto inputs = first_layout_round_inputs();
    auto flight = Layout::RustFFI::render_state_let_first_layout_round_fly(m_layout_node_arena->host(), read, &inputs, blocker);
    if (flight == Layout::RustFFI::FfiFirstLayoutRoundFlight::DoesNotFly)
        return FirstLayoutRound::DoesNotFly;
    // NB: Intersections are observed in the layout that flies, so no read has it skipped.
    if (has_intersection_observation_targets())
        Layout::RustFFI::document_host_keep_unbegun_round(m_layout_node_arena->host());
    m_focus_fixup_rule_may_apply_after_flown_layout = focus_fixup_rule_may_apply;
    m_flown_layout_may_go_on = flight == Layout::RustFFI::FfiFirstLayoutRoundFlight::FliesAndMayNotBeTheLast;
    m_svg_paint_resource_changes_when_layout_flew = m_svg_paint_resource_changes;
    return FirstLayoutRound::Flies;
}

Document::FlownLayout Document::take_flown_layout_in(StyleLeftNothingToLayOut style_left_nothing_to_lay_out)
{
    auto navigable = this->navigable();
    if (!navigable || navigable->active_document().ptr() != this || !m_layout_node_arena)
        return FlownLayout::GoesOn;
    Layout::ForcedReadScope read { *this };
    auto* host = m_layout_node_arena->host();
    style_computer().begin_style_record_view_epoch();
    // NB: A frame that is waited for skips the layout it has not begun, as what waits lays out again. The rendering update
    //     goes on from that layout, so it runs first.
    Layout::RustFFI::document_host_take_whole_frame_in(host, read);
    bool laid_out = style_left_nothing_to_lay_out == StyleLeftNothingToLayOut::Yes
        ? !has_size_containers_needing_evaluation_after_layout(read)
        : Layout::RustFFI::render_state_take_flown_layout_in(host, read);
    style_computer().end_style_record_view_epoch();
    hand_svg_root_natural_size_to_container(read);
    page().client().flush_pending_dom_mutations();
    // As after a layout update's pass, a face the round reached is requested now. A box the round built that was handed
    // an image already there, or a face that was requested, lays out again, as the layout update does: the round did not
    // lay the document out.
    if (CSS::web_css_request_wanted_pending_faces())
        m_requested_wanted_font_faces = true;
    if (!laid_out || m_owed_image_provider_arrived_with_image)
        return FlownLayout::GoesOn;
    // As after a layout update, the scroll offsets follow the layout before intersections are observed in it.
    navigable->clamp_viewport_scroll_offset();
    if (m_needs_scroll_container_resnap) {
        navigable->re_snap_scroll_containers_after_layout_change(read);
        page().client().flush_pending_dom_mutations();
    }
    return m_requested_wanted_font_faces ? FlownLayout::RequestedFontFaces : FlownLayout::LaidOut;
}

bool Document::layout_may_move_scroll_offsets() const
{
    auto navigable = this->navigable();
    if (!navigable || !m_layout_node_arena)
        return false;
    return m_may_have_scroll_snap_areas || !navigable->viewport_scroll_offset().is_zero()
        || Layout::RustFFI::document_host_may_have_scrolled_boxes(m_layout_node_arena->host());
}

bool Document::wrote_style_beside_flown_style_update() const
{
    return Layout::RustFFI::document_host_wrote_style(style_computer().style_engine().render_document().host());
}

bool Document::has_queued_writes_that_may_stale_layout() const
{
    return RustFFI::rust_dom_document_has_pending_top_layer_changes(this)
        || (m_layout_node_arena && Layout::RustFFI::document_host_queued_writes_may_stale_layout(m_layout_node_arena->host()));
}

Document::WritesSetAside::WritesSetAside(Document& document)
    : m_document(document)
{
    // NB: Script reads the document as it wrote it, so the reactions to a promise that is resolved meanwhile wait.
    HTML::main_thread_event_loop().defer_microtask_checkpoints();
    Layout::RustFFI::document_host_set_writes_aside(m_document->layout_node_arena().host());
}

Document::WritesSetAside::~WritesSetAside()
{
    // A recording made while the writes were set aside painted without them, and took the requests to record they made.
    if (Layout::RustFFI::document_host_queue_writes_set_aside(m_document->layout_node_arena().host()))
        m_document->set_needs_repaint(InvalidateDisplayList::PaintCommandsAndHitTestList);
    CSS::StyleEngineFFI::rust_css_did_queue_style_writes_set_aside(m_document.ptr());
    HTML::main_thread_event_loop().resume_microtask_checkpoints();
}

Document::LayoutAsItFlew::LayoutAsItFlew(Document& document)
    : m_document(document)
    , m_writes_set_aside(document)
{
    VERIFY(!m_document->m_reads_layout_as_it_flew);
    m_document->m_reads_layout_as_it_flew = true;
}

Document::LayoutAsItFlew::~LayoutAsItFlew()
{
    m_document->m_reads_layout_as_it_flew = false;
}

// An <embed> or <object> showing this document is sized from its <svg> document element, whose natural size only this
// document's layout works out. Hand it over as it changes, through the UI process to a container hosted in another
// process.
void Document::hand_svg_root_natural_size_to_container(Layout::BegunRead const& read)
{
    auto navigable = this->navigable();
    if (!navigable || !m_layout_node_arena)
        return;
    auto& arena = *m_layout_node_arena;
    auto container = navigable->container();
    if (is_shown_by_embed_or_object(*navigable)) {
        Layout::RustFFI::FfiNaturalSize natural_size {};
        if (Layout::RustFFI::render_state_take_changed_document_svg_root_natural_size(arena.host(), &read, &natural_size)) {
            CSS::SizeWithAspectRatio size { natural_size.width, natural_size.height, {} };
            if (natural_size.has_aspect_ratio)
                size.aspect_ratio = CSSPixelFraction(natural_size.aspect_ratio_numerator, natural_size.aspect_ratio_denominator);
            if (!container)
                navigable->set_natural_size_of_active_document_for_remote_container(size);
            else
                HTML::set_natural_size_of_content_document(*container, size);
        }
    }
}

}
