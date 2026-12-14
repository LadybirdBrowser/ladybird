/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSGroupingRule, https://drafts.csswg.org/cssom/#the-cssgroupingrule-interface

use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::{NativeRule, RuleInsertionResult, RuleRemovalResult, cssom};

use super::css_rule::{CSSRule, css_style_sheet, native_rules_of_sheet};
use super::css_rule_list::CSSRuleList;
use crate::bindings::interface::{Inherits, Ref, Wrappable};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

#[derive(Trace)]
pub(crate) struct CSSGroupingRule {
    rule: CSSRule,
    /// The list of the child rules, which the first read makes, as most style rules nest none.
    rules: GcRefCell<Option<Ref<CSSRuleList>>>,
}

impl Wrappable for CSSGroupingRule {}

impl Inherits<CSSRule> for CSSGroupingRule {
    fn parent(&self) -> &CSSRule {
        &self.rule
    }
}

pub(crate) fn insertion_error(result: RuleInsertionResult) -> WebIdlResult<()> {
    match result {
        RuleInsertionResult::Success => Ok(()),
        RuleInsertionResult::IndexSizeError => Err(Exception::index_size_error(Utf16String::from_utf8(
            "CSS rule index out of bounds.",
        ))),
        RuleInsertionResult::HierarchyRequestError => Err(Exception::Dom(
            "HierarchyRequestError",
            Utf16String::from_utf8("Cannot insert rule at specified index."),
        )),
        RuleInsertionResult::InvalidStateError => Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8("Cannot insert @namespace rule into a stylesheet with non-namespace/import rules"),
        )),
    }
}

/// https://drafts.csswg.org/cssom/#remove-a-css-rule
pub(crate) fn validate_rule_removal(result: RuleRemovalResult) -> WebIdlResult<()> {
    match result {
        RuleRemovalResult::Success => Ok(()),
        RuleRemovalResult::IndexSizeError => Err(Exception::index_size_error(Utf16String::from_utf8(
            "CSS rule index out of bounds.",
        ))),
        RuleRemovalResult::InvalidStateError => Err(Exception::Dom(
            "InvalidStateError",
            Utf16String::from_utf8("Cannot remove @namespace rule from a stylesheet with non-namespace/import rules."),
        )),
    }
}

impl CSSGroupingRule {
    pub(crate) fn new(native_rule: Rc<NativeRule>) -> Self {
        Self {
            rule: CSSRule::new(native_rule),
            rules: GcRefCell::new(None),
        }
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
            .expect("a grouping rule has child rules");
        let rules = CSSRuleList::create_for_rule(vm, native_rules, self.rule.object());
        *self.rules.borrow_mut(vm) = Some(rules);
        rules
    }

    // https://drafts.csswg.org/cssom/#dom-cssgroupingrule-cssrules
    pub(crate) fn css_rules(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<CSSRuleList>> {
        Ok(self.child_rules(cx.vm()))
    }

    // https://drafts.csswg.org/cssom/#dom-cssgroupingrule-insertrule
    pub(crate) fn insert_rule(&self, cx: &BrandedCallContext<'_>, rule: Utf16String, index: u32) -> WebIdlResult<u32> {
        // The insertRule(rule, index) method must return the result of invoking insert a CSS rule rule into the child
        // CSS rules at index, with the nested flag set.
        let vm = cx.vm();
        let rules = self.child_rules(vm);

        // https://drafts.csswg.org/cssom/#insert-a-css-rule
        // 1. Set length to the number of items in list.
        let length = rules.native_length();

        // 2. If index is greater than length, then throw an IndexSizeError exception.
        if index as usize > length {
            return Err(Exception::index_size_error(Utf16String::from_utf8(
                "CSS rule index out of bounds.",
            )));
        }

        // 3. Set new rule to the results of performing parse a CSS rule on argument rule.
        // 4. If new rule is a syntax error, and nested is set, perform the following substeps:
        let mut ancestors = vec![self.rule.native_rule().cssom_type()];
        let mut parent = self.rule.parent_rule_object();
        while let Some(rule) = parent {
            ancestors.push(rule.native_rule().cssom_type());
            parent = rule.parent_rule_object();
        }
        let sheet_rules = self.rule.parent_sheet().as_ref().map(native_rules_of_sheet);
        // 5. If new rule is a syntax error, throw a SyntaxError exception.
        let new_rule = cssom::parse_a_nested_rule_to_insert(&rule, &ancestors, sheet_rules.as_deref())
            .map_err(|message| Exception::syntax_error(Utf16String::from_utf8(message)))?;

        insertion_error(
            rules
                .native_rules()
                .cssom_insert_rule(index as usize, Rc::clone(&new_rule), true),
        )?;

        self.nested_rules_changed(cx, Some(&new_rule), None);
        Ok(index)
    }

    // https://drafts.csswg.org/cssom/#dom-cssgroupingrule-deleterule
    pub(crate) fn delete_rule(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<()> {
        // The deleteRule(index) method must remove a CSS rule from the child CSS rules at index.
        let vm = cx.vm();
        let rules = self.child_rules(vm);
        let index = index as usize;
        validate_rule_removal(rules.native_rules().cssom_validate_removal(index))?;
        let removed_rule = rules.native_rules().cssom_rule_at(index);
        rules.remove_a_css_rule_without_validation(vm, index);

        self.nested_rules_changed(cx, None, Some(&removed_rule));
        Ok(())
    }

    fn nested_rules_changed(
        &self,
        cx: &BrandedCallContext<'_>,
        inserted: Option<&NativeRule>,
        removed: Option<&NativeRule>,
    ) {
        if let Some(sheet) = self.rule.parent_sheet() {
            let native = self.rule.native_rule();
            libweb_rust::sheet_input::nested_rules_changed(
                cx,
                css_style_sheet(&sheet).native(),
                native,
                inserted,
                removed,
            );
        }
    }
}
