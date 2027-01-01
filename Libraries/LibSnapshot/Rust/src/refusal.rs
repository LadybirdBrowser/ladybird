/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::fmt::{self, Display, Formatter};

use crate::Kind;

/// Why a page is not saved, or a saved one not loaded. It is then loaded from its address, as if it had never been
/// saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub what: String,
    /// How the page leads to what is in the way, or the field of the kind that it is about. Can be empty.
    pub path: String,
    /// How often it is in the way.
    pub times: u32,
    /// Whether it is mostly over a little later, so that it is worth trying to save the page again.
    pub is_temporary: bool,
}

impl Refusal {
    pub fn new(what: impl Into<String>) -> Self {
        Self::at(what, "")
    }

    pub fn at(what: impl Into<String>, path: &str) -> Self {
        Self {
            what: what.into(),
            path: path.into(),
            times: 1,
            is_temporary: false,
        }
    }

    pub(crate) fn in_kind(self, kind: &Kind) -> Self {
        let path = match self.path.is_empty() {
            true => kind.name.into(),
            false => format!("{}, {}", kind.name, self.path),
        };
        Self { path, ..self }
    }

    #[cold]
    pub fn damaged(what: &str) -> Self {
        Self::new(format!("the file is damaged: {what}"))
    }

    pub(crate) fn truncated() -> Self {
        Self::damaged("it ends too early")
    }

    pub(crate) fn unknown_choice() -> Self {
        Self::damaged("a choice is out of bounds")
    }
}

impl Display for Refusal {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.what)?;
        if self.times != 1 {
            write!(formatter, " ×{}", self.times)?;
        }
        if !self.path.is_empty() {
            write!(formatter, " (at {})", self.path)?;
        }
        Ok(())
    }
}
