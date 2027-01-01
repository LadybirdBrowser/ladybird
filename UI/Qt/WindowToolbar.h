/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebView/ExtensionButton.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/Forward.h>
#include <LibWebView/Settings.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/Popover.h>
#include <UI/Qt/RemoteDownloads.h>

#include <QMargins>
#include <QPointer>
#include <QRect>
#include <QString>
#include <QWidget>

class QAction;
class QHBoxLayout;
class QToolButton;

namespace Ladybird {

class BrowserWindow;
class DownloadsButton;
class DownloadsPopover;
class ExtensionPopover;
class FeedbackButton;
class FeedbackPopover;
class LocationEdit;
class PerformanceMonitorWidget;
class ReloadButton;
class FieldPanel;
class RemoteView;
class Tab;

enum class ToolbarArrangement : u8 {
    // One row above the page.
    Row,
    // In the open sidebar: the toolbar holds the address field, and the sidebar shows the navigation buttons in its top
    // row and the toolbar's other buttons in the sidebar footer at its bottom.
    Sidebar,
};

// A window has one toolbar, which shows the tab that is selected. Each tab keeps its own address field, which the
// toolbar holds while that tab is shown.
class WindowToolbar final
    : public QWidget
    , public RemoteDownloadsObserver
    , public WebView::SettingsObserver {
    Q_OBJECT

public:
    AK_ALLOC_WITH_KMALLOC;

    WindowToolbar(WebView::IsPrivate, QWidget* parent);
    virtual ~WindowToolbar() override;

    static int toolbar_height(bool window_controls_visible);
    static QSize window_control_button_size();
    static int field_overlap_in_sidebar();

    void bind(Tab*);
    QAction& zoom_level_action() const { return m_zoom_level_action.action(); }
    void release_location_edit(Tab&);

    // While the sidebar is collapsed, the toolbar holds the Ladybird button and the left sidebar's toggle here.
    QWidget& sidebar_slot() { return *m_sidebar_slot; }
    // The right sidebar's all-tabs button and toggle sit before any right-side window controls.
    QWidget& trailing_sidebar_slot() { return *m_trailing_sidebar_slot; }
    void restore_trailing_sidebar_slot();
    int trailing_sidebar_slot_right_inset(bool window_controls_visible) const;
    QWidget& window_controls() { return *m_window_controls; }
    void set_window_controls_visible(bool);
    int lead_beside_collapsed_sidebar(QWidget const& ladybird_buttons, QSize sidebar_toggle_size, bool window_controls_visible) const;
    // While the sidebar opens or closes, the toolbar's contents keep clear of where the collapsed sidebar's buttons sit:
    // this far past the leading margin, and this far from the trailing edge.
    void set_side_room(int leading, int trailing);
    void activate_layout();
    void update_window_control_icons();
    void set_vertical_tabs_enabled(bool);
    void set_bookmarks_bar_below(bool);

    ToolbarArrangement arrangement() const { return m_arrangement; }
    // The sidebar's own margin plus the given inset keeps the toolbar's contents clear of the sidebar's edges.
    void set_arrangement(ToolbarArrangement, bool window_controls_on_left, int sidebar_inset = 0);
    QWidget& sidebar_footer() { return *m_sidebar_footer; }
    QWidget& navigation_buttons() { return *m_navigation_buttons; }
    static int navigation_buttons_width_in_sidebar();
    static int sidebar_footer_height();
    // The footer starts at the window's edge, which is on the right for a sidebar on the right.
    void set_sidebar_on_right(bool);
    // What lies over the start of the sidebar footer, which its buttons keep clear of.
    void set_sidebar_footer_room_in_corner(int);
    // The side of a button in the sidebar that its popover lines up with, so that the popover opens over the page.
    PopoverAlignment popover_alignment_toward_page() const;
    // How far from the left edge of a button in the sidebar its menu opens, so that it lines up as a popover does.
    int menu_offset_toward_page(QMenu const&, int button_width) const;
    // The row of its own that the tab performance monitor shows in, which ends the page column in every layout.
    QWidget& performance_monitor_row() { return *m_performance_monitor_row; }
    // The field floats in a panel of the window's own, which is not a child of the toolbar.
    bool field_panel_holds(QWidget const&) const;

    enum class TakesKeyboard : u8 {
        No,
        Yes,
    };
    void show_downloads_popover(TakesKeyboard = TakesKeyboard::No);
    void update_downloads_button();
    void update_feedback_button();
    void update_home_button();
    void update_extensions_button();
    void open_extension_popup(RemoteView const& owner_view, u64 view_id, String const& extension_id, WebView::ExtensionButton button, QString const& extension_name, Gfx::IntSize page_size);

    void set_update_button(Optional<QString> const& label, bool is_enabled);
    void show_update_popover(QString const& title, QString const& text, Optional<MessagePopover::Action> link, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept);
    void show_update_check_result_popover(QString const& title, QString const& text, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept = { "OK", {} });

private:
    void click_extension_action(String const& extension_id, Qt::MouseButton, WebView::ExtensionButton);
    void show_extension_button_menu(String const& extension_id, WebView::ExtensionButton);
    void show_extensions_menu();
    void update_extensions_menu_rows(Optional<u64> tab_id);
    QToolButton& extension_popup_anchor() const;

    void update_update_button_corner();
    void open_update_popover(QWidget& anchor, QString const& title, QString const& text, Optional<MessagePopover::Action> link, Optional<MessagePopover::Action> dismiss, MessagePopover::Action accept);
    virtual bool event(QEvent*) override;
    virtual bool eventFilter(QObject*, QEvent*) override;

    virtual void tab_settings_changed() override;
    virtual void config_variable_changed(WebView::ConfigVariableID) override;

    virtual void download_added(WebView::FileDownloader::Download const&) override;
    virtual void download_updated(WebView::FileDownloader::Download const&) override;
    virtual void download_removed(u64, WebView::IsPrivate) override;

    BrowserWindow& browser_window() const;
    void show_tab(Tab&);
    void show_location_edit(LocationEdit*);
    QToolButton* create_navigation_history_toolbar_button(QWidget& parent, QAction&, int direction);
    void align_navigation_history_menus();
    void recreate_icons();
    void update_chrome_style();
    void update_downloads_popover();
    void position_downloads_popover();
    void show_feedback_popover();
    void fit_feedback_popover();
    void move_popover_to_button(Popover&, QWidget& button, Optional<QRect> button_rect = {});
    int room_for_popover_at_button(Popover const&, QWidget const& button) const;
    int toolbar_left_margin() const;
    int toolbar_right_margin() const;
    int toolbar_right_margin_without_trailing_room() const;
    void update_side_margins();
    void size_navigation_buttons(QSize, int spacing);
    void lay_out_as_row();
    void lay_out_in_sidebar();
    void lay_out_sidebar_footer();
    bool is_in_sidebar_on_right() const;
    void create_field_panel();
    QWidget& field_slot();
    QMargins field_margins_at_rest() const;
    void host_field_in_panel();
    bool field_panel_should_expand() const;
    void update_field_panel();
    void raise_field_panel();
    void update_performance_monitor_row();

    WebView::IsPrivate m_is_private { WebView::IsPrivate::No };
    QPointer<Tab> m_tab;
    // The tab whose history a back or forward button's menu lists, which stays the same while the menu is open.
    QPointer<Tab> m_history_menu_tab;

    ToolbarArrangement m_arrangement { ToolbarArrangement::Row };
    QWidget* m_toolbar { nullptr };
    QWidget* m_navigation_buttons { nullptr };
    QWidget* m_location_edit_container { nullptr };
    QWidget* m_sidebar_footer { nullptr };
    // The field's container floats in this panel over the field's slot, and grows while it lists suggestions.
    QPointer<FieldPanel> m_field_panel;
    QWidget* m_field_slot { nullptr };
    QWidget* m_suggestions_area { nullptr };
    bool m_window_controls_visible { false };
    bool m_window_controls_on_left { false };
    int m_sidebar_inset { 0 };
    int m_leading_room { 0 };
    int m_trailing_room { 0 };
    int m_sidebar_footer_room_in_corner { 0 };
    bool m_sidebar_on_right { false };
    // NB: The fields of the tabs shown so far share this layout, which leaves room around them for the focus ring.
    QHBoxLayout* m_location_edit_layout { nullptr };
    QPointer<LocationEdit> m_location_edit;
    QWidget* m_performance_monitor_row { nullptr };
    PerformanceMonitorWidget* m_performance_monitor { nullptr };
    QWidget* m_window_controls_separator { nullptr };
    QWidget* m_sidebar_slot { nullptr };
    QWidget* m_trailing_sidebar_slot { nullptr };
    QWidget* m_window_controls { nullptr };
    QToolButton* m_minimize_window_button { nullptr };
    QToolButton* m_maximize_window_button { nullptr };
    QToolButton* m_close_window_button { nullptr };

    ActionBinding m_navigate_back_action { *this };
    ActionBinding m_navigate_forward_action { *this };
    ActionBinding m_zoom_level_action { *this };
    QAction* m_reload_action { nullptr };
    QAction* m_reload_bypassing_cache_action { nullptr };
    QAction* m_stop_action { nullptr };
    ReloadButton* m_reload_button { nullptr };
    QAction* m_home_action { nullptr };
    QToolButton* m_home_button { nullptr };

    DownloadsButton* m_downloads_button { nullptr };
    QPointer<DownloadsPopover> m_downloads_popover;
    size_t m_completed_download_count { 0 };

    FeedbackButton* m_feedback_button { nullptr };
    QPointer<FeedbackPopover> m_feedback_popover;

    // The toolbar buttons of the extensions that are in the toolbar, next to the extensions button, which has the menu
    // of the others.
    QWidget* m_extension_buttons_bar { nullptr };
    Vector<QToolButton*> m_extension_buttons;
    QToolButton* m_extensions_button { nullptr };
    QMenu* m_extensions_menu { nullptr };
    QPointer<ExtensionPopover> m_extension_popover;
    // The extension whose popup is open, which hangs from its button, or from the extensions button if it has none.
    Optional<String> m_extension_popover_extension_id;
    WebView::ExtensionButton m_extension_popover_button { WebView::ExtensionButton::Action };

    QPushButton* m_update_button { nullptr };
    QMargins m_update_button_margins;
    QPointer<MessagePopover> m_update_popover;

    bool m_is_updating_chrome_style { false };
};

}
