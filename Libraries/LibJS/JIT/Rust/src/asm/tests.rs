/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

fn check_constant_pools<M: PortableMacroAssembler>() {
    let constants: Vec<u64> = (0..1024).map(|index| 0x1234_5678_9abc_0000 | index).collect();
    let vector_constant = |bits: u64| u128::from(bits) | (u128::from(!bits) << 64);
    let assemble = || {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut masm = M::new(&mut code, &work);
        for bits in constants.iter().chain(constants.iter().rev()) {
            masm.call_absolute(*bits);
            masm.load_imm128(M::ARGUMENT_FPRS[0], vector_constant(*bits));
        }
        let data_offset = masm.finish(&mut Vec::new()).unwrap();
        (code[..].to_vec(), data_offset)
    };
    let (code, data_offset) = assemble();
    let mut expected = vec![0; data_offset.next_multiple_of(16) - data_offset];
    for bits in &constants {
        expected.extend_from_slice(&vector_constant(*bits).to_le_bytes());
    }
    for bits in &constants {
        expected.extend_from_slice(&bits.to_le_bytes());
    }
    assert_eq!(
        code[data_offset..],
        expected,
        "constants are emitted once, in insertion order"
    );
    assert_eq!(
        (code, data_offset),
        assemble(),
        "independent compilations emit identical code"
    );
}

#[test]
fn aarch64_constant_pools_deduplicate_in_insertion_order() {
    check_constant_pools::<aarch64::MacroAssembler>();
}

#[test]
fn x86_64_constant_pools_deduplicate_in_insertion_order() {
    check_constant_pools::<x86_64::MacroAssembler>();
}

fn check_new_cells<M: PortableMacroAssembler>() {
    let [cell, value] = [M::ARGUMENT_GPRS[0], M::ARGUMENT_GPRS[1]];
    let assemble = |emit: &dyn Fn(&mut M::In<'_>, NewCell)| {
        let (mut code, work) = (test_code(), test_work());
        let mut masm = M::new(&mut code, &work);
        masm.call_absolute(0x1000);
        let new_cell = masm.new_cell(cell);
        emit(&mut masm, new_cell);
        masm.finish(&mut Vec::new())
    };
    assert!(assemble(&|masm, new_cell| masm.store64(&new_cell.at(8), value)).is_ok());
    // A call may collect garbage, which makes the cell old.
    // Code after a label may also run after one.
    let calls: [&dyn Fn(&mut M::In<'_>); 5] = [
        &|masm| masm.call_absolute(0x1000),
        &|masm| masm.call_register(value),
        &|masm| masm.call_with_result_pointer(value, cell),
        &|masm| {
            let label = masm.new_label();
            masm.call(label);
            masm.bind(label);
        },
        &|masm| {
            let label = masm.new_label();
            masm.bind(label);
        },
    ];
    for call in calls {
        let stores: [&dyn Fn(&mut M::In<'_>, NewCell); 3] = [
            &|masm, new_cell| masm.store64(&new_cell.at(8), value),
            &|masm, new_cell| masm.store_imm32(&new_cell.through(value).at(0), 1),
            &|masm, new_cell| masm.store64(&new_cell.at_index(value, Scale::Eight, 8), value),
        ];
        for store in stores {
            let result = assemble(&|masm, new_cell| {
                call(masm);
                store(masm, new_cell);
            });
            assert!(matches!(result, Err(AsmError::StaleNewCell)), "{result:?}");
        }
    }
    // A label of the code that initializes the cell keeps it new, but does not make it new again.
    let assemble_with_label = |call: bool| {
        assemble(&|masm, mut new_cell| {
            if call {
                masm.call_absolute(0x1000);
            }
            let label = masm.new_label();
            masm.bind_with_new_cell(label, &mut new_cell);
            masm.store64(&new_cell.at(8), value);
        })
    };
    assert!(assemble_with_label(false).is_ok());
    assert!(matches!(assemble_with_label(true), Err(AsmError::StaleNewCell)));
}

#[test]
fn stores_into_new_cells_need_a_write_barrier_after_a_call_or_a_label() {
    check_new_cells::<x86_64::MacroAssembler>();
    check_new_cells::<aarch64::MacroAssembler>();
}
