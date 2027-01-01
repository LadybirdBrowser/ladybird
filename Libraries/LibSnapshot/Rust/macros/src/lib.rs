/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The derive of libsnapshot_rust's Snapshot and SnapshotField.

mod expansion;

use proc_macro::TokenStream;
use syn::{DeriveInput, parse_macro_input};

/// Writes the code that saves and loads a type, from what each of its fields says about itself.
///
/// A struct with `#[snapshot(kind = "Playlist")]` is the state of a kind of cell, and gets Snapshot. Any other struct,
/// and any enum, is a value in the records of others, and gets SnapshotField. `#[snapshot(kind)]` is for the structs that a
/// macro makes: files call the kind what the code calls the struct.
///
/// Each field has to say what becomes of it, or the type does not compile. So nobody can add a field and forget that
/// pages are saved:
/// - `#[snapshot("title")]`: it is in the file, under this name.
/// - `#[snapshot(made_again = "why")]`: it is not in the file, as a loaded page can work it out.
/// - `#[snapshot(made_with_cell = "why")]`: it is not in the file, and what makes a cell of the kind gives it its value.
/// - `#[snapshot(lost = "what")]`: it is not in the file, and script or the user can tell.
/// - `#[snapshot(waits_for = "a download")]`: it is not in the file, as it is only set while something is under way. A page
///   in which it is set is refused for now, for the reason given.
///
/// Any other field that is not in the file starts out as the default of its type, or as `init = EXPRESSION` says. The
/// expression can use `loader`, which is the Loader that reads the page.
///
/// Only the first field of a kind can go without an answer. If its name is `header`, it is written by what makes the
/// cell. If it is `base`, it is the cell that the kind extends, whose own fields come first in the file.
/// `#[snapshot(after = PATH)]` on the type has `PATH(&Self, &mut Loader)` run when every cell of the page has its state. It
/// returns nothing, or a `Result<(), Refusal>` if something can be wrong with the cell.
///
/// A variant of an enum goes by its own name or by `#[snapshot("name")]`, and its fields by theirs. The only field of a
/// variant needs no name, as in `Song(Song)`.
#[proc_macro_derive(Snapshot, attributes(snapshot))]
pub fn derive_snapshot(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expansion::expand(&input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
