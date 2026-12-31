/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/kmalloc.h>

#include <QImage>
#include <QObject>
#include <QPoint>
#include <QPointF>
#include <QPointer>
#include <QVariantAnimation>

class QWidget;

namespace Ladybird {

class WebContentView;

// Follows the fingers on a touchpad where the platform does not track swipes itself. A gesture belongs to the page until
// the page answers that nothing could scroll that way, which takes a round trip through its process. The fingers move on
// meanwhile, so the swipe starts out with how far they went since they came down.
class SwipeTracker {
public:
    // How far the fingers scroll sideways to bring the indicator all the way in, in logical pixels.
    static constexpr double DISTANCE_TO_NAVIGATE = 320;

    enum class Recipient : u8 {
        Page,
        Swipe,
        Nobody,
    };
    Recipient route_wheel_event(Qt::ScrollPhase, QPointF delta);

    // The gesture of the last wheel event. No other gesture has the same number.
    u64 gesture() const { return m_gesture; }

    // Returns false if the fingers have lifted since, the gesture already went to a swipe or may no longer do so, or the
    // fingers have not gone mainly the way of the swipe so far.
    bool start_swipe(u64 gesture, bool goes_back);
    // The rest of the gesture then goes nowhere, rather than scroll the page all of a sudden. A gesture that still belongs
    // to the page stays with it, whatever the page answers.
    void cancel_swipe();

    bool is_swiping() const { return m_recipient == Recipient::Swipe; }
    bool goes_back() const { return m_goes_back; }
    // From 0 to 1, where the swipe navigates if the fingers lift.
    double progress() const { return m_goes_back ? m_progress_back : m_progress_forward; }

private:
    void start_gesture();
    void advance(QPointF delta);

    u64 m_gesture { 0 };
    bool m_fingers_are_down { false };
    bool m_may_become_swipe { false };
    Recipient m_recipient { Recipient::Page };
    QPointF m_distance;
    // Both are followed from the start of the gesture, as only the page's answer tells which way a swipe goes.
    double m_progress_back { 0 };
    double m_progress_forward { 0 };
    bool m_goes_back { false };
};

// The round arrow that comes in from the edge of the page as the fingers swipe.
class SwipeIndicator final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit SwipeIndicator(WebContentView&);
    virtual ~SwipeIndicator() override;

    void show(bool goes_back, qreal progress);
    // The activated indicator holds a moment once the swipe navigates, and then fades.
    void confirm();
    // An indicator let go of before it is activated goes back the way it came.
    void hide();
    void hide_at_once();

private:
    class Widget;

    qreal remaining() const;
    QPoint position() const;
    QImage render() const;
    void present();
    void remove_widget();

    WebContentView& m_view;

    bool m_is_shown { false };
    bool m_goes_back { false };
    bool m_is_activated { false };
    qreal m_progress { 0 };

    // From the chrome's colors at 0 to those colors inverted at 1.
    QVariantAnimation m_activation;
    // From 1 to 0 as the indicator leaves.
    QVariantAnimation m_exit;

    bool m_is_image_over_page { false };
    // Shows the indicator where the window system cannot stack an image above the page.
    QPointer<Widget> m_widget;
};

}
