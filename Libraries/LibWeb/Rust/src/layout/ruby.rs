/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use inline_formatting_context::InlineFormattingContext;
use inline_level_iterator::{EmptyInlineBox, Item, ItemType};
use std::ops::Range;

#[derive(Clone, Debug)]
pub(super) struct Column {
    pub container: Node,
    cells: Vec<Cell>,
    count: usize,
}

#[derive(Clone, Debug)]
struct Cell {
    level: Level,
    items: Vec<Item>,
    slot: Option<usize>,
    row: usize,
}

impl Column {
    pub fn base(&self) -> impl DoubleEndedIterator<Item = &Item> {
        self.cells
            .iter()
            .filter(|cell| !cell.level.annotation)
            .flat_map(|cell| &cell.items)
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.cells.iter().flat_map(|cell| &cell.items)
    }

    pub fn width(&self, measure: impl Fn(&[Item]) -> CssPixels) -> CssPixels {
        if self.count == 1 {
            return self
                .cells
                .iter()
                .map(|cell| measure(&cell.items))
                .max()
                .unwrap_or_default();
        }
        let mut widths = vec![CssPixels::default(); self.count];
        let mut span = CssPixels::default();
        for cell in &self.cells {
            let width = cell.slot.map_or(&mut span, |index| &mut widths[index]);
            *width = (*width).max(measure(&cell.items));
        }
        span.max(widths.into_iter().fold(CssPixels::default(), |sum, width| sum + width))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Level {
    container: Node,
    level_box: Node,
    box_: Node,
    annotation: bool,
    under: bool,
    anonymous: bool,
}

impl Level {
    fn of(context: &InlineFormattingContext<'_>, container: Node, child: Node, grandchild: Node) -> Self {
        let mut level = Self {
            container,
            level_box: container,
            box_: container,
            annotation: false,
            under: false,
            anonymous: true,
        };
        if !context.facts(child).is_fragmented_inline() {
            return level;
        }
        let display = context.style(child).display();
        if !display.is_internal_ruby() {
            return level;
        }
        level.box_ = child;
        level.annotation = display.is_ruby_annotation();
        level.anonymous = matches!(
            display.internal,
            display_internal::RUBY_BASE_CONTAINER | display_internal::RUBY_TEXT_CONTAINER
        );
        if level.anonymous {
            level.level_box = child;
        }
        if level.anonymous && !grandchild.is_invalid() && context.facts(grandchild).is_fragmented_inline() {
            let inner = context.style(grandchild).display();
            let expected = if level.annotation {
                display_internal::RUBY_TEXT
            } else {
                display_internal::RUBY_BASE
            };
            if inner.is_internal_ruby() && inner.internal == expected {
                level.box_ = grandchild;
                level.anonymous = false;
            }
        }
        level
    }
}

pub(super) fn inside_annotation(pass: &LayoutPass<'_>, block: Node, mut node: Node) -> bool {
    while !node.is_invalid() && node != block {
        if StyleValues::for_node(pass, node).display().is_ruby_annotation() {
            return true;
        }
        node = pass.parent(node);
    }
    false
}

fn levels_of(context: &InlineFormattingContext<'_>, node: Node, levels: &mut Vec<Level>) {
    let mut child = node;
    let mut grandchild = NodeSlotId::INVALID;
    let mut parent = context.parent_node(child);
    while !parent.is_invalid() && parent != context.containing_block {
        if context.style(parent).display().is_ruby_inside() {
            levels.push(Level::of(context, parent, child, grandchild));
        }
        grandchild = child;
        child = parent;
        parent = context.parent_node(parent);
    }
    levels.reverse();
}

struct Run {
    level: Level,
    items: Vec<Item>,
    pending_space: Option<CssPixels>,
}

impl Run {
    // https://drafts.csswg.org/css-ruby-1/#box-fixup
    // 7. Suppress line breaks: Convert all forced line breaks inside ruby annotations (regardless of white-space
    //    value) as defined for collapsible segment breaks in CSS Text Level 3 § 4.1.2.
    fn push(&mut self, context: &InlineFormattingContext<'_>, node: Node, item: Item) {
        if item.type_ == ItemType::ForcedBreak {
            let style = context.style(context.parent_node(node));
            self.pending_space = style.font().first_available_font().map(|font| {
                CssPixels::nearest_value_for_f32(font.glyph_width(b' ' as u32))
                    + style.letter_spacing()
                    + style.word_spacing()
            });
            return;
        }
        if let Some(space) = self.pending_space.take()
            && let Some(previous) = self.items.last_mut()
            && !previous.is_collapsible_whitespace
            && !item.is_collapsible_whitespace
        {
            previous.margin_end += space;
        }
        self.items.push(item);
    }

    fn is_separator(&self) -> bool {
        self.level.anonymous && !self.items.is_empty() && self.items.iter().all(|item| item.is_collapsible_whitespace)
    }

    fn trim(&mut self) {
        let last_content = self.items.iter().rposition(|item| !item.is_collapsible_whitespace);
        let mut space = self.level.anonymous || last_content.is_some();
        let mut index = 0;
        self.items.retain_mut(|item| {
            let trailing = last_content.is_some_and(|last| index > last);
            index += 1;
            let preceded_by_space = space;
            space = item.is_collapsible_whitespace;
            if !space || (!preceded_by_space && !trailing) {
                return true;
            }
            if !item.carries_inline_box_edges() {
                return false;
            }
            item.type_ = ItemType::InlineEdge;
            item.inline_size = CssPixels::default();
            item.is_collapsible_whitespace = false;
            true
        });
    }
}

struct Group {
    container: Node,
    runs: Vec<Run>,
}

impl Group {
    fn run(&mut self, level: Level) -> &mut Run {
        if self.runs.last().is_none_or(|run| run.level != level) {
            self.runs.push(Run {
                level,
                items: Vec::new(),
                pending_space: None,
            });
        }
        self.runs.last_mut().unwrap()
    }

    // https://drafts.csswg.org/css-ruby-1/#box-fixup
    fn finish(mut self, context: &InlineFormattingContext<'_>, output: &mut Vec<Item>) {
        let mut start = 0;
        let mut previous_annotation = false;
        for index in 0..self.runs.len() {
            if self.runs[index].is_separator() {
                let next = self.runs.get(index + 1);
                if index == 0
                    || next.is_none()
                    || next.is_some_and(|next| next.level.annotation && !previous_annotation)
                {
                    self.runs[index].items.clear();
                } else if previous_annotation && next.is_some_and(|next| !next.level.annotation) {
                    append_segment(context, output, &mut self.runs[start..index]);
                    output.append(&mut self.runs[index].items);
                    start = index + 1;
                    previous_annotation = false;
                } else if previous_annotation
                    && next.is_some_and(|next| next.level.level_box != self.runs[index - 1].level.level_box)
                {
                    self.runs[index].items.clear();
                } else {
                    self.runs[index].level.annotation = previous_annotation;
                }
                continue;
            }
            if !self.runs[index].level.annotation
                && (previous_annotation
                    || (index > start && self.runs[index - 1].level.level_box != self.runs[index].level.level_box))
            {
                append_segment(context, output, &mut self.runs[start..index]);
                start = index;
            }
            previous_annotation = self.runs[index].level.annotation;
        }
        append_segment(context, output, &mut self.runs[start..]);
    }
}

// https://drafts.csswg.org/css-ruby-1/#ruby-pairing
fn append_segment(context: &InlineFormattingContext<'_>, output: &mut Vec<Item>, runs: &mut [Run]) {
    let Some(split) = runs.iter().position(|run| run.level.annotation) else {
        for run in runs {
            output.append(&mut run.items);
        }
        return;
    };
    let container = runs[split].level.container;
    let mut slots = Vec::<Vec<Cell>>::new();
    let mut spans = Vec::new();
    let mut row = 0;
    let mut under = false;
    for layer in
        runs.chunk_by_mut(|a, b| a.level.annotation == b.level.annotation && a.level.level_box == b.level.level_box)
    {
        let level = layer[0].level;
        if level.annotation {
            row += 1;
            // https://drafts.csswg.org/css-ruby-1/#rubypos
            // Different levels of annotations alternate between over and under.
            under = match context.style(level.level_box).ruby_position() {
                ruby_position::ALTERNATE => row > 1 && !under,
                ruby_position::UNDER => true,
                _ => false,
            };
        }
        let spanning = level.annotation && layer.len() == 1 && level.anonymous;
        let mut ordinal = 0;
        for run in layer {
            if run.level.anonymous && run.items.is_empty() {
                continue;
            }
            let separator = run.is_separator();
            if !separator {
                run.trim();
            }
            let cell = Cell {
                level: Level { under, ..run.level },
                items: std::mem::take(&mut run.items),
                slot: None,
                row,
            };
            if spanning && !cell.items.is_empty() {
                spans.push(cell);
                continue;
            }
            let index = if separator { ordinal * 2 } else { ordinal * 2 + 1 };
            if !separator {
                ordinal += 1;
            }
            if slots.len() <= index {
                slots.resize_with(index + 1, Vec::new);
            }
            if !cell.items.is_empty() {
                slots[index].push(cell);
            }
        }
    }

    // https://drafts.csswg.org/css-ruby-1/#auto-hiding
    // AD-HOC: Keep identical annotations visible until the comparison can use the original, untransformed text.
    let mut count = 0;
    for mut cells in slots.into_iter().filter(|cells| !cells.is_empty()) {
        if !spans.is_empty() {
            for cell in &mut cells {
                cell.slot = Some(count);
            }
            spans.append(&mut cells);
            count += 1;
        } else if cells.iter().any(|cell| cell.level.annotation) {
            output.push(Item::ruby(Column {
                container,
                cells,
                count: 1,
            }));
        } else {
            for mut cell in cells {
                output.append(&mut cell.items);
            }
        }
    }
    if !spans.is_empty() {
        spans.sort_by_key(|cell| cell.row);
        output.push(Item::ruby(Column {
            container,
            cells: spans,
            count: count.max(1),
        }));
    }
}

// https://drafts.csswg.org/css-ruby-1/#break-between
// The annotations are ignored when determining soft wrap opportunities for the base level.
fn restore_break_after_column(
    context: &InlineFormattingContext<'_>,
    prepared: &prepared_inline_content::PreparedInlineContent,
    before: &Item,
    after: &mut Item,
) {
    let Some(column) = before.ruby_column() else { return };
    let Some(previous) = column
        .base()
        .rev()
        .find(|item| item.type_ != ItemType::InlineEdge)
        .filter(|item| item.type_ == ItemType::Text)
    else {
        return;
    };
    let next = after
        .ruby_column()
        .and_then(|column| column.base().find(|item| item.type_ != ItemType::InlineEdge))
        .unwrap_or(after);
    if next.type_ != ItemType::Text
        || next.is_collapsible_whitespace
        || prepared.items[next.prepared_item_index as usize].has(prepared_inline_content::PreparedItem::BREAK_AFTER_WBR)
    {
        return;
    }
    let style = context.style(context.parent_node(next.node));
    let mut ancestor = context.parent_node(previous.node);
    while !ancestor.is_invalid()
        && ancestor != context.containing_block
        && !context.pass.is_ancestor(ancestor, next.node, context.containing_block)
    {
        ancestor = context.parent_node(ancestor);
    }
    if ancestor.is_invalid() {
        return;
    }
    let left = context.pass.text_content(previous.node);
    let right = context.pass.text_content(next.node);
    let previous_style = context.style(context.parent_node(previous.node));
    let opportunity_with = |word_break| {
        text_chunker::soft_wrap_opportunity_between(
            &left.text[..previous.offset_in_node + previous.length_in_node],
            &right.text[next.offset_in_node..],
            None,
            0,
            word_break,
            style.line_break(),
            context.pass.arena().text_line_break_language(next.node),
            previous_style.hyphens() != hyphens::NONE,
        )
    };
    after.can_break_before = context.style(ancestor).text_wrap_mode() == text_wrap_mode::WRAP
        && (opportunity_with(style.word_break())
            || (previous_style.text_wrap_mode() == text_wrap_mode::WRAP
                && previous_style.word_break() == word_break::BREAK_ALL
                && opportunity_with(word_break::BREAK_ALL)));
}

fn finish_group(
    context: &InlineFormattingContext<'_>,
    stack: &mut Vec<Group>,
    output: &mut Vec<Item>,
    out_of_flow: &mut Vec<Item>,
) {
    let group = stack.pop().unwrap();
    if let Some(parent) = stack.last_mut() {
        group.finish(context, &mut parent.runs.last_mut().unwrap().items);
    } else if out_of_flow.is_empty() {
        group.finish(context, output);
    } else {
        let mut columns = Vec::new();
        group.finish(context, &mut columns);
        let mut pending = out_of_flow.drain(..).peekable();
        for column in columns {
            while let Some(item) = pending.next_if(|item| item.prepared_item_index < column.prepared_item_index) {
                output.push(item);
            }
            output.push(column);
        }
        output.extend(pending);
    }
}

pub(super) fn group_items(
    context: &InlineFormattingContext<'_>,
    prepared: &prepared_inline_content::PreparedInlineContent,
    items: Vec<Item>,
    empty_boxes: &mut Vec<EmptyInlineBox>,
) -> Vec<Item> {
    let mut output = Vec::with_capacity(items.len());
    let mut stack = Vec::<Group>::new();
    let mut out_of_flow = Vec::new();
    let mut levels = Vec::new();
    let mut pending_boxes = std::mem::take(empty_boxes).into_iter().peekable();
    let mut items = items.into_iter();
    let mut index = 0;
    let mut leading_end = 0;
    loop {
        let empty = pending_boxes.next_if(|empty| empty.position == index);
        let (node, mut item) = if let Some(empty) = &empty {
            (empty.node, None)
        } else if let Some(item) = items.next() {
            index += 1;
            let node = match item.type_ {
                ItemType::ForcedBreak => prepared.items[item.prepared_item_index as usize].node(),
                ItemType::Text
                | ItemType::InlineEdge
                | ItemType::Element
                | ItemType::FloatingElement
                | ItemType::AbsolutelyPositionedElement => item.node,
                _ => NodeSlotId::INVALID,
            };
            (node, Some(item))
        } else {
            break;
        };
        levels.clear();
        if !node.is_invalid() {
            levels_of(context, node, &mut levels);
        }
        if item.as_ref().is_some_and(|item| item.type_ == ItemType::ForcedBreak)
            && !levels.iter().any(|level| level.annotation)
        {
            levels.clear();
        }
        // FIXME: Flatten deeper nesting until copying and placing nested columns no longer recurse on the native stack.
        levels.truncate(32);
        let shared = stack
            .iter()
            .zip(&levels)
            .take_while(|(group, level)| group.container == level.container)
            .count();
        while stack.len() > shared {
            finish_group(context, &mut stack, &mut output, &mut out_of_flow);
        }
        if let Some(mut empty) = empty {
            let internal = context.style(node).display().is_internal_ruby();
            if levels.is_empty() || internal {
                empty.position = output.len();
                empty_boxes.push(empty);
                if !internal {
                    continue;
                }
            } else if prepared.empty_inline_bidi_position(node).is_none() {
                item = Some(Item::empty_inline(node));
            } else {
                continue;
            }
        }
        if let Some(item) = item.take_if(|item| {
            matches!(
                item.type_,
                ItemType::FloatingElement | ItemType::AbsolutelyPositionedElement
            )
        }) {
            if stack.is_empty() {
                output.push(item);
            } else {
                out_of_flow.push(item);
            }
            continue;
        }
        for (depth, &level) in levels.iter().enumerate().skip(shared) {
            if let Some(parent) = stack.last_mut() {
                parent.run(levels[depth - 1]);
            }
            stack.push(Group {
                container: level.container,
                runs: Vec::new(),
            });
        }
        if let Some(group) = stack.last_mut() {
            let run = group.run(*levels.last().unwrap());
            if let Some(item) = item {
                run.push(context, node, item);
            }
        } else if let Some(mut item) = item {
            while output
                .get(leading_end)
                .is_some_and(|item| item.is_collapsible_whitespace)
            {
                leading_end += 1;
            }
            if output.len() == leading_end + 1
                && output[leading_end]
                    .ruby_column()
                    .is_some_and(|column| column.base().next().is_none())
            {
                if item.is_collapsible_whitespace {
                    continue;
                }
                item.can_break_before = false;
            }
            if item.type_ == ItemType::ForcedBreak {
                leading_end = output.len() + 1;
            }
            output.push(item);
        }
    }
    while !stack.is_empty() {
        finish_group(context, &mut stack, &mut output, &mut out_of_flow);
    }
    for index in 1..output.len() {
        let (before, after) = output.split_at_mut(index);
        restore_break_after_column(context, prepared, &before[index - 1], &mut after[0]);
    }
    output
}

#[derive(Clone)]
pub(super) struct LineColumn {
    pub container: Node,
    cells: Vec<LineCell>,
}

#[derive(Clone)]
struct LineCell {
    level: Level,
    row: usize,
    fragments: Range<usize>,
    offset: CssPixels,
    extra: CssPixels,
}

impl Column {
    pub fn append(self, width: CssPixels, mut append: impl FnMut(&mut [Item], bool) -> Range<usize>) -> LineColumn {
        let mut offsets = Vec::new();
        if self.count > 1 {
            offsets.resize(self.count + 1, CssPixels::default());
            for cell in &self.cells {
                if let Some(index) = cell.slot {
                    offsets[index + 1] = offsets[index + 1].max(inline_level_iterator::inline_extent(&cell.items));
                }
            }
            let used = offsets.iter().fold(CssPixels::default(), |sum, value| sum + *value);
            let extra = (width - used) / self.count;
            for index in 1..self.count {
                offsets[index] = offsets[index - 1] + offsets[index] + extra;
            }
            offsets[self.count] = width;
        }
        let cells = self
            .cells
            .into_iter()
            .map(|mut cell| {
                let (offset, end) = match cell.slot {
                    Some(index) if !offsets.is_empty() => (offsets[index], offsets[index + 1]),
                    _ => (CssPixels::default(), width),
                };
                LineCell {
                    level: cell.level,
                    row: cell.row,
                    offset,
                    extra: end - offset - inline_level_iterator::inline_extent(&cell.items),
                    fragments: append(&mut cell.items, cell.level.annotation),
                }
            })
            .collect();
        LineColumn {
            container: self.container,
            cells,
        }
    }
}

pub(super) fn text_insets(style: StyleValues<'_>) -> (CssPixels, CssPixels) {
    let font = style.first_available_font();
    let facts = font.facts();
    let Some(bounds) = facts.bounding_box_of_all_glyphs else {
        return Default::default();
    };
    let scale = facts.pixel_size / f32::from(bounds.units_per_em);
    let inset = |metric, edge| {
        (line_builder::font_metric_in_whole_pixels(metric) - line_builder::font_metric_in_whole_pixels(edge * scale))
            .max(CssPixels::default())
    };
    (
        inset(style.font_ascent(), f32::from(bounds.y_max)),
        inset(style.font_descent(), -f32::from(bounds.y_min)),
    )
}

fn bounds(
    context: &InlineFormattingContext<'_>,
    share: (bool, bool),
    fragments: &[line_box_fragment::LineBoxFragmentData],
    baseline: CssPixels,
    style: StyleValues<'_>,
) -> (CssPixels, CssPixels) {
    let insets = |style| {
        if !share.0 && !share.1 {
            return Default::default();
        }
        let (over, under) = text_insets(style);
        (
            if share.0 { over } else { CssPixels::default() },
            if share.1 { under } else { CssPixels::default() },
        )
    };
    let (over, under) = insets(style);
    let mut top = baseline - line_builder::font_metric_in_whole_pixels(style.font_ascent()) + over;
    let mut bottom = baseline + line_builder::font_metric_in_whole_pixels(style.font_descent()) - under;
    for fragment in fragments {
        if fragment.is_atomic_inline {
            let cells = fragment.box_cells();
            top = top.min(fragment.block_offset - cells.margin_top - cells.border_box_top(false));
            bottom = bottom.max(
                fragment.block_offset + cells.content_block_size + cells.margin_bottom + cells.border_box_bottom(false),
            );
        } else {
            let (over, under) = if fragment.glyphs.is_some() {
                insets(context.style(fragment.style_source))
            } else {
                Default::default()
            };
            top = top.min(fragment.block_offset + over);
            bottom = bottom.max(fragment.block_offset + fragment.block_length - under);
        }
    }
    (top, bottom)
}

#[derive(Default)]
pub(super) struct Baselines {
    boxes: HashMap<Node, (CssPixels, CssPixels)>,
}

impl Baselines {
    pub fn new(line: &line_box::LineBoxData) -> Self {
        let mut result = Self::default();
        for (&box_, entry) in &line.inline_box_baselines {
            result.boxes.insert(box_, (entry.baseline, CssPixels::default()));
        }
        result
    }

    pub fn apply(self, context: &InlineFormattingContext<'_>, line: &mut line_box::LineBoxData) {
        for (&box_, entry) in &mut line.inline_box_baselines {
            let mut node = box_;
            while !node.is_invalid() && node != context.containing_block {
                if let Some(&(_, shift)) = self.boxes.get(&node) {
                    entry.baseline += shift;
                    entry.accumulated_vertical_shift += shift;
                }
                node = context.parent_node(node);
            }
        }
    }
}

impl LineColumn {
    pub fn place(
        &self,
        context: &InlineFormattingContext<'_>,
        line: &mut line_box::LineBoxData,
        baseline: CssPixels,
        baselines: &mut Baselines,
        leading: (CssPixels, CssPixels),
    ) -> Option<(CssPixels, CssPixels)> {
        let range = self.cells.first()?.fragments.start..self.cells.last()?.fragments.end;
        let origin = line
            .fragments
            .get(range)?
            .iter()
            .filter(|f| !f.is_fully_truncated)
            .map(|f| f.inline_offset - f.bidi_edges.0)
            .min()?;
        let base_baseline = baselines.boxes.get(&self.container).map_or(baseline, |entry| entry.0);
        let share_before = leading.0 > CssPixels::default();
        let share_after = leading.1 > CssPixels::default();
        let (mut top, mut bottom) = bounds(
            context,
            (share_before, share_after),
            &[],
            base_baseline,
            context.style(self.container),
        );
        // The space that the emphasis marks of the base text take over and under everything else.
        let mut marks_over = CssPixels::default();
        let mut marks_under = CssPixels::default();
        for row in self.cells.chunk_by(|a, b| a.row == b.row) {
            let level = row[0].level;
            let share = if level.annotation {
                let adjacent = if level.under { share_after } else { share_before };
                (adjacent, adjacent)
            } else {
                (share_before, share_after)
            };
            let mut row_top = base_baseline;
            let mut row_bottom = base_baseline;
            for cell in row {
                let fragments = &mut line.fragments[cell.fragments.clone()];
                let start = fragments
                    .iter()
                    .map(|f| f.inline_offset - f.bidi_edges.0)
                    .min()
                    .unwrap_or(origin);
                let box_ = cell.level.box_;
                let style = context.style(box_);
                align(fragments, origin + cell.offset - start, cell.extra, style);
                let baseline = baselines.boxes.get(&box_).map_or(base_baseline, |entry| entry.0);
                let (first, last) = bounds(context, share, fragments, baseline, style);
                let sides = context.sides_of_entered_inline_box(box_);
                row_top = row_top.min(first - sides.margin_top - sides.border_box_top(false));
                row_bottom = row_bottom.max(last + sides.margin_bottom + sides.border_box_bottom(false));
            }
            if !level.annotation {
                top = top.min(row_top);
                bottom = bottom.max(row_bottom);
                let base = row.iter().flat_map(|cell| &line.fragments[cell.fragments.clone()]);
                for fragment in base.filter(|fragment| fragment.glyphs.is_some() && !fragment.is_ruby_annotation) {
                    let Some(mark) = text_emphasis::EmphasisMark::of(*context.style(fragment.style_source)) else {
                        continue;
                    };
                    let marks = if mark.is_over {
                        &mut marks_over
                    } else {
                        &mut marks_under
                    };
                    *marks = (*marks).max(mark.block_size());
                }
                continue;
            }
            // https://drafts.csswg.org/css-ruby-1/#rubypos
            // If multiple ruby annotation containers have the same ruby-position, they stack outwards from the base text.
            let shift = if level.under {
                bottom - row_top
            } else {
                top - row_bottom
            };
            top = top.min(row_top + shift);
            bottom = bottom.max(row_bottom + shift);
            for cell in row {
                for fragment in &mut line.fragments[cell.fragments.clone()] {
                    fragment.block_offset += shift;
                    fragment.accumulated_vertical_shift += shift;
                }
                let shifted_box = if level.level_box == self.container {
                    cell.level.box_
                } else {
                    level.level_box
                };
                if shifted_box != self.container
                    && let Some(entry) = baselines.boxes.get_mut(&shifted_box)
                {
                    entry.1 = shift;
                }
            }
        }
        // https://drafts.csswg.org/css-text-decor-4/#text-emphasis-position-property
        // "If emphasis marks are applied to characters for which ruby is drawn in the same position as the emphasis
        //  mark, the emphasis marks are placed outside the ruby."
        Some((top - marks_over, bottom + marks_under))
    }
}

// https://drafts.csswg.org/css-ruby-1/#ruby-align-property
fn align(
    fragments: &mut [line_box_fragment::LineBoxFragmentData],
    origin: CssPixels,
    excess: CssPixels,
    style: StyleValues<'_>,
) {
    let mode = style.ruby_align();
    let mut gaps = Vec::new();
    if excess > CssPixels::default() && matches!(mode, ruby_align::SPACE_AROUND | ruby_align::SPACE_BETWEEN) {
        let mut previous_cjk = false;
        let mut after_space = None;
        for (index, fragment) in fragments.iter().enumerate() {
            let Some(run) = &fragment.glyphs else {
                if let Some(gap) = after_space.take() {
                    gaps.push(gap);
                }
                previous_cjk = false;
                continue;
            };
            let text = fragment.text();
            let cjk = text_chunker::cjk_script_runs(text);
            let mut previous_cluster = None;
            for (glyph_index, placed) in run.glyphs.placed().enumerate() {
                let cluster = placed.cluster_start as usize;
                if previous_cluster.replace(cluster) == Some(cluster) {
                    continue;
                }
                let space = text.get(cluster) == Some(&u16::from(b' '));
                let is_cjk = !space && cjk.get(cluster).copied().unwrap_or(false);
                if previous_cjk && is_cjk {
                    gaps.push((index, glyph_index));
                }
                if space {
                    after_space = Some((index, glyph_index + 1));
                } else if let Some(gap) = after_space.take() {
                    gaps.push(gap);
                }
                previous_cjk = is_cjk;
            }
        }
    }
    let gap = if gaps.is_empty() {
        CssPixels::default()
    } else {
        excess / (gaps.len() + usize::from(mode == ruby_align::SPACE_AROUND))
    };
    let mut offset = origin
        + match mode {
            ruby_align::START if style.direction() == direction::RTL => excess,
            ruby_align::START => CssPixels::default(),
            ruby_align::SPACE_BETWEEN if !gaps.is_empty() => CssPixels::default(),
            ruby_align::SPACE_AROUND if !gaps.is_empty() => gap / 2,
            _ => excess / 2,
        };
    let mut gaps = gaps.into_iter().peekable();
    for (index, fragment) in fragments.iter_mut().enumerate() {
        fragment.inline_offset += offset;
        if gaps.peek().is_none_or(|&(i, _)| i != index) {
            continue;
        }
        let Some(run) = &mut fragment.glyphs else { continue };
        let mut glyphs = libgfx_rust::text_layout::GlyphBuffer::default();
        let mut added = CssPixels::default();
        for (i, mut placed) in run.glyphs.placed().enumerate() {
            if gaps.next_if_eq(&(index, i)).is_some() {
                added += gap;
            }
            placed.x += added.to_double() as f32;
            if gaps.peek() == Some(&(index, i + 1)) {
                placed.glyph.advance += gap.to_double() as f32;
            }
            glyphs.push_placed(placed);
        }
        if gaps.next_if(|&(i, _)| i == index).is_some() {
            added += gap;
        }
        run.glyphs = glyphs;
        run.width += added.to_double() as f32;
        fragment.inline_length += added;
        offset += added;
    }
}
