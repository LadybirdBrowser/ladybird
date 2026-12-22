/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fonts that the platform draws text in where a page names none of its own.

use crate::css::css_enums::generic_font_family;
use crate::css::style_compute::FfiFontMetrics;
use ak::Utf16FlyString;
use libgfx_rust::face::FfiFaceStyle;
use libgfx_rust::font::FontHandle;
use libgfx_rust::font_database::FontDatabase;
use libgfx_rust::typeface::Typeface;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// The family of the font that comes with Ladybird, which layout tests draw all text in.
fn font_of_ladybird() -> Utf16FlyString {
    Utf16FlyString::from_utf8("SerenitySans")
}

const REGULAR: FfiFaceStyle = FfiFaceStyle {
    weight: 400,
    width: 5,
    slope: 0,
};

#[derive(Default)]
struct GenericFonts {
    /// By the generic font family, the name of the family chosen for it.
    names: [Option<Utf16FlyString>; generic_font_family::NAMES.len()],
    system_font_family: Option<Utf16FlyString>,
}

pub(crate) struct FontPlugin {
    is_layout_test_mode: bool,
    /// Filled from wherever a font cascade is resolved, which need not be the document thread.
    generic_fonts: Mutex<GenericFonts>,
    initial_font: OnceLock<FontHandle>,
    /// Measures the initial font. The CSS parser resolves lengths against it, and is also part of the compiler of the
    /// user agent style sheets, which links no fonts and installs no plugin, so the parser reaches it only through
    /// the plugin.
    measure_initial_font: fn(&Self) -> FfiFontMetrics,
}

static PLUGIN: OnceLock<FontPlugin> = OnceLock::new();

// Fallback fonts to look for if Gfx::Font can't load expected font.
// The lists are basically arbitrary, taken from https://www.w3.org/Style/Examples/007/fonts.en.html
// (We also add Android-specific font names to the list from W3 where required.)
const CURSIVE_FALLBACKS: &[&str] = &[
    "Comic Sans MS",
    "Comic Sans",
    "Apple Chancery",
    "Bradley Hand",
    "Brush Script MT",
    "Snell Roundhand",
    "URW Chancery L",
    "Dancing Script",
];
const FANTASY_FALLBACKS: &[&str] = &[
    "Impact",
    "Luminari",
    "Chalkduster",
    "Jazz LET",
    "Blippo",
    "Stencil Std",
    "Marker Felt",
    "Trattatello",
    "Coming Soon",
];
// NB: Fonts with an OpenType MATH table: the one macOS users most often have first, then the ones TeX and Linux
//     distributions ship, then the one Windows ships. STIXGeneral, which macOS ships, has no MATH table, but was
//     made for mathematical text.
const MATH_FALLBACKS: &[&str] = &[
    "STIX Two Math",
    "Latin Modern Math",
    "XITS Math",
    "Libertinus Math",
    "TeX Gyre Termes Math",
    "DejaVu Math TeX Gyre",
    "Cambria Math",
    "STIXGeneral",
];
const MONOSPACE_FALLBACKS: &[&str] = &[
    "Andale Mono",
    "Courier New",
    "Courier",
    "FreeMono",
    "OCR A Std",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
    "Droid Sans Mono",
    "Liberation Mono",
];
const SANS_SERIF_FALLBACKS: &[&str] = &[
    "Arial",
    "Helvetica",
    "Verdana",
    "Trebuchet MS",
    "Gill Sans",
    "Noto Sans",
    "Avantgarde",
    "Optima",
    "Arial Narrow",
    "Liberation Sans",
    "Roboto",
];
const SERIF_FALLBACKS: &[&str] = &[
    "Times",
    "Times New Roman",
    "Didot",
    "Georgia",
    "Palatino",
    "Bookman",
    "New Century Schoolbook",
    "American Typewriter",
    "Liberation Serif",
    "Roman",
    "Noto Serif",
];

impl FontPlugin {
    pub(crate) fn the() -> &'static Self {
        PLUGIN.get().expect("the process has installed its font plugin")
    }

    pub(crate) fn is_layout_test_mode(&self) -> bool {
        self.is_layout_test_mode
    }

    /// The typeface of the default font.
    pub(crate) fn default_typeface(&self) -> Arc<Typeface> {
        let provider = &FontDatabase::of_process().provider;
        provider
            .typeface(&self.generic_font_name(generic_font_family::UI_SANS_SERIF), REGULAR)
            // NB: On a system with no fonts installed, text is drawn in the font that comes with Ladybird.
            .or_else(|| provider.typeface(&font_of_ladybird(), REGULAR))
            .expect("Ladybird comes with a font")
    }

    pub(crate) fn default_font(&self, point_size: f32) -> FontHandle {
        let database = FontDatabase::of_process();
        database
            .font(
                &self.generic_font_name(generic_font_family::UI_SANS_SERIF),
                REGULAR,
                point_size,
            )
            .or_else(|| database.font(&font_of_ladybird(), REGULAR, point_size))
            .expect("Ladybird comes with a font")
    }

    /// The font of the initial values of font-family (serif) and font-size (medium, 16px), which font-relative lengths
    /// outside an element, such as those of a media query, use.
    pub(crate) fn initial_font(&self) -> &FontHandle {
        self.initial_font.get_or_init(|| {
            FontDatabase::of_process()
                .font(&self.generic_font_name(generic_font_family::SERIF), REGULAR, 12.0)
                .unwrap_or_else(|| self.default_font(12.0))
        })
    }

    /// The metrics corresponding to the initial values of the font and line-height properties.
    pub(crate) fn initial_font_metrics(&self) -> FfiFontMetrics {
        (self.measure_initial_font)(self)
    }

    fn measure_initial_font(&self) -> FfiFontMetrics {
        let facts = self.initial_font().facts();
        let metrics = &facts.metrics;
        let whole = |metric: f32| f64::from(metric.round_ties_even() as i32);
        FfiFontMetrics::new(
            f64::from(facts.pixel_size),
            [metrics.x_height, metrics.cap_height, metrics.advance_of_ascii_zero],
            whole(metrics.ascent) + whole(metrics.descent) + whole(metrics.line_gap),
        )
    }

    /// The family that a generic font family, by its `generic_font_family` value, names.
    pub(crate) fn generic_font_name(&self, generic_font: u8) -> Utf16FlyString {
        if self.is_layout_test_mode {
            return font_of_ladybird();
        }
        let mut generic_fonts = self.generic_fonts();
        if let Some(name) = &generic_fonts.names[usize::from(generic_font)] {
            return name.clone();
        }
        let name = generic_fonts.compute_name(generic_font);
        generic_fonts.names[usize::from(generic_font)] = Some(name.clone());
        name
    }

    fn generic_fonts(&self) -> std::sync::MutexGuard<'_, GenericFonts> {
        self.generic_fonts.lock().expect("choosing a font does not panic")
    }
}

impl GenericFonts {
    fn compute_name(&self, generic_font: u8) -> Utf16FlyString {
        // https://drafts.csswg.org/css-fonts-4/#generic-font-families
        // User agents should provide reasonable default choices for the generic font families, that express the
        // characteristics of each family as well as possible, within the limits allowed by the underlying technology.
        // NB: Choose a family in fallback order, independently of weight and slope. Font matching selects a face
        //     within that family, so different styles do not switch to unrelated families.
        use generic_font_family::*;
        let database = FontDatabase::of_process();
        let (generic_family_name, fallbacks) = match generic_font {
            CURSIVE => ("cursive", CURSIVE_FALLBACKS),
            FANTASY => ("fantasy", FANTASY_FALLBACKS),
            MATH => ("math", MATH_FALLBACKS),
            MONOSPACE | UI_MONOSPACE => ("monospace", MONOSPACE_FALLBACKS),
            SERIF | UI_SERIF => ("serif", SERIF_FALLBACKS),
            _ => ("sans-serif", SANS_SERIF_FALLBACKS),
        };

        if matches!(generic_font, SYSTEM_UI | UI_SANS_SERIF)
            && let Some(family) = &self.system_font_family
            && database.provider.has_family(family)
        {
            return family.clone();
        }

        if let Some(name) = database
            .provider
            .resolve_family(&Utf16FlyString::from_utf8(generic_family_name), 400, 0)
            && database.provider.typeface(&name, REGULAR).is_some()
        {
            return name;
        }

        if let Some(family) = fallbacks
            .iter()
            .map(|family| Utf16FlyString::from_utf8(family))
            .find(|family| database.provider.has_family(family))
        {
            return family;
        }

        // NB: Without a math font, math text is drawn in the serif font, rather than in the family listed after math.
        if generic_font == MATH {
            return self.compute_name(SERIF);
        }

        Utf16FlyString::from_utf8(fallbacks[0])
    }
}

/// A process installs its fonts before this.
#[unsafe(no_mangle)]
pub extern "C" fn font_plugin_install(is_layout_test_mode: bool) {
    let plugin = FontPlugin {
        is_layout_test_mode,
        generic_fonts: Mutex::default(),
        initial_font: OnceLock::new(),
        measure_initial_font: FontPlugin::measure_initial_font,
    };
    assert!(PLUGIN.set(plugin).is_ok(), "a process installs one font plugin");
}

/// The default font at a size, as a `Gfx::Font` with a reference that the caller takes over.
#[unsafe(no_mangle)]
pub extern "C" fn font_plugin_default_font(point_size: f32) -> *const c_void {
    FontPlugin::the().default_font(point_size).into_raw()
}

/// The font of the initial values, as a `Gfx::Font` that lives as long as the process.
#[unsafe(no_mangle)]
pub extern "C" fn font_plugin_initial_font() -> *const c_void {
    FontPlugin::the().initial_font().as_raw()
}

#[unsafe(no_mangle)]
pub extern "C" fn font_plugin_set_system_font_family(family: &Utf16FlyString) {
    let mut generic_fonts = FontPlugin::the().generic_fonts();
    if generic_fonts.system_font_family.as_ref() == Some(family) {
        return;
    }
    *generic_fonts = GenericFonts {
        system_font_family: Some(family.clone()),
        ..Default::default()
    };
}
