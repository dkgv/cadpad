import test from 'node:test';
import assert from 'node:assert/strict';
import {placeCallouts} from '../src/callout-layout.ts';

test('a callout sits above its point with a stem that reaches it',()=>{
  const [place]=placeCallouts([{x:200,y:150,w:60,h:20}],400);
  assert.equal(place.x,200);
  assert.equal(place.y+20+place.stem,150);
  assert.ok(place.stem>0);
});
test('callouts on nearby points do not overlap and stay inside the canvas',()=>{
  const requests=[{x:10,y:200,w:80,h:20},{x:14,y:204,w:80,h:20},{x:12,y:202,w:80,h:20}];
  const places=placeCallouts(requests,300);
  places.forEach((a,i)=>{
    assert.ok(a.x-40>=0);
    assert.equal(a.y+20+a.stem,requests[i].y);
    for(const b of places.slice(i+1))assert.ok(Math.abs(a.y-b.y)>=20);
  });
});
