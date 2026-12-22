/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/kmalloc.h>
#include <LibURL/URL.h>
#include <LibWebView/Forward.h>
#include <UI/Qt/CardDialog.h>

class QComboBox;
class QLineEdit;

namespace Ladybird {

struct BookmarkItem;

// A drop-down of the bookmark folders to pick from, the Bookmarks Bar first.
QComboBox* create_bookmark_folder_picker(QWidget* parent, ReadonlySpan<BookmarkItem> folders, Optional<String const&> selected_folder_id = {}, Optional<String const&> excluded_folder_id = {});

// A row with a field of a bookmark or a folder, and its label above it.
QWidget* create_bookmark_field_row(QWidget* parent, QString const& label_text, QWidget* field);

class BookmarkDialog final : public CardDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    enum class Type {
        AddBookmark,
        EditBookmark,
        AddFolder,
        EditFolder,
    };

    BookmarkDialog(QWidget* parent, Type, Optional<URL::URL const&> url = {}, Optional<String const&> title = {}, Optional<String const&> selected_folder_id = {}, ReadonlySpan<BookmarkItem> folders = {}, Optional<String const&> excluded_folder_id = {});

    QString url() const;
    QString title() const;
    QString selected_folder_id() const;

private:
    virtual QString content_style_sheet() const override;

    QLineEdit* m_url_edit { nullptr };
    QLineEdit* m_title_edit { nullptr };
    QComboBox* m_folder_combo { nullptr };
};

}
