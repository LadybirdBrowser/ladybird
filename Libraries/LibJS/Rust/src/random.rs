/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The parts of AK/Random.cpp that the runtime needs and the ak crate does not provide: the platform CSPRNG and the
//! XorShift128+ generator that Math.random draws from.

/// AK's csprng(): fills `buffer` from the best CSPRNG of the platform.
fn csprng(buffer: &mut [u8]) {
    getrandom::fill(buffer).expect("the platform CSPRNG fills buffers");
}

/// AK::get_random<u64>().
pub(crate) fn get_random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    csprng(&mut bytes);
    u64::from_ne_bytes(bytes)
}

// http://vigna.di.unimi.it/ftp/papers/xorshiftplus.pdf
pub struct XorShift128PlusRNG {
    low: u64,
    high: u64,
}

impl XorShift128PlusRNG {
    #[allow(
        clippy::new_without_default,
        reason = "every generator is seeded from the CSPRNG, as AK's is"
    )]
    pub fn new() -> Self {
        // Splitmix64 is used as xorshift is sensitive to being seeded with all 0s
        let mut seed = get_random_u64();
        let low = Self::splitmix64(&mut seed);
        seed = get_random_u64();
        let high = Self::splitmix64(&mut seed);
        Self { low, high }
    }

    /// A generator that continues from `state`, which `state()` of another gave.
    pub fn from_state(state: [u64; 2]) -> Self {
        Self {
            low: state[0],
            high: state[1],
        }
    }

    /// What the next numbers depend on. It is never all zeros.
    pub fn state(&self) -> [u64; 2] {
        [self.low, self.high]
    }

    pub fn get(&mut self) -> f64 {
        let value = self.advance() & ((1u64 << 53) - 1);
        value as f64 * (1.0 / (1u64 << 53) as f64)
    }

    fn splitmix64(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    // Apparently this set of constants is better: https://stackoverflow.com/a/34432126
    fn advance(&mut self) -> u64 {
        let mut s1 = self.low;
        let s0 = self.high;
        let result = s0.wrapping_add(s1);
        self.low = s0;
        s1 ^= s1 << 23;
        s1 ^= s1 >> 18;
        s1 ^= s0 ^ (s0 >> 5);
        self.high = s1;
        result.wrapping_add(s1)
    }
}

#[cfg(test)]
mod tests {
    use super::XorShift128PlusRNG;

    /// JIT code takes the step of the generator itself on the two words of the state, in the order `state()` gives
    /// them (see `math_random_calls` of the JIT), so the numbers and the states here are part of that contract.
    #[test]
    fn continues_from_a_state_in_the_order_of_its_words() {
        let cases: [([u64; 2], u64, [u64; 2]); 4] = [
            ([0x1, 0x2], 0x800026, [0x2, 0x800023]),
            ([0x0, 0x1], 0x2, [0x1, 0x1]),
            ([0x1, 0x0], 0x800022, [0x0, 0x800021]),
            (
                [0x123456789abcdef, 0xfedcba9876543210],
                0xde3742fed01e4,
                [0xfedcba9876543210, 0x4bcde3742fed01e5],
            ),
        ];
        for (state, bits, next_state) in cases {
            let mut generator = XorShift128PlusRNG::from_state(state);
            assert_eq!(generator.state(), state);
            assert_eq!(generator.get(), bits as f64 / (1u64 << 53) as f64, "after {state:x?}");
            assert_eq!(generator.state(), next_state, "after {state:x?}");
        }
    }
}
