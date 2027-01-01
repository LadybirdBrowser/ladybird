/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where in its source code a piece of bytecode came from.

use std::rc::Rc;

use ak::Utf16String;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::source_code::SourceCode;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

#[derive(Clone)]
pub struct SourceRange {
    pub code: Rc<SourceCode>,
    pub start: Position,
}

impl SourceRange {
    pub fn filename(&self) -> &Utf16String {
        self.code.filename()
    }
}

/// A place in code that only messages name, so that a page that is saved does not need the code for it.
#[derive(Snapshot)]
struct NamedPlace {
    #[snapshot("file")]
    filename: Utf16String,
    #[snapshot("the code named the file itself")]
    is_named_by_its_code: bool,
    #[snapshot("line")]
    line: u32,
    #[snapshot("column")]
    column: u32,
}

impl SnapshotField for SourceRange {
    fn wire() -> Wire {
        NamedPlace::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let place = NamedPlace {
            filename: self.filename().clone(),
            is_named_by_its_code: self.code.is_named_by_its_code(),
            line: self.start.line,
            column: self.start.column,
        };
        place.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let NamedPlace {
            filename,
            is_named_by_its_code,
            line,
            column,
        } = NamedPlace::read(loader)?;
        let code = match is_named_by_its_code {
            true => SourceCode::create_for_dynamic_code(Some(filename), &Utf16String::default()),
            false => SourceCode::create(filename, Utf16String::default()),
        };
        Ok(Self {
            code,
            start: Position { line, column },
        })
    }
}
