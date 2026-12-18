/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DisplaySourcePicker.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/Theme.h>

#include <QHBoxLayout>
#include <QHideEvent>
#include <QKeyEvent>
#include <QLabel>
#include <QListWidget>
#include <QPushButton>
#include <QShowEvent>
#include <QTimer>
#include <QVBoxLayout>

namespace Ladybird {

static constexpr int DISPLAY_SOURCE_PICKER_WIDTH = 352;
static constexpr int DISPLAY_SOURCE_ROW_HEIGHT = 30;
static constexpr int DISPLAY_SOURCE_ROWS_SHOWN_AT_ONCE = 8;
// The index of the source that a row of the list shows, which a heading has none of.
static constexpr int SOURCE_INDEX_ROLE = Qt::UserRole;

static QString host_and_port(URL::Origin const& origin)
{
    auto host = qstring_from_ak_string(origin.host().serialize());
    if (auto port = origin.port(); port.has_value())
        host = QStringLiteral("%1:%2").arg(host).arg(*port);
    return host;
}

QString DisplaySourcePicker::requester_name(URL::Origin const& origin_of_asking_document, URL::Origin const& top_level_origin, bool tab_shows_a_file)
{
    auto site_of_tab = QStringLiteral("this page");
    if (tab_shows_a_file)
        site_of_tab = QStringLiteral("this file");
    else if (!top_level_origin.is_opaque())
        site_of_tab = host_and_port(top_level_origin);
    // NB: A document of an opaque origin has no host to name it by, and asks only from a file.
    if (origin_of_asking_document.is_opaque())
        return site_of_tab;
    auto asking_site = host_and_port(origin_of_asking_document);
    if (asking_site == site_of_tab)
        return site_of_tab;
    return QStringLiteral("%1, embedded in %2").arg(asking_site, site_of_tab);
}

// The picker is laid out like the other prompts of the browser: an icon in a tile before the title, the sources below
// it, each kind under a heading, and the answers at the bottom, of which sharing is the primary one.
DisplaySourcePicker::DisplaySourcePicker(QWidget* parent, QString const& requester, Vector<DisplaySource> sources)
    : Popover(parent)
    , m_sources(AK::move(sources))
{
    setAccessibleName("Share your screen");
    card().setObjectName("LadybirdDisplaySourcePicker");
    card().setFixedWidth(DISPLAY_SOURCE_PICKER_WIDTH);

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(16, 16, 16, 16);
    layout->setSpacing(6);

    auto* header = new QHBoxLayout;
    header->setSpacing(12);
    m_icon_tile = new QLabel(&card());
    m_icon_tile->setObjectName("LadybirdDisplaySourcePickerIcon");
    m_icon_tile->setFixedSize(32, 32);
    m_icon_tile->setAlignment(Qt::AlignCenter);
    header->addWidget(m_icon_tile, 0, Qt::AlignTop);
    auto* title = new QLabel(QStringLiteral("Choose what to share with %1").arg(requester), &card());
    title->setObjectName("LadybirdDisplaySourcePickerTitle");
    title->setTextFormat(Qt::PlainText);
    title->setWordWrap(true);
    header->addWidget(title, 1);
    layout->addLayout(header);
    layout->addSpacing(8);

    m_list = new QListWidget(&card());
    m_list->setObjectName("LadybirdDisplaySourcePickerList");
    m_list->setAccessibleName("Screens and windows");
    m_list->setSelectionMode(QAbstractItemView::SingleSelection);
    m_list->setUniformItemSizes(true);
    m_list->setTextElideMode(Qt::ElideMiddle);
    m_list->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_list->setFrameShape(QFrame::NoFrame);
    add_group(QStringLiteral("Screens"), ScreenCapture::SurfaceKind::Monitor);
    add_group(QStringLiteral("Windows"), ScreenCapture::SurfaceKind::Window);
    auto shown_rows = min(m_list->count(), DISPLAY_SOURCE_ROWS_SHOWN_AT_ONCE);
    m_list->setFixedHeight(shown_rows * DISPLAY_SOURCE_ROW_HEIGHT + 4);
    m_list->setVisible(!m_sources.is_empty());
    layout->addWidget(m_list);

    auto* empty = new QLabel(QStringLiteral("There is no screen or window to share."), &card());
    empty->setObjectName("LadybirdDisplaySourcePickerEmpty");
    empty->setWordWrap(true);
    empty->setVisible(m_sources.is_empty());
    layout->addWidget(empty);

    layout->addSpacing(8);
    auto* buttons = new QHBoxLayout;
    buttons->setSpacing(8);
    buttons->addStretch(1);
    auto* cancel = new QPushButton(QStringLiteral("Cancel"), &card());
    cancel->setObjectName("LadybirdDisplaySourcePickerCancel");
    // NB: The platform style lays out a push button by a frame of its own rather than by the button, which would make it
    //     overlap its neighbors.
    cancel->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    buttons->addWidget(cancel);
    m_share_button = new QPushButton(QStringLiteral("Share"), &card());
    m_share_button->setObjectName("LadybirdDisplaySourcePickerShare");
    m_share_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_share_button->setEnabled(false);
    buttons->addWidget(m_share_button);
    layout->addLayout(buttons);

    QObject::connect(cancel, &QPushButton::clicked, this, [this] { finish({}); });
    QObject::connect(m_share_button, &QPushButton::clicked, this, [this] { finish(selected_source()); });
    QObject::connect(m_list, &QListWidget::itemSelectionChanged, this, [this] {
        m_share_button->setEnabled(selected_source().has_value());
    });
    // A double click on a row shares it, and so does Return, which a list takes as activating its row on some platforms
    // only.
    QObject::connect(m_list, &QListWidget::itemDoubleClicked, this, [this](QListWidgetItem* item) {
        if (item->data(SOURCE_INDEX_ROLE).isValid())
            finish(selected_source());
    });
    m_list->installEventFilter(this);

    update_icon();
    adjustSize();
}

void DisplaySourcePicker::add_group(QString const& heading, ScreenCapture::SurfaceKind kind)
{
    QListWidgetItem* heading_item = nullptr;
    for (size_t index = 0; index < m_sources.size(); ++index) {
        auto const& source = m_sources[index];
        if (source.kind != kind)
            continue;
        if (!heading_item) {
            heading_item = new QListWidgetItem(heading, m_list);
            // NB: A heading can be neither selected nor reached with the keyboard.
            heading_item->setFlags(Qt::NoItemFlags);
            heading_item->setSizeHint(QSize(0, DISPLAY_SOURCE_ROW_HEIGHT));
        }
        auto label = qstring_from_ak_string(source.label);
        auto* item = new QListWidgetItem(label, m_list);
        item->setToolTip(label);
        item->setData(SOURCE_INDEX_ROLE, static_cast<qulonglong>(index));
        item->setSizeHint(QSize(0, DISPLAY_SOURCE_ROW_HEIGHT));
    }
}

Optional<DisplaySource const&> DisplaySourcePicker::selected_source() const
{
    auto selected_items = m_list->selectedItems();
    if (selected_items.size() != 1)
        return {};
    auto index = selected_items.first()->data(SOURCE_INDEX_ROLE);
    if (!index.isValid() || index.toULongLong() >= m_sources.size())
        return {};
    return m_sources[index.toULongLong()];
}

void DisplaySourcePicker::update_chrome_style(QPalette const& palette)
{
    setPalette(palette);
    setStyleSheet(ChromeStyle::display_source_picker_style_sheet(palette));
    update_icon();
}

void DisplaySourcePicker::update_icon()
{
    m_icon_tile->setPixmap(create_chrome_icon(ChromeIcon::Display, Theme::panel().link).pixmap(QSize(18, 18), devicePixelRatioF()));
}

void DisplaySourcePicker::suspend()
{
    m_suspended = true;
    hide();
}

void DisplaySourcePicker::resume()
{
    m_suspended = false;
    if (!m_finished)
        show();
}

void DisplaySourcePicker::withdraw()
{
    m_finished = true;
    hide();
}

bool DisplaySourcePicker::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_list && event->type() == QEvent::KeyPress) {
        auto key = static_cast<QKeyEvent*>(event)->key();
        if (key == Qt::Key_Return || key == Qt::Key_Enter) {
            if (auto source = selected_source(); source.has_value())
                finish(source);
            return true;
        }
        // The list makes its first source current as it takes the focus, without selecting it, so the first arrow key
        // selects that source rather than moving past it.
        if ((key == Qt::Key_Down || key == Qt::Key_Up) && m_list->selectedItems().isEmpty()) {
            if (auto* item = m_list->currentItem(); item && item->data(SOURCE_INDEX_ROLE).isValid()) {
                item->setSelected(true);
                return true;
            }
        }
    }
    return Popover::eventFilter(watched, event);
}

void DisplaySourcePicker::keyPressEvent(QKeyEvent* event)
{
    if (event->key() == Qt::Key_Escape) {
        finish({});
        return;
    }
    Popover::keyPressEvent(event);
}

void DisplaySourcePicker::showEvent(QShowEvent* event)
{
    Popover::showEvent(event);
    if (m_sources.is_empty())
        findChild<QPushButton*>(QStringLiteral("LadybirdDisplaySourcePickerCancel"))->setFocus();
    else
        m_list->setFocus();
    if (on_shown)
        on_shown();
}

void DisplaySourcePicker::hideEvent(QHideEvent* event)
{
    Popover::hideEvent(event);

    // A popover hides itself when the user clicks outside it, which cancels the choice. Qt also closes a popup as its
    // window goes inactive, before it says so, so the picker waits a turn to see whether it was suspended instead.
    if (m_suspended || m_finished)
        return;
    QTimer::singleShot(0, this, [this] {
        if (!m_suspended && !isVisible())
            finish({});
    });
}

void DisplaySourcePicker::finish(Optional<DisplaySource const&> source)
{
    if (m_finished)
        return;
    m_finished = true;
    hide();
    if (on_answer)
        on_answer(source.copy());
}

}
