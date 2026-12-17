/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/Application.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/StringUtils.h>

#include <QApplication>
#include <QCheckBox>
#include <QDialog>
#include <QDialogButtonBox>
#include <QDir>
#include <QFileDialog>
#include <QLabel>
#include <QMessageBox>
#include <QPushButton>
#include <QScrollArea>
#include <QTextBoundaryFinder>
#include <QToolButton>
#include <QVBoxLayout>

namespace Ladybird {

static QWidget* dialog_parent()
{
    return Application::the().active_window_if_any();
}

void choose_extension_to_install()
{
    auto path = QFileDialog::getOpenFileName(dialog_parent(), "Install Extension", QDir::homePath(), "Extensions (*.xpi *.zip);;All Files (*)");
    if (path.isEmpty())
        return;
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_install_extension_from_file(ak_byte_string_from_qstring(path));
}

// NB: A label wraps only between words, so a word wider than the dialog, as one that a package names, would be cut off.
//     A zero-width space before each character of a long word past its start lets the label wrap it anywhere.
static QString with_breaks_in_long_words(QString const& text)
{
    static constexpr qsizetype long_word_length = 24;
    QString result;
    result.reserve(text.size());
    QTextBoundaryFinder graphemes(QTextBoundaryFinder::Grapheme, text);
    qsizetype start = 0;
    qsizetype word_length = 0;
    for (auto end = graphemes.toNextBoundary(); end != -1; end = graphemes.toNextBoundary()) {
        auto grapheme = QStringView { text }.mid(start, end - start);
        start = end;
        if (grapheme.front().isSpace())
            word_length = 0;
        else if (++word_length > long_word_length)
            result.append(QChar(0x200B));
        result.append(grapheme);
    }
    return result;
}

static QLabel* plain_label(QString const& text, QWidget* parent)
{
    auto* label = new QLabel(parent);
    label->setTextFormat(Qt::PlainText);
    label->setWordWrap(true);
    // NB: The text cannot be selected, so that the zero-width spaces are never copied with it.
    label->setTextInteractionFlags(Qt::NoTextInteraction);
    label->setText(with_breaks_in_long_words(text));
    return label;
}

// Adds the groups to the layout, each with its heading and then its lines.
static void add_permission_groups(QVBoxLayout& layout, QWidget* parent, Vector<Hub::ExtensionPermissionGroup> const& groups)
{
    for (auto const& group : groups) {
        auto* heading = plain_label(qstring_from_ak_string(group.heading), parent);
        auto font = heading->font();
        font.setBold(true);
        heading->setFont(font);
        layout.addWidget(heading);
        for (auto const& line : group.lines) {
            auto* label = plain_label(QString("\u2022 %1").arg(qstring_from_ak_string(line)), parent);
            label->setContentsMargins(12, 0, 0, 0);
            layout.addWidget(label);
        }
    }
}

// NB: Everything that the prompt shows comes from the Hub, which words it and names what the package asks for in it, so
//     all of it is plain text, which is never read as markup.
void show_extension_install_prompt(Hub::ExtensionInstallPrompt const& prompt)
{
    auto request_id = prompt.request_id;

    auto* dialog = new QDialog(dialog_parent());
    dialog->setAttribute(Qt::WA_DeleteOnClose);
    auto const* title_text = prompt.is_update ? "Update Extension" : "Add Extension";
    dialog->setWindowTitle(prompt.is_reapproval ? "Review Extension" : title_text);
    dialog->setMinimumWidth(440);
    dialog->setMaximumSize(640, 720);

    auto* layout = new QVBoxLayout(dialog);
    auto* title = plain_label(qstring_from_ak_string(prompt.title), dialog);
    auto title_font = title->font();
    title_font.setBold(true);
    title_font.setPointSizeF(title_font.pointSizeF() * 1.2);
    title->setFont(title_font);
    layout->addWidget(title);
    layout->addWidget(plain_label(qstring_from_ak_string(prompt.version_line), dialog));

    // NB: What the extension may do is listed in full, and long lists scroll.
    auto* scroll_area = new QScrollArea(dialog);
    scroll_area->setWidgetResizable(true);
    scroll_area->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    auto* content = new QWidget(scroll_area);
    auto* content_layout = new QVBoxLayout(content);
    content_layout->addWidget(plain_label(qstring_from_ak_string(prompt.intro), content));
    add_permission_groups(*content_layout, content, prompt.groups);
    if (prompt.kept_intro.has_value()) {
        // NB: What an update keeps was accepted before, so it is shown once asked for, after what is new.
        auto* toggle = new QToolButton(content);
        toggle->setText(qstring_from_ak_string(*prompt.kept_intro));
        toggle->setCheckable(true);
        toggle->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
        toggle->setArrowType(Qt::RightArrow);
        toggle->setAutoRaise(true);
        content_layout->addWidget(toggle);
        auto* kept = new QWidget(content);
        auto* kept_layout = new QVBoxLayout(kept);
        kept_layout->setContentsMargins(0, 0, 0, 0);
        add_permission_groups(*kept_layout, kept, prompt.kept_groups);
        kept->setVisible(false);
        content_layout->addWidget(kept);
        QObject::connect(toggle, &QToolButton::toggled, kept, [toggle, kept](bool checked) {
            toggle->setArrowType(checked ? Qt::DownArrow : Qt::RightArrow);
            kept->setVisible(checked);
        });
    }
    content_layout->addStretch();
    scroll_area->setWidget(content);
    layout->addWidget(scroll_area, 1);

    if (prompt.replaces_folder_copy)
        layout->addWidget(plain_label("Replaces the copy loaded from a folder and erases its data.", dialog));
    layout->addWidget(plain_label(qstring_from_ak_string(prompt.notice), dialog));

    auto* buttons = new QDialogButtonBox(dialog);
    auto* cancel_button = buttons->addButton(QDialogButtonBox::Cancel);
    auto const* action = prompt.is_update ? "Update" : "Add";
    auto* accept_button = buttons->addButton(prompt.is_reapproval ? "Allow" : action, QDialogButtonBox::AcceptRole);
    if (!prompt.is_signed) {
        auto* confirm = new QCheckBox("I trust this extension", dialog);
        layout->addWidget(confirm);
        accept_button->setEnabled(false);
        QObject::connect(confirm, &QCheckBox::toggled, accept_button, &QPushButton::setEnabled);
    }
    // NB: The default answer installs nothing, so that a key pressed by mistake as the prompt appears adds nothing.
    //     Escape declines, as it rejects the dialog.
    accept_button->setAutoDefault(false);
    cancel_button->setAutoDefault(true);
    cancel_button->setDefault(true);
    cancel_button->setFocus();
    QObject::connect(buttons, &QDialogButtonBox::accepted, dialog, &QDialog::accept);
    QObject::connect(buttons, &QDialogButtonBox::rejected, dialog, &QDialog::reject);
    layout->addWidget(buttons);

    QObject::connect(dialog, &QDialog::accepted, dialog, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_install(request_id, true);
    });
    // NB: A prompt that goes away unanswered, as with the window it belongs to, declines. The Hub ignores the answer to
    //     a request that was answered already, so this goes out after an acceptance too.
    QObject::connect(dialog, &QObject::destroyed, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_install(request_id, false);
    });
    dialog->open();
}

static QString permission_prompt_name(u64 request_id)
{
    return QString("extension-permission-prompt-%1").arg(request_id);
}

void close_extension_permission_prompt(u64 request_id)
{
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (widget->objectName() == permission_prompt_name(request_id))
            widget->close();
    }
}

// NB: As with the install prompt, all of it is plain text from the Hub.
void show_extension_permission_prompt(Hub::ExtensionPermissionPrompt const& prompt)
{
    auto request_id = prompt.request_id;

    auto* dialog = new QDialog(dialog_parent());
    dialog->setAttribute(Qt::WA_DeleteOnClose);
    dialog->setObjectName(permission_prompt_name(request_id));
    // FIXME: Words for the user.
    dialog->setWindowTitle("Extension Permissions");
    dialog->setMinimumWidth(440);
    dialog->setMaximumSize(640, 720);

    auto* layout = new QVBoxLayout(dialog);
    auto* title = plain_label(qstring_from_ak_string(prompt.title), dialog);
    auto title_font = title->font();
    title_font.setBold(true);
    title_font.setPointSizeF(title_font.pointSizeF() * 1.2);
    title->setFont(title_font);
    layout->addWidget(title);

    auto* scroll_area = new QScrollArea(dialog);
    scroll_area->setWidgetResizable(true);
    scroll_area->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    auto* content = new QWidget(scroll_area);
    auto* content_layout = new QVBoxLayout(content);
    content_layout->addWidget(plain_label(qstring_from_ak_string(prompt.intro), content));
    add_permission_groups(*content_layout, content, prompt.groups);
    content_layout->addStretch();
    scroll_area->setWidget(content);
    layout->addWidget(scroll_area, 1);

    auto* buttons = new QDialogButtonBox(dialog);
    // FIXME: Words for the user.
    auto* deny_button = buttons->addButton("Deny", QDialogButtonBox::RejectRole);
    auto* allow_button = buttons->addButton("Allow", QDialogButtonBox::AcceptRole);
    // NB: The default answer grants nothing, so that a key pressed by mistake as the prompt appears grants nothing.
    allow_button->setAutoDefault(false);
    deny_button->setAutoDefault(true);
    deny_button->setDefault(true);
    deny_button->setFocus();
    QObject::connect(buttons, &QDialogButtonBox::accepted, dialog, &QDialog::accept);
    QObject::connect(buttons, &QDialogButtonBox::rejected, dialog, &QDialog::reject);
    layout->addWidget(buttons);

    QObject::connect(dialog, &QDialog::accepted, dialog, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_permission_prompt(request_id, true);
    });
    // NB: A prompt that goes away unanswered denies. The Hub ignores the answer to a prompt that was answered already.
    QObject::connect(dialog, &QObject::destroyed, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_permission_prompt(request_id, false);
    });
    dialog->open();
}

void show_extension_notice(String const& title, String const& text)
{
    auto* dialog = new QMessageBox(dialog_parent());
    dialog->setAttribute(Qt::WA_DeleteOnClose);
    dialog->setIcon(QMessageBox::Information);
    dialog->setWindowTitle("Extensions");
    dialog->setTextFormat(Qt::PlainText);
    dialog->setText(qstring_from_ak_string(title));
    dialog->setInformativeText(qstring_from_ak_string(text));
    // NB: A notice is a short sentence, and a long word in it, as in a name, wraps rather than widens the dialog.
    dialog->setStyleSheet("QLabel { max-width: 420px; }");
    dialog->addButton(QMessageBox::Ok);
    dialog->open();
}

}
