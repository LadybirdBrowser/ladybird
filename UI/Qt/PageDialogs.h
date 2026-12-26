/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/kmalloc.h>
#include <LibIPC/Reply.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

#include <QIcon>
#include <QObject>
#include <QPointer>

class QColorDialog;
class QDialog;
class QMessageBox;

namespace Ladybird {

class FileDialog;
class JavaScriptDialog;
class PageCover;
class PastePopover;
class WebContentView;

// Set on the dialogs that a page opens from its own date and color inputs.
static constexpr auto PAGE_INPUT_DIALOG_PROPERTY = "LadybirdPageInputDialog";

// The dialogs that a page opens over itself, in whichever window shows it: those of alert(), confirm(), prompt(),
// beforeunload and HTTP authentication, the pickers of colors, dates and files, and the questions whether the page may
// paste and whether it may open another application. As the page may ask the user about it, closing the page goes
// through here too.
class PageDialogs final : public QObject {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit PageDialogs(WebContentView&, QString popup_extension_name = {});

    JavaScriptDialog& javascript_dialog() { return *m_javascript_dialog; }
    Function<bool()> prepare_to_open = [] { return true; };

    // Called before a JavaScript dialog, the file picker, or the question about an external URL or a paste opens.
    Function<void()> on_open;
    bool is_asking_user() const;
    Function<void(QDialog&)> on_open_modal_dialog;
    // Called before the page asks the user whether it may close.
    Function<void()> on_before_unload_prompt;
    // Called once the user keeps the page that asked, before the page answers whoever wanted to close it.
    Function<void()> on_before_unload_refused;
    // The icon of the page, which its dialogs show.
    Function<QIcon()> page_icon;

    // Whoever shows the page has steps of its own to take for these, so it tells of them.
    void did_commit_navigation();
    void did_crash();

    // Returns whether the page can go at once. Otherwise, the page was asked, and its view closes once it agrees.
    [[nodiscard]] bool request_close(Function<void(bool)> on_preflight);
    bool has_pending_close_request() const { return m_already_requested_close; }
    // Asks the page whether it may close, without closing it.
    void request_close_preflight(Function<void(bool approved)> on_complete);
    bool is_close_preflight_current() const;
    void cancel_close_preflight();
    // Whether the page was asked and leaves it to the user, who has not answered yet.
    bool is_asking_user_to_leave() const;
    // Returns what closes the page, which is not asked again.
    Function<void()> prepare_for_close();

private:
    void connect_javascript_dialogs();
    void connect_questions();
    void connect_pickers();
    void open_modal_dialog(QDialog&);
    void will_open_javascript_dialog(bool show_page_icon = true);
    // These close what a page asked the user, without an answer.
    void withdraw_javascript_dialog();
    void withdraw_color_picker();
    void withdraw_date_picker();
    void withdraw_file_picker();
    void show_the_waiting_authentication_request();
    void update_page_cover();

    WebContentView& m_view;
    QString m_popup_extension_name;

    PageCover* m_page_cover { nullptr };
    bool m_navigation_covers_page { false };
    JavaScriptDialog* m_javascript_dialog { nullptr };
    Function<void(bool accepted, QString const& prompt_text)> m_dialog_completion;

    struct AuthenticationRequest {
        u64 id { 0 };
        URL::URL url;
        bool navigates_top_level_traversable { false };
        IPC::Reply<Optional<Utf16String>, Utf16String> reply;
    };
    void cancel_authentication_request(u64 request_id);
    u64 m_next_authentication_request_id { 0 };
    Optional<AuthenticationRequest> m_waiting_authentication_request;
    Optional<AuthenticationRequest> m_shown_authentication_request;
    QPointer<QColorDialog> m_color_picker_dialog;
    QPointer<QDialog> m_date_picker_dialog;
    QPointer<FileDialog> m_file_picker_dialog;
    QPointer<QMessageBox> m_external_url_confirmation_dialog;
    QPointer<PastePopover> m_paste_popover;

    bool m_suppress_javascript_dialogs_until_navigation { false };
    Vector<Web::HTML::CrossProcessId> m_documents_to_close;
    // The dialogs the current document has shown, and whether the user stopped it from showing more.
    u64 m_javascript_dialogs_shown_by_document { 0 };
    bool m_javascript_dialogs_blocked_for_document { false };
    bool m_already_requested_close { false };
    bool m_preserve_close_retry_state_on_dialog_dismissal { false };
};

}
