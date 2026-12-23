/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSScopeRule, https://drafts.csswg.org/css-cascade-6/#the-cssscoperule-interface

use super::css_grouping_rule::CSSGroupingRule;
use super::css_rule::impl_rule_wrappable;
use super::css_rule::{CSSRule, RuleText, serialize_block_of_rules};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::NativeRule;
use std::rc::Rc;

#[derive(Trace)]
pub(crate) struct CSSScopeRule {
    grouping_rule: CSSGroupingRule,
}

impl_rule_wrappable!(CSSScopeRule);

impl Inherits<CSSGroupingRule> for CSSScopeRule {
    fn parent(&self) -> &CSSGroupingRule {
        &self.grouping_rule
    }
}

impl CSSScopeRule {
    pub(crate) fn create(vm: &Vm, native_rule: Rc<NativeRule>) -> Ref<Self> {
        allocate(vm, |_| Self {
            grouping_rule: CSSGroupingRule::new(native_rule),
        })
    }

    pub(crate) fn rule(&self) -> &CSSRule {
        self.grouping_rule.rule()
    }

    pub(crate) fn grouping_rule(&self) -> &CSSGroupingRule {
        &self.grouping_rule
    }

    fn scope_texts(&self) -> (Option<Utf16String>, Option<Utf16String>) {
        self.rule()
            .native_rule()
            .scope_selector_texts()
            .expect("a @scope rule has a scope")
    }

    // https://drafts.csswg.org/css-cascade-6/#dom-cssscoperule-start
    pub(crate) fn start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.scope_texts().0)
    }

    // https://drafts.csswg.org/css-cascade-6/#dom-cssscoperule-end
    pub(crate) fn end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.scope_texts().1)
    }

    // https://drafts.csswg.org/cssom/#serialize-a-css-rule
    pub(crate) fn serialized(&self, vm: &Vm) -> Utf16String {
        // AD-HOC: There is no spec for this yet.
        let mut text = RuleText::new("@scope");
        let (start, end) = self.scope_texts();
        if let Some(start) = start {
            text.push_str(" (");
            text.push(&start);
            text.push_str(")");
        }
        if let Some(end) = end {
            text.push_str(" to (");
            text.push(&end);
            text.push_str(")");
        }
        serialize_block_of_rules(text, vm, self.grouping_rule.child_rules(vm))
    }
}
