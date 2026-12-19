/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Types.h>
#include <LibSandbox/Policy.h>

// What a Windows process may do is decided by the token that it runs on: who the system takes it for. This is what
// makes the tokens that a helper runs on, and it is shared by the process that launches a helper and the helper itself.
// It names the handles and identifiers of the system as plain pointers and numbers, so that it can be included without
// the headers of the system.

namespace Sandbox {

// How far the token of a helper is from that of the user who runs the Browser. A helper is given the least that the
// things in its policy work with.
enum class Confinement : u8 {
    // The system takes the helper for nobody: its token is refused everything that is opened by name. The helper has
    // what it was handed, and what the Browser opens for it.
    Lockdown,
    // The helper is taken for the user, but only where every user of this machine, or everyone, or the session that
    // the user is logged on in, is allowed as well. That is enough to read what the system installs, and to reach
    // the devices and services that every program may use, and it is not enough to open what belongs to the user.
    Limited,
    // As Limited, except that what the user alone is allowed counts as well, as the audio service of the system
    // requires of its clients. What keeps such a helper from the files of the user is its low integrity, which
    // forbids it to write to them, and not its token.
    Interactive,
};

Confinement confinement_of(Policy const&);

// Whether a helper with this policy may be kept from making memory that it wrote executable.
bool may_be_kept_from_generating_code(Policy const&);

bool may_be_kept_from_the_window_system(Policy const&);

// Whether the job of a helper with this policy may keep it from all of the desktop of the user but the windows of other
// programs, which a helper that captures them uses: from the clipboard, the atoms that programs share, the settings of
// the system and the display, other desktops, and ending the session. A helper in lockdown is kept from the windows of
// other programs as well, and every other helper from none of it, as it reaches devices through the desktop.
bool may_be_kept_from_the_desktop_apart_from_windows_of_other_programs(Policy const&);

// Whether what is open to the users who are logged on at this machine, rather than through the network or as a
// service, is open to a helper with this policy as well. Windows.Graphics.Capture only captures for a process that the
// system can take for one of them.
bool is_allowed_what_interactive_users_are(Policy const&);

// The integrity levels that the system knows, by the number that it gives each.
enum class IntegrityLevel : u32 {
    Untrusted = 0x0000,
    Low = 0x1000,
    Medium = 0x2000,
};

// The integrity that a helper has once it is in its sandbox.
IntegrityLevel final_integrity_level_of(Confinement);

// A handle of the system that is closed when it is let go of.
class OwnedHandle {
    AK_MAKE_NONCOPYABLE(OwnedHandle);

public:
    OwnedHandle() = default;
    explicit OwnedHandle(void* handle)
        : m_handle(handle)
    {
    }
    OwnedHandle(OwnedHandle&& other)
        : m_handle(other.release())
    {
    }
    OwnedHandle& operator=(OwnedHandle&& other)
    {
        if (this != &other) {
            close();
            m_handle = other.release();
        }
        return *this;
    }
    ~OwnedHandle() { close(); }

    void* get() const { return m_handle; }
    explicit operator bool() const { return m_handle != nullptr; }
    void* release() { return exchange(m_handle, nullptr); }
    void close();

private:
    void* m_handle { nullptr };
};

// The identifier of a user, a group, or anything else that a token or an access rule can name.
class Sid {
public:
    // The largest that the system lets an identifier be.
    static constexpr size_t maximum_size = 68;

    static ErrorOr<Sid> copy_of(void const* sid);
    // An identifier that nothing else has. A helper is the only one whose token holds the one that it is given, so
    // what is marked for it is out of reach of every other helper.
    static Sid unlike_any_other();
    // The identifier that stands for the helpers with a policy of this name, which is the same on every run. What
    // such a helper may reach on disk is marked for it.
    static Sid of_policy_named(StringView name);
    // The identifier that the token of every helper holds, and no other token. Nothing is ever opened to it: it is
    // there to close things to helpers.
    static Sid of_every_helper();
    // The identifier of the user that this process runs as.
    static ErrorOr<Sid> of_this_user();

    void* get() { return m_bytes.data(); }
    void const* get() const { return m_bytes.data(); }
    bool operator==(Sid const&) const;

private:
    Sid() = default;

    Array<u8, maximum_size> m_bytes {};
};

// The tokens that one helper is launched with.
struct HelperTokens {
    // What the helper runs on. It is too little for a process to start on, as a process opens its own libraries and
    // attaches to the desktop of the user while it starts.
    OwnedHandle primary;
    // So the first thread of the helper starts on this one, which is allowed what the Browser is allowed, and gives it
    // up when the helper enters its sandbox. Nothing the helper has loaded from the network has run by then.
    OwnedHandle initial;
    // The integrity that both start with. A helper lowers its own to that of its confinement as it enters its sandbox.
    IntegrityLevel starting_integrity_level { IntegrityLevel::Medium };
    // The identifier that only the tokens of this helper hold.
    Sid process_sid { Sid::unlike_any_other() };
};

ErrorOr<HelperTokens> create_tokens_for_helper(Policy const&);

// The integrity of a token, or of the token of this process if it is given none.
ErrorOr<u32> integrity_level_of_token(void* token = nullptr);
// NB: A process may lower the integrity of a token that it may adjust, and not raise it.
ErrorOr<void> set_integrity_level_of_token(void* token, IntegrityLevel);

// Writes on a process or a token how much integrity it asks of whoever opens it. The system always asks that of
// whoever would write to it, and can be told to ask it of whoever would read it or act on it as well.
enum class LabelAlsoKeepsFrom : u8 {
    Reading,
    ReadingAndActing,
};
ErrorOr<void> set_integrity_label_of_object(void* object, u32 integrity_level, LabelAlsoKeepsFrom);

// The integrity that a list of labels asks of whoever writes to what it is on, if it has such a label.
Optional<u32> integrity_level_in_labels(void const* labels);

// Marks what the policy of a helper lets it reach on disk, where the token that the helper runs on is not allowed it
// already: the files and directories of the policy are opened to the identifier of the policy, and what the helper
// may write to is opened to writers of low integrity. Both stay on disk. A directory to write to is made if it is
// not there. A path that cannot be marked is said so and left as it is: a mark only ever gives the helper more than
// its token allows, so the helper is no less confined for going without one.
ErrorOr<void> mark_paths_for_helper(Policy const&, HelperTokens const&);

}
