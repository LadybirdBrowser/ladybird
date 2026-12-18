/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/String.h>
#include <LibDevTools/Actor.h>
#include <LibDevTools/Forward.h>

namespace DevTools {

struct TabDescription {
    u64 id { 0 };
    String title;
    String url;
};

class DEVTOOLS_API TabActor final : public Actor {
public:
    static constexpr auto base_name = "tab"sv;

    static NonnullRefPtr<TabActor> create(DevToolsServer&, String name, TabDescription);
    virtual ~TabActor() override;

    TabDescription const& description() const { return m_description; }
    void set_description(TabDescription description) { m_description = move(description); }
    JsonObject serialize_description() const;
    u64 inner_window_id() const { return m_inner_window_id; }

    void navigate_to(String url, String title);

    void reset_selected_node();

private:
    TabActor(DevToolsServer&, String name, TabDescription);

    virtual void handle_message(Message const&) override;

    TabDescription m_description;
    u64 m_inner_window_id { 1 };
    WeakPtr<WatcherActor> m_watcher;
};

}
