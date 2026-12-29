/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the macro assemblers of all targets keep besides the code itself: the constants that the code loads from a
//! pool after it, and what makes `PortableMacroAssembler::finish()` fail.

use super::Address;
use super::AsmError;
use super::CodePosition;
use super::Gpr;
use super::Label;
use super::NewCell;
use super::StoreAddress;
use super::buffer::CodeBuffer;
use super::relocation::CellConstant;
use super::relocation::CellEncoding;
use super::relocation::EmbeddedCells;
use super::relocation::RelocationKind;
use ak::Zone;
use ak::ZoneMap;
use ak::ZoneVec;

/// The assembler of a target, as far as the constant pool needs it.
pub(super) trait PoolAssembler {
    fn offset(&self) -> usize;
    fn buffer(&self) -> &CodeBuffer<'_>;
    fn bind(&mut self, label: Label);
    fn align_data(&mut self, alignment: usize);
    fn data_u32(&mut self, value: u32);
    fn data_u64(&mut self, value: u64);
}

macro_rules! implement_pool_assembler {
    ($($assembler:ty),*) => {$(
        impl PoolAssembler for $assembler {
            fn offset(&self) -> usize {
                self.offset()
            }
            fn buffer(&self) -> &CodeBuffer<'_> {
                self.buffer()
            }
            fn bind(&mut self, label: Label) {
                self.bind(label);
            }
            fn align_data(&mut self, alignment: usize) {
                self.align_data(alignment);
            }
            fn data_u32(&mut self, value: u32) {
                self.data_u32(value);
            }
            fn data_u64(&mut self, value: u64) {
                self.data_u64(value);
            }
        }
    )*};
}

implement_pool_assembler!(super::aarch64::Assembler<'_>, super::x86_64::Assembler<'_>);

#[derive(Debug)]
pub(super) struct ConstantPool<'a> {
    /// 64-bit constants that the target does not build with immediates, in the order of the pool.
    constants: ZoneMap<'a, u64, Label>,
    constants128: ZoneMap<'a, u128, Label>,
    /// The cells of `PortableMacroAssembler::move_cell()` and its kind.
    cell_constants: ZoneMap<'a, CellConstant, Label>,
    /// The tables of `PortableMacroAssembler::jump_through_table()`: the label of each and its targets.
    jump_tables: ZoneVec<'a, (Label, ZoneVec<'a, Label>)>,
    /// See `PortableMacroAssembler::forbid_untyped_cells()`: how cells are encoded, the addresses of the cells,
    /// sorted, and whether an immediate of plain bits was one of them.
    cell_encoding: Option<CellEncoding>,
    forbidden_cells: ZoneVec<'a, u64>,
    has_untyped_cell: bool,
    /// Tells if a `NewCell` is still new.
    position: CodePosition,
    /// If a store went into a cell that was no longer new.
    has_stale_new_cell: bool,
}

impl<'a> ConstantPool<'a> {
    pub fn new_in(work: &'a Zone) -> Self {
        Self {
            constants: ZoneMap::new_in(work),
            constants128: ZoneMap::new_in(work),
            cell_constants: ZoneMap::new_in(work),
            jump_tables: ZoneVec::new_in(work),
            cell_encoding: None,
            forbidden_cells: ZoneVec::new_in(work),
            has_untyped_cell: false,
            position: CodePosition::default(),
            has_stale_new_cell: false,
        }
    }

    /// The label of `value` in the pool of the code in `buffer`.
    pub fn constant(&mut self, buffer: &mut CodeBuffer<'_>, value: u64) -> Label {
        *self.constants.entry(value).or_insert_with(|| buffer.new_label())
    }

    pub fn constant128(&mut self, buffer: &mut CodeBuffer<'_>, value: u128) -> Label {
        *self.constants128.entry(value).or_insert_with(|| buffer.new_label())
    }

    pub fn cell_constant(&mut self, buffer: &mut CodeBuffer<'_>, cell: CellConstant) -> Label {
        *self.cell_constants.entry(cell).or_insert_with(|| buffer.new_label())
    }

    /// The label of a new table that has, for each of `targets`, how many bytes before the table it is, in 32 bits.
    pub fn jump_table(&mut self, buffer: &mut CodeBuffer<'_>, targets: &[Label]) -> Label {
        let label = buffer.new_label();
        let zone = self.jump_tables.zone();
        self.jump_tables.push((label, ZoneVec::from_slice_in(targets, zone)));
        label
    }

    /// See `PortableMacroAssembler::forbid_untyped_cells()`.
    pub fn forbid_untyped_cells(&mut self, cells: &EmbeddedCells<'_>) {
        self.cell_encoding = Some(cells.encoding());
        self.forbidden_cells.clear();
        self.forbidden_cells.extend(cells.addresses());
    }

    /// Notes if the 64-bit immediate of plain bits `imm` is one of the cells of `forbid_untyped_cells()`.
    pub fn check_plain_bits(&mut self, imm: u64) {
        if self
            .cell_encoding
            .is_some_and(|encoding| encoding.is_one_of(&self.forbidden_cells, imm))
        {
            self.has_untyped_cell = true;
        }
    }

    pub fn note_label(&mut self) {
        self.position.labels += 1;
    }

    pub fn note_call(&mut self) {
        self.position.calls += 1;
    }

    /// See `PortableMacroAssembler::new_cell()`.
    pub fn new_cell(&self, base: Gpr) -> NewCell {
        NewCell::new(base, self.position)
    }

    pub fn position(&self) -> CodePosition {
        self.position
    }

    /// Where a store to `address` goes. Has `finish()` fail if that is in a cell that is no longer new.
    pub fn store_target(&mut self, address: &StoreAddress) -> Address {
        if !address.is_valid_at(self.position) {
            self.has_stale_new_cell = true;
        }
        **address
    }

    /// Emits the pool after the code of `assembler`, and adds the cells of both to `cells`. Returns the offset of the
    /// pool (see `PortableMacroAssembler::finish()`).
    pub fn finish(
        &self,
        assembler: &mut impl PoolAssembler,
        cells: &mut impl Extend<(u32, RelocationKind)>,
    ) -> Result<usize, AsmError> {
        if self.has_untyped_cell {
            return Err(AsmError::UntypedCell);
        }
        if self.has_stale_new_cell {
            return Err(AsmError::StaleNewCell);
        }
        let data_offset = assembler.offset();
        if !self.constants128.is_empty() {
            assembler.align_data(16);
            for (value, label) in self.constants128.iter() {
                assembler.bind(*label);
                assembler.data_u64(*value as u64);
                assembler.data_u64((*value >> 64) as u64);
            }
        }
        if !self.constants.is_empty() {
            assembler.align_data(8);
            for (value, label) in self.constants.iter() {
                assembler.bind(*label);
                assembler.data_u64(*value);
            }
        }
        if !self.jump_tables.is_empty() {
            assembler.align_data(4);
            for (label, targets) in &self.jump_tables {
                assembler.bind(*label);
                let table = assembler.offset();
                for target in targets {
                    // NB: The code comes before the pool, so all of its labels are bound.
                    let target = assembler.buffer().label_offset(*target).ok_or(AsmError::UnboundLabel)?;
                    assembler.data_u32(u32::try_from(table - target).map_err(|_| AsmError::BranchOutOfRange)?);
                }
            }
            assembler.align_data(8);
        }
        cells.extend(assembler.buffer().cell_places().iter().copied());
        if !self.cell_constants.is_empty() {
            assembler.align_data(8);
            for (cell, label) in self.cell_constants.iter() {
                assembler.bind(*label);
                let offset = u32::try_from(assembler.offset()).expect("code fits in 4 GiB");
                cells.extend([(offset, cell.kind())]);
                assembler.data_u64(cell.bits());
            }
        }
        Ok(data_offset)
    }
}
