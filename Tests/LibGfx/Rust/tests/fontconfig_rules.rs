/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "fontconfig")]

use libgfx_font_tests::fontconfig::{TestConfiguration, rendering_options};
use libgfx_font_tests::{
    font_directory, font_of, font_of_family, font_path, install_fonts_of_this_process, text_font, typeface_of_file,
};
use libgfx_rust::fontconfig::{FontHintingStyle, FontSubpixelOrder, fontconfig_rust_subpixel_order};
use std::sync::Once;

const RULES: &str = r#"<fontconfig>
    <match target="pattern">
        <edit name="rgba" mode="assign"><const>bgr</const></edit>
    </match>
    <match target="font">
        <test name="family"><string>Lato</string></test>
        <edit name="hintstyle" mode="assign"><const>hintslight</const></edit>
        <edit name="autohint" mode="assign"><bool>true</bool></edit>
    </match>
    <match target="font">
        <test name="family"><string>Lato</string></test>
        <test target="pattern" name="pixelsize" compare="more"><double>20</double></test>
        <edit name="hinting" mode="assign"><bool>false</bool></edit>
        <edit name="antialias" mode="assign"><bool>false</bool></edit>
    </match>
</fontconfig>"#;

fn install_configuration() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let configuration = TestConfiguration::new();
        configuration.add_rules(&format!(
            "<fontconfig><dir>{}</dir></fontconfig>",
            font_directory().display()
        ));
        configuration.add_rules(RULES);
        configuration.install();
    });
}

#[test]
fn rules_for_a_family_decide_how_its_fonts_are_drawn() {
    install_configuration();
    let options = rendering_options(&text_font(), 1.0);
    assert!(options.hinting_style == FontHintingStyle::Slight);
    assert!(options.force_autohinting);
    assert!(options.allows_lcd_text);
}

#[test]
fn rules_match_the_size_that_a_font_is_drawn_at() {
    install_configuration();
    let options = rendering_options(&text_font(), 2.0);
    assert!(options.hinting_style == FontHintingStyle::None);
    assert!(!options.allows_lcd_text);
}

#[test]
fn a_font_without_rules_is_hinted_fully() {
    install_configuration();
    let font = font_of(&typeface_of_file(&font_path("styles.ttc")), 12.0);
    let options = rendering_options(&font, 1.0);
    assert!(options.hinting_style == FontHintingStyle::Full);
    assert!(!options.force_autohinting);
}

#[test]
fn the_display_has_the_configured_subpixel_order() {
    install_configuration();
    assert!(fontconfig_rust_subpixel_order() == FontSubpixelOrder::Bgr);
}

#[test]
fn font_directories_come_from_the_configuration() {
    install_configuration();
    install_fonts_of_this_process();
    assert!(font_of_family("Collection Test", 12.0, 400).is_some());
}
