/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWebView/Settings.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/SelectDropdown.h>
#include <UI/Qt/Theme.h>

#include <QApplication>
#include <QFontMetrics>
#include <QImage>
#include <QKeyEvent>
#include <QListWidget>
#include <QMouseEvent>
#include <QPointer>
#include <QScreen>
#include <QScrollBar>
#include <QTimer>
#include <QWidget>

namespace {

struct Report {
    int calls { 0 };
    u64 request_id { 0 };
    Optional<u32> selected_item_id;
};

void record_reports(auto& dropdown, Report& report)
{
    dropdown.on_closed = [&report](u64 request_id, Optional<u32> const& selected_item_id) {
        ++report.calls;
        report.request_id = request_id;
        report.selected_item_id = selected_item_id;
    };
}

Vector<Web::HTML::SelectItem> three_options()
{
    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Alpha"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 2, .label = "Bravo"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 3, .label = "Charlie"_utf16 });
    return items;
}

void send_key(QWidget& widget, int key)
{
    QKeyEvent press { QEvent::KeyPress, key, Qt::NoModifier };
    QApplication::sendEvent(&widget, &press);
    QKeyEvent release { QEvent::KeyRelease, key, Qt::NoModifier };
    QApplication::sendEvent(&widget, &release);
}

// open() runs the menu's own event loop until the menu closes, so the interaction is queued before the call and runs
// from inside that loop.
template<typename Interaction>
void open_and_interact(Ladybird::SelectDropdown& dropdown, Vector<Web::HTML::SelectItem> const& items, QRect anchor, Interaction interaction, float font_size = 13)
{
    bool interacted = false;
    QTimer::singleShot(0, &dropdown, [&] {
        interacted = true;
        EXPECT(dropdown.isVisible());
        interaction();
    });
    dropdown.open(1, anchor, font_size, items);
    EXPECT(interacted);
    EXPECT(!dropdown.isVisible());
}

template<typename Interaction>
void open_and_interact(Ladybird::SelectDropdown& dropdown, Vector<Web::HTML::SelectItem> const& items, Interaction interaction)
{
    open_and_interact(dropdown, items, QRect { 10, 10, 100, 20 }, interaction);
}

}

TEST_CASE(dropdown_opens_against_the_select_inside_the_window)
{
    QWidget window;
    window.setGeometry(100, 100, 500, 400);
    window.show();
    Ladybird::SelectDropdown dropdown(&window);
    auto bounds = window.geometry();
    QRect anchor(bounds.left() + 30, bounds.top() + 10, 150, 32);
    open_and_interact(dropdown, three_options(), anchor, [&] {
        EXPECT_EQ(dropdown.y(), anchor.bottom() + 1);
        EXPECT_EQ(dropdown.x(), anchor.left());
        dropdown.close();
    });

    anchor.moveBottomRight(bounds.bottomRight() - QPoint(10, 10));
    open_and_interact(dropdown, three_options(), anchor, [&] {
        EXPECT_EQ(dropdown.geometry().bottom(), anchor.top() - 1);
        EXPECT(bounds.contains(dropdown.geometry()));
        dropdown.close();
    });

    anchor.moveCenter(bounds.center());
    for (auto count : { 20u, 250u }) {
        Vector<Web::HTML::SelectItem> options;
        for (u32 id = 1; id <= count; ++id)
            options.append(Web::HTML::SelectItemOption { .id = id, .label = Utf16String::formatted("Country {}", id) });
        open_and_interact(dropdown, options, anchor, [&] {
            EXPECT(bounds.contains(dropdown.geometry()));
            EXPECT(!dropdown.geometry().intersects(anchor));
            EXPECT(dropdown.findChild<QListWidget*>());
            dropdown.open(1, anchor, 13, three_options());
            EXPECT_EQ(dropdown.y(), anchor.bottom() + 1);
            dropdown.close();
        });
    }
}

TEST_CASE(dropdown_stays_clear_of_the_select_when_only_part_of_a_row_fits)
{
    QWidget window;
    window.setGeometry(100, 100, 500, 120);
    window.show();
    Ladybird::SelectDropdown dropdown(&window);
    auto bounds = window.geometry();
    for (auto offset : { 10, 40 }) {
        QRect anchor(bounds.left() + 10, bounds.top() + offset, 200, 70);
        auto check_partial_row = [&] {
            EXPECT(bounds.contains(dropdown.geometry()));
            EXPECT(!dropdown.geometry().intersects(anchor));
            auto* list = dropdown.findChild<QListWidget*>();
            EXPECT(list);
            if (list) {
                EXPECT(list->height() > 0);
                EXPECT(list->height() < list->sizeHintForRow(0));
                list->verticalScrollBar()->setValue(1);
                EXPECT_EQ(list->visualItemRect(list->item(0)).top(), -1);
            }
            dropdown.close();
        };
        open_and_interact(dropdown, three_options(), anchor, check_partial_row, 64);
    }
}

TEST_CASE(narrow_dropdown_exposes_the_full_option_labels_as_tooltips)
{
    QWidget window;
    window.setGeometry(100, 100, 260, 400);
    window.show();
    Ladybird::SelectDropdown dropdown(&window);
    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Passenger service across the mountain pass & valley, platform A"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 2, .label = "Passenger service across the mountain pass & valley, platform B"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 3, .label = "<b>Platform A</b>"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 4, .label = "<i>Bus &amp; rail</i>  & ferry"_utf16 });

    open_and_interact(dropdown, items, QRect(window.geometry().topLeft() + QPoint(10, 10), QSize(100, 20)), [&] {
        EXPECT(window.geometry().contains(dropdown.geometry()));
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list) {
            FAIL("Expected a scrollable option list");
            dropdown.close();
            return;
        }
        EXPECT_EQ(list->item(0)->toolTip(), "Passenger service across the mountain pass & valley, platform A");
        EXPECT_EQ(list->item(1)->toolTip(), "Passenger service across the mountain pass & valley, platform B");
        EXPECT_EQ(list->item(2)->toolTip(), "<b>Platform A</b>");
        EXPECT_EQ(list->item(3)->toolTip(), "<i>Bus &amp; rail</i>  & ferry");
        dropdown.close();
    });
}

TEST_CASE(escape_with_an_item_highlighted_reports_no_choice)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    open_and_interact(dropdown, three_options(), [&] {
        send_key(dropdown, Qt::Key_Down);
        EXPECT(dropdown.activeAction());
        send_key(dropdown, Qt::Key_Escape);
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}

TEST_CASE(escape_with_nothing_highlighted_reports_no_choice)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    open_and_interact(dropdown, three_options(), [&] {
        EXPECT(!dropdown.activeAction());
        send_key(dropdown, Qt::Key_Escape);
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}

TEST_CASE(hiding_the_menu_with_an_item_highlighted_reports_no_choice)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    // The window deactivating is one of the ways a menu goes away from the outside; hide() stands in for all of them.
    open_and_interact(dropdown, three_options(), [&] {
        dropdown.setActiveAction(dropdown.actions()[1]);
        dropdown.hide();
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}

TEST_CASE(choosing_an_item_reports_its_id)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    open_and_interact(dropdown, three_options(), [&] {
        dropdown.setActiveAction(dropdown.actions()[2]);
        send_key(dropdown, Qt::Key_Return);
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT(report.selected_item_id.has_value());
    EXPECT_EQ(report.selected_item_id.value(), 3u);
}

TEST_CASE(choosing_an_item_inside_a_group_reports_its_id)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Top"_utf16 });
    items.append(Web::HTML::SelectItemSeparator {});
    Vector<Web::HTML::SelectItemOption> grouped_options;
    grouped_options.append(Web::HTML::SelectItemOption { .id = 2, .label = "First"_utf16 });
    grouped_options.append(Web::HTML::SelectItemOption { .id = 3, .label = "Second"_utf16 });
    items.append(Web::HTML::SelectItemOptionGroup { .label = "Group"_utf16, .items = move(grouped_options) });

    open_and_interact(dropdown, items, [&] {
        // The menu holds: Top, a separator, the group's disabled title, First, Second.
        auto actions = dropdown.actions();
        EXPECT(actions.size() == 5);
        dropdown.setActiveAction(actions[4]);
        send_key(dropdown, Qt::Key_Return);
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT(report.selected_item_id.has_value());
    EXPECT_EQ(report.selected_item_id.value(), 3u);
}

TEST_CASE(closing_without_reporting_reports_nothing)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    open_and_interact(dropdown, three_options(), [&] {
        dropdown.setActiveAction(dropdown.actions()[0]);
        dropdown.close_without_reporting();
    });
    EXPECT_EQ(report.calls, 0);

    // The next menu reports again as normal.
    open_and_interact(dropdown, three_options(), [&] {
        send_key(dropdown, Qt::Key_Escape);
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}

TEST_CASE(an_open_that_follows_a_close_waits_for_the_closed_menu_to_return)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    bool reopened = false;
    QObject::connect(
        &dropdown, &QMenu::aboutToShow, &dropdown, [&] {
            QObject::connect(
                &dropdown, &QMenu::aboutToShow, &dropdown, [&] {
                    QTimer::singleShot(0, &dropdown, [&] {
                        reopened = true;
                        dropdown.setActiveAction(dropdown.actions()[2]);
                        send_key(dropdown, Qt::Key_Return);
                    });
                },
                Qt::SingleShotConnection);
        },
        Qt::SingleShotConnection);

    open_and_interact(dropdown, three_options(), [&] {
        dropdown.close_without_reporting();
        dropdown.open(2, QRect { 10, 10, 100, 20 }, 13, three_options());
        EXPECT_EQ(report.calls, 0);
    });
    EXPECT(reopened);
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.request_id, 2u);
    EXPECT(report.selected_item_id.has_value());
    EXPECT_EQ(report.selected_item_id.value(), 3u);
}

TEST_CASE(deleting_the_dropdown_while_it_is_open_reports_nothing)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    auto* dropdown = new Ladybird::SelectDropdown(&web_view);
    QPointer guard { dropdown };
    Report report;
    record_reports(*dropdown, report);

    // A deferred deletion requested from inside the menu's event loop runs in that loop, as when a tab closes.
    QTimer::singleShot(0, dropdown, [&] {
        dropdown->setActiveAction(dropdown->actions()[1]);
        dropdown->deleteLater();
    });
    dropdown->open(1, QRect { 10, 10, 100, 20 }, 13, three_options());

    EXPECT(guard.isNull());
    EXPECT_EQ(report.calls, 0);
}

TEST_CASE(long_dropdown_limits_its_height_and_keeps_the_last_option_reachable)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    int maximum_height = 0;
    open_and_interact(dropdown, three_options(), [&] {
        int row_height = dropdown.actionGeometry(dropdown.actions().first()).height();
        maximum_height = dropdown.height() + 17 * row_height;
        dropdown.close();
    });
    report = {};
    for (auto count : { 25u, 250u }) {
        Vector<Web::HTML::SelectItem> items;
        for (u32 id = 1; id <= count; ++id)
            items.append(Web::HTML::SelectItemOption { .id = id, .label = Utf16String::formatted("Option {}", id) });

        open_and_interact(dropdown, items, [&] {
            EXPECT(dropdown.height() <= maximum_height);
            auto* target = QApplication::focusWidget();
            if (!target || !dropdown.isAncestorOf(target))
                target = &dropdown;
            send_key(*target, Qt::Key_End);
            if (auto* view = dropdown.findChild<QListWidget*>())
                EXPECT(view->viewport()->rect().contains(view->visualItemRect(view->currentItem()).center()));
            send_key(*target, Qt::Key_Return);
            if (dropdown.isVisible())
                dropdown.close();
        });
        EXPECT(report.selected_item_id == count);
    }
    EXPECT_EQ(report.calls, 2);
}

TEST_CASE(clicking_the_last_option_after_scrolling_a_long_dropdown)
{
    QWidget parent;
    Ladybird::SelectDropdown dropdown(&parent);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    for (u32 id = 1; id <= 250; ++id)
        items.append(Web::HTML::SelectItemOption { .id = id, .selected = id == 1, .label = Utf16String::formatted("Country {}", id) });

    open_and_interact(dropdown, items, [&] {
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list) {
            FAIL("Expected a scrollable option list");
            dropdown.close();
            return;
        }
        auto* scrollbar = list->verticalScrollBar();
        EXPECT(scrollbar->maximum() > 0);
        scrollbar->setValue(scrollbar->maximum());
        auto* viewport = list->viewport();
        auto rect = list->visualItemRect(list->item(249));
        EXPECT(rect.top() >= 0);
        EXPECT(rect.bottom() < viewport->height());
        auto position = rect.center();
        QMouseEvent press(QEvent::MouseButtonPress, position, viewport->mapToGlobal(position), Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
        QMouseEvent release(QEvent::MouseButtonRelease, position, viewport->mapToGlobal(position), Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
        QApplication::sendEvent(viewport, &press);
        QApplication::sendEvent(viewport, &release);
        if (dropdown.isVisible())
            dropdown.close();
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.selected_item_id, 250u);
}

TEST_CASE(canceling_a_long_dropdown_preserves_the_selected_option_and_reports_no_choice)
{
    QWidget web_view;
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    for (u32 id = 0; id < 40; ++id)
        items.append(Web::HTML::SelectItemOption { .id = id, .selected = id == 39, .label = Utf16String::formatted("Option {}", id) });

    open_and_interact(dropdown, items, [&] {
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list) {
            FAIL("Expected a scrollable option list");
            dropdown.close();
            return;
        }
        EXPECT_EQ(list->currentRow(), 39);
        EXPECT(list->viewport()->rect().contains(list->visualItemRect(list->currentItem()).center()));
        send_key(*list, Qt::Key_Escape);
        EXPECT(!dropdown.isVisible());
        if (dropdown.isVisible())
            dropdown.close();
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}

TEST_CASE(labels_show_their_ampersands)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);

    Vector<Web::HTML::SelectItemOption> grouped_options;
    grouped_options.append(Web::HTML::SelectItemOption { .id = 2, .label = "A&B"_utf16 });
    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .label = "Tom & Jerry"_utf16 });
    items.append(Web::HTML::SelectItemOptionGroup { .label = "Q&A"_utf16, .items = move(grouped_options) });
    items.append(Web::HTML::SelectItemOption { .id = 3, .label = "&A&&B&"_utf16 });

    open_and_interact(dropdown, items, [&] {
        // A menu shows a doubled ampersand as one.
        auto actions = dropdown.actions();
        EXPECT_EQ(actions[0]->text(), "Tom && Jerry");
        EXPECT_EQ(actions[1]->text(), "Q&&A");
        EXPECT_EQ(actions[2]->text(), "    A&&B");
        EXPECT_EQ(actions[3]->text(), "&&A&&&&B&&");
        dropdown.close();
    });

    for (u32 id = 4; id <= 25; ++id)
        items.append(Web::HTML::SelectItemOption { .id = id, .label = Utf16String::formatted("Option {}", id) });
    open_and_interact(dropdown, items, [&] {
        auto* list = dropdown.findChild<QListWidget*>();
        VERIFY(list);
        EXPECT_EQ(list->item(0)->text(), "Tom & Jerry");
        EXPECT_EQ(list->item(1)->text(), "Q&A");
        EXPECT_EQ(list->item(2)->text(), "    A&B");
        EXPECT_EQ(list->item(3)->text(), "&A&&B&");
        dropdown.close();
    });
}

TEST_CASE(typing_a_prefix_highlights_the_matching_option_until_enter)
{
    QWidget parent;
    Ladybird::SelectDropdown dropdown(&parent);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Arabic"_utf16 });
    Vector<Web::HTML::SelectItemOption> grouped_options;
    grouped_options.append(Web::HTML::SelectItemOption { .id = 2, .disabled = true, .label = "Fiction"_utf16 });
    grouped_options.append(Web::HTML::SelectItemOption { .id = 3, .label = "French"_utf16 });
    grouped_options.append(Web::HTML::SelectItemOption { .id = 4, .label = "Finnish"_utf16 });
    items.append(Web::HTML::SelectItemOptionGroup { .label = "F"_utf16, .items = move(grouped_options) });

    for (bool scrollable : { false, true }) {
        if (scrollable) {
            for (u32 id = 5; id <= 25; ++id)
                items.append(Web::HTML::SelectItemOption { .id = id, .label = Utf16String::formatted("Option {}", id) });
        }
        report = {};
        open_and_interact(dropdown, items, [&] {
            auto* list = dropdown.findChild<QListWidget*>();
            EXPECT_EQ(list != nullptr, scrollable);
            QWidget& target = list ? static_cast<QWidget&>(*list) : dropdown;
            QKeyEvent f { QEvent::KeyPress, Qt::Key_F, Qt::NoModifier, "f" };
            QKeyEvent i { QEvent::KeyPress, Qt::Key_I, Qt::NoModifier, "i" };
            QApplication::sendEvent(&target, &f);
            QApplication::sendEvent(&target, &i);
            EXPECT_EQ(report.calls, 0);
            send_key(target, Qt::Key_Return);
            if (dropdown.isVisible())
                dropdown.close();
        });
        EXPECT_EQ(report.calls, 1);
        EXPECT_EQ(report.selected_item_id.value_or(0), 4u);
    }
}

TEST_CASE(a_space_typed_during_a_search_extends_it)
{
    QWidget parent;
    Ladybird::SelectDropdown dropdown(&parent);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Arabic"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 2, .label = "New Zealand"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 3, .label = "New York"_utf16 });

    open_and_interact(dropdown, items, [&] {
        for (auto [key, text] : { std::pair { Qt::Key_N, "n" }, { Qt::Key_E, "e" }, { Qt::Key_W, "w" }, { Qt::Key_Space, " " }, { Qt::Key_Y, "y" } }) {
            QKeyEvent press { QEvent::KeyPress, key, Qt::NoModifier, QString::fromLatin1(text) };
            QApplication::sendEvent(&dropdown, &press);
        }
        EXPECT_EQ(report.calls, 0);
        send_key(dropdown, Qt::Key_Return);
        if (dropdown.isVisible())
            dropdown.close();
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.selected_item_id.value_or(0), 3u);
}

TEST_CASE(a_search_continues_past_an_ampersand)
{
    QWidget parent;
    Ladybird::SelectDropdown dropdown(&parent);
    Report report;
    record_reports(dropdown, report);

    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Arabic"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 2, .label = "Q&A"_utf16 });
    items.append(Web::HTML::SelectItemOption { .id = 3, .label = "Q&B"_utf16 });

    open_and_interact(dropdown, items, [&] {
        for (auto [key, text] : { std::pair { Qt::Key_Q, "q" }, { Qt::Key_Ampersand, "&" }, { Qt::Key_B, "b" } }) {
            QKeyEvent press { QEvent::KeyPress, key, Qt::NoModifier, QString::fromLatin1(text) };
            QApplication::sendEvent(&dropdown, &press);
        }
        send_key(dropdown, Qt::Key_Return);
        if (dropdown.isVisible())
            dropdown.close();
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.selected_item_id.value_or(0), 3u);
}

TEST_CASE(opening_the_showing_menu_again_shows_the_new_items_in_place)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    auto four_options = three_options();
    four_options.append(Web::HTML::SelectItemOption { .id = 4, .label = "Delta"_utf16 });

    open_and_interact(dropdown, three_options(), [&] {
        dropdown.setActiveAction(dropdown.actions()[1]);
        dropdown.open(1, QRect { 10, 10, 100, 20 }, 13, four_options);
        EXPECT(dropdown.isVisible());
        EXPECT_EQ(dropdown.actions().size(), 4);
        EXPECT(dropdown.activeAction());
        EXPECT_EQ(dropdown.activeAction()->data().toUInt(), 2u);
        EXPECT_EQ(report.calls, 0);

        dropdown.setActiveAction(dropdown.actions()[3]);
        send_key(dropdown, Qt::Key_Return);
    });

    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.selected_item_id, 4u);
}

TEST_CASE(long_dropdown_keeps_its_highlight_only_while_its_options_change)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    auto options = [](u32 count) {
        Vector<Web::HTML::SelectItem> items;
        for (u32 id = 1; id <= count; ++id)
            items.append(Web::HTML::SelectItemOption { .id = id, .selected = id == 1, .label = Utf16String::formatted("Option {}", id) });
        return items;
    };
    auto current_id = [&]() -> Optional<u32> {
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list || !list->currentItem())
            return {};
        return list->currentItem()->data(Qt::UserRole).toUInt();
    };

    open_and_interact(dropdown, options(40), [&] {
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list) {
            FAIL("Expected a scrollable option list");
            dropdown.close();
            return;
        }
        list->setCurrentRow(4);
        dropdown.open(1, QRect { 10, 10, 100, 20 }, 13, options(41));
        EXPECT(dropdown.isVisible());
        list = dropdown.findChild<QListWidget*>();
        EXPECT(list && list->count() == 41);
        EXPECT_EQ(current_id(), 5u);
        send_key(list ? static_cast<QWidget&>(*list) : static_cast<QWidget&>(dropdown), Qt::Key_Escape);
        if (dropdown.isVisible())
            dropdown.close();
    });

    open_and_interact(dropdown, options(41), [&] {
        EXPECT_EQ(current_id(), 1u);
        dropdown.close();
    });
    EXPECT_EQ(report.calls, 2);
}

TEST_CASE(actions_replaced_while_the_menu_shows_live_until_it_closes)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);

    QPointer<QAction> replaced;
    open_and_interact(dropdown, three_options(), [&] {
        replaced = dropdown.actions().first();
        dropdown.open(1, QRect { 10, 10, 100, 20 }, 13, three_options());
        EXPECT(replaced);
        EXPECT(!dropdown.actions().contains(replaced.data()));
        dropdown.close();
    });
    EXPECT(!replaced);
}

TEST_CASE(a_search_in_a_scrollable_list_continues_across_a_refresh)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    auto options = [](u32 count) {
        Vector<Web::HTML::SelectItem> items;
        items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "Arabic"_utf16 });
        items.append(Web::HTML::SelectItemOption { .id = 2, .label = "English"_utf16 });
        items.append(Web::HTML::SelectItemOption { .id = 3, .label = "New York"_utf16 });
        for (u32 id = 4; id <= count; ++id)
            items.append(Web::HTML::SelectItemOption { .id = id, .label = Utf16String::formatted("Option {}", id) });
        return items;
    };
    auto type = [&](int key, char const* text) {
        auto* list = dropdown.findChild<QListWidget*>();
        QKeyEvent press { QEvent::KeyPress, key, Qt::NoModifier, QString::fromLatin1(text) };
        QApplication::sendEvent(list ? static_cast<QWidget*>(list) : &dropdown, &press);
    };

    open_and_interact(dropdown, options(30), [&] {
        type(Qt::Key_N, "n");
        dropdown.open(1, QRect { 10, 10, 100, 20 }, 13, options(31));
        type(Qt::Key_E, "e");
        type(Qt::Key_Return, "\r");
        if (dropdown.isVisible())
            dropdown.close();
    });
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.selected_item_id.value_or(0), 3u);
}

TEST_CASE(options_take_the_font_size_of_the_select)
{
    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    auto height_at_font_size = [&](float item_font_size, int expected_pixel_size) {
        int height = 0;
        QTimer::singleShot(0, &dropdown, [&] {
            EXPECT_EQ(dropdown.font().pixelSize(), expected_pixel_size);
            height = dropdown.height();
            send_key(dropdown, Qt::Key_Escape);
        });
        dropdown.open(1, QRect { 10, 10, 100, 20 }, item_font_size, three_options());
        return height;
    };
    auto const height_at_13px = height_at_font_size(13, 13);
    auto const height_at_26px = height_at_font_size(26, 26);
    EXPECT(height_at_26px > height_at_13px);
    height_at_font_size(12.4375f, 12);
    height_at_font_size(12.5625f, 13);
    EXPECT_EQ(report.calls, 4);
}

TEST_CASE(option_rows_fit_a_large_font_in_the_application_style)
{
    auto const previous_style = QApplication::style()->name();
    Ladybird::ChromeStyle::install_application_style();

    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();

    Ladybird::SelectDropdown dropdown(&web_view);
    Report report;
    record_reports(dropdown, report);

    int row_height = 0;
    int text_height = 0;
    QTimer::singleShot(0, &dropdown, [&] {
        row_height = dropdown.actionGeometry(dropdown.actions().first()).height();
        text_height = QFontMetrics(dropdown.font()).height();
        send_key(dropdown, Qt::Key_Escape);
    });
    dropdown.open(1, QRect { 10, 10, 100, 20 }, 48, three_options());
    EXPECT(row_height >= text_height);
    EXPECT(text_height > 22);

    QApplication::setStyle(previous_style);
}

TEST_CASE(long_dropdown_looks_like_a_menu_in_the_application_style)
{
    auto const previous_style = QApplication::style()->name();
    Ladybird::ChromeStyle::install_application_style();
    // The palette of the tests is light, so a dark theme shows what does not take its colors from the theme.
    Ladybird::Theme::set_interface_theme(WebView::ThemePreference::Dark);

    QWidget web_view;
    web_view.resize(800, 600);
    web_view.show();
    Ladybird::SelectDropdown dropdown(&web_view);

    // A separator and a disabled option follow the options, so that the long menu shows rows of every kind.
    auto options = [](u32 count) {
        Vector<Web::HTML::SelectItem> items;
        items.append(Web::HTML::SelectItemOption { .id = 1, .selected = true, .label = "One & two"_utf16 });
        items.append(Web::HTML::SelectItemSeparator {});
        items.append(Web::HTML::SelectItemOption { .id = 2, .disabled = true, .label = "Disabled"_utf16 });
        for (u32 id = 3; id <= count; ++id)
            items.append(Web::HTML::SelectItemOption { .id = id, .label = "Option"_utf16 });
        return items;
    };
    // The rows of the long menu are narrower, as its scroll bar is next to them. The labels are in this part of both.
    static constexpr int compared_width = 200;
    QRect const anchor { 10, 10, 300, 20 };

    // The positions of the rows are also positions in the image, whatever the pixel density of the screen.
    auto image_of_dropdown = [&] {
        QImage image(dropdown.size(), QImage::Format_RGB32);
        dropdown.render(&image);
        return image;
    };

    Vector<QImage> menu_rows;
    open_and_interact(dropdown, options(6), anchor, [&] {
        dropdown.setActiveAction(dropdown.actions().last());
        auto image = image_of_dropdown();
        for (auto* action : dropdown.actions()) {
            auto rect = dropdown.actionGeometry(action);
            menu_rows.append(image.copy(rect.left(), rect.top(), compared_width, rect.height()));
        }
        dropdown.close();
    });

    open_and_interact(dropdown, options(40), anchor, [&] {
        auto* list = dropdown.findChild<QListWidget*>();
        if (!list) {
            FAIL("Expected a scrollable option list");
            dropdown.close();
            return;
        }
        // The pointer moves the highlight, but not to an option that cannot be chosen.
        int const last_row = menu_rows.size() - 1;
        for (auto row : { last_row, 2 }) {
            auto position = list->visualItemRect(list->item(row)).center();
            QMouseEvent move(QEvent::MouseMove, position, list->viewport()->mapToGlobal(position), Qt::NoButton, Qt::NoButton, Qt::NoModifier);
            QApplication::sendEvent(list->viewport(), &move);
            EXPECT_EQ(list->currentRow(), last_row);
        }

        auto image = image_of_dropdown();
        for (int row = 0; row <= last_row; ++row) {
            auto rect = list->visualItemRect(list->item(row));
            auto top_left = list->viewport()->mapTo(&dropdown, rect.topLeft());
            EXPECT(image.copy(top_left.x(), top_left.y(), compared_width, rect.height()) == menu_rows[row]);
        }

        // The list is not scrolled, so the handle of the scroll bar is not at its bottom.
        auto* scroll_bar = list->verticalScrollBar();
        EXPECT(scroll_bar->isVisible());
        auto below_handle = scroll_bar->mapTo(&dropdown, QPoint { scroll_bar->width() / 2, scroll_bar->height() - 2 });
        EXPECT(image.pixelColor(below_handle) == Ladybird::Theme::panel().surface);
        dropdown.close();
    });

    Ladybird::Theme::set_interface_theme(WebView::ThemePreference::System);
    QApplication::setStyle(previous_style);
}

TEST_CASE(datalist_request_arriving_after_focus_moves_to_browser_chrome)
{
    QWidget window;
    QWidget web_view(&window);
    QWidget location_bar(&window);
    window.show();
    window.activateWindow();
    QApplication::processEvents();
    web_view.setFocus();
    EXPECT(web_view.hasFocus());
    location_bar.setFocus();
    EXPECT(location_bar.hasFocus());
    EXPECT(web_view.isVisible());
    EXPECT(window.isActiveWindow());

    Ladybird::DataListPopup popup(&web_view);
    Report report;
    record_reports(popup, report);
    Vector<Web::HTML::SelectItem> items;
    items.append(Web::HTML::DataListSuggestion { 1, "Alice"_utf16, {} });
    popup.open(42, { 10, 10, 100, 20 }, items);
    EXPECT(!popup.isVisible());
    EXPECT_EQ(report.calls, 1);
    EXPECT_EQ(report.request_id, 42u);
    EXPECT(!report.selected_item_id.has_value());

    web_view.setFocus();
    popup.open(43, { 10, 10, 100, 20 }, items);
    EXPECT(popup.isVisible());
    EXPECT(web_view.hasFocus());
    popup.dismiss();
}

TEST_CASE(datalist_suggestions_do_not_cover_the_input)
{
    QWidget window;
    QWidget web_view(&window);
    window.show();
    window.activateWindow();
    QApplication::processEvents();
    web_view.setFocus();

    Ladybird::DataListPopup popup(&web_view);
    Vector<Web::HTML::SelectItem> items;
    for (u32 id = 1; id <= 8; ++id)
        items.append(Web::HTML::DataListSuggestion { id, "Alice"_utf16, {} });

    auto available = web_view.screen()->availableGeometry();
    auto open = [&](QRect input) {
        popup.open(1, input, items);
        QApplication::processEvents();
        EXPECT(popup.isVisible());
        EXPECT(web_view.hasFocus());
        EXPECT(available.contains(popup.geometry()));
        EXPECT(!input.intersects(popup.geometry()));
    };

    QRect input { available.left(), available.top(), 160, 30 };
    open(input);
    EXPECT_EQ(popup.geometry().top(), input.bottom() + 1);
    auto full_height = popup.height();

    input.moveBottom(available.bottom() - full_height);
    open(input);
    EXPECT_EQ(popup.geometry().top(), input.bottom() + 1);
    EXPECT_EQ(popup.height(), full_height);

    input.moveBottom(available.bottom() - 10);
    open(input);
    EXPECT_EQ(popup.geometry().bottom(), input.top() - 1);
    EXPECT_EQ(popup.height(), full_height);

    for (auto more_space_above : { true, false }) {
        auto above = more_space_above ? 80 : 40;
        auto below = more_space_above ? 40 : 80;
        input.setTop(available.top() + above);
        input.setBottom(available.bottom() - below);
        open(input);
        EXPECT_EQ(popup.height(), 80);
        EXPECT_EQ(popup.geometry().top(), more_space_above ? available.top() : input.bottom() + 1);
        EXPECT(popup.verticalScrollBar()->maximum() > 0);
    }

    Report report;
    record_reports(popup, report);
    popup.open(1, available, items);
    EXPECT(!popup.isVisible());
    EXPECT_EQ(report.calls, 1);
    EXPECT(!report.selected_item_id.has_value());
}
