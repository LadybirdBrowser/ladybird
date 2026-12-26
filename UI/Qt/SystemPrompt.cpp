/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TypeCasts.h>
#include <UI/Qt/BrowserWindow.h>
#include <UI/Qt/SystemPrompt.h>

#include <QApplication>

namespace Ladybird {

static size_t s_open_prompt_count;

SystemPrompt::SystemPrompt()
{
    ++s_open_prompt_count;
    for (auto* widget : QApplication::topLevelWidgets()) {
        if (auto* window = as_if<BrowserWindow>(widget))
            window->fullscreen_mode().exit(FullscreenMode::ExitInitiatedBy::UI);
    }
}

SystemPrompt::~SystemPrompt()
{
    --s_open_prompt_count;
}

bool SystemPrompt::is_any_open()
{
    return s_open_prompt_count > 0;
}

}
