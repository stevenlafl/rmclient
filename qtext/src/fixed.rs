// Copyright (C) 2016 The Qt Company Ltd.
// Modified: ported to Rust for qtext (rmclient).
// Port of Qt 6.10.3 qtbase/src/gui/painting/qfixed_p.h. SPDX-License-Identifier: LGPL-3.0-only

use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// QFixed: 26.6 fixed point, with Qt's rounding in every operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fixed(pub i32);

/// QFIXED_MAX (an int, INT_MAX / 256), as the QFixed Qt converts it to.
pub const FIXED_MAX: Fixed = Fixed::from_int(i32::MAX / 256);

impl Fixed {
    pub const ZERO: Fixed = Fixed(0);
    pub const fn from_int(i: i32) -> Fixed {
        Fixed(i.wrapping_mul(64))
    }
    /// fromReal: truncates toward zero, as the (int) cast does.
    pub fn from_real(r: f64) -> Fixed {
        Fixed((r * 64.0) as i32)
    }
    pub fn to_real(self) -> f64 {
        self.0 as f64 / 64.0
    }
    /// toInt, also qRound(QFixed).
    pub fn to_int(self) -> i32 {
        (self.0.wrapping_add(32) & -64) >> 6
    }
    pub fn truncate(self) -> i32 {
        self.0 >> 6
    }
    pub fn round(self) -> Fixed {
        Fixed(self.0.wrapping_add(32) & -64)
    }
    pub fn floor(self) -> Fixed {
        Fixed(self.0 & -64)
    }
    pub fn ceil(self) -> Fixed {
        Fixed(self.0.wrapping_add(63) & -64)
    }
    pub fn abs(self) -> Fixed {
        Fixed(self.0.abs())
    }
    pub fn div_int(self, d: i32) -> Fixed {
        Fixed(self.0 / d)
    }
    /// QFixed * int (and int * QFixed): the raw value times i.
    pub fn mul_int(self, i: i32) -> Fixed {
        Fixed(self.0.wrapping_mul(i))
    }
    /// qAddOverflow: None on overflow.
    pub fn checked_add(self, o: Fixed) -> Option<Fixed> {
        self.0.checked_add(o.0).map(Fixed)
    }
}

impl Add for Fixed {
    type Output = Fixed;
    fn add(self, o: Fixed) -> Fixed {
        Fixed(self.0.wrapping_add(o.0))
    }
}
impl Sub for Fixed {
    type Output = Fixed;
    fn sub(self, o: Fixed) -> Fixed {
        Fixed(self.0.wrapping_sub(o.0))
    }
}
impl AddAssign for Fixed {
    fn add_assign(&mut self, o: Fixed) {
        *self = *self + o;
    }
}
impl SubAssign for Fixed {
    fn sub_assign(&mut self, o: Fixed) {
        *self = *self - o;
    }
}
impl Neg for Fixed {
    type Output = Fixed;
    fn neg(self) -> Fixed {
        Fixed(-self.0)
    }
}
impl Mul for Fixed {
    type Output = Fixed;
    fn mul(self, o: Fixed) -> Fixed {
        let (mut a, mut b, mut neg) = (self.0 as i64, o.0 as i64, false);
        if a < 0 {
            a = -a;
            neg = true;
        }
        if b < 0 {
            b = -b;
            neg = !neg;
        }
        let res = ((a * b + 0x20) >> 6) as i32;
        Fixed(if neg { -res } else { res })
    }
}
impl Div for Fixed {
    type Output = Fixed;
    fn div(self, o: Fixed) -> Fixed {
        if o.0 == 0 {
            return Fixed(0x7fff_ffff);
        }
        let (mut a, mut b, mut neg) = (self.0 as i64, o.0 as i64, false);
        if a < 0 {
            a = -a;
            neg = true;
        }
        if b < 0 {
            b = -b;
            neg = !neg;
        }
        let res = (((a << 6) + (b >> 1)) / b) as i32;
        Fixed(if neg { -res } else { res })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_matches_qt() {
        assert_eq!(Fixed::from_real(1.999), Fixed(127));
        assert_eq!(Fixed::from_real(-1.999), Fixed(-127));
        assert_eq!(Fixed(96).to_int(), 2);
        assert_eq!(Fixed(95).to_int(), 1);
        assert_eq!(Fixed(-96).to_int(), -1, "(val+32) & -64 rounds half up");
        assert_eq!(Fixed::from_int(3) / Fixed::from_int(2), Fixed(96));
        assert_eq!(Fixed(100) * Fixed(100), Fixed(156));
        assert_eq!(FIXED_MAX.0, (i32::MAX / 256) * 64);
    }
}
