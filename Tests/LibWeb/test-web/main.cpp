/*
 * Copyright (c) 2022, Dex♪ <dexes.ttp@gmail.com>
 * Copyright (c) 2023-2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "Application.h"
#include "Collection.h"
#include "Debug.h"
#include "Display.h"
#include "InitialLoadTracker.h"
#include "TestRunCapture.h"
#include "TestWeb.h"
#include "TestWebView.h"
#include "Variants.h"

#include <AK/AnyOf.h>
#include <AK/ByteBuffer.h>
#include <AK/Enumerate.h>
#include <AK/Function.h>
#include <AK/LexicalPath.h>
#include <AK/NumberFormat.h>
#include <AK/Platform.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/Span.h>
#include <LibCore/ConfigFile.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/MappedFile.h>
#include <LibCore/Process.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibCore/Timer.h>
#include <LibDiff/Format.h>
#include <LibDiff/Generator.h>
#include <LibFileSystem/FileSystem.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/ImageDecoder.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibGfx/SystemTheme.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWebCommon/HTML/SelectedFile.h>
#include <LibWebCommon/HTML/VisibilityState.h>
#include <LibWebView/Process.h>
#include <LibWebView/Utilities.h>

#include <signal.h>

namespace TestWeb {

static Vector<ViewDisplayState> s_view_display_states;
static Vector<Function<void()>> s_view_run_next_test;
static HashMap<WebView::ViewImplementation const*, size_t> s_view_index_by_view;

static RefPtr<Core::Promise<Empty>> s_all_tests_complete;
static Vector<ByteString> s_skipped_tests;
static Vector<ByteString> s_loaded_from_http_server;
static Vector<ByteString> s_loaded_from_https_server;
static Vector<ByteString> s_frame_rate_capped;
static Vector<ByteString> s_loaded_from_insecure_origin;
static HashMap<WebView::ViewImplementation const*, size_t> s_current_test_index_by_view;

struct TestRunContext {
    Vector<Test>& tests;
    size_t& tests_remaining;
    size_t& total_tests;
};

static TestRunContext* s_run_context { nullptr };

Vector<ViewDisplayState>& view_states() { return s_view_display_states; }
size_t total_tests() { return s_run_context ? s_run_context->total_tests : 0; }

static ErrorOr<ByteString> prepare_output_path(Test const& test)
{
    auto& app = Application::the();
    auto base_path = LexicalPath::join(app.results_directory, test.safe_relative_path);
    TRY(Core::Directory::create(base_path.dirname(), Core::Directory::CreateDirectories::Yes));
    return base_path.string();
}

static ErrorOr<ByteString> real_path_for_test_input(ByteString const& path)
{
    auto maybe_real_path = FileSystem::real_path(path);
    if (maybe_real_path.is_error())
        warnln("Unable to get real path for TestConfig.ini entry '{}': {}", path, maybe_real_path.error());
    return maybe_real_path;
}

static ErrorOr<void> enumerate_test_files_recursively(StringView directory, Vector<ByteString>& output)
{
    Core::DirIterator it(directory, Core::DirIterator::Flags::SkipDots);
    while (it.has_next()) {
        auto full_path = it.next_full_path();
        if (FileSystem::is_directory(full_path)) {
            TRY(enumerate_test_files_recursively(full_path, output));
            continue;
        }
        if (!is_valid_test_name(full_path))
            continue;
        output.append(TRY(real_path_for_test_input(full_path)));
    }
    return {};
}

static ErrorOr<void> add_config_paths(StringView test_root_path, Vector<ByteString> const& keys, Vector<ByteString>& output)
{
    for (auto const& key : keys) {
        auto path = LexicalPath::join(test_root_path, key).string();
        if (key.ends_with('/')) {
            TRY(enumerate_test_files_recursively(path, output));
        } else {
            output.append(TRY(real_path_for_test_input(path)));
        }
    }
    return {};
}

static ByteString unique_hostname_within(StringView domain, StringView prefix)
{
    return ByteString::formatted("{}-{}.{}", prefix, generate_random_uuid().to_byte_string(), domain);
}

static ErrorOr<void> load_test_config(StringView test_root_path)
{
    auto config_path = LexicalPath::join(test_root_path, "TestConfig.ini"sv);
    auto config_or_error = Core::ConfigFile::open(config_path.string());

    if (config_or_error.is_error()) {
        if (config_or_error.error().code() == ENOENT)
            return {};
        warnln("Unable to open test config {}", config_path);
        return config_or_error.release_error();
    }

    auto config = config_or_error.release_value();
    for (auto const& group : config->groups()) {
        if (group == "Skipped"sv) {
            TRY(add_config_paths(test_root_path, config->keys(group), s_skipped_tests));
        } else if (group == "RequiresPDFJS"sv) {
            if (!HAS_PDFJS)
                TRY(add_config_paths(test_root_path, config->keys(group), s_skipped_tests));
        } else if (group == "SkippedOnWindows"sv) {
#if defined(AK_OS_WINDOWS)
            TRY(add_config_paths(test_root_path, config->keys(group), s_skipped_tests));
#endif
        } else if (group == "LoadFromHttpServer"sv) {
            TRY(add_config_paths(test_root_path, config->keys(group), s_loaded_from_http_server));
        } else if (group == "LoadFromHttpsServer"sv) {
            TRY(add_config_paths(test_root_path, config->keys(group), s_loaded_from_https_server));
        } else if (group == "CapFrameRate"sv) {
            TRY(add_config_paths(test_root_path, config->keys(group), s_frame_rate_capped));
        } else if (group == "LoadFromInsecureOrigin"sv) {
            TRY(add_config_paths(test_root_path, config->keys(group), s_loaded_from_insecure_origin));
        } else {
            warnln("Unknown group '{}' in config {}", group, config_path);
        }
    }

    return {};
}

static ErrorOr<void> skip_ui_process_session_history_tests_unless_enabled(Application const& app)
{
    if (app.run_ui_process_session_history_tests)
        return {};

    auto directory = LexicalPath::join(app.test_root_path, "Text/input/navigation/"sv).string();
    if (!FileSystem::exists(directory))
        return {};

    Core::DirIterator it(directory, Core::DirIterator::Flags::SkipDots);
    while (it.has_next()) {
        auto path = it.next_full_path();
        if (!LexicalPath::basename(path).starts_with("ui-process-session-history-"sv))
            continue;
        if (!is_valid_test_name(path))
            continue;
        s_skipped_tests.append(TRY(real_path_for_test_input(path)));
    }

    return {};
}

static ErrorOr<void> skip_aia_tests_on_apple(Application const& app)
{
#ifdef AK_OS_MACOS
    auto path = LexicalPath::join(app.test_root_path, "Text/input/aia-cert-fetching.html"sv).string();
    if (FileSystem::exists(path))
        s_skipped_tests.append(TRY(real_path_for_test_input(path)));
#else
    (void)app;
#endif
    return {};
}

static void log_active_test_views(StringView reason)
{
    outln();
    outln("test-web: {}", reason);
    outln("test-web: active views:");

    auto now = UnixDateTime::now();
    WebView::ViewImplementation::for_each_view([&](WebView::ViewImplementation const& view) {
        pid_t pid = 0;
        if (auto view_index = s_view_index_by_view.get(&view); view_index.has_value() && *view_index < s_view_display_states.size())
            pid = s_view_display_states[*view_index].pid;

        out("  - View {} (pid {}): ", view.view_id(), pid);

        auto maybe_index = s_current_test_index_by_view.get(&view);
        if (maybe_index.has_value() && s_run_context) {
            auto const& test = s_run_context->tests[*maybe_index];
            outln("{} (duration: {})", test.relative_path, human_readable_time(now - test.start_time));
        } else {
            outln("{} (no active test)", view.url());
        }

        return IterationDecision::Continue;
    });
    outln();
}

static ErrorOr<void> write_harness_status(StringView reason)
{
    auto& app = Application::the();
    auto& display = Display::the();

    StringBuilder status;
    status.appendff("reason: {}\n", reason);
    status.appendff("completed: {}/{}\n", display.completed_tests, total_tests());
    status.appendff("pass: {}\n", display.pass_count);
    status.appendff("fail: {}\n", display.fail_count);
    status.appendff("timeout: {}\n", display.timeout_count);
    status.appendff("crashed: {}\n", display.crashed_count);
    status.appendff("skipped: {}\n", display.skipped_count);
    if (s_run_context)
        status.appendff("remaining: {}\n", s_run_context->tests_remaining);

    status.append("active views:\n"sv);

    auto now = UnixDateTime::now();
    WebView::ViewImplementation::for_each_view([&](WebView::ViewImplementation const& view) {
        pid_t pid = 0;
        if (auto view_index = s_view_index_by_view.get(&view); view_index.has_value() && *view_index < s_view_display_states.size())
            pid = s_view_display_states[*view_index].pid;

        status.appendff("  - View {} (pid {}): ", view.view_id(), pid);

        auto maybe_index = s_current_test_index_by_view.get(&view);
        if (maybe_index.has_value() && s_run_context) {
            auto const& test = s_run_context->tests[*maybe_index];
            status.appendff("{} (duration: {})\n", test.relative_path, human_readable_time(now - test.start_time));
        } else {
            status.appendff("{} (no active test)\n", view.url());
        }

        return IterationDecision::Continue;
    });

    static OwnPtr<Core::File> s_status_file;
    if (!s_status_file) {
        auto status_path = LexicalPath::join(app.results_directory, "harness-status.txt"sv).string();
        s_status_file = TRY(Core::File::open(status_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    }

    TRY(s_status_file->seek(0, SeekMode::SetPosition));
    TRY(s_status_file->write_until_depleted(status.string_view().bytes()));
    TRY(s_status_file->truncate(status.length()));

    return {};
}

static void try_write_harness_status(StringView reason)
{
    if (auto result = write_harness_status(reason); result.is_error())
        warnln("Failed to write test-web harness status: {}", result.error());
}

enum class WaitForImages {
    No,
    Yes,
};

static String generate_wait_for_test_string(StringView wait_class, WaitForImages wait_for_images = WaitForImages::No, StringView on_finish_script = ""sv)
{
    // A reference test's screenshot has to show the images the page uses. But a CSS image only starts loading once
    // layout reaches the element that uses it, which can be after the test is otherwise done. So a reference test
    // forces a layout, then waits until no image is loading. It polls with timers rather than animation frames, since
    // a test may hold rendering back, and the capture itself updates the layout.
    return MUST(String::formatted(R"(
function hasTestWaitClass() {{
    return document.documentElement.classList.contains('{}');
}}

function afterFontsAndPaint(callback) {{
    document.fonts.ready.then(() => requestAnimationFrame(() => requestAnimationFrame(callback)));
}}

const waitForImages = {};

function afterImagesLoad(callback) {{
    if (!waitForImages) {{
        callback();
        return;
    }}
    document.documentElement.getBoundingClientRect();
    if (internals.hasPendingImageLoads)
        setTimeout(() => afterImagesLoad(callback), 10);
    else
        callback();
}}

if (!hasTestWaitClass()) {{
    afterFontsAndPaint(() => afterImagesLoad(() => internals.signalTestIsDone("PASS")));
}} else {{
    const observer = new MutationObserver(() => {{
        if (!hasTestWaitClass()) {{
            observer.disconnect();
            afterImagesLoad(() => internals.signalTestIsDone("PASS"));
        }}
    }});

    observer.observe(document.documentElement, {{
        attributes: true,
        attributeFilter: ['class'],
    }});
    {}
}}
)"sv,
        wait_class, wait_for_images == WaitForImages::Yes ? "true"sv : "false"sv, on_finish_script));
}

static auto wait_for_test_completion = generate_wait_for_test_string("test-wait"sv);

// https://web-platform-tests.org/writing-tests/reftests.html#waiting-for-content-to-render
static auto wait_for_reftest_completion = generate_wait_for_test_string("reftest-wait"sv, WaitForImages::Yes, R"(
    afterFontsAndPaint(() => document.documentElement.dispatchEvent(new Event("TestRendered", { bubbles: true })));
)"sv);

// For PDF tests: this script waits until the text and annotation layers are rendered for the first page.
// It runs once the viewer document has loaded. But ladybirdpdf has already fired by then, so openPdf() may have gone on
// to render the page and send the events below before this script listens for them. So it also checks pdf.js's public
// state for what it has already done.
// pdf.js renders pages lazily, so only those pages visible in the viewport are rendered. We currently fail for PDFs
// with more than one page, as we don't currently guarantee rendering of all pages.
static auto const wait_for_pdf_done = R"(
window.PDFViewerApplication.initializedPromise.then(async () => {
    const { eventBus, pdfViewer } = window.PDFViewerApplication;
    let pagesCount = null;
    let textRendered = false;
    let annotationRendered = false;
    let signaled = false;
    const signalDone = () => {
        if (signaled)
            return;
        signaled = true;
        internals.signalTestIsDone(`Pages: ${pagesCount}`);
    };
    const checkDone = () => {
        if (pagesCount !== null && textRendered && annotationRendered)
            signalDone();
    };
    const pagesLoaded = count => {
        if (pagesCount !== null)
            return;
        pagesCount = count;
        if (pagesCount !== 1) {
            const message = `PDF tests must use a single-page PDF (got ${pagesCount} pages).`;
            document.body.replaceChildren(document.createTextNode(message));
            signalDone();
            return;
        }
        checkDone();
    };
    eventBus.on("pagesloaded", evt => pagesLoaded(evt.pagesCount));
    eventBus.on("textlayerrendered", evt => { if (evt.pageNumber === 1) { textRendered = true; checkDone(); } });
    eventBus.on("annotationlayerrendered", evt => { if (evt.pageNumber === 1) { annotationRendered = true; checkDone(); } });

    // pagesPromise is null until a document is set, and then settles when pagesloaded is sent.
    if (!pdfViewer.pagesPromise)
        return;
    await pdfViewer.pagesPromise;
    pagesLoaded(pdfViewer.pagesCount);
    const pageView = pdfViewer.getPageView(0);
    // The text layer gets its endOfContent element once it's rendered.
    if (pageView?.textLayer?.div.querySelector(".endOfContent"))
        textRendered = true;
    // The annotation layer creates its element before it renders any annotations, but for a page without any, it's
    // done once the element exists.
    if (pageView?.annotationLayer?.div && (await pageView.pdfPage.getAnnotations()).length === 0)
        annotationRendered = true;
    checkDone();
});
)"_string;

static ErrorOr<void> generate_result_files(ReadonlySpan<Test> tests, ReadonlySpan<TestCompletion> non_passing_tests)
{
    auto& app = Application::the();
    auto& display = Display::the();

    bool const has_helper_logs = FileSystem::exists(LexicalPath::join(app.results_directory, "helper-process-logs.html"sv).string());
    auto const generated_at = UnixDateTime::now();

    // Write results.js (as JS to avoid fetch CORS issues with file://)
    StringBuilder js;
    js.append("const RESULTS_DATA = {\n"sv);
    js.appendff("  \"summary\": {{ \"total\": {}, \"fail\": {}, \"timeout\": {}, \"crashed\": {}, \"skipped\": {} }},\n",
        total_tests(),
        display.fail_count,
        display.timeout_count,
        display.crashed_count,
        display.skipped_count);
    js.appendff("  \"generatedAt\": {},\n", generated_at.seconds_since_epoch());
    js.appendff("  \"invocationCommandLine\": {},\n", JsonValue(app.invocation_command_line).serialized());
    js.appendff("  \"hasLogs\": {},\n", has_helper_logs ? "true" : "false");
    js.append("  \"tests\": [\n"sv);

    bool first = true;
    for (auto const& result : non_passing_tests) {
        if (result.result == TestResult::Skipped && app.verbosity < Application::VERBOSITY_LEVEL_LOG_SKIPPED_TESTS)
            continue;

        if (!first)
            js.append(",\n"sv);
        first = false;

        auto const& test = tests[result.test_index];
        auto base_path = TRY(prepare_output_path(test));
        bool has_std_logs = FileSystem::exists(ByteString::formatted("{}.logs.html", base_path));

        js.appendff("    {{ \"name\": {}, \"result\": \"{}\", \"mode\": \"{}\", \"hasLogs\": {}",
            JsonValue(test.safe_relative_path.view()).serialized(),
            test_result_to_string(result.result),
            test_mode_to_string(test.mode),
            has_std_logs ? "true" : "false");
        if ((test.mode == TestMode::Ref || test.mode == TestMode::Screenshot) && test.diff_pixel_error_count > 0)
            js.appendff(", \"pixelErrors\": {}, \"maxChannelDiff\": {}", test.diff_pixel_error_count, test.diff_maximum_error);
        js.append(" }"sv);
    }

    js.append("\n  ]\n};\n"sv);

    auto js_path = LexicalPath::join(app.results_directory, "results.js"sv).string();
    auto js_file = TRY(Core::File::open(js_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    TRY(js_file->write_until_depleted(js.string_view().bytes()));

    // Copy index.html from source tree
    auto source_html_path = LexicalPath::join(app.test_root_path, "test-web/results-index.html"sv).string();
    auto dest_html_path = LexicalPath::join(app.results_directory, "index.html"sv).string();
    auto source_html = TRY(Core::File::open(source_html_path, Core::File::OpenMode::Read));
    auto html_contents = TRY(source_html->read_until_eof());
    auto dest_html = TRY(Core::File::open(dest_html_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
    TRY(dest_html->write_until_depleted(html_contents));

    return {};
}

static ErrorOr<void> write_test_diff_to_results(Test const& test, ByteBuffer const& expectation)
{
    auto base_path = TRY(prepare_output_path(test));

    // Write expected output
    auto expected_path = ByteString::formatted("{}.expected.txt", base_path);
    auto expected_file = TRY(Core::File::open(expected_path, Core::File::OpenMode::Write));
    TRY(expected_file->write_until_depleted(expectation));

    // Write actual output
    auto actual_path = ByteString::formatted("{}.actual.txt", base_path);
    auto actual_file = TRY(Core::File::open(actual_path, Core::File::OpenMode::Write));
    TRY(actual_file->write_until_depleted(test.text.bytes()));

    // Write diff (plain text for tools)
    auto diff_path = ByteString::formatted("{}.diff.txt", base_path);
    auto diff_file = TRY(Core::File::open(diff_path, Core::File::OpenMode::Write));

    auto hunks = TRY(Diff::from_text(expectation, test.text, 3));
    TRY(Diff::write_unified_header(test.expectation_path, test.expectation_path, *diff_file));
    for (auto const& hunk : hunks)
        TRY(Diff::write_unified(hunk, *diff_file, Diff::ColorOutput::No));

    // Write diff (colorized HTML for viewer)
    auto html_path = ByteString::formatted("{}.diff.html", base_path);
    auto html_file = TRY(Core::File::open(html_path, Core::File::OpenMode::Write));

    TRY(html_file->write_until_depleted(R"html(<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
body { margin: 0; background: #0d1117; }
pre { margin: 0; padding: 16px; font-family: ui-monospace, monospace; font-size: 12px; line-height: 1.5; }
.add { background: #12261e; color: #3fb950; border-left: 3px solid #238636; padding-left: 8px; margin-left: -11px; }
.del { background: #2d1619; color: #f85149; border-left: 3px solid #f85149; padding-left: 8px; margin-left: -11px; }
.hunk { color: #58a6ff; font-weight: 500; }
.ctx { color: #8b949e; }
</style>
</head>
<body><pre>)html"sv));

    // Write header
    TRY(html_file->write_until_depleted("<span class=\"ctx\">"sv));
    TRY(html_file->write_formatted("--- {}\n", test.expectation_path));
    TRY(html_file->write_formatted("+++ {}\n", test.expectation_path));
    TRY(html_file->write_until_depleted("</span>"sv));

    // Write hunks with colorization
    for (auto const& hunk : hunks) {
        TRY(html_file->write_formatted("<span class=\"hunk\">{}</span>\n", hunk.location));

        for (auto const& line : hunk.lines) {
            auto escaped = escape_html_entities(line.content);
            switch (line.operation) {
            case Diff::Line::Operation::Addition:
                TRY(html_file->write_formatted("<span class=\"add\">+{}</span>\n", escaped));
                break;
            case Diff::Line::Operation::Removal:
                TRY(html_file->write_formatted("<span class=\"del\">-{}</span>\n", escaped));
                break;
            case Diff::Line::Operation::Context:
                TRY(html_file->write_formatted("<span class=\"ctx\"> {}</span>\n", escaped));
                break;
            }
        }
    }

    TRY(html_file->write_until_depleted("</pre></body></html>"sv));

    return {};
}

static void run_dump_test(TestWebView& view, TestRunContext& context, Test& test, URL::URL const& url)
{
    auto test_index = test.index;

    if (test.mode == TestMode::Text && !test.expectation_path.is_empty()) {
        auto expectation_file = Core::File::open(test.expectation_path, Core::File::OpenMode::Read);
        if (!expectation_file.is_error()) {
            auto expectation = expectation_file.value()->read_until_eof();
            if (!expectation.is_error()) {
                auto expectation_view = StringView { expectation.value() }.trim("\n"sv, TrimMode::Right);
                if (expectation_view == web_content_termination_marker)
                    test.expected_outcome = ExpectedOutcome::WebContentTermination;
                else if (expectation_view == web_content_crash_marker)
                    test.expected_outcome = ExpectedOutcome::WebContentCrash;
            }
        }
    }

    auto handle_completed_test = [&context, test_index, url]() -> ErrorOr<TestResult> {
        auto& test = context.tests[test_index];
        if (test.expectation_path.is_empty()) {
            if (test.mode != TestMode::Crash)
                outln("{}", test.text);
            return TestResult::Pass;
        }

        auto open_expectation_file = [&](auto mode) {
            auto expectation_file_or_error = Core::File::open(test.expectation_path, mode);
            if (expectation_file_or_error.is_error())
                warnln(ByteString::formatted("Failed opening '{}': {}", test.expectation_path, expectation_file_or_error.error()));

            return expectation_file_or_error;
        };

        ByteBuffer expectation;

        if (auto expectation_file = open_expectation_file(Core::File::OpenMode::Read); !expectation_file.is_error()) {
            expectation = TRY(expectation_file.value()->read_until_eof());

            auto result_trimmed = StringView { test.text }.trim("\n"sv, TrimMode::Right);
            auto expectation_trimmed = StringView { expectation }.trim("\n"sv, TrimMode::Right);

            if (result_trimmed == expectation_trimmed)
                return TestResult::Pass;
        }

        if (Application::the().rebaseline) {
            TRY(Core::Directory::create(LexicalPath { test.expectation_path }.parent().string(), Core::Directory::CreateDirectories::Yes));

            auto expectation_file = TRY(open_expectation_file(Core::File::OpenMode::Write));
            TRY(expectation_file->write_until_depleted(test.text));

            return TestResult::Pass;
        }

        TRY(write_test_diff_to_results(test, expectation));
        Display::the().print_failure_diff(url, test, expectation);
        return TestResult::Fail;
    };

    auto on_test_complete = [&view, test_index, handle_completed_test]() {
        if (auto result = handle_completed_test(); result.is_error())
            view.on_test_complete({ test_index, TestResult::Fail });
        else
            view.on_test_complete({ test_index, result.value() });
    };

    if (test.mode == TestMode::Accessibility) {
        view.on_load_finish = [&view, &context, test_index, url, on_test_complete = move(on_test_complete)](auto const& loaded_url) {
            if (!url.equals(loaded_url, URL::ExcludeFragment::Yes))
                return;

            auto promise = view.request_internal_page_info(WebView::PageInfoType::AccessibilityTree);

            promise->when_resolved([&context, test_index, on_test_complete = move(on_test_complete)](auto const& text) {
                context.tests[test_index].text = text;
                on_test_complete();
            });
        };
    } else if (test.mode == TestMode::Layout) {
        view.on_load_finish = [&view, &context, test_index, url](auto const& loaded_url) {
            // We don't want subframe loads to trigger the test finish.
            if (!url.equals(loaded_url, URL::ExcludeFragment::Yes))
                return;

            auto const& test = context.tests[test_index];
            auto const& script = LexicalPath(test.input_path).extension() == "pdf"sv
                ? wait_for_pdf_done
                : wait_for_test_completion;
            view.run_javascript(script);
        };

        view.on_test_finish = [&view, &context, test_index, on_test_complete = move(on_test_complete)](auto const&) {
            // NOTE: We take a screenshot here to force the lazy layout of SVG-as-image documents to happen.
            //       It also causes a lot more code to run, which is good for finding bugs. :^)
            view.take_screenshot()->when_resolved([&view, &context, test_index, on_test_complete = move(on_test_complete)](auto const&) {
                auto promise = view.request_internal_page_info(WebView::PageInfoType::LayoutTree | WebView::PageInfoType::StackingContextTree);

                promise->when_resolved([&context, test_index, on_test_complete = move(on_test_complete)](auto const& text) {
                    context.tests[test_index].text = text;
                    on_test_complete();
                });
            });
        };
    } else if (test.mode == TestMode::Text) {
        view.on_load_finish = [&view, &context, test_index, on_test_complete](auto const& loaded_url) {
            // page_did_finish_loading is already top-level-only (Document.cpp gates it on navigable->is_traversable()).
            // We accept *any* top-level URL here — not just the test's original URL; otherwise a test that navigates
            // away will hang forever — because the original page's load IPC may arrive after the navigation target's
            // signal, and the URL filter will then mask the load event for the new page, too.
            (void)loaded_url;

            auto& test = context.tests[test_index];
            test.did_finish_loading = true;

            if (test.expected_outcome != ExpectedOutcome::Normal)
                return;

            if (test.expectation_path.is_empty()) {
                auto promise = view.request_internal_page_info(WebView::PageInfoType::Text);

                promise->when_resolved([&context, test_index, on_test_complete = move(on_test_complete)](auto const& text) {
                    auto& test = context.tests[test_index];
                    test.text = text;
                    on_test_complete();
                });
            } else if (test.did_finish_test) {
                on_test_complete();
            }
        };

        view.on_test_finish = [&context, test_index, on_test_complete](auto const& text) {
            auto& test = context.tests[test_index];
            if (test.expected_outcome != ExpectedOutcome::Normal)
                return;

            test.text = text;
            test.did_finish_test = true;

            if (test.did_finish_loading)
                on_test_complete();
        };
    } else if (test.mode == TestMode::Crash) {
        view.on_load_finish = [on_test_complete, url, &view, &context, test_index](auto const& loaded_url) {
            // We don't want subframe loads to trigger the test finish.
            if (!url.equals(loaded_url, URL::ExcludeFragment::Yes))
                return;

            auto& test = context.tests[test_index];
            test.did_finish_loading = true;
            view.run_javascript(wait_for_test_completion);

            if (test.did_finish_test)
                on_test_complete();
        };

        view.on_test_finish = [&context, test_index, on_test_complete](auto const&) {
            auto& test = context.tests[test_index];
            test.did_finish_test = true;

            if (test.did_finish_loading)
                on_test_complete();
        };
    }

    view.load_from_browser_ui(url);
}

static ErrorOr<void> dump_screenshot_to_file(Gfx::Bitmap const& bitmap, StringView path)
{
    auto screenshot_file = TRY(Core::File::open(path, Core::File::OpenMode::Write));
    auto encoded_data = TRY(Gfx::PNGWriter::encode(bitmap));
    TRY(screenshot_file->write_until_depleted(encoded_data));
    return {};
}

static ErrorOr<void> write_screenshot_failure_results(Test& test, Gfx::Bitmap const& actual, Gfx::Bitmap const& expected)
{
    auto base_path = TRY(prepare_output_path(test));
    TRY(dump_screenshot_to_file(actual, ByteString::formatted("{}.actual.png", base_path)));
    TRY(dump_screenshot_to_file(expected, ByteString::formatted("{}.expected.png", base_path)));

    // Generate a diff image and compute stats.
    if (actual.width() == expected.width() && actual.height() == expected.height()) {
        auto diff = actual.diff(expected);
        test.diff_pixel_error_count = diff.pixel_error_count;
        test.diff_maximum_error = diff.maximum_error;

        auto diff_bitmap = TRY(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { actual.width(), actual.height() }));
        for (int y = 0; y < actual.height(); ++y) {
            for (int x = 0; x < actual.width(); ++x) {
                auto pixel = actual.get_pixel(x, y);
                if (pixel != expected.get_pixel(x, y))
                    diff_bitmap->set_pixel(x, y, Gfx::Color(255, 0, 0));
                else
                    diff_bitmap->set_pixel(x, y, pixel.mixed_with(expected.get_pixel(x, y), 0.5f).mixed_with(Gfx::Color::White, 0.8f));
            }
        }
        TRY(dump_screenshot_to_file(*diff_bitmap, ByteString::formatted("{}.diff.png", base_path)));
    }

    return {};
}

enum class WriteFailureResults {
    No,
    Yes,
};

static ErrorOr<bool> compare_current_ref_test_expectation(Test& test, URL::URL const& test_url, WriteFailureResults write_failure_results)
{
    VERIFY(test.ref_test_expectation_index < test.ref_test_expectations.size());

    auto const& expectation = test.ref_test_expectations[test.ref_test_expectation_index];
    auto should_match = expectation.type == RefTestExpectationType::Match;
    auto screenshot_matches = fuzzy_screenshot_match(test_url, expectation.url, *test.actual_screenshot,
        *test.expectation_screenshot, test.fuzzy_matches, should_match);
    if (should_match == screenshot_matches)
        return true;

    if (write_failure_results == WriteFailureResults::Yes)
        TRY(write_screenshot_failure_results(test, *test.actual_screenshot, *test.expectation_screenshot));
    return false;
}

static void run_ref_test(TestWebView& view, TestRunContext& context, Test& test, URL::URL const& url)
{
    auto test_index = test.index;

    view.on_load_finish = [&view, &context, test_index, url](auto const& loaded_url) {
        auto& test = context.tests[test_index];

        // We don't want subframe loads to trigger this.
        if (!test.ref_test_expectations.is_empty()) {
            VERIFY(test.ref_test_expectation_index < test.ref_test_expectations.size());

            // Match against the expectation URL.
            auto const& expectation_url = test.ref_test_expectations[test.ref_test_expectation_index].url;
            if (!expectation_url.equals(loaded_url, URL::ExcludeFragment::Yes))
                return;
        } else {
            // Match against the test URL.
            if (!url.equals(loaded_url, URL::ExcludeFragment::Yes))
                return;
        }

        if (!test.did_inject_js) {
            test.did_inject_js = true;
            view.run_javascript(wait_for_reftest_completion);
        }
    };

    view.on_test_finish = [&view, &context, test_index, url](auto const&) {
        auto& test = context.tests[test_index];
        if (test.actual_screenshot) {
            // The reference has finished loading; take another screenshot and move on to handling the result.
            view.take_screenshot()->when_resolved([&view, &context, test_index, url](RefPtr<Gfx::Bitmap const> screenshot) {
                auto& test = context.tests[test_index];
                test.expectation_screenshot = move(screenshot);
                view.reset_zoom();
                if (!test.expectation_screenshot) {
                    view.on_test_complete({ test_index, TestResult::Fail });
                    return;
                }

                // A test passes if at least one of its match references matches, and all of its mismatch references
                // mismatch. https://web-platform-tests.org/writing-tests/reftests.html#multiple-references
                auto is_match = [](RefTestExpectation const& expectation) { return expectation.type == RefTestExpectationType::Match; };
                auto const& expectations = test.ref_test_expectations;
                auto current_is_match = is_match(expectations[test.ref_test_expectation_index]);
                auto another_match_follows = current_is_match
                    && any_of(expectations.span().slice(test.ref_test_expectation_index + 1), is_match);

                // NB: A failed match is only a failure of the test if no other match reference remains to try.
                auto expectation_passed = compare_current_ref_test_expectation(test, url,
                    another_match_follows ? WriteFailureResults::No : WriteFailureResults::Yes);
                if (expectation_passed.is_error() || !expectation_passed.value()) {
                    if (expectation_passed.is_error() || !another_match_follows) {
                        view.on_test_complete({ test_index, TestResult::Fail });
                        return;
                    }
                } else if (current_is_match) {
                    // NB: One matching reference is enough, so only the mismatch references remain to be checked.
                    for (size_t index = expectations.size() - 1; index > test.ref_test_expectation_index; --index) {
                        if (is_match(expectations[index]))
                            test.ref_test_expectations.remove(index);
                    }
                }

                ++test.ref_test_expectation_index;
                if (test.ref_test_expectation_index >= test.ref_test_expectations.size()) {
                    view.on_test_complete({ test_index, TestResult::Pass });
                    return;
                }

                test.expectation_screenshot.clear();
                test.did_inject_js = false;
                view.load_from_browser_ui(test.ref_test_expectations[test.ref_test_expectation_index].url);
            });
        } else {
            // When the test initially finishes, we take a screenshot and request the reference test metadata.
            view.take_screenshot()->when_resolved([&view, &context, test_index](RefPtr<Gfx::Bitmap const> screenshot) {
                context.tests[test_index].actual_screenshot = move(screenshot);
                view.reset_zoom();
                if (!context.tests[test_index].actual_screenshot) {
                    view.on_test_complete({ test_index, TestResult::Fail });
                    return;
                }
                view.run_javascript("internals.loadReferenceTestMetadata();"_string);
            });
        }
    };

    view.on_reference_test_metadata = [&view, &context, test_index](JsonValue const& metadata) {
        auto& test = context.tests[test_index];
        auto metadata_object = metadata.as_object();

        auto match_references = metadata_object.get_array("match_references"sv);
        auto mismatch_references = metadata_object.get_array("mismatch_references"sv);

        // Read fuzzy configurations.
        test.fuzzy_matches.clear_with_capacity();
        auto fuzzy_values = metadata_object.get_array("fuzzy"sv);
        for (size_t i = 0; i < fuzzy_values->size(); ++i) {
            auto fuzzy_configuration = fuzzy_values->at(i).as_object();

            Optional<URL::URL> reference_url;
            auto reference = fuzzy_configuration.get_string("reference"sv);
            if (reference.has_value())
                reference_url = URL::Parser::basic_parse(reference.release_value());

            auto content = fuzzy_configuration.get_string("content"sv).release_value();
            auto fuzzy_match_or_error = parse_fuzzy_match(reference_url, content);
            if (fuzzy_match_or_error.is_error()) {
                warnln("Failed to parse fuzzy configuration '{}' (reference: {}): {}", content, reference_url, fuzzy_match_or_error.error());
                continue;
            }

            test.fuzzy_matches.append(fuzzy_match_or_error.release_value());
        }

        test.ref_test_expectations.clear_with_capacity();
        test.ref_test_expectation_index = 0;

        auto append_references = [&](auto const& references, RefTestExpectationType type) {
            for (size_t i = 0; i < references.size(); ++i) {
                auto reference_url = URL::Parser::basic_parse(references.at(i).as_string());
                if (!reference_url.has_value()) {
                    warnln("Failed to parse ref test reference URL '{}'", references.at(i).as_string());
                    continue;
                }
                test.ref_test_expectations.append({ type, reference_url.release_value() });
            }
        };
        append_references(*match_references, RefTestExpectationType::Match);
        append_references(*mismatch_references, RefTestExpectationType::Mismatch);

        if (test.ref_test_expectations.is_empty()) {
            warnln("Test '{}' does not specify an expectation file (e.g. '<link rel=\"match\" href=\"...\" />' tag), test will fail.", test.input_path);
            view.on_test_complete({ test_index, TestResult::Fail });
            return;
        }

        // Clear flag so we can inject the JS into the reference page.
        test.did_inject_js = false;
        view.load_from_browser_ui(test.ref_test_expectations[test.ref_test_expectation_index].url);
    };

    view.load_from_browser_ui(url);
}

static void run_screenshot_test(TestWebView& view, TestRunContext& context, Test& test, URL::URL const& url)
{
    auto test_index = test.index;

    auto handle_completed_test = [&context, test_index, url]() -> ErrorOr<TestResult> {
        auto& test = context.tests[test_index];
        if (!test.actual_screenshot)
            return Error::from_string_literal("The compositor did not take the screenshot");
        auto& actual = *test.actual_screenshot;

        // Try to load and compare against existing expected PNG first.
        auto expectation_file_or_error = Core::MappedFile::map(test.expectation_path);
        if (!expectation_file_or_error.is_error()) {
            auto decoder = TRY(Gfx::ImageDecoder::try_create_for_raw_bytes(expectation_file_or_error.value()->bytes()));
            if (decoder) {
                auto frame = TRY(decoder->frame(0));
                test.expectation_screenshot = move(frame.image);

                auto const& expected = *test.expectation_screenshot;
                auto screenshot_matches = fuzzy_screenshot_match(url, url, actual, expected, test.fuzzy_matches, true);
                if (screenshot_matches)
                    return TestResult::Pass;
            }
        }

        // Screenshots don't match (or expected file doesn't exist yet).
        if (Application::the().rebaseline) {
            TRY(Core::Directory::create(LexicalPath { test.expectation_path }.parent().string(), Core::Directory::CreateDirectories::Yes));
            TRY(dump_screenshot_to_file(actual, test.expectation_path));

            auto optipng_or_error = Core::Process::spawn({
                .executable = "optipng"sv,
                .search_for_executable_in_path = true,
                .arguments = Vector<ByteString> { "-strip"sv, "all"sv, test.expectation_path },
            });
            if (optipng_or_error.is_error()) {
                warnln("Warning: Failed to run optipng: {}", optipng_or_error.error());
            } else {
                auto exit_code_or_error = optipng_or_error.value().wait_for_termination();
                if (exit_code_or_error.is_error())
                    warnln("Warning: Failed to wait for optipng: {}", exit_code_or_error.error());
                else if (exit_code_or_error.value() != 0)
                    warnln("Warning: optipng exited with code {}", exit_code_or_error.value());
            }

            return TestResult::Pass;
        }

        // Not rebaselining and no valid expectation loaded.
        if (!test.expectation_screenshot)
            return Error::from_string_literal("Could not decode expected screenshot PNG");

        TRY(write_screenshot_failure_results(test, actual, *test.expectation_screenshot));
        return TestResult::Fail;
    };

    auto on_test_complete = [&view, test_index, handle_completed_test]() {
        if (auto result = handle_completed_test(); result.is_error())
            view.on_test_complete({ test_index, TestResult::Fail });
        else
            view.on_test_complete({ test_index, result.value() });
    };

    view.on_load_finish = [&view, &context, test_index, url](auto const& loaded_url) {
        // We don't want subframe loads to trigger this.
        if (!url.equals(loaded_url, URL::ExcludeFragment::Yes))
            return;

        auto& test = context.tests[test_index];
        if (!test.did_inject_js) {
            test.did_inject_js = true;
            view.run_javascript(wait_for_reftest_completion);
        }
    };

    view.on_test_finish = [&view, &context, test_index, on_test_complete = move(on_test_complete)](auto const&) {
        // Take a screenshot of the rendered test page.
        view.take_screenshot()->when_resolved([&view, &context, test_index, on_test_complete = move(on_test_complete)](RefPtr<Gfx::Bitmap const> screenshot) {
            context.tests[test_index].actual_screenshot = move(screenshot);
            view.reset_zoom();
            // Load reference test metadata for fuzzy matching config.
            view.run_javascript("internals.loadReferenceTestMetadata();"_string);

            view.on_reference_test_metadata = [&context, test_index, on_test_complete = move(on_test_complete)](JsonValue const& metadata) {
                auto& test = context.tests[test_index];
                auto metadata_object = metadata.as_object();

                // Read fuzzy configurations (ignore match/mismatch references for Screenshot tests).
                test.fuzzy_matches.clear_with_capacity();
                auto fuzzy_values = metadata_object.get_array("fuzzy"sv);
                for (size_t i = 0; i < fuzzy_values->size(); ++i) {
                    auto fuzzy_configuration = fuzzy_values->at(i).as_object();

                    auto content = fuzzy_configuration.get_string("content"sv).release_value();
                    auto fuzzy_match_or_error = parse_fuzzy_match({}, content);
                    if (fuzzy_match_or_error.is_error()) {
                        warnln("Failed to parse fuzzy configuration '{}': {}", content, fuzzy_match_or_error.error());
                        continue;
                    }

                    test.fuzzy_matches.append(fuzzy_match_or_error.release_value());
                }

                on_test_complete();
            };
        });
    };

    view.load_from_browser_ui(url);
}

static void run_test(TestWebView& view, TestRunContext& context, size_t test_index, Application& app, TestRunCapture& test_run_capture)
{
    s_current_test_index_by_view.set(&view, test_index);

    auto& test = context.tests[test_index];
    test_run_capture.begin_test_output_capture(view, test);
    auto timeout_in_milliseconds = app.per_test_timeout_in_seconds * 1000;

    test.timeout_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(timeout_in_milliseconds), [&view, &context, test_index]() {
        auto& test = context.tests[test_index];
        if (!test.did_start_test)
            dbgln("Timeout during pre-navigation for {}, WebContent process may be unresponsive", test.relative_path);

        view.on_test_complete({ test_index, TestResult::Timeout });
    });
    test.timeout_timer->start();

    view.on_set_test_timeout = [&context, test_index](double milliseconds) {
        auto& test = context.tests[test_index];
        if (milliseconds <= 0)
            return;
        test.timeout_timer->restart(AK::Duration::from_milliseconds(AK::clamp_to<int>(milliseconds)));
    };

    // Clear the current document.
    auto promise = Core::Promise<Empty>::construct();

    view.on_load_finish = [promise](auto const& url) {
        if (!url.equals(URL::about_blank()))
            return;

        Core::deferred_invoke([promise]() {
            promise->resolve({});
        });
    };

    view.on_test_finish = {};

    promise->when_resolved([&view, test_index, &app, &context](auto) {
        view.reset_state_for_next_test()->when_resolved([&view, test_index, &app, &context](auto) {
            auto& test = context.tests[test_index];
            test.did_start_test = true;

            view.set_frame_rate_capped(s_frame_rate_capped.contains_slow(test.input_path));

            auto real_path = MUST(FileSystem::real_path(test.input_path));
            auto headers_path = ByteString::formatted("{}.headers", real_path);

            Optional<URL::URL> url;
            auto is_loaded_from_insecure_origin = s_loaded_from_insecure_origin.contains_slow(test.input_path);
            auto is_loaded_over_https = s_loaded_from_https_server.contains_slow(test.input_path);
            if (FileSystem::exists(headers_path) || is_loaded_from_insecure_origin || is_loaded_over_https || s_loaded_from_http_server.contains_slow(test.input_path)) {
                // Some tests need to be served via the echo server so, for example, HTTP headers from .headers
                // files are sent, or so that the resulting HTML document has a HTTP based origin (e.g for testing
                // cookies), or one that is not potentially trustworthy.
                auto const& options = Application::web_content_options();
                auto echo_server_port = is_loaded_over_https ? options.https_echo_server_port : options.echo_server_port;
                VERIFY(echo_server_port.has_value());
                auto relative_path = LexicalPath::relative_path(real_path, app.test_root_path);
                VERIFY(relative_path.has_value());
                auto hostname = unique_hostname_within(is_loaded_from_insecure_origin ? "test"sv : "localhost"sv, "test-web"sv);
                url = URL::Parser::basic_parse(ByteString::formatted("{}://{}:{}/static/{}", is_loaded_over_https ? "https"sv : "http"sv, hostname, echo_server_port.value(), relative_path.value())).release_value();
            } else {
                url = URL::create_with_file_scheme(real_path).release_value();
            }

            // Append variant query string if present (variant is "?foo=bar"). Parsing it against the URL
            // percent-encodes it, as it is in the URL that the test's request fetches.
            if (test.variant.has_value())
                url = URL::Parser::basic_parse(*test.variant, *url).release_value();

            switch (test.mode) {
            case TestMode::Crash:
            case TestMode::Text:
            case TestMode::Accessibility:
            case TestMode::Layout:
                run_dump_test(view, context, test, *url);
                return;
            case TestMode::Ref:
                run_ref_test(view, context, test, *url);
                return;
            case TestMode::Screenshot:
                run_screenshot_test(view, context, test, *url);
                return;
            }

            VERIFY_NOT_REACHED();
        });
    });

    view.load_from_browser_ui(URL::about_blank());
}

// The directory of the files on disk that test-web picks and drops, which it removes once the tests have run. Its name
// is random, so that no other user can make it first in a shared temporary directory, and only this user may enter it.
// Each file is in a directory of its own, since names repeat and views run in parallel.
static LexicalPath const& files_on_disk_directory()
{
    static LexicalPath const directory = [] {
        auto directory = LexicalPath::join(Core::StandardPaths::tempfile_directory(), ByteString::formatted("ladybird-test-web-{:016x}", get_random<u64>()));
        MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes, 0700));
        return directory;
    }();
    return directory;
}

// The files that test-web picks or drops for a page, chosen by extension.
struct TestFiles {
    // Changes the files that change once the page has them, which it then cannot read: one is appended to, and the
    // other is rewritten in place, at the same length and with another modification time.
    void change_files_handed_over() const
    {
        if (file_to_change.has_value()) {
            auto file = MUST(Core::File::open(*file_to_change, Core::File::OpenMode::Write | Core::File::OpenMode::Append));
            MUST(file->write_until_depleted(" and after it"sv.bytes()));
        }
        if (file_to_rewrite.has_value()) {
            auto file = MUST(Core::File::open(*file_to_rewrite, Core::File::OpenMode::ReadWrite));
            MUST(file->write_until_depleted("Contents after the rewrite!"sv.bytes()));
            file->close();
            MUST(FileSystem::set_modification_time(*file_to_rewrite, UnixDateTime::from_seconds_since_epoch(1'000'000'000)));
        }
    }

    Vector<Web::HTML::SelectedFile> files;
    Optional<ByteString> file_to_change;
    Optional<ByteString> file_to_rewrite;
    Optional<ByteString> file_to_rewrite_on_request;
};

// The large file that each view picked last, which a picker that accepts ".rewrite" rewrites while the page reads it.
static HashMap<WebView::ViewImplementation const*, ByteString> s_file_to_rewrite_on_request_by_view;

// Rewrites the file in place, at the same length and with another modification time, so that its bytes from before and
// after the rewrite differ.
static void rewrite_file_in_place(ByteString const& path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::ReadWrite));
    auto size = MUST(file->size());
    auto contents = MUST(ByteBuffer::create_uninitialized(size));
    for (size_t i = 0; i < contents.size(); ++i)
        contents[i] = static_cast<u8>(i % 241);
    MUST(file->write_until_depleted(contents));
    file->close();
    MUST(FileSystem::set_modification_time(path, UnixDateTime::from_seconds_since_epoch(1'000'000'000)));
}

static TestFiles create_test_files(Vector<String> const& extensions, Web::HTML::AllowMultipleFiles allow_multiple_files)
{
    auto wants = [&](StringView extension) {
        return any_of(extensions, [&](auto const& wanted) { return wanted == extension; });
    };

    TestFiles test_files;
    auto& files = test_files.files;

    if (wants("txt"sv)) {
        files.empend("file1.txt"_utf16, MUST(ByteBuffer::copy("Contents for file1"sv.bytes())));

        if (allow_multiple_files == Web::HTML::AllowMultipleFiles::Yes) {
            files.empend("file2.txt"_utf16, MUST(ByteBuffer::copy("Contents for file2"sv.bytes())));
            files.empend("file3.txt"_utf16, MUST(ByteBuffer::copy("Contents for file3"sv.bytes())));
            files.empend("file4.txt"_utf16, MUST(ByteBuffer::copy("Contents for file4"sv.bytes())));
        }
    }

    if (wants("cpp"sv)) {
        files.empend("file1.cpp"_utf16, MUST(ByteBuffer::copy("int main() {{ return 1; }}"sv.bytes())));

        if (allow_multiple_files == Web::HTML::AllowMultipleFiles::Yes) {
            files.empend("file2.cpp"_utf16, MUST(ByteBuffer::copy("int main() {{ return 2; }}"sv.bytes())));
        }
    }

    if (wants("svg"sv))
        files.empend("icon.svg"_utf16, MUST(ByteBuffer::copy(R"(<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="green"/></svg>)"sv.bytes())));

    auto add_file_on_disk = [&](StringView name, ReadonlyBytes contents, Optional<UnixDateTime> modification_time = {}, Optional<u64> size = {}) {
        static size_t file_count = 0;
        auto directory = LexicalPath::join(files_on_disk_directory().string(), ByteString::number(++file_count));
        MUST(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes));
        auto path = LexicalPath::join(directory.string(), name).string();

        auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::MustBeNew));
        MUST(file->write_until_depleted(contents));
        if (size.has_value())
            MUST(file->truncate(*size));
        file->close();
        if (modification_time.has_value())
            MUST(FileSystem::set_modification_time(path, *modification_time));

        files.append(MUST(WebView::create_selected_file(path)));
        return path;
    };

    // A file on disk, for its modification time.
    if (wants("bin"sv))
        add_file_on_disk("old.bin"sv, "\x81\x00\x44\xfe"sv.bytes(), UnixDateTime::from_milliseconds_since_epoch(1443210987123));
    // A file on disk, which the page reads only as it reads the File.
    if (wants("ondisk"sv))
        add_file_on_disk("on-disk.ondisk"sv, "Contents of a file on disk"sv.bytes());
    if (wants("changed"sv))
        test_files.file_to_change = add_file_on_disk("changed.changed"sv, "Contents before the change"sv.bytes());
    if (wants("touched"sv))
        test_files.file_to_rewrite = add_file_on_disk("touched.touched"sv, "Contents before the rewrite"sv.bytes());
    // A file on disk of a few megabytes, each byte its offset modulo 251, which a stream reads in several chunks.
    if (wants("chunked"sv)) {
        auto contents = MUST(ByteBuffer::create_uninitialized(2 * MiB + 1029));
        for (size_t i = 0; i < contents.size(); ++i)
            contents[i] = static_cast<u8>(i % 251);
        test_files.file_to_rewrite_on_request = add_file_on_disk("large.chunked"sv, contents);
    }
    // A file on disk of zeros only, too large for a copy of it to go in one message to another process. It takes no
    // room on a disk that can leave a file's zeros out.
    if (wants("huge"sv))
        add_file_on_disk("huge.huge"sv, {}, {}, 4 * GiB + 1);
    // A PNG on disk, 3 by 2 pixels.
    if (wants("png"sv))
        add_file_on_disk("image.png"sv, "\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x03\x00\x00\x00\x02\x08\x06\x00\x00\x00\x9d\x74\x66\x1a\x00\x00\x00\x10\x49\x44\x41\x54\x78\xda\x63\x60\x68\x60\xf8\x0f\xc7\xc8\x1c\x00\x6d\x55\x08\xfb\xe7\xba\xaf\x4e\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82"sv.bytes());

    return test_files;
}

static void set_ui_callbacks_for_tests(TestWebView& view, TestRunContext& context, TestRunCapture& test_run_capture)
{
    view.on_request_file_picker = [&](auto const& accepted_file_types, auto allow_multiple_files) {
        // Files of the types that the input accepts, and some text files if it accepts any.
        Vector<String> extensions;
        if (accepted_file_types.filters.is_empty())
            extensions.append("txt"_string);
        for (auto const& filter : accepted_file_types.filters) {
            filter.visit(
                [](Web::HTML::FileFilter::FileType) { },
                [&](Web::HTML::FileFilter::MimeType const& mime_type) {
                    if (mime_type.value == "text/plain"sv)
                        extensions.append("txt"_string);
                    if (mime_type.value == "image/svg+xml"sv)
                        extensions.append("svg"_string);
                },
                [&](Web::HTML::FileFilter::Extension const& extension) {
                    extensions.append(extension.value.to_utf8());
                });
        }

        // NB: A picker that accepts ".rewrite" picks nothing, and rewrites the large file the view picked last, which
        //     the page reads on either side of it.
        if (extensions.contains_slow("rewrite"sv)) {
            if (auto path = s_file_to_rewrite_on_request_by_view.take(&view); path.has_value())
                rewrite_file_in_place(*path);
        }

        auto test_files = create_test_files(extensions, allow_multiple_files);
        if (test_files.file_to_rewrite_on_request.has_value())
            s_file_to_rewrite_on_request_by_view.set(&view, *test_files.file_to_rewrite_on_request);
        view.file_picker_closed(move(test_files.files));
        test_files.change_files_handed_over();
    };

    view.on_request_file_drop_for_testing = [&](Web::DevicePixelPoint position, Vector<String> const& extensions) {
        // As the UI process sends a drop from outside the page: the files come with the start of the drag, and the drop
        // follows a move.
        auto test_files = create_test_files(extensions, Web::HTML::AllowMultipleFiles::Yes);
        for (auto type : { Web::DragEvent::Type::DragStart, Web::DragEvent::Type::DragMove, Web::DragEvent::Type::Drop }) {
            Web::DragEvent event {};
            event.type = type;
            event.position = position;
            event.screen_position = position;
            event.button = Web::UIEvents::MouseButton::Primary;
            event.buttons = Web::UIEvents::MouseButton::Primary;
            if (type == Web::DragEvent::Type::DragStart)
                event.files = move(test_files.files);
            view.enqueue_input_event(move(event));
        }

        // NB: Each event is sent to the page as it is queued, which grants the files first, so they change after they are
        //     granted. The page reads the start of each to sniff its type as it handles the drag's start, which asks the
        //     UI process for the file and so waits for this to return; it then finds that the changed files changed.
        test_files.change_files_handed_over();
    };

    view.on_request_color_picker = [&](auto) {
        view.color_picker_update(Color(255, 0, 0), Web::HTML::ColorPickerUpdateState::Update);
        view.color_picker_update({}, Web::HTML::ColorPickerUpdateState::Closed);
    };

    view.on_request_alert = [&](auto const&) {
        // For tests, just close the alert right away to unblock JS execution.
        view.alert_closed();
    };

    view.on_web_content_crashed = [&view, &context, &test_run_capture](auto crash_reason) {
        test_run_capture.write_test_output(view);

        if (auto index = s_current_test_index_by_view.get(&view); index.has_value()) {
            using enum WebView::ViewImplementation::WebContentCrashReason;
            auto expected_outcome = context.tests[*index].expected_outcome;
            auto result = (expected_outcome == ExpectedOutcome::WebContentTermination && crash_reason == RejectedIPC)
                    || (expected_outcome == ExpectedOutcome::WebContentCrash && crash_reason == ProcessCrash)
                ? TestResult::Pass
                : TestResult::Crashed;
            view.on_test_complete({ *index, result });
        }
    };

    view.on_web_content_process_change_for_cross_site_navigation = [&view, &test_run_capture]() {
        test_run_capture.rebind_test_output_capture(view);
    };
}

static bool test_run_was_stopped()
{
    return s_all_tests_complete && s_all_tests_complete->is_rejected();
}

static ErrorOr<int> run_tests(Core::AnonymousBuffer const& theme, Web::DevicePixelSize window_size)
{
    auto& app = Application::the();
    auto& display = Display::the();

    TRY(load_test_config(app.test_root_path));
    TRY(skip_ui_process_session_history_tests_unless_enabled(app));
    TRY(skip_aia_tests_on_apple(app));

    Vector<Test> tests;

    // Parse explicit variants from filters (e.g., "test.html?variant=foo")
    HashMap<ByteString, String> explicit_variants;
    for (auto& glob : app.test_globs) {
        if (auto query_pos = glob.find('?'); query_pos.has_value()) {
            auto base_glob = glob.substring(0, query_pos.value());
            auto variant = MUST(String::from_utf8(glob.substring_view(query_pos.value())));
            explicit_variants.set(ByteString::formatted("*{}*", base_glob), variant);
            glob = ByteString::formatted("*{}*", base_glob);
        } else {
            glob = ByteString::formatted("*{}*", glob);
        }
    }
    if (app.test_globs.is_empty())
        app.test_globs.append("*"sv);

    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Accessibility", app.test_root_path), "."sv, TestMode::Accessibility));
    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Layout", app.test_root_path), "."sv, TestMode::Layout));
    TRY(collect_dump_tests(app, tests, ByteString::formatted("{}/Text", app.test_root_path), "."sv, TestMode::Text));
    TRY(collect_ref_tests(app, tests, ByteString::formatted("{}/Ref", app.test_root_path), "."sv));
    TRY(collect_crash_tests(app, tests, ByteString::formatted("{}/Crash", app.test_root_path), "."sv));
    TRY(collect_screenshot_tests(app, tests, ByteString::formatted("{}/Screenshot", app.test_root_path), "."sv));

    tests.remove_all_matching([&](auto const& test) {
        static constexpr Array support_file_patterns {
            "*/wpt-import/*/support/*"sv,
            "*/wpt-import/*/resources/*"sv,
            "*/wpt-import/resources/*"sv,
            "*/wpt-import/common/*"sv,
            "*/wpt-import/images/*"sv,
        };
        auto const test_input_path = test.input_path.replace("\\"sv, "/"sv);
        bool is_support_file = any_of(support_file_patterns, [&](auto pattern) { return test_input_path.matches(pattern); });
        bool match_glob = any_of(app.test_globs, [&](auto const& glob) { return test.relative_path.matches(glob, CaseSensitivity::CaseSensitive); });
        return is_support_file || !match_glob;
    });

    // Apply explicit variants from filters
    for (auto& test : tests) {
        for (auto const& [glob, variant] : explicit_variants) {
            if (test.relative_path.matches(glob, CaseSensitivity::CaseSensitive)) {
                apply_variant_to_test(test, variant);
                break;
            }
        }
    }

    TRY(expand_tests_with_static_variants(tests, s_skipped_tests));

    if (app.shuffle)
        shuffle(tests);

    if (app.test_dry_run) {
        tests.remove_all_matching([](auto const& test) { return s_skipped_tests.contains_slow(test.input_path); });

        outln("Found {} tests...", tests.size());

        for (auto const& [i, test] : enumerate(tests))
            outln("{}/{}: {}", i + 1, tests.size(), test.relative_path);

        return 0;
    }

    if (tests.is_empty()) {
        if (app.test_globs.is_empty())
            return Error::from_string_literal("No tests found");
        return Error::from_string_literal("No tests found matching filter");
    }

    if (app.repeat_count > 1) {
        auto base_tests = move(tests);
        tests.ensure_capacity(base_tests.size() * app.repeat_count);

        for (size_t run_index = 1; run_index <= app.repeat_count; ++run_index) {
            for (auto const& base_test : base_tests) {
                Test test = base_test;
                test.run_index = run_index;
                test.total_runs = app.repeat_count;
                test.safe_relative_path = ByteString::formatted("run-{}/{}", run_index, test.safe_relative_path);
                tests.append(move(test));
            }
        }
    }
    size_t total_tests = tests.size();
    auto concurrency = min(app.test_concurrency, total_tests);
    InitialLoadTracker initial_load_tracker { concurrency };
    Vector<NonnullOwnPtr<TestWebView>> views;
    views.ensure_capacity(concurrency);

    TestRunCapture test_run_capture;

    for (size_t i = 0; i < concurrency; ++i) {
        auto view = TestWebView::create(theme, window_size);
        view->on_load_finish = [&, i](auto const&) { initial_load_tracker.mark_ready(i); };
        // A process that crashes during the initial load never finishes it. The view is ready for its next navigation
        // though, and the first test's about:blank load runs with the test's timeout armed.
        view->on_web_content_crashed = [&, i](auto) {
            warnln("test-web: WebContent crashed during the initial about:blank load");
            initial_load_tracker.mark_ready(i);
        };

        views.unchecked_append(move(view));
    }

    // We need to wait for the initial about:blank load to complete before starting the tests, otherwise we may load the
    // test URL before the about:blank load completes. WebContent currently cannot handle this, and will drop the test URL.
    // Nothing else bounds this wait, so it gets the per-test timeout.
    bool initial_load_timed_out = false;
    auto initial_load_timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(app.per_test_timeout_in_seconds), [&] {
        initial_load_timed_out = true;
    });
    initial_load_timer->start();
    Core::EventLoop::current().spin_until([&]() {
        return initial_load_tracker.all_ready() || initial_load_timed_out;
    });
    initial_load_timer->stop();
    if (!initial_load_tracker.all_ready()) {
        warnln("test-web: {} of {} views did not finish their initial about:blank load within {} seconds", concurrency - initial_load_tracker.ready_count(), concurrency, app.per_test_timeout_in_seconds);
        return Error::from_string_literal("Timed out waiting for the initial about:blank loads");
    }
    TRY(app.wait_for_test_extensions());

    // Initialize view display states (used for idle tracking even when not on TTY)
    s_view_display_states.resize(concurrency);
    for (auto [i, view] : enumerate(views)) {
        s_view_display_states[i].pid = view->web_content_pid();
        s_view_display_states[i].active = false;
        s_view_index_by_view.set(view.ptr(), i);
    }

    auto tests_remaining = tests.size();
    TestRunContext context { tests, tests_remaining, total_tests };
    s_run_context = &context;
    ScopeGuard clear_run_context = [&] { s_run_context = nullptr; };

    display.begin_run();
    ScopeGuard clear_live_display = [&] { display.clear_live_display(); };

    // Initialize per-view functions (for waking idle views)
    s_view_run_next_test.resize_and_keep_capacity(concurrency);

    s_all_tests_complete = Core::Promise<Empty>::construct();
    auto current_test = 0uz;

    Vector<TestCompletion> non_passing_tests;
    bool fail_fast_triggered = false;

    // If the Compositor dies, it takes the rendering pipeline of every in-flight test with it. So, fail all those as
    // Crashed, not Pass. WebView::Application restarts the Compositor afterwards, so subsequent tests still run.
    app.on_compositor_process_death = [&]() {
        warnln("test-web: Compositor process died; failing all in-flight tests as crashed");
        for (auto& view : views) {
            if (auto index = s_current_test_index_by_view.get(view.ptr()); index.has_value()) {
                test_run_capture.write_test_output(*view);
                view->on_test_complete({ *index, TestResult::Crashed });
            }
        }
    };
    ScopeGuard clear_compositor_death_hook = [&] { app.on_compositor_process_death = {}; };

    for (auto [view_id, view] : enumerate(views)) {
        set_ui_callbacks_for_tests(*view, context, test_run_capture);
        view->clear_content_blockers();

        auto cleanup_test = [&, view = view.ptr()](size_t test_index, TestResult test_result) {
            view->on_load_finish = {};
            view->on_test_finish = {};
            view->on_reference_test_metadata = {};
            view->on_set_test_timeout = {};

            // Disconnect child crash handlers so old child crashes don't affect the next test
            view->disconnect_child_crash_handlers();
            view->close_child_web_views();

            // A test's ignored and learned words live in this process, so they outlive a crashed WebContent.
            view->reset_spell_checking();
            view->reset_service_workers();

            // A test's virtual authenticators live in this process too.
            view->reset_virtual_authenticators();

            // Don't try to reset state if WebContent crashed - it's gone
            if (test_result != TestResult::Crashed) {
                view->clear_content_blockers();
                view->reset_zoom();
                view->reset_force_dark();
                view->reset_line_box_borders();
                view->reset_user_style();
                // A test can make the page report DOM mutations, as DevTools has it do, which would outlive the test.
                view->set_listen_for_dom_mutations(false);
                view->reset_geolocation_emulated_position();
                view->reset_permissions();
                view->reset_notifications();
                view->reset_viewport_size(window_size);
            }

            // The system visibility state lives in this view's traversable, and a test that hid the page only puts it
            // back from signalTestIsDone(). A test that times out or crashes while hidden would otherwise hand the
            // hidden state to every test that follows in this view, a respawned WebContent included.
            view->set_system_visibility_state(Web::HTML::VisibilityState::Visible);

            auto& test = tests[test_index];
            if (test.timeout_timer) {
                test.timeout_timer->stop();
                test.timeout_timer.clear();
            }

            s_current_test_index_by_view.remove(view);
        };

        // run_next_test handles: reset promise, attach callback, pick test, run test
        auto run_next_test = [&, view = view.ptr(), cleanup_test, view_id]() {
            if (test_run_was_stopped()) {
                if (view_id < s_view_display_states.size())
                    s_view_display_states[view_id].active = false;
                return;
            }

            // Check without incrementing first - only consume an index if we have a test
            if (current_test >= tests.size()) {
                // Mark this view as idle (for variant wake-up tracking)
                if (view_id < s_view_display_states.size())
                    s_view_display_states[view_id].active = false;
                return;
            }
            auto index = current_test++;

            auto& test = tests[index];
            test.start_time = UnixDateTime::now();
            test.index = index;

            // Mark this view as active (for variant wake-up tracking)
            display.on_test_started(view_id, test, view->web_content_pid());
            try_write_harness_status(ByteString::formatted("running {}", test.relative_path));

            // Reset promise and attach completion callback
            view->reset_test_promise();
            view->test_promise().when_resolved([&tests, &tests_remaining, &non_passing_tests, &app, view, cleanup_test, view_id, &test_run_capture, &fail_fast_triggered](auto result) {
                cleanup_test(result.test_index, result.result);

                auto& test = tests[result.test_index];

                // Clear screenshots to free memory
                test.actual_screenshot.clear();
                test.expectation_screenshot.clear();

                test.end_time = UnixDateTime::now();

                // Write captured std logs to results directory.
                // NOTE: On crashes, we already flushed it in on_web_content_crashed.
                if (result.result != TestResult::Crashed && test.expected_outcome == ExpectedOutcome::Normal)
                    test_run_capture.write_test_output(*view);

                bool const is_non_passing_result = result.result != TestResult::Pass;
                bool const should_trigger_fail_fast = result.result == TestResult::Fail || result.result == TestResult::Timeout || result.result == TestResult::Crashed;

                if (is_non_passing_result)
                    non_passing_tests.append(result);

                Display::the().on_test_finished(view_id, test, result.result);
                try_write_harness_status(ByteString::formatted("finished {}: {}", test.relative_path, test_result_to_string(result.result)));

                if (app.fail_fast && !fail_fast_triggered && should_trigger_fail_fast) {
                    fail_fast_triggered = true;
                    auto const pid = view->web_content_pid();
                    Display::the().on_fail_fast(test, result.result, pid);
                    try_write_harness_status(ByteString::formatted("fail-fast after {}: {}", test.relative_path, test_result_to_string(result.result)));

                    if (s_all_tests_complete)
                        s_all_tests_complete->reject(Error::from_string_literal("Fail-fast"));
                    Core::EventLoop::current().quit(1);

                    if (result.result == TestResult::Timeout)
                        maybe_attach_on_fail_fast_timeout(pid);

                    return;
                }

                if (--tests_remaining == 0) {
                    s_all_tests_complete->resolve({});
                } else {
                    // Use deferred_invoke to avoid destroying callback while inside it
                    Core::deferred_invoke([view_id]() {
                        // Wake any idle views to help with remaining tests
                        for (size_t i = 0; i < s_view_run_next_test.size(); ++i) {
                            if (i < s_view_display_states.size() && !s_view_display_states[i].active && s_view_run_next_test[i])
                                s_view_run_next_test[i]();
                        }
                        // Run next test for this view
                        s_view_run_next_test[view_id]();
                    });
                }
            });

            Core::deferred_invoke([&, index]() mutable {
                if (test_run_was_stopped())
                    return;
                if (s_skipped_tests.contains_slow(tests[index].input_path))
                    view->on_test_complete({ index, TestResult::Skipped });
                else
                    run_test(*view, context, index, app, test_run_capture);
            });
        };

        // Store in static vector for access by variant expansion wake-up
        s_view_run_next_test[view_id] = move(run_next_test);

        Core::deferred_invoke([view_id]() {
            s_view_run_next_test[view_id]();
        });
    }

    auto result_or_rejection
        = s_all_tests_complete->await();
    display.clear_live_display();

    bool const test_run_stopped_early = result_or_rejection.is_error() || tests_remaining > 0;
    if (result_or_rejection.is_error()) {
        auto reason = ByteString::formatted("test run stopped early: {}", result_or_rejection.error());
        log_active_test_views(reason);
        try_write_harness_status(reason);
    } else if (tests_remaining > 0) {
        auto reason = ByteString::formatted("event loop stopped with {} unfinished tests", tests_remaining);
        log_active_test_views(reason);
        try_write_harness_status(reason);
    } else {
        try_write_harness_status("completed"sv);
    }

    display.print_run_complete(tests, non_passing_tests, tests_remaining);

    if (app.dump_gc_graph) {
        for (auto& view : views) {
            if (auto path = view->dump_gc_graph(); path.is_error()) {
                warnln("Failed to dump GC graph: {}", path.error());
            } else {
                outln("GC graph dumped to {}", path.value());
                auto source_root = LexicalPath(app.test_root_path).parent().parent().string();
                outln("GC graph explorer: file://{}/Meta/gc-heap-explorer.html?script=file://{}", source_root, path.value());
            }
        }
    }
    bool has_helper_output = test_run_capture.write_helper_process_output();

    // Generate result files (JSON data and HTML index)
    if (app.quiet || app.verbosity < Application::VERBOSITY_LEVEL_LOG_TEST_OUTPUT || !non_passing_tests.is_empty() || has_helper_output || test_run_stopped_early) {
        if (auto result = generate_result_files(tests, non_passing_tests); result.is_error())
            warnln("Failed to generate result files: {}", result.error());
        else
            outln("Results: file://{}/index.html", app.results_directory);
    }

    auto crashed_worker_count = test_run_capture.crashed_worker_count();
    if (crashed_worker_count > 0)
        warnln("test-web: {} worker(s) crashed, see the helper process logs", crashed_worker_count);

    return display.fail_count + display.timeout_count + display.crashed_count + tests_remaining + crashed_worker_count;
}

static void handle_signal(int signal)
{
    // Quit our event loop. This makes `::exec()` return as soon as possible, and signals to WebView::Application that
    // we should no longer automatically restart processes in `::process_did_exit()`.
    Core::EventLoop::current().quit(0);

    StringView signal_name = "signal received"sv;
    if (signal == SIGINT)
        signal_name = "SIGINT received"sv;
    else if (signal == SIGTERM)
        signal_name = "SIGTERM received"sv;

    if (signal == SIGINT || signal == SIGTERM)
        log_active_test_views(signal_name);
    else
        log_active_test_views(ByteString::formatted("signal {} received", signal));
    try_write_harness_status(signal_name);

    // Stop running tests
    if (signal == SIGINT)
        s_all_tests_complete->reject(Error::from_string_view("SIGINT received"sv));
    else if (signal == SIGTERM)
        s_all_tests_complete->reject(Error::from_string_view("SIGTERM received"sv));
    else
        s_all_tests_complete->reject(Error::from_string_literal("Unexpected signal received"));
}

}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if defined(LADYBIRD_BINARY_PATH)
    auto app = TRY(TestWeb::Application::create(arguments, LADYBIRD_BINARY_PATH));
#else
    auto app = TRY(TestWeb::Application::create(arguments, OptionalNone {}));
#endif
    app->invocation_command_line = MUST(String::join(' ', arguments.strings));

    if (app->repeat_count > 1 && app->rebaseline) {
        warnln("Error: --repeat cannot be used together with --rebaseline.");
        warnln("Run once with --rebaseline, or drop --rebaseline when repeating.");
        return 1;
    }

    if (app->test_root_path.is_empty()) {
        warnln("Error: --test-path must be passed to specify the location of the tests.");
        return 1;
    }

    Core::EventLoop::register_signal(SIGINT, TestWeb::handle_signal);
    Core::EventLoop::register_signal(SIGTERM, TestWeb::handle_signal);

    auto theme_path = LexicalPath::join(WebView::s_ladybird_resource_root, "themes"sv, "Default.ini"sv);
    auto theme = TRY(Gfx::load_system_theme(theme_path.string()));

    auto const& browser_options = TestWeb::Application::browser_options();
    Web::DevicePixelSize window_size { browser_options.window_width, browser_options.window_height };

    app->test_root_path = LexicalPath::absolute_path(TRY(FileSystem::current_working_directory()), app->test_root_path);

    app->results_directory = LexicalPath::absolute_path(TRY(FileSystem::current_working_directory()), app->results_directory);
    TRY(Core::Directory::create(app->results_directory, Core::Directory::CreateDirectories::Yes));

    TRY(app->launch_test_fixtures());
    TRY(app->load_test_extensions());
    TRY(app->create_service_worker_store());

    auto result = TestWeb::run_tests(theme, window_size);
    (void)FileSystem::remove(TestWeb::files_on_disk_directory().string(), FileSystem::RecursionMode::Allowed);
    return result;
}
