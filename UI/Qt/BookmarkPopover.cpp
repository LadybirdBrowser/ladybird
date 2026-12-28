/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/Application.h>
#include <LibWebView/BookmarkStore.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/BookmarkDialog.h>
#include <UI/Qt/BookmarkPopover.h>
#include <UI/Qt/Bookmarks.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/StringUtils.h>

#include <QComboBox>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QLineEdit>
#include <QPushButton>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int POPOVER_WIDTH = 320;

BookmarkPopover::BookmarkPopover(QWidget* parent)
    : Popover(parent)
{
    setAccessibleName("Bookmark");
    card().setObjectName("LadybirdBookmarkPopover");
    card().setFixedWidth(POPOVER_WIDTH);

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(14, 14, 14, 14);
    layout->setSpacing(12);

    m_title_label = new QLabel(&card());
    m_title_label->setObjectName("LadybirdBookmarkPopoverTitle");
    layout->addWidget(m_title_label);

    auto add_field = [&](QString const& label_text, QWidget* field) {
        auto* row = create_bookmark_field_row(&card(), label_text, field);
        layout->addWidget(row);
        return row;
    };

    m_name_field = new QLineEdit;
    QObject::connect(m_name_field, &QLineEdit::returnPressed, this, [this] { close(); });
    add_field("Name", m_name_field);

    // NB: The picker is made anew each time the popover opens, as the folders may have changed.
    m_folder_row = add_field("Folder", new QWidget);

    auto* buttons = new QHBoxLayout;
    buttons->setContentsMargins(0, 2, 0, 0);
    buttons->setSpacing(8);
    auto* remove_button = new QPushButton("Remove", &card());
    remove_button->setObjectName("LadybirdBookmarkPopoverRemove");
    // NB: The platform style lays out a push button by a frame of its own rather than by the button, which would
    //     make it overlap its neighbors.
    remove_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    QObject::connect(remove_button, &QPushButton::clicked, this, [this] {
        m_is_removed = true;
        Function<void()> remove = [this] { Application::bookmarks().remove_items({ &m_bookmark_id, 1 }); };
        if (on_remove)
            on_remove(remove);
        else
            remove();
        close();
    });
    buttons->addWidget(remove_button);
    buttons->addStretch(1);
    auto* done_button = new QPushButton("Done", &card());
    done_button->setObjectName("LadybirdBookmarkPopoverDone");
    done_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    done_button->setDefault(true);
    QObject::connect(done_button, &QPushButton::clicked, this, [this] { close(); });
    buttons->addWidget(done_button);
    layout->addLayout(buttons);
}

void BookmarkPopover::set_bookmark(String id, JustAdded just_added)
{
    m_bookmark_id = AK::move(id);
    m_is_removed = false;
    m_title_label->setText(just_added == JustAdded::Yes ? "Bookmark added" : "Edit bookmark");

    auto& store = Application::bookmark_store();
    WebView::BookmarkPosition position;
    auto item = store.find_item_by_id(m_bookmark_id, &position);
    if (!item.has_value() || !item->is_bookmark())
        return;

    auto const& bookmark = item->bookmark();
    m_name_field->setText(qstring_from_ak_string(bookmark.title.value_or({})));
    m_original_name = m_name_field->text();

    m_original_folder_id = AK::move(position.parent_id);
    if (m_folder_picker)
        m_folder_picker->deleteLater();
    m_folder_picker = create_bookmark_folder_picker(m_folder_row, store.root_items(), m_original_folder_id);
    m_folder_picker->setAccessibleName("Folder");
    if (auto* row_layout = m_folder_row->layout(); row_layout->count() > 1) {
        auto* item = row_layout->takeAt(1);
        delete item->widget();
        delete item;
    }
    m_folder_row->layout()->addWidget(m_folder_picker);
    // NB: The popover was polished when it first opened, so sizing it no longer applies the style sheet to its new
    //     picker, which would still have the platform style's height.
    m_folder_picker->ensurePolished();
    adjustSize();
}

void BookmarkPopover::save()
{
    auto& store = Application::bookmark_store();
    auto item = store.find_item_by_id(m_bookmark_id);
    if (!item.has_value() || !item->is_bookmark())
        return;

    // An extension can rename the bookmark while the popover is open.
    auto name = m_name_field->text();
    auto target_folder_text = m_folder_picker ? m_folder_picker->currentData().toString() : QString {};
    auto target_folder_id = target_folder_text.isEmpty() ? Optional<String> {} : Optional<String> { ak_string_from_qstring(target_folder_text) };
    if (name == m_original_name && target_folder_id == m_original_folder_id)
        return;

    auto bookmark = item->bookmark();
    if (name != m_original_name)
        bookmark.title = name.isEmpty() ? Optional<String> {} : Optional<String> { ak_string_from_qstring(name) };
    Application::bookmarks().edit_bookmark(m_bookmark_id, AK::move(bookmark), { m_original_folder_id, target_folder_id });
}

void BookmarkPopover::showEvent(QShowEvent* event)
{
    Popover::showEvent(event);
    m_name_field->setFocus();
    m_name_field->selectAll();
}

void BookmarkPopover::hideEvent(QHideEvent* event)
{
    if (!m_is_removed)
        save();
    Popover::hideEvent(event);
}

void BookmarkPopover::update_chrome_style(QPalette const& palette)
{
    setPalette(palette);
    setStyleSheet(ChromeStyle::bookmark_popover_style_sheet(palette));
}

}
