/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Translates a document's text: It splits the text into units the translator takes one at a time, puts each unit's
//! translation back where the text came from, and translates the text the page adds or changes while it's translated.
//!
//! A paragraph's inline elements, e.g. links and emphasis, are kept: Each run of a paragraph's text carries a token
//! that the translation carries over to the words that translate it, so each translated word goes back into the
//! element its source text came from, even when the translation puts the words in another order.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ak::Utf16StringUnits;
use ak::character_types::is_ascii_space;
use libgc_api::Trace;

use crate::css::css_enums::keyword;
use crate::css::css_pixels::{CssPixelRect, CssPixels, FfiCssPixelRect};
use crate::css::property_metadata::property_id;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::character_data::replace_data;
use crate::dom::clone::{Cloning, clone_a_node};
use crate::dom::cssom_view::{bounding_client_rect_of, document_element};
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::element::{as_element, is_custom};
use crate::dom::element_core::{
    INPUT_TYPE_STATE_BUTTON, INPUT_TYPE_STATE_RESET_BUTTON, INPUT_TYPE_STATE_SUBMIT_BUTTON,
};
use crate::dom::hooks::HookException;
use crate::dom::insert::insert;
use crate::dom::mutation_observers::{MutationRecordFacts, MutationRecordType};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{NodeMember, NodePointer};
use crate::dom::node_directory::{node_from_unique_id, unique_id, unique_id_if_named};
use crate::dom::node_interface::{string_replace_all, text_content};
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::remove::remove;
use crate::dom::rooted_nodes::{RootedNodes, with_rooted_node_list, with_rooted_nodes};
use crate::dom::strings::{BorrowedString, equals_ignoring_ascii_case, units_equal_ascii};
use crate::editing::algorithms::{has_class, local_name, resolved_display, resolved_keyword};
use crate::editing::document_editing::WeakNode;
use crate::html::body::body_element;
use crate::html::html_element::{TranslationMode, translation_mode};
use crate::html::input_state::type_state;
use crate::html::option;
use crate::html::presentational_hints::{attribute, has_attribute};
use crate::html::title::title_element;
use crate::layout::code_point_category_facts;
use crate::stage::MainThread;

/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
unsafe fn main_thread_and_node(node: &NodeCell) -> (MainThread<'static>, NodeRef) {
    // SAFETY: Guaranteed by the caller.
    crate::dom::bindings::main_thread_and_node(unsafe { crate::dom::bindings::OnMainThreadByContract::new() }, node)
}

unsafe extern "C" {
    /// A new identity for a translation unit, unique among the units of the page of `document`.
    fn web_page_allocate_translation_unit_id(document: &NodeCell) -> u64;
    /// The viewport of the navigable of `document`, if it has one.
    fn web_page_translation_viewport_rect(document: &NodeCell, rect: &mut FfiCssPixelRect) -> bool;
    /// Queues a global task on the DOM manipulation task source, given the relevant global object of `document`, that
    /// calls rust_translation_rescan() and then has the page send what is waiting to be translated.
    fn web_page_schedule_translation_rescan(document: &NodeCell);
}

/// Attributes whose text is translated.
const TRANSLATED_ATTRIBUTES: [usize; 9] = [
    ak::fly_string_raw!("title"),
    ak::fly_string_raw!("alt"),
    ak::fly_string_raw!("placeholder"),
    ak::fly_string_raw!("value"),
    ak::fly_string_raw!("aria-label"),
    ak::fly_string_raw!("aria-description"),
    ak::fly_string_raw!("aria-placeholder"),
    ak::fly_string_raw!("aria-roledescription"),
    ak::fly_string_raw!("aria-valuetext"),
];

/// Attributes whose change can decide whether, or how, an element's text is translated.
const ATTRIBUTES_THAT_CHANGE_TRANSLATION: [usize; 6] = [
    ak::fly_string_raw!("class"),
    ak::fly_string_raw!("contenteditable"),
    ak::fly_string_raw!("hidden"),
    ak::fly_string_raw!("lang"),
    ak::fly_string_raw!("style"),
    ak::fly_string_raw!("translate"),
];

/// Content that's never shown as text, or that isn't text at all, e.g. a script or an image.
const UNTRANSLATABLE_TAGS: [&str; 27] = [
    "audio", "base", "canvas", "datalist", "embed", "frame", "head", "iframe", "img", "input", "link", "meta", "meter",
    "noscript", "object", "param", "picture", "progress", "script", "select", "source", "style", "template",
    "textarea", "title", "track", "video",
];

/// An element with no style of its own, e.g. in a hidden subtree, is taken to be laid out the way it is by default.
const BLOCK_BY_DEFAULT_TAGS: [&str; 47] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "button",
    "caption",
    "dd",
    "details",
    "dialog",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

/// Content that loses its state when it's taken out of the document: An iframe's document is discarded, a video pauses,
/// and a form control loses its focus. A paragraph rebuilt around it would take it out, so it ends the paragraph instead.
const STATEFUL_TAGS: [&str; 9] = [
    "audio", "embed", "frame", "iframe", "input", "object", "select", "textarea", "video",
];

// Lower is more urgent: The title first, then the text the user can see, then the rest of the rendered text, and the
// text that isn't rendered last, so a menu shown later is still translated.
const PRIORITY_TITLE: u64 = 0;
const PRIORITY_IN_VIEWPORT: u64 = 1;
const PRIORITY_RENDERED: u64 = 2;
const PRIORITY_NOT_RENDERED: u64 = 3;

/// How the translator treats a node it comes across among a container's children.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NodeRole {
    /// Text, which is translated.
    Text,
    /// An element whose content flows inline with the text around it, e.g. a link.
    Inline,
    /// An inline element whose text the translator sees but leaves as it is.
    Kept,
    /// A node that stays as it is, wherever the translation puts the text around it, e.g. an image.
    Anchored,
    /// An element that holds paragraphs of its own, e.g. a block or an inline-block.
    Container,
    /// An element whose content isn't translated at all.
    Excluded,
    /// A forced line break, which ends a paragraph.
    Break,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Paragraph,
    Attribute,
    Title,
    OptionText,
}

/// A stretch of a unit's text that comes from one place in the document, as C++ hands it across.
#[repr(C)]
pub struct FfiTranslationRun {
    pub text: usize,
    pub token: u32,
    pub keep_as_is: bool,
}

#[derive(Clone)]
struct Run {
    text: ak::Utf16String,
    token: u32,
    keep_as_is: bool,
}

fn member(node: Option<NodeRef>) -> NodeMember {
    let member = NodeMember::null();
    member.set(node.map(NodeRef::pointer));
    member
}

fn node_of(member: &NodeMember) -> Option<NodeRef> {
    // SAFETY: The translator traces every member it holds, so the node is alive.
    unsafe { NodeRef::from_member(member) }
}

/// The text of a paragraph's run, or the element whose text the translator keeps as it is.
struct Piece {
    node: NodeMember,
    /// The inline element of the paragraph the piece's node is in, or nothing if it's directly in the container, and
    /// that element's index in the paragraph's inline elements.
    owner: NodeMember,
    owner_index: Option<usize>,
    original_text: ak::Utf16String,
    keep_as_is: bool,
}

/// A node of a paragraph that isn't translated, e.g. an image, which stays in place among the translated text.
struct AnchoredNode {
    node: NodeMember,
    owner: NodeMember,
    owner_index: Option<usize>,
    /// The last token before the node and the first after it, among the tokens of its owner's text; 0 for none.
    preceding_token: u32,
    following_token: u32,
    /// Whether the text was set apart from the node by white space, which a translation drops at the ends of runs.
    space_before: bool,
    space_after: bool,
}

struct Unit {
    kind: UnitKind,
    runs: Vec<Run>,
    in_flight: bool,
    /// How urgent the unit is, as of the last time the viewport moved.
    priority: Option<u64>,

    /// A paragraph: The container's children it spans, and every node in them that isn't anchored or kept, in tree
    /// order, to tell whether the page changed the paragraph before its translation came back.
    container: NodeMember,
    range: Vec<NodeMember>,
    nodes: Vec<NodeMember>,
    /// The piece of each token, at index token - 1.
    pieces: Vec<Piece>,
    /// Every inline element of the paragraph, in tree order, and the index of each one's parent among them; nothing
    /// for a child of the container.
    inline_elements: Vec<NodeMember>,
    inline_element_parents: Vec<Option<usize>>,
    anchored_nodes: Vec<AnchoredNode>,

    /// An attribute, by its index among the translated attributes, the title, or an option's text.
    element: NodeMember,
    attribute: Option<usize>,
    original_text: ak::Utf16String,
}

impl Unit {
    fn new(kind: UnitKind) -> Self {
        Self {
            kind,
            runs: Vec::new(),
            in_flight: false,
            priority: None,
            container: NodeMember::null(),
            range: Vec::new(),
            nodes: Vec::new(),
            pieces: Vec::new(),
            inline_elements: Vec::new(),
            inline_element_parents: Vec::new(),
            anchored_nodes: Vec::new(),
            element: NodeMember::null(),
            attribute: None,
            original_text: ak::Utf16String::default(),
        }
    }

    fn kind(&self) -> UnitKind {
        self.kind
    }

    fn is_paragraph(&self) -> bool {
        self.kind() == UnitKind::Paragraph
    }

    /// The node whose disconnection drops the unit.
    fn subject(&self) -> Option<NodeRef> {
        node_of(if self.is_paragraph() {
            &self.container
        } else {
            &self.element
        })
    }

    fn members(&self) -> impl Iterator<Item = &NodeMember> {
        [&self.container, &self.element]
            .into_iter()
            .chain(&self.range)
            .chain(&self.nodes)
            .chain(self.pieces.iter().flat_map(|piece| [&piece.node, &piece.owner]))
            .chain(&self.inline_elements)
            .chain(
                self.anchored_nodes
                    .iter()
                    .flat_map(|anchored| [&anchored.node, &anchored.owner]),
            )
    }
}

/// The translator of a document, see the module.
#[derive(Default)]
pub(crate) struct DocumentTranslator {
    /// The source and target languages, once started.
    languages: RefCell<Option<(ak::Utf16String, ak::Utf16String)>>,
    units: RefCell<HashMap<u64, Unit>>,
    /// The text the translator wrote, which isn't translated again unless the page changes it, by unique ID.
    translated_text: RefCell<HashSet<i64>>,
    written_attributes: RefCell<HashMap<(i64, usize), ak::Utf16String>>,
    /// The title's or an option's text.
    written_text: RefCell<HashMap<i64, ak::Utf16String>>,
    /// The number of entries of the sets of written text above at which those of dead nodes are dropped next.
    prune_threshold: Cell<usize>,
    /// The nodes the page added or changed, whose containers get scanned again.
    dirty_nodes: RefCell<Vec<WeakNode>>,
    rescan_scheduled: Cell<bool>,
    prioritized_viewport_rect: Cell<Option<CssPixelRect>>,
    /// Set while the translator changes the document, so it doesn't take its own changes for the page's.
    is_applying: Cell<bool>,
}

/// The field of the rarer extras of a document that holds its translator.
#[derive(Default)]
pub(crate) struct DocumentTranslatorField(Cell<Option<Rc<DocumentTranslator>>>);

// SAFETY: Visits the nodes of the units in place, which only this module writes, never while the collector runs.
unsafe impl Trace for DocumentTranslatorField {
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(translator) = self.0.take() else {
            return;
        };
        for unit in translator.units.borrow().values() {
            for member in unit.members() {
                // SAFETY: The translator lives at least as long as the document does, which the visit is made for.
                unsafe { &*core::ptr::from_ref(member) }.trace(visitor);
            }
        }
        self.0.set(Some(translator));
    }
}

fn translator(document: NodeRef) -> Option<Rc<DocumentTranslator>> {
    let field = &rare_extras(document)?.rarer()?.document_translator.0;
    let translator = field.take();
    field.set(translator.clone());
    translator
}

fn is_html_element_named(node: NodeRef, names: &[&str]) -> bool {
    node.class_id().is_a(NodeClassId::HTMLElement)
        && local_name(&node).is_some_and(|name| names.iter().any(|candidate| units_equal_ascii(name, candidate)))
}

fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

fn attribute_value(main_thread: &MainThread<'_>, element: NodeRef, name: usize) -> Option<ak::Utf16String> {
    attribute(as_element(main_thread, element), name).map(|value| value.to_utf16_string())
}

fn text_data(main_thread: &MainThread<'_>, text: NodeRef) -> ak::Utf16String {
    text.read(main_thread).data().to_utf16_string()
}

fn is_attribute_translated(main_thread: &MainThread<'_>, element: NodeRef, index: usize) -> bool {
    match TRANSLATED_ATTRIBUTES[index] {
        ak::fly_string_raw!("alt") => is_html_element_named(element, &["img", "area", "input"]),
        ak::fly_string_raw!("placeholder") => is_html_element_named(element, &["input", "textarea"]),
        ak::fly_string_raw!("value") => {
            if !element.class_id().is_a(NodeClassId::HTMLInputElement) {
                return false;
            }
            match type_state(element) {
                INPUT_TYPE_STATE_BUTTON | INPUT_TYPE_STATE_RESET_BUTTON => true,
                // A named submit button's value is submitted with its form, which translating it would change.
                INPUT_TYPE_STATE_SUBMIT_BUTTON => {
                    !has_attribute(as_element(main_thread, element), ak::fly_string_raw!("name"))
                }
                _ => false,
            }
        }
        _ => true,
    }
}

/// Whether the text has anything to translate, rather than only spaces, digits, and punctuation.
fn has_translatable_text(text: Utf16StringUnits<'_>) -> bool {
    let units = (0..text.len()).map(|index| text.code_unit_at(index));
    char::decode_utf16(units)
        .any(|code_point| code_point.is_ok_and(|code_point| code_point_category_facts(u32::from(code_point)).is_letter))
}

/// Collapsible white space reads as one space, so it's sent as one.
fn text_to_send(main_thread: &mut MainThread<'_>, text: NodeRef) -> ak::Utf16String {
    let data = text_data(main_thread, text);
    let white_space_collapse = resolved_keyword(main_thread, text, property_id::WHITE_SPACE_COLLAPSE);
    if white_space_collapse.is_some_and(|keyword| keyword != keyword::COLLAPSE) {
        return data;
    }
    let mut units = Vec::with_capacity(data.length_in_code_units());
    let mut last_was_space = false;
    let data_units = data.as_units();
    for unit in (0..data_units.len()).map(|index| data_units.code_unit_at(index)) {
        if is_ascii_space(unit) {
            if !last_was_space {
                units.push(u16::from(b' '));
            }
            last_was_space = true;
            continue;
        }
        units.push(unit);
        last_was_space = false;
    }
    ak::Utf16String::from_utf16(&units)
}

fn joined_text(runs: &[Run]) -> ak::Utf16String {
    ak::Utf16String::from_units_concatenation(runs.iter().map(|run| run.text.as_units()))
}

fn is_untranslatable_content(element: NodeRef) -> bool {
    element.class_id().is_a(NodeClassId::SVGElement)
        || element.class_id().is_a(NodeClassId::MathMLElement)
        || is_html_element_named(element, &UNTRANSLATABLE_TAGS)
}

fn is_stateful_content(element: NodeRef) -> bool {
    is_html_element_named(element, &STATEFUL_TAGS)
}

fn is_hidden(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let display = resolved_display(main_thread, element);
    !display.has_value || display.is_none
}

fn has_author_shadow_tree(element: NodeRef) -> bool {
    element
        .shadow_root()
        .is_some_and(|shadow_root| !shadow_root.is_user_agent_internal_shadow_root())
}

/// The child of parent that node is in, if node is in parent at all.
fn child_containing(parent: NodeRef, node: NodeRef) -> Option<NodeRef> {
    node.inclusive_ancestors()
        .find(|current| current.parent() == Some(parent))
}

#[derive(PartialEq, Eq)]
enum Walk {
    Continue,
    SkipChildren,
    Break,
}

/// Visits the descendants of `root` in tree order.
fn for_each_in_subtree(root: NodeRef, mut visit: impl FnMut(NodeRef) -> Walk) {
    let mut next = root.first_child();
    while let Some(node) = next {
        let walk = visit(node);
        if walk == Walk::Break {
            return;
        }
        next = (walk == Walk::Continue)
            .then(|| node.first_child())
            .flatten()
            .or_else(|| {
                node.inclusive_ancestors()
                    .take_while(|&ancestor| ancestor != root)
                    .find_map(NodeRef::next_sibling)
            });
    }
}

/// Visits the nodes of `unit` with `rooted`, so that they outlive their removal from it.
fn root_unit(unit: &Unit, rooted: &mut RootedNodes<'_>) {
    for node in unit.members().filter_map(node_of) {
        rooted.push(node);
    }
}

impl DocumentTranslator {
    fn is_started(&self) -> bool {
        self.languages.borrow().is_some()
    }

    fn create_unit(&self, document: NodeRef, kind: UnitKind) -> u64 {
        // SAFETY: The document is live.
        let id = unsafe { web_page_allocate_translation_unit_id(document.cell()) };
        self.units.borrow_mut().insert(id, Unit::new(kind));
        id
    }

    fn with_unit<R>(&self, id: u64, steps: impl FnOnce(&mut Unit) -> R) -> R {
        steps(self.units.borrow_mut().get_mut(&id).expect("the unit exists"))
    }

    fn is_inline(&self, main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
        let display = resolved_display(main_thread, element);
        if !display.has_value || display.is_none {
            return !is_html_element_named(element, &BLOCK_BY_DEFAULT_TAGS);
        }
        (display.is_inline_outside && display.is_flow_inside) || display.is_contents
    }

    fn contains_paragraph_boundary(&self, main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
        let mut contains_boundary = false;
        for_each_in_subtree(element, |descendant| {
            if !descendant.is_element() {
                return Walk::Continue;
            }
            if is_stateful_content(descendant) {
                contains_boundary = true;
                return Walk::Break;
            }
            if is_untranslatable_content(descendant) {
                return Walk::SkipChildren;
            }
            // An element with a shadow tree shows that tree's content, which has paragraphs of its own.
            if is_html_element_named(descendant, &["br"])
                || has_author_shadow_tree(descendant)
                || is_custom(descendant)
                || !self.is_inline(main_thread, descendant)
            {
                contains_boundary = true;
                return Walk::Break;
            }
            Walk::Continue
        });
        contains_boundary
    }

    fn is_excluded(&self, main_thread: &MainThread<'_>, element: NodeRef) -> bool {
        if translation_mode(main_thread, element) == TranslationMode::NoTranslate {
            return true;
        }
        // Sites mark text that machine translation should leave alone with this class.
        if has_class(element, "notranslate") {
            return true;
        }
        // Computer code, keyboard input, sample output, and variable names read the same in any language.
        if is_html_element_named(element, &["code", "kbd", "samp", "var"]) {
            return true;
        }
        // Translating text the user edits would change what they wrote.
        if is_editable_or_editing_host(main_thread, element) {
            return true;
        }
        // Text marked as being in another language isn't the page's language, so the translation can't translate it. The
        // root's language isn't trusted for this, since the page's text may say otherwise.
        if Some(element) != document_element(element.document())
            && let Some(language) = attribute(as_element(main_thread, element), ak::fly_string_raw!("lang"))
            && !language.is_empty()
        {
            let languages = self.languages.borrow();
            let (source_language, _) = languages.as_ref().expect("the translator is started");
            if !is_same_language(language.units(), source_language.as_units()) {
                return true;
            }
        }
        false
    }

    fn is_in_excluded_element(&self, main_thread: &MainThread<'_>, node: NodeRef) -> bool {
        node.inclusive_ancestors()
            .any(|ancestor| ancestor.is_element() && self.is_excluded(main_thread, ancestor))
    }

    fn is_translated_text(&self, main_thread: &mut MainThread<'_>, text: NodeRef) -> bool {
        unique_id_if_named(main_thread, text).is_some_and(|id| self.translated_text.borrow().contains(&id))
    }

    fn set_translated_text(&self, main_thread: &mut MainThread<'_>, text: NodeRef) {
        let id = unique_id(main_thread, text);
        self.translated_text.borrow_mut().insert(id);
        self.prune_written_text(main_thread);
    }

    /// Drops the written text of nodes that died, once there is twice as much of it as after the last time.
    fn prune_written_text(&self, main_thread: &mut MainThread<'_>) {
        let count = self.translated_text.borrow().len()
            + self.written_attributes.borrow().len()
            + self.written_text.borrow().len();
        if count < self.prune_threshold.get() {
            return;
        }
        let mut is_alive = |id: i64| node_from_unique_id(main_thread, id).is_some();
        self.translated_text.borrow_mut().retain(|&id| is_alive(id));
        self.written_attributes.borrow_mut().retain(|&(id, _), _| is_alive(id));
        self.written_text.borrow_mut().retain(|&id, _| is_alive(id));
        let count = self.translated_text.borrow().len()
            + self.written_attributes.borrow().len()
            + self.written_text.borrow().len();
        self.prune_threshold.set((count * 2).max(64));
    }

    fn written_text_is(&self, main_thread: &mut MainThread<'_>, element: NodeRef, text: &ak::Utf16String) -> bool {
        unique_id_if_named(main_thread, element).is_some_and(|id| self.written_text.borrow().get(&id) == Some(text))
    }

    fn role_of(&self, main_thread: &mut MainThread<'_>, node: NodeRef) -> NodeRole {
        if is_text(node) {
            return NodeRole::Text;
        }
        let element = node.is_element().then_some(node);
        if element.is_some_and(|element| is_html_element_named(element, &["br"]) || is_stateful_content(element)) {
            return NodeRole::Break;
        }
        let Some(element) = element.filter(|&element| !is_untranslatable_content(element)) else {
            return NodeRole::Anchored;
        };

        let mut flows_inline = self.is_inline(main_thread, element);
        // An element with a shadow tree shows that tree's content, which has paragraphs of its own. And a custom element
        // runs its callbacks again when it's taken out and put back, which may make it render its content again. So its
        // text is translated where it is, rather than in the paragraph around it.
        if has_author_shadow_tree(element) || is_custom(element) {
            flows_inline = false;
        }
        // So does an inline element that holds a block or a line break.
        if flows_inline && self.contains_paragraph_boundary(main_thread, element) {
            flows_inline = false;
        }

        if self.is_excluded(main_thread, element) {
            return if flows_inline {
                NodeRole::Kept
            } else {
                NodeRole::Excluded
            };
        }
        if !flows_inline {
            return NodeRole::Container;
        }

        // An inline element that can't be seen, or that has no text, e.g. a link around an image, stays as it is.
        if is_hidden(main_thread, element) {
            return NodeRole::Anchored;
        }
        let mut has_text = false;
        for_each_in_subtree(element, |descendant| {
            if descendant.is_element() && is_untranslatable_content(descendant) {
                return Walk::SkipChildren;
            }
            if is_text(descendant) && has_translatable_text(descendant.read(main_thread).data().units()) {
                has_text = true;
                return Walk::Break;
            }
            Walk::Continue
        });
        if has_text { NodeRole::Inline } else { NodeRole::Anchored }
    }

    fn start(&self, main_thread: &mut MainThread<'_>, document: NodeRef, source: &str, target: &str) -> bool {
        if self.is_started() {
            return false;
        }
        let target_language = ak::Utf16String::from_utf8(target);
        *self.languages.borrow_mut() = Some((ak::Utf16String::from_utf8(source), target_language.clone()));

        // The page's text is in the target language once it's translated, which decides e.g. its fonts and hyphenation.
        if let Some(document_element) = document_element(document) {
            self.is_applying.set(true);
            let lang = ak::fly_string!("lang");
            set_an_attribute_value(
                main_thread,
                document_element,
                lang.raw_identity(),
                target_language,
                0,
                0,
            );
            self.is_applying.set(false);
        }

        self.scan_title(main_thread, document);
        if let Some(document_element) = document_element(document) {
            self.scan_container(main_thread, document_element);
        }
        true
    }

    fn scan_container(&self, main_thread: &mut MainThread<'_>, container: NodeRef) {
        if container.is_element() {
            self.scan_attributes(main_thread, container);
            if let Some(shadow_root) = container.shadow_root()
                && !shadow_root.is_user_agent_internal_shadow_root()
            {
                self.scan_container(main_thread, shadow_root);
            }
        }

        let mut builder = ParagraphBuilder::new(self, container);
        let mut next = container.first_child();
        while let Some(child) = next {
            let role = self.role_of(main_thread, child);
            match role {
                NodeRole::Text | NodeRole::Inline | NodeRole::Kept | NodeRole::Anchored => {
                    builder.add_child(main_thread, child, role);
                }
                NodeRole::Container => {
                    builder.finish();
                    self.scan_container(main_thread, child);
                }
                NodeRole::Break => {
                    builder.finish();
                    self.scan_anchored(main_thread, child);
                }
                NodeRole::Excluded => builder.finish(),
            }
            next = child.next_sibling();
        }
        builder.finish();
    }

    fn scan_anchored(&self, main_thread: &mut MainThread<'_>, node: NodeRef) {
        if !node.is_element() || self.is_excluded(main_thread, node) {
            return;
        }
        self.scan_attributes(main_thread, node);
        if is_html_element_named(node, &["select"]) {
            self.scan_options(main_thread, node);
        }
    }

    fn scan_attributes(&self, main_thread: &mut MainThread<'_>, element: NodeRef) {
        if self.is_excluded(main_thread, element) && !is_editable_or_editing_host(main_thread, element) {
            return;
        }
        for (index, name) in TRANSLATED_ATTRIBUTES.iter().enumerate() {
            if !is_attribute_translated(main_thread, element, index) {
                continue;
            }
            let Some(value) = attribute_value(main_thread, element, *name) else {
                continue;
            };
            if !has_translatable_text(value.as_units()) {
                continue;
            }
            if let Some(id) = unique_id_if_named(main_thread, element)
                && self.written_attributes.borrow().get(&(id, index)) == Some(&value)
            {
                continue;
            }
            let id = self.create_unit(element.document(), UnitKind::Attribute);
            self.with_unit(id, |unit| {
                unit.element = member(Some(element));
                unit.attribute = Some(index);
                unit.runs.push(Run {
                    text: value.clone(),
                    token: 1,
                    keep_as_is: false,
                });
                unit.original_text = value;
            });
        }
    }

    fn scan_options(&self, main_thread: &mut MainThread<'_>, select: NodeRef) {
        for_each_in_subtree(select, |node| {
            if !node.class_id().is_a(NodeClassId::HTMLOptionElement) || self.is_excluded(main_thread, node) {
                return Walk::Continue;
            }
            let text = option::text(main_thread, node);
            if !has_translatable_text(text.as_units()) || self.written_text_is(main_thread, node, &text) {
                return Walk::Continue;
            }
            self.create_text_unit(node, UnitKind::OptionText, text);
            Walk::Continue
        });
    }

    fn scan_title(&self, main_thread: &mut MainThread<'_>, document: NodeRef) {
        let Some(title) = title_element(document) else {
            return;
        };
        if self.is_excluded(main_thread, title) {
            return;
        }
        let text = text_content(main_thread, title).unwrap_or_default();
        if !has_translatable_text(text.as_units()) || self.written_text_is(main_thread, title, &text) {
            return;
        }
        self.create_text_unit(title, UnitKind::Title, text);
    }

    fn create_text_unit(&self, element: NodeRef, kind: UnitKind, text: ak::Utf16String) {
        let id = self.create_unit(element.document(), kind);
        self.with_unit(id, |unit| {
            unit.element = member(Some(element));
            unit.original_text = text.clone();
            unit.runs.push(Run {
                text,
                token: 1,
                keep_as_is: false,
            });
        });
    }

    fn is_paragraph_in_flight(&self, range: &[NodeMember]) -> bool {
        self.units.borrow().values().any(|unit| {
            unit.in_flight
                && unit.is_paragraph()
                && unit.range.len() == range.len()
                && unit.range.iter().zip(range).all(|(a, b)| a.get() == b.get())
        })
    }

    fn next_candidate(&self, main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<(u64, u64)> {
        // Units whose text has left the document are dropped.
        self.units
            .borrow_mut()
            .retain(|_, unit| unit.in_flight || unit.subject().is_some_and(NodeRef::is_connected));

        // OPTIMIZATION: A unit's priority comes from where it's laid out, which takes a layout to tell. So it's worked out
        //               once, and again only when the viewport moves, rather than for every unit each time one is sent.
        let viewport_rect = navigable_viewport_rect(document).unwrap_or_default();
        let viewport_moved = self.prioritized_viewport_rect.get() != Some(viewport_rect);
        self.prioritized_viewport_rect.set(Some(viewport_rect));

        let ids: Vec<u64> = self.units.borrow().keys().copied().collect();
        let mut best: Option<(u64, u64)> = None;
        for id in ids {
            let (in_flight, priority) = self.with_unit(id, |unit| (unit.in_flight, unit.priority));
            if in_flight {
                continue;
            }
            let priority = match priority {
                Some(priority) if !viewport_moved => priority,
                _ => {
                    let priority = self.priority_of(main_thread, document, id);
                    self.with_unit(id, |unit| unit.priority = Some(priority));
                    priority
                }
            };
            // NB: Ties go to the earlier unit, which comes first in the document when both were found in the same scan.
            if best.is_none_or(|(best_id, best_priority)| (priority, id) < (best_priority, best_id)) {
                best = Some((id, priority));
            }
        }
        best
    }

    fn priority_of(&self, main_thread: &mut MainThread<'_>, document: NodeRef, id: u64) -> u64 {
        let priority = |class: u64, distance: u64| (class << 32) | distance.min(0xffff_ffff);
        let (kind, element) = self.with_unit(id, |unit| {
            let element = if unit.is_paragraph() {
                let first = unit.range.first().and_then(node_of).expect("a paragraph spans nodes");
                let container = node_of(&unit.container).expect("a paragraph has a container");
                if first.is_element() {
                    Some(first)
                } else if container.is_shadow_root() {
                    container.host()
                } else {
                    container.is_element().then_some(container)
                }
            } else {
                node_of(&unit.element)
            };
            (unit.kind(), element)
        });
        if kind == UnitKind::Title {
            return priority(PRIORITY_TITLE, 0);
        }
        let Some((element, viewport_rect)) = element.zip(navigable_viewport_rect(document)) else {
            return priority(PRIORITY_NOT_RENDERED, 0);
        };

        let rect = bounding_client_rect_of(main_thread, element);
        if rect.is_empty() {
            return priority(PRIORITY_NOT_RENDERED, 0);
        }
        let zero = CssPixels::from_raw(0);
        let viewport = CssPixelRect::new(zero, zero, viewport_rect.width, viewport_rect.height);
        // NB: As Gfx::Rect::intersects(), which unlike CssPixelRect::intersects() has no checks for empty rects.
        if rect.left() < viewport.right()
            && viewport.left() < rect.right()
            && rect.top() < viewport.bottom()
            && viewport.top() < rect.bottom()
        {
            return priority(PRIORITY_IN_VIEWPORT, 0);
        }
        // Text just below or above the viewport is likelier to be read next than text far from it.
        let distance = if rect.bottom() < zero {
            -rect.bottom()
        } else {
            rect.top() - viewport_rect.height
        };
        priority(
            PRIORITY_RENDERED,
            u64::try_from(distance.max(zero).to_int()).unwrap_or(0),
        )
    }

    fn take_unit_for_translation(&self, id: u64) -> Vec<Run> {
        self.with_unit(id, |unit| {
            unit.in_flight = true;
            unit.runs.clone()
        })
    }

    fn did_translate(&self, main_thread: &mut MainThread<'_>, document: NodeRef, id: u64, runs: Option<Vec<Run>>) {
        // NB: The unit's nodes are rooted until it's applied, since applying it detaches the nodes it holds before
        //     putting them back, and a collection in between would otherwise free them.
        let Some(unit) = self.units.borrow_mut().remove(&id) else {
            return;
        };
        let Some(runs) = runs else {
            return;
        };
        with_rooted_nodes(main_thread, |main_thread, rooted| {
            root_unit(&unit, rooted);
            self.is_applying.set(true);
            self.apply(main_thread, document, &unit, &runs, rooted);
            self.is_applying.set(false);
        });
    }

    fn apply(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        unit: &Unit,
        runs: &[Run],
        rooted: &mut RootedNodes<'_>,
    ) {
        // Text the page made ineligible while its translation was on its way, e.g. by marking it not to be translated, is
        // left as it is.
        if unit.is_paragraph() {
            let Some(container) = node_of(&unit.container) else {
                return;
            };
            if self.is_in_excluded_element(main_thread, container)
                || unit
                    .inline_elements
                    .iter()
                    .filter_map(node_of)
                    .any(|element| self.is_excluded(main_thread, element))
            {
                return;
            }
            self.apply_paragraph(main_thread, document, unit, container, runs, rooted);
            return;
        }

        let Some(element) = node_of(&unit.element) else {
            return;
        };
        if !element.is_connected() || self.is_in_excluded_element(main_thread, element) {
            return;
        }
        if let Some(index) = unit.attribute
            && !is_attribute_translated(main_thread, element, index)
        {
            return;
        }
        let translated_text = joined_text(runs);

        match unit.kind() {
            UnitKind::Attribute => {
                let index = unit.attribute.expect("an attribute unit names its attribute");
                // An attribute the page changed since it was sent is left with the page's value.
                if attribute_value(main_thread, element, TRANSLATED_ATTRIBUTES[index]).as_ref()
                    != Some(&unit.original_text)
                {
                    return;
                }
                let name = TRANSLATED_ATTRIBUTES[index];
                set_an_attribute_value(main_thread, element, name, translated_text.clone(), 0, 0);
                let id = unique_id(main_thread, element);
                self.written_attributes
                    .borrow_mut()
                    .insert((id, index), translated_text);
            }
            UnitKind::Title => {
                if text_content(main_thread, element).as_ref() != Some(&unit.original_text) {
                    return;
                }
                let text = BorrowedString::of(&translated_text);
                // SAFETY: The list lives for the call.
                unsafe { with_rooted_node_list(|list| string_replace_all(main_thread, element, text, list)) };
                let id = unique_id(main_thread, element);
                self.written_text.borrow_mut().insert(id, translated_text);
            }
            UnitKind::OptionText => {
                if option::text(main_thread, element) != unit.original_text {
                    return;
                }
                // An option without a value submits its text, so the text it had is kept as its value.
                if !has_attribute(as_element(main_thread, element), ak::fly_string_raw!("value")) {
                    let value = ak::fly_string!("value");
                    set_an_attribute_value(
                        main_thread,
                        element,
                        value.raw_identity(),
                        unit.original_text.clone(),
                        0,
                        0,
                    );
                }
                option::set_text(main_thread, element, &translated_text);
                let id = unique_id(main_thread, element);
                self.written_text.borrow_mut().insert(id, translated_text);
            }
            UnitKind::Paragraph => unreachable!(),
        }
        self.prune_written_text(main_thread);
    }

    fn paragraph_is_unchanged(&self, main_thread: &MainThread<'_>, unit: &Unit, container: NodeRef) -> bool {
        let range: Vec<NodeRef> = unit.range.iter().filter_map(node_of).collect();
        for (index, &node) in range.iter().enumerate() {
            if node.parent() != Some(container) {
                return false;
            }
            if index + 1 < range.len() && node.next_sibling() != Some(range[index + 1]) {
                return false;
            }
        }

        // The nodes are the same, in the same order, and the pieces' text is what was sent.
        fn visit(unit: &Unit, node: NodeRef, next_node: &mut usize) -> bool {
            if unit.nodes.get(*next_node).and_then(node_of) != Some(node) {
                return false;
            }
            *next_node += 1;
            if unit
                .inline_elements
                .iter()
                .any(|element| node_of(element) == Some(node))
            {
                return node.children().all(|child| visit(unit, child, next_node));
            }
            true
        }
        let mut next_node = 0;
        if !range.iter().all(|&node| visit(unit, node, &mut next_node)) || next_node != unit.nodes.len() {
            return false;
        }

        unit.pieces.iter().all(|piece| {
            let node = node_of(&piece.node).expect("a piece has a node");
            !is_text(node) || node.read(main_thread).data() == &piece.original_text
        })
    }

    /// Rebuilds a paragraph from its translation. Each run's text goes into the inline elements its token's text was in:
    /// The first time an element is needed, it's the element itself, so it keeps its identity and its event listeners; an
    /// element the translation needs a second time, apart from the first, is a shallow clone of it. The nodes that aren't
    /// translated, e.g. images, are put back among the translated text next to the text they were next to.
    fn apply_paragraph(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        unit: &Unit,
        container: NodeRef,
        runs: &[Run],
        rooted: &mut RootedNodes<'_>,
    ) {
        // A paragraph the page changed is scanned again, so this translation is dropped.
        if !self.paragraph_is_unchanged(main_thread, unit, container) {
            self.dirty_nodes.borrow_mut().push(WeakNode::new(container));
            self.schedule_rescan(document);
            return;
        }
        if !runs.iter().any(|run| !run.keep_as_is && !run.text.is_empty()) {
            return;
        }

        let inline_element = |index: usize| node_of(&unit.inline_elements[index]).expect("an inline element is held");
        let piece_node = |index: usize| node_of(&unit.pieces[index].node).expect("a piece has a node");
        // The inline elements a piece's text is in, from the outermost to its owner, as indices among the inline elements.
        let chain_of = |owner_index: Option<usize>| {
            let mut chain: Vec<usize> =
                core::iter::successors(owner_index, |&index| unit.inline_element_parents[index]).collect();
            chain.reverse();
            chain
        };
        let piece_index = |token: u32| (token != 0 && token as usize <= unit.pieces.len()).then(|| token as usize - 1);

        // The elements the translation puts text into. An element it puts none into stays as it was, text and all.
        let mut is_used = vec![false; unit.inline_elements.len()];
        for run in runs {
            if let Some(index) = piece_index(run.token) {
                for element_index in chain_of(unit.pieces[index].owner_index) {
                    is_used[element_index] = true;
                }
            }
        }
        let is_used_element = |index: Option<usize>| index.is_none_or(|index| is_used[index]);

        // Take the paragraph apart.
        let range_end = unit.range.last().and_then(node_of).and_then(NodeRef::next_sibling);
        if let Some(range_end) = range_end {
            rooted.push(range_end);
        }
        for node in unit.range.iter().filter_map(node_of) {
            remove(main_thread, node, false);
        }
        for (index, &used) in is_used.iter().enumerate() {
            if !used {
                continue;
            }
            while let Some(child) = inline_element(index).first_child() {
                remove(main_thread, child, false);
            }
        }

        // Put the translated text together. The nodes the lists below name by index are in `rooted`.
        let mut open_elements: Vec<(usize, usize)> = Vec::new();
        let mut is_opened = vec![false; unit.inline_elements.len()];
        let mut is_placed = vec![false; unit.pieces.len()];
        let mut first_placed: HashMap<u32, usize> = HashMap::new();
        let mut last_placed: HashMap<u32, usize> = HashMap::new();

        let insert_node = |main_thread: &mut MainThread<'_>,
                           rooted: &RootedNodes<'_>,
                           open: &[(usize, usize)],
                           node| match open.last() {
            None => insert(main_thread, node, &[node], container, range_end, false),
            Some(&(_, output)) => insert(main_thread, node, &[node], rooted.get(output), None, false),
        };

        for run in runs {
            let piece = piece_index(run.token);
            // Text the translator leaves as it is goes back once, as it was.
            if let Some(index) = piece
                && unit.pieces[index].keep_as_is
                && is_placed[index]
            {
                continue;
            }
            let chain = chain_of(piece.and_then(|index| unit.pieces[index].owner_index));

            let common_depth = open_elements
                .iter()
                .zip(&chain)
                .take_while(|((open_index, _), chain_index)| open_index == *chain_index)
                .count();
            open_elements.truncate(common_depth);
            for &index in &chain[common_depth..] {
                let original = inline_element(index);
                let output = if !is_opened[index] {
                    is_opened[index] = true;
                    original
                } else {
                    let mut exception = HookException::new();
                    let mut cloning = Cloning::new(&mut exception, original.document());
                    let copy = with_rooted_nodes(main_thread, |main_thread, copies| {
                        clone_a_node(main_thread, &mut cloning, original, false, None, false, copies)
                    });
                    match copy {
                        Ok(copy) => copy,
                        Err(_) => break,
                    }
                };
                rooted.push(output);
                insert_node(main_thread, rooted, &open_elements, output);
                open_elements.push((index, rooted.len() - 1));
            }

            let placed = match piece {
                Some(index) if unit.pieces[index].keep_as_is || (is_text(piece_node(index)) && !is_placed[index]) => {
                    let node = piece_node(index);
                    if !unit.pieces[index].keep_as_is {
                        let length = node.read(main_thread).data().units().len();
                        let text = BorrowedString::of(&run.text);
                        replace_data(main_thread, node, 0, length, run.text.as_units(), Some(text));
                    }
                    is_placed[index] = true;
                    node
                }
                _ => create_text(main_thread, document, run.text.clone()),
            };
            rooted.push(placed);
            let placed_index = rooted.len() - 1;
            insert_node(main_thread, rooted, &open_elements, placed);
            if is_text(placed) && !piece.is_some_and(|index| unit.pieces[index].keep_as_is) {
                self.set_translated_text(main_thread, placed);
            }
            first_placed.entry(run.token).or_insert(placed_index);
            last_placed.insert(run.token, placed_index);
        }

        // Put back the nodes that aren't translated: the anchored ones, the kept text the translation left out, and the
        // inline elements it put no text into.
        let mut nodes_to_place: Vec<AnchoredNode> = unit
            .anchored_nodes
            .iter()
            .map(|anchored| AnchoredNode {
                node: member(node_of(&anchored.node)),
                owner: member(node_of(&anchored.owner)),
                ..*anchored
            })
            .collect();
        let token_count = unit.pieces.len() as u32;
        for (index, piece) in unit.pieces.iter().enumerate() {
            if !piece.keep_as_is || is_placed[index] {
                continue;
            }
            let token = index as u32 + 1;
            nodes_to_place.push(AnchoredNode {
                node: member(node_of(&piece.node)),
                owner: member(node_of(&piece.owner)),
                owner_index: piece.owner_index,
                preceding_token: token.saturating_sub(1),
                following_token: if token < token_count { token + 1 } else { 0 },
                space_before: false,
                space_after: false,
            });
        }
        for (element_index, &used) in is_used.iter().enumerate() {
            if used {
                continue;
            }
            let element = inline_element(element_index);
            let parent_index = unit.inline_element_parents[element_index];
            let inside: Vec<u32> = (0..unit.pieces.len())
                .filter(|&index| element.is_ancestor_of(piece_node(index)))
                .map(|index| index as u32 + 1)
                .collect();
            let (first_inside, last_inside) = (
                inside.first().copied().unwrap_or(0),
                inside.last().copied().unwrap_or(0),
            );
            nodes_to_place.push(AnchoredNode {
                node: member(Some(element)),
                owner: member(parent_index.map(inline_element)),
                owner_index: parent_index,
                preceding_token: first_inside.saturating_sub(1),
                following_token: if last_inside < token_count { last_inside + 1 } else { 0 },
                space_before: false,
                space_after: false,
            });
        }

        let mut last_inserted_after: HashMap<NodePointer, usize> = HashMap::new();
        for node_to_place in &nodes_to_place {
            let node = node_of(&node_to_place.node).expect("a node to place is held");
            self.place(
                main_thread,
                rooted,
                node_to_place,
                node,
                container,
                range_end,
                &first_placed,
                &last_placed,
                &mut last_inserted_after,
                is_used_element(node_to_place.owner_index),
            );
            self.restore_spaces(main_thread, document, node_to_place, node);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place(
        &self,
        main_thread: &mut MainThread<'_>,
        rooted: &mut RootedNodes<'_>,
        node_to_place: &AnchoredNode,
        node: NodeRef,
        container: NodeRef,
        range_end: Option<NodeRef>,
        first_placed: &HashMap<u32, usize>,
        last_placed: &HashMap<u32, usize>,
        last_inserted_after: &mut HashMap<NodePointer, usize>,
        owner_is_used: bool,
    ) {
        // A node in an element the translation didn't use is still in that element.
        if !owner_is_used {
            return;
        }
        let owner = node_of(&node_to_place.owner);
        if owner.is_some_and(|owner| !owner.is_inclusive_ancestor_of(node)) && node.parent().is_some() {
            return;
        }
        let parent = owner.unwrap_or(container);

        if node_to_place.preceding_token != 0
            && let Some(&anchor) = last_placed.get(&node_to_place.preceding_token)
            && let Some(child) = child_containing(parent, rooted.get(anchor))
        {
            let after = last_inserted_after
                .get(&child.pointer())
                .map_or(child, |&index| rooted.get(index));
            insert(main_thread, node, &[node], parent, after.next_sibling(), false);
            rooted.push(node);
            last_inserted_after.insert(child.pointer(), rooted.len() - 1);
            return;
        }
        if node_to_place.following_token != 0
            && let Some(&anchor) = first_placed.get(&node_to_place.following_token)
            && let Some(child) = child_containing(parent, rooted.get(anchor))
        {
            insert(main_thread, node, &[node], parent, Some(child), false);
            return;
        }
        match owner {
            Some(owner) => insert(main_thread, node, &[node], owner, None, false),
            None => insert(main_thread, node, &[node], container, range_end, false),
        }
    }

    fn restore_spaces(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        placed: &AnchoredNode,
        node: NodeRef,
    ) {
        let Some(parent) = node.parent() else {
            return;
        };
        let space = [u16::from(b' ')];
        let set_data = |main_thread: &mut MainThread<'_>, text: NodeRef, data: ak::Utf16String| {
            let length = text.read(main_thread).data().units().len();
            let string = BorrowedString::of(&data);
            replace_data(main_thread, text, 0, length, data.as_units(), Some(string));
        };
        if placed.space_after {
            match node.next_sibling() {
                Some(next) if is_text(next) => {
                    let data = next.read(main_thread).data().to_utf16_string();
                    if !data.is_empty() && !is_ascii_space(data.as_units().code_unit_at(0)) {
                        let data = ak::Utf16String::from_units_concatenation([
                            Utf16StringUnits::Utf16(&space),
                            data.as_units(),
                        ]);
                        set_data(main_thread, next, data);
                    }
                }
                Some(next) => {
                    let text = create_text(main_thread, document, ak::Utf16String::from_utf16(&space));
                    insert(main_thread, text, &[text], parent, Some(next), false);
                    self.set_translated_text(main_thread, text);
                }
                None => {}
            }
        }
        if placed.space_before {
            match node.previous_sibling() {
                Some(previous) if is_text(previous) => {
                    let data = previous.read(main_thread).data().to_utf16_string();
                    if !data.is_empty()
                        && !is_ascii_space(data.as_units().code_unit_at(data.length_in_code_units() - 1))
                    {
                        let data = ak::Utf16String::from_units_concatenation([
                            data.as_units(),
                            Utf16StringUnits::Utf16(&space),
                        ]);
                        set_data(main_thread, previous, data);
                    }
                }
                Some(_) => {
                    let text = create_text(main_thread, document, ak::Utf16String::from_utf16(&space));
                    insert(main_thread, text, &[text], parent, Some(node), false);
                    self.set_translated_text(main_thread, text);
                }
                None => {}
            }
        }
    }

    fn did_mutate(&self, main_thread: &mut MainThread<'_>, target: NodeRef, facts: &MutationRecordFacts) {
        if self.is_applying.get() || !self.is_started() {
            return;
        }

        match facts.record_type {
            MutationRecordType::Attributes => {
                let is_named = |&candidate: &usize| facts.name == candidate;
                if !TRANSLATED_ATTRIBUTES.iter().any(is_named)
                    && !ATTRIBUTES_THAT_CHANGE_TRANSLATION.iter().any(is_named)
                {
                    return;
                }
                if !target.is_element() {
                    return;
                }
                // OPTIMIZATION: Pages change the classes and styles of the root and the body all the time, e.g. as they
                //               scroll, and scanning the whole page again for each change would be costly. So a class
                //               change counts only if it marks text as not to be translated, or stops marking it, and a
                //               change of the root's or the body's style counts not at all.
                if is_named(&ak::fly_string_raw!("class")) {
                    // SAFETY: The facts hold the old value for the call.
                    let old_value =
                        (!facts.old_value_is_null).then(|| unsafe { BorrowedString::from_raw(facts.old_value) });
                    let had_notranslate = old_value.is_some_and(|value| {
                        let units = value.to_utf16_string();
                        units
                            .to_utf16()
                            .split(|&unit| unit == u16::from(b' '))
                            .any(|name| name.iter().copied().eq("notranslate".encode_utf16()))
                    });
                    if had_notranslate == has_class(target, "notranslate") {
                        return;
                    }
                }
                let document = target.document();
                if (is_named(&ak::fly_string_raw!("style")) || is_named(&ak::fly_string_raw!("hidden")))
                    && (Some(target) == document_element(document) || Some(target) == body_element(document))
                {
                    return;
                }
            }
            MutationRecordType::CharacterData => {
                // Text the page changed is the page's own again, and is translated again.
                if is_text(target)
                    && let Some(id) = unique_id_if_named(main_thread, target)
                {
                    self.translated_text.borrow_mut().remove(&id);
                }
            }
            MutationRecordType::ChildList => {}
        }
        // NB: A change that only removes nodes leaves nothing new to translate. But it drops the translation still on its way
        //     for the paragraph it changed, so the paragraph is scanned again, to translate what's left of it.

        self.dirty_nodes.borrow_mut().push(WeakNode::new(target));
        self.schedule_rescan(target.document());
    }

    fn schedule_rescan(&self, document: NodeRef) {
        if self.rescan_scheduled.replace(true) {
            return;
        }
        // SAFETY: The document is live.
        unsafe { web_page_schedule_translation_rescan(document.cell()) };
    }

    fn rescan(&self, main_thread: &mut MainThread<'_>, document: NodeRef) {
        self.rescan_scheduled.set(false);
        let dirty_nodes = core::mem::take(&mut *self.dirty_nodes.borrow_mut());

        with_rooted_nodes(main_thread, |main_thread, candidates| {
            // Each changed node's container is scanned again, once, however many of its nodes changed.
            let mut title_changed = false;
            let mut candidate_set = HashSet::new();
            for node in dirty_nodes.iter().filter_map(WeakNode::get) {
                if !node.is_connected() || node.document() != document {
                    continue;
                }
                if title_element(document).is_some_and(|title| title.is_inclusive_ancestor_of(node)) {
                    title_changed = true;
                    continue;
                }

                // A node in an excluded element isn't translated, so nothing is scanned for it.
                if self.is_in_excluded_element(main_thread, node) {
                    continue;
                }

                let mut container = Some(node);
                while let Some(current) = container {
                    if current.is_shadow_root() || Some(current) == document_element(document) {
                        break;
                    }
                    if current.is_element() && self.role_of(main_thread, current) == NodeRole::Container {
                        break;
                    }
                    container = current.parent();
                }
                if let Some(container) = container
                    && candidate_set.insert(core::ptr::from_ref(container.cell()).addr())
                {
                    candidates.push(container);
                }
            }

            // A container inside another that's scanned again is scanned with it.
            let containers: Vec<usize> = (0..candidates.len())
                .filter(|&index| {
                    !candidates
                        .get(index)
                        .ancestors()
                        .any(|ancestor| candidate_set.contains(&core::ptr::from_ref(ancestor.cell()).addr()))
                })
                .collect();

            if title_changed {
                self.scan_title(main_thread, document);
            }
            for index in containers {
                let container = candidates.get(index);
                self.forget_units_within(container);
                self.scan_container(main_thread, container);
            }
        });
    }

    fn forget_units_within(&self, container: NodeRef) {
        // A unit in flight is checked when its translation comes back, so it's kept.
        self.units.borrow_mut().retain(|_, unit| {
            unit.in_flight
                || !unit
                    .subject()
                    .is_some_and(|node| container.is_inclusive_ancestor_of(node))
        });
    }

    fn is_settled(&self) -> bool {
        self.units.borrow().is_empty() && !self.rescan_scheduled.get()
    }
}

fn primary_subtag(language: Utf16StringUnits<'_>) -> Utf16StringUnits<'_> {
    let length = (0..language.len())
        .find(|&index| matches!(language.code_unit_at(index), 0x2D | 0x5F))
        .unwrap_or(language.len());
    crate::dom::strings::units_slice(language, 0, length)
}

fn is_same_language(a: Utf16StringUnits<'_>, b: Utf16StringUnits<'_>) -> bool {
    equals_ignoring_ascii_case(primary_subtag(a), primary_subtag(b))
}

fn navigable_viewport_rect(document: NodeRef) -> Option<CssPixelRect> {
    let mut rect = FfiCssPixelRect::default();
    // SAFETY: The document is live.
    unsafe { web_page_translation_viewport_rect(document.cell(), &mut rect) }.then(|| rect.into())
}

/// Builds the paragraphs of one container. Each paragraph spans a run of the container's children that flow inline.
struct ParagraphBuilder<'a> {
    translator: &'a DocumentTranslator,
    container: NodeRef,
    unit_id: Option<u64>,
    open_elements: Vec<usize>,
    /// The last token inside the container, under the key None, and inside each of its inline elements.
    last_token_inside: HashMap<Option<usize>, u32>,
    anchored_awaiting_text: Vec<usize>,
    trailing_anchored_count: usize,
}

impl<'a> ParagraphBuilder<'a> {
    fn new(translator: &'a DocumentTranslator, container: NodeRef) -> Self {
        Self {
            translator,
            container,
            unit_id: None,
            open_elements: Vec::new(),
            last_token_inside: HashMap::new(),
            anchored_awaiting_text: Vec::new(),
            trailing_anchored_count: 0,
        }
    }

    fn with_unit<R>(&self, steps: impl FnOnce(&mut Unit) -> R) -> R {
        self.translator
            .with_unit(self.unit_id.expect("a paragraph is open"), steps)
    }

    /// Adds a child of the container that flows inline: text, an inline element, or a node anchored among them.
    fn add_child(&mut self, main_thread: &mut MainThread<'_>, child: NodeRef, role: NodeRole) {
        if role == NodeRole::Anchored {
            // A node before the paragraph's first text isn't part of the paragraph.
            if self.unit_id.is_none() {
                self.translator.scan_anchored(main_thread, child);
                return;
            }
            self.with_unit(|unit| unit.range.push(member(Some(child))));
            self.add_anchored(main_thread, child);
            self.trailing_anchored_count += 1;
            return;
        }
        if self.unit_id.is_none() {
            self.unit_id = Some(self.translator.create_unit(child.document(), UnitKind::Paragraph));
        }
        self.with_unit(|unit| unit.range.push(member(Some(child))));
        self.trailing_anchored_count = 0;
        self.add_node(main_thread, child, role);
    }

    fn finish(&mut self) {
        let trailing_anchored_count = core::mem::take(&mut self.trailing_anchored_count);
        self.open_elements.clear();
        self.last_token_inside.clear();
        self.anchored_awaiting_text.clear();
        let Some(id) = self.unit_id.take() else {
            return;
        };

        // A paragraph ends at its last text: The nodes after it stay where they are.
        let range = self.translator.with_unit(id, |unit| {
            for _ in 0..trailing_anchored_count {
                unit.range.pop();
                unit.nodes.pop();
                unit.anchored_nodes.pop();
            }
            let has_new_text = unit
                .runs
                .iter()
                .any(|run| !run.keep_as_is && has_translatable_text(run.text.as_units()));
            has_new_text.then(|| unit.range.iter().map(|node| member(node_of(node))).collect::<Vec<_>>())
        });

        // A paragraph whose translation is on its way isn't sent again. If the page changed it, the translation is
        // dropped as it comes back, and the paragraph is scanned again then.
        if range.is_none_or(|range| self.translator.is_paragraph_in_flight(&range)) {
            self.translator.units.borrow_mut().remove(&id);
            return;
        }
        self.translator.with_unit(id, |unit| {
            for index in 0..unit.anchored_nodes.len() {
                let anchored = &unit.anchored_nodes[index];
                let following_token = first_token_inside(unit, node_of(&anchored.owner), anchored.following_token);
                unit.anchored_nodes[index].following_token = following_token;
            }
            unit.container = member(Some(self.container));
        });
    }

    fn current_owner(&self) -> (Option<usize>, NodeMember) {
        let index = self.open_elements.last().copied();
        let owner = index.and_then(|index| self.with_unit(|unit| node_of(&unit.inline_elements[index])));
        (index, member(owner))
    }

    fn add_node(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef, role: NodeRole) {
        self.with_unit(|unit| unit.nodes.push(member(Some(node))));

        if is_text(node) {
            // Text the translator wrote goes along for context, but isn't translated again.
            let is_translated = self.translator.is_translated_text(main_thread, node);
            let text = text_to_send(main_thread, node);
            let (owner_index, owner) = self.current_owner();
            let original_text = text_data(main_thread, node);
            self.add_piece(
                Piece {
                    node: member(Some(node)),
                    owner,
                    owner_index,
                    original_text,
                    keep_as_is: is_translated,
                },
                text,
            );
            return;
        }

        self.translator.scan_attributes(main_thread, node);
        if role == NodeRole::Kept {
            let text = text_content(main_thread, node).unwrap_or_default();
            let (owner_index, owner) = self.current_owner();
            self.add_piece(
                Piece {
                    node: member(Some(node)),
                    owner,
                    owner_index,
                    original_text: ak::Utf16String::default(),
                    keep_as_is: true,
                },
                text,
            );
            return;
        }

        let parent = self.open_elements.last().copied();
        let index = self.with_unit(|unit| {
            unit.inline_elements.push(member(Some(node)));
            unit.inline_element_parents.push(parent);
            unit.inline_elements.len() - 1
        });
        self.open_elements.push(index);
        let mut next = node.first_child();
        while let Some(child) = next {
            let child_role = self.translator.role_of(main_thread, child);
            if child_role == NodeRole::Anchored {
                self.add_anchored(main_thread, child);
            } else {
                self.add_node(main_thread, child, child_role);
            }
            next = child.next_sibling();
        }
        self.open_elements.pop();
    }

    fn add_piece(&mut self, piece: Piece, text: ak::Utf16String) {
        let starts_with_space = !text.is_empty() && is_ascii_space(text.as_units().code_unit_at(0));
        let keep_as_is = piece.keep_as_is;
        let awaiting = core::mem::take(&mut self.anchored_awaiting_text);
        let token = self.with_unit(|unit| {
            for index in awaiting {
                unit.anchored_nodes[index].space_after = starts_with_space;
            }
            unit.pieces.push(piece);
            let token = unit.pieces.len() as u32;
            unit.runs.push(Run {
                text,
                token,
                keep_as_is,
            });
            token
        });
        // The token is inside the container, and inside every inline element open around it.
        self.last_token_inside.insert(None, token);
        for &index in &self.open_elements {
            self.last_token_inside.insert(Some(index), token);
        }
    }

    fn add_anchored(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef) {
        self.translator.scan_anchored(main_thread, node);
        let (owner_index, owner) = self.current_owner();
        let preceding_token = self.last_token_inside.get(&owner_index).copied().unwrap_or(0);
        let index = self.with_unit(|unit| {
            unit.nodes.push(member(Some(node)));
            let space_before = unit.runs.last().is_some_and(|run| {
                !run.text.is_empty()
                    && is_ascii_space(run.text.as_units().code_unit_at(run.text.length_in_code_units() - 1))
            });
            // NB: The following token is found once every token is known; until then, this is the number of tokens so far.
            unit.anchored_nodes.push(AnchoredNode {
                node: member(Some(node)),
                owner,
                owner_index,
                preceding_token,
                following_token: unit.pieces.len() as u32,
                space_before,
                space_after: false,
            });
            unit.anchored_nodes.len() - 1
        });
        self.anchored_awaiting_text.push(index);
    }
}

/// The first token after the given one whose text is inside the owner; 0 if there's none.
fn first_token_inside(unit: &Unit, owner: Option<NodeRef>, after_token: u32) -> u32 {
    (after_token as usize..unit.pieces.len())
        .find(|&index| {
            owner.is_none_or(|owner| node_of(&unit.pieces[index].node).is_some_and(|node| owner.is_ancestor_of(node)))
        })
        .map_or(0, |index| index as u32 + 1)
}

/// Has the translator of `document` hear of a mutation of `target`; the translator's own mutations never get here.
pub(crate) fn did_mutate(main_thread: &mut MainThread<'_>, target: NodeRef, facts: &MutationRecordFacts) {
    if let Some(translator) = translator(target.document()) {
        translator.did_mutate(main_thread, target, facts);
    }
}

/// Starts translating `document` from the language `source` to `target`, which are UTF-8 strings.
/// Returns whether it started, rather than having been started already.
///
/// # Safety
///
/// The document must be live, the strings valid UTF-8, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_start(
    document: &NodeCell,
    source: ak::Span<'_, u8>,
    target: ak::Span<'_, u8>,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: Guaranteed by the caller.
    let (source, target) = unsafe {
        (
            str::from_utf8_unchecked(source.as_slice()),
            str::from_utf8_unchecked(target.as_slice()),
        )
    };
    let field = &ensure_rare_extras(&mut main_thread, document)
        .ensure_rarer()
        .document_translator
        .0;
    let translator = field.take().unwrap_or_default();
    field.set(Some(translator.clone()));
    translator.start(&mut main_thread, document, source, target)
}

/// Forgets the translator of `document`.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_forget(document: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    if let Some(rarer) = rare_extras(document).and_then(|extras| extras.rarer()) {
        drop(rarer.document_translator.0.take());
    }
}

/// Whether `document` has a translator.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_has_translator(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    translator(document).is_some()
}

/// The unit of the started translator of `document` that should be translated next, if any is waiting, and how urgent
/// it is; lower is more urgent.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_next_candidate(
    document: &NodeCell,
    unit_id: &mut u64,
    priority: &mut u64,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let Some((id, unit_priority)) = translator(document)
        .filter(|translator| translator.is_started())
        .and_then(|translator| translator.next_candidate(&mut main_thread, document))
    else {
        return false;
    };
    (*unit_id, *priority) = (id, unit_priority);
    true
}

/// Hands over the unit of the translator of `document`, which is then in flight until its translation comes back: calls
/// `append_run` with `runs` and each run's text, its token, and whether it's kept as it is.
///
/// # Safety
///
/// The document must be live and have a translator with the unit, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_take_unit(
    document: &NodeCell,
    unit_id: u64,
    runs: *mut c_void,
    append_run: unsafe extern "C" fn(runs: *mut c_void, text: usize, token: u32, keep_as_is: bool),
) {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    let translator = translator(document).expect("the document has a translator");
    for run in translator.take_unit_for_translation(unit_id) {
        // SAFETY: The callback copies the string, which lives for the call.
        unsafe { append_run(runs, run.text.raw_identity(), run.token, run.keep_as_is) };
    }
}

/// Puts the translation of the unit back into `document`; `runs` is none if the translator couldn't translate it.
///
/// # Safety
///
/// The document must be live, the runs' texts live strings, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_did_translate(
    document: &NodeCell,
    unit_id: u64,
    has_runs: bool,
    runs: ak::Span<'_, FfiTranslationRun>,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let Some(translator) = translator(document) else {
        return;
    };
    let runs = has_runs.then(|| {
        runs.as_slice()
            .iter()
            .map(|run| Run {
                // SAFETY: The string is live for the call.
                text: unsafe { BorrowedString::from_raw(run.text) }.to_utf16_string(),
                token: run.token,
                keep_as_is: run.keep_as_is,
            })
            .collect()
    });
    translator.did_translate(&mut main_thread, document, unit_id, runs);
}

/// Whether `document` has no translator, or one with nothing waiting to be translated or in flight.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_is_settled(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, document) = unsafe { main_thread_and_node(document) };
    translator(document).is_none_or(|translator| translator.is_settled())
}

/// Scans the containers of the nodes the page changed in `document` again, if it still has a translator, which it
/// returns whether it has.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_rescan(document: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let Some(translator) = translator(document) else {
        return false;
    };
    translator.rescan(&mut main_thread, document);
    true
}

/// The text of `body` for working out which language its page is in, as the raw word of a string that passes to the
/// caller.
///
/// # Safety
///
/// The body must be a live element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_translation_language_sample_text(body: &NodeCell) -> usize {
    // Enough text to tell its language by, but no more.
    const MAXIMUM_SAMPLE_LENGTH: usize = 4096;

    // SAFETY: Guaranteed by the caller.
    let (main_thread, body) = unsafe { main_thread_and_node(body) };
    let mut text: Vec<u16> = Vec::new();
    for_each_in_subtree(body, |node| {
        if text.len() >= MAXIMUM_SAMPLE_LENGTH {
            return Walk::Break;
        }
        if node.is_element() {
            let skipped = local_name(&node).is_some_and(|name| {
                ["script", "style", "template", "noscript"]
                    .iter()
                    .any(|candidate| units_equal_ascii(name, candidate))
            });
            return if skipped { Walk::SkipChildren } else { Walk::Continue };
        }
        if is_text(node) {
            crate::dom::strings::push_units(&mut text, node.read(&main_thread).data().units());
            text.push(u16::from(b' '));
        }
        Walk::Continue
    });
    text.truncate(MAXIMUM_SAMPLE_LENGTH);
    ak::Utf16String::from_utf16(&text).into_raw()
}
