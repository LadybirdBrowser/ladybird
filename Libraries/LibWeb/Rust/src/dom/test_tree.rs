/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Trees of nodes for unit tests: real prefixes, in cells of an arena that stands in for the GC heap region, which the
//! nodes' compressed pointers are offsets into.

use core::mem::ManuallyDrop;
use core::mem::MaybeUninit;
use std::sync::OnceLock;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use super::element::Element;
use super::element_core::ElementCore;
use super::links::append_child_for_test;
use super::node::Node;
use super::node::NodeCell;
use super::node::compress;
use super::node_class::NodeClassId;
use super::node_core::CPP_NODE_HAS_ASSIGNED_SLOT;
use super::node_core::CharacterDataCore;
use super::node_core::DocumentCore;
use super::node_core::DocumentFragmentCore;
use super::node_core::NodeCore;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_core::TEXT_RARE_DATA_CORE_OFFSET;
use super::node_core::TextCore;
use super::node_core::TreeVersions;
use super::node_ref::NodeRef;
use super::prefix::CharacterDataPrefix;
use super::prefix::DocumentFragmentPrefix;
use super::prefix::DocumentPrefix;
use super::prefix::ElementPrefix;
use super::prefix::NodePrefix;
use super::prefix::ParentNodePrefix;
use super::prefix::ShadowRootPrefix;
use super::prefix::TextPrefix;
use super::qualified_name::QualifiedNameField;
use super::slots::ShadowRootCore;
use crate::css::style::tree::StyleNodeID;
use crate::css::style::tree::TreeScopeID;
use crate::stage::MainThread;

/// A node's cell: the prefix of the node's class, and zeros after it.
#[repr(C, align(8))]
union TestCell {
    node: ManuallyDrop<NodePrefix>,
    character_data: ManuallyDrop<CharacterDataPrefix>,
    text: ManuallyDrop<TextPrefix>,
    document_fragment: ManuallyDrop<DocumentFragmentPrefix>,
    shadow_root: ManuallyDrop<ShadowRootPrefix>,
    document: ManuallyDrop<DocumentPrefix>,
    element: ManuallyDrop<ElementPrefix>,
}

const ARENA_CELLS: usize = 1 << 14;

/// The cells of every test's nodes, which the heap region base of the process points just below.
struct Arena {
    cells: *mut MaybeUninit<TestCell>,
    next: AtomicUsize,
}

// SAFETY: Each cell is handed out once, to the test that allocates it.
unsafe impl Send for Arena {}
unsafe impl Sync for Arena {}

impl Arena {
    /// The base that the compressed pointers of the cells are offsets from, which keeps the first one from being 0.
    fn base(&self) -> usize {
        self.cells as usize - 8
    }
}

fn arena() -> &'static Arena {
    static ARENA: OnceLock<Arena> = OnceLock::new();
    ARENA.get_or_init(|| {
        let cells = Box::leak(Box::<[TestCell]>::new_uninit_slice(ARENA_CELLS)).as_mut_ptr();
        let arena = Arena {
            cells,
            next: AtomicUsize::new(0),
        };
        // SAFETY: No node exists yet, and every test reaches its nodes through this, which synchronizes with it.
        unsafe { super::node::set_heap_region_base_for_test(arena.base()) };
        arena
    })
}

fn pointer_of(node: Node<'_>) -> NodePointer {
    compress(node.cell())
}

/// A new node of `node_type`, the root of a tree of its own. An element is a `div` in no namespace, and a CharacterData
/// node has no data.
pub(crate) fn node<'a>(main_thread: &'a MainThread<'_>, node_type: NodeType) -> Node<'a> {
    match node_type {
        NodeType::ELEMENT_NODE => element(
            main_thread,
            ElementCore::for_test(QualifiedNameField::for_test("div", None)),
        )
        .node(),
        NodeType::TEXT_NODE
        | NodeType::CDATA_SECTION_NODE
        | NodeType::PROCESSING_INSTRUCTION_NODE
        | NodeType::COMMENT_NODE => character_data(main_thread, node_type, ""),
        _ => new_node(main_thread, node_type, class_of(node_type), |_| {}, None),
    }
}

/// A new CharacterData node of `node_type` with the data `data`, the root of a tree of its own. A Text node has no
/// assigned slot.
pub(crate) fn character_data<'a>(main_thread: &'a MainThread<'_>, node_type: NodeType, data: &str) -> Node<'a> {
    let node = new_node(main_thread, node_type, class_of(node_type), |_| {}, None);
    // SAFETY: Every CharacterData node of a test tree starts with a CharacterDataPrefix, and no reference to this one's
    //         core exists yet.
    unsafe {
        let cell = node.cell() as *const NodeCell as *mut TestCell;
        (&raw mut (*(*cell).character_data).core).write(CharacterDataCore::for_test(data));
    }
    node
}

/// A new element with the core `core`, the root of a tree of its own.
pub(crate) fn element<'a>(main_thread: &'a MainThread<'_>, core: ElementCore) -> Element<'a> {
    element_of_class(main_thread, NodeClassId::Element, core)
}

/// A new element of the class `class_id`, with the core `core`, the root of a tree of its own.
pub(crate) fn element_of_class<'a>(
    main_thread: &'a MainThread<'_>,
    class_id: NodeClassId,
    core: ElementCore,
) -> Element<'a> {
    assert!(class_id.is_a(NodeClassId::Element));
    new_node(main_thread, NodeType::ELEMENT_NODE, class_id, |_| {}, Some(core))
        .as_element()
        .unwrap()
}

/// A new shadow root of `host`, whose mode is "open".
pub(crate) fn shadow_root<'a>(main_thread: &'a MainThread<'_>, host: Node<'a>) -> Node<'a> {
    attach_shadow_root(main_thread, host, |_| {})
}

/// A new shadow root of `host`, whose mode is "closed".
pub(crate) fn closed_shadow_root<'a>(main_thread: &'a MainThread<'_>, host: Node<'a>) -> Node<'a> {
    attach_shadow_root(main_thread, host, NodeCore::set_is_closed_shadow_root_for_test)
}

fn attach_shadow_root<'a>(
    main_thread: &'a MainThread<'_>,
    host: Node<'a>,
    initialize: impl FnOnce(&mut NodeCore),
) -> Node<'a> {
    let shadow_root = new_node(
        main_thread,
        NodeType::DOCUMENT_FRAGMENT_NODE,
        NodeClassId::ShadowRoot,
        initialize,
        None,
    );
    set_host(shadow_root, host);
    if let Some(element) = host.as_element() {
        element.core().set_shadow_root_for_test(Some(pointer_of(shadow_root)));
    }
    shadow_root
}

/// Assigns `slottable`, an element or a Text node, to `slot`.
pub(crate) fn set_assigned_slot(slottable: Node<'_>, slot: Node<'_>) {
    slottable.core().cpp_flags().set(CPP_NODE_HAS_ASSIGNED_SLOT, true);
    if let Some(element) = slottable.as_element() {
        element.core().set_assigned_slot_for_test(Some(pointer_of(slot)));
        return;
    }
    assert!(matches!(
        slottable.node_type(),
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE
    ));
    // SAFETY: Every Text node of a test tree starts with a TextPrefix.
    let cell = unsafe { &*(slottable.cell() as *const NodeCell as *const TestCell) };
    let rare_data = &unsafe { &cell.text }.character_data.node.rare_data;
    if rare_data.is_null() {
        // NB: Zeros, as an empty DOM::Text::RareData holds them in the fields Rust reads, and the core of a Text node
        //     without an assigned slot or a maximum length. The test tree keeps it for the rest of the process.
        let words = Box::leak(Box::new([0u64; TEXT_RARE_DATA_WORDS]));
        let bytes = words.as_mut_ptr().cast::<u8>();
        // SAFETY: The words hold the core at its offset, which is aligned for it.
        unsafe {
            bytes
                .add(TEXT_RARE_DATA_CORE_OFFSET)
                .cast::<TextCore>()
                .write(TextCore::null_for_test());
        }
        rare_data.set_for_test(bytes);
    }
    // SAFETY: The node is a Text node, whose rare data is laid out as a DOM::Text::RareData.
    unsafe { rare_data.text_core() }
        .expect("the Text node has rare data")
        .set_assigned_slot_for_test(Some(pointer_of(slot)));
}

/// The size of the rare data of a Text node of a test tree, in words: enough to hold its TextCore.
const TEXT_RARE_DATA_WORDS: usize = (TEXT_RARE_DATA_CORE_OFFSET + size_of::<TextCore>()).div_ceil(8);

/// Sets the host of a DocumentFragment node.
pub(crate) fn set_host(fragment: Node<'_>, host: Node<'_>) {
    assert_eq!(fragment.node_type(), NodeType::DOCUMENT_FRAGMENT_NODE);
    // SAFETY: Every DocumentFragment of a test tree starts with a DocumentFragmentPrefix.
    let cell = unsafe { &*(fragment.cell() as *const NodeCell as *const TestCell) };
    unsafe { &cell.document_fragment }
        .core
        .set_host_for_test(Some(pointer_of(host)));
}

/// The class of a node of `node_type` that is no shadow root, as the test trees have it.
fn class_of(node_type: NodeType) -> NodeClassId {
    match node_type {
        NodeType::ELEMENT_NODE => NodeClassId::Element,
        NodeType::ATTRIBUTE_NODE => NodeClassId::Attr,
        NodeType::TEXT_NODE => NodeClassId::Text,
        NodeType::CDATA_SECTION_NODE => NodeClassId::CDATASection,
        NodeType::PROCESSING_INSTRUCTION_NODE => NodeClassId::ProcessingInstruction,
        NodeType::COMMENT_NODE => NodeClassId::Comment,
        NodeType::DOCUMENT_NODE => NodeClassId::Document,
        NodeType::DOCUMENT_TYPE_NODE => NodeClassId::DocumentType,
        NodeType::DOCUMENT_FRAGMENT_NODE => NodeClassId::DocumentFragment,
        _ => panic!("no class of nodes has the type {node_type:?}"),
    }
}

fn new_node<'a>(
    main_thread: &'a MainThread<'_>,
    node_type: NodeType,
    class_id: NodeClassId,
    initialize: impl FnOnce(&mut NodeCore),
    element_core: Option<ElementCore>,
) -> Node<'a> {
    // NB: Every node but a document gets a document of its own, whose core the DOM algorithms read.
    let document = (node_type != NodeType::DOCUMENT_NODE).then(|| {
        pointer_of(new_node(
            main_thread,
            NodeType::DOCUMENT_NODE,
            NodeClassId::Document,
            (|_| {}) as fn(&mut NodeCore),
            None,
        ))
    });
    let arena = arena();
    let index = arena.next.fetch_add(1, Ordering::Relaxed);
    assert!(index < ARENA_CELLS, "the test arena is full");
    // SAFETY: The index is in the arena, and no other node has this cell.
    let cell = unsafe { &mut *arena.cells.add(index) };
    // SAFETY: A test cell starts with its node's cell.
    let pointer = compress(unsafe { &*(cell as *mut MaybeUninit<TestCell> as *const NodeCell) });
    let mut core = NodeCore::for_test(node_type, pointer, document.unwrap_or(pointer));
    initialize(&mut core);
    let node = NodePrefix::for_test(class_id, core);
    let parent_node = |node| ParentNodePrefix { node };
    let character_data = |node| CharacterDataPrefix {
        node,
        core: CharacterDataCore::for_test(""),
    };
    // SAFETY: The cell is this node's alone. The zeros past the prefix stand for the fields of C++, which no test reads.
    unsafe { cell.as_mut_ptr().write_bytes(0, 1) };
    let cell = cell.write(match node_type {
        NodeType::ELEMENT_NODE => TestCell {
            element: ManuallyDrop::new(ElementPrefix::for_test(
                parent_node(node),
                element_core.expect("an element has a core"),
            )),
        },
        NodeType::DOCUMENT_NODE => TestCell {
            document: ManuallyDrop::new(DocumentPrefix::for_test(parent_node(node), DocumentCore::for_test())),
        },
        NodeType::DOCUMENT_FRAGMENT_NODE if class_id == NodeClassId::ShadowRoot => TestCell {
            shadow_root: ManuallyDrop::new(ShadowRootPrefix {
                document_fragment: DocumentFragmentPrefix {
                    parent_node: parent_node(node),
                    tree_versions: TreeVersions::for_test(),
                    core: DocumentFragmentCore::null_for_test(),
                },
                core: ShadowRootCore::empty_for_test(),
            }),
        },
        NodeType::DOCUMENT_FRAGMENT_NODE => TestCell {
            document_fragment: ManuallyDrop::new(DocumentFragmentPrefix {
                parent_node: parent_node(node),
                tree_versions: TreeVersions::for_test(),
                core: DocumentFragmentCore::null_for_test(),
            }),
        },
        NodeType::TEXT_NODE | NodeType::CDATA_SECTION_NODE => TestCell {
            text: ManuallyDrop::new(TextPrefix {
                character_data: character_data(node),
            }),
        },
        NodeType::PROCESSING_INSTRUCTION_NODE | NodeType::COMMENT_NODE => TestCell {
            character_data: ManuallyDrop::new(character_data(node)),
        },
        _ => TestCell {
            node: ManuallyDrop::new(node),
        },
    });
    // SAFETY: The cell lives for the rest of the process, and only the test that made it changes its tree, which it
    //         does not while it reads it.
    unsafe { Node::from_cell(&*(cell as *mut TestCell as *const NodeCell), main_thread) }
}

/// The core of a document of a test tree.
pub(crate) fn document_core<'a>(document: Node<'a>) -> &'a DocumentCore {
    assert_eq!(document.node_type(), NodeType::DOCUMENT_NODE);
    // SAFETY: Every document of a test tree starts with a DocumentPrefix.
    let cell = unsafe { &*(document.cell() as *const NodeCell as *const TestCell) };
    &unsafe { &cell.document }.core
}

/// Makes `document` the node document of `node`.
pub(crate) fn set_document(node: Node<'_>, document: Node<'_>) {
    assert_eq!(document.node_type(), NodeType::DOCUMENT_NODE);
    node.core().set_document_for_test(pointer_of(document));
}

/// Gives the node the identity `node` in its document's style engine, or none.
pub(crate) fn set_style_node_id(node: Node<'_>, style_node_id: Option<StyleNodeID>) {
    node.core().set_style_node_id(style_node_id);
}

/// Numbers the tree scope of a shadow root.
pub(crate) fn set_style_engine_tree_scope(shadow_root: Node<'_>, tree_scope: TreeScopeID) {
    assert!(shadow_root.is_shadow_root());
    // SAFETY: Every DocumentFragment of a test tree starts with a DocumentFragmentPrefix.
    let cell = unsafe { &*(shadow_root.cell() as *const NodeCell as *const TestCell) };
    unsafe { &cell.document_fragment }
        .core
        .set_style_engine_tree_scope_for_test(tree_scope);
}

/// Appends `child`, the root of a tree of its own, to `parent`'s children.
pub(crate) fn append_child(parent: Node<'_>, child: Node<'_>) {
    append_child_for_test(NodeRef::from(parent), NodeRef::from(child));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_to_the_nodes_they_name() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let first = node(&main_thread, NodeType::TEXT_NODE);
        let second = node(&main_thread, NodeType::COMMENT_NODE);
        append_child(parent, first);
        append_child(parent, second);

        assert_eq!(parent.first_child(), Some(first));
        assert_eq!(parent.last_child(), Some(second));
        assert_eq!(first.parent(), Some(parent));
        assert_eq!(first.next_sibling(), Some(second));
        assert_eq!(second.previous_sibling(), Some(first));
        assert_eq!(first.previous_sibling(), None);
        assert_eq!(second.next_sibling(), None);
        assert_eq!(parent.parent(), None);
        assert_eq!(second.node_type(), NodeType::COMMENT_NODE);
    }

    #[test]
    fn a_node_is_the_root_of_its_tree_until_it_is_appended() {
        let main_thread = MainThread::for_test();
        let root = node(&main_thread, NodeType::DOCUMENT_FRAGMENT_NODE);
        let element = node(&main_thread, NodeType::ELEMENT_NODE);
        let text = node(&main_thread, NodeType::TEXT_NODE);
        append_child(element, text);
        assert_eq!(text.root(), element);
        assert_eq!(root.root(), root);

        append_child(root, element);
        assert_eq!(element.root(), root);
        assert_eq!(text.root(), root);
    }

    #[test]
    fn a_fragment_leads_to_its_host() {
        let main_thread = MainThread::for_test();
        let host = node(&main_thread, NodeType::ELEMENT_NODE);
        let shadow_root = shadow_root(&main_thread, host);
        assert!(shadow_root.is_shadow_root());
        assert_eq!(shadow_root.host(), Some(host));
        assert!(!host.is_shadow_root());

        let fragment = node(&main_thread, NodeType::DOCUMENT_FRAGMENT_NODE);
        assert_eq!(fragment.host(), None);
        assert!(!fragment.is_shadow_root());
    }

    #[test]
    fn handles_are_equal_exactly_when_they_are_the_same_node() {
        let main_thread = MainThread::for_test();
        let parent = node(&main_thread, NodeType::ELEMENT_NODE);
        let child = node(&main_thread, NodeType::ELEMENT_NODE);
        append_child(parent, child);
        assert_eq!(child.parent().unwrap(), parent);
        assert_ne!(child, parent);
        assert!(core::ptr::eq(child.parent().unwrap().cell(), parent.cell()));
    }
}
