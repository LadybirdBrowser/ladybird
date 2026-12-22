/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

fn both(bytes: &[u8]) {
    let wide: Vec<_> = bytes.iter().map(|&x| u16::from(x)).collect();
    for recover in [true, false] {
        let expected = parse::<_, false>(bytes, recover);
        assert_eq!(parse::<_, true>(bytes, recover), expected, "{recover} {bytes:?}");
        assert_eq!(parse::<_, true>(&wide, recover), expected, "{recover} {wide:?}");
    }
}

#[test]
fn commands_and_truncations() {
    for path in [
        "M1 2 3 4z l5,6 h7 8 V9 10 C11 12 13 14 15 16 17 18 19 20 21 22 s23 24 25 26 Q27 28 29 30 t31 32 A33 34 35 0 1 36 37 a38 39 40 10 41 42",
        "M0,0 L134,10 M715,63 L412,25L601,20L134,140L911,121L200,0L292,3L19,72L1,3",
        "m.4.5-1+1.2e-7L1.E12 50. 5.0000000001 3.4028235677973366e38H9007199254740993V1e-46",
        "L1 2",
        "M1 2,",
        "M1 2 3",
        "M1 2 C3 4 5",
        "M1 2 L3 4 nope",
        "M1 2H1e+A1 2 3 024 5",
    ] {
        for end in 0..=path.len() {
            both(&path.as_bytes()[..end]);
        }
    }
}

#[test]
fn sparse_paths_do_not_retain_the_input_size_estimate() {
    let whitespace = " ".repeat(24 * 1024);
    let empty = parse::<_, true>(whitespace.as_bytes(), false).unwrap();
    assert_eq!(empty.capacity(), 0);

    for suffix in ["", "!"] {
        let input = format!("M0 0{suffix}{whitespace}");
        let instructions = parse::<_, true>(input.as_bytes(), true).unwrap();
        assert_eq!(instructions.len(), 1);
        assert!(instructions.capacity() <= 4);
    }
}

#[test]
fn decimal_rounding_and_negative_zero() {
    for number in [
        "0",
        "0.0",
        ".0",
        "0e0",
        "1e-1000",
        "16777215",
        "16777216",
        "16777217",
        "1234567890123456789012345678901234567890",
        // Rounding through f64 would give 0x3f800038 instead of 0x3f800037 for this magnitude.
        "1.00000661611557",
        "1.00000005960464477539062500001",
    ] {
        // Use the second minus as the separator and leave enough input for the SIMD pair decoder.
        let input = format!("M-{number}-{number}{}", "L1 2".repeat(32));
        both(input.as_bytes());
        let wide: Vec<_> = input.encode_utf16().collect();
        let expected = (-number.parse::<f32>().unwrap()).to_bits();
        for instructions in [
            parse::<_, true>(input.as_bytes(), false),
            parse::<_, true>(&wide, false),
        ] {
            let PathInstruction::MoveTo { point, .. } = instructions.unwrap()[0] else {
                panic!("Expected a moveto for {number}");
            };
            assert_eq!(point.map(f32::to_bits), [expected; 2], "{number}");
        }
    }
}

#[test]
fn all_short_decimal_layouts() {
    let mut numbers = Vec::new();
    for length in 1..=8 {
        for dot in 0..=length {
            let mut n = "19384756"[..length].to_owned();
            if dot < length {
                n.replace_range(dot..dot + 1, ".");
            }
            numbers.push(n);
        }
    }
    for x in &numbers {
        for y in &numbers {
            for separator in [",", "-", " ", ".", "+", " , ", "e"] {
                let input = format!("M-{x}{separator}{y}{}", "L1 2".repeat(18));
                both(input.as_bytes());
            }
        }
    }
}

#[test]
fn rejects_non_ascii_without_truncating_code_units() {
    let path = b"M12,35L19,72L2,4L51,63L444,444L123,456L599,10L1,2L4,0L7,20L53,11L1,2L0,4L5,3";
    for i in 0..path.len() {
        let mut bytes = *path;
        bytes[i] |= 128;
        assert!(parse::<_, true>(&bytes, false).is_none());
        both(&bytes);
        for high in [0x100, 0xd800, 0xdc00] {
            let mut wide = path.map(u16::from);
            wide[i] |= high;
            assert!(parse::<_, true>(&wide, false).is_none());
            assert_eq!(parse::<_, true>(&wide, true), parse::<_, false>(&bytes, true));
        }
    }
}

#[test]
fn mutated_paths() {
    let mut seed = 57639u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    let alphabet = b"0123456789 +-..,\r\n\t\x0c\0\xffEeMmZzLlHhVvCcSsQqTtAa";
    for _ in 0..25000 {
        let mut input = b"M1.2-3.5 2.4 5.67C4,2 1,3 2-1A1,2 0 0112 3z M0,1L1,2L10,30L12,56L77,22".repeat(3);
        for _ in 0..=random() % 12 {
            let i = random() % input.len();
            input[i] = alphabet[random() % alphabet.len()];
        }
        input.truncate(random() % (input.len() + 1));
        both(&input);
    }
}

#[test]
fn integer_runs_and_changes_of_width() {
    for x in ["0", "81", "956", "1234"] {
        for y in ["9", "22", "951", "3912"] {
            let line = format!("L{x},{y}");
            for count in 1..=12 {
                let prefix = format!("M{x},{y}{}", line.repeat(count));
                for suffix in [
                    "",
                    "8L1,2L3,4L5,6L7,8",
                    "e-2",
                    ".25",
                    "-4",
                    "z",
                    " L-1,2",
                    "M1,2",
                    "L1,2.3.4",
                ] {
                    both(format!("{prefix}{suffix}").as_bytes());
                }
            }
        }
    }
    let input = b"M375,46L105,37L129,54L312,50L931,91L123,56";
    for i in 0..input.len() {
        for byte in 0..=255 {
            let mut modified = *input;
            modified[i] = byte;
            both(&modified);
        }
    }
}

#[test]
fn numbers_across_fast_path_boundaries() {
    let mut input = String::from("M0 0H");
    use std::fmt::Write;
    for power in -48..=42 {
        for significant in [
            "0",
            "12345",
            "9999999",
            "16777215",
            "16777217",
            "33554435",
            "999999999999999",
            "1000000000000001",
            "1.00000005960464477539062500001",
        ] {
            write!(input, " -{significant}e{power}").unwrap();
        }
    }
    input.push_str(" 1e999999999999999999 -1e-99999999999999999");
    both(input.as_bytes());

    let instructions = parse::<_, true>(input.as_bytes(), false).unwrap();
    let numbers = input.split_once('H').unwrap().1.split_ascii_whitespace();
    assert_eq!(instructions.len(), numbers.clone().count() + 1);
    for (instruction, number) in instructions[1..].iter().zip(numbers) {
        let PathInstruction::HorizontalLineTo { absolute: true, x } = instruction else {
            panic!("Unexpected instruction {instruction:?}");
        };
        assert_eq!(x.to_bits(), number.parse::<f32>().unwrap().to_bits(), "{number}");
    }
}

#[test]
fn short_integers_and_separators_in_mixed_paths() {
    for number in ["0", "-0", "+1", "9999999", "-9999999", "10000000", "16777217"] {
        for suffix in ["", ".5", "e-1", "E+3", "e+"] {
            for separator in [" ", ",", " , ", ",\t", "\r\n", ",,", "", "\x0c"] {
                let value = format!("{number}{suffix}{separator}");
                let path = format!("M{value}2h{value}3V{value}4q{value}5 6 7A8 9 {value}0110 11z");
                both(path.as_bytes());
            }
        }
    }
}
