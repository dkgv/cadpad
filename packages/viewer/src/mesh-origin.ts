export type Vec3 = readonly [number, number, number];

export interface MeshPartBox {
  accuracy?: string;
  position: Vec3;
  bounds?: { min: Vec3; max: Vec3 };
}

/**
 * Translation that shows an opened mesh at the origin. X and Y are centered
 * and the lowest point rests on Z = 0, so a file whose coordinates sit far
 * from its own origin still lands on the grid. The shape is unchanged.
 * A design model, or a scene that mixes meshes with design parts, is left
 * where the model placed it.
 */
export function meshOriginOffset(parts: readonly MeshPartBox[]): [number, number, number] {
  if (!parts.length || parts.some(part => part.accuracy !== 'mesh')) return [0, 0, 0];
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (const part of parts) {
    const box = part.bounds;
    if (!box) return [0, 0, 0];
    for (let axis = 0; axis < 3; axis++) {
      const start = box.min[axis] + part.position[axis];
      const end = box.max[axis] + part.position[axis];
      if (!Number.isFinite(start) || !Number.isFinite(end)) return [0, 0, 0];
      min[axis] = Math.min(min[axis], start);
      max[axis] = Math.max(max[axis], end);
    }
  }
  const axis = (value: number) => value === 0 ? 0 : value;
  return [axis(-(min[0] + max[0]) / 2), axis(-(min[1] + max[1]) / 2), axis(-min[2])];
}

export function placeAtOrigin(position: Vec3, offset: Vec3): [number, number, number] {
  return [position[0] + offset[0], position[1] + offset[1], position[2] + offset[2]];
}
