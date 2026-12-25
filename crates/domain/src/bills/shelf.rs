//! Payments kept by their day and by their amount at once, so that those from a day on, of about an
//! amount, are found and counted without a walk past all the others. It knows no rule.
//!
//! A payment is its amount and its place in the book. Places follow the days, so "from a day on" is
//! "from a place on".

use std::ops::{Range, RangeInclusive};

/// Any amount a payment can have.
pub(super) const ANY: RangeInclusive<i64> = 0..=i64::MAX;

/// Payments by their amount, and then their place.
#[derive(Clone)]
pub(super) struct ByAmount {
    entries: Vec<(i64, usize)>,
    /// A binary tree over the entries. Each node has one more than the last place under it, or 0
    /// when nothing is left there. The root is at 1, and entry `n` at `leaves + n`.
    last: Vec<usize>,
    leaves: usize,
}

impl ByAmount {
    pub fn new(mut entries: Vec<(i64, usize)>) -> Self {
        entries.sort_unstable();
        let leaves = entries.len().next_power_of_two();
        let mut last = vec![0; 2 * leaves];
        for (node, (_, place)) in last[leaves..].iter_mut().zip(&entries) {
            *node = place + 1;
        }
        for node in (1..leaves).rev() {
            last[node] = last[2 * node].max(last[2 * node + 1]);
        }
        Self {
            entries,
            last,
            leaves,
        }
    }

    pub fn place(&self, rank: usize) -> usize {
        self.entries[rank].1
    }

    /// The ranks of those of `amounts`.
    pub fn ranks(&self, amounts: &RangeInclusive<i64>) -> Range<usize> {
        let start = self.below(*amounts.start());
        let of_most = |(amount, _): &(i64, usize)| amount <= amounts.end();
        start..self.entries.partition_point(of_most).max(start)
    }

    /// How many are of less than `amount`.
    fn below(&self, amount: i64) -> usize {
        self.entries.partition_point(|(own, _)| *own < amount)
    }

    /// The first of `ranks` that has a place from `since` on.
    pub fn first(&self, ranks: Range<usize>, since: usize) -> Option<usize> {
        if ranks.is_empty() {
            return None;
        }
        let mut node = self.leaves + ranks.start;
        while self.last[node] <= since {
            // The next subtree to the right, the largest that starts there.
            while node % 2 == 1 {
                node /= 2;
            }
            if node == 0 {
                return None;
            }
            node += 1;
        }
        while node < self.leaves {
            node *= 2;
            if self.last[node] <= since {
                node += 1;
            }
        }
        let rank = node - self.leaves;
        ranks.contains(&rank).then_some(rank)
    }

    /// The last of `ranks` that has a place from `since` on.
    fn last(&self, ranks: Range<usize>, since: usize) -> Option<usize> {
        if ranks.is_empty() {
            return None;
        }
        let mut node = self.leaves + ranks.end - 1;
        while self.last[node] <= since {
            while node.is_multiple_of(2) {
                node /= 2;
            }
            if node == 1 {
                return None;
            }
            node -= 1;
        }
        while node < self.leaves {
            node = 2 * node + 1;
            if self.last[node] <= since {
                node -= 1;
            }
        }
        let rank = node - self.leaves;
        ranks.contains(&rank).then_some(rank)
    }

    /// The last place among `ranks`.
    pub fn latest(&self, ranks: Range<usize>) -> Option<usize> {
        let (mut from, mut to) = (self.leaves + ranks.start, self.leaves + ranks.end);
        let mut latest = 0;
        while from < to {
            if from % 2 == 1 {
                latest = latest.max(self.last[from]);
                from += 1;
            }
            if to % 2 == 1 {
                to -= 1;
                latest = latest.max(self.last[to]);
            }
            from /= 2;
            to /= 2;
        }
        latest.checked_sub(1)
    }

    pub fn remove(&mut self, rank: usize) {
        let mut node = self.leaves + rank;
        self.last[node] = 0;
        while node > 1 {
            node /= 2;
            self.last[node] = self.last[2 * node].max(self.last[2 * node + 1]);
        }
    }

    /// Hands `take` the amount and the place of those of `amounts` from place `since` on: first
    /// those of `near` or more and then those of less, both the nearest to `near` first and, of one
    /// amount, by place. Each of the two goes on until `take` answers false.
    pub fn nearest(
        &self,
        near: i64,
        amounts: &RangeInclusive<i64>,
        since: usize,
        mut take: impl FnMut(i64, usize) -> bool,
    ) {
        let ranks = self.ranks(amounts);
        let middle = self.below(near).clamp(ranks.start, ranks.end);
        let mut offer = |ranks: Range<usize>| {
            let mut from = ranks.start;
            while let Some(rank) = self.first(from..ranks.end, since) {
                let (amount, place) = self.entries[rank];
                if !take(amount, place) {
                    return false;
                }
                from = rank + 1;
            }
            true
        };
        offer(middle..ranks.end);
        let mut end = middle;
        while let Some(rank) = self.last(ranks.start..end, since) {
            let start = self.below(self.entries[rank].0);
            if !offer(start..end) {
                break;
            }
            end = start;
        }
    }
}

/// Those of `places`, which are in order, from `since` on.
fn since(places: &[usize], since: usize) -> &[usize] {
    &places[places.partition_point(|place| *place < since)..]
}

/// Payments by their amount and by their place.
pub(super) struct Shelf {
    pub by_amount: ByAmount,
    /// In order.
    places: Vec<usize>,
}

impl Shelf {
    /// `entries` are in the order of their places.
    pub fn new(entries: Vec<(i64, usize)>) -> Self {
        Self {
            places: entries.iter().map(|(_, place)| *place).collect(),
            by_amount: ByAmount::new(entries),
        }
    }

    /// The places from `first` on.
    pub fn since(&self, first: usize) -> &[usize] {
        since(&self.places, first)
    }
}

/// Payments that can be counted by their amount and place at once.
pub(super) struct Counted {
    /// In order.
    places: Vec<usize>,
    /// The amounts in the order of `places`, sorted within each block of 1, then of 2, of 4 and so
    /// on, up to the largest that fits.
    blocks: Vec<Vec<i64>>,
}

impl Counted {
    /// `entries` are in the order of their places.
    pub fn new(entries: &[(i64, usize)]) -> Self {
        let mut blocks: Vec<Vec<i64>> = vec![entries.iter().map(|(amount, _)| *amount).collect()];
        let mut size = 2;
        while size <= entries.len() {
            let mut sorted = blocks[blocks.len() - 1].clone();
            for block in sorted.chunks_mut(size) {
                block.sort_unstable();
            }
            blocks.push(sorted);
            size *= 2;
        }
        Self {
            places: entries.iter().map(|(_, place)| *place).collect(),
            blocks,
        }
    }

    /// The amount and the place of each from place `first` on.
    pub fn since(&self, first: usize) -> impl Iterator<Item = (i64, usize)> {
        let places = since(&self.places, first);
        let before = self.places.len() - places.len();
        let amounts = self.blocks[0][before..].iter().copied();
        amounts.zip(places.iter().copied())
    }

    /// How many of `amounts` have a place from `first` on.
    pub fn count(&self, amounts: &RangeInclusive<i64>, first: usize) -> usize {
        let mut from = self.places.len() - since(&self.places, first).len();
        let mut count = 0;
        while from < self.places.len() {
            // The largest block that starts here.
            let mut level = (self.blocks.len() - 1).min(from.trailing_zeros() as usize);
            while from + (1 << level) > self.places.len() {
                level -= 1;
            }
            let block = &self.blocks[level][from..from + (1 << level)];
            count += block.partition_point(|amount| amount <= amounts.end());
            count -= block.partition_point(|amount| amount < amounts.start());
            from += 1 << level;
        }
        count
    }
}
