import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-scope-'));
const result=await build({
  stdin:{contents:"export {NativeAuthoring} from './native-authoring';export {NativeExplorerHosts} from './native-parts';export {parameterGroups,parameterScopes,parameterTargets} from './native-parameter-scope';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},
  bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],
  plugins:[{name:'fixture',setup(builder){
    builder.onResolve({filter:/^@tauri-apps\/api\/(core|menu)$/},()=>({path:'native',namespace:'fixture'}));
    builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=(...args)=>globalThis.__scopeInvoke(...args);export class Channel{}export class Menu{}',loader:'js'}));
  }}],
});
const file=path.join(directory,'scope.mjs');
await writeFile(file,result.outputFiles[0].text);
const dom=new JSDOM('<div id="root"></div><div id="host"></div>',{url:'https://cadpad.test'});
for(const key of ['window','document','navigator','HTMLElement','Node','Event','MouseEvent','KeyboardEvent','CustomEvent','localStorage'])Object.defineProperty(globalThis,key,{value:key==='window'?dom.window:dom.window[key],configurable:true});
globalThis.IS_REACT_ACT_ENVIRONMENT=true;
const {createRoot}=await import('react-dom/client');
const {NativeAuthoring,NativeExplorerHosts,parameterGroups,parameterScopes,parameterTargets}=await import(pathToFileURL(file));
test.after(()=>rm(directory,{recursive:true,force:true}));

const parameter=value=>({value,unit:'mm',minimum:1,maximum:90});
const model=()=>({
  name:'Press',
  parameters:{screw_d:parameter(16),collar_d:parameter(22),arm:parameter(58),bore_d:{expression:'screw_d + 1mm',unit:'mm'},gap:parameter(4),spare:parameter(3),mm:parameter(1)},
  generators:{'gen:ribs':{inputs:{height:{parameter:'arm'}}}},
  parts:[
    {id:'part:screw',name:'Screw',features:[{id:'feat:core',kind:'cylinder',params:{diameter:'screw_d',at:[0,0,'max(collar_d, 10mm)/2']}}]},
    {id:'part:nut',name:'Nut',features:[{id:'feat:bore',kind:'cylinder',params:{diameter:'bore_d'}}]},
    {id:'part:arm',name:'Arm',features:[{id:'feat:arm',kind:'generator',params:{generator:'gen:ribs'}}]},
    {id:'part:pin',name:'Pin',features:[{id:'feat:gap',kind:'cylinder',params:{height:9}}]},
  ],
  occurrences:[['screw','Screw'],['nut','Nut'],['arm','Arm'],['pin','Pin']].map(([id,name])=>({id:`occ:${id}`,name,part:`part:${id}`,...(id==='pin'?{pose:{translation:[0,0,'gap']}}:{})})),
});

test('parameters belong to the parts whose expressions read them',()=>{
  const scopes=parameterScopes(model());
  assert.deepEqual(scopes.collar_d,{parts:['part:screw'],shared:false});
  assert.deepEqual(scopes.screw_d,{parts:['part:screw','part:nut'],shared:true},'read through a derived parameter');
  assert.deepEqual(scopes.bore_d,{parts:['part:nut'],shared:false});
  assert.deepEqual(scopes.arm,{parts:['part:arm'],shared:false},'read through a generator input');
  assert.deepEqual(scopes.gap,{parts:[],shared:true},'placements belong to the model; a feature id is not a use');
  assert.deepEqual(scopes.spare,{parts:[],shared:true},'unused parameters stay visible');
  assert.deepEqual(scopes.mm.parts,[],'a unit suffix is not a parameter');
});

test('parameters group under the part that owns them, or the model when shared',()=>{
  assert.deepEqual(parameterGroups(model()),[
    {part:null,names:['screw_d','gap','spare','mm']},
    {part:'part:screw',names:['collar_d']},
    {part:'part:nut',names:['bore_d']},
    {part:'part:arm',names:['arm']},
  ]);
  const document=model();
  document.parts[0].parameter_overrides={screw_d:12};
  assert.deepEqual(parameterGroups(document),parameterGroups(model()),'an override does not move a parameter to the part');
});

test('targets name the feature, property and faces a parameter moves',()=>{
  const targets=parameterTargets(model());
  const diameter=(part,feature)=>({part,feature,kind:'cylinder',property:'diameter',roles:['side']});
  assert.deepEqual(targets.screw_d,[diameter('part:screw','feat:core'),diameter('part:nut','feat:bore')],'read through a derived parameter');
  assert.deepEqual(targets.collar_d,[{part:'part:screw',feature:'feat:core',kind:'cylinder',property:'at'}]);
  assert.deepEqual(targets.arm,[{part:'part:arm',feature:'feat:arm',kind:'generator',property:'height',generated:true}]);
  assert.deepEqual(targets.gap,[{part:'part:pin',occurrence:'occ:pin',property:'position'}]);
  assert.deepEqual(targets.spare,[]);
  const box=parameterTargets({parameters:{w:parameter(3),h:parameter(4)},parts:[{id:'part:block',features:[{id:'feat:block',kind:'box',params:{size:['w','w * 2','h']}}]}]});
  assert.deepEqual(box.w,[{part:'part:block',feature:'feat:block',kind:'box',property:'size x, y',roles:['x_min','x_max','y_min','y_max']}]);
  const ring=parameterTargets({parameters:{od:parameter(30),id:parameter(10)},parts:[{id:'part:ring',features:[{id:'feat:ring',kind:'extrude',params:{profile:{kind:'circle',diameter:'od',holes:[{kind:'circle',diameter:'id'}]},height:4}}]}]});
  assert.deepEqual([ring.od[0].roles,ring.od[0].except],[['side'],['inner']]);
  assert.deepEqual([ring.id[0].roles,ring.id[0].except],[['inner'],undefined]);
  assert.deepEqual(box.h,[{part:'part:block',feature:'feat:block',kind:'box',property:'size z',roles:['bottom','top']}]);
});

test('an override stops the model value at direct reads only',()=>{
  const document=model();
  document.parts[0].parameter_overrides={screw_d:12};
  document.parts[1].parameter_overrides={screw_d:12};
  const targets=parameterTargets(document).screw_d;
  assert.deepEqual(targets.map(target=>[target.part,!!target.overridden]),[['part:screw',true],['part:nut',false]],'a derived parameter keeps the model value');
});

test('hovering or focusing a parameter row says what it drives and dispatches the targets',async()=>{
  const document=model();
  globalThis.__scopeInvoke=async command=>command==='native_document'?{document,document_digest:'d1',parameters:Object.fromEntries(Object.entries(document.parameters).map(([name,value])=>[name,{...value,value:value.value??17}]))}:{};
  const host=dom.window.document.getElementById('host');
  const root=createRoot(dom.window.document.getElementById('root'));
  const events=[];
  const record=event=>events.push(event.detail);
  window.addEventListener('cadpad-native-parameter',record);
  const fire=async(node,type)=>act(async()=>{node.dispatchEvent(new dom.window.MouseEvent(type,{bubbles:true,relatedTarget:dom.window.document.body}));});
  const row=name=>host.querySelector(`[data-parameter="${name}"]`);
  try{
    await act(async()=>root.render(React.createElement(NativeExplorerHosts.Provider,{value:{parameters:host}},React.createElement(NativeAuthoring,{workspace:'w',revision:'r',onEdit:()=>{}}))));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.equal(row('screw_d').querySelector('.parameter-drives').textContent,'Screw · Core · Diameter +1');
    assert.equal(row('gap').querySelector('.parameter-drives').textContent,'Pin · Position');
    assert.equal(row('spare').querySelector('.parameter-drives').textContent,'Not used by any active feature');
    await fire(row('screw_d'),'mouseover');
    assert.deepEqual(events.at(-1).targets.map(target=>[target.part,target.feature]),[['part:screw','feat:core'],['part:nut','feat:bore']]);
    await fire(row('screw_d'),'mouseout');
    assert.equal(events.at(-1).targets,null);
    await act(async()=>{row('gap').querySelector('input').dispatchEvent(new dom.window.Event('focusin',{bubbles:true}));});
    assert.equal(events.at(-1).targets[0].occurrence,'occ:pin');
    await fire(row('screw_d'),'mouseover');
    await fire(row('screw_d'),'mouseout');
    assert.equal(events.at(-1).targets[0].occurrence,'occ:pin','focus applies again once nothing is hovered');
  }finally{window.removeEventListener('cadpad-native-parameter',record);await act(async()=>root.unmount());}
});

test('the Parameters section groups parameters under the part that owns them',async()=>{
  const document=model();
  document.parts.push({id:'part:blank',name:'Blank',features:[]});
  document.occurrences.push({id:'occ:blank',name:'Blank',part:'part:blank'});
  globalThis.__scopeInvoke=async command=>command==='native_document'?{document,document_digest:'d1',parameters:Object.fromEntries(Object.entries(document.parameters).map(([name,value])=>[name,{...value,value:value.value??17}]))}:{};
  const host=dom.window.document.getElementById('host');
  const root=createRoot(dom.window.document.getElementById('root'));
  const committed=[];
  const groups=()=>Object.fromEntries([...host.querySelectorAll('[data-parameter-group]')].map(node=>[node.dataset.parameterGroup,[...node.querySelectorAll('.parameter-header label')].map(label=>label.textContent.toLowerCase())]));
  const sharedToggle=()=>host.querySelector('[data-parameter-group="shared"] .parameter-group-header .export-toggle');
  const select=async instanceId=>act(async()=>{window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{workspace:'w',revision:'r',instanceId}}));});
  const expected={shared:['screw d','gap','spare','mm'],'part:screw':['collar d'],'part:nut':['bore d'],'part:arm':['arm']};
  try{
    await act(async()=>root.render(React.createElement(NativeExplorerHosts.Provider,{value:{parameters:host}},React.createElement(NativeAuthoring,{workspace:'w',revision:'r',onEdit:()=>{},onParameter:(...args)=>committed.push(args)}))));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.deepEqual(groups(),expected,'every part lists the parameters it owns under one shared group');
    assert.equal(sharedToggle().getAttribute('aria-expanded'),'true');
    await act(async()=>{sharedToggle().click();});
    assert.equal(sharedToggle().getAttribute('aria-expanded'),'false');
    assert.deepEqual(groups().shared,[],'collapsing a group hides its parameters');
    assert.deepEqual(groups()['part:screw'],['collar d']);
    await act(async()=>{sharedToggle().click();});
    assert.deepEqual(groups(),expected);
    await select('Screw');
    assert.ok(host.querySelector('[data-parameter-group="part:screw"]').classList.contains('selected'));
    assert.deepEqual(groups(),expected,'selecting a part highlights its group instead of filtering the tree');
    const input=host.querySelector('[data-parameter="collar_d"] input:not([type="range"])');
    await act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,'24');
      input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    await act(async()=>{input.dispatchEvent(new dom.window.Event('focusout',{bubbles:true}));});
    assert.deepEqual(committed.at(-1),['collar_d',24,'mm']);
    await select('Pin');
    assert.deepEqual(groups(),{...expected,'part:pin':['height']},'a part with only literal sizes gets its own group');
    assert.doesNotMatch(host.textContent,/This part has no parameters/);
    await select('Blank');
    assert.equal(host.querySelector('[data-parameter-group="part:blank"]'),null);
    assert.match(host.textContent,/This part has no parameters/);
    await select(null);
    assert.equal(host.querySelector('.parameter-group.selected'),null);
  }finally{await act(async()=>root.unmount());}
});
