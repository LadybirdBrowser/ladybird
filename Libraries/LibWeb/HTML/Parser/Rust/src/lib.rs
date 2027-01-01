/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod code_units;
pub mod entities;
pub mod fragment;
mod known_names;
pub mod meta_charset_scanner;
pub mod parser;
pub mod preload_scanner;
mod scan;
#[cfg(test)]
#[path = "../../../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;
pub mod token;
pub mod token_dump;
pub mod tokenizer;

use tokenizer::HtmlTokenizer;

/// The tokenizer of an HTML parser, which the preload scanner of its speculative HTML parser takes its input from.
pub struct RustFfiTokenizerHandle {
    pub tokenizer: HtmlTokenizer,
}
