/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of HTML elements that Rust runs, see dom/element_steps.rs.

pub(crate) mod accessible_name;
pub(crate) mod all_collection;
pub(crate) mod aria_role;
pub(crate) mod attr_associated;
pub(crate) mod attribute_change_steps;
pub(crate) mod autocomplete;
pub(crate) mod available_images;
pub(crate) mod base;
pub mod bitmap_image;
pub(crate) mod body;
pub(crate) mod box_kinds;
pub(crate) mod button;
pub(crate) mod close_watcher;
pub(crate) mod constraint_validation;
pub(crate) mod data_list;
pub(crate) mod date_time_fields;
pub(crate) mod dates;
pub mod decoded_image;
pub(crate) mod details;
pub(crate) mod dialog;
pub(crate) mod directionality;
pub mod drag_and_drop;
pub(crate) mod field_set;
pub(crate) mod focus;
pub(crate) mod form;
pub(crate) mod form_controls;
pub(crate) mod form_owner;
pub(crate) mod form_submission;
pub(crate) mod fragment_fast_path;
pub(crate) mod frameset;
pub(crate) mod gauges;
pub(crate) mod html_element;
pub(crate) mod hyperlink;
pub mod image;
pub(crate) mod inner_text;
pub(crate) mod input;
pub(crate) mod input_state;
pub(crate) mod label;
pub(crate) mod legend;
pub(crate) mod link;
pub(crate) mod location;
pub(crate) mod map;
pub(crate) mod marquee;
pub(crate) mod media;
pub(crate) mod media_data;
pub(crate) mod meta;
pub(crate) mod microsyntaxes;
pub(crate) mod named_properties;
pub(crate) mod offset_parent;
pub(crate) mod option;
pub(crate) mod options_collection;
pub(crate) mod output;
pub(crate) mod parser;
pub(crate) mod popover;
pub(crate) mod presentational_hints;
pub(crate) mod press_targets;
pub(crate) mod radio_button_group;
pub(crate) mod radio_node_list;
pub(crate) mod reflected_token_lists;
pub(crate) mod script;
pub(crate) mod scroll_into_view;
pub(crate) mod select;
pub(crate) mod select_rendering;
pub(crate) mod selected_content;
pub(crate) mod source;
pub(crate) mod source_set;
pub(crate) mod speculative_html_parser;
pub(crate) mod summary;
pub(crate) mod table;
pub(crate) mod template;
pub(crate) mod text_area;
pub(crate) mod text_control;
pub(crate) mod text_control_editing;
pub(crate) mod text_directive;
mod text_directive_generator;
pub(crate) mod the_end;
pub(crate) mod title;
pub(crate) mod tokenized_features;
pub(crate) mod xml_parser;
