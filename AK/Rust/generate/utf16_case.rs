/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Derive root case mappings from the Rust toolchain's Unicode data.
//! Store the first few scripts directly and skip entire blocks with no
//! case mappings in the rest of the basic multilingual plane.

use std::fmt::Write;
use std::path::Path;

#[path = "../src/utf16_case/flags.rs"]
mod flags;
use flags::*;

const TABLE_SIZE: usize = 0x590; // Latin through Armenian

// Rust exposes the default case algorithm but not the Case_Ignorable
// property. Distinguish the three possible contexts by putting this
// character immediately before capital sigma, with and without a cased
// predecessor. An ignorable character preserves the earlier context.
// https://www.unicode.org/versions/Unicode17.0.0/core-spec/chapter-3/
fn sigma_context(character: char) -> u32 {
    let mut buffer = [0; 7];
    buffer[0] = b'A';
    let index = 1 + character.encode_utf8(&mut buffer[1..]).len();
    let end = index + 'Σ'.encode_utf8(&mut buffer[index..]).len();
    let text = std::str::from_utf8(&buffer[..end]).unwrap();
    if text[1..].to_lowercase().ends_with('ς') {
        0
    } else if text.to_lowercase().ends_with('ς') {
        CASE_IGNORABLE
    } else {
        UNCASED
    }
}

fn entry(character: char, mapping: impl Iterator<Item = char>, suffixes: &mut Vec<[u16; 2]>) -> u32 {
    let mut units = [0; 3];
    let mut length = 0;
    for mapped in mapping {
        length += mapped.encode_utf16(&mut units[length..]).len();
    }
    let mut entry = u32::from(units[0]);
    if units[..length] != [character as u16] {
        entry |= CHANGED;
    }
    if length > 1 {
        if units[1..].iter().any(|&unit| unit > 255) {
            entry |= WIDE_SUFFIX;
        }
        let index = u8::try_from(suffixes.len()).unwrap();
        entry |= u32::from(index) << SUFFIX_SHIFT;
        entry |= ((length - 1) as u32) << EXTRA_SHIFT;
        suffixes.push([units[1], units[2]]);
    }
    entry
}

// In the supplementary planes case partners have the same high
// surrogate. Generate ranges of low surrogates with the same offset.
#[derive(Default)]
struct Ranges(Vec<(u16, u16, u16, i32)>);

impl Ranges {
    fn add(&mut self, character: char, mut mapping: impl Iterator<Item = char>) {
        let mapped = mapping.next().unwrap();
        assert!(mapping.next().is_none());
        if mapped == character {
            return;
        }
        let mut source = [0; 2];
        let mut target = [0; 2];
        character.encode_utf16(&mut source);
        mapped.encode_utf16(&mut target);
        let [high, low] = source;
        assert_eq!(high, target[0]);
        let delta = i32::from(target[1]) - i32::from(low);
        if let Some((previous, _, last, offset)) = self.0.last_mut()
            && *previous == high
            && *last + 1 == low
            && *offset == delta
        {
            *last = low;
        } else {
            self.0.push((high, low, low, delta));
        }
    }

    fn emit(&self, source: &mut String, name: &str) {
        writeln!(
            source,
            "#[inline] fn {name}(high: u16, low: u16) -> u16 {{ match (high, low) {{"
        )
        .unwrap();
        for &(high, first, last, delta) in &self.0 {
            writeln!(source, "({high}, {first}..={last}) => low {delta:+},").unwrap();
        }
        writeln!(source, "_ => low, }} }}").unwrap();
    }
}

pub(super) fn generate(output_directory: &Path) {
    let mut lower = Vec::new();
    let mut upper = Vec::new();
    let mut suffixes = Vec::new();
    let mut lower_ranges = Ranges::default();
    let mut upper_ranges = Ranges::default();
    let mut changed_blocks = [0u32; 64];
    let mut pages = [0u16; 32];
    let mut context = UNCASED;
    let mut contexts = vec![context >> CONTEXT_SHIFT];

    for character in '\0'..=char::MAX {
        let code_point = character as u32;
        let current = sigma_context(character);
        let changes = !character.to_uppercase().eq([character]) || !character.to_lowercase().eq([character]);
        if (128..=0xffff).contains(&code_point) && changes {
            let page = (code_point >> 7) as usize;
            pages[page / 16] |= 1 << (page % 16);
        }
        if (code_point as usize) < TABLE_SIZE {
            let mut lowercase = entry(character, character.to_lowercase(), &mut suffixes) | current;
            if character == 'Σ' {
                lowercase |= CAPITAL_SIGMA;
            }
            lower.push(lowercase);
            upper.push(entry(character, character.to_uppercase(), &mut suffixes));
            continue;
        }
        if context != current {
            contexts.push((code_point << 2) | (current >> CONTEXT_SHIFT));
            context = current;
        }
        if code_point <= 0xffff {
            if changes {
                assert!(character.to_uppercase().map(char::len_utf16).sum::<usize>() <= 3);
                assert!(character.to_lowercase().map(char::len_utf16).sum::<usize>() <= 3);
                let block = (code_point >> 5) as usize;
                changed_blocks[block / 32] |= 1 << (block % 32);
            }
        } else {
            lower_ranges.add(character, character.to_lowercase());
            upper_ranges.add(character, character.to_uppercase());
        }
    }
    let mut source = String::new();
    writeln!(source, "static LOWER: [u32; {TABLE_SIZE}] = {lower:?};").unwrap();
    writeln!(source, "static UPPER: [u32; {TABLE_SIZE}] = {upper:?};").unwrap();
    writeln!(
        source,
        "static SUFFIXES: [[u16; 2]; {}] = {suffixes:?};",
        suffixes.len()
    )
    .unwrap();
    writeln!(source, "static CONTEXTS: [u32; {}] = {contexts:?};", contexts.len()).unwrap();
    writeln!(source, "static CHANGED_BLOCKS: [u32; 64] = {changed_blocks:?};").unwrap();
    let highs = lower_ranges.0.iter().chain(&upper_ranges.0).map(|range| range.0);
    let first = highs.clone().min().unwrap();
    let last = highs.max().unwrap();
    writeln!(source, "const FIRST_CASED_HIGH: u16 = {first};").unwrap();
    writeln!(source, "const LAST_CASED_HIGH: u16 = {last};").unwrap();
    writeln!(source, "static CASED_PAGES: [u16;32] = {pages:?};").unwrap();
    lower_ranges.emit(&mut source, "lower_supplementary");
    upper_ranges.emit(&mut source, "upper_supplementary");
    std::fs::write(output_directory.join("utf16_case_tables.rs"), source).expect("Failed to write case tables");
}
