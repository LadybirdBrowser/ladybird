/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "PageSnapshotTest.h"
#include "TestWebView.h"

#include <AK/Array.h>
#include <AK/Find.h>
#include <AK/LexicalPath.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/StringBuilder.h>
#include <AK/StringView.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/PageKeeper.h>
#include <LibWebView/SavedPage.h>

namespace TestWeb {

static auto const page_snapshot_driver = R"js(
(async () => {
    const { stringify } = JSON, { entries } = Object, wait = setTimeout, harness = internals, lines = [];
    const readyFor = async step => {
        for (let turn = 0; turn < 3 || (window.isReadyFor && !isReadyFor(step)); ++turn) {
            // A page that leads to another one never gets ready.
            if (turn >= 1000 && step !== "beforeSave") throw new Error(`isReadyFor("${step}") stayed false`);
            await new Promise(resolve => wait(resolve, 0));
        }
    };
    const print = (step, value) => {
        if (value === null || typeof value !== "object" || Array.isArray(value))
            return lines.push(`${step}: ${stringify(value)}`);
        for (const [name, part] of entries(value)) lines.push(`${step}, ${name}: ${stringify(part)}`);
    };
    try {
        if (document.readyState !== "complete")
            await new Promise(resolve => addEventListener("load", () => resolve(), { once: true }));
        await readyFor("beforeSave");
        await window.beforeSave?.();
        await readyFor("save");
        const goesOn = new Promise(resolve => document.addEventListener("resume", () => resolve(), { once: true }));
        window.rightBeforeSave?.();
        harness.tellTestHarness("");
        await goesOn;
        if (window.afterLoad) print("afterLoad", afterLoad());
        await readyFor("later");
        if (window.later) print("later", later());
        await readyFor("evenLater");
        if (window.evenLater) print("evenLater", evenLater());
    } catch (error) {
        lines.push(`FAIL: ${error}`);
    }
    harness.signalTestIsDone(lines.join("\n") || "The page printed nothing.");
})();
)js"_string;

static auto const describe_page_that_was_loaded_anew = R"js(
internals.signalTestIsDone(
    `The page was loaded anew: ${performance.getEntriesByType("navigation")[0]?.type}, title "${document.title}"`
);
)js"_string;

struct PageSnapshotTestVariant {
    StringView name;
    bool unload { true };
    bool save_twice { false };
    bool change_key { false };
    bool stop_first_load { false };
};

static constexpr Array page_snapshot_variants {
    PageSnapshotTestVariant { .name = "?stays"sv, .unload = false },
    PageSnapshotTestVariant { .name = "?comes-back"sv },
    PageSnapshotTestVariant { .name = "?comes-back-twice"sv, .save_twice = true },
    PageSnapshotTestVariant { .name = "?key-is-wrong"sv, .change_key = true },
    PageSnapshotTestVariant { .name = "?loading-is-stopped-at-first"sv, .stop_first_load = true },
};

static String page_not_saved_message(StringView why_not_saved)
{
    auto reasons = why_not_saved.split_view('\n', SplitBehavior::KeepEmpty);
    for (auto& reason : reasons) {
        if (auto location = reason.find(" (at "sv); location.has_value() && reason.ends_with(')'))
            reason = reason.substring_view(0, *location);
        constexpr auto count_prefix = " ×"sv;
        auto without_digits = reason.trim("0123456789"sv, TrimMode::Right);
        if (without_digits.length() < reason.length() && without_digits.ends_with(count_prefix))
            reason = without_digits.substring_view(0, without_digits.length() - count_prefix.length());
    }

    StringBuilder message;
    message.append("The page was not saved: "sv);
    message.join(", "sv, reasons);
    return message.to_string_without_validation();
}

class PageSnapshotTest final
    : public RefCounted<PageSnapshotTest>
    , public Weakable<PageSnapshotTest> {
public:
    PageSnapshotTest(TestWebView& view, TestRunContext& context, size_t test_index, URL::URL const& url)
        : m_view(view)
        , m_context(context)
        , m_test_index(test_index)
        , m_url(url)
        , m_last_document_id(view.traversable().active_document().id())
    {
    }

    void start()
    {
        auto& test = m_context.tests[m_test_index];
        test.expectation_path = ByteString::formatted("{}/{}.txt", LexicalPath::dirname(test.expectation_path), LexicalPath::title(test.input_path));
        read_expected_outcome(test);

        if (!test.variant.has_value())
            return complete("The page snapshot test has no variant."_string);
        auto variant = find_value(page_snapshot_variants, [&](auto const& candidate) { return *test.variant == candidate.name; });
        if (!variant.has_value())
            return complete(MUST(String::formatted("Unknown page snapshot test variant: {}", *test.variant)));
        m_variant = *variant;

        m_view.on_load_finish = [self = NonnullRefPtr { *this }](auto const&) { self->did_finish_loading(); };
        m_view.on_test_finish = [self = NonnullRefPtr { *this }](String const& text) { self->did_hear_from_page(text); };
        m_view.load_from_browser_ui(m_url);
    }

private:
    enum class Step {
        PageGetsReady,
        PageIsSaved,
        PageGoesOn,
        PageWasLoadedAnew,
    };

    void did_finish_loading()
    {
        auto const& document = m_view.traversable().active_document();
        // Stopping a load also finishes it, with the old document still active.
        if (document.id() == m_last_document_id)
            return;
        m_last_document_id = document.id();

        if (m_step == Step::PageGetsReady)
            return m_view.run_javascript(page_snapshot_driver);
        if (m_step == Step::PageGoesOn && !document.is_of_saved_page()) {
            m_step = Step::PageWasLoadedAnew;
            m_view.run_javascript(describe_page_that_was_loaded_anew);
        }
    }

    void did_hear_from_page(String const& text)
    {
        if (m_step == Step::PageIsSaved)
            return;

        if (m_step == Step::PageGetsReady) {
            if (!text.is_empty())
                return complete(text);

            m_saving_process_id = m_view.web_content_pid();
            m_step = Step::PageIsSaved;
            m_view.page_keeper().save(WebView::GiveWrongKeyForTesting::No, [weak_this = make_weak_ptr()](Optional<String> why_not_saved) {
                if (auto self = weak_this.strong_ref())
                    self->did_try_to_save_page(why_not_saved);
            });
            return;
        }

        if (m_step == Step::PageWasLoadedAnew)
            return complete(text);

        auto const& document = m_view.traversable().active_document();
        if (m_variant.unload && (!document.is_of_saved_page() || m_view.web_content_pid() == m_saving_process_id))
            return complete("The page went on in the process that saved it."_string);

        if (m_variant.save_twice && !m_first_round_text.has_value()) {
            m_first_round_text = MUST(String::formatted("{}\n", text));
            m_last_document_id = document.id();
            m_step = Step::PageGetsReady;
            m_view.run_javascript(page_snapshot_driver);
            return;
        }
        complete(text);
    }

    void did_try_to_save_page(Optional<String> const& why_not_saved)
    {
        if (why_not_saved.has_value())
            return complete(page_not_saved_message(*why_not_saved));

        if (!m_variant.unload) {
            m_step = Step::PageGoesOn;
            m_view.page_keeper().let_page_go_on();
            return;
        }
        if (m_variant.change_key)
            ++m_view.page_keeper().saved_page()->key[0];

        m_step = Step::PageGoesOn;
        m_view.discard_document();
        m_view.load_if_deferred();
        if (m_variant.stop_first_load) {
            m_view.stop_loading();
            m_view.load_if_deferred();
        }
    }

    void complete(String const& text)
    {
        auto& test = m_context.tests[m_test_index];
        test.text = MUST(String::formatted("{}{}\n", m_first_round_text.value_or({}), text));
        compare_and_complete_test(m_view, test, m_url);
    }

    TestWebView& m_view;
    TestRunContext& m_context;
    size_t m_test_index;
    URL::URL m_url;
    Web::HTML::CrossProcessId m_last_document_id;
    PageSnapshotTestVariant m_variant;
    Step m_step { Step::PageGetsReady };
    pid_t m_saving_process_id { 0 };
    Optional<String> m_first_round_text;
};

void start_page_snapshot_test(TestWebView& view, TestRunContext& context, Test& test, URL::URL const& url)
{
    make_ref_counted<PageSnapshotTest>(view, context, test.index, url)->start();
}

}
