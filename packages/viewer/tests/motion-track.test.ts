import test from 'node:test';
import assert from 'node:assert/strict';
import {motionPosesAt,motionStepAt,type MotionPlan} from '../src/motion-track.ts';

const half=Math.SQRT1_2;
const plan:MotionPlan={id:'0123456789abcdef',workspace_id:'w',revision:'r',title:'Open',assumed:true,duration_s:3,
  steps:[{label:'Turn',start_s:0,end_s:2,axes:[]},{label:'Slide',start_s:2,end_s:3,axes:[]}],
  frames:[
    {time_s:0,poses:{lid:{position:[0,0,0],quaternion:[0,0,0,1]}}},
    {time_s:2,poses:{lid:{position:[0,0,0],quaternion:[0,0,half,half]}}},
    {time_s:3,poses:{lid:{position:[10,0,0],quaternion:[0,0,half,half]}}},
  ]};
const near=(actual:number,expected:number)=>assert.ok(Math.abs(actual-expected)<1e-9,`${actual} != ${expected}`);

test('a motion track eases each step and blends between its samples',()=>{
  const middle=motionPosesAt(plan,1).lid;
  near(2*Math.atan2(middle.quaternion[2],middle.quaternion[3]),Math.PI/4);
  // Eased: a quarter into the step is less than a quarter of the way.
  near(motionPosesAt(plan,2.25).lid.position[0],10*.15625);
  near(motionPosesAt(plan,2).lid.position[0],0);
});
test('times outside a motion hold its ends',()=>{
  assert.deepEqual(motionPosesAt(plan,-1).lid.position,[0,0,0]);
  near(motionPosesAt(plan,99).lid.position[0],10);
  assert.deepEqual([0,1.9,2,3,9].map(time=>motionStepAt(plan,time)),[0,0,1,1,1]);
});
