/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSKeyframesRule, https://drafts.csswg.org/css-animations/#interface-csskeyframesrule

use super::css_keyframe_rule::CSSKeyframeRule;
use super::css_rule::impl_rule_wrappable;
use super::css_rule::{AnyCSSRule, RuleText};
use super::css_rule::{CSSRule, css_style_sheet, on_main_thread};
use super::css_rule_list::CSSRuleList;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use ak::Utf16String;
use libjs_rust::api::GcRefCell;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::NativeRule;
use libweb_rust::cssom::{
    is_valid_animation_name, parse_a_keyframe_rule, serialize_identifier, serialize_string_value,
};
use std::rc::Rc;

#[derive(Trace)]
pub(crate) struct CSSKeyframesRule {
    rule: CSSRule,
    rules: GcRefCell<Option<Ref<CSSRuleList>>>,
}

impl_rule_wrappable!(CSSKeyframesRule);

impl Inherits<CSSRule> for CSSKeyframesRule {
    fn parent(&self) -> &CSSRule {
        &self.rule
    }
}

impl CSSKeyframesRule {
    pub(crate) fn create(vm: &Vm, native_rule: Rc<NativeRule>) -> Ref<Self> {
        allocate(vm, |_| Self {
            rule: CSSRule::new(native_rule),
            rules: GcRefCell::new(None),
        })
    }

    pub(crate) fn rule(&self) -> &CSSRule {
        &self.rule
    }

    pub(crate) fn existing_css_rules(&self) -> Option<Ref<CSSRuleList>> {
        *self.rules.borrow()
    }

    pub(crate) fn child_rules(&self, vm: &Vm) -> Ref<CSSRuleList> {
        if let Some(rules) = self.existing_css_rules() {
            return rules;
        }
        let native_rules = self
            .rule
            .native_rule()
            .cssom_children()
            .expect("a @keyframes rule has keyframes");
        let rules = CSSRuleList::create_for_rule(vm, native_rules, self.rule.object());
        *self.rules.borrow_mut(vm) = Some(rules);
        rules
    }

    fn native_length(&self) -> usize {
        self.rule
            .native_rule()
            .cssom_children()
            .expect("a @keyframes rule has keyframes")
            .cssom_length()
    }

    fn keyframe(&self, vm: &Vm, index: usize) -> Option<Ref<CSSKeyframeRule>> {
        if index >= self.native_length() {
            return None;
        }
        match self.child_rules(vm).rule_at(vm, index) {
            AnyCSSRule::CSSKeyframeRule(keyframe) => Some(keyframe),
            _ => None,
        }
    }

    fn keyframes_changed(&self) {
        if let Some(sheet) = self.rule.parent_sheet() {
            libweb_rust::sheet_input::keyframes_rule_changed(
                on_main_thread(),
                css_style_sheet(&sheet).native(),
                self.rule.native_rule(),
            );
        }
    }

    // https://drafts.csswg.org/css-animations/#dom-csskeyframesrule-name
    pub(crate) fn name(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.rule.native_rule().keyframes_name())
    }

    // https://drafts.csswg.org/css-animations/#dom-csskeyframesrule-name
    pub(crate) fn set_name(&self, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        let native_rule = self.rule.native_rule();
        if native_rule.keyframes_name() == value {
            return Ok(());
        }
        let sheet = self.rule.parent_sheet();
        let sheet = sheet.as_ref().map(css_style_sheet);
        if let Some(sheet) = &sheet {
            libweb_rust::sheet_input::keyframes_rule_will_rename(cx, sheet.native(), native_rule);
        }
        native_rule.set_keyframes_name(&value);
        if let Some(sheet) = &sheet {
            libweb_rust::sheet_input::keyframes_rule_renamed(cx, sheet.native(), native_rule);
        }
        Ok(())
    }

    // https://drafts.csswg.org/css-animations/#dom-csskeyframesrule-cssrules
    pub(crate) fn css_rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSRuleList>> {
        Ok(self.child_rules(cx.vm()))
    }

    // https://drafts.csswg.org/css-animations/#dom-csskeyframesrule-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.native_length()).expect("a rule has fewer than 2^32 keyframes"))
    }

    // https://drafts.csswg.org/css-animations/#interface-csskeyframesrule
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Ref<CSSKeyframeRule>> {
        Ok(self
            .keyframe(cx.vm(), index as usize)
            .expect("the bindings check the index"))
    }

    // https://drafts.csswg.org/css-animations/#interface-csskeyframesrule-appendrule
    pub(crate) fn append_rule(&self, _: &BrandedCallContext<'_>, rule: Utf16String) -> WebIdlResult<()> {
        // The appendRule method appends the passed CSSKeyframeRule at the end of the keyframes rule.
        let Some(parsed_rule) = parse_a_keyframe_rule(&rule) else {
            return Ok(());
        };
        let children = self
            .rule
            .native_rule()
            .cssom_children()
            .expect("a @keyframes rule has keyframes");
        children.cssom_append_rule(parsed_rule);
        self.keyframes_changed();
        Ok(())
    }

    // https://drafts.csswg.org/css-animations-1/#interface-csskeyframesrule-deleterule
    pub(crate) fn delete_rule(&self, cx: &BrandedCallContext<'_>, select: Utf16String) -> WebIdlResult<()> {
        // The deleteRule method deletes the last declared CSSKeyframeRule matching the specified keyframe selector. If
        // no matching rule exists, the method does nothing.
        let native_rule = self.rule.native_rule();
        let Some(index) = native_rule.find_keyframe(&select) else {
            return Ok(());
        };
        if let Some(rules) = self.existing_css_rules() {
            rules.remove_a_css_rule_without_validation(cx.vm(), index);
        } else {
            native_rule
                .cssom_children()
                .expect("a @keyframes rule has keyframes")
                .cssom_remove(index);
        }
        self.keyframes_changed();
        Ok(())
    }

    // https://drafts.csswg.org/css-animations-1/#interface-csskeyframesrule-findrule
    pub(crate) fn find_rule(
        &self,
        cx: &BrandedCallContext<'_>,
        select: Utf16String,
    ) -> WebIdlResult<Option<Ref<CSSKeyframeRule>>> {
        // The findRule returns the last declared CSSKeyframeRule matching the specified keyframe selector. If no
        // matching rule exists, the method does nothing.
        let index = self.rule.native_rule().find_keyframe(&select);
        Ok(index.and_then(|index| self.keyframe(cx.vm(), index)))
    }

    pub(crate) fn serialized(&self, vm: &Vm) -> Utf16String {
        let mut text = RuleText::new("@keyframes ");

        // https://drafts.csswg.org/css-animations-1/#keyframes
        // When serialized, the value is serialized as an <ident> unless it’s a disallowed keyword, in which case
        // it’s serialized as a <string>.
        let name = self.rule.native_rule().keyframes_name();
        if is_valid_animation_name(&name) {
            text.push(&serialize_identifier(&name));
        } else {
            text.push(&serialize_string_value(&name));
        }

        text.push_str(" { ");
        let rules = self.child_rules(vm);
        for index in 0..rules.native_length() {
            text.push(&rules.rule_at(vm, index).serialized(vm));
            text.push_str(" ");
        }
        text.push_str("}");
        text.finish()
    }
}
