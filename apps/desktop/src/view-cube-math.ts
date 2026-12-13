/**
 * Invert the Z-up camera quaternion into a CSS matrix3d.
 * Conjugates with scaleY(-1) so Three.js Y-up matrix math matches CSS Y-down.
 */
export function cameraToCssMatrix(qx:number,qy:number,qz:number,qw:number){
  const {m00,m01,m02,m10,m11,m12,m20,m21,m22}=cssRotation(qx,qy,qz,qw);
  return `matrix3d(${m00},${-m01},${m02},0,${-m10},${m11},${-m12},0,${m20},${-m21},${m22},0,0,0,0,1)`;
}

/** Shaft and arrowhead sizes as fractions of the cube edge. Together they equal one edge. */
export const cubeAxisMetrics={length:0.81,head:0.19,out:0};

export type GeomCorner=readonly [-1|1,-1|1,-1|1];

/**
 * Corner the triad is drawn from: the one that sits lowest on screen.
 * CSS Y grows downward. A tie prefers the closer corner, then the one nearer
 * the horizontal center, then the left one so a straight-on view stays put.
 */
export function axisAnchor(qx:number,qy:number,qz:number,qw:number,cube=48):GeomCorner{
  const camera=cssMatrix(qx,qy,qz,qw);
  const half=cube/2;
  let best:{sign:GeomCorner;y:number;z:number;absX:number}|null=null;
  for(const sx of [-1,1] as const){
    for(const sy of [-1,1] as const){
      for(const sz of [-1,1] as const){
        const projected=projectGeom(camera,sx*half,sy*half,sz*half);
        const next={sign:[sx,sy,sz] as const,y:projected.y,z:projected.z,absX:Math.abs(projected.x)};
        if(!best||lowerCorner(next,best))best=next;
      }
    }
  }
  return best!.sign;
}

/**
 * Screen position of an axis letter, in pixels from the cube center.
 * The letter is drawn in a flat overlay so it stays upright and in front of the faces.
 * `anchor` is the geom-space corner sign from `axisAnchor`; omit it to compute that corner.
 * Center each letter 11px beyond its arrow tip.
 */
export function axisLabelPoint(qx:number,qy:number,qz:number,qw:number,step:readonly [number,number,number],cube=48,anchor?:readonly [number,number,number]):[number,number]{
  const camera=cssMatrix(qx,qy,qz,qw);
  const project=(x:number,y:number,z:number)=>projectGeom(camera,x,y,z);
  const [cx,cy,cz]=anchor??axisAnchor(qx,qy,qz,qw,cube);
  const {half,to}=axisGeometry([cx,cy,cz],step,cube);
  const origin=project(cx*half,cy*half,cz*half);
  const tip=project(cx*half+step[0]*to,cy*half+step[1]*to,cz*half+step[2]*to);
  let dx=tip.x-origin.x,dy=tip.y-origin.y;
  const length=Math.hypot(dx,dy);
  if(!(length>1))return [tip.x,tip.y-11];
  dx/=length;dy/=length;
  return [tip.x+dx*11,tip.y+dy*11];
}

/**
 * World +X/+Y/+Z rays, in geom-local CSS space.
 * geom (x, y, z) is Z-up world (x, -z, -y): +X right, +Y back, +Z up.
 * Rays are built along geom +X; `turn` aims Y and Z.
 * `corner` is the first-paint anchor (front-left-bottom). The live anchor is `axisAnchor`.
 */
export const cubeAxes={
  corner:[-1,1,1] as const,
  x:{step:[1,0,0] as const,turn:null},
  y:{step:[0,0,-1] as const,turn:{axis:'y' as const,degrees:90}},
  z:{step:[0,-1,0] as const,turn:{axis:'z' as const,degrees:-90}},
};

/** Flip positive steps that would leave the cube at the shared corner. */
export function axisNeedsFlip(anchor:readonly [number,number,number],step:readonly [number,number,number]){
  return anchor[0]*step[0]+anchor[1]*step[1]+anchor[2]*step[2]>0;
}

export function axisRayTransform(turn:{axis:'x'|'y'|'z';degrees:number}|null,flip=false){
  const aim=turn?`rotate${turn.axis.toUpperCase()}(${turn.degrees}deg)`:'';
  return [aim,flip?'scaleX(-1)':''].filter(Boolean).join(' ');
}

/**
 * Screen pose of an arrowhead. Drawn as an SVG polygon in the flat overlay,
 * aligned directly to the projected shaft segment so the point always follows the line.
 * `points` is empty when the edge is viewed nearly end-on.
 */
export function axisHead(qx:number,qy:number,qz:number,qw:number,step:readonly [number,number,number],cube=48,anchor?:readonly [number,number,number]){
  const camera=cssMatrix(qx,qy,qz,qw);
  const project=(x:number,y:number,z:number)=>projectGeom(camera,x,y,z);
  const [cx,cy,cz]=anchor??axisAnchor(qx,qy,qz,qw,cube);
  const {half,to,shaftEnd}=axisGeometry([cx,cy,cz],step,cube);
  const base=project(cx*half+step[0]*shaftEnd,cy*half+step[1]*shaftEnd,cz*half+step[2]*shaftEnd);
  const tip=project(cx*half+step[0]*to,cy*half+step[1]*to,cz*half+step[2]*to);
  const dx=tip.x-base.x,dy=tip.y-base.y;
  const length=Math.hypot(dx,dy);
  const drawn=length>1.5;
  if(!drawn)return {x:tip.x,y:tip.y,angle:0,length:0,points:''};
  const ux=dx/length,uy=dy/length;
  const px=-uy,py=ux;
  const hw=length*0.32;
  // Tuck the base 0.5px onto the shaft so anti-aliasing never leaves a seam.
  const bx=base.x-ux*0.5,by=base.y-uy*0.5;
  const points=`${tip.x.toFixed(2)},${tip.y.toFixed(2)} ${(bx+px*hw).toFixed(2)},${(by+py*hw).toFixed(2)} ${(bx-px*hw).toFixed(2)},${(by-py*hw).toFixed(2)}`;
  return {x:tip.x,y:tip.y,angle:Math.atan2(dy,dx)*180/Math.PI,length,points};
}

/** Shaft runs `from` → `to` away from the shared corner. The head occupies the last stretch, from `shaftEnd` to `to`. */
function axisGeometry(anchor:readonly [number,number,number],step:readonly [number,number,number],cube:number){
  const half=cube/2+cubeAxisMetrics.out;
  const lengthPx=cube*cubeAxisMetrics.length;
  const headPx=cube*cubeAxisMetrics.head;
  const span=lengthPx+headPx;
  const sign=axisNeedsFlip(anchor,step)?-1:1;
  return {half,to:sign*span,shaftEnd:sign*lengthPx};
}

/** geom (x, y, z) → Z-up world (x, -z, -y). */
export function geomToWorld(x:number,y:number,z:number):[number,number,number]{
  return [x,-z,-y];
}

function projectGeom(camera:number[],x:number,y:number,z:number){
  const ox=x,oy=z,oz=-y;
  const sx=camera[0]*ox+camera[4]*oy+camera[8]*oz;
  const sy=camera[1]*ox+camera[5]*oy+camera[9]*oz;
  const sz=camera[2]*ox+camera[6]*oy+camera[10]*oz;
  const scale=480/(480-sz);
  return {x:sx*scale,y:sy*scale,z:sz};
}

function lowerCorner(next:{y:number;z:number;absX:number;sign:GeomCorner},best:{y:number;z:number;absX:number;sign:GeomCorner}){
  const close=(a:number,b:number)=>Math.abs(a-b)<0.05;
  if(next.y>best.y+0.05)return true;
  if(!close(next.y,best.y))return false;
  if(next.z>best.z+0.05)return true;
  if(!close(next.z,best.z))return false;
  if(next.absX<best.absX-0.05)return true;
  if(!close(next.absX,best.absX))return false;
  return next.sign[0]<best.sign[0];
}

function cssMatrix(qx:number,qy:number,qz:number,qw:number){
  const {m00,m01,m02,m10,m11,m12,m20,m21,m22}=cssRotation(qx,qy,qz,qw);
  return [m00,-m01,m02,0,-m10,m11,-m12,0,m20,-m21,m22,0,0,0,0,1];
}

function cssRotation(qx:number,qy:number,qz:number,qw:number){
  const x=-qx,y=-qy,z=-qz,w=qw;
  const x2=x+x,y2=y+y,z2=z+z;
  const xx=x*x2,xy=x*y2,xz=x*z2;
  const yy=y*y2,yz=y*z2,zz=z*z2;
  const wx=w*x2,wy=w*y2,wz=w*z2;
  return {
    m00:1-(yy+zz),m01:xy+wz,m02:xz-wy,
    m10:xy-wz,m11:1-(xx+zz),m12:yz+wx,
    m20:xz+wy,m21:yz-wx,m22:1-(xx+yy),
  };
}
