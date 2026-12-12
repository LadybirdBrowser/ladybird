/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the rules of a style scope define that is about the program rather than about any element. The host decides
//! which sheets a scope takes rules from, and in which order, and publishes what they define to the engine.

use super::animations::{KeyframesRow, KeyframesRule};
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
use crate::css::rule::read::{NativeRuleView, RuleRef};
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
    /// https://drafts.csswg.org/css-cascade-5/#cascade-layers
    /// At-rules (such as @keyframes, @font-face, @page, etc.) that are defined inside cascade layers also use the layer
    /// order when resolving collisions or cascading.
    /// NB: Which cascade layer wins is the engine's answer, so this keeps the last rule of each origin and layer.
    keyframes: HashMap<Box<[u16]>, KeyframesByLayer>,
    /// https://drafts.csswg.org/css-anchor-position-1/#fallback-rule
    /// If multiple @position-try rules are declared with the same name, they cascade (overriding each other) the same
    /// as @keyframes rules do.
    /// NB: Which cascade layer wins is the engine's answer, so this keeps the last rule of each origin and layer.
    position_try: HashMap<Box<[u16]>, Vec<CachedPositionTry>>,
    functions: Vec<CachedFunction>,
    has_starting_style_rules: bool,
    has_size_dependent_starting_style: bool,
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

/// The precedence of a rule's cascade origin (user agent, user, then author) and its qualified layer name.
type OriginAndLayer = (u8, Box<[u16]>);

/// The last `@keyframes` rule of a name in each cascade origin and layer, in sheet order.
#[derive(Clone, Default)]
struct KeyframesByLayer {
    /// The rules in sheet order. A replaced rule leaves an empty slot behind.
    slots: Vec<Option<(OriginAndLayer, Arc<KeyframeSet>)>>,
    slot_of: HashMap<OriginAndLayer, usize>,
}

impl KeyframesByLayer {
    /// Takes in a later rule, which replaces the one of the same origin and layer.
    /// NB: Rules of an origin whose layers are not ranked resolve by sheet order, so the later rule goes last.
    fn add(&mut self, key: OriginAndLayer, set: Arc<KeyframeSet>) {
        if let Some(slot) = self.slot_of.insert(key.clone(), self.slots.len()) {
            self.slots[slot] = None;
        }
        self.slots.push(Some((key, set)));
    }

    fn iter(&self) -> impl Iterator<Item = &(OriginAndLayer, Arc<KeyframeSet>)> {
        self.slots.iter().flatten()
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
    /// the same name. The sheet's cascade origin has the precedence `origin`, and its resources resolve against
    /// `base_url`.
    pub(super) fn add_rules_from_sheet(
        &mut self,
        sheet: &NativeStyleSheet,
        origin: u8,
        base_url: &[u8],
        origin_clean: bool,
    ) {
        let resource_context = ResourceContext {
            base_url: base_url.into(),
            origin_clean,
        };
        let sheet = &sheet.rule_sheet();
        let preorder = FfiRuleTraversalOrder::Preorder;
        sheet.visit_effective_rule_data(preorder, &[], &mut |rule, layer_prefix, containers| {
            let name = || Box::from(rule.definition_name().expect("the rule has a name").units());
            match rule.rule_type() {
                NativeRuleType::StartingStyle => {
                    self.has_starting_style_rules = true;
                    self.has_size_dependent_starting_style |=
                        containers.iter().any(|query| query.contains_size_feature()) || contains_size_query(rule);
                }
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
                    self.keyframes
                        .entry(name())
                        .or_default()
                        .add((origin, layer_prefix.into()), Arc::new(set));
                }
                _ => {}
            }
        });
    }

    /// Takes in what another cache collected, as if from a later sheet.
    pub(super) fn add_rules_from_cache(&mut self, other: &Self) {
        for (name, rules) in &other.keyframes {
            let held = self.keyframes.entry(name.clone()).or_default();
            for (key, set) in rules.iter() {
                held.add(key.clone(), set.clone());
            }
        }
        for (name, rules) in &other.position_try {
            let held = self.position_try.entry(name.clone()).or_default();
            for rule in rules {
                add_position_try(held, rule.clone());
            }
        }
        self.functions.extend_from_slice(&other.functions);
        self.has_starting_style_rules |= other.has_starting_style_rules;
        self.has_size_dependent_starting_style |= other.has_size_dependent_starting_style;
    }
}

fn contains_size_query(rule: RuleRef<'_>) -> bool {
    use std::ops::ControlFlow;
    rule.visit_children(&mut |child| {
        if child.container().is_some_and(|query| query.contains_size_feature()) || contains_size_query(child) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_release(cache: OwnedBox<StyleRuleCache>) {
    drop(cache);
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_has_functions(cache: Option<&StyleRuleCache>) -> bool {
    cache.is_some_and(|cache| !cache.functions.is_empty())
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_has_starting_style_rules(cache: Option<&StyleRuleCache>) -> bool {
    cache.is_some_and(|cache| cache.has_starting_style_rules)
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_rule_cache_has_size_dependent_starting_style(cache: Option<&StyleRuleCache>) -> bool {
    cache.is_some_and(|cache| cache.has_size_dependent_starting_style)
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
pub(super) fn publish_animation_keyframes(
    cache: &StyleRuleCache,
    host: &DocumentHost,
    tree_scope: u32,
    published_before: bool,
) -> bool {
    let defines_any = !cache.keyframes.is_empty();
    // A scope that defined nothing before and defines nothing now has no row to replace.
    if defines_any || published_before {
        let row = cache.keyframes.iter().map(|(name, rules)| {
            let rules = rules.iter().map(|((origin, qualified_layer_name), set)| {
                let layer = intern_layer(host, qualified_layer_name);
                KeyframesRule::new(set.clone(), *origin, layer)
            });
            (name.clone(), rules.collect())
        });
        queue_animation_keyframes(host, tree_scope, row.collect());
    }
    defines_any
}

/// The `@position-try` rules a style scope published last.
pub struct PublishedPositionTryRules(HashMap<Box<[u16]>, Vec<CachedPositionTry>>);

/// Publishes the `@position-try` rules the scope `tree_scope` defines, where they are not the ones of `published`, what
/// it published last, or none for nothing. Answers what is published now, or none where that is `published` itself,
/// as nothing moved. The position options of an absolutely positioned box are made from these.
pub(super) fn publish_position_try_rules(
    cache: &StyleRuleCache,
    host: &DocumentHost,
    tree_scope: u32,
    published: Option<&PublishedPositionTryRules>,
) -> Option<Option<Box<PublishedPositionTryRules>>> {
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
        return None;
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
        return Some(None);
    }
    Some(Some(Box::new(PublishedPositionTryRules(cache.position_try.clone()))))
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
    cache: Option<&StyleRuleCache>,
    scope: usize,
    parent_scope: usize,
    tree_scope: u32,
) {
    let functions_of_scope = cache.map_or(&[][..], |cache| &cache.functions);
    let scope_without_functions = FfiCustomFunctionEntry {
        function: std::ptr::null(),
        scope,
        parent_scope,
        tree_scope,
        layer: 0,
        origin: 0,
    };
    if functions_of_scope.is_empty() {
        functions.0.push(scope_without_functions);
    }
    let entries = functions_of_scope.iter().map(|cached| FfiCustomFunctionEntry {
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
