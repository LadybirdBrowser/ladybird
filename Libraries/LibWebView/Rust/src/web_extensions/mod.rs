/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebExtensions, as the browser loads them.

pub mod action;
pub mod alarms;
pub mod api;
pub mod bookmarks;
pub mod browser_settings;
mod browsing_data;
pub mod commands;
pub mod content_scripts;
pub mod cookies;
mod declarative_net_request;
pub mod dns;
pub mod downloads;
pub mod extension_files;
pub mod extension_uuids;
pub mod ffi;
#[cfg(test)]
mod ffi_test_stubs;
pub mod history;
mod identity;
pub mod installed;
pub mod management;
pub mod manifest;
pub mod menus;
pub mod messages;
pub mod native_messaging;
pub mod permission_text;
pub mod permissions;
pub mod popup;
pub mod profile_files;
pub mod proxy;
pub mod registered_content_scripts;
pub mod registry;
pub mod resource_path;
pub mod response_filters;
pub mod scripting;
pub mod sessions;
pub mod sidebar;
mod signature;
pub mod storage;
pub mod tabs;
pub mod toolbar;
pub mod toolbar_pins;
pub mod ui_text;
pub mod web_accessible_resources;
pub mod web_navigation;
pub mod web_request;
pub mod window_model;
pub mod windows;
pub mod zip_archive;

/// The URL that the text is, if it is one.
fn parse_url(text: &str) -> Option<liburl_rust::Url> {
    liburl_rust::basic_parse(text, liburl_rust::BasicParseOptions::new())
}
