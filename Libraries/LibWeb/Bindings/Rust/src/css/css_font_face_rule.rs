/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSFontFaceRule, https://drafts.csswg.org/css-fonts/#om-fontface

use super::css_font_face_descriptors::CSSFontFaceDescriptors;
use super::css_rule::CSSRule;
use super::css_rule::RuleText;
use super::css_rule::impl_rule_wrappable;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, allocate, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::on_main_thread;
use crate::css::font_computer::{font_computer_of_sheet, synchronize_fonts_after_rule_change};
use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::fonts::FontFaceRuleDescriptors;
use libweb_rust::sheet_input::flush_deferred_style_change_events;
use libweb_rust::{NativeRule, NativeStyleSheet, at_rule_id};
use std::rc::Rc;

#[derive(Trace)]
#[repr(C)]
pub(crate) struct CSSFontFaceRule {
    rule: CSSRule,
}

impl_rule_wrappable!(CSSFontFaceRule);

inherits!(CSSFontFaceRule, CSSRule, rule);

impl CSSFontFaceRule {
    pub(crate) fn create(vm: &Vm, native_rule: Rc<NativeRule>) -> Ref<Self> {
        allocate(vm, |_| Self {
            rule: CSSRule::new(native_rule),
        })
    }

    // https://drafts.csswg.org/css-fonts/#dom-cssfontfacerule-style
    pub(crate) fn style(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSFontFaceDescriptors>> {
        Ok(self.declarations_object(cx.vm(), |vm, rule| {
            CSSFontFaceDescriptors::create(vm, rule, at_rule_id::FONT_FACE)
        }))
    }

    fn descriptor(&self, name: &str) -> Option<Utf16String> {
        self.native_rule().descriptor_text(at_rule_id::FONT_FACE, name)
    }

    // https://drafts.csswg.org/cssom/#ref-for-cssfontfacerule
    pub(crate) fn serialized(&self, _: &Vm) -> Utf16String {
        // The result of concatenating the following:

        // 1. The string "@font-face {".
        let mut text = RuleText::new("@font-face {");

        // 2. If the font-family descriptor is present:
        if let Some(font_family) = self.descriptor("font-family") {
            // 1. A single SPACE (U+0020), followed by the string "font-family:", followed by a single SPACE (U+0020).
            text.push_str(" font-family: ");

            // 2. The result of performing serialize a string on the rule’s font family name.
            text.push(&font_family);

            // 3. The string ";", i.e., SEMICOLON (U+003B).
            text.push_str(";");
        }

        // 3. If the rule’s associated source list is not empty, follow these substeps:
        if let Some(sources) = self.descriptor("src") {
            // 1. A single SPACE (U+0020), followed by the string "src:", followed by a single SPACE (U+0020).
            text.push_str(" src: ");

            // 2. The result of invoking serialize a comma-separated list on performing serialize a URL or serialize a
            //    LOCAL for each source on the source list.
            text.push(&sources);

            // 3. The string ";", i.e., SEMICOLON (U+003B).
            text.push_str(";");
        }

        // 4. If rule’s associated unicode-range descriptor is present, a single SPACE (U+0020), followed by the string
        //    "unicode-range:", followed by a single SPACE (U+0020), followed by the result of performing serialize a
        //    <'unicode-range'>, followed by the string ";", i.e., SEMICOLON (U+003B).
        self.append_descriptor(&mut text, "unicode-range", "unicode-range");

        // FIXME: 5. If rule’s associated font-variant descriptor is present, a single SPACE (U+0020),
        //        followed by the string "font-variant:", followed by a single SPACE (U+0020),
        //        followed by the result of performing serialize a <'font-variant'>,
        //        followed by the string ";", i.e., SEMICOLON (U+003B).

        // 6. If rule’s associated font-feature-settings descriptor is present, a single SPACE (U+0020),
        //    followed by the string "font-feature-settings:", followed by a single SPACE (U+0020),
        //    followed by the result of performing serialize a <'font-feature-settings'>,
        //    followed by the string ";", i.e., SEMICOLON (U+003B).
        self.append_descriptor(&mut text, "font-feature-settings", "font-feature-settings");

        // 7. If rule’s associated font-stretch descriptor is present, a single SPACE (U+0020),
        //    followed by the string "font-stretch:", followed by a single SPACE (U+0020),
        //    followed by the result of performing serialize a <'font-stretch'>,
        //    followed by the string ";", i.e., SEMICOLON (U+003B).
        // NB: font-stretch is now an alias for font-width, so we use that instead.
        self.append_descriptor(&mut text, "font-stretch", "font-width");

        // 8. If rule’s associated font-weight descriptor is present, a single SPACE (U+0020),
        //     followed by the string "font-weight:", followed by a single SPACE (U+0020),
        //     followed by the result of performing serialize a <'font-weight'>,
        //     followed by the string ";", i.e., SEMICOLON (U+003B).
        self.append_descriptor(&mut text, "font-weight", "font-weight");

        // 9. If rule’s associated font-style descriptor is present, a single SPACE (U+0020),
        //     followed by the string "font-style:", followed by a single SPACE (U+0020),
        //     followed by the result of performing serialize a <'font-style'>,
        //     followed by the string ";", i.e., SEMICOLON (U+003B).
        self.append_descriptor(&mut text, "font-style", "font-style");

        // 10. A single SPACE (U+0020), followed by the string "}", i.e., RIGHT CURLY BRACKET (U+007D).
        text.push_str(" }");
        text.finish()
    }

    fn append_descriptor(&self, text: &mut RuleText, label: &str, descriptor: &str) {
        if let Some(value) = self.descriptor(descriptor) {
            text.push_str(" ");
            text.push_str(label);
            text.push_str(": ");
            text.push(&value);
            text.push_str(";");
        }
    }
}

/// Takes in a change of the descriptors of `rule`, an @font-face rule of `sheet`.
pub(crate) fn handle_descriptor_change(
    vm: &Vm,
    sheet: &NativeStyleSheet,
    rule: &NativeRule,
    src_changed: bool,
    affects_font_matching: bool,
) {
    flush_deferred_style_change_events(on_main_thread(vm), sheet);
    let id = sheet.font_face_rule_id(rule.cssom_identity());
    let connected = font_computer_of_sheet(vm, sheet)
        .and_then(|font_computer| Some((font_computer, font_computer.connected_font_face(id)?)));
    let Some((font_computer, font_face)) = connected else {
        synchronize_fonts_after_rule_change(vm, sheet);
        return;
    };

    let descriptors = FontFaceRuleDescriptors::of(rule);
    if !descriptors.are_valid() {
        font_face.disconnect_from_css_rule(vm);
        return;
    }

    if src_changed {
        // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
        // If a @font-face rule has its src descriptor changed to a new value, the original connected FontFace object
        // must stop being CSS-connected. A new FontFace reflecting its new src must be created and CSS-connected to the
        // @font-face.
        font_face.disconnect_from_css_rule(vm);
        font_computer.connect_font_face(vm, sheet, id, &descriptors);
        return;
    }

    if affects_font_matching {
        font_computer.unregister_font_face(vm, font_face);
    }

    // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
    // any change made to a @font-face descriptor is immediately reflected in the corresponding FontFace attribute
    font_face.reparse_connected_css_font_face_rule_descriptors(vm, &descriptors);

    if affects_font_matching {
        font_computer.register_font_face(vm, font_face);
        return;
    }

    // A descriptor that leaves the face's matching key alone, such as unicode-range or font-display, still changes
    // what selecting the face answers with, in ways a cascade's fonts alone do not show. Such an edit is rare, so every
    // cascade of the family goes.
    font_computer.did_load_font(vm, &font_face.family_name());
}
