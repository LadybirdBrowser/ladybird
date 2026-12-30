/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The page of a Picture-in-Picture window.

use ak::Utf16String;

use crate::dom::entry_node::{EntryNode, LentNode};
use crate::dom::pre_insert::append;
use crate::html::html_video_element::set_visual_source;
use crate::html::parser::{ParserScriptingMode, parse_html_fragment};

const STYLE_SHEET: &str = include_str!("picture_in_picture_player.css");

/// Makes the document whose body element `body` is a player, whose video shows the frames of `source`, the video in
/// Picture-in-Picture, and plays it through its controls.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_create_picture_in_picture_player(body: EntryNode<'_>, source: &LentNode) {
    let (mut main_thread, body) = body.enter();
    let source = source.hold(&main_thread);

    let markup = format!("<style>{STYLE_SHEET}</style><video class=\"video\" controls></video>");
    let fragment = parse_html_fragment(
        &mut main_thread,
        body,
        Utf16String::from_utf8(&markup).as_units().into(),
        false,
        ParserScriptingMode::Inert,
        false,
        None,
    );
    let video = fragment.last_child().expect("the markup ends with the video");
    append(&mut main_thread, body, fragment);
    set_visual_source(&mut main_thread, video, Some(source));
}
