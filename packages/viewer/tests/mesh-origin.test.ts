import test from 'node:test';
import assert from 'node:assert/strict';
import {meshOriginOffset,placeAtOrigin} from '../src/mesh-origin.ts';

const box = (min: [number, number, number], max: [number, number, number], position: [number, number, number] = [0, 0, 0], accuracy = 'mesh') =>
  ({accuracy, position, bounds: {min, max}});

test('an opened mesh is centered on the origin and rests on the ground', () => {
  assert.deepEqual(meshOriginOffset([box([1000, -20, 50], [1020, 20, 80])]), [-1010, 0, -50]);
  assert.deepEqual(meshOriginOffset([box([0, 0, 10], [10, 0, 20], [100, 0, 0])]), [-105, 0, -10]);
  assert.deepEqual(placeAtOrigin([0, 0, 0], [-1010, 0, -50]), [-1010, 0, -50]);
});

test('several meshes keep their arrangement and move together', () => {
  const offset = meshOriginOffset([
    box([0, 0, 0], [10, 10, 10]),
    box([0, 0, 5], [10, 10, 15], [20, 0, 0]),
  ]);
  assert.deepEqual(offset, [-15, -5, 0]);
});

test('a design model keeps the coordinates the model published', () => {
  assert.deepEqual(meshOriginOffset([box([1000, 0, 0], [1020, 10, 10], [0, 0, 0], 'exact')]), [0, 0, 0]);
  assert.deepEqual(meshOriginOffset([
    box([1000, 0, 50], [1020, 10, 80]),
    box([0, 0, 0], [1, 1, 1], [0, 0, 0], 'exact'),
  ]), [0, 0, 0]);
  assert.deepEqual(meshOriginOffset([]), [0, 0, 0]);
});
