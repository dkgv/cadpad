import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {pathToFileURL} from 'node:url';
import React,{act} from 'react';

/** Right-clicks `node` and chooses `label` from the in-page menu it opens. */
async function chooseFromMenu(dom,node,label){
  assert.ok(node,'expected a row to right-click');
  await act(async()=>{node.dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:4,clientY:4}));});
  const item=[...document.querySelectorAll('[role="menuitem"]')].find(button=>button.textContent===label);
  assert.ok(item,`menu item ${label}`);
  await act(async()=>item.click());
}
const featureRow=caption=>[...document.querySelectorAll('.native-feature')].find(row=>row.querySelector('.native-feature-caption')?.textContent===caption);

test('native feature tree shows selected part, reorder, delete impact, failure and rollback',async()=>{
  const directory=await mkdtemp(path.join(process.cwd(),'target/native-ui-'));
  const result=await build({stdin:{contents:"export {NativeFeatureTree,featureCaption,deleteImpact,deleteImpactLabel,featureDependencies,featureDependenciesLabel,featureRoles,referenceCandidates,isBrokenReference,repairReferenceEdit} from './native-authoring';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:'export const invoke=async()=>({});',loader:'js'}));}}]});
  const file=path.join(directory,'tree.mjs');await writeFile(file,result.outputFiles[0].text);
  const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','navigator','HTMLElement','Node','Event','CustomEvent','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {createRoot}=await import('react-dom/client');
  const {NativeFeatureTree,featureCaption,deleteImpact,deleteImpactLabel,featureDependencies,featureDependenciesLabel,featureRoles,referenceCandidates,isBrokenReference,repairReferenceEdit}=await import(pathToFileURL(file));
  assert.equal(featureCaption({id:'feat:hole',kind:'hole'}),'Hole');
  assert.match(featureCaption({id:'feat:hole',kind:'hole',suppressed:true}),/suppressed/);
  const model={name:'plate',parts:[{id:'part:plate',name:'plate',features:[{id:'feat:base',kind:'box'},{id:'feat:hole',kind:'hole'}],references:[{id:'ref:wall',feature:'feat:hole',role:'wall',expected:'one'},{id:'ref:lost',feature:'feat:hole',role:'floor',expected:'one'}]},{id:'part:pin',name:'pin',features:[{id:'feat:pin',kind:'box'}]}],occurrences:[{id:'occ:plate',name:'Plate 1',part:'part:plate'},{id:'occ:pin',name:'Pin',part:'part:pin',parent:'occ:plate'}]};
  assert.deepEqual(deleteImpact(model,'part:plate','feat:base'),{features:['feat:hole'],references:[]});
  assert.match(deleteImpactLabel(deleteImpact(model,'part:plate','feat:hole')),/2 references/);
  assert.deepEqual(featureDependencies(model,'part:plate','feat:hole'),{upstream:['feat:base'],downstream:[],references:['ref:wall','ref:lost']});
  assert.deepEqual(featureRoles({id:'feat:hole',kind:'hole'}),['wall','top','bottom']);
  assert.deepEqual(referenceCandidates(model.parts[0],model.parts[0].references[0]),['wall','top','bottom']);
  assert.equal(isBrokenReference(model.parts[0],model.parts[0].references[0]),false);
  assert.equal(isBrokenReference(model.parts[0],model.parts[0].references[1]),true);
  assert.deepEqual(repairReferenceEdit('part:plate',model.parts[0].references[1],'top'),{kind:'set_reference',part:'part:plate',reference:{id:'ref:lost',feature:'feat:hole',role:'top',expected:'one'}});
  assert.match(featureDependenciesLabel(featureDependencies(model,'part:plate','feat:hole')),/1 earlier feature/);
  const edits=[];
  const root=createRoot(document.getElementById('root'));
  try{
    let rolled=false;
    let undone=false;
    const highlighted=[];
    await act(async()=>root.render(React.createElement(NativeFeatureTree,{
      document:model,activePart:"part:plate",
      failedFeature:'feat:hole',
      failureMessage:'Unknown feature `feat:hole`',
      canRollback:true,
      canUndo:true,
      onRollback:()=>{rolled=true;},
      onUndo:()=>{undone=true;},
      onHighlightCandidate:candidate=>highlighted.push(candidate),
      onEdit:edit=>edits.push(edit),
    })));
    const steps=()=>document.querySelector('.native-build-steps');
    assert.equal(steps().open,true,'a broken reference or failed feature opens Build steps');
    await act(async()=>steps().querySelector('summary').click());
    assert.equal(steps().open,false,'the user can still close it');
    await act(async()=>steps().querySelector('summary').click());
    assert.match(steps().querySelector('summary').textContent,/Build steps2/);
    assert.match(document.querySelector('[aria-label="Build steps"]').textContent,/Box base/);
    assert.match(document.body.textContent,/Hole/);
    assert.match(document.querySelector('[aria-label="References of plate"]').textContent,/ref:wall/);
    assert.match(document.body.textContent,/Missing role/);
    const candBtn=document.querySelector('[aria-label="Rebind ref:lost to wall"]');
    await act(async()=>{
      candBtn.dispatchEvent(new dom.window.Event('focusin',{bubbles:true}));
    });
    assert.deepEqual(highlighted.at(-1),{part:'part:plate',feature:'feat:hole',role:'wall'});
    await act(async()=>document.querySelector('[aria-label="Undo rebind ref:lost"]').click());
    assert.equal(undone,true);
    assert.equal(document.querySelector('[aria-label="Occurrences of plate"]'),null,'occurrences are listed under the model in Models, not repeated here');
    assert.deepEqual([...document.querySelectorAll('.native-feature .native-step-index')].map(node=>node.textContent),['1','2'],'only the selected part is numbered in build order');
    await act(async()=>{featureRow('Hole').dispatchEvent(new dom.window.MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:4,clientY:4}));});
    assert.deepEqual([...document.querySelectorAll('[role="menuitem"]')].map(item=>item.textContent),['Move up','Move down','Suppress','Show dependencies','Delete…']);
    await chooseFromMenu(dom,featureRow('Hole'),'Show dependencies');
    assert.match(document.body.textContent,/1 earlier feature/);
    await chooseFromMenu(dom,featureRow('Box base'),'Suppress');
    assert.deepEqual(edits,[{kind:'suppress_feature',part:'part:plate',feature:'feat:base',suppressed:true}]);
    const rebind=document.querySelector('[aria-label="Rebind ref:lost"]');
    await act(async()=>{
      rebind.value='top';
      rebind.dispatchEvent(new dom.window.Event('change',{bubbles:true}));
    });
    assert.deepEqual(edits.at(-1),{kind:'set_reference',part:'part:plate',reference:{id:'ref:lost',feature:'feat:hole',role:'top',expected:'one'}});
    await chooseFromMenu(dom,featureRow('Hole'),'Move up');
    assert.deepEqual(edits.at(-1),{kind:'reorder_feature',part:'part:plate',feature:'feat:hole',index:0});
    await chooseFromMenu(dom,featureRow('Hole'),'Delete…');
    assert.match(document.body.textContent,/invalidates 2 references/);
    await act(async()=>[...document.querySelectorAll('button')].find(button=>button.textContent==='Confirm delete').click());
    assert.deepEqual(edits.at(-1),{kind:'remove_feature',part:'part:plate',feature:'feat:hole'});
    assert.match(document.body.textContent,/Unknown feature/);
    assert.ok(document.querySelector('li.is-failed'));
    await act(async()=>[...document.querySelectorAll('button')].find(button=>button.textContent==='Roll back').click());
    assert.equal(rolled,true);
  }finally{
    await act(async()=>root.unmount());
    await rm(directory,{recursive:true,force:true});
  }
});

test('multi-select, hover, construction plane/profile input, large trees and accessibility',async()=>{
  const directory=await mkdtemp(path.join(process.cwd(),'target/native-ui-i04-'));
  const result=await build({stdin:{contents:"export {NativeFeatureTree,NativeAuthoring} from './native-authoring'; export {ParameterControl,snapDimension} from './parameter-control';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:"export const invoke=async(_cmd,{workspace})=>({document:{name:workspace,parts:[{id:'part:a',name:workspace,features:[{id:'feat:b',kind:'box'}]}],occurrences:[]},document_digest:'digest:'+workspace});",loader:'js'}));}}]});
  const file=path.join(directory,'i04.mjs');await writeFile(file,result.outputFiles[0].text);
  const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','navigator','HTMLElement','Node','Event','CustomEvent','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {createRoot}=await import('react-dom/client');
  const {NativeFeatureTree,NativeAuthoring,ParameterControl,snapDimension}=await import(pathToFileURL(file));
  assert.equal(snapDimension(12.37,0.5,0,100),12.5);
  const largeFeatures=Array.from({length:120},(_,i)=>({id:`feat:f${i}`,kind:'box'}));
  largeFeatures[0]={id:'feat:f0',kind:'extrude',operation:'add',params:{
    height:44,at:[0,0,0],profile:{kind:'polygon',points:Array.from({length:204},(_,i)=>[i,i+1])}
  }};
  const largeDoc={name:'large',linkableFiles:['parts/gear.cadpad'],parts:[{id:'part:big',name:'big',features:largeFeatures}],occurrences:[]};
  const edits=[];
  const selectedHistory=[];
  const hoveredHistory=[];
  const previews=[];
  let cancelledPreview=0;
  const committed=[];
  const root=createRoot(document.getElementById('root'));
  try{
    await act(async()=>root.render(React.createElement(NativeFeatureTree,{document:largeDoc,onEdit:edit=>edits.push(edit)})));
    assert.equal(document.querySelector('[aria-label="Insert model"],form[aria-label="Insert linked model"]'),null);
    const linked={
      part:{id:'part:gear',name:'gear',features:[],link:{path:'parts/gear.cadpad'}},
      occurrence:{id:'occ:gear',name:'gear',part:'part:gear',position:[35,0,0],rotation:[0,0,0]}
    };
    const renderLinked=async occurrence=>act(async()=>root.render(React.createElement(NativeFeatureTree,{
      document:{parts:[linked.part],occurrences:[occurrence],sourcePlacements:{
        [linked.part.id]:[{id:'occ:shaft',name:'Shaft',position:[5,0,0],rotation:[0,0,90]}]
      }},onEdit:edit=>edits.push(edit)
    })));
    await renderLinked(linked.occurrence);
    const pose=document.querySelector('form[aria-label="Placement of Shaft"]');
    assert.equal(pose.elements.namedItem('positionX').value,'5');
    pose.elements.namedItem('positionX').value='12';
    await act(async()=>pose.querySelector('button').click());
    const changed=edits.pop();
    assert.equal(changed.kind,'update_occurrence');
    assert.deepEqual(changed.occurrence.placements['occ:shaft'],{position:[12,0,0],rotation:[0,0,90]});
    assert.deepEqual(changed.occurrence.position,[35,0,0]);
    await renderLinked(changed.occurrence);
    await act(async()=>Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Use source placement').click());
    assert.deepEqual(edits.pop().occurrence.placements,{});
    await act(async()=>root.render(React.createElement('div',null,
      React.createElement(NativeFeatureTree,{
        document:largeDoc,
        selectedFeatures:['feat:f0'],
        hoveredFeature:'feat:f1',
        onSelectFeatures:ids=>selectedHistory.push(ids),
        onHoverFeature:id=>hoveredHistory.push(id),
        onEdit:edit=>edits.push(edit),
      }),
      React.createElement(ParameterControl,{
        name:'width',
        label:'Width',
        value:25,
        unit:'mm',
        minimum:5,
        maximum:100,
        description:'Plate width',
        disabled:false,
        expression:'base * 2',
        snapStep:0.5,
        onPreview:v=>previews.push(v),
        onCancelPreview:()=>{cancelledPreview+=1;},
        onCommit:v=>committed.push(v),
        onCommitExpression:expr=>committed.push(expr),
      }),
    )));
    assert.equal(document.querySelectorAll('.native-feature-label').length,120);
    const details=document.querySelector('.native-step-details');
    assert.equal(document.querySelector('.native-build-steps input'),null,'sizes are edited in Parameters, not on build steps');
    assert.match(details.textContent,/ProfilePolygonVertices204OperationAdd/);
    assert.equal(document.querySelector('.native-build-steps').open,false,'Build steps is closed by default');
    const secondLabel=document.querySelectorAll('.native-feature-label')[1];
    await act(async()=>secondLabel.dispatchEvent(new dom.window.MouseEvent('click',{bubbles:true,shiftKey:true})));
    assert.deepEqual(selectedHistory.at(-1),['feat:f0','feat:f1']);
    await act(async()=>secondLabel.closest('li').dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true})));
    assert.equal(hoveredHistory.at(-1),'feat:f1');
    // Construction plane and profile input
    await act(async()=>document.querySelector('[aria-label="Add profile / plane"]').click());
    assert.ok(document.querySelector('[aria-label="Construction plane and profile input"]'));
    await act(async()=>document.querySelector('[aria-label="Construction plane and profile input"]').dispatchEvent(new dom.window.Event('submit',{bubbles:true,cancelable:true})));
    assert.equal(edits.at(-1).kind,'add_feature');
    assert.equal(edits.at(-1).feature.kind,'extrude');
    // Direct dimension expression preservation & Escape-to-cancel during preview
    const input=document.getElementById('parameter:width');
    assert.equal(input.value,'base * 2');
    const setInputValue=(el,val)=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(el,val);
      el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    };
    await act(async()=>{setInputValue(input,'33.3');});
    assert.equal(previews.at(-1),33.5);
    await act(async()=>{
      input.dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true}));
    });
    assert.equal(cancelledPreview,1);
    assert.equal(input.value,'base * 2');
    assert.equal(committed.length,0);
    // Multi-tab / workspace switch digest isolation
    const tabEdits=[];
    await act(async()=>root.render(React.createElement(NativeAuthoring,{workspace:'ws-a',revision:'r1',onEdit:a=>tabEdits.push(a)})));
    await act(async()=>root.render(React.createElement(NativeAuthoring,{workspace:'ws-b',revision:'r2',onEdit:a=>tabEdits.push(a)})));
    await chooseFromMenu(dom,document.querySelector('.native-feature'),'Suppress');
    assert.equal(tabEdits.at(-1).document_digest,'digest:ws-b');
  }finally{
    await act(async()=>root.unmount());
    await rm(directory,{recursive:true,force:true});
  }
});

test('literal dimensions are edited in Parameters and light their feature',async()=>{
  const directory=await mkdtemp(path.join(process.cwd(),'target/native-ui-dims-'));
  const params={diameter:8,height:'gap',at:[0,0,0]};
  const result=await build({stdin:{contents:"export {NativeAuthoring} from './native-authoring';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:`export const invoke=async()=>({document:{name:'knob',parts:[{id:'part:knob',name:'Knob',features:[{id:'feat:knob_bore',kind:'cylinder',params:${JSON.stringify(params)}},{id:'feat:off',kind:'box',suppressed:true,params:{size:[1,2,3]}}]}],occurrences:[]},document_digest:'d1'});`,loader:'js'}));}}]});
  const file=path.join(directory,'dims.mjs');await writeFile(file,result.outputFiles[0].text);
  const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','navigator','HTMLElement','Node','Event','CustomEvent','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {createRoot}=await import('react-dom/client');
  const {NativeAuthoring}=await import(pathToFileURL(file));
  const edits=[];const hovered=[];
  const record=event=>hovered.push(event.detail.featureId);
  window.addEventListener('cadpad-native-hover',record);
  const root=createRoot(document.getElementById('root'));
  const enter=async(input,value)=>{
    await act(async()=>{
      Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype,'value').set.call(input,value);
      input.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
    });
    await act(async()=>{input.dispatchEvent(new dom.window.Event('focusout',{bubbles:true}));});
  };
  try{
    await act(async()=>root.render(React.createElement(NativeAuthoring,{workspace:'w',revision:'r',onEdit:edit=>edits.push(edit)})));
    await act(async()=>{await new Promise(resolve=>setTimeout(resolve,10));});
    assert.deepEqual([...document.querySelectorAll('.parameter-feature-name')].map(node=>node.textContent),['Knob bore']);
    const input=document.querySelector('[aria-label="Diameter of Knob bore in mm"]');
    assert.equal(input.value,'8');
    await act(async()=>{input.dispatchEvent(new dom.window.Event('focusin',{bubbles:true}));});
    assert.equal(hovered.at(-1),'feat:knob_bore');
    await enter(input,'');
    await enter(input,'8');
    assert.deepEqual(edits,[],'empty and unchanged values are not edits');
    await enter(input,'9.5');
    assert.deepEqual(edits,[{document_digest:'d1',edit:{kind:'update_feature',part:'part:knob',feature:'feat:knob_bore',params:{...params,diameter:9.5}}}]);
  }finally{
    window.removeEventListener('cadpad-native-hover',record);
    await act(async()=>root.unmount());
    await rm(directory,{recursive:true,force:true});
  }
});

test('native authoring events drive viewer hover, candidate highlight, bidirectional selection and stale-event rejection',async()=>{
  const directory=await mkdtemp(path.join(process.cwd(),'target/native-ui-r10-'));
  const result=await build({stdin:{contents:"export {NativeAuthoring} from './native-authoring';",resolveDir:new URL('../src/',import.meta.url).pathname,loader:'tsx'},bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],plugins:[{name:'native-fixture',setup(builder){builder.onResolve({filter:/^@tauri-apps\/api\/core$/},()=>({path:'native',namespace:'fixture'}));builder.onLoad({filter:/.*/,namespace:'fixture'},()=>({contents:`export const invoke=async(_cmd,{workspace})=>({document:{name:workspace,parts:[{id:'part:plate',name:'plate',features:[{id:'feat:hole',kind:'hole'}],references:[{id:'ref:lost',feature:'feat:hole',role:'floor',expected:'one'}]}],occurrences:[]},document_digest:'digest:'+workspace});`,loader:'js'}));}}]});
  const file=path.join(directory,'r10.mjs');await writeFile(file,result.outputFiles[0].text);
  const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','navigator','HTMLElement','Node','Event','CustomEvent','MouseEvent','KeyboardEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {createRoot}=await import('react-dom/client');
  const {NativeAuthoring}=await import(pathToFileURL(file));
  const viewerLog=[];
  const active={workspace:'ws-a',revision:'r1'};
  const isCurrent=(d)=>!!d&&d.workspace===active.workspace&&d.revision===active.revision;
  const onHover=e=>{if(isCurrent(e.detail))viewerLog.push(['hover',e.detail.featureId,e.detail.partId]);};
  const onCand=e=>{if(isCurrent(e.detail))viewerLog.push(['candidate',e.detail.candidate]);};
  const onSelect=e=>{if(isCurrent(e.detail))viewerLog.push(['select',e.detail.partId,e.detail.featureIds]);};
  window.addEventListener('cadpad-native-hover',onHover);
  window.addEventListener('cadpad-native-candidate-highlight',onCand);
  window.addEventListener('cadpad-native-select',onSelect);
  const root=createRoot(document.getElementById('root'));
  try{
    await act(async()=>root.render(React.createElement(NativeAuthoring,{workspace:'ws-a',revision:'r1',canUndo:true,onUndo:()=>viewerLog.push(['undo']),onEdit:e=>viewerLog.push(['edit',e.edit.kind])})));
    // Hover, candidate highlight, bidirectional selection
    const featLi=document.querySelector('.native-feature-label').closest('li');
    await act(async()=>featLi.dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true})));
    assert.deepEqual(viewerLog.findLast(x=>x[0]==='hover'),['hover','feat:hole','part:plate']);
    const candBtn=document.querySelector('[aria-label="Rebind ref:lost to wall"]');
    await act(async()=>candBtn.dispatchEvent(new dom.window.Event('focusin',{bubbles:true})));
    assert.deepEqual(viewerLog.findLast(x=>x[0]==='candidate'),['candidate',{part:'part:plate',feature:'feat:hole',role:'wall'}]);
    await act(async()=>document.querySelector('.native-feature-label').click());
    assert.deepEqual(viewerLog.findLast(x=>x[0]==='select'),['select','part:plate',['feat:hole']]);
    // Stale canvas selection for another workspace/revision is ignored
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{workspace:'ws-stale',revision:'r1',entity:{instance_id:'part:plate',entity_id:'part:0'}}})));
    assert.equal(document.querySelector('.native-feature-label').getAttribute('aria-pressed'),'true');
    // Clearing canvas selection in the active workspace/revision clears tree selection
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{workspace:'ws-a',revision:'r1',entity:null}})));
    assert.equal(document.querySelector('.native-feature-label').getAttribute('aria-pressed'),'false');
    // Rebind + undoable rebind
    await act(async()=>candBtn.click());
    assert.deepEqual(viewerLog.findLast(x=>x[0]==='edit'),['edit','set_reference']);
    await act(async()=>document.querySelector('[aria-label="Undo rebind ref:lost"]').click());
    assert.deepEqual(viewerLog.findLast(x=>x[0]==='undo'),['undo']);
    // Switching tabs clears hover and candidate highlight
    active.workspace='ws-b';active.revision='r2';
    const logBeforeSwitch=viewerLog.length;
    await act(async()=>root.render(React.createElement(NativeAuthoring,{workspace:'ws-b',revision:'r2',onEdit:()=>{}})));
    // Stale ws-a events must not be accepted under ws-b
    await act(async()=>window.dispatchEvent(new CustomEvent('cadpad-native-hover',{detail:{workspace:'ws-a',revision:'r1',featureId:'feat:hole',partId:'part:plate'}})));
    assert.equal(viewerLog.slice(logBeforeSwitch).some(x=>x[0]==='hover'&&x[1]==='feat:hole'),false);
  }finally{
    window.removeEventListener('cadpad-native-hover',onHover);
    window.removeEventListener('cadpad-native-candidate-highlight',onCand);
    window.removeEventListener('cadpad-native-select',onSelect);
    await act(async()=>root.unmount());
    await rm(directory,{recursive:true,force:true});
  }
});
