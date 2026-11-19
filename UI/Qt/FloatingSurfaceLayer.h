/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/kmalloc.h>

#include <QImage>
#include <QObject>
#include <QPointer>
#include <QRegion>
#include <QWidget>

namespace Ladybird {

struct FloatingSurfaceVisual;

// Shows a surface that floats over the page, with the shadow it casts, in a layer of the window's composition tree
// above the page. Qt still lays the surface out and gives it input, as any other widget, but paints it only into the
// layer, since anything it painted into the window would lie under the page.
class FloatingSurfaceLayer final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    FloatingSurfaceLayer(QWidget& surface, QWidget* shadow, qreal corner_radius);
    virtual ~FloatingSurfaceLayer() override;

    // The layer that shows a surface or the shadow it casts, if any.
    static FloatingSurfaceLayer* of(QWidget&);

    // A surface fades in the layer, since Qt draws a widget that fades from what it last painted of it, and the layer
    // keeps Qt from painting it.
    void set_opacity(qreal);

    // A surface may cast its shadow only some of the time.
    void set_shadow(QWidget*);

    // The input over the corners that a rounded surface leaves empty goes through to what lies under them.
    void set_corner_radius(qreal);

    // Without layers, surfaces that float over the page paint into their windows, under anything presented over the
    // windows' content. Layers become unavailable for good once they fail too often.
    static bool are_available();
    static void on_unavailable(Function<void()>);

    static void update_scheduled_layers();

private:
    virtual bool eventFilter(QObject*, QEvent*) override;

    static void schedule_recovery();
    static void recover_layers();
    static void give_up_layers();
    bool create_visual();
    void forget_visual();
    bool is_shown_in_layer(QObject const&) const;
    void watch(QWidget&);
    void watch_ancestors();
    void update_mask();
    void schedule_update();
    void schedule_redraw();
    void add_damage(QWidget const&, QRegion const&);
    void update();
    bool draw(QRect pixels_to_draw, QPoint origin, qreal device_pixel_ratio);
    QWidget& extent() const;

    QPointer<QWidget> m_surface;
    QPointer<QWidget> m_shadow;
    FloatingSurfaceVisual* m_visual { nullptr };
    qreal m_opacity { 1.0 };
    qreal m_corner_radius { 0 };
    QImage m_image;
    QRegion m_damage;
    bool m_needs_redraw { true };
    bool m_update_is_scheduled { false };
    bool m_is_rendering { false };
};

}
