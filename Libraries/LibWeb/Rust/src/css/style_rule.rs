/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::css_tokenizer::TokenizerInput;
use crate::css::declaration_block::{DeclarationBlock, SharedDeclarationBlock};
use crate::css::selector_parser::{
    RustParsedSelectorList, SelectorParsingMode, SelectorType, StyleNestingParent, parse_selector_list,
};
use std::cell::RefCell;

pub(crate) struct StyleRule {
    selectors: RefCell<RustParsedSelectorList>,
    pub(crate) declarations: DeclarationBlock,
}

impl StyleRule {
    pub(crate) fn new(selectors: RustParsedSelectorList, declarations: SharedDeclarationBlock) -> Self {
        Self {
            selectors: RefCell::new(selectors),
            declarations: DeclarationBlock::new(declarations),
        }
    }

    pub(crate) fn selectors(&self) -> RustParsedSelectorList {
        self.selectors.borrow().clone()
    }

    pub(crate) fn replace_selectors(&self, selectors: RustParsedSelectorList) {
        *self.selectors.borrow_mut() = selectors;
    }

    pub(crate) fn set_selector_text(
        &self,
        input: TokenizerInput<'_>,
        namespaces: &[TokenizerInput<'_>],
        declarations: crate::css::selector_arena::NamespaceDeclarations,
        nesting_parent: StyleNestingParent,
    ) -> bool {
        let selector_type = if nesting_parent == StyleNestingParent::None {
            SelectorType::Standalone
        } else {
            SelectorType::Relative
        };
        let Ok(selectors) = parse_selector_list(input, namespaces, selector_type, SelectorParsingMode::Standard) else {
            return false;
        };
        *self.selectors.borrow_mut() = selectors
            .adapt_for_nesting(nesting_parent)
            .into_list_declaring(nesting_parent, declarations);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::css_tokenizer::TokenizerInput;
    use crate::css::parser::syntax_parser::parse_shared_stylesheet;
    use crate::css::parser::value_parser::ParseContext;
    use crate::css::rule::{NativeRule, NativeRuleList, rust_rule_list_visit_images};
    use crate::css::selector::SelectorListRef;
    use crate::css::selector_parser::StyleNestingParent;
    use crate::css::selector_serialization::serialize_selector_without_namespaces;
    use std::ffi::c_void;
    use std::rc::Rc;

    fn rules(source: &str) -> Rc<NativeRuleList> {
        let units: Vec<_> = source.encode_utf16().collect();
        let source = crate::css::css_tokenizer::TokenizerInput::Utf16(&units);
        // All context fields are booleans, integers, or nullable pointers.
        let context = ParseContext::default();
        let parsed = parse_shared_stylesheet(source, Some(&context));
        crate::css::rule::NativeRuleList::from_parsed(parsed)
    }

    #[test]
    fn native_publication_and_image_discovery_keep_style_data_immutable() {
        use crate::css::style::StyleEngine;
        use crate::css::style::pipeline::rule_store::{CascadeOrigin, RuleKind};
        let rules = rules(".文字 { width: 13px; transition: width 1s; background-image: url(image.png); }");
        let rule = &rules.rule_at(0);
        let style = rule.style_rule();
        assert!(style.declarations.is_immutable());
        assert!(style.selectors().is_same_list(&style.selectors.borrow()));
        let declarations = rule.cascade_declarations().unwrap();
        assert!(SharedDeclarationBlock::ptr_eq(
            &declarations,
            &style.declarations.data()
        ));
        assert!(
            declarations
                .properties()
                .entries()
                .iter()
                .any(|entry| { crate::css::property_metadata::property_defines_a_css_transition(entry.property()) })
        );
        let mut engine = StyleEngine::new();
        let sheet = engine.add_sheet(CascadeOrigin::Author);
        let id = engine.add_non_matching_rule(sheet, None, RuleKind::Style);
        engine.publish_block_declarations(id, &declarations);
        extern "C" fn image(context: *mut c_void, _: *const c_void) {
            unsafe {
                *context.cast::<usize>() += 1;
            }
        }
        let mut images = 0_usize;
        unsafe {
            rust_rule_list_visit_images(&rules, (&raw mut images).cast(), image);
        }
        assert_eq!(images, 1);
        assert!(style.declarations.is_immutable());
    }

    /// The text of the only selector of the list.
    fn text(selectors: &SelectorListRef) -> String {
        assert_eq!(selectors.len(), 1);
        let selector = selectors.owned().next().unwrap();
        String::from_utf16_lossy(&serialize_selector_without_namespaces(&selector))
    }

    #[test]
    fn matching_selectors_follow_edits_and_reparenting() {
        let matching_text = |rule: &NativeRule| text(&rule.absolutized_selectors());
        let source = ".親 { @media all { & > .子 {} } color: red; } @scope (.root) { @media all {} }";
        let rules = rules(source);
        let other = NativeRuleList::from_parsed(rules.shared_contents().unwrap());
        let parent = rules.rule_at(0);
        let groups = parent.child_rules().unwrap();
        let group = groups.rule_at(0);
        let children = group.child_rules().unwrap();
        let child = children.rule_at(0);
        assert_eq!(matching_text(&child), ":is(.親) > .子");
        assert_eq!(matching_text(&child), ":is(.親) > .子");
        let edited: Vec<u16> = ".新".encode_utf16().collect();
        assert!(parent.set_selector_text(TokenizerInput::Utf16(&edited), None));
        assert_eq!(matching_text(&child), ":is(.新) > .子");
        assert_eq!(matching_text(&groups.rule_at(1)), ".新");
        let other_child = other.rule_at_path(&[0, 0, 0]);
        assert_eq!(matching_text(&other_child), ":is(.親) > .子");

        children.remove(0);
        assert!(child.nesting_parent_kind() == StyleNestingParent::None);
        assert_eq!(matching_text(&child), ":where(:scope) > .子");
        let scope = rules.rule_at(1);
        let scope_children = scope.child_rules().unwrap();
        scope_children.insert(1, child.clone());
        assert!(child.nesting_parent_kind() == StyleNestingParent::Scope);
        assert_eq!(matching_text(&child), ":where(:scope) > .子");
        let declarations = other.rule_at_path(&[0, 1]);
        other.rule_at(0).child_rules().unwrap().remove(1);
        let conditional = scope_children.rule_at(0);
        conditional.child_rules().unwrap().insert(0, declarations.clone());
        assert_eq!(matching_text(&declarations), ":where(:scope)");
        rules.clear();
        drop((scope, parent));
        assert!(child.nesting_parent_kind() == StyleNestingParent::None);
    }

    #[test]
    fn cascade_targets_retain_immutable_snapshots_without_promoting_style_owners() {
        use crate::css::media_list::MediaList;
        use crate::css::property_metadata::property_id;
        use crate::css::rule::rust_rule_list_clear;
        use crate::css::style::StyleEngine;
        use crate::css::style::pipeline::rule_store::{CascadeOrigin, RuleKind};
        use crate::css::style::rule_writes::publish_native_rule_declarations;
        use crate::css::style_sheet::NativeStyleSheet;

        let rules = rules(".文字 { width: 13px; --幅: 19px; }");
        let media = MediaList::new(Default::default());
        let source = NativeStyleSheet::new(rules.clone(), media);
        let source_lifetime = Rc::downgrade(&source);
        let source_identity = source.identity();
        let rule = rules.rule_at(0);
        let retained_rule = Rc::clone(&rule);
        let rule_lifetime = Rc::downgrade(&retained_rule);
        drop(retained_rule);
        let style = rule.style_rule();
        let mut engine = StyleEngine::new();
        let sheet = engine.add_sheet(CascadeOrigin::Author);
        let id = engine.add_non_matching_rule(sheet, None, RuleKind::Style);
        engine.register_native_rule(
            id,
            crate::css::rule::rust_rule_identity(&rule),
            source.identity(),
            std::sync::Arc::default(),
            Box::default(),
            false,
        );
        // NB: The engine reads the declarations through the rule, which holds the block published to it.
        publish_native_rule_declarations(&mut engine, rule.cascade_declarations(), id);
        let source_of = |engine: &StyleEngine| engine.rule_source(id);
        let target = source_of(&engine).unwrap();
        let snapshot = target.declarations;
        assert_eq!(target.sheet_identity, source_identity);
        assert!(style.declarations.is_immutable());
        assert!(SharedDeclarationBlock::ptr_eq(&snapshot, &style.declarations.data()));
        let identity = target.identity;

        let declarations = style.declarations.clone();
        assert!(declarations.remove(property_id::WIDTH));
        let owner = rule
            .declaration_owner_identity()
            .and_then(|identity| engine.native_rule_id(identity))
            .expect("the rule owns its declarations");
        publish_native_rule_declarations(&mut engine, rule.cascade_declarations(), owner);
        let target = source_of(&engine).unwrap();
        let edited_snapshot = target.declarations;
        assert_eq!(target.identity, identity);
        assert!(!SharedDeclarationBlock::ptr_eq(&snapshot, &edited_snapshot));
        drop(declarations);
        drop(rule);
        rust_rule_list_clear(&rules);
        drop(source);
        drop(rules);
        assert!(source_lifetime.upgrade().is_none());
        assert!(rule_lifetime.upgrade().is_none());
        // The program reads its published snapshot, not a live document-local rule record.
        let target = source_of(&engine).unwrap();
        assert!(SharedDeclarationBlock::ptr_eq(&edited_snapshot, &target.declarations));
        assert_eq!(target.identity, identity);
        assert_eq!(target.sheet_identity, source_identity);
        engine.remove_style_rule(id);
        assert!(source_of(&engine).is_none());
        drop(engine);
        assert!(
            snapshot
                .properties()
                .iter()
                .any(|property| property.property_id == property_id::WIDTH)
        );
        assert!(edited_snapshot.properties().is_empty());
        assert_eq!(
            snapshot.custom_properties().get(0).unwrap().name.units(),
            "--幅".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(
            edited_snapshot.custom_properties().get(0).unwrap().name.units(),
            snapshot.custom_properties().get(0).unwrap().name.units()
        );
    }

    #[test]
    fn retained_rules_share_mutation_without_changing_parsed_snapshots() {
        use crate::css::property_metadata::property_id;
        let rules = rules(".文字 { width: 13px; height: 19px; }");
        let rule = &rules.rule_at(0);
        let style = rule.style_rule();
        let snapshot = style.declarations.data();
        let fork = StyleRule::new(style.selectors(), style.declarations.data());
        assert!(style.declarations.is_immutable());
        assert!(fork.declarations.is_immutable());
        let retained_rule = Rc::clone(rule);
        let retained = retained_rule.style_rule();
        assert!(std::ptr::eq(style, retained));
        let declarations = retained.declarations.clone();
        assert!(declarations.remove(property_id::WIDTH));
        assert!(
            !style
                .declarations
                .data()
                .properties()
                .iter()
                .any(|property| property.property_id == property_id::WIDTH)
        );
        assert!(SharedDeclarationBlock::ptr_eq(&fork.declarations.data(), &snapshot));
        assert!(
            snapshot
                .properties()
                .iter()
                .any(|property| property.property_id == property_id::WIDTH)
        );
        let selectors: Vec<_> = ".編集".encode_utf16().collect();
        assert!(retained.set_selector_text(
            TokenizerInput::Utf16(&selectors),
            &[],
            Default::default(),
            StyleNestingParent::None
        ));
        assert!(style.selectors().is_same_list(&retained.selectors()));
        assert!(!style.selectors().is_same_list(&fork.selectors()));
    }
}
