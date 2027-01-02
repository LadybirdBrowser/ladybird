/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the JavaScript of the engine itself can say that other code cannot: abstract operations that it calls by name,
//! and constants.

use crate::ast::Name;
use crate::bytecode::constant::AbstractOperationKind;
use crate::bytecode::constant::WellKnownSymbolKind;
use crate::bytecode::executable_data::ConstantValue;
use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;
use crate::utf16::Utf16View;

use super::context::Generator;

#[derive(Clone, Copy, Debug)]
pub enum BuiltinOperation {
    IsCallable,
    IsConstructor,
    IterateDirect,
    IteratorCloseAndThrow,
    ToBoolean,
    ToObject,
    ToLength,
    ToPrimitiveWithStringHint,
    RequireObjectCoercible,
    ThrowIfNotObject,
    ThrowNotAFunction,
    ArgumentCount,
    ThrowTypeError,
    NewTypeError,
    NewObjectWithNoPrototype,
    NewArrayWithLength,
    CreateAsyncFromSyncIterator,
    CreateDataPropertyOrThrow,
    Call,
    Intrinsic(AbstractOperationKind),
}

impl BuiltinOperation {
    pub(super) fn from_name(name: Utf16View<'_>) -> Option<Self> {
        use AbstractOperationKind::*;
        use BuiltinOperation::*;

        const OPERATIONS: &[(&[u16], BuiltinOperation)] = &[
            (utf16!("IsCallable"), IsCallable),
            (utf16!("IsConstructor"), IsConstructor),
            (utf16!("IterateDirect"), IterateDirect),
            (utf16!("IteratorCloseAndThrow"), IteratorCloseAndThrow),
            (utf16!("ToBoolean"), ToBoolean),
            (utf16!("ToObject"), ToObject),
            (utf16!("ToLength"), ToLength),
            (utf16!("ToPrimitiveWithStringHint"), ToPrimitiveWithStringHint),
            (utf16!("RequireObjectCoercible"), RequireObjectCoercible),
            (utf16!("ThrowIfNotObject"), ThrowIfNotObject),
            (utf16!("ThrowNotAFunction"), ThrowNotAFunction),
            (utf16!("ArgumentCount"), ArgumentCount),
            (utf16!("ThrowTypeError"), ThrowTypeError),
            (utf16!("NewTypeError"), NewTypeError),
            (utf16!("NewObjectWithNoPrototype"), NewObjectWithNoPrototype),
            (utf16!("NewArrayWithLength"), NewArrayWithLength),
            (utf16!("CreateAsyncFromSyncIterator"), CreateAsyncFromSyncIterator),
            (utf16!("CreateDataPropertyOrThrow"), CreateDataPropertyOrThrow),
            (utf16!("Call"), Call),
            (utf16!("ArraySpeciesCreate"), Intrinsic(ArraySpeciesCreate)),
            (utf16!("IsArray"), Intrinsic(IsArray)),
            (utf16!("AsyncIteratorClose"), Intrinsic(AsyncIteratorClose)),
            (
                utf16!("CloseArrayIteratorAndThrow"),
                Intrinsic(CloseArrayIteratorAndThrow),
            ),
            (utf16!("CopyPackedArray"), Intrinsic(CopyPackedArray)),
            (utf16!("GetMethod"), Intrinsic(GetMethod)),
            (utf16!("GetIteratorDirect"), Intrinsic(GetIteratorDirect)),
            (utf16!("GetIteratorFromMethod"), Intrinsic(GetIteratorFromMethod)),
            (utf16!("IteratorComplete"), Intrinsic(IteratorComplete)),
            (utf16!("TypedArraySpeciesCreate"), Intrinsic(TypedArraySpeciesCreate)),
            (utf16!("ValidateTypedArray"), Intrinsic(ValidateTypedArray)),
        ];
        OPERATIONS
            .iter()
            .find_map(|&(text, operation)| (name == text).then_some(operation))
    }
}

impl Generator<'_> {
    /// The text of the string constant `operand`, which an error of the engine gets as its message.
    fn intern_message(&mut self, operand: Operand) -> StringTableIndex {
        let Some(ConstantValue::String(text)) = self.context.constants.get(operand) else {
            panic!("the message of a builtin error is a string literal");
        };
        let text = text.clone();
        self.intern_string_text(Utf16View::of_string(&text))
    }

    pub(super) fn emit_builtin_operation(&mut self, operation: BuiltinOperation, arguments: &[Operand], dst: Operand) {
        use BuiltinOperation::*;
        match (operation, arguments) {
            (IsCallable, [value]) => self.put_with_destination(op::IsCallable { dst, value: *value }),
            (IsConstructor, [value]) => self.put_with_destination(op::IsConstructor { dst, value: *value }),
            (ToBoolean, [value]) => self.put_with_destination(op::ToBoolean { dst, value: *value }),
            (ToObject, [value]) => self.put_with_destination(op::ToObject { dst, value: *value }),
            (ToLength, [value]) => self.put_with_destination(op::ToLength { dst, value: *value }),
            (ToPrimitiveWithStringHint, [value]) => {
                self.put_with_destination(op::ToPrimitiveWithStringHint { dst, value: *value });
            }
            (RequireObjectCoercible, [src]) => self.put(op::ThrowIfNullish { src: *src }),
            (ThrowIfNotObject, [src]) => self.put(op::ThrowIfNotObject { src: *src }),
            (ThrowNotAFunction, [src]) => self.put(op::ThrowNotAFunction { src: *src }),
            (IteratorCloseAndThrow, [iterator, error]) => {
                let cache = self.next_property_lookup_cache();
                let undefined = self.context.constants.add_undefined();
                self.put(op::IteratorClose {
                    iterator_object: *iterator,
                    iterator_next: undefined,
                    exception: Some(*error),
                    cache,
                });
                self.put(op::Throw { src: *error });
            }
            (ArgumentCount, []) => self.put_with_destination(op::GetArgumentCount { dst }),
            (ThrowTypeError, [message]) => {
                let error_string = self.intern_message(*message);
                self.put(op::NewTypeError { dst, error_string });
                self.put(op::Throw { src: dst });
            }
            (NewTypeError, [message]) => {
                let error_string = self.intern_message(*message);
                self.put_with_destination(op::NewTypeError { dst, error_string });
            }
            (NewObjectWithNoPrototype, []) => self.put_with_destination(op::NewObjectWithNoPrototype { dst }),
            (NewArrayWithLength, [array_length]) => self.put_with_destination(op::NewArrayWithLength {
                dst,
                array_length: *array_length,
            }),
            (CreateAsyncFromSyncIterator, [iterator, next_method, done]) => {
                self.put_with_destination(op::CreateAsyncFromSyncIterator {
                    dst,
                    iterator: *iterator,
                    next_method: *next_method,
                    done: *done,
                });
            }
            (CreateDataPropertyOrThrow, [object, property, value]) => {
                self.put(op::CreateDataPropertyOrThrow {
                    object: *object,
                    property: *property,
                    value: *value,
                });
            }
            (Call, [callee, this_value, rest @ ..]) => {
                self.put_call(dst, *callee, *this_value, rest);
            }
            (Intrinsic(kind), _) => {
                let callee = self.context.constants.add_abstract_operation(kind);
                let undefined = self.context.constants.add_undefined();
                self.put_call(dst, callee, undefined, arguments);
            }
            _ => unreachable!("a builtin operation takes the arguments it is declared with"),
        }
    }

    /// The constant that the global `name` stands for in the JavaScript of the engine, if it is one.
    pub(super) fn builtin_constant(&mut self, name: Name) -> Option<Operand> {
        if !self.builtin_abstract_operations_enabled {
            return None;
        }
        let text = self.tree.name_text(name);
        if text == utf16!("SYMBOL_ITERATOR") {
            return Some(
                self.context
                    .constants
                    .add_well_known_symbol(WellKnownSymbolKind::SymbolIterator),
            );
        }
        if text == utf16!("SYMBOL_ASYNC_ITERATOR") {
            return Some(
                self.context
                    .constants
                    .add_well_known_symbol(WellKnownSymbolKind::SymbolAsyncIterator),
            );
        }
        if text == utf16!("MAX_ARRAY_LIKE_INDEX") {
            return Some(self.context.constants.add_number(9007199254740991.0));
        }
        None
    }
}
