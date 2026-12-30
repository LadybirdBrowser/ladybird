/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/NonnullRefPtr.h>
#include <LibDevTools/Actor.h>
#include <LibDevTools/Forward.h>
#include <LibWebCommon/Forward.h>

namespace DevTools {

class DEVTOOLS_API ConsoleActor final : public Actor {
public:
    static constexpr auto base_name = "console"sv;

    static NonnullRefPtr<ConsoleActor> create(DevToolsServer&, String name, WeakPtr<TabActor>, WeakPtr<ThreadActor>);
    virtual ~ConsoleActor() override;

    void inspect_element(Web::UniqueNodeID);

private:
    ConsoleActor(DevToolsServer&, String name, WeakPtr<TabActor>, WeakPtr<ThreadActor>);

    virtual void handle_message(Message const&) override;
    virtual void did_unregister() override;

    void send_evaluation_result(String result_id, JsonValue value, bool is_throw = false, JsonValue exception_message = {});
    void send_evaluation_error(String result_id, String error);

    WeakPtr<TabActor> m_tab;
    WeakPtr<ThreadActor> m_thread;

    HashMap<String, String> m_pending_evaluations;
    u64 m_execution_id { 0 };
};

}
