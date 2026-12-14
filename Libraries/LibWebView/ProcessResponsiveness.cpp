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
#include <LibWebView/Extension.h>
#include <LibWebView/ProcessResponsiveness.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView {

static Vector<ResponsivenessWatch*>& watches()
{
    static NeverDestroyed<Vector<ResponsivenessWatch*>> watches;
    return *watches;
}

struct UnansweredCheck {
    RefPtr<WebContentPage> page;
    u64 token { 0 };
};

static Vector<UnansweredCheck>& unanswered_checks()
{
    static NeverDestroyed<Vector<UnansweredCheck>> checks;
    return *checks;
}

static RefPtr<Core::Timer>& timer()
{
    static NeverDestroyed<RefPtr<Core::Timer>> timer;
    return *timer;
}

NonnullRefPtr<ResponsivenessWatch> ResponsivenessWatch::create(WebContentPage& page, Function<void()> on_unresponsive)
{
    return adopt_ref(*new ResponsivenessWatch(page, {}, move(on_unresponsive)));
}

NonnullRefPtr<ResponsivenessWatch> ResponsivenessWatch::create_following(Function<RefPtr<WebContentPage>()> page_to_watch, Function<void()> on_unresponsive)
{
    auto page = page_to_watch();
    return adopt_ref(*new ResponsivenessWatch(move(page), move(page_to_watch), move(on_unresponsive)));
}

ResponsivenessWatch::ResponsivenessWatch(RefPtr<WebContentPage> page, Function<RefPtr<WebContentPage>()> page_to_watch, Function<void()> on_unresponsive)
    : m_page(move(page))
    , m_page_to_watch(move(page_to_watch))
    , m_on_unresponsive(move(on_unresponsive))
{
    watches().append(this);
    if (!timer())
        timer() = Core::Timer::create_repeating(check_interval, check);
    if (!timer()->is_active())
        timer()->start();
}

ResponsivenessWatch::~ResponsivenessWatch()
{
    watches().remove_first_matching([&](auto* watch) { return watch == this; });
}

void ResponsivenessWatch::check()
{
    // NB: A watch that follows a page that moved to another process did not miss a check of the process it watches now.
    for (auto* watch : watches()) {
        if (watch->m_page_to_watch)
            watch->m_page = watch->m_page_to_watch();
    }
    Vector<WebContentClient*> unresponsive_processes;
    for (auto const& check : exchange(unanswered_checks(), {})) {
        if (check.page->is_open())
            unresponsive_processes.append(&check.page->client());
    }
    Vector<WeakPtr<ResponsivenessWatch>> fired;
    for (auto* watch : watches()) {
        if (watch->m_page && watch->m_page->is_open() && unresponsive_processes.contains_slow(&watch->m_page->client()))
            fired.append(watch->make_weak_ptr());
    }
    for (auto& watch : fired) {
        Core::deferred_invoke([watch = move(watch)] {
            if (!watch || !watch->m_on_unresponsive)
                return;
            auto on_unresponsive = move(watch->m_on_unresponsive);
            on_unresponsive();
        });
    }

    if (watches().is_empty()) {
        timer()->stop();
        return;
    }
    // NB: One check for each process tells for all its pages.
    Vector<WebContentClient*> checked_processes;
    for (auto* watch : watches()) {
        if (!watch->m_page)
            continue;
        auto& page = *watch->m_page;
        if (!page.is_open() || !watch->m_on_unresponsive || checked_processes.contains_slow(&page.client()))
            continue;
        checked_processes.append(&page.client());
        auto token = Extension::allocate_event_token();
        unanswered_checks().append({ page, token });
        page.async_check_responsiveness(token);
    }
}

void ResponsivenessWatch::page_did_answer_check(WebContentPage& page, u64 token)
{
    unanswered_checks().remove_first_matching([&](auto const& check) { return check.token == token && check.page.ptr() == &page; });
}

}
