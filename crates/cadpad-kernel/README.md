# cadpad-kernel

Pure-Rust foundation crate for Cadpad's geometry kernel (`F1`, `F2`, `F3`).
No external dependencies; all arithmetic is `std`.

## Modules

- `math` — 2D/3D points, vectors, unit directions, axes, rigid transforms
  (`Transform2`, `Transform3` via quaternions) and axis-aligned bounding boxes
  (`Aabb2`, `Aabb3`). Rigid inverse/composition and transformed-box
  containment are property-tested at 10k cases each.
- `tolerance` — the single source of every geometric tolerance, the
  `EntityTolerance` growth/merge/rigid-invariance policy, and predicate error
  bound factors. See `docs/kernel-decisions/F2-tolerance.md`.
- `predicates` — exact-sign adaptive predicates: `orient2d`, `orient3d`,
  `incircle`, `side_of_line`, `side_of_plane`, and `point_in_polygon`.
  Double-precision filters with static error bounds escalate to exact dyadic
  rational arithmetic (`bigint`). Escalation counts are printed by the
  predicate tests.

## Checks

```sh
cargo test -p cadpad-kernel
cargo test -p cadpad-kernel --test predicates_exact -- --nocapture
cargo test -p cadpad-kernel --test tolerance_policy
```

The tolerance policy guard scans `src/` and fails if a small floating-point
literal appears outside `src/tolerance.rs`.
