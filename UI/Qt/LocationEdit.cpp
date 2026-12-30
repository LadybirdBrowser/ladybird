/*
 * Copyright (c) 2023, Cameron Youell <cameronyouell@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringView.h>
#include <AK/TemporaryChange.h>
#include <AK/kmalloc.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebView/URL.h>
#include <UI/Qt/Autocomplete.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/Icon.h>
#include <UI/Qt/LocationEdit.h>
#include <UI/Qt/Menu.h>
#include <UI/Qt/Motion.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QAction>
#include <QApplication>
#include <QClipboard>
#include <QDynamicPropertyChangeEvent>
#include <QEasingCurve>
#include <QFontMetrics>
#include <QGraphicsEffect>
#include <QGuiApplication>
#include <QKeyEvent>
#include <QLabel>
#include <QMenu>
#include <QMouseEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPalette>
#include <QResizeEvent>
#include <QStyle>
#include <QStyleHints>
#include <QTimer>
#include <QToolButton>
#include <QVariantAnimation>

namespace Ladybird {

static constexpr qreal LOCATION_BUTTON_RADIUS = 5;
static constexpr int SITE_SETTINGS_KNOB_SLIDE_DURATION_MS = 240;

// A button in the field looks pressed while the panel it opened is up. The property also selects that look in the style
// sheet of the site settings button.
static constexpr char const* PANEL_OPEN_PROPERTY = "panelOpen";

// The popover or menu that a button in the field opened knows that button by this property.
static constexpr char const* PANEL_BUTTON_PROPERTY = "ladybirdPanelButton";

// A button in the field, or the "Not secure" pill in place of the site settings button, looks pressed for as long as
// its panel is open.
// NB: It is not a checkable button, as a click would toggle it on its own while the panel closes on that same press.
static void set_panel_open(QToolButton& button, bool open)
{
    if (button.property(PANEL_OPEN_PROPERTY).toBool() == open)
        return;
    button.setProperty(PANEL_OPEN_PROPERTY, open);
    button.style()->unpolish(&button);
    button.style()->polish(&button);
    button.update();
}

// The pill is smaller than its hit area, which spans the full height of the field.
class ZoomButton final : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit ZoomButton(QWidget* parent)
        : QToolButton(parent)
    {
        setFocusPolicy(Qt::TabFocus);
        auto label_font = font();
        label_font.setPointSizeF(11.5 * 72 / logicalDpiY());
        label_font.setWeight(QFont::Medium);
        label_font.setFeature(QFont::Tag("tnum"), 1);
        setFont(label_font);
    }

private:
    virtual void paintEvent(QPaintEvent*) override
    {
        auto palette = Theme::chrome_palette(*this);
        auto const& chrome = Theme::chrome(palette);
        auto dark = Theme::is_dark(palette);
        auto contrast = Theme::has_increased_contrast();
        auto pressed = isDown() || property(PANEL_OPEN_PROPERTY).toBool();
        auto fill = dark ? QColor(0x434347) : QColor(0xfafafa);
        auto ink = dark ? QColor(0xe6e6eb) : QColor(0x39393f);
        if (contrast) {
            fill = chrome.toolbar;
            ink = chrome.text;
        }
        if (pressed)
            fill = Theme::panel(palette).pressed;
        else if (underMouse())
            fill = ChromeStyle::mix(fill, chrome.icon, 0.09);

        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        QRectF pill(1, (height() - 18) / 2.0, width() - 2, 18);
        QPainterPath shape;
        shape.addRoundedRect(pill, 9, 9);
        painter.fillPath(shape, fill);
        if (contrast)
            painter.strokePath(shape, QPen(ink, 1));
        if (hasFocus())
            painter.strokePath(shape, QPen(Theme::focus_edge(), 2));
        painter.setPen(ink);
        painter.drawText(rect(), Qt::AlignCenter, text());
    }
};

class LocationActionButton final : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit LocationActionButton(QWidget* parent)
        : QToolButton(parent)
    {
        QObject::connect(&m_motion_animation, &QVariantAnimation::valueChanged, this, [this] { update(); });
    }

    void play_motion(LocationEdit::TrailingActionMotion motion, QIcon previous_icon)
    {
        m_motion = motion;
        m_previous_icon = AK::move(previous_icon);
        m_motion_animation.stop();
        m_motion_animation.setStartValue(0.0);
        m_motion_animation.setEndValue(1.0);
        m_motion_animation.setDuration(motion == LocationEdit::TrailingActionMotion::Pop ? POP_DURATION_MS : FADE_DURATION_MS);
        m_motion_animation.start();
    }

private:
    static constexpr int POP_DURATION_MS = 220;
    static constexpr qreal POP_SCALE = 0.12;
    static constexpr qreal POP_PEAK_AT = 0.45;
    static constexpr int FADE_DURATION_MS = 160;

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing, true);

        auto looks_pressed = isDown() || property(PANEL_OPEN_PROPERTY).toBool();
        if (looks_pressed || underMouse()) {
            painter.setPen(Qt::NoPen);
            painter.setBrush(looks_pressed ? Theme::panel().pressed : Theme::chrome(*this).hover);
            painter.drawRoundedRect(QRectF(rect()), LOCATION_BUTTON_RADIUS, LOCATION_BUTTON_RADIUS);
        }

        auto icon_rect = QRect(
            (width() - iconSize().width()) / 2,
            (height() - iconSize().height()) / 2,
            iconSize().width(),
            iconSize().height());
        auto mode = isEnabled() ? QIcon::Normal : QIcon::Disabled;
        auto state = isDown() ? QIcon::On : QIcon::Off;

        if (m_motion_animation.state() == QAbstractAnimation::Running) {
            auto progress = m_motion_animation.currentValue().toReal();
            if (m_motion == LocationEdit::TrailingActionMotion::Fade) {
                painter.setOpacity(1 - progress);
                m_previous_icon.paint(&painter, icon_rect, Qt::AlignCenter, mode, state);
                painter.setOpacity(progress);
            } else {
                painter.setRenderHint(QPainter::SmoothPixmapTransform, true);
                auto scale = 1 + (POP_SCALE * Motion::there_and_back(progress, POP_PEAK_AT));
                auto center = QRectF(icon_rect).center();
                painter.translate(center);
                painter.scale(scale, scale);
                painter.translate(-center);
            }
        }
        icon().paint(&painter, icon_rect, Qt::AlignCenter, mode, state);
    }

    LocationEdit::TrailingActionMotion m_motion { LocationEdit::TrailingActionMotion::Pop };
    QIcon m_previous_icon;
    QVariantAnimation m_motion_animation;
};

// The focused field is ringed in the accent color: a crisp line right outside its edge, inside a wider, softer ring.
// The effect draws outside the field's bounds, where a style sheet cannot.
class FocusRingEffect final : public QGraphicsEffect {
public:
    AK_ALLOC_WITH_KMALLOC;

    using QGraphicsEffect::QGraphicsEffect;

    void set_opacity(qreal opacity)
    {
        m_opacity = opacity;
        // NB: An enabled effect renders the field offscreen on every repaint, even when the ring is invisible.
        setEnabled(opacity > 0);
        update();
    }

private:
    static constexpr qreal OUTER_RING_WIDTH = 2;

    virtual QRectF boundingRectFor(QRectF const& rect) const override
    {
        auto outset = 1 + OUTER_RING_WIDTH;
        return rect.adjusted(-outset, -outset, outset, outset);
    }

    virtual void draw(QPainter* painter) override
    {
        QPoint offset;
        auto source = sourcePixmap(Qt::LogicalCoordinates, &offset);
        painter->drawPixmap(offset, source);

        auto field_rect = sourceBoundingRect(Qt::LogicalCoordinates);
        auto radius = static_cast<qreal>(ChromeStyle::LOCATION_EDIT_CORNER_RADIUS);

        painter->save();
        painter->setRenderHint(QPainter::Antialiasing, true);
        painter->setOpacity(m_opacity);
        painter->setBrush(Qt::NoBrush);

        auto outer_rect = field_rect.adjusted(-1 - (OUTER_RING_WIDTH / 2), -1 - (OUTER_RING_WIDTH / 2), 1 + (OUTER_RING_WIDTH / 2), 1 + (OUTER_RING_WIDTH / 2));
        auto outer_radius = radius + 1 + (OUTER_RING_WIDTH / 2);
        painter->setPen(QPen(Theme::focus_ring(), OUTER_RING_WIDTH));
        painter->drawRoundedRect(outer_rect, outer_radius, outer_radius);

        auto inner_rect = field_rect.adjusted(-0.5, -0.5, 0.5, 0.5);
        painter->setPen(QPen(Theme::focus_edge(), 1));
        painter->drawRoundedRect(inner_rect, radius + 0.5, radius + 0.5);
        painter->restore();
    }

    qreal m_opacity { 0 };
};

static int qstring_offset_for_byte_offset(String const& text, size_t byte_offset)
{
    auto prefix = text.bytes_as_string_view().substring_view(0, byte_offset);
    return static_cast<int>(qstring_from_ak_string(prefix).length());
}

// The leading icon and the text start this far in from the field's leading edge, so the text stays in place, except
// after the wider "Not secure" pill, which the text follows. The suggestion rows draw their icons and titles on the
// same columns.
static constexpr int LOCATION_LEADING_ICON_X = 10;
static constexpr int LOCATION_TEXT_X = 36;
static constexpr int LOCATION_TRAILING_EDGE_MARGIN = 3;
// The style sheet pads the field by this much.
static constexpr int LOCATION_TEXT_PADDING = 8;
// NB: QLineEdit draws its text inside its 1 px border, its padding and its text margins, and 2 px further in.
static constexpr int LOCATION_TEXT_MARGIN_FOR_TEXT_X = LOCATION_TEXT_X - 1 - LOCATION_TEXT_PADDING - 2;
static constexpr int LOCATION_TRAILING_ITEM_GAP = 6;
static constexpr int LOCATION_LEADING_ITEM_GAP = 6;
static constexpr int LOCATION_TRAILING_ACTION_WIDTH = 24;
static constexpr int LOCATION_SITE_SETTINGS_BUTTON_WIDTH = 26;
static constexpr int LOCATION_TRAILING_ACTION_HEIGHT = 22;
static constexpr int LOCATION_PILL_HEIGHT = 22;
static constexpr int LOCATION_PILL_HORIZONTAL_PADDING = 16;
static constexpr int LOCATION_ZOOM_CHIP_MIN_WIDTH = 46;
static constexpr int LOCATION_ZOOM_CHIP_GAP = 3;
// The translate button's pulse while a download runs: one breath, and how far it fades.
static constexpr int TRANSLATE_PULSE_DURATION_MS = 1600;
static constexpr qreal TRANSLATE_PULSE_MINIMUM_OPACITY = 0.3;
static constexpr int IN_USE_CHIP_COLLAPSE_DELAY_MS = 4000;
static constexpr int IN_USE_CHIP_ICON_ONLY_WIDTH = 30;
static constexpr int IN_USE_CHIP_ICON_SIZE = 16;
static constexpr int IN_USE_CHIP_ICON_TEXT_GAP = 4;

// A chip that says the page is using something of the user's, such as their location. It says so in words at first,
// then shrinks to its icon. While the field has no room for its words, it shows only its icon, and its text stays its
// accessible name.
class InUseChip final : public QToolButton {
public:
    AK_ALLOC_WITH_KMALLOC;

    InUseChip(QWidget* parent, WebView::TabIndicator indicator, ChromeIcon icon, QString const& text, QString const& tool_tip)
        : QToolButton(parent)
        , m_indicator(indicator)
        , m_icon(icon)
        , m_collapse_timer(new QTimer(this))
    {
        setObjectName("LadybirdInUseChip");
        setIconSize({ IN_USE_CHIP_ICON_SIZE, IN_USE_CHIP_ICON_SIZE });
        setText(text);
        setToolTip(tool_tip);
        setFixedHeight(LOCATION_PILL_HEIGHT);
        setAutoRaise(true);
        setFocusPolicy(Qt::NoFocus);
        setCursor(Qt::ArrowCursor);
        update_form();
        hide();

        m_collapse_timer->setSingleShot(true);
        m_collapse_timer->setInterval(IN_USE_CHIP_COLLAPSE_DELAY_MS);
        QObject::connect(m_collapse_timer, &QTimer::timeout, this, [this] {
            m_says_in_words = false;
            update_form();
            if (on_size_change)
                on_size_change();
        });
    }

    WebView::TabIndicator indicator() const { return m_indicator; }

    void set_description(QString const& text, QString const& tool_tip)
    {
        setToolTip(tool_tip);
        if (text == this->text())
            return;
        setText(text);
        update_form();
        if (on_size_change)
            on_size_change();
    }

    void set_in_use(bool in_use)
    {
        if (in_use == !isHidden())
            return;

        m_says_in_words = in_use;
        update_form();
        setVisible(in_use);
        if (in_use)
            m_collapse_timer->start();
        else
            m_collapse_timer->stop();

        if (on_size_change)
            on_size_change();
    }

    void set_words_fit(bool words_fit)
    {
        m_words_fit = words_fit;
        update_form();
    }

    // How much wider the chip would be, were it to say what it means in words where it now shows only its icon.
    int width_missing_for_words() const
    {
        if (isHidden() || !m_says_in_words)
            return 0;
        return width_in_words() - width();
    }

    // How much wider the chip is than its icon alone.
    int width_beyond_icon() const
    {
        if (isHidden())
            return 0;
        return width() - IN_USE_CHIP_ICON_ONLY_WIDTH;
    }

    void update_icon(QPalette const& palette)
    {
        auto const& chrome = Theme::chrome(palette);
        setIcon(chrome.field_icon.isValid() ? create_chrome_icon(m_icon, chrome.field_icon) : create_chrome_icon(m_icon, palette));
    }

    // Asks the field to make room for the chip as it shows, shrinks or hides.
    Function<void()> on_size_change;

private:
    int width_in_words() const
    {
        ensurePolished();
        return fontMetrics().horizontalAdvance(text()) + IN_USE_CHIP_ICON_SIZE + IN_USE_CHIP_ICON_TEXT_GAP + LOCATION_PILL_HORIZONTAL_PADDING;
    }

    void update_form()
    {
        if (m_says_in_words && m_words_fit) {
            setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
            setFixedWidth(width_in_words());
        } else {
            setToolButtonStyle(Qt::ToolButtonIconOnly);
            setFixedWidth(IN_USE_CHIP_ICON_ONLY_WIDTH);
        }
    }

    WebView::TabIndicator m_indicator;
    ChromeIcon m_icon;
    QTimer* m_collapse_timer { nullptr };
    bool m_says_in_words { false };
    bool m_words_fit { true };
};

// The chips stand in this order before the zoom chip, the first one nearest to it.
static Vector<InUseChip*> create_in_use_chips(QWidget* parent)
{
    Vector<InUseChip*> chips;
    chips.append(new InUseChip(parent, WebView::TabIndicator::UsingLocation, ChromeIcon::Location, "Using your location", "This page is using your location"));
    for (auto device : WebView::CAPTURE_DEVICES) {
        auto indicator = WebView::tab_indicator_of(device);
        switch (device) {
        case WebView::CaptureDevice::Microphone:
            chips.append(new InUseChip(parent, indicator, ChromeIcon::Microphone, "Using your microphone", "This page is using your microphone"));
            break;
        case WebView::CaptureDevice::Camera:
            chips.append(new InUseChip(parent, indicator, ChromeIcon::Camera, "Using your camera", "This page is using your camera"));
            break;
        }
    }
    chips.append(new InUseChip(parent, WebView::TabIndicator::SharingDisplay, ChromeIcon::Display, "Sharing your screen", "This page is sharing your screen"));
    return chips;
}

LocationEdit::LocationEdit(QWidget* parent, WebView::Settings& settings, NonnullOwnPtr<WebView::OmniboxSuggestionProvider> suggestion_provider)
    : NativeTextEditingLineEdit(parent)
    , WebView::SettingsObserver(settings)
    , m_settings(settings)
    , m_omnibox(AK::move(suggestion_provider))
    , m_autocomplete(new Autocomplete(this))
{
    setObjectName("LadybirdLocationEdit");
    setMinimumHeight(28);
#if defined(AK_OS_WINDOWS)
    setFont(ChromeStyle::address_field_font());
#endif
    update_chrome_style();

    m_focus_ring_effect = new FocusRingEffect(this);
    setGraphicsEffect(m_focus_ring_effect);
    update_focus_ring(0);

    m_focus_ring_animation = new QVariantAnimation(this);
    m_focus_ring_animation->setDuration(Motion::FAST);
    m_focus_ring_animation->setEasingCurve(Motion::enter_easing());
    connect(m_focus_ring_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        update_focus_ring(value.toReal());
    });

    m_leading_icon_button = new QToolButton(this);
    m_leading_icon_button->setObjectName("LadybirdLocationIcon");
    m_leading_icon_button->setIconSize({ 16, 16 });
    m_leading_icon_button->setFixedSize(LOCATION_SITE_SETTINGS_BUTTON_WIDTH, LOCATION_PILL_HEIGHT);
    m_leading_icon_button->setAutoRaise(true);
    m_leading_icon_button->setFocusPolicy(Qt::NoFocus);
    m_leading_icon_button->setCursor(Qt::ArrowCursor);
    m_leading_icon_button->hide();
    connect(m_leading_icon_button, &QToolButton::clicked, this, [this] {
        if (on_site_settings_requested)
            on_site_settings_requested();
    });

    m_trailing_action_button = new LocationActionButton(this);
    m_trailing_action_button->setObjectName("LadybirdLocationAction");
    m_trailing_action_button->setToolButtonStyle(Qt::ToolButtonIconOnly);
    m_trailing_action_button->setIconSize({ 16, 16 });
    m_trailing_action_button->setFixedSize(LOCATION_TRAILING_ACTION_WIDTH, LOCATION_TRAILING_ACTION_HEIGHT);
    m_trailing_action_button->setAutoRaise(true);
    m_trailing_action_button->setFocusPolicy(Qt::NoFocus);
    m_trailing_action_button->setCursor(Qt::ArrowCursor);
    m_trailing_action_button->hide();

    m_translate_button = new LocationActionButton(this);
    m_translate_button->setObjectName("LadybirdLocationTranslate");
    m_translate_button->setToolButtonStyle(Qt::ToolButtonIconOnly);
    m_translate_button->setIconSize({ 16, 16 });
    m_translate_button->setFixedSize(LOCATION_TRAILING_ACTION_WIDTH, LOCATION_TRAILING_ACTION_HEIGHT);
    m_translate_button->setAutoRaise(true);
    m_translate_button->setFocusPolicy(Qt::NoFocus);
    m_translate_button->setCursor(Qt::ArrowCursor);
    m_translate_button->hide();
    // The button pulses while a download it needs runs, since the download doesn't say how far along it is.
    m_translate_opacity = new QGraphicsOpacityEffect(m_translate_button);
    m_translate_opacity->setEnabled(false);
    m_translate_button->setGraphicsEffect(m_translate_opacity);
    m_translate_pulse = new QVariantAnimation(this);
    m_translate_pulse->setDuration(TRANSLATE_PULSE_DURATION_MS);
    m_translate_pulse->setKeyValueAt(0, 1.0);
    m_translate_pulse->setKeyValueAt(0.5, TRANSLATE_PULSE_MINIMUM_OPACITY);
    m_translate_pulse->setKeyValueAt(1, 1.0);
    m_translate_pulse->setEasingCurve(QEasingCurve::InOutSine);
    m_translate_pulse->setLoopCount(-1);
    connect(m_translate_pulse, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_translate_opacity->setOpacity(value.toReal());
    });
    connect(m_translate_button, &QToolButton::clicked, this, [this] {
        if (on_translate_requested)
            on_translate_requested();
    });

    // While the text is inline completed to a page, the page's title stands where the bookmark star does.
    m_completion_title = new QLabel(this);
    m_completion_title->setObjectName("LadybirdLocationCompletionTitle");
    m_completion_title->setAttribute(Qt::WA_TransparentForMouseEvents);
    auto completion_title_font = m_completion_title->font();
    completion_title_font.setPixelSize(12);
    m_completion_title->setFont(completion_title_font);
    m_completion_title->hide();

    m_zoom_indicator_button = new ZoomButton(this);
    m_zoom_indicator_button->setObjectName("LadybirdLocationZoomIndicator");
    m_zoom_indicator_button->setCursor(Qt::ArrowCursor);
    m_zoom_indicator_button->hide();
    m_zoom_indicator_opacity = new QGraphicsOpacityEffect(m_zoom_indicator_button);
    m_zoom_indicator_button->setGraphicsEffect(m_zoom_indicator_opacity);
    m_zoom_indicator_fade = new QVariantAnimation(this);
    m_zoom_indicator_fade->setDuration(Motion::FAST);
    m_zoom_indicator_fade->setEndValue(1.0);
    connect(m_zoom_indicator_fade, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
        m_zoom_indicator_opacity->setOpacity(value.toReal());
    });
    connect(m_zoom_indicator_fade, &QVariantAnimation::finished, this, [this] {
        if (m_zoom_indicator_opacity->opacity() > 0)
            return;
        m_zoom_indicator_button->hide();
        update_text_margins();
        update_trailing_item_positions();
    });
    connect(m_zoom_indicator_button, &QToolButton::clicked, this, [this] {
        if (on_zoom_requested)
            on_zoom_requested();
    });

    m_in_use_chips = create_in_use_chips(this);
    for (auto* chip : m_in_use_chips) {
        chip->on_size_change = [this] {
            update_text_margins();
            update_trailing_item_positions();
        };
        connect(chip, &QToolButton::clicked, this, [this, chip] {
            switch (chip->indicator()) {
            case WebView::TabIndicator::PlayingAudio:
                VERIFY_NOT_REACHED();
            case WebView::TabIndicator::UsingLocation:
            case WebView::TabIndicator::UsingMicrophone:
            case WebView::TabIndicator::UsingCamera:
                if (on_site_settings_requested)
                    on_site_settings_requested();
                break;
            // NB: The user's choice in the system's picker is all the consent that sharing has, so no site setting
            //     covers it, and the chip offers to stop it instead.
            case WebView::TabIndicator::SharingDisplay:
                if (on_display_sharing_menu_requested)
                    on_display_sharing_menu_requested();
                break;
            }
        });
    }
    update_in_use_chip_icons();

    for (auto* button : { m_leading_icon_button, m_trailing_action_button, m_translate_button, m_zoom_indicator_button })
        button->installEventFilter(this);
    for (auto* chip : m_in_use_chips)
        chip->installEventFilter(this);

    update_text_margins();
    setPlaceholderText("Search or enter address");
    update_location_icon();

    m_omnibox.on_display_change = [this](WebView::Omnibox::Display const& display) {
        // Changing the text would end a composition.
        if (m_is_composing)
            return;

        auto display_text = qstring_from_ak_string(display.text);
        if (text() != display_text)
            setText(display_text);

        if (display.selection_start.has_value()) {
            auto selection_start = qstring_offset_for_byte_offset(display.text, *display.selection_start);
            auto selection_length = static_cast<int>(display_text.length()) - selection_start;
            setSelection(static_cast<int>(display_text.length()), -selection_length);
        } else {
            deselect();
            setCursorPosition(static_cast<int>(display_text.length()));
        }
        update_completion_title();
    };

    m_omnibox.on_suggestions_change = [this] {
        update_completion_title();
    };

    m_omnibox.on_popup_change = [this] {
        auto const& popup = m_omnibox.popup();
        if (!popup.is_visible) {
            m_autocomplete->close();
            return;
        }
        m_autocomplete->show_with_suggestions(popup.suggestions, popup.selected_suggestion);
    };

    m_omnibox.on_selection_change = [this] {
        m_autocomplete->set_selected_suggestion(m_omnibox.popup().selected_suggestion);
        update_location_icon();
    };

    m_omnibox.on_extension_input_accepted = [this] {
        clearFocus();
        setText(m_url.has_value() ? display_url() : QString {});
        setCursorPosition(0);
        emit focus_return_requested();
    };

    m_omnibox.on_commit = [this](String const& committed_text) {
        auto destination_kind = m_omnibox.destination_kind_for_last_commit();
        auto input_text = qstring_from_ak_string(committed_text);
        if (text() != input_text)
            setText(input_text);

        // An unchanged address is not reparsed from its decoded form.
        auto input = committed_text;
        if (m_url.has_value() && destination_kind == WebView::OmniboxDestinationKind::URL && !input_text.isEmpty() && input_text == editing_url())
            input = m_url->serialize();

        clearFocus();

        auto ctrl_held = QApplication::keyboardModifiers() & Qt::ControlModifier;
        auto append_tld = ctrl_held ? WebView::AppendTLD::Yes : WebView::AppendTLD::No;

        auto destination = WebView::resolve_omnibox_destination(input, destination_kind, m_settings.search_engine_settings().engine, append_tld);
        destination.visit(
            [&](auto const& destination) { set_url(destination.url); },
            [](WebView::OmniboxExternalURL const&) { },
            [&](Empty) { set_url({}); });
        if (on_navigation)
            on_navigation(AK::move(input), AK::move(destination));
    };

    connect(m_autocomplete, &Autocomplete::suggestion_clicked, this, [this](int suggestion_index) {
        m_omnibox.suggestion_clicked(static_cast<size_t>(suggestion_index));
    });

    connect(m_autocomplete, &Autocomplete::dismissed, this, [this] {
        m_omnibox.popup_dismissed();
    });

    connect(this, &QLineEdit::textEdited, this, &LocationEdit::text_was_edited);

    connect(this, &QLineEdit::textChanged, this, [this] {
        m_word_drag.clear();
        highlight_location();
        update_location_icon();
    });

    connect(this, &QLineEdit::cursorPositionChanged, this, [this](int, int new_position) {
        // A selection reaching the end of the text (an inline completion, select-all on focus) still
        // counts as "at the end": replacing it appends, and completions may be applied over it.
        bool at_end = new_position == text().length()
            || (hasSelectedText() && selectionEnd() == text().length());
        m_omnibox.cursor_moved(at_end);
    });

    connect(&SystemAppearance::the(), &SystemAppearance::interface_appearance_changed, this, [this] {
        schedule_chrome_style_update();
    });
}

QWidget& LocationEdit::trailing_action_button() const
{
    return *m_trailing_action_button;
}

QWidget& LocationEdit::site_settings_button() const
{
    return *m_leading_icon_button;
}

void LocationEdit::set_trailing_action(QAction* action)
{
    m_trailing_action_button->setDefaultAction(action);
    update_trailing_action_visibility();
}

void LocationEdit::animate_trailing_action_change(TrailingActionMotion motion, Function<void()> const& change)
{
    auto previous_icon = m_trailing_action_button->icon();
    change();
    // NB: The action's icon is replaced as the change takes effect, and the button takes it up at once.
    if (SystemAppearance::prefers_reduced_motion() || m_trailing_action_button->icon().cacheKey() == previous_icon.cacheKey())
        return;
    static_cast<LocationActionButton*>(m_trailing_action_button)->play_motion(motion, AK::move(previous_icon));
}

void LocationEdit::follow_site_settings_popover(QWidget& popover)
{
    if (m_site_settings_popover == &popover)
        return;
    m_site_settings_popover = &popover;
    popover.installEventFilter(this);
}

static void follow_panel(LocationEdit& edit, QWidget& panel, QToolButton& button)
{
    if (panel.property(PANEL_BUTTON_PROPERTY).value<QObject*>() == &button)
        return;
    panel.setProperty(PANEL_BUTTON_PROPERTY, QVariant::fromValue<QObject*>(&button));
    panel.installEventFilter(&edit);
    set_panel_open(button, panel.isVisible());
}

void LocationEdit::follow_bookmark_popover(QWidget& popover)
{
    follow_panel(*this, popover, *m_trailing_action_button);
}

void LocationEdit::follow_zoom_popover(QWidget& popover)
{
    follow_panel(*this, popover, *m_zoom_indicator_button);
}

void LocationEdit::follow_translation_menu(QWidget& menu)
{
    follow_panel(*this, menu, *m_translate_button);
}

void LocationEdit::slide_site_settings_knobs(qreal travel)
{
    if (!m_site_settings_knob_animation) {
        m_site_settings_knob_animation = new QVariantAnimation(this);
        m_site_settings_knob_animation->setDuration(SITE_SETTINGS_KNOB_SLIDE_DURATION_MS);
        m_site_settings_knob_animation->setEasingCurve(Motion::move_easing());
        QObject::connect(m_site_settings_knob_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_site_settings_knob_travel = value.toReal();
            if (m_shows_site_settings_button)
                m_leading_icon_button->setIcon(create_site_settings_icon(Theme::chrome_palette(*this), m_site_settings_knob_travel));
        });
    }

    m_site_settings_knob_animation->stop();
    if (SystemAppearance::prefers_reduced_motion()) {
        m_site_settings_knob_travel = travel;
        update_location_icon();
        return;
    }
    m_site_settings_knob_animation->setStartValue(m_site_settings_knob_travel);
    m_site_settings_knob_animation->setEndValue(travel);
    m_site_settings_knob_animation->start();
}

// The bookmark star is about the page, so it stands aside while the text is being edited, and for a new tab, which has
// no page yet.
void LocationEdit::update_trailing_action_visibility()
{
    m_trailing_action_button->setVisible(m_trailing_action_button->defaultAction() && !m_is_editing_location && !m_url_is_hidden);
    update_translate_button();
    update_zoom_indicator();
    update_text_margins();
    update_trailing_item_positions();
}

void LocationEdit::update_completion_title()
{
    auto title = m_is_editing_location ? m_omnibox.completion_title() : OptionalNone {};
    if (title.has_value()) {
        // NB: The field's style sheet would color the title as the text it follows.
        m_completion_title->setStyleSheet(qformatted("color: {}; background: transparent;", ChromeStyle::style_sheet_color(Theme::chrome(*this).muted)));
        auto maximum_width = width() / 3;
        m_completion_title->setText(m_completion_title->fontMetrics().elidedText(qstring_from_ak_string(*title), Qt::ElideRight, maximum_width));
        m_completion_title->adjustSize();
    }
    m_completion_title->setVisible(title.has_value());
    update_location_icon();
    update_text_margins();
    update_trailing_item_positions();
}

void LocationEdit::set_translate_action(QAction* action)
{
    if (m_translate_action == action)
        return;
    if (m_translate_action)
        QObject::disconnect(m_translate_action, nullptr, this, nullptr);
    m_translate_action = action;
    if (m_translate_action)
        connect(m_translate_action, &QAction::changed, this, &LocationEdit::update_translate_button);
    update_translate_button();
}

QWidget& LocationEdit::translate_button() const
{
    return *m_translate_button;
}

// Like the bookmark star, the translate button is about the page, so it stands aside while the text is being edited.
void LocationEdit::update_translate_button()
{
    auto visible = m_translate_action && m_translate_action->isVisible() && !m_is_editing_location && !m_url_is_hidden;
    if (m_translate_action) {
        m_translate_button->setIcon(m_translate_action->icon());
        m_translate_button->setToolTip(m_translate_action->toolTip());
    }

    // Under reduced motion the button doesn't pulse; its tooltip and the menu still say that a download is running.
    auto pulse = visible && m_translate_action->property(BUSY_ACTION_PROPERTY).toBool() && !SystemAppearance::prefers_reduced_motion();
    if (pulse && m_translate_pulse->state() != QAbstractAnimation::Running) {
        m_translate_opacity->setEnabled(true);
        m_translate_pulse->start();
    } else if (!pulse && m_translate_pulse->state() == QAbstractAnimation::Running) {
        m_translate_pulse->stop();
        m_translate_opacity->setOpacity(1);
        // An enabled effect renders the button offscreen on every repaint, even at full opacity.
        m_translate_opacity->setEnabled(false);
    }

    if (m_translate_button->isHidden() != visible)
        return;
    m_translate_button->setVisible(visible);
    update_text_margins();
    update_trailing_item_positions();
}

void LocationEdit::set_zoom_action(QAction* action)
{
    if (m_zoom_action == action)
        return;

    if (m_zoom_action)
        QObject::disconnect(m_zoom_action, nullptr, this, nullptr);

    m_zoom_action = action;

    if (m_zoom_action)
        connect(m_zoom_action, &QAction::changed, this, &LocationEdit::update_zoom_indicator);

    update_zoom_indicator();
}

void LocationEdit::set_url_is_hidden(bool url_is_hidden)
{
    if (m_url_is_hidden == url_is_hidden)
        return;

    m_url_is_hidden = url_is_hidden;

    if (m_url_is_hidden)
        set_text_and_restart_editing({});
    update_trailing_action_visibility();
}

void LocationEdit::show_autocomplete()
{
    if (!window() || !window()->isVisible())
        return;

    m_omnibox.show_all_suggestions();
}

void LocationEdit::changeEvent(QEvent* event)
{
    QLineEdit::changeEvent(event);
    if (event->type() == QEvent::FontChange)
        update_text_margins();
    if (event->type() == QEvent::ActivationChange) {
        highlight_location();
        // The focus ring only shows in the active window, though the field keeps its focus and its editing session.
        if (m_focus_ring_animation)
            m_focus_ring_animation->stop();
        if (!isActiveWindow())
            update_focus_ring(0);
        else if (m_is_editing_location && hasFocus())
            update_focus_ring(focus_ring_opacity_while_editing());
    }
    // NB: Repolishing for the hover look changes our palette to the hovered colors, which needs no new style.
    if (event->type() == QEvent::PaletteChange && m_is_updating_field_hover)
        return;
    if (event->type() == QEvent::PaletteChange || event->type() == QEvent::ApplicationPaletteChange || event->type() == QEvent::ThemeChange) {
        schedule_chrome_style_update();
    }
}

bool LocationEdit::event(QEvent* event)
{
    if (event->type() == QEvent::Enter)
        set_field_hovered(true);
    else if (event->type() == QEvent::Leave)
        set_field_hovered(false);
    else if (event->type() == QEvent::DynamicPropertyChange && static_cast<QDynamicPropertyChangeEvent*>(event)->propertyName() == "autocompleteOpen" && m_is_editing_location)
        show_focus_ring_at_once();

    // NB: No event tells the field that the focus went elsewhere in the window while the window was inactive.
    if (event->type() == QEvent::WindowActivate && window()->focusWidget() != this && !m_omnibox.is_editing()) {
        m_has_user_edited_text = false;
        if (exchange(m_url_changed_under_edited_text, false) && m_url.has_value())
            setText(display_url());
    }
    return QLineEdit::event(event);
}

bool LocationEdit::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_site_settings_popover) {
        if (event->type() == QEvent::Show) {
            set_panel_open(*m_leading_icon_button, !m_is_editing_location);
            slide_site_settings_knobs(1);
        } else if (event->type() == QEvent::Hide) {
            set_panel_open(*m_leading_icon_button, false);
            slide_site_settings_knobs(0);
        }
        return QLineEdit::eventFilter(watched, event);
    }

    if (auto* button = qobject_cast<QToolButton*>(watched->property(PANEL_BUTTON_PROPERTY).value<QObject*>())) {
        if (event->type() == QEvent::Show)
            set_panel_open(*button, true);
        else if (event->type() == QEvent::Hide)
            set_panel_open(*button, false);
        return QLineEdit::eventFilter(watched, event);
    }

    // The buttons inside the field have their own hover look, so the field itself does not look hovered under them.
    // NB: Clicking a button that takes no focus gives the focus to the nearest widget around it that does, which is the
    //     field. A click on a button opens something about the page, rather than editing its address, so the field
    //     takes no focus from clicks while the mouse is over a button.
    if (event->type() == QEvent::Enter) {
        set_field_hovered(false);
        setFocusPolicy(Qt::TabFocus);
    } else if (event->type() == QEvent::Leave || event->type() == QEvent::Hide) {
        set_field_hovered(underMouse());
        setFocusPolicy(Qt::StrongFocus);
    }
    return QLineEdit::eventFilter(watched, event);
}

// NB: The style sheet's :hover would also match while the mouse is over one of the buttons inside the field, so the
//     field's hover look follows this property instead.
void LocationEdit::set_field_hovered(bool hovered)
{
    if (property("fieldHovered").toBool() == hovered)
        return;
    setProperty("fieldHovered", hovered);
    m_is_updating_field_hover = true;
    style()->unpolish(this);
    style()->polish(this);
    m_is_updating_field_hover = false;
    update();
}

void LocationEdit::contextMenuEvent(QContextMenuEvent* event)
{
    // NB: A menu is kept until another is shown in its place, as Cocoa delivers a native menu's choice through queued
    //     events after the menu closes.
    if (m_context_menu)
        delete_menu_later(*m_context_menu);
    auto* menu = createStandardContextMenu();
    m_context_menu = menu;

    if (auto* cut_action = menu->findChild<QAction*>(QStringLiteral("edit-cut"), Qt::FindDirectChildrenOnly)) {
        disconnect(cut_action, &QAction::triggered, this, nullptr);
        connect(cut_action, &QAction::triggered, this, &LocationEdit::cut_selected_text);
    }
    if (auto* copy_action = menu->findChild<QAction*>(QStringLiteral("edit-copy"), Qt::FindDirectChildrenOnly)) {
        disconnect(copy_action, &QAction::triggered, this, nullptr);
        connect(copy_action, &QAction::triggered, this, &LocationEdit::copy_selected_text);
    }

    auto* paste_action = menu->findChild<QAction*>(QStringLiteral("edit-paste"), Qt::FindDirectChildrenOnly);

    auto qt_clipboard_text = QGuiApplication::clipboard()->text();
    auto clipboard_text = ak_string_from_qstring(qt_clipboard_text);

    bool has_search_engine = m_settings.search_engine_settings().engine.has_value();
    auto paste_and_go_text = WebView::Omnibox::text_for_paste_and_go_action(clipboard_text, has_search_engine);

    bool clipboard_holds_url = !has_search_engine || (!clipboard_text.is_empty() && WebView::location_looks_like_url(clipboard_text));
    auto paste_and_go_icon = clipboard_holds_url
        ? create_chrome_icon(ChromeIcon::Forward, Theme::chrome_palette(*this))
        : QIcon::fromTheme(QIcon::ThemeIcon::SystemSearch);

    auto* paste_and_go_action = new QAction(paste_and_go_icon, escape_ampersands(qstring_from_ak_string(paste_and_go_text)), menu);
    paste_and_go_action->setEnabled(!isReadOnly() && !qt_clipboard_text.isEmpty());
    connect(paste_and_go_action, &QAction::triggered, this, [this, clipboard_text, qt_clipboard_text] {
        setText(qt_clipboard_text);
        m_omnibox.navigate_directly_to_query(clipboard_text);
    });

    // Try to insert "Paste and Go" after the "Paste" action if we can find it.
    bool added_paste_and_go_action = false;
    if (paste_action) {
        auto const& actions = menu->actions();
        auto paste_index = actions.indexOf(paste_action);
        if (paste_index >= 0 && paste_index + 1 < actions.size()) {
            menu->insertAction(actions.at(paste_index + 1), paste_and_go_action);
            added_paste_and_go_action = true;
        }
    }
    // ...otherwise append it to the end.
    if (!added_paste_and_go_action)
        menu->addAction(paste_and_go_action);

    execute_context_menu(*menu, event->globalPos());
}

// Leaving a tab parks its omnibox's editing session: the suggestion popup closes, but everything else is kept,
// including an inline completion and the suggestions, and the session picks up where it left off when the omnibox
// gets focus again.
void LocationEdit::park_editing_session()
{
    if (!hasFocus() || m_parked_editing_session.has_value())
        return;

    // NB: Only the popup's window closes. Dismissing the popup would end the omnibox's popup session, which drops an
    //     inline completion from the text.
    m_autocomplete->close();
    m_omnibox.set_suspended(true);

    m_parked_editing_session = ParkedEditingSession {
        .cursor_position = cursorPosition(),
        .selection_start = selectionStart(),
        .selection_length = static_cast<int>(selectedText().length()),
    };
}

void LocationEdit::focusInEvent(QFocusEvent* event)
{
    if (auto parked = m_parked_editing_session; parked.has_value()) {
        m_parked_editing_session.clear();
        NativeTextEditingLineEdit::focusInEvent(event);

        // Restore the selection with the cursor at the end it was on.
        if (parked->selection_length > 0) {
            if (parked->cursor_position == parked->selection_start)
                setSelection(parked->selection_start + parked->selection_length, -parked->selection_length);
            else
                setSelection(parked->selection_start, parked->selection_length);
        } else {
            setCursorPosition(parked->cursor_position);
        }

        // NB: Resuming shows rows that arrived while parked, which may complete the text, so the parked selection is
        //     restored first. Those rows may already have shown the popup.
        m_omnibox.set_suspended(false);
        if (auto const& popup = m_omnibox.popup(); popup.is_visible && !m_autocomplete->is_visible())
            m_autocomplete->show_with_suggestions(popup.suggestions, popup.selected_suggestion);
        show_focus_ring();
        return;
    }

    if (event->reason() == Qt::PopupFocusReason) {
        NativeTextEditingLineEdit::focusInEvent(event);
        m_omnibox.set_suspended(false);
        return;
    }

    auto should_defer_full_url = event->reason() == Qt::MouseFocusReason
        && m_url.has_value()
        && text() == display_url();

    NativeTextEditingLineEdit::focusInEvent(event);

    m_should_show_full_url_on_mouse_release = should_defer_full_url;

    if (!should_defer_full_url && m_url.has_value() && text() == display_url())
        setText(editing_url());

    m_omnibox.begin_editing(ak_string_from_qstring(text()));
    m_has_user_edited_text = !m_url_is_hidden && !should_defer_full_url && m_url.has_value() && text() != editing_url();

    highlight_location();
    show_focus_ring();

    if (!should_defer_full_url) {
        QTimer::singleShot(0, this, [this] {
            if (hasFocus())
                selectAll();
        });
    }
}

void LocationEdit::focusOutEvent(QFocusEvent* event)
{
    QLineEdit::focusOutEvent(event);

    if (m_parked_editing_session.has_value())
        return;

    // A popup (for example the context menu) borrows focus without ending the editing session; late
    // suggestion deliveries must not rewrite the text or raise the suggestion popup while it is open.
    if (event->reason() == Qt::PopupFocusReason) {
        m_omnibox.set_suspended(true);
        return;
    }

    hide_focus_ring();

    m_omnibox.end_editing();
    m_should_show_full_url_on_mouse_release = false;
    // Edited text outlasts a switch to another window, from which the user may bring the rest of it.
    auto keeps_edited_text = event->reason() == Qt::ActiveWindowFocusReason;
    auto shows_url = m_url.has_value()
        && (m_url_is_hidden
                ? text().isEmpty()
                : text() == editing_url() || text() == serialized_url() || (m_url_changed_under_edited_text && !keeps_edited_text));
    set_url_is_hidden(false);
    if (shows_url) {
        setText(display_url());
        keeps_edited_text = false;
    }
    if (!keeps_edited_text) {
        m_has_user_edited_text = false;
        m_url_changed_under_edited_text = false;
    }

    deselect();
    setCursorPosition(0);
    highlight_location();
}

void LocationEdit::update_focus_ring(qreal opacity)
{
    m_focus_ring_opacity = opacity;
    if (m_focus_ring_effect)
        static_cast<FocusRingEffect*>(m_focus_ring_effect)->set_opacity(opacity);
}

// The ring fades in when the field gets focus, and disappears at once when it loses it.
void LocationEdit::show_focus_ring()
{
    if (!m_is_editing_location) {
        m_is_editing_location = true;
        emit editing_location_changed();
    }
    update_trailing_action_visibility();
    update_location_icon();
    animate_focus_ring();
}

// While the field lists suggestions, it is part of their surface, and the ring goes around the whole surface instead.
qreal LocationEdit::focus_ring_opacity_while_editing() const
{
    return property("autocompleteOpen").toBool() ? 0 : 1;
}

void LocationEdit::animate_focus_ring()
{
    if (!m_focus_ring_animation)
        return;

    m_focus_ring_animation->stop();
    m_focus_ring_animation->setStartValue(m_focus_ring_opacity);
    m_focus_ring_animation->setEndValue(focus_ring_opacity_while_editing());
    m_focus_ring_animation->start();
}

void LocationEdit::show_focus_ring_at_once()
{
    if (!hasFocus() || !isActiveWindow())
        return;
    if (m_focus_ring_animation)
        m_focus_ring_animation->stop();
    update_focus_ring(focus_ring_opacity_while_editing());
}

void LocationEdit::hide_focus_ring()
{
    if (m_is_editing_location) {
        m_is_editing_location = false;
        emit editing_location_changed();
    }
    update_trailing_action_visibility();
    update_completion_title();

    if (m_focus_ring_animation)
        m_focus_ring_animation->stop();
    update_focus_ring(0);
}

void LocationEdit::apply_text_editing_command(Web::TextEditingCommand const& command)
{
    if (command.extend_selection) {
        auto focus = cursorPosition();
        auto anchor = hasSelectedText() ? (focus == selectionStart() ? selectionEnd() : selectionStart()) : focus;
        m_omnibox.accept_completion();
        setSelection(anchor, focus - anchor);
        return NativeTextEditingLineEdit::apply_text_editing_command(command);
    }
    using Type = Web::TextEditingCommand::Type;
    if (command.type == Type::MoveDown && m_omnibox.select_next_suggestion())
        return;
    if (command.type == Type::MoveUp && m_omnibox.select_previous_suggestion())
        return;

    switch (command.type) {
    case Type::DeleteBackward:
    case Type::DeleteForward:
    case Type::DeleteWordBackward:
    case Type::DeleteWordForward:
    case Type::DeleteToEndOfParagraph:
        m_omnibox.will_delete_text();
        break;
    case Type::MoveForward:
    case Type::MoveWordForward:
    case Type::MoveDown:
    case Type::MoveToEndOfParagraph:
    case Type::MoveToEndOfLine:
    case Type::MoveToRightEndOfLine:
    case Type::PageDown:
        m_omnibox.accept_completion();
        break;
    default:
        m_omnibox.cursor_moved(false);
        break;
    }
    NativeTextEditingLineEdit::apply_text_editing_command(command);
}

void LocationEdit::keyPressEvent(QKeyEvent* event)
{
    if (event->key() == Qt::Key_Delete && event->modifiers() == Qt::ShiftModifier && m_omnibox.delete_selected_suggestion()) {
        event->accept();
        return;
    }
    if (handle_native_text_editing_key(*event))
        return;
#ifdef AK_OS_MACOS
    // Qt reports the physical Control key as Meta on macOS.
    if (event->modifiers() == Qt::MetaModifier && (event->key() == Qt::Key_N || event->key() == Qt::Key_P)) {
        using Type = Web::TextEditingCommand::Type;
        apply_text_editing_command({ event->key() == Qt::Key_N ? Type::MoveDown : Type::MoveUp });
        event->accept();
        return;
    }
#endif
    if (event->matches(QKeySequence::Copy)) {
        copy_selected_text();
        event->accept();
        return;
    }
    if (event->matches(QKeySequence::Cut)) {
        cut_selected_text();
        event->accept();
        return;
    }
    if (event->key() == Qt::Key_Escape) {
        if (m_omnibox.escape_pressed() == WebView::Omnibox::EscapeAction::ClosedPopup)
            return;
        if (m_url.has_value())
            setText(editing_url());
        clearFocus();
        emit focus_return_requested();
        return;
    }

    if (event->key() == Qt::Key_Down) {
        if (m_omnibox.select_next_suggestion())
            return;
    }

    if (event->key() == Qt::Key_Up) {
        if (m_omnibox.select_previous_suggestion())
            return;
    }

    if (event->key() == Qt::Key_Right || event->key() == Qt::Key_End) {
        if (m_omnibox.accept_completion()) {
            event->accept();
            return;
        }
    }

    if (event->key() == Qt::Key_Return || event->key() == Qt::Key_Enter) {
        m_omnibox.return_pressed();
        event->accept();
        return;
    }

#ifdef AK_OS_MACOS
    if ((event->modifiers() & ~Qt::ShiftModifier) == Qt::ControlModifier && (event->key() == Qt::Key_Backspace || event->key() == Qt::Key_Delete)) {
        if (event->key() == Qt::Key_Backspace && !isReadOnly() && (hasSelectedText() || cursorPosition() > 0)) {
            m_omnibox.will_delete_text();
            if (!hasSelectedText())
                home(true);
            del();
        }
        event->accept();
        return;
    }
#endif

    if (event->key() == Qt::Key_Backspace || event->key() == Qt::Key_Delete)
        m_omnibox.will_delete_text();

    QLineEdit::keyPressEvent(event);
}

void LocationEdit::mousePressEvent(QMouseEvent* event)
{
    if (event->button() == Qt::LeftButton)
        m_word_drag.clear();
    QLineEdit::mousePressEvent(event);
}

void LocationEdit::mouseDoubleClickEvent(QMouseEvent* event)
{
    QLineEdit::mouseDoubleClickEvent(event);
    if (event->button() == Qt::LeftButton && hasSelectedText())
        m_word_drag.emplace(selectionStart(), selectionEnd(), text());
}

void LocationEdit::mouseMoveEvent(QMouseEvent* event)
{
    if (!m_word_drag.has_value() || !(event->buttons() & Qt::LeftButton))
        return QLineEdit::mouseMoveEvent(event);

    auto const& drag = *m_word_drag;
    auto position = cursorPositionAt(event->position().toPoint());
    auto contents = drag.layout.text();
    auto start = drag.layout.previousCursorPosition(min(position + 1, contents.length()), QTextLayout::SkipWords);
    if (position < drag.start) {
        setSelection(drag.end, start - drag.end);
        return;
    }

    auto end = drag.layout.nextCursorPosition(start, QTextLayout::SkipWords);
    while (end > position && contents.at(end - 1).isSpace())
        --end;
    setSelection(drag.start, max(end, drag.end) - drag.start);
}

void LocationEdit::mouseReleaseEvent(QMouseEvent* event)
{
    if (event->button() == Qt::LeftButton)
        m_word_drag.clear();
    QLineEdit::mouseReleaseEvent(event);

    if (event->button() != Qt::LeftButton)
        return;

    auto selection_was_made_with_mouse = hasSelectedText();
    if (m_should_show_full_url_on_mouse_release)
        show_full_url_preserving_display_selection();

    if (auto* clipboard = QGuiApplication::clipboard(); selection_was_made_with_mouse && clipboard->supportsSelection()) {
        if (auto url = selected_url_to_copy(); url.has_value())
            clipboard->setText(*url, QClipboard::Selection);
    }
}

void LocationEdit::resizeEvent(QResizeEvent* event)
{
    QLineEdit::resizeEvent(event);

    update_text_margins();
    update_trailing_item_positions();
}

// The field asks only for room for the chips' icons, as the chips fall back to them when their words don't fit, so a
// page using something of the user's never widens the window to fit those words.
QSize LocationEdit::sizeHint() const
{
    auto hint = NativeTextEditingLineEdit::sizeHint();
    hint.rwidth() -= in_use_chips_width_beyond_icons();
    return hint;
}

QSize LocationEdit::minimumSizeHint() const
{
    auto hint = NativeTextEditingLineEdit::minimumSizeHint();
    hint.rwidth() -= in_use_chips_width_beyond_icons();
    return hint;
}

int LocationEdit::in_use_chips_width_beyond_icons() const
{
    auto width = 0;
    for (auto* chip : m_in_use_chips)
        width += chip->width_beyond_icon();
    return width;
}

// The chips say what they mean in words while the field is as wide as its minimum would be with those words in it.
// NB: Resizing the field never restarts a chip's timer, so its words only ever show within its first few seconds.
void LocationEdit::fit_in_use_chips()
{
    auto margins = textMargins();
    auto width_for_words = NativeTextEditingLineEdit::minimumSizeHint().width() - margins.left() - margins.right() + m_text_leading_margin + trailing_text_margin();
    for (auto* chip : m_in_use_chips)
        width_for_words += chip->width_missing_for_words();

    for (auto* chip : m_in_use_chips)
        chip->set_words_fit(width() >= width_for_words);
}

// The "Not secure" pill is inset as far from the field's leading edge as from its top and bottom. Any other indicator
// is an icon, centered in its button.
static int leading_indicator_inset(QWidget const& field, QToolButton const& indicator)
{
    if (indicator.property("notSecure").toBool())
        return (field.height() - indicator.height()) / 2;
    return LOCATION_LEADING_ICON_X - ((indicator.width() - indicator.iconSize().width()) / 2);
}

void LocationEdit::update_trailing_item_positions()
{
    auto button_size = m_leading_icon_button->size();
    m_leading_icon_button->move(leading_indicator_inset(*this, *m_leading_icon_button), (height() - button_size.height()) / 2);

    auto trailing_button_size = m_trailing_action_button->size();
    auto trailing_x = width() - trailing_button_size.width() - LOCATION_TRAILING_EDGE_MARGIN;
    auto trailing_y = (height() - trailing_button_size.height()) / 2;
    m_trailing_action_button->move(trailing_x, trailing_y);

    // NB: The items before the star are placed from the star's place, whether it shows or not.
    auto items_x = trailing_x;

    auto translate_button_size = m_translate_button->size();
    m_translate_button->move(items_x - translate_button_size.width(), (height() - translate_button_size.height()) / 2);
    m_translate_button->raise();
    if (!m_translate_button->isHidden())
        items_x -= translate_button_size.width();

    auto completion_title_size = m_completion_title->size();
    m_completion_title->move(width() - LOCATION_TRAILING_EDGE_MARGIN - LOCATION_TEXT_PADDING - completion_title_size.width(), (height() - completion_title_size.height()) / 2);

    m_zoom_indicator_button->setFixedHeight(height());
    auto zoom_button_size = m_zoom_indicator_button->size();
    auto zoom_y = (height() - zoom_button_size.height()) / 2;
    m_zoom_indicator_button->move(items_x - LOCATION_ZOOM_CHIP_GAP - zoom_button_size.width(), zoom_y);
    m_zoom_indicator_button->raise();

    // The location chip stands before the zoom chip, when there is one, and the microphone chip before the location
    // chip, when there is one.
    auto chip_x = items_x;
    if (!m_zoom_indicator_button->isHidden())
        chip_x -= LOCATION_ZOOM_CHIP_GAP + zoom_button_size.width();
    for (auto* chip : m_in_use_chips) {
        auto chip_size = chip->size();
        chip->move(chip_x - LOCATION_ZOOM_CHIP_GAP - chip_size.width(), (height() - chip_size.height()) / 2);
        chip->raise();
        if (!chip->isHidden())
            chip_x -= LOCATION_ZOOM_CHIP_GAP + chip_size.width();
    }
    m_trailing_action_button->raise();
}

void LocationEdit::search_engine_settings_changed()
{
    update_location_icon();
}

void LocationEdit::update_text_margins()
{
    if (!m_in_use_chips.is_empty())
        fit_in_use_chips();
    // QLineEdit centers the line of the font, which in fonts like Segoe UI has more room above the letters than below, so
    // the text looks low. A margin below it moves the text up by half as much, to center its capital letters.
    QFontMetricsF const metrics(font(), this);
    auto capitals_below_center = metrics.ascent() - (metrics.capHeight() + metrics.height()) / 2;
    auto bottom_margin = max(qRound(capitals_below_center * 2), 0);
    setTextMargins(m_text_leading_margin, 0, trailing_text_margin(), bottom_margin);
}

int LocationEdit::trailing_text_margin() const
{
    auto margin = LOCATION_TRAILING_EDGE_MARGIN + LOCATION_TRAILING_ACTION_WIDTH + LOCATION_TRAILING_ITEM_GAP - LOCATION_TEXT_PADDING;
    if (m_completion_title && !m_completion_title->isHidden())
        margin = max(margin, LOCATION_TRAILING_EDGE_MARGIN + m_completion_title->width() + LOCATION_TRAILING_ITEM_GAP);

    if (m_translate_button && !m_translate_button->isHidden())
        margin += m_translate_button->width();
    if (m_zoom_indicator_button && !m_zoom_indicator_button->isHidden())
        margin += m_zoom_indicator_button->width() + LOCATION_ZOOM_CHIP_GAP;
    for (auto* chip : m_in_use_chips) {
        if (!chip->isHidden())
            margin += chip->width() + LOCATION_ZOOM_CHIP_GAP;
    }

    return margin;
}

void LocationEdit::update_chrome_style()
{
    if (m_is_updating_chrome_style)
        return;

    m_is_updating_chrome_style = true;
    // Match the popup's palette without feeding our styled background into the next style update.
    auto style_sheet = ChromeStyle::location_edit_style_sheet(Theme::chrome_palette(*this));
    if (styleSheet() != style_sheet)
        setStyleSheet(style_sheet);
    m_is_updating_chrome_style = false;
    update_zoom_indicator();
    update_in_use_chip_icons();
}

void LocationEdit::schedule_chrome_style_update()
{
    if (m_has_pending_chrome_style_update)
        return;

    m_has_pending_chrome_style_update = true;
    QTimer::singleShot(0, this, [this] {
        update_chrome_style();
        m_autocomplete->schedule_chrome_style_update();
        update_focus_ring(m_focus_ring_opacity);
        // NB: The editing icon's color follows the appearance.
        m_editing_icon_kind = {};
        update_location_icon();
        update_zoom_indicator();
        highlight_location();
        update();
        m_has_pending_chrome_style_update = false;
    });
}

// While the address is being edited, the icon says where Return would go. It is rebuilt only when that changes.
void LocationEdit::update_editing_icon()
{
    auto icon = m_omnibox.editing_icon();
    auto favicon_png = icon.favicon_png.has_value() ? icon.favicon_png->bytes() : ReadonlyBytes {};
    if (m_editing_icon_kind == icon.kind && favicon_png == m_editing_favicon_png.bytes())
        return;

    m_editing_icon_kind = icon.kind;
    m_editing_favicon_png = MUST(ByteBuffer::copy(favicon_png));

    auto muted = Theme::chrome(*this).muted;
    if (icon.kind == WebView::Omnibox::EditingIcon::Kind::Search) {
        m_leading_icon_button->setIcon(create_chrome_icon(ChromeIcon::Search, muted));
        return;
    }

    if (icon.kind == WebView::Omnibox::EditingIcon::Kind::Extension) {
        m_leading_icon_button->setIcon(create_chrome_icon(ChromeIcon::Extensions, muted));
        return;
    }

    auto favicon = favicon_from_png(favicon_png, 16);
    m_leading_icon_button->setIcon(favicon.isNull() ? create_chrome_icon(ChromeIcon::Globe, muted) : favicon);
}

// Before the address, the field shows a button for the site's information, or a warning when the connection is not
// secure. While the address is being edited, an icon for where it would go stands in the place of the site's button.
void LocationEdit::update_location_icon()
{
    if (!m_leading_icon_button)
        return;

    // OPTIMIZATION: This runs several times per key press. While the editing icon is up and set for the current
    //               appearance, only the icon itself can change, so the button is not set up and laid out again.
    if (m_is_editing_location && m_shows_editing_icon && m_editing_icon_kind.has_value()) {
        update_editing_icon();
        return;
    }

    auto update_indicator_style = [this](bool not_secure) {
        if (m_leading_icon_button->property("notSecure").toBool() == not_secure)
            return;

        m_leading_icon_button->setProperty("notSecure", not_secure);
        m_leading_icon_button->style()->unpolish(m_leading_icon_button);
        m_leading_icon_button->style()->polish(m_leading_icon_button);
    };

    auto show_indicator = [&](int text_leading_margin) {
        m_leading_icon_button->show();
        auto inset = leading_indicator_inset(*this, *m_leading_icon_button);
        m_leading_icon_button->move(inset, (height() - m_leading_icon_button->height()) / 2);
        m_text_leading_margin = text_leading_margin;
        update_text_margins();
    };

    m_shows_site_settings_button = false;
    m_shows_editing_icon = false;
    m_leading_icon_button->setAttribute(Qt::WA_TransparentForMouseEvents, false);

    auto show_site_settings_button = [&] {
        update_indicator_style(false);
        m_leading_icon_button->setToolButtonStyle(Qt::ToolButtonIconOnly);
        m_leading_icon_button->setText({});
        m_leading_icon_button->setIcon(create_site_settings_icon(Theme::chrome_palette(*this), m_site_settings_knob_travel));
        m_shows_site_settings_button = true;
        m_leading_icon_button->setIconSize({ 16, 16 });
        m_leading_icon_button->setFixedSize(LOCATION_SITE_SETTINGS_BUTTON_WIDTH, LOCATION_PILL_HEIGHT);
        m_leading_icon_button->setToolTip("Site settings");
        show_indicator(LOCATION_TEXT_MARGIN_FOR_TEXT_X);
    };

    auto show_not_secure_indicator = [&] {
        update_indicator_style(true);
        m_leading_icon_button->setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
        m_leading_icon_button->setIcon(create_chrome_icon(ChromeIcon::Warning, Theme::chrome(*this).warning_ink));
        m_leading_icon_button->setIconSize({ 14, 14 });
        m_leading_icon_button->setText("Not secure");

        auto font = m_leading_icon_button->font();
        font.setPixelSize(12);
        font.setWeight(QFont::Medium);
        auto width = QFontMetrics(font).horizontalAdvance("Not secure") + 14 + 5 + LOCATION_PILL_HORIZONTAL_PADDING;
        m_leading_icon_button->setFixedSize(width, LOCATION_PILL_HEIGHT);
        m_leading_icon_button->setToolTip("The connection to this site is not secure");
        // NB: The pill is wider than the icon, so the text follows it.
        show_indicator(leading_indicator_inset(*this, *m_leading_icon_button) + width + LOCATION_LEADING_ITEM_GAP - LOCATION_TEXT_PADDING);
    };

    if (m_is_editing_location) {
        update_indicator_style(false);
        m_leading_icon_button->setToolButtonStyle(Qt::ToolButtonIconOnly);
        m_leading_icon_button->setText({});
        // NB: The button showed something else until now, or the appearance changed, so the icon is set afresh.
        m_editing_icon_kind = {};
        update_editing_icon();
        m_leading_icon_button->setIconSize({ 16, 16 });
        m_leading_icon_button->setFixedSize(LOCATION_SITE_SETTINGS_BUTTON_WIDTH, LOCATION_PILL_HEIGHT);
        m_leading_icon_button->setToolTip({});
        // NB: The icon only shows where the text goes, so a click on it lands in the text.
        m_leading_icon_button->setAttribute(Qt::WA_TransparentForMouseEvents, true);
        // NB: The icon of what Return will do is not the site settings button, so it never looks pressed.
        set_panel_open(*m_leading_icon_button, false);
        show_indicator(LOCATION_TEXT_MARGIN_FOR_TEXT_X);
        m_shows_editing_icon = true;
        return;
    }

    auto is_showing_insecure_url_for_display = !hasFocus()
        && m_url.has_value()
        && text() == display_url()
        && m_url->scheme() == "http"sv
        // NB: Loopback hosts are potentially trustworthy even over plain HTTP, so local servers get no warning.
        && !(m_url->host().has_value() && m_url->host()->is_loopback_or_localhost());

    // NB: Pages without a site of their own, such as about:blank, show the icon too, so there is always one in its
    //     place.
    if (is_showing_insecure_url_for_display)
        show_not_secure_indicator();
    else
        show_site_settings_button();
    set_panel_open(*m_leading_icon_button, m_site_settings_popover && m_site_settings_popover->isVisible());
}

void LocationEdit::update_zoom_indicator()
{
    if (!m_zoom_indicator_button)
        return;

    if (m_is_editing_location || m_url_is_hidden) {
        m_zoom_indicator_fade->stop();
        m_zoom_indicator_button->hide();
        return;
    }

    // The chip fades in when the page is zoomed and out when the zoom is reset. Its number changes in place.
    auto fade_to = [this](qreal opacity) {
        if (SystemAppearance::prefers_reduced_motion()) {
            m_zoom_indicator_fade->stop();
            m_zoom_indicator_opacity->setOpacity(opacity);
            if (opacity == 0) {
                m_zoom_indicator_button->hide();
                update_text_margins();
                update_trailing_item_positions();
            }
            return;
        }
        m_zoom_indicator_fade->stop();
        m_zoom_indicator_fade->setEasingCurve(opacity > 0 ? Motion::enter_easing() : Motion::exit_easing());
        m_zoom_indicator_fade->setStartValue(m_zoom_indicator_opacity->opacity());
        m_zoom_indicator_fade->setEndValue(opacity);
        m_zoom_indicator_fade->start();
    };

    auto visible = m_zoom_action && m_zoom_action->isVisible() && !m_zoom_action->text().isEmpty();
    if (!visible) {
        if (!m_zoom_indicator_button->isHidden())
            fade_to(0);
        return;
    }

    m_zoom_indicator_button->setText(m_zoom_action->text());
    m_zoom_indicator_button->setAccessibleName(tr("Page zoom, %1").arg(m_zoom_action->text()));
    m_zoom_indicator_button->setToolTip(m_zoom_action->toolTip());

    auto width = max(LOCATION_ZOOM_CHIP_MIN_WIDTH, m_zoom_indicator_button->fontMetrics().horizontalAdvance(m_zoom_indicator_button->text()) + 14);
    m_zoom_indicator_button->setFixedSize(width + 2, height());
    if (m_zoom_indicator_button->isHidden() || m_zoom_indicator_fade->endValue().toReal() == 0) {
        if (m_zoom_indicator_button->isHidden())
            m_zoom_indicator_opacity->setOpacity(0);
        m_zoom_indicator_button->show();
        fade_to(1);
    }

    update_text_margins();
    update_trailing_item_positions();
}

InUseChip& LocationEdit::in_use_chip_for(WebView::TabIndicator indicator) const
{
    for (auto* chip : m_in_use_chips) {
        if (chip->indicator() == indicator)
            return *chip;
    }
    VERIFY_NOT_REACHED();
}

void LocationEdit::set_in_use(WebView::TabIndicator indicator, bool in_use)
{
    in_use_chip_for(indicator).set_in_use(in_use);
}

void LocationEdit::describe_in_use(WebView::TabIndicator indicator, QString const& text, QString const& tool_tip)
{
    in_use_chip_for(indicator).set_description(text, tool_tip);
}

QWidget& LocationEdit::in_use_chip(WebView::TabIndicator indicator) const
{
    return in_use_chip_for(indicator);
}

void LocationEdit::follow_in_use_menu(WebView::TabIndicator indicator, QWidget& menu)
{
    follow_panel(*this, menu, in_use_chip_for(indicator));
}

void LocationEdit::update_in_use_chip_icons()
{
    for (auto* chip : m_in_use_chips)
        chip->update_icon(Theme::chrome_palette(*this));
}

void LocationEdit::highlight_location()
{
    // The event that carries the formatting would replace the text being composed with nothing.
    if (m_is_composing)
        return;

    auto url = ak_string_from_qstring(text());
    QList<QInputMethodEvent::Attribute> attributes;

    // The parts of the URL around the domain are secondary, but should not look disabled. In an inactive window, the
    // whole address drops to the muted color.
    auto is_inactive = ChromeStyle::window_activity(*this) == ChromeStyle::WindowActivity::Inactive;
    auto text_color = is_inactive ? Theme::chrome(*this).muted : ChromeStyle::chrome_text(Theme::chrome_palette(*this));
    auto darkened_text_color = text_color;
    if (!is_inactive)
        darkened_text_color.setAlpha(ChromeStyle::is_dark(Theme::chrome_palette(*this)) ? 178 : 148);

    QTextCharFormat dark_attributes;
    dark_attributes.setForeground(darkened_text_color);

    QTextCharFormat highlight_attributes;
    highlight_attributes.setForeground(text_color);

    auto append_attributes = [&](StringView scheme_and_subdomain, StringView effective_tld_plus_one, StringView remainder) {
        auto scheme_and_subdomain_length = static_cast<int>(qstring_from_ak_string(scheme_and_subdomain).length());
        auto effective_tld_plus_one_length = static_cast<int>(qstring_from_ak_string(effective_tld_plus_one).length());
        auto remainder_length = static_cast<int>(qstring_from_ak_string(remainder).length());

        attributes.append({
            QInputMethodEvent::TextFormat,
            -cursorPosition(),
            scheme_and_subdomain_length,
            dark_attributes,
        });

        attributes.append({
            QInputMethodEvent::TextFormat,
            scheme_and_subdomain_length - cursorPosition(),
            effective_tld_plus_one_length,
            highlight_attributes,
        });

        attributes.append({
            QInputMethodEvent::TextFormat,
            scheme_and_subdomain_length + effective_tld_plus_one_length - cursorPosition(),
            remainder_length,
            dark_attributes,
        });
    };

    if (m_url.has_value() && text() == display_url() && !editing_url().startsWith(text())) {
        auto url_with_scheme = MUST(String::formatted("{}://{}", m_url->scheme(), url));
        if (auto url_parts = WebView::break_url_into_parts(url_with_scheme); url_parts.has_value()) {
            auto subdomain = url_parts->scheme_and_subdomain.substring_view(m_url->scheme().length() + "://"sv.length());
            append_attributes(subdomain, url_parts->effective_tld_plus_one, url_parts->remainder);
        }
    } else if (auto url_parts = WebView::break_url_into_parts(url); url_parts.has_value()) {
        append_attributes(url_parts->scheme_and_subdomain, url_parts->effective_tld_plus_one, url_parts->remainder);
    }

    QInputMethodEvent event(QString(), attributes);
    TemporaryChange change { m_is_highlighting_location, true };
    QCoreApplication::sendEvent(this, &event);
}

// Programmatic text changes bypass textEdited, so the editing session must restart for the model to act
// on what the bar now shows.
void LocationEdit::set_text_and_restart_editing(QString const& text)
{
    setText(text);
    m_has_user_edited_text = false;
    m_url_changed_under_edited_text = false;
    // Qt ends a composition here without sending an event. The text was not highlighted while it lasted.
    if (exchange(m_is_composing, false))
        highlight_location();
    // The parked cursor and selection belonged to the text that was just replaced.
    if (m_parked_editing_session.has_value())
        m_parked_editing_session = ParkedEditingSession {};
    if (!m_omnibox.is_editing())
        return;

    // Without focus, the session is alive because a popup (for example the context menu) borrowed input;
    // the restarted session must stay suspended behind it.
    bool suspended = !hasFocus();
    m_omnibox.begin_editing(ak_string_from_qstring(text));
    m_omnibox.set_suspended(suspended);
    // NB: Setting the text redrew the editing icon for the session that was just replaced.
    update_location_icon();
}

void LocationEdit::set_url(Optional<URL::URL> url)
{
    // NB: The text can also be a completion of what the user typed. There's no editing session in an inactive window.
    auto user_input = m_omnibox.is_editing() ? qstring_from_ak_string(m_omnibox.query()) : text();
    auto is_in_use = m_omnibox.is_editing() || (!isActiveWindow() && window()->focusWidget() == this);
    auto keeps_text = is_in_use && m_has_user_edited_text
        && (m_url_is_hidden || m_url_changed_under_edited_text || !m_url.has_value() || user_input != editing_url());
    m_url = AK::move(url);

    if (keeps_text) {
        m_url_changed_under_edited_text = !m_url_is_hidden;
    } else if (m_url_is_hidden) {
        set_text_and_restart_editing({});
    } else if (m_url.has_value()) {
        // NB: A parked editing session still owns the omnibox, so it gets the text a focused omnibox would.
        auto is_editing = hasFocus() || m_parked_editing_session.has_value();
        auto selection_length = m_parked_editing_session.has_value() ? m_parked_editing_session->selection_length : selectedText().length();
        auto was_all_selected = is_editing && selection_length > 0 && selection_length == text().length();
        set_text_and_restart_editing(is_editing ? editing_url() : display_url());
        auto length = static_cast<int>(text().length());
        if (was_all_selected && m_parked_editing_session.has_value())
            m_parked_editing_session = ParkedEditingSession { .cursor_position = length, .selection_start = 0, .selection_length = length };
        else if (was_all_selected)
            selectAll();
        else
            setCursorPosition(0);
    }

    update_location_icon();
}

void LocationEdit::show_full_url_preserving_display_selection()
{
    if (!m_should_show_full_url_on_mouse_release)
        return;

    m_should_show_full_url_on_mouse_release = false;

    if (!m_url.has_value() || text() != display_url())
        return;

    auto selection_start = selectionStart();
    auto selection_length = selectedText().length();

    set_text_and_restart_editing(editing_url());

    if (selection_start != -1) {
        auto editing_selection_start = editing_url_position_for_display_position(selection_start);
        auto editing_selection_end = editing_url_position_for_display_position(selection_start + selection_length);
        setSelection(editing_selection_start, editing_selection_end - editing_selection_start);
    } else {
        selectAll();
    }

    highlight_location();
}

int LocationEdit::editing_url_position_for_display_position(int display_position) const
{
    VERIFY(m_url.has_value());

    auto display = display_url();
    auto editing = editing_url();
    display_position = qBound(0, display_position, display.length());

    if (editing.startsWith(display))
        return display_position;

    auto scheme_length = static_cast<int>(m_url->scheme().length() + "://"sv.length());

    int userinfo_length = 0;
    if (!m_url->username().is_empty() || !m_url->password().is_empty()) {
        userinfo_length = static_cast<int>(m_url->username().length()) + 1;
        if (!m_url->password().is_empty())
            userinfo_length += 1 + static_cast<int>(m_url->password().length());
    }

    if (display_position < userinfo_length)
        return scheme_length + display_position;

    auto www_length = m_url->serialized_host().starts_with("www."sv, CaseSensitivity::CaseInsensitive) ? 4 : 0;
    return min(scheme_length + www_length + display_position, editing.length());
}

// The field never shows the address of the new tab page, so that it is empty there, ready to be typed in. A website
// chosen as the new tab page is shown, as on any other tab.
QString LocationEdit::serialized_url() const
{
    VERIFY(m_url.has_value());
    if (m_settings.is_builtin_new_tab_page(*m_url))
        return {};
    return qstring_from_ak_string(m_url->serialize());
}

void LocationEdit::text_was_edited()
{
    m_has_user_edited_text = true;

    bool cursor_at_end = !hasSelectedText() && cursorPosition() == text().length();
    m_omnibox.text_edited(ak_string_from_qstring(text()), cursor_at_end);
    update_completion_title();
}

void LocationEdit::inputMethodEvent(QInputMethodEvent* event)
{
    if (m_is_highlighting_location) {
        NativeTextEditingLineEdit::inputMethodEvent(event);
        return;
    }

    auto was_composing = m_is_composing;
    m_is_composing = !event->preeditString().isEmpty();
    NativeTextEditingLineEdit::inputMethodEvent(event);

    // A composition that ends without text leaves the field without the completion that was held back.
    if (was_composing && !m_is_composing && event->commitString().isEmpty())
        text_was_edited();

    if (was_composing && !m_is_composing)
        highlight_location();
}

Optional<URL::URL> LocationEdit::url_shown_for_editing() const
{
    Optional<WebView::AutocompleteSuggestion const&> previewed_suggestion;
    if (auto selected_suggestion = m_omnibox.selected_suggestion(); m_omnibox.is_row_preview() && selected_suggestion.has_value())
        previewed_suggestion = m_omnibox.suggestions()[*selected_suggestion];

    // A previewed search is text to search for, also when it reads like the address of the page.
    if (previewed_suggestion.has_value() && (previewed_suggestion->source == WebView::AutocompleteSuggestionSource::Search || previewed_suggestion->source == WebView::AutocompleteSuggestionSource::ChooseSearchEngine))
        return {};

    if (previewed_suggestion.has_value()) {
        auto suggestion_url = URL::Parser::basic_parse(previewed_suggestion->text);
        if (suggestion_url.has_value() && qstring_from_ak_string(WebView::url_for_editing(*suggestion_url)) == text())
            return suggestion_url;
    }

    if (!m_url.has_value())
        return {};
    auto is_unedited_display_url = m_should_show_full_url_on_mouse_release && text() == display_url();
    if (text() == editing_url() || is_unedited_display_url)
        return m_url;
    return {};
}

Optional<QString> LocationEdit::selected_url_to_copy() const
{
    auto shown_url = url_shown_for_editing();
    if (!shown_url.has_value() || selectionStart() != 0)
        return {};

    auto selected_text = selectedText();
    if (selected_text == text())
        return qstring_from_ak_string(shown_url->serialize());

    auto selected_url_text = ak_string_from_qstring(selected_text);
    if (selected_url_text.is_ascii())
        return {};

    auto selected_url = URL::Parser::basic_parse(selected_url_text);
    if (!selected_url.has_value() || !selected_url->host().has_value() || selected_url->host() != shown_url->host())
        return {};

    // A prefix that the parser reads as another address, such as one that ends in "..", is copied as it is shown.
    auto reads_back_as_selected = [&](StringView suffix) {
        return WebView::url_for_editing(*selected_url) == MUST(String::formatted("{}{}", selected_url_text, suffix));
    };
    if (!reads_back_as_selected(""sv) && !reads_back_as_selected("/"sv))
        return {};
    return qstring_from_ak_string(selected_url->serialize());
}

void LocationEdit::copy_selected_text()
{
    if (auto url = selected_url_to_copy(); url.has_value()) {
        QGuiApplication::clipboard()->setText(*url);
    } else {
        copy();
    }
}

void LocationEdit::cut_selected_text()
{
    if (isReadOnly() || !hasSelectedText())
        return;
    copy_selected_text();
    m_omnibox.will_delete_text();
    del();
}

QString LocationEdit::editing_url() const
{
    VERIFY(m_url.has_value());
    if (m_settings.is_builtin_new_tab_page(*m_url))
        return {};
    return qstring_from_ak_string(WebView::url_for_editing(*m_url));
}

QString LocationEdit::display_url() const
{
    VERIFY(m_url.has_value());
    if (m_settings.is_builtin_new_tab_page(*m_url))
        return {};
    if (m_shows_host_only && m_url->scheme().is_one_of("http"sv, "https"sv)) {
        auto authority = qstring_from_ak_string(WebView::authority_for_display(*m_url));
        if (!authority.isRightToLeft())
            return authority;

        // A host that starts with right-to-left text is shown with its scheme.
        auto address = editing_url();
        auto scheme_length = static_cast<qsizetype>(m_url->scheme().length() + "://"sv.length());
        return address.left(address.indexOf('/', scheme_length));
    }
    return qstring_from_ak_string(WebView::url_for_display(*m_url));
}

void LocationEdit::set_shows_host_only(bool shows_host_only)
{
    if (m_shows_host_only == shows_host_only)
        return;
    auto was_showing_display_url = m_url.has_value() && !hasFocus() && text() == display_url();
    m_shows_host_only = shows_host_only;
    if (was_showing_display_url) {
        set_text_and_restart_editing(display_url());
        setCursorPosition(0);
        highlight_location();
    }
}

void LocationEdit::set_suggestions_host(QWidget* host)
{
    m_autocomplete->set_host(host);
}

}
