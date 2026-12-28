/*
 * Copyright (c) 2023, Cameron Youell <cameronyouell@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Omnibox.h>
#include <LibWebView/Settings.h>
#include <LibWebView/TabIndicators.h>

#include <QPointer>
#include <QString>
#include <QTextLayout>
#include <UI/Qt/NativeTextEditingLineEdit.h>

class QAction;
class QEvent;
class QGraphicsEffect;
class QGraphicsOpacityEffect;
class QLabel;
class QMenu;
class QMouseEvent;
class QResizeEvent;
class QToolButton;
class QVariantAnimation;

namespace Ladybird {

class Autocomplete;
class InUseChip;

class LocationEdit final
    : public NativeTextEditingLineEdit
    , public WebView::SettingsObserver {
    Q_OBJECT

public:
    AK_ALLOC_WITH_KMALLOC;

    LocationEdit(QWidget*, WebView::Settings&, NonnullOwnPtr<WebView::OmniboxSuggestionProvider>);

    void set_trailing_action(QAction*);
    // The star pops as the page is bookmarked, and its fill fades as the bookmark is removed. It moves only for a change
    // the user makes, rather than as another page is shown, so such a change is made through here.
    enum class TrailingActionMotion : u8 {
        Pop,
        Fade,
    };
    void animate_trailing_action_change(TrailingActionMotion, Function<void()> const& change);
    // The knobs of the site settings icon slide past each other while the given popover is open.
    void follow_site_settings_popover(QWidget&);
    // The bookmark star, zoom indicator and translate button look pressed while the given popover or menu is open.
    void follow_bookmark_popover(QWidget&);
    void follow_zoom_popover(QWidget&);
    void follow_translation_menu(QWidget&);
    void set_zoom_action(QAction*);
    // The translate button stands in the field, before the bookmark star, while the page can be translated.
    void set_translate_action(QAction*);
    QWidget& translate_button() const;
    // Shows, while the page uses something of the user's, such as their location or microphone, a chip that says so.
    void set_in_use(WebView::TabIndicator, bool);
    // Changes what the chip says, for what the page uses that can be one thing or another, such as a screen or a window.
    void describe_in_use(WebView::TabIndicator, QString const& text, QString const& tool_tip);
    QWidget& in_use_chip(WebView::TabIndicator) const;
    // The chip looks pressed while the given menu, which it opened, is open.
    void follow_in_use_menu(WebView::TabIndicator, QWidget& menu);

    Optional<URL::URL const&> url() const { return m_url; }
    void set_url(Optional<URL::URL>);
    bool url_is_hidden() const { return m_url_is_hidden; }
    void set_url_is_hidden(bool);
    // While idle, a website's address shows only up to its host, as where the field is narrow, in the sidebar.
    void set_shows_host_only(bool);
    // While a host is set, the suggestions are listed in it instead of in a popup below the field.
    void set_suggestions_host(QWidget*);
    bool is_editing_location() const { return m_is_editing_location; }
    void show_autocomplete();
    void park_editing_session();
    bool has_parked_editing_session() const { return m_parked_editing_session.has_value(); }
    void copy_selected_text();
    void cut_selected_text();
    // Shows the focus ring of a focused field at once, rather than fading it in, as the focus moves to it from another
    // tab's field, whose ring was showing.
    void show_focus_ring_at_once();

    // Asks for the site settings of the page whose address is shown.
    Function<void()> on_site_settings_requested;
    // Asks for the page's zoom controls, shown when the zoom level in the field is clicked.
    Function<void()> on_zoom_requested;
    // Asks for the page's translation menu, shown when the translate button is clicked.
    Function<void()> on_translate_requested;
    // Asks for the menu that stops what the page shares, shown when the chip that says so is clicked.
    Function<void()> on_display_sharing_menu_requested;
    QWidget& trailing_action_button() const;
    QWidget& site_settings_button() const;
    Function<void(String input, WebView::OmniboxDestination)> on_navigation;

signals:
    void focus_return_requested();
    void editing_location_changed();

private:
    virtual void changeEvent(QEvent* event) override;
    virtual bool event(QEvent* event) override;
    virtual bool eventFilter(QObject* watched, QEvent* event) override;
    virtual void contextMenuEvent(QContextMenuEvent* event) override;
    virtual void focusInEvent(QFocusEvent* event) override;
    virtual void focusOutEvent(QFocusEvent* event) override;
    virtual void inputMethodEvent(QInputMethodEvent* event) override;
    virtual void keyPressEvent(QKeyEvent* event) override;
    virtual void apply_text_editing_command(Web::TextEditingCommand const&) override;
    virtual void mousePressEvent(QMouseEvent* event) override;
    virtual void mouseDoubleClickEvent(QMouseEvent* event) override;
    virtual void mouseMoveEvent(QMouseEvent* event) override;
    virtual void mouseReleaseEvent(QMouseEvent* event) override;
    virtual void resizeEvent(QResizeEvent* event) override;
    virtual QSize sizeHint() const override;
    virtual QSize minimumSizeHint() const override;

    virtual void search_engine_settings_changed() override;

    void show_full_url_preserving_display_selection();
    int editing_url_position_for_display_position(int) const;
    void update_text_margins();
    void fit_in_use_chips();
    InUseChip& in_use_chip_for(WebView::TabIndicator) const;
    int in_use_chips_width_beyond_icons() const;
    int trailing_text_margin() const;
    void update_trailing_item_positions();
    void update_chrome_style();
    void update_location_icon();
    void update_editing_icon();
    void update_zoom_indicator();
    void update_translate_button();
    void update_in_use_chip_icons();
    void update_focus_ring(qreal opacity);
    void set_field_hovered(bool);
    void schedule_chrome_style_update();
    void show_focus_ring();
    void hide_focus_ring();
    qreal focus_ring_opacity_while_editing() const;
    void animate_focus_ring();
    void update_trailing_action_visibility();
    void slide_site_settings_knobs(qreal travel);
    void update_completion_title();
    void highlight_location();
    Optional<URL::URL> url_shown_for_editing() const;
    Optional<QString> selected_url_to_copy() const;
    void text_was_edited();
    QString serialized_url() const;
    QString editing_url() const;
    QString display_url() const;
    void set_text_and_restart_editing(QString const& text);

    WebView::Settings const& m_settings;
    WebView::Omnibox m_omnibox;
    Autocomplete* m_autocomplete { nullptr };
    QToolButton* m_leading_icon_button { nullptr };
    bool m_shows_site_settings_button { false };
    bool m_shows_editing_icon { false };
    QPointer<QWidget> m_site_settings_popover;
    QPointer<QMenu> m_context_menu;
    QVariantAnimation* m_site_settings_knob_animation { nullptr };
    qreal m_site_settings_knob_travel { 0 };
    QToolButton* m_trailing_action_button { nullptr };
    QToolButton* m_translate_button { nullptr };
    QAction* m_translate_action { nullptr };
    QGraphicsOpacityEffect* m_translate_opacity { nullptr };
    QVariantAnimation* m_translate_pulse { nullptr };
    QToolButton* m_zoom_indicator_button { nullptr };
    QGraphicsOpacityEffect* m_zoom_indicator_opacity { nullptr };
    QVariantAnimation* m_zoom_indicator_fade { nullptr };
    Vector<InUseChip*> m_in_use_chips;
    QLabel* m_completion_title { nullptr };
    // The editing icon on the button, unless it has to be set afresh.
    Optional<WebView::Omnibox::EditingIcon::Kind> m_editing_icon_kind;
    ByteBuffer m_editing_favicon_png;
    QVariantAnimation* m_focus_ring_animation { nullptr };
    QGraphicsEffect* m_focus_ring_effect { nullptr };
    QAction* m_zoom_action { nullptr };

    Optional<URL::URL> m_url;
    bool m_url_is_hidden { false };
    bool m_shows_host_only { false };
    bool m_is_composing { false };
    bool m_is_highlighting_location { false };
    bool m_focused_by_mouse { false };
    bool m_is_editing_location { false };

    struct WordDrag {
        int start;
        int end;
        QTextLayout layout;
    };
    Optional<WordDrag> m_word_drag;

    struct ParkedEditingSession {
        int cursor_position { 0 };
        int selection_start { -1 };
        int selection_length { 0 };
    };
    Optional<ParkedEditingSession> m_parked_editing_session;
    bool m_has_user_edited_text { false };
    bool m_url_changed_under_edited_text { false };
    bool m_is_updating_chrome_style { false };
    bool m_is_updating_field_hover { false };
    bool m_has_pending_chrome_style_update { false };
    bool m_should_show_full_url_on_mouse_release { false };
    int m_text_leading_margin { 0 };
    qreal m_focus_ring_opacity { 0 };
};

}
