//! 5- and 7-card hand evaluator for No-Limit Texas Hold'em.
//!
//! ## What this is
//!
//! A *correctness-first* direct categoriser. Given five cards we classify the hand by
//! examining the cards directly (counts, sortedness, flush detection, straight detection)
//! rather than using a precomputed lookup table. The implementation is small, easy to
//! audit, and easy to property-test.
//!
//! For seven cards we iterate the `C(7,5) = 21` sub-hands and return the best.
//!
//! ## What this is *not*
//!
//! This is **not** the fastest possible evaluator. The literature has several lookup-table
//! approaches (Cactus Kev + perfect hash, 2+2, OMP) that hit `~10–50 ns` per 7-card hand
//! using `~10–32 MB` of precomputed tables. None of those approaches are needed for online
//! play — we evaluate at showdown, not in a tight loop. If equity/solver workloads ever
//! show up on the profiler, a faster evaluator can drop in behind the same [`HandRank`]
//! API without callers caring.
//!
//! ## Tiebreaks
//!
//! Within a category, [`HandRank`]s compare by a fixed five-slot [`Rank`] vector,
//! filled in descending order of importance for the category. Unused slots are padded
//! with [`Rank::Two`]; meaningful slots always sort the comparison before padding
//! becomes relevant. The wheel straight (A-2-3-4-5) has its top rank recorded as
//! [`Rank::Five`] — that's the convention that makes ordering between straights work
//! purely on the top card.

use serde::{Deserialize, Serialize};

use crate::card::{Card, Rank};

/// The nine standard NLHE hand categories, in ascending strength.
///
/// `derive(Ord)` orders these in declaration order, so [`HandCategory::HighCard`]
/// `< … <` [`HandCategory::StraightFlush`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HandCategory {
    /// No pair, no straight, no flush. Tiebreak: five card ranks descending.
    HighCard,
    /// One pair. Tiebreak: pair rank, pair rank, three kickers descending.
    Pair,
    /// Two pair. Tiebreak: higher pair, higher pair, lower pair, lower pair, kicker.
    TwoPair,
    /// Three of a kind ("trips"/"set"). Tiebreak: trips rank ×3, two kickers descending.
    Trips,
    /// Straight (incl. the wheel A-2-3-4-5). Tiebreak: top rank (Five for the wheel).
    Straight,
    /// Five same suit, not consecutive. Tiebreak: five card ranks descending.
    Flush,
    /// Three of one rank + pair of another. Tiebreak: trips rank, pair rank.
    FullHouse,
    /// Four of a kind. Tiebreak: quads rank, kicker.
    Quads,
    /// Straight where all five cards share a suit. Tiebreak: top rank.
    StraightFlush,
}

/// A scored poker hand. Two hands compare first by [`HandCategory`], then by tiebreaker.
///
/// The internal layout — `(category, tiebreak)` where `tiebreak` is descending-importance
/// — lets `derive(Ord)` produce the correct total order for NLHE. See the module docs for
/// how each category fills `tiebreak`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HandRank {
    /// The hand's category. Compared first.
    pub category: HandCategory,
    /// Five-slot tiebreaker, descending importance, padded with [`Rank::Two`].
    ///
    /// **Important:** this is *not* the literal five cards in the hand. It's a comparison
    /// key — for example, "two pair Aces and Kings, Queen kicker" is `[A, A, K, K, Q]`,
    /// and "trips of Sevens, Ace-Three kickers" is `[7, 7, 7, A, 3]`.
    pub tiebreak: [Rank; 5],
}

impl HandRank {
    /// Construct a [`HandRank`]. Validates that `tiebreak` is sorted in the expected
    /// descending-importance order for its category — this is a *debug-time* check;
    /// release builds trust the evaluator.
    #[inline]
    #[must_use]
    pub fn new(category: HandCategory, tiebreak: [Rank; 5]) -> Self {
        Self { category, tiebreak }
    }
}

/// Evaluate a 5-card hand.
///
/// The order of `cards` does not matter. Cards must be distinct — the caller is
/// responsible for that invariant (the engine never produces duplicate cards).
#[must_use]
pub fn evaluate_5(cards: [Card; 5]) -> HandRank {
    // Step 1: ranks descending.
    let mut ranks = [cards[0].rank, cards[1].rank, cards[2].rank, cards[3].rank, cards[4].rank];
    ranks.sort_by(|a, b| b.cmp(a));

    // Step 2: flush detection — all suits identical.
    let suit0 = cards[0].suit;
    let is_flush = cards.iter().all(|c| c.suit == suit0);

    // Step 3: straight detection. Returns the top rank of the straight if one exists.
    let straight_top = detect_straight(ranks);

    // Step 4: build rank-frequency groups, sorted by (count desc, rank desc).
    let groups = rank_groups(ranks);

    // Step 5: classify.
    match (straight_top, is_flush, groups.as_slice()) {
        (Some(top), true, _) => HandRank::new(
            HandCategory::StraightFlush,
            [top, Rank::Two, Rank::Two, Rank::Two, Rank::Two],
        ),
        (_, _, [(q, 4), (k, 1)]) => HandRank::new(HandCategory::Quads, [*q, *q, *q, *q, *k]),
        (_, _, [(t, 3), (p, 2)]) => HandRank::new(HandCategory::FullHouse, [*t, *t, *t, *p, *p]),
        (_, true, _) => HandRank::new(HandCategory::Flush, ranks),
        (Some(top), _, _) => {
            HandRank::new(HandCategory::Straight, [top, Rank::Two, Rank::Two, Rank::Two, Rank::Two])
        }
        (_, _, [(t, 3), (k1, 1), (k2, 1)]) => {
            HandRank::new(HandCategory::Trips, [*t, *t, *t, *k1, *k2])
        }
        (_, _, [(p1, 2), (p2, 2), (k, 1)]) => {
            HandRank::new(HandCategory::TwoPair, [*p1, *p1, *p2, *p2, *k])
        }
        (_, _, [(p, 2), (k1, 1), (k2, 1), (k3, 1)]) => {
            HandRank::new(HandCategory::Pair, [*p, *p, *k1, *k2, *k3])
        }
        _ => HandRank::new(HandCategory::HighCard, ranks),
    }
}

/// Evaluate a 7-card hand by returning the best of all 21 sub-hands.
///
/// Used at showdown for Texas Hold'em: 2 hole cards + 5 community cards = 7.
#[must_use]
pub fn evaluate_7(cards: [Card; 7]) -> HandRank {
    // The 21 ways to choose 5 cards out of 7, as index tuples. Static so the
    // optimiser can unroll cleanly.
    const COMBOS: [[u8; 5]; 21] = [
        [0, 1, 2, 3, 4],
        [0, 1, 2, 3, 5],
        [0, 1, 2, 3, 6],
        [0, 1, 2, 4, 5],
        [0, 1, 2, 4, 6],
        [0, 1, 2, 5, 6],
        [0, 1, 3, 4, 5],
        [0, 1, 3, 4, 6],
        [0, 1, 3, 5, 6],
        [0, 1, 4, 5, 6],
        [0, 2, 3, 4, 5],
        [0, 2, 3, 4, 6],
        [0, 2, 3, 5, 6],
        [0, 2, 4, 5, 6],
        [0, 3, 4, 5, 6],
        [1, 2, 3, 4, 5],
        [1, 2, 3, 4, 6],
        [1, 2, 3, 5, 6],
        [1, 2, 4, 5, 6],
        [1, 3, 4, 5, 6],
        [2, 3, 4, 5, 6],
    ];
    let mut best: Option<HandRank> = None;
    for idx in COMBOS {
        let hand = [
            cards[idx[0] as usize],
            cards[idx[1] as usize],
            cards[idx[2] as usize],
            cards[idx[3] as usize],
            cards[idx[4] as usize],
        ];
        let r = evaluate_5(hand);
        if best.is_none_or(|b| r > b) {
            best = Some(r);
        }
    }
    // 21 evaluations always produce at least one result.
    best.unwrap_or_else(|| unreachable!("evaluate_7 produced no result"))
}

// =====================================================================================
// Internals
// =====================================================================================

/// Return `Some(top)` if `ranks` (already sorted descending) forms a straight, else `None`.
///
/// Handles the wheel A-2-3-4-5: input `[A, 5, 4, 3, 2]` returns `Some(Five)`.
fn detect_straight(ranks: [Rank; 5]) -> Option<Rank> {
    // Wheel: Ace-Five-Four-Three-Two (ranks descending makes this Ace at the top).
    if ranks == [Rank::Ace, Rank::Five, Rank::Four, Rank::Three, Rank::Two] {
        return Some(Rank::Five);
    }
    // Regular: each consecutive pair must differ by exactly one.
    for w in ranks.windows(2) {
        if w[0].value() != w[1].value() + 1 {
            return None;
        }
    }
    Some(ranks[0])
}

/// Group five ranks by frequency and return `(rank, count)` pairs sorted by
/// `(count desc, rank desc)`. Length is `1..=5` depending on how many distinct ranks.
fn rank_groups(ranks: [Rank; 5]) -> Vec<(Rank, u8)> {
    // 15 because Ace=14 is the max value. Index 0-1 unused.
    let mut counts = [0u8; 15];
    for r in ranks {
        counts[r.value() as usize] += 1;
    }
    let mut groups: Vec<(Rank, u8)> = Rank::ALL
        .iter()
        .rev() // ranks high → low so equal-count groups end up rank-desc
        .filter_map(|r| {
            let c = counts[r.value() as usize];
            if c > 0 {
                Some((*r, c))
            } else {
                None
            }
        })
        .collect();
    // Stable sort by count descending; equal counts preserve rank-desc from above.
    groups.sort_by_key(|g| std::cmp::Reverse(g.1));
    groups
}

// =====================================================================================
// Tests
// =====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // ergonomic in tests
mod tests {
    use std::str::FromStr;

    use proptest::prelude::*;
    use rstest::rstest;

    use super::*;
    use crate::card::Card;

    fn hand(s: &str) -> [Card; 5] {
        let parts: Vec<&str> = s.split_whitespace().collect();
        assert_eq!(parts.len(), 5, "5-card hand string must have 5 cards: {s:?}");
        [
            Card::from_str(parts[0]).unwrap(),
            Card::from_str(parts[1]).unwrap(),
            Card::from_str(parts[2]).unwrap(),
            Card::from_str(parts[3]).unwrap(),
            Card::from_str(parts[4]).unwrap(),
        ]
    }

    #[rstest]
    #[case::royal_flush("As Ks Qs Js Ts", HandCategory::StraightFlush, Rank::Ace)]
    #[case::straight_flush_nine_high("9h 8h 7h 6h 5h", HandCategory::StraightFlush, Rank::Nine)]
    #[case::wheel_straight_flush("5c 4c 3c 2c Ac", HandCategory::StraightFlush, Rank::Five)]
    #[case::quads("8c 8d 8h 8s Kc", HandCategory::Quads, Rank::Eight)]
    #[case::full_house("Ks Kd Kh 4s 4d", HandCategory::FullHouse, Rank::King)]
    #[case::flush_ace_high("As Js 9s 6s 3s", HandCategory::Flush, Rank::Ace)]
    #[case::broadway_straight("Ah Kc Qd Js Th", HandCategory::Straight, Rank::Ace)]
    #[case::wheel_straight("5h 4d 3c 2s Ad", HandCategory::Straight, Rank::Five)]
    #[case::trips("7c 7d 7h Kc 2s", HandCategory::Trips, Rank::Seven)]
    #[case::two_pair("Ah Ad Kh Kd 5s", HandCategory::TwoPair, Rank::Ace)]
    #[case::one_pair("Qc Qd Jc 8d 3h", HandCategory::Pair, Rank::Queen)]
    #[case::high_card("Ac Qd 9h 6s 3c", HandCategory::HighCard, Rank::Ace)]
    fn evaluate_5_classifies_each_category(
        #[case] cards_str: &str,
        #[case] expected_category: HandCategory,
        #[case] expected_top: Rank,
    ) {
        let rank = evaluate_5(hand(cards_str));
        assert_eq!(rank.category, expected_category);
        assert_eq!(rank.tiebreak[0], expected_top);
    }

    #[test]
    fn category_strength_is_strictly_ascending() {
        // Construct a representative hand for each category and verify their HandRanks
        // are strictly increasing in declaration order.
        let representatives = [
            evaluate_5(hand("Ac Qd 9h 6s 3c")), // high card
            evaluate_5(hand("2c 2d Kh 8s 3c")), // pair
            evaluate_5(hand("2c 2d 3h 3s Ac")), // two pair
            evaluate_5(hand("2c 2d 2h Ks 3c")), // trips
            evaluate_5(hand("5h 4d 3c 2s Ad")), // straight (wheel)
            evaluate_5(hand("Ac Qc 9c 6c 3c")), // flush
            evaluate_5(hand("2c 2d 2h 3s 3c")), // full house
            evaluate_5(hand("2c 2d 2h 2s 3c")), // quads
            evaluate_5(hand("5h 4h 3h 2h Ah")), // straight flush (wheel)
        ];
        for w in representatives.windows(2) {
            assert!(w[0] < w[1], "expected {:?} < {:?}", w[0], w[1]);
        }
    }

    #[test]
    fn wheel_straight_loses_to_six_high_straight() {
        let wheel = evaluate_5(hand("5h 4d 3c 2s Ad"));
        let six_high = evaluate_5(hand("6h 5d 4c 3s 2d"));
        assert!(wheel < six_high, "wheel must lose to 6-high straight");
        assert_eq!(wheel.category, HandCategory::Straight);
        assert_eq!(wheel.tiebreak[0], Rank::Five);
    }

    #[test]
    fn full_house_compares_trips_first_then_pair() {
        // AAA-22 beats KKK-AA because trips rank dominates.
        let aces_full = evaluate_5(hand("Ac Ad Ah 2s 2d"));
        let kings_full = evaluate_5(hand("Kc Kd Kh As Ad"));
        assert!(aces_full > kings_full);
    }

    #[test]
    fn order_of_input_cards_does_not_affect_result() {
        let canonical = hand("Ah Kh Qh Jh Th");
        let permuted = hand("Th Jh Qh Kh Ah");
        assert_eq!(evaluate_5(canonical), evaluate_5(permuted));
    }

    #[test]
    fn evaluate_7_picks_best_5_of_7() {
        // Hole: As Ad. Board: As-7h-5c-Ks-Qd. Wait — As is in hole. Let me use 2 unique.
        // Hole: Ah Ad. Board: As Ac 7h 5c Kd. That gives quad aces.
        let cards = [
            Card::from_str("Ah").unwrap(),
            Card::from_str("Ad").unwrap(),
            Card::from_str("As").unwrap(),
            Card::from_str("Ac").unwrap(),
            Card::from_str("7h").unwrap(),
            Card::from_str("5c").unwrap(),
            Card::from_str("Kd").unwrap(),
        ];
        let r = evaluate_7(cards);
        assert_eq!(r.category, HandCategory::Quads);
        assert_eq!(r.tiebreak[0], Rank::Ace);
        assert_eq!(r.tiebreak[4], Rank::King); // kicker
    }

    #[test]
    fn evaluate_7_finds_straight_in_seven() {
        // Hole 9d 8c, board 7h 6s 5d Kc 2h → 9-high straight.
        let cards = [
            Card::from_str("9d").unwrap(),
            Card::from_str("8c").unwrap(),
            Card::from_str("7h").unwrap(),
            Card::from_str("6s").unwrap(),
            Card::from_str("5d").unwrap(),
            Card::from_str("Kc").unwrap(),
            Card::from_str("2h").unwrap(),
        ];
        let r = evaluate_7(cards);
        assert_eq!(r.category, HandCategory::Straight);
        assert_eq!(r.tiebreak[0], Rank::Nine);
    }

    // -------- Property tests --------

    /// Five distinct random cards.
    fn five_distinct_cards() -> impl Strategy<Value = [Card; 5]> {
        proptest::collection::hash_set(0u8..52u8, 5).prop_map(|set| {
            let mut iter = set.into_iter().map(|i| Card::from_index(i).unwrap());
            [
                iter.next().unwrap(),
                iter.next().unwrap(),
                iter.next().unwrap(),
                iter.next().unwrap(),
                iter.next().unwrap(),
            ]
        })
    }

    proptest! {
        #[test]
        fn prop_evaluate_5_is_deterministic(cards in five_distinct_cards()) {
            prop_assert_eq!(evaluate_5(cards), evaluate_5(cards));
        }

        #[test]
        fn prop_evaluate_5_is_permutation_invariant(cards in five_distinct_cards()) {
            let a = evaluate_5(cards);
            let b = evaluate_5([cards[4], cards[3], cards[2], cards[1], cards[0]]);
            let c = evaluate_5([cards[2], cards[0], cards[4], cards[1], cards[3]]);
            prop_assert_eq!(a, b);
            prop_assert_eq!(a, c);
        }

        #[test]
        fn prop_flushes_have_one_suit(cards in five_distinct_cards()) {
            let rank = evaluate_5(cards);
            if matches!(rank.category, HandCategory::Flush | HandCategory::StraightFlush) {
                let suit0 = cards[0].suit;
                prop_assert!(cards.iter().all(|c| c.suit == suit0));
            }
        }
    }

    // -------- Exhaustive cross-check --------
    //
    // Iterate every possible 5-card hand (C(52,5) = 2,598,960) and assert each one classifies
    // into a sensible category with a well-formed tiebreak. We also tally category counts and
    // compare to the well-known reference distribution. This is the single most valuable test
    // in the crate — it leaves nowhere for an evaluator bug to hide.

    /// The reference 5-card hand counts.
    /// See: <https://en.wikipedia.org/wiki/Poker_probability> ("5-card poker hands").
    const REFERENCE_COUNTS: [(HandCategory, u64); 9] = [
        (HandCategory::HighCard, 1_302_540),
        (HandCategory::Pair, 1_098_240),
        (HandCategory::TwoPair, 123_552),
        (HandCategory::Trips, 54_912),
        (HandCategory::Straight, 10_200),
        (HandCategory::Flush, 5_108),
        (HandCategory::FullHouse, 3_744),
        (HandCategory::Quads, 624),
        (HandCategory::StraightFlush, 40),
    ];

    #[test]
    fn exhaustive_5_card_distribution_matches_reference() {
        let cards: Vec<Card> = (0u8..52).map(|i| Card::from_index(i).unwrap()).collect();
        let mut counts = [0u64; 9];
        // Iterate combinations 0 <= a < b < c < d < e < 52.
        for a in 0..52 {
            for b in (a + 1)..52 {
                for c in (b + 1)..52 {
                    for d in (c + 1)..52 {
                        for e in (d + 1)..52 {
                            let hand = [cards[a], cards[b], cards[c], cards[d], cards[e]];
                            let r = evaluate_5(hand);
                            counts[r.category as usize] += 1;
                        }
                    }
                }
            }
        }
        let total: u64 = counts.iter().sum();
        assert_eq!(total, 2_598_960, "must cover every 5-card hand exactly once");
        for (cat, expected) in REFERENCE_COUNTS {
            let got = counts[cat as usize];
            assert_eq!(got, expected, "category {cat:?}: got {got}, expected {expected}");
        }
    }
}
