/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebExtensions, https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions
//!
//! Match patterns and globs select the URLs that an extension can reach and that its content scripts run in. They
//! are matched against parsed URLs, never against strings.

pub mod content_script;
pub mod ffi;
pub mod glob;
pub mod match_pattern;
mod matching_url;
