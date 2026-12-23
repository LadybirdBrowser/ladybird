/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSRuleList, https://drafts.csswg.org/cssom/#the-cssrulelist-interface

use core::ffi::c_void;
use std::collections::HashMap;
use std::rc::Rc;

use libjs_rust::api::{GcRefCell, MarkedVec, Trace, Visitor, Vm};
use libweb_rust::{NativeRuleList, NativeRuleType};

use super::css_rule::AnyCSSRule;
use super::css_style_sheet::CSSStyleSheet;
use super::font_computer::disconnect_font_faces_in_rule;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    /// The CSSImportRule of the @import rule with the identity in the CSS::StyleSheetState.
    fn web_css_sheet_state_import_rule(companion: *const c_void, identity: u64) -> *mut c_void;
}

/// The objects of the rules of a list that have one, by the identity of the rule.
#[derive(Default)]
struct RuleObjects(HashMap<u64, AnyCSSRule>);

// SAFETY: Forwards to every object.
unsafe impl Trace for RuleObjects {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for object in self.0.values() {
            object.trace(visitor);
        }
    }
}

#[derive(Trace)]
pub(crate) struct CSSRuleList {
    #[gc(untraced)]
    rules: Rc<NativeRuleList>,
    objects: GcRefCell<RuleObjects>,
    owner_rule: Option<AnyCSSRule>,
    parent_style_sheet: GcRefCell<Option<Ref<CSSStyleSheet>>>,
}

impl Wrappable for CSSRuleList {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
    const OWNS_EXTERNAL_MEMORY: bool = true;

    fn external_memory_size(&self) -> usize {
        self.rules.cssom_external_memory_size()
    }
}

impl CSSRuleList {
    fn create(
        vm: &Vm,
        rules: Rc<NativeRuleList>,
        owner_rule: Option<AnyCSSRule>,
        parent_style_sheet: Option<Ref<CSSStyleSheet>>,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            rules,
            objects: GcRefCell::new(RuleObjects::default()),
            owner_rule,
            parent_style_sheet: GcRefCell::new(parent_style_sheet),
        })
    }

    /// The list of the rules of `sheet`.
    pub(crate) fn create_for_sheet(vm: &Vm, sheet: Ref<CSSStyleSheet>) -> Ref<Self> {
        Self::create(vm, sheet.native_rules(), None, Some(sheet))
    }

    /// The list of the child rules of `owner`.
    pub(crate) fn create_for_rule(vm: &Vm, rules: Rc<NativeRuleList>, owner: AnyCSSRule) -> Ref<Self> {
        Self::create(vm, rules, Some(owner), owner.parent_sheet())
    }

    pub(crate) fn native_rules(&self) -> &Rc<NativeRuleList> {
        &self.rules
    }

    pub(crate) fn native_length(&self) -> usize {
        self.rules.cssom_length()
    }

    fn existing_object(&self, identity: u64) -> Option<AnyCSSRule> {
        self.objects.borrow().0.get(&identity).copied()
    }

    /// The object of the rule at the index, which the first call creates.
    pub(crate) fn rule_at(&self, vm: &Vm, index: usize) -> AnyCSSRule {
        let identity = self.rules.cssom_identity_at(index);
        if let Some(object) = self.existing_object(identity) {
            return object;
        }

        let sheet = *self.parent_style_sheet.borrow();
        let rule = self.rules.cssom_rule_at(index);
        let object = if rule.cssom_type() == NativeRuleType::Import {
            let sheet = sheet.expect("only the list of a sheet holds @import rules");
            // SAFETY: The state is live, and LibWeb returns the live cell of the CSSImportRule of the rule.
            AnyCSSRule::CSSImportRule(unsafe {
                cell_from_abi(web_css_sheet_state_import_rule(sheet.native().companion(), identity))
            })
        } else {
            AnyCSSRule::create(vm, rule)
        };
        self.objects.borrow_mut(vm).0.insert(identity, object);
        if self.owner_rule.is_some() {
            object.set_parent_rule(vm, self.owner_rule);
        } else {
            object.set_parent_style_sheet(vm, sheet);
        }
        object
    }

    fn rule_objects<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, AnyCSSRule> {
        let objects = MarkedVec::new(vm);
        for object in self.objects.borrow().0.values() {
            objects.push(*object);
        }
        objects
    }

    pub(crate) fn set_parent_style_sheet(&self, vm: &Vm, sheet: Option<Ref<CSSStyleSheet>>) {
        *self.parent_style_sheet.borrow_mut(vm) = sheet;
        for object in self.rule_objects(vm).values().iter() {
            object.set_parent_style_sheet(vm, sheet);
        }
    }

    /// Replaces the rules of the list with those of the other list, whose objects are new.
    pub(crate) fn set_rules(&self, vm: &Vm, rules: &NativeRuleList) {
        for object in self.rule_objects(vm).values().iter() {
            object.set_parent_style_sheet(vm, None);
        }
        self.rules.cssom_replace(rules);
        self.objects.borrow_mut(vm).0.clear();
    }

    /// What a change of the rules of a sheet means for the sheet: only the list of the sheet itself has no owner rule.
    fn notify_change(&self) {
        if self.owner_rule.is_some() {
            return;
        }
        if let Some(sheet) = *self.parent_style_sheet.borrow() {
            libweb_rust::sheet_input::rules_changed(super::css_rule::on_main_thread(), sheet.native());
        }
    }

    // https://drafts.csswg.org/cssom/#remove-a-css-rule
    pub(crate) fn remove_a_css_rule_without_validation(&self, vm: &Vm, index: usize) {
        assert!(index < self.native_length(), "the caller validated the index");

        let old_rule = self.rules.cssom_rule_at(index);
        let identity = old_rule.cssom_identity();
        let old_object = self.existing_object(identity);

        // https://drafts.csswg.org/css-font-loading/#font-face-css-connection
        // If a @font-face rule is removed from the document, its corresponding FontFace object is no longer
        // CSS-connected. The connection is not restorable by any means (but adding the @font-face back to the
        // stylesheet will create a brand new FontFace object which is CSS-connected).
        if let Some(sheet) = *self.parent_style_sheet.borrow() {
            disconnect_font_faces_in_rule(vm, sheet.native(), &old_rule);
        }

        // 5. Remove rule old rule from list at the zero-indexed position index.
        self.rules.cssom_remove(index);
        self.objects.borrow_mut(vm).0.remove(&identity);

        // 6. Set old rule’s parent CSS rule and parent CSS style sheet to null.
        // NB: We set the parent stylesheet to null within set_parent_rule.
        if let Some(old_object) = old_object {
            old_object.set_parent_rule(vm, None);
        }

        self.notify_change();
    }

    // https://drafts.csswg.org/cssom/#dom-cssrulelist-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<AnyCSSRule>> {
        let vm = cx.vm();
        let index = index as usize;
        if index >= self.native_length() {
            return Ok(None);
        }
        Ok(Some(self.rule_at(vm, index)))
    }

    // https://drafts.csswg.org/cssom/#dom-cssrulelist-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(u32::try_from(self.native_length()).expect("a list has fewer than 2^32 rules"))
    }
}
