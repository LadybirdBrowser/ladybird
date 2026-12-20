/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringBuilder.h>
#include <AK/Utf8View.h>
#include <AK/Vector.h>
#include <LibCore/Resource.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/GlobalFontConfig.h>
#include <LibGfx/Font/SystemFontMatcher.h>

#include <fontconfig/fontconfig.h>

namespace Gfx::SystemFontMatcher {

namespace {

// Destroys a fontconfig object at the end of its scope.
template<typename T, void (*destroy)(T*)>
class Owned {
    AK_MAKE_NONCOPYABLE(Owned);

public:
    explicit Owned(T* object)
        : m_object(object)
    {
    }

    Owned(Owned&& other)
        : m_object(exchange(other.m_object, nullptr))
    {
    }

    ~Owned()
    {
        if (m_object)
            destroy(m_object);
    }

    T* get() const { return m_object; }

private:
    T* m_object { nullptr };
};

using OwnedFontSet = Owned<FcFontSet, FcFontSetDestroy>;
using OwnedPattern = Owned<FcPattern, FcPatternDestroy>;

// The file and the face index of a matched font. The face is loaded after the lock is released.
struct MatchedFile {
    ByteString path;
    u32 ttc_index { 0 };
};

}

// The configuration is shared by all threads, so one match runs at a time.
static Mutex& fontconfig_mutex()
{
    static NeverDestroyed<Mutex> mutex;
    return *mutex;
}

static FcChar8 const* fontconfig_string(char const* string)
{
    return reinterpret_cast<FcChar8 const*>(string);
}

// Calls the callback with each string value of an object of a pattern.
template<typename Callback>
static void for_each_string(FcPattern* pattern, char const* object, Callback callback)
{
    FcChar8* value = nullptr;
    for (int id = 0; FcPatternGetString(pattern, object, id, &value) == FcResultMatch; ++id)
        callback(value, id);
}

static void add_style(FcPattern* pattern, u16 weight, u16 width, u8 slope)
{
    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#uswidthclass
    // Fontconfig gives a width in percent of the normal width, as the width classes of the OS/2 table do.
    static constexpr Array<int, 9> widths {
        FC_WIDTH_ULTRACONDENSED,
        FC_WIDTH_EXTRACONDENSED,
        FC_WIDTH_CONDENSED,
        FC_WIDTH_SEMICONDENSED,
        FC_WIDTH_NORMAL,
        FC_WIDTH_SEMIEXPANDED,
        FC_WIDTH_EXPANDED,
        FC_WIDTH_EXTRAEXPANDED,
        FC_WIDTH_ULTRAEXPANDED,
    };
    FcPatternAddInteger(pattern, FC_WEIGHT, FcWeightFromOpenType(clamp<int>(weight, 1, 1000)));
    FcPatternAddInteger(pattern, FC_WIDTH, widths[clamp<u16>(width, FontWidth::UltraCondensed, FontWidth::UltraExpanded) - 1]);
    FcPatternAddInteger(pattern, FC_SLANT, fontconfig_slant(slope));
}

// A family name that no font has. Put after the requested family, it splits the families of a pattern after
// substitution: the configuration puts the families that it substitutes for the requested family, such as the fonts
// that an alias stands for, before it, and the families that it adds to every pattern as defaults after it.
static constexpr char const* end_of_substitutes = "ladybird-end-of-family-substitutes";

static Optional<MatchedFile> matched_file(FcPattern* font)
{
    FcChar8* path = nullptr;
    if (FcPatternGetString(font, FC_FILE, 0, &path) != FcResultMatch)
        return {};
    // The upper 16 bits of the index select a named instance of a variable face.
    int index = 0;
    FcPatternGetInteger(font, FC_INDEX, 0, &index);
    return MatchedFile { reinterpret_cast<char const*>(path), static_cast<u32>(index) };
}

// The font for a family and a style, if it has the family or one that the configuration substitutes for it.
static OwnedPattern match_font_for_family(StringView family, u16 weight, u16 width, u8 slope)
{
    auto* config = GlobalFontConfig::the().get();

    OwnedPattern pattern { FcPatternCreate() };
    auto family_name = family.to_byte_string();
    FcPatternAddString(pattern.get(), FC_FAMILY, fontconfig_string(family_name.characters()));
    FcPatternAddString(pattern.get(), FC_FAMILY, fontconfig_string(end_of_substitutes));
    add_style(pattern.get(), weight, width, slope);
    FcConfigSubstitute(config, pattern.get(), FcMatchPattern);

    // A rule can replace the requested family itself, so it is accepted whatever the configuration does with it.
    Vector<ByteString> accepted_families { family_name };
    Optional<int> end_id;
    for_each_string(pattern.get(), FC_FAMILY, [&](FcChar8 const* name, int id) {
        if (end_id.has_value())
            return;
        if (FcStrCmp(name, fontconfig_string(end_of_substitutes)) == 0)
            end_id = id;
        else
            accepted_families.append(reinterpret_cast<char const*>(name));
    });
    if (end_id.has_value())
        FcPatternRemove(pattern.get(), FC_FAMILY, *end_id);

    FcDefaultSubstitute(pattern.get());
    FcResult result;
    OwnedPattern font { FcFontMatch(config, pattern.get(), &result) };
    if (!font.get())
        return font;

    // The font that fontconfig matches for these generic families is the user's default for them, which no rule of the
    // configuration has to list as an alias. But a configuration with no rules for serif and sans-serif matches them as
    // it would any unknown family, to whichever font ranks first, so a monospaced match for either needs an alias.
    if (family == "monospace"sv)
        return font;
    if (family.is_one_of("serif"sv, "sans-serif"sv)) {
        int spacing = FC_PROPORTIONAL;
        FcPatternGetInteger(font.get(), FC_SPACING, 0, &spacing);
        if (spacing < FC_MONO)
            return font;
    }

    bool has_accepted_family = false;
    for_each_string(font.get(), FC_FAMILY, [&](FcChar8 const* name, int) {
        for (auto const& accepted_family : accepted_families) {
            if (FcStrCmpIgnoreCase(name, fontconfig_string(accepted_family.characters())) == 0)
                has_accepted_family = true;
        }
    });
    if (!has_accepted_family)
        return OwnedPattern { nullptr };
    return font;
}

static void substitute_fallback_pattern(FcConfig* config, FcPattern* pattern, bool prefer_color_emoji)
{
    FcPatternAddBool(pattern, FC_SCALABLE, FcTrue);
    if (prefer_color_emoji)
        FcPatternAddString(pattern, FC_LANG, fontconfig_string("und-zsye"));
    FcConfigSubstitute(config, pattern, FcMatchPattern);
}

struct FallbackPatterns {
    FcPattern* render;
    FcPattern* style;
};

static FallbackPatterns fallback_patterns(FcConfig* config, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    MutexLocker locker(fontconfig_mutex());
    static NeverDestroyed<HashMap<ByteString, FallbackPatterns>> patterns;
    static auto* style_properties = FcObjectSetBuild(FC_WEIGHT, FC_WIDTH, FC_SLANT, nullptr);
    auto key = ByteString::formatted("{}:{}:{}:{}", weight, width, slope, prefer_color_emoji);
    return patterns->ensure(key, [&] {
        auto* pattern = FcPatternCreate();
        add_style(pattern, weight, width, slope);
        substitute_fallback_pattern(config, pattern, prefer_color_emoji);
        FcDefaultSubstitute(pattern);
        return FallbackPatterns { pattern, FcPatternFilter(pattern, style_properties) };
    });
}

struct SystemFont {
    FcPattern* pattern;
    FcCharSet* char_set;
    FcFontSet* family;
};

struct FallbackFonts {
    Vector<SystemFont> faces;
    Vector<OwnedFontSet> families;
};

static ReadonlySpan<SystemFont> fallback_fonts(FcConfig* config, u16 weight, u8 slope, bool prefer_color_emoji)
{
    MutexLocker locker(fontconfig_mutex());
    static NeverDestroyed<HashMap<ByteString, FallbackFonts>> cache;

    OwnedPattern pattern { FcPatternCreate() };
    FcPatternAddInteger(pattern.get(), FC_WEIGHT, FcWeightFromOpenType(clamp<int>(weight, 1, 1000)));
    FcPatternAddInteger(pattern.get(), FC_SLANT, fontconfig_slant(slope));
    substitute_fallback_pattern(config, pattern.get(), prefer_color_emoji);

    StringBuilder key;
    key.append(static_cast<char>(prefer_color_emoji));
    FcValue value;
    FcValueBinding binding;
    for (int i = 0; FcPatternGetWithBinding(pattern.get(), FC_FAMILY, i, &value, &binding) == FcResultMatch; ++i) {
        if (value.type != FcTypeString)
            continue;
        key.append(static_cast<char>(binding));
        auto const* name = reinterpret_cast<char const*>(value.u.s);
        key.append(name, strlen(name) + 1);
    }
    if (auto it = cache->find(key.string_view()); it != cache->end())
        return it->value.faces;

    FcPatternDel(pattern.get(), FC_WEIGHT);
    FcPatternDel(pattern.get(), FC_SLANT);
    FcDefaultSubstitute(pattern.get());
    FcResult result;
    OwnedFontSet sorted { FcFontSort(config, pattern.get(), FcFalse, nullptr, &result) };
    if (!sorted.get())
        return {};

    auto& fonts = cache->ensure(key.to_byte_string());
    using FamilyMap = HashMap<ByteString, FcFontSet*, CaseInsensitiveASCIIStringTraits>;
    FamilyMap scalable_families;
    FamilyMap bitmap_families;
    Vector<SystemFont> bitmap_faces;
    auto create_family = [&] {
        auto* family = FcFontSetCreate();
        fonts.families.append(OwnedFontSet { family });
        return family;
    };
    for (int i = 0; i < sorted.get()->nfont; ++i) {
        auto* font = sorted.get()->fonts[i];
#ifdef AK_OS_LINUX
        if (prefer_color_emoji) {
            FcBool color = FcFalse;
            if (FcPatternGetBool(font, FC_COLOR, 0, &color) != FcResultMatch || !color)
                continue;
        }
#endif
        FcCharSet* char_set = nullptr;
        if (FcPatternGetCharSet(font, FC_CHARSET, 0, &char_set) != FcResultMatch)
            continue;
        FcBool scalable = FcFalse;
        FcPatternGetBool(font, FC_SCALABLE, 0, &scalable);
        auto& families = scalable ? scalable_families : bitmap_families;
        auto& faces = scalable ? fonts.faces : bitmap_faces;
        FcChar8* name = nullptr;
        auto* family = FcPatternGetString(font, FC_FAMILY, 0, &name) == FcResultMatch
            ? families.ensure(reinterpret_cast<char const*>(name), create_family)
            : create_family();
        FcPatternReference(font);
        FcFontSetAdd(family, font);
        faces.append({ font, char_set, family });
    }
    fonts.faces.extend(move(bitmap_faces));
    return fonts.faces;
}

static Optional<SystemFontMatch> loadable_match(Optional<MatchedFile> const& file)
{
    if (!file.has_value())
        return {};
    auto loadable = loadable_file(file->path, file->ttc_index);
    if (!loadable.has_value())
        return {};
    return SystemFontMatch { loadable.release_value() };
}

Optional<SystemFontMatch> match_family_style(StringView family, u16 weight, u16 width, u8 slope)
{
    Optional<MatchedFile> file;
    {
        MutexLocker locker(fontconfig_mutex());
        if (auto font = match_font_for_family(family, weight, width, slope); font.get())
            file = matched_file(font.get());
    }
    return loadable_match(file);
}

bool code_point_match_depends_on_base_family()
{
    return false;
}

static bool covers_code_point(FcPattern* font, u32 code_point)
{
    FcCharSet* char_set = nullptr;
    return FcPatternGetCharSet(font, FC_CHARSET, 0, &char_set) == FcResultMatch && FcCharSetHasChar(char_set, code_point);
}

static OwnedFontSet sorted_family_faces(FcConfig* config, FcFontSet* family, FcPattern* style)
{
    if (family->nfont == 1)
        return OwnedFontSet { nullptr };
    MutexLocker locker(fontconfig_mutex());
    FcResult result;
    return OwnedFontSet { FcFontSetSort(config, &family, 1, style, FcFalse, nullptr, &result) };
}

static Optional<SystemFontMatch> match_installed_code_point(u32 code_point, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    auto* config = GlobalFontConfig::the().get();
    for (auto const& font : fallback_fonts(config, weight, slope, prefer_color_emoji)) {
        if (!FcCharSetHasChar(font.char_set, code_point))
            continue;

        auto patterns = fallback_patterns(config, weight, width, slope, prefer_color_emoji);
        auto candidates = sorted_family_faces(config, font.family, patterns.style);
        ReadonlySpan<FcPattern*> faces { &font.pattern, 1 };
        if (candidates.get())
            faces = { candidates.get()->fonts, static_cast<size_t>(candidates.get()->nfont) };
        for (auto* face : faces) {
            Optional<MatchedFile> file;
            {
                MutexLocker locker(fontconfig_mutex());
                if (face != font.pattern && !covers_code_point(face, code_point))
                    continue;
                OwnedPattern prepared { FcFontRenderPrepare(config, patterns.render, face) };
                if (!prepared.get() || !covers_code_point(prepared.get(), code_point))
                    continue;
                file = matched_file(prepared.get());
            }
            if (auto match = loadable_match(file); match.has_value())
                return match;
        }
    }
    return {};
}

#ifdef AK_OS_LINUX
static Optional<MatchedFile> bundled_emoji_font(u32 code_point)
{
    MutexLocker locker(fontconfig_mutex());
    static NeverDestroyed<OwnedFontSet> fonts { [] {
        OwnedFontSet set { FcFontSetCreate() };
        auto resource = Core::Resource::load_from_uri("resource://ladybird/Noto-COLRv1.ttf"sv);
        if (!resource.is_error()) {
            auto path = resource.value()->filesystem_path().to_byte_string();
            FcFileScan(set.get(), nullptr, nullptr, nullptr, fontconfig_string(path.characters()), FcTrue);
        }
        return set;
    }() };
    if (fonts->get()->nfont == 0 || !covers_code_point(fonts->get()->fonts[0], code_point))
        return {};
    return matched_file(fonts->get()->fonts[0]);
}
#endif

Optional<SystemFontMatch> match_code_point(u32 code_point, StringView, u16 weight, u16 width, u8 slope, bool prefer_color_emoji)
{
    auto match = match_installed_code_point(code_point, weight, width, slope, prefer_color_emoji);
#ifdef AK_OS_LINUX
    if (!match.has_value() && prefer_color_emoji) {
        if (auto bundled = loadable_match(bundled_emoji_font(code_point)); bundled.has_value())
            return bundled;
        return match_installed_code_point(code_point, weight, width, slope, false);
    }
#endif
    return match;
}

Optional<Utf16FlyString> resolve_family(StringView family, u16 weight, u8 slope)
{
    ByteString family_name;
    {
        MutexLocker locker(fontconfig_mutex());
        auto font = match_font_for_family(family, weight, FontWidth::Normal, slope);
        if (!font.get())
            return {};
        FcChar8* name = nullptr;
        if (FcPatternGetString(font.get(), FC_FAMILY, 0, &name) != FcResultMatch)
            return {};
        family_name = reinterpret_cast<char const*>(name);
    }
    if (!Utf8View { family_name.view() }.validate())
        return {};
    return Utf16FlyString::from_utf8_without_validation(family_name.view());
}

}
