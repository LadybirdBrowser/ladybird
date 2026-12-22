/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Matches installed fonts by the rules of Fontconfig, for `Gfx::SystemFontMatcher`.

use crate::face::FfiFaceStyle;
use crate::fontconfig::*;
use ak::{FastHasher, Span, Utf16FlyString};
use hashbrown::HashMap;
use std::ffi::{CStr, CString, c_int, c_uint, c_void};
use std::hash::BuildHasherDefault;
use std::ptr;
use std::sync::{LazyLock, Mutex, MutexGuard};

unsafe extern "C" {
    /// Writes a match for the face of a font file to `result`, an optional `Gfx::SystemFontMatch`, if a typeface loads
    /// from it.
    fn ladybird_gfx_match_font_file(path: Span<u8>, ttc_index: u32, result: *mut c_void) -> bool;
    /// Gives the path of the color emoji font that comes with Ladybird to `sink`, if there is one.
    fn ladybird_gfx_bundled_emoji_font_path(context: *mut c_void, sink: extern "C" fn(*mut c_void, Span<u8>));
}

/// The file and the face index of a matched font. The face is loaded after the lock is released.
struct MatchedFile {
    path: CString,
    ttc_index: u32,
}

impl MatchedFile {
    fn of(font: &FcPattern) -> Option<Self> {
        Some(Self {
            path: font.strings(FC_FILE).next()?.to_owned(),
            // The upper 16 bits of the index select a named instance of a variable face.
            ttc_index: font.integer(FC_INDEX).unwrap_or(0) as u32,
        })
    }
}

/// The optional `Gfx::SystemFontMatch` that C++ asks for.
struct MatchResult(*mut c_void);

impl MatchResult {
    /// Writes the match for the file, unless there is no file or it does not load.
    fn set(&self, file: Option<MatchedFile>) -> bool {
        file.is_some_and(|file| {
            // SAFETY: C++ lends the result for the call that this belongs to.
            unsafe { ladybird_gfx_match_font_file(Span::new(file.path.to_bytes()), file.ttc_index, self.0) }
        })
    }
}

fn add_style(pattern: &FcPattern, style: FfiFaceStyle) {
    // https://learn.microsoft.com/en-us/typography/opentype/spec/os2#uswidthclass
    // Fontconfig gives a width in percent of the normal width, as the width classes of the OS/2 table do.
    // These are the values from FC_WIDTH_ULTRACONDENSED to FC_WIDTH_ULTRAEXPANDED.
    const WIDTHS: [c_int; 9] = [50, 63, 75, 87, 100, 113, 125, 150, 200];
    pattern.add_integer(FC_WEIGHT, fontconfig_weight(style.weight.clamp(1, 1000)));
    pattern.add_integer(FC_WIDTH, WIDTHS[usize::from(style.width.clamp(1, 9)) - 1]);
    pattern.add_integer(FC_SLANT, fontconfig_slant(style.slope));
}

/// A family name that no font has. Put after the requested family, it splits the families of a pattern after
/// substitution: the configuration puts the families that it substitutes for the requested family, such as the fonts
/// that an alias stands for, before it, and the families that it adds to every pattern as defaults after it.
const END_OF_SUBSTITUTES: &CStr = c"ladybird-end-of-family-substitutes";

/// What a fallback search asks for besides the code point.
#[derive(PartialEq, Eq, Hash)]
struct FallbackQuery {
    weight: u16,
    width: u16,
    slope: u8,
    prefer_color_emoji: bool,
}

/// The patterns of a fallback search, which live as long as the process.
#[derive(Clone, Copy)]
struct FallbackPatterns {
    render: &'static FcPattern,
    style: &'static FcPattern,
}

/// What decides the order of the fallback fonts: the families that the configuration asks for, with their bindings.
#[derive(PartialEq, Eq, Hash)]
struct FallbackOrder {
    prefer_color_emoji: bool,
    families: Vec<(c_uint, CString)>,
}

/// A fallback font, the code points it has, and the fonts of its family, which live as long as the process.
struct SystemFont {
    pattern: &'static FcPattern,
    char_set: &'static FcCharSet,
    family: &'static FcFontSet,
}

type FastHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

/// What matching fonts keeps for the life of the process. The configuration never changes once loaded, so none of it goes
/// out of date.
struct Matcher {
    configuration: Configuration,
    fallback_patterns: FastHashMap<FallbackQuery, FallbackPatterns>,
    fallback_fonts: FastHashMap<FallbackOrder, &'static [SystemFont]>,
    bundled_emoji_fonts: Option<Owned<FcFontSet>>,
}

// SAFETY: Whoever calls Fontconfig with the patterns and sets of fonts holds the lock of the matcher. Without the lock,
//         threads only test the character sets and read the sets of fonts, which nothing changes.
unsafe impl Send for Matcher {}

/// The configuration is shared by all threads, so one match runs at a time.
fn matcher() -> MutexGuard<'static, Matcher> {
    static MATCHER: LazyLock<Mutex<Matcher>> = LazyLock::new(|| {
        Mutex::new(Matcher {
            configuration: Configuration::of_process(),
            fallback_patterns: HashMap::default(),
            fallback_fonts: HashMap::default(),
            bundled_emoji_fonts: None,
        })
    });
    MATCHER.lock().expect("matching a font does not panic")
}

impl Matcher {
    /// The font for a family and a style, if it has the family or one that the configuration substitutes for it.
    fn match_font_for_family(&self, family: &[u8], style: FfiFaceStyle) -> Option<Owned<FcPattern>> {
        let pattern = FcPattern::create();
        let family_name = c_string(family);
        pattern.add_string(FC_FAMILY, &family_name);
        pattern.add_string(FC_FAMILY, END_OF_SUBSTITUTES);
        add_style(&pattern, style);
        self.configuration.substitute(&pattern);

        // A rule can replace the requested family itself, so it is accepted whatever the configuration does with it.
        let mut accepted_families = vec![family_name];
        let mut end_id = None;
        for (name, id) in pattern.strings(FC_FAMILY).zip(0..) {
            if name == END_OF_SUBSTITUTES {
                end_id = Some(id);
                break;
            }
            accepted_families.push(name.to_owned());
        }
        if let Some(end_id) = end_id {
            pattern.remove(FC_FAMILY, end_id);
        }

        substitute_defaults(&pattern);
        let font = self.configuration.match_font(&pattern)?;

        // The font that fontconfig matches for these generic families is the user's default for them, which no rule of
        // the configuration has to list as an alias. But a configuration with no rules for serif and sans-serif matches
        // them as it would any unknown family, to whichever font ranks first, so a monospaced match for either needs an
        // alias.
        match family {
            b"monospace" => return Some(font),
            b"serif" | b"sans-serif" if font.integer(FC_SPACING).unwrap_or(FC_PROPORTIONAL) < FC_MONO => {
                return Some(font);
            }
            _ => {}
        }

        let has_accepted_family = font.strings(FC_FAMILY).any(|name| {
            accepted_families
                .iter()
                .any(|accepted_family| is_same_string_ignoring_case(name, accepted_family))
        });
        has_accepted_family.then_some(font)
    }

    fn substitute_fallback_pattern(&self, pattern: &FcPattern, prefer_color_emoji: bool) {
        pattern.add_boolean(FC_SCALABLE, true);
        if prefer_color_emoji {
            pattern.add_string(FC_LANG, c"und-zsye");
        }
        self.configuration.substitute(pattern);
    }

    fn fallback_patterns(&mut self, style: FfiFaceStyle, prefer_color_emoji: bool) -> FallbackPatterns {
        let query = FallbackQuery {
            weight: style.weight,
            width: style.width,
            slope: style.slope,
            prefer_color_emoji,
        };
        if let Some(&patterns) = self.fallback_patterns.get(&query) {
            return patterns;
        }
        let pattern = FcPattern::create();
        add_style(&pattern, style);
        self.substitute_fallback_pattern(&pattern, prefer_color_emoji);
        substitute_defaults(&pattern);
        let patterns = FallbackPatterns {
            style: pattern.filtered(&[FC_WEIGHT, FC_WIDTH, FC_SLANT]).leak(),
            render: pattern.leak(),
        };
        self.fallback_patterns.insert(query, patterns);
        patterns
    }

    fn fallback_fonts(&mut self, style: FfiFaceStyle, prefer_color_emoji: bool) -> &'static [SystemFont] {
        let pattern = FcPattern::create();
        pattern.add_integer(FC_WEIGHT, fontconfig_weight(style.weight.clamp(1, 1000)));
        pattern.add_integer(FC_SLANT, fontconfig_slant(style.slope));
        self.substitute_fallback_pattern(&pattern, prefer_color_emoji);

        let order = FallbackOrder {
            prefer_color_emoji,
            families: pattern
                .strings_with_bindings(FC_FAMILY)
                .map(|(binding, name)| (binding, name.to_owned()))
                .collect(),
        };
        if let Some(fonts) = self.fallback_fonts.get(&order) {
            return fonts;
        }

        pattern.remove_all(FC_WEIGHT);
        pattern.remove_all(FC_SLANT);
        substitute_defaults(&pattern);
        let Some(sorted) = self.configuration.sort_fonts(&pattern) else {
            return &[];
        };

        struct Face {
            is_scalable: bool,
            family: usize,
            index_in_family: usize,
        }
        let mut families: Vec<Owned<FcFontSet>> = Vec::new();
        let mut family_by_name = FastHashMap::default();
        let mut faces = Vec::new();
        for font in sorted.fonts() {
            if cfg!(target_os = "linux") && prefer_color_emoji && !font.boolean(FC_COLOR).unwrap_or(false) {
                continue;
            }
            if font.char_set().is_none() {
                continue;
            }
            let is_scalable = font.boolean(FC_SCALABLE).unwrap_or(false);
            let mut create_family = || {
                families.push(FcFontSet::create());
                families.len() - 1
            };
            let family = match font.strings(FC_FAMILY).next() {
                Some(name) => *family_by_name
                    .entry((is_scalable, name.to_bytes().to_ascii_lowercase()))
                    .or_insert_with(create_family),
                None => create_family(),
            };
            faces.push(Face {
                is_scalable,
                family,
                index_in_family: families[family].fonts().len(),
            });
            families[family].add(font);
        }
        // The faces that are not scalable go last, in the order that they have.
        faces.sort_by_key(|face| !face.is_scalable);

        let families: Vec<_> = families.into_iter().map(Owned::leak).collect();
        let fonts: Vec<_> = faces
            .into_iter()
            .filter_map(|face| {
                let family = families[face.family];
                let pattern = family.fonts()[face.index_in_family];
                Some(SystemFont {
                    pattern,
                    char_set: pattern.char_set()?,
                    family,
                })
            })
            .collect();
        let fonts = &*fonts.leak();
        self.fallback_fonts.insert(order, fonts);
        fonts
    }

    fn bundled_emoji_font(&mut self, code_point: u32) -> Option<MatchedFile> {
        let fonts = self.bundled_emoji_fonts.get_or_insert_with(|| {
            extern "C" fn take(path: *mut c_void, bytes: Span<u8>) {
                // SAFETY: This is the path below, which nothing else uses during the call.
                unsafe { *path.cast::<Option<CString>>() = Some(c_string(bytes.as_slice())) };
            }

            let mut fonts = FcFontSet::create();
            let mut path = None::<CString>;
            // SAFETY: The sink gets the context that it goes with.
            unsafe { ladybird_gfx_bundled_emoji_font_path((&raw mut path).cast(), take) };
            if let Some(path) = path {
                fonts.scan_file(&path);
            }
            fonts
        });
        let font = fonts.fonts().first()?;
        covers_code_point(font, code_point).then(|| MatchedFile::of(font))?
    }
}

fn covers_code_point(font: &FcPattern, code_point: u32) -> bool {
    font.char_set().is_some_and(|char_set| char_set.contains(code_point))
}

fn match_installed_code_point(
    code_point: u32,
    style: FfiFaceStyle,
    prefer_color_emoji: bool,
    result: &MatchResult,
) -> bool {
    let configuration = Configuration::of_process();
    let fonts = matcher().fallback_fonts(style, prefer_color_emoji);
    for font in fonts.iter().filter(|font| font.char_set.contains(code_point)) {
        let (patterns, sorted_family) = {
            let mut matcher = matcher();
            let patterns = matcher.fallback_patterns(style, prefer_color_emoji);
            let has_other_faces = font.family.fonts().len() > 1;
            let sorted_family = has_other_faces.then(|| configuration.sort_fonts_of(font.family, patterns.style));
            (patterns, sorted_family.flatten())
        };
        let faces = sorted_family
            .as_ref()
            .map_or(std::slice::from_ref(&font.pattern), |family| family.fonts());
        for &face in faces {
            let file = {
                let _matcher = matcher();
                if !ptr::eq(face, font.pattern) && !covers_code_point(face, code_point) {
                    continue;
                }
                configuration
                    .prepare_font(patterns.render, face)
                    .filter(|prepared| covers_code_point(prepared, code_point))
                    .and_then(|prepared| MatchedFile::of(&prepared))
            };
            if result.set(file) {
                return true;
            }
        }
    }
    false
}

/// Writes the face for a family and a style to `result`, an optional `Gfx::SystemFontMatch`, if the family is
/// installed.
#[unsafe(no_mangle)]
pub extern "C" fn system_font_rust_match_family_style(family: Span<u8>, style: &FfiFaceStyle, result: *mut c_void) {
    let file = matcher()
        .match_font_for_family(family.as_slice(), *style)
        .and_then(|font| MatchedFile::of(&font));
    MatchResult(result).set(file);
}

/// Writes the face for a code point that the fonts of a page do not have to `result`, an
/// optional `Gfx::SystemFontMatch`, if an installed font has it.
#[unsafe(no_mangle)]
pub extern "C" fn system_font_rust_match_code_point(
    code_point: u32,
    style: &FfiFaceStyle,
    prefer_color_emoji: bool,
    result: *mut c_void,
) {
    let result = MatchResult(result);
    if match_installed_code_point(code_point, *style, prefer_color_emoji, &result) {
        return;
    }
    if cfg!(target_os = "linux") && prefer_color_emoji {
        let bundled = matcher().bundled_emoji_font(code_point);
        if !result.set(bundled) {
            match_installed_code_point(code_point, *style, false, &result);
        }
    }
}

/// The installed family that Fontconfig matches for a family name, as the word of an `AK::Utf16FlyString` that the
/// caller takes over, or zero.
#[unsafe(no_mangle)]
pub extern "C" fn system_font_rust_resolve_family(family: Span<u8>, weight: u16, slope: u8) -> usize {
    let style = FfiFaceStyle {
        weight,
        width: 5,
        slope,
    };
    let name = matcher()
        .match_font_for_family(family.as_slice(), style)
        .and_then(|font| {
            Some(Utf16FlyString::from_utf8(
                font.strings(FC_FAMILY).next()?.to_str().ok()?,
            ))
        });
    name.map_or(0, Utf16FlyString::into_raw)
}
