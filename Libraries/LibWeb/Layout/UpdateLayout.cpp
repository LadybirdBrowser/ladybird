/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibWeb/CSS/FontComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/HTML/HTMLObjectElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/Layout/ForcedReadScope.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Page/Page.h>

namespace Web::Layout {

ForcedReadScope::ForcedReadScope(DOM::Document const& document)
    : m_read(*RustFFI::document_host_begun_read(document.render_host()))
{
}

}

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

}

namespace Web::Layout {

RustFFI::FfiLayoutUpdateHostFacts RustFFI::web_dom_document_layout_update_host_facts(DOM::Node* node)
{
    auto& document = as<DOM::Document>(*node);
    auto navigable = document.navigable();
    bool document_is_active = navigable && navigable->active_document().ptr() == &document;
    auto viewport_rect = document_is_active ? navigable->viewport_rect() : CSSPixelRect {};
    return {
        .document_is_active = document_is_active,
        .should_collect_devtools_layout_data = document.page().client().has_active_devtools_client(),
        .is_shown_by_embed_or_object = document_is_active && DOM::is_shown_by_embed_or_object(*navigable),
        .suppresses_viewport_scrolling = document_is_active && navigable->container_suppresses_viewport_scrolling(),
        .force_dark_enabled = document_is_active && navigable->force_dark_enabled(),
        .viewport_inline_size_raw = viewport_rect.width().raw_value(),
        .viewport_block_size_raw = viewport_rect.height().raw_value(),
        // NB: The popup of an extension is as big as its content, which its layout measures.
        .measures_content_inline_size = document_is_active && navigable->is_top_level_traversable() && document.page().is_extension_popup(),
    };
}

}

namespace Web::DOM {

// The style a rendering update's layout lays out is brought up to date first, as the layout update would: the round then
// reads it as it is, and what is written beside the round is the next layout update's. The round takes in the list items
// that wait to be renumbered and the top layer changes first, as the layout update's first round does.
bool Document::let_layout_fly(Layout::RustFFI::FfiFlightBlocker blocker)
{
    if (blocker != Layout::RustFFI::FfiFlightBlocker::None)
        return false;
    // The round views the style records the style update leaves it as a layout update does, inside an epoch that spans
    // both and ends behind the round.
    CSS::StyleEngineFFI::style_engine_begin_style_record_view_epoch(render_host());
    ScopeGuard end_style_record_view_epoch = [&] {
        CSS::StyleEngineFFI::style_engine_end_style_record_view_epoch(render_host());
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
    if (!has_flown_style_update() || !render_host_if_created() || !navigable || navigable->active_document().ptr() != this
        || event_loop.style_flight_blocker(*this) != Layout::RustFFI::FfiFlightBlocker::None)
        return LayoutOfFlownStyle::TakesInWritesBeside;
    auto* host = render_host();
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

    CSS::StyleEngineFFI::style_engine_begin_style_record_view_epoch(render_host());
    ScopeGuard end_style_record_view_epoch = [&] {
        CSS::StyleEngineFFI::style_engine_end_style_record_view_epoch(render_host());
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
    if (!navigable || navigable->active_document().ptr() != this || !render_host_if_created())
        return FirstLayoutRound::DoesNotFly;
    // The style update may have given the document what keeps its layout in step, such as the first animation that
    // names its timeline.
    auto blocker = HTML::main_thread_event_loop().style_flight_blocker(*this);
    if (blocker != Layout::RustFFI::FfiFlightBlocker::None)
        return FirstLayoutRound::DoesNotFly;
    Layout::ForcedReadScope read { *this };
    update_highlight_states_if_needed(read);
    bool focus_fixup_rule_may_apply = DOM::RustFFI::rust_html_focus_fixup_rule_may_apply_after_layout(focused_area().ptr());
    auto flight = Layout::RustFFI::render_state_let_first_layout_round_fly(render_host(), read, blocker);
    if (flight == Layout::RustFFI::FfiFirstLayoutRoundFlight::DoesNotFly)
        return FirstLayoutRound::DoesNotFly;
    // NB: Intersections are observed in the layout that flies, so no read has it skipped.
    if (has_intersection_observation_targets())
        Layout::RustFFI::document_host_keep_unbegun_round(render_host());
    m_focus_fixup_rule_may_apply_after_flown_layout = focus_fixup_rule_may_apply;
    m_flown_layout_may_go_on = flight == Layout::RustFFI::FfiFirstLayoutRoundFlight::FliesAndMayNotBeTheLast;
    m_svg_paint_resource_changes_when_layout_flew = m_svg_paint_resource_changes;
    return FirstLayoutRound::Flies;
}

Document::FlownLayout Document::take_flown_layout_in(StyleLeftNothingToLayOut style_left_nothing_to_lay_out)
{
    auto navigable = this->navigable();
    if (!navigable || navigable->active_document().ptr() != this || !render_host_if_created())
        return FlownLayout::GoesOn;
    Layout::ForcedReadScope read { *this };
    auto* host = render_host();
    CSS::StyleEngineFFI::style_engine_begin_style_record_view_epoch(host);
    // NB: A frame that is waited for skips the layout it has not begun, as what waits lays out again. The rendering update
    //     goes on from that layout, so it runs first.
    Layout::RustFFI::document_host_take_whole_frame_in(host, read);
    bool laid_out = style_left_nothing_to_lay_out == StyleLeftNothingToLayOut::Yes
        ? !has_size_containers_needing_evaluation_after_layout(read)
        : Layout::RustFFI::render_state_take_flown_layout_in(host, read);
    CSS::StyleEngineFFI::style_engine_end_style_record_view_epoch(host);
    hand_svg_root_natural_size_to_container(read);
    page().client().flush_pending_dom_mutations();
    // As after a layout update's pass, a face the round reached is requested now. A box the round built that was handed
    // an image already there, or a face that was requested, lays out again, as the layout update does: the round did not
    // lay the document out.
    if (CSS::web_css_request_wanted_pending_faces())
        m_requested_wanted_font_faces = true;
    if (!laid_out || m_document_core.owed_image_arrived)
        return FlownLayout::GoesOn;
    // As after a layout update, the scroll offsets follow the layout before intersections are observed in it.
    navigable->clamp_viewport_scroll_offset();
    if (m_document_core.needs_scroll_container_resnap) {
        RustFFI::rust_dom_document_re_snap_scroll_containers(this);
        page().client().flush_pending_dom_mutations();
    }
    return m_requested_wanted_font_faces ? FlownLayout::RequestedFontFaces : FlownLayout::LaidOut;
}

bool Document::layout_may_move_scroll_offsets() const
{
    auto navigable = this->navigable();
    if (!navigable || !render_host_if_created())
        return false;
    return may_have_scroll_snap_areas() || !navigable->viewport_scroll_offset().is_zero()
        || Layout::RustFFI::document_host_may_have_scrolled_boxes(render_host());
}

bool Document::wrote_style_beside_flown_style_update() const
{
    return Layout::RustFFI::document_host_wrote_style(render_host());
}

bool Document::has_queued_writes_that_may_stale_layout() const
{
    return RustFFI::rust_dom_document_has_pending_top_layer_changes(this)
        || (render_host_if_created() && Layout::RustFFI::document_host_queued_writes_may_stale_layout(render_host()));
}

Document::WritesSetAside::WritesSetAside(Document& document)
    : m_document(document)
{
    // NB: Script reads the document as it wrote it, so the reactions to a promise that is resolved meanwhile wait.
    HTML::main_thread_event_loop().defer_microtask_checkpoints();
    Layout::RustFFI::document_host_set_writes_aside(m_document->render_host());
}

Document::WritesSetAside::~WritesSetAside()
{
    // A recording made while the writes were set aside painted without them, and took the requests to record they made.
    if (Layout::RustFFI::document_host_queue_writes_set_aside(m_document->render_host()))
        m_document->set_needs_repaint(InvalidateDisplayList::PaintCommandsAndHitTestList);
    CSS::StyleEngineFFI::rust_css_did_queue_style_writes_set_aside(m_document.ptr());
    HTML::main_thread_event_loop().resume_microtask_checkpoints();
}

Document::LayoutAsItFlew::LayoutAsItFlew(Document& document)
    : m_document(document)
    , m_writes_set_aside(document)
{
    VERIFY(!m_document->m_document_core.reads_layout_as_it_flew);
    m_document->m_document_core.reads_layout_as_it_flew = true;
}

Document::LayoutAsItFlew::~LayoutAsItFlew()
{
    m_document->m_document_core.reads_layout_as_it_flew = false;
}

// An <embed> or <object> showing this document is sized from its <svg> document element, whose natural size only this
// document's layout works out. Hand it over as it changes, through the UI process to a container hosted in another
// process.
void Document::hand_svg_root_natural_size_to_container(Layout::BegunRead const& read)
{
    auto navigable = this->navigable();
    auto* host = render_host_if_created();
    if (!navigable || !host)
        return;
    auto container = navigable->container();
    if (is_shown_by_embed_or_object(*navigable)) {
        Layout::RustFFI::FfiNaturalSize natural_size {};
        if (Layout::RustFFI::render_state_take_changed_document_svg_root_natural_size(host, &read, &natural_size)) {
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
