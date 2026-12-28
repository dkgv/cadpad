import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from 'three';
import {RebuildIndicator} from '../src/rebuild-indicator.ts';

test('the rebuild tint follows part visibility, hides for captures and leaves no trace',()=>{
  const part=new THREE.Mesh(new THREE.BoxGeometry(),new THREE.MeshBasicMaterial());
  const indicator=new RebuildIndicator();
  assert.equal(indicator.add(part),true);
  const overlay=part.children[0];
  assert.equal((overlay as THREE.Mesh).geometry,part.geometry,'the model buffers are shared');

  indicator.sync();
  assert.equal(overlay.visible,true);
  // The CAD viewer hides faces through their material.
  part.material.visible=false;indicator.sync();
  assert.equal(overlay.visible,false);
  part.material.visible=true;indicator.setHidden(true);
  assert.equal(overlay.visible,false);
  indicator.setHidden(false);
  assert.equal(overlay.visible,true);

  indicator.dispose();
  assert.equal(part.children.length,0);
});
