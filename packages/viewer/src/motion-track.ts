import * as THREE from 'three';
import type {Pose,Quaternion,Vec3} from './motion';

/** A movement planned by `show_motion`: pose tracks for the moved parts only, in the model frame. */
export interface MotionPlan {
  id:string;workspace_id:string;revision:string;title:string;
  /** The assistant's reading of the movement, not a joint the model defines. */
  assumed:boolean;duration_s:number;
  steps:{label:string;start_s:number;end_s:number;axes:{point_mm:Vec3;direction:Vec3}[]}[];
  frames:{time_s:number;poses:Record<string,Pose>}[];
}

export function motionStepAt(plan:MotionPlan,time:number):number{
  const index=plan.steps.findIndex(step=>time<step.end_s);
  return index<0?plan.steps.length-1:index;
}

/** Poses at a moment. Each step eases in and out; poses between samples are blended. */
export function motionPosesAt(plan:MotionPlan,time:number):Record<string,Pose>{
  const step=plan.steps[motionStepAt(plan,time)],length=step.end_s-step.start_s;
  const share=Math.max(0,Math.min(1,(time-step.start_s)/length));
  const eased=step.start_s+length*share*share*(3-2*share);
  const {frames}=plan;
  let low=0,high=frames.length-1;
  while(low<high){const middle=(low+high)>>1;if(frames[middle].time_s<eased)low=middle+1;else high=middle;}
  const next=frames[low],previous=frames[Math.max(0,low-1)],gap=next.time_s-previous.time_s;
  const fraction=gap>0?Math.max(0,Math.min(1,(eased-previous.time_s)/gap)):1;
  const poses:Record<string,Pose>={};
  for(const [id,to] of Object.entries(next.poses)){
    const from=previous.poses[id]??to;
    poses[id]={
      position:new THREE.Vector3(...from.position).lerp(new THREE.Vector3(...to.position),fraction).toArray() as Vec3,
      quaternion:new THREE.Quaternion(...from.quaternion).slerp(new THREE.Quaternion(...to.quaternion),fraction).normalize().toArray() as Quaternion,
    };
  }
  return poses;
}

/**
 * Drawn beside a playing motion: the parts where they started, faint, and the
 * axis of the current step. The meshes share the parts' own geometry.
 */
export function motionOverlay(plan:MotionPlan,parts:THREE.Mesh[],origin:readonly [number,number,number],reach:number){
  const group=new THREE.Group();
  const ghost=new THREE.MeshBasicMaterial({color:'#7d8794',transparent:true,opacity:.16,depthWrite:false});
  const line=new THREE.LineDashedMaterial({color:'#0b9b83',dashSize:reach/30,gapSize:reach/60,depthTest:false,transparent:true});
  const lines:THREE.BufferGeometry[]=[];
  for(const part of parts){
    const copy=new THREE.Mesh(part.geometry,ghost);
    copy.matrixAutoUpdate=false;copy.matrix.copy(part.matrixWorld);copy.raycast=()=>{};group.add(copy);
  }
  const steps=plan.steps.map(step=>{
    const axes=new THREE.Group();axes.visible=false;axes.position.fromArray(origin as unknown as number[]);
    for(const axis of step.axes){
      const point=new THREE.Vector3(...axis.point_mm),along=new THREE.Vector3(...axis.direction).multiplyScalar(reach);
      const geometry=new THREE.BufferGeometry().setFromPoints([point.clone().sub(along),point.clone().add(along)]);
      const drawn=new THREE.Line(geometry,line);drawn.computeLineDistances();drawn.renderOrder=21;drawn.raycast=()=>{};axes.add(drawn);lines.push(geometry);
    }
    group.add(axes);return axes;
  });
  return {
    group,
    show(step:number){steps.forEach((axes,index)=>{axes.visible=index===step;});},
    dispose(){ghost.dispose();line.dispose();for(const geometry of lines)geometry.dispose();},
  };
}
