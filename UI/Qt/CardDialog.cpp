/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/CardDialog.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/MacWindow.h>
#include <UI/Qt/Theme.h>

#include <QEvent>
#include <QFrame>
#include <QGraphicsDropShadowEffect>
#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QTextBoundaryFinder>
#include <QVBoxLayout>

namespace Ladybird {

// The clear room around the card for its shadow, which falls downward.
static constexpr QMargins CARD_SHADOW_MARGINS { 68, 40, 68, 100 };

// A label wraps only between words, so a word wider than the dialog, as one that a package names, would be cut off. A
// zero-width space before each character of a long word past its start lets the label wrap it anywhere.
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

QLabel* create_card_dialog_label(QString const& text, QWidget* parent)
{
    auto* label = new QLabel(parent);
    label->setTextFormat(Qt::PlainText);
    label->setWordWrap(true);
    // The text cannot be selected, so that the zero-width spaces are never copied with it.
    label->setTextInteractionFlags(Qt::NoTextInteraction);
    label->setText(with_breaks_in_long_words(text));
    return label;
}

CardDialog::CardDialog(QWidget* parent, QString const& window_title, QString const& title)
    : QDialog(parent, Qt::Dialog | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint)
{
    setAttribute(Qt::WA_DeleteOnClose);
    setAttribute(Qt::WA_TranslucentBackground);
    // On macOS, QDialog::open() replaces all window flags of a dialog that is not window modal yet. The window would get
    // a frame, and with it a background and a shadow of its own behind the card.
    setWindowModality(Qt::WindowModal);
    setWindowTitle(window_title);

    auto* window_layout = new QVBoxLayout(this);
    window_layout->setContentsMargins(CARD_SHADOW_MARGINS);
    // The window has no frame to resize it by, so it always takes the size of its contents.
    window_layout->setSizeConstraint(QLayout::SetFixedSize);

    m_card = new QFrame(this);
    m_card->setObjectName("LadybirdCardDialog");
    m_card->setFixedWidth(CARD_WIDTH);
    m_card_shadow = new QGraphicsDropShadowEffect(m_card);
    m_card_shadow->setBlurRadius(ChromeStyle::drop_shadow_blur_radius(40));
    m_card_shadow->setOffset(0, 18);
    m_card->setGraphicsEffect(m_card_shadow);
    window_layout->addWidget(m_card);

    auto* card_layout = new QVBoxLayout(m_card);
    card_layout->setContentsMargins(CARD_PADDING, CARD_PADDING, CARD_PADDING, CARD_PADDING);
    card_layout->setSpacing(16);
    m_content_layout = new QVBoxLayout;
    m_content_layout->setSpacing(12);
    card_layout->addLayout(m_content_layout);
    m_button_layout = new QHBoxLayout;
    m_button_layout->setSpacing(8);
    m_button_layout->addStretch();
    card_layout->addLayout(m_button_layout);

    m_header_layout = new QVBoxLayout;
    m_header_layout->setSpacing(4);
    m_content_layout->addLayout(m_header_layout);
    auto* title_label = create_card_dialog_label(title, m_card);
    title_label->setObjectName("LadybirdCardDialogTitle");
    m_header_layout->addWidget(title_label);
}

void CardDialog::add_subtitle(QString const& text)
{
    auto* label = create_card_dialog_label(text, m_card);
    label->setObjectName("LadybirdCardDialogSubtitle");
    m_header_layout->addWidget(label);
}

void CardDialog::add_text(QString const& text)
{
    auto* label = create_card_dialog_label(text, m_card);
    label->setObjectName("LadybirdCardDialogText");
    m_content_layout->addWidget(label);
}

QPushButton& CardDialog::add_dismiss_button(QString const& text)
{
    auto& button = add_button(text, "LadybirdCardDialogDismissButton");
    button.setDefault(true);
    button.setFocus();
    QObject::connect(&button, &QPushButton::clicked, this, &QDialog::reject);
    return button;
}

QPushButton& CardDialog::add_accept_button(QString const& text, IsPrimary is_primary)
{
    auto& button = add_button(text, "LadybirdCardDialogAcceptButton");
    button.setProperty("primary", is_primary == IsPrimary::Yes);
    QObject::connect(&button, &QPushButton::clicked, this, &QDialog::accept);
    return button;
}

QPushButton& CardDialog::add_button(QString const& text, char const* object_name)
{
    auto* button = new QPushButton(text, m_card);
    button->setObjectName(object_name);
    button->setAutoDefault(true);
    // The platform style lays out a push button by a frame of its own rather than by the button, which would make it
    // overlap its neighbors.
    button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_button_layout->addWidget(button);
    return *button;
}

void CardDialog::present()
{
    update_chrome_style();
    will_open();
#if defined(AK_OS_MACOS)
    open_appkit_sheet_without_background(*this);
#else
    open();
#endif
}

bool CardDialog::event(QEvent* event)
{
    if (event->type() == QEvent::PaletteChange)
        update_chrome_style();
    return QDialog::event(event);
}

void CardDialog::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;

    m_is_updating_chrome_style = true;
    auto style_sheet = ChromeStyle::card_dialog_style_sheet(palette()) + content_style_sheet();
    if (styleSheet() != style_sheet)
        setStyleSheet(style_sheet);
    m_card_shadow->setColor(QColor(0, 0, 0, Theme::is_dark() ? 140 : 56));
    chrome_style_changed();
    m_is_updating_chrome_style = false;
}

void show_notice_dialog(QWidget* parent, QString const& window_title, QString const& title, QString const& text)
{
    auto* dialog = new CardDialog(parent, window_title, title);
    dialog->add_text(text);
    dialog->add_dismiss_button("OK");
    dialog->present();
}

}
