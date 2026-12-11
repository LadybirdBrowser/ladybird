/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the table, table section, tr and table cell elements that work on the table's structure,
//! https://html.spec.whatwg.org/multipage/tables.html

use core::ops::ControlFlow;

use crate::css::style::boundary::StyleChange;
use crate::css::style::tree::TableSpans;
use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::remove::remove;
use crate::dom::strings::units_equal_ascii;
use crate::html::microsyntaxes::{table_cell_column_span, table_cell_row_span, table_column_span};
use crate::html::presentational_hints::attribute;
use crate::render_state::ArenaChange;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The exception that a member of a table, table section or tr element throws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableException {
    /// An "IndexSizeError" DOMException with the message.
    IndexSizeError(&'static str),
    /// A "HierarchyRequestError" DOMException with the message.
    HierarchyRequestError(&'static str),
    /// The exception that pre-inserting a node throws for the answer.
    PreInsert(PreInsertValidity),
}

/// Whether `node` is an element whose local name is `local_name`, in any namespace.
#[inline(always)]
fn has_local_name(main_thread: &MainThread<'_>, node: NodeRef, local_name: &str) -> bool {
    node.read(main_thread)
        .as_element()
        .is_some_and(|element| units_equal_ascii(element.local_name().units(), local_name))
}

/// Whether `node` is a tr element.
#[inline(always)]
fn is_row(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLTableRowElement
}

/// Whether `node` is a td or th element.
#[inline(always)]
fn is_cell(node: NodeRef) -> bool {
    node.class_id() == NodeClassId::HTMLTableCellElement
}

/// The children of `parent`, in tree order.
fn children(parent: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(parent.first_child(), |child| child.next_sibling())
}

/// The children of `parent`, in reverse tree order.
fn children_in_reverse(parent: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(parent.last_child(), |child| child.previous_sibling())
}

/// The groups of the rows of a table, in the order of its rows collection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowGroup {
    /// The tr elements whose parent is a thead element.
    Head,
    /// The tr elements whose parent is the table or a tbody element.
    Body,
    /// The tr elements whose parent is a tfoot element.
    Foot,
}

/// The rows of the group `group` that `child`, a child of a table, holds or is: its tr children where it is a section of
/// the group, or itself where it is a tr element of the body group.
#[inline(always)]
fn rows_of_child<T>(
    main_thread: &MainThread<'_>,
    group: RowGroup,
    child: NodeRef,
    in_reverse: bool,
    steps: &mut impl FnMut(NodeRef) -> ControlFlow<T>,
) -> ControlFlow<T> {
    if group == RowGroup::Body && is_row(child) {
        return steps(child);
    }
    let section_name = match group {
        RowGroup::Head => "thead",
        RowGroup::Body => "tbody",
        RowGroup::Foot => "tfoot",
    };
    if !has_local_name(main_thread, child, section_name) {
        return ControlFlow::Continue(());
    }
    if in_reverse {
        children_in_reverse(child)
            .filter(|&row| is_row(row))
            .try_for_each(steps)
    } else {
        children(child).filter(|&row| is_row(row)).try_for_each(steps)
    }
}

/// Runs `steps` for each element of the rows collection of `table`, in its order, until they break.
/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-rows
pub(crate) fn for_each_row<T>(
    main_thread: &MainThread<'_>,
    table: NodeRef,
    mut steps: impl FnMut(NodeRef) -> ControlFlow<T>,
) -> Option<T> {
    // The rows attribute must return an HTMLCollection rooted at the table node, whose filter matches only tr elements
    // that are either children of the table element, or children of thead, tbody, or tfoot elements that are themselves
    // children of the table element. The elements in the collection must be ordered such that those elements whose
    // parent is a thead are included first, in tree order, followed by those elements whose parent is either a table
    // or tbody element, again in tree order, followed finally by those elements whose parent is a tfoot element, still
    // in tree order.
    // NB: A section is any element with the section's local name, whatever its namespace.
    for group in [RowGroup::Head, RowGroup::Body, RowGroup::Foot] {
        for child in children(table) {
            if let ControlFlow::Break(value) = rows_of_child(main_thread, group, child, false, &mut steps) {
                return Some(value);
            }
        }
    }
    None
}

/// The last element of the rows collection of `table`, if any.
fn last_row(main_thread: &MainThread<'_>, table: NodeRef) -> Option<NodeRef> {
    for group in [RowGroup::Foot, RowGroup::Body, RowGroup::Head] {
        for child in children_in_reverse(table) {
            if let ControlFlow::Break(row) = rows_of_child(main_thread, group, child, true, &mut ControlFlow::Break) {
                return Some(row);
            }
        }
    }
    None
}

/// The number of elements in the rows collection of `table`.
fn row_count(main_thread: &MainThread<'_>, table: NodeRef) -> i32 {
    let mut count = 0;
    for_each_row(main_thread, table, |_| {
        count += 1;
        ControlFlow::<()>::Continue(())
    });
    count
}

/// The `index`th element of the rows collection of `table`, if any.
fn row_at(main_thread: &MainThread<'_>, table: NodeRef, index: i32) -> Option<NodeRef> {
    let mut remaining = index;
    for_each_row(main_thread, table, |row| {
        if remaining == 0 {
            return ControlFlow::Break(row);
        }
        remaining -= 1;
        ControlFlow::Continue(())
    })
}

/// The index of `row` in the rows collection of `table`, or -1 where it is not in it.
fn index_in_rows_of_table(main_thread: &MainThread<'_>, table: NodeRef, row: NodeRef) -> i32 {
    let mut index = 0;
    for_each_row(main_thread, table, |candidate| {
        if candidate == row {
            return ControlFlow::Break(index);
        }
        index += 1;
        ControlFlow::Continue(())
    })
    .unwrap_or(-1)
}

/// The number of the children of `parent` that `matches` matches.
fn count_children(parent: NodeRef, matches: fn(NodeRef) -> bool) -> i32 {
    children(parent).filter(|&child| matches(child)).count() as i32
}

/// The `index`th child of `parent` that `matches` matches, if any.
fn child_at(parent: NodeRef, matches: fn(NodeRef) -> bool, index: i32) -> Option<NodeRef> {
    children(parent).filter(|&child| matches(child)).nth(index as usize)
}

/// The last child of `parent` that `matches` matches, if any.
fn last_child_matching(parent: NodeRef, matches: impl Fn(NodeRef) -> bool) -> Option<NodeRef> {
    children_in_reverse(parent).find(|&child| matches(child))
}

/// The index of `child` among the children of its parent that `matches` matches.
fn index_among_children(child: NodeRef, matches: fn(NodeRef) -> bool) -> i32 {
    core::iter::successors(child.previous_sibling(), |sibling| sibling.previous_sibling())
        .filter(|&sibling| matches(sibling))
        .count() as i32
}

/// Pre-inserts `node` into `parent` before `child`.
/// https://dom.spec.whatwg.org/#concept-node-pre-insert
fn pre_insert_element(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    parent: NodeRef,
    child: Option<NodeRef>,
) -> Result<(), TableException> {
    match pre_insert(main_thread, node, parent, child, &[node]) {
        PreInsertValidity::Valid => Ok(()),
        validity => Err(TableException::PreInsert(validity)),
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#create-a-table-element
fn create_a_table_element(main_thread: &mut MainThread<'_>, table: NodeRef, local_name: CreatedElementName) -> NodeRef {
    // To create a table element given a table element tableElement and a string localName, return the result of
    // creating an element given tableElement's node document, localName, and the HTML namespace.
    hooks::create_html_element(main_thread, table.document(), local_name)
}

/// The first child of `table` that is a caption element, if any.
fn first_caption(table: NodeRef) -> Option<NodeRef> {
    children(table).find(|child| child.class_id() == NodeClassId::HTMLTableCaptionElement)
}

/// The first child of `table` that is a table section element whose local name is `local_name`, if any.
fn first_section(main_thread: &MainThread<'_>, table: NodeRef, local_name: &str) -> Option<NodeRef> {
    children(table).find(|&child| {
        child.class_id() == NodeClassId::HTMLTableSectionElement && has_local_name(main_thread, child, local_name)
    })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn caption(table: NodeRef) -> Option<NodeRef> {
    // The caption getter steps are to return the first caption element child of this, if any; otherwise null.
    first_caption(table)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-caption
pub(crate) fn set_caption(
    main_thread: &mut MainThread<'_>,
    table: NodeRef,
    caption: Option<NodeRef>,
) -> Result<(), TableException> {
    // 1. Remove the first caption element child of this, if any.
    delete_caption(main_thread, table);

    // 2. If the given value is not null, then insert it as the first node of this.
    if let Some(caption) = caption {
        pre_insert_element(main_thread, caption, table, table.first_child())?;
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createcaption
pub(crate) fn create_caption(main_thread: &mut MainThread<'_>, table: NodeRef) -> Result<NodeRef, TableException> {
    // 1. If this has a caption element child, then return the first such element.
    if let Some(caption) = first_caption(table) {
        return Ok(caption);
    }

    // 2. Let caption be the result of creating a table element given this and "caption".
    let caption = create_a_table_element(main_thread, table, CreatedElementName::Caption);

    // 3. Insert caption as the first node of this.
    pre_insert_element(main_thread, caption, table, table.first_child())?;

    // 4. Return caption.
    Ok(caption)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletecaption
pub(crate) fn delete_caption(main_thread: &mut MainThread<'_>, table: NodeRef) {
    // The deleteCaption() method steps are to remove the first caption element child of this, if any.
    if let Some(caption) = first_caption(table) {
        remove(main_thread, caption, false);
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn t_head(main_thread: &MainThread<'_>, table: NodeRef) -> Option<NodeRef> {
    // The tHead getter steps are to return the first thead element child of this, if any; otherwise null.
    first_section(main_thread, table, "thead")
}

/// The child of `table` before which a new thead element goes: the first element child of this that is neither a
/// caption element nor a colgroup element, if any.
fn child_before_new_thead(main_thread: &MainThread<'_>, table: NodeRef) -> Option<NodeRef> {
    // NB: Only children that are HTML elements are looked at.
    children(table).find(|&child| {
        child.class_id().is_a(NodeClassId::HTMLElement)
            && child.class_id() != NodeClassId::HTMLTableCaptionElement
            && !(child.class_id() == NodeClassId::HTMLTableColElement && has_local_name(main_thread, child, "colgroup"))
    })
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-thead
pub(crate) fn set_t_head(
    main_thread: &mut MainThread<'_>,
    table: NodeRef,
    thead: Option<NodeRef>,
) -> Result<(), TableException> {
    // 1. If the given value is neither null nor a thead element, then throw a "HierarchyRequestError" DOMException.
    if let Some(thead) = thead
        && !has_local_name(main_thread, thead, "thead")
    {
        return Err(TableException::HierarchyRequestError("Element is not thead"));
    }

    // 2. Remove the first thead element child of this, if any.
    delete_t_head(main_thread, table);

    // 3. If the given value is not null, then insert it immediately before the first element child of this that is
    //    neither a caption element nor a colgroup element, if any; otherwise insert it at the end of this.
    if let Some(thead) = thead {
        let child = child_before_new_thead(main_thread, table);
        pre_insert_element(main_thread, thead, table, child)?;
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createthead
pub(crate) fn create_t_head(main_thread: &mut MainThread<'_>, table: NodeRef) -> Result<NodeRef, TableException> {
    // 1. If this has a thead element child, then return the first such element.
    if let Some(thead) = t_head(main_thread, table) {
        return Ok(thead);
    }

    // 2. Let thead be the result of creating a table element given this and "thead".
    let thead = create_a_table_element(main_thread, table, CreatedElementName::THead);

    // 3. Insert thead immediately before the first element child of this that is neither a caption element nor a
    //    colgroup element, if any; otherwise insert thead at the end of this.
    let child = child_before_new_thead(main_thread, table);
    pre_insert_element(main_thread, thead, table, child)?;

    // 4. Return thead.
    Ok(thead)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletethead
pub(crate) fn delete_t_head(main_thread: &mut MainThread<'_>, table: NodeRef) {
    // The deleteTHead() method steps are to remove the first thead element child of this, if any.
    if let Some(thead) = t_head(main_thread, table) {
        remove(main_thread, thead, false);
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn t_foot(main_thread: &MainThread<'_>, table: NodeRef) -> Option<NodeRef> {
    // The tFoot getter steps are to return the first tfoot element child of this, if any; otherwise null.
    first_section(main_thread, table, "tfoot")
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-tfoot
pub(crate) fn set_t_foot(
    main_thread: &mut MainThread<'_>,
    table: NodeRef,
    tfoot: Option<NodeRef>,
) -> Result<(), TableException> {
    // 1. If the given value is neither null nor a tfoot element, then throw a "HierarchyRequestError" DOMException.
    if let Some(tfoot) = tfoot
        && !has_local_name(main_thread, tfoot, "tfoot")
    {
        return Err(TableException::HierarchyRequestError("Element is not tfoot"));
    }

    // 2. Remove the first tfoot element child of this, if any.
    delete_t_foot(main_thread, table);

    // 3. If the given value is not null, then insert it at the end of this.
    if let Some(tfoot) = tfoot {
        pre_insert_element(main_thread, tfoot, table, None)?;
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtfoot
pub(crate) fn create_t_foot(main_thread: &mut MainThread<'_>, table: NodeRef) -> Result<NodeRef, TableException> {
    // 1. If this has a tfoot element child, then return the first such element.
    if let Some(tfoot) = t_foot(main_thread, table) {
        return Ok(tfoot);
    }

    // 2. Let tfoot be the result of creating a table element given this and "tfoot".
    let tfoot = create_a_table_element(main_thread, table, CreatedElementName::TFoot);

    // 3. Insert tfoot at the end of this.
    pre_insert_element(main_thread, tfoot, table, None)?;

    // 4. Return tfoot.
    Ok(tfoot)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deletetfoot
pub(crate) fn delete_t_foot(main_thread: &mut MainThread<'_>, table: NodeRef) {
    // The deleteTFoot() method steps are to remove the first tfoot element child of this, if any.
    if let Some(tfoot) = t_foot(main_thread, table) {
        remove(main_thread, tfoot, false);
    }
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-createtbody
pub(crate) fn create_t_body(main_thread: &mut MainThread<'_>, table: NodeRef) -> Result<NodeRef, TableException> {
    // 1. Let tbody be the result of creating a table element given this and "tbody".
    let tbody = create_a_table_element(main_thread, table, CreatedElementName::TBody);

    // 2. Insert tbody immediately after the last tbody element child of this, if any; otherwise insert tbody at the end
    //    of this.
    let last_tbody = last_child_matching(table, |child| {
        child.class_id() == NodeClassId::HTMLTableSectionElement && has_local_name(main_thread, child, "tbody")
    });
    let child = last_tbody.and_then(NodeRef::next_sibling);
    pre_insert_element(main_thread, tbody, table, child)?;

    // 3. Return tbody.
    Ok(tbody)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-insertrow
pub(crate) fn insert_row_into_table(
    main_thread: &mut MainThread<'_>,
    table: NodeRef,
    index: i32,
) -> Result<NodeRef, TableException> {
    // OPTIMIZATION: An index of −1 is never out of range, so the rows are only counted for another index.
    let rows_length = (index != -1).then(|| row_count(main_thread, table));

    // 1. If index is less than −1 or greater than the number of elements in the rows collection, then throw an
    //    "IndexSizeError" DOMException.
    if index < -1 || rows_length.is_some_and(|rows_length| index > rows_length) {
        return Err(TableException::IndexSizeError(
            "Index is negative or greater than the number of rows",
        ));
    }

    // 2. Let tr be the result of creating a table element given this and "tr".
    let tr = create_a_table_element(main_thread, table, CreatedElementName::Tr);

    let last_row = last_row(main_thread, table);
    let is_tbody = |child: NodeRef| has_local_name(main_thread, child, "tbody");
    let last_tbody = last_child_matching(table, is_tbody);

    // 3. If the rows collection has zero elements in it, and this has no tbody elements in it:
    // NB: The tbody elements counted are the children of this that the tBodies collection holds.
    if last_row.is_none() && last_tbody.is_none() {
        // 1. Let tbody be the result of creating a table element given this and "tbody".
        let tbody = create_a_table_element(main_thread, table, CreatedElementName::TBody);

        // 2. Append tr to tbody.
        pre_insert_element(main_thread, tr, tbody, None)?;

        // 3. Append tbody to this.
        pre_insert_element(main_thread, tbody, table, None)?;
    }
    // 4. Otherwise, if the rows collection has zero elements in it, then append tr to the last tbody element in this.
    else if last_row.is_none() {
        let last_tbody = last_tbody.expect("this has a tbody element");
        pre_insert_element(main_thread, tr, last_tbody, None)?;
    }
    // 5. Otherwise, if index is −1 or equal to the number of items in the rows collection, then append tr to the parent
    //    of the last tr element in the rows collection.
    else if index == -1 || Some(index) == rows_length {
        let parent = last_row.and_then(NodeRef::parent).expect("a row has a parent");
        pre_insert_element(main_thread, tr, parent, None)?;
    }
    // 6. Otherwise, insert tr immediately before the indexth tr element in the rows collection, in the same parent.
    else {
        let row = row_at(main_thread, table, index).expect("the index is in range");
        let parent = row.parent().expect("a row has a parent");
        pre_insert_element(main_thread, tr, parent, Some(row))?;
    }

    // 7. Return tr.
    Ok(tr)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-table-deleterow
pub(crate) fn delete_row_from_table(
    main_thread: &mut MainThread<'_>,
    table: NodeRef,
    index: i32,
) -> Result<(), TableException> {
    // 1. If index is less than −1 or greater than or equal to the number of elements in the rows collection, then throw
    //    an "IndexSizeError" DOMException.
    // NB: An index of −1 is never out of range, see below.
    if index < -1 || (index != -1 && index >= row_count(main_thread, table)) {
        return Err(TableException::IndexSizeError(
            "Index is negative or greater than or equal to the number of rows",
        ));
    }

    // 2. If index is −1, then remove the last element in the rows collection from its parent, or do nothing if the rows
    //    collection is empty.
    if index == -1 {
        if let Some(row) = last_row(main_thread, table) {
            remove(main_thread, row, false);
        }
        return Ok(());
    }

    // 3. Otherwise, remove the indexth element in the rows collection from its parent.
    let row = row_at(main_thread, table, index).expect("the index is in range");
    remove(main_thread, row, false);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-insertrow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
fn insert_child_into(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    index: i32,
    matches: fn(NodeRef) -> bool,
    local_name: CreatedElementName,
    message: &'static str,
) -> Result<NodeRef, TableException> {
    // OPTIMIZATION: An index of −1 is never out of range, so the children are only counted for another index.
    let length = (index != -1).then(|| count_children(parent, matches));

    // 1. If index is less than −1 or greater than the number of elements in the rows collection, throw an
    //    "IndexSizeError" DOMException.
    if index < -1 || length.is_some_and(|length| index > length) {
        return Err(TableException::IndexSizeError(message));
    }

    // 2. Let table row be the result of creating an element given this element's node document, "tr", and the HTML
    //    namespace.
    let child = hooks::create_html_element(main_thread, parent.document(), local_name);

    // 3. If index is −1 or equal to the number of items in the rows collection, then append table row to this element.
    if index == -1 || Some(index) == length {
        pre_insert_element(main_thread, child, parent, None)?;
    }
    // 4. Otherwise, insert table row as a child of this element, immediately before the index-th tr element in the rows
    //    collection.
    else {
        let before = child_at(parent, matches, index).expect("the index is in range");
        pre_insert_element(main_thread, child, parent, Some(before))?;
    }

    // 5. Return table row.
    Ok(child)
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
fn delete_child_from(
    main_thread: &mut MainThread<'_>,
    parent: NodeRef,
    index: i32,
    matches: fn(NodeRef) -> bool,
    message: &'static str,
) -> Result<(), TableException> {
    // 1. If index is less than −1 or greater than or equal to the number of elements in the rows collection, then throw
    //    an "IndexSizeError" DOMException.
    // NB: An index of −1 is never out of range, see below.
    if index < -1 || (index != -1 && index >= count_children(parent, matches)) {
        return Err(TableException::IndexSizeError(message));
    }

    // 2. If index is −1, then remove the last element in the rows collection from this element, or do nothing if the
    //    rows collection is empty.
    if index == -1 {
        if let Some(child) = last_child_matching(parent, matches) {
            remove(main_thread, child, false);
        }
        return Ok(());
    }

    // 3. Otherwise, remove the indexth element in the rows collection from this element.
    let child = child_at(parent, matches, index).expect("the index is in range");
    remove(main_thread, child, false);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-insertrow
pub(crate) fn insert_row_into_section(
    main_thread: &mut MainThread<'_>,
    section: NodeRef,
    index: i32,
) -> Result<NodeRef, TableException> {
    // NB: insert_child_into() has the steps, which insertCell() shares with the cells collection.
    insert_child_into(
        main_thread,
        section,
        index,
        is_row,
        CreatedElementName::Tr,
        "Index is negative or greater than the number of rows",
    )
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tbody-deleterow
pub(crate) fn delete_row_from_section(
    main_thread: &mut MainThread<'_>,
    section: NodeRef,
    index: i32,
) -> Result<(), TableException> {
    // NB: delete_child_from() has the steps, which deleteCell() shares with the cells collection.
    delete_child_from(
        main_thread,
        section,
        index,
        is_row,
        "Index is negative or greater than or equal to the number of rows",
    )
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-insertcell
pub(crate) fn insert_cell(
    main_thread: &mut MainThread<'_>,
    row: NodeRef,
    index: i32,
) -> Result<NodeRef, TableException> {
    // 1. If index is less than −1 or greater than the number of elements in the cells collection, then throw an
    //    "IndexSizeError" DOMException.
    // 2. Let table cell be the result of creating an element given this tr element's node document, "td", and the
    //    HTML namespace.
    // 3. If index is equal to −1 or equal to the number of items in cells collection, then append table cell to this
    //    tr element.
    // 4. Otherwise, insert table cell as a child of this tr element, immediately before the indexth td or th element in
    //    the cells collection.
    // 5. Return table cell.
    insert_child_into(
        main_thread,
        row,
        index,
        is_cell,
        CreatedElementName::Td,
        "Index is negative or greater than the number of cells",
    )
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-deletecell
pub(crate) fn delete_cell(main_thread: &mut MainThread<'_>, row: NodeRef, index: i32) -> Result<(), TableException> {
    // 1. If index is less than −1 or greater than or equal to the number of elements in the cells collection, then
    //    throw an "IndexSizeError" DOMException.
    // 2. If index is −1, then remove the last element in the cells collection from its parent, or do nothing if the
    //    cells collection is empty.
    // 3. Otherwise, remove the indexth element in the cells collection from its parent.
    delete_child_from(
        main_thread,
        row,
        index,
        is_cell,
        "Index is negative or greater than or equal to the number of cells",
    )
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-rowindex
pub(crate) fn row_index(main_thread: &MainThread<'_>, row: NodeRef) -> i32 {
    // The rowIndex attribute must, if this element has a parent table element, or a parent tbody, thead, or tfoot
    // element and a grandparent table element, return the index of this tr element in that table element's rows
    // collection. If there is no such table element, then the attribute must return −1.
    let Some(parent) = row.parent() else {
        return -1;
    };
    if parent.class_id() == NodeClassId::HTMLTableElement {
        return index_in_rows_of_table(main_thread, parent, row);
    }
    if parent.class_id() == NodeClassId::HTMLTableSectionElement
        && let Some(table) = parent
            .parent()
            .filter(|grandparent| grandparent.class_id() == NodeClassId::HTMLTableElement)
    {
        return index_in_rows_of_table(main_thread, table, row);
    }
    -1
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tr-sectionrowindex
pub(crate) fn section_row_index(main_thread: &MainThread<'_>, row: NodeRef) -> i32 {
    // The sectionRowIndex attribute must, if this element has a parent table, tbody, thead, or tfoot element, return
    // the index of the tr element in the parent element's rows collection (for tables, that's HTMLTableElement's rows
    // collection; for table sections, that's HTMLTableSectionElement's rows collection). If there is no such parent
    // element, then the attribute must return −1.
    let Some(parent) = row.parent() else {
        return -1;
    };
    if parent.class_id() == NodeClassId::HTMLTableElement {
        return index_in_rows_of_table(main_thread, parent, row);
    }
    if parent.class_id() == NodeClassId::HTMLTableSectionElement {
        return index_among_children(row, is_row);
    }
    -1
}

/// https://html.spec.whatwg.org/multipage/tables.html#dom-tdth-cellindex
pub(crate) fn cell_index(cell: NodeRef) -> i32 {
    // The cellIndex IDL attribute must, if the element has a parent tr element, return the index of the cell's element
    // in the parent element's cells collection. If there is no such parent element, then the attribute must return
    // −1.
    if !cell.parent().is_some_and(is_row) {
        return -1;
    }
    index_among_children(cell, is_cell)
}

/// Publishes the spans the attributes of `element` give it, under its identity, which table fixup reads before the build
/// that stamps the element's row is over: a td or th element's colspan and rowspan, and a col or colgroup element's
/// span. Every other element spans one of each and publishes nothing.
fn publish_spans(main_thread: &MainThread<'_>, element: NodeRef) {
    let class = element.class_id();
    let element = element.read(main_thread);
    let Some(node) = element.core().style_node_id() else {
        return;
    };
    let Some(host) = element.document_core().style_engine_host() else {
        return;
    };
    let attributes = element.as_element().expect("only an element has attributes");
    let value = |name| attribute(attributes, name).map(|value| value.units());
    let (column_span, row_span) = match class {
        NodeClassId::HTMLTableCellElement => (
            table_cell_column_span(value("colspan")),
            table_cell_row_span(value("rowspan")),
        ),
        NodeClassId::HTMLTableColElement => (table_column_span(value("span")), 1),
        _ => return,
    };
    let spans = TableSpans {
        column_span: u16::try_from(column_span).expect("a column span is clamped to 1000"),
        row_span: u16::try_from(row_span).expect("a row span is clamped to 65534"),
    };
    host.queue_change(ArenaChange::Style(StyleChange::SetElementTableSpans { node, spans }));
}

/// Publishes the spans the attributes of `element` give it, see publish_spans(), as it arrives in the style engine or
/// as one of the attributes changes.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_table_publish_spans(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    publish_spans(&main_thread, element);
}
