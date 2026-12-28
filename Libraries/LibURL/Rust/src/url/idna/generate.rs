/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use icu_normalizer::properties::{CanonicalComposition, CanonicalDecomposition, Decomposed};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use icu_normalizer::{DecomposingNormalizer, properties::CanonicalCombiningClassMap};
use idna_adapter::{Adapter, RTL_MASK};

#[path = "status.rs"]
mod status;

// Derive a compact subset of the non-transitional UTS #46 mapping table from
// the same Unicode data as the full processor. A scalar may be mapped in
// isolation only if normalization cannot change it at a character boundary.
pub(crate) fn generate_idna_tables() -> std::io::Result<()> {
    let nfd = DecomposingNormalizer::new_nfd();
    let combining_class = CanonicalCombiningClassMap::new();
    let adapter = Adapter::new();
    let scalars = || (0..=u32::from(char::MAX)).filter_map(char::from_u32);

    // In NFD, a starter cannot reorder across the preceding character. It
    // also cannot compose with it if it never appears after the first scalar
    // in any canonical decomposition. This includes Hangul composition.
    let compose = CanonicalComposition::new();
    let decompose = CanonicalDecomposition::new();
    let mut compositions = [0u64; status::SLOTS];
    let mut decompositions = [0u16; status::SLOTS];
    let mut forward = vec![false; char::MAX as usize + 1];
    let mut combines = vec![false; char::MAX as usize + 1];
    let mut classes = BTreeSet::new();
    let mut composed_classes = BTreeSet::from([0]);
    let mut trail = vec![false; char::MAX as usize + 1];
    for c in scalars() {
        let ccc = combining_class.get_u8(c);
        if ccc != 0 {
            classes.insert(ccc);
        }
        if let Decomposed::Expansion(a, b) = decompose.decompose(c)
            && compose.compose(a, b).is_some()
        {
            if !(0xac00..0xac00 + 11172).contains(&u32::from(c)) && compose.compose(a, b) == Some(c) {
                let pair = status::pair(a, b);
                let mut index = status::slot(pair);
                while compositions[index] != 0 {
                    index = (index + 1) & (status::SLOTS - 1);
                    assert_ne!(index, status::slot(pair));
                }
                compositions[index] = (pair << status::BITS) | u64::from(c);
                if combining_class.get_u8(b) != 0 {
                    let mut reverse = status::slot(u64::from(c));
                    while decompositions[reverse] != 0 {
                        reverse = (reverse + 1) & (status::SLOTS - 1);
                    }
                    decompositions[reverse] = u16::try_from(index + 1).unwrap();
                }
            }
            composed_classes.insert(combining_class.get_u8(b));
            combines[b as usize] = true;
            forward[a as usize] = true;
        }
        for (i, t) in nfd.normalize_iter(std::iter::once(c)).skip(1).enumerate() {
            assert!(i < 3);
            trail[t as usize] = true;
        }
    }
    let classes = Vec::from_iter(classes);
    let composed_classes = Vec::from_iter(composed_classes);
    assert!(composed_classes.len() <= usize::from(status::TRAILING_MARK - status::STARTER));
    let rank = |class| composed_classes.binary_search(&class).ok().map(|rank| rank as u8);
    assert!(classes.len() <= 256 - usize::from(status::MARK));
    let boundary_before = |c| {
        let first = nfd.normalize_iter(std::iter::once(c)).next().unwrap();
        combining_class.get_u8(first) == 0 && !trail[first as usize]
    };
    assert!((0..=127).all(|c| boundary_before(char::from(c))));

    let classify = |c| {
        let mut mapped = adapter.map_normalize(std::iter::once(c));
        let Some(first) = mapped.next() else {
            return status::IGNORE;
        };
        if first == char::REPLACEMENT_CHARACTER {
            return status::DISALLOWED;
        }
        if !boundary_before(first) {
            let class = combining_class.get_u8(c);
            if class == 0
                && first == c
                && !adapter.is_mark(c)
                && adapter.map_normalize(std::iter::once(c)).nth(1).is_none()
                && !adapter.bidi_class(c).to_mask().intersects(RTL_MASK)
                && matches!(decompose.decompose(c), Decomposed::Default)
            {
                return status::SECOND;
            }
            if first == c
                && adapter.is_mark(c)
                && mapped.next().is_none()
                && !adapter.bidi_class(first).to_mask().intersects(RTL_MASK)
                && matches!(decompose.decompose(c), Decomposed::Default)
            {
                if class == 0 {
                    return status::TRAILING_MARK;
                }
                if combines[c as usize] {
                    return status::COMBINING + rank(class).unwrap();
                }
                return status::MARK + classes.binary_search(&class).unwrap() as u8;
            }
            return status::NORMALIZE;
        }
        if mapped.next().is_some() {
            return status::MAP;
        }
        if first.is_ascii() {
            return first as u8;
        }
        if matches!(first, '\u{200c}' | '\u{200d}') {
            return if first == c { status::JOINER } else { status::MAP };
        }
        let simple = matches!(decompose.decompose(first), Decomposed::Default);
        let rtl = adapter.bidi_class(first).to_mask().intersects(RTL_MASK);
        if adapter.is_mark(first) {
            return if first != c {
                status::MAP
            } else if simple && !rtl {
                status::SPACING_MARK
            } else {
                status::NORMALIZE
            };
        }
        if rtl {
            return if first != c {
                status::MAP
            } else if simple {
                status::RTL
            } else {
                status::RTL_COMPOSED
            };
        }
        if first == c {
            if simple && !forward[c as usize] {
                return status::VALID;
            }
            let last = nfd.normalize_iter(std::iter::once(c)).last().unwrap();
            if let Some(index) = rank(combining_class.get_u8(last)) {
                return status::STARTER + index;
            }
            unreachable!("unexpected combining class")
        } else if u32::from(first) == u32::from(c) + 32 {
            status::ADD_32
        } else if u32::from(first) == u32::from(c) + 1 {
            status::ADD_1
        } else {
            status::MAP
        }
    };

    // Deduplicate equal pages. Most of the Unicode range maps to a handful
    // of pages of entirely disallowed or entirely unchanged scalars.
    let mut expansions = Vec::new();
    let classify = |c: char| {
        let operation = classify(c);
        if operation != status::MAP && operation != status::NORMALIZE {
            return operation;
        }
        let mapped: Vec<_> = adapter.map_normalize(std::iter::once(c)).collect();
        if mapped == [c] {
            assert_eq!(operation, status::NORMALIZE);
            let parts = nfd.normalize_iter(std::iter::once(c)).collect::<Vec<_>>();
            assert!(
                parts.len() > 1
                    && parts.iter().all(|&m| matches!(
                        classify(m),
                        status::SECOND | status::SPACING_MARK | status::TRAILING_MARK..
                    ))
            );
            assert!(!adapter.bidi_class(c).to_mask().intersects(RTL_MASK));
            expansions.push((c, parts, false));
            return operation;
        }
        if mapped.contains(&' ') || mapped.contains(&char::REPLACEMENT_CHARACTER) {
            return status::DISALLOWED;
        }
        let special = operation == status::NORMALIZE
            || adapter.is_mark(mapped[0])
            || mapped.iter().any(|&v| matches!(v, '.' | '\u{200c}' | '\u{200d}'));
        let rtl = mapped
            .iter()
            .any(|&v| adapter.bidi_class(v).to_mask().intersects(RTL_MASK));
        expansions.push((c, mapped, rtl));
        if special { status::MAP } else { status::EXPAND }
    };
    let (index, values) = make_pages(status::DISALLOWED, classify);
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("idna-compositions.rs"), format!("{compositions:?}"))?;
    std::fs::write(out.join("idna-decompositions.rs"), format!("{decompositions:?}"))?;
    let mut mark_classes = [0u8; 256];
    for (i, &class) in classes.iter().enumerate() {
        mark_classes[usize::from(status::MARK) + i] = class;
    }
    for (i, &class) in composed_classes.iter().enumerate() {
        mark_classes[usize::from(status::COMBINING) + i] = class;
    }
    for c in scalars().filter(|&v| combining_class.get_u8(v) != 0) {
        let n = c as usize;
        let op = values[usize::from(index[n >> 8]) * 256 + (n & 255)];
        if adapter.map_normalize(std::iter::once(c)).eq(std::iter::once(c)) {
            assert_eq!(combining_class.get_u8(c), mark_classes[usize::from(op)]);
        }
    }
    std::fs::write(out.join("idna-classes.bin"), mark_classes)?;
    write_expansions(&out, &expansions)?;
    write_properties(&out, &adapter)?;
    std::fs::write(out.join("idna-index.bin"), index)?;
    std::fs::write(out.join("idna-values.bin"), values)
}

fn make_pages(default: u8, mut classify: impl FnMut(char) -> u8) -> (Vec<u8>, Vec<u8>) {
    let mut pages = BTreeMap::new();
    let mut index = Vec::new();
    let mut values = Vec::new();
    for high in 0..=u32::from(char::MAX) >> 8 {
        let page: [u8; 256] =
            std::array::from_fn(|low| char::from_u32(high << 8 | low as u32).map_or(default, &mut classify));
        let page_index = u8::try_from(pages.len()).expect("Too many distinct UTS #46 mapping pages");
        index.push(*pages.entry(page).or_insert_with(|| {
            values.extend_from_slice(&page);
            page_index
        }));
    }
    (index, values)
}

// Only a small subset of combinations of bidi and joining properties
// occurs. Index the distinct sets with one byte per scalar.
fn write_properties(out: &std::path::Path, adapter: &Adapter) -> std::io::Result<()> {
    use idna_adapter::{
        FIRST_BC_MASK, LAST_LTR_MASK, LAST_RTL_MASK, LEFT_OR_DUAL_JOINING_MASK, MIDDLE_LTR_MASK, MIDDLE_RTL_MASK,
        RIGHT_OR_DUAL_JOINING_MASK,
    };
    let mut dictionary = Vec::<u16>::new();
    let mut indices = BTreeMap::new();
    let (index, values) = make_pages(0, |c| {
        let class = adapter.bidi_class(c);
        let mask = class.to_mask();
        let joining = adapter.joining_type(c);
        let mut flags = 0;
        if mask.intersects(FIRST_BC_MASK) {
            flags |= status::FIRST;
        }
        if class.is_ltr() {
            flags |= status::LTR;
        }
        if mask.intersects(LAST_LTR_MASK) {
            flags |= status::LAST_LTR;
        }
        if mask.intersects(LAST_RTL_MASK) {
            flags |= status::LAST_RTL;
        }
        if mask.intersects(MIDDLE_LTR_MASK) {
            flags |= status::MIDDLE_LTR;
        }
        if mask.intersects(MIDDLE_RTL_MASK) {
            flags |= status::MIDDLE_RTL;
        }
        if class.is_european_number() {
            flags |= status::EUROPEAN;
        }
        if class.is_arabic_number() {
            flags |= status::ARABIC;
        }
        if class.is_nonspacing_mark() {
            flags |= status::NONSPACING;
        }
        if adapter.is_mark(c) {
            flags |= status::IS_MARK;
        }
        if adapter.is_virama(c) {
            flags |= status::VIRAMA;
        }
        if joining.to_mask().intersects(LEFT_OR_DUAL_JOINING_MASK) {
            flags |= status::LEFT;
        }
        if joining.to_mask().intersects(RIGHT_OR_DUAL_JOINING_MASK) {
            flags |= status::RIGHT;
        }
        if joining.is_transparent() {
            flags |= status::TRANSPARENT;
        }
        *indices.entry(flags).or_insert_with(|| {
            let i = u8::try_from(dictionary.len()).unwrap();
            dictionary.push(flags);
            i
        })
    });
    std::fs::write(out.join("idna-property-index.bin"), index)?;
    std::fs::write(out.join("idna-property-values.bin"), values)?;
    std::fs::write(out.join("idna-properties.rs"), format!("&{dictionary:?}"))
}

// Store sparse mappings by Unicode page. A 64-bit occupancy mask and
// population count give the dense offset of a mapping within the page.
fn write_expansions(out: &std::path::Path, entries: &[(char, Vec<char>, bool)]) -> std::io::Result<()> {
    use std::io::Write;
    let mut pages = Vec::new();
    let mut ranks = Vec::<u16>::new();
    let mut masks = Vec::<u64>::new();
    let mut offsets = Vec::<u16>::new();
    let mut values = Vec::<char>::new();
    for page in entries.chunk_by(|x, y| x.0 as u32 >> 8 == y.0 as u32 >> 8) {
        let high = page[0].0 as usize >> 8;
        pages.resize(high + 1, 0u8);
        pages[high] = u8::try_from(ranks.len() / 4).unwrap();
        let mut bits = [0u64; 4];
        let mut rank = offsets.len();
        for (c, mapping, bidi) in page {
            let code = *c as usize;
            bits[code >> 6 & 3] |= 1 << (code & 63);
            offsets.push(values.len() as u16 | u16::from(*bidi) << 15);
            values.extend_from_slice(mapping);
        }
        for word in bits {
            ranks.push(u16::try_from(rank).unwrap());
            rank += word.count_ones() as usize;
            masks.push(word);
        }
    }
    assert!(values.len() < 1 << 15);
    offsets.push(values.len() as u16);
    let mut file = std::io::BufWriter::new(std::fs::File::create(out.join("idna-expansions.rs"))?);
    writeln!(file, "static PAGES:[u8;{}]={pages:?};", pages.len())?;
    writeln!(file, "static RANKS:[u16;{}]={ranks:?};", ranks.len())?;
    writeln!(file, "static MASKS:[u64;{}]={masks:?};", masks.len())?;
    writeln!(file, "static OFFSETS:[u16;{}]={offsets:?};", offsets.len())?;
    writeln!(file, "static VALUES:[char;{}]={values:?};", values.len())?;
    file.flush()
}
