/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/UIEvents/InputTypes.h>

namespace Web::UIEvents::InputTypes {

#define __ENUMERATE_INPUT_TYPE(name) \
    Utf16FlyString const& name = *new Utf16FlyString(#name##_utf16_fly_string);
ENUMERATE_INPUT_TYPES
#undef __ENUMERATE_INPUT_TYPE

Utf16FlyString const& input_type_name(DOM::RustFFI::InputType input_type)
{
    using InputType = DOM::RustFFI::InputType;
    switch (input_type) {
    case InputType::InsertText:
        return insertText;
    case InputType::InsertLineBreak:
        return insertLineBreak;
    case InputType::InsertParagraph:
        return insertParagraph;
    case InputType::InsertFromPaste:
        return insertFromPaste;
    case InputType::InsertReplacementText:
        return insertReplacementText;
    case InputType::DeleteContentBackward:
        return deleteContentBackward;
    case InputType::DeleteContentForward:
        return deleteContentForward;
    case InputType::DeleteWordBackward:
        return deleteWordBackward;
    case InputType::DeleteWordForward:
        return deleteWordForward;
    case InputType::DeleteHardLineForward:
        return deleteHardLineForward;
    case InputType::DeleteByCut:
        return deleteByCut;
    }
    VERIFY_NOT_REACHED();
}

}
