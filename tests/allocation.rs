//! Port of tests/Unit/AllocationTest.php.

use general_ledger::{Error, allocate};

/// SplitMix64, so a failing run can be repeated.
struct Rng(u64);

impl Rng {
    fn between(&mut self, low: i64, high: i64) -> i64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        low + ((z ^ (z >> 31)) % (high - low + 1) as u64) as i64
    }

    fn weights(&mut self, at_most: i64, highest: i64) -> Vec<i64> {
        let mut weights: Vec<i64> = (0..self.between(1, at_most)).map(|_| self.between(0, highest)).collect();
        weights[0] += 1;
        weights
    }
}

#[test]
fn parts_always_add_up_to_the_total() {
    assert_eq!(allocate(100, &[1, 1, 1]).unwrap(), [34, 33, 33]);
    assert_eq!(allocate(1_000, &[3, 1]).unwrap(), [750, 250]);
    assert_eq!(allocate(-100, &[1, 1, 1]).unwrap(), [-34, -33, -33]);
    assert_eq!(allocate(7, &[0, 5]).unwrap(), [0, 7]);

    let mut rng = Rng(7);
    for _ in 0..300 {
        let total = rng.between(-1_000_000_000, 1_000_000_000);
        let weights = rng.weights(12, 1_000_000);
        let parts = allocate(total, &weights).unwrap();
        assert_eq!(total, parts.iter().sum::<i64>(), "{total} by {weights:?}");
    }
}

#[test]
fn large_totals_do_not_overflow() {
    let parts = allocate(i64::MAX, &[i64::MAX, 1]).unwrap();
    assert_eq!(i64::MAX, parts.iter().sum::<i64>());
    assert_eq!(allocate(i64::MIN, &[1]).unwrap(), [i64::MIN]);
}

#[test]
fn each_part_is_within_one_of_its_exact_share_and_ties_go_to_earlier_keys() {
    assert_eq!(allocate(7, &[1, 1, 1, 1, 1]).unwrap(), [2, 2, 1, 1, 1]);
    assert_eq!(allocate(7, &[1, 1]).unwrap(), [4, 3]);
    assert_eq!(allocate(-7, &[1, 1, 1, 1, 1]).unwrap(), [-2, -2, -1, -1, -1]);

    let mut rng = Rng(11);
    for _ in 0..300 {
        let total = rng.between(-1_000_000, 1_000_000);
        let weights = rng.weights(9, 1_000);
        let sum: i64 = weights.iter().sum();
        let parts = allocate(total, &weights).unwrap();
        for (part, weight) in parts.iter().zip(&weights) {
            // |part - total * weight / sum| < 1, without a float.
            assert!((part * sum - total * weight).abs() < sum, "{total} by {weights:?} gave {parts:?}");
        }
        // A negative total splits as the mirror of its positive.
        let mirror: Vec<i64> = parts.iter().map(|p| -p).collect();
        assert_eq!(mirror, allocate(-total, &weights).unwrap());
    }
}

#[test]
fn weights_must_be_usable() {
    for weights in [&[][..], &[0, 0], &[1, -1]] {
        assert!(
            matches!(allocate(100, weights), Err(Error::InvalidArgument(_))),
            "split by unusable weights {weights:?}"
        );
    }
}
