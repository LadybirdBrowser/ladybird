/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Alternations of many literals, as in /(cat|dog|...)/, indexed by the ASCII character that the input has.
//!
//! A chain of `Split` instructions tries one alternative after another, and most of them fail at their first character.
//! The index leaves only the alternatives that can start with the current character, in their order in the pattern.

use crate::bytecode::Instruction;
use crate::bytecode::Program;
use crate::vm::first_char_at;
use libunicode_rust::character_types::get_case_closure;

const MIN_INDEXED_ALTERNATIVES: usize = 8;

/// The data of a `LiteralAlternatives` instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralAlternatives {
    /// The targets of the `Split` that tries all alternatives, for characters outside of ASCII.
    pub prefer: u32,
    pub other: u32,
    /// Where the alternatives that can start with each ASCII character are tried, or u32::MAX if there are none, which
    /// is past the last instruction and so does not match.
    pub starts_by_ascii_character: [u32; 128],
}

struct Alternative {
    start: u32,
    /// The ASCII characters that the alternative can start with, as a bitmap.
    first_characters: u128,
}

/// The ASCII characters that match the literal `character`, as a bitmap.
pub(crate) fn ascii_characters_equal_to(character: u32, ignore_case: bool) -> u128 {
    let mut case_closure = [character; 16];
    let count = if ignore_case {
        get_case_closure(character, &mut case_closure)
    } else {
        1
    };
    case_closure[..count]
        .iter()
        .filter(|&&equivalent| equivalent < 0x80)
        .fold(0, |ascii, equivalent| ascii | 1 << equivalent)
}

impl Alternative {
    fn at(program: &Program, start: u32) -> Option<Self> {
        let (first_character, ignore_case) = first_char_at(program, start as usize)?;
        Some(Self {
            start,
            first_characters: ascii_characters_equal_to(first_character, ignore_case),
        })
    }

    fn can_start_with(&self, ascii_character: usize) -> bool {
        self.first_characters & (1 << ascii_character) != 0
    }
}

/// Replaces the first `Split` of each chain that tries many literals by a `LiteralAlternatives`.
pub(crate) fn index_literal_alternatives(program: &mut Program) {
    let instruction_count = program.instructions.len();
    if instruction_count < 2 * MIN_INDEXED_ALTERNATIVES {
        return;
    }

    let mut continues_a_chain = vec![false; instruction_count];
    for pc in 0..instruction_count {
        let Instruction::Split { prefer, other } = program.instructions[pc] else {
            continue;
        };
        if other as usize > pc && (other as usize) < instruction_count {
            continues_a_chain[other as usize] = true;
        }
        if continues_a_chain[pc] {
            continue;
        }
        if let Some(alternatives) = literal_alternatives_of_chain(program, pc) {
            let starts_by_ascii_character = emit_chains_by_ascii_character(program, &alternatives);
            program.instructions[pc] = Instruction::LiteralAlternatives(program.literal_alternatives.len() as u32);
            program.literal_alternatives.push(LiteralAlternatives {
                prefer,
                other,
                starts_by_ascii_character,
            });
        }
    }
    program.instructions.shrink_to_fit();
    program.literal_alternatives.shrink_to_fit();
}

/// The alternatives of the chain that starts with the `Split` at `pc`, if they are many and all start with a literal.
fn literal_alternatives_of_chain(program: &Program, mut pc: usize) -> Option<Vec<Alternative>> {
    let mut alternatives = Vec::new();
    while let Some(&Instruction::Split { prefer, other }) = program.instructions.get(pc)
        && other as usize > pc
    {
        alternatives.push(Alternative::at(program, prefer)?);
        pc = other as usize;
    }
    alternatives.push(Alternative::at(program, pc as u32)?);
    (alternatives.len() >= MIN_INDEXED_ALTERNATIVES).then_some(alternatives)
}

/// Emits a chain of the alternatives that can start with each ASCII character, and returns where each chain starts.
fn emit_chains_by_ascii_character(program: &mut Program, alternatives: &[Alternative]) -> [u32; 128] {
    let mut starts = [u32::MAX; 128];
    for character in 0..starts.len() {
        let uppercase = usize::from((character as u8).to_ascii_uppercase());
        let both_cases_start_the_same = alternatives
            .iter()
            .all(|alternative| alternative.can_start_with(character) == alternative.can_start_with(uppercase));
        if character != uppercase && both_cases_start_the_same {
            starts[character] = starts[uppercase];
            continue;
        }

        let candidates: Vec<u32> = alternatives
            .iter()
            .filter(|alternative| alternative.can_start_with(character))
            .map(|alternative| alternative.start)
            .collect();
        starts[character] = match candidates.split_last() {
            None => continue,
            Some((&only, [])) => only,
            Some((&last, rest)) => {
                let first_split = program.current_offset();
                for (index, &prefer) in rest.iter().enumerate() {
                    let is_last_split = index == rest.len() - 1;
                    let other = if is_last_split {
                        last
                    } else {
                        program.current_offset() + 1
                    };
                    program.emit(Instruction::Split { prefer, other });
                }
                first_split
            }
        };
    }
    starts
}
