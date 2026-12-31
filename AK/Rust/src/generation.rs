/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Counters that tell a cache whether what it remembers still holds. The cache keeps the generation in which it
//! remembered something, and forgets everything at once when the counter moves on to the next generation.
//!
//! That only works while no generation comes around again. [`GenerationCounter`] counts in 64 bits, which takes
//! centuries to run out of. Where every entry of a cache keeps a generation and its size matters,
//! [`SmallGenerationCounter`] counts in fewer bits, and tells its owner when the generations start over.

use core::cell::Cell;

/// Counts the generations of a cache. No generation comes around again.
#[derive(Debug)]
#[repr(transparent)]
pub struct GenerationCounter(Cell<u64>);

/// One of the generations of a [`GenerationCounter`], which can only be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Generation(u64);

impl GenerationCounter {
    pub const fn new() -> Self {
        Self(Cell::new(1))
    }

    /// Moves on to the next generation.
    #[inline(always)]
    pub fn advance(&self) {
        self.0.set(self.0.get() + 1);
    }

    #[inline(always)]
    pub fn current(&self) -> Generation {
        Generation(self.0.get())
    }
}

impl Default for GenerationCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl Generation {
    /// A generation that no counter is ever in, for what was not remembered yet.
    pub const NEVER: Self = Self(0);
}

mod sealed {
    pub trait Bits: Copy + Eq {
        const ZERO: Self;
        const ONE: Self;
        const MAX: Self;

        fn incremented(self) -> Option<Self>;
    }

    macro_rules! implement_bits {
        ($($integer:ty),*) => {
            $(
                impl Bits for $integer {
                    const ZERO: Self = 0;
                    const ONE: Self = 1;
                    const MAX: Self = <$integer>::MAX;

                    #[inline(always)]
                    fn incremented(self) -> Option<Self> {
                        self.checked_add(1)
                    }
                }
            )*
        };
    }

    implement_bits!(u16, u32);
}

/// Counts the generations of a cache in the 16 or 32 bits of `T`, so that they start over at some point.
#[derive(Debug)]
#[repr(transparent)]
pub struct SmallGenerationCounter<T: sealed::Bits = u32>(Cell<T>);

/// One of the generations of a [`SmallGenerationCounter`], which can only be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct SmallGeneration<T: sealed::Bits = u32>(T);

/// What came of moving on to the next generation of a [`SmallGenerationCounter`].
#[must_use = "a cache must forget everything it remembers when the generations start over"]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmallGenerationAdvance {
    /// Nothing was remembered in the new generation yet.
    New,
    /// The generations started over, so what was remembered in an earlier one can look current.
    StartedOver,
}

impl<T: sealed::Bits> SmallGenerationCounter<T> {
    pub const fn new() -> Self {
        Self(Cell::new(T::ONE))
    }

    /// Moves on to the next generation. If the generations started over, the caller must have everything that keeps
    /// one of them forget it, for example by setting it to [`SmallGeneration::NEVER`].
    #[inline(always)]
    pub fn advance(&self) -> SmallGenerationAdvance {
        match self.0.get().incremented() {
            Some(next) => {
                self.0.set(next);
                SmallGenerationAdvance::New
            }
            None => {
                self.0.set(T::ONE);
                SmallGenerationAdvance::StartedOver
            }
        }
    }

    #[inline(always)]
    pub fn current(&self) -> SmallGeneration<T> {
        SmallGeneration(self.0.get())
    }

    /// Skips to the last generation before they start over, for tests of what happens then.
    pub fn skip_to_last_for_test(&self) {
        self.0.set(T::MAX);
    }
}

impl<T: sealed::Bits> Default for SmallGenerationCounter<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: sealed::Bits> SmallGeneration<T> {
    /// A generation that no counter is ever in, for what was not remembered yet. All of its bits are zero.
    pub const NEVER: Self = Self(T::ZERO);
}

impl SmallGeneration {
    /// The bits of the generation, to keep it together with something else in one word.
    #[inline(always)]
    pub const fn to_bits(self) -> u32 {
        self.0
    }
}

impl<T: sealed::Bits> Default for SmallGeneration<T> {
    fn default() -> Self {
        Self::NEVER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generation_is_current_until_the_counter_advances() {
        let counter = GenerationCounter::new();
        assert_ne!(counter.current(), Generation::NEVER);
        let generation = counter.current();
        assert_eq!(counter.current(), generation);
        counter.advance();
        assert_ne!(counter.current(), generation);
    }

    #[test]
    fn small_generations_tell_when_they_start_over() {
        let counter = SmallGenerationCounter::<u16>::new();
        let first = counter.current();
        assert_ne!(first, SmallGeneration::NEVER);
        for _ in 1..u16::MAX {
            assert_eq!(counter.advance(), SmallGenerationAdvance::New);
            assert_ne!(counter.current(), first);
            assert_ne!(counter.current(), SmallGeneration::NEVER);
        }
        assert_eq!(counter.advance(), SmallGenerationAdvance::StartedOver);
        assert_eq!(counter.current(), first);
    }
}
