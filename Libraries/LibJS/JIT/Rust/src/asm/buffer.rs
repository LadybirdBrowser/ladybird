/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The code buffer shared by both assemblers: bytes, labels and fixups.

use super::relocation::RelocationKind;
use ak::Column;
use ak::Zone;
use ak::ZoneVec;
use core::cell::Cell;

/// Why assembling failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsmError {
    /// A label was referenced but never bound.
    UnboundLabel,
    /// A branch or PC-relative reference does not reach its label.
    BranchOutOfRange,
    /// The code does not fit in the memory it is written into.
    TooLarge,
    /// The code holds a cell it embeds as plain bits (see `PortableMacroAssembler::forbid_untyped_cells()`).
    UntypedCell,
    /// The code stores into a new cell without a write barrier after a call or a label, before which the code may have collected garbage (see
    /// `NewCell`).
    StaleNewCell,
    /// A place where the code holds a cell holds none of the cells it embeds.
    UnknownCell,
}

/// A position in the code, bound once and referenced any number of times
/// before or after binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label(u32);

/// How a reference to a label is patched once the label is bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixupKind {
    /// x86-64 rel8 at the fixup offset, relative to the end of the byte.
    X86Rel8,
    /// x86-64 rel32 at the fixup offset, relative to the end of the field.
    X86Rel32,
    /// AArch64 B/BL: imm26 word offset in bits 0..26.
    A64Branch26,
    /// AArch64 B.cond/CBZ/CBNZ: imm19 word offset in bits 5..24.
    A64Branch19,
    /// AArch64 TBZ/TBNZ: imm14 word offset in bits 5..19.
    A64Branch14,
    /// AArch64 ADR: 21-bit byte offset split into immlo (29..31) and immhi (5..24).
    A64Adr21,
}

impl FixupKind {
    /// The largest forward distance in bytes this kind can encode.
    pub const fn max_forward_distance(self) -> i64 {
        match self {
            FixupKind::X86Rel8 => i8::MAX as i64,
            FixupKind::X86Rel32 => i32::MAX as i64,
            FixupKind::A64Branch26 => ((1 << 25) - 1) * 4,
            FixupKind::A64Branch19 => ((1 << 18) - 1) * 4,
            FixupKind::A64Branch14 => ((1 << 13) - 1) * 4,
            FixupKind::A64Adr21 => (1 << 20) - 1,
        }
    }

    /// The largest backward distance in bytes this kind can encode.
    pub const fn max_backward_distance(self) -> i64 {
        match self {
            FixupKind::X86Rel8 => 128,
            FixupKind::X86Rel32 => 1 << 31,
            FixupKind::A64Branch26 => (1 << 25) * 4,
            FixupKind::A64Branch19 => (1 << 18) * 4,
            FixupKind::A64Branch14 => (1 << 13) * 4,
            FixupKind::A64Adr21 => 1 << 20,
        }
    }

    /// Whether a reference of this kind starting at `from` reaches `to`.
    pub const fn reaches(self, from: usize, to: usize) -> bool {
        self.encodes(to as i64 - self.origin(from) as i64)
    }

    const fn encodes(self, distance: i64) -> bool {
        distance <= self.max_forward_distance() && -distance <= self.max_backward_distance()
    }

    /// The position the displacement is relative to, for a fixup at `at`.
    const fn origin(self, at: usize) -> usize {
        match self {
            FixupKind::X86Rel8 => at + 1,
            FixupKind::X86Rel32 => at + 4,
            _ => at,
        }
    }
}

const NO_FIXUP: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
enum LabelState {
    /// Not bound yet; the head of the list of fixups referencing it.
    Unbound {
        first_fixup: u32,
    },
    Bound(u32),
}

#[derive(Debug, Clone, Copy)]
struct Fixup {
    at: u32,
    kind: FixupKind,
    label: Label,
    /// Next fixup referencing the same label.
    next: u32,
    /// Resolved fixups stay in the list but are skipped.
    resolved: bool,
}

/// A pending fixup, as seen by an assembler that manages branch veneers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingFixup {
    pub id: u32,
    pub at: usize,
    pub kind: FixupKind,
    pub label: Label,
}

/// A point in the emission that `CodeBuffer::rewind()` goes back to.
#[derive(Debug, Clone, Copy)]
pub struct Checkpoint {
    offset: usize,
    fixup_count: usize,
    cell_place_count: usize,
}

impl Checkpoint {
    pub fn offset(&self) -> usize {
        self.offset
    }
}

/// A code buffer with labels. The code goes straight into the column it writes, and the labels and fixups are in a
/// zone.
#[derive(Debug)]
pub struct CodeBuffer<'a> {
    bytes: &'a mut Column<u8>,
    /// How many bytes were emitted past the end of the column, once it is full. The offsets go on as if they were
    /// there, but nothing is written or patched any more: `finish()` fails.
    lost: usize,
    labels: ZoneVec<'a, LabelState>,
    fixups: ZoneVec<'a, Fixup>,
    /// Where the code emitted so far holds cells in its instructions (see `crate::asm::relocation`). They are here, with
    /// the code, so that rewinding the code drops them too.
    cell_places: ZoneVec<'a, (u32, RelocationKind)>,
    /// The jump emitted last, until something refers to the offset after it (see `note_jump()`).
    last_jump: Cell<Option<TrailingJump>>,
    /// The first error hit while emitting; reported by `finish()`.
    error: Option<AsmError>,
}

/// A jump to a label that is not bound yet, at the end of the code.
#[derive(Debug, Clone, Copy)]
struct TrailingJump {
    start: Checkpoint,
    end: usize,
    label: Label,
}

impl<'a> CodeBuffer<'a> {
    /// A buffer that writes its code into `bytes`, in place of what it holds, and keeps its labels in `work`.
    pub fn new(bytes: &'a mut Column<u8>, work: &'a Zone) -> Self {
        bytes.clear();
        Self {
            bytes,
            lost: 0,
            // NB: Most functions have fewer of these. Room that is not used takes no memory.
            labels: ZoneVec::with_capacity_in(512, work),
            fixups: ZoneVec::with_capacity_in(1024, work),
            cell_places: ZoneVec::new_in(work),
            last_jump: Cell::new(None),
            error: None,
        }
    }

    /// Notes that the instruction bytes at `offset` hold a cell, as `kind` says.
    pub fn note_cell_place(&mut self, offset: usize, kind: RelocationKind) {
        self.cell_places
            .push((u32::try_from(offset).expect("code fits in 4 GiB"), kind));
    }

    /// Where the code emitted so far holds cells in its instructions, by `note_cell_place()`.
    pub fn cell_places(&self) -> &[(u32, RelocationKind)] {
        &self.cell_places
    }

    /// The current emission offset.
    pub fn offset(&self) -> usize {
        self.bytes.len() + self.lost
    }

    pub fn emit_u8(&mut self, value: u8) {
        self.emit_bytes(&[value]);
    }

    pub fn emit_u16(&mut self, value: u16) {
        self.emit_bytes(&value.to_le_bytes());
    }

    pub fn emit_u32(&mut self, value: u32) {
        self.emit_bytes(&value.to_le_bytes());
    }

    pub fn emit_u64(&mut self, value: u64) {
        self.emit_bytes(&value.to_le_bytes());
    }

    pub fn emit_bytes(&mut self, bytes: &[u8]) {
        if self.lost == 0 && self.bytes.try_extend_from_slice(bytes).is_ok() {
            return;
        }
        self.set_error(AsmError::TooLarge);
        self.lost += bytes.len();
    }

    pub fn read_u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }

    pub fn write_u32(&mut self, at: usize, value: u32) {
        self.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// The 4 bytes emitted last, if there are any and the column had room for them.
    pub fn last_u32(&self) -> Option<u32> {
        if self.lost != 0 {
            return None;
        }
        self.bytes.last_chunk().map(|bytes| u32::from_le_bytes(*bytes))
    }

    /// Puts `value` in place of the 4 bytes emitted last.
    pub fn replace_last_u32(&mut self, value: u32) {
        // NB: The code that the column had no room for is not there to replace, and the code is not finished.
        if self.lost == 0 {
            self.write_u32(self.bytes.len() - 4, value);
        }
    }

    /// Records an error to be reported by `finish()`. The first one wins.
    pub fn set_error(&mut self, error: AsmError) {
        self.error.get_or_insert(error);
    }

    pub fn new_label(&mut self) -> Label {
        let label = Label(u32::try_from(self.labels.len()).expect("too many labels"));
        self.labels.push(LabelState::Unbound { first_fixup: NO_FIXUP });
        label
    }

    /// The offset a label is bound to, if it is bound.
    pub fn label_offset(&self, label: Label) -> Option<usize> {
        match self.labels[label.0 as usize] {
            LabelState::Bound(offset) => Some(offset as usize),
            LabelState::Unbound { .. } => None,
        }
    }

    /// Notes that the last `size` bytes are one jump to `label`, whose reference was added last. If `label` is bound
    /// right after the jump, `bind()` drops the jump, unless something refers to the offset after it: another label
    /// that is bound there, or a caller that said so with `keep_last_jump()`.
    pub fn note_jump(&mut self, size: usize, label: Label) {
        // NB: References to bound labels are patched already.
        if self.label_offset(label).is_some() {
            return;
        }
        self.last_jump.set(Some(TrailingJump {
            start: Checkpoint {
                offset: self.offset() - size,
                fixup_count: self.fixups.len() - 1,
                cell_place_count: self.cell_places.len(),
            },
            end: self.offset(),
            label,
        }));
    }

    /// Has the next `bind()` leave the code before it alone, since the caller keeps the current offset.
    pub fn keep_last_jump(&self) {
        self.last_jump.set(None);
    }

    /// Binds `label` to the current offset and patches every reference to it. Drops a jump to `label` right before it
    /// (see `note_jump()`).
    pub fn bind(&mut self, label: Label) {
        if let Some(jump) = self.last_jump.take()
            && jump.label == label
            && jump.end == self.offset()
        {
            self.rewind(jump.start);
        }
        let offset = self.offset();
        let state = &mut self.labels[label.0 as usize];
        let LabelState::Unbound { first_fixup } = *state else {
            panic!("label bound twice");
        };
        *state = LabelState::Bound(Self::offset_u32(offset));
        let mut fixup_id = first_fixup;
        while fixup_id != NO_FIXUP {
            let fixup = &mut self.fixups[fixup_id as usize];
            fixup_id = fixup.next;
            if !fixup.resolved {
                fixup.resolved = true;
                let (at, kind) = (fixup.at, fixup.kind);
                self.patch(at as usize, kind, offset);
            }
        }
    }

    /// Records a reference of `kind` at `at` to `label`. If the label is
    /// already bound, the reference is patched immediately. Returns the
    /// fixup's id if it is still pending.
    #[inline]
    pub fn add_fixup(&mut self, label: Label, at: usize, kind: FixupKind) -> Option<u32> {
        let state = &mut self.labels[label.0 as usize];
        match *state {
            LabelState::Bound(target) => {
                self.patch(at, kind, target as usize);
                None
            }
            LabelState::Unbound { first_fixup } => {
                let id = u32::try_from(self.fixups.len()).expect("too many fixups");
                self.fixups.push(Fixup {
                    at: Self::offset_u32(at),
                    kind,
                    label,
                    next: first_fixup,
                    resolved: false,
                });
                *state = LabelState::Unbound { first_fixup: id };
                Some(id)
            }
        }
    }

    /// The fixup with `id`, if it is still pending.
    pub fn pending_fixup(&self, id: u32) -> Option<PendingFixup> {
        let fixup = &self.fixups[id as usize];
        (!fixup.resolved).then_some(PendingFixup {
            id,
            at: fixup.at as usize,
            kind: fixup.kind,
            label: fixup.label,
        })
    }

    /// Patches a pending fixup to point at `target` instead of its label (a
    /// veneer that will itself branch to the label).
    pub fn redirect_fixup(&mut self, id: u32, target: usize) {
        let fixup = &mut self.fixups[id as usize];
        assert!(!fixup.resolved, "redirecting a resolved fixup");
        fixup.resolved = true;
        let (at, kind) = (fixup.at, fixup.kind);
        self.patch(at as usize, kind, target);
    }

    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            offset: self.offset(),
            fixup_count: self.fixups.len(),
            cell_place_count: self.cell_places.len(),
        }
    }

    /// Drops what was emitted after `checkpoint`, the references it made and the cells it holds. No label may have been
    /// bound since.
    pub fn rewind(&mut self, checkpoint: Checkpoint) {
        self.last_jump.set(None);
        while self.fixups.len() > checkpoint.fixup_count {
            let fixup = self.fixups.pop().expect("there are fixups past the checkpoint");
            let state = &mut self.labels[fixup.label.0 as usize];
            debug_assert!(
                matches!(*state, LabelState::Unbound { first_fixup } if first_fixup as usize == self.fixups.len()),
                "a label was bound after the checkpoint"
            );
            *state = LabelState::Unbound {
                first_fixup: fixup.next,
            };
        }
        self.cell_places.truncate(checkpoint.cell_place_count);
        let kept = checkpoint.offset.min(self.bytes.len());
        self.bytes.truncate(kept);
        self.lost = checkpoint.offset - kept;
    }

    /// Pads with `filler` until the offset is a multiple of `alignment`.
    pub fn align_with(&mut self, alignment: usize, filler: u8) {
        assert!(alignment.is_power_of_two());
        // NB: Dropping a jump before an offset that is aligned already would move that offset.
        self.keep_last_jump();
        while !self.offset().is_multiple_of(alignment) {
            self.emit_u8(filler);
        }
    }

    /// Returns the code, or the first error. Fails if a referenced label was
    /// never bound.
    pub fn finish(self) -> Result<&'a [u8], AsmError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.fixups.iter().any(|fixup| !fixup.resolved) {
            return Err(AsmError::UnboundLabel);
        }
        let bytes: &'a Column<u8> = self.bytes;
        Ok(bytes)
    }

    fn offset_u32(offset: usize) -> u32 {
        u32::try_from(offset).expect("code buffer exceeds 4 GiB")
    }

    fn patch(&mut self, at: usize, kind: FixupKind, target: usize) {
        // NB: The code that the column had no room for is not there to patch, and the code is not finished.
        if self.lost != 0 {
            return;
        }
        let distance = target as i64 - kind.origin(at) as i64;
        match kind {
            FixupKind::X86Rel8 => {
                let Ok(distance) = i8::try_from(distance) else {
                    return self.set_error(AsmError::BranchOutOfRange);
                };
                self.bytes[at] = distance as u8;
            }
            FixupKind::X86Rel32 => {
                let Ok(distance) = i32::try_from(distance) else {
                    return self.set_error(AsmError::BranchOutOfRange);
                };
                self.bytes[at..at + 4].copy_from_slice(&distance.to_le_bytes());
            }
            _ if !kind.encodes(distance) => self.set_error(AsmError::BranchOutOfRange),
            FixupKind::A64Branch26 => {
                let word = self.read_u32(at) & !0x03ff_ffff;
                self.write_u32(at, word | ((distance >> 2) as u32 & 0x03ff_ffff));
            }
            FixupKind::A64Branch19 => {
                let word = self.read_u32(at) & !(0x7ffff << 5);
                self.write_u32(at, word | (((distance >> 2) as u32 & 0x7ffff) << 5));
            }
            FixupKind::A64Branch14 => {
                let word = self.read_u32(at) & !(0x3fff << 5);
                self.write_u32(at, word | (((distance >> 2) as u32 & 0x3fff) << 5));
            }
            FixupKind::A64Adr21 => {
                let word = self.read_u32(at) & !((0x3 << 29) | (0x7ffff << 5));
                let immlo = distance as u32 & 0x3;
                let immhi = (distance >> 2) as u32 & 0x7ffff;
                self.write_u32(at, word | (immlo << 29) | (immhi << 5));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_and_backward_references_are_patched() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        let label = buffer.new_label();
        buffer.emit_u8(0xeb);
        buffer.emit_u8(0);
        assert!(buffer.add_fixup(label, 1, FixupKind::X86Rel8).is_some());
        buffer.emit_bytes(&[0x90; 3]);
        buffer.bind(label);
        buffer.emit_u8(0xe9);
        buffer.emit_u32(0);
        assert!(buffer.add_fixup(label, 6, FixupKind::X86Rel32).is_none());
        let code = buffer.finish().unwrap();
        assert_eq!(code, [0xeb, 3, 0x90, 0x90, 0x90, 0xe9, 0xfb, 0xff, 0xff, 0xff]);
    }

    #[test]
    fn rewinding_drops_code_and_its_references() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        let label = buffer.new_label();
        buffer.emit_u8(0xeb);
        buffer.emit_u8(0);
        buffer.add_fixup(label, 1, FixupKind::X86Rel8);
        let checkpoint = buffer.checkpoint();
        buffer.emit_u8(0xeb);
        buffer.emit_u8(0);
        buffer.add_fixup(label, 3, FixupKind::X86Rel8);
        buffer.rewind(checkpoint);
        assert_eq!(buffer.offset(), 2);
        buffer.emit_u8(0x90);
        buffer.emit_u8(0xeb);
        buffer.emit_u8(0);
        buffer.add_fixup(label, 4, FixupKind::X86Rel8);
        buffer.bind(label);
        let code = buffer.finish().unwrap();
        assert_eq!(code, [0xeb, 3, 0x90, 0xeb, 0]);
    }

    #[test]
    fn a_jump_to_the_next_instruction_is_dropped() {
        // Emits a jump to a label that is bound right after it, with `between` in between, and returns the code's size.
        fn size_with(between: impl Fn(&mut CodeBuffer)) -> usize {
            let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
            let mut buffer = CodeBuffer::new(&mut code, &work);
            let label = buffer.new_label();
            buffer.emit_u32(0x1400_0000);
            buffer.add_fixup(label, 0, FixupKind::A64Branch26);
            buffer.emit_u32(0x1400_0000);
            buffer.add_fixup(label, 4, FixupKind::A64Branch26);
            buffer.note_jump(4, label);
            between(&mut buffer);
            buffer.bind(label);
            buffer.finish().unwrap().len()
        }
        assert_eq!(size_with(|_| {}), 4);
        assert_eq!(size_with(|buffer| buffer.keep_last_jump()), 8);
        assert_eq!(size_with(|buffer| buffer.align_with(8, 0)), 8);
        assert_eq!(size_with(|buffer| buffer.emit_u32(0)), 12);
        assert_eq!(
            size_with(|buffer| {
                let other = buffer.new_label();
                buffer.bind(other);
            }),
            8
        );
    }

    #[test]
    fn unbound_label_fails() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        let label = buffer.new_label();
        buffer.emit_u32(0x1400_0000);
        buffer.add_fixup(label, 0, FixupKind::A64Branch26);
        assert_eq!(buffer.finish(), Err(AsmError::UnboundLabel));
    }

    #[test]
    fn unreferenced_unbound_label_is_fine() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        let _ = buffer.new_label();
        buffer.emit_u8(0xc3);
        assert_eq!(buffer.finish(), Ok(&[0xc3][..]));
    }

    #[test]
    fn out_of_range_reference_fails() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        let label = buffer.new_label();
        buffer.emit_bytes(&[0xeb, 0]);
        buffer.add_fixup(label, 1, FixupKind::X86Rel8);
        buffer.emit_bytes(&[0x90; 128]);
        buffer.bind(label);
        assert_eq!(buffer.finish(), Err(AsmError::BranchOutOfRange));
    }

    #[test]
    fn patch_checks_the_displacement_before_writing() {
        for kind in [
            FixupKind::X86Rel8,
            FixupKind::X86Rel32,
            FixupKind::A64Branch26,
            FixupKind::A64Branch19,
            FixupKind::A64Branch14,
            FixupKind::A64Adr21,
        ] {
            let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
            let mut buffer = CodeBuffer::new(&mut code, &work);
            buffer.emit_u32(0);

            let last = kind.origin(0) + kind.max_forward_distance() as usize;
            buffer.patch(0, kind, last);
            assert!(buffer.error.is_none());
            let patched = buffer.read_u32(0);
            assert_ne!(patched, 0);

            buffer.patch(0, kind, last + 1);
            assert_eq!(buffer.read_u32(0), patched);
            assert_eq!(buffer.finish(), Err(AsmError::BranchOutOfRange));
        }
    }

    #[test]
    fn rel8_reaches_exactly_its_range() {
        assert!(FixupKind::X86Rel8.reaches(1, 2 + 127));
        assert!(!FixupKind::X86Rel8.reaches(1, 2 + 128));
        assert!(FixupKind::X86Rel8.reaches(200, 201 - 128));
        assert!(!FixupKind::X86Rel8.reaches(200, 201 - 129));
        assert!(FixupKind::A64Branch14.reaches(0, 32764));
        assert!(!FixupKind::A64Branch14.reaches(0, 32768));
        assert!(FixupKind::A64Branch14.reaches(32768, 0));
        assert!(!FixupKind::A64Branch14.reaches(32772, 0));
    }

    #[test]
    fn alignment_pads_with_filler() {
        let (mut code, work) = (crate::asm::test_code(), crate::asm::test_work());
        let mut buffer = CodeBuffer::new(&mut code, &work);
        buffer.emit_u8(0xc3);
        buffer.align_with(8, 0xcc);
        assert_eq!(
            buffer.finish().unwrap(),
            [0xc3, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]
        );
    }
}
