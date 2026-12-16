//! Circularly patterned rectangular blades unioned with a coaxial hub and an
//! optional coaxial through bore. The exact union cross-section is expressed
//! as a closed profile (hub arcs plus the blade portions outside the hub, with
//! the bore as an inner loop) and meshed by the shared extrusion tessellator.
use crate::geometry::{Bounds, MassProperties, Mat3, TOL_MM, sha256_hex_str};
use crate::primitives::{Axis, CylinderShape, EdgeInfo, FaceInfo, HoleSpec};
use crate::profile::{EdgeGeometry3D, ExtrudeShape, Profile, ProfileLoop, ProfileSegment};
use crate::WorkerError;
use serde_json::json;
use std::f64::consts::TAU;

#[derive(Clone, Debug)]
pub struct BladeRect {
    pub inner: f64,
    pub outer: f64,
    pub width: f64,
}

#[derive(Clone, Debug)]
pub struct CircularBladesShape {
    pub seed: ExtrudeShape,
    pub count: usize,
    pub blade: BladeRect,
    pub pattern_feature_id: String,
}

impl CircularBladesShape {
    pub fn new(
        seed: ExtrudeShape,
        count: usize,
        pattern_feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if !(2..=64).contains(&count) {
            return Err(WorkerError::invalid_parameter(
                "count",
                format!(
                    "Feature `{pattern_feature_id}` circular pattern count must be an integer from 2 to 64"
                ),
            )
            .feature(pattern_feature_id));
        }
        if seed.axis != Axis::Z {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{pattern_feature_id}` circular pattern requires an axis-z rectangular blade extrusion"
                ),
            )
            .feature(pattern_feature_id));
        }
        if seed.at[0].abs() > TOL_MM || seed.at[1].abs() > TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{pattern_feature_id}` circular pattern requires blade geometry centred on the pattern axis"
                ),
            )
            .feature(pattern_feature_id));
        }
        let blade = extract_blade_rectangle(&seed, pattern_feature_id)?;
        Ok(Self {
            seed,
            count,
            blade,
            pattern_feature_id: pattern_feature_id.to_owned(),
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.seed.feature_id
    }

    pub fn fingerprint(&self) -> String {
        let canonical = json!({
            "kind": "circular_blades",
            "seed": self.seed.fingerprint(),
            "count": self.count,
            "blade": {
                "inner": self.blade.inner,
                "outer": self.blade.outer,
                "width": self.blade.width,
            },
        });
        sha256_hex_str(&canonical.to_string())
    }
}

#[derive(Clone, Debug)]
pub struct RotorShape {
    pub extrude: ExtrudeShape,
    pub hub: CylinderShape,
    pub bore: Option<HoleSpec>,
    pub blade_count: usize,
    pub blade_inner: f64,
    pub blade_outer: f64,
    pub blade_width: f64,
    pub blade_feature_id: String,
    pub pattern_feature_id: String,
}

impl RotorShape {
    pub fn from_blades_and_hub(
        blades: &CircularBladesShape,
        hub: CylinderShape,
        feature_id: &str,
    ) -> Result<Self, WorkerError> {
        if hub.axis != Axis::Z {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` hub must be a z-axis cylinder to union with circular blades"
                ),
            )
            .feature(feature_id));
        }
        if hub.base[0].abs() > TOL_MM || hub.base[1].abs() > TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` hub must be coaxial with the circular pattern axis at the origin"
                ),
            )
            .feature(feature_id));
        }
        let seed = &blades.seed;
        let blade_z0 = seed.at[2] + seed.start_offset;
        let blade_z1 = blade_z0 + seed.height;
        let hub_z1 = hub.base[2] + hub.height;
        if (hub.base[2] - blade_z0).abs() > TOL_MM
            || (hub_z1 - blade_z1).abs() > TOL_MM
        {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` hub and circularly patterned blades must share the same z extent"
                ),
            )
            .feature(feature_id));
        }
        let radius = hub.radius;
        let half_width = blades.blade.width * 0.5;
        if half_width >= radius {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` blade width must be smaller than the hub diameter"
                ),
            )
            .feature(feature_id));
        }
        let x_cross = (radius * radius - half_width * half_width).max(0.0).sqrt();
        if blades.blade.inner > x_cross + TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` blade rectangle must reach inside the hub circle"
                ),
            )
            .feature(feature_id));
        }
        if blades.blade.outer <= x_cross + TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` blade rectangle must extend outside the hub circle"
                ),
            )
            .feature(feature_id));
        }
        let alpha = (half_width / radius).asin();
        if blades.count as f64 * alpha >= std::f64::consts::PI - 1.0e-9 {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` circular pattern blades overlap around the hub"
                ),
            )
            .feature(feature_id));
        }
        let profile = build_profile(
            blades.count,
            radius,
            blades.blade.width,
            blades.blade.outer,
            None,
        );
        let extrude = ExtrudeShape::new(
            profile,
            [0.0, 0.0, hub.base[2]],
            Axis::Z,
            hub.height,
            false,
            &hub.feature_id,
        );
        Ok(Self {
            extrude,
            hub,
            bore: None,
            blade_count: blades.count,
            blade_inner: blades.blade.inner,
            blade_outer: blades.blade.outer,
            blade_width: blades.blade.width,
            blade_feature_id: seed.feature_id.clone(),
            pattern_feature_id: blades.pattern_feature_id.clone(),
        })
    }

    pub fn with_bore(&self, hole: HoleSpec, feature_id: &str) -> Result<Self, WorkerError> {
        if self.bore.is_some() {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` adds a second bore; the candidate kernel supports one coaxial rotor bore"
                ),
            )
            .feature(feature_id));
        }
        if hole.axis != Axis::Z {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` rotor bore must be a z-axis through hole"
                ),
            )
            .feature(feature_id));
        }
        if hole.at[0].abs() > TOL_MM || hole.at[1].abs() > TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` rotor bore must be coaxial with the hub and pattern axis"
                ),
            )
            .feature(feature_id));
        }
        if hole.radius >= self.hub.radius - TOL_MM {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` rotor bore must lie inside the hub"
                ),
            )
            .feature(feature_id));
        }
        let profile = build_profile(
            self.blade_count,
            self.hub.radius,
            self.blade_width,
            self.blade_outer,
            Some(hole.radius),
        );
        let extrude = ExtrudeShape::new(
            profile,
            [0.0, 0.0, self.hub.base[2]],
            Axis::Z,
            self.hub.height,
            false,
            &self.hub.feature_id,
        );
        Ok(Self {
            extrude,
            hub: self.hub.clone(),
            bore: Some(hole),
            blade_count: self.blade_count,
            blade_inner: self.blade_inner,
            blade_outer: self.blade_outer,
            blade_width: self.blade_width,
            blade_feature_id: self.blade_feature_id.clone(),
            pattern_feature_id: self.pattern_feature_id.clone(),
        })
    }

    pub fn feature_id(&self) -> &str {
        &self.hub.feature_id
    }

    pub fn fingerprint(&self) -> String {
        let bore = self.bore.as_ref().map(|hole| {
            json!({
                "axis": hole.axis.as_str(),
                "at": hole.at,
                "radius": hole.radius,
                "through": hole.through,
            })
        });
        let canonical = json!({
            "kind": "rotor",
            "hub": {
                "base": self.hub.base,
                "radius": self.hub.radius,
                "height": self.hub.height,
                "axis": self.hub.axis.as_str(),
            },
            "blade_count": self.blade_count,
            "blade": {
                "inner": self.blade_inner,
                "outer": self.blade_outer,
                "width": self.blade_width,
            },
            "bore": bore,
        });
        sha256_hex_str(&canonical.to_string())
    }

    pub fn volume(&self) -> f64 {
        self.extrude.volume()
    }

    pub fn area(&self) -> f64 {
        self.extrude.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.extrude.mass_properties()
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.extrude.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.extrude.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.extrude.edge_geometries().len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.extrude.face_info(index)
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.extrude.edge_info(index)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.face_rotated_bounds(index, rotation)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.extrude.edge_rotated_bounds(index, rotation)
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Arc { center, radius, .. } => {
                Some((*center, *radius, self.extrude.axis))
            }
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.extrude.edge_geometries().get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.extrude.edge_geometries().get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.extrude.supports_local(direction)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        let hub = self.hub.feature_id.clone();
        let mut roles = Vec::new();
        let mut blade_faces = Vec::new();
        for blade in 0..self.blade_count {
            let base = 2 + 4 * blade;
            blade_faces.extend([base, base + 1, base + 2]);
            let hub_arc = base + 3;
            roles.push((format!("{hub}/side"), hub_arc));
        }
        for face in blade_faces {
            roles.push((format!("{}/side", self.blade_feature_id), face));
            roles.push((format!("{}/side", self.pattern_feature_id), face));
        }
        roles.push((format!("{}/bottom", hub), 0));
        roles.push((format!("{}/top", hub), 1));
        roles.push((format!("{hub}/start"), 0));
        roles.push((format!("{hub}/end"), 1));
        roles.push((format!("{}/start", self.blade_feature_id), 0));
        roles.push((format!("{}/end", self.blade_feature_id), 1));
        roles.push((format!("{}/start", self.pattern_feature_id), 0));
        roles.push((format!("{}/end", self.pattern_feature_id), 1));
        roles.push(("bottom".to_owned(), 0));
        roles.push(("top".to_owned(), 1));
        if let Some(bore) = &self.bore {
            let wall = 2 + 4 * self.blade_count;
            roles.push((format!("{}/wall", bore.feature_id), wall));
            roles.push((format!("{}/bottom", bore.feature_id), 0));
            roles.push((format!("{}/top", bore.feature_id), 1));
        }
        roles
    }
}

impl CircularBladesShape {
    pub fn volume(&self) -> f64 {
        self.seed.volume()
    }

    pub fn area(&self) -> f64 {
        self.seed.area()
    }

    pub fn mass_properties(&self) -> MassProperties {
        self.seed.mass_properties()
    }

    pub fn rotated_bounds(&self, rotation: Mat3) -> Bounds {
        self.seed.rotated_bounds(rotation)
    }

    pub fn face_count(&self) -> usize {
        self.seed.face_count()
    }

    pub fn edge_count(&self) -> usize {
        self.seed.edge_geometries().len()
    }

    pub fn face_info(&self, index: usize) -> FaceInfo {
        self.seed.face_info(index)
    }

    pub fn edge_info(&self, index: usize) -> EdgeInfo {
        self.seed.edge_info(index)
    }

    pub fn face_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.seed.face_rotated_bounds(index, rotation)
    }

    pub fn edge_rotated_bounds(&self, index: usize, rotation: Mat3) -> Bounds {
        self.seed.edge_rotated_bounds(index, rotation)
    }

    pub fn edge_circle(&self, index: usize) -> Option<([f64; 3], f64, Axis)> {
        match self.seed.edge_geometries().get(index)? {
            EdgeGeometry3D::Arc { center, radius, .. } => {
                Some((*center, *radius, self.seed.axis))
            }
            EdgeGeometry3D::Line { .. } => None,
        }
    }

    pub fn edge_line(&self, index: usize) -> Option<([f64; 3], [f64; 3])> {
        match self.seed.edge_geometries().get(index)? {
            EdgeGeometry3D::Line { start, end } => Some((*start, *end)),
            EdgeGeometry3D::Arc { .. } => None,
        }
    }

    pub fn edge_geometry(&self, index: usize) -> Option<EdgeGeometry3D> {
        self.seed.edge_geometries().get(index).cloned()
    }

    pub fn support_local(&self, direction: [f64; 3]) -> [f64; 3] {
        self.seed.supports_local(direction)
    }

    pub fn feature_roles(&self) -> Vec<(String, usize)> {
        self.seed.feature_roles()
    }
}

fn extract_blade_rectangle(
    seed: &ExtrudeShape,
    feature_id: &str,
) -> Result<BladeRect, WorkerError> {
    if !seed.profile.holes.is_empty() || seed.profile.outer.segments.len() != 4 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular pattern requires a single rectangular blade profile"
            ),
        )
        .feature(feature_id));
    }
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for segment in &seed.profile.outer.segments {
        let ProfileSegment::Line { start, end } = segment else {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` circular pattern requires a straight-edged rectangular blade profile"
                ),
            )
            .feature(feature_id));
        };
        let dx = (end[0] - start[0]).abs();
        let dy = (end[1] - start[1]).abs();
        if dx > 1.0e-9 && dy > 1.0e-9 {
            return Err(WorkerError::new(
                "UNSUPPORTED_OPERATION",
                format!(
                    "Feature `{feature_id}` circular pattern requires an axis-aligned rectangular blade profile"
                ),
            )
            .feature(feature_id));
        }
        for point in [start, end] {
            for axis in 0..2 {
                min[axis] = min[axis].min(point[axis]);
                max[axis] = max[axis].max(point[axis]);
            }
        }
    }
    if (min[1] + max[1]).abs() > 1.0e-9 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular pattern requires blade rectangles centred on the radial axis"
            ),
        )
        .feature(feature_id));
    }
    if min[0] < -1.0e-9 {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular pattern requires blade rectangles to lie on the positive radial side"
            ),
        )
        .feature(feature_id));
    }
    let width = max[1] - min[1];
    if !(width > 0.0) || !(max[0] > min[0]) {
        return Err(WorkerError::new(
            "UNSUPPORTED_OPERATION",
            format!(
                "Feature `{feature_id}` circular pattern requires a positive blade rectangle"
            ),
        )
        .feature(feature_id));
    }
    Ok(BladeRect {
        inner: min[0].max(0.0),
        outer: max[0],
        width,
    })
}

fn build_profile(
    blade_count: usize,
    hub_radius: f64,
    blade_width: f64,
    blade_outer: f64,
    bore_radius: Option<f64>,
) -> Profile {
    let step = TAU / blade_count as f64;
    let half = blade_width * 0.5;
    let alpha = (half / hub_radius).clamp(-1.0, 1.0).asin();
    let polar = |radius: f64, angle: f64| {
        let (sin, cos) = angle.sin_cos();
        [radius * cos, radius * sin]
    };
    let mut lows = Vec::with_capacity(blade_count);
    let mut highs = Vec::with_capacity(blade_count);
    for blade in 0..blade_count {
        let theta = blade as f64 * step;
        lows.push(polar(hub_radius, theta - alpha));
        highs.push(polar(hub_radius, theta + alpha));
    }
    let mut segments = Vec::with_capacity(blade_count * 4);
    for blade in 0..blade_count {
        let theta = blade as f64 * step;
        let (sin, cos) = theta.sin_cos();
        let rotate = |point: [f64; 2]| {
            [
                cos * point[0] - sin * point[1],
                sin * point[0] + cos * point[1],
            ]
        };
        let low = lows[blade];
        let high = highs[blade];
        let tip_low = rotate([blade_outer, -half]);
        let tip_high = rotate([blade_outer, half]);
        segments.push(ProfileSegment::Line {
            start: low,
            end: tip_low,
        });
        segments.push(ProfileSegment::Line {
            start: tip_low,
            end: tip_high,
        });
        segments.push(ProfileSegment::Line {
            start: tip_high,
            end: high,
        });
        segments.push(ProfileSegment::Arc {
            center: [0.0, 0.0],
            radius: hub_radius,
            start_angle: theta + alpha,
            sweep: step - 2.0 * alpha,
            start: high,
            end: lows[(blade + 1) % blade_count],
        });
    }
    let mut holes = Vec::new();
    if let Some(radius) = bore_radius {
        let start = [radius, 0.0];
        holes.push(ProfileLoop {
            segments: vec![ProfileSegment::Arc {
                center: [0.0, 0.0],
                radius,
                start_angle: 0.0,
                sweep: -TAU,
                start,
                end: start,
            }],
        });
    }
    Profile {
        outer: ProfileLoop { segments },
        holes,
    }
}
