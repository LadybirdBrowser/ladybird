/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    string_literal: &'static str,
    code: i32,
}

pub type ErrorOr<T> = Result<T, Error>;

impl Error {
    pub const fn from_string_literal(string_literal: &'static str) -> Self {
        Self {
            string_literal,
            code: 0,
        }
    }

    pub const fn from_errno(code: i32) -> Self {
        assert!(code != 0);
        Self {
            string_literal: "",
            code,
        }
    }

    pub const fn is_errno(&self) -> bool {
        self.code != 0
    }

    pub const fn code(&self) -> i32 {
        self.code
    }

    pub const fn string_literal(&self) -> &'static str {
        self.string_literal
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::from_errno(error.raw_os_error().unwrap_or(libc::EIO))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_errno() {
            return write!(
                formatter,
                "{} (errno={})",
                std::io::Error::from_raw_os_error(self.code),
                self.code
            );
        }
        formatter.write_str(self.string_literal)
    }
}

impl std::error::Error for Error {}
