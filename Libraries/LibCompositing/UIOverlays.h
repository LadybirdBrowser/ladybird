/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibCompositing/Export.h>
#include <LibCompositing/PausedDebuggerOverlay.h>
#include <LibCompositing/PictureInPictureControls.h>
#include <LibWebCommon/Page/InputEvent.h>

namespace Compositing {

// In bytes of UTF-8. A longer one does not go over IPC.
static constexpr size_t MAXIMUM_COMPOSITOR_LAYER_NAME_SIZE = 1024;

// Which of an overlay's buttons the pointer is over, and which it pressed. A press acts once it is released over that
// same button.
template<typename Action>
class OverlayPointerState {
public:
    struct Outcome {
        bool hover_changed { false };
        Optional<Action> activated_action;
    };

    Outcome handle_mouse_event(Web::MouseEvent const& event, Optional<Action> action_under_pointer)
    {
        auto previously_hovered_action = m_hovered_action;
        Optional<Action> activated_action;

        switch (event.type) {
        case Web::MouseEvent::Type::MouseMove:
            m_hovered_action = action_under_pointer;
            if ((event.buttons & Web::UIEvents::MouseButton::Primary) == Web::UIEvents::MouseButton::None)
                m_pressed_action.clear();
            break;
        case Web::MouseEvent::Type::MouseLeave:
            reset();
            break;
        case Web::MouseEvent::Type::MouseDown:
            if (event.button == Web::UIEvents::MouseButton::Primary)
                m_pressed_action = action_under_pointer;
            break;
        case Web::MouseEvent::Type::MouseUp:
            if (event.button == Web::UIEvents::MouseButton::Primary) {
                if (m_pressed_action == action_under_pointer)
                    activated_action = m_pressed_action;
                m_pressed_action.clear();
            }
            break;
        case Web::MouseEvent::Type::MouseCancel:
            m_pressed_action.clear();
            break;
        case Web::MouseEvent::Type::MouseWheel:
            break;
        }

        return { m_hovered_action != previously_hovered_action, activated_action };
    }

    void reset()
    {
        m_hovered_action.clear();
        m_pressed_action.clear();
    }

    Optional<Action> hovered_action() const { return m_hovered_action; }
    bool is_pressing() const { return m_pressed_action.has_value(); }

private:
    Optional<Action> m_hovered_action;
    Optional<Action> m_pressed_action;
};

}

#include <LibCompositing/UIOverlaysCodecs.h>
