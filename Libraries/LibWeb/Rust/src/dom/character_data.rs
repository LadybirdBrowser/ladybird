/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Replacing the data of a CharacterData node, and what follows from it.
//! https://dom.spec.whatwg.org/#concept-cd-replace

use super::hooks;
use super::insert::insert;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::mark_box_of_changed_text;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::mutation_observers::MutationRecordFacts;
use super::mutation_observers::MutationRecordType;
use super::mutation_observers::queue_a_mutation_record;
use super::node_core::DOCUMENT_HAS_EDITING_HISTORY;
use super::node_core::DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT;
use super::node_core::NodeType;
use super::node_objects::create_text;
use super::node_ref::NodeRef;
use super::queries::concatenated_data;
use super::range::adjust_live_ranges_for_normalize;
use super::range::adjust_live_ranges_for_replaced_data;
use super::range::adjust_live_ranges_for_split_text;
use super::rare_extras::RareExtras;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use super::remove::remove;
use super::rooted_nodes::RootedNodes;
use super::strings::BorrowedString;
use super::strings::StringField;
use super::strings::raw_strings_equal;
use super::strings::units_are_ascii_whitespace;
use super::strings::units_end_in_ascii_whitespace;
use super::tree_version::bump_character_data_version;
use crate::css::style::dom_inputs;
use crate::css::style::language_inputs::invalidate_style_after_text_change_under;
use crate::dom::entry_node::EntryNode;
use crate::editing::algorithms::is_text;
use crate::editing::document_editing::EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK;
use crate::editing::history;
use crate::stage::MainThread;
use crate::unicode::Segmenter;
use crate::unicode::SegmenterGranularity;
use ak::Utf16StringUnits;
use core::cell::OnceCell;

/// The data `data` with `count` code units from `offset` on replaced by `replacement`.
pub(crate) fn replaced_data(
    data: &Utf16StringUnits<'_>,
    offset: usize,
    count: usize,
    replacement: &Utf16StringUnits<'_>,
) -> ak::Utf16String {
    use Utf16StringUnits::*;
    if let (Ascii(data_bytes) | Latin1(data_bytes), Ascii(replacement_bytes) | Latin1(replacement_bytes)) =
        (data, replacement)
    {
        let pieces = [&data_bytes[..offset], *replacement_bytes, &data_bytes[offset + count..]];
        let length = pieces.iter().map(|piece| piece.len()).sum();
        // OPTIMIZATION: Every piece of data that is known to be ASCII is ASCII, which spares a pass over a piece that
        //               can be much longer than the replacement.
        let data_is_ascii = matches!(data, Ascii(_)) || (pieces[0].is_ascii() && pieces[2].is_ascii());
        let is_ascii = data_is_ascii && (matches!(replacement, Ascii(_)) || pieces[1].is_ascii());
        return ak::Utf16String::from_latin1_concatenation(length, is_ascii, pieces);
    }
    fn push(code_units: &mut Vec<u16>, units: &Utf16StringUnits<'_>, range: core::ops::Range<usize>) {
        match units {
            Ascii(units) | Latin1(units) => code_units.extend(units[range].iter().map(|&unit| u16::from(unit))),
            Utf16(units) => code_units.extend_from_slice(&units[range]),
        }
    }
    let data_length = data.len();
    let replacement_length = replacement.len();
    let mut code_units = Vec::with_capacity(data_length - count + replacement_length);
    push(&mut code_units, data, 0..offset);
    push(&mut code_units, replacement, 0..replacement_length);
    push(&mut code_units, data, offset + count..data_length);
    ak::Utf16String::from_utf16(&code_units)
}

/// https://dom.spec.whatwg.org/#concept-cd-replace
/// Answers false where it throws an "IndexSizeError" DOMException. `data_string` is a string with the code units of
/// `data`, where the caller has one, which a replacement of the whole data shares.
pub(crate) fn replace_data(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    offset: usize,
    count: usize,
    data: Utf16StringUnits<'_>,
    data_string: Option<BorrowedString>,
) -> bool {
    let field = core::ptr::from_ref(node.read(main_thread).data());
    // SAFETY: The node is live, and keeps its data until it is replaced below.
    let old_units = unsafe { (*field).units() };

    // 1. Let length be node's length.
    let length = old_units.len();

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if offset > length {
        return false;
    }

    // 3. If offset + count is greater than length, then set count to length − offset.
    let count = count.min(length - offset);

    // 4. Queue a mutation record of "characterData" for node with null, null, node's data, « », « », null, and null.
    // NB: Queued below, once the data is replaced and the live ranges have moved, so that DevTools and the document's
    //     translator, which hear of the record, see the node as it ends up.

    // 5. Insert data into node's data after offset code units.
    // 6. Let deleteOffset be offset + data's length.
    // 7. Starting from deleteOffset code units, remove count code units from node's data.
    let data_length = data.len();
    let new_data = match data_string {
        Some(data_string) if offset == 0 && count == length => data_string.to_utf16_string(),
        _ => replaced_data(&old_units, offset, count, &data),
    };
    // SAFETY: The node is live, nothing borrows its data past here, as old_units is not read again, and the old and the
    //         new data are live strings.
    let (old_data, data_changed) = unsafe {
        let old_data = (*field).replace(new_data);
        let data_changed = !raw_strings_equal(old_data.raw_identity(), (*field).raw());
        (old_data, data_changed)
    };

    let document_flags = node.document_core().flags();
    let range_to_skip = match !data_changed
        && document_flags & DOCUMENT_PRESERVES_SELECTION_OFFSETS_DURING_IDENTICAL_REPLACEMENT != 0
    {
        true => crate::selection::core::selection_range_of(node.document()),
        false => None,
    };

    // 8. For each live range whose start node is node and start offset is greater than offset but less than or equal
    //    to offset + count: set its start offset to offset.
    // 9. For each live range whose end node is node and end offset is greater than offset but less than or equal to
    //    offset + count: set its end offset to offset.
    // 10. For each live range whose start node is node and start offset is greater than offset + count: increase its
    //     start offset by data's length and decrease it by count.
    // 11. For each live range whose end node is node and end offset is greater than offset + count: increase its end
    //     offset by data's length and decrease it by count.
    adjust_live_ranges_for_replaced_data(
        main_thread,
        node.read(main_thread),
        offset,
        count,
        data_length,
        // SAFETY: The selection keeps its range alive, and nothing changes it until the live ranges are moved.
        range_to_skip.map(|range| unsafe { range.as_ref() }.core()),
    );

    // NB: Step 4.
    let facts = MutationRecordFacts {
        name: 0,
        namespace_uri: 0,
        old_value: old_data.raw_identity(),
        record_type: MutationRecordType::CharacterData,
        old_value_is_null: false,
    };
    queue_a_mutation_record(main_thread, node, &facts, &[], &[], None, None);

    // NB: Mutations during a recorded editing command must go through the Editing proxy functions.
    if document_flags & DOCUMENT_HAS_EDITING_HISTORY != 0 {
        history::notify_dom_mutation(node.document());
    }

    if data_changed {
        // A spelling marker covers the text it was flagged on: Data replaced around it moves it, and data replaced
        // inside it ends it.
        if node.has_spelling_markers()
            && crate::editing::spelling::did_replace_data(node.document(), node, offset, count, data_length)
        {
            super::document_highlights::spelling_markers_changed(main_thread, node.document());
        }
        // NB: Only a document whose writing suggestion follows the caret has one showing.
        if node
            .document()
            .document_core()
            .has_style_flag(super::node_core::DOCUMENT_STYLE_EDITING_FOLLOWS_CARET)
            && crate::editing::writing_suggestions::did_change_text(node.document(), node)
        {
            hooks::queue_user_edit_tasks(
                main_thread,
                node.document(),
                EDITING_TASK_WRITING_SUGGESTION_SELECTION_CHECK,
            );
        }
    }

    // 12. If node is a ProcessingInstruction node and piAttributesAlreadyUpdated is false, then update attributes from
    //     data given node.
    // FIXME: Update the attributes of a ProcessingInstruction node from its data.

    // 13. If node's parent is non-null, then run the children changed steps for node's parent.
    if let Some(parent) = node.parent() {
        hooks::children_changed_by_mutation(main_thread, parent, node);
    }

    // OPTIMIZATION: Data replaced with the same data leaves the rest as it is.
    if data_changed {
        did_replace_data(main_thread, node, &old_data);
    }
    true
}

/// What replacing the data of `node` with other data does to its style and its layout.
fn did_replace_data(main_thread: &mut MainThread<'_>, node: NodeRef, old_data: &ak::Utf16String) {
    if is_text(node) {
        let old_units = old_data.as_units();
        let new_units = node.read(main_thread).data().units();
        let whitespace_only_changed = units_are_ascii_whitespace(old_units) != units_are_ascii_whitespace(new_units);
        let trailing_whitespace_changed =
            units_end_in_ascii_whitespace(old_units) != units_end_in_ascii_whitespace(new_units);

        // A text node holding nothing leaves its parent `:empty`, so data arriving in it or leaving it moves the
        // parent's emptiness without any node being created or destroyed.
        if let Some(parent) = node.parent().filter(|parent| parent.is_element()) {
            dom_inputs::record_element_emptiness_changed(
                main_thread,
                parent,
                node,
                !old_units.is_empty(),
                !new_units.is_empty(),
            );
        }

        // NB: Called during DOM text mutation, layout is stale.
        mark_box_of_changed_text(main_thread, node);
        // White space alone may render as nothing, so a text that turns into it or out of it may gain or lose its box.
        // So may white space text after it, which renders nothing after text ending in collapsible white space.
        if node.is_connected()
            && (whitespace_only_changed
                || (trailing_whitespace_changed && whitespace_text_may_follow(main_thread, node)))
        {
            if !node.core().has_layout_box() {
                set_needs_layout_tree_update(main_thread, node, LayoutTreeUpdateReason::WhitespaceTextBoxChange);
            } else if whitespace_only_changed {
                set_needs_layout_tree_update(main_thread, node, LayoutTreeUpdateReason::CharacterDataReplaceData);
            }
            if let Some(parent) = node.parent() {
                set_needs_layout_tree_update(main_thread, parent, LayoutTreeUpdateReason::WhitespaceTextBoxChange);
            }
        }
    }

    bump_character_data_version(main_thread, node);
    update_segmenters(main_thread, node);

    if !is_text(node) {
        return;
    }
    if let Some(parent) = node.parent().filter(|parent| parent.is_element()) {
        invalidate_style_after_text_change_under(main_thread, parent);
    }
    dom_inputs::record_text_data_change(node.read(main_thread));
}

/// Whether white space text may follow `node` among the boxes of its parent, with no in-flow box between them.
fn whitespace_text_may_follow(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    for sibling in core::iter::successors(node.next_sibling(), |sibling| sibling.next_sibling()) {
        if is_text(sibling) {
            return units_are_ascii_whitespace(sibling.read(main_thread).data().units());
        }
        let Some(style) = sibling
            .read(main_thread)
            .as_element()
            .and_then(|element| element.installed_style())
        else {
            continue;
        };
        let values = style.computed_values();
        // The children of a display: contents element continue the boxes before it.
        if values.display().is_contents() {
            return true;
        }
        if !values.display().is_none() && !values.is_floating() && !values.is_absolutely_positioned() {
            return false;
        }
    }
    false
}

/// The segmenters of the data of a Text node, each made the first time it is asked for.
#[derive(Default)]
pub(super) struct SegmentersField {
    grapheme: OnceCell<Segmenter>,
    word: OnceCell<Segmenter>,
}

/// The segmenters of `node`, a Text node or a document.
fn segmenters_of<'a>(main_thread: &mut MainThread<'_>, node: NodeRef) -> &'a SegmentersField {
    &ensure_rare_extras(main_thread, node).ensure_rarer().segmenters
}

/// The segmenter of the data of the Text node `text` into grapheme clusters.
pub(crate) fn grapheme_segmenter<'a>(main_thread: &mut MainThread<'_>, text: NodeRef) -> &'a Segmenter {
    segmenters_of(main_thread, text).grapheme.get_or_init(|| {
        // OPTIMIZATION: Cloning a segmenter is much cheaper than making one, so the document keeps one to clone.
        let segmenter = segmenters_of(main_thread, text.document())
            .grapheme
            .get_or_init(|| Segmenter::new(&[], SegmenterGranularity::Grapheme))
            .clone();
        segmenter.set_text(&text.read(main_thread).data().units());
        segmenter
    })
}

/// The segmenter of the data of the Text node `text` into words.
pub(crate) fn word_segmenter<'a>(main_thread: &mut MainThread<'_>, text: NodeRef) -> &'a Segmenter {
    segmenters_of(main_thread, text).word.get_or_init(|| {
        // OPTIMIZATION: As in grapheme_segmenter().
        let segmenter = segmenters_of(main_thread, text.document())
            .word
            .get_or_init(|| Segmenter::new(&[], SegmenterGranularity::Word))
            .clone();
        set_text_of_word_segmenter(main_thread, text, &segmenter);
        segmenter
    })
}

fn set_text_of_word_segmenter(main_thread: &MainThread<'_>, text: NodeRef, segmenter: &Segmenter) {
    let units = text.read(main_thread).data().units();
    // INTEROP: Like in other browsers, a password is a single word. Moving, selecting or deleting by word would
    //          otherwise give away where it has spaces and punctuation.
    if text.core().is_password_input_text() {
        segmenter.set_text(&Utf16StringUnits::Ascii(&vec![b'x'; units.len()]));
        return;
    }
    segmenter.set_text(&units);
}

/// Has the segmenters `text` keeps segment its new data.
fn update_segmenters(main_thread: &MainThread<'_>, text: NodeRef) {
    let Some(rarer) = rare_extras(text).and_then(RareExtras::rarer) else {
        return;
    };
    if let Some(segmenter) = rarer.segmenters.grapheme.get() {
        segmenter.set_text(&text.read(main_thread).data().units());
    }
    if let Some(segmenter) = rarer.segmenters.word.get() {
        set_text_of_word_segmenter(main_thread, text, segmenter);
    }
}

/// The code units of the view C++ passes for `latin1`, `utf16` and `length`: `length` Latin-1 code units at `latin1`
/// where it is not null, and UTF-16 code units at `utf16` otherwise.
///
/// # Safety
///
/// The code units must be live for the lifetime the caller picks.
#[inline(always)]
pub(crate) unsafe fn units_of_view<'a>(latin1: *const u8, utf16: *const u16, length: usize) -> Utf16StringUnits<'a> {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        match latin1.is_null() {
            false => Utf16StringUnits::Latin1(ak::slice_from_raw_parts(latin1, length)),
            true => Utf16StringUnits::Utf16(ak::slice_from_raw_parts(utf16, length)),
        }
    }
}

/// "Replace data" of the CharacterData node, with the data whose code units C++ passes as a view of `length` Latin-1
/// code units at `latin1`, where it is not null, or UTF-16 code units at `utf16`, and that is the string whose raw word
/// is `data_string`, where it is not 0. Answers false where it throws an "IndexSizeError" DOMException.
/// https://dom.spec.whatwg.org/#concept-cd-replace
///
/// # Safety
///
/// The node must be a live CharacterData node, the code units live for the call, `data_string` the raw word of a live
/// string with those code units or 0, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_replace_data(
    node: EntryNode<'_>,
    offset: usize,
    count: usize,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    data_string: usize,
) -> bool {
    let (mut main_thread, node) = node.enter();
    // SAFETY: The code units and the string are live for the call.
    let (data, data_string) = unsafe {
        (
            units_of_view(latin1, utf16, length),
            (data_string != 0).then(|| BorrowedString::from_raw(data_string)),
        )
    };
    replace_data(&mut main_thread, node, offset, count, data, data_string)
}

/// "Substring data" of the CharacterData node with `offset` and `count`, or none where it throws an "IndexSizeError"
/// DOMException.
/// https://dom.spec.whatwg.org/#concept-cd-substring
pub(super) fn substring_data(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    offset: usize,
    count: usize,
) -> Option<ak::Utf16String> {
    let data = node.read(main_thread).data();
    let units = data.units();

    // 1. Let length be node's length.
    let length = units.len();

    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if offset > length {
        return None;
    }

    Some(substring_of_data(data, offset, count))
}

/// Steps 3 and 4 of "substring data" of the data `data` with `offset`, which is at most its length, and `count`.
/// https://dom.spec.whatwg.org/#concept-cd-substring
pub(crate) fn substring_of_data(data: &StringField, offset: usize, count: usize) -> ak::Utf16String {
    let units = data.units();
    let length = units.len();
    // 3. If offset + count is greater than length, return a string whose value is the code units from the offsetth
    //    code unit to the end of node's data, and then return.
    // 4. Return a string whose value is the code units from the offsetth code unit to the offset+countth code unit in
    //    node's data.
    let end = offset + count.min(length - offset);
    match units {
        // OPTIMIZATION: The whole data is the data's own string.
        _ if offset == 0 && end == length => data.to_utf16_string(),
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            let piece = &units[offset..end];
            ak::Utf16String::from_latin1_concatenation(piece.len(), piece.is_ascii(), [piece])
        }
        Utf16StringUnits::Utf16(units) => ak::Utf16String::from_utf16(&units[offset..end]),
    }
}

/// Steps 3 to 9 of splitting the Text node `node` at `offset`, which the caller checked against its length. Answers
/// none where step 8 throws an IndexSizeError.
/// https://dom.spec.whatwg.org/#concept-text-split
pub(crate) fn split_text_after_checking_offset(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    offset: usize,
) -> Option<NodeRef> {
    // 3. Let count be length minus offset.
    let data = node.read(main_thread).data();
    let count = data.units().len() - offset;

    // 4. Let new data be the result of substringing data with node node, offset offset, and count count.
    let new_data = substring_of_data(data, offset, count);

    // 5. Let new node be a new Text node, with the same node document as node. Set new node's data to new data.
    let new_node = create_text(main_thread, node, new_data);

    // 6. Let parent be node's parent.
    // 7. If parent is not null, then:
    if let Some(parent) = node.parent() {
        // 1. Insert new node into parent before node's next sibling.
        insert(main_thread, new_node, &[new_node], parent, node.next_sibling(), false);

        // 2. For each live range whose start node is node and start offset is greater than offset, set its start node
        //    to new node and decrease its start offset by offset.
        // 3. For each live range whose end node is node and end offset is greater than offset, set its end node to new
        //    node and decrease its end offset by offset.
        // 4. For each live range whose start node is parent and start offset is equal to the index of node plus 1,
        //    increase its start offset by 1.
        // 5. For each live range whose end node is parent and end offset is equal to the index of node plus 1, increase
        //    its end offset by 1.
        adjust_live_ranges_for_split_text(
            main_thread,
            node.read(main_thread),
            new_node.read(main_thread),
            offset,
            parent.read(main_thread),
        );
    }

    // 8. Replace data with node node, offset offset, count count, and data the empty string.
    if !replace_data(main_thread, node, offset, count, Utf16StringUnits::Ascii(&[]), None) {
        return None;
    }

    // 9. Return new node.
    Some(new_node)
}

/// Whether `node` is an exclusive Text node, a Text node that is not a CDATASection node.
/// https://dom.spec.whatwg.org/#exclusive-text-node
#[inline(always)]
fn is_exclusive_text(node: NodeRef) -> bool {
    node.node_type() == NodeType::TEXT_NODE
}

/// The contiguous exclusive Text nodes of `node`, excluding itself, in tree order.
/// https://dom.spec.whatwg.org/#contiguous-exclusive-text-nodes
fn contiguous_exclusive_text_nodes_excluding_itself(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    // The contiguous exclusive Text nodes of a node node are node, node's previous sibling exclusive Text node, if any,
    // and its contiguous exclusive Text nodes, and node's next sibling exclusive Text node, if any, and its contiguous
    // exclusive Text nodes, avoiding any duplicates.
    let mut first = node;
    while let Some(previous) = first.previous_sibling().filter(|&previous| is_exclusive_text(previous)) {
        first = previous;
    }
    let mut current = Some(first);
    core::iter::from_fn(move || {
        loop {
            let candidate = current?;
            current = candidate.next_sibling().filter(|&next| is_exclusive_text(next));
            if candidate != node {
                return Some(candidate);
            }
        }
    })
}

/// The length of the CharacterData node `node`.
/// https://dom.spec.whatwg.org/#concept-node-length
#[inline(always)]
fn length_of(main_thread: &MainThread<'_>, node: NodeRef) -> usize {
    node.read(main_thread).data().units().len()
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
/// `nodes` is an empty list that holds the descendant exclusive Text nodes, which the steps remove from their trees.
pub(super) fn normalize(main_thread: &mut MainThread<'_>, this: NodeRef, nodes: &mut RootedNodes<'_>) {
    // The normalize() method steps are to run these steps for each descendant exclusive Text node node of this:
    // NB: The nodes are collected first, as the steps change the tree.
    let mut current = this.first_child();
    while let Some(node) = current {
        if is_exclusive_text(node) {
            nodes.push(node);
        }
        current = node.next_in_subtree(this);
    }

    for index in 0..nodes.len() {
        let node = nodes.get(index);

        // NB: A node that an earlier node merged removed from its parent is no longer a descendant of this.
        if node.parent().is_none() {
            continue;
        }

        // 1. Let length be node's length.
        let mut length = length_of(main_thread, node);

        // 2. If length is zero, then remove node and continue with the next exclusive Text node, if any.
        if length == 0 {
            remove(main_thread, node, false);
            continue;
        }

        // 3. Let data be the concatenation of the data of node's contiguous exclusive Text nodes (excluding itself), in
        //    tree order.
        let data = concatenated_data(main_thread, contiguous_exclusive_text_nodes_excluding_itself(node));

        // 4. Replace data with node node, offset length, count 0, and data data.
        let data_units = data.as_units();
        let replaced = replace_data(main_thread, node, length, 0, data_units, None);
        debug_assert!(replaced, "the offset is the node's length");
        drop(data);

        // 5. Let currentNode be node's next sibling.
        let mut current_node = node.next_sibling();

        // 6. While currentNode is an exclusive Text node:
        while let Some(text) = current_node.filter(|&current_node| is_exclusive_text(current_node)) {
            // 1. For each live range whose start node is currentNode: add length to its start offset and set its start
            //    node to node.
            // 2. For each live range whose end node is currentNode: add length to its end offset and set its end node
            //    to node.
            // 3. For each live range whose start node is currentNode's parent and start offset is currentNode's index:
            //    set its start node to node and its start offset to length.
            // 4. For each live range whose end node is currentNode's parent and end offset is currentNode's index: set
            //    its end node to node and its end offset to length.
            adjust_live_ranges_for_normalize(main_thread, node.read(main_thread), text.read(main_thread), length);

            // 5. Add currentNode's length to length.
            length += length_of(main_thread, text);

            // 6. Set currentNode to its next sibling.
            current_node = text.next_sibling();
        }

        // 7. Remove node's contiguous exclusive Text nodes (excluding itself), in tree order.
        // NB: Each removal changes the siblings, so the first one left is removed until none is.
        while let Some(text) = contiguous_exclusive_text_nodes_excluding_itself(node).next() {
            remove(main_thread, text, false);
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
pub(super) fn whole_text(main_thread: &MainThread<'_>, node: NodeRef) -> ak::Utf16String {
    // The wholeText getter steps are to return the concatenation of the data of the contiguous Text nodes of this, in
    // tree order.
    // https://dom.spec.whatwg.org/#contiguous-text-nodes
    // The contiguous Text nodes of a node node are node, node's previous sibling Text node, if any, and its contiguous
    // Text nodes, and node's next sibling Text node, if any, and its contiguous Text nodes, avoiding any duplicates.
    let mut first = node;
    while let Some(previous) = first.previous_sibling().filter(|node| is_text(*node)) {
        first = previous;
    }
    let mut current = Some(first);
    let nodes = core::iter::from_fn(move || {
        let node = current?;
        current = node.next_sibling().filter(|node| is_text(*node));
        Some(node)
    });
    concatenated_data(main_thread, nodes)
}
