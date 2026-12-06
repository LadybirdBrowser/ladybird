/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The shape of LibWasm's runtime value, where a reference is a bare integer, and of its rooted list of values.

pub mod runtime {
    pub enum Value {
        I32(i32),
        Ref(u64),
    }

    pub mod marked_values {
        pub struct MarkedValues {
            values: Box<Vec<super::Value>>,
        }

        impl MarkedValues {
            pub fn new() -> Self {
                Self { values: Box::default() }
            }
        }
    }

    pub use marked_values::MarkedValues;
}
