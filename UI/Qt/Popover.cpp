/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <AK/StdLibExtras.h>
#include <AK/TemporaryChange.h>
#include <AK/TypeCasts.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QAbstractScrollArea>
#include <QApplication>
#include <QCloseEvent>
#include <QFocusEvent>
#include <QFrame>
#include <QGraphicsDropShadowEffect>
#include <QGraphicsOpacityEffect>
#include <QGraphicsPathItem>
#include <QGraphicsScene>
#include <QGuiApplication>
#include <QHBoxLayout>
#include <QHideEvent>
#include <QKeyEvent>
#include <QLabel>
#include <QMouseEvent>
#include <QMoveEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QPixmapCache>
#include <QPushButton>
#include <QScreen>
#include <QScrollBar>
#include <QShowEvent>
#include <QTimer>
#include <QVBoxLayout>
#include <QVariantAnimation>
#include <QWheelEvent>
#include <QWindow>

#if defined(USE_DIRECTX)
#    include <UI/Qt/FloatingSurfaceLayer.h>
#endif

#if defined(AK_OS_MACOS)
#    include <UI/Qt/MacWindow.h>
#endif

#if defined(AK_OS_LINUX)
#    include <UI/Qt/X11Window.h>
#endif

namespace Ladybird {

static constexpr int POPOVER_ANCHOR_GAP = 4;
// NB: The popovers' shadow falls downward, so it needs less room above the card.
static constexpr QMargins POPOVER_SHADOW_MARGINS { 60, 36, 60, 90 };

// The style sheets of the popovers round their cards' corners this much.
static constexpr qreal POPOVER_CARD_CORNER_RADIUS = 12;

static constexpr int POPOVER_ARROW_HALF_WIDTH = 9;
static constexpr int POPOVER_ARROW_HEIGHT = 8;
// The arrow's tip stays this far from the anchor.
static constexpr int POPOVER_ARROW_ANCHOR_GAP = 2;
static constexpr int POPOVER_ARROW_TIP_INSET = static_cast<int>(POPOVER_CARD_CORNER_RADIUS) + POPOVER_ARROW_HALF_WIDTH;
// Qt on Wayland can place a popup a pixel off.
static constexpr int POPOVER_ARROW_TIP_SLACK = 2;
// A window that takes longer than this to be activated is taken not to be.
static constexpr int OTHER_WINDOW_ACTIVATION_TIMEOUT_MS = 1000;

// The arrow sticks out of the card's edge in the card's colors. Its base overlaps the card's outline by a pixel, which
// leaves the outline open where the arrow meets it.
class PopoverArrow final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit PopoverArrow(QWidget& parent)
        : QWidget(&parent)
    {
        setAttribute(Qt::WA_TransparentForMouseEvents);
        setAttribute(Qt::WA_TranslucentBackground);
        setFixedSize(2 * POPOVER_ARROW_HALF_WIDTH, POPOVER_ARROW_HEIGHT + 1);
    }

    void set_points_up(bool points_up)
    {
        if (m_points_up == points_up)
            return;
        m_points_up = points_up;
        update();
    }

    void paint(QPainter& painter) const
    {
        painter.setRenderHint(QPainter::Antialiasing, true);
        if (!m_points_up) {
            painter.translate(0, height());
            painter.scale(1, -1);
        }

        auto width = static_cast<qreal>(this->width());
        auto base = static_cast<qreal>(POPOVER_ARROW_HEIGHT);
        auto tip = QPointF(width / 2, 0.5);

        QPainterPath fill;
        fill.moveTo(tip);
        fill.lineTo(width, base + 1);
        fill.lineTo(0, base + 1);
        fill.closeSubpath();
        painter.fillPath(fill, Theme::panel().surface);

        QPainterPath outline;
        outline.moveTo(0, base + 0.5);
        outline.lineTo(tip);
        outline.lineTo(width, base + 0.5);
        painter.strokePath(outline, QPen(ChromeStyle::opaque_panel_edge(), 1));
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        paint(painter);
    }

    bool m_points_up { true };
};

// The window is transparent around a card that casts its own shadow. The window has no shadow of its own, which would
// not follow the card's rounded corners.
Popover::Popover(QWidget* parent)
    : QWidget(parent, Qt::Popup | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint)
{
#if defined(AK_OS_MACOS)
    setAttribute(Qt::WA_NativeWindow);
#endif
    setAttribute(Qt::WA_TranslucentBackground);
    // NB: The window is placed by its card, and macOS can report a safe area at its top, which would take a point from
    //     the card's height.
    setAttribute(Qt::WA_ContentsMarginsRespectsSafeArea, false);

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(POPOVER_SHADOW_MARGINS);
    layout->setSpacing(0);

    m_card = new QFrame(this);
    m_card->setFrameShape(QFrame::StyledPanel);
    m_card->setFrameShadow(QFrame::Raised);

    // The card is hidden behind a picture of it as the popover fades, and keeps its place in the layout meanwhile.
    auto card_size_policy = m_card->sizePolicy();
    card_size_policy.setRetainSizeWhenHidden(true);
    m_card->setSizePolicy(card_size_policy);

    layout->addWidget(m_card);
    cast_popover_shadow(*m_card);
}

void Popover::set_leaves_input_to_window(bool leaves_input_to_window)
{
    setWindowFlags((leaves_input_to_window ? Qt::ToolTip : Qt::Popup) | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint);
    setAttribute(Qt::WA_ShowWithoutActivating, leaves_input_to_window);
}

// An opening popover grows to its full size from a little smaller.
static constexpr qreal OPENING_POPOVER_STARTING_SCALE = 0.97;

#if defined(AK_OS_MACOS)
// A picture of a popover that is opening, which grows out of the popover's anchor as it fades in. The popover itself
// is shown at once, transparent, so it takes the keyboard and the pointer as a popup does, and appears when the picture
// has grown.
class OpeningPopoverSnapshot final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    OpeningPopoverSnapshot(QWidget& popover, QPixmap snapshot, QPointF origin, Function<void()> on_finished)
        : QWidget(nullptr, Qt::ToolTip | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint | Qt::WindowTransparentForInput)
        , m_snapshot(AK::move(snapshot))
        , m_origin(origin)
    {
        setAttribute(Qt::WA_TranslucentBackground);
        setAttribute(Qt::WA_ShowWithoutActivating);
        setAttribute(Qt::WA_TransparentForMouseEvents);
        setAttribute(Qt::WA_DeleteOnClose);
        setGeometry(popover.geometry());
        show();

        // AppKit would fade this window out over the popover as it closes, which doubles the shadow meanwhile.
        disable_appkit_window_animations(*this);

        auto* animation = new QVariantAnimation(this);
        animation->setDuration(Motion::FAST);
        animation->setEasingCurve(Motion::enter_easing());
        animation->setStartValue(0.0);
        animation->setEndValue(1.0);
        QObject::connect(animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_progress = value.toReal();
            update();
        });
        QObject::connect(animation, &QVariantAnimation::finished, this, [this, on_finished = AK::move(on_finished)] {
            on_finished();
            close();
        });
        animation->start(QAbstractAnimation::DeleteWhenStopped);
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        auto scale = OPENING_POPOVER_STARTING_SCALE + ((1.0 - OPENING_POPOVER_STARTING_SCALE) * m_progress);

        QPainter painter(this);
        painter.setRenderHint(QPainter::SmoothPixmapTransform);
        painter.setOpacity(m_progress);
        painter.translate(m_origin);
        painter.scale(scale, scale);
        painter.translate(-m_origin);
        painter.drawPixmap(0, 0, m_snapshot);
    }

    QPixmap m_snapshot;
    QPointF m_origin;
    qreal m_progress { 0 };
};
#endif

#if !defined(AK_OS_MACOS)
// NB: Where windows do not blend with the desktop, a popover would fade in from black and fade out to black.
static bool popovers_fade()
{
#    if defined(AK_OS_LINUX)
    return windows_blend_with_desktop();
#    else
    return true;
#    endif
}
#endif

void Popover::move_card_to(QPoint global_position)
{
    auto margins = layout()->contentsMargins();
    move(global_position - QPoint(margins.left(), margins.top()));
#if defined(AK_OS_LINUX)
    keep_card_in_place_on_wayland();
#endif
}

// A popover fades in quickly as it opens, growing out of its anchor.
// The arrow points at the tip from the edge of the card nearest it. The popover grows out of the tip.
void Popover::point_arrow_at(QPoint global_tip, bool card_is_below_tip)
{
    set_anchor_point(global_tip);
    m_card_is_below_arrow_tip = card_is_below_tip;
    place_arrow();
}

#if defined(AK_OS_LINUX)
// A Wayland compositor keeps the whole popup on the screen, including the clear room for its shadow, which would move a
// card near the edge of the screen away from its anchor.
void Popover::keep_card_in_place_on_wayland()
{
    if (!parentWidget())
        return;
    auto card_rect = rect().marginsRemoved(layout()->contentsMargins()).translated(pos());
    auto const* window = parentWidget()->window();
    QRect window_rect { window->mapToGlobal(QPoint(0, 0)), window->size() };

    // These are the values of xdg_positioner.constraint_adjustment.
    static constexpr uint SLIDE_X = 1;
    static constexpr uint SLIDE_Y = 2;
    uint adjustment = 0;
    if (card_rect.left() < window_rect.left() || card_rect.right() > window_rect.right())
        adjustment |= SLIDE_X;
    if (card_rect.top() < window_rect.top() || card_rect.bottom() > window_rect.bottom())
        adjustment |= SLIDE_Y;

    // Qt reads the property as it shows the popup, so the native window has to exist before that.
    winId();
    windowHandle()->setProperty("_q_waylandPopupConstraintAdjustment", adjustment);
}
#endif

void Popover::place_arrow()
{
    if (!m_arrow)
        m_arrow = new PopoverArrow(*this);
    m_arrow->set_points_up(m_card_is_below_arrow_tip);

    auto card_rect = rect().marginsRemoved(layout()->contentsMargins());
    auto tip = *m_anchor_point - pos();
    auto y = m_card_is_below_arrow_tip ? card_rect.top() - POPOVER_ARROW_HEIGHT : card_rect.bottom();
    m_arrow->move(tip.x() - POPOVER_ARROW_HALF_WIDTH, y);
    m_arrow->raise();

    // NB: The arrow cannot reach the tip if a Wayland compositor slid the card or the anchor is partly off the screen.
    auto distance_to_tip = m_card_is_below_arrow_tip ? card_rect.top() - tip.y() : tip.y() - card_rect.bottom();
    m_arrow_reaches_tip = abs(distance_to_tip - POPOVER_ARROW_HEIGHT) <= 1
        && tip.x() >= card_rect.left() + POPOVER_ARROW_TIP_INSET
        && tip.x() <= card_rect.right() + 1 - POPOVER_ARROW_TIP_INSET;
#if defined(AK_OS_MACOS)
    m_arrow->setVisible(m_arrow_reaches_tip);
#else
    m_arrow->setVisible(m_arrow_reaches_tip && !m_fading_picture.has_value());
    update();
#endif
}

// NB: A Wayland compositor can slide a popup that would reach past the screen's edge, and the arrow moves with it.
void Popover::moveEvent(QMoveEvent* event)
{
    QWidget::moveEvent(event);
    if (m_arrow)
        place_arrow();
}

void Popover::showEvent(QShowEvent* event)
{
    QWidget::showEvent(event);

    Optional<QPointF> origin;
    if (!SystemAppearance::prefers_reduced_motion() && m_anchor_point.has_value())
        origin = QPointF(mapFromGlobal(*m_anchor_point));

#if defined(AK_OS_MACOS)
    // NB: AppKit would fade the window out as it hides, under the picture that fades out in its place.
    disable_appkit_window_animations(*this);

    if (!origin.has_value()) {
        auto* animation = new QVariantAnimation(this);
        animation->setDuration(Motion::FAST);
        animation->setEasingCurve(Motion::enter_easing());
        animation->setStartValue(0.0);
        animation->setEndValue(1.0);
        QObject::connect(animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            setWindowOpacity(value.toReal());
        });
        setWindowOpacity(0);
        animation->start(QAbstractAnimation::DeleteWhenStopped);
    } else {
        auto snapshot = grab();
        setWindowOpacity(0);
        m_opening_snapshot = new OpeningPopoverSnapshot(*this, AK::move(snapshot), *origin, [popover = QPointer { this }] {
            if (popover)
                popover->setWindowOpacity(1);
        });
    }
#else
    if (popovers_fade())
        fade_in(origin);
#endif

    if (on_visibility_change)
        on_visibility_change(true);
}

#if defined(AK_OS_MACOS)
// A picture of a popover that has just closed, which fades out where it was. The popover itself closes at once, so
// that it lets go of the keyboard and the pointer as a popup does.
class ClosingPopoverSnapshot final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    ClosingPopoverSnapshot(QPixmap snapshot, QRect geometry)
        : QWidget(nullptr, Qt::ToolTip | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint | Qt::WindowTransparentForInput)
        , m_snapshot(AK::move(snapshot))
    {
        setAttribute(Qt::WA_TranslucentBackground);
        setAttribute(Qt::WA_ShowWithoutActivating);
        setAttribute(Qt::WA_TransparentForMouseEvents);
        setAttribute(Qt::WA_DeleteOnClose);
        setGeometry(geometry);
        show();
        disable_appkit_window_animations(*this);

        auto* animation = new QVariantAnimation(this);
        animation->setDuration(Motion::EXIT);
        animation->setEasingCurve(Motion::exit_easing());
        animation->setStartValue(1.0);
        animation->setEndValue(0.0);
        QObject::connect(animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_opacity = value.toReal();
            update();
        });
        QObject::connect(animation, &QVariantAnimation::finished, this, &QWidget::close);
        animation->start(QAbstractAnimation::DeleteWhenStopped);
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setOpacity(m_opacity);
        painter.drawPixmap(0, 0, m_snapshot);
    }

    QPixmap m_snapshot;
    qreal m_opacity { 1 };
};
#endif

#if !defined(AK_OS_MACOS)
void Popover::stop_fading()
{
    if (!m_fading_animation)
        return;
    // NB: The animation deletes itself once stopped.
    m_fading_animation->stop();
    m_fading_animation = nullptr;
    m_is_fading_out = false;
    m_fading_picture = {};
    m_fading_origin = {};
    m_card->show();
    if (m_arrow)
        m_arrow->setVisible(m_arrow_reaches_tip);
}

void Popover::paintEvent(QPaintEvent* event)
{
    if (!m_fading_picture.has_value()) {
        QWidget::paintEvent(event);
        return;
    }
    QPainter painter(this);
    painter.setOpacity(m_fading_progress);
    if (m_fading_origin.has_value()) {
        auto scale = OPENING_POPOVER_STARTING_SCALE + ((1.0 - OPENING_POPOVER_STARTING_SCALE) * m_fading_progress);
        painter.setRenderHint(QPainter::SmoothPixmapTransform);
        painter.translate(*m_fading_origin);
        painter.scale(scale, scale);
        painter.translate(-*m_fading_origin);
    }
    painter.drawPixmap(0, 0, *m_fading_picture);

    // NB: The arrow can go away while the popover fades in, so it fades with the picture instead of being part of it.
    if (m_arrow && m_arrow_reaches_tip) {
        painter.translate(m_arrow->pos());
        m_arrow->paint(painter);
    }
}
#endif

void Popover::setVisible(bool visible)
{
#if defined(AK_OS_MACOS)
    // The picture a closing popover fades out with is taken while it is still shown, as it looked, with the focus that
    // it loses once hidden.
    if (!visible && isVisible() && !size().isEmpty() && !m_is_closing_immediately)
        m_closing_picture = grab();
#else
    if (visible) {
        stop_fading();
    } else if (isVisible() && !m_is_finishing_close && popovers_fade()) {
        fade_out(AfterFadingOut::Hide);
        return;
    }
#endif
    QWidget::setVisible(visible);
}

void Popover::finish_fading_in()
{
#if defined(AK_OS_MACOS)
    if (m_opening_snapshot) {
        m_opening_snapshot->close();
        setWindowOpacity(1);
    }
#else
    if (!m_is_fading_out)
        stop_fading();
#endif
}

void Popover::close_immediately()
{
#if defined(AK_OS_MACOS)
    TemporaryChange closing_immediately { m_is_closing_immediately, true };
#else
    TemporaryChange finishing_close { m_is_finishing_close, true };
#endif
    close();
}

void Popover::close_for_other_window()
{
#if !defined(AK_OS_MACOS)
    // A popover that is fading out has closed for another reason.
    if (m_is_fading_out) {
        close_immediately();
        return;
    }
#endif
    will_close_for_other_window();
    close_immediately();

    // NB: A window manager can refuse to activate a window, and nothing tells when it does.
    QTimer::singleShot(OTHER_WINDOW_ACTIVATION_TIMEOUT_MS, this, [this] {
        if (auto* parent = parentWidget(); parent && parent->isVisible() && parent->isActiveWindow())
            other_window_was_not_activated();
    });
}

static bool is_popup_of_window(QWidget const& popup, QWidget const& window)
{
    for (auto const* widget = &popup; widget; widget = widget->parentWidget()) {
        if (widget == &window)
            return true;
    }
    return false;
}

// As the last popup closes, Qt gives the focus back to the widget that had it before, and activates the window of that
// widget. A Wayland compositor closes a popup once another window is activated, so a popup that was still open by then
// would bring its own window back in front of that one.
void close_popups_of_other_windows(QWidget const& window)
{
    while (auto* popup = QApplication::activePopupWidget()) {
        if (is_popup_of_window(*popup, window))
            return;
        if (auto* popover = as_if<Popover>(popup))
            popover->close_for_other_window();
        else
            popup->close();
        // A popup can refuse to close.
        if (QApplication::activePopupWidget() == popup)
            return;
    }
}

#if !defined(AK_OS_MACOS)
// NB: A window of its own first appears a frame or more after it is shown on Wayland, so a picture of the popover in a
//     window of its own would leave a frame with neither. The popover fades out a picture of itself in its own window
//     instead, and hides or closes once it has faded. One the compositor closed itself, such as a popup dismissed by a
//     click outside it, is already gone.
void Popover::closeEvent(QCloseEvent* event)
{
    if (!event->spontaneous() && isVisible() && !m_is_finishing_close && popovers_fade()) {
        event->ignore();
        fade_out(AfterFadingOut::Close);
        return;
    }
    QWidget::closeEvent(event);
}

// The card is hidden behind its picture, and keeps its place in the layout, so the window keeps its size. The layout
// is not disabled meanwhile: Qt never lays out again a layout that was invalidated while it was disabled, so a popover
// whose content changes size as it fades, such as the popup of an extension whose page loads then, would keep its old
// size.
void Popover::show_fading_picture()
{
    if (m_arrow)
        m_arrow->hide();
    m_fading_picture = grab();
    m_card->hide();
}

// NB: As it fades out, the popover fades in a picture of itself in its own window, for the same reason.
void Popover::fade_in(Optional<QPointF> origin)
{
    stop_fading();
    show_fading_picture();
    m_fading_origin = origin;
    m_fading_progress = 0;
    m_fading_animation = new QVariantAnimation(this);
    m_fading_animation->setDuration(Motion::FAST);
    m_fading_animation->setEasingCurve(Motion::enter_easing());
    m_fading_animation->setStartValue(0.0);
    m_fading_animation->setEndValue(1.0);
    QObject::connect(m_fading_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_fading_progress = value.toReal();
        update();
    });
    QObject::connect(m_fading_animation, &QVariantAnimation::finished, this, [this] {
        stop_fading();
        // A widget that took the focus while the card was hidden gets the keys, but does not show that it has the focus.
        if (auto* widget = focusWidget(); widget && QApplication::activePopupWidget() == this)
            widget->setFocus(Qt::PopupFocusReason);
    });
    m_fading_animation->start(QAbstractAnimation::DeleteWhenStopped);
}

void Popover::fade_out(AfterFadingOut after_fading_out)
{
    if (m_is_fading_out)
        return;
    stop_fading();
    m_is_fading_out = true;
    show_fading_picture();
    m_fading_progress = 1;
    m_fading_animation = new QVariantAnimation(this);
    m_fading_animation->setDuration(Motion::EXIT);
    m_fading_animation->setEasingCurve(Motion::exit_easing());
    m_fading_animation->setStartValue(1.0);
    m_fading_animation->setEndValue(0.0);
    QObject::connect(m_fading_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_fading_progress = value.toReal();
        update();
    });
    QObject::connect(m_fading_animation, &QVariantAnimation::finished, this, [this, after_fading_out] {
        TemporaryChange finishing_close { m_is_finishing_close, true };
        if (after_fading_out == AfterFadingOut::Close)
            close();
        else
            hide();
    });
    m_fading_animation->start(QAbstractAnimation::DeleteWhenStopped);
}
#endif

// The window reaches well past the card, to make room for its shadow. A press there, or in the corners that the card's
// rounding leaves empty, is outside the popover as far as anyone can see, so it closes the popover like a press anywhere
// else outside it.
void Popover::mousePressEvent(QMouseEvent* event)
{
#if !defined(AK_OS_MACOS)
    // A popover that is fading out has closed, and takes no more presses.
    if (m_is_fading_out) {
        event->accept();
        return;
    }
#endif
    QPainterPath card_shape;
    card_shape.addRoundedRect(QRectF(m_card->geometry()), POPOVER_CARD_CORNER_RADIUS, POPOVER_CARD_CORNER_RADIUS);
    if (!card_shape.contains(event->position())) {
        close();
        event->accept();
        return;
    }
    QWidget::mousePressEvent(event);
}

// While a popup is open, Qt gives it the wheel events of every window. A popover that passes scrolling through gives
// them to the window it hangs from, even over its card, which has nothing to scroll, so the page below it scrolls while
// the popover stays open.
void Popover::wheelEvent(QWheelEvent* event)
{
    event->ignore();
    if (!m_passes_scrolling_through || !parentWidget())
        return;

    auto* window = parentWidget()->window();
    auto global_position = event->globalPosition();
    auto position = window->mapFromGlobal(global_position).toPoint();
    if (!window->isVisible() || !window->rect().contains(position))
        return;
    auto* target = window->childAt(position);
    if (!target)
        target = window;

    // NB: QApplication drops the wheel events of widgets outside the active popup, so each widget is given the event
    //     directly, from the one the event goes to up to its window, until one takes it. A scroll area takes its wheel
    //     events through a filter on its viewport, which this skips, so its scroll bar is given the event instead.
    for (QWidget* widget = target; widget; widget = widget->parentWidget()) {
        auto* receiver = widget;
        if (auto* scroll_area = qobject_cast<QAbstractScrollArea*>(widget)) {
            auto is_horizontal = abs(event->angleDelta().x()) > abs(event->angleDelta().y());
            receiver = is_horizontal ? scroll_area->horizontalScrollBar() : scroll_area->verticalScrollBar();
        }
        QWheelEvent forwarded(receiver->mapFromGlobal(global_position), global_position, event->pixelDelta(), event->angleDelta(), event->buttons(), event->modifiers(), event->phase(), event->inverted(), event->source(), event->pointingDevice());
        forwarded.setTimestamp(event->timestamp());
        static_cast<QObject*>(receiver)->event(&forwarded);
        if (forwarded.isAccepted() || widget->isWindow()) {
            event->accept();
            return;
        }
    }
}

// A popover fades out quickly as it closes.
void Popover::hideEvent(QHideEvent* event)
{
    QWidget::hideEvent(event);

#if defined(AK_OS_MACOS)
    if (m_opening_snapshot)
        m_opening_snapshot->close();
    setWindowOpacity(1);
    if (auto picture = exchange(m_closing_picture, {}); picture.has_value() && !event->spontaneous())
        new ClosingPopoverSnapshot(picture.release_value(), geometry());

    // Qt still has the popover's window as the focused one while it hides.
    QTimer::singleShot(0, parentWidget(), [parent = QPointer { parentWidget() }] {
        if (parent)
            give_qt_focus_to_key_appkit_window(*parent);
    });
#else
    stop_fading();
#endif

    if (on_visibility_change)
        on_visibility_change(false);
}

// A message that asks whether to act on it. Leaving the popover in any other way than accepting it, such as by clicking
// outside it, dismisses the message.
MessagePopover::MessagePopover(QWidget* parent, int width, QString const& title, QString const& body, Optional<Action> dismiss, Action accept, QIcon const& icon, Optional<Action> link)
    : Popover(parent)
    , m_body(body)
{
    card().setObjectName("LadybirdMessagePopover");
    card().setFixedWidth(width);

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(16, 16, 16, 16);
    layout->setSpacing(6);

    auto* title_label = new QLabel(title, &card());
    title_label->setObjectName("LadybirdMessagePopoverTitle");
    title_label->setWordWrap(true);
    if (icon.isNull()) {
        layout->addWidget(title_label);
    } else {
        auto* header = new QHBoxLayout;
        header->setSpacing(12);
        m_icon_label = new QLabel(&card());
        m_icon_label->setFixedSize(32, 32);
        set_icon(icon);
        header->addWidget(m_icon_label, 0, Qt::AlignTop);
        header->addWidget(title_label, 1);
        layout->addLayout(header);
    }

    if (!body.isEmpty() || link.has_value()) {
        m_body_label = new QLabel(&card());
        m_body_label->setObjectName("LadybirdMessagePopoverBody");
        m_body_label->setWordWrap(true);
        layout->addWidget(m_body_label);
    }

    if (link.has_value()) {
        m_link_label = link->label;
        m_body_label->setTextFormat(Qt::RichText);
        m_body_label->setTextInteractionFlags(Qt::LinksAccessibleByMouse | Qt::LinksAccessibleByKeyboard);
        QObject::connect(m_body_label, &QLabel::linkActivated, this, [on_click = AK::move(link->on_click)](QString const&) {
            if (on_click)
                on_click();
        });
#if defined(AK_OS_MACOS)
        QObject::connect(m_body_label, &QLabel::linkHovered, this, [](QString const& link) {
            show_appkit_link_cursor(!link.isEmpty());
        });
#endif
    }
    show_body();

    layout->addSpacing(8);
    auto* button_layout = new QHBoxLayout;
    button_layout->setSpacing(8);
    button_layout->addStretch();
    layout->addLayout(button_layout);

    auto add_button = [&](Action action, char const* object_name) {
        auto* button = new QPushButton(action.label, &card());
        button->setObjectName(object_name);
        // NB: The platform style lays out a push button by a frame of its own rather than by the button, which would
        //     make it overlap its neighbors.
        button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        QObject::connect(button, &QPushButton::clicked, this, [this, on_click = AK::move(action.on_click)] {
            close();
            if (on_click)
                on_click();
        });
        button_layout->addWidget(button);
        return button;
    };
    if (dismiss.has_value()) {
        // NB: Escape does what a dismiss button that only closes the popover does, so only one that acts takes focus.
        auto only_closes = !dismiss->on_click;
        auto* dismiss_button = add_button(dismiss.release_value(), "LadybirdMessagePopoverDismissButton");
        if (only_closes)
            dismiss_button->setFocusPolicy(Qt::NoFocus);
    }
    add_button(AK::move(accept), "LadybirdMessagePopoverAcceptButton")->setDefault(true);
}

void MessagePopover::set_icon(QIcon const& icon)
{
    if (m_icon_label)
        m_icon_label->setPixmap(icon.pixmap(m_icon_label->size(), devicePixelRatioF()));
}

void MessagePopover::update_chrome_style(QPalette const& palette)
{
    setPalette(palette);
    setStyleSheet(ChromeStyle::message_popover_style_sheet(palette));
    show_body();
}

// NB: The link takes the color of the theme, which the label's rich text can only have inline.
void MessagePopover::show_body()
{
    if (!m_body_label)
        return;
    auto text = m_body;
    if (!m_link_label.isEmpty()) {
        text = m_body.toHtmlEscaped();
        if (!text.isEmpty())
            text.append(' ');
        text.append(QString(R"(<a href="link" style="color: %1; text-decoration: none;">%2</a>)").arg(Theme::panel().link.name(), m_link_label.toHtmlEscaped()));
    }
    m_body_label->setText(text);
}

// The Paste button stays disabled this long after the popover opens, and after each key pressed meanwhile, so a click
// or a key press meant for the page can't press it.
static constexpr int PASTE_BUTTON_ENABLE_DELAY_MS = 1000;

PastePopover::PastePopover(QWidget* parent)
    : Popover(parent)
{
    card().setObjectName("LadybirdMessagePopover");

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(6, 6, 6, 6);

    m_paste_button = new QPushButton("Paste", &card());
    m_paste_button->setObjectName("LadybirdMessagePopoverAcceptButton");
    m_paste_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_paste_button->setDefault(true);
    QObject::connect(m_paste_button, &QPushButton::clicked, this, [this] {
        answer(true);
        close();
    });
    layout->addWidget(m_paste_button);

    m_enable_timer = new QTimer(this);
    m_enable_timer->setSingleShot(true);
    m_enable_timer->setInterval(PASTE_BUTTON_ENABLE_DELAY_MS);
    QObject::connect(m_enable_timer, &QTimer::timeout, this, [this] {
        m_paste_button->setEnabled(true);
        m_paste_button->setFocus();
    });
}

void PastePopover::update_chrome_style(QPalette const& palette)
{
    setPalette(palette);
    setStyleSheet(ChromeStyle::message_popover_style_sheet(palette));
}

void PastePopover::ask(Function<void(bool)> on_answer)
{
    answer(false);
    m_on_answer = AK::move(on_answer);
    m_paste_button->setEnabled(false);
    m_enable_timer->start();
}

void PastePopover::answer(bool accepted)
{
    if (!m_on_answer)
        return;
    auto on_answer = AK::move(m_on_answer);
    m_on_answer = nullptr;
    on_answer(accepted);
}

void PastePopover::hideEvent(QHideEvent* event)
{
    Popover::hideEvent(event);
    m_enable_timer->stop();
    answer(false);
}

void PastePopover::keyPressEvent(QKeyEvent* event)
{
    if (!m_paste_button->isEnabled() && event->key() != Qt::Key_Escape)
        m_enable_timer->start();
    Popover::keyPressEvent(event);
}

void bring_anchor_into_view(QWidget const& anchor)
{
    if (auto* window = qobject_cast<BrowserWindow*>(anchor.window()))
        window->tab_widget().reveal_hidden_sidebar_for(anchor);
}

static int popover_anchor_gap(Popover const& popover)
{
    return popover.shows_arrow() ? POPOVER_ARROW_HEIGHT + POPOVER_ARROW_ANCHOR_GAP : POPOVER_ANCHOR_GAP;
}

QScreen* screen_for_popover_below(QWidget const& anchor, Optional<QRect> anchor_rect)
{
    return QGuiApplication::screenAt(anchor.mapToGlobal(anchor_rect.value_or(anchor.rect()).bottomRight()));
}

QScreen* screen_for_popover_above(QWidget const& anchor, Optional<QRect> anchor_rect)
{
    return QGuiApplication::screenAt(anchor.mapToGlobal(anchor_rect.value_or(anchor.rect()).topLeft()));
}

// How tall a card placed below or above the anchor can be and still fit on the anchor's screen.
int room_for_popover_below(Popover const& popover, QWidget const& anchor)
{
    auto anchor_position = anchor.mapToGlobal(anchor.rect().bottomRight());
    auto* screen = screen_for_popover_below(anchor);
    if (!screen)
        return NumericLimits<int>::max();
    return screen->availableGeometry().bottom() - (anchor_position.y() + popover_anchor_gap(popover));
}

int room_for_popover_above(Popover const& popover, QWidget const& anchor)
{
    auto anchor_top_left = anchor.mapToGlobal(anchor.rect().topLeft());
    auto* screen = screen_for_popover_above(anchor);
    if (!screen)
        return NumericLimits<int>::max();
    return anchor_top_left.y() - popover_anchor_gap(popover) - screen->availableGeometry().top();
}

static QRect anchor_rect_on_screen(QWidget const& anchor, QRect rect)
{
    return { anchor.mapToGlobal(rect.topLeft()), rect.size() };
}

static QPoint popover_arrow_tip(QRect anchor_on_screen, bool card_is_below_tip)
{
    auto y = card_is_below_tip ? anchor_on_screen.bottom() + 1 + POPOVER_ARROW_ANCHOR_GAP : anchor_on_screen.top() - POPOVER_ARROW_ANCHOR_GAP;
    return { anchor_on_screen.left() + (anchor_on_screen.width() / 2), y };
}

static int popover_card_x(Popover const& popover, PopoverAlignment alignment, QRect anchor_on_screen, int card_width)
{
    auto x = alignment == PopoverAlignment::Leading ? anchor_on_screen.left() : anchor_on_screen.right() - card_width;
    if (!popover.shows_arrow())
        return x;
    auto tip_x = popover_arrow_tip(anchor_on_screen, true).x();
    static constexpr int tip_inset = POPOVER_ARROW_TIP_INSET + POPOVER_ARROW_TIP_SLACK;
    return clamp(x, tip_x + tip_inset - card_width, tip_x - tip_inset);
}

// Places the popover's card below the anchor with their left or right edges aligned, kept on the anchor's screen, and
// above the anchor when there is no room below it. Only the shadow around the card may reach past the edge of the screen.
void move_popover_below(Popover& popover, QWidget& anchor, PopoverAlignment alignment, Optional<QRect> anchor_rect)
{
    bring_anchor_into_view(anchor);
    auto rect = anchor_rect.value_or(anchor.rect());
    auto card_size = popover.size().shrunkBy(popover.layout()->contentsMargins());
    auto anchor_on_screen = anchor_rect_on_screen(anchor, rect);
    auto gap = popover_anchor_gap(popover);
    QPoint card_position { popover_card_x(popover, alignment, anchor_on_screen, card_size.width()), anchor_on_screen.bottom() + gap };

    if (auto* screen = screen_for_popover_below(anchor, rect)) {
        auto available_geometry = screen->availableGeometry();
        if (card_position.x() < available_geometry.left())
            card_position.setX(available_geometry.left());
        if (card_position.x() + card_size.width() > available_geometry.right())
            card_position.setX(available_geometry.right() - card_size.width() + 1);
        if (card_position.y() + card_size.height() > available_geometry.bottom())
            card_position.setY(anchor_on_screen.top() - card_size.height() - gap);
        if (card_position.y() < available_geometry.top())
            card_position.setY(available_geometry.top());
    }

    popover.move_card_to(card_position);

    if (popover.shows_arrow()) {
        auto card_is_below = card_position.y() > anchor_on_screen.center().y();
        popover.point_arrow_at(popover_arrow_tip(anchor_on_screen, card_is_below), card_is_below);
        return;
    }

    // The popover grows out of the corner of its card nearest the anchor.
    auto anchor_x = alignment == PopoverAlignment::Leading ? card_position.x() : card_position.x() + card_size.width();
    popover.set_anchor_point(QPoint(anchor_x, card_position.y()));
}

void move_popover_above(Popover& popover, QWidget& anchor, PopoverAlignment alignment, Optional<QRect> anchor_rect)
{
    bring_anchor_into_view(anchor);
    auto rect = anchor_rect.value_or(anchor.rect());
    auto card_size = popover.size().shrunkBy(popover.layout()->contentsMargins());
    auto anchor_on_screen = anchor_rect_on_screen(anchor, rect);
    auto gap = popover_anchor_gap(popover);
    QPoint card_position { popover_card_x(popover, alignment, anchor_on_screen, card_size.width()), anchor_on_screen.top() - gap - card_size.height() };

    if (auto* screen = screen_for_popover_above(anchor, rect)) {
        auto available_geometry = screen->availableGeometry();
        if (card_position.x() + card_size.width() > available_geometry.right())
            card_position.setX(available_geometry.right() - card_size.width() + 1);
        if (card_position.x() < available_geometry.left())
            card_position.setX(available_geometry.left());
        if (card_position.y() < available_geometry.top())
            card_position.setY(available_geometry.top());
    }

    popover.move_card_to(card_position);

    if (popover.shows_arrow()) {
        popover.point_arrow_at(popover_arrow_tip(anchor_on_screen, false), false);
        return;
    }

    // The popover grows out of the corner of its card nearest the anchor.
    auto anchor_x = alignment == PopoverAlignment::Leading ? card_position.x() : card_position.x() + card_size.width();
    popover.set_anchor_point(QPoint(anchor_x, card_position.y() + card_size.height()));
}

// Cards that float over other content cast the same shadow as popovers, whether they are windows of their own or not.
void cast_popover_shadow(QWidget& card, qreal blur_radius, qreal offset)
{
    auto* shadow = new QGraphicsDropShadowEffect(&card);
    shadow->setBlurRadius(ChromeStyle::drop_shadow_blur_radius(blur_radius));
    shadow->setOffset(0, offset);
    shadow->setColor(QColor(0, 0, 0, Theme::is_dark() ? 115 : 41));
    card.setGraphicsEffect(shadow);
}

static constexpr int SHEET_SHADOW_MARGIN = 100;

#if !defined(AK_OS_MACOS)
struct FloatingShadowStyle {
    qreal corner_radius { 0 };
    qreal blur_radius { 0 };
    qreal offset { 0 };
    QColor surface_color;
    QColor shadow_color;
};

// The shape that casts the shadow, and the shadow around it. The shape lies under the surface, so only the shadow shows.
static QPixmap floating_shadow_pixmap(QSize surface_size, QMargins margins, FloatingShadowStyle const& style, qreal device_pixel_ratio)
{
    auto key = QStringLiteral("LadybirdFloatingShadow-%1x%2-%3-%4-%5-%6-%7-%8")
                   .arg(surface_size.width())
                   .arg(surface_size.height())
                   .arg(style.corner_radius)
                   .arg(style.blur_radius)
                   .arg(style.offset)
                   .arg(style.surface_color.rgba(), 0, 16)
                   .arg(style.shadow_color.rgba(), 0, 16)
                   .arg(device_pixel_ratio);
    QPixmap pixmap;
    if (QPixmapCache::find(key, &pixmap))
        return pixmap;

    QGraphicsScene scene;
    QPainterPath shape;
    shape.addRoundedRect(QRectF(QPointF(), surface_size), style.corner_radius, style.corner_radius);
    auto* item = scene.addPath(shape, Qt::NoPen, style.surface_color);
    auto* effect = new QGraphicsDropShadowEffect;
    effect->setBlurRadius(style.blur_radius);
    effect->setOffset(0, style.offset);
    effect->setColor(style.shadow_color);
    item->setGraphicsEffect(effect);

    auto size = surface_size.grownBy(margins);
    pixmap = QPixmap(size * device_pixel_ratio);
    pixmap.setDevicePixelRatio(device_pixel_ratio);
    pixmap.fill(Qt::transparent);
    QPainter painter(&pixmap);
    painter.setRenderHint(QPainter::Antialiasing);
    scene.render(&painter, QRectF(QPointF(), size), QRectF(QPointF(-margins.left(), -margins.top()), size));
    painter.end();

    QPixmapCache::insert(key, pixmap);
    return pixmap;
}

static void paint_floating_shadow(QPainter& painter, QSize surface_size, QMargins margins, FloatingShadowStyle const& style, qreal device_pixel_ratio)
{
    static constexpr int whole_pixels_at_quarter_scales = 4;
    auto shadow_reach = static_cast<int>(AK::ceil(style.blur_radius / device_pixel_ratio + style.corner_radius + style.offset));
    auto half_length = round_up_to_power_of_two(shadow_reach + 1, whole_pixels_at_quarter_scales);
    auto corner_extent = half_length - 1;
    auto stretchable_length = 2 * half_length;
    auto tile_surface_size = surface_size.boundedTo(QSize(stretchable_length, stretchable_length));
    auto pixmap = floating_shadow_pixmap(tile_surface_size, margins, style, device_pixel_ratio);

    struct Slice {
        int target_start { 0 };
        int target_length { 0 };
        int source_start { 0 };
        int source_length { 0 };
    };
    auto slice = [](int target_length, int source_length, int leading) -> Array<Slice, 3> {
        leading = min(leading, source_length - 1);
        auto trailing = source_length - leading - 1;
        return {
            Slice { 0, leading, 0, leading },
            Slice { leading, target_length - leading - trailing, leading, 1 },
            Slice { target_length - trailing, trailing, leading + 1, trailing },
        };
    };
    auto target_size = surface_size.grownBy(margins);
    auto source_size = tile_surface_size.grownBy(margins);
    auto columns = slice(target_size.width(), source_size.width(), margins.left() + corner_extent);
    auto rows = slice(target_size.height(), source_size.height(), margins.top() + corner_extent);
    for (auto const& row : rows) {
        for (auto const& column : columns) {
            QRectF target(column.target_start, row.target_start, column.target_length, row.target_length);
            QRectF source(column.source_start * device_pixel_ratio, row.source_start * device_pixel_ratio, column.source_length * device_pixel_ratio, row.source_length * device_pixel_ratio);
            if (!target.isEmpty())
                painter.drawPixmap(target, pixmap, source);
        }
    }
}
#endif

class FloatingShadow final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    // NB: On macOS, the shadow is a plain view right below the surface's native view, so it stacks above the page's
    //     native view, while letting the mouse through to it, and this widget stays hidden. Elsewhere the page and the
    //     surface are drawn in the window itself, so the shadow is a widget beside the surface.
    FloatingShadow(QWidget& surface, qreal corner_radius, FloatingShadowTone tone, FloatingShadowKind kind)
#if defined(AK_OS_MACOS)
        : QWidget(surface.window())
#else
        : QWidget(surface.parentWidget())
#endif
        , m_surface(&surface)
        , m_margins(kind == FloatingShadowKind::Sheet
                  ? QMargins(SHEET_SHADOW_MARGIN, 0, SHEET_SHADOW_MARGIN, SHEET_SHADOW_MARGIN)
                  : POPOVER_SHADOW_MARGINS)
        , m_corner_radius(corner_radius)
        , m_kind(kind)
        , m_tone(tone)
    {
#if !defined(AK_OS_MACOS)
        setAttribute(Qt::WA_TranslucentBackground);
        setAttribute(Qt::WA_ShowWithoutActivating);
        setAttribute(Qt::WA_TransparentForMouseEvents);
#endif

        watch_surface_and_its_ancestors();
        connect(&surface, &QObject::destroyed, this, &QObject::deleteLater);
        hide();
        follow_surface();
    }

#if defined(AK_OS_MACOS)
    void set_opacity(qreal opacity) { m_view_shadow.set_opacity(opacity); }
#endif

private:
    // The focus ring's line right outside the surface's edge is inside a softer ring this wide.
    static constexpr qreal FOCUS_RING_WIDTH = 2;

#if !defined(AK_OS_MACOS)
    // The shadow is darker over dark chrome.
    FloatingShadowStyle shadow_style() const
    {
        auto is_dark = m_tone == FloatingShadowTone::Dark || Theme::is_dark();
        auto is_sheet = m_kind == FloatingShadowKind::Sheet;
        return {
            .corner_radius = m_corner_radius,
            .blur_radius = ChromeStyle::drop_shadow_blur_radius(is_sheet ? 40 : 36),
            .offset = is_sheet ? 18.0 : 14.0,
            .surface_color = m_tone == FloatingShadowTone::Dark ? QColor(28, 28, 30) : Theme::panel().surface,
            .shadow_color = is_sheet ? QColor(0, 0, 0, is_dark ? 140 : 56) : QColor(0, 0, 0, is_dark ? 115 : 41),
        };
    }

    virtual void changeEvent(QEvent* event) override
    {
        // The theme can change without changing the palette, so that only a ThemeChange arrives.
        if (event->type() == QEvent::PaletteChange || event->type() == QEvent::ApplicationPaletteChange || event->type() == QEvent::ThemeChange)
            update();
        QWidget::changeEvent(event);
    }

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        if (m_kind == FloatingShadowKind::FocusedField)
            paint_focus_ring(painter);
        auto surface_size = rect().marginsRemoved(m_margins).size();
        if (!surface_size.isEmpty())
            paint_floating_shadow(painter, surface_size, m_margins, shadow_style(), devicePixelRatioF());
    }

    void paint_focus_ring(QPainter& painter) const
    {
        painter.save();
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setBrush(Qt::NoBrush);
        auto surface_rect = QRectF(rect().marginsRemoved(m_margins));
        auto ring_outset = 1 + (FOCUS_RING_WIDTH / 2);
        painter.setPen(QPen(Theme::focus_ring(), FOCUS_RING_WIDTH));
        painter.drawRoundedRect(surface_rect.adjusted(-ring_outset, -ring_outset, ring_outset, ring_outset), m_corner_radius + ring_outset, m_corner_radius + ring_outset);
        painter.setPen(QPen(Theme::focus_edge(), 1));
        painter.drawRoundedRect(surface_rect.adjusted(-0.5, -0.5, 0.5, 0.5), m_corner_radius + 0.5, m_corner_radius + 0.5);
        painter.restore();
    }
#endif

    virtual bool eventFilter(QObject*, QEvent* event) override
    {
        switch (event->type()) {
        case QEvent::Move:
        case QEvent::Resize:
        case QEvent::Show:
        case QEvent::Hide:
        case QEvent::ZOrderChange:
        case QEvent::PaletteChange:
            follow_surface();
            break;
        case QEvent::ParentChange:
            // NB: The surface can move to another window with its tab, so the shadow watches the widgets it now lies in.
            watch_surface_and_its_ancestors();
            follow_surface();
            break;
        default:
            break;
        }
        return false;
    }

    // The surface moves in the window when it or any widget it lies in moves.
    void watch_surface_and_its_ancestors()
    {
        if (!m_surface)
            return;
        for (QWidget* widget = m_surface; widget; widget = widget->isWindow() ? nullptr : widget->parentWidget())
            widget->installEventFilter(this);
    }

    void follow_surface()
    {
        // NB: The shadow is deleted only after its surface, and may still hear from the surface's window until then.
        if (m_is_following || !m_surface)
            return;
        TemporaryChange following { m_is_following, true };

        if (!m_surface->isVisible()) {
#if defined(AK_OS_MACOS)
            m_view_shadow.hide();
#else
            hide();
#endif
            return;
        }

#if defined(AK_OS_MACOS)
        // NB: The shadow belongs to the surface's window, so it is not deleted with a window the surface has left.
        if (parentWidget() != m_surface->window())
            setParent(m_surface->window(), windowFlags());

        // NB: Core Animation's blur radius is a little over 40% of the CSS one of the design.
        auto is_dark = m_tone == FloatingShadowTone::Dark || Theme::is_dark();
        auto fill_color = m_tone == FloatingShadowTone::Dark ? QColor(28, 28, 30) : Theme::panel().surface;
        if (m_kind == FloatingShadowKind::Sheet)
            m_view_shadow.follow(*m_surface, m_margins, m_corner_radius, 17, 18, QColor(0, 0, 0, is_dark ? 140 : 56), fill_color);
        else if (m_kind == FloatingShadowKind::FocusedField)
            m_view_shadow.follow(*m_surface, m_margins, m_corner_radius, 15, 14, QColor(0, 0, 0, is_dark ? 115 : 41), fill_color, AppKitViewFocusRing { Theme::focus_edge(), Theme::focus_ring(), FOCUS_RING_WIDTH });
        else
            m_view_shadow.follow(*m_surface, m_margins, m_corner_radius, 15, 14, QColor(0, 0, 0, is_dark ? 115 : 41), fill_color);
#else
        if (parentWidget() != m_surface->parentWidget())
            setParent(m_surface->parentWidget());
        setGeometry(m_surface->geometry().marginsAdded(m_margins));
        show();
        stackUnder(m_surface);
#endif
    }

    QPointer<QWidget> m_surface;
    QMargins m_margins;
    bool m_is_following { false };
    qreal m_corner_radius { 0 };
    FloatingShadowKind m_kind { FloatingShadowKind::Popover };
    FloatingShadowTone m_tone { FloatingShadowTone::FollowTheme };
#if defined(AK_OS_MACOS)
    AppKitViewShadow m_view_shadow;
#endif
};

QWidget& cast_floating_shadow(QWidget& surface, qreal corner_radius, FloatingShadowTone tone, FloatingShadowKind kind)
{
    return *new FloatingShadow(surface, corner_radius, tone, kind);
}

void set_floating_window_opacity(QWidget& window, qreal opacity)
{
#if defined(AK_OS_MACOS)
    if (auto* shadow = as_if<FloatingShadow>(window))
        shadow->set_opacity(opacity);
    else
        set_appkit_view_opacity(window, opacity);
#else
#    if defined(USE_DIRECTX)
    if (auto* layer = FloatingSurfaceLayer::of(window)) {
        layer->set_opacity(opacity);
        return;
    }
#    endif
    // NB: Wayland has no window opacity, and a widget in a window has none either, so those fade by an effect instead.
    static auto const has_window_opacity = !QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
    if (window.isWindow() && has_window_opacity) {
        // NB: A compositing manager blends top-level windows only, and may apply the opacity of a window embedded in
        //     one to the whole top-level window. An embedded window can't fade by an effect either, as it would fade
        //     from black, so it stays opaque.
        if (auto* handle = window.windowHandle(); !handle || !handle->parent())
            window.setWindowOpacity(opacity);
        return;
    }
    auto* effect = qobject_cast<QGraphicsOpacityEffect*>(window.graphicsEffect());
    if (opacity >= 1.0) {
        if (effect)
            window.setGraphicsEffect(nullptr);
        return;
    }
    if (!effect) {
        // NB: A widget has only one effect, and one it casts its shadow with is left alone.
        if (window.graphicsEffect())
            return;
        effect = new QGraphicsOpacityEffect(&window);
        window.setGraphicsEffect(effect);
    }
    effect->setOpacity(opacity);
#endif
}

PopoverSwitch::PopoverSwitch(QWidget* parent)
    : QCheckBox(parent)
{
    setAttribute(Qt::WA_MacShowFocusRect, false);
    setAttribute(Qt::WA_LayoutUsesWidgetRect);
    setFocusPolicy(Qt::StrongFocus);
    setFixedSize(sizeHint());
}

static constexpr int CHECK_BOX_SIZE = 16;
static constexpr int CHECK_BOX_TEXT_GAP = 8;

PopoverCheckBox::PopoverCheckBox(QString const& text, QWidget* parent)
    : QCheckBox(text, parent)
{
    setAttribute(Qt::WA_MacShowFocusRect, false);
}

// Focus that came from a click isn't ringed.
static bool is_keyboard_focus_reason(Qt::FocusReason reason)
{
    return reason == Qt::TabFocusReason || reason == Qt::BacktabFocusReason || reason == Qt::ShortcutFocusReason;
}

void PopoverSwitch::focusInEvent(QFocusEvent* event)
{
    m_has_keyboard_focus = is_keyboard_focus_reason(event->reason());
    QCheckBox::focusInEvent(event);
}

void PopoverCheckBox::focusInEvent(QFocusEvent* event)
{
    m_has_keyboard_focus = is_keyboard_focus_reason(event->reason());
    QCheckBox::focusInEvent(event);
}

QSize PopoverCheckBox::sizeHint() const
{
    auto metrics = fontMetrics();
    return { CHECK_BOX_SIZE + CHECK_BOX_TEXT_GAP + metrics.horizontalAdvance(text()), max(CHECK_BOX_SIZE, metrics.height()) };
}

void PopoverCheckBox::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);
    QRectF box { 0, (height() - CHECK_BOX_SIZE) / 2.0, CHECK_BOX_SIZE, CHECK_BOX_SIZE };
    auto const& panel = Theme::panel();
    if (isChecked()) {
        painter.setPen(Qt::NoPen);
        painter.setBrush(Theme::accent());
        painter.drawRoundedRect(box, 4, 4);
        // The check is drawn on a 16 px grid, scaled into the middle of the box.
        painter.save();
        painter.translate(box.center());
        painter.scale(11.0 / 16, 11.0 / 16);
        painter.translate(-8, -8);
        painter.setPen(QPen(Qt::white, 2.4, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
        QPointF check[] { { 3.5, 8.5 }, { 6.5, 11.5 }, { 12.5, 4.5 } };
        painter.drawPolyline(check, 3);
        painter.restore();
    } else {
        painter.setPen(QPen(panel.shortcut, 1.5));
        painter.setBrush(panel.page);
        painter.drawRoundedRect(box.adjusted(0.75, 0.75, -0.75, -0.75), 3.25, 3.25);
    }
    if (hasFocus() && m_has_keyboard_focus)
        ChromeStyle::paint_focus_ring(painter, box, 4);

    painter.setPen(palette().color(foregroundRole()));
    painter.drawText(QRectF(CHECK_BOX_SIZE + CHECK_BOX_TEXT_GAP, 0, width() - CHECK_BOX_SIZE - CHECK_BOX_TEXT_GAP, height()), Qt::AlignLeft | Qt::AlignVCenter, text());
}

void PopoverSwitch::paintEvent(QPaintEvent*)
{
    QPainter painter(this);
    painter.setRenderHint(QPainter::Antialiasing);
    QRectF track { (width() - 32) / 2.0, (height() - 18) / 2.0, 32, 18 };
    auto track_color = isChecked() ? Theme::accent() : (Theme::is_dark() ? QColor(0x48484e) : QColor(0xbcbcc2));
    // A switch that can't be turned fades, knob and all, so it doesn't look as though it could.
    if (!isEnabled())
        painter.setOpacity(0.4);

    painter.setPen(Qt::NoPen);
    painter.setBrush(track_color);
    painter.drawRoundedRect(track, 9, 9);

    auto knob_x = isChecked() != (layoutDirection() == Qt::RightToLeft) ? track.right() - 16 : track.left() + 2;
    painter.setBrush(QColor(0, 0, 0, 40));
    painter.drawEllipse(QRectF(knob_x, track.top() + 3, 14, 14));
    painter.setBrush(Qt::white);
    painter.drawEllipse(QRectF(knob_x, track.top() + 2, 14, 14));

    if (hasFocus() && m_has_keyboard_focus) {
        painter.setOpacity(1);
        ChromeStyle::paint_focus_ring(painter, track, 9);
    }
}

}
