use cadpad_kernel::math::{
    Aabb2, Aabb3, Axis2, Axis3, Direction2, Direction3, Point2, Point3, Quaternion,
    Transform2, Transform3, Vector2, Vector3,
};

const CASES: usize = 10_000;
const IDENTITY_TOL: f64 = 1e-12;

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

    fn signed(&mut self, scale: f64) -> f64 {
        (2.0 * self.unit() - 1.0) * scale
    }

    fn point2(&mut self, scale: f64) -> Point2 {
        Point2::new(self.signed(scale), self.signed(scale))
    }

    fn point3(&mut self, scale: f64) -> Point3 {
        Point3::new(self.signed(scale), self.signed(scale), self.signed(scale))
    }

    fn vector2(&mut self, scale: f64) -> Vector2 {
        Vector2::new(self.signed(scale), self.signed(scale))
    }

    fn vector3(&mut self, scale: f64) -> Vector3 {
        Vector3::new(self.signed(scale), self.signed(scale), self.signed(scale))
    }

    fn direction3(&mut self) -> Direction3 {
        for _ in 0..16 {
            let v = self.vector3(1.0);
            if let Some(dir) = Direction3::new(v) {
                return dir;
            }
        }
        Direction3::Z
    }

    fn direction2(&mut self) -> Direction2 {
        for _ in 0..16 {
            let v = self.vector2(1.0);
            if let Some(dir) = Direction2::new(v) {
                return dir;
            }
        }
        Direction2::Y
    }

    fn transform3(&mut self) -> Transform3 {
        let axis = self.direction3();
        let angle = self.signed(std::f64::consts::PI);
        let translation = self.vector3(100.0);
        Transform3::from_translation_rotation(
            translation,
            Quaternion::from_axis_angle(axis, angle),
        )
    }

    fn transform2(&mut self) -> Transform2 {
        let angle = self.signed(std::f64::consts::PI);
        let translation = self.vector2(1_000.0);
        Transform2::from_rotation_translation(angle, translation)
    }

    fn aabb3(&mut self) -> Aabb3 {
        let low = self.point3(1_000.0);
        let extent = Vector3::new(
            if self.unit() < 0.1 { 0.0 } else { self.unit() * 2_000.0 },
            if self.unit() < 0.1 { 0.0 } else { self.unit() * 2_000.0 },
            if self.unit() < 0.1 { 0.0 } else { self.unit() * 2_000.0 },
        );
        Aabb3::from_min_max(low, low + extent).expect("ordered bounds")
    }

    fn aabb2(&mut self) -> Aabb2 {
        let low = self.point2(1_000.0);
        let extent = Vector2::new(
            if self.unit() < 0.1 { 0.0 } else { self.unit() * 2_000.0 },
            if self.unit() < 0.1 { 0.0 } else { self.unit() * 2_000.0 },
        );
        Aabb2::from_min_max(low, low + extent).expect("ordered bounds")
    }
}

fn matrix_max_diff4(a: [[f64; 4]; 4], b: [[f64; 4]; 4]) -> f64 {
    let mut max_diff = 0.0f64;
    for row in 0..4 {
        for col in 0..4 {
            max_diff = max_diff.max((a[row][col] - b[row][col]).abs());
        }
    }
    max_diff
}

fn matrix_max_diff3(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> f64 {
    let mut max_diff = 0.0f64;
    for row in 0..3 {
        for col in 0..3 {
            max_diff = max_diff.max((a[row][col] - b[row][col]).abs());
        }
    }
    max_diff
}

fn identity4() -> [[f64; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn identity3() -> [[f64; 3]; 3] {
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
}

#[test]
fn transform3_compose_inverse_is_identity_10k() {
    let mut rng = Rng::new(0x51F1_0001);
    let mut max_entry_error = 0.0f64;
    let mut max_point_error = 0.0f64;
    for _ in 0..CASES {
        let transform = rng.transform3();
        let inverse = transform.inverse();

        let forward_inverse = transform.compose(inverse).to_matrix();
        let inverse_forward = inverse.compose(transform).to_matrix();
        let diff = matrix_max_diff4(forward_inverse, identity4())
            .max(matrix_max_diff4(inverse_forward, identity4()));
        assert!(
            diff <= IDENTITY_TOL,
            "composed transform deviated from identity by {diff:e}"
        );
        max_entry_error = max_entry_error.max(diff);

        let point = rng.point3(100.0);
        let round_trip = transform.transform_point(inverse.transform_point(point));
        let error = round_trip.distance(point);
        assert!(
            error <= IDENTITY_TOL,
            "transform round-trip point error {error:e}"
        );
        max_point_error = max_point_error.max(error);

        let vector = rng.vector3(100.0);
        let vector_round_trip = transform.transform_vector(inverse.transform_vector(vector));
        let vector_error = (vector_round_trip - vector).length();
        assert!(
            vector_error <= IDENTITY_TOL,
            "transform round-trip vector error {vector_error:e}"
        );
    }
    assert!(max_entry_error <= IDENTITY_TOL);
    assert!(max_point_error <= IDENTITY_TOL);
}

#[test]
fn transform2_compose_inverse_is_identity_10k() {
    let mut rng = Rng::new(0x51F1_0002);
    for _ in 0..CASES {
        let transform = rng.transform2();
        let inverse = transform.inverse();
        let composed = transform.compose(inverse).to_matrix();
        let diff = matrix_max_diff3(composed, identity3());
        assert!(diff <= IDENTITY_TOL, "2D identity error {diff:e}");
        let composed_reverse = inverse.compose(transform).to_matrix();
        let reverse_diff = matrix_max_diff3(composed_reverse, identity3());
        assert!(reverse_diff <= IDENTITY_TOL, "2D reverse identity error {reverse_diff:e}");
    }
}

#[test]
fn transformed_aabb3_contains_every_transformed_corner_10k() {
    let mut rng = Rng::new(0x51F1_0003);
    for _ in 0..CASES {
        let transform = rng.transform3();
        let aabb = rng.aabb3();
        let transformed = aabb.transformed(transform);
        let corners = aabb.corners().expect("non-empty box");
        assert!(transformed.contains_aabb(transformed));
        for corner in corners {
            let moved = transform.transform_point(corner);
            assert!(
                transformed.contains_point(moved),
                "transformed box missed corner {corner:?} moved to {moved:?}"
            );
        }
        let corners_after = transformed.corners().expect("non-empty transformed box");
        assert_eq!(corners_after.len(), 8);
        for corner in corners_after {
            assert!(transformed.contains_point(corner));
        }
    }
}

#[test]
fn transformed_aabb2_contains_every_transformed_corner_10k() {
    let mut rng = Rng::new(0x51F1_0004);
    for _ in 0..CASES {
        let transform = rng.transform2();
        let aabb = rng.aabb2();
        let transformed = aabb.transformed(transform);
        for corner in aabb.corners().expect("non-empty box") {
            let moved = transform.transform_point(corner);
            assert!(transformed.contains_point(moved));
        }
    }
}

#[test]
fn direction_normalization_10k() {
    let mut rng = Rng::new(0x51F1_0005);
    assert!(Direction3::new(Vector3::ZERO).is_none());
    assert!(Direction2::new(Vector2::ZERO).is_none());
    assert!(Direction3::new(Vector3::new(f64::NAN, 0.0, 1.0)).is_none());
    assert!(Direction2::new(Vector2::new(f64::INFINITY, 0.0)).is_none());

    for _ in 0..CASES {
        let raw = rng.vector3(1_000.0);
        if raw.length() == 0.0 {
            continue;
        }
        let dir = Direction3::new(raw).expect("nonzero vector");
        assert!((dir.as_vector().length() - 1.0).abs() <= IDENTITY_TOL);
        assert!((dir.dot(dir) - 1.0).abs() <= IDENTITY_TOL);

        let raw2 = rng.vector2(1_000.0);
        if raw2.length() == 0.0 {
            continue;
        }
        let dir2 = Direction2::new(raw2).expect("nonzero vector");
        assert!((dir2.as_vector().length() - 1.0).abs() <= IDENTITY_TOL);
    }
}

#[test]
fn axis_projection_and_quaternion_rotation_10k() {
    let mut rng = Rng::new(0x51F1_0006);
    for _ in 0..CASES {
        let origin = rng.point3(500.0);
        let direction = rng.direction3();
        let axis = Axis3::new(origin, direction);
        let point = rng.point3(2_000.0);
        let projected = axis.project_point(point);
        let offset = projected - origin;
        let residual = projected - point;
        let perpendicular = residual.length();
        assert!(
            residual.dot(direction.as_vector()).abs() <= 1e-9,
            "origin={origin:?} direction={:?} point={point:?} projected={projected:?} residual={residual:?}",
            direction.as_vector()
        );
        assert!(offset.cross(direction.as_vector()).length() <= 1e-9);
        let expected_distance = direction.as_vector().cross(point - origin).length();
        assert!((axis.distance_to_point(point) - expected_distance).abs() <= 1e-9);
        assert!((perpendicular - expected_distance).abs() <= 1e-9);
        assert!(offset.dot(direction.as_vector()).is_finite());

        let axis2 = Axis2::new(rng.point2(500.0), rng.direction2());
        let point2 = rng.point2(2_000.0);
        let projected2 = axis2.project_point(point2);
        let expected2 = (point2 - axis2.origin)
            .cross(axis2.direction.as_vector())
            .abs();
        assert!((axis2.distance_to_point(point2) - expected2).abs() <= 1e-9);
        assert!((projected2 - axis2.origin)
            .cross(axis2.direction.as_vector())
            .abs()
            <= 1e-9);

        let axis_dir = rng.direction3();
        let angle = rng.signed(std::f64::consts::PI);
        let q = Quaternion::from_axis_angle(axis_dir, angle);
        let v = rng.vector3(100.0);
        let rotated = q.rotate_vector(v);
        assert!((rotated.length() - v.length()).abs() <= 1e-10);

        let matrix = q.to_rotation_matrix();
        let from_matrix = Vector3::new(
            matrix[0][0] * v.x + matrix[0][1] * v.y + matrix[0][2] * v.z,
            matrix[1][0] * v.x + matrix[1][1] * v.y + matrix[1][2] * v.z,
            matrix[2][0] * v.x + matrix[2][1] * v.y + matrix[2][2] * v.z,
        );
        assert!((from_matrix - rotated).length() <= 1e-12);

        let axis_point = origin + axis_dir.as_vector() * rng.signed(500.0);
        let spin = Transform3::around_axis(origin, axis_dir, angle);
        let fixed = spin.transform_point(axis_point);
        assert!(fixed.distance(axis_point) <= 1e-10);
    }
}

#[test]
fn aabb_union_and_contains_properties_10k() {
    let mut rng = Rng::new(0x51F1_0007);
    assert!(Aabb3::empty().is_empty());
    assert!(Aabb3::empty().corners().is_none());
    assert!(!Aabb3::empty().contains_point(Point3::ORIGIN));
    assert!(Aabb3::empty().union(Aabb3::empty()).is_empty());
    assert!(Aabb2::empty().is_empty());

    for _ in 0..CASES {
        let a = rng.aabb3();
        let b = rng.aabb3();
        let union = a.union(b);
        assert!(union.contains_aabb(a));
        assert!(union.contains_aabb(b));
        for corner in a.corners().expect("a non-empty") {
            assert!(union.contains_point(corner));
        }
        for corner in b.corners().expect("b non-empty") {
            assert!(union.contains_point(corner));
        }
        assert!(Aabb3::from_points(a.corners().expect("corners").into_iter()).contains_aabb(a));
        assert!(!a.contains_point(Point3::new(a.max.x + 1.0, a.max.y, a.max.z)));

        let a2 = rng.aabb2();
        let b2 = rng.aabb2();
        let union2 = a2.union(b2);
        assert!(union2.contains_aabb(a2));
        assert!(union2.contains_aabb(b2));
        for corner in a2.corners().expect("a2 non-empty") {
            assert!(union2.contains_point(corner));
        }
    }
}
