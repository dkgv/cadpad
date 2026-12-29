// CPU tests for the Assistant file/folder mention editor; no browser or native app.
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
 const directory=await mkdtemp(path.join(process.cwd(),'target/mention-unit-'));
 const result=await build({entryPoints:[fileURLToPath(new URL(entry,import.meta.url))],bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom']});
 const file=path.join(directory,'module.mjs');await writeFile(file,result.outputFiles[0].text);
 return {module:await import(pathToFileURL(file)),cleanup:()=>rm(directory,{recursive:true,force:true})};
}

function setupDom(calls=[]){
 const dom=new JSDOM('<div id="root"></div>',{url:'https://tauri.localhost'});
 dom.window.HTMLElement.prototype.scrollIntoView=()=>{};
 dom.window.__TAURI_INTERNALS__={
  transformCallback:()=>1,
  invoke:async(command,args)=>{
   calls.push({command,args});
   if(command==='connect_mesh_thumbnail')queueMicrotask(()=>args.channel.onmessage({size:2,pixels:btoa('\xff\xff\xff\xff\xff\xff\xff\xff')}));
   return '';
  },
  unregisterCallback:()=>{},
 };
 for(const key of ['window','document','navigator','HTMLElement','HTMLDivElement','Node','Range','Event','KeyboardEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
 globalThis.requestAnimationFrame=cb=>setTimeout(cb,0);
 globalThis.IS_REACT_ACT_ENVIRONMENT=true;
 return dom;
}

test('project mention files group STL and STEP exports of one part',async()=>{
 const {module:{projectFileMentions},cleanup}=await load('../src/mention-textarea.tsx');
 try{
  const items=projectFileMentions(['parts/rail.stl','parts/rail.step','parts/rail.py','parts/carriage.stl']);
  // One row for the rail part, carrying both export paths.
  const rail=items.find(item=>item.label==='parts/rail');
  assert.ok(rail,'STL and STEP of the same part collapse into one row');
  assert.deepEqual(rail.paths,['parts/rail.stl','parts/rail.step']);
  assert.equal(rail.path,'parts/rail.stl');
  assert.equal(rail.detail,'STL + STEP');
  // A lone STL stays a normal path row.
  const carriage=items.find(item=>item.path==='parts/carriage.stl');
  assert.equal(carriage.paths,undefined);
  assert.equal(carriage.label,undefined);
  // Source files are untouched and the grouped part replaces both export rows.
  assert.ok(items.some(item=>item.path==='parts/rail.py'&&item.paths===undefined));
  assert.equal(items.filter(item=>item.path.startsWith('parts/rail.')).length,2);
  assert.equal(items.some(item=>item.path==='parts/rail.step'),false);
 }finally{await cleanup();}
});

test('chat mention picker auto-selects the first entry and inserts shorthand inline chips',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=['cabinet.py','door.py','drawer.py'].map(path=>({kind:'file',path}));
 let latest='';
 function Harness(){
  const [value,setValue]=React.useState('');
  latest=value;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,'aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const options=()=>[...document.querySelectorAll('[role=option]')];
 const selected=()=>options().filter(item=>item.getAttribute('aria-selected')==='true').map(item=>item.querySelector('span').textContent);
 const type=async text=>act(async()=>{
  const el=editor();
  const node=el.lastChild&&el.lastChild.nodeType===dom.window.Node.TEXT_NODE?el.lastChild:el.appendChild(dom.window.document.createTextNode(''));
  node.textContent+=text;
  const range=dom.window.document.createRange();
  range.setStart(node,node.textContent.length);range.collapse(true);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const flush=async()=>act(async()=>new Promise(resolve=>setTimeout(resolve,20)));
 const key=async(name,init={})=>{
  let event;
  await act(async()=>{
   event=new dom.window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init});
   editor().dispatchEvent(event);
  });
  return event;
 };
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  assert.equal(editor().getAttribute('spellcheck'),'false');
  assert.equal(editor().getAttribute('autocorrect'),'off');
  assert.equal(editor().getAttribute('autocapitalize'),'off');
  assert.equal(editor().getAttribute('autocomplete'),'off');
  assert.equal(editor().getAttribute('writingsuggestions'),'false');
  await type('@');
  assert.deepEqual(options().map(item=>item.querySelector('span').textContent),['cabinet.py','door.py','drawer.py']);
  // First entry is auto-selected when the picker opens.
  assert.deepEqual(selected(),['cabinet.py']);
  assert.equal(editor().getAttribute('aria-activedescendant'),options()[0].id);

  // ArrowDown moves to the second entry, not the first.
  await key('ArrowDown');
  assert.deepEqual(selected(),['door.py']);
  assert.equal(editor().getAttribute('aria-activedescendant'),options()[1].id);

  // Scrolling inside the picker results list does not close the popup.
  const results=document.querySelector('.mention-picker-results');
  await act(async()=>{results.dispatchEvent(new dom.window.Event('scroll',{bubbles:true}));});
  assert.ok(document.querySelector('.mention-picker'),'Scrolling inside the mention list keeps the picker open');

  // Enter inserts the currently selected (second) entry as an inline chip.
  await key('Enter');
  await flush();
  assert.equal(latest,'@door.py ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(chip=>chip.textContent),['door.py']);

  // Opening again and pressing Enter immediately inserts the auto-selected first entry.
  await type('@');
  assert.deepEqual(selected(),['cabinet.py']);
  await key('Enter');
  await flush();
  assert.equal(latest,'@door.py @cabinet.py ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(chip=>chip.textContent),['door.py','cabinet.py']);

  // Shift+ArrowDown extends from the auto-selected first entry to include the second.
  await type('@');
  assert.deepEqual(selected(),['cabinet.py']);
  await key('ArrowDown',{shiftKey:true});
  assert.deepEqual(selected(),['cabinet.py','door.py']);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('embedded nested files, grouped STL+STEP parts, and folders show shorthand chips and delete cleanly',async()=>{
 const {module:{MentionTextarea,projectFileMentions},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=[
  {kind:'folder',path:'parts/base/frame/v5'},
  ...projectFileMentions([
   'parts/base/frame/v5/assembled/beam_near.stl',
   'parts/base/frame/v5/assembled/beam_near.step',
   'parts/base/frame/v5/rail.py',
  ]),
 ];
 let latest='',setExternal;
 function Harness(){
  const [value,setValue]=React.useState('');
  latest=value;setExternal=setValue;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,'aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const type=async text=>act(async()=>{
  const el=editor();
  const node=el.lastChild&&el.lastChild.nodeType===dom.window.Node.TEXT_NODE?el.lastChild:el.appendChild(dom.window.document.createTextNode(''));
  node.textContent+=text;
  const range=dom.window.document.createRange();
  range.setStart(node,node.textContent.length);range.collapse(true);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const key=async(name,init={})=>act(async()=>{
  editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init}));
 });
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});

  // Pick a grouped STL + STEP part -> single shorthand chip "beam_near" with full paths in value & tooltip.
  await type('Check @beam');
  const row=document.querySelector('.mention-option');
  assert.equal(row.querySelector('.mention-option-name').textContent,'beam_near');
  assert.equal(row.querySelector('.mention-option-path').textContent,'parts/base/frame/v5/assembled');
  assert.equal(row.querySelector('small').textContent,'STL + STEP');
  await key('Enter');
  assert.equal(latest,'Check @parts/base/frame/v5/assembled/beam_near.stl @parts/base/frame/v5/assembled/beam_near.step ');
  let chips=[...editor().querySelectorAll('.req-chip')];
  assert.equal(chips.length,1);
  assert.equal(chips[0].textContent,'beam_near');
  assert.equal(chips[0].title,'parts/base/frame/v5/assembled/beam_near.stl · parts/base/frame/v5/assembled/beam_near.step');

  // Re-hydrating from an external value string restores shorthand chips for files, grouped parts, and folders.
  await act(async()=>{setExternal('Compare @parts/base/frame/v5/assembled/beam_near.stl @parts/base/frame/v5/assembled/beam_near.step with @parts/base/frame/v5/rail.py in @parts/base/frame/v5');});
  chips=[...editor().querySelectorAll('.req-chip')];
  assert.deepEqual(chips.map(chip=>chip.textContent),['beam_near','rail.py','v5']);
  assert.equal(chips[1].title,'parts/base/frame/v5/rail.py');
  assert.equal(chips[2].title,'parts/base/frame/v5');
  assert.ok(chips[2].classList.contains('folder-chip'));
  // A type mark is always in the chip; hover only swaps it for the remove button.
  assert.deepEqual(chips.map(chip=>chip.querySelector('.req-chip-type').dataset.icon),['cube','file','folder']);
  for(const chip of chips){
    const mark=chip.querySelector('.req-chip-mark');
    assert.ok(mark.querySelector('.req-chip-type'));
    assert.equal(mark.querySelector('.req-chip-remove').parentElement,mark);
  }

  // Backspace right after the last chip removes the whole chip as a single unit.
  await act(async()=>{
   const range=dom.window.document.createRange();
   range.setStartAfter(chips[2]);range.collapse(true);
   dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  });
  await key('Backspace');
  assert.equal(latest,'Compare @parts/base/frame/v5/assembled/beam_near.stl @parts/base/frame/v5/assembled/beam_near.step with @parts/base/frame/v5/rail.py in ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(chip=>chip.textContent),['beam_near','rail.py']);

  // The dismiss control sits on the chip and drops that embedded file, including the space after it.
  const beam=editor().querySelector('.req-chip');
  const remove=beam.querySelector('.req-chip-remove');
  assert.equal(remove.getAttribute('aria-label'),'Remove beam_near');
  assert.equal(remove.type,'button');
  await act(async()=>{
    remove.dispatchEvent(new dom.window.MouseEvent('mousedown',{bubbles:true,cancelable:true}));
    remove.dispatchEvent(new dom.window.MouseEvent('click',{bubbles:true,cancelable:true}));
  });
  assert.equal(latest,'Compare with @parts/base/frame/v5/rail.py in ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(chip=>chip.textContent),['rail.py']);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('hovering embedded model shorthand chips opens and dismisses the thumbnail preview',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const calls=[];
 const dom=setupDom(calls);
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=[
  {kind:'file',path:'parts/base/frame.stl'},
  {kind:'model',path:'parts/rail.py#build',label:'Rail',thumbnail:'parts/rail.py#build'},
  {kind:'file',path:'notes/readme.md'},
 ];
 function Harness(){
  const [value,setValue]=React.useState('Inspect @parts/base/frame.stl and @parts/rail.py#build and @notes/readme.md');
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,workspace:'ws-1','aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  const chips=[...editor().querySelectorAll('.req-chip')];
  assert.deepEqual(chips.map(chip=>chip.textContent),['frame.stl','Rail','readme.md']);
  assert.equal(chips[0].dataset.thumbnail,'parts/base/frame.stl');
  assert.equal(chips[1].dataset.thumbnail,'parts/rail.py#build');

  // Hovering an STL chip opens the floating thumbnail preview portal and requests its thumbnail.
  await act(async()=>{chips[0].dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true}));});
  assert.ok(document.querySelector('.req-chip-preview'),'Hovering an embedded STL chip opens .req-chip-preview');
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'parts/base/frame.stl');
  assert.equal(document.querySelector('.req-chip-preview-shot')?.nextElementSibling,document.querySelector('.req-chip-preview-path'),'the file path sits under the thumbnail');
  assert.ok(calls.some(call=>call.command==='connect_mesh_thumbnail'&&call.args.workspace==='ws-1'&&call.args.path==='parts/base/frame.stl'));

  // Hovering a Python model chip requests its entry#builder thumbnail and shows the file path.
  await act(async()=>{chips[1].dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true}));});
  assert.ok(document.querySelector('.req-chip-preview'),'Hovering an embedded Python model chip opens .req-chip-preview');
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'parts/rail.py');
  assert.ok(calls.some(call=>call.command==='connect_mesh_thumbnail'&&call.args.workspace==='ws-1'&&call.args.path==='parts/rail.py#build'));

  // A file with no mesh still shows its path, without asking for a thumbnail.
  const before=calls.length;
  await act(async()=>{chips[2].dispatchEvent(new dom.window.MouseEvent('mouseover',{bubbles:true}));});
  assert.equal(document.querySelector('.req-chip-preview-path')?.textContent,'notes/readme.md');
  assert.equal(document.querySelector('.req-chip-preview-shot'),null);
  assert.equal(calls.length,before);
  await act(async()=>new Promise(resolve=>setTimeout(resolve,20)));
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('slash command aliases match the same command',async()=>{
 const {module:{matchSlashCommands,slashQuery},cleanup}=await load('../src/slash-commands.ts');
 try{
  const commands=[{id:'new-chat',name:'new',aliases:['clear'],description:'Start a new chat',run(){}},{id:'help',name:'help',description:'Help',run(){}}];
  assert.equal(slashQuery('/clear'),'clear');
  assert.equal(slashQuery('/'),'');
  assert.equal(slashQuery('/new please'),null);
  assert.equal(slashQuery('/Users/me'),null);
  assert.equal(slashQuery('make /new'),null);
  assert.deepEqual(matchSlashCommands(commands,'new').map(c=>c.id),['new-chat']);
  assert.deepEqual(matchSlashCommands(commands,'cl').map(c=>c.id),['new-chat']);
  assert.deepEqual(matchSlashCommands(commands,'CLEAR').map(c=>c.id),['new-chat']);
  assert.deepEqual(matchSlashCommands(commands,'').map(c=>c.id),['new-chat','help']);
  assert.deepEqual(matchSlashCommands(commands,'x'),[]);
 }finally{await cleanup();}
});

test('typing /new or /clear opens the same command and Enter runs it instead of sending',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 let latest='',runs=0,sent=0,disabled=false;
 function Harness(){
  const [value,setValue]=React.useState('');
  latest=value;
  const commands=[{id:'new-chat',name:'clear',aliases:['new'],description:'Start a new chat',disabled,run:()=>{runs++;}}];
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items:[],commands,'aria-label':'Describe your model',onKeyDown:event=>{if(event.key==='Enter'){event.preventDefault();sent++;}}});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const options=()=>[...document.querySelectorAll('.slash-picker [role=option]')];
 const setText=async text=>act(async()=>{
  const el=editor();
  el.replaceChildren(dom.window.document.createTextNode(text));
  const range=dom.window.document.createRange();
  range.setStart(el.firstChild,text.length);range.collapse(true);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const key=async(name,init={})=>act(async()=>{editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init}));});
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await act(async()=>{editor().focus();});
  for(const [text,label] of [['/new','/clear (new)'],['/clear','/clear (new)'],['/cl','/clear (new)'],['/n','/clear (new)']]){
   await setText(text);
   assert.deepEqual(options().map(item=>item.querySelector('span').textContent),[label],`${text} shows the new-chat command with both names`);
   assert.equal(options()[0].getAttribute('aria-selected'),'true');
  }
  await setText('/clear');
  await key('Enter');
  assert.equal(runs,1);assert.equal(sent,0);assert.equal(latest,'');
  assert.equal(options().length,0,'popup closes after running');

  // Escape dismisses; Enter then sends normally.
  await setText('/new');
  await key('Escape');
  assert.equal(options().length,0);
  await key('Enter');
  assert.equal(sent,1);assert.equal(runs,1);

  // Unknown commands and longer messages are left alone.
  await setText('/nope');
  assert.equal(options().length,0);
  await setText('/new chat please');
  assert.equal(options().length,0);

  // A disabled command is shown but neither runs nor sends.
  disabled=true;
  await act(async()=>{root.render(React.createElement(Harness));});
  await setText('/new');
  assert.equal(options()[0].getAttribute('aria-disabled'),'true');
  await key('Enter');
  assert.equal(runs,1);assert.equal(sent,1);assert.equal(latest,'/new');
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('Shift+Enter adds one visible line on the first press',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 let latest='',sent=0;
 function Harness(){
  const [value,setValue]=React.useState('');
  latest=value;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items:[],'aria-label':'Describe your model',onKeyDown:event=>{if(event.key==='Enter'&&!event.shiftKey){event.preventDefault();sent++;}}});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const type=async text=>act(async()=>{
  const el=editor();
  const node=el.appendChild(dom.window.document.createTextNode(text));
  const range=dom.window.document.createRange();
  range.setStart(node,text.length);range.collapse(true);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const key=async(name,init={})=>act(async()=>{editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true,...init}));});
 // WebKit splits a text node when inserting a break at its end and leaves an empty
 // text node after the <br>. That node used to hide the spare pad, so the line
 // only appeared on the second Shift+Enter.
 const original=dom.window.Range.prototype.insertNode;
 dom.window.Range.prototype.insertNode=function(node){
  const atEndOfText=this.startContainer.nodeType===dom.window.Node.TEXT_NODE&&this.startOffset===(this.startContainer.textContent??'').length;
  original.call(this,node);
  if(atEndOfText&&this.startContainer.parentNode)this.startContainer.parentNode.appendChild(this.startContainer.ownerDocument.createTextNode(''));
 };
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await act(async()=>{editor().focus();});
  await type('hello');
  await key('Enter');
  assert.equal(sent,1);
  assert.equal(latest,'hello');
  await key('Enter',{shiftKey:true});
  assert.equal(sent,1);
  assert.equal(latest,'hello\n');
  assert.equal(editor().querySelectorAll('br:not([data-pad])').length,1);
  assert.ok(editor().querySelector('br[data-pad]'),'a spare break keeps the new line visible');
  assert.equal(editor().lastChild?.nodeName,'BR');
  // Caret must sit on the new line (before the spare pad), not stay after "hello".
  const afterFirst=dom.window.getSelection();
  const pad=editor().querySelector('br[data-pad]');
  const contentBr=editor().querySelector('br:not([data-pad])');
  assert.ok(afterFirst.rangeCount,'selection remains after Shift+Enter');
  assert.equal(afterFirst.anchorNode,editor());
  assert.equal(afterFirst.anchorOffset,[...editor().childNodes].indexOf(pad));
  assert.ok(contentBr.nextSibling===pad,'pad follows the content break');
  await key('Enter',{shiftKey:true});
  assert.equal(latest,'hello\n\n');
  assert.ok(editor().querySelector('br[data-pad]'));
  const afterSecond=dom.window.getSelection();
  const pad2=editor().querySelector('br[data-pad]');
  assert.equal(afterSecond.anchorNode,editor());
  assert.equal(afterSecond.anchorOffset,[...editor().childNodes].indexOf(pad2));
  // Cmd+A then Delete: WebKit swaps the content for its own <br>, which is not a typed newline.
  await act(async()=>{editor().replaceChildren(document.createElement('br'));editor().dispatchEvent(new dom.window.Event('input',{bubbles:true}));});
  assert.equal(latest,'');
  assert.equal(editor().childNodes.length,0);
  assert.ok(editor().hasAttribute('data-empty'),'the placeholder is back');
  // A line break typed into an empty editor still counts.
  await act(async()=>{const range=document.createRange();range.selectNodeContents(editor());range.collapse(false);const selection=dom.window.getSelection();selection.removeAllRanges();selection.addRange(range);});
  await key('Enter',{shiftKey:true});
  assert.equal(latest,'\n');
 }finally{
  dom.window.Range.prototype.insertNode=original;
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('dropping an explorer file or model inserts an @ mention at the caret',async()=>{
 const {module:{MentionTextarea,projectFileMentions},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=[
  ...projectFileMentions([
   'parts/rail.stl',
   'parts/rail.step',
   'cad/brake.py',
  ]),
 ];
 let latest='';
 function Harness(){
  const [value,setValue]=React.useState('hello world');
  latest=value;
  return React.createElement('div',{className:'assistant-chat-pane'},
    React.createElement('div',{className:'conversation'},'Earlier messages'),
    React.createElement('form',{className:'prompt-form'},
      React.createElement(MentionTextarea,{value,onValueChange:setValue,items,'aria-label':'Describe your model'})));
 }
 const editor=()=>document.querySelector('[role=textbox]');
 let usePoint=true;
 document.caretRangeFromPoint=()=>{
  if(!usePoint)return null;
  const text=[...editor().childNodes].find(node=>node.nodeType===Node.TEXT_NODE&&node.textContent?.startsWith('hello'));
  const range=document.createRange();
  range.setStart(text,6);range.collapse(true);
  return range;
 };
 const transferFor=(paths)=>({
  types:['application/x-cadpad-mention','text/plain'],
  getData:type=>type==='application/x-cadpad-mention'?JSON.stringify({paths}):paths.map(path=>`@${path}`).join(' '),
  dropEffect:'none',
 });
 const fire=async(type,target,paths)=>{
  await act(async()=>{
   const event=new dom.window.Event(type,{bubbles:true,cancelable:true});
   Object.defineProperty(event,'dataTransfer',{value:transferFor(paths)});
   Object.defineProperty(event,'clientX',{value:12});
   Object.defineProperty(event,'clientY',{value:8});
   target.dispatchEvent(event);
  });
 };
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await fire('dragover',editor(),['parts/rail.stl']);
  assert.ok(editor().classList.contains('is-mention-drop'));
  await fire('drop',editor(),['parts/rail.stl']);
  assert.equal(editor().classList.contains('is-mention-drop'),false);
  assert.equal(latest,'hello @parts/rail.stl world');
  const chip=editor().querySelector('.req-chip');
  assert.equal(chip.textContent,'rail.stl');
  assert.equal(chip.dataset.raw,'@parts/rail.stl');
  assert.equal(chip.dataset.kind,'file');

  usePoint=false;
  await act(async()=>{
   const range=document.createRange();
   range.selectNodeContents(editor());range.collapse(false);
   const selection=document.getSelection();
   selection.removeAllRanges();selection.addRange(range);
  });
  await fire('drop',document.querySelector('.conversation'),['cad/brake.py']);
  assert.equal(latest,'hello @parts/rail.stl world @cad/brake.py ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(node=>node.textContent),['rail.stl','brake.py']);

  await fire('drop',editor(),['parts/rail.stl','parts/rail.step']);
  const grouped=[...editor().querySelectorAll('.req-chip')].at(-1);
  assert.equal(grouped.textContent,'rail');
  assert.equal(grouped.dataset.raw,'@parts/rail.stl @parts/rail.step');
  assert.match(latest,/@parts\/rail\.stl @parts\/rail\.step $/);

  const before=latest;
  await fire('drop',editor(),[]);
  const plain=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(plain,'dataTransfer',{value:{types:['Files'],getData:()=>'',dropEffect:'none'}});
  await act(async()=>{editor().dispatchEvent(plain);});
  assert.equal(latest,before);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('Python model mentions can be filtered by model name and dropped as entry#builder chips',async()=>{
 const {module:{MentionTextarea,projectFileMentions,projectModelMentions},cleanup}=await load('../src/mention-textarea.tsx');
 const calls=[];
 const dom=setupDom(calls);
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=[
  {kind:'folder',path:'.cadpad'},
  {kind:'folder',path:'.cadpad/generators'},
  ...projectFileMentions(['.cadpad/generators/hash','shared/rail.cadpad']),
  ...projectModelMentions([
   {entry:'shared/rail.cadpad',builder:'$native',label:'Rail'},
   {entry:'towers/v3/modular_tower.py',builder:'build_parts',label:'Build parts'},
   {entry:'towers/v3/modular_tower.py',builder:'cam_shoe',label:'Cam shoe'},
   {entry:'towers/v3/modular_tower.py',builder:'cartridge_body',label:'Cartridge body'},
   {entry:'towers/v3/modular_tower.py',builder:'chassis',label:'Chassis'},
   {entry:'towers/v3/tower_cartridge.stl',builder:'$file',label:'tower_cartridge.stl'},
  ]),
  ...projectFileMentions(['towers/v3/modular_tower.py','towers/v3/tower_cartridge.stl']),
 ];
 assert.equal(items.filter(item=>item.kind==='model').length,5,'$file entries are left to projectFileMentions');
 let latest='';
 function Harness(){
  const [value,setValue]=React.useState('');
  latest=value;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,workspace:'ws','aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const type=async text=>act(async()=>{
  const el=editor();
  const node=el.lastChild&&el.lastChild.nodeType===dom.window.Node.TEXT_NODE?el.lastChild:el.appendChild(dom.window.document.createTextNode(''));
  node.textContent+=text;
  const range=dom.window.document.createRange();
  range.setStart(node,node.textContent.length);range.collapse(true);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  el.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const key=async name=>act(async()=>{
  editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:name,bubbles:true,cancelable:true}));
 });
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await type('fit into @');
  const titles=[...document.querySelectorAll('.mention-option')].map(row=>row.title);
  assert.ok(titles.includes('shared/rail.cadpad#$native'));
  assert.ok(!titles.includes('shared/rail.cadpad'));
  assert.ok(!titles.some(title=>title.startsWith('.cadpad')));
  await type('cartridge body');
  const rows=[...document.querySelectorAll('.mention-option')];
  assert.equal(rows.length,1,'Multi-word model name query stays open and narrows to Cartridge body');
  assert.equal(rows[0].querySelector('.mention-option-name').textContent,'Cartridge body');
  assert.equal(rows[0].querySelector('.mention-option-path').textContent,'towers/v3/modular_tower.py');
  assert.equal(rows[0].getAttribute('title'),'towers/v3/modular_tower.py#cartridge_body');
  await key('Enter');
  assert.equal(latest,'fit into @towers/v3/modular_tower.py#cartridge_body ');
  const chip=editor().querySelector('.req-chip');
  assert.equal(chip.textContent,'Cartridge body');
  assert.equal(chip.dataset.kind,'model');
  assert.equal(chip.dataset.raw,'@towers/v3/modular_tower.py#cartridge_body');
  assert.equal(chip.dataset.thumbnail,'towers/v3/modular_tower.py#cartridge_body');
  assert.equal(chip.querySelector('.req-chip-type').dataset.icon,'model');

  // Dropping a specific Python model from Explorer inserts that builder's chip, not the whole file.
  const drop=new dom.window.Event('drop',{bubbles:true,cancelable:true});
  Object.defineProperty(drop,'dataTransfer',{value:{
   types:['application/x-cadpad-mention','text/plain'],
   getData:t=>t==='application/x-cadpad-mention'?JSON.stringify({paths:['towers/v3/modular_tower.py#cam_shoe']}):'@towers/v3/modular_tower.py#cam_shoe',
   dropEffect:'none',
  }});
  await act(async()=>{editor().dispatchEvent(drop);});
  assert.equal(latest,'fit into @towers/v3/modular_tower.py#cartridge_body @towers/v3/modular_tower.py#cam_shoe ');
  assert.deepEqual([...editor().querySelectorAll('.req-chip')].map(node=>node.textContent),['Cartridge body','Cam shoe']);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('choosing a slash command runs it, and one that cannot run keeps the text',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 let latest='',disabled=false,runs=0;
 function Harness(){
  const [value,setValue]=React.useState('');latest=value;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items:[],commands:[{id:'plan',name:'plan',description:'Plan',run:()=>{runs++;},disabled,disabledReason:'Needs an API key'}],'aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const type=async text=>act(async()=>{
  editor().replaceChildren(document.createTextNode(text));
  const range=document.createRange();range.selectNodeContents(editor());range.collapse(false);
  dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
  editor().dispatchEvent(new dom.window.Event('input',{bubbles:true}));
 });
 const enter=async()=>act(async()=>{editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));});
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await act(async()=>editor().focus());
  await type('/pl');await enter();
  assert.equal(runs,1);
  assert.equal(latest,'');
  assert.equal(editor().textContent,'');
  assert.equal(document.querySelector('.slash-picker'),null);
  disabled=true;
  await type('/pl');
  assert.match(document.querySelector('.slash-picker').textContent,/Needs an API key/);
  await enter();
  assert.equal(latest,'/pl');
  assert.equal(runs,1);
 }finally{console.error=error;await act(async()=>root.unmount());dom.window.close();await cleanup();}
});

test('part mentions use the model file or builder path and stay a single token',async()=>{
 const {module:{projectPartMentions},cleanup}=await load('../src/mention-textarea.tsx');
 try{
  const part=(name,instance_id=name)=>({instance_id,name});
  const file=projectPartMentions({entry:'clamps/string_clamp_v4.cadpad',builder:'$file',label:'String clamp'},[part('string_clamp_fixed_jaw','jaw'),part('M3 screw (long).','screw')]);
  assert.deepEqual(file.map(item=>item.path),['clamps/string_clamp_v4.cadpad#M3%20screw%20(long%29%2E','clamps/string_clamp_v4.cadpad#string_clamp_fixed_jaw']);
  assert.deepEqual(file.map(item=>item.label),['M3 screw (long).','string_clamp_fixed_jaw']);
  assert.equal(file[1].note,'String clamp');
  const built=projectPartMentions({entry:'towers/tower.py',builder:'shoe',label:'Shoe'},[part('pin','pin_1'),part('pin','pin_2'),part('cap')]);
  assert.deepEqual(built.map(item=>item.path),['towers/tower.py#shoe/cap','towers/tower.py#shoe/pin_1','towers/tower.py#shoe/pin_2']);
  assert.deepEqual(built.map(item=>item.label),['cap','pin (pin_1)','pin (pin_2)']);
  assert.deepEqual(projectPartMentions(undefined,[part('cap')]),[]);
 }finally{await cleanup();}
});

test('typing a part name offers the part and inserts it as a chip',async()=>{
 const {module:{MentionTextarea,projectFileMentions,projectPartMentions},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=[
  ...projectPartMentions({entry:'clamps/string_clamp_v4.cadpad',label:'String clamp'},['string_clamp_moving_jaw','string_clamp_fixed_jaw'].map(name=>({instance_id:name,name}))),
  ...projectFileMentions(['clamps/string_clamp_v4.cadpad']),
 ];
 let latest='';
 function Harness(){
  const [value,setValue]=React.useState('');latest=value;
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,'aria-label':'Describe your model'});
 }
 const editor=()=>document.querySelector('[role=textbox]');
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  await act(async()=>{
   editor().replaceChildren(document.createTextNode('thicken @stringclampfixed'));
   const range=document.createRange();range.selectNodeContents(editor().firstChild);range.collapse(false);
   dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
   editor().dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  assert.equal(document.querySelector('[role=option] .mention-option-name').textContent,'string_clamp_fixed_jaw');
  await act(async()=>{editor().dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true}));});
  assert.equal(latest,'thicken @clamps/string_clamp_v4.cadpad#string_clamp_fixed_jaw ');
  const chip=editor().querySelector('.req-chip');
  assert.equal(chip.textContent,'string_clamp_fixed_jaw');
  assert.equal(chip.dataset.kind,'part');
  assert.equal(chip.querySelector('.req-chip-type').dataset.icon,'cube','a part and a whole model have different icons');
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('a part row in the picker asks for its thumbnail and falls back to a cube',async()=>{
 const {module:{MentionTextarea,projectPartMentions},cleanup}=await load('../src/mention-textarea.tsx');
 const calls=[];
 const dom=setupDom(calls);
 const invoke=dom.window.__TAURI_INTERNALS__.invoke;
 dom.window.__TAURI_INTERNALS__.invoke=async(command,args)=>{
  if(command!=='connect_mesh_thumbnail')return invoke(command,args);
  calls.push({command,args});
  queueMicrotask(()=>args.channel.onmessage({error:'No published geometry'}));
  return '';
 };
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const items=projectPartMentions({entry:'clamps/string_clamp_v4.cadpad',label:'String clamp'},[{instance_id:'jaw_1',name:'fixed jaw'}]);
 items.push({kind:'file',path:'clamps/other.cadpad',thumbnail:'clamps/other.cadpad#$native'});
 // The picker closes when its value is empty, so the value has to follow the editor.
 function Harness(){
  const [value,setValue]=React.useState('');
  return React.createElement(MentionTextarea,{value,onValueChange:setValue,items,workspace:'ws-parts','aria-label':'Describe your model'});
 }
 const error=console.error;console.error=()=>{};
 try{
  await act(async()=>{root.render(React.createElement(Harness));});
  const editor=document.querySelector('[role=textbox]');
  await act(async()=>{
   editor.replaceChildren(document.createTextNode('@'));
   const range=document.createRange();range.selectNodeContents(editor.firstChild);range.collapse(false);
   dom.window.getSelection().removeAllRanges();dom.window.getSelection().addRange(range);
   editor.dispatchEvent(new dom.window.Event('input',{bubbles:true}));
  });
  await act(async()=>{await new Promise(resolve=>setTimeout(resolve,0));});
  assert.ok(calls.some(call=>call.command==='connect_mesh_thumbnail'&&call.args.path==='clamps/string_clamp_v4.cadpad#$native/jaw_1'));
  assert.ok(calls.some(call=>call.command==='connect_mesh_thumbnail'&&call.args.path==='clamps/other.cadpad#$native'),'a model file row asks for its preview too');
  const thumb=document.querySelector('.mention-option .mention-thumb');
  assert.ok(thumb.querySelector('svg'),'the cube replaces the spinner');
  assert.equal(thumb.querySelector('.model-opening-spinner'),null);
 }finally{
  console.error=error;
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});

test('a part mention of a model that is not open stays a chip',async()=>{
 const {module:{MentionTextarea},cleanup}=await load('../src/mention-textarea.tsx');
 const dom=setupDom();
 const {createRoot}=await import('react-dom/client');
 const root=createRoot(document.getElementById('root'));
 const value='thicken @clamps/string_clamp_v4.cadpad#M3%20screw, please';
 let changes=0;
 try{
  await act(async()=>{root.render(React.createElement(MentionTextarea,{value,onValueChange:()=>{changes++;},items:[{kind:'file',path:'door.py'}],'aria-label':'Describe your model'}));});
  const chip=document.querySelector('.req-chip');
  assert.equal(chip.textContent,'M3 screw');
  assert.equal(chip.dataset.kind,'part');
  assert.equal(chip.dataset.raw,'@clamps/string_clamp_v4.cadpad#M3%20screw');
  assert.equal(changes,0);
 }finally{
  await act(async()=>root.unmount());dom.window.close();await cleanup();
 }
});
