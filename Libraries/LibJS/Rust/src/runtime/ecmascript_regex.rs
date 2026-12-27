/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The compiled regular expressions of RegExp objects, which call the libregex_rust crate directly, where C++ code goes
//! through the wrappers of Libraries/LibRegex/ECMAScriptRegex.cpp and RustRegex.cpp.

use core::cell::{Ref, RefCell};

use ak::Utf16FlyString;
use libregex_compiler::ast::Flags;
use libregex_rust::regex::Regex;
use libregex_rust::vm::VmResult;
pub use libregex_rust::vm::{CompactMatchPair, MatchPair};

use crate::utf16::Utf16View;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchResult {
    Match,
    NoMatch,
    LimitExceeded,
}

impl MatchResult {
    fn from_vm_result(result: VmResult) -> Self {
        match result {
            VmResult::Match => Self::Match,
            VmResult::NoMatch => Self::NoMatch,
            VmResult::LimitExceeded | VmResult::Interrupted => Self::LimitExceeded,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EcmaScriptCompileFlags {
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub unicode_sets: bool,
    pub sticky: bool,
    pub has_indices: bool,
}

pub struct EcmaScriptNamedCaptureGroup {
    pub name: Utf16FlyString,
    pub index: u32,
}

/// A compiled regular expression. An exec leaves its captures in a buffer that capture() reads until the next exec.
pub struct EcmaScriptRegex {
    regex: Regex,
    named_groups: Vec<EcmaScriptNamedCaptureGroup>,
    capture_buffer: RefCell<Vec<i32>>,
    find_all_buffer: RefCell<Vec<CompactMatchPair>>,
}

impl EcmaScriptRegex {
    pub fn compile(pattern: Utf16View<'_>, flags: EcmaScriptCompileFlags) -> Result<EcmaScriptRegex, String> {
        let rust_flags = Flags {
            global: flags.global,
            ignore_case: flags.ignore_case,
            multiline: flags.multiline,
            dot_all: flags.dot_all,
            unicode: flags.unicode,
            unicode_sets: flags.unicode_sets,
            sticky: flags.sticky,
            has_indices: flags.has_indices,
        };

        let regex = match pattern {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => {
                Regex::compile_latin1(bytes, rust_flags, |error| error.to_string())
            }
            Utf16View::Utf16(code_units) => Regex::compile_utf16(code_units, rust_flags, |error| error.to_string()),
        }?;

        let named_groups = regex
            .named_groups()
            .iter()
            .map(|group| EcmaScriptNamedCaptureGroup {
                name: Utf16FlyString::from_utf8(&group.name),
                index: group.index,
            })
            .collect();

        Ok(EcmaScriptRegex {
            regex,
            named_groups,
            capture_buffer: RefCell::new(Vec::new()),
            find_all_buffer: RefCell::new(Vec::new()),
        })
    }

    /// Execute and fill internal capture buffer.
    /// After a successful call, read results via capture().
    pub fn exec(&self, input: Utf16View<'_>, start_position: usize) -> MatchResult {
        // A single character class has no subcaptures and cannot backtrack. A failed
        // search leaves nothing to read, so touch the capture buffer only for a match.
        if let Some(search) = self.regex.single_code_unit_search() {
            let position = match input {
                Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => search.find(bytes, start_position),
                Utf16View::Utf16(code_units) => search.find(code_units, start_position),
            };
            let Some(position) = position else {
                return MatchResult::NoMatch;
            };
            let mut captures = self.capture_buffer.borrow_mut();
            captures.clear();
            captures.extend_from_slice(&[position as i32, (position + 1) as i32]);
            return MatchResult::Match;
        }

        let slots = self.total_groups() as usize * 2;
        let mut capture_buffer = self.capture_buffer.borrow_mut();
        capture_buffer.resize(slots, 0);
        let result = match input {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => {
                self.regex.exec_into_latin1(bytes, start_position, &mut capture_buffer)
            }
            Utf16View::Utf16(code_units) => self.regex.exec_into(code_units, start_position, &mut capture_buffer),
        };
        MatchResult::from_vm_result(result)
    }

    /// Where capture group `group` of the last exec() matched, or nothing if it did not participate.
    pub fn capture(&self, group: u32) -> Option<MatchPair> {
        let capture_buffer = self.capture_buffer.borrow();
        let first_slot = group as usize * 2;
        let slots = capture_buffer.get(first_slot..first_slot + 2)?;
        Some(MatchPair {
            start: usize::try_from(slots[0]).ok()?,
            end: usize::try_from(slots[1]).ok()?,
        })
    }

    /// The start and end of each capture group of the last exec(), which must have matched, group 0 first. Both are -1
    /// for a group that did not participate.
    pub fn capture_slots(&self) -> Ref<'_, [i32]> {
        Ref::map(self.capture_buffer.borrow(), Vec::as_slice)
    }

    /// The whole match of the last exec(), which must have matched.
    pub fn whole_match(&self) -> MatchPair {
        self.capture(0).expect("a match captures group 0")
    }

    /// Test for a match without filling capture buffer.
    pub fn test(&self, input: Utf16View<'_>, start_position: usize) -> MatchResult {
        let result = match input {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => self.regex.test_latin1(bytes, start_position),
            Utf16View::Utf16(code_units) => self.regex.test(code_units, start_position),
        };
        MatchResult::from_vm_result(result)
    }

    /// Number of numbered capture groups (excluding group 0).
    pub fn capture_count(&self) -> u32 {
        self.regex.capture_count()
    }

    /// Total number of capture groups including group 0.
    pub fn total_groups(&self) -> u32 {
        self.regex.capture_count() + 1
    }

    /// Named capture groups with their indices.
    pub fn named_groups(&self) -> &[EcmaScriptNamedCaptureGroup] {
        &self.named_groups
    }

    /// Find all non-overlapping matches, or nothing when the step limit was exceeded or a match is past u32 offsets.
    pub fn find_all(&self, input: Utf16View<'_>, start_position: usize) -> Option<Ref<'_, [CompactMatchPair]>> {
        {
            let mut find_all_buffer = self.find_all_buffer.borrow_mut();
            find_all_buffer.clear();
            match input {
                Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => {
                    self.regex.find_all_latin1(bytes, start_position, &mut find_all_buffer)
                }
                Utf16View::Utf16(code_units) => self.regex.find_all(code_units, start_position, &mut find_all_buffer),
            }
            .ok()?;
        }
        Some(Ref::map(self.find_all_buffer.borrow(), Vec::as_slice))
    }
}
