/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// How many longhands there are, logical aliases included.
pub const LONGHAND_COUNT: usize = (crate::css::property_metadata::LAST_LONGHAND_PROPERTY_ID
    - crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID
    + 1) as usize;

/// The font-phase longhands the font group carries without a group binding of their own.
pub const fn font_group_carries_longhand(property: u16) -> bool {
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

/// The computed style groups each longhand reaches, a table the compiler computes from the property metadata.
pub struct StyleGroupMasks {
    /// Per longhand, the groups a change of its specified winner may change.
    pub masks: [u32; LONGHAND_COUNT],
    /// The groups the cascade needs to compute when this longhand changes.
    moved_masks: [u32; LONGHAND_COUNT],
    /// Per longhand, the group that owns its output.
    pub output_masks: [u32; LONGHAND_COUNT],
    /// The inherited longhands no group holds, which a child reads from its parent's table alone, in the first
    /// `ungrouped_inherited_count` entries.
    ungrouped_inherited: [u16; LONGHAND_COUNT],
    ungrouped_inherited_count: usize,
}

/// The style groups each longhand reaches, computed as the engine is compiled.
pub const STYLE_GROUP_MASKS: StyleGroupMasks = StyleGroupMasks::compute();

impl StyleGroupMasks {
    #[inline]
    pub fn get() -> &'static Self {
        &STYLE_GROUP_MASKS
    }

    const fn compute() -> Self {
        use crate::css::property_metadata::property_id::{
            APPEARANCE, CONTENT_VISIBILITY, DIRECTION, POSITION_ANCHOR, WRITING_MODE,
        };
        use crate::css::property_metadata::{
            FIRST_INHERITED_PROPERTY_ID, FIRST_LONGHAND_PROPERTY_ID, LAST_INHERITED_PROPERTY_ID,
            PROPERTY_STYLE_GROUP_INDICES,
        };
        use crate::css::style_compute::{DIRECTION_COUNT, WRITING_MODE_COUNT};

        const fn group_mask(property: u16) -> u32 {
            match PROPERTY_STYLE_GROUP_INDICES[(property - FIRST_LONGHAND_PROPERTY_ID) as usize] {
                u8::MAX => 0,
                group => 1 << group,
            }
        }
        const fn physical(property: u16, writing_mode: usize, direction: usize) -> u16 {
            physical_longhand(property, writing_mode, direction)
        }
        const fn index(property: u16) -> usize {
            longhand_index_of(property)
        }

        let mut output_masks = [0; LONGHAND_COUNT];
        let mut longhand = 0;
        while longhand < LONGHAND_COUNT {
            let property = FIRST_LONGHAND_PROPERTY_ID + longhand as u16;
            if !is_logical_alias(property) {
                output_masks[longhand] = group_mask(property);
            }
            longhand += 1;
        }
        let mut masks = output_masks;

        // Direction and writing-mode select the physical winners for every logical property group.
        // Those aliases own no payload, so they reach the groups of every physical property they
        // map to.
        let mut logical_mapping_mask = 0;
        let mut longhand = 0;
        while longhand < LONGHAND_COUNT {
            let property = FIRST_LONGHAND_PROPERTY_ID + longhand as u16;
            if is_logical_alias(property) {
                let mut alias_mask = 0;
                let mut writing_mode = 0;
                while writing_mode < WRITING_MODE_COUNT {
                    let mut direction = 0;
                    while direction < DIRECTION_COUNT {
                        alias_mask |= group_mask(physical(property, writing_mode, direction));
                        direction += 1;
                    }
                    writing_mode += 1;
                }
                masks[longhand] |= alias_mask;
                logical_mapping_mask |= alias_mask;
            }
            longhand += 1;
        }
        masks[index(DIRECTION)] |= logical_mapping_mask;
        masks[index(WRITING_MODE)] |= logical_mapping_mask;
        // Appearance controls the line-height adjustment of select elements.
        masks[index(APPEARANCE)] |= 1 << crate::css::table_group_builder::group_index::FONT;
        // NB: The box group holds the used containment flags implied by hidden content visibility.
        masks[index(CONTENT_VISIBILITY)] |= 1 << crate::css::table_group_builder::group_index::BOX;
        // NB: The surround group holds whether the element names a default anchor, which layout reads beside the
        //     anchor group's name.
        masks[index(POSITION_ANCHOR)] |= 1 << crate::css::table_group_builder::group_index::SURROUND;

        let mut moved_masks = masks;
        let mut ungrouped_inherited = [0; LONGHAND_COUNT];
        let mut ungrouped_inherited_count = 0;
        let mut longhand = 0;
        while longhand < LONGHAND_COUNT {
            let property = FIRST_LONGHAND_PROPERTY_ID + longhand as u16;
            // A longhand held in the bits is written there directly. Only the other groups
            // that read it need computing. Longhands without a binding of their own reach
            // the font group if it carries them, and otherwise require a full drive.
            if StyleBitField::of(property).is_some() {
                moved_masks[longhand] &= !output_masks[longhand];
            } else if masks[longhand] == 0 {
                moved_masks[longhand] = if font_group_carries_longhand(property) {
                    1 << crate::css::table_group_builder::group_index::FONT
                } else {
                    (1 << crate::css::table_group_builder::group_index::COUNT) - 1
                };
            }
            if property >= FIRST_INHERITED_PROPERTY_ID
                && property <= LAST_INHERITED_PROPERTY_ID
                && !is_logical_alias(property)
                && (masks[longhand] == 0 || StyleBitField::of(property).is_some())
            {
                ungrouped_inherited[ungrouped_inherited_count] = property;
                ungrouped_inherited_count += 1;
            }
            longhand += 1;
        }
        Self {
            masks,
            moved_masks,
            output_masks,
            ungrouped_inherited,
            ungrouped_inherited_count,
        }
    }

    /// The inherited longhands no group holds, which a child reads from its parent's table alone.
    pub const fn ungrouped_inherited(&self) -> &[u16] {
        self.ungrouped_inherited.split_at(self.ungrouped_inherited_count).0
    }

    fn longhand_index(property: u16) -> Option<usize> {
        use crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID;
        property.checked_sub(FIRST_LONGHAND_PROPERTY_ID).map(usize::from)
    }

    #[inline]
    pub fn moved_longhand_groups(&self, property: u16) -> u32 {
        self.moved_masks[longhand_index_of(property)]
    }

    /// The computed style groups which may change when `property`'s specified winner changes; none
    /// for a longhand that feeds no group of its own.
    #[inline]
    pub fn dependencies(&self, property: u16) -> u32 {
        Self::longhand_index(property)
            .and_then(|index| self.masks.get(index))
            .copied()
            .unwrap_or(0)
    }
}

/// The computed style group which directly owns one longhand's output.
#[inline]
pub fn computed_group_output_mask(property: u16) -> Option<u32> {
    let masks = StyleGroupMasks::get();
    StyleGroupMasks::longhand_index(property)
        .and_then(|index| masks.output_masks.get(index))
        .copied()
        .filter(|mask| *mask != 0)
}

/// The words of bits a style holds beside its groups.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BitWord {
    /// The inherited bits beside the inherited set's groups.
    Inherited,
    /// The reset bits in the style's root.
    Reset,
}

/// Declares the fields of the bits a style holds beside its groups: each field's word, its
/// longhand, the CSS enum its codes are of, the code of its initial value, the mapping of keywords
/// to codes, and the shift and width the C++ readers read it at.
macro_rules! style_bit_fields {
    ($($word:ident $field:ident: $property:ident, $enumeration:ident::$initial:ident, $code_of:ident, $shift:ident, $width:ident;)+) => {
        /// One field of the bits a style holds beside its groups.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum StyleBitField {
            $($field,)+
        }

        impl StyleBitField {
            pub const ALL: &[Self] = &[$(Self::$field,)+];

            /// The word of bits holding the field.
            pub const fn word(self) -> BitWord {
                match self {
                    $(Self::$field => BitWord::$word,)+
                }
            }

            /// The field holding `property`'s value, where the bits hold it.
            pub const fn of(property: u16) -> Option<Self> {
                match property {
                    $(crate::css::property_metadata::property_id::$property => Some(Self::$field),)+
                    _ => None,
                }
            }

            /// The longhand the field holds.
            pub const fn property(self) -> u16 {
                match self {
                    $(Self::$field => crate::css::property_metadata::property_id::$property,)+
                }
            }

            pub const fn shift(self) -> u32 {
                match self {
                    $(Self::$field => crate::css::computed_value_types::$shift,)+
                }
            }

            pub const fn width(self) -> u32 {
                match self {
                    $(Self::$field => crate::css::computed_value_types::$width,)+
                }
            }

            /// The code of the field's initial value.
            pub const fn initial(self) -> u8 {
                match self {
                    $(Self::$field => crate::css::css_enums::$enumeration::$initial,)+
                }
            }

            /// The keyword of each code the field holds, by code.
            pub const fn keywords(self) -> &'static [u16] {
                match self {
                    $(Self::$field => &crate::css::css_enums::$enumeration::KEYWORDS,)+
                }
            }

            /// The code of `keyword` in the field's enum.
            pub fn code_of(self, keyword: u16) -> Option<u8> {
                match self {
                    $(Self::$field => crate::css::css_enums::$code_of(keyword),)+
                }
            }
        }
    };
}

style_bit_fields! {
    Inherited WritingMode: WRITING_MODE, writing_mode::HORIZONTAL_TB, keyword_to_writing_mode,
        INHERITED_BITS_WRITING_MODE_SHIFT, INHERITED_BITS_WRITING_MODE_WIDTH;
    Inherited Direction: DIRECTION, direction::LTR, keyword_to_direction,
        INHERITED_BITS_DIRECTION_SHIFT, INHERITED_BITS_DIRECTION_WIDTH;
    Inherited Visibility: VISIBILITY, visibility::VISIBLE, keyword_to_visibility,
        INHERITED_BITS_VISIBILITY_SHIFT, INHERITED_BITS_VISIBILITY_WIDTH;
    Inherited TextOrientation: TEXT_ORIENTATION, text_orientation::MIXED, keyword_to_text_orientation,
        INHERITED_BITS_TEXT_ORIENTATION_SHIFT, INHERITED_BITS_TEXT_ORIENTATION_WIDTH;
    Inherited PointerEvents: POINTER_EVENTS, pointer_events::AUTO, keyword_to_pointer_events,
        INHERITED_BITS_POINTER_EVENTS_SHIFT, INHERITED_BITS_POINTER_EVENTS_WIDTH;
    Inherited ListStylePosition: LIST_STYLE_POSITION, list_style_position::OUTSIDE, keyword_to_list_style_position,
        INHERITED_BITS_LIST_STYLE_POSITION_SHIFT, INHERITED_BITS_LIST_STYLE_POSITION_WIDTH;
    Inherited BorderCollapse: BORDER_COLLAPSE, border_collapse::SEPARATE, keyword_to_border_collapse,
        INHERITED_BITS_BORDER_COLLAPSE_SHIFT, INHERITED_BITS_BORDER_COLLAPSE_WIDTH;
    Inherited CaptionSide: CAPTION_SIDE, caption_side::TOP, keyword_to_caption_side,
        INHERITED_BITS_CAPTION_SIDE_SHIFT, INHERITED_BITS_CAPTION_SIDE_WIDTH;
    Inherited EmptyCells: EMPTY_CELLS, empty_cells::SHOW, keyword_to_empty_cells,
        INHERITED_BITS_EMPTY_CELLS_SHIFT, INHERITED_BITS_EMPTY_CELLS_WIDTH;
    Inherited TextAlign: TEXT_ALIGN, text_align::START, keyword_to_text_align,
        INHERITED_BITS_TEXT_ALIGN_SHIFT, INHERITED_BITS_TEXT_ALIGN_WIDTH;
    Inherited WhiteSpaceCollapse: WHITE_SPACE_COLLAPSE, white_space_collapse::COLLAPSE, keyword_to_white_space_collapse,
        INHERITED_BITS_WHITE_SPACE_COLLAPSE_SHIFT, INHERITED_BITS_WHITE_SPACE_COLLAPSE_WIDTH;
    Inherited TextWrapMode: TEXT_WRAP_MODE, text_wrap_mode::WRAP, keyword_to_text_wrap_mode,
        INHERITED_BITS_TEXT_WRAP_MODE_SHIFT, INHERITED_BITS_TEXT_WRAP_MODE_WIDTH;
    Inherited WordBreak: WORD_BREAK, word_break::NORMAL, keyword_to_word_break,
        INHERITED_BITS_WORD_BREAK_SHIFT, INHERITED_BITS_WORD_BREAK_WIDTH;
    Inherited TextAlignLast: TEXT_ALIGN_LAST, text_align_last::AUTO, keyword_to_text_align_last,
        INHERITED_BITS_TEXT_ALIGN_LAST_SHIFT, INHERITED_BITS_TEXT_ALIGN_LAST_WIDTH;
    Inherited Hyphens: HYPHENS, hyphens::MANUAL, keyword_to_hyphens,
        INHERITED_BITS_HYPHENS_SHIFT, INHERITED_BITS_HYPHENS_WIDTH;
    Inherited TextCombineUpright: TEXT_COMBINE_UPRIGHT, text_combine_upright::NONE, keyword_to_text_combine_upright,
        INHERITED_BITS_TEXT_COMBINE_UPRIGHT_SHIFT, INHERITED_BITS_TEXT_COMBINE_UPRIGHT_WIDTH;
    Reset Position: POSITION, positioning::STATIC, keyword_to_positioning,
        RESET_BITS_POSITION_SHIFT, RESET_BITS_POSITION_WIDTH;
    Reset Float: FLOAT, float::NONE, keyword_to_float,
        RESET_BITS_FLOAT_SHIFT, RESET_BITS_FLOAT_WIDTH;
    Reset Clear: CLEAR, clear::NONE, keyword_to_clear,
        RESET_BITS_CLEAR_SHIFT, RESET_BITS_CLEAR_WIDTH;
    Reset OverflowX: OVERFLOW_X, overflow::VISIBLE, keyword_to_overflow,
        RESET_BITS_OVERFLOW_X_SHIFT, RESET_BITS_OVERFLOW_X_WIDTH;
    Reset OverflowY: OVERFLOW_Y, overflow::VISIBLE, keyword_to_overflow,
        RESET_BITS_OVERFLOW_Y_SHIFT, RESET_BITS_OVERFLOW_Y_WIDTH;
    Reset BoxSizing: BOX_SIZING, box_sizing::CONTENT_BOX, keyword_to_box_sizing,
        RESET_BITS_BOX_SIZING_SHIFT, RESET_BITS_BOX_SIZING_WIDTH;
    Reset UnicodeBidi: UNICODE_BIDI, unicode_bidi::NORMAL, keyword_to_unicode_bidi,
        RESET_BITS_UNICODE_BIDI_SHIFT, RESET_BITS_UNICODE_BIDI_WIDTH;
    Reset TableLayout: TABLE_LAYOUT, table_layout::AUTO, keyword_to_table_layout,
        RESET_BITS_TABLE_LAYOUT_SHIFT, RESET_BITS_TABLE_LAYOUT_WIDTH;
}

impl StyleBitField {
    /// The bits of this field in StyleGroups::differing_bits().
    pub const fn mask(self) -> u64 {
        let shift = match self.word() {
            BitWord::Inherited => self.shift(),
            BitWord::Reset => u32::BITS + self.shift(),
        };
        ((1_u64 << self.width()) - 1) << shift
    }

    pub const fn from_index(index: u8) -> Self {
        Self::ALL[index as usize]
    }
}

// NB: Each field's codes fit its width, and the fields of a word do not overlap.
const _: () = {
    let mut field = 0;
    let mut taken = [0_u32; 2];
    while field < StyleBitField::ALL.len() {
        let bits = StyleBitField::ALL[field];
        assert!(bits.keywords().len() <= 1 << bits.width());
        let mask = ((1 << bits.width()) - 1) << bits.shift();
        let word = bits.word() as usize;
        assert!(taken[word] & mask == 0);
        taken[word] |= mask;
        field += 1;
    }
};

pub const fn longhand_index_of(property: u16) -> usize {
    (property - crate::css::property_metadata::FIRST_LONGHAND_PROPERTY_ID) as usize
}

pub const fn is_logical_alias(property: u16) -> bool {
    use crate::css::property_metadata::{FIRST_SHORTHAND_PROPERTY_ID, PROPERTY_IS_LOGICAL_ALIAS};
    PROPERTY_IS_LOGICAL_ALIAS[(property - FIRST_SHORTHAND_PROPERTY_ID) as usize]
}

/// As `map_logical_alias_to_physical`, for a longhand.
pub const fn physical_longhand(property: u16, writing_mode: usize, direction: usize) -> u16 {
    use crate::css::property_metadata::LOGICAL_ALIAS_TO_PHYSICAL;
    use crate::css::style_compute::{DIRECTION_COUNT, WRITING_MODE_COUNT};
    match LOGICAL_ALIAS_TO_PHYSICAL
        [(longhand_index_of(property) * WRITING_MODE_COUNT + writing_mode) * DIRECTION_COUNT + direction]
    {
        0 => property,
        physical => physical,
    }
}

/// The longhands the drive's font resolution selects a font by, which its request carries.
pub const fn font_resolution_selects_by(property: u16) -> bool {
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
