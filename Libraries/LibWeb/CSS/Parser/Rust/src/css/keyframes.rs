/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::css::static_data::{StaticArc, StaticSlice};

/// https://drafts.csswg.org/css-animations-1/#typedef-keyframe-selector
/// A <keyframe-selector>: `percentage` of the named timeline range `range`, in the host's `TimelineRangeName` numbering,
/// or of the animation's active interval where `range` is zero.
/// https://drafts.csswg.org/scroll-animations-1/#named-range-keyframes
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyframeSelector {
    pub range: u8,
    pub percentage: f64,
}

impl KeyframeSelector {
    /// The names of the named timeline ranges, in the host's `TimelineRangeName` numbering from one.
    pub const RANGE_NAMES: [&'static str; 7] = [
        "cover",
        "contain",
        "entry",
        "exit",
        "entry-crossing",
        "exit-crossing",
        "scroll",
    ];

    #[must_use]
    pub const fn offset(percentage: f64) -> Self {
        Self { range: 0, percentage }
    }

    /// The name of the named timeline range of the selector, if it has one.
    #[must_use]
    pub fn range_name(&self) -> Option<&'static str> {
        Self::RANGE_NAMES.get(usize::from(self.range).checked_sub(1)?).copied()
    }
}

/// https://drafts.csswg.org/scroll-animations-1/#named-range-keyframes
/// The named timeline range, in the host's `TimelineRangeName` numbering, that a `<timeline-range-name> <percentage>`
/// keyframe selector `source` names, and the source text of the value after it, left to be parsed as a percentage.
#[must_use]
pub fn split_named_range_keyframe_selector(source: &[u16]) -> Option<(u8, Vec<u16>)> {
    crate::css::parser::syntax_parser::split_named_range_keyframe_selector(source.into())
}

pub struct KeyframeData {
    pub keys: StaticSlice<KeyframeSelector>,
    pub declarations: SharedDeclarationBlock,
}

pub struct FfiKeyframe {
    data: StaticArc<KeyframeData>,
    declarations: DeclarationBlock,
}

impl FfiKeyframe {
    pub fn declaration_block(&self) -> &DeclarationBlock {
        &self.declarations
    }

    pub fn keys(&self) -> &[KeyframeSelector] {
        &self.data.keys
    }

    pub fn declarations(&self) -> SharedDeclarationBlock {
        self.declarations.data()
    }

    pub fn new(data: StaticArc<KeyframeData>) -> Self {
        Self {
            declarations: DeclarationBlock::new(data.declarations.clone()),
            data,
        }
    }
}
