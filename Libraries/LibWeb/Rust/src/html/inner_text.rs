/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The innerText and outerText IDL attributes of HTML elements.
//! https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute
//!
//! Their getters ask C++ for what the layout nodes of the nodes they collect text from are, see
//! [`hooks::rendered_text_box`].

use ak::Utf16StringUnits;

use crate::dom::character_data::replace_data;
use crate::dom::character_data::units_of_view;
use core::ffi::c_void;

use crate::css::css_enums;
use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::hooks::RENDERED_TEXT_BOX_ATOMIC_INLINE;
use crate::dom::hooks::RENDERED_TEXT_BOX_BLOCK_LEVEL_OR_TABLE_CAPTION;
use crate::dom::hooks::RENDERED_TEXT_BOX_CONTENT_VISIBILITY_HIDDEN;
use crate::dom::hooks::RENDERED_TEXT_BOX_HAS_LAYOUT_NODE;
use crate::dom::hooks::RENDERED_TEXT_BOX_HAS_STYLE;
use crate::dom::hooks::RENDERED_TEXT_BOX_TABLE_CELL;
use crate::dom::hooks::RENDERED_TEXT_BOX_TABLE_ROW;
use crate::dom::hooks::RENDERED_TEXT_BOX_TEXT;
use crate::dom::hooks::RENDERED_TEXT_BOX_VISIBLE;
use crate::dom::insert::with_nodes_to_insert;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::remove::remove;
use crate::dom::replace::replace;
use crate::dom::replace::replace_all_collecting;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::html::option;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether `node` is a Text node.
fn is_text(node: NodeRef) -> bool {
    node.class_id().is_a(NodeClassId::Text)
}

/// Appends `node`, a new node, to `fragment`, a new DocumentFragment node.
fn append_to_fragment(main_thread: &mut MainThread<'_>, node: NodeRef, fragment: NodeRef) {
    let validity = pre_insert(main_thread, node, fragment, None, &[node]);
    debug_assert!(
        validity == PreInsertValidity::Valid,
        "a DocumentFragment node takes a Text node or an element"
    );
}

/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-fragment
fn rendered_text_fragment(main_thread: &mut MainThread<'_>, input: Utf16StringUnits<'_>, document: NodeRef) -> NodeRef {
    match input {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            rendered_text_fragment_of(main_thread, units, document, ak::Utf16String::from_latin1)
        }
        Utf16StringUnits::Utf16(units) => {
            rendered_text_fragment_of(main_thread, units, document, ak::Utf16String::from_utf16)
        }
    }
}

/// The rendered text fragment for `input`, whose code units are of type T, which `string_of` makes a string of.
/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-fragment
fn rendered_text_fragment_of<T: Copy + Into<u16>>(
    main_thread: &mut MainThread<'_>,
    input: &[T],
    document: NodeRef,
    string_of: fn(&[T]) -> ak::Utf16String,
) -> NodeRef {
    let is_newline = |unit: T| matches!(unit.into(), 0x0A | 0x0D);

    // 1. Let fragment be a new DocumentFragment whose node document is document.
    let fragment = create_document_fragment(main_thread, document);

    // 2. Let position be a position variable for input, initially pointing at the start of input.
    let mut position = 0;

    // 3. Let text be the empty string.
    // 4. While position is not past the end of input:
    while position < input.len() {
        let start = position;

        // 1. Collect a sequence of code points that are not U+000A LF or U+000D CR from input given position, and set
        //    text to the result.
        while position < input.len() && !is_newline(input[position]) {
            position += 1;
        }
        let text = &input[start..position];

        // 2. If text is not the empty string, then append a new Text node whose data is text and node document is
        //    document to fragment.
        if !text.is_empty() {
            let text = create_text(main_thread, document, string_of(text));
            append_to_fragment(main_thread, text, fragment);
        }

        // 3. While position is not past the end of input, and the code point at position is either U+000A LF or U+000D
        //    CR:
        while position < input.len() && is_newline(input[position]) {
            // 1. If the code point at position is U+000D CR and the next code point is U+000A LF, then advance position
            //    to the next code point in input.
            if input[position].into() == 0x0D && input.get(position + 1).is_some_and(|&next| next.into() == 0x0A) {
                position += 1;
            }

            // 2. Advance position to the next code point in input.
            position += 1;

            // 3. Append the result of creating an element given document, "br", and the HTML namespace to fragment.
            let br = hooks::create_html_element(main_thread, document, CreatedElementName::Br);
            append_to_fragment(main_thread, br, fragment);
        }
    }

    // 5. Return fragment.
    fragment
}

/// https://html.spec.whatwg.org/multipage/dom.html#set-the-inner-text-steps
fn set_the_inner_text_steps(main_thread: &mut MainThread<'_>, element: NodeRef, value: Utf16StringUnits<'_>) {
    // 1. Let fragment be the rendered text fragment for value given element's node document.
    let fragment = rendered_text_fragment(main_thread, value, element.document());

    // 2. Replace all with fragment within element.
    // SAFETY: The list is only used for the call.
    unsafe {
        with_rooted_node_list(|list| replace_all_collecting(main_thread, Some(fragment), element, list));
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#merge-with-the-next-text-node
fn merge_with_the_next_text_node(main_thread: &mut MainThread<'_>, node: NodeRef) {
    // 1. Let next be node's next sibling.
    let next = node.next_sibling();

    // 2. If next is not a Text node, then return.
    let Some(next) = next.filter(|next| is_text(*next)) else {
        return;
    };

    // 3. Replace data with node, node's data's length, 0, and next's data.
    let length = node.read(main_thread).length();
    let data = next.read(main_thread).data().to_utf16_string();
    let replaced = replace_data(main_thread, node, length, 0, data.as_units(), None);
    debug_assert!(replaced, "the offset is the node's length");
    drop(data);

    // 4. Remove next.
    // NB: next is node's next sibling, so it has a parent.
    remove(main_thread, next, false);
}

/// Why setting the outerText IDL attribute throws.
enum OuterTextException {
    /// A "NoModificationAllowedError" DOMException: the element has no parent.
    ParentIsNull,
    /// The exception that replacing the element with the fragment throws.
    Replace(PreInsertValidity),
}

/// https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute:dom-outertext-2
fn set_outer_text(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    value: Utf16StringUnits<'_>,
) -> Result<(), OuterTextException> {
    // 1. If this's parent is null, then throw a "NoModificationAllowedError" DOMException.
    let Some(parent) = this.parent() else {
        return Err(OuterTextException::ParentIsNull);
    };

    // 2. Let next be this's next sibling.
    let next = this.next_sibling();

    // 3. Let previous be this's previous sibling.
    let previous = this.previous_sibling();

    // 4. Let fragment be the rendered text fragment for the given value given this's node document.
    let document = this.document();
    let fragment = rendered_text_fragment(main_thread, value, document);

    // 5. If fragment has no children, then append a new Text node whose data is the empty string and node document is
    //    this's node document to fragment.
    if fragment.first_child().is_none() {
        let text = create_text(main_thread, document, ak::Utf16String::default());
        append_to_fragment(main_thread, text, fragment);
    }

    // 6. Replace this with fragment within this's parent.
    // SAFETY: The list is only used for the call.
    let validity = unsafe {
        with_rooted_node_list(|list| {
            with_nodes_to_insert(fragment, list, |nodes| {
                replace(main_thread, this, fragment, parent, nodes)
            })
        })
    };
    if validity != PreInsertValidity::Valid {
        return Err(OuterTextException::Replace(validity));
    }

    // 7. If next is non-null and next's previous sibling is a Text node, then merge with the next text node given next's
    //    previous sibling.
    if let Some(previous_of_next) = next
        .and_then(|next| next.previous_sibling())
        .filter(|node| is_text(*node))
    {
        merge_with_the_next_text_node(main_thread, previous_of_next);
    }

    // 8. If previous is a Text node, then merge with the next text node given previous.
    if let Some(previous) = previous.filter(|previous| is_text(*previous)) {
        merge_with_the_next_text_node(main_thread, previous);
    }

    Ok(())
}

/// Runs the set the inner text steps for `element`, an HTML element, with the value whose code units C++ passes as a
/// view of `length` Latin-1 code units at `latin1`, where it is not null, or UTF-16 code units at `utf16`.
///
/// # Safety
///
/// The element must be live, the code units live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_the_inner_text_steps(
    element: &NodeCell,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The code units are live for the call.
    let value = unsafe { units_of_view(latin1, utf16, length) };
    set_the_inner_text_steps(&mut main_thread, element, value);
}

/// Sets the outerText IDL attribute of `element`, an HTML element, to the value whose code units C++ passes as a view
/// of `length` Latin-1 code units at `latin1`, where it is not null, or UTF-16 code units at `utf16`. Answers false
/// where it throws a "NoModificationAllowedError" DOMException; otherwise sets `validity` to which DOMException to throw
/// where replacing the element throws one.
///
/// # Safety
///
/// The element must be live, the code units live for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_set_outer_text(
    element: &NodeCell,
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    validity: &mut PreInsertValidity,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The code units are live for the call.
    let value = unsafe { units_of_view(latin1, utf16, length) };
    *validity = PreInsertValidity::Valid;
    match set_outer_text(&mut main_thread, element, value) {
        Ok(()) => true,
        Err(OuterTextException::ParentIsNull) => false,
        Err(OuterTextException::Replace(replace_validity)) => {
            *validity = replace_validity;
            true
        }
    }
}

/// An item of the list that the rendered text collection steps produce.
/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
enum RenderedTextItem {
    String(Vec<u16>),
    RequiredLineBreakCount(u8),
    /// NB: The text of a CSS text box produced by a Text node, before the CSS 'white-space' processing rules have been
    ///     applied to it. These rules collapse whitespace across the boundaries of inline boxes, so they are applied
    ///     once the text of a whole inline formatting context has been collected.
    UnprocessedText {
        text: Vec<u16>,
        white_space_collapse: u8,
    },
    /// NB: These mark the start and the end of the items of a box that establishes an independent formatting context
    ///     without being block-level, such as an inline-block. The text of such a box has the CSS 'white-space'
    ///     processing rules applied as its own block, and to the text around it, the box is content that whitespace
    ///     does not collapse across.
    AtomicInlineStart,
    AtomicInlineEnd,
}

impl RenderedTextItem {
    fn is_line_feed(&self) -> bool {
        matches!(self, Self::String(string) if string.as_slice() == [u16::from(b'\n')])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharacterKind {
    Other,
    CollapsibleSpace,
    CollapsibleSegmentBreak,
    PreservedSegmentBreak,
    Removed,
}

/// NB: An entry of the inline formatting context: a character of unprocessed text, or a boundary that is not one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WhiteSpaceEntry {
    Character {
        item_index: usize,
        code_unit: u16,
        kind: CharacterKind,
    },
    LineBreak,
    AtomicInline,
}

/// https://drafts.csswg.org/css-text/#white-space-processing
/// NB: This applies the rules to the unprocessed text in items, as modified by the rendered text collection steps:
///     collapsible spaces at the end of lines are always collapsed, but they are only removed if the line is the last
///     line of the block, or it ends with a br element. Only forced line breaks and the start and end of blocks end
///     lines here, so collapsible spaces at soft wrap opportunities are never removed.
fn apply_white_space_processing_rules(items: &mut [RenderedTextItem], starts_and_ends_line: bool) {
    use CharacterKind as Kind;
    use WhiteSpaceEntry as Entry;
    use css_enums::white_space_collapse;

    let mut entries = Vec::new();
    if starts_and_ends_line {
        entries.push(Entry::LineBreak);
    }

    let mut index = 0;
    while index < items.len() {
        match &items[index] {
            RenderedTextItem::UnprocessedText {
                text,
                white_space_collapse: mode,
            } => {
                let mode = *mode;
                let spaces_are_collapsible = matches!(
                    mode,
                    white_space_collapse::COLLAPSE | white_space_collapse::PRESERVE_BREAKS
                );
                let segment_breaks_are_collapsible = mode == white_space_collapse::COLLAPSE;
                for &code_unit in text {
                    let mut character = (code_unit, Kind::Other);
                    // NB: Carriage returns are treated identically to spaces in all respects.
                    if matches!(code_unit, 0x20 | 0x09 | 0x0D) {
                        if spaces_are_collapsible {
                            character.1 = Kind::CollapsibleSpace;
                        }
                    } else if code_unit == 0x0A {
                        if segment_breaks_are_collapsible {
                            character.1 = Kind::CollapsibleSegmentBreak;
                        } else if mode == white_space_collapse::PRESERVE_SPACES {
                            character.0 = 0x20;
                        } else {
                            character.1 = Kind::PreservedSegmentBreak;
                        }
                    }
                    let entry = Entry::Character {
                        item_index: index,
                        code_unit: character.0,
                        kind: character.1,
                    };
                    if character.1 == Kind::PreservedSegmentBreak {
                        entries.extend([Entry::LineBreak, entry, Entry::LineBreak]);
                    } else {
                        entries.push(entry);
                    }
                }
            }
            RenderedTextItem::String(_) => {
                if items[index].is_line_feed() {
                    entries.push(Entry::LineBreak);
                }
            }
            RenderedTextItem::RequiredLineBreakCount(_) => entries.push(Entry::LineBreak),
            RenderedTextItem::AtomicInlineStart => {
                // NB: The items of the box have already been processed, so skip over them.
                let mut depth = 1;
                while depth > 0 && index + 1 < items.len() {
                    index += 1;
                    match items[index] {
                        RenderedTextItem::AtomicInlineStart => depth += 1,
                        RenderedTextItem::AtomicInlineEnd => depth -= 1,
                        _ => {}
                    }
                }
                entries.push(Entry::AtomicInline);
            }
            RenderedTextItem::AtomicInlineEnd => {}
        }
        index += 1;
    }

    if starts_and_ends_line {
        entries.push(Entry::LineBreak);
    }

    // NB: Returns whether a walk away from a segment break continues past `entry`.
    let remove_collapsible_space = |entry: &mut Entry| match entry {
        Entry::LineBreak => true,
        Entry::AtomicInline => false,
        Entry::Character { kind, .. } => {
            if *kind == Kind::CollapsibleSpace {
                *kind = Kind::Removed;
            }
            *kind == Kind::Removed
        }
    };

    // Phase I: Collapsing and Transformation
    // 1. Any sequence of collapsible spaces and tabs immediately preceding or following a segment break is removed.
    for index in 0..entries.len() {
        if !matches!(
            entries[index],
            Entry::Character {
                kind: Kind::CollapsibleSegmentBreak | Kind::PreservedSegmentBreak,
                ..
            }
        ) {
            continue;
        }
        let (before, after) = entries.split_at_mut(index);
        for entry in before.iter_mut().rev() {
            if !remove_collapsible_space(entry) {
                break;
            }
        }
        for entry in after.iter_mut().skip(1) {
            if !remove_collapsible_space(entry) {
                break;
            }
        }
    }

    // 2. Collapsible segment breaks are transformed for rendering according to the segment break transformation
    //    rules.
    // 3. Every collapsible tab is converted to a collapsible space (U+0020).
    // NB: Any collapsible segment break that is not removed is converted to a space. A collapsible segment break that
    //     follows another one becomes a space that the next step collapses.
    for entry in &mut entries {
        if let Entry::Character { code_unit, kind, .. } = entry {
            if *kind == Kind::CollapsibleSegmentBreak {
                *kind = Kind::CollapsibleSpace;
            }
            if *kind == Kind::CollapsibleSpace {
                *code_unit = 0x20;
            }
        }
    }

    // 4. Any collapsible space immediately following another collapsible space, even one outside the boundary of the
    //    inline containing that space, provided both spaces are within the same inline formatting context, is
    //    collapsed to have zero advance width.
    let mut previous_is_collapsible_space = false;
    for entry in &mut entries {
        if let Entry::Character { kind, .. } = entry {
            if *kind == Kind::Removed {
                continue;
            }
            if *kind == Kind::CollapsibleSpace {
                if previous_is_collapsible_space {
                    *kind = Kind::Removed;
                }
                previous_is_collapsible_space = true;
                continue;
            }
        }
        previous_is_collapsible_space = false;
    }

    // Phase II: Trimming and Positioning
    // 1. A sequence of collapsible spaces at the beginning of a line is removed.
    // 3. A sequence of collapsible spaces at the end of a line is removed.
    fn remove_collapsible_spaces_at_line_edge<'a>(entries: impl Iterator<Item = &'a mut Entry>) {
        let mut at_line_edge = false;
        for entry in entries {
            match entry {
                Entry::LineBreak => at_line_edge = true,
                Entry::AtomicInline => at_line_edge = false,
                Entry::Character { kind, .. } => {
                    if *kind == Kind::Removed {
                        continue;
                    }
                    if *kind == Kind::CollapsibleSpace && at_line_edge {
                        *kind = Kind::Removed;
                        continue;
                    }
                    at_line_edge = false;
                }
            }
        }
    }
    remove_collapsible_spaces_at_line_edge(entries.iter_mut());
    remove_collapsible_spaces_at_line_edge(entries.iter_mut().rev());

    // NB: Replace the unprocessed text with the characters that remain.
    let mut remaining_code_units = vec![Vec::new(); items.len()];
    for entry in &entries {
        if let Entry::Character {
            item_index,
            code_unit,
            kind,
        } = *entry
            && kind != Kind::Removed
        {
            remaining_code_units[item_index].push(code_unit);
        }
    }
    for (item, code_units) in items.iter_mut().zip(remaining_code_units) {
        if matches!(item, RenderedTextItem::UnprocessedText { .. }) {
            *item = RenderedTextItem::String(code_units);
        }
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
fn collect_select_rendered_text(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    items: &mut Vec<RenderedTextItem>,
    inside_optgroup: bool,
) {
    // A select's light-DOM children have no layout nodes: Its shadow tree renders the control's labels instead.
    // Collect the option text separately, retaining the required line breaks for empty options and groups.
    let mut child = node.first_child();
    while let Some(current) = child {
        match current.class_id() {
            NodeClassId::HTMLOptionElement => {
                items.push(RenderedTextItem::RequiredLineBreakCount(1));
                // AD-HOC: The spec calls for normal block boxes in options. Use their normalized text here, since the
                //         control renders labels rather than those boxes, and the label attribute isn't part of
                //         innerText.
                items.push(option_text_item(main_thread, current));
                items.push(RenderedTextItem::RequiredLineBreakCount(1));
            }
            NodeClassId::HTMLOptGroupElement => {
                if !inside_optgroup {
                    items.push(RenderedTextItem::RequiredLineBreakCount(1));
                    collect_select_rendered_text(main_thread, current, items, true);
                    items.push(RenderedTextItem::RequiredLineBreakCount(1));
                }
            }
            _ => collect_select_rendered_text(main_thread, current, items, inside_optgroup),
        }
        child = current.next_sibling();
    }
}

fn option_text_item(main_thread: &mut MainThread<'_>, option: NodeRef) -> RenderedTextItem {
    RenderedTextItem::String(units_to_vec(option::text(&*main_thread, option).as_units()))
}

fn units_to_vec(units: Utf16StringUnits<'_>) -> Vec<u16> {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().map(|&unit| u16::from(unit)).collect()
        }
        Utf16StringUnits::Utf16(units) => units.to_vec(),
    }
}

/// Appends the items that the rendered text collection steps give for `node` to `items`.
/// https://html.spec.whatwg.org/multipage/dom.html#rendered-text-collection-steps
fn rendered_text_collection_steps(
    main_thread: &mut MainThread<'_>,
    read: *const c_void,
    node: NodeRef,
    items: &mut Vec<RenderedTextItem>,
) {
    let start = items.len();
    let rendered_box = hooks::rendered_text_box(main_thread, read, node);
    let has = |flag: u16| rendered_box.flags & flag != 0;
    if node.class_id() == NodeClassId::HTMLSelectElement && has(RENDERED_TEXT_BOX_HAS_LAYOUT_NODE) {
        if has(RENDERED_TEXT_BOX_VISIBLE) && !has(RENDERED_TEXT_BOX_CONTENT_VISIBILITY_HIDDEN) {
            if has(RENDERED_TEXT_BOX_ATOMIC_INLINE) {
                items.push(RenderedTextItem::AtomicInlineStart);
            }
            collect_select_rendered_text(main_thread, node, items, false);
            if has(RENDERED_TEXT_BOX_ATOMIC_INLINE) {
                items.push(RenderedTextItem::AtomicInlineEnd);
            }
        }
        return;
    }

    // 1. Let items be the result of running the rendered text collection steps with each child node of node in tree
    //    order, and then concatenating the results to a single list.
    let mut child = node.first_child();
    while let Some(current) = child {
        rendered_text_collection_steps(main_thread, read, current, items);
        child = current.next_sibling();
    }

    // NOTE: Steps are re-ordered here a bit.

    // 3. If node is not being rendered, then return items.
    //    For the purpose of this step, the following elements must act as described
    //    if the computed value of the 'display' property is not 'none':
    //    - select elements have an associated non-replaced inline CSS box whose child boxes include only those of
    //      optgroup and option element descendant nodes;
    //    - optgroup elements have an associated non-replaced block-level CSS box whose child boxes include only those
    //      of option element descendant nodes; and
    //    - option elements have an associated non-replaced block-level CSS box whose child boxes are as normal for
    //      non-replaced block-level CSS boxes.
    if !has(RENDERED_TEXT_BOX_HAS_LAYOUT_NODE) || !has(RENDERED_TEXT_BOX_HAS_STYLE) {
        return;
    }

    // 2. If node's computed value of 'visibility' is not 'visible', then return items.
    if !has(RENDERED_TEXT_BOX_VISIBLE) {
        return;
    }

    // AD-HOC: If node's computed value of 'content-visibility' is 'hidden', then return items.
    if has(RENDERED_TEXT_BOX_CONTENT_VISIBILITY_HIDDEN) {
        return;
    }

    if node.class_id() == NodeClassId::HTMLOptionElement {
        items.truncate(start);
        items.push(RenderedTextItem::RequiredLineBreakCount(1));
        items.push(option_text_item(main_thread, node));
        items.push(RenderedTextItem::RequiredLineBreakCount(1));
        return;
    }

    // 4. If node is a Text node, then for each CSS text box produced by node, in content order, compute the text of the
    //    box after application of the CSS 'white-space' processing rules and 'text-transform' rules, set items to the
    //    list of the resulting strings, and return items. The CSS 'white-space' processing rules are slightly modified:
    //    collapsible spaces at the end of lines are always collapsed, but they are only removed if the line is the last
    //    line of the block, or it ends with a br element. Soft hyphens should be preserved. [CSSTEXT]
    // NB: The 'white-space' processing rules are applied by apply_white_space_processing_rules() once the text of the
    //     whole inline formatting context has been collected.
    if has(RENDERED_TEXT_BOX_TEXT) {
        // SAFETY: C++ hands over the rendered text of a text box it fills in.
        let text = unsafe { ak::Utf16String::from_raw_owned(rendered_box.text) };
        items.push(RenderedTextItem::UnprocessedText {
            text: units_to_vec(text.as_units()),
            white_space_collapse: rendered_box.white_space_collapse,
        });
        return;
    }

    // 5. If node is a br element, then append a string containing a single U+000A LF code point to items.
    if node.class_id() == NodeClassId::HTMLBRElement {
        items.push(RenderedTextItem::String(vec![u16::from(b'\n')]));
        return;
    }

    // NB: A box that establishes an independent formatting context without being block-level has its text processed
    //     as its own block. To the text around it, the box is content that whitespace does not collapse across.
    if has(RENDERED_TEXT_BOX_ATOMIC_INLINE) || has(RENDERED_TEXT_BOX_TABLE_CELL) {
        apply_white_space_processing_rules(&mut items[start..], true);
        items.insert(start, RenderedTextItem::AtomicInlineStart);
        items.push(RenderedTextItem::AtomicInlineEnd);
    }

    // 6. If node's computed value of 'display' is 'table-cell', and node's CSS box is not the last 'table-cell' box of
    //    its enclosing 'table-row' box, then append a string containing a single U+0009 TAB code point to items.
    if has(RENDERED_TEXT_BOX_TABLE_CELL) && node.next_sibling().is_some() {
        items.push(RenderedTextItem::String(vec![u16::from(b'\t')]));
    }

    // 7. If node's computed value of 'display' is 'table-row', and node's CSS box is not the last 'table-row' box of
    //    the nearest ancestor 'table' box, then append a string containing a single U+000A LF code point to items.
    if has(RENDERED_TEXT_BOX_TABLE_ROW) && node.next_sibling().is_some() {
        items.push(RenderedTextItem::String(vec![u16::from(b'\n')]));
    }

    // 8. If node is a p element, then append 2 (a required line break count) at the beginning and end of items.
    if node.class_id() == NodeClassId::HTMLParagraphElement {
        items.insert(start, RenderedTextItem::RequiredLineBreakCount(2));
        items.push(RenderedTextItem::RequiredLineBreakCount(2));
    }

    // 9. If node's used value of 'display' is block-level or 'table-caption', then append 1 (a required line break
    //    count) at the beginning and end of items. [CSSDISPLAY]
    if has(RENDERED_TEXT_BOX_BLOCK_LEVEL_OR_TABLE_CAPTION) {
        items.insert(start, RenderedTextItem::RequiredLineBreakCount(1));
        items.push(RenderedTextItem::RequiredLineBreakCount(1));
    }

    // 10. Return items.
}

/// Steps 2 to 7 of the get the text steps for `element`, which is being rendered, and whose 'content-visibility' is not
/// 'hidden'.
/// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
fn get_the_text_steps(
    main_thread: &mut MainThread<'_>,
    read: *const c_void,
    element: NodeRef,
    element_is_inline: bool,
) -> ak::Utf16String {
    if element.class_id() == NodeClassId::HTMLOptionElement {
        return option::text(&*main_thread, element);
    }

    // 2. Let results be a new empty list.
    let mut results = Vec::new();

    if element.class_id() == NodeClassId::HTMLSelectElement {
        collect_select_rendered_text(main_thread, element, &mut results, false);
    } else {
        // 3. For each child node node of element:
        //    1. Let current be the list resulting in running the rendered text collection steps with node.
        //       Each item in results will either be a string or a positive integer (a required line break count).
        //    2. For each item item in current, append item to results.
        let mut child = element.first_child();
        while let Some(current) = child {
            rendered_text_collection_steps(main_thread, read, current, &mut results);
            child = current.next_sibling();
        }
    }

    // NB: Apply the CSS 'white-space' processing rules to the text that remains unprocessed. The start and the end of
    //     the element only start and end lines if the element is not inline-level.
    apply_white_space_processing_rules(&mut results, !element_is_inline);

    // 4. Remove any items from results that are the empty string.
    results.retain(|item| match item {
        RenderedTextItem::AtomicInlineStart | RenderedTextItem::AtomicInlineEnd => false,
        RenderedTextItem::String(string) => !string.is_empty(),
        _ => true,
    });

    // 5. Remove any runs of consecutive required line break count items at the start or end of results.
    let is_count = |item: &RenderedTextItem| matches!(item, RenderedTextItem::RequiredLineBreakCount(_));
    let first = results.iter().position(|item| !is_count(item)).unwrap_or(results.len());
    let last = results
        .iter()
        .rposition(|item| !is_count(item))
        .map_or(first, |last| last + 1);

    // 6. Replace each remaining run of consecutive required line break count items with a string consisting of as many
    //    U+000A LF code points as the maximum of the values in the required line break count items.
    // 7. Return the concatenation of the string items in results.
    let mut builder = Vec::new();
    let mut line_breaks = 0;
    for item in &results[first..last] {
        match item {
            RenderedTextItem::RequiredLineBreakCount(count) => line_breaks = line_breaks.max(*count),
            RenderedTextItem::String(string) => {
                builder.extend(core::iter::repeat_n(u16::from(b'\n'), usize::from(line_breaks)));
                line_breaks = 0;
                builder.extend_from_slice(string);
            }
            _ => unreachable!("only strings and required line break counts remain"),
        }
    }
    ak::Utf16String::from_utf16(&builder)
}

/// Steps 2 to 7 of the get the text steps for `element`, which is being rendered and whose 'content-visibility' is not
/// 'hidden', where `read` is the C++ Layout::BegunRead that the caller holds, and `element_is_inline` whether the
/// layout node of the element is inline-level. Returns the raw word of the text, owned. Runs no script.
/// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
///
/// # Safety
///
/// The element must be live, `read` held for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_get_the_text_steps(
    element: &NodeCell,
    read: *const c_void,
    element_is_inline: bool,
) -> usize {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    get_the_text_steps(&mut main_thread, read, element, element_is_inline).into_raw()
}
