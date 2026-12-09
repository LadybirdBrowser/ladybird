/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Generating a URL with a text directive that indicates a selection.
//! https://wicg.github.io/scroll-to-text-fragment/#generating-text-fragment-directives

use std::collections::HashMap;

use super::text_directive::{
    BlockPosition, Collator, SearchableText, TextDirective, TextDirectiveSearchContext, WordSegmenter, code_point_at,
    dom_range_of_match, find_a_range_from_a_text_directive, has_white_space_property, split_keeping_empty,
};
use crate::dom::hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RelativeBoundaryPointPosition, boundary_points_intersect_node, position_of_boundary_point};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

/// A boundary point in the DOM.
type BoundaryPoint = (NodeRef, u32);

#[derive(Clone, Copy)]
struct SelectedTextRange {
    start: BlockPosition,
    end: BlockPosition,
}

#[derive(Clone, Copy)]
struct WordSpan {
    start: usize,
    end: usize,
}

/// Whether `node` is editable or an editing host.
/// https://html.spec.whatwg.org/multipage/interaction.html#editing-host
fn is_editable_or_editing_host(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    // NB: Only an element can be editable or an editing host here: a node that is not an element is editable only
    //     where its parent is an editable element or an editing host, which the callers look at as well. An element is
    //     editable only where its parent is in an editable subtree, and an editing host only where it is in one itself
    //     or its parent is, which settles the question for nearly every element without asking C++.
    if !node.is_element() {
        return false;
    }
    let node_handle = node.read(main_thread);
    let may_be_editable = node_handle.core().is_in_editable_subtree()
        || node_handle
            .parent()
            .is_some_and(|parent| parent.core().is_in_editable_subtree());
    may_be_editable && hooks::is_editable_or_editing_host(main_thread, node)
}

fn is_form_associated_text_control_element(node: NodeRef) -> bool {
    matches!(
        node.class_id(),
        NodeClassId::HTMLInputElement | NodeClassId::HTMLTextAreaElement
    )
}

fn is_editable_or_text_control(main_thread: &mut MainThread<'_>, node: NodeRef) -> bool {
    is_editable_or_editing_host(main_thread, node) || is_form_associated_text_control_element(node)
}

/// The parent of `node`, or the host of `node` if it is a shadow root.
fn parent_or_shadow_host_node(node: NodeRef) -> Option<NodeRef> {
    match node.is_shadow_root() {
        true => node.host(),
        false => node.parent(),
    }
}

/// Calls `callback` with each shadow-including inclusive descendant of `node`, in shadow-including tree order, until it
/// answers true, and answers whether it did.
fn shadow_including_inclusive_descendants_until(node: NodeRef, callback: &mut impl FnMut(NodeRef) -> bool) -> bool {
    if callback(node) {
        return true;
    }
    if let Some(shadow_root) = node.shadow_root()
        && shadow_including_inclusive_descendants_until(shadow_root, callback)
    {
        return true;
    }
    let mut child = node.first_child();
    while let Some(current) = child {
        if shadow_including_inclusive_descendants_until(current, callback) {
            return true;
        }
        child = current.next_sibling();
    }
    false
}

/// Whether a text fragment can be generated for the selection of `document` from `start` to `end`: the selection holds
/// some text, and none of it is in or around editable content.
pub(super) fn selection_is_eligible_for_text_fragment_generation(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    (start_node, start_offset): BoundaryPoint,
    (end_node, end_offset): BoundaryPoint,
) -> bool {
    // NB: The document is in an editable subtree exactly where its design mode is enabled.
    let design_mode_enabled = document.read(main_thread).core().is_in_editable_subtree();
    if (start_node == end_node && start_offset == end_offset)
        || !start_node.is_connected()
        || !end_node.is_connected()
        || design_mode_enabled
    {
        return false;
    }

    let is_in_editable_region = |main_thread: &mut MainThread<'_>, node: NodeRef| {
        let mut ancestor = Some(node);
        while let Some(current) = ancestor {
            if is_editable_or_text_control(main_thread, current) {
                return true;
            }
            ancestor = parent_or_shadow_host_node(current);
        }
        false
    };
    if is_in_editable_region(main_thread, start_node) || is_in_editable_region(main_thread, end_node) {
        return false;
    }

    // https://dom.spec.whatwg.org/#concept-range-common-ancestor
    let mut common_ancestor = start_node;
    while !common_ancestor
        .read(main_thread)
        .is_inclusive_ancestor_of(end_node.read(main_thread))
    {
        common_ancestor = common_ancestor
            .parent()
            .expect("a range's start node and end node share a root");
    }

    let contains_editable_content = shadow_including_inclusive_descendants_until(common_ancestor, &mut |node| {
        let intersects = boundary_points_intersect_node(
            (start_node.read(main_thread), start_offset),
            (end_node.read(main_thread), end_offset),
            node.read(main_thread),
        );
        intersects && is_editable_or_text_control(main_thread, node)
    });
    !contains_editable_content
}

fn position_is_before(a: BlockPosition, b: BlockPosition) -> bool {
    a < b
}

fn map_range_to_searchable_text(
    main_thread: &MainThread<'_>,
    (start_node, start_offset): BoundaryPoint,
    (end_node, end_offset): BoundaryPoint,
    searchable_text: &SearchableText,
) -> Option<SelectedTextRange> {
    let mut first_included_position = None;
    let mut last_included_position = None;

    let range_start = (start_node.read(main_thread), start_offset);
    let range_end = (end_node.read(main_thread), end_offset);
    let range_root = range_start.0.root();
    for (block_index, block) in searchable_text.blocks.iter().enumerate() {
        for (segment_index, segment) in block.segments.iter().enumerate() {
            let node = segment.node.read(main_thread);
            if node.root() != range_root {
                continue;
            }

            let segment_end = block
                .segments
                .get(segment_index + 1)
                .map_or(block.text.len(), |next| next.start_offset);
            for offset in segment.start_offset..segment_end {
                let Some(&(dom_start_offset, dom_end_offset)) = block.offset_mapping.get(offset) else {
                    continue;
                };
                if dom_start_offset > dom_end_offset || dom_end_offset > node.length() {
                    continue;
                }

                let as_offset = |offset: usize| u32::try_from(offset).expect("a DOM offset fits in an unsigned long");
                let character_start = (node, as_offset(dom_start_offset));
                let character_end = (node, as_offset(dom_end_offset));
                if position_of_boundary_point(character_end, range_start) != RelativeBoundaryPointPosition::After {
                    continue;
                }
                if position_of_boundary_point(character_start, range_end) != RelativeBoundaryPointPosition::Before {
                    continue;
                }

                if first_included_position.is_none() {
                    first_included_position = Some(BlockPosition { block_index, offset });
                }
                last_included_position = Some(BlockPosition {
                    block_index,
                    offset: offset + 1,
                });
            }
        }
    }

    Some(SelectedTextRange {
        start: first_included_position?,
        end: last_included_position?,
    })
}

fn locale_for_position(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    position: BlockPosition,
    is_end: bool,
) -> Vec<u16> {
    let block = &searchable_text.blocks[position.block_index];
    match searchable_text.boundary_point_at_offset(main_thread, block, position.offset, is_end) {
        Some((node, _)) => searchable_text.locale_of_node(main_thread, node),
        None => Vec::new(),
    }
}

fn word_spans(text: &[u16], locale: &[u16]) -> Vec<WordSpan> {
    let mut words = Vec::new();
    if text.is_empty() {
        return words;
    }
    let mut segmenter = WordSegmenter::new(locale, text);
    let mut previous_boundary = 0;
    while let Some(boundary) = segmenter.next_boundary(previous_boundary, false) {
        if boundary > previous_boundary && segmenter.is_current_boundary_word_like() {
            words.push(WordSpan {
                start: previous_boundary,
                end: boundary,
            });
        }
        previous_boundary = boundary;
    }
    words
}

/// The offset of the code point before `offset` in `text`, where a surrogate pair is one code point.
fn previous_code_point_offset(text: &[u16], offset: usize) -> usize {
    if offset == 0 {
        return 0;
    }
    let mut previous = offset - 1;
    if previous > 0 && (0xdc00..0xe000).contains(&text[previous]) && (0xd800..0xdc00).contains(&text[previous - 1]) {
        previous -= 1;
    }
    previous
}

fn trim_whitespace(range: &mut SelectedTextRange, searchable_text: &SearchableText) {
    while position_is_before(range.start, range.end) {
        let text = &searchable_text.blocks[range.start.block_index].text;
        if range.start.offset >= text.len() {
            range.start.block_index += 1;
            range.start.offset = 0;
            continue;
        }
        let code_point = code_point_at(text, range.start.offset);
        if !has_white_space_property(code_point) {
            break;
        }
        range.start.offset += if code_point > 0xffff { 2 } else { 1 };
    }

    while position_is_before(range.start, range.end) {
        if range.end.offset == 0 {
            range.end.block_index -= 1;
            range.end.offset = searchable_text.blocks[range.end.block_index].text.len();
            continue;
        }
        let text = &searchable_text.blocks[range.end.block_index].text;
        let previous_offset = previous_code_point_offset(text, range.end.offset);
        if !has_white_space_property(code_point_at(text, previous_offset)) {
            break;
        }
        range.end.offset = previous_offset;
    }
}

fn expand_to_word_boundaries(
    main_thread: &MainThread<'_>,
    range: &mut SelectedTextRange,
    searchable_text: &SearchableText,
) {
    let start_text = &searchable_text.blocks[range.start.block_index].text;
    let mut start_segmenter = WordSegmenter::new(
        &locale_for_position(main_thread, searchable_text, range.start, false),
        start_text,
    );
    if !start_segmenter.is_boundary(range.start.offset) {
        range.start.offset = start_segmenter.previous_boundary(range.start.offset, true).unwrap_or(0);
    }

    let end_text = &searchable_text.blocks[range.end.block_index].text;
    let mut end_segmenter = WordSegmenter::new(
        &locale_for_position(main_thread, searchable_text, range.end, true),
        end_text,
    );
    if !end_segmenter.is_boundary(range.end.offset) {
        range.end.offset = end_segmenter
            .next_boundary(range.end.offset, true)
            .unwrap_or(end_text.len());
    }
}

fn dom_range_for_positions(
    main_thread: &MainThread<'_>,
    searchable_text: &SearchableText,
    range: SelectedTextRange,
) -> Option<(BoundaryPoint, BoundaryPoint)> {
    let start_block = &searchable_text.blocks[range.start.block_index];
    let end_block = &searchable_text.blocks[range.end.block_index];
    let start = searchable_text.boundary_point_at_offset(main_thread, start_block, range.start.offset, false)?;
    let end = searchable_text.boundary_point_at_offset(main_thread, end_block, range.end.offset, true)?;
    if start.0.read(main_thread).root() != end.0.read(main_thread).root() {
        return None;
    }
    Some((start, end))
}

fn text_for_positions(searchable_text: &SearchableText, start: BlockPosition, end: BlockPosition) -> Vec<u16> {
    let mut text = Vec::new();
    for block_index in start.block_index..=end.block_index {
        let block_text = &searchable_text.blocks[block_index].text;
        let block_start = if block_index == start.block_index {
            start.offset
        } else {
            0
        };
        let block_end = if block_index == end.block_index {
            end.offset
        } else {
            block_text.len()
        };
        if block_end > block_start {
            text.extend_from_slice(&block_text[block_start..block_end]);
        }
        if block_index != end.block_index {
            text.push(u16::from(b' '));
        }
    }
    text
}

/// The length of `text` in code points, where a surrogate pair is one code point.
fn length_in_code_points(text: &[u16]) -> usize {
    char::decode_utf16(text.iter().copied()).count()
}

fn encode_term(term: &[u16]) -> String {
    liburl_rust::url::utf8_percent_encode_utf16_with_component_set(term).replace('-', "%2D")
}

fn serialize_text_directive(directive: &TextDirective) -> String {
    let mut serialized = String::from("text=");
    if let Some(prefix) = &directive.prefix {
        serialized.push_str(&encode_term(prefix));
        serialized.push_str("-,");
    }
    serialized.push_str(&encode_term(&directive.start));
    if let Some(end) = &directive.end {
        serialized.push(',');
        serialized.push_str(&encode_term(end));
    }
    if let Some(suffix) = &directive.suffix {
        serialized.push_str(",-");
        serialized.push_str(&encode_term(suffix));
    }
    serialized
}

/// Counts the places in the rendered text of a document where a text directive matches, up to a limit.
struct MatchCounter<'s, 'm, 'n> {
    main_thread: &'m MainThread<'n>,
    searchable_text: &'s SearchableText,
    collator: Collator,
    segmenters: HashMap<(usize, Vec<u16>), WordSegmenter>,
}

impl MatchCounter<'_, '_, '_> {
    fn text(&self, block_index: usize) -> &[u16] {
        &self.searchable_text.blocks[block_index].text
    }

    fn is_word_boundary(&mut self, block_index: usize, offset: usize, is_end: bool) -> bool {
        let length = self.text(block_index).len();
        if offset == 0 || offset == length {
            return true;
        }
        let locale = locale_for_position(
            self.main_thread,
            self.searchable_text,
            BlockPosition { block_index, offset },
            is_end,
        );
        let text = &self.searchable_text.blocks[block_index].text;
        self.segmenters
            .entry((block_index, locale))
            .or_insert_with_key(|(_, locale)| WordSegmenter::new(locale, text))
            .is_boundary(offset)
    }

    fn skip_whitespace_forward(&self, mut position: BlockPosition) -> BlockPosition {
        let block_count = self.searchable_text.blocks.len();
        while position.block_index < block_count {
            let text = self.text(position.block_index);
            while position.offset < text.len() {
                let code_point = code_point_at(text, position.offset);
                if !has_white_space_property(code_point) {
                    return position;
                }
                position.offset += if code_point > 0xffff { 2 } else { 1 };
            }
            position.block_index += 1;
            if position.block_index < block_count {
                position.offset = 0;
            }
        }
        position
    }

    fn skip_whitespace_backward(&self, mut position: BlockPosition) -> BlockPosition {
        loop {
            let text = self.text(position.block_index);
            while position.offset > 0 {
                let previous = previous_code_point_offset(text, position.offset);
                if !has_white_space_property(code_point_at(text, previous)) {
                    return position;
                }
                position.offset = previous;
            }
            if position.block_index == 0 {
                return position;
            }
            position.block_index -= 1;
            position.offset = self.text(position.block_index).len();
        }
    }

    fn term_matches_at(&self, term: &[u16], position: BlockPosition) -> Option<BlockPosition> {
        if position.block_index >= self.searchable_text.blocks.len() {
            return None;
        }
        let mut searcher = self.collator.substring_searcher(self.text(position.block_index), term);
        let (start, end) = searcher.find_from(position.offset)?;
        if start != position.offset {
            return None;
        }
        Some(BlockPosition {
            block_index: position.block_index,
            offset: end,
        })
    }

    fn term_matches_ending_at(&mut self, term: &[u16], end: BlockPosition) -> bool {
        if end.block_index >= self.searchable_text.blocks.len() {
            return false;
        }
        let mut searcher = self.collator.substring_searcher(self.text(end.block_index), term);
        let mut found = searcher.find_from(0);
        while let Some((match_start, match_end)) = found
            && match_start <= end.offset
        {
            if match_end == end.offset && self.is_word_boundary(end.block_index, match_start, false) {
                return true;
            }
            found = searcher.find_from(match_start + 1);
        }
        false
    }

    fn find_end_term(
        &mut self,
        term: &[u16],
        start: BlockPosition,
        require_word_end: bool,
        suffix: Option<&[u16]>,
    ) -> Option<SelectedTextRange> {
        for block_index in start.block_index..self.searchable_text.blocks.len() {
            let mut searcher = self.collator.substring_searcher(self.text(block_index), term);
            let search_start = if block_index == start.block_index {
                start.offset
            } else {
                0
            };
            let mut found = searcher.find_from(search_start);
            while let Some((match_start, match_end)) = found {
                found = searcher.find_from(match_start + 1);
                if !self.is_word_boundary(block_index, match_start, false) {
                    continue;
                }
                if require_word_end && !self.is_word_boundary(block_index, match_end, true) {
                    continue;
                }
                if let Some(suffix) = suffix {
                    let suffix_start = self.skip_whitespace_forward(BlockPosition {
                        block_index,
                        offset: match_end,
                    });
                    let Some(suffix_end) = self.term_matches_at(suffix, suffix_start) else {
                        continue;
                    };
                    if !self.is_word_boundary(suffix_end.block_index, suffix_end.offset, true) {
                        continue;
                    }
                }
                return Some(SelectedTextRange {
                    start: BlockPosition {
                        block_index,
                        offset: match_start,
                    },
                    end: BlockPosition {
                        block_index,
                        offset: match_end,
                    },
                });
            }
        }
        None
    }

    /// How many places `directive` matches, counting up to `limit`.
    fn count(&mut self, directive: &TextDirective, limit: usize) -> usize {
        let mut match_count = 0;
        for block_index in 0..self.searchable_text.blocks.len() {
            let mut start_searcher = self
                .collator
                .substring_searcher(self.text(block_index), &directive.start);
            let mut found = start_searcher.find_from(0);
            while let Some((start_match_start, start_match_end)) = found {
                found = start_searcher.find_from(start_match_start + 1);
                if directive.prefix.is_none() && !self.is_word_boundary(block_index, start_match_start, false) {
                    continue;
                }
                if (directive.end.is_some() || directive.suffix.is_none())
                    && !self.is_word_boundary(block_index, start_match_end, true)
                {
                    continue;
                }

                if let Some(prefix) = &directive.prefix {
                    let prefix_end = self.skip_whitespace_backward(BlockPosition {
                        block_index,
                        offset: start_match_start,
                    });
                    if !self.term_matches_ending_at(prefix, prefix_end) {
                        continue;
                    }
                }

                let mut range_end = BlockPosition {
                    block_index,
                    offset: start_match_end,
                };
                if let Some(end) = &directive.end {
                    let Some(end_match) =
                        self.find_end_term(end, range_end, directive.suffix.is_none(), directive.suffix.as_deref())
                    else {
                        continue;
                    };
                    range_end = end_match.end;
                }

                if let Some(suffix) = &directive.suffix {
                    let suffix_start = self.skip_whitespace_forward(range_end);
                    let Some(suffix_end) = self.term_matches_at(suffix, suffix_start) else {
                        continue;
                    };
                    if !self.is_word_boundary(suffix_end.block_index, suffix_end.offset, true) {
                        continue;
                    }
                }

                match_count += 1;
                if match_count >= limit {
                    return match_count;
                }
            }
        }
        match_count
    }
}

/// The fragment of a URL whose fragment is `current_fragment`, with the text directive `generated_directive`: it keeps
/// the ordinary fragment and the directives it holds that are not text directives.
fn fragment_with_text_directive(current_fragment: Option<&[u8]>, generated_directive: &str) -> Vec<u8> {
    let mut ordinary_fragment: &[u8] = b"";
    let mut retained_directives = Vec::new();
    if let Some(fragment) = current_fragment {
        match fragment.windows(3).position(|window| window == b":~:") {
            Some(delimiter) => {
                ordinary_fragment = &fragment[..delimiter];
                for parameter in split_keeping_empty(&fragment[delimiter + 3..], b'&') {
                    if !parameter.starts_with(b"text=") && !parameter.is_empty() {
                        retained_directives.push(parameter);
                    }
                }
            }
            None => ordinary_fragment = fragment,
        }
    }

    let mut new_fragment = ordinary_fragment.to_vec();
    new_fragment.extend_from_slice(b":~:");
    for parameter in retained_directives {
        new_fragment.extend_from_slice(parameter);
        new_fragment.push(b'&');
    }
    new_fragment.extend_from_slice(generated_directive.as_bytes());
    new_fragment
}

/// The fragment of a URL whose fragment is `current_fragment` with a text directive for the selection of `document`
/// from `selection_start` to `selection_end`, which is eligible for text fragment generation, or none where no text
/// directive indicates the selection alone.
#[allow(clippy::too_many_arguments, reason = "the steps take these inputs")]
pub(super) fn generate_text_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    (selection_start, selection_end): (BoundaryPoint, BoundaryPoint),
    document_language: Vec<u16>,
    current_fragment: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let searchable_text = SearchableText::collect(main_thread, document, host, read, document_language)?;
    let mut selected_range =
        map_range_to_searchable_text(main_thread, selection_start, selection_end, &searchable_text)?;

    trim_whitespace(&mut selected_range, &searchable_text);
    if !position_is_before(selected_range.start, selected_range.end) {
        return None;
    }
    expand_to_word_boundaries(main_thread, &mut selected_range, &searchable_text);

    let (adjusted_start, adjusted_end) = dom_range_for_positions(main_thread, &searchable_text, selected_range)?;
    if !selection_is_eligible_for_text_fragment_generation(main_thread, document, adjusted_start, adjusted_end) {
        return None;
    }
    let main_thread: &MainThread<'_> = main_thread;

    let start_block_index = selected_range.start.block_index;
    let end_block_index = selected_range.end.block_index;
    let start_text = &searchable_text.blocks[start_block_index].text;
    let end_text = &searchable_text.blocks[end_block_index].text;

    // https://wicg.github.io/scroll-to-text-fragment/#prefer-exact-matching-to-range-based
    // Prefer to specify the entire string where practical. This ensures that if the destination page is removed or
    // changed, the intended destination can still be derived from the URL itself.
    //
    // Text snippets shorter than 300 characters are encouraged to be encoded using an exact match. Above this limit,
    // the UA can encode the string as a range-based match.
    let selected_text = text_for_positions(&searchable_text, selected_range.start, selected_range.end);
    let mut directive = TextDirective::default();
    if start_block_index == end_block_index && length_in_code_points(&selected_text) <= 300 {
        directive.start = selected_text;
    } else {
        let start_words = word_spans(
            start_text,
            &locale_for_position(main_thread, &searchable_text, selected_range.start, false),
        );
        let end_words = word_spans(
            end_text,
            &locale_for_position(main_thread, &searchable_text, selected_range.end, true),
        );

        let in_one_block = start_block_index == end_block_index;
        let start_words_end = if in_one_block {
            selected_range.end.offset
        } else {
            start_text.len()
        };
        let selected_start_words: Vec<WordSpan> = start_words
            .into_iter()
            .filter(|word| word.end > selected_range.start.offset && word.start < start_words_end)
            .collect();
        let end_words_start = if in_one_block { selected_range.start.offset } else { 0 };
        let selected_end_words: Vec<WordSpan> = end_words
            .into_iter()
            .filter(|word| word.end > end_words_start && word.start < selected_range.end.offset)
            .collect();
        if selected_start_words.is_empty() || selected_end_words.is_empty() {
            return None;
        }

        let mut start_word_count = selected_start_words.len().min(3);
        let mut end_word_count = selected_end_words.len().min(3);
        if in_one_block {
            if selected_start_words.len() < 2 {
                return None;
            }
            start_word_count = start_word_count.min(selected_start_words.len() / 2);
            end_word_count = end_word_count.min(selected_end_words.len() - start_word_count);
        }
        let start_end = selected_start_words[start_word_count - 1].end;
        let end_start = selected_end_words[selected_end_words.len() - end_word_count].start;
        directive.start = start_text[selected_range.start.offset..start_end].to_vec();
        directive.end = Some(end_text[end_start..selected_range.end.offset].to_vec());
    }

    let mut counter = MatchCounter {
        main_thread,
        searchable_text: &searchable_text,
        collator: Collator::for_base_character_search(),
        segmenters: HashMap::new(),
    };
    let mut candidate_matches_selection = |candidate: &TextDirective| {
        let mut search_context = TextDirectiveSearchContext::new();
        let found = find_a_range_from_a_text_directive(main_thread, &searchable_text, candidate, &mut search_context)
            .and_then(|found| dom_range_of_match(main_thread, &searchable_text, found));
        found == Some((adjusted_start, adjusted_end)) && counter.count(candidate, 2) == 1
    };

    // https://wicg.github.io/scroll-to-text-fragment/#use-context-only-when-necessary
    // Where a text snippet is long enough and unique, a UAs are encouraged to avoid adding superfluous context terms.
    //
    // Use context only if one of the following is true:
    // * The UA determines the quoted text is ambiguous
    // * The quoted text contains 3 or fewer words
    let mut selected_word_count = 0;
    for block_index in start_block_index..=end_block_index {
        let text = &searchable_text.blocks[block_index].text;
        let locale = locale_for_position(
            main_thread,
            &searchable_text,
            BlockPosition { block_index, offset: 0 },
            false,
        );
        let lower_bound = if block_index == start_block_index {
            selected_range.start.offset
        } else {
            0
        };
        let upper_bound = if block_index == end_block_index {
            selected_range.end.offset
        } else {
            text.len()
        };
        selected_word_count += word_spans(text, &locale)
            .into_iter()
            .filter(|word| word.end > lower_bound && word.start < upper_bound)
            .count();
    }

    let needs_context = selected_word_count <= 3 || !candidate_matches_selection(&directive);
    if needs_context {
        let find_prefix_words = || -> Option<(usize, Vec<WordSpan>)> {
            for block_index in (0..=start_block_index).rev() {
                let text = &searchable_text.blocks[block_index].text;
                let upper_bound = if block_index == start_block_index {
                    selected_range.start.offset
                } else {
                    text.len()
                };
                let locale = locale_for_position(
                    main_thread,
                    &searchable_text,
                    BlockPosition {
                        block_index,
                        offset: upper_bound,
                    },
                    true,
                );
                let mut words = word_spans(text, &locale);
                words.retain(|word| word.end <= upper_bound);
                if !words.is_empty() {
                    return Some((block_index, words));
                }
            }
            None
        };

        let find_suffix_words = || -> Option<(usize, Vec<WordSpan>)> {
            for block_index in end_block_index..searchable_text.blocks.len() {
                let text = &searchable_text.blocks[block_index].text;
                let lower_bound = if block_index == end_block_index {
                    selected_range.end.offset
                } else {
                    0
                };
                let locale = locale_for_position(
                    main_thread,
                    &searchable_text,
                    BlockPosition {
                        block_index,
                        offset: lower_bound,
                    },
                    false,
                );
                let mut words = word_spans(text, &locale);
                words.retain(|word| word.start >= lower_bound);
                if !words.is_empty() {
                    return Some((block_index, words));
                }
            }
            None
        };

        let prefix_context = find_prefix_words();
        let suffix_context = find_suffix_words();
        let (prefix_block, prefix_words) = match &prefix_context {
            Some((block_index, words)) => (&searchable_text.blocks[*block_index].text[..], &words[..]),
            None => (&[][..], &[][..]),
        };
        let (suffix_block, suffix_words) = match &suffix_context {
            Some((block_index, words)) => (&searchable_text.blocks[*block_index].text[..], &words[..]),
            None => (&[][..], &[][..]),
        };
        let prefix_of_words = |count: usize| {
            let start = prefix_words[prefix_words.len() - count].start;
            let end = prefix_words[prefix_words.len() - 1].end;
            prefix_block[start..end].to_vec()
        };
        let suffix_of_words = |count: usize| {
            let start = suffix_words[0].start;
            let end = suffix_words[count - 1].end;
            suffix_block[start..end].to_vec()
        };

        let mut found_context = None;
        'context: for context_word_count in 1..=20usize {
            if context_word_count <= 10 && context_word_count <= prefix_words.len() {
                let mut candidate = directive.clone();
                candidate.prefix = Some(prefix_of_words(context_word_count));
                if candidate_matches_selection(&candidate) {
                    found_context = Some(candidate);
                    break 'context;
                }
            }
            if context_word_count <= 10 && context_word_count <= suffix_words.len() {
                let mut candidate = directive.clone();
                candidate.suffix = Some(suffix_of_words(context_word_count));
                if candidate_matches_selection(&candidate) {
                    found_context = Some(candidate);
                    break 'context;
                }
            }

            let minimum_prefix_word_count = if context_word_count > 10 {
                context_word_count - 10
            } else {
                1
            };
            let maximum_prefix_word_count = (context_word_count - 1).min(10);
            for prefix_word_count in minimum_prefix_word_count..=maximum_prefix_word_count {
                let suffix_word_count = context_word_count - prefix_word_count;
                if prefix_word_count > prefix_words.len() || suffix_word_count > suffix_words.len() {
                    continue;
                }

                let mut candidate = directive.clone();
                candidate.prefix = Some(prefix_of_words(prefix_word_count));
                candidate.suffix = Some(suffix_of_words(suffix_word_count));
                if candidate_matches_selection(&candidate) {
                    found_context = Some(candidate);
                    break 'context;
                }
            }
        }
        directive = found_context?;
    }

    Some(fragment_with_text_directive(
        current_fragment,
        &serialize_text_directive(&directive),
    ))
}
