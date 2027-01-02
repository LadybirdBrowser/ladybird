/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The derives of libsnapshot_rust's Snapshot and SnapshotField, SnapshotInParts and SnapshotFlags.

mod expansion;

use proc_macro::TokenStream;
use quote::quote;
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
/// - `#[snapshot(refused = "a song of the radio")]`: it is not in the file, and a page in which it is set is refused, for the
///   reason given.
/// - `#[snapshot(waits_for = "a download")]`: the same for what is only set while something is under way, so that the page is
///   only refused for now.
///
/// `#[snapshot("encoding", with = SavedEncoding)]` writes the value as one of another type, which says with StandsFor how
/// it gets from one to the other and back. This is for a type of another crate, or for one that keeps its state in a form
/// of its own.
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

/// For a type whose state no record has as a whole, such as the core of a node. Each field has to say what becomes of
/// it, or the type does not compile:
/// - `#[snapshot(in_part = Record::field)]`: the file has it in this field of a struct that derives Snapshot. If
///   several records have it, one of them is enough. The compiler checks that files have that field, but not that it gets
///   its value from this one.
/// - `#[snapshot(made_again = "by what")]`: it is not in the file, as a loaded page gets it back without that. Nothing
///   checks this, so the text has to be good enough to find out whether it is true.
/// - `#[snapshot(refused = "what it is")]`: a page in which it is set is not saved, for the reason given. This is the
///   answer for everything that nobody has thought about yet. AtRest says when a field is set: when it is not zero,
///   false or empty. That is wrong for a field that starts out as something else, which needs a type with an AtRest of
///   its own.
/// - `#[snapshot(waits_for = "what it is")]`: the same, for what is over a little later.
/// - `#[snapshot(flags = Flags)]`: it is a word of flags, which say it for themselves. See SnapshotFlags.
/// - `#[snapshot(in_parts)]`: the type of the field derives this, too.
///
/// What writes the records has to call refuse_what_files_lack(), as nothing refuses a page before that.
#[proc_macro_derive(SnapshotInParts, attributes(snapshot))]
pub fn derive_snapshot_in_parts(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expansion::in_parts::expand(&input)
        .unwrap_or_else(|errors| {
            let errors = errors.into_compile_error();
            let implementation = expansion::in_parts::implementation(&input, &[]);
            quote!(#errors #implementation)
        })
        .into()
}

/// For an enum with a variant for each flag of a word, whose type is that of `#[repr(u8)]`. The flags can be constants
/// that are there already, as in `IsConnected = NODE_IS_CONNECTED`.
///
/// Each variant has to say what becomes of the flag, with the words of SnapshotInParts, or `#[snapshot("name")]` if the
/// file has it under this name. The record then has the word as a SavedFlags. A flag of the word that has no variant
/// refuses a page in which it is set.
#[proc_macro_derive(SnapshotFlags, attributes(snapshot))]
pub fn derive_snapshot_flags(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expansion::in_parts::expand_flags(&input)
        .unwrap_or_else(|errors| {
            let errors = errors.into_compile_error();
            let implementation = expansion::in_parts::implementation_of_flags(&input, &[]);
            quote!(#errors #implementation)
        })
        .into()
}
