/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <LibWebView/AccessibilityTreeManager.h>

class QWidget;

namespace Ladybird {

class WebContentView;

// Attaches LadybirdAccessibilityElement objects to the QWidget's underlying NSView — bypassing Qt's Cocoa accessibility
// bridge entirely.
void install_accessibility(WebContentView* view);
// Invalidates every element that the view's overlay vended, before the view and its accessibility tree go away: an
// assistive technology can hold an element longer than either.
void uninstall_accessibility(WebContentView* view);
// announce_load: a page's first tree announces the load and has AppKit look the focus up again; the trees DOM mutations
// bring do neither. report_focus: the first tree an assistive technology that arrived mid-page gets has AppKit look the
// focus up again. Both only while the view holds the keyboard focus in the key window.
void update_accessibility_tree(WebContentView* view, bool announce_load, bool report_focus, Optional<Vector<i64>> const& removed_ids);
struct TextControlChange {
    i64 id;
    WebView::AccessibilityTextRange previous;
    WebView::AccessibilityTextRange current;
    String old_value;
    String new_value;
};

Vector<TextControlChange> text_control_changes(WebView::AccessibilityTreeManager const&, ReadonlySpan<WebView::AccessibilityNodeData>);
void post_text_control_changes(WebContentView*, ReadonlySpan<TextControlChange>);
void post_accessibility_focus_changed(WebContentView* view, i64 node_id);
void post_accessibility_announcement(String const& text, String const& live_value);

}
