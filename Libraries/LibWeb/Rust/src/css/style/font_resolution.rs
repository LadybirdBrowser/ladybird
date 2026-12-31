/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::HashMap;
use super::bridge::{
    FONT_RESOLUTION_FEATURE_INPUT_COUNT, FfiHostHandle, FontResolutionFeatureInput, FontResolutionRequest,
    FontSizeAdjustKind, GenericFontLanguage, ResolvedFont,
};
use super::font_cascade::font_size_adjust_aspect_value;
use super::font_cascade_memo::{FontCascadeMemo, ResolvedFor};
use super::font_face_snapshot::FontFaceSnapshot;
use super::pointer_key::{PointerKey, PointerLookup};
use super::tree::TreeScopeID;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData, retain_style_value};
use crate::fork::ForkShared;
use libgfx_rust::font::{FrozenFontList, FrozenFontListRef};
use smallvec::SmallVec;
use std::sync::Arc;

impl GenericFontLanguage {
    /// Whether the generic families name other fonts for some languages on this platform.
    pub(super) const CHOOSES_FONTS: bool = cfg!(any(target_os = "macos", windows));

    pub(super) fn from_tag(tag: &[u16]) -> Self {
        use ak::Utf16View;

        let mut subtags = tag.split(|&unit| unit == u16::from(b'-'));
        let language = Utf16View::Utf16(subtags.next().unwrap_or_default());
        if language.eq_ignore_ascii_case("ja") {
            return Self::Japanese;
        }
        if language.eq_ignore_ascii_case("ko") {
            return Self::Korean;
        }
        if !language.eq_ignore_ascii_case("zh") {
            return Self::Default;
        }

        let script_or_region = subtags
            .find(|part| {
                part.len() != 3
                    || !part
                        .iter()
                        .all(|&unit| u8::try_from(unit).is_ok_and(|c| c.is_ascii_alphabetic()))
            })
            .unwrap_or_default();
        if ["Hant", "TW", "HK", "MO"]
            .iter()
            .any(|tag| Utf16View::Utf16(script_or_region).eq_ignore_ascii_case(tag))
        {
            Self::TraditionalChinese
        } else {
            Self::SimplifiedChinese
        }
    }

    pub(super) fn for_family(self, family: Option<&crate::css::style_value::StyleValueData>) -> Self {
        use crate::css::style_compute::keyword;
        use crate::css::style_value::StyleValueData;

        if self != Self::Default
            && let Some(StyleValueData::ValueList { values, .. }) = family
            && values.as_slice().iter().any(|value| {
                matches!(
                    value.data(),
                    StyleValueData::Keyword {
                        keyword: keyword::SERIF | keyword::SANS_SERIF | keyword::MONOSPACE
                    }
                )
            })
        {
            return self;
        }
        Self::Default
    }
}

/// The scalars of a request, as bits: a request answers another exactly where both name the same
/// values and these are equal.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FontRequestScalars {
    font_size_raw: i32,
    font_weight: u64,
    font_width: u64,
    font_size_adjust_value: u64,
    font_feature_values_scope: u32,
    // NB: An f32's bits, which keep the request within its size.
    font_oblique_angle: u32,
    generic_font_language: GenericFontLanguage,
    /// The slope in the low two bits, and the synthesis bits above them, which keeps the request within its size.
    font_slope_and_synthesis: u8,
    font_size_adjust: FontSizeAdjustKind,
    metric_and_optical_sizing: u8,
}

impl FontRequestScalars {
    fn of(request: &FontResolutionRequest) -> Self {
        Self {
            font_size_raw: request.font_size_raw,
            font_weight: request.font_weight.to_bits(),
            font_width: request.font_width.to_bits(),
            font_size_adjust_value: request.font_size_adjust_value.to_bits(),
            font_oblique_angle: (request.font_oblique_angle as f32).to_bits(),
            font_feature_values_scope: request.font_feature_values_scope,
            generic_font_language: request.generic_font_language,
            font_slope_and_synthesis: (request.font_slope as u8 & 3) | (request.font_synthesis << 2),
            font_size_adjust: request.font_size_adjust,
            metric_and_optical_sizing: (request.font_size_adjust_metric << 1) | request.font_optical_sizing,
        }
    }
}

/// A hash of the identities of the values `request` names and of its scalars, which the cache
/// finds its resolutions by.
fn request_identity_hash(request: &FontResolutionRequest) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = crate::fast_hash::fast_hasher();
    request.font_family.address.hash(&mut hasher);
    for value in request.font_feature_values {
        value.address.hash(&mut hasher);
    }
    FontRequestScalars::of(request).hash(&mut hasher);
    hasher.finish()
}

/// The value a request names by `handle`, or none for a null one.
fn requested_value(handle: FfiHostHandle) -> Option<&'static crate::css::style_value::StyleValueData> {
    // SAFETY: A request names live style values for as long as it is asked about.
    (!handle.as_pointer().is_null())
        .then(|| unsafe { &*handle.as_pointer().cast::<crate::css::style_value::StyleValueData>() })
}

/// A hash of the content of the values a request names.
fn request_content_hash(request: &FontResolutionRequest) -> u64 {
    let mut hash =
        requested_value(request.font_family).map_or(0, crate::css::style_value::StyleValueData::content_hash);
    for value in request.font_feature_values {
        hash = hash.rotate_left(7)
            ^ requested_value(value).map_or(0, crate::css::style_value::StyleValueData::content_hash);
    }
    hash ^ request.generic_font_language as u64
}

/// A request for a font, which holds the values it names alive for their identities, with its
/// scalars and the generation of the font environment it was made for.
#[derive(Clone)]
pub(crate) struct FontRequest {
    family: RetainedStyleValueData,
    /// The feature values, each empty where the property has its initial value, boxed only where
    /// any is set: most requests name none.
    feature_values: Option<Box<[RetainedStyleValueData; FONT_RESOLUTION_FEATURE_INPUT_COUNT]>>,
    scalars: FontRequestScalars,
    generation: u64,
}

const _: () = assert!(size_of::<FontRequest>() <= 64);

impl FontRequest {
    pub fn new(ffi: FontResolutionRequest) -> Self {
        let retain = |handle: FfiHostHandle| {
            if handle.as_pointer().is_null() {
                return RetainedStyleValueData::none();
            }
            // SAFETY: A request names live style values, a reference to which this takes.
            unsafe { RetainedStyleValueData::from_retained_pointer(retain_style_value(handle.as_pointer().cast())) }
        };
        let names_feature_values = ffi
            .font_feature_values
            .iter()
            .any(|value| !value.as_pointer().is_null());
        Self {
            family: retain(ffi.font_family),
            feature_values: names_feature_values.then(|| Box::new(ffi.font_feature_values.map(retain))),
            scalars: FontRequestScalars::of(&ffi),
            generation: ffi.font_environment_generation,
        }
    }

    /// The request, made for the font environment of `generation`.
    pub fn for_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// The generation of the font environment the request was made for.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The request as style names it, by the values this holds.
    pub(super) fn ffi(&self) -> FontResolutionRequest {
        let handle = |value: &RetainedStyleValueData| FfiHostHandle::from_pointer(value.pointer().cast());
        let scalars = self.scalars;
        FontResolutionRequest {
            font_family: handle(&self.family),
            font_feature_values: match &self.feature_values {
                Some(values) => std::array::from_fn(|index| handle(&values[index])),
                None => [FfiHostHandle::from_pointer(std::ptr::null()); FONT_RESOLUTION_FEATURE_INPUT_COUNT],
            },
            font_size_raw: scalars.font_size_raw,
            font_slope: i32::from(scalars.font_slope_and_synthesis & 3),
            font_weight: f64::from_bits(scalars.font_weight),
            font_width: f64::from_bits(scalars.font_width),
            generic_font_language: scalars.generic_font_language,
            font_optical_sizing: scalars.metric_and_optical_sizing & 1,
            font_oblique_angle: f64::from(f32::from_bits(scalars.font_oblique_angle)),
            font_synthesis: scalars.font_slope_and_synthesis >> 2,
            font_size_adjust: scalars.font_size_adjust,
            font_size_adjust_metric: scalars.metric_and_optical_sizing >> 1,
            font_size_adjust_value: f64::from_bits(scalars.font_size_adjust_value),
            font_feature_values_scope: scalars.font_feature_values_scope,
            font_environment_generation: self.generation,
        }
    }

    fn feature_value_at(&self, index: usize) -> Option<&StyleValueData> {
        self.feature_values.as_ref()?[index].optional_data()
    }

    /// The value of a feature input, or none where the request names none.
    pub(super) fn feature_value(&self, input: FontResolutionFeatureInput) -> Option<&StyleValueData> {
        self.feature_value_at(input as usize)
    }

    /// The families of the `font-family` list, each a keyword of a generic one or a name.
    pub(super) fn families(&self) -> &[RetainedStyleValueData] {
        match self.family.data() {
            StyleValueData::ValueList { values, .. } => values.as_slice(),
            _ => std::slice::from_ref(&self.family),
        }
    }

    /// The same request with another `font-size-adjust`.
    fn with_font_size_adjust(&self, kind: FontSizeAdjustKind, metric: u8, value: f64) -> Self {
        let mut request = self.clone();
        let scalars = &mut request.scalars;
        scalars.font_size_adjust = kind;
        scalars.font_size_adjust_value = value.to_bits();
        scalars.metric_and_optical_sizing = (metric << 1) | (scalars.metric_and_optical_sizing & 1);
        request
    }

    /// Whether the request names the values `request` names, by identity, and has its scalars:
    /// it is the same request, whatever generation either was made for.
    fn is(&self, request: &FontResolutionRequest) -> bool {
        self.scalars == FontRequestScalars::of(request)
            && self.family.pointer() as usize == request.font_family.address
            && (0..FONT_RESOLUTION_FEATURE_INPUT_COUNT).all(|index| {
                self.feature_values
                    .as_ref()
                    .map_or(0, |values| values[index].pointer() as usize)
                    == request.font_feature_values[index].address
            })
    }

    /// Whether both requests name equal values, by whatever identities, and have the same scalars, whatever generation
    /// either was made for.
    pub(super) fn asks_for_the_same_as(&self, other: &Self) -> bool {
        self.names_values_equal_to(&other.ffi())
    }

    /// Hashes what `asks_for_the_same_as` compares.
    pub(super) fn hash_content(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        request_content_hash(&self.ffi()).hash(hasher);
        self.scalars.hash(hasher);
    }

    /// Whether the request names values equal to those `request` names, by whatever identities,
    /// and has its scalars.
    fn names_values_equal_to(&self, request: &FontResolutionRequest) -> bool {
        self.scalars == FontRequestScalars::of(request)
            && self.family.optional_data() == requested_value(request.font_family)
            && (0..FONT_RESOLUTION_FEATURE_INPUT_COUNT)
                .all(|index| self.feature_value_at(index) == requested_value(request.font_feature_values[index]))
    }
}

/// What a request resolved to, with one reference to the cascade it names: a lookup answers with a live
/// cascade for as long as the resolution stands.
pub(super) struct HeldResolvedFont(pub(super) ResolvedFont);

impl HeldResolvedFont {
    fn new(resolved: ResolvedFontCascade) -> Self {
        let ResolvedFontCascade {
            cascade,
            font_size_adjust_from_font,
        } = resolved;
        // The metric probe must not load a face: the first available font answers without one.
        let first_available_font = cascade.live_first_available_font();
        let metrics = &first_available_font.facts().metrics;
        Self(ResolvedFont {
            first_available_font: FfiHostHandle::from_pointer(first_available_font.as_raw()),
            ascent: metrics.ascent,
            descent: metrics.descent,
            line_gap: metrics.line_gap,
            x_height: metrics.x_height,
            cap_height: metrics.cap_height,
            zero_advance: metrics.advance_of_ascii_zero,
            ideographic_advance_or_nan: cascade.live_ideographic_advance().unwrap_or(f32::NAN),
            font_size_adjust_from_font: font_size_adjust_from_font as f32,
            font_cascade_list: FfiHostHandle::from_pointer(Arc::into_raw(cascade).cast()),
        })
    }
}

impl HeldResolvedFont {
    /// A reference of its own to the cascade.
    fn cascade(&self) -> Arc<FrozenFontList> {
        let cascade = self.0.font_cascade_list.as_pointer().cast::<FrozenFontList>();
        // SAFETY: This owns one reference to the cascade, which an Arc made, so it is live. The Arc made here owns the
        //         one taken here.
        unsafe {
            Arc::increment_strong_count(cascade);
            Arc::from_raw(cascade)
        }
    }
}

impl Clone for HeldResolvedFont {
    fn clone(&self) -> Self {
        // SAFETY: This owns one reference, so the cascade is live. The copy owns the one taken here.
        std::mem::forget(unsafe { FrozenFontListRef::retain(self.0.font_cascade_list.as_pointer()) });
        Self(self.0)
    }
}

impl Drop for HeldResolvedFont {
    fn drop(&mut self) {
        // SAFETY: This owns one reference, which it gives up here.
        drop(unsafe { FrozenFontListRef::adopt(self.0.font_cascade_list.as_pointer()) });
    }
}

/// One resolution: the request it answers and what it resolved to.
#[derive(Clone)]
struct FontResolution {
    request: FontRequest,
    ffi: HeldResolvedFont,
}

/// The resolutions of one generation, with the indices a lookup finds them by.
#[derive(Clone, Default)]
struct FontResolutions {
    /// Each holding its request once.
    resolutions: Vec<FontResolution>,
    /// The resolutions by the hash of their requests' identities.
    by_identity: HashMap<u64, SmallVec<[u32; 1]>>,
    /// The resolutions by the content of the values their requests name, for a request naming
    /// equal values by other identities.
    by_content: HashMap<u64, SmallVec<[u32; 1]>>,
}

impl FontResolutions {
    fn heap_size(&self) -> usize {
        use crate::heap_size::{map_bytes, small_vec_bytes, vec_bytes};
        vec_bytes(&self.resolutions)
            + self
                .resolutions
                .iter()
                .filter(|resolution| resolution.request.feature_values.is_some())
                .count()
                * size_of::<[RetainedStyleValueData; FONT_RESOLUTION_FEATURE_INPUT_COUNT]>()
            + map_bytes(&self.by_identity)
            + self.by_identity.values().map(small_vec_bytes).sum::<usize>()
            + map_bytes(&self.by_content)
            + self.by_content.values().map(small_vec_bytes).sum::<usize>()
    }

    /// The resolution of `request`, made for its very values.
    fn find(&self, request: &FontResolutionRequest) -> Option<&FontResolution> {
        self.by_identity
            .get(&request_identity_hash(request))?
            .iter()
            .map(|&index| &self.resolutions[index as usize])
            .find(|resolution| resolution.request.is(request))
    }
}

/// The resolutions this document has already been given, keyed by content and scoped to one
/// font-environment generation. This is retained engine state: an evaluation step reads it and
/// never calls the host.
///
/// Each resolution holds a reference to the cascade it names, so the cache answers with live cascades whatever the
/// document's memo forgets meanwhile. A lookup answers only for the generation the cache was filled at.
///
/// A fork of the render state shares the resolutions, and so the references, until either side writes.
#[derive(Clone, Default)]
pub(super) struct FontResolutionCache {
    generation: Option<u64>,
    resolutions: ForkShared<FontResolutions>,
    /// Whether a lookup finds a resolution made for equal values by other identities, which a
    /// style pass needs: it computes the values its requests name anew each time.
    matches_by_content: bool,
    /// Whether this is the cache of a fork of the render state, which the document's memo keeps no record of what it
    /// resolves for.
    resolves_for_fork: bool,
    /// The requests the earlier generations resolved, which the next one is likely to be asked
    /// for again.
    carried: Vec<FontRequest>,
    /// How many resolutions there were after unused ones were last let go of.
    kept_by_last_trim: usize,
    /// The shadow tree scopes whose own `@font-feature-values` the published table carries.
    feature_values_shadow_scopes: Box<[TreeScopeID]>,
}

impl FontResolutionCache {
    /// The bytes the cache holds on the heap, but for the values its requests name, which their
    /// declarations and records hold too.
    pub(super) fn heap_size(&self) -> usize {
        use crate::heap_size::vec_bytes;
        self.resolutions.heap_size()
            + vec_bytes(&self.carried)
            + size_of_val::<[TreeScopeID]>(&self.feature_values_shadow_scopes)
    }

    pub fn matches_by_content(&self) -> bool {
        self.matches_by_content
    }

    pub fn set_matches_by_content(&mut self, matches_by_content: bool) {
        self.matches_by_content = matches_by_content;
    }

    pub fn publish_feature_values_shadow_scopes(&mut self, scopes: Box<[TreeScopeID]>) {
        self.feature_values_shadow_scopes = scopes;
    }

    pub fn feature_values_shadow_scopes(&self) -> &[TreeScopeID] {
        &self.feature_values_shadow_scopes
    }

    /// Has the cache resolve as that of a fork of the render state does, from here on. The fork resolves what the
    /// state it forked resolved as that state did, at the generation of its inputs, whatever the host's font
    /// environment moved to since.
    pub fn resolve_for_fork(&mut self) {
        self.resolves_for_fork = true;
    }

    /// Forget every resolution, as the host published the font faces of a later generation.
    pub fn forget_earlier_generations(&mut self) {
        self.generation = None;
        self.carry_requests();
    }

    pub fn prepare(&mut self, generation: u64) {
        if self.generation != Some(generation) {
            self.carry_requests();
            self.generation = Some(generation);
        }
    }

    /// Forget every resolution, keeping the requests they answered.
    fn carry_requests(&mut self) {
        let resolutions = self.resolutions.take();
        self.kept_by_last_trim = 0;
        self.carried
            .extend(resolutions.resolutions.into_iter().map(|resolution| resolution.request));
    }

    /// Take the requests the earlier generations resolved, which no resolution of this one
    /// answers yet.
    pub fn take_carried_requests(&mut self) -> Vec<FontRequest> {
        // NB: A request carried over several generations is carried once for each, the latest last.
        let mut taken: HashMap<u64, SmallVec<[usize; 1]>> = HashMap::default();
        let mut requests: Vec<FontRequest> = Vec::new();
        for request in std::mem::take(&mut self.carried).into_iter().rev() {
            let ffi = request.ffi();
            if self.resolutions.find(&ffi).is_some() {
                continue;
            }
            let same = taken.entry(request_identity_hash(&ffi)).or_default();
            if same.iter().any(|&index| requests[index].is(&ffi)) {
                continue;
            }
            same.push(requests.len());
            requests.push(request);
        }
        requests.reverse();
        requests
    }

    pub fn lookup(&self, request: FontResolutionRequest) -> Option<ResolvedFont> {
        if self.generation != Some(request.font_environment_generation) {
            return None;
        }
        if let Some(resolution) = self.resolutions.find(&request) {
            return Some(resolution.ffi.0);
        }
        if !self.matches_by_content {
            return None;
        }
        // A family or feature value equal to one a resolution was made for resolves the same.
        let candidates = self.resolutions.by_content.get(&request_content_hash(&request))?;
        candidates.iter().find_map(|&index| {
            let resolution = &self.resolutions.resolutions[index as usize];
            resolution
                .request
                .names_values_equal_to(&request)
                .then_some(resolution.ffi.0)
        })
    }

    /// Takes in what the threads of a pass resolved. Nothing waits on the requests carried from the generations before
    /// any more: a pass resolves what it asks for. Answers how many fonts they resolved.
    pub(super) fn take_in_pass_fonts(&mut self, pass_fonts: PassFonts) -> usize {
        let mut resolved = pass_fonts.into_resolved();
        let Some(generation) = resolved.generation else {
            return 0;
        };
        self.prepare(generation);
        self.carried.clear();
        let resolutions = resolved.resolutions.take().resolutions;
        let count = resolutions.len();
        for resolution in resolutions {
            self.insert(resolution.request, resolution.ffi);
        }
        count
    }

    fn insert(&mut self, request: FontRequest, ffi: HeldResolvedFont) {
        let request_ffi = request.ffi();
        let identity_hash = request_identity_hash(&request_ffi);
        let resolutions = &mut *self.resolutions;
        let resolution = FontResolution { request, ffi };
        let same_request = resolutions.by_identity.get(&identity_hash).and_then(|indices| {
            indices
                .iter()
                .copied()
                .find(|&index| resolutions.resolutions[index as usize].request.is(&request_ffi))
        });
        if let Some(index) = same_request {
            resolutions.resolutions[index as usize] = resolution;
            return;
        }
        let index = u32::try_from(resolutions.resolutions.len()).expect("a document resolves fewer than 2^32 fonts");
        resolutions.resolutions.push(resolution);
        resolutions.by_identity.entry(identity_hash).or_default().push(index);
        resolutions
            .by_content
            .entry(request_content_hash(&request_ffi))
            .or_default()
            .push(index);
    }
}

/// How many resolutions the cache holds before it lets go of those that no style uses.
const RESOLUTIONS_KEPT_UNUSED: usize = 256;

impl FontResolutionCache {
    /// Lets go of the resolutions whose cascades no style uses, here and in the memo of `resolver`, once there are many
    /// more than there were after the last time. Styles that come and go name few fonts, but a font size that follows
    /// the size of the viewport or an animation names a font for each size it takes.
    #[expect(
        clippy::mutable_key_type,
        reason = "a PointerKey hashes and compares the address of its font list"
    )]
    pub(super) fn trim_unused(&mut self, resolver: &FontResolverHost) {
        // NB: A canvas resolves its fonts through the memo alone.
        let memo = &resolver.font_faces.memo;
        let count = self.resolutions.resolutions.len().max(memo.cascade_count());
        if count <= RESOLUTIONS_KEPT_UNUSED.max(self.kept_by_last_trim * 2) {
            return;
        }
        // NB: A fork that shares the resolutions may ask for any of them.
        let Some(resolutions) = self.resolutions.unshared_mut() else {
            return;
        };
        let mut held: HashMap<PointerKey<Arc<FrozenFontList>>, usize> = HashMap::default();
        for resolution in &resolutions.resolutions {
            *held.entry(PointerKey::new(&resolution.ffi.cascade(), ())).or_default() += 1;
        }
        let unused = memo.forget_unused(&held);
        let kept = std::mem::take(resolutions).resolutions;
        for resolution in kept {
            if !unused.contains(&PointerLookup::new(&resolution.ffi.cascade(), ())) {
                self.insert(resolution.request, resolution.ffi);
            }
        }
        self.kept_by_last_trim = self.resolutions.resolutions.len().max(memo.cascade_count());
    }
}

/// The document's `@font-face` table as published, and the memo of the cascades resolved from it.
#[derive(Clone, Default)]
pub struct PublishedFontFaces {
    pub(super) snapshot: Arc<FontFaceSnapshot>,
    pub(super) memo: Arc<FontCascadeMemo>,
}

/// The cascade that a request resolved to.
pub(crate) struct ResolvedFontCascade {
    pub(crate) cascade: Arc<FrozenFontList>,
    /// As `ResolvedFont` names it.
    font_size_adjust_from_font: f64,
}

impl PublishedFontFaces {
    pub fn environment_generation(&self) -> u64 {
        self.snapshot.generation()
    }

    /// Resolves a request against the table, through the memo, with nothing else of the document.
    pub(crate) fn resolve(&self, request: &FontRequest, resolved_for: ResolvedFor) -> ResolvedFontCascade {
        let resolve = |request| self.memo.resolve(&self.snapshot, request, resolved_for);
        if request.scalars.font_size_adjust != FontSizeAdjustKind::FromFont {
            return ResolvedFontCascade {
                cascade: resolve(request.clone()),
                font_size_adjust_from_font: 0.0,
            };
        }
        // https://drafts.csswg.org/css-fonts-5/#valdef-font-size-adjust-from-font
        // Computes to the <number> corresponding to the specified metric of the first available font, if it exists.
        // Otherwise, the same as none.
        // NB: The element's other fonts are then sized by that number.
        let metric = request.scalars.metric_and_optical_sizing >> 1;
        let probe = resolve(request.with_font_size_adjust(FontSizeAdjustKind::FromFont, 0, 0.0));
        let aspect_value = font_size_adjust_aspect_value(probe.live_first_available_font(), metric);
        let adjusted = if aspect_value > 0.0 {
            request.with_font_size_adjust(FontSizeAdjustKind::Number, metric, aspect_value)
        } else {
            request.with_font_size_adjust(FontSizeAdjustKind::None, 0, 0.0)
        };
        ResolvedFontCascade {
            cascade: resolve(adjusted),
            font_size_adjust_from_font: aspect_value,
        }
    }
}

/// The table an engine resolves fonts against.
/// NB: The memo and the choices of the font plugin are behind locks of their own, and the table is immutable. One thread
///     at a time resolves all the same: the one running the rounds of a pass, or a thread of a pass holding the lock of
///     `PassFonts`.
///
/// Only a ScriptHook can run script, or update style or layout.
#[derive(Clone)]
pub(super) struct FontResolverHost {
    font_faces: PublishedFontFaces,
    /// The answer to every request in a unit test, which has no installed fonts to resolve one with.
    #[cfg(test)]
    answer: Option<fn() -> HeldResolvedFont>,
}

impl FontResolverHost {
    pub(super) fn new(font_faces: PublishedFontFaces) -> Self {
        Self {
            font_faces,
            #[cfg(test)]
            answer: None,
        }
    }

    #[cfg(test)]
    pub(super) fn answering_with(answer: fn() -> HeldResolvedFont) -> Self {
        Self {
            font_faces: PublishedFontFaces::default(),
            answer: Some(answer),
        }
    }

    /// The table the document published last, which every later resolution reads.
    pub(super) fn publish(&mut self, font_faces: PublishedFontFaces) {
        self.font_faces = font_faces;
    }

    /// Service a synchronous request: a memo miss
    /// builds and freezes a cascade from the document's font face state. Pending web faces remain
    /// in the returned cascade and retain the host's rendering-triggered loading behavior.
    pub fn refill(&self, cache: &mut FontResolutionCache, request: FontRequest) {
        cache.prepare(request.generation);
        #[cfg(test)]
        if let Some(answer) = self.answer {
            cache.insert(request, answer());
            return;
        }
        let resolved_for = if cache.resolves_for_fork {
            ResolvedFor::Fork
        } else {
            ResolvedFor::Engine
        };
        let resolved = self.font_faces.resolve(&request, resolved_for);
        cache.insert(request, HeldResolvedFont::new(resolved));
    }
}

/// The fonts the threads of a style pass resolve as they first ask for them, one thread at a time under the lock, the
/// others going on with what they have. What they resolve joins the cache as the pass ends.
pub(super) struct PassFonts {
    resolver: FontResolverHost,
    resolved: std::sync::RwLock<FontResolutionCache>,
}

impl PassFonts {
    /// What a pass reading `cache` resolves through `resolver`.
    pub(super) fn new(resolver: &FontResolverHost, cache: &FontResolutionCache) -> Self {
        Self {
            resolver: resolver.clone(),
            resolved: std::sync::RwLock::new(FontResolutionCache {
                matches_by_content: cache.matches_by_content,
                resolves_for_fork: cache.resolves_for_fork,
                ..Default::default()
            }),
        }
    }

    /// The resolution of `request`, resolved now where no thread of the pass did yet.
    pub(super) fn resolve(&self, request: FontResolutionRequest) -> ResolvedFont {
        let lock_failed = "no thread panicked while resolving a font";
        if let Some(resolved) = self.resolved.read().expect(lock_failed).lookup(request) {
            return resolved;
        }
        let mut resolved = self.resolved.write().expect(lock_failed);
        if let Some(resolution) = resolved.lookup(request) {
            return resolution;
        }
        self.resolver.refill(&mut resolved, FontRequest::new(request));
        resolved.lookup(request).expect("a resolved request has its resolution")
    }

    /// What the pass resolved.
    fn into_resolved(self) -> FontResolutionCache {
        self.resolved
            .into_inner()
            .expect("no thread panicked while resolving a font")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RESOLVES: AtomicUsize = AtomicUsize::new(0);
    /// The cascades that the resolvers of the two tests answer with.
    static LIST: LazyLock<Arc<FrozenFontList>> = LazyLock::new(|| Arc::new(FrozenFontList::empty()));
    static FORK_LIST: LazyLock<Arc<FrozenFontList>> = LazyLock::new(|| Arc::new(FrozenFontList::empty()));

    fn resolve_font() -> HeldResolvedFont {
        RESOLVES.fetch_add(1, Ordering::Relaxed);
        // NB: A resolution holds a reference to the cascade.
        HeldResolvedFont(ResolvedFont {
            font_cascade_list: FfiHostHandle::from_pointer(Arc::into_raw(Arc::clone(&LIST)).cast()),
            ..Default::default()
        })
    }

    #[test]
    fn font_resolution_cache_is_engine_owned_and_generation_scoped() {
        RESOLVES.store(0, Ordering::Relaxed);
        let references = Arc::strong_count(&LIST);
        let family = RetainedStyleValueData::from_owned(StyleValueData::Keyword { keyword: 1 });
        let host = FontResolverHost::answering_with(resolve_font);
        let mut resolver = FontResolutionCache::default();
        let mut request = FontResolutionRequest {
            font_family: crate::css::style::bridge::FfiHostHandle::from_pointer(family.pointer().cast()),
            font_feature_values: [crate::css::style::bridge::FfiHostHandle::from_pointer(std::ptr::null());
                FONT_RESOLUTION_FEATURE_INPUT_COUNT],
            font_size_raw: 1024,
            font_slope: 0,
            font_weight: 400.0,
            font_width: 100.0,
            font_optical_sizing: 0,
            generic_font_language: GenericFontLanguage::Default,
            font_oblique_angle: 14.0,
            font_synthesis: 0,
            font_size_adjust: FontSizeAdjustKind::None,
            font_size_adjust_metric: 0,
            font_size_adjust_value: 0.0,
            font_feature_values_scope: 0,
            font_environment_generation: 1,
        };

        resolver.prepare(1);
        assert!(resolver.lookup(request).is_none());
        assert_eq!(RESOLVES.load(Ordering::Relaxed), 0);
        host.refill(&mut resolver, FontRequest::new(request));
        let first = resolver.lookup(request).unwrap();
        assert_eq!(
            resolver.lookup(request).unwrap().font_cascade_list,
            first.font_cascade_list
        );
        assert_eq!(RESOLVES.load(Ordering::Relaxed), 1);
        // The cache holds a reference to the cascade of each resolution, for as long as it answers with it.
        assert_eq!(Arc::strong_count(&LIST), references + 1);

        request.font_environment_generation = 2;
        assert!(resolver.lookup(request).is_none());
        resolver.prepare(2);
        assert_eq!(Arc::strong_count(&LIST), references);
        host.refill(&mut resolver, FontRequest::new(request));
        resolver.lookup(request).unwrap();
        assert_eq!(RESOLVES.load(Ordering::Relaxed), 2);
        assert_eq!(Arc::strong_count(&LIST), references + 1);

        drop(resolver);
        assert_eq!(Arc::strong_count(&LIST), references);
    }

    #[test]
    fn trimming_lets_go_of_the_cascades_that_no_style_uses() {
        let family = RetainedStyleValueData::from_owned(StyleValueData::Keyword { keyword: 3 });
        let host = FontResolverHost::new(PublishedFontFaces::default());
        let mut cache = FontResolutionCache::default();
        cache.prepare(1);
        let request_of_size = |font_size_raw| FontResolutionRequest {
            font_family: FfiHostHandle::from_pointer(family.pointer().cast()),
            font_feature_values: [FfiHostHandle::from_pointer(std::ptr::null()); FONT_RESOLUTION_FEATURE_INPUT_COUNT],
            font_size_raw,
            font_slope: 0,
            font_weight: 400.0,
            font_width: 100.0,
            font_optical_sizing: 0,
            generic_font_language: GenericFontLanguage::Default,
            font_oblique_angle: 14.0,
            font_synthesis: 0,
            font_size_adjust: FontSizeAdjustKind::None,
            font_size_adjust_metric: 0,
            font_size_adjust_value: 0.0,
            font_feature_values_scope: 0,
            font_environment_generation: 1,
        };
        let resolve = |cache: &mut FontResolutionCache, size| {
            let cascade = Arc::new(FrozenFontList::empty());
            let request = FontRequest::new(request_of_size(size));
            host.font_faces.memo.remember_for_test(request.clone(), cascade.clone());
            let font_cascade_list = FfiHostHandle::from_pointer(Arc::into_raw(cascade.clone()).cast());
            cache.insert(
                request,
                HeldResolvedFont(ResolvedFont {
                    font_cascade_list,
                    ..Default::default()
                }),
            );
            cascade
        };

        // Few resolutions stay, whether or not a style uses them.
        let kept_unused = i32::try_from(RESOLUTIONS_KEPT_UNUSED).unwrap();
        let used = resolve(&mut cache, 0);
        for size in 1..kept_unused {
            resolve(&mut cache, size);
        }
        cache.trim_unused(&host);
        assert_eq!(cache.resolutions.resolutions.len(), RESOLUTIONS_KEPT_UNUSED);

        // One more is too many while a fork does not share them.
        resolve(&mut cache, kept_unused);
        let fork = cache.clone();
        cache.trim_unused(&host);
        assert_eq!(cache.resolutions.resolutions.len(), RESOLUTIONS_KEPT_UNUSED + 1);
        drop(fork);
        cache.trim_unused(&host);
        assert_eq!(cache.resolutions.resolutions.len(), 1);
        assert_eq!(host.font_faces.memo.cascade_count(), 1);
        let kept = cache.lookup(request_of_size(0)).unwrap();
        assert_eq!(kept.font_cascade_list.as_pointer(), Arc::as_ptr(&used).cast());
        assert!(cache.lookup(request_of_size(1)).is_none());

        // Those that only the memo holds count as well.
        for size in 1..=kept_unused {
            let request = FontRequest::new(request_of_size(size));
            let cascade = Arc::new(FrozenFontList::empty());
            host.font_faces.memo.remember_for_test(request, cascade);
        }
        cache.trim_unused(&host);
        assert_eq!(host.font_faces.memo.cascade_count(), 1);
    }

    fn resolve_fork_font() -> HeldResolvedFont {
        // NB: A resolution holds a reference to the cascade.
        HeldResolvedFont(ResolvedFont {
            font_cascade_list: FfiHostHandle::from_pointer(Arc::into_raw(Arc::clone(&FORK_LIST)).cast()),
            ..Default::default()
        })
    }

    #[test]
    fn a_forks_cache_answers_what_it_copied_and_holds_the_cascades() {
        let references = Arc::strong_count(&FORK_LIST);
        let family = RetainedStyleValueData::from_owned(StyleValueData::Keyword { keyword: 2 });
        let host = FontResolverHost::answering_with(resolve_fork_font);
        let mut resolver = FontResolutionCache::default();
        let request = FontResolutionRequest {
            font_family: crate::css::style::bridge::FfiHostHandle::from_pointer(family.pointer().cast()),
            font_feature_values: [crate::css::style::bridge::FfiHostHandle::from_pointer(std::ptr::null());
                FONT_RESOLUTION_FEATURE_INPUT_COUNT],
            font_size_raw: 2048,
            font_slope: 0,
            font_weight: 700.0,
            font_width: 100.0,
            font_optical_sizing: 0,
            generic_font_language: GenericFontLanguage::Default,
            font_oblique_angle: 14.0,
            font_synthesis: 0,
            font_size_adjust: FontSizeAdjustKind::None,
            font_size_adjust_metric: 0,
            font_size_adjust_value: 0.0,
            font_feature_values_scope: 0,
            font_environment_generation: 1,
        };
        host.refill(&mut resolver, FontRequest::new(request));
        assert!(resolver.lookup(request).is_some());

        assert_eq!(Arc::strong_count(&FORK_LIST), references + 1);

        // The fork answers what the cache it copied answered, and keeps the cascades alive once that cache forgets
        // them, as it does when the host publishes another generation.
        let mut fork = resolver.clone();
        fork.resolve_for_fork();
        resolver.forget_earlier_generations();
        assert!(resolver.lookup(request).is_none());
        assert!(fork.lookup(request).is_some());
        assert_eq!(Arc::strong_count(&FORK_LIST), references + 1);
        drop(fork);
        assert_eq!(Arc::strong_count(&FORK_LIST), references);
        drop(resolver);
        assert_eq!(Arc::strong_count(&FORK_LIST), references);
    }
}
