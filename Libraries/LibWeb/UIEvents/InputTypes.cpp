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

size_t input_type_name(DOM::RustFFI::InputType input_type)
{
    using InputType = DOM::RustFFI::InputType;
    switch (input_type) {
    case InputType::InsertText:
        return insertText.raw_identity();
    case InputType::InsertLineBreak:
        return insertLineBreak.raw_identity();
    case InputType::InsertParagraph:
        return insertParagraph.raw_identity();
    case InputType::InsertFromPaste:
        return insertFromPaste.raw_identity();
    case InputType::InsertReplacementText:
        return insertReplacementText.raw_identity();
    case InputType::DeleteContentBackward:
        return deleteContentBackward.raw_identity();
    case InputType::DeleteContentForward:
        return deleteContentForward.raw_identity();
    case InputType::DeleteWordBackward:
        return deleteWordBackward.raw_identity();
    case InputType::DeleteWordForward:
        return deleteWordForward.raw_identity();
    case InputType::DeleteSoftLineBackward:
        return deleteSoftLineBackward.raw_identity();
    case InputType::DeleteHardLineForward:
        return deleteHardLineForward.raw_identity();
    case InputType::DeleteByCut:
        return deleteByCut.raw_identity();
    case InputType::InsertCompositionText:
        return insertCompositionText.raw_identity();
    }
    VERIFY_NOT_REACHED();
}

}
