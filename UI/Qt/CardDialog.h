/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/kmalloc.h>

#include <QDialog>

class QFrame;
class QGraphicsDropShadowEffect;
class QHBoxLayout;
class QLabel;
class QPushButton;
class QVBoxLayout;

namespace Ladybird {

// A dialog that looks like the popovers, a card in a clear window. Unlike a popover, it stays open until the user
// answers it, so it blocks its window and casts the deeper shadow of a dialog.
class CardDialog : public QDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr int CARD_WIDTH = 440;
    static constexpr int CARD_PADDING = 20;

    CardDialog(QWidget* parent, QString const& window_title, QString const& title);

    void add_subtitle(QString const& text);
    void add_text(QString const& text);

    // Adds the button that closes the dialog without doing anything. It has the focus and is the default answer, unless
    // another button is made the default, so that a key pressed by mistake as the dialog appears changes nothing. Escape
    // does the same, as it rejects the dialog.
    QPushButton& add_dismiss_button(QString const& text);

    enum class IsPrimary : bool {
        No,
        Yes,
    };

    // Adds the button that accepts. Unless it is made the default, Enter presses it only while it has the focus, which
    // the user has to move to it, even if it is the primary button.
    QPushButton& add_accept_button(QString const& text, IsPrimary);

    // Opens the dialog. Use this rather than open(), which leaves the dialog without its style.
    void present();

protected:
    QFrame& card() { return *m_card; }
    QVBoxLayout& content_layout() { return *m_content_layout; }

    // The style of what a dialog adds to the card, which follows the style that all of these dialogs share.
    virtual QString content_style_sheet() const { return {}; }
    virtual void chrome_style_changed() { }
    // Called once the dialog has its style, right before it opens.
    virtual void will_open() { }

    virtual bool event(QEvent*) override;

private:
    QPushButton& add_button(QString const& text, char const* object_name);
    void update_chrome_style();

    QFrame* m_card { nullptr };
    QGraphicsDropShadowEffect* m_card_shadow { nullptr };
    QVBoxLayout* m_content_layout { nullptr };
    QVBoxLayout* m_header_layout { nullptr };
    QHBoxLayout* m_button_layout { nullptr };
    bool m_is_updating_chrome_style { false };
};

// A label that shows its text as it is, never as markup, and wraps it even within a long word.
QLabel* create_card_dialog_label(QString const& text, QWidget* parent);

// Tells the user something that needs no answer.
void show_notice_dialog(QWidget* parent, QString const& window_title, QString const& title, QString const& text);

}
