/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Text directives: their parsing from the fragment directive of a URL, and finding the ranges of a document they
//! indicate.
//! https://wicg.github.io/scroll-to-text-fragment/#text-directives

use core::cell::RefCell;
use core::ffi::c_void;
use std::collections::HashMap;

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use crate::css::css_enums::{keyword, visibility, white_space_collapse};
use crate::css::display::FfiDisplay;
use crate::css::style::tree::StyleNodeID;
use crate::dom::attributes::HTML_NAMESPACE;
use crate::dom::element::Element;
use crate::dom::html_serialization::serializes_as_void;
use crate::dom::node::Node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name::XML_NAMESPACE;
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::dom::strings::units_equal_ascii;
use crate::html::presentational_hints::{attribute, equals_ignoring_case, has_attribute};
use crate::layout::node_data::{NodeKind, NodeSlotId};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!();

/// A text directive, with its terms as UTF-16 code units.
/// https://wicg.github.io/scroll-to-text-fragment/#text-directive
#[derive(Clone, Default)]
pub(super) struct TextDirective {
    pub(super) prefix: Option<Vec<u16>>,
    pub(super) start: Vec<u16>,
    pub(super) end: Option<Vec<u16>>,
    pub(super) suffix: Option<Vec<u16>>,
}

/// A text directive, with the terms as the ASCII strings they are in the fragment directive, before percent-decoding.
struct TextDirectiveTerms<'a> {
    prefix: Option<&'a [u8]>,
    start: &'a [u8],
    end: Option<&'a [u8]>,
    suffix: Option<&'a [u8]>,
}

/// The items of `string` strictly split on `separator`, as AK's split_view() with SplitBehavior::KeepEmpty gives them,
/// which is no items for the empty string.
pub(super) fn split_keeping_empty(string: &[u8], separator: u8) -> Vec<&[u8]> {
    match string.is_empty() {
        true => Vec::new(),
        false => string.split(|&byte| byte == separator).collect(),
    }
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
fn percent_decode_a_text_directive_term(term: &[u8]) -> Vec<u16> {
    // 1. If term is null, return null.
    // NB: The callers only pass terms that are not null.

    // 2. Assert: term is an ASCII string.
    assert!(term.is_ascii());

    // 3. Let decoded bytes be the result of percent-decoding term.
    let decoded_bytes = liburl_rust::url::percent_decode_bytes(term);

    // 4. Return the result of running UTF-8 decode without BOM on decoded bytes.
    String::from_utf8_lossy(&decoded_bytes).encode_utf16().collect()
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
fn parse_a_text_directive(text_directive_value: &[u8]) -> Option<TextDirectiveTerms<'_>> {
    // 1. Let prefix, suffix, start, end, each be null.
    let mut prefix = None;
    let mut suffix = None;

    // 2. Assert: text directive value is an ASCII string with no code points in the fragment percent-encode set and no
    //    instances of U+0026 (&).
    assert!(text_directive_value.is_ascii());
    assert!(!text_directive_value.contains(&b'&'));

    // 3. Let tokens be a list of strings that result from strictly splitting text directive value on U+002C (,).
    let mut tokens = split_keeping_empty(text_directive_value, b',');

    // 4. If tokens has size less than 1 or greater than 4, return null.
    if tokens.is_empty() || tokens.len() > 4 {
        return None;
    }

    // 5. If the first item of tokens ends with U+002D (-):
    if tokens[0].ends_with(b"-") {
        // 1. Set prefix to the substring of tokens[0] from 0 with length tokens[0]'s length - 1.
        let token = tokens[0];
        let term = &token[..token.len() - 1];
        prefix = Some(term);

        // 2. Remove the first item of tokens.
        tokens.remove(0);

        // 3. If prefix is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term. It is only invalid as the first
        //         or last code point of a token.
        if term.is_empty() || term.starts_with(b"-") {
            return None;
        }

        // 4. If tokens is empty, return null.
        if tokens.is_empty() {
            return None;
        }
    }

    // 6. If the last item of tokens starts with U+002D (-):
    if let Some(token) = tokens.pop_if(|token| token.starts_with(b"-")) {
        // 1. Set suffix to the substring of the last item of tokens from 1 to the end of the string.
        // 2. Remove the last item of tokens.
        let term = &token[1..];
        suffix = Some(term);

        // 3. If suffix is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term. It is only invalid as the first
        //         or last code point of a token.
        if term.is_empty() || term.ends_with(b"-") {
            return None;
        }

        // 4. If tokens is empty, return null.
        if tokens.is_empty() {
            return None;
        }
    }

    // 7. If tokens has size greater than 2, return null.
    if tokens.len() > 2 {
        return None;
    }

    // 8. Assert: tokens has size 1 or 2.
    assert!(tokens.len() == 1 || tokens.len() == 2);

    // 9. Set start to the first item in tokens.
    // 10. Remove the first item in tokens.
    let start = tokens.remove(0);

    // 11. If start is the empty string or contains any instances of U+002D (-), return null.
    // INTEROP: Current WPT coverage and other engines allow U+002D inside a term.
    if start.is_empty() {
        return None;
    }

    // 12. If tokens is not empty:
    let mut end = None;
    if let Some(&token) = tokens.first() {
        // 1. Set end to the first item in tokens.
        end = Some(token);

        // 2. If end is the empty string or contains any instances of U+002D (-), return null.
        // AD-HOC: Current WPT coverage and other engines allow U+002D inside a term.
        if token.is_empty() {
            return None;
        }
    }

    // 13. Return a new text directive, with
    //       prefix: The percent-decoding of prefix
    //       start: The percent-decoding of start
    //       end: The percent-decoding of end
    //       suffix: The percent-decoding of suffix
    // NB: The caller percent-decodes the terms.
    Some(TextDirectiveTerms {
        prefix,
        start,
        end,
        suffix,
    })
}

/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
fn parse_the_fragment_directive(fragment_directive: &[u8]) -> Vec<TextDirective> {
    // AD-HOC: A fragment directive extracted from a URL is always ASCII. Session history may be restored from an
    //         untrusted serialized representation, so reject invalid restored values before parse_a_text_directive()
    //         reaches its specification assertion.
    if !fragment_directive.is_ascii() {
        return Vec::new();
    }

    // 1. Let directives be the result of strictly splitting fragment directive on U+0026 (&).
    let directives = split_keeping_empty(fragment_directive, b'&');

    // 2. Let output be an initially empty list of text directives.
    let mut output = Vec::new();

    // 3. For each string directive in directives:
    for directive in directives {
        // 1. If directive does not start with "text=", then continue.
        let Some(text_directive_value) = directive.strip_prefix(b"text=") else {
            continue;
        };

        // 2. Let text directive value be the code point substring from 5 to the end of directive.
        //    Note: this may be the empty string.
        // 3. Let parsed text directive be the result of parsing text directive value.
        // 4. If parsed text directive is non-null, append it to output.
        if let Some(terms) = parse_a_text_directive(text_directive_value) {
            output.push(TextDirective {
                prefix: terms.prefix.map(percent_decode_a_text_directive_term),
                start: percent_decode_a_text_directive_term(terms.start),
                end: terms.end.map(percent_decode_a_text_directive_term),
                suffix: terms.suffix.map(percent_decode_a_text_directive_term),
            });
        }
    }

    // 4. Return output.
    output
}

/// Appends `units` to `output`.
pub(super) fn push_units(output: &mut Vec<u16>, units: Utf16StringUnits<'_>) {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            output.extend(units.iter().map(|&unit| u16::from(unit)));
        }
        Utf16StringUnits::Utf16(units) => output.extend_from_slice(units),
    }
}

/// The code point at `offset` in `text`, as AK's Utf16View::code_point_at() reads it: an unpaired surrogate is its own
/// code point.
pub(super) fn code_point_at(text: &[u16], offset: usize) -> u32 {
    let unit = u32::from(text[offset]);
    if (0xd800..0xdc00).contains(&unit)
        && let Some(&next) = text.get(offset + 1)
        && (0xdc00..0xe000).contains(&next)
    {
        return 0x10000 + ((unit - 0xd800) << 10) + (u32::from(next) - 0xdc00);
    }
    unit
}

/// Whether `code_point` has the White_Space property.
pub(super) fn has_white_space_property(code_point: u32) -> bool {
    char::from_u32(code_point).is_some_and(char::is_whitespace)
}

// --- The rendered text of a document that text directives search ---

/// A Text node whose rendered text a block holds, from `start_offset` in the block's text on.
#[derive(Clone, Copy)]
pub(super) struct Segment {
    pub(super) node: NodeRef,
    pub(super) start_offset: usize,
}

/// The rendered text of one textNodeList, the Text nodes it renders, and the DOM offsets that produced each of its
/// UTF-16 code units.
pub(super) struct Block {
    pub(super) text: Vec<u16>,
    pub(super) segments: Vec<Segment>,
    pub(super) offset_mapping: Vec<(usize, usize)>,
}

/// The rendered text of a document, as blocks in document order, and the language of its nodes where none of their
/// ancestors says.
///
/// NB: It holds nodes of the document as NodeRefs, for as long as nothing changes the DOM.
pub(super) struct SearchableText {
    pub(super) blocks: Vec<Block>,
    document_language: Vec<u16>,
    /// The locale of each node a word boundary was looked for at, by node, as Element::lang() caches the language.
    locales: RefCell<HashMap<NodePointer, Vec<u16>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Searchability {
    Searchable,
    Revealable,
}

/// What the walk of the document finds, in document order, which the blocks are built from once the rendered text of
/// the Text nodes it finds is in hand.
enum CollectedItem {
    /// A visible text node, whose parent element's 'white-space-collapse' is `white_space_collapse`, which renders the
    /// rows in `rows` of the rows the walk asks the rendered text of, or its data where it is revealable hidden content
    /// without rows.
    Text {
        node: NodeRef,
        white_space_collapse: u8,
        rows: core::ops::Range<usize>,
    },
    LineBreak,
    EndOfTextNodeList,
}

/// The parent of `node` if it is an element, or the host of its parent if that is a shadow root.
fn parent_or_shadow_host_element(node: Node<'_>) -> Option<Element<'_>> {
    let parent = node.parent()?;
    if parent.is_shadow_root() {
        return parent.host()?.as_element();
    }
    parent.as_element()
}

/// The parent of `node`, or the host of `node` if it is a shadow root.
fn parent_or_shadow_host(node: Node<'_>) -> Option<Node<'_>> {
    match node.is_shadow_root() {
        true => node.host(),
        false => node.parent(),
    }
}

/// https://dom.spec.whatwg.org/#concept-shadow-including-descendant
fn is_shadow_including_descendant_of(node: Node<'_>, ancestor: Node<'_>) -> bool {
    let mut current = node;
    while let Some(parent) = parent_or_shadow_host(current) {
        if parent == ancestor {
            return true;
        }
        current = parent;
    }
    false
}

fn is_in_namespace(element: Element<'_>, namespace: &str) -> bool {
    element
        .namespace()
        .is_some_and(|element_namespace| units_equal_ascii(element_namespace.units(), namespace))
}

fn local_name_is(element: Element<'_>, local_name: &str) -> bool {
    units_equal_ascii(element.local_name().units(), local_name)
}

/// The computed 'display' of `element`, where it has a style.
fn display(element: Element<'_>) -> Option<FfiDisplay> {
    element.installed_style().map(|style| style.computed_values().display())
}

/// https://wicg.github.io/scroll-to-text-fragment/#has-block-level-display
fn has_block_level_display(element: Element<'_>) -> bool {
    // A node has block-level display if it is an element and the computed value of its 'display' property is any of
    // 'block', 'table', 'flow-root', 'grid', 'flex', 'list-item'.
    let Some(display) = display(element) else {
        return false;
    };
    [
        keyword::BLOCK,
        keyword::TABLE,
        keyword::FLOW_ROOT,
        keyword::GRID,
        keyword::FLEX,
        keyword::LIST_ITEM,
    ]
    .into_iter()
    .any(|value| FfiDisplay::from_single_keyword(value) == Some(display))
}

fn is_hidden_until_found(element: Element<'_>) -> bool {
    element.node().class_id().is_a(NodeClassId::HTMLElement)
        && attribute(element, "hidden").is_some_and(|hidden| equals_ignoring_case(hidden.units(), "until-found"))
}

/// https://wicg.github.io/scroll-to-text-fragment/#search-invisible
fn is_search_invisible(element: Element<'_>) -> bool {
    // A node is search invisible if it is an element in the HTML namespace and meets any of the following conditions:
    if !is_in_namespace(element, HTML_NAMESPACE) {
        return false;
    }

    // 1. The computed value of its 'display' property is 'none'.
    if display(element).is_some_and(|display| display.is_none()) && !is_hidden_until_found(element) {
        return true;
    }

    // 2. If the node serializes as void.
    if serializes_as_void(NodeRef::from(element.node())) {
        return true;
    }

    // 3. Is any of the following types: HTMLIFrameElement, HTMLImageElement, HTMLMeterElement, HTMLObjectElement,
    //    HTMLProgressElement, HTMLStyleElement, HTMLScriptElement, HTMLVideoElement, HTMLAudioElement.
    if [
        "iframe", "img", "meter", "object", "progress", "style", "script", "video", "audio",
    ]
    .into_iter()
    .any(|local_name| local_name_is(element, local_name))
    {
        return true;
    }

    // 4. Is a select element whose multiple content attribute is absent.
    local_name_is(element, "select") && !has_attribute(element, "multiple")
}

/// https://wicg.github.io/scroll-to-text-fragment/#non-searchable-subtree
fn is_part_of_a_non_searchable_subtree(text: Node<'_>) -> Option<Searchability> {
    // A node is part of a non-searchable subtree if it is or has a shadow-including ancestor that is search invisible.
    let mut is_revealable = false;
    let mut ancestor = parent_or_shadow_host_element(text);
    while let Some(element) = ancestor {
        if is_hidden_until_found(element) {
            is_revealable = true;
        }
        if element.node().class_id() == NodeClassId::HTMLDetailsElement && !has_attribute(element, "open") {
            is_revealable = true;
        }
        if is_search_invisible(element) && !is_hidden_until_found(element) {
            return None;
        }
        ancestor = parent_or_shadow_host_element(element.node());
    }
    Some(match is_revealable {
        true => Searchability::Revealable,
        false => Searchability::Searchable,
    })
}

/// https://wicg.github.io/scroll-to-text-fragment/#nearest-block-ancestor
fn nearest_block_ancestor<'a>(node: Node<'a>, document_element: Option<Node<'a>>) -> Node<'a> {
    // 1. Let curNode be node.
    let mut cur_node = Some(node);

    // 2. While curNode is non-null
    while let Some(current) = cur_node {
        // 1. If curNode is not a Text node and it has block-level display then return curNode.
        if let Some(element) = current.as_element()
            && has_block_level_display(element)
        {
            return current;
        }

        // 2. Otherwise, set curNode to curNode's parent.
        cur_node = current.parent();
    }

    // 3. Return node's node document's document element.
    document_element.expect("a document with a visible text node has a document element")
}

/// The rows of the layout of a document that render its Text nodes and br elements.
struct RenderedRows {
    /// The rows the Text nodes are bound to, by the style node of the Text node each renders.
    text_rows: HashMap<StyleNodeID, SmallVec<[NodeSlotId; 1]>>,
    /// The style nodes of the br elements that have rows, sorted.
    line_breaks: Vec<StyleNodeID>,
}

/// The rows of the layout of `host`'s document that render its Text nodes and br elements, or none where the document
/// has no viewport.
fn rendered_rows(host: &DocumentHost, read: &BegunRead) -> Option<RenderedRows> {
    host.ask(read, |state| {
        let arena: &crate::layout::LayoutNodeArena = state.arena_mut();
        let viewport = arena.bound_viewport_row();
        if viewport.is_invalid() || !arena.paintable_row_is_populated(viewport) {
            return None;
        }
        let mut text_rows: HashMap<StyleNodeID, SmallVec<[NodeSlotId; 1]>> = HashMap::new();
        let mut line_breaks = Vec::new();
        arena.for_each_node_in_layout_subtree_in_pre_order(viewport, |row| {
            let kind = arena.data(row).kind.get();
            if kind != NodeKind::TextNode && kind != NodeKind::BreakNode {
                return;
            }
            let Some(style_node) = arena.dom_node_style_node(row) else {
                return;
            };
            match kind {
                // NB: The row the Text node is bound to renders all of its text, including the slice that a
                //     ::first-letter row renders, so the text of the node's other rows is not read again.
                NodeKind::TextNode if arena.bound_row(style_node) == row => {
                    text_rows.entry(style_node).or_default().push(row);
                }
                NodeKind::TextNode => {}
                _ => line_breaks.push(style_node),
            }
        });
        line_breaks.sort_unstable();
        Some(RenderedRows { text_rows, line_breaks })
    })
}

/// Builds the blocks of a SearchableText from the items the walk of the document collected.
#[derive(Default)]
struct BlockBuilder {
    blocks: Vec<Block>,
    text: Vec<u16>,
    segments: Vec<Segment>,
    offset_mapping: Vec<(usize, usize)>,
    /// The collapsible white space that renders as one space before the next code unit that is not collapsed, if any
    /// follows in the block: its node and DOM offsets.
    pending_space: Option<(NodeRef, usize, usize)>,
    current_node: Option<NodeRef>,
    expected_dom_offset: usize,
}

impl BlockBuilder {
    fn flush_block(&mut self) {
        if !self.text.is_empty() {
            self.blocks.push(Block {
                text: core::mem::take(&mut self.text),
                segments: core::mem::take(&mut self.segments),
                offset_mapping: core::mem::take(&mut self.offset_mapping),
            });
        }
        self.segments.clear();
        self.offset_mapping.clear();
        self.text.clear();
        self.pending_space = None;
        self.current_node = None;
    }

    fn append_code_unit(&mut self, node: NodeRef, code_unit: u16, dom_start_offset: usize, dom_end_offset: usize) {
        if self.current_node != Some(node) || dom_start_offset != self.expected_dom_offset {
            self.segments.push(Segment {
                node,
                start_offset: self.text.len(),
            });
        }
        self.text.push(code_unit);
        self.offset_mapping.push((dom_start_offset, dom_end_offset));
        self.current_node = Some(node);
        self.expected_dom_offset = dom_end_offset;
    }

    fn append_rendered_code_unit(
        &mut self,
        node: NodeRef,
        mode: u8,
        code_unit: u16,
        dom_start_offset: usize,
        dom_end_offset: usize,
    ) {
        let should_collapse = matches!(
            mode,
            white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
        );
        let preserve_line_break = mode == white_space_collapse::PRESERVE_BREAKS && code_unit == u16::from(b'\n');
        let is_ascii_space = matches!(code_unit, 0x20 | 0x09..=0x0d);
        if should_collapse && is_ascii_space && !preserve_line_break {
            if self.pending_space.is_none() {
                self.pending_space = Some((node, dom_start_offset, dom_end_offset));
            }
            return;
        }

        if let Some((space_node, space_start, space_end)) = self.pending_space.take()
            && !self.segments.is_empty()
        {
            self.append_code_unit(space_node, u16::from(b' '), space_start, space_end);
        }

        self.append_code_unit(node, code_unit, dom_start_offset, dom_end_offset);
    }

    /// A line break separates the words around it as collapsible white space does, and collapses with the white space
    /// next to it. The space it stands for covers no DOM text, at the end of the text before it.
    fn break_line(&mut self) {
        if self.pending_space.is_none()
            && let Some(last) = self.segments.last()
        {
            self.pending_space = Some((last.node, self.expected_dom_offset, self.expected_dom_offset));
        }
    }
}

impl SearchableText {
    /// The rendered text of `document`, whose layout `host` holds and is up to date in `read`, or none where it has no
    /// viewport. `document_language` is the language of a node whose ancestors say none.
    pub(super) fn collect(
        main_thread: &MainThread<'_>,
        document: NodeRef,
        host: &DocumentHost,
        read: &BegunRead,
        document_language: Vec<u16>,
    ) -> Option<Self> {
        let RenderedRows { text_rows, line_breaks } = rendered_rows(host, read)?;
        let document = document.read(main_thread);
        let document_element = document.children().find(|child| child.is_element());

        let style_node = |node: Node<'_>| node.core().style_node_id();

        // https://wicg.github.io/scroll-to-text-fragment/#visible-text-node
        let is_a_visible_text_node = |node: Node<'_>| -> Option<Searchability> {
            // A node is a visible text node if it is a Text node, the computed value of its parent element's
            // 'visibility' property is 'visible', and it is being rendered.
            if !node.class_id().is_a(NodeClassId::Text) {
                return None;
            }

            let searchability = is_part_of_a_non_searchable_subtree(node)?;

            let parent_style = parent_or_shadow_host_element(node).and_then(|parent| parent.installed_style())?;
            if parent_style.computed_values().visibility() != visibility::VISIBLE {
                return None;
            }

            // AD-HOC: Revealable hidden content does not have a layout node yet, so its hidden state supplies the
            //         being-rendered exception. It must still satisfy the visibility check.
            let is_rendered = style_node(node).is_some_and(|id| text_rows.contains_key(&id));
            if !is_rendered && searchability != Searchability::Revealable {
                return None;
            }

            Some(searchability)
        };

        // https://wicg.github.io/scroll-to-text-fragment/#find-a-range-from-a-node-list
        // ISSUE(WICG/scroll-to-text-fragment#98): CharacterData/data is not correct here since that's the text data as
        // it exists in the DOM. This algorithm means to run over the text as rendered (and then convert back to Ranges
        // in the DOM).
        // NB: The walk below collects the rendered text rows of each visible text node, whose rendered text and the DOM
        //     offsets that produced it are asked for once the walk is done.
        let mut nodes = Vec::new();
        collect_shadow_including_descendants(document, &mut nodes);

        let mut items = Vec::new();
        let mut rows = Vec::new();
        let mut collect_text = |node: Node<'_>, items: &mut Vec<CollectedItem>| {
            let parent_style = parent_or_shadow_host_element(node)
                .and_then(|parent| parent.installed_style())
                .expect("a visible text node's parent element has a style");
            let start = rows.len();
            if let Some(node_rows) = style_node(node).and_then(|id| text_rows.get(&id)) {
                rows.extend_from_slice(node_rows);
            }
            items.push(CollectedItem::Text {
                node: NodeRef::from(node),
                white_space_collapse: parent_style.computed_values().white_space_collapse(),
                rows: start..rows.len(),
            });
        };

        // https://wicg.github.io/scroll-to-text-fragment/#find-a-string-in-range
        // NB: This collection pass precomputes the following traversal and textNodeList construction steps for every
        //     searchable block. find_a_string_in_a_range() consumes the resulting blocks and performs the remaining
        //     steps of the algorithm.
        // 1. While searchRange is not collapsed:
        let mut cur_node_index = 0;
        while cur_node_index < nodes.len() {
            // 1. Let curNode be searchRange's start node.
            let cur_node = nodes[cur_node_index];

            // 2. If curNode is part of a non-searchable subtree:
            if let Some(element) = cur_node.as_element()
                && is_search_invisible(element)
            {
                // 1. Set searchRange's start node to the next node, in shadow-including tree order, that isn't a
                //    shadow-including descendant of curNode.
                cur_node_index += 1;
                while cur_node_index < nodes.len() && is_shadow_including_descendant_of(nodes[cur_node_index], cur_node)
                {
                    cur_node_index += 1;
                }

                // 2. Set searchRange's start offset to 0.
                // 3. Continue.
                continue;
            }

            // 3. If curNode is not a visible text node:
            if is_a_visible_text_node(cur_node).is_none() {
                // 1. Set searchRange's start node to the next node, in shadow-including tree order, that is not a
                //    doctype.
                cur_node_index += 1;

                // 2. Set searchRange's start offset to 0.
                // 3. Continue.
                continue;
            }

            // 4. Let blockAncestor be the nearest block ancestor of curNode.
            let block_ancestor = nearest_block_ancestor(cur_node, document_element);

            // 5. Let textNodeList be a list of Text nodes, initially empty.
            // AD-HOC: The collected items represent textNodeList's rendered text and DOM offsets.

            // 6. While curNode is a shadow-including descendant of blockAncestor and the position of the boundary point
            //    (curNode, 0) is not after searchRange's end:
            while cur_node_index < nodes.len()
                && is_shadow_including_descendant_of(nodes[cur_node_index], block_ancestor)
            {
                let node = nodes[cur_node_index];

                // 1. If curNode has block-level display then break.
                if let Some(element) = node.as_element()
                    && has_block_level_display(element)
                {
                    break;
                }

                // AD-HOC: A line break separates the words around it as collapsible white space does, see
                //         BlockBuilder::break_line().
                if node.class_id() == NodeClassId::HTMLBRElement
                    && style_node(node).is_some_and(|id| line_breaks.binary_search(&id).is_ok())
                {
                    items.push(CollectedItem::LineBreak);
                }

                // 2. If curNode is search invisible:
                if let Some(element) = node.as_element()
                    && is_search_invisible(element)
                {
                    // 1. Set curNode to the next node, in shadow-including tree order, that isn't a shadow-including
                    //    descendant of curNode.
                    cur_node_index += 1;
                    while cur_node_index < nodes.len() && is_shadow_including_descendant_of(nodes[cur_node_index], node)
                    {
                        cur_node_index += 1;
                    }

                    // 2. Continue.
                    continue;
                }

                // 3. If curNode is a visible text node then append it to textNodeList.
                if is_a_visible_text_node(node).is_some() {
                    collect_text(node, &mut items);
                }

                // 4. Set curNode to the next node in shadow-including tree order.
                cur_node_index += 1;
            }

            // 7. Run the find a range from a node list steps given query, searchRange, textNodeList, wordStartBounded,
            //    wordEndBounded and matchMustBeAtBeginning as input. If the resulting range is not null, then return
            //    it.
            // AD-HOC: Store textNodeList in the blocks. find_a_string_in_a_range() performs this step when it consumes
            //         them.
            items.push(CollectedItem::EndOfTextNodeList);

            // AD-HOC: Steps 8 through 12 are performed by find_a_string_in_a_range(), after it searches the precomputed
            //         textNodeList.
        }

        // NB: One read of the render state answers the rendered text of every row that the walk collected, which the
        //     builder takes in one row at a time.
        let blocks = host.ask(read, |state| {
            let arena = state.arena_mut();
            let mut builder = BlockBuilder::default();
            for item in items {
                match item {
                    CollectedItem::LineBreak => builder.break_line(),
                    CollectedItem::EndOfTextNodeList => builder.flush_block(),
                    CollectedItem::Text {
                        node,
                        white_space_collapse,
                        rows: node_rows,
                    } => {
                        if node_rows.is_empty() {
                            let data = node.read(main_thread).data().units();
                            let mut units = Vec::with_capacity(data.len());
                            push_units(&mut units, data);
                            for (offset, &unit) in units.iter().enumerate() {
                                builder.append_rendered_code_unit(node, white_space_collapse, unit, offset, offset + 1);
                            }
                            continue;
                        }
                        for &row in &rows[node_rows] {
                            let (text, offset_mapping) =
                                crate::layout::text_queries::rendered_text_with_dom_offsets(arena, row);
                            assert_eq!(offset_mapping.len(), text.len());
                            for (unit, (dom_start_offset, dom_end_offset)) in text.into_iter().zip(offset_mapping) {
                                builder.append_rendered_code_unit(
                                    node,
                                    white_space_collapse,
                                    unit,
                                    dom_start_offset,
                                    dom_end_offset,
                                );
                            }
                        }
                    }
                }
            }
            builder.blocks
        });

        Some(Self {
            blocks,
            document_language,
            locales: RefCell::default(),
        })
    }

    /// The boundary point at `offset` in `block`'s text, where its node is connected.
    pub(super) fn boundary_point_at_offset(
        &self,
        main_thread: &MainThread<'_>,
        block: &Block,
        offset: usize,
        is_end: bool,
    ) -> Option<(NodeRef, u32)> {
        if block.segments.is_empty() || block.offset_mapping.is_empty() || offset > block.offset_mapping.len() {
            return None;
        }

        let mapping_index = match is_end && offset > 0 {
            true => offset - 1,
            false => offset.min(block.offset_mapping.len() - 1),
        };
        let (dom_start_offset, dom_end_offset) = block.offset_mapping[mapping_index];
        let segment_index = block
            .segments
            .partition_point(|segment| segment.start_offset <= mapping_index)
            .max(1);
        let node = block.segments[segment_index - 1].node;

        let dom_offset = match is_end {
            true if offset > 0 => dom_end_offset,
            true => dom_start_offset,
            false if offset < block.offset_mapping.len() => dom_start_offset,
            false => dom_end_offset,
        };
        let node_handle = node.read(main_thread);
        if !node_handle.core().is_connected() || dom_offset > node_handle.length() {
            return None;
        }
        Some((node, u32::try_from(dom_offset).ok()?))
    }

    /// The language of the boundary point's node, as the locale of a word boundary there.
    pub(super) fn locale_of_node(&self, main_thread: &MainThread<'_>, node: NodeRef) -> Vec<u16> {
        if let Some(locale) = self.locales.borrow().get(&node.pointer()) {
            return locale.clone();
        }
        let locale = match parent_or_shadow_host_element(node.read(main_thread)) {
            Some(element) => language(element, &self.document_language),
            None => Vec::new(),
        };
        self.locales.borrow_mut().insert(node.pointer(), locale.clone());
        locale
    }
}

/// Appends the shadow-including descendants of `node` to `nodes`, in shadow-including tree order.
fn collect_shadow_including_descendants<'a>(node: Node<'a>, nodes: &mut Vec<Node<'a>>) {
    // NB: The walk recurses, as DOM::Node::for_each_shadow_including_descendant() does.
    if let Some(shadow_root) = node.as_element().and_then(Element::shadow_root) {
        nodes.push(shadow_root);
        collect_shadow_including_descendants(shadow_root, nodes);
    }
    for child in node.children() {
        nodes.push(child);
        collect_shadow_including_descendants(child, nodes);
    }
}

/// The language of `element`, where `document_language` is the language of an element none of whose ancestors says
/// one, or the empty string where the language is unknown.
/// https://html.spec.whatwg.org/multipage/dom.html#language
fn language(element: Element<'_>, document_language: &[u16]) -> Vec<u16> {
    let mut current = element;
    loop {
        // 1. If the node is an element that has a lang attribute in the XML namespace set
        //      Use the value of that attribute.
        let attribute_named_lang = |in_xml_namespace: bool| {
            current.attributes().iter().find(|attribute| {
                let name = attribute.name();
                units_equal_ascii(name.local_name().units(), "lang")
                    && match in_xml_namespace {
                        true => name
                            .namespace()
                            .is_some_and(|namespace| units_equal_ascii(namespace.units(), XML_NAMESPACE)),
                        false => name.namespace().is_none(),
                    }
            })
        };
        if let Some(lang) = attribute_named_lang(true) {
            let mut value = Vec::new();
            push_units(&mut value, lang.value().units());
            return value;
        }

        // 2. If the node is an HTML element or an element in the SVG namespace, and it has a lang in no namespace
        //    attribute set
        //      Use the value of that attribute.
        if (is_in_namespace(current, HTML_NAMESPACE) || is_in_namespace(current, "http://www.w3.org/2000/svg"))
            && let Some(lang) = attribute_named_lang(false)
        {
            let mut value = Vec::new();
            push_units(&mut value, lang.value().units());
            return value;
        }

        // 3. If the node's parent is a shadow root
        //      Use the language of that shadow root's host.
        // 4. If the node's parent element is not null
        //      Use the language of that parent element.
        if let Some(parent) = parent_or_shadow_host_element(current.node()) {
            current = parent;
            continue;
        }
        if current.node().parent().is_some_and(Node::is_shadow_root) {
            return Vec::new();
        }

        // 5. Otherwise
        //      - If there is a pragma-set default language set, then that is the language of the node.
        //      - If there is no pragma-set default language set, then language information from a higher-level
        //        protocol (such as HTTP), if any, must be used as the final fallback language instead.
        //      - In the absence of any such language information, and in cases where the higher-level protocol reports
        //        multiple languages, the language of the node is unknown, and the corresponding language tag is the
        //        empty string.
        // NB: The caller passes the language of the first two.
        return document_language.to_vec();
    }
}

// --- Collation and word segmentation, which LibUnicode does ---

/// A borrowed UTF-16 string, as LibUnicode's IntlExports.h declares UnicodeIntlText.
#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeIntlText {
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    is_ascii: bool,
}

impl UnicodeIntlText {
    fn of(text: &[u16]) -> Self {
        Self {
            latin1: core::ptr::null(),
            utf16: text.as_ptr(),
            length: text.len(),
            is_ascii: false,
        }
    }
}

unsafe extern "C" {
    #[allow(
        clippy::too_many_arguments,
        reason = "the export takes the arguments of Unicode::Collator::create"
    )]
    fn unicode_collator_create(
        locale: UnicodeIntlText,
        usage: u8,
        collation: UnicodeIntlText,
        has_sensitivity: bool,
        sensitivity: u8,
        case_first: u8,
        numeric: bool,
        has_ignore_punctuation: bool,
        ignore_punctuation: bool,
    ) -> *mut c_void;
    fn unicode_collator_destroy(collator: *mut c_void);
    fn unicode_collator_create_substring_searcher(
        collator: *const c_void,
        haystack: UnicodeIntlText,
        needle: UnicodeIntlText,
    ) -> *mut c_void;
    fn unicode_substring_searcher_find_from(
        searcher: *mut c_void,
        offset: usize,
        start: *mut usize,
        end: *mut usize,
    ) -> bool;
    fn unicode_substring_searcher_destroy(searcher: *mut c_void);
    fn unicode_segmenter_create(locale: UnicodeIntlText, granularity: u8) -> *mut c_void;
    fn unicode_segmenter_set_segmented_text(segmenter: *mut c_void, text: UnicodeIntlText);
    fn unicode_segmenter_previous_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_next_boundary(
        segmenter: *mut c_void,
        index: usize,
        inclusive: bool,
        boundary: *mut usize,
    ) -> bool;
    fn unicode_segmenter_is_current_boundary_word_like(segmenter: *const c_void) -> bool;
    fn unicode_segmenter_destroy(segmenter: *mut c_void);
}

#[cfg(test)]
mod unicode_test_stubs {
    use super::UnicodeIntlText;
    use core::ffi::c_void;

    #[unsafe(no_mangle)]
    #[allow(clippy::too_many_arguments, reason = "the stub stands in for the export")]
    extern "C" fn unicode_collator_create(
        _: UnicodeIntlText,
        _: u8,
        _: UnicodeIntlText,
        _: bool,
        _: u8,
        _: u8,
        _: bool,
        _: bool,
        _: bool,
    ) -> *mut c_void {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_collator_destroy(_: *mut c_void) {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_collator_create_substring_searcher(
        _: *const c_void,
        _: UnicodeIntlText,
        _: UnicodeIntlText,
    ) -> *mut c_void {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_substring_searcher_find_from(_: *mut c_void, _: usize, _: *mut usize, _: *mut usize) -> bool {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_substring_searcher_destroy(_: *mut c_void) {
        unreachable!("no unit test searches a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_create(_: UnicodeIntlText, _: u8) -> *mut c_void {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_set_segmented_text(_: *mut c_void, _: UnicodeIntlText) {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_previous_boundary(_: *mut c_void, _: usize, _: bool, _: *mut usize) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_next_boundary(_: *mut c_void, _: usize, _: bool, _: *mut usize) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_is_current_boundary_word_like(_: *const c_void) -> bool {
        unreachable!("no unit test segments a document");
    }

    #[unsafe(no_mangle)]
    extern "C" fn unicode_segmenter_destroy(_: *mut c_void) {
        unreachable!("no unit test segments a document");
    }
}

/// A Unicode::Collator for searching at the primary level of strength, which this owns.
pub(super) struct Collator(*mut c_void);

impl Collator {
    /// A collator that compares base characters, as a search "using a base character comparison, or the primary
    /// level, as defined in UTS10" does.
    pub(super) fn for_base_character_search() -> Self {
        const USAGE_SEARCH: u8 = 1;
        const SENSITIVITY_BASE: u8 = 0;
        const CASE_FIRST_FALSE: u8 = 2;
        // SAFETY: The locale and collation are the empty string.
        let collator = unsafe {
            unicode_collator_create(
                UnicodeIntlText::of(&[]),
                USAGE_SEARCH,
                UnicodeIntlText::of(&[]),
                true,
                SENSITIVITY_BASE,
                CASE_FIRST_FALSE,
                false,
                true,
                false,
            )
        };
        assert!(!collator.is_null());
        Self(collator)
    }

    /// A search for `needle` in `haystack`, of which the searcher keeps its own copies.
    pub(super) fn substring_searcher(&self, haystack: &[u16], needle: &[u16]) -> SubstringSearcher {
        // SAFETY: The collator is live, and the library copies both strings during the call.
        let searcher = unsafe {
            unicode_collator_create_substring_searcher(
                self.0,
                UnicodeIntlText::of(haystack),
                UnicodeIntlText::of(needle),
            )
        };
        assert!(!searcher.is_null());
        SubstringSearcher(searcher)
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: This owns the collator, which nothing uses after it is dropped.
        unsafe { unicode_collator_destroy(self.0) };
    }
}

/// A Unicode::Collator::SubstringSearcher, which this owns.
pub(super) struct SubstringSearcher(*mut c_void);

impl SubstringSearcher {
    /// The first match at or after `offset`, as the offsets of its first code unit and of the code unit after it.
    pub(super) fn find_from(&mut self, offset: usize) -> Option<(usize, usize)> {
        let (mut start, mut end) = (0, 0);
        // SAFETY: The searcher is live.
        let found = unsafe { unicode_substring_searcher_find_from(self.0, offset, &raw mut start, &raw mut end) };
        found.then_some((start, end))
    }
}

impl Drop for SubstringSearcher {
    fn drop(&mut self) {
        // SAFETY: This owns the searcher, which nothing uses after it is dropped.
        unsafe { unicode_substring_searcher_destroy(self.0) };
    }
}

/// A Unicode::Segmenter, which this owns, with its own copy of the text it segments.
pub(crate) struct Segmenter(*mut c_void);

impl Segmenter {
    /// A segmenter of `text` into words, as `locale` has them, or as the default locale has them for an empty `locale`.
    pub(crate) fn words(locale: &[u16], text: &[u16]) -> Self {
        const GRANULARITY_WORD: u8 = 3;
        Self::new(locale, GRANULARITY_WORD, text)
    }

    fn new(locale: &[u16], granularity: u8, text: &[u16]) -> Self {
        // SAFETY: The library copies the locale during the call.
        let segmenter = unsafe { unicode_segmenter_create(UnicodeIntlText::of(locale), granularity) };
        assert!(!segmenter.is_null());
        // SAFETY: The segmenter is live, and the library copies the text during the call.
        unsafe { unicode_segmenter_set_segmented_text(segmenter, UnicodeIntlText::of(text)) };
        Self(segmenter)
    }

    pub(crate) fn previous_boundary(&mut self, index: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: The segmenter is live.
        let found = unsafe { unicode_segmenter_previous_boundary(self.0, index, inclusive, &raw mut boundary) };
        found.then_some(boundary)
    }

    pub(crate) fn next_boundary(&mut self, index: usize, inclusive: bool) -> Option<usize> {
        let mut boundary = 0;
        // SAFETY: The segmenter is live.
        let found = unsafe { unicode_segmenter_next_boundary(self.0, index, inclusive, &raw mut boundary) };
        found.then_some(boundary)
    }

    /// https://wicg.github.io/scroll-to-text-fragment/#word-boundaries
    /// A word boundary is defined in UAX29 in UAX29#Word_Boundaries.
    pub(super) fn is_boundary(&mut self, index: usize) -> bool {
        self.next_boundary(index, true) == Some(index)
    }

    /// Whether the segment that ends at the boundary the segmenter found last is word-like.
    pub(super) fn is_current_boundary_word_like(&self) -> bool {
        // SAFETY: The segmenter is live.
        unsafe { unicode_segmenter_is_current_boundary_word_like(self.0) }
    }
}

impl Drop for Segmenter {
    fn drop(&mut self) {
        // SAFETY: This owns the segmenter, which nothing uses after it is dropped.
        unsafe { unicode_segmenter_destroy(self.0) };
    }
}

// --- Finding the range a text directive indicates ---

/// A position in the rendered text of a document: an offset in one of its blocks, or the end of the document, which
/// orders after every offset.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SearchPosition {
    InBlock(BlockPosition),
    EndOfDocument,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct BlockPosition {
    pub(super) block_index: usize,
    pub(super) offset: usize,
}

#[derive(Clone, Copy)]
struct SearchRange {
    start: SearchPosition,
    end: SearchPosition,
}

impl SearchRange {
    fn collapsed(&self) -> bool {
        self.start >= self.end
    }
}

/// A match in the rendered text of a document.
#[derive(Clone, Copy)]
pub(super) struct TextMatch {
    pub(super) start: BlockPosition,
    pub(super) end: BlockPosition,
}

/// What searching the rendered text of a document for a text directive keeps from one search to the next.
pub(super) struct TextDirectiveSearchContext {
    collator: Collator,
    substring_searchers: Vec<(usize, Vec<u16>, SubstringSearcher)>,
    word_segmenters: Vec<(usize, Vec<u16>, Segmenter)>,
}

impl TextDirectiveSearchContext {
    pub(super) fn new() -> Self {
        Self {
            collator: Collator::for_base_character_search(),
            substring_searchers: Vec::new(),
            word_segmenters: Vec::new(),
        }
    }

    fn word_segmenter(&mut self, block_index: usize, locale: Vec<u16>, text: &[u16]) -> &mut Segmenter {
        let index = match self
            .word_segmenters
            .iter()
            .position(|(index, cached_locale, _)| *index == block_index && *cached_locale == locale)
        {
            Some(index) => index,
            None => {
                let segmenter = Segmenter::words(&locale, text);
                self.word_segmenters.push((block_index, locale, segmenter));
                self.word_segmenters.len() - 1
            }
        };
        &mut self.word_segmenters[index].2
    }
}

/// https://wicg.github.io/scroll-to-text-fragment/#word-boundaries
fn is_at_a_word_boundary(text: &[u16], position: usize, segmenter: &mut Segmenter) -> bool {
    // A number position is at a word boundary in a string text, given a locale locale, if, using locale, either a word
    // boundary immediately precedes the positionth code unit, or text's length is more than 0 and position equals
    // either 0 or text's length.
    if !text.is_empty() && (position == 0 || position == text.len()) {
        return true;
    }
    if position > text.len() {
        return false;
    }
    segmenter.is_boundary(position)
}

/// https://wicg.github.io/scroll-to-text-fragment/#get-boundary-point-at-index
fn get_boundary_point_at_index(index: usize, block: &Block, is_end: bool) -> Option<(NodeRef, u32)> {
    // 1. Let counted be 0.
    let mut counted = 0;

    // 2. For each curNode of nodes:
    for (segment_index, segment) in block.segments.iter().enumerate() {
        let next_segment_offset = block
            .segments
            .get(segment_index + 1)
            .map_or(block.text.len(), |next| next.start_offset);
        let segment_length = next_segment_offset - segment.start_offset;

        // 1. Let nodeEnd be counted + curNode's length.
        let mut node_end = counted + segment_length;

        // 2. If isEnd is true, add 1 to nodeEnd.
        if is_end {
            node_end += 1;
        }

        // 3. If nodeEnd is greater than index then:
        if node_end > index {
            // 1. Return the boundary point (curNode, index - counted).
            // NB: The rendered text keeps the DOM range which produced each rendered UTF-16 code unit. Use that mapping
            //     because text transformations can change the number of code units relative to CharacterData/data.
            let mapping_index = if is_end && index > 0 { index - 1 } else { index };
            let &(dom_start_offset, dom_end_offset) = block.offset_mapping.get(mapping_index)?;
            let dom_offset = if is_end && index > 0 {
                dom_end_offset
            } else {
                dom_start_offset
            };
            return Some((segment.node, u32::try_from(dom_offset).ok()?));
        }

        // 4. Increment counted by curNode's length.
        counted += segment_length;
    }

    // 3. Return null.
    None
}

/// https://wicg.github.io/scroll-to-text-fragment/#find-a-range-from-a-node-list
#[allow(clippy::too_many_arguments, reason = "the steps take these inputs")]
fn find_a_range_from_a_node_list(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    query_string: &[u16],
    search_range: &SearchRange,
    block_index: usize,
    word_start_bounded: bool,
    word_end_bounded: bool,
    match_must_be_at_beginning: bool,
    search_context: &mut TextDirectiveSearchContext,
) -> Option<TextMatch> {
    let block = &searchable_text.blocks[block_index];

    // 1. Let searchBuffer be the concatenation of the CharacterData/data of each item in nodes.
    let search_buffer = &block.text[..];

    // 2. Let searchStart be 0.
    let mut search_start = 0;

    // 3. If the first item in nodes is searchRange's start node then set searchStart to searchRange's start offset.
    if let SearchPosition::InBlock(start) = search_range.start
        && start.block_index == block_index
    {
        search_start = start.offset;
    }

    // 4. Let start and end be boundary points, initially null.
    // 5. Let matchIndex be null.
    let searcher_index = match search_context
        .substring_searchers
        .iter()
        .position(|(index, query, _)| *index == block_index && query[..] == *query_string)
    {
        Some(index) => index,
        None => {
            let searcher = search_context.collator.substring_searcher(search_buffer, query_string);
            search_context
                .substring_searchers
                .push((block_index, query_string.to_vec(), searcher));
            search_context.substring_searchers.len() - 1
        }
    };

    // 6. While matchIndex is null
    let (match_start, match_end) = loop {
        // 1. Set matchIndex to the index of the first instance of queryString in searchBuffer, starting at
        //    searchStart. The string search must be performed using a base character comparison, or the primary level,
        //    as defined in UTS10.
        // 2. If matchIndex is null, return null.
        let (match_start, match_end) = search_context.substring_searchers[searcher_index]
            .2
            .find_from(search_start)?;

        // 3. If matchMustBeAtBeginning is true and matchIndex is not 0, return null.
        // AD-HOC: searchBuffer represents an entire rendered block rather than a freshly sliced node list, so
        //         searchStart is its logical index 0.
        if match_must_be_at_beginning && match_start != search_start {
            return None;
        }

        // 4. Let endIx be matchIndex + queryString's length.
        // AD-HOC: ICU returns the actual end of a primary-strength match, which may have a different UTF-16 length
        //         from queryString when the strings are canonically equivalent.
        let end_index = match_end;

        // 5. Set start to the boundary point result of get boundary point at index matchIndex run over nodes with
        //    isEnd false.
        let start = get_boundary_point_at_index(match_start, block, false);

        // 6. Set end to the boundary point result of get boundary point at index endIx run over nodes with isEnd true.
        let end = get_boundary_point_at_index(end_index, block, true);
        let (Some((start_node, _)), Some((end_node, _))) = (start, end) else {
            return None;
        };

        // 7. If wordStartBounded is true and matchIndex is not at a word boundary in searchBuffer, given the language
        //    from start's node as the locale; or wordEndBounded is true and endIx is not at a word boundary in
        //    searchBuffer, given the language from end's node as the locale:
        let starts_off_boundary = word_start_bounded && {
            let locale = searchable_text.locale_of_node(main_thread, start_node);
            !is_at_a_word_boundary(
                search_buffer,
                match_start,
                search_context.word_segmenter(block_index, locale, search_buffer),
            )
        };
        let ends_off_boundary = !starts_off_boundary && word_end_bounded && {
            let locale = searchable_text.locale_of_node(main_thread, end_node);
            !is_at_a_word_boundary(
                search_buffer,
                end_index,
                search_context.word_segmenter(block_index, locale, search_buffer),
            )
        };
        if starts_off_boundary || ends_off_boundary {
            // 1. Set searchStart to matchIndex + 1.
            search_start = match_start + 1;

            // 2. Set matchIndex to null.
            continue;
        }
        break (match_start, match_end);
    };

    // 7. Let endInset be 0.
    let mut end_inset = 0;

    // 8. If the last item in nodes is searchRange's end node then set endInset to (searchRange's end node's length -
    //    searchRange's end offset).
    if let SearchPosition::InBlock(end) = search_range.end
        && end.block_index == block_index
    {
        end_inset = search_buffer.len().saturating_sub(end.offset);
    }

    // 9. If matchIndex + queryString's length is greater than searchBuffer's length - endInset return null.
    if match_end > search_buffer.len() - end_inset {
        return None;
    }

    // 10. Assert: start and end are non-null, valid boundary points in searchRange.
    // NB: The loop above returns null for a match without them.

    // 11. Return a range with start and end.
    Some(TextMatch {
        start: BlockPosition {
            block_index,
            offset: match_start,
        },
        end: BlockPosition {
            block_index,
            offset: match_end,
        },
    })
}

/// https://wicg.github.io/scroll-to-text-fragment/#find-a-string-in-range
#[allow(clippy::too_many_arguments, reason = "the steps take these inputs")]
fn find_a_string_in_a_range(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    query: &[u16],
    search_range: &mut SearchRange,
    word_start_bounded: bool,
    word_end_bounded: bool,
    match_must_be_at_beginning: bool,
    search_context: &mut TextDirectiveSearchContext,
) -> Option<TextMatch> {
    // 1. While searchRange is not collapsed:
    while !search_range.collapsed() {
        // 1. Let curNode be searchRange's start node.
        // NB: SearchableText::collect() precomputes curNode and the following traversal steps. Each block in the
        //     resulting index represents one textNodeList and records its position in document order.

        // 2. If curNode is part of a non-searchable subtree:
        //     1. Set searchRange's start node to the next node, in shadow-including tree order, that isn't a
        //        shadow-including descendant of curNode.
        //     2. Set searchRange's start offset to 0.
        //     3. Continue.
        // NB: SearchableText::collect() omits non-searchable subtrees while constructing the index.

        // 3. If curNode is not a visible text node:
        //     1. Set searchRange's start node to the next node, in shadow-including tree order, that is not a doctype.
        //     2. Set searchRange's start offset to 0.
        //     3. Continue.
        // NB: SearchableText::collect() omits nodes that are not visible text nodes while constructing the index.

        // 4. Let blockAncestor be the nearest block ancestor of curNode.
        // NB: SearchableText::collect() uses the nearest block ancestor to divide the index into blocks.

        // 5. Let textNodeList be a list of Text nodes, initially empty.
        // NB: A block's segments retain the Text nodes and DOM offsets corresponding to its rendered text.

        // 6. While curNode is a shadow-including descendant of blockAncestor and the position of the boundary point
        //    (curNode, 0) is not after searchRange's end:
        //     1. If curNode has block-level display then break.
        //     2. If curNode is search invisible:
        //         1. Set curNode to the next node, in shadow-including tree order, that isn't a shadow-including
        //            descendant of curNode.
        //         2. Continue.
        //     3. If curNode is a visible text node then append it to textNodeList.
        //     4. Set curNode to the next node in shadow-including tree order.
        // NB: SearchableText::collect() performs this loop and stores each completed textNodeList as a block.
        let SearchPosition::InBlock(start_position) = search_range.start else {
            unreachable!("a search range that is not collapsed starts in a block");
        };
        let block_index = start_position.block_index;

        // 7. Run the find a range from a node list steps given query, searchRange, textNodeList, wordStartBounded,
        //    wordEndBounded and matchMustBeAtBeginning as input. If the resulting range is not null, then return it.
        if let Some(found) = find_a_range_from_a_node_list(
            main_thread,
            searchable_text,
            query,
            search_range,
            block_index,
            word_start_bounded,
            word_end_bounded,
            match_must_be_at_beginning,
            search_context,
        ) {
            return Some(found);
        }

        // 8. If matchMustBeAtBeginning is true, return null.
        if match_must_be_at_beginning {
            return None;
        }

        // 9. If curNode is null, then break.
        let ends_in_this_block =
            matches!(search_range.end, SearchPosition::InBlock(end) if block_index >= end.block_index);
        if ends_in_this_block || block_index + 1 >= searchable_text.blocks.len() {
            break;
        }

        // 10. Assert: curNode follows searchRange's start node.
        // NB: The blocks are stored in document order, so the next block necessarily follows the current start block.

        // 11. Set searchRange's start to the boundary point (curNode, 0).
        search_range.start = SearchPosition::InBlock(BlockPosition {
            block_index: block_index + 1,
            offset: 0,
        });
    }

    // 2. Return null.
    None
}

/// https://wicg.github.io/scroll-to-text-fragment/#next-non-whitespace-position
fn advance_a_range_start_to_the_next_non_whitespace_position(
    searchable_text: &SearchableText,
    range: &mut SearchRange,
) {
    // 1. While range is not collapsed:
    while !range.collapsed() {
        // 1. Let node be range's start node.
        // NB: The current block represents node and its searchable rendered text.
        let SearchPosition::InBlock(start_position) = range.start else {
            unreachable!("a range that is not collapsed starts in a block");
        };

        // 2. Let offset be range's start offset.
        let text = &searchable_text.blocks[start_position.block_index].text;

        // 3. If node is part of a non-searchable subtree or if node is not a visible text node or if offset is equal
        //    to node's length then:
        // NB: SearchableText::collect() omits non-searchable subtrees and nodes that are not visible text nodes, so
        //     only the offset condition remains to be checked here.
        if start_position.offset >= text.len() {
            // 1. Set range's start node to the next node, in shadow-including tree order.
            let next_position = match start_position.block_index + 1 < searchable_text.blocks.len() {
                true => SearchPosition::InBlock(BlockPosition {
                    block_index: start_position.block_index + 1,
                    offset: 0,
                }),
                false => SearchPosition::EndOfDocument,
            };
            if next_position >= range.end {
                range.start = range.end;
                return;
            }

            // 2. Set range's start offset to 0.
            range.start = next_position;

            // 3. Continue.
            continue;
        }

        let rest = &text[start_position.offset..];
        let advance_by = |count: usize| {
            SearchPosition::InBlock(BlockPosition {
                block_index: start_position.block_index,
                offset: start_position.offset + count,
            })
        };

        // 4. If the Text/substring data of node at offset and count 6 is equal to the string "&nbsp;" then:
        if rest.starts_with(&"&nbsp;".encode_utf16().collect::<SmallVec<[u16; 6]>>()) {
            // 1. Add 6 to range's start offset.
            range.start = advance_by(6);
            continue;
        }

        // 5. Otherwise, if the Text/substring data of node at offset and count 5 is equal to the string "&nbsp" then:
        if rest.starts_with(&"&nbsp".encode_utf16().collect::<SmallVec<[u16; 5]>>()) {
            // 1. Add 5 to range's start offset.
            range.start = advance_by(5);
            continue;
        }

        // 6. Otherwise:
        //     1. Let cp be the code point at the offset index in node's CharacterData/data.
        let code_point = code_point_at(text, start_position.offset);

        //     2. If cp does not have the White_Space property set, return.
        if !has_white_space_property(code_point) {
            return;
        }

        //     3. Add 1 to range's start offset.
        // NB: The offsets are UTF-16 code-unit offsets, so advance by two code units for a supplementary code point.
        range.start = advance_by(if code_point > 0xffff { 2 } else { 1 });
    }
}

/// The boundary points of `found` in the DOM, where they have the same root.
pub(super) fn dom_range_of_match(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    found: TextMatch,
) -> Option<((NodeRef, u32), (NodeRef, u32))> {
    let start = get_boundary_point_at_index(
        found.start.offset,
        &searchable_text.blocks[found.start.block_index],
        false,
    )?;
    let end = get_boundary_point_at_index(found.end.offset, &searchable_text.blocks[found.end.block_index], true)?;
    if start.0.read(main_thread).root() != end.0.read(main_thread).root() {
        return None;
    }
    Some((start, end))
}

/// https://wicg.github.io/scroll-to-text-fragment/#find-a-range-from-a-text-directive
pub(super) fn find_a_range_from_a_text_directive(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    parsed_values: &TextDirective,
    search_context: &mut TextDirectiveSearchContext,
) -> Option<TextMatch> {
    if searchable_text.blocks.is_empty() {
        return None;
    }

    let mut find = |query: &[u16],
                    range: &mut SearchRange,
                    word_start_bounded: bool,
                    word_end_bounded: bool,
                    match_must_be_at_beginning: bool| {
        find_a_string_in_a_range(
            main_thread,
            searchable_text,
            query,
            range,
            word_start_bounded,
            word_end_bounded,
            match_must_be_at_beginning,
            search_context,
        )
    };

    // 1. Let searchRange be a range with start (document, 0) and end (document, document's length).
    let mut search_range = SearchRange {
        start: SearchPosition::InBlock(BlockPosition {
            block_index: 0,
            offset: 0,
        }),
        end: SearchPosition::EndOfDocument,
    };

    let first_boundary_point_after = |position: BlockPosition, search_range: &SearchRange| {
        let block_length = searchable_text.blocks[position.block_index].text.len();
        if position.offset < block_length {
            return SearchPosition::InBlock(BlockPosition {
                block_index: position.block_index,
                offset: position.offset + 1,
            });
        }
        if position.block_index + 1 < searchable_text.blocks.len() {
            return SearchPosition::InBlock(BlockPosition {
                block_index: position.block_index + 1,
                offset: 0,
            });
        }
        search_range.end
    };

    // 2. While searchRange is not collapsed:
    while !search_range.collapsed() {
        // 1. Let potentialMatch be null.
        let mut potential_match;

        // 2. If parsedValues's prefix is not null:
        if let Some(prefix) = &parsed_values.prefix {
            // 1. Let prefixMatch be the the result of running the find a string in range steps with query
            //    parsedValues's prefix, searchRange searchRange, wordStartBounded true, wordEndBounded false and
            //    matchMustBeAtBeginning false.
            // 2. If prefixMatch is null, return null.
            let prefix_match = find(prefix, &mut search_range, true, false, false)?;

            // 3. Set searchRange's start to the first boundary point after prefixMatch's start.
            search_range.start = first_boundary_point_after(prefix_match.start, &search_range);

            // 4. Let matchRange be a range whose start is prefixMatch's end and end is searchRange's end.
            let mut match_range = SearchRange {
                start: SearchPosition::InBlock(prefix_match.end),
                end: search_range.end,
            };

            // 5. Advance matchRange's start to the next non-whitespace position.
            advance_a_range_start_to_the_next_non_whitespace_position(searchable_text, &mut match_range);

            // 6. If matchRange is collapsed return null.
            if match_range.collapsed() {
                return None;
            }

            // 7. Assert: matchRange's start node is a Text node.
            assert!(matches!(match_range.start, SearchPosition::InBlock(_)));

            // 8. Let mustEndAtWordBoundary be true if parsedValues's end is non-null or parsedValues's suffix is null,
            //    false otherwise.
            let must_end_at_word_boundary = parsed_values.end.is_some() || parsed_values.suffix.is_none();

            // 9. Set potentialMatch to the result of running find a string in range with query start, matchRange,
            //    wordStartBounded false, wordEndBounded mustEndAtWordBoundary and matchMustBeAtBeginning true.
            // 10. If potentialMatch is null, continue.
            let Some(found) = find(
                &parsed_values.start,
                &mut match_range,
                false,
                must_end_at_word_boundary,
                true,
            ) else {
                continue;
            };
            potential_match = found;
        }
        // 3. Otherwise:
        else {
            // 1. Let mustEndAtWordBoundary be true if parsedValues's end is non-null or parsedValues's suffix is null,
            //    false otherwise.
            let must_end_at_word_boundary = parsed_values.end.is_some() || parsed_values.suffix.is_none();

            // 2. Set potentialMatch to the result of running find a string in range with query start, searchRange,
            //    wordStartBounded true, wordEndBounded mustEndAtWordBoundary and matchMustBeAtBeginning false.
            // 3. If potentialMatch is null, return null.
            potential_match = find(
                &parsed_values.start,
                &mut search_range,
                true,
                must_end_at_word_boundary,
                false,
            )?;

            // 4. Set searchRange's start to the first boundary point after potentialMatch's start.
            search_range.start = first_boundary_point_after(potential_match.start, &search_range);
        }

        // 4. Let rangeEndSearchRange be a range whose start is potentialMatch's end and whose end is searchRange's
        //    end.
        let mut range_end_search_range = SearchRange {
            start: SearchPosition::InBlock(potential_match.end),
            end: search_range.end,
        };

        // NB: If an exact match without suffix context ends at the end of searchRange, the following loop is already
        //     collapsed and the range is complete.
        if parsed_values.end.is_none() && parsed_values.suffix.is_none() {
            return Some(potential_match);
        }

        // 5. While rangeEndSearchRange is not collapsed:
        while !range_end_search_range.collapsed() {
            // 1. If parsedValues's end item is non-null, then:
            if let Some(end) = &parsed_values.end {
                // 1. Let mustEndAtWordBoundary be true if parsedValues's suffix is null, false otherwise.
                let must_end_at_word_boundary = parsed_values.suffix.is_none();

                // 2. Let endMatch be the result of running find a string in range with query end, rangeEndSearchRange,
                //    wordStartBounded true, wordEndBounded mustEndAtWordBoundary and matchMustBeAtBeginning false.
                // 3. If endMatch is null then return null.
                let end_match = find(end, &mut range_end_search_range, true, must_end_at_word_boundary, false)?;

                // 4. Set potentialMatch's end to endMatch's end.
                potential_match.end = end_match.end;
            }

            // 3. If parsedValues's suffix is null, return potentialMatch.
            let Some(suffix) = &parsed_values.suffix else {
                return Some(potential_match);
            };

            // 4. Let suffixRange be a range with start equal to potentialMatch's end and end equal to searchRange's
            //    end.
            let mut suffix_range = SearchRange {
                start: SearchPosition::InBlock(potential_match.end),
                end: search_range.end,
            };

            // 5. Advance suffixRange's start to the next non-whitespace position.
            advance_a_range_start_to_the_next_non_whitespace_position(searchable_text, &mut suffix_range);

            // 6. Let suffixMatch be result of running find a string in range with query suffix, suffixRange,
            //    wordStartBounded false, wordEndBounded true and matchMustBeAtBeginning true.
            // 7. If suffixMatch is non-null, return potentialMatch.
            if find(suffix, &mut suffix_range, false, true, true).is_some() {
                return Some(potential_match);
            }

            // 8. If parsedValues's end item is null and suffixMatch is null, then break.
            if parsed_values.end.is_none() {
                break;
            }

            // 9. Set rangeEndSearchRange's start to potentialMatch's end.
            range_end_search_range.start = SearchPosition::InBlock(potential_match.end);
        }

        // 6. If rangeEndSearchRange is collapsed then:
        if range_end_search_range.collapsed() {
            // 1. Assert: parsedValues's end item is non-null.
            assert!(parsed_values.end.is_some());

            // 2. Return null.
            return None;
        }
    }

    // 3. Return null.
    None
}

/// The language that C++ passes as the raw word of a string, or 0 for none, as UTF-16 code units.
///
/// # Safety
///
/// `raw` must be 0 or the raw word of a live string.
pub(super) unsafe fn language_of_raw(raw: usize) -> Vec<u16> {
    let mut language = Vec::new();
    if raw != 0 {
        // SAFETY: Guaranteed by the caller.
        let string = unsafe { ak::Utf16String::from_raw_borrowed(raw) };
        push_units(&mut language, string.as_units());
    }
    language
}

/// Whether the fragment directive C++ passes as `length` bytes at `fragment_directive` holds a text directive.
/// https://wicg.github.io/scroll-to-text-fragment/#text-directives
///
/// # Safety
///
/// The bytes must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_fragment_directive_has_text_directives(
    fragment_directive: *const u8,
    length: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let fragment_directive = unsafe { ak::slice_from_raw_parts(fragment_directive, length) };
    !parse_the_fragment_directive(fragment_directive).is_empty()
}

/// Called with the boundary points of each range that invoking text directives finds, in order.
pub type TextDirectiveRangeAppend = unsafe extern "C" fn(
    context: *mut c_void,
    start_node: &NodeCell,
    start_offset: u32,
    end_node: &NodeCell,
    end_offset: u32,
);

/// Runs the invoke text directives steps with the text directives of the fragment directive C++ passes as `length`
/// bytes at `fragment_directive` and `document`, whose layout `host` holds and is up to date in `read`, and runs
/// `append` with `context` and the boundary points of each range they answer, in order. `document_language` is the raw
/// word of the language of a node whose ancestors say none, or 0. Runs no script.
/// https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
///
/// # Safety
///
/// The document and the bytes must be live for the call, `document_language` 0 or the raw word of a live string,
/// `append` must be safe to call with `context`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_invoke_text_directives(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    fragment_directive: *const u8,
    length: usize,
    document_language: usize,
    context: *mut c_void,
    append: TextDirectiveRangeAppend,
) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let fragment_directive = unsafe { ak::slice_from_raw_parts(fragment_directive, length) };
    // SAFETY: Guaranteed by the caller.
    let document_language = unsafe { language_of_raw(document_language) };

    let text_directives = parse_the_fragment_directive(fragment_directive);
    let Some(searchable_text) = SearchableText::collect(&main_thread, document, host, read, document_language) else {
        return;
    };

    // 1. Let ranges be a list of ranges, initially empty.
    let mut ranges = Vec::new();

    // 2. For each text directive directive of text directives:
    for directive in &text_directives {
        // 1. If the result of running find a range from a text directive given directive and document is non-null,
        //    then append it to ranges.
        let mut search_context = TextDirectiveSearchContext::new();
        if let Some(range) =
            find_a_range_from_a_text_directive(&main_thread, &searchable_text, directive, &mut search_context)
                .and_then(|found| dom_range_of_match(&main_thread, &searchable_text, found))
        {
            ranges.push(range);
        }
    }

    // 3. Return ranges.
    // NB: The nodes are connected, so the document keeps them alive while C++ makes the ranges.
    drop(searchable_text);
    for ((start_node, start_offset), (end_node, end_offset)) in ranges {
        // SAFETY: Guaranteed by the caller, and the nodes are live.
        unsafe { append(context, start_node.cell(), start_offset, end_node.cell(), end_offset) };
    }
}

/// Whether a text fragment can be generated for `range`, a range of `document`: it holds some text, and none of it is
/// in or around editable content. Runs no script.
///
/// # Safety
///
/// The document and the range must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_selection_is_eligible_for_text_fragment_generation(
    document: &NodeCell,
    range: &RangeCell,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { crate::stage::from_hostless_ffi_entry(&MainThreadFfiEntry { _private: () }) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    let (start, end) = range_boundary_points(&main_thread, range);
    let (start, end) = ((NodeRef::from(start.0), start.1), (NodeRef::from(end.0), end.1));
    super::text_directive_generator::selection_is_eligible_for_text_fragment_generation(
        &mut main_thread,
        document,
        start,
        end,
    )
}

/// Generates the fragment of a URL whose fragment is the `fragment_length` bytes at `fragment`, where `has_fragment`
/// says it has one, with a text directive that indicates `range`, a range of `document` that is eligible for text
/// fragment generation, whose layout `host` holds and is up to date in `read`. Runs `set_fragment` with `context` and
/// the bytes of the new fragment, and answers true, or answers false where no text directive indicates the range
/// alone. `document_language` is the raw word of the language of a node whose ancestors say none, or 0. Runs no
/// script.
///
/// # Safety
///
/// The document, the range and the bytes must be live for the call, `document_language` 0 or the raw word of a live
/// string, `set_fragment` must copy the bytes it is passed and be safe to call with `context`, and the call must be
/// made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_generate_text_fragment(
    document: &NodeCell,
    host: &DocumentHost,
    read: &BegunRead,
    range: &RangeCell,
    document_language: usize,
    fragment: *const u8,
    fragment_length: usize,
    has_fragment: bool,
    context: *mut c_void,
    set_fragment: unsafe extern "C" fn(context: *mut c_void, fragment: *const u8, length: usize),
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread(host) };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let current_fragment = has_fragment.then(|| unsafe { ak::slice_from_raw_parts(fragment, fragment_length) });
    // SAFETY: Guaranteed by the caller.
    let document_language = unsafe { language_of_raw(document_language) };
    let (start, end) = range_boundary_points(&main_thread, range);
    let selection = ((NodeRef::from(start.0), start.1), (NodeRef::from(end.0), end.1));
    let Some(new_fragment) = super::text_directive_generator::generate_text_fragment(
        &mut main_thread,
        document,
        host,
        read,
        selection,
        document_language,
        current_fragment,
    ) else {
        return false;
    };
    // SAFETY: Guaranteed by the caller.
    unsafe { set_fragment(context, new_fragment.as_ptr(), new_fragment.len()) };
    true
}
