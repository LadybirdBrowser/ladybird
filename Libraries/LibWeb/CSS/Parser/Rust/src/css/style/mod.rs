/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod atoms;
pub mod cascade;
pub mod index;
pub mod input_types;
pub mod kept_past_release;
pub mod pipeline;

use crate::css::style_value::StyleValueData;
pub use atoms::{AtomLease, AtomLeases, process_atoms};
pub use libcompositing_rust::fast_hash;

/// The token stream a written value substitutes: itself, or the shorthand a longhand pending its
/// substitution takes its part of.
pub fn substituted_tokens(value: &StyleValueData) -> &StyleValueData {
    match value {
        StyleValueData::PendingSubstitution {
            original_shorthand_value,
            ..
        } => substituted_tokens(original_shorthand_value.data()),
        value => value,
    }
}

/// Whether a written value substitutes `attr()`, which reads the element's attributes.
pub fn value_reads_attributes(value: &StyleValueData) -> bool {
    unresolved_reading_attributes(value).is_some()
}

/// The tokens a written value substitutes, where they substitute `attr()`.
pub fn unresolved_reading_attributes(value: &StyleValueData) -> Option<&crate::css::style_value::UnresolvedBox> {
    match substituted_tokens(value) {
        StyleValueData::Unresolved(unresolved) if unresolved.presence().attr => Some(unresolved),
        _ => None,
    }
}
