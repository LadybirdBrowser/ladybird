/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::StyleAtomID;
use super::component_matching::{DocumentMatching, mentions};
use super::input_types::TransactionFactSide;
use super::pipeline::projection::{ElementChange, NoteChanges, Projection};
use super::tree::{HostTree, StyleNodeID, TreeScopeID};
use crate::css::selector::{PseudoClassType, Selector, SelectorListRef, SimpleSelector};
use crate::css::selector_arena::SelectorKey;
use libregex_compiler::ast::Flags;
use libregex_rust::regex::Regex;
use libregex_rust::vm::VmResult;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub(super) fn uses_text(selector: Selector<'_>) -> bool {
    selector.compounds().any(|compound| {
        compound.simple_selectors.iter().any(|simple| {
            mentions(
                &simple,
                &|part| matches!(part, SimpleSelector::PseudoClass(pc) if pc.pseudo_class == PseudoClassType::HasText),
            )
        })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Answer {
    #[default]
    No,
    Yes,
    /// The search ran out of steps.
    Undecided,
}

#[derive(Clone)]
enum Key {
    Class(StyleAtomID),
    Id(StyleAtomID),
    Tag(StyleAtomID),
    Attribute(StyleAtomID),
}

#[derive(Clone, Default)]
pub(super) struct TextSelectors {
    // The selector arenas lease the atoms used as keys and argument identities.
    _lists: Vec<SelectorListRef>,
    initialized: bool,
    arguments: BTreeMap<StyleAtomID, Argument>,
    pub(super) dirty: HashSet<StyleNodeID>,
    /// The answers before the last update, where it changed them.
    changed: HashMap<(StyleNodeID, StyleAtomID), Answer>,
    selectors: HashSet<SelectorKey>,
}

impl TextSelectors {
    pub(super) fn new(lists: Vec<SelectorListRef>) -> Option<Arc<Self>> {
        if lists.is_empty() {
            return None;
        }
        let mut texts = Self::default();
        for selector in lists.iter().flat_map(SelectorListRef::iter) {
            texts.collect(selector.key(), selector, &[]);
        }
        texts._lists = lists;
        Some(Arc::new(texts))
    }

    fn collect(&mut self, key: SelectorKey, selector: Selector<'_>, inherited: &[Key]) {
        for (index, compound) in selector.compounds().enumerate() {
            let mut keys = if index == 0 { inherited.to_vec() } else { Vec::new() };
            for simple in compound.simple_selectors.iter() {
                keys.push(match simple {
                    SimpleSelector::Class(name) => Key::Class(name.name),
                    SimpleSelector::Id(name) => Key::Id(name.name),
                    SimpleSelector::TagName(tag) => Key::Tag(tag.name),
                    SimpleSelector::Attribute(attribute) => Key::Attribute(attribute.qualified_name.name),
                    _ => continue,
                });
            }
            for simple in compound.simple_selectors.iter() {
                if let SimpleSelector::PseudoClass(pc) = &simple {
                    if pc.pseudo_class == PseudoClassType::HasText {
                        self.selectors.insert(key);
                        let argument = self
                            .arguments
                            .entry(pc.identifier_identity)
                            .or_insert_with(|| Argument::new(pc.identifier.unwrap()));
                        argument.keys.push(keys.clone());
                        continue;
                    }
                    if matches!(
                        pc.pseudo_class,
                        PseudoClassType::Not | PseudoClassType::Is | PseudoClassType::Where
                    ) {
                        for nested in simple.nested() {
                            self.collect(key, nested, &keys);
                        }
                        continue;
                    }
                }
                for nested in simple.nested() {
                    self.collect(key, nested, &[]);
                }
            }
        }
    }

    pub(super) fn allowed(&self, projection: &Projection, node: StyleNodeID, selector: Selector<'_>) -> bool {
        !self.selectors.contains(&selector.key()) || projection.tree_scope(node) == TreeScopeID::DOCUMENT
    }

    pub(super) fn matches(&self, node: StyleNodeID, id: StyleAtomID, side: TransactionFactSide, negated: bool) -> bool {
        let Some(argument) = self.arguments.get(&id).filter(|argument| argument.pattern.is_some()) else {
            return negated;
        };
        let before = (side == TransactionFactSide::Before).then(|| self.changed.get(&(node, id)));
        match before.flatten().or_else(|| argument.answers.get(&node)) {
            None | Some(Answer::No) => false,
            Some(Answer::Yes) => true,
            Some(Answer::Undecided) => negated,
        }
    }

    pub(super) fn needs_update(&self, projection: &Projection, note: NoteChanges) -> bool {
        !self.initialized
            || note == NoteChanges::No
            || !self.dirty.is_empty()
            || !self.changed.is_empty()
            || projection
                .changes()
                .iter()
                .any(|(_, change)| !matches!(change, ElementChange::State(_)))
    }

    pub(super) fn update(
        &mut self,
        tree: &HostTree,
        projection: &mut Projection,
        document: DocumentMatching,
        note_changes: NoteChanges,
    ) {
        let mut affected = HashSet::new();
        for parent in self.dirty.drain() {
            let mut next = Some(parent);
            while let Some(node) = next {
                if !affected.insert(node) {
                    break;
                }
                next = projection.parent(node);
            }
        }
        self.changed.clear();
        let mut check = affected.clone();
        check.extend(
            projection
                .changes()
                .iter()
                .filter_map(|&(node, change)| (!matches!(change, ElementChange::State(_))).then_some(node)),
        );
        if !self.initialized || note_changes == NoteChanges::No {
            check.extend(tree.live_nodes());
            for argument in self.arguments.values() {
                check.extend(argument.answers.keys().copied());
            }
            self.initialized = true;
        }
        // Each regular expression can go through its text once, and all of them share these steps for anything beyond
        // that, so the cost of an update doesn't grow with how deeply its candidates nest.
        let mut shared_steps = 10_000_000;
        for (&id, argument) in &mut self.arguments {
            if argument.pattern.is_none() {
                continue;
            }
            let mut changed = |node, before| {
                self.changed.insert((node, id), before);
            };
            let mut pending = HashSet::new();
            for &node in &check {
                let known = argument.answers.contains_key(&node);
                if argument.candidate(projection, node, document) {
                    if !known || affected.contains(&node) {
                        pending.insert(node);
                    }
                } else if known
                    && let Some(before) = Arc::make_mut(&mut argument.answers).remove(&node)
                    && before != Answer::No
                {
                    changed(node, before);
                }
            }
            argument.search(tree, projection, &pending, &mut shared_steps, changed);
        }
        for &(node, id) in self.changed.keys() {
            projection.note_text_change(node, id);
        }
    }
}

#[derive(Clone)]
struct Argument {
    pattern: Option<Arc<Pattern>>,
    keys: Vec<Vec<Key>>,
    answers: Arc<HashMap<StyleNodeID, Answer>>,
}

impl Argument {
    fn new(text: &[u16]) -> Self {
        Self {
            pattern: Pattern::compile(&String::from_utf16_lossy(text)).map(Arc::new),
            keys: Vec::new(),
            answers: Arc::default(),
        }
    }

    fn candidate(&self, projection: &Projection, node: StyleNodeID, document: DocumentMatching) -> bool {
        if !projection.is_connected_on(TransactionFactSide::After, node)
            || projection.tree_scope(node) != TreeScopeID::DOCUMENT
        {
            return false;
        }
        let Some(facts) = projection.facts(node) else {
            return false;
        };
        let fold = |name, folds| {
            if folds {
                super::process_atoms().ascii_lowercase(name)
            } else {
                name
            }
        };
        let html = !document.html_namespace.is_none() && facts.namespace() == document.html_namespace;
        self.keys.iter().any(|keys| {
            keys.iter().all(|key| match *key {
                Key::Id(id) => facts.id() == fold(id, document.fold_ids_and_classes),
                Key::Class(class) => facts.classes().contains(&fold(class, document.fold_ids_and_classes)),
                Key::Tag(tag) => facts.tag() == fold(tag, html) || (html && facts.folded_tag() == fold(tag, html)),
                Key::Attribute(name) => facts.attributes().iter().any(|attr| {
                    let forms = projection.attribute_name_keys(attr.name);
                    forms.contains(&fold(name, html))
                }),
            })
        })
    }

    fn search(
        &mut self,
        tree: &HostTree,
        projection: &Projection,
        pending: &HashSet<StyleNodeID>,
        shared_steps: &mut u64,
        mut changed: impl FnMut(StyleNodeID, Answer),
    ) {
        let mut roots = Vec::new();
        let mut enclosed = HashMap::new();
        let mut path = Vec::new();
        for &node in pending {
            let mut next = projection.parent(node);
            let mut nested = false;
            while let Some(parent) = next {
                if let Some(&known) = enclosed.get(&parent) {
                    nested = known;
                    break;
                }
                path.push(parent);
                if pending.contains(&parent) {
                    nested = true;
                    break;
                }
                next = projection.parent(parent);
            }
            enclosed.extend(path.drain(..).map(|ancestor| (ancestor, nested)));
            if !nested {
                roots.push(node);
            }
        }
        // The order decides which searches run out of steps, so it can't be the random one of the set.
        roots.sort_unstable();
        let mut text = Vec::new();
        let mut ranges = Vec::new();
        for root in roots {
            text.clear();
            ranges.clear();
            collect_text(tree, root, pending, &mut text, &mut ranges);
            let pattern = self.pattern.as_ref().unwrap();
            let mut search = Search {
                steps: pattern.steps_for_one_pass(&text) + *shared_steps,
                ..Search::default()
            };
            for (node, start, end) in ranges.drain(..) {
                let answer = search.test(pattern, &text, start, end);
                if self.answers.get(&node) != Some(&answer) {
                    let before = Arc::make_mut(&mut self.answers)
                        .insert(node, answer)
                        .unwrap_or_default();
                    if before != answer {
                        changed(node, before);
                    }
                }
            }
            *shared_steps = search.steps.min(*shared_steps);
        }
    }
}

// The ranges close in document order, so one forward search gives the last occurrence for every enclosing element.
fn collect_text(
    tree: &HostTree,
    root: StyleNodeID,
    pending: &HashSet<StyleNodeID>,
    text: &mut Vec<u16>,
    ranges: &mut Vec<(StyleNodeID, usize, usize)>,
) {
    let mut stack = vec![(root, 0, tree.dom_children(root))];
    while let Some((node, start, children)) = stack.last_mut() {
        match children.next() {
            Some(child) if child.text_index().is_some() => {
                if let Some(data) = tree.text_data(child) {
                    match data.as_units() {
                        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => {
                            text.extend(units.iter().copied().map(u16::from));
                        }
                        ak::Utf16StringUnits::Utf16(units) => text.extend_from_slice(units),
                    }
                }
            }
            Some(child) => stack.push((child, text.len(), tree.dom_children(child))),
            None => {
                if pending.contains(node) {
                    ranges.push((*node, *start, text.len()));
                }
                stack.pop();
            }
        }
    }
}

enum Pattern {
    Literal { units: Vec<u16>, prefixes: Vec<usize> },
    Regex(Box<Mutex<Regex>>),
}

fn parse_flags(text: &str) -> Option<Flags> {
    let mut flags = Flags::default();
    for ch in text.chars() {
        let flag = match ch {
            'd' => &mut flags.has_indices,
            'i' => &mut flags.ignore_case,
            'm' => &mut flags.multiline,
            's' => &mut flags.dot_all,
            'u' => &mut flags.unicode,
            'v' => &mut flags.unicode_sets,
            _ => return None,
        };
        if std::mem::replace(flag, true) {
            return None;
        }
    }
    (!(flags.unicode && flags.unicode_sets)).then_some(flags)
}

impl Pattern {
    fn compile(argument: &str) -> Option<Self> {
        if let Some((pattern, flags)) = argument.strip_prefix('/').and_then(|rest| rest.rsplit_once('/')) {
            let flags = parse_flags(flags)?;
            let regex = Regex::compile(pattern, flags, |_| ()).ok()?;
            return Some(Self::Regex(Box::new(Mutex::new(regex))));
        }
        let mut units = Vec::new();
        if let Some(quote @ ('"' | '\'')) = argument.chars().next() {
            let mut chars = argument[1..].strip_suffix(quote)?.chars();
            while let Some(mut ch) = chars.next() {
                if ch == '\\' && chars.clone().next().is_some_and(|c| c == quote || c == '\\') {
                    ch = chars.next()?;
                }
                units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            }
        } else {
            units.extend(argument.encode_utf16());
        }
        let mut prefixes = vec![0; units.len()];
        for index in 1..units.len() {
            let mut length = prefixes[index - 1];
            while length > 0 && units[length] != units[index] {
                length = prefixes[length - 1];
            }
            prefixes[index] = length + usize::from(units[length] == units[index]);
        }
        Some(Self::Literal { units, prefixes })
    }

    fn steps_for_one_pass(&self, text: &[u16]) -> u64 {
        match self {
            Self::Literal { .. } => 0,
            Self::Regex(regex) => text.len() as u64 * regex.lock().unwrap().instruction_count() as u64,
        }
    }
}

#[derive(Default)]
struct Search {
    #[cfg(test)]
    units_read: usize,
    offset: usize,
    prefix: usize,
    last: Option<usize>,
    /// What the regular expression searches have left.
    steps: u64,
    regex_answers: HashMap<(usize, usize), Answer>,
}

impl Search {
    fn test(&mut self, pattern: &Pattern, text: &[u16], start: usize, end: usize) -> Answer {
        match pattern {
            Pattern::Literal { units, prefixes } => {
                if units.is_empty() {
                    return Answer::Yes;
                }
                while self.offset < end {
                    let unit = text[self.offset];
                    #[cfg(test)]
                    {
                        self.units_read += 1;
                    }
                    self.offset += 1;
                    while self.prefix > 0 && units[self.prefix] != unit {
                        self.prefix = prefixes[self.prefix - 1];
                    }
                    self.prefix += usize::from(units[self.prefix] == unit);
                    if self.prefix == units.len() {
                        self.last = Some(self.offset - units.len());
                        self.prefix = prefixes[self.prefix - 1];
                    }
                }
                match self.last {
                    Some(index) if index >= start => Answer::Yes,
                    _ => Answer::No,
                }
            }
            Pattern::Regex(regex) => {
                if let Some(&answer) = self.regex_answers.get(&(start, end)) {
                    return answer;
                }
                let text = &text[start..end];
                // One step per instruction at each start covers most searches, and the rest bounds backtracking.
                let budget = (pattern.steps_for_one_pass(text) + 50_000).min(self.steps);
                let (result, steps) = regex.lock().unwrap().test_with_budget(text, 0, budget);
                self.steps = self.steps.saturating_sub(steps);
                let answer = match result {
                    VmResult::Match => Answer::Yes,
                    VmResult::NoMatch => Answer::No,
                    VmResult::Interrupted | VmResult::LimitExceeded => Answer::Undecided,
                };
                self.regex_answers.insert((start, end), answer);
                answer
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_candidates_share_the_search_and_keep_their_own_boundaries() {
        let text: Vec<_> = ("x".repeat(60000) + "ababa").encode_utf16().collect();
        let literal = Pattern::compile("aba").unwrap();
        let mut search = Search {
            steps: 50_000,
            ..Search::default()
        };
        assert_eq!(search.test(&literal, &text, 60001, 60004), Answer::No);
        assert_eq!(search.test(&literal, &text, 60002, text.len()), Answer::Yes);
        for start in (0..200).rev() {
            assert_eq!(search.test(&literal, &text, start, text.len()), Answer::Yes);
            assert_eq!(search.units_read, text.len());
        }
        let regex = Pattern::compile("/^aba$/").unwrap();
        for _ in 0..200 {
            assert_eq!(search.test(&regex, &text, 60002, text.len()), Answer::Yes);
        }
        assert_eq!(search.regex_answers.len(), 1);
        assert_eq!(search.test(&regex, &text, 60001, text.len()), Answer::No);
        let regex = Pattern::compile("/c/").unwrap();
        assert_eq!(search.test(&regex, &text, 60000, text.len()), Answer::No);
        assert_eq!(search.test(&regex, &text, 0, text.len()), Answer::Undecided);
        assert_eq!(search.test(&regex, &text, 60003, text.len()), Answer::Undecided);
    }

    #[test]
    fn an_answer_without_steps_left_stays_until_the_text_of_its_element_changes() {
        let (mut engine, nodes) = super::super::tests::nested_document();
        let mut raw = [0; 3];
        engine.allocate_text_style_nodes(&mut raw);
        let [inner_text, outer_text, other_text] = raw.map(|raw| StyleNodeID::from_raw(raw).unwrap());
        for pair in nodes.windows(2) {
            engine.link_style_nodes_in_dom_order(&[[pair[1].raw(), pair[0].raw(), 0]]);
        }
        let (inner, outer) = (nodes[3], nodes[2]);
        engine.link_style_nodes_in_dom_order(&[
            [inner_text.raw(), inner.raw(), 0],
            [outer_text.raw(), outer.raw(), inner.raw()],
            [other_text.raw(), nodes[0].raw(), nodes[1].raw()],
        ]);
        let data = [u16::from(b'x'); 400];
        engine.set_text_data(inner_text, ak::Utf16String::from_utf16(&data));
        engine.set_text_data(outer_text, ak::Utf16String::from_ascii(b"z"));
        super::super::tests::discard_transaction(&mut engine);

        let mut argument = Argument::new(&"/xxxxxxxxxx!/".encode_utf16().collect::<Vec<_>>());
        argument.keys.push(Vec::new());
        let Some(Pattern::Regex(regex)) = argument.pattern.as_deref() else {
            panic!("the pattern is valid");
        };
        let (_, mut shared_steps) = regex.lock().unwrap().test_with_budget(&data, 0, u64::MAX);
        argument.search(
            &engine.retained.tree,
            &engine.retained.projection,
            &HashSet::from([inner, outer]),
            &mut shared_steps,
            |_, _| (),
        );
        assert_eq!(argument.answers[&inner], Answer::No);
        assert_eq!(argument.answers[&outer], Answer::Undecided);

        let id = StyleAtomID(1);
        let mut texts = TextSelectors::default();
        texts.arguments.insert(id, argument);
        engine.retained.projection.texts = Some(Arc::new(texts));
        let matches = |engine: &super::super::StyleEngine, negated| {
            let texts = engine.retained.projection.texts.as_ref().unwrap();
            texts.matches(outer, id, TransactionFactSide::After, negated)
        };
        for data in [b"y", b"z"] {
            engine.set_text_data(other_text, ak::Utf16String::from_ascii(data));
            super::super::tests::discard_transaction(&mut engine);
            assert!(!matches(&engine, false) && matches(&engine, true));
        }
        engine.set_text_data(inner_text, ak::Utf16String::from_ascii(b"xxxxxxxxxx!"));
        super::super::tests::discard_transaction(&mut engine);
        assert!(matches(&engine, false) && matches(&engine, true));
        engine.set_text_data(inner_text, ak::Utf16String::from_ascii(b"x"));
        super::super::tests::discard_transaction(&mut engine);
        assert!(!matches(&engine, false) && !matches(&engine, true));
    }

    #[test]
    fn a_fork_shares_cached_answers_until_they_change() {
        let mut engine = super::super::StyleEngine::new();
        let mut texts = TextSelectors::default();
        let id = StyleAtomID(1);
        let mut argument = Argument::new(&[u16::from(b'x')]);
        let answers = Arc::make_mut(&mut argument.answers);
        for raw in 1..=10_000 {
            answers.insert(StyleNodeID::from_raw(raw).unwrap(), Answer::Yes);
        }
        texts.arguments.insert(id, argument);
        engine.retained.projection.texts = Some(Arc::new(texts));
        let mut fork = engine.clone();
        let original = engine.retained.projection.texts.as_ref().unwrap();
        let copy = fork.retained.projection.texts.as_mut().unwrap();
        assert!(Arc::ptr_eq(original, copy));
        let copy = Arc::make_mut(copy);
        let answers = &mut copy.arguments.get_mut(&id).unwrap().answers;
        assert!(Arc::ptr_eq(&original.arguments[&id].answers, answers));
        Arc::make_mut(answers).clear();
        assert_eq!(original.arguments[&id].answers.len(), 10_000);
    }

    #[test]
    fn text_changes_reach_ancestors_only_while_a_sheet_needs_them() {
        let (mut engine, nodes) = super::super::tests::nested_document();
        let mut raw = [0];
        engine.allocate_text_style_nodes(&mut raw);
        let text = StyleNodeID::from_raw(raw[0]).unwrap();
        for pair in nodes.windows(2) {
            engine.link_style_nodes_in_dom_order(&[[pair[1].raw(), pair[0].raw(), 0]]);
        }
        engine.link_style_nodes_in_dom_order(&[[text.raw(), nodes[3].raw(), 0]]);
        super::super::tests::discard_transaction(&mut engine);
        engine.set_text_data(text, ak::Utf16String::from_ascii(b"Ad"));
        assert!(!engine.has_pending_transaction());
        let id = StyleAtomID(1);
        let mut texts = TextSelectors::default();
        let mut argument = Argument::new(&"Ad".encode_utf16().collect::<Vec<_>>());
        argument.keys.push(Vec::new());
        texts.arguments.insert(id, argument);
        engine.retained.projection.texts = Some(Arc::new(texts));
        super::super::tests::discard_transaction(&mut engine);
        engine.set_text_data(text, ak::Utf16String::from_ascii(b"Ad"));
        assert!(!engine.has_pending_transaction());
        let fork = engine.clone();
        engine.set_text_data(text, ak::Utf16String::from_ascii(b"No"));
        assert!(engine.has_pending_transaction());
        let transaction = engine.take_transaction();
        let texts = engine.retained.projection.texts.as_ref().unwrap();
        for node in nodes {
            assert!(fork.retained.projection.texts.as_ref().unwrap().matches(
                node,
                id,
                TransactionFactSide::After,
                false
            ));
            assert!(texts.matches(node, id, TransactionFactSide::Before, false));
            assert!(!texts.matches(node, id, TransactionFactSide::After, false));
        }
        engine.release_transaction(transaction);
    }
}
