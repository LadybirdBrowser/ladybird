/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/ExtensionShortcut.h>
#include <UI/Qt/WebContentView.h>

#include <QInputDevice>
#include <QKeyEvent>

#ifdef AK_OS_MACOS
#    include <Carbon/Carbon.h>
#endif

using namespace Web::UIEvents;

static void expect_modifiers(Qt::Key key, u32 virtual_key, Qt::KeyboardModifiers modifiers, KeyModifier expected)
{
    // Without a QGuiApplication, the default device, QInputDevice::primaryKeyboard(), is never freed.
    QInputDevice keyboard { QStringLiteral("Test keyboard"), 1, QInputDevice::DeviceType::Keyboard };
    for (auto type : { QEvent::KeyPress, QEvent::KeyRelease }) {
        QKeyEvent event { type, key, modifiers, 0, virtual_key, 0, {}, false, 1, &keyboard };
        EXPECT_EQ(to_underlying(Ladybird::get_modifiers_from_qt_key_event(event)), to_underlying(expected));
    }
}

#ifdef AK_OS_MACOS
TEST_CASE(standalone_arrows_are_not_keypad_keys)
{
    expect_modifiers(Qt::Key_Left, kVK_LeftArrow, Qt::KeypadModifier, Mod_None);
    expect_modifiers(Qt::Key_Right, kVK_RightArrow, Qt::KeypadModifier, Mod_None);
    expect_modifiers(Qt::Key_Up, kVK_UpArrow, Qt::KeypadModifier, Mod_None);
    expect_modifiers(Qt::Key_Down, kVK_DownArrow, Qt::KeypadModifier, Mod_None);
    expect_modifiers(Qt::Key_Left, kVK_LeftArrow, Qt::KeypadModifier | Qt::ShiftModifier, Mod_Shift);
}

TEST_CASE(keypad_location_follows_the_native_key)
{
    expect_modifiers(Qt::Key_5, kVK_ANSI_5, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_5, kVK_ANSI_Keypad5, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_8, kVK_ANSI_Keypad8, Qt::KeypadModifier | Qt::ShiftModifier, Mod_Keypad | Mod_Shift);
    expect_modifiers(Qt::Key_F20, kVK_F20, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_Clear, kVK_ANSI_KeypadClear, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_Return, kVK_Return, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_Enter, kVK_ANSI_KeypadEnter, Qt::NoModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_Plus, kVK_ANSI_KeypadPlus, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_Comma, kVK_JIS_KeypadComma, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_Left, kVK_ANSI_Keypad4, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_Delete, kVK_ForwardDelete, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_Delete, kVK_ANSI_KeypadDecimal, Qt::KeypadModifier, Mod_Keypad);
}
#else
TEST_CASE(keypad_navigation_keeps_its_location)
{
    expect_modifiers(Qt::Key_Left, 0, Qt::NoModifier, Mod_None);
    expect_modifiers(Qt::Key_Left, 0, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_5, 0, Qt::KeypadModifier, Mod_Keypad);
    expect_modifiers(Qt::Key_Enter, 0, Qt::KeypadModifier, Mod_Keypad);
}
#endif

TEST_CASE(extension_shortcuts_use_manifest_key_names)
{
    auto check = [](QString const& text, QKeyCombination key) {
        auto sequence = Ladybird::key_sequence_for_extension_shortcut(text);
        EXPECT(sequence == QKeySequence(key));
        EXPECT(Ladybird::extension_shortcut_for_key_sequence(QKeySequence(key)) == text);
    };
    check("Alt+Shift+D", Qt::ALT | Qt::SHIFT | Qt::Key_D);
    check("Alt+Ctrl+Period", Qt::CTRL | Qt::ALT | Qt::Key_Period);
    check("Ctrl+Comma", Qt::CTRL | Qt::Key_Comma);
    check("Alt+Space", Qt::ALT | Qt::Key_Space);
    check("Ctrl+PageDown", Qt::CTRL | Qt::Key_PageDown);
    check("Shift+F19", Qt::SHIFT | Qt::Key_F19);
#ifdef AK_OS_MACOS
    check("MacCtrl+Shift+Y", Qt::META | Qt::SHIFT | Qt::Key_Y);
#else
    EXPECT(Ladybird::extension_shortcut_for_key_sequence(QKeySequence(Qt::META | Qt::Key_Y)).isEmpty());
#endif
}

TEST_CASE(extension_digit_shortcuts_keep_shift_on_the_number_row)
{
    QInputDevice keyboard { QStringLiteral("Test keyboard"), 1, QInputDevice::DeviceType::Keyboard };
#if defined(AK_OS_MACOS)
    constexpr u32 scan_code = 0;
    constexpr u32 virtual_key = kVK_ANSI_1;
#elif defined(AK_OS_WINDOWS)
    constexpr u32 scan_code = 2;
    constexpr u32 virtual_key = '1';
#else
    constexpr u32 scan_code = 10;
    constexpr u32 virtual_key = 0;
#endif
    auto check = [&](Qt::Key key, Qt::KeyboardModifiers modifiers, StringView expected) {
        for (auto type : { QEvent::ShortcutOverride, QEvent::KeyPress }) {
            QKeyEvent event { type, key, modifiers, scan_code, virtual_key, 0, {}, false, 1, &keyboard };
            EXPECT_EQ(Ladybird::extension_digit_shortcut(event), expected);
        }
    };
    check(Qt::Key_Exclam, Qt::ControlModifier | Qt::ShiftModifier, "Ctrl+Shift+1"sv);
    check(Qt::Key_Ampersand, Qt::ControlModifier | Qt::AltModifier, "Alt+Ctrl+1"sv);
    check(Qt::Key_1, Qt::ControlModifier | Qt::ShiftModifier, "Ctrl+Shift+1"sv);
}
