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

#[derive(Clone, Copy, Debug)]
pub enum PropertyKey {
    Named(PropertyKeyTableIndex),
    Computed(Operand),
}

pub(super) fn emit_get_with_this(generator: &mut Generator<'_>, dst: Operand, base: Operand, key: PropertyKey) {
    let this_value = Operand::register(Register::THIS_VALUE);
    match key {
        PropertyKey::Named(property) => {
            let cache = generator.next_property_lookup_cache();
            generator.put_with_destination(op::GetByIdWithThis {
                dst,
                base,
                property,
                this_value,
                cache,
            });
        }
        PropertyKey::Computed(property) => {
            let value_feedback = generator.next_value_feedback();
            generator.put_with_destination(op::GetByValueWithThis {
                value_feedback,
                dst,
                base,
                property,
                this_value,
            });
        }
    }
}

pub(super) fn emit_put_with_this(generator: &mut Generator<'_>, base: Operand, key: PropertyKey, src: Operand) {
    let this_value = Operand::register(Register::THIS_VALUE);
    match key {
        PropertyKey::Named(property) => {
            let cache = generator.next_property_lookup_cache();
            generator.put(op::PutByIdWithThis {
                base,
                this_value,
                property,
                src,
                cache,
            });
        }
        PropertyKey::Computed(property) => generator.put(op::PutByValueWithThis {
            base,
            property,
            this_value,
            src,
        }),
    }
}

pub(super) fn emit_put(generator: &mut Generator<'_>, base: Operand, key: PropertyKey, src: Operand, kind: PutKind) {
    match key {
        PropertyKey::Named(property) => {
            let cache = generator.next_property_lookup_cache();
            generator.put(op::PutById {
                base,
                property,
                src,
                cache,
                kind: kind as u8,
            });
        }
        PropertyKey::Computed(property) => {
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
    }
}

/// A private name as the tables hold it, with its `#`.
pub(super) fn intern_private_name(generator: &mut Generator<'_>, name: Name) -> IdentifierTableIndex {
    let text = generator.tree.private_name_text(name);
    generator.intern_identifier_text(Utf16View::of_string(&text))
}
