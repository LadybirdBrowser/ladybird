/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Matthew Costa <ucosty@gmail.com>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/GenericShorthands.h>
#include <AK/kmalloc.h>
#include <LibURL/InternalURLs.h>
#include <LibWebView/Application.h>
#include <LibWebView/CrashReportOutbox.h>
#include <LibWebView/WebCompatReport.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/ChromeLayout.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ContextMenus.h>
#include <UI/Qt/DownloadPresentation.h>
#include <UI/Qt/ElidedLabel.h>
#include <UI/Qt/ExtensionPopover.h>
#include <UI/Qt/FeedbackPopover.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/LadybirdButton.h>
#include <UI/Qt/LocationEdit.h>
#if defined(AK_OS_MACOS)
#    include <UI/Qt/MacWindow.h>
#endif
#include <UI/Qt/Menu.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/PerformanceMonitorWidget.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#if defined(USE_DIRECTX)
#    include <UI/Qt/FloatingSurfaceLayer.h>
#endif
#include <UI/Qt/WindowControlButton.h>
#include <UI/Qt/WindowToolbar.h>

#include <QApplication>
#include <QCursor>
#include <QDynamicPropertyChangeEvent>
#include <QFont>
#include <QFontMetrics>
#include <QFrame>
#include <QGraphicsOpacityEffect>
#include <QHBoxLayout>
#include <QIcon>
#include <QKeyEvent>
#include <QMenu>
#include <QMouseEvent>
#include <QPainter>
#include <QPixmap>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QScreen>
#include <QScrollArea>
#include <QScrollBar>
#include <QStyleOptionToolButton>
#include <QStylePainter>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>
#include <QVariantAnimation>
#include <QWidgetAction>
#include <QWindow>

namespace Ladybird {

static Web::HTML::ActivateTab activate_tab_for_modifiers(Qt::KeyboardModifiers modifiers)
{
    return modifiers.testFlag(Qt::ShiftModifier) ? Web::HTML::ActivateTab::Yes : Web::HTML::ActivateTab::No;
}

class ToolbarButton : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ToolbarButton(QWidget* parent, ChromeStyle::ControlFrameStyle frame_style = ChromeStyle::ControlFrameStyle::ToolbarButton)
        : QToolButton(parent)
        , m_frame_style(frame_style)
    {
        QObject::connect(&m_icon_motion_animation, &QVariantAnimation::valueChanged, this, [this] { update(); });
        QObject::connect(&m_icon_motion_animation, &QVariantAnimation::finished, this, [this] { update(); });
    }

    Function<void(Web::HTML::ActivateTab)> on_open_in_new_tab;

    // NB: A style sheet that sets a button's minimum size resets it when the button is polished again, so the button
    //     keeps the size as its size hint as well.
    void set_size(QSize size)
    {
        m_size = size;
        setFixedSize(size);
    }

    virtual QSize sizeHint() const override { return m_size.isValid() ? m_size : QToolButton::sizeHint(); }

    bool click_opens_in_new_tab() const
    {
        return can_open_in_new_tab() && QApplication::keyboardModifiers().testFlag(Qt::ControlModifier);
    }

    // A click or a change of state moves the icon a little: back and forward nudge their way, and the downloads arrow
    // drops into place as the button appears and bobs once as a download finishes.
    enum class IconMotion : u8 {
        NudgeLeft,
        NudgeRight,
        DropIn,
        Bob,
    };

    void play_icon_motion(IconMotion motion)
    {
        if (SystemAppearance::prefers_reduced_motion())
            return;
        m_icon_motion = motion;
        // NB: A click can disable its button, as going back to the first page does with the back button. The motion
        //     plays out as the button looked when it started.
        m_icon_motion_is_hovered = underMouse();
        m_icon_motion_animation.stop();
        m_icon_motion_animation.setStartValue(0.0);
        m_icon_motion_animation.setEndValue(1.0);
        switch (motion) {
        case IconMotion::NudgeLeft:
        case IconMotion::NudgeRight:
            m_icon_motion_animation.setDuration(NUDGE_DURATION_MS);
            break;
        case IconMotion::DropIn:
            m_icon_motion_animation.setDuration(DROP_IN_DURATION_MS);
            break;
        case IconMotion::Bob:
            m_icon_motion_animation.setDuration(BOB_DURATION_MS);
            break;
        }
        m_icon_motion_animation.start();
    }

protected:
    virtual bool can_open_in_new_tab() const { return static_cast<bool>(on_open_in_new_tab); }

    QRect icon_rect() const
    {
        return QRect(QPoint((width() - iconSize().width()) / 2, (height() - iconSize().height()) / 2), iconSize());
    }

    QIcon::Mode icon_mode() const
    {
        return isEnabled() ? (underMouse() ? QIcon::Active : QIcon::Normal) : QIcon::Disabled;
    }

    virtual void paintEvent(QPaintEvent*) override
    {
        if (m_icon_motion_animation.state() == QAbstractAnimation::Running) {
            QPainter painter(this);
            if (isEnabled()) {
                ChromeStyle::paint_control_frame(painter, *this, m_frame_style);
            } else if (m_icon_motion_is_hovered && underMouse()) {
                painter.setRenderHint(QPainter::Antialiasing, true);
                painter.setPen(Qt::NoPen);
                painter.setBrush(Theme::chrome(*this).toolbar_button_hover);
                painter.drawRoundedRect(QRectF(rect()), ChromeStyle::CONTROL_FRAME_RADIUS, ChromeStyle::CONTROL_FRAME_RADIUS);
                painter.setRenderHint(QPainter::Antialiasing, false);
            }
            auto mode = isEnabled() ? icon_mode() : (m_icon_motion_is_hovered && underMouse() ? QIcon::Active : QIcon::Normal);
            auto progress = m_icon_motion_animation.currentValue().toReal();
            switch (m_icon_motion) {
            case IconMotion::NudgeLeft:
                painter.translate(-NUDGE_DISTANCE * Motion::there_and_back(progress, NUDGE_PEAK_AT), 0);
                break;
            case IconMotion::NudgeRight:
                painter.translate(NUDGE_DISTANCE * Motion::there_and_back(progress, NUDGE_PEAK_AT), 0);
                break;
            case IconMotion::DropIn: {
                auto eased = Motion::enter_easing().valueForProgress(progress);
                painter.translate(0, -DROP_IN_DISTANCE * (1 - eased));
                painter.setOpacity(eased);
                break;
            }
            case IconMotion::Bob:
                painter.translate(0, BOB_DISTANCE * Motion::there_and_back(progress, BOB_PEAK_AT));
                break;
            }
            icon().paint(&painter, icon_rect(), Qt::AlignCenter, mode);
            return;
        }

        QStyleOptionToolButton option;
        initStyleOption(&option);

        QStylePainter painter(this);
        ChromeStyle::paint_control_frame(painter, *this, m_frame_style);

        painter.drawComplexControl(QStyle::CC_ToolButton, option);
    }

    virtual void mousePressEvent(QMouseEvent* event) override
    {
        if (event->button() == Qt::MiddleButton && can_open_in_new_tab())
            event->accept();
        else
            QToolButton::mousePressEvent(event);
    }

    virtual void mouseReleaseEvent(QMouseEvent* event) override
    {
        if (event->button() == Qt::MiddleButton && can_open_in_new_tab()) {
            if (rect().contains(event->position().toPoint()))
                on_open_in_new_tab(activate_tab_for_modifiers(event->modifiers()));
            event->accept();
        } else {
            QToolButton::mouseReleaseEvent(event);
        }
    }

    // QToolButton triggers its default action from here, once a click has completed.
    virtual void nextCheckState() override
    {
        if (click_opens_in_new_tab()) {
            on_open_in_new_tab(activate_tab_for_modifiers(QApplication::keyboardModifiers()));
            return;
        }
        QToolButton::nextCheckState();
    }

private:
    ChromeStyle::ControlFrameStyle m_frame_style;
    QSize m_size;
    static constexpr int NUDGE_DURATION_MS = 180;
    static constexpr qreal NUDGE_DISTANCE = 2;
    static constexpr qreal NUDGE_PEAK_AT = 0.4;
    static constexpr int DROP_IN_DURATION_MS = 220;
    static constexpr qreal DROP_IN_DISTANCE = 4;
    static constexpr int BOB_DURATION_MS = 260;
    static constexpr qreal BOB_DISTANCE = 2;
    static constexpr qreal BOB_PEAK_AT = 0.45;

    IconMotion m_icon_motion { IconMotion::NudgeLeft };
    bool m_icon_motion_is_hovered { false };
    QVariantAnimation m_icon_motion_animation;
};

// The reload button becomes a stop button while the page loads. So that one click does not do what the user did not aim
// at, a stop button under the pointer stays until the pointer leaves or a short delay passes, and a click within the
// double-click interval of a click on the other action is ignored, so a double-click does not stop the reload it
// started or reload the page it stopped. The
// reload action stays attached to the button while it shows stop, so its shortcuts still work during a load. Like the
// back and forward buttons, it moves only when clicked: a load started or stopped otherwise changes its icon at once.
class ReloadButton final : public ToolbarButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ReloadButton(QWidget* parent)
        : ToolbarButton(parent)
    {
        QObject::connect(&m_morph, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_morph_progress = value.toReal();
            update();
        });

        // NB: A coarse timer can fire early, and show the stop icon for a load that ends just inside the delay.
        m_morph_delay_timer.setSingleShot(true);
        m_morph_delay_timer.setTimerType(Qt::PreciseTimer);
        m_morph_delay_timer.setInterval(MORPH_DELAY_MS);
        QObject::connect(&m_morph_delay_timer, &QTimer::timeout, this, [this] {
            show_stop_mode();
            if (m_load_was_started_by_click)
                morph_to(1);
            else
                show_morph_at(1);
        });

        m_last_click_timer.setSingleShot(true);
        m_last_click_timer.setInterval(QApplication::doubleClickInterval());

        m_stop_to_reload_timer.setSingleShot(true);
        m_stop_to_reload_timer.setInterval(STOP_TO_RELOAD_DELAY_MS);
        QObject::connect(&m_stop_to_reload_timer, &QTimer::timeout, this, [this] {
            change_mode(m_intended_mode, ForceChange::Yes);
        });

        // NB: A stop click that arrives after the load ended has nothing to stop, so show the reload button right away.
        QObject::connect(this, &QToolButton::clicked, this, [this] {
            if (m_visible_mode == Mode::Stop)
                change_mode(m_intended_mode, ForceChange::Yes);
        });
    }

    void set_actions(QAction& reload_action, QAction& reload_bypassing_cache_action, QAction& stop_action)
    {
        m_reload_action = &reload_action;
        m_reload_bypassing_cache_action = &reload_bypassing_cache_action;
        m_stop_action = &stop_action;
    }

    void set_loading(bool is_loading)
    {
        change_mode(is_loading ? Mode::Stop : Mode::Reload, ForceChange::No);
    }

    // Another tab's state is shown as it stands, without the motion of a change.
    void show_loading_at_once(bool is_loading)
    {
        m_morph_delay_timer.stop();
        show_morph_at(is_loading ? 1 : 0);
        m_last_click_timer.stop();
        m_reload_click_is_pending = false;
        m_stop_was_clicked = false;
        m_stop_to_reload_timer.stop();
        m_intended_mode = m_visible_mode = is_loading ? Mode::Stop : Mode::Reload;
        setDefaultAction(is_loading ? m_stop_action : m_reload_action);
        update();
    }

protected:
    virtual bool can_open_in_new_tab() const override
    {
        return m_visible_mode == Mode::Reload && ToolbarButton::can_open_in_new_tab();
    }

    virtual void leaveEvent(QEvent* event) override
    {
        ToolbarButton::leaveEvent(event);
        change_mode(m_intended_mode, ForceChange::Yes);
    }

    // A Shift-click on the reload button reloads bypassing the HTTP cache, and one on the stop button stops the load as
    // any other click there does.
    virtual void nextCheckState() override
    {
        // NB: Only a click that reaches an action counts, so a press released outside the button does not animate it.
        //     During the morph delay the button is still the reload button, but it is about to be the stop button, so
        //     the second click of a double-click on reload is ignored there too.
        //     A click that opens a new tab acts on no load here, so it neither counts nor is ignored.
        auto opens_in_new_tab = click_opens_in_new_tab();
        auto clicked_mode = m_visible_mode == Mode::Stop || m_morph_delay_timer.isActive() ? Mode::Stop : Mode::Reload;
        if (!opens_in_new_tab && m_last_click_timer.isActive() && clicked_mode != m_last_clicked_mode)
            return;
        if (m_visible_mode == Mode::Stop)
            m_stop_was_clicked = true;
        if (!opens_in_new_tab) {
            m_last_clicked_mode = m_visible_mode;
            m_last_click_timer.start();
            m_reload_click_is_pending = m_visible_mode == Mode::Reload;
        }
        if (m_visible_mode == Mode::Reload && !opens_in_new_tab && QApplication::keyboardModifiers().testFlag(Qt::ShiftModifier)) {
            m_reload_bypassing_cache_action->trigger();
            return;
        }
        ToolbarButton::nextCheckState();
    }

private:
    static constexpr int STOP_TO_RELOAD_DELAY_MS = 1000;
    static constexpr int MORPH_DURATION_MS = 400;
    static constexpr int MORPH_DELAY_MS = 100;

    enum class Mode {
        Reload,
        Stop,
    };

    enum class ForceChange {
        No,
        Yes,
    };

    void change_mode(Mode mode, ForceChange force_change)
    {
        // NB: A stop click belongs to the load it stopped, not to one that starts while the stop button is held.
        if (mode == Mode::Stop && m_intended_mode == Mode::Reload)
            m_stop_was_clicked = false;
        m_intended_mode = mode;

        // NB: The stop button is held under the pointer only once it shows stop; a morph toward it still turns back.
        auto change_is_safe = mode == Mode::Stop || m_visible_mode != Mode::Stop || m_morph.state() == QAbstractAnimation::Running;
        if (force_change == ForceChange::Yes || !underMouse() || change_is_safe) {
            m_stop_to_reload_timer.stop();
            // A load that ends within a moment never turns the button into the stop button: it stays the reload button,
            // action and all, until the delay passes. One that starts while the arrow is still turning back turns it
            // around at once. A morph under way turns back rather than jumping, whatever changed the load.
            if (mode == Mode::Stop) {
                if (m_visible_mode == Mode::Stop || m_morph_delay_timer.isActive())
                    return;
                // NB: A reload click animates the one load it started, not another that starts within the same interval.
                m_load_was_started_by_click = m_reload_click_is_pending && m_last_click_timer.isActive();
                m_reload_click_is_pending = false;
                if (m_morph_progress > 0) {
                    show_stop_mode();
                    morph_to(1);
                } else {
                    m_morph_delay_timer.start();
                }
                return;
            }
            m_morph_delay_timer.stop();
            if (m_stop_was_clicked || m_morph.state() == QAbstractAnimation::Running)
                morph_to(0);
            else
                show_morph_at(0);
            m_stop_was_clicked = false;
            m_visible_mode = Mode::Reload;
            setDefaultAction(m_reload_action);
            return;
        }

        if (m_visible_mode == Mode::Stop && !m_stop_to_reload_timer.isActive())
            m_stop_to_reload_timer.start();
    }

    void show_stop_mode()
    {
        m_stop_was_clicked = false;
        m_visible_mode = Mode::Stop;
        setDefaultAction(m_stop_action);
    }

    // The arrow morphs into the stop icon as a load starts, and back as it ends. A change partway through turns back
    // from where the morph is, at the same pace.
    void morph_to(qreal target)
    {
        if (SystemAppearance::prefers_reduced_motion() || !isVisible()) {
            show_morph_at(target);
            return;
        }
        auto duration = qRound(MORPH_DURATION_MS * abs(target - m_morph_progress));
        if (duration <= 0) {
            show_morph_at(target);
            return;
        }
        m_morph.stop();
        m_morph.setStartValue(m_morph_progress);
        m_morph.setEndValue(target);
        m_morph.setDuration(duration);
        m_morph.start();
    }

    void show_morph_at(qreal progress)
    {
        m_morph.stop();
        m_morph_progress = progress;
        update();
    }

    virtual void paintEvent(QPaintEvent* event) override
    {
        auto shows_action_icon = m_morph.state() != QAbstractAnimation::Running
            && m_morph_progress == (m_visible_mode == Mode::Stop ? 1 : 0);
        if (shows_action_icon) {
            ToolbarButton::paintEvent(event);
            return;
        }

        QPainter painter(this);
        ChromeStyle::paint_control_frame(painter, *this, ChromeStyle::ControlFrameStyle::ToolbarButton);
        QIcon icon;
        if (m_morph_progress <= 0)
            icon = m_reload_action->icon();
        else if (m_morph_progress >= 1)
            icon = m_stop_action->icon();
        else
            icon = create_reload_to_stop_icon(Theme::chrome_palette(*this), ChromeStyle::window_activity(*this), m_morph_progress, iconSize().width());
        icon.paint(&painter, icon_rect(), Qt::AlignCenter, icon_mode());
    }

    QAction* m_reload_action { nullptr };
    QAction* m_reload_bypassing_cache_action { nullptr };
    QAction* m_stop_action { nullptr };
    QVariantAnimation m_morph;
    qreal m_morph_progress { 0 };
    QTimer m_morph_delay_timer;
    bool m_load_was_started_by_click { false };
    bool m_stop_was_clicked { false };
    Mode m_visible_mode { Mode::Reload };
    Mode m_intended_mode { Mode::Reload };
    QTimer m_last_click_timer;
    Mode m_last_clicked_mode { Mode::Reload };
    bool m_reload_click_is_pending { false };
    QTimer m_stop_to_reload_timer;
};

static constexpr QSize TOOLBAR_BUTTON_SIZE { 32, 28 };

// The downloads button appears at the end of the toolbar once there are downloads, and opens the list of them. While
// they are under way, a ring around it fills as they progress, or turns while their progress is not known. A failed
// download marks it with a dot until the list is looked at.
class DownloadsButton final : public ToolbarButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DownloadsButton(QWidget* parent)
        : ToolbarButton(parent)
    {
        setObjectName("LadybirdDownloadsButton");
        setAccessibleName("Downloads");
        // NB: The button stays checked while the list of downloads is open.
        setCheckable(true);
        setAutoRaise(true);
        setFocusPolicy(Qt::TabFocus);
        setIconSize({ TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE });
        setFixedSize(TOOLBAR_BUTTON_SIZE);
        setAttribute(Qt::WA_LayoutUsesWidgetRect);
        hide();

        m_ring_animation.setDuration(ChromeStyle::LOADING_RING_PERIOD_MS);
        m_ring_animation.setStartValue(0.0);
        m_ring_animation.setEndValue(1.0);
        m_ring_animation.setLoopCount(-1);
        QObject::connect(&m_ring_animation, &QVariantAnimation::valueChanged, this, [this] { update(); });

        m_ring_fade.setDuration(RING_FADE_DURATION_MS);
        QObject::connect(&m_ring_fade, &QVariantAnimation::valueChanged, this, [this] { update(); });
        QObject::connect(&m_ring_fade, &QVariantAnimation::finished, this, [this] { update_icon_size(); });

        m_progress_animation.setDuration(PROGRESS_GLIDE_DURATION_MS);
        QObject::connect(&m_progress_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_shown_progress = value.toReal();
            update();
        });
    }

    void set_progress(bool downloading, Optional<double> progress)
    {
        if (m_downloading == downloading && m_progress == progress)
            return;
        // The ring fades in as downloads start, and out as they end, showing how far they had got.
        if (m_downloading != downloading) {
            m_ring_fade.stop();
            if (!SystemAppearance::prefers_reduced_motion() && isVisible()) {
                m_ring_fade.setStartValue(downloading ? 0.0 : 1.0);
                m_ring_fade.setEndValue(downloading ? 1.0 : 0.0);
                m_ring_fade.start();
            }
        }
        if (m_downloading && !downloading)
            m_progress_at_end = m_shown_progress;
        // The ring glides to each new amount rather than jumping to it.
        m_progress_animation.stop();
        if (progress.has_value() && downloading) {
            if (!m_downloading || !m_progress.has_value() || SystemAppearance::prefers_reduced_motion()) {
                m_shown_progress = *progress;
            } else {
                m_progress_animation.setStartValue(m_shown_progress);
                m_progress_animation.setEndValue(*progress);
                m_progress_animation.start();
            }
        }
        m_downloading = downloading;
        m_progress = progress;
        auto should_turn = downloading && !progress.has_value() && isVisible();
        if (should_turn && m_ring_animation.state() != QAbstractAnimation::Running)
            m_ring_animation.start();
        else if (!should_turn)
            m_ring_animation.stop();
        update_icon_size();
        update();
    }

    void set_needs_attention(bool needs_attention)
    {
        if (m_needs_attention == needs_attention)
            return;
        m_needs_attention = needs_attention;
        update();
    }

private:
    // The arrow shrinks while the ring is around it, so that it keeps clear of the ring.
    void update_icon_size()
    {
        auto ring_is_shown = m_downloading || m_ring_fade.state() == QAbstractAnimation::Running;
        auto size = ring_is_shown ? ICON_SIZE_WITHIN_RING : TOOLBAR_ICON_SIZE;
        if (iconSize().width() != size)
            setIconSize({ size, size });
    }

    virtual void paintEvent(QPaintEvent* event) override
    {
        ToolbarButton::paintEvent(event);

        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing, true);
        auto palette = Theme::chrome_palette(*this);
        // NB: The arrow is drawn around the middle of the icon grid at 7.5, half a unit above and left of the middle of
        //     the icon, so the ring is centered on it there.
        auto grid_offset = 0.5 * iconSize().width() / CHROME_ICON_CANVAS_SIZE;
        auto center = QRectF(icon_rect()).center() - QPointF(grid_offset, grid_offset);
        auto ring_is_fading = m_ring_fade.state() == QAbstractAnimation::Running;
        if (m_downloading || ring_is_fading) {
            painter.save();
            if (ring_is_fading)
                painter.setOpacity(m_ring_fade.currentValue().toReal());
            auto progress = m_downloading ? (m_progress.has_value() ? Optional<double> { m_shown_progress } : Optional<double> {}) : m_progress_at_end;
            if (progress.has_value())
                ChromeStyle::paint_progress_ring(painter, palette, center, *progress);
            else
                ChromeStyle::paint_loading_ring(painter, palette, center, ChromeStyle::LoadingRingSize::ToolbarButton);
            painter.restore();
        }
        if (m_needs_attention) {
            QPointF dot_center { width() - 7.0, 6.0 };
            painter.setPen(Qt::NoPen);
            painter.setBrush(Theme::chrome(palette).toolbar);
            painter.drawEllipse(dot_center, 5.5, 5.5);
            painter.setBrush(Theme::chrome(palette).warning);
            painter.drawEllipse(dot_center, 3.5, 3.5);
        }
        if (hasFocus()) {
            // The focus ring is drawn around the given rectangle, so this leaves room for it within the button.
            ChromeStyle::paint_focus_ring(painter, QRectF(rect()).adjusted(3, 3, -3, -3), ChromeStyle::CONTROL_FRAME_RADIUS - 3);
        }
    }

    static constexpr int RING_FADE_DURATION_MS = 200;
    static constexpr int PROGRESS_GLIDE_DURATION_MS = 300;
    static constexpr int ICON_SIZE_WITHIN_RING = 14;

    bool m_downloading { false };
    Optional<double> m_progress;
    Optional<double> m_progress_at_end;
    double m_shown_progress { 0 };
    QVariantAnimation m_progress_animation;
    bool m_needs_attention { false };
    QVariantAnimation m_ring_animation;
    QVariantAnimation m_ring_fade;
};

// The feedback button ends the toolbar of builds that are still being tested, and opens the ways to send feedback. A
// dot marks it while crash reports wait to be reviewed.
class FeedbackButton final : public ToolbarButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit FeedbackButton(QWidget* parent)
        : ToolbarButton(parent)
    {
        setObjectName("LadybirdFeedbackButton");
        setToolTip("Send feedback");
        setAccessibleName("Send feedback");
        // NB: The button stays checked while the popover is open.
        setCheckable(true);
        setAutoRaise(true);
        setFocusPolicy(Qt::NoFocus);
        setIconSize({ TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE });
        setFixedSize(TOOLBAR_BUTTON_SIZE);
        setAttribute(Qt::WA_LayoutUsesWidgetRect);

        m_dot_animation.setDuration(Motion::BASE);
        m_dot_animation.setEasingCurve(Motion::enter_easing());
        m_dot_animation.setStartValue(0.0);
        m_dot_animation.setEndValue(1.0);
        QObject::connect(&m_dot_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_dot_scale = value.toDouble();
            update();
        });
    }

    void set_crash_reports_waiting(bool crash_reports_waiting)
    {
        if (m_crash_reports_waiting == crash_reports_waiting)
            return;
        m_crash_reports_waiting = crash_reports_waiting;
        setAccessibleName(crash_reports_waiting ? "Send feedback, crash reports waiting" : "Send feedback");

        // A dot that is already there when a window opens was not just earned, so it does not animate.
        m_dot_animation.stop();
        m_dot_scale = 1;
        if (crash_reports_waiting && isVisible() && !SystemAppearance::prefers_reduced_motion()) {
            m_dot_scale = 0;
            m_dot_animation.start();
        }
        update();
    }

private:
    virtual void paintEvent(QPaintEvent* event) override
    {
        ToolbarButton::paintEvent(event);
        if (!m_crash_reports_waiting)
            return;

        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing, true);
        auto palette = Theme::chrome_palette(*this);
        QPointF dot_center { width() - 9.5, 7.5 };
        painter.setPen(Qt::NoPen);
        painter.setBrush(Theme::chrome(palette).toolbar);
        painter.drawEllipse(dot_center, 5.5 * m_dot_scale, 5.5 * m_dot_scale);
        // NB: In the icon's color, the dot would fuse with the glyph it sits on.
        painter.setBrush(ChromeStyle::crash_reports_dot_color(palette));
        painter.drawEllipse(dot_center, 3.5 * m_dot_scale, 3.5 * m_dot_scale);
    }

    bool m_crash_reports_waiting { false };
    QVariantAnimation m_dot_animation;
    qreal m_dot_scale { 1 };
};

template<typename ButtonType = ToolbarButton>
static ButtonType* create_toolbar_button(QWidget& parent, QAction& action)
{
    auto* button = new ButtonType(&parent);
    button->setDefaultAction(&action);
    button->setAutoRaise(true);
    button->setFocusPolicy(Qt::NoFocus);
    button->setIconSize({ TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE });
    button->setFixedSize(TOOLBAR_BUTTON_SIZE);
    // NB: The platform style pads tool buttons for its own frame, which would space them further apart than the design.
    button->setAttribute(Qt::WA_LayoutUsesWidgetRect);

    // FIXME: In Menu.cpp, we set the initial visibility of the action before we've associated it with this QToolButton.
    //        It would be nicer if we didn't have to do this here.
    button->setVisible(action.isVisible());

    return button;
}

// The buttons in the toolbar sit close together, while the address field keeps a wider gap on either side.
static constexpr int TOOLBAR_SPACING = 2;
// The separator after the collapsed sidebar's buttons keeps a little more room on either side.
static constexpr int SIDEBAR_SLOT_SEPARATOR_MARGIN = 6;
// NB: With the toolbar's spacing, the address field starts 8 px after the reload button.
static constexpr int TOOLBAR_LOCATION_EDIT_MARGIN = 6;
// The address field's focus ring reaches 3 px past its edge. With the toolbar's spacing, this room also puts the
// downloads button 6 px after the field.
static constexpr int TOOLBAR_LOCATION_FOCUS_RING_ROOM = 4;
static constexpr int TOOLBAR_UPDATE_BUTTON_MARGIN = TOOLBAR_HORIZONTAL_MARGIN - TOOLBAR_LOCATION_FOCUS_RING_ROOM;
static constexpr int UPDATE_POPOVER_WIDTH = 400;
// The logomark is shorter than its tile, which only shows under the pointer.
static constexpr int UPDATE_POPOVER_LADYBIRD_TILE_OVERLAP = 4;

// A private window shows its own icon. Other windows show the tile that suits the theme.
static QIcon update_popover_icon(WebView::IsPrivate is_private)
{
    if (is_private == WebView::IsPrivate::Yes)
        return QIcon(":/Icons/ladybird-private.png");
    return QIcon(Theme::is_dark() ? ":/Icons/ladybird-dark.png" : ":/Icons/ladybird.png");
}
// In the open sidebar, the navigation buttons have a row of their own, above the address field, and the toolbar's other
// buttons sit in a footer at its bottom.
static constexpr QSize SIDEBAR_NAVIGATION_BUTTON_SIZE { 26, 28 };
// Back, forward and reload, and the home button when it is shown.
static constexpr int NAVIGATION_BUTTON_COUNT = 3;
static constexpr int SIDEBAR_FIELD_BOTTOM_MARGIN = 8;
static constexpr int SIDEBAR_FOOTER_HEIGHT = 40;
// NB: The container draws the line under the toolbar along its bottom edge, below the toolbar's full height.
static constexpr int TOOLBAR_BOTTOM_LINE_HEIGHT = 1;
static constexpr int PERFORMANCE_MONITOR_ROW_MARGIN = 2;
// The address field and its suggestions are one surface. While it lists suggestions, the field grows downward into it,
// as wide as the field in a toolbar row, but no narrower than the minimum, and this wide over the page in the sidebar. It
// stays this far from the window's edge.
static constexpr int FIELD_PANEL_WIDTH = 600;
static constexpr int FIELD_PANEL_MINIMUM_WIDTH = 100;
static constexpr int FIELD_PANEL_WINDOW_MARGIN = 8;
// A line inset this far from the surface's sides sets the suggestions apart from the field, and the list has this much
// room around it.
static constexpr int FIELD_PANEL_DIVIDER_INSET = 8;
static constexpr int FIELD_PANEL_LIST_VERTICAL_PADDING = 6;
static constexpr int FIELD_PANEL_LIST_HORIZONTAL_PADDING = 3;

// The address field floats over its place in the toolbar, in a panel that stacks above the page and the sidebar, so that
// it can grow over the page while the field keeps the keyboard focus. On macOS, the panel is a native child of the
// window. On Windows, it is shown in a layer of the window's composition tree. Elsewhere, the page steps aside while the
// panel is grown, and Qt paints them both.
class FieldPanel final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit FieldPanel(QWidget& window)
        : QWidget(&window)
    {
        setObjectName("LadybirdFieldPanel");
#if defined(AK_OS_MACOS)
        setAttribute(Qt::WA_DontCreateNativeAncestors);
        setAttribute(Qt::WA_NativeWindow);
#elif defined(USE_DIRECTX)
        m_layer = new FloatingSurfaceLayer(*this, nullptr, 0);
#endif
    }

    bool is_expanded() const { return m_expanded; }
    void set_expanded(bool expanded)
    {
        if (m_expanded == expanded)
            return;
        m_expanded = expanded;
        // The surface casts the shadow of a popover, and the field's focus ring goes around all of it.
        if (expanded)
            m_shadow = &cast_floating_shadow(*this, ChromeStyle::LOCATION_EDIT_CORNER_RADIUS, FloatingShadowTone::FollowTheme, FloatingShadowKind::FocusedField);
        else
            delete m_shadow.data();
#if defined(USE_DIRECTX)
        m_layer->set_shadow(m_shadow);
#endif
        round_corners();
        update();
    }

    void set_suggestions_area(QWidget& suggestions_area) { m_suggestions_area = &suggestions_area; }

    void round_corners()
    {
#if defined(AK_OS_MACOS)
        // Asking for the native view would create the window's native window, even while the window is still being built.
        if (!internalWinId())
            return;
        if (m_expanded)
            round_appkit_view_corners(*this, ChromeStyle::LOCATION_EDIT_CORNER_RADIUS, Qt::transparent);
        else
            round_appkit_view_corners(*this, 0, Qt::transparent);
#elif defined(USE_DIRECTX)
        m_layer->set_corner_radius(m_expanded ? ChromeStyle::LOCATION_EDIT_CORNER_RADIUS : 0);
#endif
    }

private:
    virtual bool event(QEvent* event) override
    {
        if (event->type() == QEvent::WinIdChange)
            round_corners();
        return QWidget::event(event);
    }

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        auto const& chrome = Theme::chrome(*this);
        if (!m_expanded) {
            painter.fillRect(rect(), chrome.toolbar);
            return;
        }
#if defined(AK_OS_MACOS)
        // NB: The view rounds its corners itself (see round_corners()). Every pixel is painted, as one that isn't shows
        //     whatever was last drawn behind the native view.
        painter.fillRect(rect(), chrome.field_focused);
#else
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(Qt::NoPen);
        painter.setBrush(chrome.field_focused);
        auto radius = static_cast<qreal>(ChromeStyle::LOCATION_EDIT_CORNER_RADIUS);
        painter.drawRoundedRect(QRectF(rect()), radius, radius);
#endif
        if (m_suggestions_area)
            painter.fillRect(QRect(FIELD_PANEL_DIVIDER_INSET, m_suggestions_area->y(), width() - (2 * FIELD_PANEL_DIVIDER_INSET), 1), Theme::panel(*this).separator_soft);
    }

    bool m_expanded { false };
    QPointer<QWidget> m_shadow;
    QPointer<QWidget> m_suggestions_area;
#if defined(USE_DIRECTX)
    FloatingSurfaceLayer* m_layer { nullptr };
#endif
};

// Window controls run to the edge. Toolbar buttons have the same inset on either side.
static constexpr int toolbar_edge_margin(bool has_custom_window_controls)
{
    return has_custom_window_controls ? 0 : TOOLBAR_HORIZONTAL_MARGIN;
}

// Without window controls before it, the Ladybird button in the sidebar slot starts the toolbar. The button's room for
// its focus ring then takes part of the margin, as it does in the open sidebar, so that the button keeps its place.
static constexpr int toolbar_leading_margin(bool window_controls_lead, bool sidebar_slot_is_shown)
{
    if (window_controls_lead)
        return toolbar_edge_margin(!use_native_macos_window_controls());
    return sidebar_slot_is_shown ? TOOLBAR_HORIZONTAL_MARGIN - LADYBIRD_BUTTON_FOCUS_RING_ROOM : TOOLBAR_HORIZONTAL_MARGIN;
}

static constexpr int DOWNLOADS_POPOVER_WIDTH = 380;
static constexpr size_t DOWNLOADS_POPOVER_FULLY_VISIBLE_ROWS = 3;
static constexpr int DOWNLOAD_LINK_CLICK_GRACE_PERIOD_MS = 1000;

// A small page with the file's extension on it.
class DownloadFileIcon final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DownloadFileIcon(QWidget* parent)
        : QWidget(parent)
    {
        setFixedSize(28, 34);
    }

    void set_extension(QString extension)
    {
        m_extension = extension.toUpper().left(4);
        update();
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing, true);
        auto const& panel = Theme::panel();
        painter.setBrush(panel.page);
        painter.setPen(QPen(panel.separator, 1));
        painter.drawRoundedRect(QRectF(rect()).adjusted(0.5, 0.5, -0.5, -0.5), 4, 4);

        auto font = this->font();
        font.setPixelSize(8);
        font.setWeight(QFont::Bold);
        painter.setFont(font);
        painter.setPen(panel.muted);
        painter.drawText(rect().adjusted(0, 0, 0, -4), Qt::AlignHCenter | Qt::AlignBottom, m_extension);
    }

    QString m_extension;
};

class DownloadRow final : public QFrame {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DownloadRow(WebView::FileDownloader::Download const& download, QWidget* parent)
        : QFrame(parent)
        , m_download_id(download.id)
    {
        setObjectName("LadybirdDownloadRow");
        setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Fixed);

        auto* row_layout = new QHBoxLayout(this);
        row_layout->setContentsMargins(10, 8, 6, 8);
        row_layout->setSpacing(12);

        m_file_icon = new DownloadFileIcon(this);
        row_layout->addWidget(m_file_icon, 0, Qt::AlignVCenter);

        auto* details_layout = new QVBoxLayout;
        details_layout->setContentsMargins(0, 0, 0, 0);
        details_layout->setSpacing(5);

        m_file_name_label = new ElidedLabel({}, Qt::ElideMiddle, this);
        m_file_name_label->setObjectName("LadybirdDownloadFileName");
        details_layout->addWidget(m_file_name_label);

        m_progress_bar = new QProgressBar(this);
        m_progress_bar->setObjectName("LadybirdDownloadProgress");
        m_progress_bar->setRange(0, 1000);
        m_progress_bar->setTextVisible(false);
        details_layout->addWidget(m_progress_bar);

        m_status_label = new ElidedLabel({}, Qt::ElideRight, this);
        m_status_label->setObjectName("LadybirdDownloadStatus");
        details_layout->addWidget(m_status_label);

        row_layout->addLayout(details_layout, 1);

        auto make_action = [&](ChromeIcon icon, QString const& tooltip, auto callback) {
            auto* button = new ToolbarButton(this);
            button->setObjectName("LadybirdDownloadAction");
            button->setAutoRaise(true);
            button->setIcon(create_chrome_icon(icon, Theme::panel().body));
            button->setIconSize({ 16, 16 });
            button->setFixedSize(28, 28);
            button->setToolTip(tooltip);
            button->setAccessibleName(tooltip);
            button->setFocusPolicy(Qt::TabFocus);
            QObject::connect(button, &QToolButton::clicked, this, [this, callback] { callback(*this); });
            row_layout->addWidget(button, 0, Qt::AlignVCenter);
            return button;
        };

        m_pause_button = make_action(ChromeIcon::Pause, "Pause", [](DownloadRow& row) {
            if (row.m_is_paused)
                RemoteDownloads::the().resume_download(row.m_download_id);
            else
                RemoteDownloads::the().pause_download(row.m_download_id);
        });
        m_cancel_button = make_action(ChromeIcon::Close, "Cancel", [](DownloadRow& row) {
            RemoteDownloads::the().cancel_download(row.m_download_id);
        });
        m_retry_button = make_action(ChromeIcon::Reload, "Retry", [](DownloadRow& row) {
            RemoteDownloads::the().retry_download(row.m_download_id);
        });
#if defined(AK_OS_MACOS)
        auto show_in_folder_name = "Show in Finder";
#elif defined(AK_OS_WINDOWS)
        auto show_in_folder_name = "Show in Explorer";
#else
        auto show_in_folder_name = "Show in Files";
#endif
        m_show_in_folder_button = make_action(ChromeIcon::Folder, show_in_folder_name, [](DownloadRow& row) {
            RemoteDownloads::the().show_in_folder(row.m_download_id);
        });

        (void)update_download(download);
    }

    u64 id() const { return m_download_id; }

    bool update_download(WebView::FileDownloader::Download const& download)
    {
        VERIFY(download.id == m_download_id);

        auto basename = qstring_from_ak_string(download.destination.basename());
        m_file_name_label->setText(basename);
        m_file_name_label->setToolTip(qstring_from_ak_string(download.destination.string()));
        m_file_icon->set_extension(qstring_from_ak_string(download.destination.extension()));

        auto status_text = qstring_from_ak_string(download_status_text(download));
        m_status_label->setText(status_text);
        m_status_label->setToolTip(status_text);
        auto failed = download.status == WebView::FileDownloader::DownloadStatus::Failed;
        if (m_status_label->property("failed").toBool() != failed) {
            m_status_label->setProperty("failed", failed);
            m_status_label->style()->unpolish(m_status_label);
            m_status_label->style()->polish(m_status_label);
        }

        bool geometry_changed = false;
        auto set_visible = [&](QWidget& widget, bool visible) {
            if (widget.isHidden() == visible) {
                widget.setVisible(visible);
                geometry_changed = true;
            }
        };

        auto is_active = WebView::FileDownloader::status_is_active(download.status);
        auto progress = download.progress();
        set_visible(*m_progress_bar, is_active && progress.has_value());
        if (progress.has_value())
            m_progress_bar->setValue(static_cast<int>(*progress * 1000.0));

        m_is_paused = download.status == WebView::FileDownloader::DownloadStatus::Paused;
        m_pause_button->setIcon(create_chrome_icon(m_is_paused ? ChromeIcon::Download : ChromeIcon::Pause, Theme::chrome_palette(*this)));
        m_pause_button->setToolTip(m_is_paused ? "Resume" : "Pause");
        m_pause_button->setAccessibleName(m_pause_button->toolTip());

        set_visible(*m_pause_button, download.can_resume && is_active);
        set_visible(*m_cancel_button, is_active);
        set_visible(*m_retry_button, download.can_retry);
        set_visible(*m_show_in_folder_button, download.status == WebView::FileDownloader::DownloadStatus::Completed);

        return geometry_changed;
    }

private:
    u64 m_download_id { 0 };
    bool m_is_paused { false };
    DownloadFileIcon* m_file_icon { nullptr };
    ElidedLabel* m_file_name_label { nullptr };
    ElidedLabel* m_status_label { nullptr };
    QProgressBar* m_progress_bar { nullptr };
    QToolButton* m_pause_button { nullptr };
    QToolButton* m_cancel_button { nullptr };
    QToolButton* m_retry_button { nullptr };
    QToolButton* m_show_in_folder_button { nullptr };
};

class DownloadsPopover final : public Popover {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DownloadsPopover(QWidget* parent)
        : Popover(parent)
    {
        m_close_timer.setSingleShot(true);
        m_close_timer.setInterval(DOWNLOAD_LINK_CLICK_GRACE_PERIOD_MS);
        QObject::connect(&m_close_timer, &QTimer::timeout, this, &QWidget::close);

        card().setObjectName("LadybirdDownloadsPopover");
        card().setFixedWidth(DOWNLOADS_POPOVER_WIDTH);
        layout()->setContentsMargins(16, 10, 16, 20);
        cast_popover_shadow(card(), 10, 4);

        auto* layout = new QVBoxLayout(&card());
        layout->setContentsMargins(6, 12, 6, 6);
        layout->setSpacing(0);

        auto* header = new QHBoxLayout;
        header->setContentsMargins(10, 0, 6, 6);
        auto* title = new QLabel("Downloads", this);
        title->setObjectName("LadybirdDownloadsPopoverTitle");
        header->addWidget(title, 1);
        m_clear_button = new QPushButton("Clear finished", this);
        m_clear_button->setObjectName("LadybirdPopoverHeaderButton");
        m_clear_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        m_clear_button->setEnabled(false);
        QObject::connect(m_clear_button, &QPushButton::clicked, this, [this] {
            if (on_clear_finished)
                on_clear_finished();
        });
        header->addWidget(m_clear_button);
        layout->addLayout(header);

        m_empty_label = new QLabel("No downloads", this);
        m_empty_label->setObjectName("LadybirdDownloadsEmpty");
        m_empty_label->setAlignment(Qt::AlignCenter);
        m_empty_label->setMinimumHeight(80);
        layout->addWidget(m_empty_label);

        m_scroll_area = new QScrollArea(this);
        m_scroll_area->setObjectName("LadybirdDownloadsPopoverScroll");
        m_scroll_area->setFrameShape(QFrame::NoFrame);
        m_scroll_area->setWidgetResizable(true);
        m_scroll_area->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        m_scroll_area->setVerticalScrollBarPolicy(Qt::ScrollBarAsNeeded);

        m_rows_widget = new QWidget(m_scroll_area);
        m_rows_widget->setObjectName("LadybirdDownloadsPopoverRows");
        m_rows_widget->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
        m_rows_layout = new QVBoxLayout(m_rows_widget);
        m_rows_layout->setContentsMargins(0, 0, 0, 0);
        m_rows_layout->setSpacing(0);
        m_scroll_area->setWidget(m_rows_widget);
        layout->addWidget(m_scroll_area);

        auto* separator = new QFrame(this);
        separator->setObjectName("LadybirdPopoverSeparator");
        separator->setFixedHeight(1);
        auto* separator_row = new QHBoxLayout;
        separator_row->setContentsMargins(10, 4, 10, 4);
        separator_row->addWidget(separator);
        layout->addLayout(separator_row);

        auto* show_all_button = new QPushButton("Show all downloads", this);
        show_all_button->setObjectName("LadybirdPopoverRow");
        QObject::connect(show_all_button, &QPushButton::clicked, this, [this] {
            if (on_open_all_downloads)
                on_open_all_downloads();
        });
        layout->addWidget(show_all_button);
    }

    void update_chrome_style(QPalette const& palette)
    {
        setPalette(palette);
        setStyleSheet(ChromeStyle::downloads_popover_style_sheet(palette));
    }

    void set_takes_keyboard(bool takes_keyboard) { set_leaves_input_to_window(!takes_keyboard); }
    void defer_close() { m_close_timer.start(); }
    void cancel_deferred_close() { m_close_timer.stop(); }

    bool set_downloads(ReadonlySpan<WebView::FileDownloader::Download> downloads)
    {
        bool geometry_changed = false;
        auto visible_downloads = recent_downloads_for_popover(downloads);
        m_clear_button->setEnabled(any_of(downloads, [](auto const& download) {
            return !WebView::FileDownloader::status_is_active(download.status);
        }));

        if (!rows_match(visible_downloads)) {
            rebuild_rows(visible_downloads);
            geometry_changed = true;
        } else {
            for (size_t i = 0; i < visible_downloads.size(); ++i) {
                if (m_download_rows[i]->update_download(*visible_downloads[i]))
                    geometry_changed = true;
            }
        }

        auto is_empty = visible_downloads.is_empty();
        auto empty_label_is_visible = !m_empty_label->isHidden();
        if (empty_label_is_visible != is_empty) {
            m_empty_label->setVisible(is_empty);
            geometry_changed = true;
        }
        auto scroll_area_is_visible = !m_scroll_area->isHidden();
        if (scroll_area_is_visible == is_empty) {
            m_scroll_area->setVisible(!is_empty);
            geometry_changed = true;
        }

        return geometry_changed;
    }

    void scroll_to_top()
    {
        m_scroll_area->verticalScrollBar()->setValue(0);
    }

    // The list grows with its downloads up to three of them. Past that, it scrolls with half of the next one in view.
    void fit_rows_in_view(int max_card_height)
    {
        m_rows_widget->ensurePolished();
        auto height = 0;
        for (size_t i = 0; i < min(m_download_rows.size(), DOWNLOADS_POPOVER_FULLY_VISIBLE_ROWS); ++i)
            height += m_download_rows[i]->sizeHint().height();
        if (m_download_rows.size() > DOWNLOADS_POPOVER_FULLY_VISIBLE_ROWS)
            height += m_download_rows[DOWNLOADS_POPOVER_FULLY_VISIBLE_ROWS]->sizeHint().height() / 2;
        m_scroll_area->setFixedHeight(height);

        // On a short screen, the rows give way so that the whole card stays on it.
        auto overflow = card().sizeHint().height() - max_card_height;
        if (overflow > 0)
            m_scroll_area->setFixedHeight(max(height - overflow, 0));
    }

    Function<void()> on_clear_finished;
    Function<void()> on_open_all_downloads;
    Function<void()> on_window_geometry_change;
    Function<void(QPoint global_position)> on_press_outside;

private:
    virtual void showEvent(QShowEvent* event) override
    {
        Popover::showEvent(event);
        if (windowType() == Qt::ToolTip)
            qApp->installEventFilter(this);
    }

    virtual void hideEvent(QHideEvent* event) override
    {
        qApp->removeEventFilter(this);
        cancel_deferred_close();
        Popover::hideEvent(event);
    }

    virtual bool eventFilter(QObject* watched, QEvent* event) override
    {
        switch (event->type()) {
        case QEvent::MouseButtonPress:
            if (auto* widget = qobject_cast<QWidget*>(watched); widget && widget->window() != this && on_press_outside)
                on_press_outside(static_cast<QMouseEvent*>(event)->globalPosition().toPoint());
            break;
        case QEvent::KeyPress:
            if (static_cast<QKeyEvent*>(event)->key() == Qt::Key_Escape) {
                close();
                return true;
            }
            break;
        case QEvent::Move:
        case QEvent::Resize:
            if (watched == parentWidget()->window() && on_window_geometry_change)
                on_window_geometry_change();
            break;
        case QEvent::WindowDeactivate:
        case QEvent::Hide:
            if (watched == parentWidget()->window())
                close_immediately();
            break;
        default:
            break;
        }
        return Popover::eventFilter(watched, event);
    }

    bool rows_match(Vector<WebView::FileDownloader::Download const*> const& downloads) const
    {
        if (m_download_rows.size() != downloads.size())
            return false;

        for (size_t i = 0; i < downloads.size(); ++i) {
            if (m_download_rows[i]->id() != downloads[i]->id)
                return false;
        }

        return true;
    }

    void rebuild_rows(Vector<WebView::FileDownloader::Download const*> const& downloads)
    {
        clear_rows();
        m_download_rows.ensure_capacity(downloads.size());

        for (auto* download : downloads) {
            auto* row = new DownloadRow(*download, m_rows_widget);
            m_rows_layout->addWidget(row);
            m_download_rows.append(row);
        }
    }

    void clear_rows()
    {
        while (auto* item = m_rows_layout->takeAt(0)) {
            if (auto* widget = item->widget())
                delete widget;
            delete item;
        }
        m_download_rows.clear();
    }

    QTimer m_close_timer;
    QPushButton* m_clear_button { nullptr };
    QLabel* m_empty_label { nullptr };
    QScrollArea* m_scroll_area { nullptr };
    QWidget* m_rows_widget { nullptr };
    QVBoxLayout* m_rows_layout { nullptr };
    Vector<DownloadRow*> m_download_rows;
};

WindowToolbar::WindowToolbar(WebView::IsPrivate is_private, QWidget* parent)
    : QWidget(parent)
    , WebView::SettingsObserver(Application::settings())
    , m_is_private(is_private)
    , m_window_controls_on_left(window_controls_on_left())
{
    auto& application = Application::the();

    setObjectName("LadybirdToolbarContainer");
    // NB: The style sheet paints the toolbar's background, which a QWidget subclass only draws when asked to.
    setAttribute(Qt::WA_StyledBackground);
    setSizePolicy(QSizePolicy::Preferred, QSizePolicy::Fixed);

    m_toolbar = new QWidget(this);
    m_toolbar->setObjectName("LadybirdNavigationToolbar");
    m_toolbar->setFixedHeight(browser_chrome_layout_policy().toolbar_height);
    m_toolbar->setSizePolicy(QSizePolicy::MinimumExpanding, QSizePolicy::Fixed);

    auto* toolbar_container_layout = new QVBoxLayout(this);
    toolbar_container_layout->setSpacing(0);
    toolbar_container_layout->setContentsMargins(0, 0, 0, TOOLBAR_BOTTOM_LINE_HEIGHT);

    m_downloads_button = new DownloadsButton(m_toolbar);
    QObject::connect(m_downloads_button, &QToolButton::clicked, this, [this] {
        if (m_downloads_popover && m_downloads_popover->isVisible()) {
            m_downloads_popover->close();
            return;
        }
        m_downloads_button->setChecked(false);
        // The button only has focus if the user reached it with the keyboard.
        show_downloads_popover(m_downloads_button->hasFocus() ? TakesKeyboard::Yes : TakesKeyboard::No);
    });

    if constexpr (has_feedback_button) {
        m_feedback_button = new FeedbackButton(m_toolbar);
        QObject::connect(m_feedback_button, &QToolButton::clicked, this, [this] {
            // NB: The button only stays checked while the popover is open, which showing it sees to.
            m_feedback_button->setChecked(m_feedback_popover && m_feedback_popover->isVisible());
            show_feedback_popover();
        });
    }

    m_extensions_button = new ToolbarButton(m_toolbar);
    m_extensions_button->setObjectName("LadybirdExtensionsButton");
    m_extensions_button->setToolTip("Extensions");
    m_extensions_button->setAccessibleName("Extensions");
    // NB: The button stays checked while the popup of an extension is open.
    m_extensions_button->setCheckable(true);
    m_extensions_button->setAutoRaise(true);
    m_extensions_button->setFocusPolicy(Qt::NoFocus);
    m_extensions_button->setIconSize({ TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE });
    m_extensions_button->setFixedSize(TOOLBAR_BUTTON_SIZE);
    m_extensions_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_extensions_button->hide();
    m_extensions_menu = new QMenu(m_extensions_button);
    QObject::connect(m_extensions_button, &QToolButton::clicked, this, [this] {
        // NB: The button is checked only while it is what the open popup hangs from, and a click then closes that.
        auto anchors_open_popup = m_extension_popover && m_extension_popover->is_open() && &extension_popup_anchor() == m_extensions_button;
        m_extensions_button->setChecked(anchors_open_popup);
        if (anchors_open_popup) {
            m_extension_popover->dismiss();
            return;
        }
        show_extensions_menu();
    });

    m_extension_buttons_bar = new QWidget(m_toolbar);
    auto* extension_buttons_layout = new QHBoxLayout(m_extension_buttons_bar);
    extension_buttons_layout->setContentsMargins(0, 0, 0, 0);
    extension_buttons_layout->setSpacing(TOOLBAR_SPACING);
    m_extension_buttons_bar->hide();

    m_update_button = new QPushButton(m_toolbar);
    m_update_button->setObjectName("LadybirdUpdateButton");
    m_update_button->setCheckable(true);
    m_update_button->setFocusPolicy(Qt::NoFocus);
    m_update_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_update_button->installEventFilter(this);
    QObject::connect(m_update_button, &QPushButton::clicked, this, [this] {
        // NB: The button only stays checked while the popover is open, which showing it sees to.
        m_update_button->setChecked(m_update_popover && m_update_popover->isVisible());
        Application::the().show_update_popover(browser_window());
    });
    set_update_button(Application::the().update_button_label(), Application::the().is_update_button_enabled());

    // NB: The application's home and reload actions own the shortcuts, so the window and its View menu share one action for each.
    //     The window also stays shown while a page is full screen, which the toolbar doesn't.
    m_reload_action = new QAction(application.reload_action()->text(), this);
    QObject::connect(m_reload_action, &QAction::triggered, application.reload_action(), &QAction::trigger);
    m_reload_bypassing_cache_action = new QAction(application.reload_bypassing_cache_action()->text(), this);
    QObject::connect(m_reload_bypassing_cache_action, &QAction::triggered, application.reload_bypassing_cache_action(), &QAction::trigger);
    m_stop_action = new QAction("Stop", this);
    m_stop_action->setToolTip("Stop loading this page");
    QObject::connect(m_stop_action, &QAction::triggered, this, [this] {
        if (m_tab && m_tab->is_loaded())
            m_tab->view().stop_loading();
    });

    m_window_controls_separator = new QWidget(m_toolbar);
    m_window_controls_separator->setObjectName("LadybirdToolbarWindowControlsSeparator");
    m_window_controls_separator->setFixedSize(1, 22);
    m_window_controls_separator->setAttribute(Qt::WA_TransparentForMouseEvents);

    if constexpr (use_native_macos_window_controls()) {
        auto const native_controls_width = NATIVE_MACOS_WINDOW_CONTROLS_WIDTH + NATIVE_MACOS_WINDOW_CONTROLS_GAP;
        m_window_controls = create_window_controls_spacer(*m_toolbar, "LadybirdToolbarWindowControls", { native_controls_width, 38 });
    } else {
        auto window_control_buttons = create_window_control_buttons(*m_toolbar, "LadybirdToolbarWindowControls", { 16, 16 }, window_control_button_size());
        m_window_controls = window_control_buttons.container;
        m_minimize_window_button = window_control_buttons.minimize;
        m_maximize_window_button = window_control_buttons.maximize;
        m_close_window_button = window_control_buttons.close;

        QObject::connect(m_minimize_window_button, &QToolButton::clicked, this, [this] {
            window()->showMinimized();
        });
        QObject::connect(m_maximize_window_button, &QToolButton::clicked, this, [this] {
            if (window()->isMaximized())
                window()->showNormal();
            else
                window()->showMaximized();
        });
        QObject::connect(m_close_window_button, &QToolButton::clicked, this, [this] {
            window()->close();
        });
    }

    auto* navigation_button_cluster = new QWidget(m_toolbar);
    navigation_button_cluster->setObjectName("LadybirdNavigationButtons");
    m_navigation_buttons = navigation_button_cluster;
    navigation_button_cluster->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    auto* navigation_button_layout = new QHBoxLayout(navigation_button_cluster);
    navigation_button_layout->setSpacing(TOOLBAR_SPACING);
    navigation_button_layout->setContentsMargins(0, 0, 0, 0);

    navigation_button_layout->addWidget(create_navigation_history_toolbar_button(*navigation_button_cluster, m_navigate_back_action.action(), -1));
    navigation_button_layout->addWidget(create_navigation_history_toolbar_button(*navigation_button_cluster, m_navigate_forward_action.action(), 1));
    m_reload_button = create_toolbar_button<ReloadButton>(*navigation_button_cluster, *m_reload_action);
    m_reload_button->set_actions(*m_reload_action, *m_reload_bypassing_cache_action, *m_stop_action);
    m_reload_button->on_open_in_new_tab = [this](auto activate_tab) {
        if (m_tab)
            browser_window().duplicate_tab(*m_tab, activate_tab);
    };
    navigation_button_layout->addWidget(m_reload_button);

    m_home_action = new QAction(application.navigate_home_action()->text(), this);
    m_home_action->setToolTip("Go to the new tab page");
    QObject::connect(m_home_action, &QAction::triggered, application.navigate_home_action(), &QAction::trigger);
    m_home_button = create_toolbar_button(*navigation_button_cluster, *m_home_action);
    navigation_button_layout->addWidget(m_home_button);
    update_home_button();

    m_location_edit_container = new QWidget(m_toolbar);
    m_location_edit_container->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    m_location_edit_layout = new QHBoxLayout(m_location_edit_container);
    m_location_edit_layout->setSpacing(0);

    m_performance_monitor_row = new QWidget(this);
    m_performance_monitor_row->setAutoFillBackground(true);
    // NB: The monitor is wider than a narrow window, which it shouldn't hold open.
    m_performance_monitor_row->setMinimumWidth(1);
    auto* performance_monitor_row_layout = new QHBoxLayout(m_performance_monitor_row);
    performance_monitor_row_layout->setContentsMargins(TOOLBAR_HORIZONTAL_MARGIN, PERFORMANCE_MONITOR_ROW_MARGIN, TOOLBAR_HORIZONTAL_MARGIN, PERFORMANCE_MONITOR_ROW_MARGIN);
    m_performance_monitor = new PerformanceMonitorWidget(m_performance_monitor_row);
    performance_monitor_row_layout->addWidget(m_performance_monitor);
    performance_monitor_row_layout->addStretch(1);
    update_performance_monitor_row();

    m_sidebar_slot = new QWidget(m_toolbar);
    m_sidebar_slot->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    auto* sidebar_slot_layout = new QHBoxLayout(m_sidebar_slot);
    sidebar_slot_layout->setAlignment(Qt::AlignLeft);
    // The Ladybird button keeps as clear of the traffic lights as on the tab strip.
    auto sidebar_slot_leading_margin = 0;
    if constexpr (use_native_macos_window_controls())
        sidebar_slot_leading_margin = NATIVE_MACOS_WINDOW_CONTROLS_INSET + NATIVE_MACOS_WINDOW_CONTROLS_WIDTH + LADYBIRD_BUTTON_TRAFFIC_LIGHTS_GAP - LADYBIRD_BUTTON_FOCUS_RING_ROOM - (TOOLBAR_HORIZONTAL_MARGIN + NATIVE_MACOS_WINDOW_CONTROLS_WIDTH + NATIVE_MACOS_WINDOW_CONTROLS_GAP + TOOLBAR_SPACING);
    sidebar_slot_layout->setContentsMargins(sidebar_slot_leading_margin, 0, 0, 0);
    sidebar_slot_layout->setSpacing(TOOLBAR_SPACING);
    // NB: The separator sits where the open sidebar's edge does, so the toolbar's contents keep their place as it toggles.
    sidebar_slot_layout->addSpacing(SIDEBAR_SLOT_SEPARATOR_MARGIN - 1);
    auto* sidebar_slot_separator = new QWidget(m_sidebar_slot);
    sidebar_slot_separator->setObjectName("LadybirdToolbarWindowControlsSeparator");
    sidebar_slot_separator->setFixedSize(1, ChromeStyle::SEPARATOR_LENGTH);
    sidebar_slot_separator->setAttribute(Qt::WA_TransparentForMouseEvents);
    sidebar_slot_layout->addWidget(sidebar_slot_separator, 0, Qt::AlignVCenter);
    sidebar_slot_layout->addSpacing(SIDEBAR_SLOT_SEPARATOR_MARGIN);
    m_sidebar_slot->hide();

    m_trailing_sidebar_slot = new QWidget(m_toolbar);
    m_trailing_sidebar_slot->setObjectName("LadybirdTrailingSidebarSlot");
    m_trailing_sidebar_slot->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    auto* trailing_sidebar_slot_layout = new QHBoxLayout(m_trailing_sidebar_slot);
    trailing_sidebar_slot_layout->setContentsMargins(0, 0, 0, 0);
    trailing_sidebar_slot_layout->setSpacing(TOOLBAR_SPACING);
    m_trailing_sidebar_slot->hide();

    m_sidebar_footer = new QWidget(this);
    m_sidebar_footer->setObjectName("LadybirdSidebarFooter");
    m_sidebar_footer->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    auto* sidebar_footer_layout = new QHBoxLayout(m_sidebar_footer);
    sidebar_footer_layout->setContentsMargins(0, 0, 0, 0);
    sidebar_footer_layout->setSpacing(TOOLBAR_SPACING);
    sidebar_footer_layout->addStrut(SIDEBAR_FOOTER_HEIGHT);
    sidebar_footer_layout->addStretch(1);
    m_sidebar_footer->hide();

    lay_out_as_row();
    toolbar_container_layout->addWidget(m_toolbar);

    recreate_icons();
    update_chrome_style();
    set_window_controls_visible(false);
    update_feedback_button();
    update_extensions_button();
    config_variable_changed(WebView::ConfigVariableID::ShowFeedbackButton);
}

// NB: The tabs' address fields are in the field's container, which goes back to the toolbar, so it is torn down with it
//     as it is in a row. A window that was never shown deletes the panel first, and the container with it.
WindowToolbar::~WindowToolbar()
{
    qApp->removeEventFilter(this);
    if (!m_field_panel)
        return;
    m_location_edit_container->setParent(m_toolbar);
    delete m_field_panel.data();
}

int WindowToolbar::navigation_buttons_width_in_sidebar()
{
    auto button_count = NAVIGATION_BUTTON_COUNT + (Application::settings().appearance().show_home_button ? 1 : 0);
    return button_count * SIDEBAR_NAVIGATION_BUTTON_SIZE.width();
}

int WindowToolbar::sidebar_footer_height()
{
    return SIDEBAR_FOOTER_HEIGHT;
}

void WindowToolbar::set_sidebar_footer_leading_room(int room)
{
    m_sidebar_footer_leading_room = room;
    auto margins = m_sidebar_footer->layout()->contentsMargins();
    margins.setLeft(room);
    m_sidebar_footer->layout()->setContentsMargins(margins);
}

void WindowToolbar::size_navigation_buttons(QSize size, int spacing)
{
    for (auto* button : m_navigation_buttons->findChildren<QToolButton*>(Qt::FindDirectChildrenOnly))
        static_cast<ToolbarButton*>(button)->set_size(size);
    m_navigation_buttons->layout()->setSpacing(spacing);
}

void WindowToolbar::restore_trailing_sidebar_slot()
{
    if (m_arrangement != ToolbarArrangement::Row || m_trailing_sidebar_slot->parentWidget() == m_toolbar)
        return;
    auto* row_layout = static_cast<QBoxLayout*>(m_toolbar->layout());
    auto index = m_window_controls_on_left ? row_layout->count() : row_layout->indexOf(m_window_controls_separator);
    row_layout->insertWidget(index, m_trailing_sidebar_slot, 0, Qt::AlignVCenter);
}

int WindowToolbar::trailing_sidebar_slot_right_inset(bool window_controls_visible) const
{
    auto has_trailing_controls = !use_native_macos_window_controls() && !m_window_controls_on_left && window_controls_visible;
    auto inset = toolbar_edge_margin(has_trailing_controls);
    if (has_trailing_controls)
        inset += m_window_controls->sizeHint().width() + m_window_controls_separator->width() + (2 * TOOLBAR_SPACING);
    return inset;
}

void WindowToolbar::lay_out_as_row()
{
    size_navigation_buttons(TOOLBAR_BUTTON_SIZE, TOOLBAR_SPACING);

    auto* toolbar_layout = new QHBoxLayout(m_toolbar);
    toolbar_layout->setSpacing(TOOLBAR_SPACING);
    toolbar_layout->setContentsMargins(TOOLBAR_HORIZONTAL_MARGIN, 0, TOOLBAR_HORIZONTAL_MARGIN, 0);

    if (m_window_controls_on_left) {
        toolbar_layout->addWidget(m_window_controls, 0, Qt::AlignVCenter);
        if constexpr (!use_native_macos_window_controls())
            toolbar_layout->addWidget(m_window_controls_separator, 0, Qt::AlignVCenter);
    }
    toolbar_layout->addWidget(m_sidebar_slot, 0, Qt::AlignVCenter);
    toolbar_layout->addWidget(m_navigation_buttons, 0, Qt::AlignVCenter);
    m_navigation_buttons->show();
    toolbar_layout->addWidget(&field_slot(), 1);
    toolbar_layout->addWidget(m_extension_buttons_bar, 0, Qt::AlignVCenter);
    toolbar_layout->addWidget(m_extensions_button, 0, Qt::AlignVCenter);
    toolbar_layout->addWidget(m_downloads_button, 0, Qt::AlignVCenter);
    if (m_feedback_button)
        toolbar_layout->addWidget(m_feedback_button, 0, Qt::AlignVCenter);
    toolbar_layout->addWidget(m_update_button, 0, Qt::AlignVCenter);
    toolbar_layout->addWidget(m_trailing_sidebar_slot, 0, Qt::AlignVCenter);
    if (!m_window_controls_on_left) {
        toolbar_layout->addWidget(m_window_controls_separator, 0, Qt::AlignVCenter);
        toolbar_layout->addWidget(m_window_controls, 0, Qt::AlignVCenter);
    }

    host_field_in_panel();
    layout()->setContentsMargins(0, 0, 0, TOOLBAR_BOTTOM_LINE_HEIGHT);
}

// In the open sidebar, the address field takes the sidebar's width below its top row, which holds the navigation buttons.
// The other buttons move to the footer at the sidebar's bottom.
void WindowToolbar::lay_out_in_sidebar()
{
    size_navigation_buttons(SIDEBAR_NAVIGATION_BUTTON_SIZE, 0);

    auto* toolbar_layout = new QVBoxLayout(m_toolbar);
    toolbar_layout->setSpacing(0);
    toolbar_layout->setContentsMargins(0, 0, 0, 0);

    auto* field_row = new QHBoxLayout;
    // NB: The field's container leaves room for its focus ring all around, which the row's margins make up for.
    auto ring_room = TOOLBAR_LOCATION_FOCUS_RING_ROOM;
    field_row->setContentsMargins(m_sidebar_inset - ring_room, 0, m_sidebar_inset - ring_room, SIDEBAR_FIELD_BOTTOM_MARGIN - ring_room);
    field_row->addWidget(&field_slot(), 1);
    toolbar_layout->addLayout(field_row);
    host_field_in_panel();

    // NB: What the sidebar has no room for stays hidden, as widgets left out of a layout would show where they last were.
    m_sidebar_slot->hide();
    m_trailing_sidebar_slot->hide();
    m_window_controls->hide();
    m_window_controls_separator->hide();

    auto* footer_layout = static_cast<QBoxLayout*>(m_sidebar_footer->layout());
    footer_layout->addWidget(m_extension_buttons_bar, 0, Qt::AlignVCenter);
    footer_layout->addWidget(m_extensions_button, 0, Qt::AlignVCenter);
    footer_layout->addWidget(m_downloads_button, 0, Qt::AlignVCenter);
    if (m_feedback_button)
        footer_layout->addWidget(m_feedback_button, 0, Qt::AlignVCenter);
    footer_layout->addWidget(m_update_button, 0, Qt::AlignVCenter);
    footer_layout->setContentsMargins(m_sidebar_footer_leading_room, 0, m_sidebar_inset, 0);

    layout()->setContentsMargins(0, 0, 0, 0);
}

QWidget& WindowToolbar::field_slot()
{
    if (!m_field_panel)
        create_field_panel();
    return *m_field_slot;
}

// The field leaves room for its focus ring around it in its panel, except where the toolbar's margin already does.
QMargins WindowToolbar::field_margins_at_rest() const
{
    auto ring_room = TOOLBAR_LOCATION_FOCUS_RING_ROOM;
    if (m_arrangement == ToolbarArrangement::Sidebar)
        return { ring_room, ring_room, ring_room, ring_room };
    return { TOOLBAR_LOCATION_EDIT_MARGIN, ring_room, ring_room, ring_room };
}

void WindowToolbar::host_field_in_panel()
{
    m_location_edit_layout->setContentsMargins(field_margins_at_rest());
    static_cast<QBoxLayout*>(m_field_panel->layout())->insertWidget(0, m_location_edit_container);
    m_location_edit_container->show();
    m_field_slot->show();

    // NB: The panel follows the slot as the slot or any of its ancestors moves.
    for (QWidget* widget = m_field_slot; widget; widget = widget->parentWidget())
        widget->installEventFilter(this);
}

void WindowToolbar::create_field_panel()
{
    m_field_panel = new FieldPanel(*window());
    m_field_panel->setStyleSheet(styleSheet());
    m_field_panel->installEventFilter(this);
    auto* panel_layout = new QVBoxLayout(m_field_panel);
    panel_layout->setContentsMargins(0, 0, 0, 0);
    panel_layout->setSpacing(0);

    // The suggestions are below the line under the field.
    m_suggestions_area = new QWidget(m_field_panel);
    auto* suggestions_layout = new QVBoxLayout(m_suggestions_area);
    auto vertical_padding = FIELD_PANEL_LIST_VERTICAL_PADDING;
    auto horizontal_padding = FIELD_PANEL_LIST_HORIZONTAL_PADDING;
    suggestions_layout->setContentsMargins(horizontal_padding, 1 + vertical_padding, horizontal_padding, vertical_padding);
    suggestions_layout->setSpacing(0);
    panel_layout->addWidget(m_suggestions_area);
    m_suggestions_area->hide();
    m_field_panel->set_suggestions_area(*m_suggestions_area);

    m_field_slot = new QWidget(m_toolbar);
    m_field_slot->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    m_field_slot->hide();
}

// The field grows into the panel while it lists suggestions. Without any, it stays where it is.
bool WindowToolbar::field_panel_should_expand() const
{
    return m_location_edit && m_location_edit->is_editing_location() && m_location_edit->isVisible()
        && m_location_edit->property("autocompleteOpen").toBool();
}

// NB: The sidebar's native view is raised as the sidebar is laid out. Raising the panel as a widget does nothing while it
//     is already the window's topmost child, so its native view is raised too.
void WindowToolbar::raise_field_panel()
{
    m_field_panel->raise();
    if (auto* handle = m_field_panel->windowHandle()) {
        handle->raise();
        // NB: This lets the panel's shadow follow it.
        QEvent z_order_change(QEvent::ZOrderChange);
        QCoreApplication::sendEvent(m_field_panel, &z_order_change);
    }

#if defined(AK_OS_MACOS)
    ensure_appkit_window_is_exposed(*m_field_panel);
#endif
}

void WindowToolbar::update_field_panel()
{
    if (!m_field_panel)
        return;

    auto expanded = field_panel_should_expand();
    if (expanded != m_field_panel->is_expanded()) {
        m_field_panel->set_expanded(expanded);
        m_suggestions_area->setVisible(expanded);
        // NB: The grown panel is the field's surface, so the field fills its top row, where it was.
        m_location_edit_layout->setContentsMargins(expanded ? QMargins() : field_margins_at_rest());
        // A click outside the grown panel shrinks it back.
        if (expanded)
            qApp->installEventFilter(this);
        else
            qApp->removeEventFilter(this);
    }

    // NB: The slot keeps the field's place in the toolbar.
    auto margins_at_rest = field_margins_at_rest();
    auto field_height = m_location_edit_container->sizeHint().height() - m_location_edit_layout->contentsMargins().top() - m_location_edit_layout->contentsMargins().bottom();
    // In the sidebar the focus ring extends into the space below the navigation buttons.
    auto overlap = m_arrangement == ToolbarArrangement::Sidebar ? field_overlap_in_sidebar() : 0;
    m_field_slot->setFixedHeight(field_height + margins_at_rest.top() + margins_at_rest.bottom() - overlap);
    if (!m_field_slot->isVisible()) {
        m_field_panel->hide();
        return;
    }

    auto& window = *m_field_panel->parentWidget();
    auto position = m_field_slot->mapTo(&window, QPoint());
    position.ry() -= overlap;
    QSize size = m_field_slot->size();
    size.rheight() += overlap;
    // NB: While the sidebar opens or closes, the slot reaches past its edge. The panel ends there, as the sidebar does
    //     not clip a native view that lies over it.
    QRect visible_rect(QPoint(), size);
    for (QWidget* widget = m_field_slot; widget->parentWidget() && widget->parentWidget() != &window; widget = widget->parentWidget())
        visible_rect = visible_rect.translated(widget->pos()) & QRect(QPoint(), widget->parentWidget()->size());
    size.setWidth(max(0, min(size.width(), visible_rect.width())));
    if (m_field_clip.has_value() && !expanded) {
        auto clipped = QRect(position, size) & *m_field_clip;
        size.setHeight(max(0, clipped.bottom() + 1 - position.y()));
    }
    if (expanded) {
        auto field_rect = QRect(position, m_field_slot->size() + QSize(0, overlap)).marginsRemoved(margins_at_rest);
        position = field_rect.topLeft();
        auto wanted_width = m_arrangement == ToolbarArrangement::Sidebar ? FIELD_PANEL_WIDTH : FIELD_PANEL_MINIMUM_WIDTH;
        auto width = max(field_rect.width(), min(wanted_width, window.width() - position.x() - FIELD_PANEL_WINDOW_MARGIN));
        size = QSize(width, min(m_field_panel->sizeHint().height(), window.height() - position.y()));
    }
    m_field_panel->setGeometry(QRect(position, size));
    m_field_panel->show();
    raise_field_panel();
}

bool WindowToolbar::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_toolbar && event->type() == QEvent::LayoutRequest && m_arrangement == ToolbarArrangement::Row) {
        auto margins = m_toolbar->layout()->contentsMargins();
        auto right = toolbar_right_margin();
        if (margins.right() != right) {
            margins.setRight(right);
            m_toolbar->layout()->setContentsMargins(margins);
        }
    }

    if (watched == m_update_button) {
        if (first_is_one_of(event->type(), QEvent::Move, QEvent::Resize, QEvent::Show))
            update_update_button_corner();
        return false;
    }

    if (!m_field_panel)
        return false;

    // NB: While the panel is grown, this filters the application's events, to see clicks outside of it.
    auto type = event->type();
    if (type == QEvent::MouseButtonPress && m_field_panel->is_expanded() && !QApplication::activePopupWidget()) {
        auto global_position = static_cast<QMouseEvent*>(event)->globalPosition().toPoint();
        auto panel_rect = QRect(m_field_panel->mapToGlobal(QPoint()), m_field_panel->size());
        if (!panel_rect.contains(global_position) && m_location_edit && m_location_edit->hasFocus())
            m_location_edit->clearFocus();
        return false;
    }

    if (watched == m_location_edit && type == QEvent::DynamicPropertyChange) {
        if (static_cast<QDynamicPropertyChangeEvent*>(event)->propertyName() == "autocompleteOpen")
            update_field_panel();
        return false;
    }

    auto* widget = qobject_cast<QWidget*>(watched);
    if (!widget || !(widget == m_field_panel || widget == m_field_slot || widget->isAncestorOf(m_field_slot)))
        return false;
    // NB: The slot's new ancestors are followed too, as the sidebar takes the toolbar in.
    if (type == QEvent::ParentChange && widget != m_field_panel) {
        for (QWidget* ancestor = m_field_slot; ancestor; ancestor = ancestor->parentWidget())
            ancestor->installEventFilter(this);
    }
    if (first_is_one_of(type, QEvent::Move, QEvent::Resize, QEvent::Show, QEvent::Hide, QEvent::LayoutRequest, QEvent::ParentChange))
        update_field_panel();
    // NB: The panel stays above the sidebar as the sidebar is raised. Its own change of order comes from raising it.
    else if (type == QEvent::ZOrderChange && widget != m_field_panel && m_field_panel->isVisible())
        raise_field_panel();
    return false;
}

void WindowToolbar::set_arrangement(ToolbarArrangement arrangement, bool window_controls_on_left, int sidebar_inset)
{
    if (m_arrangement == arrangement && m_sidebar_inset == sidebar_inset && m_window_controls_on_left == window_controls_on_left)
        return;
    m_arrangement = arrangement;
    m_sidebar_inset = sidebar_inset;
    m_window_controls_on_left = window_controls_on_left;
    if constexpr (!use_native_macos_window_controls())
        set_window_control_button_order(*m_window_controls, window_controls_on_left);

    // NB: Deleting the layout leaves the widgets it held in place, ready for the next one.
    delete m_toolbar->layout();
    if (arrangement == ToolbarArrangement::Row) {
        lay_out_as_row();
        m_sidebar_footer->hide();
        set_window_controls_visible(m_window_controls_visible);
    } else {
        lay_out_in_sidebar();
        m_toolbar->setMinimumHeight(0);
        m_toolbar->setMaximumHeight(QWIDGETSIZE_MAX);
        m_sidebar_footer->show();
    }

    if (m_location_edit) {
        m_location_edit->set_shows_host_only(arrangement == ToolbarArrangement::Sidebar);
        m_location_edit->set_suggestions_host(m_suggestions_area);
    }
    update_field_panel();
    apply_contents_opacity();

    setProperty("inSidebar", arrangement == ToolbarArrangement::Sidebar);
    style()->unpolish(this);
    style()->polish(this);
    updateGeometry();
    update();
}

int WindowToolbar::height_in_row() const
{
    return toolbar_height(m_window_controls_visible) + TOOLBAR_BOTTOM_LINE_HEIGHT;
}

// NB: This is known before the toolbar is laid out in the sidebar, so the sidebar can make room for it as it opens.
int WindowToolbar::height_in_sidebar() const
{
    auto field_margins = m_location_edit_layout->contentsMargins();
    auto field_height = m_location_edit_container->sizeHint().height() - field_margins.top() - field_margins.bottom();
    return field_height + SIDEBAR_FIELD_BOTTOM_MARGIN;
}

void WindowToolbar::set_contents_opacity(qreal opacity)
{
    if (m_contents_opacity == opacity)
        return;
    m_contents_opacity = opacity;
    apply_contents_opacity();
}

void WindowToolbar::apply_contents_opacity()
{
    // NB: The effect draws the widget off screen, so it is only there while the contents fade.
    auto fade = [](QWidget& widget, qreal opacity) {
        auto* effect = qobject_cast<QGraphicsOpacityEffect*>(widget.graphicsEffect());
        if (opacity >= 1) {
            if (effect)
                widget.setGraphicsEffect(nullptr);
            return;
        }
        if (!effect) {
            effect = new QGraphicsOpacityEffect(&widget);
            widget.setGraphicsEffect(effect);
        }
        effect->setOpacity(opacity);
    };
    fade(*m_toolbar, m_contents_opacity);
    fade(*m_sidebar_footer, m_contents_opacity);
    // NB: In the sidebar, the navigation buttons are in its top row rather than in the toolbar.
    fade(*m_navigation_buttons, m_arrangement == ToolbarArrangement::Sidebar ? m_contents_opacity : 1);
    // NB: The field is in its panel rather than in the toolbar. The panel at rest looks like the toolbar under it, so only
    //     the field fades.
    fade(*m_location_edit_container, m_contents_opacity);
}

void WindowToolbar::set_field_clip(Optional<QRect> clip)
{
    if (m_field_clip == clip)
        return;
    m_field_clip = clip;
    update_field_panel();
}

int WindowToolbar::toolbar_height(bool)
{
    return browser_chrome_layout_policy().toolbar_height;
}

// The window controls fill the toolbar's height, so that they reach the top of the window as well as its side.
QSize WindowToolbar::window_control_button_size()
{
    return { browser_chrome_layout_policy().toolbar_height, browser_chrome_layout_policy().toolbar_height };
}

// In the sidebar, the room for the address field's focus ring reaches this far into the row above the field.
int WindowToolbar::field_overlap_in_sidebar()
{
    return TOOLBAR_LOCATION_FOCUS_RING_ROOM;
}

BrowserWindow& WindowToolbar::browser_window() const
{
    return as<BrowserWindow>(*window());
}

void WindowToolbar::bind(Tab* tab)
{
    if (m_tab)
        QObject::disconnect(m_tab, nullptr, this, nullptr);
    // The popup of an extension is part of the tab that it opened for, so it closes as another tab is shown.
    if (m_extension_popover && m_tab != tab)
        m_extension_popover->dismiss();
    m_tab = tab;

    // A tab that hasn't loaded has no page yet, so it is shown once it has one.
    if (!tab || !tab->is_loaded()) {
        m_navigate_back_action.bind(nullptr);
        m_navigate_forward_action.bind(nullptr);
        m_zoom_level_action.bind(nullptr);
        show_location_edit(nullptr);
        m_reload_button->show_loading_at_once(false);
        if (tab)
            QObject::connect(tab, &Tab::loaded, this, [this, tab] { show_tab(*tab); }, Qt::SingleShotConnection);
        update_extensions_button();
        return;
    }
    show_tab(*tab);
    // NB: The toolbar buttons of extensions show what they show for the tab.
    update_extensions_button();
}

void WindowToolbar::show_tab(Tab& tab)
{
    auto& location_edit = tab.location_edit();
    if (m_location_edit_layout->indexOf(&location_edit) == -1)
        m_location_edit_layout->addWidget(&location_edit);
    show_location_edit(&location_edit);

    m_navigate_back_action.bind(&tab.view().navigate_back_action());
    m_navigate_forward_action.bind(&tab.view().navigate_forward_action());
    m_zoom_level_action.bind(&tab.view().reset_zoom_action());
    m_reload_button->show_loading_at_once(tab.is_loading());
    m_performance_monitor->set_stats(tab.performance_stats());

    QObject::connect(&tab, &Tab::loading_changed, this, [this] {
        m_reload_button->set_loading(m_tab->is_loading());
    });
    QObject::connect(&tab, &Tab::performance_stats_changed, this, [this] {
        m_performance_monitor->set_stats(m_tab->performance_stats());
    });
}

void WindowToolbar::show_location_edit(LocationEdit* location_edit)
{
    if (m_location_edit && m_location_edit != location_edit) {
        m_location_edit->hide();
        m_location_edit->set_suggestions_host(nullptr);
        m_location_edit->removeEventFilter(this);
        QObject::disconnect(m_location_edit, &LocationEdit::editing_location_changed, this, nullptr);
    }
    m_location_edit = location_edit;
    if (location_edit) {
        location_edit->set_shows_host_only(m_arrangement == ToolbarArrangement::Sidebar);
        location_edit->set_suggestions_host(m_suggestions_area);
        QObject::connect(location_edit, &LocationEdit::editing_location_changed, this, &WindowToolbar::update_field_panel, Qt::UniqueConnection);
        location_edit->installEventFilter(this);
        location_edit->show();
    }
    update_field_panel();
}

// A tab that leaves the window takes its address field along.
void WindowToolbar::release_location_edit(Tab& tab)
{
    if (!tab.is_loaded())
        return;

    auto& location_edit = tab.location_edit();
    if (m_location_edit_layout->indexOf(&location_edit) == -1)
        return;
    if (m_location_edit == &location_edit) {
        QObject::disconnect(m_location_edit, &LocationEdit::editing_location_changed, this, nullptr);
        m_location_edit->removeEventFilter(this);
        m_location_edit = nullptr;
    }
    location_edit.set_suggestions_host(nullptr);
    m_location_edit_layout->removeWidget(&location_edit);
    location_edit.hide();
    location_edit.setParent(&tab);
}

QToolButton* WindowToolbar::create_navigation_history_toolbar_button(QWidget& parent, QAction& action, int direction)
{
    auto* button = create_toolbar_button(parent, action);
    button->on_open_in_new_tab = [this, direction](auto activate_tab) {
        if (m_tab)
            browser_window().open_history_entry_in_new_tab(*m_tab, direction, activate_tab);
    };
    auto* menu = new QMenu(button);
    auto populate_menu = [this, menu, direction] {
        m_history_menu_tab = m_tab;
        if (m_tab && m_tab->is_loaded())
            populate_session_history_traversal_menu(*menu, m_tab->view(), direction);
        else
            menu->clear();
    };
    QObject::connect(menu, &QMenu::aboutToShow, button, populate_menu);
    QObject::connect(menu, &QMenu::triggered, button, [this](QAction* action) {
        auto tab = m_history_menu_tab;
        if (!tab || !tab->is_loaded())
            return;
        auto step = action->data().toInt();
        if (auto modifiers = QApplication::keyboardModifiers(); modifiers.testFlag(Qt::ControlModifier))
            browser_window().duplicate_tab(*tab, activate_tab_for_modifiers(modifiers), step);
        else
            tab->view().traverse_the_history_to_step(step);
    });
    button->setMenu(menu);
    button->setPopupMode(QToolButton::DelayedPopup);
    QObject::connect(button, &QToolButton::clicked, button, [button, direction] {
        if (!button->click_opens_in_new_tab())
            button->play_icon_motion(direction < 0 ? ToolbarButton::IconMotion::NudgeLeft : ToolbarButton::IconMotion::NudgeRight);
    });
    button->setContextMenuPolicy(Qt::CustomContextMenu);
    QObject::connect(button, &QToolButton::customContextMenuRequested, button, [button, menu, populate_menu](QPoint const&) {
        populate_menu();
        if (!menu->isEmpty())
            button->showMenu();
    });
    return button;
}

int WindowToolbar::toolbar_left_margin() const
{
    return toolbar_leading_margin(m_window_controls_visible && m_window_controls_on_left, !m_sidebar_slot->isHidden()) + m_leading_room;
}

int WindowToolbar::toolbar_right_margin() const
{
    if (!use_native_macos_window_controls() && m_window_controls_visible && !m_window_controls_on_left)
        return 0;

    // Only count the field's focus ring towards the outer margin when the field ends the row.
    auto* layout = m_toolbar->layout();
    for (int i = layout->count() - 1; i >= 0; --i) {
        auto* item = layout->itemAt(i);
        if (item->isEmpty())
            continue;
        if (item->widget() == m_update_button)
            return TOOLBAR_UPDATE_BUTTON_MARGIN;
        if (item->widget() == m_field_slot)
            return TOOLBAR_HORIZONTAL_MARGIN - TOOLBAR_LOCATION_FOCUS_RING_ROOM;
        break;
    }
    return TOOLBAR_HORIZONTAL_MARGIN;
}

void WindowToolbar::set_window_controls_visible(bool visible)
{
    m_window_controls_visible = visible;
    // NB: The sidebar has no room for the window controls, and its toolbar is as tall as its two rows.
    if (m_arrangement == ToolbarArrangement::Sidebar)
        return;

    auto const has_native_window_controls = use_native_macos_window_controls() && visible;
    auto const has_custom_window_controls = !use_native_macos_window_controls() && visible;

    m_window_controls_separator->setVisible(has_custom_window_controls);
    m_window_controls->setVisible(has_native_window_controls || has_custom_window_controls);
    m_toolbar->setFixedHeight(toolbar_height(visible));
    m_toolbar->layout()->setContentsMargins(toolbar_left_margin(), 0, toolbar_right_margin(), 0);
    m_toolbar->layout()->invalidate();
}

// How far the navigation buttons sit past the toolbar's leading margin beside the collapsed sidebar, where any window
// controls on the left, the Ladybird button and the sidebar's toggle come before them. The window controls count even
// while the open sidebar holds them, as they are back in the toolbar once the sidebar has collapsed.
int WindowToolbar::lead_beside_collapsed_sidebar(QWidget const& ladybird_buttons, QSize sidebar_toggle_size, bool window_controls_visible) const
{
    auto toolbar_spacing = m_toolbar->layout()->spacing();
    auto controls_lead = window_controls_visible && m_window_controls_on_left;
    auto lead = toolbar_leading_margin(controls_lead, true);
    if (controls_lead) {
        lead += m_window_controls->sizeHint().expandedTo(m_window_controls->minimumSize()).width() + toolbar_spacing;
        if constexpr (!use_native_macos_window_controls())
            lead += m_window_controls_separator->width() + toolbar_spacing;
    }
    // The leading margin depends on what starts the toolbar, so the lead counts from the margin the toolbar has now.
    lead -= toolbar_left_margin() - m_leading_room;

    auto slot_width = m_sidebar_slot->layout()->sizeHint().width();
    auto slot_spacing = m_sidebar_slot->layout()->spacing();
    if (ladybird_buttons.parentWidget() != m_sidebar_slot)
        slot_width += ladybird_buttons.sizeHint().width() + slot_spacing;
    if (!sidebar_toggle_size.isEmpty() && ladybird_buttons.parentWidget() != m_sidebar_slot)
        slot_width += sidebar_toggle_size.width() + slot_spacing;
    return lead + slot_width + toolbar_spacing;
}

// While the sidebar opens or closes, the toolbar's contents keep clear of where the collapsed sidebar's buttons sit.
void WindowToolbar::set_leading_room(int room)
{
    m_leading_room = room;
    update_left_margin();
}

void WindowToolbar::update_left_margin()
{
    if (m_arrangement == ToolbarArrangement::Sidebar)
        return;
    auto margins = m_toolbar->layout()->contentsMargins();
    if (margins.left() == toolbar_left_margin())
        return;
    margins.setLeft(toolbar_left_margin());
    m_toolbar->layout()->setContentsMargins(margins);
    // NB: The toolbar moves along with the sidebar's edge at once, so its contents must too, or they lag a frame behind.
    m_toolbar->layout()->activate();
}

void WindowToolbar::activate_layout()
{
    // The margin depends on whether the sidebar slot is shown.
    update_left_margin();
    m_toolbar->layout()->activate();
}

void WindowToolbar::update_window_control_icons()
{
    if (!m_minimize_window_button || !m_maximize_window_button || !m_close_window_button)
        return;

    auto is_maximized = window()->isMaximized();
    m_minimize_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowMinimize, Theme::chrome_palette(*this)));
    m_maximize_window_button->setIcon(create_chrome_icon(is_maximized ? ChromeIcon::WindowRestore : ChromeIcon::WindowMaximize, Theme::chrome_palette(*this)));
    m_maximize_window_button->setToolTip(is_maximized ? "Restore" : "Maximize");
    m_close_window_button->setIcon(create_chrome_icon(ChromeIcon::WindowClose, Theme::chrome_palette(*this)));
}

void WindowToolbar::set_vertical_tabs_enabled(bool enabled)
{
    // The page's separator supplies the bottom border, leaving the toolbar open above the sidebar.
    setProperty("verticalTabs", enabled);
    style()->unpolish(this);
    style()->polish(this);
    update();

    m_toolbar->setProperty(WINDOW_DRAG_REGION_PROPERTY, true);
    m_toolbar->layout()->invalidate();
}

// NB: The bar below the toolbar draws the line under both.
void WindowToolbar::set_bookmarks_bar_below(bool below)
{
    if (property("bookmarksBarBelow").toBool() == below)
        return;
    setProperty("bookmarksBarBelow", below);
    style()->unpolish(this);
    style()->polish(this);
    update();
}

bool WindowToolbar::event(QEvent* event)
{
    // An inactive window's toolbar icons drop to the muted color.
    if (event->type() == QEvent::WindowActivate || event->type() == QEvent::WindowDeactivate)
        recreate_icons();

    if (event->type() == QEvent::PaletteChange) {
        update_chrome_style();
        recreate_icons();
    }

    // NB: The monitor's row lies outside the toolbar, and leaves with it, as in full screen.
    if (event->type() == QEvent::Show || event->type() == QEvent::Hide)
        update_performance_monitor_row();

    if (event->type() == QEvent::Move || event->type() == QEvent::Resize)
        update_update_button_corner();

    return QWidget::event(event);
}

void WindowToolbar::update_home_button()
{
    m_home_button->setVisible(Application::settings().appearance().show_home_button);
}

void WindowToolbar::tab_settings_changed()
{
    recreate_icons();
}

void WindowToolbar::config_variable_changed(WebView::ConfigVariableID variable)
{
    if (variable == WebView::ConfigVariableID::ShowFeedbackButton && m_feedback_button) {
        auto show_button = Application::settings().config_variable_as_bool(variable);
        if (!show_button && m_feedback_popover)
            m_feedback_popover->close();
        m_feedback_button->setVisible(show_button);
    }
    if (variable == WebView::ConfigVariableID::ShowTabPerformanceMonitor)
        update_performance_monitor_row();
}

void WindowToolbar::update_performance_monitor_row()
{
    auto enabled = Application::settings().config_variable_as_bool(WebView::ConfigVariableID::ShowTabPerformanceMonitor);
    m_performance_monitor_row->setVisible(enabled && isVisible());
}

void WindowToolbar::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;
    m_is_updating_chrome_style = true;
    auto style_sheet = ChromeStyle::toolbar_container_style_sheet(Theme::chrome_palette(*this));
    setStyleSheet(style_sheet);
    // NB: The sidebar's footer and top row lie outside the toolbar while the sidebar holds it, so what it shows there
    //     takes the style sheet itself.
    m_sidebar_footer->setStyleSheet(style_sheet);
    m_navigation_buttons->setStyleSheet(style_sheet);
    auto const& colors = Theme::chrome(Theme::chrome_palette(*this));
    auto row_palette = m_performance_monitor_row->palette();
    row_palette.setColor(QPalette::Window, colors.toolbar);
    row_palette.setColor(QPalette::WindowText, colors.text);
    m_performance_monitor_row->setPalette(row_palette);
    if (m_field_panel) {
        m_field_panel->setStyleSheet(style_sheet);
        m_field_panel->round_corners();
        m_field_panel->update();
    }
    if (m_downloads_popover)
        m_downloads_popover->update_chrome_style(palette());
    if (m_feedback_popover)
        m_feedback_popover->update_chrome_style(palette());
    if (m_extension_popover)
        m_extension_popover->update_chrome_style(palette());
    update_update_button_corner();
    if (m_update_popover) {
        m_update_popover->set_icon(update_popover_icon(m_is_private));
        m_update_popover->update_chrome_style(palette());
    }
    m_is_updating_chrome_style = false;
}

void WindowToolbar::recreate_icons()
{
    auto activity = ChromeStyle::window_activity(*this);
    m_navigate_back_action.action().setIcon(create_chrome_icon(ChromeIcon::Back, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_navigate_forward_action.action().setIcon(create_chrome_icon(ChromeIcon::Forward, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_reload_action->setIcon(create_chrome_icon(ChromeIcon::Reload, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_stop_action->setIcon(create_chrome_icon(ChromeIcon::Stop, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_home_action->setIcon(create_chrome_icon(ChromeIcon::Home, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_downloads_button->setIcon(create_chrome_icon(ChromeIcon::Download, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    if (m_feedback_button)
        m_feedback_button->setIcon(create_chrome_icon(ChromeIcon::Feedback, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    m_extensions_button->setIcon(create_chrome_icon(ChromeIcon::Extensions, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE));
    // NB: The button of an extension without an icon shows the extensions icon.
    update_extensions_button();
    update_window_control_icons();
}

void WindowToolbar::update_downloads_button()
{
    auto downloads = RemoteDownloads::the().downloads_of_session(m_is_private);
    auto button_state = downloads_button_state(downloads);

    if (!button_state.has_downloads && m_downloads_popover)
        m_downloads_popover->close();

    // The arrow drops into place as the button appears, and bobs once as a download finishes.
    auto was_visible = m_downloads_button->isVisible();
    m_downloads_button->setVisible(button_state.has_downloads);
    if (!was_visible && button_state.has_downloads)
        m_downloads_button->play_icon_motion(ToolbarButton::IconMotion::DropIn);
    else if (button_state.completed_download_count > m_completed_download_count)
        m_downloads_button->play_icon_motion(ToolbarButton::IconMotion::Bob);
    m_completed_download_count = button_state.completed_download_count;
    m_downloads_button->set_progress(button_state.active_download_count > 0, button_state.active_download_progress);
    browser_window().set_failed_download_count(button_state.failed_download_count);
    m_downloads_button->set_needs_attention(browser_window().has_unseen_failed_downloads());

    auto tooltip = qstring_from_ak_string(button_state.tooltip);
    if (m_downloads_button->toolTip() != tooltip) {
        m_downloads_button->setToolTip(tooltip);
        m_downloads_button->setAccessibleName(tooltip);
    }
}

void WindowToolbar::update_downloads_popover()
{
    if (!m_downloads_popover || !m_downloads_popover->isVisible())
        return;

    if (m_downloads_popover->set_downloads(RemoteDownloads::the().downloads_of_session(m_is_private)))
        position_downloads_popover();
}

void WindowToolbar::update_feedback_button()
{
    if (!m_feedback_button)
        return;

    auto crash_report_count = WebView::CrashReportOutbox::the().waiting_report_count();
    m_feedback_button->set_crash_reports_waiting(crash_report_count > 0);

    if (m_feedback_popover && m_feedback_popover->isVisible()) {
        m_feedback_popover->set_crash_report_count(crash_report_count);
        fit_feedback_popover();
    }
}

// Extension actions also receive middle clicks, even if a primary click would open a popup.
class ExtensionButton final : public ToolbarButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ExtensionButton(QWidget* parent)
        // The themed hover fill contrasts with the browser's own icons, but can hide the extension's artwork.
        : ToolbarButton(parent, ChromeStyle::ControlFrameStyle::InteractionOnly)
    {
        QObject::connect(this, &QToolButton::clicked, this, [this] { on_click(Qt::LeftButton); });
    }

    Function<void(Qt::MouseButton)> on_click;

private:
    virtual void mousePressEvent(QMouseEvent* event) override
    {
        if (event->button() != Qt::MiddleButton)
            return ToolbarButton::mousePressEvent(event);
        m_middle_button_pressed = true;
        event->accept();
    }

    virtual void mouseReleaseEvent(QMouseEvent* event) override
    {
        if (event->button() != Qt::MiddleButton)
            return ToolbarButton::mouseReleaseEvent(event);
        event->accept();
        if (exchange(m_middle_button_pressed, false) && rect().contains(event->position().toPoint()))
            on_click(Qt::MiddleButton);
    }

    bool m_middle_button_pressed { false };
};

// Each extension with a toolbar button that the user did not take off the toolbar has a button of its own. The
// extensions button, which shows while any extension is loaded, has a menu of the others.
// Whether the extension runs in a window, which it does in a private one only if the user allows it.
static bool runs_in(WebView::IsPrivate is_private, Hub::ExtensionAction const& action)
{
    return is_private == WebView::IsPrivate::No || action.runs_in_private_windows;
}

void WindowToolbar::update_extensions_button()
{
    auto const& actions = extension_actions();
    m_extensions_button->setVisible(has_loaded_extensions());
    auto tab_id = m_tab && m_tab->is_loaded() ? Optional<u64> { m_tab->view().view_id() } : Optional<u64> {};
    // NB: A page action that the extension hides for the tab takes its button, and the popup that it anchors, away.
    if (m_extension_popover && m_extension_popover_extension_id.has_value()) {
        auto still_there = any_of(actions, [&](auto const& action) {
            return action.extension_id == *m_extension_popover_extension_id && action.button == m_extension_popover_button && (action.button != WebView::ExtensionButton::PageAction || extension_action_state(action, tab_id).enabled);
        });
        if (!still_there)
            m_extension_popover->dismiss();
    }

    auto activity = ChromeStyle::window_activity(*this);
    update_extensions_menu_rows(tab_id);
    Vector<Hub::ExtensionAction const*> pinned;
    for (auto const& action : actions) {
        // NB: A page action shows only for the tabs that the extension shows it for, and a disabled browser action
        //     shows greyed out.
        if (action.pinned && (action.button != WebView::ExtensionButton::PageAction || extension_action_state(action, tab_id).enabled))
            pinned.append(&action);
    }
    auto show_state = [&](QToolButton& button, Hub::ExtensionAction const& action) {
        auto const& state = extension_action_state(action, tab_id);
        auto icon = icon_of_extension_action(state, Theme::chrome(*this).toolbar);
        if (icon.isNull())
            icon = create_chrome_icon(ChromeIcon::Extensions, Theme::chrome_palette(*this), activity, TOOLBAR_ICON_SIZE);
        // NB: A button that the extension disabled for the tab shows so, but stays enabled for its context menu.
        if (!state.enabled)
            icon = QIcon(icon.pixmap(TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE, QIcon::Disabled));
        button.setIcon(icon_with_extension_badge(icon, state, TOOLBAR_ICON_SIZE, palette()));
        button.setToolTip(qstring_from_ak_string(state.title));
        button.setAccessibleName(qstring_from_ak_string(action.display_name));
        // NB: The button stays checked while the popup of its extension is open.
        button.setChecked(m_extension_popover && m_extension_popover->is_open() && m_extension_popover_extension_id == action.extension_id && m_extension_popover_button == action.button);
        button.setEnabled(runs_in(m_is_private, action));
    };

    // NB: The buttons that are there already show what changed, so that a button that the user presses is not replaced
    //     under the pointer. Only a change in which buttons there are, or in their order, makes them again.
    auto has_same_buttons = m_extension_buttons.size() == pinned.size();
    for (size_t i = 0; has_same_buttons && i < pinned.size(); ++i)
        has_same_buttons = m_extension_buttons[i]->property("extensionId").toString() == qstring_from_ak_string(pinned[i]->extension_id) && m_extension_buttons[i]->property("extensionButton").toUInt() == to_underlying(pinned[i]->button);
    if (has_same_buttons) {
        for (size_t i = 0; i < pinned.size(); ++i)
            show_state(*m_extension_buttons[i], *pinned[i]);
        m_extension_buttons_bar->setVisible(!m_extension_buttons.is_empty());
        return;
    }

    for (auto* button : m_extension_buttons)
        button->deleteLater();
    m_extension_buttons.clear();

    auto* bar_layout = static_cast<QHBoxLayout*>(m_extension_buttons_bar->layout());
    for (auto const* pinned_action : pinned) {
        auto const& action = *pinned_action;
        auto* button = new ExtensionButton(m_extension_buttons_bar);
        button->setCheckable(true);
        button->setAutoRaise(true);
        button->setFocusPolicy(Qt::NoFocus);
        button->setIconSize({ TOOLBAR_ICON_SIZE, TOOLBAR_ICON_SIZE });
        button->set_size(TOOLBAR_BUTTON_SIZE);
        button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        // FIXME: Give the toolbar button of an extension a keyboard shortcut.
        button->setProperty("extensionId", qstring_from_ak_string(action.extension_id));
        button->setProperty("extensionButton", to_underlying(action.button));
        show_state(*button, action);
        button->on_click = [this, button, extension_id = action.extension_id, kind = action.button](Qt::MouseButton mouse_button) {
            // NB: The Hub decides what the click does: it opens the popup that is in effect for the tab, or tells the
            //     extension of the click.
            auto is_open = m_extension_popover && m_extension_popover->is_open() && m_extension_popover_extension_id == extension_id && m_extension_popover_button == kind;
            button->setChecked(is_open);
            if (is_open) {
                m_extension_popover->dismiss();
                if (mouse_button == Qt::LeftButton)
                    return;
            }
            click_extension_action(extension_id, mouse_button, kind);
        };
        button->setContextMenuPolicy(Qt::CustomContextMenu);
        QObject::connect(button, &QToolButton::customContextMenuRequested, this, [this, extension_id = action.extension_id, kind = action.button](QPoint const&) {
            show_extension_button_menu(extension_id, kind);
        });
        bar_layout->addWidget(button, 0, Qt::AlignVCenter);
        m_extension_buttons.append(button);
    }
    m_extension_buttons_bar->setVisible(!m_extension_buttons.is_empty());
}

void WindowToolbar::click_extension_action(String const& extension_id, Qt::MouseButton button, WebView::ExtensionButton kind)
{
    if (!m_tab || !m_tab->is_loaded() || (kind == WebView::ExtensionButton::Sidebar && button == Qt::MiddleButton))
        return;
    auto modifiers = get_modifiers_from_qt_keyboard_modifiers(QGuiApplication::keyboardModifiers());
    HubConnection::the().async_extension_action_clicked(m_tab->view().view_id(), extension_id, kind, button == Qt::MiddleButton ? 1 : 0, modifiers);
}

// NB: The menu belongs to the toolbar, as the buttons are made again whenever an extension changes, as when its icon is
//     decoded, and its actions name the extension by its ID.
void WindowToolbar::show_extension_button_menu(String const& extension_id, WebView::ExtensionButton button)
{
    auto* menu = new QMenu(this);
    menu->setAttribute(Qt::WA_DeleteOnClose);
    QObject::connect(menu->addAction("Remove from Toolbar"), &QAction::triggered, this, [extension_id] {
        HubConnection::the().async_set_extension_pinned(extension_id, false);
    });
    QObject::connect(menu->addAction("Manage Extensions"), &QAction::triggered, Application::the().open_extensions_action(), &QAction::trigger);
    // NB: As in other browsers, the browser has its own entry for the options page, so extensions do not add one.
    auto has_options_page = any_of(extension_actions(), [&](auto const& action) {
        return action.extension_id == extension_id && action.has_options_page && runs_in(m_is_private, action);
    });
    if (has_options_page && m_tab && m_tab->is_loaded()) {
        QObject::connect(menu->addAction("Options"), &QAction::triggered, this, [this, extension_id] {
            if (m_tab && m_tab->is_loaded())
                HubConnection::the().async_open_extension_options_page(m_tab->view().view_id(), extension_id);
        });
    }
    if (m_tab && m_tab->is_loaded()) {
        auto& view = m_tab->view();
        auto request_id = allocate_browser_menu_request_id();
        auto response = HubConnection::the().send_sync_but_allow_failure<Messages::HubServer::ExtensionButtonMenuItems>(view.view_id(), request_id, extension_id, button);
        add_extension_menus(*menu, view, ExtensionMenuLocation::Button, response ? response->take_menus() : Vector<WebView::ExtensionMenu> {}, request_id);
    }
    menu->popup(QCursor::pos());
}

static void show_extension_menu_row_state(QToolButton& open_button, Hub::ExtensionActionState const& state, bool can_open)
{
    open_button.setIcon(icon_of_extension_action(state, Theme::panel().surface));
    open_button.setToolTip(qstring_from_ak_string(state.title));
    open_button.setEnabled(can_open);
}

// A row of the extensions menu: the extension, which a click on runs as one on its toolbar button, and a button that puts
// it in the toolbar.
static QWidgetAction* extension_menu_row(QMenu& menu, Hub::ExtensionAction const& action, Hub::ExtensionActionState const& state, bool can_open, Function<void(Qt::MouseButton)> on_open, Function<void()> on_pin)
{
    auto* row_action = new QWidgetAction(&menu);
    auto* row = new QWidget(&menu);
    auto* layout = new QHBoxLayout(row);
    layout->setContentsMargins(4, 0, 4, 0);
    layout->setSpacing(2);

    auto* open_button = new ExtensionButton(row);
    open_button->setAutoRaise(true);
    open_button->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
    open_button->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);
    open_button->setObjectName("extensionMenuOpenButton");
    // NB: A button takes '&' as the start of a shortcut, so the name escapes it to show as written.
    auto name = escape_ampersands(qstring_from_ak_string(action.display_name));
    if (action.secondary && action.button == WebView::ExtensionButton::Sidebar)
        name = QString("Toggle %1 Sidebar").arg(name);
    if (action.secondary && action.button == WebView::ExtensionButton::PageAction)
        name = QString("%1 (Page Action)").arg(name);
    open_button->setText(name);
    show_extension_menu_row_state(*open_button, state, can_open);
    open_button->on_click = [&menu, on_open = move(on_open)](Qt::MouseButton button) {
        menu.close();
        on_open(button);
    };
    layout->addWidget(open_button, 1);

    auto* pin_button = new QToolButton(row);
    pin_button->setVisible(!action.secondary || action.button != WebView::ExtensionButton::Sidebar);
    pin_button->setAutoRaise(true);
    pin_button->setText("Pin");
    pin_button->setToolTip("Pin to Toolbar");
    pin_button->setAccessibleName(QString("Pin %1 to Toolbar").arg(qstring_from_ak_string(action.display_name)));
    QObject::connect(pin_button, &QToolButton::clicked, &menu, [&menu, on_pin = move(on_pin)] {
        menu.close();
        on_pin();
    });
    layout->addWidget(pin_button);

    row_action->setDefaultWidget(row);
    row_action->setProperty("extensionId", qstring_from_ak_string(action.extension_id));
    row_action->setProperty("extensionButton", to_underlying(action.button));
    return row_action;
}

// NB: The rows of the menu while it is open show what changed, but stay the rows they were until it opens again.
void WindowToolbar::update_extensions_menu_rows(Optional<u64> tab_id)
{
    if (!m_extensions_menu->isVisible())
        return;
    for (auto* menu_action : m_extensions_menu->actions()) {
        auto* row_action = qobject_cast<QWidgetAction*>(menu_action);
        if (!row_action)
            continue;
        auto extension_id = row_action->property("extensionId").toString();
        auto* open_button = row_action->defaultWidget()->findChild<QToolButton*>("extensionMenuOpenButton");
        if (!open_button)
            continue;
        for (auto const& action : extension_actions()) {
            if (qstring_from_ak_string(action.extension_id) != extension_id || row_action->property("extensionButton").toUInt() != to_underlying(action.button))
                continue;
            auto const& state = extension_action_state(action, tab_id);
            show_extension_menu_row_state(*open_button, state, state.enabled && runs_in(m_is_private, action));
        }
    }
}

void WindowToolbar::show_extensions_menu()
{
    m_extensions_menu->clear();
    if (m_is_private == WebView::IsPrivate::Yes && !any_of(extension_actions(), [](auto const& action) { return action.runs_in_private_windows; })) {
        auto* note = m_extensions_menu->addAction("Extensions are off in private windows");
        note->setEnabled(false);
        m_extensions_menu->addSeparator();
    }
    bool has_rows = false;
    auto tab_id = m_tab && m_tab->is_loaded() ? Optional<u64> { m_tab->view().view_id() } : Optional<u64> {};
    for (auto const& action : extension_actions()) {
        if (action.pinned)
            continue;
        auto const& state = extension_action_state(action, tab_id);
        if (action.button == WebView::ExtensionButton::PageAction && !state.enabled)
            continue;
        auto can_open = state.enabled && runs_in(m_is_private, action);
        auto open = [this, extension_id = action.extension_id, kind = action.button](Qt::MouseButton button) { click_extension_action(extension_id, button, kind); };
        auto pin = [extension_id = action.extension_id] { HubConnection::the().async_set_extension_pinned(extension_id, true); };
        m_extensions_menu->addAction(extension_menu_row(*m_extensions_menu, action, state, can_open, AK::move(open), AK::move(pin)));
        has_rows = true;
    }
    if (has_rows)
        m_extensions_menu->addSeparator();
    QObject::connect(m_extensions_menu->addAction("Manage Extensions"), &QAction::triggered, Application::the().open_extensions_action(), &QAction::trigger);

    // Ladybird has no separate Tools menu. Show the extensions' tools alongside their toolbar actions.
    if (tab_id.has_value()) {
        auto request_id = allocate_browser_menu_request_id();
        auto response = HubConnection::the().send_sync_but_allow_failure<Messages::HubServer::ViewToolsMenuItems>(*tab_id, request_id);
        add_extension_menus(*m_extensions_menu, m_tab->view(), ExtensionMenuLocation::Tools, response ? response->take_menus() : Vector<WebView::ExtensionMenu> {}, request_id);
    }

    auto below = m_arrangement == ToolbarArrangement::Row;
    auto position = m_extensions_button->mapToGlobal(below ? m_extensions_button->rect().bottomLeft() : m_extensions_button->rect().topLeft());
    if (!below)
        position.ry() -= m_extensions_menu->sizeHint().height();
    m_extensions_menu->popup(position);
}

// The popup hangs from the button of its extension, or from the extensions button for one that is not in the toolbar.
QToolButton& WindowToolbar::extension_popup_anchor() const
{
    if (m_extension_popover_extension_id.has_value()) {
        auto id = qstring_from_ak_string(*m_extension_popover_extension_id);
        for (auto* button : m_extension_buttons) {
            if (button->property("extensionId").toString() == id && button->property("extensionButton").toUInt() == to_underlying(m_extension_popover_button))
                return *button;
        }
    }
    return *m_extensions_button;
}

// The popup opens only for the tab that the window shows, as the user opened it there. Its button shows that it is open
// from here on, and another click closes it, though its page may take a while to have something to show.
void WindowToolbar::open_extension_popup(RemoteView const& owner_view, u64 view_id, String const& extension_id, WebView::ExtensionButton button, QString const& extension_name, Gfx::IntSize page_size)
{
    if (m_extension_popover && m_extension_popover->isVisible())
        m_extension_popover->close_immediately();
    else if (m_extension_popover)
        m_extension_popover->dismiss();

    auto* popover = new ExtensionPopover(this, owner_view, view_id, extension_name);
    m_extension_popover = popover;
    m_extension_popover_extension_id = extension_id;
    m_extension_popover_button = button;
    popover->on_visibility_change = [this, popover](bool visible) {
        if (m_extension_popover != popover)
            return;
        extension_popup_anchor().setChecked(visible);
    };
    popover->button = [this]() -> QWidget const& { return extension_popup_anchor(); };
    popover->on_size_change = [this, popover] {
        if (popover->isVisible())
            move_popover_to_button(*popover, extension_popup_anchor());
    };
    // NB: The card is sized for the screen that move_popover_to_button() keeps it on.
    popover->room_for_card = [this, popover] {
        auto& anchor = extension_popup_anchor();
        auto* screen = m_arrangement == ToolbarArrangement::Sidebar ? screen_for_popover_above(anchor) : screen_for_popover_below(anchor);
        // NB: The corner of the button may be off every screen, but the button itself is on one.
        if (!screen)
            screen = anchor.screen();
        auto width = screen ? screen->availableGeometry().width() : NumericLimits<int>::max();
        return QSize { width, room_for_popover_at_button(*popover, anchor) };
    };
    popover->on_ready_to_show = [this, popover] {
        // A popover that the user dismissed stays around for a moment.
        if (!popover->is_open())
            return;
        // The user may have gone to another window since the click, which the popover would take the keyboard from.
        if (!window()->isActiveWindow()) {
            popover->dismiss();
            return;
        }
        // NB: A Wayland compositor may not move a popup that is open, so the popover has to be in place as it is shown.
        move_popover_to_button(*popover, extension_popup_anchor());
        popover->show();
        move_popover_to_button(*popover, extension_popup_anchor());
        popover->raise();
    };
    popover->set_page_size(page_size);
    popover->update_chrome_style(palette());
    extension_popup_anchor().setChecked(true);
}

void WindowToolbar::fit_feedback_popover()
{
    m_feedback_popover->card().layout()->activate();
    m_feedback_popover->adjustSize();
    move_popover_to_button(*m_feedback_popover, *m_feedback_button);
}

void WindowToolbar::show_feedback_popover()
{
    if (!m_feedback_popover) {
        m_feedback_popover = new FeedbackPopover(this);
        m_feedback_popover->on_visibility_change = [this](bool visible) {
            m_feedback_button->setChecked(visible);
        };
        m_feedback_popover->on_report_site = [this] {
            if (m_tab)
                m_tab->view().report_website_issue();
        };
        m_feedback_popover->on_report_bug = [this] {
            browser_window().new_tab_from_url(Application::the().new_bug_report_url(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
        };
        m_feedback_popover->on_review_crash_reports = [this] {
            browser_window().new_tab_from_url(URL::about_crashes(), Web::HTML::ActivateTab::Yes, BrowserWindow::TabLocation::after_current_tab());
        };
    }

    QString reportable_host;
    if (m_tab && m_tab->view().can_report_website_issue()) {
        if (m_tab->url().host().has_value())
            reportable_host = qstring_from_ak_string(m_tab->url().serialized_host());
    }
    auto crash_report_count = WebView::CrashReportOutbox::the().waiting_report_count();
    m_feedback_button->set_crash_reports_waiting(crash_report_count > 0);

    m_feedback_popover->update_chrome_style(palette());
    m_feedback_popover->set_reportable_host(reportable_host);
    m_feedback_popover->set_crash_report_count(crash_report_count);
    fit_feedback_popover();
    m_feedback_popover->show();
    move_popover_to_button(*m_feedback_popover, *m_feedback_button);
    m_feedback_popover->raise();
}

// The downloads hang from the downloads button. Without any, the downloads page opens instead.
void WindowToolbar::show_downloads_popover(TakesKeyboard takes_keyboard)
{
    auto downloads = RemoteDownloads::the().downloads_of_session(m_is_private);
    if (!downloads_button_state(downloads).has_downloads) {
        Application::the().open_downloads_action()->trigger();
        return;
    }
    browser_window().acknowledge_failed_downloads();

    if (!m_downloads_popover) {
        m_downloads_popover = new DownloadsPopover(this);
        m_downloads_popover->on_visibility_change = [this](bool visible) {
            m_downloads_button->setChecked(visible);
        };
        m_downloads_popover->on_clear_finished = [this] {
            RemoteDownloads::the().prune_inactive_downloads(m_is_private);
            update_downloads_popover();
        };
        m_downloads_popover->on_open_all_downloads = [this] {
            if (m_downloads_popover)
                m_downloads_popover->close();
            Application::the().open_downloads_action()->trigger();
        };
        m_downloads_popover->on_window_geometry_change = [this] {
            position_downloads_popover();
        };
        m_downloads_popover->on_press_outside = [this](QPoint global_position) {
            // The downloads button opens and closes the popover itself.
            if (m_downloads_button->rect().contains(m_downloads_button->mapFromGlobal(global_position)))
                return;

            if (m_tab && m_tab->is_pointer_over_link()) {
                auto& view = m_tab->view();
                if (view.rect().contains(view.mapFromGlobal(global_position))) {
                    m_downloads_popover->defer_close();
                    return;
                }
            }
            m_downloads_popover->close();
        };
    }

    m_downloads_popover->update_chrome_style(palette());
    (void)m_downloads_popover->set_downloads(RemoteDownloads::the().downloads_of_session(m_is_private));
    if (!m_downloads_popover->isVisible())
        m_downloads_popover->set_takes_keyboard(takes_keyboard == TakesKeyboard::Yes);
    position_downloads_popover();
    m_downloads_popover->show();
    position_downloads_popover();
    m_downloads_popover->raise();
}

void WindowToolbar::position_downloads_popover()
{
    if (!m_downloads_popover)
        return;

    m_downloads_popover->fit_rows_in_view(room_for_popover_at_button(*m_downloads_popover, *m_downloads_button));
    m_downloads_popover->adjustSize();
    auto& card = m_downloads_popover->card();
    card.setFixedSize(DOWNLOADS_POPOVER_WIDTH, card.sizeHint().height());
    m_downloads_popover->adjustSize();

    move_popover_to_button(*m_downloads_popover, *m_downloads_button);
}

// While Ladybird offers an update, or a restart into one, the toolbar shows a button for it until the user acts on it.
// On macOS, the update button can end up in the window's rounded top trailing corner. There it keeps as far from the
// window's trailing edge as from its top, and rounds its own corner to follow the window's, a concentric curve around it.
void WindowToolbar::update_update_button_corner()
{
    static constexpr int gap_above_button = (browser_chrome_layout_policy().toolbar_height - ChromeStyle::UPDATE_BUTTON_HEIGHT) / 2;
    static constexpr int trailing_room_in_corner = gap_above_button - TOOLBAR_UPDATE_BUTTON_MARGIN;
    if (m_update_button->isHidden())
        return;

    auto in_window_corner = false;
#if defined(AK_OS_MACOS)
    auto window_corner_radius = appkit_window_corner_radius();
    if (!window()->isFullScreen()) {
        auto top_trailing = m_update_button->mapTo(window(), QPoint(m_update_button->width(), 0));
        in_window_corner = top_trailing.y() < window_corner_radius && window()->width() - top_trailing.x() < window_corner_radius;
    }
#else
    auto window_corner_radius = 0;
#endif

    // NB: The button's fill starts as far after the button before it as the address field ends before the button after it.
    m_update_button_margins = QMargins(TOOLBAR_LOCATION_FOCUS_RING_ROOM, 0, in_window_corner ? trailing_room_in_corner : 0, 0);
    auto top_trailing_radius = in_window_corner ? window_corner_radius - gap_above_button : static_cast<int>(ChromeStyle::CONTROL_FRAME_RADIUS);
    if (auto style_sheet = ChromeStyle::update_button_style_sheet(m_update_button_margins, top_trailing_radius); m_update_button->styleSheet() != style_sheet)
        m_update_button->setStyleSheet(style_sheet);
}

void WindowToolbar::set_update_button(Optional<QString> const& label, bool is_enabled)
{
    if (m_update_popover)
        m_update_popover->close();
    if (!label.has_value()) {
        m_update_button->hide();
        return;
    }
    m_update_button->setText(*label);
    m_update_button->setEnabled(is_enabled);
    m_update_button->show();
}

void WindowToolbar::show_update_popover(QString const& title, QString const& text, Optional<MessagePopover::Action> link, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept)
{
    open_update_popover(*m_update_button, title, text, AK::move(link), AK::move(dismiss), AK::move(accept));
}

// A check that finds nothing to install has no update button to point at. Its result hangs from the Ladybird button
// instead, whose menu has Check for Updates, and reaches over the chrome below it, where a page cannot draw.
void WindowToolbar::show_update_check_result_popover(QString const& title, QString const& text, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept)
{
    open_update_popover(browser_window().ladybird_button(), title, text, {}, AK::move(dismiss), AK::move(accept));
}

void WindowToolbar::open_update_popover(QWidget& anchor, QString const& title, QString const& text, Optional<MessagePopover::Action> link, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept)
{
    // NB: A popover that is still fading out is still a popup, which the new one would open as a child of on Wayland.
    if (m_update_popover)
        m_update_popover->close_immediately();
    m_update_popover = new MessagePopover(this, UPDATE_POPOVER_WIDTH, title, text, AK::move(dismiss), AK::move(accept), update_popover_icon(m_is_private), AK::move(link));
    m_update_popover->setAttribute(Qt::WA_DeleteOnClose);
    m_update_popover->set_shows_arrow(true);
    m_update_popover->set_passes_scrolling_through(true);
    auto points_at_update_button = &anchor == m_update_button;
    if (points_at_update_button)
        m_update_popover->on_visibility_change = [this](bool visible) { m_update_button->setChecked(visible); };
    m_update_popover->update_chrome_style(palette());
    m_update_popover->adjustSize();

    auto position = [&] {
        if (points_at_update_button) {
            // NB: A button that was only just shown has no place in its layout yet, and the sidebar may still widen for it.
            QApplication::sendPostedEvents(nullptr, QEvent::LayoutRequest);
            move_popover_to_button(*m_update_popover, *m_update_button, m_update_button->rect().marginsRemoved(m_update_button_margins));
            return;
        }
        auto& ladybird_button = browser_window().ladybird_button();
        auto is_on_trailing_side = ladybird_button.mapTo(&browser_window(), ladybird_button.rect().center()).x() > browser_window().width() / 2;
        move_popover_below(*m_update_popover, ladybird_button, is_on_trailing_side ? PopoverAlignment::Trailing : PopoverAlignment::Leading, ladybird_button.tile_rect().adjusted(0, 0, 0, -UPDATE_POPOVER_LADYBIRD_TILE_OVERLAP));
    };
    position();
    m_update_popover->show();
    position();
    m_update_popover->raise();
}

// A button on the toolbar row hangs its popover below it. In the sidebar's footer, at the bottom of the window, the
// popover stands on the button instead, reaching over the page.
void WindowToolbar::move_popover_to_button(Popover& popover, QWidget& button, Optional<QRect> button_rect)
{
    if (m_arrangement == ToolbarArrangement::Sidebar)
        move_popover_above(popover, button, PopoverAlignment::Leading, button_rect);
    else
        move_popover_below(popover, button, PopoverAlignment::Trailing, button_rect);
}

int WindowToolbar::room_for_popover_at_button(Popover const& popover, QWidget const& button) const
{
    if (m_arrangement == ToolbarArrangement::Sidebar)
        return room_for_popover_above(popover, button);
    // A popover that does not fit below its button goes above it.
    return max(room_for_popover_below(popover, button), room_for_popover_above(popover, button));
}

void WindowToolbar::download_added(WebView::FileDownloader::Download const& download)
{
    // NB: A window lists the downloads of its own browsing session only.
    if (download.is_private != m_is_private)
        return;
    update_downloads_button();

    if (m_downloads_popover)
        m_downloads_popover->cancel_deferred_close();
    if (browser_window().isActiveWindow())
        show_downloads_popover();
    else
        update_downloads_popover();

    if (m_downloads_popover)
        m_downloads_popover->scroll_to_top();
}

void WindowToolbar::download_updated(WebView::FileDownloader::Download const& download)
{
    if (download.is_private != m_is_private)
        return;
    update_downloads_button();
    update_downloads_popover();
}

void WindowToolbar::download_removed(u64, WebView::IsPrivate is_private)
{
    if (is_private != m_is_private)
        return;
    update_downloads_button();
    update_downloads_popover();
}

}
