/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classes of elements, whose objects Rust defines. Rust allocates every element from LibGC's heap with an
//! allocator of its class's own, and lays it out as the object of its layout class, the nearest of DOM::Element,
//! HTML::HTMLElement, MathML::MathMLElement and SVG::SVGElement it is: an ElementObject, HTMLElementObject,
//! MathMLElementObject or SVGElementObject, which Rust makes, traces, finalizes and destroys.
//!
//! A class of HTML elements can keep its state in a payload after that object, see RustPayload. Rust lays such an
//! element out as an HTMLElementObjectWithPayload, whose type info traces, finalizes and destroys the payload with the
//! rest. So does every SVG element, whose state is an SvgElementState. The C++ classes of elements are shells, see
//! node_objects.rs.
//!
//! The members C++ keeps in the opaque slots of an element's prefixes, its rare data among them, start out empty, and
//! C++ only reaches into them for an element that has needed them. Rust compares the slots with what they start out as,
//! and only then calls into C++: to visit the cells they hold, to measure the memory they hold, to finalize them, and to
//! destroy them. Rust destroys what the element's core holds itself. An element that C++ has nothing to visit for may
//! be traced on any thread, see traced_on_owner_thread().

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use libgc_api::capi::CellTypeInfo;
use libgc_api::cell::{self, Allocator, RustCell};
use libgc_api::visitor::EdgeStores;
use libgc_api::{Trace, Visitor};

use super::attributes;
use super::element_core::ElementCore;
use super::element_steps;
use super::element_steps::CreationStep;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_class::RUST_OWNED_ELEMENT_CLASS_INDICES;
use super::node_class::RUST_OWNED_ELEMENT_CLASSES;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_objects::ParserAllocations;
use super::node_objects::allocate;
use super::node_objects::node_objects;
use super::node_ref::NodeRef;
use super::prefix::CxxWords;
use super::prefix::ElementPrefix;
use super::prefix::HTMLElementPrefix;
use super::prefix::MathMLElementPrefix;
use super::prefix::NodePrefix;
use super::prefix::ParentNodePrefix;
use super::qualified_name::QualifiedNameImpl;
use super::trace::configure_write_barriers;
use crate::stage::MainThread;
use crate::svg::svg_element::SvgElementState;

crate::stage::main_thread_ffi_entries!(without_host);

/// The number of classes of elements whose objects Rust defines.
const CLASS_COUNT: usize = RUST_OWNED_ELEMENT_CLASSES.len();

/// The layout, initial words, allocator and steps for making an element of this class.
pub(super) struct ElementClass {
    class_id: NodeClassId,
    layout: NodeClassId,
    cell_size: u32,
    words: CxxWords,
    allocator: Allocator,
    payload: Option<&'static PayloadClass>,
    creation_steps: Option<CreationStep>,
}

/// The classes, by their index in RUST_OWNED_ELEMENT_CLASSES.
pub(super) type ElementClasses = [ElementClass; CLASS_COUNT];

/// The type of the object of a layout class, which starts with the class's prefix.
///
/// # Safety
///
/// The type must be #[repr(C)], and start with an ElementPrefix.
unsafe trait ElementLayoutObject: RustCell {
    #[inline(always)]
    fn element(&self) -> &ElementPrefix {
        // SAFETY: The object starts with its ElementPrefix.
        unsafe { &*core::ptr::from_ref(self).cast::<ElementPrefix>() }
    }

    #[inline(always)]
    fn node(&self) -> &NodeCell {
        // SAFETY: The object starts with its NodePrefix, so it is a node.
        unsafe { &*core::ptr::from_ref(self).cast::<NodeCell>() }
    }
}

/// Implements what every object type has alike: its Trace, which traces its fields and then has C++ visit the slots
/// that hold cells, its RustCell and its Drop.
macro_rules! element_object {
    ($object:ident, $name:literal, $field:ident) => {
        // SAFETY: Traces every field, and has C++ visit the members of the opaque slots where they hold cells.
        unsafe impl Trace for $object {
            #[inline(always)]
            fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
                self.$field.trace(visitor);
                trace_cxx_members(self, visitor);
            }

            fn edge_stores() -> EdgeStores {
                EdgeStores::of_field(|object: &Self| &object.$field)
            }
        }

        // SAFETY: The object is #[repr(C)], starts with the header of its cell, which its WrappablePrefix lays out, and
        //         is the size and alignment of the C++ class, which fits a cell.
        unsafe impl RustCell for $object {
            const NAME: &'static str = $name;
        }

        impl Drop for $object {
            fn drop(&mut self) {
                // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this.
                unsafe { destroy(self) }
            }
        }
    };
}

/// A whole element of a class whose layout class is DOM::Element.
/// https://dom.spec.whatwg.org/#interface-element
#[repr(C)]
pub struct ElementObject {
    element: ElementPrefix,
}

element_object!(ElementObject, "Element", element);

// SAFETY: The object starts with its ElementPrefix.
unsafe impl ElementLayoutObject for ElementObject {}

/// A whole element of a class whose layout class is HTML::HTMLElement.
/// https://html.spec.whatwg.org/multipage/dom.html#htmlelement
#[repr(C)]
pub struct HTMLElementObject {
    html_element: HTMLElementPrefix,
}

element_object!(HTMLElementObject, "HTMLElement", html_element);

// SAFETY: The object starts with its ElementPrefix.
unsafe impl ElementLayoutObject for HTMLElementObject {}

/// A whole element of a class whose layout class is MathML::MathMLElement.
/// https://w3c.github.io/mathml-core/#dom-mathmlelement
#[repr(C)]
pub struct MathMLElementObject {
    mathml_element: MathMLElementPrefix,
}

element_object!(MathMLElementObject, "MathMLElement", mathml_element);

// SAFETY: The object starts with its ElementPrefix.
unsafe impl ElementLayoutObject for MathMLElementObject {}

/// A whole element of a class whose layout class is SVG::SVGElement, whose C++ class is a shell over DOM::Element.
/// https://svgwg.org/svg2-draft/types.html#InterfaceSVGElement
#[repr(C)]
pub(crate) struct SVGElementObject {
    element: ElementPrefix,
    state: SvgElementState,
}

// SAFETY: Traces every field, and has C++ visit the members of the opaque slots where they hold cells.
unsafe impl Trace for SVGElementObject {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.element.trace(visitor);
        self.state.trace(visitor);
        trace_cxx_members(self, visitor);
    }

    fn edge_stores() -> EdgeStores {
        EdgeStores::of_parts([ElementPrefix::edge_stores(), SvgElementState::edge_stores()])
    }
}

// SAFETY: The object is #[repr(C)], and starts with the header of its cell, which its WrappablePrefix lays out.
unsafe impl RustCell for SVGElementObject {
    const NAME: &'static str = "SVGElement";
}

impl Drop for SVGElementObject {
    fn drop(&mut self) {
        // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this.
        unsafe { destroy(self) }
    }
}

// SAFETY: The object starts with its ElementPrefix.
unsafe impl ElementLayoutObject for SVGElementObject {}

impl SVGElementObject {
    /// The state of the element at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live SVG element, which lives for `'a`.
    #[inline(always)]
    pub(super) unsafe fn state_at<'a>(cell: *const c_void) -> &'a SvgElementState {
        // SAFETY: Guaranteed by the caller.
        unsafe { &(*cell.cast::<Self>()).state }
    }
}

/// The state that the elements of a class of HTML elements keep in Rust, after the prefix of HTML::HTMLElement, which the
/// class lists as its payload in its steps, see element_steps.rs. Rust makes, traces and destroys it with the element.
pub(crate) trait RustPayload: Trace + Sized + 'static {
    /// The name of the class, which LibGC reports its cells with.
    const NAME: &'static str;

    /// The payload of a new element of the class, before its creation steps run.
    fn new() -> Self;

    /// Releases what the payload holds outside the heap, as LibGC destroys the element, after its finalizer and those
    /// of every other dead cell ran.
    fn release(&self) {}
}

/// The offset of the payload of an element of a class with a RustPayload, which C++ reads it at, see
/// HTMLElementObjectWithPayload.
pub const HTML_ELEMENT_PAYLOAD_OFFSET: usize = size_of::<HTMLElementPrefix>();

/// A whole element of a class of HTML elements whose payload is `P`, which Rust defines.
#[repr(C)]
pub(crate) struct HTMLElementObjectWithPayload<P: RustPayload> {
    html_element: HTMLElementPrefix,
    payload: P,
}

// SAFETY: Traces every field, and has C++ visit the members of the opaque slots where they hold cells.
unsafe impl<P: RustPayload> Trace for HTMLElementObjectWithPayload<P> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.html_element.trace(visitor);
        self.payload.trace(visitor);
        trace_cxx_members(self, visitor);
    }

    fn edge_stores() -> EdgeStores {
        EdgeStores::of_parts([HTMLElementPrefix::edge_stores(), P::edge_stores()])
    }
}

// SAFETY: The object is #[repr(C)], starts with the header of its cell, which its WrappablePrefix lays out, and its
//         payload, whose alignment payload_class() checks, starts at HTML_ELEMENT_PAYLOAD_OFFSET.
unsafe impl<P: RustPayload> RustCell for HTMLElementObjectWithPayload<P> {
    const NAME: &'static str = P::NAME;
}

impl<P: RustPayload> Drop for HTMLElementObjectWithPayload<P> {
    fn drop(&mut self) {
        self.payload.release();
        // SAFETY: LibGC destroys the object once, on the main thread, and nothing reads it after this.
        unsafe { destroy(self) }
    }
}

// SAFETY: The object starts with its ElementPrefix.
unsafe impl<P: RustPayload> ElementLayoutObject for HTMLElementObjectWithPayload<P> {}

impl<P: RustPayload> HTMLElementObjectWithPayload<P> {
    /// The payload of the element at `cell`.
    ///
    /// # Safety
    ///
    /// `cell` must be the start of a live element of a class whose payload is `P`, which lives for `'a`.
    #[inline(always)]
    pub(super) unsafe fn payload_at<'a>(cell: *const c_void) -> &'a P {
        // SAFETY: Guaranteed by the caller.
        unsafe { &(*cell.cast::<Self>()).payload }
    }
}

/// A class of HTML elements whose payload Rust defines: the type info of its elements, and how to allocate one.
pub(crate) struct PayloadClass {
    type_info: CellTypeInfo,
    edge_stores: fn() -> EdgeStores,
    allocate:
        fn(&mut MainThread<'_>, NodeRef, &ElementConstructor<'_>, &dyn Fn(NodePointer) -> HTMLElementPrefix) -> NodeRef,
}

/// The class of the HTML elements whose payload is `P`.
pub(crate) const fn payload_class<P: RustPayload>() -> PayloadClass {
    assert!(
        align_of::<P>() <= align_of::<HTMLElementPrefix>(),
        "the payload starts right after the prefix"
    );
    PayloadClass {
        type_info: type_info_of::<HTMLElementObjectWithPayload<P>>(),
        edge_stores: <HTMLElementObjectWithPayload<P> as Trace>::edge_stores,
        allocate: allocate_with_payload::<P>,
    }
}

/// Allocates an element whose payload is `P`, with the prefix that `html_element` makes from its node pointer, and a new
/// payload.
fn allocate_with_payload<P: RustPayload>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    constructor: &ElementConstructor<'_>,
    html_element: &dyn Fn(NodePointer) -> HTMLElementPrefix,
) -> NodeRef {
    constructor.allocate_html_element(main_thread, document, |node| HTMLElementObjectWithPayload {
        html_element: html_element(node),
        payload: P::new(),
    })
}

/// Has C++ visit the cells the members in the opaque slots of `object` hold, if they hold any.
#[inline(always)]
fn trace_cxx_members<'c, T: ElementLayoutObject>(object: &'c T, visitor: &mut Visitor<'c>) {
    // SAFETY: LibGC traces live elements, which C++ does not change meanwhile.
    if !unsafe { object.element().has_cxx_edges() } {
        return;
    }
    let Some(raw) = visitor.as_raw() else {
        return;
    };
    // SAFETY: LibGC traces an element whose slots hold cells on the main thread only, see traced_on_owner_thread(),
    //         with a visitor that outlives the call.
    unsafe { (node_objects().hooks.visit_slot_edges)(object.node(), raw.as_ptr()) }
}

/// Destroys `object`: releases what its core holds, and has C++ run its destructor where a member in its opaque slots
/// holds anything to release.
///
/// # Safety
///
/// LibGC must be destroying the object, on the main thread, and nothing may read it after this.
#[inline(always)]
unsafe fn destroy<T: ElementLayoutObject>(object: &T) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    let element = object.element();
    // SAFETY: Guaranteed by the caller. The destructor of DOM::Element takes the core as release() leaves it.
    unsafe {
        element.core.release(&mut main_thread);
        drop(element.animations.take());
        let objects = node_objects();
        // OPTIMIZATION: The collector clears the weak reference to a dead wrapper, but the element still holds a
        //               reference to the cleared GC::WeakImpl. Releasing it here, as the destructor of the GC::Weak
        //               would, leaves the member holding the null impl, so an element that only ever had a wrapper
        //               needs no C++ destructor. Where the destructor still runs, the null impl makes the release in it
        //               do nothing.
        element
            .parent_node
            .node
            .event_target
            .wrappable
            .release_main_world_wrapper(objects.null_weak_impl);
        if element.needs_cxx_destroy() {
            (objects.hooks.destroy)(object.node());
        }
    }
}

/// The prefix of the element whose cell starts at `cell`.
///
/// # Safety
///
/// `cell` must be the start of a live element of a class whose objects Rust defines, which lives for `'a`.
#[inline(always)]
unsafe fn element_at<'a>(cell: *const c_void) -> &'a ElementPrefix {
    // SAFETY: Guaranteed by the caller. Every element starts with an ElementPrefix.
    unsafe { &*cell.cast::<ElementPrefix>() }
}

/// Whether LibGC must trace the element at `cell` on the thread that owns its heap: where C++ has cells to visit or
/// memory to measure in its opaque slots, or the declarations of its style attribute to measure, which only that thread
/// may do, or animations, whose lists that thread changes. Any thread may trace the rest, as tracing them only reads
/// Rust's fields.
///
/// # Safety
///
/// Only LibGC calls it, with a live element of a class whose objects Rust defines, while no thread changes it.
unsafe extern "C" fn traced_on_owner_thread(cell: *const c_void) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let element = element_at(cell);
        element.has_cxx_edges() || element.has_animations() || element.has_cxx_external_memory()
    }
}

/// # Safety
///
/// Only LibGC calls it, with a dead element of a class whose objects Rust defines, on the main thread.
unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let element = element_at(cell);
        if element.needs_cxx_finalize() {
            (node_objects().hooks.finalize)(&*cell.cast::<NodeCell>());
        }
        // NB: Lets go of the animations as the GC finalizes the element, so that an animation that only the lists held
        //     is no longer alive to the host before anything else runs.
        if let Some(mut animations) = element.animations.take() {
            animations.forget_element_as_target_of_disassociated(NonNull::new_unchecked(cell));
        }
    }
}

/// Finalizes an element of a class with a finalizer in Rust, which runs after finalize().
///
/// # Safety
///
/// Only LibGC calls it, with a dead element of a class whose objects Rust defines, on the main thread.
unsafe extern "C" fn finalize_with_finalizer(cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller. The element stays intact until the collector destroys it.
    let element = unsafe {
        finalize(cell);
        NodeRef::from_cell_unchecked(NonNull::new_unchecked(cell.cast()))
    };
    if let Some(finalizer) = element_steps::finalizer(element.class_id()) {
        finalizer(element);
    }
}

/// The size of the memory outside the heap that the element at `cell` holds: that of its attributes, which Rust
/// measures, unless C++ holds memory in its opaque slots, or the element has declarations in its style attribute,
/// which C++ measures with the rest.
///
/// # Safety
///
/// Only LibGC calls it, with a live element of a class whose objects Rust defines, on the main thread for an element
/// for which traced_on_owner_thread() holds, and while no thread changes it.
unsafe extern "C" fn external_memory_size(cell: *const c_void) -> usize {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let element = element_at(cell);
        if element.has_cxx_external_memory() {
            return (node_objects().hooks.external_memory_size)(&*cell.cast::<NodeCell>());
        }
        element.core.data().external_memory_size()
    }
}

/// The name of the class of the element at `cell`.
///
/// # Safety
///
/// Only LibGC calls it, with a live element of a class whose objects Rust defines, and somewhere to store the length.
unsafe extern "C" fn class_name(cell: *const c_void, length: *mut usize) -> *const c_char {
    // SAFETY: Guaranteed by the caller.
    let class_id = unsafe { NodeClassId::of_cell(cell) };
    let (_, _, name) = RUST_OWNED_ELEMENT_CLASSES[usize::from(RUST_OWNED_ELEMENT_CLASS_INDICES[class_id.index()])];
    // SAFETY: Guaranteed by the caller.
    unsafe { length.write(name.len()) };
    name.as_ptr().cast()
}

/// The type info of the objects of `T`: LibGC traces them with T's Trace, which has C++ visit the opaque slots
/// where they hold cells, finalizes and measures them, and destroys them by dropping them in place.
const fn type_info_of<T: ElementLayoutObject>() -> CellTypeInfo {
    CellTypeInfo {
        finalize: Some(finalize),
        external_memory_size: Some(external_memory_size),
        class_name: Some(class_name),
        traced_on_owner_thread: Some(traced_on_owner_thread),
        ..cell::type_info_of::<T>(None)
    }
}

/// The type info of the elements of the class `class_id`, whose layout class is `layout`, and how the stores into them
/// are recorded: those of the objects of its layout class, or of the objects with its state, for a class that has one.
fn type_info_of_class(class_id: NodeClassId, layout: NodeClassId) -> (CellTypeInfo, EdgeStores) {
    fn of<T: ElementLayoutObject>() -> (CellTypeInfo, EdgeStores) {
        (type_info_of::<T>(), T::edge_stores())
    }
    let (type_info, edge_stores) = match (element_steps::payload_class(class_id), layout) {
        (Some(payload), NodeClassId::HTMLElement) => (payload.type_info, (payload.edge_stores)()),
        (Some(_), _) => panic!("only a class of HTML elements has a payload"),
        (None, NodeClassId::HTMLElement) => of::<HTMLElementObject>(),
        (None, NodeClassId::MathMLElement) => of::<MathMLElementObject>(),
        (None, NodeClassId::SVGElement) => of::<SVGElementObject>(),
        (None, _) => of::<ElementObject>(),
    };
    let finalize = match element_steps::finalizer(class_id) {
        Some(_) => Some(finalize_with_finalizer as unsafe extern "C" fn(*mut c_void)),
        None => type_info.finalize,
    };
    (CellTypeInfo { finalize, ..type_info }, edge_stores)
}

/// Makes the allocators of the classes of elements, into each of which C++ would write `words`. Any thread may trace
/// the elements, see traced_on_owner_thread(). As for every node, the allocators are not movable, see allocator_of() in
/// node_objects.rs.
///
/// # Safety
///
/// Only rust_dom_register_node_objects() may call it, once.
pub(super) unsafe fn make_classes(words: CxxWords) -> ElementClasses {
    RUST_OWNED_ELEMENT_CLASSES.map(|(class_id, layout, name)| {
        let (type_info, edge_stores) = type_info_of_class(class_id, layout);
        // NB: Each class has a type info of its own, whose address keeps its blocks apart from those of the others.
        let type_info: &'static CellTypeInfo = Box::leak(Box::new(type_info));
        // SAFETY: The type info lives for the rest of the process, as the heaps the allocator allocates from may, and
        //         its address is unique to the class. No node exists yet. The fields of an element dirty it as the
        //         memory they hold outside the heap changes.
        let allocator = unsafe {
            let allocator = Allocator::new(type_info, name, core::ptr::from_ref(type_info).cast());
            configure_write_barriers(&allocator, edge_stores);
            allocator
        };
        ElementClass {
            class_id,
            layout,
            cell_size: type_info.cell_size,
            words,
            allocator,
            payload: element_steps::payload_class(class_id),
            creation_steps: element_steps::creation_steps(class_id),
        }
    })
}

/// Resolve the class once per tag when the parser prepares its constructors.
/// The class and its allocator live for the process, the local list for the parse.
#[derive(Clone, Copy)]
pub(crate) struct ElementConstructor<'a> {
    class: &'static ElementClass,
    local: Option<(&'a ParserAllocations<'a>, NonNull<c_void>)>,
}

impl From<NodeClassId> for ElementConstructor<'_> {
    fn from(class_id: NodeClassId) -> Self {
        let index = RUST_OWNED_ELEMENT_CLASS_INDICES[class_id.index()];
        assert!(index != u8::MAX, "Rust defines the objects of every class of elements");
        Self {
            class: &node_objects().element_classes[usize::from(index)],
            local: None,
        }
    }
}

impl<'a> ElementConstructor<'a> {
    pub(crate) fn for_parser(class_id: NodeClassId, allocations: &'a ParserAllocations<'a>) -> Self {
        let mut constructor = Self::from(class_id);
        constructor.local = allocations
            .local_free_list(&constructor.class.allocator)
            .map(|local| (allocations, local));
        constructor
    }

    fn allocate_html_element<T: ElementLayoutObject>(
        &self,
        main_thread: &mut MainThread<'_>,
        document: NodeRef,
        make: impl FnOnce(NodePointer) -> T,
    ) -> NodeRef {
        let allocator = &self.class.allocator;
        let Some((allocations, local)) = self.local else {
            return allocate(main_thread, document, allocator, make);
        };
        debug_assert!(self.class.cell_size as usize >= size_of::<T>());
        // SAFETY: The list and cell size come from the same registered class. The cell fits the
        //         object of the class.
        unsafe { allocations.allocate(main_thread, allocator, local, self.class.cell_size as usize, make) }
    }
}

/// A new element of the class of `constructor`, with the node document `document`, named
/// `name`, whose reference passes to it, with the ELEMENT_* flags `flags` and the custom element state
/// `custom_element_state`, and otherwise as the constructors of the class make it, once the creation steps of the class
/// ran, if it has any.
pub(super) fn create_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    constructor: ElementConstructor<'_>,
    name: NonNull<QualifiedNameImpl>,
    flags: u8,
    custom_element_state: u8,
) -> NodeRef {
    let class = constructor.class;
    let class_id = class.class_id;
    let document_pointer = document.core().document();
    let element = move |node| {
        let element = ElementPrefix::new(
            ParentNodePrefix::new(NodePrefix::new(
                class.words,
                class_id,
                NodeType::ELEMENT_NODE,
                node,
                document_pointer,
            )),
            ElementCore::new(name, flags),
        );
        element.core.set_custom_element_state(custom_element_state);
        element
    };
    let html_element = |node| HTMLElementPrefix::new(element(node));
    let new_element = match (class.layout, class.payload) {
        (_, Some(payload)) => (payload.allocate)(main_thread, document, &constructor, &html_element),
        (NodeClassId::HTMLElement, None) => {
            constructor.allocate_html_element(main_thread, document, |node| HTMLElementObject {
                html_element: html_element(node),
            })
        }
        (NodeClassId::MathMLElement, None) => {
            allocate(main_thread, document, &class.allocator, |node| MathMLElementObject {
                mathml_element: MathMLElementPrefix::new(element(node)),
            })
        }
        (NodeClassId::SVGElement, None) => allocate(main_thread, document, &class.allocator, |node| SVGElementObject {
            element: element(node),
            state: SvgElementState::default(),
        }),
        _ => allocate(main_thread, document, &class.allocator, |node| ElementObject {
            element: element(node),
        }),
    };
    if let Some(creation_steps) = class.creation_steps {
        creation_steps(main_thread, new_element);
    }
    new_element
}

/// A new element of the class of `constructor` with the node document `document`, named `name`, with the ELEMENT_* flags
/// `flags` and the custom element state `custom_element_state`, and otherwise as the constructors of the class make it.
pub(super) fn create_element_of_class(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    constructor: ElementConstructor<'_>,
    name: &QualifiedNameImpl,
    flags: u8,
    custom_element_state: u8,
) -> NodeRef {
    let name = attributes::hold_qualified_name(name);
    create_element(main_thread, document, constructor, name, flags, custom_element_state)
}

// NB: DOM/Element.cpp asserts that DOM::Element, to which its shells add no member, has this size.
const _: () = assert!(size_of::<ElementObject>() == 184 && align_of::<ElementObject>() == 8);
const _: () = assert!(size_of::<HTMLElementObject>() == 184 && align_of::<HTMLElementObject>() == 8);
const _: () = assert!(size_of::<MathMLElementObject>() == 184 && align_of::<MathMLElementObject>() == 8);
