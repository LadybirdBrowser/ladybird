/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/kmalloc.h>

#include <QColor>
#include <QEvent>
#include <QWidget>

namespace Ladybird {

bool is_input_meant_for_the_page(QEvent::Type);

// Covers the page of a view in one color, and takes the input meant for the page.
class PageCover final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    enum class Color : u8 {
        OfPanels,
        // That of the browser's own pages.
        OfPages,
    };
    explicit PageCover(QWidget* parent, Color = Color::OfPanels);

    void set_covers_page(bool);
    bool covers_page() const { return m_covers_page; }

    // The color that covers the page, or nothing once the page shows again.
    Function<void(Optional<QColor>)> on_cover_color_change;

protected:
    virtual bool event(QEvent*) override;
    virtual bool eventFilter(QObject*, QEvent*) override;
    virtual void paintEvent(QPaintEvent*) override;

private:
    QColor color() const;

    Color m_color { Color::OfPanels };
    bool m_covers_page { false };
};

}
