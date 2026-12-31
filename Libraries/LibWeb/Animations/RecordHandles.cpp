/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/RootVector.h>
#include <LibWeb/Animations/RecordHandles.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>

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

void web_animation_keep_alive_in(void* root_vector, RustFFI::AnimationCell const* animation)
{
    static_cast<GC::RootVector<AnimationRef>*>(root_vector)->append(AnimationRef { *animation });
}

void web_animation_in_execution_context(void*, RustFFI::AnimationCell const* animation, void (*run)(void*), void* run_context)
{
    HTML::TemporaryExecutionContext execution_context { relevant_settings_object_of(AnimationRef { *animation }) };
    run(run_context);
}

void web_animation_with_root_vector(void* context, void (*run)(void*, void*))
{
    GC::RootVector<AnimationRef> root_vector;
    run(context, &root_vector);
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
    RustFFI::animations_effect_invalidate(&effect->record());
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
                RustFFI::animations_document_note_throttled_animation_style_update(&target->document());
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
        auto* target = EffectRef { *effect.effect }.target();
        if (!target)
            return;
        HTML::main_thread_event_loop().observe_intersections_in_layout_in_flight_of(target->document());
        RustFFI::animations_effect_recompute_style(target, effect.effect);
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

// Declared in Rust/src/animations.
RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document*);
bool web_animation_document_is_in_hidden_navigable(DOM::Document*);
void web_animation_request_rendering_update(DOM::Document*);
void web_animation_schedule_wakeup(DOM::Document*, double delay_ms);
RustFFI::FfiDocumentClock web_animation_document_clock(DOM::Document*);
void web_animation_prepare_to_take_frame_in(DOM::Document*);
}

RustFFI::DocumentAnimations* web_animation_document_animations(DOM::Document* document)
{
    return &document->document_animations();
}

bool web_animation_document_is_in_hidden_navigable(DOM::Document* document)
{
    auto navigable = document->navigable();
    return navigable && navigable->has_inclusive_ancestor_with_visibility_hidden();
}

void web_animation_request_rendering_update(DOM::Document* document)
{
    set_rendering_pending(*document, RenderingPendingReason::NeedsRenderingUpdate, 1);
    document->page().client().request_frame_for(*document);
}

void web_animation_schedule_wakeup(DOM::Document* document, double delay_ms)
{
    document->schedule_compositor_animation_wakeup(delay_ms);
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
        .navigation_start_time = HighResolutionTime::relative_high_resolution_time(document->load_timing_info().navigation_start_time, settings),
    };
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
