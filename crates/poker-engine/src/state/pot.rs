//! Pot computation, including side pots when one or more seats go all-in.
//!
//! ## How side pots work
//!
//! When a player goes all-in for an amount smaller than the current bet, chips
//! contributed *above* their all-in cap can only be won by players who put in
//! that much. We represent this by splitting the total contributed chips into
//! a series of layers ("pots"):
//!
//! - The **main pot** is `min(contribution[i])` × N (everyone still in the hand).
//! - Each **side pot** is created when another player runs out of chips, capped
//!   at the difference between successive all-in levels times the seats above
//!   that level.
//!
//! [`Pot::from_contributions`] takes a list of `(SeatId, committed_this_hand)` and
//! produces the layered pots with their eligible seats.

use crate::state::seat::SeatId;
use crate::state::types::Chips;

/// A single layer of the pot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PotLayer {
    /// Chips in this layer.
    pub amount: Chips,
    /// Seats eligible to win this layer (sorted ascending by seat id).
    pub eligible: Vec<SeatId>,
    /// Human-readable label: `"main"`, `"side 1"`, `"side 2"`, …
    pub label: String,
}

/// All pot layers for a hand, in award order (main first, then side pots).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pot {
    /// The layers, from main → outermost side.
    pub layers: Vec<PotLayer>,
}

impl Pot {
    /// Total chips across all layers.
    #[must_use]
    pub fn total(&self) -> Chips {
        self.layers.iter().map(|l| l.amount).sum()
    }

    /// Build the layered pots from a list of per-seat contributions.
    ///
    /// `contributions` is `(seat_id, total chips committed this hand, still in hand)`.
    /// "Still in hand" means the seat didn't fold — folded seats' contributions are
    /// dead money that belongs to whoever wins the relevant layer, but they cannot
    /// *win* anything themselves.
    ///
    /// Returns layers in award order. If everyone contributed the same, you get a
    /// single layer labeled `"main"`. Each distinct all-in level creates an
    /// additional layer.
    #[must_use]
    pub fn from_contributions(contributions: &[(SeatId, Chips, bool)]) -> Self {
        // Filter out zero contributions (they shouldn't happen but be defensive).
        let mut levels: Vec<(SeatId, Chips, bool)> =
            contributions.iter().copied().filter(|(_, c, _)| *c > 0).collect();
        // Sort ascending by contribution so we peel off layers from the smallest stack up.
        levels.sort_by_key(|(_, c, _)| *c);

        let mut layers: Vec<PotLayer> = Vec::new();
        let mut previous_cap: Chips = 0;

        // Walk the sorted contributors. At each new contribution level we "settle" a layer
        // consisting of (new_level - previous_cap) chips from every contributor still at
        // that level or higher.
        let mut i = 0;
        while i < levels.len() {
            let level = levels[i].1;
            if level > previous_cap {
                let layer_per_seat = level - previous_cap;
                // Everyone at this index and beyond contributes `layer_per_seat` to this layer.
                let n_contributors = (levels.len() - i) as Chips;
                let amount = layer_per_seat * n_contributors;
                // Eligible to *win* = contributors that are still in the hand at this level
                // or higher.
                let mut eligible: Vec<SeatId> = levels[i..]
                    .iter()
                    .filter(|(_, _, in_hand)| *in_hand)
                    .map(|(s, _, _)| *s)
                    .collect();
                eligible.sort();
                // It is possible for `eligible` to be empty if every contributor at this
                // level folded — in that case the layer just rolls forward to the next
                // layer's pot (we merge it in by extending the previous layer's amount).
                if eligible.is_empty() && !layers.is_empty() {
                    if let Some(prev) = layers.last_mut() {
                        prev.amount += amount;
                    }
                } else if let Some(prev) = layers.last_mut() {
                    // Merge into the previous layer if eligibility is identical — this
                    // happens when a folded seat's contributions create a layer split
                    // that has no real winner distinction (same set wins both).
                    if prev.eligible == eligible {
                        prev.amount += amount;
                    } else {
                        layers.push(PotLayer { amount, eligible, label: String::new() });
                    }
                } else {
                    layers.push(PotLayer { amount, eligible, label: String::new() });
                }
                previous_cap = level;
            }
            // Advance past everyone at exactly this level.
            while i < levels.len() && levels[i].1 == level {
                i += 1;
            }
        }
        // Assign labels: "main" for the first layer, "side N" for subsequent.
        for (idx, layer) in layers.iter_mut().enumerate() {
            layer.label = if idx == 0 { "main".to_owned() } else { format!("side {idx}") };
        }
        Self { layers }
    }
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(n: u8) -> SeatId {
        SeatId(n)
    }

    #[test]
    fn no_all_ins_gives_one_main_pot() {
        let pot = Pot::from_contributions(&[
            (sid(0), 100, true),
            (sid(1), 100, true),
            (sid(2), 100, true),
        ]);
        assert_eq!(pot.layers.len(), 1);
        assert_eq!(pot.layers[0].amount, 300);
        assert_eq!(pot.layers[0].eligible, vec![sid(0), sid(1), sid(2)]);
        assert_eq!(pot.layers[0].label, "main");
        assert_eq!(pot.total(), 300);
    }

    #[test]
    fn one_short_stack_all_in_creates_side_pot() {
        // Three seats: 0 has 50, 1 and 2 each call to 200.
        let pot = Pot::from_contributions(&[
            (sid(0), 50, true),
            (sid(1), 200, true),
            (sid(2), 200, true),
        ]);
        assert_eq!(pot.layers.len(), 2);
        // Main: 50 × 3 = 150, eligible 0,1,2.
        assert_eq!(pot.layers[0].amount, 150);
        assert_eq!(pot.layers[0].eligible, vec![sid(0), sid(1), sid(2)]);
        assert_eq!(pot.layers[0].label, "main");
        // Side: 150 × 2 = 300, eligible 1,2.
        assert_eq!(pot.layers[1].amount, 300);
        assert_eq!(pot.layers[1].eligible, vec![sid(1), sid(2)]);
        assert_eq!(pot.layers[1].label, "side 1");
        assert_eq!(pot.total(), 450);
    }

    #[test]
    fn two_short_stacks_create_two_side_pots() {
        // 0=50 (all-in), 1=120 (all-in), 2=300, 3=300.
        let pot = Pot::from_contributions(&[
            (sid(0), 50, true),
            (sid(1), 120, true),
            (sid(2), 300, true),
            (sid(3), 300, true),
        ]);
        assert_eq!(pot.layers.len(), 3);
        // Main: 50 × 4 = 200, eligible 0,1,2,3.
        assert_eq!(pot.layers[0].amount, 200);
        assert_eq!(pot.layers[0].eligible, vec![sid(0), sid(1), sid(2), sid(3)]);
        // Side 1: (120-50) × 3 = 210, eligible 1,2,3.
        assert_eq!(pot.layers[1].amount, 210);
        assert_eq!(pot.layers[1].eligible, vec![sid(1), sid(2), sid(3)]);
        // Side 2: (300-120) × 2 = 360, eligible 2,3.
        assert_eq!(pot.layers[2].amount, 360);
        assert_eq!(pot.layers[2].eligible, vec![sid(2), sid(3)]);
        assert_eq!(pot.total(), 770);
    }

    #[test]
    fn folded_seat_contribution_still_counted_but_cannot_win() {
        // Seat 0 contributed 100 then folded. Seats 1,2 each at 100.
        let pot = Pot::from_contributions(&[
            (sid(0), 100, false), // folded
            (sid(1), 100, true),
            (sid(2), 100, true),
        ]);
        assert_eq!(pot.layers.len(), 1);
        assert_eq!(pot.layers[0].amount, 300);
        // Only seats 1 and 2 can win.
        assert_eq!(pot.layers[0].eligible, vec![sid(1), sid(2)]);
    }
}
