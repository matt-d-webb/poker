//! Seeded deck shuffling and the commit-reveal hash.
//!
//! ## Commit-reveal
//!
//! For each hand, the server picks a `[u8; 32]` seed from the OS CSPRNG, publishes
//! `commit = blake3(seed)` in the `HandStarted` event *before* the deal, and only
//! reveals `seed` itself in the `HandComplete` event after all betting is done.
//! Observers can then verify that the deck order they witnessed (which is implied
//! by hole-card and board reveals at showdown) is consistent with shuffling
//! [`crate::card::Deck::standard`] using `seed`. This gives a "provably fair" deal
//! without the complexity of mental-poker protocols, at the cost of trusting the
//! server not to leak the seed before showdown.
//!
//! ## Why ChaCha20
//!
//! - `rand_chacha::ChaCha20Rng` is a CSPRNG with a stable, documented stream.
//! - It accepts a `[u8; 32]` seed directly.
//! - It produces the same output across platforms and builds, so replays match
//!   bit-for-bit on any machine.

use rand::seq::SliceRandom;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;

use crate::card::{Card, Deck};

/// A 32-byte random seed. Comes from the OS CSPRNG on the server.
pub type Seed = [u8; 32];

/// Hash a seed for the pre-deal commit. Uses BLAKE3 (collision-resistant, fast).
#[must_use]
pub fn commit_seed(seed: &Seed) -> [u8; 32] {
    *blake3::hash(seed).as_bytes()
}

/// Return the 52 cards of [`Deck::standard`] permuted by `seed`.
///
/// Deterministic: same seed → same order, on any platform. The output is suitable
/// for popping cards off the back (or front) during dealing.
#[must_use]
pub fn shuffled_deck(seed: &Seed) -> Vec<Card> {
    let mut rng = ChaCha20Rng::from_seed(*seed);
    let mut cards = Deck::standard().into_cards().to_vec();
    cards.shuffle(&mut rng);
    cards
}

// ====================================================================================
// Tests
// ====================================================================================

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn same_seed_yields_same_order() {
        let seed = [42u8; 32];
        assert_eq!(shuffled_deck(&seed), shuffled_deck(&seed));
    }

    #[test]
    fn different_seeds_yield_different_orders() {
        let a = shuffled_deck(&[1u8; 32]);
        let b = shuffled_deck(&[2u8; 32]);
        // Cosmically unlikely to collide on a 52-element permutation.
        assert_ne!(a, b);
    }

    #[test]
    fn shuffled_deck_still_has_52_unique_cards() {
        let cards = shuffled_deck(&[7u8; 32]);
        assert_eq!(cards.len(), 52);
        let s: HashSet<_> = cards.iter().collect();
        assert_eq!(s.len(), 52, "shuffle must preserve uniqueness");
    }

    #[test]
    fn commit_matches_for_same_seed_differs_for_different_seeds() {
        let s1 = [11u8; 32];
        let s2 = [12u8; 32];
        assert_eq!(commit_seed(&s1), commit_seed(&s1));
        assert_ne!(commit_seed(&s1), commit_seed(&s2));
    }
}
