import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';
import {GRID_MM_PER_INCH,GroundGrid,gridCameraMetrics,gridSpacing} from '../src/ground-grid.ts';

test('gridSpacing picks nested decimal steps in millimetres and adapts to zoom',()=>{
  const close=gridSpacing(40,800,'mm');
  assert.equal(close.minorMm,0.2);
  assert.equal(close.majorMm,1);
  assert.equal(close.superMm,10);
  assert.ok(close.blend>=0&&close.blend<1);

  const wide=gridSpacing(4000,800,'mm');
  assert.equal(wide.minorMm,20);
  assert.equal(wide.majorMm,100);
  assert.equal(wide.superMm,1000);
});

test('gridSpacing converts inch grids into millimetre world coordinates',()=>{
  const inches=gridSpacing(254,800,'in');
  assert.ok(Math.abs(inches.minorMm-0.2*GRID_MM_PER_INCH)<1e-9);
  assert.ok(Math.abs(inches.majorMm-1*GRID_MM_PER_INCH)<1e-9);
  assert.ok(Math.abs(inches.superMm-10*GRID_MM_PER_INCH)<1e-9);
});

test('gridCameraMetrics handles orthographic and perspective cameras',()=>{
  const ortho=new THREE.OrthographicCamera(-100,100,50,-50,0.1,1000);
  ortho.zoom=2;
  ortho.position.set(10,20,100);
  ortho.lookAt(10,20,0);
  const orthoMetrics=gridCameraMetrics(ortho,new THREE.Vector3(10,20,0));
  assert.equal(orthoMetrics.isOrtho,true);
  assert.equal(orthoMetrics.viewHeight,50);
  assert.equal(orthoMetrics.worldSpan,100);
  assert.equal(orthoMetrics.centerX,10);
  assert.equal(orthoMetrics.centerY,20);
  assert.ok(Math.abs(Math.abs(orthoMetrics.cameraDirZ)-1)<1e-6);
  assert.ok(orthoMetrics.quadSize>orthoMetrics.fadeRadius*2);

  const persp=new THREE.PerspectiveCamera(45,1.5,0.1,1000);
  persp.position.set(0,-100,100);
  persp.lookAt(5,10,0);
  const perspMetrics=gridCameraMetrics(persp,new THREE.Vector3(5,10,0));
  assert.equal(perspMetrics.isOrtho,false);
  assert.equal(perspMetrics.centerX,5);
  assert.equal(perspMetrics.centerY,10);
  assert.ok(perspMetrics.viewHeight>0);
  assert.ok(perspMetrics.quadSize>perspMetrics.fadeRadius*2);
});

test('GroundGrid is non-pickable, supports visibility/theme/unit updates, and cleans up on dispose',()=>{
  const grid=new GroundGrid(()=>new THREE.Vector3(0,0,0));
  assert.equal(grid.visible,true);
  grid.visible=false;
  assert.equal(grid.visible,false);
  grid.setUnit('in');
  grid.setTheme(true);
  const hits:THREE.Intersection[]=[];
  grid.mesh.raycast(new THREE.Raycaster(),hits);
  assert.equal(hits.length,0);
  const scene=new THREE.Scene();
  scene.add(grid.mesh);
  grid.dispose();
  assert.equal(grid.mesh.parent,null);
});
