/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Makes QR code symbols, as ISO/IEC 18004 has them, for text that the browser shows to a camera. The symbols have
//! error correction level M.

/// The largest version of a symbol. A symbol of version v has 17 + 4v modules on a side.
const MAXIMUM_VERSION: usize = 40;

/// How many error correction codewords each block has at level M, by version.
const ERROR_CORRECTION_CODEWORDS_PER_BLOCK: [u8; MAXIMUM_VERSION] = [
    10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
];

/// How many blocks the codewords are in at level M, by version.
const BLOCK_COUNTS: [u8; MAXIMUM_VERSION] = [
    1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33,
    35, 37, 38, 40, 43, 45, 47, 49,
];

/// The characters of the alphanumeric mode. The value of a character is its place here.
const ALPHANUMERIC_CHARACTERS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// A run of digits shorter than this is not worth a segment of its own between segments of another mode.
const SHORTEST_NUMERIC_SEGMENT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Numeric,
    Alphanumeric,
    Byte,
}

impl Mode {
    fn indicator(self) -> u32 {
        match self {
            Self::Numeric => 1,
            Self::Alphanumeric => 2,
            Self::Byte => 4,
        }
    }

    /// How many bits say how many characters a segment has.
    fn character_count_bits(self, version: usize) -> usize {
        let widths = match self {
            Self::Numeric => [10, 12, 14],
            Self::Alphanumeric => [9, 11, 13],
            Self::Byte => [8, 16, 16],
        };
        match version {
            ..=9 => widths[0],
            10..=26 => widths[1],
            _ => widths[2],
        }
    }
}

struct Segment<'a> {
    mode: Mode,
    characters: &'a [u8],
}

impl Segment<'_> {
    /// How many bits the segment takes in a symbol of the version, or nothing when it has too many characters.
    fn bit_count(&self, version: usize) -> Option<usize> {
        let count = self.characters.len();
        let count_bits = self.mode.character_count_bits(version);
        if count >= 1 << count_bits {
            return None;
        }
        let data_bits = match self.mode {
            Mode::Numeric => count / 3 * 10 + [0, 4, 7][count % 3],
            Mode::Alphanumeric => count / 2 * 11 + count % 2 * 6,
            Mode::Byte => count * 8,
        };
        Some(4 + count_bits + data_bits)
    }

    fn write(&self, bits: &mut Bits, version: usize) {
        bits.push(self.mode.indicator(), 4);
        bits.push(self.characters.len() as u32, self.mode.character_count_bits(version));
        match self.mode {
            Mode::Numeric => {
                for group in self.characters.chunks(3) {
                    let value = group
                        .iter()
                        .fold(0, |value, digit| value * 10 + u32::from(digit - b'0'));
                    bits.push(value, group.len() * 3 + 1);
                }
            }
            Mode::Alphanumeric => {
                for pair in self.characters.chunks(2) {
                    let value = pair
                        .iter()
                        .fold(0, |value, character| value * 45 + alphanumeric_value(*character));
                    bits.push(value, if pair.len() == 2 { 11 } else { 6 });
                }
            }
            Mode::Byte => {
                for byte in self.characters {
                    bits.push(u32::from(*byte), 8);
                }
            }
        }
    }
}

fn alphanumeric_value(character: u8) -> u32 {
    ALPHANUMERIC_CHARACTERS
        .iter()
        .position(|candidate| *candidate == character)
        .expect("The character is one of the alphanumeric mode") as u32
}

/// The text in segments: the long runs of digits in numeric mode, and what is between them in alphanumeric mode.
/// Text with a character that the alphanumeric mode does not have is one segment of bytes.
fn segments_of(text: &[u8]) -> Vec<Segment<'_>> {
    if text.is_empty() {
        return Vec::new();
    }
    if !text.iter().all(|character| ALPHANUMERIC_CHARACTERS.contains(character)) {
        return vec![Segment {
            mode: Mode::Byte,
            characters: text,
        }];
    }

    let mut segments: Vec<Segment<'_>> = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let is_digit = text[start].is_ascii_digit();
        let length = text[start..]
            .iter()
            .take_while(|character| character.is_ascii_digit() == is_digit)
            .count();
        let run = start..start + length;
        let mode = if is_digit && (length >= SHORTEST_NUMERIC_SEGMENT || length == text.len()) {
            Mode::Numeric
        } else {
            Mode::Alphanumeric
        };
        match segments.last_mut() {
            // NB: The runs are next to each other in the text, so two of them in one mode are one segment.
            Some(last) if last.mode == mode => {
                let last_start = run.start - last.characters.len();
                last.characters = &text[last_start..run.end];
            }
            _ => segments.push(Segment {
                mode,
                characters: &text[run.clone()],
            }),
        }
        start = run.end;
    }
    segments
}

#[derive(Default)]
struct Bits(Vec<bool>);

impl Bits {
    /// Appends the lowest `count` bits of the value, the highest of them first.
    fn push(&mut self, value: u32, count: usize) {
        for bit in (0..count).rev() {
            self.0.push(value >> bit & 1 != 0);
        }
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn to_bytes(&self) -> Vec<u8> {
        self.0
            .chunks(8)
            .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | u8::from(*bit)))
            .collect()
    }
}

fn side_length(version: usize) -> usize {
    17 + 4 * version
}

/// How many modules of a symbol hold codewords, and are no part of a function pattern.
fn data_module_count(version: usize) -> usize {
    let mut count = (16 * version + 128) * version + 64;
    if version >= 2 {
        let alignment_count = version / 7 + 2;
        count -= (25 * alignment_count - 10) * alignment_count - 55;
        if version >= 7 {
            count -= 36;
        }
    }
    count
}

fn codeword_count(version: usize) -> usize {
    data_module_count(version) / 8
}

fn data_codeword_count(version: usize) -> usize {
    let error_correction_codewords =
        usize::from(ERROR_CORRECTION_CODEWORDS_PER_BLOCK[version - 1]) * usize::from(BLOCK_COUNTS[version - 1]);
    codeword_count(version) - error_correction_codewords
}

/// The product of two elements of GF(2^8), with the polynomial x^8 + x^4 + x^3 + x^2 + 1.
fn multiply(left: u8, right: u8) -> u8 {
    let mut product = 0;
    for bit in (0..8).rev() {
        product = (product << 1) ^ ((product >> 7) * 0x1d);
        product ^= (right >> bit & 1) * left;
    }
    product
}

/// The coefficients of the generator polynomial of the Reed-Solomon code with so many error correction codewords,
/// from the highest power down, without the leading one.
fn generator_polynomial(degree: usize) -> Vec<u8> {
    let mut coefficients = vec![0; degree];
    coefficients[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for index in 0..degree {
            coefficients[index] = multiply(coefficients[index], root);
            if index + 1 < degree {
                coefficients[index] ^= coefficients[index + 1];
            }
        }
        root = multiply(root, 2);
    }
    coefficients
}

fn error_correction_codewords(data: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut remainder = vec![0; generator.len()];
    for byte in data {
        let factor = byte ^ remainder.remove(0);
        remainder.push(0);
        for (coefficient, generator_coefficient) in remainder.iter_mut().zip(generator) {
            *coefficient ^= multiply(*generator_coefficient, factor);
        }
    }
    remainder
}

/// The codewords of the symbol in the order that they go into it: the data codewords of the blocks in turns, and
/// then their error correction codewords in turns.
fn codewords_with_error_correction(data: &[u8], version: usize) -> Vec<u8> {
    let block_count = usize::from(BLOCK_COUNTS[version - 1]);
    let error_correction_length = usize::from(ERROR_CORRECTION_CODEWORDS_PER_BLOCK[version - 1]);
    let total = codeword_count(version);
    // NB: The blocks at the end have one data codeword more than the ones at the start.
    let short_block_count = block_count - total % block_count;
    let short_data_length = total / block_count - error_correction_length;

    let generator = generator_polynomial(error_correction_length);
    let mut blocks = Vec::with_capacity(block_count);
    let mut rest = data;
    for index in 0..block_count {
        let length = short_data_length + usize::from(index >= short_block_count);
        let (block, after) = rest.split_at(length);
        rest = after;
        blocks.push((block, error_correction_codewords(block, &generator)));
    }

    let mut codewords = Vec::with_capacity(total);
    for index in 0..=short_data_length {
        codewords.extend(blocks.iter().filter_map(|(block, _)| block.get(index)));
    }
    for index in 0..error_correction_length {
        codewords.extend(blocks.iter().map(|(_, error_correction)| error_correction[index]));
    }
    codewords
}

/// Where the centers of the alignment patterns are, on both axes.
fn alignment_pattern_positions(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let count = version / 7 + 2;
    let step = if version == 32 {
        26
    } else {
        (version * 4 + count * 2 + 1) / (count * 2 - 2) * 2
    };
    let mut positions = vec![6];
    positions.extend(
        (0..count - 1)
            .rev()
            .map(|index| side_length(version) - 7 - index * step),
    );
    positions
}

/// A QR code symbol. A module is dark or light, and the symbol needs four light modules around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrCode {
    size: usize,
    modules: Vec<bool>,
}

struct Builder {
    version: usize,
    size: usize,
    modules: Vec<bool>,
    /// The modules of the function patterns, which hold no codewords and take no mask.
    is_function: Vec<bool>,
}

impl Builder {
    fn new(version: usize) -> Self {
        let size = side_length(version);
        let mut builder = Self {
            version,
            size,
            modules: vec![false; size * size],
            is_function: vec![false; size * size],
        };
        builder.draw_function_patterns();
        builder
    }

    fn is_dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    fn set_function(&mut self, x: usize, y: usize, is_dark: bool) {
        self.modules[y * self.size + x] = is_dark;
        self.is_function[y * self.size + x] = true;
    }

    fn draw_function_patterns(&mut self) {
        let size = self.size;
        for index in 0..size {
            self.set_function(6, index, index % 2 == 0);
            self.set_function(index, 6, index % 2 == 0);
        }

        self.draw_finder_pattern(3, 3);
        self.draw_finder_pattern(size - 4, 3);
        self.draw_finder_pattern(3, size - 4);

        let positions = alignment_pattern_positions(self.version);
        let last = positions.len().saturating_sub(1);
        for (row, y) in positions.iter().enumerate() {
            for (column, x) in positions.iter().enumerate() {
                // NB: The finder patterns are where three of the alignment patterns would be.
                let is_at_finder_pattern =
                    (column == 0 && row == 0) || (column == last && row == 0) || (column == 0 && row == last);
                if !is_at_finder_pattern {
                    self.draw_alignment_pattern(*x, *y);
                }
            }
        }

        // NB: The format information is not known before the mask is. This keeps its modules free of codewords.
        self.draw_format_information(0);
        self.draw_version_information();
    }

    /// A finder pattern with its center there, and the light modules that separate it from the rest.
    fn draw_finder_pattern(&mut self, center_x: usize, center_y: usize) {
        for dy in -4_isize..=4 {
            for dx in -4_isize..=4 {
                let (Some(x), Some(y)) = (center_x.checked_add_signed(dx), center_y.checked_add_signed(dy)) else {
                    continue;
                };
                if x >= self.size || y >= self.size {
                    continue;
                }
                let distance = dx.abs().max(dy.abs());
                self.set_function(x, y, distance != 2 && distance != 4);
            }
        }
    }

    fn draw_alignment_pattern(&mut self, center_x: usize, center_y: usize) {
        for dy in 0..5_usize {
            for dx in 0..5_usize {
                let distance = dx.abs_diff(2).max(dy.abs_diff(2));
                self.set_function(center_x + dx - 2, center_y + dy - 2, distance != 1);
            }
        }
    }

    /// The error correction level and the mask, in the two places that a symbol has them.
    fn draw_format_information(&mut self, mask: u32) {
        // NB: Level M has the bits 00. The ten bits after the level and the mask are those of a BCH code.
        let data = mask;
        let mut remainder = data;
        for _ in 0..10 {
            remainder = (remainder << 1) ^ ((remainder >> 9) * 0x537);
        }
        let bits = (data << 10 | remainder) ^ 0x5412;
        let bit = |index: usize| bits >> index & 1 != 0;
        let size = self.size;

        for index in 0..6 {
            self.set_function(8, index, bit(index));
        }
        self.set_function(8, 7, bit(6));
        self.set_function(8, 8, bit(7));
        self.set_function(7, 8, bit(8));
        for index in 9..15 {
            self.set_function(14 - index, 8, bit(index));
        }

        for index in 0..8 {
            self.set_function(size - 1 - index, 8, bit(index));
        }
        for index in 8..15 {
            self.set_function(8, size - 15 + index, bit(index));
        }
        // NB: This module is dark in every symbol.
        self.set_function(8, size - 8, true);
    }

    /// The version, in the two places that a symbol of version 7 and up has it.
    fn draw_version_information(&mut self) {
        if self.version < 7 {
            return;
        }
        let version = self.version as u32;
        let mut remainder = version;
        for _ in 0..12 {
            remainder = (remainder << 1) ^ ((remainder >> 11) * 0x1f25);
        }
        let bits = version << 12 | remainder;
        for index in 0..18 {
            let is_dark = bits >> index & 1 != 0;
            let near = index / 3;
            let far = self.size - 11 + index % 3;
            self.set_function(far, near, is_dark);
            self.set_function(near, far, is_dark);
        }
    }

    /// Puts the codewords in the modules that no function pattern has, in columns of two modules from the right.
    fn draw_codewords(&mut self, codewords: &[u8]) {
        let size = self.size;
        let mut bit_index = 0;
        let mut right = size - 1;
        loop {
            // NB: The vertical timing pattern has a column to itself.
            if right == 6 {
                right = 5;
            }
            let is_upward = (right + 1) & 2 == 0;
            for step in 0..size {
                let y = if is_upward { size - 1 - step } else { step };
                for x in [right, right - 1] {
                    if self.is_function[y * size + x] || bit_index >= codewords.len() * 8 {
                        continue;
                    }
                    let is_dark = codewords[bit_index / 8] >> (7 - bit_index % 8) & 1 != 0;
                    self.modules[y * size + x] = is_dark;
                    bit_index += 1;
                }
            }
            if right < 2 {
                break;
            }
            right -= 2;
        }
    }

    /// Inverts the modules of the codewords that the mask pattern names. A second time takes the mask away.
    fn apply_mask(&mut self, mask: u32) {
        for y in 0..self.size {
            for x in 0..self.size {
                let is_inverted = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                let index = y * self.size + x;
                self.modules[index] ^= is_inverted && !self.is_function[index];
            }
        }
    }

    /// How hard the symbol is to read, by the rules of the standard. A lower score is better.
    fn penalty(&self) -> usize {
        // NB: This is what a finder pattern looks like on a line, with the light modules on one side of it.
        const FINDER_LIKE: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
        let size = self.size;
        let mut penalty = 0;

        let mut line = vec![false; size];
        for is_row in [true, false] {
            for outer in 0..size {
                for (inner, module) in line.iter_mut().enumerate() {
                    *module = if is_row {
                        self.is_dark(inner, outer)
                    } else {
                        self.is_dark(outer, inner)
                    };
                }
                // Five and more modules of one color in a line.
                for run in line.chunk_by(|left, right| left == right) {
                    if run.len() >= 5 {
                        penalty += run.len() - 2;
                    }
                }
                for window in line.windows(FINDER_LIKE.len()) {
                    if window == FINDER_LIKE || window.iter().eq(FINDER_LIKE.iter().rev()) {
                        penalty += 40;
                    }
                }
            }
        }

        // Blocks of two by two modules of one color.
        for y in 0..size - 1 {
            for x in 0..size - 1 {
                let color = self.is_dark(x, y);
                if color == self.is_dark(x + 1, y)
                    && color == self.is_dark(x, y + 1)
                    && color == self.is_dark(x + 1, y + 1)
                {
                    penalty += 3;
                }
            }
        }

        // How far the share of dark modules is from one half, in steps of five percent.
        let dark = self.modules.iter().filter(|module| **module).count();
        let total = size * size;
        penalty += (dark * 20).abs_diff(total * 10) / total * 10;

        penalty
    }
}

impl QrCode {
    /// The smallest symbol that holds the text, or nothing when no symbol can hold it.
    ///
    /// NB: A reader takes the bytes of a symbol as ISO 8859-1 when the symbol does not say otherwise, which this
    ///     encoder never does. So there is no symbol for text that is not ASCII.
    pub fn encode(text: &str) -> Option<Self> {
        if !text.is_ascii() {
            return None;
        }
        let segments = segments_of(text.as_bytes());
        let bit_count = |version| {
            segments
                .iter()
                .try_fold(0_usize, |total, segment| Some(total + segment.bit_count(version)?))
        };
        let version = (1..=MAXIMUM_VERSION)
            .find(|version| bit_count(*version).is_some_and(|bits| bits <= data_codeword_count(*version) * 8))?;
        let capacity = data_codeword_count(version) * 8;

        let mut bits = Bits::default();
        for segment in &segments {
            segment.write(&mut bits, version);
        }
        // The terminator, which is cut off where the symbol has no room for it, and then zeros up to a whole byte.
        bits.push(0, (capacity - bits.len()).min(4));
        bits.push(0, bits.len().wrapping_neg() % 8);
        let mut data = bits.to_bytes();
        let padding = [0xec, 0x11].into_iter().cycle();
        data.extend(padding.take(capacity / 8 - data.len()));

        let mut builder = Builder::new(version);
        builder.draw_codewords(&codewords_with_error_correction(&data, version));

        let mut best_mask = 0;
        let mut lowest_penalty = usize::MAX;
        for mask in 0..8 {
            builder.apply_mask(mask);
            builder.draw_format_information(mask);
            let penalty = builder.penalty();
            if penalty < lowest_penalty {
                best_mask = mask;
                lowest_penalty = penalty;
            }
            builder.apply_mask(mask);
        }
        builder.apply_mask(best_mask);
        builder.draw_format_information(best_mask);

        Some(Self {
            size: builder.size,
            modules: builder.modules,
        })
    }

    /// How many modules the symbol has on a side.
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_codewords(text: &str, version: usize) -> Vec<u8> {
        let mut bits = Bits::default();
        for segment in segments_of(text.as_bytes()) {
            segment.write(&mut bits, version);
        }
        bits.push(0, 4);
        bits.push(0, bits.len().wrapping_neg() % 8);
        let mut data = bits.to_bytes();
        let padding = [0xec, 0x11].into_iter().cycle();
        data.extend(padding.take(data_codeword_count(version) - data.len()));
        data
    }

    fn rows(code: &QrCode) -> Vec<String> {
        (0..code.size())
            .map(|y| {
                (0..code.size())
                    .map(|x| if code.is_dark(x, y) { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn codewords_are_those_of_the_example_in_the_standard() {
        // NB: This is the symbol of version 1-M for "01234567", from Annex I of ISO/IEC 18004.
        let data = data_codewords("01234567", 1);
        assert_eq!(
            data,
            [
                0x10, 0x20, 0x0c, 0x56, 0x61, 0x80, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11
            ]
        );
        let codewords = codewords_with_error_correction(&data, 1);
        assert_eq!(
            codewords[16..],
            [0xa5, 0x24, 0xd4, 0xc1, 0xed, 0x36, 0xc7, 0x87, 0x2c, 0x55]
        );
    }

    #[test]
    fn text_goes_into_the_modes_that_take_the_fewest_bits() {
        let modes = |text: &str| {
            segments_of(text.as_bytes())
                .iter()
                .map(|segment| (segment.mode, segment.characters.len()))
                .collect::<Vec<_>>()
        };
        assert_eq!(modes(""), []);
        assert_eq!(modes("123"), [(Mode::Numeric, 3)]);
        assert_eq!(
            modes("FIDO:/0123456789"),
            [(Mode::Alphanumeric, 6), (Mode::Numeric, 10)]
        );
        assert_eq!(modes("A1B22C"), [(Mode::Alphanumeric, 6)]);
        assert_eq!(modes("12345678A12"), [(Mode::Numeric, 8), (Mode::Alphanumeric, 3)]);
        assert_eq!(modes("fido:/0123456789"), [(Mode::Byte, 16)]);
    }

    #[test]
    fn symbol_is_as_small_as_the_text_allows() {
        assert_eq!(QrCode::encode("").unwrap().size(), 21);
        // NB: A symbol of version 1-M holds 34 digits, and one of version 2-M holds 63.
        assert_eq!(QrCode::encode(&"7".repeat(34)).unwrap().size(), 21);
        assert_eq!(QrCode::encode(&"7".repeat(35)).unwrap().size(), 25);
        assert_eq!(QrCode::encode(&"7".repeat(63)).unwrap().size(), 25);
        assert_eq!(QrCode::encode(&"7".repeat(64)).unwrap().size(), 29);
        // NB: A symbol of version 40-M holds 5596 digits.
        assert_eq!(QrCode::encode(&"7".repeat(5596)).unwrap().size(), 177);
        assert_eq!(QrCode::encode(&"7".repeat(5597)), None);
    }

    #[test]
    fn every_version_has_as_many_codewords_as_its_blocks_take() {
        // NB: The data codewords of the versions at level M, from the standard.
        let expected = [16, 28, 44, 64, 86, 108, 124, 154, 182, 216];
        for (index, expected) in expected.iter().enumerate() {
            assert_eq!(data_codeword_count(index + 1), *expected);
        }
        for version in 1..=MAXIMUM_VERSION {
            let data = vec![0x5a; data_codeword_count(version)];
            assert_eq!(
                codewords_with_error_correction(&data, version).len(),
                codeword_count(version)
            );
        }
    }

    #[test]
    fn symbol_has_its_function_patterns() {
        let code = QrCode::encode("FIDO:/0123456789012345678901234567890123456789").unwrap();
        let size = code.size();
        let rows = rows(&code);
        for (x, y) in [(0, 0), (size - 7, 0), (0, size - 7)] {
            let finder: Vec<&str> = rows[y..y + 7].iter().map(|row| &row[x..x + 7]).collect();
            assert_eq!(
                finder,
                [
                    "#######", "#.....#", "#.###.#", "#.###.#", "#.###.#", "#.....#", "#######"
                ]
            );
        }
        for index in 8..size - 8 {
            assert_eq!(code.is_dark(index, 6), index % 2 == 0);
            assert_eq!(code.is_dark(6, index), index % 2 == 0);
        }
        assert!(code.is_dark(8, size - 8));
    }

    #[test]
    fn text_that_is_not_ascii_has_no_symbol() {
        assert!(QrCode::encode("caf\u{e9}").is_none());
        assert!(QrCode::encode("cafe").is_some());
    }

    #[test]
    fn symbol_is_one_that_a_reader_decodes() {
        // NB: A QR code reader gave the text back for this symbol.
        let code = QrCode::encode("FIDO:/0123456789").unwrap();
        assert_eq!(rows(&code), EXPECTED_SYMBOL);
    }

    const EXPECTED_SYMBOL: [&str; 21] = [
        "#######..#.##.#######",
        "#.....#...##..#.....#",
        "#.###.#.#.#.#.#.###.#",
        "#.###.#.###.#.#.###.#",
        "#.###.#.#...#.#.###.#",
        "#.....#.##.#..#.....#",
        "#######.#.#.#.#######",
        "........#.#..........",
        "#.#####..#.#..#####..",
        ".......##.####...###.",
        "#...###.#...##.#..##.",
        "##.#......###.#.##.##",
        "#.##.##..#..##.#..#.#",
        "........#.#.#.##..#.#",
        "#######..###..##.#...",
        "#.....#.###...####.##",
        "#.###.#.#..#.#.###...",
        "#.###.#.###.#.##.....",
        "#.###.#.###.#.##.##..",
        "#.....#...#.##.#.#..#",
        "#######.#...#.....#..",
    ];
}
