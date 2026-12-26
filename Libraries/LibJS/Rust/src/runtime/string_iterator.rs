/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16String;
use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::iterator::{BuiltinIteratorNext, BuiltinIteratorStep};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::realm::Realm;
use crate::runtime::string_prototype::code_point_at;
use crate::utf16::Utf16View;

/// The iterator String.prototype[@@iterator] returns, which steps through the code points of `string`. `position` is
/// the code unit offset of the next code point.
#[repr(C)]
#[derive(Trace)]
pub struct StringIterator {
    base: Object,
    string: Utf16String,
    position: Cell<usize>,
    done: Cell<bool>,
}

define_object_class!(StringIterator, extends: [Object], methods: {
    as_builtin_iterator_if_next_is_not_redefined: StringIterator::as_builtin_iterator_if_next_is_not_redefined,
    ..ORDINARY_OBJECT_METHODS
});

impl StringIterator {
    pub fn create(vm: &Vm, realm: Gc<Realm>, string: Utf16String) -> Gc<StringIterator> {
        realm.create_object(vm, |_| StringIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().string_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            string,
            position: Cell::new(0),
            done: Cell::new(false),
        })
    }

    fn as_builtin_iterator_if_next_is_not_redefined(_: &Object, next_method: Value) -> Option<BuiltinIteratorNext> {
        if next_method.is_function()
            && let Some(native_function) = next_method.as_function().as_native_function()
            && native_function.is_string_prototype_next_builtin()
        {
            return Some(|object, vm| {
                let mut done = false;
                let mut value = Value::UNDEFINED;
                object
                    .as_gc()
                    .downcast::<StringIterator>()
                    .expect("the builtin step of a string iterator is taken on a string iterator")
                    .next(vm, &mut done, &mut value)?;
                Ok(BuiltinIteratorStep::from_done_and_value(done, value))
            });
        }
        None
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the step of a builtin iterator can throw for other iterators"
    )]
    pub fn next(&self, vm: &Vm, done: &mut bool, value: &mut Value) -> ThrowCompletionOr<()> {
        let Some(step) = self.step(vm) else {
            *done = true;
            *value = Value::UNDEFINED;
            return Ok(());
        };
        *value = step;
        Ok(())
    }

    /// The string of the next code point, or None where the iterator is done or at the end of the string, which makes
    /// it done. JIT code steps iterators with this too.
    pub fn step(&self, vm: &Vm) -> Option<Value> {
        let string = Utf16View::of_string(&self.string);
        let position = self.position.get();
        if self.done.get() {
            return None;
        }
        if position == string.length_in_code_units() {
            self.done.set(true);
            return None;
        }

        let code_unit_count = code_point_at(string, position).code_unit_count;
        self.position.set(position + code_unit_count);
        let code_point = string.substring_view(position, code_unit_count);

        Some(Value::from_string(PrimitiveString::create_from_utf16_view(
            vm, code_point,
        )))
    }
}
