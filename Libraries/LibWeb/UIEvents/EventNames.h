/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16StaticFlyString.h>
#include <LibWeb/Export.h>

namespace Web::UIEvents::EventNames {

#define ENUMERATE_UI_EVENTS                  \
    __ENUMERATE_UI_EVENT(auxclick)           \
    __ENUMERATE_UI_EVENT(beforeinput)        \
    __ENUMERATE_UI_EVENT(click)              \
    __ENUMERATE_UI_EVENT(compositionend)     \
    __ENUMERATE_UI_EVENT(compositionstart)   \
    __ENUMERATE_UI_EVENT(compositionupdate)  \
    __ENUMERATE_UI_EVENT(contextmenu)        \
    __ENUMERATE_UI_EVENT(dblclick)           \
    __ENUMERATE_UI_EVENT(gotpointercapture)  \
    __ENUMERATE_UI_EVENT(input)              \
    __ENUMERATE_UI_EVENT(keydown)            \
    __ENUMERATE_UI_EVENT(keypress)           \
    __ENUMERATE_UI_EVENT(keyup)              \
    __ENUMERATE_UI_EVENT(lostpointercapture) \
    __ENUMERATE_UI_EVENT(mousedown)          \
    __ENUMERATE_UI_EVENT(mouseenter)         \
    __ENUMERATE_UI_EVENT(mouseleave)         \
    __ENUMERATE_UI_EVENT(mousemove)          \
    __ENUMERATE_UI_EVENT(mouseout)           \
    __ENUMERATE_UI_EVENT(mouseover)          \
    __ENUMERATE_UI_EVENT(mouseup)            \
    __ENUMERATE_UI_EVENT(mousewheel)         \
    __ENUMERATE_UI_EVENT(pointercancel)      \
    __ENUMERATE_UI_EVENT(pointerdown)        \
    __ENUMERATE_UI_EVENT(pointerenter)       \
    __ENUMERATE_UI_EVENT(pointerleave)       \
    __ENUMERATE_UI_EVENT(pointermove)        \
    __ENUMERATE_UI_EVENT(pointerout)         \
    __ENUMERATE_UI_EVENT(pointerover)        \
    __ENUMERATE_UI_EVENT(pointerrawupdate)   \
    __ENUMERATE_UI_EVENT(pointerup)          \
    __ENUMERATE_UI_EVENT(resize)             \
    __ENUMERATE_UI_EVENT(textInput)          \
    __ENUMERATE_UI_EVENT(touchcancel)        \
    __ENUMERATE_UI_EVENT(touchend)           \
    __ENUMERATE_UI_EVENT(touchmove)          \
    __ENUMERATE_UI_EVENT(touchstart)         \
    __ENUMERATE_UI_EVENT(wheel)

#define __ENUMERATE_UI_EVENT(name) inline constexpr Utf16FlyString name = #name##_static_utf16_fly_string;
ENUMERATE_UI_EVENTS
#undef __ENUMERATE_UI_EVENT

}
