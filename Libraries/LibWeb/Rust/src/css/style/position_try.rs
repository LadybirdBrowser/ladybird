/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The position options of an absolutely positioned box: the styles that the entries of its `position-try-fallbacks`
//! make of its base styles, which layout tries when the box overflows its inset-modified containing block.
//! https://drafts.csswg.org/css-anchor-position-1/#fallback

use super::HashMap;
use super::RetainedState;
use super::layout_style::LayoutStyle;
use super::pipeline::rule_store::CascadeLayerID;
use super::style_computer::DEFAULT_USER_FONT_SIZE;
use super::tree::{StyleNodeID, TreeScopeID};
use crate::css::animated_overlay::{AnimatedOverlay, overlay_wins};
use crate::css::computed_value_types::{AnchorValues, ComputedPositionTryFallback, FontValues};
use crate::css::computed_values::GroupValuesWriter;
use crate::css::css_enums::{anchor_size, keyword, position_area, try_tactic, writing_mode};
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::property_metadata::property_id;
use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID};
use crate::css::style_value::{AnchorPayload, AnchorSizePayload, CalculatedPayload, StyleValueBox};
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use crate::css::table_group_builder::group_index;
use std::sync::Arc;

/// One style scope's `@position-try` rules: the rules of each name, the last one of each cascade origin and layer.
pub(crate) type PositionTryRow = HashMap<Box<[u16]>, Vec<PositionTryRule>>;

/// One `@position-try` rule as a scope resolved it.
#[derive(Clone)]
pub(crate) struct PositionTryRule {
    declarations: SharedDeclarationBlock,
    may_use_random: bool,
    /// The precedence of the rule's cascade origin: user agent, user, then author.
    origin: u8,
    layer: CascadeLayerID,
    id: PositionTryRuleID,
}

/// The precedence of the author cascade origin.
const AUTHOR_ORIGIN: u8 = 2;

impl PositionTryRule {
    pub(crate) fn new(declarations: SharedDeclarationBlock, origin: u8, layer: CascadeLayerID) -> Self {
        let may_use_random = declarations.properties().iter().any(|declaration| {
            let value = &**declaration.value;
            matches!(
                value,
                StyleValueData::Unresolved { .. } | StyleValueData::PendingSubstitution { .. }
            ) || crate::css::style_compute::collect_external_value_dependencies(value).has_unfixed_random_sharing
        });
        Self {
            declarations,
            may_use_random,
            origin,
            layer,
            id: PositionTryRuleID::NONE,
        }
    }

    pub(crate) fn declarations(&self) -> &SharedDeclarationBlock {
        &self.declarations
    }
}

/// What names one `@position-try` rule's declarations for as long as they stay, and never any declarations after
/// them, as a box's last successful position option remembers it across layouts holding nothing of the rule.
/// `NONE` stands for no rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PositionTryRuleID(u64);

impl PositionTryRuleID {
    pub(crate) const NONE: Self = Self(0);
}

/// The `@position-try` rules every style scope of the document defines, as each scope's rule cache resolved them.
#[derive(Clone, Default)]
pub(crate) struct PositionTryRules {
    scopes: crate::cow_map::CowMap<TreeScopeID, PositionTryRow>,
    last_id: u64,
}

impl PositionTryRules {
    /// Replaces one scope's row and returns the previous row. An empty row gives the scope's row up.
    pub(crate) fn set(&mut self, tree_scope: TreeScopeID, mut row: PositionTryRow) -> Option<PositionTryRow> {
        if row.is_empty() {
            return self.scopes.remove(&tree_scope);
        }
        let previous = self.scopes.get(&tree_scope);
        for (name, rules) in &mut row {
            let held_rules = previous.and_then(|previous| previous.get(name));
            for rule in rules {
                // NB: The row held these declarations, which no others can have taken the address of.
                let held = held_rules.and_then(|held_rules| {
                    held_rules
                        .iter()
                        .find(|held| held.declarations.as_ptr() == rule.declarations.as_ptr())
                });
                rule.id = match held {
                    Some(held) => held.id,
                    None => {
                        self.last_id += 1;
                        PositionTryRuleID(self.last_id)
                    }
                };
            }
        }
        self.scopes.insert(tree_scope, row)
    }

    /// The `@position-try` rule of this name that the tree scope `scope` defines, where `layer_index` ranks the scope's
    /// cascade layers.
    /// https://drafts.csswg.org/css-cascade-5/#cascade-layers
    /// At-rules (such as @keyframes, @font-face, @page, etc.) that are defined inside cascade layers also use the layer
    /// order when resolving collisions or cascading.
    fn in_scope(
        &self,
        scope: TreeScopeID,
        name: &[u16],
        layer_index: impl Fn(CascadeLayerID) -> u32,
    ) -> Option<&PositionTryRule> {
        // NB: The rules are in sheet order, and max_by_key() answers the last of equally ranked ones. Only the author
        //     origin's layers are ranked, so the rules of another origin stay in sheet order.
        self.scopes.get(&scope)?.get(name)?.iter().max_by_key(|rule| {
            let layer_rank = if rule.origin == AUTHOR_ORIGIN {
                layer_index(rule.layer)
            } else {
                0
            };
            (rule.origin, layer_rank)
        })
    }
}

/// https://drafts.csswg.org/css-anchor-position-1/#accepted-position-try-properties
/// The physical longhands of the accepted @position-try properties.
const ACCEPTED_POSITION_TRY_LONGHANDS: [u16; 18] = [
    property_id::TOP,
    property_id::RIGHT,
    property_id::BOTTOM,
    property_id::LEFT,
    property_id::MARGIN_TOP,
    property_id::MARGIN_RIGHT,
    property_id::MARGIN_BOTTOM,
    property_id::MARGIN_LEFT,
    property_id::WIDTH,
    property_id::HEIGHT,
    property_id::MIN_WIDTH,
    property_id::MIN_HEIGHT,
    property_id::MAX_WIDTH,
    property_id::MAX_HEIGHT,
    property_id::ALIGN_SELF,
    property_id::JUSTIFY_SELF,
    property_id::POSITION_ANCHOR,
    property_id::POSITION_AREA,
];

/// The style groups that hold the accepted @position-try properties.
const POSITION_OPTION_GROUPS: [usize; 4] = [
    group_index::SURROUND,
    group_index::SIZING,
    group_index::ALIGNMENT,
    group_index::ANCHOR,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    const ALL: [Self; 4] = [Self::Top, Self::Right, Self::Bottom, Self::Left];

    fn index(self) -> usize {
        self as usize
    }

    fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Right => Self::Left,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
        }
    }

    fn is_horizontal(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    fn inset_property(self) -> u16 {
        match self {
            Self::Top => property_id::TOP,
            Self::Right => property_id::RIGHT,
            Self::Bottom => property_id::BOTTOM,
            Self::Left => property_id::LEFT,
        }
    }

    fn margin_property(self) -> u16 {
        match self {
            Self::Top => property_id::MARGIN_TOP,
            Self::Right => property_id::MARGIN_RIGHT,
            Self::Bottom => property_id::MARGIN_BOTTOM,
            Self::Left => property_id::MARGIN_LEFT,
        }
    }

    fn keyword(self) -> u16 {
        match self {
            Self::Top => keyword::TOP,
            Self::Right => keyword::RIGHT,
            Self::Bottom => keyword::BOTTOM,
            Self::Left => keyword::LEFT,
        }
    }

    fn from_keyword(code: u16) -> Option<Self> {
        match code {
            keyword::TOP => Some(Self::Top),
            keyword::RIGHT => Some(Self::Right),
            keyword::BOTTOM => Some(Self::Bottom),
            keyword::LEFT => Some(Self::Left),
            _ => None,
        }
    }
}

/// The physical start sides of a writing mode.
#[derive(Clone, Copy)]
struct WritingModeSides {
    writing_mode: u8,
    direction: u8,
}

impl WritingModeSides {
    /// The start side of the horizontal or vertical axis.
    fn start_of_axis(self, horizontal: bool) -> Side {
        let left_or_top = crate::layout::geometry::start_is_left_or_top(self.writing_mode, self.direction, horizontal);
        match (horizontal, left_or_top) {
            (true, true) => Side::Left,
            (true, false) => Side::Right,
            (false, true) => Side::Top,
            (false, false) => Side::Bottom,
        }
    }

    fn inline_axis_is_horizontal(self) -> bool {
        self.writing_mode == writing_mode::HORIZONTAL_TB
    }

    fn inline_start(self) -> Side {
        self.start_of_axis(self.inline_axis_is_horizontal())
    }

    fn block_start(self) -> Side {
        self.start_of_axis(!self.inline_axis_is_horizontal())
    }
}

/// https://drafts.csswg.org/css-anchor-position-1/#typedef-position-try-fallbacks-try-tactic
/// The try tactics of a position option, composed in order: for each physical side, the side its values move to.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SideMapping([Side; 4]);

impl SideMapping {
    const IDENTITY: Self = Self(Side::ALL);

    fn of_tactics(tactics: &[u8], containing_block: WritingModeSides) -> Self {
        let mut mapping = Self::IDENTITY;
        for &tactic in tactics {
            let (block_start, inline_start) = (containing_block.block_start(), containing_block.inline_start());
            mapping = match tactic {
                // swaps the values in the block axis
                try_tactic::FLIP_BLOCK => mapping.then_swapping(block_start, block_start.opposite()),
                // swaps the values in the inline axis
                try_tactic::FLIP_INLINE => mapping.then_swapping(inline_start, inline_start.opposite()),
                // swaps the values in the horizontal axis
                try_tactic::FLIP_X => mapping.then_swapping(Side::Left, Side::Right),
                // swaps the values in the vertical axis
                try_tactic::FLIP_Y => mapping.then_swapping(Side::Top, Side::Bottom),
                // swaps the values of the start properties with each other, and the end properties with each other
                try_tactic::FLIP_START => mapping
                    .then_swapping(block_start, inline_start)
                    .then_swapping(block_start.opposite(), inline_start.opposite()),
                _ => mapping,
            };
        }
        mapping
    }

    fn then_swapping(self, first: Side, second: Side) -> Self {
        Self(self.0.map(|side| {
            if side == first {
                second
            } else if side == second {
                first
            } else {
                side
            }
        }))
    }

    fn get(self, side: Side) -> Side {
        self.0[side.index()]
    }

    /// Whether the values of each axis move to the other axis.
    fn transposes(self) -> bool {
        self.get(Side::Top).is_horizontal()
    }
}

/// What executing a position option's try tactics on a box needs to know.
#[derive(Clone, Copy)]
struct TacticContext {
    mapping: SideMapping,
    containing_block: WritingModeSides,
    own: WritingModeSides,
}

impl TacticContext {
    /// https://drafts.csswg.org/css-anchor-position-1/#valdef-anchor-percentage
    /// Whether a position along the axis of `side`, measured from the start side of that axis, is measured from the
    /// end side of the axis its values move to.
    fn reverses_axis_of(self, side: Side) -> bool {
        let start = self.containing_block.start_of_axis(side.is_horizontal());
        let moved_start = self.mapping.get(start);
        moved_start != self.containing_block.start_of_axis(moved_start.is_horizontal())
    }

    /// The anchor() side `side`, in an inset property on the physical side `inset_side`, changed to maintain the same
    /// relative relationship to the side its value moves to.
    fn anchor_side(self, side: &StyleValueData, inset_side: Side) -> Option<StyleValueData> {
        let horizontal = inset_side.is_horizontal();
        let physical = match side {
            StyleValueData::Keyword { keyword: code } => match *code {
                keyword::START => self.containing_block.start_of_axis(horizontal),
                keyword::END => self.containing_block.start_of_axis(horizontal).opposite(),
                keyword::SELF_START => self.own.start_of_axis(horizontal),
                keyword::SELF_END => self.own.start_of_axis(horizontal).opposite(),
                code => Side::from_keyword(code)?,
            },
            // If a <percentage> is used, and directions are opposing, change it to 100% minus the original
            // percentage.
            StyleValueData::Percentage { value } => {
                return self
                    .reverses_axis_of(inset_side)
                    .then(|| StyleValueData::Percentage { value: 100.0 - value });
            }
            StyleValueData::Calculated { .. } => {
                let value = crate::css::calc::resolve_calculated_percentage_without_context(side)?;
                return Some(StyleValueData::Percentage {
                    value: if self.reverses_axis_of(inset_side) {
                        100.0 - value
                    } else {
                        value
                    },
                });
            }
            _ => return None,
        };
        Some(StyleValueData::Keyword {
            keyword: self.mapping.get(physical).keyword(),
        })
    }

    /// `value`, moving from a property of the physical side `side` (or of its axis), with the anchor() and
    /// anchor-size() functions in it changed to maintain the same relative relationship to the new direction.
    fn moved_value(self, value: &RetainedStyleValueData, side: Side) -> RetainedStyleValueData {
        match value.optional_data().and_then(|data| self.moved_function(data, side)) {
            Some(moved) => RetainedStyleValueData::from_arc(StyleValueArc::new(moved)),
            None => value.clone_retained(),
        }
    }

    fn moved_function(self, data: &StyleValueData, side: Side) -> Option<StyleValueData> {
        match data {
            StyleValueData::Anchor(anchor_payload) => {
                let AnchorPayload {
                    has_anchor_name,
                    anchor_name,
                    anchor_side,
                    fallback_value,
                } = &**anchor_payload;
                Some(StyleValueData::Anchor(StyleValueBox::new(AnchorPayload {
                    has_anchor_name: *has_anchor_name,
                    anchor_name: anchor_name.clone(),
                    anchor_side: match anchor_side
                        .optional_data()
                        .and_then(|data| self.anchor_side(data, side))
                    {
                        Some(moved) => RetainedStyleValueData::from_arc(StyleValueArc::new(moved)),
                        None => anchor_side.clone_retained(),
                    },
                    fallback_value: self.moved_value(fallback_value, side),
                })))
            }
            StyleValueData::AnchorSize(anchor_size_payload) => {
                let AnchorSizePayload {
                    has_anchor_name,
                    anchor_name,
                    has_anchor_size,
                    anchor_size: size,
                    fallback_value,
                } = &**anchor_size_payload;
                let moved_size = match *size {
                    size if !*has_anchor_size || !self.mapping.transposes() => size,
                    anchor_size::WIDTH => anchor_size::HEIGHT,
                    anchor_size::HEIGHT => anchor_size::WIDTH,
                    anchor_size::BLOCK => anchor_size::INLINE,
                    anchor_size::INLINE => anchor_size::BLOCK,
                    anchor_size::SELF_BLOCK => anchor_size::SELF_INLINE,
                    anchor_size::SELF_INLINE => anchor_size::SELF_BLOCK,
                    size => size,
                };
                let moved_fallback = self.moved_value(fallback_value, side);
                if moved_size == *size && moved_fallback.pointer() == fallback_value.pointer() {
                    return None;
                }
                Some(StyleValueData::AnchorSize(StyleValueBox::new(AnchorSizePayload {
                    has_anchor_name: *has_anchor_name,
                    anchor_name: anchor_name.clone(),
                    has_anchor_size: *has_anchor_size,
                    anchor_size: moved_size,
                    fallback_value: moved_fallback,
                })))
            }
            StyleValueData::Calculated(calculated_payload) => {
                let CalculatedPayload {
                    resolve_as_is_number,
                    resolve_as_base,
                    has_percentages_resolve_as,
                    percentages_resolve_as,
                    resolve_numbers_as_integers,
                    rust_calculation,
                    resolved_type,
                    accepted_ranges,
                } = &**calculated_payload;
                let root = crate::css::calc::map_calc_size_leaves(&rust_calculation.node_arc(), &|leaf| match leaf {
                    crate::css::calc::CalcNode::NonMathFunction { value, numeric_type } => {
                        let moved = self.moved_function(value.optional_data()?, side)?;
                        Some(Arc::new(crate::css::calc::CalcNode::NonMathFunction {
                            value: RetainedStyleValueData::from_arc(StyleValueArc::new(moved)),
                            numeric_type: *numeric_type,
                        }))
                    }
                    _ => None,
                })?;
                if Arc::ptr_eq(&root, &rust_calculation.node_arc()) {
                    return None;
                }
                Some(StyleValueData::Calculated(StyleValueBox::new(CalculatedPayload {
                    resolve_as_is_number: *resolve_as_is_number,
                    resolve_as_base: *resolve_as_base,
                    has_percentages_resolve_as: *has_percentages_resolve_as,
                    percentages_resolve_as: *percentages_resolve_as,
                    resolve_numbers_as_integers: *resolve_numbers_as_integers,
                    rust_calculation: crate::css::calc::CalcNodeHandle::from_arc(root),
                    resolved_type: *resolved_type,
                    accepted_ranges: accepted_ranges.clone(),
                })))
            }
            _ => None,
        }
    }

    /// A self-alignment value of the axis whose start side is `start`, moved to the axis that side moves to, where it
    /// starts at `destination_start`: its <self-position> keywords changed to maintain the same relative relationship
    /// to the new direction.
    fn moved_self_alignment(
        self,
        value: &RetainedStyleValueData,
        start: Side,
        destination_start: Side,
    ) -> RetainedStyleValueData {
        let moved_start = self.mapping.get(start);
        let reversed = moved_start != destination_start;
        let destination_is_horizontal = destination_start.is_horizontal();
        let destination_is_inline = destination_is_horizontal == self.containing_block.inline_axis_is_horizontal();
        let moved_keyword = |code: u16| -> u16 {
            match code {
                keyword::START
                | keyword::END
                | keyword::SELF_START
                | keyword::SELF_END
                | keyword::FLEX_START
                | keyword::FLEX_END
                    if reversed =>
                {
                    match code {
                        keyword::START => keyword::END,
                        keyword::END => keyword::START,
                        keyword::SELF_START => keyword::SELF_END,
                        keyword::SELF_END => keyword::SELF_START,
                        keyword::FLEX_START => keyword::FLEX_END,
                        _ => keyword::FLEX_START,
                    }
                }
                // https://drafts.csswg.org/css-align-3/#valdef-justify-self-left
                // The alignment subject is flush with the alignment container's line-left or physical left edge,
                // whichever is in the appropriate axis.
                keyword::LEFT | keyword::RIGHT => {
                    let line_left = WritingModeSides {
                        writing_mode: self.containing_block.writing_mode,
                        direction: crate::css::css_enums::direction::LTR,
                    }
                    .inline_start();
                    let side = if code == keyword::LEFT {
                        line_left
                    } else {
                        line_left.opposite()
                    };
                    let moved = self.mapping.get(side);
                    if destination_is_inline && moved == line_left {
                        keyword::LEFT
                    } else if destination_is_inline && moved == line_left.opposite() {
                        keyword::RIGHT
                    } else if moved == destination_start {
                        keyword::START
                    } else {
                        keyword::END
                    }
                }
                code => code,
            }
        };
        let moved = match value.optional_data() {
            Some(StyleValueData::Keyword { keyword: code }) => {
                let moved = moved_keyword(*code);
                (moved != *code).then_some(StyleValueData::Keyword { keyword: moved })
            }
            Some(StyleValueData::ValueList {
                values,
                separator,
                collapsible,
            }) => {
                let mut changed = false;
                let items = values
                    .as_slice()
                    .iter()
                    .map(|item| match item.optional_data() {
                        Some(StyleValueData::Keyword { keyword: code }) if moved_keyword(*code) != *code => {
                            changed = true;
                            RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword {
                                keyword: moved_keyword(*code),
                            }))
                        }
                        _ => item.clone_retained(),
                    })
                    .collect();
                changed.then(|| StyleValueData::ValueList {
                    values: crate::css::style_value::RetainedStyleValueDataList::from_retained_values(items),
                    separator: *separator,
                    collapsible: *collapsible,
                })
            }
            _ => None,
        };
        match moved {
            Some(moved) => RetainedStyleValueData::from_arc(StyleValueArc::new(moved)),
            None => value.clone_retained(),
        }
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#execute-a-try-tactic
    /// Swap the values of `table` between the associated properties corresponding to the directions, and modify the
    /// values of the properties as they swap to match the new directions.
    fn execute(self, base: &GroupValuesWriter<'_>, table: &mut GroupValuesWriter<'_>) {
        let value = |property: u16| base.get(property).map(RetainedStyleValueData::clone_retained);
        for side in Side::ALL {
            let destination = self.mapping.get(side);
            if let Some(inset) = value(side.inset_property()) {
                table.set(destination.inset_property(), self.moved_value(&inset, side));
            }
            if let Some(margin) = value(side.margin_property()) {
                table.set(destination.margin_property(), self.moved_value(&margin, side));
            }
        }
        let size_pairs = [
            (property_id::WIDTH, property_id::HEIGHT),
            (property_id::MIN_WIDTH, property_id::MIN_HEIGHT),
            (property_id::MAX_WIDTH, property_id::MAX_HEIGHT),
        ];
        for (horizontal, vertical) in size_pairs {
            let (horizontal_destination, vertical_destination) = if self.mapping.transposes() {
                (vertical, horizontal)
            } else {
                (horizontal, vertical)
            };
            if let Some(size) = value(horizontal) {
                table.set(horizontal_destination, self.moved_value(&size, Side::Left));
            }
            if let Some(size) = value(vertical) {
                table.set(vertical_destination, self.moved_value(&size, Side::Top));
            }
        }
        // NB: justify-self aligns in the inline axis of the containing block, and align-self in its block axis.
        let inline_start = self.containing_block.inline_start();
        let block_start = self.containing_block.block_start();
        let (justify_destination, align_destination) = if self.mapping.transposes() {
            (property_id::ALIGN_SELF, property_id::JUSTIFY_SELF)
        } else {
            (property_id::JUSTIFY_SELF, property_id::ALIGN_SELF)
        };
        let destination_start = |property: u16| {
            if property == property_id::JUSTIFY_SELF {
                inline_start
            } else {
                block_start
            }
        };
        if let Some(justify_self) = value(property_id::JUSTIFY_SELF) {
            let moved = self.moved_self_alignment(&justify_self, inline_start, destination_start(justify_destination));
            table.set(justify_destination, moved);
        }
        if let Some(align_self) = value(property_id::ALIGN_SELF) {
            let moved = self.moved_self_alignment(&align_self, block_start, destination_start(align_destination));
            table.set(align_destination, moved);
        }
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#execute-a-try-tactic
    /// For position-area, change the value so that the selected rows/columns of the position-area grid maintain the
    /// same relative relationship to the new direction that they had to the old.
    fn moved_position_area(self, codes: &[u8]) -> Option<Vec<u8>> {
        let tracks = crate::layout::abspos_engine::resolve_position_area_tracks(
            codes,
            crate::layout::abspos_engine::PositionAreaWritingMode {
                writing_mode: self.containing_block.writing_mode,
                direction: self.containing_block.direction,
            },
            crate::layout::abspos_engine::PositionAreaWritingMode {
                writing_mode: self.own.writing_mode,
                direction: self.own.direction,
            },
        )?;
        // NB: A range counts tracks from the left or top side of its axis.
        let moved = |range: crate::layout::abspos_engine::PositionAreaTrackRange, low_side: Side| {
            let destination = self.mapping.get(low_side);
            let range = if matches!(destination, Side::Right | Side::Bottom) {
                range.reversed()
            } else {
                range
            };
            (destination.is_horizontal(), range)
        };
        let mut horizontal = tracks.horizontal;
        let mut vertical = tracks.vertical;
        for (is_horizontal, range) in [moved(tracks.horizontal, Side::Left), moved(tracks.vertical, Side::Top)] {
            if is_horizontal {
                horizontal = range;
            } else {
                vertical = range;
            }
        }
        let code = |range: crate::layout::abspos_engine::PositionAreaTrackRange, horizontal: bool| match (
            range.first,
            range.last,
            horizontal,
        ) {
            (0, 0, true) => position_area::LEFT,
            (2, 2, true) => position_area::RIGHT,
            (0, 1, true) => position_area::SPAN_LEFT,
            (1, 2, true) => position_area::SPAN_RIGHT,
            (0, 0, false) => position_area::TOP,
            (2, 2, false) => position_area::BOTTOM,
            (0, 1, false) => position_area::SPAN_TOP,
            (1, 2, false) => position_area::SPAN_BOTTOM,
            (1, 1, _) => position_area::CENTER,
            _ => position_area::SPAN_ALL,
        };
        let horizontal_code = code(horizontal, true);
        let vertical_code = code(vertical, false);
        let is_ambiguous = |code: u8| matches!(code, position_area::CENTER | position_area::SPAN_ALL);
        // NB: Where both keywords are ambiguous about their axis, the first refers to the block axis of the
        //     containing block.
        Some(
            if is_ambiguous(horizontal_code)
                && is_ambiguous(vertical_code)
                && self.containing_block.inline_axis_is_horizontal()
            {
                vec![vertical_code, horizontal_code]
            } else {
                vec![horizontal_code, vertical_code]
            },
        )
    }
}

/// The style of a box with one of its position options applied.
pub(crate) enum PositionOptionStyle {
    /// The option changes none of the box's computed values.
    SameAsBase,
    /// The option's style, boxed so that the payloads it hands to style reads stay where they are.
    Applied(Box<LayoutStyle>),
}

impl RetainedState {
    /// https://drafts.csswg.org/css-anchor-position-1/#position-options-list
    /// The first `limit` entries of the `position-try-fallbacks` of the box of `node`, whose record is `record`, that
    /// add a position option to its position options list: the index of each, and the identity of the `@position-try`
    /// rule it names, or none for an entry that names none.
    pub(crate) fn position_option_entries(
        &self,
        node: StyleNodeID,
        record: u64,
        limit: usize,
    ) -> Vec<(usize, PositionTryRuleID)> {
        let Some(host_record) = self.computed_group_sets.host_record(record) else {
            return Vec::new();
        };
        let declaration_scope = host_record.rare().declaration_scopes.position_try_fallbacks();
        let view = super::computed::StyleRecordView::of_host_record(host_record);
        // SAFETY: A live record's payloads are live payloads of their groups.
        let anchor = unsafe { view.payloads[group_index::ANCHOR].cast::<AnchorValues>().deref() };
        anchor
            .position_try_fallbacks
            .as_slice()
            .iter()
            .enumerate()
            .filter_map(|(index, fallback)| {
                let name = fallback.name.to_utf16();
                if name.is_empty() {
                    return Some((index, PositionTryRuleID::NONE));
                }
                // <dashed-ident>: If there is a @position-try rule with the given name, its associated position
                // option is added to the position options list. Otherwise, this value has no effect.
                let rule = self.resolve_position_try_rule(node, declaration_scope, &name)?;
                Some((index, rule.id))
            })
            .take(limit)
            .collect()
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#apply-a-position-option
    /// The style of the box of `node`, whose record is `record`, with the position option that the entry `index` of
    /// its `position-try-fallbacks` makes applied. Logical directions are resolved against the writing mode of the
    /// containing block, `containing_block_writing_mode` and `containing_block_direction`. Answers none where the
    /// entry adds no position option to the box's position options list. The style is made without a record of its
    /// own, so a layout pass can try the option while it only reads the engine.
    pub(crate) fn position_option_style(
        &self,
        node: StyleNodeID,
        record: u64,
        index: usize,
        containing_block_writing_mode: u8,
        containing_block_direction: u8,
    ) -> Option<PositionOptionStyle> {
        let mut style = LayoutStyle::from_record(self, record);
        let position_area = self.with_position_option_values(
            node,
            record,
            index,
            containing_block_writing_mode,
            containing_block_direction,
            |writer, context, fallback| {
                let (values, ..) = writer.finish(&[]);
                style.replace_groups_from_values(&values, &POSITION_OPTION_GROUPS, &self.process_style.default_groups);
                // <position-area>: Automatically creates a position option composed solely of a position-area property
                // with the given value.
                if fallback.has_position_area {
                    return Some(fallback.position_area.as_slice().to_vec());
                }
                if context.mapping == SideMapping::IDENTITY {
                    return None;
                }
                let codes = style.position_area();
                (!codes.is_empty())
                    .then(|| context.moved_position_area(&codes))
                    .flatten()
            },
        )?;
        if let Some(codes) = position_area {
            style.set_position_area(codes);
        }
        if style.is_unchanged() {
            return Some(PositionOptionStyle::SameAsBase);
        }
        Some(PositionOptionStyle::Applied(Box::new(style)))
    }

    /// The computed value of `property` of the box of `node` in the style that
    /// [`position_option_style`](Self::position_option_style) makes.
    pub(crate) fn position_option_value(
        &self,
        node: StyleNodeID,
        record: u64,
        index: usize,
        containing_block_writing_mode: u8,
        containing_block_direction: u8,
        property: u16,
    ) -> Option<RetainedStyleValueData> {
        self.with_position_option_values(
            node,
            record,
            index,
            containing_block_writing_mode,
            containing_block_direction,
            |writer, _, _| writer.value(property).clone(),
        )
    }

    /// Calls `read` with the values of the box of `node`, whose record is `record`, with the position option that the
    /// entry `index` of its `position-try-fallbacks` makes applied, but for its position-area.
    fn with_position_option_values<R>(
        &self,
        node: StyleNodeID,
        record: u64,
        index: usize,
        containing_block_writing_mode: u8,
        containing_block_direction: u8,
        read: impl FnOnce(GroupValuesWriter<'_>, &TacticContext, &ComputedPositionTryFallback) -> R,
    ) -> Option<R> {
        let host_record = self.computed_group_sets.host_record(record)?;
        let declaration_scope = host_record.rare().declaration_scopes.position_try_fallbacks();
        let view = super::computed::StyleRecordView::of_host_record(host_record);
        let base = view.longhands();
        // SAFETY: A live record's payloads are live payloads of their groups.
        let anchor = unsafe { view.payloads[group_index::ANCHOR].cast::<AnchorValues>().deref() };
        let inherited_bits = view.payloads.inherited_bits();
        let fallback = anchor.position_try_fallbacks.as_slice().get(index)?;
        let own = WritingModeSides {
            writing_mode: inherited_bits.writing_mode(),
            direction: inherited_bits.direction(),
        };
        let context = TacticContext {
            mapping: SideMapping::of_tactics(
                &fallback.tactics[..fallback.tactic_count],
                WritingModeSides {
                    writing_mode: containing_block_writing_mode,
                    direction: containing_block_direction,
                },
            ),
            containing_block: WritingModeSides {
                writing_mode: containing_block_writing_mode,
                direction: containing_block_direction,
            },
            own,
        };

        let name = fallback.name.to_utf16();
        // <dashed-ident>: If there is a @position-try rule with the given name, its associated position option is
        // added to the position options list. Otherwise, this value has no effect.
        let declarations = if name.is_empty() {
            None
        } else {
            Some(
                self.resolve_position_try_rule(node, declaration_scope, &name)?
                    .declarations,
            )
        };
        // NB: The Animation Origin lies above the Position Fallback Origin.
        let animated_overlay = self
            .computed_group_sets
            .style_record_view(record)?
            .animated_overlay
            .cloned();
        // The option's values are the base styles' values with the option's declarations and
        // tactics written over them, written over the default groups.
        crate::css::computed_values::with_default_seed(&self.process_style.default_groups, |seed| {
            let mut writer = GroupValuesWriter::seeded_for_child(
                seed,
                seed,
                (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID)
                    .filter_map(|property| Some((property, base.handle(property)?.clone()))),
                crate::css::computed_longhand_table::LonghandTableFlags::empty(),
                0,
            );
            writer.set_effective_zoom(base.effective_zoom());
            writer.set_effective_color_scheme(base.effective_color_scheme());
            if let Some(declarations) = declarations {
                self.apply_position_try_declarations(node, record, own, &declarations, &mut writer)?;
            }
            if context.mapping != SideMapping::IDENTITY {
                let before = writer.clone();
                context.execute(&before, &mut writer);
            }
            for entry in animated_overlay.as_ref().map_or(&[][..], AnimatedOverlay::entries) {
                if overlay_wins(entry, base.is_important(entry.property)) {
                    writer.set(entry.property, entry.value.clone());
                }
            }
            Some(read(writer, &context, fallback))
        })
    }

    /// https://drafts.csswg.org/css-shadow-1/#tree-scoped-name
    /// The declarations of the `@position-try` rule of this name that the element of `node` refers to: the one of the
    /// closest tree scope around the style sheet of the declaration that names it, `declaration_scope`, or around the
    /// element where no style sheet declared it, that defines one.
    /// NB: A :host, ::slotted() or ::part() rule names the rules of the tree scope of its style sheet, which is not the
    ///     element's.
    fn resolve_position_try_rule(
        &self,
        node: StyleNodeID,
        declaration_scope: Option<TreeScopeID>,
        name: &[u16],
    ) -> Option<PositionTryRule> {
        let scope = declaration_scope.unwrap_or_else(|| self.projection.tree_scope(node));
        self.position_try_rule_in_scope_chain(scope, name).cloned()
    }

    fn position_try_rule_in_scope_chain(&self, mut scope: TreeScopeID, name: &[u16]) -> Option<&PositionTryRule> {
        loop {
            let layer_index = |layer| self.rules.layer_index(scope, layer);
            if let Some(rule) = self.position_try_rules.in_scope(scope, name, layer_index) {
                return Some(rule);
            }
            if scope == TreeScopeID::DOCUMENT {
                return None;
            }
            scope = self
                .scope_root(scope)
                .and_then(|root| self.projection.host_of(root))
                .map_or(TreeScopeID::DOCUMENT, |host| self.projection.tree_scope(host));
        }
    }

    fn position_try_value(
        &self,
        node: StyleNodeID,
        declaration: crate::css::declaration_block::DeclarationRef<'_>,
        random_requests: Option<&std::cell::RefCell<Vec<super::random_bases::RandomBaseRequest>>>,
    ) -> (u16, RetainedStyleValueData) {
        let mut property = declaration.property_id;
        let mut value = RetainedStyleValueData::from_arc(declaration.value.clone());
        while let Some(StyleValueData::PendingSubstitution {
            original_shorthand,
            original_shorthand_value,
        }) = value.optional_data()
        {
            property = *original_shorthand;
            value = original_shorthand_value.clone_retained();
        }
        if matches!(value.optional_data(), Some(StyleValueData::Unresolved { .. })) {
            // NB: Arbitrary substitution functions substitute against the custom properties of the element.
            let custom_property_store = |node: Option<StyleNodeID>| {
                node.and_then(|node| self.computed_group_sets.custom_property_environment_identity(node))
                    .and_then(|identity| self.custom_property_environments.store(identity))
                    .map_or(std::ptr::null(), |store| Arc::as_ptr(store).cast::<std::ffi::c_void>())
            };
            value = self.substitute_keyframe_value(
                node,
                None,
                custom_property_store(Some(node)),
                custom_property_store(self.projection.inheritance_parent(node)),
                property,
                &[],
                &value,
                &std::cell::RefCell::new(None),
                random_requests,
            );
        }
        (property, value)
    }

    pub(super) fn set_position_try_rules(&mut self, tree_scope: TreeScopeID, row: PositionTryRow) {
        let may_use_random = row.values().flatten().any(|rule| rule.may_use_random);
        let previous = self.position_try_rules.set(tree_scope, row);
        if !may_use_random {
            // NB: Removing a shadow tree's rule can reveal a rule of the same name in an outer
            //     scope. Look up the old names after replacement, even if the new row is empty.
            let Some(previous) = previous else {
                return;
            };
            let exposed_random_rule = tree_scope != TreeScopeID::DOCUMENT
                && previous.keys().any(|name| {
                    self.position_try_rule_in_scope_chain(tree_scope, name)
                        .is_some_and(|rule| rule.may_use_random)
                });
            if !exposed_random_rule {
                return;
            }
        }

        // NB: Editing an @position-try descriptor can introduce a new random key without
        //     changing the style record of the element or pseudo-element that uses it.
        let pseudos = self
            .computed_group_sets
            .pseudo_style_records()
            .filter_map(|(node, id)| {
                self.computed_group_sets
                    .host_record(id.raw())
                    .map(|record| (node, record))
            });
        let targets = self
            .held_style_records
            .iter()
            .chain(pseudos)
            .filter_map(|(node, record)| {
                let values = crate::css::computed_value_views::ComputedValuesView::of(&record.payloads);
                (values.anchor().position_try_fallbacks.length != 0).then(|| (node, record.clone()))
            })
            .collect::<Vec<_>>();
        for (node, record) in targets {
            self.prepare_position_try_random_bases(node, &record);
        }
    }

    // https://drafts.csswg.org/css-values-5/#random-caching
    // NB: Layout only reads the style engine. Draw keys used exclusively by a named
    //     @position-try rule when installing its element's style, before trying the rule.
    pub(super) fn prepare_position_try_random_bases(&mut self, node: StyleNodeID, record: &super::pipeline::Record) {
        if self.position_try_rules.scopes.is_empty() {
            return;
        }
        let values = crate::css::computed_value_views::ComputedValuesView::of(&record.payloads);
        let mut requests = std::cell::RefCell::new(Vec::new());
        for fallback in values.anchor().position_try_fallbacks.as_slice() {
            let name = fallback.name.to_utf16();
            if name.is_empty() {
                continue;
            }
            let scope = record.rare().declaration_scopes.position_try_fallbacks();
            let Some(rule) = self.resolve_position_try_rule(node, scope, &name) else {
                continue;
            };
            if !rule.may_use_random {
                continue;
            }
            for declaration in rule.declarations.properties() {
                // NB: random-item() can select another random-item() or a value containing random().
                //     Each retry caches at least one new key. Only collect the random() keys of the
                //     chosen value once substitution no longer uses a placeholder.
                let value = loop {
                    let (_, value) = self.position_try_value(node, declaration, Some(&requests));
                    if requests.get_mut().is_empty() {
                        break value;
                    }
                    for request in requests.get_mut().drain(..) {
                        self.draw_random_base_value(request);
                    }
                };
                let mut sharings = Vec::new();
                crate::css::style_compute::collect_unfixed_random_sharings_in_value(value.data(), &mut sharings);
                for sharing in sharings {
                    // SAFETY: The resolved value retains each sharing through this loop.
                    let (name, element_shared) = crate::css::style_compute::random_caching_key(unsafe { &*sharing });
                    self.ensure_random_base_value(Some(node), name, element_shared);
                }
            }
        }
    }

    /// https://drafts.csswg.org/css-anchor-position-1/#fallback-rule
    /// All of the properties in a @position-try are applied to the box as part of the Position Fallback Origin, a new
    /// cascade origin that lies between the Author Origin and the Animation Origin.
    /// Computes the accepted properties `declarations` declares for the box of `node`, whose record is `record`, and
    /// stores them in `table`, unless an important declaration of the base styles wins over them.
    fn apply_position_try_declarations(
        &self,
        node: StyleNodeID,
        record: u64,
        own: WritingModeSides,
        declarations: &SharedDeclarationBlock,
        table: &mut GroupValuesWriter<'_>,
    ) -> Option<()> {
        use crate::css::property_metadata::{FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID};
        use crate::css::style_compute::{
            FfiEffectiveColorSchemeInput, FfiInputLineHeightMetrics, FfiLengthResolutionContext,
            FfiStyleComputationEnvironment, LONGHAND_DRIVE_PHASE_REMAINING, drive_property_computation,
            empty_longhand_driver_results, expand_shorthands_with, is_required_driver_input,
            map_logical_alias_to_physical, parent_snapshot_of_view,
        };

        let mut declared: Vec<(u16, RetainedStyleValueData)> = Vec::new();
        for declaration in declarations.properties() {
            // https://drafts.csswg.org/css-values-5/#pending-substitution-value
            // NB: The longhand of a shorthand written with an arbitrary substitution function takes its part of the
            //     written shorthand's value once that substitutes. A nested shorthand's longhands pend the nested
            //     shorthand's pending value in turn.
            let pending_longhand = matches!(&**declaration.value, StyleValueData::PendingSubstitution { .. })
                .then_some(declaration.property_id);
            let (property, value) = self.position_try_value(node, declaration, None);
            expand_shorthands_with(property, &value, false, &mut |longhand, data, _| {
                if pending_longhand.is_some_and(|pending_longhand| pending_longhand != longhand) {
                    return;
                }
                let longhand = map_logical_alias_to_physical(longhand, own.writing_mode, own.direction);
                if !ACCEPTED_POSITION_TRY_LONGHANDS.contains(&longhand) {
                    return;
                }
                let data = match data.optional_data() {
                    None => return,
                    // https://drafts.csswg.org/css-variables-2/#invalid-at-computed-value-time
                    // NB: A value that did not substitute is invalid at computed-value time, and computes as if
                    //     unset.
                    Some(
                        StyleValueData::Unresolved { .. }
                        | StyleValueData::PendingSubstitution { .. }
                        | StyleValueData::GuaranteedInvalid,
                    ) => RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword {
                        keyword: keyword::UNSET,
                    })),
                    // As with the Animation Origin, revert-layer has no special behavior and acts as specified,
                    // reverting to the base styles.
                    // NB: revert-rule behaves like revert-layer where revert-layer has no special behavior. An earlier
                    //     declaration of the same longhand in the rule is rolled back with it, keeping the base value.
                    Some(StyleValueData::Keyword {
                        keyword: keyword::REVERT_LAYER | keyword::REVERT_RULE,
                    }) => {
                        declared.retain(|(property, _)| *property != longhand);
                        return;
                    }
                    // Similar to the Animation Origin, use of the revert value acts as if the property was part of
                    // the Author Origin, so that it instead reverts back to the User Origin.
                    // NB: No user style sheet sets an accepted @position-try property, so this is unset.
                    Some(StyleValueData::Keyword {
                        keyword: keyword::REVERT,
                    }) => RetainedStyleValueData::from_arc(StyleValueArc::new(StyleValueData::Keyword {
                        keyword: keyword::UNSET,
                    })),
                    Some(_) => data.clone_retained(),
                };
                declared.retain(|(property, _)| *property != longhand);
                declared.push((longhand, data));
            });
        }
        let base = self.computed_group_sets.style_record_view(record)?.longhands();
        declared.retain(|(property, _)| !base.is_important(*property));
        if declared.is_empty() {
            return Some(());
        }

        let view = self.computed_group_sets.style_record_view(record)?;
        let snapshot = self
            .projection
            .inheritance_parent(node)
            .and_then(|parent| self.computed_group_sets.assigned_style_record(parent))
            .and_then(|parent_record| {
                let parent_view = self.computed_group_sets.style_record_view(parent_record.raw())?;
                Some(parent_snapshot_of_view(parent_view, parent_view.animated_overlay))
            });
        // SAFETY: A live record's payloads are live payloads of their groups.
        let font = unsafe { view.payloads[group_index::FONT].cast::<FontValues>().deref() };
        let inputs = &self.document_style_computation_inputs;
        let mut resolved_viewport_relative_length = false;
        // NB: The drive zooms the lengths by the effective zoom of the element itself.
        let mut length = FfiLengthResolutionContext {
            resolved_viewport_relative_length: &raw mut resolved_viewport_relative_length,
            ..FfiLengthResolutionContext::new(
                inputs.viewport_size(),
                (crate::css::style_compute::font_metrics_of(font), false),
                self.document_fonts.root.font_metrics(),
                own.inline_axis_is_horizontal(),
            )
        };
        self.container_unit_bases(node, false).apply_to(&mut length);
        let mut sharings = Vec::new();
        for (_, value) in &declared {
            crate::css::style_compute::collect_unfixed_random_sharings_in_value(value.data(), &mut sharings);
        }
        let mut random_base_values = Vec::with_capacity(sharings.len());
        for sharing in sharings {
            // SAFETY: The declarations retain every value a sharing is part of.
            let (name, element_shared) = crate::css::style_compute::random_caching_key(unsafe { &*sharing });
            random_base_values.push(crate::css::style_compute::FfiRandomBaseValue {
                source: sharing.cast(),
                value: self.drawn_random_base_value(node, name, element_shared)?,
            });
        }
        let sibling_position = self.sibling_position(node);
        let environment = FfiStyleComputationEnvironment {
            box_type_input: self.box_type_transformation_input(
                self.projection.adjustment_facts(node),
                crate::css::style_compute::StyleAdjustmentTarget::Element,
                self.projection.inheritance_parent(node),
            ),
            color_scheme_input: FfiEffectiveColorSchemeInput {
                preferred_color_scheme: 0,
                has_document_supported_schemes: false,
                document_supported_scheme_codes: std::ptr::null(),
                document_supported_scheme_count: 0,
            },
            is_th_element: false,
            has_new_font_size: false,
            new_font_size_includes_cascaded_value: false,
            has_tree_counting_context: sibling_position.is_some(),
            sibling_count: sibling_position.map_or(0, |position| u64::from(position.count)),
            sibling_index: sibling_position.map_or(0, |position| u64::from(position.index)),
            random_base_values: random_base_values.as_ptr(),
            random_base_value_count: random_base_values.len(),
            document_base_url: self.document_resource_contexts.document_base_url.as_ptr(),
            document_base_url_length: self.document_resource_contexts.document_base_url.len(),
            style_sheet_resource_contexts: std::ptr::null(),
            style_sheet_resource_context_count: 0,
            device_pixels_per_css_pixel: inputs.device_pixels_per_css_pixel,
            default_font_size_raw: DEFAULT_USER_FONT_SIZE.raw_value(),
            root_effective_zoom: self.document_fonts.root.effective_zoom(),
        };

        const LONGHAND_WORD_COUNT: usize = crate::css::property_metadata::NUMBER_OF_LONGHAND_PROPERTIES.div_ceil(64);
        let mut store = crate::css::cascaded_properties::CascadedPropertyStore::new();
        for property in FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID {
            if !is_required_driver_input(property) {
                continue;
            }
            if let Some(value) = base.handle(property) {
                store.seed_retained_property(property, value.clone_retained(), false, false);
            }
        }
        let mut selected = [0u64; LONGHAND_WORD_COUNT];
        for (property, value) in &declared {
            store.seed_retained_property(*property, value.clone_retained(), false, false);
            let index = usize::from(*property - FIRST_LONGHAND_PROPERTY_ID);
            selected[index / 64] |= 1 << (index % 64);
        }
        let mut results = empty_longhand_driver_results();
        let mut effective_color_scheme = base.effective_color_scheme();
        let input_line_height_metrics = FfiInputLineHeightMetrics {
            current_line_height: 0.0,
            minimum_line_height: 0.0,
        };
        // The drive writes over the base values, written over the default groups.
        let driven: Vec<(u16, RetainedStyleValueData)> =
            crate::css::computed_values::with_default_seed(&self.process_style.default_groups, |seed| {
                let mut writer = crate::css::computed_values::GroupValuesWriter::seeded_for_child(
                    seed,
                    seed,
                    (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID)
                        .filter_map(|property| Some((property, base.handle(property)?.clone()))),
                    crate::css::computed_longhand_table::LonghandTableFlags::empty(),
                    0,
                );
                writer.set_effective_zoom(base.effective_zoom());
                writer.set_effective_color_scheme(base.effective_color_scheme());
                // SAFETY: Every pointer the environment and length context hold stays live across the drive.
                unsafe {
                    drive_property_computation(
                        &mut writer,
                        &store,
                        snapshot.as_ref(),
                        None,
                        &environment,
                        Some(&selected),
                        LONGHAND_DRIVE_PHASE_REMAINING,
                        Some(&length),
                        Some(&input_line_height_metrics),
                        &mut results,
                        &mut effective_color_scheme,
                        false,
                    );
                }
                declared
                    .iter()
                    .filter_map(|(property, _)| Some((*property, writer.get(*property)?.clone())))
                    .collect()
            });
        for (property, value) in driven {
            table.set(property, value);
        }
        Some(())
    }
}
