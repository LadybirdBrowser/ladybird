/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the engine needs to sample an element's animations from its own records and the document's
//! published inputs, rather than from the host's working set.

use super::bridge::element_adjustment_fact;
use super::computed::{StyleRecordView, ViewLonghands};
use super::pipeline::compute::RootFontInputs;
use super::tree::{StyleNodeID, TreeScopeID};
use super::{RetainedState, bridge};
use crate::css::animated_overlay::AnimatedOverlay;
use crate::css::color_resolution::{ColorResolutionInput, Rgba, to_color};
use crate::css::computed_longhand_table::FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS;
use crate::css::computed_value_types::{FontValues, MiscInteractionValues, RetainedWillChangePropertyList};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::computed_values::{GroupShares, StyleGroups, patch_group_payload};
use crate::css::css_pixels::CssPixels;
use crate::css::media_features::FfiViewportSize;
use crate::css::property_metadata::property_id as prop;
use crate::css::style_compute::{
    AnimationSampleInput, FfiAnimationLengthContexts, FfiEffectiveColorSchemeInput, FfiFontMetrics,
    FfiLengthResolutionContext, FfiStyleComputationEnvironment, HostSampledEffects, keyword, px_length_unit,
    working_set_current_color,
};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::table_group_builder::{FfiFontGroupBuildInputs, group_index};

/// One record's font, as a length resolves against it.
pub(crate) struct RecordFont {
    metrics: FfiFontMetrics,
    depends_on_viewport_metrics: bool,
    inline_axis_is_horizontal: bool,
}

impl RecordFont {
    fn of(view: &super::StyleRecordView<'_>) -> Self {
        let font = unsafe { view.payloads[group_index::FONT].cast::<FontValues>().deref() };
        Self {
            metrics: crate::css::style_compute::font_metrics_of(font),
            depends_on_viewport_metrics: view.dependency_flags & FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS != 0,
            inline_axis_is_horizontal: view.payloads.inherited_bits().writing_mode()
                == crate::css::css_enums::writing_mode::HORIZONTAL_TB,
        }
    }
}

impl RetainedState {
    /// The record the host holds for the element `node`, as the engine notes it.
    fn held_record(&self, node: StyleNodeID) -> Option<&std::sync::Arc<super::pipeline::Record>> {
        self.held_style_records.get(node)
    }

    /// The record the host holds for one of the pseudo-elements of the element `node`, by its kind.
    fn held_pseudo_record(&self, node: StyleNodeID, kind: u8) -> Option<&std::sync::Arc<super::pipeline::Record>> {
        let target = super::pipeline::PseudoElementTarget::of_kind(kind);
        let held = self.held_pseudo_style_records.get(&node)?;
        let &(_, record) = held.iter().find(|&&(held_target, _)| held_target == target)?;
        self.computed_group_sets.host_record(record)
    }

    /// What lengths resolve against as the style the host holds for an element or pseudo-element computes them, but for
    /// its query containers, and the used color scheme of that style. The host names the viewport, which it can change
    /// between the passes that the document inputs are published for.
    pub(crate) fn held_length_resolution_context_and_color_scheme(
        &self,
        node: StyleNodeID,
        pseudo_kind: Option<u8>,
        viewport: FfiViewportSize,
    ) -> Option<(FfiLengthResolutionContext, u8)> {
        let record = match pseudo_kind {
            Some(kind) => self.held_pseudo_record(node, kind),
            None => self.held_record(node),
        }?;
        let view = super::StyleRecordView::of_host_record(record);
        let font = RecordFont::of(&view);
        let length = FfiLengthResolutionContext::new(
            (viewport.width, viewport.height),
            (font.metrics, font.depends_on_viewport_metrics),
            self.root_font_metrics(),
            font.inline_axis_is_horizontal,
        );
        let color_scheme = ComputedValuesView::of(view.payloads).inherited_ui().color_scheme;
        Some((length, color_scheme))
    }

    /// What a `rem` resolves against: the font of the record the host holds for the document element as it is now,
    /// which the document's fonts only describe as of the last transaction.
    pub(super) fn root_font(&self) -> RootFontInputs {
        self.held_root_font
            .map_or(self.document_fonts.root, |(document_element, held)| {
                self.held_record(document_element).map_or(held, |record| {
                    let view = StyleRecordView::of_host_record(record);
                    RootFontInputs::from_payloads(view.payloads, view.dependency_flags)
                })
            })
    }

    /// https://drafts.csswg.org/css-viewport/#effective-zoom
    /// The effective zoom of the document element, which the font a `rem` resolves against is zoomed by.
    pub(crate) fn root_effective_zoom(&self) -> f64 {
        self.root_font().effective_zoom()
    }

    /// The metrics of the font a `rem` resolves against, and whether it reads the viewport.
    fn root_font_metrics(&self) -> (FfiFontMetrics, bool) {
        self.root_font().font_metrics()
    }

    /// The three length-resolution contexts a sample of an element's animations computes keyframe
    /// values in over `record`, the record the host holds for it: the font context, which
    /// reads the record its inheritance parent holds; the line-height context, the element's own
    /// font with the line height it inherits; and the one everything else resolves against, the
    /// element's own font. A sample the host asks for reads the font of its working set, `working_set_font`, in place
    /// of the record's, and the initial line height where no parent gives one, as the host's contexts did.
    pub(crate) fn animation_sample_length_contexts(
        &self,
        node: StyleNodeID,
        pseudo_kind: Option<u8>,
        record: &std::sync::Arc<super::pipeline::Record>,
        working_set_font: Option<RecordFont>,
    ) -> FfiAnimationLengthContexts {
        let inputs = &self.document_style_computation_inputs;
        let host_basis = working_set_font.is_some();
        let own = working_set_font.unwrap_or_else(|| RecordFont::of(&super::StyleRecordView::of_host_record(record)));
        let initial_line_height = if host_basis {
            self.document_fonts.initial.line_height
        } else {
            0.0
        };
        // A pseudo-element inherits from its originating element.
        let parent = match pseudo_kind {
            Some(_) => Some(node),
            None => self.projection.inheritance_parent(node),
        };
        let parent_font = parent
            .and_then(|parent| self.held_record(parent))
            .map(|record| RecordFont::of(&super::StyleRecordView::of_host_record(record)));
        let is_document_element =
            self.projection.adjustment_facts(node) & element_adjustment_fact::IS_DOCUMENT_ELEMENT != 0;
        let document_root = self.root_font_metrics();
        let own_font = (own.metrics, own.depends_on_viewport_metrics);
        let length_context = |font, root| {
            FfiLengthResolutionContext::new(inputs.viewport_size(), font, root, own.inline_axis_is_horizontal)
        };

        // The font context is the parent's own, or the document's initial font's where there is no
        // parent to read.
        let initial = (
            FfiFontMetrics {
                line_height: initial_line_height,
                ..self.document_fonts.initial
            },
            false,
        );
        let font = match &parent_font {
            Some(parent_font) => length_context(
                (parent_font.metrics, parent_font.depends_on_viewport_metrics),
                document_root,
            ),
            None => length_context(initial, initial),
        };

        // The line-height context is the element's own font with the line height it inherits, and a
        // `rem` on the document element names its own font.
        let line_height_font = (
            FfiFontMetrics {
                line_height: parent_font
                    .as_ref()
                    .map_or(initial_line_height, |parent_font| parent_font.metrics.line_height),
                ..own.metrics
            },
            own.depends_on_viewport_metrics,
        );
        let line_height = length_context(
            line_height_font,
            if is_document_element && (pseudo_kind.is_none() || !host_basis) {
                line_height_font
            } else {
                document_root
            },
        );

        let remaining = length_context(
            own_font,
            if is_document_element && pseudo_kind.is_none() {
                own_font
            } else {
                document_root
            },
        );
        FfiAnimationLengthContexts {
            font,
            line_height,
            remaining,
        }
    }

    /// The contexts of [`Self::animation_sample_length_contexts`], with the container bases `unit_mask` asks for, which
    /// the engine keeps for the host as what the sample read of the element's query containers.
    pub(crate) fn animation_sample_length_contexts_with_container_bases(
        &mut self,
        node: StyleNodeID,
        pseudo_kind: Option<u8>,
        record: &std::sync::Arc<super::pipeline::Record>,
        working_set_font: RecordFont,
        unit_mask: u8,
    ) -> FfiAnimationLengthContexts {
        let mut contexts = self.animation_sample_length_contexts(node, pseudo_kind, record, Some(working_set_font));
        if unit_mask != 0 {
            let bases = self.container_unit_bases(node, pseudo_kind.is_some());
            for context in [&mut contexts.font, &mut contexts.line_height, &mut contexts.remaining] {
                bases.apply_to(context);
            }
            let inline_axis_is_horizontal = contexts.remaining.subject_inline_axis_is_horizontal;
            let axes = crate::css::style_compute::container_relative_axes_read(unit_mask, inline_axis_is_horizontal);
            self.note_length_reads_for_host(node, axes, pseudo_kind.is_some(), false);
        }
        contexts
    }

    /// What a transition on an element resolves its lengths against: the font of `record`, the
    /// record the element has installed, a sampled animated font included, the root's font and the
    /// viewport. A mirror of the host's computation context for `color` over that record.
    pub(crate) fn transition_length_resolution_context(
        &self,
        record: &std::sync::Arc<super::pipeline::Record>,
    ) -> FfiLengthResolutionContext {
        let record = RecordFont::of(&super::StyleRecordView::of_host_record(record));
        FfiLengthResolutionContext::new(
            self.document_style_computation_inputs.viewport_size(),
            (record.metrics, record.depends_on_viewport_metrics),
            self.root_font_metrics(),
            record.inline_axis_is_horizontal,
        )
    }

    /// Compose an element's sampled animation overlay into the payloads of its overlay record,
    /// over `style_record`, the record it was sampled on: the groups a value of the overlay lives
    /// in, and the groups that read an animated `color`, are rebuilt from `table` with the overlay
    /// applied, and every other group is the base record's. Writes every group's payload to
    /// `payloads` and answers which ones it rebuilt, each of which the caller owns a reference to,
    /// or `None` where the engine holds no such record.
    ///
    /// `font` is the platform font of the animated style, which a rebuilt font group needs: without
    /// it, such a build answers `Err` and rebuilds nothing. The
    /// overlay is adjusted already, as the sample's animated box-type finalization leaves it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_animation_overlay_payloads(
        &self,
        view: StyleRecordView<'_>,
        longhands: ViewLonghands<'_>,
        overlay: Option<&AnimatedOverlay>,
        used_color_scheme: u8,
        display_before_box_type_transformation_raw: u32,
        font: Option<&FfiFontGroupBuildInputs>,
        payloads: &mut [*const std::ffi::c_void; group_index::COUNT],
    ) -> Result<RebuiltOverlayGroups, NeedsHostFont> {
        payloads.copy_from_slice(&view.base_payloads.pointers());
        // An overlay with no sampled values or additional properties to treat as included in will-change leaves the
        // base as it is: publishing it releases the element's overlay record.
        let Some(overlay) = overlay.filter(|overlay| !overlay.is_empty()) else {
            return Ok(RebuiltOverlayGroups {
                groups: 0,
                every_group: true,
                bits: view.base_payloads.style_bits(),
            });
        };
        // A value no group is known to hold rebuilds every group.
        let named_groups = overlay.entries().iter().try_fold(0u32, |groups, entry| {
            // NB: A value the inherited bits hold is in no group: the sample holds it beside them.
            if crate::css::computed_values::StyleBitField::of(entry.property).is_some() {
                return Some(groups);
            }
            let group = crate::css::property_metadata::property_style_group_index(entry.property)?;
            let readers = match entry.property {
                prop::COLOR => longhands.current_color_groups(),
                // NB: Percentages in letter-spacing and word-spacing are of the font size.
                prop::FONT_SIZE
                    if [prop::LETTER_SPACING, prop::WORD_SPACING].iter().any(|&spacing| {
                        matches!(
                            longhands.effective_value(Some(overlay), spacing).optional_data(),
                            Some(StyleValueData::Percentage { .. } | StyleValueData::Calculated { .. })
                        )
                    }) =>
                {
                    1 << group_index::INHERITED_TEXT
                }
                _ => 0,
            };
            Some(groups | 1 << group | readers)
        });
        let rebuilds_every_group = named_groups.is_none();
        let mut groups = named_groups.unwrap_or((1 << group_index::COUNT) - 1);
        // The surround group duplicates `position-anchor` for layout, so rebuilding the anchor
        // group refreshes it too.
        if groups & (1 << group_index::ANCHOR) != 0 {
            groups |= 1 << group_index::SURROUND;
        }
        // The misc layout group holds which margins the user agent's style sheet sets, which an animated margin
        // overrides.
        if longhands.user_agent_margin_sides() != 0
            && overlay
                .entries()
                .iter()
                .any(|entry| crate::css::table_group_builder::is_margin_longhand(entry.property))
        {
            groups |= 1 << group_index::MISC_LAYOUT;
        }

        let mut rebuilt = [std::ptr::null(); group_index::COUNT];
        let source = crate::css::table_group_builder::LonghandSource::Longhands {
            longhands,
            animated_overlay: Some(overlay),
        };
        let transform = group_index::TRANSFORM;
        if groups == 1 << transform
            && longhands.same_record_as(view.longhands())
            && overlay.entries().iter().all(|entry| {
                matches!(
                    entry.property,
                    prop::TRANSFORM | prop::TRANSLATE | prop::ROTATE | prop::SCALE
                )
            })
        {
            // OPTIMIZATION: Only the transform functions changed. Reuse the base record's
            //               origins, perspective and motion path without resolving fonts or colors.
            // SAFETY: We copied the base record's live transform payload above.
            rebuilt[transform] = unsafe {
                patch_group_payload(
                    transform,
                    payloads[transform],
                    |values| crate::css::table_group_builder::fill_transform_functions(&source, values),
                    GroupShares::new(&self.process_style.default_groups, transform, None),
                )
            };
        } else {
            // Resolve colors against the animated font if the sample rebuilds the font group.
            let record = RecordFont::of(&view);
            let rebuilds_font = groups & (1 << group_index::FONT) != 0;
            if rebuilds_font && font.is_none() {
                return Err(NeedsHostFont);
            }
            let font_inputs = font.filter(|_| rebuilds_font);
            let own_font = match font_inputs {
                Some(font) => built_font_metrics(font),
                None => record.metrics,
            };
            let length = FfiLengthResolutionContext::new(
                self.document_style_computation_inputs.viewport_size(),
                (own_font, record.depends_on_viewport_metrics),
                self.root_font_metrics(),
                record.inline_axis_is_horizontal,
            );
            // The element's own color resolves first, since every other group resolves `currentcolor`
            // against it.
            let color_data = longhands.effective_value(Some(overlay), prop::COLOR).optional_data();
            let color = color_data
                .and_then(|color| {
                    to_color(
                        color,
                        &ColorResolutionInput {
                            scheme: Some(used_color_scheme),
                            current_color: Some(Rgba::BLACK),
                            current_color_value: color_data,
                            length: Some(&length),
                            channels: None,
                        },
                    )
                })
                .unwrap_or(Rgba::BLACK);
            let color_input = ColorResolutionInput {
                scheme: Some(used_color_scheme),
                current_color: Some(color),
                current_color_value: color_data,
                length: Some(&length),
                channels: None,
            };
            let build_inputs = crate::css::table_group_builder::GroupBuildInputs {
                color_input: &color_input,
                used_color_scheme,
                box_display_before_transformation_raw: display_before_box_type_transformation_raw,
                font: font_inputs,
                defaults: &self.process_style.default_groups,
            };
            // OPTIMIZATION: Where `color` is all the overlay changes of the inherited text group, only the colors in the
            //               group can differ from those of the base record's. Patch them into a copy of that group.
            let text = group_index::INHERITED_TEXT;
            let patches_text_colors = groups & (1 << text) != 0
                && !rebuilds_every_group
                && !rebuilds_font
                && longhands.same_record_as(view.longhands())
                && overlay.entries().iter().all(|entry| {
                    entry.property == prop::COLOR
                        || crate::css::property_metadata::property_style_group_index(entry.property).map(usize::from)
                            != Some(text)
                });
            let built_groups = if patches_text_colors {
                groups & !(1 << text)
            } else {
                groups
            };
            unsafe {
                crate::css::table_group_builder::build_group_payloads(
                    &source,
                    built_groups,
                    &build_inputs,
                    &mut rebuilt,
                );
            }
            if patches_text_colors {
                // SAFETY: We copied the base record's live inherited text payload above.
                rebuilt[text] = unsafe {
                    patch_group_payload(
                        text,
                        payloads[text],
                        |values| {
                            crate::css::table_group_builder::fill_inherited_text_colors(&source, &color_input, values);
                        },
                        GroupShares::new(&self.process_style.default_groups, text, None),
                    )
                };
            }
        }
        // A sample may add a will-change hint without changing any interaction longhand.
        // In that case keep the base group's scrolling, snapping and selection values.
        // When an interaction longhand changed, the builder above already put the hints
        // in the new group.
        let interaction = group_index::MISC_INTERACTION;
        if !overlay.implicit_will_change.is_empty() && groups & (1 << interaction) == 0 {
            // SAFETY: The view keeps the base interaction payload live for the patch.
            rebuilt[interaction] = unsafe {
                patch_group_payload(
                    interaction,
                    payloads[interaction],
                    |values: &mut MiscInteractionValues| {
                        values.implicit_will_change =
                            RetainedWillChangePropertyList::from_vec(overlay.implicit_will_change.clone());
                    },
                    GroupShares::new(&self.process_style.default_groups, interaction, None),
                )
            };
            groups |= 1 << interaction;
        }
        let mut rebuilt_groups = 0;
        for (group, payload) in rebuilt.into_iter().enumerate() {
            if groups & (1 << group) != 0 && !payload.is_null() {
                payloads[group] = payload;
                rebuilt_groups |= 1 << group;
            }
        }
        Ok(RebuiltOverlayGroups {
            groups: rebuilt_groups,
            every_group: rebuilds_every_group,
            bits: source.style_bits(),
        })
    }
}

/// A sample of an element's animations that needs what only the host has: a container's size, an
/// adjustment of what the element's own style says, or a change beyond the element's box.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NeedsHost;

/// The longhands an animated value of moves an adjustment the host makes after it samples, for any element.
const POST_COMPUTE_ADJUSTED_LONGHANDS: [u16; 6] = [
    prop::DISPLAY,
    prop::POSITION,
    prop::FLOAT,
    prop::OVERFLOW_X,
    prop::OVERFLOW_Y,
    prop::TEXT_ALIGN,
];

/// Whether an animated value of `property` moves an adjustment the host makes after it samples, for an element with the
/// adjustment `facts`: the line height only of an element that keeps one of its own.
/// Pushes the longhands `property`, a property a keyframe declares, stands for that `keeps` keeps onto `properties`
/// once each: the property itself where it is a longhand, or what it expands to where it is a shorthand.
fn push_longhands(property: u16, keeps: &impl Fn(u16) -> bool, properties: &mut smallvec::SmallVec<[u16; 2]>) {
    use crate::css::property_metadata::{
        FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, longhands_for_shorthand, property_is_shorthand,
    };
    if property_is_shorthand(property) {
        for &longhand in longhands_for_shorthand(property) {
            push_longhands(longhand, keeps, properties);
        }
    } else if (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property)
        && keeps(property)
        && !properties.contains(&property)
    {
        properties.push(property);
    }
}

fn post_compute_adjusts(property: u16, facts: u32) -> bool {
    use element_adjustment_fact::{CHECK_INPUT_LINE_HEIGHT, FORCE_LINE_HEIGHT_NORMAL};
    match property {
        prop::APPEARANCE => facts & FORCE_LINE_HEIGHT_NORMAL != 0,
        prop::LINE_HEIGHT => facts & (FORCE_LINE_HEIGHT_NORMAL | CHECK_INPUT_LINE_HEIGHT) != 0,
        _ => POST_COMPUTE_ADJUSTED_LONGHANDS.contains(&property),
    }
}

// Only the host can publish a change of anchor names or of the scope that limits them.
fn keeps_anchor_names(old: Option<&StyleGroups>, new: &StyleGroups) -> bool {
    fn names_and_scope(groups: &StyleGroups) -> (&[usize], bool, &[usize]) {
        let values = ComputedValuesView::of(groups).anchor();
        (
            values.anchor_names.raws(),
            values.anchor_scope_all,
            values.anchor_scope_names.raws(),
        )
    }
    old.map_or((&[][..], false, &[][..]), names_and_scope) == names_and_scope(new)
}

/// The overlay a sample writes, which the host's working set would hold.
impl super::StyleEngine {
    /// Samples the animations of the element `node` names over `record`, the record the host installed
    /// for it, with their timelines at `samples`, and composes them into a record no element holds,
    /// pinned for a box: what the element's box shows at that time, which no script reads. Reads only
    /// what the engine holds, so it runs wherever the engine is. `transform_reference_box` is the box a
    /// transform interpolates against, where the element has one.
    pub(crate) fn sample_at(
        &mut self,
        node: StyleNodeID,
        record: u64,
        samples: super::animations::AnimationTimelineSamples<'_>,
        transform_reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        bounds: super::style_invalidation::SampleBounds,
    ) -> Result<(super::layout_style::DerivedStyleRecord, AnimatedOverlay), NeedsHost> {
        use crate::css::animation as anim;

        // Each effect the host sampled last samples at the key its timing gives at these times. One that left its
        // active interval since samples nothing, and leaves none of what it animated in the host's sample.
        let effects = self.element_animation_effects(node, 0);
        let mut composed = crate::css::style_compute::SampledEffects::new();
        let mut composed_properties = smallvec::SmallVec::<[u16; 8]>::new();
        let mut ended_properties = smallvec::SmallVec::<[u16; 8]>::new();
        for effect in effects.iter().filter(|effect| effect.keyframes().len() >= 2) {
            let Some(timing) = &effect.timing else {
                continue;
            };
            let properties = effect
                .keyframes()
                .iter()
                .flat_map(|keyframe| effect.declarations_of(keyframe))
                .map(|declaration| declaration.property_id);
            match timing
                .key_at(effect.timing_function.as_easing(), samples)
                .ok_or(NeedsHost)?
            {
                Some(current_key) => {
                    composed.push(anim::SampledAnimationEffect {
                        accumulated_iterations: timing.accumulated_iterations(
                            effect.description(),
                            samples,
                            crate::animations::timing::EndpointInclusiveActiveInterval::No,
                        ),
                        description: effect.description().clone(),
                        current_key,
                    });
                    composed_properties.extend(properties);
                }
                None => ended_properties.extend(properties),
            }
        }

        let record = self.computed_group_sets.host_record(record).ok_or(NeedsHost)?.clone();
        let mut overlay = super::StyleRecordView::of_host_record(&record)
            .animated_overlay
            .cloned()
            .unwrap_or_default();
        for &property in ended_properties
            .iter()
            .filter(|property| !composed_properties.contains(property))
        {
            overlay.remove_animated(property);
        }
        self.sample_composed_over_record(
            node,
            &record,
            overlay,
            None,
            composed,
            transform_reference_box,
            bounds,
            samples,
        )
    }

    /// The inherited properties the animations of the element `node` names animate, which its descendants inherit.
    pub(crate) fn animated_inherited_properties(&self, node: StyleNodeID) -> smallvec::SmallVec<[u16; 2]> {
        self.animated_properties_that(node, crate::css::property_metadata::property_is_inherited)
    }

    /// The properties the animations of the element `node` names animate.
    pub(crate) fn animated_properties(&self, node: StyleNodeID) -> smallvec::SmallVec<[u16; 2]> {
        self.animated_properties_that(node, |_| true)
    }

    fn animated_properties_that(&self, node: StyleNodeID, keeps: impl Fn(u16) -> bool) -> smallvec::SmallVec<[u16; 2]> {
        let mut properties = smallvec::SmallVec::new();
        for effect in self.element_animation_effects(node, 0) {
            for declaration in effect
                .keyframes()
                .iter()
                .flat_map(|keyframe| effect.declarations_of(keyframe))
            {
                push_longhands(declaration.property_id, &keeps, &mut properties);
            }
        }
        properties
    }

    /// Samples `composed`, the effects of the element `node` names, or those `fresh` describes, onto `overlay` over
    /// `record`, and composes the sample into a record no element holds, pinned for a box, as [`Self::sample_at`] does,
    /// where the sample changes no more than `bounds` lets it. Answers the record and the values the sample animates.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sample_composed_over_record(
        &mut self,
        node: StyleNodeID,
        record: &std::sync::Arc<super::pipeline::Record>,
        mut overlay: AnimatedOverlay,
        fresh: Option<&[super::effect_descriptions::PublishedEffect]>,
        composed: crate::css::style_compute::SampledEffects,
        transform_reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        bounds: super::style_invalidation::SampleBounds,
        timeline_samples: super::animations::AnimationTimelineSamples<'_>,
    ) -> Result<(super::layout_style::DerivedStyleRecord, AnimatedOverlay), NeedsHost> {
        let outcome = self
            .sample_over_record(
                node,
                record,
                &mut overlay,
                fresh,
                composed,
                transform_reference_box,
                timeline_samples,
            )?
            .outcome;
        if outcome == crate::css::style_compute::HostAnimationSampleOutcome::Cleared {
            overlay = AnimatedOverlay::default();
        }
        let sample = self.compose_overlay_over_record(node, record, &overlay, bounds)?;
        Ok((sample, overlay))
    }

    /// Composes `overlay`, the values of animations of the element `node` names, or those it inherits from an
    /// ancestor's, over `record` into a record no element holds, pinned for a box, where the composition changes no more
    /// than `bounds` lets it. `record` is the element's, or, for a `pseudo_kind`, that pseudo-element's, and `overlay`
    /// then holds the values the pseudo-element inherits of them.
    pub(crate) fn compose_overlay_over_record(
        &mut self,
        node: StyleNodeID,
        record: &std::sync::Arc<super::pipeline::Record>,
        overlay: &AnimatedOverlay,
        bounds: super::style_invalidation::SampleBounds,
    ) -> Result<super::layout_style::DerivedStyleRecord, NeedsHost> {
        // What the host adjusts after it samples, and an animated color scheme, are the host's to compose.
        let facts = self.projection.adjustment_facts(node);
        if overlay.entries().iter().any(|entry| {
            entry.post_compute_adjustment
                || post_compute_adjusts(entry.property, facts)
                || entry.property == prop::COLOR_SCHEME
        }) {
            return Err(NeedsHost);
        }
        // NB: The base record is held, so that its longhands outlive the view while the engine
        //     resolves the animated font.
        let view = StyleRecordView::of_host_record(record);
        let base = view.retained_record();
        let longhands = ViewLonghands::of_record(&base);
        let used_color_scheme = u8::try_from(longhands.effective_color_scheme()).map_err(|_| NeedsHost)?;
        let mut payloads = [std::ptr::null(); group_index::COUNT];
        let mut build = |engine: &Self, font: Option<&FfiFontGroupBuildInputs>| {
            engine.build_animation_overlay_payloads(
                view,
                longhands,
                Some(overlay),
                used_color_scheme,
                longhands.display_before_box_type_transformation(),
                font,
                &mut payloads,
            )
        };
        // A sample that moves the font asks the document's font resolver for it, as the host's sample does.
        let rebuilt = match build(self, None) {
            Err(NeedsHostFont) => {
                let font = self
                    .animated_font_group_inputs(node, longhands, overlay)
                    .ok_or(NeedsHost)?;
                build(self, Some(&font)).map_err(|NeedsHostFont| NeedsHost)?
            }
            Ok(rebuilt) => rebuilt,
        };
        // What the sample changes beyond its box is the host's to show: the visual contexts above all, which the
        // compositor has from the host's frames.
        // SAFETY: The rebuild wrote a live payload of each group.
        let groups = &unsafe { StyleGroups::retained_sharing(&payloads, rebuilt.bits, &[Some(&base.payloads)]) };
        if !keeps_anchor_names(Some(view.payloads), groups)
            || !self.animation_sample_stays_in_its_box(node, view, overlay, groups, bounds)
        {
            release_rebuilt_overlay_payloads(&payloads, rebuilt.groups);
            return Err(NeedsHost);
        }
        // The sample holds the longhands of the record it composes over, as the host's does.
        let sampled = self.install_sample_record(&base, groups, overlay.content_hash());
        release_rebuilt_overlay_payloads(&payloads, rebuilt.groups);
        Ok(super::layout_style::DerivedStyleRecord::pin(self, sampled.raw()))
    }

    /// Samples `composed` onto `overlay` over `record`, a record the engine holds for the element `node`
    /// names, as far as the engine goes without the host, reading the effects `fresh` describes, or the
    /// element's where it is `None`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sample_over_record(
        &mut self,
        node: StyleNodeID,
        record: &std::sync::Arc<super::pipeline::Record>,
        overlay: &mut AnimatedOverlay,
        fresh: Option<&[super::effect_descriptions::PublishedEffect]>,
        composed: crate::css::style_compute::SampledEffects,
        transform_reference_box: Option<crate::css::css_pixels::CssPixelSize>,
        timeline_samples: super::animations::AnimationTimelineSamples<'_>,
    ) -> Result<crate::css::style_compute::HostAnimationSampleResult, NeedsHost> {
        let base = super::StyleRecordView::of_host_record(record).retained_record();
        let longhands = ViewLonghands::of_record(&base);
        // A keyframe substitutes against the custom properties of the element and of its parent, as the host's
        // sample does, from the stores the engine holds for their environments throughout the sample.
        let inheritance_parent = self.projection.inheritance_parent(node);
        let custom_property_environments = [Some(node), inheritance_parent].map(|node| {
            node.and_then(|node| self.computed_group_sets.custom_property_environment_identity(node))
                .unwrap_or(0)
        });
        let [store, inheritance_store] = custom_property_environments.map(|identity| {
            self.custom_property_environments
                .store(identity)
                .map_or(std::ptr::null(), |store| std::sync::Arc::as_ptr(store).cast())
        });
        let inheritance_parent_record = inheritance_parent.and_then(|parent| self.held_record(parent)).cloned();
        let inputs = &self.document_style_computation_inputs;
        let environment = FfiStyleComputationEnvironment::outside_an_element(
            FfiEffectiveColorSchemeInput {
                preferred_color_scheme: inputs.preferred_color_scheme,
                has_document_supported_schemes: inputs.has_document_supported_schemes,
                document_supported_scheme_codes: inputs.document_supported_scheme_codes.as_ptr(),
                document_supported_scheme_count: usize::from(inputs.document_supported_scheme_count),
            },
            inputs.device_pixels_per_css_pixel,
        );
        let input = AnimationSampleInput {
            record_dependencies: true,
            style_node: node.raw(),
            pseudo_kind: crate::css::cascaded_properties::NO_PSEUDO_ELEMENT,
            effects: HostSampledEffects::new(),
            longhands,
            has_animated_overlay: true,
            current_color: working_set_current_color(longhands, Some(overlay)),
            style_record: Some(record.clone()),
            stores: crate::css::animation::KeyframeStores {
                substitution: store,
                // A sample that animates a custom property is the host's, so none composes over the element's own.
                base: store,
                inheritance: inheritance_store,
            },
            custom_property_environments,
            inheritance_parent_record,
            environment: &environment,
            custom_property_registration_generation: inputs.custom_property_registration_generation,
            element_box_slot: crate::layout::node_data::NodeSlotId::INVALID.index,
        };
        let result = crate::css::style_compute::sample_without_host(
            &input,
            overlay,
            self,
            fresh,
            composed,
            transform_reference_box,
            timeline_samples,
        )?;
        // NB: Only the host publishes custom properties, here those that follow the font, or no longer do.
        let holds_following = self
            .retained
            .sampled_custom_property_store(node)
            .flatten()
            .is_some_and(|store| store.follows_animated_font());
        match self.follow_animated_font(node, None, record, overlay) {
            Some(following) if following.is_empty() && !holds_following => {}
            _ => return Err(NeedsHost),
        }
        Ok(result)
    }

    /// The elements whose style a size query or container-relative unit decided below `container`, whose content box a
    /// layout moved.
    pub(crate) fn size_container_query_dependents(&self, container: StyleNodeID) -> Vec<StyleNodeID> {
        self.retained.size_container_query_dependents(container).0
    }

    /// The element whose restyle shows what the new size of a container decides for `node`: `node` itself, or the
    /// element whose boxes a clock frame built with `node`'s among them, which shows them all at once. None for an
    /// element below a box a clock frame took away, which shows nothing.
    pub(crate) fn size_query_restyle_target(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        if self.tick_shown.is_empty() {
            return Some(node);
        }
        let mut target = node;
        for ancestor in std::iter::successors(self.projection.flat_tree_parent(node), |&ancestor| {
            self.projection.flat_tree_parent(ancestor)
        }) {
            match self.tick_shown.get(ancestor).map(|shown| shown.boxes) {
                Some(ShownBoxes::TakenAway) => return None,
                Some(ShownBoxes::Built) => target = ancestor,
                _ => {}
            }
        }
        Some(target)
    }

    fn clock_element_record(
        &self,
        node: StyleNodeID,
        record: &super::publication::DemandedEngineRecord,
    ) -> Result<super::computed::FinalStyleRecordID, NeedsHost> {
        let element = super::computed::FinalStyleRecordID::from_raw(record.style_record).ok_or(NeedsHost)?;
        let old = self.held_record(node).map(|record| &record.payloads);
        let new = self.style_record_payloads(record.style_record).ok_or(NeedsHost)?;
        // A container query can change which tree declares the same name.
        if !keeps_anchor_names(old, new)
            || (crate::dom::anchor_name_map::holds_anchor_names(ComputedValuesView::of(new).anchor())
                && (self.element_tree_scope(node) != TreeScopeID::DOCUMENT
                    || self.shadow_root_of(node).is_some()
                    || self.assigned_slot_of(node).is_some()))
        {
            return Err(NeedsHost);
        }
        Ok(element)
    }

    /// What `node` computes to against the boxes as the last layout committed them, which the engine derives for this
    /// read alone, as it does for a read of the element's style: what the element published and the record the host
    /// installed stay as they were. `boxed` says whether the element has a box now, which an element hidden without
    /// one keeps, as the host computes no style for it. Records that move the boxes the element generates, its
    /// pseudo-elements', its own, which it loses, or the ones it gains, are shown to the clock frame's tree build in
    /// place of the host's (see [`TickShownRecords`]), as are the ones a box a clock frame built for it moves to.
    /// Where the move from the host's record starts a transition or an animation, or reaches a box a build cannot
    /// build again by itself, the host computes it.
    pub(crate) fn restyle_size_query_dependent(
        &mut self,
        node: StyleNodeID,
        boxed: bool,
    ) -> Result<DependentRestyle, NeedsHost> {
        let host_record = self.computed_group_sets.assigned_style_record(node).ok_or(NeedsHost)?;
        if self.record_holds_an_animation_overlay(host_record) {
            return Err(NeedsHost);
        }
        let record = self.derive_for_clock(node);
        let restyled = self.clock_element_record(node, &record)?;
        // The box a clock frame built shows the records it was built from, whatever the host's say.
        let built = self.tick_shown.get(node).map(|shown| shown.boxes) == Some(ShownBoxes::Built);
        if built {
            if !self.record_generates_a_box(restyled) {
                return self.take_box_away(node, restyled);
            }
            // A box that moves its place among its parent's children, as from inline-level to block-level, moves what
            // its parent lays out, which only the host builds again.
            if let Some(shown) = self.tick_shown.element(node)
                && !self.box_keeps_its_place(shown, restyled)
            {
                return Err(NeedsHost);
            }
            let moved = self.show_built_boxes(node, ShownBoxes::Built, restyled, &record, Transitions::Refused)?;
            return Ok(if moved {
                DependentRestyle::BuiltBoxesMove
            } else {
                DependentRestyle::Unmoved
            });
        }
        if !boxed {
            if !self.record_generates_a_box(restyled) {
                return Ok(DependentRestyle::Unmoved);
            }
            let parent = self.box_rebuild_parent(node).ok_or(NeedsHost)?;
            self.show_built_boxes(node, ShownBoxes::Built, restyled, &record, Transitions::Refused)?;
            return Ok(DependentRestyle::GainsABox { parent });
        }
        let element_moves = restyled != host_record;
        if element_moves && self.record_declares_transitions(restyled) {
            return Err(NeedsHost);
        }
        if !self.record_generates_a_box(restyled) {
            return self.take_box_away(node, restyled);
        }
        let pseudo_elements = self.pseudo_records_to_show(node, &record)?;
        if element_moves && !self.restyle_stays_in_its_box(node, host_record.raw(), restyled.raw()) {
            return Err(NeedsHost);
        }
        let in_box = super::layout_style::DerivedStyleRecord::pin(self, restyled.raw());
        let Some((pseudo_present, pseudo)) = pseudo_elements else {
            // What an earlier clock frame showed for the pseudo-elements stands beside the element's record.
            if let Some(&shown) = self.tick_shown.get(node)
                && shown.element != restyled
            {
                let shown = ShownRecords {
                    element: restyled,
                    ..shown
                };
                self.retained.show_for_tick(node, shown);
            }
            return Ok(DependentRestyle::InBox(in_box));
        };
        let shown = ShownRecords {
            boxes: ShownBoxes::Restyled,
            element: restyled,
            pseudo_present,
            pseudo,
        };
        self.retained.show_for_tick(node, shown);
        Ok(DependentRestyle::PseudoElementsMove(in_box))
    }

    /// Shows the clock frame's build the records the boxes a hover's move of `node` builds again take: where the element
    /// gains a box or its boxes move, its own and those of the elements below it, which compute against it, and where it
    /// loses its box, its own, which generates none. The host builds what only it can.
    pub(crate) fn show_boxes_a_hover_builds(
        &mut self,
        node: StyleNodeID,
        rebuild: super::hover_lane::HoverBoxRebuild,
    ) -> Result<(), NeedsHost> {
        // The element's own move is the hover's, whose step the hover decided: its record is the one the hover installed,
        // with the pseudo-element records beside it.
        let element = self.computed_group_sets.assigned_style_record(node).ok_or(NeedsHost)?;
        let mut record = super::publication::DemandedEngineRecord {
            style_record: element.raw(),
            pseudo_records_present: 0,
            pseudo_records: [0; bridge::PSEUDO_RECORD_SLOTS],
        };
        for kind in 0..bridge::PSEUDO_RECORD_SLOTS {
            if let Some(pseudo) = self.computed_group_sets.pseudo_style_record(node, kind as u8) {
                record.pseudo_records_present |= 1 << kind;
                record.pseudo_records[kind] = pseudo.raw();
            }
        }
        // NB: An element that gains a box comes out of display: none with everything below it, which starts no
        //     transition, as the host's step decides.
        let transitions = match rebuild {
            super::hover_lane::HoverBoxRebuild::LosesItsBox { .. } => {
                self.retained.show_for_tick(node, ShownRecords::hidden(element));
                return Ok(());
            }
            super::hover_lane::HoverBoxRebuild::GainsABox { .. } => Transitions::StartNone,
            super::hover_lane::HoverBoxRebuild::BoxesMove | super::hover_lane::HoverBoxRebuild::PlaceMoves { .. } => {
                Transitions::Refused
            }
        };
        self.show_built_boxes(node, ShownBoxes::Built, element, &record, transitions)
            .map(|_| ())
    }

    /// Shows `restyled`, which generates no box, for `node`, whose box the clock frame takes away.
    fn take_box_away(
        &mut self,
        node: StyleNodeID,
        restyled: super::computed::FinalStyleRecordID,
    ) -> Result<DependentRestyle, NeedsHost> {
        let parent = self.box_rebuild_parent(node).ok_or(NeedsHost)?;
        self.retained.show_for_tick(node, ShownRecords::hidden(restyled));
        Ok(DependentRestyle::LosesItsBox { parent })
    }

    /// Shows `element`, the record a read derived for `node`, `record`, in the box a clock frame builds for it, and the
    /// record each element below it computes to against it in theirs, as `boxes` built. Answers whether any moved from
    /// what the clock showed.
    fn show_built_boxes(
        &mut self,
        node: StyleNodeID,
        boxes: ShownBoxes,
        element: super::computed::FinalStyleRecordID,
        record: &super::publication::DemandedEngineRecord,
        transitions: Transitions,
    ) -> Result<bool, NeedsHost> {
        self.check_builds_plainly(node, element, record, transitions)?;
        let shown = ShownRecords {
            boxes,
            element,
            pseudo_present: record.pseudo_records_present,
            pseudo: record.pseudo_records,
        };
        let moved = self.retained.show_for_tick(node, shown);
        if self.projection.first_element_child(node).is_none() || self.record_is_in_display_none_subtree(element.raw())
        {
            return Ok(moved);
        }
        // NB: The engine computes the elements below over the record the clock frame shows for their parent.
        Ok(self.show_built_children(node, transitions)? || moved)
    }

    /// Shows the records the element children of `parent` compute to against the one assigned to it, in the boxes a
    /// clock frame builds for them. Answers whether any moved from what the clock showed.
    fn show_built_children(&mut self, parent: StyleNodeID, transitions: Transitions) -> Result<bool, NeedsHost> {
        let mut moved = false;
        let mut child = self.projection.first_element_child(parent);
        while let Some(node) = child {
            child = self.projection.next_element_sibling(node);
            let record = self.derive_for_clock(node);
            let element = self.clock_element_record(node, &record)?;
            moved |= self.show_built_boxes(node, ShownBoxes::BuiltBelow, element, &record, transitions)?;
        }
        Ok(moved)
    }

    /// Refuses an element whose boxes only the host builds: one whose type asks for more than its display does, one in
    /// a shadow tree or holding one, a container, a list item, and one that starts a transition or an animation, or
    /// whose counters, quotes or generated boxes reach beyond its own box. `element` is the record the clock shows for
    /// it, and `record` what the read that derived it settled.
    fn check_builds_plainly(
        &self,
        node: StyleNodeID,
        element: super::computed::FinalStyleRecordID,
        record: &super::publication::DemandedEngineRecord,
        transitions: Transitions,
    ) -> Result<(), NeedsHost> {
        use super::publication::pseudo_kind::{AFTER, BACKDROP, BEFORE, FIRST_LETTER, FIRST_LINE, MARKER};
        use element_adjustment_fact::{
            HAS_ANIMATIONS, IS_BUTTON, IS_MATHML, IS_SHADOW_HOST_PSEUDO_ELEMENT, IS_SVG_ELEMENT, IS_TABLE,
            RENDERED_IN_TOP_LAYER,
        };
        let typed = IS_SVG_ELEMENT
            | IS_MATHML
            | IS_TABLE
            | IS_BUTTON
            | RENDERED_IN_TOP_LAYER
            | IS_SHADOW_HOST_PSEUDO_ELEMENT
            | HAS_ANIMATIONS;
        let is_container = |record: super::computed::FinalStyleRecordID| {
            self.container_query_input_row(node, record.raw(), false).is_some()
        };
        let generates_pseudo_boxes = [AFTER, BACKDROP, BEFORE, FIRST_LETTER, FIRST_LINE, MARKER]
            .iter()
            .any(|&kind| {
                record.pseudo_records_present & (1 << kind) != 0
                    || self.computed_group_sets.pseudo_style_record(node, kind).is_some()
            });
        let Some(view) = self.computed_group_sets.style_record_view(element.raw()) else {
            return Err(NeedsHost);
        };
        let values = crate::css::computed_value_views::ComputedValuesView::of(view.payloads);
        let plain = self.element_box_kind(node) == bridge::ElementBoxKind::FromDisplay
            && self.projection.adjustment_facts(node) & typed == 0
            && self.projection.shadow_root_of(node).is_none()
            && self.projection.assigned_slot_of(node).is_none()
            && !is_container(element)
            && !self
                .computed_group_sets
                .assigned_style_record(node)
                .is_some_and(is_container)
            && !values.display().is_list_item()
            && !values.display().is_contents()
            && !values.affects_generated_content_state()
            && !generates_pseudo_boxes
            && (transitions == Transitions::StartNone || !self.record_declares_transitions(element))
            && !self.record_declares_animations(element.raw());
        plain.then_some(()).ok_or(NeedsHost)
    }

    /// The pseudo-element records `node` shows with `record`, the record a read derived for it, where they move what
    /// its boxes show now: the ones the read settled, and the host's for those an earlier clock frame showed another
    /// of. Only a `::before` and an `::after` are built again by themselves, and only the host starts their
    /// transitions and numbers the counters and quotes after them.
    fn pseudo_records_to_show(
        &self,
        node: StyleNodeID,
        record: &super::publication::DemandedEngineRecord,
    ) -> Result<Option<(u16, [u64; bridge::PSEUDO_RECORD_SLOTS])>, NeedsHost> {
        use super::publication::pseudo_kind::{AFTER, BEFORE};
        let shown = self.tick_shown.get(node);
        let shown_present = shown.map_or(0, |shown| shown.pseudo_present);
        let present = record.pseudo_records_present | shown_present;
        let mut pseudo = [0; bridge::PSEUDO_RECORD_SLOTS];
        let mut moved = false;
        for kind in (0..bridge::PSEUDO_RECORD_SLOTS).filter(|&kind| present & (1 << kind) != 0) {
            let host = self
                .computed_group_sets
                .pseudo_style_record(node, kind as u8)
                .map_or(0, super::computed::FinalStyleRecordID::raw);
            pseudo[kind] = match record.pseudo_records_present & (1 << kind) {
                0 => host,
                _ => record.pseudo_records[kind],
            };
            let showing = match (shown, shown_present & (1 << kind)) {
                (Some(shown), bit) if bit != 0 => shown.pseudo[kind],
                _ => host,
            };
            if pseudo[kind] == showing {
                continue;
            }
            let regenerates = kind == usize::from(BEFORE) || kind == usize::from(AFTER);
            let reaches_beyond = |record: u64| {
                super::computed::FinalStyleRecordID::from_raw(record).is_some_and(|record| {
                    self.record_declares_transitions(record) || self.record_affects_generated_content_state(record)
                })
            };
            if !regenerates || reaches_beyond(pseudo[kind]) || reaches_beyond(showing) {
                return Err(NeedsHost);
            }
            moved = true;
        }
        Ok(moved.then_some((present, pseudo)))
    }

    /// The element whose box the host builds again for `node`, which a clock frame took the box of: its parent, which
    /// places `node`'s box among its children wherever the host's record gives it one. None where the host places the
    /// box otherwise: the root, the body, an SVG element and a top layer member, and a box that is not its parent's
    /// child alone, that of a slotted element or of a child of a shadow root or a shadow host.
    pub(super) fn box_rebuild_parent(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        use element_adjustment_fact::{
            IS_DOCUMENT_ELEMENT, IS_HTML_BODY_ELEMENT, IS_SVG_ELEMENT, RENDERED_IN_TOP_LAYER,
        };
        let parent = self.projection.parent(node)?;
        let placed_otherwise = IS_DOCUMENT_ELEMENT | IS_HTML_BODY_ELEMENT | IS_SVG_ELEMENT | RENDERED_IN_TOP_LAYER;
        (self.projection.adjustment_facts(node) & placed_otherwise == 0
            && self.projection.assigned_slot_of(node).is_none()
            && self.projection.shadow_root_of(parent).is_none()
            && self.computed_group_sets.assigned_style_record(parent).is_some())
        .then_some(parent)
    }

    /// Lends the engine's published reads the records `shown`, which a clock frame shows in the boxes it builds.
    pub(crate) fn lend_tick_shown(&mut self, shown: TickShownRecords) {
        debug_assert!(
            self.tick_shown.0.is_empty(),
            "one clock frame at a time shows its records"
        );
        self.retained.tick_shown = shown;
    }

    /// Takes back the records [`Self::lend_tick_shown`] lent, with what the clock frame showed since.
    pub(crate) fn take_tick_shown(&mut self) -> TickShownRecords {
        std::mem::take(&mut self.retained.tick_shown)
    }

    /// Whether `record` moves a counter or a quote depth, which the boxes after its own read.
    fn record_affects_generated_content_state(&self, record: super::computed::FinalStyleRecordID) -> bool {
        self.computed_group_sets
            .style_record_view(record.raw())
            .is_none_or(|view| {
                crate::css::computed_value_views::ComputedValuesView::of(view.payloads)
                    .affects_generated_content_state()
            })
    }

    /// Whether an element with `record` generates a box: it is neither under a `display: none` ancestor nor itself
    /// `display: none` or `display: contents`.
    pub(super) fn record_generates_a_box(&self, record: super::computed::FinalStyleRecordID) -> bool {
        let Some(view) = self.computed_group_sets.style_record_view(record.raw()) else {
            return true;
        };
        let display = crate::css::computed_value_views::ComputedValuesView::of(view.payloads).display();
        view.dependency_flags & super::computed::IN_DISPLAY_NONE_SUBTREE == 0
            && !display.is_none()
            && !display.is_contents()
    }

    /// Whether the box of an element whose record moves from `old` to `new` keeps its place among its parent's children
    /// as a build of it alone makes it, as the host's style invalidation decides that: its outer display, whether it is
    /// absolutely positioned and whether it floats stay. Otherwise its parent's children are built again with it.
    pub(super) fn box_keeps_its_place(
        &self,
        old: super::computed::FinalStyleRecordID,
        new: super::computed::FinalStyleRecordID,
    ) -> bool {
        let place = |record: super::computed::FinalStyleRecordID| {
            self.computed_group_sets.style_record_view(record.raw()).map(|view| {
                let values = crate::css::computed_value_views::ComputedValuesView::of(view.payloads);
                let display = values.display();
                (
                    display.is_outside_and_inside(),
                    display.outside,
                    values.is_absolutely_positioned(),
                    values.is_floating(),
                )
            })
        };
        match (place(old), place(new)) {
            (Some(old), Some(new)) => old.0 && new.0 && old == new,
            _ => false,
        }
    }

    /// What the font group of `node`'s record is built from over `overlay`, with the font the document's font resolver
    /// resolves for it, which the engine asks the resolver for where it has not yet. None where the document published
    /// no resolver.
    /// The font of the working set of `node` whose record is `working_set_record` and whose overlay is `overlay`, with
    /// the writing mode of `record`, the record the host holds for it.
    pub(crate) fn working_set_font(
        &mut self,
        node: StyleNodeID,
        working_set_record: &std::sync::Arc<super::pipeline::Record>,
        overlay: Option<&AnimatedOverlay>,
        record: &std::sync::Arc<super::pipeline::Record>,
    ) -> RecordFont {
        let base = RecordFont::of(&super::StyleRecordView::of_host_record(working_set_record));
        let inputs = overlay.and_then(|overlay| {
            self.animated_font_group_inputs(node, ViewLonghands::of_record(working_set_record), overlay)
        });
        RecordFont {
            metrics: inputs.map_or(base.metrics, |inputs| built_font_metrics(&inputs)),
            depends_on_viewport_metrics: base.depends_on_viewport_metrics,
            inline_axis_is_horizontal: RecordFont::of(&super::StyleRecordView::of_host_record(record))
                .inline_axis_is_horizontal,
        }
    }

    pub(crate) fn animated_font_group_inputs(
        &mut self,
        node: StyleNodeID,
        longhands: ViewLonghands<'_>,
        overlay: &AnimatedOverlay,
    ) -> Option<FfiFontGroupBuildInputs> {
        let scope = self.font_feature_values_scope(node);
        self.font_group_inputs(longhands, Some(overlay), node, scope)
    }

    /// What the font group of a style of `longhands` over `overlay` is built from, with the font the document's font
    /// resolver resolves for it in `scope`, which the engine asks the resolver for as `node`'s where it has not yet. None
    /// where the document published no resolver.
    pub(crate) fn font_group_inputs(
        &mut self,
        longhands: ViewLonghands<'_>,
        overlay: Option<&AnimatedOverlay>,
        node: StyleNodeID,
        scope: TreeScopeID,
    ) -> Option<FfiFontGroupBuildInputs> {
        let values = |property| Some(longhands.effective_value(overlay, property));
        let (request, resolved) = self.resolve_font(longhands, overlay, node, scope)?;
        let line_height_used = used_line_height(values, &request, &resolved);
        Some(font_group_build_inputs(values, &request, line_height_used, &resolved))
    }

    /// The used line height of a style of `longhands` over `overlay`, and the normal line height of its first available
    /// font, which the engine resolves as [`Self::font_group_inputs`] does.
    pub(crate) fn line_height_metrics(
        &mut self,
        longhands: ViewLonghands<'_>,
        overlay: Option<&AnimatedOverlay>,
        node: StyleNodeID,
    ) -> Option<(f64, f64)> {
        let values = |property| Some(longhands.effective_value(overlay, property));
        let scope = self.font_feature_values_scope(node);
        let (request, resolved) = self.resolve_font(longhands, overlay, node, scope)?;
        Some((
            used_line_height(values, &request, &resolved),
            normal_line_height(&resolved),
        ))
    }

    fn resolve_font(
        &mut self,
        longhands: ViewLonghands<'_>,
        overlay: Option<&AnimatedOverlay>,
        node: StyleNodeID,
        scope: TreeScopeID,
    ) -> Option<(bridge::FontResolutionRequest, bridge::ResolvedFont)> {
        let values = |property| Some(longhands.effective_value(overlay, property));
        let request = font_resolution_request(
            values,
            &self.document_style_computation_inputs,
            self.generic_font_language(node),
            || scope,
        );
        let lookup = |engine: &Self| engine.font_resolution.as_ref()?.lookup(request);
        if let Some(resolved) = lookup(self) {
            return Some((request, resolved));
        }
        if self.host.font_resolver.is_none() || self.font_resolution.is_none() {
            return None;
        }
        self.refill_font_request(node, super::font_resolution::FontRequest::new(request));
        Some((request, lookup(self)?))
    }
}

/// How a clock frame shows what the new size of a container decides for an element below it.
pub(crate) enum DependentRestyle {
    /// What the element's boxes show stands.
    Unmoved,
    /// A record that moves nothing beyond the element's box, which the frame shows in it.
    InBox(super::layout_style::DerivedStyleRecord),
    /// Records that move the boxes of the element's `::before` or `::after`, which the frame builds again from them,
    /// beside a record that moves nothing beyond the element's box, which it shows in it.
    PseudoElementsMove(super::layout_style::DerivedStyleRecord),
    /// A record that generates no box, which the frame takes the element's box away for, and which `parent`'s box
    /// places among its children wherever the host's record gives the element one.
    LosesItsBox { parent: StyleNodeID },
    /// Records for the element and every element below it that give it a box, which the frame builds from them and
    /// inserts among `parent`'s children.
    GainsABox { parent: StyleNodeID },
    /// Records that move the boxes a clock frame built for the element and below it, which the frame builds again
    /// from them.
    BuiltBoxesMove,
}

/// Whether the boxes a clock frame builds may hold elements that declare transitions: none where the move starts none,
/// as one out of display: none, and refused otherwise, as only the host starts them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Transitions {
    Refused,
    StartNone,
}

/// The records the render clock's frames show in place of the ones the host installed, for the elements whose boxes
/// they built again: what the size a frame laid a container out at decides for them. A frame lends them to the
/// engine's published reads, which a tree build builds boxes from, and takes them back as it ends, so the host never
/// reads them. Each
/// record is pinned until the host lets go of them as it builds those boxes again from its own.
#[derive(Clone, Default)]
pub(crate) struct TickShownRecords(Vec<(StyleNodeID, ShownRecords)>);

impl TickShownRecords {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn get(&self, node: StyleNodeID) -> Option<&ShownRecords> {
        self.0
            .iter()
            .find_map(|(shown_node, shown)| (*shown_node == node).then_some(shown))
    }

    /// Whether a clock frame shows a record for `node`'s element or its pseudo-elements.
    pub(super) fn shows_any(&self, node: StyleNodeID) -> bool {
        !self.is_empty() && self.get(node).is_some()
    }

    /// The record shown for `node`'s element, where a clock frame shows one.
    pub(super) fn element(&self, node: StyleNodeID) -> Option<super::computed::FinalStyleRecordID> {
        self.get(node).map(|shown| shown.element)
    }

    /// The record shown for `node`'s pseudo-element `kind`, where a clock frame shows one, and none where it
    /// shows the pseudo-element has none.
    fn pseudo(&self, node: StyleNodeID, kind: u8) -> Option<Option<super::computed::FinalStyleRecordID>> {
        let shown = self.get(node)?;
        let slot = usize::from(kind);
        (slot < bridge::PSEUDO_RECORD_SLOTS && shown.pseudo_present & (1 << slot) != 0)
            .then(|| super::computed::FinalStyleRecordID::from_raw(shown.pseudo[slot]))
    }
}

/// What a clock frame shows of the boxes an element generates in place of the host's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShownBoxes {
    /// The element keeps a box, which shows the record, and whose `::before` and `::after` show the ones shown.
    Restyled,
    /// A clock frame took the element's box away.
    TakenAway,
    /// A clock frame built the element's box, and every box below it.
    Built,
    /// A clock frame built the element's box with those of a [`ShownBoxes::Built`] ancestor.
    BuiltBelow,
}

/// What a clock frame shows for one element.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ShownRecords {
    boxes: ShownBoxes,
    element: super::computed::FinalStyleRecordID,
    /// The pseudo-element kinds whose records the frame shows, a bit per kind; a shown kind holding zero has none.
    pseudo_present: u16,
    pseudo: [u64; bridge::PSEUDO_RECORD_SLOTS],
}

impl ShownRecords {
    /// What a clock frame shows for an element whose box it takes away.
    fn hidden(element: super::computed::FinalStyleRecordID) -> Self {
        Self {
            boxes: ShownBoxes::TakenAway,
            element,
            pseudo_present: 0,
            pseudo: [0; bridge::PSEUDO_RECORD_SLOTS],
        }
    }

    fn records(&self) -> impl Iterator<Item = u64> + '_ {
        let pseudo = (0..bridge::PSEUDO_RECORD_SLOTS)
            .filter(|&kind| self.pseudo_present & (1 << kind) != 0)
            .map(|kind| self.pseudo[kind]);
        std::iter::once(self.element.raw())
            .chain(pseudo)
            .filter(|&record| record != 0)
    }

    fn unpin(&self, computed_group_sets: &mut super::computed::ComputedGroupSets) {
        self.records()
            .for_each(|record| computed_group_sets.unpin_style_record(record));
    }
}

impl RetainedState {
    /// Shows `shown` for `node` in place of what a clock frame showed for it before, answering whether that moved.
    fn show_for_tick(&mut self, node: StyleNodeID, shown: ShownRecords) -> bool {
        let entries = &mut self.tick_shown.0;
        let previous = entries.iter_mut().find(|(shown_node, _)| *shown_node == node);
        if previous.as_ref().is_some_and(|(_, previous)| *previous == shown) {
            return false;
        }
        shown
            .records()
            .for_each(|record| self.computed_group_sets.pin_style_record(record));
        match previous {
            Some((_, previous)) => std::mem::replace(previous, shown).unpin(&mut self.computed_group_sets),
            None => entries.push((node, shown)),
        }
        true
    }

    /// The element record the boxes built from `node` take: the one a clock frame shows, or the one the engine
    /// assigned.
    pub(super) fn published_element_record(&self, node: StyleNodeID) -> Option<super::computed::FinalStyleRecordID> {
        self.tick_shown
            .element(node)
            .or_else(|| self.computed_group_sets.assigned_style_record(node))
    }

    /// The record the boxes built for `node`'s pseudo-element `kind` take: the one a clock frame shows, or the
    /// one the element holds.
    pub(super) fn published_pseudo_record(
        &self,
        node: StyleNodeID,
        kind: u8,
    ) -> Option<super::computed::FinalStyleRecordID> {
        self.tick_shown
            .pseudo(node, kind)
            .unwrap_or_else(|| self.computed_group_sets.pseudo_style_record(node, kind))
    }
}

/// A build of overlay payloads that rebuilds the font group, asked without the host's font.
pub(crate) struct NeedsHostFont;

/// The groups `build_animation_overlay_payloads` rebuilt over the base record.
pub(crate) struct RebuiltOverlayGroups {
    /// The groups whose payloads the caller owns a reference to.
    pub(crate) groups: u32,
    /// Whether the overlay named a value the groups could not be told from, or nothing at all, so
    /// none of the base record's groups could be kept as they were.
    pub(crate) every_group: bool,
    /// What the sampled style's inherited set holds beside its groups.
    pub(crate) bits: crate::css::computed_value_types::StyleBits,
}

/// Give back the references to the payloads `build_animation_overlay_payloads` rebuilt.
pub(crate) fn release_rebuilt_overlay_payloads(payloads: &[*const std::ffi::c_void], groups: u32) {
    for (group, payload) in payloads.iter().enumerate() {
        if groups & (1 << group) != 0 {
            crate::css::computed_values::release_group_payload(group, *payload);
        }
    }
}

/// The metrics of the font that a font group is built from.
fn built_font_metrics(font: &crate::css::table_group_builder::FfiFontGroupBuildInputs) -> FfiFontMetrics {
    FfiFontMetrics::new(
        font.font_size,
        [font.font_x_height, font.font_cap_height, font.font_zero_advance],
        CssPixels::from_raw(font.line_height_used_raw).to_double(),
    )
    .with_ideographic_advance(
        font.font_has_ideographic_advance
            .then_some(font.font_ideographic_advance),
    )
}

/// What resolving an element's font asks the document's resolver, as the C++ font computer would
/// resolve it for the element's computed values `values`. The font phase computes font-size,
/// font-weight and font-width to the shapes read here. `feature_values_scope` names the tree scope
/// whose `@font-feature-values` the element's `font-variant-alternates` reads, asked only when it
/// has one.
pub(super) fn font_resolution_request<'a>(
    values: impl Fn(u16) -> Option<&'a RetainedStyleValueData>,
    inputs: &bridge::FfiDocumentStyleComputationInputs,
    language: bridge::GenericFontLanguage,
    feature_values_scope: impl FnOnce() -> TreeScopeID,
) -> bridge::FontResolutionRequest {
    let value_of = |property| values(property).and_then(RetainedStyleValueData::optional_data);
    let handle_of = |property| {
        bridge::FfiHostHandle::from_pointer(values(property).map_or(std::ptr::null(), |value| value.pointer().cast()))
    };
    // The resolver reads these beside the family, so the request names each one whose computed
    // value is not the initial one and nothing for the rest. A non-initial value can also come
    // from inheritance.
    let mut font_feature_values = [bridge::FfiHostHandle::default(); bridge::FONT_RESOLUTION_FEATURE_INPUT_COUNT];
    for (input, property, initial_keyword) in FONT_RESOLUTION_FEATURE_PROPERTIES {
        if !matches!(value_of(property),
            Some(StyleValueData::Keyword { keyword }) if *keyword == initial_keyword)
        {
            font_feature_values[input as usize] = handle_of(property);
        }
    }
    let font_size_raw = match value_of(prop::FONT_SIZE) {
        Some(StyleValueData::Length { value, unit }) if *unit == px_length_unit() => {
            CssPixels::nearest_value_for(*value).raw_value()
        }
        _ => unreachable!("the font phase left font-size uncomputed"),
    };
    let font_slope = match value_of(prop::FONT_STYLE) {
        Some(StyleValueData::FontStyle { font_style, .. }) => match *font_style {
            crate::css::css_enums::font_style_keyword::ITALIC => 1,
            crate::css::css_enums::font_style_keyword::OBLIQUE => 2,
            _ => 0,
        },
        _ => 0,
    };
    // https://drafts.csswg.org/css-fonts-4/#valdef-font-style-oblique-angle
    // "The lack of an <angle> represents 14deg."
    let font_oblique_angle = match value_of(prop::FONT_STYLE) {
        Some(StyleValueData::FontStyle {
            font_style,
            angle_value,
        }) if *font_style == crate::css::css_enums::font_style_keyword::OBLIQUE => angle_value
            .optional_data()
            .and_then(crate::css::table_group_builder::angle_degrees)
            .unwrap_or(14.0),
        _ => 14.0,
    };
    let mut font_synthesis = 0;
    if matches!(value_of(prop::FONT_SYNTHESIS_WEIGHT), Some(StyleValueData::Keyword { keyword }) if *keyword == keyword::NONE)
    {
        font_synthesis |= bridge::FONT_SYNTHESIS_NO_WEIGHT;
    }
    match value_of(prop::FONT_SYNTHESIS_STYLE) {
        Some(StyleValueData::Keyword { keyword }) if *keyword == keyword::NONE => {
            font_synthesis |= bridge::FONT_SYNTHESIS_STYLE_NONE << bridge::FONT_SYNTHESIS_STYLE_SHIFT;
        }
        Some(StyleValueData::Keyword { keyword }) if *keyword == keyword::OBLIQUE_ONLY => {
            font_synthesis |= bridge::FONT_SYNTHESIS_STYLE_OBLIQUE_ONLY << bridge::FONT_SYNTHESIS_STYLE_SHIFT;
        }
        _ => {}
    }
    if matches!(value_of(prop::FONT_SYNTHESIS_SMALL_CAPS), Some(StyleValueData::Keyword { keyword }) if *keyword == keyword::NONE)
    {
        font_synthesis |= bridge::FONT_SYNTHESIS_NO_SMALL_CAPS;
    }
    let (font_weight, font_width) = match (value_of(prop::FONT_WEIGHT), value_of(prop::FONT_WIDTH)) {
        (Some(StyleValueData::Number { value: weight }), Some(StyleValueData::Percentage { value: width })) => {
            (*weight, *width)
        }
        _ => unreachable!("the font phase left font-weight or font-width uncomputed"),
    };
    let font_optical_sizing = match value_of(prop::FONT_OPTICAL_SIZING) {
        Some(StyleValueData::Keyword { keyword }) => {
            crate::css::css_enums::keyword_to_font_optical_sizing(*keyword).unwrap_or(0)
        }
        _ => 0,
    };
    let (font_size_adjust, font_size_adjust_metric, font_size_adjust_value) =
        font_size_adjust_of(value_of(prop::FONT_SIZE_ADJUST));
    // Only `font-variant-alternates` reads `@font-feature-values`, and only a `font-palette` that
    // names a palette reads `@font-palette-values`, so every other request resolves once for all
    // scopes.
    let names_alternates = !font_feature_values[bridge::FontResolutionFeatureInput::FontVariantAlternates as usize]
        .as_pointer()
        .is_null();
    let names_palette = matches!(value_of(prop::FONT_PALETTE), Some(StyleValueData::CustomIdent { .. }));
    let feature_values_scope = (names_alternates || names_palette)
        .then(feature_values_scope)
        .unwrap_or(TreeScopeID::DOCUMENT);
    bridge::FontResolutionRequest {
        font_family: handle_of(prop::FONT_FAMILY),
        generic_font_language: language.for_family(value_of(prop::FONT_FAMILY)),
        font_feature_values,
        font_size_raw,
        font_slope,
        font_weight,
        font_width,
        font_optical_sizing,
        font_oblique_angle,
        font_synthesis,
        font_size_adjust,
        font_size_adjust_metric,
        font_size_adjust_value,
        font_feature_values_scope: feature_values_scope.0,
        font_environment_generation: inputs.font_environment_generation,
    }
}

/// What a font resolution request names for a computed `font-size-adjust`: its kind, its metric
/// and its number.
pub(crate) fn font_size_adjust_of(value: Option<&StyleValueData>) -> (bridge::FontSizeAdjustKind, u8, f64) {
    use crate::css::css_enums::{font_size_adjust_metric, keyword_to_font_size_adjust_metric};
    use bridge::FontSizeAdjustKind as Kind;
    let Some(StyleValueData::Tuple { values }) = value else {
        return (Kind::None, 0, 0.0);
    };
    let [metric, value] = values.as_slice() else {
        return (Kind::None, 0, 0.0);
    };
    let metric = match metric.optional_data() {
        None => font_size_adjust_metric::EX_HEIGHT,
        Some(StyleValueData::Keyword { keyword }) => match keyword_to_font_size_adjust_metric(*keyword) {
            Some(metric) => metric,
            None => return (Kind::None, 0, 0.0),
        },
        Some(_) => return (Kind::None, 0, 0.0),
    };
    match value.data() {
        StyleValueData::Number { value } if value.is_finite() => (Kind::Number, metric, value.max(0.0)),
        StyleValueData::Keyword {
            keyword: keyword::FROM_FONT,
        } => (Kind::FromFont, metric, 0.0),
        _ => (Kind::None, 0, 0.0),
    }
}

/// The computed value of a `font-size-adjust: from-font` that `request` names, against the font it
/// resolved to.
pub(super) fn computed_font_size_adjust_from_font(
    request: &bridge::FontResolutionRequest,
    resolved: &bridge::ResolvedFont,
) -> StyleValueData {
    use crate::css::css_enums::font_size_adjust_metric as metric_code;
    // https://drafts.csswg.org/css-fonts-5/#valdef-font-size-adjust-from-font
    // Computes to the <number> corresponding to the specified metric of the first available font, if it exists.
    // Otherwise, the same as none.
    if resolved.font_size_adjust_from_font.is_nan() || resolved.font_size_adjust_from_font <= 0.0 {
        return StyleValueData::Keyword { keyword: keyword::NONE };
    }
    // The default metric, ex-height, serializes as nothing.
    let metric = match request.font_size_adjust_metric {
        metric_code::CAP_HEIGHT => Some(keyword::CAP_HEIGHT),
        metric_code::CH_WIDTH => Some(keyword::CH_WIDTH),
        metric_code::IC_WIDTH => Some(keyword::IC_WIDTH),
        metric_code::IC_HEIGHT => Some(keyword::IC_HEIGHT),
        _ => None,
    }
    .map(|keyword| StyleValueData::Keyword { keyword });
    StyleValueData::Tuple {
        values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(vec![
            metric.map_or_else(
                crate::css::style_value::RetainedStyleValueData::none,
                crate::css::style_value::RetainedStyleValueData::from_owned,
            ),
            crate::css::style_value::RetainedStyleValueData::from_owned(StyleValueData::Number {
                value: f64::from(resolved.font_size_adjust_from_font),
            }),
        ]),
    }
}

/// The property behind each value a font resolution request names, with the initial keyword for
/// which the request names nothing.
const FONT_RESOLUTION_FEATURE_PROPERTIES: [(bridge::FontResolutionFeatureInput, u16, u16);
    bridge::FONT_RESOLUTION_FEATURE_INPUT_COUNT] = {
    use crate::css::style_compute::keyword::{AUTO, NORMAL};
    use bridge::FontResolutionFeatureInput as Input;
    [
        (Input::FontFeatureSettings, prop::FONT_FEATURE_SETTINGS, NORMAL),
        (Input::FontVariationSettings, prop::FONT_VARIATION_SETTINGS, NORMAL),
        (Input::FontVariantCaps, prop::FONT_VARIANT_CAPS, NORMAL),
        (Input::FontVariantEastAsian, prop::FONT_VARIANT_EAST_ASIAN, NORMAL),
        (Input::FontVariantEmoji, prop::FONT_VARIANT_EMOJI, NORMAL),
        (Input::FontVariantLigatures, prop::FONT_VARIANT_LIGATURES, NORMAL),
        (Input::FontVariantNumeric, prop::FONT_VARIANT_NUMERIC, NORMAL),
        (Input::FontVariantPosition, prop::FONT_VARIANT_POSITION, NORMAL),
        (Input::FontVariantAlternates, prop::FONT_VARIANT_ALTERNATES, NORMAL),
        (Input::FontKerning, prop::FONT_KERNING, AUTO),
        (Input::TextRendering, prop::TEXT_RENDERING, AUTO),
        (Input::FontPalette, prop::FONT_PALETTE, NORMAL),
    ]
};

// Every input appears once, at its own index, so no slot of a request goes unwritten.
const _: () = {
    let mut index = 0;
    while index < FONT_RESOLUTION_FEATURE_PROPERTIES.len() {
        assert!(FONT_RESOLUTION_FEATURE_PROPERTIES[index].0 as usize == index);
        index += 1;
    }
};

/// The line height `normal` uses for a resolved font.
pub(super) fn normal_line_height(resolved: &bridge::ResolvedFont) -> f64 {
    let metric = |value: f32| i64::from(value.round_ties_even() as i32);
    (metric(resolved.ascent) + metric(resolved.descent) + metric(resolved.line_gap)) as f64
}

/// The used line height, as the C++ working set reads it from the computed value in `values`
/// against the font it resolved. The line-height phase computes line-height to one of these
/// shapes.
pub(super) fn used_line_height<'a>(
    values: impl Fn(u16) -> Option<&'a RetainedStyleValueData>,
    request: &bridge::FontResolutionRequest,
    resolved: &bridge::ResolvedFont,
) -> f64 {
    match values(prop::LINE_HEIGHT).and_then(RetainedStyleValueData::optional_data) {
        Some(StyleValueData::Keyword { keyword }) if *keyword == keyword::NORMAL => normal_line_height(resolved),
        Some(StyleValueData::Length { value, unit }) if *unit == px_length_unit() => {
            CssPixels::nearest_value_for(*value).to_double()
        }
        Some(StyleValueData::Number { value }) => CssPixels::nearest_value_for(value * request.font_size()).to_double(),
        _ => unreachable!("the line-height phase left line-height uncomputed"),
    }
}

/// What the font group of a record is built from, for an element whose font `request` resolved to
/// `resolved`, with the computed values `values`.
pub(super) fn font_group_build_inputs<'a>(
    values: impl Fn(u16) -> Option<&'a RetainedStyleValueData>,
    request: &bridge::FontResolutionRequest,
    line_height_used: f64,
    resolved: &bridge::ResolvedFont,
) -> FfiFontGroupBuildInputs {
    let keyword_code =
        |property, map: fn(u16) -> Option<u8>| match values(property).and_then(RetainedStyleValueData::optional_data) {
            Some(StyleValueData::Keyword { keyword }) => map(*keyword).unwrap_or(0),
            _ => 0,
        };
    let math_depth = match values(prop::MATH_DEPTH).and_then(RetainedStyleValueData::optional_data) {
        Some(StyleValueData::Integer { value }) => *value,
        _ => 0,
    };
    FfiFontGroupBuildInputs {
        font_size_raw: request.font_size_raw,
        font_size: request
            .font_size_for_lengths(values(prop::FONT_SIZE).and_then(RetainedStyleValueData::optional_data)),
        line_height_used_raw: CssPixels::nearest_value_for(line_height_used).raw_value(),
        font_variant_emoji: keyword_code(
            prop::FONT_VARIANT_EMOJI,
            crate::css::css_enums::keyword_to_font_variant_emoji,
        ),
        font_ascent: resolved.ascent,
        font_descent: resolved.descent,
        font_x_height: resolved.x_height,
        font_cap_height: resolved.cap_height,
        font_zero_advance: resolved.zero_advance,
        font_ideographic_advance: resolved.ideographic_advance().unwrap_or_default(),
        font_has_ideographic_advance: resolved.ideographic_advance().is_some(),
        first_available_font: resolved.first_available_font.as_pointer(),
        font_cascade_list: resolved.font_cascade_list.as_pointer(),
        font_weight: request.font_weight,
        font_width: request.font_width,
        math_shift: keyword_code(prop::MATH_SHIFT, crate::css::css_enums::keyword_to_math_shift),
        math_style: keyword_code(prop::MATH_STYLE, crate::css::css_enums::keyword_to_math_style),
        math_depth,
    }
}
