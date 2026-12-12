/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/Application.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/StringUtils.h>

#include <QDir>
#include <QFileDialog>
#include <QMessageBox>
#include <QPushButton>

namespace Ladybird {

static QWidget* dialog_parent()
{
    return Application::the().active_window_if_any();
}

void choose_extension_to_install()
{
    auto path = QFileDialog::getOpenFileName(dialog_parent(), "Install Extension from File", QDir::homePath(), "Extensions (*.xpi *.zip)");
    if (path.isEmpty())
        return;
    if (auto* hub = HubConnection::the_if_connected())
        hub->async_install_extension_from_file(ak_byte_string_from_qstring(path));
}

static QString lines_of(Vector<String> const& items)
{
    QStringList lines;
    for (auto const& item : items)
        lines.append(qstring_from_ak_string(item));
    return lines.join('\n');
}

// NB: Everything that the prompt shows of the extension comes from its package, so all of it is plain text, which is
//     never read as markup.
void show_extension_install_prompt(Hub::ExtensionInstallPrompt const& prompt)
{
    auto request_id = prompt.request_id;
    auto name = qstring_from_ak_string(prompt.name);
    auto is_update = prompt.installed_version.has_value();

    QStringList lines;
    if (prompt.all_websites)
        lines.append("It can read and change your data on all websites.");
    if (is_update)
        lines.append(QString("Update from version %1 to version %2.").arg(qstring_from_ak_string(*prompt.installed_version), qstring_from_ak_string(prompt.version)));
    else
        lines.append(QString("Version %1.").arg(qstring_from_ak_string(prompt.version)));
    if (!prompt.hosts.is_empty())
        lines.append(QString("It can read and change your data on the sites that match %1 patterns, all listed in the details.").arg(prompt.hosts.size()));
    if (!prompt.api_permissions.is_empty())
        lines.append(QString("It can use %1 browser features, all listed in the details.").arg(prompt.api_permissions.size()));
    if (prompt.hosts.is_empty() && prompt.api_permissions.is_empty())
        lines.append("It asks for no permissions.");
    if (prompt.replaces_folder_copy)
        lines.append("Replaces the copy loaded from a folder. Its data is deleted.");
    lines.append("Ladybird does not check who made this extension. Only add extensions from files that you trust.");

    QStringList details;
    if (!prompt.hosts.is_empty())
        details.append(QString("Sites, the broadest first:\n%1").arg(lines_of(prompt.hosts)));
    if (!prompt.api_permissions.is_empty())
        details.append(QString("Browser features:\n%1").arg(lines_of(prompt.api_permissions)));

    auto* dialog = new QMessageBox(dialog_parent());
    dialog->setAttribute(Qt::WA_DeleteOnClose);
    dialog->setIcon(QMessageBox::Question);
    dialog->setWindowTitle(is_update ? "Update Extension" : "Add Extension");
    dialog->setTextFormat(Qt::PlainText);
    dialog->setText(is_update ? QString("Update “%1”?").arg(name) : QString("Add “%1”?").arg(name));
    dialog->setInformativeText(lines.join("\n\n"));
    if (!details.isEmpty())
        dialog->setDetailedText(details.join("\n\n"));
    auto* accept_button = dialog->addButton(is_update ? "Update" : "Add", QMessageBox::AcceptRole);
    auto* cancel_button = dialog->addButton(QMessageBox::Cancel);
    // NB: The default answer installs nothing, so that a key pressed by mistake as the prompt appears adds nothing.
    dialog->setDefaultButton(cancel_button);
    dialog->setEscapeButton(cancel_button);

    QObject::connect(dialog, &QMessageBox::finished, dialog, [dialog, accept_button, request_id](int) {
        if (dialog->clickedButton() != accept_button)
            return;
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
