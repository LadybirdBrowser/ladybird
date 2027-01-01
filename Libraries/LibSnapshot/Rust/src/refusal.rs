/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::fmt::{self, Display, Formatter};

/// Why a page is not saved, or a saved one not loaded. It is then loaded from its address, as if it had never been
/// saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub what: String,
    /// The field that it is about, after those that it is in, or empty.
    pub path: String,
}

impl Refusal {
    pub fn new(what: impl Into<String>) -> Self {
        Self::at(what, "")
    }

    pub fn at(what: impl Into<String>, path: &str) -> Self {
        Self {
            what: what.into(),
            path: path.into(),
        }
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
        if !self.path.is_empty() {
            write!(formatter, " (at {})", self.path)?;
        }
        Ok(())
    }
}
