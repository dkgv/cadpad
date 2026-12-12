//! Posing one instance from its partners.
//!
//! All partners are merged (their meshes and features moved to their world
//! poses) into one fixed model, and the instance's stored mates are solved
//! against it together. One partner is simply the case of a merge of one.
use super::geometry::PartGeometry;
use super::types::MateKind;
use crate::mates::compose::{Posed, merge};
use crate::mates::measure::{
    HEAVY_MESH_TRIANGLES, MeshScorer, PreparedMesh, max_distance_to_surface, overlap,
    surface_deviation,
};
use crate::mates::solve::{
    ANGLE_TOLERANCE, MateMiss, Model, SuggestOptions, Unscored, mates_hold_at, solve_mates_all,
};
use crate::mates::types::{Candidate, Feature, Mate, Mesh, Pose, PoseScorer};

/// A placed partner and the mates to it, as indices into the geometries.
pub struct PlacedPartner<'a> {
    pub instance: &'a str,
    /// Where the partner sits in the world (ground frame).
    pub pose: Pose,
    pub geometry: &'a PartGeometry,
    /// `(kind, feature index of the moving part, feature index of this partner)`.
    pub mates: Vec<(MateKind, usize, usize)>,
}

/// Deepest overlap (mm) a verified placement may have at its pose.
pub const MAX_OVERLAP: f64 = 0.01;

/// Most solution families kept per set of mates.
pub const MAX_SOLUTIONS: usize = 8;

fn prefix(instance: &str) -> String {
    format!("{instance}:")
}

/// The partners merged into one fixed model, and the mates against it.
pub struct Fixed {
    pub mesh: Mesh,
    pub features: Vec<Feature>,
    pub mates: Vec<Mate>,
    /// Which partner (index) each mate is to.
    pub owner: Vec<usize>,
}

impl Fixed {
    pub fn new(moving: &PartGeometry, partners: &[PlacedPartner]) -> Fixed {
        let prefixes: Vec<String> = partners.iter().map(|p| prefix(p.instance)).collect();
        let (mesh, features) = merge(
            &partners
                .iter()
                .zip(&prefixes)
                .map(|(p, prefix)| Posed {
                    prefix,
                    mesh: &p.geometry.mesh,
                    features: &p.geometry.features,
                    pose: p.pose,
                })
                .collect::<Vec<_>>(),
        );
        let mut mates = Vec::new();
        let mut owner = Vec::new();
        for (k, partner) in partners.iter().enumerate() {
            for (kind, m, f) in &partner.mates {
                let moving = moving.features[*m].id.clone();
                let fixed = format!("{}{}", prefixes[k], partner.geometry.features[*f].id);
                mates.push(match kind {
                    MateKind::Coincident => Mate::Coincident { moving, fixed },
                    MateKind::Concentric => Mate::Concentric { moving, fixed },
                    MateKind::Tangent => Mate::Tangent { moving, fixed },
                    MateKind::Centered => Mate::Centered { moving, fixed },
                    MateKind::Flush => Mate::Flush { moving, fixed },
                });
                owner.push(k);
            }
        }
        Fixed {
            mesh,
            features,
            mates,
            owner,
        }
    }

    fn model(&self) -> Model<'_> {
        Model {
            name: "partners",
            mesh: &self.mesh,
            features: &self.features,
        }
    }
}

fn part_model(moving: &PartGeometry) -> Model<'_> {
    Model {
        name: "part",
        mesh: &moving.mesh,
        features: &moving.features,
    }
}

/// Every pose family satisfying the mates (at most [`MAX_SOLUTIONS`]).
/// `Err` is a plain sentence naming what is wrong.
pub fn solutions(
    moving: &PartGeometry,
    fixed: &Fixed,
    partners: &[PlacedPartner],
) -> Result<Vec<Candidate>, String> {
    let options = SuggestOptions::default();
    // Both pose recovery and motion reconstruction use the mate families,
    // which do not depend on penetration or contact at their midpoints.
    // Reconciliation checks the selected pose separately.
    let exact = MeshScorer::default();
    let unscored = Unscored(&|| false);
    let scorer: &dyn PoseScorer =
        if moving.mesh.triangles.len() + fixed.mesh.triangles.len() >= HEAVY_MESH_TRIANGLES {
            &unscored
        } else {
            &exact
        };
    solve_mates_all(
        &part_model(moving),
        &fixed.model(),
        &fixed.mates,
        scorer,
        &options,
        MAX_SOLUTIONS,
    )
    .map_err(|miss| explain(&miss, partners, &fixed.owner, &options))
}

/// Whether the mates hold at exactly `pose`.
pub fn holds_at(
    moving: &PartGeometry,
    fixed: &Fixed,
    partners: &[PlacedPartner],
    pose: &Pose,
) -> Result<(), String> {
    let options = SuggestOptions::default();
    mates_hold_at(
        &part_model(moving),
        &fixed.model(),
        &fixed.mates,
        pose,
        &options,
    )
    .map_err(|miss| explain(&miss, partners, &fixed.owner, &options))
}

/// Prepared meshes for checking placements of `moving` against `fixed`.
pub struct Verifier {
    part: PreparedMesh,
    fixed: PreparedMesh,
}

impl Verifier {
    pub fn new(moving: &PartGeometry, fixed: &Fixed) -> Result<Verifier, String> {
        let prep =
            |m: &Mesh| PreparedMesh::new(m).map_err(|e| format!("cannot verify the fit: {e}"));
        Ok(Verifier {
            part: prep(&moving.mesh)?,
            fixed: prep(&fixed.mesh)?,
        })
    }

    /// No overlap with the partners at `pose` (less than [`MAX_OVERLAP`] mm).
    pub fn check(&self, pose: &Pose) -> Result<(), String> {
        let o = overlap(&self.part, pose, &self.fixed, &Pose::IDENTITY)
            .map_err(|e| format!("cannot verify the fit: {e}"))?;
        if o.overlaps() && o.depth >= MAX_OVERLAP {
            return Err(format!(
                "the part overlaps its partners by {:.2} mm at the solved pose",
                o.depth
            ));
        }
        Ok(())
    }

    /// Largest distance from `points` (world) to the partners' surface.
    pub fn partner_miss(&self, points: &[glam::DVec3]) -> f64 {
        max_distance_to_surface(&self.fixed, &Pose::IDENTITY, points)
    }

    /// Largest distance from `points` (world) to the part's surface at `pose`.
    pub fn surface_miss(&self, pose: &Pose, points: &[glam::DVec3]) -> f64 {
        max_distance_to_surface(&self.part, pose, points)
    }

    /// Largest distance between the part's surface posed at `a` and at `b`.
    pub fn deviation(&self, a: &Pose, b: &Pose) -> f64 {
        surface_deviation(&self.part, a, &self.part, b)
    }
}

fn explain(
    miss: &MateMiss,
    partners: &[PlacedPartner],
    owner: &[usize],
    options: &SuggestOptions,
) -> String {
    match miss {
        MateMiss::UnknownFeature { mate, .. } => format!(
            "mate {} to {} names a feature that does not exist",
            mate + 1,
            partners[owner[*mate]].instance
        ),
        MateMiss::NotMateable { mate } => format!(
            "mate {} to {} cannot hold between the features it names (their shapes no longer fit that kind of mate)",
            mate + 1,
            partners[owner[*mate]].instance
        ),
        MateMiss::Unsatisfied { residuals } => {
            // Worst residual of each partner's mates at the best compromise.
            let mut worst: Vec<(f64, f64)> = vec![(0.0, 0.0); partners.len()];
            for r in residuals {
                let w = &mut worst[owner[r.mate]];
                w.0 = w.0.max(r.position);
                w.1 = w.1.max(r.angle);
            }
            let off: Vec<String> = worst
                .iter()
                .enumerate()
                .filter(|(_, (p, a))| *p > options.fit_tolerance || *a > ANGLE_TOLERANCE)
                .map(|(k, (p, a))| {
                    format!(
                        "mates to {} are off by {:.2} mm and {:.1}°",
                        partners[k].instance,
                        p,
                        a.to_degrees()
                    )
                })
                .collect();
            if off.is_empty() {
                "the mates cannot all hold at once".to_string()
            } else {
                format!("the mates cannot all hold at once: {}", off.join("; "))
            }
        }
    }
}
