/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DOM, https://dom.spec.whatwg.org/

#[cfg(not(test))]
pub(crate) mod abort_controller;
#[cfg(not(test))]
pub(crate) mod abort_signal;
#[cfg(not(test))]
pub(crate) mod abstract_range;
#[cfg(not(test))]
pub(crate) mod adopted_style_sheets;
#[cfg(not(test))]
pub(crate) mod attr;
#[cfg(not(test))]
pub(crate) mod caret_position;
#[cfg(not(test))]
pub(crate) mod character_data;
#[cfg(not(test))]
pub(crate) mod collection;
#[cfg(not(test))]
pub(crate) mod comment;
#[cfg(not(test))]
pub(crate) mod custom_event;
#[cfg(not(test))]
pub(crate) mod document;
#[cfg(not(test))]
pub(crate) mod document_fragment;
#[cfg(not(test))]
pub(crate) mod document_loading;
#[cfg(not(test))]
pub(crate) mod document_or_shadow_root;
#[cfg(not(test))]
pub(crate) mod document_type;
#[cfg(not(test))]
pub(crate) mod dom_event_listener;
#[cfg(not(test))]
pub(crate) mod dom_implementation;
#[cfg(not(test))]
pub(crate) mod dom_token_list;
#[cfg(not(test))]
pub(crate) mod element;
#[cfg(not(test))]
pub(crate) mod event;
#[cfg(not(test))]
pub(crate) mod event_handler_processing;
#[cfg(not(test))]
pub(crate) mod event_handlers;
#[cfg(not(test))]
pub(crate) mod event_hooks;
#[cfg(not(test))]
pub(crate) mod event_listener_invocation;
#[cfg(not(test))]
pub(crate) mod event_target;
#[cfg(not(test))]
pub(crate) mod fragment_directive;
#[cfg(not(test))]
pub(crate) mod html_collection;
#[cfg(not(test))]
pub(crate) mod mutation_observer;
#[cfg(not(test))]
pub(crate) mod mutation_record;
#[cfg(not(test))]
pub(crate) mod named_node_map;
#[cfg(not(test))]
pub(crate) mod node;
#[cfg(not(test))]
pub(crate) mod node_iterator;
#[cfg(not(test))]
pub(crate) mod node_list;
#[cfg(not(test))]
pub(crate) mod processing_instruction;
#[cfg(not(test))]
pub(crate) mod range;
#[cfg(not(test))]
pub(crate) mod shadow_root;
#[cfg(not(test))]
pub(crate) mod static_range;
#[cfg(not(test))]
pub(crate) mod text;
#[cfg(not(test))]
pub(crate) mod tree_walker;
