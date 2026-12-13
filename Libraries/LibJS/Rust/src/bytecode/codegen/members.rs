/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Member access, super properties and delete.

use libjs_abi::PutKind;

use crate::ast::Name;
use crate::utf16::Utf16View;

use crate::bytecode::instruction::typed as op;
use crate::bytecode::operand::*;

use super::context::Generator;

/// Emit a read of a property of the super base by name, with `this` as the receiver.
pub(super) fn emit_get_by_id_with_this(generator: &mut Generator<'_>, dst: Operand, base: Operand, name: Name) {
    let key = generator.intern_property_key(name);
    emit_get_by_key_with_this(generator, dst, base, key);
}

fn emit_get_by_key_with_this(generator: &mut Generator<'_>, dst: Operand, base: Operand, key: PropertyKeyTableIndex) {
    let cache = generator.next_property_lookup_cache();
    generator.put(op::GetByIdWithThis {
        dst,
        base,
        property: key,
        this_value: Operand::register(Register::THIS_VALUE),
        cache,
    });
}

/// Emit a read of a property of the super base by value, with `this` as the receiver, optimizing constant string
/// properties.
pub(super) fn emit_get_by_value_with_this(
    generator: &mut Generator<'_>,
    dst: Operand,
    base: Operand,
    property: Operand,
) {
    if let Some(key) = generator.try_constant_string_to_property_key(property) {
        emit_get_by_key_with_this(generator, dst, base, key);
        return;
    }
    let value_feedback = generator.next_value_feedback();
    generator.put(op::GetByValueWithThis {
        value_feedback,
        dst,
        base,
        property,
        this_value: Operand::register(Register::THIS_VALUE),
    });
}

/// Emit a write of a property of the super base by name, with `this` as the receiver.
pub(super) fn emit_put_by_id_with_this(generator: &mut Generator<'_>, base: Operand, name: Name, src: Operand) {
    let key = generator.intern_property_key(name);
    emit_put_by_key_with_this(generator, base, key, src);
}

fn emit_put_by_key_with_this(generator: &mut Generator<'_>, base: Operand, key: PropertyKeyTableIndex, src: Operand) {
    let cache = generator.next_property_lookup_cache();
    generator.put(op::PutByIdWithThis {
        base,
        this_value: Operand::register(Register::THIS_VALUE),
        property: key,
        src,
        cache,
    });
}

/// Emit a write of a property of the super base by value, with `this` as the receiver, optimizing constant string
/// properties.
pub(super) fn emit_put_by_value_with_this(
    generator: &mut Generator<'_>,
    base: Operand,
    property: Operand,
    src: Operand,
) {
    if let Some(key) = generator.try_constant_string_to_property_key(property) {
        emit_put_by_key_with_this(generator, base, key, src);
        return;
    }
    generator.put(op::PutByValueWithThis {
        base,
        property,
        this_value: Operand::register(Register::THIS_VALUE),
        src,
    });
}

pub(super) fn emit_put_by_id(
    generator: &mut Generator<'_>,
    base: Operand,
    property: PropertyKeyTableIndex,
    src: Operand,
    kind: PutKind,
) {
    let cache = generator.next_property_lookup_cache();
    generator.put(op::PutById {
        base,
        property,
        src,
        cache,
        kind: kind as u8,
    });
}

/// Emit a property write by value, optimizing constant string properties to the ById variant.
pub(super) fn emit_put_by_value(
    generator: &mut Generator<'_>,
    base: Operand,
    property: Operand,
    src: Operand,
    kind: PutKind,
) {
    if let Some(key) = generator.try_constant_string_to_property_key(property) {
        emit_put_by_id(generator, base, key, src, kind);
        return;
    }
    let keyed_feedback = generator.next_keyed_feedback();
    let cache = generator.next_property_lookup_cache();
    generator.put(op::PutByValue {
        keyed_feedback,
        base,
        property,
        src,
        kind: kind as u8,
        cache,
    });
}

/// A private name as the tables hold it, with its `#`.
pub(super) fn intern_private_name(generator: &mut Generator<'_>, name: Name) -> IdentifierTableIndex {
    let text = generator.tree.private_name_text(name);
    generator.intern_identifier_text(Utf16View::of_string(&text))
}
