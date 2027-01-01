/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;
#[cfg(test)]
#[path = "../../../../../../Tests/LibWeb/css_test_stubs.rs"]
mod css_test_stubs;
#[cfg(test)]
#[path = "../../../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;

pub mod css;
pub mod heap_size;
pub mod platform;
pub mod svg;

pub use css::declaration_block::DeclarationBlock as NativeDeclarationBlock;
pub use css::media_list::MediaList as NativeMediaList;
pub use libcompositing_rust::fast_hash;

/// Public surface used by `ua_stylesheet_compiler` and the generated `PreparsedUserAgentStyleSheets.rs`.
pub mod ua_stylesheets {
    pub use crate::css::calc::{CalcNodeHandle, CalcNumericValue, FfiNumericType, StaticCalcExpr, StaticCalcNode};
    pub use crate::css::counter_style::CounterStyleData;
    pub use crate::css::css_string::{CssString, CssStringList, StaticCssString};
    pub use crate::css::declaration_block::{DeclarationEntry, SharedDeclarationBlock, StaticDeclarationBlock};
    pub use crate::css::descriptor_block::{DescriptorBlockData, DescriptorData};
    pub use crate::css::keyframes::{KeyframeData, KeyframeSelector};
    pub use crate::css::layer_names::LayerNames;
    pub use crate::css::media_list::MediaListData;
    pub use crate::css::namespace_rule::NamespaceRuleData;
    pub use crate::css::parser::query_parser::FfiQueryHandle;
    pub use crate::css::parser::syntax_parser::{
        ParsedDeclarationList, ParsedRule, ParsedRuleChild, ParsedRuleKind, ParsedRulePayload, ParsedStyleSheet,
        RuleSelectors,
    };
    pub use crate::css::selector::Direction;
    pub use crate::css::selector_arena::{
        ArgumentRare, AttributeRare, Component, ComponentBits, ListStart, NthRare, PoolRange, PseudoElementRare,
        PseudoElementRareValue, QualifiedRare, SelectorArena, SelectorArenaSerial,
    };
    pub use crate::css::static_data::{
        PreparsedUserAgentStyleSheets, StaticArc, StaticArcInner, StaticAtomEntry, StaticSlice, StaticThinSlice,
        UserAgentStyleSheetKind, register_preparsed_ua_stylesheets,
    };
    pub use crate::css::style::index::StyleAtomID;
    pub use crate::css::style::pipeline::compute::WrittenValueChecks;
    pub use crate::css::style::pipeline::rule_store::StaticBlockCascadeData;
    pub use crate::css::style_value::{
        BackgroundSizePayload, BorderImageSlicePayload, BorderRadiusPayload, BorderRadiusRectPayload,
        CalculatedPayload, ColorBase, ColorFunctionPayload, ColorMixPayload, ColorSchemePayload, ContentPayload,
        CounterDefinitionsPayload, CounterPayload, CounterStylePayload, CounterStyleSystemPayload, FunctionPayload,
        GridTrackPlacementPayload, LightDarkPayload, PositionPayload, RatioPayload, RectPayload, RetainedByteList,
        RetainedCounterDefinition, RetainedCounterDefinitionList, RetainedNumericRangeByType, RetainedNumericRangeList,
        RetainedPropertyIdList, RetainedStyleValueData, RetainedStyleValueDataList, ScrollbarColorPayload,
        ShadowPayload, ShorthandPayload, StaticRetainedStyleValueDataList, StaticUnresolvedLatin1, StyleValueBox,
        StyleValueData, TransformationPayload, UnresolvedBox,
    };
    pub use crate::css::style_value_arc::{StyleValueAllocation, StyleValueArc};
    pub use crate::css::thin_slice::ThinSlice;
    pub use crate::css::ua_stylesheet_codegen::compile_ua_stylesheets;
}
