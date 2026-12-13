import assert from 'node:assert/strict';
import test from 'node:test';
import {dirname,join} from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {readFileSync} from 'node:fs';
import {spawnSync} from 'node:child_process';

function matrices(){
  const file=join(dirname(fileURLToPath(import.meta.url)),'../src/view-cube-math.ts');
  const result=spawnSync(process.execPath,['--experimental-strip-types','--input-type=module','-e',`
    import {cameraToCssMatrix} from ${JSON.stringify(pathToFileURL(file).href)};
    const parse=value=>value.slice('matrix3d('.length,-1).split(',').map(Number);
    const identity=cameraToCssMatrix(0,0,0,1);
    const yaw=cameraToCssMatrix(0,0.70710678118,0,0.70710678118);
    console.log(JSON.stringify({identity:parse(identity),yaw:parse(yaw)}));
  `],{encoding:'utf8'});
  if(result.status!==0)throw new Error(result.stderr||result.stdout||'failed to load view-cube-math');
  return JSON.parse(result.stdout.trim());
}

test('identity camera quaternion maps to a unit CSS matrix',()=>{
  const {identity}=matrices();
  assert.equal(identity.length,16);
  assert.ok(Math.abs(identity[0]-1)<1e-9);
  assert.ok(Math.abs(identity[5]-1)<1e-9);
  assert.ok(Math.abs(identity[10]-1)<1e-9);
  assert.equal(identity[15],1);
  for(const index of [1,2,3,4,6,7,8,9,11,12,13,14])assert.ok(Math.abs(identity[index])<1e-9);
});

test('yaw rotation changes the CSS matrix off the identity',()=>{
  const {identity,yaw}=matrices();
  assert.notDeepEqual(identity,yaw);
  assert.equal(yaw.length,16);
  assert.equal(yaw[15],1);
});


test('each named camera direction makes its cube face point toward the screen',()=>{
  const file=join(dirname(fileURLToPath(import.meta.url)),'../src/view-cube-math.ts');
  const result=spawnSync(process.execPath,['--experimental-strip-types','--input-type=module','-e',`
    import {cameraToCssMatrix} from ${JSON.stringify(pathToFileURL(file).href)};
    import {Matrix4,Quaternion,Vector3} from 'three';
    const directions=[[1,0,0],[-1,0,0],[0,-1,0],[0,1,0],[0,0,1],[0,0,-1]];
    const depths=directions.map(direction=>{
      const q=new Quaternion().setFromRotationMatrix(new Matrix4().lookAt(new Vector3(...direction),new Vector3(),new Vector3(0,0,1)));
      const matrix=cameraToCssMatrix(q.x,q.y,q.z,q.w).slice(9,-1).split(',').map(Number);
      // CSS cube geometry rotates X by -90 degrees before the camera matrix.
      // Its world-space normal is conjugated to CSS's downward Y axis.
      const [x,y,z]=direction;
      return matrix[2]*x-matrix[6]*y+matrix[10]*z;
    });
    console.log(JSON.stringify(depths));
  `],{encoding:'utf8'});
  assert.equal(result.status,0,result.stderr);
  for(const depth of JSON.parse(result.stdout))assert.ok(depth>0.999,`face depth ${depth}`);
});

test('axis arrow size in CSS matches the letter placement',()=>{
  const css=readFileSync(join(dirname(fileURLToPath(import.meta.url)),'../src/style.css'),'utf8');
  const metrics=spawnSync(process.execPath,['--experimental-strip-types','--input-type=module','-e',`
    import {cubeAxisMetrics} from ${JSON.stringify(pathToFileURL(join(dirname(fileURLToPath(import.meta.url)),'../src/view-cube-math.ts')).href)};
    console.log(JSON.stringify(cubeAxisMetrics));
  `],{encoding:'utf8'});
  assert.equal(metrics.status,0,metrics.stderr);
  const {length,head,out}=JSON.parse(metrics.stdout);
  assert.ok(Math.abs(length+head-1)<1e-9,'an axis arrow is one cube edge long');
  assert.match(css,new RegExp(`--axis-len:calc\\(var\\(--cube\\) \\* ${String(length).slice(1)}\\)`));
  assert.match(css,new RegExp(`--axis-head:calc\\(var\\(--cube\\) \\* ${String(head).slice(1)}\\)`));
  assert.match(css,new RegExp(`--axis-out:${out}px`));
  assert.match(css,/\.view-cube-axis-head\{/);
  assert.doesNotMatch(css,/\.view-cube-axis \.head\{/);
});

test('axis letters stay upright and point along Z-up X, Y and Z',()=>{
  const file=join(dirname(fileURLToPath(import.meta.url)),'../src/view-cube-math.ts');
  const result=spawnSync(process.execPath,['--experimental-strip-types','--input-type=module','-e',`
    import {axisAnchor,axisHead,axisLabelPoint,axisRayTransform,axisNeedsFlip,cameraToCssMatrix,cubeAxes,cubeAxisMetrics,geomToWorld} from ${JSON.stringify(pathToFileURL(file).href)};
    import {Matrix4,Quaternion,Vector3} from 'three';
    const parse=value=>value.slice('matrix3d('.length,-1).split(',').map(Number);
    const turn=(step,ray)=>{
      if(!ray)return step;
      const [x,y,z]=step;
      if(ray==='rotateY(90deg)')return [z,y,-x];
      if(ray==='rotateZ(-90deg)')return [y,-x,z];
      throw new Error(ray);
    };
    const world={x:[1,0,0],y:[0,1,0],z:[0,0,1]};
    for(const name of ['x','y','z']){
      const axis=cubeAxes[name];
      const aimed=turn([1,0,0],axisRayTransform(axis.turn));
      if(aimed.some((value,index)=>value!==axis.step[index]))throw new Error(name+' ray misses its geom step');
      const mapped=geomToWorld(...axis.step);
      if(mapped.some((value,index)=>value!==world[name][index]))throw new Error(name+' is not world +'+name.toUpperCase());
    }
    if(geomToWorld(...cubeAxes.corner).some(value=>value>=0))throw new Error('corner is not front-left-bottom');
    const directions={screenshot:[-1,-1,1],front:[0,-1,0],iso:[1,-1,1]};
    const checks=[];
    for(const [view,direction] of Object.entries(directions)){
      const q=new Quaternion().setFromRotationMatrix(new Matrix4().lookAt(new Vector3(...direction),new Vector3(),new Vector3(0,0,1)));
      const camera=parse(cameraToCssMatrix(q.x,q.y,q.z,q.w));
      const project=point=>{
        const oriented=[point[0],point[2],-point[1]];
        const x=camera[0]*oriented[0]+camera[4]*oriented[1]+camera[8]*oriented[2];
        const y=camera[1]*oriented[0]+camera[5]*oriented[1]+camera[9]*oriented[2];
        const z=camera[2]*oriented[0]+camera[6]*oriented[1]+camera[10]*oriented[2];
        const scale=480/(480-z);
        return [x*scale,y*scale];
      };
      const anchor=axisAnchor(q.x,q.y,q.z,q.w,48);
      const corner=anchor.map(value=>value*(24+cubeAxisMetrics.out));
      const origin=project(corner);
      const delta={},point={},back={},head={},pose={};
      const span=48*(cubeAxisMetrics.length+cubeAxisMetrics.head);
      for(const name of ['x','y','z']){
        const step=cubeAxes[name].step;
        const runsBack=axisNeedsFlip(anchor,step);
        const tip=corner.map((value,index)=>value+step[index]*(runsBack?-span:span));
        if(tip.some(value=>Math.abs(value)!==24))throw new Error('Arrow must end at an adjacent corner');
        const screen=project(tip);
        delta[name]=[screen[0]-origin[0],screen[1]-origin[1]];
        back[name]=runsBack;
        head[name]=screen;
        point[name]=axisLabelPoint(q.x,q.y,q.z,q.w,step,48,anchor);
        pose[name]=axisHead(q.x,q.y,q.z,q.w,step,48,anchor);
      }
      checks.push({view,anchor,delta,point,origin,back,head,pose});
    }
    console.log(JSON.stringify(checks));
  `],{encoding:'utf8'});
  assert.equal(result.status,0,result.stderr||result.stdout);
  const checks=JSON.parse(result.stdout);
  const anchorOf=view=>checks.find(check=>check.view===view).anchor;
  assert.deepEqual(anchorOf('screenshot'),[-1,1,1],'reference view keeps the front-left-bottom corner');
  assert.deepEqual(anchorOf('iso'),[1,1,1],'home iso uses the front-right-bottom corner');
  assert.deepEqual(anchorOf('front'),[-1,1,1],'front view keeps the left bottom corner');
  const byView=Object.fromEntries(checks.map(check=>[check.view,check.delta]));
  // CSS Y grows downward. The reference view shows X to the right, Y to the left, Z upward.
  assert.ok(byView.screenshot.x[0]>8,`screenshot X should point right ${JSON.stringify(byView.screenshot)}`);
  assert.ok(byView.screenshot.y[0]<-8,`screenshot Y should point left ${JSON.stringify(byView.screenshot)}`);
  assert.ok(byView.screenshot.z[1]<-8,`screenshot Z should point up ${JSON.stringify(byView.screenshot)}`);
  assert.ok(byView.front.x[0]>12,`front X should point right ${JSON.stringify(byView.front)}`);
  assert.ok(byView.front.z[1]<-12,`front Z should point up ${JSON.stringify(byView.front)}`);
  assert.ok(Math.hypot(...byView.front.y)<6,`front Y should recede ${JSON.stringify(byView.front)}`);
  assert.ok(byView.iso.x[0]<-4&&byView.iso.z[1]<0,`iso axes stay readable ${JSON.stringify(byView.iso)}`);
  const iso=checks.find(check=>check.view==='iso');
  assert.equal(iso.back.x,true,'home iso X points left from the shared corner');
  assert.equal(iso.back.y,false);
  assert.equal(iso.back.z,false);
  assert.deepEqual(checks.find(check=>check.view==='screenshot').back,{x:false,y:false,z:false});
  for(const name of ['x','y','z']){
    const place=iso.point[name];
    const fromTip=Math.hypot(place[0]-iso.head[name][0],place[1]-iso.head[name][1]);
    assert.ok(fromTip<22,`iso ${name} label leaves its arrow (${fromTip.toFixed(1)}px from the head)`);
  }
  for(const view of ['screenshot','front','iso']){
    for(const name of ['x','y','z']){
      const check=checks.find(item=>item.view===view);
      const along=byView[view][name];
      const place=check.point[name];
      const span=Math.hypot(...along);
      const pose=check.pose[name];
      const tip=check.head[name];
      const offset=[place[0]-tip[0],place[1]-tip[1]];
      assert.ok(Math.abs(Math.hypot(...offset)-11)<0.05);
      if(pose.points)assert.ok((offset[0]*along[0]+offset[1]*along[1])/span>10.95,`${view} ${name} label should extend past the tip`);
      assert.ok(Math.hypot(pose.x-tip[0],pose.y-tip[1])<0.05,`${view} ${name} head misses the tip`);
      if(pose.length<=1.5){
        assert.equal(pose.points,'',`${view} ${name} edge-on head should be hidden`);
        continue;
      }
      const verts=pose.points.split(' ').map(pair=>pair.split(',').map(Number));
      assert.equal(verts.length,3,`${view} ${name} head should be a triangle`);
      const [apex,b1,b2]=verts;
      assert.ok(Math.hypot(apex[0]-tip[0],apex[1]-tip[1])<0.05,`${view} ${name} polygon apex misses the tip`);
      const mid=[(b1[0]+b2[0])/2,(b1[1]+b2[1])/2];
      const polyAngle=Math.atan2(apex[1]-mid[1],apex[0]-mid[0])*180/Math.PI;
      const expected=Math.atan2(along[1],along[0])*180/Math.PI;
      let diff=Math.abs(polyAngle-expected)%360;
      if(diff>180)diff=360-diff;
      assert.ok(diff<1,`${view} ${name} head points ${polyAngle.toFixed(1)}°, line points ${expected.toFixed(1)}°`);
    }
  }
});
