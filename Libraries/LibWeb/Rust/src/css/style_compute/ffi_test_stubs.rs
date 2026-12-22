/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The standalone cargo test binary has no C++ side, so release callbacks are
//! stubbed out here.

use crate::css::style::reaction_application::{HostElement, HostStyleReactionApplication};

#[unsafe(no_mangle)]
extern "C" fn web_css_style_reaction_element(
    _application: *mut HostStyleReactionApplication,
    _node: u32,
) -> crate::css::style::reaction_application::FfiReactionElement {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_run_style_update(_application: *mut HostStyleReactionApplication, _flown: bool) {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_has_pending_style_update(_application: *mut HostStyleReactionApplication) -> bool {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_note_style_update_has_reactions(_application: *mut HostStyleReactionApplication) {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_sample_animations_for_style_update(_application: *mut HostStyleReactionApplication) {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_sample_undisplayed_animations_for_read(
    _application: *mut HostStyleReactionApplication,
    _element: *mut HostElement,
) {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
extern "C" fn web_css_begin_style_update_pass(_application: *mut HostStyleReactionApplication, _first: bool) {
    unreachable!("no unit test applies style reactions");
}
#[unsafe(no_mangle)]
unsafe extern "C" fn ladybird_gfx_decoded_image_frame_retain(
    frame: *const std::ffi::c_void,
    out_snapshot: *mut libgfx_rust::image_frame::FfiImageFrameSnapshot,
) -> *mut std::ffi::c_void {
    // Test frames are dangling pointers; their address stands in for the id.
    unsafe {
        *out_snapshot = libgfx_rust::image_frame::FfiImageFrameSnapshot {
            id: frame as usize as u64,
            ..Default::default()
        }
    };
    frame.cast_mut()
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_decoded_image_frame_release(_frame: *mut std::ffi::c_void) {}
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_structural_epoch() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_display_list_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}
#[unsafe(no_mangle)]
extern "C" fn unicode_layout_segmenter_destroy(_handle: *mut std::ffi::c_void) {}
