/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::ops::Deref;

use ak::Utf16String;
use libgc_api::Trace;

use crate::gc::class::{GcCell, cast_ref, define_cell};
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::function_object::FUNCTION_LENGTH_AND_NAME_SLOTS;
use crate::layout::member::{Member, RecordedCell};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::{FUNCTION_OBJECT_METHODS, FunctionObject};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ObjectMethods, StackFrameInfo, allocate_object};
use crate::runtime::realm::Realm;
use crate::runtime::value_storage;

#[repr(C)]
#[derive(Trace)]
pub struct BoundFunction {
    base: FunctionObject,
    /// OPTIMIZATION: The named properties of bound functions are "length" and "name".
    #[gc(untraced = "the object traces its inline named storage")]
    inline_named_storage: [Cell<Value>; FUNCTION_LENGTH_AND_NAME_SLOTS],
    bound_target_function: Member<FunctionObject>, // [[BoundTargetFunction]]
    bound_this: RecordedCell<Value>,               // [[BoundThis]]
    bound_arguments: BoundArguments,               // [[BoundArguments]]
}

// NB: The bound arguments are in value storage, so the sweep frees dead bound functions without reading them.
const _: () = assert!(!core::mem::needs_drop::<BoundFunction>());

/// The bound arguments of a bound function, which never change once they are set: `count` values in value storage, or
/// none and a null pointer.
struct BoundArguments {
    values: Cell<*mut Value>,
    count: Cell<u32>,
}

// SAFETY: Visits every bound argument, and the cell they are in.
unsafe impl Trace for BoundArguments {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let values = self.values.get();
        if values.is_null() {
            return;
        }
        // SAFETY: The storage holds `count` values, which nothing changes once they are set.
        visitor.visit_values(unsafe { ak::slice_from_raw_parts(values, self.count.get() as usize) });
        // SAFETY: The values are storage that value_storage::allocate() returned.
        let storage = unsafe { value_storage::cell(values) };
        visitor.visit_interior_pointer(&self.values, storage);
    }

    // NB: BoundFunction::create() records the only store.
    fn edge_stores() -> EdgeStores {
        EdgeStores::Recorded
    }
}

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

impl Deref for BoundFunction {
    type Target = FunctionObject;

    fn deref(&self) -> &FunctionObject {
        &self.base
    }
}

/// The bound function an internal method of a bound function was called on.
fn as_bound_function(object: &Object) -> &BoundFunction {
    cast_ref(object)
}

impl Object {
    pub fn is_bound_function(&self) -> bool {
        self.is::<BoundFunction>()
    }
}

/// Whether a bound function was created with the premade shape of Intrinsics::bound_function_shape(), whose "length"
/// and "name" properties Function.prototype.bind fills in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LengthAndNameSlots {
    Premade,
    Absent,
}

/// The offset of "length" in the shape of Intrinsics::bound_function_shape().
pub const BOUND_FUNCTION_LENGTH_OFFSET: u32 = 0;

/// The offset of "name" in the shape of Intrinsics::bound_function_shape().
pub const BOUND_FUNCTION_NAME_OFFSET: u32 = 1;

impl BoundFunction {
    pub(crate) const TARGET_OFFSET: usize = core::mem::offset_of!(Self, bound_target_function);
    pub(crate) const THIS_OFFSET: usize = core::mem::offset_of!(Self, bound_this);
    pub(crate) const ARGUMENT_COUNT_OFFSET: usize = core::mem::offset_of!(Self, bound_arguments.count);

    // 10.4.1.3 BoundFunctionCreate ( targetFunction, boundThis, boundArgs ), https://tc39.es/ecma262/#sec-boundfunctioncreate
    // OPTIMIZATION: Function.prototype.bind, the only caller, goes on to define "length" and "name" on the new function.
    //               When its prototype is %Function.prototype%, it is created with a premade shape that has both
    //               properties already, holding undefined until the caller writes them, which nothing can observe
    //               before then.
    // NB: Where [[GetPrototypeOf]] of targetFunction may run other code and `may_run_code` is false, returns `None`
    //     instead, having done nothing.
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        target_function: Gc<FunctionObject>,
        bound_this: Value,
        bound_arguments: &[Value],
        may_run_code: bool,
    ) -> ThrowCompletionOr<Option<(Gc<BoundFunction>, LengthAndNameSlots)>> {
        // 1. Let proto be ? targetFunction.[[GetPrototypeOf]]().
        if !may_run_code && !target_function.has_ordinary_get_prototype_of() {
            return Ok(None);
        }
        let prototype = target_function.internal_get_prototype_of(vm)?;

        let length_and_name_slots = if prototype == Some(realm.function_prototype()) {
            LengthAndNameSlots::Premade
        } else {
            LengthAndNameSlots::Absent
        };
        let base = match length_and_name_slots {
            LengthAndNameSlots::Premade => FunctionObject::new_with_shape(
                Self::CLASS,
                realm.intrinsics().bound_function_shape(vm),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            LengthAndNameSlots::Absent => FunctionObject::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                prototype,
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        };

        // 2. Let internalSlotsList be the list-concatenation of « [[Prototype]], [[Extensible]] » and the internal slots listed in Table 34.
        // 3. Let obj be MakeBasicObject(internalSlotsList).
        // 4. Set obj.[[Prototype]] to proto.
        // 5. Set obj.[[Call]] as described in 10.4.1.1.
        // 6. If IsConstructor(targetFunction) is true, then
        //    a. Set obj.[[Construct]] as described in 10.4.1.2.
        // 7. Set obj.[[BoundTargetFunction]] to targetFunction.
        // 8. Set obj.[[BoundThis]] to boundThis.
        // 9. Set obj.[[BoundArguments]] to boundArgs.
        base.inline_named_capacity.set(FUNCTION_LENGTH_AND_NAME_SLOTS as u8);
        let object = allocate_object(vm, |_| BoundFunction {
            base,
            inline_named_storage: [const { Cell::new(Value::UNDEFINED) }; FUNCTION_LENGTH_AND_NAME_SLOTS],
            bound_target_function: Member::new(target_function),
            bound_this: RecordedCell::new(bound_this),
            bound_arguments: BoundArguments {
                values: Cell::new(core::ptr::null_mut()),
                count: Cell::new(0),
            },
        });
        // NB: The caller keeps the bound arguments alive until the function holds them, and allocating value storage
        //     never collects garbage.
        if !bound_arguments.is_empty() {
            let count = u32::try_from(bound_arguments.len()).expect("the bound argument count fits in u32");
            let values = value_storage::allocate(vm.heap(), count, Value::UNDEFINED);
            // SAFETY: The new storage has room for `count` values, and is other memory than the arguments.
            unsafe { core::ptr::copy_nonoverlapping(bound_arguments.as_ptr(), values, bound_arguments.len()) };
            // NB: Allocating the function can collect garbage once it is in the heap, which leaves it old.
            // SAFETY: The function is live and of the heap of this thread.
            unsafe { libgc_api::member::remember(&raw const object.bound_arguments) };
            object.bound_arguments.values.set(values);
            object.bound_arguments.count.set(count);
        }

        // 10. Return obj.
        Ok(Some((object, length_and_name_slots)))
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
        self.bound_arguments().len()
    }

    pub fn bound_argument(&self, index: usize) -> Value {
        self.bound_arguments()[index]
    }

    pub fn bound_arguments(&self) -> &[Value] {
        let values = self.bound_arguments.values.get();
        if values.is_null() {
            return &[];
        }
        // SAFETY: The storage holds `count` values, which nothing changes once they are set, and lives as long as the
        //         function.
        unsafe { ak::slice_from_raw_parts(values, self.bound_arguments.count.get() as usize) }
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
