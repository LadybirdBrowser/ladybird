/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The DOM, whose node and element state this crate defines the layout of. C++ embeds the structures in its DOM
//! objects, which include them from the generated header LibWeb/DOM/RustFFI.h.

pub(crate) mod abstract_element;
pub mod adopt;
pub mod anchor_name_map;
pub mod attr;
pub mod attributes;
pub mod bindings;
pub mod blocking_wheel_handlers;
pub mod box_description;
pub mod character_data;
pub mod child_index;
pub mod clone;
pub mod collection;
pub mod content_blocker;
pub mod cssom_view;
pub(crate) mod devtools_tree;
pub mod direct_getters;
pub mod dispatch;
pub mod document;
pub mod document_highlights;
pub mod document_load_event_delayer;
#[cfg(not(test))]
pub mod document_loading;
pub mod document_shadow_roots;
pub mod editability;
pub mod element;
pub mod element_core;
pub mod element_factory;
pub mod element_interface;
pub mod element_kind_facts;
pub mod element_objects;
pub mod element_steps;
pub(crate) mod element_style;
pub mod element_tree_positions;
pub mod element_visibility;
pub mod entry_node;
pub mod event;
pub mod event_handlers;
pub mod event_listeners;
pub mod event_target;
pub mod find_in_page;
pub mod flat_tree;
pub(crate) mod flown_layout;
pub mod fullscreen;
pub mod highlight_states;
pub mod highlight_styles;
pub mod hooks;
pub mod html_serialization;
pub mod id_map;
pub mod inline_style;
pub mod insert;
pub mod inspector_overlays;
pub mod intersection_observation;
pub mod language;
pub(crate) mod layout_invalidation;
pub mod links;
pub mod list_item_renumbering;
pub mod move_node;
pub mod mutation_observers;
pub mod node;
pub mod node_class;
pub mod node_core;
pub mod node_directory;
pub mod node_interface;
pub mod node_mixins;
pub mod node_object_hooks;
pub mod node_objects;
pub mod node_ref;
pub mod observer_geometry;
pub mod pre_insert;
pub mod prefix;
pub mod promise;
pub mod pseudo_element;
pub mod qualified_name;
pub mod queries;
pub mod range;
pub mod range_contents;
pub mod rare_extras;
pub mod raw_buffer;
pub mod remove;
pub mod render_state_testing;
pub mod replace;
pub mod rooted_nodes;
mod screenshot;
pub mod scroll_hooks;
pub mod selectionchange_event_dispatching;
pub(crate) mod selector_query;
pub mod shadow_root;
pub(crate) mod shadow_tree;
pub mod slots;
mod steps;
pub mod strings;
pub mod subtree_insertion_scope;
pub mod svg_geometry_element;
pub mod svg_graphics_element;
#[cfg(test)]
pub(crate) mod test_tree;
pub(crate) mod text_cursor;
pub mod top_layer;
pub mod trace;
pub mod traversal;
pub(crate) mod tree;
pub mod tree_version;
pub mod user_select;
pub mod view_transition;
pub mod view_transition_tree;
pub mod visual_viewport;
pub mod weak_cells;
pub(crate) mod weak_node;
pub mod xml_serialization;
pub mod xpath;
