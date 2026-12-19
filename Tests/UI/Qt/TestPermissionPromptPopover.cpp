/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/BrowserVersion.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <UI/Qt/PermissionPromptPopover.h>

#include <QApplication>
#include <QComboBox>
#include <QElapsedTimer>
#include <QKeyEvent>
#include <QLabel>
#include <QPointer>
#include <QPushButton>

using Ladybird::PermissionPromptPopover;
using Ladybird::PermissionPromptQueue;
using Web::Permissions::PermissionName;
using Web::Permissions::PromptOutcome;

static WebView::PermissionPromptRequest request_for(StringView url, PermissionName name = PermissionName::Geolocation, bool show_os_hint = false)
{
    auto parsed_url = URL::Parser::basic_parse(url);
    VERIFY(parsed_url.has_value());
    return { name, parsed_url->origin(), parsed_url->scheme() == "file"sv, show_os_hint };
}

static WebView::PermissionPromptRequest notice_for(StringView url)
{
    auto request = request_for(url, PermissionName::Microphone);
    request.kind = WebView::PermissionPromptKind::SystemDeniedNotice;
    return request;
}

template<typename T>
static T& child(QWidget& parent, char const* name)
{
    auto* widget = parent.findChild<T*>(QString::fromLatin1(name));
    VERIFY(widget);
    return *widget;
}

// A popover fades out before it hides, so what follows from hiding one arrives a moment later.
static void wait_until(Function<bool()> condition)
{
    QElapsedTimer timer;
    timer.start();
    while (!condition() && timer.elapsed() < 2000)
        QApplication::processEvents(QEventLoop::AllEvents, 10);
}

static void let_time_pass()
{
    QElapsedTimer timer;
    timer.start();
    while (timer.elapsed() < 250)
        QApplication::processEvents(QEventLoop::AllEvents, 10);
}

struct Recorder {
    Vector<PromptOutcome> outcomes;

    void attach(PermissionPromptPopover& popover)
    {
        popover.on_outcome = [this](PromptOutcome outcome) { outcomes.append(outcome); };
    }
};

TEST_CASE(buttons_map_to_outcomes)
{
    struct Case {
        char const* button;
        PromptOutcome outcome;
    };
    for (auto [button, outcome] : { Case { "LadybirdPermissionPromptAllowAlways", PromptOutcome::AllowAlways }, Case { "LadybirdPermissionPromptAllowOnce", PromptOutcome::AllowOnce }, Case { "LadybirdPermissionPromptBlock", PromptOutcome::Block } }) {
        PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
        Recorder recorder;
        recorder.attach(popover);
        popover.show();
        child<QPushButton>(popover, button).click();
        VERIFY(recorder.outcomes.size() == 1);
        EXPECT(recorder.outcomes[0] == outcome);
        wait_until([&] { return !popover.isVisible(); });
        EXPECT(!popover.isVisible());
    }
}

static WebView::PermissionPromptRequest camera_request_with_two_cameras()
{
    auto request = request_for("https://talk.example.org/"sv, PermissionName::Camera);
    request.devices.append({ "one", "The first camera"_string, false });
    request.devices.append({ "two", "The second camera"_string, true });
    return request;
}

TEST_CASE(a_prompt_without_devices_has_no_picker)
{
    PermissionPromptPopover popover(nullptr, request_for("https://talk.example.org/"sv, PermissionName::Camera));
    EXPECT(!popover.findChild<QComboBox*>());
}

TEST_CASE(allowing_says_which_device_was_picked)
{
    {
        PermissionPromptPopover popover(nullptr, camera_request_with_two_cameras());
        Recorder recorder;
        recorder.attach(popover);
        Vector<ByteString> chosen;
        popover.on_device_chosen = [&](ByteString const& device_id) {
            // The choice is known before the answer is.
            EXPECT(recorder.outcomes.is_empty());
            chosen.append(device_id);
        };
        popover.show();
        auto& picker = child<QComboBox>(popover, "LadybirdPermissionPromptDevicePicker");
        EXPECT_EQ(picker.count(), 2);
        EXPECT_EQ(picker.currentIndex(), 1);
        child<QPushButton>(popover, "LadybirdPermissionPromptAllowOnce").click();
        EXPECT(recorder.outcomes == Vector { PromptOutcome::AllowOnce });
        EXPECT(chosen == Vector { ByteString { "two" } });
    }
    {
        PermissionPromptPopover popover(nullptr, camera_request_with_two_cameras());
        Vector<ByteString> chosen;
        popover.on_device_chosen = [&](ByteString const& device_id) { chosen.append(device_id); };
        popover.show();
        child<QComboBox>(popover, "LadybirdPermissionPromptDevicePicker").setCurrentIndex(0);
        child<QPushButton>(popover, "LadybirdPermissionPromptAllowAlways").click();
        EXPECT(chosen == Vector { ByteString { "one" } });
    }
}

TEST_CASE(refusing_picks_no_device)
{
    PermissionPromptPopover popover(nullptr, camera_request_with_two_cameras());
    Recorder recorder;
    recorder.attach(popover);
    Vector<ByteString> chosen;
    popover.on_device_chosen = [&](ByteString const& device_id) { chosen.append(device_id); };
    popover.show();
    child<QPushButton>(popover, "LadybirdPermissionPromptBlock").click();
    EXPECT(recorder.outcomes == Vector { PromptOutcome::Block });
    EXPECT(chosen.is_empty());
}

TEST_CASE(escape_and_clicking_away_dismiss)
{
    {
        PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
        Recorder recorder;
        recorder.attach(popover);
        popover.show();
        QKeyEvent escape(QEvent::KeyPress, Qt::Key_Escape, Qt::NoModifier);
        QApplication::sendEvent(&popover, &escape);
        VERIFY(recorder.outcomes.size() == 1);
        EXPECT(recorder.outcomes[0] == PromptOutcome::Dismissed);
    }
    {
        // A popover closes when the user clicks outside it.
        PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
        Recorder recorder;
        recorder.attach(popover);
        popover.show();
        popover.hide();
        wait_until([&] { return !recorder.outcomes.is_empty(); });
        VERIFY(recorder.outcomes.size() == 1);
        EXPECT(recorder.outcomes[0] == PromptOutcome::Dismissed);
    }
}

TEST_CASE(an_answer_is_reported_once)
{
    PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
    Recorder recorder;
    recorder.attach(popover);
    popover.show();
    child<QPushButton>(popover, "LadybirdPermissionPromptBlock").click();
    popover.show();
    popover.hide();
    let_time_pass();
    EXPECT_EQ(recorder.outcomes.size(), 1u);
}

TEST_CASE(question_and_answers)
{
    PermissionPromptPopover site(nullptr, request_for("https://maps.example.com/"sv));
    EXPECT_EQ(child<QLabel>(site, "LadybirdPermissionPromptTitle").text(), QStringLiteral("maps.example.com wants to know your location"));

    PermissionPromptPopover port(nullptr, request_for("https://maps.example.com:8443/"sv, PermissionName::Microphone));
    EXPECT_EQ(child<QLabel>(port, "LadybirdPermissionPromptTitle").text(), QStringLiteral("maps.example.com:8443 wants to use your microphone"));

    PermissionPromptPopover mail(nullptr, request_for("https://mail.example.com/"sv, PermissionName::Notifications));
    EXPECT_EQ(child<QLabel>(mail, "LadybirdPermissionPromptTitle").text(), QStringLiteral("mail.example.com wants to send you notifications"));

    PermissionPromptPopover file(nullptr, request_for("file:///Users/someone/map.html"sv));
    EXPECT_EQ(child<QLabel>(file, "LadybirdPermissionPromptTitle").text(), QStringLiteral("This file wants to know your location"));

    EXPECT_EQ(child<QPushButton>(site, "LadybirdPermissionPromptAllowAlways").text(), QStringLiteral("Allow while visiting the site"));
    EXPECT_EQ(child<QPushButton>(site, "LadybirdPermissionPromptAllowOnce").text(), QStringLiteral("Allow this time"));
    EXPECT_EQ(child<QPushButton>(site, "LadybirdPermissionPromptBlock").text(), QStringLiteral("Never allow"));
}

TEST_CASE(notifications_prompt_has_two_answers)
{
    PermissionPromptPopover mail(nullptr, request_for("https://mail.example.com/"sv, PermissionName::Notifications));
    EXPECT_EQ(child<QPushButton>(mail, "LadybirdPermissionPromptAllowAlways").text(), QStringLiteral("Allow"));
    EXPECT_EQ(child<QPushButton>(mail, "LadybirdPermissionPromptBlock").text(), QStringLiteral("Never allow"));
    EXPECT(mail.findChild<QPushButton*>(QStringLiteral("LadybirdPermissionPromptAllowOnce")) == nullptr);

    Recorder recorder;
    recorder.attach(mail);
    child<QPushButton>(mail, "LadybirdPermissionPromptAllowAlways").click();
    EXPECT_EQ(recorder.outcomes.size(), 1u);
    EXPECT(recorder.outcomes[0] == PromptOutcome::AllowAlways);
}

TEST_CASE(hint_text_names_the_feature)
{
    PermissionPromptPopover location(nullptr, request_for("https://maps.example.com/"sv, PermissionName::Geolocation, true));
    EXPECT_EQ(child<QLabel>(location, "LadybirdPermissionPromptHint").text(), QStringLiteral("Your system will then ask you to let " BROWSER_NAME " know your location."));

    PermissionPromptPopover microphone(nullptr, request_for("https://talk.example.org/"sv, PermissionName::Microphone, true));
    EXPECT_EQ(child<QLabel>(microphone, "LadybirdPermissionPromptHint").text(), QStringLiteral("Your system will then ask you to let " BROWSER_NAME " use your microphone."));

    PermissionPromptPopover notifications(nullptr, request_for("https://mail.example.com/"sv, PermissionName::Notifications, true));
    EXPECT_EQ(child<QLabel>(notifications, "LadybirdPermissionPromptHint").text(), QStringLiteral("Your system will then ask you to let " BROWSER_NAME " send you notifications."));
}

TEST_CASE(hint_shows_only_when_requested)
{
    PermissionPromptPopover without_hint(nullptr, request_for("https://maps.example.com/"sv));
    EXPECT(child<QLabel>(without_hint, "LadybirdPermissionPromptHint").isHidden());

    PermissionPromptPopover with_hint(nullptr, request_for("https://maps.example.com/"sv, PermissionName::Geolocation, true));
    auto& hint = child<QLabel>(with_hint, "LadybirdPermissionPromptHint");
    EXPECT(!hint.isHidden());
    EXPECT_EQ(hint.text(), QStringLiteral("Your system will then ask you to let " BROWSER_NAME " know your location."));
}

TEST_CASE(suspending_hides_without_an_answer)
{
    PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
    Recorder recorder;
    recorder.attach(popover);
    popover.show();
    popover.suspend();
    wait_until([&] { return !popover.isVisible(); });
    EXPECT(!popover.isVisible());
    EXPECT(recorder.outcomes.is_empty());
    popover.resume();
    EXPECT(popover.isVisible());
    popover.ignore();
    VERIFY(recorder.outcomes.size() == 1);
    EXPECT(recorder.outcomes[0] == PromptOutcome::Ignored);
}

TEST_CASE(a_prompt_closed_as_its_window_goes_inactive_waits)
{
    PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
    Recorder recorder;
    recorder.attach(popover);
    popover.show();

    // Qt closes a popup as its window goes inactive, and says so afterwards, which is when the prompt is suspended.
    popover.close();
    popover.suspend();
    let_time_pass();
    EXPECT(recorder.outcomes.is_empty());

    popover.resume();
    EXPECT(popover.isVisible());
    child<QPushButton>(popover, "LadybirdPermissionPromptAllowOnce").click();
    EXPECT(recorder.outcomes == Vector { PromptOutcome::AllowOnce });
}

TEST_CASE(a_prompt_closed_for_another_window_waits)
{
    PermissionPromptPopover popover(nullptr, request_for("https://maps.example.com/"sv));
    Recorder recorder;
    recorder.attach(popover);
    popover.show();

    popover.close_for_other_window();
    EXPECT(!popover.isVisible());
    let_time_pass();
    EXPECT(recorder.outcomes.is_empty());

    popover.resume();
    EXPECT(popover.isVisible());
    child<QPushButton>(popover, "LadybirdPermissionPromptAllowOnce").click();
    EXPECT(recorder.outcomes == Vector { PromptOutcome::AllowOnce });
}

TEST_CASE(a_prompt_closed_for_another_window_comes_back_if_that_window_is_not_activated)
{
    QWidget window;
    window.show();
    window.activateWindow();
    wait_until([&] { return window.isActiveWindow(); });

    PermissionPromptPopover popover(&window, request_for("https://maps.example.com/"sv));
    Recorder recorder;
    recorder.attach(popover);
    popover.show();
    popover.close_for_other_window();
    EXPECT(!popover.isVisible());

    // The offscreen platform does not give the focus back to the window as a popup closes.
    window.activateWindow();
    wait_until([&] { return popover.isVisible(); });
    EXPECT(popover.isVisible());
    EXPECT(recorder.outcomes.is_empty());
    popover.ignore();
}

TEST_CASE(queued_requests_show_one_at_a_time)
{
    PermissionPromptQueue queue;
    Vector<PermissionPromptPopover*> shown;
    queue.create_popover = [&](WebView::PermissionPromptRequest const& request) {
        auto* popover = new PermissionPromptPopover(nullptr, request);
        shown.append(popover);
        return popover;
    };

    Vector<PromptOutcome> first_outcomes;
    Vector<PromptOutcome> second_outcomes;
    queue.enqueue(request_for("https://maps.example.com/"sv), [&](PromptOutcome outcome) { first_outcomes.append(outcome); });
    queue.enqueue(request_for("https://talk.example.org/"sv, PermissionName::Microphone), [&](PromptOutcome outcome) { second_outcomes.append(outcome); });
    VERIFY(shown.size() == 1);

    child<QPushButton>(*shown[0], "LadybirdPermissionPromptAllowOnce").click();
    EXPECT(first_outcomes == Vector { PromptOutcome::AllowOnce });
    VERIFY(shown.size() == 2);
    EXPECT_EQ(child<QLabel>(*shown[1], "LadybirdPermissionPromptTitle").text(), QStringLiteral("talk.example.org wants to use your microphone"));

    queue.ignore_all();
    EXPECT(second_outcomes == Vector { PromptOutcome::Ignored });
}

TEST_CASE(a_notice_tells_and_offers_the_setting)
{
    PermissionPromptPopover popover(nullptr, notice_for("https://talk.example.org/"sv));
    EXPECT_EQ(child<QLabel>(popover, "LadybirdPermissionPromptTitle").text(), QStringLiteral(BROWSER_NAME " can't use your microphone"));
    EXPECT_EQ(child<QLabel>(popover, "LadybirdPermissionPromptBody").text(), QStringLiteral("Your system's privacy settings don't let " BROWSER_NAME " use your microphone."));
    EXPECT(!popover.findChild<QPushButton*>(QStringLiteral("LadybirdPermissionPromptAllowAlways")));

    Recorder recorder;
    recorder.attach(popover);
    auto settings_opened = 0;
    popover.on_open_settings = [&] { ++settings_opened; };
    popover.show();
    child<QPushButton>(popover, "LadybirdPermissionPromptOpenSettings").click();
    EXPECT_EQ(settings_opened, 1);
    EXPECT(recorder.outcomes == Vector { PromptOutcome::Dismissed });
}

TEST_CASE(a_suspended_queue_shows_its_notice_once_resumed)
{
    PermissionPromptQueue queue;
    PermissionPromptPopover* popover = nullptr;
    auto times_shown = 0;
    queue.create_popover = [&](WebView::PermissionPromptRequest const& request) {
        popover = new PermissionPromptPopover(nullptr, request);
        popover->on_shown = [&] { ++times_shown; };
        return popover;
    };

    queue.suspend();
    queue.enqueue(notice_for("https://talk.example.org/"sv), [](PromptOutcome) { });
    VERIFY(popover);
    EXPECT(!popover->isVisible());
    EXPECT_EQ(times_shown, 0);

    queue.resume();
    EXPECT(popover->isVisible());
    EXPECT_EQ(times_shown, 1);
    queue.ignore_all();
}

TEST_CASE(cancelling_prompts_drops_the_current_and_queued_requests_silently)
{
    PermissionPromptQueue queue;
    Vector<QPointer<PermissionPromptPopover>> shown;
    queue.create_popover = [&](WebView::PermissionPromptRequest const& request) {
        auto* popover = new PermissionPromptPopover(nullptr, request);
        shown.append(popover);
        return popover;
    };

    Vector<PromptOutcome> outcomes;
    auto first = request_for("https://maps.example.com/"sv, PermissionName::Geolocation);
    auto second = request_for("https://maps.example.com/"sv, PermissionName::Microphone);
    queue.enqueue(first, [&](PromptOutcome outcome) { outcomes.append(outcome); });
    queue.enqueue(second, [&](PromptOutcome outcome) { outcomes.append(outcome); });
    VERIFY(shown.size() == 1);
    queue.cancel(second);
    EXPECT(queue.current() == shown[0]);
    queue.cancel(first);
    wait_until([&] { return !shown[0] || !shown[0]->isVisible(); });
    EXPECT(!shown[0] || !shown[0]->isVisible());
    EXPECT(!queue.current());
    EXPECT_EQ(shown.size(), 1u);

    // Ignoring any requests left in the queue would answer them.
    queue.ignore_all();
    EXPECT(outcomes.is_empty());
}
