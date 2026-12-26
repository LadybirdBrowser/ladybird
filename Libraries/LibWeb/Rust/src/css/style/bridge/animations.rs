/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::css::computed_values::StyleGroups;
use crate::css::style::pipeline::Record;
use crate::css::style_compute::{AnimationWorkingSet, FfiEffectiveColorSchemeInput};
use smallvec::SmallVec;
use std::sync::Arc;

/// Publish already bound immutable selector inputs, after all host interning has finished.
pub(crate) fn publish_style_rule(
    engine: &mut StyleEngine,
    sheet: u32,
    before_rule: u32,
    compiled: &SelectorListRef,
    bound_scope: &BoundScopeChain,
) -> u32 {
    if sheet == 0 || compiled.is_empty() {
        return 0;
    }
    let before = match before_rule {
        0 => None,
        id => Some(RuleID(id - 1)),
    };
    let rule = engine.add_style_rule_in_scope(SheetID(sheet - 1), before, compiled, Some(bound_scope));
    rule.0 + 1
}

/// Replace selectors using immutable compilation inputs, preserving rule identity.
pub(crate) fn publish_style_rule_selectors(
    engine: &mut StyleEngine,
    rule: u32,
    compiled: &SelectorListRef,
    bound_scope: &BoundScopeChain,
) {
    if rule == 0 || compiled.is_empty() {
        return;
    }
    engine.replace_style_rule_selectors(RuleID(rule - 1), compiled, Some(bound_scope));
}

pub(crate) fn animation_working_set_changes_installed_style(
    working_set: &AnimationWorkingSet,
    installed: &std::sync::Arc<crate::css::style::pipeline::Record>,
) -> bool {
    let installed = crate::css::style::StyleRecordView::of_host_record(installed);
    crate::css::style::style_invalidation::animation_overlay_changed(
        installed.longhands(),
        installed.animated_overlay,
        working_set.overlay(),
    )
}

pub(crate) struct AnimationOverlayPublicationInput<'a> {
    pub(crate) style_node: Option<StyleNodeID>,
    pub(crate) pseudo_kind: u8,
    /// The record the element installed, which the overlay was sampled on and composes over.
    pub(crate) style_record: u64,
    /// The working set the overlay was sampled in, whose overlay publishes as none where it animates nothing, which
    /// releases the target's overlay record.
    pub(crate) working_set: &'a AnimationWorkingSet,
    pub(crate) is_document_element: bool,
}

/// What publishing an element's sampled animation overlay answers: what replacing the installed record with it damages,
/// and the record the target holds now, which is missing where the engine holds no record the overlay was sampled on.
#[derive(Default)]
pub(crate) struct AnimationOverlayPublication {
    pub(crate) invalidation: FfiAnimationInvalidation,
    pub(crate) record: Option<std::sync::Arc<crate::css::style::pipeline::Record>>,
}

/// Whether the engine assigns a record to the pseudo-element `pseudo_kind` of `node`'s element, for its animations to
/// compose over. It assigns none to a pseudo-element that is not rendered, whose record a read of its style alone
/// holds.
pub(crate) fn assigns_pseudo_element_record(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    node: StyleNodeID,
    pseudo_kind: u8,
) -> bool {
    with_engine(read, host, |engine| {
        engine
            .computed_group_sets
            .holds_an_installed_record(crate::css::style::computed::ComputedStyleTarget::new(node, pseudo_kind))
    })
}

/// What composing the sampled animation overlay of one element over its record gave.
struct OverlayComposition<'a> {
    old_record: Arc<Record>,
    working_set: &'a AnimationWorkingSet,
    used_color_scheme: u8,
    is_document_element: bool,
    is_svg_graphics_element: bool,
    groups: StyleGroups,
    rebuilt_every_group: bool,
    invalidation: FfiAnimationInvalidation,
}

impl OverlayComposition<'_> {
    /// Whether composing the overlay of `working_set` over `old_record` gives the same.
    fn applies_to(
        &self,
        old_record: &Arc<Record>,
        working_set: &AnimationWorkingSet,
        used_color_scheme: u8,
        is_document_element: bool,
        is_svg_graphics_element: bool,
    ) -> bool {
        Arc::ptr_eq(&self.old_record, old_record)
            && Arc::ptr_eq(self.working_set.record(), working_set.record())
            && self.working_set.display_before_box_type_transformation()
                == working_set.display_before_box_type_transformation()
            && self.used_color_scheme == used_color_scheme
            && self.is_document_element == is_document_element
            && self.is_svg_graphics_element == is_svg_graphics_element
            && match (self.working_set.overlay(), working_set.overlay()) {
                (Some(overlay), Some(other)) => overlay.shows_same_values_as(other),
                (None, None) => true,
                _ => false,
            }
    }
}

/// How many different compositions of a batch of elements are remembered.
const RECENT_COMPOSITION_COUNT: usize = 4;

/// The last different compositions of a batch of elements.
///
/// OPTIMIZATION: The items of a list often have the same style and start the same transitions together. Those that show
///               the same values over the same record share one composition, and the memory of its groups.
#[derive(Default)]
struct RecentCompositions<'a>(SmallVec<[OverlayComposition<'a>; RECENT_COMPOSITION_COUNT]>);

impl<'a> RecentCompositions<'a> {
    /// Remembers `composition` in place of the oldest one, and answers it.
    fn remember(&mut self, composition: OverlayComposition<'a>) -> &OverlayComposition<'a> {
        if self.0.len() == RECENT_COMPOSITION_COUNT {
            self.0.remove(0);
        }
        self.0.push(composition);
        self.0.last().expect("a composition was just added")
    }
}

/// Composes each element's sampled animation overlay over the record it installed, rebuilding only the groups the
/// overlay writes (see `RetainedState::build_animation_overlay_payloads`), compares it with that record, and publishes
/// it as the target's record, answering for each of `inputs` in order: every element in one call of the engine. An
/// element whose overlay rebuilds the font group is published again in a call of its own: resolving the animated font
/// may read the engine, so it is resolved between the two.
pub(crate) fn publish_sampled_animation_overlays_in_engine(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    color_scheme_input: &FfiEffectiveColorSchemeInput,
    inputs: &[AnimationOverlayPublicationInput<'_>],
) -> Vec<AnimationOverlayPublication> {
    let mut publications: Vec<_> = with_engine(read, host, |engine| {
        let mut recent = RecentCompositions::default();
        inputs
            .iter()
            .map(|input| {
                publish_sampled_animation_overlay(engine, input, color_scheme_input, None, &mut recent)
                    .unwrap_or_default()
            })
            .collect()
    });
    for (input, publication) in inputs.iter().zip(&mut publications) {
        if publication.record.is_none() {
            // A publication the first call could not make, for want of the font or of a record, is tried again with
            // the font the document's font resolver resolves for the animated style.
            *publication = with_engine(read, host, |engine| {
                let font = input.style_node.and_then(|node| {
                    engine.animated_font_group_inputs(
                        node,
                        crate::css::style::ViewLonghands::of_record(input.working_set.record()),
                        input.working_set.overlay()?,
                    )
                });
                let mut recent = RecentCompositions::default();
                publish_sampled_animation_overlay(engine, input, color_scheme_input, font.as_ref(), &mut recent)
            })
            .unwrap_or_default();
        }
    }
    publications
}

/// [`publish_sampled_animation_overlays_in_engine`]'s call of `engine` for one element, which answers `Err` where it
/// needs the animated font, `font`, it was not given.
fn publish_sampled_animation_overlay<'a>(
    engine: &mut StyleEngine,
    input: &AnimationOverlayPublicationInput<'a>,
    color_scheme_input: &FfiEffectiveColorSchemeInput,
    font: Option<&crate::css::table_group_builder::FfiFontGroupBuildInputs>,
    recent: &mut RecentCompositions<'a>,
) -> Result<AnimationOverlayPublication, crate::css::style::engine_sample::NeedsHostFont> {
    use crate::css::table_group_builder::group_index;

    let Some(node) = input.style_node else {
        return Ok(AnimationOverlayPublication::default());
    };
    let Some(installed_style_record) = crate::css::style::computed::FinalStyleRecordID::from_raw(input.style_record)
    else {
        return Ok(AnimationOverlayPublication::default());
    };
    // NB: style styles an element-backed pseudo-element as the element of the shadow tree that
    //     backs it, so the animations of the pseudo-element compose over that element's record.
    let (node, pseudo_kind) = match input.pseudo_kind {
        kind @ FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND..=LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND => {
            let element = crate::css::cascaded_properties::NO_PSEUDO_ELEMENT;
            let backing = engine
                .backing_elements(node, 1 << kind)
                .find(|&backing| {
                    engine.computed_group_sets.assigned_final_style_record(
                        crate::css::style::computed::ComputedStyleTarget::new(backing, element),
                    ) == Some(installed_style_record)
                })
                .expect(
                    "the engine assigns the record an element-backed pseudo-element installed to its backing element",
                );
            (backing, element)
        }
        kind => (node, kind),
    };
    let working_set = input.working_set;
    let overlay = working_set.overlay();
    let overlay_pointer = overlay.map_or(std::ptr::null(), std::ptr::from_ref);
    let Some(old_record) = engine.computed_group_sets.host_record(input.style_record).cloned() else {
        return Ok(AnimationOverlayPublication::default());
    };
    let used_color_scheme = working_set.used_color_scheme(color_scheme_input);
    let is_svg_graphics_element = engine.is_svg_graphics_element(node);
    let known = recent.0.iter().position(|composition| {
        composition.applies_to(
            &old_record,
            working_set,
            used_color_scheme,
            input.is_document_element,
            is_svg_graphics_element,
        )
    });
    let composition = match known {
        Some(index) => &recent.0[index],
        None => {
            let old_view = crate::css::style::StyleRecordView::of_host_record(&old_record);
            let mut payloads = [std::ptr::null(); group_index::COUNT];
            let rebuilt = engine.build_animation_overlay_payloads(
                old_view,
                crate::css::style::ViewLonghands::of_record(working_set.record()),
                overlay,
                used_color_scheme,
                working_set.display_before_box_type_transformation(),
                font,
                &mut payloads,
            )?;
            // SAFETY: The rebuild wrote a live payload of each group.
            let groups = unsafe { StyleGroups::retained(&payloads, rebuilt.bits) };
            crate::css::style::engine_sample::release_rebuilt_overlay_payloads(&payloads, rebuilt.groups);
            // Compared before the publication, which may release the installed record: nothing else keeps a
            // pseudo-element's.
            let invalidation = engine.compare_animation_overlay(
                old_view,
                overlay_pointer,
                &groups,
                input.is_document_element,
                is_svg_graphics_element,
            );
            recent.remember(OverlayComposition {
                old_record,
                working_set,
                used_color_scheme,
                is_document_element: input.is_document_element,
                is_svg_graphics_element,
                groups,
                rebuilt_every_group: rebuilt.every_group,
                invalidation,
            })
        }
    };
    let (rebuilt_every_group, invalidation) = (composition.rebuilt_every_group, composition.invalidation);
    let animation_overlay_identity = working_set.overlay_identity();
    let (animated_overlay, overlay_payloads) = match animation_overlay_identity {
        0 => (std::ptr::null(), None),
        _ => (overlay_pointer, Some(&composition.groups)),
    };
    // NB: The engine assigns every pseudo-element it styles the record it installed, so a target it holds no
    //     assignment for has no style to compose over.
    let Some(publication) = engine.publish_animation_overlay_impl(
        crate::css::style::computed::ComputedStyleTarget::new(node, pseudo_kind),
        animation_overlay_identity,
        HostShared::new(animated_overlay),
        overlay_payloads,
    ) else {
        return Ok(AnimationOverlayPublication::default());
    };
    // NB: Compositions read the root font, which this may have changed.
    if input.is_document_element {
        recent.0.clear();
    }
    engine
        .retained
        .live_counters
        .note_animated_sample(node, rebuilt_every_group);
    Ok(AnimationOverlayPublication {
        invalidation,
        record: engine
            .computed_group_sets
            .host_record(publication.style_record.raw())
            .cloned(),
    })
}
