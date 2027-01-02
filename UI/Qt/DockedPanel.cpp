/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <QBoxLayout>
#include <QMouseEvent>
#include <QPainter>
#include <UI/Qt/DockedPanel.h>
#include <UI/Qt/Theme.h>

namespace Ladybird {

static constexpr int RESIZE_HANDLE_SIZE = 4;

namespace {

// The handle lies beside the page rather than over it, as the page can be presented above anything Qt paints.
class ResizeHandle final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ResizeHandle(QWidget* parent)
        : QWidget(parent)
    {
        setObjectName("LadybirdDockedPanelResizeHandle");
    }

    void set_page_edge(Qt::Edge edge)
    {
        m_page_edge = edge;
        auto is_vertical = first_is_one_of(edge, Qt::LeftEdge, Qt::RightEdge);
        setMinimumSize(0, 0);
        setMaximumSize(QWIDGETSIZE_MAX, QWIDGETSIZE_MAX);
        if (is_vertical)
            setFixedWidth(RESIZE_HANDLE_SIZE);
        else
            setFixedHeight(RESIZE_HANDLE_SIZE);
        setCursor(is_vertical ? Qt::SplitHCursor : Qt::SplitVCursor);
        update();
    }

    void set_is_dragged(bool is_dragged)
    {
        m_is_dragged = is_dragged;
        update();
    }

private:
    virtual bool event(QEvent* event) override
    {
        if (first_is_one_of(event->type(), QEvent::Enter, QEvent::Leave))
            update();
        return QWidget::event(event);
    }

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.fillRect(rect(), palette().window());
        if (m_is_dragged || underMouse()) {
            painter.fillRect(rect(), Theme::accent());
            return;
        }
        auto line = rect();
        switch (m_page_edge) {
        case Qt::LeftEdge:
            line.setWidth(1);
            break;
        case Qt::RightEdge:
            line.setLeft(line.right());
            break;
        case Qt::TopEdge:
            line.setHeight(1);
            break;
        case Qt::BottomEdge:
            line.setTop(line.bottom());
            break;
        }
        painter.fillRect(line, Theme::chrome(palette()).divider);
    }

    Qt::Edge m_page_edge { Qt::LeftEdge };
    bool m_is_dragged { false };
};

}

DockedPanel::DockedPanel(QWidget* parent, DockSide side, Sizes width, Sizes height)
    : QWidget(parent)
    , m_side(side)
    , m_width_limits(width)
    , m_height_limits(height)
{
    setAutoFillBackground(true);
    m_layout = new QBoxLayout(QBoxLayout::LeftToRight, this);
    m_layout->setContentsMargins(0, 0, 0, 0);
    m_layout->setSpacing(0);

    m_resize_handle = new ResizeHandle(this);
    m_resize_handle->installEventFilter(this);
    m_layout->addWidget(m_resize_handle);
    m_content = new QWidget(this);
    m_layout->addWidget(m_content, 1);

    set_side(side);
}

DockedPanel::~DockedPanel() = default;

void DockedPanel::set_side(DockSide side)
{
    m_side = side;
    m_resize_handle->show();
    auto& handle = static_cast<ResizeHandle&>(*m_resize_handle);
    switch (side) {
    case DockSide::Right:
        m_layout->setDirection(QBoxLayout::LeftToRight);
        handle.set_page_edge(Qt::LeftEdge);
        break;
    case DockSide::Left:
        m_layout->setDirection(QBoxLayout::RightToLeft);
        handle.set_page_edge(Qt::RightEdge);
        break;
    case DockSide::Bottom:
        m_layout->setDirection(QBoxLayout::TopToBottom);
        handle.set_page_edge(Qt::TopEdge);
        break;
    }

    // NB: With these, the layout shrinks the panel rather than keep the window from becoming small.
    setSizePolicy(takes_width() ? QSizePolicy::Fixed : QSizePolicy::Ignored, takes_width() ? QSizePolicy::Ignored : QSizePolicy::Fixed);
    setMinimumSize(takes_width() ? m_width_limits.minimum : 0, takes_width() ? 0 : m_height_limits.minimum);
    set_panel_size(sizes().by_default);
}

void DockedPanel::fill_window()
{
    m_resize_handle->hide();
    setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Ignored);
    setMinimumSize(0, 0);
}

int DockedPanel::panel_size() const
{
    return takes_width() ? width() : height();
}

void DockedPanel::set_panel_size(int size)
{
    m_wanted_size = size;
    apply_size(size);
}

void DockedPanel::update_panel_size()
{
    apply_size(m_wanted_size);
}

int DockedPanel::clamped_size(int size) const
{
    return clamp(size, sizes().minimum, max(sizes().minimum, maximum_panel_size()));
}

void DockedPanel::apply_size(int size)
{
    m_applied_size = clamped_size(size);
    resize(takes_width() ? m_applied_size : width(), takes_width() ? height() : m_applied_size);
    updateGeometry();
}

QSize DockedPanel::sizeHint() const
{
    return takes_width() ? QSize { m_applied_size, 0 } : QSize { 0, m_applied_size };
}

int DockedPanel::position_along_resize(QPoint global_position) const
{
    switch (m_side) {
    case DockSide::Right:
        return -global_position.x();
    case DockSide::Left:
        return global_position.x();
    case DockSide::Bottom:
        return -global_position.y();
    }
    VERIFY_NOT_REACHED();
}

bool DockedPanel::eventFilter(QObject* watched, QEvent* event)
{
    if (watched != m_resize_handle)
        return QWidget::eventFilter(watched, event);

    auto position = [&] { return position_along_resize(static_cast<QMouseEvent*>(event)->globalPosition().toPoint()); };
    auto is_left_button = [&] { return static_cast<QMouseEvent*>(event)->button() == Qt::LeftButton; };
    auto end_drag = [&] {
        m_drag.clear();
        static_cast<ResizeHandle&>(*m_resize_handle).set_is_dragged(false);
    };

    switch (event->type()) {
    case QEvent::MouseButtonPress:
        if (!is_left_button())
            break;
        m_drag = Drag { .start_position = position(), .start_size = panel_size() };
        static_cast<ResizeHandle&>(*m_resize_handle).set_is_dragged(true);
        return true;
    case QEvent::MouseMove:
        if (!m_drag.has_value())
            break;
        apply_size(m_drag->start_size + position() - m_drag->start_position);
        return true;
    case QEvent::MouseButtonRelease: {
        if (!m_drag.has_value() || !is_left_button())
            break;
        auto start_size = m_drag->start_size;
        end_drag();
        // NB: The page keeps some room, so the panel can be smaller than where the pointer went.
        if (parentWidget() && parentWidget()->layout())
            parentWidget()->layout()->activate();
        if (panel_size() == start_size) {
            apply_size(m_wanted_size);
            return true;
        }
        set_panel_size(panel_size());
        user_did_resize_to(m_wanted_size);
        return true;
    }
    case QEvent::MouseButtonDblClick:
        if (!is_left_button())
            break;
        set_panel_size(sizes().by_default);
        user_did_resize_to(m_wanted_size);
        return true;
    case QEvent::Hide:
        if (m_drag.has_value())
            end_drag();
        break;
    default:
        break;
    }
    return QWidget::eventFilter(watched, event);
}

}
