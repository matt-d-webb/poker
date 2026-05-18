//! Cards, ranks, suits, and the ordered 52-card deck.
//!
//! The engine never shuffles. Shuffling is the server's job (it owns RNG, commit-reveal,
//! and the audit log). [`Deck::standard`] returns the 52 cards in a deterministic order;
//! the server permutes that order using a seeded RNG before dealing.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The four card suits.
///
/// Discriminants are stable and meaningful: clubs `0`, diamonds `1`, hearts `2`, spades `3`.
/// The numeric order has no poker meaning (suits are equal in NLHE), but a stable order is
/// useful for canonicalising sets of cards in tests and on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Suit {
    /// Clubs (♣).
    Clubs = 0,
    /// Diamonds (♦).
    Diamonds = 1,
    /// Hearts (♥).
    Hearts = 2,
    /// Spades (♠).
    Spades = 3,
}

impl Suit {
    /// All four suits in declaration order. Useful for deck construction and exhaustive tests.
    pub const ALL: [Self; 4] = [Self::Clubs, Self::Diamonds, Self::Hearts, Self::Spades];

    /// Single-character ASCII representation: `c`, `d`, `h`, `s`.
    #[inline]
    #[must_use]
    pub const fn as_char(self) -> char {
        match self {
            Self::Clubs => 'c',
            Self::Diamonds => 'd',
            Self::Hearts => 'h',
            Self::Spades => 's',
        }
    }
}

impl fmt::Display for Suit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Clubs => "♣",
            Self::Diamonds => "♦",
            Self::Hearts => "♥",
            Self::Spades => "♠",
        })
    }
}

/// The thirteen card ranks.
///
/// Discriminants are the natural poker high-card values: `Two = 2 .. Ace = 14`. This makes
/// `rank as u8` directly comparable for high-card purposes. The Ace playing *low* in the
/// "wheel" straight A-2-3-4-5 is a special case handled inside the evaluator — it does not
/// affect this type's ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Rank {
    /// `2`
    Two = 2,
    /// `3`
    Three = 3,
    /// `4`
    Four = 4,
    /// `5`
    Five = 5,
    /// `6`
    Six = 6,
    /// `7`
    Seven = 7,
    /// `8`
    Eight = 8,
    /// `9`
    Nine = 9,
    /// `T`
    Ten = 10,
    /// `J`
    Jack = 11,
    /// `Q`
    Queen = 12,
    /// `K`
    King = 13,
    /// `A` (high; plays low only in A-2-3-4-5 inside the evaluator).
    Ace = 14,
}

impl Rank {
    /// All thirteen ranks in ascending order.
    pub const ALL: [Self; 13] = [
        Self::Two,
        Self::Three,
        Self::Four,
        Self::Five,
        Self::Six,
        Self::Seven,
        Self::Eight,
        Self::Nine,
        Self::Ten,
        Self::Jack,
        Self::Queen,
        Self::King,
        Self::Ace,
    ];

    /// Single-character ASCII representation: `2..9`, `T`, `J`, `Q`, `K`, `A`.
    #[inline]
    #[must_use]
    pub const fn as_char(self) -> char {
        match self {
            Self::Two => '2',
            Self::Three => '3',
            Self::Four => '4',
            Self::Five => '5',
            Self::Six => '6',
            Self::Seven => '7',
            Self::Eight => '8',
            Self::Nine => '9',
            Self::Ten => 'T',
            Self::Jack => 'J',
            Self::Queen => 'Q',
            Self::King => 'K',
            Self::Ace => 'A',
        }
    }

    /// Numeric value, with Ace = 14.
    #[inline]
    #[must_use]
    pub const fn value(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for Rank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Two => "2",
            Self::Three => "3",
            Self::Four => "4",
            Self::Five => "5",
            Self::Six => "6",
            Self::Seven => "7",
            Self::Eight => "8",
            Self::Nine => "9",
            Self::Ten => "10",
            Self::Jack => "J",
            Self::Queen => "Q",
            Self::King => "K",
            Self::Ace => "A",
        })
    }
}

/// A single playing card.
///
/// Two `u8` fields, 16 bits total. Cheap to copy, hash, and serialize.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Card {
    /// The card's rank (Two through Ace).
    pub rank: Rank,
    /// The card's suit.
    pub suit: Suit,
}

impl Card {
    /// Construct a new card. Always succeeds — both fields are already validated by their types.
    #[inline]
    #[must_use]
    pub const fn new(rank: Rank, suit: Suit) -> Self {
        Self { rank, suit }
    }

    /// The card's index in the canonical 0..52 ordering used by [`Deck::standard`]:
    ///
    /// ```text
    /// index = (rank.value() - 2) * 4 + (suit as u8)
    /// ```
    ///
    /// Useful for compact bitset representations of card sets.
    #[inline]
    #[must_use]
    pub const fn index(self) -> u8 {
        (self.rank.value() - 2) * 4 + self.suit as u8
    }

    /// Inverse of [`Self::index`]. Returns `None` if `index >= 52`.
    #[inline]
    #[must_use]
    pub const fn from_index(index: u8) -> Option<Self> {
        if index >= 52 {
            return None;
        }
        let rank_byte = (index / 4) + 2;
        let suit_byte = index % 4;
        // Both are validated above so the unwraps below are exhaustive.
        let rank = match rank_byte {
            2 => Rank::Two,
            3 => Rank::Three,
            4 => Rank::Four,
            5 => Rank::Five,
            6 => Rank::Six,
            7 => Rank::Seven,
            8 => Rank::Eight,
            9 => Rank::Nine,
            10 => Rank::Ten,
            11 => Rank::Jack,
            12 => Rank::Queen,
            13 => Rank::King,
            14 => Rank::Ace,
            _ => return None,
        };
        let suit = match suit_byte {
            0 => Suit::Clubs,
            1 => Suit::Diamonds,
            2 => Suit::Hearts,
            3 => Suit::Spades,
            _ => return None,
        };
        Some(Self { rank, suit })
    }
}

impl fmt::Display for Card {
    /// `Ac`, `Th`, `2s`, etc.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.rank.as_char(), self.suit.as_char())
    }
}

/// Parse error for [`Card::from_str`]/[`std::str::FromStr`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseCardError {
    /// Input wasn't exactly two ASCII characters.
    #[error("card string must be 2 ASCII chars (rank then suit), got {0:?}")]
    BadLength(String),
    /// Rank character wasn't recognised.
    #[error("unknown rank character {0:?}")]
    BadRank(char),
    /// Suit character wasn't recognised.
    #[error("unknown suit character {0:?}")]
    BadSuit(char),
}

impl std::str::FromStr for Card {
    type Err = ParseCardError;

    /// Parses `"As"`, `"Td"`, `"2c"`, etc. Two ASCII characters: rank then suit.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        if bytes.len() != 2 {
            return Err(ParseCardError::BadLength(s.to_owned()));
        }
        let rank = match bytes[0] {
            b'2' => Rank::Two,
            b'3' => Rank::Three,
            b'4' => Rank::Four,
            b'5' => Rank::Five,
            b'6' => Rank::Six,
            b'7' => Rank::Seven,
            b'8' => Rank::Eight,
            b'9' => Rank::Nine,
            b'T' | b't' => Rank::Ten,
            b'J' | b'j' => Rank::Jack,
            b'Q' | b'q' => Rank::Queen,
            b'K' | b'k' => Rank::King,
            b'A' | b'a' => Rank::Ace,
            other => return Err(ParseCardError::BadRank(other as char)),
        };
        let suit = match bytes[1] {
            b'c' | b'C' => Suit::Clubs,
            b'd' | b'D' => Suit::Diamonds,
            b'h' | b'H' => Suit::Hearts,
            b's' | b'S' => Suit::Spades,
            other => return Err(ParseCardError::BadSuit(other as char)),
        };
        Ok(Self { rank, suit })
    }
}

/// An ordered collection of 52 distinct cards.
///
/// The engine never shuffles. The server permutes [`Self::standard`] using its seeded RNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deck {
    cards: [Card; 52],
}

impl Deck {
    /// A new deck in the canonical order: all clubs `2..A`, then diamonds, then hearts, then spades.
    /// Concretely, `deck.cards()[i] == Card::from_index(i)` for every `i` in `0..52`.
    #[must_use]
    pub fn standard() -> Self {
        // We construct via index so the construction matches Card::index/Card::from_index exactly.
        // 52 elements means the unwrap is exhaustive — every i in 0..52 maps to a valid card.
        let mut cards = [Card::new(Rank::Two, Suit::Clubs); 52];
        let mut i = 0u8;
        while i < 52 {
            cards[i as usize] = match Card::from_index(i) {
                Some(c) => c,
                None => unreachable!(),
            };
            i += 1;
        }
        Self { cards }
    }

    /// Borrow the underlying ordered cards.
    #[must_use]
    pub fn cards(&self) -> &[Card; 52] {
        &self.cards
    }

    /// Consume the deck and return its 52 cards as an owned array.
    #[must_use]
    pub fn into_cards(self) -> [Card; 52] {
        self.cards
    }
}

impl Default for Deck {
    fn default() -> Self {
        Self::standard()
    }
}

// =====================================================================================
// Tests
// =====================================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // ergonomic in tests
mod tests {
    use std::{collections::HashSet, str::FromStr};

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn rank_value_is_natural_high() {
        assert_eq!(Rank::Two.value(), 2);
        assert_eq!(Rank::Ace.value(), 14);
        // Total order is strictly ascending.
        for w in Rank::ALL.windows(2) {
            assert!(w[0] < w[1]);
        }
    }

    #[test]
    fn rank_chars_are_one_each_and_unique() {
        let mut seen = HashSet::new();
        for r in Rank::ALL {
            assert!(seen.insert(r.as_char()), "duplicate rank char {}", r.as_char());
        }
        assert_eq!(seen.len(), 13);
    }

    #[test]
    fn suit_chars_are_one_each_and_unique() {
        let mut seen = HashSet::new();
        for s in Suit::ALL {
            assert!(seen.insert(s.as_char()), "duplicate suit char {}", s.as_char());
        }
        assert_eq!(seen.len(), 4);
    }

    #[test]
    fn card_index_is_bijective() {
        let mut seen = HashSet::new();
        for r in Rank::ALL {
            for s in Suit::ALL {
                let c = Card::new(r, s);
                assert!(seen.insert(c.index()));
                assert_eq!(Card::from_index(c.index()).unwrap(), c);
            }
        }
        assert_eq!(seen.len(), 52);
        for i in 0u8..52 {
            assert!(seen.contains(&i));
        }
    }

    #[test]
    fn card_from_index_rejects_out_of_range() {
        assert!(Card::from_index(52).is_none());
        assert!(Card::from_index(255).is_none());
    }

    #[test]
    fn card_parse_roundtrip_ascii_canonical() {
        for r in Rank::ALL {
            for s in Suit::ALL {
                let c = Card::new(r, s);
                let printed = format!("{}{}", r.as_char(), s.as_char());
                let parsed = Card::from_str(&printed).unwrap();
                assert_eq!(parsed, c, "roundtrip failed for {printed}");
            }
        }
    }

    #[test]
    fn card_parse_is_case_insensitive_on_letter_ranks_and_all_suits() {
        assert_eq!(Card::from_str("ah").unwrap(), Card::new(Rank::Ace, Suit::Hearts));
        assert_eq!(Card::from_str("AH").unwrap(), Card::new(Rank::Ace, Suit::Hearts));
        assert_eq!(Card::from_str("td").unwrap(), Card::new(Rank::Ten, Suit::Diamonds));
        assert_eq!(Card::from_str("Jc").unwrap(), Card::new(Rank::Jack, Suit::Clubs));
    }

    #[test]
    fn card_parse_rejects_bad_input() {
        assert!(matches!(Card::from_str(""), Err(ParseCardError::BadLength(_))));
        assert!(matches!(Card::from_str("Ahh"), Err(ParseCardError::BadLength(_))));
        assert!(matches!(Card::from_str("1h"), Err(ParseCardError::BadRank('1'))));
        assert!(matches!(Card::from_str("Ax"), Err(ParseCardError::BadSuit('x'))));
    }

    #[test]
    fn deck_has_52_unique_cards_in_canonical_order() {
        let deck = Deck::standard();
        let cards = deck.cards();
        assert_eq!(cards.len(), 52);
        let mut seen = HashSet::new();
        for (i, &card) in cards.iter().enumerate() {
            assert!(seen.insert(card), "duplicate card at index {i}: {card}");
            assert_eq!(card.index() as usize, i, "deck out of canonical order at {i}");
        }
        assert_eq!(seen.len(), 52);
    }

    // -------- Property tests --------

    /// Strategy producing any valid card (4 suits × 13 ranks).
    fn any_card() -> impl Strategy<Value = Card> {
        (0u8..52u8).prop_map(|i| Card::from_index(i).unwrap())
    }

    proptest! {
        #[test]
        fn prop_index_roundtrip(i in 0u8..52u8) {
            let c = Card::from_index(i).unwrap();
            prop_assert_eq!(c.index(), i);
        }

        #[test]
        fn prop_display_parse_roundtrip(c in any_card()) {
            let printed = format!("{}{}", c.rank.as_char(), c.suit.as_char());
            let parsed = Card::from_str(&printed).unwrap();
            prop_assert_eq!(parsed, c);
        }

        #[test]
        fn prop_rank_order_matches_value(a in any_card(), b in any_card()) {
            prop_assert_eq!(a.rank.cmp(&b.rank), a.rank.value().cmp(&b.rank.value()));
        }
    }
}
