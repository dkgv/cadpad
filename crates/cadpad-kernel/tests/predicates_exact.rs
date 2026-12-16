use cadpad_kernel::math::{Point2, Point3};
use cadpad_kernel::predicates::{
    PointLocation, Side, Sign, incircle, incircle_filtered, incircle_value, orient2d,
    orient2d_filtered, orient2d_value, orient3d, orient3d_filtered, orient3d_value,
    point_in_polygon, side_of_line,
};

// ---------------------------------------------------------------------------
// Deterministic PRNG
// ---------------------------------------------------------------------------

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }

    fn signed(&mut self, scale: f64) -> f64 {
        (2.0 * self.unit() - 1.0) * scale
    }

    fn point2(&mut self, scale: f64) -> Point2 {
        Point2::new(self.signed(scale), self.signed(scale))
    }

    fn point3(&mut self, scale: f64) -> Point3 {
        Point3::new(self.signed(scale), self.signed(scale), self.signed(scale))
    }

    fn scale(&mut self) -> f64 {
        10.0f64.powf(self.range(-3.0, 6.0))
    }
}

// ---------------------------------------------------------------------------
// Independent exact rational reference (base-2^64 limbs, distinct from crate)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct TBig {
    negative: bool,
    limbs: Vec<u64>,
}

impl TBig {
    fn zero() -> Self {
        Self {
            negative: false,
            limbs: Vec::new(),
        }
    }

    fn from_u64(value: u64) -> Self {
        if value == 0 {
            Self::zero()
        } else {
            Self {
                negative: false,
                limbs: vec![value],
            }
        }
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.negative = false;
        }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn sign(&self) -> i8 {
        if self.is_zero() {
            0
        } else if self.negative {
            -1
        } else {
            1
        }
    }

    fn neg(&self) -> Self {
        if self.is_zero() {
            self.clone()
        } else {
            Self {
                negative: !self.negative,
                limbs: self.limbs.clone(),
            }
        }
    }

    fn add(&self, other: &Self) -> Self {
        if self.is_zero() {
            return other.clone();
        }
        if other.is_zero() {
            return self.clone();
        }
        if self.negative == other.negative {
            Self {
                negative: self.negative,
                limbs: add_abs(&self.limbs, &other.limbs),
            }
        } else {
            match cmp_abs(&self.limbs, &other.limbs) {
                std::cmp::Ordering::Greater => Self {
                    negative: self.negative,
                    limbs: sub_abs(&self.limbs, &other.limbs),
                },
                std::cmp::Ordering::Less => Self {
                    negative: other.negative,
                    limbs: sub_abs(&other.limbs, &self.limbs),
                },
                std::cmp::Ordering::Equal => Self::zero(),
            }
        }
    }

    fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut out = vec![0u64; self.limbs.len() + other.limbs.len()];
        for (i, &ai) in self.limbs.iter().enumerate() {
            if ai == 0 {
                continue;
            }
            let mut carry = 0u128;
            for (j, &bj) in other.limbs.iter().enumerate() {
                let index = i + j;
                let product = (ai as u128) * (bj as u128) + out[index] as u128 + carry;
                out[index] = product as u64;
                carry = product >> 64;
            }
            let mut index = i + other.limbs.len();
            while carry != 0 {
                if index == out.len() {
                    out.push(0);
                }
                let sum = out[index] as u128 + carry;
                out[index] = sum as u64;
                carry = sum >> 64;
                index += 1;
            }
        }
        let mut result = Self {
            negative: self.negative != other.negative,
            limbs: out,
        };
        result.normalize();
        result
    }

    fn shl(&self, bits: usize) -> Self {
        if self.is_zero() || bits == 0 {
            return self.clone();
        }
        let word = bits / 64;
        let bit = bits % 64;
        let mut out = vec![0u64; word + self.limbs.len() + 1];
        if bit == 0 {
            out[word..word + self.limbs.len()].copy_from_slice(&self.limbs);
        } else {
            let mut carry = 0u64;
            for (i, &limb) in self.limbs.iter().enumerate() {
                let shifted = ((limb as u128) << bit) | carry as u128;
                out[word + i] = shifted as u64;
                carry = (shifted >> 64) as u64;
            }
            out[word + self.limbs.len()] = carry;
        }
        let mut result = Self {
            negative: self.negative,
            limbs: out,
        };
        result.normalize();
        result
    }
}

fn cmp_abs(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for (x, y) in a.iter().rev().zip(b.iter().rev()) {
        if x != y {
            return x.cmp(y);
        }
    }
    std::cmp::Ordering::Equal
}

fn add_abs(a: &[u64], b: &[u64]) -> Vec<u64> {
    let len = a.len().max(b.len());
    let mut out = Vec::with_capacity(len + 1);
    let mut carry = false;
    for i in 0..len {
        let ai = a.get(i).copied().unwrap_or(0);
        let bi = b.get(i).copied().unwrap_or(0);
        let (sum, carry1) = ai.overflowing_add(bi);
        let (sum, carry2) = sum.overflowing_add(carry as u64);
        out.push(sum);
        carry = carry1 || carry2;
    }
    if carry {
        out.push(1);
    }
    out
}

fn sub_abs(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = false;
    for (i, &ai) in a.iter().enumerate() {
        let bi = b.get(i).copied().unwrap_or(0);
        let (diff, borrow1) = ai.overflowing_sub(bi);
        let (diff, borrow2) = diff.overflowing_sub(borrow as u64);
        out.push(diff);
        borrow = borrow1 || borrow2;
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

#[derive(Clone, Debug)]
struct TExact {
    mantissa: TBig,
    exponent: i32,
}

impl TExact {
    fn zero() -> Self {
        Self {
            mantissa: TBig::zero(),
            exponent: 0,
        }
    }

    fn from_f64(value: f64) -> Self {
        assert!(value.is_finite());
        if value == 0.0 {
            return Self::zero();
        }
        let bits = value.to_bits();
        let negative = (bits >> 63) != 0;
        let exp_bits = ((bits >> 52) & 0x7ff) as i32;
        let frac = bits & ((1u64 << 52) - 1);
        let (magnitude, exponent) = if exp_bits == 0 {
            (frac, -1074)
        } else {
            (frac | (1u64 << 52), exp_bits - 1023 - 52)
        };
        let mut mantissa = TBig::from_u64(magnitude);
        if negative {
            mantissa = mantissa.neg();
        }
        Self { mantissa, exponent }
    }

    fn add(&self, other: &Self) -> Self {
        if self.mantissa.is_zero() {
            return other.clone();
        }
        if other.mantissa.is_zero() {
            return self.clone();
        }
        let min_exp = self.exponent.min(other.exponent);
        let left = self.mantissa.shl((self.exponent - min_exp) as usize);
        let right = other.mantissa.shl((other.exponent - min_exp) as usize);
        Self {
            mantissa: left.add(&right),
            exponent: min_exp,
        }
    }

    fn sub(&self, other: &Self) -> Self {
        let negated = Self {
            mantissa: other.mantissa.neg(),
            exponent: other.exponent,
        };
        self.add(&negated)
    }

    fn mul(&self, other: &Self) -> Self {
        if self.mantissa.is_zero() || other.mantissa.is_zero() {
            return Self::zero();
        }
        Self {
            mantissa: self.mantissa.mul(&other.mantissa),
            exponent: self.exponent + other.exponent,
        }
    }

    fn sign(&self) -> i8 {
        self.mantissa.sign()
    }
}

fn exact_orient2d(a: Point2, b: Point2, c: Point2) -> i8 {
    let ax = TExact::from_f64(a.x);
    let ay = TExact::from_f64(a.y);
    let bx = TExact::from_f64(b.x);
    let by = TExact::from_f64(b.y);
    let cx = TExact::from_f64(c.x);
    let cy = TExact::from_f64(c.y);
    let det = ax
        .sub(&cx)
        .mul(&by.sub(&cy))
        .sub(&ay.sub(&cy).mul(&bx.sub(&cx)));
    det.sign()
}

fn exact_orient3d(a: Point3, b: Point3, c: Point3, d: Point3) -> i8 {
    let ax = TExact::from_f64(a.x);
    let ay = TExact::from_f64(a.y);
    let az = TExact::from_f64(a.z);
    let bx = TExact::from_f64(b.x);
    let by = TExact::from_f64(b.y);
    let bz = TExact::from_f64(b.z);
    let cx = TExact::from_f64(c.x);
    let cy = TExact::from_f64(c.y);
    let cz = TExact::from_f64(c.z);
    let dx = TExact::from_f64(d.x);
    let dy = TExact::from_f64(d.y);
    let dz = TExact::from_f64(d.z);
    let adx = ax.sub(&dx);
    let ady = ay.sub(&dy);
    let adz = az.sub(&dz);
    let bdx = bx.sub(&dx);
    let bdy = by.sub(&dy);
    let bdz = bz.sub(&dz);
    let cdx = cx.sub(&dx);
    let cdy = cy.sub(&dy);
    let cdz = cz.sub(&dz);
    let term1 = adx.mul(&bdy.mul(&cdz).sub(&bdz.mul(&cdy)));
    let term2 = bdx.mul(&cdy.mul(&adz).sub(&cdz.mul(&ady)));
    let term3 = cdx.mul(&ady.mul(&bdz).sub(&adz.mul(&bdy)));
    term1.add(&term2).add(&term3).sign()
}

fn exact_incircle(a: Point2, b: Point2, c: Point2, d: Point2) -> i8 {
    let ax = TExact::from_f64(a.x);
    let ay = TExact::from_f64(a.y);
    let bx = TExact::from_f64(b.x);
    let by = TExact::from_f64(b.y);
    let cx = TExact::from_f64(c.x);
    let cy = TExact::from_f64(c.y);
    let dx = TExact::from_f64(d.x);
    let dy = TExact::from_f64(d.y);
    let adx = ax.sub(&dx);
    let ady = ay.sub(&dy);
    let bdx = bx.sub(&dx);
    let bdy = by.sub(&dy);
    let cdx = cx.sub(&dx);
    let cdy = cy.sub(&dy);
    let alift = adx.mul(&adx).add(&ady.mul(&ady));
    let blift = bdx.mul(&bdx).add(&bdy.mul(&bdy));
    let clift = cdx.mul(&cdx).add(&cdy.mul(&cdy));
    let bc = bdx.mul(&cdy).sub(&cdx.mul(&bdy));
    let ca = cdx.mul(&ady).sub(&adx.mul(&cdy));
    let ab = adx.mul(&bdy).sub(&bdx.mul(&ady));
    alift
        .mul(&bc)
        .add(&blift.mul(&ca))
        .add(&clift.mul(&ab))
        .sign()
}

fn sign_i8(sign: Sign) -> i8 {
    match sign {
        Sign::Positive => 1,
        Sign::Negative => -1,
        Sign::Zero => 0,
    }
}

/// Perturbation near the floating-point resolution of `scale`, chosen across
/// many bit positions so both filter-certified and escalated cases occur.
fn near_offset(rng: &mut Rng, scale: f64) -> f64 {
    let bits = 18 + (rng.next_u64() % 46) as i32;
    let magnitude = scale * 2.0f64.powi(-bits);
    if rng.next_u64() & 1 == 0 {
        magnitude
    } else {
        -magnitude
    }
}

// ---------------------------------------------------------------------------
// Generated near-degenerate cases vs exact rational reference
// ---------------------------------------------------------------------------

#[test]
fn orient2d_matches_exact_rational_on_near_degenerate_inputs() {
    let mut rng = Rng::new(0xF3_0001);
    let cases = 400_000usize;
    let mut escalations = 0usize;
    let mut filtered_hits = 0usize;
    let mut zeros = 0usize;

    for _ in 0..cases {
        let scale = rng.scale();
        let (a, b, c) = if rng.next_u64().is_multiple_of(16) {
            // Exact degenerate cases: collinear on y = x or duplicated vertex.
            if rng.next_u64() & 1 == 0 {
                let s1 = rng.signed(scale);
                let s2 = rng.signed(scale);
                let s3 = rng.signed(scale);
                (
                    Point2::new(s1, s1),
                    Point2::new(s2, s2),
                    Point2::new(s3, s3),
                )
            } else {
                let a = rng.point2(scale);
                let b = rng.point2(scale);
                (a, b, a)
            }
        } else {
            let a = rng.point2(scale);
            let b = rng.point2(scale);
            let c = if rng.next_u64().is_multiple_of(8) {
                rng.point2(scale)
            } else {
                let t = rng.unit();
                let base = a + (b - a) * t;
                let dir = b - a;
                let normal = if dir.x == 0.0 && dir.y == 0.0 {
                    cadpad_kernel::math::Vector2::X
                } else {
                    let length = dir.length();
                    cadpad_kernel::math::Vector2::new(-dir.y / length, dir.x / length)
                };
                let perturb = near_offset(&mut rng, scale);
                base + normal * perturb
            };
            (a, b, c)
        };

        let expected = exact_orient2d(a, b, c);
        if expected == 0 {
            zeros += 1;
        }
        if let Some(det) = orient2d_filtered(a, b, c) {
            filtered_hits += 1;
            assert_eq!(
                sign_i8(Sign::from_f64(det)),
                expected,
                "orient2d_filtered mismatch a={a:?} b={b:?} c={c:?} det={det:e}"
            );
        } else {
            escalations += 1;
        }
        let actual = orient2d(a, b, c);
        assert_eq!(
            sign_i8(actual),
            expected,
            "orient2d mismatch a={a:?} b={b:?} c={c:?}"
        );
        let value = orient2d_value(a, b, c);
        assert_eq!(
            sign_i8(Sign::from_f64(value)),
            expected,
            "orient2d_value mismatch a={a:?} b={b:?} c={c:?} value={value:e}"
        );
    }

    println!(
        "orient2d: {cases} cases, filtered={filtered_hits}, escalations={escalations}, exact_zero={zeros}"
    );
    assert!(escalations > 0, "near-degenerate cases should exercise exact path");
    assert!(filtered_hits > 0, "some cases should stay on filter path");
}

#[test]
fn orient3d_matches_exact_rational_on_near_degenerate_inputs() {
    let mut rng = Rng::new(0xF3_0002);
    let cases = 300_000usize;
    let mut escalations = 0usize;
    let mut filtered_hits = 0usize;
    let mut zeros = 0usize;

    for _ in 0..cases {
        let scale = rng.scale();
        let (a, b, c, d) = if rng.next_u64().is_multiple_of(16) {
            // Exact coplanar cases on z = 0 or a duplicated point.
            if rng.next_u64() & 1 == 0 {
                let make = |rng: &mut Rng| {
                    Point3::new(rng.signed(scale), rng.signed(scale), 0.0)
                };
                (make(&mut rng), make(&mut rng), make(&mut rng), make(&mut rng))
            } else {
                let a = rng.point3(scale);
                let b = rng.point3(scale);
                let c = rng.point3(scale);
                (a, b, c, a)
            }
        } else {
            let a = rng.point3(scale);
            let b = rng.point3(scale);
            let c = rng.point3(scale);
            let d = if rng.next_u64().is_multiple_of(8) {
                rng.point3(scale)
            } else {
                let u = rng.signed(1.0);
                let v = rng.signed(1.0);
                let base = a + (b - a) * u + (c - a) * v;
                let normal = (b - a).cross(c - a);
                let unit_normal = if normal.length() == 0.0 {
                    cadpad_kernel::math::Vector3::Z
                } else {
                    normal * (1.0 / normal.length())
                };
                let perturb = near_offset(&mut rng, scale);
                base + unit_normal * perturb
            };
            (a, b, c, d)
        };

        let expected = exact_orient3d(a, b, c, d);
        if expected == 0 {
            zeros += 1;
        }
        if let Some(det) = orient3d_filtered(a, b, c, d) {
            filtered_hits += 1;
            assert_eq!(
                sign_i8(Sign::from_f64(det)),
                expected,
                "orient3d_filtered mismatch a={a:?} b={b:?} c={c:?} d={d:?} det={det:e}"
            );
        } else {
            escalations += 1;
        }
        let actual = orient3d(a, b, c, d);
        assert_eq!(
            sign_i8(actual),
            expected,
            "orient3d mismatch a={a:?} b={b:?} c={c:?} d={d:?}"
        );
        let value = orient3d_value(a, b, c, d);
        assert_eq!(
            sign_i8(Sign::from_f64(value)),
            expected,
            "orient3d_value mismatch a={a:?} b={b:?} c={c:?} d={d:?} value={value:e}"
        );
    }

    println!(
        "orient3d: {cases} cases, filtered={filtered_hits}, escalations={escalations}, exact_zero={zeros}"
    );
    assert!(escalations > 0);
    assert!(filtered_hits > 0);
}

#[test]
fn incircle_matches_exact_rational_on_near_degenerate_inputs() {
    let mut rng = Rng::new(0xF3_0003);
    let cases = 300_000usize;
    let mut escalations = 0usize;
    let mut filtered_hits = 0usize;
    let mut zeros = 0usize;

    for _ in 0..cases {
        let scale = rng.scale();
        let (a, b, c, d) = if rng.next_u64().is_multiple_of(16) {
            // Exact cocircular points at radius `scale` or a duplicated point.
            if rng.next_u64() & 1 == 0 {
                (
                    Point2::new(scale, 0.0),
                    Point2::new(0.0, scale),
                    Point2::new(-scale, 0.0),
                    Point2::new(0.0, -scale),
                )
            } else {
                let a = rng.point2(scale);
                let b = rng.point2(scale);
                let c = rng.point2(scale);
                (a, b, c, a)
            }
        } else {
            let a = rng.point2(scale);
            let b = rng.point2(scale);
            let c = rng.point2(scale);
            let d = {
                let bx = b.x - a.x;
                let by = b.y - a.y;
                let cx = c.x - a.x;
                let cy = c.y - a.y;
                let denom = 2.0 * (bx * cy - by * cx);
                let mut candidate = None;
                if denom != 0.0 && denom.is_finite() {
                    let b2 = bx * bx + by * by;
                    let c2 = cx * cx + cy * cy;
                    let ux = (cy * b2 - by * c2) / denom;
                    let uy = (bx * c2 - cx * b2) / denom;
                    let center = Point2::new(a.x + ux, a.y + uy);
                    let radius = center.distance(a);
                    if center.is_finite() && radius.is_finite() && radius <= 1e4 * scale {
                        let theta = rng.range(0.0, std::f64::consts::TAU);
                        let (sin, cos) = theta.sin_cos();
                        let radial = cadpad_kernel::math::Vector2::new(cos, sin);
                        let base = center + radial * radius;
                        let perturb = near_offset(&mut rng, scale);
                        let point = base + radial * perturb;
                        if point.is_finite() {
                            candidate = Some(point);
                        }
                    }
                }
                candidate.unwrap_or_else(|| rng.point2(scale))
            };
            (a, b, c, d)
        };

        let expected = exact_incircle(a, b, c, d);
        if expected == 0 {
            zeros += 1;
        }
        if let Some(det) = incircle_filtered(a, b, c, d) {
            filtered_hits += 1;
            assert_eq!(
                sign_i8(Sign::from_f64(det)),
                expected,
                "incircle_filtered mismatch a={a:?} b={b:?} c={c:?} d={d:?} det={det:e}"
            );
        } else {
            escalations += 1;
        }
        let actual = incircle(a, b, c, d);
        assert_eq!(
            sign_i8(actual),
            expected,
            "incircle mismatch a={a:?} b={b:?} c={c:?} d={d:?}"
        );
        let value = incircle_value(a, b, c, d);
        assert_eq!(
            sign_i8(Sign::from_f64(value)),
            expected,
            "incircle_value mismatch a={a:?} b={b:?} c={c:?} d={d:?} value={value:e}"
        );
    }

    println!(
        "incircle: {cases} cases, filtered={filtered_hits}, escalations={escalations}, exact_zero={zeros}"
    );
    assert!(escalations > 0);
    assert!(filtered_hits > 0);
}

#[test]
fn known_and_extreme_predicate_cases() {
    let a2 = Point2::new(0.0, 0.0);
    let b2 = Point2::new(1.0, 0.0);
    let c2 = Point2::new(0.0, 1.0);
    assert_eq!(orient2d(a2, b2, c2), Sign::Positive);
    assert_eq!(orient2d(a2, c2, b2), Sign::Negative);
    assert_eq!(orient2d(a2, b2, Point2::new(2.0, 0.0)), Sign::Zero);
    assert_eq!(orient2d(a2, b2, a2), Sign::Zero);

    // Product underflows in f64 but the exact determinant is positive.
    let tiny_a = Point2::new(0.0, 0.0);
    let tiny_b = Point2::new(1e-200, 0.0);
    let tiny_c = Point2::new(0.0, 1e-200);
    assert!(orient2d_filtered(tiny_a, tiny_b, tiny_c).is_none());
    assert_eq!(orient2d(tiny_a, tiny_b, tiny_c), Sign::Positive);
    assert_eq!(orient2d_value(tiny_a, tiny_b, tiny_c).signum(), 1.0);
    assert_eq!(orient2d(tiny_a, tiny_c, tiny_b), Sign::Negative);

    let p0 = Point3::new(0.0, 0.0, 0.0);
    let p1 = Point3::new(1.0, 0.0, 0.0);
    let p2 = Point3::new(0.0, 1.0, 0.0);
    assert_eq!(orient3d(p0, p1, p2, Point3::new(0.0, 0.0, -1.0)), Sign::Positive);
    assert_eq!(orient3d(p0, p1, p2, Point3::new(0.0, 0.0, 1.0)), Sign::Negative);
    assert_eq!(orient3d(p0, p1, p2, Point3::new(1.0, 1.0, 0.0)), Sign::Zero);
    assert_eq!(orient3d(p0, p1, p2, p2), Sign::Zero);

    let d_in = Point2::new(0.1, 0.1);
    let d_out = Point2::new(2.0, 2.0);
    let d_on = Point2::new(1.0, 1.0);
    assert_eq!(incircle(a2, b2, c2, d_in), Sign::Positive);
    assert_eq!(incircle(a2, b2, c2, d_out), Sign::Negative);
    assert_eq!(incircle(a2, b2, c2, d_on), Sign::Zero);
    assert_eq!(incircle(b2, c2, a2, d_in), Sign::Positive);
    assert_eq!(incircle(a2, c2, b2, d_in), Sign::Negative);
}

// ---------------------------------------------------------------------------
// Side-of and point-in-polygon
// ---------------------------------------------------------------------------

#[test]
fn side_of_line_matches_exact_rational_10k() {
    let mut rng = Rng::new(0xF3_0004);
    for _ in 0..10_000 {
        let scale = rng.scale();
        let a = rng.point2(scale);
        let b = rng.point2(scale);
        let p = if rng.next_u64().is_multiple_of(6) {
            rng.point2(scale)
        } else {
            let t = rng.unit();
            let base = a + (b - a) * t;
            let dir = b - a;
            let normal = if dir.x == 0.0 && dir.y == 0.0 {
                cadpad_kernel::math::Vector2::X
            } else {
                let length = dir.length();
                cadpad_kernel::math::Vector2::new(-dir.y / length, dir.x / length)
            };
            base + normal * near_offset(&mut rng, scale)
        };
        let expected = match exact_orient2d(a, b, p) {
            1 => Side::Left,
            -1 => Side::Right,
            _ => Side::On,
        };
        assert_eq!(side_of_line(a, b, p), expected, "a={a:?} b={b:?} p={p:?}");
    }
    let a = Point2::new(0.0, 0.0);
    let b = Point2::new(1.0, 1.0);
    assert_eq!(side_of_line(a, b, a), Side::On);
    assert_eq!(side_of_line(a, b, Point2::new(0.0, 1.0)), Side::Left);
    assert_eq!(side_of_line(a, b, Point2::new(1.0, 0.0)), Side::Right);
}

fn reference_polygon_location(polygon: &[Point2], point: Point2) -> PointLocation {
    if polygon.len() < 3 {
        return PointLocation::Outside;
    }
    let mut winding = 0i32;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        if exact_orient2d(a, b, point) == 0
            && point.x >= a.x.min(b.x)
            && point.x <= a.x.max(b.x)
            && point.y >= a.y.min(b.y)
            && point.y <= a.y.max(b.y)
        {
            return PointLocation::OnBoundary;
        }
        if a.y <= point.y {
            if b.y > point.y && exact_orient2d(a, b, point) > 0 {
                winding += 1;
            }
        } else if b.y <= point.y && exact_orient2d(a, b, point) < 0 {
            winding -= 1;
        }
    }
    if winding != 0 {
        PointLocation::Inside
    } else {
        PointLocation::Outside
    }
}

#[test]
fn point_in_polygon_square_scales_and_near_boundary() {
    for scale in [1e-3, 1.0, 1e3, 1e6] {
        let origin = Point2::new(scale * 0.25, -scale * 0.375);
        let square = [
            origin,
            origin + cadpad_kernel::math::Vector2::new(scale, 0.0),
            origin + cadpad_kernel::math::Vector2::new(scale, scale),
            origin + cadpad_kernel::math::Vector2::new(0.0, scale),
        ];
        let center = origin + cadpad_kernel::math::Vector2::new(0.5 * scale, 0.5 * scale);
        assert_eq!(point_in_polygon(&square, center), PointLocation::Inside);
        for vertex in square {
            assert_eq!(point_in_polygon(&square, vertex), PointLocation::OnBoundary);
        }
        let edges = [
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, 0.0),
            origin + cadpad_kernel::math::Vector2::new(scale, 0.5 * scale),
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, scale),
            origin + cadpad_kernel::math::Vector2::new(0.0, 0.5 * scale),
        ];
        for edge_mid in edges {
            assert_eq!(point_in_polygon(&square, edge_mid), PointLocation::OnBoundary);
        }

        let delta = scale * 2.0f64.powi(-40);
        let inside_near = [
            origin + cadpad_kernel::math::Vector2::new(delta, 0.5 * scale),
            origin + cadpad_kernel::math::Vector2::new(scale - delta, 0.5 * scale),
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, delta),
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, scale - delta),
        ];
        for point in inside_near {
            assert_eq!(
                point_in_polygon(&square, point),
                PointLocation::Inside,
                "scale {scale:e} point {point:?}"
            );
        }
        let outside_near = [
            origin + cadpad_kernel::math::Vector2::new(-delta, 0.5 * scale),
            origin + cadpad_kernel::math::Vector2::new(scale + delta, 0.5 * scale),
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, -delta),
            origin + cadpad_kernel::math::Vector2::new(0.5 * scale, scale + delta),
        ];
        for point in outside_near {
            assert_eq!(
                point_in_polygon(&square, point),
                PointLocation::Outside,
                "scale {scale:e} point {point:?}"
            );
        }
    }
    assert_eq!(point_in_polygon(&[], Point2::ORIGIN), PointLocation::Outside);
    assert_eq!(
        point_in_polygon(&[Point2::ORIGIN, Point2::new(1.0, 0.0)], Point2::ORIGIN),
        PointLocation::Outside
    );
}

#[test]
fn point_in_polygon_matches_exact_reference_2k() {
    let mut rng = Rng::new(0xF3_0005);
    for _ in 0..2_000 {
        let scale = rng.scale();
        let vertex_count = 3 + (rng.next_u64() % 8) as usize;
        let center = rng.point2(scale);
        let mut polygon = Vec::with_capacity(vertex_count);
        for index in 0..vertex_count {
            let angle = std::f64::consts::TAU * index as f64 / vertex_count as f64
                + rng.range(-0.25, 0.25);
            let radius = scale * rng.range(0.2, 1.0);
            polygon.push(center + cadpad_kernel::math::Vector2::new(
                radius * angle.cos(),
                radius * angle.sin(),
            ));
        }
        assert_eq!(
            point_in_polygon(&polygon, center),
            PointLocation::Inside,
            "center of star polygon should be inside"
        );

        // Random points, points near radial edges, and polygon vertices.
        for trial in 0..8 {
            let point = if trial == 0 {
                polygon[(rng.next_u64() as usize) % polygon.len()]
            } else if trial <= 2 {
                let edge = (rng.next_u64() as usize) % polygon.len();
                let a = polygon[edge];
                let b = polygon[(edge + 1) % polygon.len()];
                let t = rng.unit();
                let base = a + (b - a) * t;
                let dir = b - a;
                let normal = if dir.x == 0.0 && dir.y == 0.0 {
                    cadpad_kernel::math::Vector2::X
                } else {
                    let length = dir.length();
                    cadpad_kernel::math::Vector2::new(-dir.y / length, dir.x / length)
                };
                base + normal * near_offset(&mut rng, scale)
            } else {
                rng.point2(scale * 1.5)
            };
            assert_eq!(
                point_in_polygon(&polygon, point),
                reference_polygon_location(&polygon, point),
                "polygon={polygon:?} point={point:?}"
            );
        }
    }
}
