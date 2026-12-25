/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibGfx/Rect.h>
#include <LibWebView/HeadlessWebView.h>
#include <LibWebView/Options.h>

#include <termios.h>

namespace WebView::FFI {

struct FfiTerminal;
struct PaneGeometry;
enum class FromUrlPrompt : u8;

}

namespace WebView {

// A view that shows its page in the terminal it was started from: frames as Kitty graphics, and the terminal's mouse
// and keyboard reports as input.
class WEBVIEW_API TerminalWebView final : public HeadlessWebView {
public:
    // Keeps the terminal for drawing, and sends what this process and every helper it starts would print there to a
    // log file instead. Must run before any helper process is started.
    static ErrorOr<void> take_over_terminal();

    static ErrorOr<NonnullOwnPtr<TerminalWebView>> create(Core::AnonymousBuffer theme, double device_pixel_ratio, ShowTerminalStatusLine);
    virtual ~TerminalWebView() override;

private:
    TerminalWebView(Core::AnonymousBuffer theme, Web::DevicePixelSize viewport_size, double device_pixel_ratio);

    // ^ViewImplementation
    virtual void did_accept_presented_backing_store(i32 bitmap_id, Gfx::IntRect damage_rect) override;

    ErrorOr<void> enter_terminal_modes(FFI::PaneGeometry, bool show_status_line);
    void leave_terminal_modes();
    void quit();

    void update_page();
    void schedule_frame();
    void draw_frame();

    // Does what the terminal has the view do. To be called after every call into it that can lead to something.
    void perform_actions();
    void open_url(StringView, FFI::FromUrlPrompt);
    void show_notice(StringView, FFI::FromUrlPrompt);

    FFI::FfiTerminal* m_terminal { nullptr };
    struct termios m_original_terminal_attributes {};
    bool m_terminal_modes_entered { false };
    bool m_frame_is_scheduled { false };
    RefPtr<Core::Notifier> m_input_notifier;
    RefPtr<Core::Timer> m_notice_timer;
    Vector<int> m_signal_handler_ids;
};

}
