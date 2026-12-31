/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebVTT: The Web Video Text Tracks Format, https://w3c.github.io/webvtt/

mod cue_text;
pub(crate) mod parser;
pub(crate) mod settings;
pub(crate) mod vtt_cue;
pub(crate) mod vtt_region;
