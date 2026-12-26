/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The 2D canvas contexts, with the attributes and operations of each of their mixins in the module of its IDL file,
//! the objects that they draw with, the images that they and WebGL read and write the pixels of, and the operations of
//! a path that Path2D and the contexts share. The state that the contexts share is in crate::canvas_2d. The message
//! ports and channels of web messaging, the broadcast channels, server-sent events, Web Storage and the text, audio
//! and video tracks of media elements are here as well.

pub(crate) mod canvas_path;
pub(crate) mod color_stops;
pub(crate) mod predefined_color_space;

// What follows runs on the JS runtime, which the tests of the crate do not link.
#[cfg(not(test))]
pub(crate) mod animation_frame_callbacks;
#[cfg(not(test))]
pub(crate) mod async_wait_hooks;
#[cfg(not(test))]
pub(crate) mod audio_track;
#[cfg(not(test))]
pub(crate) mod audio_track_list;
#[cfg(not(test))]
pub(crate) mod autocomplete_element;
#[cfg(not(test))]
pub(crate) mod bar_prop;
#[cfg(not(test))]
pub(crate) mod before_unload_event;
#[cfg(not(test))]
pub(crate) mod broadcast_channel;
#[cfg(not(test))]
pub(crate) mod browsing_context;
#[cfg(not(test))]
pub(crate) mod callback_map;
#[cfg(not(test))]
pub(crate) mod canvas_bitmap;
#[cfg(not(test))]
pub(crate) mod canvas_compositing;
#[cfg(not(test))]
pub(crate) mod canvas_draw_image;
#[cfg(not(test))]
pub(crate) mod canvas_draw_path;
#[cfg(not(test))]
pub(crate) mod canvas_fill_stroke_styles;
#[cfg(not(test))]
pub(crate) mod canvas_filters;
#[cfg(not(test))]
pub(crate) mod canvas_gradient;
#[cfg(not(test))]
pub(crate) mod canvas_image_data;
#[cfg(not(test))]
pub(crate) mod canvas_image_smoothing;
#[cfg(not(test))]
pub(crate) mod canvas_path_drawing_styles;
#[cfg(not(test))]
pub(crate) mod canvas_pattern;
#[cfg(not(test))]
pub(crate) mod canvas_rect;
#[cfg(not(test))]
pub(crate) mod canvas_rendering_context2d;
#[cfg(not(test))]
pub(crate) mod canvas_rendering_context2d_settings;
#[cfg(not(test))]
pub(crate) mod canvas_settings;
#[cfg(not(test))]
pub(crate) mod canvas_shadow_styles;
#[cfg(not(test))]
pub(crate) mod canvas_state;
#[cfg(not(test))]
pub(crate) mod canvas_text;
#[cfg(not(test))]
pub(crate) mod canvas_text_drawing_styles;
#[cfg(not(test))]
pub(crate) mod canvas_transform;
#[cfg(not(test))]
pub(crate) mod chrome_object;
#[cfg(not(test))]
pub(crate) mod close_event;
#[cfg(not(test))]
pub(crate) mod close_watcher;
#[cfg(not(test))]
pub(crate) mod command_event;
#[cfg(not(test))]
pub(crate) mod console_input_completion;
#[cfg(not(test))]
pub(crate) mod cors_setting_attribute;
#[cfg(not(test))]
pub(crate) mod create_image_bitmap;
#[cfg(not(test))]
pub(crate) mod cross_origin;
#[cfg(not(test))]
pub(crate) mod custom_element_algorithms;
#[cfg(not(test))]
pub(crate) mod custom_element_reactions;
#[cfg(not(test))]
pub(crate) mod custom_element_registry;
#[cfg(not(test))]
pub(crate) mod custom_state_set;
#[cfg(not(test))]
pub(crate) mod data_transfer;
#[cfg(not(test))]
pub(crate) mod data_transfer_item;
#[cfg(not(test))]
pub(crate) mod data_transfer_item_list;
#[cfg(not(test))]
pub(crate) mod debug_output;
#[cfg(not(test))]
pub(crate) mod decoded_image_data;
#[cfg(not(test))]
pub(crate) mod dedicated_worker_global_scope;
#[cfg(not(test))]
pub(crate) mod devtools_console;
#[cfg(not(test))]
pub(crate) mod devtools_object_table;
#[cfg(not(test))]
pub(crate) mod diagnostic_hooks;
#[cfg(not(test))]
pub(crate) mod dom_parser;
#[cfg(not(test))]
pub(crate) mod dom_string_list;
#[cfg(not(test))]
pub(crate) mod dom_string_map;
#[cfg(not(test))]
pub(crate) mod drag_and_drop;
#[cfg(not(test))]
pub(crate) mod drag_data_store;
#[cfg(not(test))]
pub(crate) mod drag_event;
#[cfg(not(test))]
pub(crate) mod element_internals;
#[cfg(not(test))]
pub(crate) mod embedder_policy;
#[cfg(not(test))]
pub(crate) mod environments;
#[cfg(not(test))]
pub(crate) mod error_event;
#[cfg(not(test))]
pub(crate) mod event_loop;
#[cfg(not(test))]
pub(crate) mod event_source;
#[cfg(not(test))]
pub(crate) mod exception_reporting;
#[cfg(not(test))]
pub(crate) mod exports;
#[cfg(not(test))]
pub(crate) mod external;
#[cfg(not(test))]
pub(crate) mod fetch_client;
#[cfg(not(test))]
pub(crate) mod fetching;
#[cfg(not(test))]
pub(crate) mod file_input;
#[cfg(not(test))]
pub(crate) mod finalization_registry_cleanup;
#[cfg(not(test))]
pub(crate) mod form_associated_element;
#[cfg(not(test))]
pub(crate) mod form_data_event;
#[cfg(not(test))]
pub(crate) mod form_submission;
#[cfg(not(test))]
pub(crate) mod global_event_handlers;
#[cfg(not(test))]
pub(crate) mod hash_change_event;
#[cfg(not(test))]
pub(crate) mod history;
#[cfg(not(test))]
pub(crate) mod history_step_application;
#[cfg(not(test))]
pub(crate) mod host_hooks;
#[cfg(not(test))]
pub(crate) mod html_all_collection;
#[cfg(not(test))]
pub(crate) mod html_anchor_element;
#[cfg(not(test))]
pub(crate) mod html_area_element;
#[cfg(not(test))]
pub(crate) mod html_audio_element;
#[cfg(not(test))]
pub(crate) mod html_base_element;
#[cfg(not(test))]
pub(crate) mod html_button_element;
#[cfg(not(test))]
pub(crate) mod html_canvas_element;
#[cfg(not(test))]
pub(crate) mod html_constructor;
#[cfg(not(test))]
pub(crate) mod html_data_list_element;
#[cfg(not(test))]
pub(crate) mod html_dialog_element;
#[cfg(not(test))]
pub(crate) mod html_element;
#[cfg(not(test))]
pub(crate) mod html_embed_element;
#[cfg(not(test))]
pub(crate) mod html_field_set_element;
#[cfg(not(test))]
pub(crate) mod html_form_controls_collection;
#[cfg(not(test))]
pub(crate) mod html_form_element;
#[cfg(not(test))]
pub(crate) mod html_frame_element;
#[cfg(not(test))]
pub(crate) mod html_iframe_element;
#[cfg(not(test))]
pub(crate) mod html_image_element;
#[cfg(not(test))]
pub(crate) mod html_input_element;
#[cfg(not(test))]
pub(crate) mod html_insertion;
#[cfg(not(test))]
pub(crate) mod html_label_element;
#[cfg(not(test))]
pub(crate) mod html_legend_element;
#[cfg(not(test))]
pub(crate) mod html_link_element;
#[cfg(not(test))]
pub(crate) mod html_map_element;
#[cfg(not(test))]
pub(crate) mod html_marquee_element;
#[cfg(not(test))]
pub(crate) mod html_media_element;
#[cfg(not(test))]
pub(crate) mod html_meter_element;
#[cfg(not(test))]
pub(crate) mod html_object_element;
#[cfg(not(test))]
pub(crate) mod html_option_element;
#[cfg(not(test))]
pub(crate) mod html_options_collection;
#[cfg(not(test))]
pub(crate) mod html_or_svg_or_math_ml_element;
#[cfg(not(test))]
pub(crate) mod html_output_element;
#[cfg(not(test))]
pub(crate) mod html_progress_element;
#[cfg(not(test))]
pub(crate) mod html_script_element;
#[cfg(not(test))]
pub(crate) mod html_select_element;
#[cfg(not(test))]
pub(crate) mod html_slot_element;
#[cfg(not(test))]
pub(crate) mod html_style_element;
#[cfg(not(test))]
pub(crate) mod html_table_cell_element;
#[cfg(not(test))]
pub(crate) mod html_table_element;
#[cfg(not(test))]
pub(crate) mod html_table_row_element;
#[cfg(not(test))]
pub(crate) mod html_table_section_element;
#[cfg(not(test))]
pub(crate) mod html_template_element;
#[cfg(not(test))]
pub(crate) mod html_text_area_element;
#[cfg(not(test))]
pub(crate) mod html_title_element;
#[cfg(not(test))]
pub(crate) mod html_track_element;
#[cfg(not(test))]
pub(crate) mod html_video_element;
#[cfg(not(test))]
pub(crate) mod hyperlink_element_utils;
#[cfg(not(test))]
pub(crate) mod image_bitmap;
#[cfg(not(test))]
pub(crate) mod image_bitmap_rendering_context;
#[cfg(not(test))]
pub(crate) mod image_bitmap_rendering_context_settings;
#[cfg(not(test))]
pub(crate) mod image_data;
#[cfg(not(test))]
pub(crate) mod import_map;
#[cfg(not(test))]
pub(crate) mod import_meta;
#[cfg(not(test))]
pub(crate) mod location;
#[cfg(not(test))]
pub(crate) mod location_internal_methods;
#[cfg(not(test))]
pub(crate) mod media_error;
#[cfg(not(test))]
pub(crate) mod media_stream_playback;
#[cfg(not(test))]
pub(crate) mod media_track;
#[cfg(not(test))]
pub(crate) mod message_channel;
#[cfg(not(test))]
pub(crate) mod message_event;
#[cfg(not(test))]
pub(crate) mod message_port;
#[cfg(not(test))]
pub(crate) mod microtask_queue;
#[cfg(not(test))]
pub(crate) mod mime_type;
#[cfg(not(test))]
pub(crate) mod mime_type_array;
#[cfg(not(test))]
pub(crate) mod module_loading;
#[cfg(not(test))]
pub(crate) mod module_map;
#[cfg(not(test))]
pub(crate) mod named_items;
#[cfg(not(test))]
pub(crate) mod navigable;
#[cfg(not(test))]
pub(crate) mod navigable_container;
#[cfg(not(test))]
pub(crate) mod navigable_scrolling;
#[cfg(not(test))]
pub(crate) mod navigate_event;
#[cfg(not(test))]
pub(crate) mod navigation;
#[cfg(not(test))]
pub(crate) mod navigation_activation;
#[cfg(not(test))]
pub(crate) mod navigation_current_entry_change_event;
#[cfg(not(test))]
pub(crate) mod navigation_destination;
#[cfg(not(test))]
pub(crate) mod navigation_history_entry;
#[cfg(not(test))]
pub(crate) mod navigation_params;
#[cfg(not(test))]
pub(crate) mod navigation_precommit_controller;
#[cfg(not(test))]
pub(crate) mod navigation_transition;
#[cfg(not(test))]
pub(crate) mod navigation_type;
#[cfg(not(test))]
pub(crate) mod navigator;
#[cfg(not(test))]
pub(crate) mod navigator_mixins;
#[cfg(not(test))]
pub(crate) mod numbers;
#[cfg(not(test))]
pub(crate) mod offscreen_canvas;
#[cfg(not(test))]
pub(crate) mod offscreen_canvas_base;
#[cfg(not(test))]
pub(crate) mod offscreen_canvas_rendering_context2d;
#[cfg(not(test))]
pub(crate) mod page_swap_event;
#[cfg(not(test))]
pub(crate) mod page_transition_event;
#[cfg(not(test))]
pub(crate) mod path2d;
#[cfg(not(test))]
pub(crate) mod plugin;
#[cfg(not(test))]
pub(crate) mod plugin_array;
#[cfg(not(test))]
pub(crate) mod policy_container;
#[cfg(not(test))]
pub(crate) mod pop_state_event;
#[cfg(not(test))]
pub(crate) mod popover_target_attributes;
#[cfg(not(test))]
pub(crate) mod port_channel;
#[cfg(not(test))]
pub(crate) mod preload_entry;
#[cfg(not(test))]
pub(crate) mod promise_rejection_event;
#[cfg(not(test))]
pub(crate) mod promise_rejection_tracking;
#[cfg(not(test))]
pub(crate) mod radio_node_list;
#[cfg(not(test))]
pub(crate) mod running_scripts;
#[cfg(not(test))]
pub(crate) mod sanitizer;
#[cfg(not(test))]
pub(crate) mod sanitizer_configuration;
#[cfg(not(test))]
pub(crate) mod script_compilation;
#[cfg(not(test))]
pub(crate) mod script_debugger;
#[cfg(not(test))]
pub(crate) mod script_fetch_options;
#[cfg(not(test))]
pub(crate) mod script_interrupter;
#[cfg(not(test))]
pub(crate) mod script_registry;
#[cfg(not(test))]
pub(crate) mod scripts;
pub(crate) mod serialization_tag;
#[cfg(not(test))]
pub(crate) mod session_history_entry;
#[cfg(not(test))]
pub(crate) mod shared_resource_request;
#[cfg(not(test))]
pub(crate) mod shared_worker;
#[cfg(not(test))]
pub(crate) mod shared_worker_global_scope;
#[cfg(not(test))]
pub(crate) mod speculative_html_parser;
#[cfg(not(test))]
pub(crate) mod storage;
#[cfg(not(test))]
pub(crate) mod storage_event;
#[cfg(not(test))]
pub(crate) mod structured_serialize;
#[cfg(not(test))]
pub(crate) mod submit_event;
#[cfg(not(test))]
pub(crate) mod text_control;
#[cfg(not(test))]
pub(crate) mod text_metrics;
#[cfg(not(test))]
pub(crate) mod text_track;
#[cfg(not(test))]
pub(crate) mod text_track_cue;
#[cfg(not(test))]
pub(crate) mod text_track_cue_list;
#[cfg(not(test))]
pub(crate) mod text_track_list;
#[cfg(not(test))]
pub(crate) mod time_ranges;
#[cfg(not(test))]
pub(crate) mod timers;
#[cfg(not(test))]
pub(crate) mod toggle_event;
#[cfg(not(test))]
pub(crate) mod track_event;
#[cfg(not(test))]
pub(crate) mod user_activation;
#[cfg(not(test))]
pub(crate) mod validity_state;
#[cfg(not(test))]
pub(crate) mod video_playback_quality;
#[cfg(not(test))]
pub(crate) mod video_track;
#[cfg(not(test))]
pub(crate) mod video_track_list;
#[cfg(not(test))]
pub(crate) mod visibility_state;
#[cfg(not(test))]
pub(crate) mod visibility_state_entry;
#[cfg(not(test))]
pub(crate) mod window;
#[cfg(not(test))]
pub(crate) mod window_environment_settings_object;
#[cfg(not(test))]
pub(crate) mod window_or_worker_global_scope;
#[cfg(not(test))]
pub(crate) mod window_proxy;
#[cfg(not(test))]
pub(crate) mod worker;
#[cfg(not(test))]
pub(crate) mod worker_debug_console_client;
#[cfg(not(test))]
pub(crate) mod worker_environment_settings_object;
#[cfg(not(test))]
pub(crate) mod worker_global_scope;
#[cfg(not(test))]
pub(crate) mod worker_location;
#[cfg(not(test))]
pub(crate) mod worker_navigator;
#[cfg(not(test))]
pub(crate) mod worklet;
#[cfg(not(test))]
pub(crate) mod xml_serializer;
