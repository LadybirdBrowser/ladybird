/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/DisplaySourcePicker.h>

#include <QApplication>
#include <QElapsedTimer>
#include <QKeyEvent>
#include <QLabel>
#include <QListWidget>
#include <QPushButton>

using Ladybird::DisplaySource;
using Ladybird::DisplaySourcePicker;
using ScreenCapture::SurfaceKind;

static Vector<DisplaySource> two_screens_and_a_window()
{
    return {
        { SurfaceKind::Monitor, 0x10, "Built-in display (2560x1600)"_string },
        { SurfaceKind::Monitor, 0x20, "Screen 2 (1920x1080)"_string },
        { SurfaceKind::Window, 0x30, "Notes"_string },
    };
}

template<typename T>
static T& child(QWidget& parent, char const* name)
{
    auto* widget = parent.findChild<T*>(QString::fromLatin1(name));
    VERIFY(widget);
    return *widget;
}

static QListWidget& list_of(DisplaySourcePicker& picker)
{
    return child<QListWidget>(picker, "LadybirdDisplaySourcePickerList");
}

// A popover fades out before it hides, so what follows from hiding one arrives a moment later.
static void wait_until(Function<bool()> condition)
{
    QElapsedTimer timer;
    timer.start();
    while (!condition() && timer.elapsed() < 2000)
        QApplication::processEvents(QEventLoop::AllEvents, 10);
}

struct Recorder {
    Vector<Optional<WebView::DisplayCaptureChoice>> answers;

    void attach(DisplaySourcePicker& picker)
    {
        picker.on_answer = [this](Optional<WebView::DisplayCaptureChoice> choice) { answers.append(move(choice)); };
    }
};

TEST_CASE(sources_are_listed_under_the_heading_of_their_kind)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
    EXPECT_EQ(child<QLabel>(picker, "LadybirdDisplaySourcePickerTitle").text(), QStringLiteral("Choose what to share with talk.example.org"));

    auto& list = list_of(picker);
    VERIFY(list.count() == 5);
    EXPECT_EQ(list.item(0)->text(), QStringLiteral("Screens"));
    EXPECT_EQ(list.item(1)->text(), QStringLiteral("Built-in display (2560x1600)"));
    EXPECT_EQ(list.item(2)->text(), QStringLiteral("Screen 2 (1920x1080)"));
    EXPECT_EQ(list.item(3)->text(), QStringLiteral("Windows"));
    EXPECT_EQ(list.item(4)->text(), QStringLiteral("Notes"));

    // A heading is no source.
    for (auto row : { 0, 3 }) {
        EXPECT(!(list.item(row)->flags() & Qt::ItemIsSelectable));
        EXPECT(!(list.item(row)->flags() & Qt::ItemIsEnabled));
    }

    // A kind with nothing to share has no heading.
    DisplaySourcePicker windows_only(nullptr, QStringLiteral("talk.example.org"), { { SurfaceKind::Window, 0x30, "Notes"_string } });
    VERIFY(list_of(windows_only).count() == 2);
    EXPECT_EQ(list_of(windows_only).item(0)->text(), QStringLiteral("Windows"));
}

TEST_CASE(a_document_that_another_site_embeds_is_named_along_with_that_site)
{
    auto origin = [](StringView host, Optional<u16> port = {}) {
        return URL::Origin { "https"_string, URL::Host { MUST(String::from_utf8(host)) }, port };
    };
    auto opaque = URL::Origin::create_opaque();
    auto name = [](URL::Origin const& origin_of_asking_document, URL::Origin const& top_level_origin, bool tab_shows_a_file = false) {
        return DisplaySourcePicker::requester_name(origin_of_asking_document, top_level_origin, tab_shows_a_file);
    };

    EXPECT_EQ(name(origin("talk.example.org"sv), origin("talk.example.org"sv)), QStringLiteral("talk.example.org"));
    EXPECT_EQ(name(origin("localhost"sv, 8443), origin("localhost"sv, 8443)), QStringLiteral("localhost:8443"));
    EXPECT_EQ(name(origin("frames.example.net"sv), origin("talk.example.org"sv)), QStringLiteral("frames.example.net, embedded in talk.example.org"));
    EXPECT_EQ(name(origin("talk.example.org"sv, 8443), origin("talk.example.org"sv)), QStringLiteral("talk.example.org:8443, embedded in talk.example.org"));

    // A file has no host, and neither has a page of an opaque origin.
    EXPECT_EQ(name(opaque, opaque, true), QStringLiteral("this file"));
    EXPECT_EQ(name(origin("frames.example.net"sv), opaque, true), QStringLiteral("frames.example.net, embedded in this file"));
    EXPECT_EQ(name(opaque, opaque), QStringLiteral("this page"));
}

TEST_CASE(share_answers_with_the_selected_source)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
    Recorder recorder;
    recorder.attach(picker);
    picker.show();

    auto& share = child<QPushButton>(picker, "LadybirdDisplaySourcePickerShare");
    EXPECT(!share.isEnabled());
    list_of(picker).setCurrentRow(4);
    EXPECT(share.isEnabled());
    share.click();

    VERIFY(recorder.answers.size() == 1);
    VERIFY(recorder.answers[0].has_value());
    EXPECT(recorder.answers[0]->kind == SurfaceKind::Window);
    EXPECT_EQ(recorder.answers[0]->native_handle, 0x30u);
    EXPECT_EQ(recorder.answers[0]->label, "Notes"_string);

    // The picker answers once.
    share.click();
    picker.hide();
    wait_until([&] { return !picker.isVisible(); });
    EXPECT_EQ(recorder.answers.size(), 1u);
}

TEST_CASE(return_on_a_source_shares_it)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
    Recorder recorder;
    recorder.attach(picker);
    picker.show();

    auto& list = list_of(picker);
    list.setCurrentRow(2);
    QKeyEvent press_return(QEvent::KeyPress, Qt::Key_Return, Qt::NoModifier);
    QApplication::sendEvent(&list, &press_return);

    VERIFY(recorder.answers.size() == 1);
    VERIFY(recorder.answers[0].has_value());
    EXPECT(recorder.answers[0]->kind == SurfaceKind::Monitor);
    EXPECT_EQ(recorder.answers[0]->native_handle, 0x20u);
}

TEST_CASE(the_arrow_keys_move_between_sources_past_the_headings)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
    picker.show();
    auto& list = list_of(picker);
    auto press_down = [&] {
        QKeyEvent down(QEvent::KeyPress, Qt::Key_Down, Qt::NoModifier);
        QApplication::sendEvent(&list, &down);
    };
    press_down();
    EXPECT_EQ(list.currentRow(), 1);
    press_down();
    EXPECT_EQ(list.currentRow(), 2);
    press_down();
    EXPECT_EQ(list.currentRow(), 4);
    EXPECT(child<QPushButton>(picker, "LadybirdDisplaySourcePickerShare").isEnabled());
}

TEST_CASE(cancel_escape_and_clicking_away_answer_with_nothing)
{
    {
        DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
        Recorder recorder;
        recorder.attach(picker);
        picker.show();
        list_of(picker).setCurrentRow(1);
        child<QPushButton>(picker, "LadybirdDisplaySourcePickerCancel").click();
        VERIFY(recorder.answers.size() == 1);
        EXPECT(!recorder.answers[0].has_value());
    }
    {
        DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
        Recorder recorder;
        recorder.attach(picker);
        picker.show();
        QKeyEvent escape(QEvent::KeyPress, Qt::Key_Escape, Qt::NoModifier);
        QApplication::sendEvent(&picker, &escape);
        VERIFY(recorder.answers.size() == 1);
        EXPECT(!recorder.answers[0].has_value());
    }
    {
        // A popover closes when the user clicks outside it.
        DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
        Recorder recorder;
        recorder.attach(picker);
        picker.show();
        picker.hide();
        wait_until([&] { return !recorder.answers.is_empty(); });
        VERIFY(recorder.answers.size() == 1);
        EXPECT(!recorder.answers[0].has_value());
    }
}

TEST_CASE(a_picker_that_is_suspended_or_withdrawn_gives_no_answer)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), two_screens_and_a_window());
    Recorder recorder;
    recorder.attach(picker);
    picker.show();
    picker.suspend();
    wait_until([&] { return !picker.isVisible(); });
    EXPECT(recorder.answers.is_empty());

    picker.resume();
    EXPECT(picker.isVisible());
    picker.withdraw();
    wait_until([&] { return !picker.isVisible(); });
    EXPECT(recorder.answers.is_empty());
}

TEST_CASE(with_nothing_to_share_only_cancel_is_offered)
{
    DisplaySourcePicker picker(nullptr, QStringLiteral("talk.example.org"), {});
    EXPECT(list_of(picker).isHidden());
    EXPECT(!child<QLabel>(picker, "LadybirdDisplaySourcePickerEmpty").isHidden());
    EXPECT(!child<QPushButton>(picker, "LadybirdDisplaySourcePickerShare").isEnabled());
}

// What the platform offers is laid out as the picker groups it: the screens before the windows, of the kinds asked for,
// each by a handle and a name. A platform whose server selects in the system's picker offers nothing.
TEST_CASE(the_platform_offers_screens_before_windows)
{
    auto sources = Ladybird::list_display_sources({ .offer_monitors = true, .offer_windows = true });
    bool has_offered_a_window = false;
    for (auto const& source : sources) {
        if (source.kind == SurfaceKind::Window)
            has_offered_a_window = true;
        else
            EXPECT(!has_offered_a_window);
        EXPECT_NE(source.native_handle, 0u);
        EXPECT(!source.label.is_empty());
    }
    for (auto const& source : Ladybird::list_display_sources({ .offer_monitors = false, .offer_windows = true }))
        EXPECT(source.kind == SurfaceKind::Window);
    for (auto const& source : Ladybird::list_display_sources({ .offer_monitors = true, .offer_windows = false }))
        EXPECT(source.kind == SurfaceKind::Monitor);
}
