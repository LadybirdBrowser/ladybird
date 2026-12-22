/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/Application.h>
#include <UI/Qt/CardDialog.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/ExtensionInstall.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>

#include <QApplication>
#include <QDir>
#include <QEvent>
#include <QFileDialog>
#include <QFrame>
#include <QLabel>
#include <QPushButton>
#include <QScreen>
#include <QScrollArea>
#include <QToolButton>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int MINIMUM_PERMISSION_LIST_HEIGHT = 80;
static constexpr int MAXIMUM_PERMISSION_LIST_HEIGHT = 320;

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

// Adds the groups to the layout, each with its heading and then its lines.
static void add_permission_groups(QVBoxLayout& layout, QWidget* parent, Vector<Hub::ExtensionPermissionGroup> const& groups)
{
    for (auto const& group : groups) {
        auto* heading = create_card_dialog_label(qstring_from_ak_string(group.heading), parent);
        heading->setObjectName("LadybirdExtensionDialogHeading");
        layout.addWidget(heading);
        for (auto const& line : group.lines) {
            auto* label = create_card_dialog_label(QString("\u2022 %1").arg(qstring_from_ak_string(line)), parent);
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
        m_layout->addWidget(create_card_dialog_label(intro, content));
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

class ExtensionDialog final : public CardDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    ExtensionDialog(QString const& window_title, QString const& title)
        : CardDialog(dialog_parent(), window_title, title)
    {
    }

    PermissionList& add_permission_list(QString const& intro, Vector<Hub::ExtensionPermissionGroup> const& groups)
    {
        m_permission_list = new PermissionList(&card(), intro, groups);
        content_layout().addWidget(m_permission_list);
        return *m_permission_list;
    }

    QCheckBox& add_check_box(QString const& text)
    {
        auto* check_box = new PopoverCheckBox(text, &card());
        check_box->setObjectName("LadybirdExtensionDialogCheckBox");
        content_layout().addWidget(check_box, 0, Qt::AlignLeft);
        return *check_box;
    }

private:
    virtual QString content_style_sheet() const override { return ChromeStyle::extension_dialog_style_sheet(palette()); }

    virtual void chrome_style_changed() override
    {
        if (m_permission_list)
            m_permission_list->update_icon();
    }

    // The user cannot resize the window, so on a short screen, the list scrolls sooner to keep the buttons in reach. The
    // other texts are never long enough to need this.
    virtual void will_open() override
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
        card().layout()->activate();
    }

    PermissionList* m_permission_list { nullptr };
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
    // The user did not start this, unlike an install. The extension asks by itself, so the answers look equal.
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
    show_notice_dialog(dialog_parent(), "Extensions", qstring_from_ak_string(title), qstring_from_ak_string(text));
}

}
