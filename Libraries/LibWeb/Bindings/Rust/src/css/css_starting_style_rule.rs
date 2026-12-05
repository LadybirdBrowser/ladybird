/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStartingStyleRule, https://drafts.csswg.org/css-transitions-2/#the-cssstartingstylerule-interface

use super::css_grouping_rule::CSSGroupingRule;
use super::css_rule::impl_rule_wrappable;
use super::css_rule::{CSSRule, RuleText, serialize_block_of_rules};
use crate::bindings::interface::{Inherits, Ref, allocate};
use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libweb_rust::NativeRule;
use std::rc::Rc;

#[derive(Trace)]
pub(crate) struct CSSStartingStyleRule {
    grouping_rule: CSSGroupingRule,
}

impl_rule_wrappable!(CSSStartingStyleRule);

impl Inherits<CSSGroupingRule> for CSSStartingStyleRule {
    fn parent(&self) -> &CSSGroupingRule {
        &self.grouping_rule
    }
}

impl CSSStartingStyleRule {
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

    // https://drafts.csswg.org/cssom/#serialize-a-css-rule
    pub(crate) fn serialized(&self, vm: &Vm) -> Utf16String {
        // AD-HOC: There is no spec for this yet, so this follows the other grouping rules.
        serialize_block_of_rules(RuleText::new("@starting-style"), vm, self.grouping_rule.child_rules(vm))
    }
}
