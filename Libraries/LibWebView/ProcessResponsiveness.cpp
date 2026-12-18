/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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
    bool missed { false };
};

static Vector<UnansweredCheck>& unanswered_checks()
{
    static NeverDestroyed<Vector<UnansweredCheck>> checks;
    return *checks;
}

static UnansweredCheck const* unanswered_check_for(WebContentClient const& process)
{
    for (auto const& check : unanswered_checks()) {
        if (check.page->is_open() && &check.page->client() == &process)
            return &check;
    }
    return nullptr;
}

bool ResponsivenessWatch::is_unresponsive(WebContentClient const& process)
{
    auto* check = unanswered_check_for(process);
    return check && check->missed;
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
    if (watches().is_empty()) {
        unanswered_checks().clear();
        if (timer())
            timer()->stop();
        return;
    }

    unanswered_checks().remove_all_matching([](auto const& check) { return !check.page->is_open(); });
    for (auto& check : unanswered_checks())
        check.missed = true;

    for (auto* watch : watches()) {
        if (watch->m_page_to_watch)
            watch->m_page = watch->m_page_to_watch();
        if (!watch->m_page || !watch->m_page->is_open() || !watch->m_on_unresponsive)
            continue;

        // NB: One check for each process tells for all its pages.
        auto& page = *watch->m_page;
        auto* check = unanswered_check_for(page.client());
        if (!check) {
            auto token = Extension::allocate_event_token();
            unanswered_checks().append({ page, token });
            page.async_check_responsiveness(token);
            continue;
        }
        if (!check->missed)
            continue;
        Core::deferred_invoke([watch = watch->make_weak_ptr()] {
            if (!watch || !watch->m_on_unresponsive)
                return;
            auto on_unresponsive = move(watch->m_on_unresponsive);
            on_unresponsive();
        });
    }
}

void ResponsivenessWatch::page_did_answer_check(WebContentPage& page, u64 token)
{
    unanswered_checks().remove_first_matching([&](auto const& check) { return check.token == token && check.page.ptr() == &page; });
}

}
