/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/BinarySearch.h>
#include <LibGC/RootVector.h>
#include <LibWeb/Animations/AnimationEffect.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/CustomPropertyRegistration.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/SVG/SVGAnimationElement.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::Animations {

void visit_host_cell(void* visitor, void* cell, RustFFI::HostCellKind kind)
{
    auto& cell_visitor = *static_cast<GC::Cell::Visitor*>(visitor);
    switch (kind) {
    case RustFFI::HostCellKind::Cell:
        cell_visitor.visit(static_cast<GC::Cell*>(cell));
        return;
    case RustFFI::HostCellKind::Element:
        cell_visitor.visit(static_cast<DOM::Element*>(cell));
        return;
    }
    VERIFY_NOT_REACHED();
}

void keep_animation_alive_in(void* root_vector, RustFFI::AnimationCell const* animation)
{
    static_cast<GC::RootVector<AnimationRef>*>(root_vector)->append(AnimationRef { *animation });
}

void in_execution_context_of_animation(void*, RustFFI::AnimationCell const* animation, void (*run)(void*), void* run_context)
{
    HTML::TemporaryExecutionContext execution_context { relevant_settings_object_of(AnimationRef { *animation }) };
    run(run_context);
}

Optional<CSS::PseudoElement> EffectRef::pseudo_element_type() const
{
    auto pseudo_element = RustFFI::animations_effect_target(&record()).pseudo_element;
    if (!pseudo_element.serialization)
        return {};
    return static_cast<CSS::PseudoElement>(pseudo_element.kind);
}

void EffectRef::invalidate() const
{
    RustFFI::animations_effect_forget_what_the_host_concluded(&record());
    if (auto* target = this->target())
        target->document().set_needs_animated_style_update(*this);
}

// What the animation records ask of the host.
extern "C" void web_animation_set_needs_animated_style_update(void const* effect, DOM::Element* target);
extern "C" RustFFI::FfiTargetFacts web_animation_target_facts(DOM::Element* target, u32 wanted);

void web_animation_set_needs_animated_style_update(void const* effect, DOM::Element* target)
{
    target->document().set_needs_animated_style_update(EffectRef { *static_cast<RustFFI::AnimationEffectCell const*>(effect) });
}

// Whether an SVG element in the target's inclusive subtree can be referenced from boxes elsewhere in the document,
// which then show its style however its own ancestors hide it.
static bool subtree_has_referenceable_svg_element(DOM::Element const& target)
{
    bool has_referenceable_svg_element = false;
    target.for_each_in_inclusive_subtree_of_type<SVG::SVGElement>([&](SVG::SVGElement const& element) {
        if (!DOM::RustFFI::rust_svg_element_is_referenceable_in_display_none_subtree(&element))
            return TraversalDecision::Continue;
        has_referenceable_svg_element = true;
        return TraversalDecision::Break;
    });
    return has_referenceable_svg_element;
}

// Whether nothing shows the target's style, as a display: none ancestor leaves the target without a box.
// NB: SVG resources keep their style under display: none, where boxes elsewhere in the document can reference them.
static bool target_is_unseen_in_display_none_subtree(DOM::Element const& target)
{
    if (target.has_layout_box() || !CSS::StyleEngineFFI::rust_css_has_inclusive_ancestor_hidden_by_display_none(&target))
        return false;
    return !subtree_has_referenceable_svg_element(target);
}

// The ancestor box of the target's box with zero opacity that makes it paint nothing, if nothing in its subtree takes
// pointer events, so that how its animations move or paint it can neither show nor be hit.
// NB: A box whose opacity animations run, on the compositor or the main thread, can show its content again at any
//     frame, so only a box without animations proves anything.
static Layout::Node const* transparent_ancestor_hiding_target(DOM::Element const& target, Layout::BegunRead const& read)
{
    if (!target.document().layout_is_up_to_date())
        return nullptr;
    auto const* layout_node = target.unsafe_layout_node(read);
    if (!layout_node)
        return nullptr;

    Layout::Node const* transparent_ancestor = nullptr;
    for (auto const* ancestor = layout_node->parent(); ancestor; ancestor = ancestor->parent()) {
        if (ancestor->opacity() != 0.0f || (Layout::RustFFI::layout_row_flags(ancestor->document_host(), Layout::Node::slot_id(ancestor)) & static_cast<u32>(Layout::RustFFI::NodeFlag::HasAnimatedOpacityOrTransform)))
            continue;
        auto const* element = as_if<DOM::Element>(ancestor->dom_node());
        if (element && element->has_associated_animations())
            continue;
        transparent_ancestor = ancestor;
        break;
    }
    if (!transparent_ancestor)
        return nullptr;

    // NB: Intersection observation does not consider opacity, and needs the current geometry of what it observes. An
    //     observer whose root moves with the target can only see a change in a target inside that root, which then
    //     moves with the target too.
    bool takes_pointer_events_or_is_observed = false;
    layout_node->for_each_in_inclusive_subtree_of_type<Layout::NodeWithStyle>([&](auto const& descendant) {
        auto const* element = as_if<DOM::Element>(descendant.dom_node());
        if (descendant.pointer_events() == CSS::PointerEvents::None && !(element && element->is_intersection_observation_target()))
            return TraversalDecision::Continue;
        takes_pointer_events_or_is_observed = true;
        return TraversalDecision::Break;
    });
    if (takes_pointer_events_or_is_observed || subtree_has_referenceable_svg_element(target))
        return nullptr;
    return transparent_ancestor;
}

// Whether the scrollable overflow of the target's box reaches no scroll container outside the transparent ancestor
// that hides it, so that a transform of the target moves no scroll range that shows.
// NB: Overflow propagates up the containing blocks until a box clips it. A box inside the transparent subtree has its
//     scroll range hidden with it, and a box outside it that clips with overflow: clip is not a scroll container.
static bool target_overflow_stays_in_transparent_subtree(DOM::Element const& target, Layout::Node const& transparent_ancestor, Layout::BegunRead const& read)
{
    auto const* layout_node = target.unsafe_layout_node(read);
    for (auto const* container = layout_node->containing_block(); container; container = container->containing_block()) {
        auto overflow_x = container->overflow_x();
        auto overflow_y = container->overflow_y();
        if (overflow_x == CSS::Overflow::Visible || overflow_y == CSS::Overflow::Visible)
            continue;
        // NB: The overflow of the root element, and of the body where the root's is visible, propagates to the
        //     viewport. Neither then clips on its own, so keep going to the viewport, which scrolls.
        if (auto const* element = as_if<DOM::Element>(container->dom_node());
            element && (element->is_document_element() || element == element->document().body()))
            continue;
        for (auto const* ancestor = static_cast<Layout::Node const*>(container); ancestor; ancestor = ancestor->parent()) {
            if (ancestor == &transparent_ancestor)
                return true;
        }
        if (overflow_x != CSS::Overflow::Clip || overflow_y != CSS::Overflow::Clip)
            return false;
        auto const& margin = container->style_group<CSS::ComputedValues::MiscLayoutValues>().overflow_clip_margin;
        return margin.top.offset == 0 && margin.right.offset == 0 && margin.bottom.offset == 0 && margin.left.offset == 0;
    }
    return false;
}

static bool target_fact_holds(DOM::Element& target, u32 fact)
{
    switch (fact) {
    case RustFFI::TARGET_FACT_LAYOUT_IS_UP_TO_DATE:
        return target.document().layout_is_up_to_date();
    case RustFFI::TARGET_FACT_IS_CONNECTED:
        return target.is_connected();
    case RustFFI::TARGET_FACT_HAS_LAYOUT_BOX:
        return target.has_layout_box();
    case RustFFI::TARGET_FACT_IS_SVG:
        return target.namespace_uri() == Namespace::SVG;
    case RustFFI::TARGET_FACT_INSIDE_BOXLESS_CONTAINER:
        for (auto navigable = target.document().navigable(); navigable;) {
            auto container = navigable->container();
            if (!container)
                break;
            if (container->document().layout_is_up_to_date() && !container->has_layout_box())
                return true;
            navigable = container->document().navigable();
        }
        return false;
    case RustFFI::TARGET_FACT_UNSEEN_IN_DISPLAY_NONE_SUBTREE:
        return target_is_unseen_in_display_none_subtree(target);
    case RustFFI::TARGET_FACT_HIDDEN_WITHOUT_VISIBLE_DESCENDANT: {
        Layout::ForcedReadScope read { target.document() };
        auto const* layout_node = target.unsafe_layout_node(read);
        if (!layout_node || layout_node->visibility() != CSS::Visibility::Hidden)
            return false;
        bool has_visible_descendant = false;
        layout_node->for_each_in_inclusive_subtree_of_type<Layout::NodeWithStyle>([&](auto const& descendant) {
            if (descendant.visibility() != CSS::Visibility::Visible)
                return TraversalDecision::Continue;
            has_visible_descendant = true;
            return TraversalDecision::Break;
        });
        return !has_visible_descendant;
    }
    case RustFFI::TARGET_FACT_UNSEEN_IN_TRANSPARENT_SUBTREE: {
        Layout::ForcedReadScope read { target.document() };
        return transparent_ancestor_hiding_target(target, read);
    }
    case RustFFI::TARGET_FACT_UNSEEN_IN_TRANSPARENT_SUBTREE_WITH_CONTAINED_OVERFLOW: {
        Layout::ForcedReadScope read { target.document() };
        auto const* transparent_ancestor = transparent_ancestor_hiding_target(target, read);
        return transparent_ancestor && target_overflow_stays_in_transparent_subtree(target, *transparent_ancestor, read);
    }
    }
    VERIFY_NOT_REACHED();
}

RustFFI::FfiTargetFacts web_animation_target_facts(DOM::Element* target, u32 wanted)
{
    RustFFI::FfiTargetFacts answer {};
    for (u32 fact = 1; fact <= wanted; fact <<= 1) {
        if (!(wanted & fact))
            continue;
        if (fact == RustFFI::TARGET_FACT_SKIP_KEY) {
            Layout::ForcedReadScope read { target->document() };
            answer.key = {
                .target_style_generation = target->animation_style_generation(),
                .target_subtree_style_generation = target->animation_subtree_style_generation(),
                .layout_node = bit_cast<FlatPtr>(target->unsafe_layout_node(read)),
                .target_is_connected = target->is_connected(),
            };
        } else if (target_fact_holds(*target, fact)) {
            answer.facts |= fact;
        }
    }
    return answer;
}

static bool is_in_display_none_subtree_ignoring_animations(DOM::AbstractElement abstract_element)
{
    if (abstract_element.pseudo_element().has_value() && abstract_element.element().installed_style(abstract_element.pseudo_element()).display_is_none_ignoring_animations())
        return true;
    return CSS::StyleEngineFFI::rust_css_has_inclusive_ancestor_hidden_by_display_none(&abstract_element.element());
}

void EffectRef::update_computed_properties(AnimationUpdateContext& context) const
{
    auto* target = this->target();
    if (!target || !target->is_connected())
        return;

    // An effect that animates `display` can be the very thing holding its `display: none` target visible, and
    // the update being skipped is the one that applies or removes that override, so it must always run.
    // NB: A descendant's retained style can still describe a display-none subtree while ancestor visibility
    //     reactions are propagating, so inspect the current target and ancestor styles before skipping its update.
    // NB: Only a pseudo-element can skip it. What an element animates reaches the SVG paint servers below it, which
    //     keep their style under display: none.
    DOM::AbstractElement abstract_element { *target, pseudo_element_type() };
    auto facts = keyframe_set() ? RustFFI::animations_keyframe_set_facts(keyframe_set()) : RustFFI::FfiKeyframeSetFacts {};
    if (abstract_element.pseudo_element().has_value()
        && !binary_search(ReadonlySpan<u16> { facts.target_properties, facts.target_property_count }, to_underlying(CSS::PropertyID::Display))
        && is_in_display_none_subtree_ignoring_animations(abstract_element))
        return;

    target->update_animated_properties({}, pseudo_element_type(), *this, context);
}

extern "C" {

// Declared in Bindings/Rust/src/animations/animation.rs.
HTML::EnvironmentSettingsObject* web_animation_object_settings_object(RustFFI::AnimationCell const*);
void web_animation_perform_object_effect(RustFFI::FfiHostEffect const*);

// What Bindings/Rust/src/animations asks of the host.
enum class StyleUpdateScope : u8 {
    Element,
    Document,
};
void web_animation_update_style_of_element(DOM::Node*, bool has_pseudo_element, u8 pseudo_element, StyleUpdateScope);
void web_animation_append_pending_playback_event(DOM::Document*, RustFFI::AnimationCell const*, RustFFI::PlaybackEventType, RustFFI::OptionalTimeValue current_time, RustFFI::OptionalTimeValue timeline_time, RustFFI::OptionalNumber scheduled_event_time, double time_stamp);
}

// NB: Script observes a CSS animation or transition with the style of its owning element computed, and the play state
//     of an animation, or the animations of a node, with the style of the node document computed.
// https://drafts.csswg.org/css-conditional-5/#animated-containers
// NB: Whether an element around or inside the node has a style that a size container query decides, which the size of
//     the container decides once layout settles it.
static bool style_around_node_depends_on_size_container_query(DOM::Node& node)
{
    // NB: The elements around are those the style inherits through, such as the slot a slotted element is assigned to.
    Optional<DOM::AbstractElement> inheriting_element;
    if (auto* element = as_if<DOM::Element>(node)) {
        inheriting_element = DOM::AbstractElement { *element };
    } else if (auto* shadow_root = as_if<DOM::ShadowRoot>(node)) {
        if (host_of(*shadow_root)->style_depends_on_size_container_query())
            return true;
        inheriting_element = DOM::AbstractElement { *host_of(*shadow_root) };
    }
    if (inheriting_element.has_value()) {
        for (auto ancestor = inheriting_element->element_to_inherit_style_from(); ancestor.has_value(); ancestor = ancestor->element_to_inherit_style_from()) {
            if (ancestor->element().style_depends_on_size_container_query())
                return true;
        }
    }
    bool depends = false;
    node.for_each_in_inclusive_subtree_of_type<DOM::Element>([&](DOM::Element const& element) {
        if (!element.style_depends_on_size_container_query())
            return TraversalDecision::Continue;
        depends = true;
        return TraversalDecision::Break;
    });
    return depends;
}

void web_animation_update_style_of_element(DOM::Node* node, bool has_pseudo_element, u8 pseudo_element, StyleUpdateScope scope)
{
    if (scope == StyleUpdateScope::Document) {
        auto& document = node->document();
        document.update_style();
        // Styles that size container queries decide depend on the sizes of their containers, which only layout settles.
        if (!document.layout_is_up_to_date() && style_around_node_depends_on_size_container_query(*node))
            document.update_layout(DOM::UpdateLayoutReason::GetAnimations);
        return;
    }
    DOM::AbstractElement owning_element { as<DOM::Element>(*node), has_pseudo_element ? static_cast<CSS::PseudoElement>(pseudo_element) : Optional<CSS::PseudoElement> {} };
    node->document().update_style_for_element(owning_element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
}

void web_animation_append_pending_playback_event(DOM::Document* document, RustFFI::AnimationCell const* animation, RustFFI::PlaybackEventType type, RustFFI::OptionalTimeValue current_time, RustFFI::OptionalTimeValue timeline_time, RustFFI::OptionalNumber scheduled_event_time, double time_stamp)
{
    document->append_pending_animation_event(AnimationRef { *animation }, {
                                                                              .kind = RustFFI::PendingAnimationEventKind::Playback,
                                                                              .css_event_type = {},
                                                                              .playback_event_type = type,
                                                                              .time_event_type = {},
                                                                              .detail = 0,
                                                                              .elapsed_time = 0,
                                                                              .current_time = current_time,
                                                                              .timeline_time = timeline_time,
                                                                              .scheduled_event_time = scheduled_event_time,
                                                                              .time_stamp = time_stamp,
                                                                          });
}

void AnimationRef::visit_edges(GC::Cell::Visitor& visitor) const
{
    RustFFI::animations_animation_visit_host_cells(&record(), &visitor, visit_host_cell);
}

HTML::EnvironmentSettingsObject& relevant_settings_object_of(AnimationRef const& animation)
{
    if (auto* settings_object = web_animation_object_settings_object(&animation.record()))
        return *settings_object;
    auto* element = static_cast<DOM::Element*>(RustFFI::animations_animation_owning_element(&animation.record()).element);
    if (!element)
        element = static_cast<DOM::Element*>(RustFFI::animations_smil_animation_element(&animation.record()));
    VERIFY(element);
    return element->document().relevant_settings_object();
}

// Whether an invalidation changes the animation as the last rendering update planned it for the render clock, rather
// than move it on in time, as a rendering update does.
enum class ChangesPlan : bool {
    No,
    Yes,
};

// The render clock's lanes tick the document's animations as the last rendering update planned them.
static void note_plan_change(EffectRef const& effect)
{
    if (auto* target = effect.target(); target && target->document().layout_node_arena_if_created())
        Layout::RustFFI::document_host_note_animation_change(target->document().layout_node_arena_if_created()->host());
}

// Invalidates the style the associated effect of the animation produces.
static void invalidate_effect(AnimationRef const& animation, ChangesPlan changes_plan)
{
    auto effect = animation.effect();
    if (!effect.has_value())
        return;
    if (changes_plan == ChangesPlan::Yes)
        note_plan_change(*effect);
    effect->invalidate();
}

void web_animation_perform_host_effect(RustFFI::FfiHostEffect const* host_effect)
{
    auto const& effect = *host_effect;
    AnimationRef animation { *effect.animation };
    auto effect_target = [&] -> DOM::Element* {
        auto associated_effect = animation.effect();
        return associated_effect.has_value() ? associated_effect->target() : nullptr;
    };
    using Kind = RustFFI::FfiHostEffectKind;
    switch (effect.kind) {
    case Kind::ReplaceReadyPromise:
    case Kind::ResolveReadyPromise:
    case Kind::RejectReadyPromise:
    case Kind::ReplaceFinishedPromise:
    case Kind::ResolveFinishedPromise:
    case Kind::RejectFinishedPromise:
    case Kind::QueuePlaybackEvent:
        web_animation_perform_object_effect(host_effect);
        return;
    case Kind::QueueFinishNotificationTask: {
        // NB: The task runs whether or not the animation has an object, as the finish notification steps note that the
        //     animation finished.
        auto& settings_object = relevant_settings_object_of(animation);
        auto* window = as_if<HTML::Window>(settings_object.global_object_impl());
        VERIFY(window);
        auto& document = window->associated_document();
        auto task = HTML::Task::create(HTML::Task::Source::DOMManipulation, &document, GC::create_function(GC::Heap::the(), GC::captures(animation, settings_object), [](AnimationRef const& animation, HTML::EnvironmentSettingsObject& settings_object) {
            HTML::TemporaryExecutionContext context { settings_object };
            RustFFI::animations_animation_run_finish_notification_steps(&animation.record(), web_animation_perform_host_effect);
        }));
        RustFFI::animations_animation_set_finish_notification_task(&animation.record(), task->id().value());
        (void)HTML::main_thread_event_loop().task_queue().add(move(task));
        return;
    }
    case Kind::CancelFinishNotificationTask:
        HTML::main_thread_event_loop().task_queue().remove_tasks_matching([id = HTML::TaskID { effect.task }](auto const& task) {
            return task.id() == id;
        });
        return;
    case Kind::InvalidateEffect:
        invalidate_effect(animation, effect.changes_plan ? ChangesPlan::Yes : ChangesPlan::No);
        return;
    case Kind::InvalidateEffectPlan:
        if (auto keyframe_effect = animation.effect(); keyframe_effect.has_value()) {
            note_plan_change(*keyframe_effect);
            RustFFI::animations_effect_forget_what_the_host_concluded(&keyframe_effect->record());
            if (auto* target = keyframe_effect->target())
                RustFFI::animations_animation_publish_effect_timing(&animation.record(), target->document().style_computer().style_engine().host(), target->style_node_id().value());
        }
        return;
    case Kind::InvalidateUnlessThrottled: {
        auto keyframe_effect = animation.effect();
        if (!keyframe_effect.has_value())
            return;
        // NB: Whether the style update can be skipped is a question about the target's box.
        if (auto* target = keyframe_effect->target())
            HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(target->document());
        if (keyframe_effect->can_skip_per_frame_style_update()) {
            if (auto* target = keyframe_effect->target())
                target->document().note_throttled_animation_style_update();
        } else if (effect.invalidate) {
            invalidate_effect(animation, ChangesPlan::No);
        }
        return;
    }
    case Kind::AssociateWithTarget:
        static_cast<DOM::Element*>(effect.element)->associate_with_animation(animation);
        return;
    case Kind::DisassociateFromTarget:
        static_cast<DOM::Element*>(effect.element)->disassociate_with_animation(animation, EffectRef { *effect.effect });
        return;
    case Kind::RecomputeEffectStyle: {
        // NB: Sampling the effect looks up its target's box.
        if (auto* target = EffectRef { *effect.effect }.target())
            HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(target->document());
        AnimationUpdateContext context;
        EffectRef { *effect.effect }.update_computed_properties(context);
        return;
    }
    case Kind::RequestRepaint:
        if (auto* target = effect_target())
            target->set_needs_repaint(InvalidateDisplayList::No);
        return;
    case Kind::ScheduleWakeup:
        if (auto* target = effect_target())
            target->document().schedule_compositor_animation_wakeup(effect.delay);
        return;
    }
    VERIFY_NOT_REACHED();
}

// NB: What the timelines associated with a document ask of it and of its layout.
extern "C" {

// Declared in Rust/src/animations/timeline_host.rs.
RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document*);
RustFFI::FfiDocumentClock web_animation_document_clock(DOM::Document*);
void web_animation_prepare_to_take_frame_in(DOM::Document*);

// Declared in Rust/src/animations/timeline_source.rs.
void web_animation_update_layout_for_timeline_source(DOM::Element*, bool is_view);
}

RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document* document)
{
    return &document->document_animations();
}

void web_animation_prepare_to_take_frame_in(DOM::Document* document)
{
    HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(*document);
}

RustFFI::FfiDocumentClock web_animation_document_clock(DOM::Document* document)
{
    auto& settings = document->relevant_settings_object();
    return {
        .now = HighResolutionTime::relative_high_resolution_time(HighResolutionTime::unsafe_shared_current_time(), settings),
        .task_generation = settings.responsible_event_loop().task_generation(),
        .timeline_start_time = document->last_animation_frame_timestamp().value_or_lazy_evaluated([&] {
            return HighResolutionTime::relative_high_resolution_time(document->load_timing_info().navigation_start_time, settings);
        }),
    };
}

void web_animation_update_layout_for_timeline_source(DOM::Element* target, bool is_view)
{
    target->document().update_layout(is_view ? DOM::UpdateLayoutReason::ViewTimelineSource : DOM::UpdateLayoutReason::ScrollTimelineSource);
}

// NB: What committing the computed styles of an animation answers its bindings.
enum class CommitStylesResult : u8 {
    Committed,
    TargetCannotHaveInlineStyle,
    TargetIsNotBeingRendered,
};

extern "C" WEB_API CommitStylesResult web_animation_commit_styles(RustFFI::AnimationCell const* animation_cell);

// https://drafts.csswg.org/web-animations-1/#commit-computed-styles
extern "C" WEB_API CommitStylesResult web_animation_commit_styles(RustFFI::AnimationCell const* animation_cell)
{
    AnimationRef animation { *animation_cell };

    // 1. Let targets be the set of all effect targets for animation effects associated with animation.
    auto effect = animation.effect();
    if (!effect.has_value() || !effect->target())
        return CommitStylesResult::Committed;
    GC::Ref<DOM::Element> target = *effect->target();

    // 2. For each target in targets:
    //    1. If target is not an element capable of having a style attribute (for example, it is a pseudo-element or is
    //       an element in a document format for which style attributes are not defined) throw a
    //       "NoModificationAllowedError" DOMException and abort these steps.
    auto const& namespace_uri = target->namespace_uri();
    if (effect->pseudo_element_type().has_value() || (namespace_uri != Namespace::HTML && namespace_uri != Namespace::SVG && namespace_uri != Namespace::MathML))
        return CommitStylesResult::TargetCannotHaveInlineStyle;

    Vector<CSS::StyleProperty> declared_properties;
    OrderedHashMap<Utf16FlyString, CSS::StyleProperty> declared_custom_properties;
    {
        // 2. If, after applying any pending style changes, target is not being rendered, throw an "InvalidStateError"
        //    DOMException and abort these steps.
        auto& document = target->document();
        Layout::ForcedReadScope read { document };
        document.update_layout(DOM::UpdateLayoutReason::AnimationCommitStyles);
        if (!target->is_connected() || !target->has_style())
            return CommitStylesResult::TargetIsNotBeingRendered;
        auto computed_style = target->computed_style();
        if (!target->unsafe_layout_node(read) && (!computed_style->display().is_contents() || computed_style->in_display_none_subtree()))
            return CommitStylesResult::TargetIsNotBeingRendered;

        // 4. Let targeted properties be the set of physical longhand properties that are a target property for at
        //    least one animation effect associated with animation whose effect target is target.
        HashTable<CSS::PropertyNameAndID> targeted_properties;
        auto add_longhand = [&](CSS::PropertyID property) {
            auto physical_property = CSS::map_logical_alias_to_physical_property(property, { computed_style->writing_mode(), computed_style->direction() });
            targeted_properties.set(CSS::PropertyNameAndID::from_id(physical_property));
        };
        RustFFI::FfiKeyframeSetFacts facts {};
        if (auto const* keyframe_set = effect->keyframe_set())
            facts = RustFFI::animations_keyframe_set_facts(keyframe_set);
        for (auto raw_property : ReadonlySpan<u16> { facts.target_properties, facts.target_property_count }) {
            auto property = static_cast<CSS::PropertyID>(raw_property);
            if (CSS::property_is_shorthand(property)) {
                for (auto longhand : CSS::expanded_longhands_for_shorthand(property))
                    add_longhand(longhand);
            } else {
                add_longhand(property);
            }
        }
        for (auto name : ReadonlySpan<FlatPtr> { reinterpret_cast<FlatPtr const*>(facts.target_custom_properties), facts.target_custom_property_count })
            targeted_properties.set(CSS::PropertyNameAndID::from_name(Utf16FlyString::from_raw(name)).release_value());

        // 5. For each property, property, in targeted properties:
        //    1. Let partialEffectStack be a copy of the effect stack for property on target.
        //    2. If animation's replace state is removed, add all animation effects associated with animation whose
        //       effect target is target and that include property as a target property to partialEffectStack.
        //    3. Remove from partialEffectStack any animation effects whose associated animation has a higher composite
        //       order than animation.
        Vector<EffectRef> effects;
        for (auto other_animation : target->associated_animations_in_composite_order()) {
            auto other_effect = other_animation.effect();
            if (other_effect.has_value() && !other_effect->pseudo_element_type().has_value()
                && RustFFI::animations_animation_composite_order(&other_animation.record(), animation_cell) < 0)
                effects.append(other_effect.release_value());
        }
        effects.append(*effect);

        // 4. Let effect value be the result of calculating the result of partialEffectStack for property using
        //    target's computed style (see §5.4.3 Calculating the result of an effect stack) and setting the
        //    endpoint-inclusive active interval flag to true when calculating the animation effect phase
        //    (see §4.6.6 Animation effect phases and states).
        DOM::AbstractElement element { target, {} };
        // NB: A timeline script observed ahead of its current time in this task is sampled at that time, as the style
        //     update above was, so the committed values are those of the time script read.
        CSS::AnimationWorkingSet committed_style;
        auto commit = [&] { committed_style = document.style_computer().compute_style_for_animation_commit(read, element, effects.span()); };
        using Commit = decltype(commit);
        RustFFI::animations_document_animations_at_times_observed_ahead(&document.document_animations(), &commit, [](void* context) { (*static_cast<Commit*>(context))(); });
        VERIFY(committed_style);
        auto custom_properties = element.custom_property_data();
        if (custom_properties && element.custom_property_data_is_animation_overlay())
            custom_properties = custom_properties->parent();
        for (auto const& property : targeted_properties) {
            if (property.is_custom_property()) {
                RefPtr<CSS::StyleValue const> value;
                if (auto const* animated_value = CSS::ComputedValuesFFI::rust_animation_working_set_animated_custom_property(committed_style.ptr(), property.name().raw_identity()))
                    value = CSS::wrap_computed_longhand_slot(animated_value);
                else if (custom_properties) {
                    if (auto base_value = custom_properties->get(property.name()); base_value.has_value())
                        value = base_value->value;
                }
                if (!value) {
                    if (auto registration = document.get_registered_custom_property(property.name()); registration.has_value() && registration->initial_value)
                        value = CSS::compute_registered_custom_property_initial_value(document, *registration);
                }
                if (value)
                    declared_custom_properties.set(property.name(), { .property_id = CSS::PropertyID::Custom, .value = value.release_nonnull() });
            } else {
                auto value = CSS::wrap_computed_longhand_slot(CSS::ComputedValuesFFI::rust_animation_working_set_effective_value(committed_style.ptr(), to_underlying(property.id())));
                declared_properties.append({ .property_id = property.id(), .value = CSS::unscaled_by_zoom(property.id(), move(value), computed_style->effective_zoom()) });
            }
        }
    }

    // 3. Let inline style be the result of getting the CSS declaration block corresponding to target's style
    //    attribute. If target does not have a style attribute, let inline style be a new empty CSS declaration block
    //    with the owner node set to target.
    auto inline_style = target->style();
    // 5.5. Set a CSS declaration of property for effect value in inline style.
    // 6. Update style attribute for inline style.
    inline_style->set_properties({ move(declared_properties), move(declared_custom_properties) });
    return CommitStylesResult::Committed;
}

// NB: What the reflection of the keyframes of a CSS animation or transition asks of the style of its target.
extern "C" WEB_API bool web_animation_compute_css_keyframe_values(DOM::Element* target, bool has_pseudo_element, u8 pseudo_element, CSS::ComputedValuesFFI::FfiReflectedKeyframeProperty const* properties, size_t property_count, size_t keyframe_count, CSS::ComputedValuesFFI::FfiStyleSheetResourceContext const* resource_context, void* context, CSS::StyleComputer::CSSKeyframeValueCallback emit);
extern "C" WEB_API double web_animation_effective_zoom_of_target(DOM::Element* target, bool has_pseudo_element, u8 pseudo_element);

extern "C" WEB_API bool web_animation_compute_css_keyframe_values(DOM::Element* target, bool has_pseudo_element, u8 pseudo_element, CSS::ComputedValuesFFI::FfiReflectedKeyframeProperty const* properties, size_t property_count, size_t keyframe_count, CSS::ComputedValuesFFI::FfiStyleSheetResourceContext const* resource_context, void* context, CSS::StyleComputer::CSSKeyframeValueCallback emit)
{
    DOM::AbstractElement abstract_target { *target, has_pseudo_element ? static_cast<CSS::PseudoElement>(pseudo_element) : Optional<CSS::PseudoElement> {} };
    if (!abstract_target.installed_style())
        return false;
    target->document().style_computer().compute_css_keyframe_values(abstract_target, { properties, property_count }, keyframe_count, *resource_context, context, emit);
    return true;
}

extern "C" WEB_API double web_animation_effective_zoom_of_target(DOM::Element* target, bool has_pseudo_element, u8 pseudo_element)
{
    DOM::AbstractElement abstract_target { *target, has_pseudo_element ? static_cast<CSS::PseudoElement>(pseudo_element) : Optional<CSS::PseudoElement> {} };
    if (auto style = abstract_target.computed_style())
        return style->effective_zoom();
    return 1;
}

// NB: What the timeline records ask of the document a timeline is associated with.
extern "C" WEB_API void web_animation_note_rendering_trace_event(u8 const* event, size_t length);

extern "C" WEB_API void web_animation_note_rendering_trace_event(u8 const* event, size_t length)
{
    HTML::note_rendering_trace_event(StringView { reinterpret_cast<char const*>(event), length });
}

}

extern "C" WEB_API bool ladybird_animations_document_is_active(void* document);

extern "C" WEB_API bool ladybird_animations_document_is_active(void* document)
{
    return static_cast<Web::DOM::Document const*>(document)->is_active();
}
