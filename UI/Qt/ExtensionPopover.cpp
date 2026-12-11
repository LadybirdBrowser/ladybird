/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <LibWebView/ExtensionPopup.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/RemoteView.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#include <UI/Qt/WindowScreenObserver.h>

#include <QFrame>
#include <QKeyEvent>
#include <QLabel>
#include <QMouseEvent>
#include <QTimer>
#include <QVBoxLayout>

namespace Ladybird {

// The page takes no input this long after the popover appears, or moves other than as the page resizes, so that a click
// or a key press meant for what was there before cannot land on the page.
static constexpr auto INPUT_DELAY_AFTER_SHOW_OR_MOVE = AK::Duration::from_milliseconds(400);

static Vector<Hub::ExtensionAction>& actions()
{
    static Vector<Hub::ExtensionAction> s_actions;
    return s_actions;
}

Vector<Hub::ExtensionAction> const& extension_actions()
{
    return actions();
}

void set_extension_actions(Vector<Hub::ExtensionAction> new_actions)
{
    actions() = move(new_actions);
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

ExtensionPopover::ExtensionPopover(QWidget* parent, RemoteView const& owner_view, u64 view_id, QString const& extension_name, Gfx::IntSize page_size)
    : Popover(parent)
    , m_view_id(view_id)
    , m_owner_view_id(owner_view.view_id())
{
    popovers().set(view_id, this);
    setAccessibleName(extension_name);
    card().setObjectName("LadybirdExtensionPopover");

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(1, 0, 1, 1);
    layout->setSpacing(0);

    m_title_label = new QLabel(extension_name, &card());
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
        .is_tab = false,
    };
    m_view = new WebContentView(&card(), view_id, view_initial_state);
    m_screen_observer->on_device_pixel_ratio_change = [this] {
        m_view->set_device_pixel_ratio(m_screen_observer->device_pixel_ratio());
    };
    m_screen_observer->on_display_metadata_change = [this] {
        m_view->set_display_metadata(m_screen_observer->display_id(), m_screen_observer->refresh_rate(), m_screen_observer->high_dynamic_range_headroom());
    };
    m_view->installEventFilter(this);
    layout->addWidget(m_view);

    set_page_size(page_size);
    update_chrome_style(palette());
}

ExtensionPopover::~ExtensionPopover()
{
    popovers().remove(m_view_id);
    tell_hub_it_is_dismissed();
}

// NB: The Hub keeps the size within the limits of a popup, which the UI holds to as well, as it comes from the page.
void ExtensionPopover::set_page_size(Gfx::IntSize size)
{
    auto clamped = WebView::ExtensionPopup::clamped_size(size);
    m_view->setFixedSize(clamped.width(), clamped.height());
    m_title_label->setMaximumWidth(clamped.width());
    card().layout()->activate();
    adjustSize();
    if (on_size_change)
        on_size_change();
    // NB: The page caused this move, so it holds back no input, or a page that grows as it is pressed would lose the
    //     release of the press.
    m_position_after_page_resize = pos();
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
    padding: 8px 12px;
    border-bottom: 1px solid {3};
}}
)",
        ChromeStyle::style_sheet_color(panel.surface), ChromeStyle::style_sheet_color(panel.edge), ChromeStyle::style_sheet_color(panel.muted),
        ChromeStyle::style_sheet_color(panel.separator_soft)));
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

// NB: The release of a press that the page got always reaches it, so that the page sees the press end.
bool ExtensionPopover::completes_delivered_press(QEvent const& event) const
{
    if (event.type() == QEvent::MouseButtonRelease)
        return m_delivered_mouse_buttons.testFlag(static_cast<QMouseEvent const&>(event).button());
    if (event.type() == QEvent::KeyRelease)
        return m_delivered_keys.contains(static_cast<QKeyEvent const&>(event).key());
    return false;
}

void ExtensionPopover::did_deliver(QEvent const& event)
{
    switch (event.type()) {
    case QEvent::MouseButtonPress:
    case QEvent::MouseButtonDblClick:
        m_delivered_mouse_buttons |= static_cast<QMouseEvent const&>(event).button();
        break;
    case QEvent::MouseButtonRelease:
        m_delivered_mouse_buttons &= ~static_cast<QMouseEvent const&>(event).button();
        break;
    case QEvent::KeyPress:
        m_delivered_keys.set(static_cast<QKeyEvent const&>(event).key());
        break;
    case QEvent::KeyRelease:
        m_delivered_keys.remove(static_cast<QKeyEvent const&>(event).key());
        break;
    default:
        break;
    }
}

bool ExtensionPopover::eventFilter(QObject* object, QEvent* event)
{
    if (object != m_view || !is_input_event(event->type()))
        return Popover::eventFilter(object, event);

    // NB: Escape closes the popup, as it does other popovers, before the page could keep it.
    if (event->type() == QEvent::KeyPress && static_cast<QKeyEvent*>(event)->key() == Qt::Key_Escape) {
        close();
        return true;
    }
    if (MonotonicTime::now() < m_takes_input_at && !completes_delivered_press(*event)) {
        event->accept();
        return true;
    }
    did_deliver(*event);
    return Popover::eventFilter(object, event);
}

void ExtensionPopover::showEvent(QShowEvent* event)
{
    Popover::showEvent(event);
    block_input_for_a_moment();
    m_view->setFocus(Qt::PopupFocusReason);

    // NB: The Hub gives the page no input at all until the delay has passed, which the popover holds to as well, as a
    //     second guard.
    if (!m_did_show) {
        m_did_show = true;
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
    if (!m_position_after_page_resize.has_value() || *m_position_after_page_resize != event->pos())
        block_input_for_a_moment();
}

// The popup closes once the user leaves it, which tears down its page.
void ExtensionPopover::hideEvent(QHideEvent* event)
{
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
