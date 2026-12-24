/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The algorithms of the editing specification, over the DOM.
//! https://w3c.github.io/editing/docs/execCommand/

pub mod algorithms;
pub(crate) mod clipboard;
pub(crate) mod command_table;
pub(crate) mod command_values;
pub mod commands;
pub mod composition;
pub mod deletion;
pub mod document_editing;
pub mod exec_command;
pub mod formatting;
pub mod history;
pub(crate) mod insertion;
pub(crate) mod replacement;
pub mod spelling;
pub mod text_replacement;
pub(crate) mod visible_position;
pub mod writing_suggestions;
