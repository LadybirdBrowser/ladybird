/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Matthew Costa <ucosty@gmail.com>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/BrowserVersion.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/Utilities.h>
#include <LibWebView/WebUI.h>
#include <UI/Qt/Application.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/DialogLifetime.h>
#include <UI/Qt/JavaScriptDialog.h>
#include <UI/Qt/PageCover.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/WebContentView.h>

#include <QCalendarWidget>
#include <QColorDialog>
#include <QCursor>
#include <QDialog>
#include <QDialogButtonBox>
#include <QFileDialog>
#include <QLocale>
#include <QMessageBox>
#include <QMimeDatabase>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QPushButton>
#include <QTextCharFormat>
#include <QTimeEdit>
#include <QToolButton>
#include <QVBoxLayout>

namespace Ladybird {

// The calendar's month buttons get chevrons in the palette's text color, since the style's own arrows stay dark in dark
// mode.
enum class ChevronDirection {
    Left,
    Right,
};

static QIcon calendar_month_chevron_icon(QWidget const& widget, ChevronDirection direction)
{
    bool const points_left = direction == ChevronDirection::Left;
    static constexpr int size = 16;
    auto device_pixel_ratio = widget.devicePixelRatioF();
    QPixmap pixmap(QSize(size, size) * device_pixel_ratio);
    pixmap.setDevicePixelRatio(device_pixel_ratio);
    pixmap.fill(Qt::transparent);

    QPainterPath chevron;
    chevron.moveTo(points_left ? 10 : 6, 4);
    chevron.lineTo(points_left ? 6 : 10, 8);
    chevron.lineTo(points_left ? 10 : 6, 12);

    QPainter painter(&pixmap);
    painter.setRenderHint(QPainter::Antialiasing);
    painter.setPen(QPen(widget.palette().color(QPalette::WindowText), 1.75, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
    painter.drawPath(chevron);
    return QIcon(pixmap);
}

PageDialogs::PageDialogs(WebContentView& view, QString popup_extension_name)
    : QObject(&view)
    , m_view(view)
    , m_popup_extension_name(AK::move(popup_extension_name))
{
    m_page_cover = new PageCover(&m_view);
    m_page_cover->on_cover_color_change = [this](Optional<QColor> color) {
        m_view.set_page_cover_color(color);
    };
    m_javascript_dialog = new JavaScriptDialog(&m_view);
    m_javascript_dialog->on_page_dim_change = [this](qreal dim) {
        m_view.set_page_dim(dim);
    };
#ifdef LADYBIRD_QT_USE_VULKAN_WINDOW
    // The dialog dims the page by painting over it, which only shows over a page that Qt paints.
    m_view.add_floating_surface(*m_javascript_dialog, WebContentView::FloatingSurfaceStay::UntilDismissed);
    m_view.add_floating_surface(*m_page_cover, WebContentView::FloatingSurfaceStay::UntilDismissed);
#endif

    connect_javascript_dialogs();
    connect_questions();
    connect_pickers();
}

void PageDialogs::show_the_waiting_authentication_request()
{
    if (!m_waiting_authentication_request.has_value() || m_javascript_dialog->is_open())
        return;
    m_shown_authentication_request.emplace(m_waiting_authentication_request.release_value());
    auto const& request = *m_shown_authentication_request;
    update_page_cover();

    if (on_open)
        on_open();
    auto is_the_site_of_the_tab = request.navigates_top_level_traversable || request.url.origin().is_same_site(m_view.url().origin());
    auto message = is_the_site_of_the_tab
        ? QString("This site is asking you to sign in.")
        : QString("Another site than the one in this tab is asking you to sign in.");
    if (Web::SecureContexts::is_url_potentially_trustworthy(request.url) != Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy)
        message += " Your connection to it is not private.";
    m_javascript_dialog->set_title_icon({});
    m_javascript_dialog->show_authentication(qstring_from_ak_string(request.url.origin().serialize()), message);
}

void PageDialogs::cancel_authentication_request(u64 request_id)
{
    if (m_waiting_authentication_request.has_value() && m_waiting_authentication_request->id == request_id)
        m_waiting_authentication_request.clear();
    if (!m_shown_authentication_request.has_value() || m_shown_authentication_request->id != request_id)
        return;
    m_shown_authentication_request.clear();
    m_javascript_dialog->reset();
}

void PageDialogs::update_page_cover()
{
    // The cover comes with the dialog of the first request, which waits for a dialog of the page to close.
    if (!m_navigation_covers_page)
        m_page_cover->set_covers_page(false);
    else if (m_shown_authentication_request.has_value())
        m_page_cover->set_covers_page(true);
    m_javascript_dialog->set_dims_page(!m_page_cover->covers_page());
}

void PageDialogs::will_open_javascript_dialog(bool show_page_icon)
{
    if (on_open)
        on_open();
    // The page of a dialog that is still open is gone. An answer to it must not go to the next one.
    m_javascript_dialog->reset();
    m_javascript_dialog->set_title_icon(show_page_icon && page_icon ? page_icon() : QIcon {});
}

void PageDialogs::connect_javascript_dialogs()
{
    m_view.on_load_finish = [this](auto const&) {
        m_suppress_javascript_dialogs_until_navigation = false;
    };

    m_view.on_browser_history_traversal_complete = [this] {
        did_commit_navigation();
    };

    auto prepare_dialog = [this](URL::Origin const& origin) {
        auto same_origin = origin.is_same_origin(m_view.url().origin());
        will_open_javascript_dialog(same_origin);
        if (origin.is_opaque())
            return QStringLiteral("This document says");
        if (!same_origin)
            return qformatted("Frame from {} says", qstring_from_ak_string(origin.serialize()));
        if (!m_popup_extension_name.isEmpty())
            return qformatted("{} says", m_popup_extension_name);
        return qformatted("{} says", qstring_from_ak_string(origin.host().serialize()));
    };

    // The browser's own about: pages ask with dialogs before what they do, so their dialogs are never blocked. A page
    // of a site may be about:blank or about:srcdoc, which are no such page.
    auto offer_to_block_further_dialogs = [this] {
        auto const& url = m_view.url();
        if (url.scheme() == "about"sv && WebView::WebUI::page_for_host(url.serialize_path()).has_value())
            return JavaScriptDialog::OfferToBlockFurtherDialogs::No;
        return m_javascript_dialogs_shown_by_document++ > 0 ? JavaScriptDialog::OfferToBlockFurtherDialogs::Yes : JavaScriptDialog::OfferToBlockFurtherDialogs::No;
    };

    // A page that asks while the user is asked to sign in, or while it is covered, is told that its dialog closed.
    auto is_asking_to_sign_in = [this] {
        return m_javascript_dialog->type() == JavaScriptDialog::Type::Authentication;
    };
    auto cannot_ask = [this, is_asking_to_sign_in] {
        return is_asking_to_sign_in() || m_page_cover->covers_page() || !prepare_to_open();
    };

    m_view.on_request_alert = [this, prepare_dialog, offer_to_block_further_dialogs, cannot_ask](auto const& origin, auto const& message, auto reply) {
        if (m_suppress_javascript_dialogs_until_navigation || m_javascript_dialogs_blocked_for_document || cannot_ask()) {
            reply();
            return;
        }
        auto title = prepare_dialog(origin);
        m_dialog_completion = [reply = AK::move(reply)](bool, auto const&) { reply(); };
        m_javascript_dialog->show_alert(title, qstring_from_utf16_string(message), offer_to_block_further_dialogs());
    };

    m_view.on_withdraw_dialog = [this] { withdraw_javascript_dialog(); };
    m_view.on_withdraw_color_picker = [this] { withdraw_color_picker(); };
    m_view.on_withdraw_date_picker = [this] { withdraw_date_picker(); };
    m_view.on_withdraw_file_picker = [this] { withdraw_file_picker(); };

    m_view.on_request_before_unload = [this, is_asking_to_sign_in](auto const& source, auto on_complete) {
        // The user decides whether to leave the page before signing in to another one.
        if (is_asking_to_sign_in())
            m_javascript_dialog->dismiss();
        will_open_javascript_dialog();
        m_dialog_completion = [this, on_complete = AK::move(on_complete)](bool accepted, auto const&) {
            on_complete(accepted);
            if (!accepted) {
                if (!m_preserve_close_retry_state_on_dialog_dismissal)
                    m_already_requested_close = false;
                m_suppress_javascript_dialogs_until_navigation = false;
                m_documents_to_close.clear();
                if (on_before_unload_refused)
                    on_before_unload_refused();
            }
        };
        if (on_before_unload_prompt)
            on_before_unload_prompt();
        m_javascript_dialog->show_before_unload(qstring_from_ak_string(source));
    };

    m_view.on_request_confirm = [this, prepare_dialog, offer_to_block_further_dialogs, cannot_ask](auto const& origin, auto const& message, auto reply) {
        if (m_suppress_javascript_dialogs_until_navigation || m_javascript_dialogs_blocked_for_document || cannot_ask()) {
            reply(false);
            return;
        }
        auto title = prepare_dialog(origin);
        m_dialog_completion = [reply = AK::move(reply)](bool accepted, auto const&) { reply(accepted); };
        m_javascript_dialog->show_confirm(title, qstring_from_utf16_string(message), offer_to_block_further_dialogs());
    };

    m_view.on_request_prompt = [this, prepare_dialog, offer_to_block_further_dialogs, cannot_ask](auto const& origin, auto const& message, auto const& default_, auto reply) {
        if (m_suppress_javascript_dialogs_until_navigation || m_javascript_dialogs_blocked_for_document || cannot_ask()) {
            reply({});
            return;
        }
        auto title = prepare_dialog(origin);
        m_dialog_completion = [reply = AK::move(reply)](bool accepted, auto const& text) {
            reply(accepted ? Optional<Utf16String> { utf16_string_from_qstring(text) } : Optional<Utf16String> {});
        };
        m_javascript_dialog->show_prompt(title, qstring_from_utf16_string(message), qstring_from_utf16_string(default_), offer_to_block_further_dialogs());
    };

    m_view.on_request_set_prompt_text = [this](auto const& message) {
        m_javascript_dialog->set_prompt_text(qstring_from_utf16_string(message));
    };

    m_view.on_request_authentication = [this](auto const& url, bool navigates_top_level_traversable, auto reply) {
        auto request_id = m_next_authentication_request_id++;
        reply.on_cancelled([this, request_id] { cancel_authentication_request(request_id); });
        // The request waits for the dialog of a page to close.
        m_waiting_authentication_request = AuthenticationRequest { request_id, url, navigates_top_level_traversable, AK::move(reply) };
        show_the_waiting_authentication_request();
    };

    m_view.on_page_cover_change = [this](bool is_covered) {
        m_navigation_covers_page = is_covered;
        update_page_cover();
    };

    m_javascript_dialog->on_complete = [this](auto type, bool accepted, auto const& prompt_text, auto const& password) {
        ScopeGuard show_the_waiting_request = [this] { show_the_waiting_authentication_request(); };
        if (m_javascript_dialog->blocks_further_dialogs())
            m_javascript_dialogs_blocked_for_document = true;
        if (type == JavaScriptDialog::Type::Authentication) {
            auto request = m_shown_authentication_request.release_value();
            if (accepted)
                request.reply(utf16_string_from_qstring(prompt_text), utf16_string_from_qstring(password));
            else
                request.reply({}, {});
            return;
        }
        auto complete = AK::move(m_dialog_completion);
        complete(accepted, prompt_text);
    };

    m_view.on_before_browser_initiated_navigation = [this] {
        m_suppress_javascript_dialogs_until_navigation = true;
        m_javascript_dialog->dismiss();
    };

    m_view.on_request_accept_dialog = [this]() {
        // Accepting the dialog that asks the user to sign in would send the credentials in it, which are none.
        if (m_javascript_dialog->type() == JavaScriptDialog::Type::Authentication)
            m_javascript_dialog->dismiss();
        else
            m_javascript_dialog->accept();
    };

    m_view.on_request_dismiss_dialog = [this]() {
        m_javascript_dialog->dismiss();
    };
}

void PageDialogs::connect_questions()
{
    m_view.on_request_paste_confirmation = [this](IPC::Reply<bool> reply) {
        if (on_open)
            on_open();
        if (!m_paste_popover)
            m_paste_popover = new PastePopover(&m_view);
        m_paste_popover->close();
        reply.on_cancelled([this] { m_paste_popover->close(); });
        m_paste_popover->update_chrome_style(m_view.window()->palette());
        m_paste_popover->ask(AK::move(reply));
        m_paste_popover->adjustSize();

        auto anchor = m_view.mapFromGlobal(QCursor::pos());
        if (!m_view.rect().contains(anchor))
            anchor = QPoint(m_view.width() / 2, 0);
        move_popover_below(*m_paste_popover, m_view, PopoverAlignment::Leading, QRect(anchor, QSize(1, 1)));
        m_paste_popover->show();
        m_paste_popover->raise();
    };

    m_view.on_request_external_url_confirmation = [this](auto const& url, auto const& initiator_origin, String const& handler_name, auto on_complete) {
        if (m_javascript_dialog->is_open() || m_color_picker_dialog || m_external_url_confirmation_dialog || !prepare_to_open()) {
            on_complete(false);
            return;
        }

        if (on_open)
            on_open();

        auto initiator = initiator_origin.is_opaque() ? "This page"_string : initiator_origin.serialize();
        if (!m_popup_extension_name.isEmpty() && initiator_origin.is_same_origin(m_view.url().origin()))
            initiator = ak_string_from_qstring(m_popup_extension_name);
        auto application_name = handler_name.is_empty() ? "another application"sv : handler_name.bytes_as_string_view();
        auto title = handler_name.is_empty() ? "Open external application?"_string : MUST(String::formatted("Open {}?", application_name));
        auto message = MUST(String::formatted("{} wants to open a {} link with {}.", initiator, url.scheme(), application_name));
        auto details = MUST(String::formatted("URL: '{}'", url));
        auto open_button_text = handler_name.is_empty() ? "Open"_string : MUST(String::formatted("Open {}", application_name));

        auto* dialog = new QMessageBox(&m_view);
        dialog->setStyleSheet(ChromeStyle::panel_button_style_sheet("QPushButton", ":default"));
        m_external_url_confirmation_dialog = dialog;
        dialog->setAttribute(Qt::WA_DeleteOnClose);
        dialog->setIcon(QMessageBox::Icon::Question);
        dialog->setWindowTitle(qstring_from_ak_string(title));
        dialog->setTextFormat(Qt::PlainText);
        dialog->setText(qstring_from_ak_string(message));
        dialog->setDetailedText(qstring_from_ak_string(details));
        auto* open_button = dialog->addButton(qstring_from_ak_string(open_button_text), QMessageBox::ButtonRole::AcceptRole);
        dialog->addButton(QMessageBox::StandardButton::Cancel);
        dialog->setDefaultButton(QMessageBox::StandardButton::Cancel);

        QObject::connect(dialog, &QDialog::finished, this, [this, dialog = QPointer<QMessageBox> { dialog }, open_button, on_complete = AK::move(on_complete)](auto) mutable {
            auto accepted = dialog && dialog->clickedButton() == open_button;
            if (m_external_url_confirmation_dialog == dialog)
                m_external_url_confirmation_dialog = nullptr;
            on_complete(accepted);
        });

        open_modal_dialog(*dialog);
    };
}

bool PageDialogs::is_asking_user() const
{
    return m_javascript_dialog->is_open() || m_external_url_confirmation_dialog || m_file_picker_dialog || (m_paste_popover && m_paste_popover->isVisible());
}

void PageDialogs::open_modal_dialog(QDialog& dialog)
{
    if (on_open_modal_dialog)
        on_open_modal_dialog(dialog);
    dialog.open();
}

void PageDialogs::connect_pickers()
{
    m_view.on_request_color_picker = [this](u64 picker_id, Color current_color) {
        if (m_color_picker_dialog || !prepare_to_open()) {
            m_view.color_picker_update(picker_id, {}, Web::HTML::ColorPickerUpdateState::Closed);
            return;
        }
        m_color_picker_dialog = new QColorDialog(QColor(current_color.red(), current_color.green(), current_color.blue()), &m_view);

        auto& dialog = *m_color_picker_dialog;
        dialog.setAttribute(Qt::WA_DeleteOnClose);
        dialog.setProperty(PAGE_INPUT_DIALOG_PROPERTY, true);
        dialog.setWindowTitle(BROWSER_NAME);
        dialog.setOption(QColorDialog::ShowAlphaChannel, false);
        QObject::connect(&dialog, &QColorDialog::currentColorChanged, this, [this, picker_id](QColor const& color) {
            m_view.color_picker_update(picker_id, Color(color.red(), color.green(), color.blue()), Web::HTML::ColorPickerUpdateState::Update);
        });

        QObject::connect(m_color_picker_dialog, &QDialog::finished, this, [this, picker_id](auto result) {
            if (result == QDialog::Accepted) {
                auto& dialog = *m_color_picker_dialog;
                m_view.color_picker_update(picker_id, Color(dialog.selectedColor().red(), dialog.selectedColor().green(), dialog.selectedColor().blue()), Web::HTML::ColorPickerUpdateState::Closed);
            } else {
                m_view.color_picker_update(picker_id, {}, Web::HTML::ColorPickerUpdateState::Closed);
            }

            m_color_picker_dialog = nullptr;
        });

        open_modal_dialog(dialog);
    };

    m_view.on_request_date_picker = [this](Utf16String const& input_type, Utf16String const& value, Utf16String const& minimum, Utf16String const& maximum, auto reply) {
        if (m_date_picker_dialog || !prepare_to_open()) {
            reply({});
            return;
        }

        // The values come from the page, so anything that does not parse leaves the picker at its defaults. The page
        // sanitizes the value the picker sends back.
        auto type = qstring_from_utf16_string(input_type);
        bool const picks_date = type != "time";
        bool const picks_time = type == "time" || type == "datetime-local";

        auto parse_date = [&](QString const& string) -> QDate {
            if (type == "month")
                return QDate::fromString(string + "-01", "yyyy-MM-dd");
            if (type == "week") {
                auto parts = string.split("-W");
                if (parts.size() != 2)
                    return {};
                bool year_ok = false;
                bool week_ok = false;
                auto year = parts[0].toInt(&year_ok);
                auto week = parts[1].toInt(&week_ok);
                if (!year_ok || !week_ok)
                    return {};
                // The first ISO week of a year holds January 4th.
                auto january_fourth = QDate(year, 1, 4);
                return january_fourth.addDays(1 - january_fourth.dayOfWeek() + (week - 1) * 7);
            }
            return QDate::fromString(string.left(10), "yyyy-MM-dd");
        };
        auto current_value = qstring_from_utf16_string(value);
        auto current_time = type == "datetime-local" ? current_value.mid(11) : current_value;
        // A value with seconds or a fraction of a second keeps them, so that confirming the picker does not drop them.
        // The "z" format reads and writes one to three digits of the fraction.
        bool const picks_seconds = current_time.length() > 5;
        bool const picks_milliseconds = current_time.contains('.');
        auto const time_format = picks_milliseconds ? QStringLiteral("HH:mm:ss.z")
            : picks_seconds                         ? QStringLiteral("HH:mm:ss")
                                                    : QStringLiteral("HH:mm");
        auto* dialog = new QDialog(&m_view);
        dialog->setStyleSheet(ChromeStyle::panel_button_style_sheet("QDialogButtonBox QPushButton", ":default")
            + ChromeStyle::panel_field_style_sheet("QTimeEdit"));
        m_date_picker_dialog = dialog;
        dialog->setProperty(PAGE_INPUT_DIALOG_PROPERTY, true);
        dialog->setWindowTitle(BROWSER_NAME);
        auto* layout = new QVBoxLayout(dialog);

        QCalendarWidget* calendar = nullptr;
        if (picks_date) {
            calendar = new QCalendarWidget(dialog);
            calendar->setGridVisible(false);
            calendar->setVerticalHeaderFormat(type == "week" ? QCalendarWidget::ISOWeekNumbers : QCalendarWidget::NoVerticalHeader);
            calendar->setFirstDayOfWeek(type == "week" ? Qt::Monday : QLocale().firstDayOfWeek());
            // Draw weekends like other days, rather than in Qt's default red.
            calendar->setWeekdayTextFormat(Qt::Saturday, {});
            calendar->setWeekdayTextFormat(Qt::Sunday, {});
            calendar->setStyleSheet(
                "#qt_calendar_navigationbar { background: transparent; }"
                "#qt_calendar_navigationbar QToolButton { background: transparent; border: none; padding: 2px 6px; font-weight: 600; }"
                "#qt_calendar_navigationbar QToolButton::menu-indicator { image: none; width: 0; }"
                "#qt_calendar_navigationbar QToolButton:hover { background: palette(midlight); border-radius: 4px; }"
                "QCalendarWidget QAbstractItemView { selection-background-color: palette(accent); selection-color: palette(highlighted-text); }");
            if (auto* previous_month = calendar->findChild<QToolButton*>("qt_calendar_prevmonth"))
                previous_month->setIcon(calendar_month_chevron_icon(*calendar, ChevronDirection::Left));
            if (auto* next_month = calendar->findChild<QToolButton*>("qt_calendar_nextmonth"))
                next_month->setIcon(calendar_month_chevron_icon(*calendar, ChevronDirection::Right));
            if (auto date = parse_date(current_value); date.isValid())
                calendar->setSelectedDate(date);
            if (auto date = parse_date(qstring_from_utf16_string(minimum)); date.isValid())
                calendar->setMinimumDate(date);
            if (auto date = parse_date(qstring_from_utf16_string(maximum)); date.isValid())
                calendar->setMaximumDate(date);
            layout->addWidget(calendar);
        }

        QTimeEdit* time_edit = nullptr;
        if (picks_time) {
            time_edit = new QTimeEdit(dialog);
            time_edit->setDisplayFormat(picks_milliseconds ? QStringLiteral("HH:mm:ss.zzz") : time_format);
            if (auto time = QTime::fromString(current_time, time_format); time.isValid())
                time_edit->setTime(time);
            layout->addWidget(time_edit);
        }

        auto* buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel, dialog);
        QObject::connect(buttons, &QDialogButtonBox::accepted, dialog, &QDialog::accept);
        QObject::connect(buttons, &QDialogButtonBox::rejected, dialog, &QDialog::reject);
        layout->addWidget(buttons);

        QObject::connect(dialog, &QDialog::finished, this, [this, dialog, calendar, time_edit, type, time_format, reply = AK::move(reply)](int result) {
            Optional<Utf16String> picked_value;
            if (result == QDialog::Accepted) {
                QString picked;
                if (calendar) {
                    auto date = calendar->selectedDate();
                    if (type == "month") {
                        picked = date.toString("yyyy-MM");
                    } else if (type == "week") {
                        int week_year = 0;
                        auto week = date.weekNumber(&week_year);
                        picked = QString("%1-W%2").arg(week_year, 4, 10, QChar('0')).arg(week, 2, 10, QChar('0'));
                    } else {
                        picked = date.toString("yyyy-MM-dd");
                    }
                }
                if (time_edit) {
                    if (!picked.isEmpty())
                        picked += "T";
                    picked += time_edit->time().toString(time_format);
                }
                picked_value = utf16_string_from_qstring(picked);
            }
            m_date_picker_dialog = nullptr;
            dialog->deleteLater();
            reply(picked_value);
        });

        open_modal_dialog(*dialog);
    };

    m_view.on_request_file_picker = [this](auto const& accepted_file_types, auto allow_multiple_files, auto reply) {
        if (!prepare_to_open()) {
            reply({});
            return;
        }
        if (on_open)
            on_open();
        QStringList accepted_file_filters;
        QMimeDatabase mime_database;

        for (auto const& filter : accepted_file_types.filters) {
            filter.visit(
                [&](Web::HTML::FileFilter::FileType type) {
                    QString title;
                    QString filter;

                    switch (type) {
                    case Web::HTML::FileFilter::FileType::Audio:
                        title = "Audio files";
                        filter = "audio/";
                        break;
                    case Web::HTML::FileFilter::FileType::Image:
                        title = "Image files";
                        filter = "image/";
                        break;
                    case Web::HTML::FileFilter::FileType::Video:
                        title = "Video files";
                        filter = "video/";
                        break;
                    }

                    QStringList extensions;

                    for (auto const& mime_type : mime_database.allMimeTypes()) {
                        if (mime_type.name().startsWith(filter))
                            extensions.append(mime_type.globPatterns());
                    }

                    accepted_file_filters.append(qformatted("{} ({})", title, extensions.join(" ")));
                },
                [&](Web::HTML::FileFilter::MimeType const& filter) {
                    if (auto mime_type = mime_database.mimeTypeForName(qstring_from_utf16_string(filter.value)); mime_type.isValid())
                        accepted_file_filters.append(mime_type.filterString());
                },
                [&](Web::HTML::FileFilter::Extension const& filter) {
                    accepted_file_filters.append(qformatted("*.{}", qstring_from_utf16_string(filter.value)));
                });
        }

        accepted_file_filters.size() > 1 ? accepted_file_filters.prepend("All files (*)") : accepted_file_filters.append("All files (*)");
        auto filters = accepted_file_filters.join(";;");

        auto allow_multiple = allow_multiple_files == Web::HTML::AllowMultipleFiles::Yes;
        auto is_private = m_view.is_private();
        auto directory = qstring_from_ak_string(Application::settings().last_open_directory(is_private));
        auto* dialog = new FileDialog(&m_view, allow_multiple ? "Select files" : "Select file", directory, filters);
        m_file_picker_dialog = dialog;
        dialog->setFileMode(allow_multiple ? QFileDialog::ExistingFiles : QFileDialog::ExistingFile);

        QObject::connect(dialog, &QDialog::finished, this, [this, is_private, dialog = QPointer<QFileDialog> { dialog }, reply = AK::move(reply)](int result) {
            Vector<Web::HTML::SelectedFile> selected_files;

            if (dialog && result == QDialog::Accepted) {
                auto const urls = dialog->selectedUrls();
                if (!urls.isEmpty())
                    Application::remember_open_file(urls.first().toLocalFile(), is_private);
                for (auto const& url : urls) {
                    if (!url.isLocalFile())
                        continue;
                    auto file_path = ak_byte_string_from_qstring(url.toLocalFile());

                    if (auto file = WebView::create_selected_file(file_path); file.is_error())
                        warnln("Unable to open file {}: {}", file_path, file.error());
                    else
                        selected_files.append(file.release_value());
                }
            }

            if (m_file_picker_dialog == dialog)
                m_file_picker_dialog = nullptr;
            reply(selected_files);
        });

        open_modal_dialog(*dialog);
    };
}

void PageDialogs::did_commit_navigation()
{
    m_suppress_javascript_dialogs_until_navigation = false;
    m_javascript_dialogs_shown_by_document = 0;
    m_javascript_dialogs_blocked_for_document = false;
}

void PageDialogs::withdraw_javascript_dialog()
{
    m_dialog_completion = nullptr;
    // The dialog that asks the user to sign in is not the page's to end.
    if (m_javascript_dialog->type() != JavaScriptDialog::Type::Authentication)
        m_javascript_dialog->reset();
    show_the_waiting_authentication_request();
}

void PageDialogs::withdraw_color_picker()
{
    if (!m_color_picker_dialog)
        return;
    auto* dialog = m_color_picker_dialog.data();
    m_color_picker_dialog = nullptr;
    QObject::disconnect(dialog, nullptr, this, nullptr);
    dialog->close();
    dialog->deleteLater();
}

void PageDialogs::withdraw_date_picker()
{
    if (!m_date_picker_dialog)
        return;
    auto* dialog = m_date_picker_dialog.data();
    m_date_picker_dialog = nullptr;
    QObject::disconnect(dialog, nullptr, this, nullptr);
    dialog->close();
    dialog->deleteLater();
}

void PageDialogs::withdraw_file_picker()
{
    if (!m_file_picker_dialog)
        return;
    auto* dialog = m_file_picker_dialog.data();
    m_file_picker_dialog = nullptr;
    QObject::disconnect(dialog, nullptr, this, nullptr);
    dialog->end();
}

void PageDialogs::did_crash()
{
    m_already_requested_close = false;
    m_suppress_javascript_dialogs_until_navigation = false;
    withdraw_javascript_dialog();

    withdraw_color_picker();
    withdraw_date_picker();
    withdraw_file_picker();
    if (m_external_url_confirmation_dialog)
        m_external_url_confirmation_dialog->close();
    if (m_paste_popover)
        m_paste_popover->close();
}

bool PageDialogs::request_close(Function<void(bool)> on_preflight)
{
    m_suppress_javascript_dialogs_until_navigation = true;
    m_preserve_close_retry_state_on_dialog_dismissal = m_already_requested_close;
    m_javascript_dialog->dismiss();
    m_preserve_close_retry_state_on_dialog_dismissal = false;

    if (!m_view.needs_beforeunload_check()) {
        m_view.prepare_for_immediate_close();
        return true;
    }

    // Prevent closing on first request so WebContent can cleanly shutdown (e.g. asking if the user is sure they want
    // to leave, closing WebSocket connections, etc.)
    if (!m_already_requested_close) {
        m_already_requested_close = true;
        if (on_preflight)
            m_view.request_close_preflight(AK::move(on_preflight));
        else
            m_view.request_close();
        return false;
    }

    // If the user has already requested a close, then respect the user's request and just close the page.
    // For example, the WebContent process may not be responding.
    return true;
}

void PageDialogs::request_close_preflight(Function<void(bool)> on_complete)
{
    m_suppress_javascript_dialogs_until_navigation = true;

    if (m_javascript_dialog->type() != JavaScriptDialog::Type::BeforeUnload)
        m_javascript_dialog->dismiss();

    // Even a page without a beforeunload handler can gain a new iframe while the
    // user is deciding whether to stop downloads.
    auto state = m_view.close_preflight_state();
    m_documents_to_close = state.take_document_ids();
    if (!state.needs_check()) {
        on_complete(true);
        return;
    }

    m_view.request_close_preflight([weak_this = QPointer { this }, on_complete = AK::move(on_complete)](bool approved) {
        // The Hub also answers false when the page goes away. Choosing Stay clears the IDs before the reply arrives.
        on_complete(!weak_this || approved || (!weak_this->m_documents_to_close.is_empty() && !weak_this->is_close_preflight_current()));
    });
}

bool PageDialogs::is_close_preflight_current() const
{
    return m_documents_to_close == m_view.close_preflight_state().document_ids();
}

bool PageDialogs::is_asking_user_to_leave() const
{
    return m_javascript_dialog->type() == JavaScriptDialog::Type::BeforeUnload;
}

void PageDialogs::cancel_close_preflight()
{
    m_documents_to_close.clear();
    if (m_javascript_dialog->type() == JavaScriptDialog::Type::BeforeUnload)
        m_javascript_dialog->dismiss();
    m_already_requested_close = false;
    m_suppress_javascript_dialogs_until_navigation = false;
}

Function<void()> PageDialogs::prepare_for_close()
{
    m_suppress_javascript_dialogs_until_navigation = true;
    m_javascript_dialog->dismiss();
    return m_view.prepare_for_close_without_prompting();
}

}
