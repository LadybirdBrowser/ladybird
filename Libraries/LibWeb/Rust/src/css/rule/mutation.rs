/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::read::RuleRef;
use super::{NativeRule, NativeRuleList, NativeRuleType, RulePayload};
use crate::css::style_sheet::NativeStyleSheet;
use std::ops::ControlFlow;
use std::rc::Rc;

pub(crate) struct RulePosition {
    pub sheet: Rc<NativeStyleSheet>,
    list: Rc<NativeRuleList>,
    index: usize,
}

impl RulePosition {
    pub(super) fn with_rule<T>(&self, read: impl FnOnce(RuleRef<'_>) -> T) -> T {
        self.list.with_rule(self.index, read)
    }
}

pub(crate) struct Insertion {
    pub target: RulePosition,
    pub ancestors: Vec<RulePosition>,
}

impl Insertion {
    pub(crate) fn locate(
        root: &NativeStyleSheet,
        source: &NativeStyleSheet,
        mut parent: Option<Rc<NativeRule>>,
        index: usize,
    ) -> Option<Self> {
        let mut sheet = source.retained();
        let list = |sheet: &NativeStyleSheet, parent: &Option<Rc<NativeRule>>| match parent {
            Some(rule) => rule.children.get().cloned(),
            None => Some(sheet.native_rules()),
        };
        let target = RulePosition {
            list: list(source, &parent)?,
            index,
            sheet: sheet.clone(),
        };
        let mut ancestors = Vec::new();
        loop {
            let identity = if let Some(rule) = parent {
                parent = rule.parent();
                rule.identity
            } else if !std::ptr::eq(root, &raw const *sheet) {
                let identity = sheet.with_owner_import(|import| import.rule().identity)?;
                sheet = sheet.parent()?;
                identity
            } else {
                break;
            };
            let list = list(&sheet, &parent)?;
            ancestors.push(RulePosition {
                index: list.position_of(identity)?,
                list,
                sheet: sheet.clone(),
            });
        }
        Some(Self { target, ancestors })
    }

    pub(crate) fn needs_scope_root(&self) -> bool {
        fn implicit(rule: RuleRef<'_>) -> bool {
            rule.scope().is_some_and(|scope| scope.start.is_none())
        }
        self.ancestors.iter().any(|position| position.with_rule(implicit))
            || self.target.with_rule(|rule| {
                implicit(rule)
                    || rule.rule_type() == NativeRuleType::Import
                    || match rule {
                        RuleRef::Materialized(rule) => rule
                            .children
                            .get()
                            .is_some_and(|list| super::read::rule_list_has_implicit_scope(list)),
                        RuleRef::Shared(..) => false,
                    }
            })
    }

    pub(crate) fn successor(&self, mut published: impl FnMut(u64) -> bool) -> u64 {
        fn first(
            rule: RuleRef<'_>,
            sheet: &NativeStyleSheet,
            published: &mut impl FnMut(u64) -> bool,
            result: &mut u64,
        ) -> ControlFlow<()> {
            use NativeRuleType::*;
            match rule.rule_type() {
                Import => {
                    if let Some(imported) = sheet.imported_sheet(rule.identity()) {
                        return imported
                            .rules()
                            .visit_rules(&mut |child| first(child, &imported, published, result));
                    }
                }
                Style | NestedDeclarations | FontFeatureValues | CounterStyle | Function | Property | Keyframes => {
                    if published(rule.identity()) {
                        *result = rule.identity();
                        return ControlFlow::Break(());
                    }
                    if rule.rule_type() != Style {
                        return ControlFlow::Continue(());
                    }
                }
                LayerStatement | Namespace | FontFace | FontPaletteValues | PositionTry | Page => {
                    return ControlFlow::Continue(());
                }
                _ => {}
            }
            rule.visit_children(&mut |child| first(child, sheet, published, result))
        }
        let mut result = 0;
        for position in std::iter::once(&self.target).chain(&self.ancestors) {
            for index in position.index + 1..position.list.len() {
                if position
                    .list
                    .with_rule(index, |rule| first(rule, &position.sheet, &mut published, &mut result))
                    .is_break()
                {
                    return result;
                }
            }
        }
        result
    }
}

// A false continuation skips descendants. Keyframe blocks belong to their definition and never
// occupy independent positions in the cascade program. Import conditions do not change ordering.
fn visit_rule(
    rule: &NativeRule,
    sheet: &NativeStyleSheet,
    detached_import: Option<&NativeStyleSheet>,
    visit: &mut impl FnMut(&NativeRule) -> ControlFlow<(), bool>,
) -> ControlFlow<()> {
    if !visit(rule)? {
        return ControlFlow::Continue(());
    }
    if rule.rule_type == NativeRuleType::Import {
        let imported = sheet.imported_sheet(rule.identity);
        if let Some(imported) = detached_import.or(imported.as_deref()) {
            visit_list(imported.rules(), imported, visit)?;
        }
    } else if rule.rule_type != NativeRuleType::Keyframes
        && let Some(children) = rule.children.get()
    {
        visit_list(children, sheet, visit)?;
    }
    ControlFlow::Continue(())
}

fn visit_list(
    list: &NativeRuleList,
    sheet: &NativeStyleSheet,
    visit: &mut impl FnMut(&NativeRule) -> ControlFlow<(), bool>,
) -> ControlFlow<()> {
    for rule in list.materialized_rules().iter() {
        visit_rule(rule, sheet, None, visit)?;
    }
    ControlFlow::Continue(())
}

/// The identity of the first rule after the subtree of the rule `identity` that is `published`, or 0 for none.
pub(crate) fn successor(sheet: &NativeStyleSheet, identity: u64, mut published: impl FnMut(u64) -> bool) -> u64 {
    fn walk(
        rule: RuleRef<'_>,
        sheet: &NativeStyleSheet,
        identity: u64,
        found: &mut bool,
        published: &mut impl FnMut(u64) -> bool,
    ) -> ControlFlow<u64> {
        if rule.identity() == identity {
            *found = true;
            return ControlFlow::Continue(());
        }
        if *found && published(rule.identity()) {
            return ControlFlow::Break(rule.identity());
        }
        let mut successor = ControlFlow::Continue(());
        let mut visit = |child: RuleRef<'_>, sheet: &NativeStyleSheet| {
            successor = walk(child, sheet, identity, found, published);
            successor.map_break(|_| ())
        };
        if rule.rule_type() == NativeRuleType::Import {
            if let Some(imported) = sheet.imported_sheet(rule.identity()) {
                let _ = imported.rules().visit_rules(&mut |child| visit(child, &imported));
            }
        } else if rule.rule_type() != NativeRuleType::Keyframes {
            let _ = rule.visit_children(&mut |child| visit(child, sheet));
        }
        successor
    }
    let mut found = false;
    let mut successor = 0;
    let _ = sheet.rules().visit_rules(&mut |rule| {
        walk(rule, sheet, identity, &mut found, &mut published).map_break(|identity| successor = identity)
    });
    successor
}

/// Snapshot native owners before any host notifications or engine mutation can reenter.
///
/// # Safety
/// The root and all descendants must belong to live Rc allocations.
pub(crate) unsafe fn removed_rules(
    rule: &NativeRule,
    sheet: &NativeStyleSheet,
    detached_import: Option<&NativeStyleSheet>,
) -> Vec<Rc<NativeRule>> {
    let mut rules = Vec::new();
    let _ = visit_rule(rule, sheet, detached_import, &mut |rule| {
        let pointer = std::ptr::from_ref(rule);
        unsafe { Rc::increment_strong_count(pointer) };
        rules.push(unsafe { Rc::from_raw(pointer) });
        ControlFlow::Continue(true)
    });
    rules
}

pub(crate) fn layer_order_can_change(list: &NativeRuleList, index: usize, inserted: bool, rule: RuleRef<'_>) -> bool {
    let Some(names) = rule.layer_names() else { return true };
    let siblings = list.materialized_rules();
    let after = index + usize::from(inserted);
    names.names.iter().any(|name| {
        let name = name.units();
        let declares = |sibling: &Rc<NativeRule>| {
            RuleRef::Materialized(sibling)
                .layer_names()
                .is_some_and(|names| names.names.iter().any(|other| other.units() == name))
        };
        // An adjacent block of the same name keeps the first mention in place even at index zero.
        name.is_empty()
            || !(siblings[..index].iter().rev().any(declares)
                || (names.names.len() == 1
                    && siblings
                        .get(after)
                        .is_some_and(|next| next.rule_type == NativeRuleType::LayerBlock && declares(next))))
    })
}

pub(crate) fn declares_layer(rule: &NativeRule) -> bool {
    matches!(
        rule.rule_type,
        NativeRuleType::LayerStatement | NativeRuleType::LayerBlock
    ) || matches!(&rule.payload, RulePayload::Import { data, .. } if data.layer.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::media_list::MediaList;
    use crate::css::parser::syntax_parser::parse_shared_stylesheet;
    use crate::css::parser::value_parser::ParseContext;

    fn sheet(source: &str) -> Rc<NativeStyleSheet> {
        let units: Vec<_> = source.encode_utf16().collect();
        let view = crate::css::css_tokenizer::TokenizerInput::Utf16(&units);
        // All context fields are booleans, integers, or nullable pointers.
        let context = ParseContext::default();
        let parsed = parse_shared_stylesheet(view, Some(&context));
        let rules = crate::css::rule::NativeRuleList::from_parsed(parsed);
        let media = MediaList::new(Default::default());
        NativeStyleSheet::new(rules, media)
    }

    #[test]
    fn a_successor_is_the_next_published_rule_after_uncompiled_ones() {
        let source = ".before {}".repeat(3) + ".inserted {}" + &"@layer empty;".repeat(3) + ".last {}";
        let sheet = sheet(&source);
        let list = sheet.rules();

        let last = list.rule_at(7);
        let insertion = Insertion::locate(&sheet, &sheet, None, 3).unwrap();
        let mut probes = 0;
        assert_eq!(
            insertion.successor(|id| {
                probes += 1;
                id == last.identity
            }),
            last.identity
        );
        assert_eq!(probes, 1);
    }

    #[test]
    fn repeated_layer_blocks_keep_their_place_unless_the_first_mention_moves() {
        let sheet = sheet("@layer a {} @layer b {} @layer a {} @layer a {} @layer {}");
        let list = sheet.rules();
        let changes = |i| list.with_rule(i, |rule| layer_order_can_change(list, i, true, rule));
        drop(list.materialized_rules());
        assert!(changes(0));
        assert!(changes(1));
        assert!(!changes(2));
        assert!(!changes(3));
        assert!(changes(4));
        let first = list.rule_at(0);
        list.remove(0);
        assert!(layer_order_can_change(list, 0, false, RuleRef::Materialized(&first)));
        let second = list.rule_at(1);
        list.remove(1);
        assert!(!layer_order_can_change(list, 1, false, RuleRef::Materialized(&second)));
    }

    #[test]
    fn imports_keep_their_own_order_among_layer_statements() {
        let sheet = sheet("@layer a; @import 'a.css'; @import 'b.css'; .last {}");
        let list = sheet.rules();
        let imports = || {
            sheet
                .import_rules()
                .into_iter()
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        assert_eq!(imports(), [1, 2]);
        let first = list.rule_at(1);
        list.remove(1);
        assert_eq!(imports(), [1]);
        list.insert(2, first);
        assert_eq!(imports(), [1, 2]);
    }

    #[test]
    fn successor_skips_the_inserted_subtree_and_uncompiled_rules() {
        let sheet = sheet("@media all { .一 {} .二 {} } @layer 空; @supports (display: grid) { .三 {} } .四 {}");
        let rules = sheet.rules().materialized_rules();
        let first = &rules[0];
        let inside = first.child_rules().unwrap().materialized_rules()[0].identity;
        let next = rules[2].child_rules().unwrap().materialized_rules()[0].identity;
        let last = rules[3].identity;
        let published = |identity| [inside, next, last].contains(&identity);
        assert_eq!(successor(&sheet, first.identity, published), next);
        assert_eq!(successor(&sheet, rules[2].identity, published), last);
        assert_eq!(successor(&sheet, last, published), 0);
        assert_eq!(successor(&sheet, 0, published), 0);
    }

    #[test]
    fn imports_participate_in_order_and_detached_subtree_retirement() {
        let root = sheet("@import '一.css' layer(外); .最後 {}");
        let imported = sheet("@import '二.css'; .途中 {}");
        let nested = sheet("@keyframes 動き { from { opacity: 0 } to { opacity: 1 } } .先頭 {}");
        let import = root.rules().materialized_rules()[0].clone();
        let nested_import = imported.rules().materialized_rules()[0].clone();
        let root = crate::css::style::scope_sheets::ScopeSheet::new(&root);
        root.attach_import_for_test(import.clone(), &imported);
        imported.set_import(nested_import.identity, Some(nested.clone()));
        let middle = imported.rules().materialized_rules()[1].identity;
        let last = root.rules().materialized_rules()[1].identity;
        let published = |identity| identity == middle || identity == last;
        assert_eq!(successor(&root, nested_import.identity, published), middle);
        assert_eq!(successor(&root, import.identity, published), last);
        let position = Insertion::locate(&root, &imported, None, 0).unwrap();
        assert_eq!(position.successor(published), middle);
        let position = Insertion::locate(&root, &imported, None, 1).unwrap();
        assert_eq!(position.successor(published), last);
        assert!(declares_layer(&import));
        assert!(!declares_layer(&nested_import));

        root.rules().remove(0);
        root.set_import(import.identity, None);
        let removed = unsafe { removed_rules(&import, &root, Some(&imported)) };
        let kinds: Vec<_> = removed.iter().map(|rule| rule.rule_type).collect();
        assert!(
            kinds
                == [
                    NativeRuleType::Import,
                    NativeRuleType::Import,
                    NativeRuleType::Keyframes,
                    NativeRuleType::Style,
                    NativeRuleType::Style
                ]
        );
        assert!(!removed.iter().any(|rule| rule.identity == last));
        assert_eq!(removed.last().unwrap().identity, middle);
    }
}
