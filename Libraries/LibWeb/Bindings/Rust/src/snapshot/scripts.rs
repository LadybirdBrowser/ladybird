/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classic scripts that functions of the page came with.

use libjs_rust::api::{CellHeader, Gc};
use libsnapshot_rust::{Kind, Rule};

use super::{PageWriter, kind_to_be_written};

pub(super) fn rule_of(_page: &PageWriter<'_>, _script: Gc<CellHeader>) -> Rule {
    Rule::Written(&CLASSIC_SCRIPT)
}

/// FIXME: Write these, https://html.spec.whatwg.org/multipage/webappapis.html#classic-script, whose cells are of C++.
pub(super) static CLASSIC_SCRIPT: Kind = kind_to_be_written("ClassicScript", |_, writer| {
    writer.refuse("a function or a variable of a script");
});
