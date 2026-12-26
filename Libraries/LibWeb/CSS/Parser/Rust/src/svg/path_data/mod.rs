/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum PathInstruction {
    MoveTo {
        absolute: bool,
        point: [f32; 2],
    },
    ClosePath,
    LineTo {
        absolute: bool,
        point: [f32; 2],
    },
    HorizontalLineTo {
        absolute: bool,
        x: f32,
    },
    VerticalLineTo {
        absolute: bool,
        y: f32,
    },
    CurveTo {
        absolute: bool,
        control_point_1: [f32; 2],
        control_point_2: [f32; 2],
        point: [f32; 2],
    },
    SmoothCurveTo {
        absolute: bool,
        control_point_2: [f32; 2],
        point: [f32; 2],
    },
    QuadraticBezierCurveTo {
        absolute: bool,
        control_point: [f32; 2],
        point: [f32; 2],
    },
    SmoothQuadraticBezierCurveTo {
        absolute: bool,
        point: [f32; 2],
    },
    EllipticalArc {
        absolute: bool,
        radius: [f32; 2],
        x_axis_rotation: f32,
        large_arc: bool,
        sweep: bool,
        point: [f32; 2],
    },
}

#[cfg(any(all(target_arch = "aarch64", target_feature = "neon"), target_arch = "x86_64"))]
mod simd;
#[cfg(not(any(all(target_arch = "aarch64", target_feature = "neon"), target_arch = "x86_64")))]
mod simd {
    #[derive(Default)]
    pub(super) struct Masks;
    pub(super) fn pair<T>(_: &[T], _: &mut Masks) -> Option<([f32; 2], usize)> {
        None
    }
}

pub(super) trait Unit: Copy {
    fn ascii(self) -> u8;
    fn parse_float(input: &[Self]) -> Option<f32>;

    #[cfg(any(all(target_arch = "aarch64", target_feature = "neon"), target_arch = "x86_64"))]
    fn block(input: &[Self; 16]) -> [u8; 16] {
        input.map(Self::ascii)
    }
}

impl Unit for u8 {
    #[inline(always)]
    fn ascii(self) -> u8 {
        self
    }

    fn parse_float(input: &[Self]) -> Option<f32> {
        std::str::from_utf8(input).ok()?.parse().ok()
    }
}

impl Unit for u16 {
    #[inline(always)]
    fn ascii(self) -> u8 {
        // Saturate so non-ASCII units, including unpaired surrogates, cannot alias ASCII syntax.
        self.min(255) as u8
    }

    fn parse_float(input: &[Self]) -> Option<f32> {
        let bytes: smallvec::SmallVec<[u8; 32]> = input.iter().map(|c| c.ascii()).collect();
        u8::parse_float(&bytes)
    }
}

struct Cursor<'a, T, const SIMD: bool> {
    input: &'a [T],
    masks: simd::Masks,
}

impl<'a, T: Unit, const SIMD: bool> Cursor<'a, T, SIMD> {
    #[inline(always)]
    fn peek(&self) -> u8 {
        self.input.first().map_or(0, |c| c.ascii())
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), b' ' | b'\n' | b'\t' | b'\r' | 12) {
            self.input = &self.input[1..];
        }
    }

    #[inline(always)]
    fn separator(&mut self) {
        let next = self.peek();
        if next > b',' {
            return;
        }
        // A single space or comma is enough unless another separator follows.
        if matches!(next, b' ' | b',') && self.input.get(1).is_none_or(|c| c.ascii() > b',') {
            self.input = &self.input[1..];
            return;
        }
        self.whitespace();
        if self.peek() == b',' {
            self.input = &self.input[1..];
            self.whitespace();
        }
    }

    fn starts_number(&self) -> bool {
        let mut cursor = Self {
            input: self.input,
            masks: Default::default(),
        };
        if matches!(cursor.peek(), b'-' | b'+') {
            cursor.input = &cursor.input[1..];
        }
        if cursor.peek() == b'.' {
            cursor.input = &cursor.input[1..];
        }
        cursor.peek().is_ascii_digit()
    }

    fn extended_number(&mut self, start: &[T], value: u64, digits: usize, fraction: usize) -> Option<f32> {
        let mut exponent = 0i32;
        // INTEROP: Chromium and WebKit start an exponent only if another character follows the e and
        //          it isn't the m or x of an em or ex unit. Once started, the exponent needs a digit.
        if matches!(self.peek(), b'e' | b'E')
            && let Some(next) = self.input.get(1)
            && !matches!(next.ascii(), b'm' | b'x')
        {
            self.input = &self.input[1..];
            let negative = self.peek() == b'-';
            if negative || self.peek() == b'+' {
                self.input = &self.input[1..];
            }
            if !self.peek().is_ascii_digit() {
                return None;
            }
            while let [first, rest @ ..] = self.input {
                let digit = first.ascii().wrapping_sub(b'0');
                if digit > 9 {
                    break;
                }
                // Anything past this bound will use the original text below.
                exponent = (exponent * 10 + i32::from(digit)).min(100);
                self.input = rest;
            }
            if negative {
                exponent = -exponent;
            }
        }
        // Both operands are exact in binary64. A second rounding can change the
        // result only when the first one landed exactly halfway between two f32s.
        // Nonzero values here are normal in both formats, with 29 extra bits in f64.
        if digits <= 15 {
            const POWERS: [f64; 23] = [
                1., 10., 100., 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18,
                1e19, 1e20, 1e21, 1e22,
            ];
            let power = exponent - fraction as i32;
            if let Some(scale) = POWERS.get(power.unsigned_abs() as usize) {
                let rounded = if power < 0 {
                    value as f64 / scale
                } else {
                    value as f64 * scale
                };
                if rounded.to_bits() & ((1 << 29) - 1) != 1 << 28 {
                    return Some(rounded as f32);
                }
            }
        }
        T::parse_float(&start[..start.len() - self.input.len()])
    }

    #[inline(always)]
    fn digits(&mut self, mut value: u64) -> u64 {
        // Wrapping is harmless here. We discard this accumulator beyond fifteen digits.
        while let [first, rest @ ..] = self.input {
            let digit = first.ascii().wrapping_sub(b'0');
            if digit > 9 {
                break;
            }
            value = value.wrapping_mul(10).wrapping_add(u64::from(digit));
            self.input = rest;
        }
        value
    }

    #[inline(always)]
    fn number(&mut self) -> Option<f32> {
        let negative = self.peek() == b'-';
        if negative || self.peek() == b'+' {
            self.input = &self.input[1..];
        }
        let start = self.input;
        let value = self.digits(0);
        let integer_digits = start.len() - self.input.len();
        let next = self.peek();
        // Every integer with at most seven decimal digits is exactly representable in binary32.
        if (1..=7).contains(&integer_digits) && !matches!(next, b'.' | b'e' | b'E') {
            let number = value as f32;
            self.separator();
            return Some(if negative { -number } else { number });
        }
        self.finish_number(start, value, integer_digits, negative)
    }

    fn finish_number(&mut self, start: &'a [T], mut value: u64, integer_digits: usize, negative: bool) -> Option<f32> {
        let mut fraction = 0;
        if self.peek() == b'.' {
            self.input = &self.input[1..];
            let after_dot = self.input.len();
            value = self.digits(value);
            fraction = after_dot - self.input.len();
            if fraction == 0 {
                self.input = start;
                return None;
            }
        }
        let digits = integer_digits + fraction;
        if digits == 0 {
            self.input = start;
            return None;
        }
        // Both operands are exact in binary32. One division gives the correctly rounded result.
        let number = if digits <= 9 && value <= 1 << 24 && !matches!(self.peek(), b'e' | b'E') {
            const SCALE: [f32; 10] = [1., 10., 100., 1000., 1e4, 1e5, 1e6, 1e7, 1e8, 1e9];
            value as f32 / SCALE[fraction]
        } else {
            self.extended_number(start, value, digits, fraction)?
        };
        self.separator();
        Some(if negative { -number } else { number })
    }

    #[inline(always)]
    fn pair(&mut self) -> Option<[f32; 2]> {
        if SIMD && let Some((point, consumed)) = simd::pair(self.input, &mut self.masks) {
            self.input = &self.input[consumed..];
            return Some(point);
        }
        Some([self.number()?, self.number()?])
    }

    fn flag(&mut self) -> Option<bool> {
        let flag = self.peek();
        if !matches!(flag, b'0' | b'1') {
            return None;
        }
        self.input = &self.input[1..];
        self.separator();
        Some(flag == b'1')
    }

    fn instruction(&mut self, command: u8, absolute: bool) -> Option<PathInstruction> {
        use PathInstruction::*;
        Some(match command {
            b'm' => MoveTo {
                absolute,
                point: self.pair()?,
            },
            b'l' => LineTo {
                absolute,
                point: self.pair()?,
            },
            b'h' => HorizontalLineTo {
                absolute,
                x: self.number()?,
            },
            b'v' => VerticalLineTo {
                absolute,
                y: self.number()?,
            },
            b'c' => CurveTo {
                absolute,
                control_point_1: self.pair()?,
                control_point_2: self.pair()?,
                point: self.pair()?,
            },
            b's' => SmoothCurveTo {
                absolute,
                control_point_2: self.pair()?,
                point: self.pair()?,
            },
            b'q' => QuadraticBezierCurveTo {
                absolute,
                control_point: self.pair()?,
                point: self.pair()?,
            },
            b't' => SmoothQuadraticBezierCurveTo {
                absolute,
                point: self.pair()?,
            },
            b'a' => EllipticalArc {
                absolute,
                radius: self.pair()?,
                x_axis_rotation: self.number()?,
                large_arc: self.flag()?,
                sweep: self.flag()?,
                point: self.pair()?,
            },
            _ => return None,
        })
    }
}

pub(super) fn parse<T: Unit, const SIMD: bool>(
    input: &[T],
    allow_error_recovery: bool,
) -> Option<Vec<PathInstruction>> {
    let mut cursor = Cursor::<_, SIMD> {
        input,
        masks: Default::default(),
    };
    cursor.whitespace();
    if cursor.input.is_empty() {
        return Some(Vec::new());
    }

    // Estimate for compact paths such as "M0 0L12 34". Limit the up-front allocation for large inputs.
    const MIN_CAPACITY: usize = 4;
    let mut instructions = Vec::with_capacity((cursor.input.len() / 6).clamp(MIN_CAPACITY, 4096));
    'path: while let [first, rest @ ..] = cursor.input {
        let absolute = first.ascii().is_ascii_uppercase();
        let mut command = first.ascii().to_ascii_lowercase();
        cursor.input = rest;
        cursor.whitespace();
        if command == b'z' {
            instructions.push(PathInstruction::ClosePath);
            continue;
        }
        loop {
            let Some(instruction) = cursor.instruction(command, absolute) else {
                if allow_error_recovery {
                    break 'path;
                }
                return None;
            };
            instructions.push(instruction);
            if cursor.peek() > b'9' || !cursor.starts_number() {
                break;
            }
            // https://www.w3.org/TR/SVG2/paths.html#PathDataMovetoCommands
            // NB: "M 1 2 3 4" is equivalent to "M 1 2 L 3 4".
            if command == b'm' {
                command = b'l';
            }
        }
    }
    if instructions
        .first()
        .is_some_and(|first| !matches!(first, PathInstruction::MoveTo { .. }))
    {
        return None;
    }

    // Curves, long numbers and error recovery can leave most of the estimate unused. CSS may retain
    // this vector for the lifetime of the style, so release excess capacity beyond normal Vec growth.
    if instructions.capacity() > (instructions.len() * 2).max(MIN_CAPACITY) {
        instructions.shrink_to_fit();
    }
    Some(instructions)
}

#[cfg(test)]
mod tests;
