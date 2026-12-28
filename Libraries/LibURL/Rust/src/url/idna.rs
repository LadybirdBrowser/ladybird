/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod punycode;

pub(super) enum MappingError {
    Invalid,
    Fallback,
}

impl From<std::fmt::Error> for MappingError {
    fn from(_: std::fmt::Error) -> Self {
        Self::Fallback
    }
}
