/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ops::ControlFlow;
use core::ops::Range;
use std::collections::HashSet;
use std::time::Duration;
use std::time::Instant;

use ak::Utf16String;
use hashbrown::HashMap;
use libregex_rust::regex::Regex;
use libregex_rust::vm::VmResult;
use serde_json::Value;

use super::entry_node::EntryNode;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::selector_query::SelectorQuery;
use super::strings::push_units;
use super::tree_version::later_version;
use crate::css::style::bridge::FfiStateFact;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::editing::algorithms::is_text;
use crate::editing::document_editing::WeakNode;
use crate::stage::MainThread;

enum Step {
    Select(SelectorQuery, Relation),
    Matches(SelectorQuery),
    Contains(Vec<u16>),
    Regex(Box<Regex>),
    Has(Vec<Step>),
    Not(Vec<Step>),
}

/// How the elements that a query selects from an element depend on that element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Relation {
    Descendants,
    ScopedDescendants,
    ScopedSiblings,
}

fn text_step(argument: &str) -> Option<Step> {
    if let Some((pattern, flags)) = argument.strip_prefix('/').and_then(|rest| rest.rsplit_once('/')) {
        let flags = libregex_compiler::parser::parse_flags(flags).ok()?;
        if flags.global || flags.sticky {
            return None;
        }
        return Some(Step::Regex(Box::new(Regex::compile(pattern, flags, |_| ()).ok()?)));
    }
    let text = argument
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .or_else(|| argument.strip_prefix('\'').and_then(|text| text.strip_suffix('\'')))
        .unwrap_or(argument);
    (!text.is_empty()).then(|| Step::Contains(text.encode_utf16().collect()))
}

fn compile(steps: &Value, select_descendants: bool) -> Option<Vec<Step>> {
    let mut result = Vec::new();
    let steps = steps.as_array()?;
    if steps.is_empty() || steps.len() > 64 {
        return None;
    }
    if select_descendants && steps[0][0] != "css" {
        result.push(Step::Select(
            SelectorQuery::parse(&Utf16String::from_utf8("*"))?,
            Relation::Descendants,
        ));
    }
    for (index, step) in steps.iter().enumerate() {
        result.push(match step[0].as_str()? {
            "css" => {
                let css = step[1].as_str()?;
                let relative = css.trim_start().starts_with(['+', '~', '>']);
                let siblings = css.trim_start().starts_with(['+', '~']);
                let query = if relative {
                    format!(":scope {css}")
                } else {
                    css.to_owned()
                };
                let relation = if siblings {
                    Relation::ScopedSiblings
                } else if query.contains(":scope") {
                    Relation::ScopedDescendants
                } else {
                    Relation::Descendants
                };
                let query = SelectorQuery::parse_single(&Utf16String::from_utf8(&query))?;
                if (index == 0 && select_descendants) || relative || css.starts_with(char::is_whitespace) {
                    Step::Select(query, relation)
                } else {
                    Step::Matches(query)
                }
            }
            "text" => text_step(step[1].as_str()?)?,
            "has" => Step::Has(compile(&step[1], true)?),
            "not" => Step::Not(compile(&step[1], false)?),
            _ => return None,
        });
    }
    Some(result)
}

struct Candidate {
    /// The index of the element in the rooted list.
    node: usize,
    order: usize,
    result: Option<Option<bool>>,
    /// The index of a later candidate, where every one from this one up to it is known to need no more tests.
    next: usize,
}

#[derive(Clone)]
struct Subtree {
    /// The element and its descendants, by their position in tree order.
    order: Range<usize>,
    text: Range<usize>,
}

struct DocumentText<'a, 'b, 'c> {
    nodes: &'b mut RootedNodes<'c>,
    units: Vec<u16>,
    subtrees: HashMap<NodePointer, Subtree>,
    /// The candidates of each step that selects descendants, in tree order.
    candidates: HashMap<*const Step, Vec<Candidate>>,
    // A descendant can be selected through several ancestors at the same step.
    results: HashMap<(*const Step, NodePointer), Option<bool>>,
    last_miss: Option<(&'a [u16], Range<usize>)>,
    regex_budget: RegexBudget,
}

/// The regular-expression steps left for all searches of a run.
struct RegexBudget(u64);

impl RegexBudget {
    /// Returns nothing if the search runs out of steps.
    fn search(&mut self, text_length: usize, search: impl FnOnce(u64) -> (VmResult, u64)) -> Option<bool> {
        if self.0 == 0 {
            return None;
        }
        let (result, steps) = search(self.0.min(50_000));
        // A search skips to its first possible match without counting steps, so its text counts here.
        self.0 = self.0.saturating_sub(steps + text_length as u64 / 8);
        match result {
            VmResult::Match => Some(true),
            VmResult::NoMatch => Some(false),
            VmResult::LimitExceeded | VmResult::Interrupted => None,
        }
    }
}

impl<'a, 'b, 'c> DocumentText<'a, 'b, 'c> {
    fn new(nodes: &'b mut RootedNodes<'c>) -> Self {
        Self {
            nodes,
            units: Vec::new(),
            subtrees: HashMap::new(),
            candidates: HashMap::new(),
            results: HashMap::new(),
            last_miss: None,
            regex_budget: RegexBudget(20_000_000),
        }
    }

    fn finish_rule(&mut self) {
        self.candidates.clear();
        self.results.clear();
        self.nodes.truncate(0);
    }

    fn collect(&mut self, main_thread: &MainThread<'_>, document: NodeRef) {
        let mut starts = Vec::new();
        let mut element_count = 0;
        let mut node = document;
        loop {
            if node.is_element() {
                starts.push((element_count, self.units.len()));
                element_count += 1;
            } else if is_text(node) {
                push_units(&mut self.units, node.read(main_thread).data().units());
            }
            if let Some(child) = node.first_child() {
                node = child;
                continue;
            }
            loop {
                if node == document {
                    return;
                }
                if node.is_element() {
                    let (order, text) = starts.pop().unwrap();
                    let subtree = Subtree {
                        order: order..element_count,
                        text: text..self.units.len(),
                    };
                    self.subtrees.insert(node.pointer(), subtree);
                }
                if let Some(sibling) = node.next_sibling() {
                    node = sibling;
                    break;
                }
                node = node.parent().unwrap();
            }
        }
    }

    fn subtree(&mut self, main_thread: &MainThread<'_>, element: NodeRef) -> &Subtree {
        if self.subtrees.is_empty() {
            self.collect(main_thread, element.document());
        }
        &self.subtrees[&element.pointer()]
    }

    fn range(&mut self, main_thread: &MainThread<'_>, element: NodeRef) -> Range<usize> {
        self.subtree(main_thread, element).text.clone()
    }

    fn contains(&mut self, main_thread: &MainThread<'_>, element: NodeRef, needle: &'a [u16]) -> bool {
        let range = self.range(main_thread, element);
        // A failed substring search rules out every descendant. A regular expression can depend on the boundaries.
        if let Some((previous, miss)) = &self.last_miss
            && *previous == needle
            && miss.start <= range.start
            && range.end <= miss.end
        {
            return false;
        }
        if self.units[range.clone()].windows(needle.len()).any(|w| w == needle) {
            return true;
        }
        self.last_miss = Some((needle, range));
        false
    }
}

/// Applies the steps after `step` to each descendant of `element` that `query` selects. Without `matches`, it stops at
/// the first that passes. Each candidate is tested once, however many of its ancestors select it.
fn apply_to_descendants<'a>(
    main_thread: &mut MainThread<'_>,
    query: &SelectorQuery,
    step: &'a Step,
    remaining: &'a [Step],
    element: NodeRef,
    mut matches: Option<&mut RootedNodes<'_>>,
    text: &mut DocumentText<'a, '_, '_>,
) -> Option<bool> {
    let key = core::ptr::from_ref(step);
    let order = text.subtree(main_thread, element).order.clone();
    if !text.candidates.contains_key(&key) {
        let mut candidates = Vec::new();
        query.for_each_match(main_thread, element.document(), &mut |element| {
            candidates.push(Candidate {
                node: text.nodes.len(),
                order: text.subtrees[&element.pointer()].order.start,
                result: None,
                next: candidates.len() + 1,
            });
            text.nodes.push(element);
            ControlFlow::Continue(())
        });
        text.candidates.insert(key, candidates);
    }

    let candidates = &text.candidates[&key];
    let mut index = candidates.partition_point(|candidate| candidate.order <= order.start);
    let end = candidates.partition_point(|candidate| candidate.order < order.end);
    let mut result = Some(false);
    let mut finished = Vec::new();
    while index < end {
        let candidate = &text.candidates[&key][index];
        let passed = match candidate.result {
            Some(passed) => passed,
            None => {
                let element = text.nodes.get(candidate.node);
                let passed = apply(main_thread, remaining, element, matches.as_deref_mut(), text);
                text.candidates.get_mut(&key).unwrap()[index].result = Some(passed);
                passed
            }
        };
        if matches.is_none() {
            match passed {
                Some(true) => {
                    result = Some(true);
                    break;
                }
                None => {
                    result = None;
                    finished.clear();
                    index += 1;
                    continue;
                }
                Some(false) => {}
            }
        }
        finished.push(index);
        index = text.candidates[&key][index].next;
    }
    let candidates = text.candidates.get_mut(&key).unwrap();
    for finished in finished {
        candidates[finished].next = index;
    }
    result
}

fn apply<'a>(
    main_thread: &mut MainThread<'_>,
    steps: &'a [Step],
    element: NodeRef,
    mut matches: Option<&mut RootedNodes<'_>>,
    text: &mut DocumentText<'a, '_, '_>,
) -> Option<bool> {
    for (index, step) in steps.iter().enumerate() {
        let passed = match step {
            Step::Select(query, Relation::Descendants) if element.is_element() => {
                return apply_to_descendants(main_thread, query, step, &steps[index + 1..], element, matches, text);
            }
            Step::Select(query, relation) => {
                return with_rooted_nodes(main_thread, |main_thread, selected| {
                    let mut found = |node| {
                        selected.push(node);
                        ControlFlow::Continue(())
                    };
                    if *relation == Relation::ScopedSiblings {
                        if let Some(parent) = element.parent() {
                            query.scoped_to(element.document(), element).for_each_in_subtree(
                                main_thread,
                                parent,
                                &mut found,
                            );
                        }
                    } else {
                        query.for_each_match(main_thread, element, &mut found);
                    }
                    let remaining = &steps[index + 1..];
                    let mut result = Some(false);
                    for &node in selected.as_slice() {
                        let key = (core::ptr::from_ref(step), node.pointer());
                        let passed = if let Some(&cached) = text.results.get(&key) {
                            cached
                        } else {
                            let passed = apply(main_thread, remaining, node, matches.as_deref_mut(), text);
                            if element.is_element() {
                                text.results.insert(key, passed);
                            }
                            passed
                        };
                        match passed {
                            Some(true) if matches.is_none() => return Some(true),
                            Some(true) => result = Some(true),
                            None if result == Some(false) => result = None,
                            _ => {}
                        }
                    }
                    result
                });
            }
            Step::Matches(query) => query.matches(main_thread, element, element),
            Step::Contains(needle) => text.contains(main_thread, element, needle),
            Step::Regex(regex) => {
                let range = text.range(main_thread, element);
                let units = &text.units[range];
                text.regex_budget
                    .search(units.len(), |budget| regex.test_with_budget(units, 0, budget))?
            }
            Step::Has(inner) => apply(main_thread, inner, element, None, text)?,
            Step::Not(inner) => !apply(main_thread, inner, element, None, text)?,
        };
        if !passed {
            return Some(false);
        }
    }
    if let Some(matches) = matches {
        matches.push(element);
    }
    Some(true)
}

#[derive(Default)]
pub struct TextFilters {
    rules: Vec<Vec<Step>>,
    hidden: Vec<WeakNode>,
    schedule: FilterSchedule,
}

#[derive(Default)]
struct FilterSchedule {
    version: Option<u64>,
    next_run: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
enum FilterRun {
    Unchanged,
    Deferred(Duration),
    Applied,
}

impl FilterSchedule {
    fn run(&mut self, version: u64, start: Instant, apply: impl FnOnce() -> Instant) -> FilterRun {
        if self.version == Some(version) {
            return FilterRun::Unchanged;
        }
        if let Some(next) = self.next_run
            && start < next
        {
            return FilterRun::Deferred(next - start);
        }
        self.version = Some(version);
        let end = apply();
        let elapsed = end - start;
        // Keep slow runs to 5% of the document's time under continuous changes.
        self.next_run = (elapsed >= Duration::from_millis(1)).then(|| end + elapsed * 19);
        FilterRun::Applied
    }
}

#[inline(always)]
pub(crate) fn is_content_blocked(element: NodeRef) -> bool {
    element
        .element_prefix()
        .is_some_and(|prefix| prefix.is_content_blocked())
}

fn set_hidden(element: NodeRef, hidden: bool) {
    let prefix = element.element_prefix().unwrap();
    if prefix.is_content_blocked() != hidden {
        prefix.set_content_blocked(hidden);
        record_element_state_changed(element, FfiStateFact::LibwebContentBlocked, hidden);
    }
}

/// # Safety
/// The caller owns the filters, if any, and passes them only on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_add_text_filter(
    filters: *mut TextFilters,
    rule: ak::Span<'_, u8>,
) -> *mut TextFilters {
    let Some(steps) = serde_json::from_slice(rule.as_slice())
        .ok()
        .and_then(|steps| compile(&steps, true))
    else {
        return filters;
    };
    let filters = if filters.is_null() {
        Box::into_raw(Box::<TextFilters>::default())
    } else {
        filters
    };
    // SAFETY: The caller owns the filters or we just allocated them.
    unsafe { &mut *filters }.rules.push(steps);
    filters
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_apply_text_filters(
    document: EntryNode<'_>,
    filters: &mut TextFilters,
    retry_in_ms: &mut u32,
) -> bool {
    let (mut main_thread, document) = document.enter();
    let result = filters.schedule.run(later_version(document), Instant::now(), || {
        with_rooted_nodes(&mut main_thread, |main_thread, matches| {
            with_rooted_nodes(main_thread, |main_thread, nodes| {
                let mut text = DocumentText::new(nodes);
                for rule in &filters.rules {
                    apply(main_thread, rule, document, Some(matches), &mut text);
                    text.finish_rule();
                }
            });
            let mut seen = HashSet::new();
            let mut hidden = Vec::new();
            for &element in matches.as_slice() {
                if seen.insert(core::ptr::from_ref(element.cell())) {
                    set_hidden(element, true);
                    hidden.push(WeakNode::new(element));
                }
            }
            for element in filters.hidden.iter().filter_map(WeakNode::get) {
                if !seen.contains(&core::ptr::from_ref(element.cell())) {
                    set_hidden(element, false);
                }
            }
            filters.hidden = hidden;
        });
        Instant::now()
    });
    if let FilterRun::Deferred(delay) = result {
        *retry_in_ms = delay.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as u32;
    }
    result == FilterRun::Applied
}

/// # Safety
/// The document gives up its filters on the main thread. No element state is published during destruction.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_free_text_filters(filters: *mut TextFilters, unhide: bool) {
    if filters.is_null() {
        return;
    }
    // SAFETY: The caller gives up the box allocated by rust_dom_add_text_filter.
    let filters = unsafe { Box::from_raw(filters) };
    if unhide {
        for element in filters.hidden.iter().filter_map(WeakNode::get) {
            set_hidden(element, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::rooted_nodes::with_rooted_node_list;

    #[test]
    fn nested_elements_share_the_text_of_their_subtree() {
        use crate::dom::node_core::NodeType;
        use crate::dom::test_tree::{append_child, character_data, node};

        let main_thread = MainThread::for_test();
        let document = node(&main_thread, NodeType::DOCUMENT_NODE);
        let outer = node(&main_thread, NodeType::ELEMENT_NODE);
        let inner = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(document, outer);
        append_child(outer, character_data(&main_thread, NodeType::TEXT_NODE, "a"));
        append_child(outer, inner);
        append_child(inner, character_data(&main_thread, NodeType::TEXT_NODE, "b"));
        append_child(outer, character_data(&main_thread, NodeType::TEXT_NODE, "c"));

        let steps = |nodes: &mut RootedNodes<'_>| {
            let mut text = DocumentText::new(nodes);
            text.collect(&main_thread, document.into());
            assert!(!text.contains(&main_thread, outer.into(), &[b'x' as u16]));
            assert!(!text.contains(&main_thread, inner.into(), &[b'x' as u16]));
            assert!(text.contains(&main_thread, inner.into(), &[b'b' as u16]));
            assert_eq!(text.range(&main_thread, inner.into()), 1..2);
            assert_eq!(text.range(&main_thread, outer.into()), 0..3);

            assert_eq!(text.units, "abc".encode_utf16().collect::<Vec<_>>());
        };
        // SAFETY: The test has the main thread.
        unsafe { with_rooted_node_list(steps) };
    }

    #[test]
    fn regular_expressions_of_a_run_share_a_step_limit() {
        let search = |budget: &mut RegexBudget, text_length, steps| {
            budget.search(text_length, |limit| {
                if steps > limit {
                    (VmResult::LimitExceeded, limit)
                } else {
                    (VmResult::NoMatch, steps)
                }
            })
        };

        let mut budget = RegexBudget(120_000);
        assert_eq!(search(&mut budget, 0, 50_001), None);
        assert_eq!(search(&mut budget, 0, 50_000), Some(false));
        assert_eq!(search(&mut budget, 0, 20_001), None);
        assert_eq!(budget.search(0, |_| unreachable!()), None);

        let mut budget = RegexBudget(20);
        assert_eq!(search(&mut budget, 100, 0), Some(false));
        assert_eq!(search(&mut budget, 100, 0), Some(false));
        assert_eq!(budget.search(100, |_| unreachable!()), None);
    }

    #[test]
    fn slow_runs_coalesce_changes_without_losing_the_last_change() {
        let mut schedule = FilterSchedule::default();
        let start = Instant::now();
        let mut runs = Vec::new();
        let mut update = |version, at, duration| {
            let now = start + Duration::from_millis(at);
            schedule.run(version, now, || {
                runs.push(version);
                now + Duration::from_micros(duration)
            })
        };

        assert_eq!(update(1, 0, 500), FilterRun::Applied);
        assert_eq!(update(2, 1, 2000), FilterRun::Applied);
        assert_eq!(update(2, 4, 0), FilterRun::Unchanged);
        assert_eq!(update(3, 5, 0), FilterRun::Deferred(Duration::from_millis(36)));
        assert_eq!(update(4, 40, 0), FilterRun::Deferred(Duration::from_millis(1)));
        assert_eq!(update(4, 41, 500), FilterRun::Applied);
        assert_eq!(update(5, 42, 500), FilterRun::Applied);
        assert_eq!(update(5, 43, 0), FilterRun::Unchanged);
        assert_eq!(runs, [1, 2, 4, 5]);
    }
}
