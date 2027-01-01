/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Types in the binary format, https://webassembly.github.io/spec/core/binary/types.html, for an embedder that keeps
//! them outside of the process. The parser reads them back. A module needs no encoder, as it can tell the bytes it was
//! compiled from (see `Module::original_bytes()`).

use crate::types::{AddressType, CompositeType, FieldType, HeapType, Limits, RefType, StorageType, SubType, ValType};

const SECTION_TYPE: u8 = 1;

pub(crate) fn encode_unsigned(mut value: u64, output: &mut Vec<u8>) {
    while value >= 0x80 {
        output.push(value as u8 | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

/// A type index in place of a heap type, where it is a signed integer: negative ones are the abstract heap types.
fn encode_type_index_as_heap_type(index: u32, output: &mut Vec<u8>) {
    let mut value = index;
    while value >= 0x40 {
        output.push(value as u8 | 0x80);
        value >>= 7;
    }
    output.push(value as u8);
}

fn encode_heap_type(heap: HeapType, output: &mut Vec<u8>) {
    output.push(match heap {
        HeapType::Func => 0x70,
        HeapType::NoFunc => 0x73,
        HeapType::Extern => 0x6f,
        HeapType::NoExtern => 0x72,
        HeapType::Any => 0x6e,
        HeapType::Eq => 0x6d,
        HeapType::I31 => 0x6c,
        HeapType::Struct => 0x6b,
        HeapType::Array => 0x6a,
        HeapType::None => 0x71,
        HeapType::Exn => 0x69,
        HeapType::NoExn => 0x74,
        HeapType::Concrete(index) => return encode_type_index_as_heap_type(index, output),
        HeapType::Bottom => unreachable!("only validation has a type below all others"),
    });
}

pub fn encode_value_type(ty: ValType, output: &mut Vec<u8>) {
    match ty {
        ValType::I32 => output.push(0x7f),
        ValType::I64 => output.push(0x7e),
        ValType::F32 => output.push(0x7d),
        ValType::F64 => output.push(0x7c),
        ValType::V128 => output.push(0x7b),
        ValType::Ref(RefType { nullable, heap }) => {
            output.push(if nullable { 0x63 } else { 0x64 });
            encode_heap_type(heap, output);
        }
    }
}

pub fn encode_limits(limits: &Limits, output: &mut Vec<u8>) {
    let is_64_bit = limits.address_type == AddressType::I64;
    output.push(u8::from(limits.max.is_some()) | u8::from(limits.shared) << 1 | u8::from(is_64_bit) << 2);
    encode_unsigned(limits.min, output);
    if let Some(max) = limits.max {
        encode_unsigned(max, output);
    }
}

fn encode_value_types(types: &[ValType], output: &mut Vec<u8>) {
    encode_unsigned(types.len() as u64, output);
    for &ty in types {
        encode_value_type(ty, output);
    }
}

fn encode_field_type(field: FieldType, output: &mut Vec<u8>) {
    match field.storage {
        StorageType::I8 => output.push(0x78),
        StorageType::I16 => output.push(0x77),
        StorageType::Val(value) => encode_value_type(value, output),
    }
    output.push(u8::from(field.mutable));
}

fn encode_sub_type(ty: &SubType, output: &mut Vec<u8>) {
    output.push(if ty.is_final { 0x4f } else { 0x50 });
    encode_unsigned(ty.supertypes.len() as u64, output);
    for &supertype in &ty.supertypes {
        encode_unsigned(u64::from(supertype), output);
    }
    match &ty.composite {
        CompositeType::Func(function) => {
            output.push(0x60);
            encode_value_types(&function.params, output);
            encode_value_types(&function.results, output);
        }
        CompositeType::Struct(fields) => {
            output.push(0x5f);
            encode_unsigned(fields.len() as u64, output);
            for &field in fields {
                encode_field_type(field, output);
            }
        }
        CompositeType::Array(element) => {
            output.push(0x5e);
            encode_field_type(*element, output);
        }
    }
}

/// A module that has the types and nothing else. `group_sizes` says how many of them are in each recursion group.
pub fn module_of_types(types: &[SubType], group_sizes: &[u32]) -> Vec<u8> {
    let mut section = Vec::new();
    encode_unsigned(group_sizes.len() as u64, &mut section);
    let mut types = types.iter();
    for &size in group_sizes {
        section.push(0x4e);
        encode_unsigned(u64::from(size), &mut section);
        for ty in types.by_ref().take(size as usize) {
            encode_sub_type(ty, &mut section);
        }
    }
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    module.push(SECTION_TYPE);
    encode_unsigned(section.len() as u64, &mut module);
    module.extend(section);
    module
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{parse_limits, parse_value_type};
    use crate::quickening::tests::for_each_fixture_module;
    use crate::reader::Reader;
    use crate::types::FuncType;

    const ABSTRACT_HEAP_TYPES: [HeapType; 12] = [
        HeapType::Func,
        HeapType::NoFunc,
        HeapType::Extern,
        HeapType::NoExtern,
        HeapType::Any,
        HeapType::Eq,
        HeapType::I31,
        HeapType::Struct,
        HeapType::Array,
        HeapType::None,
        HeapType::Exn,
        HeapType::NoExn,
    ];

    fn references(heaps: impl IntoIterator<Item = HeapType>) -> Vec<ValType> {
        let heaps = heaps.into_iter();
        heaps
            .flat_map(|heap| [true, false].map(|nullable| ValType::Ref(RefType { nullable, heap })))
            .collect()
    }

    #[test]
    fn value_types_are_read_as_they_were_written() {
        let mut types = vec![ValType::I32, ValType::I64, ValType::F32, ValType::F64, ValType::V128];
        types.extend(references(ABSTRACT_HEAP_TYPES));
        types.extend(references(
            [0, 63, 64, 127, 128, 8191, 8192, u32::MAX].map(HeapType::Concrete),
        ));
        for ty in types {
            let mut bytes = Vec::new();
            encode_value_type(ty, &mut bytes);
            let mut reader = Reader::new(&bytes);
            assert_eq!(parse_value_type(&mut reader), Ok(ty));
            assert!(reader.is_at_end(), "{ty:?}");
        }
    }

    #[test]
    fn limits_are_read_as_they_were_written() {
        for address_type in [AddressType::I32, AddressType::I64] {
            for shared in [false, true] {
                for (min, max) in [(0, None), (300, Some(65536)), (127, Some(128))] {
                    let limits = Limits {
                        min,
                        max,
                        address_type,
                        shared,
                    };
                    let mut bytes = Vec::new();
                    encode_limits(&limits, &mut bytes);
                    let mut reader = Reader::new(&bytes);
                    assert_eq!(parse_limits(&mut reader, true), Ok(limits));
                    assert!(reader.is_at_end(), "{limits:?}");
                }
            }
        }
    }

    #[track_caller]
    fn check_module_of(types: &[SubType], group_sizes: &[u32]) {
        let bytes = module_of_types(types, group_sizes);
        let module = crate::compile(&bytes).expect("the types are valid");
        assert_eq!(module.types, types);
        let groups = module.recursion_groups.iter();
        assert_eq!(groups.map(|group| group.count).collect::<Vec<_>>(), group_sizes);
    }

    #[test]
    fn a_module_of_types_has_the_same_types_in_the_same_groups() {
        let final_type = |composite| SubType {
            is_final: true,
            supertypes: vec![],
            composite,
        };
        let field = |storage, mutable| FieldType { storage, mutable };
        let concrete = |heap| StorageType::Val(ValType::Ref(RefType { nullable: true, heap }));
        let fields_of_base = vec![
            field(StorageType::I8, true),
            field(concrete(HeapType::Concrete(2)), false),
        ];
        let mut fields_of_derived = fields_of_base.clone();
        fields_of_derived.push(field(StorageType::I16, true));
        let types = [
            final_type(CompositeType::Func(FuncType {
                params: references(ABSTRACT_HEAP_TYPES),
                results: vec![ValType::F64, ValType::V128],
            })),
            SubType {
                is_final: false,
                supertypes: vec![],
                composite: CompositeType::Struct(fields_of_base),
            },
            final_type(CompositeType::Array(field(concrete(HeapType::Concrete(1)), true))),
            SubType {
                is_final: true,
                supertypes: vec![1],
                composite: CompositeType::Struct(fields_of_derived),
            },
        ];
        check_module_of(&types, &[1, 2, 1]);
        check_module_of(&types, &[1, 0, 3]);
        check_module_of(&[], &[]);
    }

    #[test]
    fn a_module_of_the_types_of_each_fixture_module_has_the_same_types() {
        let mut type_count = 0;
        for_each_fixture_module(|_, _, module| {
            let groups = module.recursion_groups.iter();
            check_module_of(&module.types, &groups.map(|group| group.count).collect::<Vec<_>>());
            type_count += module.types.len();
        });
        assert!(type_count >= 50);
    }
}
