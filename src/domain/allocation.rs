//! Exact splitting of an integer amount.

use std::cmp::Reverse;

use crate::error::{Error, Result};

/// Split `total` (minor units, any sign) in proportion to `weights` with the largest-remainder method: each part is
/// rounded down, then the units left over go to the parts with the largest remainders (ties: the earlier one). The
/// parts come in the order of the weights and always add up to the total.
///
/// Use it before posting, e.g. to spread a discount or tax over invoice lines, or to convert a split payment line by
/// line. The weights are not negative and at least one is positive.
///
/// ```
/// use general_ledger::allocate;
///
/// assert_eq!(allocate(100, &[1, 1, 1])?, [34, 33, 33]);
/// assert_eq!(allocate(1_000, &[3, 1])?, [750, 250]);
/// # Ok::<(), general_ledger::Error>(())
/// ```
pub fn allocate(total: i64, weights: &[i64]) -> Result<Vec<i64>> {
    if weights.is_empty() {
        return Err(Error::InvalidArgument("Allocation needs at least one weight.".into()));
    }
    let mut unsigned = Vec::with_capacity(weights.len());
    for (i, weight) in weights.iter().enumerate() {
        let weight = u64::try_from(*weight)
            .map_err(|_| Error::InvalidArgument(format!("Weight {i} must be a non-negative integer.")))?;
        unsigned.push(u128::from(weight));
    }
    let sum: u128 = unsigned.iter().sum();
    if sum == 0 {
        return Err(Error::InvalidArgument("Allocation needs at least one positive weight.".into()));
    }

    // Both factors are at most 2^63, so no product overflows.
    let magnitude = u128::from(total.unsigned_abs());
    let mut parts: Vec<u128> = unsigned.iter().map(|w| magnitude * w / sum).collect();
    let mut left = magnitude - parts.iter().sum::<u128>();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| Reverse(magnitude * unsigned[i] % sum));
    for i in order {
        if left == 0 {
            break;
        }
        parts[i] += 1;
        left -= 1;
    }

    parts
        .into_iter()
        .map(|part| {
            let part = i128::try_from(part).unwrap_or(i128::MAX);
            i64::try_from(if total < 0 { -part } else { part })
                .map_err(|_| Error::Overflow("Accounting amount does not fit a 64-bit integer.".into()))
        })
        .collect()
}
