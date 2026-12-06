// CPU-only React interaction checks. No browser, WebGL, native app or provider.
import test,{after,before,beforeEach,afterEach} from 'node:test';
import strictAssert,{AssertionError} from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {fileURLToPath,pathToFileURL} from 'node:url';
import path from 'node:path';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import React,{act} from 'react';

// assert formats failures with customInspect disabled, so a failing equal() on a jsdom node
// walks the entire DOM/window graph and can consume tens of GB. Report nodes as short HTML instead.
const brief=value=>dom&&value instanceof dom.window.Node?`<${value.nodeName.toLowerCase()}> ${(value.outerHTML??value.textContent??'').slice(0,300)}`:value;
const assert=new Proxy(strictAssert,{get(target,key){
  if(!['equal','strictEqual','notEqual','notStrictEqual'].includes(key))return target[key];
  const want=!key.startsWith('not');
  return function guarded(actual,expected,message){if(Object.is(actual,expected)!==want)throw new AssertionError({actual:brief(actual),expected:brief(expected),operator:key,message,stackStartFn:guarded});};
}});
const repo=fileURLToPath(new URL('../../../',import.meta.url));
let directory,App,Workbench,docking,createRoot,dom,root,harness;
const fixture=()=>({workspace_id:'workspace-1',revision:'r1',name:'Rail assembly',dirty:true,saved_revision:null,external_tracking:false,activity:[],recordings:[],
  files:['model.py','parts/rail.py','parts/carriage.py'],assets:{'bracket.step':'abc123fingerprint'},entry_point:'model.py',
  parameters:{rail_length:{value:200,unit:'mm',minimum:140,maximum:1000,description:'Length of the rail'}},
  model:{parts:['rail','carriage'].map(name=>({id:name,instance_id:name,name,position:[0,0,0],bounds:{min:[0,0,0],max:[200,30,10],size:[200,30,10]},volume:6000,area:1000,mesh:{buffers:{},face_ids:[],edge_ids:[]}})),annotations:[{id:'mounting_spacing',kind:'distance',part:'rail',start:[-60,0,5],end:[60,0,5],value:120,label:'Mount spacing'}]},
  motion:{workspace_id:'workspace-1',revision:'r1',pose_version:0,actor:'local-user',mode:'manipulate',joints:[{id:'slide',kind:'prismatic',unit:'m',coordinate:.05,limits:[0,.15],drivable:true}],poses:{},collision:{clearance_m:.001,ignored_pairs:[]},collision_checked:true}});
const active=element=>!element.closest('[hidden],dialog:not([open])')&&!element.closest('details:not([open])');
const button=text=>[...document.querySelectorAll('button')].find(b=>(b.querySelector('.explorer-part-caption>span')?.textContent||b.textContent).trim()===text&&active(b));
const modelOption=value=>[...document.querySelectorAll('.searchable-select-option')].find(option=>option.dataset.value===value);
async function chooseModel(trigger,value){await click(trigger);const option=modelOption(value);assert.ok(option,`Expected model option ${value}`);await click(option);}
async function click(element){assert.ok(element,'Expected control to exist');await act(async()=>{element.click();await new Promise(resolve=>setTimeout(resolve,5));});}
async function expandModelFolders(...names){
  let parent=document.querySelector('[aria-label="Indexed models"]');
  for(const name of names){
    const summary=[...parent.querySelectorAll(':scope > ul > li > details > summary')].find(item=>item.textContent===name);
    assert.ok(summary,`Expected model folder ${name}`);
    parent=summary.parentElement;
    if(!parent.open)await click(summary);
  }
}
const motionIcon={Move:'tab-motion',Simulation:'tab-motion',Physics:'tab-physics',Requirements:'tab-tests'};
async function chooseMotionTask(title){const icon=document.getElementById(motionIcon[title]);if(icon.getAttribute('aria-expanded')!=='true')await click(icon);}
async function openMotion(){const panel=document.getElementById('panel-motion');if(panel.hidden)await chooseMotionTask(panel.getAttribute('aria-label'));}
async function openMotionSection(title){await click([...document.querySelectorAll('#panel-motion .motion-disclosure>summary')].find(summary=>summary.textContent.startsWith(title)));}
async function flush(ms=5){await act(async()=>{await new Promise(resolve=>setTimeout(resolve,ms));});}
async function setValue(element,value,event='input'){
  await act(async()=>{
    if(element.getAttribute('contenteditable')==='true'){
      // Contenteditable editors (requirements and assistant composer): clear when empty or plain text, keep chips when appending.
      if(!value||!element.querySelector('.req-chip'))element.replaceChildren();
      if(value){
        const node=dom.window.document.createTextNode(value);element.append(node);
        const range=dom.window.document.createRange();range.setStart(node,value.length);range.collapse(true);
        dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
      }
      element.dispatchEvent(new dom.window.Event('input',{bubbles:true}));await new Promise(resolve=>setTimeout(resolve,10));return;
    }
    const proto=element instanceof dom.window.HTMLTextAreaElement?dom.window.HTMLTextAreaElement.prototype:element instanceof dom.window.HTMLSelectElement?dom.window.HTMLSelectElement.prototype:dom.window.HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto,'value').set.call(element,value);
    element.dispatchEvent(new dom.window.Event(event,{bubbles:true}));await new Promise(resolve=>setTimeout(resolve,10));
  });
}

before(async()=>{
  await mkdir(path.join(repo,'target'),{recursive:true});directory=await mkdtemp(path.join(repo,'target/ui-tests-'));
  const result=await build({stdin:{contents:`export {App} from './app';export {Workbench} from './workbench';export * from './dock-layout';export {buildErrorInfo} from './build-diagnostics';export {dockEdgeAt} from './dock-drag';export {resetSourceCatalogCache} from './source-catalog';`,resolveDir:path.join(repo,'apps/desktop/src'),loader:'tsx'},bundle:true,platform:'node',format:'esm',jsx:'automatic',write:false,loader:{'.css':'empty'},external:['react','react/jsx-runtime','react-dom'],plugins:[{
    name:'isolated-native-and-webgl',setup(builder){
      builder.onResolve({filter:/^(@cadpad\/viewer(?:\/stl-preview)?|@tauri-apps\/api\/core)$/},args=>({path:args.path,namespace:'harness'}));
      builder.onLoad({filter:/.*/,namespace:'harness'},args=>({loader:'js',resolveDir:repo,contents:args.path.startsWith('@tauri')?
        `export class Channel{id=globalThis.__cadpadNextChannel=(globalThis.__cadpadNextChannel||0)+1;onmessage=null;} export const invoke=(...args)=>globalThis.__cadpadUiHarness.invoke(...args);`:
        args.path.endsWith('/stl-preview')?
        `export function stlPreviewViewport(container,onFrame){return {add(chunk){(globalThis.__cadpadUiHarness.previewChunks??=[]).push(chunk.byteLength);onFrame();},dispose(){globalThis.__cadpadUiHarness.previewDisposed=true;}};}`:
        `export {sceneEntity,sameEntity,referenceLetter} from ${JSON.stringify(path.join(repo,'packages/viewer/src/entities.ts'))};
         export {selectedAnchor,selectedCircle} from ${JSON.stringify(path.join(repo,'packages/viewer/src/references.ts'))};
         export {recordedFrameAt,partMotion} from ${JSON.stringify(path.join(repo,'packages/viewer/src/motion.ts'))};
         export {dimensionText} from ${JSON.stringify(path.join(repo,'packages/viewer/src/dimension-display.ts'))};
         export {diffSurfaces} from ${JSON.stringify(path.join(repo,'packages/viewer/src/review-diff.ts'))};
         export const modelDimensions=model=>model.annotations||[];
         export {MOUNT_COLORS} from ${JSON.stringify(path.join(repo,'packages/viewer/src/mount-overlay.ts'))};
         export class CadViewport{constructor(container,onSelect,onAnnotation,onGraphics){const host=globalThis.__cadpadUiHarness;host.constructions=(host.constructions||0)+1;(host.viewports??=[]).push(this);if(host.startupFailures){host.startupFailures--;throw new Error('Synthetic WebGL initialization failure');}globalThis.__cadpadUiHarness.graphics=state=>{if(state==='lost'){this.presented=null;this.cancelLoad();}onGraphics(state);};this.onSelect=onSelect;this.hidden=new Set();this.selection=null;globalThis.__cadpadUiHarness.viewport=this;globalThis.__cadpadUiHarness.select=entity=>{this.selection=entity;onSelect(entity);};globalThis.__cadpadUiHarness.annotation=onAnnotation;}
           async load(...args){const sequence=this.sequence=(this.sequence||0)+1;this.call('load',...args);await globalThis.__cadpadUiHarness.load?.(...args);if(sequence===this.sequence){if(!args[0].parts.length||!this.sceneState(args[3],args[1])){this.hidden.clear();this.selection=null;this.onSelect(null,'replacement');}this.logical=args[0].parts.length?{workspace:args[3],revision:args[1]}:null;this.presented=this.logical;}}
           hasScene(workspace,revision){return this.presented?.workspace===workspace&&this.presented?.revision===revision;} sceneState(workspace,revision){return this.logical?.workspace===workspace&&this.logical?.revision===revision?{hidden:[...this.hidden],selection:this.selection}:null;} cancelLoad(){this.sequence=(this.sequence||0)+1;} suspend(){this.cancelLoad();this.presented=null;this.call('suspend');} call(name,...args){globalThis.__cadpadUiHarness.viewer.push([name,...args]);}
           setStatusContainer(...a){this.call('statusContainer',...a);} setLengthUnit(...a){this.call('lengthUnit',...a);} setDimensions(...a){this.call('dimensions',...a);} setTransparent(...a){this.call('transparent',...a);} redraw(){this.call('redraw');} setMotion(...a){} setSelectionMode(...a){this.call('selectionMode',...a);} setFillSelection(...a){this.call('fillSelection',...a);} setManipulation(...a){this.call('manipulation',...a);} setReview(diff){this.review=diff;this.call('review',diff);} dispose(){this.cancelLoad();this.presented=null;this.logical=null;this.call('dispose');}
           beginFacePicking(faces,pick){this.faceBadges=faces;const click=(entity,keepPicking=false)=>{const picked=pick(entity,keepPicking);if(this.pickFace===click)this.faceBadges=picked;};this.pickFace=click;return ()=>{this.pickFace=null;this.faceBadges=[];};}
           selectEntity(entity){this.selection=entity;this.call('selectEntity',entity);} setReferences(...a){this.references=a[0];this.referenceLabels=a[2];this.call('references',...a);} select(...a){this.selection=a[0]?{revision:this.presented?.revision,instance_id:a[0],entity_id:'part:0'}:null;this.call('select',...a);} setVisible(...a){a[1]?this.hidden.delete(a[0]):this.hidden.add(a[0]);this.call('visible',...a);} view(...a){this.call('view',...a);} cameraQuaternion(){return [0,0,0,1];} capture(){globalThis.__cadpadUiHarness.captureCalls=(globalThis.__cadpadUiHarness.captureCalls||0)+1;throw new Error('Unexpected fixture capture');} resetView(){this.call('fit');} setAdvancedTools(...a){this.call('advanced',...a);} previewCoordinate(...a){this.call('preview',...a);}
         }`}));
    }
  }]});
  const file=path.join(directory,'app.mjs');await writeFile(file,result.outputFiles[0].text);
  // React DOM feature detection must run after the DOM has been installed.
  dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','HTMLElement','HTMLDialogElement','Node','Event','CustomEvent','MouseEvent','MutationObserver','navigator','localStorage'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true,writable:true});
  if(!dom.window.Element.prototype.scrollIntoView)dom.window.Element.prototype.scrollIntoView=function(){};
  globalThis.ResizeObserver=class{observe(){} unobserve(){} disconnect(){}};
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  globalThis.requestAnimationFrame=callback=>setTimeout(()=>callback(performance.now()),1);globalThis.cancelAnimationFrame=clearTimeout;
  dom.window.HTMLDialogElement.prototype.showModal=function(){
    if(!this.isConnected)throw new dom.window.DOMException('Element is not connected.','InvalidStateError');
    this.open=true;
  };
  dom.window.HTMLDialogElement.prototype.close=function(){this.open=false;this.dispatchEvent(new dom.window.Event('close'));};
  ({createRoot}=await import('react-dom/client'));(docking=await import(pathToFileURL(file).href),{App,Workbench}=docking);
});
beforeEach(async()=>{
  localStorage.clear();
  docking.resetSourceCatalogCache?.();
  const project=fixture();harness={viewer:[],calls:[],project,async invoke(command,args){
    this.calls.push([command,args]);
    this.streams??=new Map();
    if(['connect_activity','connect_motion','connect_agent','connect_view'].includes(command))this.streams.set(args.channel.id,args.channel);
    if(command==='disconnect_stream'){this.streams.delete(args.subscriptionId);return;}
    if(command==='connect_native_menu'){this.menu=args.channel;return;}
    if(command==='connect_activity'){this.activity=args.channel;return;}
    if(command==='connect_agent'){this.agent=args.channel;return;}
    if(command==='initialize'||command==='project'||command==='save_project')return structuredClone(project);
    if(command==='export')return {name:`cadpad.${args.format.toLowerCase()}`};
    if(command==='read_source')return {path:args.path,source:`# fixture ${args.path}\nwidth = 42\n`,hash:'fixture'};
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='agent_conversation')return {messages:[],turn:null};
    if(command==='agent_settings')return {provider:'fixture',model:'test-model',configured:true,credential_storage:'fixture'};
    if(command==='mcp_settings')return {config:{},bridge_installed:true,sessions:[]};
    if(command==='requirements')return {catalog:'fixture-catalog',requirements:[],run:null};
    if(command==='motion')return structuredClone(project.motion);
    if(command==='inspect')return {revision:'r1',pose_version:0,entities:[{reference:args.args.entities[0],kind:'part',volume:6000,area:1000,bounds:{size:[200,30,10]}}]};
    if(command==='joint_coordinate')return {snapshot:{...project.motion,pose_version:1,joints:[{...project.motion.joints[0],coordinate:args.request.coordinate}]}};
    if(command==='agent_start')return {id:'turn-1',workspace_id:project.workspace_id,state:'succeeded',text:'Done',activity:'Ready',artifacts:[]};
    if(command==='connect_view'){this.view=args.channel;return 'view-token';}
    if(command==='model_history')return [];
    return {id:'job-1',state:'succeeded',diagnostics:{}};
  }};globalThis.__cadpadUiHarness=harness;
  root=createRoot(document.getElementById('root'));await act(async()=>{root.render(React.createElement(App));});await flush();
  const objects=[...document.querySelectorAll('.sidebar-section-heading button')].find(button=>button.textContent==='Parts');
  if(objects)await click(objects);
});
afterEach(async()=>{
  await flush();
  await act(async()=>root.unmount());
  harness.viewer.length=0;harness.calls.length=0;harness.viewports=[];
  globalThis.__cadpadUiHarness=harness;
});
after(async()=>{dom?.window.close();await rm(directory,{recursive:true,force:true});delete globalThis.__cadpadUiHarness;});

test('Explorer shows project parts without exposing project files',async()=>{
  const panel=document.getElementById('panel-model');
  assert.equal(panel.getAttribute('aria-label'),'Explorer');
  assert.ok(!panel.querySelector('.explorer-project'),'Explorer does not repeat the document title');
  assert.doesNotMatch(panel.textContent,/Rail assembly/);
  assert.equal(panel.querySelector('.explorer-parts').closest('.sidebar-section').querySelector('.sidebar-section-heading button').textContent,'Parts');
  assert.equal(panel.querySelector('.explorer-parts').closest('details'),null,'loaded objects are not nested under an In canvas group');
  assert.doesNotMatch(panel.textContent,/model\.py|rail\.py|# fixture|Source/);
  assert.doesNotMatch(panel.textContent,/bracket\.step/);
  assert.equal(panel.querySelectorAll('.part-row').length,2);
  assert.ok([...panel.querySelectorAll('.sidebar-section-heading button')].some(button=>button.textContent==='Parameters'));
  assert.deepEqual([...panel.querySelectorAll('.sidebar-section-heading button')].map(button=>button.textContent),['Models','Parts','Parameters']);
  assert.equal(harness.calls.some(([name])=>name==='project_meshes'),false);
  const search=panel.querySelector('[aria-label="Search Explorer"]');
  await setValue(search,'carriage');
  assert.equal(panel.querySelectorAll('.part-row').length,1);
  await click(panel.querySelector('.part-select'));
  assert.ok(harness.viewer.some(([name,id])=>name==='select'&&id==='carriage'));
  await setValue(search,'not a part');
  assert.match(panel.textContent,/No matching parts/);
  await setValue(search,'');
  assert.equal(panel.querySelectorAll('.part-row').length,2);
  assert.equal(harness.calls.some(([name])=>name==='read_source'),false);
});
test('model inspector preserves part selection, exact properties and visibility actions',async()=>{
  assert.ok(harness.viewer.some(call=>call[0]==='load'&&call[2]===harness.project.revision&&call[4]===harness.project.workspace_id),'revision-byte reuse must receive the current workspace scope');
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(button('rail'));await flush(180);
  assert.ok(harness.viewer.some(call=>call[0]==='select'&&call[1]==='rail'));
  assert.match(document.querySelector('.property-grid').textContent,/6[,.]000/);
  assert.equal(document.querySelector('.technical-details').open,false);
  await click(document.querySelector('[aria-label="Hide rail"]'));
  assert.ok(harness.viewer.some(call=>call[0]==='visible'&&call[1]==='rail'&&call[2]===false));
  assert.ok(document.querySelector('[aria-label="Show rail"]'));
});
test('view cube faces, edges and corners select all 26 camera directions',async()=>{
  const cube=document.querySelector('.view-cube');
  const targets=[...cube.querySelectorAll('.view-cube-target')];
  assert.equal(targets.length,54,'Each face has a center, four edges and four corners');
  const distinct=new Map(targets.map(target=>[target.getAttribute('aria-label'),target]));
  assert.equal(distinct.size,26);
  await click(distinct.get('Front view'));
  assert.equal(harness.viewer.findLast(([name])=>name==='view')[1],'front');
  await click(distinct.get('Top Front Right view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[1,-1,1]);
  await click(distinct.get('Bottom Back Left view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[-1,1,-1]);
  await click(distinct.get('Top Right view'));
  assert.deepEqual(harness.viewer.findLast(([name])=>name==='view')[1],[1,0,1]);
  await click(document.querySelector('[aria-label="Fit model in view"]'));
  assert.ok(harness.viewer.some(([name])=>name==='fit'));
});
test('toolbar selection and dimension scope use native checked menus',async()=>{
  assert.equal(document.querySelector('.viewport-tools select'),null);
  assert.equal(button('File'),undefined);
  await click(document.querySelector('[aria-label="Selection kind"]'));
  assert.equal(harness.calls.findLast(([name])=>name==='popup_native_menu')[1].kind,'selection');
  await act(async()=>harness.menu.onmessage('select-part'));
  assert.match(document.querySelector('[aria-label="Selection kind"]').textContent,/Pick parts/);
  await click(button('Dimensions'));
  await click(document.querySelector('[aria-label="Dimension scope"]'));
  assert.equal(harness.calls.findLast(([name])=>name==='popup_native_menu')[1].kind,'scope');
  await act(async()=>harness.menu.onmessage('scope-all'));
  assert.match(document.querySelector('[aria-label="Dimension scope"]').textContent,/All visible/);
  assert.ok(harness.viewer.some(([name,visible,scope])=>name==='dimensions'&&visible&&scope==='all'));
  const status=harness.calls.findLast(([name])=>name==='update_native_menu')[1].status;
  assert.equal(status.selection_mode,'part');
  assert.equal(status.dimension_scope,'all');
});
test('dimension overlays toggle without a Measure inspector',async()=>{
  assert.equal(document.getElementById('tab-measure'),null);
  assert.equal(document.getElementById('panel-measure'),null);
  await click(button('Dimensions'));
  assert.ok(harness.viewer.some(call=>call[0]==='dimensions'&&call[1]===true));
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(document.querySelector('[aria-label="Selection kind"]'));
  assert.equal(harness.calls.findLast(call=>call[0]==='popup_native_menu')[1].kind,'selection');
  await act(async()=>harness.menu.onmessage('select-edge'));
  assert.ok(harness.viewer.some(call=>call[0]==='selectionMode'&&call[1]==='edge'));
  await act(async()=>harness.view.onmessage({id:'dimension-request',workspace_id:'workspace-1',revision:'r1',command:'dimensions',arguments:{visible:false,scope:'pinned'}}));
  assert.deepEqual(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='dimension-request')[1],{
    token:'view-token',requestId:'dimension-request',reply:{data:{workspace_id:'workspace-1',revision:'r1',visible:false,scope:'pinned'}}
  });
  assert.ok(harness.viewer.some(call=>call[0]==='dimensions'&&call[1]===false&&call[2]==='pinned'));
});
test('see through mode sits next to dimensions with a vertical divider and toggles transparency',async()=>{
  const seeThrough=button('See through');
  assert.ok(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'false');
  assert.equal(seeThrough.previousElementSibling?.className,'tool-divider');
  assert.equal(seeThrough.previousElementSibling?.previousElementSibling,button('Dimensions'));
  await click(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'true');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='transparent'&&enabled===true));
  await click(seeThrough);
  assert.equal(seeThrough.getAttribute('aria-pressed'),'false');
  assert.ok(harness.viewer.some(([name,enabled])=>name==='transparent'&&enabled===false));
});
test('a viewport redraw re-presents the scene and re-checks files changed on disk',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;harness.project.saved_revision='r1';
  let checks=0;
  harness.invoke=async(command,args)=>{
    if(command==='check_external'){checks++;return {changed:false,fingerprint:'same',changes:{}};}
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  const before=checks,redraws=harness.viewer.filter(([name])=>name==='redraw').length;
  await act(async()=>harness.view.onmessage({id:'redraw-request',workspace_id:'workspace-1',revision:'r1',command:'redraw',arguments:{}}));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='redraw').length,redraws+1);
  assert.ok(checks>before,'The redraw also asks the app to look for external edits');
  assert.deepEqual(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='redraw-request')[1],{
    token:'view-token',requestId:'redraw-request',reply:{data:{workspace_id:'workspace-1',revision:'r1'}}
  });
});
test('motion controls retain explicit units, simulation setup, recording and interference access',async()=>{
  await openMotion();
  const motionPanel=document.getElementById('panel-motion');
  assert.equal(document.getElementById('tab-motion').getAttribute('aria-expanded'),'true');
  assert.equal(motionPanel.querySelector('.physics-workflow').hidden,true);
  assert.equal(motionPanel.getAttribute('aria-label'),'Move');
  assert.equal(motionPanel.querySelector('.motion-task-picker'),null);
  assert.equal(button('New requirement…'),undefined);
  assert.equal(motionPanel.querySelector('.recording-tools').open,false);
  assert.equal(document.getElementById('tab-recordings'),null);
  await chooseMotionTask('Physics');assert.ok(button('Run simulation'));
  assert.equal(motionPanel.querySelector('.physics-workflow').hidden,false);
  assert.equal(motionPanel.querySelector('.manual-motion').hidden,true);
  await chooseMotionTask('Move');
  assert.equal(button('Record motion'),undefined,'Recording starts in its own view');
  await openMotionSection('Record and replay');assert.ok(button('Record motion'));
  assert.ok(button('Refresh recordings'));
  await chooseMotionTask('Move');
  await openMotionSection('Check for overlapping parts');assert.ok(button('Check interference'));
  assert.ok(document.querySelector('[aria-label="Drag in canvas"]'));
  assert.equal(motionPanel.textContent.includes('Choose a position'),false);
  const slide=document.querySelector('[aria-label="slide"]');
  assert.match(slide.getAttribute('aria-valuetext'),/mm/);
  await setValue(slide,'120');await flush();
  assert.equal(document.querySelector('[aria-label="slide"]').getAttribute('aria-valuetext'),'120 mm');
  const request=harness.calls.find(call=>call[0]==='joint_coordinate')?.[1].request;
  assert.ok(request);assert.equal(request.coordinate,.12);assert.equal(request.unit,'m');assert.equal(request.expected_pose_version,0);
});
test('manual rotation uses degrees while joint commands retain radians',async()=>{
  harness.project.motion.joints=[{id:'hinge',child:'carriage',kind:'revolute',unit:'rad',coordinate:Math.PI/2,limits:[0,Math.PI],drivable:true}];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await openMotion();
  const input=document.querySelector('[aria-label="hinge"]');
  assert.equal(input.getAttribute('aria-valuetext'),'90 °');
  assert.match(document.querySelector('.motion-control').textContent,/carriage/);
  await setValue(input,'45');await flush();
  const request=harness.calls.findLast(([name])=>name==='joint_coordinate')[1].request;
  assert.equal(request.unit,'rad');assert.ok(Math.abs(request.coordinate-Math.PI/4)<1e-9);
});
test('physics choices send material, contact and gravity values to the simulation',async()=>{
  harness.project.motion.joints[0].child='carriage';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command!=='simulation')return invoke(command,args);
    harness.calls.push([command,args]);return structuredClone(harness.project.motion);
  };
  await openMotion();await chooseMotionTask('Physics');
  assert.equal(document.querySelector('.physics-custom').open,false);
  await setValue(document.getElementById('physics-material'),'7850','change');
  await setValue(document.getElementById('physics-grip'),'0.1','change');
  await setValue(document.getElementById('physics-bounce'),'0.2','change');
  await setValue(document.getElementById('physics-gravity'),'off','change');
  await click(button('Run simulation'));
  const definition=harness.calls.findLast(([name])=>name==='simulation')[1].request.command.definition;
  assert.deepEqual(definition.gravity_m_s2,[0,0,0]);
  assert.deepEqual(definition.bodies.carriage,{type:'dynamic',mass:{type:'density',density_kg_m3:7850},friction:0.1,restitution:0.2});
  assert.equal(definition.bodies.rail.type,'fixed');
  await setValue(document.getElementById('physics-gravity'),'custom','change');
  assert.equal(document.querySelector('.physics-custom').open,true);
});
test('Assistant remains visible while Explorer and tools share the left sidebar',async()=>{
  const assistant=document.querySelector('.assistant-panel');
  const composer=document.querySelector('.prompt-form');
  const model=document.getElementById('panel-model'),motion=document.getElementById('panel-motion');
  assert.equal(assistant.contains(model),false);assert.equal(assistant.contains(motion),false);
  assert.equal(composer.hidden,false);assert.equal(model.hidden,false);assert.equal(motion.hidden,true);
  assert.ok(model.closest('.workbench'));assert.ok(motion.closest('.workbench-body'));assert.equal(motion.closest('.canvas-stack'),null);
  await setValue(document.getElementById('model-prompt'),'Keep this idea for later');
  await openMotion();await chooseMotionTask('Physics');
  assert.equal(model.hidden,true);assert.equal(composer.hidden,false);
  assert.equal(motion.hidden,false);
  await click(document.querySelector('[aria-label="Close motion panel"]'));
  assert.equal(motion.hidden,true);assert.equal(document.activeElement.id,'tab-physics');
  await openMotion();
  assert.equal(document.querySelector('.physics-workflow').hidden,false,'Closing a panel retains its setup');
  await act(async()=>harness.select({revision:'r1',instance_id:'rail',entity_id:'part:0'}));
  assert.equal(model.hidden,true,'Selecting geometry keeps the active tool sidebar visible');
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this idea for later');
  assert.equal(harness.calls.some(([name])=>name==='joint_coordinate'||name==='simulation'),false);
  assert.equal(harness.viewer.some(([name])=>name==='dispose'),false);
});
test('new requirement accepts free text and sends the user requirement to the agent',async()=>{
  await openMotion();await chooseMotionTask('Requirements');
  assert.match(document.querySelector('.test-empty').textContent,/No requirements yet/);
  assert.equal(document.querySelector('.requirements .panel-hint'),null);
  assert.equal(document.querySelector('.test-simulation-limits'),null);
  assert.equal(document.querySelector('#panel-motion .motion-state'),null);
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  assert.equal(button('Prepare requirement').disabled,true);
  await setValue(document.getElementById('test-intent'),'The cam must lift the follower at least 8 mm without losing contact.');
  await click(button('Prepare requirement'));
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  const prompt=harness.calls.findLast(([name])=>name==='agent_start')[1].prompt;
  assert.match(prompt,/Create a requirement/);
  assert.match(prompt,/The cam must lift the follower at least 8 mm without losing contact\./);
  assert.match(prompt,/compile_requirement/);
  assert.match(prompt,/Never invent numbers/);
  assert.match(prompt,/Do not run it and do not approve it/);
  // The chat shows only what the user wrote; the instructions stay out of view.
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].display,'The cam must lift the follower at least 8 mm without losing contact.');
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].origin,'requirement');
  const shown=[...document.querySelectorAll('.chat-message.user p')].map(node=>node.textContent).join('\n');
  assert.doesNotMatch(shown,/compile_requirement/);
  assert.equal(harness.calls.some(([name,args])=>name==='requirements'&&args.request?.command?.action==='start_run'),false);
});
test('free-text requirements attach numbered canvas faces and preserve the Assistant selection',async()=>{
  const unrelated={revision:'r1',instance_id:'rail',entity_id:'part:0'};
  await act(async()=>harness.select(unrelated));
  await openMotion();await chooseMotionTask('Requirements');
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  const intent='Face 2 must stay clear of the rail.';
  const editor=document.getElementById('test-intent');
  await setValue(editor,intent);
  editor.focus();
  const selection=window.getSelection();
  selection.collapse(editor.firstChild,6);
  await click(button('Pick face from canvas'));
  assert.equal(active(editor),false);
  const first={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  const second={revision:'r1',instance_id:'carriage',entity_id:'face:2'};
  await act(async()=>{harness.viewport.pickFace(first,true);harness.viewport.pickFace(second,true);});
  assert.deepEqual(harness.viewport.faceBadges,[{entity:first,label:'1'},{entity:second,label:'2'}]);
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',cancelable:true})));
  assert.equal(harness.viewport.pickFace,null);
  assert.equal(editor.textContent,intent);
  assert.equal(document.activeElement,editor);
  assert.equal(selection.anchorOffset,6);
  await click(document.querySelector('[aria-label="Remove Face 1 from rail"]'));
  await click(button('Pick face from canvas'));
  assert.deepEqual(harness.viewport.faceBadges,[{entity:second,label:'2'}]);
  const third={revision:'r1',instance_id:'rail',entity_id:'face:3'};
  await act(async()=>harness.viewport.pickFace(third));
  assert.equal(active(editor),true,'a plain click returns to the editor without Done');
  assert.equal(document.activeElement,editor);
  await click(button('Prepare requirement'));
  const request=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.equal(request.display,intent);
  assert.deepEqual(request.references,[{...second,workspace_id:'workspace-1'},{...third,workspace_id:'workspace-1'}]);
  assert.match(request.prompt,/Face 2 = .*"entity_id":"face:2"/);
  assert.deepEqual(harness.viewport.selection,unrelated);
});
test('new requirement for a standalone file model omits $file from target and mentions',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'cad/carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]},
      {path:'mount.py',builders:[{id:'frame',label:'frame',kind:'part',available:true,line:1}]},
    ]};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  await setValue(document.getElementById('test-intent'),'@[carriage.stl](cad/carriage.stl#$file) must attach to @[frame](mount.py#frame)');
  await click(button('Prepare requirement'));
  const prompt=harness.calls.findLast(([name])=>name==='agent_start')[1].prompt;
  assert.match(prompt,/Create a requirement for the project model cad\/carriage\.stl from this free-text requirement:/);
  assert.match(prompt,/cad\/carriage\.stl; frame in mount\.py\./);
  assert.doesNotMatch(prompt,/\$file in /);
});
test('a guided requirement fills a sentence from part pickers and tells the assistant its kind',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'cad/carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]},
      {path:'mount.py',builders:[{id:'frame',label:'frame',kind:'part',available:true,line:1}]},
    ]};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Clearance')));
  assert.equal(button('Prepare requirement').disabled,true,'blanks must be filled first');
  const [a,b]=[...document.querySelectorAll('.rq-sentence button[aria-label="Part"]')];
  const pick=async(trigger,label)=>{
    await click(trigger);
    await click([...document.querySelectorAll('[role=option]')].find(option=>option.querySelector('span').textContent===label));
  };
  await pick(a,'carriage.stl');
  await pick(b,'Frame');
  await setValue(document.querySelector('.rq-sentence input[type=number]'),'2');
  await click(button('Prepare requirement'));
  const start=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.equal(start.display,'@[carriage.stl](cad/carriage.stl#$file) keeps at least 2 mm from @[Frame](mount.py#frame).');
  assert.match(start.prompt,/Kind: clearance\. Check it with min_clearance/);
});
test('pending requirement shows its description with chips and live status instead of a generic placeholder',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[
      {path:'cad/carriage.stl',builders:[{id:'$file',label:'carriage.stl',kind:'model_file',available:true,line:1}]},
      {path:'mount.py',builders:[{id:'frame',label:'frame',kind:'part',available:true,line:1}]},
    ]};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  const drafts=document.querySelector('.rq-drafts');
  assert.equal(drafts.querySelector('.test-section-count').textContent,'0');
  assert.match(drafts.querySelector('#rq-drafts-body').textContent,/No drafts yet/);
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  await setValue(document.getElementById('test-intent'),'@[carriage.stl](cad/carriage.stl#$file) must attach to @[frame](mount.py#frame)');
  await click(button('Prepare requirement'));await flush();
  assert.equal(document.querySelector('.rq-drafts'),drafts);
  const toggle=drafts.querySelector('[aria-controls="rq-drafts-body"]');
  assert.equal(toggle.querySelector('.test-section-title').textContent,'Drafts');
  assert.equal(toggle.getAttribute('aria-expanded'),'true');
  assert.equal(drafts.querySelector('.test-section-count').textContent,'1');
  const existing=document.getElementById('test-existing-body');
  assert.equal(drafts.nextElementSibling,existing.parentElement);
  assert.equal(existing.parentElement.querySelector('.test-section-count'),null);
  assert.equal(existing.querySelector('.rq-pending'),null);
  const card=drafts.querySelector('.requirement-list > .rq-card.rq-pending');
  assert.ok(card);
  assert.match(card.textContent,/Preparing checks…|Waiting for your reply/);
  assert.match(card.querySelector('.rq-pending-text')?.textContent??'',/carriage\.stl must attach to frame/);
  assert.equal(card.querySelectorAll('.rq-pending-text .req-chip').length,2);
  await click(toggle);
  assert.equal(toggle.getAttribute('aria-expanded'),'false');
  assert.equal(drafts.querySelector('.rq-pending'),null);
  assert.equal(drafts.querySelector('.test-section-count').textContent,'1');
  assert.equal(document.getElementById('test-existing-body'),existing);
  await click(toggle);
  const reopened=drafts.querySelector('.rq-pending');
  assert.equal(toggle.getAttribute('aria-expanded'),'true');
  assert.equal(reopened.textContent,card.textContent);
  await click(existing.parentElement.querySelector('[aria-controls="test-existing-body"]'));
  assert.equal(document.getElementById('test-existing-body'),null);
  assert.equal(document.querySelector('.rq-drafts .rq-pending'),reopened);
});
test('a saved draft moves from Drafts to Existing after approval',async()=>{
  const name='Bushing seating';
  const draft={
    id:'bushing',name,status:'draft',approval:'draft',text:'The bushing seats in the frame.',
    draft_hash:'draft',draft_hashes:{requirement:'requirement',manifest:'manifest',plan:'plan'},
    diagnostics:[],print:{title:name,sets:[],lines:[{text:'The bushing mounts on the frame.',claim:'seating',inferred:false}],details:[]},
  };
  let requirements=[draft];
  const reply=()=>({catalog:'fixture-catalog',requirements,run:null});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return reply();
    if(command==='approve_requirement'){
      assert.equal(args.request.id,draft.id);
      requirements=[{...draft,approval:'approved',status:'pending'}];
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush();
  await openMotion();await chooseMotionTask('Requirements');
  const drafts=document.getElementById('rq-drafts-body');
  const existing=document.getElementById('test-existing-body');
  assert.ok(drafts.querySelector('[aria-label="Requirement Bushing seating"]'));
  assert.doesNotMatch(existing.textContent,/Bushing seating/);
  await click(button('Approve'));await flush();
  assert.match(drafts.textContent,/No drafts yet/);
  assert.match(existing.textContent,/Bushing seating/);
});
test('editing a failed requirement shows it as a pending draft until the assistant saves the new wording',async()=>{
  const name='Beam attaches';
  const approved={
    id:'beam',name,status:'not_met',approval:'approved',text:'The beam attaches to the slab.',
    draft_hash:'v1',draft_hashes:{requirement:'v1',manifest:'m',plan:'p'},diagnostics:[],
    print:{title:name,sets:[],lines:[{text:'Beam bolts to slab.',claim:'c',inferred:false}],details:[]},
    approved:{hashes:{requirement:'v1',manifest:'m',plan:'p'},rendered:'x'},
    last_result:{ran:true,status:'not_met',body:{status:'not_met',primitives:[],claims:[],findings:[]}},
  };
  let requirements=[approved];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='requirements')return {catalog:'fixture-catalog',requirements,run:null};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  const existing=()=>document.getElementById('test-existing-body');
  const drafts=()=>document.getElementById('rq-drafts-body');
  assert.match(existing().textContent,/Beam attaches/);
  await click(document.querySelector('button[aria-label="Edit requirement Beam attaches"]'));
  assert.equal(document.getElementById('rq-setup-title').textContent,'Edit requirement');
  await setValue(document.getElementById('test-intent'),'The beam attaches to the slab with M6 bolts.');
  await click(button('Pick face from canvas'));
  const face={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  await act(async()=>harness.viewport.pickFace(face));
  await click(button('Update checks'));await flush();
  assert.deepEqual(harness.calls.findLast(([name])=>name==='agent_start')[1].references,[{...face,workspace_id:'workspace-1'}]);
  // The failed result is gone: the requirement is back in Drafts as a pending edit.
  assert.doesNotMatch(existing().textContent,/Beam attaches/);
  const pending=drafts().querySelector('.rq-pending');
  assert.ok(pending);
  assert.match(pending.querySelector('.rq-pending-text').textContent,/M6 bolts/);
  assert.equal(drafts().querySelector('[aria-label="Requirement Beam attaches"]'),null);
  // The assistant saved the new draft: the pending card gives way to the review card.
  requirements=[{...approved,status:'needs_review',approval:'edited_since_approval',text:'The beam attaches to the slab with M6 bolts.',draft_hash:'v2'}];
  await flush(2300);
  assert.equal(drafts().querySelector('.rq-pending'),null);
  assert.ok(drafts().querySelector('[aria-label="Requirement Beam attaches"]'));
  assert.doesNotMatch(existing().textContent,/Beam attaches/);
});
test('creating a requirement opens a new conversation instead of reusing the open chat',async()=>{
  let activeId='chat-1';
  const chats=[{id:'chat-1',title:'Earlier chat',created_at:1,updated_at:1,message_count:1}];
  const conversation=()=>({active_chat_id:activeId,chats:structuredClone(chats),messages:activeId==='chat-1'?[{role:'user',text:'Earlier chat'}]:[],turn:null});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='new'&&!chats.some(chat=>chat.id==='chat-2')){activeId='chat-2';chats.push({id:'chat-2',title:'New chat',created_at:2,updated_at:2,message_count:0});}
      return conversation();
    }
    if(command==='agent_conversation')return conversation();
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await openMotion();await chooseMotionTask('Requirements');
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  await setValue(document.getElementById('test-intent'),'Keep the door under 90 degrees.');
  await click(button('Prepare requirement'));await flush();
  assert.ok(harness.calls.some(([name,args])=>name==='agent_chat'&&args.action==='new'),'The open chat is not reused');
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].chatId,'chat-2');
});
test('finishing a recording refreshes the document edited state for portable Save',async()=>{
  harness.project.dirty=false;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(document.querySelector('.document-edited'),null);
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command!=='playback')return invoke(command,args);
    harness.calls.push([command,args]);
    const project=harness.project;
    if(args.request.command.action==='start_recording')project.motion.recording={name:'Motion recording',frame_count:1,duration_s:0,capacity:3600,capacity_reached:false};
    if(args.request.command.action==='finish_recording'){
      delete project.motion.recording;project.dirty=true;
      project.recordings=[{id:'recording',name:'Motion recording',revision:'r1',source_mode:'manipulate',frame_count:1,duration_s:0,capacity_reached:false}];
    }
    project.motion.pose_version++;
    return {snapshot:structuredClone(project.motion),recordings:project.recordings,frame_times_s:null};
  };
  await openMotion();await openMotionSection('Record and replay');await click(button('Record motion'));await click(button('Finish recording'));
  assert.equal(document.querySelector('.document-edited').textContent,'Edited');
  assert.match(document.getElementById('panel-motion').textContent,/Save your project to take completed recordings with you/);
});

test('recording notifications from another actor refresh the focused document',async()=>{
  harness.project.dirty=false;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(document.querySelector('.document-edited'),null);
  harness.project.dirty=true;
  harness.project.recordings=[{id:'external',name:'External motion',revision:'r1',source_mode:'manipulate',frame_count:2,duration_s:1,capacity_reached:false}];
  await act(async()=>{harness.activity.onmessage({workspace_id:'workspace-1',kind:'recordings_changed'});await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(document.querySelector('.document-edited').textContent,'Edited');
  await openMotion();
  assert.match(document.getElementById('panel-motion').textContent,/External motion/);
});

test('simulation load editor sends SI vectors with pose CAS and preserves other body loads',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command!=='simulation')return original(command,args);
    harness.calls.push([command,args]);
    const current=harness.project.motion,request=args.request;
    assert.equal(request.workspace_id,current.workspace_id);
    assert.equal(request.revision,current.revision);
    assert.equal(request.expected_pose_version,current.pose_version);
    if(request.command.action==='start'){
      current.mode='simulate';current.simulation={timestep_s:1/120,accuracy:'fixture',mass_kg:{carriage:.1,rail:1},external_loads:{rail:{force_n:[0,.1,0],torque_nm:[0,0,0]}},previous:{tick:0,time_s:0,poses:{}},current:{tick:0,time_s:0,poses:{}}};
    }else if(request.command.action==='loads')current.simulation.external_loads=request.command.loads;
    current.pose_version++;return structuredClone(current);
  };
  await openMotion();await chooseMotionTask('Physics');await click(button('Run simulation'));await click(button('Pause simulation'));
  await click([...document.querySelectorAll('summary')].find(element=>element.textContent==='Force and torque'));
  await setValue(document.querySelector('[aria-label="Force X (N)"]'),'.2');
  await setValue(document.querySelector('[aria-label="Torque Z (N m)"]'),'.004');
  await click(button('Apply load'));
  const command=harness.calls.filter(([name])=>name==='simulation').at(-1)[1].request.command;
  assert.deepEqual(command,{action:'loads',loads:{carriage:{force_n:[.2,0,0],torque_nm:[0,0,.004]},rail:{force_n:[0,.1,0],torque_nm:[0,0,0]}}});
  await click(button('Clear body load'));
  assert.deepEqual(harness.project.motion.simulation.external_loads,{rail:{force_n:[0,.1,0],torque_nm:[0,0,0]}});
  await click(button('Clear all loads'));
  assert.deepEqual(harness.project.motion.simulation.external_loads,{});
  await setValue(document.querySelector('[aria-label="Force X (N)"]'),'');
  assert.equal(button('Apply load').disabled,true);
});
test('native menus dispatch advanced tools, document actions and independent panels',async()=>{
  assert.equal(document.querySelector('.app-header select'),null,'Document title must use a native menu rather than an HTML dropdown');
  assert.equal(document.querySelector('[aria-label="Switch workspace"]'),null);
  assert.equal(document.querySelector('.document-title')?.tagName,'DIV');
  assert.equal(document.querySelector('.app-header [aria-label="Stop assistant"]'),null,'Assistant Stop belongs in the composer, not the title bar');
  assert.equal(document.querySelector('.app-header .status'),null,'Agent status does not belong in the title bar');
  assert.equal(document.querySelector('.document-caption')?.textContent,'Model');
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly');
  const menu=harness.calls.findLast(([name])=>name==='update_native_menu');
  assert.deepEqual(menu[1].status.workspaces,[{id:'workspace-1',name:'Rail assembly',selected:true,running:false}]);
  const before=harness.calls.length;
  await act(async()=>harness.menu.onmessage('workspace:unknown'));
  assert.equal(harness.calls.slice(before).some(([name])=>name==='switch_project'),false,'Stale native menu entries must not open unknown workspaces');
  assert.ok(!document.querySelector('[aria-label="Export model"]'),'Export is available from the native File menu');
  assert.equal(document.querySelector('.native-view'),null,'Canvas View popup duplicates camera controls and the menubar');
  await act(async()=>harness.menu.onmessage('advanced'));
  assert.ok(harness.viewer.some(call=>call[0]==='advanced'&&call[1]===true));
  await act(async()=>harness.menu.onmessage('save'));
  assert.ok(harness.calls.some(([name,args])=>name==='save_project'&&args.workspace==='workspace-1'));
  await act(async()=>harness.menu.onmessage('dimensions'));
  assert.ok(harness.calls.some(([name,args])=>name==='update_native_menu'&&args.status.dimensions===true));
  assert.equal(document.getElementById('panel-model').hidden,false);
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,true);
  await act(async()=>harness.menu.onmessage('panel-motion'));
  assert.equal(document.getElementById('panel-motion').hidden,false);
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  const panels=harness.calls.findLast(([name])=>name==='update_native_menu')[1].status;
  assert.equal(panels.model_browser_open,false);assert.equal(panels.motion_panel_open,true);
  assert.equal(document.querySelector('.file-menu'),null);
});
test('settings and Assistant composer retain agent configuration and sending',async()=>{
  await act(async()=>harness.menu.onmessage('settings'));assert.equal(document.querySelector('dialog').open,true);
  await setValue(document.querySelector('.provider-settings select'),'anthropic_api','change');
  assert.equal(document.querySelector('.provider-settings input').value,'');
  await click(document.querySelector('[aria-label="Close settings"]'));assert.equal(document.querySelector('dialog').open,false);
  await click(document.getElementById('tab-assistant'));
  const prompt=document.getElementById('model-prompt');await act(async()=>prompt.focus());
  assert.equal(document.getElementById('panel-assistant').hidden,false);
  await setValue(prompt,'Make a mounting bracket');
  await act(async()=>document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true})));await flush();
  assert.ok(harness.calls.some(([name,args])=>name==='agent_start'&&args.workspace==='workspace-1'&&args.prompt==='Make a mounting bracket'));
});
test('agent turn time limit can be saved without configuring a provider',async()=>{
  const original=harness.invoke.bind(harness);
  let minutes=10;
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'codex_cli',model:'',turn_timeout_minutes:minutes,configured:false,credential_storage:'local_cli',bridge_available:false};
    if(command==='set_agent_turn_timeout'){harness.calls.push([command,args]);minutes=args.minutes;return;}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const input=document.querySelector('#settings-panel-agent input[type="number"]');
  assert.equal(input.value,'10');
  assert.equal(button('Save settings').disabled,true);
  await setValue(input,'0');
  await act(async()=>button('Save time limit').click());
  assert.equal(harness.calls.some(([name])=>name==='set_agent_turn_timeout'),false);
  await setValue(input,'25');
  await act(async()=>button('Save time limit').click());await flush();
  assert.deepEqual(harness.calls.findLast(([name])=>name==='set_agent_turn_timeout')[1],{minutes:25});
  assert.equal(button('Save time limit').disabled,true);
  await click(document.querySelector('[aria-label="Close settings"]'));
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(input.value,'25');
});
test('agent settings lists provider models and saves the selected one',async()=>{
  const original=harness.invoke.bind(harness);
  const models=[{id:'gpt-5.6-sol-high',label:'GPT-5.6 Sol High'},{id:'composer-2.5',label:'Composer 2.5'}];
  let modelPreference='';
  harness.invoke=async(command,args)=>{
    if(command==='agent_models')return models;
    if(command==='agent_settings')return {provider:'cursor_cli',backend:'cursor_cli',model:modelPreference,configured:true,credential_storage:'local_cli',bridge_available:true,cli:[{backend:'cursor_cli',installed:true,authenticated:true,detail:'Signed in'}]};
    if(command==='configure_agent'){harness.calls.push([command,args]);modelPreference=args.model;return {provider:'cursor_cli',backend:'cursor_cli',model:modelPreference,configured:true,credential_storage:'local_cli',bridge_available:true};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const model=document.querySelector('[aria-label="Model"]');
  await click(model);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['','gpt-5.6-sol-high','composer-2.5','__custom__']);
  await click(modelOption('composer-2.5'));
  assert.equal(document.querySelector('.searchable-select-panel'),null);
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(button('Save settings'));await flush();
  const saved=harness.calls.findLast(([name])=>name==='configure_agent');
  assert.equal(saved[1].backend,'cursor_cli');
  assert.equal(saved[1].model,'composer-2.5');
  await flush();
  const picker=document.querySelector('[aria-label="Assistant model"]');
  assert.equal(picker.dataset.value,'composer-2.5');
  assert.equal(picker.closest('.composer-options').querySelector('button').textContent,'Settings');
  await chooseModel(picker,'gpt-5.6-sol-high');await flush();
  assert.equal(picker.dataset.value,'gpt-5.6-sol-high');
  assert.deepEqual(harness.calls.findLast(([name])=>name==='configure_agent')[1],{backend:'cursor_cli',model:'gpt-5.6-sol-high',apiKey:null});
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(document.querySelector('[aria-label="Model"]').dataset.value,'gpt-5.6-sol-high');
  await chooseModel(document.querySelector('[aria-label="Model"]'),'__custom__');
  await setValue(document.querySelector('[aria-label="Model ID"]'),'gpt-5.6-sol-xhigh');
  await click(button('Save settings'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='configure_agent')[1].model,'gpt-5.6-sol-xhigh');
  assert.equal(picker.dataset.value,'gpt-5.6-sol-xhigh');
});

test('OpenCode settings discovers models and saves a custom variant',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_settings')return {provider:'opencode_cli',backend:'opencode_cli',model:'',configured:true,credential_storage:'local_cli',bridge_available:true,cli:[{backend:'opencode_cli',installed:true,authenticated:true,detail:'Models available'}]};
    if(command==='agent_models'){harness.calls.push([command,args]);return [{id:'openrouter/openai/test',label:'openrouter/openai/test'}];}
    if(command==='configure_agent'){harness.calls.push([command,args]);return {provider:args.backend,backend:args.backend,model:args.model,configured:true,bridge_available:true};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(document.querySelector('.provider-settings select').value,'opencode_cli');
  assert.ok(harness.calls.some(([name,args])=>name==='agent_models'&&args.backend==='opencode_cli'));
  const model=document.querySelector('[aria-label="Model"]');
  await click(model);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['','openrouter/openai/test','__custom__']);
  await click(modelOption('__custom__'));
  await setValue(document.querySelector('[aria-label="Model ID"]'),'openrouter/openai/test#high');
  await click(button('Save settings'));await flush();
  const saved=harness.calls.findLast(([name])=>name==='configure_agent')[1];
  assert.equal(saved.backend,'opencode_cli');
  assert.equal(saved.model,'openrouter/openai/test#high');
});

test('model search filters OpenRouter catalogs and selects by label or id',async()=>{
  const original=harness.invoke.bind(harness);
  const models=[
    {id:'anthropic/claude-sonnet',label:'Anthropic: Claude Sonnet'},
    {id:'openai/gpt-5',label:'OpenAI: GPT-5'},
    {id:'google/gemini',label:'Google: Gemini'},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='agent_models')return models;
    if(command==='agent_settings')return {provider:'openrouter_api',backend:'openrouter_api',model:'',configured:false,credential_storage:'system_keychain',bridge_available:true};
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const trigger=document.querySelector('[aria-label="Model"]');
  await click(trigger);
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),
    ['anthropic/claude-sonnet','openai/gpt-5','google/gemini','__custom__']);
  const search=document.querySelector('.searchable-select-search input');
  await setValue(search,'claude');
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['anthropic/claude-sonnet']);
  await setValue(search,'gpt-5');
  assert.deepEqual([...document.querySelectorAll('.searchable-select-option')].map(option=>option.dataset.value),['openai/gpt-5']);
  await click(modelOption('openai/gpt-5'));
  assert.equal(trigger.dataset.value,'openai/gpt-5');
  assert.equal(trigger.textContent,'OpenAI: GPT-5');
  assert.equal(document.querySelector('.searchable-select-panel'),null);
});

test('settings consolidate provider and MCP settings in the Agent tab',async()=>{
  const mcpCalls=()=>harness.calls.filter(([name])=>name==='mcp_settings').length;
  const beforeOpen=mcpCalls();
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  const tabs=()=>[...document.querySelectorAll('.settings-tabs [role="tab"]')];
  const panel=id=>document.getElementById(`settings-panel-${id}`);
  assert.deepEqual(tabs().map(tab=>tab.textContent),['Agent','Units','Cloud','Storage']);
  assert.equal(tabs()[0].getAttribute('aria-selected'),'true');
  assert.equal(panel('agent').hidden,false);assert.equal(panel('storage').hidden,true);
  assert.ok(mcpCalls()>beforeOpen,'Opening Agent starts the live MCP feed');
  assert.equal(panel('agent').querySelector('[aria-label="MCP client configuration"]').value,'{}');
  await act(async()=>{tabs()[0].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true}));});
  assert.equal(tabs()[3].getAttribute('aria-selected'),'true','Arrow keys wrap to the last tab');
  assert.equal(panel('storage').hidden,false);assert.equal(panel('agent').hidden,true);
  await click(tabs()[1]);
  const lengthSelect=panel('units').querySelector('select'),footerUnit=document.querySelector('.footer-unit');
  assert.equal(lengthSelect.value,'mm');assert.equal(footerUnit.textContent,'Millimetres');
  await setValue(lengthSelect,'in','change');
  assert.equal(footerUnit.textContent,'Inches','Settings and the footer share one length unit');
  await click(footerUnit);
  assert.equal(lengthSelect.value,'mm','The footer toggle updates Settings');
  await click(document.querySelector('[aria-label="Close settings"]'));
  await act(async()=>harness.menu.onmessage('settings'));await flush(30);
  assert.equal(tabs()[0].getAttribute('aria-selected'),'true','Reopening starts on the primary tab');
  await click(document.querySelector('[aria-label="Close settings"]'));
});

const deferred=()=>{let resolve,reject;const promise=new Promise((yes,no)=>{resolve=yes;reject=no;});return {promise,resolve,reject};};
const agentTurn=(id,workspace_id,state='running')=>({id,workspace_id,state,text:'',activity:'Connecting to the model',error:null,artifacts:[]});
async function submitPrompt(text){if(document.getElementById('panel-assistant').hidden)await click(document.getElementById('tab-assistant'));await setValue(document.getElementById('model-prompt'),text);await act(async()=>{document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}));});}
async function pressEnter(){await act(async()=>{document.getElementById('model-prompt').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));});}
const status=()=>document.querySelector('[data-agent-chrome-status]')?.textContent??'';
const stopAssistant=()=>document.querySelector('[aria-label="Stop assistant"]');
test('agent submission acknowledges before IPC replies and queues one Stop for its accepted turn',async()=>{
  const start=deferred(),invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);return start.promise;}
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled'};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('Make a small bracket');
  assert.equal(status(),'Starting request…');assert.ok(stopAssistant());
  await act(async()=>document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true})));
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').length,1);
  await click(stopAssistant());assert.equal(status(),'Stopping…');assert.equal(stopAssistant().disabled,true);
  assert.equal(harness.calls.some(([name])=>name==='agent_stop'),false,'No turn ID exists before admission replies');
  turn=agentTurn('accepted-a','workspace-1');
  await act(async()=>{start.resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args),[{turnId:'accepted-a'}]);
  assert.equal(status(),'');assert.equal(document.getElementById('model-prompt').textContent,'Make a small bracket');
});

test('composer clears immediately and queues a message while the assistant is busy',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);if(starts.length>1)setTimeout(()=>next.resolve({...agentTurn('queued','workspace-1'),state:'succeeded',text:'Done'}),5);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  assert.equal(document.getElementById('model-prompt').textContent,'','The composer clears before the assistant accepts the message');
  await setValue(document.getElementById('model-prompt'),'Second request');
  await pressEnter();
  assert.equal(document.getElementById('model-prompt').textContent,'','A queued send clears the composer immediately');
  assert.match(document.querySelector('.conversation').textContent,/Second request/,'The queued message is visible');
  assert.equal(starts.length,1,'The busy assistant does not start a second turn');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  assert.equal(starts.length,1,'The queued message waits for the running turn');
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(starts.length,2,'The queued message starts after the turn finishes');
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Second request');
  await flush(20);
});

test('a queued message can be removed before it starts',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await submitPrompt('Second request');
  assert.equal(starts.length,1,'The busy assistant does not start a second turn');
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Delete message"]'));
  assert.equal(document.querySelector('.chat-message.queued'),null,'The queued message is removed');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(starts.length,1,'A removed queued message is not sent');
});

test('a queued message can be sent now and interrupts the running reply',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled',activity:''};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await setValue(document.getElementById('model-prompt'),'Second request');
  await pressEnter();
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Send now"]'));
  await flush(20);
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args.turnId),['first'],'Send now stops the reply in flight');
  assert.equal(starts.length,2,'Send now starts the queued message immediately');
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Second request');
  await act(async()=>{starts[1].resolve({...agentTurn('second','workspace-1'),state:'succeeded',text:'Done'});await new Promise(resolve=>setTimeout(resolve,10));});
  await flush(20);
});

test('a queued message can be edited before it starts',async()=>{
  const starts=[],invoke=harness.invoke.bind(harness);let turn=null;
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_start'){harness.calls.push([command,args]);const next=deferred();starts.push(next);return next.promise;}
    return invoke(command,args);
  };
  await submitPrompt('First request');
  await submitPrompt('Second request');
  const queued=document.querySelector('.chat-message.queued');
  assert.ok(queued,'The queued message is visible');
  await click(queued.querySelector('[aria-label="Edit message"]'));
  const editor=document.querySelector('[aria-label="Edit queued message"]');
  assert.ok(editor,'The queued message opens an editor');
  await setValue(editor,'Edited request');
  await click([...document.querySelectorAll('.chat-message.queued button')].find(button=>button.textContent==='Save'));
  assert.match(document.querySelector('.chat-message.queued').textContent,/Edited request/,'The edited text replaces the queued message');
  turn=agentTurn('first','workspace-1');
  await act(async()=>{starts[0].resolve(turn);await new Promise(resolve=>setTimeout(resolve,10));});
  await flush();
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'first',turn});});
  await flush(20);
  assert.equal(harness.calls.filter(([name])=>name==='agent_start').at(-1)[1].prompt,'Edited request','The edited text is what gets sent');
  await act(async()=>{starts[1].resolve({...agentTurn('second','workspace-1'),state:'succeeded',text:'Done'});await new Promise(resolve=>setTimeout(resolve,10));});
  await flush(20);
});

test('a queued Stop and late start reply stay bound to the original workspace',async()=>{
  const starts={'workspace-1':deferred(),'workspace-2':deferred()},turns={},invoke=harness.invoke.bind(harness);
  const other=fixture();other.workspace_id='workspace-2';other.name='Second document';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(other);
    if(command==='agent_start'){harness.calls.push([command,args]);return starts[args.workspace].promise;}
    if(command==='agent_conversation')return {messages:[],turn:turns[args.workspace]||null};
    if(command==='agent_stop'){harness.calls.push([command,args]);turns['workspace-1']=agentTurn('first','workspace-1','cancelled');return turns['workspace-1'];}
    return invoke(command,args);
  };
  await submitPrompt('First idea');await click(stopAssistant());
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});
  await submitPrompt('Second idea');assert.equal(status(),'Starting request…');
  assert.equal(document.getElementById('model-prompt').textContent,'','The composer clears immediately for the new request');
  assert.match(document.querySelector('.conversation').textContent,/Second idea/,'The new request is visible before the assistant accepts it');
  turns['workspace-1']=agentTurn('first','workspace-1');
  await act(async()=>{starts['workspace-1'].resolve(turns['workspace-1']);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'Starting request…','Completing the background request must not clear the focused start');
  assert.equal(document.getElementById('model-prompt').textContent,'');
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_start').map(([,args])=>args.workspace),['workspace-1','workspace-2']);
  assert.deepEqual(harness.calls.filter(([name])=>name==='agent_stop').map(([,args])=>args.turnId),['first']);
  turns['workspace-2']=agentTurn('second','workspace-2','succeeded');
  await act(async()=>{starts['workspace-2'].resolve(turns['workspace-2']);await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'');assert.equal(document.querySelector('.document-name').textContent,'Second document');
});

test('late start and conversation replies cannot revive a completed agent turn',async()=>{
  const start=deferred(),staleConversation=deferred(),invoke=harness.invoke.bind(harness);let turn=null,holdConversation=true;
  harness.invoke=async(command,args)=>{
    if(command==='agent_start'){harness.calls.push([command,args]);return start.promise;}
    if(command==='agent_conversation'){if(holdConversation){holdConversation=false;return staleConversation.promise;}return {messages:[],turn};}
    return invoke(command,args);
  };
  await submitPrompt('A quick change');turn=agentTurn('quick','workspace-1');
  await act(async()=>harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'quick',turn}));
  turn={...turn,state:'succeeded',text:'Done'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'quick',turn});await new Promise(resolve=>setTimeout(resolve,5));});
  await act(async()=>{staleConversation.resolve({messages:[],turn:agentTurn('quick','workspace-1')});start.resolve(agentTurn('quick','workspace-1'));await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(status(),'');assert.equal(stopAssistant(),null);assert.equal(document.querySelector('.streaming'),null);
});

test('a late cancelling reply cannot replace a terminal event or a newer agent turn',async()=>{
  const stop=deferred(),invoke=harness.invoke.bind(harness);let turn=agentTurn('old','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_stop'){harness.calls.push([command,args]);return stop.promise;}
    return invoke(command,args);
  };
  await submitPrompt('Original request');
  // Do not await a deliberately held native Stop reply.
  await act(async()=>{stopAssistant().click();});assert.equal(status(),'Stopping…');
  turn={...turn,state:'cancelled'};
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'old',turn});await new Promise(resolve=>setTimeout(resolve,5));});
  turn=agentTurn('new','workspace-1');await submitPrompt('New request');
  await act(async()=>{stop.resolve(agentTurn('old','workspace-1','cancelling'));await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(status(),'Connecting to the model');assert.equal(stopAssistant().disabled,false);
});

test('a cancelled unaccepted request does not open settings for a late configuration error',async()=>{
  const start=deferred(),invoke=harness.invoke.bind(harness);
  harness.invoke=(command,args)=>command==='agent_start'?start.promise:invoke(command,args);
  await submitPrompt('Try this idea');await click(stopAssistant());
  await act(async()=>{start.reject({code:'LLM_NOT_CONFIGURED',message:'Missing key'});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(document.querySelector('dialog').open,false);assert.equal(document.querySelector('[role="alert"]'),null);assert.equal(status(),'');
});

test('Stop still reaches an accepted turn while its conversation refresh is pending',async()=>{
  const conversation=deferred(),invoke=harness.invoke.bind(harness);let turn=agentTurn('accepted','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return conversation.promise;
    if(command==='agent_stop'){harness.calls.push([command,args]);turn={...turn,state:'cancelled'};return turn;}
    return invoke(command,args);
  };
  await submitPrompt('A slow conversation refresh');await click(stopAssistant());
  assert.ok(harness.calls.some(([name,args])=>name==='agent_stop'&&args.turnId==='accepted'));
  await act(async()=>{conversation.resolve({messages:[],turn:agentTurn('accepted','workspace-1')});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(status(),'');assert.equal(stopAssistant(),null);
});

test('a failed Stop preserves streamed text and permits retry without reviving an old snapshot',async()=>{
  const stop=deferred(),invoke=harness.invoke.bind(harness);const turn=agentTurn('retry','workspace-1');
  harness.invoke=async(command,args)=>{
    if(command==='agent_start')return turn;
    if(command==='agent_conversation')return {messages:[],turn};
    if(command==='agent_stop')return stop.promise;
    return invoke(command,args);
  };
  await submitPrompt('Stream while stopping');
  await act(async()=>harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'retry',delta:'Some text'}));
  await act(async()=>stopAssistant().click());
  await act(async()=>harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'retry',delta:' continues'}));
  await act(async()=>{stop.reject({message:'Try stopping again'});await new Promise(resolve=>setTimeout(resolve,5));});
  assert.equal(stopAssistant().disabled,false);assert.equal(status(),'Connecting to the model');
  assert.match(document.querySelector('.streaming').textContent,/Some text continues/);
});

test('example entry points are absent from Assistant, empty models, movement and menu dispatch',async()=>{
  assert.equal(document.querySelector('.starter-disclosure'),null);
  assert.equal(button('Rail & carriage example'),undefined);
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await openMotion();
  assert.ok(button('Set up movement'));
  assert.equal(button('Try a moving example'),undefined);
  assert.equal(button('Try an example'),undefined);
  assert.doesNotMatch(document.querySelector('.empty').textContent,/example/i);
  await act(async()=>harness.menu.onmessage('example-channel'));
  assert.equal(harness.calls.some(([name])=>name==='example'),false);
});

test('native Undo edits focused text without undoing the committed CAD model',async()=>{
  const edits=[];document.execCommand=command=>{edits.push(command);return true;};
  await click(button('Assistant'));
  await act(async()=>document.getElementById('model-prompt').focus());
  await act(async()=>harness.menu.onmessage('undo'));
  assert.deepEqual(edits,['undo']);assert.ok(!harness.calls.some(([name])=>name==='undo'));
  assert.ok(harness.calls.some(([name,args])=>name==='update_native_menu'&&args.status.editing));
  delete document.execCommand;
});

test('native Model commands share inspector visibility and publish current menu state',async()=>{
  assert.equal(button('File'),undefined);
  await click(button('rail'));
  await act(async()=>harness.menu.onmessage('isolate'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===false));
  assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  let menu=harness.calls.filter(([name])=>name==='update_native_menu').at(-1)[1].status;
  assert.equal(menu.has_selection,true);assert.equal(menu.has_hidden_parts,true);
  await act(async()=>harness.menu.onmessage('show-all'));
  assert.ok(document.querySelector('[aria-label="Hide carriage"]'));
  assert.ok(harness.viewer.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&visible===true));
  await act(async()=>harness.menu.onmessage('panel-motion'));
  menu=harness.calls.filter(([name])=>name==='update_native_menu').at(-1)[1].status;
  assert.equal(menu.inspector,'motion');assert.equal(menu.has_hidden_parts,false);
  assert.equal(document.getElementById('panel-motion').hidden,false);
});

test('simulation availability follows the native capability reason for closed graphs',async()=>{
  harness.project.motion.constraints={position_error_m:0,axis_error_rad:0,path_certified:true};
  harness.project.motion.simulation_unavailable_reason=null;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await openMotion();
  await chooseMotionTask('Physics');
  assert.equal(button('Run simulation').disabled,false,'Supported physical closure is explicitly available');
  harness.project.motion.simulation_unavailable_reason='Simulation for gear couplings is not available yet';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(button('Run simulation').disabled,true);
  assert.match(document.getElementById('panel-motion').textContent,/Simulation for gear couplings is not available yet/);
  delete harness.project.motion.simulation_unavailable_reason;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(button('Run simulation').disabled,true,'Legacy snapshots do not silently enable an unknown closure mapping');
});

for(const recover of [true,false])test(`display generation refresh ${recover?'recovers a stale load':'bounds repeated load failures'}`,async()=>{
  const first=fixture();first.workspace_id='workspace-2';first.revision='r2';first.display_generation='display-a';first.motion={...first.motion,workspace_id:first.workspace_id,revision:first.revision};
  const fresh={...first,display_generation:'display-b'};
  const invoke=harness.invoke.bind(harness);let loads=0;
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(first);}
    if(command==='project'&&args.workspace==='workspace-2'){harness.calls.push([command,args]);return structuredClone(fresh);}
    return invoke(command,args);
  };
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'&&(++loads===1||!recover))throw new Error('Expired display descriptor');};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,30));});await flush();
  assert.equal(loads,2,'The fresh generation must reload even when the design revision is unchanged');
  assert.equal(harness.calls.filter(([name,args])=>name==='project'&&args.workspace==='workspace-2').length,1,'Only one automatic refresh may follow consecutive failures');
  if(recover)assert.equal(document.querySelector('[role="alert"]'),null);
  else assert.match(document.querySelector('[role="alert"]').textContent,/Expired display descriptor/);
});

test('a cache lost after metadata was read exposes Restore display without executing a build',async()=>{
  const first=fixture();first.workspace_id='workspace-2';first.revision='r2';first.display_generation='display-a';first.motion={...first.motion,workspace_id:first.workspace_id,revision:first.revision};
  const missing={...first,display_error:{code:'DISPLAY_CACHE_MISSING',message:'Display data is missing. Restore display to regenerate it.'}};
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(first);}
    if(command==='project'&&args.workspace==='workspace-2'){harness.calls.push([command,args]);return structuredClone(missing);}
    return invoke(command,args);
  };
  harness.load=async(model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'&&model.parts.length)throw new Error('Missing display file');};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,30));});await flush();
  assert.ok(button('Restore display'));
  assert.equal(harness.calls.some(([name])=>name==='rebuild'||name==='repair_display'),false,'Refreshing a read must not execute source automatically');
  assert.equal(harness.calls.filter(([name,args])=>name==='project'&&args.workspace==='workspace-2').length,1);
});

test('same-revision repair preserves inspector visibility and selection',async()=>{
  harness.project.display_generation='display-a';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));await openMotion();
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_generation='display-b';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  assert.equal(document.querySelector('.part-select[aria-pressed="true"]').textContent.trim(),'rail');
  assert.equal(document.getElementById('panel-motion').hidden,false);
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);
});

test('missing cached files retain an already presented scene and its inspector state',async()=>{
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore the cached files'};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(button('Restore display'));assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  assert.equal(document.querySelector('.part-select[aria-pressed="true"]').textContent.trim(),'rail');
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads,'Available verified geometry should stay displayed');
  assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);
});

test('returning to a retained scene cancels an intervening load even when cache files are missing',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.name='Second workspace';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(other);
    if(command==='switch_project')return {...structuredClone(harness.project),display_error:{code:'DISPLAY_CACHE_MISSING',message:'Restore the cached files'}};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},{workspace_id:'workspace-2',name:'Second workspace',running:0}];
    return invoke(command,args);
  };
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'){entered.resolve();await hold.promise;}};
  await click(document.querySelector('[aria-label="Hide carriage"]'));await click(button('rail'));
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;await flush();
  assert.ok(document.querySelector('[aria-label="Hide carriage"]'),'Changing workspace resets its UI visibility intent');assert.equal(document.querySelector('.part-select[aria-pressed="true"]'),null);
  await act(async()=>harness.select({revision:'r1',instance_id:'rail',entity_id:'face:0'}));assert.equal(document.querySelector('.part-select[aria-pressed="true"]'),null,'Picks from the previous workspace cannot select the new document');
  await act(async()=>harness.view.onmessage({id:'pending-capture',workspace_id:'workspace-2',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.captureCalls||0,0,'A previous workspace scene must never be captured under the incoming workspace');assert.equal(harness.calls.find(([name,args])=>name==='complete_view'&&args.requestId==='pending-capture')[1].reply.error.code,'VIEW_NOT_READY');
  await act(async()=>harness.annotation({kind:'distance',label:'Old workspace dimension',value:99,part:'rail',start:[0,0,0],end:[99,0,0]}));assert.equal(document.getElementById('panel-model').hidden,false);assert.equal(document.body.textContent.includes('Old workspace dimension'),false);
  await act(async()=>{harness.menu.onmessage('workspace:workspace-1');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.ok(button('Restore display'));assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);assert.ok(document.querySelector('[aria-label="Show carriage"]'),'The inspector must reflect the retained scene');
  await act(async()=>{hold.resolve();await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewport.hasScene('workspace-1','r1'),true);assert.equal(harness.viewport.hasScene('workspace-2','r1'),false);
});

test('visibility chosen during a new workspace load applies only to the incoming scene',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=(command,args)=>command==='new_scratchpad'?Promise.resolve(structuredClone(other)):invoke(command,args);
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace==='workspace-2'){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  await click(document.querySelector('[aria-label="Hide carriage"]'));
  assert.equal(harness.viewport.hidden.has('carriage'),false,'The previous scene must not receive incoming workspace visibility');
  await act(async()=>{hold.resolve();await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewport.hasScene('workspace-2','r1'),true);assert.equal(harness.viewport.hidden.has('carriage'),true);assert.ok(document.querySelector('[aria-label="Show carriage"]'));
});

test('Retry view reloads the same display generation without executing geometry',async()=>{
  const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.display_generation='same-display';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'||command==='project'&&args.workspace===other.workspace_id){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  let attempts=0;harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id&&++attempts===1)throw new Error('Renderer setup failed');};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
  assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Renderer setup failed/);
  await click(button('Retry view'));
  assert.equal(attempts,2);
  assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'false');
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

for(const hide of [false,true])test(`incoming scene preserves queued camera and ${hide?'clears hidden':'retains visible'} selection`,async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'true');
  assert.match(document.querySelector('.view-recovery').textContent,/Loading model/);
  const calls=harness.viewer.length;
  await click(button('rail'));await act(async()=>harness.menu.onmessage('front'));
  assert.equal(harness.viewer.slice(calls).some(([name])=>name==='view'||name==='select'),false,'Pending commands must not affect the prior scene');
  if(hide)await click(document.querySelector('[aria-label="Hide rail"]'));
  await act(async()=>hold.resolve());await flush();
  assert.equal(harness.viewport.selection?.instance_id,hide?undefined:'rail');
  assert.equal(document.querySelector('.part-select[aria-pressed="true"]')?.textContent.trim(),hide?undefined:'rail');
  assert.ok(harness.viewer.slice(calls).some(([name,view])=>name==='view'&&view==='front'));
  assert.equal(document.querySelector('.view-recovery'),null);
});

test('a superseded scene failure cannot overwrite the current ready view',async()=>{
  const hold=deferred(),entered=deferred(),invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  let opens=0;harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(opens++?harness.project:other);}return invoke(command,args);};
  harness.load=async(_model,_revision,_artifact,workspace)=>{if(workspace===other.workspace_id){entered.resolve();await hold.promise;}};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await entered.promise;
  await act(async()=>harness.menu.onmessage('front'));
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});
  await act(async()=>hold.reject(new Error('Superseded renderer failure')));await flush();
  assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'false');
  assert.equal(harness.viewer.some(([name,view])=>name==='view'&&view==='front'),false,'A camera command must stay scoped to its document');
});

test('graphics loss suspends captures and restores the current view without executing geometry',async()=>{
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));
  const loads=harness.viewer.filter(([name])=>name==='load').length;
  await act(async()=>harness.graphics('lost'));
  assert.match(document.querySelector('.view-recovery').textContent,/Waiting for graphics/);
  assert.equal(button('Retry view'),undefined);assert.equal(document.querySelector('.viewport').getAttribute('aria-busy'),'true');
  await act(async()=>harness.menu.onmessage('front'));
  await act(async()=>harness.view.onmessage({id:'lost-capture',workspace_id:'workspace-1',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.error.code,'VIEW_NOT_READY');
  assert.equal(harness.captureCalls||0,0);assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.ok(harness.calls.some(([name])=>name==='save_project'));
  await act(async()=>harness.graphics('restored'));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);assert.equal(document.querySelector('.view-recovery'),null);
  assert.equal(harness.viewport.selection.instance_id,'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));assert.ok(harness.viewer.some(([name,direction])=>name==='view'&&direction==='front'));
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

test('graphics restoration loads the newly focused document and exposes retry if renderer setup still fails',async()=>{
  const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.motion={...other.motion,workspace_id:other.workspace_id};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'||command==='project'&&args.workspace===other.workspace_id){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  await act(async()=>harness.graphics('lost'));const loads=harness.viewer.filter(([name])=>name==='load').length;
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  harness.load=async()=>{throw new Error('Restored renderer setup failed');};
  await act(async()=>harness.graphics('restored'));await flush();assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Restored renderer setup failed/);assert.ok(button('Retry view'));
  harness.load=null;await click(button('Retry view'));assert.equal(harness.viewport.presented.workspace,other.workspace_id);assert.equal(document.querySelector('.view-recovery'),null);
});

test('missing display cache after graphics loss preserves logical intent until explicit restoration',async()=>{
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));
  await act(async()=>harness.graphics('lost'));const loads=harness.viewer.filter(([name])=>name==='load').length;
  harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore the display cache'};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await act(async()=>harness.graphics('restored'));await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads,'An empty scene must not erase retained camera and selection intent');assert.ok(button('Restore display'));
  assert.equal(harness.viewport.presented,null);assert.equal(document.querySelector('.part-select[aria-pressed="true"] .explorer-part-caption > span').textContent.trim(),'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));
  await act(async()=>harness.menu.onmessage('front'));
  assert.equal(harness.calls.some(([name])=>name==='repair_display'||name==='rebuild'),false);
  delete harness.project.display_error;harness.project.display_generation='restored-display';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads+1);assert.equal(harness.viewport.selection.instance_id,'rail');assert.ok(document.querySelector('[aria-label="Show carriage"]'));assert.equal(document.querySelector('.view-recovery'),null);assert.ok(harness.viewer.some(([name,direction])=>name==='view'&&direction==='front'));
});

async function restartWithGraphicsFailure(attempts=1){
  await act(async()=>root.unmount());harness.startupFailures=attempts;
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
}

test('renderer startup failure keeps workspace commands available and explicit retry restores current preferences',async()=>{
  await restartWithGraphicsFailure(2);const attempts=harness.constructions,loads=harness.viewer.filter(([name])=>name==='load').length;
  assert.match(document.querySelector('.view-recovery [role="alert"]').textContent,/Synthetic WebGL initialization failure/);assert.ok(document.querySelector('[aria-label="Assistant"]'));
  await click(button('rail'));await click(document.querySelector('[aria-label="Hide carriage"]'));await act(async()=>{harness.menu.onmessage('select-edge');harness.menu.onmessage('advanced');harness.menu.onmessage('front');});
  await openMotion();await click(document.querySelector('[aria-label="Drag in canvas"]'));
  await act(async()=>harness.view.onmessage({id:'startup-dimensions',workspace_id:'workspace-1',revision:'r1',command:'dimensions',arguments:{visible:true,scope:'all'}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.data.visible,true,'Display preferences can be queued before a renderer exists');
  await act(async()=>harness.view.onmessage({id:'startup-capture',workspace_id:'workspace-1',revision:'r1',command:'capture',arguments:{}}));
  assert.equal(harness.calls.findLast(([name])=>name==='complete_view')[1].reply.error.code,'VIEW_NOT_READY');assert.equal(harness.captureCalls||0,0);
  await act(async()=>{harness.menu.onmessage('save');harness.menu.onmessage('export-step');});await flush();
  assert.ok(harness.calls.some(([name])=>name==='save_project'));assert.ok(harness.calls.some(([name,args])=>name==='export'&&args.workspace==='workspace-1'&&args.revision==='r1'&&args.format==='STEP'));assert.equal(harness.constructions,attempts,'Document refresh must not loop graphics creation');
  await click(button('Retry view'));assert.equal(harness.constructions,attempts+1);assert.ok(button('Retry view'));assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);
  const start=harness.viewer.length;await click(button('Retry view'));await flush();assert.equal(harness.constructions,attempts+2);assert.equal(document.querySelector('.view-recovery'),null);assert.equal(harness.viewport.selection.instance_id,'rail');
  const calls=harness.viewer.slice(start);assert.ok(calls.some(([name,visible,scope])=>name==='dimensions'&&visible&&scope==='all'));assert.ok(calls.some(([name,mode])=>name==='selectionMode'&&mode==='edge'));assert.ok(calls.some(([name,enabled])=>name==='advanced'&&enabled));assert.ok(calls.some(([name,enabled])=>name==='manipulation'&&enabled));assert.ok(calls.some(([name,direction])=>name==='view'&&direction==='front'));assert.ok(calls.some(([name,id,visible])=>name==='visible'&&id==='carriage'&&!visible));
  assert.equal(harness.calls.some(([name])=>['rebuild','repair_display','parameter','example'].includes(name)),false);
});

test('renderer startup retry loads the focused document and rejects stale callbacks from a disposed viewport',async()=>{
  const oldGraphics=harness.graphics;await restartWithGraphicsFailure();const invoke=harness.invoke.bind(harness),other=fixture();other.workspace_id='workspace-2';other.revision='r2';other.name='Second document';other.motion={...other.motion,workspace_id:other.workspace_id,revision:other.revision};
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){harness.calls.push([command,args]);return structuredClone(other);}return invoke(command,args);};
  await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await act(async()=>harness.menu.onmessage('top'));const start=harness.viewer.length;
  await click(button('Retry view'));await flush();assert.equal(harness.viewport.presented.workspace,other.workspace_id);assert.equal(harness.viewport.presented.revision,other.revision);assert.ok(harness.viewer.slice(start).some(([name,direction])=>name==='view'&&direction==='top'));assert.equal(document.querySelector('.view-recovery'),null);
  await act(async()=>{oldGraphics('lost');oldGraphics('restored');});await flush();assert.equal(document.querySelector('.view-recovery'),null,'Disposed viewport events cannot overwrite a replacement');
});

test('cache cleanup explains display eviction and retains a matching presented scene on refresh',async()=>{
  const invoke=harness.invoke.bind(harness);harness.invoke=async(command,args)=>{if(command==='clean_cache'){harness.calls.push([command,args]);return {bytes_removed:1048576,already_running:false,retained_unmanaged:0,errors:[],evicted_display_revisions:2,display_budget_exceeded:true};}return invoke(command,args);};
  await act(async()=>harness.menu.onmessage('settings'));await click(document.querySelector('[data-settings-tab="storage"]'));await click(button('Clean cache'));await click(document.querySelector('[aria-label="Close settings"]'));
  assert.match(document.querySelector('.notice').textContent,/Display data for 2 workspace/);assert.match(document.querySelector('.notice').textContent,/above the cache target/);
  const loads=harness.viewer.filter(([name])=>name==='load').length;harness.project.display_error={code:'DISPLAY_CACHE_MISSING',message:'Restore display data'};harness.project.display_generation='evicted';
  await act(async()=>harness.activity.onmessage({workspace_id:'workspace-1',kind:'refresh'}));await flush();assert.equal(harness.viewer.filter(([name])=>name==='load').length,loads);assert.ok(button('Restore display'));assert.equal(harness.calls.some(([name])=>name==='rebuild'||name==='repair_display'),false);
});


test('malformed conversation reply stays an actionable error instead of clearing the workspace',async()=>{
 const invoke=harness.invoke.bind(harness);
 const other={...fixture(),workspace_id:'workspace-2',name:'Second workspace'};
 harness.invoke=async(command,args)=>command==='agent_conversation'?{}:command==='new_scratchpad'?structuredClone(other):invoke(command,args);
 await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
 assert.ok(document.querySelector('.app'));
 assert.match(document.body.textContent,/conversation reply is invalid/);
});

test('malformed project reply preserves the current workspace and shows recovery guidance',async()=>{
 const invoke=harness.invoke.bind(harness);
 harness.invoke=async(command,args)=>command==='new_scratchpad'?{workspace_id:'bad',revision:'r2',model:{}}:invoke(command,args);
 await act(async()=>{harness.menu.onmessage('new');await new Promise(resolve=>setTimeout(resolve,10));});await flush();
 assert.ok(document.querySelector('.app'));
 assert.match(document.body.textContent,/workspace reply is invalid/);
 assert.match(document.querySelector('.document-name').textContent,/Rail assembly/);
});
test('viewport selection becomes lettered reference chips sent with the prompt',async()=>{
  harness.project.model.parts[0].source={file:'parts/rail.py',line:4};
  harness.project.model.parts[0].features={top:['face:2']};
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')].map(chip=>chip.textContent);
  const rail={revision:'r1',instance_id:'rail',entity_id:'face:2'},carriage={revision:'r1',instance_id:'carriage',entity_id:'part:0'};
  await act(async()=>{harness.select(rail);});
  assert.deepEqual(chips(),['railtop · parts/rail.py'],'A single selection is attached without a letter');
  await act(async()=>{harness.viewport.onSelect(carriage,'additive');});
  assert.deepEqual(chips(),['Arailtop · parts/rail.py','BcarriageObject']);
  assert.deepEqual(harness.viewport.selection,carriage,'The latest additive pick becomes the inspected selection');
  assert.ok(harness.calls.some(([name,args])=>name==='set_selection'&&args.entities.length===2),'External agents see both references');
  // Leaving one out keeps it selected but sends, and letters, only the rest.
  await click(document.querySelector('[aria-label="Leave rail top out of the message"]'));
  assert.deepEqual(chips(),['railtop · parts/rail.py↺','carriageObject']);
  await click(document.querySelector('[aria-label="Include rail top"]'));
  harness.viewport.capture=options=>{harness.viewportCapture=options;return {image:'iVBORw0KGgo='};};
  await submitPrompt('Make A flush with B');await flush();
  const start=harness.calls.find(([name])=>name==='agent_start')?.[1];
  assert.deepEqual(start.references,[rail,carriage]);
  assert.equal(start.image,'iVBORw0KGgo=');
  assert.equal(harness.viewportCapture.dimensions,false,'The reference screenshot stays uncluttered');
  // Sending clears the composer selection; rebuild it, then shift-click removes one pick.
  assert.equal(document.querySelector('.composer-references'),null);
  await act(async()=>{harness.select(rail);});
  await act(async()=>{harness.viewport.onSelect(carriage,'additive');});
  assert.deepEqual(chips(),['Arailtop · parts/rail.py','BcarriageObject']);
  await act(async()=>{harness.viewport.onSelect(carriage,'additive');});
  assert.deepEqual(chips(),['railtop · parts/rail.py']);
  await act(async()=>{harness.select(null);});
  assert.equal(document.querySelector('.composer-references'),null);
});

test('fill selection aggregates faces into one reference chip while highlighting the whole region',async()=>{
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')].map(chip=>chip.textContent);
  const face0={revision:'r1',instance_id:'rail',entity_id:'face:0'};
  const face1={revision:'r1',instance_id:'rail',entity_id:'face:1'};
  const face2={revision:'r1',instance_id:'rail',entity_id:'face:2'};
  await act(async()=>{harness.viewport.onSelect(face0,'fill',[face0,face1,face2]);});
  assert.equal(chips().length,1,'Fill selection produces a single aggregated chip');
  assert.match(chips()[0],/railFace/);
  const refCall=harness.viewer.findLast(([name])=>name==='references');
  assert.ok(refCall,'Viewer receives references');
  assert.equal(refCall[1].length,3,'All three faces in the fill region are highlighted');
  assert.deepEqual(refCall[2],[face1,face2],'Only the primary face receives a letter badge');
  await submitPrompt('Move this face');await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
  assert.equal(start.references.length,1,'Prompt attaches one aggregated reference');
  assert.deepEqual(start.references[0],{...face0,fill_entities:[face0,face1,face2]});
});

test('Assistant @ mentions show shorthand inline chips without a top folder summary',async()=>{
  const prompt=document.getElementById('model-prompt');
  await act(async()=>{prompt.focus();});
  await setValue(prompt,'Tidy @parts');
  const picker=document.querySelector('.mention-picker');
  assert.ok(picker,'Typing @ opens the file and folder picker');
  const options=[...picker.querySelectorAll('.mention-option')].map(option=>option.textContent);
  assert.ok(options.some(option=>option.startsWith('parts')&&option.endsWith('folder')),'The project folder is offered');
  assert.ok(options.some(option=>option.includes('parts/rail.py')),'Files inside the folder are offered too');
  await click(picker.querySelector('.mention-option'));
  assert.equal(document.querySelector('.mention-picker'),null,'Choosing a path closes the picker');
  const folderChip=prompt.querySelector('.req-chip.folder-chip');
  assert.ok(folderChip,'The chosen folder renders as an inline chip');
  assert.equal(folderChip.textContent,'parts');
  assert.equal(folderChip.title,'parts');
  assert.equal(document.querySelector('.composer-folder-references'),null,'Embedded mentions are not duplicated in a top folder summary');
  await act(async()=>{document.querySelector('.prompt-form').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true}));});await flush();
  const start=harness.calls.find(([name])=>name==='agent_start')?.[1];
  assert.equal(start.prompt,'Tidy @parts ');
  assert.deepEqual(start.folders,['parts']);
  await setValue(prompt,'Inspect @rail');
  const fileOption=[...document.querySelectorAll('.mention-picker .mention-option')].find(option=>option.textContent.includes('parts/rail.py'));
  assert.ok(fileOption,'Files inside the folder are selectable');
  await click(fileOption);
  const fileChip=prompt.querySelector('.req-chip');
  assert.ok(fileChip,'The chosen file renders as an inline shorthand chip');
  assert.equal(fileChip.textContent,'rail.py');
  assert.equal(fileChip.title,'parts/rail.py');
  assert.equal(document.querySelector('.composer-folder-references'),null,'Embedded file mentions do not summarize their parent folder at top');
});

test('chat history searches date groups and supports keyboard selection and dismissal',async()=>{
  const today=new Date();today.setHours(12,0,0,0);
  const timestamp=days=>{const date=new Date(today);date.setDate(date.getDate()-days);return date.getTime();};
  const chats=[['current','Rail dimensions',0],['motor','Motor setup',1],['hinge','Hinge clearance',4],['old','First design',20]].map(([id,title,days])=>({id,title,created_at:timestamp(days),updated_at:timestamp(days),message_count:2}));
  let activeId='current';const original=harness.invoke.bind(harness),selections=[];
  const reply=()=>({active_chat_id:activeId,chats,messages:[{role:'assistant',text:`Conversation ${activeId}`}],turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){selections.push(args.chatId);activeId=args.chatId;return reply();}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const trigger=()=>document.querySelector('[aria-label="Chat history"]');
  const popup=()=>document.querySelector('.chat-history-popover');
  await click(trigger());
  assert.equal(document.activeElement.getAttribute('aria-label'),'Search chats');
  assert.deepEqual([...popup().querySelectorAll('.chat-history-date')].map(node=>node.textContent),['Today','Yesterday','Previous 7 days','Older']);
  assert.equal(popup().querySelectorAll('[role="option"]').length,4);
  await setValue(popup().querySelector('input'),'not found');
  assert.match(popup().textContent,/No matching chats/);
  await setValue(popup().querySelector('input'),'motor');
  assert.equal(popup().querySelectorAll('[role="option"]').length,1);
  await act(async()=>popup().querySelector('input').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));
  await flush();
  assert.deepEqual(selections,['motor']);assert.ok(!popup());
  assert.match(document.querySelector('.conversation').textContent,/Conversation motor/);
  await click(trigger());
  await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true,cancelable:true})));
  assert.equal(popup().querySelector('.highlighted').textContent,'Motor setup');
  await act(async()=>document.activeElement.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
  assert.ok(!popup());assert.equal(document.activeElement,trigger());
  await click(trigger());
  await act(async()=>document.body.dispatchEvent(new dom.window.Event('pointerdown',{bubbles:true})));
  assert.ok(!popup());
});

test('assistant chat tabs can split beside each other like other panes',async()=>{
  const chats=[{id:'chat-1',title:'Rail dimensions',created_at:1,updated_at:2,message_count:2},{id:'chat-2',title:'Motor setup',created_at:3,updated_at:4,message_count:2}];
  const messages={'chat-1':[{role:'user',text:'Make the rail longer'},{role:'assistant',text:'Rail updated.'}],'chat-2':[{role:'user',text:'Set up the motor'},{role:'assistant',text:'Motor configured.'}]};
  chats.push(...Array.from({length:40},(_,index)=>({id:`history-${index}`,title:`History ${index}`,created_at:1,updated_at:1,message_count:100})));
  const reads=[];
  let activeId='chat-1';const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){
      if(args.chatId)reads.push(args.chatId);
      const id=args.chatId||activeId;
      return {active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[id]||[]),turn:null};
    }
    if(command==='agent_chat'){activeId=args.action==='select'?args.chatId:activeId;return {active_chat_id:activeId,chats:structuredClone(chats),messages:structuredClone(messages[activeId]||[]),turn:null};}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  assert.deepEqual(reads,[],'Hidden saved chats must not be fetched');
  assert.equal(document.querySelectorAll('.assistant-chat-pane').length,1,'Only a visible conversation is mounted');
  const dock=document.querySelector('#panel-assistant-dock .dock-area');
  assert.ok(dock);
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-group').length,1);
  const tab=document.querySelector('#panel-assistant-dock .dock-tab [data-tab="chat-2"]')?.closest('.dock-tab');
  const body=document.querySelector('#panel-assistant-dock .dock-body');
  assert.ok(tab&&body);
  body.getBoundingClientRect=()=>({left:0,top:0,width:400,height:600,right:400,bottom:600,x:0,y:0,toJSON(){}});
  const transfer={types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'chat-2',area:'chats'}),setData(){},effectAllowed:'move',dropEffect:'move'};
  await act(async()=>{
    const start=new dom.window.Event('dragstart',{bubbles:true,cancelable:true});
    Object.defineProperty(start,'dataTransfer',{value:transfer});
    tab.dispatchEvent(start);
    const over=new dom.window.Event('dragover',{bubbles:true,cancelable:true});
    Object.defineProperty(over,'dataTransfer',{value:transfer});
    Object.defineProperty(over,'clientX',{value:350});
    Object.defineProperty(over,'clientY',{value:300});
    body.dispatchEvent(over);
    const drop=new dom.window.Event('drop',{bubbles:true,cancelable:true});
    Object.defineProperty(drop,'dataTransfer',{value:transfer});
    Object.defineProperty(drop,'clientX',{value:350});
    Object.defineProperty(drop,'clientY',{value:300});
    body.dispatchEvent(drop);
    await new Promise(resolve=>setTimeout(resolve,20));
  });
  assert.ok(document.querySelector('#panel-assistant-dock .dock-split'),'Dropping a chat on a pane edge creates a split');
  assert.ok(document.querySelectorAll('#panel-assistant-dock .dock-group').length>=2);
  assert.match(document.querySelector('#panel-assistant-dock').textContent,/Rail updated/);
  assert.match(document.querySelector('#panel-assistant-dock').textContent,/Motor configured/);
  assert.deepEqual(reads,['chat-2'],'Splitting loads just the newly visible chat');
  const dropChat=async(body,x)=>{
    body.getBoundingClientRect=()=>({left:0,top:0,width:400,height:600,right:400,bottom:600});
    await act(async()=>{
      const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
      Object.defineProperties(event,{dataTransfer:{value:transfer},clientX:{value:x},clientY:{value:300}});
      body.dispatchEvent(event);
    });
    await flush();
  };
  for(let cycle=0;cycle<3;cycle++){
    const first=document.querySelector('#panel-assistant-dock .dock-body');
    await dropChat(first,200);
    await click(document.querySelector('#panel-assistant-dock [data-tab="chat-1"]'));
    assert.equal(document.querySelectorAll('.assistant-chat-pane').length,1,'Joining releases the hidden conversation DOM');
    assert.doesNotMatch(document.querySelector('#panel-assistant-dock').textContent,/Motor configured/);
    await dropChat(document.querySelector('#panel-assistant-dock .dock-body'),350);
    assert.equal(document.querySelectorAll('.assistant-chat-pane').length,2);
    assert.equal(reads.length,cycle+2,'Reopening a hidden pane reloads its evicted message bodies');
  }
});


test('requirement model tokens in a chat message render as reference chips',async()=>{
  const original=harness.invoke.bind(harness);
  const text='Create a requirement for the project model frame:\n@[Frame](parts/tensioner/crank_screw/v1/mount.py#frame) must attach to @[beam_far.step](parts/base/frame/v5/assembled/beam_far.step#$file)';
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {active_chat_id:'req-chat',chats:[{id:'req-chat',title:'Requirement',message_count:1}],messages:[{role:'user',text}],turn:null};
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const message=document.querySelector('.chat-message.user');
  assert.ok(message);
  const chips=[...message.querySelectorAll('.req-chip')];
  assert.deepEqual(chips.map(chip=>chip.textContent),['Frame','beam_far.step']);
  assert.equal(chips[0].title,'parts/tensioner/crank_screw/v1/mount.py');
  assert.equal(chips[1].title,'parts/base/frame/v5/assembled/beam_far.step');
  assert.doesNotMatch(message.querySelector('p').textContent,/@\[|\]\(/);
});
test('clicking model references in chat messages reopens the referenced model',async()=>{
  const original=harness.invoke.bind(harness);
  const opened=[];
  const files=[
    {path:'parts/rail.py',description:'Rail',builders:[{id:'rail',label:'rail',available:true,reason:'',line:1,kind:'part'}],diagnostic:null},
    {path:'parts/base.stl',description:'Base',builders:[{id:'$file',label:'base.stl',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='work_on_project_builder'){opened.push({entry:args.entry,builder:args.builder});return {id:'open-job',state:'succeeded'};}
    if(command==='agent_conversation')return {
      active_chat_id:'ref-chat',
      chats:[{id:'ref-chat',title:'References',message_count:2}],
      messages:[
        {
          role:'user',
          text:'Update @[Rail](parts/rail.py#rail) and @parts/base.stl',
          references:[{letter:'A',instance_id:'rail',entity_id:'face:1',part:'rail',label:'Top',file:'parts/rail.py',line:4}],
        },
        {role:'assistant',text:'Updated `parts/rail.py`.'},
      ],
      turn:null,
    };
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const user=document.querySelector('.chat-message.user');
  const assistant=document.querySelector('.chat-message.assistant');
  assert.ok(user&&assistant);
  const textChips=[...user.querySelectorAll('.req-chip.is-link')];
  assert.deepEqual(textChips.map(chip=>chip.textContent),['Rail','@parts/base.stl']);
  await click(textChips[0]);
  await click(textChips[1]);
  const geoChip=user.querySelector('.message-references .reference-chip.is-link');
  assert.ok(geoChip,'Geometry reference chip with a model file is clickable');
  await click(geoChip);
  const replyLink=assistant.querySelector('.md-model-link');
  assert.ok(replyLink,'Model path in assistant reply is clickable');
  assert.equal(replyLink.textContent,'parts/rail.py');
  await click(replyLink);
  assert.deepEqual(opened,[
    {entry:'parts/rail.py',builder:'rail'},
    {entry:'parts/base.stl',builder:'$file'},
    {entry:'parts/rail.py',builder:'rail'},
    {entry:'parts/rail.py',builder:'rail'},
  ]);
});
test('inline folder mentions render in the message text without repeating a summary chip at the end',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {
      active_chat_id:'folder-chat',
      chats:[{id:'folder-chat',title:'Folders',message_count:2}],
      messages:[
        {role:'user',text:'sorry it’s meant to be\n@parts/base/frame/v5',folders:['parts/base/frame/v5']},
        {role:'user',text:'also check this',folders:['parts/other']},
      ],
      turn:null,
    };
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const users=[...document.querySelectorAll('.chat-message.user')];
  assert.equal(users.length,2);
  assert.equal(users[0].querySelector('.req-chip.folder-chip')?.textContent,'@parts/base/frame/v5');
  assert.equal(users[0].querySelector('[aria-label="Referenced folders"]'),null);
  assert.equal(users[1].querySelector('[aria-label="Referenced folders"] .folder-chip')?.textContent,'parts/other');
});
test('Assistant @ mentions include STL and STEP model files from the source index',async()=>{
  const original=harness.invoke.bind(harness);
  const files=[
    {path:'parts/base/frame/v5/assembled/beam_near.stl',description:'beam_near.stl',builders:[{id:'$file',label:'beam_near.stl',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
    {path:'parts/base/frame/v5/assembled/beam_near.step',description:'beam_near.step',builders:[{id:'$file',label:'beam_near.step',available:true,reason:'',line:1,kind:'model_file'}],diagnostic:null},
  ];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    return original(command,args);
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App));});await flush(30);
  const prompt=document.getElementById('model-prompt');
  await act(async()=>{prompt.focus();});
  await setValue(prompt,'Check @beam');
  const picker=document.querySelector('.mention-picker');
  assert.ok(picker,'Typing @beam opens the mention picker');
  const options=[...picker.querySelectorAll('.mention-option')].map(option=>option.textContent);
  assert.ok(options.some(option=>option.includes('beam_near')&&option.includes('STL + STEP')),'Indexed STL/STEP models appear in @ mentions');
});
test('resending an edited chat message keeps its image and geometry references',async()=>{
  const image='iVBORw0KGgo=';
  const references=[{letter:'',instance_id:'rail',entity_id:'face:2',part:'rail',label:'Top'}];
  const original=harness.invoke.bind(harness);
  let messages=[{role:'user',text:'Use this reference',image,references,checkpoint_revision:'checkpoint'},{role:'assistant',text:'Original reply'}];
  const conversation=()=>({active_chat_id:'edit-chat',chats:[{id:'edit-chat',title:'Reference',message_count:messages.length}],messages,turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return conversation();
    if(command==='restore_checkpoint')return {id:'restore',state:'succeeded'};
    if(command==='project')return {...harness.project,revision:'restored'};
    if(command==='agent_chat'&&args.action==='rewind:0'){messages=[];return conversation();}
    if(command==='agent_start')messages=[{role:'user',text:args.prompt,image:args.image,references:args.references.length?references:[]}];
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await click(document.querySelector('.chat-message.user .message-revert'));
  await setValue(document.querySelector('.message-edit textarea'),'Use this reference for the bracket');
  await click(document.querySelector('.message-edit .primary-button'));await flush();
  const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
  assert.equal(start.prompt,'Use this reference for the bracket');
  assert.equal(start.chatId,'edit-chat');
  assert.equal(start.image,image);
  assert.deepEqual(start.references,[{revision:'restored',instance_id:'rail',entity_id:'face:2'}]);
  assert.equal(document.querySelector('.message-image')?.getAttribute('src'),`data:image/png;base64,${image}`);
  assert.match(document.querySelector('.message-references')?.textContent,/railTop/);
  const expand=document.querySelector('button[aria-label="Expand attached image"]');
  await click(expand);
  const preview=document.querySelector('dialog[aria-label="Attached image preview"]');
  assert.ok(preview?.open);
  assert.equal(preview.querySelector('img')?.getAttribute('src'),`data:image/png;base64,${image}`);
  await click(preview.querySelector('button[aria-label="Close image preview"]'));
  assert.equal(document.querySelector('dialog[aria-label="Attached image preview"]'),null);
  await click(expand);
  await act(async()=>document.querySelector('.message-image-preview').dispatchEvent(new dom.window.Event('cancel',{cancelable:true})));
  assert.equal(document.querySelector('dialog[aria-label="Attached image preview"]'),null);
});

test('dropping an image onto the assistant pane attaches it to the next prompt',async()=>{
  const originalCreate=globalThis.createImageBitmap;
  const originalGetContext=dom.window.HTMLCanvasElement.prototype.getContext;
  const originalToDataURL=dom.window.HTMLCanvasElement.prototype.toDataURL;
  globalThis.createImageBitmap=async()=>({width:8,height:8,close(){}});
  dom.window.HTMLCanvasElement.prototype.getContext=()=>({clearRect(){},drawImage(){}});
  dom.window.HTMLCanvasElement.prototype.toDataURL=()=>'data:image/png;base64,iVBORw0KGgo=';
  try{
    const pane=document.getElementById('panel-assistant-dock');
    assert.ok(pane);
    const file=new dom.window.File([Uint8Array.of(1,2,3)],'bracket.png',{type:'image/png'});
    const transfer={types:['Files'],files:[file],items:[{kind:'file',type:'image/png',getAsFile:()=>file}],dropEffect:'none'};
    const fire=(type)=>{const event=new dom.window.Event(type,{bubbles:true,cancelable:true});Object.defineProperty(event,'dataTransfer',{value:transfer});pane.dispatchEvent(event);};
    await act(async()=>{fire('dragenter');fire('dragover');await new Promise(resolve=>setTimeout(resolve,5));});
    assert.ok(pane.classList.contains('is-image-drop'));
    assert.match(pane.textContent,/Drop image to attach/);
    await act(async()=>{fire('drop');await new Promise(resolve=>setTimeout(resolve,30));});
    assert.ok(document.querySelector('.composer-image'));
    assert.match(document.querySelector('.composer-image').textContent,/bracket\.png/);
    await submitPrompt('Match this bracket silhouette');await flush();
    const start=harness.calls.findLast(([name])=>name==='agent_start')?.[1];
    assert.equal(start.image,'iVBORw0KGgo=');
    assert.deepEqual(start.references,[]);
    assert.equal(document.querySelector('.composer-image'),null,'Sending clears the attached image');
  }finally{
    if(originalCreate)globalThis.createImageBitmap=originalCreate;else delete globalThis.createImageBitmap;
    dom.window.HTMLCanvasElement.prototype.getContext=originalGetContext;
    dom.window.HTMLCanvasElement.prototype.toDataURL=originalToDataURL;
  }
});

test('outbound user messages stay visible while a streamed reply is in flight',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  const conversation=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return conversation.promise;}
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('stream-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:'First request'},{role:'assistant',text:'Done.'},{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  await setValue(document.getElementById('model-prompt'),'');
  await act(async()=>{harness.agent.onmessage({kind:'refresh'});});
  // Seed the first exchange without racing the deferred conversation read.
  conversation.resolve({messages:[{role:'user',text:'First request'},{role:'assistant',text:'Done.'}],turn:null});
  await flush(20);
  const next=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return next.promise;}
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('stream-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:'First request'},{role:'assistant',text:'Done.'},{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  await submitPrompt('Second request');
  assert.match(document.querySelector('.conversation').textContent,/Second request/,'The second prompt must appear before the conversation refresh settles');
  await act(async()=>{harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'stream-2',turn});});
  await act(async()=>{harness.agent.onmessage({kind:'text_delta',workspace_id:'workspace-1',turn_id:'stream-2',delta:'Working'});});
  await act(async()=>{next.resolve({messages,turn});await new Promise(resolve=>setTimeout(resolve,20));});
  await flush();
  assert.match(document.querySelector('.conversation').textContent,/Second request/);
  assert.equal([...document.querySelectorAll('.chat-message.user p')].map(node=>node.textContent.trim()).at(-1),'Second request');
});

test('sending a message scrolls the conversation to the latest reply',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){turn={...agentTurn('scroll-1','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const conversation=document.querySelector('.conversation');
  Object.defineProperty(conversation,'scrollHeight',{configurable:true,get:()=>1200});
  Object.defineProperty(conversation,'clientHeight',{configurable:true,get:()=>400});
  conversation.scrollTop=0;
  await submitPrompt('Scroll me to the bottom');
  assert.equal(conversation.scrollTop,1200,'The conversation must jump to the bottom when a message is sent');
});

test('sending a message scrolls down even after the user scrolled up',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){turn={...agentTurn('scroll-2','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const conversation=document.querySelector('.conversation');
  Object.defineProperty(conversation,'scrollHeight',{configurable:true,get:()=>1200});
  Object.defineProperty(conversation,'clientHeight',{configurable:true,get:()=>400});
  await act(async()=>{
    conversation.dispatchEvent(new window.Event('wheel',{bubbles:true}));
    conversation.scrollTop=100;
    conversation.dispatchEvent(new window.Event('scroll'));
  });
  await submitPrompt('Scroll me down after reading history');
  assert.equal(conversation.scrollTop,1200,'Sending a message must re-enable follow and scroll to the bottom');
});

test('agent replies stream thinking, tool hints and markdown, then collapse into a finished reply',async()=>{
  const invoke=harness.invoke.bind(harness);let turn=null,messages=[];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {messages,turn};
    if(command==='agent_start'){harness.calls.push([command,args]);turn={...agentTurn('steps-1','workspace-1'),steps:[],started_at:Date.now()};messages=[{role:'user',text:args.prompt}];return turn;}
    return invoke(command,args);
  };
  const panel=()=>document.getElementById('panel-assistant');
  assert.ok(document.querySelector('.assistant-chat-pane.is-empty'),'An empty conversation starts with the composer at the top');
  assert.doesNotMatch(panel().textContent,/Describe a change/,'No welcome copy is shown for an empty conversation');
  await submitPrompt('Remove the floating cube');await flush();
  assert.equal(document.querySelector('.assistant-chat-pane.is-empty'),null,'The composer moves to the bottom once a message is sent');
  const send=async(kind,next,delta)=>{if(next)turn=next;await act(async()=>{harness.agent.onmessage({kind,workspace_id:'workspace-1',turn_id:'steps-1',turn:next||undefined,delta});await new Promise(resolve=>setTimeout(resolve,5));});};
  await send('step',{...turn,activity:'Thinking',steps:[{kind:'thinking',text:'Looking for',done:false}]});
  await send('thinking_delta',null,' the stop cube');
  assert.match(panel().querySelector('.step-thinking.is-active').textContent,/Thinking.*Looking for the stop cube/);
  await send('tool_started',{...turn,activity:'Reading the source',steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},
    {kind:'text',text:"I'll open `model.py`."},{kind:'tool',id:'t1',name:'read_source',label:'Reading the source',detail:'Find the cube',state:'running'}]});
  await send('text_delta',null,'');
  const tool=panel().querySelector('.step-tool.is-running');
  assert.match(tool.textContent,/Reading the source….*Find the cube/);
  assert.equal(panel().querySelector('.markdown code').textContent,'model.py','Inline code renders as code, not backticks');
  assert.equal(panel().querySelector('.agent-status'),null,'A running tool row is the only progress line; it is not repeated below');
  await send('tool_finished',{...turn,activity:'Reading the source',steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},
    {kind:'text',text:"I'll open `model.py`."},{kind:'tool',id:'t1',name:'read_source',label:'Reading the source',detail:'Find the cube',state:'done'}]});
  assert.match(panel().querySelector('.agent-status').textContent,/^Thinking…/,'Between steps the bottom line only says Thinking');
  // Finished: the reply text leads, and the work collapses into a summary.
  messages=[{role:'user',text:'Remove the floating cube'},{role:'assistant',text:"I'll open `model.py`.\n\nRemoved the **stop** cube.",
    steps:[{kind:'thinking',text:'Looking for the stop cube',done:true},{kind:'tool',name:'read_source',label:'Reading the source',state:'done',started_at:100,finished_at:121},{kind:'tool',name:'build',label:'Building geometry',state:'failed',started_at:200,finished_at:233}]}];
  await send('turn_finished',{...turn,state:'succeeded',activity:'Finished'});await flush();
  const reply=[...panel().querySelectorAll('.chat-message.assistant')].pop();
  assert.equal(reply.querySelector('details.step-summary summary').textContent,'2 steps · 1 needed another try');
  assert.equal(reply.querySelector('details.step-tool-group summary').textContent,'2 tool calls54ms · 1 needed another try');
  assert.equal(reply.querySelector('.markdown > p:last-child strong').textContent,'stop');
  assert.equal(panel().querySelector('.agent-status'),null,'No live status after the turn ends');
});

test('failed and cancelled turns stay visible with their reason after finishing',async()=>{
  let messages=[];
  const panel=()=>document.getElementById('panel-assistant');
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='agent_conversation'?{messages,turn:null}:invoke(command,args);
  messages=[
    {role:'user',text:'Remove the cylinder'},
    {role:'assistant',text:"I'll inspect the model first.",state:'failed',error:{code:'LLM_UNAVAILABLE',message:'CLI produced no output for too long'},
      steps:[{kind:'tool',name:'get_project',label:'Reading the project',state:'done'}]},
    {role:'user',text:'Try again'},
    {role:'assistant',text:'Upstream stream stalled',state:'failed',error:{code:'LLM_UNAVAILABLE',message:'Upstream stream stalled'}},
    {role:'user',text:'Stop this'},
    {role:'assistant',text:'Stopped.',state:'cancelled'},
  ];
  await act(async()=>{harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'failed-1'});await flush();});
  const replies=[...panel().querySelectorAll('.chat-message.assistant')];
  assert.equal(replies.length,3);
  assert.match(replies[0].querySelector('.markdown').textContent,/inspect the model first/);
  assert.equal(replies[0].querySelector('.agent-failure').textContent,'CLI produced no output for too long');
  assert.equal(replies[1].querySelector('.markdown').textContent,'','Error-only failure is not duplicated as normal markdown');
  assert.equal(replies[1].querySelector('.agent-failure').textContent,'Upstream stream stalled');
  assert.equal(replies[2].querySelector('.markdown').textContent,'','Default stopped text is not duplicated');
  assert.match(replies[2].querySelector('p.muted').textContent,/Stopped\. The last committed model is still available\./);
});

test('rebuild stays blocked while a build is queued and blocks overlapping model edits',async()=>{
  const invoke=harness.invoke.bind(harness);
  const rebuild=deferred();
  harness.invoke=async(command,args)=>{
    if(command==='rebuild'){
      harness.calls.push([command,args]);
      return rebuild.promise;
    }
    return invoke(command,args);
  };
  await act(async()=>harness.menu.onmessage('rebuild'));
  await flush();
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1);
  await act(async()=>harness.menu.onmessage('rebuild'));
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1,'Overlapping rebuild must not start a second build');
  await act(async()=>rebuild.resolve({id:'job-1',state:'queued',diagnostics:null,actor:'local-user'}));
  await flush();
  await act(async()=>harness.menu.onmessage('rebuild'));
  assert.equal(harness.calls.filter(([name])=>name==='rebuild').length,1,'Queued builds keep owning the workspace');
});

test('cold inspect recovery mismatch stays in the selection panel instead of Action needs attention',async()=>{
  const invoke=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='inspect'){
      harness.calls.push([command,args]);
      throw {code:'RECOVERY_GEOMETRY_CHANGED',message:'Rebuilding the committed inputs produced different geometry or publication metadata. The committed model is unchanged; create a new build revision to accept the new result',details:null};
    }
    return invoke(command,args);
  };
  await act(async()=>{harness.select({revision:'r1',instance_id:'rail',entity_id:'part:0'});});
  await flush(200);
  assert.equal(document.querySelector('.error-banner'),null,'Restored or automatic inspect must not raise the action banner');
  assert.match(document.getElementById('panel-model').textContent,/Exact inspection needs a new build revision/);
  assert.ok(button('Rebuild as new revision'));
});


test('precise joint positions clamp to travel limits and support unlimited joints',async()=>{
  await openMotion();
  const input=document.querySelector('[aria-label="slide position"]');
  await setValue(input,'250');
  await act(async()=>input.dispatchEvent(new dom.window.FocusEvent('focusout',{bubbles:true})));
  await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='joint_coordinate')[1].request.coordinate,.15);
  harness.project.motion.joints[0].limits=null;
  harness.project.motion.pose_version=2;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(document.querySelector('[aria-label="slide"]'),null);
  assert.ok(document.querySelector('[aria-label="slide position"]'));
});

test('canvas manipulation follows live mode and replay instead of the tool toggle alone',async()=>{
  await openMotion();await click(document.querySelector('[aria-label="Drag in canvas"]'));
  assert.equal(harness.viewer.findLast(([name])=>name==='manipulation')[1],true);
  harness.project.motion={...harness.project.motion,pose_version:1,mode:'simulate',simulation:{mass_kg:{},current:{time_s:0}}};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewer.findLast(([name])=>name==='manipulation')[1],false);
  assert.match(document.querySelector('.motion-state').textContent,/Physics paused/);
  assert.ok(button('Stop and restore pose'));
  harness.project.motion={...harness.project.motion,pose_version:2,mode:'manipulate',playback:{name:'Saved movement',recording_id:'rec-1',time_s:0,duration_s:1,frame_index:0,frame_count:120}};
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  assert.equal(harness.viewer.findLast(([name])=>name==='manipulation')[1],false);
  assert.match(document.querySelector('.motion-state').textContent,/Replay/);
  assert.equal(document.querySelector('[aria-label="slide position"]').disabled,true);
});

test('physics without contact geometry explains the next step and prepares an assistant request',async()=>{
  harness.project.motion.collision=null;
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await openMotion();await chooseMotionTask('Physics');
  assert.ok(button('Set up with assistant'));
  await click(button('Set up with assistant'));
  assert.match(document.getElementById('model-prompt').textContent,/collision shapes/);
  assert.equal(harness.calls.some(([name])=>name==='agent_start'),false);
});

test('sidebar Assistant and Explorer toggles preserve the draft',async()=>{
  assert.ok(document.querySelector('.activity-rail #tab-assistant'));
  assert.ok(!document.querySelector('.app-header #tab-assistant'));
  assert.ok(document.querySelector('.activity-rail #tab-model'));
  assert.equal(document.querySelector('.viewport-tools #tab-model'),null);
  await setValue(document.getElementById('model-prompt'),'Keep this draft');
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('panel-assistant-dock').hidden,true);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,true);
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  await click(button('Assistant'));
  assert.equal(document.activeElement.id,'model-prompt');
  await click(document.querySelector('[aria-label="Hide Assistant panel"]'));
  assert.equal(document.activeElement.id,'tab-assistant');
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,false);
});

test('panel dividers resize in the expected direction, clamp, reset and retain sizes',async()=>{
  await openMotion();
  for(const [panel,axis,initial,next] of [['model','clientX',320,400],['assistant','clientX',320,260],['motion','clientX',320,400]]){
    if(panel==='model'&&document.getElementById('panel-model').hidden)await click(document.getElementById('tab-model'));
    if(panel==='motion')await openMotion();
    const handle=document.querySelector(`[aria-label="Resize ${panel} panel"]`);
    handle.setPointerCapture=()=>{};handle.hasPointerCapture=()=>false;
    handle.parentElement.getBoundingClientRect=()=>({width:initial,height:initial});
    handle.parentElement.parentElement.getBoundingClientRect=()=>({width:1200,height:900});
    const pointer=(type,position)=>{const event=new dom.window.MouseEvent(type,{bubbles:true,button:0,[axis]:position});Object.defineProperty(event,'pointerId',{value:1});handle.dispatchEvent(event);};
    await act(async()=>{pointer('pointerdown',100);pointer('pointermove',180);pointer('pointerup',180);});
    assert.equal(handle.getAttribute('aria-valuenow'),String(next));
    assert.equal(document.querySelector('.app').style.getPropertyValue(`--${panel+'-width'}`),`${next}px`);
  }
  assert.deepEqual(JSON.parse(localStorage.getItem('cadpad.panel-sizes.v2')),{model:400,assistant:260,motion:400});
  const modelHandle=document.querySelector('[aria-label="Resize model panel"]');
  await act(async()=>modelHandle.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Home',bubbles:true})));
  assert.equal(modelHandle.getAttribute('aria-valuenow'),'260');
  await act(async()=>modelHandle.dispatchEvent(new dom.window.MouseEvent('dblclick',{bubbles:true})));
  assert.equal(modelHandle.getAttribute('aria-valuenow'),'320');
  await act(async()=>root.unmount());root=createRoot(document.getElementById('root'));
  await act(async()=>root.render(React.createElement(App)));await flush();
  assert.equal(document.querySelector('[aria-label="Resize assistant panel"]').getAttribute('aria-valuenow'),'260');
});

test('Assistant creates fresh chats and resumes old messages and per-chat drafts',async()=>{
  const chats=[{id:'chat-1',title:'Rail dimensions',created_at:1,updated_at:2,message_count:2},{id:'chat-2',title:'Motor setup',created_at:3,updated_at:4,message_count:2}];
  const messages={'chat-1':[{role:'user',text:'Make the rail longer'},{role:'assistant',text:'Rail updated.'}],'chat-2':[{role:'user',text:'Set up the motor'},{role:'assistant',text:'Motor configured.'}]};
  let activeId='chat-1';const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:structuredClone(chats.filter(chat=>chat.message_count>0)),messages:structuredClone(messages[activeId]||[]),turn:null});
  const chatTab=title=>[...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].find(b=>b.textContent.trim()===title);
  const newChat=()=>document.querySelector('#panel-assistant-dock [aria-label="New chat"]');
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='new'){activeId='chat-3';messages[activeId]=[];}
      else activeId=args.chatId;
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  assert.match(document.querySelector('.conversation').textContent,/Rail updated/);
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab').length,2);
  await setValue(document.getElementById('model-prompt'),'Unsaved rail follow-up');
  await click(newChat());
  assert.equal(document.querySelector('.conversation .chat-message'),null);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  assert.ok(document.querySelector('.assistant-chat-pane.is-empty'));
  assert.equal(document.activeElement.id,'model-prompt','Opening a new chat tab focuses the message textbox');
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab').length,3,'The empty chat appears as its own tab');
  assert.equal(chatTab('New chat').getAttribute('aria-selected'),'true');
  await setValue(document.getElementById('model-prompt'),'Fresh chat draft');
  await click(chatTab('Rail dimensions'));
  assert.match(document.querySelector('.conversation').textContent,/Rail updated/);
  assert.equal(document.getElementById('model-prompt').textContent,'Unsaved rail follow-up');
  await click(chatTab('Motor setup'));
  assert.match(document.querySelector('.conversation').textContent,/Motor configured/);
  await setValue(document.getElementById('model-prompt'),'Continue with this motor');await click(document.querySelector('[aria-label="Send message"]'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='agent_start')[1].chatId,'chat-2');
});

test('chat selection failures retain messages and draft, and running work prevents chat changes',async()=>{
  const original=harness.invoke.bind(harness);let running=null;
  const newChat=()=>document.querySelector('#panel-assistant-dock [aria-label="New chat"]');
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return {active_chat_id:'chat-1',chats:[{id:'chat-1',title:'Current chat',created_at:1,updated_at:1,message_count:1}],messages:[{role:'user',text:'Keep this conversation'}],turn:running};
    if(command==='agent_chat')throw new Error('Could not save chat');
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await setValue(document.getElementById('model-prompt'),'Keep this draft');await click(newChat());
  assert.match(document.querySelector('.conversation').textContent,/Keep this conversation/);assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  running={id:'busy-chat',chat_id:'chat-1',workspace_id:'workspace-1',state:'running',text:'',activity:'Working',artifacts:[]};
  await act(async()=>harness.agent.onmessage({kind:'turn_started',workspace_id:'workspace-1',turn_id:'busy-chat',turn:running}));
  assert.equal(newChat().disabled,true);
});

test('Motion labels movable and fixed parts and locates a named part in the canvas',async()=>{
  harness.project.motion.joints[0].child='carriage';
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  await openMotion();
  const list=document.querySelector('.motion-parts');
  assert.match(list.querySelector('.motion-other-parts').textContent,/railFixed/);
  assert.match(list.querySelector('.motion-control').textContent,/carriageSlide/);
  assert.equal(list.querySelectorAll('.motion-control').length,1);
  await click(document.querySelector('[aria-label="Locate carriage in canvas"]'));
  assert.ok(harness.viewer.some(([name,entity])=>name==='selectEntity'&&entity?.instance_id==='carriage'&&entity.entity_id==='part:0'));
  await click(document.querySelector('[aria-label="Drag in canvas"]'));
  assert.match(document.querySelector('.motion-parts').textContent,/Drag a teal part/);
});

test('removing the active chat clears history and Undo restores it without changing the model',async()=>{
  const summary={id:'chat-remove',title:'Rail conversation',created_at:1,updated_at:2,message_count:2};
  const history=[{role:'user',text:'Review the rail'},{role:'assistant',text:'Rail reviewed.'}];
  let activeId=summary.id,removed=false;
  const original=harness.invoke.bind(harness);
  const reply=()=>({active_chat_id:activeId,chats:removed?[]:[summary],messages:activeId===summary.id?history:[],turn:null});
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation')return reply();
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){removed=true;activeId='empty-chat';}
      if(args.action==='restore')removed=false;
      if(args.action==='select')activeId=args.chatId;
      return reply();
    }
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  await click(document.querySelector('[aria-label="Close Rail conversation tab"]'));
  assert.equal(document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]').length,1);
  assert.equal(document.querySelector('#panel-assistant-dock .dock-tab.active button[role=tab]').textContent.trim(),'New chat');
  assert.equal(document.querySelector('.conversation .chat-message'),null);
  assert.ok(document.querySelector('.assistant-welcome'));
  assert.ok(button('Undo'));
  await click(button('Undo'));
  assert.deepEqual([...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].map(b=>b.textContent.trim()),['Rail conversation','New chat']);
  await click([...document.querySelectorAll('#panel-assistant-dock .dock-tab button[role=tab]')].find(b=>b.textContent.trim()==='Rail conversation'));
  assert.match(document.querySelector('.conversation').textContent,/Rail reviewed/);
  assert.equal(harness.calls.some(([name])=>['undo','rebuild','parameter'].includes(name)),false);
});

test('Move, Physics and Requirements open directly as exclusive sidebar panels',async()=>{
  const sidebar=document.getElementById('panel-motion');
  for(const [title,id] of Object.entries(motionIcon)){
    const icon=document.getElementById(id);
    assert.ok(icon.closest('.activity-rail'));
    await chooseMotionTask(title);
    assert.equal(sidebar.hidden,false);
    assert.equal(sidebar.getAttribute('aria-label'),title);
    assert.equal(sidebar.querySelector('.dock-heading>strong').textContent,title);
    assert.equal(document.getElementById('panel-model').hidden,true);
    assert.equal(document.querySelector('.assistant-panel').hidden,false);
    assert.equal(sidebar.closest('.canvas-stack'),null);
    assert.equal(sidebar.querySelector('.motion-task-picker'),null);
    assert.equal(document.querySelector('[aria-label="Resize motion panel"]').getAttribute('aria-orientation'),'vertical');
    await click(icon);assert.equal(sidebar.hidden,true);
  }
  await chooseMotionTask('Physics');
  await setValue(document.getElementById('physics-gravity'),'off','change');
  await chooseMotionTask('Requirements');await chooseMotionTask('Physics');
  assert.equal(document.getElementById('physics-gravity').value,'off');
  await click(document.getElementById('tab-model'));
  assert.equal(document.getElementById('panel-model').hidden,false);
  assert.equal(sidebar.hidden,true);
});

test('authoritative status recovers a missed assistant completion without overlapping polls',async()=>{
  const original=harness.invoke.bind(harness),status=deferred();let state=agentTurn('missed-completion','workspace-1'),reads=0;
  harness.invoke=async(command,args)=>{
    if(command==='agent_start'){harness.calls.push([command,args]);return state;}
    if(command==='agent_turn'){reads++;return status.promise;}
    if(command==='agent_conversation')return {messages:state.state==='succeeded'?[{role:'user',text:'Create the clamp'},{role:'assistant',text:'Created the clamp.'}]:[],turn:state};
    return original(command,args);
  };
  await submitPrompt('Create the clamp');
  assert.equal(document.querySelector('#panel-assistant-dock [aria-label="New chat"]').disabled,true);
  await flush(2100);assert.equal(reads,1);
  await flush(2100);assert.equal(reads,1,'A slow read cannot create a queue of status polls');
  state={...state,state:'succeeded',text:'Created the clamp.',activity:'Finished'};
  await act(async()=>status.resolve(state));await flush();
  assert.equal(document.querySelector('.chat-message.streaming'),null);
  assert.match(document.querySelector('.conversation').textContent,/Created the clamp/);
  assert.equal(document.querySelector('#panel-assistant-dock [aria-label="New chat"]').disabled,false);
  await setValue(document.getElementById('model-prompt'),'Refine the jaws');
  assert.equal(document.querySelector('[aria-label="Send message"]').disabled,false);
});

test('empty model offers one combined import action and project opening',async()=>{
  harness.project.model.parts=[];harness.project.parameters={};harness.project.motion.joints=[];
  await act(async()=>{harness.menu.onmessage('save');await new Promise(resolve=>setTimeout(resolve,10));});
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(['open_project','import_model'].includes(command)){harness.calls.push([command,args]);return {cancelled:true};}
    return original(command,args);
  };
  for(const [label,command] of [['Open project','open_project'],['Import model','import_model']]){
    await click(document.querySelector(`.empty [aria-label="${label}"]`));
    const call=harness.calls.findLast(([name])=>name===command);assert.ok(call);
    if(command!=='open_project')assert.deepEqual(call[1],{workspace:'workspace-1',revision:'r1'});
  }
  assert.equal(button('Describe a part'),undefined);
  assert.equal(document.querySelectorAll('.empty button').length,2);
});


test('sidebar defaults match and legacy default widths migrate without changing custom sizes',async()=>{
  for(const panel of ['model','assistant','motion'])assert.equal(document.querySelector(`[aria-label="Resize ${panel} panel"]`).getAttribute('aria-valuenow'),'320');
  await act(async()=>root.unmount());
  localStorage.removeItem('cadpad.panel-sizes.v2');
  localStorage.setItem('cadpad.panel-sizes',JSON.stringify({model:230,assistant:360,motion:420}));
  root=createRoot(document.getElementById('root'));await act(async()=>root.render(React.createElement(App)));await flush();
  assert.deepEqual(JSON.parse(localStorage.getItem('cadpad.panel-sizes.v2')),{model:320,assistant:320,motion:420});
});


test('entry chooser lists relative Python paths, filters and opens the selected file',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {choose_entry:{request_id:'folder-request',folder:'My design',entries:['main.py','parts/frame.py','parts/lever.py','helpers.py','models/rail.py','models/jaw.py','assembly.py']}};
    if(command==='open_project_entry'){harness.calls.push([command,args]);return {project:harness.project,job:{id:'opened',state:'succeeded'}};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('open'));await flush();
  const dialog=document.querySelector('.project-entry-dialog');
  assert.equal(dialog.open,true);
  assert.match(dialog.textContent,/My design/);
  assert.equal(dialog.querySelector('input[value="main.py"]').checked,true);
  assert.equal(harness.calls.some(([name])=>name==='open_project_entry'),false);
  await setValue(dialog.querySelector('[aria-label="Find Python file"]'),'lever');
  assert.equal(dialog.querySelectorAll('input[type="radio"]').length,1);
  await click(dialog.querySelector('input[value="parts/lever.py"]'));
  await click(button('Open project'));
  assert.deepEqual(harness.calls.findLast(([name])=>name==='open_project_entry')[1],{requestId:'folder-request',entry:'parts/lever.py'});
  assert.equal(document.querySelector('.project-entry-dialog'),null);
});

test('cancelling entry selection preserves the current project and discards the pending folder',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {choose_entry:{request_id:'cancel-request',folder:'Other folder',entries:['one.py','two.py']}};
    if(command==='open_project_entry'){harness.calls.push([command,args]);return {cancelled:true};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('open'));await flush();
  await click(button('Cancel'));
  assert.deepEqual(harness.calls.findLast(([name])=>name==='open_project_entry')[1],{requestId:'cancel-request',entry:null});
  assert.equal(document.querySelector('.project-entry-dialog'),null);
  assert.ok(document.body.textContent.includes('Rail assembly'));
});

test('configured projects open directly and entry failures stay visible in the chooser',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='open_project'?{project:harness.project,job:{id:'opened',state:'succeeded'}}:original(command,args);
  await act(async()=>harness.menu.onmessage('open'));await flush();
  assert.equal(document.querySelector('.project-entry-dialog'),null);
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {choose_entry:{request_id:'retry-request',folder:'Design',entries:['main.py','other.py']}};
    if(command==='open_project_entry')throw {message:'The entry file changed. Open the folder again.'};
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('open'));await flush();
  await click(button('Open project'));
  assert.equal(document.querySelector('.project-entry-dialog').open,true);
  assert.match(document.querySelector('.project-entry-dialog [role="alert"]').textContent,/entry file changed/);
});

async function mountWorkbench(){
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(Workbench));});await flush(30);
}
const canvasTabs=()=>[...document.querySelectorAll('.dock-canvas [role="tab"]')];

async function closeWorkbenchTabs(){
  for(let count=0;count<8&&!document.querySelector('.dock-welcome');count++){
    await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  }
  assert.ok(document.querySelector('.dock-welcome'));
}
async function cmdW(){
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'w',metaKey:true,bubbles:true,cancelable:true})));
  await flush();
}

test('Cmd+W preserves vertical navigation and sidebar panels after a click on panel content',async()=>{
  await mountWorkbench();
  await act(async()=>canvasTabs()[0].focus());
  const section=document.querySelector('[data-sidebar-section="model"]');
  await dockPointer(section,'pointerdown',100,100);
  await cmdW();
  assert.equal(document.querySelector('[data-sidebar-section="model"]'),section);
  assert.ok(document.getElementById('tab-model'),'The vertical Explorer navigation tab stays available');
  assert.ok(document.getElementById('tab-motion'));
  assert.ok(document.getElementById('tab-tests'));
  assert.equal(canvasTabs().length,1);
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('closing the last chat keeps the project open with an empty canvas',async()=>{
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('split-right'));await flush();
  await setValue(document.getElementById('model-prompt'),'Keep this draft');
  await dockPointer(document.querySelectorAll('.dock-canvas .dock-body')[0],'pointerdown',100,100);
  const first=canvasTabs()[0].dataset.tab,second=canvasTabs()[1].dataset.tab;
  await cmdW();
  assert.deepEqual(canvasTabs().map(tab=>tab.dataset.tab),[second]);
  assert.notEqual(first,second);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.dock-welcome'),null);
  assert.equal(document.getElementById('model-prompt').textContent,'Keep this draft');
  await dockPointer(document.querySelector('.assistant-chat-pane .conversation'),'pointerdown',100,100);
  await cmdW();
  assert.equal(document.querySelectorAll('.assistant-chat-dock [role="tab"]').length,0);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.dock-welcome'),null);
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly');
  await act(async()=>harness.menu.onmessage(`workspace:${harness.project.workspace_id}`));await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly']);
});

test('native Close Tab and Cmd+W both close the active chat without closing the model',async()=>{
  let chats=[{id:'chat-1',title:'First chat',created_at:1,updated_at:1,message_count:1},{id:'chat-2',title:'Second chat',created_at:2,updated_at:2,message_count:1}];
  let activeId='chat-1';
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){chats=chats.filter(chat=>chat.id!==args.chatId);activeId=chats[0]?.id??'empty';}
      if(args.action==='select')activeId=args.chatId;
      if(args.action==='new'){activeId='fresh-chat';chats.push({id:activeId,title:'New chat',created_at:3,updated_at:3,message_count:0});}
    }
    if(command==='agent_conversation'||command==='agent_chat')return {active_chat_id:activeId,chats:structuredClone(chats),messages:chats.some(chat=>chat.id===activeId&&chat.message_count)?[{role:'user',text:'Hello'}]:[],turn:null};
    return original(command,args);
  };
  await mountWorkbench();
  const body=document.querySelector('.assistant-chat-dock .dock-body');
  dockBounds(body,0,0,400,600);
  const drop=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperties(drop,{dataTransfer:{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'chat-2',area:'chats'})}},clientX:{value:390},clientY:{value:300}});
  await act(async()=>body.dispatchEvent(drop));await flush();
  assert.equal(document.querySelectorAll('.assistant-chat-dock .dock-group').length,2);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-2"]'));
  await dockPointer(document.querySelector('.assistant-chat-pane[data-chat-id="chat-2"] .conversation'),'pointerdown',100,100);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.deepEqual(chats.map(chat=>chat.id),['chat-1']);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'true');
  await cmdW();
  assert.deepEqual(chats,[]);
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'false');
  assert.ok(document.querySelector('[data-sidebar-section="model"]'));
  assert.ok(document.getElementById('tab-model'));
  assert.equal(document.querySelectorAll('.assistant-chat-dock [role="tab"]').length,0);
  assert.equal(canvasTabs().length,1);
  assert.equal(document.querySelector('.dock-welcome'),null);
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.getElementById('tab-assistant').getAttribute('aria-expanded'),'true');
  assert.deepEqual([...document.querySelectorAll('.assistant-chat-dock [role="tab"]')].map(tab=>tab.dataset.tab),['fresh-chat']);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  await click(document.getElementById('tab-assistant'));
  await click(document.getElementById('tab-assistant'));
  assert.equal(document.querySelector('.assistant-chat-dock [role="tab"]').dataset.tab,'fresh-chat');
  assert.equal(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='new').length,1);
  assert.deepEqual(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='remove').map(([,args])=>args.chatId),['chat-2','chat-1']);
});

test('closing an assistant chat tab removes it immediately and queues rapid consecutive closes',async()=>{
  let chats=[
    {id:'chat-1',title:'First chat',created_at:1,updated_at:1,message_count:1},
    {id:'chat-2',title:'Second chat',created_at:2,updated_at:2,message_count:1},
    {id:'chat-3',title:'Third chat',created_at:3,updated_at:3,message_count:1},
  ];
  let activeId='chat-3';
  const pending=[];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='agent_chat'){
      harness.calls.push([command,args]);
      if(args.action==='remove'){
        await new Promise(resolve=>pending.push(resolve));
        chats=chats.filter(chat=>chat.id!==args.chatId);
        if(activeId===args.chatId)activeId=chats.at(-1)?.id??'empty';
      }
      if(args.action==='select')activeId=args.chatId;
    }
    if(command==='agent_conversation'||command==='agent_chat')return {active_chat_id:activeId,chats:structuredClone(chats),messages:chats.some(chat=>chat.id===activeId&&chat.message_count)?[{role:'user',text:'Hello'}]:[],turn:null};
    return original(command,args);
  };
  await mountWorkbench();
  const chatTabs=()=>[...document.querySelectorAll('.assistant-chat-dock [role="tab"]')].map(tab=>tab.dataset.tab);
  assert.deepEqual(chatTabs(),['chat-1','chat-2','chat-3']);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-3"]').closest('.dock-tab').querySelector('.tab-close'));
  assert.deepEqual(chatTabs(),['chat-1','chat-2']);
  assert.equal(pending.length,1);
  await click(document.querySelector('.assistant-chat-dock [data-tab="chat-2"]').closest('.dock-tab').querySelector('.tab-close'));
  assert.deepEqual(chatTabs(),['chat-1']);
  while(pending.length){pending.shift()();await flush();}
  assert.deepEqual(chatTabs(),['chat-1']);
  assert.deepEqual(harness.calls.filter(([command,args])=>command==='agent_chat'&&args.action==='remove').map(([,args])=>args.chatId),['chat-3','chat-2']);
});

test('a model can reopen from the remaining sidebar session after its canvas tab closes',async()=>{
  await mountWorkbench();
  await setValue(document.getElementById('model-prompt'),'Retained draft');
  const constructions=harness.constructions;
  await click(document.querySelector('.dock-canvas .tab-close'));
  assert.equal(canvasTabs().length,0);
  await act(async()=>harness.menu.onmessage(`workspace:${harness.project.workspace_id}`));await flush();
  assert.equal(canvasTabs().length,1);
  assert.equal(harness.constructions,constructions);
  assert.equal(document.getElementById('model-prompt').textContent,'Retained draft');
});

test('dock tree moves and reorders tabs, collapses empty splits and bounds resizing',()=>{
  const a=docking.group(['model','move'],'model');
  let tree=docking.placeTab(a,'model',a.id,'bottom');
  assert.equal(tree.kind,'split');assert.equal(tree.axis,'vertical');
  assert.deepEqual(docking.groups(tree).map(g=>g.tabs),[['move'],['model']]);
  const target=docking.groups(tree)[0].id;
  tree=docking.placeTab(tree,'model',target,'center','move');
  assert.equal(tree.kind,'group');assert.deepEqual(tree.tabs,['model','move']);
  tree=docking.placeTab(tree,'tests',tree.id,'right');
  assert.equal(docking.resizeSplit(tree,tree.id,3).ratio,.85);
  assert.equal(docking.resizeSplit(tree,tree.id,-3).ratio,.15);
  const moved=docking.placeTab(tree,'move',docking.groups(tree)[1].id,'bottom');
  assert.equal(docking.groups(moved).flatMap(g=>g.tabs).filter(id=>id==='move').length,1);
  assert.equal(docking.validateDock({kind:'group',id:'g',tabs:['model','model','unknown'],active:'unknown'},new Set(['model'])).active,'model');
});

test('canvas tabs retain independent sessions and focus routes save to the selected model',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();
  second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return second;
    if(command==='project'&&args.workspace==='workspace-2')return structuredClone(second);
    return original(command,args);
  };
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp']);
  assert.equal(document.querySelector('.document-name')?.textContent,'Rail assembly','shared chrome header keeps the project identity');
  const created=harness.constructions;
  await click(canvasTabs()[0]);await flush();
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-1');
  assert.ok(harness.viewports.includes(first));
  assert.equal(harness.constructions,created,'switching tabs must retain the existing viewport');
  await click(canvasTabs()[1]);await flush();
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-2');
  await click(document.querySelector('[aria-label="Close Rail assembly tab"]'));await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Clamp']);
  await click(document.querySelector('.composer-settings'));
  assert.ok(document.querySelector('.settings-dialog[open]'));
  await click(document.querySelector('[aria-label="Close settings"]'));
  assert.equal(document.querySelector('.settings-dialog[open]'),null);
});

test('right-clicking a tab can close it, the other tabs in its strip, or the whole strip',async()=>{
  const original=harness.invoke.bind(harness);
  const models=['Clamp','Bracket'].map((name,index)=>{const model=fixture();model.workspace_id=`workspace-${index+2}`;model.name=name;model.motion={...model.motion,workspace_id:model.workspace_id};return model;});
  let created=0;
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(models[Math.min(created++,models.length-1)]);
    if(command==='project'){const model=models.find(item=>item.workspace_id===args.workspace);if(model)return structuredClone(model);}
    return original(command,args);
  };
  await mountWorkbench();
  const openMenu=async tab=>{
    await act(async()=>tab.closest('.dock-tab').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:28,clientY:16})));
    await flush();
  };
  await openMenu(canvasTabs()[0]);
  const menuLabel=item=>item.childNodes[0].textContent;
  assert.deepEqual([...document.querySelectorAll('.tab-menu [role="menuitem"]')].map(menuLabel),['Close','Close others','Close all']);
  assert.equal(document.querySelector('.tab-menu-shortcut')?.textContent,/Mac|iPhone|iPad/.test(navigator.platform)?'⌘W':'Ctrl+W');
  assert.equal(document.querySelector('.tab-menu button:disabled').textContent,'Close others');
  await act(async()=>document.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
  await flush();
  assert.equal(document.querySelector('.tab-menu'),null);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp','Bracket']);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Clamp'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.childNodes[0].textContent==='Close'));
  await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Bracket']);
  assert.equal(document.querySelector('.tab-menu'),null);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.textContent==='Close others'));
  await flush();
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly']);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  await openMenu(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await click([...document.querySelectorAll('.tab-menu button')].find(item=>item.textContent==='Close all'));
  await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  assert.equal(canvasTabs().length,1);
  assert.equal(canvasTabs()[0].textContent,'Bracket');
});

test('New Project replaces open model tabs while New Model adds another tab',async()=>{
  const original=harness.invoke.bind(harness);let opens=0;
  const second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.motion={...second.motion,workspace_id:'workspace-2'};
  const third=fixture();third.workspace_id='workspace-3';third.name='Bracket';third.motion={...third.motion,workspace_id:'workspace-3'};
  harness.invoke=async(command,args)=>{
    if(command==='new_scratchpad')return structuredClone(opens++?third:second);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Clamp']);
  await act(async()=>harness.menu.onmessage('new-project'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Bracket']);
  assert.match(document.querySelector('.workbench-header-slot')?.textContent||'',/Bracket/);
});

test('canvas right and down splits retain viewports, resize and close without deleting workspaces',async()=>{
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.ok(harness.viewports.includes(first));
  const separator=document.querySelector('[aria-label="Resize canvas split"]');
  await act(async()=>separator.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true})));
  assert.equal(document.querySelector('[aria-label="Resize canvas split"]').getAttribute('aria-valuenow'),'55');
  await click(document.querySelectorAll('.dock-canvas .dock-group')[1].querySelector('[role="tab"]'));await act(async()=>harness.menu.onmessage('split-down'));await flush(20);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,3);
  await click(document.querySelectorAll('.dock-canvas .tab-close')[2]);await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(harness.calls.some(([name])=>/delete.*workspace|remove.*workspace/.test(name)),false);
});

test('sidebar sections collapse independently and move between sidebars without replacing content',async()=>{
  await mountWorkbench();
  assert.equal(document.querySelectorAll('.sidebar-sections[data-dock-area="left"] .sidebar-section').length,1,'activity rail keeps one exclusive left tool');
  assert.ok(!document.querySelector('.docked-sidebar > .dock-area > .dock-group > .dock-tabs [role="tablist"]'),'Unsplit sidebars use section headings; nested assistant tabs are allowed');
  const assistant=document.getElementById('model-prompt');
  await click(document.querySelector('[aria-label="Collapse Explorer section"]'));
  assert.equal(document.getElementById('sidebar-content-model').hidden,true);
  await click(document.getElementById('tab-motion'));await flush();
  assert.equal(document.querySelectorAll('.sidebar-sections[data-dock-area="left"] .sidebar-section').length,1);
  assert.ok(document.querySelector('.docked-sidebar.left [data-sidebar-section="move"]'));
  const target=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(event,'dataTransfer',{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab:'assistant',area:'right'})}});
  await act(async()=>target.dispatchEvent(event));await flush();
  assert.ok(!document.querySelector('.docked-sidebar.right'),'Moving the last right tool closes the right sidebar');
  assert.ok(document.getElementById('model-prompt')===assistant,'Moving the assistant preserves its composer node');
  assert.ok(document.querySelector('.docked-sidebar.left [data-sidebar-section="assistant"]'));
});

test('split views keep separate selections and restore the saved tab and split layout',async()=>{
  await mountWorkbench();
  const first=harness.viewports.at(-1);
  await act(async()=>first.onSelect({revision:'r1',instance_id:'rail',entity_id:'part:0'}));await flush();
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  const second=harness.viewports.at(-1);
  assert.notEqual(first,second);
  await act(async()=>second.onSelect({revision:'r1',instance_id:'carriage',entity_id:'part:0'}));await flush();
  assert.match(document.querySelector('#panel-model .part-row.selected').textContent,/carriage/);
  await click(canvasTabs()[0]);await flush();
  assert.match(document.querySelector('#panel-model .part-row.selected').textContent,/rail/);
  await flush(230);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.canvas.kind,'split');
  assert.equal(saved.documents.length,2);
  await mountWorkbench();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(canvasTabs().length,2);
});

test('closing all tabs shows recent models and relaunch reopens the focused workspace',async()=>{
  const original=harness.invoke.bind(harness);let newCalls=0;
  harness.invoke=async(command,args)=>{if(command==='new_scratchpad'){newCalls++;return structuredClone(harness.project);}return original(command,args);};
  await mountWorkbench();
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  assert.equal(canvasTabs().length,0);
  await closeWorkbenchTabs();
  assert.match(document.querySelector('.dock-welcome')?.textContent||'',/Cadpad|Open folder|Recent/);
  assert.ok(document.querySelector('.dock-welcome-recent .dock-welcome-open'),'closed tabs should still offer recent workspaces');
  await flush(230);await mountWorkbench();
  assert.equal(canvasTabs().length,1,'relaunch should reopen the focused workspace instead of a blank splash');
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(newCalls,0);
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  await closeWorkbenchTabs();
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.equal(newCalls,1);
  assert.equal(canvasTabs().length,1);
});

test('welcome recent list can remove one workspace or clear all',async()=>{
  const original=harness.invoke.bind(harness);
  const second={workspace_id:'workspace-2',name:'Clamp',running:0,project_directory:'/projects/fixtures/Clamp'};
  harness.invoke=async(command,args)=>{
    if(command==='workspaces')return [{workspace_id:harness.project.workspace_id,name:harness.project.name,running:0},second];
    if(command==='forget_workspace'){harness.calls.push([command,args]);return;}
    if(command==='forget_workspaces'){harness.calls.push([command,args]);return 2;}
    return original(command,args);
  };
  await mountWorkbench();
  await click(document.querySelector('.dock-canvas .tab-close'));await flush();
  await closeWorkbenchTabs();
  assert.equal(document.querySelectorAll('.dock-welcome-recent .dock-welcome-open').length,2);
  const path=document.querySelector('.dock-welcome-path');
  assert.equal(path.textContent,second.project_directory);
  assert.equal(path.title,second.project_directory);
  assert.equal(document.querySelectorAll('.dock-welcome-path').length,1);
  await click(document.querySelector('[aria-label="Remove Clamp from recent"]'));await flush();
  assert.equal(harness.calls.some(([name,args])=>name==='forget_workspace'&&args.workspace==='workspace-2'),true);
  assert.equal(document.querySelectorAll('.dock-welcome-recent .dock-welcome-open').length,1);
  await click(button('Clear all'));await flush();
  assert.equal(harness.calls.some(([name])=>name==='forget_workspaces'),true);
  assert.equal(document.querySelector('.dock-welcome-recent'),null);
});

test('tab keyboard navigation selects the next model without losing its assistant draft',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.motion={...second.motion,workspace_id:'workspace-2'};
  harness.invoke=async(command,args)=>command==='new_scratchpad'?second:original(command,args);
  await mountWorkbench();
  await setValue(document.getElementById('model-prompt'),'Draft for rail');
  await act(async()=>harness.menu.onmessage('new-model'));await flush(30);
  assert.equal(document.getElementById('model-prompt').textContent,'');
  await setValue(document.getElementById('model-prompt'),'Draft for clamp');
  await act(async()=>canvasTabs()[1].dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowLeft',bubbles:true})));await flush();
  assert.equal(canvasTabs()[0].getAttribute('aria-selected'),'true');
  assert.equal(document.getElementById('model-prompt').textContent,'Draft for rail');
});

test('clicking inside an inactive portaled canvas focuses its pane and viewport routing remains scoped',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();second.workspace_id='workspace-2';second.name='Clamp';second.revision='r2';second.motion={...second.motion,workspace_id:'workspace-2',revision:'r2'};
  harness.invoke=async(command,args)=>command==='new_scratchpad'?second:original(command,args);
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  await act(async()=>harness.menu.onmessage('new-model'));await flush(20);
  const panes=document.querySelectorAll('.dock-canvas .dock-group');
  await act(async()=>panes[0].querySelector('.workspace').dispatchEvent(new dom.window.Event('pointerdown',{bubbles:true})));await flush();
  assert.ok(panes[0].classList.contains('focused'));
  assert.equal(panes[0].querySelector('[role="tab"]').getAttribute('aria-selected'),'true');
  await act(async()=>harness.view.onmessage({id:'second-view',workspace_id:'workspace-2',revision:'r2',command:'dimensions',arguments:{visible:true,scope:'all'}}));await flush();
  const reply=harness.calls.findLast(([name,args])=>name==='complete_view'&&args.requestId==='second-view')[1].reply;
  assert.equal(reply.data.workspace_id,'workspace-2');
  assert.equal(reply.data.revision,'r2');
  assert.match(document.querySelector('.workbench-header-slot').textContent,/Rail assembly/);
});

test('pane headers omit add and split controls while native canvas splitting stays available',async()=>{
  await mountWorkbench();
  assert.equal(document.querySelector('.dock-open-menu'),null);
  assert.equal(document.querySelector('[aria-label^="Split canvas"]'),null);
  assert.equal(document.querySelector('[aria-label="Add sidebar panel"]'),null);
  await act(async()=>harness.menu.onmessage('split-right'));await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
  assert.equal(document.querySelector('.docked-sidebar .dock-divider'),null);
});

test('moving a model tab collapses its old group and retains the actual canvas instance',async()=>{
  await mountWorkbench();
  const canvas=document.querySelector('.dock-canvas .workspace'),tab=canvasTabs()[0].getAttribute('data-tab');
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  const count=harness.constructions;
  const target=document.querySelectorAll('.dock-canvas .dock-body')[1];
  const event=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(event,'dataTransfer',{value:{types:['application/x-cadpad-tab'],getData:()=>JSON.stringify({tab,area:'canvas'})}});
  await act(async()=>target.dispatchEvent(event));await flush();
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  assert.equal(canvasTabs().length,2);
  assert.ok(document.querySelector('.dock-canvas .dock-body').contains(canvas));
  assert.equal(harness.constructions,count);
  await act(async()=>harness.menu.onmessage('close-tab'));await flush();
  assert.equal(canvasTabs().length,1);
});

test('entry setup creates an adapter for an export script without altering the selected source',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {choose_entry:{request_id:'adapter-request',folder:'Fender',entries:['front_fender.py']}};
    if(command==='project_entry_plan')return {direct:false,has_main:true,recommended:'build',source_hash:'a'.repeat(64),options:[{id:'build',label:'build()',available:true,source:'# Generated adapter\ndef build(context): pass\n'},{id:'needs_size',label:'needs_size(size)',available:false,reason:'Requires arguments: size',source:null}]};
    if(command==='open_project_entry'){harness.calls.push([command,args]);return {project:harness.project,job:{id:'adapter-build',state:'succeeded'}};}
    return original(command,args);
  };
  await act(async()=>harness.menu.onmessage('open'));await flush();
  assert.ok(button('Create entry point'));
  assert.equal(document.querySelector('[aria-label="Geometry builder"]').value,'build');
  assert.match(document.querySelector('.entry-adapter').textContent,/existing source files stay unchanged/);
  assert.ok(!document.querySelector('.entry-adapter pre'),'Generated Python is not displayed');
  assert.equal(harness.calls.some(([name])=>name==='open_project_entry'),false);
  await click(button('Create entry point'));
  assert.deepEqual(harness.calls.findLast(([name])=>name==='open_project_entry')[1],{requestId:'adapter-request',entry:'front_fender.py',adapter:'build'});
});

test('build failures are attached to the affected canvas with concise diagnostics and entry setup',async()=>{
  const original=harness.invoke.bind(harness);harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='configure_project_entry'){harness.calls.push([command,args]);return {choose_entry:{request_id:'repair-entry',folder:'Fender',entries:['front_fender.py'],current_entry:'front_fender.py'}};}
    return original(command,args);
  };
  await mountWorkbench();
  const diagnostics={code:'BUILD_FAILED',message:"Operation not permitted: '/app/runs/source/out'",details:{traceback:'Traceback:\n  File "/app/runs/source/front_fender.py", line 343, in <module>\n    main()\n  File "/app/runs/source/front_fender.py", line 307, in main\n    OUT.mkdir()\nPermissionError: Operation not permitted',logs:''}};
  await act(async()=>harness.activity.onmessage({workspace_id:'workspace-1',kind:'job_failed',job:{id:'failed-export',state:'failed',actor:'local-user',diagnostics}}));await flush();
  const drawer=document.querySelector('.dock-canvas .workspace>.build-diagnostics');
  assert.ok(drawer);assert.equal(drawer.open,true);
  assert.match(drawer.querySelector('summary').textContent,/front_fender.py:307/);
  assert.match(drawer.querySelector('[role="alert"]').textContent,/tried to write files/);
  assert.equal(document.querySelector('.workspace-notices .build-diagnostics'),null);
  assert.equal(document.querySelector('.error-banner'),null);
  assert.equal(drawer.querySelector('.build-error-technical').open,false);
  await click(button('Set up entry point…'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='configure_project_entry')[1].workspace,'workspace-1');
  assert.equal(document.querySelector('input[name="entry-point"]').value,'front_fender.py');
});

test('restoring a model with a failed latest build retains its model-scoped diagnostics',async()=>{
  const project=structuredClone(harness.project);
  project.activity=[{id:'previous-failure',state:'failed',diagnostics:{message:'Missing builder output'}}];
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return project;
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='agent_conversation')return {messages:[],turn:null};
    return {id:'unused',state:'succeeded'};
  };
  await mountWorkbench();
  assert.match(document.querySelector('.build-diagnostics').textContent,/Missing builder output/);
});

async function dockPointer(target,type,x,y){
  await act(async()=>{const event=new dom.window.MouseEvent(type,{bubbles:true,cancelable:true,button:0,clientX:x,clientY:y});Object.defineProperty(event,'pointerId',{value:41});target.dispatchEvent(event);});
}
function dockBounds(element,left=100,top=100,width=600,height=400){element.getBoundingClientRect=()=>({left,top,width,height,right:left+width,bottom:top+height,x:left,y:top,toJSON(){}});}

test('pointer dragging a lone model tab onto an edge creates a split view with clear previews',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);
  document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',110,300);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Split left/);
    assert.ok(document.querySelector('.dock-canvas .dock-drop-preview.left'));
    assert.equal(document.querySelectorAll('.dock-drop-compass>span').length,5);
    await dockPointer(window,'pointerup',110,300);await flush(20);
    assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,2);
    assert.equal(canvasTabs().length,2);
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
  }finally{document.elementFromPoint=old;}
});

test('dragging a compact sidebar heading moves its section and keeps its content',async()=>{
  await mountWorkbench();
  const original=document.getElementById('panel-model');
  const stack=document.querySelector('.sidebar-sections[data-dock-area="right"]');
  const section=document.querySelector('[data-sidebar-section="assistant"]');
  const target=section.querySelector('.sidebar-section-heading'),old=document.elementFromPoint;
  dockBounds(stack,900,100,300,400);dockBounds(section,900,100,300,400);dockBounds(target,900,100,300,40);
  document.elementFromPoint=()=>target;
  try{
    await dockPointer(document.querySelector('[aria-label="Collapse Explorer section"]'),'pointerdown',50,50);
    // Exact stack center — nearby compass bands would advertise a split.
    await dockPointer(window,'pointermove',1050,300);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Move section/);
    await dockPointer(window,'pointerup',1050,300);await flush();
    assert.deepEqual([...document.querySelectorAll('.docked-sidebar.right [data-sidebar-section]')].map(section=>section.dataset.sidebarSection),['model','assistant']);
    assert.equal(document.getElementById('panel-model'),original);
    assert.equal(document.getElementById('sidebar-content-model').hidden,false);
  }finally{document.elementFromPoint=old;}
});

test('dragging a sidebar tool onto another pane edge splits that sidebar',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="right"]');
  // Headings occupy the top strip; splits must still win on edge zones there.
  const target=document.querySelector('[data-sidebar-section="assistant"] .sidebar-section-heading');
  const old=document.elementFromPoint;dockBounds(stack,900,100,300,400);dockBounds(target,900,100,300,40);
  document.elementFromPoint=()=>target;
  try{
    await dockPointer(document.querySelector('[aria-label="Collapse Explorer section"]'),'pointerdown',50,50);
    await dockPointer(window,'pointermove',910,120);
    assert.match(document.querySelector('.dock-drag-ghost').textContent,/Split left/);
    assert.ok(document.querySelector('.sidebar-sections .dock-drop-preview.left'));
    await dockPointer(window,'pointerup',910,120);await flush();
    assert.equal(document.querySelectorAll('.dock-right > .dock-split > .dock-branch > .dock-group').length,2);
    assert.deepEqual([...document.querySelectorAll('.dock-right > .dock-split > .dock-branch > .dock-group > .dock-tabs [data-tab]')].map(tab=>tab.dataset.tab).sort(),['assistant','model']);
    assert.equal(document.querySelector('.docked-sidebar.left'),null);
    assert.ok(document.querySelector('.docked-sidebar.right .dock-divider'));
  }finally{document.elementFromPoint=old;}
});

test('dragging Move from the activity rail onto the Explorer pane creates a left split',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const heading=document.querySelector('[data-sidebar-section="model"] .sidebar-section-heading');
  assert.ok(stack);assert.ok(heading);
  const old=document.elementFromPoint;dockBounds(stack,80,80,280,420);dockBounds(heading,80,80,280,36);
  document.elementFromPoint=()=>heading;
  try{
    await dockPointer(document.getElementById('tab-motion'),'pointerdown',30,90);
    await dockPointer(window,'pointermove',330,200);
    assert.match(document.querySelector('.dock-drag-ghost')?.textContent||'',/Move/);
    assert.match(document.querySelector('.dock-drag-ghost')?.textContent||'',/Split right|Split below|Split left|Split above/);
    assert.ok(document.querySelector('.sidebar-sections .dock-drop-preview'));
    await dockPointer(window,'pointerup',330,200);await flush();
    assert.equal(document.querySelectorAll('.docked-sidebar.left .dock-group').length,2,'Move should split beside Model instead of replacing it');
    assert.deepEqual([...document.querySelectorAll('.docked-sidebar.left [data-tab]')].map(tab=>tab.dataset.tab).sort(),['model','move']);
    assert.ok(document.querySelector('.docked-sidebar.left .dock-divider'));
    assert.equal(document.getElementById('panel-model')?.closest('.docked-sidebar.left')!=null,true);
    assert.equal(document.getElementById('panel-move')?.closest('.docked-sidebar.left')!=null,true);
  }finally{document.elementFromPoint=old;}
});

test('stacked sidebar sections expose a vertical resize handle between expanded tools',async()=>{
  await mountWorkbench();
  const stack=document.querySelector('.sidebar-sections[data-dock-area="left"]');
  const model=document.querySelector('[data-sidebar-section="model"]');
  const old=document.elementFromPoint;dockBounds(stack,80,80,280,500);dockBounds(model,80,80,280,500);
  document.elementFromPoint=()=>model;
  try{
    // Stay outside edge bands and the docking-compass cross so this joins the accordion.
    await dockPointer(document.getElementById('tab-tests'),'pointerdown',30,160);
    await dockPointer(window,'pointermove',220,400);
    await dockPointer(window,'pointerup',220,400);await flush();
    const joined=document.querySelector('.sidebar-sections[data-dock-area="left"]');
    assert.ok(joined?.classList.contains('is-stacked'));
    assert.deepEqual([...joined.querySelectorAll('[data-sidebar-section]')].map(section=>section.dataset.sidebarSection),['model','test']);
    const resizer=joined.querySelector('[aria-label="Resize Explorer and Requirements"]');
    assert.ok(resizer);
    const modelSection=joined.querySelector('[data-sidebar-section="model"]');
    const testSection=joined.querySelector('[data-sidebar-section="test"]');
    dockBounds(modelSection,80,80,280,220);dockBounds(testSection,80,300,280,220);
    await dockPointer(resizer,'pointerdown',220,300);
    await dockPointer(window,'pointermove',220,360);await flush();
    const style=element=>Number(dom.window.getComputedStyle(element).getPropertyValue('--section-weight'));
    assert.ok(style(modelSection)>style(testSection));
    await dockPointer(window,'pointerup',220,360);await flush();
    await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true})));await flush();
    assert.equal(style(modelSection),1);
    assert.equal(style(testSection),1);
  }finally{document.elementFromPoint=old;}
});

test('Escape cancels a pointer drag without changing the split layout',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',690,300);
    assert.ok(document.querySelector('.dock-drop-preview.right'));
    await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true})));
    await dockPointer(window,'pointerup',690,300);await flush();
    assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
    assert.equal(canvasTabs().length,1);
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
  }finally{document.elementFromPoint=old;}
});

test('pointer dragging a section can reopen a closed sidebar at the window edge',async()=>{
  await mountWorkbench();await click(document.getElementById('tab-assistant'));await flush();
  assert.ok(!document.querySelector('.docked-sidebar.right'),'Moving the last right tool closes the right sidebar');
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;document.elementFromPoint=()=>body;
  try{
    await dockPointer(document.querySelector('[aria-label="Collapse Explorer section"]'),'pointerdown',60,20);
    await dockPointer(window,'pointermove',990,300);
    const target=document.querySelector('.dock-outer-target.right');assert.ok(target);dockBounds(target,970,0,30,600);
    await dockPointer(window,'pointermove',990,300);
    await dockPointer(window,'pointerup',990,300);await flush();
    assert.ok(document.querySelector('.docked-sidebar.right [data-sidebar-section="model"]'));
    assert.equal(document.querySelector('.docked-sidebar.left [data-sidebar-section="model"]'),null);
  }finally{document.elementFromPoint=old;}
});

test('whole groups preserve tab order and selection when moved to a new split',()=>{
  const a=docking.group(['a','b'],'b'),b=docking.group(['c'],'c');
  const tree={kind:'split',id:'root',axis:'horizontal',ratio:.4,first:a,second:b};
  const next=docking.placeTabs(tree,['a','b'],b.id,'bottom',undefined,'b');
  assert.deepEqual(docking.groups(next).map(g=>g.tabs),[['c'],['a','b']]);
  assert.equal(docking.groups(next)[1].active,'b');
  const rect={left:0,top:0,width:500,height:300};
  for(const [x,y,edge] of [[10,150,'left'],[490,150,'right'],[250,10,'top'],[250,290,'bottom'],[250,150,'center'],[280,150,'right'],[250,120,'top']])assert.equal(docking.dockEdgeAt(x,y,rect),edge);
});

test('pointer dragging cancels when the app loses focus and restores ordinary clicks',async()=>{
  await mountWorkbench();
  const body=document.querySelector('.dock-canvas .dock-body'),old=document.elementFromPoint;dockBounds(body);document.elementFromPoint=()=>body;
  try{
    await dockPointer(canvasTabs()[0],'pointerdown',20,20);
    await dockPointer(window,'pointermove',110,300);
    assert.ok(document.querySelector('.dock-drag-ghost'));
    await act(async()=>window.dispatchEvent(new dom.window.Event('blur')));
    await dockPointer(window,'pointerup',110,300);await flush();
    assert.equal(document.querySelector('.dock-drag-ghost'),null);
    assert.equal(document.body.classList.contains('dock-dragging'),false);
    assert.equal(canvasTabs().length,1);
    await click(document.querySelector('.dock-canvas .tab-close'));
    assert.equal(canvasTabs().length,0);
  }finally{document.elementFromPoint=old;}
});

test('Cmd+O replaces every model view with the selected project and cancellation preserves it',async()=>{
  const original=harness.invoke.bind(harness),second=fixture();
  second.workspace_id='workspace-opened';second.name='Stringer';second.motion={...second.motion,workspace_id:second.workspace_id};
  let cancel=false;
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return cancel?{cancelled:true}:{project:structuredClone(second),job:null};
    if(command==='save_project'&&args.workspace===second.workspace_id){harness.calls.push([command,args]);return structuredClone(second);}
    if(command==='project'&&args.workspace===second.workspace_id)return structuredClone(second);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('split-right'));await flush(20);
  assert.equal(canvasTabs().length,2);
  await act(async()=>harness.menu.onmessage('open'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Stringer']);
  assert.equal(document.querySelectorAll('.dock-canvas .dock-group').length,1);
  await act(async()=>harness.menu.onmessage('save'));await flush();
  assert.equal(harness.calls.findLast(([name])=>name==='save_project')[1].workspace,'workspace-opened');
  cancel=true;
  await act(async()=>harness.menu.onmessage('open'));await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Stringer']);
  await flush(230);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.projectWorkspace,'workspace-opened');
  assert.ok(saved.documents.every(doc=>doc.workspace==='workspace-opened'));
});

test('Explorer has independent CAD sections in the actual docked view',async()=>{
  await mountWorkbench();
  const panel=document.getElementById('panel-model');
  assert.equal(document.querySelector('.docked-sidebar.left .sidebar-view-heading button').textContent,'Explorer');
  const buttons=[...panel.querySelectorAll('.sidebar-content-sections>.sidebar-section>.sidebar-section-heading button')];
  assert.ok(buttons.some(button=>button.textContent==='Models'));
  assert.ok(buttons.some(button=>button.textContent==='Files'));
  const project=buttons.find(button=>button.textContent==='Models');
  const model=buttons.find(button=>button.textContent==='Files');
  assert.equal(project.getAttribute('aria-expanded'),'true');
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(model);
  assert.equal(model.getAttribute('aria-expanded'),'true');
  await click(project);
  assert.equal(project.getAttribute('aria-expanded'),'false');
  assert.equal(document.getElementById(project.getAttribute('aria-controls')).hidden,true);
  assert.equal(document.getElementById(model.getAttribute('aria-controls')).hidden,false);
  await click(model);
  assert.equal(model.getAttribute('aria-expanded'),'false');
  await click(project);
  assert.equal(document.getElementById(project.getAttribute('aria-controls')).hidden,false);
  assert.equal(document.getElementById(model.getAttribute('aria-controls')).hidden,true);
  await click(project);
  await click(model);
  await mountWorkbench();
  assert.ok(document.querySelector('#panel-model [aria-label="Expand Models section"]'));
  assert.ok(document.querySelector('#panel-model [aria-label="Collapse Files section"]'));
});

test('external file changes open a workspace tab with filters and conflict resolution',async()=>{
  const original=harness.invoke.bind(harness),path='alpha/playground/mechanism/model.py';
  harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'disk-change-1',changes:{[path]:'modified','parts/new.py':'added','parts/old.py':'deleted'},conflicts:[path]};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  const trigger=document.querySelector('[aria-label="Review files changed outside Cadpad"]');
  assert.ok(trigger);
  assert.equal(document.querySelector('.workspace-notices .external-changes'),null);
  assert.equal(document.querySelector('.external-changes-panel'),null,'disk checks do not open the changes tab automatically');
  await click(trigger);
  let dialog=document.querySelector('.external-changes-panel');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Files changed');
  assert.equal(document.querySelector('dialog.external-changes-panel'),null);
  await click(trigger);
  assert.equal(canvasTabs().filter(tab=>tab.textContent==='Files changed').length,1,'reopening focuses the existing overview tab');
  await click(canvasTabs().find(tab=>tab.textContent!=='Files changed'));
  assert.equal(active(dialog),false,'the overview leaves the model usable');
  await click(canvasTabs().find(tab=>tab.textContent==='Files changed'));
  assert.equal(active(dialog),true);

  assert.match(dialog.textContent,/Files changed/);
  assert.equal(dialog.querySelector('.external-review-path').getAttribute('aria-label'),path);
  assert.equal(dialog.querySelector('.external-review-stat.external-status-conflict strong').textContent,'1');
  assert.equal(dialog.querySelector('.external-review-badge').textContent,'Needs review');
  await click([...dialog.querySelectorAll('.external-review-stat')].find(node=>node.textContent.includes('Added')));
  assert.equal(dialog.querySelectorAll('[aria-label="Changed files"] li').length,1);
  assert.equal(dialog.querySelector('.external-review-path').getAttribute('aria-label'),'parts/new.py');
  assert.ok(button('Apply choices and rebuild').disabled,'filtering does not bypass hidden conflicts');
  await setValue(dialog.querySelector('[aria-label="Filter changed files"]'),'NO-MATCH');
  assert.match(dialog.textContent,/No files match your filters/);
  await click(button('Clear filters'));
  await setValue(dialog.querySelector('[aria-label="Filter changed files"]'),'PARTS/');
  assert.equal(dialog.querySelectorAll('[aria-label="Changed files"] li').length,2);
  await click(button('Clear filters'));

  assert.ok(button('Apply choices and rebuild').disabled);
  await flush(450);
  assert.equal(harness.calls.some(([name])=>name==='reload_project'),false,'conflicts require explicit choices');
  await setValue(dialog.querySelector('select'),'use_external','change');
  assert.equal(button('Apply choices and rebuild').disabled,false);
  await click(document.querySelector('[aria-label="Close file change review"]'));
  assert.equal(document.querySelector('.external-changes-panel'),null);
  assert.equal(harness.calls.some(([name])=>name==='reload_project'),false);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  dialog=document.querySelector('.external-changes-panel');
  assert.equal(dialog.querySelector('select').value,'use_external','closing the tab preserves reviewed choices');
  await click(button('Apply choices and rebuild'));
  const reload=harness.calls.findLast(([name])=>name==='reload_project');
  assert.equal(reload[1].fingerprint,'disk-change-1');
  assert.deepEqual(reload[1].resolutions,{[path]:'use_external'});
  assert.ok(document.querySelector('.external-changes-panel'),'applying choices keeps the overview in its workspace tab');
});

test('STL export reports preparation, destination, saving, and the outcome',async()=>{
  const original=harness.invoke.bind(harness);
  let pending;
  harness.invoke=(command,args)=>{
    if(command!=='export')return original(command,args);
    return new Promise((resolve,reject)=>{pending={args,resolve,reject};});
  };
  await mountWorkbench();
  const toast=()=>document.querySelector('.app-toast')?.textContent;
  const exportStl=()=>act(async()=>harness.menu.onmessage('export-stl'));

  await exportStl();
  assert.equal(toast(),'Preparing STL export…');
  const first=pending;
  assert.equal(first.args.format,'STL');
  assert.equal(first.args.revision,harness.project.revision);
  await exportStl();
  assert.equal(pending,first,'a second click cannot start another export while this one is pending');
  await act(async()=>first.args.channel.onmessage('choose-destination'));
  assert.equal(toast(),'Choose where to save the STL file.');
  await act(async()=>first.args.channel.onmessage('saving'));
  assert.equal(toast(),'Saving STL file…');
  await act(async()=>first.resolve({name:'rail.stl'}));
  assert.equal(toast(),'Exported rail.stl.');

  await exportStl();
  await act(async()=>pending.resolve({cancelled:true}));
  assert.equal(toast(),'STL export canceled.');

  await exportStl();
  await act(async()=>pending.reject({code:'INVALID_GEOMETRY',message:'STL is empty'}));
  assert.equal(toast(),undefined);
  assert.match(document.querySelector('.app-alert-toast').textContent,/STL export failed\. STL is empty/);

  await exportStl();
  assert.equal(document.querySelector('.app-alert-toast'),null);
  await act(async()=>pending.resolve({name:'rail.stl'}));
  assert.equal(toast(),'Exported rail.stl.');
});

test('action alerts stay unobtrusive until reviewed and can be minimized or dismissed',async()=>{
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='export')throw new Error('Destination contains external edits');
    return original(command,args);
  };
  await mountWorkbench();
  const composer=document.getElementById('model-prompt');await act(async()=>composer.focus());
  await act(async()=>harness.menu.onmessage('export-step'));await flush(20);
  assert.ok(document.querySelector('.app-alert-toast'));
  assert.equal(document.activeElement,composer,'background alerts do not steal focus');
  assert.equal(document.querySelector('.app-alert-dialog').open,false,'alerts do not automatically open a modal');
  assert.equal(document.querySelector('.error-banner'),null);
  await click(document.querySelector('[aria-label="Review alert"]'));
  let dialog=document.querySelector('.app-alert-dialog');
  assert.ok(dialog.open);
  assert.match(dialog.textContent,/Destination contains external edits/);
  await click(dialog.querySelector('[aria-label="Minimize alert"]'));
  assert.equal(dialog.open,false);
  assert.ok(document.querySelector('.app-alert-toast'));
  await click(document.querySelector('[aria-label="Review alert"]'));
  dialog=document.querySelector('.app-alert-dialog');
  await act(async()=>dialog.dispatchEvent(new dom.window.Event('cancel',{cancelable:true})));
  assert.equal(dialog.open,false,'Escape minimizes the review');
  await click(document.querySelector('[aria-label="Dismiss notification"]'));
  assert.equal(document.querySelector('.app-alert-toast'),null);
  assert.equal(document.querySelector('.app-alert-dialog'),null);
});

test('canvas picking and dimension tools are shown only for a loaded model',async()=>{
  assert.ok(document.querySelector('[aria-label="Model tools"]'));
  assert.ok(document.querySelector('[aria-label="Selection kind"]'));
  harness.project.model.parts=[];
  harness.project.parameters={};
  await act(async()=>harness.menu.onmessage('save'));await flush(20);
  assert.equal(document.querySelector('[aria-label="Model tools"]'),null);
  assert.equal(document.querySelector('[aria-label="Selection kind"]'),null);
  assert.equal(document.querySelector('[aria-label="Camera views"]'),null);
  assert.equal(document.querySelector('[aria-label="3D modeling canvas"]').classList.contains('has-model'),false);
});

test('activity rail and assistant stay mounted when switching model canvas tabs',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index'){harness.calls.push([command,args]);return {files};}
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    if(command==='agent_conversation')return {messages:[],turn:null,active_chat_id:null,chats:[]};
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const explorer=document.getElementById('panel-model');
  const models=document.querySelector('[aria-label="Indexed models"]');
  const modelRow=[...models.querySelectorAll('.library-part-link')].find(row=>row.querySelector('.library-model-name')?.textContent==='Wheel');
  const sections=()=>[...explorer.querySelectorAll('.sidebar-content-sections>.sidebar-section')];
  const filesSection=sections().find(section=>section.querySelector('.sidebar-section-heading button').textContent==='Files');
  await click(filesSection.querySelector('.sidebar-section-heading button'));
  const resizer=explorer.querySelector('[aria-label="Resize Models and Files"]');
  await act(async()=>resizer.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'ArrowDown',bubbles:true})));
  const weight=sections()[0].style.getPropertyValue('--section-weight');
  models.closest('.explorer-section-host').scrollTop=29;
  const indexRequests=harness.calls.filter(([command])=>command==='project_source_index').length;
  await choose('Wheel');await choose('Pin');
  assert.equal(document.getElementById('panel-model'),explorer);
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models,'project catalog stays mounted when new model tabs open');
  assert.equal([...models.querySelectorAll('.library-part-link')].find(row=>row.querySelector('.library-model-name')?.textContent==='Wheel'),modelRow,'catalog rows are reused');
  assert.equal(filesSection.querySelector(':scope > div[id]').hidden,false,'Files expansion is global');
  assert.equal(sections()[0].style.getPropertyValue('--section-weight'),weight,'section sizes are global');
  assert.equal(models.closest('.explorer-section-host').scrollTop,29,'project scroll position survives model opening');
  assert.equal(harness.calls.filter(([command])=>command==='project_source_index').length,indexRequests,'model tabs reuse the project index without reloading it');
  const rail=document.querySelector('.activity-rail');
  const prompt=document.getElementById('model-prompt');
  assert.ok(rail);assert.ok(prompt);
  await setValue(prompt,'Shared draft across model tabs');
  await click(sections()[0].querySelector('.sidebar-section-heading button'));
  await click(canvasTabs().find(tab=>tab.textContent==='Wheel'));await flush(25);
  assert.equal(sections()[0].querySelector(':scope > div[id]').hidden,false,'focusing a model reveals the Models section');
  assert.equal(document.querySelector('.activity-rail'),rail,'activity rail node is reused');
  assert.equal(document.getElementById('model-prompt'),prompt,'assistant composer node is reused');
  assert.equal(document.getElementById('model-prompt').textContent,'Shared draft across model tabs');
  assert.match(document.querySelector('#panel-model .explorer-parts')?.textContent||'',/wheel/i);
  await click(canvasTabs().find(tab=>tab.textContent==='Pin'));await flush(25);
  assert.equal(document.getElementById('model-prompt'),prompt);
  assert.equal(document.getElementById('model-prompt').textContent,'Shared draft across model tabs');
  assert.match(document.querySelector('#panel-model .explorer-parts')?.textContent||'',/pin/i);
  await click(canvasTabs().find(tab=>tab.textContent==='Rail assembly'));
  await act(async()=>harness.menu.onmessage('close-tab'));await flush(25);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='Rail assembly'));
  assert.equal(document.getElementById('panel-model'),explorer,'closing the project canvas does not replace its global panes');
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
  assert.equal(document.getElementById('model-prompt'),prompt,'closing the root canvas retains the project composer');
  await click(canvasTabs().find(tab=>tab.textContent==='Wheel'));await flush(25);
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Wheel');
  await choose('Axle');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Axle','global Explorer can open another model after the root canvas closes');
  assert.equal(document.querySelector('[aria-label="Indexed models"]'),models);
});

test('the project requirement editor picks from the focused model tab',async()=>{
  const original=harness.invoke.bind(harness);
  const model=fixture();
  model.workspace_id='view-axle';model.revision='axle-r';model.model_parent='workspace-1';
  model.model_entry={entry:'cad/axle.py',builder:'axle'};
  model.motion={...model.motion,workspace_id:model.workspace_id,revision:model.revision};
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/axle.py',builders:[{id:'axle',label:'axle()',kind:'geometry_candidate',available:true,line:1}]}]};
    if(command==='open_project_model')return {project:structuredClone(model)};
    if(command==='project'&&args.workspace===model.workspace_id)return structuredClone(model);
    return original(command,args);
  };
  await mountWorkbench();
  await expandModelFolders('cad');
  await click(document.querySelector('#panel-model .library-part-link'));await flush(25);
  const axle=harness.viewports.find(viewport=>viewport.presented?.workspace===model.workspace_id);
  assert.ok(axle);
  await chooseMotionTask('Requirements');
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  await setValue(document.getElementById('test-intent'),'Face 1 must stay level.');
  await click(button('Pick face from canvas'));
  const face={revision:'axle-r',instance_id:'rail',entity_id:'face:1'};
  await act(async()=>axle.pickFace(face));
  await click(button('Prepare requirement'));
  const request=harness.calls.findLast(([name])=>name==='agent_start')[1];
  assert.equal(request.modelWorkspace,'view-axle');
  assert.deepEqual(request.references,[{...face,workspace_id:'view-axle'}]);
});

test('focused canvas selections attach to the shared Assistant and send the model context',async()=>{
  const original=harness.invoke.bind(harness),views=new Map(),sentMessages=[];
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='agent_start'){
      sentMessages.push({
        role:'user',text:args.prompt,image:args.image,images:args.images,
        references:(args.references||[]).map((ref,i)=>({letter:String.fromCharCode(65+i),instance_id:ref.instance_id,entity_id:ref.entity_id,part:ref.instance_id,label:'top',workspace_id:ref.workspace_id})),
      });
      return original(command,args);
    }
    if(command==='agent_conversation'&&sentMessages.length){
      return {active_chat_id:'chat-1',chats:[{id:'chat-1',title:'Multi-model',message_count:sentMessages.length}],messages:sentMessages,turn:null};
    }
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.model_parent='workspace-1';
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder,features:{top:['face:2']},source:{file:'cad/widgets.py',line:3}}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const chips=()=>[...document.querySelectorAll('.composer-references .reference-chip')];
  await choose('Wheel');const wheel=harness.viewports.at(-1);
  const face={revision:'wheel-r',instance_id:'wheel',entity_id:'face:2'};
  const object={revision:'wheel-r',instance_id:'wheel',entity_id:'part:0'};
  await act(async()=>wheel.onSelect(face));
  assert.match(chips()[0]?.textContent||'',/^Awheeltop.*cad\/widgets.py/,'a single canvas pick gets label A on the canvas and in the global composer');
  assert.deepEqual(wheel.referenceLabels,['A'],'single selection still shows badge label A on the model canvas');
  await act(async()=>wheel.onSelect(object,'additive'));
  assert.equal(chips().length,2,'multiple selections propagate in order');
  assert.match(chips()[0].textContent,/^A/);assert.match(chips()[1].textContent,/^B/);
  assert.deepEqual(wheel.referenceLabels,['A','B']);
  await click(document.querySelector('[aria-label="Leave wheel top out of the message"]'));
  assert.ok(chips()[0].classList.contains('is-omitted'));
  await choose('Pin');const pin=harness.viewports.at(-1);
  assert.equal(chips().length,2,'selections from Wheel stay available in the shared Assistant context');
  assert.ok(chips()[0].classList.contains('is-omitted'),'omissions stay with their canvas');
  const pinFace={revision:'pin-r',instance_id:'pin',entity_id:'face:2'};
  await act(async()=>pin.onSelect(pinFace));
  assert.equal(chips().length,3,'faces from multiple models combine in the same assistant context');
  assert.deepEqual(wheel.referenceLabels,['','A']);
  assert.deepEqual(pin.referenceLabels,['B'],'second model canvas receives sequential global badge label B');
  await click(document.querySelector('[aria-label="Include wheel top"]'));
  assert.match(chips()[0].textContent,/^A/);assert.match(chips()[1].textContent,/^B/);assert.match(chips()[2].textContent,/^C/);
  assert.deepEqual(wheel.referenceLabels,['A','B']);
  assert.deepEqual(pin.referenceLabels,['C'],'re-including a face on the first model updates the second canvas badge to C');
  wheel.capture=()=>({image:'iVBORw0KGgoAAA=='});
  pin.capture=()=>({image:'iVBORw0KGgoBBB=='});
  await submitPrompt('Make A flush with C');await flush();
  const start=harness.calls.filter(([command])=>command==='agent_start').at(-1)[1];
  assert.equal(start.workspace,'workspace-1','conversation stays global to the project');
  assert.equal(start.modelWorkspace,'view-pin','the focused model is the modeling target');
  assert.deepEqual(start.references,[
    {...face,workspace_id:'view-wheel'},
    {...object,workspace_id:'view-wheel'},
    {...pinFace,workspace_id:'view-pin'},
  ]);
  assert.equal(start.image,'iVBORw0KGgoAAA==','primary image comes from the first referenced canvas');
  assert.deepEqual(start.images,['iVBORw0KGgoAAA==','iVBORw0KGgoBBB=='],'captures from every referenced canvas are attached');
  assert.equal(document.querySelectorAll('.chat-message.user .message-image').length,2,'chat bubble renders preview images for every referenced model');
  assert.equal(chips().length,0,'sending clears references across all contributing canvases');
  assert.equal(wheel.selection,null);
  assert.equal(pin.selection,null);
  // Next selection in the same conversation continues lettering at D instead of restarting at A.
  await act(async()=>pin.onSelect(pinFace));
  assert.deepEqual(pin.referenceLabels,['D'],'canvas badge continues lettering past earlier messages in the chat');
  assert.match(chips()[0]?.textContent||'',/^D/,'composer chip continues lettering at D');
});

test('project canvas tab uses the published model name when a single root object is open',async()=>{
  const project=fixture();
  project.name='stringer';project.dirty=true;project.unsaved_changes=false;
  project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model',source:{file:'cadpad_view_0.py'}}];
  harness.project=project;
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return structuredClone(project);
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Model'],'tab follows the open model, not the project folder name');
  assert.match(document.querySelector('.document-name').textContent,/stringer/);
  assert.equal(canvasTabs()[0].querySelector('.tab-dirty'),null,'the original workspace also ignores view-only revision changes');
  assert.equal(document.querySelector('.document-edited'),null);
});

test('boot keeps a generated project adapter out of the canvas and Explorer selection',async()=>{
  const project=fixture();
  project.name='stringer';project.unsaved_changes=false;project.external_tracking=true;
  project.model_entry={entry:'alpha/output/modular_tower/superseded_metal_m5/modular_tower_reference.py',builder:'chassis'};
  project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model',source:{file:'cadpad_view_0.py'}}];
  harness.project=project;
  const files=[{path:project.model_entry.entry,description:'Tower',diagnostic:null,builders:[{id:'chassis',label:'chassis()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(command==='initialize'||command==='project')return structuredClone(project);
    if(command==='workspaces')return [{workspace_id:project.workspace_id,name:project.name,running:0}];
    if(command==='project_source_index')return {files};
    return original(command,args);
  };
  localStorage.setItem('cadpad.dock-layout.v2',JSON.stringify({projectWorkspace:project.workspace_id,documents:[{id:'doc-root',workspace:project.workspace_id,name:'Chassis',dirty:false}],canvas:{kind:'group',id:'g',tabs:['doc-root'],active:'doc-root'},left:{kind:'group',id:'l',tabs:['model'],active:'model'},right:{kind:'group',id:'r',tabs:['assistant'],active:'assistant'},focus:'doc-root',leftWidth:320,rightWidth:320,expanded:['model','assistant'],locations:{},sectionWeights:{}}));
  await mountWorkbench();await flush(30);
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]'),null);
  const empty=document.querySelector('[aria-label="Project canvas"]');
  assert.match(empty.textContent,/No model open/);
  assert.equal(empty.querySelector('button'),null);
  assert.equal(document.querySelector('[aria-label="canvas tabs"]'),null);
  assert.equal(harness.viewer.some(call=>call[0]==='load'&&call[1].parts?.some(part=>part.name==='model')),false);
});

test('opening a project with no model shows a canvas message without tabs or buttons',async()=>{
  const original=harness.invoke.bind(harness),empty=fixture();
  empty.workspace_id='empty-project';empty.name='Empty project';empty.saved_revision=empty.revision;empty.external_tracking=true;
  empty.motion={...empty.motion,workspace_id:empty.workspace_id};
  empty.model.parts=[];
  harness.invoke=async(command,args)=>{
    if(command==='open_project')return {project:structuredClone(empty),job:null};
    if(command==='project'&&args.workspace===empty.workspace_id)return structuredClone(empty);
    return original(command,args);
  };
  await mountWorkbench();
  await act(async()=>harness.menu.onmessage('open'));await flush();
  const canvas=document.querySelector('[aria-label="Project canvas"]');
  assert.match(canvas.textContent,/No model open/);
  assert.equal(canvas.querySelector('button'),null);
  assert.equal(canvasTabs().length,0);
  assert.equal(document.querySelector('.document-name')?.textContent,'Empty project');
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('sidebar models open independent project tabs and clicking again focuses the existing tab',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  harness.project.external_tracking=true;
  const scanned=[];
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','stringer'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='check_external'){scanned.push(args.workspace);return {changed:true,fingerprint:'model-tab-change',changes:{'cad/widgets.py':'modified'},conflicts:['cad/widgets.py']};}
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.external_tracking=true;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      // Adapters publish a root object named "model"; the tab should keep the selected entry name.
      const partName=args.builder==='stringer'?'model':args.builder;
      project.model.parts=[{...project.model.parts[0],id:partName,instance_id:partName,name:partName}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  const rootView=harness.viewports.at(-1);
  await choose('Wheel');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel']);
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/wheel/);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  const review=document.querySelector('.external-changes-panel');
  assert.ok(review,'the shared header opens file review while a model canvas owns focus');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Files changed');
  assert.equal(review.querySelector('.external-review-path').getAttribute('aria-label'),'cad/widgets.py');
  assert.equal(review.querySelector('.external-review-badge').textContent,'Needs review');
  assert.equal(document.querySelectorAll('.external-changes-panel').length,1);
  await click(document.querySelector('[aria-label="Close file change review"]'));
  assert.equal(document.querySelector('.external-changes-panel'),null);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  await setValue(document.querySelector('.external-changes-panel select'),'use_external','change');
  await click(button('Apply choices and rebuild'));
  assert.equal(harness.calls.findLast(([name])=>name==='reload_project')[1].workspace,'workspace-1','review reloads the project owning the header, not the focused child model');
  await click(document.querySelector('[aria-label="Close file change review"]'));
  const wheelView=harness.viewports.at(-1);
  await choose('Pin');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin']);
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/pin/);
  scanned.length=0;
  await act(async()=>window.dispatchEvent(new window.Event('focus')));
  assert.ok(scanned.includes('workspace-1'),'the project keeps watching for external changes');
  assert.ok(scanned.includes('view-pin'),'the visible model keeps watching for external changes');
  assert.ok(!scanned.includes('view-wheel'),'a hidden model does not scan the project again');
  scanned.length=0;
  await choose('Wheel');
  assert.ok(scanned.includes('view-wheel'),'refocusing a model refreshes its external changes');
  await choose('Stringer');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin','Stringer'],'tab title keeps the selected model identity even when geometry is named model');
  assert.match(document.querySelector('#panel-model .explorer-parts').textContent,/model/);
  assert.equal(document.querySelector('#panel-model .explorer-parts').closest('details'),null);
  const loadsBeforeReturn=harness.viewer.filter(([name])=>name==='load').length;
  await choose('Wheel');
  assert.equal(harness.viewer.filter(([name])=>name==='load').length,loadsBeforeReturn,'returning to a loaded tab reuses its rendered scene');
  assert.equal(canvasTabs().length,4);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,3,'reopening a model focuses its existing tab');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Wheel');
  assert.ok(harness.viewports.includes(rootView));assert.ok(harness.viewports.includes(wheelView));
  await flush(500);
  assert.equal(harness.calls.some(([name,args])=>name==='save_project'&&args.workspace.startsWith('view-')),false,'opening model tabs does not autosave their private entry adapters');
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.projectWorkspace,'workspace-1');
  assert.equal(saved.documents.filter(doc=>doc.modelEntry?.project==='workspace-1').length,3);
  await mountWorkbench();await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel','Pin','Stringer'],'model tabs restore within the project');
  await choose('Pin');
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,3);
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Pin','restored focus selects the Explorer entry');
  assert.ok(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]')?.closest('details')?.open,'restored focus expands the model folder');
  const newProject=fixture();newProject.workspace_id='new-project';newProject.name='Other project';newProject.motion={...newProject.motion,workspace_id:'new-project'};
  const previous=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>command==='open_project'?{project:newProject,job:null}:previous(command,args);
  await act(async()=>harness.menu.onmessage('open'));await flush(30);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Other project'],'Cmd+O replaces the whole project including its model tabs');

});

test('boot resolves a focused model-view workspace back to the project and restores Explorer selection',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'alpha/hook_rack/mono_parts.py',description:'Hook rack',diagnostic:null,builders:[{id:'axle_carrier',label:'axle_carrier()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  const root=fixture();root.name='stringer';root.model.parts=[{...root.model.parts[0],id:'model',instance_id:'model',name:'model'}];
  root.model_entry={entry:files[0].path,builder:'axle_carrier'};
  harness.project=root;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'stringer',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.name='stringer';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:'model',instance_id:'model',name:'model'}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='initialize'){
      const focused=[...views.values()].at(-1);
      return structuredClone(focused||root);
    }
    if(command==='project'){
      if(args.workspace==='workspace-1')return structuredClone(root);
      if(views.has(args.workspace))return structuredClone(views.get(args.workspace));
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('alpha','hook_rack');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Axle carrier'));await flush(25);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Axle carrier']);
  await flush(500);
  await mountWorkbench();await flush(40);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Axle carrier'],'model tabs survive a relaunch that resumes from the focused view workspace');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Axle carrier');
  assert.equal(document.querySelector('.document-name')?.textContent,'stringer');
  assert.equal(document.querySelector('[aria-label="Indexed models"] [aria-current="true"] .library-model-name')?.textContent,'Axle carrier');
  assert.ok(document.querySelector('[aria-label="Indexed models"] [aria-current="true"]')?.closest('details')?.open);
  await click(document.querySelector('[aria-label="Close Axle carrier tab"]'));
  assert.match(document.querySelector('[aria-label="Project canvas"]').textContent,/No model open/);
  assert.equal(document.querySelector('.dock-welcome'),null);
});

test('Cmd+Shift+O opens a quick model selector from the current project',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin','axle'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.model.parts=[{...project.model.parts[0],id:args.builder,instance_id:args.builder,name:args.builder}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'O',code:'KeyO',metaKey:true,shiftKey:true,bubbles:true})));await flush();
  const dialog=document.querySelector('[aria-label="Quick model selector"]');
  assert.ok(dialog);
  assert.deepEqual([...dialog.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Wheel','Pin','Axle']);
  await act(async()=>[...dialog.querySelectorAll('.quick-model-row')].find(button=>button.textContent.includes('Pin')).click());await flush(25);
  assert.equal(document.querySelector('[aria-label="Quick model selector"]'),null);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Pin']);
  assert.deepEqual(harness.calls.filter(([name])=>name==='open_project_model').map(([,args])=>[args.entry,args.builder]),[['cad/widgets.py','pin']]);
  await click(document.querySelector('[aria-label="Close Pin tab"]'));await flush();
  await act(async()=>window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'O',code:'KeyO',metaKey:true,shiftKey:true,bubbles:true})));await flush();
  assert.deepEqual([...document.querySelectorAll('.quick-model-row strong')].map(node=>node.textContent),['Pin','Wheel','Axle']);
});

test('opening an Explorer model shows progress until its geometry finishes building',async()=>{
  const original=harness.invoke.bind(harness);
  let accept,allocations=0;
  const project=fixture();project.workspace_id='view-stringer';project.model_parent='workspace-1';project.model_entry={entry:'cad/models.py',builder:'stringer'};project.model.parts=[];
  project.dirty=true;project.model_source_dirty=false;
  project.activity=[{id:'build-stringer',state:'queued',diagnostics:{}}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/models.py',description:'Models',diagnostic:null,builders:[{id:'stringer',label:'stringer()',kind:'geometry_candidate',available:true,reason:'',line:1}]}]};
    if(command==='open_project_model'){allocations++;return new Promise(resolve=>{accept=resolve;});}
    if(command==='project'&&args.workspace===project.workspace_id)return structuredClone(project);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const row=[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Stringer');
  await click(row);
  assert.equal(row.disabled,false,'the Explorer row stays clickable while the model opens');
  assert.equal(row.getAttribute('aria-busy'),'true');
  assert.ok(document.querySelector('[aria-label="Opening Stringer"]'));
  const opening=document.querySelector('.model-opening');
  assert.ok(opening?.querySelector('.model-opening-spinner'),'the canvas shows loading as soon as the model is clicked');
  await click(row);
  assert.equal(allocations,1,'clicking the same model again while it is opening does not start another build');
  await act(async()=>accept({project:structuredClone(project),job:project.activity[0]}));await flush(20);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer');
  assert.equal(document.querySelector('.model-opening'),opening,'the same indicator stays mounted while geometry builds');
  assert.equal(document.querySelectorAll('.model-opening').length,1);
  let finishDisplay;
  harness.load=(model,revision,artifact,workspace)=>workspace===project.workspace_id&&model.parts.length?
    new Promise(resolve=>{finishDisplay=resolve;}):undefined;
  project.model.parts=[{...fixture().model.parts[0],name:'model'}];project.activity[0].state='succeeded';
  project.display_generation='built-stringer';
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'job_finished',job:project.activity[0]}));await flush(25);
  assert.equal(document.querySelector('.model-opening'),opening,'the same indicator stays mounted during viewer load');
  assert.ok(!document.querySelector('.view-recovery'),'the viewer does not add another loading screen');
  assert.ok(document.querySelector('[aria-label="Opening Stringer"]'));
  assert.equal(typeof finishDisplay,'function');
  await act(async()=>finishDisplay());await flush();
  harness.load=undefined;
  assert.equal(document.querySelector('.model-opening'),null);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer','the generic geometry name cannot replace the model entry title');
  assert.equal(document.querySelector('[aria-label="Opening Stringer"]'),null);
  const selectedTab=()=>canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true');
  assert.equal(selectedTab().querySelector('.tab-dirty'),null,'opening and building a private adapter is not an unsaved user edit');
  project.model_source_dirty=true;
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'refresh'}));await flush(20);
  assert.ok(selectedTab().querySelector('[aria-label="Unsaved changes"]'),'real project edits still show the dot');
  project.model_source_dirty=false;
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'refresh'}));await flush(20);
  assert.equal(selectedTab().querySelector('.tab-dirty'),null,'saving user changes clears the dot even if adapter revisions remain dirty');

  const disposed=harness.viewer.filter(([name])=>name==='dispose').length;
  await act(async()=>harness.menu.onmessage('close-tab'));await flush(20);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='Stringer'));
  assert.equal(harness.viewer.filter(([name])=>name==='dispose').length,disposed+1,'closing the model releases its viewport');
  for(let cycle=0;cycle<12;cycle++){
    await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Stringer'));await flush(15);
    assert.equal(selectedTab().textContent,'Stringer');
    await act(async()=>harness.menu.onmessage('close-tab'));await flush(15);
  }
  assert.equal(allocations,1,'reopening the same model must reuse its native workspace rather than accumulate histories and native registries');
  assert.equal(harness.streams.size,4,'repeated model open/close cycles retain only the root session streams and shared view bridge');
  assert.deepEqual(harness.calls.filter(([command])=>command==='retain_workspace_memory').at(-1)[1].workspaces,['workspace-1'],'hidden and closed model workers are removed from the warm cache policy');

});

test('project STL opens in one selectable viewer and attaches a surface to the Assistant',async(t)=>{
  const log=t.mock.method(console,'info',()=>{});
  Object.defineProperty(document,'hidden',{value:false,configurable:true});
  const original=harness.invoke.bind(harness);
  let accept,preview;
  harness.load=async(model,revision,artifact,workspace,onStage)=>{
    if(workspace==='view-bracket'&&model.parts.length){onStage('buffers');onStage('draw');}
  };
  const project=fixture();
  project.workspace_id='view-bracket';
  project.revision='bracket-r';
  project.model_parent='workspace-1';
  project.model.parts=[];
  project.activity=[{id:'build-bracket',state:'queued',diagnostics:{}}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model'){preview=args.preview;return new Promise(resolve=>{accept=resolve;});}
    if(command==='project'&&args.workspace===project.workspace_id)return structuredClone(project);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const before=harness.constructions;
  await click(document.querySelector('#panel-model .library-part-link'));await flush();
  assert.equal(harness.constructions,before,'the interactive viewer waits for the native open request');
  await act(async()=>{preview.onmessage(new ArrayBuffer(36));preview.onmessage(new ArrayBuffer(72));});
  assert.deepEqual(harness.previewChunks,[36,72]);
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-preview').length,1);
  await act(async()=>accept({project:structuredClone(project),job:project.activity[0]}));await flush(20);
  assert.equal(log.mock.callCount(),0,'the empty scene does not count as a model frame');
  project.model.parts=fixture().model.parts.map(part=>({...part,accuracy:'mesh'}));
  project.display_generation='bracket-display';
  project.activity[0].state='succeeded';
  await act(async()=>harness.activity.onmessage({workspace_id:project.workspace_id,kind:'job_finished',job:project.activity[0]}));await flush(25);
  const loads=harness.viewer.filter(([name,model,, ,workspace])=>name==='load'&&model.parts.length&&workspace===project.workspace_id);
  assert.equal(loads.length,1,'the first visible STL scene already supports selection');
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-buffers').length,1);
  await flush(50);
  assert.equal(performance.getEntriesByName('cadpad.stl.open-to-frame').length,1);
  assert.equal(log.mock.callCount(),1);
  const [tag,json]=log.mock.calls[0].arguments;
  assert.equal(tag,'[cadpad:model-open]');
  const sample=JSON.parse(json);
  assert.equal(sample.entry,'cad/bracket.stl');
  assert.equal(sample.reusedWorkspace,false);
  assert.ok(sample.elapsedMs.preview<=sample.elapsedMs.backend);
  assert.ok(harness.previewDisposed);
  assert.equal(document.querySelector('[data-model-open-time]').textContent,
    `Opened in ${sample.elapsedMs.frame.toLocaleString()} ms`);
  assert.ok(sample.elapsedMs.frame>=sample.elapsedMs.draw&&sample.elapsedMs.draw>=sample.elapsedMs.backend);
  const viewport=harness.viewports.find(view=>view.hasScene(project.workspace_id,project.revision));
  assert.ok(viewport);
  const face={revision:project.revision,instance_id:project.model.parts[0].instance_id,entity_id:'face:0'};
  viewport.capture=()=>({image:'iVBORw0KGgo='});
  await act(async()=>viewport.onSelect(face));
  assert.ok(document.querySelector('.composer-references .reference-chip'));
  await submitPrompt('Use this surface as a reference');await flush();
  const start=harness.calls.filter(([command])=>command==='agent_start').at(-1)[1];
  assert.equal(start.modelWorkspace,project.workspace_id);
  assert.deepEqual(start.references,[face]);
});

test('reselecting or reopening a project STL checks the disk-backed cache',async()=>{
  harness.project.external_tracking=true;
  const original=harness.invoke.bind(harness);
  const opens=[];
  const view=(version)=>({
    ...fixture(),workspace_id:`bracket-${version}`,revision:`r-${version}`,model_parent:'workspace-1',
    activity:[{id:`job-${version}`,state:'succeeded',diagnostics:{}}],
  });
  let current=view(1);
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'cad/bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model'){
      opens.push(args.cachedView);
      return {project:structuredClone(current),job:current.activity[0]};
    }
    if(command==='project'&&args.workspace===current.workspace_id)return structuredClone(current);
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const select=async()=>{
    await click(document.querySelector('#panel-model .library-part-link'));
    await flush(30);
  };
  await select();
  const constructions=harness.constructions;
  await select();
  assert.equal(harness.constructions,constructions,'unchanged STL keeps its viewport');
  current=view(2);
  await select();
  assert.deepEqual(opens,[undefined,'bracket-1','bracket-1']);
  assert.equal(canvasTabs().filter(tab=>tab.textContent==='bracket.stl').length,1);
  assert.ok(harness.viewports.some(viewport=>viewport.hasScene('bracket-2','r-2')));

  await act(async()=>harness.menu.onmessage('close-tab'));await flush(20);
  assert.ok(!canvasTabs().some(tab=>tab.textContent==='bracket.stl'));
  current=view(3);
  await select();
  assert.equal(opens.at(-1),'bracket-2','a closed tab still revalidates its cached workspace');
  assert.ok(harness.viewports.some(viewport=>viewport.hasScene('bracket-3','r-3')));

});

test('selecting another Explorer model preserves loading tabs and the latest selection',async()=>{
  const original=harness.invoke.bind(harness);
  const resolvers=new Map();
  const files=[{path:'cad/models.py',description:'Models',diagnostic:null,builders:['stringer','pin'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  const view=(builder)=>({...(()=>{const project=fixture();project.workspace_id='view-'+builder;project.model_parent='workspace-1';project.model.parts=[];project.activity=[{id:'build-'+builder,state:'queued',diagnostics:{}}];return project;})()});
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      const project=view(args.builder);
      return new Promise(resolve=>resolvers.set(args.builder,()=>resolve({project:structuredClone(project),job:project.activity[0]})));
    }
    if(command==='stop'||command==='forget_workspace'){harness.calls.push([command,args]);return;}
    if(command==='project'&&String(args?.workspace||'').startsWith('view-'))return structuredClone(view(String(args.workspace).slice(5)));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const row=name=>[...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('span')?.textContent===name);
  await click(row('Stringer'));
  assert.equal(row('Stringer').disabled,false);
  assert.equal(row('Stringer').getAttribute('aria-busy'),'true');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'));
  assert.ok(canvasTabs().some(tab=>tab.textContent==='Stringer'),'the tab opens before the native request resolves');
  await click(row('Pin'));
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'),'the next model takes over the canvas loading state immediately');
  await act(async()=>resolvers.get('pin')());await flush(20);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  await act(async()=>resolvers.get('stringer')());await flush(20);
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Stringer','Pin']);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin','an earlier open resolving late does not steal focus');
  assert.ok(document.querySelector('.model-opening .model-opening-spinner'),'queued geometry keeps its loading state');
  await click(row('Stringer'));
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Stringer');
  assert.ok(canvasTabs().some(tab=>tab.textContent==='Pin'),'switching back keeps the other loading tab');
  await click(row('Pin'));
  assert.equal(canvasTabs().length,3,'reopening a loading model focuses its existing tab');
  assert.equal(harness.calls.some(([name])=>name==='stop'||name==='forget_workspace'),false,'both builds are allowed to finish');
});

test('filesystem notifications refresh Explorer meshes and external review through a shared watch',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  let changed=false,sourceReads=0,externalReads=0;
  const watches=[];
  harness.invoke=async(command,args)=>{
    if(command==='connect_project_files'){watches.push(args.channel);return;}
    if(command==='project_source_index'){
      sourceReads++;
      const fingerprint=changed?'new':'old';
      return args.fingerprint===fingerprint?{unchanged:true,fingerprint}:{fingerprint,files:[{path:changed?'new/added.py':'old.py',source:'# disk source\n',description:'',diagnostic:null,builders:[]}]};
    }
    if(command==='project_meshes')return {files:changed?['new.stl']:['old.stl']};
    if(command==='project_git_status')return {repo:false,entries:[]};
    if(command==='check_external'){externalReads++;return {changed,fingerprint:changed?'new':'old',changes:changed?{'new/added.py':'added'}:{}};}
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  assert.equal(watches.length,1,'Explorer, mesh listings and external review share a workspace stream');
  const before=sourceReads,checks=externalReads;
  changed=true;
  await act(async()=>watches[0].onmessage({kind:'changed'}));await flush(20);
  assert.ok(sourceReads>before);assert.ok(externalReads>checks);
  assert.ok(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  assert.ok([...document.querySelectorAll('.library-file-link')].some(row=>row.title==='new/added.py'));
  const text=document.getElementById('panel-model').textContent;
  assert.match(text,/new.stl/);assert.doesNotMatch(text,/old.stl/);
});


test('a disk reload waits for an STL open and leaves the model tab focused',async()=>{
  const original=harness.invoke.bind(harness),root=harness.project,view=fixture();
  root.external_tracking=true;root.saved_revision=root.revision;root.model.parts=[];
  view.workspace_id='view-stl';view.model_parent=root.workspace_id;
  let accept,reloads=0;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='open_project_model')return new Promise(resolve=>{accept=resolve;});
    if(command==='project'&&args.workspace===view.workspace_id)return structuredClone(view);
    if(command==='check_external')return {revision:root.revision,changed:reloads===0,fingerprint:'disk',changes:{'model.py':'modified'}};
    if(command==='reload_project'){
      reloads++;
      root.revision='r2';root.saved_revision='r2';root.model.parts=fixture().model.parts;
      return {id:'reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await click(document.querySelector('#panel-model .library-part-link'));
  await flush(425);
  assert.equal(reloads,0);
  assert.equal(document.querySelector('#panel-model .library-part-link').disabled,false);
  await act(async()=>accept({project:view}));await flush(425);
  assert.equal(reloads,1);
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
});

test('Explorer accepts a model click during a disk reload and opens against the new revision',async()=>{
  const original=harness.invoke.bind(harness),root=harness.project;
  root.external_tracking=true;
  let finishReload,openArgs;
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files:[{path:'bracket.stl',builders:[{id:'$file',label:'bracket.stl',kind:'model_file',available:true,line:1}]}]};
    if(command==='check_external')return {changed:root.revision==='r1',fingerprint:'disk',changes:{'model.py':'modified'}};
    if(command==='reload_project')return new Promise(resolve=>{finishReload=()=>{
      root.revision='r2';root.saved_revision='r2';
      resolve({id:'reload',state:'succeeded',diagnostics:{}});
    };});
    if(command==='open_project_model'){
      openArgs=args;
      return {project:{...fixture(),workspace_id:'view-bracket',model_parent:root.workspace_id}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(425);
  assert.ok(finishReload);
  const row=document.querySelector('#panel-model .library-part-link');
  assert.equal(row.disabled,false);
  await click(row);
  assert.equal(row.getAttribute('aria-busy'),'true');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
  assert.equal(openArgs,undefined);
  await act(async()=>finishReload());await flush(30);
  assert.equal(openArgs.revision,'r2');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true')?.textContent,'bracket.stl');
});

test('disk changes reload automatically once and clear the stale change indicator',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  let changed=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed,fingerprint:'auto-disk',changes:changed?{'model.py':'modified'}:{},conflicts:[]};
    if(command==='reload_project'){
      harness.calls.push([command,args]);changed=false;
      harness.project.revision='r2';harness.project.saved_revision='r2';harness.project.dirty=false;
      return {id:'auto-reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(450);
  const calls=harness.calls.filter(([name])=>name==='reload_project');
  assert.equal(calls.length,1);
  assert.deepEqual(calls[0][1],{workspace:'workspace-1',revision:'r1',fingerprint:'auto-disk',resolutions:{}});
  assert.equal(document.querySelector('[aria-label="Review files changed outside Cadpad"]'),null);
  await flush(450);
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,1);
});

test('an unchanged disk fingerprint cannot trigger a rebuild loop after a new revision',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  let reloads=0;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'same-disk',changes:{'model.py':'modified'}};
    if(command==='reload_project'){
      reloads++;
      harness.project.revision=`r${reloads+1}`;
      harness.project.saved_revision=harness.project.revision;
      return {id:'reload',state:'succeeded',diagnostics:{}};
    }
    return original(command,args);
  };
  await mountWorkbench();await flush(425);await flush(425);
  assert.equal(reloads,1);
});

test('failed automatic reload offers an explicit retry without a build loop',async()=>{
  const original=harness.invoke.bind(harness);
  harness.project.external_tracking=true;
  harness.invoke=async(command,args)=>{
    if(command==='check_external')return {changed:true,fingerprint:'failed-disk',changes:{'model.py':'modified'},conflicts:[]};
    if(command==='reload_project'){harness.calls.push([command,args]);throw new Error('Disk source is invalid');}
    return original(command,args);
  };
  await mountWorkbench();await flush(450);
  await click(document.querySelector('[aria-label="Review files changed outside Cadpad"]'));
  assert.ok(button('Retry reload'));
  await flush(450);
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,1);
  await click(button('Retry reload'));
  assert.equal(harness.calls.filter(([name])=>name==='reload_project').length,2);
});


test('a free-text requirement sends its dropped image to the focused canvas model',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  harness.project.external_tracking=true;
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:['wheel','pin'].map(id=>({id,label:id+'()',kind:'geometry_candidate',available:true,reason:'',line:1}))}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='open_project_model'){
      const project=fixture();project.workspace_id='view-'+args.builder;project.model_entry={entry:args.entry,builder:args.builder};project.revision=args.builder+'-r';project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;project.external_tracking=true;
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      const partName=args.builder;project.model.parts=[{...project.model.parts[0],id:partName,instance_id:partName,name:partName}];
      project.activity=[{id:'build-'+args.builder,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  const choose=async name=>{await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent===name));await flush(25);};
  await choose('Wheel');
  await choose('Pin');
  assert.equal(canvasTabs().find(tab=>tab.getAttribute('aria-selected')==='true').textContent,'Pin');
  await click(document.getElementById('tab-tests'));await flush();
  await click(button('New requirement…'));
  await click([...document.querySelectorAll('.rq-kinds button')].find(b=>b.textContent.startsWith('Describe it yourself')));
  const originalCreate=globalThis.createImageBitmap;
  const canvas=dom.window.HTMLCanvasElement.prototype;
  const {getContext,toDataURL}=canvas;
  globalThis.createImageBitmap=async()=>({width:8,height:8,close(){}});
  canvas.getContext=()=>({clearRect(){},drawImage(){}});
  canvas.toDataURL=()=>'data:image/png;base64,iVBORw0KGgo=';
  try{
    const input=document.getElementById('test-intent');
    const file=new dom.window.File([Uint8Array.of(1,2,3)],'pin.png',{type:'image/png'});
    const fire=type=>{
      const event=new dom.window.Event(type,{bubbles:true,cancelable:true});
      Object.defineProperty(event,'dataTransfer',{value:{types:['Files'],files:[file]}});
      input.dispatchEvent(event);
    };
    await act(async()=>fire('dragenter'));
    assert.equal(document.querySelector('.rq-setup .assistant-image-drop')?.textContent,'Drop image to attach');
    await act(async()=>fire('drop'));
    assert.equal(document.querySelector('.rq-setup .composer-image span')?.textContent,'pin.png');
    assert.equal(document.querySelector('#panel-assistant-dock .composer-image'),null);
    await click(document.querySelector('.rq-setup [aria-label="Remove attached image"]'));
    assert.equal(document.querySelector('.rq-setup .composer-image'),null);
    await act(async()=>fire('drop'));
    await setValue(input,'The pin must stay seated.');
    await click(button('Prepare requirement'));await flush(30);
    const start=harness.calls.findLast(([name])=>name==='agent_start')[1];
    assert.equal(start.modelWorkspace,'view-pin','the focused model is prepared, not the first catalog model');
    assert.match(start.prompt,/the project model pin in cad\/widgets\.py/);
    assert.equal(start.image,'iVBORw0KGgo=');
  }finally{
    if(originalCreate)globalThis.createImageBitmap=originalCreate;else delete globalThis.createImageBitmap;
    canvas.getContext=getContext;
    canvas.toDataURL=toDataURL;
  }
});

test('a finished agent turn can be reviewed as a red/green geometry diff',async()=>{
  // A 10 mm cube grows to 16 mm tall: the old top is removed, new walls and top are added.
  const box=(height)=>{
    const v=[],t=[];const c=[[0,0,0],[10,0,0],[10,10,0],[0,10,0],[0,0,height],[10,0,height],[10,10,height],[0,10,height]];
    for(const p of c)v.push(...p);
    for(const [a,b,c2,d] of [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]])t.push(a,b,c2,a,c2,d);
    return {vertices:new Float32Array(v).buffer,triangles:new Uint32Array(t).buffer};
  };
  // Snapshots are kept per revision for the session; unique ids keep this test independent.
  const meshes={'review-r1':box(10),'review-r2':box(16)};
  const hash=(name)=>name.padEnd(64,'0');
  const model=(revision,volume)=>({parts:[{id:'rail',instance_id:'rail',name:'rail',position:[0,0,0],bounds:{min:[0,0,0],max:[10,10,10],size:[10,10,10]},volume,area:600,
    mesh:{buffers:{vertices:{handle:`${hash(revision+'a')}.bin`,bytes:meshes[revision].vertices.byteLength,sha256:hash(revision+'a')},triangles:{handle:`${hash(revision+'b')}.bin`,bytes:meshes[revision].triangles.byteLength,sha256:hash(revision+'b')}},face_ids:[],edge_ids:[]}}]});
  let revision='review-r1',messages=[];
  const original=harness.invoke.bind(harness);
  harness.invoke=async(command,args)=>{
    if(['artifact','project','initialize','agent_conversation'].includes(command))harness.calls.push([command,args]);
    if(command==='artifact'){
      if(args.revision!==revision)throw {code:'STALE_ENTITY',message:'Artifact revision is no longer active'};
      const mesh=meshes[args.revision];return args.handle===`${hash(revision+'a')}.bin`?mesh.vertices:mesh.triangles;
    }
    if(command==='project'||command==='initialize')return {...structuredClone(harness.project),revision,model:model(revision,revision==='review-r1'?1000:1600)};
    if(command==='agent_conversation')return {active_chat_id:'review-chat',chats:[{id:'review-chat',title:'Taller',message_count:messages.length}],messages,turn:null};
    if(command==='agent_start'){messages=[{role:'user',text:args.prompt,checkpoint_revision:'review-r1'},{role:'assistant',text:'Made it taller.'}];revision='review-r2';}
    return original(command,args);
  };
  // Adopt the first revision with mesh buffers so the pre-turn surface can be captured while it is current.
  await act(async()=>harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'seed',turn:null}));await flush(20);
  assert.ok(harness.viewport.hasScene('workspace-1','review-r1'),'the pre-turn model is presented');
  await submitPrompt('Make it taller');await flush(20);
  assert.ok(harness.calls.some(([name,args])=>name==='artifact'&&args.revision==='review-r1'),'the pre-turn surface is captured before the turn');
  await act(async()=>harness.agent.onmessage({kind:'turn_finished',workspace_id:'workspace-1',turn_id:'turn-1',turn:null}));await flush(30);
  assert.ok(harness.viewport.hasScene('workspace-1','review-r2'),'the changed model is presented');
  const reviewButton=[...document.querySelectorAll('.message-review')].find(active);
  assert.ok(reviewButton,'the last reply offers a review');
  await click(reviewButton);await flush(60);
  const diff=harness.viewport.review;
  assert.ok(diff&&!diff.identical,'the viewport receives a geometry diff');
  assert.ok(diff.added.length>0&&diff.removed.length>0);
  const banner=document.querySelector('.review-banner');
  assert.match(banner.textContent,/Added/);assert.match(banner.textContent,/Removed/);assert.match(banner.textContent,/Volume \+600 mm³/);
  await act(async()=>{window.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape'}));});await flush();
  assert.equal(document.querySelector('.review-banner'),null,'Escape leaves review');
  assert.equal(harness.viewport.review,null);
});

test('pressing the restore button on a previous message shows a confirmation dialog before reverting',async()=>{
  const original=harness.invoke.bind(harness);
  let revision='r2';
  let messages=[{role:'user',text:'Make the bracket thicker',checkpoint_revision:'checkpoint-1'},{role:'assistant',text:'Updated thickness.'}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:messages.length}],messages,turn:null};}
    if(command==='project'){harness.calls.push([command,args]);return {...structuredClone(harness.project),revision};}
    if(command==='restore_checkpoint'){revision=args.target;return original(command,args);}
    if(command==='agent_chat'&&args.action==='rewind:0'){harness.calls.push([command,args]);messages=[];return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:0}],messages,turn:null};}
    return original(command,args);
  };
  await act(async()=>harness.agent.onmessage({kind:'refresh'}));await flush();
  const restoreButton=[...document.querySelectorAll('.chat-message.user .message-revert')].find(button=>button.textContent.includes('Restore'));
  assert.ok(restoreButton,'Restore button is rendered for message with checkpoint_revision');
  await click(restoreButton);await flush();
  let dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open,'Confirmation dialog opens on Restore click');
  assert.equal(harness.calls.some(([name])=>name==='restore_checkpoint'),false,'Does not revert before confirmation');
  await click([...dialog.querySelectorAll('footer button')].find(button=>button.textContent==='Cancel'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null,'Cancel closes the confirmation dialog');
  assert.equal(harness.calls.some(([name])=>name==='restore_checkpoint'),false,'Cancel does not call restore_checkpoint');
  await click(restoreButton);await flush();
  dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open);
  await click(dialog.querySelector('footer .primary-button'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null,'Confirm closes the confirmation dialog');
  const call=harness.calls.find(([name])=>name==='restore_checkpoint');
  assert.ok(call,'Confirm invokes restore_checkpoint');
  assert.equal(call[1].target,'checkpoint-1');
  const rewind=harness.calls.find(([name,args])=>name==='agent_chat'&&args.action==='rewind:0');
  assert.ok(rewind,'Confirm rewinds chat history to before the restored message');
  assert.equal(document.querySelectorAll('.chat-message').length,0,'Rewound messages are removed from the chat');
  assert.ok(harness.viewer.some(([name])=>name==='redraw'),'Confirm retriggers canvas redraw');
});

test('restore confirmation dialog opens in hosted chrome even when the chrome session is not active',async()=>{
  const original=harness.invoke.bind(harness);
  let revision='r2';
  let messages=[{role:'user',text:'Make the bracket thicker',checkpoint_revision:'checkpoint-2'},{role:'assistant',text:'Updated thickness.'}];
  harness.invoke=async(command,args)=>{
    if(command==='agent_conversation'){harness.calls.push([command,args]);return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:messages.length}],messages,turn:null};}
    if(command==='project'){harness.calls.push([command,args]);return {...structuredClone(harness.project),revision};}
    if(command==='restore_checkpoint'){revision=args.target;return original(command,args);}
    if(command==='agent_chat'&&args.action==='rewind:0'){harness.calls.push([command,args]);messages=[];return {active_chat_id:'restore-chat',chats:[{id:'restore-chat',title:'Bracket',message_count:0}],messages,turn:null};}
    return original(command,args);
  };
  const slot=()=>document.createElement('div');
  const assistantHost=slot();
  document.body.append(assistantHost);
  const host={
    workspaceId:'workspace-1',onOpenModel:()=>{},modelViews:()=>[],ensureModelView:()=>{},
    active:false,chrome:true,visible:false,projectWorkspace:'workspace-1',focusWorkspace:'workspace-1',
    onSelection:()=>{},changes:slot(),openChanges:()=>{},closeChanges:()=>{},
    header:slot(),rail:slot(),notices:slot(),
    tools:{model:slot(),move:slot(),simulate:slot(),test:slot(),image:slot(),assistant:assistantHost},
    visibleTools:['assistant'],showTool:()=>{},onOpen:()=>{},onOpenWorkspace:()=>{},onProject:()=>{},
    connectMenu:async()=>{},connectView:async()=>{},
  };
  await act(async()=>root.unmount());
  root=createRoot(document.getElementById('root'));
  await act(async()=>{root.render(React.createElement(App,{host}));});await flush();
  const restoreButton=[...assistantHost.querySelectorAll('.chat-message.user .message-revert')].find(button=>button.textContent.includes('Restore'));
  assert.ok(restoreButton);
  await click(restoreButton);await flush();
  const dialog=document.querySelector('.confirm-dialog');
  assert.ok(dialog&&dialog.open,'Confirmation dialog opens when host.chrome is true and host.active is false');
  await click(dialog.querySelector('footer .primary-button'));await flush();
  assert.equal(document.querySelector('.confirm-dialog'),null);
  const call=harness.calls.find(([name])=>name==='restore_checkpoint');
  assert.ok(call,'Confirm invokes restore_checkpoint from hosted chrome');
  assert.equal(call[1].target,'checkpoint-2');
  const rewind=harness.calls.find(([name,args])=>name==='agent_chat'&&args.action==='rewind:0');
  assert.ok(rewind,'Confirm rewinds chat history from hosted chrome');
  assistantHost.remove();
});

test('a restored model tab whose view lost its model entry reopens that model',async()=>{
  const original=harness.invoke.bind(harness),views=new Map();
  let opened=0;
  const files=[{path:'cad/widgets.py',description:'Widgets',diagnostic:null,builders:[{id:'wheel',label:'wheel()',kind:'geometry_candidate',available:true,reason:'',line:1}]}];
  harness.invoke=async(command,args)=>{
    if(command==='project_source_index')return {files};
    if(command==='workspaces')return [{workspace_id:'workspace-1',name:'Rail assembly',running:0},...[...views.values()].map(project=>({workspace_id:project.workspace_id,name:project.name,running:0,model_parent:'workspace-1'}))];
    if(command==='open_project_model'){
      harness.calls.push([command,args]);
      const project=fixture();project.workspace_id=`view-wheel-${++opened}`;project.revision='wheel-r'+opened;project.saved_revision='r1';project.model_parent='workspace-1';project.model_source_dirty=false;
      project.model_entry={entry:args.entry,builder:args.builder};
      project.motion={...project.motion,workspace_id:project.workspace_id,revision:project.revision};
      project.activity=[{id:'build-'+opened,state:'succeeded',diagnostics:{}}];
      views.set(project.workspace_id,project);
      return {project:structuredClone(project),job:project.activity[0]};
    }
    if(command==='project'&&views.has(args.workspace))return structuredClone(views.get(args.workspace));
    return original(command,args);
  };
  await mountWorkbench();await flush(20);
  await expandModelFolders('cad');
  await click([...document.querySelectorAll('#panel-model .library-part-link')].find(button=>button.querySelector('.library-model-name')?.textContent==='Wheel'));
  await flush(25);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,1);
  // An older external reload rebuilt this view from the project's own entry.
  views.get('view-wheel-1').model_entry=null;
  await flush(300);
  await mountWorkbench();await flush(40);
  const reopened=harness.calls.filter(([name])=>name==='open_project_model');
  assert.equal(reopened.length,2,'the broken view is reopened once');
  assert.equal(reopened[1][1].builder,'wheel');
  assert.equal(reopened[1][1].cachedView,'view-wheel-1');
  assert.deepEqual(canvasTabs().map(tab=>tab.textContent),['Rail assembly','Wheel']);
  await flush(40);
  assert.equal(harness.calls.filter(([name])=>name==='open_project_model').length,2,'a repaired view is not reopened again');
  await flush(300);
  const saved=JSON.parse(localStorage.getItem('cadpad.dock-layout.v2'));
  assert.equal(saved.documents.find(doc=>doc.modelEntry?.builder==='wheel').workspace,'view-wheel-2');
  harness.invoke=original;
});
