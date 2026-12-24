/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use crate::gc::class::{Extends, GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::embedder_cell::{EmbedderCell, EmbedderValue};
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::visitor::{EdgeStores, Trace, Visitor};
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::vm::Vm;
use crate::layout::accessor::Accessor;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::{DeclarativeEnvironment, GlobalEnvironment};
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::function_object::FunctionObject;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
pub use crate::layout::realm::Realm;
use crate::random::XorShift128PlusRNG;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::global_object::{GlobalObject, set_default_global_bindings};
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::object::allocate_object;
use crate::runtime::realm_watchpoints::{DefaultArrayPrototypeChain, WatchedCondition};
use crate::runtime::shape::Shape;
use crate::runtime::weak_map::WeakMap;

/// Whether to install the global property for %SharedArrayBuffer%. The intrinsic itself is always available.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SharedArrayBufferBinding {
    Exposed,
    Hidden,
}

/// The parts of a realm the interpreter does not read.
#[derive(Default)]
pub struct RealmStorage {
    /// The cell that an embedder written in Rust keeps its data of the realm in, next to [[HostDefined]], which an
    /// embedder written in C++ sets.
    embedder_data: ForeignCellSlot,
    /// Whether %RegExp.prototype% and %RegExp% have the properties the fast paths of RegExp skip reading as the realm
    /// made them (see `runtime::realm_watchpoints`).
    pub(crate) regexp_primordial_properties: WatchedCondition,
    /// Whether ArraySpeciesCreate makes plain arrays (see `runtime::realm_watchpoints`).
    pub(crate) array_species: WatchedCondition,
    /// Whether SpeciesConstructor of a promise without an own constructor gives %Promise% (see
    /// `runtime::realm_watchpoints`).
    pub(crate) promise_species: WatchedCondition,
    /// Whether %Promise.prototype%.then is the realm's builtin then (see `runtime::realm_watchpoints`).
    pub(crate) promise_then: WatchedCondition,
    /// Whether %Array.prototype%[@@iterator] is %Array.prototype.values% (see `runtime::realm_watchpoints`).
    pub(crate) array_iterator_method: WatchedCondition,
    /// Whether %Array.prototype% and %Object.prototype% have no @@isConcatSpreadable (see
    /// `runtime::realm_watchpoints`).
    pub(crate) array_prototypes_without_is_concat_spreadable: WatchedCondition,
    /// Whether %Array.prototype% and %Object.prototype% have no indexed properties (see `runtime::realm_watchpoints`).
    pub(crate) default_array_prototype_chain: DefaultArrayPrototypeChain,
    /// Whether ToPrimitive of a String object that inherits from %String.prototype% gives its [[StringData]] (see
    /// `runtime::realm_watchpoints`).
    pub(crate) string_objects_convert_to_their_string_data: WatchedCondition,
    /// Whether strings are iterated with the builtin String iterators (see `runtime::realm_watchpoints`).
    pub(crate) string_iteration: WatchedCondition,
    /// Whether Maps and Map iterators are iterated with the builtin Map iterators (see `runtime::realm_watchpoints`).
    pub(crate) map_iteration: WatchedCondition,
    /// Whether Sets and Set iterators are iterated with the builtin Set iterators (see `runtime::realm_watchpoints`).
    pub(crate) set_iteration: WatchedCondition,
    /// Whether array iterators are iterated as themselves (see `runtime::realm_watchpoints`).
    pub(crate) array_iterator_iteration: WatchedCondition,
    /// The builtin `next` of %ArrayIteratorPrototype%, which array iterators have while the realm's
    /// `array_iterator_next_watchpoint_set` is valid (see `runtime::realm_watchpoints`).
    pub(crate) array_iterator_builtin_next: Cell<Option<Gc<FunctionObject>>>,
    /// The stack strings that the stack getter built for objects of the realm whose error data the objects of several
    /// realms share, keyed weakly by the object. The stack getter creates the map on the first such read (see
    /// `ErrorData::cached_string()`).
    pub(crate) stack_strings_of_objects_with_shared_error_data: RecordedCell<Option<Gc<WeakMap>>>,
    /// Whether this is the VM's empty realm, which nothing may fill (see `Vm::empty_realm()`).
    empty: bool,
}

define_cell!(Realm, Other);

// SAFETY: Visits every cell a realm holds.
unsafe impl Trace for Realm {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.intrinsics.trace(visitor);
        self.global_object.trace(visitor);
        self.global_environment.trace(visitor);
        self.global_declarative_environment.trace(visitor);
        self.host_defined.trace(visitor);
        self.storage.embedder_data.trace(visitor);
        self.storage.regexp_primordial_properties.trace(visitor);
        self.storage.array_species.trace(visitor);
        self.storage.promise_species.trace(visitor);
        self.storage.promise_then.trace(visitor);
        self.storage.array_iterator_method.trace(visitor);
        self.storage
            .array_prototypes_without_is_concat_spreadable
            .trace(visitor);
        self.storage.string_objects_convert_to_their_string_data.trace(visitor);
        self.storage.string_iteration.trace(visitor);
        self.storage.map_iteration.trace(visitor);
        self.storage.set_iteration.trace(visitor);
        self.storage.array_iterator_iteration.trace(visitor);
        self.storage.array_iterator_builtin_next.trace(visitor);
        self.storage.default_array_prototype_chain.trace(visitor);
        self.storage
            .stack_strings_of_objects_with_shared_error_data
            .trace(visitor);
        // NB: JIT code reads the sets through these fields, so they are visited in place, where a collection that
        //     moves the sets rewrites them.
        self.array_iterator_next_watchpoint_set.trace(visitor);
        self.array_iterator_return_watchpoint_set.trace(visitor);
    }

    // NB: Every field it visits, those of the storage included, records its stores.
    fn edge_stores() -> EdgeStores {
        EdgeStores::Recorded
    }
}

/// Accessors for the intrinsics CreateIntrinsics creates up front, which the object model asks the realm for.
macro_rules! realm_intrinsic_accessors {
    (cells { $($name:ident: $type:ty,)* } offsets { $($offset:ident,)* }) => {
        impl Realm {
            $(
                pub fn $name(&self) -> Gc<$type> {
                    self.intrinsics().$name()
                }
            )*
            $(
                pub fn $offset(&self) -> u32 {
                    self.intrinsics().$offset()
                }
            )*
        }
    };
}

realm_intrinsic_accessors! {
    cells {
        empty_object_shape: Shape,
        new_object_shape: Shape,
        iterator_result_object_shape: Shape,
        normal_function_prototype_shape: Shape,
        normal_function_shape: Shape,
        normal_constructor_function_shape: Shape,
        async_function_shape: Shape,
        generator_function_shape: Shape,
        async_generator_function_shape: Shape,
        native_function_shape: Shape,
        unmapped_arguments_object_shape: Shape,
        mapped_arguments_object_shape: Shape,
        regexp_builtin_exec_array_shape: Shape,
        throw_type_error_accessor: Accessor,
        array_prototype_values_function: FunctionObject,
        generator_prototype_next_function: FunctionObject,
        eval_function: FunctionObject,
        array_iterator_prototype: Object,
    }
    offsets {
        iterator_result_object_value_offset,
        iterator_result_object_done_offset,
        normal_function_prototype_constructor_offset,
        generator_function_length_offset,
        generator_function_name_offset,
        generator_function_prototype_property_offset,
        native_function_length_offset,
        native_function_name_offset,
        unmapped_arguments_object_length_offset,
        unmapped_arguments_object_well_known_symbol_iterator_offset,
        unmapped_arguments_object_callee_offset,
        mapped_arguments_object_length_offset,
        mapped_arguments_object_well_known_symbol_iterator_offset,
        mapped_arguments_object_callee_offset,
        regexp_builtin_exec_array_index_offset,
        regexp_builtin_exec_array_input_offset,
        regexp_builtin_exec_array_groups_offset,
    }
}

impl Realm {
    /// A realm without intrinsics, a global object or a global environment, which
    /// InitializeHostDefinedRealm goes on to create.
    pub fn create(vm: &Vm) -> Gc<Realm> {
        Self::allocate(vm, RealmStorage::default())
    }

    pub(crate) fn create_empty(vm: &Vm) -> Gc<Realm> {
        Self::allocate(
            vm,
            RealmStorage {
                empty: true,
                ..RealmStorage::default()
            },
        )
    }

    fn allocate(vm: &Vm, storage: RealmStorage) -> Gc<Realm> {
        vm.heap().allocate(|_| Realm {
            header: CellHeader::for_class(Self::CLASS),
            global_object: RecordedCell::new(None),
            global_declarative_environment: RecordedCell::new(None),
            global_environment: RecordedCell::new(None),
            intrinsics: RecordedCell::new(None),
            host_defined: ForeignCellSlot::empty(),
            array_iterator_next_watchpoint_set: RecordedCell::new(None),
            array_iterator_return_watchpoint_set: RecordedCell::new(None),
            random_number_generator_state: Cell::new([0; 2]),
            storage,
        })
    }

    /// The steps of Math.random: the next number of the realm's generator, which is seeded the first time it is used.
    /// Each realm has its own generator, so the numbers one realm draws tell nothing about those of another.
    pub fn random_number(&self) -> f64 {
        let mut generator = match self.random_number_generator_state.get() {
            [0, 0] => XorShift128PlusRNG::new(),
            state => XorShift128PlusRNG::from_state(state),
        };
        let number = generator.get();
        self.random_number_generator_state.set(generator.state());
        number
    }

    // 9.3.1 InitializeHostDefinedRealm ( ), https://tc39.es/ecma262/#sec-initializehostdefinedrealm
    pub fn initialize_host_defined_realm(
        vm: &Vm,
        create_global_object: Option<&dyn Fn(Gc<Realm>) -> Gc<Object>>,
        create_global_this_value: Option<&dyn Fn(Gc<Realm>) -> Gc<Object>>,
    ) -> ThrowCompletionOr<OwnedExecutionContext> {
        // 7. Let newContext be a new execution context.
        let new_context = OwnedExecutionContext::create(0, 0, 0);
        Self::initialize_host_defined_realm_in(
            vm,
            &new_context,
            create_global_object,
            create_global_this_value,
            SharedArrayBufferBinding::Exposed,
        )?;
        Ok(new_context)
    }

    /// InitializeHostDefinedRealm with `new_context`, a new execution context of the caller's, as its newContext. The
    /// context stays on the execution context stack, as the running execution context, until the caller pops it.
    #[allow(clippy::unnecessary_wraps, reason = "the operation can throw in the spec")]
    pub fn initialize_host_defined_realm_in(
        vm: &Vm,
        new_context: &ExecutionContext,
        create_global_object: Option<&dyn Fn(Gc<Realm>) -> Gc<Object>>,
        create_global_this_value: Option<&dyn Fn(Gc<Realm>) -> Gc<Object>>,
        shared_array_buffer: SharedArrayBufferBinding,
    ) -> ThrowCompletionOr<Gc<Realm>> {
        // 1. Let realm be a new Realm Record
        let realm = Realm::create(vm);

        // 2. Perform CreateIntrinsics(realm).
        Intrinsics::create(vm, realm);

        // FIXME: 3. Set realm.[[AgentSignifier]] to AgentSignifier().

        // NOTE: Done on step 1.
        // 4. Set realm.[[GlobalObject]] to undefined.
        // 5. Set realm.[[GlobalEnv]] to undefined.

        // FIXME: 6. Set realm.[[TemplateMap]] to a new empty List.

        // 7. Let newContext be a new execution context.
        // NOTE: The caller passes it in.

        // 8. Set the Function of newContext to null.
        new_context.function.set(None);

        // 9. Set the Realm of newContext to realm.
        new_context.set_realm(Some(realm));

        // 10. Set the ScriptOrModule of newContext to null.
        new_context.set_script_or_module(ScriptOrModule::Empty);

        // 11. Push newContext onto the execution context stack; newContext is now the running execution context.
        vm.push_execution_context(NonNull::from(new_context));

        // 12. If the host requires use of an exotic object to serve as realm's global object, then
        let global = if let Some(create_global_object) = create_global_object {
            // a. Let global be such an object created in a host-defined manner.
            create_global_object(realm)
        }
        // 13. Else,
        else {
            // a. Let global be OrdinaryObjectCreate(realm.[[Intrinsics]].[[%Object.prototype%]]).
            // NOTE: We allocate a proper GlobalObject directly as this plain object is
            //       turned into one via SetDefaultGlobalBindings in the spec.
            allocate_object(vm, |_| GlobalObject::new(vm, GlobalObject::CLASS, realm)).upcast()
        };

        // 14. If the host requires that the this binding in realm's global scope return an object other than the global object, then
        let this_value = if let Some(create_global_this_value) = create_global_this_value {
            // a. Let thisValue be such an object created in a host-defined manner.
            create_global_this_value(realm)
        }
        // 15. Else,
        else {
            // a. Let thisValue be global.
            global
        };

        // 16. Set realm.[[GlobalObject]] to global.
        realm.global_object.set(Some(global));

        // OPTIMIZATION: No other object has the properties of the global object, so it gets a shape of its own. The JIT
        //               only treats global variables that are never assigned as constants in an object with such a shape.
        global.start_with_dictionary_shape(vm);

        // 17. Set realm.[[GlobalEnv]] to NewGlobalEnvironment(global, thisValue).
        realm.set_global_environment(GlobalEnvironment::create(vm, global, this_value));

        // 18. Perform ? SetDefaultGlobalBindings(realm).
        set_default_global_bindings(vm, realm, shared_array_buffer);

        // 19. Create any host-defined global object properties on global.
        global.initialize(vm, realm);

        // 20. Return unused.
        Ok(realm)
    }

    /// Realm::create<T>(): allocates an object and runs its initialize(), which defines the properties of built-in
    /// objects.
    pub fn create_object<T: GcCell + Extends<Object>>(&self, vm: &Vm, build: impl FnOnce(&DeferGc<'_>) -> T) -> Gc<T> {
        let object = allocate_object(vm, build);
        object.upcast::<Object>().initialize(vm, self.as_gc());
        object
    }

    /// create_object() for a prototype object of the builtins.
    ///
    /// OPTIMIZATION: The object gets its properties in a dictionary shape and then the shape of a prototype, which
    ///               are two shapes where a transition for each property makes one for each. No other object has
    ///               either, so the functions of its methods are made when first used (see
    ///               Object::define_native_function()).
    pub fn create_prototype_object<T: GcCell + Extends<Object>>(
        &self,
        vm: &Vm,
        build: impl FnOnce(&DeferGc<'_>) -> T,
    ) -> Gc<T> {
        let object = allocate_object(vm, build);
        let base = object.upcast::<Object>();
        base.start_with_dictionary_shape(vm);
        base.initialize(vm, self.as_gc());
        base.convert_to_prototype_if_needed(vm);
        object
    }

    fn as_gc(&self) -> Gc<Realm> {
        Gc::from_ref(self)
    }

    pub fn intrinsics(&self) -> Gc<Intrinsics> {
        self.intrinsics.get().expect("the realm has its intrinsics")
    }

    pub fn set_intrinsics(&self, intrinsics: Gc<Intrinsics>) {
        self.assert_not_empty();
        assert!(self.intrinsics.get().is_none());
        self.intrinsics.set(Some(intrinsics));
    }

    pub fn global_object(&self) -> Gc<Object> {
        self.global_object.get().expect("the realm has a global object")
    }

    pub fn global_environment(&self) -> Gc<GlobalEnvironment> {
        self.global_environment
            .get()
            .expect("the realm has a global environment")
    }

    pub fn set_global_environment(&self, environment: Gc<GlobalEnvironment>) {
        self.assert_not_empty();
        self.global_environment.set(Some(environment));
        self.global_declarative_environment
            .set(Some(environment.declarative_record()));
    }

    /// [[HostDefined]]
    pub fn host_defined(&self) -> Option<NonNull<c_void>> {
        self.host_defined.get()
    }

    /// Sets [[HostDefined]] to null or a cell, which the realm keeps alive from then on.
    ///
    /// # Safety
    ///
    /// `host_defined` must be null or a live cell of the heap the realm is in.
    pub unsafe fn set_host_defined(&self, host_defined: Option<NonNull<c_void>>) {
        self.assert_not_empty();
        // SAFETY: Guaranteed by the caller.
        unsafe { self.host_defined.set(host_defined) };
    }

    /// The data of the realm that an embedder written in Rust set, if it is a cell of the embedder's type.
    pub fn embedder_data<T: EmbedderValue>(&self) -> Option<Gc<EmbedderCell<T>>> {
        let cell = self.storage.embedder_data.get()?;
        // SAFETY: The slot only holds what set_embedder_data() stores, which is a live cell of an embedder's type,
        //         and the realm keeps the cell alive.
        unsafe { T::CLASS.downcast(cell) }
    }

    /// Sets the data of the realm, a cell that the realm keeps alive from then on. A realm holds the data of one
    /// embedder.
    pub fn set_embedder_data<T: EmbedderValue>(&self, data: Gc<EmbedderCell<T>>) {
        self.assert_not_empty();
        // SAFETY: The cell is a live cell of the heap that the realm is in.
        unsafe { self.storage.embedder_data.set(Some(data.as_non_null().cast())) };
    }

    pub(crate) fn assert_not_empty(&self) {
        assert!(!self.storage.empty, "nothing may fill the empty realm");
    }

    pub fn global_declarative_environment(&self) -> Gc<DeclarativeEnvironment> {
        self.global_declarative_environment
            .get()
            .expect("the realm has a global environment")
    }

    pub fn string_prototype(&self, vm: &Vm) -> Gc<Object> {
        self.intrinsics().string_prototype(vm)
    }

    pub fn number_prototype(&self, vm: &Vm) -> Gc<Object> {
        self.intrinsics().number_prototype(vm)
    }

    pub fn boolean_prototype(&self, vm: &Vm) -> Gc<Object> {
        self.intrinsics().boolean_prototype(vm)
    }

    pub fn bigint_prototype(&self, vm: &Vm) -> Gc<Object> {
        self.intrinsics().bigint_prototype(vm)
    }

    pub fn symbol_prototype(&self, vm: &Vm) -> Gc<Object> {
        self.intrinsics().symbol_prototype(vm)
    }
}
