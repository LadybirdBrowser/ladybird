/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/SelectDropdown.h>
#include <UI/Qt/StringUtils.h>

#include <QAction>
#include <QApplication>
#include <QGuiApplication>
#include <QHeaderView>
#include <QKeyEvent>
#include <QListWidget>
#include <QMouseEvent>
#include <QPointer>
#include <QScreen>
#include <QScrollBar>
#include <QStyleOptionMenuItem>
#include <QStyledItemDelegate>
#include <QVariant>
#include <QWidgetAction>

namespace Ladybird {

static constexpr int OPTION_IS_CHECKED_ROLE = Qt::UserRole + 1;
static constexpr int OPTION_IS_SEPARATOR_ROLE = Qt::UserRole + 2;

// Paints the options of the scrollable list as the items of the menu that it is in, so that a long menu looks the same as
// one that is short enough not to need the list.
class SelectOptionDelegate final : public QStyledItemDelegate {
public:
    AK_ALLOC_WITH_KMALLOC;

    SelectOptionDelegate(QMenu const& menu, QObject* parent)
        : QStyledItemDelegate(parent)
        , m_menu(menu)
    {
    }

    virtual void paint(QPainter* painter, QStyleOptionViewItem const& option, QModelIndex const& index) const override
    {
        QStyleOptionMenuItem item;
        item.initFrom(&m_menu);
        item.rect = option.rect;
        item.font = option.font;
        item.fontMetrics = option.fontMetrics;
        item.state.setFlag(QStyle::State_Enabled, index.flags().testFlag(Qt::ItemIsEnabled));
        item.state.setFlag(QStyle::State_Selected, option.state.testFlag(QStyle::State_Selected));
        item.menuHasCheckableItems = true;
        item.menuRect = m_menu.rect();
        if (index.data(OPTION_IS_SEPARATOR_ROLE).toBool()) {
            item.menuItemType = QStyleOptionMenuItem::Separator;
        } else {
            item.menuItemType = QStyleOptionMenuItem::Normal;
            item.checkType = index.data(Qt::UserRole).isValid() ? QStyleOptionMenuItem::NonExclusive : QStyleOptionMenuItem::NotCheckable;
            item.checked = index.data(OPTION_IS_CHECKED_ROLE).toBool();
            auto label = index.data(Qt::DisplayRole).toString();
            item.text = escape_ampersands(option.fontMetrics.elidedText(label, Qt::ElideRight, ChromeStyle::menu_item_text_rect(item).width()));
        }
        m_menu.style()->drawControl(QStyle::CE_MenuItem, &item, painter, &m_menu);
    }

private:
    QMenu const& m_menu;
};

class SelectOptionList final : public QListWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    // The search goes on across a refresh, which replaces the list.
    SelectOptionList(QMenu const& menu, Web::HTML::SelectTypeAhead& type_ahead)
        : m_type_ahead(type_ahead)
    {
        setItemDelegate(new SelectOptionDelegate(menu, this));
        setStyleSheet(ChromeStyle::menu_list_style_sheet());

        // As in a menu, the highlight follows the pointer.
        setMouseTracking(true);
        connect(this, &QListWidget::itemEntered, this, [this](QListWidgetItem* item) {
            if (item->flags().testFlag(Qt::ItemIsEnabled))
                setCurrentItem(item);
        });
    }

protected:
    void keyboardSearch(QString const& text) override
    {
        Optional<size_t> current;
        if (currentRow() >= 0)
            current = currentRow();
        auto match = m_type_ahead.find(utf16_string_from_qstring(text), count(), current, [&](size_t row) {
            auto* candidate = item(row);
            if (!candidate->flags().testFlag(Qt::ItemIsEnabled) || !candidate->data(Qt::UserRole).isValid())
                return Utf16String {};
            return utf16_string_from_qstring(candidate->text());
        });
        if (match.has_value())
            setCurrentRow(static_cast<int>(*match));
    }

    void keyPressEvent(QKeyEvent* event) override
    {
        if (event->key() == Qt::Key_Enter || event->key() == Qt::Key_Return) {
            emit itemActivated(currentItem());
            event->accept();
            return;
        }
        QListWidget::keyPressEvent(event);
    }

private:
    Web::HTML::SelectTypeAhead& m_type_ahead;
};

SelectDropdown::SelectDropdown(QWidget* parent)
    : QMenu("Select Dropdown", parent)
{
    setObjectName("LadybirdSelectDropdown");
}

void SelectDropdown::keyPressEvent(QKeyEvent* event)
{
    auto text = event->text();
    if (text.isEmpty() || !QChar::isPrint(text.toUcs4().value(0)) || (event->key() == Qt::Key_Space && !m_type_ahead.is_searching()) || event->modifiers() & (Qt::ControlModifier | Qt::AltModifier | Qt::MetaModifier)) {
        QMenu::keyPressEvent(event);
        return;
    }

    auto const items = actions();
    Optional<size_t> current;
    for (qsizetype i = 0; i < items.size(); ++i) {
        if (activeAction() ? items[i] == activeAction() : items[i]->isChecked()) {
            current = static_cast<size_t>(i);
            break;
        }
    }
    auto match = m_type_ahead.find(utf16_string_from_qstring(text), items.size(), current, [&](size_t index) {
        auto* action = items[index];
        if (!action->isEnabled() || !action->data().isValid())
            return Utf16String {};
        return utf16_string_from_qstring(unescape_ampersands(action->text()));
    });
    if (match.has_value())
        setActiveAction(items[*match]);
    event->accept();
}

void SelectDropdown::open(u64 request_id, QRect const& anchor, float item_font_size, Vector<Web::HTML::SelectItem> const& items)
{
    // A request while the menu shows comes from script changing the select's options, so the menu shows them in
    // place, and the event loop of the open() that showed it goes on.
    if (isVisible()) {
        m_request_id = request_id;
        move(prepare_menu(anchor, item_font_size, items));
        return;
    }

    // NB: A menu that close_without_reporting() took down leaves the event loop of the open() that showed it only after
    //     the events queued with the close have run, so an open request among them waits for that open() to return.
    if (m_in_event_loop) {
        m_pending_open = PendingOpen { request_id, anchor, item_font_size, items };
        return;
    }

    m_request_id = request_id;
    m_suppress_close_report = false;
    m_type_ahead = {};
    m_chosen_item_id = {};
    auto position = prepare_menu(anchor, item_font_size, items);

    // NB: The menu's event loop can delete the dropdown, along with the view it reports to.
    QPointer self { this };
    m_in_event_loop = true;
    auto* action = exec(position);
    if (!self)
        return;
    m_in_event_loop = false;

    // A highlighted action alone does not indicate a choice: Escape and an outside click also dismiss the menu.
    auto chosen_item_id = exchange(m_chosen_item_id, {});
    if (action && action->data().isValid())
        chosen_item_id = action->data().toUInt();
    qDeleteAll(exchange(m_retired_actions, {}));

    auto pending_open = exchange(m_pending_open, {});
    if (!exchange(m_suppress_close_report, false) && on_closed) {
        on_closed(m_request_id, chosen_item_id);
        if (!self)
            return;
    }
    if (pending_open.has_value())
        open(pending_open->request_id, pending_open->anchor, pending_open->item_font_size, pending_open->items);
}

// A closing menu flashes the action the user chose, and runs the event loop while it holds that action, so a refresh
// then mustn't delete the actions it replaces: They stay alive until the menu has closed.
void SelectDropdown::retire_actions()
{
    for (auto* action : actions()) {
        removeAction(action);
        m_retired_actions.append(action);
    }
}

QPoint SelectDropdown::prepare_menu(QRect const& anchor, float item_font_size, Vector<Web::HTML::SelectItem> const& items)
{
    auto* screen = QGuiApplication::screenAt(anchor.center());
    auto available = (screen ? screen : this->screen())->availableGeometry();
    if (auto* parent = parentWidget(); parent && parent->isVisible()) {
        auto bounds = available.intersected(parent->window()->geometry());
        if (bounds.intersects(anchor))
            available = bounds;
    }

    auto space_above = anchor.top() - available.top();
    auto space_below = available.bottom() - anchor.bottom();
    auto maximum_height = qMax(space_above, space_below);
    populate(qMin(anchor.width(), available.width()), { available.width(), maximum_height }, item_font_size, items);

    auto size = sizeHint();
    auto x = anchor.left();
    auto y = size.height() <= space_below ? anchor.bottom() + 1 : anchor.top() - size.height();
    return {
        qMax(available.left(), qMin(x, available.right() + 1 - size.width())),
        qMax(available.top(), qMin(y, available.bottom() + 1 - size.height())),
    };
}

void SelectDropdown::populate(int minimum_width, QSize maximum_size, float item_font_size, Vector<Web::HTML::SelectItem> const& items)
{
    // The options take the select's font size in pixels, as a point size grows with the screen's DPI on some platforms.
    auto menu_font = font();
    menu_font.setPixelSize(qMax(1, qRound(item_font_size)));
    setFont(menu_font);

    auto const refreshing = isVisible();

    // The item highlighted when the options of the showing menu change stays highlighted, if it's still there.
    Optional<uint> highlighted_item_id;
    if (refreshing) {
        if (auto* action = activeAction(); action && action->data().isValid())
            highlighted_item_id = action->data().toUInt();
        else if (auto* list = findChild<QListWidget*>(); list && list->currentItem() && list->currentItem()->data(Qt::UserRole).isValid())
            highlighted_item_id = list->currentItem()->data(Qt::UserRole).toUInt();
    }

    // A showing menu lays itself out again for every action added or removed, so a refresh builds the actions in a
    // hidden menu, and only the rows that end up showing move into this one.
    QMenu staging;
    staging.setObjectName(objectName());
    staging.setFont(font());
    auto& builder = refreshing ? staging : static_cast<QMenu&>(*this);
    if (!refreshing)
        clear();
    builder.setMinimumWidth(minimum_width);
    setMinimumWidth(minimum_width);

    auto add_menu_item = [&builder](Web::HTML::SelectItemOption const& item_option, bool in_option_group) {
        auto label = in_option_group ? qformatted("    {}", item_option.label) : qstring_from_utf16_string(item_option.label);

        QAction* action = new QAction(escape_ampersands(label), &builder);
        action->setCheckable(true);
        action->setChecked(item_option.selected);
        action->setDisabled(item_option.disabled);
        action->setData(QVariant(static_cast<uint>(item_option.id)));
        builder.addAction(action);
    };

    for (auto const& item : items) {
        if (item.has<Web::HTML::SelectItemOptionGroup>()) {
            auto const& item_option_group = item.get<Web::HTML::SelectItemOptionGroup>();
            QAction* subtitle = new QAction(escape_ampersands(qstring_from_utf16_string(item_option_group.label)), &builder);
            subtitle->setDisabled(true);
            builder.addAction(subtitle);

            for (auto const& item_option : item_option_group.items)
                add_menu_item(item_option, true);
        }

        if (item.has<Web::HTML::SelectItemOption>())
            add_menu_item(item.get<Web::HTML::SelectItemOption>(), false);

        if (item.has<Web::HTML::SelectItemSeparator>())
            builder.addSeparator();
    }

    constexpr int maximum_visible_rows = 20;
    auto const menu_actions = builder.actions();
    auto menu_size = builder.sizeHint();
    auto scrollable = !menu_actions.isEmpty() && (menu_actions.size() > maximum_visible_rows || menu_size.height() > maximum_size.height() || menu_size.width() > maximum_size.width());
    if (refreshing && !scrollable) {
        retire_actions();
        for (auto* action : menu_actions) {
            action->setParent(this);
            addAction(action);
        }
    }
    if (scrollable) {
        auto* list = new SelectOptionList(*this, m_type_ahead);
        list->setFont(font());
        list->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        list->setSelectionMode(QAbstractItemView::SingleSelection);
        int row_height = 1;
        for (auto* action : menu_actions) {
            auto label = unescape_ampersands(action->text());
            auto* item = new QListWidgetItem(label, list);
            item->setToolTip(label);
            item->setData(Qt::UserRole, action->data());
            auto size = builder.actionGeometry(action).size();
            item->setSizeHint(size);
            row_height = qMax(row_height, size.height());
            if (action->isChecked()) {
                item->setData(OPTION_IS_CHECKED_ROLE, true);
                if (!highlighted_item_id.has_value())
                    list->setCurrentItem(item);
            }
            if (highlighted_item_id.has_value() && action->data().isValid() && action->data().toUInt() == *highlighted_item_id)
                list->setCurrentItem(item);
            if (action->isSeparator())
                item->setData(OPTION_IS_SEPARATOR_ROLE, true);
            if (!action->isEnabled() || action->isSeparator())
                item->setFlags(Qt::NoItemFlags);
        }
        builder.clear();
        if (refreshing)
            retire_actions();
        int const width = qMax(minimum_width, list->sizeHintForColumn(0) + list->verticalScrollBar()->sizeHint().width());
        auto panel_width = style()->pixelMetric(QStyle::PM_MenuPanelWidth, nullptr, this);
        auto horizontal_margin = panel_width + style()->pixelMetric(QStyle::PM_MenuHMargin, nullptr, this);
        auto vertical_margin = panel_width + style()->pixelMetric(QStyle::PM_MenuVMargin, nullptr, this);
        auto available = maximum_size - QSize(2 * horizontal_margin, 2 * vertical_margin);
        auto height = qMax(1, available.height());
        if (height < row_height)
            list->setVerticalScrollMode(QAbstractItemView::ScrollPerPixel);
        else
            height = qMin(height / row_height, qMin(maximum_visible_rows, list->count())) * row_height;
        list->setFixedSize(qMax(1, qMin(width, available.width())), height);
        auto* list_action = new QWidgetAction(this);
        list_action->setDefaultWidget(list);
        addAction(list_action);
        auto choose = [this](QListWidgetItem* item) {
            if (item && item->flags().testFlag(Qt::ItemIsEnabled) && item->data(Qt::UserRole).isValid()) {
                m_chosen_item_id = item->data(Qt::UserRole).toUInt();
                close();
            }
        };
        connect(list, &QListWidget::itemClicked, list, choose);
        connect(list, &QListWidget::itemActivated, list, choose);
        list->setFocus();
        return;
    }

    if (highlighted_item_id.has_value()) {
        for (auto* action : menu_actions) {
            if (action->data().isValid() && action->data().toUInt() == *highlighted_item_id) {
                setActiveAction(action);
                break;
            }
        }
    }
}

void SelectDropdown::close_without_reporting()
{
    m_pending_open.clear();
    if (!isVisible())
        return;
    m_suppress_close_report = true;
    close();
}

DataListPopup::DataListPopup(QWidget* parent)
    : QTreeWidget(parent)
{
    setWindowFlags(Qt::ToolTip | Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus);
    setAttribute(Qt::WA_ShowWithoutActivating);
    setFocusPolicy(Qt::NoFocus);
    setRootIsDecorated(false);
    setUniformRowHeights(true);
    setColumnCount(2);
    setHeaderHidden(true);
    setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    header()->setMinimumSectionSize(0);
    connect(this, &QTreeWidget::itemClicked, this, [this](QTreeWidgetItem* item) {
        dismiss(item->data(0, Qt::UserRole).toUInt());
    });
}

void DataListPopup::open(u64 request_id, QRect const& input, Vector<Web::HTML::SelectItem> const& items)
{
    if (m_request_id == request_id && !isVisible())
        return;
    m_request_id = request_id;
    auto* view = parentWidget();
    auto* screen = QGuiApplication::screenAt(input.center());
    auto available = (screen ? screen : this->screen())->availableGeometry();
    auto space_above = input.top() - available.top();
    auto space_below = available.bottom() - input.bottom();
    auto maximum_height = min(available.height(), max(space_above, space_below));
    if (maximum_height <= 0 || !view->isVisible() || !view->window()->isActiveWindow() || !view->hasFocus()) {
        close_without_reporting();
        if (on_closed)
            on_closed(request_id, {});
        return;
    }

    clear();
    QTreeWidgetItem* highlighted = nullptr;
    int value_width = 0;
    int label_width = 0;
    auto metrics = fontMetrics();
    for (auto const& item : items) {
        if (!item.has<Web::HTML::DataListSuggestion>())
            continue;
        auto const& suggestion = item.get<Web::HTML::DataListSuggestion>();
        auto value = qstring_from_utf16_string(suggestion.value);
        auto label = qstring_from_utf16_string(suggestion.label);
        auto* row = new QTreeWidgetItem(this, { value, label });
        row->setData(0, Qt::UserRole, suggestion.id);
        row->setForeground(1, palette().brush(QPalette::PlaceholderText));
        row->setSizeHint(0, { 0, metrics.height() + 8 });
        if (suggestion.highlighted)
            highlighted = row;
        value_width = max(value_width, metrics.horizontalAdvance(value) + 16);
        if (!label.isEmpty())
            label_width = max(label_width, metrics.horizontalAdvance(label) + 16);
    }

    auto width = min(available.width(), max(input.width(), value_width + label_width + verticalScrollBar()->sizeHint().width() + 2 * frameWidth()));
    auto height = min(maximum_height, min(8, topLevelItemCount()) * (metrics.height() + 8) + 2 * frameWidth());
    auto x = clamp(input.left(), available.left(), available.right() + 1 - width);
    auto y = height <= space_below ? input.bottom() + 1 : input.top() - height;
    setGeometry(x, clamp(y, available.top(), available.bottom() + 1 - height), width, height);
    setColumnWidth(0, label_width ? min(value_width, width * 2 / 3) : width);
    if (!isVisible()) {
        qApp->installEventFilter(this);
        show();
    }
    if (highlighted) {
        highlighted->setSelected(true);
        scrollToItem(highlighted);
    }
}

void DataListPopup::close_without_reporting()
{
    qApp->removeEventFilter(this);
    hide();
}

void DataListPopup::dismiss(Optional<u32> choice)
{
    if (!isVisible())
        return;
    close_without_reporting();
    if (on_closed)
        on_closed(*m_request_id, choice);
}

bool DataListPopup::eventFilter(QObject* watched, QEvent* event)
{
    if (event->type() == QEvent::MouseButtonPress && !geometry().contains(static_cast<QMouseEvent*>(event)->globalPosition().toPoint()))
        dismiss();
    return QTreeWidget::eventFilter(watched, event);
}

}
