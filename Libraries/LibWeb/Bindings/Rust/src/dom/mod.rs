/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOM, https://dom.spec.whatwg.org/

pub(crate) mod abort_controller;
pub(crate) mod abort_signal;
pub(crate) mod abstract_range;
pub(crate) mod adopted_style_sheets;
pub(crate) mod attr;
pub(crate) mod caret_position;
pub(crate) mod character_data;
pub(crate) mod collection;
pub(crate) mod comment;
pub(crate) mod custom_event;
pub(crate) mod devtools_edits;
pub(crate) mod document;
pub(crate) mod document_fragment;
pub(crate) mod document_loading;
pub(crate) mod document_or_shadow_root;
pub(crate) mod document_type;
pub(crate) mod dom_event_listener;
pub(crate) mod dom_implementation;
pub(crate) mod dom_token_list;
pub(crate) mod element;
pub(crate) mod event;
pub(crate) mod event_handler_processing;
pub(crate) mod event_handlers;
pub(crate) mod event_hooks;
pub(crate) mod event_listener_invocation;
pub(crate) mod event_target;
pub(crate) mod fragment_directive;
pub(crate) mod html_collection;
mod incremental_document_parser;
pub(crate) mod inspector_edits;
pub(crate) mod mutation_observer;
pub(crate) mod mutation_record;
pub(crate) mod named_node_map;
pub(crate) mod node;
pub(crate) mod node_iterator;
pub(crate) mod node_list;
pub(crate) mod processing_instruction;
pub(crate) mod range;
pub(crate) mod shadow_root;
pub(crate) mod static_range;
pub(crate) mod text;
pub(crate) mod tree_walker;
