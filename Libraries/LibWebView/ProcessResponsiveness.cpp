/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

static Vector<ResponsivenessWatch*>& watches()
{
    static NeverDestroyed<Vector<ResponsivenessWatch*>> watches;
    return *watches;
}

static u64 s_check_interval;

bool ResponsivenessWatch::is_unresponsive(WebContentClient const& process)
{
    auto const& check = process.m_responsiveness_check;
    return check.has_value() && check->interval < s_check_interval && process.page(check->page_id);
}

bool ResponsivenessWatch::is_watching(WebContentClient const& process)
{
    return any_of(watches(), [&](auto const* watch) {
        return any_of(watch->m_pages, [&](auto const& page) { return page->is_open() && &page->client() == &process; });
    });
}

// The Hub waits for these processes, so they must not go on running in the background.
void ResponsivenessWatch::did_change_pages()
{
    for (auto const& page : m_pages) {
        if (page->is_open())
            page->client().did_change_activity();
    }
}

static RefPtr<Core::Timer>& timer()
{
    static NeverDestroyed<RefPtr<Core::Timer>> timer;
    return *timer;
}

NonnullRefPtr<ResponsivenessWatch> ResponsivenessWatch::create(WebContentPage& page, Function<void()> on_unresponsive)
{
    return adopt_ref(*new ResponsivenessWatch({ page }, {}, move(on_unresponsive)));
}

NonnullRefPtr<ResponsivenessWatch> ResponsivenessWatch::create_following(Function<Vector<NonnullRefPtr<WebContentPage>>()> pages_to_watch, Function<void()> on_unresponsive)
{
    auto pages = pages_to_watch();
    return adopt_ref(*new ResponsivenessWatch(move(pages), move(pages_to_watch), move(on_unresponsive)));
}

ResponsivenessWatch::ResponsivenessWatch(Vector<NonnullRefPtr<WebContentPage>> pages, Function<Vector<NonnullRefPtr<WebContentPage>>()> pages_to_watch, Function<void()> on_unresponsive)
    : m_pages(move(pages))
    , m_pages_to_watch(move(pages_to_watch))
    , m_on_unresponsive(move(on_unresponsive))
{
    watches().append(this);
    did_change_pages();
    if (!timer())
        timer() = Core::Timer::create_repeating(check_interval, check);
    if (!timer()->is_active())
        timer()->start();
}

ResponsivenessWatch::~ResponsivenessWatch()
{
    watches().remove_first_matching([&](auto* watch) { return watch == this; });
}

u64 ResponsivenessWatch::check_count()
{
    return s_check_interval;
}

void ResponsivenessWatch::check()
{
    if (watches().is_empty()) {
        WebContentClient::for_each_client([](WebContentClient& client) {
            client.m_responsiveness_check.clear();
            return IterationDecision::Continue;
        });
        if (timer())
            timer()->stop();
        return;
    }

    ++s_check_interval;
    for (auto* watch : watches()) {
        if (watch->m_pages_to_watch) {
            watch->m_pages = watch->m_pages_to_watch();
            watch->did_change_pages();
        }
        if (!watch->m_on_unresponsive)
            continue;

        bool missed = false;
        for (auto const& page : watch->m_pages) {
            if (!page->is_open())
                continue;

            // NB: One check for each process tells for all its pages.
            auto& process = page->client();
            auto& check = process.m_responsiveness_check;
            if (check.has_value() && process.page(check->page_id)) {
                missed |= is_unresponsive(process);
                continue;
            }
            check = WebContentClient::ResponsivenessCheck { page->id(), s_check_interval };
            page->async_check_responsiveness([weak_process = process.make_weak_ptr<WebContentClient>(), interval = s_check_interval](IPC::ReplyOr<void>) {
                if (!weak_process)
                    return;
                auto& check = weak_process->m_responsiveness_check;
                if (check.has_value() && check->interval == interval)
                    check.clear();
            });
        }
        if (!missed)
            continue;
        Core::deferred_invoke([watch = watch->make_weak_ptr()] {
            if (!watch || !watch->m_on_unresponsive)
                return;
            auto on_unresponsive = move(watch->m_on_unresponsive);
            on_unresponsive();
        });
    }
}

}
