/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The styles that first formatted lines are laid out and painted with.
//! https://drafts.csswg.org/css-pseudo-4/#first-line-pseudo

use super::layout_node_arena::LayoutNodeArena;
use super::node_data::{
    GENERATED_FOR_FIRST_LETTER, GENERATED_FOR_MARKER, NodeFlag, NodeKind, NodeSlotId, pseudo_kind_of,
};
use super::node_facts;
use super::style_values::StyleValues;
use super::tree_mutation::HostCalls;
use super::tree_plan::TextWrapperKind;
use super::used_values::RootInputCells;
use crate::cow_map::{CowMap, CowSet};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::white_space_collapse;
use crate::css::css_pixels::CssPixels;
use crate::css::style::bridge::FfiStyleInvalidationField;
use crate::css::style::layout_style::{DerivedStyleRecord, HeldLayoutStyle};
use crate::css::style::pipeline::{FirstLineStyleInputs, Record};
use crate::css::style::tree::StyleNodeID;
use std::sync::Arc;

/// The style of a row on a first formatted line, in place of the one it holds.
pub(crate) struct FirstLineStyle {
    /// The style of the row's text and boxes on the line. That of the block container the line is in is the block's own,
    /// but with what it hands down to the line's content taken from the `::first-line` pseudo-element.
    style: HeldLayoutStyle,
    /// The style of the `::first-line` pseudo-element, for the block container the line is in.
    pseudo_element: Option<HeldLayoutStyle>,
    inputs: Option<FirstLineStyleInputs>,
    /// The size of the viewport that the style was computed from, where it may have read it.
    viewport: Option<[u64; 2]>,
}

impl FirstLineStyle {
    pub(crate) fn style(&self) -> ComputedValuesView<'_> {
        self.style.view()
    }

    pub(crate) fn pseudo_element(&self) -> Option<ComputedValuesView<'_>> {
        self.pseudo_element.as_ref().map(HeldLayoutStyle::view)
    }

    /// Whether the style was computed from `inputs`, and from a viewport of the size `viewport` if it read that, so
    /// that it is the one they give.
    fn is_from(&self, inputs: Option<&FirstLineStyleInputs>, viewport: [u64; 2]) -> bool {
        inputs.is_some() && self.inputs.as_ref() == inputs && self.viewport.is_none_or(|read| read == viewport)
    }

    fn records(&self) -> [Option<u64>; 2] {
        [
            Some(self.style.record()),
            self.pseudo_element.as_ref().map(HeldLayoutStyle::record),
        ]
    }
}

/// The first line styles of the rows on lines that rules for `::first-line` apply to. Every other row has none.
pub(crate) type FirstLineStyleTable = CowMap<NodeSlotId, Arc<FirstLineStyle>>;

#[derive(Clone, Default)]
pub(super) struct FirstLineStyles {
    /// The rows of the elements that match rules for `::first-line`.
    originating_rows: CowSet<NodeSlotId>,
    styles: FirstLineStyleTable,
    /// The boxes of floated `::first-letter`s that hold a style inherited from a first line. A float is laid out just
    /// once, so its box holds that style itself.
    floated_letters: CowMap<NodeSlotId, Arc<FloatedLetter>>,
}

/// What the style of a floated `::first-letter` on a first line was computed from, as for [`FirstLineStyle`].
struct FloatedLetter {
    inputs: Option<FirstLineStyleInputs>,
    viewport: Option<[u64; 2]>,
}

/// The styles found for the content of first formatted lines.
#[derive(Default)]
struct FoundLineStyles {
    rows: FirstLineStyleTable,
    /// The boxes of floated `::first-letter`s, with the record that each inherits from.
    floated_letters: Vec<(NodeSlotId, u64)>,
    /// The boxes on lines whose content has yet to be styled, with the record that it inherits from.
    unvisited: Vec<(NodeSlotId, u64)>,
}

/// An inline box on a first formatted line.
enum InlineOnFirstLine {
    Styled(Arc<FirstLineStyle>),
    /// The box of an element that inherits straight from the box around it, whose style is to be computed.
    UnstyledElement(StyleNodeID, UnstyledInline),
}

/// An inline box on a first formatted line, with what its style there is computed from.
struct UnstyledInline {
    slot: NodeSlotId,
    /// The element that rules style the box for, if any.
    style_node: Option<StyleNodeID>,
    /// The record of the box around it, and the one that it inherits from.
    box_record: u64,
    parent_record: u64,
    inputs: Option<FirstLineStyleInputs>,
}

impl LayoutNodeArena {
    pub(crate) fn first_line_styles(&self) -> &FirstLineStyleTable {
        &self.first_line.styles
    }

    /// The elements whose `::first-line` rules apply to a line with a style that may read the size of the viewport, one
    /// for each such style.
    pub(crate) fn nodes_with_first_line_reading_viewport(&self) -> impl Iterator<Item = StyleNodeID> {
        let styles = self.first_line.styles.iter();
        let letters = self.first_line.floated_letters.iter();
        styles
            .map(|(&slot, style)| (slot, style.viewport))
            .chain(letters.map(|(&slot, letter)| (slot, letter.viewport)))
            .filter(|(_, viewport)| viewport.is_some())
            .filter_map(|(slot, _)| {
                std::iter::successors(Some(slot), |&slot| {
                    let parent = self.data(slot).parent.get();
                    (!parent.is_invalid()).then_some(parent)
                })
                .find(|slot| self.first_line.originating_rows.contains(slot))
                .and_then(|block| self.node_style_node(block))
            })
    }

    /// Notes whether the element of `slot`, whose style changed, matches rules for `::first-line`.
    pub(super) fn note_first_line_rules(&mut self, slot: NodeSlotId) {
        let data = self.data(slot);
        let matches_rules = self.has_style_engine()
            && data.generated_for.get() == 0
            && !node_facts::has_flag(data, NodeFlag::Anonymous)
            && self
                .with_style_store(|engine| engine.style_record_matches_first_line_rules(self.node_style_record(slot)));
        if matches_rules {
            self.first_line.originating_rows.insert(slot);
            self.line_and_letter_styles_derived
                .store(true, std::sync::atomic::Ordering::Relaxed);
        } else if !self.first_line.originating_rows.is_empty() {
            self.first_line.originating_rows.remove(&slot);
        }
    }

    /// Forgets the first line style of `slot`, which is being freed, and answers the records it pinned.
    pub(super) fn forget_first_line_style(&mut self, slot: NodeSlotId) -> impl Iterator<Item = u64> + use<> {
        let mut forgotten = None;
        if !self.first_line.originating_rows.is_empty() {
            self.first_line.originating_rows.remove(&slot);
        }
        if !self.first_line.styles.is_empty() {
            forgotten = self.first_line.styles.remove(&slot);
        }
        if !self.first_line.floated_letters.is_empty() {
            self.first_line.floated_letters.remove(&slot);
        }
        forgotten.into_iter().flat_map(|style| style.records()).flatten()
    }

    /// Styles the content of each line that rules for `::first-line` apply to, as the tree, the styles of its rows and
    /// the rules are now. A line whose styles changed is laid out or painted again.
    pub(crate) fn refresh_first_line_styles(&mut self, host_calls: HostCalls<'_>) {
        if self.first_line.originating_rows.is_empty()
            && self.first_line.styles.is_empty()
            && self.first_line.floated_letters.is_empty()
        {
            return;
        }
        let originating_rows: Vec<_> = self.first_line.originating_rows.iter().copied().collect();
        let mut found = FoundLineStyles::default();
        for block in originating_rows {
            if let Some(line_block) = self.block_of_first_formatted_line(block) {
                self.style_first_line(block, line_block, &mut found);
            }
        }
        // OPTIMIZATION: The lines are styled together, one level of boxes at a time, as the elements on them are often
        //               styled alike.
        while !found.unvisited.is_empty() {
            let parents = std::mem::take(&mut found.unvisited);
            self.style_inlines_on_first_lines(parents, &mut found);
        }
        let FoundLineStyles {
            rows: styles,
            floated_letters,
            ..
        } = found;
        let previous = std::mem::replace(&mut self.first_line.styles, styles.clone());
        for (&slot, style) in styles.iter() {
            let previous_style = previous.get(&slot);
            if previous_style.is_none_or(|previous| previous.records() != style.records()) {
                self.first_line_style_changed(host_calls, slot, previous_style, Some(style));
            }
        }
        for (&slot, previous_style) in previous.iter() {
            if !styles.contains_key(&slot) {
                self.first_line_style_changed(host_calls, slot, Some(previous_style), None);
            }
        }
        let replaced = previous
            .iter()
            .filter(|(slot, previous)| !styles.get(slot).is_some_and(|style| Arc::ptr_eq(style, previous)));
        self.with_style_engine(|engine| {
            for record in replaced.flat_map(|(_, style)| style.records()).flatten() {
                engine.unpin_layout_style_record(record);
            }
        });
        self.style_floated_letters(host_calls, floated_letters);
    }

    /// Whether the box `slot` of a floated `::first-letter` holds a style inherited from a first line.
    pub(super) fn is_floated_letter_on_first_line(&self, slot: NodeSlotId) -> bool {
        !self.first_line.floated_letters.is_empty() && self.first_line.floated_letters.contains_key(&slot)
    }

    /// Has the box of each floated `::first-letter` in `letters` inherit from the record given for it, and those that
    /// did so before inherit from their parent again.
    // https://drafts.csswg.org/css-pseudo-4/#first-letter-styling
    fn style_floated_letters(&mut self, host_calls: HostCalls<'_>, letters: Vec<(NodeSlotId, u64)>) {
        let mut previous = std::mem::take(&mut self.first_line.floated_letters);
        for (slot, parent_record) in letters {
            let Some(originating) = self.node_style_node(slot) else {
                continue;
            };
            let inputs_of = |arena: &mut Self| {
                let own_record = arena.node_style_record(slot);
                arena.with_style_engine(|engine| {
                    engine.first_line_style_inputs(Some(originating), own_record, parent_record)
                })
            };
            let inputs = inputs_of(self);
            let viewport = self.with_style_engine(|engine| engine.viewport_size());
            if let Some(letter) = previous.remove(&slot)
                && inputs.is_some()
                && letter.inputs == inputs
                && letter.viewport.is_none_or(|read| read == viewport)
            {
                self.first_line.floated_letters.insert(slot, letter);
                continue;
            }
            // FIXME: A letter that sets a property such as `border` to `inherit` should take that from the block and the
            //        rest from the first line. It keeps the style from its parent.
            let derived = self.with_style_engine(|engine| {
                let pseudo_kind = pseudo_kind_of(GENERATED_FOR_FIRST_LETTER);
                let record = engine.first_line_record_of_pseudo_element(originating, pseudo_kind, parent_record)?;
                (!engine.style_record_reads_parent_reset_values(record))
                    .then(|| DerivedStyleRecord::pin(engine, record))
            });
            let viewport = match &derived {
                // NB: An element that generates no box may be what read the viewport for the record the letter inherits.
                Some(derived) => self.with_style_engine(|engine| {
                    let letter = engine.viewport_size_read_by(derived.record);
                    letter.or_else(|| engine.viewport_size_read_by(parent_record))
                }),
                None => Some(viewport),
            };
            if let Some(derived) = derived {
                self.apply_first_letter_style_record(host_calls, slot, originating, derived);
            }
            // NB: These are the inputs with the style the box holds now, so that they differ once it takes another one.
            let inputs = inputs_of(self);
            let letter = Arc::new(FloatedLetter { inputs, viewport });
            self.first_line.floated_letters.insert(slot, letter);
        }
        for (&slot, _) in previous.iter() {
            self.reinherit_first_letter_box_from_parent(host_calls, slot);
        }
    }

    fn first_line_style_changed(
        &mut self,
        host_calls: HostCalls<'_>,
        slot: NodeSlotId,
        previous: Option<&Arc<FirstLineStyle>>,
        new: Option<&Arc<FirstLineStyle>>,
    ) {
        let own_style = self.data(slot).style.get();
        let layout_style =
            |style: Option<&Arc<FirstLineStyle>>| style.map_or(own_style, |style| Some(style.style.style()));
        let keeps_layout_inputs = self.style_move_keeps_layout_inputs(slot, layout_style(previous), layout_style(new));
        if !keeps_layout_inputs {
            self.invalidate_fragments_and_intrinsic_sizes_of_self_and_ancestors(slot);
            self.set_needs_layout_update(slot, true);
        }
        let own_record = self.node_style_record(slot);
        let records =
            |style: Option<&Arc<FirstLineStyle>>| style.map_or([Some(own_record), None], |style| style.records());
        let Some(node) = self.nearest_style_node(slot) else {
            return;
        };
        let level = FfiStyleInvalidationField::LevelMask as u32;
        let ([previous, previous_pseudo_element], [new, new_pseudo_element]) = (records(previous), records(new));
        let mut damage = 0;
        self.with_style_engine(|engine| {
            for (old, new) in [(previous, new), (previous_pseudo_element, new_pseudo_element)] {
                // NB: Without a ::first-line, its background, decorations and opacity are those of the block, which a
                //     repaint takes in as it does those of the pseudo-element.
                let (Some(old), Some(new)) = (old.or(Some(own_record)), new.or(Some(own_record))) else {
                    continue;
                };
                if old == new {
                    continue;
                }
                let moved = engine.element_record_damage(node, true, old, new);
                if moved & level > damage & level {
                    damage = moved;
                }
            }
        });
        if previous_pseudo_element.is_some() != new_pseudo_element.is_some() {
            // NB: Only a block whose first line has a ::first-line paints a background beneath that line.
            self.note_paint_order_changed(slot);
        }
        if damage & level != 0 {
            host_calls.shell_style_damaged(slot, damage);
        }
    }

    /// Adds the style of `line_block`, whose first formatted line `block` starts with, to `styles`, and has the content
    /// of that line visited next.
    fn style_first_line(&mut self, block: NodeSlotId, line_block: NodeSlotId, styles: &mut FoundLineStyles) {
        let Some((block_node, line_block_node)) = self.node_style_node(block).zip(self.nearest_style_node(line_block))
        else {
            return;
        };
        let line_block_record = self.node_style_record(line_block);
        let block_record = self.node_style_record(block);
        let (inputs, viewport) = self.with_style_engine(|engine| {
            (
                engine.first_line_style_inputs(Some(block_node), block_record, line_block_record),
                engine.viewport_size(),
            )
        });
        // OPTIMIZATION: Computing a style takes far longer than telling that nothing it was computed from moved.
        if let Some(style) = self.first_line.styles.get(&line_block)
            && style.is_from(inputs.as_ref(), viewport)
            && let Some(record) = style.pseudo_element.as_ref().map(HeldLayoutStyle::record)
        {
            styles.rows.insert(line_block, style.clone());
            styles.unvisited.push((line_block, record));
            return;
        }
        let styled = self.with_style_engine(|engine| {
            let record = engine.first_line_record(block_node, line_block_node)?;
            let pseudo_element = HeldLayoutStyle::pin(engine, record);
            let derived = engine.reinherited_anonymous_style_record(line_block_record, record, None);
            Some((
                record,
                FirstLineStyle {
                    style: HeldLayoutStyle::adopt(engine, derived),
                    pseudo_element: Some(pseudo_element),
                    inputs,
                    viewport: engine.viewport_size_read_by(record),
                },
            ))
        });
        let Some((record, style)) = styled else {
            return;
        };
        styles.rows.insert(line_block, Arc::new(style));
        styles.unvisited.push((line_block, record));
    }

    /// Adds the style of each inline box in `parents`, boxes with the record that their content inherits on first
    /// formatted lines, to `styles`, and has the content of those visited next.
    fn style_inlines_on_first_lines(&mut self, parents: Vec<(NodeSlotId, u64)>, styles: &mut FoundLineStyles) {
        let mut inlines = Vec::new();
        for (parent, parent_record) in parents {
            self.find_inlines_on_first_line(parent, parent_record, &mut inlines, styles);
        }
        let unstyled: Vec<_> = inlines
            .iter()
            .filter_map(|(_, _, inline)| match inline {
                InlineOnFirstLine::UnstyledElement(node, inline) => Some((*node, inline.parent_record)),
                InlineOnFirstLine::Styled(_) => None,
            })
            .collect();
        let mut derived = self
            .with_style_engine(|engine| engine.derive_inlines_on_first_lines(&unstyled))
            .into_iter();
        for (slot, parent_record, inline) in inlines {
            let style = match inline {
                InlineOnFirstLine::Styled(style) => style,
                InlineOnFirstLine::UnstyledElement(_, inline) => {
                    self.style_inline_on_first_line(inline, derived.next().flatten())
                }
            };
            // NB: What a letter in the wrapper of a text inherits from elements that generate no box is found with it.
            let record = match self.text_wrapper_kind(slot) {
                Some(TextWrapperKind::DisplayContents) => parent_record,
                _ => style.style.record(),
            };
            styles.rows.insert(slot, style);
            styles.unvisited.push((slot, record));
        }
    }

    /// Adds each inline box in `parent`, whose content inherits from `parent_record`, to `inlines`, with that record.
    fn find_inlines_on_first_line(
        &mut self,
        parent: NodeSlotId,
        parent_record: u64,
        inlines: &mut Vec<(NodeSlotId, u64, InlineOnFirstLine)>,
        styles: &mut FoundLineStyles,
    ) {
        let mut child = self.data(parent).first_child.get();
        while !child.is_invalid() {
            let data = self.data(child);
            let next = data.next_sibling.get();
            let style = node_facts::node_style_view(data);
            // NB: Atomic inlines and markers keep their own style, and boxes out of flow aren't on the line.
            if node_facts::node_is_fragmented_inline(data, style)
                && !node_facts::node_is_out_of_flow(data, style)
                && !is_marker_content(data)
            {
                let inline = self.inline_on_first_line(child, parent_record);
                inlines.push((child, parent_record, inline));
            } else if is_first_letter_box(data) {
                let parent_record = self.record_inherited_on_first_line(self.first_letter_parent(child), parent_record);
                styles.floated_letters.push((child, parent_record));
            }
            child = next;
        }
    }

    /// The inline box `inline` on a first formatted line, where the box around it has `parent_record`: with its style,
    /// unless that is better computed with those of other elements.
    fn inline_on_first_line(&mut self, inline: NodeSlotId, parent_record: u64) -> InlineOnFirstLine {
        let own_record = self.node_style_record(inline);
        let data = self.data(inline);
        let generated_for = data.generated_for.get();
        let is_anonymous = node_facts::has_flag(data, NodeFlag::Anonymous);
        let is_principal_box = node_facts::has_flag(data, NodeFlag::IsPseudoElementPrincipalBox);
        // NB: Text and anonymous boxes only inherit.
        let style_node = match generated_for {
            0 => !is_anonymous,
            _ => is_principal_box,
        }
        .then(|| self.node_style_node(inline))
        .flatten();
        let inherits_from = match generated_for {
            0 => style_node
                .or_else(|| self.text_node_in_wrapper(inline))
                .and_then(|node| self.with_style_store(|engine| engine.inheritance_parent(node))),
            GENERATED_FOR_FIRST_LETTER => self.first_letter_parent(inline),
            _ => style_node,
        };
        let box_record = parent_record;
        let parent_record = self.record_inherited_on_first_line(inherits_from, box_record);
        let (inputs, viewport) = self.with_style_engine(|engine| {
            (
                engine.first_line_style_inputs(style_node, own_record, parent_record),
                engine.viewport_size(),
            )
        });
        if let Some(style) = self.first_line.styles.get(&inline)
            && style.is_from(inputs.as_ref(), viewport)
        {
            return InlineOnFirstLine::Styled(style.clone());
        }
        let unstyled = UnstyledInline {
            slot: inline,
            style_node,
            box_record,
            parent_record,
            inputs,
        };
        match style_node {
            // NB: Nothing pins the record of an element that generates no box, so what inherits from it can't wait.
            Some(node) if generated_for == 0 && parent_record == box_record => {
                InlineOnFirstLine::UnstyledElement(node, unstyled)
            }
            _ => InlineOnFirstLine::Styled(self.style_inline_on_first_line(unstyled, None)),
        }
    }

    // https://drafts.csswg.org/css-pseudo-4/#first-line-inheritance
    // "During CSS inheritance, the portion of a child element that occurs on the first line only inherits properties
    // applicable to the ::first-line pseudo-element from the ::first-line pseudo-element. For all other properties
    // inheritance is from the non-pseudo-element parent of the first line pseudo element."
    /// Computes the style of `inline`, from the record `derived` where that was computed for it with those of others.
    fn style_inline_on_first_line(
        &mut self,
        inline: UnstyledInline,
        derived: Option<Arc<Record>>,
    ) -> Arc<FirstLineStyle> {
        let UnstyledInline {
            slot,
            style_node,
            box_record,
            parent_record,
            inputs,
        } = inline;
        let own_record = self.node_style_record(slot);
        let generated_for = self.data(slot).generated_for.get();
        let (style, viewport) = self.with_style_engine(|engine| {
            let record = style_node.and_then(|node| match generated_for {
                0 => engine.first_line_record_of_inline(node, parent_record, derived),
                _ => engine.first_line_record_of_pseudo_element(node, pseudo_kind_of(generated_for), parent_record),
            });
            let viewport = match record {
                Some(record) => engine.viewport_size_read_by(record),
                None => style_node.map(|_| engine.viewport_size()),
            };
            // NB: The styles of elements that generate no box are noted here, as no other box has them.
            let viewport = viewport.or_else(|| {
                (parent_record != box_record)
                    .then(|| engine.viewport_size_read_by(parent_record))
                    .flatten()
            });
            let style = match record {
                // FIXME: Inherited values that an animation sets, such as a color, don't animate on the line.
                // NB: The record the inline holds shows its running animations, which the one for the line does not, so
                //     only what it inherits differs on the line.
                Some(record) if !engine.style_record_shows_animations(own_record) => {
                    HeldLayoutStyle::pin(engine, record)
                }
                record => {
                    let parent = record.unwrap_or(parent_record);
                    let derived = engine.reinherited_anonymous_style_record(own_record, parent, None);
                    HeldLayoutStyle::adopt(engine, derived)
                }
            };
            (style, viewport)
        });
        Arc::new(FirstLineStyle {
            style,
            pseudo_element: None,
            inputs,
            viewport,
        })
    }

    /// The element that the `::first-letter` whose box is `slot` inherits from.
    fn first_letter_parent(&self, slot: NodeSlotId) -> Option<StyleNodeID> {
        let originating = self.node_style_node(slot)?;
        let letter = self.data(slot).first_child.get();
        let text = (!letter.is_invalid()).then(|| self.node_style_node(letter)).flatten();
        text.and_then(|text| self.with_style_store(|engine| engine.first_letter_inheritance_parent(originating, text)))
            .or(Some(originating))
    }

    /// The record that content which inherits from the element `parent` inherits on a first formatted line, where the
    /// box around the content has `parent_record`. Elements with `display: contents` between the two generate no box,
    /// but what they declare is inherited all the same.
    fn record_inherited_on_first_line(&mut self, parent: Option<StyleNodeID>, parent_record: u64) -> u64 {
        self.with_style_engine(|engine| {
            let boxless: Vec<_> = std::iter::successors(parent, |&element| engine.inheritance_parent(element))
                .take_while(|&element| engine.displays_contents(element))
                .collect();
            boxless.into_iter().rev().fold(parent_record, |record, element| {
                engine
                    .first_line_record_of_inline(element, record, None)
                    .unwrap_or(record)
            })
        })
    }

    /// The style node of the nearest inclusive ancestor of `slot` that an element generated.
    fn nearest_style_node(&self, slot: NodeSlotId) -> Option<StyleNodeID> {
        std::iter::successors(Some(slot), |&slot| {
            let parent = self.data(slot).parent.get();
            (!parent.is_invalid()).then_some(parent)
        })
        .find(|&slot| !node_facts::has_flag(self.data(slot), NodeFlag::Anonymous))
        .and_then(|slot| self.node_style_node(slot))
    }

    /// The block container that holds the first formatted line of `block`, which is `block` or a block it starts with,
    /// or none where it has no such line or the `::first-line` of a block nested in it takes it.
    // INTEROP: css-pseudo-4 nests the `::first-line` of an inner block in that of an outer one, which it inherits from.
    //          Other engines style the line with just the innermost.
    // https://drafts.csswg.org/css-pseudo-4/#first-text-line
    // "The first formatted line of an element may occur inside a block-level descendant in the same flow (i.e., a
    // block-level descendant that is not out-of-flow due to floating or positioning)."
    fn block_of_first_formatted_line(&self, block: NodeSlotId) -> Option<NodeSlotId> {
        let data = self.data(block);
        let style = node_facts::node_style_view(data);
        if !node_facts::kind_is_block_container(data.kind.get())
            || data.kind.get() == NodeKind::TableWrapper
            || node_facts::node_is_flex_or_grid_container(style)
        {
            return None;
        }
        if node_facts::has_flag(data, NodeFlag::ChildrenAreInline) {
            return match self.first_inline_content(block)? {
                FirstInlineContent::OnLine => Some(block),
                FirstInlineContent::Block(child) if self.first_line.originating_rows.contains(&child) => None,
                FirstInlineContent::Block(child) => self.block_of_first_formatted_line(child),
            };
        }
        let mut child = data.first_child.get();
        while !child.is_invalid() {
            let data = self.data(child);
            let is_skipped = node_facts::node_is_out_of_flow(data, node_facts::node_style_view(data))
                || is_marker_content(data)
                || node_facts::kind_is_svg_resource_box(data.kind.get());
            if !is_skipped {
                if self.first_line.originating_rows.contains(&child) {
                    return None;
                }
                if let Some(line_block) = self.block_of_first_formatted_line(child) {
                    return Some(line_block);
                }
                // NB: An anonymous block may hold just the white space or the boxes out of flow before a block.
                if !node_facts::has_flag(data, NodeFlag::Anonymous) {
                    return None;
                }
            }
            child = data.next_sibling.get();
        }
        None
    }

    /// The first content in `parent`, a block container of inline content or an inline box in one, that a line forms
    /// around or that ends the lines before it.
    fn first_inline_content(&self, parent: NodeSlotId) -> Option<FirstInlineContent> {
        let mut child = self.data(parent).first_child.get();
        while !child.is_invalid() {
            let data = self.data(child);
            let style = node_facts::node_style_view(data);
            if node_facts::kind_is_text(data.kind.get()) {
                let collapse = node_facts::node_style_view(self.data(parent)).map(|style| style.white_space_collapse());
                let source = self.published_text_source(child, false);
                let text = source.data.to_utf16();
                let preserves_breaks = collapse == Some(white_space_collapse::PRESERVE_BREAKS);
                let is_collapsed = (preserves_breaks || collapse == Some(white_space_collapse::COLLAPSE))
                    && text.iter().all(|&unit| {
                        u8::try_from(unit)
                            .is_ok_and(|unit| unit.is_ascii_whitespace() && !(preserves_breaks && unit == b'\n'))
                    });
                if !text.is_empty() && !is_collapsed {
                    return Some(FirstInlineContent::OnLine);
                }
            } else if is_first_letter_box(data)
                || (data.kind.get() == NodeKind::BreakNode
                    && !style.is_some_and(|style| style.is_absolutely_positioned()))
            {
                return Some(FirstInlineContent::OnLine);
            } else if data.kind.get() == NodeKind::WordBreakOpportunityNode
                || node_facts::node_is_out_of_flow(data, style)
                || node_facts::kind_is_svg_resource_box(data.kind.get())
            {
                child = data.next_sibling.get();
                continue;
            } else if node_facts::node_is_fragmented_inline(data, style) {
                if let Some(content) = self.first_inline_content(child) {
                    return Some(content);
                }
                // https://drafts.csswg.org/css-inline-3/#invisible-line-boxes
                // NB: An inline box that holds nothing still forms a line with its margins, borders and padding.
                if style.is_some_and(|style| has_inline_edges(StyleValues::new(style))) {
                    return Some(FirstInlineContent::OnLine);
                }
            } else if style.is_some_and(|style| style.display().is_block_outside()) {
                return Some(FirstInlineContent::Block(child));
            } else {
                return Some(FirstInlineContent::OnLine);
            }
            child = data.next_sibling.get();
        }
        None
    }
}

enum FirstInlineContent {
    OnLine,
    Block(NodeSlotId),
}

fn has_inline_edges(style: StyleValues<'_>) -> bool {
    let mut sides = RootInputCells::default();
    // NB: Any size to resolve percentages against tells whether they are zero.
    sides.resolve_horizontal_box_model(&style, CssPixels::from_integer(100));
    [
        sides.margin_left,
        sides.margin_right,
        sides.border_left,
        sides.border_right,
        sides.padding_left,
        sides.padding_right,
    ]
    .into_iter()
    .any(|side| side != CssPixels::default())
}

fn is_marker_content(data: &super::node_data::NodeData) -> bool {
    data.kind.get() == NodeKind::ListItemMarkerBox || data.generated_for.get() == GENERATED_FOR_MARKER
}

fn is_first_letter_box(data: &super::node_data::NodeData) -> bool {
    data.generated_for.get() == GENERATED_FOR_FIRST_LETTER
        && node_facts::has_flag(data, NodeFlag::IsPseudoElementPrincipalBox)
}
