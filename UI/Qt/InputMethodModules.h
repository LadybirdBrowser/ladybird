/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <QByteArray>

namespace Ladybird {

struct InputMethodFallbacks {
    QByteArray modules;
    bool set_ibus_use_portal { false };
};

inline InputMethodFallbacks input_method_fallbacks(QByteArray const& module, bool modules_set, bool portal_set)
{
    if (modules_set || (module != "fcitx" && module != "fcitx5"))
        return {};
    return { "wayland;" + module + ";ibus", !portal_set };
}

}
