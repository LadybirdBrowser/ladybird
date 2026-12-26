/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Hashing values the way Map and Set tell their keys apart.

use core::hash::{BuildHasher, Hash, Hasher};

use crate::layout::value::Value;
use crate::runtime::value::same_value;

/// A value as a hash key: hashed by its contents and compared with SameValue.
#[derive(Clone, Copy)]
pub struct ValueTraitsKey(pub Value);

impl Hash for ValueTraitsKey {
    // OPTIMIZATION: Inlined, the state of the hasher stays in registers.
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        let value = self.0;
        assert!(!value.is_empty());
        if value.is_string() {
            let string = value.as_string();
            // OPTIMIZATION: A string of a few ASCII characters is mostly stored as one word, which is quick to hash.
            match string.short_ascii_word() {
                Some(word) => state.write_u64(word),
                None => string.utf16_string_view().hash(state),
            }
            return;
        }

        if value.is_bigint() {
            value.as_bigint().big_integer().hash(state);
            return;
        }

        // NB: A cell may move, so it is hashed by its identity, not its address.
        if value.is_cell() {
            value.as_cell().hash(state);
            return;
        }

        // NaNs already have the same bits. Value::from_f64() canonicalizes them.
        state.write_u64(value.0);
    }
}

impl PartialEq for ValueTraitsKey {
    fn eq(&self, other: &Self) -> bool {
        // A key is always the same value as itself, including NaN. Different strings
        // and BigInts can still be equal by value.
        let (left, right) = (self.0, other.0);
        left.0 == right.0 || same_value(left, right)
    }
}

impl Eq for ValueTraitsKey {}

/// ValueTraits::hash(), for tables that keep their values elsewhere and only hold the hashes.
pub fn value_traits_hash(value: Value) -> u64 {
    foldhash::fast::FixedState::default().hash_one(ValueTraitsKey(value))
}
