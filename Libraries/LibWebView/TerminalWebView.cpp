/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Notifier.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/SharedImageBuffer.h>
#include <LibWebCommon/Page/InputEvent.h>
#include <LibWebView/Application.h>
#include <LibWebView/PageBackingStores.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/TerminalWebView.h>
#include <LibWebView/URL.h>

#include <fcntl.h>
#include <signal.h>
#include <sys/ioctl.h>
#include <unistd.h>

namespace WebView {

static int s_terminal_fd = -1;
static NeverDestroyed<ByteString> s_log_path;

ErrorOr<void> TerminalWebView::take_over_terminal()
{
    if (!TRY(Core::System::isatty(STDIN_FILENO)) || !TRY(Core::System::isatty(STDOUT_FILENO)))
        return Error::from_string_literal("Terminal mode needs to run in a terminal");

    s_terminal_fd = TRY(Core::System::dup(STDOUT_FILENO));
    TRY(Core::System::fcntl(s_terminal_fd, F_SETFD, FD_CLOEXEC));

    auto log = TRY(Core::File::create_temporary("/tmp"sv, ByteString::formatted("ladybird-terminal-{}-", getpid()), ".log"sv, Core::File::OpenMode::Write));
    *s_log_path = log.path;

    auto message = ByteString::formatted("Ladybird logs to {}\r\n", *s_log_path);
    (void)Core::System::write(s_terminal_fd, message.bytes());

    // Helper processes inherit these, so what any of them prints goes to the log rather than over the page.
    if (::dup2(log.file->fd(), STDOUT_FILENO) < 0 || ::dup2(log.file->fd(), STDERR_FILENO) < 0)
        return Error::from_syscall("dup2"sv, errno);
    return {};
}

static FFI::PaneGeometry query_pane_geometry()
{
    struct winsize size {};
    if (ioctl(s_terminal_fd, TIOCGWINSZ, &size) < 0)
        return {};
    return { .rows = size.ws_row, .columns = size.ws_col, .pixel_size = { size.ws_xpixel, size.ws_ypixel } };
}

ErrorOr<NonnullOwnPtr<TerminalWebView>> TerminalWebView::create(Core::AnonymousBuffer theme, double device_pixel_ratio, ShowTerminalStatusLine show_terminal_status_line)
{
    if (s_terminal_fd < 0)
        return Error::from_string_literal("The terminal must be taken over before a terminal view is created");

    auto geometry = query_pane_geometry();
    bool show_status_line = show_terminal_status_line == ShowTerminalStatusLine::Yes;
    auto [width, height] = FFI::webview_terminal_page_pixel_size(geometry, show_status_line);
    Gfx::IntSize page_pixel_size { width, height };
    if (page_pixel_size.is_empty())
        page_pixel_size = { 800, 600 };

    auto view = adopt_own(*new TerminalWebView(move(theme), page_pixel_size.to_type<Web::DevicePixels>(), device_pixel_ratio));
    TRY(view->enter_terminal_modes(geometry, show_status_line));
    TRY(view->initialize_tab(Web::HTML::VisibilityState::Visible));
    view->set_presents_from_cpu_memory(true);
    view->show_notice(ByteString::formatted("logging to {}", *s_log_path), FFI::FromUrlPrompt::No);
    view->perform_actions();
    return view;
}

TerminalWebView::TerminalWebView(Core::AnonymousBuffer theme, Web::DevicePixelSize viewport_size, double device_pixel_ratio)
    : HeadlessWebView(move(theme), viewport_size)
{
    m_device_pixel_ratio = device_pixel_ratio;
}

TerminalWebView::~TerminalWebView()
{
    if (!m_terminal)
        return;
    // The base class can report changes of the page until it is gone.
    on_title_change = nullptr;
    on_url_change = nullptr;
    on_loading_state_change = nullptr;
    leave_terminal_modes();
    FFI::webview_terminal_destroy(m_terminal);
}

ErrorOr<void> TerminalWebView::enter_terminal_modes(FFI::PaneGeometry geometry, bool show_status_line)
{
    if (::tcgetattr(STDIN_FILENO, &m_original_terminal_attributes) == 0) {
        auto raw_attributes = m_original_terminal_attributes;
        cfmakeraw(&raw_attributes);
        ::tcsetattr(STDIN_FILENO, TCSANOW, &raw_attributes);
    }
    m_terminal = FFI::webview_terminal_create(s_terminal_fd, geometry, show_status_line);
    if (!m_terminal) {
        ::tcsetattr(STDIN_FILENO, TCSANOW, &m_original_terminal_attributes);
        return Error::from_string_literal("Cannot write to the terminal");
    }
    m_terminal_modes_entered = true;

    on_title_change = [this](auto const&) { update_page(); };
    on_url_change = [this](auto const&) { update_page(); };
    on_loading_state_change = [this](bool) { update_page(); };
    update_page();

    m_notice_timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [this] {
        FFI::webview_terminal_dismiss_notice(m_terminal);
        perform_actions();
    });

    m_input_notifier = Core::Notifier::construct(STDIN_FILENO, Core::Notifier::Type::Read);
    m_input_notifier->on_activation = [this] {
        u8 buffer[64 * KiB];
        auto read = Core::System::read(STDIN_FILENO, { buffer, sizeof(buffer) });
        if (read.is_error()) {
            if (read.error().code() != EINTR && read.error().code() != EAGAIN)
                quit();
            return;
        }
        if (read.value() == 0) {
            quit();
            return;
        }
        FFI::webview_terminal_receive(m_terminal, { buffer, read.value() });
        perform_actions();
    };

    m_signal_handler_ids.append(Core::EventLoop::register_signal(SIGWINCH, [this](int) {
        FFI::webview_terminal_set_pane_geometry(m_terminal, query_pane_geometry());
        perform_actions();
    }));
    for (auto signal_number : { SIGTERM, SIGHUP }) {
        m_signal_handler_ids.append(Core::EventLoop::register_signal(signal_number, [this](int) {
            quit();
        }));
    }
    return {};
}

void TerminalWebView::leave_terminal_modes()
{
    if (!m_terminal_modes_entered)
        return;
    m_terminal_modes_entered = false;

    m_input_notifier = nullptr;
    for (auto id : m_signal_handler_ids)
        Core::EventLoop::unregister_signal(id);
    m_signal_handler_ids.clear();

    FFI::webview_terminal_leave(m_terminal);
    ::tcsetattr(STDIN_FILENO, TCSANOW, &m_original_terminal_attributes);
}

void TerminalWebView::quit()
{
    if (!m_terminal_modes_entered)
        return;
    leave_terminal_modes();
    Core::EventLoop::current().quit(0);
}

void TerminalWebView::update_page()
{
    auto url = displayed_url().serialize();
    auto title = this->title().to_utf8();
    FFI::webview_terminal_set_page(m_terminal, ffi_bytes(url), ffi_bytes(title), is_loading());
}

void TerminalWebView::did_accept_presented_backing_store(i32, Gfx::IntRect damage_rect)
{
    FFI::webview_terminal_add_damage(m_terminal, damage_rect.x(), damage_rect.y(), damage_rect.width(), damage_rect.height());
    schedule_frame();
}

void TerminalWebView::schedule_frame()
{
    if (m_frame_is_scheduled)
        return;
    m_frame_is_scheduled = true;
    Core::deferred_invoke([weak_this = make_weak_ptr<TerminalWebView>()] {
        if (!weak_this)
            return;
        weak_this->m_frame_is_scheduled = false;
        weak_this->draw_frame();
    });
}

void TerminalWebView::draw_frame()
{
    if (!m_terminal_modes_entered)
        return;

    auto frame = backing_stores().displayed_frame();
    if (!frame.has_value() || !frame->shared_image_buffer)
        return;
    if (auto bitmap = frame->shared_image_buffer->bitmap_if_present()) {
        auto red_comes_first = bitmap->format() == Gfx::BitmapFormat::RGBA8888 || bitmap->format() == Gfx::BitmapFormat::RGBx8888;
        FFI::webview_terminal_draw_frame(m_terminal, { bitmap->scanline_u8(0), bitmap->size_in_bytes() }, bitmap->pitch(), { bitmap->width(), bitmap->height() }, red_comes_first);
    } else {
        show_notice("frames are not in CPU memory"sv, FFI::FromUrlPrompt::No);
    }
    perform_actions();
}

static Web::MouseEvent to_mouse_event(FFI::MouseEvent const& mouse)
{
    // One wheel report from the terminal scrolls one line, as terminals send a report for each line a wheel or touchpad
    // scrolls.
    static constexpr double wheel_pixels_per_line = 40;

    Web::MouseEvent event {};
    switch (mouse.kind) {
    case FFI::MouseEventKind::Down:
        event.type = Web::MouseEvent::Type::MouseDown;
        break;
    case FFI::MouseEventKind::Up:
        event.type = Web::MouseEvent::Type::MouseUp;
        break;
    case FFI::MouseEventKind::Move:
        event.type = Web::MouseEvent::Type::MouseMove;
        break;
    case FFI::MouseEventKind::Wheel:
        event.type = Web::MouseEvent::Type::MouseWheel;
        event.wheel_delta_x = mouse.wheel_lines.x * wheel_pixels_per_line;
        event.wheel_delta_y = mouse.wheel_lines.y * wheel_pixels_per_line;
        event.wheel_delta_precision = Web::WheelDeltaPrecision::Discrete;
        event.wheel_tick_120ths_x = Web::wheel_tick_120ths_from_pixel_delta(event.wheel_delta_x, event.wheel_delta_precision);
        event.wheel_tick_120ths_y = Web::wheel_tick_120ths_from_pixel_delta(event.wheel_delta_y, event.wheel_delta_precision);
        break;
    }
    event.position = Gfx::IntPoint { mouse.position.x, mouse.position.y }.to_type<Web::DevicePixels>();
    event.screen_position = event.position;
    event.button = static_cast<Web::UIEvents::MouseButton>(mouse.button);
    event.buttons = static_cast<Web::UIEvents::MouseButton>(mouse.held_buttons);
    event.modifiers = static_cast<Web::UIEvents::KeyModifier>(mouse.modifiers);
    event.click_count = mouse.click_count;
    return event;
}

// The keys and modifiers as Rust numbers them (Rust/src/terminal/keys.rs).
static_assert(Web::UIEvents::Key_Backspace == FFI::KeyCode_BACKSPACE);
static_assert(Web::UIEvents::Key_Tab == FFI::KeyCode_TAB);
static_assert(Web::UIEvents::Key_Return == FFI::KeyCode_RETURN);
static_assert(Web::UIEvents::Key_LeftShift == FFI::KeyCode_LEFT_SHIFT);
static_assert(Web::UIEvents::Key_LeftControl == FFI::KeyCode_LEFT_CONTROL);
static_assert(Web::UIEvents::Key_LeftAlt == FFI::KeyCode_LEFT_ALT);
static_assert(Web::UIEvents::Key_PauseBreak == FFI::KeyCode_PAUSE_BREAK);
static_assert(Web::UIEvents::Key_CapsLock == FFI::KeyCode_CAPS_LOCK);
static_assert(Web::UIEvents::Key_Escape == FFI::KeyCode_ESCAPE);
static_assert(Web::UIEvents::Key_Space == FFI::KeyCode_SPACE);
static_assert(Web::UIEvents::Key_PageUp == FFI::KeyCode_PAGE_UP);
static_assert(Web::UIEvents::Key_PageDown == FFI::KeyCode_PAGE_DOWN);
static_assert(Web::UIEvents::Key_End == FFI::KeyCode_END);
static_assert(Web::UIEvents::Key_Home == FFI::KeyCode_HOME);
static_assert(Web::UIEvents::Key_Left == FFI::KeyCode_LEFT);
static_assert(Web::UIEvents::Key_Up == FFI::KeyCode_UP);
static_assert(Web::UIEvents::Key_Right == FFI::KeyCode_RIGHT);
static_assert(Web::UIEvents::Key_Down == FFI::KeyCode_DOWN);
static_assert(Web::UIEvents::Key_PrintScreen == FFI::KeyCode_PRINT_SCREEN);
static_assert(Web::UIEvents::Key_Delete == FFI::KeyCode_DELETE);
static_assert(Web::UIEvents::Key_Insert == FFI::KeyCode_INSERT);
static_assert(Web::UIEvents::Key_NumLock == FFI::KeyCode_NUM_LOCK);
static_assert(Web::UIEvents::Key_ScrollLock == FFI::KeyCode_SCROLL_LOCK);
static_assert(Web::UIEvents::Key_LeftSuper == FFI::KeyCode_LEFT_SUPER);
static_assert(Web::UIEvents::Key_Menu == FFI::KeyCode_MENU);
static_assert(Web::UIEvents::Key_RightSuper == FFI::KeyCode_RIGHT_SUPER);
static_assert(Web::UIEvents::Key_RightShift == FFI::KeyCode_RIGHT_SHIFT);
static_assert(Web::UIEvents::Key_RightControl == FFI::KeyCode_RIGHT_CONTROL);
static_assert(Web::UIEvents::Key_RightAlt == FFI::KeyCode_RIGHT_ALT);
static_assert(Web::UIEvents::Key_F3 == FFI::KeyCode_F3);
static_assert(Web::UIEvents::Mod_None == FFI::Modifiers_NONE);
static_assert(Web::UIEvents::Mod_Alt == FFI::Modifiers_ALT);
static_assert(Web::UIEvents::Mod_Ctrl == FFI::Modifiers_CONTROL);
static_assert(Web::UIEvents::Mod_Shift == FFI::Modifiers_SHIFT);
static_assert(Web::UIEvents::Mod_Super == FFI::Modifiers_SUPER);
// These keys follow each other, and letters and digits are their own keys.
static_assert(Web::UIEvents::Key_RightParen == FFI::KeyCode_RIGHT_PARENTHESIS);
static_assert(Web::UIEvents::Key_ExclamationPoint == FFI::KeyCode_RIGHT_PARENTHESIS + 1);
static_assert(Web::UIEvents::Key_AtSign == FFI::KeyCode_RIGHT_PARENTHESIS + 2);
static_assert(Web::UIEvents::Key_Hashtag == FFI::KeyCode_RIGHT_PARENTHESIS + 3);
static_assert(Web::UIEvents::Key_Dollar == FFI::KeyCode_RIGHT_PARENTHESIS + 4);
static_assert(Web::UIEvents::Key_Percent == FFI::KeyCode_RIGHT_PARENTHESIS + 5);
static_assert(Web::UIEvents::Key_Circumflex == FFI::KeyCode_RIGHT_PARENTHESIS + 6);
static_assert(Web::UIEvents::Key_Ampersand == FFI::KeyCode_RIGHT_PARENTHESIS + 7);
static_assert(Web::UIEvents::Key_Asterisk == FFI::KeyCode_RIGHT_PARENTHESIS + 8);
static_assert(Web::UIEvents::Key_LeftParen == FFI::KeyCode_RIGHT_PARENTHESIS + 9);
static_assert(Web::UIEvents::Key_Plus == FFI::KeyCode_RIGHT_PARENTHESIS + 10);
static_assert(Web::UIEvents::Key_Minus == FFI::KeyCode_RIGHT_PARENTHESIS + 11);
static_assert(Web::UIEvents::Key_Slash == FFI::KeyCode_RIGHT_PARENTHESIS + 12);
static_assert(Web::UIEvents::Key_Comma == FFI::KeyCode_RIGHT_PARENTHESIS + 13);
static_assert(Web::UIEvents::Key_Period == FFI::KeyCode_RIGHT_PARENTHESIS + 14);
static_assert(Web::UIEvents::Key_Colon == FFI::KeyCode_RIGHT_PARENTHESIS + 15);
static_assert(Web::UIEvents::Key_F1 == FFI::KeyCode_F1);
static_assert(Web::UIEvents::Key_F12 == FFI::KeyCode_F1 + 11);
static_assert(Web::UIEvents::Key_DoubleQuote == FFI::KeyCode_DOUBLE_QUOTE);
static_assert(Web::UIEvents::Key_Apostrophe == FFI::KeyCode_DOUBLE_QUOTE + 1);
static_assert(Web::UIEvents::Key_Semicolon == FFI::KeyCode_SEMICOLON);
static_assert(Web::UIEvents::Key_LessThan == FFI::KeyCode_SEMICOLON + 1);
static_assert(Web::UIEvents::Key_Equal == FFI::KeyCode_SEMICOLON + 2);
static_assert(Web::UIEvents::Key_GreaterThan == FFI::KeyCode_SEMICOLON + 3);
static_assert(Web::UIEvents::Key_QuestionMark == FFI::KeyCode_SEMICOLON + 4);
static_assert(Web::UIEvents::Key_LeftBracket == FFI::KeyCode_SEMICOLON + 5);
static_assert(Web::UIEvents::Key_RightBracket == FFI::KeyCode_SEMICOLON + 6);
static_assert(Web::UIEvents::Key_Backslash == FFI::KeyCode_SEMICOLON + 7);
static_assert(Web::UIEvents::Key_Underscore == FFI::KeyCode_SEMICOLON + 8);
static_assert(Web::UIEvents::Key_LeftBrace == FFI::KeyCode_SEMICOLON + 9);
static_assert(Web::UIEvents::Key_RightBrace == FFI::KeyCode_SEMICOLON + 10);
static_assert(Web::UIEvents::Key_Pipe == FFI::KeyCode_SEMICOLON + 11);
static_assert(Web::UIEvents::Key_Tilde == FFI::KeyCode_SEMICOLON + 12);
static_assert(Web::UIEvents::Key_Backtick == FFI::KeyCode_SEMICOLON + 13);
static_assert(Web::UIEvents::Key_0 == '0');
static_assert(Web::UIEvents::Key_9 == '9');
static_assert(Web::UIEvents::Key_A == 'A');
static_assert(Web::UIEvents::Key_Z == 'Z');

static Web::KeyEvent to_key_event(FFI::KeyEvent const& key)
{
    Web::KeyEvent event {};
    event.type = key.is_down ? Web::KeyEvent::Type::KeyDown : Web::KeyEvent::Type::KeyUp;
    event.key = static_cast<Web::UIEvents::KeyCode>(key.key);
    event.modifiers = static_cast<Web::UIEvents::KeyModifier>(key.modifiers);
    event.code_point = key.code_point;
    event.repeat = key.is_repeat;
    event.should_insert_text = key.inserts_text;
    return event;
}

void TerminalWebView::perform_actions()
{
    using Tag = FFI::TerminalAction::Tag;

    while (true) {
        auto viewport = viewport_size().to_type<int>();
        auto action = FFI::webview_terminal_next_action(m_terminal, { { viewport.width(), viewport.height() }, m_device_pixel_ratio });
        switch (action.tag) {
        case Tag::Nothing:
            return;
        case Tag::SendMouseEvent:
            enqueue_input_event(to_mouse_event(action.send_mouse_event._0));
            break;
        case Tag::SendKeyEvent:
            enqueue_input_event(to_key_event(action.send_key_event._0));
            break;
        case Tag::CommitText:
            commit_text_from_input_method(Utf16String::from_utf8(string_view(action.commit_text._0)));
            break;
        case Tag::SetFocus:
            set_has_system_focus(action.set_focus._0);
            break;
        case Tag::OpenUrlFromPrompt:
            open_url(string_view(action.open_url_from_prompt._0), FFI::FromUrlPrompt::Yes);
            break;
        case Tag::OpenUrlFromCommand:
            open_url(string_view(action.open_url_from_command._0), FFI::FromUrlPrompt::No);
            break;
        case Tag::Reload:
            reload();
            break;
        case Tag::TraverseHistory:
            traverse_the_history_by_delta(action.traverse_history._0);
            break;
        case Tag::SetViewportSize: {
            Gfx::IntSize size { action.set_viewport_size._0.width, action.set_viewport_size._0.height };
            if (size != viewport)
                reset_viewport_size(size.to_type<Web::DevicePixels>());
            break;
        }
        case Tag::ScheduleFrame:
            schedule_frame();
            break;
        case Tag::StartNoticeTimer:
            m_notice_timer->restart();
            break;
        case Tag::StopNoticeTimer:
            m_notice_timer->stop();
            break;
        case Tag::Quit:
            quit();
            break;
        }
    }
}

void TerminalWebView::open_url(StringView text, FFI::FromUrlPrompt from_prompt)
{
    if (auto url = sanitize_url(text, Application::settings().search_engine_settings().engine); url.has_value())
        load_from_browser_ui(*url);
    else
        show_notice(ByteString::formatted("not a URL: {}", text), from_prompt);
}

void TerminalWebView::show_notice(StringView notice, FFI::FromUrlPrompt from_prompt)
{
    FFI::webview_terminal_show_notice(m_terminal, ffi_bytes(notice), from_prompt);
}

}
