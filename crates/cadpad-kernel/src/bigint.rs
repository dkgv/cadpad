//! Exact signed arbitrary-precision integers and dyadic rationals for the
//! predicate escalation path (F3).
//!
//! Every finite `f64` is a dyadic rational `m * 2^e`. Converting coordinates
//! to [`Dyadic`] and evaluating the determinant with [`BigInt`] arithmetic is
//! exact: no rounding and no overflow for any finite inputs.

use std::cmp::Ordering;

/// Signed arbitrary-precision integer in sign-magnitude representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BigInt {
    sign: i8,
    /// Little-endian 32-bit magnitude limbs; empty iff zero.
    limbs: Vec<u32>,
}

impl BigInt {
    pub(crate) fn zero() -> Self {
        Self {
            sign: 0,
            limbs: Vec::new(),
        }
    }

    pub(crate) fn from_u64(value: u64) -> Self {
        if value == 0 {
            return Self::zero();
        }
        let low = value as u32;
        let high = (value >> 32) as u32;
        let mut limbs = vec![low];
        if high != 0 {
            limbs.push(high);
        }
        Self { sign: 1, limbs }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.sign == 0
    }

    pub(crate) fn sign(&self) -> i8 {
        self.sign
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.sign = 0;
        }
    }

    pub(crate) fn neg(&self) -> Self {
        if self.is_zero() {
            self.clone()
        } else {
            Self {
                sign: -self.sign,
                limbs: self.limbs.clone(),
            }
        }
    }

    pub(crate) fn add(&self, other: &Self) -> Self {
        if self.sign == 0 {
            return other.clone();
        }
        if other.sign == 0 {
            return self.clone();
        }
        if self.sign == other.sign {
            Self {
                sign: self.sign,
                limbs: add_abs(&self.limbs, &other.limbs),
            }
        } else {
            match cmp_abs(&self.limbs, &other.limbs) {
                Ordering::Greater => Self {
                    sign: self.sign,
                    limbs: sub_abs(&self.limbs, &other.limbs),
                },
                Ordering::Less => Self {
                    sign: other.sign,
                    limbs: sub_abs(&other.limbs, &self.limbs),
                },
                Ordering::Equal => Self::zero(),
            }
        }
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        if self.sign == 0 || other.sign == 0 {
            return Self::zero();
        }
        let mut out = vec![0u32; self.limbs.len() + other.limbs.len()];
        for (i, &ai) in self.limbs.iter().enumerate() {
            if ai == 0 {
                continue;
            }
            let mut carry = 0u64;
            for (j, &bj) in other.limbs.iter().enumerate() {
                let index = i + j;
                let current = out[index] as u64 + (ai as u64) * (bj as u64) + carry;
                out[index] = current as u32;
                carry = current >> 32;
            }
            let mut index = i + other.limbs.len();
            while carry != 0 {
                if index == out.len() {
                    out.push(0);
                }
                let current = out[index] as u64 + carry;
                out[index] = current as u32;
                carry = current >> 32;
                index += 1;
            }
        }
        let mut result = Self {
            sign: self.sign * other.sign,
            limbs: out,
        };
        result.normalize();
        result
    }

    /// Left shift by `bits` bits.
    pub(crate) fn shl(&self, bits: usize) -> Self {
        if self.sign == 0 || bits == 0 {
            return self.clone();
        }
        let word_shift = bits / 32;
        let bit_shift = bits % 32;
        let mut out = vec![0u32; word_shift + self.limbs.len() + 1];
        if bit_shift == 0 {
            out[word_shift..word_shift + self.limbs.len()].copy_from_slice(&self.limbs);
        } else {
            let mut carry = 0u32;
            for (i, &limb) in self.limbs.iter().enumerate() {
                let shifted = ((limb as u64) << bit_shift) | carry as u64;
                out[word_shift + i] = shifted as u32;
                carry = (shifted >> 32) as u32;
            }
            out[word_shift + self.limbs.len()] = carry;
        }
        let mut result = Self {
            sign: self.sign,
            limbs: out,
        };
        result.normalize();
        result
    }

    /// Number of bits needed to represent the magnitude.
    pub(crate) fn bit_len(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    /// Extract `count` (at most 64) magnitude bits starting at `start`.
    pub(crate) fn bits_window(&self, start: usize, count: usize) -> u64 {
        let word = start / 32;
        let offset = start % 32;
        let mut value = 0u128;
        for k in 0..3 {
            if let Some(&limb) = self.limbs.get(word + k) {
                value |= (limb as u128) << (32 * k);
            }
        }
        let shifted = value >> offset;
        let mask = if count >= 64 {
            u64::MAX
        } else {
            (1u64 << count) - 1
        };
        (shifted as u64) & mask
    }
}

fn cmp_abs(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for (x, y) in a.iter().rev().zip(b.iter().rev()) {
        if x != y {
            return x.cmp(y);
        }
    }
    Ordering::Equal
}

fn add_abs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let len = a.len().max(b.len());
    let mut out = Vec::with_capacity(len + 1);
    let mut carry = 0u64;
    for i in 0..len {
        let ai = a.get(i).copied().unwrap_or(0) as u64;
        let bi = b.get(i).copied().unwrap_or(0) as u64;
        let sum = ai + bi + carry;
        out.push(sum as u32);
        carry = sum >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// Subtract `b` from `a`; requires `a >= b`.
fn sub_abs(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &limb) in a.iter().enumerate() {
        let ai = limb as i64;
        let bi = b.get(i).copied().unwrap_or(0) as i64;
        let mut diff = ai - bi - borrow;
        if diff < 0 {
            diff += 1i64 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(diff as u32);
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

/// Exact dyadic rational `mantissa * 2^exponent`.
#[derive(Clone, Debug)]
pub(crate) struct Dyadic {
    mantissa: BigInt,
    exponent: i32,
}

impl Dyadic {
    pub(crate) fn zero() -> Self {
        Self {
            mantissa: BigInt::zero(),
            exponent: 0,
        }
    }

    /// Exact conversion of a finite `f64`.
    pub(crate) fn from_f64(value: f64) -> Self {
        debug_assert!(value.is_finite());
        if value == 0.0 {
            return Self::zero();
        }
        let bits = value.to_bits();
        let negative = (bits >> 63) != 0;
        let exp_bits = ((bits >> 52) & 0x7ff) as i32;
        let fraction = bits & ((1u64 << 52) - 1);
        let (magnitude, exponent) = if exp_bits == 0 {
            // Subnormal: fraction * 2^-1074.
            (fraction, -1074)
        } else {
            // Normal: (2^52 + fraction) * 2^(exp_bits - 1023 - 52).
            (fraction | (1u64 << 52), exp_bits - 1023 - 52)
        };
        let mut mantissa = BigInt::from_u64(magnitude);
        if negative {
            mantissa = mantissa.neg();
        }
        Self { mantissa, exponent }
    }

    pub(crate) fn add(&self, other: &Self) -> Self {
        if self.mantissa.is_zero() {
            return other.clone();
        }
        if other.mantissa.is_zero() {
            return self.clone();
        }
        let min_exponent = self.exponent.min(other.exponent);
        let left = self
            .mantissa
            .shl((self.exponent - min_exponent) as usize);
        let right = other
            .mantissa
            .shl((other.exponent - min_exponent) as usize);
        Self {
            mantissa: left.add(&right),
            exponent: min_exponent,
        }
    }

    pub(crate) fn sub(&self, other: &Self) -> Self {
        let negated = Self {
            mantissa: other.mantissa.neg(),
            exponent: other.exponent,
        };
        self.add(&negated)
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        if self.mantissa.is_zero() || other.mantissa.is_zero() {
            return Self::zero();
        }
        Self {
            mantissa: self.mantissa.mul(&other.mantissa),
            exponent: self.exponent + other.exponent,
        }
    }

    pub(crate) fn is_zero(&self) -> bool {
        self.mantissa.is_zero()
    }

    pub(crate) fn sign(&self) -> i8 {
        self.mantissa.sign()
    }

    /// Approximate conversion to `f64`. Nonzero values keep their sign even
    /// when the magnitude underflows below the smallest subnormal.
    pub(crate) fn to_f64(&self) -> f64 {
        if self.is_zero() {
            return 0.0;
        }
        let sign = self.sign() as f64;
        let bit_len = self.mantissa.bit_len();
        let (top, shift) = if bit_len > 53 {
            let shift = bit_len - 53;
            (self.mantissa.bits_window(shift, 53), shift as i32)
        } else {
            (self.mantissa.bits_window(0, bit_len.max(1)), 0)
        };
        let scale = self.exponent + shift;
        let mut magnitude = top as f64 * 2.0f64.powi(scale);
        if !magnitude.is_finite() {
            magnitude = f64::MAX;
        }
        if magnitude == 0.0 {
            // Smallest positive subnormal; the sign is applied below.
            magnitude = f64::from_bits(1);
        }
        sign * magnitude
    }
}
