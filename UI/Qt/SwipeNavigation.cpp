/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/StdLibExtras.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/SwipeNavigation.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>
#include <UI/Qt/WebContentView.h>
#if defined(USE_DIRECTX)
#    include <UI/Qt/FloatingSurfaceLayer.h>
#endif

#include <QPainter>
#include <QPalette>
#include <QPen>
#include <QPolygonF>
#include <QRadialGradient>
#include <QWidget>

namespace Ladybird {

SwipeTracker::Recipient SwipeTracker::route_wheel_event(Qt::ScrollPhase phase, QPointF delta)
{
    switch (phase) {
    case Qt::NoScrollPhase:
    case Qt::ScrollMomentum:
        // This is a wheel, or a scroll that no fingers make any more.
        return Recipient::Page;
    case Qt::ScrollBegin:
        start_gesture();
        break;
    case Qt::ScrollUpdate:
        // The pointer can come over the page in the middle of a gesture.
        if (!m_fingers_are_down)
            start_gesture();
        break;
    case Qt::ScrollEnd:
        m_fingers_are_down = false;
        break;
    }

    advance(delta);
    return m_fingers_are_down ? m_recipient : exchange(m_recipient, Recipient::Page);
}

void SwipeTracker::start_gesture()
{
    ++m_gesture;
    m_fingers_are_down = true;
    m_may_become_swipe = true;
    m_recipient = Recipient::Page;
    m_distance = {};
    m_progress_back = 0;
    m_progress_forward = 0;
}

bool SwipeTracker::start_swipe(u64 gesture, bool goes_back)
{
    if (gesture != m_gesture || !m_fingers_are_down || !m_may_become_swipe || m_recipient != Recipient::Page)
        return false;
    // A scroll up or down can begin with a small step to the side.
    auto sideways_distance = goes_back ? -m_distance.x() : m_distance.x();
    if (sideways_distance <= AK::abs(m_distance.y()))
        return false;
    m_recipient = Recipient::Swipe;
    m_goes_back = goes_back;
    return true;
}

void SwipeTracker::cancel_swipe()
{
    m_may_become_swipe = false;
    if (is_swiping())
        m_recipient = Recipient::Nobody;
}

// The progress stops at either end, so that it starts to go back as soon as the fingers turn around.
void SwipeTracker::advance(QPointF delta)
{
    m_distance += delta;
    m_progress_back = clamp(m_progress_back - delta.x() / DISTANCE_TO_NAVIGATE, 0., 1.);
    m_progress_forward = clamp(m_progress_forward + delta.x() / DISTANCE_TO_NAVIGATE, 0., 1.);
}

static constexpr int INDICATOR_DIAMETER = 40;
static constexpr int INDICATOR_TRAVEL = 16;
// The image has this much room around the circle for its shadow.
static constexpr int SHADOW_EXTENT = 12;
static constexpr int IMAGE_SIZE = INDICATOR_DIAMETER + 2 * SHADOW_EXTENT;

class SwipeIndicator::Widget final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit Widget(QWidget& parent)
        : QWidget(&parent)
    {
        setObjectName("LadybirdSwipeIndicator");
        setAttribute(Qt::WA_TransparentForMouseEvents);
        resize(IMAGE_SIZE, IMAGE_SIZE);
#if defined(USE_DIRECTX)
        new FloatingSurfaceLayer(*this, nullptr, 0);
#endif
    }

    void set_image(QImage image)
    {
        m_image = AK::move(image);
        update();
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.drawImage(0, 0, m_image);
    }

    QImage m_image;
};

SwipeIndicator::SwipeIndicator(WebContentView& view)
    : m_view(view)
{
    m_activation.setDuration(Motion::FAST);
    m_activation.setStartValue(0.);
    m_activation.setEndValue(1.);
    connect(&m_activation, &QVariantAnimation::valueChanged, this, [this] { present(); });
    connect(&m_exit, &QVariantAnimation::valueChanged, this, [this] { present(); });
    connect(&m_exit, &QVariantAnimation::finished, this, [this] { hide_at_once(); });
    // The image goes away with the surface of the page it was over.
    connect(&view, &WebContentView::image_overlay_needs_update, this, [this] { present(); });
}

SwipeIndicator::~SwipeIndicator()
{
    hide_at_once();
}

void SwipeIndicator::show(bool goes_back, qreal progress)
{
    bool activated = progress == 1;
    bool starts_swipe = !m_is_shown || m_exit.state() == QAbstractAnimation::Running;
    if (starts_swipe) {
        m_exit.stop();
        m_activation.stop();
        m_activation.setDirection(QAbstractAnimation::Forward);
        m_activation.setCurrentTime(activated ? m_activation.duration() : 0);
    } else if (activated != m_is_activated) {
        m_activation.setDirection(activated ? QAbstractAnimation::Forward : QAbstractAnimation::Backward);
        if (m_activation.state() != QAbstractAnimation::Running)
            m_activation.start();
    }
    m_is_shown = true;
    m_goes_back = goes_back;
    m_is_activated = activated;
    m_progress = progress;
    present();
}

void SwipeIndicator::confirm()
{
    static constexpr int duration = Motion::FAST + Motion::BASE;
    m_exit.setDuration(duration);
    m_exit.setEasingCurve(QEasingCurve::Linear);
    m_exit.setKeyValues({ { 0., 1. }, { static_cast<qreal>(Motion::FAST) / duration, 1. }, { 1., 0. } });
    m_exit.start();
}

void SwipeIndicator::hide()
{
    m_exit.setDuration(Motion::BASE);
    m_exit.setEasingCurve(QEasingCurve::OutQuad);
    m_exit.setKeyValues({ { 0., 1. }, { 1., 0. } });
    m_exit.start();
}

void SwipeIndicator::hide_at_once()
{
    m_is_shown = false;
    m_exit.stop();
    m_activation.stop();
    if (exchange(m_is_image_over_page, false))
        m_view.hide_image_over_page(ImageOverPage::SwipeIndicator);
    remove_widget();
}

// How much of the indicator is left as it leaves.
qreal SwipeIndicator::remaining() const
{
    return m_exit.state() == QAbstractAnimation::Running ? m_exit.currentValue().toReal() : 1;
}

QPoint SwipeIndicator::position() const
{
    // An activated indicator stays in its place as it fades.
    auto progress = m_is_activated ? m_progress : m_progress * remaining();
    if (SystemAppearance::prefers_reduced_motion())
        progress = 1;
    auto distance_from_edge = INDICATOR_DIAMETER / 2 + INDICATOR_TRAVEL * progress;
    QPointF center { m_goes_back ? distance_from_edge : m_view.width() - distance_from_edge, m_view.height() / 2. };
    return (center - QPointF { IMAGE_SIZE / 2., IMAGE_SIZE / 2. }).toPoint();
}

QImage SwipeIndicator::render() const
{
    // The chevron is the back and forward icon of the chrome, 5 by 10 px on its 16 px grid. It is centered on its ink
    // rather than its bounds, as Material's chevrons are: its arms spread toward its open side and overlap at its tip,
    // which puts the middle of its ink 0.2 px of the grid toward the open side, so it moves that far toward its tip.
    static constexpr qreal icon_scale = 1.5;
    static constexpr qreal chevron_half_width = 2.5 * icon_scale;
    static constexpr qreal chevron_half_height = 5 * icon_scale;
    static constexpr qreal chevron_optical_shift = 0.2 * icon_scale;
    static constexpr qreal radius = INDICATOR_DIAMETER / 2.;
    static constexpr qreal shadow_radius = radius + SHADOW_EXTENT;

    auto device_pixel_ratio = m_view.devicePixelRatioF();
    QImage image { (QSizeF { IMAGE_SIZE, IMAGE_SIZE } * device_pixel_ratio).toSize(), QImage::Format_ARGB32_Premultiplied };
    image.setDevicePixelRatio(device_pixel_ratio);
    image.fill(Qt::transparent);

    QPainter painter { &image };
    painter.setRenderHint(QPainter::Antialiasing);
    painter.translate(IMAGE_SIZE / 2., IMAGE_SIZE / 2.);
    painter.setOpacity(m_progress * remaining());
    painter.setPen(Qt::NoPen);

    QRadialGradient shadow { QPointF {}, shadow_radius };
    shadow.setColorAt((radius - 1) / shadow_radius, QColor(0, 0, 0, 40));
    shadow.setColorAt((radius + SHADOW_EXTENT / 3.) / shadow_radius, QColor(0, 0, 0, 14));
    shadow.setColorAt(1, Qt::transparent);
    painter.setBrush(shadow);
    painter.drawEllipse(QPointF {}, shadow_radius, shadow_radius);

    // An activated indicator, which navigates if the fingers lift, shows the chrome's colors inverted.
    auto palette = Theme::chrome_palette(m_view);
    auto background = palette.color(QPalette::Window);
    auto foreground = palette.color(QPalette::WindowText);
    auto activation = m_activation.currentValue().toReal();
    painter.setBrush(ChromeStyle::mix(background, foreground, activation));
    painter.drawEllipse(QPointF {}, radius, radius);

    if (!m_goes_back)
        painter.scale(-1, 1);
    painter.translate(-chevron_optical_shift, 0);
    painter.setPen({ ChromeStyle::mix(foreground, background, activation), 1.5 * icon_scale, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin });
    painter.drawPolyline(QPolygonF { { chevron_half_width, -chevron_half_height }, { -chevron_half_width, 0 }, { chevron_half_width, chevron_half_height } });
    return image;
}

void SwipeIndicator::present()
{
    if (!m_is_shown)
        return;
    auto image = render();
    if (m_view.show_image_over_page(ImageOverPage::SwipeIndicator, image, position())) {
        m_is_image_over_page = true;
        remove_widget();
        return;
    }
    if (exchange(m_is_image_over_page, false))
        m_view.hide_image_over_page(ImageOverPage::SwipeIndicator);

    if (!m_widget) {
        m_widget = new Widget(m_view);
        m_view.add_floating_surface(*m_widget);
    }
    m_widget->set_image(AK::move(image));
    m_widget->move(position());
    m_widget->raise();
    m_widget->show();
}

void SwipeIndicator::remove_widget()
{
    if (!m_widget)
        return;
    m_view.remove_floating_surface(*m_widget);
    delete m_widget.data();
}

}
