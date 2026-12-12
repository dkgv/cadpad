/** Decoded meshes kept for open tabs. Matches the project mesh budget. */
export const MESH_RESIDENT_BUDGET = 1024 * 1024 * 1024;

type MeshViewport = {suspend: () => void};
type Slot = {bytes: number; visible: boolean; hiddenAt: number};

const slots = new Map<MeshViewport, Slot>();

type MeshModel = {
  parts?: Array<{mesh?: {buffers?: Record<string, {handle?: string; bytes?: number} | undefined>}}>;
};

/** Bytes of the unique display buffers a scene will upload. Aliased handles count once. */
export function meshBytes(model: MeshModel) {
  const seen = new Set<string>();
  let total = 0;
  for (const part of model.parts ?? []) {
    for (const info of Object.values(part.mesh?.buffers ?? {})) {
      const bytes = info?.bytes;
      if (!info?.handle || seen.has(info.handle) || typeof bytes !== 'number' || !Number.isSafeInteger(bytes) || bytes <= 0) continue;
      seen.add(info.handle);
      total += bytes;
    }
  }
  return total;
}

export function trackMesh(viewport: MeshViewport, visible: boolean) {
  const slot = slots.get(viewport);
  if (!slot) {
    slots.set(viewport, {bytes: 0, visible, hiddenAt: visible ? 0 : Date.now()});
    return;
  }
  if (slot.visible !== visible) {
    slot.visible = visible;
    if (!visible) slot.hiddenAt = Date.now();
  }
}

export function noteMeshBytes(viewport: MeshViewport, bytes: number) {
  const slot = slots.get(viewport);
  if (slot) slot.bytes = bytes;
}

export function releaseMesh(viewport: MeshViewport) {
  slots.delete(viewport);
}

/**
 * Make room for `needed` more bytes by suspending hidden tabs, largest first.
 * `keep` is the tab about to replace its own mesh, so its current bytes are not
 * counted twice. Visible tabs stay loaded.
 */
export function reclaimHiddenMeshes(needed: number, keep?: MeshViewport) {
  let used = 0;
  for (const [viewport, slot] of slots) if (viewport !== keep) used += slot.bytes;
  if (used + needed <= MESH_RESIDENT_BUDGET) return;
  const hidden = [...slots.entries()]
    .filter(([viewport, slot]) => viewport !== keep && !slot.visible && slot.bytes > 0)
    .sort(([, a], [, b]) => b.bytes - a.bytes || a.hiddenAt - b.hiddenAt);
  for (const [viewport, slot] of hidden) {
    if (used + needed <= MESH_RESIDENT_BUDGET) break;
    used -= slot.bytes;
    slot.bytes = 0;
    viewport.suspend();
  }
}

export function resetMeshResidency() {
  slots.clear();
}
