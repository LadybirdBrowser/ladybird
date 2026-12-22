/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::winner_store;
use crate::css::computed_values::StyleGroupMasks;
use crate::css::style_value::ShorthandPayload;

pub fn shorthand_longhand_value(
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

/// Whether what `property_id` is declared with, where its value computes directly, computes without
/// a drive and without a logical mapping.
pub fn longhand_takes_plain_values(property: u16) -> bool {
    use crate::css::style_compute::{LOGICAL_ALIAS_BIT, computes_directly, computes_in_font_phases, table_row_bits};
    computes_directly(property)
        && !computes_in_font_phases(property)
        && table_row_bits(property) & LOGICAL_ALIAS_BIT == 0
        && StyleGroupMasks::get().moved_longhand_groups(property)
            & (1 << crate::css::table_group_builder::group_index::FONT)
            == 0
}

/// Static checks attached to the original declaration spelling at input preparation, in one word:
/// the external dependencies of the value a longhand computes from, packed the way a winner
/// memoizes them (bits 0-20 and 31), or zero for a value that waits on substitution (bit 23), and how
/// the longhand computes from the value (bits 24-27).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct WrittenValueChecks(u32);

impl WrittenValueChecks {
    pub const fn from_raw(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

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
    #[inline]
    pub fn is_shorthand(self) -> bool {
        self.0 & Self::IS_SHORTHAND != 0
    }

    /// Whether the longhand computes from this value, written as a declared value, by having it
    /// absolutized against the element's context, with what it computes against told by these
    /// checks: no drive, no font resolution and no logical mapping have anything to do with it.
    #[inline]
    pub fn is_plain(self) -> bool {
        self.0 & Self::PLAIN != 0
    }

    /// What is known of how the longhand computes from the value where nothing zooms it.
    #[inline]
    pub fn known_computation(self) -> crate::css::style_compute::KnownComputation {
        crate::css::style_compute::KnownComputation {
            to_itself: self.0 & Self::COMPUTES_TO_ITSELF != 0,
            is_initial: self.0 & Self::IS_INITIAL != 0,
        }
    }

    /// The packed external dependencies of the value, when they were prepared.
    #[inline]
    pub fn dependencies(self) -> u32 {
        self.0 & winner_store::DEPENDENCY_BITS
    }

    /// Whether the value waits on `var()` or `attr()` substitution before it computes.
    #[inline]
    pub fn waits_on_substitution(self) -> bool {
        self.0 & Self::WAITS_ON_SUBSTITUTION != 0
    }

    pub fn prepare(property: u16, value: &crate::css::style_value::RetainedStyleValueData) -> Self {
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
