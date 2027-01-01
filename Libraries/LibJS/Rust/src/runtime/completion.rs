/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libsnapshot_rust::{Field, Loader, Refusal, SnapshotField, Wire, Writer};

use crate::layout::value::Value;

/// A thrown value. Throws are kept distinct from values so that one cannot be mistaken for a normal result.
#[derive(Clone, Copy, Debug)]
pub struct Throw(Value);

impl Throw {
    pub fn new(value: Value) -> Self {
        debug_assert!(!value.is_empty());
        Self(value)
    }

    pub fn value(self) -> Value {
        self.0
    }
}

/// The result of an operation that completes normally with a T or throws.
pub type ThrowCompletionOr<T> = Result<T, Throw>;

/// The spec's `!`, for an operation that cannot throw here.
pub trait Must<T> {
    fn must(self) -> T;
}

impl<T> Must<T> for ThrowCompletionOr<T> {
    #[track_caller]
    fn must(self) -> T {
        match self {
            Ok(value) => value,
            Err(throw) => panic!("an operation that cannot throw threw {:?}", throw.value()),
        }
    }
}

pub use libjs_abi::CompletionType;

// 6.2.4 The Completion Record Specification Type, https://tc39.es/ecma262/#sec-completion-record-specification-type
/// A completion record, for the operations that take or return one rather than a ThrowCompletionOr, like
/// IteratorClose. There is no [[Target]], since control flow is handled in bytecode.
#[derive(Clone, Copy, Debug)]
pub struct Completion {
    completion_type: CompletionType, // [[Type]]
    value: Value,                    // [[Value]]
}

// SAFETY: The value is the only cell a completion reaches.
unsafe impl crate::gc::visitor::Trace for Completion {
    fn trace<'c>(&'c self, visitor: &mut crate::gc::visitor::Visitor<'c>) {
        self.value.trace(visitor);
    }
}

impl Completion {
    pub fn new(completion_type: CompletionType, value: Value) -> Self {
        debug_assert!(completion_type != CompletionType::Empty);
        debug_assert!(!value.is_empty());
        Self { completion_type, value }
    }

    // 5.2.3.1 Implicit Completion Values, https://tc39.es/ecma262/#sec-implicit-completion-values
    pub fn normal(value: Value) -> Self {
        Self::new(CompletionType::Normal, value)
    }

    pub fn completion_type(&self) -> CompletionType {
        self.completion_type
    }

    pub fn value(&self) -> Value {
        self.value
    }

    /// "abrupt completion refers to any completion with a [[Type]] value other than normal"
    pub fn is_abrupt(&self) -> bool {
        self.completion_type != CompletionType::Normal
    }

    pub fn is_error(&self) -> bool {
        self.completion_type == CompletionType::Throw
    }

    pub fn release_error(self) -> Throw {
        assert!(self.is_error());
        Throw::new(self.value)
    }

    /// The completion as a ThrowCompletionOr: a throw completion is an error, and any other completion its value.
    pub fn into_throw_completion_or(self) -> ThrowCompletionOr<Value> {
        if self.is_error() {
            return Err(Throw::new(self.value));
        }
        Ok(self.value)
    }
}

impl From<Throw> for Completion {
    fn from(throw: Throw) -> Self {
        Self::new(CompletionType::Throw, throw.value())
    }
}

impl From<ThrowCompletionOr<Value>> for Completion {
    fn from(result: ThrowCompletionOr<Value>) -> Self {
        match result {
            Ok(value) => Self::normal(value),
            Err(throw) => throw.into(),
        }
    }
}

impl SnapshotField for Completion {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("[[Type]]", Wire::Unsigned),
            Field::new("[[Value]]", Value::wire()),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_unsigned(self.completion_type as u64);
        writer.enter_field("[[Value]]");
        self.value.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        const ALL: [CompletionType; 6] = [
            CompletionType::Empty,
            CompletionType::Normal,
            CompletionType::Break,
            CompletionType::Continue,
            CompletionType::Return,
            CompletionType::Throw,
        ];
        let completion_type = ALL.get(loader.read_index()? as usize);
        let completion_type = *completion_type.ok_or_else(Refusal::unknown_choice)?;
        Ok(Self {
            completion_type,
            value: Value::read(loader)?,
        })
    }
}
