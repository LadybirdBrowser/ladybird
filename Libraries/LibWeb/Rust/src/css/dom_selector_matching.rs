/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Selector matching for the DOM query APIs (`querySelector()`, `querySelectorAll()`, `matches()` and `closest()`),
//! against the DOM itself.
//!
//! A query's selectors are matched by the one selector evaluator with the live DOM as its subject, and a query plan
//! holds what its selectors tell it ahead of walking. A query reads the DOM where it stands: nothing is mirrored for
//! it and the style engine is not consulted. Every fact a selector tests is asked of the DOM through the callbacks the
//! host passes in.
//!
//! A query borrows the nodes it reads for as long as it runs, which the DOM must not change for, see Node. Before a
//! query can read an element's style attribute, it must be written back if script has changed the element's inline
//! style since, which changes the element's attribute list. So the query never writes it: it stops where it would have
//! to, which ends every borrow of a node, and the entry point writes the attribute and runs the query again from the
//! element it was matching, see synchronize_style_attribute(). The elements before that one matched without reading
//! that element's style attribute, so their answers stand.

use crate::css::ffi_support::OwnedBox;
use std::ffi::c_void;
use std::ptr::NonNull;

use crate::dom::child_index::ChildIndexAmong;
use crate::dom::child_index::child_index;
use crate::dom::child_index::child_index_from_end;
use crate::dom::element::Element;
use crate::dom::element_core::Attribute;
use crate::dom::language;
use crate::dom::node::Node;
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeType;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::StringField;
use crate::html::custom_states;
use crate::stage::MainThread;

use smallvec::SmallVec;

use super::css_tokenizer::TokenizerInput;
use super::selector::RustSelector;
use super::selector::SimpleSelector;
use super::style::fast_hash::FastMap as HashMap;
use super::style::index::StyleAtomID;
use super::style::input_types::StateFact;
use super::style::selector::NthPosition;
use super::style::selector_evaluation::ElementFeatures;
use super::style::selector_evaluation::SelectorBindings;
use super::style::selector_evaluation::SelectorEvaluator;
use super::style::selector_evaluation::SelectorSubject;
use super::style::selector_evaluation::SelectorTree;

/// What the matcher asks of the DOM that the nodes' cores do not tell it. Every node is a live node for the duration of
/// the query, and every node a callback returns is one too, or null for none. No callback changes the DOM, but for
/// synchronize_style_attribute, which a query never calls.
#[repr(C)]
pub struct FfiDomSelectorCallbacks {
    /// Writes the declarations of the element's inline style to its style attribute, as C++ does before the attribute
    /// is read, which changes the element's attribute list. Only called through synchronize_style_attribute(), between
    /// two runs of a query.
    pub synchronize_style_attribute: unsafe extern "C" fn(element: &NodeCell),
    /// The bit of the DOM's filter of the attribute names and classes in a subtree for a name.
    pub name_filter_bit: unsafe extern "C" fn(local_name: usize) -> u64,
    /// The interned identity of the element's directionality: `ltr` or `rtl`.
    pub directionality: unsafe extern "C" fn(element: &NodeCell) -> usize,
    /// The element's heading level, or zero when it is not a heading.
    pub heading_level: unsafe extern "C" fn(element: &NodeCell) -> u32,
}

/// A node or null that a query names, which C++ sees as an opaque pointer: the GC plugin rejects a raw cell pointer
/// field.
#[repr(transparent)]
pub struct FfiQueryNode(*const NodeCell);

/// One selector query: the compiled selectors, and the context `:scope` and `:host` are resolved in.
#[repr(C)]
pub struct FfiDomSelectorQuery {
    pub program: *const DomSelectorProgram,
    pub callbacks: *const FfiDomSelectorCallbacks,
    /// The element `:scope` names: the element the query is scoped to, or the document element for a query scoped to
    /// a document, a shadow root or a fragment. Null for none.
    pub scope: FfiQueryNode,
    /// The shadow root of the tree the query is made in, or null outside one.
    pub shadow_root: FfiQueryNode,
    /// Whether ids and classes compare ASCII case-insensitively, as they do in a quirks-mode document.
    pub ids_and_classes_ignore_case: bool,
}

/// Where the matches of a query lie relative to the element with the id it names.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FfiDomIdLookupKind {
    /// The query names no id its matches can be found by.
    None,
    /// Every match has the id.
    Subject,
    /// Every match is a descendant of the element with the id.
    Ancestor,
    /// Every match is a descendant of the parent of the element with the id, which is a sibling of an ancestor of
    /// the match, or of the match itself.
    AncestorsParent,
}

/// An id a query's matches can be found by, which the host looks up in the id map of the tree it queries instead
/// of walking the whole tree.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FfiDomIdLookup {
    /// The raw identity of the id, or zero for `FfiDomIdLookupKind::None`.
    pub id: usize,
    pub kind: FfiDomIdLookupKind,
}

impl FfiDomIdLookup {
    const NONE: Self = Self {
        id: 0,
        kind: FfiDomIdLookupKind::None,
    };

    /// The id the one selector of a query names nearest its subject, as long as only descendant, child and sibling
    /// combinators lie between them. Only the combinator right of the compound with the id decides how its element
    /// relates to the matches: past a descendant or child combinator the matches are its descendants, and past a
    /// sibling combinator they are descendants of its parent.
    fn of(selector: crate::css::selector::Selector<'_>, raw: impl Fn(StyleAtomID) -> usize) -> Self {
        use crate::css::selector::Combinator;
        let id_of = |compound: crate::css::selector::Selector<'_>| {
            compound
                .first_compound()
                .simple_selectors
                .iter()
                .find_map(|simple| match simple {
                    SimpleSelector::Id(name) => Some(raw(name.name)),
                    _ => None,
                })
                .filter(|&id| id != 0)
        };
        if let Some(id) = id_of(selector) {
            return Self {
                id,
                kind: FfiDomIdLookupKind::Subject,
            };
        }
        let mut current = selector;
        while let Some((combinator, left)) = current.left() {
            let kind = match combinator {
                Combinator::Descendant | Combinator::ImmediateChild => FfiDomIdLookupKind::Ancestor,
                Combinator::NextSibling | Combinator::SubsequentSibling => FfiDomIdLookupKind::AncestorsParent,
                _ => return Self::NONE,
            };
            if left.is_relative_anchor() {
                return Self::NONE;
            }
            if let Some(id) = id_of(left) {
                return Self { id, kind };
            }
            current = left;
        }
        Self::NONE
    }
}

crate::stage::main_thread_ffi_entries!(without_host);

/// A node of the DOM a query reads, which is an element, or the shadow root of the tree the query is made in.
type DomNode<'q> = Node<'q>;

/// The raw identities of the names the subject of a relative selector requires, each with whether it is an id or a
/// class, which a quirks-mode document compares ignoring case.
type SubjectNames = Box<[(bool, usize)]>;

/// How many bits the filter of the names in an anchor's subtree has.
const SUBTREE_NAME_FILTER_WORDS: usize = 64;

/// The names of the elements in the subtree of a `:has()` anchor, as bits of a bloom filter.
type SubtreeNameFilter = std::rc::Rc<[u64; SUBTREE_NAME_FILTER_WORDS]>;

/// The two bits of a subtree name filter a name sets.
fn subtree_name_filter_bits(raw: usize) -> [usize; 2] {
    let hash = (raw as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let bits = (SUBTREE_NAME_FILTER_WORDS * 64) as u64;
    [((hash >> 32) % bits) as usize, ((hash >> 16) % bits) as usize]
}

/// The node a callback returns or a query names, or none for null.
///
/// # Safety
///
/// `node` must be null or a live node, and the DOM must not change during the query.
unsafe fn optional_node<'q>(node: *const NodeCell, main_thread: &'q MainThread<'_>) -> Option<DomNode<'q>> {
    // SAFETY: Guaranteed by the caller.
    unsafe { node.as_ref().map(|cell| Node::from_cell(cell, main_thread)) }
}

/// A `:has()` argument list, with the names each of its selectors' subjects requires, if each requires any.
type DescendantList = (
    crate::css::style::selector_evaluation::SelectorListKey,
    Option<Box<[SubjectNames]>>,
);

/// A selector query compiled for one kind of document, as the host caches it with the query.
pub struct DomSelectorProgram {
    /// The raw identity of each name the selectors compare, by its atom, in an open-addressed table at most half full,
    /// whose size is a power of two: a name lies in the slot its atom's low bits name, or in the first free one after.
    raws: Box<[(StyleAtomID, usize)]>,
    /// The roots of the entries that can name an element. A query names elements, and a pseudo-element is not one.
    /// The local name every subject requires its element to have, or zero.
    subject_local_name: usize,
    /// Every class each subject requires its element to have, as written.
    subject_classes: Box<[usize]>,
    /// The classes and attribute names the compounds of each selector name directly, each with whether it is a class.
    /// A selector matches only in a tree holding all of its names.
    names_in_the_tree: Box<[SubjectNames]>,
    /// The local names of the attributes every subject requires its element to carry.
    required_attribute_names: Box<[usize]>,
    /// The raw identity of every attribute local name the selectors compare, sorted.
    attribute_names: Box<[usize]>,
    /// Whether any attribute selector can read the element's inline style.
    reads_style_attribute: bool,
    /// Whether the local name and first class tests cover the entire query.
    covered_by_walk: bool,
    /// Whether matching one element can ask the same question twice, which is only worth remembering answers for.
    lone_match_repeats_questions: bool,
    /// The `:has()` argument lists whose every selector starts with a descendant combinator, which match under no
    /// descendant of an anchor they do not match under: the elements a match under the descendant would be are all
    /// under the anchor too. Where every selector's subject requires a name, with those names by selector: such a list
    /// matches under no anchor whose subtree lacks a name of every selector.
    descendant_lists: Box<[DescendantList]>,
    /// The id a query of one selector finds its matches by.
    id_lookup: FfiDomIdLookup,
    /// The selectors the query matches by, and the HTML namespace's atom.
    sources: Box<[crate::css::selector::SelectorRef]>,
    html_namespace: Option<crate::css::style::AtomLease>,
}

impl DomSelectorProgram {
    /// The attribute names and the classes every match carries, as bits of the DOM's filter of names in a subtree. A
    /// class compared ignoring case can be written in another case than the element's.
    fn required_name_bits(&self, dom: &FfiDomSelectorCallbacks, ignore_case: bool) -> u64 {
        let classes: &[usize] = if ignore_case { &[] } else { &self.subject_classes };
        self.required_attribute_names
            .iter()
            .chain(classes)
            .fold(0, |bits, &name| bits | unsafe { (dom.name_filter_bit)(name) })
    }
}

fn raw_of(atom: StyleAtomID) -> usize {
    crate::css::style::process_atoms().local_raw_of(atom).unwrap_or(0)
}

/// What the selectors of a query name, anywhere in them.
#[derive(Default)]
struct QueryNames {
    /// The raw identity of every name the query compares, which it looks up once here.
    raws: Vec<(StyleAtomID, usize)>,
    /// The raw identity of every attribute local name the query compares, in either case.
    attribute_names: Vec<usize>,
    /// A walk up or back tests each element it passes once, and so does a count of the siblings `of S` matches, unless
    /// what it tests reaches beyond the element it tests.
    lone_match_repeats_questions: bool,
    descendant_lists: Vec<DescendantList>,
}

fn collect_query_names(selectors: &[crate::css::selector::SelectorRef]) -> QueryNames {
    use crate::css::selector::PseudoClassType;
    let mut found = QueryNames::default();
    let QueryNames {
        raws,
        attribute_names,
        lone_match_repeats_questions,
        descendant_lists,
    } = &mut found;
    let atoms = crate::css::style::process_atoms();
    for selector in selectors {
        visit_query_selector(
            selector.view(),
            &mut |simple| {
                let names = match simple {
                    SimpleSelector::TagName(name) => Some(name.name),
                    SimpleSelector::Id(name) | SimpleSelector::Class(name) => Some(name.name),
                    SimpleSelector::Attribute(attribute) => Some(attribute.qualified_name.name),
                    SimpleSelector::PseudoClass(pseudo_class)
                        if matches!(pseudo_class.pseudo_class, PseudoClassType::Dir | PseudoClassType::State)
                            && !pseudo_class.identifier_identity.is_none() =>
                    {
                        Some(pseudo_class.identifier_identity)
                    }
                    _ => None,
                };
                for name in names.into_iter().flat_map(|name| [name, atoms.ascii_lowercase(name)]) {
                    if !raws.iter().any(|&(known, _)| known == name) {
                        raws.push((name, raw_of(name)));
                    }
                    if matches!(simple, SimpleSelector::Attribute(_)) {
                        attribute_names.push(raw_of(name));
                    }
                }
                if let SimpleSelector::PseudoClass(pseudo_class) = simple
                    && pseudo_class.pseudo_class == PseudoClassType::Has
                    && let Some(list) = pseudo_class.argument_selector_list.identity()
                    && !descendant_lists.iter().any(|&(known, _)| known == list)
                    && pseudo_class.argument_selector_list.iter().all(|relative| {
                        matches!(
                            relative.leftmost_compound().combinator,
                            crate::css::selector::Combinator::Descendant
                        )
                    })
                {
                    descendant_lists.push((list, names_required_under_anchor(pseudo_class.argument_selector_list)));
                }
            },
            lone_match_repeats_questions,
        );
    }
    found
}

/// What the subject compound of every selector of a query tests directly, written as every element carrying it carries
/// it, which is what each match has.
#[derive(Default)]
struct SubjectRequirements {
    local_name: usize,
    classes: Vec<usize>,
    attribute_names: Vec<usize>,
}

impl SubjectRequirements {
    /// Whether next_element_in_subtree() already checks every simple selector,
    /// provided it can compare classes case sensitively. Selector queries have
    /// no default namespace.
    fn covers(&self, selector: crate::css::selector::Selector<'_>) -> bool {
        use crate::css::selector::NamespaceType;

        let any_namespace = |namespace| matches!(namespace, NamespaceType::Default | NamespaceType::Any);
        selector.left().is_none()
            && selector
                .first_compound()
                .simple_selectors
                .iter()
                .all(|simple| match simple {
                    SimpleSelector::Class(name) => self.classes.first() == Some(&raw_of(name.name)),
                    SimpleSelector::TagName(name) => self.local_name != 0 && any_namespace(name.namespace_type),
                    SimpleSelector::Universal(name) => any_namespace(name.namespace_type),
                    _ => false,
                })
    }
}

/// Whether `attribute` names an attribute every element carrying it carries under that name, as the filter of names in
/// a subtree holds it.
fn names_a_filtered_attribute(attribute: &crate::css::selector::AttributeSelector<'_>) -> bool {
    attribute.qualified_name.name_is_ascii_lowercase
        && matches!(
            attribute.qualified_name.namespace_type,
            crate::css::selector::NamespaceType::Default | crate::css::selector::NamespaceType::None
        )
}

fn subject_requirements(selectors: &[crate::css::selector::SelectorRef]) -> SubjectRequirements {
    use crate::css::selector::PseudoClassType;
    let mut local_name = None;
    let mut classes: Option<Vec<usize>> = None;
    let mut attribute_names: Option<Vec<usize>> = None;
    for selector in selectors {
        let selector = selector.view();
        let mut required_local_name = None;
        let mut required_by_entry = SmallVec::<[usize; 4]>::new();
        let mut classes_of_entry = SmallVec::<[usize; 4]>::new();
        // NB: An `:is()` or `:where()` of one compound requires what the compound does.
        let mut subject_simples = SmallVec::<[SimpleSelector<'_>; 8]>::new();
        for simple in selector.first_compound().simple_selectors.iter() {
            if let SimpleSelector::PseudoClass(pseudo_class) = &simple
                && matches!(pseudo_class.pseudo_class, PseudoClassType::Is | PseudoClassType::Where)
            {
                if let Some(argument) = pseudo_class.argument_selector_list.single()
                    && argument.left().is_none()
                {
                    subject_simples.extend(argument.first_compound().simple_selectors.iter());
                }
                continue;
            }
            subject_simples.push(simple);
        }
        for simple in &subject_simples {
            match simple {
                SimpleSelector::TagName(name) if name.name_is_ascii_lowercase => {
                    required_local_name = Some(raw_of(name.name));
                }
                SimpleSelector::Attribute(attribute) if names_a_filtered_attribute(attribute) => {
                    required_by_entry.push(raw_of(attribute.qualified_name.name));
                }
                SimpleSelector::Class(name) => classes_of_entry.push(raw_of(name.name)),
                _ => {}
            }
        }
        local_name = match local_name {
            None => Some(required_local_name),
            Some(agreed) => Some(agreed.filter(|&agreed| Some(agreed) == required_local_name)),
        };
        match &mut attribute_names {
            None => attribute_names = Some(required_by_entry.into_vec()),
            Some(required) => required.retain(|name| required_by_entry.contains(name)),
        }
        match &mut classes {
            None => classes = Some(classes_of_entry.into_vec()),
            Some(classes) => classes.retain(|class| classes_of_entry.contains(class)),
        }
    }
    let mut classes = classes.unwrap_or_default();
    classes.retain(|&class| class != 0);
    SubjectRequirements {
        local_name: local_name.flatten().unwrap_or(0),
        classes,
        attribute_names: attribute_names.unwrap_or_default(),
    }
}

/// The classes and attribute names the compounds of `selector` name directly.
fn names_in_the_tree_of(selector: crate::css::selector::Selector<'_>) -> SubjectNames {
    selector
        .compounds()
        .flat_map(|compound| compound.simple_selectors.iter())
        .filter_map(|simple| match simple {
            SimpleSelector::Class(name) => Some((true, raw_of(name.name))),
            SimpleSelector::Attribute(attribute) if names_a_filtered_attribute(&attribute) => {
                Some((false, raw_of(attribute.qualified_name.name)))
            }
            _ => None,
        })
        .filter(|&(_, raw)| raw != 0)
        .collect()
}

/// The open-addressed table of `raws`, at most half full, whose size is a power of two.
fn raw_table(raws: Vec<(StyleAtomID, usize)>) -> Box<[(StyleAtomID, usize)]> {
    let mut table = vec![(StyleAtomID::NONE, 0); (raws.len() * 2).next_power_of_two().max(2)].into_boxed_slice();
    let mask = table.len() - 1;
    for (atom, raw) in raws {
        let mut slot = atom.0 as usize & mask;
        while !table[slot].0.is_none() {
            slot = (slot + 1) & mask;
        }
        table[slot] = (atom, raw);
    }
    table
}

/// Compile a selector list for the DOM query APIs, in a document whose HTML elements are in `html_namespace`, which
/// is zero for a document that is not an HTML document.
///
/// # Safety
///
/// `html_namespace` must be zero or the raw identity of a live AK::Utf16FlyString.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_selector_program_create(
    selectors: ak::Span<'_, &RustSelector>,
    html_namespace: usize,
) -> *mut DomSelectorProgram {
    // https://dom.spec.whatwg.org/#scope-match-a-selectors-string
    // NB: A selector query matches elements, never pseudo-elements, `::slotted()` and `::part()` among them.
    let selectors: Vec<crate::css::selector::SelectorRef> = selectors
        .as_slice()
        .iter()
        .map(|selector| selector.selector.clone())
        .filter(|selector| {
            let selector = selector.view();
            !selector.compounds().any(|compound| {
                compound
                    .simple_selectors
                    .iter()
                    .any(|simple| matches!(simple, SimpleSelector::PseudoElement(_)))
            })
            // NB: A selector with a compound no element satisfies matches nothing, and leaves the others free to share
            //     what they require.
            && !selector
                .compounds()
                .any(|compound| crate::css::style::selector_analysis::never_matches(&compound))
        })
        .collect();
    let QueryNames {
        mut raws,
        mut attribute_names,
        lone_match_repeats_questions,
        descendant_lists,
    } = collect_query_names(&selectors);
    // The list includes both the written and the ASCII-lowercase names, even in nested selectors.
    let reads_style_attribute = attribute_names.iter().any(|raw| {
        // SAFETY: The process atoms keep the names collected from the selectors alive.
        *raw != 0 && crate::dom::strings::units_equal_ascii(unsafe { ak::utf16_string_units(raw) }, "style")
    });
    attribute_names.sort_unstable();
    attribute_names.dedup();
    let subject = subject_requirements(&selectors);
    let names_in_the_tree = selectors
        .iter()
        .map(|selector| names_in_the_tree_of(selector.view()))
        .collect();
    // NB: Of several selectors, each could find its matches by another id, which the walk does better than lookups.
    let (id_lookup, covered_by_walk) = match selectors.as_slice() {
        [selector] => (
            FfiDomIdLookup::of(selector.view(), raw_of),
            subject.covers(selector.view()),
        ),
        _ => (FfiDomIdLookup::NONE, false),
    };
    // SAFETY: The caller passes zero or the raw identity of a live fly string.
    let html_namespace = (html_namespace != 0).then(|| unsafe {
        crate::css::style::AtomLease::acquire_raw(crate::css::style::process_atoms(), html_namespace)
    });
    // NB: A tag name written in another case than its own folds to compare with the names of the elements in the HTML
    //     namespace, which the subject asks the raw identity of then.
    if let Some(namespace) = &html_namespace {
        let atom = namespace.atom();
        if !raws.iter().any(|&(known, _)| known == atom) {
            raws.push((atom, raw_of(atom)));
        }
    }
    Box::into_raw(Box::new(DomSelectorProgram {
        raws: raw_table(raws),
        subject_local_name: subject.local_name,
        subject_classes: subject.classes.into_boxed_slice(),
        names_in_the_tree,
        required_attribute_names: subject.attribute_names.into_boxed_slice(),
        attribute_names: attribute_names.into_boxed_slice(),
        reads_style_attribute,
        lone_match_repeats_questions,
        descendant_lists: descendant_lists.into_boxed_slice(),
        id_lookup,
        covered_by_walk,
        sources: selectors.into_boxed_slice(),
        html_namespace,
    }))
}

/// The names the subject of each selector of a `:has()` argument list requires, whose walk over the anchor's subtree a
/// filter of that subtree can spare, where each requires a name.
fn names_required_under_anchor(list: crate::css::selector::SelectorListView<'_>) -> Option<Box<[SubjectNames]>> {
    list.iter()
        .map(|relative| {
            let names: Box<[(bool, usize)]> = relative
                .first_compound()
                .simple_selectors
                .iter()
                .filter_map(|simple| match simple {
                    SimpleSelector::TagName(name) if name.name_is_ascii_lowercase => Some((false, raw_of(name.name))),
                    SimpleSelector::Id(name) | SimpleSelector::Class(name) => Some((true, raw_of(name.name))),
                    _ => None,
                })
                .filter(|&(_, raw)| raw != 0)
                .collect();
            (!names.is_empty()).then_some(names)
        })
        .collect()
}

/// Visit every simple selector of `selector` and of the selectors nested in it, noting in `repeats` whether a walk
/// up or back, or a count of the siblings `of S` matches, tests what reaches beyond the elements it passes.
fn visit_query_selector(
    selector: crate::css::selector::Selector<'_>,
    visit: &mut impl FnMut(&SimpleSelector<'_>),
    repeats: &mut bool,
) {
    use crate::css::selector::{Combinator, PseudoClassType, PseudoElementSelector, PseudoElementValue};
    let mut compound = Some(selector);
    while let Some(current) = compound {
        if current.is_relative_anchor() {
            return;
        }
        let simple_selectors = current.first_compound().simple_selectors;
        for simple in simple_selectors.iter() {
            let simple = &simple;
            visit(simple);
            match simple {
                SimpleSelector::PseudoClass(pseudo_class) => {
                    let of_counts = matches!(
                        pseudo_class.pseudo_class,
                        PseudoClassType::NthChild | PseudoClassType::NthLastChild
                    );
                    for nested in pseudo_class.argument_selector_list {
                        if of_counts && !reads_only_local_facts(nested) {
                            *repeats = true;
                        }
                        visit_query_selector(nested, visit, repeats);
                    }
                }
                SimpleSelector::PseudoElement(PseudoElementSelector {
                    value: PseudoElementValue::CompoundSelector(argument),
                    ..
                }) => visit_query_selector(*argument, visit, repeats),
                _ => {}
            }
        }
        compound = match current.left() {
            Some((combinator, left)) => {
                if matches!(combinator, Combinator::Descendant | Combinator::SubsequentSibling)
                    && !reads_only_local_facts(left)
                {
                    *repeats = true;
                }
                Some(left)
            }
            None => None,
        };
    }
}

/// Whether the first compound of `selector` tests only facts of the element it is tested on.
fn reads_only_local_facts(selector: crate::css::selector::Selector<'_>) -> bool {
    use crate::css::selector::PseudoClassType;
    fn simple_is_local(simple: &SimpleSelector<'_>) -> bool {
        match simple {
            SimpleSelector::Universal(_)
            | SimpleSelector::TagName(_)
            | SimpleSelector::Id(_)
            | SimpleSelector::Class(_)
            | SimpleSelector::Attribute(_) => true,
            SimpleSelector::PseudoClass(pseudo_class) => match pseudo_class.pseudo_class {
                PseudoClassType::Is | PseudoClassType::Where | PseudoClassType::Not => {
                    pseudo_class.argument_selector_list.iter().all(|nested| {
                        nested.left().is_none()
                            && nested
                                .first_compound()
                                .simple_selectors
                                .iter()
                                .all(|simple| simple_is_local(&simple))
                    })
                }
                PseudoClassType::Dir | PseudoClassType::Lang | PseudoClassType::Heading | PseudoClassType::State => {
                    true
                }
                kind => crate::css::style::component_matching::names_a_state(kind),
            },
            _ => false,
        }
    }
    selector
        .first_compound()
        .simple_selectors
        .iter()
        .all(|simple| simple_is_local(&simple))
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_selector_program_destroy(program: OwnedBox<DomSelectorProgram>) {
    drop(program);
}

/// The id a query finds its matches by, if any.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_selector_program_id_lookup(program: &DomSelectorProgram) -> FfiDomIdLookup {
    program.id_lookup
}

/// The DOM, as the nodes' cores show it.
#[derive(Clone, Copy)]
struct DomTree<'q> {
    nodes: core::marker::PhantomData<DomNode<'q>>,
}

impl<'q> SelectorTree for DomTree<'q> {
    type Node = DomNode<'q>;

    /// The node's parent as selectors see it: its parent element, or the shadow root it is a child of. None for a shadow
    /// root, and for a child of a document or a fragment.
    #[inline]
    fn parent(self, node: DomNode<'q>) -> Option<DomNode<'q>> {
        if !node.is_element() {
            return None;
        }
        node.parent()
            .filter(|parent| parent.is_element() || parent.is_shadow_root())
    }

    #[inline]
    fn previous_sibling(self, node: DomNode<'q>) -> Option<DomNode<'q>> {
        core::iter::successors(node.previous_sibling(), |sibling| sibling.previous_sibling())
            .find(|sibling| sibling.is_element())
    }

    #[inline]
    fn next_sibling(self, node: DomNode<'q>) -> Option<DomNode<'q>> {
        core::iter::successors(node.next_sibling(), |sibling| sibling.next_sibling())
            .find(|sibling| sibling.is_element())
    }

    #[inline]
    fn first_child(self, parent: DomNode<'q>) -> Option<DomNode<'q>> {
        parent.children().find(|child| child.is_element())
    }

    #[inline]
    fn shadow_root_of(self, host: DomNode<'q>) -> Option<DomNode<'q>> {
        host.as_element().and_then(Element::shadow_root)
    }

    #[inline]
    fn host_of(self, shadow_root: DomNode<'q>) -> Option<DomNode<'q>> {
        shadow_root.host()
    }
}

/// The live DOM as a subject of one query.
struct DomSubject<'q> {
    dom: &'q FfiDomSelectorCallbacks,
    main_thread: &'q MainThread<'static>,
    query: &'q DomSelectorProgram,
    ids_and_classes_ignore_case: bool,
    /// Whether the query remembers answers, which a query matching one element does only if it can ask a question
    /// twice.
    remembers_answers: bool,
    /// The answers remembered, from the first one on.
    answers: Option<RememberedAnswers<'q>>,
    /// The raw identities of the process atoms outside the program asked about so far, which the query looks up once
    /// each.
    raws: std::cell::RefCell<SmallVec<[(StyleAtomID, usize); 8]>>,
    /// The filter of the names in the subtree of each `:has()` anchor checked, made when the anchor is checked a second
    /// time, with another list.
    subtree_name_filters: HashMap<DomNode<'q>, Option<SubtreeNameFilter>>,
    /// The attributes whose local names the selectors compare of the element whose attributes a test read last,
    /// `attributes_of`: an element's attributes are filtered the first time a test reads them, so the tests of an
    /// element look only at those.
    attributes_of: Option<Element<'q>>,
    attributes: SmallVec<[&'q Attribute; 4]>,
}

/// A query that can read the style attribute reached `element`, whose style attribute waits to be written, which
/// the query cannot do while it borrows nodes. It holds the element's cell, which outlives the query's borrows, rather
/// than a node.
#[derive(Clone, Copy)]
struct StyleAttributeIsDirty {
    element: NonNull<NodeCell>,
}

/// Writes the style attribute of the element at which a query stopped, see the module. Takes the main thread
/// exclusively, so no node a query borrowed, and nothing it read from one, such as an attribute, is live across the
/// call.
fn synchronize_style_attribute(
    _main_thread: &mut MainThread<'_>,
    query: &FfiDomSelectorQuery,
    stopped: StyleAttributeIsDirty,
) {
    // SAFETY: The query names live callbacks, and the element is live: a query's nodes stay alive while it is made,
    //         and writing an attribute removes no node.
    unsafe { ((*query.callbacks).synchronize_style_attribute)(stopped.element.as_ref()) }
}

/// What a query has answered so far.
#[derive(Default)]
struct RememberedAnswers<'q> {
    /// The answers of `:has()` argument lists, by list and anchor, and the misses a miss of an ancestor answers.
    relative_lists: HashMap<(crate::css::style::selector_evaluation::SelectorListKey, DomNode<'q>), bool>,
    /// Whether an element or an ancestor of it matches a selector from one of its compounds leftwards, as a walk up
    /// across a descendant combinator found, for every element it passed.
    ancestors: HashMap<(crate::css::style::selector_evaluation::SelectorKey, DomNode<'q>), bool>,
    /// The index of an element among its inclusive siblings an `of S` list matches, by list, by whether it counts
    /// from the end, and by element.
    of_indices: HashMap<
        (
            crate::css::style::selector_evaluation::SelectorListKey,
            bool,
            DomNode<'q>,
        ),
        i64,
    >,
}

impl<'q> DomSubject<'q> {
    /// Where the query keeps answers, which it makes when it records its first.
    #[inline]
    fn remembered_answers(&mut self) -> Option<&mut RememberedAnswers<'q>> {
        match self.remembers_answers {
            true => Some(self.answers.get_or_insert_with(RememberedAnswers::default)),
            false => None,
        }
    }

    /// The raw identity of the name the process atom `atom` names, or zero for `NONE`.
    #[inline]
    fn raw(&self, atom: StyleAtomID) -> usize {
        if atom.is_none() {
            return 0;
        }
        let table = &self.query.raws;
        let mask = table.len() - 1;
        let mut slot = atom.0 as usize & mask;
        loop {
            let (known, raw) = table[slot];
            if known == atom {
                return raw;
            }
            if known.is_none() {
                break;
            }
            slot = (slot + 1) & mask;
        }
        if let Some(&(_, raw)) = self.raws.borrow().iter().find(|(known, _)| *known == atom) {
            return raw;
        }
        // NB: A query names attributes in any namespace by their local names, qualified by no namespace.
        let raw = crate::css::style::process_atoms().local_raw_of(atom).unwrap_or(0);
        self.raws.borrow_mut().push((atom, raw));
        raw
    }

    /// The filter of the local names, ids and classes of the elements under `anchor`.
    #[inline(never)]
    fn subtree_name_filter(tree: DomTree<'q>, anchor: DomNode<'q>) -> SubtreeNameFilter {
        let mut filter = [0u64; SUBTREE_NAME_FILTER_WORDS];
        let mut add = |raw: usize| {
            if raw != 0 {
                for bit in subtree_name_filter_bits(raw) {
                    filter[bit / 64] |= 1 << (bit % 64);
                }
            }
        };
        let mut node = tree.next_in_subtree(anchor, anchor);
        while let Some(current) = node {
            let element = current.as_element().expect("the walk visits elements");
            add(element.local_name().raw_identity());
            add(element.id().map_or(0, FlyStringField::raw_identity));
            for class in element.classes() {
                add(class.raw_identity());
            }
            node = tree.next_in_subtree(current, anchor);
        }
        std::rc::Rc::new(filter)
    }
}

/// An element, with the subject whose names its atoms are.
struct DomFeatures<'s, 'q> {
    subject: &'s DomSubject<'q>,
    element: Element<'q>,
}

/// Whether an interned string is the one with the raw identity `raw`, compared ASCII case-insensitively.
fn equals_raw_ignoring_ascii_case(string: &FlyStringField, raw: usize) -> bool {
    // SAFETY: A raw identity the query compares names a string that the process atoms keep alive.
    let other = unsafe { ak::utf16_string_units(&raw) };
    crate::dom::strings::equals_ignoring_ascii_case(string.units(), other)
}

impl<'q> ElementFeatures for DomFeatures<'_, 'q> {
    type Attribute = &'q Attribute;

    #[inline]
    fn local_name_is(&self, name: StyleAtomID) -> bool {
        self.element.local_name().raw_identity() == self.subject.raw(name)
    }

    #[inline]
    fn namespace_is(&self, namespace: StyleAtomID) -> bool {
        // NB: The atom of the null namespace is NONE, whose raw identity is zero, as is that of an empty namespace.
        let namespace_uri = self
            .element
            .namespace()
            .filter(|namespace| !namespace.is_empty())
            .map_or(0, FlyStringField::raw_identity);
        namespace_uri == self.subject.raw(namespace)
    }

    #[inline]
    fn has_id(&self, id: StyleAtomID) -> bool {
        let id = self.subject.raw(id);
        let Some(element_id) = self.element.id() else {
            return false;
        };
        if id == 0 {
            return false;
        }
        match self.subject.ids_and_classes_ignore_case {
            true => equals_raw_ignoring_ascii_case(element_id, id),
            false => element_id.raw_identity() == id,
        }
    }

    #[inline]
    fn has_class(&self, class: StyleAtomID) -> bool {
        let class = self.subject.raw(class);
        let classes = self.element.classes();
        if classes.is_empty() || class == 0 {
            return false;
        }
        match self.subject.ids_and_classes_ignore_case {
            true => classes
                .iter()
                .any(|element_class| equals_raw_ignoring_ascii_case(element_class, class)),
            false => classes
                .iter()
                .any(|element_class| element_class.raw_identity() == class),
        }
    }

    #[inline]
    fn attributes_named(&self, name: StyleAtomID, any_namespace: bool) -> impl Iterator<Item = &'q Attribute> + '_ {
        let name = self.subject.raw(name);
        // NB: An attribute in an empty namespace is in no namespace to a selector.
        debug_assert!(self.subject.attributes_of == Some(self.element));
        self.subject.attributes.iter().copied().filter(move |attribute| {
            attribute.name().local_name().raw_identity() == name
                && (any_namespace || attribute.name().namespace().is_none_or(FlyStringField::is_empty))
        })
    }
}

impl<'q> SelectorSubject for DomSubject<'q> {
    type Node = DomNode<'q>;
    type Tree = DomTree<'q>;
    /// An element's facts are read from its core in place.
    type Row = Element<'q>;
    type Attribute = &'q Attribute;
    type Features<'s>
        = DomFeatures<'s, 'q>
    where
        Self: 's;
    /// Queries that can read the style attribute stop to synchronize it as needed.
    type Incomplete = StyleAttributeIsDirty;

    #[inline]
    fn tree(&self) -> DomTree<'q> {
        DomTree {
            nodes: core::marker::PhantomData,
        }
    }

    #[inline]
    fn row(&mut self, node: DomNode<'q>) -> Result<Element<'q>, StyleAttributeIsDirty> {
        // NB: The evaluator asks no shadow root for a fact.
        Ok(node.as_element().expect("a selector reads the facts of an element"))
    }

    #[inline]
    fn read_attributes(&mut self, element: Element<'q>) -> Result<(), StyleAttributeIsDirty> {
        if self.query.reads_style_attribute && element.core().style_attribute_is_dirty() {
            return Err(StyleAttributeIsDirty {
                element: NonNull::from(element.node().cell()),
            });
        }
        if self.attributes_of == Some(element) {
            return Ok(());
        }
        let names = &self.query.attribute_names;
        self.attributes.clear();
        self.attributes.extend(element.attributes().iter().filter(|attribute| {
            names
                .binary_search(&attribute.name().local_name().raw_identity())
                .is_ok()
        }));
        self.attributes_of = Some(element);
        Ok(())
    }

    #[inline]
    fn features(&self, element: Element<'q>) -> DomFeatures<'_, 'q> {
        DomFeatures { subject: self, element }
    }

    #[inline]
    fn same_type(&self, element: Element<'q>, other: Element<'q>) -> bool {
        element.local_name().raw_identity() == other.local_name().raw_identity()
            && element.namespace().map(FlyStringField::raw_identity)
                == other.namespace().map(FlyStringField::raw_identity)
    }

    #[inline]
    fn attribute_value_atom(&self, _attribute: &'q Attribute) -> StyleAtomID {
        StyleAtomID::NONE
    }

    #[inline]
    fn attribute_value_text(&self, attribute: &'q Attribute) -> Option<TokenizerInput<'_>> {
        Some(match attribute.value().units() {
            ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => TokenizerInput::Latin1(units),
            ak::Utf16StringUnits::Utf16(units) => TokenizerInput::Utf16(units),
        })
    }

    #[inline]
    fn has_state(&self, element: Element<'q>, fact: StateFact) -> bool {
        super::element_states::element_matches_state(self.main_thread, NodeRef::from(element.node()), fact)
    }

    #[inline]
    fn language_tag(&self, element: Element<'q>) -> TokenizerInput<'_> {
        match language::language(self.main_thread, NodeRef::from(element.node())).map(StringField::units) {
            Some(ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units)) => {
                TokenizerInput::Latin1(units)
            }
            Some(ak::Utf16StringUnits::Utf16(units)) => TokenizerInput::Utf16(units),
            None => TokenizerInput::default(),
        }
    }

    #[inline]
    fn directionality_is(&self, element: Element<'q>, direction: StyleAtomID) -> bool {
        let actual = unsafe { (self.dom.directionality)(element.node().cell()) };
        actual == self.raw(direction)
    }

    #[inline]
    fn has_custom_state(&self, element: Element<'q>, state: StyleAtomID) -> bool {
        let state = self.raw(state);
        state != 0 && custom_states::has_custom_state(NodeRef::from(element.node()), state)
    }

    #[inline]
    fn heading_level(&self, element: Element<'q>) -> u8 {
        u8::try_from(unsafe { (self.dom.heading_level)(element.node().cell()) }).unwrap_or(0)
    }

    #[inline]
    fn is_empty(&mut self, node: DomNode<'q>) -> Result<bool, StyleAttributeIsDirty> {
        Ok(is_empty(node))
    }

    #[inline]
    fn is_root(&self, node: DomNode<'q>) -> bool {
        node.parent()
            .is_some_and(|parent| parent.node_type() == NodeType::DOCUMENT_NODE)
    }

    #[inline]
    fn sibling_index(
        &mut self,
        position: NthPosition,
        node: DomNode<'q>,
    ) -> Result<Option<i64>, StyleAttributeIsDirty> {
        // A fixed position near the end it counts from, such as `:last-child` or `:nth-child(3)`, is found by a scan of
        // at most that many siblings. An index could cost a walk over the whole child list after it changes. A scan to a
        // far position costs as much as that walk, though, and one per candidate makes asking for every position of a
        // list quadratic, while the element keeps its index once it is counted.
        const NEAR_POSITION_SCAN_LIMIT: i32 = 8;
        if position.step == 0 && position.offset <= NEAR_POSITION_SCAN_LIMIT {
            return Ok(None);
        }
        let Some(element) = node.as_element() else {
            return Ok(None);
        };
        let among = match position.of_type {
            false => ChildIndexAmong::Siblings,
            true => ChildIndexAmong::SiblingsOfType,
        };
        let index = match position.from_end {
            false => child_index(element, among),
            true => child_index_from_end(element, among),
        };
        Ok(Some(i64::from(index)))
    }

    const REMEMBERS_ANCESTOR_ANSWERS: bool = true;

    const REMEMBERS_SIBLING_ANSWERS: bool = true;

    // NB: A query's walks share their bindings, and a compound left of `~` is behind no other
    //     combinator, so its answers share the ancestors' table.
    type WalkAnswers = crate::css::style::selector_evaluation::SelectorKey;

    #[inline]
    fn walk_answers(
        &mut self,
        selector: crate::css::style::selector_evaluation::SelectorKey,
        _bindings: &crate::css::style::selector_evaluation::SelectorBindings<DomNode<'q>>,
    ) -> Option<Self::WalkAnswers> {
        Some(selector)
    }

    #[inline]
    fn walk_answer(&self, selector: Self::WalkAnswers, node: DomNode<'q>) -> Option<bool> {
        self.answers.as_ref()?.ancestors.get(&(selector, node)).copied()
    }

    #[inline]
    fn record_walk_answers(&mut self, selector: Self::WalkAnswers, nodes: &[DomNode<'q>], answer: bool) {
        if let Some(answers) = self.remembered_answers() {
            // NB: A query that walks up once walks up for most of the elements it matches, across about as many
            //     ancestors each time, which the table makes room for at once.
            if answers.ancestors.is_empty() {
                answers.ancestors.reserve(256);
            }
            for &node in nodes {
                answers.ancestors.insert((selector, node), answer);
            }
        }
    }

    #[inline]
    fn remembers_of_indices(&self, _bindings: &SelectorBindings<Self::Node>) -> bool {
        self.remembers_answers
    }

    #[inline]
    fn of_index_of(
        &self,
        list: crate::css::style::selector_evaluation::SelectorListKey,
        from_end: bool,
        node: DomNode<'q>,
    ) -> Option<i64> {
        self.answers.as_ref()?.of_indices.get(&(list, from_end, node)).copied()
    }

    #[inline]
    fn record_of_index(
        &mut self,
        list: crate::css::style::selector_evaluation::SelectorListKey,
        from_end: bool,
        node: DomNode<'q>,
        index: i64,
    ) {
        if let Some(answers) = self.remembered_answers() {
            answers.of_indices.insert((list, from_end, node), index);
        }
    }

    #[inline]
    fn relative_answer_of(
        &mut self,
        list: crate::css::style::selector_evaluation::SelectorListKey,
        anchor: DomNode<'q>,
        bindings: &SelectorBindings<DomNode<'q>>,
    ) -> Option<bool> {
        let tree = self.tree();
        let query = self.query;
        let answers = self.answers.as_mut()?;
        if let Some(&answer) = answers.relative_lists.get(&(list, anchor)) {
            return Some(answer);
        }
        // A list starting with a descendant combinator that misses under an ancestor of the anchor misses under the
        // anchor too. An ancestor it matches under says nothing of the anchor, and the ones above that cannot be misses.
        let descendant_list = query.descendant_lists.iter().find(|&&(known, _)| known == list);
        if descendant_list.is_some() {
            let mut passed = SmallVec::<[DomNode<'q>; 16]>::new();
            passed.push(anchor);
            let mut ancestor = tree.parent(anchor);
            while let Some(current) = ancestor {
                match answers.relative_lists.get(&(list, current)) {
                    Some(false) => {
                        // NB: Each element passed misses as well, which spares later walks up from passing it again.
                        for node in passed {
                            answers.relative_lists.insert((list, node), false);
                        }
                        return Some(false);
                    }
                    Some(true) => break,
                    None => passed.push(current),
                }
                ancestor = tree.parent(current);
            }
        }
        // A list whose every selector requires a name under the anchor matches under no anchor whose subtree lacks
        // one of each. The names are gathered once the anchor is checked again, as many anchors are checked once.
        // NB: A `:host:has()` looks under the host's shadow root, not under the host.
        if let Some((_, Some(required))) = descendant_list
            && bindings.scope_shadow_root.and_then(|root| tree.host_of(root)) != Some(anchor)
        {
            let filters = &mut self.subtree_name_filters;
            // NB: Many anchors are checked only once, and a miss of an ancestor answered those that a filter could.
            let Some(own) = filters.get(&anchor).cloned() else {
                filters.insert(anchor, None);
                return None;
            };
            // NB: The filter of an ancestor holds every name under the anchor, so anchors nested in one share its filter
            //     and only the outermost walks its subtree.
            let filter = own.unwrap_or_else(|| {
                let mut ancestor = tree.parent(anchor);
                while let Some(current) = ancestor {
                    if let Some(Some(filter)) = filters.get(&current) {
                        return filter.clone();
                    }
                    ancestor = tree.parent(current);
                }
                Self::subtree_name_filter(tree, anchor)
            });
            let lacks = |raw: usize| {
                subtree_name_filter_bits(raw)
                    .iter()
                    .any(|&bit| filter[bit / 64] & (1 << (bit % 64)) == 0)
            };
            let ignore_case = self.ids_and_classes_ignore_case;
            let rejected = required
                .iter()
                .all(|names| names.iter().any(|&(folds, raw)| !(folds && ignore_case) && lacks(raw)));
            filters.insert(anchor, Some(filter));
            if rejected {
                answers.relative_lists.insert((list, anchor), false);
                return Some(false);
            }
        }
        None
    }

    #[inline]
    fn record_relative_answer_of(
        &mut self,
        list: crate::css::style::selector_evaluation::SelectorListKey,
        anchor: DomNode<'q>,
        _bindings: &SelectorBindings<DomNode<'q>>,
        answer: bool,
    ) {
        if let Some(answers) = self.remembered_answers() {
            answers.relative_lists.insert((list, anchor), answer);
        }
    }
}

/// One query as it runs: its program, evaluated against the DOM.
struct DomQuery<'q> {
    query: &'q DomSelectorProgram,
    evaluator: SelectorEvaluator<DomSubject<'q>>,
    /// What the query's selectors match in, the same for every element.
    context: crate::css::style::component_matching::MatchContext<'q>,
}

impl<'q> DomQuery<'q> {
    /// A query that matches one element alone remembers answers only if it can ask one twice.
    ///
    /// # Safety
    /// `query` must describe a live program and callbacks, and name live nodes, and the DOM must not change for `'q`.
    unsafe fn new(
        query: &'q FfiDomSelectorQuery,
        main_thread: &'q MainThread<'static>,
        matches_one_element: bool,
    ) -> Self {
        let program = unsafe { &*query.program };
        // SAFETY: Guaranteed by the caller.
        let shadow_root = unsafe { optional_node(query.shadow_root.0, main_thread) };
        // NB: A query declares no namespaces.
        let context = crate::css::style::component_matching::MatchContext {
            html_namespace: program
                .html_namespace
                .as_ref()
                .map_or(StyleAtomID::NONE, crate::css::style::AtomLease::atom),
            fold_ids_and_classes: false,
            namespaces: crate::css::selector_arena::SheetNamespaces::default(),
            escapes_its_namespace: false,
            logical_subject: false,
        };
        Self {
            query: program,
            context,
            evaluator: SelectorEvaluator {
                subject: DomSubject {
                    dom: unsafe { &*query.callbacks },
                    main_thread,
                    query: program,
                    ids_and_classes_ignore_case: query.ids_and_classes_ignore_case,
                    remembers_answers: !matches_one_element || program.lone_match_repeats_questions,
                    answers: None,
                    raws: Default::default(),
                    subtree_name_filters: Default::default(),
                    attributes_of: None,
                    attributes: SmallVec::new(),
                },
                bindings: SelectorBindings {
                    scope_shadow_root: shadow_root,
                    // SAFETY: Guaranteed by the caller.
                    scope_root_instance: unsafe { optional_node(query.scope.0, main_thread) },
                    ..SelectorBindings::default()
                },
            },
        }
    }

    fn matches(&mut self, element: DomNode<'q>) -> Result<bool, StyleAttributeIsDirty> {
        let context = self.context;
        for selector in &self.query.sources {
            if self.evaluator.matches_selector(selector.view(), element, context)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Whether an element matches any selector of a query.
///
/// # Safety
/// `query` must describe a live program and callbacks and name live nodes, `element` must be a live element, and nothing
/// but the call may change the DOM during it, which must be made on the main thread. The call writes style attributes
/// that wait to be written, see synchronize_style_attribute().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_selector_query_matches(query: &FfiDomSelectorQuery, element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    loop {
        // SAFETY: Guaranteed by the caller.
        match unsafe { query_matches(query, element, &main_thread) } {
            Ok(matches) => return matches,
            Err(stopped) => synchronize_style_attribute(&mut main_thread, query, stopped),
        }
    }
}

/// One run of rust_dom_selector_query_matches(), which borrows the nodes it reads until it returns.
///
/// # Safety
/// As for `rust_dom_selector_query_matches`, but the DOM must not change during the call at all.
unsafe fn query_matches(
    query: &FfiDomSelectorQuery,
    element: &NodeCell,
    main_thread: &MainThread<'static>,
) -> Result<bool, StyleAttributeIsDirty> {
    // SAFETY: Guaranteed by the caller.
    let mut query_run = unsafe { DomQuery::new(query, main_thread, true) };
    // SAFETY: Guaranteed by the caller.
    query_run.matches(unsafe { Node::from_cell(element, main_thread) })
}

/// The nearest inclusive ancestor of an element that matches any selector of a query, or null.
///
/// # Safety
/// As for `rust_dom_selector_query_matches`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_selector_query_closest(
    query: &FfiDomSelectorQuery,
    element: &NodeCell,
) -> *const NodeCell {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let mut from = NonNull::from(element);
    loop {
        // SAFETY: Guaranteed by the caller, and the walk goes on from an inclusive ancestor of the element.
        match unsafe { query_closest(query, from, &main_thread) } {
            Ok(found) => return found,
            Err((stopped, candidate)) => {
                synchronize_style_attribute(&mut main_thread, query, stopped);
                from = candidate;
            }
        }
    }
}

/// One run of rust_dom_selector_query_closest(), which walks up from `from`, and borrows the nodes it reads until it
/// returns. Where it stops, it answers the candidate it was matching, from which the walk goes on.
///
/// # Safety
/// As for `rust_dom_selector_query_matches`, with `from` for `element`, but the DOM must not change during the call at
/// all.
unsafe fn query_closest(
    query: &FfiDomSelectorQuery,
    from: NonNull<NodeCell>,
    main_thread: &MainThread<'static>,
) -> Result<*const NodeCell, (StyleAttributeIsDirty, NonNull<NodeCell>)> {
    // SAFETY: Guaranteed by the caller.
    let mut query_run = unsafe { DomQuery::new(query, main_thread, false) };
    let tree = query_run.evaluator.subject.tree();
    let shadow_root = query_run.evaluator.bindings.scope_shadow_root;
    // SAFETY: Guaranteed by the caller.
    let mut candidate = Some(unsafe { Node::from_cell(from.as_ref(), main_thread) });
    // The walk up ends at the root of the element's tree, which is not an element when it is a shadow root.
    while let Some(current) = candidate
        && Some(current) != shadow_root
    {
        match query_run.matches(current) {
            Ok(true) => return Ok(current.cell()),
            Ok(false) => {}
            Err(stopped) => return Err((stopped, NonNull::from(current.cell()))),
        }
        candidate = tree.parent(current);
    }
    Ok(std::ptr::null())
}

/// Calls `found` with each element under `root` that matches any selector of a query, in tree order, until it returns
/// true.
///
/// # Safety
/// As for `rust_dom_selector_query_matches`, and `root` must be a live node.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_selector_query_subtree(
    query: &FfiDomSelectorQuery,
    root: &NodeCell,
    context: *mut c_void,
    found: unsafe extern "C" fn(context: *mut c_void, element: &NodeCell) -> bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let mut from = None;
    loop {
        // SAFETY: Guaranteed by the caller, and the walk goes on from an element under the root.
        match unsafe { query_subtree(query, root, from, context, found, &main_thread) } {
            Ok(()) => return,
            Err((stopped, candidate)) => {
                synchronize_style_attribute(&mut main_thread, query, stopped);
                from = Some(candidate);
            }
        }
    }
}

/// One run of rust_dom_selector_query_subtree(), which walks from `from`, an element under `root`, or from the start,
/// and borrows the nodes it reads until it returns. Where it stops, it answers the candidate it was matching, which
/// `found` has not been called with, and from which the walk goes on.
///
/// # Safety
/// As for `rust_dom_selector_query_subtree`, and `from` must be a live element under `root`, but the DOM must not change
/// during the call at all.
unsafe fn query_subtree(
    query: &FfiDomSelectorQuery,
    root: &NodeCell,
    from: Option<NonNull<NodeCell>>,
    context: *mut c_void,
    found: unsafe extern "C" fn(context: *mut c_void, element: &NodeCell) -> bool,
    main_thread: &MainThread<'static>,
) -> Result<(), (StyleAttributeIsDirty, NonNull<NodeCell>)> {
    // SAFETY: Guaranteed by the caller.
    let mut query_run = unsafe { DomQuery::new(query, main_thread, false) };
    // A query whose every selector matches nothing needs no walk.
    if query_run.query.sources.is_empty() {
        return Ok(());
    }
    let dom = query_run.evaluator.subject.dom;
    // SAFETY: Guaranteed by the caller.
    let root = unsafe { Node::from_cell(root, main_thread) };
    // A tree lacking a name of every selector holds no match. A class compared ignoring case can be written in another
    // case than the element's.
    let ignore_case = query_run.evaluator.subject.ids_and_classes_ignore_case;
    let tree_names = tree_name_filter(root);
    if query_run.query.names_in_the_tree.iter().all(|names| {
        names.iter().any(|&(is_class, name)| {
            !(is_class && ignore_case) && tree_names & unsafe { (dom.name_filter_bit)(name) } == 0
        })
    }) {
        return Ok(());
    }
    // Only an element with the local name and the class every match has can match, and a subtree whose name filter
    // lacks an attribute name or a class each match carries holds no match.
    let local_name = query_run.query.subject_local_name;
    // NB: A class compared ignoring case can be written in another case than the element's.
    let class_name = match query_run.evaluator.subject.ids_and_classes_ignore_case {
        true => 0,
        false => query_run.query.subject_classes.first().copied().unwrap_or(0),
    };
    let walk_proves_match =
        query_run.query.covered_by_walk && (!ignore_case || query_run.query.subject_classes.is_empty());
    let names = query_run.query.required_name_bits(dom, ignore_case);
    let next = |node| next_element_in_subtree(node, root, local_name, class_name, names);
    let mut candidate = match from {
        // SAFETY: Guaranteed by the caller.
        Some(from) => unsafe { Node::from_cell(from.as_ref(), main_thread) }.as_element(),
        None => next(root),
    };
    while let Some(element) = candidate {
        let matches = if walk_proves_match {
            Ok(true)
        } else {
            query_run.matches(element.node())
        };
        match matches {
            Ok(true) => {
                if unsafe { found(context, element.node().cell()) } {
                    return Ok(());
                }
            }
            Ok(false) => {}
            Err(stopped) => return Err((stopped, NonNull::from(element.node().cell()))),
        }
        candidate = next(element.node());
    }
    Ok(())
}

/// Whether `:empty` matches the element `node`: it has no element child, and no text child holding anything.
/// https://drafts.csswg.org/selectors-4/#empty-pseudo
fn is_empty(node: Node<'_>) -> bool {
    node.children().all(|child| match child.node_type() {
        NodeType::ELEMENT_NODE => false,
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE => child.data().is_empty(),
        _ => true,
    })
}

/// The filter of the attribute names and classes in the whole tree `node` is in, with every bit set where no one
/// element holds that tree. The filter of a document's one element child holds every name of the document's tree.
fn tree_name_filter(node: Node<'_>) -> u64 {
    let root = node.root();
    match root.node_type() {
        NodeType::DOCUMENT_NODE => root
            .children()
            .find_map(Node::as_element)
            .map_or(0, Element::subtree_name_filter),
        NodeType::ELEMENT_NODE => root.as_element().map_or(0, Element::subtree_name_filter),
        _ => u64::MAX,
    }
}

/// The first element after `node` in tree order that is a descendant of `root` and, unless `local_name` is zero, has
/// that local name, and unless `class_name` is zero, has that class, skipping the subtrees whose name filter lacks one
/// of the bits of `names`. `node` is `root` itself to start.
fn next_element_in_subtree<'q>(
    node: Node<'q>,
    root: Node<'q>,
    local_name: usize,
    class_name: usize,
    names: u64,
) -> Option<Element<'q>> {
    let mut next = node.next_in_subtree(root);
    while let Some(current) = next {
        if let Some(element) = current.as_element() {
            // No element of this subtree has every name, so skip past it.
            if names != 0 && element.subtree_name_filter() & names != names {
                next = current.next_after_subtree(root);
                continue;
            }
            if (local_name == 0 || element.local_name().raw_identity() == local_name)
                && (class_name == 0 || element.classes().iter().any(|class| class.raw_identity() == class_name))
            {
                return Some(element);
            }
            next = current.next_in_subtree(root);
        } else {
            // Of a root's descendants only elements can themselves have children.
            next = current.next_after_subtree(root);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::element_core::ElementCore;
    use crate::dom::qualified_name::QualifiedNameField;
    use crate::dom::test_tree;

    fn element<'a>(main_thread: &'a MainThread<'_>, local_name: &str, classes: &[&str], filter: u64) -> Element<'a> {
        test_tree::element(
            main_thread,
            ElementCore::for_test(QualifiedNameField::for_test(local_name, None))
                .with_classes_for_test(classes)
                .with_subtree_name_filter_for_test(filter),
        )
    }

    fn raw(string: &str) -> usize {
        FlyStringField::for_test(string).raw_identity()
    }

    #[test]
    fn the_walk_finds_elements_with_the_name_and_class_and_skips_subtrees_lacking_names() {
        let main_thread = MainThread::for_test();
        // root
        //   div.a (filter 0b11)
        //     span.a (filter 0b11)
        //   div.a (filter 0b01)
        //     span.a (filter 0b11)
        //   text
        //   p.b (filter 0b11)
        let root = test_tree::node(&main_thread, NodeType::DOCUMENT_FRAGMENT_NODE);
        let first_div = element(&main_thread, "div", &["a"], 0b11);
        let first_span = element(&main_thread, "span", &["a"], 0b11);
        let second_div = element(&main_thread, "div", &["a"], 0b01);
        let second_span = element(&main_thread, "span", &["a"], 0b11);
        let text = test_tree::node(&main_thread, NodeType::TEXT_NODE);
        let p = element(&main_thread, "p", &["b"], 0b11);
        test_tree::append_child(first_div.node(), first_span.node());
        test_tree::append_child(second_div.node(), second_span.node());
        for child in [first_div.node(), second_div.node(), text, p.node()] {
            test_tree::append_child(root, child);
        }

        let walk = |local_name, class_name, names| {
            core::iter::successors(
                next_element_in_subtree(root, root, local_name, class_name, names),
                |element| next_element_in_subtree(element.node(), root, local_name, class_name, names),
            )
            .collect::<Vec<_>>()
        };
        assert_eq!(walk(0, 0, 0), [first_div, first_span, second_div, second_span, p]);
        assert_eq!(walk(raw("span"), 0, 0), [first_span, second_span]);
        assert_eq!(walk(0, raw("b"), 0), [p]);
        assert_eq!(walk(0, 0, 0b10), [first_div, first_span, p]);
        assert_eq!(walk(raw("span"), raw("a"), 0b10), [first_span]);
        // NB: The walk stays under the node it starts from.
        assert_eq!(
            next_element_in_subtree(first_div.node(), first_div.node(), 0, 0, 0),
            Some(first_span)
        );
        assert_eq!(
            next_element_in_subtree(first_span.node(), first_div.node(), 0, 0, 0),
            None
        );
    }

    #[test]
    fn only_elements_and_text_with_data_keep_an_element_from_being_empty() {
        let main_thread = MainThread::for_test();
        let parent = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        assert!(is_empty(parent));
        test_tree::append_child(parent, test_tree::node(&main_thread, NodeType::TEXT_NODE));
        test_tree::append_child(
            parent,
            test_tree::character_data(&main_thread, NodeType::COMMENT_NODE, "comment"),
        );
        test_tree::append_child(
            parent,
            test_tree::character_data(&main_thread, NodeType::PROCESSING_INSTRUCTION_NODE, "data"),
        );
        assert!(is_empty(parent));

        let with_text = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(
            with_text,
            test_tree::character_data(&main_thread, NodeType::TEXT_NODE, " "),
        );
        assert!(!is_empty(with_text));
        let with_cdata = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(
            with_cdata,
            test_tree::character_data(&main_thread, NodeType::CDATA_SECTION_NODE, "x"),
        );
        assert!(!is_empty(with_cdata));
        let with_element = test_tree::node(&main_thread, NodeType::ELEMENT_NODE);
        test_tree::append_child(with_element, test_tree::node(&main_thread, NodeType::ELEMENT_NODE));
        assert!(!is_empty(with_element));
    }

    #[test]
    fn the_filter_of_a_tree_is_that_of_its_root_element() {
        let main_thread = MainThread::for_test();
        let document = test_tree::node(&main_thread, NodeType::DOCUMENT_NODE);
        assert_eq!(tree_name_filter(document), 0);
        let doctype = test_tree::node(&main_thread, NodeType::DOCUMENT_TYPE_NODE);
        let html = element(&main_thread, "html", &[], 0b101);
        let body = element(&main_thread, "body", &[], 0b100);
        test_tree::append_child(document, doctype);
        test_tree::append_child(document, html.node());
        test_tree::append_child(html.node(), body.node());
        assert_eq!(tree_name_filter(body.node()), 0b101);
        assert_eq!(tree_name_filter(document), 0b101);

        let detached = element(&main_thread, "div", &[], 0b10);
        assert_eq!(tree_name_filter(detached.node()), 0b10);
        let fragment = test_tree::node(&main_thread, NodeType::DOCUMENT_FRAGMENT_NODE);
        assert_eq!(tree_name_filter(fragment), u64::MAX);
    }
}
