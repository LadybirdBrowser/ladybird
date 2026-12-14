/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/ConditionVariable.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Mutex.h>
#include <AK/Queue.h>
#include <AK/Utf16View.h>
#include <LibCore/EventLoop.h>
#include <LibThreading/Thread.h>
#include <UI/Qt/SpellCheckerWindows.h>

#include <AK/Windows.h>
#include <objbase.h>
#include <spellcheck.h>
#include <wrl/client.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;

using NullTerminatedWideString = Vector<wchar_t>;

static NullTerminatedWideString to_null_terminated_wide_string(Utf16View text)
{
    NullTerminatedWideString wide_string;
    wide_string.ensure_capacity(text.length_in_code_units() + 1);
    for (size_t i = 0; i < text.length_in_code_units(); ++i)
        wide_string.unchecked_append(static_cast<wchar_t>(text.code_unit_at(i)));
    wide_string.unchecked_append(L'\0');
    return wide_string;
}

static Utf16String to_utf16_string(NullTerminatedWideString const& wide_string)
{
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(wide_string.data()), wide_string.size() - 1 });
}

static Vector<NullTerminatedWideString> languages_of_user_interface_and_keyboards()
{
    Vector<NullTerminatedWideString> languages;
    auto add_language = [&](wchar_t const* language_tag) {
        NullTerminatedWideString language;
        language.append(language_tag, wcslen(language_tag) + 1);
        if (!languages.contains_slow(language))
            languages.append(move(language));
    };

    ULONG language_count = 0;
    ULONG buffer_length = 0;
    if (GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &language_count, nullptr, &buffer_length) && buffer_length > 0) {
        Vector<wchar_t> language_tags;
        language_tags.resize(buffer_length);
        if (GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &language_count, language_tags.data(), &buffer_length)) {
            for (auto const* language_tag = language_tags.data(); *language_tag != L'\0'; language_tag += wcslen(language_tag) + 1)
                add_language(language_tag);
        }
    }

    Vector<HKL> keyboard_layouts;
    keyboard_layouts.resize(max(0, GetKeyboardLayoutList(0, nullptr)));
    auto keyboard_layout_count = GetKeyboardLayoutList(static_cast<int>(keyboard_layouts.size()), keyboard_layouts.data());
    for (int i = 0; i < keyboard_layout_count; ++i) {
        auto language_id = LOWORD(reinterpret_cast<uintptr_t>(keyboard_layouts[i]));
        wchar_t language_tag[LOCALE_NAME_MAX_LENGTH] {};
        if (LCIDToLocaleName(MAKELCID(language_id, SORT_DEFAULT), language_tag, LOCALE_NAME_MAX_LENGTH, 0) > 0)
            add_language(language_tag);
    }

    return languages;
}

static Vector<Web::SpellingError> misspellings(ISpellChecker& spell_checker, NullTerminatedWideString const& text)
{
    Vector<Web::SpellingError> misspellings;
    ComPtr<IEnumSpellingError> errors;
    if (FAILED(spell_checker.Check(text.data(), &errors)))
        return misspellings;

    ComPtr<ISpellingError> error;
    while (errors->Next(&error) == S_OK) {
        CORRECTIVE_ACTION corrective_action = CORRECTIVE_ACTION_NONE;
        if (FAILED(error->get_CorrectiveAction(&corrective_action)))
            continue;
        if (corrective_action != CORRECTIVE_ACTION_GET_SUGGESTIONS && corrective_action != CORRECTIVE_ACTION_REPLACE)
            continue;
        ULONG offset = 0;
        ULONG length = 0;
        if (SUCCEEDED(error->get_StartIndex(&offset)) && SUCCEEDED(error->get_Length(&length)))
            misspellings.append({ offset, length });
    }
    return misspellings;
}

struct SpellCheckerOfLanguage {
    NullTerminatedWideString language;
    ComPtr<ISpellChecker> spell_checker;
};

class SpellCheckersForLanguagesOfUser {
public:
    Vector<Web::SpellingError> misspellings_in_every_language(NullTerminatedWideString const& text)
    {
        Vector<Web::SpellingError> misspellings_in_every_language;
        auto const& spell_checkers = this->spell_checkers();
        for (size_t i = 0; i < spell_checkers.size(); ++i) {
            auto misspellings_in_language = misspellings(*spell_checkers[i].spell_checker.Get(), text);
            if (i == 0) {
                misspellings_in_every_language = move(misspellings_in_language);
            } else {
                misspellings_in_every_language.remove_all_matching([&](auto const& misspelling) {
                    return !misspellings_in_language.contains_slow(misspelling);
                });
            }
            if (misspellings_in_every_language.is_empty())
                break;
        }
        return misspellings_in_every_language;
    }

    Vector<NullTerminatedWideString> guesses(NullTerminatedWideString const& word)
    {
        Vector<NullTerminatedWideString> guesses;
        for (auto const& [language, spell_checker] : spell_checkers()) {
            ComPtr<IEnumString> suggestions;
            if (spell_checker->Suggest(word.data(), &suggestions) != S_OK)
                continue;
            LPOLESTR suggestion = nullptr;
            while (suggestions->Next(1, &suggestion, nullptr) == S_OK) {
                NullTerminatedWideString guess;
                guess.append(suggestion, wcslen(suggestion) + 1);
                CoTaskMemFree(suggestion);
                if (!guesses.contains_slow(guess))
                    guesses.append(move(guess));
            }
        }
        return guesses;
    }

    void add_to_dictionary_of_user(NullTerminatedWideString const& word)
    {
        for (auto const& [language, spell_checker] : spell_checkers())
            (void)spell_checker->Add(word.data());
        m_spell_checkers.clear();
        m_has_spell_checkers = false;
    }

private:
    Vector<SpellCheckerOfLanguage> const& spell_checkers()
    {
        if (m_has_spell_checkers)
            return m_spell_checkers;
        m_has_spell_checkers = true;

        if (!m_factory && FAILED(CoCreateInstance(__uuidof(SpellCheckerFactory), nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&m_factory))))
            return m_spell_checkers;

        for (auto const& language : languages_of_user_interface_and_keyboards()) {
            BOOL is_supported = FALSE;
            if (FAILED(m_factory->IsSupported(language.data(), &is_supported)) || !is_supported)
                continue;
            ComPtr<ISpellChecker> spell_checker;
            if (FAILED(m_factory->CreateSpellChecker(language.data(), &spell_checker)))
                continue;

            LPWSTR language_of_spell_checker = nullptr;
            if (FAILED(spell_checker->get_LanguageTag(&language_of_spell_checker)))
                continue;
            NullTerminatedWideString language_with_spell_checker;
            language_with_spell_checker.append(language_of_spell_checker, wcslen(language_of_spell_checker) + 1);
            CoTaskMemFree(language_of_spell_checker);
            if (m_spell_checkers.contains([&](auto const& existing) { return existing.language == language_with_spell_checker; }))
                continue;

            m_spell_checkers.append({ move(language_with_spell_checker), move(spell_checker) });
        }
        return m_spell_checkers;
    }

    ComPtr<ISpellCheckerFactory> m_factory;
    Vector<SpellCheckerOfLanguage> m_spell_checkers;
    bool m_has_spell_checkers { false };
};

class SpellCheckingThread {
    AK_ALLOC_WITH_KMALLOC;

public:
    using Work = Function<void(SpellCheckersForLanguagesOfUser&)>;

    SpellCheckingThread()
        : m_thread(Threading::Thread::construct("Spell checker"sv, [this] { return do_work_until_stopped(); }))
    {
        m_thread->start();
    }

    ~SpellCheckingThread()
    {
        {
            MutexLocker locker(m_mutex);
            m_is_stopping = true;
            m_has_work_or_is_stopping.signal();
        }
        (void)m_thread->join();
    }

    void submit(Work work)
    {
        MutexLocker locker(m_mutex);
        m_work_queue.enqueue(move(work));
        m_has_work_or_is_stopping.signal();
    }

private:
    intptr_t do_work_until_stopped()
    {
        auto did_initialize_com = SUCCEEDED(CoInitializeEx(nullptr, COINIT_MULTITHREADED));
        {
            SpellCheckersForLanguagesOfUser spell_checkers;
            for (;;) {
                Work work;
                {
                    MutexLocker locker(m_mutex);
                    while (m_work_queue.is_empty() && !m_is_stopping)
                        m_has_work_or_is_stopping.wait();
                    if (m_is_stopping)
                        break;
                    work = m_work_queue.dequeue();
                }
                work(spell_checkers);
            }
        }
        if (did_initialize_com)
            CoUninitialize();
        return 0;
    }

    Mutex m_mutex;
    ConditionVariable m_has_work_or_is_stopping { m_mutex };
    Queue<Work> m_work_queue;
    bool m_is_stopping { false };
    NonnullRefPtr<Threading::Thread> m_thread;
};

struct StateOnMainThread : public AtomicRefCounted<StateOnMainThread> {
    struct Check {
        WebView::SpellChecker::DocumentTag document_tag { 0 };
        Utf16String text;
        Function<void(Vector<Web::SpellingError>)> on_complete;
    };

    HashMap<u64, Check> checks;
    HashMap<u64, Function<void(Vector<Utf16String>)>> guess_requests;
    HashMap<WebView::SpellChecker::DocumentTag, HashTable<Utf16String>> ignored_words;
    u64 next_request_id { 0 };
};

class WindowsSpellChecker final : public WebView::SpellChecker {
public:
    virtual DocumentTag create_document_tag() override
    {
        return m_next_document_tag++;
    }

    virtual void close_document_tag(DocumentTag document_tag) override
    {
        m_state->ignored_words.remove(document_tag);
    }

    virtual void check(DocumentTag document_tag, Utf16String const& text, Function<void(Vector<Web::SpellingError>)> on_complete) override
    {
        auto request_id = m_state->next_request_id++;
        m_state->checks.set(request_id, { document_tag, text, move(on_complete) });
        spell_checking_thread().submit([state = m_state, main_event_loop = Core::EventLoop::current_weak(), request_id, text = to_null_terminated_wide_string(text.utf16_view())](auto& spell_checkers) mutable {
            auto misspellings = spell_checkers.misspellings_in_every_language(text);
            main_event_loop->deferred_invoke([state = move(state), request_id, misspellings = move(misspellings)]() mutable {
                auto check = state->checks.take(request_id);
                if (!check.has_value())
                    return;
                auto text = check->text.utf16_view();
                auto ignored_words = state->ignored_words.get(check->document_tag);
                misspellings.remove_all_matching([&](auto const& misspelling) {
                    if (static_cast<u64>(misspelling.offset) + misspelling.length > text.length_in_code_units())
                        return true;
                    return ignored_words.has_value() && ignored_words->contains(Utf16String::from_utf16(text.substring_view(misspelling.offset, misspelling.length)));
                });
                check->on_complete(move(misspellings));
            });
        });
    }

    virtual void guesses(DocumentTag, Utf16String const& word, Function<void(Vector<Utf16String>)> on_complete) override
    {
        auto request_id = m_state->next_request_id++;
        m_state->guess_requests.set(request_id, move(on_complete));
        spell_checking_thread().submit([state = m_state, main_event_loop = Core::EventLoop::current_weak(), request_id, word = to_null_terminated_wide_string(word.utf16_view())](auto& spell_checkers) mutable {
            auto wide_guesses = spell_checkers.guesses(word);
            main_event_loop->deferred_invoke([state = move(state), request_id, wide_guesses = move(wide_guesses)] {
                auto on_complete = state->guess_requests.take(request_id);
                if (!on_complete.has_value())
                    return;
                Vector<Utf16String> guesses;
                for (auto const& wide_guess : wide_guesses)
                    guesses.append(to_utf16_string(wide_guess));
                (*on_complete)(move(guesses));
            });
        });
    }

    virtual void ignore(DocumentTag document_tag, Utf16String const& word) override
    {
        m_state->ignored_words.ensure(document_tag).set(word);
    }

    virtual void learn(DocumentTag, Utf16String const& word) override
    {
        spell_checking_thread().submit([word = to_null_terminated_wide_string(word.utf16_view())](auto& spell_checkers) {
            spell_checkers.add_to_dictionary_of_user(word);
        });
    }

private:
    SpellCheckingThread& spell_checking_thread()
    {
        if (!m_spell_checking_thread)
            m_spell_checking_thread = make<SpellCheckingThread>();
        return *m_spell_checking_thread;
    }

    DocumentTag m_next_document_tag { 1 };
    NonnullRefPtr<StateOnMainThread> m_state { adopt_ref(*new StateOnMainThread) };
    OwnPtr<SpellCheckingThread> m_spell_checking_thread;
};

NonnullOwnPtr<WebView::SpellChecker> create_platform_spell_checker()
{
    return make<WindowsSpellChecker>();
}

}
