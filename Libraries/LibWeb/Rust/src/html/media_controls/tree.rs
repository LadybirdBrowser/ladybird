/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::dom::shadow_tree::shadow_tree;

const STYLE_SHEET: &str = include_str!("../media_controls.css");

shadow_tree! {
    pub(super) struct Parts(video: bool, picture_in_picture_player: bool) {
        Style() { text(STYLE_SHEET); }
        Div as container("class" = "container") {
            if video {
                Div("class" = "picture-in-picture-placeholder") {
                    Svg("class" = "picture-in-picture-placeholder-icon", "viewBox" = "0 0 40 30") {
                        SvgRect("class" = "picture-in-picture-placeholder-frame", "x" = "1", "y" = "1", "width" = "38", "height" = "28", "rx" = "4") {}
                        SvgRect("class" = "picture-in-picture-placeholder-window", "x" = "20", "y" = "15", "width" = "16", "height" = "11", "rx" = "2") {}
                    }
                    Span() { text("Playing in picture-in-picture"); }
                    Button as exit_picture_in_picture_button("class" = "exit-picture-in-picture-button") { text("Bring video back"); }
                }
                Div as video_overlay("class" = "video-overlay") {
                    Div as placeholder_circle("class" = "placeholder-circle") {
                        Svg("class" = "placeholder-icon", "viewBox" = "0 0 24 24") {
                            SvgPath("class" = "play-path", "d" = "m6 5 13 7-13 7Z") {}
                        }
                    }
                }
                Div as statistics_panel("class" = "statistics") {
                    Div("class" = "statistics-buttons") {
                        Button as statistics_copy_button("class" = "statistics-copy-button") { text("Copy"); }
                        Button as statistics_close_button("class" = "statistics-close-button", "title" = "Close", "aria-label" = "Close statistics") { text("✕"); }
                    }
                    Div as statistics_content("class" = "statistics-content") {}
                }
            }
            Div as control_bar("class" = "controls") {
                Div as timeline("class" = "timeline") {
                    Div as timeline_track("class" = "timeline-track") {
                        Div as timeline_fill("class" = "timeline-fill") {}
                    }
                }
                Div("class" = "button-bar") {
                    Button as play_button("class" = "control-button play-pause-button") {
                        Svg as play_pause_icon("class" = "icon play-pause-icon", "viewBox" = "0 0 24 24") {
                            SvgPath("class" = "play-path", "d" = "m6 5 13 7-13 7Z") {}
                            SvgPath("class" = "pause-path", "d" = "M14 5h4v14h-4Zm-4 0H6v14h4z") {}
                        }
                    }
                    Span as timestamp("class" = "timestamp") {}
                    Span as duration("class" = "duration") {}
                    Button as mute_button("class" = "control-button mute-button") {
                        Svg("class" = "icon", "viewBox" = "0 0 24 24") {
                            SvgDefs() {
                                SvgClipPath("id" = "muted-clip") {
                                    SvgPath("d" = "M3 0h21v21ZM0 0v24h24z") {}
                                }
                            }
                            SvgPath("class" = "muted-line", "d" = "m5 5 14 14-1.5 1.5-14-14z") {}
                            SvgPath("class" = "volume-high", "d" = "M14 4.08v2.04c2.23.55 4 2.9 4 5.88 0 2.97-1.77 5.33-4 5.88v2.04c3.45-.56 6-3.96 6-7.92s-2.55-7.36-6-7.92Z") {}
                            SvgPath("class" = "volume-low", "d" = "M14 7.67v8.66c.35-.25.66-.55.92-.9A5.7 5.7 0 0 0 16 12c0-1.3-.39-2.5-1.08-3.43a4.24 4.24 0 0 0-.92-.9Z") {}
                            SvgPath("class" = "speaker", "d" = "M4 9v6h4l4 5V4L8 9Z") {}
                        }
                    }
                    Div as volume_area("class" = "volume-area") {
                        Div as volume("class" = "volume") {
                            Div as volume_fill("class" = "volume-fill") {}
                        }
                    }
                    if video && !picture_in_picture_player {
                        Button as fullscreen_button("class" = "control-button fullscreen-button") {
                            Svg as fullscreen_icon("class" = "icon fullscreen-icon", "viewBox" = "0 0 24 24") {
                                SvgPath("class" = "fullscreen-maximize-path", "d" = "M3 3h6v2H5v4H3Zm12 0h6v6h-2V5h-4Zm6 12v6h-6v-2h4v-4ZM3 15v6h6v-2H5v-4Z") {}
                                SvgPath("class" = "fullscreen-minimize-path", "d" = "M9 3v6H3V7h4V3Zm6 0v6h6V7h-4V3ZM3 15h6v6H7v-4H3Zm12 0v6h2v-4h4v-2Z") {}
                            }
                        }
                    }
                }
            }
        }
    }
}
