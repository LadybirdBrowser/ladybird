/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StringBuilder.h>
#include <LibURL/Parser.h>
#include <LibWebView/AutocompleteMuxer.h>
#include <LibWebView/Omnibox.h>
#include <LibWebView/URL.h>

namespace WebView {

// "theverge.com/" completes "theverge.com" for all practical purposes, so ignore a trailing slash that
// merely closes out a root URL.
static StringView candidate_by_trimming_root_trailing_slash(StringView candidate)
{
    if (!candidate.ends_with('/'))
        return candidate;

    auto host_and_path = candidate;
    for (auto scheme : { "https://"sv, "http://"sv }) {
        if (host_and_path.starts_with(scheme)) {
            host_and_path = host_and_path.substring_view(scheme.length());
            break;
        }
    }

    auto first_slash = host_and_path.find('/');
    if (!first_slash.has_value() || *first_slash != host_and_path.length() - 1)
        return candidate;

    return candidate.substring_view(0, candidate.length() - 1);
}

// Users type addresses without the scheme and often without "www.", so a suggestion is matched in every
// form the typed text could be a spelling of. Invokes the callback with each form until it returns true.
static bool matches_any_form_of(StringView text, auto callback)
{
    auto trimmed = candidate_by_trimming_root_trailing_slash(text);

    if (callback(trimmed))
        return true;

    if (trimmed.starts_with("www."sv) && callback(trimmed.substring_view(4)))
        return true;

    for (auto scheme : { "https://"sv, "http://"sv }) {
        if (!trimmed.starts_with(scheme))
            continue;
        auto stripped = trimmed.substring_view(scheme.length());
        if (callback(stripped))
            return true;
        if (stripped.starts_with("www."sv) && callback(stripped.substring_view(4)))
            return true;
    }

    return false;
}

static Optional<String> decoded_form_of_suggestion(String const& suggestion_text)
{
    if (!suggestion_text.contains("xn--"sv) && !suggestion_text.contains('%'))
        return {};

    auto url = URL::Parser::basic_parse(suggestion_text);
    if (!url.has_value() || url->serialize() != suggestion_text)
        return {};

    auto decoded_form = url_for_editing(*url);
    if (decoded_form == suggestion_text)
        return {};
    return decoded_form;
}

static bool is_navigation(AutocompleteSuggestion const& suggestion)
{
    return suggestion.source != AutocompleteSuggestionSource::Search
        && suggestion.source != AutocompleteSuggestionSource::Extension
        && suggestion.source != AutocompleteSuggestionSource::ChooseSearchEngine;
}

static bool matches_any_candidate_form(String const& suggestion_text, bool is_navigation, auto callback)
{
    if (is_navigation) {
        if (auto decoded_form = decoded_form_of_suggestion(suggestion_text); decoded_form.has_value() && matches_any_form_of(*decoded_form, callback))
            return true;
    }
    return matches_any_form_of(suggestion_text, callback);
}

// NB: Prefix matching is ASCII case-insensitive only.
static String inline_completion_for_candidate(String const& query, StringView candidate)
{
    auto query_view = query.bytes_as_string_view();
    if (query_view.is_empty() || candidate.length() <= query_view.length())
        return {};
    if (!candidate.starts_with(query_view, CaseSensitivity::CaseInsensitive))
        return {};

    // Keep the prefix exactly as the user typed it and borrow only the completion suffix.
    StringBuilder builder;
    builder.append(query_view);
    builder.append(candidate.substring_view(query_view.length()));
    return MUST(builder.to_string());
}

static String inline_completion_for_suggestion(String const& query, String const& suggestion_text, bool is_navigation)
{
    String completion;
    matches_any_candidate_form(suggestion_text, is_navigation, [&](StringView candidate) {
        completion = inline_completion_for_candidate(query, candidate);
        return !completion.is_empty();
    });
    return completion;
}

// NB: Unlike completion candidates, search suggestion texts are raw phrases, so the exact-match check
//     folds Unicode case ("Muller" with a u-umlaut must match "muller" with one).
static bool suggestion_matches_query_exactly(String const& query, String const& suggestion_text, bool is_navigation)
{
    return matches_any_candidate_form(suggestion_text, is_navigation, [&](StringView candidate) {
        if (is_navigation)
            return candidate.equals_ignoring_ascii_case(query);
        return MUST(String::from_utf8(candidate)).equals_ignoring_case(query);
    });
}

static Optional<size_t> index_of_suggestion(String const& suggestion_text, Vector<AutocompleteSuggestion> const& suggestions)
{
    return suggestions.find_first_index_if([&](auto const& suggestion) {
        return suggestion.text == suggestion_text;
    });
}

static Optional<size_t> index_of_suggestion(AutocompleteSuggestion const& needle, Vector<AutocompleteSuggestion> const& suggestions)
{
    if (needle.source == AutocompleteSuggestionSource::Extension) {
        return suggestions.find_first_index_if([&](auto const& suggestion) {
            return suggestion.source == needle.source && suggestion.extension_suggestion_id == needle.extension_suggestion_id;
        });
    }
    return index_of_suggestion_with_same_destination(needle, suggestions);
}

static Optional<size_t> index_of_automatic_default(Vector<AutocompleteSuggestion> const& suggestions)
{
    return suggestions.find_first_index_if([](auto const& suggestion) {
        return suggestion.can_be_automatically_selected;
    });
}

static bool challenger_is_materially_better(AutocompleteSuggestion const& challenger, AutocompleteSuggestion const& incumbent)
{
    auto challenger_relevance = static_cast<i64>(challenger.relevance);
    auto incumbent_relevance = static_cast<i64>(incumbent.relevance);
    return challenger_relevance - incumbent_relevance > 100
        && challenger_relevance * 10 > incumbent_relevance * 11;
}

static void move_suggestion_to_front(Vector<AutocompleteSuggestion>& suggestions, size_t index)
{
    if (index == 0)
        return;
    auto suggestion = suggestions.take(index);
    suggestions.insert(0, move(suggestion));
}

static Optional<size_t> index_of_exact_search_suggestion(String const& query, Vector<AutocompleteSuggestion> const& suggestions)
{
    return suggestions.find_first_index_if([&](auto const& suggestion) {
        return suggestion.source == AutocompleteSuggestionSource::Search
            && suggestion_matches_query_exactly(query, suggestion.text, false);
    });
}

// The row for the text as typed: the verbatim row, or else the search for the text.
static Optional<size_t> index_of_typed_text_suggestion(String const& query, Vector<AutocompleteSuggestion> const& suggestions)
{
    if (auto index = suggestions.find_first_index_if([](auto const& suggestion) { return suggestion.is_verbatim; }); index.has_value())
        return index;
    return index_of_exact_search_suggestion(query, suggestions);
}

OmniboxDestination resolve_omnibox_destination(StringView text, OmniboxDestinationKind destination_kind, Optional<SearchEngine> const& search_engine, AppendTLD append_tld)
{
    Optional<URL::URL> search_url;
    if (search_engine.has_value())
        search_url = URL::Parser::basic_parse(search_engine->format_search_query_for_navigation(text.trim_whitespace()));

    auto is_search = destination_kind == OmniboxDestinationKind::Search;
    if (!is_search || append_tld == AppendTLD::Yes) {
        auto classified_input = classify_user_input(text, append_tld);
        if (classified_input.classification == UserInputClassification::InternalURL)
            return OmniboxNavigation { classified_input.url.release_value() };
        if (!is_search && classified_input.classification == UserInputClassification::ExternalURL)
            return OmniboxExternalURL { classified_input.url.release_value(), move(search_url) };
    }

    if (search_url.has_value())
        return OmniboxSearch { search_url.release_value() };
    if (is_search && !search_engine.has_value())
        return OmniboxNavigation { search_settings_url() };
    return Empty {};
}

Omnibox::Omnibox(NonnullOwnPtr<OmniboxSuggestionProvider> provider)
    : m_provider(move(provider))
{
    m_provider->on_suggestions = [this](auto query_id, auto suggestions, auto kind) {
        received_suggestions(query_id, move(suggestions), kind);
    };
}

Omnibox::~Omnibox() = default;

void Omnibox::begin_editing(String text)
{
    m_is_editing = true;
    m_is_suspended = false;
    m_delivery_held_while_suspended = {};
    m_provenance = TextProvenance::UserText;
    m_query = text;
    m_display_text = move(text);
    m_claimed_extension_input = {};
    m_cursor_at_end = true;
    m_completion_suggestion = {};
    m_retained_engagement_input = {};
    m_completion_suppression = Empty {};
    m_user_rejected_completion = false;
    m_active_query_id = {};
    // NB: Local files may have changed since the last session.
    m_query_classification = {};

    // A fresh editing session must not inherit the previous session's popup rows or act on deliveries
    // still in flight for the previous query.
    m_provider->cancel();
    close_popup();
    m_suggestions.clear();
    m_popup_query_id = {};
    m_popup_query = {};
}

void Omnibox::end_editing()
{
    if (!m_is_editing)
        return;

    restore_query_display();

    m_is_editing = false;
    m_is_suspended = false;
    m_delivery_held_while_suspended = {};
    m_completion_suppression = Empty {};
    m_user_rejected_completion = false;
    m_retained_engagement_input = {};
    m_active_query_id = {};
    m_claimed_extension_input = {};
    m_provider->cancel();
    close_popup();
}

void Omnibox::show_all_suggestions()
{
    if (!m_is_editing)
        return;

    // The bar holds a complete address (or nothing); suggest matches for it without completing over it.
    // An active completion becomes part of that address, so adopt the full display text as the query
    // instead of truncating the bar back to the typed prefix when results arrive.
    adopt_display_text_as_query();
    m_completion_suppression = m_query;
    m_popup_query_id = {};
    m_popup_query = {};
    start_query();
}

void Omnibox::text_edited(String text, bool cursor_at_end)
{
    if (!m_is_editing)
        return;
    if (text != m_query)
        m_claimed_extension_input = {};

    bool had_completion = m_provenance == TextProvenance::InlineCompleted;
    bool had_preview = m_provenance == TextProvenance::RowPreview;
    auto previous_completion_suggestion = move(m_completion_suggestion);
    m_completion_suggestion = {};
    m_retained_engagement_input = {};

    m_provenance = TextProvenance::UserText;
    m_query = text;
    m_display_text = move(text);
    m_cursor_at_end = cursor_at_end;

    if (m_completion_suppression.has<SuppressionArmedByDelete>()) {
        // The user deleted part of the text; leave it alone until the query changes again.
        m_completion_suppression = m_query;
        if (had_completion || had_preview) {
            m_user_rejected_completion = true;
            // NB: Return now goes to the text as typed, so its row leads and is highlighted.
            if (m_popup_visible && m_popup_query_id.has_value() && m_popup_query == m_query) {
                move_typed_text_row_to_front(m_suggestions);
                // NB: The popup still shows the rows in their old order, and takes the new one with the final rows for
                //     the text, or when the user steps through the rows.
                m_popup_shows_current_suggestions = false;
                m_selection = index_of_typed_text_suggestion(m_query, m_suggestions).map([](auto index) {
                    return Selection { index, Selection::Origin::Automatic };
                });
                if (on_suggestions_change)
                    on_suggestions_change();
            }
        }
    } else if (auto const* suppressed_query = m_completion_suppression.get_pointer<String>(); suppressed_query && *suppressed_query != m_query) {
        m_completion_suppression = Empty {};
    }

    if (had_preview)
        m_user_rejected_completion = true;

    auto kept_completion = false;
    if (!completion_is_suppressed() && !m_is_suspended && previous_completion_suggestion.has_value()) {
        auto completion_index = index_of_suggestion(*previous_completion_suggestion, m_suggestions);
        auto completes_navigation = !completion_index.has_value() || is_navigation(m_suggestions[*completion_index]);
        if (suggestion_matches_query_exactly(m_query, *previous_completion_suggestion, completes_navigation)) {
            // The user typed out the whole suggestion; there is nothing left to complete.
        } else if (auto completion = inline_completion_for_suggestion(m_query, *previous_completion_suggestion, completes_navigation); !completion.is_empty()) {
            // The user typed further into the completion; keep it.
            apply_completion(previous_completion_suggestion.release_value(), move(completion));
            kept_completion = true;
        } else {
            // The user typed over the completion; Enter must now submit the text as typed.
            m_user_rejected_completion = true;
        }
    }

    // NB: Editing drops a row the user chose, unless they typed further into its completion. This comes last, since the
    //     chrome reads where Return goes when told.
    if (selection_is_explicit() && !kept_completion)
        set_selection({});

    start_query();
}

void Omnibox::start_query()
{
    ++m_next_query_id;
    VERIFY(m_next_query_id != 0);
    m_active_query_id = m_next_query_id;
    m_delivery_held_while_suspended = {};
    m_provider->query(*m_active_query_id, m_query, default_autocomplete_suggestion_limit);
}

void Omnibox::cursor_moved(bool cursor_at_end)
{
    if (!m_is_editing)
        return;
    m_cursor_at_end = cursor_at_end;

    if (cursor_at_end || m_provenance == TextProvenance::UserText)
        return;

    m_completion_suppression = m_query;
    m_user_rejected_completion = true;
    set_selection({});
    restore_query_display();
}

bool Omnibox::accept_completion()
{
    if (!m_is_editing || m_provenance != TextProvenance::InlineCompleted)
        return false;

    m_retained_engagement_input = m_query;
    adopt_display_text_as_query();
    m_completion_suppression = m_query;
    m_user_rejected_completion = false;
    m_cursor_at_end = true;
    set_display(m_query, {});
    start_query();
    return true;
}

void Omnibox::set_suspended(bool suspended)
{
    if (!m_is_editing)
        return;
    auto was_suspended = m_is_suspended;
    m_is_suspended = suspended;

    // NB: The rows that arrived while suspended are shown now, as one more delivery.
    if (was_suspended && !suspended) {
        auto held_delivery = exchange(m_delivery_held_while_suspended, {});
        // Another address bar may have taken ownership while this one was parked. Only then
        // are its extension row IDs stale. A context menu must keep the selection unchanged.
        bool has_extension_rows = (!m_suggestions.is_empty() && m_suggestions.first().source == AutocompleteSuggestionSource::Extension)
            || (held_delivery.has_value() && !held_delivery->suggestions.is_empty() && held_delivery->suggestions.first().source == AutocompleteSuggestionSource::Extension);
        if (has_extension_rows && m_provider->extension_input_needs_refresh()) {
            start_query();
            return;
        }
        if (held_delivery.has_value())
            received_suggestions(held_delivery->query_id, move(held_delivery->suggestions), held_delivery->kind);
    }
}

void Omnibox::will_delete_text()
{
    if (!m_is_editing)
        return;
    m_completion_suppression = SuppressionArmedByDelete {};
}

bool Omnibox::completion_is_suppressed() const
{
    auto const* suppressed_query = m_completion_suppression.get_pointer<String>();
    return suppressed_query && *suppressed_query == m_query;
}

bool Omnibox::selection_is_explicit() const
{
    return m_selection.has_value() && m_selection->origin == Selection::Origin::ExplicitChoice;
}

void Omnibox::received_suggestions(AutocompleteQueryID query_id, Vector<AutocompleteSuggestion> suggestions, AutocompleteResultKind kind)
{
    if (!m_is_editing || m_active_query_id != query_id)
        return;
    if (m_is_suspended) {
        m_delivery_held_while_suspended = HeldDelivery { query_id, move(suggestions), kind };
        return;
    }

    auto is_same_generation_refresh = m_popup_query_id == query_id;
    AutocompleteSuggestion const* previous_explicit_selection = nullptr;
    Optional<Selection::Origin> previous_selection_origin;
    if (is_same_generation_refresh && m_selection.has_value() && m_selection->origin != Selection::Origin::Automatic && m_selection->index < m_suggestions.size()) {
        previous_explicit_selection = &m_suggestions[m_selection->index];
        previous_selection_origin = m_selection->origin;
    }

    stabilize_automatic_default(suggestions, is_same_generation_refresh);
    move_typed_text_row_to_front(suggestions);

    Optional<size_t> preserved_selection;
    if (previous_explicit_selection)
        preserved_selection = index_of_suggestion(*previous_explicit_selection, suggestions);

    m_popup_query_id = query_id;
    m_popup_query = m_query;
    m_suggestions = move(suggestions);
    for (auto const& suggestion : m_suggestions) {
        if (suggestion.source == AutocompleteSuggestionSource::Extension && suggestion.text == m_query && suggestion.extension_load_serial.has_value()) {
            m_claimed_extension_input = ClaimedExtensionInput { suggestion.text, *suggestion.extension_load_serial };
            break;
        }
    }
    m_popup_shows_current_suggestions = false;
    // NB: The selection indexes the old rows, and the chrome may read it while a completion is shown below.
    m_selection = {};

    if (preserved_selection.has_value()) {
        // The fresh selection is published to the chrome by the popup repaint below, not via
        // on_selection_change, so it is assigned directly.
        m_selection = Selection { *preserved_selection, *previous_selection_origin };
        display_suggestion(*preserved_selection);
    } else if (previous_explicit_selection) {
        // A previewed or explicitly selected row that vanished must stop being displayed. Enter must
        // not silently fall through to a different automatic result.
        restore_query_display();
    } else {
        m_selection = update_completion_for_suggestions(m_suggestions).map([](auto index) {
            return Selection { index, Selection::Origin::Automatic };
        });
    }

    if (m_suggestions.is_empty()) {
        m_popup_visible = false;
        m_selection = {};
        restore_query_display();
        // NB: The chrome is told even if the popup was closed, since the editing icon may change.
        if (on_suggestions_change)
            on_suggestions_change();
    } else {
        // Repaint even when the popup is already visible: the rows changed under it.
        m_popup_visible = true;
        if (on_suggestions_change)
            on_suggestions_change();
    }

    // NB: The popup keeps the rows it shows until the final ones arrive, rather than showing each delivery on the way.
    if (kind == AutocompleteResultKind::Final)
        present_popup();
    else
        show_typed_text_in_popup();
}

// When Return goes to the text as typed, because the user rejected a completion or because the top row may not be
// selected automatically, the row for that text comes first. The highlighted row is then always the top row.
void Omnibox::move_typed_text_row_to_front(Vector<AutocompleteSuggestion>& suggestions) const
{
    auto top_row_is_not_automatic = !suggestions.is_empty() && !suggestions.first().can_be_automatically_selected;
    if (!return_goes_to_typed_text_regardless_of_suggestions() && !top_row_is_not_automatic)
        return;
    if (auto index = index_of_typed_text_suggestion(m_query, suggestions); index.has_value())
        move_suggestion_to_front(suggestions, *index);
}

bool Omnibox::return_goes_to_typed_text_regardless_of_suggestions() const
{
    return m_user_rejected_completion && completion_is_suppressed();
}

void Omnibox::stabilize_automatic_default(Vector<AutocompleteSuggestion>& suggestions, bool is_same_generation_refresh) const
{
    auto challenger_index = index_of_automatic_default(suggestions);
    if (!challenger_index.has_value())
        return;
    auto const& challenger = suggestions[*challenger_index];
    if (challenger.is_visited_host)
        return;

    // Forward typing may carry a completion into a new generation. Keep it only while it remains a
    // valid default and inline candidate, and is within the inline hysteresis margin of the best
    // inline candidate. A materially better non-inline default clears the completion instead.
    auto has_explicit_selection = is_same_generation_refresh
        && m_selection.has_value()
        && m_selection->origin != Selection::Origin::Automatic;
    if (!has_explicit_selection && m_completion_suggestion.has_value()) {
        auto completion_index = index_of_suggestion(*m_completion_suggestion, suggestions);
        if (completion_index.has_value()) {
            auto const& completion_candidate = suggestions[*completion_index];
            if (completion_candidate.can_be_automatically_selected
                && completion_candidate.can_be_inline_completed
                && challenger.can_be_inline_completed
                && !inline_completion_for_suggestion(m_query, completion_candidate.text, is_navigation(completion_candidate)).is_empty()) {
                auto best_inline_relevance = completion_candidate.relevance;
                for (auto const& suggestion : suggestions) {
                    if (suggestion.can_be_inline_completed)
                        best_inline_relevance = max(best_inline_relevance, suggestion.relevance);
                }
                if (static_cast<i64>(completion_candidate.relevance) + 150 >= best_inline_relevance) {
                    move_suggestion_to_front(suggestions, *completion_index);
                    return;
                }
            }
        }
    }

    if (!is_same_generation_refresh)
        return;

    auto previous_default_index = index_of_automatic_default(m_suggestions);
    if (!previous_default_index.has_value())
        return;
    auto incumbent_index = index_of_suggestion(m_suggestions[*previous_default_index], suggestions);
    if (!incumbent_index.has_value() || !suggestions[*incumbent_index].can_be_automatically_selected)
        return;

    if (!challenger_is_materially_better(challenger, suggestions[*incumbent_index]))
        move_suggestion_to_front(suggestions, *incumbent_index);
}

// Decides which row the popup should select for freshly received suggestions, and applies or clears the
// inline completion accordingly. Row 0 drives both the highlight and (if its text prefix-matches the query)
// the completion preview: the user-visible rule is "the top row is the default action".
Optional<size_t> Omnibox::update_completion_for_suggestions(Vector<AutocompleteSuggestion> const& suggestions)
{
    if (!m_cursor_at_end)
        return {};

    if (suggestions.is_empty())
        return {};

    // NB: Return goes to the text as typed here, so its row is highlighted, if there is one.
    if (return_goes_to_typed_text_regardless_of_suggestions() || !suggestions.first().can_be_automatically_selected) {
        restore_query_display();
        return index_of_typed_text_suggestion(m_query, suggestions);
    }

    // A literal URL always wins: no completion, restore the typed text.
    if (suggestions.first().source == AutocompleteSuggestionSource::LiteralURL) {
        restore_query_display();
        return 0;
    }

    if (!suggestions.first().can_be_inline_completed) {
        restore_query_display();
        return 0;
    }

    // Backspace suppression: the user just deleted into this query, so don't re-apply a completion, but
    // still honor the "highlight the top row" rule.
    if (completion_is_suppressed()) {
        restore_query_display();
        return 0;
    }

    // stabilize_automatic_default() moves a preserved completion to row 0 so the displayed suffix and
    // Enter action can never refer to different candidates.
    if (m_completion_suggestion.has_value() && suggestions.first().text == *m_completion_suggestion) {
        if (auto completion = inline_completion_for_suggestion(m_query, *m_completion_suggestion, is_navigation(suggestions.first())); !completion.is_empty()) {
            apply_completion(*m_completion_suggestion, move(completion));
            return 0;
        }
    }

    if (auto completion = inline_completion_for_suggestion(m_query, suggestions.first().text, is_navigation(suggestions.first())); !completion.is_empty()) {
        apply_completion(suggestions.first().text, move(completion));
        return 0;
    }

    // Row 0 does not prefix-match the query: clear any stale completion, restore the typed text, and
    // still highlight row 0.
    restore_query_display();
    return 0;
}

void Omnibox::return_pressed()
{
    if (!m_is_editing || m_display_text.is_empty())
        return;

    if (!m_popup_visible) {
        commit_verbatim(m_query);
        return;
    }

    if (auto index = suggestion_index_for_return(); index.has_value()) {
        auto was_explicit = selection_is_explicit() && m_selection->index == *index;
        commit_suggestion(m_suggestions[*index], true, was_explicit);
        return;
    }

    auto query = m_query;
    restore_query_display();
    close_popup();
    commit_verbatim(move(query));
}

Optional<size_t> Omnibox::suggestion_index_for_return() const
{
    if (!m_popup_visible)
        return {};

    // NB: Every key press checks that a completion on display still extends the text, so Return goes to it even
    //     while rows load.
    auto index_of_completion_on_display = [&] -> Optional<size_t> {
        if (is_inline_completed() && m_completion_suggestion.has_value())
            return index_of_suggestion(*m_completion_suggestion, m_suggestions);
        return {};
    };

    if (!m_selection.has_value())
        return index_of_completion_on_display();

    if (selection_is_explicit())
        return m_selection->index;

    // The user edited or deleted a completion, so submit the text as typed instead of the popup's
    // automatically selected row. Rows the user chose deliberately still win.
    if (m_user_rejected_completion) {
        auto const& selected = m_suggestions[m_selection->index];
        // NB: The row for the text as typed is where Return goes, such as to choose a search engine when there is none.
        if (selected.is_verbatim && m_popup_query_id.has_value() && m_popup_query == m_query)
            return m_selection->index;
        if (m_popup_query_id == m_active_query_id && !completion_is_suppressed() && selected.text != m_query)
            return m_selection->index;
        return {};
    }

    // Results must never delay Enter or activate after the user has moved on. If the visible rows are
    // stale, commit the exact current input through the browser's normal URL-or-search resolution.
    if (m_popup_query_id == m_active_query_id)
        return m_selection->index;
    return index_of_completion_on_display();
}

Optional<AutocompleteSuggestion const&> Omnibox::suggestion_for_return() const
{
    auto index = suggestion_index_for_return();
    if (!index.has_value())
        return {};
    return m_suggestions[*index];
}

// The chrome dismissed the popup without a key press (for example a click elsewhere in the window).
void Omnibox::popup_dismissed()
{
    if (!m_is_editing || (!m_popup_visible && !m_popup.is_visible))
        return;

    restore_query_display();
    abandon_popup_session();
}

Omnibox::EscapeAction Omnibox::escape_pressed()
{
    if (!m_is_editing || (!m_popup_visible && !m_popup.is_visible))
        return EscapeAction::EndEditing;

    if (m_provenance == TextProvenance::InlineCompleted && !selection_is_explicit())
        m_completion_suppression = m_query;
    restore_query_display();

    abandon_popup_session();
    return EscapeAction::ClosedPopup;
}

// The user walked away from the popup (Escape or a click elsewhere). Invalidate the active generation
// before canceling its provider work so buffered deliveries cannot reopen the popup.
void Omnibox::abandon_popup_session()
{
    m_user_rejected_completion = false;
    m_active_query_id = {};
    m_delivery_held_while_suspended = {};
    close_popup();
    // Closing just the list leaves an extension keyword active until the user edits it away,
    // accepts the text or leaves the field.
    if (m_suggestions.is_empty() || m_suggestions.first().source != AutocompleteSuggestionSource::Extension || m_popup_query != m_query)
        m_provider->cancel();
}

bool Omnibox::select_next_suggestion()
{
    return select_adjacent_suggestion(StepDirection::Next);
}

bool Omnibox::select_previous_suggestion()
{
    return select_adjacent_suggestion(StepDirection::Previous);
}

bool Omnibox::select_adjacent_suggestion(StepDirection direction)
{
    if (!m_is_editing || m_suggestions.is_empty())
        return false;

    // When reopening the list, ask the extension again. Results from the previous callback
    // are no longer current, and may have changed while the list was closed.
    if (!m_popup_visible && m_suggestions.first().source == AutocompleteSuggestionSource::Extension) {
        start_query();
        return true;
    }

    auto count = m_suggestions.size();
    auto step = direction == StepDirection::Next ? 1 : count - 1;
    auto index = direction == StepDirection::Next ? 0 : count - 1;
    if (!m_popup_visible) {
        show_popup();
    } else {
        if (m_selection.has_value())
            index = (m_selection->index + step) % count;
        // NB: The user steps through the suggestions as they are now, so the popup shows them without waiting for the
        //     final ones.
        if (!m_popup_shows_current_suggestions || !m_popup.is_visible)
            present_popup();
    }

    highlight_suggestion(index, Selection::Origin::ExplicitChoice);
    return true;
}

bool Omnibox::delete_selected_suggestion()
{
    if (!m_popup_visible || !m_selection.has_value() || m_popup_query_id != m_active_query_id)
        return false;
    auto index = m_selection->index;
    auto const& row = m_suggestions[index];
    if (row.source != AutocompleteSuggestionSource::Extension || !row.extension_suggestion_id)
        return false;
    if (row.is_deletable) {
        // Keep the following row selected, or the preceding one for the last row. The first
        // row is always the user's own input and cannot be deleted.
        m_provider->delete_extension_suggestion(row.extension_suggestion_id);
        highlight_suggestion(index + 1 < m_suggestions.size() ? index + 1 : index - 1, Selection::Origin::ExplicitChoice);
    }
    return true;
}

void Omnibox::suggestion_clicked(size_t popup_row_index)
{
    if (!m_is_editing || popup_row_index >= m_popup.suggestions.size())
        return;

    // NB: The click goes to the row the popup shows, even if newer suggestions have arrived that it does not show yet.
    commit_suggestion(m_popup.suggestions[popup_row_index], true, true);
}

void Omnibox::highlight_suggestion(size_t suggestion_index, Selection::Origin origin)
{
    set_selection(Selection { suggestion_index, origin });

    display_suggestion(suggestion_index);
}

void Omnibox::display_suggestion(size_t suggestion_index)
{
    VERIFY(suggestion_index < m_suggestions.size());

    auto const& suggestion_text = m_suggestions[suggestion_index].text;
    auto navigates = is_navigation(m_suggestions[suggestion_index]);

    if (suggestion_matches_query_exactly(m_query, suggestion_text, navigates)) {
        restore_query_display();
        return;
    }

    if (auto completion = inline_completion_for_suggestion(m_query, suggestion_text, navigates); !completion.is_empty()) {
        apply_completion(suggestion_text, move(completion));
        return;
    }

    if (auto decoded_form = decoded_form_of_suggestion(suggestion_text); navigates && decoded_form.has_value()) {
        apply_preview(decoded_form.release_value());
        return;
    }
    apply_preview(suggestion_text);
}

void Omnibox::commit_suggestion(AutocompleteSuggestion suggestion, bool should_record_engagement, bool was_explicit)
{
    if (suggestion.source == AutocompleteSuggestionSource::Extension) {
        accept_extension_input(suggestion.text, suggestion.extension_load_serial, suggestion.extension_suggestion_id);
        return;
    }
    auto destination_kind = suggestion.source == AutocompleteSuggestionSource::Search
        ? OmniboxDestinationKind::Search
        : OmniboxDestinationKind::URL;
    // NB: Going to choose a search engine is not where the query leads, so it is not learned from.
    if (should_record_engagement && suggestion.source != AutocompleteSuggestionSource::ChooseSearchEngine) {
        m_provider->record_engagement({
            .input = m_retained_engagement_input.value_or(m_query),
            .destination_kind = destination_kind,
            .destination = suggestion.text,
            .was_explicit = was_explicit,
        });
    }
    commit_suggestion_text(move(suggestion.text), destination_kind);
}

void Omnibox::commit_suggestion_text(String text, OmniboxDestinationKind destination_kind)
{
    m_provenance = TextProvenance::UserText;
    m_completion_suggestion = {};
    m_query = text;
    set_display(text, {});
    close_popup();
    commit(move(text), destination_kind);
}

bool Omnibox::accept_extension_input(String const& text, Optional<u64> load_serial, u64 suggestion_id)
{
    if (!m_provider->accept_extension_input(text, load_serial, suggestion_id))
        return false;
    close_popup();
    if (on_extension_input_accepted)
        on_extension_input_accepted();
    return true;
}

void Omnibox::commit_verbatim(String text)
{
    Optional<u64> load_serial;
    if (m_claimed_extension_input.has_value() && m_claimed_extension_input->text == text)
        load_serial = m_claimed_extension_input->load_serial;
    if (accept_extension_input(text, load_serial))
        return;
    auto destination_kind = classify_user_input(text).classification != UserInputClassification::Search
        ? OmniboxDestinationKind::URL
        : OmniboxDestinationKind::Search;
    m_provider->record_engagement({
        .input = m_retained_engagement_input.value_or(text),
        .destination_kind = destination_kind,
        .destination = text,
        .was_explicit = false,
    });
    commit(move(text), destination_kind);
}

void Omnibox::adopt_display_text_as_query()
{
    m_provenance = TextProvenance::UserText;
    m_completion_suggestion = {};
    if (m_query != m_display_text)
        m_claimed_extension_input = {};
    m_query = m_display_text;
}

void Omnibox::apply_completion(String suggestion_text, String completion_text)
{
    auto completion_start = m_query.bytes_as_string_view().length();

    m_provenance = TextProvenance::InlineCompleted;
    m_completion_suggestion = move(suggestion_text);

    // A fresh automatic completion is visible from here on, so Enter must activate it instead of
    // submitting previously edited text.
    m_user_rejected_completion = false;

    if (m_display_text == completion_text)
        return;
    set_display(move(completion_text), completion_start);
}

Omnibox::EditingIcon Omnibox::editing_icon() const
{
    static constexpr EditingIcon search_icon { .kind = EditingIcon::Kind::Search, .favicon_png = {} };

    // An empty field is a place to search from.
    if (m_display_text.is_empty())
        return search_icon;

    if (auto suggestion = suggestion_for_return(); suggestion.has_value()) {
        if (suggestion->source == AutocompleteSuggestionSource::Extension)
            return { .kind = EditingIcon::Kind::Extension, .favicon_png = {} };
        if (suggestion->source == AutocompleteSuggestionSource::Search || suggestion->source == AutocompleteSuggestionSource::ChooseSearchEngine)
            return search_icon;
        Optional<ByteBuffer const&> favicon_png;
        if (suggestion->favicon_png.has_value())
            favicon_png = *suggestion->favicon_png;
        return { .kind = EditingIcon::Kind::Page, .favicon_png = favicon_png };
    }

    // NB: The icon is asked for several times per key press, and classifying looks at the file system.
    if (!m_query_classification.has_value() || m_query_classification->query != m_query)
        m_query_classification = QueryClassification { m_query, classify_user_input(m_query).classification == UserInputClassification::Search };
    if (m_query_classification->is_search)
        return search_icon;
    return { .kind = EditingIcon::Kind::Page, .favicon_png = {} };
}

Optional<String> Omnibox::completion_title() const
{
    if (m_provenance != TextProvenance::InlineCompleted || !m_completion_suggestion.has_value())
        return {};
    for (auto const& suggestion : m_suggestions) {
        if (suggestion.text == *m_completion_suggestion && suggestion.title.has_value() && !suggestion.title->is_empty())
            return suggestion.title;
    }
    return {};
}

void Omnibox::apply_preview(String suggestion_text)
{
    m_provenance = TextProvenance::RowPreview;
    m_completion_suggestion = {};

    if (m_display_text == suggestion_text)
        return;
    set_display(move(suggestion_text), 0);
}

// Drops any completion or preview and puts the typed query back on display. A no-op when the user's own
// text is already showing, so callers need not check the provenance first.
void Omnibox::restore_query_display()
{
    m_provenance = TextProvenance::UserText;
    m_completion_suggestion = {};

    if (m_display_text == m_query)
        return;
    set_display(m_query, {});
}

void Omnibox::set_display(String text, Optional<size_t> selection_start)
{
    m_display_text = move(text);
    if (on_display_change)
        on_display_change({ .text = m_display_text, .selection_start = selection_start });
}

void Omnibox::show_popup()
{
    if (m_popup_visible)
        return;

    m_popup_visible = true;
    if (on_suggestions_change)
        on_suggestions_change();
    present_popup();
}

// Hides the popup; the rows are kept so the arrow keys can bring it back.
void Omnibox::close_popup()
{
    if (m_popup_visible) {
        m_popup_visible = false;
        m_selection = {};
        if (on_suggestions_change)
            on_suggestions_change();
    }

    // NB: The popup may still show older rows while the suggestions it waits for are none at all.
    if (m_popup.is_visible) {
        m_popup.is_visible = false;
        m_popup.selected_suggestion = {};
        if (on_popup_change)
            on_popup_change();
    }
}

// Has the popup show the suggestions as they are now.
// The row for the text as typed does not depend on what the text brings up, so the popup shows the one for the current
// text as soon as there is one, in the place of the one it has. Its other rows wait for the final ones.
void Omnibox::show_typed_text_in_popup()
{
    if (!m_popup.is_visible || m_popup_typed_text == m_query)
        return;
    auto current_row = index_of_typed_text_suggestion(m_query, m_suggestions);
    auto shown_row = index_of_typed_text_suggestion(m_popup_typed_text, m_popup.suggestions);
    if (!current_row.has_value() || !shown_row.has_value())
        return;
    m_popup.suggestions[*shown_row] = m_suggestions[*current_row];
    m_popup_typed_text = m_query;
    if (on_popup_change)
        on_popup_change();
}

void Omnibox::present_popup()
{
    m_popup.is_visible = m_popup_visible;
    m_popup.suggestions = m_suggestions;
    m_popup.selected_suggestion = selected_suggestion();
    m_popup_typed_text = m_popup_query;
    m_popup_shows_current_suggestions = true;
    if (on_popup_change)
        on_popup_change();
}

void Omnibox::set_selection(Optional<Selection> selection)
{
    bool index_changed = selection.map([](auto const& s) { return s.index; }) != selected_suggestion();
    m_selection = move(selection);
    // NB: A row of older suggestions has another index, and the popup takes the selection along with the final ones.
    if (m_popup_shows_current_suggestions)
        m_popup.selected_suggestion = selected_suggestion();
    if (index_changed && on_selection_change)
        on_selection_change();
}

void Omnibox::commit(String text, OmniboxDestinationKind destination_kind)
{
    m_destination_kind_for_last_commit = destination_kind;
    if (on_commit)
        on_commit(move(text));
}

void Omnibox::navigate_directly_to_query(String text)
{
    m_query = text;
    m_claimed_extension_input = {};
    m_retained_engagement_input = {};
    abandon_popup_session();
    commit_verbatim(move(text));
}

String Omnibox::text_for_paste_and_go_action(String const& clipboard_text, bool has_search_engine_enabled)
{
    auto display_text = clipboard_text.code_points().length() > 45
        ? MUST(String::formatted("{}…", clipboard_text.code_points().unicode_substring_view(0, 45)))
        : clipboard_text;

    bool clipboard_holds_url = !clipboard_text.is_empty() && WebView::location_looks_like_url(clipboard_text);
    if (clipboard_holds_url || !has_search_engine_enabled)
        return MUST(String::formatted("Paste and Go to {}", display_text));

    return MUST(String::formatted("Paste and Search for '{}'", display_text));
}

}
