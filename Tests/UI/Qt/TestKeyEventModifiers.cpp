/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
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
