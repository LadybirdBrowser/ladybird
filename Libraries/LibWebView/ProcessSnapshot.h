/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGfx/ShareableBitmap.h>
#include <LibURL/URL.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/DiscardBlockers.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>
#include <LibWebView/ProcessType.h>

namespace WebView {

enum class ProcessPageKind : u8 {
    TopLevel,
    Frame,
};

// The page that a WebContent process is shown with in the task manager.
struct ProcessPageSnapshot {
    u64 view_id { 0 };
    URL::URL url;
    ProcessPageKind kind { ProcessPageKind::TopLevel };
};

// A tab whose page a WebContent process hosts.
struct ProcessTabSnapshot {
    Utf16String title;
    ProcessPageSnapshot page;
    // What keeps the tab loaded when the system is about to run out of memory, and once it was hidden for as long as
    // the user's settings allow, if they allow it.
    DiscardBlockers discard_blockers_under_memory_pressure { DiscardBlockers::None };
    Optional<DiscardBlockers> discard_blockers_after_inactivity;
    // How long until the tab is discarded for being hidden, if nothing keeps it.
    Optional<i64> seconds_until_discarded_after_inactivity;
};

// A frame whose document a WebContent process hosts for a tab another process displays.
struct ProcessFrameSnapshot {
    URL::URL url;
    bool is_sandboxed { false };
};

// The extension whose pages a process hosts, or that it works for.
struct ProcessExtensionSnapshot {
    String name;
    // The icons are missing until they are decoded, and if the extension has none.
    Optional<Gfx::ShareableBitmap> icon;
    Optional<Gfx::ShareableBitmap> dark_icon;
};

struct ProcessSnapshot {
    u64 child_id { 0 };
    pid_t pid { 0 };
    ProcessType type { ProcessType::Browser };
    IsPrivate is_private { IsPrivate::No };
    Optional<Utf16String> title;
    Optional<URL::URL> site_url;
    Optional<u64> owner_child_id;
    float cpu_percent { 0 };
    u64 memory_usage_bytes { 0 };
    Optional<ProcessPageSnapshot> page;
    // The tabs whose pages the process hosts, and the frames of other tabs' pages it hosts.
    Vector<ProcessTabSnapshot> tabs;
    Vector<ProcessFrameSnapshot> frames;
    Optional<ProcessExtensionSnapshot> extension;
};

// Updates the process statistics, and describes every process with the page that best represents it.
WEBVIEW_API Vector<ProcessSnapshot> process_snapshots(ProcessManager&);

// Ends a process, and is satisfied with one that is already gone. Returns false for one that could not be ended.
WEBVIEW_API bool end_process(ProcessManager&, u64 child_id);

}
