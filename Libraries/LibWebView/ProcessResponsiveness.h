/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibWebView/Forward.h>

namespace WebView {

// Tells when the process of a page stops responding: the Hub waits on it for something that it may take as long as it
// likes to do, but cannot do at all while a script runs for ever. The Hub sends one check per watched process.
// If the check is still outstanding at the next interval, the process is unresponsive until it answers.
class ResponsivenessWatch final
    : public RefCounted<ResponsivenessWatch>
    , public Weakable<ResponsivenessWatch> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr AK::Duration check_interval = AK::Duration::from_seconds(30);

    // Calls the callback once, from a task of its own, if the process of the page stops responding while the watch lives.
    static NonnullRefPtr<ResponsivenessWatch> create(WebContentPage&, Function<void()> on_unresponsive);
    // As create(), but watches the processes of whichever pages the function gives at each check, if any, for something
    // that may move to another process meanwhile.
    static NonnullRefPtr<ResponsivenessWatch> create_following(Function<Vector<NonnullRefPtr<WebContentPage>>()> pages_to_watch, Function<void()> on_unresponsive);
    ~ResponsivenessWatch();

    static bool is_unresponsive(WebContentClient const&);
    static bool is_watching(WebContentClient const&);
    static WEBVIEW_API void check();
    static u64 check_count();

private:
    void did_change_pages();

    ResponsivenessWatch(Vector<NonnullRefPtr<WebContentPage>>, Function<Vector<NonnullRefPtr<WebContentPage>>()> pages_to_watch, Function<void()> on_unresponsive);

    Vector<NonnullRefPtr<WebContentPage>> m_pages;
    Function<Vector<NonnullRefPtr<WebContentPage>>()> m_pages_to_watch;
    Function<void()> m_on_unresponsive;
};

}
