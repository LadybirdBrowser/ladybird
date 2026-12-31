/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the generated bindings of an interface do with its wrappers, its interface object and its interface prototype
//! object, https://webidl.spec.whatwg.org/#es-interfaces
//!
//! An object of an interface implemented in Rust is a cell that holds the implementation, a `Ref<T>`, which is what
//! implementations hold and pass each other. A wrapper of such an object is a platform object of the interface's
//! wrapper class, which LibWeb's C++ bindings define. Its host data is the cell, and its wrappable slot stays empty,
//! so the C++ bindings treat it like a platform object without a wrappable.
//!
//! An object has one wrapper per wrapper world, as an implementation object of the C++ bindings has
//! (Documentation/WrapperArchitecture.md), and wrap() finds or creates it.

use core::ffi::c_void;
use core::ops::Deref;
use core::ptr::NonNull;

use ak::Utf16FlyString;
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Attribute, CellHeader, DeferGc, DirectGetter, DirectGetterClass, DirectGetterFunction, EmbedderCell, EmbedderClass,
    EmbedderValue, ErrorKind, ErrorType, ExternalMemorySize, FunctionObject, Gc, HostObject,
    JS_HOST_OBJECT_HOST_DATA_OFFSET, JS_HOST_OBJECT_WRAPPABLE_OFFSET, JSHostClass, JSHostObjectHooks,
    NativeAccessorFunctions, Object, PrimitiveString, PropertyAttributes, PropertyKey, RawNativeFunction,
    RawNativeFunctionPointer, Realm, RecordedCell, ThrowCompletionOr, Trace, Value, Vm, WrapperOffsets,
    get_function_realm, host_class_of, host_data_of, is_host_instance_of,
};
use libweb_rust::dom::bindings::InterfaceObjectRef;

use libweb_rust::dom::direct_getters::{self, Field, node_class_id_range};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::CallContext;
use crate::bindings::conversions::implements_cpp_interface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::global_object_is_window;
use crate::bindings::intrinsics::{
    add_interface_prototype_to_table, create_wrapper_with_kept_shape, define_unforgeable_members_of_new_wrapper,
    ensure_interface_object, ensure_interface_prototype_object, interface_prototype_in_table,
};
use crate::bindings::platform_object::preserve_identity_of_wrapper;
use crate::bindings::realm_data::wrapper_world_of;
use crate::bindings::services::{
    web_bindings_relevant_settings_object_of_node_document, web_bindings_settings_object_exposes_experimental_member,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world_realms::{realm_of_world_for_window, window_of_realm};
use crate::bindings::wrapper::wrap_wrappable_in_realm;
use crate::bindings::wrapper_world::WrapperWorld;
use crate::html::environments::{
    clean_up_after_running_a_callback, clean_up_after_running_script, prepare_to_run_a_callback, prepare_to_run_script,
    realm_execution_context_of_raw_settings_object, run_in_realm_of_world,
};
use crate::html::{cross_origin, exception_reporting};

/// What an implementation can tell the bindings about its objects.
pub(crate) trait Wrappable {
    const WRAPPER_HOOKS: Option<&'static JSHostObjectHooks> = None;
    const EXTRA_WRAPPER_FLAGS: u32 = 0;

    /// The realm of the relevant global object of the object, which the wrapper of the object in the main world is
    /// created in. Without one, the wrapper is created in the realm that first asks for it.
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        None
    }

    /// Whether the object owns memory outside the heap, which LibGC then asks external_memory_size() for while it
    /// sweeps and counts towards the bytes that make it collect, as Cell::external_memory_size() of a C++
    /// implementation object.
    const OWNS_EXTERNAL_MEMORY: bool = false;

    /// Whether every change to external_memory_size() dirties a card of the object, so that minor collections need not
    /// ask for it again. This is so if it only reads fields that never change, that are in a GcRefCell or a
    /// RecordedCell, or whose every change calls remember(), and not if it reads state that something else can change.
    const RECORDS_EXTERNAL_MEMORY_SIZE: bool = false;

    /// Whether the memory outside the heap that the object owns was made with it, so that allocating the object counts
    /// it towards the next collection. Not so for an object that reports memory another object holds as well, as a CSS
    /// rule does the rule its style sheet holds: counting it each time a new one is made would start collections that
    /// free none of it.
    const COUNTS_EXTERNAL_MEMORY_WHEN_ALLOCATED: bool = false;

    /// How much memory outside the heap the object owns, which LibGC asks for if OWNS_EXTERNAL_MEMORY is true.
    fn external_memory_size(&self) -> usize {
        0
    }

    /// How much of external_memory_size() was made with the object, which allocating it counts towards the next
    /// collection. By default, all of it if COUNTS_EXTERNAL_MEMORY_WHEN_ALLOCATED is true, and none otherwise.
    fn external_memory_size_when_allocated(&self) -> usize {
        if Self::COUNTS_EXTERNAL_MEMORY_WHEN_ALLOCATED {
            self.external_memory_size()
        } else {
            0
        }
    }

    /// Whether LibGC may only trace the object, and ask for its external_memory_size(), on the thread that owns its heap,
    /// as it does C++ objects. LibGC traces other objects on several threads at once while that thread is stopped, so
    /// this must be true for an object whose tracing reaches C++ objects, thread-local state, or state that it shares
    /// with other objects without synchronization.
    const TRACED_ON_OWNER_THREAD_ONLY: bool = false;

    /// Whether LibGC finalizes the object before it destroys it, which it does through finalize(), as it does a C++
    /// implementation object that overrides Cell::finalize().
    const FINALIZES: bool = false;

    /// What the object does when LibGC finalizes it, while every cell that dies in the collection is still intact.
    /// It must not allocate.
    fn finalize(_object: Ref<Self>)
    where
        Self: Trace + Sized,
    {
    }

    /// The C++ EventTarget that the object owns, which its wrappers hold as their wrappable
    /// (bindings::event_target).
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        None
    }

    /// The steps that set up a new wrapper after it has its unforgeable members.
    const INITIALIZE_WRAPPER: Option<fn(&Vm, Gc<Object>)> = None;

    /// The get the parent algorithm of an object that owns an EventTarget, https://dom.spec.whatwg.org/#get-the-parent
    // Unless specified otherwise it returns null.
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

/// The value of the cell of an object of an interface: its implementation, and its wrapper in the main world.
///
/// The cell keeps that wrapper alive, and the wrapper keeps the cell alive through its host data, so the two live and
/// die together: the object has the same wrapper in the main world for as long as it lives. A C++ implementation
/// object holds its wrapper weakly until script makes the wrapper observable.
#[derive(Trace)]
#[repr(C)]
pub(crate) struct Wrapped<T: Trace> {
    main_world_wrapper: RecordedCell<Option<Gc<HostObject>>>,
    implementation: T,
}

impl<T: Trace> Wrapped<T> {
    /// How many bytes into the cell of an object the implementation starts, for code outside the bindings that reaches
    /// the state of an object from its cell.
    pub(crate) const IMPLEMENTATION_OFFSET_IN_CELL: usize =
        libjs_rust::api::EmbedderCell::<Self>::VALUE_OFFSET + core::mem::offset_of!(Self, implementation);

    const MAIN_WORLD_WRAPPER_OFFSET_IN_CELL: usize =
        libjs_rust::api::EmbedderCell::<Self>::VALUE_OFFSET + core::mem::offset_of!(Self, main_world_wrapper);
}

const _: () =
    assert!(Wrapped::<()>::MAIN_WORLD_WRAPPER_OFFSET_IN_CELL == direct_getters::RUST_MAIN_WORLD_WRAPPER_OFFSET);

impl<T: Trace> Deref for Wrapped<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.implementation
    }
}

/// An object of the interface that `T` implements.
pub(crate) type Ref<T> = Gc<EmbedderCell<Wrapped<T>>>;

/// What the implementation of an interface that inherits from another implements, for the implementation of that
/// interface: where an object of the interface keeps what it is as an object of the inherited interface. The
/// attributes and operations of the inherited interface run on that.
pub(crate) trait Inherits<Parent> {
    fn parent(&self) -> &Parent;
}

/// # Safety
/// The child must contain a Parent at offset zero, at the same offset in its wrapped cell.
pub(crate) unsafe trait InlineParent<Parent>: Inherits<Parent> {}

macro_rules! inherits {
    ($child:ty, $parent:ty, $field:ident) => {
        const _: () = {
            use $crate::bindings::interface::Wrapped;

            // A reference could coerce through Deref to a separately allocated parent.
            let _: fn(&$child) -> *const $parent = |child| &raw const child.$field;
            assert!(core::mem::offset_of!($child, $field) == 0);
            assert!(
                Wrapped::<$child>::IMPLEMENTATION_OFFSET_IN_CELL == Wrapped::<$parent>::IMPLEMENTATION_OFFSET_IN_CELL
            );
        };

        impl $crate::bindings::interface::Inherits<$parent> for $child {
            fn parent(&self) -> &$parent {
                &self.$field
            }
        }

        impl core::ops::Deref for $child {
            type Target = $parent;

            fn deref(&self) -> &$parent {
                &self.$field
            }
        }

        // SAFETY: The field type and both offsets are checked above.
        unsafe impl $crate::bindings::interface::InlineParent<$parent> for $child {}
    };
}

pub(crate) use inherits;

/// The cell is still of its own class, so wrapping the result would make a wrapper of the wrong interface.
pub(crate) fn upcast<T: Interface + InlineParent<P>, P: Interface>(object: Ref<T>) -> Ref<P> {
    const {
        assert!(Wrapped::<T>::IMPLEMENTATION_OFFSET_IN_CELL == Wrapped::<P>::IMPLEMENTATION_OFFSET_IN_CELL);
    };
    // SAFETY: The cell is live, and its implementation starts with that of `P`, at the same offset.
    unsafe { Gc::from_non_null(object.as_non_null().cast()) }
}

/// An implementation of an interface, as the generated bindings of the interface describe it.
pub(crate) trait Interface: Wrappable + Trace + Sized + 'static {
    /// The class of the cells of the objects of the interface.
    const CELL_CLASS: &'static EmbedderClass<Wrapped<Self>>;
    /// Web::Bindings::InterfaceName of the interface.
    const INTERFACE_NAME: u16;
    /// The name that errors call the interface.
    const NAME: &'static str;
    /// The interface, this one or one it inherits from, whose unforgeable members are properties of each wrapper.
    const UNFORGEABLE_MEMBERS_INTERFACE: Option<u16> = None;

    /// The class of the wrappers of the objects of the interface.
    fn wrapper_class() -> &'static JSHostClass;
}

impl<T: Interface> EmbedderValue for Wrapped<T> {
    const CLASS: &'static EmbedderClass<Self> = T::CELL_CLASS;
}

impl<T: Wrappable + Trace> ExternalMemorySize for Wrapped<T> {
    fn external_memory_size(&self) -> usize {
        self.implementation.external_memory_size()
    }
}

pub(crate) const fn wrapper_host_class<T: Wrappable>(mut host: JSHostClass) -> JSHostClass {
    if let Some(hooks) = T::WRAPPER_HOOKS {
        host.hooks = core::ptr::from_ref(hooks).cast();
    }
    host.flags |= T::EXTRA_WRAPPER_FLAGS;
    host
}

/// The class of the cells of the objects of an interface, which the generated bindings of the interface define once.
pub(crate) const fn cell_class<T: Wrappable + Trace + 'static>(name: &'static str) -> EmbedderClass<Wrapped<T>> {
    let class = if T::OWNS_EXTERNAL_MEMORY && T::RECORDS_EXTERNAL_MEMORY_SIZE {
        // SAFETY: The interface says so, see Wrappable::RECORDS_EXTERNAL_MEMORY_SIZE.
        unsafe { EmbedderClass::new_with_recorded_external_memory_size(name) }
    } else if T::OWNS_EXTERNAL_MEMORY {
        EmbedderClass::new_with_external_memory_size(name)
    } else {
        EmbedderClass::new(name)
    };
    let class = if T::TRACED_ON_OWNER_THREAD_ONLY {
        class.traced_on_owner_thread_only()
    } else {
        class
    };
    if T::FINALIZES {
        class.with_finalize(finalize_object::<T>)
    } else {
        class
    }
}

/// The finalize entry of the class of the cells of an interface whose implementation finalizes its objects.
///
/// # Safety
///
/// Only LibGC calls it, with a dead cell of the class.
unsafe extern "C" fn finalize_object<T: Wrappable + Trace + 'static>(cell: *mut c_void) {
    let cell = NonNull::new(cell.cast::<EmbedderCell<Wrapped<T>>>()).expect("LibGC passes a cell");
    // SAFETY: LibGC passes a dead cell of the class, which stays intact while it finalizes.
    T::finalize(unsafe { Gc::from_non_null(cell) });
}

/// Without the generated bindings, which a build of the crate on its own leaves out, nothing creates or wraps an
/// object, but the implementations still name each other's objects. This stands in for the bindings of every
/// interface so that they compile.
#[cfg(not(web_idl_bindings))]
impl<T: Wrappable + Trace + Sized + 'static> Interface for T {
    const CELL_CLASS: &'static EmbedderClass<Wrapped<Self>> = &EmbedderClass::new("");
    const INTERFACE_NAME: u16 = 0;
    const NAME: &'static str = "";

    fn wrapper_class() -> &'static JSHostClass {
        unreachable!("an interface has no wrappers without its bindings")
    }
}

/// A new object of the interface, built as Heap::allocate() builds a cell.
pub(crate) fn allocate<T: Interface>(vm: &Vm, build: impl FnOnce(&DeferGc<'_>) -> T) -> Ref<T> {
    let object = T::CELL_CLASS.allocate(vm, |defer_gc| Wrapped {
        main_world_wrapper: RecordedCell::new(None),
        implementation: build(defer_gc),
    });
    // NB: The memory the object owns outside the heap counts towards the next collection too, or a page could make
    //     many objects that each own a lot of it, and keep the dead ones until its other allocations started one.
    if T::OWNS_EXTERNAL_MEMORY {
        let size = object.external_memory_size_when_allocated();
        if size != 0 {
            vm.heap().did_allocate_external_memory(size);
        }
    }
    object
}

/// What the constructor steps or the transfer-receiving steps of an interface create: the implementation of the new
/// object, which the bindings allocate, or the new object itself, for steps that hand the object to something else
/// before they finish, as the constructor of ReadableStream gives it to its controller.
pub(crate) trait ConstructedObject<T: Interface> {
    fn into_object(self, vm: &Vm) -> Ref<T>;
}

impl<T: Interface> ConstructedObject<T> for T {
    fn into_object(self, vm: &Vm) -> Ref<T> {
        allocate(vm, |_| self)
    }
}

impl<T: Interface> ConstructedObject<T> for Ref<T> {
    fn into_object(self, _: &Vm) -> Ref<T> {
        self
    }
}

/// The kind of member that a security check is performed for.
#[derive(Clone, Copy)]
pub(crate) enum SecurityCheckType {
    Method,
    Getter,
    Setter,
}

/// https://webidl.spec.whatwg.org/#dfn-perform-a-security-check
pub(crate) fn perform_a_security_check(
    vm: &Vm,
    platform_object: Value,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<()> {
    cross_origin::perform_a_security_check(vm, platform_object, identifier, check_type)
}

/// The object an attribute or an operation of an interface runs on, if it is a wrapper of the interface or of an
/// interface that inherits from it, with the object's realm. A nullish this value stands for the global object of
/// the current realm. https://webidl.spec.whatwg.org/#implementation-check-an-object
pub(crate) fn this_object(
    vm: &Vm,
    wrapper_class: &'static JSHostClass,
    interface_name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Gc<Realm>)> {
    this_object_of_host_class(vm, wrapper_class, interface_name, identifier, check_type)
}

/// The object an attribute or an operation of an interface implemented in C++ runs on, if it is a wrapper of an object
/// that implements the interface, which the value of its Web::Bindings::InterfaceName names, with the object's realm.
/// A nullish this value stands for the global object of the current realm.
/// https://webidl.spec.whatwg.org/#implementation-check-an-object
pub(crate) fn this_cpp_object(
    vm: &Vm,
    interface_name: u16,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
    }
    if this_value.is_object() {
        let object = this_value.as_object();
        if implements_cpp_interface(object, interface_name) {
            return Ok((object, object.shape().realm()));
        }
    }
    this_is_no_object_of_the_interface(vm, this_value, name, identifier, check_type)
}

/// The wrapper that a member of an interface implemented in C++ runs on, if the this value is one of the host class, which
/// only a wrapper of an object of the interface has, and the realm of the this value. A nullish this value stands for
/// the global object of the current realm.
#[inline(always)]
pub(crate) fn this_object_of_host_class(
    vm: &Vm,
    host_class: &'static JSHostClass,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Gc<Realm>)> {
    if let Some(object) = as_object_of_host_class(vm.this_value(), host_class) {
        return Ok((object, object.shape().realm()));
    }
    this_object_of_host_class_slow_case(vm, host_class, name, identifier, check_type)
}

#[inline(always)]
fn as_object_of_host_class(value: Value, host_class: &'static JSHostClass) -> Option<Gc<Object>> {
    value
        .is_object()
        .then(|| value.as_object())
        .filter(|object| is_host_instance_of(object, host_class))
}

#[inline(never)]
fn this_object_of_host_class_slow_case(
    vm: &Vm,
    host_class: &'static JSHostClass,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Gc<Realm>)> {
    let mut this_value = vm.this_value();
    if this_value.is_nullish() {
        let current_realm = vm.current_realm().expect("a native function runs in a realm");
        this_value = Value::from_object(current_realm.global_object());
        if let Some(object) = as_object_of_host_class(this_value, host_class) {
            return Ok((object, object.shape().realm()));
        }
    }
    this_is_no_object_of_the_interface(vm, this_value, name, identifier, check_type)
}

#[cold]
#[inline(never)]
fn this_is_no_object_of_the_interface(
    vm: &Vm,
    this_value: Value,
    name: &str,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Gc<Realm>)> {
    // NB: This runs after the checks of the callers, which no Window or Location object passes.
    perform_a_security_check(vm, this_value, identifier, check_type)?;
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&name])
}

/// An inherited member borrows the base implementation without getting a Ref<T> it could wrap as the base class.
pub(super) struct Receiver<T: Interface> {
    cell: Gc<CellHeader>,
    implementation: core::marker::PhantomData<T>,
}

impl<T: Interface> Receiver<T> {
    pub(super) fn of_wrapper(wrapper: Gc<Object>) -> Self {
        assert!(is_host_instance_of(&wrapper, T::wrapper_class()));
        // SAFETY: The wrapper passed the receiver check for T.
        unsafe { Self::of_checked_wrapper(wrapper) }
    }

    /// # Safety
    /// The wrapper must have passed the receiver check for T.
    pub(super) unsafe fn of_checked_wrapper(wrapper: Gc<Object>) -> Self {
        let cell = host_data_of(&wrapper).expect("a wrapper holds the cell of its object");
        Self {
            // SAFETY: The wrapper keeps its implementation cell alive.
            cell: unsafe { Gc::from_non_null(cell.cast()) },
            implementation: core::marker::PhantomData,
        }
    }
}

impl<T: Interface> Deref for Receiver<T> {
    type Target = T;

    fn deref(&self) -> &T {
        let cell = self.cell.as_ptr();
        // SAFETY: The bindings require InlineParent at each step from the wrapper's class to T.
        unsafe { &*cell.byte_add(Wrapped::<T>::IMPLEMENTATION_OFFSET_IN_CELL).cast::<T>() }
    }
}

/// The object that a wrapper of exactly the interface wraps.
pub(crate) fn implementation_of<T: Interface>(wrapper: Gc<Object>) -> Ref<T> {
    implementation_if(wrapper).expect("a wrapper holds the cell of its object")
}

/// The object that the wrapper of an interface implemented in Rust wraps, if it is an object of exactly this
/// interface and not of one that inherits from it.
pub(crate) fn implementation_if<T: Interface>(wrapper: Gc<Object>) -> Option<Ref<T>> {
    let host_data = host_data_of(&wrapper).expect("a wrapper holds the cell of its object");
    // SAFETY: The wrapper is a host object of the wrapper class of an interface implemented in Rust, whose host data
    //         the bindings set to the cell of an object of such an interface.
    unsafe { T::CELL_CLASS.downcast(host_data) }
}

/// The object of the interface that the object is a wrapper of, if it is one.
pub(crate) fn implementation_if_wrapper<T: Interface>(object: Gc<Object>) -> Option<Ref<T>> {
    is_host_instance_of(&object, T::wrapper_class()).then(|| implementation_of(object))
}

/// Whether the object is a wrapper of exactly this interface, and not of one that inherits from it.
pub(crate) fn is_exact_wrapper<T: Interface>(object: Gc<Object>) -> bool {
    host_class_of(&object).is_some_and(|class| core::ptr::eq(class, T::wrapper_class()))
}

/// An object of the interface converted from a JS value, https://webidl.spec.whatwg.org/#js-interface
pub(crate) fn to_interface<T: Interface>(vm: &Vm, value: Value) -> ThrowCompletionOr<Ref<T>> {
    // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform
    //    object.
    if value.is_object()
        && let Some(object) = implementation_if_wrapper(value.as_object())
    {
        return Ok(object);
    }
    // 2. Throw a TypeError.
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&T::NAME])
}

/// The `this` value of an operation of a setlike or maplike, its implementation, and the context of its realm.
pub(in crate::bindings) fn this_implementation<'vm, T: Interface>(
    vm: &'vm Vm,
    identifier: &str,
    check_type: SecurityCheckType,
) -> ThrowCompletionOr<(Gc<Object>, Ref<T>, CallContext<'vm>)> {
    let (wrapper, realm) = this_object(vm, T::wrapper_class(), T::NAME, identifier, check_type)?;
    Ok((wrapper, implementation_of(wrapper), CallContext::new(vm, realm)))
}

#[derive(Clone, Copy)]
pub(crate) struct InterfaceWrapper(fn(&BrandedCallContext<'_>, *mut c_void) -> Gc<Object>);

impl InterfaceWrapper {
    pub(crate) fn of<T: Interface>() -> Self {
        Self(|cx, cell| {
            // SAFETY: Guaranteed by the caller of wrap().
            let object = unsafe { cell_if_abi::<T>(cell) };
            wrap(cx, object.expect("the object is of the interface"))
        })
    }

    /// # Safety
    ///
    /// `cell` must be the live cell of an object of an interface implemented in Rust.
    pub(crate) unsafe fn wrap(self, cx: &BrandedCallContext<'_>, cell: *mut c_void) -> Gc<Object> {
        (self.0)(cx, cell)
    }
}

/// The wrapper of the object in the wrapper world of the realm of the call context, which the first call for that
/// world creates, as wrap_wrappable_in_realm() does for a C++ implementation object.
pub(crate) fn wrap<T: Interface>(cx: &BrandedCallContext<'_>, object: Ref<T>) -> Gc<Object> {
    // A wrapper in this realm belongs to its world. Otherwise find_or_create_wrapper checks which world it is.
    if let Some(wrapper) = object.main_world_wrapper.get()
        && wrapper.shape().realm() == cx.realm()
    {
        return wrapper.upcast();
    }
    find_or_create_wrapper(
        cx.vm(),
        cx.realm(),
        object.relevant_realm(),
        &ObjectToWrap::new(&object),
    )
}

/// What creating the wrapper of an object of an interface reads of the object, so that all interfaces share the code
/// that does so.
struct ObjectToWrap<'a> {
    /// The cell of the object, as the map of a wrapper world keys it.
    cell: Gc<CellHeader>,
    main_world_wrapper: &'a RecordedCell<Option<Gc<HostObject>>>,
    cpp_parent: Option<NonNull<c_void>>,
    interface_name: u16,
    unforgeable_members_interface: Option<u16>,
    wrapper_class: &'static JSHostClass,
    initialize_wrapper: Option<fn(&Vm, Gc<Object>)>,
}

impl<'a> ObjectToWrap<'a> {
    fn new<T: Interface>(object: &'a Ref<T>) -> Self {
        Self {
            // SAFETY: The object is a live cell.
            cell: unsafe { Gc::from_non_null(object.as_non_null().cast()) },
            main_world_wrapper: &object.main_world_wrapper,
            cpp_parent: object.cpp_parent(),
            interface_name: T::INTERFACE_NAME,
            unforgeable_members_interface: T::UNFORGEABLE_MEMBERS_INTERFACE,
            wrapper_class: T::wrapper_class(),
            initialize_wrapper: T::INITIALIZE_WRAPPER,
        }
    }

    /// Makes the world remember the new wrapper as that of the object.
    fn remember_wrapper(&self, vm: &Vm, wrapper_world: WrapperWorld, wrapper: Gc<HostObject>) {
        if wrapper_world.is_main_world() {
            self.main_world_wrapper.set(Some(wrapper));
        } else {
            wrapper_world.wrappers().set_wrapper(vm, self.cell, wrapper.upcast());
        }
    }
}

fn find_or_create_wrapper(
    vm: &Vm,
    realm: Gc<Realm>,
    relevant_realm: Option<Gc<Realm>>,
    object: &ObjectToWrap<'_>,
) -> Gc<Object> {
    let wrapper_world = wrapper_world_of(vm, realm);
    let wrapper_realm = if wrapper_world.is_main_world() {
        if let Some(wrapper) = object.main_world_wrapper.get() {
            // NB: An agent has one main world, which the realms of the agent share, and objects do not cross agents.
            assert!(
                wrapper_world_of(vm, wrapper.shape().realm()) == wrapper_world,
                "an object has a wrapper in the main world of another agent"
            );
            return wrapper.upcast();
        }
        relevant_realm
            .filter(|relevant_realm| wrapper_world_of(vm, *relevant_realm) == wrapper_world)
            .unwrap_or(realm)
    } else {
        if let Some(wrapper) = wrapper_world.wrappers().wrapper_for(object.cell) {
            return wrapper;
        }
        // NB: The wrapper is in the realm that the relevant global object of the object, if that is a Window, has in
        //     the world, so that it is the same whichever realm of the world asks for it first.
        let wrapper_realm = relevant_realm
            .and_then(window_of_realm)
            // SAFETY: The relevant realm keeps its global object and the Window that it wraps alive.
            .map_or(realm, |window| unsafe {
                realm_of_world_for_window(vm, wrapper_world, window)
            });
        // NB: Creating the realm of the Window in the world sets up its web interfaces, which may have wrapped the
        //     object.
        if wrapper_realm != realm
            && let Some(wrapper) = wrapper_world.wrappers().wrapper_for(object.cell)
        {
            return wrapper;
        }
        wrapper_realm
    };
    let wrapper = create_wrapper(vm, wrapper_realm, object);
    object.remember_wrapper(vm, wrapper_world, wrapper);
    wrapper.upcast()
}

/// The cell of a new object of an interface implemented in C++, which a C++ export created for its constructor.
pub(crate) struct ConstructedCppCell(pub(crate) NonNull<c_void>);

impl ConstructedCppObject for ConstructedCppCell {
    #[inline(always)]
    fn wrappable(&self) -> NonNull<c_void> {
        self.0
    }
}

/// The wrapper that a construction creates for the new object of the interface, with the prototype that the new
/// target of the construction decides.
pub(crate) fn construct_wrapper<T: Interface>(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    object: impl ConstructedObject<T>,
) -> Gc<HostObject> {
    let object = object.into_object(vm);
    assert!(
        object.main_world_wrapper.get().is_none(),
        "the constructor steps create no wrapper of the new object"
    );
    let object = ObjectToWrap::new(&object);
    let wrapper = create_wrapper(vm, realm, &object);
    wrapper.set_prototype(vm, Some(prototype));
    object.remember_wrapper(vm, wrapper_world_of(vm, realm), wrapper);
    wrapper
}

/// A new object of an interface implemented in C++ that the constructor steps of the interface create in Rust.
pub(crate) trait ConstructedCppObject {
    /// The start of the cell of the object, a Bindings::GCAllocatedWrappable.
    fn wrappable(&self) -> NonNull<c_void>;
}

/// The wrapper that a construction creates for the new object of an interface implemented in C++, which the
/// Web::Bindings::InterfaceName `interface_name` names, with the prototype that the new target of the construction
/// decides.
pub(crate) fn construct_cpp_wrapper(
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    object: impl ConstructedCppObject,
    interface_name: u16,
) -> Gc<Object> {
    // SAFETY: The realm is live.
    let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
    // SAFETY: The realm is live, and the object is a live Bindings::Wrappable.
    let wrapper = unsafe { wrap_wrappable_in_realm(vm, realm, object.wrappable()) };
    let result = set_prototype_of_new_cpp_wrapper(vm, wrapper, prototype, interface_name);
    assert!(result.is_ok(), "setting the prototype of a new wrapper does not throw");
    wrapper
}

/// Gives the new wrapper of an object of an interface implemented in C++, which the Web::Bindings::InterfaceName
/// `interface_name` names, the prototype that the new target of its construction decides.
fn set_prototype_of_new_cpp_wrapper(
    vm: &Vm,
    wrapper: Gc<Object>,
    prototype: Gc<Object>,
    interface_name: u16,
) -> ThrowCompletionOr<()> {
    // 9. Set instance.[[Prototype]] to prototype.
    wrapper.internal_set_prototype_of(vm, Some(prototype))?;

    // NB: A wrapper whose prototype is not the interface prototype object of its realm carries identity that must stay
    //     stable for the lifetime of the object. This covers a subclass constructor installing a custom prototype (and
    //     private elements), and also the cross-realm case where the new target resolves to a different realm than
    //     the wrapper's own (e.g. Reflect.construct with a bound function from another realm).
    if prototype != interface_prototype_object(wrapper.shape().realm(), interface_name) {
        preserve_identity_of_wrapper(wrapper);
    }
    Ok(())
}

/// Steps 3.2, 3.3 and 9 of internally creating a new object implementing the interface, for the [HTMLConstructor]
/// steps of an interface implemented in C++, whose new wrapper `wrapper` is,
/// https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
pub(crate) fn set_prototype_from_new_target(
    vm: &Vm,
    wrapper: Gc<Object>,
    new_target: Gc<Object>,
    interface_name: u16,
) -> ThrowCompletionOr<()> {
    let prototype = prototype_from_new_target(vm, new_target, interface_name)?;
    set_prototype_of_new_cpp_wrapper(vm, wrapper, prototype, interface_name)
}

/// A new wrapper of the object, which always starts from the interface's own prototype. Shapes do not know the class of
/// their objects, so a wrapper created directly with the prototype of another interface would share the shape of that
/// interface's wrappers, and a direct getter validated on those would read a field of the other interface out of this
/// wrapper's implementation.
fn create_wrapper(vm: &Vm, realm: Gc<Realm>, object: &ObjectToWrap<'_>) -> Gc<HostObject> {
    let interface_name = object.interface_name;
    // SAFETY: The wrapper class's hooks expect a wrappable exactly for an interface that inherits from an interface
    //         implemented in C++, whose objects own one, and the wrappable and the host data are live cells.
    let wrapper = unsafe {
        create_wrapper_with_kept_shape(
            vm,
            realm,
            interface_name,
            object.wrapper_class,
            object.cpp_parent,
            Some(object.cell.as_non_null().cast()),
        )
    };
    if let Some(unforgeable_members_interface) = object.unforgeable_members_interface {
        let wrapper = wrapper.upcast();
        define_unforgeable_members_of_new_wrapper(vm, realm, wrapper, interface_name, unforgeable_members_interface);
    }
    if let Some(initialize_wrapper) = object.initialize_wrapper {
        initialize_wrapper(vm, wrapper.upcast());
    }
    wrapper
}

/// The cell of an object of the interface, as LibWeb's C++ code holds it: a pointer to a class that derives from
/// Web::Bindings::RustInterfaceCell.
pub(crate) fn cell_into_abi<T: Interface>(object: Ref<T>) -> *mut c_void {
    object.as_ptr().cast()
}

/// The object of the interface, as libweb_rust holds it.
pub(crate) fn interface_object_ref<T: Interface>(object: Ref<T>) -> InterfaceObjectRef {
    let cell = NonNull::new(cell_into_abi(object)).expect("a cell has an address");
    // SAFETY: The object is live, and the bindings implement its interface.
    unsafe { InterfaceObjectRef::from_cell(cell) }
}

/// The cell of an object that libweb_rust holds, whose interface it says. The caller holds the object on the stack.
pub(crate) fn interface_cell(object: &InterfaceObjectRef) -> &InterfaceCell {
    // SAFETY: The object is live for as long as it is held, and the bindings implement its interface.
    unsafe { InterfaceCell::from_raw(object.cell().as_ptr()) }
}

/// The cell of an object of an interface implemented in Rust, which LibWeb's C++ code holds as a pointer to a class that
/// derives from Web::Bindings::RustInterfaceCell, and lends the exports of the crate for as long as they run. The
/// exports take a `&InterfaceCell` where C++ passes such a cell, as they take a `&Vm` where it passes the VM, so a
/// reference to one is always a live cell of an embedder class.
#[repr(C)]
pub(crate) struct InterfaceCell {
    // NB: The cell is mutable behind a shared reference, and bigger than Rust sees, so a reference to one must not tell
    //     the compiler that the memory behind it is read only or unaliased.
    _opaque: core::cell::UnsafeCell<[u8; 0]>,
    _not_send_sync_or_unpin: core::marker::PhantomData<(*const (), core::marker::PhantomPinned)>,
}

impl InterfaceCell {
    /// The cell behind the pointer that C++ passes.
    ///
    /// # Safety
    ///
    /// `cell` must be a live cell of an object of an interface implemented in Rust, which stays live for `'a`.
    pub(crate) unsafe fn from_raw<'a>(cell: *mut c_void) -> &'a Self {
        let cell = NonNull::new(cell.cast::<Self>()).expect("C++ passes the cell of an object");
        // SAFETY: The caller passes a live cell.
        unsafe { cell.as_ref() }
    }

    /// The VM whose heap the cell lives in.
    pub(crate) fn vm(&self) -> &Vm {
        // SAFETY: An InterfaceCell is live for as long as the reference to it.
        unsafe { crate::bindings::cpp_cell::vm_of_cell(core::ptr::from_ref(self).cast()) }
    }

    /// The object of the interface whose cell this is.
    pub(crate) fn object<T: Interface>(&self) -> Ref<T> {
        self.object_if()
            .expect("C++ passes the cell of an object of the interface")
    }

    /// The object of the interface whose cell this is, if the cell is that of an object of exactly the interface: C++
    /// names an object of an interface that others inherit from by that interface, whichever it is.
    pub(crate) fn object_if<T: Interface>(&self) -> Option<Ref<T>> {
        // SAFETY: An InterfaceCell is a live cell of an embedder class.
        unsafe { T::CELL_CLASS.downcast(NonNull::from(self).cast()) }
    }

    /// The implementation of the object whose cell this is, for as long as the cell is lent.
    pub(crate) fn implementation<T: Interface>(&self) -> &T {
        self.implementation_if()
            .expect("C++ passes the cell of an object of the interface")
    }

    /// The implementation of the object whose cell this is, if it is an object of exactly the interface, as
    /// object_if() finds it.
    pub(crate) fn implementation_if<T: Interface>(&self) -> Option<&T> {
        let object = self.object_if::<T>()?;
        // SAFETY: The cell is live for as long as the reference to it.
        Some(unsafe { &*object.as_ptr() })
    }
}

/// The object of the interface whose cell LibWeb's C++ code holds.
///
/// # Safety
///
/// `cell` must be a live cell of an object of an interface implemented in Rust.
pub(crate) unsafe fn cell_from_abi<T: Interface>(cell: *mut c_void) -> Ref<T> {
    // SAFETY: The caller passes a live cell of an embedder class.
    unsafe { InterfaceCell::from_raw(cell) }.object()
}

/// The object of the interface whose cell LibWeb's C++ code holds, if the cell is that of an object of exactly the
/// interface, as InterfaceCell::object_if() finds it.
///
/// # Safety
///
/// `cell` must be a live cell of an object of an interface implemented in Rust.
pub(crate) unsafe fn cell_if_abi<T: Interface>(cell: *mut c_void) -> Option<Ref<T>> {
    // SAFETY: The caller passes a live cell of an embedder class.
    unsafe { InterfaceCell::from_raw(cell) }.object_if()
}

/// Whether the global object of the realm is a Window, which the members that only a Window has, [Exposed=Window] on
/// an interface exposed elsewhere as well, are defined for.
pub(crate) fn realm_is_window(realm: Gc<Realm>) -> bool {
    global_object_is_window(realm.global_object())
}

/// The navigator compatibility mode, numbered as Web::NavigatorCompatibilityMode is.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigatorCompatibilityMode {
    Chrome = 0,
    Gecko = 1,
    WebKit = 2,
}

unsafe extern "C" {
    safe fn web_navigator_compatibility_mode() -> NavigatorCompatibilityMode;
}

/// The navigator compatibility mode of the user agent.
pub(crate) fn navigator_compatibility_mode() -> NavigatorCompatibilityMode {
    web_navigator_compatibility_mode()
}

/// Whether the user agent is in the navigator compatibility mode, which the [NavigatorCompatibilityMode] members are
/// defined in.
pub(crate) fn navigator_compatibility_mode_is(mode: NavigatorCompatibilityMode) -> bool {
    navigator_compatibility_mode() == mode
}

/// Whether the realm is a secure context, which the [SecureContext] members are defined for.
pub(crate) fn realm_is_secure_context(realm: Gc<Realm>) -> bool {
    settings_object_of_realm(Vm::of_this_thread(), realm).is_secure_context()
}

/// Whether the realm exposes the [Experimental] member with the name, "Interface.member".
pub(crate) fn realm_exposes_experimental_member(realm: Gc<Realm>, name: &str) -> bool {
    let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
    // SAFETY: The settings object is live, and the name is lent for the call.
    unsafe {
        web_bindings_settings_object_exposes_experimental_member(
            settings_object.as_ptr(),
            ak::Span::new(name.as_bytes()),
        )
    }
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#report-the-exception
pub(crate) fn report_an_exception(realm: Gc<Realm>, exception: Value) {
    // SAFETY: The realm is live.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()) };
    exception_reporting::report_the_exception(vm, exception, realm);
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#report-an-exception
/// Reports the exception to the global object of the realm, which fires an error event at it.
pub(crate) fn report_an_exception_to_global_object(realm: Gc<Realm>, exception: Value) {
    // SAFETY: The realm is live.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()) };
    exception_reporting::report_an_exception(
        vm,
        realm.global_object(),
        exception,
        None,
        exception_reporting::OmitError::No,
        None,
    );
}

/// Runs the steps while an execution context of the realm is on the stack, for steps that can run script but that do not
/// run on behalf of script, as an HTML::TemporaryExecutionContext does for C++.
pub(crate) fn with_temporary_execution_context<F: FnOnce() -> R, R>(realm: Gc<Realm>, steps: F) -> R {
    run_with_temporary_execution_context(realm, false, steps)
}

/// The relevant settings object of the node document of `node`.
pub(crate) fn settings_object_of_node_document(node: &NodeCell) -> CppEnvironmentSettingsObject {
    let node = core::ptr::from_ref(node).cast_mut().cast();
    // SAFETY: The node is live, and so is the relevant settings object of its document.
    unsafe { CppEnvironmentSettingsObject::from_raw(web_bindings_relevant_settings_object_of_node_document(node)) }
}

/// The relevant realm of the node document of `node`.
#[inline]
pub(crate) fn realm_of_node_document(node: &NodeCell) -> Gc<Realm> {
    let node = core::ptr::from_ref(node).cast_mut().cast();
    // SAFETY: The node is live, and so is the relevant settings object of its document.
    unsafe {
        let settings_object = web_bindings_relevant_settings_object_of_node_document(node);
        realm_execution_context_of_raw_settings_object(settings_object).as_ref()
    }
    .realm()
    .expect("a settings object has a realm")
}

/// Runs the steps as with_temporary_execution_context() does, with the realm prepared to run callbacks as well, as an
/// HTML::TemporaryExecutionContext with CallbacksEnabled::Yes does for C++.
pub(crate) fn with_temporary_execution_context_and_callbacks<F: FnOnce() -> R, R>(realm: Gc<Realm>, steps: F) -> R {
    run_with_temporary_execution_context(realm, true, steps)
}

fn run_with_temporary_execution_context<F: FnOnce() -> R, R>(realm: Gc<Realm>, callbacks_enabled: bool, steps: F) -> R {
    let vm = Vm::of_this_thread();
    let settings_object = settings_object_of_realm(vm, realm);
    prepare_to_run_script(vm, &settings_object);
    if callbacks_enabled {
        prepare_to_run_a_callback(vm, &settings_object);
    }
    let result = run_in_realm_of_world(vm, realm, &settings_object, steps);
    // NB: In the reverse order of the preparation, so that the callback cleanup finds the topmost script-having
    //     execution context that its preparation found.
    if callbacks_enabled {
        clean_up_after_running_a_callback(vm, &settings_object);
    }
    clean_up_after_running_script(vm, &settings_object);
    result
}

/// The interface prototype object of the interface in the realm.
pub(crate) fn interface_prototype_object(realm: Gc<Realm>, interface_name: u16) -> Gc<Object> {
    // OPTIMIZATION: The table of interfaces of the realm has the prototype of each interface that the bindings were
    //               asked for before, which it then gives without a look at the map of the realm's intrinsics.
    if let Some(prototype) = interface_prototype_in_table(realm, interface_name) {
        return prototype;
    }
    // SAFETY: The realm is live.
    let vm = unsafe { vm_of_cell(realm.as_ptr().cast()) };
    let prototype = ensure_interface_prototype_object(vm, realm, interface_name);
    add_interface_prototype_to_table(realm, interface_name, prototype);
    prototype
}

/// The prototype of an object that newTarget constructs, steps 3.2 and 3.3 of internally creating a new object
/// implementing the interface, https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
pub(crate) fn prototype_from_new_target(
    vm: &Vm,
    new_target: Gc<Object>,
    interface_name: u16,
) -> ThrowCompletionOr<Gc<Object>> {
    // 3.2. Let prototype be ? Get(newTarget, "prototype").
    let prototype = new_target.get(vm, &NAMES.prototype)?;

    // 3.3. If Type(prototype) is not Object, then:
    if prototype.is_object() {
        return Ok(prototype.as_object());
    }
    // 1. Let targetRealm be ? GetFunctionRealm(newTarget).
    let new_target = new_target
        .downcast::<FunctionObject>()
        .expect("the new target of a construction is a constructor");
    let target_realm = get_function_realm(vm, new_target)?;
    // 2. Set prototype to the interface prototype object for interface in targetRealm.
    Ok(interface_prototype_object(target_realm, interface_name))
}

/// Unwraps the raw arguments that LibWeb's C++ bindings pass the entry points that initialize the interface object and
/// the interface prototype object, which run before any binding of the interface, along with the VM whose heap the
/// realm lives in. The C++ bindings pass the runtime's cells, as JS::HostABI::object_to_abi() does.
///
/// # Safety
///
/// The pointers must be a live realm and a live object.
pub(crate) unsafe fn entry_point_arguments<'vm>(
    realm: *mut c_void,
    object: *mut c_void,
) -> (&'vm Vm, Gc<Realm>, Gc<Object>) {
    // SAFETY: The caller guarantees that the realm is live.
    let (vm, realm) = unsafe { realm_argument(realm) };
    let object = NonNull::new(object.cast::<Object>()).expect("C++ passes an object");
    // SAFETY: The caller guarantees that the object is live.
    (vm, realm, unsafe { Gc::from_non_null(object) })
}

/// Unwraps the realm that LibWeb's C++ bindings pass an entry point, along with the VM whose heap it lives in.
///
/// # Safety
///
/// The pointer must be a live realm.
pub(crate) unsafe fn realm_argument<'vm>(realm: *mut c_void) -> (&'vm Vm, Gc<Realm>) {
    let realm = NonNull::new(realm.cast::<Realm>()).expect("C++ passes a realm");
    // SAFETY: The caller guarantees that the realm is live.
    unsafe {
        (
            crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()),
            Gc::from_non_null(realm),
        )
    }
}

/// Unwraps the raw arguments that LibWeb's C++ bindings pass the entry point that constructs an object, along with the
/// VM whose heap the new target lives in.
///
/// # Safety
///
/// The pointer must be the live new target of a construction.
pub(crate) unsafe fn construct_arguments<'vm>(new_target: *mut c_void) -> (&'vm Vm, Gc<Object>) {
    let new_target = NonNull::new(new_target.cast::<Object>()).expect("a construction has a new target");
    // SAFETY: The caller guarantees that the new target is live.
    unsafe {
        (
            crate::bindings::cpp_cell::vm_of_cell(new_target.as_ptr().cast()),
            Gc::from_non_null(new_target),
        )
    }
}

/// Gives the interface prototype object its [[Prototype]]: the interface prototype object of the interface that the
/// interface inherits from, or %Object.prototype%, https://webidl.spec.whatwg.org/#interface-prototype-object
pub(crate) fn set_interface_prototype_object_prototype(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    inherited_interface_name: Option<u16>,
) {
    let parent = match inherited_interface_name {
        Some(inherited_interface_name) => interface_prototype_object(realm, inherited_interface_name),
        None => realm.intrinsics().object_prototype(vm),
    };
    prototype.set_prototype(vm, Some(parent));
}

/// Defines a regular attribute on the interface prototype object, https://webidl.spec.whatwg.org/#es-attributes
pub(crate) fn define_attribute(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    name: &'static str,
    getter: RawNativeFunctionPointer,
    setter: RawNativeFunctionPointer,
) {
    prototype.define_native_accessor(
        vm,
        realm,
        &vm.static_property_key(name),
        getter,
        setter,
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
    );
}

const WRAPPERS: WrapperOffsets = WrapperOffsets {
    main_world_wrapper: direct_getters::MAIN_WORLD_WRAPPER_OFFSET as u32,
    weak_impl_value: libgc_api::layout::WEAK_IMPL_POINTER_OFFSET as u32,
};

/// NodeList and HTMLCollection hold the same Collection. Subclasses can override indexed lookup, so only register the
/// exact classes.
#[cfg(web_idl_bindings)]
pub(crate) fn install_direct_indexed_getter(vm: &Vm) {
    use super::generated::wrapper_classes::{HTML_COLLECTION_WRAPPER_HOST_CLASS, NODE_LIST_WRAPPER_HOST_CLASS};
    use libjs_rust::api::{DirectIndexedGetter, FixedIndexedStorage};
    use libweb_rust::dom::collection::{COLLECTION_IS_STATIC, CollectionCore};
    use std::sync::LazyLock;

    static CLASSES: LazyLock<[u64; 2]> = LazyLock::new(|| {
        [
            core::ptr::from_ref(&NODE_LIST_WRAPPER_HOST_CLASS) as u64,
            core::ptr::from_ref(&HTML_COLLECTION_WRAPPER_HOST_CLASS) as u64,
        ]
    });
    static GETTER: LazyLock<DirectIndexedGetter> = LazyLock::new(|| DirectIndexedGetter {
        classes: &*CLASSES,
        wrapper_implementation: JS_HOST_OBJECT_HOST_DATA_OFFSET as u32,
        main_world_wrapper: direct_getters::RUST_MAIN_WORLD_WRAPPER_OFFSET as u32,
        item_wrappers: WRAPPERS,
        generation: CollectionCore::STAMP_OFFSET as u32,
        current_generation: libweb_rust::dom::tree_version::last_stamp_address() as u64,
        length: CollectionCore::LENGTH_OFFSET as u32,
        items: CollectionCore::ITEMS_OFFSET as u32,
        items_length: CollectionCore::ITEMS_LENGTH_OFFSET,
        cached_item: CollectionCore::CURSOR_OFFSET as u32,
        cached_index: CollectionCore::CURSOR_INDEX_OFFSET as u32,
        fixed: Some(FixedIndexedStorage {
            flags: CollectionCore::FLAGS_OFFSET as u32,
            mask: COLLECTION_IS_STATIC,
        }),
    });
    vm.host_classes().borrow_mut().set_direct_indexed_getter(&GETTER);
}

pub(crate) fn node_direct_getter(class: NodeClassId, field: Field) -> DirectGetter {
    DirectGetter {
        wrapper_implementation: JS_HOST_OBJECT_WRAPPABLE_OFFSET as u32,
        class: DirectGetterClass {
            ids: node_class_id_range(class),
            ..Default::default()
        },
        field,
        wrappers: WRAPPERS,
        receiver_wrapper: None,
    }
}

/// All derived classes keep the C++ base in the same place in the wrappable.
pub(crate) fn wrappable_direct_getter(class: &'static JSHostClass, field: Field) -> DirectGetter {
    DirectGetter {
        wrapper_implementation: JS_HOST_OBJECT_WRAPPABLE_OFFSET as u32,
        class: DirectGetterClass {
            host: core::ptr::from_ref(class) as u64,
            subclasses: true,
            ..Default::default()
        },
        field,
        wrappers: WRAPPERS,
        receiver_wrapper: None,
    }
}

/// `subclasses` requires that every interface that inherits from this one keeps it at its start.
pub(crate) fn rust_direct_getter<T: Interface>(mut field: Field, subclasses: bool) -> DirectGetter {
    let offset = Wrapped::<T>::IMPLEMENTATION_OFFSET_IN_CELL + field.offset as usize;
    field.offset = u32::try_from(offset).expect("a field offset fits in u32");
    DirectGetter {
        wrapper_implementation: JS_HOST_OBJECT_HOST_DATA_OFFSET as u32,
        class: DirectGetterClass {
            host: core::ptr::from_ref(T::wrapper_class()) as u64,
            subclasses,
            ..Default::default()
        },
        field,
        wrappers: WRAPPERS,
        receiver_wrapper: Some(direct_getters::RUST_MAIN_WORLD_WRAPPER_OFFSET as u32),
    }
}

/// Defines a [DirectGetter] attribute on the prototype, retaining its ordinary setter if it has one.
pub(crate) fn define_direct_getter_attribute(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    name: &'static str,
    getter: fn() -> (RawNativeFunctionPointer, &'static DirectGetter),
    setter: RawNativeFunctionPointer,
) {
    prototype.define_native_accessor_with_functions(
        vm,
        realm,
        &vm.static_property_key(name),
        NativeAccessorFunctions::Direct { getter, setter },
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
    );
}

/// Defines a regular attribute that is read only and [CachedAccessor] on the interface prototype object: its getter
/// returns the same value for as long as the object lives, so the engine keeps the value on the object after the first
/// get and does not call the getter again, as LibWeb's C++ bindings define such an attribute.
pub(crate) fn define_cached_attribute(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    name: &'static str,
    getter: RawNativeFunctionPointer,
) {
    let property_key = vm.static_property_key(name);
    let getter = RawNativeFunction::create(vm, getter, 0, &property_key, Some(realm), Some("get"), None);
    prototype.define_direct_cached_accessor(
        vm,
        &property_key,
        Some(getter.upcast()),
        None,
        PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
        true,
    );
}

/// A zero-argument operation that reads a field like a direct getter.
pub(crate) fn define_direct_getter_operation(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    name: &'static str,
    behaviour: RawNativeFunctionPointer,
    descriptor: &'static DirectGetter,
) {
    let key = vm.static_property_key(name);
    let function = DirectGetterFunction::create(vm, realm, behaviour, 0, &key, descriptor, None);
    prototype.define_direct_property(
        vm,
        &key,
        Value::from_object(function),
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
    );
}

/// Defines a regular operation on the interface prototype object, https://webidl.spec.whatwg.org/#es-operations
pub(crate) fn define_operation(
    vm: &Vm,
    realm: Gc<Realm>,
    prototype: Gc<Object>,
    name: &'static str,
    behaviour: RawNativeFunctionPointer,
    length: i32,
) {
    prototype.define_native_function(
        vm,
        realm,
        &vm.static_property_key(name),
        behaviour,
        length,
        PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
        None,
    );
}

/// Defines an unforgeable operation of an interface implemented in C++ on an object of the interface, which is not
/// writable or configurable, as LibWeb's C++ bindings define it: https://webidl.spec.whatwg.org/#define-the-unforgeable-regular-operations
pub(crate) fn define_unforgeable_operation(
    vm: &Vm,
    realm: Gc<Realm>,
    object: Gc<Object>,
    name: &'static str,
    behaviour: RawNativeFunctionPointer,
    length: i32,
) {
    object.define_native_function(
        vm,
        realm,
        &vm.static_property_key(name),
        behaviour,
        length,
        PropertyAttributes::new(Attribute::ENUMERABLE),
        None,
    );
}

/// Defines the @@iterator property of the interface prototype object of an interface that supports indexed properties,
/// which is %Array.prototype.values%, https://webidl.spec.whatwg.org/#es-iterator
pub(crate) fn define_indexed_properties_iterator(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
    let array_prototype = realm.intrinsics().array_prototype(vm);
    prototype.define_direct_property(
        vm,
        &PropertyKey::from(vm.well_known_symbols().iterator),
        array_prototype.get_without_side_effects(vm, &NAMES.values),
        PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE),
    );
}

/// Defines the properties of a value iterator on the interface prototype object of an interface that supports indexed
/// properties, which are those of %Array.prototype%, https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub(crate) fn define_value_iterator_properties(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
    let array_prototype = realm.intrinsics().array_prototype(vm);
    let names = &NAMES;
    for name in [&names.entries, &names.keys, &names.values, &names.forEach] {
        prototype.define_direct_property(
            vm,
            name,
            array_prototype.get_without_side_effects(vm, name),
            PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
        );
    }
}

/// Records a regular attribute or operation that the interface does not implement on the interface prototype object,
/// so that a read of it is reported, without the property being there for script.
pub(crate) fn define_unimplemented_property(vm: &Vm, prototype: Gc<Object>, name: &str) {
    prototype.define_unimplemented_property(vm, Utf16FlyString::from_utf8(name));
}

/// Defines the constants of an interface on its interface object or its interface prototype object,
/// https://webidl.spec.whatwg.org/#define-the-constants
pub(crate) fn define_constants(vm: &Vm, target: Gc<Object>, constants: &[(&'static str, f64)]) {
    // 1. For each constant const that is a member of definition:
    for (identifier, value) in constants {
        // 2. Let value be the result of converting const's IDL value to a JavaScript value.
        // 3. Let desc be the PropertyDescriptor{[[Writable]]: false, [[Enumerable]]: true, [[Configurable]]: false,
        //    [[Value]]: value}.
        // 4. Let id be const's identifier.
        // 5. Perform ! DefinePropertyOrThrow(target, id, desc).
        target.define_direct_property(
            vm,
            &vm.static_property_key(identifier),
            Value::from_f64(*value),
            PropertyAttributes::new(Attribute::ENUMERABLE),
        );
    }
}

/// Defines @@unscopables on the interface prototype object, an object with a property of the value true for each name,
/// https://webidl.spec.whatwg.org/#interface-prototype-object
pub(crate) fn define_unscopables(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>, names: &[&str]) {
    let unscopable_object = Object::create(vm, realm, None);
    for name in names {
        unscopable_object
            .create_data_property(vm, &PropertyKey::from_utf8(name), Value::from_bool(true), None, None)
            .expect("an ordinary object without a prototype accepts new data properties");
    }
    prototype.define_direct_property(
        vm,
        &PropertyKey::from(vm.well_known_symbols().unscopables),
        Value::from_object(unscopable_object),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
}

/// Defines the "length" and "name" properties of the interface object of a callback interface,
/// https://webidl.spec.whatwg.org/#legacy-callback-interface-object
pub(crate) fn define_callback_interface_object_properties(vm: &Vm, constructor: Gc<Object>, name: &str) {
    constructor.define_direct_property(
        vm,
        &NAMES.length,
        Value::from_i32(0),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
    constructor.define_direct_property(
        vm,
        &NAMES.name,
        ascii_string(vm, name),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
}

/// Defines @@toStringTag on the interface prototype object, https://webidl.spec.whatwg.org/#es-interface-prototype-object
pub(crate) fn define_to_string_tag(vm: &Vm, prototype: Gc<Object>, name: &str) {
    prototype.define_direct_property(
        vm,
        &PropertyKey::from(vm.well_known_symbols().to_string_tag),
        ascii_string(vm, name),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
}

/// Gives the interface object its [[Prototype]], if the interface inherits from another: the interface object of that
/// interface. Then defines the "length", "name" and "prototype" properties of the interface object,
/// https://webidl.spec.whatwg.org/#interface-object
pub(crate) fn define_interface_object_properties(
    vm: &Vm,
    realm: Gc<Realm>,
    constructor: Gc<Object>,
    name: &str,
    length: i32,
    interface_name: u16,
    inherited_interface_name: Option<u16>,
) {
    if let Some(inherited_interface_name) = inherited_interface_name {
        let parent = ensure_interface_object(vm, realm, inherited_interface_name);
        constructor.set_prototype(vm, Some(parent));
    }
    constructor.define_direct_property(
        vm,
        &NAMES.length,
        Value::from_f64(f64::from(length)),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
    constructor.define_direct_property(
        vm,
        &NAMES.name,
        ascii_string(vm, name),
        PropertyAttributes::new(Attribute::CONFIGURABLE),
    );
    let prototype = interface_prototype_object(realm, interface_name);
    constructor.define_direct_property(
        vm,
        &NAMES.prototype,
        Value::from_object(prototype),
        PropertyAttributes::new(0),
    );
}

fn ascii_string(vm: &Vm, string: &str) -> Value {
    Value::from_string(PrimitiveString::create_from_ascii(vm, string.as_bytes()))
}

/// A new object for a dictionary value, https://webidl.spec.whatwg.org/#js-dictionary
pub(crate) fn create_dictionary_object(cx: &BrandedCallContext<'_>) -> Gc<Object> {
    // 1. Let O be OrdinaryObjectCreate(%Object.prototype%).
    let object_prototype = cx.realm().intrinsics().object_prototype(cx.vm());
    Object::create(cx.vm(), cx.realm(), Some(object_prototype))
}

/// Stores a member of a dictionary value in its object, step 3.2.3 of https://webidl.spec.whatwg.org/#js-dictionary
pub(crate) fn set_dictionary_member(
    cx: &BrandedCallContext<'_>,
    object: Gc<Object>,
    key: &PropertyKey,
    value: Value,
) -> ThrowCompletionOr<()> {
    // 3. Perform ! CreateDataPropertyOrThrow(O, key, value).
    object.create_data_property(cx.vm(), key, value, None, None)?;
    Ok(())
}
