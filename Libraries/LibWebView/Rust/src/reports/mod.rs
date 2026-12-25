/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The reports that a user can send: what they hold, how they are shown before that, and how they travel to the server.

pub mod crash_report;
pub mod crash_report_list;
pub mod diagnostics;
pub mod ffi;
pub mod submission;
pub mod web_compat;

use libcrypto_rust::{ShaHashKind, sha_digest};

/// A line of a report as the user sees it.
#[derive(Debug, Eq, PartialEq)]
pub struct ReportDetail {
    pub label: &'static str,
    pub value: String,
    /// Values such as a commit hash or a source location, which read best in a fixed-width font.
    pub is_code: bool,
}

impl ReportDetail {
    fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            is_code: false,
        }
    }

    fn code(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            is_code: true,
        }
    }
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    sha_digest(ShaHashKind::Sha256, bytes).expect("SHA-256 is always available")
}

fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}
