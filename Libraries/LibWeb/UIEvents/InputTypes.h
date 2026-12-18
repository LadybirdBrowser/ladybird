/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16StaticFlyString.h>
#include <LibWeb/Export.h>

namespace Web::DOM::RustFFI {

enum class InputType : uint8_t;

}

namespace Web::UIEvents::InputTypes {

// https://w3c.github.io/input-events/#interface-InputEvent-Attributes
#define ENUMERATE_INPUT_TYPES                      \
    __ENUMERATE_INPUT_TYPE(deleteByCut)            \
    __ENUMERATE_INPUT_TYPE(deleteContentBackward)  \
    __ENUMERATE_INPUT_TYPE(deleteWordBackward)     \
    __ENUMERATE_INPUT_TYPE(deleteWordForward)      \
    __ENUMERATE_INPUT_TYPE(deleteSoftLineBackward) \
    __ENUMERATE_INPUT_TYPE(deleteHardLineForward)  \
    __ENUMERATE_INPUT_TYPE(deleteContentForward)   \
    __ENUMERATE_INPUT_TYPE(historyRedo)            \
    __ENUMERATE_INPUT_TYPE(historyUndo)            \
    __ENUMERATE_INPUT_TYPE(insertCompositionText)  \
    __ENUMERATE_INPUT_TYPE(insertFromPaste)        \
    __ENUMERATE_INPUT_TYPE(insertLineBreak)        \
    __ENUMERATE_INPUT_TYPE(insertParagraph)        \
    __ENUMERATE_INPUT_TYPE(insertReplacementText)  \
    __ENUMERATE_INPUT_TYPE(insertText)

#define __ENUMERATE_INPUT_TYPE(name) inline constexpr Utf16FlyString name = #name##_static_utf16_fly_string;
ENUMERATE_INPUT_TYPES
#undef __ENUMERATE_INPUT_TYPE

// NB: The interned name of an input type that libweb_rust fires an input event of.
// NB: The raw word of the name of the input type, which lives as long as the process.
size_t input_type_name(DOM::RustFFI::InputType);

}
