// CPU DOM tests for the `@` chip composer and its token helpers; no browser or native app.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

async function load(entry){
 await mkdir(path.join(process.cwd(),'target'),{recursive:true});
 const directory=await mkdtemp(path.join(process.cwd(),'target/composer-unit-'));
 const result=await build({entryPoints:[fileURLToPath(new URL(entry,import.meta.url))],bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom']});
 const file=path.join(directory,'module.mjs');await writeFile(file,result.outputFiles[0].text);
 return {module:await import(pathToFileURL(file)),cleanup:()=>rm(directory,{recursive:true,force:true})};
}

test('face tokens carry a letter, survive round trips and relabel together',async()=>{
 const {module:{parseTokens,serializeTokens,mentionedModels,faceToken,faceLetters,relabelFaces},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  const text=`${faceToken({label:'rail',letter:'C'})} stays clear of ${faceToken({label:'carriage [left]',letter:'A'})} on @[Rig](rig.py#rig)`;
  const segments=parseTokens(text);
  assert.deepEqual(segments.map(item=>item.kind),['face','text','face','text','token']);
  assert.deepEqual({...segments[2],raw:undefined},{kind:'face',geometry:'face',label:'carriage left',letter:'A',raw:undefined});
  assert.equal(serializeTokens(segments),text);
  // Faces are not models.
  assert.deepEqual(mentionedModels(text),[{entry:'rig.py',builder:'rig'}]);
  assert.deepEqual(faceLetters(text),['C','A']);
  // Renaming swaps letters at once, never chaining one rename into the next.
  assert.deepEqual(faceLetters(relabelFaces(text,new Map([['C','A'],['A','B']]))),['A','B']);
  for(const plain of ['@[x](face:a)','@[x](face:)','@[x](face:A1)'])assert.deepEqual(parseTokens(plain),[{kind:'text',text:plain}]);
 }finally{await cleanup();}
});
test('face chip labels name the model file the face was picked on',async()=>{
 const {module:{faceLabel,faceToken,parseTokens},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  assert.equal(faceLabel(undefined,'rail'),'rail');
  assert.equal(faceLabel({entry:'parts/frame/v5/frame.py',builder:'frame'},'model'),'frame.py / model');
  assert.equal(faceLabel({entry:'parts/slab.stl',builder:'$file'},'slab.stl'),'slab.stl');
  // The slash survives the token round trip, so a reopened draft shows the same chip.
  assert.equal(parseTokens(faceToken({label:'frame.py / model',letter:'A'}))[0].label,'frame.py / model');
 }finally{await cleanup();}
});
test('a face token keeps the part it was picked on, so a reopened draft can preview it',async()=>{
 const {module:{faceToken,parseTokens,serializeTokens,relabelFaces},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  const target={entry:'parts/a (v2)/slab.stl',builder:'$file',part:'slab.stl'};
  const token=faceToken({label:'slab.stl',letter:'A',target});
  assert.equal(token,'@[slab.stl](face:A@parts/a %28v2%29/slab.stl#$file/slab.stl)');
  const [face]=parseTokens(`end ${token}.`).filter(segment=>segment.kind==='face');
  assert.deepEqual({letter:face.letter,label:face.label,target:face.target},{letter:'A',label:'slab.stl',target});
  assert.equal(serializeTokens(parseTokens(token)),token);
  // Renaming the letter keeps the part.
  assert.equal(relabelFaces(token,new Map([['A','B']])),token.replace('face:A','face:B'));
  // Older text without a part still reads; a part that doesn't parse leaves plain text.
  assert.equal(parseTokens('@[model](face:A)')[0].target,undefined);
  assert.equal(parseTokens('@[model](face:A@nohash)')[0].kind,'text');
 }finally{await cleanup();}
});
test('a face token carries the engine face id, escaped, and older tokens still read',async()=>{
 const {module:{faceToken,parseTokens,serializeTokens,withFaceIds,relabelFaces},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  const target={entry:'frame.py',builder:'slab',part:'model'};
  const token=faceToken({label:'frame',letter:'A',faceId:'plane_3',target});
  assert.equal(token,'@[frame](face:A=plane_3@frame.py#slab/model)');
  const [face]=parseTokens(token);
  assert.deepEqual({letter:face.letter,faceId:face.faceId,target:face.target},{letter:'A',faceId:'plane_3',target});
  assert.equal(serializeTokens(parseTokens(token)),token);
  const fingerprint='a'.repeat(64);
  const pinned=withFaceIds(token,new Map([['A','plane_3']]),new Map([['A',fingerprint]]));
  assert.equal(parseTokens(pinned)[0].pickedFingerprint,fingerprint);
  assert.equal(serializeTokens(parseTokens(pinned)),pinned);
  const odd=faceToken({label:'x',letter:'B',faceId:'a@b=(c)%',target});
  assert.equal(odd,'@[x](face:B=a%40b%3D%28c%29%25@frame.py#slab/model)');
  assert.equal(parseTokens(odd)[0].faceId,'a@b=(c)%');
  assert.equal(relabelFaces(token,new Map([['A','C']])),token.replace('face:A','face:C'));
  assert.equal(parseTokens('@[m](face:A@frame.py#slab)')[0].faceId,undefined);
  assert.equal(parseTokens('@[m](face:A)')[0].faceId,undefined);
  const object=faceToken({label:'grip_head.stl',letter:'A',geometry:'object',target:{entry:'grip_head.stl',builder:'$file',part:'grip_head.stl'}});
  assert.equal(object,'@[grip_head.stl](object:A@grip_head.stl#$file/grip_head.stl)');
  assert.equal(parseTokens(object)[0].geometry,'object');
  assert.equal(serializeTokens(parseTokens(object)),object);
  const edge=faceToken({label:'lip',letter:'B',geometry:'edge',target});
  assert.equal(edge,'@[lip](edge:B@frame.py#slab/model)');
  assert.equal(parseTokens(edge)[0].geometry,'edge');
  const old='@[m](face:A@frame.py#slab) and @[n](face:B)';
  assert.equal(withFaceIds(old,new Map([['A','plane_1']])),'@[m](face:A=plane_1@frame.py#slab) and @[n](face:B)');
 }finally{await cleanup();}
});
test('a reopened draft finds each face chip its model and part from the label',async()=>{
 const {module:{faceLabel,faceTargetOf},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  const frame={entry:'parts/frame/v5/frame.py',builder:'frame'},slab={entry:'parts/slab.stl',builder:'$file'};
  const models=[frame,slab];
  assert.deepEqual(faceTargetOf(faceLabel(frame,'model'),models),{model:frame,part:'model'});
  assert.deepEqual(faceTargetOf(faceLabel(slab,'slab.stl'),models),{model:slab,part:'slab.stl'});
  // A part name alone, or a file two models share, names no model for sure.
  assert.equal(faceTargetOf('rail',models),undefined);
  assert.equal(faceTargetOf('frame.py / model',[frame,{entry:'parts/frame/v4/frame.py',builder:'frame'}]),undefined);
 }finally{await cleanup();}
});
test('token helpers parse, serialize and list mentions',async()=>{
 const {module:{parseTokens,serializeTokens,mentionedModels,tokenFor},cleanup}=await load('../src/requirement-tokens.ts');
 try{
  const text='Move @[Door](cabinet.py#cabinet) and @[Hinge](cabinet.py#cabinet/hinge) with @[Door](cabinet.py#cabinet) shut';
  const segments=parseTokens(text);
  assert.deepEqual(segments.map(item=>item.kind),['text','token','text','token','text','token','text']);
  assert.deepEqual({...segments[3],raw:undefined},{kind:'token',label:'Hinge',entry:'cabinet.py',builder:'cabinet',part:'hinge',raw:undefined});
  assert.equal(serializeTokens(segments),text);
  // Distinct models in order; a part counts as its model.
  assert.deepEqual(mentionedModels(text),[{entry:'cabinet.py',builder:'cabinet'}]);
  assert.deepEqual(mentionedModels('@[A](a.py#a) then @[B](dir/b.py#b)'),[{entry:'a.py',builder:'a'},{entry:'dir/b.py',builder:'b'}]);
  // Renaming the label changes only the display text.
  assert.equal(serializeTokens(segments.map(item=>item.kind==='token'?{...item,label:'Renamed'}:item)).includes('@[Renamed](cabinet.py#cabinet)'),true);
  // Awkward paths round-trip.
  const odd={label:'A [x]',entry:'we(ird) 100%/m.py',builder:'b#1'};
  const parsed=parseTokens(tokenFor(odd));
  assert.equal(parsed.length,1);assert.equal(parsed[0].entry,odd.entry);assert.equal(parsed[0].builder,odd.builder);assert.equal(parsed[0].label,'A x');
  // Malformed tokens stay plain text; plain strings are unchanged.
  for(const plain of ['no tokens here','@[x](nohash)','@[x]() and @name','@[x](#b)','email me@[a]'])assert.deepEqual(mentionedModels(plain),[]);
  assert.deepEqual(parseTokens('@[x](nohash)'),[{kind:'text',text:'@[x](nohash)'}]);
  assert.deepEqual(parseTokens(''),[]);
 }finally{await cleanup();}
});

test('composer: re-picking a face replaces its chip in the same clause',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const handle={current:null},model={entry:'frame.py',builder:'slab'};
 let value='The screw sits between @[left](face:A=plane_1@frame.py#slab/model) and the right wall.';
 try{
  await act(async()=>root.render(React.createElement(RequirementComposer,{value,handle,models:[],label:'Requirement',onChange:next=>{value=next;}})));
  await act(async()=>handle.current.insertFaces([{letter:'A',part:'model',model,label:'new left'}]));
  assert.equal(value,'The screw sits between @[new left](face:A@frame.py#slab/model) and the right wall.');
 }finally{await act(async()=>root.unmount());dom.window.close();await cleanup();}
});

test('composer: picker, chips, keyboard, paste, stale chips',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=[
  {model:{entry:'cabinet.py',builder:'cabinet'},label:'Cabinet',detail:'cabinet.py'},
  {model:{entry:'door.py',builder:'door'},label:'Door',detail:'door.py'},
  {model:{entry:'drawer.py',builder:'drawer'},label:'Drawer',detail:'drawer.py'},
 ];
  const parts=[{model:models[0].model,modelLabel:'Cabinet',name:'door',detail:'cabinet.py'}];
 let value='';
 const view=(props={})=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,label:'What should the model do?',placeholder:'Describe it',...props});
 const rerender=async(props)=>act(async()=>root.render(view(props)));
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const key=async(name,init={})=>{let event;await act(async()=>{event=new window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});editor().dispatchEvent(event);});return event;};
 const options=()=>[...document.querySelectorAll('[role=option]')].map(item=>item.querySelector('span').textContent);
 const error=console.error;console.error=()=>{};
 try{
  await rerender();
  assert.ok(editor().getAttribute('aria-labelledby'));
  assert.equal(document.getElementById(editor().getAttribute('aria-labelledby')).textContent,'What should the model do?');
  assert.equal(editor().hasAttribute('data-empty'),true);
  assert.equal(document.querySelector('[role=listbox]'),null);

  // Typing @ lists every model; typing narrows by label.
  await type('Check the @');
  assert.deepEqual(options(),['Cabinet','Door','Drawer']);
  assert.equal(editor().getAttribute('aria-expanded'),'true');
  assert.equal(editor().getAttribute('aria-controls'),document.querySelector('[role=listbox]').id);
  await type('d');
  assert.deepEqual(options(),['Door','Drawer']);
  // Nothing is selected by default; only keyboard/hover picks a row.
  assert.equal(editor().getAttribute('aria-activedescendant'),null);
  assert.equal([...document.querySelectorAll('[role=option]')].some(item=>item.getAttribute('aria-selected')==='true'),false);

  // Arrows select the first row, then move (and wrap), Escape closes.
  await key('ArrowDown');
  assert.equal(document.querySelectorAll('[role=option]')[0].getAttribute('aria-selected'),'true');
  assert.equal(editor().getAttribute('aria-activedescendant'),document.querySelectorAll('[role=option]')[0].id);
  await key('ArrowDown');
  assert.equal(document.querySelectorAll('[role=option]')[1].getAttribute('aria-selected'),'true');
  await key('ArrowDown');
  assert.equal(document.querySelectorAll('[role=option]')[0].getAttribute('aria-selected'),'true');
  await key('Escape');
  assert.equal(document.querySelector('[role=listbox]'),null);

  // Enter picks the highlighted model as a chip, with a space after it.
  await type(' ');await type('@');
  assert.equal(options().length,3);
  await type('dra');
  assert.deepEqual(options(),['Drawer']);
  await key('ArrowDown');
  await key('Enter');
  assert.equal(document.querySelector('[role=listbox]'),null);
  assert.equal(document.querySelectorAll('.req-chip').length,1);
  const chip=document.querySelector('.req-chip');
  assert.equal(chip.textContent,'Drawer');assert.equal(chip.getAttribute('contenteditable'),'false');assert.equal(chip.classList.contains('unresolved'),false);
  assert.equal(value,'Check the @d @[Drawer](drawer.py#drawer) ');

  // Backspace removes the chip as one unit.
  caret(chip.nextSibling,0);
  const event=await key('Backspace');
  assert.equal(event.defaultPrevented,true);
  assert.equal(document.querySelectorAll('.req-chip').length,0);
  assert.equal(value,'Check the @d  ');

  // Tab selects, and a click selects.
  await type('@cab');
  await key('ArrowDown');
  await key('Tab');
  assert.match(value,/@\[Cabinet\]\(cabinet\.py#cabinet\) $/);
  await type('@');
  await act(async()=>{[...document.querySelectorAll('[role=option]')].find(item=>item.textContent.startsWith('Door')).click();});
  assert.match(value,/@\[Door\]\(door\.py#door\) $/);

  // A published part is suggested as a bound model/part token.
  value='';await rerender({value:'',parts});
  await type('@door');
  assert.deepEqual(options(),['Door','Cabinet / door']);
  await act(async()=>[...document.querySelectorAll('[role=option]')].find(item=>item.textContent.startsWith('Cabinet / door')).click());
  const partChip=[...document.querySelectorAll('.req-chip')].at(-1);
  assert.equal(partChip.dataset.part,'door');
  assert.equal(partChip.textContent,'Cabinet / door');
  assert.ok(value.endsWith('@[Cabinet / door](cabinet.py#cabinet/door) '));

  // Paste keeps tokens, makes chips, and flags a model that left the project.
  const before=document.querySelectorAll('.req-chip').length;
  await act(async()=>{
   const el=editor();caret(el.lastChild,el.lastChild.textContent.length);
   const paste=new window.Event('paste',{bubbles:true,cancelable:true});
   paste.clipboardData={getData:()=>'then @[Drawer](drawer.py#drawer)\nand @[Gone](gone.py#gone)'};
   el.dispatchEvent(paste);
  });
  const chips=[...document.querySelectorAll('.req-chip')];
  assert.equal(chips.length,before+2);
  const stale=chips.at(-1);
  assert.equal(stale.classList.contains('unresolved'),true);assert.match(stale.getAttribute('aria-label'),/Missing model Gone/);
  assert.match(value,/then @\[Drawer\]\(drawer\.py#drawer\)\nand @\[Gone\]\(gone\.py#gone\)$/);

  // An outside reset rebuilds the editor from the string.
  value='@[Door](door.py#door) opens';
  await rerender();
  assert.equal(editor().textContent,'Door opens');
  assert.equal(document.querySelectorAll('.req-chip').length,1);
  value='';await rerender();
  assert.equal(editor().textContent,'');assert.equal(editor().hasAttribute('data-empty'),true);

  // Chips follow the project: a renamed label is shown, a removed model turns into a warning.
  value='@[Old name](door.py#door)';await rerender();
  assert.equal(document.querySelector('.req-chip').textContent,'Door');
  await rerender({models:[models[0]]});
  assert.equal(document.querySelector('.req-chip').classList.contains('unresolved'),true);
  assert.equal(value,'@[Door](door.py#door)');
  value='@[grip_head.stl](object:A@grip_head.stl#$file/grip_head.stl)';
  await rerender({models});
  assert.equal(document.querySelector('.req-face-chip').textContent,'AObject on grip_head.stl');
  assert.equal(document.querySelector('.req-face-chip').getAttribute('aria-label'),'Object A on grip_head.stl');
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('composer: Enter prepares while Shift+Enter adds a line',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=[{model:{entry:'door.py',builder:'door'},label:'Door',detail:'door.py'}];
 let value='',submits=0;
 const view=()=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,label:'What should the model do?',onSubmit:()=>{submits++;}});
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();const node=document.createTextNode(text);el.append(node);caret(node,text.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const key=async(name,init={})=>{let event;await act(async()=>{event=new window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});editor().dispatchEvent(event);});return event;};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(view()));
  await type('Door must open');
  const enter=await key('Enter');
  assert.equal(enter.defaultPrevented,true);
  assert.equal(submits,1);
  assert.equal(value,'Door must open');
  await key('Enter',{shiftKey:true});
  assert.equal(submits,1);
  assert.equal(value,'Door must open\n');
  const pad=editor().querySelector('br[data-pad]');
  assert.ok(pad,'a spare break keeps the new line visible');
  const selection=window.getSelection();
  assert.equal(selection.anchorNode,editor());
  assert.equal(selection.anchorOffset,[...editor().childNodes].indexOf(pad));
  // Select all and delete: WebKit's leftover <br> is not a typed newline.
  await act(async()=>{editor().replaceChildren(document.createElement('br'));editor().dispatchEvent(new window.Event('input',{bubbles:true}));});
  assert.equal(value,'');
  assert.ok(editor().hasAttribute('data-empty'));
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('composer: open models list first, then best matches when filtering',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=['cabinet.py','door.py','drawer.py'].map(entry=>({model:{entry,builder:entry.slice(0,-3)},label:entry[0].toUpperCase()+entry.slice(1,-3),detail:entry}));
 let value='';
 const view=(props={})=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,openModels:[models[2].model],label:'What should the model do?',placeholder:'Describe it',...props});
 const rerender=async(props)=>act(async()=>root.render(view(props)));
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const options=()=>[...document.querySelectorAll('[role=option]')].map(item=>item.querySelector('span').textContent);
 const error=console.error;console.error=()=>{};
 try{
  await rerender();
  // With no filter, the model already open in a tab comes first.
  await type('@');
  assert.deepEqual(options(),['Drawer','Cabinet','Door']);
  // Once filtering, the earlier match wins: Drawer's "r" (index 1) beats Door's (index 3).
  await type('r');
  assert.deepEqual(options(),['Drawer','Door']);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('mention ordering prefers open tabs, then best matches',async()=>{
 const {module:{orderMentions,filterMentions,scoreMention},cleanup}=await load('../src/mention-list.tsx');
 try{
  const choices=[{key:'trailing',label:'parts/trailing.py'},{key:'rail',label:'parts/rail.py'},{key:'open',label:'zeta.py',rank:0}];
  // No query: the open tab wins even though it is unrelated.
  assert.deepEqual(orderMentions(choices,'').map(item=>item.key),['open','trailing','rail']);
  // A query: a path-segment match beats an interior substring.
  assert.deepEqual(orderMentions(filterMentions(choices,'rail'),'rail').map(item=>item.key),['rail','trailing']);
  assert.ok(scoreMention(choices[1],'rail')<scoreMention(choices[0],'rail'));
  // Exact label beats a prefix, which beats an interior match.
  const exact=[{key:'exact',label:'door'},{key:'prefix',label:'door hinge'},{key:'inside',label:'woodoor'}];
  assert.deepEqual(orderMentions(exact,'door').map(item=>item.key),['exact','prefix','inside']);
  // Underscores/hyphens act as word breaks and words may be out of order.
  assert.deepEqual(filterMentions([{key:'frame',label:'v1_frame_name'}],'frame v1').map(item=>item.key),['frame']);
  assert.deepEqual(filterMentions([{key:'frame',label:'v1-frame-name'}],'name v1').map(item=>item.key),['frame']);
  // A space, an underscore or no separator at all are interchangeable.
  const plate=[{key:'plate',label:'front_plate.py',search:'parts/front_plate.py'}];
  for(const query of ['front plate','front_plate','frontplate','front_pl','frontpl'])
    assert.deepEqual(filterMentions(plate,query).map(item=>item.key),['plate'],query);
  assert.deepEqual(filterMentions([{key:'plate',label:'frontplate.py'}],'front plate').map(item=>item.key),['plate']);
  // Tokens still beat a separator-free match, which still beats nothing.
  const joined=[{key:'joined',label:'frontplate_v2'},{key:'split',label:'front_plate'}];
  assert.deepEqual(orderMentions(joined,'front plate').map(item=>item.key),['split','joined']);
  assert.deepEqual(filterMentions([{key:'ab',label:'a_b'}],'ab').map(item=>item.key),[]);
  // File path segments count as separate words.
  assert.deepEqual(filterMentions([{key:'rail',label:'parts/rail.py'}],'rail py').map(item=>item.key),['rail']);
  // Longer tokens tolerate a typo via subsequence matching.
  assert.deepEqual(filterMentions([{key:'frame',label:'v1_frame_name'}],'frme').map(item=>item.key),['frame']);
  // An unrelated word still excludes the entry.
  assert.deepEqual(filterMentions([{key:'frame',label:'v1_frame_name'}],'v2').map(item=>item.key),[]);
  // In-order whole-label match beats an out-of-order word match.
  const words=[{key:'unordered',label:'v1_frame_name'},{key:'ordered',label:'frame_v1_mount'}];
  assert.deepEqual(orderMentions(filterMentions(words,'frame v1'),'frame v1').map(item=>item.key),['ordered','unordered']);
 }finally{await cleanup();}
});

test('composer: spaces extend the mention query until it stops matching',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=[{model:{entry:'v1_frame_name.py',builder:'v1'},label:'v1_frame_name',detail:'v1_frame_name.py'}];
 let value='';
 const view=(props={})=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,label:'What should the model do?',placeholder:'Describe it',...props});
 const rerender=async(props)=>act(async()=>root.render(view(props)));
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const options=()=>[...document.querySelectorAll('[role=option]')].map(item=>item.querySelector('span').textContent);
 const error=console.error;console.error=()=>{};
 try{
  await rerender();
  await type('@v1');
  assert.equal(editor().getAttribute('aria-expanded'),'true');
  await type(' ');
  // The space is part of the query and does not dismiss the picker.
  assert.equal(editor().getAttribute('aria-expanded'),'true');
  assert.deepEqual(options(),['v1_frame_name']);
  await type('fra');
  assert.equal(editor().getAttribute('aria-expanded'),'true');
  assert.deepEqual(options(),['v1_frame_name']);
  // A word that cannot match any model ends the mention instead of lingering.
  await type(' zzz');
  assert.equal(editor().getAttribute('aria-expanded'),'false');
  assert.equal(document.querySelector('[role=listbox]'),null);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('composer: Shift+Arrow selects several entries to insert at once',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=['cabinet.py','door.py','drawer.py'].map(entry=>({model:{entry,builder:entry.slice(0,-3)},label:entry[0].toUpperCase()+entry.slice(1,-3),detail:entry}));
 let value='';
 const view=()=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,label:'What should the model do?',placeholder:'Describe it'});
 const rerender=async()=>act(async()=>root.render(view()));
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const key=async(name,init={})=>{let event;await act(async()=>{event=new window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});editor().dispatchEvent(event);});return event;};
 const selected=()=>[...document.querySelectorAll('[role=option]')].filter(item=>item.getAttribute('aria-selected')==='true').map(item=>item.querySelector('span').textContent);
 const error=console.error;console.error=()=>{};
 try{
  await rerender();
  await type('@');
  // Opening the picker selects nothing; a plain arrow selects exactly one row.
  assert.deepEqual(selected(),[]);
  await key('ArrowDown');
  assert.deepEqual(selected(),['Cabinet']);
  await key('ArrowDown',{shiftKey:true});
  assert.deepEqual(selected(),['Cabinet','Door']);
  await key('ArrowDown',{shiftKey:true});
  assert.deepEqual(selected(),['Cabinet','Door','Drawer']);
  await key('Enter');
  assert.equal(document.querySelector('[role=listbox]'),null);
  assert.deepEqual([...document.querySelectorAll('.req-chip')].map(chip=>chip.textContent),['Cabinet','Door','Drawer']);
  assert.match(value,/\@\[Cabinet\]\(cabinet\.py#cabinet\) @\[Door\]\(door\.py#door\) @\[Drawer\]\(drawer\.py#drawer\) $/);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('composer: STL and STEP models of one part share a suggestion row',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=[
  {model:{entry:'parts/bracket.stl',builder:'$file'},label:'bracket.stl',detail:'parts/bracket.stl'},
  {model:{entry:'parts/bracket.stp',builder:'$file'},label:'bracket.stp',detail:'parts/bracket.stp'},
 ];
 let value='';
 const view=()=>React.createElement(RequirementComposer,{value,onChange:next=>{value=next;},models,label:'What should the model do?',placeholder:'Describe it'});
 const rerender=async()=>act(async()=>root.render(view()));
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const key=async(name,init={})=>{let event;await act(async()=>{event=new window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});editor().dispatchEvent(event);});return event;};
 const error=console.error;console.error=()=>{};
 try{
  await rerender();
  await type('@');
  const options=[...document.querySelectorAll('[role=option]')];
  assert.equal(options.length,1,'STL and STEP collapse into one suggestion');
  assert.equal(options[0].querySelector('span').textContent,'parts/bracket');
  assert.equal(options[0].querySelector('small').textContent,'STL + STEP');
  // Search the original filename with an out-of-order extension and a fuzzy stem.
  await type('stp brkt');
  assert.equal(document.querySelectorAll('[role=option]').length,1);
  await key('ArrowDown');
  await key('Enter');
  // The requirement still targets one model: exact STEP wins over mesh STL.
  assert.equal(value,'@[bracket.stp](parts/bracket.stp#$file) ');
  assert.deepEqual([...document.querySelectorAll('.req-chip')].map(chip=>chip.textContent),['bracket.stp']);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('composer: STL+STEP rows and chips render their preview from the faster STL file',async()=>{
 const {module:{RequirementComposer},cleanup}=await load('../src/requirement-composer.tsx');
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 for(const key of ['window','document','navigator','HTMLElement','HTMLBRElement','Node','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 const nativeTimeout=globalThis.setTimeout;
 globalThis.setTimeout=(fn,ms,...args)=>{const id=nativeTimeout(fn,ms,...args);if(ms>=1000)id.unref?.();return id;};
 const requests=[];
 let nextId=0;
 dom.window.__TAURI_INTERNALS__={
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{
   if(command==='connect_mesh_thumbnail')requests.push(args.path);
  }
 };
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const models=[
  {model:{entry:'parts/bracket.stp',builder:'$file'},label:'bracket.stp',detail:'parts/bracket.stp'},
  {model:{entry:'parts/bracket.stl',builder:'$file'},label:'bracket.stl',detail:'parts/bracket.stl'},
 ];
 let value='';
 const view=()=>React.createElement(RequirementComposer,{workspace:'ws',value,onChange:next=>{value=next;},models,label:'What should the model do?',placeholder:'Describe it'});
 const editor=()=>document.querySelector('[role=textbox]');
 const caret=(node,offset)=>{const range=document.createRange();range.setStart(node,offset);range.collapse(true);const selection=window.getSelection();selection.removeAllRanges();selection.addRange(range);};
 const type=async text=>act(async()=>{const el=editor();let node=el.lastChild;if(!node||node.nodeType!==3){node=document.createTextNode('');el.append(node);}node.textContent+=text;caret(node,node.textContent.length);el.dispatchEvent(new window.Event('input',{bubbles:true}));});
 const key=async(name,init={})=>{let event;await act(async()=>{event=new window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});editor().dispatchEvent(event);});return event;};
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>root.render(view()));
  await type('@');
  await new Promise(resolve=>setImmediate(resolve));
  assert.deepEqual(requests,['parts/bracket.stl']);

  // Picking still targets exact STEP, and hovering the chip reuses the STL preview.
  await key('ArrowDown');
  await key('Enter');
  assert.equal(value,'@[bracket.stp](parts/bracket.stp#$file) ');
  requests.length=0;
  const chip=document.querySelector('.req-chip');
  await act(async()=>{chip.dispatchEvent(new window.MouseEvent('mouseover',{bubbles:true}));});
  await new Promise(resolve=>setImmediate(resolve));
  assert.deepEqual(requests,['parts/bracket.stl']);
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'parts/bracket.stp');
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();globalThis.setTimeout=nativeTimeout;await cleanup();
 }
});



test('filtering releases native render slots and keeps previews with another consumer',async()=>{
 const {module:{loadStlThumbnail},cleanup}=await load('../src/stl-thumbnail.tsx');
 const previous=Object.getOwnPropertyDescriptor(globalThis,'window');
 const started=new Map(),stopped=[];
 let nextId=0;
 Object.defineProperty(globalThis,'window',{configurable:true,value:{__TAURI_INTERNALS__:{
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{
   if(command==='connect_mesh_thumbnail')started.set(args.path,args.channel);
   if(command==='disconnect_stream')stopped.push(args.subscriptionId);
  }
 }}});
 try{
  const request=(path,controller)=>loadStlThumbnail('project',path,controller.signal);
  const controllers=Array.from({length:7},()=>new AbortController());
  const paths=['wheel','wheel','axle','frame','gear','queued','new match'];
  const pending=paths.map((path,i)=>request(path,controllers[i]));
  await Promise.resolve();
  assert.equal(started.size,4);
  controllers[0].abort();
  controllers[5].abort();
  assert.equal(started.size,4);
  controllers[1].abort();
  await new Promise(resolve=>setImmediate(resolve));
  assert.deepEqual(stopped,[started.get('wheel').id]);
  assert.ok(started.has('new match'));
  assert.ok(!started.has('queued'));
  started.get('wheel').onmessage({error:'late reply'});
  for(const controller of controllers)controller.abort();
  await Promise.all(pending);
 }finally{if(previous)Object.defineProperty(globalThis,'window',previous);else delete globalThis.window;await cleanup();}
});

test('partial previews reach every waiting consumer until the final one settles the request',async()=>{
 const {module:{loadStlThumbnail},cleanup}=await load('../src/stl-thumbnail.tsx');
 const previous=Object.getOwnPropertyDescriptor(globalThis,'window');
 const started=new Map(),stopped=[];
 let nextId=0;
 Object.defineProperty(globalThis,'window',{configurable:true,value:{__TAURI_INTERNALS__:{
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{
   if(command==='connect_mesh_thumbnail')started.set(args.path,args.channel);
   if(command==='disconnect_stream')stopped.push(args.subscriptionId);
  }
 }}});
 try{
  const seen={first:[],late:[],dismissed:[]};
  const request=(name,signal)=>loadStlThumbnail('project','model',signal,80,false,thumb=>seen[name].push([...thumb.pixels]));
  const gone=new AbortController();
  let settled=false;
  const first=request('first');void first.then(()=>{settled=true;});
  const dismissed=request('dismissed',gone.signal);
  await Promise.resolve();
  gone.abort();
  const channel=started.get('model');
  channel.onmessage({size:80,pixels:btoa('a'),partial:true});
  const late=request('late');
  assert.deepEqual(seen,{first:[[97]],late:[[97]],dismissed:[]});
  await new Promise(resolve=>setImmediate(resolve));
  assert.equal(settled,false,'a partial preview does not settle the request');
  assert.deepEqual(stopped,[]);
  channel.onmessage({size:80,pixels:btoa('b')});
  for(const result of await Promise.all([first,late,dismissed]))assert.deepEqual([...result.pixels],[98]);
  assert.deepEqual(seen,{first:[[97]],late:[[97]],dismissed:[]});
 }finally{if(previous)Object.defineProperty(globalThis,'window',previous);else delete globalThis.window;await cleanup();}
});

test('native sibling previews can finish ahead of slow parts while other builds wait',async()=>{
 const {module:{loadStlThumbnail},cleanup}=await load('../src/stl-thumbnail.tsx');
 const previous=Object.getOwnPropertyDescriptor(globalThis,'window');
 const started=new Map();
 let nextId=0;
 Object.defineProperty(globalThis,'window',{configurable:true,value:{__TAURI_INTERNALS__:{
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{
   if(command==='connect_mesh_thumbnail')started.set(args.path,args.channel);
  }
 }}});
 try{
  const controller=new AbortController();
  const model='assembly.cadpad#$native';
  const paths=[model,'a','b','c','queued',...Array.from({length:20},(_,i)=>model+'/'+i)];
  const pending=paths.map(path=>loadStlThumbnail('project',path,controller.signal));
  await Promise.resolve();
  assert.ok(started.has(model+'/8'));
  assert.ok(!started.has('queued'));
  assert.ok(!started.has(model+'/19'));
  started.get(model+'/8').onmessage({size:1,pixels:'//8='});
  assert.equal((await pending[13]).size,1);
  assert.ok(!started.has('queued'));
  controller.abort();
  await Promise.all(pending);
 }finally{if(previous)Object.defineProperty(globalThis,'window',previous);else delete globalThis.window;await cleanup();}
});

test('priority thumbnails bypass the normal queue without breaking slot accounting',async()=>{
 const {module:{loadStlThumbnail},cleanup}=await load('../src/stl-thumbnail.tsx');
 const previous=Object.getOwnPropertyDescriptor(globalThis,'window');
 const started=new Map();
 let nextId=0;
 Object.defineProperty(globalThis,'window',{configurable:true,value:{__TAURI_INTERNALS__:{
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{
   if(command==='connect_mesh_thumbnail')started.set(args.path,args.channel);
  }
 }}});
 try{
  const controllers=Array.from({length:6},()=>new AbortController());
  const normal=['n1','n2','n3','n4','n5'].map((path,i)=>loadStlThumbnail('project',path,controllers[i].signal));
  await Promise.resolve();
  assert.equal(started.size,4,'four normal thumbnails fill the slots');
  assert.ok(!started.has('n5'),'fifth normal thumbnail waits in the queue');
  const hero=loadStlThumbnail('project','hero',controllers[5].signal,256,true);
  await Promise.resolve();
  assert.ok(started.has('hero'),'priority thumbnail starts immediately while slots are full');
  assert.ok(!started.has('n5'),'queued normal thumbnail stays queued');
  // Finishing the priority request must not free a normal concurrency slot.
  started.get('hero').onmessage({error:'done'});
  await hero;
  await new Promise(resolve=>setImmediate(resolve));
  assert.ok(!started.has('n5'),'finishing priority thumbnail does not disturb normal slot count');
  // Completing one normal request does release a slot for the queued request.
  started.get('n1').onmessage({error:'done'});
  await new Promise(resolve=>setImmediate(resolve));
  assert.ok(started.has('n5'),'queued normal thumbnail starts once a normal slot frees');
  for(const controller of controllers)controller.abort();
  await Promise.all(normal);
 }finally{if(previous)Object.defineProperty(globalThis,'window',previous);else delete globalThis.window;await cleanup();}
});

test('native thumbnails share work across row and preview sizes in either order',async()=>{
 const {module:{loadStlThumbnail},cleanup}=await load('../src/stl-thumbnail.tsx');
 const previous=Object.getOwnPropertyDescriptor(globalThis,'window');
 const requests=[];
 let nextId=0;
 Object.defineProperty(globalThis,'window',{configurable:true,value:{__TAURI_INTERNALS__:{
  transformCallback:()=>++nextId,
  invoke:async(command,args)=>{if(command==='connect_mesh_thumbnail')requests.push(args);}
 }}});
 try{
  const path='model.cadpad#$native';
  const focus=new AbortController();
  const preview=loadStlThumbnail('project',path,focus.signal,256,true);
  const row=loadStlThumbnail('project',path);
  focus.abort();
  await Promise.resolve();
  assert.deepEqual(requests.map(r=>r.size),[256]);
  requests[0].channel.onmessage({size:1,pixels:'//8='});
  assert.equal((await row).size,1);
  assert.equal(await preview,await row);

  const seen=[];
  const part=loadStlThumbnail('project',path+'/lid');
  const large=loadStlThumbnail('project',path+'/lid',undefined,256,true,t=>seen.push(t.size));
  await Promise.resolve();
  assert.deepEqual(requests.map(r=>r.size),[256,80]);
  requests[1].channel.onmessage({size:1,pixels:'//8='});
  await part;
  assert.deepEqual(seen,[1]);
  assert.deepEqual(requests.map(r=>r.size),[256,80,256]);
  requests[2].channel.onmessage({size:2,pixels:'//////////8='});
  assert.equal((await large).size,2);
 }finally{if(previous)Object.defineProperty(globalThis,'window',previous);else delete globalThis.window;await cleanup();}
});
