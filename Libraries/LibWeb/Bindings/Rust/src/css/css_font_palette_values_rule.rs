/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSFontPaletteValuesRule, https://drafts.csswg.org/css-fonts-4/#om-fontpalettevalues

use super::css_rule::CSSRule;
use super::css_rule::RuleText;
use super::css_rule::impl_rule_wrappable;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::NativeRule;
use libweb_rust::cssom::serialize_identifier;
use std::rc::Rc;

#[derive(Trace)]
pub(crate) struct CSSFontPaletteValuesRule {
    rule: CSSRule,
}

impl_rule_wrappable!(CSSFontPaletteValuesRule);

impl Inherits<CSSRule> for CSSFontPaletteValuesRule {
    fn parent(&self) -> &CSSRule {
        &self.rule
    }
}

impl CSSFontPaletteValuesRule {
    pub(crate) fn create(vm: &Vm, native_rule: Rc<NativeRule>) -> Ref<Self> {
        allocate(vm, |_| Self {
            rule: CSSRule::new(native_rule),
        })
    }

    pub(crate) fn rule(&self) -> &CSSRule {
        &self.rule
    }

    // https://drafts.csswg.org/css-fonts-4/#dom-cssfontpalettevaluesrule-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.rule.native_rule().font_palette_values_name())
    }

    // https://drafts.csswg.org/css-fonts-4/#dom-cssfontpalettevaluesrule-fontfamily
    pub(crate) fn font_family(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.rule.native_rule().font_palette_values_descriptor("font-family"))
    }

    // https://drafts.csswg.org/css-fonts-4/#dom-cssfontpalettevaluesrule-basepalette
    pub(crate) fn base_palette(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.rule.native_rule().font_palette_values_descriptor("base-palette"))
    }

    // https://drafts.csswg.org/css-fonts-4/#dom-cssfontpalettevaluesrule-overridecolors
    pub(crate) fn override_colors(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self
            .rule
            .native_rule()
            .font_palette_values_descriptor("override-colors"))
    }

    pub(crate) fn serialized(&self, _: &Vm) -> Utf16String {
        let native_rule = self.rule.native_rule();
        let mut text = RuleText::new("@font-palette-values ");
        text.push(&serialize_identifier(&native_rule.font_palette_values_name()));
        text.push_str(" {");
        for name in ["font-family", "base-palette", "override-colors"] {
            let value = native_rule.font_palette_values_descriptor(name);
            if !value.is_empty() {
                text.push_str(" ");
                text.push_str(name);
                text.push_str(": ");
                text.push(&value);
                text.push_str(";");
            }
        }
        text.push_str(" }");
        text.finish()
    }
}
