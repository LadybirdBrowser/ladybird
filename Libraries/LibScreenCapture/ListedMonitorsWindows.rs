/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether a handle names a monitor of the desktop, which Hub asks of a monitor that the user chose before it makes a
//! capture item of it, and the ScreenCaptureServer as it watches the monitor. Hub and the server both include this
//! file.

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows::core::BOOL;

/// Whether the system lists the monitor among the displays of the desktop.
pub fn is_listed_monitor(monitor: HMONITOR) -> bool {
    struct Search {
        wanted: HMONITOR,
        is_found: bool,
    }

    unsafe extern "system" fn look_at(monitor: HMONITOR, _: HDC, _: *mut RECT, search: LPARAM) -> BOOL {
        // SAFETY: The search lives for as long as the enumeration that passes it here.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        search.is_found |= monitor == search.wanted;
        BOOL::from(!search.is_found)
    }

    let mut search = Search {
        wanted: monitor,
        is_found: false,
    };
    // SAFETY: The callback only touches the search, which outlives the call. The enumeration reports stopping early as
    // a failure, so what it returns says nothing here.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(look_at), LPARAM(&raw mut search as isize)) };
    search.is_found
}
