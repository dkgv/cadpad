import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';
import {OrbitPivot} from '../src/orbit-pivot.ts';

const cameras={
  orthographic:()=>new THREE.OrthographicCamera(-10,10,10,-10,0.1,100),
  perspective:()=>new THREE.PerspectiveCamera(50,1,0.1,100),
};
function scene(camera:THREE.OrthographicCamera|THREE.PerspectiveCamera){
  const target=new THREE.Vector3(0,0,0);
  camera.up.set(0,0,1);camera.position.set(20,-20,20);camera.lookAt(target);
  camera.updateProjectionMatrix();camera.updateMatrixWorld();
  return {camera,target,orbit:new OrbitPivot()};
}
/** What the controls do on a rotate: swing the camera about the target, then report the change. */
function step({camera,target,orbit}:ReturnType<typeof scene>){
  const offset=camera.position.clone().sub(target).applyAxisAngle(new THREE.Vector3(0,0,1),0.2);
  offset.applyAxisAngle(new THREE.Vector3().crossVectors(camera.up,offset).normalize(),0.05);
  camera.position.copy(target).add(offset);camera.lookAt(target);camera.updateMatrixWorld();
  orbit.change(camera,target);
}
function assertFixed(camera:THREE.Camera,point:THREE.Vector3,before:THREE.Vector3){
  const now=point.clone().project(camera);
  assert.ok(Math.hypot(now.x-before.x,now.y-before.y)<1e-6,`moved from ${before.x},${before.y} to ${now.x},${now.y}`);
}
const forwardDepth=(camera:THREE.Camera,point:THREE.Vector3)=>point.dot(camera.getWorldDirection(new THREE.Vector3()));

for(const [name,create] of Object.entries(cameras)){
  test(`${name} orbit keeps the picked point fixed on screen`,()=>{
    const view=scene(create()),hit=new THREE.Vector3(4,1,2);
    const position=view.camera.position.clone(),before=hit.clone().project(view.camera);
    view.orbit.begin(view.camera,view.target,hit);
    assert.deepEqual(view.camera.position,position);
    for(let i=0;i<5;i++){step(view);assertFixed(view.camera,hit,before);}
    assert.ok(view.camera.position.distanceTo(position)>1);
    assert.ok(view.orbit.center(view.target).length()<1e-9);
  });
}

test('orthographic orbit holds the target at the home depth',()=>{
  const view=scene(cameras.orthographic()),home=view.target.clone();
  view.orbit.begin(view.camera,view.target,new THREE.Vector3(4,1,2));
  for(let i=0;i<5;i++){
    step(view);
    assert.ok(Math.abs(forwardDepth(view.camera,view.target)-forwardDepth(view.camera,home))<1e-9);
  }
});

test('a pan is left alone and replaces the center',()=>{
  const view=scene(cameras.orthographic());
  view.orbit.begin(view.camera,view.target,new THREE.Vector3(4,1,2));
  step(view);
  const pan=new THREE.Vector3(1,2,3);
  view.camera.position.add(pan);view.target.add(pan);view.camera.updateMatrixWorld();
  const position=view.camera.position.clone(),target=view.target.clone();
  view.orbit.change(view.camera,view.target);
  assert.deepEqual(view.camera.position,position);
  assert.deepEqual(view.target,target);
  assert.deepEqual(view.orbit.center(view.target),target);
});

for(const [name,create] of Object.entries(cameras)){
  test(`${name} empty drag after a component drag orbits the original center`,()=>{
    const view=scene(create()),home=view.target.clone();
    view.orbit.begin(view.camera,view.target,new THREE.Vector3(4,1,2));
    for(let i=0;i<3;i++)step(view);
    view.orbit.end();
    assert.ok(view.target.distanceTo(home)>0.1);
    const before=home.clone().project(view.camera);
    view.orbit.begin(view.camera,view.target,null);
    for(let i=0;i<3;i++){step(view);assertFixed(view.camera,home,before);}
  });
}

/** What the controls do on a wheel step: scale the view about the target, then report the change. */
function zoomStep({camera,target,orbit}:ReturnType<typeof scene>,scale:number,hit:THREE.Vector3|null){
  orbit.beginZoom(camera,target,hit);
  if(camera instanceof THREE.OrthographicCamera){camera.zoom/=scale;camera.updateProjectionMatrix();}
  else camera.position.sub(target).multiplyScalar(scale).add(target);
  camera.updateMatrixWorld();orbit.change(camera,target);orbit.end();
}
for(const [name,create] of Object.entries(cameras)){
  test(`${name} zoom keeps the hovered point fixed and the original center`,()=>{
    const view=scene(create()),hit=new THREE.Vector3(4,1,2),before=hit.clone().project(view.camera);
    for(const scale of [0.8,0.8,0.8,1.25,0.7]){zoomStep(view,scale,hit);assertFixed(view.camera,hit,before);}
    assert.ok(view.target.length()>0.1);
    assert.ok(view.orbit.center(view.target).length()<1e-9);
  });
  test(`${name} zoom over empty space keeps a visible center fixed`,()=>{
    const view=scene(create()),home=view.target.clone();
    zoomStep(view,0.8,new THREE.Vector3(4,1,2));
    const before=home.clone().project(view.camera);
    assert.ok(Math.hypot(before.x,before.y)>0.01);
    zoomStep(view,0.9,null);assertFixed(view.camera,home,before);
  });
  test(`${name} zoom over empty space uses the view center once the center is off screen`,()=>{
    const view=scene(create()),hit=new THREE.Vector3(4,1,2);
    for(let i=0;i<20;i++)zoomStep(view,0.8,hit);
    const target=view.target.clone();
    zoomStep(view,1.25,null);
    assert.ok(view.target.distanceTo(target)<1e-9);
  });
}
