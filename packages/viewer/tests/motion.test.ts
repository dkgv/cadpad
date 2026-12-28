import test from 'node:test';
import assert from 'node:assert/strict';
import {applyRequirementMoves,type MotionSnapshot} from '../src/motion.ts';
const near=(actual:number[],expected:number[])=>{assert.equal(actual.length,expected.length);actual.forEach((v,i)=>assert.ok(Math.abs(v-expected[i])<1e-9,`${actual} != ${expected}`));};
const scene:MotionSnapshot={workspace_id:'w',revision:'r',pose_version:0,mode:'manipulate',cad_units:'mm',collision_checked:false,poses:{rail:{position:[0,0,0],quaternion:[0,0,0,1]},carriage:{position:[20,0,0],quaternion:[0,0,0,1]},arm:{position:[40,0,0],quaternion:[0,0,0,1]}},joints:[{id:'slide',parent:'rail',child:'carriage',kind:'prismatic',coordinate:0.02,unit:'m',limits:[0,0.08],axis_world:[1,0,0],origin_mm:[0,0,0]},{id:'hinge',parent:'carriage',child:'arm',kind:'revolute',coordinate:0,unit:'rad',limits:[-Math.PI,Math.PI],axis_world:[0,0,1],origin_mm:[30,0,0]}]};
test('requirement replay applies normalized moves to exact published part names without editing the source poses',()=>{
 const poses={door:{position:[1,0,0] as [number,number,number],quaternion:[0,0,0,1] as [number,number,number,number]},frame:{position:[0,5,0] as [number,number,number],quaternion:[0,0,0,1] as [number,number,number,number]}};
 const replayed=applyRequirementMoves(poses,{door:'door',frame:'frame'},[
  {op:'rotate',parts:['door'],axis:'z',origin:[0,0,0],angle_deg:90},
  {op:'translate',parts:['door'],vector:[0,0,4]},
  {op:'translate',parts:['not-a-part'],vector:[100,0,0]},
 ]);
 near(replayed.door.position,[0,1,4]);near(replayed.door.quaternion,[0,0,Math.SQRT1_2,Math.SQRT1_2]);
 near(replayed.frame.position,[0,5,0]);near(poses.door.position,[1,0,0]);
});
test('simulation previews do not teleport and render interpolation uses only adjacent authoritative ticks',async()=>{
 const {interpolateSimulation}=await import('../src/motion.ts');
 const previous={tick:4,time_s:4/120,poses:scene.poses};
 const current={tick:5,time_s:5/120,poses:{...scene.poses,carriage:{position:[40,0,0] as [number,number,number],quaternion:[0,0,1,0] as [number,number,number,number]}}};
 const simulated:MotionSnapshot={...scene,mode:'simulate',poses:current.poses,simulation:{timestep_s:1/120,accuracy:'approximate',mass_kg:{carriage:1},previous,current}};
 const half=interpolateSimulation(simulated,0.5);near(half.carriage.position,[30,0,0]);near(half.carriage.quaternion,[0,0,Math.SQRT1_2,Math.SQRT1_2]);
 near(interpolateSimulation(simulated,-1).carriage.position,[20,0,0]);near(interpolateSimulation(simulated,2).carriage.position,[40,0,0]);
 const skipped={...simulated,simulation:{...simulated.simulation!,current:{...current,tick:8}}};assert.equal(interpolateSimulation(skipped,0.5),skipped.poses);
 assert.equal(simulated.poses.carriage.position[0],40);
});

