/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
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

// The document-side steps of the layout update, which the Rust loop drives through this table.
Layout::RustFFI::FfiLayoutUpdateHostCallbacks Document::layout_update_host_callbacks()
{
    return {
        .context = this,
        .update_style = [](void* context, Layout::BegunRead const*) { static_cast<Document*>(context)->update_style(); },
        .process_pending_list_item_renumbers = [](void* context, Layout::BegunRead const*) { static_cast<Document*>(context)->process_pending_list_item_renumbers(); },
        .process_pending_top_layer_layout_changes = [](void* context, Layout::BegunRead const* read) { static_cast<Document*>(context)->process_pending_top_layer_layout_changes(*read); },
        .document_facts = [](void* context, Layout::BegunRead const*) -> Layout::RustFFI::FfiLayoutUpdateDocumentFacts {
            auto& document = *static_cast<Document*>(context);
            auto navigable = document.navigable();
            bool document_is_active = navigable && navigable->active_document().ptr() == &document;
            auto viewport_rect = document_is_active ? navigable->viewport_rect() : CSSPixelRect {};
            return {
                .document_is_active = document_is_active,
                .document_needs_layout_tree_build = document.layout_node_arena_if_created() && Layout::RustFFI::render_state_layout_tree_update_marks_need_build(document.layout_node_arena_if_created()->host()),
                .top_layer_work_pending = !document.m_elements_with_pending_top_layer_membership_change.is_empty(),
                .should_collect_devtools_layout_data = document.page().client().has_active_devtools_client(),
                .document_in_quirks_mode = document.in_quirks_mode(),
                .document_in_limited_quirks_mode = document.in_limited_quirks_mode(),
                .suppresses_viewport_scrolling = document_is_active && navigable->container_suppresses_viewport_scrolling(),
                .viewport_inline_size_raw = viewport_rect.width().raw_value(),
                .viewport_block_size_raw = viewport_rect.height().raw_value(),
                // NB: The popup of an extension is as big as its content, which its layout measures.
                .measures_content_inline_size = document_is_active && navigable->is_top_level_traversable() && document.page().is_extension_popup(),
                .document_style_node = document.style_node_id().value(),
                .has_stale_list_item_counters = !document.m_list_owners_with_stale_item_counters.is_empty(),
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
            document.m_needs_throttled_animation_style_update_check = true;
            if (replaced_tree)
                document.m_has_paint_state = true; },
        .reconcile_stale_list_item_counters_after_tree_build = [](void* context, Layout::RustFFI::FfiNodeIdentity const* rebuilt_roots, size_t count) -> bool { return static_cast<Document*>(context)->reconcile_stale_list_item_counters_after_tree_build({ rebuilt_roots, count }); },
        .after_layout_commit = [](void* context, Layout::BegunRead const* read, bool layout_tree_changed) { static_cast<Document*>(context)->after_layout_commit(*read, layout_tree_changed ? LayoutTreeChanged::Yes : LayoutTreeChanged::No); },
        .evaluate_pending_container_queries = [](void* context, Layout::BegunRead const* read) { static_cast<Document*>(context)->style_computer().style_engine().evaluate_size_containers_needing_evaluation_after_layout(*read); },
        .record_stabilization_bound_failure = [](void* context, Layout::BegunRead const* read) -> Layout::RustFFI::FfiStabilizationBoundFailureHostFacts {
            auto& document = *static_cast<Document*>(context);
            auto navigable = document.navigable();
            return {
                .document_is_top_level = navigable && navigable->is_top_level_traversable(),
                .needs_animated_style_update = document.m_needs_animated_style_update,
                .has_pending_style_update = document.style_computer().style_engine().has_pending_transaction(*read),
                .has_flown_style_update = document.has_flown_style_update(),
                .list_items_await_renumbering = !document.m_list_owners_pending_item_renumber.is_empty(),
                .top_layer_membership_changes_pending = !document.m_elements_with_pending_top_layer_membership_change.is_empty(),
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
            if (Layout::RustFFI::layout_attach_generated_image(document.layout_node_arena().host(), slot, &document, &document.css_image_resources(), image, document.page().client().device_pixels_per_css_pixel()))
                document.m_owed_image_provider_arrived_with_image = true; },
        .attach_style_resources = [](void* context, Layout::BegunRead const* read, Compositing::RustFFI::NodeSlotId slot, Layout::RustFFI::FfiStyleImageFacts images) {
            auto& document = *static_cast<Document*>(context);
            auto& layout_node = as<Layout::NodeWithStyle>(*static_cast<Layout::Node*>(Layout::RustFFI::render_state_node_shell_if_live(document.layout_node_arena().host(), read, slot)));
            layout_node.attach_style_resources(CSS::StyleRecordID { images.style_record }, images.holds_image_values ? Painting::StyleHoldsImageValues::Yes : Painting::StyleHoldsImageValues::No); },
        .attach_style_images = [](void* context, Compositing::RustFFI::NodeSlotId slot, CSS::ComputedValuesFFI::StyleRecordGroups const* style, DOM::Node const* element) {
            auto& document = *static_cast<Document*>(context);
            Layout::RustFFI::layout_attach_style_images(document.layout_node_arena().host(), slot, style, &document, &document.css_image_resources(), document.page().client().device_pixels_per_css_pixel(), element); },
    };
}

void Document::update_layout(UpdateLayoutReason reason)
{
    update_layout(reason, ThrottledAnimationSamplingScope::Document);
}

}

namespace Web::DOM {

void Document::update_layout(UpdateLayoutReason reason, ThrottledAnimationSamplingScope animation_sampling_scope)
{
    // NB: While the document reads as the layout that flew left it, its layout is up to date as of that frame, and the
    //     writes made since are set aside behind the ones made meanwhile. A style update now would submit the style
    //     inputs recorded since ahead of the writes they go with, such as an inline style's declarations, and settle
    //     the elements over what those writes replace. What was written since is the next layout update's.
    if (m_reads_layout_as_it_flew)
        return;

    HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(*this);

    // The update's waits for the render state are one read, which takes a frame in flight in.
    Layout::ForcedReadScope read { style_computer().style_engine().render_document() };
    drain_flown_style_update(read);

    // An image box that owns its image's provider is handed it once the layout update that built the box is over, and
    // the update lays it out without an image. If the image was already there, the box lays out again with it before
    // the read goes on. Likewise, a web face a layout reached is requested once the update is over, and the update
    // runs again in case the face is already there. Only an update that builds another such box or reaches a face no
    // update reached before can leave one behind again, so this settles.
    auto update_style_and_layout = [&] {
        update_style_and_layout_once(read, reason, animation_sampling_scope);
        while (exchange(m_owed_image_provider_arrived_with_image, false) || exchange(m_requested_wanted_font_faces, false))
            update_style_and_layout_once(read, reason, animation_sampling_scope);
    };

    update_style_and_layout();

    // AD-HOC: A scroll-state() query against a container that has not been snapshotted yet reads no state. Like other
    //         engines, take such a container's first snapshot as soon as its layout is known, so that the style it
    //         decides is right before the next rendering update. Later changes of its state wait for that update. A
    //         document no such query asked about has nothing to snapshot, which is known without asking for layout.
    while (has_scroll_state_query_containers() && layout_is_up_to_date() && RustFFI::rust_css_snapshot_post_layout_state(this, read, true))
        update_style_and_layout();
}

void Document::update_layout_that_sizes_viewport()
{
    GC::RootVector<GC::Ref<HTML::NavigableContainer>> containers;
    for (auto navigable = this->navigable(); navigable && navigable->container(); navigable = navigable->container()->document().navigable())
        containers.append(*navigable->container());
    for (auto container : containers.in_reverse()) {
        // NB: A layout update that is running sizes the viewport itself before it is over.
        if (!container->document().is_running_update_layout())
            container->document().update_layout_if_needed_for_node(container, UpdateLayoutReason::ViewportSize);
    }
}

void Document::update_layout_for_viewport_scroll_offset()
{
    // OPTIMIZATION: Layout only ever clamps the offset, so a viewport that is not scrolled stays so.
    auto navigable = this->navigable();
    if (!navigable || navigable->viewport_scroll_offset().is_zero() || is_running_update_layout())
        return;
    update_layout_that_sizes_viewport();
    update_layout(UpdateLayoutReason::ViewportScrollOffset);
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
    if (!m_elements_with_pending_top_layer_membership_change.is_empty() || !m_list_owners_pending_item_renumber.is_empty() || !m_list_owners_with_stale_item_counters.is_empty())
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
        if (!m_elements_with_pending_top_layer_membership_change.is_empty() || !m_list_owners_pending_item_renumber.is_empty() || !m_list_owners_with_stale_item_counters.is_empty())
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
    return !m_elements_with_pending_top_layer_membership_change.is_empty()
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
    m_document->style_computer().style_engine().did_queue_writes_set_aside();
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

void Document::update_style_and_layout_once(Layout::BegunRead const& read, UpdateLayoutReason reason, ThrottledAnimationSamplingScope animation_sampling_scope)
{
    auto navigable = this->navigable();
    if (!navigable || navigable->active_document().ptr() != this)
        return;

    // Internal layout dependencies do not observe compositor animation values.
    if (reason != UpdateLayoutReason::HTMLEventLoopRenderingUpdate
        && reason != UpdateLayoutReason::ChildDocumentStyleUpdate
        && animation_sampling_scope == ThrottledAnimationSamplingScope::Document)
        flush_throttled_animation_style_update();

    // The stabilization epoch defers microtask checkpoints. It ends after the cleanup below, so that a checkpoint that a
    // re-snap's scroll reaches doesn't run script while the update is still going, which could leave its caller reading
    // layout that the script made stale.
    begin_style_stabilization_epoch();
    ScopeGuard end_stabilization_epoch = [&] {
        end_style_stabilization_epoch();
    };

    auto& arena = layout_node_arena();
    ScopeGuard guard = [&] {
        if (m_needs_scroll_container_resnap) {
            if (auto navigable = this->navigable(); navigable && navigable->active_document().ptr() == this)
                navigable->re_snap_scroll_containers_after_layout_change(read);
        }

        page().client().flush_pending_dom_mutations();
    };

    // Keep shared style records alive across both style and layout, so temporary views
    // during layout tree construction and layout do not need individual record pins.
    style_computer().begin_style_record_view_epoch();
    ScopeGuard end_style_record_view_epoch = [&] {
        style_computer().end_style_record_view_epoch();
    };

    Layout::RustFFI::FfiLayoutUpdateInputs inputs {
        .reason_is_inspect_devtools_layout_data = reason == UpdateLayoutReason::InspectDevToolsLayoutData,
        .is_template_contents_document = created_for_appropriate_template_contents(),
    };
    Layout::RustFFI::render_state_update_layout(arena.host(), &read, &inputs);
    // A pass that reached a web face still waiting on its load cannot start the fetch itself: the fetch, the
    // font-display timer and the load-event delayer are all document state. It leaves the face's number behind instead,
    // and the request happens here, once the pass has ended and in the same rendering update. A face that resolves as it
    // is requested, as a local() one does, changes the fonts the pass picked.
    if (CSS::web_css_request_wanted_pending_faces())
        m_requested_wanted_font_faces = true;

    hand_svg_root_natural_size_to_container(read);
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
    auto is_embed_or_object = [](Optional<Utf16FlyString> const& local_name) {
        return local_name == HTML::TagNames::embed || local_name == HTML::TagNames::object;
    };
    bool is_shown_by_embed_or_object = container
        ? is<HTML::HTMLObjectElement>(*container) || is<HTML::HTMLEmbedElement>(*container)
        : navigable->is_local_root() && navigable->parent() && is_embed_or_object(navigable->container_state().element.local_name);
    if (is_shown_by_embed_or_object) {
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
