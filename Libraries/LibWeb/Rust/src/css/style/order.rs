/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Order-maintenance tokens for cascade source order.
//!
//! Source order is a comparison, never a stored rank. Tokens are stable handles into a flat label
//! table, while a second vector keeps the tokens in order. Insertion normally chooses the midpoint
//! of the neighbouring labels. When a gap is exhausted, all live labels are spread evenly again.
//!
//! Numeric relabeling changes no semantic version. Nothing downstream uses a label as identity; it
//! only reads the order labels imply. Relabeling is therefore invisible to selector truth, cascade
//! winners, and computed values.

define_id! {
    /// A stable handle on one position in an order. The numeric label behind it may be rewritten at
    /// any time; the handle does not change.
    pub struct OrderToken();
}

impl OrderToken {
    /// What holds the place of the token of something that left its order.
    pub(super) const NONE: Self = Self(0);
}

/// One totally ordered axis: stylesheet order within a tree context, nested rule order within a
/// sheet, or layer order within an origin.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct OrderMaintenance {
    labels: Vec<u64>,
    free_entries: Vec<u32>,
    order: Vec<OrderToken>,
    /// How many times the labels were spread evenly again.
    relabels: u64,
}

impl OrderMaintenance {
    pub(super) fn heap_size(&self) -> usize {
        use crate::heap_size::vec_bytes;
        vec_bytes(&self.labels) + vec_bytes(&self.free_entries) + vec_bytes(&self.order)
    }

    /// Give up the room the order holds beyond its entries.
    pub(super) fn shrink_to_fit(&mut self) {
        self.labels.shrink_to_fit();
        self.free_entries.shrink_to_fit();
        self.order.shrink_to_fit();
    }

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    #[must_use]
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The comparable rank of a position.
    #[must_use]
    pub fn rank(&self, token: OrderToken) -> u64 {
        self.labels[token.0 as usize]
    }

    /// How many times the order was relabeled, which moves the ranks of its positions without
    /// moving their order.
    #[must_use]
    pub fn relabels(&self) -> u64 {
        self.relabels
    }

    /// Insert at the end of the order.
    pub fn insert_last(&mut self) -> OrderToken {
        self.insert_at(self.order.len())
    }

    /// Insert at the start of the order.
    #[cfg(test)]
    pub fn insert_first(&mut self) -> OrderToken {
        self.insert_at(0)
    }

    #[cfg(test)]
    pub fn insert_after(&mut self, after: OrderToken) -> OrderToken {
        let position = self.locate(after);
        self.insert_at(position + 1)
    }

    pub fn insert_before(&mut self, before: OrderToken) -> OrderToken {
        let position = self.locate(before);
        self.insert_at(position)
    }

    pub fn remove(&mut self, token: OrderToken) {
        let position = self.locate(token);
        self.order.remove(position);
        self.free_entries.push(token.0);
    }

    /// Remove every position, whose ranks can be read until others are inserted.
    pub fn remove_all(&mut self) {
        self.free_entries.extend(self.order.drain(..).map(|token| token.0));
    }

    /// Give up the entries of an order that holds no position.
    pub(super) fn forget_removed(&mut self) {
        debug_assert!(self.order.is_empty());
        *self = Self {
            // NB: What read the ranks before must not take those of the positions inserted next for the same.
            relabels: self.relabels + 1,
            ..Self::default()
        };
    }

    #[cfg(test)]
    pub fn iter(&self) -> impl Iterator<Item = OrderToken> + '_ {
        self.order.iter().copied()
    }

    fn insert_at(&mut self, position: usize) -> OrderToken {
        let (mut lower, mut upper) = self.bounds(position);
        if upper - lower < 2 {
            self.relabel();
            (lower, upper) = self.bounds(position);
        }
        assert!(
            upper - lower >= 2,
            "a relabeled order always leaves room for one insertion"
        );

        let token = self.allocate_entry(lower + (upper - lower) / 2);
        self.order.insert(position, token);
        token
    }

    fn bounds(&self, position: usize) -> (u64, u64) {
        let lower = position
            .checked_sub(1)
            .map_or(0, |index| self.labels[self.order[index].0 as usize]);
        let upper = self
            .order
            .get(position)
            .map_or(u64::MAX, |token| self.labels[token.0 as usize]);
        (lower, upper)
    }

    fn relabel(&mut self) {
        let length = u64::try_from(self.order.len()).expect("order length exceeds label space");
        let step = u64::MAX / (length + 1);
        assert!(step >= 2, "order label space exhausted");
        self.relabels += 1;
        for (index, token) in self.order.iter().enumerate() {
            self.labels[token.0 as usize] = step * (index as u64 + 1);
        }
    }

    fn allocate_entry(&mut self, label: u64) -> OrderToken {
        match self.free_entries.pop() {
            Some(index) => {
                self.labels[index as usize] = label;
                OrderToken(index)
            }
            None => {
                self.labels.push(label);
                OrderToken(u32::try_from(self.labels.len() - 1).expect("order token space exhausted"))
            }
        }
    }

    fn locate(&self, token: OrderToken) -> usize {
        self.order
            .iter()
            .position(|candidate| *candidate == token)
            .expect("an order token must be live")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_sorted(order: &OrderMaintenance, tokens: &[OrderToken]) -> bool {
        tokens.windows(2).all(|pair| order.rank(pair[0]) < order.rank(pair[1]))
    }

    #[test]
    fn appending_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let tokens: Vec<OrderToken> = (0..500).map(|_| order.insert_last()).collect();
        assert_eq!(order.len(), 500);
        assert!(is_sorted(&order, &tokens));
        assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
    }

    #[test]
    fn prepending_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let mut tokens: Vec<OrderToken> = Vec::new();
        for _ in 0..500 {
            tokens.insert(0, order.insert_first());
        }
        assert!(is_sorted(&order, &tokens));
        assert_eq!(order.iter().collect::<Vec<_>>(), tokens);
    }

    #[test]
    fn repeatedly_inserting_at_the_same_point_keeps_positions_ordered() {
        let mut order = OrderMaintenance::new();
        let first = order.insert_last();
        let last = order.insert_last();

        let mut middles = Vec::new();
        for _ in 0..2000 {
            middles.push(order.insert_after(first));
        }
        middles.reverse();

        let mut expected = vec![first];
        expected.extend(middles);
        expected.push(last);
        assert_eq!(order.iter().collect::<Vec<_>>(), expected);
        assert!(is_sorted(&order, &expected));
    }

    #[test]
    fn interleaved_insertion_and_removal_keeps_the_order_consistent() {
        let mut order = OrderMaintenance::new();
        let mut tokens: Vec<OrderToken> = (0..200).map(|_| order.insert_last()).collect();

        for index in (0..tokens.len()).step_by(3).rev() {
            order.remove(tokens[index]);
            tokens.remove(index);
        }
        assert_eq!(order.len(), tokens.len());
        assert!(is_sorted(&order, &tokens));

        for index in (0..tokens.len()).step_by(2) {
            let inserted = order.insert_before(tokens[index]);
            assert!(order.rank(inserted) < order.rank(tokens[index]));
        }
        assert_eq!(order.iter().count(), order.len());
    }

    #[test]
    fn removing_every_position_reuses_the_entry_arena() {
        let mut order = OrderMaintenance::new();
        let tokens: Vec<OrderToken> = (0..300).map(|_| order.insert_last()).collect();
        for token in tokens {
            order.remove(token);
        }
        assert!(order.is_empty());
        assert_eq!(order.iter().count(), 0);

        let reinserted: Vec<OrderToken> = (0..300).map(|_| order.insert_last()).collect();
        assert!(is_sorted(&order, &reinserted));
    }

    #[test]
    fn a_rank_orders_the_same_way_a_comparison_does() {
        let mut order = OrderMaintenance::new();
        let first = order.insert_last();
        let second = order.insert_last();
        for _ in 0..300 {
            order.insert_after(first);
        }
        assert!(order.rank(first) < order.rank(second));
        let all: Vec<OrderToken> = order.iter().collect();
        assert!(all.windows(2).all(|pair| order.rank(pair[0]) < order.rank(pair[1])));
    }
}
