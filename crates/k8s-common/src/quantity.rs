//! Kubernetes `resource.Quantity` parsing: exact rational arithmetic so `Value()` and
//! `MilliValue()` round up exactly like the Go implementation.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quantity {
    num: i128,
    den: i128,
}

fn pow(base: i128, exp: u32) -> Option<i128> {
    (0..exp).try_fold(1i128, |acc, _| acc.checked_mul(base))
}

impl Quantity {
    /// Parses "100m", "1.5", "128Mi", "1e3", "2G", "-1", ...
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let (neg, rest) = match s.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, s.strip_prefix('+').unwrap_or(s)),
        };
        let digits_end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        let (number, suffix) = rest.split_at(digits_end);
        let (int_part, frac_part) = number.split_once('.').unwrap_or((number, ""));
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        let mut num: i128 = format!("{int_part}{frac_part}").parse().ok()?;
        let mut den: i128 = pow(10, frac_part.len() as u32)?;

        // Decimal exponent ("e3", "E-2") vs the exa suffix "E": an exponent is followed by digits.
        let is_exp = suffix.len() > 1 && matches!(suffix.as_bytes()[0], b'e' | b'E') && suffix[1..].trim_start_matches(['+', '-']).chars().next().is_some_and(|c| c.is_ascii_digit());
        if is_exp {
            let e: i32 = suffix[1..].parse().ok()?;
            if e >= 0 {
                num = num.checked_mul(pow(10, e as u32)?)?;
            } else {
                den = den.checked_mul(pow(10, (-e) as u32)?)?;
            }
        } else {
            match suffix {
                "" => {}
                "n" => den = den.checked_mul(pow(10, 9)?)?,
                "u" => den = den.checked_mul(pow(10, 6)?)?,
                "m" => den = den.checked_mul(1000)?,
                "k" => num = num.checked_mul(pow(10, 3)?)?,
                "M" => num = num.checked_mul(pow(10, 6)?)?,
                "G" => num = num.checked_mul(pow(10, 9)?)?,
                "T" => num = num.checked_mul(pow(10, 12)?)?,
                "P" => num = num.checked_mul(pow(10, 15)?)?,
                "E" => num = num.checked_mul(pow(10, 18)?)?,
                "Ki" => num = num.checked_mul(pow(2, 10)?)?,
                "Mi" => num = num.checked_mul(pow(2, 20)?)?,
                "Gi" => num = num.checked_mul(pow(2, 30)?)?,
                "Ti" => num = num.checked_mul(pow(2, 40)?)?,
                "Pi" => num = num.checked_mul(pow(2, 50)?)?,
                "Ei" => num = num.checked_mul(pow(2, 60)?)?,
                _ => return None,
            }
        }
        Some(Self { num: if neg { -num } else { num }, den })
    }

    fn ceil(num: i128, den: i128) -> i64 {
        let q = num.div_euclid(den);
        let r = num.rem_euclid(den);
        (if r > 0 { q + 1 } else { q }).clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }

    /// `Quantity.Value()`: the value rounded up to an integer.
    pub fn value(&self) -> i64 {
        Self::ceil(self.num, self.den)
    }

    /// `Quantity.MilliValue()`: the value in thousandths, rounded up.
    pub fn milli_value(&self) -> i64 {
        Self::ceil(self.num.saturating_mul(1000), self.den)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> (i64, i64) {
        let q = Quantity::parse(s).unwrap_or_else(|| panic!("parse {s}"));
        (q.value(), q.milli_value())
    }

    #[test]
    fn values() {
        assert_eq!(v("10"), (10, 10_000));
        assert_eq!(v("100m"), (1, 100)); // Value() rounds up
        assert_eq!(v("1500m"), (2, 1500));
        assert_eq!(v("0.5"), (1, 500));
        assert_eq!(v("128Mi"), (134_217_728, 134_217_728_000));
        assert_eq!(v("1Gi"), (1 << 30, (1i64 << 30) * 1000));
        assert_eq!(v("2G"), (2_000_000_000, 2_000_000_000_000));
        assert_eq!(v("1k"), (1000, 1_000_000));
        assert_eq!(v("1e3"), (1000, 1_000_000));
        assert_eq!(v("12E-1"), (2, 1200));
        let exa = Quantity::parse("1E").unwrap();
        assert_eq!(exa.value(), 1_000_000_000_000_000_000);
        assert_eq!(exa.milli_value(), i64::MAX); // saturates instead of wrapping
        assert_eq!(v("1.5Ki"), (1536, 1_536_000));
        assert_eq!(v("0"), (0, 0));
    }

    #[test]
    fn rejects_garbage() {
        for s in ["", "abc", "1Zi", "1..2", "Mi", "1 Mi"] {
            assert!(Quantity::parse(s).is_none(), "{s:?}");
        }
    }
}
