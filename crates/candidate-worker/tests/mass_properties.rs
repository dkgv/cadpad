//! Q1 analytic mass properties: closed-form volume, area, centroid and
//! centroidal inertia for box, cylinder, sphere and truncated cone.
use cadpad_candidate_worker::geometry::{
    Axis, BoxShape, ConeShape, CylinderShape, Mat3, Shape, SphereShape, box_mass_properties,
    cone_mass_properties, cylinder_mass_properties, sphere_mass_properties,
};
use std::f64::consts::PI;

fn assert_close(actual: f64, expected: f64, label: &str) {
    let scale = expected.abs().max(1.0);
    assert!(
        (actual - expected).abs() <= 1.0e-6 * scale,
        "{label}: actual {actual} expected {expected} relative error {}",
        (actual - expected).abs() / scale
    );
}

fn assert_vec_close(actual: [f64; 3], expected: [f64; 3], label: &str) {
    for index in 0..3 {
        assert_close(actual[index], expected[index], &format!("{label}[{index}]"));
    }
}

fn assert_inertia_close(actual: [[f64; 3]; 3], expected: [[f64; 3]; 3], label: &str) {
    for row in 0..3 {
        for col in 0..3 {
            assert_close(
                actual[row][col],
                expected[row][col],
                &format!("{label}[{row}][{col}]"),
            );
        }
    }
}

#[test]
fn box_mass_properties_match_closed_forms() {
    let min = [1.0, 2.0, 3.0];
    let max = [5.0, 8.0, 13.0];
    let (dx, dy, dz) = (4.0, 6.0, 10.0);
    let mut expected = box_mass_properties(min, max);
    expected.volume = dx * dy * dz;
    expected.area = 2.0 * (dx * dy + dx * dz + dy * dz);
    expected.centroid = [3.0, 5.0, 8.0];
    expected.inertia = [
        [expected.volume * (dy * dy + dz * dz) / 12.0, 0.0, 0.0],
        [0.0, expected.volume * (dx * dx + dz * dz) / 12.0, 0.0],
        [0.0, 0.0, expected.volume * (dx * dx + dy * dy) / 12.0],
    ];
    let shape = BoxShape {
        min,
        max,
        feature_id: "feat:box".to_owned(),
    };
    let properties = shape.mass_properties();
    assert_close(properties.volume, expected.volume, "box volume");
    assert_close(properties.area, expected.area, "box area");
    assert_vec_close(properties.centroid, expected.centroid, "box centroid");
    assert_inertia_close(properties.inertia, expected.inertia, "box inertia");
    assert_close(240.0, expected.volume, "box known volume");
    assert_close(248.0, expected.area, "box known area");
}

#[test]
fn cylinder_mass_properties_match_closed_forms() {
    let radius = 5.0;
    let height = 12.0;
    let base = [1.0, -2.0, 3.0];
    let volume = PI * radius * radius * height;
    let area = 2.0 * PI * radius * height + 2.0 * PI * radius * radius;
    let transverse = volume * (radius * radius / 4.0 + height * height / 12.0);
    let axial = volume * radius * radius / 2.0;

    let shape = CylinderShape::new(base, radius, height, Axis::Z, "feat:cyl");
    let properties = shape.mass_properties();
    assert_close(properties.volume, volume, "cylinder volume");
    assert_close(properties.area, area, "cylinder area");
    assert_vec_close(
        properties.centroid,
        [base[0], base[1], base[2] + height / 2.0],
        "cylinder centroid",
    );
    assert_inertia_close(
        properties.inertia,
        [
            [transverse, 0.0, 0.0],
            [0.0, transverse, 0.0],
            [0.0, 0.0, axial],
        ],
        "cylinder inertia z",
    );

    let along_x = CylinderShape::new(base, radius, height, Axis::X, "feat:cylx");
    assert_inertia_close(
        along_x.mass_properties().inertia,
        [
            [axial, 0.0, 0.0],
            [0.0, transverse, 0.0],
            [0.0, 0.0, transverse],
        ],
        "cylinder inertia x",
    );
    let along_neg_y = CylinderShape::new(base, radius, height, Axis::NegY, "feat:cyln");
    assert_inertia_close(
        along_neg_y.mass_properties().inertia,
        [
            [transverse, 0.0, 0.0],
            [0.0, axial, 0.0],
            [0.0, 0.0, transverse],
        ],
        "cylinder inertia -y",
    );
    assert_vec_close(
        along_neg_y.mass_properties().centroid,
        [base[0], base[1] - height / 2.0, base[2]],
        "cylinder centroid -y",
    );
}

#[test]
fn sphere_mass_properties_match_closed_forms() {
    let center = [2.0, -3.0, 5.0];
    let radius: f64 = 4.0;
    let volume = 4.0 * PI * radius.powi(3) / 3.0;
    let area = 4.0 * PI * radius * radius;
    let moment = volume * radius * radius * 2.0 / 5.0;
    let shape = SphereShape::new(center, radius, "feat:sphere");
    let properties = shape.mass_properties();
    assert_close(properties.volume, volume, "sphere volume");
    assert_close(properties.area, area, "sphere area");
    assert_vec_close(properties.centroid, center, "sphere centroid");
    assert_inertia_close(
        properties.inertia,
        [[moment, 0.0, 0.0], [0.0, moment, 0.0], [0.0, 0.0, moment]],
        "sphere inertia",
    );
}

fn frustum_quadrature(r0: f64, r1: f64, steps: usize) -> ([f64; 4], f64, f64) {
    // Simpson integration in t over [0, 1] returns (integral r^2,
    // integral t r^2, integral t^2 r^2, integral r^4).
    let delta = r1 - r0;
    let f = |t: f64| {
        let r = r0 + delta * t;
        [r * r, t * r * r, t * t * r * r, r * r * r * r]
    };
    let n = steps as f64;
    let mut acc = [0.0; 4];
    for index in 0..=steps {
        let t = index as f64 / n;
        let weight = if index == 0 || index == steps {
            1.0
        } else if index % 2 == 0 {
            2.0
        } else {
            4.0
        };
        let values = f(t);
        for component in 0..4 {
            acc[component] += weight * values[component];
        }
    }
    for value in &mut acc {
        *value /= 3.0 * n;
    }
    let centroid_t = acc[1] / acc[0];
    (acc, centroid_t, acc[0])
}

#[test]
fn truncated_cone_mass_properties_match_closed_forms() {
    let r0: f64 = 5.0;
    let r1: f64 = 2.0;
    let height: f64 = 9.0;
    let base = [1.0, 2.0, 3.0];
    let sum_r2 = r0 * r0 + r0 * r1 + r1 * r1;
    let slant = (height * height + (r1 - r0).powi(2)).sqrt();
    let volume = PI * height * sum_r2 / 3.0;
    let area = PI * (r0 + r1) * slant + PI * r0 * r0 + PI * r1 * r1;
    let centroid_z = height * (r0 * r0 + 2.0 * r0 * r1 + 3.0 * r1 * r1) / (4.0 * sum_r2);

    let shape = ConeShape::new(base, r0, r1, height, Axis::Z, "feat:cone");
    let properties = shape.mass_properties();
    assert_close(properties.volume, volume, "cone volume");
    assert_close(properties.area, area, "cone area");
    assert_vec_close(
        properties.centroid,
        [1.0, 2.0, 3.0 + centroid_z],
        "cone centroid",
    );

    let (integrals, centroid_t, i2) = frustum_quadrature(r0, r1, 2000);
    assert_close(centroid_z / height, centroid_t, "cone centroid t");
    let axial = PI * height / 2.0 * integrals[3];
    let transverse = axial / 2.0
        + PI * height.powi(3)
            * (integrals[2] - 2.0 * centroid_t * integrals[1] + centroid_t * centroid_t * i2);
    assert_inertia_close(
        properties.inertia,
        [
            [transverse, 0.0, 0.0],
            [0.0, transverse, 0.0],
            [0.0, 0.0, axial],
        ],
        "cone inertia z",
    );

    // Classic solid-cone closed forms (apex at top, r1 = 0).
    let cone = ConeShape::new([0.0, 0.0, 0.0], r0, 0.0, height, Axis::Z, "feat:pointcone");
    let cone_props = cone.mass_properties();
    let cone_volume = PI * r0 * r0 * height / 3.0;
    assert_close(cone_props.volume, cone_volume, "point cone volume");
    assert_close(
        cone_props.area,
        PI * r0 * (height * height + r0 * r0).sqrt() + PI * r0 * r0,
        "point cone area",
    );
    assert_vec_close(
        cone_props.centroid,
        [0.0, 0.0, height / 4.0],
        "point cone centroid",
    );
    let axial_cone = cone_volume * 3.0 * r0 * r0 / 10.0;
    let transverse_cone = cone_volume * (3.0 * r0 * r0 / 20.0 + 3.0 * height * height / 80.0);
    assert_inertia_close(
        cone_props.inertia,
        [
            [transverse_cone, 0.0, 0.0],
            [0.0, transverse_cone, 0.0],
            [0.0, 0.0, axial_cone],
        ],
        "point cone inertia",
    );
}

#[test]
fn helper_functions_and_rotation_transform_mass_properties() {
    let cylinder = cylinder_mass_properties([0.0, 0.0, 0.0], 2.0, 8.0, Axis::Z);
    let cone = cone_mass_properties([0.0, 0.0, 0.0], 2.0, 2.0, 8.0, Axis::Z);
    assert_close(
        cylinder.volume,
        cone.volume,
        "frustum equals cylinder volume",
    );
    assert_close(cylinder.area, cone.area, "frustum equals cylinder area");
    assert_inertia_close(
        cylinder.inertia,
        cone.inertia,
        "frustum equals cylinder inertia",
    );

    let sphere = sphere_mass_properties([10.0, 0.0, 0.0], 3.0);
    assert_close(sphere.volume, 36.0 * PI, "helper sphere volume");
    assert_close(sphere.area, 36.0 * PI, "helper sphere area");

    // Rotate a transverse cylinder by 90 degrees about z: the symmetry axis
    // moves from +z to -y and the centroid rotates with it.
    let shape = Shape::Cylinder(CylinderShape::new(
        [1.0, 0.0, 0.0],
        2.0,
        4.0,
        Axis::Z,
        "feat:rot",
    ));
    let rotation = Mat3::from_euler_degrees([0.0, 0.0, 90.0]);
    let rotated = shape.mass_properties(rotation);
    assert_vec_close(rotated.centroid, [0.0, 1.0, 2.0], "rotated centroid");
    let local = shape.local_mass_properties();
    // Volume and trace of the inertia tensor are rotation invariants.
    assert_close(rotated.volume, local.volume, "rotated volume");
    assert_close(
        rotated.inertia[0][0] + rotated.inertia[1][1] + rotated.inertia[2][2],
        local.inertia[0][0] + local.inertia[1][1] + local.inertia[2][2],
        "rotated inertia trace",
    );
    assert_close(
        rotated.inertia[2][2],
        local.inertia[2][2],
        "rotated axial inertia",
    );
    assert_close(
        rotated.inertia[0][0],
        local.inertia[0][0],
        "rotated x inertia",
    );
}
