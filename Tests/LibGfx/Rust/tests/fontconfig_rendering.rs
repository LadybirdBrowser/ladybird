/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "fontconfig")]

use libgfx_font_tests::fontconfig::rendering_options;
use libgfx_font_tests::text_font;
use libgfx_rust::fontconfig::{FontSubpixelOrder, fontconfig_rust_subpixel_order};

const RULES: &str = r#"<fontconfig>
    <match target="font">
        <test name="desktop" compare="contains"><string>KDE</string></test>
        <edit name="rgba" mode="assign"><const>rgb</const></edit>
    </match>
    <match target="font">
        <test name="pixelsize" compare="less"><double>18</double></test>
        <edit name="rgba" mode="assign"><const>none</const></edit>
    </match>
</fontconfig>"#;

#[test]
fn desktop_rules_apply_to_the_display_and_the_selected_font() {
    let path = std::env::temp_dir().join(format!("ladybird-fontconfig-rendering-{}.conf", std::process::id()));
    std::fs::write(&path, RULES).unwrap();
    // SAFETY: This is the only test of the program, so no other thread reads the environment.
    unsafe {
        std::env::set_var("FONTCONFIG_FILE", &path);
        std::env::set_var("XDG_CURRENT_DESKTOP", "KDE:Plasma");
    }

    assert!(fontconfig_rust_subpixel_order() == FontSubpixelOrder::Rgb);
    std::fs::remove_file(path).unwrap();
    let font = text_font();
    assert_eq!(font.facts().pixel_size, 16.0);
    assert!(rendering_options(&font, 1.25).allows_lcd_text);
    assert!(!rendering_options(&font, 0.75).allows_lcd_text);
}
