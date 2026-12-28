/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "fontconfig")]

use libgfx_font_tests::fontconfig::TestConfiguration;
use libgfx_font_tests::{font_path, install_fonts_of_this_process, resolve_family};
use std::sync::Once;

// Lato is the only font, and no rule names it as an alias of any family.
fn install_fonts() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let configuration = TestConfiguration::new();
        configuration.add_font_file(&font_path("text.ttf"));
        configuration.install();
        install_fonts_of_this_process();
    });
}

#[test]
fn a_generic_family_resolves_to_the_configured_default() {
    install_fonts();
    assert_eq!(resolve_family("sans-serif").as_deref(), Some("Lato"));
}

#[test]
fn a_family_name_without_an_alias_resolves_to_nothing() {
    install_fonts();
    assert_eq!(resolve_family("Arial"), None);
}
