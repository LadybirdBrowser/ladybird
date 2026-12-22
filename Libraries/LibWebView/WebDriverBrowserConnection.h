/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/Transport.h>
#include <LibWebView/WebDriverBiDi.h>
#include <WebDriver/WebDriverBrowserClientEndpoint.h>
#include <WebDriver/WebDriverBrowserServerEndpoint.h>

namespace WebView {

class WebDriverBrowserConnection final
    : public IPC::ConnectionToServer<WebDriverBrowserClientEndpoint, WebDriverBrowserServerEndpoint> {
    C_OBJECT_ABSTRACT(WebDriverBrowserConnection)
public:
    static ErrorOr<NonnullRefPtr<WebDriverBrowserConnection>> connect(ByteString const& webdriver_endpoint);

    u64 register_content_command(Function<void(Web::WebDriver::Response)>);
    void did_complete_content_command(u64 command_id, Web::WebDriver::Response);

private:
    explicit WebDriverBrowserConnection(NonnullOwnPtr<IPC::Transport>);

    virtual void die() override;

    virtual void close_session() override;
    virtual void navigate_to(String window_handle, URL::URL url, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void refresh(String window_handle, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void wait_for_navigation_completion(String window_handle, Optional<u64> page_load_timeout, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void traverse_history(String window_handle, i32 delta, bool handle_user_prompts, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void get_session_history(String window_handle, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void set_permission(String window_handle, JsonValue parameters, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void load_url(String window_handle, URL::URL url, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void run_content_command(String window_handle, Web::WebDriver::SessionBrowsingContext browsing_context, String name, JsonValue payload, Vector<String> arguments, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void switch_to_window(String window_handle, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void switch_to_parent_frame(String window_handle, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void set_current_browsing_context_to_top_level(String window_handle, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void set_user_prompt_handler(Web::WebDriver::UserPromptHandler user_prompt_handler) override;
    virtual void set_page_load_strategy(Web::WebDriver::PageLoadStrategy page_load_strategy) override;
    virtual void set_strict_file_interactability(bool strict_file_interactability) override;
    virtual void set_timeouts_configuration(JsonValue timeouts) override;

    virtual void bidi_command(String method, JsonValue params, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void bidi_get_top_level_traversables(Vector<String> navigable_ids, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void bidi_run_subscribe_steps(String event_name, Vector<String> top_level_traversable_ids, IPC::Reply<Web::WebDriver::Response> reply) override;
    virtual void set_bidi_enabled_events(Vector<String> event_names, HashMap<String, Optional<Vector<String>>> event_contexts) override;

    NonnullOwnPtr<WebDriverBiDi> m_webdriver_bidi;

    u64 m_next_content_command_id { 1 };
    HashMap<u64, Function<void(Web::WebDriver::Response)>> m_pending_content_commands;
};

}
