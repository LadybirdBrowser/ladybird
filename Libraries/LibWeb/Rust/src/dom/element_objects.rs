/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classes of elements, whose objects Rust defines. Rust allocates every element from LibGC's heap with an
//! allocator of its class's own, and lays it out as the object of its layout class, the nearest of DOM::Element,
//! HTML::HTMLElement and MathML::MathMLElement it is: an ElementObject, HTMLElementObject or MathMLElementObject, which
//! Rust makes, traces, finalizes and destroys.
//!
//! A class that adds no member to its layout class, which DOM/ElementObjects.cpp checks, has no more than that object,
//! and C++ keeps the class as a shell over it, as for the nodes of node_objects.rs. Any other class has a payload after
//! it: the members of the classes from the layout class down, which C++ constructs in place over the prefix Rust made
//! (see DOM::RustMadePrefix), and the vtable pointers C++ writes as it does. C++ works out the facts of each class as it
//! compiles, see NodeClassFacts: the size of its cells, and whether its payload has cells to visit, memory to measure
//! or anything to finalize. Rust traces, finalizes, measures and destroys every element, and calls into C++ for the
//! payload of an element only where its class says that C++ has something to do.
//!
//! A class of HTML elements can instead keep its state in a payload that Rust defines, see RustPayload, for which its
//! C++ class is a shell all the same. Rust lays such an element out as an HTMLElementObjectWithPayload, whose type info
//! traces, finalizes and destroys the payload with the rest, so C++ has no member, no visit_edges() and no constructor
//! for the class.
//!
//! The members C++ keeps in the opaque slots of an element's prefixes, its rare data among them, start out empty, and
//! C++ only reaches into them for an element that has needed them. Rust compares the slots with what they start out as,
//! and only then calls into C++: to visit the cells they hold, to measure the memory they hold, to finalize them, and to
//! destroy them. Rust destroys what the element's core holds itself. An element that C++ has nothing to visit for may
//! be traced on any thread, see traced_on_owner_thread(). The cells of a class whose payload C++ visits or measures are
//! traced on the thread that owns their heap, as LibGC traces every C++ cell.

use core::cell::UnsafeCell;
use core::ffi::{c_char, c_void};
use core::mem::MaybeUninit;
use core::ptr::NonNull;

use libgc_api::capi::{self, CellTypeInfo, GCVisitor};
use libgc_api::cell::{self, Allocator, RustCell};
use libgc_api::{Trace, Visitor};

use super::attributes;
use super::attributes::HTML_NAMESPACE;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_core::ElementCore;
use super::element_factory::ElementRegistry;
use super::element_steps;
use super::element_steps::CreationStep;
use super::node::NodeCell;
use super::node_class::NODE_OBJECT_HAS_PAYLOAD;
use super::node_class::NODE_OBJECT_PAYLOAD_HAS_EDGES;
use super::node_class::NODE_OBJECT_PAYLOAD_HAS_EXTERNAL_MEMORY;
use super::node_class::NODE_OBJECT_PAYLOAD_NEEDS_FINALIZE;
use super::node_class::NodeClassId;
use super::node_class::RUST_OWNED_ELEMENT_CLASS_INDICES;
use super::node_class::RUST_OWNED_ELEMENT_CLASSES;
use super::node_core::NodePointer;
use super::node_core::NodeType;
use super::node_objects::allocate;
use super::node_ref::NodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_UNCUSTOMIZED;
use super::prefix::CxxWords;
use super::prefix::ElementPrefix;
use super::prefix::HTMLElementPrefix;
use super::prefix::MathMLElementPrefix;
use super::prefix::NodePrefix;
use super::prefix::ParentNodePrefix;
use super::qualified_name::QualifiedNameImpl;
use super::strings::units_contain_ascii;
use super::strings::units_equal_ascii;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The number of classes of elements whose objects Rust defines.
const CLASS_COUNT: usize = RUST_OWNED_ELEMENT_CLASSES.len();

/// The NODE_OBJECT_* bits of the class of the element at `cell`.
///
/// # Safety
///
/// `cell` must be the start of a live element of a class whose objects Rust defines.
#[inline(always)]
unsafe fn class_flags(cell: *const c_void) -> u32 {
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeClassId::of_cell(cell) }.facts().flags
}

/// The vtable pointer C++ writes into an element of a class whose objects Rust defines, as it would construct one, which
/// is null for a class with a payload, whose constructor writes it.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct ElementClassVtables {
    pub vtable: *const c_void,
    /// An element of the class that C++ constructs, but never as a node, against which Rust checks that it makes an
    /// element of the class as C++ would.
    pub probe: *const c_void,
}

/// What C++ registers for the elements whose objects Rust defines.
#[repr(C)]
pub struct ElementObjectHooks {
    /// The vtable pointers of each class, in the order of RUST_OWNED_ELEMENT_CLASSES.
    pub classes: *const ElementClassVtables,
    pub class_count: usize,
    /// Visits the cells that `element`, whose class has a payload with cells, holds through the visit_edges() of its
    /// class, which visits those of the opaque slots as well. Runs on the main thread, while the collector marks or
    /// gathers a graph of the heap.
    pub visit_edges: unsafe extern "C" fn(element: &NodeCell, visitor: *mut GCVisitor),
    /// Visits the cells the members in the opaque slots of `element` hold: what DOM::Element::visit_edges() visits
    /// beyond what Rust traces. Runs on the main thread, while the collector marks or gathers a graph of the heap.
    pub visit_slot_edges: unsafe extern "C" fn(element: &NodeCell, visitor: *mut GCVisitor),
    /// Runs the finalize() of `element`'s class on it, which the collector found dead.
    pub finalize: unsafe extern "C" fn(element: &NodeCell),
    /// The external_memory_size() of `element`'s class, which includes what Rust measures.
    pub external_memory_size: unsafe extern "C" fn(element: &NodeCell) -> usize,
    /// Runs the destructor of `element`'s class on it, once Rust has released what the element's core holds.
    pub destroy: unsafe extern "C" fn(element: &NodeCell),
}

/// A class of elements whose objects Rust defines: its vtable pointers, its allocator, the payload Rust defines for it,
/// if any, and its creation steps, if any.
struct ElementClass {
    vtables: ElementClassVtables,
    allocator: Allocator,
    payload: Option<&'static PayloadClass>,
    creation_steps: Option<CreationStep>,
}

/// The hooks C++ registers, and the classes, which live for the rest of the process.
struct ElementObjects {
    hooks: &'static ElementObjectHooks,
    null_weak_impl: u64,
    classes: [ElementClass; CLASS_COUNT],
}

/// The registered state, which C++ sets once, before any node exists, and never changes after that.
#[repr(transparent)]
struct RegisteredElementObjects(core::cell::UnsafeCell<Option<ElementObjects>>);

// SAFETY: The state is set once, before any node exists, and only the main thread, which makes, finalizes and destroys
//         every element, and traces those whose slots C++ has edges in, reads it.
unsafe impl Sync for RegisteredElementObjects {}

static ELEMENT_OBJECTS: RegisteredElementObjects = RegisteredElementObjects(core::cell::UnsafeCell::new(None));

#[inline(always)]
fn element_objects() -> &'static ElementObjects {
    // SAFETY: Nothing writes the state after the first node exists, see RegisteredElementObjects.
    unsafe { (*ELEMENT_OBJECTS.0.get()).as_ref() }
        .expect("the element object hooks are registered before any node exists")
}

/// The type of the object of a layout class, which starts with the class's prefix.
///
/// # Safety
///
/// The type must be #[repr(C)], start with an ElementPrefix, and have the size and alignment of the C++ layout class,
/// which asserts them.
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
        // SAFETY: Traces every field, and has C++ visit the members of the opaque slots and of the payload where they
        //         hold cells.
        unsafe impl Trace for $object {
            #[inline(always)]
            fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
                self.$field.trace(visitor);
                trace_cxx_members(self, visitor);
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

// SAFETY: The object starts with its ElementPrefix, and ElementObjects.cpp asserts its size and alignment.
unsafe impl ElementLayoutObject for ElementObject {}

/// A whole element of a class whose layout class is HTML::HTMLElement.
/// https://html.spec.whatwg.org/multipage/dom.html#htmlelement
#[repr(C)]
pub struct HTMLElementObject {
    html_element: HTMLElementPrefix,
}

element_object!(HTMLElementObject, "HTMLElement", html_element);

// SAFETY: The object starts with its ElementPrefix, and ElementObjects.cpp asserts its size and alignment.
unsafe impl ElementLayoutObject for HTMLElementObject {}

/// A whole element of a class whose layout class is MathML::MathMLElement.
/// https://w3c.github.io/mathml-core/#dom-mathmlelement
#[repr(C)]
pub struct MathMLElementObject {
    mathml_element: MathMLElementPrefix,
}

element_object!(MathMLElementObject, "MathMLElement", mathml_element);

// SAFETY: The object starts with its ElementPrefix, and ElementObjects.cpp asserts its size and alignment.
unsafe impl ElementLayoutObject for MathMLElementObject {}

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

// SAFETY: Traces every field, and has C++ visit the members of the opaque slots where they hold cells. The C++ class of
//         the element is a shell, which has no payload.
unsafe impl<P: RustPayload> Trace for HTMLElementObjectWithPayload<P> {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.html_element.trace(visitor);
        self.payload.trace(visitor);
        trace_cxx_members(self, visitor);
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

// SAFETY: The object starts with its ElementPrefix, and has the alignment of HTML::HTMLElement.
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
    allocate: fn(&mut MainThread<'_>, NodeRef, &Allocator, &dyn Fn(NodePointer) -> HTMLElementPrefix) -> NodeRef,
}

/// The class of the HTML elements whose payload is `P`.
pub(crate) const fn payload_class<P: RustPayload>() -> PayloadClass {
    assert!(
        align_of::<P>() <= align_of::<HTMLElementPrefix>(),
        "the payload starts right after the prefix"
    );
    PayloadClass {
        type_info: type_info_of::<HTMLElementObjectWithPayload<P>>(),
        allocate: allocate_with_payload::<P>,
    }
}

/// Allocates an element whose payload is `P`, with the prefix that `html_element` makes from its node pointer, and a new
/// payload.
fn allocate_with_payload<P: RustPayload>(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    allocator: &Allocator,
    html_element: &dyn Fn(NodePointer) -> HTMLElementPrefix,
) -> NodeRef {
    allocate(main_thread, document, allocator, |node| HTMLElementObjectWithPayload {
        html_element: html_element(node),
        payload: P::new(),
    })
}

/// Has C++ visit the cells the members of the payload of `object` hold, if its class has a C++ payload with cells, and
/// those the members in its opaque slots hold, if they hold any.
#[inline(always)]
fn trace_cxx_members<'c, T: ElementLayoutObject>(object: &'c T, visitor: &mut Visitor<'c>) {
    let cell = core::ptr::from_ref(object).cast::<c_void>();
    // SAFETY: LibGC traces live elements, which C++ does not change meanwhile.
    let class_id = unsafe { NodeClassId::of_cell(cell) };
    let hook = if class_id.facts().flags & NODE_OBJECT_PAYLOAD_HAS_EDGES != 0 {
        element_objects().hooks.visit_edges
    } else {
        // SAFETY: LibGC traces live elements, which C++ does not change meanwhile.
        if !unsafe { object.element().has_cxx_edges() } {
            return;
        }
        element_objects().hooks.visit_slot_edges
    };
    let Some(raw) = visitor.as_raw() else {
        return;
    };
    // SAFETY: LibGC traces an element whose payload or slots hold cells on the main thread only, see
    //         allocator_of_class() and traced_on_owner_thread(), with a visitor that outlives the call.
    unsafe { hook(object.node(), raw.as_ptr()) }
}

/// Destroys `object`: releases what its core holds, and has C++ run its destructor where it has a payload, or where a
/// member in its opaque slots holds anything to release.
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
        let has_payload = class_flags(core::ptr::from_ref(object).cast()) & NODE_OBJECT_HAS_PAYLOAD != 0;
        element.core.release(&mut main_thread);
        let objects = element_objects();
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
        if has_payload
            && NodeClassId::of_cell(core::ptr::from_ref(object).cast::<c_void>()) == NodeClassId::HTMLLinkElement
        {
            crate::html::link::release(&main_thread, object.node());
        }
        if has_payload || element.needs_cxx_destroy() {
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
/// may do. Any thread may trace the rest, as tracing them
/// only reads Rust's fields. LibGC traces every element of a class whose payload C++ visits or measures on that thread
/// without asking, see allocator_of_class().
///
/// # Safety
///
/// Only LibGC calls it, with a live element of a class whose objects Rust defines, while no thread changes it.
unsafe extern "C" fn traced_on_owner_thread(cell: *const c_void) -> bool {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let element = element_at(cell);
        element.has_cxx_edges() || element.has_cxx_external_memory()
    }
}

/// # Safety
///
/// Only LibGC calls it, with a dead element of a class whose objects Rust defines, on the main thread.
unsafe extern "C" fn finalize(cell: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        if class_flags(cell) & NODE_OBJECT_PAYLOAD_NEEDS_FINALIZE != 0 || element_at(cell).needs_cxx_finalize() {
            (element_objects().hooks.finalize)(&*cell.cast::<NodeCell>());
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
/// measures, unless C++ holds memory in its opaque slots or in its payload, or the element has declarations in its
/// style attribute, which C++ measures with the rest.
///
/// # Safety
///
/// Only LibGC calls it, with a live element of a class whose objects Rust defines, on the main thread for an element
/// for which traced_on_owner_thread() holds, and while no thread changes it.
unsafe extern "C" fn external_memory_size(cell: *const c_void) -> usize {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        let element = element_at(cell);
        if class_flags(cell) & NODE_OBJECT_PAYLOAD_HAS_EXTERNAL_MEMORY != 0 || element.has_cxx_external_memory() {
            return (element_objects().hooks.external_memory_size)(&*cell.cast::<NodeCell>());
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

/// The type info of the objects of `T`: LibGC traces them with T's Trace, which has C++ visit the opaque slots and the
/// payload where they hold cells, finalizes and measures them, and destroys them by dropping them in place.
const fn type_info_of<T: ElementLayoutObject>() -> CellTypeInfo {
    CellTypeInfo {
        finalize: Some(finalize),
        external_memory_size: Some(external_memory_size),
        class_name: Some(class_name),
        traced_on_owner_thread: Some(traced_on_owner_thread),
        ..cell::type_info_of::<T>(None)
    }
}

/// The type info of the elements of the class `class_id`, whose layout class is `layout`: that of the objects of its
/// layout class, with cells of the size C++ gives the class, or that of the objects with its payload, for a class whose
/// payload Rust defines.
fn type_info_of_class(class_id: NodeClassId, layout: NodeClassId) -> CellTypeInfo {
    if let Some(payload) = element_steps::payload_class(class_id) {
        let facts = class_id.facts();
        assert!(
            layout == NodeClassId::HTMLElement
                && facts.flags & NODE_OBJECT_HAS_PAYLOAD == 0
                && facts.cell_size as usize == size_of::<HTMLElementObject>(),
            "the C++ class of a class whose payload Rust defines is a shell over HTML::HTMLElement"
        );
        return payload.type_info;
    }
    let type_info = match layout {
        NodeClassId::HTMLElement => type_info_of::<HTMLElementObject>(),
        NodeClassId::MathMLElement => type_info_of::<MathMLElementObject>(),
        _ => {
            assert!(layout == NodeClassId::Element);
            type_info_of::<ElementObject>()
        }
    };
    let cell_size = class_id.facts().cell_size;
    assert!(
        cell_size >= type_info.cell_size && cell_size.is_multiple_of(type_info.alignment),
        "an element of a class is at least an object of its layout class"
    );
    let finalize = match element_steps::finalizer(class_id) {
        Some(_) => Some(finalize_with_finalizer as unsafe extern "C" fn(*mut c_void)),
        None => type_info.finalize,
    };
    CellTypeInfo {
        cell_size,
        finalize,
        ..type_info
    }
}

/// The type info of each class, by its index in RUST_OWNED_ELEMENT_CLASSES, which rust_dom_register_element_objects()
/// writes before any node exists, and which never changes after that. Each class has a type info of its own, whose
/// address keeps the blocks of the class apart from those of the others.
#[repr(transparent)]
struct ElementTypeInfos(UnsafeCell<MaybeUninit<[CellTypeInfo; CLASS_COUNT]>>);

// SAFETY: The type infos are written once, before any node exists, and only read after that.
unsafe impl Sync for ElementTypeInfos {}

static ELEMENT_TYPE_INFOS: ElementTypeInfos = ElementTypeInfos(UnsafeCell::new(MaybeUninit::uninit()));

/// Registers the hooks of the elements whose objects Rust defines, checks the probe of each class against what Rust
/// makes, and makes the allocators of the classes.
///
/// # Safety
///
/// No node may exist yet, and the call must be made on the main thread, before any other thread starts. The probes
/// must be live elements of their classes, which C++ constructed and never changes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_register_element_objects(hooks: &'static ElementObjectHooks) {
    assert_eq!(
        hooks.class_count, CLASS_COUNT,
        "C++ registers every class of RUST_OWNED_ELEMENT_CLASSES"
    );
    // NB: The null impl counts no references, so every null GC::Weak can hold it without taking one.
    let null_weak_impl = capi::gc_weak_impl_null().addr() as u64;
    // SAFETY: Guaranteed by the caller.
    let vtables = unsafe { ak::slice_from_raw_parts(hooks.classes, CLASS_COUNT) };
    // SAFETY: Guaranteed by the caller; nothing reads the type infos before this writes them.
    let type_infos: &'static [CellTypeInfo; CLASS_COUNT] = unsafe {
        (*ELEMENT_TYPE_INFOS.0.get()).write(core::array::from_fn(|index| {
            let (class_id, layout, _) = RUST_OWNED_ELEMENT_CLASSES[index];
            type_info_of_class(class_id, layout)
        }))
    };
    let classes = core::array::from_fn(|index| {
        let vtables = vtables[index];
        let (class_id, layout, name) = RUST_OWNED_ELEMENT_CLASSES[index];
        let flags = class_id.facts().flags;
        if flags & NODE_OBJECT_HAS_PAYLOAD == 0 {
            // SAFETY: Guaranteed by the caller.
            assert!(
                unsafe { probe_holds_new_slots(&vtables, layout) },
                "Rust makes an element of class {name} as C++ constructs one"
            );
            // SAFETY: The probe is a live element of the class.
            assert!(unsafe { NodeClassId::of_cell(vtables.probe) } == class_id);
        } else {
            assert!(
                vtables.probe.is_null() && vtables.vtable.is_null(),
                "C++ writes the vtable pointers of {name}"
            );
        }
        // SAFETY: The type info lives for the rest of the process, at an address unique to the class.
        let allocator = unsafe { allocator_of_class(&type_infos[index], name, flags) };
        ElementClass {
            vtables,
            allocator,
            payload: element_steps::payload_class(class_id),
            creation_steps: element_steps::creation_steps(class_id),
        }
    });
    // SAFETY: Guaranteed by the caller.
    unsafe {
        *ELEMENT_OBJECTS.0.get() = Some(ElementObjects {
            hooks,
            null_weak_impl,
            classes,
        });
    }
}

/// The allocator of the class of elements whose type info is `type_info`, named `name`, with the NODE_OBJECT_* bits
/// `flags`. The cells of a class whose payload C++ visits or measures are traced on the thread that owns their heap, as
/// LibGC does for every C++ cell. Any thread may trace the cells of another class, see traced_on_owner_thread(). As for
/// every node, the allocator is not movable, see allocator_of() in node_objects.rs.
///
/// # Safety
///
/// `type_info` must live for the rest of the process, at an address unique to the class.
unsafe fn allocator_of_class(type_info: &'static CellTypeInfo, name: &'static str, flags: u32) -> Allocator {
    // SAFETY: The allocator lives for the rest of the process, as the heaps it allocates from may, and the address of the
    //         type info, which lives as long, is unique to the class. Guaranteed by the caller.
    let allocator = unsafe { Allocator::new(type_info, name, core::ptr::from_ref(type_info).cast()) };
    if flags & (NODE_OBJECT_PAYLOAD_HAS_EDGES | NODE_OBJECT_PAYLOAD_HAS_EXTERNAL_MEMORY) != 0 {
        // SAFETY: The allocator is live, and no heap allocated from it yet.
        unsafe { capi::gc_allocator_set_traced_on_owner_thread_only(allocator.as_raw()) };
    }
    allocator
}

/// Whether the probe of `vtables` holds in the slots of its classes, and in its core but for the name, what Rust writes
/// into a new element of the class, whose layout class is `layout`.
///
/// # Safety
///
/// The probe must be a live element of the class, which C++ constructed and does not change.
unsafe fn probe_holds_new_slots(vtables: &ElementClassVtables, layout: NodeClassId) -> bool {
    // SAFETY: Guaranteed by the caller. The probe starts with the prefix of its layout class.
    unsafe {
        let element = element_at(vtables.probe.cast());
        element.core.holds_new_fields_but_name()
            && element.holds_new_slots()
            && (layout != NodeClassId::HTMLElement || (*vtables.probe.cast::<HTMLElementPrefix>()).holds_new_slots())
    }
}

/// A new element of the class at `index` in RUST_OWNED_ELEMENT_CLASSES, with the node document `document`, named
/// `name`, whose reference passes to it, with the ELEMENT_* flags `flags` and the custom element state
/// `custom_element_state`, and otherwise as the constructors of the class make it, once the creation steps of the class
/// ran, if it has any. For a class with a C++ payload, that is only the prefix, over which C++ then constructs the
/// payload, as it does in DOM::allocate_element(), with the custom element state the prefix has.
pub(super) fn create_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    index: usize,
    name: NonNull<QualifiedNameImpl>,
    flags: u8,
    custom_element_state: u8,
) -> NodeRef {
    let objects = element_objects();
    let class = &objects.classes[index];
    let vtables = &class.vtables;
    let (class_id, layout, _) = RUST_OWNED_ELEMENT_CLASSES[index];
    let words = CxxWords {
        vtable: vtables.vtable.addr() as u64,
        null_weak_impl: objects.null_weak_impl,
    };
    let document_pointer = document.core().document();
    let element = move |node| {
        let element = ElementPrefix::new(
            ParentNodePrefix::new(NodePrefix::new(
                words,
                class_id,
                NodeType::ELEMENT_NODE,
                node,
                document_pointer,
            )),
            ElementCore::new(name, flags),
        );
        element.custom_element_state.set(custom_element_state);
        element
    };
    let html_element = |node| HTMLElementPrefix::new(element(node));
    let new_element = match (layout, class.payload) {
        (_, Some(payload)) => (payload.allocate)(main_thread, document, &class.allocator, &html_element),
        (NodeClassId::HTMLElement, None) => {
            allocate(main_thread, document, &class.allocator, |node| HTMLElementObject {
                html_element: html_element(node),
            })
        }
        (NodeClassId::MathMLElement, None) => {
            allocate(main_thread, document, &class.allocator, |node| MathMLElementObject {
                mathml_element: MathMLElementPrefix::new(element(node)),
            })
        }
        _ => allocate(main_thread, document, &class.allocator, |node| ElementObject {
            element: element(node),
        }),
    };
    if let Some(creation_steps) = class.creation_steps {
        creation_steps(main_thread, new_element);
    }
    new_element
}

/// The copy that "clone a single node" makes of the element `node` into `document`, but for its attributes, where Rust
/// can make it without C++: where the class of `node` is one whose objects Rust defines, and the element holds nothing
/// in the slots C++ keeps that cloning reads or that the cloning steps of other specifications copy. Otherwise none, and
/// C++ makes the copy.
/// https://dom.spec.whatwg.org/#clone-a-single-node
pub(super) fn clone_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    node: NodeRef,
    fallback_registry: Option<CustomElementRegistry>,
) -> Option<NodeRef> {
    let index = RUST_OWNED_ELEMENT_CLASS_INDICES[node.class_id().index()];
    // NB: C++ constructs the payload of an element, and copies it in the cloning steps of its class.
    if index == u8::MAX || node.class_id().facts().flags & NODE_OBJECT_HAS_PAYLOAD != 0 {
        return None;
    }
    // SAFETY: The node is a live element of a class whose objects Rust defines, which C++ does not change meanwhile.
    let element = unsafe { element_at(core::ptr::from_ref(node.cell()).cast()) };
    // NB: The is value of an element, its custom element registry where that is no global one, and its nonce, which
    //     the cloning steps of HTML copy, live in its rare data. Without declarations in the style attribute of the
    //     element, the copy takes none from it as it runs its cloning steps.
    // SAFETY: As above.
    if element.custom_element_state.get() != CUSTOM_ELEMENT_STATE_UNCUSTOMIZED
        || unsafe { element.has_rare_data() || element.has_inline_style() }
    {
        return None;
    }
    let name = element.core.qualified_name();
    // NB: Creating an element in the HTML namespace whose local name is a valid custom element name looks a definition
    //     up, and gives the element another state. Such a name contains a hyphen.
    let is_html = name
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE));
    if is_html && units_contain_ascii(name.local_name().units(), b'-') {
        return None;
    }

    // 1. Let registry be node's custom element registry.
    // 2. If registry is null and node's keep custom element registry null is false, then set registry to
    //    fallbackRegistry.
    // 3. If registry is a global custom element registry, then set registry to document's effective global custom
    //    element registry.
    // NB: The registry of an element without rare data is null, or its node document's registry, which is then global,
    //     and its keep custom element registry null is false. Its copy's registry is then the document's registry where
    //     that is global, and null otherwise, unless the fallback registry stands in for a null one.
    let uses_document_global_registry =
        element.core.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0;
    // When importing from a template the source registry is often null and the fallback is the destination's
    // global registry. Both cloning with that fallback and cloning with a global registry set the same flag.
    let uses_global_registry = if uses_document_global_registry {
        document.document_core().custom_element_registry_is_global()
    } else {
        match ElementRegistry::new(document, fallback_registry) {
            ElementRegistry::GlobalRegistryOfDocument => true,
            ElementRegistry::Other(None) => false,
            ElementRegistry::Other(Some(_)) => return None,
        }
    };
    let flags = if uses_global_registry {
        ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY
    } else {
        0
    };

    // 4. Set copy to the result of creating an element, given document, node's local name, node's namespace, node's
    //    namespace prefix, node's is value, false, and registry.
    // NB: Without a definition, which only a name with a hyphen or an is value looks up, creating the element gives it
    //     the interface that the class of node is, and the state "uncustomized".
    // 5. Set copy's keep custom element registry null to node's keep custom element registry null.
    // NB: It is false for both.
    let name = attributes::hold_qualified_name(name.parts());
    Some(create_element(
        main_thread,
        document,
        usize::from(index),
        name,
        flags,
        CUSTOM_ELEMENT_STATE_UNCUSTOMIZED,
    ))
}

unsafe extern "C" {
    /// Constructs the payload of `element`, a new element of the class `class_id` whose prefix Rust made with the custom
    /// element state `custom_element_state`, over that prefix, and initializes the element. Runs no script.
    fn web_dom_construct_element_payload(element: NonNull<NodeCell>, class_id: NodeClassId, custom_element_state: u8);
}

/// A new element of the class `class_id` with the node document `document`, named `name`, with the ELEMENT_* flags
/// `flags` and the custom element state `custom_element_state`, and otherwise as the constructors of the class make it.
pub(super) fn create_element_of_class(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    class_id: NodeClassId,
    name: &QualifiedNameImpl,
    flags: u8,
    custom_element_state: u8,
) -> NodeRef {
    let index = RUST_OWNED_ELEMENT_CLASS_INDICES[class_id.index()];
    assert!(index != u8::MAX, "Rust defines the objects of every class of elements");
    let name = attributes::hold_qualified_name(name);
    let element = create_element(
        main_thread,
        document,
        usize::from(index),
        name,
        flags,
        custom_element_state,
    );
    if class_id.facts().flags & NODE_OBJECT_HAS_PAYLOAD != 0 {
        // SAFETY: The element is new, and only its prefix is made.
        unsafe { web_dom_construct_element_payload(NonNull::from(element.cell()), class_id, custom_element_state) };
    }
    element
}

/// A new element of the class `class_id`, whose objects Rust defines, with the node document `document`, named `name`,
/// with the ELEMENT_* flags `flags` and the custom element state `custom_element_state`, and otherwise as the
/// constructors of the class make it, for DOM::allocate_element(), which constructs the payload of an element of a
/// class with one.
///
/// # Safety
///
/// `document` must be a live document, `name` live parts of a qualified name, `custom_element_state` a value of
/// DOM::CustomElementState, which C++ passes to the constructor of the payload of an element of a class with one, and the
/// call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_create_element(
    document: &NodeCell,
    class_id: NodeClassId,
    name: &QualifiedNameImpl,
    flags: u8,
    custom_element_state: u8,
) -> NonNull<NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let index = RUST_OWNED_ELEMENT_CLASS_INDICES[class_id.index()];
    debug_assert!(index != u8::MAX, "Rust defines the objects of the class");
    let name = attributes::hold_qualified_name(name);
    let element = create_element(
        &mut main_thread,
        document,
        usize::from(index),
        name,
        flags,
        custom_element_state,
    );
    NonNull::from(element.cell())
}

// NB: The C++ layout classes assert that they have the sizes and alignments of these.
const _: () = assert!(size_of::<ElementObject>() == 184 && align_of::<ElementObject>() == 8);
const _: () = assert!(size_of::<HTMLElementObject>() == 184 && align_of::<HTMLElementObject>() == 8);
const _: () = assert!(size_of::<MathMLElementObject>() == 184 && align_of::<MathMLElementObject>() == 8);
