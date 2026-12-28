/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AudioServer/Sandbox.h>
#include <AudioToolbox/AudioToolbox.h>
#include <CoreAudio/CoreAudio.h>
#include <LibTest/TestCase.h>
#include <sys/wait.h>
#include <unistd.h>

// This is a program of its own because AudioToolbox crashes in a child that a multithreaded process forks without exec.

static bool has_an_audio_output()
{
    AudioObjectPropertyAddress address {
        .mSelector = kAudioHardwarePropertyDefaultOutputDevice,
        .mScope = kAudioObjectPropertyScopeGlobal,
        .mElement = kAudioObjectPropertyElementMain,
    };
    AudioDeviceID device = kAudioObjectUnknown;
    UInt32 size = sizeof(device);
    auto result = AudioObjectGetPropertyData(kAudioObjectSystemObject, &address, 0, nullptr, &size, &device);
    return result != noErr || device != kAudioObjectUnknown;
}

static bool can_open_the_audio_output()
{
    AudioComponentDescription description {
        .componentType = kAudioUnitType_Output,
        .componentSubType = kAudioUnitSubType_DefaultOutput,
        .componentManufacturer = kAudioUnitManufacturer_Apple,
        .componentFlags = 0,
        .componentFlagsMask = 0,
    };
    AudioUnit audio_unit = nullptr;
    auto* component = AudioComponentFindNext(nullptr, &description);
    return component && AudioComponentInstanceNew(component, &audio_unit) == noErr && AudioUnitInitialize(audio_unit) == noErr;
}

static int wait_status_of_child(Function<int()> const& run)
{
    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0)
        _exit(run());

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    return status;
}

TEST_CASE(audio_server_can_open_the_audio_output)
{
    auto status = wait_status_of_child([] { return has_an_audio_output() ? 0 : 1; });
    VERIFY(WIFEXITED(status));
    if (WEXITSTATUS(status) != 0) {
        warnln("Skipping: this machine has no audio output");
        return;
    }

    status = wait_status_of_child([] {
        if (AudioServer::apply_sandbox({}).is_error())
            return 2;
        return can_open_the_audio_output() ? 0 : 1;
    });
    EXPECT(WIFEXITED(status));
    EXPECT_EQ(WEXITSTATUS(status), 0);
}
