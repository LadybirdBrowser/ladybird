/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A byte or element length that is auto (tracks a resizable buffer) or detached.

use libsnapshot_rust::Snapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Snapshot)]
pub enum ByteLength {
    #[snapshot("auto")]
    Auto,
    #[snapshot("detached")]
    Detached,
    #[snapshot("length")]
    Length(usize),
}

const BYTE_LENGTH_AUTO_INDEX: u8 = 0;
const BYTE_LENGTH_DETACHED_INDEX: u8 = 1;
const BYTE_LENGTH_LENGTH_INDEX: u8 = 2;

impl ByteLength {
    pub fn auto_() -> Self {
        Self::Auto
    }

    pub fn detached() -> Self {
        Self::Detached
    }

    pub fn is_auto(self) -> bool {
        self == Self::Auto
    }

    pub fn is_detached(self) -> bool {
        self == Self::Detached
    }

    pub fn length(self) -> usize {
        let Self::Length(length) = self else {
            panic!("ByteLength::length() of a byte length that has no length");
        };
        length
    }

    /// The index of the alternative and the length, zero for the alternatives without one, which is how
    /// `ViewWindow` keeps it.
    pub(crate) fn into_parts(self) -> (u8, usize) {
        match self {
            Self::Auto => (BYTE_LENGTH_AUTO_INDEX, 0),
            Self::Detached => (BYTE_LENGTH_DETACHED_INDEX, 0),
            Self::Length(length) => (BYTE_LENGTH_LENGTH_INDEX, length),
        }
    }

    pub(crate) fn from_parts(alternative_index: u8, length: usize) -> Self {
        match alternative_index {
            BYTE_LENGTH_AUTO_INDEX => Self::Auto,
            BYTE_LENGTH_DETACHED_INDEX => Self::Detached,
            BYTE_LENGTH_LENGTH_INDEX => Self::Length(length),
            index => unreachable!("{index} is not an alternative of a ByteLength"),
        }
    }
}

impl From<usize> for ByteLength {
    fn from(length: usize) -> Self {
        Self::Length(length)
    }
}
