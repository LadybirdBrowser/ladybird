/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Platform/MemoryPressure.h>
#include <UI/Qt/BackgroundTabLoader.h>
#include <UI/Qt/Tab.h>

#include <QTimer>

namespace Ladybird {

// A few loads at once keep the network busy without competing with the tab the user looks at.
static constexpr size_t maximum_tabs_loading = 4;

// The user goes through the tabs one at a time, so a few loaded tabs ahead of them are enough.
static constexpr size_t maximum_unseen_loaded_tabs = 8;

// A load that hasn't started by then never will, such as of a file that the user downloads. A load that takes longer
// than that gives its turn to the next tab.
static constexpr int load_start_timeout_ms = 5'000;
static constexpr int load_timeout_ms = 30'000;

static constexpr int memory_pressure_retry_ms = 5'000;

// A loaded tab that the user hasn't selected by then may be one they never will, so it stops holding back the tabs
// after it. This matches how long a hidden tab is kept before it may be discarded.
static constexpr int unseen_tab_timeout_ms = 10 * 60 * 1'000;

void BackgroundTabLoader::enqueue(Tab& tab)
{
    if (tab.is_loaded())
        return;
    m_queued_tabs.append(&tab);
    // NB: A closed tab no longer holds back the tabs after it.
    QObject::connect(&tab, &QObject::destroyed, this, [this] { load_more_tabs(); }, Qt::QueuedConnection);
    load_more_tabs();
}

void BackgroundTabLoader::did_select_tab(Tab& tab)
{
    // NB: A selected tab that is still loading keeps its turn until its load ends, so that the next tab's load doesn't
    //     compete with it.
    // NB: A selected tab that was still queued is loading now, and has its turn too.
    if (m_queued_tabs.remove_all_matching([&](auto const& other) { return other == &tab; }))
        count_as_loading(tab);
    m_unseen_loaded_tabs.remove_all_matching([&](auto const& other) { return other == &tab; });
    load_more_tabs();
}

void BackgroundTabLoader::load_more_tabs()
{
    m_queued_tabs.remove_all_matching([](auto const& tab) { return !tab || tab->is_loaded(); });
    m_loading_tabs.remove_all_matching([](auto const& loading_tab) { return !loading_tab.tab; });
    m_unseen_loaded_tabs.remove_all_matching([](auto const& tab) { return !tab; });

    while (!m_queued_tabs.is_empty() && !m_waiting_for_memory) {
        if (m_loading_tabs.size() >= maximum_tabs_loading || m_unseen_loaded_tabs.size() >= maximum_unseen_loaded_tabs)
            return;

        // The tabs that are left wait until the system has the memory for them again, or until the user selects them.
        if (Core::Platform::system_memory_pressure() == Core::Platform::MemoryPressure::Critical) {
            m_waiting_for_memory = true;
            QTimer::singleShot(memory_pressure_retry_ms, this, [this] {
                m_waiting_for_memory = false;
                load_more_tabs();
            });
            return;
        }

        start_loading(*m_queued_tabs.take_first());
    }
}

void BackgroundTabLoader::start_loading(Tab& tab)
{
    m_unseen_loaded_tabs.append(&tab);
    QTimer::singleShot(unseen_tab_timeout_ms, this, [this, tab = QPointer { &tab }] {
        if (tab && m_unseen_loaded_tabs.remove_all_matching([&](auto const& other) { return other == tab; }))
            load_more_tabs();
    });

    count_as_loading(tab);
    tab.ensure_loaded();
}

void BackgroundTabLoader::count_as_loading(Tab& tab)
{
    auto connection = QObject::connect(&tab, &Tab::loading_changed, this, [this, tab = &tab] {
        auto* loading_tab = find_loading_tab(*tab);
        if (!loading_tab)
            return;
        if (tab->is_loading())
            loading_tab->load_started = true;
        else if (loading_tab->load_started)
            finish_loading(*tab);
    });
    m_loading_tabs.append({ .tab = &tab, .loading_changed_connection = connection, .load_started = false });
    QTimer::singleShot(load_start_timeout_ms, this, [this, tab = QPointer { &tab }] {
        if (auto* loading_tab = tab ? find_loading_tab(*tab) : nullptr; loading_tab && !loading_tab->load_started)
            finish_loading(*tab);
    });
    QTimer::singleShot(load_timeout_ms, this, [this, tab = QPointer { &tab }] {
        if (tab)
            finish_loading(*tab);
    });
}

BackgroundTabLoader::LoadingTab* BackgroundTabLoader::find_loading_tab(Tab const& tab)
{
    auto it = m_loading_tabs.find_if([&](auto const& loading_tab) { return loading_tab.tab == &tab; });
    return it.is_end() ? nullptr : &*it;
}

void BackgroundTabLoader::finish_loading(Tab const& tab)
{
    auto* loading_tab = find_loading_tab(tab);
    if (!loading_tab)
        return;
    QObject::disconnect(loading_tab->loading_changed_connection);
    m_loading_tabs.remove_all_matching([&](auto const& other) { return other.tab == &tab; });
    load_more_tabs();
}

}
