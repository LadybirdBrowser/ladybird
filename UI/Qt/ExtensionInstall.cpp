/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/Application.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/MacWindow.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>

#include <QApplication>
#include <QDialog>
#include <QEvent>
#include <QFrame>
#include <QGraphicsDropShadowEffect>
#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QScreen>
#include <QScrollArea>
#include <QTextBoundaryFinder>
#include <QToolButton>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int CARD_WIDTH = 440;
static constexpr int CARD_PADDING = 20;
static constexpr int MINIMUM_PERMISSION_LIST_HEIGHT = 80;
static constexpr int MAXIMUM_PERMISSION_LIST_HEIGHT = 320;
// The clear room around the card for its shadow, which falls downward.
static constexpr QMargins CARD_SHADOW_MARGINS { 68, 40, 68, 100 };

static QWidget* dialog_parent()
{
    return Application::the().active_window_if_any();
}

void choose_extension_to_install()
{
    Application::show_open_file_picker(dialog_parent(), "Install Extension", "Extensions (*.xpi *.zip);;All Files (*)", [](QUrl const& file) {
        if (!file.isLocalFile())
            return;
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_install_extension_from_file(ak_byte_string_from_qstring(file.toLocalFile()));
    });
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
        heading->setObjectName("LadybirdExtensionDialogHeading");
        layout.addWidget(heading);
        for (auto const& line : group.lines) {
            auto* label = plain_label(QString("\u2022 %1").arg(qstring_from_ak_string(line)), parent);
            label->setContentsMargins(12, 0, 0, 0);
            layout.addWidget(label);
        }
    }
}

// A box that lists what an extension may do in full. It is as tall as the list, up to a limit past which it scrolls.
class PermissionList final : public QScrollArea {
public:
    AK_ALLOC_WITH_KMALLOC;

    PermissionList(QWidget* parent, QString const& intro, Vector<Hub::ExtensionPermissionGroup> const& groups)
        : QScrollArea(parent)
    {
        setObjectName("LadybirdExtensionDialogList");
        setWidgetResizable(true);
        setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        viewport()->setObjectName("LadybirdExtensionDialogListViewport");

        auto* content = new QWidget(this);
        content->setObjectName("LadybirdExtensionDialogListContent");
        m_layout = new QVBoxLayout(content);
        m_layout->setContentsMargins(9, 7, 9, 7);
        m_layout->setSpacing(6);
        m_layout->addWidget(plain_label(intro, content));
        add_permission_groups(*m_layout, content, groups);
        m_layout->addStretch();
        setWidget(content);
    }

    // Adds groups that are only shown once the user asks for them.
    void add_collapsed_groups(QString const& title, Vector<Hub::ExtensionPermissionGroup> const& groups)
    {
        m_toggle = new QToolButton(widget());
        m_toggle->setObjectName("LadybirdExtensionDialogToggle");
        m_toggle->setText(title);
        m_toggle->setCheckable(true);
        m_toggle->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);

        auto* collapsed = new QWidget(widget());
        auto* collapsed_layout = new QVBoxLayout(collapsed);
        collapsed_layout->setContentsMargins(0, 0, 0, 0);
        collapsed_layout->setSpacing(m_layout->spacing());
        add_permission_groups(*collapsed_layout, collapsed, groups);
        collapsed->hide();

        // The stretch stays last.
        m_layout->insertWidget(m_layout->count() - 1, m_toggle);
        m_layout->insertWidget(m_layout->count() - 1, collapsed);
        QObject::connect(m_toggle, &QToolButton::toggled, this, [this, collapsed](bool checked) {
            collapsed->setVisible(checked);
            update_icon();
        });
        update_icon();
    }

    void set_height_limit(int height_limit)
    {
        m_height_limit = height_limit;
        updateGeometry();
    }

    void update_icon()
    {
        if (m_toggle)
            m_toggle->setIcon(create_chrome_icon(m_toggle->isChecked() ? ChromeIcon::ChevronUp : ChromeIcon::ChevronDown, Theme::panel().body));
    }

    virtual bool hasHeightForWidth() const override { return true; }

    virtual int heightForWidth(int width) const override
    {
        // These are the border and the padding of the box.
        auto margins = contentsMargins();
        auto content_width = width - margins.left() - margins.right();
        return min(m_layout->totalHeightForWidth(content_width) + margins.top() + margins.bottom(), m_height_limit);
    }

private:
    virtual bool event(QEvent* event) override
    {
        // The list asks for a new layout as its contents change, such as when the collapsed groups are shown.
        if (event->type() == QEvent::LayoutRequest)
            updateGeometry();
        return QScrollArea::event(event);
    }

    QVBoxLayout* m_layout { nullptr };
    QToolButton* m_toggle { nullptr };
    int m_height_limit { MAXIMUM_PERMISSION_LIST_HEIGHT };
};

// A dialog that looks like the popovers, a card in a clear window. Unlike a popover, it stays open until the user
// answers it, so it blocks its window and casts the deeper shadow of a dialog.
class ExtensionDialog final : public QDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    ExtensionDialog(QString const& window_title, QString const& title)
        : QDialog(dialog_parent(), Qt::Dialog | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint)
    {
        setAttribute(Qt::WA_DeleteOnClose);
        setAttribute(Qt::WA_TranslucentBackground);
        // On macOS, QDialog::open() replaces all window flags of a dialog that is not window modal yet. The window
        // would get a frame, and with it a background and a shadow of its own behind the card.
        setWindowModality(Qt::WindowModal);
        setWindowTitle(window_title);

        auto* window_layout = new QVBoxLayout(this);
        window_layout->setContentsMargins(CARD_SHADOW_MARGINS);
        // The window has no frame to resize it by, so it always takes the size of its contents.
        window_layout->setSizeConstraint(QLayout::SetFixedSize);

        m_card = new QFrame(this);
        m_card->setObjectName("LadybirdExtensionDialog");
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
        auto* title_label = plain_label(title, m_card);
        title_label->setObjectName("LadybirdExtensionDialogTitle");
        m_header_layout->addWidget(title_label);
    }

    void add_subtitle(QString const& text)
    {
        auto* label = plain_label(text, m_card);
        label->setObjectName("LadybirdExtensionDialogSubtitle");
        m_header_layout->addWidget(label);
    }

    void add_text(QString const& text)
    {
        auto* label = plain_label(text, m_card);
        label->setObjectName("LadybirdExtensionDialogText");
        m_content_layout->addWidget(label);
    }

    PermissionList& add_permission_list(QString const& intro, Vector<Hub::ExtensionPermissionGroup> const& groups)
    {
        m_permission_list = new PermissionList(m_card, intro, groups);
        m_content_layout->addWidget(m_permission_list);
        return *m_permission_list;
    }

    QCheckBox& add_check_box(QString const& text)
    {
        auto* check_box = new PopoverCheckBox(text, m_card);
        check_box->setObjectName("LadybirdExtensionDialogCheckBox");
        m_content_layout->addWidget(check_box, 0, Qt::AlignLeft);
        return *check_box;
    }

    // Adds the button that closes the dialog without doing anything. It is the default answer, so that a key pressed by
    // mistake as the dialog appears changes nothing. Escape does the same, as it rejects the dialog.
    QPushButton& add_dismiss_button(QString const& text)
    {
        auto& button = add_button(text, "LadybirdExtensionDialogDismissButton");
        button.setAutoDefault(true);
        button.setDefault(true);
        button.setFocus();
        QObject::connect(&button, &QPushButton::clicked, this, &QDialog::reject);
        return button;
    }

    enum class IsPrimary : bool {
        No,
        Yes,
    };

    // Adds the button that accepts. Enter presses it only while it has the focus, which the user has to move to it, even
    // if it is the primary button.
    QPushButton& add_accept_button(QString const& text, IsPrimary is_primary)
    {
        auto& button = add_button(text, "LadybirdExtensionDialogAcceptButton");
        button.setProperty("primary", is_primary == IsPrimary::Yes);
        button.setAutoDefault(true);
        QObject::connect(&button, &QPushButton::clicked, this, &QDialog::accept);
        return button;
    }

    void present()
    {
        update_chrome_style();
        fit_permission_list_to_screen();
#if defined(AK_OS_MACOS)
        open_appkit_sheet_without_background(*this);
#else
        open();
#endif
    }

private:
    // The user cannot resize the window, so on a short screen, the list scrolls sooner to keep the buttons in reach. The
    // other texts are never long enough to need this.
    void fit_permission_list_to_screen()
    {
        if (!m_permission_list)
            return;

        // The style sheet sets fonts and margins, which count only once it is applied.
        ensurePolished();
        auto list_height = m_permission_list->heightForWidth(CARD_WIDTH - (2 * CARD_PADDING));
        auto height_around_list = layout()->totalSizeHint().height() - list_height;
        auto const* screen = parentWidget() ? parentWidget()->screen() : this->screen();
        auto available_height = screen->availableGeometry().height() - height_around_list;
        m_permission_list->set_height_limit(clamp(available_height, MINIMUM_PERMISSION_LIST_HEIGHT, MAXIMUM_PERMISSION_LIST_HEIGHT));
        // The window would otherwise open in the size measured above, and only then shrink.
        m_card->layout()->activate();
    }

    QPushButton& add_button(QString const& text, char const* object_name)
    {
        auto* button = new QPushButton(text, m_card);
        button->setObjectName(object_name);
        // The platform style lays out a push button by a frame of its own rather than by the button, which would make it
        // overlap its neighbors.
        button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        m_button_layout->addWidget(button);
        return *button;
    }

    virtual bool event(QEvent* event) override
    {
        if (event->type() == QEvent::PaletteChange)
            update_chrome_style();
        return QDialog::event(event);
    }

    void update_chrome_style()
    {
        if (m_is_updating_chrome_style)
            return;

        m_is_updating_chrome_style = true;
        auto style_sheet = ChromeStyle::extension_dialog_style_sheet(palette());
        if (styleSheet() != style_sheet)
            setStyleSheet(style_sheet);
        m_card_shadow->setColor(QColor(0, 0, 0, Theme::is_dark() ? 140 : 56));
        if (m_permission_list)
            m_permission_list->update_icon();
        m_is_updating_chrome_style = false;
    }

    QFrame* m_card { nullptr };
    QGraphicsDropShadowEffect* m_card_shadow { nullptr };
    QVBoxLayout* m_content_layout { nullptr };
    QVBoxLayout* m_header_layout { nullptr };
    QHBoxLayout* m_button_layout { nullptr };
    PermissionList* m_permission_list { nullptr };
    bool m_is_updating_chrome_style { false };
};

// NB: Everything that the prompt shows comes from the Hub, which words it and names what the package asks for in it, so
//     all of it is plain text, which is never read as markup.
void show_extension_install_prompt(Hub::ExtensionInstallPrompt const& prompt)
{
    auto request_id = prompt.request_id;

    auto const* title_text = prompt.is_update ? "Update Extension" : "Add Extension";
    auto* dialog = new ExtensionDialog(prompt.is_reapproval ? "Review Extension" : title_text, qstring_from_ak_string(prompt.title));
    dialog->add_subtitle(qstring_from_ak_string(prompt.version_line));

    auto& permission_list = dialog->add_permission_list(qstring_from_ak_string(prompt.intro), prompt.groups);
    // What an update keeps was accepted before, so it is shown once asked for, after what is new.
    if (prompt.kept_intro.has_value())
        permission_list.add_collapsed_groups(qstring_from_ak_string(*prompt.kept_intro), prompt.kept_groups);

    if (prompt.replaces_folder_copy)
        dialog->add_text("Replaces the copy loaded from a folder and erases its data.");
    dialog->add_text(qstring_from_ak_string(prompt.notice));

    auto* confirm = prompt.is_signed ? nullptr : &dialog->add_check_box("I trust this extension");
    dialog->add_dismiss_button("Cancel");
    auto const* action = prompt.is_update ? "Update" : "Add";
    auto& accept_button = dialog->add_accept_button(prompt.is_reapproval ? "Allow" : action, ExtensionDialog::IsPrimary::Yes);
    if (confirm) {
        accept_button.setEnabled(false);
        QObject::connect(confirm, &QCheckBox::toggled, &accept_button, &QPushButton::setEnabled);
    }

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
    dialog->present();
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

    // FIXME: Words for the user.
    auto* dialog = new ExtensionDialog("Extension Permissions", qstring_from_ak_string(prompt.title));
    dialog->setObjectName(permission_prompt_name(request_id));
    dialog->add_permission_list(qstring_from_ak_string(prompt.intro), prompt.groups);

    // FIXME: Words for the user.
    dialog->add_dismiss_button("Deny");
    dialog->add_accept_button("Allow", ExtensionDialog::IsPrimary::No);

    QObject::connect(dialog, &QDialog::accepted, dialog, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_permission_prompt(request_id, true);
    });
    // NB: A prompt that goes away unanswered denies. The Hub ignores the answer to a prompt that was answered already.
    QObject::connect(dialog, &QObject::destroyed, [request_id] {
        if (auto* hub = HubConnection::the_if_connected())
            hub->async_answer_extension_permission_prompt(request_id, false);
    });
    dialog->present();
}

void show_extension_notice(String const& title, String const& text)
{
    auto* dialog = new ExtensionDialog("Extensions", qstring_from_ak_string(title));
    dialog->add_text(qstring_from_ak_string(text));
    dialog->add_dismiss_button("OK");
    dialog->present();
}

}
