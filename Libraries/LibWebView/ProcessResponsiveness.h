/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Weakable.h>
#include <LibWebView/Forward.h>

namespace WebView {

// Tells when the process of a page stops responding: the Hub waits on it for something that it may take as long as it
// likes to do, but cannot do at all while a script runs for ever. Each interval, the Hub sends a check to each watched
// process, which it answers as soon as it handles messages again, and a process that did not answer the check of the
// last interval does not respond.
class ResponsivenessWatch final
    : public RefCounted<ResponsivenessWatch>
    , public Weakable<ResponsivenessWatch> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr AK::Duration check_interval = AK::Duration::from_seconds(30);

    // Calls the callback once, from a task of its own, if the process of the page stops responding while the watch lives.
    static NonnullRefPtr<ResponsivenessWatch> create(WebContentPage&, Function<void()> on_unresponsive);
    // As create(), but watches the process of whichever page the function gives at each check, if any, for something
    // that may move to another process meanwhile.
    static NonnullRefPtr<ResponsivenessWatch> create_following(Function<RefPtr<WebContentPage>()> page_to_watch, Function<void()> on_unresponsive);
    ~ResponsivenessWatch();

    // The process of the page answered the check with the token.
    static void page_did_answer_check(WebContentPage&, u64 token);

private:
    ResponsivenessWatch(RefPtr<WebContentPage>, Function<RefPtr<WebContentPage>()> page_to_watch, Function<void()> on_unresponsive);

    static void check();

    RefPtr<WebContentPage> m_page;
    Function<RefPtr<WebContentPage>()> m_page_to_watch;
    Function<void()> m_on_unresponsive;
};

}
