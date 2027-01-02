/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Matthew Costa <ucosty@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibCompositing/Types.h>
#include <LibWakeLock/DisplaySleepInhibitor.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/Page/ScreenWakeLockState.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/Settings.h>
#include <LibWebView/SingleWordHostLookup.h>
#include <LibWebView/TabPerformanceStats.h>
#include <UI/Qt/FindInPageWidget.h>
#include <UI/Qt/LocationEdit.h>
#include <UI/Qt/NotificationBar.h>
#include <UI/Qt/PageDialogs.h>
#include <UI/Qt/SessionStore.h>
#include <UI/Qt/WebContentView.h>

#include <QBoxLayout>
#include <QElapsedTimer>
#include <QLabel>
#include <QMenu>
#include <QPointer>
#include <QPushButton>
#include <QToolButton>
#include <QWidget>

class QAction;
class QTimer;
class QVariantAnimation;

namespace Ladybird {

class BookmarkPopover;
class BrowserWindow;
enum class ChromeIcon;
class DevToolsPane;
class MessagePopover;
class PagePrompts;

class HyperlinkLabel final : public QLabel {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit HyperlinkLabel(QWidget* parent = nullptr)
        : QLabel(parent, Qt::ToolTip | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint | Qt::WindowTransparentForInput)
    {
        setAttribute(Qt::WA_ShowWithoutActivating);
    }
};

// What a tab that waits to load shows until it loads, such as a restored tab, or one of many tabs that the user opened
// in the background: It has no view, and so no WebContent process, until then.
struct DeferredTab {
    // NB: A tab that the user just opened has no ID yet, as the window registers the tab with the session store.
    Optional<SessionTabId> session_tab_id;
    URL::URL url;
    QString title;
    QIcon favicon;
    // The history of a discarded tab, which it restores once it is selected, and the state the Hub keeps for it.
    Optional<WebView::SessionHistorySnapshot> history;
    Optional<u64> discarded_tab_state_id;
    bool allow_scripts_to_close { false };
    // A tab that the user just opened has no history yet, so it goes to its URL, or starts the navigation that opened
    // it, instead.
    Variant<Empty, URL::URL, Web::HTML::PreparedNavigationDescriptor> first_load;
    RefPtr<SavedSessionValues> extension_values {};
};

struct InitialTabState {
    bool wait_for_window_report { false };
    RefPtr<SavedSessionValues> extension_values {};
    Optional<Hub::TabToDuplicate> duplicate {};
};

class Popover;
class SiteSettingsPopover;
class Tab final
    : public QWidget
    , public WebView::SettingsObserver {
    Q_OBJECT

public:
    AK_ALLOC_WITH_KMALLOC;

    Tab(BrowserWindow* window, Optional<u64> hub_view_id = {}, InitialTabState = {});
    Tab(BrowserWindow* window, DeferredTab);
    virtual ~Tab() override;

    WebContentView& view()
    {
        VERIFY(m_view);
        return *m_view;
    }
    WebContentView const& view() const
    {
        VERIFY(m_view);
        return *m_view;
    }

    bool is_loaded() const { return m_view != nullptr; }
    RefPtr<SavedSessionValues> deferred_extension_values() const { return m_deferred_tab.has_value() ? m_deferred_tab->extension_values : m_extension_values_for_retry; }
    bool is_pointer_over_link() const { return !m_hover_text.isEmpty(); }
    // Builds the tab's view and toolbar, and restores its history, if it hasn't loaded yet.
    void ensure_loaded();

    URL::URL url() const;
    bool is_new_tab_page() const;
    bool is_new_tab_page_url(URL::URL const&) const;

    // The Hub keeps a discarded tab's state under the ID of its last view.
    Optional<u64> last_view_id() const { return is_loaded() ? Optional<u64> { view().view_id() } : m_deferred_tab->discarded_tab_state_id; }

    Optional<SessionTabId> session_tab_id() const;
    void set_session_tab_id(SessionTabId);
    void clear_session_tab_id();

    // A page that has never had a real size must be sized while hidden, so that it doesn't load into Qt's placeholder
    // geometry. Once it has had one, it keeps its size while hidden and takes the window's when it is shown again.
    bool has_had_real_size() const { return m_has_had_real_size; }
    void did_get_real_size() { m_has_had_real_size = true; }

    // The address that the hidden page was laid out for. The view reports it only once its load has started.
    Optional<URL::URL> const& hidden_page_destination() const { return m_hidden_page_destination; }
    void set_hidden_page_destination(URL::URL destination) { m_hidden_page_destination = AK::move(destination); }

    void navigate(URL::URL const&);

    void open_file();

    void show_find_in_page();
    void find_previous();
    void find_next();

    enum class CloseDecision {
        Approved,
        Refused,
        Interrupted,
    };
    // With a callback, the caller receives the close decision and removes the tab on approval.
    void request_close(Function<void(Tab&, CloseDecision)> on_decision = {});
    void clear_close_decision_callback()
    {
        ++m_close_generation;
        m_on_close_decision = {};
    }
    bool has_pending_close_request() const;
    void request_window_close_preflight(Function<void(bool)> on_complete);
    bool is_window_close_preflight_current() const;
    void cancel_window_close_preflight();
    Function<void()> prepare_for_window_close();

    QIcon favicon() const;
    QIcon favicon_on_panel() const;
    QIcon tab_icon() const;
    bool is_loading() const { return m_is_loading; }
    // Whether the page being loaded has yet to respond.
    bool is_waiting_for_response() const { return m_is_loading && m_is_waiting_for_response; }
    // How strongly the tab's loading ring shows: fully while the tab loads, then fading out once it has loaded.
    qreal loading_ring_opacity() const;
    // How far the favicon has shrunk to sit inside the loading ring: it shrinks as the tab starts loading, and grows back
    // as the ring fades out. The favicon of a tab that isn't loaded sits shrunk inside its dashed ring.
    qreal loading_favicon_shrink() const;
    // A tab in the background whose title changes after it has loaded has news, until it is selected.
    bool needs_attention() const { return m_needs_attention; }
    void clear_attention() { m_needs_attention = false; }
    void set_needs_attention(bool needs_attention) { m_needs_attention = needs_attention; }
    QString const& page_title() const { return m_title; }
    QString title() const;

    QMenu* context_menu() const { return m_context_menu; }

    LocationEdit& location_edit() { return *m_location_edit; }
    WebView::TabPerformanceStats const& performance_stats() const { return m_performance_stats; }
    Optional<Compositing::CompositorLayersDescription> const& compositor_layers() const { return m_compositor_layers; }

    // Shows the user the tab, in front of other windows.
    void activate_with_window();
    void set_window(BrowserWindow&);
    BrowserWindow& browser_window() const { return *m_window; }

    enum class DevToolsRequest : u8 {
        Toggle,
        SelectElement,
        ToggleConsole,
        ShowElements,
    };
    // Opens the developer tools of the tab, or closes them where that is what a toggle comes to.
    void request_devtools(DevToolsRequest);
    void close_devtools();
    // Closes the developer tools if they are in a window of their own.
    void close_devtools_window();
    DevToolsPane* devtools_pane() const;
    void set_is_paused_in_debugger(bool);
    void update_hover_label();

    // The tab to return to on close, independent of the page's window.opener.
    Tab* opener() const { return m_opener; }
    void set_opener(Tab* opener) { m_opener = opener; }
    void forget_opener_if_unrelated_to(Tab const&);
    Optional<u64> background_tab_batch() const { return m_background_tab_batch; }
    void set_background_tab_batch(Optional<u64> batch) { m_background_tab_batch = batch; }
    u64 batch_for_opened_tabs() const { return m_batch_for_opened_tabs; }
    void start_batch_for_opened_tabs() { m_batch_for_opened_tabs = next_background_tab_batch(); }

    void enter_report_review(Tab* opener, Optional<QString> title = {});
    bool is_in_report_review() const { return m_report_review_navigation_listener.has_value(); }
    // Whether the UI lets the tab be discarded, as a tab that reviews a report would lose the report, which only its page
    // holds, one with an unfinished edit of its address would lose the edit, and one with developer tools what they show.
    bool may_be_discarded() const
    {
        return is_loaded() && !m_is_pinned && !has_pending_close_request() && !m_page_dialogs->is_asking_user_to_leave()
            && !is_in_report_review() && !location_edit_with_parked_editing() && !m_devtools_pane && m_session_tab_id.has_value();
    }
    // Another tab stands in for one that was discarded, and takes its place wherever this tab refers to it.
    void did_replace_tab(Tab const& old_tab, Tab& new_tab);

    bool is_pinned() const { return m_is_pinned; }
    bool can_be_pinned() const;
    // BrowserWindow pins and unpins tabs, since it keeps each window's pinned tabs at the start of its strip.
    void set_pinned(bool);

    bool url_is_hidden() const { return m_location_edit->url_is_hidden(); }
    void set_url_is_hidden(bool url_is_hidden) { m_location_edit->set_url_is_hidden(url_is_hidden); }

public:
    void show_private_session_popover();
    void show_bookmark_popover();
    void close_popovers();

    enum class FocusRingTransition : u8 {
        FadeIn,
        Immediate,
    };

public slots:
    void focus_location_editor(FocusRingTransition = FocusRingTransition::FadeIn);
    void park_location_editing();
    LocationEdit* location_edit_with_parked_editing() const { return is_loaded() && m_location_edit->has_parked_editing_session() ? m_location_edit : nullptr; }

signals:
    void url_changed();
    void title_changed(int id, QString const&);
    void favicon_changed(int id, QIcon const&);
    void audio_state_changed(int id);
    void capture_in_use_changed();
    void loading_changed();
    void performance_stats_changed();
    void loaded();

private:
    void create_tab_shell();
    void create_tab_context_menu();
    void initialize(Optional<u64> hub_view_id, InitialTabState);
    FindInPageWidget& ensure_find_in_page();

    void did_start_user_navigation();
    void dismiss_location_bar_notification();
    void show_location_bar_notification(QString const&, Vector<NotificationBar::Button>, Function<void()> on_link = {});
    void show_host_suggestion(URL::URL const&);
    void show_location_bar_error(QString const&);
    void location_edit_return_pressed(String input, WebView::OmniboxDestination);
    virtual void resizeEvent(QResizeEvent*) override;
    virtual void hideEvent(QHideEvent*) override;
    virtual void showEvent(QShowEvent*) override;
    virtual bool event(QEvent*) override;
    virtual bool eventFilter(QObject*, QEvent*) override;

    virtual void tab_settings_changed() override;
    virtual void config_variable_changed(WebView::ConfigVariableID) override;

    void show_site_settings_popover();
    void refresh_site_settings_popover();
    void show_zoom_popover(QAction& zoom_level);
    void show_translation_menu();
    void describe_display_sharing();
    void show_display_sharing_menu();

    static u64 next_background_tab_batch();

    void update_chrome_style();
    void update_tab_title();
    void leave_report_review();
    void position_private_session_popover();
    QWidget& site_settings_anchor() const;
    void hide_hover_label();
    // The user sees the address of the page while answering what the browser asks for it.
    void leave_fullscreen_to_ask_user();
    bool hover_text_belongs_on_right(QPoint pointer) const;
    QImage render_hover_text(QString const&) const;
    void set_loading(bool);
    void update_tab_icon();
    int tab_index();
    void set_screen_wake_lock_state(Web::ScreenWakeLockState);

    QPointer<MessagePopover> m_private_session_popover;
    QPointer<SiteSettingsPopover> m_site_settings_popover;
    // The site the open popover shows, which its changes apply to whatever the tab shows by then.
    Optional<URL::Origin> m_site_settings_popover_origin;
    QTimer* m_content_blocking_update_timer { nullptr };
    QPointer<Popover> m_zoom_popover;
    QPointer<QMenu> m_translation_menu;
    QPointer<QMenu> m_display_sharing_menu;
    QPointer<BookmarkPopover> m_bookmark_popover;
    QPointer<Tab> m_opener;
    Optional<u64> m_background_tab_batch;
    // Selecting the tab or navigating it starts a new batch. Earlier batches still close in order.
    u64 m_batch_for_opened_tabs { next_background_tab_batch() };
    QPointer<LocationEdit> m_location_edit;
    WebContentView* m_view { nullptr };
    struct SingleWordSearch {
        URL::URL search_url;
        String input;
    };
    Optional<SingleWordSearch> m_single_word_search;
    WebView::SingleWordHostLookup m_host_lookup;
    NotificationBar* m_location_bar_notification { nullptr };
    FindInPageWidget* m_find_in_page { nullptr };
    Optional<WakeLock::DisplaySleepInhibitor> m_screen_display_sleep_inhibitor;
    BrowserWindow* m_window { nullptr };
    QString m_title;
    Optional<QString> m_fixed_title;
    Optional<u64> m_report_review_navigation_listener;
    bool m_has_loaded_report_review_page { false };
    HyperlinkLabel* m_hover_label { nullptr };
    // The address of the hovered link, which shows over the bottom corner of the page that the pointer is not over.
    QString m_hover_text;
    bool m_hover_text_is_on_right { false };
    // Whether the view stacks the hover text above the page itself, in place of the hover label.
    bool m_hover_text_is_over_page { false };
    QIcon m_favicon;
    bool m_is_loading { false };
    bool m_needs_attention { false };
    bool m_is_waiting_for_response { false };
    // A tab that was not loaded keeps its favicon shrunk until its first load ends, as the loading ring takes the place
    // of the dashed ring.
    bool m_favicon_shrunk_until_loaded { false };
    QElapsedTimer m_load_started_clock;
    QElapsedTimer m_load_finished_clock;
    bool m_has_had_real_size { false };
    Optional<URL::URL> m_hidden_page_destination;
    bool m_is_updating_chrome_style { false };

    QMenu* m_context_menu { nullptr };
    QMenu* m_select_dropdown { nullptr };

    QAction* m_pin_tab_action { nullptr };
    WebView::TabPerformanceStats m_performance_stats;
    Optional<Compositing::CompositorLayersDescription> m_compositor_layers;

    QPointer<DevToolsPane> m_devtools_pane;

    PageDialogs* m_page_dialogs { nullptr };
    OwnPtr<PagePrompts> m_page_prompts;

    Function<void(Tab&, CloseDecision)> m_on_close_decision;
    u64 m_close_generation { 0 };
    bool m_window_is_closing { false };
    bool m_is_pinned { false };

    Optional<SessionTabId> m_session_tab_id;
    Optional<DeferredTab> m_deferred_tab;
    RefPtr<SavedSessionValues> m_extension_values_for_retry;
};

}
