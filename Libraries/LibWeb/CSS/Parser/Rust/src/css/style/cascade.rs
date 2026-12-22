/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// A CSS-wide keyword acts as a cascade operator rather than an eagerly flattened value, so its
/// dependency on parent style, origin, and layer topology stays explicit and repairable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum CascadeOperator {
    /// An ordinary declared value.
    #[default]
    Declared,
    Inherit,
    Initial,
    Unset,
    /// Resumes below the current origin.
    Revert,
    /// Resumes below the current layer in the applicable origin and importance ordering.
    RevertLayer,
    /// Resumes below the current style rule.
    RevertRule,
}

impl CascadeOperator {
    /// The operator of the largest number.
    pub const LAST: Self = Self::RevertRule;

    /// The operator `bits` numbers, which is one.
    pub fn from_bits(bits: u8) -> Self {
        match bits {
            0 => Self::Declared,
            1 => Self::Inherit,
            2 => Self::Initial,
            3 => Self::Unset,
            4 => Self::Revert,
            5 => Self::RevertLayer,
            6 => Self::RevertRule,
            _ => unreachable!("not a cascade operator"),
        }
    }
}
