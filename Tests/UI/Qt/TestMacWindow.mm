/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/MacWindow.h>

#include <QCoreApplication>
#include <QTimer>

#import <AppKit/AppKit.h>

TEST_CASE(appkit_screen_changes_are_deferred_and_coalesced)
{
    auto* application = NSApplication.sharedApplication;
    auto post = [](id sender) {
        [NSNotificationCenter.defaultCenter postNotificationName:NSApplicationDidChangeScreenParametersNotification object:sender];
    };
    int updates = 0;
    QTimer timer;
    QObject::connect(&timer, &QTimer::timeout, [&] { ++updates; });
    auto remove_observer = Ladybird::observe_appkit_screen_parameters_changes(timer);
    post(nil);
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 0);

    post(application);
    post(application);
    EXPECT_EQ(updates, 0);
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 1);
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 1);

    post(application);
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 2);
    remove_observer();
    post(application);
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 2);
}

TEST_CASE(appkit_screen_change_does_not_outlive_its_receiver)
{
    auto* application = NSApplication.sharedApplication;
    int updates = 0;
    Function<void()> remove_observer;
    {
        QTimer timer;
        QObject::connect(&timer, &QTimer::timeout, [&] { ++updates; });
        remove_observer = Ladybird::observe_appkit_screen_parameters_changes(timer);
        [NSNotificationCenter.defaultCenter postNotificationName:NSApplicationDidChangeScreenParametersNotification object:application];
    }
    [NSNotificationCenter.defaultCenter postNotificationName:NSApplicationDidChangeScreenParametersNotification object:application];
    QCoreApplication::processEvents();
    EXPECT_EQ(updates, 0);
    remove_observer();
}
