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
use crate::runtime::realm_watchpoints::WatchedCondition;
use crate::runtime::shape::Shape;
use crate::runtime::weak_map::WeakMap;

/// Whether to install the global property for %SharedArrayBuffer%. The intrinsic itself is always available.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SharedArrayBufferBinding {
    Exposed,
    Hidden,
}

/// Who gives the global object of a new realm the properties that SetDefaultGlobalBindings defines.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DefaultGlobalBindings {
    /// The creation of the realm does, all of them.
    DefinedWithRealm,
    /// The embedder does before any script runs in the realm, with a table that global_property_table!() makes. The
    /// global object then gets all of its properties at once.
    LeftToEmbedder(SharedArrayBufferBinding),
}

/// The parts of a realm the interpreter does not read.
#[derive(Default)]
pub struct RealmStorage {
    /// The cell that an embedder written in Rust keeps its data of the realm in, next to [[HostDefined]], which an
    /// embedder written in C++ sets.
    embedder_data: ForeignCellSlot,
    /// Whether the global object has no SharedArrayBuffer (see SharedArrayBufferBinding).
    hides_shared_array_buffer: Cell<bool>,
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
    pub(crate) default_array_prototype_chain: WatchedCondition,
    /// Whether ToPrimitive of a String object that inherits from %String.prototype% gives its [[StringData]] (see
    /// `runtime::realm_watchpoints`).
    pub(crate) string_objects_convert_to_their_string_data: WatchedCondition,
    /// Whether strings are iterated with the builtin String iterators (see `runtime::realm_watchpoints`).
    pub(crate) string_iteration: WatchedCondition,
    /// Whether String iterators have no `return` method (see `runtime::realm_watchpoints`).
    pub(crate) string_iterator_return: WatchedCondition,
    /// Whether Maps and Map iterators are iterated with the builtin Map iterators (see `runtime::realm_watchpoints`).
    pub(crate) map_iteration: WatchedCondition,
    /// Whether Sets and Set iterators are iterated with the builtin Set iterators (see `runtime::realm_watchpoints`).
    pub(crate) set_iteration: WatchedCondition,
    /// Whether array iterators are iterated as themselves (see `runtime::realm_watchpoints`).
    pub(crate) array_iterator_iteration: WatchedCondition,
    /// The builtin `next` of %ArrayIteratorPrototype%, which array iterators have while the realm's
    /// `array_iterator_next_watchpoint_set` is valid (see `runtime::realm_watchpoints`).
    pub(crate) array_iterator_builtin_next: RecordedCell<Option<Gc<FunctionObject>>>,
    /// The stack strings that the stack getter built for objects of the realm whose error data the objects of several
    /// realms share, keyed weakly by the object. The stack getter creates the map on the first such read (see
    /// `ErrorData::cached_string()`).
    pub(crate) stack_strings_of_objects_with_shared_error_data: RecordedCell<Option<Gc<WeakMap>>>,
    /// Whether this is the VM's empty realm, which nothing may fill (see `Vm::empty_realm()`).
    empty: bool,
    /// The embedder gives realms whose scripts share no objects different groups, see `Realm::is_isolated_from()`.
    isolation_group: Cell<u64>,
}

define_cell!(Realm, Other);

// SAFETY: These are all the cells a realm holds.
// NB: Every field is visited in place, so that a collection that moves a cell rewrites it where JIT code reads it.
libgc_api::trace_fields!(unsafe Realm {
    intrinsics,
    global_object,
    global_environment,
    global_declarative_environment,
    string_prototype,
    host_defined,
    array_iterator_next_watchpoint_set,
    array_iterator_return_watchpoint_set,
    storage;
    untraced: header,
    random_number_generator_state,
});

// SAFETY: Whether the realm is empty, whether it hides SharedArrayBuffer, and its isolation group are no cells.
libgc_api::trace_fields!(unsafe RealmStorage {
    embedder_data,
    regexp_primordial_properties,
    array_species,
    promise_species,
    promise_then,
    array_iterator_method,
    array_prototypes_without_is_concat_spreadable,
    string_objects_convert_to_their_string_data,
    string_iteration,
    string_iterator_return,
    map_iteration,
    set_iteration,
    array_iterator_iteration,
    array_iterator_builtin_next,
    default_array_prototype_chain,
    stack_strings_of_objects_with_shared_error_data;
    untraced: empty, hides_shared_array_buffer, isolation_group,
});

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
        generator_prototype_next_function: FunctionObject,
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
            string_prototype: RecordedCell::new(None),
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
            DefaultGlobalBindings::DefinedWithRealm,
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
        default_global_bindings: DefaultGlobalBindings,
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

        // 17. Set realm.[[GlobalEnv]] to NewGlobalEnvironment(global, thisValue).
        realm.set_global_environment(GlobalEnvironment::create(vm, global, this_value));

        // 18. Perform ? SetDefaultGlobalBindings(realm).
        match default_global_bindings {
            DefaultGlobalBindings::DefinedWithRealm => set_default_global_bindings(vm, realm),
            // NB: The embedder performs it, see DefaultGlobalBindings.
            DefaultGlobalBindings::LeftToEmbedder(shared_array_buffer) => {
                let hides_shared_array_buffer = shared_array_buffer == SharedArrayBufferBinding::Hidden;
                realm.storage.hides_shared_array_buffer.set(hides_shared_array_buffer);
            }
        }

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

    fn as_gc(&self) -> Gc<Realm> {
        Gc::from_ref(self)
    }

    /// Whether the global object has the SharedArrayBuffer constructor.
    pub fn exposes_shared_array_buffer(&self) -> bool {
        !self.storage.hides_shared_array_buffer.get()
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

    /// Puts the realm in an isolation group. Every realm starts out in group 0.
    pub fn set_isolation_group(&self, group: u64) {
        self.storage.isolation_group.set(group);
    }

    /// Whether the scripts of the two realms share no objects, which the embedder decides.
    pub fn is_isolated_from(&self, other: Gc<Realm>) -> bool {
        self.storage.isolation_group.get() != other.storage.isolation_group.get()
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
        self.string_prototype.get().unwrap_or_else(|| {
            let prototype = self.intrinsics().string_prototype(vm);
            self.string_prototype.set(Some(prototype));
            prototype
        })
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
