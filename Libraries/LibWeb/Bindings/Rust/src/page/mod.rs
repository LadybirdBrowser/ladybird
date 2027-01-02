/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a tab does across the documents that one process hosts of it, for Page/Page.cpp.

pub(crate) mod editing_commands;
pub(crate) mod find_in_page;
pub(crate) mod fullscreen;
pub(crate) mod geolocation;
pub(crate) mod media_context_menu;
pub(crate) mod media_elements;
mod messages_from_browser;
pub(crate) mod notifications;
#[expect(clippy::module_inception, reason = "it mirrors Page/Page.h")]
pub(crate) mod page;
pub(crate) mod page_client;
pub(crate) mod pickers;
pub(crate) mod platform_image;
pub(crate) mod pointers;
pub(crate) mod state;
pub(crate) mod text_services;
pub(crate) mod translation;
pub(crate) mod unfinished_work;

use libjs_rust::api::Vm;
use libweb_rust::dom::bindings::ScriptHook;
use libweb_rust::page::PageHooks;

use crate::dom::document::document_of;
use crate::picture_in_picture::picture_in_picture_controller;

/// What the page does for the algorithms of libweb_rust.
pub(crate) const HOOKS: PageHooks = PageHooks {
    is_webdriver_active: |document| document_of(Vm::of_this_thread(), document).page().is_webdriver_active(),
    show_picker: ScriptHook::new(pickers::show_picker),
    close_input_picker: pickers::close_input_picker,
    request_select_dropdown: pickers::request_select_dropdown,
    close_select_dropdown: pickers::close_select_dropdown,
    request_fullscreen: ScriptHook::new(fullscreen::request_fullscreen_without_promise),
    run_remaining_exit_fullscreen_steps: ScriptHook::new(fullscreen::run_remaining_exit_fullscreen_steps),
    exit_picture_in_picture: ScriptHook::new(picture_in_picture_controller::exit_picture_in_picture_without_promise),
    video_size_did_change: picture_in_picture_controller::video_size_did_change,
    did_drop_highlighted_find_in_page_matches: |document| {
        find_in_page::did_drop_highlighted_matches(&document_of(Vm::of_this_thread(), document));
    },
    clear_active_find_in_page_match: ScriptHook::new(|document| {
        find_in_page::clear_active_match(&document_of(Vm::of_this_thread(), document));
    }),
    queue_editing_tasks: |document, tasks| {
        let vm = Vm::of_this_thread();
        text_services::queue_editing_tasks(vm, &document_of(vm, document), tasks);
    },
    request_spell_check: text_services::request_spell_check,
    is_accepted_spelling_word: text_services::is_accepted_spelling_word,
    request_writing_suggestion: text_services::request_writing_suggestion,
    replace_word_after_typing: ScriptHook::new(text_services::replace_word_after_typing),
    schedule_translation_rescan: translation::schedule_translation_rescan,
    editing_services: |document| text_services::editing_services(&document_of(Vm::of_this_thread(), document)),
};
