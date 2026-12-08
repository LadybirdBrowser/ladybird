/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A fixed-capacity queue that exchanges values with its slots instead of moving them in and out.
pub(super) struct SwapRing<T, const N: usize> {
    slots: [T; N],
    head: usize,
    len: usize,
}

impl<T: Default, const N: usize> SwapRing<T, N> {
    pub(super) fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| T::default()),
            head: 0,
            len: 0,
        }
    }
}

impl<T, const N: usize> SwapRing<T, N> {
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn is_full(&self) -> bool {
        self.len == N
    }

    pub(super) fn front(&self) -> Option<&T> {
        if self.is_empty() {
            return None;
        }
        Some(&self.slots[self.head])
    }

    pub(super) fn swap_in_back(&mut self, value: &mut T) {
        assert!(!self.is_full());
        let tail = self.head.wrapping_add(self.len).checked_rem(N).unwrap();
        std::mem::swap(&mut self.slots[tail], value);
        self.len = self.len.wrapping_add(1);
    }

    pub(super) fn advance_front(&mut self) {
        assert!(!self.is_empty());
        self.head = self.head.wrapping_add(1).checked_rem(N).unwrap();
        self.len = self.len.wrapping_sub(1);
    }

    pub(super) fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::SwapRing;

    #[test]
    fn starts_empty() {
        let ring = SwapRing::<Box<u32>, 4>::new();
        assert!(ring.is_empty());
        assert!(!ring.is_full());
        assert!(ring.front().is_none());
    }

    #[test]
    fn values_leave_in_the_order_they_entered() {
        let mut ring = SwapRing::<Box<u32>, 4>::new();
        for value in 1..=4 {
            let mut entering = Box::new(value);
            ring.swap_in_back(&mut entering);
            assert_eq!(*entering, 0);
        }
        assert!(ring.is_full());
        for value in 1..=4 {
            assert_eq!(**ring.front().unwrap(), value);
            ring.advance_front();
        }
        assert!(ring.is_empty());
        assert!(ring.front().is_none());
    }

    #[test]
    fn wraps_around_the_slots() {
        let mut ring = SwapRing::<Box<u32>, 4>::new();
        let mut previous = 0;
        for value in 1..=10 {
            let mut entering = Box::new(value);
            ring.swap_in_back(&mut entering);
            if previous != 0 {
                assert_eq!(**ring.front().unwrap(), previous);
                ring.advance_front();
                assert!(!ring.is_empty());
            }
            assert_eq!(**ring.front().unwrap(), value);
            previous = value;
        }
    }

    #[test]
    fn swapping_in_hands_back_the_value_that_was_in_the_slot() {
        let mut ring = SwapRing::<Box<u32>, 2>::new();
        let mut first = Box::new(1);
        let first_allocation = std::ptr::from_ref::<u32>(&first);
        ring.swap_in_back(&mut first);
        assert!(std::ptr::eq(
            std::ptr::from_ref::<u32>(ring.front().unwrap()),
            first_allocation
        ));
        ring.advance_front();

        let mut second = Box::new(2);
        ring.swap_in_back(&mut second);
        ring.advance_front();

        let mut third = Box::new(3);
        ring.swap_in_back(&mut third);
        assert!(std::ptr::eq(std::ptr::from_ref::<u32>(&third), first_allocation));
        assert_eq!(*third, 1);
        assert_eq!(**ring.front().unwrap(), 3);
    }

    #[test]
    fn clear_empties_the_ring_and_keeps_the_slots() {
        let mut ring = SwapRing::<Box<u32>, 4>::new();
        for value in 1..=3 {
            ring.swap_in_back(&mut Box::new(value));
        }
        ring.advance_front();
        ring.clear();
        assert!(ring.is_empty());
        assert!(ring.front().is_none());

        let mut entering = Box::new(9);
        ring.swap_in_back(&mut entering);
        assert_eq!(*entering, 1);
        assert_eq!(**ring.front().unwrap(), 9);
    }

    #[test]
    #[should_panic]
    fn swapping_into_a_full_ring_panics() {
        let mut ring = SwapRing::<Box<u32>, 1>::new();
        ring.swap_in_back(&mut Box::new(1));
        ring.swap_in_back(&mut Box::new(2));
    }
}
