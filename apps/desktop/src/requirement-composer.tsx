import React,{useEffect,useId,useLayoutEffect,useMemo,useRef,useState} from 'react';
import {Channel} from '@tauri-apps/api/core';
import {connectNativeStream} from './native-stream';
import {createPortal} from 'react-dom';
import type {RequirementModel} from './requirements';
import {faceTargetOf,faceToken,parseTokens,pickWord,tokenFor,type PickGeometry} from './requirement-tokens';
import {MentionList,clampIndex,filterMentions,matchesMention,mentionPopupPosition,orderMentions,useMentionSelection,type MentionChoice} from './mention-list';
import {PART_FORMAT_ORDER,parsePartFile,partFileKey} from './part-files';

import {modelThumbnail} from './model-thumbnail';
import {chipFilePath,chipThumbnailPath,useChipPreview} from './chip-preview';

type Props={
  workspace?:string;
  id?:string;
  /** Plain string with `@[Label](entry#builder)` tokens. */
  value:string;
  onChange:(value:string)=>void;
  models:RequirementModel[];
  /** Published part names from the current built project, keyed to their model. */
  parts?:RequirementPart[];
  /** Models open in tabs; they list first until the user types a filter. */
  openModels?:RequirementModel['model'][];
  label:string;
  placeholder?:string;
  autoFocus?:boolean;
  /** Ctrl/Cmd+Enter. */
  onSubmit?:()=>void;
  /** Filled with the composer's handle, so faces picked on the canvas land in the text. */
  handle?:React.MutableRefObject<ComposerHandle|null>;
  /** The part and model each face letter was picked on, so its chip previews that part on hover. */
  pickedFaces?:Record<string,{part:string;model?:RequirementModel['model']}>;
};
/** A face picked on the canvas: `letter` as in the Assistant's references, `part` the part it lies on. */
export type FaceChipTarget={letter:string;part:string;geometry?:PickGeometry;faceId?:string;pickedFingerprint?:string;model?:RequirementModel['model'];
  /** Chip text, kept in the token; the part when absent. */
  label?:string};
export type ComposerHandle={
  /** Put chips for `faces` at `range` (the caret the user left), or at the end of the text. */
  insertFaces:(faces:FaceChipTarget[],range?:Range|null)=>void;
  /** Take the chips of these face letters out of the text. */
  removeFaces:(letters:string[])=>void;
};
type Mention={node:Text;start:number;end:number;query:string};
export type RequirementPart={model:RequirementModel['model'];modelLabel:string;name:string;detail?:string};
export type PickItem={kind:'model';item:RequirementModel;thumbnail?:RequirementModel['model']}|{kind:'part';item:RequirementPart};
type ModelRow={model:RequirementModel;label?:string;detail?:string;members?:RequirementModel['model'][]};
const exactRank=(path:string)=>{const parsed=parsePartFile(path);return parsed?.extension==='stl'?1:0;};

/**
 * Fold STL and STEP model entries for one part into a single suggestion row.
 * The requirement still targets one model, preferring exact STEP over mesh STL.
 */
function groupModelRows(models:RequirementModel[]):ModelRow[]{
  const groups=new Map<string,{models:RequirementModel[];formats:string[]}>();
  for(const item of models){
    const parsed=parsePartFile(item.model.entry),key=partFileKey(item.model.entry);
    if(!parsed||!key)continue;
    const group=groups.get(key)??{models:[],formats:[]};
    if(!group.models.some(existing=>existing.model.entry===item.model.entry&&existing.model.builder===item.model.builder))group.models.push(item);
    if(!group.formats.includes(parsed.format))group.formats.push(parsed.format);
    groups.set(key,group);
  }
  const seen=new Set<string>(),rows:ModelRow[]=[];
  for(const item of models){
    const parsed=parsePartFile(item.model.entry),key=partFileKey(item.model.entry);
    if(!parsed||!key){rows.push({model:item});continue;}
    if(seen.has(key))continue;
    seen.add(key);
    const group=groups.get(key)!;
    if(group.models.length===1){rows.push({model:item});continue;}
    const preferred=[...group.models].sort((a,b)=>exactRank(a.model.entry)-exactRank(b.model.entry))[0];
    const preferredFile=parsePartFile(preferred.model.entry)!;
    const formats=[...group.formats].sort((a,b)=>PART_FORMAT_ORDER.indexOf(a)-PART_FORMAT_ORDER.indexOf(b));
    rows.push({model:preferred,label:`${preferredFile.directory}${preferredFile.stem}`,detail:formats.join(' + '),members:group.models.map(item=>item.model)});
  }
  return rows;
}

const keyOf=(entry:string,builder:string)=>JSON.stringify([entry,builder]);

/** What a picked model or part becomes in requirement text. */
export function pickTarget(pick:PickItem){
  return pick.kind==='part'
    ?{label:`${pick.item.modelLabel} / ${pick.item.name}`,entry:pick.item.model.entry,builder:pick.item.model.builder,part:pick.item.name}
    :{label:pick.item.label,entry:pick.item.model.entry,builder:pick.item.model.builder};
}

/**
 * Every model (STL/STEP twins folded together) and published part as picker
 * rows. Models open in tabs carry a lower rank so they list first until the
 * user types. Used by the `@` composer.
 */
export function requirementChoices(models:RequirementModel[],parts:RequirementPart[],openModels:RequirementModel['model'][]=[]):{choice:MentionChoice;item:PickItem}[]{
  const openRank=(model:RequirementModel['model'])=>{
    let best=Number.MAX_SAFE_INTEGER;
    openModels.forEach((open,index)=>{if(keyOf(open.entry,open.builder)===keyOf(model.entry,model.builder))best=Math.min(best,index);});
    return best;
  };
  return [
    ...groupModelRows(models).map(row=>{
      const label=row.label??row.model.label,detail=row.detail??row.model.detail;
      const members=row.members??[row.model.model];
      const thumbnail=members.find(member=>parsePartFile(member.entry)?.extension==='stl');
      const search=[label,detail,...members.map(member=>member.entry)].join(' ');
      return {
        choice:{key:`${keyOf(row.model.model.entry,row.model.model.builder)}:model`,label,detail,search,rank:Math.min(...members.map(openRank))},
        item:{kind:'model' as const,item:row.model,...(thumbnail?{thumbnail}:{})},
      };
    }),
    ...parts.map(item=>({
      choice:{key:`${keyOf(item.model.entry,item.model.builder)}:part:${item.name}`,label:`${item.modelLabel} / ${item.name}`,detail:`Part in ${item.modelLabel}${item.detail?` · ${item.detail}`:''}`,rank:openRank(item.model)},
      item:{kind:'part' as const,item},
    })),
  ];
}
const isChip=(node:Node|null|undefined):node is HTMLElement=>node?.nodeType===1&&(node as HTMLElement).classList.contains('req-chip');
const isPad=(node:Node)=>(node as HTMLElement).dataset?.pad==='1';
const isFaceChip=(node:Node|null|undefined)=>isChip(node)&&!!node.dataset.face;

function makeFaceChip(face:FaceChipTarget){
  const chip=document.createElement('span');
  chip.className='req-chip req-face-chip';chip.setAttribute('contenteditable','false');
  const label=face.label??face.part;
  chip.dataset.face=face.letter;chip.dataset.label=label;
  if(face.faceId)chip.dataset.faceId=face.faceId;
  if(face.pickedFingerprint)chip.dataset.pickedFingerprint=face.pickedFingerprint;
  if(face.geometry&&face.geometry!=='face')chip.dataset.geometry=face.geometry;
  if(face.model){
    chip.dataset.entry=face.model.entry;chip.dataset.builder=face.model.builder;chip.dataset.part=face.part;chip.dataset.state='ok';
  }
  const word=pickWord(face.geometry);
  chip.title=`${word} ${face.letter} on ${label}`;
  chip.setAttribute('aria-label',`${word} ${face.letter} on ${label}`);
  // Reads as the thing that was picked, not a mention of its file: "Object A", then where it lies, muted.
  const letter=document.createElement('b');letter.className='reference-letter';letter.textContent=face.letter;
  const on=document.createElement('span');on.className='req-face-on';on.textContent=` on ${label.length>32?`${label.slice(0,31)}…`:label}`;
  chip.append(letter,document.createTextNode(word),on);
  return chip;
}

function makeChip(seg:{label:string;entry:string;builder:string;part?:string},models:RequirementModel[]){
  const chip=document.createElement('span');
  chip.className='req-chip';chip.setAttribute('contenteditable','false');
  chip.dataset.entry=seg.entry;chip.dataset.builder=seg.builder;
  if(seg.part)chip.dataset.part=seg.part;
  chip.dataset.label=seg.label;
  paintChip(chip,models);
  return chip;
}
/** Resolved chips show the model's current label; a model that left the project turns into a warning. */
function paintChip(chip:HTMLElement,models:RequirementModel[]){
  if(isFaceChip(chip))return;
  const found=models.find(item=>item.model.entry===chip.dataset.entry&&item.model.builder===chip.dataset.builder);
  const part=chip.dataset.part;
  if(found)chip.dataset.label=part?`${found.label} / ${part}`:found.label;
  const label=chip.dataset.label??'';
  chip.classList.toggle('unresolved',!found);
  chip.dataset.state=found?'ok':'missing';
  chip.title=found?(part?`Part ${part} in ${found.label}`:(found.detail??chip.dataset.entry??'')):`${label} is no longer in this project`;
  chip.setAttribute('aria-label',found?(part?`Part ${part} in ${found.label}`:`Model ${label}`):`Missing model ${label}`);
  // Inline chips cannot use CSS ellipsis, so keep very long labels from spilling
  // out of the editor; serialization still uses the full dataset label.
  const text=found?label:`${label} (missing)`;
  chip.textContent=text.length>48?`${text.slice(0,47)}…`:text;
}

/** Text becomes text nodes with a <br> per newline, so every line break is explicit. */
function textNodes(text:string):Node[]{
  const nodes:Node[]=[];
  text.split('\n').forEach((line,index)=>{
    if(index)nodes.push(document.createElement('br'));
    if(line)nodes.push(document.createTextNode(line));
  });
  return nodes;
}
/** A face picked this session uses its pick; saved text carries its part in the token, or (older text) only its label. */
function faceChipFor(seg:{letter:string;label:string;geometry?:PickGeometry;faceId?:string;pickedFingerprint?:string;target?:{entry:string;builder:string;part?:string}},models:RequirementModel[],pickedFaces:NonNullable<Props['pickedFaces']>):FaceChipTarget{
  const geometry=seg.geometry??'face';
  const picked=pickedFaces[seg.letter];
  if(picked)return {letter:seg.letter,label:seg.label,geometry,part:picked.part,model:picked.model,...(seg.faceId?{faceId:seg.faceId,pickedFingerprint:seg.pickedFingerprint}:{})};
  if(seg.target)return {letter:seg.letter,label:seg.label,geometry,part:seg.target.part??seg.label,model:{entry:seg.target.entry,builder:seg.target.builder},...(seg.faceId?{faceId:seg.faceId,pickedFingerprint:seg.pickedFingerprint}:{})};
  const found=faceTargetOf(seg.label,models.map(item=>item.model));
  return {letter:seg.letter,label:seg.label,geometry,part:found?.part??seg.label,model:found?.model,...(seg.faceId?{faceId:seg.faceId,pickedFingerprint:seg.pickedFingerprint}:{})};
}
const nodesFor=(text:string,models:RequirementModel[],pickedFaces:NonNullable<Props['pickedFaces']>={})=>parseTokens(text).flatMap(seg=>seg.kind==='text'?textNodes(seg.text):seg.kind==='face'?[makeFaceChip(faceChipFor(seg,models,pickedFaces))]:[makeChip(seg,models)]);

function serialize(root:Node):string{
  let out='';
  for(const child of Array.from(root.childNodes)){
    if(child.nodeType===Node.TEXT_NODE)out+=(child.textContent??'').replace(/ /g,' ');
    else if(isChip(child)&&child.dataset.face){
      const {entry,builder,part}=child.dataset;
      const geometry=child.dataset.geometry==='edge'||child.dataset.geometry==='object'?child.dataset.geometry:undefined;
      out+=faceToken({label:child.dataset.label??'',letter:child.dataset.face,geometry,faceId:child.dataset.faceId,pickedFingerprint:child.dataset.pickedFingerprint,target:entry&&builder?{entry,builder,part}:undefined});
    }
    else if(isChip(child))out+=tokenFor({label:child.dataset.label??'',entry:child.dataset.entry??'',builder:child.dataset.builder??'',part:child.dataset.part});
    else if(child.nodeName==='BR'){if(!isPad(child))out+='\n';}
    else if(child.nodeType===1){
      // Browsers may wrap lines in blocks; flatten them to newlines.
      if(out&&!out.endsWith('\n'))out+='\n';
      out+=serialize(child);
    }
  }
  return out;
}

export function partThumbnail(source:{item:PickItem},workspace?:string){
  const target=source.item;
  const {entry,builder}=target.kind==='model'&&target.thumbnail?target.thumbnail:target.item.model;
  return modelThumbnail(entry,builder,workspace,target.kind==='part'?target.item.name:undefined);
}

export function RequirementComposer({workspace,id,value,onChange,models,parts=[],openModels=[],label,placeholder,autoFocus,onSubmit,handle,pickedFaces={}}:Props){
  const hasPython=models.some(item=>item.model.entry.endsWith('.py'));
  useEffect(()=>{
    if(workspace&&hasPython)return connectNativeStream('prepare_thumbnail_runtime',new Channel(),()=>{});
  },[workspace,hasPython]);
  const base=useId().replace(/:/g,'');
  const inputId=id??`composer-${base}`,listId=`${inputId}-list`,hintId=`${inputId}-hint`;
  const editor=useRef<HTMLDivElement>(null);
  const lastValue=useRef<string|null>(null);
  const dismissed=useRef<{node:Node;start:number}|null>(null);
  const [mention,setMention]=useState<Mention|null>(null);
  const [empty,setEmpty]=useState(!value);
  const [position,setPosition]=useState<React.CSSProperties>({});

  const stlByKey=useMemo(()=>{
    const map=new Map<string,RequirementModel['model']>();
    for(const item of models){
      if(item.model.builder!=='$file')continue;
      const parsed=parsePartFile(item.model.entry),key=partFileKey(item.model.entry);
      if(parsed?.extension==='stl'&&key&&!map.has(key))map.set(key,item.model);
    }
    return map;
  },[models]);

  const preview=useChipPreview(workspace);
  /** Model, part and face chips preview their model or part, like the `@` picker rows. */
  function hoverChip(event:React.MouseEvent){
    const target=(event.target as HTMLElement|null)?.closest?.('.req-chip');
    if(!isChip(target)||target.dataset.state!=='ok'){preview.hide();return;}
    const {entry,builder,part}=target.dataset;
    if(!entry||!builder)return;
    const key=builder==='$file'?partFileKey(entry):null;
    const fast=key?stlByKey.get(key):undefined;
    preview.show(target,chipThumbnailPath(fast?{...fast,part}:{entry,builder,part}),chipFilePath(target));
  }

  const query=mention?.query??'';
  // Each row keeps its source item so the list can render labels while selection
  // still yields the model or part that produced it.
  const all=useMemo(()=>requirementChoices(models,parts,openModels),[models,parts,openModels]);
  const byKey=useMemo(()=>new Map(all.map(source=>[source.choice.key,source.item])),[all]);
  const open=!!mention;
  const choices=useMemo<MentionChoice[]>(()=>{
    if(!open)return [];
    const filtered=filterMentions(all.map(source=>source.choice),query);
    return orderMentions(filtered,query).map(choice=>({
      ...choice,icon:partThumbnail({item:byKey.get(choice.key)!},workspace)
    }));
  },[open,all,byKey,query,workspace]);
  const {active,selected,move,hover,reset}=useMentionSelection(choices.length);

  const activeIndex=clampIndex(active,choices.length);
  const optionId=(index:number)=>`${inputId}-option-${index}`;
  const pick=(choice:MentionChoice)=>byKey.get(choice.key);
  function chooseChoice(choice:MentionChoice){const item=pick(choice);if(item)chooseMany([item]);}
  function chooseChoices(list:MentionChoice[]){chooseMany(list.map(pick).filter((item):item is PickItem=>!!item));}
  function mentionMatches(query:string){
    return all.some(source=>matchesMention(source.choice,query));
  }

  /** Keep a spare <br> after a trailing newline: browsers do not draw an empty last line otherwise. */
  function padTrailing(root:HTMLElement){
    root.querySelectorAll(':scope>br[data-pad]').forEach(node=>node.remove());
    // WebKit's insertNode at the end of a text node leaves an empty text node after the
    // break. That node is lastChild, so the spare <br> was never added and the first
    // Shift+Enter drew no new line.
    const selection=window.getSelection();
    let caretOnTrailingBreak=false;
    while(root.lastChild?.nodeType===Node.TEXT_NODE&&!(root.lastChild.textContent??'')){
      if(selection?.anchorNode===root.lastChild)caretOnTrailingBreak=true;
      root.lastChild.remove();
    }
    // insertAt places the caret with setStartAfter(br), so anchorNode is the parent at
    // offset past the break — not the empty text node. Detect that too; WebKit keeps the
    // caret painted on the previous line until selection is re-applied before the pad.
    if(!caretOnTrailingBreak&&selection?.isCollapsed&&root.lastChild?.nodeName==='BR'&&selection.anchorNode===root&&selection.anchorOffset>=root.childNodes.length){
      caretOnTrailingBreak=true;
    }
    if(root.lastChild?.nodeName==='BR'){
      const pad=document.createElement('br');pad.dataset.pad='1';root.append(pad);
      if(caretOnTrailingBreak&&selection){
        const range=document.createRange();range.setStartBefore(pad);range.collapse(true);
        selection.removeAllRanges();selection.addRange(range);
      }
    }
  }
  function fill(root:HTMLElement,text:string){
    root.replaceChildren(...nodesFor(text,models,pickedFaces));padTrailing(root);
  }

  // The DOM is the source of truth while typing; an outside change (reset, seed) rebuilds it.
  useLayoutEffect(()=>{
    const root=editor.current;if(!root||value===lastValue.current)return;
    preview.hide();fill(root,value);lastValue.current=value;setEmpty(!value);
  },[value]);
  useEffect(()=>{
    const root=editor.current;if(!root)return;
    root.querySelectorAll<HTMLElement>('.req-chip').forEach(chip=>paintChip(chip,models));
    const next=serialize(root);
    if(next!==lastValue.current){lastValue.current=next;onChange(next);}
  },[models]);
  useEffect(()=>{
    const root=editor.current;
    if(!autoFocus||!root)return;
    root.focus();
    const range=document.createRange();
    range.selectNodeContents(root);
    range.collapse(false);
    const selection=window.getSelection();
    selection?.removeAllRanges();selection?.addRange(range);
  },[]);

  function place(){
    const root=editor.current;if(!root)return;
    setPosition(mentionPopupPosition(root.getBoundingClientRect(),{minWidth:420}));
  }
  useEffect(()=>{
    if(!open)return;
    place();
    const reposition=()=>place();
    window.addEventListener('resize',reposition);
    window.addEventListener('scroll',reposition,true);
    return()=>{window.removeEventListener('resize',reposition);window.removeEventListener('scroll',reposition,true);};
  },[open]);

  function emit(){
    const root=editor.current;if(!root)return;
    if(!root.querySelector('.req-chip,br:not([data-pad])')&&!(root.textContent??''))root.replaceChildren();
    else padTrailing(root);
    const next=serialize(root);
    setEmpty(!next);
    if(next!==lastValue.current){lastValue.current=next;onChange(next);}
  }

  function detect(){
    const root=editor.current,selection=window.getSelection();
    if(!root||!selection||!selection.rangeCount||!selection.isCollapsed||!root.contains(selection.anchorNode)){setMention(null);return;}
    const node=selection.anchorNode;
    if(!node||node.nodeType!==Node.TEXT_NODE){setMention(null);dismissed.current=null;return;}
    const offset=selection.anchorOffset;
    const text=(node.textContent??'').slice(0,offset);
    const match=/(^|[\s ])@([^@\[\]()\r\n]*)$/.exec(text);
    if(!match){setMention(null);dismissed.current=null;return;}
    const start=text.length-match[2].length-1,nextQuery=match[2],trimmed=nextQuery.trim();
    // Spaces are part of the query ("@v5 fra"), but a multi-word query that no
    // longer matches anything ends the mention instead of lingering forever.
    const closes=!trimmed?nextQuery.length>0:trimmed.includes(' ')&&!mentionMatches(trimmed);
    if(closes){setMention(null);dismissed.current=null;return;}
    if(dismissed.current&&dismissed.current.node===node&&dismissed.current.start===start){setMention(null);return;}
    if(mention?.node===node&&mention.start===start&&mention.end===offset&&mention.query===nextQuery)return;
    setMention({node:node as Text,start,end:offset,query:nextQuery});
    reset();
  }
  useEffect(()=>{
    document.addEventListener('selectionchange',detect);
    return()=>document.removeEventListener('selectionchange',detect);
  },[detect]);

  /** Replace `range` with `nodes`, leaving the caret after them. */
  function insertAt(range:Range,nodes:Node[]){
    range.deleteContents();
    const fragment=document.createDocumentFragment();
    fragment.append(...nodes);
    const tail=fragment.lastChild;
    range.insertNode(fragment);
    if(tail){
      const after=document.createRange();after.setStartAfter(tail);after.collapse(true);
      const selection=window.getSelection();selection?.removeAllRanges();selection?.addRange(after);
    }
  }

  if(handle)handle.current={
    insertFaces(faces,range){
      const root=editor.current;if(!root||!faces.length)return;
      const chips=Array.from(root.querySelectorAll<HTMLElement>('.req-face-chip'));
      const added=faces.filter(face=>{
        const previous=chips.find(chip=>chip.dataset.face===face.letter);
        if(!previous)return true;
        previous.replaceWith(makeFaceChip(face));
        return false;
      });
      if(!added.length){emit();return;}
      let at=range&&root.contains(range.commonAncestorContainer)?range.cloneRange():null;
      if(!at){
        at=document.createRange();at.selectNodeContents(root);
        if(root.lastChild&&root.lastChild.nodeName==='BR'&&isPad(root.lastChild))at.setEndBefore(root.lastChild);
        at.collapse(false);
      }
      // A chip never runs into the word before it; the space after gives the caret somewhere to rest.
      const {startContainer:container,startOffset:offset}=at;
      const text=container.nodeType===Node.TEXT_NODE?container.textContent:null;
      const before=text===null?container.childNodes[offset-1]?.textContent??'':text.slice(0,offset);
      const after=text===null?container.childNodes[offset]?.textContent??'':text.slice(offset);
      const nodes:Node[]=before&&!/\s$/.test(before)?[document.createTextNode(' ')]:[];
      added.forEach((face,index)=>{
        nodes.push(makeFaceChip(face));
        if(index<added.length-1||!/^\s/.test(after))nodes.push(document.createTextNode(' '));
      });
      insertAt(at,nodes);
      emit();
    },
    removeFaces(letters){
      const root=editor.current;if(!root||!letters.length)return;
      root.querySelectorAll<HTMLElement>('.req-face-chip').forEach(chip=>{
        if(!letters.includes(chip.dataset.face??''))return;
        const next=chip.nextSibling;
        if(next?.nodeType===Node.TEXT_NODE&&(next.textContent??'').startsWith(' '))next.textContent=(next.textContent??'').slice(1);
        chip.remove();
      });
      emit();
    },
  };

  function chooseMany(picks:PickItem[]){
    const current=mention;if(!current||!picks.length)return;
    const range=document.createRange();
    range.setStart(current.node,current.start);range.setEnd(current.node,current.end);
    // The space after each chip gives the caret a text position to rest in.
    const nodes=picks.flatMap(choice=>[makeChip(pickTarget(choice),models),document.createTextNode(' ')]);
    insertAt(range,nodes);
    setMention(null);dismissed.current=null;emit();
  }

  /** The chip directly before (or after) a collapsed caret, if any. */
  function adjacentChip(forward:boolean):HTMLElement|null{
    const selection=window.getSelection();
    if(!selection||!selection.rangeCount||!selection.isCollapsed)return null;
    const node=selection.anchorNode,offset=selection.anchorOffset;
    if(!node)return null;
    let neighbour:Node|null;
    if(node.nodeType===Node.TEXT_NODE){
      const length=(node.textContent??'').length;
      if(!forward&&offset===0)neighbour=node.previousSibling;
      else if(forward&&offset===length)neighbour=node.nextSibling;
      else return null;
    }else neighbour=forward?node.childNodes[offset]??null:node.childNodes[offset-1]??null;
    while(neighbour&&neighbour.nodeType===Node.TEXT_NODE&&!(neighbour.textContent??'')){
      neighbour=forward?neighbour.nextSibling:neighbour.previousSibling;
    }
    return isChip(neighbour)?neighbour:null;
  }

  function onKeyDown(event:React.KeyboardEvent<HTMLDivElement>){
    if(event.nativeEvent.isComposing)return;
    if(open&&choices.length){
      if(event.key==='ArrowDown'){event.preventDefault();move(1,event.shiftKey);return;}
      if(event.key==='ArrowUp'){event.preventDefault();move(-1,event.shiftKey);return;}
      if((event.key==='Enter'||event.key==='Tab')&&!event.shiftKey&&activeIndex>=0){
        event.preventDefault();
        const picks=[...selected].sort((a,b)=>a-b).map(index=>choices[index]).filter((choice):choice is MentionChoice=>!!choice);
        if(picks.length)chooseChoices(picks);
        return;
      }
    }
    if(open&&event.key==='Escape'){
      event.preventDefault();event.stopPropagation();
      if(mention)dismissed.current={node:mention.node,start:mention.start};
      setMention(null);return;
    }
    if(event.key==='Enter'){
      event.preventDefault();
      if(!event.shiftKey){onSubmit?.();return;}
      const selection=window.getSelection();
      if(selection?.rangeCount){
        const br=document.createElement('br');
        insertAt(selection.getRangeAt(0),[br]);
        emit();
        // Re-apply after padTrailing: WebKit can leave the caret on the previous line even
        // when the DOM selection already sits after the break / before the spare pad.
        if(br.isConnected){
          const after=document.createRange();
          if(br.nextSibling&&isPad(br.nextSibling))after.setStartBefore(br.nextSibling);
          else after.setStartAfter(br);
          after.collapse(true);
          selection.removeAllRanges();selection.addRange(after);
        }
      }else emit();
      return;
    }
    if((event.key==='Backspace'||event.key==='Delete')&&!event.metaKey&&!event.altKey&&!event.ctrlKey){
      const chip=adjacentChip(event.key==='Delete');
      if(chip){
        event.preventDefault();
        const range=document.createRange();range.setStartBefore(chip);range.collapse(true);
        chip.remove();
        const selection=window.getSelection();selection?.removeAllRanges();selection?.addRange(range);
        emit();detect();
      }
    }
  }

  function onPaste(event:React.ClipboardEvent<HTMLDivElement>){
    event.preventDefault();
    const text=event.clipboardData.getData('text/plain').replace(/\r\n?/g,'\n');
    const selection=window.getSelection();
    if(!text||!selection?.rangeCount)return;
    insertAt(selection.getRangeAt(0),nodesFor(text,models,pickedFaces));emit();
  }
  // Copy a selection as tokens, so pasting elsewhere (or back) keeps the chips.
  function onCopy(event:React.ClipboardEvent<HTMLDivElement>){
    const selection=window.getSelection();
    if(!selection?.rangeCount||selection.isCollapsed)return;
    const holder=document.createElement('div');holder.append(selection.getRangeAt(0).cloneContents());
    event.clipboardData.setData('text/plain',serialize(holder));event.preventDefault();
  }
  function onCut(event:React.ClipboardEvent<HTMLDivElement>){
    onCopy(event);
    const selection=window.getSelection();
    if(selection?.rangeCount&&!selection.isCollapsed){selection.getRangeAt(0).deleteContents();emit();}
  }

  return <div className="req-composer">
    <label id={`${inputId}-label`} onClick={()=>editor.current?.focus()}>{label}</label>
    <div className="req-editor-wrap">
      <div ref={editor} id={inputId} className="req-editor" role="textbox" aria-multiline="true" aria-labelledby={`${inputId}-label`}
        aria-haspopup="listbox" aria-expanded={open} aria-controls={open?listId:undefined} aria-autocomplete="list"
        aria-activedescendant={open&&choices.length&&activeIndex>=0?optionId(activeIndex):undefined}
        contentEditable suppressContentEditableWarning spellCheck data-empty={empty||undefined} data-placeholder={placeholder}
        onMouseOver={hoverChip} onMouseLeave={preview.hide} onKeyDownCapture={preview.hide}
        tabIndex={0} onInput={()=>{emit();detect();}} onKeyDown={onKeyDown} onPaste={onPaste} onCopy={onCopy} onCut={onCut}
        onBlur={()=>{setMention(null);dismissed.current=null;}}/>
      {!open&&preview.node}
      {open&&createPortal(<MentionList id={listId} label="Models and parts in this project" choices={choices} activeIndex={activeIndex} optionId={optionId}
        className="req-picker" optionClass="req-option" activeClass="on" onMouseDown={event=>event.preventDefault()}
        style={position} selected={selected} onHover={hover} onChoose={chooseChoice}
        empty={<div className="req-picker-empty" role="status">{models.length||parts.length?'No matching model or part':'No models in this project'}</div>}/>,document.body)}
    </div>
  </div>;
}
