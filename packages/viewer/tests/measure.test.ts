import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';
import {PickGeometry} from '../src/picking.ts';
import {closestSegments, closestTriangles, edgeSoup, faceSoup} from '../src/measure.ts';

const near = (value: number, expected: number, epsilon = 1e-4) => assert.ok(Math.abs(value - expected) < epsilon, `${value} should be near ${expected}`);

test('segment distance is the gap, the crossing, or the endpoint separation', () => {
  const parallel = closestSegments(new Float32Array([0, 0, 0, 10, 0, 0]), new Float32Array([2, 0, 5, 8, 0, 5]));
  near(parallel!.distance, 5);
  near(parallel!.start.z, 0);
  near(parallel!.end.z, 5);
  assert.ok(parallel!.start.x >= 2 - 1e-4 && parallel!.start.x <= 8 + 1e-4);

  const crossing = closestSegments(new Float32Array([0, 0, 0, 2, 0, 0]), new Float32Array([1, -1, 0, 1, 1, 0]));
  near(crossing!.distance, 0);
  near(crossing!.start.x, 1);
  near(crossing!.end.y, 0);

  const apart = closestSegments(new Float32Array([0, 0, 0, 1, 0, 0]), new Float32Array([3, 0, 0, 4, 0, 0]));
  near(apart!.distance, 2);

  const skew = closestSegments(new Float32Array([0, 0, 0, 2, 0, 0]), new Float32Array([0, 1, 5, 0, 3, 5]));
  near(skew!.distance, Math.hypot(1, 5));
  near(skew!.start.x, 0);
  near(skew!.end.y, 1);
  near(skew!.end.z, 5);
});

test('triangle distance follows each part matrix', () => {
  const soup = new Float32Array([0, 0, 0, 2, 0, 0, 0, 2, 0]);
  const lifted = new THREE.Matrix4().makeTranslation(10, 0, 6);
  const placed = closestTriangles(soup, new THREE.Matrix4().makeTranslation(10, 0, 0), soup, lifted);
  near(placed!.distance, 6);
  near(placed!.start.x, placed!.end.x);
  near(placed!.start.z, 0);
  near(placed!.end.z, 6);

  const shifted = closestTriangles(soup, new THREE.Matrix4(), soup, new THREE.Matrix4().makeTranslation(5, 0, 0));
  near(shifted!.distance, 3);
  near(shifted!.start.x, 2);
  near(shifted!.end.x, 5);

  const same = closestTriangles(soup, new THREE.Matrix4(), soup, new THREE.Matrix4());
  near(same!.distance, 0);
});

test('face and edge soups use the picked entity and its placement', () => {
  const vertices = new Float32Array([0, 0, 30, 10, 0, 30, 10, 20, 30, 0, 20, 30, 0, 0, 0, 10, 0, 0]);
  const triangles = new Uint32Array([0, 1, 2, 0, 2, 3, 4, 5, 1, 4, 1, 0]);
  const edges = new Float32Array([0, 0, 30, 10, 0, 30, 0, 0, 0, 0, 0, 30]);
  const geometry = new PickGeometry({vertices, triangles, edges, triangles_per_face: new Uint32Array([2, 2]), segments_per_edge: new Uint32Array([1, 1])});
  const top = faceSoup(geometry, 'face:0');
  assert.equal(top?.length, 18);
  const moved = new THREE.Matrix4().makeTranslation(0, 0, 10);
  const gap = closestTriangles(top!, new THREE.Matrix4(), top!, moved);
  near(gap!.distance, 10);
  assert.ok(gap!.start.x >= -1e-4 && gap!.start.x <= 10 + 1e-4);
  assert.ok(gap!.start.y >= -1e-4 && gap!.start.y <= 20 + 1e-4);
  near(gap!.start.z, 30);
  near(gap!.end.z, 40);

  const edge = edgeSoup(geometry, 'edge:0', new THREE.Matrix4().makeTranslation(0, 4, 0));
  assert.deepEqual(Array.from(edge!), [0, 4, 30, 10, 4, 30]);
  const other = edgeSoup(geometry, 'edge:1', new THREE.Matrix4());
  near(closestSegments(edge!, other!)!.distance, 4);
  assert.equal(faceSoup(geometry, 'edge:0'), null);
  assert.equal(edgeSoup(geometry, 'face:0', new THREE.Matrix4()), null);
});
