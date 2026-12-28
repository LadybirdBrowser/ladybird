/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/kmalloc.h>
#include <QFileDialog>

namespace Ladybird {

// A file dialog that destroys itself once the user has answered it. A page can close it at any time, by closing the tab
// or window it belongs to, or by withdrawing it, and so can the user, by quitting. But while the dialog asks the user
// something, or tells them about an error, Qt or the platform runs an event loop from inside the dialog's own code, and
// keeps using the dialog after that loop returns, which nothing reports. So, a dialog that closes without the user's
// answer outlives its parent, and stays hidden until the application's own event loop has returned.
class FileDialog final : public QFileDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Destroys every file dialog that's left. Only for when the application's event loop has returned.
    static void destroy_all();

    FileDialog(QWidget* parent, QString const& title, QString const& directory, QString const& filter = {});

    // Closes the dialog without an answer, along with any question it asks.
    void end();

private:
    virtual void childEvent(QChildEvent*) override;
    virtual void closeEvent(QCloseEvent*) override;
    virtual void done(int result) override;

    bool m_is_done { false };
    bool m_is_kept { false };
};

// Closes a dialog that exec() runs when its parent is destroyed, and leaves it to the caller of exec() to destroy it.
void close_dialog_with_parent(QDialog&);

}
