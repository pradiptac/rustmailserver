//! Arithmetic with paise. The only place that divides or rounds.

use serde::{Deserialize, Serialize};

use crate::BillingError;

const TOO_LARGE: BillingError = BillingError::Conflict("This amount is too large.");

/// `amount * part / whole`, rounded to the nearest paisa, halves up. Nothing may
/// be negative.
fn portion(amount: i64, part: i64, whole: i64) -> Result<i64, BillingError> {
    if amount < 0 || part < 0 || whole <= 0 {
        return Err(BillingError::Data("negative amount"));
    }
    let (amount, part, whole) = (i128::from(amount), i128::from(part), i128::from(whole));
    i64::try_from((amount * part * 2 + whole) / (whole * 2)).map_err(|_| TOO_LARGE)
}

/// Price of `days` out of a period of `of` days.
pub fn share(amount: i64, days: i64, of: i64) -> Result<i64, BillingError> {
    if days > of {
        return Err(BillingError::Data("more days than the period has"));
    }
    portion(amount, days, of)
}

pub fn sum(amounts: impl IntoIterator<Item = i64>) -> Result<i64, BillingError> {
    amounts
        .into_iter()
        .try_fold(0_i64, i64::checked_add)
        .ok_or(TOO_LARGE)
}

/// Price of a plan with further mailboxes for a whole period.
pub fn price(base: i64, extra_mailbox: i64, extra: i32) -> Result<i64, BillingError> {
    extra_mailbox
        .checked_mul(i64::from(extra))
        .and_then(|more| more.checked_add(base))
        .ok_or(TOO_LARGE)
}

/// Tax on an amount. Inside one state it is split in two equal halves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tax {
    /// Hundredths of a percent.
    pub rate_bp: i32,
    pub cgst: i64,
    pub sgst: i64,
    pub igst: i64,
}

impl Tax {
    /// On top of `net`.
    pub fn on(net: i64, rate_bp: i32, same_state: bool) -> Result<Self, BillingError> {
        Self::split(net, rate_bp, 10_000, same_state)
    }

    /// Contained in `total`.
    pub fn within(total: i64, rate_bp: i32, same_state: bool) -> Result<Self, BillingError> {
        Self::split(total, rate_bp, 10_000 + i64::from(rate_bp), same_state)
    }

    fn split(amount: i64, rate_bp: i32, of: i64, same_state: bool) -> Result<Self, BillingError> {
        let rate = i64::from(rate_bp);
        let mut tax = Self {
            rate_bp,
            ..Self::default()
        };
        if same_state {
            tax.cgst = portion(amount, rate, of * 2)?;
            tax.sgst = tax.cgst;
        } else {
            tax.igst = portion(amount, rate, of)?;
        }
        Ok(tax)
    }

    pub fn total(&self) -> Result<i64, BillingError> {
        sum([self.cgst, self.sgst, self.igst])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Many different amounts without a random generator.
    fn amounts() -> impl Iterator<Item = i64> {
        (0..300).chain((1..2000_i64).map(|n| n * n * 7919 % 100_000_000_007))
    }

    #[test]
    fn rounds_to_the_nearest_paisa() {
        assert_eq!(share(100, 1, 3).unwrap(), 33);
        assert_eq!(share(100, 2, 3).unwrap(), 67);
        assert_eq!(share(1, 1, 2).unwrap(), 1);
        assert_eq!(share(100, 0, 30).unwrap(), 0);
        assert_eq!(share(12_345, 30, 30).unwrap(), 12_345);
        assert!(share(100, 31, 30).is_err());
        assert!(share(-1, 1, 30).is_err());
        assert!(share(1, 0, 0).is_err());
    }

    #[test]
    fn shares_of_a_period_never_differ_by_more_than_rounding() {
        for amount in amounts() {
            for days in [28, 30, 31, 365, 366] {
                let first = share(amount, days / 3, days).unwrap();
                let rest = share(amount, days - days / 3, days).unwrap();
                assert!((first + rest - amount).abs() <= 1, "{amount} {days}");
            }
        }
    }

    #[test]
    fn tax_adds_up() {
        for amount in amounts() {
            let (inside, outside) = (
                Tax::on(amount, 1800, true).unwrap(),
                Tax::on(amount, 1800, false).unwrap(),
            );
            assert_eq!((inside.cgst, inside.igst), (inside.sgst, 0));
            assert_eq!((outside.cgst, outside.sgst), (0, 0));
            assert!((inside.total().unwrap() - outside.igst).abs() <= 1);
            // Taken out of a total again, it is the same up to rounding.
            for same_state in [true, false] {
                let tax = Tax::on(amount, 1800, same_state).unwrap();
                let total = amount + tax.total().unwrap();
                let within = Tax::within(total, 1800, same_state).unwrap();
                assert!(
                    (within.total().unwrap() - tax.total().unwrap()).abs() <= 2,
                    "{amount}"
                );
            }
        }
        let tax = Tax::on(100_000, 1800, true).unwrap();
        assert_eq!((tax.cgst, tax.sgst, tax.igst), (9000, 9000, 0));
        assert_eq!(Tax::within(118_000, 1800, false).unwrap().igst, 18_000);
        assert_eq!(Tax::on(100_000, 0, true).unwrap().total().unwrap(), 0);
    }

    #[test]
    fn large_amounts_are_refused_instead_of_wrapping() {
        assert!(price(i64::MAX, 1, 1).is_err());
        assert!(price(0, i64::MAX, 2).is_err());
        assert!(sum([i64::MAX, 1]).is_err());
        assert!(Tax::on(i64::MAX, 1800, true).is_ok());
        assert_eq!(price(10_000, 500, 3).unwrap(), 11_500);
    }
}
