/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the rules of a style scope define that is about the program rather than about any element. The host decides
//! which sheets a scope takes rules from, and in which order, and publishes what they define to the engine.

use super::animations::KeyframesRow;
use super::bridge::FfiCustomFunctionEntry;
use super::engine_calls::{EngineWrite, queue, with_engine};
use super::index::StyleAtomID;
use super::pipeline::rule_store::CascadeLayerID;
use super::position_try::{PositionTryRow, PositionTryRule};
use super::tree::TreeScopeID;
use super::{HashMap, host_atoms};
use crate::animations::keyframes::{KeyframeSet, ResourceContext};
use crate::css::declaration_block::SharedDeclarationBlock;
use crate::css::ffi_support::OwnedBox;
use crate::css::retained_fly_string::RetainedUtf16FlyString;
use crate::css::rule::read::NativeRuleView;
use crate::css::rule::{CompiledFunction, FfiRuleTraversalOrder, NativeRuleType};
use crate::css::style_sheet::NativeStyleSheet;
use crate::render_state::{BegunRead, DocumentHost};
use std::sync::Arc;

/// The keyframes each `@keyframes` name resolves to, the declarations each `@position-try` name resolves to, the
/// visible `@function` rules, and whether a size container query or a `@starting-style` rule is in play. Which rules
/// match and how cascade layers are ordered are the engine's answers and are not filed here. A scope's cache is what
/// each of its sheets defines, taken in sheet order.
#[derive(Default)]
pub struct StyleRuleCache {
    keyframes: KeyframesRow,
    /// https://drafts.csswg.org/css-anchor-position-1/#fallback-rule
    /// If multiple @position-try rules are declared with the same name, they cascade (overriding each other) the same
    /// as @keyframes rules do.
    /// NB: Which cascade layer wins is the engine's answer, so this keeps the last rule of each origin and layer.
    position_try: HashMap<Box<[u16]>, Vec<CachedPositionTry>>,
    functions: Vec<CachedFunction>,
    has_starting_style_rules: bool,
}

#[derive(Clone)]
struct CachedPositionTry {
    declarations: SharedDeclarationBlock,
    qualified_layer_name: Box<[u16]>,
    /// The precedence of the rule's cascade origin: user agent, user, then author.
    origin: u8,
}

impl CachedPositionTry {
    fn is_same_rule(&self, other: &Self) -> bool {
        self.declarations.as_ptr() == other.declarations.as_ptr()
            && self.qualified_layer_name == other.qualified_layer_name
            && self.origin == other.origin
    }
}

/// Takes in a later `@position-try` rule of a name, which replaces the one of the same origin and layer.
fn add_position_try(rules: &mut Vec<CachedPositionTry>, rule: CachedPositionTry) {
    rules.retain(|held| held.origin != rule.origin || held.qualified_layer_name != rule.qualified_layer_name);
    rules.push(rule);
}

#[derive(Clone)]
struct CachedFunction {
    function: Arc<CompiledFunction>,
    qualified_layer_name: Box<[u16]>,
    /// The precedence of the rule's cascade origin: user agent, user, then author.
    origin: u8,
}

impl StyleRuleCache {
    /// Takes in what the effective rules of a later sheet define: its keyframes and position options replace those of
    /// the same name.
    fn add_rules_from_sheet(&mut self, sheet: &NativeStyleSheet, origin: u8, resource_context: &ResourceContext) {
        let preorder = FfiRuleTraversalOrder::Preorder;
        sheet.visit_effective_rule_data(preorder, &[], &mut |rule, layer_prefix, containers| {
            let name = || Box::from(rule.definition_name().expect("the rule has a name").units());
            match rule.rule_type() {
                NativeRuleType::StartingStyle => self.has_starting_style_rules = true,
                NativeRuleType::Function => self.functions.push(CachedFunction {
                    function: Arc::new(CompiledFunction::compile(&NativeRuleView { rule, containers })),
                    qualified_layer_name: layer_prefix.into(),
                    origin,
                }),
                NativeRuleType::PositionTry => {
                    if let Some(declarations) = rule.position_try_declarations() {
                        let rule = CachedPositionTry {
                            declarations,
                            qualified_layer_name: layer_prefix.into(),
                            origin,
                        };
                        add_position_try(self.position_try.entry(name()).or_default(), rule);
                    }
                }
                NativeRuleType::Keyframes => {
                    let mut blocks = Vec::new();
                    NativeRuleView { rule, containers }
                        .for_each_keyframe(|keys, declarations| blocks.push((keys.to_vec(), declarations)));
                    let set = KeyframeSet::from_keyframes_rule(
                        blocks
                            .iter()
                            .map(|(keys, declarations)| (keys.as_slice(), &**declarations)),
                        Some(resource_context.clone()),
                    );
                    self.keyframes.insert(name(), Arc::new(set));
                }
                _ => {}
            }
        });
    }

    /// Takes in what another cache collected, as if from a later sheet.
    fn add_rules_from_cache(&mut self, other: &Self) {
        let keyframes = other.keyframes.iter().map(|(name, set)| (name.clone(), set.clone()));
        self.keyframes.extend(keyframes);
        for (name, rules) in &other.position_try {
            let held = self.position_try.entry(name.clone()).or_default();
            for rule in rules {
                add_position_try(held, rule.clone());
            }
        }
        self.functions.extend_from_slice(&other.functions);
        self.has_starting_style_rules |= other.has_starting_style_rules;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_create() -> *mut StyleRuleCache {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_release(cache: OwnedBox<StyleRuleCache>) {
    drop(cache);
}

/// Takes in the rules of `sheet`, whose cascade origin has the precedence `origin` and whose resources resolve against
/// `base_url`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_add_rules_from_sheet(
    cache: &mut StyleRuleCache,
    sheet: &NativeStyleSheet,
    origin: u8,
    base_url: ak::Span<'_, u8>,
    origin_clean: bool,
) {
    let resource_context = ResourceContext {
        base_url: base_url.as_slice().into(),
        origin_clean,
    };
    cache.add_rules_from_sheet(sheet, origin, &resource_context);
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_add_rules_from_cache(cache: &mut StyleRuleCache, other: &StyleRuleCache) {
    cache.add_rules_from_cache(other);
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_has_functions(cache: &StyleRuleCache) -> bool {
    !cache.functions.is_empty()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_has_starting_style_rules(cache: &StyleRuleCache) -> bool {
    cache.has_starting_style_rules
}

fn queue_animation_keyframes(host: &DocumentHost, tree_scope: u32, row: KeyframesRow) {
    let tree_scope = TreeScopeID(tree_scope);
    queue(host, EngineWrite::AnimationKeyframes { tree_scope, row });
}

fn queue_position_try_rules(host: &DocumentHost, tree_scope: u32, row: PositionTryRow) {
    let tree_scope = TreeScopeID(tree_scope);
    queue(host, EngineWrite::PositionTryRules { tree_scope, row });
}

/// Publishes the keyframes the scope `tree_scope` defines, which replace those it published before, if it
/// `published_before`, and answers whether it defines any. The style computation resolves an animation's keyframes from
/// these, so it never builds a rule cache itself. They are written as the host's other writes are, ahead of the next
/// job, which is the first that resolves keyframes from them.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_publish_animation_keyframes(
    cache: &StyleRuleCache,
    host: &DocumentHost,
    tree_scope: u32,
    published_before: bool,
) -> bool {
    let defines_any = !cache.keyframes.is_empty();
    // A scope that defined nothing before and defines nothing now has no row to replace.
    if defines_any || published_before {
        queue_animation_keyframes(host, tree_scope, cache.keyframes.clone());
    }
    defines_any
}

/// The `@position-try` rules a style scope published last.
pub struct PublishedPositionTryRules(HashMap<Box<[u16]>, Vec<CachedPositionTry>>);

/// Publishes the `@position-try` rules the scope `tree_scope` defines, where they are not the ones of `published`, what
/// it published last, or null for nothing. Answers what is published now: `published` itself where nothing moved. The
/// position options of an absolutely positioned box are made from these.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_publish_position_try_rules(
    cache: &StyleRuleCache,
    host: &DocumentHost,
    tree_scope: u32,
    published: Option<&PublishedPositionTryRules>,
) -> *mut PublishedPositionTryRules {
    let is_published = match published {
        None => cache.position_try.is_empty(),
        Some(PublishedPositionTryRules(published)) => {
            cache.position_try.len() == published.len()
                && cache.position_try.iter().all(|(name, rules)| {
                    published.get(name).is_some_and(|published| {
                        published.len() == rules.len()
                            && published
                                .iter()
                                .zip(rules)
                                .all(|(published, rule)| published.is_same_rule(rule))
                    })
                })
        }
    };
    if is_published {
        return published.map_or(std::ptr::null_mut(), |published| {
            std::ptr::from_ref(published).cast_mut()
        });
    }
    let rules = cache.position_try.iter();
    let row = rules.map(|(name, rules)| {
        let rules = rules.iter().map(|rule| {
            let layer = intern_layer(host, &rule.qualified_layer_name);
            PositionTryRule::new(rule.declarations.clone(), rule.origin, layer)
        });
        (name.clone(), rules.collect())
    });
    queue_position_try_rules(host, tree_scope, row.collect());
    if cache.position_try.is_empty() {
        return std::ptr::null_mut();
    }
    Box::into_raw(Box::new(PublishedPositionTryRules(cache.position_try.clone())))
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_published_position_try_rules_release(rules: OwnedBox<PublishedPositionTryRules>) {
    drop(rules);
}

/// Gives up the keyframes the scope `tree_scope` published.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_give_up_animation_keyframes(host: &DocumentHost, tree_scope: u32) {
    queue_animation_keyframes(host, tree_scope, KeyframesRow::default());
}

/// Gives up the `@position-try` rules the scope `tree_scope` published.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_give_up_position_try_rules(host: &DocumentHost, tree_scope: u32) {
    queue_position_try_rules(host, tree_scope, PositionTryRow::default());
}

/// The `@function` rules of a document's scopes, as the host lends them for a style update.
#[derive(Default)]
pub struct LentCustomFunctions(Vec<FfiCustomFunctionEntry>);

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_lent_custom_functions_create() -> *mut LentCustomFunctions {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_lent_custom_functions_release(functions: OwnedBox<LentCustomFunctions>) {
    drop(functions);
}

/// Lends the functions of the scope whose identity is `scope` and whose rules `cache` holds, which must outlive
/// `functions`. A name the scope does not define is looked up in `parent_scope` next, none for the document's.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_lent_custom_functions_add_scope(
    functions: &mut LentCustomFunctions,
    host: &DocumentHost,
    cache: &StyleRuleCache,
    scope: usize,
    parent_scope: usize,
    tree_scope: u32,
) {
    let scope_without_functions = FfiCustomFunctionEntry {
        function: std::ptr::null(),
        scope,
        parent_scope,
        tree_scope,
        layer: 0,
        origin: 0,
    };
    if cache.functions.is_empty() {
        functions.0.push(scope_without_functions);
    }
    let entries = cache.functions.iter().map(|cached| FfiCustomFunctionEntry {
        function: Arc::as_ptr(&cached.function).cast(),
        layer: intern_layer(host, &cached.qualified_layer_name).0,
        origin: cached.origin,
        ..scope_without_functions
    });
    functions.0.extend(entries);
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_lent_custom_functions_entries(
    functions: &LentCustomFunctions,
) -> *const FfiCustomFunctionEntry {
    functions.0.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_lent_custom_functions_count(functions: &LentCustomFunctions) -> usize {
    functions.0.len()
}

/// The layer whose qualified name is `name`, which is empty for the rules outside of every layer.
fn intern_layer(host: &DocumentHost, name: &[u16]) -> CascadeLayerID {
    if name.is_empty() {
        return CascadeLayerID::UNLAYERED;
    }
    let name = RetainedUtf16FlyString::from_utf16(name);
    // SAFETY: The name is live for the call.
    let StyleAtomID(layer) = unsafe { host_atoms::intern(host, name.raw()) };
    CascadeLayerID(layer)
}

/// The precedence within their origin of the layers of the scope `tree_scope` whose qualified names `names` holds, which
/// asks the engine once for all of them.
pub(crate) fn layer_precedences<'a>(
    host: &DocumentHost,
    read: &BegunRead,
    tree_scope: TreeScopeID,
    names: impl Iterator<Item = &'a [u16]>,
) -> Vec<u32> {
    let layers: Vec<_> = names.map(|name| intern_layer(host, name)).collect();
    with_engine(read, host, |engine| {
        let layers = layers.into_iter();
        layers.map(|layer| engine.layer_index(tree_scope, layer)).collect()
    })
}
