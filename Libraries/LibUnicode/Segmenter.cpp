/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/GenericShorthands.h>
#include <AK/OwnPtr.h>
#include <AK/Utf16View.h>
#include <AK/kmalloc.h>
#include <LibUnicode/CharacterTypes.h>
#include <LibUnicode/ICU.h>
#include <LibUnicode/Locale.h>
#include <LibUnicode/Segmenter.h>

#include <unicode/brkiter.h>
#include <unicode/utext.h>
#include <unicode/utf8.h>

namespace Unicode {

// Fast path segmenter for ASCII text where every character is its own grapheme.
// This avoids all ICU overhead for the common case of ASCII-only text.
class AsciiGraphemeSegmenter : public Segmenter {
public:
    explicit AsciiGraphemeSegmenter(size_t length)
        : Segmenter(SegmenterGranularity::Grapheme)
        , m_length(length)
    {
    }

    virtual ~AsciiGraphemeSegmenter() override = default;

    virtual NonnullOwnPtr<Segmenter> clone() const override
    {
        return make<AsciiGraphemeSegmenter>(m_length);
    }

    virtual size_t memory_size() const override { return 0; }

    virtual void set_segmented_text(String text) override
    {
        m_length = text.byte_count();
    }

    virtual void set_segmented_text(Utf16View const& text) override
    {
        m_length = text.length_in_code_units();
    }

    virtual size_t current_boundary() override
    {
        return m_current;
    }

    virtual Optional<size_t> previous_boundary(size_t index, Inclusive inclusive) override
    {
        if (inclusive == Inclusive::Yes && index <= m_length)
            return index;
        if (index == 0)
            return {};
        return index - 1;
    }

    virtual Optional<size_t> next_boundary(size_t index, Inclusive inclusive) override
    {
        if (inclusive == Inclusive::Yes && index <= m_length)
            return index;
        if (index >= m_length)
            return {};
        return index + 1;
    }

    virtual void for_each_boundary(String text, SegmentationCallback callback) override
    {
        set_segmented_text(move(text));
        for_each_boundary_impl(callback);
    }

    virtual void for_each_boundary(Utf16View const& text, SegmentationCallback callback) override
    {
        set_segmented_text(text);
        for_each_boundary_impl(callback);
    }

    virtual bool is_current_boundary_word_like() const override
    {
        return false;
    }

private:
    void for_each_boundary_impl(SegmentationCallback& callback)
    {
        for (size_t i = 0; i <= m_length; ++i) {
            if (callback(i) == IterationDecision::Break)
                return;
        }
    }

    size_t m_length { 0 };
    size_t m_current { 0 };
};

static bool can_use_ascii_line_breaking_fast_path(ReadonlyBytes bytes)
{
    return all_of(bytes, [](u8 byte) { return is_ascii_printable(byte) || is_ascii_space(byte); });
}

// UAX#14 line-break classes that occur in printable ASCII plus ASCII whitespace.
// https://www.unicode.org/reports/tr14/#Table1
enum class AsciiLineBreakClass : u8 {
    AL, // Alphabetic (alphabets and regular symbols)
    BA, // Break After (TAB, '|')
    BK, // Mandatory Break (VT, FF)
    CL, // Close Punctuation ('}')
    CP, // Close Parenthesis (')', ']')
    CR, // Carriage Return
    EX, // Exclamation/Interrogation ('!', '?')
    HY, // Hyphen ('-')
    IS, // Infix Numeric Separator (',', '.', ':', ';')
    LF, // Line Feed
    NU, // Numeric (digits)
    OP, // Open Punctuation ('(', '[', '{')
    PO, // Postfix Numeric ('%')
    PR, // Prefix Numeric ('$', '+', '\\')
    QU, // Quotation ('"', '\'')
    SP, // Space
    SY, // Symbols Allowing Break After ('/')
};

static constexpr AsciiLineBreakClass classify_ascii_byte(u8 byte)
{
    using enum AsciiLineBreakClass;
    switch (byte) {
    case '\t':
    case '|':
        return BA;
    case '\n':
        return LF;
    case '\v':
    case '\f':
        return BK;
    case '\r':
        return CR;
    case ' ':
        return SP;
    case '!':
    case '?':
        return EX;
    case '"':
    case '\'':
        return QU;
    case '$':
    case '+':
    case '\\':
        return PR;
    case '%':
        return PO;
    case '(':
    case '[':
    case '{':
        return OP;
    case ')':
    case ']':
        return CP;
    case ',':
    case '.':
    case ':':
    case ';':
        return IS;
    case '-':
        return HY;
    case '/':
        return SY;
    case '}':
        return CL;
    default:
        return is_ascii_digit(byte) ? NU : AL;
    }
}

static void mark_ascii_numeric_expression_interiors(ReadonlyBytes text, Vector<bool>& interior_of_numeric_expression)
{
    // Identify spans matching UAX#14 LB25's numeric-expression grammar:
    //     (PR | PO)? (OP | HY)? IS? NU (NU | SY | IS)* (CL | CP)? (PR | PO)?
    // Positions strictly inside such a span are kept atomic by LB25 — positions at the very start or end of a span are
    // governed by surrounding rules so adjacent numeric expressions can still break apart.

    using enum AsciiLineBreakClass;
    interior_of_numeric_expression.clear_with_capacity();
    interior_of_numeric_expression.resize(text.size() + 1);

    size_t i = 0;
    while (i < text.size()) {
        if (classify_ascii_byte(text[i]) != NU) {
            ++i;
            continue;
        }

        // Walk the prefix backwards: NU is preceded by an optional IS, then optional OP/HY, then optional PR/PO.
        size_t start = i;
        if (start > 0 && classify_ascii_byte(text[start - 1]) == IS)
            --start;
        if (start > 0 && first_is_one_of(classify_ascii_byte(text[start - 1]), OP, HY))
            --start;
        if (start > 0 && first_is_one_of(classify_ascii_byte(text[start - 1]), PR, PO))
            --start;

        // Walk the body and suffix forward: NU (NU | SY | IS)* (CL | CP)? (PR | PO)?
        size_t end = i + 1;
        while (end < text.size() && first_is_one_of(classify_ascii_byte(text[end]), NU, SY, IS))
            ++end;
        if (end < text.size() && first_is_one_of(classify_ascii_byte(text[end]), CL, CP))
            ++end;
        if (end < text.size() && first_is_one_of(classify_ascii_byte(text[end]), PR, PO))
            ++end;

        // Mark positions strictly between `start` and `end` as interior. Position `start` and position `end`
        // are left alone so adjacent expressions can still break against each other.
        for (size_t position = start + 1; position < end; ++position)
            interior_of_numeric_expression[position] = true;

        i = end;
    }
}

static void compute_ascii_line_boundaries(ReadonlyBytes text, Vector<bool>& is_boundary)
{
    // Compute soft and mandatory line-break opportunities for ASCII text following UAX#14: https://www.unicode.org/reports/tr14/)
    // Only the rules whose left- and right-hand classes can occur in printable ASCII plus ASCII whitespace are
    // implemented.
    using enum AsciiLineBreakClass;

    is_boundary.clear_with_capacity();
    is_boundary.resize(text.size() + 1);
    is_boundary[0] = true;
    if (text.is_empty())
        return;
    is_boundary[text.size()] = true;

    // LB25: precompute positions interior to numeric expressions.
    Vector<bool> interior_of_numeric_expression;
    mark_ascii_numeric_expression_interiors(text, interior_of_numeric_expression);

    // LB14 state: have we just seen `OP SP*` (with no intervening non-SP)?
    bool in_op_sp_run = false;

    for (size_t i = 1; i < text.size(); ++i) {
        auto previous_class = classify_ascii_byte(text[i - 1]);
        auto current_class = classify_ascii_byte(text[i]);

        // LB5: CR × LF; CR ! ; LF ! .
        if (previous_class == CR && current_class == LF) {
            is_boundary[i] = false;
            continue;
        }
        // LB4: BK ! .  LB5 (continued): CR ! and LF ! .
        if (first_is_one_of(previous_class, BK, CR, LF)) {
            is_boundary[i] = true;
            in_op_sp_run = false;
            continue;
        }
        // LB6: × ( BK | CR | LF ).
        if (first_is_one_of(current_class, BK, CR, LF)) {
            is_boundary[i] = false;
            continue;
        }

        // LB14 trigger: `OP` starts an `OP SP*` run that suppresses breaks until the next non-SP.
        if (previous_class == OP)
            in_op_sp_run = true;

        // LB7: × SP. The OP-SP* run is preserved across spaces.
        if (current_class == SP) {
            is_boundary[i] = false;
            continue;
        }

        // LB14: OP SP* × (no break after OP, even across intervening spaces).
        if (in_op_sp_run) {
            is_boundary[i] = false;
            in_op_sp_run = false;
            continue;
        }

        // LB13: × CL × CP × EX × SY (IS is handled by LB15c/d below).
        if (first_is_one_of(current_class, CL, CP, EX, SY)) {
            is_boundary[i] = false;
            continue;
        }

        // LB15d: do not break before IS unless preceded by SP, and even then only when SP IS is followedby NU.
        if (current_class == IS) {
            if (previous_class != SP) {
                is_boundary[i] = false;
                continue;
            }
            auto next_class = i + 1 < text.size() ? classify_ascii_byte(text[i + 1]) : AL;
            bool next_forces_break = i + 1 < text.size() && next_class == NU;
            if (!next_forces_break) {
                is_boundary[i] = false;
                continue;
            }
            // Fall through: SP × IS NU → break before IS (per LB15c "leading decimal point").
            is_boundary[i] = true;
            continue;
        }

        // LB18: SP ÷ (default break opportunity after spaces).
        if (previous_class == SP) {
            is_boundary[i] = true;
            continue;
        }

        // LB19: × QU; QU × (treat ASCII straight quotes as ambiguous QU).
        if (current_class == QU || previous_class == QU) {
            is_boundary[i] = false;
            continue;
        }

        // LB20a: do not break between a hyphen and a following letter when the hyphen comes at the start of a line -
        // that is, at the start of the text, after a space, or after a forced break.
        if (previous_class == HY && current_class == AL) {
            bool hy_starts_line = i == 1;
            if (!hy_starts_line && i >= 2)
                hy_starts_line = first_is_one_of(classify_ascii_byte(text[i - 2]), SP, BK, CR, LF);
            if (hy_starts_line) {
                is_boundary[i] = false;
                continue;
            }
        }

        // LB21: × BA; × HY (break-before suppression for BA and HY).
        if (first_is_one_of(current_class, BA, HY)) {
            is_boundary[i] = false;
            continue;
        }

        // LB23: AL × NU; NU × AL.
        if ((previous_class == AL && current_class == NU) || (previous_class == NU && current_class == AL)) {
            is_boundary[i] = false;
            continue;
        }

        // LB24: (PR | PO) × AL; AL × (PR | PO).
        if ((first_is_one_of(previous_class, PR, PO) && current_class == AL)
            || (previous_class == AL && first_is_one_of(current_class, PR, PO))) {
            is_boundary[i] = false;
            continue;
        }

        // LB25: positions strictly inside a numeric expression are kept atomic.
        if (interior_of_numeric_expression[i]) {
            is_boundary[i] = false;
            continue;
        }

        // LB28: AL × AL.
        if (previous_class == AL && current_class == AL) {
            is_boundary[i] = false;
            continue;
        }

        // LB29: IS × AL.
        if (previous_class == IS && current_class == AL) {
            is_boundary[i] = false;
            continue;
        }

        // LB30: (AL | NU) × OP; CP × (AL | NU). All ASCII OP/CP characters are non-East-Asian.
        if (current_class == OP && first_is_one_of(previous_class, AL, NU)) {
            is_boundary[i] = false;
            continue;
        }
        if (previous_class == CP && first_is_one_of(current_class, AL, NU)) {
            is_boundary[i] = false;
            continue;
        }

        // LB31: ÷ (default).
        is_boundary[i] = true;
    }
}

// Implements UAX#14 line breaking rules for ASCII text: https://www.unicode.org/reports/tr14/tr14-39.html
class AsciiLineSegmenter : public Segmenter {
public:
    AsciiLineSegmenter()
        : Segmenter(SegmenterGranularity::Line)
    {
    }

    virtual ~AsciiLineSegmenter() override = default;

    virtual NonnullOwnPtr<Segmenter> clone() const override
    {
        return make<AsciiLineSegmenter>();
    }

    virtual size_t memory_size() const override { return m_is_boundary.capacity() * sizeof(bool); }

    virtual void set_segmented_text(String text) override
    {
        apply(text.bytes());
    }

    virtual void set_segmented_text(Utf16View const& text) override
    {
        VERIFY(text.has_ascii_storage());
        auto span = text.ascii_span();
        apply({ span.data(), span.size() });
    }

    virtual size_t current_boundary() override
    {
        return m_current;
    }

    virtual Optional<size_t> previous_boundary(size_t index, Inclusive inclusive) override
    {
        if (inclusive == Inclusive::Yes && index <= text_size() && is_boundary(index))
            return index;
        if (index == 0)
            return {};
        size_t i = min(index, text_size() + 1);
        while (i > 0) {
            --i;
            if (is_boundary(i))
                return i;
        }
        return {};
    }

    virtual Optional<size_t> next_boundary(size_t index, Inclusive inclusive) override
    {
        if (inclusive == Inclusive::Yes && index <= text_size() && is_boundary(index))
            return index;
        if (index >= text_size())
            return {};
        for (size_t i = index + 1; i <= text_size(); ++i) {
            if (is_boundary(i))
                return i;
        }
        return {};
    }

    virtual void for_each_boundary(String text, SegmentationCallback callback) override
    {
        if (text.is_empty())
            return;
        set_segmented_text(move(text));
        iterate(callback);
    }

    virtual void for_each_boundary(Utf16View const& text, SegmentationCallback callback) override
    {
        if (text.is_empty())
            return;
        set_segmented_text(text);
        iterate(callback);
    }

    virtual bool is_current_boundary_word_like() const override
    {
        return false;
    }

private:
    void apply(ReadonlyBytes bytes)
    {
        VERIFY(can_use_ascii_line_breaking_fast_path(bytes));
        compute_ascii_line_boundaries(bytes, m_is_boundary);
        m_current = 0;
    }

    size_t text_size() const { return m_is_boundary.size() - 1; }

    bool is_boundary(size_t index) const
    {
        VERIFY(index < m_is_boundary.size());
        return m_is_boundary[index];
    }

    void iterate(SegmentationCallback& callback)
    {
        for (size_t i = 0; i <= text_size(); ++i) {
            if (!m_is_boundary[i])
                continue;
            m_current = i;
            if (callback(i) == IterationDecision::Break)
                return;
        }
    }

    Vector<bool> m_is_boundary;
    size_t m_current { 0 };
};

// What ICU allocates for a break iterator of each granularity that has segmented some text, and for a clone of one.
// TestICUMemory checks these against ICU's allocations.
static constexpr size_t icu_memory_size_of_break_iterator(SegmenterGranularity segmenter_granularity)
{
    switch (segmenter_granularity) {
    case SegmenterGranularity::Grapheme:
        return 4 * KiB;
    case SegmenterGranularity::Line:
        return 13 * KiB;
    case SegmenterGranularity::Sentence:
        return 4 * KiB + 512;
    case SegmenterGranularity::Word:
        return 6 * KiB + 512;
    }
    VERIFY_NOT_REACHED();
}
static constexpr size_t cloned_break_iterator_icu_memory_size = 1 * KiB + 512;

class SegmenterImpl : public Segmenter {
public:
    SegmenterImpl(NonnullOwnPtr<icu::BreakIterator> segmenter, SegmenterGranularity segmenter_granularity, size_t icu_memory_size)
        : Segmenter(segmenter_granularity)
        , m_segmenter(move(segmenter))
        , m_icu_memory_size(icu_memory_size)
    {
    }

    virtual ~SegmenterImpl() override = default;

    virtual NonnullOwnPtr<Segmenter> clone() const override
    {
        return make<SegmenterImpl>(adopt_own(*m_segmenter->clone()), m_segmenter_granularity, cloned_break_iterator_icu_memory_size);
    }

    virtual size_t memory_size() const override
    {
        return m_icu_memory_size
            + m_segmented_text.visit(
                [](Empty) -> size_t { return 0; },
                [](String const& text) -> size_t { return text.byte_count(); },
                [](icu::UnicodeString const& text) -> size_t { return static_cast<size_t>(text.getCapacity()) * sizeof(UChar); });
    }

    virtual void set_segmented_text(String text) override
    {
        UErrorCode status = U_ZERO_ERROR;

        m_segmented_text = move(text);
        auto view = m_segmented_text.get<String>().bytes_as_string_view();

        UText utext = UTEXT_INITIALIZER;
        utext_openUTF8(&utext, view.characters_without_null_termination(), icu_length(view.length()), &status);
        verify_icu_success(status);

        m_segmenter->setText(&utext, status);
        verify_icu_success(status);

        utext_close(&utext);
    }

    virtual void set_segmented_text(Utf16View const& text) override
    {
        if (text.has_ascii_storage()) {
            set_segmented_text(MUST(text.to_utf8()));
            return;
        }

        // NB: Latin-1 that is not ASCII is segmented as UTF-16, so that the boundaries are code unit offsets.
        m_segmented_text = icu_string_copy(text);
        m_segmenter->setText(m_segmented_text.get<icu::UnicodeString>());
    }

    virtual size_t current_boundary() override
    {
        return m_segmenter->current();
    }

    virtual Optional<size_t> previous_boundary(size_t boundary, Inclusive inclusive) override
    {
        auto icu_boundary = align_boundary(boundary);

        if (inclusive == Inclusive::Yes) {
            if (static_cast<bool>(m_segmenter->isBoundary(icu_boundary)))
                return static_cast<size_t>(icu_boundary);
        }

        if (auto index = m_segmenter->preceding(icu_boundary); index != icu::BreakIterator::DONE)
            return static_cast<size_t>(index);

        return {};
    }

    virtual Optional<size_t> next_boundary(size_t boundary, Inclusive inclusive) override
    {
        // ICU's isBoundary() moves the iterator to the first boundary at or
        // after the offset, including when the offset isn't a boundary itself.
        if (inclusive == Inclusive::Yes) {
            m_segmenter->isBoundary(align_boundary(boundary));
            return static_cast<size_t>(m_segmenter->current());
        }

        // A caller walking the text in order starts at the boundary we just returned.
        // ICU is already in place and the offset is at the start of a code point.
        auto current = m_segmenter->current();
        if (current >= 0 && static_cast<size_t>(current) == boundary) {
            if (auto index = m_segmenter->next(); index != icu::BreakIterator::DONE)
                return static_cast<size_t>(index);
            // After preceding(0), ICU can be at offset zero but still return DONE from
            // next(). Seek explicitly in that case as well as for an arbitrary offset.
        }

        if (auto index = m_segmenter->following(align_boundary(boundary)); index != icu::BreakIterator::DONE)
            return static_cast<size_t>(index);

        return {};
    }

    virtual void for_each_boundary(String text, SegmentationCallback callback) override
    {
        if (text.is_empty())
            return;

        set_segmented_text(move(text));
        for_each_boundary(move(callback));
    }

    virtual void for_each_boundary(Utf16View const& text, SegmentationCallback callback) override
    {
        if (text.is_empty())
            return;

        set_segmented_text(text);
        for_each_boundary(move(callback));
    }

    virtual bool is_current_boundary_word_like() const override
    {
        auto status = m_segmenter->getRuleStatus();

        if (status >= UBRK_WORD_NUMBER && status < UBRK_WORD_NUMBER_LIMIT)
            return true;
        if (status >= UBRK_WORD_LETTER && status < UBRK_WORD_LETTER_LIMIT)
            return true;
        if (status >= UBRK_WORD_KANA && status < UBRK_WORD_KANA_LIMIT)
            return true;
        if (status >= UBRK_WORD_IDEO && status < UBRK_WORD_IDEO_LIMIT)
            return true;

        return false;
    }

private:
    i32 align_boundary(size_t boundary)
    {
        return m_segmented_text.visit(
            [&](String const& text) {
                if (boundary >= text.byte_count())
                    return icu_length(text.byte_count());

                auto icu_boundary = icu_length(boundary);
                U8_SET_CP_START(text.bytes().data(), 0, icu_boundary);
                return icu_boundary;
            },
            [&](icu::UnicodeString const& text) {
                if (boundary >= static_cast<size_t>(text.length()))
                    return text.length();

                return text.getChar32Start(icu_length(boundary));
            },
            [](Empty) -> i32 { VERIFY_NOT_REACHED(); });
    }

    void for_each_boundary(SegmentationCallback callback)
    {
        if (callback(static_cast<size_t>(m_segmenter->first())) == IterationDecision::Break)
            return;

        while (true) {
            auto index = m_segmenter->next();
            if (index == icu::BreakIterator::DONE)
                return;

            if (callback(static_cast<size_t>(index)) == IterationDecision::Break)
                return;
        }
    }

    NonnullOwnPtr<icu::BreakIterator> m_segmenter;
    Variant<Empty, String, icu::UnicodeString> m_segmented_text;
    size_t m_icu_memory_size { 0 };
};

NonnullOwnPtr<Segmenter> Segmenter::create(SegmenterGranularity segmenter_granularity)
{
    return Segmenter::create(default_locale(), segmenter_granularity);
}

NonnullOwnPtr<Segmenter> Segmenter::create(Utf16View locale, SegmenterGranularity segmenter_granularity)
{
    UErrorCode status = U_ZERO_ERROR;

    auto& locale_data = LocaleData::for_locale_or_default(locale);

    auto segmenter = adopt_own_if_nonnull([&]() {
        switch (segmenter_granularity) {
        case SegmenterGranularity::Grapheme:
            return icu::BreakIterator::createCharacterInstance(locale_data.locale(), status);
        case SegmenterGranularity::Line:
            return icu::BreakIterator::createLineInstance(locale_data.locale(), status);
        case SegmenterGranularity::Sentence:
            return icu::BreakIterator::createSentenceInstance(locale_data.locale(), status);
        case SegmenterGranularity::Word:
            return icu::BreakIterator::createWordInstance(locale_data.locale(), status);
        }
        VERIFY_NOT_REACHED();
    }());

    verify_icu_success(status);

    return make<SegmenterImpl>(segmenter.release_nonnull(), segmenter_granularity, icu_memory_size_of_break_iterator(segmenter_granularity));
}

NonnullOwnPtr<Segmenter> Segmenter::create_for_ascii_grapheme(size_t length)
{
    return make<AsciiGraphemeSegmenter>(length);
}

OwnPtr<Segmenter> Segmenter::try_create_for_ascii_line(Utf16View const& text)
{
    if (!text.has_ascii_storage())
        return {};
    auto span = text.ascii_span();
    ReadonlyBytes bytes { span.data(), span.size() };
    if (!can_use_ascii_line_breaking_fast_path(bytes))
        return {};
    auto segmenter = make<AsciiLineSegmenter>();
    segmenter->set_segmented_text(text);
    return segmenter;
}

// INTEROP: Like in other browsers, deleting backward deletes one code point at a time from a grapheme cluster that is
//          typed that way, such as a letter with combining marks or a syllable of an Indic script. An emoji is deleted
//          as a whole. UAX #29 gives this as an example of where grapheme clusters are not the unit of editing.
// https://www.unicode.org/reports/tr29/#Grapheme_Cluster_Boundaries
size_t Segmenter::backward_deletion_offset(Utf16View const& grapheme_cluster)
{
    static constexpr u32 COMBINING_ENCLOSING_KEYCAP = 0x20E3;

    if (grapheme_cluster.is_empty())
        return 0;

    // CR LF is a single line break, and the only grapheme cluster that is made of control characters.
    // https://www.unicode.org/reports/tr29/#GB3
    if (grapheme_cluster == u"\r\n"sv)
        return 0;

    for (auto code_point : grapheme_cluster) {
        if (code_point == COMBINING_ENCLOSING_KEYCAP
            || code_point_has_extended_pictographic_property(code_point)
            || code_point_has_regional_indicator_property(code_point))
            return 0;
    }

    auto offset = grapheme_cluster.length_in_code_units();
    auto code_point = grapheme_cluster.previous_code_point_at(offset);

    // A variation selector is not visible itself, but selects a variant of the code point before it.
    if (offset > 0 && code_point_has_variation_selector_property(code_point))
        (void)grapheme_cluster.previous_code_point_at(offset);

    return offset;
}

}

struct UnicodeLayoutSegmenterHandle {
    AK_ALLOC_WITH_KMALLOC;

    NonnullOwnPtr<Unicode::Segmenter> segmenter;
    Vector<char> ascii_storage;
};

enum class UnicodeLayoutLineBreakMode : u8 {
    Strict,
    Normal,
    Loose,
    LooseJapanese,
    LooseChinese,
    NormalJapaneseOrChinese,
};

extern "C" {
void* unicode_layout_grapheme_segmenter_create(u16 const*, size_t);
void* unicode_layout_line_segmenter_create(u16 const*, size_t, UnicodeLayoutLineBreakMode);
void unicode_layout_word_boundaries(u16 const*, size_t, size_t, size_t*, size_t*);
i64 unicode_layout_segmenter_next_boundary(void*, size_t, bool);
void unicode_layout_segmenter_destroy(void*);

size_t unicode_backward_deletion_offset(u16 const*, size_t);
}

static Unicode::Segmenter& unicode_layout_segmenter_prototype(Unicode::SegmenterGranularity granularity, UnicodeLayoutLineBreakMode line_break_mode = UnicodeLayoutLineBreakMode::Strict)
{
    static thread_local Unicode::Segmenter* grapheme_prototype = nullptr;
    static thread_local Unicode::Segmenter* line_prototypes[6] {};
    static thread_local Unicode::Segmenter* word_prototype = nullptr;
    auto& prototype = granularity == Unicode::SegmenterGranularity::Grapheme ? grapheme_prototype
        : granularity == Unicode::SegmenterGranularity::Word                 ? word_prototype
                                                                             : line_prototypes[to_underlying(line_break_mode)];
    if (!prototype) {
        // https://drafts.csswg.org/css-text-3/#line-break-property
        // The following breaks are forbidden for normal and strict line breaking and allowed in loose:
        // - breaks before Japanese small kana or the Katakana-Hiragana prolonged sound mark, i.e. characters from the
        //   Unicode line breaking class CJ.
        // INTEROP: Chrome and Firefox allow breaks before CJ characters for normal as well as loose, despite the
        //          current specification forbidding them for normal. ICU's normal tailoring resolves CJ to ID.
        // The following breaks are allowed for normal and loose line breaking if the writing system is Chinese or
        // Japanese, and are otherwise forbidden:
        // - breaks before certain CJK hyphen-like characters: 〜 U+301C, ゠ U+30A0
        // NB: ICU's Japanese and Chinese normal tailorings are the same.
        // The following breaks are allowed for loose if the writing system is Chinese or Japanese and are otherwise forbidden:
        // - breaks before certain centered punctuation marks:
        //   U+30FB, U+FF1A, U+FF1B, U+FF65, U+203C, U+2047, U+2048, U+2049, U+FF01, U+FF1F
        // NB: ICU's Japanese and Chinese loose tailorings implement these language-specific breaks.
        switch (line_break_mode) {
        case UnicodeLayoutLineBreakMode::Strict:
            // NB: How a page wraps its lines must not depend on the language of the browser.
            prototype = granularity == Unicode::SegmenterGranularity::Line
                ? Unicode::Segmenter::create("en"_utf16, granularity).leak_ptr()
                : Unicode::Segmenter::create(granularity).leak_ptr();
            break;
        case UnicodeLayoutLineBreakMode::Normal:
            prototype = Unicode::Segmenter::create("en-u-lb-normal"_utf16, granularity).leak_ptr();
            break;
        case UnicodeLayoutLineBreakMode::NormalJapaneseOrChinese:
            prototype = Unicode::Segmenter::create("ja-u-lb-normal"_utf16, granularity).leak_ptr();
            break;
        case UnicodeLayoutLineBreakMode::Loose:
            prototype = Unicode::Segmenter::create("en-u-lb-loose"_utf16, granularity).leak_ptr();
            break;
        case UnicodeLayoutLineBreakMode::LooseJapanese:
            prototype = Unicode::Segmenter::create("ja-u-lb-loose"_utf16, granularity).leak_ptr();
            break;
        case UnicodeLayoutLineBreakMode::LooseChinese:
            prototype = Unicode::Segmenter::create("zh-u-lb-loose"_utf16, granularity).leak_ptr();
            break;
        }
    }
    return *prototype;
}

extern "C" void* unicode_layout_grapheme_segmenter_create(u16 const* text, size_t length_in_code_units)
{
    auto view = Utf16View { reinterpret_cast<char16_t const*>(text), length_in_code_units };
    if (view.is_ascii()) {
        return new UnicodeLayoutSegmenterHandle {
            .segmenter = Unicode::Segmenter::create_for_ascii_grapheme(length_in_code_units),
            .ascii_storage = {},
        };
    }
    auto segmenter = unicode_layout_segmenter_prototype(Unicode::SegmenterGranularity::Grapheme).clone();
    segmenter->set_segmented_text(view);
    return new UnicodeLayoutSegmenterHandle { .segmenter = move(segmenter), .ascii_storage = {} };
}

extern "C" void* unicode_layout_line_segmenter_create(u16 const* text, size_t length_in_code_units, UnicodeLayoutLineBreakMode line_break_mode)
{
    auto view = Utf16View { reinterpret_cast<char16_t const*>(text), length_in_code_units };
    if (view.is_ascii()) {
        Vector<char> ascii_storage;
        ascii_storage.ensure_capacity(length_in_code_units);
        for (size_t index = 0; index < length_in_code_units; ++index)
            ascii_storage.unchecked_append(static_cast<char>(text[index]));
        auto ascii_view = ascii_storage.is_empty()
            ? Utf16View {}
            : Utf16View::from_ascii(StringView { ascii_storage.data(), ascii_storage.size() });
        if (auto segmenter = Unicode::Segmenter::try_create_for_ascii_line(ascii_view)) {
            return new UnicodeLayoutSegmenterHandle {
                .segmenter = segmenter.release_nonnull(),
                .ascii_storage = move(ascii_storage),
            };
        }
    }
    auto segmenter = unicode_layout_segmenter_prototype(Unicode::SegmenterGranularity::Line, line_break_mode).clone();
    segmenter->set_segmented_text(view);
    return new UnicodeLayoutSegmenterHandle { .segmenter = move(segmenter), .ascii_storage = {} };
}

extern "C" void unicode_layout_word_boundaries(u16 const* text, size_t length, size_t offset, size_t* start, size_t* end)
{
    auto segmenter = unicode_layout_segmenter_prototype(Unicode::SegmenterGranularity::Word).clone();
    segmenter->set_segmented_text(Utf16View { reinterpret_cast<char16_t const*>(text), length });
    *start = segmenter->previous_boundary(offset, Unicode::Segmenter::Inclusive::Yes).value_or(0);
    *end = segmenter->next_boundary(offset).value_or(length);
}

extern "C" i64 unicode_layout_segmenter_next_boundary(void* handle, size_t index, bool inclusive)
{
    VERIFY(handle);
    auto& segmenter = *static_cast<UnicodeLayoutSegmenterHandle*>(handle)->segmenter;
    auto boundary = segmenter.next_boundary(
        index, inclusive ? Unicode::Segmenter::Inclusive::Yes : Unicode::Segmenter::Inclusive::No);
    if (!boundary.has_value())
        return -1;
    return static_cast<i64>(*boundary);
}

extern "C" void unicode_layout_segmenter_destroy(void* handle)
{
    VERIFY(handle);
    delete static_cast<UnicodeLayoutSegmenterHandle*>(handle);
}

extern "C" size_t unicode_backward_deletion_offset(u16 const* grapheme_cluster, size_t length)
{
    return Unicode::Segmenter::backward_deletion_offset(Utf16View { reinterpret_cast<char16_t const*>(grapheme_cluster), length });
}
