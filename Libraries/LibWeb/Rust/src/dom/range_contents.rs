/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The methods of a live range that change the tree: extracting and cloning the contents, deleteContents(), inserting
//! a node and surroundContents().
//! https://dom.spec.whatwg.org/#interface-range
//!
//! These steps clone, insert, remove and replace data, which call into C++, and the steps of inserting and removing can
//! run script, which can change the tree and the range in any way. So they hold the range as a [`RangeRef`], which
//! reads its boundary points anew each time it is asked, the nodes they need as `NodeRef`s on the stack, and lists of
//! nodes in a list that C++ roots, see rooted_nodes.rs. They read the range again only where the spec steps do.

use core::ptr::NonNull;

use super::character_data::split_text_after_checking_offset;
use super::character_data::substring_of_data;
use super::clone::CloneError;
use super::clone::Cloning;
use super::clone::clone_a_node;
use super::hooks;
use super::hooks::FallbackRegistry;
use super::hooks::HookException;
use super::node::Node;
use super::node::NodeCell;
use super::node_core::NodeType;
use super::node_interface::replace_all_data;
use super::node_mixins::pre_insert_collecting;
use super::node_objects::create_document_fragment;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::node_ref::RawNullableNodeRef;
use super::pre_insert::ChildrenToExclude;
use super::pre_insert::PreInsertValidity;
use super::pre_insert::ensure_pre_insert_validity_of;
use super::pre_insert::is_character_data;
use super::pre_insert::is_doctype;
use super::pre_insert::is_text;
use super::range::RangeCell;
use super::range::RangeException;
use super::range::StartOrEnd;
use super::range::offset;
use super::range::select;
use super::range::set_the_start_or_end;
use super::remove::remove;
use super::replace::replace_all_collecting;
use super::rooted_nodes::RootedNodeListCore;
use super::rooted_nodes::RootedNodes;
use super::rooted_nodes::with_rooted_node_list;
use super::strings::BorrowedString;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The range method rust_dom_range_change_contents() runs.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeContentsMethod {
    ExtractContents,
    CloneContents,
    DeleteContents,
    InsertNode,
    SurroundContents,
}

/// The DOMException a range method throws, or none, with the offset an IndexSizeError names, or the PreInsertValidity
/// that RangeException::PreInsertValidity throws.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RangeOutcome {
    pub exception: RangeException,
    pub argument: u32,
}

impl RangeOutcome {
    const NONE: Self = Self::exception(RangeException::None);

    const fn exception(exception: RangeException) -> Self {
        Self { exception, argument: 0 }
    }

    /// The PreInsertValidity that the DOMException to throw is that of, if it is RangeException::PreInsertValidity.
    pub fn pre_insert_validity(self) -> Option<PreInsertValidity> {
        if self.exception != RangeException::PreInsertValidity {
            return None;
        }
        let validity = [
            PreInsertValidity::Valid,
            PreInsertValidity::ParentCannotHaveChildren,
            PreInsertValidity::NodeIsAnAncestorOfParent,
            PreInsertValidity::ChildIsNotAChildOfParent,
            PreInsertValidity::InvalidNodeType,
            PreInsertValidity::InvalidAdjacentPosition,
        ]
        .into_iter()
        .find(|validity| *validity as u32 == self.argument);
        Some(validity.expect("the argument is the PreInsertValidity"))
    }
}

impl From<PreInsertValidity> for RangeOutcome {
    fn from(validity: PreInsertValidity) -> Self {
        Self {
            exception: RangeException::PreInsertValidity,
            argument: validity as u32,
        }
    }
}

impl From<CloneError> for RangeOutcome {
    fn from(error: CloneError) -> Self {
        match error {
            CloneError::Threw => Self::exception(RangeException::CloneThrew),
            CloneError::Append(validity) => validity.into(),
        }
    }
}

/// The validity as a result, an error where it says to throw.
fn check(validity: PreInsertValidity) -> Result<(), RangeOutcome> {
    match validity {
        PreInsertValidity::Valid => Ok(()),
        _ => Err(validity.into()),
    }
}

/// The exception a step that sets a boundary point answers, as a result.
fn check_range_exception(exception: RangeException, argument: u32) -> Result<(), RangeOutcome> {
    match exception {
        RangeException::None => Ok(()),
        _ => Err(RangeOutcome { exception, argument }),
    }
}

/// A boundary point as these steps hold it.
/// https://dom.spec.whatwg.org/#concept-range-bp
type BoundaryPoint = (NodeRef, u32);

/// A live range held across calls into C++. Like a `NodeRef`, it holds the start of the range's cell, which keeps the
/// range alive on the stack, and it reads the boundary points from the range's core anew each time it is asked.
#[derive(Clone, Copy)]
struct RangeRef {
    cell: NonNull<RangeCell>,
}

impl RangeRef {
    /// https://dom.spec.whatwg.org/#concept-range-start
    fn start(self) -> BoundaryPoint {
        // SAFETY: The range is live while it is held, and the borrow of its core ends here.
        let core = unsafe { self.cell.as_ref() }.core();
        // SAFETY: A range keeps its start node alive.
        (
            unsafe { NodeRef::from_pointer(core.start_container()) },
            core.start_offset(),
        )
    }

    /// https://dom.spec.whatwg.org/#concept-range-end
    fn end(self) -> BoundaryPoint {
        // SAFETY: The range is live while it is held, and the borrow of its core ends here.
        let core = unsafe { self.cell.as_ref() }.core();
        // SAFETY: A range keeps its end node alive.
        (
            unsafe { NodeRef::from_pointer(core.end_container()) },
            core.end_offset(),
        )
    }

    /// https://dom.spec.whatwg.org/#range-collapsed
    fn is_collapsed(self) -> bool {
        self.start() == self.end()
    }

    /// Sets the range's start and end to `boundary_point`, and tells the range's owner document, selection and
    /// highlights of the change.
    fn set_start_and_end(self, main_thread: &mut MainThread<'_>, (node, node_offset): BoundaryPoint) {
        {
            // SAFETY: The range is live while it is held, and the borrow of its core ends here.
            let core = unsafe { self.cell.as_ref() }.core();
            core.set_start(node.pointer(), node_offset);
            core.set_end(node.pointer(), node_offset);
        }
        hooks::range_boundary_points_set(main_thread, self.cell);
    }

    /// Sets the end of the range to `boundary_point`, and tells the range's owner document, selection and highlights of
    /// the change.
    /// https://dom.spec.whatwg.org/#concept-range-bp-set
    fn set_the_end(
        self,
        main_thread: &mut MainThread<'_>,
        (node, node_offset): BoundaryPoint,
    ) -> Result<(), RangeOutcome> {
        let exception = {
            // SAFETY: The range is live while it is held, and the borrow of its core ends here.
            let core = unsafe { self.cell.as_ref() }.core();
            set_the_start_or_end(main_thread, core, node.read(main_thread), node_offset, StartOrEnd::End)
        };
        check_range_exception(exception, node_offset)?;
        hooks::range_boundary_points_set(main_thread, self.cell);
        Ok(())
    }

    /// Selects `node` within the range, and tells the range's owner document, selection and highlights of the change.
    /// https://dom.spec.whatwg.org/#concept-range-select
    fn select(self, main_thread: &mut MainThread<'_>, node: NodeRef) -> Result<(), RangeOutcome> {
        let exception = {
            // SAFETY: The range is live while it is held, and the borrow of its core ends here.
            let core = unsafe { self.cell.as_ref() }.core();
            select(core, node.read(main_thread))
        };
        check_range_exception(exception, 0)?;
        hooks::range_boundary_points_set(main_thread, self.cell);
        Ok(())
    }
}

/// What the steps of one range method work with: the slot of the exception a step of the clones they make throws, and
/// the list that holds the nodes they collect and those of the algorithms they run.
struct Contents<'a, 'b> {
    exception: &'a mut HookException,
    list: &'a mut RootedNodes<'b>,
}

impl Contents<'_, '_> {
    /// A clone of `node`, with `subtree`.
    /// https://dom.spec.whatwg.org/#concept-node-clone
    fn clone(
        &mut self,
        main_thread: &mut MainThread<'_>,
        node: NodeRef,
        subtree: bool,
    ) -> Result<NodeRef, RangeOutcome> {
        // NB: Cloning a node without a document clones it into node's node document, with a null fallbackRegistry.
        let mut cloning = Cloning {
            exception: &mut *self.exception,
            fallback_registry: FallbackRegistry::null(),
            document: node.document(),
        };
        Ok(clone_a_node(
            main_thread,
            &mut cloning,
            node,
            subtree,
            None,
            false,
            self.list,
        )?)
    }

    /// Appends `node` to `parent`.
    /// https://dom.spec.whatwg.org/#concept-node-append
    fn append(&mut self, main_thread: &mut MainThread<'_>, node: NodeRef, parent: NodeRef) -> Result<(), RangeOutcome> {
        // To append a node to a parent, pre-insert node into parent before null.
        check(pre_insert_collecting(main_thread, node, parent, None, self.list))
    }

    /// https://dom.spec.whatwg.org/#clone-part-of-a-characterdata-node
    fn clone_part_of_a_character_data_node(
        &mut self,
        main_thread: &mut MainThread<'_>,
        node: NodeRef,
        data_offset: u32,
        count: u32,
    ) -> Result<NodeRef, RangeOutcome> {
        // To clone part of a CharacterData node given a CharacterData node node, an integer offset, and an integer
        // count:

        // 1. Let clone be a clone of node.
        let clone = self.clone(main_thread, node, false)?;

        // 2. Set clone’s data to the result of substringing data of node with offset and count.
        let data = substring_data(main_thread, node, data_offset, count)?;
        // SAFETY: The string lives until the data is replaced.
        replace_all_data(main_thread, clone, unsafe {
            BorrowedString::from_raw(data.raw_identity())
        });

        // 3. If clone is a ProcessingInstruction node, then update attributes from data given clone.
        // FIXME: Update the attributes of a ProcessingInstruction node from its data.

        // 4. Return clone.
        Ok(clone)
    }
}

/// https://dom.spec.whatwg.org/#concept-cd-substring
fn substring_data(
    main_thread: &MainThread<'_>,
    node: NodeRef,
    data_offset: u32,
    count: u32,
) -> Result<ak::Utf16String, RangeOutcome> {
    let node = node.read(main_thread);

    // 1. Let length be node’s length.
    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if data_offset as usize > node.length() {
        return Err(RangeOutcome::exception(RangeException::SubstringOffsetOutOfRange));
    }

    Ok(substring_of_data(node.data(), data_offset as usize, count as usize))
}

/// Replaces data of `node` with `data_offset`, `count`, and the empty string.
/// https://dom.spec.whatwg.org/#concept-cd-replace
fn replace_data_with_the_empty_string(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    data_offset: u32,
    count: u32,
) -> Result<(), RangeOutcome> {
    match super::character_data::replace_data(
        main_thread,
        node,
        data_offset as usize,
        count as usize,
        ak::Utf16StringUnits::Ascii(&[]),
        None,
    ) {
        true => Ok(()),
        false => Err(RangeOutcome::exception(RangeException::ReplacementOffsetOutOfRange)),
    }
}

/// The child of `ancestor` that is an inclusive ancestor of `node`, which `ancestor` is an ancestor of.
fn child_that_is_an_inclusive_ancestor_of<'a>(ancestor: Node<'a>, node: Node<'a>) -> Node<'a> {
    let mut child = node;
    while child.parent() != Some(ancestor) {
        child = child.parent().expect("a descendant has a parent");
    }
    child
}

/// The children of the common ancestor of a range that extracting and cloning the contents act on, see
/// find_children().
struct ChildrenOfCommonAncestor {
    first_partially_contained_child: Option<NodeRef>,
    last_partially_contained_child: Option<NodeRef>,
    /// Where the list holds the contained children, from this index to its end.
    contained_children: usize,
}

/// Steps 5 to 11 of extracting, and of cloning the contents of, the range from `start` to `end`, which is not collapsed,
/// and whose start node is not its end node where that is a CharacterData node. Pushes the contained children to `list`.
/// https://dom.spec.whatwg.org/#concept-range-extract
/// https://dom.spec.whatwg.org/#concept-range-clone
fn find_children(
    main_thread: &MainThread<'_>,
    (original_start_node, original_start_offset): BoundaryPoint,
    (original_end_node, original_end_offset): BoundaryPoint,
    list: &mut RootedNodes<'_>,
) -> Result<ChildrenOfCommonAncestor, RangeOutcome> {
    let original_start_node = original_start_node.read(main_thread);
    let original_end_node = original_end_node.read(main_thread);

    // 5. Let commonAncestor be the result of getting the common ancestor of range.
    // https://dom.spec.whatwg.org/#get-the-common-ancestor
    let mut common_ancestor = original_start_node;
    while !common_ancestor.is_inclusive_ancestor_of(original_end_node) {
        common_ancestor = common_ancestor
            .parent()
            .expect("a range's start node and end node share a root");
    }

    // 6. Let firstPartiallyContainedChild be null.
    // 7. If originalStartNode is not an inclusive ancestor of originalEndNode, then set firstPartiallyContainedChild to
    //    the first child of commonAncestor that is partially contained in range.
    // OPTIMIZATION: That is the child of commonAncestor that is an inclusive ancestor of originalStartNode, as no other
    //               child is an inclusive ancestor of the start node, and only one that comes after it can be one of
    //               the end node. And originalStartNode is an inclusive ancestor of originalEndNode exactly where it is
    //               commonAncestor.
    let first_partially_contained_child = (original_start_node != common_ancestor)
        .then(|| child_that_is_an_inclusive_ancestor_of(common_ancestor, original_start_node));

    // 8. Let lastPartiallyContainedChild be null.
    // 9. If originalEndNode is not an inclusive ancestor of originalStartNode, then set lastPartiallyContainedChild to
    //    the last child of commonAncestor that is partially contained in range.
    // OPTIMIZATION: As above, that is the child of commonAncestor that is an inclusive ancestor of originalEndNode.
    let last_partially_contained_child = (original_end_node != common_ancestor)
        .then(|| child_that_is_an_inclusive_ancestor_of(common_ancestor, original_end_node));

    // 10. Let containedChildren be a list of all children of commonAncestor that are contained in range, in tree order.
    // OPTIMIZATION: Those are the children between the boundary points, after the first partially contained child, or
    //               from the child at the start offset where commonAncestor is the start node, up to the last partially
    //               contained child, or the child at the end offset where commonAncestor is the end node.
    let contained_children = list.len();
    let mut child = match first_partially_contained_child {
        Some(first) => first.next_sibling(),
        None => common_ancestor.children().nth(original_start_offset as usize),
    };
    let past_contained_children = match last_partially_contained_child {
        Some(last) => Some(last),
        None => common_ancestor.children().nth(original_end_offset as usize),
    };
    while let Some(current) = child
        && Some(current) != past_contained_children
    {
        // 11. If any member of containedChildren is a doctype, then throw a "HierarchyRequestError" DOMException.
        if is_doctype(current) {
            return Err(RangeOutcome::exception(RangeException::ContainedChildIsADoctype));
        }
        list.push(NodeRef::from(current));
        child = current.next_sibling();
    }

    Ok(ChildrenOfCommonAncestor {
        first_partially_contained_child: first_partially_contained_child.map(NodeRef::from),
        last_partially_contained_child: last_partially_contained_child.map(NodeRef::from),
        contained_children,
    })
}

/// The boundary point that extracting and deleteContents() collapse the range to: steps 12 to 14 of extracting, which
/// are steps 5 to 7 of deleteContents().
/// https://dom.spec.whatwg.org/#concept-range-extract
/// https://dom.spec.whatwg.org/#dom-range-deletecontents
fn new_boundary_point(
    main_thread: &MainThread<'_>,
    (original_start_node, original_start_offset): BoundaryPoint,
    original_end_node: NodeRef,
) -> BoundaryPoint {
    let start_node = original_start_node.read(main_thread);
    let end_node = original_end_node.read(main_thread);

    // 12. Let newNode and newOffset be null.
    // 13. If originalStartNode is an inclusive ancestor of originalEndNode, then set newNode to originalStartNode and
    //     newOffset to originalStartOffset.
    if start_node.is_inclusive_ancestor_of(end_node) {
        return (original_start_node, original_start_offset);
    }

    // 14. Otherwise:
    //     1. Let referenceNode be originalStartNode.
    let mut reference_node = start_node;

    //     2. While referenceNode’s parent is non-null and is not an inclusive ancestor of originalEndNode: set
    //        referenceNode to its parent.
    while let Some(parent) = reference_node.parent()
        && !parent.is_inclusive_ancestor_of(end_node)
    {
        reference_node = parent;
    }

    //     3. Set newNode to the parent of referenceNode, and newOffset to referenceNode’s index + 1.
    //        NOTE: If referenceNode’s parent is null, it would be the root of range. And then it would be an inclusive
    //              ancestor of originalEndNode and we could not reach this point.
    let new_node = reference_node
        .parent()
        .expect("the root of a range is an inclusive ancestor of its end node");
    (NodeRef::from(new_node), offset(reference_node.index() + 1))
}

/// https://dom.spec.whatwg.org/#concept-range-extract
///
/// Extracts the live range `range`, or, where that is none, the range from `start` to `end`, a subrange of steps 17 and
/// 20.
/// NB: A subrange is a new Range object that only these steps can reach, and they read its start and end only before
///     they change anything, so it is held as its boundary points, and step 15 has nothing to set for it.
fn extract(
    main_thread: &mut MainThread<'_>,
    contents: &mut Contents<'_, '_>,
    range: Option<RangeRef>,
    start: BoundaryPoint,
    end: BoundaryPoint,
) -> Result<NodeRef, RangeOutcome> {
    let list_length = contents.list.len();

    // 1. Let fragment be the result of creating a document fragment given range’s start node’s node document.
    let fragment = create_document_fragment(main_thread, start.0.document());

    // 2. If range is collapsed, then return fragment.
    if start == end {
        return Ok(fragment);
    }

    // 3. Let originalStartNode, originalStartOffset, originalEndNode, and originalEndOffset be range’s start node,
    //    start offset, end node, and end offset, respectively.
    let (original_start_node, original_start_offset) = start;
    let (original_end_node, original_end_offset) = end;

    // 4. If originalStartNode is originalEndNode and it is a CharacterData node:
    if original_start_node == original_end_node && is_character_data(original_start_node.read(main_thread)) {
        // 1. Let clone be the result of cloning part of a CharacterData node given originalStartNode,
        //    originalStartOffset, and originalEndOffset − originalStartOffset.
        let clone = contents.clone_part_of_a_character_data_node(
            main_thread,
            original_start_node,
            original_start_offset,
            original_end_offset - original_start_offset,
        )?;

        // 2. Append clone to fragment.
        contents.append(main_thread, clone, fragment)?;

        // 3. Replace data of originalStartNode with originalStartOffset, originalEndOffset − originalStartOffset, and
        //    the empty string.
        replace_data_with_the_empty_string(
            main_thread,
            original_start_node,
            original_start_offset,
            original_end_offset - original_start_offset,
        )?;

        // 4. Return fragment.
        return Ok(fragment);
    }

    // 5. to 11.
    // NB: Range is start to end here, as nothing has changed it since step 3.
    let ChildrenOfCommonAncestor {
        first_partially_contained_child,
        last_partially_contained_child,
        contained_children,
    } = find_children(main_thread, start, end, contents.list)?;
    let contained_children_end = contents.list.len();

    // 12. to 14.
    let new_boundary_point = new_boundary_point(main_thread, start, original_end_node);

    // 15. Set range’s start and end to (newNode, newOffset).
    if let Some(range) = range {
        range.set_start_and_end(main_thread, new_boundary_point);
    }

    // 16. If firstPartiallyContainedChild is a CharacterData node:
    if let Some(first_partially_contained_child) = first_partially_contained_child {
        if is_character_data(first_partially_contained_child.read(main_thread)) {
            // NOTE: In this case, firstPartiallyContainedChild is originalStartNode.
            let length = offset(original_start_node.read(main_thread).length());

            // 1. Let clone be the result of cloning part of a CharacterData node given originalStartNode,
            //    originalStartOffset, and originalStartNode’s length − originalStartOffset.
            let clone = contents.clone_part_of_a_character_data_node(
                main_thread,
                original_start_node,
                original_start_offset,
                length.wrapping_sub(original_start_offset),
            )?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Replace data of originalStartNode with originalStartOffset, originalStartNode’s length −
            //    originalStartOffset, and the empty string.
            let length = offset(original_start_node.read(main_thread).length());
            replace_data_with_the_empty_string(
                main_thread,
                original_start_node,
                original_start_offset,
                length.wrapping_sub(original_start_offset),
            )?;
        }
        // 17. Otherwise, if firstPartiallyContainedChild is non-null:
        else {
            // 1. Let clone be a clone of firstPartiallyContainedChild.
            let clone = contents.clone(main_thread, first_partially_contained_child, false)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Let subrange be a new Range object whose start is (originalStartNode, originalStartOffset) and whose
            //    end is (firstPartiallyContainedChild, firstPartiallyContainedChild’s length).
            let subrange_end = (
                first_partially_contained_child,
                offset(first_partially_contained_child.read(main_thread).length()),
            );

            // 4. Let subfragment be the result of extracting subrange.
            let subfragment = extract(main_thread, contents, None, start, subrange_end)?;

            // 5. Append subfragment to clone.
            contents.append(main_thread, subfragment, clone)?;
        }
    }

    // 18. For each contained child of containedChildren: append contained child to fragment.
    for index in contained_children..contained_children_end {
        let contained_child = contents.list.get(index);
        contents.append(main_thread, contained_child, fragment)?;
    }

    // 19. If lastPartiallyContainedChild is a CharacterData node:
    if let Some(last_partially_contained_child) = last_partially_contained_child {
        if is_character_data(last_partially_contained_child.read(main_thread)) {
            // NOTE: In this case, lastPartiallyContainedChild is originalEndNode.

            // 1. Let clone be the result of cloning part of a CharacterData node given originalEndNode, 0, and
            //    originalEndOffset.
            let clone =
                contents.clone_part_of_a_character_data_node(main_thread, original_end_node, 0, original_end_offset)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Replace data of originalEndNode with 0, originalEndOffset, and the empty string.
            replace_data_with_the_empty_string(main_thread, original_end_node, 0, original_end_offset)?;
        }
        // 20. Otherwise, if lastPartiallyContainedChild is non-null:
        else {
            // 1. Let clone be a clone of lastPartiallyContainedChild.
            let clone = contents.clone(main_thread, last_partially_contained_child, false)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Let subrange be a new Range object whose start is (lastPartiallyContainedChild, 0) and whose end is
            //    (originalEndNode, originalEndOffset).
            // 4. Let subfragment be the result of extracting subrange.
            let subfragment = extract(main_thread, contents, None, (last_partially_contained_child, 0), end)?;

            // 5. Append subfragment to clone.
            contents.append(main_thread, subfragment, clone)?;
        }
    }

    contents.list.truncate(list_length);

    // 21. Return fragment.
    Ok(fragment)
}

/// https://dom.spec.whatwg.org/#concept-range-clone
///
/// Clones the contents of the range from `start` to `end`, the live range or a subrange of steps 13 and 16.
/// NB: A subrange is a new Range object that only these steps can reach, and they read its start and end only before
///     they change anything, so it is held as its boundary points.
fn clone_the_contents(
    main_thread: &mut MainThread<'_>,
    contents: &mut Contents<'_, '_>,
    start: BoundaryPoint,
    end: BoundaryPoint,
) -> Result<NodeRef, RangeOutcome> {
    let list_length = contents.list.len();

    // 1. Let fragment be the result of creating a document fragment given range’s start node’s node document.
    let fragment = create_document_fragment(main_thread, start.0.document());

    // 2. If range is collapsed, then return fragment.
    if start == end {
        return Ok(fragment);
    }

    // 3. Let originalStartNode, originalStartOffset, originalEndNode, and originalEndOffset be range’s start node,
    //    start offset, end node, and end offset, respectively.
    let (original_start_node, original_start_offset) = start;
    let (original_end_node, original_end_offset) = end;

    // 4. If originalStartNode is originalEndNode and it is a CharacterData node:
    if original_start_node == original_end_node && is_character_data(original_start_node.read(main_thread)) {
        // 1. Let clone be the result of cloning part of a CharacterData node given originalStartNode,
        //    originalStartOffset, and originalEndOffset − originalStartOffset.
        let clone = contents.clone_part_of_a_character_data_node(
            main_thread,
            original_start_node,
            original_start_offset,
            original_end_offset - original_start_offset,
        )?;

        // 2. Append clone to fragment.
        contents.append(main_thread, clone, fragment)?;

        // 3. Return fragment.
        return Ok(fragment);
    }

    // 5. to 11.
    // NB: Range is start to end here, as nothing has changed it since step 3.
    let ChildrenOfCommonAncestor {
        first_partially_contained_child,
        last_partially_contained_child,
        contained_children,
    } = find_children(main_thread, start, end, contents.list)?;
    let contained_children_end = contents.list.len();

    // 12. If firstPartiallyContainedChild is a CharacterData node:
    if let Some(first_partially_contained_child) = first_partially_contained_child {
        if is_character_data(first_partially_contained_child.read(main_thread)) {
            // NOTE: In this case, firstPartiallyContainedChild is originalStartNode.
            let length = offset(original_start_node.read(main_thread).length());

            // 1. Let clone be the result of cloning part of a CharacterData node given originalStartNode,
            //    originalStartOffset, and originalStartNode’s length − originalStartOffset.
            let clone = contents.clone_part_of_a_character_data_node(
                main_thread,
                original_start_node,
                original_start_offset,
                length.wrapping_sub(original_start_offset),
            )?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;
        }
        // 13. Otherwise, if firstPartiallyContainedChild is non-null:
        else {
            // 1. Let clone be a clone of firstPartiallyContainedChild.
            let clone = contents.clone(main_thread, first_partially_contained_child, false)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Let subrange be a new Range object whose start is (originalStartNode, originalStartOffset) and whose
            //    end is (firstPartiallyContainedChild, firstPartiallyContainedChild’s length).
            let subrange_end = (
                first_partially_contained_child,
                offset(first_partially_contained_child.read(main_thread).length()),
            );

            // 4. Let subfragment be the result of cloning the contents of subrange.
            let subfragment = clone_the_contents(main_thread, contents, start, subrange_end)?;

            // 5. Append subfragment to clone.
            contents.append(main_thread, subfragment, clone)?;
        }
    }

    // 14. For each contained child of containedChildren:
    for index in contained_children..contained_children_end {
        // 1. Let clone be a clone of contained child with subtree set to true.
        let clone = contents.clone(main_thread, contents.list.get(index), true)?;

        // 2. Append clone to fragment.
        contents.append(main_thread, clone, fragment)?;
    }

    // 15. If lastPartiallyContainedChild is a CharacterData node:
    if let Some(last_partially_contained_child) = last_partially_contained_child {
        if is_character_data(last_partially_contained_child.read(main_thread)) {
            // NOTE: In this case, lastPartiallyContainedChild is originalEndNode.

            // 1. Let clone be the result of cloning part of a CharacterData node given originalEndNode, 0, and
            //    originalEndOffset.
            let clone =
                contents.clone_part_of_a_character_data_node(main_thread, original_end_node, 0, original_end_offset)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;
        }
        // 16. Otherwise, if lastPartiallyContainedChild is non-null:
        else {
            // 1. Let clone be a clone of lastPartiallyContainedChild.
            let clone = contents.clone(main_thread, last_partially_contained_child, false)?;

            // 2. Append clone to fragment.
            contents.append(main_thread, clone, fragment)?;

            // 3. Let subrange be a new Range object whose start is (lastPartiallyContainedChild, 0) and whose end is
            //    (originalEndNode, originalEndOffset).
            // 4. Let subfragment be the result of cloning the contents of subrange.
            let subfragment = clone_the_contents(main_thread, contents, (last_partially_contained_child, 0), end)?;

            // 5. Append subfragment to clone.
            contents.append(main_thread, subfragment, clone)?;
        }
    }

    contents.list.truncate(list_length);

    // 17. Return fragment.
    Ok(fragment)
}

/// Step 4 of deleteContents(): pushes to `list` the nodes contained in the range from `start` to `end`, in tree order,
/// but for those whose parent is contained in it too.
/// https://dom.spec.whatwg.org/#dom-range-deletecontents
fn push_nodes_to_remove(
    main_thread: &MainThread<'_>,
    (start_node, start_offset): BoundaryPoint,
    (end_node, end_offset): BoundaryPoint,
    list: &mut RootedNodes<'_>,
) {
    let start_node = start_node.read(main_thread);
    let end_node = end_node.read(main_thread);
    let root = start_node.root();

    // 4. Let nodesToRemove be a list of all the nodes that are contained in this, in tree order, omitting any node
    //    whose parent is also contained in this.
    // OPTIMIZATION: One walk in tree order, from the first node after the start to the first node after the end, finds
    //               them without comparing boundary points. Every node it passes follows the start, and every one but
    //               the start node, which is not contained, and the inclusive ancestors of the end node, which are not
    //               contained either, ends before the end, so it is contained. The walk skips the descendants of a
    //               contained node, whose parents are contained, and the parent of every other node it passes is an
    //               inclusive ancestor of the start node or the end node, which is not contained.
    let first_node = match start_node.children().nth(start_offset as usize) {
        Some(child) => Some(child),
        None if start_node.first_child().is_some() => start_node.next_after_subtree(root),
        None => Some(start_node),
    };
    let past_last_node = match is_character_data(end_node) {
        true => end_node.next_after_subtree(root),
        false => end_node
            .children()
            .nth(end_offset as usize)
            .or_else(|| end_node.next_after_subtree(root)),
    };
    let mut node = first_node;
    while let Some(current) = node
        && Some(current) != past_last_node
    {
        if current == start_node || current.is_inclusive_ancestor_of(end_node) {
            node = current.next_in_tree_order();
            continue;
        }
        list.push(NodeRef::from(current));
        node = current.next_after_subtree(root);
    }
}

/// https://dom.spec.whatwg.org/#dom-range-deletecontents
fn delete_contents(
    main_thread: &mut MainThread<'_>,
    this: RangeRef,
    list: &mut RootedNodes<'_>,
) -> Result<(), RangeOutcome> {
    // 1. If this is collapsed, then return.
    if this.is_collapsed() {
        return Ok(());
    }

    // 2. Let originalStartNode, originalStartOffset, originalEndNode, and originalEndOffset be this’s start node,
    //    start offset, end node, and end offset, respectively.
    let start = this.start();
    let end = this.end();
    let (original_start_node, original_start_offset) = start;
    let (original_end_node, original_end_offset) = end;

    // 3. If originalStartNode is originalEndNode and it is a CharacterData node:
    if original_start_node == original_end_node && is_character_data(original_start_node.read(main_thread)) {
        // 1. Replace data of originalStartNode with originalStartOffset, originalEndOffset − originalStartOffset, and
        //    the empty string.
        replace_data_with_the_empty_string(
            main_thread,
            original_start_node,
            original_start_offset,
            original_end_offset - original_start_offset,
        )?;

        // 2. Return.
        return Ok(());
    }

    // 4. Let nodesToRemove be a list of all the nodes that are contained in this, in tree order, omitting any node
    //    whose parent is also contained in this.
    let nodes_to_remove = list.len();
    push_nodes_to_remove(main_thread, start, end, list);
    let nodes_to_remove_end = list.len();

    // 5. to 7.
    let new_boundary_point = new_boundary_point(main_thread, start, original_end_node);

    // 8. Set this’s start and end to (newNode, newOffset).
    this.set_start_and_end(main_thread, new_boundary_point);

    // 9. If originalStartNode is a CharacterData node, then replace data of originalStartNode with
    //    originalStartOffset, originalStartNode’s length − originalStartOffset, and the empty string.
    if is_character_data(original_start_node.read(main_thread)) {
        let length = offset(original_start_node.read(main_thread).length());
        replace_data_with_the_empty_string(
            main_thread,
            original_start_node,
            original_start_offset,
            length.wrapping_sub(original_start_offset),
        )?;
    }

    // 10. For each node of nodesToRemove, in tree order: remove node.
    for index in nodes_to_remove..nodes_to_remove_end {
        remove(main_thread, list.get(index), false);
    }
    list.truncate(nodes_to_remove);

    // 11. If originalEndNode is a CharacterData node, then replace data of originalEndNode with 0, originalEndOffset,
    //     and the empty string.
    if is_character_data(original_end_node.read(main_thread)) {
        replace_data_with_the_empty_string(main_thread, original_end_node, 0, original_end_offset)?;
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#concept-range-insert
fn insert(
    main_thread: &mut MainThread<'_>,
    range: RangeRef,
    node: NodeRef,
    list: &mut RootedNodes<'_>,
) -> Result<(), RangeOutcome> {
    // To insert a node node into a live range range:

    // 1. If range’s start node is a ProcessingInstruction or Comment node, is a Text node whose parent is null, or is
    //    node, then throw a "HierarchyRequestError" DOMException.
    let (start_node, start_offset) = range.start();
    let start_node_is_text = is_text(start_node.read(main_thread));
    if matches!(
        start_node.node_type(),
        NodeType::PROCESSING_INSTRUCTION_NODE | NodeType::COMMENT_NODE
    ) || (start_node_is_text && start_node.parent().is_none())
        || start_node == node
    {
        return Err(RangeOutcome::exception(
            RangeException::InappropriateStartNodeForInsertion,
        ));
    }

    // 2. Let referenceNode be null.
    // 3. If range’s start node is a Text node, then set referenceNode to that Text node.
    // 4. Otherwise, set referenceNode to the child of range’s start node whose index is range’s start offset if there
    //    is such a child; otherwise null.
    let mut reference_node = match start_node_is_text {
        true => Some(start_node),
        false => start_node
            .read(main_thread)
            .children()
            .nth(start_offset as usize)
            .map(NodeRef::from),
    };

    // 5. Let parent be range’s start node if referenceNode is null; otherwise referenceNode’s parent.
    let parent = match reference_node {
        None => start_node,
        Some(reference_node) => reference_node.parent().expect("the reference node has a parent"),
    };

    // 6. Ensure pre-insert validity given node, parent, referenceNode, and « ».
    check(ensure_pre_insert_validity_of(
        main_thread,
        node,
        parent,
        reference_node,
        ChildrenToExclude::Nothing,
    ))?;

    // 7. If range’s start node is a Text node, then set referenceNode to the result of splitting it with offset range’s
    //    start offset.
    let (start_node, start_offset) = range.start();
    if is_text(start_node.read(main_thread)) {
        reference_node = Some(split_text(main_thread, start_node, start_offset)?);
    }

    // 8. If node is referenceNode, then set referenceNode to its next sibling.
    if reference_node == Some(node) {
        reference_node = node.next_sibling();
    }

    // 9. If node’s parent is non-null, then remove node.
    if node.parent().is_some() {
        remove(main_thread, node, false);
    }

    // 10. Let newOffset be parent’s length if referenceNode is null; otherwise referenceNode’s index.
    let mut new_offset = match reference_node {
        None => parent.read(main_thread).length(),
        Some(reference_node) => reference_node.read(main_thread).index(),
    };

    // 11. Increase newOffset by node’s length if node is a DocumentFragment node; otherwise 1.
    new_offset += match node.node_type() {
        NodeType::DOCUMENT_FRAGMENT_NODE => node.read(main_thread).length(),
        _ => 1,
    };

    // 12. Pre-insert node into parent before referenceNode.
    check(pre_insert_collecting(main_thread, node, parent, reference_node, list))?;

    // 13. If range is collapsed, then set range’s end to (parent, newOffset).
    // NB: This sets the end as setEnd() does, which throws where script has shortened parent since step 10.
    if range.is_collapsed() {
        range.set_the_end(main_thread, (parent, offset(new_offset)))?;
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#concept-text-split
fn split_text(main_thread: &mut MainThread<'_>, node: NodeRef, split_offset: u32) -> Result<NodeRef, RangeOutcome> {
    // 1. Let length be node’s length.
    // 2. If offset is greater than length, then throw an "IndexSizeError" DOMException.
    if split_offset as usize > node.read(main_thread).length() {
        return Err(RangeOutcome::exception(RangeException::SplitOffsetOutOfRange));
    }
    split_text_after_checking_offset(main_thread, node, split_offset as usize)
        .ok_or(RangeOutcome::exception(RangeException::ReplacementOffsetOutOfRange))
}

/// https://dom.spec.whatwg.org/#dom-range-surroundcontents
fn surround_contents(
    main_thread: &mut MainThread<'_>,
    contents: &mut Contents<'_, '_>,
    this: RangeRef,
    new_parent: NodeRef,
) -> Result<(), RangeOutcome> {
    // 1. If a non-Text node is partially contained in this, then throw an "InvalidStateError" DOMException.
    // OPTIMIZATION: Only the start node or the end node can be a Text node that is an inclusive ancestor of either, so
    //               a node that is not a Text node is partially contained exactly where the closest inclusive ancestors
    //               of the start node and the end node that are not Text nodes differ.
    let closest_non_text_inclusive_ancestor = |node: NodeRef| match is_text(node.read(main_thread)) {
        true => node.parent(),
        false => Some(node),
    };
    if closest_non_text_inclusive_ancestor(this.start().0) != closest_non_text_inclusive_ancestor(this.end().0) {
        return Err(RangeOutcome::exception(RangeException::NonTextNodeIsPartiallyContained));
    }

    // 2. If newParent is a Document, DocumentType, or DocumentFragment node, then throw an "InvalidNodeTypeError"
    //    DOMException.
    if matches!(
        new_parent.node_type(),
        NodeType::DOCUMENT_NODE | NodeType::DOCUMENT_TYPE_NODE | NodeType::DOCUMENT_FRAGMENT_NODE
    ) {
        return Err(RangeOutcome::exception(RangeException::InvalidNewParentType));
    }

    // 3. Let fragment be the result of extracting this.
    let fragment = extract(main_thread, contents, Some(this), this.start(), this.end())?;

    // 4. If newParent has children, then replace all with null within newParent.
    if new_parent.first_child().is_some() {
        replace_all_collecting(main_thread, None, new_parent, contents.list);
    }

    // 5. Insert newParent into this.
    insert(main_thread, this, new_parent, contents.list)?;

    // 6. Append fragment to newParent.
    contents.append(main_thread, fragment, new_parent)?;

    // 7. Select newParent within this.
    this.select(main_thread, new_parent)
}

/// Runs `method` on `range`, with `node` as the argument of insertNode() and surroundContents(), and answers the
/// fragment that extractContents() and cloneContents() return, or which DOMException to throw. Where a step of cloning a
/// node that C++ runs throws, answers RangeException::CloneThrew, and `exception` holds the exception. `list` holds the
/// nodes the steps collect.
fn change_contents(
    main_thread: &mut MainThread<'_>,
    range: RangeRef,
    method: RangeContentsMethod,
    node: Option<NodeRef>,
    exception: &mut HookException,
    list: &mut RootedNodes<'_>,
) -> Result<Option<NodeRef>, RangeOutcome> {
    let mut contents = Contents { exception, list };
    match method {
        // The extractContents() method steps are to return the result of extracting this.
        RangeContentsMethod::ExtractContents => {
            extract(main_thread, &mut contents, Some(range), range.start(), range.end()).map(Some)
        }
        // The cloneContents() method steps are to return the result of cloning the contents of this.
        RangeContentsMethod::CloneContents => {
            clone_the_contents(main_thread, &mut contents, range.start(), range.end()).map(Some)
        }
        RangeContentsMethod::DeleteContents => delete_contents(main_thread, range, contents.list).map(|()| None),
        // The insertNode(node) method steps are to insert node into this.
        RangeContentsMethod::InsertNode => insert(
            main_thread,
            range,
            node.expect("insertNode() takes a node"),
            contents.list,
        )
        .map(|()| None),
        RangeContentsMethod::SurroundContents => surround_contents(
            main_thread,
            &mut contents,
            range,
            node.expect("surroundContents() takes a node"),
        )
        .map(|()| None),
    }
}

/// Runs `method` on `range`, with `node` as the argument of insertNode() and surroundContents(), for DOM::Range, and
/// answers which DOMException to throw, if one is thrown. Sets `fragment` to the fragment extractContents() and
/// cloneContents() return. Where a step of cloning a node that C++ runs throws, answers RangeException::CloneThrew, and
/// `exception` holds the exception. `list` holds the nodes the steps collect.
///
/// # Safety
///
/// The range must be live, `node` a live node for insertNode() and surroundContents(), `exception` a slot that holds no
/// exception and `list` the core of an empty DOM::RootedNodeList that live for the call, and the call must be made on
/// the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_range_change_contents(
    range: &RangeCell,
    method: RangeContentsMethod,
    node: RawNullableNodeRef,
    exception: &mut HookException,
    list: &RootedNodeListCore,
    fragment: &mut NullableNodeRef,
) -> RangeOutcome {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let range = RangeRef {
        cell: NonNull::from(range),
    };
    // SAFETY: The list lives for the call, and only this code uses it.
    let mut list = unsafe { RootedNodes::from_core(list) };
    match change_contents(&mut main_thread, range, method, node.into(), exception, &mut list) {
        Ok(changed) => {
            *fragment = changed.into();
            RangeOutcome::NONE
        }
        Err(outcome) => outcome,
    }
}

/// Runs `method` on `this`, with `node` as the argument of insertNode() and surroundContents(), for the Rust bindings,
/// and answers the fragment that extractContents() and cloneContents() return, or which DOMException to throw. Where a
/// step of cloning a node that C++ runs throws, answers RangeException::CloneThrew, and `exception` holds the
/// exception.
///
/// # Safety
///
/// The range must be live, `node` a live node for insertNode() and surroundContents(), `exception` must hold no
/// exception, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn range_change_contents<'a>(
    this: &'a RangeCell,
    method: RangeContentsMethod,
    node: Option<&NodeCell>,
    exception: &mut HookException,
) -> Result<Option<&'a NodeCell>, RangeOutcome> {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let range = RangeRef {
        cell: NonNull::from(this),
    };
    // SAFETY: The node is live.
    let node = node.map(|node| unsafe { NodeRef::from_cell(node, &main_thread) });
    // SAFETY: Guaranteed by the caller. The list holds the nodes the steps collect.
    let changed = unsafe {
        with_rooted_node_list(|list| change_contents(&mut main_thread, range, method, node, exception, list))
    }?;
    // SAFETY: The fragment that a range method returns is a new node, which the conservative scan keeps alive while the
    //         caller holds it on the stack.
    Ok(changed.map(|fragment| unsafe { &*core::ptr::from_ref(fragment.cell()) }))
}
