/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::bridge::{ElementBoxKind, FfiAnimationInvalidation, FfiStyleInvalidationField, element_adjustment_fact};
use super::computed::{ENGINE_INHERITED_GROUP_COUNT, StyleRecordView, ViewLonghands};
use super::reaction_application::DisplayListInvalidation;
use super::{RetainedState, StyleNodeID};
use crate::css::animated_overlay::{AnimatedOverlay, overlay_wins};
use crate::css::computed_value_types::{ComputedFilter, SVG_PAINT_NONE};
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::computed_values::{LonghandMask, longhand_mask};
use crate::css::property_metadata::{
    self, FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, NUMBER_OF_LONGHAND_PROPERTIES, property_id,
};
use crate::css::style_value::TransformationPayload;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::layout::node_data::NodeKind;
use crate::layout::node_facts::kind_is_svg_box;
use crate::painting::node_painting::svg_winding_rule;

const INVALIDATION_REPAINT: u8 = 1;
const INVALIDATION_RELAYOUT: u8 = 2;
const INVALIDATION_REBUILD_LAYOUT_TREE: u8 = 3;
const VISUAL_CONTEXT_UPDATE_VALUES: u8 = 1;
const VISUAL_CONTEXT_REBUILD: u8 = 2;
const REBUILD_ROOT_PSEUDO_ELEMENTS: u8 = 0;
const REBUILD_ROOT_SELF: u8 = 1;
const REBUILD_ROOT_BOX_PRESENCE_CHANGE: u8 = 3;
const REBUILD_ROOT_PARENT: u8 = 4;
const ALL_INHERITED_STYLE_GROUPS: u8 = (1 << ENGINE_INHERITED_GROUP_COUNT) - 1;

/// What a sample may change beside the box of its element: the visual contexts the box takes part in, which the render
/// owner builds again for the frames it records, and where no scroll container of the document snaps, which
/// `scroll_snaps` says, the scrollable overflow of its scroll container. The values the element's children inherit
/// follow, as the caller composes them over the children itself, and the text decorations its subtree draws where
/// `subtree_follows` says the caller repaints every element in it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SampleBounds {
    pub scroll_snaps: bool,
    pub subtree_follows: bool,
}

/// An element, or one of its pseudo-elements, moving from one record to another.
#[derive(Clone, Copy)]
pub(crate) struct RecordMove<'a> {
    pub old: StyleRecordView<'a>,
    pub new: StyleRecordView<'a>,
}

/// A pseudo-element moving from one record to another, where either can be absent: its box then
/// appears or goes away.
#[derive(Clone, Copy)]
pub(crate) struct PseudoElementRecordMove<'a> {
    pub old: Option<StyleRecordView<'a>>,
    pub new: Option<StyleRecordView<'a>>,
}

/// The facts the engine holds of an element and its place in the tree that what moving it, or one
/// of its pseudo-elements, between records damages depends on.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ElementDamageFacts {
    is_pseudo_element: bool,
    is_svg_graphics_element: bool,
    folds_transform_into_layout: bool,
    propagates_overflow_to_viewport: bool,
    is_field_set: bool,
    verifies_reads: bool,
}

/// What a change of a style damages.
#[derive(Clone, Copy, Default)]
pub(crate) struct StyleInvalidation {
    level: u8,
    visual_context: u8,
    rebuild_root: u8,
    rebuild_stacking_context: bool,
    /// A scroll snap property changed, so snap containers must re-evaluate their scroll position and re-snap.
    pub(crate) resnap_scroll_container: bool,
    /// The change affects rule matching for descendants, without necessarily changing inherited style.
    recompute_descendants: bool,
    inherited_groups: u8,
    /// A property controlling decorations originated by this box changed. Descendant boxes paint the propagated
    /// decorations from these values, so their cached paint commands are stale.
    pub(crate) repaint_text_decorations: bool,
    /// A non-inherited property changed without any other invalidation, which happens when a running animation covers
    /// the property. Descendants that explicitly inherit non-inherited properties still observe the change.
    non_inherited_inheritance_source: bool,
    any_computed_value_changed: bool,
    affects_hit_testing: bool,
    pub(crate) repaint_highlights: bool,
    pub(crate) white_space_collapse_changed: bool,
    pub(crate) cursor_changed: bool,
    pub(crate) background_visibility_changed: bool,
}

impl StyleInvalidation {
    fn is_none(self) -> bool {
        self.pack() == 0
    }

    /// A change of the cursor, or only of computed values, damages nothing.
    pub(crate) fn damages_nothing(self) -> bool {
        Self {
            rebuild_root: 0,
            any_computed_value_changed: false,
            cursor_changed: false,
            ..self
        }
        .is_none()
    }

    pub(crate) fn needs_repaint(self) -> bool {
        self.level >= INVALIDATION_REPAINT || self.rebuild_stacking_context
    }

    /// The display lists that go stale.
    pub(crate) fn display_list_invalidation(self) -> DisplayListInvalidation {
        match self.needs_repaint() {
            false => DisplayListInvalidation::No,
            true if self.invalidates_hit_test_display_list() => DisplayListInvalidation::PaintCommandsAndHitTestList,
            true => DisplayListInvalidation::PaintCommands,
        }
    }

    pub(crate) fn needs_relayout(self) -> bool {
        self.level >= INVALIDATION_RELAYOUT
    }

    pub(crate) fn needs_layout_tree_rebuild(self) -> bool {
        self.level >= INVALIDATION_REBUILD_LAYOUT_TREE
    }

    pub(crate) fn layout_tree_rebuild_root(self) -> super::bridge::LayoutTreeRebuildRoot {
        assert!(self.needs_layout_tree_rebuild());
        super::bridge::LayoutTreeRebuildRoot::from_raw(self.rebuild_root)
    }

    pub(crate) fn needs_stacking_context_tree_rebuild(self) -> bool {
        self.rebuild_stacking_context
    }

    pub(crate) fn updates_visual_contexts(self) -> bool {
        self.visual_context != 0
    }

    pub(crate) fn rebuilds_visual_contexts(self) -> bool {
        self.visual_context == VISUAL_CONTEXT_REBUILD
    }

    pub(crate) fn invalidates_hit_test_display_list(self) -> bool {
        self.affects_hit_testing
            || self.needs_relayout()
            || self.needs_stacking_context_tree_rebuild()
            || self.rebuilds_visual_contexts()
    }

    fn ensure_level(&mut self, level: u8) {
        self.level = self.level.max(level);
        if level >= INVALIDATION_REBUILD_LAYOUT_TREE {
            self.rebuild_root = REBUILD_ROOT_PARENT;
        }
    }

    fn ensure_visual_context(&mut self, level: u8) {
        self.visual_context = self.visual_context.max(level);
    }

    fn rebuild_layout_tree_from(root: u8) -> Self {
        Self {
            level: INVALIDATION_REBUILD_LAYOUT_TREE,
            rebuild_root: root,
            rebuild_stacking_context: true,
            ..Self::default()
        }
    }

    fn full() -> Self {
        Self::rebuild_layout_tree_from(REBUILD_ROOT_PARENT)
    }

    pub(crate) fn merge(&mut self, other: Self) {
        if other.level >= INVALIDATION_REBUILD_LAYOUT_TREE {
            self.rebuild_root = if self.level >= INVALIDATION_REBUILD_LAYOUT_TREE {
                self.rebuild_root.max(other.rebuild_root)
            } else {
                other.rebuild_root
            };
        }
        self.level = self.level.max(other.level);
        self.visual_context = self.visual_context.max(other.visual_context);
        self.rebuild_stacking_context |= other.rebuild_stacking_context;
        self.resnap_scroll_container |= other.resnap_scroll_container;
        self.recompute_descendants |= other.recompute_descendants;
        self.inherited_groups |= other.inherited_groups;
        self.repaint_text_decorations |= other.repaint_text_decorations;
        self.non_inherited_inheritance_source |= other.non_inherited_inheritance_source;
        self.any_computed_value_changed |= other.any_computed_value_changed;
        self.affects_hit_testing |= other.affects_hit_testing;
        self.repaint_highlights |= other.repaint_highlights;
        self.white_space_collapse_changed |= other.white_space_collapse_changed;
        self.cursor_changed |= other.cursor_changed;
        self.background_visibility_changed |= other.background_visibility_changed;
    }

    /// Whether the damage stays in the box of its element: no layout tree, stacking context, visual context, scroll
    /// snap or text decoration of descendants.
    fn stays_in_its_box(self) -> bool {
        self.stays_in_its_box_and_visual_contexts(true) && self.visual_context == 0 && !self.rebuild_stacking_context
    }

    /// Whether the move changes only what the box paints and lays out, and the visual contexts it takes part in, and
    /// where `scroll_snaps` says a scroll container of the document may snap, nothing it snaps to.
    fn stays_in_its_box_and_visual_contexts(self, scroll_snaps: bool) -> bool {
        self.level < INVALIDATION_REBUILD_LAYOUT_TREE
            && !(scroll_snaps && self.resnap_scroll_container)
            && !self.repaint_text_decorations
    }

    pub(crate) fn unpack(packed: u32) -> Self {
        let has = |field: FfiStyleInvalidationField| packed & field as u32 != 0;
        Self {
            level: (packed & FfiStyleInvalidationField::LevelMask as u32) as u8,
            visual_context: ((packed >> FfiStyleInvalidationField::VisualContextShift as u32)
                & FfiStyleInvalidationField::LevelMask as u32) as u8,
            rebuild_root: ((packed >> FfiStyleInvalidationField::RebuildRootShift as u32)
                & FfiStyleInvalidationField::RebuildRootMask as u32) as u8,
            rebuild_stacking_context: has(FfiStyleInvalidationField::RebuildStackingContext),
            resnap_scroll_container: has(FfiStyleInvalidationField::ResnapScrollContainer),
            recompute_descendants: has(FfiStyleInvalidationField::RecomputeDescendants),
            inherited_groups: ((packed >> FfiStyleInvalidationField::InheritedGroupsShift as u32)
                & FfiStyleInvalidationField::InheritedGroupsMask as u32) as u8,
            repaint_text_decorations: has(FfiStyleInvalidationField::RepaintTextDecorations),
            non_inherited_inheritance_source: has(FfiStyleInvalidationField::NonInheritedInheritanceSource),
            any_computed_value_changed: has(FfiStyleInvalidationField::AnyComputedValueChanged),
            affects_hit_testing: has(FfiStyleInvalidationField::AffectsHitTesting),
            repaint_highlights: has(FfiStyleInvalidationField::RepaintHighlights),
            white_space_collapse_changed: has(FfiStyleInvalidationField::WhiteSpaceCollapseChanged),
            cursor_changed: has(FfiStyleInvalidationField::CursorChanged),
            background_visibility_changed: has(FfiStyleInvalidationField::BackgroundVisibilityChanged),
        }
    }

    pub(crate) fn pack(self) -> u32 {
        let mut packed = u32::from(self.level) & FfiStyleInvalidationField::LevelMask as u32;
        packed |= u32::from(self.visual_context) << FfiStyleInvalidationField::VisualContextShift as u32;
        packed |= u32::from(self.rebuild_root) << FfiStyleInvalidationField::RebuildRootShift as u32;
        packed |= u32::from(self.rebuild_stacking_context) * FfiStyleInvalidationField::RebuildStackingContext as u32;
        packed |= u32::from(self.resnap_scroll_container) * FfiStyleInvalidationField::ResnapScrollContainer as u32;
        packed |= u32::from(self.recompute_descendants) * FfiStyleInvalidationField::RecomputeDescendants as u32;
        packed |= (u32::from(self.inherited_groups) & FfiStyleInvalidationField::InheritedGroupsMask as u32)
            << FfiStyleInvalidationField::InheritedGroupsShift as u32;
        packed |= u32::from(self.repaint_text_decorations) * FfiStyleInvalidationField::RepaintTextDecorations as u32;
        packed |= u32::from(self.non_inherited_inheritance_source)
            * FfiStyleInvalidationField::NonInheritedInheritanceSource as u32;
        packed |=
            u32::from(self.any_computed_value_changed) * FfiStyleInvalidationField::AnyComputedValueChanged as u32;
        packed |= u32::from(self.affects_hit_testing) * FfiStyleInvalidationField::AffectsHitTesting as u32;
        packed |= u32::from(self.repaint_highlights) * FfiStyleInvalidationField::RepaintHighlights as u32;
        packed |=
            u32::from(self.white_space_collapse_changed) * FfiStyleInvalidationField::WhiteSpaceCollapseChanged as u32;
        packed |= u32::from(self.cursor_changed) * FfiStyleInvalidationField::CursorChanged as u32;
        packed |= u32::from(self.background_visibility_changed)
            * FfiStyleInvalidationField::BackgroundVisibilityChanged as u32;
        packed
    }
}

/// The main thread effects, rebuild root and packed damage of an element's moves, including those
/// of its pseudo-elements. An element with no damage to its own move, as on its first style,
/// rebuilds from its parent.
pub(super) fn main_effects_of_damage(
    element: Option<u32>,
    pseudo_elements: impl IntoIterator<Item = u32>,
) -> (super::bridge::MainEffects, super::bridge::LayoutTreeRebuildRoot, u32) {
    use super::bridge::{LayoutTreeRebuildRoot, MainEffects};
    let mut damage = element.map_or_else(StyleInvalidation::full, StyleInvalidation::unpack);
    let box_appears_or_goes =
        damage.level >= INVALIDATION_REBUILD_LAYOUT_TREE && damage.rebuild_root == REBUILD_ROOT_BOX_PRESENCE_CHANGE;
    for packed in pseudo_elements {
        damage.merge(StyleInvalidation::unpack(packed));
    }
    // NB: The boxes of the pseudo-elements come and go with the element's own.
    if box_appears_or_goes {
        damage.rebuild_root = REBUILD_ROOT_BOX_PRESENCE_CHANGE;
    }
    let rebuilds = damage.level >= INVALIDATION_REBUILD_LAYOUT_TREE;
    let effects = MainEffects::NONE
        .with(MainEffects::REBUILD, rebuilds)
        .with(MainEffects::SCROLL_SNAP, damage.resnap_scroll_container)
        .with(MainEffects::HIGHLIGHTS, damage.repaint_highlights && !rebuilds)
        .with(MainEffects::HOST_BOX_FACTS, damage.white_space_collapse_changed);
    (
        effects,
        LayoutTreeRebuildRoot::from_raw(damage.rebuild_root),
        damage.pack(),
    )
}

/// Merge the damage of the elements in an installation. Adjacent elements often have
/// identical damage, especially on first style. Merging a change twice has the same
/// effect as merging it once.
pub(super) fn document_damage(elements: impl IntoIterator<Item = u32>) -> u32 {
    let mut damage = StyleInvalidation::default();
    let mut previous = 0;
    for packed in elements {
        if packed != previous {
            damage.merge(StyleInvalidation::unpack(packed));
            previous = packed;
        }
    }
    damage.pack()
}

/// What a record move damages when the engine cannot read one of its records, or the host names no
/// style node for it: everything, which is always correct.
pub(super) fn unreadable_record_damage() -> u32 {
    debug_assert!(false, "record damage without a readable record");
    let mut damage = StyleInvalidation::full();
    damage.any_computed_value_changed = true;
    damage.pack()
}

pub(crate) fn style_value_is_none(value: Option<&StyleValueData>) -> bool {
    match value {
        Some(StyleValueData::Keyword { keyword }) => *keyword == crate::css::css_enums::keyword::NONE,
        Some(StyleValueData::ValueList { values, .. }) => values
            .as_slice()
            .iter()
            .all(|value| style_value_is_none(Some(value.data()))),
        None => true,
        _ => false,
    }
}

fn value_creates_stacking_context(property: u16, values: ComputedValuesView<'_>) -> bool {
    let effects = values.effects();
    let transform = values.transform();
    let mask = values.mask();
    match property {
        property_id::OPACITY => effects.opacity < 1.0,
        property_id::TRANSFORM => !style_value_is_none(transform.transformations.optional_data()),
        property_id::TRANSLATE => !style_value_is_none(transform.translate.optional_data()),
        property_id::ROTATE => !style_value_is_none(transform.rotate.optional_data()),
        property_id::SCALE => !style_value_is_none(transform.scale.optional_data()),
        property_id::FILTER => !effects.filter.operations.as_slice().is_empty(),
        property_id::BACKDROP_FILTER => !effects.backdrop_filter.operations.as_slice().is_empty(),
        property_id::CLIP_PATH => !style_value_is_none(mask.clip_path.optional_data()),
        property_id::MASK_IMAGE => !style_value_is_none(mask.mask_image.optional_data()),
        property_id::MASK_BORDER_SOURCE => !style_value_is_none(mask.mask_border_source.optional_data()),
        property_id::VIEW_TRANSITION_NAME => {
            !style_value_is_none(values.misc_interaction().view_transition_name.optional_data())
        }
        property_id::ISOLATION => effects.isolation == crate::css::css_enums::isolation::ISOLATE,
        property_id::MIX_BLEND_MODE => effects.mix_blend_mode != crate::css::css_enums::mix_blend_mode::NORMAL,
        property_id::Z_INDEX => values.box_values().has_z_index,
        property_id::PERSPECTIVE => transform.has_perspective,
        property_id::TRANSFORM_STYLE => transform.transform_style != crate::css::css_enums::transform_style::FLAT,
        property_id::BACKFACE_VISIBILITY => {
            transform.backface_visibility == crate::css::css_enums::backface_visibility::HIDDEN
        }
        property_id::CONTAIN => values.box_values().layout_containment || values.box_values().paint_containment,
        property_id::CONTAINER_TYPE => {
            values.box_values().is_size_container || values.box_values().is_inline_size_container
        }
        property_id::CONTENT_VISIBILITY => {
            values.content_visibility() == crate::css::css_enums::content_visibility::AUTO
        }
        property_id::WILL_CHANGE => will_change_creates_stacking_context(values),
        _ => true,
    }
}

fn will_change_mentions(values: ComputedValuesView<'_>, predicate: impl Fn(u16) -> bool) -> bool {
    let implicit_will_change_values = values.misc_interaction().implicit_will_change.as_slice();
    if implicit_will_change_values.iter().copied().any(&predicate) {
        return true;
    }
    let Some(StyleValueData::ValueList { values, .. }) = values.misc_interaction().will_change.optional_data() else {
        return false;
    };
    values.as_slice().iter().any(|entry| {
        let StyleValueData::CustomIdent { custom_ident } = entry.data() else {
            return false;
        };
        crate::css::serialize::with_fly_string_units(custom_ident, |units| {
            let property = match units {
                crate::css::serialize::StringUnits::Ascii(bytes) => property_metadata::property_id_from_name(bytes),
                crate::css::serialize::StringUnits::Utf16(units) => property_metadata::property_id_from_name(units),
            };
            property.is_some_and(&predicate)
        })
    })
}

fn will_change_creates_stacking_context(values: ComputedValuesView<'_>) -> bool {
    will_change_mentions(values, |property| {
        matches!(
            property,
            property_id::OPACITY
                | property_id::TRANSFORM
                | property_id::TRANSLATE
                | property_id::ROTATE
                | property_id::SCALE
                | property_id::FILTER
                | property_id::BACKDROP_FILTER
                | property_id::CLIP_PATH
                | property_id::MASK
                | property_id::MASK_IMAGE
                | property_id::MASK_BORDER
                | property_id::MASK_BORDER_SOURCE
                | property_id::_WEBKIT_MASK_BOX_IMAGE
                | property_id::ISOLATION
                | property_id::MIX_BLEND_MODE
                | property_id::Z_INDEX
                | property_id::POSITION
                | property_id::PERSPECTIVE
                | property_id::TRANSFORM_STYLE
                | property_id::BACKFACE_VISIBILITY
                | property_id::CONTAIN
                | property_id::VIEW_TRANSITION_NAME
        )
    })
}

// will-change names the property, or a member of the transform family for one of its members, so
// the element already has the stacking context, containing block and visual context node the
// property establishes at a non-initial value. A value change of that property leaves all three
// in place, and only the properties below are matched against will-change in style_queries.
fn will_change_covers_property(property: u16, values: ComputedValuesView<'_>) -> bool {
    match property {
        property_id::TRANSFORM | property_id::TRANSLATE | property_id::ROTATE | property_id::SCALE => {
            will_change_mentions(values, |named| {
                matches!(
                    named,
                    property_id::TRANSFORM | property_id::TRANSLATE | property_id::ROTATE | property_id::SCALE
                )
            })
        }
        // NB: Its shorthands name it too.
        property_id::MASK_BORDER_SOURCE => will_change_mentions(values, |named| {
            matches!(
                named,
                property_id::MASK_BORDER_SOURCE | property_id::MASK_BORDER | property_id::_WEBKIT_MASK_BOX_IMAGE
            )
        }),
        property_id::OPACITY
        | property_id::FILTER
        | property_id::BACKDROP_FILTER
        | property_id::MIX_BLEND_MODE
        | property_id::PERSPECTIVE
        | property_id::TRANSFORM_STYLE
        | property_id::BACKFACE_VISIBILITY
        | property_id::CLIP_PATH
        | property_id::MASK_IMAGE
        | property_id::ISOLATION
        | property_id::CONTAIN
        | property_id::VIEW_TRANSITION_NAME => will_change_mentions(values, |named| named == property),
        _ => false,
    }
}

// The transform family, opacity and filter are the properties whose visual context node the
// visual context build creates ahead of the value when will-change names them.
fn will_change_promotes_visual_context_node(property: u16, values: ComputedValuesView<'_>) -> bool {
    matches!(
        property,
        property_id::TRANSFORM
            | property_id::TRANSLATE
            | property_id::ROTATE
            | property_id::SCALE
            | property_id::OPACITY
            | property_id::FILTER
    ) && will_change_covers_property(property, values)
}

fn has_transform_style_grouping_property(values: ComputedValuesView<'_>) -> bool {
    let effects = values.effects();
    let mask = values.mask();
    let overflow_groups = |overflow| {
        overflow != crate::css::css_enums::overflow::VISIBLE && overflow != crate::css::css_enums::overflow::CLIP
    };
    overflow_groups(values.overflow_x())
        || overflow_groups(values.overflow_y())
        || effects.opacity < 1.0
        || !effects.filter.operations.as_slice().is_empty()
        || effects.clip_is_rect
        || !style_value_is_none(mask.clip_path.optional_data())
        || effects.isolation == crate::css::css_enums::isolation::ISOLATE
        || !style_value_is_none(mask.mask_image.optional_data())
        || !style_value_is_none(mask.mask_border_source.optional_data())
        || effects.mix_blend_mode != crate::css::css_enums::mix_blend_mode::NORMAL
        || !effects.backdrop_filter.operations.as_slice().is_empty()
}

fn transform_value_is_invertible(property: u16, values: ComputedValuesView<'_>) -> Option<bool> {
    let transform = values.transform();
    if property == property_id::SCALE {
        let value = transform.scale.optional_data()?;
        if matches!(value, StyleValueData::Keyword { keyword } if *keyword == crate::css::css_enums::keyword::NONE) {
            return Some(true);
        }
        let StyleValueData::Transformation(transformation_payload) = value else {
            return None;
        };
        let TransformationPayload {
            transform_function,
            values,
            matrix_values,
            ..
        } = &**transformation_payload;
        let matrix = crate::css::table_group_builder::transformation_to_matrix(
            *transform_function,
            if matrix_values.as_slice().is_empty() {
                values.as_slice()
            } else {
                matrix_values.as_slice()
            },
        );
        let mut elements = [[0.0; 4]; 4];
        for (index, value) in matrix.into_iter().enumerate() {
            elements[index / 4][index % 4] = value;
        }
        return Some(libgfx_rust::FloatMatrix4x4 { elements }.is_invertible());
    }
    if property != property_id::TRANSFORM {
        return None;
    }
    let individual_transform_count = [&transform.translate, &transform.rotate, &transform.scale]
        .into_iter()
        .filter(|value| matches!(value.optional_data(), Some(StyleValueData::Transformation { .. })))
        .count();
    let entries = &transform.resolved_transforms.as_slice()[individual_transform_count..];
    if entries.iter().any(|entry| {
        entry.is_translate
            && (entry.x_percentage.optional_data().is_some() || entry.y_percentage.optional_data().is_some())
    }) {
        return None;
    }
    let mut matrix = libgfx_rust::FloatMatrix4x4::identity();
    for entry in entries {
        let mut elements = [[0.0; 4]; 4];
        for (index, value) in entry.matrix.iter().copied().enumerate() {
            elements[index / 4][index % 4] = value;
        }
        matrix = matrix.multiplied(libgfx_rust::FloatMatrix4x4 { elements });
    }
    Some(matrix.is_invertible())
}

fn accumulated_visual_context_property_always_requires_repaint(property: u16) -> bool {
    matches!(
        property,
        property_id::BACKGROUND_ATTACHMENT
            | property_id::BACKGROUND_IMAGE
            | property_id::BORDER_BOTTOM_LEFT_RADIUS
            | property_id::BORDER_BOTTOM_RIGHT_RADIUS
            | property_id::BORDER_TOP_LEFT_RADIUS
            | property_id::BORDER_TOP_RIGHT_RADIUS
            | property_id::MASK_BORDER_OUTSET
            | property_id::MASK_BORDER_SOURCE
            | property_id::MASK_IMAGE
            | property_id::MASK_TYPE
            | property_id::MIX_BLEND_MODE
            | property_id::PERSPECTIVE
    )
}

fn clip_path_value_is_a_visual_context_frame(values: ComputedValuesView<'_>) -> bool {
    // NB: A basic shape, a geometry box, or both clip with a path, which a visual context frame holds.
    match values.mask().clip_path.optional_data() {
        Some(StyleValueData::BasicShape { .. } | StyleValueData::ValueList { .. }) => true,
        Some(StyleValueData::Keyword { keyword }) => *keyword != crate::css::css_enums::keyword::NONE,
        _ => false,
    }
}

fn accumulated_visual_context_change_alters_hit_test_items(
    property: u16,
    old: ComputedValuesView<'_>,
    new: ComputedValuesView<'_>,
) -> bool {
    if property == property_id::OPACITY && (old.effects().opacity == 0.0) != (new.effects().opacity == 0.0) {
        return true;
    }
    if matches!(property, property_id::TRANSFORM | property_id::SCALE) {
        let old_invertible = transform_value_is_invertible(property, old);
        let new_invertible = transform_value_is_invertible(property, new);
        if old_invertible.is_none() || new_invertible.is_none() || old_invertible != new_invertible {
            return true;
        }
    }
    if property == property_id::CLIP_PATH {
        return !clip_path_value_is_a_visual_context_frame(old) || !clip_path_value_is_a_visual_context_frame(new);
    }
    if property == property_id::CLIP {
        return !old.effects().clip_is_rect || !new.effects().clip_is_rect;
    }
    false
}

// https://drafts.csswg.org/css-overflow-3/#overflow-propagation
// The document element and its first body child propagate their overflow to the viewport. Every full layout pass
// applies that propagation again from their computed values, and the change reaches the viewport through the
// relayout of the element's ancestors, so their layout boxes and subtrees can be kept.
fn viewport_propagated_overflow_invalidation() -> StyleInvalidation {
    let mut result = StyleInvalidation {
        rebuild_stacking_context: true,
        background_visibility_changed: true,
        resnap_scroll_container: true,
        affects_hit_testing: true,
        ..StyleInvalidation::default()
    };
    result.ensure_level(INVALIDATION_RELAYOUT);
    result.ensure_visual_context(VISUAL_CONTEXT_REBUILD);
    result
}

pub(crate) fn hit_target_switched(old: ComputedValuesView<'_>, new: ComputedValuesView<'_>, kind: NodeKind) -> bool {
    fn changed<T>(a: &T, b: &T, differs: impl FnOnce(&T, &T) -> bool) -> bool {
        !std::ptr::eq(a, b) && differs(a, b)
    }

    old.visibility() != new.visibility()
        || old.pointer_events() != new.pointer_events()
        || old.position() != new.position()
        || old.overflow_x() != new.overflow_x()
        || old.overflow_y() != new.overflow_y()
        || old.empty_cells() != new.empty_cells()
        || changed(old.box_values(), new.box_values(), |a, b| {
            a.display != b.display
                || a.resize != b.resize
                || a.paint_containment != b.paint_containment
                || a.has_z_index.then_some(a.z_index) != b.has_z_index.then_some(b.z_index)
        })
        || changed(old.misc_layout(), new.misc_layout(), |a, b| {
            a.content_visibility != b.content_visibility
        })
        || changed(old.misc_interaction(), new.misc_interaction(), |a, b| {
            a.scrollbar_width != b.scrollbar_width || a.user_select != b.user_select
        })
        || changed(old.transform(), new.transform(), |a, b| {
            a.backface_visibility != b.backface_visibility || a.transform_style != b.transform_style
        })
        || changed(old.inherited_ui(), new.inherited_ui(), |a, b| {
            a.cursor.as_slice() != b.cursor.as_slice()
        })
        || (kind_is_svg_box(kind)
            && changed(old.inherited_svg(), new.inherited_svg(), |a, b| {
                (a.fill.kind == SVG_PAINT_NONE) != (b.fill.kind == SVG_PAINT_NONE)
                    || (a.stroke.kind == SVG_PAINT_NONE) != (b.stroke.kind == SVG_PAINT_NONE)
                    || svg_winding_rule(kind, a.fill_rule) != svg_winding_rule(kind, b.fill_rule)
            }))
}

fn property_invalidation(property: u16, old: ComputedValuesView<'_>, new: ComputedValuesView<'_>) -> StyleInvalidation {
    let old_display = old.display();
    let new_display = new.display();
    // NB: content-visibility has no effect on an element without a principal box, whose children keep their boxes.
    if property == property_id::CONTENT_VISIBILITY && old_display.is_contents() && new_display.is_contents() {
        return StyleInvalidation::default();
    }
    if property == property_id::POSITION && old.is_absolutely_positioned() != new.is_absolutely_positioned() {
        return StyleInvalidation::full();
    }
    if property == property_id::FLOAT && old.is_floating() != new.is_floating() {
        return StyleInvalidation::full();
    }
    // A multi-column container keeps the anonymous blocks that hold empty lines
    // with static position markers, as they take part in fragmentation.
    if matches!(property, property_id::COLUMN_COUNT | property_id::COLUMN_WIDTH)
        && old.establishes_multi_column_container() != new.establishes_multi_column_container()
    {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    if matches!(
        property,
        property_id::DISPLAY | property_id::FLOAT | property_id::POSITION
    ) && old_display.is_outside_and_inside()
        && new_display.is_outside_and_inside()
        && old_display.outside == new_display.outside
    {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    // An element that a single image as its content replaces generates another box than one that is not replaced, which
    // its parent's fixup and wrappers have to take in.
    if property == property_id::CONTENT && old.content_is_single_image() != new.content_is_single_image() {
        return StyleInvalidation::full();
    }
    // NB: The text of an element that combines text upright is set in anonymous inline-blocks, see
    //     crate::layout::tree_plan::TextWrapperKind::TextCombine.
    if matches!(property, property_id::TEXT_COMBINE_UPRIGHT | property_id::WRITING_MODE)
        && old.combines_text_upright() != new.combines_text_upright()
    {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    if matches!(
        property,
        property_id::APPEARANCE
            | property_id::CONTENT
            | property_id::CONTENT_VISIBILITY
            | property_id::TEXT_TRANSFORM
            | property_id::_WEBKIT_TEXT_SECURITY
    ) {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    // NB: Only the content of a pseudo-element opens or closes quotes, which spells the quotation marks its style names.
    if property == property_id::QUOTES && (old.content_opens_or_closes_quotes() || new.content_opens_or_closes_quotes())
    {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    if matches!(
        property,
        property_id::LIST_STYLE_TYPE | property_id::LIST_STYLE_IMAGE | property_id::LIST_STYLE_POSITION
    ) && (old_display.is_list_item() || new_display.is_list_item())
    {
        return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF);
    }
    if property == property_id::DISPLAY && old_display.is_none() != new_display.is_none() {
        let box_display = if old_display.is_none() {
            new_display
        } else {
            old_display
        };
        if box_display.is_outside_and_inside() {
            return StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_BOX_PRESENCE_CHANGE);
        }
    }
    if matches!(
        property,
        property_id::DISPLAY | property_id::FLOAT | property_id::POSITION
    ) {
        return StyleInvalidation::full();
    }
    // NB: Style containment scopes the counters that the descendants increment and set, which the build resolves.
    let style_containment_changed = || {
        crate::painting::style_queries::has_style_containment(old)
            != crate::painting::style_queries::has_style_containment(new)
    };
    if matches!(
        property,
        property_id::COUNTER_RESET | property_id::COUNTER_SET | property_id::COUNTER_INCREMENT
    ) || (matches!(property, property_id::CONTAIN | property_id::CONTAINER_TYPE) && style_containment_changed())
    {
        let mut result = StyleInvalidation::default();
        result.ensure_level(INVALIDATION_REBUILD_LAYOUT_TREE);
        return result;
    }

    let mut result = StyleInvalidation {
        affects_hit_testing: property_metadata::property_affects_hit_testing(property),
        cursor_changed: matches!(property, property_id::CURSOR | property_id::USER_SELECT),
        ..StyleInvalidation::default()
    };
    if matches!(property, property_id::CONTAINER_NAME | property_id::CONTAINER_TYPE) {
        result.recompute_descendants = true;
    }
    if matches!(
        property,
        property_id::BACKGROUND_ATTACHMENT
            | property_id::BACKGROUND_CLIP
            | property_id::BACKGROUND_IMAGE
            | property_id::BORDER_TOP_COLOR
            | property_id::BORDER_RIGHT_COLOR
            | property_id::BORDER_BOTTOM_COLOR
            | property_id::BORDER_LEFT_COLOR
            | property_id::COLOR
    ) && [old, new]
        .into_iter()
        .any(crate::painting::record::paint::background_resolution::has_attached_background)
    {
        result.ensure_visual_context(VISUAL_CONTEXT_REBUILD);
    }
    // The clip that `overflow: clip` gives a box's visual context reaches out by the box's overflow-clip-margin.
    if matches!(
        property,
        property_id::OVERFLOW_CLIP_MARGIN_TOP
            | property_id::OVERFLOW_CLIP_MARGIN_RIGHT
            | property_id::OVERFLOW_CLIP_MARGIN_BOTTOM
            | property_id::OVERFLOW_CLIP_MARGIN_LEFT
    ) {
        result.ensure_visual_context(VISUAL_CONTEXT_UPDATE_VALUES);
    }
    // Layout decides which borders of a table win where they collapse, and keeps the colors of those.
    let display = new.display();
    if (display.is_table_inside() || display.is_internal_table())
        && new.border_collapse() == crate::css::css_enums::border_collapse::COLLAPSE
        && (old.border_top_color() != new.border_top_color()
            || old.border_right_color() != new.border_right_color()
            || old.border_bottom_color() != new.border_bottom_color()
            || old.border_left_color() != new.border_left_color())
    {
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    if property == property_id::WHITE_SPACE_COLLAPSE {
        let collapse = crate::css::css_enums::white_space_collapse::COLLAPSE;
        result.white_space_collapse_changed =
            (old.white_space_collapse() == collapse) != (new.white_space_collapse() == collapse);
    }
    if property == property_id::TEXT_DECORATION_LINE {
        result.repaint_text_decorations = true;
    } else if matches!(
        property,
        property_id::TEXT_DECORATION_COLOR
            | property_id::TEXT_DECORATION_STYLE
            | property_id::TEXT_DECORATION_THICKNESS
            | property_id::TEXT_UNDERLINE_OFFSET
            | property_id::TEXT_UNDERLINE_POSITION
            | property_id::COLOR
    ) && (!old.text_reset().text_decoration_lines.as_slice().is_empty()
        || !new.text_reset().text_decoration_lines.as_slice().is_empty())
    {
        result.repaint_text_decorations =
            property != property_id::COLOR || old.text_decoration_color() != new.text_decoration_color();
    }
    // https://drafts.csswg.org/css-viewport/#effective-zoom
    // NB: The lengths of each descendant are zoomed by its effective zoom, which the element's zoom is part of.
    if matches!(
        property,
        property_id::DIRECTION | property_id::WRITING_MODE | property_id::ZOOM
    ) {
        result.recompute_descendants = true;
    }
    if property == property_id::VISIBILITY {
        let collapse = crate::css::css_enums::visibility::COLLAPSE;
        if (old.visibility() == collapse) != (new.visibility() == collapse) {
            result.ensure_level(INVALIDATION_RELAYOUT);
        }
        let visible = crate::css::css_enums::visibility::VISIBLE;
        // https://drafts.csswg.org/css-anchor-position-1/#valdef-position-visibility-anchor-visible
        // NB: A box whose default anchor box is invisible is hidden as it is laid out, so it is laid out again as an
        //     anchor becomes visible or invisible.
        if (old.visibility() == visible) != (new.visibility() == visible)
            && (!old.anchor().anchor_names.as_slice().is_empty() || !new.anchor().anchor_names.as_slice().is_empty())
        {
            result.ensure_level(INVALIDATION_RELAYOUT);
        }
        // Only a visible box has its backdrop filtered.
        if (old.visibility() == visible) != (new.visibility() == visible)
            && (old.effects().backdrop_filter.operations.length != 0
                || new.effects().backdrop_filter.operations.length != 0)
        {
            result.ensure_visual_context(VISUAL_CONTEXT_UPDATE_VALUES);
        }
        result.ensure_level(INVALIDATION_REPAINT);
    } else if property_metadata::property_affects_layout(property) {
        result.ensure_level(INVALIDATION_RELAYOUT);
    } else if matches!(
        property,
        property_id::BORDER_TOP_LEFT_RADIUS
            | property_id::BORDER_TOP_RIGHT_RADIUS
            | property_id::BORDER_BOTTOM_RIGHT_RADIUS
            | property_id::BORDER_BOTTOM_LEFT_RADIUS
            | property_id::BORDER_SHAPE
    ) && (has_float_shape(old) || has_float_shape(new))
    {
        // https://drafts.csswg.org/css-shapes-1/#shapes-from-box-values
        // NB: The corners of the float area of a float whose shape-outside is a box take the box's border-radius, so
        //     the line boxes beside the float are laid out again.
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    // https://drafts.csswg.org/css-shapes-1/#shapes-from-image
    // NB: The float area of a float whose shape-outside is a gradient follows the colors of the gradient, which may be
    //     currentcolor or depend on the color scheme, so the line boxes beside the float are laid out again.
    if matches!(property, property_id::COLOR | property_id::COLOR_SCHEME)
        && (crate::css::computed_values::has_gradient_float_shape(old)
            || crate::css::computed_values::has_gradient_float_shape(new))
    {
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    if property_metadata::property_affects_scrollable_overflow(property)
        || property_metadata::property_may_resnap_scroll_container(property)
    {
        result.resnap_scroll_container = true;
    }
    // A snap area is identified by its element when the visual context tree is built, so a box
    // that becomes or stops being one has its identity resolved again.
    if property == property_id::SCROLL_SNAP_ALIGN && old.has_scroll_snap_alignment() != new.has_scroll_snap_alignment()
    {
        result.ensure_visual_context(VISUAL_CONTEXT_UPDATE_VALUES);
    }
    // A scroll container that keeps its scrolls has a scroll node of its own, so a box that starts or stops keeping
    // them has its visual context nodes built again.
    if matches!(
        property,
        property_id::OVERSCROLL_BEHAVIOR_X | property_id::OVERSCROLL_BEHAVIOR_Y
    ) {
        use crate::css::css_enums::overscroll_behavior::{AUTO, CHAIN};
        let chains = |value: u8| value == AUTO || value == CHAIN;
        let old_values = old.misc_interaction();
        let new_values = new.misc_interaction();
        if chains(old_values.overscroll_behavior_x) != chains(new_values.overscroll_behavior_x)
            || chains(old_values.overscroll_behavior_y) != chains(new_values.overscroll_behavior_y)
        {
            result.ensure_visual_context(VISUAL_CONTEXT_REBUILD);
        }
    }
    // 'order' and 'z-index' can change stacking order without changing which boxes establish stacking contexts.
    let stacking_input_changed = property_metadata::property_affects_stacking_context(property)
        && (matches!(property, property_id::ORDER | property_id::Z_INDEX)
            || value_creates_stacking_context(property, old) != value_creates_stacking_context(property, new));
    if stacking_input_changed
        && !(will_change_covers_property(property, old) && will_change_covers_property(property, new))
    {
        result.rebuild_stacking_context = true;
        result.ensure_level(INVALIDATION_REPAINT);
    }
    if new.transform().transform_style == crate::css::css_enums::transform_style::PRESERVE_3D
        && has_transform_style_grouping_property(old) != has_transform_style_grouping_property(new)
    {
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    let mut needs_repaint = true;
    if property_metadata::property_affects_accumulated_visual_contexts(property) {
        let value_only = matches!(
            property,
            property_id::TRANSFORM_ORIGIN | property_id::TRANSFORM_BOX | property_id::PERSPECTIVE_ORIGIN
        ) || (matches!(
            property,
            property_id::TRANSFORM
                | property_id::TRANSLATE
                | property_id::ROTATE
                | property_id::SCALE
                | property_id::OPACITY
                | property_id::FILTER
                | property_id::BACKDROP_FILTER
                | property_id::MIX_BLEND_MODE
                | property_id::PERSPECTIVE
        ) && ((value_creates_stacking_context(property, old)
            && value_creates_stacking_context(property, new))
            || (will_change_promotes_visual_context_node(property, old)
                && will_change_promotes_visual_context_node(property, new))));
        result.ensure_visual_context(if value_only {
            VISUAL_CONTEXT_UPDATE_VALUES
        } else {
            VISUAL_CONTEXT_REBUILD
        });
        let alters_hit_test_items = accumulated_visual_context_change_alters_hit_test_items(property, old, new);
        result.affects_hit_testing |= alters_hit_test_items;
        if !alters_hit_test_items
            && !accumulated_visual_context_property_always_requires_repaint(property)
            && result.level < INVALIDATION_REPAINT
            && !result.recompute_descendants
        {
            needs_repaint = false;
        }
    }
    // A will-change hint can keep a stacking context in place while the backgrounds we sample change.
    result.background_visibility_changed = stacking_input_changed
        // The table decides whether borders collapse, even if a cell overrides "border-collapse".
        || (!std::ptr::eq(old.border(), new.border())
            && (new_display.is_table_inside() || new_display.is_table_cell())
            && (old.border_top_width() != new.border_top_width()
                || old.border_right_width() != new.border_right_width()
                || old.border_bottom_width() != new.border_bottom_width()
                || old.border_left_width() != new.border_left_width()))
        || match property {
            property_id::COLOR => old.background_color() != new.background_color(),
            property_id::OFFSET_PATH => old.transform().has_offset_path != new.transform().has_offset_path,
            property_id::_WEBKIT_BOX_ORDINAL_GROUP
            | property_id::BACKGROUND_COLOR
            | property_id::BACKGROUND_IMAGE
            | property_id::BACKGROUND_CLIP
            | property_id::VISIBILITY
            | property_id::CLIP
            | property_id::COLOR_SCHEME
            | property_id::WILL_CHANGE
            | property_id::CONTAIN
            | property_id::CONTAINER_TYPE
            | property_id::OVERFLOW_X
            | property_id::OVERFLOW_Y
            | property_id::OVERFLOW_CLIP_MARGIN_TOP
            | property_id::OVERFLOW_CLIP_MARGIN_RIGHT
            | property_id::OVERFLOW_CLIP_MARGIN_BOTTOM
            | property_id::OVERFLOW_CLIP_MARGIN_LEFT
            | property_id::BORDER_TOP_LEFT_RADIUS
            | property_id::BORDER_TOP_RIGHT_RADIUS
            | property_id::BORDER_BOTTOM_RIGHT_RADIUS
            | property_id::BORDER_BOTTOM_LEFT_RADIUS
            | property_id::BORDER_SHAPE => true,
            _ => false,
        };
    if needs_repaint || result.affects_hit_testing {
        result.ensure_level(INVALIDATION_REPAINT);
    }
    result
}

/// Whether `old` and `new`, the operations of one filter value, bake different colors.
fn filter_colors_differ(old: &ComputedFilter, new: &ComputedFilter) -> bool {
    let (old, new) = (old.operations.as_slice(), new.operations.as_slice());
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .any(|(old, new)| old.shadow_color != new.shadow_color)
}

/// What a move from `old` to `new` damages through the filters that bake the element's color: a filter stays the same
/// value as that color moves, so no comparison of values finds it, and the visual context holding it would keep painting
/// the old color.
fn baked_filter_color_damage(old: ComputedValuesView<'_>, new: ComputedValuesView<'_>) -> StyleInvalidation {
    let (old_effects, new_effects) = (old.effects(), new.effects());
    let mut damage = StyleInvalidation::default();
    if filter_colors_differ(&old_effects.filter, &new_effects.filter) {
        damage.merge(property_invalidation(property_id::FILTER, old, new));
    }
    if filter_colors_differ(&old_effects.backdrop_filter, &new_effects.backdrop_filter) {
        damage.merge(property_invalidation(property_id::BACKDROP_FILTER, old, new));
    }
    damage
}

/// The value of `property` in the record viewed by `view`, whose longhands are `longhands`, with
/// the view's animated values over them.
fn effective_value<'a>(
    view: &super::computed::StyleRecordView<'a>,
    longhands: ViewLonghands<'a>,
    property: u16,
) -> Option<&'a StyleValueData> {
    if let Some(entry) = view.animated_overlay.and_then(|overlay| overlay.get(property))
        && overlay_wins(entry, longhands.is_important(property))
    {
        return Some(entry.value.data());
    }
    longhands.value(property)
}

/// The records agree on writing mode and direction, so a change to an animated physical
/// property can affect only its logical alias in that flow.
fn include_animated_aliases(
    mask: &mut LonghandMask,
    properties: impl Iterator<Item = u16>,
    writing_mode: u8,
    direction: u8,
) {
    for property in properties {
        let alias = crate::css::style_compute::map_physical_to_logical_alias(property, writing_mode, direction);
        if alias != property {
            let index = usize::from(alias - FIRST_LONGHAND_PROPERTY_ID);
            mask[index / 64] |= 1 << (index % 64);
        }
    }
}

/// The indices of the longhands whose bits are set in `words`, one bit per longhand from the first.
fn longhand_indices(words: LonghandMask) -> impl Iterator<Item = usize> {
    words
        .into_iter()
        .enumerate()
        .flat_map(|(word_index, mut word)| {
            std::iter::from_fn(move || {
                let bit = word.trailing_zeros() as usize;
                (word != 0).then(|| {
                    word &= word - 1;
                    word_index * 64 + bit
                })
            })
        })
        .take_while(|&index| index < NUMBER_OF_LONGHAND_PROPERTIES)
}

fn same_value(first: Option<&StyleValueData>, second: Option<&StyleValueData>) -> bool {
    match (first, second) {
        (Some(first), Some(second)) => std::ptr::eq(first, second) || first == second,
        (None, None) => true,
        _ => false,
    }
}

/// The value of `property` in the record whose longhands `longhands` are, with `overlay` over it in place of the
/// record's own.
fn effective_value_with_overlay<'a>(
    longhands: ViewLonghands<'a>,
    overlay: Option<&'a AnimatedOverlay>,
    property: u16,
) -> Option<&'a StyleValueData> {
    longhands
        .overlay_value(overlay, property)
        .or_else(|| longhands.handle(property))
        .map(RetainedStyleValueData::data)
}

fn animation_overlay_properties<'a>(
    old_overlay: Option<&'a AnimatedOverlay>,
    new_overlay: Option<&'a AnimatedOverlay>,
) -> impl Iterator<Item = u16> + 'a {
    old_overlay
        .into_iter()
        .flat_map(AnimatedOverlay::entries)
        .map(|entry| entry.property)
        .chain(
            new_overlay
                .into_iter()
                .flat_map(AnimatedOverlay::entries)
                .filter(move |entry| old_overlay.is_none_or(|overlay| overlay.get(entry.property).is_none()))
                .map(|entry| entry.property),
        )
}

fn animation_value_changed(
    longhands: ViewLonghands<'_>,
    old_overlay: Option<&AnimatedOverlay>,
    new_overlay: Option<&AnimatedOverlay>,
    property: u16,
) -> bool {
    let old = effective_value_with_overlay(longhands, old_overlay, property);
    let new = effective_value_with_overlay(longhands, new_overlay, property);
    old.map(std::ptr::from_ref) != new.map(std::ptr::from_ref) && old != new
}

/// Whether replacing the record's `old_overlay` with `new_overlay` changes effective CSS values or the additional
/// properties to treat as included in will-change.
pub(crate) fn animation_overlay_changed(
    longhands: ViewLonghands<'_>,
    old_overlay: Option<&AnimatedOverlay>,
    new_overlay: Option<&AnimatedOverlay>,
) -> bool {
    if old_overlay.map_or(&[][..], |overlay| overlay.implicit_will_change.as_slice())
        != new_overlay.map_or(&[][..], |overlay| overlay.implicit_will_change.as_slice())
    {
        return true;
    }

    // NB: Whether an animation gives an element its font size matters beyond the value: a monospace element below it
    //     goes on from that size rather than from what the font-size cascade decides.
    let animates_font_size =
        |overlay: Option<&AnimatedOverlay>| longhands.overlay_value(overlay, property_id::FONT_SIZE).is_some();
    if animates_font_size(old_overlay) != animates_font_size(new_overlay) {
        return true;
    }

    animation_overlay_properties(old_overlay, new_overlay)
        .any(|property| animation_value_changed(longhands, old_overlay, new_overlay, property))
}

impl RetainedState {
    pub(crate) fn compare_animation_overlay(
        &self,
        old_record: StyleRecordView<'_>,
        animated_overlay: *const AnimatedOverlay,
        payloads: &crate::css::computed_values::StyleGroups,
        is_document_element: bool,
        is_svg_graphics_element: bool,
    ) -> FfiAnimationInvalidation {
        let longhands = old_record.longhands();
        let old_overlay = old_record.animated_overlay;
        let new_overlay = unsafe { animated_overlay.as_ref() };
        let old_values = ComputedValuesView::of(old_record.payloads);
        let new_values = ComputedValuesView::of(payloads);
        let mut ffi_result = FfiAnimationInvalidation::default();
        let mut invalidation = StyleInvalidation::default();
        let mut text_decoration_line_animated = false;

        if old_values.misc_interaction().implicit_will_change != new_values.misc_interaction().implicit_will_change {
            invalidation.merge(property_invalidation(property_id::WILL_CHANGE, old_values, new_values));
        }

        for property in animation_overlay_properties(old_overlay, new_overlay) {
            if !animation_value_changed(longhands, old_overlay, new_overlay, property) {
                continue;
            }
            if matches!(
                property,
                property_id::DIRECTION
                    | property_id::DISPLAY
                    | property_id::FLOAT
                    | property_id::OVERFLOW_X
                    | property_id::OVERFLOW_Y
                    | property_id::POSITION
                    | property_id::TEXT_ALIGN
            ) {
                ffi_result.requires_base_style_recomputation = true;
            }
            if property_metadata::property_is_inherited(property) {
                ffi_result.requires_layout_node_style_application = true;
            }
            if matches!(
                property,
                property_id::BACKGROUND_IMAGE
                    | property_id::BORDER_IMAGE_SOURCE
                    | property_id::MASK_IMAGE
                    | property_id::MASK_BORDER_SOURCE
                    | property_id::LIST_STYLE_IMAGE
                    | property_id::CURSOR
            ) {
                ffi_result.requires_style_resource_update = true;
            }

            let mut property_damage = property_invalidation(property, old_values, new_values);
            if property == property_id::BACKGROUND_COLOR && is_document_element {
                property_damage.ensure_visual_context(VISUAL_CONTEXT_REBUILD);
            }
            if !property_damage.is_none() && property_metadata::property_is_inherited(property) {
                match property_metadata::property_style_group_index(property) {
                    Some(group) if group < 7 => property_damage.inherited_groups |= 1 << group,
                    _ => property_damage.inherited_groups = ALL_INHERITED_STYLE_GROUPS,
                }
            }
            if property == property_id::TEXT_DECORATION_LINE {
                text_decoration_line_animated = true;
            }
            invalidation.merge(property_damage);
        }
        invalidation.merge(baked_filter_color_damage(old_values, new_values));

        // Animated properties other than text-decoration-line cannot make an undecorated box decorated.
        if invalidation.repaint_text_decorations
            && !text_decoration_line_animated
            && old_values.text_reset().text_decoration_lines.as_slice().is_empty()
        {
            invalidation.repaint_text_decorations = false;
        }
        // The layout of SVG text places its text decoration lines along with its glyphs, so a sample that moves the
        // lines has to reach it.
        if is_svg_graphics_element && invalidation.repaint_text_decorations {
            invalidation.ensure_level(INVALIDATION_RELAYOUT);
        }
        ffi_result.invalidation = invalidation.pack();
        ffi_result
    }

    /// Whether a sample of `node`'s animations, `animated_overlay` with the groups `payloads`, shown over
    /// `old_style_record`, the record the host installed for the element, changes only what the element's box paints
    /// and lays out: no layout tree, stacking context, visual context, scroll snap or text decoration of descendants.
    pub(crate) fn animation_sample_stays_in_its_box(
        &self,
        node: StyleNodeID,
        old_record: StyleRecordView<'_>,
        animated_overlay: &AnimatedOverlay,
        payloads: &crate::css::computed_values::StyleGroups,
        bounds: SampleBounds,
    ) -> bool {
        let is_document_element =
            self.projection.adjustment_facts(node) & element_adjustment_fact::IS_DOCUMENT_ELEMENT != 0;
        let invalidation = StyleInvalidation::unpack(
            self.compare_animation_overlay(
                old_record,
                animated_overlay,
                payloads,
                is_document_element,
                self.is_svg_graphics_element(node),
            )
            .invalidation,
        );
        let SampleBounds {
            scroll_snaps,
            subtree_follows,
        } = bounds;
        invalidation.stays_in_its_box_and_visual_contexts(scroll_snaps)
            || (subtree_follows
                && StyleInvalidation {
                    repaint_text_decorations: false,
                    ..invalidation
                }
                .stays_in_its_box_and_visual_contexts(scroll_snaps))
    }

    /// Whether moving `node` from `old_style_record`, the record the host installed for the element, to
    /// `new_style_record` changes only what the element's box paints and lays out, as a sample that stays in its box
    /// does, and nothing an element child inherits.
    pub(crate) fn restyle_stays_in_its_box(
        &mut self,
        node: StyleNodeID,
        old_style_record: u64,
        new_style_record: u64,
    ) -> bool {
        let invalidation =
            StyleInvalidation::unpack(self.element_record_damage(node, false, old_style_record, new_style_record));
        invalidation.stays_in_its_box()
            && !invalidation.recompute_descendants
            && ((invalidation.inherited_groups == 0 && !invalidation.non_inherited_inheritance_source)
                || self.projection.first_element_child(node).is_none())
    }

    /// What moving a box from the record `old_style_record` to `new_style_record` damages, of `properties` and the
    /// filters that bake the element's color alone, read from the records' payloads: a sample of animations over a
    /// record keeps the record's longhand table, and holds the values it animates only in its payloads.
    pub(crate) fn sampled_properties_damage(
        &self,
        old_style_record: u64,
        new_style_record: u64,
        properties: &[u16],
    ) -> u32 {
        if properties.is_empty() || old_style_record == new_style_record {
            return 0;
        }
        let (Some(old_record), Some(new_record)) = (
            self.computed_group_sets.style_record_view(old_style_record),
            self.computed_group_sets.style_record_view(new_style_record),
        ) else {
            return unreadable_record_damage();
        };
        let old_values = ComputedValuesView::of(old_record.payloads);
        let new_values = ComputedValuesView::of(new_record.payloads);
        let mut result = StyleInvalidation::default();
        for &property in properties {
            result.merge(property_invalidation(property, old_values, new_values));
        }
        result.merge(baked_filter_color_damage(old_values, new_values));
        result.pack()
    }

    pub(crate) fn is_svg_graphics_element(&self, node: StyleNodeID) -> bool {
        self.projection.adjustment_facts(node) & element_adjustment_fact::IS_SVG_GRAPHICS_ELEMENT != 0
    }

    /// The facts of `node` that what moving it, or one of its pseudo-elements, between records
    /// damages depends on.
    pub(crate) fn element_damage_facts(&self, node: StyleNodeID, is_pseudo_element: bool) -> ElementDamageFacts {
        let is_svg_graphics_element =
            self.projection.adjustment_facts(node) & element_adjustment_fact::IS_SVG_GRAPHICS_ELEMENT != 0;
        ElementDamageFacts {
            is_pseudo_element,
            is_svg_graphics_element,
            folds_transform_into_layout: is_svg_graphics_element
                && self.element_folds_transform_into_svg_container_layout(node),
            propagates_overflow_to_viewport: !is_pseudo_element && self.element_propagates_overflow_to_viewport(node),
            is_field_set: !is_pseudo_element && self.element_box_kind(node) == ElementBoxKind::FieldSet,
            verifies_reads: self.process_style.verifies_reads,
        }
    }

    /// What moving `node`, or one of its pseudo-elements, from one installed record to another
    /// damages, read from the two records and the facts the engine holds of the element and its
    /// place in the tree.
    pub(crate) fn element_record_damage(
        &mut self,
        node: StyleNodeID,
        is_pseudo_element: bool,
        old_style_record: u64,
        new_style_record: u64,
    ) -> u32 {
        let facts = self.element_damage_facts(node, is_pseudo_element);
        let sets = &self.computed_group_sets;
        let (Some(old), Some(new)) = (
            sets.style_record_view(old_style_record),
            sets.style_record_view(new_style_record),
        ) else {
            return unreadable_record_damage();
        };
        element_record_damage_of_views(facts, RecordMove { old, new })
    }

    /// What moving an element with `facts` from its installed record to `new` damages.
    pub(super) fn element_record_damage_to(
        &self,
        facts: ElementDamageFacts,
        old_style_record: super::computed::FinalStyleRecordID,
        new: &std::sync::Arc<super::pipeline::Record>,
    ) -> u32 {
        let Some(old) = self.computed_group_sets.style_record_view(old_style_record.raw()) else {
            return unreadable_record_damage();
        };
        let new = new.view();
        element_record_damage_of_views(facts, RecordMove { old, new })
    }

    /// What moving `node`'s pseudo-element of `pseudo_kind` from one installed record to another
    /// damages. Either record can be absent (zero): the pseudo-element's box then appears or goes
    /// away. The originating element holds `originating_style_record`.
    pub(crate) fn pseudo_element_record_damage(
        &mut self,
        node: StyleNodeID,
        pseudo_kind: u8,
        old_style_record: u64,
        new_style_record: u64,
        originating_style_record: u64,
        counter_styles_changed: bool,
    ) -> u32 {
        if old_style_record == new_style_record {
            return 0;
        }
        // NB: Highlight pseudo-elements do not generate boxes or affect layout.
        if super::publication::pseudo_kind::is_highlight(pseudo_kind) {
            return StyleInvalidation {
                level: INVALIDATION_REPAINT,
                repaint_highlights: true,
                any_computed_value_changed: true,
                ..StyleInvalidation::default()
            }
            .pack();
        }
        let facts = self.element_damage_facts(node, true);
        let sets = &self.computed_group_sets;
        // A zero record is an absent one; a nonzero record the engine cannot read is none at all.
        let view = |record: u64| match record {
            0 => Some(None),
            record => sets.style_record_view(record).map(Some),
        };
        let (Some(old), Some(new), Some(Some(originating))) = (
            view(old_style_record),
            view(new_style_record),
            view(originating_style_record),
        ) else {
            return unreadable_record_damage();
        };
        pseudo_element_record_damage_of_views(
            facts,
            pseudo_kind,
            PseudoElementRecordMove { old, new },
            originating,
            counter_styles_changed,
        )
    }

    // SVG container layout unions each child's bounding box mapped by the child's own transform. An
    // outermost <svg> is laid out by its CSS parent (as is one re-rooted by foreignObject), so its
    // own transform stays paint-only like any CSS box.
    fn element_folds_transform_into_svg_container_layout(&self, node: StyleNodeID) -> bool {
        let Some(parent) = self.projection.parent(node) else {
            return false;
        };
        let parent_facts = self.projection.adjustment_facts(parent);
        parent_facts & element_adjustment_fact::IS_SVG_ELEMENT != 0
            && parent_facts & element_adjustment_fact::IS_SVG_FOREIGN_OBJECT_ELEMENT == 0
    }

    // https://drafts.csswg.org/css-overflow-3/#overflow-propagation
    // The root element and, for an HTML <html> root, its first <body> child are the elements whose
    // overflow every full layout pass reads for viewport propagation.
    fn element_propagates_overflow_to_viewport(&self, node: StyleNodeID) -> bool {
        let facts = |node: StyleNodeID| self.projection.adjustment_facts(node);
        if facts(node) & element_adjustment_fact::IS_DOCUMENT_ELEMENT != 0 {
            return true;
        }
        if facts(node) & element_adjustment_fact::IS_HTML_BODY_ELEMENT == 0 {
            return false;
        }
        let Some(parent) = self.projection.parent(node) else {
            return false;
        };
        let root_facts = element_adjustment_fact::IS_DOCUMENT_ELEMENT | element_adjustment_fact::IS_HTML_HTML_ELEMENT;
        if facts(parent) & root_facts != root_facts {
            return false;
        }
        let mut child = self.projection.first_element_child(parent);
        while let Some(candidate) = child {
            if facts(candidate) & element_adjustment_fact::IS_HTML_BODY_ELEMENT != 0 {
                return candidate == node;
            }
            child = self.projection.next_element_sibling(candidate);
        }
        false
    }
}

/// What moving between the records of `record_move` damages, for an element with the given facts.
fn compare_record_views(
    record_move: RecordMove<'_>,
    font_lists_equal: bool,
    element_folds_transform_into_layout: bool,
    element_propagates_overflow_to_viewport: bool,
    verifies_reads: bool,
) -> u32 {
    let (old_longhands, new_longhands) = (record_move.old.longhands(), record_move.new.longhands());
    let packed = record_move_damage(
        record_move,
        [old_longhands, new_longhands],
        font_lists_equal,
        element_folds_transform_into_layout,
        element_propagates_overflow_to_viewport,
    )
    .pack();
    // The damage takes the longhands of the groups both records share as unmoved: each of them
    // must read the very same value from both records.
    if verifies_reads {
        let shared = old_longhands.shared_with(new_longhands);
        if (crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID
            ..=crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID)
            .any(|property| {
                shared.holds(property)
                    && old_longhands.handle(property).map(RetainedStyleValueData::pointer)
                        != new_longhands.handle(property).map(RetainedStyleValueData::pointer)
            })
        {
            ak::warnln!("the engine records that share a group read different values of a longhand it holds");
            std::process::abort();
        }
    }
    packed
}

/// What moving between the records of `record_move`, whose longhands are `longhands`, damages.
fn record_move_damage(
    record_move: RecordMove<'_>,
    [old_table, new_table]: [ViewLonghands<'_>; 2],
    font_lists_equal: bool,
    element_folds_transform_into_layout: bool,
    element_propagates_overflow_to_viewport: bool,
) -> StyleInvalidation {
    let old_record = record_move.old;
    let new_record = record_move.new;
    let old_values = record_move.old.computed_values();
    let new_values = record_move.new.computed_values();

    // A view without an animated overlay reads the payloads of its base record. Comparing
    // them can't tell us anything more once we know whether the records are the same.
    let can_skip = old_table.same_record_as(new_table)
        && font_lists_equal
        && old_record.animated_overlay.is_none()
        && new_record.animated_overlay.is_none();
    debug_assert!(!can_skip || std::ptr::eq(old_record.payloads, new_record.payloads));
    let mut result = StyleInvalidation::default();
    if !font_lists_equal
        || ((old_values.continue_() != crate::css::css_enums::continue_value::AUTO
            || new_values.continue_() != crate::css::css_enums::continue_value::AUTO)
            && old_values.display_before_box_type_transformation()
                != new_values.display_before_box_type_transformation())
    {
        result.any_computed_value_changed = true;
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    // Which margins the user agent's style sheet sets decides which margins a quirks-mode body or table cell
    // ignores, which no longhand's value says.
    if old_values.user_agent_margin_sides() != new_values.user_agent_margin_sides() {
        result.any_computed_value_changed = true;
        result.ensure_level(INVALIDATION_RELAYOUT);
    }
    if old_values.native_appearance_disabled() != new_values.native_appearance_disabled() {
        result.any_computed_value_changed = true;
        result.background_visibility_changed = true;
        result.ensure_level(INVALIDATION_REPAINT);
    }
    if !can_skip {
        if old_values.misc_interaction().implicit_will_change != new_values.misc_interaction().implicit_will_change {
            result.merge(property_invalidation(property_id::WILL_CHANGE, old_values, new_values));
        }
        // Equal resolved values can still inherit differently: currentcolor and an RGB color
        // may paint the same here, but resolve to different colors in an inheriting child.
        if !old_record.record.has_identical_inheritance_sources(new_record.record) {
            for (property, _) in old_table
                .inheritance_dependent_values()
                .chain(new_table.inheritance_dependent_values())
            {
                let (old, new) = (
                    old_table.inheritance_dependent_value(property),
                    new_table.inheritance_dependent_value(property),
                );
                // NB: Equal resolved colors can retain specified values that inherit differently.
                if old.map(RetainedStyleValueData::pointer) == new.map(RetainedStyleValueData::pointer)
                    || old.map(RetainedStyleValueData::data) == new.map(RetainedStyleValueData::data)
                {
                    continue;
                }
                result.any_computed_value_changed = true;
                if property_metadata::property_is_inherited(property) {
                    match property_metadata::property_style_group_index(property) {
                        Some(group) if group < 7 => result.inherited_groups |= 1 << group,
                        _ => result.inherited_groups = ALL_INHERITED_STYLE_GROUPS,
                    }
                } else {
                    result.non_inherited_inheritance_source = true;
                }
            }
        }
        let old_writing_mode = old_values.writing_mode();
        let old_direction = old_values.direction();
        let new_writing_mode = new_values.writing_mode();
        let new_direction = new_values.direction();
        // A longhand whose value both records hold in a group they share computes the same in
        // both, which only an animated value or a writing mode mapping it elsewhere would change.
        let shared = (old_writing_mode == new_writing_mode && old_direction == new_direction)
            .then(|| old_table.shared_with(new_table));
        let old_overlay = old_record.animated_overlay;
        let new_overlay = new_record.animated_overlay;
        // OPTIMIZATION: An animated value only changes the longhand its overlay entry names, so the shared groups
        //               still compute the same in both records apart from the longhands either overlay holds.
        let animated_properties = old_overlay
            .into_iter()
            .chain(new_overlay)
            .flat_map(|overlay| overlay.entries())
            .map(|entry| entry.property);
        let mut animated = longhand_mask(animated_properties.clone());
        let to_compare = shared.map_or(
            [u64::MAX; crate::css::property_metadata::LONGHAND_WORD_COUNT],
            |shared| {
                let mut compare = shared.longhands_to_compare(animated);
                include_animated_aliases(&mut compare, animated_properties, old_writing_mode, old_direction);
                compare
            },
        );
        for index in longhand_indices(to_compare) {
            let property = FIRST_LONGHAND_PROPERTY_ID + index as u16;
            let (old_physical, new_physical) = if property_metadata::longhand_is_logical_alias(property) {
                use crate::css::style_compute::map_logical_alias_to_physical;
                (
                    map_logical_alias_to_physical(property, old_writing_mode, old_direction),
                    map_logical_alias_to_physical(property, new_writing_mode, new_direction),
                )
            } else {
                (property, property)
            };
            let old_value = effective_value(&old_record, old_table, old_physical);
            let new_value = effective_value(&new_record, new_table, new_physical);
            if same_value(old_value, new_value) {
                continue;
            }
            // Only the animated longhands whose effective values stayed the same
            // still need their underlying values compared below.
            animated[index / 64] &= !(1 << (index % 64));
            result.any_computed_value_changed = true;
            if property_metadata::property_is_inherited(property) {
                match property_metadata::property_style_group_index(new_physical) {
                    Some(group) if group < 7 => result.inherited_groups |= 1 << group,
                    _ => result.inherited_groups = ALL_INHERITED_STYLE_GROUPS,
                }
            }
            let mut invalidation = if element_propagates_overflow_to_viewport
                && matches!(property, property_id::OVERFLOW_X | property_id::OVERFLOW_Y)
            {
                viewport_propagated_overflow_invalidation()
            } else {
                property_invalidation(property, old_values, new_values)
            };
            if element_folds_transform_into_layout
                && matches!(
                    property,
                    property_id::TRANSFORM | property_id::TRANSLATE | property_id::ROTATE | property_id::SCALE
                )
            {
                invalidation.ensure_level(INVALIDATION_RELAYOUT);
            }
            result.merge(invalidation);
        }
        result.merge(baked_filter_color_damage(old_values, new_values));
        if old_overlay.is_some() || new_overlay.is_some() {
            for index in longhand_indices(animated) {
                let property = FIRST_LONGHAND_PROPERTY_ID + index as u16;
                let old_physical =
                    crate::css::style_compute::map_logical_alias_to_physical(property, old_writing_mode, old_direction);
                let new_physical =
                    crate::css::style_compute::map_logical_alias_to_physical(property, new_writing_mode, new_direction);
                if same_value(old_table.value(old_physical), new_table.value(new_physical)) {
                    continue;
                }
                result.any_computed_value_changed = true;
                if !property_metadata::property_is_inherited(property) {
                    result.non_inherited_inheritance_source = true;
                } else {
                    match property_metadata::property_style_group_index(new_physical) {
                        Some(group) if group < 7 => result.inherited_groups |= 1 << group,
                        _ => result.inherited_groups = ALL_INHERITED_STYLE_GROUPS,
                    }
                }
            }
        }
    }
    result
}

/// What moving an element, or one of its pseudo-elements, with `facts` between the records of
/// `record_move` damages. What the element's box was built with is left to the host: the counter
/// styles it resolved.
pub(crate) fn element_record_damage_of_views(facts: ElementDamageFacts, record_move: RecordMove<'_>) -> u32 {
    let old_values = record_move.old.computed_values();
    let new_values = record_move.new.computed_values();
    let stroke_uses_current_color = |values: ComputedValuesView<'_>| {
        let stroke = &values.inherited_svg().stroke;
        stroke.kind != SVG_PAINT_NONE && stroke.color.is_current_color
    };
    // The table fixup algorithm needs an authored box's display from before box type
    // transformation. A flex or grid item can therefore keep the same blockified display
    // while changing whether it needs anonymous table wrappers.
    let is_table_fixup_child = |values: ComputedValuesView<'_>| {
        let display = values.display_before_box_type_transformation();
        display.is_table_row_group()
            || display.is_table_header_group()
            || display.is_table_footer_group()
            || display.is_table_column_group()
            || display.is_table_caption()
    };
    // An absolutely positioned box takes its static position from where its display before box type transformation
    // would have placed it, so it can keep the same blockified display and still belong elsewhere among its siblings.
    let is_inline_level_absolutely_positioned = |values: ComputedValuesView<'_>| {
        values.is_absolutely_positioned() && values.display_before_box_type_transformation().is_inline_outside()
    };
    let font_lists_equal = old_values.font().font_cascade_resolves_like(new_values.font());
    let color_changed = old_values.inherited_text().color != new_values.inherited_text().color;
    let stroke_uses_current_color = stroke_uses_current_color(old_values) || stroke_uses_current_color(new_values);
    let table_fixup_child_changed = is_table_fixup_child(old_values) != is_table_fixup_child(new_values);
    let inline_level_absolutely_positioned_changed =
        is_inline_level_absolutely_positioned(old_values) != is_inline_level_absolutely_positioned(new_values);
    let overflow_changed =
        old_values.overflow_x() != new_values.overflow_x() || old_values.overflow_y() != new_values.overflow_y();
    let packed = compare_record_views(
        record_move,
        font_lists_equal,
        facts.folds_transform_into_layout,
        facts.propagates_overflow_to_viewport,
        facts.verifies_reads,
    );
    let mut damage = StyleInvalidation::unpack(packed);
    // Fieldsets with a rendered legend or flex or grid contents transfer overflow, and their flex or grid container
    // properties, to an anonymous content box during tree construction. Rebuild to refresh both boxes' overrides.
    let fieldset_content_box_properties_changed = facts.is_field_set && {
        let old = old_values.misc_interaction();
        let new = new_values.misc_interaction();
        overflow_changed
            || old.overscroll_behavior_x != new.overscroll_behavior_x
            || old.overscroll_behavior_y != new.overscroll_behavior_y
            || old.scrollbar_width != new.scrollbar_width
            || old.scroll_snap_axis != new.scroll_snap_axis
            || old.scroll_snap_strictness != new.scroll_snap_strictness
            || old.scroll_padding != new.scroll_padding
            || old_values.alignment() != new_values.alignment()
            || old_values.grid_values() != new_values.grid_values()
            || old_values.grid_auto_flow_row() != new_values.grid_auto_flow_row()
            || old_values.grid_auto_flow_dense() != new_values.grid_auto_flow_dense()
    };
    if fieldset_content_box_properties_changed {
        damage.merge(StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF));
    }
    // An SVG currentColor stroke stores its resolved color alongside the fact that it came from
    // currentColor. A color-only change can therefore alter the visible stroke width and the SVG
    // container bounds without changing the stroke longhand itself.
    if facts.is_svg_graphics_element && color_changed && stroke_uses_current_color {
        damage.ensure_level(INVALIDATION_RELAYOUT);
    }
    // The layout of SVG text places its text decoration lines along with its glyphs, so a change to the lines has to
    // reach it.
    if facts.is_svg_graphics_element && damage.repaint_text_decorations {
        damage.ensure_level(INVALIDATION_RELAYOUT);
    }
    // Generated pseudo-element boxes are anonymous, so table fixup uses their adjusted display
    // instead.
    if !facts.is_pseudo_element && (table_fixup_child_changed || inline_level_absolutely_positioned_changed) {
        damage.any_computed_value_changed = true;
        damage.merge(StyleInvalidation::full());
    }
    // NB: An element that leaves `display: none` has no box to build again, so whatever else changed along with its
    //     display, its box appears: its layout parent takes the box in as a change of its child list, as it takes in
    //     the box of an inserted element. And the host tells an element whose box appears from one just inserted,
    //     whose insertion already asked for its box, by this root.
    if !facts.is_pseudo_element
        && damage.level >= INVALIDATION_REBUILD_LAYOUT_TREE
        && old_values.display().is_none()
        && !new_values.display().is_none()
    {
        damage.rebuild_root = REBUILD_ROOT_BOX_PRESENCE_CHANGE;
    }
    damage.pack()
}

/// What moving the pseudo-element of `pseudo_kind` of an element with `facts` between the records
/// of `record_move` damages. The originating element holds `originating`, which decides whether the
/// box stays inside the originating one. `counter_styles_changed` is the host's answer for what the
/// box was built with: the counter styles its generated content and marker resolved.
fn pseudo_element_record_damage_of_views(
    facts: ElementDamageFacts,
    pseudo_kind: u8,
    record_move: PseudoElementRecordMove<'_>,
    originating: StyleRecordView<'_>,
    counter_styles_changed: bool,
) -> u32 {
    use super::publication::pseudo_kind::{AFTER, BEFORE, FIRST_LINE, MARKER};
    // NB: A ::first-line has no box. The layout tree compares the styles of the lines after each style update, and lays
    //     out those whose style changed again.
    if pseudo_kind == FIRST_LINE {
        return StyleInvalidation {
            level: INVALIDATION_REPAINT,
            any_computed_value_changed: true,
            ..StyleInvalidation::default()
        }
        .pack();
    }
    let old_values = record_move.old.map(|record| record.computed_values());
    let new_values = record_move.new.map(|record| record.computed_values());
    let originating_values = originating.computed_values();

    // A non-inline generated box can split an inline originating element and mutate anonymous
    // structure in its parent. Inline ::before and ::after boxes remain confined to the
    // originating element's layout subtree.
    let originating_is_inline_outside = originating_values.display().is_inline_outside();
    let can_escape_originating_element = |values: Option<ComputedValuesView<'_>>| {
        values.is_some_and(|values| {
            let display = values.display();
            originating_is_inline_outside
                && !display.is_none()
                && !display.is_contents()
                && !display.is_inline_outside()
        })
    };
    // A marker box is always attached inside the originating box, as is a ::before or ::after
    // box that cannot escape it, so replacing that box in place creates, removes, or rebuilds
    // the pseudo-element box along with it.
    let box_stays_inside_originating_box = pseudo_kind == MARKER
        || ((pseudo_kind == BEFORE || pseudo_kind == AFTER)
            && !can_escape_originating_element(old_values)
            && !can_escape_originating_element(new_values));
    let has_independent_content = |values: Option<ComputedValuesView<'_>>| {
        let Some(values) = values else {
            return true;
        };
        let display = values.display();
        !display.is_list_item()
            && !display.is_contents()
            && values.counter_reset().is_empty()
            && values.counter_increment().is_empty()
            && values.counter_set().is_empty()
            && (values.content_is_keyword() || values.content_is_strings_only())
    };
    let can_update_in_place = (pseudo_kind == BEFORE || pseudo_kind == AFTER)
        && has_independent_content(old_values)
        && has_independent_content(new_values);

    let (Some(old_values), Some(new_values)) = (old_values, new_values) else {
        // The box appears or goes away.
        let rebuild_root = match (box_stays_inside_originating_box, can_update_in_place) {
            (false, _) => REBUILD_ROOT_PARENT,
            (true, false) => REBUILD_ROOT_SELF,
            (true, true) => REBUILD_ROOT_PSEUDO_ELEMENTS,
        };
        let mut damage = StyleInvalidation::rebuild_layout_tree_from(rebuild_root);
        damage.any_computed_value_changed = true;
        return damage.pack();
    };
    let old_display = old_values.display();
    let new_display = new_values.display();

    let (Some(old), Some(new)) = (record_move.old, record_move.new) else {
        unreachable!("a box that appears or goes away is answered above");
    };
    let packed = element_record_damage_of_views(facts, RecordMove { old, new });
    let mut damage = StyleInvalidation::unpack(packed);
    // Generated content and the marker live inside the box's own layout subtree, so, like a
    // 'content' change, a counter style change rebuilds from the box rather than its parent.
    if counter_styles_changed {
        damage.merge(StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF));
    }
    let old_clip_path = old_values.mask().clip_path.optional_data();
    let new_clip_path = new_values.mask().clip_path.optional_data();
    if old_clip_path != new_clip_path
        && [old_clip_path, new_clip_path]
            .iter()
            .any(|clip_path| matches!(clip_path, Some(StyleValueData::Url { .. })))
    {
        damage.merge(StyleInvalidation::rebuild_layout_tree_from(REBUILD_ROOT_SELF));
    }
    // A display: contents pseudo-element has no principal layout node to receive its updated
    // style. A list-item pseudo-element also owns a generated marker whose layout state is not
    // updated through the originating element. Rebuild their layout subtrees when a style change
    // otherwise requires relayout.
    if damage.level == INVALIDATION_RELAYOUT
        && (old_display.is_contents()
            || old_display.is_list_item()
            || new_display.is_contents()
            || new_display.is_list_item())
    {
        damage.ensure_level(INVALIDATION_REBUILD_LAYOUT_TREE);
    }
    if damage.level >= INVALIDATION_REBUILD_LAYOUT_TREE && damage.rebuild_root != REBUILD_ROOT_PARENT {
        if !box_stays_inside_originating_box {
            damage.ensure_level(INVALIDATION_REBUILD_LAYOUT_TREE);
        } else if damage.rebuild_root == REBUILD_ROOT_BOX_PRESENCE_CHANGE {
            damage.rebuild_root = REBUILD_ROOT_SELF;
        }
    }
    if damage.level >= INVALIDATION_REBUILD_LAYOUT_TREE
        && damage.rebuild_root == REBUILD_ROOT_SELF
        && can_update_in_place
    {
        damage.rebuild_root = REBUILD_ROOT_PSEUDO_ELEMENTS;
    }
    damage.pack()
}

const _: () = assert!(FIRST_LONGHAND_PROPERTY_ID <= LAST_LONGHAND_PROPERTY_ID);

#[cfg(test)]
mod tests {
    use super::super::{StyleEngine, computed};
    use super::*;
    use crate::css::table_group_builder::group_index;

    #[test]
    fn animated_properties_include_just_their_aliases_in_the_current_flow() {
        use crate::css::style_compute::{DIRECTION_COUNT, WRITING_MODE_COUNT, map_logical_alias_to_physical};

        for mode in 0..WRITING_MODE_COUNT as u8 {
            for direction in 0..DIRECTION_COUNT as u8 {
                for property in FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID {
                    let physical = map_logical_alias_to_physical(property, mode, direction);
                    if physical == property {
                        continue;
                    }
                    let mut mask = LonghandMask::default();
                    include_animated_aliases(&mut mask, std::iter::once(physical), mode, direction);
                    assert_eq!(mask, longhand_mask(std::iter::once(property)));
                }

                let mut mask = LonghandMask::default();
                include_animated_aliases(
                    &mut mask,
                    [property_id::OPACITY, property_id::TRANSFORM].into_iter(),
                    mode,
                    direction,
                );
                assert_eq!(mask, LonghandMask::default());
            }
        }
    }

    #[test]
    fn a_color_change_repaints_a_decoration_of_current_color() {
        let mut engine = StyleEngine::new();
        let mut raw_node = [0];
        engine.allocate_style_nodes(&mut raw_node);
        let node = StyleNodeID::from_raw(raw_node[0]).unwrap();
        let element = computed::ComputedStyleTarget::new(node, u8::MAX);
        let mut publish_decorated = |color: u32, decoration_color| {
            let mut payloads = engine.default_groups().groups().clone();
            // SAFETY: The groups hold the values of their types.
            unsafe {
                payloads.write_group::<crate::css::computed_value_types::InheritedTextValues>(
                    group_index::INHERITED_TEXT,
                    |text| text.color = color,
                );
                payloads.write_group::<crate::css::computed_value_types::TextResetValues>(
                    group_index::TEXT_RESET,
                    |text| {
                        text.text_decoration_lines =
                            crate::css::computed_value_types::RetainedTextDecorationLineList::from_vec(vec![1]);
                        text.text_decoration_color = decoration_color;
                    },
                );
            }
            engine.install_test_record(element, None, Some(&payloads), 0).raw()
        };
        let current_color = crate::css::computed_value_types::StyleColor::CURRENT_COLOR;
        let blue = publish_decorated(0xff00_00ff, current_color);
        let red = publish_decorated(0xffff_0000, current_color);
        let view = |raw| {
            engine
                .computed_group_sets
                .style_record_view(raw)
                .unwrap()
                .computed_values()
        };
        let invalidation = property_invalidation(property_id::COLOR, view(blue), view(red));
        assert!(invalidation.repaint_text_decorations);
        let unchanged = property_invalidation(property_id::COLOR, view(blue), view(blue));
        assert!(!unchanged.repaint_text_decorations);
    }
}

/// Whether `style` gives a float a shape-outside, whose float area line boxes wrap around.
fn has_float_shape(style: ComputedValuesView<'_>) -> bool {
    style.float_() != crate::css::css_enums::float::NONE
        && style.misc_layout().shape_outside.optional_data().is_some_and(|value| {
            !matches!(value, crate::css::style_value::StyleValueData::Keyword { keyword } if *keyword == crate::css::css_enums::keyword::NONE)
        })
}
