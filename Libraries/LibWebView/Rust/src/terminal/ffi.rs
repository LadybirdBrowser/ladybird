/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's TerminalWebView drives the terminal. It performs the actions there are after
//! every call that may lead to some.

use std::fs::File;
use std::os::fd::BorrowedFd;

use super::{
    Action, Bitmap, FromUrlPrompt, KeyEvent, MouseEvent, Page, PaneGeometry, Point, Rect, Size, Terminal, Viewport,
};
use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

pub struct FfiTerminal {
    terminal: Terminal,
    /// Lends its text to C++.
    action: Option<Action>,
}

/// What the view is to do, with text that lives until the next call.
#[repr(C, u8)]
pub enum TerminalAction {
    /// Nothing more until the next call that may lead to an action.
    Nothing,
    SendMouseEvent(MouseEvent),
    SendKeyEvent(KeyEvent),
    CommitText(FfiBytes),
    SetFocus(bool),
    /// If the text is not a URL, the view shows a notice that says so.
    OpenUrlFromPrompt(FfiBytes),
    OpenUrlFromCommand(FfiBytes),
    Reload,
    TraverseHistory(i32),
    SetViewportSize(Size),
    ScheduleFrame,
    /// Calls `webview_terminal_dismiss_notice()` in a while, unless this comes again before.
    StartNoticeTimer,
    StopNoticeTimer,
    Quit,
}

impl From<&Action> for TerminalAction {
    fn from(action: &Action) -> Self {
        let lend = |text: &String| FfiBytes::from_slice(text.as_bytes());
        match action {
            Action::SendMouseEvent(event) => Self::SendMouseEvent(*event),
            Action::SendKeyEvent(event) => Self::SendKeyEvent(*event),
            Action::CommitText(text) => Self::CommitText(lend(text)),
            Action::SetFocus(has_focus) => Self::SetFocus(*has_focus),
            Action::OpenUrl(text, FromUrlPrompt::Yes) => Self::OpenUrlFromPrompt(lend(text)),
            Action::OpenUrl(text, FromUrlPrompt::No) => Self::OpenUrlFromCommand(lend(text)),
            Action::Reload => Self::Reload,
            Action::TraverseHistory(delta) => Self::TraverseHistory(*delta),
            Action::SetViewportSize(size) => Self::SetViewportSize(*size),
            Action::ScheduleFrame => Self::ScheduleFrame,
            Action::StartNoticeTimer => Self::StartNoticeTimer,
            Action::StopNoticeTimer => Self::StopNoticeTimer,
            Action::Quit => Self::Quit,
        }
    }
}

/// The size in pixels of the part of the pane that shows the page.
#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_page_pixel_size(pane: PaneGeometry, has_status_line: bool) -> Size {
    abort_on_panic(|| pane.page_pixel_size(has_status_line))
}

/// Puts the terminal in the modes that the view needs. Returns null if there is no descriptor left to write to it with.
///
/// # Safety
/// `descriptor` must be open, and be that of a terminal.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_create(
    descriptor: i32,
    pane: PaneGeometry,
    always_shows_status_line: bool,
) -> *mut FfiTerminal {
    abort_on_panic(|| {
        // SAFETY: The caller keeps the descriptor open for the call.
        let output = unsafe { BorrowedFd::borrow_raw(descriptor) }.try_clone_to_owned();
        output.map_or(std::ptr::null_mut(), |output| {
            Box::into_raw(Box::new(FfiTerminal {
                terminal: Terminal::new(Box::new(File::from(output)), pane, always_shows_status_line),
                action: None,
            }))
        })
    })
}

/// # Safety
/// `terminal` must come from `webview_terminal_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_destroy(terminal: *mut FfiTerminal) {
    // SAFETY: The caller gives back what Box::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Box::from_raw(terminal) }));
}

/// Puts the terminal back in the modes that it had.
#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_leave(terminal: &mut FfiTerminal) {
    abort_on_panic(|| terminal.terminal.leave());
}

/// What the view is to do next, once it did what this returned before.
#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_next_action(terminal: &mut FfiTerminal, viewport: Viewport) -> TerminalAction {
    abort_on_panic(|| {
        terminal.action = terminal.terminal.next_action(viewport);
        terminal
            .action
            .as_ref()
            .map_or(TerminalAction::Nothing, TerminalAction::from)
    })
}

/// Takes in bytes that the terminal sent.
///
/// # Safety
/// `bytes` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_receive(terminal: &mut FfiTerminal, bytes: FfiBytes) {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| terminal.terminal.receive(unsafe { bytes.as_slice() }));
}

/// Shows what page the view has in the status line. Leads to no action.
///
/// # Safety
/// The arguments must lend their bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_set_page(
    terminal: &mut FfiTerminal,
    url: FfiBytes,
    title: FfiBytes,
    is_loading: bool,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let (url, title) = unsafe { (url.to_string_lossy(), title.to_string_lossy()) };
        terminal.terminal.set_page(Page { url, title, is_loading });
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_set_pane_geometry(terminal: &mut FfiTerminal, pane: PaneGeometry) {
    abort_on_panic(|| terminal.terminal.set_pane_geometry(pane));
}

/// Remembers a part of the page that changed, for the next frame that is drawn.
#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_add_damage(terminal: &mut FfiTerminal, x: i32, y: i32, width: i32, height: i32) {
    abort_on_panic(|| {
        terminal.terminal.add_damage(Rect {
            position: Point { x, y },
            size: Size { width, height },
        });
    });
}

/// Draws a bitmap with four bytes a pixel.
///
/// # Safety
/// `pixels` must lend the rows of a bitmap of the size for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_draw_frame(
    terminal: &mut FfiTerminal,
    pixels: FfiBytes,
    bytes_per_row: usize,
    size: Size,
    red_comes_first: bool,
) {
    abort_on_panic(|| {
        terminal.terminal.draw_frame(&Bitmap {
            // SAFETY: The caller lends the pixels.
            pixels: unsafe { pixels.as_slice() },
            bytes_per_row,
            size,
            red_comes_first,
        });
    });
}

/// Shows the text in the status line for a while. Where that is hidden, it goes to the log, unless it is about what the
/// user entered in the URL prompt.
///
/// # Safety
/// `notice` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_terminal_show_notice(
    terminal: &mut FfiTerminal,
    notice: FfiBytes,
    from_prompt: FromUrlPrompt,
) {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| {
        terminal
            .terminal
            .show_notice(unsafe { notice.to_string_lossy() }, from_prompt);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_terminal_dismiss_notice(terminal: &mut FfiTerminal) {
    abort_on_panic(|| terminal.terminal.dismiss_notice());
}
