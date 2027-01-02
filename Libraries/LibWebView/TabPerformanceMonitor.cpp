/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <LibRequests/RequestControlClient.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/TabPerformanceMonitor.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

static TabPerformanceMonitor* s_monitor;

static WebContentClient* process_holding_request_server_client(int client_id)
{
    WebContentClient* process = nullptr;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.request_server_site_bindings().has_client(client_id))
            return IterationDecision::Continue;
        process = &client;
        return IterationDecision::Break;
    });
    if (process)
        return process;
    return WorkerAgentManager::the().host_of_request_server_client(client_id);
}

// NB: What the developer tools use is not what their tab uses.
static bool hosts_developer_tools(WebContentClient const& client)
{
    bool found = false;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        found = view.shows_developer_tools() && &view.page().client() == &client;
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

static Optional<u64> navigation_client_performance_owner(int client_id)
{
    Optional<u64> owner;
    Application::request_server_manager().for_each_instance([&](RequestServerInstance& instance) {
        if (!instance.has_navigation_client(client_id))
            return IterationDecision::Continue;
        owner = instance.navigation_client_performance_owner(client_id);
        return IterationDecision::Break;
    });
    return owner;
}

TabPerformanceMonitor& TabPerformanceMonitor::the()
{
    if (!s_monitor)
        s_monitor = new TabPerformanceMonitor;
    return *s_monitor;
}

void TabPerformanceMonitor::configure(Requests::RequestControlClient& requests, RequestServerInstance& instance)
{
    if (!s_monitor)
        return;
    requests.async_set_performance_monitor_enabled(s_monitor->m_enabled);
    if (!s_monitor->m_enabled) {
        requests.on_network_usage = nullptr;
        return;
    }
    requests.on_network_usage = [weak_instance = instance.make_weak_ptr()](Vector<Requests::NetworkUsage> usage, u64 interval_microseconds) {
        auto instance = weak_instance.strong_ref();
        if (!instance || !s_monitor || !s_monitor->m_enabled)
            return;
        auto now = MonotonicTime::now();
        for (auto const& entry : usage) {
            if (!instance->has_client_or_ui_client(entry.client_id))
                continue;
            // RequestServer names the client and its process names the page, so a process only charges its own pages.
            auto* process = process_holding_request_server_client(entry.client_id);
            if (!process) {
                if (auto owner = navigation_client_performance_owner(entry.client_id); owner.has_value())
                    s_monitor->m_tabs.ensure(*owner).add_network_bytes(now, interval_microseconds, entry.download_bytes, entry.upload_bytes);
                continue;
            }
            if (hosts_developer_tools(*process))
                continue;
            Optional<u64> owner;
            // NB: What a worker on a thread of the process uses comes with no page.
            if (auto* page = process->page(entry.page_id)) {
                auto const& view = page->view();
                owner = view.owner_view_id().value_or(view.view_id());
            } else {
                owner = process->exclusive_performance_owner();
            }
            if (owner.has_value())
                s_monitor->m_tabs.ensure(*owner).add_network_bytes(now, interval_microseconds, entry.download_bytes, entry.upload_bytes);
        }
    };
}

void TabPerformanceMonitor::forget_view(u64 view_id)
{
    if (s_monitor)
        s_monitor->m_tabs.remove(view_id);
}

TabPerformanceMonitor::TabPerformanceMonitor()
{
    config_variable_changed(ConfigVariableID::ShowTabPerformanceMonitor);
}

void TabPerformanceMonitor::config_variable_changed(ConfigVariableID id)
{
    if (id != ConfigVariableID::ShowTabPerformanceMonitor)
        return;
    m_enabled = Application::settings().config_variable_as_bool(id);
    if (!m_enabled) {
        m_timer = nullptr;
        m_tabs.clear();
    }
    Application::request_server_manager().for_each_instance([](RequestServerInstance& instance) {
        configure(instance.control_client(), instance);
        return IterationDecision::Continue;
    });
    if (!m_enabled)
        return;
    m_timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(500), [this] { sample(); });
    m_timer->start();
    sample();
}

void TabPerformanceMonitor::did_present(u64 view_id)
{
    if (s_monitor && s_monitor->m_enabled)
        s_monitor->m_tabs.ensure(view_id).did_present(MonotonicTime::now());
}

void TabPerformanceMonitor::sample(Optional<MonotonicTime> sample_time)
{
    HashMap<u64, HashMap<pid_t, Core::Platform::ProcessResourceUsage>> processes;
    HashMap<u64, HashTable<u64>> tabs_sharing_processes;
    Application::process_manager().for_each_process([&](Process& process) {
        if (process.type() != ProcessType::WebContent)
            return;
        auto client = process.client<WebContentClient>();
        if (!client || hosts_developer_tools(*client))
            return;
        auto owners = client->performance_owners();
        if (owners.is_empty())
            return;
        auto usage = Application::process_manager().resource_usage(process.pid());
        if (!usage.has_value())
            return;
        // NB: A process that several tabs share counts in full toward each of them. Each tab then reports how
        //     many other tabs share its processes, so the UI can show that the numbers overlap.
        for (auto owner : owners) {
            processes.ensure(owner).set(process.pid(), *usage);
            for (auto other_owner : owners) {
                if (other_owner != owner)
                    tabs_sharing_processes.ensure(owner).set(other_owner);
            }
        }
    });
    auto now = sample_time.value_or_lazy_evaluated([] { return MonotonicTime::now(); });
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if (view.owner_view_id().has_value())
            return IterationDecision::Continue;
        Optional<pid_t> top_level_process;
        if (auto page = view.traversable().display_page(); page && page->is_open())
            top_level_process = page->client().pid();
        auto stats = m_tabs.ensure(view.view_id()).sample(now, processes.ensure(view.view_id()), top_level_process);
        if (auto sharing = tabs_sharing_processes.get(view.view_id()); sharing.has_value())
            stats.other_tabs_sharing_processes = sharing->size();
        if (view.on_performance_stats)
            view.on_performance_stats(stats);
        return IterationDecision::Continue;
    });
}

}
