/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16String;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::FUNCTION_LENGTH_AND_NAME_SLOTS;
use crate::layout::member::{Member, RecordedCell, ValueStorageSlot};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::{FUNCTION_OBJECT_METHODS, FunctionObject};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ObjectMethods, StackFrameInfo, allocate_object};
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::snapshot::RealmLoader;

#[repr(C)]
#[derive(Trace)]
pub struct BoundFunction {
    base: FunctionObject,
    /// OPTIMIZATION: The named properties of bound functions are "length" and "name".
    #[gc(untraced = "the object traces its inline named storage")]
    inline_named_storage: [Cell<Value>; FUNCTION_LENGTH_AND_NAME_SLOTS],
    bound_target_function: Member<FunctionObject>, // [[BoundTargetFunction]]
    // [[BoundArguments]], which never change once they are set: this many values, in `bound_argument_storage`, or in
    // `single_bound_argument` if there is only one.
    bound_argument_count: Cell<u32>,
    bound_this: RecordedCell<Value>, // [[BoundThis]]
    /// OPTIMIZATION: Most functions with bound arguments have one, which needs no storage of its own.
    single_bound_argument: RecordedCell<Value>,
    bound_argument_storage: ValueStorageSlot,
}

// NB: Several bound arguments are in value storage, so the sweep frees dead bound functions without reading them.
const _: () = assert!(!core::mem::needs_drop::<BoundFunction>());
const _: () = assert!(size_of::<BoundFunction>() == 80);

pub static BOUND_FUNCTION_METHODS: ObjectMethods = ObjectMethods {
    internal_call: Some(BoundFunction::internal_call),
    internal_construct: Some(BoundFunction::internal_construct),
    is_strict_mode: |object| as_bound_function(object).innermost_target().is_strict_mode(),
    has_constructor: |object| as_bound_function(object).innermost_target().has_constructor(),
    get_stack_frame_info: BoundFunction::get_stack_frame_info,
    name_for_call_stack: |object| as_bound_function(object).name_for_call_stack(),
    ..FUNCTION_OBJECT_METHODS
};

define_cell!(BoundFunction, Object, extends: [FunctionObject, Object], methods: BOUND_FUNCTION_METHODS);

/// The bound function an internal method of a bound function was called on.
fn as_bound_function(object: &Object) -> &BoundFunction {
    cast_ref(object)
}

impl Object {
    pub fn is_bound_function(&self) -> bool {
        self.is::<BoundFunction>()
    }
}

impl BoundFunction {
    pub(crate) const TARGET_OFFSET: usize = core::mem::offset_of!(Self, bound_target_function);
    pub(crate) const THIS_OFFSET: usize = core::mem::offset_of!(Self, bound_this);
    pub(crate) const ARGUMENT_COUNT_OFFSET: usize = core::mem::offset_of!(Self, bound_argument_count);

    // 10.4.1.3 BoundFunctionCreate ( targetFunction, boundThis, boundArgs ), https://tc39.es/ecma262/#sec-boundfunctioncreate
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        target_function: Gc<FunctionObject>,
        bound_this: Value,
        bound_arguments: &[Value],
    ) -> ThrowCompletionOr<Gc<BoundFunction>> {
        // 1. Let proto be ? targetFunction.[[GetPrototypeOf]]().
        let prototype = target_function.internal_get_prototype_of(vm)?;

        // 2. Let internalSlotsList be the list-concatenation of « [[Prototype]], [[Extensible]] » and the internal slots listed in Table 34.
        // 3. Let obj be MakeBasicObject(internalSlotsList).
        // 4. Set obj.[[Prototype]] to proto.
        // 5. Set obj.[[Call]] as described in 10.4.1.1.
        // 6. If IsConstructor(targetFunction) is true, then
        //    a. Set obj.[[Construct]] as described in 10.4.1.2.
        // 7. Set obj.[[BoundTargetFunction]] to targetFunction.
        // 8. Set obj.[[BoundThis]] to boundThis.
        // 9. Set obj.[[BoundArguments]] to boundArgs.
        let base = FunctionObject::new_with_prototype(
            vm,
            Self::CLASS,
            realm,
            prototype,
            MayInterfereWithIndexedPropertyAccess::No,
        );

        // 10. Return obj.
        Ok(Self::allocate(vm, base, target_function, bound_this, bound_arguments))
    }

    /// The bound function after SetFunctionLength and SetFunctionName gave it `length` and `name`, with a shape of
    /// Intrinsics::bound_function_shape().
    pub fn create_with_length_and_name(
        vm: &Vm,
        shape: Gc<Shape>,
        target_function: Gc<FunctionObject>,
        bound_this: Value,
        bound_arguments: &[Value],
        length: Value,
        name: Value,
    ) -> Gc<BoundFunction> {
        let base = FunctionObject::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        let function = Self::allocate(vm, base, target_function, bound_this, bound_arguments);
        function.initialize_direct_values(&[length, name]);
        function
    }

    #[inline(always)]
    fn allocate(
        vm: &Vm,
        base: FunctionObject,
        target_function: Gc<FunctionObject>,
        bound_this: Value,
        bound_arguments: &[Value],
    ) -> Gc<BoundFunction> {
        base.inline_named_capacity.set(FUNCTION_LENGTH_AND_NAME_SLOTS as u8);
        let argument_count = u32::try_from(bound_arguments.len()).expect("the bound argument count fits in u32");
        let object = allocate_object(vm, move |_| BoundFunction {
            base,
            inline_named_storage: [const { Cell::new(Value::UNDEFINED) }; FUNCTION_LENGTH_AND_NAME_SLOTS],
            bound_target_function: Member::new(target_function),
            bound_this: RecordedCell::new(bound_this),
            bound_argument_count: Cell::new(argument_count),
            single_bound_argument: RecordedCell::new(Self::single_argument(bound_arguments)),
            bound_argument_storage: ValueStorageSlot::null(),
        });
        object.store_several_arguments(vm, bound_arguments);
        object
    }

    #[inline(always)]
    fn single_argument(bound_arguments: &[Value]) -> Value {
        match bound_arguments {
            &[argument] => argument,
            _ => Value::UNDEFINED,
        }
    }

    #[inline(always)]
    fn store_several_arguments(&self, vm: &Vm, bound_arguments: &[Value]) {
        // NB: The caller keeps the bound arguments alive until the function holds them, and allocating value storage
        //     never collects garbage.
        let count = self.bound_argument_count.get();
        if count > 1 {
            let values = self.bound_argument_storage.allocate(vm.heap(), count, Value::UNDEFINED);
            // SAFETY: The new storage has room for the arguments, and is other memory than them.
            unsafe { core::ptr::copy_nonoverlapping(bound_arguments.as_ptr(), values, bound_arguments.len()) };
        }
    }

    pub fn bound_target_function(&self) -> Gc<FunctionObject> {
        self.bound_target_function.get()
    }

    /// The first target down the chain of bound functions that is not itself a bound function. A chain can be longer
    /// than the native stack allows recursing through.
    fn innermost_target(&self) -> Gc<FunctionObject> {
        let mut target = self.bound_target_function();
        while let Some(bound_target) = target.downcast::<BoundFunction>() {
            target = bound_target.bound_target_function();
        }
        target
    }

    pub fn bound_this(&self) -> Value {
        self.bound_this.get()
    }

    pub fn bound_arguments_count(&self) -> usize {
        self.bound_argument_count.get() as usize
    }

    pub fn bound_argument(&self, index: usize) -> Value {
        self.bound_arguments()[index]
    }

    pub fn bound_arguments(&self) -> &[Value] {
        let count = self.bound_argument_count.get() as usize;
        let values = if count > 1 {
            self.bound_argument_storage.get().cast_const()
        } else {
            self.single_bound_argument.as_ptr()
        };
        // SAFETY: Both hold `count` values, which nothing changes once they are set, and live as long as the function.
        unsafe { ak::slice_from_raw_parts(values, count) }
    }

    /// args is the list-concatenation of boundArgs and argumentsList, made in place in the callee's frame, whose
    /// argument slots have room for both.
    fn prepend_bound_arguments(&self, callee_context: &ExecutionContext) {
        let bound_arguments = self.bound_arguments();
        let argument_values = callee_context.arguments();
        let argument_count = argument_values.len();
        let mut index = argument_count;
        while index > bound_arguments.len() {
            index -= 1;
            argument_values[index].set(argument_values[index - bound_arguments.len()].get());
        }
        for (argument, bound_argument) in argument_values.iter().zip(bound_arguments) {
            argument.set(*bound_argument);
        }

        callee_context.passed_argument_count.set(
            callee_context.passed_argument_count.get()
                + u32::try_from(bound_arguments.len()).expect("the bound argument count fits in u32"),
        );
    }

    // 10.4.1.1 [[Call]] ( thisArgument, argumentsList ), https://tc39.es/ecma262/#sec-bound-function-exotic-objects-call-thisargument-argumentslist
    fn internal_call(
        object: &Object,
        vm: &Vm,
        callee_context: &ExecutionContext,
        _this_argument: Value,
    ) -> ThrowCompletionOr<Value> {
        let function = as_bound_function(object);

        // 1. Let target be F.[[BoundTargetFunction]].
        let mut target = function.bound_target_function();

        // 2. Let boundThis be F.[[BoundThis]].
        let mut bound_this = function.bound_this();

        // 3. Let boundArgs be F.[[BoundArguments]].
        // 4. Let args be the list-concatenation of boundArgs and argumentsList.
        function.prepend_bound_arguments(callee_context);

        // OPTIMIZATION: [[Call]] of a bound target repeats steps 1-4 for it, so they are repeated here instead of
        //               recursing, which would run a long chain of bound functions out of native stack.
        while let Some(bound_target) = target.downcast::<BoundFunction>() {
            target = bound_target.bound_target_function();
            bound_this = bound_target.bound_this();
            bound_target.prepend_bound_arguments(callee_context);
        }

        // 5. Return ? Call(target, boundThis, args).
        let internal_call = target
            .internal_call_method()
            .expect("the target of a bound function is callable");
        internal_call(&target, vm, callee_context, bound_this)
    }

    // 10.4.1.2 [[Construct]] ( argumentsList, newTarget ), https://tc39.es/ecma262/#sec-bound-function-exotic-objects-construct-argumentslist-newtarget
    fn internal_construct(
        object: &Object,
        vm: &Vm,
        callee_context: &ExecutionContext,
        new_target: Gc<FunctionObject>,
    ) -> ThrowCompletionOr<Gc<Object>> {
        let function = as_bound_function(object);

        // 1. Let target be F.[[BoundTargetFunction]].
        let mut target = function.bound_target_function();

        // 2. Assert: IsConstructor(target) is true.
        assert!(Value::from_object(target).is_constructor());

        // 3. Let boundArgs be F.[[BoundArguments]].
        // 4. Let args be the list-concatenation of boundArgs and argumentsList.
        function.prepend_bound_arguments(callee_context);

        // 5. If SameValue(F, newTarget) is true, set newTarget to target.
        let mut final_new_target = new_target;
        if function.as_function_object_gc() == new_target {
            final_new_target = target;
        }

        // OPTIMIZATION: [[Construct]] of a bound target repeats steps 1-5 for it, so they are repeated here instead of
        //               recursing, which would run a long chain of bound functions out of native stack.
        while let Some(bound_target) = target.downcast::<BoundFunction>() {
            let next_target = bound_target.bound_target_function();
            bound_target.prepend_bound_arguments(callee_context);
            if final_new_target == target {
                final_new_target = next_target;
            }
            target = next_target;
        }

        // 6. Return ? Construct(target, args, newTarget).
        let internal_construct = target
            .internal_construct_method()
            .expect("the target of a bound constructor is a constructor");
        internal_construct(&target, vm, callee_context, final_new_target)
    }

    fn get_stack_frame_info(object: &Object, vm: &Vm, stack_frame_info: &mut StackFrameInfo) -> ThrowCompletionOr<()> {
        let function = as_bound_function(object);
        let mut target = function.bound_target_function();
        let mut bound_arguments_count = function.bound_arguments_count();
        while let Some(bound_target) = target.downcast::<BoundFunction>() {
            bound_arguments_count += bound_target.bound_arguments_count();
            target = bound_target.bound_target_function();
        }
        target.get_stack_frame_info(vm, stack_frame_info)?;
        stack_frame_info.argument_count +=
            u32::try_from(bound_arguments_count).expect("the bound argument count fits in u32");
        Ok(())
    }

    pub fn name_for_call_stack(&self) -> Utf16String {
        self.innermost_target().name_for_call_stack()
    }
}

// SAFETY: read_state() gives every field but the base a value, and that one does so itself.
unsafe impl Snapshot for BoundFunction {
    const KIND: &'static str = "BoundFunction";

    fn fields(fields: &mut Vec<Field>) {
        FunctionObject::fields(fields);
        fields.push(Field::new("[[BoundTargetFunction]]", Wire::Reference));
        fields.push(Field::new("[[BoundThis]]", Value::wire()));
        fields.push(Field::new("[[BoundArguments]]", Wire::list(Value::wire())));
    }

    fn write_state(&self, writer: &mut Writer<'_>) {
        let Self {
            base,
            inline_named_storage: _,
            bound_target_function,
            bound_this,
            bound_argument_count: _,
            single_bound_argument: _,
            bound_argument_storage: _,
        } = self;
        base.write_state(writer);
        writer.enter_field("[[BoundTargetFunction]]");
        bound_target_function.write(writer);
        writer.enter_field("[[BoundThis]]");
        bound_this.write(writer);
        writer.enter_field("[[BoundArguments]]");
        let arguments = self.bound_arguments();
        writer.write_unsigned(arguments.len() as u64);
        arguments.iter().for_each(|argument| argument.write(writer));
    }

    unsafe fn read_state(this: *mut Self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        // SAFETY: The caller passes storage of a BoundFunction, whose base make_object() made.
        unsafe { FunctionObject::read_state(&raw mut (*this).base, loader) }?;
        let (target_function, bound_this) = (Member::read(loader)?, RecordedCell::read(loader)?);
        let arguments: Vec<Value> = Vec::read(loader)?;
        let context = RealmLoader::of(loader);
        let arguments = context.defer_gc.cover(arguments);
        let argument_count = u32::try_from(arguments.len());
        let argument_count = argument_count.map_err(|_| Refusal::damaged("a function has too many bound arguments"))?;
        // SAFETY: As above. The fields own nothing yet.
        let function = unsafe {
            (&raw mut (*this).inline_named_storage).write([const { Cell::new(Value::UNDEFINED) }; _]);
            (&raw mut (*this).bound_target_function).write(target_function);
            (&raw mut (*this).bound_this).write(bound_this);
            (&raw mut (*this).bound_argument_count).write(Cell::new(argument_count));
            (&raw mut (*this).single_bound_argument).write(RecordedCell::new(Self::single_argument(&arguments)));
            (&raw mut (*this).bound_argument_storage).write(ValueStorageSlot::null());
            &*this
        };
        function.store_several_arguments(context.vm, &arguments);
        Ok(())
    }

    fn after_load(&self, loader: &mut Loader<'_>) -> Result<(), Refusal> {
        RealmLoader::of(loader).innermost_object(self.bound_target_function().upcast())?;
        Ok(())
    }
}
