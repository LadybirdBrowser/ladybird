/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>

#include <QKeySequence>
#include <QString>
#include <QStringList>

namespace Ladybird {

struct ExtensionKeyName {
    Qt::Key key;
    char const* name;
};

inline constexpr ExtensionKeyName extension_key_names[] {
    { Qt::Key_Comma, "Comma" },
    { Qt::Key_Period, "Period" },
    { Qt::Key_PageUp, "PageUp" },
    { Qt::Key_PageDown, "PageDown" },
    { Qt::Key_Insert, "Insert" },
    { Qt::Key_Delete, "Delete" },
    { Qt::Key_MediaNext, "MediaNextTrack" },
    { Qt::Key_MediaPrevious, "MediaPrevTrack" },
    { Qt::Key_MediaPlay, "MediaPlayPause" },
    { Qt::Key_MediaTogglePlayPause, "MediaPlayPause" },
    { Qt::Key_MediaStop, "MediaStop" },
};

inline QString extension_shortcut_for_key_sequence(QKeySequence const& sequence)
{
    if (sequence.count() != 1)
        return {};
    auto key = sequence[0];
    auto modifiers = key.keyboardModifiers();
    QString text;
    if (modifiers.testFlag(Qt::AltModifier))
        text += "Alt+";
    if (modifiers.testFlag(Qt::ControlModifier))
        text += "Ctrl+";
    if (modifiers.testFlag(Qt::MetaModifier)) {
#ifdef AK_OS_MACOS
        text += "MacCtrl+";
#else
        return {};
#endif
    }
    if (modifiers.testFlag(Qt::ShiftModifier))
        text += "Shift+";
    for (auto const& entry : extension_key_names) {
        if (entry.key == key.key())
            return text + entry.name;
    }
    return text + QKeySequence(key.key()).toString(QKeySequence::PortableText);
}

inline QKeySequence key_sequence_for_extension_shortcut(QString const& text)
{
    auto parts = text.split('+');
    auto name = parts.takeLast();
    Qt::KeyboardModifiers modifiers;
    for (auto const& modifier : parts) {
        if (modifier == "Alt")
            modifiers |= Qt::AltModifier;
        else if (modifier == "Ctrl")
            modifiers |= Qt::ControlModifier;
        else if (modifier == "MacCtrl")
            modifiers |= Qt::MetaModifier;
        else if (modifier == "Shift")
            modifiers |= Qt::ShiftModifier;
        else
            return {};
    }
    for (auto const& entry : extension_key_names) {
        if (name == entry.name)
            return QKeySequence(QKeyCombination(modifiers, entry.key));
    }
    auto sequence = QKeySequence::fromString(name, QKeySequence::PortableText);
    if (sequence.isEmpty() || sequence[0].key() == Qt::Key_unknown)
        return {};
    return QKeySequence(QKeyCombination(modifiers, sequence[0].key()));
}

}
