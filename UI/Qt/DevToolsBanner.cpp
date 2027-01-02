/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DevToolsBanner.h>
#include <UI/Qt/StringUtils.h>

#include <QEvent>
#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>

#if defined(AK_OS_LINUX)
#    include <LibFileSystem/FileSystem.h>
#endif

namespace Ladybird {

static bool can_launch_client()
{
#if defined(AK_OS_LINUX)
    // A Flatpak sees none of the applications installed on the host, so it has no Firefox to open as the client. It
    // could start one only through Flatpak's host commands, which escape the sandbox.
    static bool const is_inside_flatpak = FileSystem::exists("/.flatpak-info"sv);
    return !is_inside_flatpak;
#else
    return true;
#endif
}

DevToolsBanner::DevToolsBanner(QWidget* parent)
    : QWidget(parent)
{
    setObjectName("LadybirdDevToolsBanner");
    setAttribute(Qt::WA_StyledBackground);
    setSizePolicy(QSizePolicy::Preferred, QSizePolicy::Fixed);
    update_chrome_style();

    auto* layout = new QHBoxLayout(this);
    layout->setContentsMargins(12, 3, 12, 3);
    layout->setSpacing(6);

    m_label = new QLabel(this);
    layout->addWidget(m_label);

    auto* help_link = new QPushButton("Learn more", this);
    help_link->setObjectName("LadybirdDevToolsBannerLink");
    help_link->setCursor(Qt::PointingHandCursor);
    connect(help_link, &QPushButton::clicked, this, &DevToolsBanner::help_requested);
    layout->addWidget(help_link);
    layout->addStretch();

    if (can_launch_client()) {
        auto* launch_client_button = new QPushButton("Open client", this);
        connect(launch_client_button, &QPushButton::clicked, this, &DevToolsBanner::launch_client_requested);
        layout->addWidget(launch_client_button);
    }

    auto* disable_button = new QPushButton("Disable", this);
    connect(disable_button, &QPushButton::clicked, this, &DevToolsBanner::disable_requested);
    layout->addWidget(disable_button);
}

void DevToolsBanner::set_port(u16 port)
{
    m_label->setText(qformatted("Remote debugging is allowed on port {}", port));
}

bool DevToolsBanner::event(QEvent* event)
{
    if (event->type() == QEvent::PaletteChange)
        update_chrome_style();

    return QWidget::event(event);
}

void DevToolsBanner::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;

    m_is_updating_chrome_style = true;
    setStyleSheet(ChromeStyle::devtools_banner_style_sheet(palette()));
    m_is_updating_chrome_style = false;
}

}
