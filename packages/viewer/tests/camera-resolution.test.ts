import test from 'node:test';
import assert from 'node:assert/strict';
import {BUSY_MS,CameraResolution,LATE_FRAME_MS,SETTLE_MS} from '../src/camera-resolution.ts';

function setup(ratio=2){
  const state={ratio,redraws:0};
  const resolution=new CameraResolution(()=>({getPixelRatio:()=>state.ratio,setPixelRatio:value=>{state.ratio=value;}}),()=>{state.redraws++;});
  return {state,resolution};
}

test('frames that arrive on time keep the full resolution',()=>{
  const {state,resolution}=setup();
  for(let time=0;time<500;time+=16)resolution.frame(time,time+16);
  assert.equal(state.ratio,2);assert.equal(resolution.restore(),false);
});

test('a late frame lowers the resolution until the camera is still',context=>{
  context.mock.timers.enable({apis:['setTimeout']});
  const {state,resolution}=setup();
  resolution.frame(0,LATE_FRAME_MS+1);assert.equal(state.ratio,1);
  context.mock.timers.tick(SETTLE_MS-1);
  resolution.frame(200,201);
  context.mock.timers.tick(SETTLE_MS-1);assert.equal(state.ratio,1,'each camera frame puts off the sharpening');
  context.mock.timers.tick(1);assert.equal(state.ratio,2);assert.equal(state.redraws,1);
  // The next move starts low while the machine counts as busy, and in full after that.
  resolution.frame(1000,1001);assert.equal(state.ratio,1);
  assert.equal(resolution.restore(),true);assert.equal(state.ratio,2);
  resolution.frame(BUSY_MS*2,BUSY_MS*2+1);assert.equal(state.ratio,2);
  context.mock.timers.tick(SETTLE_MS*2);assert.equal(state.redraws,1,'an explicit restore cancels the pending redraw');
});

test('a display without extra pixels is left alone',()=>{
  const {state,resolution}=setup(1);
  resolution.frame(0,1000);
  assert.equal(state.ratio,1);assert.equal(resolution.restore(),false);
});
