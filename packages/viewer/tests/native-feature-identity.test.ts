import test from 'node:test';
import assert from 'node:assert/strict';
import * as THREE from 'three';
import type {Entity,Part} from '../src/index.ts';
import {featureIdentitiesForEntity,resolveNativeFeatureTarget,resolveNativeParameterTargets} from '../src/feature-identity.ts';
import {retainSceneSelection} from '../src/entities.ts';
import {PickGeometry,pickTopology} from '../src/picking.ts';

const mesh=(faces:string[],edges:string[]=[])=>({buffers:{},face_ids:faces,edge_ids:edges});
function published(fields:Partial<Part>&Pick<Part,'instance_id'|'name'>):Part{
  const {mesh:surface,...rest}=fields;
  return {
    id:fields.instance_id,
    position:[0,0,0],
    bounds:{min:[0,0,0],max:[1,1,1],size:[1,1,1]},
    volume:1,
    area:1,
    mesh:mesh(['face:0']),
    ...rest,
    ...(surface?{mesh:surface}:{}),
  } as Part;
}

const bladeA=published({
  instance_id:'blade',name:'blade',position:[0,0,0],
  native:{part:'part:blade',occurrence:'occ:blade'},
  mesh:mesh(['face:0','face:1','face:2']),
  features:{'feat:blade/end':['face:0'],'feat:blade/side':['face:1','face:2']},
});
const bladeB=published({
  id:'blade#2',instance_id:'blade#2',name:'blade#2',position:[10,0,0],
  native:{part:'part:blade',occurrence:'occ:blade[1]'},
  mesh:mesh(['face:0','face:1','face:2']),
  features:{'feat:blade/end':['face:0'],'feat:blade/side':['face:1','face:2']},
});
const hub=published({
  instance_id:'hub',name:'hub',
  native:{part:'part:hub',occurrence:'occ:hub'},
  mesh:mesh(['face:0','face:1','face:2'],['edge:0']),
  features:{'feat:hub/side':['face:0'],'feat:bore/wall':['face:1'],'feat:bore/top':['face:2'],'top':['face:2'],'feat:old/wall':['face:9']},
  resolved_references:{'ref:bore':['face:1']},
});
const model=[hub,bladeA,bladeB];

test('native feature targets resolve exact published roles on nested and rotated occurrences',()=>{
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:blade',feature:'feat:blade',role:'end'}),{
    stale:false,
    entities:[
      {revision:'r3',instance_id:'blade',entity_id:'face:0'},
      {revision:'r3',instance_id:'blade#2',entity_id:'face:0'},
    ],
  });
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'blade#2',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'blade#2',entity_id:'face:0'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'occ:blade[1]',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'blade#2',entity_id:'face:0'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{occurrence:'occ:blade[1]',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'blade#2',entity_id:'face:0'},
  ]);
  // A feature without a role is the union of its published roles, per occurrence.
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'blade#2',feature:'feat:blade'}).entities,[
    {revision:'r3',instance_id:'blade#2',entity_id:'face:0'},
    {revision:'r3',instance_id:'blade#2',entity_id:'face:1'},
    {revision:'r3',instance_id:'blade#2',entity_id:'face:2'},
  ]);
  // Unresolved or stale targets return no entities instead of falling back to parts[0] or part:0.
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:missing',feature:'feat:blade',role:'end'}).entities,[]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:blade',feature:'feat:blade',role:'missing'}).entities,[]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:blade',feature:'feat:blade',role:'end',revision:'r2'}),{stale:true,entities:[]});
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:blade',feature:'feat:blade',role:'end',workspace:'ws-other'},'ws-a'),{stale:true,entities:[]});
});

test('same-named occurrences keep distinct occurrence identities and are never collapsed to the first part',()=>{
  const shared={mesh:mesh(['face:0']),features:{'feat:blade/end':['face:0']}};
  const left=published({instance_id:'occ:left',name:'blade',native:{part:'part:blade',occurrence:'occ:left'},...shared});
  const right=published({instance_id:'occ:right',name:'blade',native:{part:'part:blade',occurrence:'occ:right'},...shared});
  const parts=[left,right];
  assert.deepEqual(resolveNativeFeatureTarget(parts,'r3',{part:'blade',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'occ:left',entity_id:'face:0'},
    {revision:'r3',instance_id:'occ:right',entity_id:'face:0'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(parts,'r3',{part:'part:blade',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'occ:left',entity_id:'face:0'},
    {revision:'r3',instance_id:'occ:right',entity_id:'face:0'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(parts,'r3',{occurrence:'occ:right',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'occ:right',entity_id:'face:0'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(parts,'r3',{part:'occ:left',feature:'feat:blade',role:'end'}).entities,[
    {revision:'r3',instance_id:'occ:left',entity_id:'face:0'},
  ]);
});

test('feature, role, reference and repair-candidate highlights resolve exact identity and stale geometry clears',()=>{
  const candidate={part:'part:hub',feature:'feat:bore',role:'wall'};
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',candidate).entities,[{revision:'r3',instance_id:'hub',entity_id:'face:1'}]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',feature:'feat:bore',role:'floor'}).entities,[]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',feature:'feat:old',role:'wall'}).entities,[]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',feature:'feat:bore'}).entities,[
    {revision:'r3',instance_id:'hub',entity_id:'face:1'},
    {revision:'r3',instance_id:'hub',entity_id:'face:2'},
  ]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',feature:'top'}).entities,[{revision:'r3',instance_id:'hub',entity_id:'face:2'}]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',reference:'ref:bore'}).entities,[{revision:'r3',instance_id:'hub',entity_id:'face:1'}]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub'}).entities,[{revision:'r3',instance_id:'hub',entity_id:'part:0'}]);
  assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:unknown',feature:'feat:bore'}).entities,[]);

  assert.deepEqual(featureIdentitiesForEntity(hub,'face:1'),[{feature:'feat:bore',role:'wall'}]);
  assert.deepEqual(featureIdentitiesForEntity(hub,'face:2'),[{feature:'feat:bore',role:'top'},{feature:'top',role:null}]);
  assert.deepEqual(featureIdentitiesForEntity(hub,'part:0'),[]);
  for(const identity of featureIdentitiesForEntity(hub,'face:1')){
    assert.deepEqual(resolveNativeFeatureTarget(model,'r3',{part:'part:hub',...identity}).entities,[
      {revision:'r3',instance_id:'hub',entity_id:'face:1'},
    ]);
  }
});

test('parameter targets fall back from roles to the feature and never fill the whole part',()=>{
  const at=(instance_id:string,entity_id:string)=>({revision:'r3',instance_id,entity_id});
  assert.deepEqual(resolveNativeParameterTargets(model,'r3',[
    {part:'part:hub',feature:'feat:bore',roles:['wall']},
    {part:'part:hub',feature:'feat:bore',roles:['countersink']},
    {part:'part:hub',feature:'feat:missing',roles:['wall']},
    {part:'part:missing',feature:'feat:bore'},
  ]),{stale:false,entities:[at('hub','face:1'),at('hub','face:2')],located:[],resolved:['faces','faces','located',null]});
  assert.deepEqual(resolveNativeParameterTargets(model,'r3',[{part:'part:hub',feature:'feat:missing'}]),{stale:false,entities:[],located:['hub'],resolved:['located']});
  // A placement moves every copy of a patterned occurrence.
  assert.deepEqual(resolveNativeParameterTargets(model,'r3',[{part:'part:blade',occurrence:'occ:blade'}]).entities,[at('blade','part:0'),at('blade#2','part:0')]);
  const arm=published({instance_id:'arm',name:'arm',native:{part:'part:arm'},mesh:mesh(['face:0','face:1']),features:{'feat:arm:rib1/side':['face:1']}});
  assert.deepEqual(resolveNativeParameterTargets([arm],'r3',[{part:'part:arm',feature:'feat:arm',generated:true}]).entities,[at('arm','face:1')]);
  assert.deepEqual(resolveNativeParameterTargets(model,'r3',[{part:'part:hub',revision:'r2'}]),{stale:true,entities:[],located:[],resolved:[]});
  const ring=published({instance_id:'ring',name:'ring',native:{part:'part:ring',occurrence:'occ:frame/occ:ring'},mesh:mesh(['face:0','face:1','face:2']),features:{'feat:ring/side':['face:0','face:1'],'feat:ring/inner':['face:1'],'feat:ring/end':['face:2']}});
  const ids=(target:object)=>resolveNativeParameterTargets([ring],'r3',[{part:'part:ring',feature:'feat:ring',...target}]).entities.map(item=>item.entity_id);
  assert.deepEqual(ids({roles:['side'],except:['inner']}),['face:0'],'an outer diameter leaves the bore alone');
  assert.deepEqual(ids({roles:['inner']}),['face:1']);
  assert.deepEqual(resolveNativeParameterTargets([ring],'r3',[{part:'part:frame',occurrence:'occ:frame'}]).entities,[at('ring','part:0')],'a placement moves nested components');
});

test('ray picking keeps occurrence ids and agrees with resolved feature role entities',()=>{
  const buffers={
    vertices:new Float32Array([-2,-1,0,2,-1,0,2,1,0,-2,1,0]),
    triangles:new Uint32Array([0,1,2,0,2,3]),
    triangles_per_face:new Uint32Array([2]),
    edges:new Float32Array(),
    segments_per_edge:new Uint32Array(),
  };
  const firstGeometry=new PickGeometry(buffers),secondGeometry=new PickGeometry(buffers);
  try{
    const instances=[
      {instance_id:bladeA.instance_id,matrix:new THREE.Matrix4(),geometry:firstGeometry},
      {instance_id:bladeB.instance_id,matrix:new THREE.Matrix4().makeRotationZ(Math.PI).setPosition(5,0,0),geometry:secondGeometry},
    ];
    const camera=new THREE.OrthographicCamera(-10,10,10,-10,0.1,100);
    camera.position.set(0,0,20);camera.lookAt(0,0,0);camera.updateMatrixWorld();
    const first=pickTopology(camera,new THREE.Vector2(0,0),{width:400,height:400},'face',instances);
    const second=pickTopology(camera,new THREE.Vector2(0.5,0),{width:400,height:400},'face',instances);
    assert.deepEqual(first,{instance_id:'blade',entity_id:'face:0'});
    assert.deepEqual(second,{instance_id:'blade#2',entity_id:'face:0'});
    const resolved=resolveNativeFeatureTarget(model,'r3',{part:'part:blade',feature:'feat:blade',role:'end'}).entities;
    assert.ok(first&&resolved.some(entity=>entity.instance_id===first.instance_id&&entity.entity_id===first.entity_id));
    assert.ok(second&&resolved.some(entity=>entity.instance_id===second.instance_id&&entity.entity_id===second.entity_id));
    assert.deepEqual(featureIdentitiesForEntity(bladeB,second.entity_id),[{feature:'feat:blade',role:'end'}]);
  }finally{firstGeometry.dispose();secondGeometry.dispose();}
});

test('selection survives remeshing only when the same revision and exact entity id remain',()=>{
  const scene=(faces:string[])=>({parts:[published({instance_id:'hub',name:'hub',mesh:mesh(faces)})]});
  const selected:Entity={revision:'r1',instance_id:'hub',entity_id:'face:1'};
  assert.deepEqual(retainSceneSelection(scene(['face:1','face:2']),'r1',selected,true),{selection:selected,lost:null,clear:false});
  assert.deepEqual(retainSceneSelection(scene(['face:0','face:2']),'r1',selected,true),{selection:null,lost:selected,clear:true});
  assert.deepEqual(retainSceneSelection(scene(['face:1']),'r2',selected,false),{selection:null,lost:selected,clear:true});
  assert.deepEqual(retainSceneSelection(scene(['face:1']),'r1',selected,true,new Set(['hub'])),{selection:null,lost:selected,clear:true});
  assert.deepEqual(retainSceneSelection(scene(['face:2']),'r1',{revision:'r1',instance_id:'hub',entity_id:'part:0'},true),{selection:{revision:'r1',instance_id:'hub',entity_id:'part:0'},lost:null,clear:false});
  assert.deepEqual(retainSceneSelection(scene(['face:1']),'r1',null,true),{selection:null,lost:null,clear:false});
  assert.deepEqual(retainSceneSelection(scene(['face:1']),'r1',null,false),{selection:null,lost:null,clear:true});
});
