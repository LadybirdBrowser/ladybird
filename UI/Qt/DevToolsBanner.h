/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/kmalloc.h>

#include <QWidget>

class QLabel;

namespace Ladybird {

class DevToolsBanner final : public QWidget {
    Q_OBJECT

public:
    AK_ALLOC_WITH_KMALLOC;

    explicit DevToolsBanner(QWidget* parent = nullptr);

    void set_port(u16 port);

signals:
    void help_requested();
    void launch_client_requested();
    void disable_requested();

private:
    virtual bool event(QEvent*) override;

    void update_chrome_style();

    QLabel* m_label { nullptr };
    bool m_is_updating_chrome_style { false };
};

}
