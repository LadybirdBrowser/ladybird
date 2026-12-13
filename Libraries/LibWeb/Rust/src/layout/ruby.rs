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
    pub base: Vec<Item>,
    pub annotation: Vec<Item>,
    pub annotation_box: Node,
    pub base_box: Node,
    pub container: Node,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Level {
    container: Node,
    box_: Node,
    annotation: bool,
    anonymous: bool,
}

impl Level {
    fn of(context: &InlineFormattingContext<'_>, container: Node, child: Node, grandchild: Node) -> Self {
        let mut level = Self {
            container,
            box_: container,
            annotation: false,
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
        level.annotation = matches!(
            display.internal,
            display_internal::RUBY_TEXT | display_internal::RUBY_TEXT_CONTAINER
        );
        level.anonymous = matches!(
            display.internal,
            display_internal::RUBY_BASE_CONTAINER | display_internal::RUBY_TEXT_CONTAINER
        );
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
        let display = StyleValues::for_node(pass, node).display();
        if display.is_internal_ruby()
            && matches!(
                display.internal,
                display_internal::RUBY_TEXT | display_internal::RUBY_TEXT_CONTAINER
            )
        {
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
    fn finish(mut self, output: &mut Vec<Item>) {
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
                    append_segment(output, &mut self.runs[start..index]);
                    output.append(&mut self.runs[index].items);
                    start = index + 1;
                    previous_annotation = false;
                } else {
                    self.runs[index].level.annotation = previous_annotation;
                }
                continue;
            }
            if previous_annotation && !self.runs[index].level.annotation {
                append_segment(output, &mut self.runs[start..index]);
                start = index;
            }
            previous_annotation = self.runs[index].level.annotation;
        }
        append_segment(output, &mut self.runs[start..]);
    }
}

// https://drafts.csswg.org/css-ruby-1/#ruby-pairing
fn append_segment(output: &mut Vec<Item>, runs: &mut [Run]) {
    let Some(split) = runs.iter().position(|run| run.level.annotation) else {
        for run in runs {
            output.append(&mut run.items);
        }
        return;
    };
    // FIXME: Pair each annotation level with the same sequence of bases.
    let (bases, annotations) = runs.split_at_mut(split);
    let spans = annotations.len() == 1 && annotations[0].level.anonymous;
    let mut bases = bases
        .iter_mut()
        .filter(|run| !run.level.anonymous || !run.items.is_empty())
        .peekable();
    let mut annotations = annotations
        .iter_mut()
        .filter(|run| !run.level.anonymous || !run.items.is_empty())
        .peekable();
    while bases.peek().is_some() || annotations.peek().is_some() {
        let base_space = !spans && bases.peek().is_some_and(|run| run.is_separator());
        let annotation_space = annotations.peek().is_some_and(|run| run.is_separator());
        let base = if annotation_space && !base_space {
            None
        } else {
            bases.next()
        };
        let annotation = if base_space && !annotation_space {
            None
        } else {
            annotations.next()
        };
        let Some(annotation) = annotation else {
            if let Some(base) = base {
                output.append(&mut base.items);
            }
            continue;
        };
        let level = annotation.level;
        let base_box = base.as_ref().map_or(level.container, |base| base.level.box_);
        let mut items = Vec::new();
        if let Some(base) = base {
            if !base_space {
                base.trim();
            }
            items = std::mem::take(&mut base.items);
        }
        if spans {
            for base in bases.by_ref() {
                if !base.is_separator() {
                    base.trim();
                }
                items.append(&mut base.items);
            }
        }
        if !annotation_space {
            annotation.trim();
        }
        if annotation.items.is_empty() {
            output.append(&mut items);
            continue;
        }
        // https://drafts.csswg.org/css-ruby-1/#auto-hiding
        // AD-HOC: Keep identical annotations visible until the comparison can use the original, untransformed text.
        output.push(Item::ruby(Column {
            container: level.container,
            annotation_box: level.box_,
            base_box,
            base: items,
            annotation: std::mem::take(&mut annotation.items),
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
        .base
        .iter()
        .rev()
        .find(|item| item.type_ != ItemType::InlineEdge)
        .filter(|item| item.type_ == ItemType::Text)
    else {
        return;
    };
    let next = after
        .ruby_column()
        .and_then(|column| column.base.iter().find(|item| item.type_ != ItemType::InlineEdge))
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

fn finish_group(stack: &mut Vec<Group>, output: &mut Vec<Item>, out_of_flow: &mut Vec<Item>) {
    let group = stack.pop().unwrap();
    if let Some(parent) = stack.last_mut() {
        group.finish(&mut parent.runs.last_mut().unwrap().items);
    } else if out_of_flow.is_empty() {
        group.finish(output);
    } else {
        let mut columns = Vec::new();
        group.finish(&mut columns);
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
            finish_group(&mut stack, &mut output, &mut out_of_flow);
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
                    .is_some_and(|column| column.base.is_empty())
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
        finish_group(&mut stack, &mut output, &mut out_of_flow);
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
    pub annotation_box: Node,
    pub base_box: Node,
    pub base: Range<usize>,
    pub annotation: Range<usize>,
    pub width: CssPixels,
    pub base_width: CssPixels,
    pub annotation_width: CssPixels,
}

fn bounds(
    fragments: &[line_box_fragment::LineBoxFragmentData],
    baseline: CssPixels,
    style: StyleValues<'_>,
) -> (CssPixels, CssPixels) {
    let mut top = baseline - line_builder::font_metric_in_whole_pixels(style.font_ascent());
    let mut bottom = baseline + line_builder::font_metric_in_whole_pixels(style.font_descent());
    for fragment in fragments {
        if fragment.is_atomic_inline {
            let cells = fragment.box_cells();
            top = top.min(fragment.block_offset - cells.margin_top - cells.border_box_top(false));
            bottom = bottom.max(
                fragment.block_offset + cells.content_block_size + cells.margin_bottom + cells.border_box_bottom(false),
            );
        } else {
            top = top.min(fragment.block_offset);
            bottom = bottom.max(fragment.block_offset + fragment.block_length);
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
        for entry in &line.inline_box_baselines {
            result.boxes.insert(entry.box_, (entry.baseline, CssPixels::default()));
        }
        result
    }

    pub fn apply(self, context: &InlineFormattingContext<'_>, line: &mut line_box::LineBoxData) {
        for entry in &mut line.inline_box_baselines {
            let mut node = entry.box_;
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
    ) -> Option<(CssPixels, CssPixels)> {
        let fragments = line.fragments.get(self.base.start..self.annotation.end)?;
        let origin = fragments
            .iter()
            .filter(|f| !f.is_fully_truncated)
            .map(|f| f.inline_offset - f.bidi_edges.0)
            .min()?;
        let offset = |range: Range<usize>| {
            line.fragments[range]
                .iter()
                .map(|f| f.inline_offset - f.bidi_edges.0)
                .min()
                .unwrap_or(origin)
        };
        let base_shift = origin - offset(self.base.clone());
        let annotation_shift = origin - offset(self.annotation.clone());
        let base_baseline = baselines.boxes.get(&self.container).map_or(baseline, |entry| entry.0);
        let annotation_baseline = baselines
            .boxes
            .get(&self.annotation_box)
            .map_or(base_baseline, |entry| entry.0);
        let (base_top, base_bottom) = bounds(
            &line.fragments[self.base.clone()],
            base_baseline,
            context.style(self.container),
        );
        let (top, bottom) = bounds(
            &line.fragments[self.annotation.clone()],
            annotation_baseline,
            context.style(self.annotation_box),
        );
        let sides = context.sides_of_entered_inline_box(self.annotation_box);
        let before = sides.margin_top + sides.border_box_top(false);
        let after = sides.margin_bottom + sides.border_box_bottom(false);
        let annotation_style = context.style(self.annotation_box);
        // https://drafts.csswg.org/css-ruby-1/#rubypos
        // AD-HOC: Use over for the initial position until alternating sides can be resolved for multiple levels.
        let container = if annotation_style.display().internal == display_internal::RUBY_TEXT_CONTAINER {
            self.annotation_box
        } else {
            context.parent_node(self.annotation_box)
        };
        let position = context.style(container).ruby_position();
        let shift = if position == ruby_position::UNDER {
            base_bottom - top + before
        } else {
            base_top - bottom - after
        };
        align(
            &mut line.fragments[self.base.clone()],
            base_shift,
            self.width - self.base_width,
            context.style(self.base_box),
        );
        align(
            &mut line.fragments[self.annotation.clone()],
            annotation_shift,
            self.width - self.annotation_width,
            annotation_style,
        );
        for fragment in &mut line.fragments[self.annotation.clone()] {
            fragment.block_offset += shift;
            fragment.accumulated_vertical_shift += shift;
        }
        if self.annotation_box != self.container
            && let Some(entry) = baselines.boxes.get_mut(&self.annotation_box)
        {
            entry.1 = shift;
        }
        Some((top + shift - before, bottom + shift + after))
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
