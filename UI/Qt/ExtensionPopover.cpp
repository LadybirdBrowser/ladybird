/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/TemporaryChange.h>
#include <LibGfx/Bitmap.h>
#include <LibWebView/ExtensionPopup.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/JavaScriptDialog.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/RemoteView.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WindowScreenObserver.h>

#include <QAction>
#include <QApplication>
#include <QDialog>
#include <QFontMetrics>
#include <QFrame>
#include <QIcon>
#include <QImage>
#include <QKeyEvent>
#include <QLabel>
#include <QMouseEvent>
#include <QPainter>
#include <QPixmap>
#include <QTimer>
#include <QVBoxLayout>

namespace Ladybird {

// The page takes no input this long after the popover appears, or moves other than as the page resizes, so that a click
// or a key press meant for what was there before cannot land on the page.
static constexpr auto INPUT_DELAY_AFTER_SHOW_OR_MOVE = AK::Duration::from_milliseconds(400);

// The header names the extension, so it stays wide enough to read even when the page is narrower.
static constexpr int MINIMUM_TITLE_WIDTH = 200;
static constexpr int TITLE_HORIZONTAL_PADDING = 12;

static Vector<Hub::ExtensionAction>& actions()
{
    static Vector<Hub::ExtensionAction> s_actions;
    return s_actions;
}

Vector<Hub::ExtensionAction> const& extension_actions()
{
    return actions();
}

static bool s_has_loaded_extensions = false;

void set_extension_actions(Vector<Hub::ExtensionAction> new_actions, bool has_loaded_extensions)
{
    actions() = move(new_actions);
    s_has_loaded_extensions = has_loaded_extensions;
}

bool has_loaded_extensions()
{
    return s_has_loaded_extensions;
}

Hub::ExtensionActionState const& extension_action_state(Hub::ExtensionAction const& action, Optional<u64> tab_id)
{
    if (tab_id.has_value()) {
        for (auto const& tab : action.tabs) {
            if (tab.tab_id == *tab_id)
                return tab.state;
        }
    }
    return action.state;
}

QIcon icon_with_extension_badge(QIcon const& icon, Hub::ExtensionActionState const& state, int size, QPalette const& palette)
{
    if (state.badge_text.is_empty())
        return icon;
    auto ratio = qApp->devicePixelRatio();
    QPixmap pixmap(QSize(size, size) * ratio);
    pixmap.setDevicePixelRatio(ratio);
    pixmap.fill(Qt::transparent);
    QPainter painter(&pixmap);
    painter.setRenderHint(QPainter::Antialiasing);
    icon.paint(&painter, QRect(0, 0, size, size));

    auto background = state.badge_background_color.value_or(Gfx::Color::Transparent);
    if (background.alpha() == 0) {
        auto highlight = palette.color(QPalette::Highlight);
        background = Gfx::Color(highlight.red(), highlight.green(), highlight.blue());
    }
    background.set_alpha(255);
    auto text_color = state.badge_text_color.value_or(background.contrast_ratio(Gfx::Color::White) >= background.contrast_ratio(Gfx::Color::Black) ? Gfx::Color::White : Gfx::Color::Black);

    // NB: The badge sits at the bottom right of the icon, as wide as its text, and at least as wide as it is high.
    QFont font = painter.font();
    font.setPixelSize(max(size * 9 / 20, 7));
    font.setBold(true);
    painter.setFont(font);
    auto text = qstring_from_ak_string(state.badge_text);
    auto height = QFontMetrics(font).height();
    auto width = min(size, max(height, QFontMetrics(font).horizontalAdvance(text) + 4));
    QRectF badge(size - width, size - height, width, height);
    painter.setPen(Qt::NoPen);
    painter.setBrush(QColor(background.red(), background.green(), background.blue()));
    painter.drawRoundedRect(badge, height / 2.0, height / 2.0);
    painter.setPen(QColor(text_color.red(), text_color.green(), text_color.blue(), text_color.alpha()));
    painter.drawText(badge, Qt::AlignCenter, text);
    painter.end();
    return QIcon(pixmap);
}

QIcon icon_of_extension_action(Hub::ExtensionActionState const& state, QColor const& surface)
{
    auto const& icon = qGray(surface.rgb()) < 128 && state.dark_icon.has_value() ? state.dark_icon : state.icon;
    if (!icon.has_value() || !icon->is_valid())
        return {};
    auto image = image_from_bitmap(*icon->bitmap());
    if (image.isNull())
        return {};
    return QIcon(QPixmap::fromImage(image));
}

static HashMap<u64, ExtensionPopover*>& popovers()
{
    static HashMap<u64, ExtensionPopover*> s_popovers;
    return s_popovers;
}

ExtensionPopover* ExtensionPopover::find(u64 view_id)
{
    return popovers().get(view_id).value_or(nullptr);
}

ExtensionPopover::ExtensionPopover(QWidget* parent, RemoteView const& owner_view, u64 view_id, QString const& extension_name)
    : Popover(parent)
    , m_view_id(view_id)
    , m_owner_view_id(owner_view.view_id())
    , m_extension_name(extension_name)
{
    popovers().set(view_id, this);
    setAccessibleName(extension_name);
    card().setObjectName("LadybirdExtensionPopover");

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(1, 0, 1, 1);
    layout->setSpacing(0);

    m_title_label = new QLabel(&card());
    m_title_label->setObjectName("LadybirdExtensionPopoverTitle");
    m_title_label->setTextFormat(Qt::PlainText);
    layout->addWidget(m_title_label);

    m_screen_observer = new WindowScreenObserver(*this);
    auto view_initial_state = WebContentViewInitialState {
        .is_private = owner_view.is_private(),
        .maximum_frames_per_second = m_screen_observer->refresh_rate(),
        .display_id = m_screen_observer->display_id(),
        .high_dynamic_range_headroom = m_screen_observer->high_dynamic_range_headroom(),
        .owner_view_id = owner_view.view_id(),
        .id_of_page_host_in_hub = {},
        .is_tab = false,
    };
    m_view = new WebContentView(&card(), view_id, view_initial_state);
    m_view->add_frame_notification_interest();
    connect(m_view, &WebContentView::frame_presented, this, [this] {
        if (m_waiting_for_frame)
            show_when_ready();
    });
    auto* dialogs = new PageDialogs(*m_view, extension_name);
    dialogs->prepare_to_open = [this] {
        // A script waiting for an answer may be the only thing keeping the page from painting.
        show_if_still_open();
        return is_open() && isVisible();
    };
    dialogs->on_open = [this] { finish_fading_in(); };
    dialogs->javascript_dialog().on_view_size_request = [this](QSize size) {
        m_dialog_size = size;
        if (is_open() && !m_open_dialogs)
            update_size();
    };
    dialogs->javascript_dialog().filter_input = [this](QEvent& event) { return should_block_input(event); };
    dialogs->on_open_modal_dialog = [this](QDialog& dialog) {
        finish_fading_in();
        // Qt closes active popups before showing a dialog, and routes input to the popup while it stays active.
        if (++m_open_dialogs == 1)
            set_window_type(Qt::Tool);
        QObject::connect(&dialog, &QDialog::finished, this, [this] {
            if (--m_open_dialogs || !is_open())
                return;
            set_window_type(Qt::Popup);
            update_size();
        });
    };
    m_view->on_top_level_navigation_commit = [dialogs](bool) { dialogs->did_commit_navigation(); };
    m_view->on_web_content_crashed = [dialogs](auto) { dialogs->did_crash(); };
    m_view->show_in_page_host_of_its_own();
    // A hidden page would neither render nor run animation frames, while the popover waits for it to show its content.
    m_view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);
    m_screen_observer->on_device_pixel_ratio_change = [this] {
        m_view->set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
    };
    m_screen_observer->on_display_metadata_change = [this] {
        m_view->set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
    };
    m_view->installEventFilter(this);
    // Until the popover is shown, it looks for input that goes to the rest of the window.
    qApp->installEventFilter(this);
    layout->addWidget(m_view, 0, Qt::AlignHCenter);

    update_chrome_style(palette());
}

ExtensionPopover::~ExtensionPopover()
{
    popovers().remove(m_view_id);
    tell_hub_it_is_dismissed();
}

// The name is cut short with an ellipsis when it does not fit, and the tooltip then shows all of it.
void ExtensionPopover::fit_title(int width)
{
    m_title_label->ensurePolished();
    m_title_label->setFixedWidth(width);
    auto text_width = max(width - 2 * TITLE_HORIZONTAL_PADDING, 0);
    auto text = m_title_label->fontMetrics().elidedText(m_extension_name, Qt::ElideRight, text_width);
    m_title_label->setText(text);
    m_title_label->setToolTip(text == m_extension_name ? QString {} : m_extension_name);
}

// NB: The Hub keeps the size within the limits of a popup, which the UI holds to as well, as it comes from the page.
//     The card keeps to the room on the screen as well, and the page scrolls when it is cut down to fit.
void ExtensionPopover::set_page_size(Gfx::IntSize size)
{
    if (!is_open())
        return;

    m_page_size = WebView::ExtensionPopup::clamped_size(size);
    // A sheet can move its parent, and resizing the page under a dialog can make it ask for another size.
    if (!m_open_dialogs && !m_dialog_size.isValid())
        update_size();
}

void ExtensionPopover::update_size()
{
    auto size = QSize(m_page_size.width(), m_page_size.height()).expandedTo(m_dialog_size);
    auto room = room_for_card ? room_for_card() : QSize { NumericLimits<int>::max(), NumericLimits<int>::max() };
    // NB: The room is for the whole card, so its frame, as its style sheet draws it, and the margins of its layout come
    //     off it.
    card().ensurePolished();
    auto margins = card().contentsMargins() + card().layout()->contentsMargins();
    auto room_width = max(room.width() - margins.left() - margins.right(), 1);

    auto title_width = min(max(size.width(), MINIMUM_TITLE_WIDTH), room_width);
    fit_title(title_width);
    auto room_height = room.height() - margins.top() - margins.bottom() - m_title_label->sizeHint().height();
    m_view->setFixedSize(min(size.width(), room_width), max(min(size.height(), room_height), 1));
    // Qt tells the view of its size only once it is shown, and the page has to be laid out at that size before.
    if (!isVisible())
        m_view->push_viewport_size();
    card().layout()->activate();
    adjustSize();

    // NB: The page caused this move, so it holds back no input, or a page that grows as it is pressed would lose the
    //     release of the press.
    TemporaryChange moving_as_page_resizes { m_is_moving_as_page_resizes, true };
    if (on_size_change)
        on_size_change();
    if (m_waiting_for_frame)
        show_when_ready();
}

// The Hub can confirm the page's size before the Compositor presents a frame at that size.
void ExtensionPopover::show_when_ready()
{
    if (m_view->has_frame_at_viewport_size()) {
        show_if_still_open();
    } else if (!m_waiting_for_frame) {
        m_waiting_for_frame = true;
        QTimer::singleShot(1000, this, &ExtensionPopover::show_if_still_open);
    }
}

void ExtensionPopover::show_if_still_open()
{
    m_waiting_for_frame = false;
    if (!m_did_show && is_open() && on_ready_to_show)
        on_ready_to_show();
}

void ExtensionPopover::update_chrome_style(QPalette const& palette)
{
    auto const& panel = Theme::panel();
    setPalette(palette);
    setStyleSheet(qformatted(R"(
QFrame#LadybirdExtensionPopover {{
    background: {0};
    border: 1px solid {1};
    border-radius: 12px;
}}

QLabel#LadybirdExtensionPopoverTitle {{
    color: {2};
    font-size: 12px;
    font-weight: 600;
    padding: 8px {4}px;
    border-bottom: 1px solid {3};
}}
)",
        ChromeStyle::style_sheet_color(panel.surface), ChromeStyle::style_sheet_color(panel.edge), ChromeStyle::style_sheet_color(panel.muted),
        ChromeStyle::style_sheet_color(panel.separator_soft), TITLE_HORIZONTAL_PADDING));
}

void ExtensionPopover::block_input_for_a_moment()
{
    m_takes_input_at = MonotonicTime::now() + INPUT_DELAY_AFTER_SHOW_OR_MOVE;
}

// Every kind of event that brings the page input, which the delay holds back.
static bool is_input_event(QEvent::Type type)
{
    switch (type) {
    case QEvent::KeyPress:
    case QEvent::KeyRelease:
    case QEvent::ShortcutOverride:
    case QEvent::Shortcut:
    case QEvent::InputMethod:
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonRelease:
    case QEvent::MouseButtonDblClick:
    case QEvent::MouseMove:
    case QEvent::Wheel:
    case QEvent::ContextMenu:
    case QEvent::NativeGesture:
    case QEvent::TouchBegin:
    case QEvent::TouchUpdate:
    case QEvent::TouchEnd:
    case QEvent::TouchCancel:
    case QEvent::TabletPress:
    case QEvent::TabletMove:
    case QEvent::TabletRelease:
    case QEvent::DragEnter:
    case QEvent::DragMove:
    case QEvent::Drop:
        return true;
    default:
        return false;
    }
}

bool PressedInputs::is_release_of_press(QEvent const& event) const
{
    if (event.type() == QEvent::MouseButtonRelease)
        return mouse_buttons.testFlag(static_cast<QMouseEvent const&>(event).button());
    if (event.type() == QEvent::KeyRelease)
        return keys.contains(static_cast<QKeyEvent const&>(event).key());
    return false;
}

void PressedInputs::note(QEvent const& event)
{
    switch (event.type()) {
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonDblClick:
        mouse_buttons |= static_cast<QMouseEvent const&>(event).button();
        break;
    case QEvent::MouseButtonRelease:
        mouse_buttons &= ~static_cast<QMouseEvent const&>(event).button();
        break;
    case QEvent::KeyPress:
        keys.set(static_cast<QKeyEvent const&>(event).key());
        break;
    case QEvent::KeyRelease:
        keys.remove(static_cast<QKeyEvent const&>(event).key());
        break;
    default:
        break;
    }
}

// Whether the event is the user going on to do something in the browser. A key that is the shortcut of an action, such
// as F6, which moves the focus, only reaches the focused widget as a shortcut override. A modifier on its own does
// nothing yet.
static bool is_user_going_on(QEvent const& event)
{
    switch (event.type()) {
    case QEvent::MouseButtonPress:
    case QEvent::TouchBegin:
        return true;
    case QEvent::KeyPress:
    case QEvent::ShortcutOverride:
        return !first_is_one_of(static_cast<QKeyEvent const&>(event).key(), Qt::Key_Shift, Qt::Key_Control, Qt::Key_Meta, Qt::Key_Alt, Qt::Key_AltGr);
    default:
        return false;
    }
}

bool ExtensionPopover::eventFilter(QObject* object, QEvent* event)
{
    // Changing window flags hides the widget briefly. The page stays visible throughout the dialog.
    if (m_is_changing_window_type && object == m_view && event->type() == QEvent::Hide)
        return true;
    if (!m_did_show && object != m_view) {
        // The user went on to do something else, in this window or another, which the popover would take the keyboard
        // from. Only input from the system counts: the browser passes some on again later, such as a key that the page
        // did not handle, which the user may have pressed before the popover opened.
        if (is_open() && event->spontaneous() && is_user_going_on(*event)) {
            auto* widget = qobject_cast<QWidget*>(object);
            if (widget && !(button && widget == &button()))
                dismiss();
        }
        return false;
    }
    if (object != m_view)
        return Popover::eventFilter(object, event);

    // NB: Escape closes the popup, as it does other popovers, before the page could keep it.
    if (event->type() == QEvent::KeyPress && static_cast<QKeyEvent*>(event)->key() == Qt::Key_Escape) {
        close();
        return true;
    }
    // NB: The popup has the keyboard, so the shortcut of the quit action of the browser window would never fire.
    if (event->type() == QEvent::KeyPress) {
        QKeySequence pressed { static_cast<QKeyEvent*>(event)->keyCombination() };
        auto* quit_action = Application::the().quit_action();
        if (quit_action && quit_action->shortcuts().contains(pressed)) {
            close();
            quit_action->trigger();
            return true;
        }
    }
    return should_block_input(*event) || Popover::eventFilter(object, event);
}

bool ExtensionPopover::should_block_input(QEvent& event)
{
    if (!is_input_event(event.type()))
        return false;

    // NB: The release of a press that the page got always reaches it, so that the page sees the press end. The release
    //     of a press that was held back is held back as well, so that the page never sees a release without its press.
    auto releases_delivered_press = m_delivered_presses.is_release_of_press(event);
    if (!releases_delivered_press && (MonotonicTime::now() < m_takes_input_at || m_held_back_presses.is_release_of_press(event))) {
        m_held_back_presses.note(event);
        event.accept();
        return true;
    }
    m_held_back_presses.note(event);
    m_delivered_presses.note(event);
    return false;
}

void ExtensionPopover::set_window_type(Qt::WindowType type)
{
    auto was_visible = isVisible();
    // A native sheet can move its parent window to make room for itself.
    if (type == Qt::Tool)
        m_popup_geometry = geometry();
    TemporaryChange changing_type { m_is_changing_window_type, true };
    QWidget::setVisible(false);
    setWindowFlags(type | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint);
    setGeometry(m_popup_geometry);
    if (was_visible)
        QWidget::setVisible(true);
}

void ExtensionPopover::showEvent(QShowEvent* event)
{
    if (m_is_changing_window_type)
        return QWidget::showEvent(event);
    Popover::showEvent(event);
    block_input_for_a_moment();
    m_view->setFocus(Qt::PopupFocusReason);

    // NB: The Hub gives the page no input at all until the delay has passed, which the popover holds to as well, as a
    //     second guard.
    if (!m_did_show) {
        m_did_show = true;
        m_view->remove_frame_notification_interest();
        qApp->removeEventFilter(this);
        QTimer::singleShot(static_cast<int>(INPUT_DELAY_AFTER_SHOW_OR_MOVE.to_milliseconds()), this, [this] {
            if (!isVisible())
                return;
            if (auto* hub = HubConnection::the_if_connected())
                hub->async_extension_popup_did_show(m_view_id);
        });
    }
}

// A move that the page did not cause, as the window it hangs from moves, holds back input once more.
void ExtensionPopover::moveEvent(QMoveEvent* event)
{
    Popover::moveEvent(event);
    if (!m_is_moving_as_page_resizes && !m_is_changing_window_type)
        block_input_for_a_moment();
}

// A popover that is not shown yet has nothing to hide, so it goes away at once.
void ExtensionPopover::dismiss()
{
    if (isVisible()) {
        close();
        return;
    }
    if (m_is_dismissed)
        return;
    tell_hub_it_is_dismissed();
    if (on_visibility_change)
        on_visibility_change(false);
    deleteLater();
}

// The popup closes once the user leaves it, which tears down its page.
void ExtensionPopover::hideEvent(QHideEvent* event)
{
    if (m_is_changing_window_type)
        return QWidget::hideEvent(event);
    Popover::hideEvent(event);
    tell_hub_it_is_dismissed();
    deleteLater();
}

void ExtensionPopover::tell_hub_it_is_dismissed()
{
    if (m_is_dismissed)
        return;
    m_is_dismissed = true;
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_extension_popup_dismissed(m_view_id);
}

}
