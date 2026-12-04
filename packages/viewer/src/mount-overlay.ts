import * as THREE from 'three';

type Vec3=[number,number,number];
/** The `mount_fit` solver's seat, in A's model coordinates. */
export interface MountSeat {
  rotation:[Vec3,Vec3,Vec3];translation:Vec3;normal:Vec3;
  face_a:string;face_b:string;
  holes_a:Vec3[][];holes_b:Vec3[][];
  bolts:{at:Vec3;clearance:number}[];
  bolt_diameter:number;
}
export const MOUNT_COLORS={holeA:'#2f6fd0',holeB:'#d98a1c',fits:'#2f9e64',misses:'#e5484d'};

/** B's model coordinates into A's, as a matrix. */
export function seatMatrix(seat:MountSeat){
  const [r,t]=[seat.rotation,seat.translation];
  return new THREE.Matrix4().set(r[0][0],r[0][1],r[0][2],t[0],r[1][0],r[1][1],r[1][2],t[1],r[2][0],r[2][1],r[2][2],t[2],0,0,0,1);
}

/**
 * Both opening patterns as outlines on the seated face, and one bolt per
 * pairing along the face normal: green where it passes, red where it misses.
 * Drawn over the parts so hidden holes stay visible.
 */
export function mountOverlay(seat:MountSeat){
  const group=new THREE.Group();group.renderOrder=20;
  const owned:{dispose():void}[]=[];
  const outline=(points:Vec3[],color:string)=>{
    if(points.length<2)return;
    const geometry=new THREE.BufferGeometry().setFromPoints(points.map(p=>new THREE.Vector3(...p)));
    const material=new THREE.LineBasicMaterial({color,depthTest:false,transparent:true});
    const line=new THREE.LineLoop(geometry,material);line.renderOrder=21;group.add(line);owned.push(geometry,material);
  };
  seat.holes_a.forEach(points=>outline(points,MOUNT_COLORS.holeA));
  seat.holes_b.forEach(points=>outline(points,MOUNT_COLORS.holeB));
  // Without a bolt size, draw a bolt slightly smaller than the smallest opening.
  const smallest=Math.min(...[...seat.holes_a,...seat.holes_b].map(points=>{
    const box=new THREE.Box3().setFromPoints(points.map(p=>new THREE.Vector3(...p)));const size=box.getSize(new THREE.Vector3());
    return Math.max(size.x,size.y,size.z);
  }).filter(Number.isFinite),10);
  const diameter=seat.bolt_diameter>0?seat.bolt_diameter:smallest*.6;
  const normal=new THREE.Vector3(...seat.normal).normalize();
  const turn=new THREE.Quaternion().setFromUnitVectors(new THREE.Vector3(0,1,0),normal);
  const worst=seat.bolts.reduce((low,bolt,index)=>bolt.clearance<seat.bolts[low].clearance?index:low,0);
  const shaft=new THREE.CylinderGeometry(diameter/2,diameter/2,diameter*4,24);owned.push(shaft);
  seat.bolts.forEach((bolt,index)=>{
    const color=bolt.clearance<0?MOUNT_COLORS.misses:MOUNT_COLORS.fits;
    const material=new THREE.MeshBasicMaterial({color,depthTest:false,transparent:true,opacity:index===worst?.9:.7});owned.push(material);
    const mesh=new THREE.Mesh(shaft,material);
    mesh.quaternion.copy(turn);mesh.position.set(...bolt.at);mesh.renderOrder=22;group.add(mesh);
  });
  return {group,dispose:()=>owned.forEach(item=>item.dispose())};
}
