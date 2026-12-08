import * as THREE from 'three';
import {MeshBVH} from 'three-mesh-bvh';
import type {PickGeometry} from './picking';

/** Closest points of a ruler reading, in world millimetres. */
export interface MeasureSpan {
  distance: number;
  start: THREE.Vector3;
  end: THREE.Vector3;
}

const EPS = 1e-10;

function entityIndex(ids: readonly (string | null)[], entityId: string) {
  const ordinal = Number(entityId.slice(entityId.indexOf(':') + 1));
  return Number.isSafeInteger(ordinal) && ids[ordinal] === entityId ? ordinal : ids.indexOf(entityId);
}

/** Local-space triangle soup for one face: nine floats per triangle. */
export function faceSoup(geometry: PickGeometry, entityId: string): Float32Array | null {
  if (!entityId.startsWith('face:')) return null;
  const face = entityIndex(geometry.faceIds, entityId);
  const range = geometry.faces.range(face);
  const vertices = geometry.buffers.vertices;
  const triangles = geometry.buffers.triangles;
  if (face < 0 || !range || !vertices || !triangles || range[0] === range[1]) return null;
  const out = new Float32Array((range[1] - range[0]) * 9);
  let written = 0;
  for (let triangle = range[0]; triangle < range[1]; triangle++) {
    for (let corner = 0; corner < 3; corner++) {
      const vertex = triangles[triangle * 3 + corner] * 3;
      out[written++] = vertices[vertex];
      out[written++] = vertices[vertex + 1];
      out[written++] = vertices[vertex + 2];
    }
  }
  return out;
}

/** World-space segments for one edge: six floats per segment. */
export function edgeSoup(geometry: PickGeometry, entityId: string, matrix: THREE.Matrix4): Float32Array | null {
  if (!entityId.startsWith('edge:')) return null;
  const edge = entityIndex(geometry.edgeIds, entityId);
  const range = geometry.edges.range(edge);
  const edges = geometry.buffers.edges;
  if (edge < 0 || !range || !edges || range[0] === range[1]) return null;
  const out = new Float32Array((range[1] - range[0]) * 6);
  const point = new THREE.Vector3();
  let written = 0;
  for (let segment = range[0]; segment < range[1]; segment++) {
    for (let end = 0; end < 2; end++) {
      const offset = segment * 6 + end * 3;
      point.set(edges[offset], edges[offset + 1], edges[offset + 2]).applyMatrix4(matrix);
      out[written++] = point.x;
      out[written++] = point.y;
      out[written++] = point.z;
    }
  }
  return written === out.length ? out : null;
}

/** Shortest distance between two segment soups. Coordinates are already in one space. */
export function closestSegments(a: ArrayLike<number>, b: ArrayLike<number>): MeasureSpan | null {
  if (a.length < 6 || b.length < 6 || a.length % 6 || b.length % 6) return null;
  const a0 = new THREE.Vector3();
  const a1 = new THREE.Vector3();
  const b0 = new THREE.Vector3();
  const b1 = new THREE.Vector3();
  const d1 = new THREE.Vector3();
  const d2 = new THREE.Vector3();
  const r = new THREE.Vector3();
  let best: MeasureSpan | null = null;
  const countA = a.length / 6;
  const countB = b.length / 6;
  const prune = countA * countB > 256;
  const boxA = prune ? segmentBoxes(a) : null;
  const boxB = prune ? segmentBoxes(b) : null;
  for (let i = 0; i < countA; i++) {
    a0.set(a[i * 6], a[i * 6 + 1], a[i * 6 + 2]);
    a1.set(a[i * 6 + 3], a[i * 6 + 4], a[i * 6 + 5]);
    if (a0.distanceToSquared(a1) <= EPS) continue;
    for (let j = 0; j < countB; j++) {
      if (best && boxA && boxB && boxGap(boxA, i, boxB, j) >= best.distance) continue;
      b0.set(b[j * 6], b[j * 6 + 1], b[j * 6 + 2]);
      b1.set(b[j * 6 + 3], b[j * 6 + 4], b[j * 6 + 5]);
      if (b0.distanceToSquared(b1) <= EPS) continue;
      const span = segmentSegment(a0, a1, b0, b1, d1, d2, r);
      if (!best || span.distance < best.distance) best = span;
      if (best.distance <= 1e-6) return best;
    }
  }
  return best;
}

function segmentBoxes(values: ArrayLike<number>) {
  const count = values.length / 6;
  const min = new Float32Array(count * 3);
  const max = new Float32Array(count * 3);
  for (let i = 0; i < count; i++) {
    for (let axis = 0; axis < 3; axis++) {
      const start = values[i * 6 + axis];
      const end = values[i * 6 + 3 + axis];
      min[i * 3 + axis] = Math.min(start, end);
      max[i * 3 + axis] = Math.max(start, end);
    }
  }
  return {min, max};
}

function boxGap(a: {min: Float32Array; max: Float32Array}, i: number, b: {min: Float32Array; max: Float32Array}, j: number) {
  let gap = 0;
  for (let axis = 0; axis < 3; axis++) {
    const space = Math.max(b.min[j * 3 + axis] - a.max[i * 3 + axis], a.min[i * 3 + axis] - b.max[j * 3 + axis], 0);
    gap += space * space;
  }
  return Math.sqrt(gap);
}

/** Ericson, Real-Time Collision Detection §5.1.9. Scratch vectors are the segment directions. */
function segmentSegment(p1: THREE.Vector3, q1: THREE.Vector3, p2: THREE.Vector3, q2: THREE.Vector3, d1: THREE.Vector3, d2: THREE.Vector3, r: THREE.Vector3): MeasureSpan {
  d1.subVectors(q1, p1);
  d2.subVectors(q2, p2);
  r.subVectors(p1, p2);
  const a = d1.dot(d1);
  const e = d2.dot(d2);
  const f = d2.dot(r);
  let s = 0;
  let t = 0;
  if (a <= EPS && e <= EPS) {
    s = 0;
    t = 0;
  } else if (a <= EPS) {
    s = 0;
    t = THREE.MathUtils.clamp(f / e, 0, 1);
  } else {
    const c = d1.dot(r);
    if (e <= EPS) {
      t = 0;
      s = THREE.MathUtils.clamp(-c / a, 0, 1);
    } else {
      const b = d1.dot(d2);
      const denom = a * e - b * b;
      s = denom > EPS ? THREE.MathUtils.clamp((b * f - c * e) / denom, 0, 1) : 0;
      t = (b * s + f) / e;
      if (t < 0) {
        t = 0;
        s = THREE.MathUtils.clamp(-c / a, 0, 1);
      } else if (t > 1) {
        t = 1;
        s = THREE.MathUtils.clamp((b - c) / a, 0, 1);
      }
    }
  }
  const start = p1.clone().addScaledVector(d1, s);
  const end = p2.clone().addScaledVector(d2, t);
  return {distance: start.distanceTo(end), start, end};
}

function indexedSoup(positions: Float32Array) {
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute('position', new THREE.BufferAttribute(positions.slice(), 3));
  const index = new Uint32Array(positions.length / 3);
  for (let i = 0; i < index.length; i++) index[i] = i;
  geometry.setIndex(new THREE.BufferAttribute(index, 1));
  return geometry;
}

/**
 * Shortest distance between two triangle soups. Positions stay in each part's
 * local frame; the matrices place them in world space. The witness points are
 * on the surfaces, so a parallel gap and a corner-to-corner gap both read as
 * the minimum.
 *
 * `closestPointToGeometry` returns the first hit in the BVH's local frame and
 * the second hit in the other soup's local frame (it multiplies by the inverse
 * of `geometryToBvh`). Each point is then moved by its own part matrix.
 */
export function closestTriangles(aPositions: Float32Array, aMatrix: THREE.Matrix4, bPositions: Float32Array, bMatrix: THREE.Matrix4): MeasureSpan | null {
  if (aPositions.length < 9 || bPositions.length < 9 || aPositions.length % 9 || bPositions.length % 9) return null;
  const relative = aMatrix.clone();
  if (Math.abs(relative.determinant()) < 1e-12 || Math.abs(bMatrix.determinant()) < 1e-12) return null;
  relative.invert().multiply(bMatrix);
  const geoA = indexedSoup(aPositions);
  const geoB = indexedSoup(bPositions);
  try {
    const bvh = new MeshBVH(geoA);
    geoB.boundsTree = new MeshBVH(geoB);
    const target1 = {point: new THREE.Vector3(), distance: 0, faceIndex: 0};
    const target2 = {point: new THREE.Vector3(), distance: 0, faceIndex: 0};
    const hit = bvh.closestPointToGeometry(geoB, relative, target1, target2);
    if (!hit || !target1.point || !target2.point) return null;
    const start = target1.point.clone().applyMatrix4(aMatrix);
    const end = target2.point.clone().applyMatrix4(bMatrix);
    return {distance: start.distanceTo(end), start, end};
  } catch {
    return null;
  } finally {
    geoA.dispose();
    geoB.dispose();
  }
}
