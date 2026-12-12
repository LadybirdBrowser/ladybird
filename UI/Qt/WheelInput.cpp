/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/Platform.h>
#include <UI/Qt/WheelInput.h>

#include <QApplication>
#include <QGuiApplication>
#include <QInputDevice>
#include <QPointingDevice>
#include <QWheelEvent>

namespace Ladybird {

static constexpr double wheel_scroll_line_size = 40;
static constexpr double wheel_tick_120ths_per_tick = 120;

static WheelDelta precise_wheel_delta(QPointF pixel_delta)
{
    auto precise_tick_120ths = [](double pixel_step) {
        return Web::wheel_tick_120ths_from_pixel_delta(pixel_step, Web::WheelDeltaPrecision::Precise);
    };
    return { pixel_delta, { precise_tick_120ths(pixel_delta.x()), precise_tick_120ths(pixel_delta.y()) }, Web::WheelDeltaPrecision::Precise };
}

// Qt counts a wheel's angle delta in 120ths of a notch, as wheel input counts its ticks.
static_assert(static_cast<double>(QWheelEvent::DefaultDeltasPerStep) == wheel_tick_120ths_per_tick);

static WheelDelta wheel_delta_from_angle_delta(QPoint angle_delta)
{
    QPointF notch_120ths { angle_delta };
    auto pixels_per_notch = static_cast<double>(QApplication::wheelScrollLines()) * wheel_scroll_line_size;
    return { notch_120ths * (pixels_per_notch / wheel_tick_120ths_per_tick), notch_120ths, Web::WheelDeltaPrecision::Discrete };
}

#if defined(AK_OS_MACOS)
// NB: Qt reports every macOS mouse-wheel event as exactly one notch of angle delta, which drops the scroll
//     acceleration that macOS applies to fast wheel spins. The accelerated line count survives in the pixel delta,
//     which Qt computes by multiplying it with an estimated line height.
// INTEROP: Blink and WebKit count each accelerated line of a macOS mouse wheel as one wheel tick.
static constexpr double qt_macos_mouse_wheel_pixel_delta_per_line = 20;

static WheelDelta mouse_wheel_delta_with_macos_scroll_acceleration(QPoint angle_delta, QPoint qt_pixel_delta)
{
    auto notch = wheel_delta_from_angle_delta(angle_delta);
    // A slow click is accelerated to only a tenth of a line, so a click scrolls at least one line.
    auto accelerated_line_count = [](double notch_step, int qt_pixel_step) -> double {
        if (notch_step == 0)
            return 0;
        auto line_count = max(AK::abs(qt_pixel_step) / qt_macos_mouse_wheel_pixel_delta_per_line, 1.0);
        return notch_step < 0 ? -line_count : line_count;
    };
    QPointF line_counts { accelerated_line_count(notch.tick_120ths.x(), qt_pixel_delta.x()), accelerated_line_count(notch.tick_120ths.y(), qt_pixel_delta.y()) };
    return { line_counts * wheel_scroll_line_size, line_counts * wheel_tick_120ths_per_tick, Web::WheelDeltaPrecision::Discrete };
}
#endif

static bool is_running_on_wayland()
{
    static bool const is_wayland = QGuiApplication::platformName().startsWith(QStringLiteral("wayland"));
    return is_wayland;
}

bool wheel_event_scrolls_continuously(QWheelEvent const& wheel_event)
{
    if (wheel_event.phase() != Qt::NoScrollPhase)
        return true;
    // Qt on Wayland reports every pointer device as a touchpad, but marks touchpad and continuous scrolling as
    // synthesized by the system.
    if (is_running_on_wayland())
        return wheel_event.source() != Qt::MouseEventNotSynthesized;
    // Some platforms deliver touchpad scrolling without scroll phases, so fall back to the type of the device.
    auto const* pointing_device = wheel_event.pointingDevice();
    return pointing_device && pointing_device->type() == QInputDevice::DeviceType::TouchPad;
}

// Qt on Wayland gives touchpad scroll distances in axis units, at 1 pixel per unit. This scrolls too slowly, so we
// multiply the distance by this gain.
static constexpr double wayland_touchpad_scroll_gain = 4;

static QPointF wayland_touchpad_delta(QWheelEvent const& wheel_event)
{
    // NB: Qt rounds each pixel delta to whole units. After the gain, this causes visible jumps. For a touchpad, Qt's
    //     angle delta gives the same distance with 12 times more resolution.
    static constexpr double angle_delta_units_per_axis_unit = 12;
    auto angle_delta = -wheel_event.angleDelta();
    if (!angle_delta.isNull())
        return QPointF { angle_delta } * (wayland_touchpad_scroll_gain / angle_delta_units_per_axis_unit);
    return QPointF { -wheel_event.pixelDelta() } * wayland_touchpad_scroll_gain;
}

static WheelDelta wheel_delta_along_qt_axes(QWheelEvent const& wheel_event)
{
    // NB: A slow touchpad movement can have a pixel delta of zero. It is still precise input, not a wheel step.
    if (is_running_on_wayland() && wheel_event_scrolls_continuously(wheel_event))
        return precise_wheel_delta(wayland_touchpad_delta(wheel_event));

    auto pixel_delta = -wheel_event.pixelDelta();
    // NB: macOS can report a tiny pixel delta for mouse-wheel ticks. Use it only for continuous scrolling so physical
    //     wheels continue through the line-step conversion below.
    if (!pixel_delta.isNull() && wheel_event_scrolls_continuously(wheel_event))
        return precise_wheel_delta(pixel_delta);

    auto angle_delta = -wheel_event.angleDelta();
    if (!angle_delta.isNull()) {
#if defined(AK_OS_MACOS)
        return mouse_wheel_delta_with_macos_scroll_acceleration(angle_delta, wheel_event.pixelDelta());
#else
        return wheel_delta_from_angle_delta(angle_delta);
#endif
    }

    return precise_wheel_delta(pixel_delta);
}

WheelDelta wheel_delta_from_qt_event(QWheelEvent const& wheel_event)
{
    auto wheel_delta = wheel_delta_along_qt_axes(wheel_event);
#if !defined(AK_OS_MACOS)
#    if defined(AK_OS_WINDOWS)
    // FIXME: Qt makes a vertical wheel step horizontal while Alt is held, which a horizontal step of a tilting wheel
    //        can't be told apart from without the native message.
#    else
    // Qt swaps the axes of a wheel step while Alt is held, so swap them back: A page sees the wheel as it turned, along
    // with altKey.
    if (wheel_event.modifiers().testFlag(Qt::AltModifier)) {
        wheel_delta.delta = wheel_delta.delta.transposed();
        wheel_delta.tick_120ths = wheel_delta.tick_120ths.transposed();
    }
#    endif
    // macOS turns a vertical wheel sideways while Shift is held, before Qt sees it. Other platforms leave that to us.
    if (wheel_event.modifiers().testFlag(Qt::ShiftModifier) && wheel_delta.delta.x() == 0) {
        wheel_delta.delta = wheel_delta.delta.transposed();
        wheel_delta.tick_120ths = wheel_delta.tick_120ths.transposed();
    }
#endif
    return wheel_delta;
}

}
