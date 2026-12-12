/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The engine's computation of one element's style from the winners its cascade decided.

use super::super::process_style::{InitialGroupsInputs, SharedInitialGroups};
use super::super::publication::pseudo_kind;
use super::super::*;
use super::cascade::Winner;
use super::drive::{self, drive_font_metric};
use super::winner_store::{self, WinnerDeclaration, WinnerStore, WinnerValue, shorthand_longhand_data};
use crate::css::computed_longhand_table::FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS;
use crate::css::computed_values::{GroupValueLayout, GroupValues, GroupValuesWriter, StyleGroupMasks};
use crate::css::style::input_types::StyleEnvironment;
use crate::css::style_compute::RootFontReads;
use crate::css::style_value::ShorthandPayload;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};

/// Root-relative computation reads these inputs independently of its inheritance parent.
/// Bitwise keys keep equality exact without using an invalidation generation as a substitute
/// for the values. The viewport-dependence bit matters even when today's metrics agree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::css::style) struct RootFontInputs {
    metrics: [u64; 5],
    depends_on_viewport: bool,
    /// https://drafts.csswg.org/css-viewport/#effective-zoom
    /// The bits of the effective zoom of the document element, which the metrics are zoomed by.
    effective_zoom: u64,
}

impl RootFontInputs {
    /// What of these inputs moved from `previous`, as the least a style must read of the root
    /// element's font to resolve its lengths again: a load of a face into the root element's font
    /// moves its metrics alone, which a `rem` does not read.
    pub(in crate::css::style) fn moved_from(self, previous: Self) -> RootFontReads {
        if self.metrics[0] != previous.metrics[0]
            || self.depends_on_viewport != previous.depends_on_viewport
            || self.effective_zoom != previous.effective_zoom
        {
            return RootFontReads::FontSize;
        }
        match self == previous {
            true => RootFontReads::None,
            false => RootFontReads::Metrics,
        }
    }

    /// The metrics a `rem` resolves against, and whether they read the viewport.
    pub(in crate::css::style) fn font_metrics(self) -> (crate::css::style_compute::FfiFontMetrics, bool) {
        let [font_size, x_height, cap_height, zero_advance, line_height] = self.metrics.map(f64::from_bits);
        (
            crate::css::style_compute::FfiFontMetrics {
                font_size,
                x_height,
                cap_height,
                zero_advance,
                line_height,
            },
            self.depends_on_viewport,
        )
    }

    /// https://drafts.csswg.org/css-viewport/#effective-zoom
    pub(in crate::css::style) fn effective_zoom(self) -> f64 {
        f64::from_bits(self.effective_zoom)
    }

    pub(in crate::css::style) fn apply_to(self, inputs: &mut bridge::FfiDocumentStyleComputationInputs) {
        inputs.root_font_size = f64::from_bits(self.metrics[0]);
        inputs.root_font_x_height = f64::from_bits(self.metrics[1]);
        inputs.root_font_cap_height = f64::from_bits(self.metrics[2]);
        inputs.root_font_zero_advance = f64::from_bits(self.metrics[3]);
        inputs.root_line_height = f64::from_bits(self.metrics[4]);
        inputs.root_font_metrics_depend_on_viewport_metrics = self.depends_on_viewport;
        inputs.root_effective_zoom = f64::from_bits(self.effective_zoom);
    }

    /// The inputs a document element's computed groups and dependency flags give.
    pub(in crate::css::style) fn from_payloads(
        payloads: &crate::css::computed_values::StyleGroups,
        dependency_flags: u8,
    ) -> Self {
        use crate::css::table_group_builder::group_index;
        // SAFETY: The payloads are a record's live font group.
        let font = unsafe {
            payloads[group_index::FONT]
                .cast::<crate::css::computed_value_types::FontValues>()
                .deref()
        };
        let first_available = font.first_available_font_metrics();
        Self {
            metrics: [
                font.font_size_for_lengths().to_bits(),
                drive_font_metric(first_available.x_height).to_bits(),
                drive_font_metric(first_available.cap_height).to_bits(),
                drive_font_metric(first_available.zero_advance).to_bits(),
                font.line_height_used().to_double().to_bits(),
            ],
            depends_on_viewport: dependency_flags & FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS != 0,
            effective_zoom: f64::from(payloads.inherited_values().effective_zoom()).to_bits(),
        }
    }

    pub(in crate::css::style) fn from_document(inputs: &bridge::FfiDocumentStyleComputationInputs) -> Self {
        Self {
            metrics: [
                inputs.root_font_size.to_bits(),
                inputs.root_font_x_height.to_bits(),
                inputs.root_font_cap_height.to_bits(),
                inputs.root_font_zero_advance.to_bits(),
                inputs.root_line_height.to_bits(),
            ],
            depends_on_viewport: inputs.root_font_metrics_depend_on_viewport_metrics,
            effective_zoom: inputs.root_effective_zoom.to_bits(),
        }
    }
}

/// What the drive of the initial values waits on, which can only be a font: they have no parent
/// and no declarations.
fn initial_drive_font_request(
    suspended_font: Option<font_resolution::FontRequest>,
) -> Box<font_resolution::FontRequest> {
    Box::new(suspended_font.expect("an unanswered initial drive waits on a font"))
}

fn is_quirk_inherit(property: u16, value: &RetainedStyleValueData) -> bool {
    property == crate::css::property_metadata::property_id::COLOR
        && matches!(
            value.data(),
            StyleValueData::Keyword {
                keyword: crate::css::style_compute::keyword::_LIBWEB_QUIRK_INHERIT
            }
        )
}

impl RetainedState {
    pub(super) fn is_quirks_table(&self, node: StyleNodeID) -> bool {
        self.document_style_computation_inputs.in_quirks_mode
            && self.projection.adjustment_facts(node) & bridge::element_adjustment_fact::IS_TABLE != 0
    }

    // https://quirks.spec.whatwg.org/#the-document%27s-body-element
    // The first HTML body child of the HTML document element supplies the color, wherever the table is.
    pub(super) fn quirks_table_body(&self, node: StyleNodeID) -> Option<StyleNodeID> {
        use bridge::element_adjustment_fact as fact;
        let root = std::iter::successors(Some(node), |&node| self.projection.inheritance_parent(node))
            .find(|&node| self.projection.adjustment_facts(node) & fact::IS_DOCUMENT_ELEMENT != 0)?;
        if self.projection.adjustment_facts(root) & fact::IS_HTML_HTML_ELEMENT == 0 {
            return None;
        }
        std::iter::successors(self.projection.first_element_child(root), |&child| {
            self.projection.next_element_sibling(child)
        })
        .find(|&child| self.projection.adjustment_facts(child) & fact::IS_HTML_BODY_ELEMENT != 0)
    }

    /// The engine: the computed initial values, as an element with no declarations and no parent
    /// computes them, with the groups they assemble into, each holding one reference, and the
    /// color they resolve. Every table is seeded from this one, and an element whose
    /// declarations move none of a non-inherited group's longhands shares the initial group. A
    /// drive that waits on a font names the request to refill before trying again.
    pub(in crate::css::style) fn initial_style(
        &self,
        root: StyleNodeID,
    ) -> Result<ComputedInitialStyle, Box<font_resolution::FontRequest>> {
        let inputs = InitialGroupsInputs::of(&self.document_style_computation_inputs);
        match self.process_style.initial_groups_of(&inputs) {
            Some(shared) => self.initial_style_over(root, &shared),
            None => self.initial_style_driven(root),
        }
    }

    /// The initial values computed from nothing: every longhand is driven and every group built.
    fn initial_style_driven(
        &self,
        root: StyleNodeID,
    ) -> Result<ComputedInitialStyle, Box<font_resolution::FontRequest>> {
        let subject = DriveSubject {
            target: computed::ComputedStyleTarget::new(root, u8::MAX),
            parent: None,
            facts: 0,
        };
        let store = WinnerStore::new(Vec::new());
        let inputs = self.document_style_computation_inputs;
        let mut suspended_font = None;
        // The initial values compute from nothing: from the default groups, which hold no values.
        crate::css::computed_values::with_default_seed(&self.process_style.default_groups, |seed| {
            let mut writer = GroupValuesWriter::seeded_for_child(
                seed,
                seed,
                std::iter::empty(),
                crate::css::computed_longhand_table::LonghandTableFlags::empty(),
                0,
            );
            match self.engine_drive_with(self, subject, &mut writer, None, &store, &inputs, &mut suspended_font) {
                Some(drive::DrivenValues { length, font }) => {
                    let (values, flags, dependency_flags) = writer.finish(&[]);
                    let source = crate::css::table_group_builder::LonghandSource::Values {
                        values: &values,
                        reads: None,
                    };
                    let color_inputs =
                        crate::css::table_group_builder::assembly_color_inputs_from_source(&source, &length);
                    let mut payloads = [std::ptr::null(); crate::css::table_group_builder::group_index::COUNT];
                    for (group, payload) in payloads.iter_mut().enumerate() {
                        // SAFETY: The values were driven for an element with no parent.
                        *payload = unsafe {
                            crate::css::table_group_builder::assemble_group_from_source(
                                &source,
                                group,
                                Some(&font),
                                crate::css::computed_values::GroupShares::new(
                                    &self.process_style.default_groups,
                                    group,
                                    None,
                                ),
                                color_inputs,
                                &length,
                            )
                        };
                    }
                    // The initial groups hold the initial values, each group in its own allocation.
                    // SAFETY: Each payload is a live payload of its group, whose reference the style takes.
                    unsafe { values.put_into(&mut payloads, 0) };
                    let initial_font = super::traversal::InitialFont {
                        first_available_font: font.first_available_font as usize,
                        font_cascade_list: font.font_cascade_list as usize,
                    };
                    let value_facts = values.facts().clone();
                    Ok(ComputedInitialStyle {
                        payloads,
                        value_groups: Some(values.into_groups()),
                        shared: None,
                        value_facts,
                        flags,
                        dependency_flags,
                        color: color_inputs.1,
                        font: initial_font,
                    })
                }
                None => Err(initial_drive_font_request(suspended_font)),
            }
        })
    }

    /// The initial values another document computed from what this one computes them from, which
    /// `shared` holds: only the font group holds anything of this document, its fonts.
    fn initial_style_over(
        &self,
        root: StyleNodeID,
        shared: &Arc<SharedInitialGroups>,
    ) -> Result<ComputedInitialStyle, Box<font_resolution::FontRequest>> {
        use crate::css::computed_values::StyleGroupIndex;
        use crate::css::table_group_builder::group_index;
        let subject = DriveSubject {
            target: computed::ComputedStyleTarget::new(root, u8::MAX),
            parent: None,
            facts: 0,
        };
        let store = WinnerStore::new(Vec::new());
        let inputs = self.document_style_computation_inputs;
        let mut suspended_font = None;
        let held = shared.values();
        let seed = crate::css::computed_values::GroupSeed::new(shared.seed_groups(), &held.value_facts);
        let mut writer = GroupValuesWriter::seeded_for_child(
            seed,
            seed,
            std::iter::empty(),
            held.flags.clone(),
            held.dependency_flags,
        );
        let selected = [0_u64; crate::css::property_metadata::LONGHAND_WORD_COUNT];
        let Some(drive::DrivenValues { length, font }) = self.engine_drive_with(
            self,
            subject,
            &mut writer,
            Some(&selected),
            &store,
            &inputs,
            &mut suspended_font,
        ) else {
            return Err(initial_drive_font_request(suspended_font));
        };
        let (values, _, _) = writer.finish(&[seed]);
        let source = crate::css::table_group_builder::LonghandSource::Values {
            values: &values,
            reads: None,
        };
        let color_inputs = crate::css::table_group_builder::assembly_color_inputs_from_source(&source, &length);
        let mut payloads = std::array::from_fn(|group| match group == group_index::FONT {
            // SAFETY: The values are those of an element with no parent.
            true => unsafe {
                crate::css::table_group_builder::assemble_group_from_source(
                    &source,
                    group_index::FONT,
                    Some(&font),
                    crate::css::computed_values::GroupShares::new(
                        &self.process_style.default_groups,
                        group_index::FONT,
                        None,
                    ),
                    color_inputs,
                    &length,
                )
            },
            false => shared
                .groups()
                .group(StyleGroupIndex::new(group))
                .held()
                .into_retained(),
        });
        // SAFETY: Each payload is a live payload of its group, whose reference the style takes, and the groups
        //         but the font group hold the values already.
        unsafe { values.put_into(&mut payloads, !(1 << group_index::FONT)) };
        let initial_font = super::traversal::InitialFont {
            first_available_font: font.first_available_font as usize,
            font_cascade_list: font.font_cascade_list as usize,
        };
        let computed = ComputedInitialStyle {
            payloads,
            value_groups: None,
            value_facts: held.value_facts.clone(),
            flags: held.flags.clone(),
            dependency_flags: held.dependency_flags,
            color: held.color,
            font: initial_font,
            shared: None,
        };
        if self.process_style.verifies_reads {
            self.verify_initial_style_over(root, shared, &computed, color_inputs.1);
        }
        Ok(ComputedInitialStyle {
            shared: Some(Arc::clone(shared)),
            ..computed
        })
    }

    /// Check that driving every longhand computes what the shared groups hold for this document.
    fn verify_initial_style_over(
        &self,
        root: StyleNodeID,
        shared: &SharedInitialGroups,
        computed: &ComputedInitialStyle,
        color: u32,
    ) {
        let Ok(driven) = self.initial_style_driven(root) else {
            return;
        };
        // SAFETY: The groups take over the references the drive made.
        let groups = unsafe {
            crate::css::computed_values::StyleGroups::adopt(
                driven.payloads,
                crate::css::computed_value_types::StyleBits::INITIAL,
            )
        };
        assert!(
            shared.hold_the_same_as(&groups)
                && driven.flags == computed.flags
                && driven.dependency_flags == computed.dependency_flags
                && driven.color == color
                && driven.color == computed.color
                && driven.value_facts.publication_equals(&computed.value_facts)
                && driven.font == computed.font,
            "a document's initial values are those of the documents it shares initial groups with"
        );
    }

    /// The engine: compute the record of `node` from the cascade winners it decided, against the
    /// records `records` holds for its ancestors, into a table seeded from `initial` and the
    /// inherited values of the parent's table. A winner the engine computes directly absolutizes
    /// against the element's context; the others go through the longhand drive, which then
    /// evaluates only them and the inputs every drive evaluates. An element whose winners all
    /// compute directly does not run the drive. Only the groups the winners move are assembled
    /// into `payloads`; the others share the parent's payload or the initial one. Each payload
    /// holds one reference the caller releases. A winner is the property it decides, whether it
    /// is important, and where it was declared: its source and its index in the source's block,
    /// highest priority first. Answers the frozen table, the element's resolved current color,
    /// and whether the element ran no drive.
    /// The engine: whether the `content` the pseudo-element of `kind` cascades to lets it generate a
    /// box: `none` generates nothing for every kind, and `normal`, the initial value, nothing for a
    /// `::before` or `::after`.
    pub(in crate::css::style) fn pseudo_content_generates(&self, winners: &[Winner], kind: u8) -> bool {
        use crate::css::property_metadata::property_id as prop;
        use crate::css::style_compute::keyword;
        let generated = matches!(kind, pseudo_kind::BEFORE | pseudo_kind::AFTER);
        let Some(&Winner { source, index, .. }) = winners.iter().find(|winner| winner.property == prop::CONTENT) else {
            return !generated;
        };
        let WinnerSource::Rule(rule) = source else {
            return true;
        };
        match self
            .rules
            .written_values_of(rule)
            .get(index)
            .and_then(RetainedStyleValueData::optional_data)
        {
            Some(crate::css::style_value::StyleValueData::Keyword { keyword }) => {
                *keyword != keyword::NONE && (*keyword != keyword::NORMAL || !generated)
            }
            _ => true,
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(in crate::css::style) fn drive_element(
        &self,
        records: &impl drive::DriveRecords,
        node: StyleNodeID,
        parent: Option<(StyleNodeID, u32)>,
        initial: &super::traversal::InitialStyle,
        winners: &[Winner],
        cascade: &dyn CascadeBelow,
        suspended_font: &mut Option<font_resolution::FontRequest>,
        random_requests: &mut Vec<super::random_bases::RandomBaseRequest>,
        custom_properties: super::custom_properties::CustomPropertyStores<'_>,
        group_cache: &mut GroupCache,
        absolutized: &mut crate::css::style_compute::AbsolutizedValues,
        target_pseudo_element: super::PseudoElementTarget,
        root_font: Option<RootFontInputs>,
        group_seeds: GroupSeeds<'_>,
        quirks_color: Option<&RetainedStyleValueData>,
    ) -> Option<ComputedElement> {
        use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, LONGHAND_WORD_COUNT, property_id as prop};
        use crate::css::style_compute::{
            DIRECTION_COUNT, LOGICAL_ALIAS_BIT, PHYSICAL_TO_LOGICAL_BIT, WRITING_MODE_COUNT,
            map_logical_alias_to_physical, map_physical_to_logical_alias, table_row_bits,
        };
        use crate::css::table_group_builder::group_index;

        // Root-relative lengths resolve against the font of the document element's record as the
        // pass has it, where the pass knows one, rather than the inputs installed before.
        let mut inputs = self.document_style_computation_inputs;
        if let Some(root_font) = root_font {
            root_font.apply_to(&mut inputs);
        }
        let GroupSeeds {
            seeds,
            parent: seeded_parent,
        } = group_seeds;
        let parent_view = match parent {
            Some((parent, _)) => Some(records.assigned_record_view(parent)?),
            None => None,
        };
        let parent_longhands = parent_view.as_ref().map(computed::StyleRecordView::longhands);
        let parent_overlay = parent_view.as_ref().and_then(|view| view.animated_overlay);
        let target_pseudo_kind = target_pseudo_element.kind;
        // A pseudo-element's computation reads only the facts about its element's markup language.
        let is_pseudo_element = target_pseudo_kind != u8::MAX;
        let declared_only = cascade.declared_only();
        let facts = declared_only.map_or_else(|| self.projection.adjustment_facts(node), |own| own.facts);
        let facts = match is_pseudo_element {
            true => facts & PSEUDO_ELEMENT_ADJUSTMENT_FACTS,
            false => facts,
        };

        // Which winners compute directly, with their values, and which need the drive.
        let element_declarations = [
            ElementDeclarationKind::InlineStyle,
            ElementDeclarationKind::PresentationalHint,
            ElementDeclarationKind::SvgPresentationAttribute,
        ]
        .map(|kind| {
            match declared_only {
                Some(own) => Some(own.declarations.declarations(kind)),
                None => self.element_declarations.declarations(node, kind),
            }
            .map(|declarations| (kind, declarations))
        });
        let parent_values = ParentValues {
            longhands: parent_longhands,
            overlay: parent_overlay,
        };
        let parent_value = |property: u16| parent_values.value(property);
        let defaulting = WinnerDefaulting {
            parent: parent_values,
            winners,
            initial,
        };
        // The written values of the declarations live for the pass, so only substituted and
        // defaulted ones are held here.
        let mut easy = smallvec::SmallVec::new();
        let mut hard = smallvec::SmallVec::new();
        let mut native_font = smallvec::SmallVec::new();
        let mut direct_inheritance = smallvec::SmallVec::new();
        let mut substituted = smallvec::SmallVec::new();
        let mut deciding = smallvec::SmallVec::new();
        let mut keyword_aliases = smallvec::SmallVec::new();
        let mut reads = ElementWinnerReads::default();
        let mut decided = DecidedWinners {
            easy: &mut easy,
            hard: &mut hard,
            native_font: &mut native_font,
            direct_inheritance: &mut direct_inheritance,
            substituted: &mut substituted,
            deciding: &mut deciding,
            keyword_aliases: &mut keyword_aliases,
            reads: &mut reads,
        };
        // A winner that needs nothing but its value absolutized against the element's context, with
        // what it computes against known from how it was written, is applied as it is. An element
        // whose every winner is one takes no drive, whatever it declares.
        let takes_no_drive = parent_view.is_some()
            && !pseudo_kind::is_highlight(target_pseudo_kind)
            && parent_longhands.is_some_and(|longhands| longhands.effective_zoom() == 1.0);
        let is_select = !is_pseudo_element
            && self.element_construction_facts(node) & bridge::element_construction_fact::IS_HTML_SELECT_ELEMENT != 0;
        let may_revert_native_appearance = !cascade.native_appearance_sources().is_empty()
            && (is_select && winners.iter().any(|winner| cascade.disables_native_appearance(winner))
                || !winners.iter().any(|winner| {
                    winner.property == prop::APPEARANCE
                        && matches!(
                            self.declaration_of(&element_declarations, winner.source, winner.index)
                                .1
                                .data(),
                            StyleValueData::Keyword {
                                keyword: crate::css::style_compute::keyword::AUTO
                            }
                        )
                }));
        let mut plain_dependencies = (takes_no_drive && !may_revert_native_appearance).then_some(0_u32);
        let mut plain_block = None;
        for &Winner {
            property,
            source,
            index,
            ..
        } in winners
        {
            let Some(dependencies) = plain_dependencies else {
                break;
            };
            // NB: A block's winners come one after another.
            if plain_block.is_none_or(|(held, _)| held != source) {
                plain_block = Some((
                    source,
                    match source {
                        WinnerSource::Rule(rule) => {
                            crate::css::style::element_declarations::ElementDeclarations::of_parts(
                                self.rules.declared_properties_of(rule),
                                self.rules.written_values_of(rule),
                                self.rules.written_value_checks_of(rule),
                            )
                        }
                        WinnerSource::Element(kind) => {
                            let (_, declarations) = element_declarations
                                .iter()
                                .flatten()
                                .find(|(declarations_kind, _)| *declarations_kind == kind)
                                .expect("the style engine answers every row");
                            *declarations
                        }
                    },
                ));
            }
            let (_, block) = plain_block.expect("the block was just taken");
            let checks = block.checks(index);
            let declaration = block
                .declared_property(index)
                .expect("the style engine answers every row");
            let written = block.written(index);
            if !checks.is_plain()
                || declaration.operator() != CascadeOperator::Declared
                || is_quirk_inherit(property, written)
            {
                plain_dependencies = None;
                break;
            }
            let prepared = checks.dependencies();
            let value = match checks.is_shorthand() {
                true => shorthand_longhand_data(property, written.data()).expect("the style engine answers every row"),
                false => written,
            };
            decided.easy.push((
                property,
                std::borrow::Cow::Borrowed(value),
                Some(winner_store::unpack_dependencies(prepared)),
                checks.known_computation(),
            ));
            decided.direct_inheritance.push((property, false));
            decided.reads.environment_reads |= property_environment_reads(property);
            plain_dependencies = Some(dependencies | (prepared & winner_store::DEPENDENCY_BITS));
        }
        if plain_dependencies.is_none() {
            decided.easy.clear();
            decided.direct_inheritance.clear();
            decided.reads.environment_reads = StyleEnvironment::default();
        }
        if let Some(dependencies) = plain_dependencies {
            let dependencies = winner_store::unpack_dependencies(dependencies);
            decided.reads.reads_root_font = dependencies.root_font_reads;
            decided.reads.reads_font_metric_lengths = dependencies.font_metric_relative_length;
            decided.reads.reads_own_font_metric_lengths = dependencies.font_metric_relative_length;
            decided.reads.environment_reads |= dependency_environment_reads(dependencies);
        }
        let is_plain = plain_dependencies.is_some();
        // NB: A winner decides as it is classified, in the order of the winners, until one rolls back.
        let rolls_back = may_revert_native_appearance
            || !is_plain
                && winners.iter().any(|&winner| {
                    let classified = self.classify_winner(
                        &element_declarations,
                        custom_properties,
                        winner.property,
                        winner.source,
                        winner.index,
                        quirks_color,
                    );
                    let rolls_back = classified.rolls_back();
                    if !rolls_back {
                        decided.take(winner, classified, &defaulting);
                    }
                    rolls_back
                });
        if rolls_back {
            self.decide_rolling_back(
                &mut decided,
                winners,
                cascade,
                &element_declarations,
                custom_properties,
                &defaulting,
                is_select,
                quirks_color,
            );
        }
        let ElementWinnerReads {
            element_dependent,
            parent_reset_groups,
            reads_sibling_position,
            reads_root_font,
            reads_font_metric_lengths,
            reads_own_font_metric_lengths,
            reads_parent_font_metric_lengths,
            mut environment_reads,
            substitution_reads,
            custom_property_reads,
            reads_unnamed_custom_properties,
            undeclared_by_revert,
        } = reads;
        // Both longhands of a logical pair take their value from the one declared with higher
        // priority, so where the alias's physical counterpart is declared as well, the alias's
        // keyword computes directly only where the two inherit alike, and so mark the pair alike.
        keyword_aliases.retain(|&mut (alias, physical, inherits)| {
            let alike = direct_inheritance
                .iter()
                .all(|&(property, inherited)| property != physical || inherited == inherits);
            if !alike {
                easy.retain(|(property, ..)| *property != alias);
                hard.push(alias);
            }
            alike
        });
        let winners = match is_plain {
            true => winners,
            false => &deciding[..],
        };
        let mut groups = 0_u32;
        for winner in winners {
            groups |= moved_longhand_groups(winner.property);
        }
        // A drive evaluates the box inputs itself, so with a drive they are the drive's.
        // A zoom scales the computed values of longhands the element does not declare, such as the
        // font size it inherits or the initial widths of its borders, so an element declaring one
        // or inheriting a zoom other than one has every longhand driven.
        // https://drafts.csswg.org/css-pseudo-4/#highlight-cascade
        // A highlight pseudo-element inherits from another one than its element, which only a drive
        // of every longhand reads.
        // https://drafts.csswg.org/css-color-adjust-1/#color-scheme-effect
        // The root's initial values, such as the `canvastext` of color, resolve against the color
        // scheme it uses, which the initial values the seed holds were not computed under.
        let drives_everything = parent_view.is_none()
            || pseudo_kind::is_highlight(target_pseudo_kind)
            || winners.iter().any(|winner| winner.property == prop::ZOOM)
            || parent_longhands.is_some_and(|longhands| longhands.effective_zoom() != 1.0);
        // A drive of every longhand computes the color scheme and the widths of borders it does
        // not declare against the document's environment.
        if drives_everything {
            environment_reads |= StyleEnvironment::COLOR_SCHEME | StyleEnvironment::DEVICE_PIXEL_RATIO;
        }
        // The used line height the font group holds reads a line-height computing natively.
        if !native_font.is_empty() {
            groups |= 1 << group_index::FONT;
        }
        // The document element builds every group, its font group against the document's initial
        // font.
        let builds_font = groups & (1 << group_index::FONT) != 0 || parent_view.is_none();
        // An element whose font group moves resolves its font itself where its font longhands
        // compute natively against its parent's font, which reads no viewport, and nothing
        // zooms the sizes.
        // NB: The line-height the adjustments of an input or a select element settle, which its
        //     font group holds, is a drive's.
        let resolves_font = builds_font
            && parent_view
                .as_ref()
                .is_none_or(|view| view.dependency_flags & FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS == 0)
            && !(inputs.root_effective_zoom > 0.0 && inputs.root_effective_zoom != 1.0)
            && facts
                & (bridge::element_adjustment_fact::CHECK_INPUT_LINE_HEIGHT
                    | bridge::element_adjustment_fact::FORCE_LINE_HEIGHT_NORMAL)
                == 0;
        // NB: A font size inherited across a change from `font-family: monospace` to another family,
        //     and a keyword font size in that family, are recascaded, which only a drive does.
        let parent_font_family_is_monospace = parent_view.as_ref().is_some_and(|view| {
            crate::css::computed_value_views::ComputedValuesView::of(view.payloads)
                .font()
                .font_family
                .data()
                .is_some_and(crate::css::style_compute::font_family_is_monospace)
        });
        let declared_font_value = |property: u16| {
            native_font
                .iter()
                .map(|(declared, value)| (*declared, value.optional_data()))
                .chain(
                    easy.iter()
                        .map(|(declared, value, ..)| (*declared, value.optional_data())),
                )
                .find(|(declared, _)| *declared == property)
                .and_then(|(_, value)| value)
        };
        let recascades_font_size = parent_font_family_is_monospace
            && (declared_font_value(prop::FONT_FAMILY)
                .is_some_and(|value| !crate::css::style_compute::font_family_is_monospace(value))
                || matches!(
                    declared_font_value(prop::FONT_SIZE),
                    Some(StyleValueData::Keyword { .. })
                ));
        let runs_drive =
            drives_everything || !hard.is_empty() || (builds_font && !resolves_font) || recascades_font_size;
        // A drive maps a logical alias by the writing mode and direction it computes, and marks
        // the pair itself.
        if runs_drive {
            // NB: The drive builds the font group from the table as it ends its font phases, so
            //     the longhands the font group carries compute in it rather than after it.
            hard.extend(native_font.drain(..).map(|(property, _)| property));
            easy.retain(|(property, ..)| {
                let is_input = crate::css::style_compute::is_required_driver_input(*property)
                    || property_feeds_box_type_transformation(*property)
                    || font_group_carries_longhand(*property)
                    || keyword_aliases.iter().any(|&(alias, ..)| alias == *property);
                if is_input {
                    hard.push(*property);
                }
                !is_input
            });
        } else {
            for &(alias, physical, inherits) in &keyword_aliases {
                direct_inheritance.push((alias, inherits));
                direct_inheritance.push((physical, inherits));
            }
            direct_inheritance.extend(native_font.iter().map(|&(property, _)| (property, false)));
        }
        // https://drafts.csswg.org/css-backgrounds-3/#layering
        // The background layer longhands repeat to as many layers as background-image has, which
        // the drive coordinates them to as it computes background-image.
        if hard.contains(&prop::BACKGROUND_IMAGE) {
            easy.retain(|(property, ..)| {
                let is_layer = crate::css::style_compute::BACKGROUND_LAYER_LONGHANDS.contains(property);
                if is_layer {
                    hard.push(*property);
                }
                !is_layer
            });
        }

        let mut selected = [0_u64; LONGHAND_WORD_COUNT];
        let mut select = |property: u16, groups: &mut u32| {
            let index = usize::from(property - FIRST_LONGHAND_PROPERTY_ID);
            selected[index / 64] |= 1 << (index % 64);
            *groups |= moved_longhand_groups(property);
        };
        for &property in &hard {
            select(property, &mut groups);
            let bits = table_row_bits(property);
            if bits & (LOGICAL_ALIAS_BIT | PHYSICAL_TO_LOGICAL_BIT) != 0 {
                for writing_mode in 0..WRITING_MODE_COUNT as u8 {
                    for direction in 0..DIRECTION_COUNT as u8 {
                        let counterpart = if bits & LOGICAL_ALIAS_BIT != 0 {
                            map_logical_alias_to_physical(property, writing_mode, direction)
                        } else {
                            map_physical_to_logical_alias(property, writing_mode, direction)
                        };
                        select(counterpart, &mut groups);
                    }
                }
            }
            // A line's width computes to zero when its style is `none` or `hidden`.
            let partner = match property {
                prop::BORDER_TOP_STYLE => prop::BORDER_TOP_WIDTH,
                prop::BORDER_RIGHT_STYLE => prop::BORDER_RIGHT_WIDTH,
                prop::BORDER_BOTTOM_STYLE => prop::BORDER_BOTTOM_WIDTH,
                prop::BORDER_LEFT_STYLE => prop::BORDER_LEFT_WIDTH,
                prop::OUTLINE_STYLE => prop::OUTLINE_WIDTH,
                prop::COLUMN_RULE_STYLE => prop::COLUMN_RULE_WIDTH,
                _ => continue,
            };
            select(partner, &mut groups);
        }

        // The animated values a parent whose animations compose hands down over the values of its
        // record.
        let inherited_overrides =
            |seeded: &'_ std::sync::Arc<super::pipeline::Record>| -> Vec<(u16, RetainedStyleValueData)> {
                computed::ViewLonghands::of_record(seeded)
                    .inherited_overrides(parent_overlay)
                    .collect()
            };
        // The element's values start from its parent's groups where those hold the values of the
        // parent's record, with the animated values the parent hands down, and the document
        // element's from the initial ones. The values of a parent no record of the pass holds are
        // written over the initial groups. The drive and the direct computation both write into
        // them.
        let flags = match parent_view {
            Some(_) => crate::css::computed_longhand_table::LonghandTableFlags::of_child_seed(&initial.flags),
            None => crate::css::computed_longhand_table::LonghandTableFlags::of_drive_copy(&initial.flags),
        };
        let overrides_of_seed = match (parent_view.as_ref(), seeded_parent) {
            (None, None) => Some(Vec::new()),
            (Some(_), Some(seeded)) if parent_longhands.is_some_and(|longhands| longhands.are_of_record(seeded)) => {
                Some(inherited_overrides(seeded))
            }
            _ => None,
        };
        let mut writer = GroupValuesWriter::seeded(
            seeds[usize::from(overrides_of_seed.is_none())],
            seeds[1],
            flags,
            initial.dependency_flags,
        );
        match overrides_of_seed {
            Some(overrides) => writer.inherit(seeds[1], overrides.into_iter()),
            None => {
                let parent_longhands = parent_longhands.expect("the style engine answers every row");
                writer.inherit(
                    seeds[1],
                    crate::css::computed_values::GroupValueLayout::inherited_longhands()
                        .filter_map(|property| Some((property, parent_longhands.handle(property)?.clone())))
                        .chain(parent_longhands.inherited_overrides(parent_overlay)),
                );
                writer.set_effective_zoom(parent_longhands.effective_zoom());
                writer.set_effective_color_scheme(parent_longhands.effective_color_scheme());
            }
        }

        // The inputs every drive evaluates move their groups only when their values do.
        let seeded_bits = writer.bits();

        let box_type_input = self.box_type_transformation_input_with(
            records,
            facts,
            match (is_pseudo_element, target_pseudo_kind) {
                (true, pseudo_kind::BACKDROP) => crate::css::style_compute::StyleAdjustmentTarget::Backdrop,
                (true, _) => crate::css::style_compute::StyleAdjustmentTarget::PseudoElement,
                (false, _) => crate::css::style_compute::StyleAdjustmentTarget::Element,
            },
            parent.map(|(parent, _)| parent),
        );
        let is_th_element = facts & bridge::element_adjustment_fact::IS_TH != 0;
        // https://drafts.csswg.org/css-ui/#appearance-disabling-properties
        // NB: Only an element whose appearance is not none can have a native appearance to disable. Leaving the flag
        //     clear for every other element keeps their author backgrounds and borders from splitting style groups.
        let appearance_is_none = |writer: &GroupValuesWriter<'_>| {
            matches!(
                writer.get(prop::APPEARANCE).map(RetainedStyleValueData::data),
                Some(StyleValueData::Keyword { keyword }) if *keyword == crate::css::style_compute::keyword::NONE
            )
        };
        // A container-relative length never computes directly, so only a drive resolves one.
        let mut container_units = 0;
        let (length, font, author_disables_native_appearance) = if runs_drive {
            let store = WinnerStore::new(
                winners
                    .iter()
                    .zip(&substituted)
                    .rev()
                    .map(
                        |(
                            &Winner {
                                property,
                                important,
                                source,
                                index,
                            },
                            substituted,
                        )| {
                            let value = match (substituted, source, declared_only) {
                                (Some(value), ..) => WinnerValue::Substituted {
                                    value: value.clone(),
                                    source,
                                },
                                // No node holds the declarations of an element no rule reaches.
                                (None, WinnerSource::Element(kind), Some(own)) => WinnerValue::Substituted {
                                    value: own.declarations.declarations(kind).written(index).clone(),
                                    source,
                                },
                                (None, ..) => WinnerValue::Written { node, source, index },
                            };
                            let origin = cascade.priority_of(source, important).cascade_origin();
                            WinnerDeclaration::new(property, important, value, origin)
                        },
                    )
                    .collect(),
            );
            container_units = store.container_unit_mask(self);
            // https://drafts.csswg.org/css-values-5/#random-caching
            // A random function computes against the base value its random caching key draws
            // once. The keys not drawn yet are drawn between passes, and the element waits.
            let undrawn = store.undrawn_random_keys(self, node);
            if !undrawn.is_empty() {
                random_requests.extend(undrawn);
                return None;
            }
            let subject = DriveSubject {
                target: computed::ComputedStyleTarget::of_pseudo_element(node, target_pseudo_element),
                parent: parent.map(|(parent, _)| parent),
                facts,
            };
            let drive::DrivenValues { length, font } = self.engine_drive_with(
                records,
                subject,
                &mut writer,
                (!drives_everything).then_some(&selected[..]),
                &store,
                &inputs,
                suspended_font,
            )?;
            let scheme = u8::try_from(writer.effective_color_scheme()).ok();
            // A drive of every longhand computed the winners that compute directly too.
            if !drives_everything
                && !crate::css::style_compute::compute_declared_values(
                    &mut writer,
                    easy.iter()
                        .map(|(property, value, dependencies, known)| (*property, &**value, *dependencies, *known)),
                    &length,
                    scheme,
                    &box_type_input,
                    is_th_element,
                    false,
                    Some(&selected),
                    absolutized,
                    self.document_style_computation_inputs.device_pixels_per_css_pixel,
                )
            {
                unreachable!("the style engine answers every row");
            }
            let author_disables_native_appearance = !appearance_is_none(&writer)
                && crate::css::style_compute::has_author_value_disabling_native_appearance(
                    &store.view(self),
                    &undeclared_by_revert,
                );
            (length, Some(font), author_disables_native_appearance)
        } else {
            // https://drafts.csswg.org/css-fonts/#font-size-prop
            // NB: The document element's font resolves against the document's initial font, as in
            //     the font phase of a drive.
            let parent_length = match parent_view.as_ref() {
                Some(parent_view) => {
                    Self::length_from_parent_font(&inputs, parent_view).expect("the style engine answers every row")
                }
                None => Self::length_from_initial_font(&inputs),
            };
            let parentless_font_size = parent_view
                .is_none()
                .then(|| crate::css::css_pixels::CssPixels::from_raw(inputs.initial_font_size_raw));
            let scheme = u8::try_from(writer.effective_color_scheme()).ok();
            // The font longhands compute against the parent's font, line-height against the
            // element's own font, and the other values against the element's own font and line
            // height.
            let compute_font =
                |values: &mut GroupValuesWriter<'_>,
                 line_height: bool,
                 length: &crate::css::style_compute::FfiLengthResolutionContext| {
                    crate::css::style_compute::compute_font_values(
                        values,
                        native_font
                            .iter()
                            .filter(|&&(property, _)| (property == prop::LINE_HEIGHT) == line_height)
                            .map(|(property, value)| (*property, &**value)),
                        length,
                        inputs.default_font_size_raw,
                        parentless_font_size,
                    )
                };
            if !compute_font(&mut writer, false, &parent_length) {
                unreachable!("the style engine answers every row");
            }
            // The element's font, where it resolves one, and the length context of its values.
            let (font, length) = match resolves_font {
                false => (None, parent_length),
                true => {
                    let (font, length) = self.resolve_own_font(
                        node,
                        &mut writer,
                        &inputs,
                        &parent_length,
                        parent_view.is_none(),
                        |values, length| compute_font(values, true, length),
                        suspended_font,
                    )?;
                    (Some(font), length)
                }
            };
            if !crate::css::style_compute::compute_declared_values(
                &mut writer,
                easy.iter()
                    .map(|(property, value, dependencies, known)| (*property, &**value, *dependencies, *known)),
                &length,
                scheme,
                &box_type_input,
                is_th_element,
                true,
                None,
                absolutized,
                self.document_style_computation_inputs.device_pixels_per_css_pixel,
            ) {
                unreachable!("the style engine answers every row");
            }
            // NB: None of these winners reverts, so each is the cascaded value of its property.
            let author_disables_native_appearance =
                !appearance_is_none(&writer) && winners.iter().any(|winner| cascade.disables_native_appearance(winner));
            (length, font, author_disables_native_appearance)
        };
        // https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
        // A select's appearance in the devolved state, as well as its appearance when the computed value of its
        // 'appearance' property is 'menulist-button', is that of a drop-down box.
        let is_menulist_button_select = is_select
            && matches!(
                writer.get(prop::APPEARANCE).map(RetainedStyleValueData::data),
                Some(StyleValueData::Keyword { keyword })
                    if *keyword == crate::css::style_compute::keyword::MENULIST_BUTTON
            );
        writer.set_native_appearance_disabled(author_disables_native_appearance || is_menulist_button_select);
        // https://html.spec.whatwg.org/multipage/rendering.html#margin-collapsing-quirks
        // Layout ignores some margins the user agent's style sheet sets where they collapse into the start or end of
        // a quirks-mode body or table cell, so it reads which margins those are. Only a quirks-mode document
        // records them, so they split no style groups anywhere else.
        if self.document_style_computation_inputs.in_quirks_mode {
            let (writing_mode, direction) = crate::css::style_compute::writing_mode_and_direction_of(
                writer.get(prop::WRITING_MODE),
                writer.get(prop::DIRECTION),
            );
            writer.set_user_agent_margin_sides(user_agent_margin_sides(
                winners,
                |winner| cascade.priority_of(winner.source, winner.important),
                writing_mode,
                direction,
            ));
        }
        let required_moved = crate::css::style_compute::REQUIRED_DRIVER_INPUTS
            .iter()
            .filter(|&&property| writer.moved_from_seed(property, seeded_bits))
            .fold(0, |groups, &property| groups | moved_longhand_groups(property));
        let (values, mut flags, dependency_flags) = writer.finish(&seeds);
        // NB: The flags keep the cascaded font size, which the monospace recascade of a
        //     descendant reads, as a drive's table does.
        if let Some((_, font_size)) = native_font.iter().find(|&&(property, _)| property == prop::FONT_SIZE) {
            flags.set_raw_cascaded_font_size(Some(font_size.clone().into_owned()));
        }
        // NB: A value computed after it was inherited, such as an overflow keyword the other
        //     overflow longhand turns or a display the box adjustments change, is no longer
        //     inherited, as in a drive.
        let computed_value = |property: u16| values.value(property);
        // NB: Only a winner taking its parent's value is compared with it: no other is inherited.
        for &(property, inherits) in &direct_inheritance {
            let inherited = inherits
                && (table_row_bits(property) & LOGICAL_ALIAS_BIT != 0
                    || computed_value(property).optional_data()
                        == parent_value(property).and_then(RetainedStyleValueData::optional_data));
            flags.set_inherited(property, inherited);
        }
        // NB: An important declaration wins over the animations of its property, which read from
        //     the table whether it won. A drive marks the longhands it evaluated; the ones computing
        //     directly are marked here.
        for &Winner {
            property, important, ..
        } in winners
        {
            if important && table_row_bits(property) & LOGICAL_ALIAS_BIT == 0 {
                flags.set_important(property, true);
            }
        }
        groups |= required_moved;

        let parent_in_display_none_subtree = parent_view.as_ref().is_some_and(|view| {
            view.dependency_flags & crate::css::computed_longhand_table::IN_DISPLAY_NONE_SUBTREE != 0
        });
        let display_is_none = crate::css::style_compute::display_of(values.value(prop::DISPLAY)).is_none();
        let mut facts = super::pipeline::RecordFacts::of_values(
            |property| values.value(property),
            dependency_flags,
            parent_in_display_none_subtree || display_is_none,
        );
        // https://drafts.csswg.org/css-display-3/#transformations
        // If an inline box (inline flow) is inlinified, it recursively inlinifies all of its in-flow children, so that
        // no block-level descendants break up the inline formatting context in which it participates.
        if box_type_input.parent_inlinifies {
            facts.set_in_ruby_context();
        }
        // Every group but the font group builds from the element's group values.
        let group_values = crate::css::table_group_builder::LonghandSource::Values {
            values: &values,
            reads: None,
        };
        let color_inputs = match parent {
            Some(_) if seeded_parent.is_some() && values.keeps_the_color_of(seeds[0]) => (
                crate::css::table_group_builder::used_color_scheme_of_source(&group_values),
                seeds[0].current_color(),
            ),
            _ => crate::css::table_group_builder::assembly_color_inputs_from_source(&group_values, &length),
        };
        let current_color = color_inputs.1;
        // Groups holding colors resolved against `currentcolor` resolve again where the element's
        // color differs from the one their shared payload resolved against.
        let current_color_groups = values.facts().current_color_groups();
        let inherited_groups = (1_u32 << ENGINE_INHERITED_GROUP_COUNT) - 1;
        let parent_color = parent.map_or(initial.color, |(_, color)| color);
        if parent_color != current_color {
            groups |= current_color_groups & inherited_groups;
        }
        if initial.color != current_color {
            groups |= current_color_groups & !inherited_groups;
        }
        // NB: The misc layout group holds whether an author declaration disables the native appearance, and which
        //     margins the user agent's style sheet sets, which no longhand's value says.
        if values.facts().native_appearance_disabled() || values.facts().user_agent_margin_sides() != 0 {
            groups |= 1 << group_index::MISC_LAYOUT;
        }
        // The document element's groups all build against no parent.
        if parent_view.is_none() || drives_everything {
            groups = (1 << group_index::COUNT) - 1;
        }
        // Without a drive, the element's font is its parent's.
        if font.is_none() {
            groups &= !(1 << group_index::FONT);
        }

        // NB: A group that is not built and whose values are the shared group's own is the parent's
        //     or the initial one, taken without a reference of its own: a record sharing its set
        //     needs none, and one that does not counts it as it makes its own set.
        let parent_payloads = parent_view
            .as_ref()
            .map_or([std::ptr::null(); group_index::COUNT], |view| view.payloads.pointers());
        let initial_payloads = initial.payloads.pointers();
        // The lookups of the groups assembled anew, which the cache takes the groups for once they
        // hold their values.
        let mut assembled: smallvec::SmallVec<[GroupLookup<'_>; 4]> = smallvec::SmallVec::new();
        let group_inputs = GroupCache::inputs(&values, color_inputs.0, &length);
        // The groups the cache had, which hold the element's values.
        let mut found_holding = 0_u32;
        let mut payloads = [std::ptr::null(); group_index::COUNT];
        let mut borrowed = crate::css::computed_values::BorrowedGroups::default();
        for (group, payload) in payloads.iter_mut().enumerate() {
            let parent_payload = parent_payloads[group];
            *payload = if groups & (1 << group) != 0 {
                let key = (group != group_index::FONT && group_cache.worth_looking_for(group)).then(|| {
                    // A group holding plain `currentcolor` for its reader is the same whatever the
                    // element's color.
                    let reads_current_color = current_color_groups & (1 << group) != 0
                        || crate::css::table_group_builder::GROUPS_HOLDING_CURRENT_COLOR_FOR_THEIR_READER
                            & (1 << group)
                            == 0;
                    GroupCache::key(
                        &values,
                        group,
                        reads_current_color.then_some(current_color),
                        &group_inputs,
                    )
                });
                let found = key.as_ref().and_then(|key| group_cache.find(key));
                if key.is_some() {
                    match found {
                        Some(_) => group_cache.hits[group] += 1,
                        None => group_cache.misses[group] += 1,
                    }
                }
                match found {
                    // SAFETY: The cache holds the payload, which is a live background group.
                    Some(payload) if group == crate::css::table_group_builder::group_index::BACKGROUND => unsafe {
                        crate::css::table_group_builder::patch_background_color(
                            &group_values,
                            payload,
                            crate::css::computed_values::GroupShares::new(
                                &self.process_style.default_groups,
                                group,
                                crate::css::computed_values::GroupPayloadRef::new(group, parent_payload),
                            ),
                            color_inputs,
                            &length,
                        )
                    },
                    Some(payload) => {
                        crate::css::computed_values::retain_group_payload(group, payload);
                        found_holding |= 1 << group;
                        payload
                    }
                    None => {
                        // SAFETY: The parent payloads are live for the parent's record.
                        let parent = crate::css::computed_values::GroupShares::new(
                            &self.process_style.default_groups,
                            group,
                            unsafe { crate::css::computed_values::GroupPayloadRef::new(group, parent_payload) },
                        );
                        let payload = if group == group_index::SVG_RESET
                            && let Some(built) = values.svg_reset_with_geometry(initial.group_seed())
                        {
                            crate::css::computed_values::build_svg_reset_group_payload(group, built, parent)
                        } else {
                            // SAFETY: The parent payloads are live for the parent's record.
                            unsafe {
                                crate::css::table_group_builder::assemble_group_from_source(
                                    &group_values,
                                    group,
                                    font.as_ref(),
                                    parent,
                                    color_inputs,
                                    &length,
                                )
                            }
                        };
                        assembled.extend(key);
                        payload
                    }
                }
            } else {
                let shared = match group < ENGINE_INHERITED_GROUP_COUNT && !parent_payload.is_null() {
                    true => parent_payload,
                    false => initial_payloads[group],
                };
                match values.hold_the_seed(group, shared) && borrowed.note_if_of_a_set(group) {
                    true => {}
                    false => crate::css::computed_values::retain_group_payload(group, shared),
                }
                shared
            };
        }
        // SAFETY: Each payload is a live payload of its group holding a reference for the element,
        //         but the borrowed ones, whose values are the very values the element holds.
        unsafe { values.put_into(&mut payloads, found_holding) };
        if self.process_style.verifies_reads {
            Self::verify_value_built_groups(
                &values,
                &payloads,
                groups,
                color_inputs,
                &length,
                &self.process_style.default_groups,
            );
        }
        for lookup in &assembled {
            group_cache.insert(lookup, payloads[lookup.group]);
        }
        drop(assembled);
        // https://drafts.csswg.org/css-values-4/#font-relative-lengths
        // NB: A length relative to a metric of a first available font reads that font, so the faces still loading ahead
        //     of it start loading, as a rendered code point starts the load of the face it falls in. A font-size reads
        //     the parent's font, a root-relative length the document element's, and any other length the element's own.
        let want_first_available_font_loads = |font: &crate::css::computed_value_types::FontValues| {
            if let Some(list) = font.frozen_font_list.list() {
                list.want_first_available_font_loads();
            }
        };
        // SAFETY: The payloads and views hold live font groups.
        let own_font = || unsafe {
            payloads[group_index::FONT]
                .cast::<crate::css::computed_value_types::FontValues>()
                .as_ref()
        };
        let view_font = |view: &computed::StyleRecordView<'_>| unsafe {
            view.payloads[group_index::FONT]
                .cast::<crate::css::computed_value_types::FontValues>()
                .deref()
        };
        if reads_own_font_metric_lengths && let Some(font) = own_font() {
            want_first_available_font_loads(font);
        }
        if reads_parent_font_metric_lengths && let Some(parent_view) = &parent_view {
            want_first_available_font_loads(view_font(parent_view));
        }
        if reads_root_font == RootFontReads::Metrics {
            match &parent_view {
                None => {
                    if let Some(font) = own_font() {
                        want_first_available_font_loads(font);
                    }
                }
                Some(_) => {
                    let document_element =
                        std::iter::successors(Some(node), |&ancestor| self.projection.inheritance_parent(ancestor))
                            .last();
                    if let Some(root_view) = document_element.and_then(|root| records.assigned_record_view(root)) {
                        want_first_available_font_loads(view_font(&root_view));
                    }
                }
            }
        }
        let style_bits = values.style_bits();
        let value_facts = values.into_facts();
        Some(ComputedElement {
            flags,
            facts,
            value_facts,
            // SAFETY: Each payload holds a reference for the element but the borrowed ones, which
            //         are groups of the parent's or the initial style the element shares.
            groups: unsafe {
                crate::css::computed_values::ComputedGroups::new(payloads, style_bits, current_color, borrowed)
            },
            element_dependent,
            custom_property_reads: super::custom_property_cascade::LonghandCustomPropertyReads::new(
                custom_property_reads,
                reads_unnamed_custom_properties,
            ),
            reads: super::records::ComputationReads {
                parent_reset_groups,
                reads_sibling_position,
                reads_root_font,
                reads_font_metric_lengths,
                environment_reads,
                reads_attributes: false,
                container_units,
                display_none_is_animated: false,
            },
            length: crate::css::style_compute::FfiLengthResolutionContext {
                resolved_viewport_relative_length: std::ptr::null_mut(),
                ..length
            },
            substitution_reads,
        })
    }

    /// Checks that each group `groups` names, as the element takes it, shared, found in the cache
    /// or assembled, is the group its values build anew, reading only what the cache keys cover.
    /// This is what LIBWEB_VERIFY_STYLE_CHUNKS asks of every element.
    fn verify_value_built_groups(
        values: &GroupValues<'_>,
        payloads: &[*const std::ffi::c_void; crate::css::table_group_builder::group_index::COUNT],
        groups: u32,
        (used_color_scheme, current_color): (u8, u32),
        length: &crate::css::style_compute::FfiLengthResolutionContext,
        defaults: &crate::css::computed_values::DefaultGroups,
    ) {
        use crate::css::table_group_builder::{LonghandSource, group_index, rebuild_group_from_source};
        for group in (0..group_index::COUNT).filter(|group| groups & (1 << group) != 0) {
            // The payload handles holding values hold the very values the element computed.
            // SAFETY: The element's payloads are live groups of their indices.
            let payload = unsafe { crate::css::computed_values::GroupPayloadRef::new(group, payloads[group]) }
                .expect("an element holds a group of each index");
            for (property, place) in GroupValueLayout::handles_of(group) {
                let (held, computed) = (
                    crate::css::computed_values::value_at(payload, place),
                    values.value(property),
                );
                if held.pointer() != computed.pointer() && held != computed {
                    ak::warnln!(
                        "style group {group} holds another value of longhand {property} than the element computed"
                    );
                    std::process::abort();
                }
            }
            // NB: The font group builds from platform font resources besides the values.
            let source = LonghandSource::Values {
                values,
                reads: Some(GroupValueLayout::get().reads_of(group)),
            };
            let Some(built) = rebuild_group_from_source(
                &source,
                group,
                crate::css::computed_values::GroupShares::new(defaults, group, None),
                current_color,
                used_color_scheme,
                Some(length),
            ) else {
                continue;
            };
            // SAFETY: Both payloads are live payloads of the group.
            let equal =
                unsafe { crate::css::computed_values::style_group_payloads_equal(group, built, payloads[group]) };
            crate::css::computed_values::release_group_payload(group, built);
            if !equal {
                ak::warnln!("style group {group} as the element takes it differs from the one its values build");
                std::process::abort();
            }
        }
    }

    /// The one value the engine substitutes a font longhand to, so that the font resolver, which
    /// knows a family and its feature values by their values' identities, finds what it resolved
    /// for them before.
    fn canonical_font_value(&self, property: u16, value: RetainedStyleValueData) -> RetainedStyleValueData {
        let mut values = self
            .substituted_font_values
            .lock()
            .expect("no thread panicked while holding the font values");
        if let Some((_, canonical)) = values
            .iter()
            .find(|(held_property, held)| *held_property == property && held.optional_data() == value.optional_data())
        {
            return canonical.clone();
        }
        values.push((property, value.clone()));
        value
    }

    /// The declaration at `index` of the block `source` names, with its written value and checks.
    #[inline]
    fn declaration_of<'a>(
        &'a self,
        element_declarations: &[Option<(
            ElementDeclarationKind,
            crate::css::style::element_declarations::ElementDeclarations<'a>,
        )>; 3],
        source: WinnerSource,
        index: usize,
    ) -> (
        crate::css::declaration_block::DeclarationEntry,
        &'a RetainedStyleValueData,
        WrittenValueChecks,
    ) {
        match source {
            WinnerSource::Rule(rule) => (
                *self
                    .rules
                    .declared_properties_of(rule)
                    .get(index)
                    .expect("the style engine answers every row"),
                self.rules
                    .written_values_of(rule)
                    .get(index)
                    .expect("the style engine answers every row"),
                self.rules.written_value_checks(rule, index),
            ),
            WinnerSource::Element(kind) => {
                let (_, declarations) = element_declarations
                    .iter()
                    .flatten()
                    .find(|(declarations_kind, _)| *declarations_kind == kind)
                    .expect("the style engine answers every row");
                (
                    *declarations
                        .declared_property(index)
                        .expect("the style engine answers every row"),
                    declarations.written(index),
                    declarations.checks(index),
                )
            }
        }
    }

    /// Decides the winners of an element one of which rolls back below a revert, over what was
    /// decided before that was known.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn decide_rolling_back<'a>(
        &'a self,
        decided: &mut DecidedWinners<'_, 'a>,
        winners: &[Winner],
        cascade: &dyn CascadeBelow,
        element_declarations: &[Option<(
            ElementDeclarationKind,
            crate::css::style::element_declarations::ElementDeclarations<'a>,
        )>; 3],
        custom_properties: super::custom_properties::CustomPropertyStores<'_>,
        defaulting: &WinnerDefaulting<'_>,
        is_select: bool,
        quirks_color: Option<&RetainedStyleValueData>,
    ) {
        use crate::css::property_metadata::property_id as prop;
        use crate::css::style_compute::{
            initial_value_handle, keyword, writing_mode_and_direction_of, writing_mode_from_specified_keyword,
        };

        decided.easy.clear();
        decided.hard.clear();
        decided.native_font.clear();
        decided.direct_inheritance.clear();
        decided.substituted.clear();
        decided.deciding.clear();
        decided.keyword_aliases.clear();
        *decided.reads = ElementWinnerReads::default();
        // Each winner's classification, with the declaration it decides with and, where it rolled
        // back below a revert, the place of that declaration and of the revert.
        let mut resolved: Vec<(_, _, Option<RolledBack>)> = Vec::with_capacity(winners.len());
        let mut rolled_below = false;
        let initial_flow = writing_mode_and_direction_of(
            Some(initial_value_handle(prop::WRITING_MODE)),
            Some(initial_value_handle(prop::DIRECTION)),
        );
        let inherited_flow = writing_mode_and_direction_of(
            Some(
                defaulting
                    .parent
                    .value(prop::WRITING_MODE)
                    .unwrap_or_else(|| initial_value_handle(prop::WRITING_MODE)),
            ),
            Some(
                defaulting
                    .parent
                    .value(prop::DIRECTION)
                    .unwrap_or_else(|| initial_value_handle(prop::DIRECTION)),
            ),
        );
        let mut flow = inherited_flow;
        // Resolve the mapping before searching the lower cascade for either half of a logical pair.
        let native_sources = cascade.native_appearance_sources();
        let mut skip_native_layer = true;
        let is_input = |property| matches!(property, prop::WRITING_MODE | prop::DIRECTION | prop::APPEARANCE);
        let inputs = winners
            .iter()
            .enumerate()
            .filter(|(_, winner)| is_input(winner.property));
        let others = winners
            .iter()
            .enumerate()
            .filter(|(_, winner)| !is_input(winner.property));
        let can_devolve = is_select && !native_sources.is_empty();
        let affects_appearance = |winner: &Winner| {
            can_devolve && crate::css::style_compute::property_disables_native_appearance(winner.property)
        };
        let appearance_inputs = others.clone().filter(|(_, winner)| affects_appearance(winner));
        let remaining = others.filter(|(_, winner)| !affects_appearance(winner));
        for (position, &winner) in inputs.chain(appearance_inputs).chain(remaining) {
            let target_property = winner.property;
            let counterpart = logical_counterpart(target_property, flow.0, flow.1);
            // https://drafts.csswg.org/css-cascade-5/#default
            // `revert` and `revert-layer`, declared or substituted, roll the property back below
            // the declaration that held them, to a lower declaration that is substituted in turn.
            // The declarations it rolled back, with the keyword of each.
            let mut reverted: smallvec::SmallVec<[(CascadePriority, CascadeOperator); 2]> = smallvec::SmallVec::new();
            let (mut priority, mut winner) = (None, winner);
            let mut classified = loop {
                let Winner {
                    property,
                    important,
                    source,
                    index,
                } = winner;
                let mut classified = self.classify_winner(
                    element_declarations,
                    custom_properties,
                    property,
                    source,
                    index,
                    quirks_color,
                );
                // A declaration that rolls back still decides where it does.
                decided
                    .reads
                    .custom_property_reads
                    .append(&mut classified.reads.custom_properties);
                decided.reads.reads_unnamed_custom_properties |= classified.reads.unnamed_custom_properties;
                decided.reads.substitution_reads |= classified.reads.substitution;
                let operator = if skip_native_layer && native_sources.contains(&source) {
                    CascadeOperator::RevertLayer
                } else if let Some(
                    operator @ (CascadeOperator::Revert | CascadeOperator::RevertLayer | CascadeOperator::RevertRule),
                ) = classified.cascade_operator()
                {
                    operator
                } else {
                    break Some(classified);
                };
                reverted.push((
                    priority.unwrap_or_else(|| cascade.priority_of(source, important)),
                    operator,
                ));
                // What the property rolls back to is decided by declarations the winners do not name.
                decided.reads.element_dependent = true;
                match cascade.winner_below(target_property, counterpart, &mut reverted) {
                    Some((lower_priority, lower)) => (priority, winner) = (Some(lower_priority), lower),
                    // Nothing below declares the property, which is undeclared and computes as the
                    // element's seed holds it.
                    // https://drafts.csswg.org/css-logical/#box
                    // A logical or physical counterpart declared before the revert, which the revert
                    // rolls back past as well, leaves the group's value as if it were not declared
                    // either: the property computes as `unset` in the place of the revert.
                    None if !winners[position + 1..].iter().any(
                        |&Winner {
                             property: other,
                             important: other_important,
                             source: other_source,
                             ..
                         }| {
                            counterpart == Some(other)
                                && reverted.iter().any(|(reverting, operator)| {
                                    reverting
                                        .reverts_past(*operator, &cascade.priority_of(other_source, other_important))
                                })
                        },
                    ) =>
                    {
                        break None;
                    }
                    None => {
                        // The revert decides in its own place.
                        decided.reads.undeclared_by_revert.push(target_property);
                        winner = winners[position];
                        priority = None;
                        break Some(ClassifiedWinner {
                            value: ResolvedWinnerValue::Substituted(RetainedStyleValueData::from_owned(
                                crate::css::style_value::StyleValueData::Keyword {
                                    keyword: crate::css::style_compute::keyword::UNSET,
                                },
                            )),
                            computation: WinnerComputation::Full,
                            reads: WinnerReads {
                                element: true,
                                parent_reset_value: !crate::css::property_metadata::property_is_inherited(property),
                                css_wide_keyword: Some(CascadeOperator::Unset),
                                sibling_position: false,
                                substitution: 0,
                                ..WinnerReads::default()
                            },
                        });
                    }
                }
            };
            let input_keyword = classified
                .as_ref()
                .filter(|_| is_input(target_property))
                .map(|classified| classified.value.value())
                .and_then(RetainedStyleValueData::optional_data)
                .and_then(|value| match value {
                    StyleValueData::Keyword { keyword } => Some(*keyword),
                    _ => None,
                });
            match target_property {
                prop::APPEARANCE => {
                    let appearance = match input_keyword {
                        Some(keyword::INHERIT) => {
                            defaulting
                                .parent
                                .value(prop::APPEARANCE)
                                .and_then(|value| match value.data() {
                                    StyleValueData::Keyword { keyword } => Some(*keyword),
                                    _ => None,
                                })
                        }
                        other => other,
                    };
                    skip_native_layer = match appearance {
                        None | Some(keyword::NONE | keyword::INITIAL | keyword::UNSET) => true,
                        Some(keyword::MENULIST_BUTTON) => is_select,
                        _ => false,
                    };
                }
                prop::WRITING_MODE => {
                    flow.0 = match input_keyword {
                        Some(keyword::INITIAL) => initial_flow.0,
                        Some(keyword) => writing_mode_from_specified_keyword(keyword).unwrap_or(inherited_flow.0),
                        None => inherited_flow.0,
                    };
                }
                prop::DIRECTION => {
                    flow.1 = match input_keyword {
                        Some(keyword::INITIAL) => initial_flow.1,
                        Some(keyword) => {
                            crate::css::style_compute::keyword_to_direction(keyword).unwrap_or(inherited_flow.1)
                        }
                        None => inherited_flow.1,
                    };
                }
                _ if can_devolve
                    && classified.is_some()
                    && cascade.disables_native_appearance(&winner)
                    && !decided.reads.undeclared_by_revert.contains(&target_property) =>
                {
                    skip_native_layer = true;
                }
                _ => {}
            }
            if winner.property != target_property {
                // A shorthand's value was extracted for the lower declaration's longhand, not for its counterpart.
                if let Some(classified) = &mut classified {
                    if let ResolvedWinnerValue::Written(value) = &classified.value {
                        classified.value = ResolvedWinnerValue::Substituted((*value).clone());
                    }
                    classified.computation = WinnerComputation::Full;
                }
                winner.property = target_property;
            }
            let rolled_back = priority.map(|priority| RolledBack {
                place: (priority, winner.index),
                revert: (reverted[0].0, winners[position].index),
                reverts: reverted.clone(),
            });
            rolled_below |= rolled_back.is_some();
            resolved.push((winner, classified, rolled_back));
        }
        // https://drafts.csswg.org/css-logical/#box
        // Of a logical property and its physical counterpart, the one declared with higher priority
        // decides both. A property rolled back below a revert decides at the place of the
        // declaration it rolled back to, unless the revert is above a counterpart that does not
        // roll back and rolls back past it as well: the group's value is then as if the
        // counterpart were not declared either, and the property decides at the place of the
        // revert.
        if rolled_below {
            // The longhand of each winner, the place it decides at, and whether it rolled back.
            type Place = (u16, (CascadePriority, usize), bool);
            let places: Vec<Place> = resolved
                .iter()
                .map(|&(winner, _, ref rolled_back)| match rolled_back {
                    Some(rolled_back) => (winner.property, rolled_back.place, true),
                    None => (
                        winner.property,
                        (cascade.priority_of(winner.source, winner.important), winner.index),
                        false,
                    ),
                })
                .collect();
            let key = |position: usize, rolled_back: &Option<RolledBack>| match rolled_back {
                Some(rolled_back)
                    if places.iter().any(|&(property, counterpart, rolled)| {
                        !rolled
                            && logical_counterpart(places[position].0, flow.0, flow.1) == Some(property)
                            && rolled_back.revert > counterpart
                            && rolled_back
                                .reverts
                                .iter()
                                .any(|(reverting, operator)| reverting.reverts_past(*operator, &counterpart.0))
                    }) =>
                {
                    rolled_back.revert
                }
                _ => places[position].1,
            };
            let mut keyed: Vec<_> = resolved
                .into_iter()
                .enumerate()
                .map(|(position, entry)| (key(position, &entry.2), entry))
                .collect();
            keyed.sort_by(|(a, _), (b, _)| b.cmp(a));
            resolved = keyed.into_iter().map(|(_, entry)| entry).collect();
        }
        for (winner, classified, _) in resolved {
            if let Some(classified) = classified {
                decided.take(winner, classified, defaulting);
            }
        }
    }

    /// What the engine computes a winner from: its written value, or what that substitutes to where
    /// it waits on substitution, and, where the value computes directly from a plain declaration
    /// of a longhand the engine computes directly, the value's external dependencies.
    fn classify_winner<'a>(
        &'a self,
        element_declarations: &[Option<(
            ElementDeclarationKind,
            crate::css::style::element_declarations::ElementDeclarations<'a>,
        )>; 3],
        custom_properties: super::custom_properties::CustomPropertyStores<'_>,
        property: u16,
        source: WinnerSource,
        index: usize,
        quirks_color: Option<&RetainedStyleValueData>,
    ) -> ClassifiedWinner<'a> {
        let (declaration, written, checks) = self.declaration_of(element_declarations, source, index);
        // https://quirks.spec.whatwg.org/#the-tables-inherit-color-from-body-quirk
        // Resolve the UA marker before computation, including when a revert exposes it.
        if is_quirk_inherit(property, written) {
            let value = quirks_color
                .unwrap_or_else(|| crate::css::style_compute::initial_value_handle(property))
                .clone();
            let computation = match crate::css::style_compute::value_computes_directly(property, value.data(), None) {
                true => WinnerComputation::Direct(None),
                false => WinnerComputation::Full,
            };
            let environment = environment_reads(Some(value.data()), None);
            return ClassifiedWinner {
                value: ResolvedWinnerValue::Substituted(value),
                computation,
                reads: WinnerReads {
                    element: true,
                    environment,
                    ..WinnerReads::default()
                },
            };
        }
        if checks.waits_on_substitution() {
            use crate::css::style_value::StyleValueData;
            let value = match written.data() {
                // A longhand pending its shorthand's substitution takes its part of the substituted
                // shorthand.
                StyleValueData::PendingSubstitution {
                    original_shorthand,
                    original_shorthand_value,
                } => {
                    let (shorthand, shorthand_written) =
                        written_shorthand_of_pending(*original_shorthand, original_shorthand_value);
                    let resolved = self.substitute_value(custom_properties, shorthand, shorthand_written);
                    match resolved.data() {
                        StyleValueData::GuaranteedInvalid => resolved,
                        _ => expanded_longhand_value(shorthand, property, &resolved)
                            .unwrap_or_else(|| RetainedStyleValueData::from_owned(StyleValueData::GuaranteedInvalid)),
                    }
                }
                _ => self.substitute_value(custom_properties, property, written),
            };
            // What `attr()`, `if()`, `inherit()` or a custom function substitutes is the element's
            // alone.
            let reads_subject = super::custom_property_cascade::value_reads_substitution_subject(written.data())
                || super::custom_property_cascade::value_reads_inherited_values(written.data());
            let substitution = super::custom_property_cascade::substitution_reads(written.data());
            let mut custom_properties = Vec::new();
            let unnamed_custom_properties = !super::custom_property_cascade::append_named_custom_property_reads(
                written.data(),
                &mut custom_properties,
            );
            // https://drafts.csswg.org/css-variables-2/#invalid-at-computed-value-time
            // A declaration invalid at computed-value time computes as if `unset`.
            // NB: That's what a declaration of the `unset` keyword computes to, rather than to a user-agent declaration
            //     the element's seed may hold for the longhand.
            let value = if matches!(value.optional_data(), Some(StyleValueData::GuaranteedInvalid)) {
                RetainedStyleValueData::shared_keyword(crate::css::css_enums::keyword::UNSET).clone()
            } else {
                value
            };
            // https://drafts.csswg.org/css-cascade-5/#defaulting-keywords
            // A substitution that produces a CSS-wide keyword takes the keyword's value, as a
            // declaration of the keyword itself does.
            let operator = value
                .optional_data()
                .map(crate::css::declaration_block::declaration_operator);
            if let Some(operator @ (CascadeOperator::Inherit | CascadeOperator::Initial | CascadeOperator::Unset)) =
                operator
            {
                let parent_reset_value = operator != CascadeOperator::Initial
                    && !crate::css::property_metadata::property_is_inherited(property);
                return ClassifiedWinner {
                    value: ResolvedWinnerValue::Substituted(value),
                    computation: WinnerComputation::Full,
                    reads: WinnerReads {
                        element: reads_subject,
                        parent_reset_value,
                        css_wide_keyword: Some(operator),
                        sibling_position: false,
                        root_font: RootFontReads::None,
                        font_metrics: false,
                        environment: StyleEnvironment::default(),
                        substitution,
                        custom_properties,
                        unnamed_custom_properties,
                    },
                };
            }
            let value = match crate::css::style_compute::computes_in_font_phases(property) {
                true => self.canonical_font_value(property, value),
                false => value,
            };
            let computation = match declaration.operator() == CascadeOperator::Declared
                && value
                    .optional_data()
                    .is_some_and(|data| crate::css::style_compute::value_computes_directly(property, data, None))
            {
                true => WinnerComputation::Direct(None),
                false => WinnerComputation::Full,
            };
            let substituted_dependencies = value
                .optional_data()
                .map(crate::css::style_compute::try_external_value_dependencies);
            let element_dependent = reads_subject || substituted_dependencies.is_none_or(depends_on_element);
            let sibling_position = substituted_dependencies.is_none_or(reads_sibling_position);
            let root_font = reads_root_font(value.optional_data(), substituted_dependencies.flatten());
            let font_metrics = reads_font_metrics(value.optional_data(), substituted_dependencies.flatten());
            let environment = environment_reads(value.optional_data(), substituted_dependencies.flatten());
            let parent_reset_value = !crate::css::property_metadata::property_is_inherited(property)
                && value
                    .optional_data()
                    .is_some_and(crate::css::style_compute::value_is_css_wide_keyword);
            return ClassifiedWinner {
                value: ResolvedWinnerValue::Substituted(value),
                computation,
                reads: WinnerReads {
                    element: element_dependent,
                    parent_reset_value,
                    css_wide_keyword: None,
                    sibling_position,
                    root_font,
                    font_metrics,
                    environment,
                    substitution,
                    custom_properties,
                    unnamed_custom_properties,
                },
            };
        }
        let value = match written.data() {
            data @ crate::css::style_value::StyleValueData::Shorthand { .. } => {
                shorthand_longhand_data(property, data).expect("the style engine answers every row")
            }
            _ => written,
        };
        if declaration.operator() != CascadeOperator::Declared {
            let parent_reset_value = declaration.operator() == CascadeOperator::Inherit
                && !crate::css::property_metadata::property_is_inherited(property);
            return ClassifiedWinner {
                value: ResolvedWinnerValue::Written(value),
                computation: WinnerComputation::Full,
                reads: WinnerReads {
                    element: false,
                    parent_reset_value,
                    css_wide_keyword: Some(declaration.operator()),
                    sibling_position: false,
                    substitution: 0,
                    ..WinnerReads::default()
                },
            };
        }
        let prepared = checks.dependencies();
        let dependencies =
            (prepared & winner_store::DEPENDENCIES_COMPUTED != 0).then(|| winner_store::unpack_dependencies(prepared));
        let computation = match value
            .optional_data()
            .is_some_and(|data| crate::css::style_compute::value_computes_directly(property, data, dependencies))
        {
            true => WinnerComputation::Direct(dependencies),
            false => WinnerComputation::Full,
        };
        let value_dependencies = value
            .optional_data()
            .map(|data| dependencies.or_else(|| crate::css::style_compute::try_external_value_dependencies(data)));
        let element_dependent = value_dependencies.is_none_or(depends_on_element);
        let sibling_position = value_dependencies.is_none_or(reads_sibling_position);
        let root_font = reads_root_font(value.optional_data(), dependencies);
        let font_metrics = reads_font_metrics(value.optional_data(), dependencies);
        let environment = environment_reads(value.optional_data(), dependencies);
        ClassifiedWinner {
            value: ResolvedWinnerValue::Written(value),
            computation,
            reads: WinnerReads {
                element: element_dependent,
                parent_reset_value: false,
                css_wide_keyword: None,
                sibling_position,
                root_font,
                font_metrics,
                environment,
                substitution: 0,
                ..WinnerReads::default()
            },
        }
    }

    /// The font of an element whose font longhands computed natively into `values`, resolved as a
    /// drive resolves it, as its font group builds from it, with the length context of the
    /// element's own font and line height, the parent's being `parent_length`. Its line-height
    /// computes into `values` by `compute_line_height` in between. Suspends on a font the
    /// document's resolver has not resolved yet.
    #[allow(clippy::too_many_arguments)]
    fn resolve_own_font(
        &self,
        node: StyleNodeID,
        values: &mut GroupValuesWriter<'_>,
        inputs: &bridge::FfiDocumentStyleComputationInputs,
        parent_length: &crate::css::style_compute::FfiLengthResolutionContext,
        is_document_element: bool,
        compute_line_height: impl FnOnce(
            &mut GroupValuesWriter<'_>,
            &crate::css::style_compute::FfiLengthResolutionContext,
        ) -> bool,
        suspended_font: &mut Option<font_resolution::FontRequest>,
    ) -> Option<(
        crate::css::table_group_builder::FfiFontGroupBuildInputs,
        crate::css::style_compute::FfiLengthResolutionContext,
    )> {
        let request = engine_sample::font_resolution_request(
            |property| values.get(property),
            inputs,
            || self.font_feature_values_scope(node),
        );
        let Some(resolved) = self.resolved_font(request) else {
            *suspended_font = Some(font_resolution::FontRequest::new(request));
            return None;
        };
        let own_font_size = request.font_size_for_lengths(
            values
                .get(crate::css::property_metadata::property_id::FONT_SIZE)
                .map(|value| value.data()),
        );
        let own_length = |line_height: f64| {
            let font_metrics = crate::css::style_compute::FfiFontMetrics {
                font_size: own_font_size,
                x_height: drive::drive_font_metric(resolved.x_height),
                cap_height: drive::drive_font_metric(resolved.cap_height),
                zero_advance: drive::drive_font_metric(resolved.zero_advance),
                line_height,
            };
            // NB: The document element's root-relative lengths resolve against its own font, as
            //     in the line-height and remaining phases of a drive.
            crate::css::style_compute::FfiLengthResolutionContext {
                font_metrics,
                root_font_metrics: match is_document_element {
                    true => font_metrics,
                    false => parent_length.root_font_metrics,
                },
                root_font_metrics_depend_on_viewport_metrics: match is_document_element {
                    true => parent_length.font_metrics_depend_on_viewport_metrics,
                    false => parent_length.root_font_metrics_depend_on_viewport_metrics,
                },
                ..*parent_length
            }
        };
        // NB: Line-height computes against the element's own font and its parent's line height,
        //     as in the line-height phase of a drive.
        if !compute_line_height(values, &own_length(parent_length.font_metrics.line_height)) {
            unreachable!("the style engine answers every row");
        }
        let line_height = engine_sample::used_line_height(|property| values.get(property), &request, &resolved);
        Some((
            engine_sample::font_group_build_inputs(|property| values.get(property), &request, line_height, &resolved),
            own_length(line_height),
        ))
    }

    /// The length context the document element's font resolves against: the document's initial
    /// font, as its own and the root font.
    fn length_from_initial_font(
        inputs: &bridge::FfiDocumentStyleComputationInputs,
    ) -> crate::css::style_compute::FfiLengthResolutionContext {
        let initial_metrics = crate::css::style_compute::FfiFontMetrics {
            font_size: inputs.initial_font_size,
            x_height: inputs.initial_font_x_height,
            cap_height: inputs.initial_font_cap_height,
            zero_advance: inputs.initial_font_zero_advance,
            line_height: inputs.initial_line_height,
        };
        crate::css::style_compute::FfiLengthResolutionContext {
            viewport_width: inputs.viewport_width,
            viewport_height: inputs.viewport_height,
            font_metrics: initial_metrics,
            root_font_metrics: initial_metrics,
            font_metrics_depend_on_viewport_metrics: false,
            root_font_metrics_depend_on_viewport_metrics: false,
            has_container_width_basis: false,
            has_container_height_basis: false,
            container_width_basis: 0.0,
            container_height_basis: 0.0,
            container_width_basis_depends_on_viewport_metrics: false,
            container_height_basis_depends_on_viewport_metrics: false,
            subject_inline_axis_is_horizontal: true,
            resolved_viewport_relative_length: std::ptr::null_mut(),
            zoom: 1.0,
        }
    }

    /// The length context of an element whose font is its parent's, which it is where it declares
    /// no font longhand.
    fn length_from_parent_font(
        inputs: &bridge::FfiDocumentStyleComputationInputs,
        parent_view: &computed::StyleRecordView<'_>,
    ) -> Option<crate::css::style_compute::FfiLengthResolutionContext> {
        use crate::css::computed_value_types::FontValues;
        use crate::css::style_compute::{FfiFontMetrics, FfiLengthResolutionContext};
        use crate::css::table_group_builder::group_index;

        let parent_font_payload = parent_view.payloads[group_index::FONT].as_ptr();
        if parent_font_payload.is_null() {
            return None;
        }
        // SAFETY: The payload is the parent record's live font group.
        let parent_font = unsafe { &*parent_font_payload.cast::<FontValues>() };
        let first_available = parent_font.first_available_font_metrics();
        Some(FfiLengthResolutionContext {
            viewport_width: inputs.viewport_width,
            viewport_height: inputs.viewport_height,
            font_metrics: FfiFontMetrics {
                font_size: parent_font.font_size_for_lengths(),
                x_height: drive::drive_font_metric(first_available.x_height),
                cap_height: drive::drive_font_metric(first_available.cap_height),
                zero_advance: drive::drive_font_metric(first_available.zero_advance),
                line_height: parent_font.line_height_used().to_double(),
            },
            root_font_metrics: FfiFontMetrics {
                font_size: inputs.root_font_size,
                x_height: inputs.root_font_x_height,
                cap_height: inputs.root_font_cap_height,
                zero_advance: inputs.root_font_zero_advance,
                line_height: inputs.root_line_height,
            },
            font_metrics_depend_on_viewport_metrics: parent_view.dependency_flags
                & FONT_METRICS_DEPEND_ON_VIEWPORT_METRICS
                != 0,
            root_font_metrics_depend_on_viewport_metrics: inputs.root_font_metrics_depend_on_viewport_metrics,
            has_container_width_basis: false,
            has_container_height_basis: false,
            container_width_basis: 0.0,
            container_height_basis: 0.0,
            container_width_basis_depends_on_viewport_metrics: false,
            container_height_basis_depends_on_viewport_metrics: false,
            subject_inline_axis_is_horizontal: parent_view.payloads.inherited_bits().writing_mode()
                == crate::css::css_enums::writing_mode::HORIZONTAL_TB,
            resolved_viewport_relative_length: std::ptr::null_mut(),
            zoom: 1.0,
        })
    }
}

/// What the engine computes a winner from.
/// The engine: the group payloads a thread assembled, by what each was assembled from, so an element
/// whose values for a group are the ones another's were takes that payload rather than assembling
/// its own. A group's payload is a function of the values of the longhands the group reads, which
/// include every value the group holds, and of its color, color scheme, zoom, box display and
/// length context; two values equal by content are the same value.
#[derive(Default)]
pub(in crate::css::style) struct GroupCache {
    entries: HashMap<u64, smallvec::SmallVec<[GroupCacheEntry; 1]>>,
    count: usize,
    /// How often each group was found and missed since the counts last started over. A group
    /// whose payloads are rarely the same, such as one holding each element's own inline style,
    /// is assembled without looking for it until the counts start over.
    hits: [u32; crate::css::table_group_builder::group_index::COUNT],
    misses: [u32; crate::css::table_group_builder::group_index::COUNT],
    lookups: u32,
    /// The values of the keys of the entries, one run per entry, which the keys name by where it
    /// starts: what was written over the values the group read, by where each comes in place order,
    /// then the longhands and recorded specified values it read in place of computed values,
    /// compared by identity. The entries hold them, as they outlive the pass they came from and no
    /// other value may take their addresses.
    key_values: Vec<(u32, crate::css::style_value::RetainedStyleValueData)>,
    /// The distinct inputs of the entries, which the keys name by index. The elements of a pass
    /// mostly assemble their groups against the same ones.
    key_inputs: Vec<GroupInputs>,
    /// How many passes in a row the cache came out of holding no more than it keeps across passes.
    small_passes: u8,
}

/// What an element's groups are built from beside their values, but for the color they resolve
/// `currentcolor` against, which only some read.
pub(in crate::css::style) type GroupInputs = [u64; 17];

struct GroupCacheEntry {
    group: usize,
    key: GroupKey,
    payload: *const std::ffi::c_void,
}

/// How many groups' values a group's build reads at most, as the groups hold them today.
const READ_GROUPS_INLINE: usize = 3;

/// What an entry's payload was assembled from.
struct GroupKey {
    /// The seeds of the groups the group read any of, in group order, which the entry keeps.
    seeds: smallvec::SmallVec<[crate::css::computed_values::HeldGroup; READ_GROUPS_INLINE]>,
    /// The run of the cache's key values starting here: this many values written over the values it
    /// read, then this many recorded specified values it read in place of computed values.
    values_start: u32,
    writes_length: u32,
    read_in_place_length: u32,
    /// The index of the inputs in the cache's key inputs.
    inputs: u32,
    /// The color the group resolved `currentcolor` against, where it reads one.
    current_color: u64,
}

/// What a group's payload is looked for by: the element's values the group reads, which are only
/// kept in a [`GroupKey`] where the payload goes into the cache.
struct GroupLookup<'a> {
    hash: u64,
    group: usize,
    values: &'a crate::css::computed_values::GroupValues<'a>,
    reads: &'static crate::css::computed_values::GroupReads,
    read_groups: u32,
    inputs: &'a GroupInputs,
    current_color: u64,
}

impl GroupLookup<'_> {
    /// The longhands and recorded specified values the group reads in place of computed values.
    fn values_read_in_place(
        &self,
    ) -> impl Iterator<Item = (u16, &crate::css::style_value::RetainedStyleValueData)> + '_ {
        self.values.facts().values_read_in_place(self.reads, self.read_groups)
    }

    fn matches(&self, group: usize, key: &GroupKey, cache: &GroupCache) -> bool {
        let start = key.values_start as usize;
        let read_in_place_start = start + key.writes_length as usize;
        group == self.group
            && key.current_color == self.current_color
            && cache.key_inputs[key.inputs as usize] == *self.inputs
            && self.values.hold_read_values(
                self.reads,
                self.read_groups,
                &key.seeds,
                &cache.key_values[start..read_in_place_start],
            )
            && cache.key_values[read_in_place_start..read_in_place_start + key.read_in_place_length as usize]
                .iter()
                .map(|(property, value)| (*property, value.pointer()))
                .eq(self
                    .values_read_in_place()
                    .map(|(property, value)| (u32::from(property), value.pointer())))
    }
}

// SAFETY: The cache holds counted references to immutable groups, which any thread may read and
//         release, and only the thread styling with it reaches it.
unsafe impl Send for GroupCache {}

impl GroupCache {
    /// How many payloads a thread keeps before it starts over.
    const CAPACITY: usize = 4096;

    /// How many payloads a thread keeps from one pass to the next: what a restyle of a few
    /// elements finds again, without a large page's groups outliving its pass.
    const KEPT_ACROSS_PASSES: usize = 256;

    /// Counts the cache's tables and the groups only it holds toward the worker caches.
    pub(in crate::css::style) fn report_memory(&self, report: &mut crate::css::style::memory_report::MemoryReport) {
        use crate::css::style::memory_report::MemoryOwner;
        use crate::heap_size::{map_bytes, vec_bytes};
        for entry in self.entries.values().flatten() {
            if report.sizer.first_sight(entry.payload) {
                let bytes = crate::css::computed_values::group_payload_allocation_bytes(entry.group, entry.payload);
                report.add(MemoryOwner::WorkerCaches, bytes);
            }
        }
        report.add(
            MemoryOwner::WorkerCaches,
            map_bytes(&self.entries) + vec_bytes(&self.key_values) + vec_bytes(&self.key_inputs),
        );
    }

    /// This cache, as a thread keeps it for its next pass: as it is where it holds few payloads,
    /// else empty.
    pub(in crate::css::style) fn kept(mut self) -> Self {
        if self.count > Self::KEPT_ACROSS_PASSES {
            self.clear();
            return self;
        }
        // NB: A large pass leaves its room behind for the next one. Where the passes since have all been small, as an
        //     animation's are, the room goes back, and a large pass grows it again.
        self.small_passes = self.small_passes.saturating_add(1);
        if self.small_passes == Self::SMALL_PASSES_BEFORE_SHRINKING {
            self.trim();
        }
        self
    }

    /// How many small passes in a row give back the room a large pass left.
    const SMALL_PASSES_BEFORE_SHRINKING: u8 = 32;

    /// Lets go of the room the cache holds beyond its entries, which it keeps for the next pass: a few elements restyled
    /// later, as on hover, still find their payloads.
    pub(in crate::css::style) fn trim(&mut self) {
        self.entries.shrink_to_fit();
        self.key_values.shrink_to_fit();
        self.key_inputs.shrink_to_fit();
    }

    /// How many lookups the hit counts cover before they start over.
    const COUNT_PERIOD: u32 = 4096;

    /// Whether looking for a payload of `group` is worth its cost.
    fn worth_looking_for(&mut self, group: usize) -> bool {
        self.lookups += 1;
        if self.lookups == Self::COUNT_PERIOD {
            self.lookups = 0;
            self.hits = Default::default();
            self.misses = Default::default();
        }
        self.misses[group] < 32 || self.hits[group] * 4 >= self.misses[group]
    }

    /// What the groups of an element with `values`, in the color scheme `scheme`, are built from
    /// beside their values, with their hash: what its lookups have in common.
    fn inputs(
        values: &crate::css::computed_values::GroupValues<'_>,
        scheme: u8,
        length: &crate::css::style_compute::FfiLengthResolutionContext,
    ) -> (GroupInputs, u64) {
        use std::hash::{Hash, Hasher};
        let metrics = |metrics: &crate::css::style_compute::FfiFontMetrics| {
            [
                metrics.font_size,
                metrics.x_height,
                metrics.cap_height,
                metrics.zero_advance,
                metrics.line_height,
            ]
            .map(f64::to_bits)
        };
        let [a, b, c, d, e] = metrics(&length.font_metrics);
        let [f, g, h, i, j] = metrics(&length.root_font_metrics);
        let facts = values.facts();
        let inputs = [
            u64::from(scheme),
            u64::from(facts.display_before_box_type_transformation())
                | (u64::from(facts.native_appearance_disabled()) << u32::BITS)
                | (u64::from(facts.user_agent_margin_sides()) << (u32::BITS + 1)),
            u64::from(facts.effective_zoom().to_bits()),
            length.viewport_width.to_bits(),
            length.viewport_height.to_bits(),
            length.zoom.to_bits(),
            u64::from(length.subject_inline_axis_is_horizontal),
            a,
            b,
            c,
            d,
            e,
            f,
            g,
            h,
            i,
            j,
        ];
        let mut hasher = crate::fast_hash::fast_hasher();
        inputs.hash(&mut hasher);
        (inputs, hasher.finish())
    }

    fn key<'a>(
        values: &'a crate::css::computed_values::GroupValues<'a>,
        group: usize,
        current_color: Option<u32>,
        (inputs, inputs_hash): &'a (GroupInputs, u64),
    ) -> GroupLookup<'a> {
        use crate::css::computed_values::GroupValueLayout;
        use std::hash::{Hash, Hasher};
        let layout = GroupValueLayout::get();
        let reads = layout.key_reads_of(group);
        let read_groups = layout.read_groups_of(group);
        let current_color = current_color.map_or(0, |color| u64::from(color) | (1 << u32::BITS));
        let mut hasher = crate::fast_hash::fast_hasher();
        group.hash(&mut hasher);
        hasher.write_u64(*inputs_hash);
        hasher.write_u64(current_color);
        values.read_hash(reads, read_groups, &mut hasher);
        for (property, value) in values.facts().values_read_in_place(reads, read_groups) {
            hasher.write_u16(property);
            hasher.write_usize(value.pointer() as usize);
        }
        GroupLookup {
            hash: hasher.finish(),
            group,
            values,
            reads,
            read_groups,
            inputs,
            current_color,
        }
    }

    /// The payload a group with `key` was assembled to, which the cache holds a reference to.
    fn find(&self, lookup: &GroupLookup<'_>) -> Option<*const std::ffi::c_void> {
        let entry = self
            .entries
            .get(&lookup.hash)?
            .iter()
            .find(|entry| lookup.matches(entry.group, &entry.key, self))?;
        Some(entry.payload)
    }

    fn insert(&mut self, lookup: &GroupLookup<'_>, payload: *const std::ffi::c_void) {
        if self.count == Self::CAPACITY {
            self.clear();
        }
        let group = lookup.group;
        crate::css::computed_values::retain_group_payload(group, payload);
        if self.key_inputs.last() != Some(lookup.inputs) {
            self.key_inputs.push(*lookup.inputs);
        }
        let values_start = self.key_values.len();
        self.key_values.extend(
            lookup
                .values
                .read_writes(lookup.reads, lookup.read_groups)
                .map(|(order, value)| (order, value.clone())),
        );
        let writes_length = self.key_values.len() - values_start;
        self.key_values.extend(
            lookup
                .values_read_in_place()
                .map(|(property, value)| (u32::from(property), value.clone())),
        );
        let key = GroupKey {
            seeds: lookup.values.held_read_seeds(lookup.read_groups).collect(),
            values_start: values_start as u32,
            writes_length: writes_length as u32,
            read_in_place_length: (self.key_values.len() - values_start - writes_length) as u32,
            inputs: (self.key_inputs.len() - 1) as u32,
            current_color: lookup.current_color,
        };
        self.entries
            .entry(lookup.hash)
            .or_default()
            .push(GroupCacheEntry { group, key, payload });
        self.count += 1;
    }

    fn clear(&mut self) {
        for entry in self.entries.drain().flat_map(|(_, entries)| entries) {
            crate::css::computed_values::release_group_payload(entry.group, entry.payload);
        }
        self.key_values.clear();
        self.key_inputs.clear();
        self.count = 0;
        // NB: A pass that filled the cache was a large one, whatever it holds once it ends.
        self.small_passes = 0;
    }
}

impl Drop for GroupCache {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The engine: a winner computing directly, with its value and the external dependencies prepared
/// for it.
type DirectWinner<'a> = (
    u16,
    std::borrow::Cow<'a, RetainedStyleValueData>,
    Option<crate::css::style_compute::ExternalValueDependencies>,
    crate::css::style_compute::KnownComputation,
);

/// The engine: what an element's group values start from.
#[derive(Clone, Copy)]
pub(in crate::css::style) struct GroupSeeds<'a> {
    /// The groups the element's values share where they hold the same values: its parent's, then
    /// the initial ones.
    pub(in crate::css::style) seeds: [crate::css::computed_values::GroupSeed<'a>; 2],
    /// The record whose groups the first seed is, or none where it is the initial style's.
    pub(in crate::css::style) parent: Option<&'a std::sync::Arc<super::pipeline::Record>>,
}

/// The initial values as a drive computes them, with a reference to each payload.
pub(in crate::css::style) struct ComputedInitialStyle {
    pub(in crate::css::style) payloads: [*const std::ffi::c_void; crate::css::table_group_builder::group_index::COUNT],
    /// The groups of the initial values, with no font in them, where a drive computed them.
    pub(in crate::css::style) value_groups: Option<crate::css::computed_values::StyleGroups>,
    /// The groups of the process the values were found in, where they were.
    pub(in crate::css::style) shared: Option<Arc<SharedInitialGroups>>,
    pub(in crate::css::style) value_facts: crate::css::computed_values::GroupValueFacts,
    pub(in crate::css::style) flags: crate::css::computed_longhand_table::LonghandTableFlags,
    pub(in crate::css::style) dependency_flags: u8,
    pub(in crate::css::style) color: u32,
    pub(in crate::css::style) font: super::traversal::InitialFont,
}

/// One element's computed style from the engine.
pub(in crate::css::style) struct ComputedElement {
    /// The flags the element's records keep beside its values.
    pub(in crate::css::style) flags: crate::css::computed_longhand_table::LonghandTableFlags,
    /// What the element's records read of its style without its longhand table.
    pub(in crate::css::style) facts: super::pipeline::RecordFacts,
    /// What the element's groups were built from beside their values, which its groups hold.
    pub(in crate::css::style) value_facts: crate::css::computed_values::GroupValueFacts,
    /// The element's groups, which its record takes, borrowing those of the sets of its parent's
    /// or the initial style it shares.
    pub(in crate::css::style) groups: crate::css::computed_values::ComputedGroups,
    /// Whether a winner computed against the element itself, so the style is the element's alone.
    pub(in crate::css::style) element_dependent: bool,
    /// The custom properties the winners substitute.
    pub(in crate::css::style) custom_property_reads: super::custom_property_cascade::LonghandCustomPropertyReads,
    /// What else the computation read.
    pub(in crate::css::style) reads: super::records::ComputationReads,
    /// What the element's lengths resolve against.
    pub(in crate::css::style) length: crate::css::style_compute::FfiLengthResolutionContext,
    /// What the winners' substitutions read beyond the element's custom properties, as
    /// `FfiNodeRecordReads` bits.
    pub(in crate::css::style) substitution_reads: u8,
}

/// A winner with its value resolved, how that computes and what it reads.
struct ClassifiedWinner<'a> {
    value: ResolvedWinnerValue<'a>,
    computation: WinnerComputation,
    reads: WinnerReads,
}

/// What an element's winners come to: which compute directly, with their values, and which need the
/// drive, and what they read.
/// NB: The lists are the caller's own locals, of which only the winners' entries are written. A struct
///     holding their inline room would have the room written whole as it is made.
struct DecidedWinners<'l, 'a> {
    easy: &'l mut smallvec::SmallVec<[DirectWinner<'a>; 24]>,
    hard: &'l mut smallvec::SmallVec<[u16; 24]>,
    /// The font longhands that compute natively, where the element resolves its font without
    /// a drive.
    native_font: &'l mut smallvec::SmallVec<[(u16, std::borrow::Cow<'a, RetainedStyleValueData>); 8]>,
    /// The winners computing directly, with whether each takes the value its parent computed.
    direct_inheritance: &'l mut smallvec::SmallVec<[(u16, bool); 24]>,
    /// What each winner substituted to, where its value waited on substitution.
    substituted: &'l mut smallvec::SmallVec<[Option<RetainedStyleValueData>; 24]>,
    /// The winners that decide anything, with what each substituted to where its value waited
    /// on substitution.
    deciding: &'l mut smallvec::SmallVec<[Winner; 24]>,
    /// The logical aliases declared with a CSS-wide keyword that compute directly, with the
    /// physical longhand each computes as and whether it takes the parent's value.
    keyword_aliases: &'l mut smallvec::SmallVec<[(u16, u16, bool); 8]>,
    reads: &'l mut ElementWinnerReads,
}

/// What an element's winners read.
#[derive(Default)]
struct ElementWinnerReads {
    /// Whether a winner computes against the element itself rather than only its context.
    element_dependent: bool,
    /// The style groups of the properties that do not inherit whose value the winners take from the
    /// parent.
    parent_reset_groups: u32,
    /// Whether a winner computes against the element's place among its siblings.
    reads_sibling_position: bool,
    /// How much of the root element's font a winner resolves lengths against.
    reads_root_font: RootFontReads,
    /// Whether a winner resolves a length against a metric of a first available font.
    reads_font_metric_lengths: bool,
    /// Whether a winner other than font-size resolves a length against a metric of the element's
    /// own first available font.
    reads_own_font_metric_lengths: bool,
    /// Whether the winner for font-size resolves a length against a metric of the parent's first
    /// available font.
    reads_parent_font_metric_lengths: bool,
    /// What the winners compute from of the document's environment.
    environment_reads: StyleEnvironment,
    /// What the winners' substitutions read beyond the element's custom properties.
    substitution_reads: u8,
    /// The custom properties the winners substitute, and whether one may read others.
    custom_property_reads: Vec<std::sync::Arc<[u16]>>,
    reads_unnamed_custom_properties: bool,
    /// The longhands a revert rolled back past every declaration of them and their counterpart, which compute as
    /// `unset` in the revert's place but have no cascaded value.
    undeclared_by_revert: smallvec::SmallVec<[u16; 2]>,
}

/// What a CSS-wide keyword computes from.
struct WinnerDefaulting<'a> {
    parent: ParentValues<'a>,
    winners: &'a [Winner],
    initial: &'a super::traversal::InitialStyle,
}

impl WinnerDefaulting<'_> {
    /// https://drafts.csswg.org/css-logical/#box
    /// A logical alias computes as its physical counterpart for the element's writing mode and
    /// direction, which an element declaring neither has from its parent.
    fn parent_flow(&self) -> Option<(u8, u8)> {
        use crate::css::property_metadata::property_id as prop;
        if self
            .winners
            .iter()
            .any(|winner| winner.property == prop::WRITING_MODE || winner.property == prop::DIRECTION)
        {
            return None;
        }
        self.parent
            .value(prop::WRITING_MODE)
            .zip(self.parent.value(prop::DIRECTION))
            .map(|(writing_mode, direction)| {
                crate::css::style_compute::writing_mode_and_direction_of(Some(writing_mode), Some(direction))
            })
    }
}

/// The computed values of an element's parent.
#[derive(Clone, Copy)]
struct ParentValues<'a> {
    longhands: Option<computed::ViewLonghands<'a>>,
    overlay: Option<&'a crate::css::animated_overlay::AnimatedOverlay>,
}

impl<'a> ParentValues<'a> {
    /// A parent's computed value: its record's, or its table's with the animated value it hands
    /// down where its animations compose.
    fn value(self, property: u16) -> Option<&'a RetainedStyleValueData> {
        let longhands = self.longhands?;
        longhands
            .overlay_value(self.overlay, property)
            .or_else(|| longhands.handle(property))
    }
}

impl<'a> DecidedWinners<'_, 'a> {
    /// Takes a winner as it decides, in cascade order, with its classification.
    #[inline]
    fn take(&mut self, winner: Winner, classified: ClassifiedWinner<'a>, defaulting: &WinnerDefaulting<'_>) {
        use crate::css::style_compute::{LOGICAL_ALIAS_BIT, map_logical_alias_to_physical, table_row_bits};
        let ClassifiedWinner {
            value,
            computation,
            reads,
        } = classified;
        let mut custom_properties = reads.custom_properties;
        self.reads.custom_property_reads.append(&mut custom_properties);
        self.reads.reads_unnamed_custom_properties |= reads.unnamed_custom_properties;
        self.reads.substitution_reads |= reads.substitution;
        let property = winner.property;
        self.reads.element_dependent |= reads.element;
        if reads.parent_reset_value {
            self.reads.parent_reset_groups |= crate::css::property_metadata::property_style_group_index(property)
                .map_or(u32::MAX, |group| 1 << group);
        }
        self.reads.reads_sibling_position |= reads.sibling_position;
        self.reads.reads_root_font = self.reads.reads_root_font.max(reads.root_font);
        self.reads.reads_font_metric_lengths |= reads.font_metrics;
        // NB: A font-size reads the parent's font, and an `lh` in a line-height the parent's line height, which a
        //     `normal` one takes from the parent's font. Any other length reads the element's own font.
        if reads.font_metrics {
            let is_font_size = property == crate::css::property_metadata::property_id::FONT_SIZE;
            let (line_height_reads, glyph_metric_reads) =
                if property == crate::css::property_metadata::property_id::LINE_HEIGHT {
                    crate::css::style_compute::font_metric_length_reads(value.value().data())
                } else {
                    (false, true)
                };
            self.reads.reads_own_font_metric_lengths |= !is_font_size && glyph_metric_reads;
            self.reads.reads_parent_font_metric_lengths |= is_font_size || line_height_reads;
        }
        self.reads.environment_reads |= reads.environment | property_environment_reads(property);
        let written = value.value();
        // https://drafts.csswg.org/css-cascade-5/#defaulting-keywords
        // A CSS-wide keyword's computed value is the initial value or the parent's computed
        // value, which computes directly as any computed value does.
        let mut inherits_keyword = false;
        let is_logical_alias = table_row_bits(property) & LOGICAL_ALIAS_BIT != 0;
        // The longhand whose parent's value the winner inherits: a logical alias inherits its
        // physical counterpart's.
        let mut inherited_property = property;
        let keyword_value = reads.css_wide_keyword.and_then(|keyword| {
            if is_logical_alias {
                let (writing_mode, direction) = defaulting.parent_flow()?;
                inherited_property = map_logical_alias_to_physical(property, writing_mode, direction);
            }
            let inherits = match keyword {
                CascadeOperator::Inherit => true,
                CascadeOperator::Initial => false,
                CascadeOperator::Unset => crate::css::property_metadata::property_is_inherited(property),
                _ => return None,
            };
            inherits_keyword = inherits;
            match (inherits, defaulting.parent.longhands.is_some()) {
                (true, true) => defaulting.parent.value(inherited_property),
                // NB: Both longhands of a logical pair take the alias's initial value, where a
                //     drive gives each its own.
                _ => {
                    let initial_value = |property| {
                        Some(
                            defaulting
                                .initial
                                .longhand(crate::css::computed_values::LonghandID::new(property)),
                        )
                        .filter(|value| !value.pointer().is_null())
                    };
                    // NB: A system color resolves against the element's own used color scheme, which the
                    //     initial style can't know, so that initial value computes with the element.
                    initial_value(property)
                        .filter(|value| initial_value(inherited_property) == Some(*value))
                        .filter(|_| {
                            !matches!(
                                crate::css::style_compute::initial_value_handle(property).data(),
                                StyleValueData::Keyword { keyword } if crate::css::style_compute::keyword_is_color(*keyword)
                            )
                        })
                }
            }
            .filter(|value| {
                value.optional_data().is_some_and(|data| {
                    crate::css::style_compute::value_computes_directly(property, data, Some(Default::default()))
                })
            })
            .cloned()
        });
        if is_logical_alias {
            if keyword_value.is_some() {
                self.keyword_aliases
                    .push((property, inherited_property, inherits_keyword));
            }
        } else if matches!(computation, WinnerComputation::Direct(_)) || keyword_value.is_some() {
            self.direct_inheritance
                .push((property, keyword_value.is_some() && inherits_keyword));
        }
        let font_computes_natively = !is_logical_alias
            && matches!(computation, WinnerComputation::Full)
            && reads.css_wide_keyword.is_none()
            && written
                .optional_data()
                .is_some_and(|data| crate::css::style_compute::font_value_computes_natively(property, data));
        match (computation, keyword_value) {
            (_, Some(value)) => self.easy.push((
                property,
                std::borrow::Cow::Owned(value),
                Some(Default::default()),
                Default::default(),
            )),
            (WinnerComputation::Direct(dependencies), None) => self.easy.push((
                property,
                match &value {
                    ResolvedWinnerValue::Written(written) => std::borrow::Cow::Borrowed(*written),
                    _ => std::borrow::Cow::Owned(written.clone()),
                },
                dependencies,
                Default::default(),
            )),
            (WinnerComputation::Full, None) if font_computes_natively => self.native_font.push((
                property,
                match &value {
                    ResolvedWinnerValue::Written(written) => std::borrow::Cow::Borrowed(*written),
                    _ => std::borrow::Cow::Owned(written.clone()),
                },
            )),
            (WinnerComputation::Full, None) => self.hard.push(property),
        }
        self.deciding.push(winner);
        self.substituted.push(value.into_substituted());
    }
}

impl ClassifiedWinner<'_> {
    /// Whether the winner's value is `revert` or `revert-layer`, declared or substituted, so that
    /// the winner rolls back below its declaration.
    #[inline]
    fn rolls_back(&self) -> bool {
        matches!(
            self.cascade_operator(),
            Some(CascadeOperator::Revert | CascadeOperator::RevertLayer | CascadeOperator::RevertRule)
        )
    }

    fn cascade_operator(&self) -> Option<CascadeOperator> {
        match &self.value {
            ResolvedWinnerValue::Substituted(value) => value
                .optional_data()
                .map(crate::css::declaration_block::declaration_operator),
            _ => self.reads.css_wide_keyword,
        }
    }
}

/// How a winner's value computes.
#[derive(Clone, Copy)]
enum WinnerComputation {
    /// With the rest of the element's values, in the full computation.
    Full,
    /// On its own, with the dependencies that were prepared for it, if any.
    Direct(Option<crate::css::style_compute::ExternalValueDependencies>),
}

/// What a winner's computed value reads beyond the element's inherited context.
#[derive(Default)]
pub(in crate::css::style) struct WinnerReads {
    /// Something of the element itself.
    element: bool,
    /// The CSS-wide keyword the winner was declared with.
    css_wide_keyword: Option<CascadeOperator>,
    /// The parent's value of a property that is not inherited.
    parent_reset_value: bool,
    /// The element's place among its siblings.
    sibling_position: bool,
    /// How much of the root element's font, through root-relative lengths.
    root_font: RootFontReads,
    /// A metric of a first available font, through a font-relative length.
    font_metrics: bool,
    /// What of the document's environment the winner's value resolves against.
    environment: StyleEnvironment,
    /// What the winner's substitution read beyond the element's custom properties, as
    /// `FfiNodeRecordReads` bits.
    substitution: u8,
    /// The custom properties the winner's substitution read by name.
    custom_properties: Vec<std::sync::Arc<[u16]>>,
    /// Whether the winner's substitution may read custom properties it does not name.
    unnamed_custom_properties: bool,
}

/// Whether a value computes against something of the element beyond its parent's style and its own
/// declarations: its place among its siblings, its own random values or its containers. A value
/// whose dependencies are unknown is taken to.
/// Whether a value computes against the element's place among its siblings, through a
/// tree-counting function. A value whose dependencies are unknown is taken to.
fn reads_sibling_position(dependencies: Option<crate::css::style_compute::ExternalValueDependencies>) -> bool {
    dependencies.is_none_or(|dependencies| dependencies.uses_tree_counting_function)
}

/// How much of the root element's font `value` resolves lengths against, by its `dependencies`
/// where they are known. Root-relative lengths are found by walking the value, which needs no
/// answer to whether the value is computationally independent.
fn reads_root_font(
    value: Option<&StyleValueData>,
    dependencies: Option<crate::css::style_compute::ExternalValueDependencies>,
) -> RootFontReads {
    value.map_or(RootFontReads::None, |value| {
        dependencies
            .unwrap_or_else(|| crate::css::style_compute::collect_external_value_dependencies(value))
            .root_font_reads
    })
}

/// Whether `value` resolves a length against a metric of the first available font of the element or
/// its parent, by its `dependencies` where they are known.
fn reads_font_metrics(
    value: Option<&StyleValueData>,
    dependencies: Option<crate::css::style_compute::ExternalValueDependencies>,
) -> bool {
    value.is_some_and(|value| {
        dependencies
            .unwrap_or_else(|| crate::css::style_compute::collect_external_value_dependencies(value))
            .font_metric_relative_length
    })
}

/// What of the document's environment `value` resolves against, by its `dependencies` where they
/// are known: the used color scheme, through `light-dark()` or a system color, the device pixel
/// ratio, through `image-set()`, and the axes of the viewport its viewport-relative lengths
/// resolve against.
fn environment_reads(
    value: Option<&StyleValueData>,
    dependencies: Option<crate::css::style_compute::ExternalValueDependencies>,
) -> StyleEnvironment {
    let Some(value) = value else {
        return StyleEnvironment::default();
    };
    dependency_environment_reads(
        dependencies.unwrap_or_else(|| crate::css::style_compute::collect_external_value_dependencies(value)),
    )
}

/// What of the document's environment a value with `dependencies` resolves against.
fn dependency_environment_reads(
    dependencies: crate::css::style_compute::ExternalValueDependencies,
) -> StyleEnvironment {
    let mut reads = StyleEnvironment::default();
    if dependencies.color_scheme_dependent {
        reads |= StyleEnvironment::COLOR_SCHEME;
    }
    if dependencies.device_pixel_ratio_dependent {
        reads |= StyleEnvironment::DEVICE_PIXEL_RATIO;
    }
    if dependencies.viewport_axes & crate::css::style_compute::VIEWPORT_WIDTH_AXIS != 0 {
        reads |= StyleEnvironment::VIEWPORT_WIDTH;
    }
    if dependencies.viewport_axes & crate::css::style_compute::VIEWPORT_HEIGHT_AXIS != 0 {
        reads |= StyleEnvironment::VIEWPORT_HEIGHT;
    }
    reads
}

/// What of the document's environment the computed value of `property` reads whatever its value:
/// `color-scheme` computes the used color scheme, and a border, outline or column rule width is
/// snapped to device pixels.
fn property_environment_reads(property: u16) -> StyleEnvironment {
    use crate::css::property_metadata::property_id as prop;
    if property == prop::COLOR_SCHEME {
        return StyleEnvironment::COLOR_SCHEME;
    }
    if crate::css::style_compute::property_snaps_as_border_width(property) {
        return StyleEnvironment::DEVICE_PIXEL_RATIO;
    }
    StyleEnvironment::default()
}

fn depends_on_element(dependencies: Option<crate::css::style_compute::ExternalValueDependencies>) -> bool {
    dependencies.is_none_or(|dependencies| {
        dependencies.uses_tree_counting_function
            || dependencies.uses_random_function
            || dependencies.container_relative_length_unit_mask != 0
    })
}

/// What the engine's cascade of an element holds below its winners, for a winner whose substitution
/// produces `revert` or `revert-layer`.
pub(in crate::css::style) trait CascadeBelow {
    fn native_appearance_sources(&self) -> &[WinnerSource];

    fn disables_native_appearance(&self, winner: &Winner) -> bool {
        use crate::css::cascaded_properties::CascadeOrigin;
        crate::css::style_compute::property_disables_native_appearance(winner.property)
            && matches!(
                self.priority_of(winner.source, winner.important).cascade_origin(),
                CascadeOrigin::Author | CascadeOrigin::AuthorPresentationalHint
            )
    }

    /// The priority of the block a winner of the cascade came from.
    fn priority_of(&self, source: WinnerSource, important: bool) -> CascadePriority;

    /// The highest declaration of `property` or its mapped counterpart that none of the reverting declarations,
    /// at their priorities with the keywords they substituted to, roll back past, with its priority. The reverting
    /// declarations the lookup meets on the way are added to `reverted`.
    fn winner_below(
        &self,
        property: u16,
        counterpart: Option<u16>,
        reverted: &mut smallvec::SmallVec<[(CascadePriority, CascadeOperator); 2]>,
    ) -> Option<(CascadePriority, Winner)>;

    /// The own declarations of an element no rule reaches, which its winners name in place of
    /// those of the node they are keyed by, where the cascade is of those alone.
    fn declared_only(&self) -> Option<&super::pipeline::DeclaredOnly>;
}

pub(in crate::css::style) enum ResolvedWinnerValue<'a> {
    Written(&'a RetainedStyleValueData),
    Substituted(RetainedStyleValueData),
}

impl ResolvedWinnerValue<'_> {
    fn value(&self) -> &RetainedStyleValueData {
        match self {
            Self::Written(value) => value,
            Self::Substituted(value) => value,
        }
    }

    fn into_substituted(self) -> Option<RetainedStyleValueData> {
        match self {
            Self::Written(_) => None,
            Self::Substituted(value) => Some(value),
        }
    }
}

/// Where a winner rolled back below a revert decides: at the declaration it rolled back to, by
/// its block's priority and its index in the block, or at the revert, which rolled back as
/// `operator`.
struct RolledBack {
    place: (CascadePriority, usize),
    revert: (CascadePriority, usize),
    /// Every revert the property rolled back below, from the winner's down, as the counterpart may be rolled back past
    /// by one below the winner's.
    reverts: smallvec::SmallVec<[(CascadePriority, CascadeOperator); 2]>,
}

/// The logical or physical counterpart of `property` in the element's resolved writing mode and direction.
fn logical_counterpart(property: u16, writing_mode: u8, direction: u8) -> Option<u16> {
    use crate::css::style_compute::{
        LOGICAL_ALIAS_BIT, PHYSICAL_TO_LOGICAL_BIT, map_logical_alias_to_physical, map_physical_to_logical_alias,
        table_row_bits,
    };
    let bits = table_row_bits(property);
    if bits & (LOGICAL_ALIAS_BIT | PHYSICAL_TO_LOGICAL_BIT) == 0 {
        return None;
    }
    Some(match bits & LOGICAL_ALIAS_BIT != 0 {
        true => map_logical_alias_to_physical(property, writing_mode, direction),
        false => map_physical_to_logical_alias(property, writing_mode, direction),
    })
}

/// What a drive computes for: the node whose record it inherits from (the flat-tree parent, or
/// the originating element of a pseudo-element) and the element facts the computation's
/// adjustments read.
#[derive(Clone, Copy)]
pub(in crate::css::style) struct DriveSubject {
    /// What is being driven, element or pseudo-element.
    pub(in crate::css::style) target: computed::ComputedStyleTarget,
    /// The flat-tree parent the element inherits from; the document element has none and
    /// inherits from the initial values.
    pub(in crate::css::style) parent: Option<StyleNodeID>,
    pub(in crate::css::style) facts: u32,
}

/// The element facts a pseudo-element's computation reads: the C++ adjustments for what the
/// originating element is stay off for its pseudo-elements, past the ones about its markup
/// language.
const PSEUDO_ELEMENT_ADJUSTMENT_FACTS: u32 = {
    use bridge::element_adjustment_fact as fact;
    fact::IS_MATHML
        | fact::IS_MATHML_MTABLE
        | fact::IS_MATHML_MTR
        | fact::IS_MATHML_MTD
        | fact::IS_TH
        | fact::HAS_ANIMATIONS
};

/// The outermost shorthand a longhand pending substitution takes its part of, and the value that
/// shorthand was written with. A shorthand nested in another, such as `border-width` in `border`,
/// is itself pending the outer one.
fn written_shorthand_of_pending(
    shorthand: u16,
    value: &crate::css::style_value::RetainedStyleValueData,
) -> (u16, &crate::css::style_value::RetainedStyleValueData) {
    match value.data() {
        crate::css::style_value::StyleValueData::PendingSubstitution {
            original_shorthand,
            original_shorthand_value,
        } => written_shorthand_of_pending(*original_shorthand, original_shorthand_value),
        _ => (shorthand, value),
    }
}

/// The longhand's part of a substituted shorthand value, as the cascade expands it.
fn expanded_longhand_value(
    shorthand: u16,
    property: u16,
    value: &crate::css::style_value::RetainedStyleValueData,
) -> Option<crate::css::style_value::RetainedStyleValueData> {
    let mut found = None;
    crate::css::style_compute::expand_shorthands_with(shorthand, value, false, &mut |longhand, data, _| {
        if longhand == property && found.is_none() {
            found = Some(data.clone());
        }
    });
    found
}

fn shorthand_longhand_value(
    property: u16,
    data: &crate::css::style_value::StyleValueData,
) -> Option<crate::css::style_value::RetainedStyleValueData> {
    let crate::css::style_value::StyleValueData::Shorthand(shorthand_payload) = data else {
        return None;
    };
    let ShorthandPayload {
        sub_properties, values, ..
    } = &**shorthand_payload;
    for (&sub_property, sub_value) in sub_properties.as_slice().iter().zip(values.as_slice()) {
        if sub_property == property {
            return Some(sub_value.clone());
        }
        if let Some(found) = shorthand_longhand_value(property, sub_value.data()) {
            return Some(found);
        }
    }
    None
}

/// Whether a longhand is read by the box-type transformation, which rewrites the computed display.
/// A `-webkit-box` becomes a block container while its `-webkit-box-orient` and `continue` say
/// that `-webkit-line-clamp` applies to it.
fn property_feeds_box_type_transformation(property: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    matches!(
        property,
        prop::DISPLAY | prop::POSITION | prop::FLOAT | prop::_WEBKIT_BOX_ORIENT | prop::CONTINUE
    )
}

/// Whether a longhand's new value would start an animation or a transition in the C++
/// computation, register anchor names there, or feed the counter-style environment identity it
/// resolves.
/// The longhands the drive's font resolution selects a font by, which its request carries.
fn font_resolution_selects_by(property: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    matches!(
        property,
        prop::FONT_FAMILY
            | prop::FONT_STYLE
            | prop::FONT_WEIGHT
            | prop::FONT_WIDTH
            | prop::FONT_OPTICAL_SIZING
            | prop::FONT_SIZE_ADJUST
            | prop::FONT_SYNTHESIS_WEIGHT
            | prop::FONT_SYNTHESIS_STYLE
            | prop::FONT_SYNTHESIS_SMALL_CAPS
    )
}

/// The computed style groups a moved longhand reaches. One the font group carries feeds no group of
/// its own and reaches every value the font feeds, through the font group: a delta moving it is
/// driven in full, as is one moving a longhand no registered group names.
fn moved_longhand_groups(property: u16) -> u32 {
    use crate::css::table_group_builder::group_index;
    // NB: The computation writes a longhand the bits beside the groups hold into the bits
    //     themselves: it reaches only the groups other than the one its readers see it in.
    if crate::css::computed_values::StyleBitField::of(property).is_some() {
        return StyleGroupMasks::get().dependencies(property)
            & !crate::css::computed_values::computed_group_output_mask(property).unwrap_or(0);
    }
    match StyleGroupMasks::get().dependencies(property) {
        0 if font_group_carries_longhand(property) => 1 << group_index::FONT,
        0 => (1 << crate::css::table_group_builder::group_index::COUNT) - 1,
        groups => groups,
    }
}

/// Whether what `property_id` is declared with, where its value computes directly, computes without
/// a drive and without a logical mapping.
fn longhand_takes_plain_values(property: u16) -> bool {
    use crate::css::style_compute::{LOGICAL_ALIAS_BIT, computes_directly, computes_in_font_phases, table_row_bits};
    computes_directly(property)
        && !computes_in_font_phases(property)
        && table_row_bits(property) & LOGICAL_ALIAS_BIT == 0
        && moved_longhand_groups(property) & (1 << crate::css::table_group_builder::group_index::FONT) == 0
}

/// The font-phase longhands the font group carries without a group binding of their own.
fn font_group_carries_longhand(property: u16) -> bool {
    use crate::css::property_metadata::property_id as prop;
    font_resolution_selects_by(property)
        || matches!(
            property,
            prop::FONT_FEATURE_SETTINGS
                | prop::FONT_KERNING
                | prop::FONT_LANGUAGE_OVERRIDE
                | prop::FONT_PALETTE
                | prop::FONT_VARIANT_ALTERNATES
                | prop::FONT_VARIANT_CAPS
                | prop::FONT_VARIANT_EAST_ASIAN
                | prop::FONT_VARIANT_EMOJI
                | prop::FONT_VARIANT_LIGATURES
                | prop::FONT_VARIANT_NUMERIC
                | prop::FONT_VARIANT_POSITION
                | prop::FONT_VARIATION_SETTINGS
                | prop::MATH_DEPTH
                | prop::MATH_SHIFT
                | prop::MATH_STYLE
                | prop::TEXT_RENDERING
        )
}

/// Static checks attached to the original declaration spelling at input preparation, in one word:
/// the external dependencies of the value a longhand computes from, packed the way a winner
/// memoizes them (bits 0-20 and 31), or zero for a value that waits on substitution (bit 23), and how
/// the longhand computes from the value (bits 24-27).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(in crate::css::style) struct WrittenValueChecks(u32);

const _: () = assert!(size_of::<WrittenValueChecks>() == 4);
const _: () = assert!(
    winner_store::DEPENDENCY_BITS
        & (WrittenValueChecks::WAITS_ON_SUBSTITUTION
            | WrittenValueChecks::IS_SHORTHAND
            | WrittenValueChecks::PLAIN
            | WrittenValueChecks::COMPUTES_TO_ITSELF
            | WrittenValueChecks::IS_INITIAL)
        == 0
);

impl WrittenValueChecks {
    const WAITS_ON_SUBSTITUTION: u32 = 1 << 23;
    const IS_SHORTHAND: u32 = 1 << 24;
    const PLAIN: u32 = 1 << 25;
    const COMPUTES_TO_ITSELF: u32 = 1 << 26;
    const IS_INITIAL: u32 = 1 << 27;

    /// Whether the value is a shorthand declared whole, of which a longhand computes from its part.
    fn is_shorthand(self) -> bool {
        self.0 & Self::IS_SHORTHAND != 0
    }

    /// Whether the longhand computes from this value, written as a declared value, by having it
    /// absolutized against the element's context, with what it computes against told by these
    /// checks: no drive, no font resolution and no logical mapping have anything to do with it.
    fn is_plain(self) -> bool {
        self.0 & Self::PLAIN != 0
    }

    /// What is known of how the longhand computes from the value where nothing zooms it.
    fn known_computation(self) -> crate::css::style_compute::KnownComputation {
        crate::css::style_compute::KnownComputation {
            to_itself: self.0 & Self::COMPUTES_TO_ITSELF != 0,
            is_initial: self.0 & Self::IS_INITIAL != 0,
        }
    }

    /// The packed external dependencies of the value, when they were prepared.
    pub(in crate::css::style) fn dependencies(self) -> u32 {
        self.0 & winner_store::DEPENDENCY_BITS
    }

    /// Whether the value waits on `var()` or `attr()` substitution before it computes.
    pub(in crate::css::style) fn waits_on_substitution(self) -> bool {
        self.0 & Self::WAITS_ON_SUBSTITUTION != 0
    }

    pub(in crate::css::style) fn prepare(
        property: u16,
        value: &crate::css::style_value::RetainedStyleValueData,
    ) -> Self {
        use crate::css::style_value::StyleValueData;
        match value.data() {
            StyleValueData::Unresolved { .. } | StyleValueData::PendingSubstitution { .. } => {
                Self(Self::WAITS_ON_SUBSTITUTION)
            }
            // The longhand a shorthand declared whole contributes is what a winner computes from.
            data @ StyleValueData::Shorthand { .. } => Self(
                Self::IS_SHORTHAND
                    | shorthand_longhand_value(property, data)
                        .map_or(0, |part| Self::of_longhand_value(property, &part)),
            ),
            _ => Self(Self::of_longhand_value(property, value)),
        }
    }

    /// The checks of `value` that depend on the value alone: what it computes against, and whether
    /// it computes to itself. Zero for a value it is not known of.
    fn of_value(value: &crate::css::style_value::RetainedStyleValueData) -> u32 {
        use crate::css::style_compute::{
            try_external_value_dependencies, value_absolutization_is_identity_where_nothing_zooms,
            value_is_a_plain_scalar,
        };
        use crate::css::style_value::StyleValueData;
        let data = value.data();
        // NB: Most declared values are scalars, of which nothing need be walked to tell this. It runs for
        //     each declaration of a style attribute, on the one thread that takes them in.
        if value_is_a_plain_scalar(data) {
            return winner_store::pack_dependencies(Default::default()) | Self::COMPUTES_TO_ITSELF;
        }
        if matches!(data, StyleValueData::Unresolved { .. }) {
            return 0;
        }
        let Some(dependencies) = try_external_value_dependencies(data) else {
            return 0;
        };
        let to_itself = match value_absolutization_is_identity_where_nothing_zooms(data) {
            true => Self::COMPUTES_TO_ITSELF,
            false => 0,
        };
        winner_store::pack_dependencies(dependencies) | to_itself
    }

    /// The checks of `value`, which `property` computes from: those of the value alone, then those
    /// of this longhand declaring it.
    fn of_longhand_value(property: u16, value: &crate::css::style_value::RetainedStyleValueData) -> u32 {
        use crate::css::style_compute::{
            initial_value_data, initial_value_dependencies, table_row_bits, value_computes_directly,
        };
        if !(crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID
            ..=crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID)
            .contains(&property)
        {
            return Self::of_value(value);
        }
        let is_initial_value = value.pointer() == initial_value_data(property);
        // NB: A shorthand mostly leaves longhands at their initial values, whose dependencies are known.
        let mut bits = match is_initial_value {
            true => {
                let to_itself =
                    crate::css::style_compute::value_absolutization_is_identity_where_nothing_zooms(value.data());
                winner_store::pack_dependencies(initial_value_dependencies(property))
                    | (u32::from(to_itself) * Self::COMPUTES_TO_ITSELF)
            }
            false => Self::of_value(value),
        };
        if bits & winner_store::DEPENDENCIES_COMPUTED == 0 {
            return bits;
        }
        let dependencies = winner_store::unpack_dependencies(bits & winner_store::DEPENDENCY_BITS);
        if longhand_takes_plain_values(property) && value_computes_directly(property, value.data(), Some(dependencies))
        {
            bits |= Self::PLAIN;
        }
        if is_initial_value
            && !crate::css::property_metadata::property_is_inherited(property)
            && table_row_bits(property) == 0
            && !dependencies.inheritance_dependent
        {
            bits |= Self::IS_INITIAL;
        }
        bits
    }
}

/// The physical sides of an element's margins whose cascaded values come from the user agent's style sheet, as
/// `user_agent_margin_side` bits: those whose own winning declaration, or that of their flow-relative counterpart where
/// that one wins over it, is the user agent's.
fn user_agent_margin_sides(
    winners: &[Winner],
    priority_of: impl Fn(&Winner) -> CascadePriority,
    writing_mode: u8,
    direction: u8,
) -> u8 {
    use crate::css::cascaded_properties::CascadeOrigin;
    use crate::css::computed_value_types::user_agent_margin_side as side;
    use crate::css::property_metadata::property_id as prop;
    [
        (prop::MARGIN_TOP, side::TOP),
        (prop::MARGIN_RIGHT, side::RIGHT),
        (prop::MARGIN_BOTTOM, side::BOTTOM),
        (prop::MARGIN_LEFT, side::LEFT),
    ]
    .into_iter()
    .filter(|&(physical, _)| {
        let flow_relative = crate::css::style_compute::map_physical_to_logical_alias(physical, writing_mode, direction);
        // The winners come in the order the cascade resolved them, rollbacks included, so the first of the two is
        // the one the logical pair takes its value from.
        winners
            .iter()
            .find(|winner| winner.property == physical || winner.property == flow_relative)
            .is_some_and(|winner| priority_of(winner).cascade_origin() == CascadeOrigin::UserAgent)
    })
    .fold(0, |sides, (_, bit)| sides | bit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_longhand_names_the_outermost_written_shorthand() {
        use crate::css::property_metadata::property_id;
        use crate::css::style_value::{RetainedStyleValueData, StyleValueData};

        for (shorthand, nested_shorthand) in [
            (property_id::BACKGROUND, property_id::BACKGROUND_POSITION),
            (property_id::BORDER, property_id::BORDER_WIDTH),
            (property_id::FONT, property_id::FONT_VARIANT),
        ] {
            let written = RetainedStyleValueData::from_owned(StyleValueData::Number { value: 1.0 });
            let nested = RetainedStyleValueData::from_owned(StyleValueData::PendingSubstitution {
                original_shorthand: shorthand,
                original_shorthand_value: written.clone_retained(),
            });
            let (found_shorthand, found_value) = written_shorthand_of_pending(nested_shorthand, &nested);
            assert_eq!(found_shorthand, shorthand);
            assert!(std::ptr::eq(found_value.pointer(), written.pointer()));
            let (found_shorthand, found_value) = written_shorthand_of_pending(shorthand, &written);
            assert_eq!(found_shorthand, shorthand);
            assert!(std::ptr::eq(found_value.pointer(), written.pointer()));
        }
    }
}
