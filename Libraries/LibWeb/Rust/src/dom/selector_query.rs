/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The selector queries of the DOM: querySelector(), querySelectorAll(), matches() and closest().
//!
//! A document caches the queries scripts make, each with its parsed selectors and the program they compile to, by the
//! selectors string. It also caches the results of querySelector() and querySelectorAll() by query and root. A cached
//! result is checked against the version counters of the tree the root is in, so nothing is notified as the DOM changes.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::cmp::Ordering;
use core::ops::ControlFlow;
use std::collections::VecDeque;
use std::collections::hash_map::Entry;
use std::rc::Rc;

use ak::Utf16String;
use hashbrown::HashTable;
use smallvec::SmallVec;

use super::id_map;
use super::node::NodeCell;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_core::NodePointer;
use super::node_ref::NodeRef;
use super::queries::is_before;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_nodes;
use super::strings::string_hash;
use super::tree_version::dom_tree_version;
use super::tree_version::last_garbage_collection_stamp;
use super::tree_version::later_version;
use crate::css::dom_selector_matching::DomIdLookupKind;
use crate::css::dom_selector_matching::DomSelectorProgram;
use crate::css::dom_selector_matching::DomSelectorQuery;
use crate::css::dom_selector_matching::compile_program;
use crate::css::selector::RustSelector;
use crate::css::selector::SelectorRef;
use crate::css::selector_operations::contains_named_namespace;
use crate::css::selector_operations::query_facts;
use crate::css::selector_parser::SelectorParsingMode;
use crate::css::selector_parser::SelectorType;
use crate::css::selector_parser::StyleNestingParent;
use crate::css::selector_parser::parse_selector_list;
use crate::css::style::fast_hash::FastMap;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// A selectors string parsed for use by querySelector(), querySelectorAll(), matches() and closest().
/// Documents cache these per selector string, so one SelectorQuery may be reused by many queries.
pub(crate) struct SelectorQuery {
    selectors: Box<[SelectorRef]>,
    /// The selectors compiled for the DOM matcher, when a query first needs them.
    program: OnceCell<DomSelectorProgram>,
    /// Set by the document's cache each time it hands out the query again, so that a full cache can give a query in use
    /// another turn as it looks for one to evict.
    is_marked_used: Cell<bool>,
    /// Whether the selector is a lone `*`, which every element matches: a query then collects the subtree's elements
    /// without matching any of them.
    matches_every_element: bool,
    /// Whether matching can only change when the dom_tree_version (plus character_data_version, see below) of the tree
    /// the element is in changes. Queries with selectors that depend on other state (:hover, :checked, :target, etc) are
    /// not cacheable.
    is_result_cacheable: bool,
    /// Whether matching also depends on character data (only :empty), so cached results must additionally be validated
    /// against the tree's character_data_version.
    depends_on_character_data: bool,
}

impl SelectorQuery {
    fn new(selectors: Box<[SelectorRef]>) -> Self {
        let facts: SmallVec<[_; 4]> = selectors.iter().map(|selector| query_facts(selector.view())).collect();
        Self {
            program: OnceCell::new(),
            is_marked_used: Cell::new(false),
            matches_every_element: matches!(facts.as_slice(), [facts] if facts.matches_every_element),
            is_result_cacheable: !facts.iter().any(|facts| facts.depends_on_other_state),
            depends_on_character_data: facts.iter().any(|facts| facts.depends_on_character_data),
            selectors,
        }
    }

    /// The query `text` is parsed into, or none if it does not parse.
    fn parse(text: &Utf16String) -> Option<Self> {
        let selectors = parse_selector_list(
            text.as_units(),
            &[],
            SelectorType::Standalone,
            SelectorParsingMode::Standard,
        )
        .ok()?
        .into_list(StyleNestingParent::None);
        let selectors: Box<[SelectorRef]> = selectors.selectors.owned().collect();

        // "Note: Support for namespaces within selectors is not planned and will not be added."
        if selectors
            .iter()
            .any(|selector| contains_named_namespace(selector.view()))
        {
            return None;
        }
        Some(Self::new(selectors))
    }

    /// The query with `scope` as its scoping root, to run on nodes whose node document is `document`.
    fn scoped_to(&self, document: NodeRef, scope: NodeRef) -> DomSelectorQuery<'_> {
        // NB: A document is an HTML document or not for all its life.
        let program = self.program.get_or_init(|| {
            let is_html_document = document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT != 0;
            compile_program(self.selectors.iter().cloned(), is_html_document)
        });
        DomSelectorQuery {
            program,
            scope,
            ids_and_classes_ignore_case: document.document_core().in_quirks_mode(),
        }
    }

    fn matches(&self, main_thread: &mut MainThread<'_>, element: NodeRef, scope: NodeRef) -> bool {
        self.matches_every_element || self.scoped_to(element.document(), scope).matches(main_thread, element)
    }

    /// The version of the results of the query with `root` as its root.
    fn result_version(&self, root: NodeRef) -> u64 {
        // NB: Both counters take stamps from the same sequence. For selectors involving :empty, a change to either
        //     counter gives the result a new version.
        match self.depends_on_character_data {
            true => later_version(root),
            false => dom_tree_version(root),
        }
    }

    /// Calls `found` with each element under `root` that matches the query, in tree order, until it breaks.
    fn for_each_match(
        &self,
        main_thread: &mut MainThread<'_>,
        root: NodeRef,
        found: &mut impl FnMut(NodeRef) -> ControlFlow<()>,
    ) {
        if self.matches_every_element {
            let mut next = root.next_in_subtree(root);
            while let Some(node) = next {
                if node.is_element() && found(node).is_break() {
                    return;
                }
                next = node.next_in_subtree(root);
            }
            return;
        }

        let document = root.document();
        // NB: The original scoping root is kept even when an ID narrows the search to one of its subtrees.
        let query = self.scoped_to(document, root);
        let lookup = query.program.id_lookup();
        // NB: An id the query names is looked up in the id map of the tree the query is made in, which holds the
        //     elements of a connected tree. A quirks-mode document compares ids ignoring case, which the map does not.
        if lookup.kind == DomIdLookupKind::None || !root.is_connected() || query.ids_and_classes_ignore_case {
            query.for_each_in_subtree(main_thread, root, found);
            return;
        }
        // SAFETY: The selectors of the query keep the string alive.
        let id = unsafe { ak::Utf16FlyString::from_raw_borrowed(lookup.id) };
        let tree_root = root.root();
        let (element, element_count) = id_map::element_with_id(tree_root, &id);
        // No element without the id holds a match.
        let Some(element) = element else {
            return;
        };
        let is_under_root = |node: NodeRef| match tree_root == root {
            true => node != root,
            false => root.is_ancestor_of(node),
        };
        if lookup.kind == DomIdLookupKind::Subject {
            // Only the elements with the id can match.
            with_rooted_nodes(main_thread, |main_thread, candidates| {
                if element_count == 1 {
                    candidates.push(element);
                } else {
                    id_map::elements_with_id(tree_root, &id, candidates);
                }
                // NB: Comparing the tree positions of two elements can walk their siblings, so the elements outside the
                //     root are left out before the rest are sorted.
                candidates.retain(is_under_root);
                candidates.sort_unstable_by(|a, b| match is_before(*a, *b) {
                    true => Ordering::Less,
                    false => Ordering::Greater,
                });
                for index in 0..candidates.len() {
                    let candidate = candidates.get(index);
                    if query.matches(main_thread, candidate) && found(candidate).is_break() {
                        return;
                    }
                }
            });
            return;
        }

        // NB: The subtrees of several elements with the id can nest, which only a walk of the whole tree visits once.
        //     Otherwise every match is under the element with the id, or under its parent past a sibling combinator.
        let search_root = match (element_count, lookup.kind) {
            (1, DomIdLookupKind::AncestorsParent) => element.parent(),
            (1, _) => Some(element),
            _ => None,
        };
        let search_root = search_root
            .filter(|search_root| *search_root == root || is_under_root(*search_root))
            .unwrap_or(root);
        query.for_each_in_subtree(main_thread, search_root, found);
    }
}

/// How much of the matches a cached result holds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultType {
    FirstOnly,
    All,
}

/// The address of the root and that of the query of a cached result.
type ResultKey = (usize, *const SelectorQuery);

fn result_key(root: NodeRef, query: &Rc<SelectorQuery>) -> ResultKey {
    (core::ptr::from_ref(root.cell()).addr(), Rc::as_ptr(query))
}

/// A cached result of querySelector() or querySelectorAll().
struct CachedResult {
    /// The stamp of the last garbage collection before the result was found. Nothing frees a node between two garbage
    /// collections, so until the next one the key names the root the result was found for, and the elements are alive.
    /// The result is not read after it. The cache thus never keeps a root or an element alive.
    garbage_collection_stamp: u64,
    /// Keeps the query alive, and its address unique, even if the document no longer caches it.
    _query: Rc<SelectorQuery>,
    version: u64,
    ids_and_classes_ignore_case: bool,
    result_type: ResultType,
    /// Descendants of the root while its version is unchanged. A result of querySelector() has at most one.
    elements: SmallVec<[NodePointer; 1]>,
}

/// A query a document caches by its text, or none for a text that does not parse.
struct CachedQuery {
    /// The hash AK gives the text.
    hash: u32,
    text: Utf16String,
    query: Option<Rc<SelectorQuery>>,
}

/// The selector queries a document caches, and their results.
#[derive(Default)]
struct SelectorQueryCache {
    queries: HashTable<CachedQuery>,
    /// The hash and the text of each cached query, oldest first.
    queries_by_age: VecDeque<(u32, Utf16String)>,
    /// The text and the query the last lookup found.
    last_query: Option<(Utf16String, Option<Rc<SelectorQuery>>)>,
    results: FastMap<ResultKey, CachedResult>,
}

/// The hash the table keys a query by, which spreads AK's 32-bit hash over 64 bits.
#[inline(always)]
fn table_hash(hash: u32) -> u64 {
    u64::from(hash).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

impl SelectorQueryCache {
    fn query_for(&mut self, text: &Utf16String) -> Option<Rc<SelectorQuery>> {
        const MAX_SELECTOR_QUERY_CACHE_SIZE: usize = 512;

        // NB: A script that builds the same selector text again for each call asks with a string that has no hash yet,
        //     which this answers without hashing it.
        if let Some((last_text, query)) = &self.last_query
            && last_text == text
        {
            if let Some(query) = query {
                query.is_marked_used.set(true);
            }
            return query.clone();
        }

        // NB: A string remembers its hash, so a script asking with the same string again does not hash its text again.
        // SAFETY: The string is live.
        let hash = unsafe { string_hash(text.raw_identity()) };
        let query = match self
            .queries
            .find(table_hash(hash), |cached| cached.hash == hash && cached.text == *text)
        {
            Some(cached) => {
                if let Some(query) = &cached.query {
                    query.is_marked_used.set(true);
                }
                cached.query.clone()
            }
            None => {
                let query = SelectorQuery::parse(text).map(Rc::new);
                if self.queries.len() >= MAX_SELECTOR_QUERY_CACHE_SIZE {
                    self.evict_a_query();
                }
                self.queries_by_age.push_back((hash, text.clone()));
                self.queries.insert_unique(
                    table_hash(hash),
                    CachedQuery {
                        hash,
                        text: text.clone(),
                        query: query.clone(),
                    },
                    |cached| table_hash(cached.hash),
                );
                query
            }
        };
        self.last_query = Some((text.clone(), query.clone()));
        query
    }

    /// Evicts the oldest query not used since the cache last came to it, sending the used ones it passes to the back. A
    /// page cycling through a working set of selectors that fits the cache then stops missing, instead of evicting
    /// members of that set over and over. A selector that did not parse has no query to recompile and gets no second
    /// turn. A query goes around once per use at most, so a miss costs a constant amount of work on average.
    fn evict_a_query(&mut self) {
        while let Some((hash, text)) = self.queries_by_age.pop_front() {
            let entry = self
                .queries
                .find_entry(table_hash(hash), |cached| cached.hash == hash && cached.text == text)
                .ok()
                .expect("the cache holds every query it knows the age of");
            if entry
                .get()
                .query
                .as_ref()
                .is_none_or(|query| !query.is_marked_used.replace(false))
            {
                entry.remove();
                return;
            }
            self.queries_by_age.push_back((hash, text));
        }
    }

    /// The elements of the cached result of `query` with `root` as its root, if it is still that, and of at least the
    /// matches `result_type` says.
    fn result(
        &mut self,
        main_thread: &MainThread<'_>,
        root: NodeRef,
        query: &Rc<SelectorQuery>,
        result_type: ResultType,
    ) -> Option<impl ExactSizeIterator<Item = NodeRef>> {
        let Entry::Occupied(entry) = self.results.entry(result_key(root, query)) else {
            return None;
        };
        let result = entry.get();
        // NB: Quirks mode changes how id and class selectors match.
        if result.garbage_collection_stamp != last_garbage_collection_stamp(main_thread)
            || result.version != query.result_version(root)
            || result.ids_and_classes_ignore_case != root.document_core().in_quirks_mode()
        {
            entry.remove();
            return None;
        }
        let result = &*entry.into_mut();
        (result_type == ResultType::FirstOnly || result.result_type == ResultType::All).then(|| {
            result
                .elements
                .iter()
                // SAFETY: The elements were alive when the result was found, and no garbage collection has run since.
                .map(|element| unsafe { NodeRef::from_pointer(*element) })
        })
    }

    fn set_result(
        &mut self,
        main_thread: &MainThread<'_>,
        root: NodeRef,
        query: &Rc<SelectorQuery>,
        result_type: ResultType,
        elements: &[NodeRef],
    ) {
        const MAX_QUERY_SELECTOR_RESULT_CACHE_SIZE: usize = 64;

        let result = CachedResult {
            garbage_collection_stamp: last_garbage_collection_stamp(main_thread),
            _query: query.clone(),
            version: query.result_version(root),
            ids_and_classes_ignore_case: root.document_core().in_quirks_mode(),
            result_type,
            elements: elements.iter().map(|element| element.pointer()).collect(),
        };
        let key = result_key(root, query);
        if self.results.len() >= MAX_QUERY_SELECTOR_RESULT_CACHE_SIZE
            && !self.results.contains_key(&key)
            && let Some(evicted) = self.results.keys().next().copied()
        {
            self.results.remove(&evicted);
        }
        self.results.insert(key, result);
    }
}

struct SharedSelectorQueryCache(RefCell<SelectorQueryCache>);

/// The selector queries a document caches, in a field that is null until its first query.
#[repr(transparent)]
pub struct SelectorQueryCacheField(Cell<*mut SharedSelectorQueryCache>);

const _: () = assert!(size_of::<SelectorQueryCacheField>() == 8);

impl SelectorQueryCacheField {
    #[inline(always)]
    pub(super) const fn empty() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    fn cache(&self) -> &RefCell<SelectorQueryCache> {
        if self.0.get().is_null() {
            self.0
                .set(Box::into_raw(Box::new(SharedSelectorQueryCache(RefCell::default()))));
        }
        // SAFETY: The field owns the cache, which lives until release().
        &unsafe { &*self.0.get() }.0
    }

    /// Frees the cache, if any, as LibGC destroys the document whose field this is.
    pub(super) fn release(&self) {
        let cache = self.0.replace(core::ptr::null_mut());
        if !cache.is_null() {
            // SAFETY: The field owned the cache, which was allocated as a Box.
            drop(unsafe { Box::from_raw(cache) });
        }
    }
}

/// A selectors string that does not parse.
pub struct InvalidSelectors;

/// https://drafts.csswg.org/selectors-4/#parse-a-selector
fn parse_a_selector(document: NodeRef, selectors: &Utf16String) -> Result<Rc<SelectorQuery>, InvalidSelectors> {
    let cache = document.document_core().selector_queries().cache();
    cache.borrow_mut().query_for(selectors).ok_or(InvalidSelectors)
}

fn has_child_element(root: NodeRef) -> bool {
    root.children().any(|child| child.is_element())
}

/// The first result of running scope-match a selectors string `selectors` against `root`, if any.
/// https://dom.spec.whatwg.org/#scope-match-a-selectors-string
pub(crate) fn query_selector(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    selectors: &Utf16String,
) -> Result<Option<NodeRef>, InvalidSelectors> {
    // 1. Let s be the result of parse a selector selectors.
    // 2. If s is failure, then throw a "SyntaxError" DOMException.
    let document = root.document();
    let query = parse_a_selector(document, selectors)?;

    // 3. Return the result of match a selector against a tree with s and node’s root using scoping root node.
    if !has_child_element(root) {
        return Ok(None);
    }
    let cache = document.document_core().selector_queries().cache();
    if query.is_result_cacheable
        && let Some(mut elements) = cache
            .borrow_mut()
            .result(main_thread, root, &query, ResultType::FirstOnly)
    {
        return Ok(elements.next());
    }

    // FIXME: This should be shadow-including. https://drafts.csswg.org/selectors-4/#match-a-selector-against-a-tree
    let mut first = None;
    query.for_each_match(main_thread, root, &mut |element| {
        first = Some(element);
        ControlFlow::Break(())
    });

    if query.is_result_cacheable {
        cache
            .borrow_mut()
            .set_result(main_thread, root, &query, ResultType::FirstOnly, first.as_slice());
    }
    Ok(first)
}

/// Runs `steps` with the result of running scope-match a selectors string `selectors` against `root`.
/// https://dom.spec.whatwg.org/#scope-match-a-selectors-string
pub(crate) fn with_query_selector_all<R>(
    main_thread: &mut MainThread<'_>,
    root: NodeRef,
    selectors: &Utf16String,
    steps: impl FnOnce(&RootedNodes<'_>) -> R,
) -> Result<R, InvalidSelectors> {
    // 1. Let s be the result of parse a selector selectors.
    // 2. If s is failure, then throw a "SyntaxError" DOMException.
    let document = root.document();
    let query = parse_a_selector(document, selectors)?;

    // 3. Return the result of match a selector against a tree with s and node’s root using scoping root node.
    Ok(with_rooted_nodes(main_thread, |main_thread, elements| {
        if !has_child_element(root) {
            return steps(elements);
        }
        let cache = document.document_core().selector_queries().cache();
        if query.is_result_cacheable
            && let Some(cached_elements) = cache.borrow_mut().result(main_thread, root, &query, ResultType::All)
        {
            elements.reserve(cached_elements.len());
            for element in cached_elements {
                elements.push(element);
            }
        } else {
            // FIXME: This should be shadow-including. https://drafts.csswg.org/selectors-4/#match-a-selector-against-a-tree
            query.for_each_match(main_thread, root, &mut |element| {
                elements.push(element);
                ControlFlow::Continue(())
            });
            if query.is_result_cacheable {
                cache
                    .borrow_mut()
                    .set_result(main_thread, root, &query, ResultType::All, elements.as_slice());
            }
        }
        steps(elements)
    }))
}

/// https://dom.spec.whatwg.org/#dom-element-matches
pub(crate) fn matches(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    selectors: &Utf16String,
) -> Result<bool, InvalidSelectors> {
    // 1. Let s be the result of parse a selector from selectors.
    // 2. If s is failure, then throw a "SyntaxError" DOMException.
    let query = parse_a_selector(this.document(), selectors)?;

    // 3. If the result of match a selector against an element, using s, this, and scoping root this, returns success,
    //    then return true; otherwise, return false.
    Ok(query.matches(main_thread, this, this))
}

/// https://dom.spec.whatwg.org/#dom-element-closest
pub(crate) fn closest(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    selectors: &Utf16String,
) -> Result<Option<NodeRef>, InvalidSelectors> {
    // 1. Let s be the result of parse a selector from selectors.
    // 2. If s is failure, then throw a "SyntaxError" DOMException.
    let document = this.document();
    let query = parse_a_selector(document, selectors)?;

    // 3. Let elements be this’s inclusive ancestors that are elements, in reverse tree order.
    // 4. For each element in elements, if match a selector against an element, using s, element, and scoping root this,
    //    returns success, return element.
    // 5. Return null.
    Ok(query.scoped_to(document, this).closest(main_thread, this))
}

/// Whether `element` matches `selector` with `scope` as the scoping root.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_matches_selector(
    element: &NodeCell,
    selector: &RustSelector,
    scope: &NodeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: Guaranteed by the caller.
    let scope = unsafe { NodeRef::from_cell(scope, &main_thread) };
    SelectorQuery::new(Box::new([selector.selector.clone()])).matches(&mut main_thread, element, scope)
}
