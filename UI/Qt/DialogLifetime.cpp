/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <QApplication>
#include <QCloseEvent>
#include <UI/Qt/DialogLifetime.h>

namespace Ladybird {

void FileDialog::destroy_all()
{
    // Destroying a dialog destroys its own windows too, which are among the top-level widgets.
    QList<FileDialog*> dialogs;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* dialog = dynamic_cast<FileDialog*>(widget))
            dialogs.append(dialog);
    }
    qDeleteAll(dialogs);
}

FileDialog::FileDialog(QWidget* parent, QString const& title, QString const& directory, QString const& filter)
    : QFileDialog(parent, title, directory, filter)
{
    if (parent) {
        connect(parent, &QObject::destroyed, this, [this] {
            // Whoever waits for the dialog to finish can be going away along with the parent.
            disconnect(this, &QDialog::finished, nullptr, nullptr);
            end();
        });
    }
}

void FileDialog::end()
{
    m_is_kept = true;
    for (auto* question : findChildren<QDialog*>()) {
        // This answers with the button that Escape stands for. reject() names no button, which Qt takes for a Yes.
        if (question->isVisible())
            question->close();
    }
    close();
    setParent(nullptr, windowFlags());
}

void FileDialog::childEvent(QChildEvent* event)
{
    QFileDialog::childEvent(event);
    // Once one question has closed, the dialog can go on to the next one, about another file, e.g.
    if (m_is_kept && event->added())
        QMetaObject::invokeMethod(this, &FileDialog::end, Qt::QueuedConnection);
}

void FileDialog::closeEvent(QCloseEvent* event)
{
    if (!event->spontaneous())
        m_is_kept = true;
    QFileDialog::closeEvent(event);
}

void FileDialog::done(int result)
{
    // While Ladybird quits, the user or the platform can finish a dialog that has already finished. That mustn't reach
    // whoever waited for it a second time.
    if (m_is_done)
        return;
    m_is_done = true;

    // Assistive technology can press the dialog's buttons even while a question is open on top of it.
    auto children = findChildren<QDialog*>();
    auto asks_something = any_of(children, [](auto* child) { return child->isVisible(); });
    QFileDialog::done(result);
    if (asks_something)
        end();
    if (!m_is_kept)
        deleteLater();
}

void close_dialog_with_parent(QDialog& dialog)
{
    QObject::connect(dialog.parentWidget(), &QObject::destroyed, &dialog, [&dialog] {
        dialog.close();
        dialog.setParent(nullptr, dialog.windowFlags());
    });
}

}
