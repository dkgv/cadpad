import * as THREE from 'three';
export type Vec3=[number,number,number];
export type Quaternion=[number,number,number,number];
export interface Pose {position:Vec3;quaternion:Quaternion}
export interface RequirementMove {op:'rotate'|'translate';parts:string[];axis?:'x'|'y'|'z'|[number,number,number];origin?:Vec3;angle_deg?:number;vector?:Vec3}
export interface JointState {id:string;parent:string|null;child:string;kind:'fixed'|'prismatic'|'revolute'|'screw'|'path';coordinate:number;unit:string;limits:[number,number]|null;axis_world:Vec3;origin_mm:Vec3;drivable?:boolean;path?:{length_m:number;closed:boolean;frame_rule:string;samples:PathSample[]}}
export interface CollisionPolicy {accuracy:string;clearance_m:number;backoff_m:number;coverage_method:string;ignored_pairs:[string,string][]}
export interface SimulationFrame {tick:number;time_s:number;poses:Record<string,Pose>}
export interface MotionSnapshot {simulation_unavailable_reason?:string|null;joint_issues?:string[];workspace_id:string;revision:string;pose_version:number;mode:'manipulate'|'simulate';simulation?:{external_loads?:Record<string,{force_n:Vec3;torque_nm:Vec3}>;timestep_s:number;accuracy:string;mass_kg:Record<string,number>;previous:SimulationFrame;current:SimulationFrame};cad_units:'mm';collision_checked:boolean;constraints?:{position_error_m:number;axis_error_rad:number;max_normalized_residual:number;length_tolerance_m:number;angle_tolerance_rad:number;path_certified:boolean;continuation_steps:number};collision?:CollisionPolicy|null;actor?:string|null;poses:Record<string,Pose>;joints:JointState[]}
export interface PathSample {coordinate_m:number;position_mm:Vec3}
const vector=(value:Vec3)=>new THREE.Vector3(...value);
/** Apply the worker-normalized requirement moves to a fresh set of world poses. */
export function applyRequirementMoves(poses:Record<string,Pose>,names:Record<string,string>,moves:RequirementMove[]):Record<string,Pose>{
  const out:Record<string,Pose>=Object.fromEntries(Object.entries(poses).map(([id,pose])=>[id,{position:[...pose.position] as Vec3,quaternion:[...pose.quaternion] as Quaternion}]));
  for(const move of moves){
    const axis=move.axis==='x'?new THREE.Vector3(1,0,0):move.axis==='y'?new THREE.Vector3(0,1,0):move.axis==='z'?new THREE.Vector3(0,0,1):Array.isArray(move.axis)?new THREE.Vector3(...move.axis).normalize():null;
    const rotation=move.op==='rotate'&&axis?new THREE.Quaternion().setFromAxisAngle(axis,(move.angle_deg??0)*Math.PI/180):null;
    const origin=new THREE.Vector3(...(move.origin??[0,0,0]));
    for(const [instance,name] of Object.entries(names)){
      if(!move.parts.includes(name))continue;
      const pose=out[instance];if(!pose)continue;
      const position=new THREE.Vector3(...pose.position),quaternion=new THREE.Quaternion(...pose.quaternion);
      if(move.op==='rotate'&&rotation){position.sub(origin).applyQuaternion(rotation).add(origin);quaternion.premultiply(rotation).normalize();}
      else if(move.op==='translate'&&move.vector)position.add(new THREE.Vector3(...move.vector));
      out[instance]={position:position.toArray() as Vec3,quaternion:quaternion.toArray() as Quaternion};
    }
  }
  return out;
}
/** Display-only interpolation of adjacent authoritative ticks. Exact queries use
 * snapshot.poses and its pose_version, never these intermediate render poses. */
export function interpolateSimulation(snapshot:MotionSnapshot,alpha:number):Record<string,Pose>{
  const simulation=snapshot.simulation;
  if(snapshot.mode!=='simulate'||!simulation||simulation.current.tick!==simulation.previous.tick+1)return snapshot.poses;
  const fraction=Number.isFinite(alpha)?Math.max(0,Math.min(1,alpha)):1;
  const poses:Record<string,Pose>={};
  for(const [id,current] of Object.entries(simulation.current.poses)){
    const previous=simulation.previous.poses[id];if(!previous){poses[id]=current;continue;}
    poses[id]={position:vector(previous.position).lerp(vector(current.position),fraction).toArray() as Vec3,quaternion:new THREE.Quaternion(...previous.quaternion).slerp(new THREE.Quaternion(...current.quaternion),fraction).normalize().toArray() as Quaternion};
  }
  return poses;
}
