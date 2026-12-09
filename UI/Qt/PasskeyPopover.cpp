/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/BrowserVersion.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/PasskeyPopover.h>
#include <UI/Qt/StringUtils.h>
#include <UI/Qt/SystemAppearance.h>
#include <UI/Qt/Theme.h>

#include <QApplication>
#include <QFrame>
#include <QHBoxLayout>
#include <QHideEvent>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QMouseEvent>
#include <QPainter>
#include <QPushButton>
#include <QScrollArea>
#include <QShowEvent>
#include <QTimer>
#include <QVBoxLayout>
#include <QVariantAnimation>

namespace Ladybird {

static constexpr int PASSKEY_PROMPT_WIDTH = 352;
static constexpr int PASSKEY_PROMPT_MARGIN = 16;
// The width that the text of an option has: the card without its margins, the padding of the row and its icon.
// NB: A list with more options than this scrolls, so that the popover fits in the window. The last row that shows is
//     cut off, which tells the user that there are more.
static constexpr size_t PASSKEY_OPTIONS_SHOWN_AT_ONCE = 6;
static constexpr int PASSKEY_OPTION_ROW_HEIGHT = 38;
static constexpr int PASSKEY_OPTION_TEXT_WIDTH = PASSKEY_PROMPT_WIDTH - 2 * PASSKEY_PROMPT_MARGIN - 64;
// The shortest PIN that a security key takes.
static constexpr int SHORTEST_SECURITY_KEY_PIN = 4;

// A security key with rings that spread out from it, while the browser waits for the user to touch theirs.
class TouchIndicator final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit TouchIndicator(QWidget* parent)
        : QWidget(parent)
    {
        setFixedHeight(2 * (DISC_RADIUS + RING_TRAVEL) + 8);

        m_animation = new QVariantAnimation(this);
        m_animation->setStartValue(0.0);
        m_animation->setEndValue(1.0);
        m_animation->setDuration(1800);
        m_animation->setLoopCount(-1);
        QObject::connect(m_animation, &QVariantAnimation::valueChanged, this, [this](QVariant const& value) {
            m_progress = value.toReal();
            update();
        });
    }

private:
    static constexpr int DISC_RADIUS = 24;
    static constexpr int RING_TRAVEL = 14;
    static constexpr int ICON_SIZE = 24;

    virtual void showEvent(QShowEvent* event) override
    {
        QWidget::showEvent(event);
        if (!SystemAppearance::prefers_reduced_motion())
            m_animation->start();
    }

    virtual void hideEvent(QHideEvent* event) override
    {
        QWidget::hideEvent(event);
        m_animation->stop();
    }

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);

        auto const& panel = Theme::panel();
        auto center = QRectF(rect()).center();

        auto paint_ring = [&](qreal travel) {
            auto color = panel.link;
            color.setAlphaF(0.45 * (1 - travel));
            painter.setPen(QPen(color, 1.5));
            painter.setBrush(Qt::NoBrush);
            auto radius = DISC_RADIUS + RING_TRAVEL * travel;
            painter.drawEllipse(center, radius, radius);
        };
        if (m_animation->state() == QAbstractAnimation::Running) {
            // Two rings, half a turn apart.
            paint_ring(m_progress);
            paint_ring(m_progress < 0.5 ? m_progress + 0.5 : m_progress - 0.5);
        } else {
            paint_ring(0.4);
        }

        painter.setPen(Qt::NoPen);
        painter.setBrush(panel.information);
        painter.drawEllipse(center, DISC_RADIUS, DISC_RADIUS);

        auto icon = create_chrome_icon(ChromeIcon::SecurityKey, panel.link).pixmap(QSize(ICON_SIZE, ICON_SIZE), devicePixelRatioF());
        painter.drawPixmap(QPointF(center.x() - ICON_SIZE / 2.0, center.y() - ICON_SIZE / 2.0), icon);
    }

    QVariantAnimation* m_animation { nullptr };
    qreal m_progress { 0 };
};

// The QR code that a phone scans to be the authenticator of the ceremony. It is dark on white in every theme, with the
// light modules around it that a reader needs.
class QRCodeView final : public QWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    QRCodeView(ReadonlyBytes modules, int size, QWidget* parent)
        : QWidget(parent)
        , m_modules(MUST(ByteBuffer::copy(modules)))
        , m_size(size)
    {
        setFixedSize(SIDE, SIDE);
        setAccessibleName(QStringLiteral("QR code to scan with your phone"));
    }

private:
    static constexpr int SIDE = 208;
    static constexpr int QUIET_ZONE = 4;

    virtual void paintEvent(QPaintEvent*) override
    {
        QPainter painter(this);
        painter.setRenderHint(QPainter::Antialiasing);
        painter.setPen(Qt::NoPen);
        painter.setBrush(Qt::white);
        painter.drawRoundedRect(rect(), 8, 8);

        painter.setRenderHint(QPainter::Antialiasing, false);
        painter.setBrush(Qt::black);
        // NB: Each module ends where the next one starts, so that no light line shows between two dark modules.
        auto module_size = static_cast<qreal>(SIDE) / (m_size + 2 * QUIET_ZONE);
        auto edge = [&](int index) { return qRound((index + QUIET_ZONE) * module_size * devicePixelRatioF()) / devicePixelRatioF(); };
        for (int y = 0; y < m_size; ++y) {
            for (int x = 0; x < m_size; ++x) {
                if (m_modules[static_cast<size_t>(y) * m_size + x])
                    painter.drawRect(QRectF(QPointF(edge(x), edge(y)), QPointF(edge(x + 1), edge(y + 1))));
            }
        }
    }

    ByteBuffer m_modules;
    int m_size { 0 };
};

// The side of the square that the modules make, or nothing when they make none that a QR code can be.
static Optional<int> qr_code_size(ReadonlyBytes modules)
{
    // NB: A QR code has from 21 to 177 modules on a side.
    for (int size = 21; size <= 177; size += 4) {
        if (modules.size() == static_cast<size_t>(size) * size)
            return size;
    }
    return {};
}

PasskeyPopover::PasskeyPopover(QWidget* parent)
    : Popover(parent)
{
    setAccessibleName("Passkey");
    card().setObjectName("LadybirdPasskeyPrompt");
    card().setFixedWidth(PASSKEY_PROMPT_WIDTH);

    auto* layout = new QVBoxLayout(&card());
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);
}

void PasskeyPopover::update_chrome_style(QPalette const& palette)
{
    setPalette(palette);
    setStyleSheet(ChromeStyle::passkey_prompt_style_sheet(palette));
    update_icons();
    update();
}

void PasskeyPopover::update_icons()
{
    if (m_icon_tile)
        m_icon_tile->setPixmap(create_chrome_icon(m_icon, Theme::panel().link).pixmap(QSize(18, 18), devicePixelRatioF()));
    for (auto& update_icon : m_icon_updaters)
        update_icon();
}

// Every step is laid out like a message popover: an icon in a tile before the title, what the step is about below
// that, and then its controls.
QVBoxLayout& PasskeyPopover::begin_step(Step step, ChromeIcon icon, QString const& title, QString const& body)
{
    // A step that takes the place of one the user did not answer leaves that one without an answer.
    give_no_answer();

    ++m_step_serial;
    m_step = step;
    m_icon = icon;
    m_icon_updaters.clear();
    m_qr_code = nullptr;
    m_phone_status = nullptr;
    m_pin_field = nullptr;
    m_pin_confirmation_field = nullptr;
    m_pin_submit_button = nullptr;

    if (m_content) {
        card().layout()->removeWidget(m_content);
        m_content->hide();
        m_content->deleteLater();
    }
    m_content = new QWidget(&card());
    card().layout()->addWidget(m_content);

    auto* layout = new QVBoxLayout(m_content);
    layout->setContentsMargins(PASSKEY_PROMPT_MARGIN, PASSKEY_PROMPT_MARGIN, PASSKEY_PROMPT_MARGIN, PASSKEY_PROMPT_MARGIN);
    layout->setSpacing(6);

    auto* header = new QHBoxLayout;
    header->setSpacing(12);
    m_icon_tile = new QLabel(m_content);
    m_icon_tile->setObjectName("LadybirdPasskeyPromptIcon");
    m_icon_tile->setFixedSize(32, 32);
    m_icon_tile->setAlignment(Qt::AlignCenter);
    header->addWidget(m_icon_tile, 0, Qt::AlignTop);

    auto* text = new QVBoxLayout;
    text->setSpacing(2);
    auto* title_label = new QLabel(title, m_content);
    title_label->setObjectName("LadybirdPasskeyPromptTitle");
    title_label->setTextFormat(Qt::PlainText);
    title_label->setWordWrap(true);
    text->addWidget(title_label);
    if (!body.isEmpty()) {
        auto* body_label = new QLabel(body, m_content);
        body_label->setObjectName("LadybirdPasskeyPromptBody");
        body_label->setTextFormat(Qt::PlainText);
        body_label->setWordWrap(true);
        text->addWidget(body_label);
    }
    header->addLayout(text, 1);
    layout->addLayout(header);
    layout->addSpacing(8);

    return *layout;
}

QPushButton& PasskeyPopover::add_button(QVBoxLayout& layout, char const* object_name, QString const& text)
{
    auto* button = new QPushButton(text, m_content);
    button->setObjectName(object_name);
    // NB: The platform style lays out a push button by a frame of its own rather than by the button, which would
    //     make it overlap its neighbors.
    button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    layout.addWidget(button);
    return *button;
}

void PasskeyPopover::fit_to_content()
{
    card().layout()->activate();
    // NB: The size hint of a label that wraps its text does not know how wide the label is, and is too short for a
    //     text of more than two lines. The card has a fixed width, so its height comes from that.
    card().setFixedHeight(card().heightForWidth(card().width()));
    adjustSize();
    if (on_layout_change)
        on_layout_change();
}

void PasskeyPopover::present(QWidget* widget_to_focus, TakeFocus take_focus)
{
    update_icons();
    m_content->show();
    fit_to_content();
    set_leaves_keyboard_to_page(take_focus == TakeFocus::No);
    if (m_suspended)
        return;
    show();
    if (on_layout_change)
        on_layout_change();
    if (take_focus == TakeFocus::No)
        return;
    // A step with one button shows no focus ring on it: Return and Escape both leave such a step.
    if (widget_to_focus)
        widget_to_focus->setFocus();
    else
        setFocus();
}

void PasskeyPopover::show_choice(WebView::PasskeyChoiceKind kind, QString const& site, Vector<Utf16String> const& options, WebView::PasskeyChoiceCallback on_choice)
{
    if (options.is_empty()) {
#if defined(AK_OS_MACOS)
        auto explanation = QStringLiteral("Passkeys from other browsers and from iCloud Keychain are not available in " BROWSER_NAME ". Sign in another way, then create a passkey here.");
#else
        auto explanation = QStringLiteral("Passkeys from other browsers are not available in " BROWSER_NAME ". Sign in another way, then create a passkey here.");
#endif
        auto& layout = begin_step(Step::Choice, ChromeIcon::Passkey, QStringLiteral("No passkey for %1").arg(site), explanation);
        m_on_choice = AK::move(on_choice);
        auto& close = add_button(layout, "LadybirdPasskeyPromptClose", QStringLiteral("OK"));
        QObject::connect(&close, &QPushButton::clicked, this, [this] { leave(); });
        present(nullptr);
        return;
    }

    bool is_other_ways = kind == WebView::PasskeyChoiceKind::OtherWaysToSignIn || kind == WebView::PasskeyChoiceKind::OtherWaysToCreate || kind == WebView::PasskeyChoiceKind::PasskeysNotRead;
    bool is_for_new_passkey = kind == WebView::PasskeyChoiceKind::Authenticator || kind == WebView::PasskeyChoiceKind::OtherWaysToCreate;
    auto body = is_for_new_passkey ? QStringLiteral("Choose where to keep the passkey.") : QStringLiteral("Choose a passkey to sign in with.");
    if (is_other_ways)
        body = QStringLiteral(BROWSER_NAME " could not confirm that it is you.");
    if (kind == WebView::PasskeyChoiceKind::PasskeysNotRead) {
#if defined(AK_OS_MACOS)
        body = QStringLiteral(BROWSER_NAME " could not read your passkeys from the keychain.");
#else
        body = QStringLiteral(BROWSER_NAME " could not read your passkeys. The keyring that keeps them can be locked.");
#endif
    }
    auto& layout = begin_step(Step::Choice, ChromeIcon::Passkey,
        is_for_new_passkey ? QStringLiteral("Create a passkey for %1").arg(site) : QStringLiteral("Sign in to %1").arg(site), body);
    m_on_choice = AK::move(on_choice);

    auto* rows_widget = new QWidget(m_content);
    auto* rows = new QVBoxLayout(rows_widget);
    rows->setContentsMargins(0, 0, 0, 0);
    rows->setSpacing(2);
    if (options.size() > PASSKEY_OPTIONS_SHOWN_AT_ONCE) {
        auto* scroll_area = new QScrollArea(m_content);
        scroll_area->setFrameShape(QFrame::NoFrame);
        scroll_area->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
        scroll_area->setWidgetResizable(true);
        scroll_area->setWidget(rows_widget);
        // NB: QScrollArea fills the background of the widget it scrolls, but the list sits on the card.
        rows_widget->setAutoFillBackground(false);
        scroll_area->viewport()->setAutoFillBackground(false);
        scroll_area->setFixedHeight(static_cast<int>(PASSKEY_OPTIONS_SHOWN_AT_ONCE) * PASSKEY_OPTION_ROW_HEIGHT + PASSKEY_OPTION_ROW_HEIGHT / 2);
        layout.addWidget(scroll_area);
    } else {
        layout.addWidget(rows_widget);
    }

    QPushButton* first_option = nullptr;
    for (size_t index = 0; index < options.size(); ++index) {
        bool is_last = index + 1 == options.size();
        auto icon = ChromeIcon::Person;
        if (is_for_new_passkey || is_other_ways)
            icon = index == 0 ? ChromeIcon::Passkey : ChromeIcon::SecurityKey;
        else if (kind == WebView::PasskeyChoiceKind::AccountOrSecurityKey && is_last)
            icon = ChromeIcon::SecurityKey;

        // The security key is another way to sign in than the passkeys above it.
        if (icon == ChromeIcon::SecurityKey && !is_for_new_passkey && !is_other_ways) {
            auto* separator = new QFrame(m_content);
            separator->setObjectName("LadybirdPasskeyPromptSeparator");
            separator->setFixedHeight(1);
            rows->addSpacing(4);
            rows->addWidget(separator);
            rows->addSpacing(4);
        }

        auto text = qstring_from_utf16_string(options[index]);
        auto& option = add_button(*rows, "LadybirdPasskeyPromptOption", QStringLiteral(" %1").arg(fontMetrics().elidedText(text, Qt::ElideMiddle, PASSKEY_OPTION_TEXT_WIDTH).replace(QLatin1Char('&'), QStringLiteral("&&"))));
        option.setAccessibleName(text);
        option.setToolTip(text);
        option.setIconSize(QSize(16, 16));
        m_icon_updaters.append([button = &option, icon] {
            button->setIcon(create_chrome_icon(icon, Theme::panel().body));
        });
        QObject::connect(&option, &QPushButton::clicked, this, [this, index] {
            auto on_choice = AK::move(m_on_choice);
            m_on_choice = nullptr;
            wait_for_next_step();
            if (on_choice)
                on_choice(static_cast<u32>(index));
        });
        if (!first_option)
            first_option = &option;
    }

    layout.addSpacing(8);
    auto& cancel = add_button(layout, "LadybirdPasskeyPromptCancel", QStringLiteral("Cancel"));
    QObject::connect(&cancel, &QPushButton::clicked, this, [this] { leave(); });
    // The user is in a form control of the page, and can go on typing there.
    if (kind == WebView::PasskeyChoiceKind::AccountForFormControl)
        present(nullptr, TakeFocus::No);
    else
        present(first_option);
}

void PasskeyPopover::show_security_key_prompt(WebView::SecurityKeyPromptKind kind, QString const& site, ReadonlyBytes qr_code, Function<void()> on_cancel)
{
    auto qr_code_size = Ladybird::qr_code_size(qr_code);
    auto& layout = begin_step(Step::SecurityKey, ChromeIcon::Passkey,
        kind == WebView::SecurityKeyPromptKind::SignIn ? QStringLiteral("Sign in to %1").arg(site) : QStringLiteral("Create a passkey for %1").arg(site),
        qr_code_size.has_value()
            ? QStringLiteral("Scan this code with the camera of your phone, or connect your security key and touch it.")
            : QStringLiteral("Connect your security key and touch it."));
    m_on_cancel = AK::move(on_cancel);

    if (qr_code_size.has_value()) {
        layout.addSpacing(8);
        m_qr_code = new QRCodeView(qr_code, *qr_code_size, m_content);
        layout.addWidget(m_qr_code, 0, Qt::AlignHCenter);
        m_phone_status = new QLabel(m_content);
        m_phone_status->setObjectName("LadybirdPasskeyPromptBody");
        m_phone_status->setTextFormat(Qt::PlainText);
        m_phone_status->setWordWrap(true);
        m_phone_status->setAlignment(Qt::AlignHCenter);
        m_phone_status->hide();
        layout.addWidget(m_phone_status);
    } else {
        layout.addWidget(new TouchIndicator(m_content));
    }
    layout.addSpacing(8);
    auto& cancel = add_button(layout, "LadybirdPasskeyPromptCancel", QStringLiteral("Cancel"));
    QObject::connect(&cancel, &QPushButton::clicked, this, [this] { leave(); });
    present(nullptr);
}

void PasskeyPopover::show_phone_state(WebView::PhonePromptState state)
{
    if (m_step != Step::SecurityKey || !m_qr_code || !m_phone_status)
        return;

    QString status;
    switch (state) {
    case WebView::PhonePromptState::ShowsQRCode:
        break;
    case WebView::PhonePromptState::BluetoothIsOff:
        status = QStringLiteral("Turn on Bluetooth on this computer to use your phone.");
        break;
    case WebView::PhonePromptState::BluetoothIsNotAllowed:
        status = QStringLiteral("Allow " BROWSER_NAME " to use Bluetooth in the settings of this computer to use your phone.");
        break;
    case WebView::PhonePromptState::NoBluetooth:
        status = QStringLiteral("This computer has no Bluetooth, so it cannot use your phone.");
        break;
    case WebView::PhonePromptState::Connecting:
        status = QStringLiteral("Connecting to your phone…");
        break;
    case WebView::PhonePromptState::WaitingForUser:
        status = QStringLiteral("Continue on your phone.");
        break;
    }
    // NB: A phone that scanned the QR code has no more use for it, and no other phone can use it.
    m_qr_code->setVisible(status.isEmpty());
    m_phone_status->setText(status);
    m_phone_status->setVisible(!status.isEmpty());

    fit_to_content();
}

void PasskeyPopover::show_pin_prompt(WebView::PinPromptReason reason, QString const& site, Function<void(Optional<String>)> on_pin)
{
    QString title;
    QString body;
    QString accessible_name;
    m_shortest_pin = WebView::shortest_browser_pin;
    switch (reason) {
    case WebView::PinPromptReason::SecurityKeyRequired:
    case WebView::PinPromptReason::SecurityKeyWrong:
        title = QStringLiteral("Enter the PIN of your security key");
        body = QStringLiteral("Your security key needs its PIN for %1.").arg(site);
        accessible_name = QStringLiteral("PIN of the security key");
        m_shortest_pin = SHORTEST_SECURITY_KEY_PIN;
        break;
    case WebView::PinPromptReason::NewBrowserPin:
        title = QStringLiteral("Choose a PIN for your passkeys");
        body = QStringLiteral(BROWSER_NAME " asks for this PIN each time you use a passkey that it keeps. Use at least %1 characters. If you forget the PIN, those passkeys are lost.").arg(WebView::shortest_browser_pin);
        accessible_name = QStringLiteral("New PIN for your passkeys");
        break;
    case WebView::PinPromptReason::BrowserPinRequired:
    case WebView::PinPromptReason::BrowserPinWrong:
        title = QStringLiteral("Enter the PIN of your passkeys");
        body = QStringLiteral(BROWSER_NAME " needs the PIN of your passkeys for %1.").arg(site);
        accessible_name = QStringLiteral("PIN of your passkeys");
        break;
    }
    auto& layout = begin_step(Step::Pin, ChromeIcon::Passkey, title, body);
    m_on_pin = AK::move(on_pin);

    auto add_pin_field = [&](QString const& placeholder, QString const& name) {
        auto* field = new QLineEdit(m_content);
        field->setEchoMode(QLineEdit::Password);
        field->setPlaceholderText(placeholder);
        field->setAccessibleName(name);
        field->setAttribute(Qt::WA_MacShowFocusRect, false);
        layout.addWidget(field);
        return field;
    };
    m_pin_field = add_pin_field(QStringLiteral("PIN"), accessible_name);
    // NB: A new PIN that the user mistyped would cost them the passkeys that it then keeps.
    if (reason == WebView::PinPromptReason::NewBrowserPin)
        m_pin_confirmation_field = add_pin_field(QStringLiteral("PIN again"), QStringLiteral("New PIN for your passkeys, again"));

    if (reason == WebView::PinPromptReason::SecurityKeyWrong || reason == WebView::PinPromptReason::BrowserPinWrong) {
        // NB: Nothing gives back a PIN of the browser that the user forgot. The only way on is a new PIN, and the user
        //     gets to choose one when the browser keeps no passkeys.
        auto text = reason == WebView::PinPromptReason::BrowserPinWrong
            ? QStringLiteral("That PIN was not correct. Try again. If you forgot the PIN, remove your passkeys in Settings to choose a new one.")
            : QStringLiteral("That PIN was not correct. Try again.");
        auto* error = new QLabel(text, m_content);
        error->setObjectName("LadybirdPasskeyPromptError");
        error->setWordWrap(true);
        layout.addWidget(error);
    }

    layout.addSpacing(8);
    auto* buttons = new QHBoxLayout;
    buttons->setSpacing(8);
    layout.addLayout(buttons);

    auto* cancel = new QPushButton(QStringLiteral("Cancel"), m_content);
    cancel->setObjectName("LadybirdPasskeyPromptCancel");
    cancel->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    buttons->addWidget(cancel, 1);
    QObject::connect(cancel, &QPushButton::clicked, this, [this] { leave(); });

    m_pin_submit_button = new QPushButton(QStringLiteral("Continue"), m_content);
    m_pin_submit_button->setObjectName("LadybirdPasskeyPromptPrimary");
    m_pin_submit_button->setAttribute(Qt::WA_LayoutUsesWidgetRect);
    m_pin_submit_button->setEnabled(false);
    buttons->addWidget(m_pin_submit_button, 1);
    QObject::connect(m_pin_submit_button, &QPushButton::clicked, this, [this] { submit_pin(); });

    for (auto* field : { m_pin_field, m_pin_confirmation_field }) {
        if (!field)
            continue;
        QObject::connect(field, &QLineEdit::textChanged, this, [this] { m_pin_submit_button->setEnabled(can_submit_pin()); });
        QObject::connect(field, &QLineEdit::returnPressed, this, [this] { submit_pin(); });
    }
    present(m_pin_field);
}

bool PasskeyPopover::can_submit_pin() const
{
    if (!m_pin_field)
        return false;
    // NB: The vault and a security key count the code points of the PIN in Unicode Normalization Form C. A PIN with
    //     enough UTF-16 code units can have too few of those.
    auto pin = m_pin_field->text();
    if (pin.normalized(QString::NormalizationForm_C).toUcs4().size() < m_shortest_pin)
        return false;
    return !m_pin_confirmation_field || m_pin_confirmation_field->text() == pin;
}

void PasskeyPopover::clear_pin_fields()
{
    if (m_pin_field)
        m_pin_field->clear();
    if (m_pin_confirmation_field)
        m_pin_confirmation_field->clear();
}

void PasskeyPopover::submit_pin()
{
    if (!m_on_pin || !can_submit_pin())
        return;
    auto on_pin = AK::move(m_on_pin);
    m_on_pin = nullptr;
    auto pin = ak_string_from_qstring(m_pin_field->text());
    // NB: The PIN stays in the field no longer than the user needs it there.
    clear_pin_fields();
    wait_for_next_step();
    on_pin(AK::move(pin));
}

void PasskeyPopover::show_message(WebView::PasskeyMessage message, QString const& site)
{
    QString title;
    QString body;
    switch (message) {
    case WebView::PasskeyMessage::SecurityKeyHasNoPasskey:
        title = QStringLiteral("No passkey for %1 on this security key").arg(site);
        body = QStringLiteral("Sign in another way, or use the security key that has your passkey for this site.");
        break;
    case WebView::PasskeyMessage::SecurityKeyAlreadyHasPasskey:
        title = QStringLiteral("This security key already has your passkey");
        body = QStringLiteral("It has a passkey for your account on %1, so it needs no other.").arg(site);
        break;
    case WebView::PasskeyMessage::SecurityKeyPinBlocked:
        title = QStringLiteral("This security key takes no more PINs");
        body = QStringLiteral("Remove the key and connect it again to try once more. After too many wrong PINs, a key must be reset before it works again.");
        break;
    case WebView::PasskeyMessage::SecurityKeyNotSupported:
        title = QStringLiteral("This security key cannot do what %1 asks for").arg(site);
        break;
    case WebView::PasskeyMessage::PhoneHasNoPasskey:
        title = QStringLiteral("No passkey for %1 on this phone").arg(site);
        body = QStringLiteral("Sign in another way, or use the device that has your passkey for this site.");
        break;
    case WebView::PasskeyMessage::PhoneAlreadyHasPasskey:
        title = QStringLiteral("This phone already has your passkey");
        body = QStringLiteral("It has a passkey for your account on %1, so it needs no other.").arg(site);
        break;
    case WebView::PasskeyMessage::PhoneNotSupported:
        title = QStringLiteral("This phone cannot do what %1 asks for").arg(site);
        break;
    }

    auto& layout = begin_step(Step::Message, ChromeIcon::Warning, title, body);
    auto& close = add_button(layout, "LadybirdPasskeyPromptClose", QStringLiteral("OK"));
    QObject::connect(&close, &QPushButton::clicked, this, [this] { leave(); });
    present(nullptr);
}

void PasskeyPopover::wait_for_next_step()
{
    if (m_content)
        m_content->setEnabled(false);
}

void PasskeyPopover::give_no_answer()
{
    auto on_choice = AK::move(m_on_choice);
    m_on_choice = nullptr;
    auto on_pin = AK::move(m_on_pin);
    m_on_pin = nullptr;
    auto on_cancel = AK::move(m_on_cancel);
    m_on_cancel = nullptr;

    if (on_choice)
        on_choice({});
    if (on_pin)
        on_pin({});
    if (on_cancel)
        on_cancel();
}

void PasskeyPopover::set_leaves_keyboard_to_page(bool leaves_keyboard_to_page)
{
    if (m_leaves_keyboard_to_page == leaves_keyboard_to_page)
        return;
    m_leaves_keyboard_to_page = leaves_keyboard_to_page;

    // NB: A window hides as its flags change, which is not the user leaving the step.
    auto was_hiding_itself = exchange(m_is_hiding_itself, true);
    setWindowFlags((leaves_keyboard_to_page ? Qt::ToolTip : Qt::Popup) | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint);
    setAttribute(Qt::WA_ShowWithoutActivating, leaves_keyboard_to_page);
    m_is_hiding_itself = was_hiding_itself;

    if (leaves_keyboard_to_page)
        qApp->installEventFilter(this);
    else
        qApp->removeEventFilter(this);
}

bool PasskeyPopover::eventFilter(QObject* watched, QEvent* event)
{
    if (m_leaves_keyboard_to_page && isVisible()) {
        if (event->type() == QEvent::MouseButtonPress) {
            auto position = static_cast<QMouseEvent*>(event)->globalPosition().toPoint();
            if (!QRect(card().mapToGlobal(QPoint(0, 0)), card().size()).contains(position))
                leave();
        } else if (event->type() == QEvent::KeyPress && static_cast<QKeyEvent*>(event)->key() == Qt::Key_Escape) {
            leave();
        }
    }
    return Popover::eventFilter(watched, event);
}

void PasskeyPopover::leave()
{
    ++m_step_serial;
    m_step = Step::None;
    // NB: A PIN that the user typed does not stay in the hidden popover.
    clear_pin_fields();

    m_is_hiding_itself = true;
    hide();
    m_is_hiding_itself = false;

    give_no_answer();
}

void PasskeyPopover::dismiss()
{
    if (m_step == Step::None || m_step == Step::Message)
        return;

    // The prompt for the touch of a security key answers only when the user cancels it, and here the user did not.
    m_on_cancel = nullptr;
    give_no_answer();
    wait_for_next_step();
    clear_pin_fields();

    // The next step of the ceremony can be on its way, and then takes the place of this one in the open popover.
    QTimer::singleShot(0, this, [this, step_serial = m_step_serial] {
        if (m_step_serial == step_serial)
            leave();
    });
}

void PasskeyPopover::suspend()
{
    m_suspended = true;
    hide();
}

void PasskeyPopover::resume()
{
    m_suspended = false;
    if (m_step == Step::None)
        return;
    show();
    if (on_layout_change)
        on_layout_change();
}

void PasskeyPopover::abandon()
{
    leave();
}

void PasskeyPopover::keyPressEvent(QKeyEvent* event)
{
    switch (event->key()) {
    case Qt::Key_Escape:
        leave();
        return;
    case Qt::Key_Return:
    case Qt::Key_Enter:
        if (m_step == Step::Pin) {
            submit_pin();
            return;
        }
        if (auto* button = qobject_cast<QPushButton*>(focusWidget())) {
            button->click();
            return;
        }
        if (m_step == Step::Message || m_step == Step::Choice) {
            leave();
            return;
        }
        break;
    case Qt::Key_Down:
        focusNextChild();
        return;
    case Qt::Key_Up:
        focusPreviousChild();
        return;
    default:
        break;
    }
    Popover::keyPressEvent(event);
}

void PasskeyPopover::hideEvent(QHideEvent* event)
{
    Popover::hideEvent(event);

    // A popover hides itself when the user clicks outside it, which leaves the step. Qt also closes a popup as its
    // window goes inactive, before it says so, so the prompt waits a turn to see whether it was suspended instead.
    if (m_is_hiding_itself || m_suspended || m_step == Step::None)
        return;
    QTimer::singleShot(0, this, [this, step_serial = m_step_serial] {
        if (m_step_serial == step_serial && !m_suspended && !isVisible())
            leave();
    });
}

}
