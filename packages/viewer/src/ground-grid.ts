import * as THREE from 'three';

export const GRID_MM_PER_INCH = 25.4;

export interface GridSpacing {
  minorMm: number;
  majorMm: number;
  superMm: number;
  blend: number;
}

export interface GridCameraMetrics {
  viewHeight: number;
  worldSpan: number;
  centerX: number;
  centerY: number;
  fadeRadius: number;
  quadSize: number;
  isOrtho: boolean;
  cameraDirZ: number;
}

/**
 * Choose three nested grid levels (minor = major / 5, major = 10^n, super = 10^(n+1))
 * in millimetres plus a 0..1 logarithmic blend factor so zooming transitions smoothly
 * without ever packing lines tightly together.
 */
export function gridSpacing(viewHeightMm: number, viewportHeightPx: number, unit: 'mm' | 'in'): GridSpacing {
  const mmPerPixel = Math.max(viewHeightMm, 1e-6) / Math.max(viewportHeightPx, 1);
  const unitScale = unit === 'in' ? GRID_MM_PER_INCH : 1;
  const unitsPerPixel = mmPerPixel / unitScale;
  // Target ~140 CSS px per major square (~28 CSS px per minor subdivision).
  const rawMajor = Math.max(unitsPerPixel * 140, 1e-6);
  const logMajor = Math.log10(rawMajor);
  const exp = Math.floor(logMajor);
  const blend = logMajor - exp;
  const majorMm = 10 ** exp * unitScale;
  return {
    minorMm: majorMm / 5,
    majorMm,
    superMm: majorMm * 10,
    blend,
  };
}

const forward = new THREE.Vector3();

/** Compute XY ground-plane coverage and fade parameters for either ortho or perspective cameras. */
export function gridCameraMetrics(camera: THREE.Camera, target?: THREE.Vector3 | null): GridCameraMetrics {
  forward.set(0, 0, -1).applyQuaternion(camera.quaternion).normalize();
  if ((camera as { isOrthographicCamera?: boolean }).isOrthographicCamera) {
    const ortho = camera as THREE.OrthographicCamera;
    const zoom = Math.max(ortho.zoom, 1e-6);
    const viewHeight = Math.max(Math.abs(ortho.top - ortho.bottom) / zoom, 1e-3);
    const viewWidth = Math.max(Math.abs(ortho.right - ortho.left) / zoom, 1e-3);
    const worldSpan = Math.max(viewHeight, viewWidth);
    let centerX = target?.x ?? ortho.position.x;
    let centerY = target?.y ?? ortho.position.y;
    if (!target && Math.abs(forward.z) > 1e-4) {
      const t = -ortho.position.z / forward.z;
      centerX = ortho.position.x + forward.x * t;
      centerY = ortho.position.y + forward.y * t;
    }
    const fadeRadius = worldSpan * 0.65;
    return {
      viewHeight,
      worldSpan,
      centerX,
      centerY,
      fadeRadius,
      quadSize: Math.max(fadeRadius * 2.6, worldSpan * 3.5, 10),
      isOrtho: true,
      cameraDirZ: forward.z,
    };
  }
  const persp = camera as THREE.PerspectiveCamera;
  const focus = target ?? new THREE.Vector3();
  const distance = Math.max(camera.position.distanceTo(focus), 1e-3);
  const fovRad = THREE.MathUtils.degToRad(persp.fov || 45);
  const zoom = Math.max(persp.zoom || 1, 1e-6);
  const viewHeight = Math.max((2 * distance * Math.tan(fovRad * 0.5)) / zoom, 1e-3);
  const viewWidth = viewHeight * Math.max(persp.aspect || 1, 0.25);
  const worldSpan = Math.max(viewHeight, viewWidth);
  const fadeRadius = Math.max(worldSpan * 1.8, distance * 2.2);
  return {
    viewHeight,
    worldSpan,
    centerX: focus.x,
    centerY: focus.y,
    fadeRadius,
    quadSize: Math.max(fadeRadius * 2.8, worldSpan * 4.5, 10),
    isOrtho: false,
    cameraDirZ: forward.z,
  };
}

const VERTEX_SHADER = /* glsl */ `
uniform vec2 uQuadCenter;
uniform float uQuadSize;
varying vec3 vWorldPos;

void main() {
  vec3 worldPos = vec3(position.xy * uQuadSize + uQuadCenter, 0.0);
  vWorldPos = worldPos;
  gl_Position = projectionMatrix * viewMatrix * vec4(worldPos, 1.0);
}
`;

const FRAGMENT_SHADER = /* glsl */ `
uniform vec2 uQuadCenter;
uniform float uMinorStep;
uniform float uMajorStep;
uniform float uSuperStep;
uniform float uBlend;
uniform float uFadeRadius;
uniform float uIsOrtho;
uniform float uCameraDirZ;
uniform float uDpr;
uniform vec3 uMinorColor;
uniform vec3 uMajorColor;
uniform vec3 uXAxisColor;
uniform vec3 uYAxisColor;
uniform float uMinorAlpha;
uniform float uMajorAlpha;
uniform float uAxisAlpha;

varying vec3 vWorldPos;

// Screen-space anti-aliased grid line coverage, fading out cleanly if cells
// become too tight on screen (from zoom or low-angle foreshortening) to prevent moire.
float gridCoverage(vec2 worldXY, float stepSize, float widthCssPx, float minCellCssPx) {
  vec2 coord = worldXY / stepSize;
  vec2 d = max(fwidth(coord), vec2(1e-5));
  float cellCssPx = 1.0 / max(max(d.x, d.y) * uDpr, 1e-5);
  float densityFade = smoothstep(minCellCssPx * 0.65, minCellCssPx * 1.35, cellCssPx);
  if (densityFade <= 0.001) return 0.0;
  vec2 halfWidth = d * (widthCssPx * uDpr * 0.5);
  vec2 distToLine = abs(fract(coord - 0.5) - 0.5);
  vec2 aa = max(d * (0.75 * uDpr), vec2(1e-5));
  vec2 lineXY = 1.0 - smoothstep(halfWidth, halfWidth + aa, distToLine);
  return max(lineXY.x, lineXY.y) * densityFade;
}

void main() {
  float minorCov = gridCoverage(vWorldPos.xy, uMinorStep, 1.0, 18.0);
  float majorCov = gridCoverage(vWorldPos.xy, uMajorStep, 1.0, 20.0);
  float superCov = gridCoverage(vWorldPos.xy, uSuperStep, 1.1, 20.0);

  float minorFade = 1.0 - smoothstep(0.15, 0.75, uBlend);
  float majorWeight = mix(uMajorAlpha, uMinorAlpha, smoothstep(0.35, 1.0, uBlend));
  float superFade = smoothstep(0.25, 0.95, uBlend);

  float aMinor = minorCov * uMinorAlpha * minorFade;
  float aMajor = majorCov * majorWeight;
  float aSuper = superCov * uMajorAlpha * superFade;

  vec3 color = uMinorColor;
  float alpha = aMinor;
  if (aMajor > alpha) {
    color = mix(uMinorColor, uMajorColor, 1.0 - smoothstep(0.35, 1.0, uBlend));
    alpha = aMajor;
  }
  if (aSuper > alpha) {
    color = uMajorColor;
    alpha = aSuper;
  }

  vec2 axisDeriv = max(fwidth(vWorldPos.xy), vec2(1e-5));
  vec2 axisHalf = axisDeriv * (1.15 * uDpr * 0.5);
  vec2 axisAa = axisDeriv * (0.75 * uDpr);
  float xAxisCov = 1.0 - smoothstep(axisHalf.y, axisHalf.y + axisAa.y, abs(vWorldPos.y));
  float yAxisCov = 1.0 - smoothstep(axisHalf.x, axisHalf.x + axisAa.x, abs(vWorldPos.x));
  float aX = xAxisCov * uAxisAlpha;
  float aY = yAxisCov * uAxisAlpha;
  if (aX > alpha) {
    color = uXAxisColor;
    alpha = aX;
  }
  if (aY > alpha) {
    color = uYAxisColor;
    alpha = aY;
  }

  float dist = length(vWorldPos.xy - uQuadCenter);
  float radialFade = 1.0 - smoothstep(uFadeRadius * 0.55, uFadeRadius, dist);

  float viewZ = uIsOrtho > 0.5
    ? abs(uCameraDirZ)
    : abs(normalize(cameraPosition - vWorldPos).z);
  float angleFade = smoothstep(0.08, 0.24, viewZ);

  float finalAlpha = alpha * radialFade * angleFade;
  if (finalAlpha < 0.002) discard;

  gl_FragColor = vec4(color, finalAlpha);
}
`;

interface GridPalette {
  minorColor: number;
  majorColor: number;
  xAxisColor: number;
  yAxisColor: number;
  minorAlpha: number;
  majorAlpha: number;
  axisAlpha: number;
}

const LIGHT_PALETTE: GridPalette = {
  minorColor: 0x8f99a8,
  majorColor: 0x737e8f,
  xAxisColor: 0xd05b5b,
  yAxisColor: 0x459962,
  minorAlpha: 0.08,
  majorAlpha: 0.16,
  axisAlpha: 0.38,
};

const DARK_PALETTE: GridPalette = {
  minorColor: 0x8590a0,
  majorColor: 0xa2acb8,
  xAxisColor: 0xd96b6b,
  yAxisColor: 0x56b074,
  minorAlpha: 0.07,
  majorAlpha: 0.15,
  axisAlpha: 0.42,
};

/**
 * Adaptive XY ground plane at Z = 0 (Fusion/Blender style):
 * calm, low-contrast major/minor grid lines with subtle X/Y origin axes.
 */
export class GroundGrid {
  readonly mesh: THREE.Mesh<THREE.PlaneGeometry, THREE.ShaderMaterial>;
  private getTarget: () => THREE.Vector3 | null;
  private unit: 'mm' | 'in' = 'mm';
  private mediaQuery: MediaQueryList | null = null;
  private onThemeChange: (() => void) | null = null;

  constructor(getTarget: () => THREE.Vector3 | null, onChange?: () => void) {
    this.getTarget = getTarget;
    const dark = typeof window !== 'undefined' && !!window.matchMedia?.('(prefers-color-scheme: dark)').matches;
    const palette = dark ? DARK_PALETTE : LIGHT_PALETTE;
    const geometry = new THREE.PlaneGeometry(1, 1);
    const material = new THREE.ShaderMaterial({
      vertexShader: VERTEX_SHADER,
      fragmentShader: FRAGMENT_SHADER,
      transparent: true,
      depthTest: true,
      depthWrite: false,
      side: THREE.DoubleSide,
      polygonOffset: true,
      polygonOffsetFactor: 2,
      polygonOffsetUnits: 2,
      uniforms: {
        uQuadCenter: { value: new THREE.Vector2() },
        uQuadSize: { value: 200 },
        uMinorStep: { value: 2 },
        uMajorStep: { value: 10 },
        uSuperStep: { value: 100 },
        uBlend: { value: 0 },
        uFadeRadius: { value: 100 },
        uIsOrtho: { value: 1 },
        uCameraDirZ: { value: -1 },
        uDpr: { value: 1 },
        uMinorColor: { value: new THREE.Color(palette.minorColor) },
        uMajorColor: { value: new THREE.Color(palette.majorColor) },
        uXAxisColor: { value: new THREE.Color(palette.xAxisColor) },
        uYAxisColor: { value: new THREE.Color(palette.yAxisColor) },
        uMinorAlpha: { value: palette.minorAlpha },
        uMajorAlpha: { value: palette.majorAlpha },
        uAxisAlpha: { value: palette.axisAlpha },
      },
    });
    this.mesh = new THREE.Mesh(geometry, material);
    this.mesh.name = 'cadpad-ground-grid';
    this.mesh.renderOrder = -1;
    this.mesh.frustumCulled = false;
    this.mesh.raycast = () => {};
    this.mesh.onBeforeRender = (renderer, _scene, camera) => {
      const heightPx = renderer.domElement.clientHeight || renderer.domElement.height || 600;
      const dpr = Math.max(renderer.getPixelRatio() || 1, 1);
      const metrics = gridCameraMetrics(camera, this.getTarget());
      const spacing = gridSpacing(metrics.viewHeight, heightPx, this.unit);
      const u = material.uniforms;
      u.uQuadCenter.value.set(metrics.centerX, metrics.centerY);
      u.uQuadSize.value = metrics.quadSize;
      u.uMinorStep.value = spacing.minorMm;
      u.uMajorStep.value = spacing.majorMm;
      u.uSuperStep.value = spacing.superMm;
      u.uBlend.value = spacing.blend;
      u.uFadeRadius.value = metrics.fadeRadius;
      u.uIsOrtho.value = metrics.isOrtho ? 1 : 0;
      u.uCameraDirZ.value = metrics.cameraDirZ;
      u.uDpr.value = dpr;
    };

    if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
      this.mediaQuery = window.matchMedia('(prefers-color-scheme: dark)');
      this.onThemeChange = () => {
        this.applyTheme(!!this.mediaQuery?.matches);
        onChange?.();
      };
      this.mediaQuery.addEventListener?.('change', this.onThemeChange);
    }
  }

  setTheme(dark: boolean) {
    this.applyTheme(dark);
  }

  private applyTheme(dark: boolean) {
    const palette = dark ? DARK_PALETTE : LIGHT_PALETTE;
    const u = this.mesh.material.uniforms;
    u.uMinorColor.value.setHex(palette.minorColor);
    u.uMajorColor.value.setHex(palette.majorColor);
    u.uXAxisColor.value.setHex(palette.xAxisColor);
    u.uYAxisColor.value.setHex(palette.yAxisColor);
    u.uMinorAlpha.value = palette.minorAlpha;
    u.uMajorAlpha.value = palette.majorAlpha;
    u.uAxisAlpha.value = palette.axisAlpha;
  }

  setUnit(unit: 'mm' | 'in') {
    this.unit = unit;
  }

  get visible() {
    return this.mesh.visible;
  }

  set visible(value: boolean) {
    this.mesh.visible = value;
  }

  dispose() {
    if (this.mediaQuery && this.onThemeChange) {
      this.mediaQuery.removeEventListener?.('change', this.onThemeChange);
      this.mediaQuery = null;
      this.onThemeChange = null;
    }
    this.mesh.removeFromParent();
    this.mesh.geometry.dispose();
    this.mesh.material.dispose();
  }
}
