/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/BookmarkStore.h>
#include <UI/Qt/BookmarkDialog.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/NativeTextEditingLineEdit.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>

#include <QAbstractItemView>
#include <QComboBox>
#include <QEvent>
#include <QLabel>
#include <QLineEdit>
#include <QPainter>
#include <QPushButton>
#include <QStyle>
#include <QStyleOptionComboBox>
#include <QStyledItemDelegate>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int BOOKMARK_FOLDER_SEPARATOR_ROLE = Qt::UserRole + 1;

class BookmarkFolderDelegate final : public QStyledItemDelegate {
public:
    AK_ALLOC_WITH_KMALLOC;

    using QStyledItemDelegate::QStyledItemDelegate;

    virtual QSize sizeHint(QStyleOptionViewItem const& option, QModelIndex const& index) const override
    {
        if (index.data(BOOKMARK_FOLDER_SEPARATOR_ROLE).toBool())
            return { 0, 11 };
        return QStyledItemDelegate::sizeHint(option, index);
    }

    virtual void paint(QPainter* painter, QStyleOptionViewItem const& option, QModelIndex const& index) const override
    {
        if (!index.data(BOOKMARK_FOLDER_SEPARATOR_ROLE).toBool()) {
            QStyledItemDelegate::paint(painter, option, index);
            return;
        }

        painter->fillRect(QRect { option.rect.left() + 8, option.rect.center().y(), option.rect.width() - 16, 1 }, Theme::panel().separator);
    }
};

class BookmarkFolderPicker final : public QComboBox {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit BookmarkFolderPicker(QWidget* parent)
        : QComboBox(parent)
    {
        view()->window()->setAttribute(Qt::WA_TranslucentBackground);
        view()->window()->installEventFilter(this);
        setItemDelegate(new BookmarkFolderDelegate(view()));
        setIconSize({ 14, 14 });
        // Long folder paths are cut short rather than widening the card.
        setSizeAdjustPolicy(QComboBox::AdjustToMinimumContentsLengthWithIcon);
        setMinimumContentsLength(1);
        // The platform style pads drop-downs for its own frame, which would shift the label above.
        setAttribute(Qt::WA_LayoutUsesWidgetRect);
    }

    void update_icons()
    {
        m_arrow = create_chrome_icon(ChromeIcon::ChevronDown, Theme::panel().body);
        auto folder_icon = create_chrome_icon(ChromeIcon::Folder, Theme::panel().body);
        for (int i = 0; i < count(); ++i) {
            if (!itemData(i, BOOKMARK_FOLDER_SEPARATOR_ROLE).toBool())
                setItemIcon(i, folder_icon);
        }
    }

protected:
    virtual bool eventFilter(QObject* object, QEvent* event) override
    {
        // The list draws a card of its own. Breeze paints a frame behind it, whose corners are less round and stick out,
        // from an event filter that runs before this one, so that frame can only be cleared.
        if (auto* list_window = view()->window(); event->type() == QEvent::Paint && object == list_window) {
            QPainter painter(list_window);
            painter.setCompositionMode(QPainter::CompositionMode_Clear);
            painter.fillRect(list_window->rect(), Qt::transparent);
            return true;
        }
        return QComboBox::eventFilter(object, event);
    }

    virtual bool event(QEvent* event) override
    {
        if (event->type() == QEvent::PaletteChange)
            update_icons();
        return QComboBox::event(event);
    }

    virtual void initStyleOption(QStyleOptionComboBox* option) const override
    {
        QComboBox::initStyleOption(option);

        // The styles cut a text that is too long off, even within a letter. The list shortens it in the middle.
        static constexpr int space_after_icon = 4;
        auto text_width = style()->subControlRect(QStyle::CC_ComboBox, option, QStyle::SC_ComboBoxEditField, this).width() - option->iconSize.width() - space_after_icon;
        option->currentText = option->fontMetrics.elidedText(option->currentText, Qt::ElideMiddle, text_width);
    }

    virtual void paintEvent(QPaintEvent* event) override
    {
        QComboBox::paintEvent(event);

        // Styling the drop-down removes the native macOS arrow along with its frame.
        QStyleOptionComboBox option;
        initStyleOption(&option);
        auto arrow_rect = style()->subControlRect(QStyle::CC_ComboBox, &option, QStyle::SC_ComboBoxArrow, this);

        QPainter painter(this);
        m_arrow.paint(&painter, arrow_rect, Qt::AlignCenter, isEnabled() ? QIcon::Normal : QIcon::Disabled);
    }

private:
    QIcon m_arrow;
};

static void add_bookmark_folder_options(QComboBox& folder_combo, ReadonlySpan<WebView::BookmarkItem> items, QString const& prefix, Optional<String const&> excluded_folder_id)
{
    for (auto const& item : items) {
        // A folder cannot be moved into itself or any of its descendants.
        if (!item.is_folder() || item.id == excluded_folder_id)
            continue;

        auto title = qstring_from_ak_string(item.folder().title.value_or("(no title)"_string));
        auto path = prefix.isEmpty() ? title : QString("%1 / %2").arg(prefix, title);
        folder_combo.addItem(path, qstring_from_ak_string(item.id));

        add_bookmark_folder_options(folder_combo, item.folder().children, path, excluded_folder_id);
    }
}

QComboBox* create_bookmark_folder_picker(QWidget* parent, ReadonlySpan<WebView::BookmarkItem> folders, Optional<String const&> selected_folder_id, Optional<String const&> excluded_folder_id)
{
    auto* folder_combo = new BookmarkFolderPicker(parent);
    folder_combo->addItem("Bookmarks bar", QString {});
    add_bookmark_folder_options(*folder_combo, folders, {}, excluded_folder_id);
    if (folder_combo->count() > 1) {
        folder_combo->insertSeparator(1);
        folder_combo->setItemData(1, true, BOOKMARK_FOLDER_SEPARATOR_ROLE);
    }
    folder_combo->update_icons();

    if (selected_folder_id.has_value()) {
        auto index = folder_combo->findData(qstring_from_ak_string(*selected_folder_id));
        if (index >= 0)
            folder_combo->setCurrentIndex(index);
    }
    return folder_combo;
}

QWidget* create_bookmark_field_row(QWidget* parent, QString const& label_text, QWidget* field)
{
    auto* row = new QWidget(parent);
    row->setObjectName("LadybirdBookmarkField");
    auto* row_layout = new QVBoxLayout(row);
    row_layout->setContentsMargins(0, 0, 0, 0);
    row_layout->setSpacing(5);
    auto* label = new QLabel(label_text, row);
    label->setBuddy(field);
    row_layout->addWidget(label);
    field->setAccessibleName(label_text);
    // The style sheet draws the field's focus, so the native focus ring isn't drawn over it.
    field->setAttribute(Qt::WA_MacShowFocusRect, false);
    row_layout->addWidget(field);
    return row;
}

static QString dialog_title(BookmarkDialog::Type type)
{
    switch (type) {
    case BookmarkDialog::Type::AddBookmark:
        return "Add bookmark";
    case BookmarkDialog::Type::EditBookmark:
        return "Edit bookmark";
    case BookmarkDialog::Type::AddFolder:
        return "Add folder";
    case BookmarkDialog::Type::EditFolder:
        return "Edit folder";
    }
    VERIFY_NOT_REACHED();
}

BookmarkDialog::BookmarkDialog(QWidget* parent, Type type, Optional<URL::URL const&> current_url, Optional<String const&> current_title, Optional<String const&> selected_folder_id, ReadonlySpan<WebView::BookmarkItem> folders, Optional<String const&> excluded_folder_id)
    : CardDialog(parent, dialog_title(type), dialog_title(type))
{
    auto add_field = [this](QString const& label_text, QWidget* field) {
        content_layout().addWidget(create_bookmark_field_row(&card(), label_text, field));
    };

    if (type == Type::AddBookmark || type == Type::EditBookmark) {
        m_url_edit = new NativeTextEditingLineEdit(&card());
        m_url_edit->setObjectName("LadybirdBookmarkDialogUrl");
        if (current_url.has_value())
            m_url_edit->setText(qstring_from_ak_string(current_url->serialize()));
        add_field("URL", m_url_edit);
    }

    m_title_edit = new NativeTextEditingLineEdit(&card());
    m_title_edit->setObjectName("LadybirdBookmarkDialogTitle");
    if (current_title.has_value())
        m_title_edit->setText(qstring_from_ak_string(*current_title));
    add_field("Title", m_title_edit);

    m_folder_combo = create_bookmark_folder_picker(&card(), folders, selected_folder_id, excluded_folder_id);
    add_field("Folder", m_folder_combo);

    add_dismiss_button("Cancel");
    auto is_new = type == Type::AddBookmark || type == Type::AddFolder;
    // The user asked for this dialog and types into it, so Enter saves what is in the fields.
    add_accept_button(is_new ? "Add" : "Save", IsPrimary::Yes).setDefault(true);
    (m_url_edit ? m_url_edit : m_title_edit)->setFocus();
}

QString BookmarkDialog::url() const
{
    return m_url_edit ? m_url_edit->text() : QString {};
}

QString BookmarkDialog::title() const
{
    return m_title_edit->text();
}

QString BookmarkDialog::selected_folder_id() const
{
    return m_folder_combo->currentData().toString();
}

QString BookmarkDialog::content_style_sheet() const
{
    return ChromeStyle::bookmark_fields_style_sheet(palette());
}

}
