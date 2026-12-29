import React,{useEffect,useId,useLayoutEffect,useRef,useState} from 'react';
import {Channel} from '@tauri-apps/api/core';
import {createPortal} from 'react-dom';
import {connectNativeStream} from './native-stream';
import {Icon} from './ui';
import {clearLeftoverBreak,MentionList,clampIndex,filterMentions,matchesMention,mentionPopupPosition,orderMentions,useMentionSelection,type MentionChoice} from './mention-list';
import {PART_FORMAT_ORDER,parsePartFile,partFileKey,partFileRank} from './part-files';
import {PickerThumbnail,thumbnailPath} from './model-thumbnail';
import {chipFilePath,useChipPreview} from './chip-preview';
import {matchSlashCommands,slashQuery,type SlashCommand} from './slash-commands';
import {MENTION_DRAG_TYPE,readMentionDrag} from './mention-drag';

const byName=new Intl.Collator(undefined,{sensitivity:'base'}).compare;

function normalize(path:string){
  return path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
}

/** Distinct project-relative files, sorted for the mention list. */
export function projectFiles(files:string[]=[]):string[]{
  return [...new Set(files.map(normalize).filter(path=>path&&path!=='.'&&path!=='..'))].sort(byName);
}

/** Distinct project-relative folders that contain indexed files, parents before children. */
export function projectFolders(files:string[]=[]):string[]{
  const folders=new Set<string>();
  for(const path of projectFiles(files)){
    const parts=path.split('/');
    if(parts.length<2)continue;
    parts.pop();
    let prefix='';
    for(const part of parts){
      if(!part||part==='.'||part==='..')continue;
      prefix=prefix?`${prefix}/${part}`:part;
      folders.add(prefix);
    }
  }
  return [...folders].sort(byName);
}

export type MentionItem={kind:'folder'|'file'|'model'|'step'|'part';path:string;label?:string;note?:string;detail?:string;paths?:string[];thumbnail?:string};
export type ProjectModelEntry={entry:string;builder:string;label:string};

function chipThumbnail(item:MentionItem):string|undefined{
  if(item.thumbnail)return item.thumbnail;
  if(item.kind!=='file')return undefined;
  return (item.paths??[item.path]).find(path=>parsePartFile(path)?.extension==='stl');
}

/** Shorthand chip label for an embedded file, model, or folder (basename, with full path in tooltip). */
export function mentionShortLabel(item:MentionItem):string{
  if((item.kind==='model'||item.kind==='step'||item.kind==='part')&&item.label)return item.label;
  const source=item.label??item.path;
  return source.split('/').at(-1)||source;
}

/** Picker row: the model, file, or folder name, with its source file or directory on the line below. */
function mentionLines(item:MentionItem){
  if(item.note!==undefined)return {label:item.label??item.path,note:item.note||undefined};
  const full=item.label??item.path;
  const slash=full.lastIndexOf('/');
  if(slash<0)return {label:full};
  return {label:full.slice(slash+1),note:full.slice(0,slash)};
}

/** Python-based model entries (`entry#builder`) for the mention list. Standalone model files stay in `projectFileMentions`. */
export function projectModelMentions(models:ProjectModelEntry[]=[]):MentionItem[]{
  const seen=new Set<string>();
  const items:MentionItem[]=[];
  for(const model of models){
    const entry=normalize(model.entry);
    const builder=model.builder.trim();
    if(!entry||!builder||builder==='$file')continue;
    const path=`${entry}#${builder}`;
    if(seen.has(path))continue;
    seen.add(path);
    items.push({kind:'model',path,label:model.label||builder,note:entry,detail:'model',thumbnail:path});
  }
  return items.sort((a,b)=>byName(a.label??a.path,b.label??b.path)||byName(a.path,b.path));
}

/** A mention ends at whitespace or `@` and sheds trailing punctuation, so those are percent-encoded in a part name. */
function encodePart(part:string){
  const hex=(text:string)=>[...text].map(char=>`%${char.charCodeAt(0).toString(16).toUpperCase().padStart(2,'0')}`).join('');
  return part.replace(/[\s@%#]/g,char=>encodeURIComponent(char)).replace(/[.,:;)?!\/]+$/,hex);
}

/** Parts of the open model: `entry#part` for model files, `entry#builder/part` for Python builders. */
export function projectPartMentions(model:{entry:string;builder?:string;label:string}|undefined,parts:{instance_id:string;name:string}[]=[]):MentionItem[]{
  const entry=model?normalize(model.entry):'';
  if(!model||!entry)return [];
  const builder=model.builder?.trim();
  const native=/\.cadpad$/i.test(entry);
  const prefix=!builder||builder==='$file'||native?`${entry}#`:`${entry}#${builder}/`;
  // Thumbnails are keyed by instance id under the publishing builder; a mesh file is its own preview.
  const publisher=native?'$native':builder==='$file'?undefined:builder;
  const counts=new Map<string,number>();
  for(const part of parts)counts.set(part.name,(counts.get(part.name)??0)+1);
  const seen=new Set<string>();
  const items:MentionItem[]=[];
  for(const {instance_id,name} of parts){
    const unique=!!name&&counts.get(name)===1;
    const path=`${prefix}${encodePart(unique?name:instance_id)}`;
    if(seen.has(path))continue;
    seen.add(path);
    const label=unique||name===instance_id?name:name?`${name} (${instance_id})`:instance_id;
    const thumbnail=publisher?thumbnailPath(entry,publisher,instance_id):/\.stl$/i.test(entry)?entry:undefined;
    items.push({kind:'part',path,label,note:model.label,detail:'part',...(thumbnail?{thumbnail}:{})});
  }
  return items.sort((a,b)=>byName(a.label??a.path,b.label??b.path)||byName(a.path,b.path));
}

/**
 * File rows for the mention list. `part.stl` and `part.step` are two exports of
 * the same part, so they become one row (detail "STL + STEP") that inserts both
 * paths when picked.
 */
export function projectFileMentions(files:string[]=[]):MentionItem[]{
  const groups=new Map<string,{files:string[];formats:string[]}>();
  const items:MentionItem[]=[];
  for(const path of projectFiles(files)){
    const parsed=parsePartFile(path);
    const key=partFileKey(path);
    if(!parsed||!key){items.push({kind:'file',path});continue;}
    const group=groups.get(key)??{files:[],formats:[]};
    if(!group.files.includes(path))group.files.push(path);
    if(!group.formats.includes(parsed.format))group.formats.push(parsed.format);
    groups.set(key,group);
  }
  for(const group of groups.values()){
    const ordered=[...group.files].sort((a,b)=>partFileRank(a)-partFileRank(b)||byName(a,b));
    if(ordered.length===1){items.push({kind:'file',path:ordered[0]});continue;}
    const preferred=parsePartFile(ordered[0])!;
    const formats=[...group.formats].sort((a,b)=>PART_FORMAT_ORDER.indexOf(a)-PART_FORMAT_ORDER.indexOf(b));
    items.push({kind:'file',path:ordered[0],paths:ordered,label:`${preferred.directory}${preferred.stem}`,detail:formats.join(' + ')});
  }
  return items.sort((a,b)=>byName(a.label??a.path,b.label??b.path));
}

const isChip=(node:Node|null|undefined):node is HTMLElement=>node?.nodeType===1&&(node as HTMLElement).classList.contains('req-chip');
const isPad=(node:Node)=>(node as HTMLElement).dataset?.pad==='1';

const CHIP_ICON_PATHS:Record<string,string[]>={
  folder:['M3 7V4h6l2 3h10v13H3Z'],
  file:['M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9Z','M14 3v6h6'],
  cube:['M12 3 3 8v9l9 5 9-5V8Z','m3 8 9 5 9-5','M12 13v9','m7.5 5.5 9 5'],
  model:['M2.97 12.92A2 2 0 0 0 2 14.63v3.24a2 2 0 0 0 .97 1.71l3 1.8a2 2 0 0 0 2.06 0L12 19v-5.5l-5-3-4.03 2.42Z','m7 16.5-4.74-2.85','m7 16.5 5-3','M7 16.5v5.17','M12 13.5V19l3.97 2.38a2 2 0 0 0 2.06 0l3-1.8a2 2 0 0 0 .97-1.71v-3.24a2 2 0 0 0-.97-1.71L17 10.5l-5 3Z','m17 16.5-5-3','m17 16.5 4.74-2.85','M17 16.5v5.17','M7.97 4.42A2 2 0 0 0 7 6.13v4.37l5 3 5-3V6.13a2 2 0 0 0-.97-1.71l-3-1.8a2 2 0 0 0-2.06 0l-3 1.8Z','M12 8 7.26 5.15','m12 8 4.74-2.85','M12 13.5V8'],
  image:['M3 5h18v14H3Z','M10 9.5a1.5 1.5 0 1 0-3 0 1.5 1.5 0 0 0 3 0','m21 15-5-5-11 9'],
  step:['M9 5H6a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-3','M9 2h6v5H9Z','m8 14 3 3 5-6'],
  close:['m6 6 12 12','M18 6 6 18'],
};
const MESH_EXT=new Set(['stl','step','stp']);
const IMAGE_EXT=new Set(['png','jpg','jpeg','gif','webp','svg']);

function fileExtension(path:string){
  const name=path.split('/').pop()??path;
  const dot=name.lastIndexOf('.');
  return dot>0?name.slice(dot+1).toLowerCase():'';
}

/** Folder, model/mesh, image, or plain file — the mark shown beside an embedded chip. */
function chipIconName(item:MentionItem){
  if(item.kind==='folder')return 'folder';
  if(item.kind==='step')return 'step';
  // As in Explorer: stacked boxes for a whole model, one cube for a part.
  if(item.kind==='model')return 'model';
  if(item.kind==='part')return 'cube';
  const extensions=(item.paths??[item.path]).map(fileExtension);
  if(extensions.some(extension=>MESH_EXT.has(extension)))return 'cube';
  if(extensions.some(extension=>IMAGE_EXT.has(extension)))return 'image';
  return 'file';
}

function chipSvg(name:string,stroke:string){
  const svg=document.createElementNS('http://www.w3.org/2000/svg','svg');
  svg.setAttribute('width','12');svg.setAttribute('height','12');svg.setAttribute('viewBox','0 0 24 24');
  svg.setAttribute('fill','none');svg.setAttribute('stroke','currentColor');svg.setAttribute('stroke-width',stroke);
  svg.setAttribute('stroke-linecap','round');svg.setAttribute('stroke-linejoin','round');svg.setAttribute('aria-hidden','true');
  for(const d of CHIP_ICON_PATHS[name]){
    const path=document.createElementNS('http://www.w3.org/2000/svg','path');
    path.setAttribute('d',d);svg.append(path);
  }
  return svg;
}

function makeChip(item:MentionItem){
  const chip=document.createElement('span');
  const paths=item.paths??[item.path];
  const label=mentionShortLabel(item);
  const shown=label.length>48?`${label.slice(0,47)}…`:label;
  const icon=chipIconName(item);
  chip.className=item.kind==='folder'?'req-chip folder-chip':'req-chip';
  chip.setAttribute('contenteditable','false');
  chip.dataset.raw=paths.map(path=>`@${path}`).join(' ');
  chip.dataset.kind=item.kind;
  chip.dataset.path=item.path;
  const thumbnail=chipThumbnail(item);
  if(thumbnail)chip.dataset.thumbnail=thumbnail;
  chip.title=item.kind==='step'?label:paths.join(' · ');
  chip.setAttribute('aria-label',item.kind==='step'?`Plan ${label}`:item.kind==='folder'?`Folder ${item.path}`:item.kind==='model'?`Model ${shown} (${item.path})`:item.kind==='part'?`Part ${shown} (${item.path})`:`File ${paths.join(', ')}`);
  const mark=document.createElement('span');
  mark.className='req-chip-mark';
  const type=document.createElement('span');
  type.className='req-chip-type';
  type.dataset.icon=icon;
  type.setAttribute('aria-hidden','true');
  type.append(chipSvg(icon,'1.75'));
  const remove=document.createElement('button');
  remove.type='button';
  remove.className='req-chip-remove';
  remove.tabIndex=-1;
  remove.setAttribute('contenteditable','false');
  remove.setAttribute('aria-label',`Remove ${shown}`);
  remove.append(chipSvg('close','2.25'));
  mark.append(type,remove);
  chip.append(mark,document.createTextNode(shown));
  return chip;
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

/**
 * Scroll the editor so a caret placed by script is visible; browsers only do this for native
 * typing. The caret sits between nodes here, where a collapsed range has no box in WebKit, so
 * its line is measured from the neighbouring node.
 */
function revealCaret(root:HTMLElement|null){
  const selection=window.getSelection();
  if(!root||!selection?.rangeCount||root.scrollHeight<=root.clientHeight)return;
  const caret=selection.getRangeAt(0),{startContainer:node,startOffset:offset}=caret;
  if(!root.contains(node))return;
  let rect:DOMRect|undefined;
  if(node.nodeType===Node.TEXT_NODE)rect=caret.getClientRects()[0];
  else{
    const blank=(item:Node|null)=>item?.nodeType===Node.TEXT_NODE&&!item.textContent;
    let next:Node|null=node.childNodes[offset]??null,previous:Node|null=node.childNodes[offset-1]??null;
    while(next&&blank(next))next=next.nextSibling;
    while(previous&&blank(previous))previous=previous.previousSibling;
    const rects=(item:Node)=>{
      if(item instanceof Element)return [...item.getClientRects()];
      const range=document.createRange();range.selectNodeContents(item);return [...range.getClientRects()];
    };
    rect=next?rects(next)[0]:previous?rects(previous).at(-1):undefined;
  }
  if(!rect)return;
  const box=root.getBoundingClientRect(),style=getComputedStyle(root);
  const top=box.top+root.clientTop+(parseFloat(style.paddingTop)||0);
  const bottom=box.top+root.clientTop+root.clientHeight-(parseFloat(style.paddingBottom)||0);
  if(rect.bottom>bottom)root.scrollTop+=Math.ceil(rect.bottom-bottom);
  else if(rect.top<top)root.scrollTop-=Math.ceil(top-rect.top);
}

/** A part of a model file that is no longer open is not listed, but its mention stays a chip. */
function unlistedPart(path:string):MentionItem|undefined{
  if(!/\.cadpad#[^#]+$/i.test(path))return undefined;
  let label=path.slice(path.lastIndexOf('#')+1);
  try{label=decodeURIComponent(label);}catch{/* keep the text as typed */}
  return {kind:'part',path,label};
}

/** Parse plain text with `@path` mentions into text nodes and inline shorthand chips. */
function nodesFor(text:string,items:MentionItem[]):Node[]{
  if(!text)return [];
  if(!items.length)return textNodes(text);
  const groupedByFirst=new Map<string,MentionItem>();
  const singleByPath=new Map<string,MentionItem>();
  for(const item of items){
    if(item.paths&&item.paths.length>1){
      groupedByFirst.set(normalize(item.paths[0]),item);
      for(const path of item.paths){
        const key=normalize(path);
        if(!singleByPath.has(key))singleByPath.set(key,{kind:item.kind,path});
      }
    }else{
      singleByPath.set(normalize(item.path),item);
    }
  }
  const nodes:Node[]=[];
  const pattern=/(^|[\s\n])@([^\s@]+)/g;
  let last=0,match:RegExpExecArray|null;
  while((match=pattern.exec(text))){
    const prefix=match[1],rawToken=match[2];
    const atStart=match.index+prefix.length;
    if(atStart<last)continue;
    const clean=rawToken.replace(/[.,:;)?!]+$/,'');
    const trailing=rawToken.slice(clean.length);
    const normalized=clean?normalize(clean):'';
    if(!normalized)continue;
    if(!trailing){
      const group=groupedByFirst.get(normalized);
      if(group?.paths){
        const expected=group.paths.map(path=>`@${path}`).join(' ');
        const end=atStart+expected.length;
        const after=text.slice(end,end+1);
        if(text.startsWith(expected,atStart)&&(!after||/[\s\n.,:;)?!]/.test(after))){
          if(atStart>last)nodes.push(...textNodes(text.slice(last,atStart)));
          nodes.push(makeChip(group));
          last=end;
          pattern.lastIndex=end;
          continue;
        }
      }
    }
    const found=singleByPath.get(normalized)??unlistedPart(normalized);
    if(!found)continue;
    if(atStart>last)nodes.push(...textNodes(text.slice(last,atStart)));
    nodes.push(makeChip(found));
    if(trailing)nodes.push(...textNodes(trailing));
    last=match.index+match[0].length;
  }
  if(last<text.length)nodes.push(...textNodes(text.slice(last)));
  return nodes;
}

function serialize(root:Node):string{
  let out='';
  for(const child of Array.from(root.childNodes)){
    if(child.nodeType===Node.TEXT_NODE)out+=(child.textContent??'').replace(/\u00a0/g,' ');
    else if(isChip(child))out+=child.dataset.raw??'';
    else if(child.nodeName==='BR'){if(!isPad(child))out+='\n';}
    else if(child.nodeType===1){
      // Browsers may wrap lines in blocks; flatten them to newlines.
      if(out&&!out.endsWith('\n'))out+='\n';
      out+=serialize(child);
    }
  }
  return out;
}

function dragTypes(transfer:DataTransfer|null){
  return transfer?[...transfer.types]:[];
}

function elementOf(target:Node|null){
  if(!target)return null;
  return target.nodeType===Node.ELEMENT_NODE?target as Element:target.parentElement;
}

/** A drop on the editor itself, or anywhere else in the chat pane for the composer. */
function mentionTargetAccepted(node:HTMLElement,target:Node|null){
  if(!target)return false;
  if(node.contains(target))return true;
  if(!node.closest('.prompt-form'))return false;
  const pane=node.closest('.assistant-chat-pane');
  if(!pane?.contains(target))return false;
  const other=elementOf(target)?.closest('.mention-editor');
  return !other||other===node;
}

function samePathSet(left:string[],right:string[]){
  if(left.length!==right.length)return false;
  const a=left.map(normalize).sort(),b=right.map(normalize).sort();
  return a.every((path,index)=>path===b[index]);
}

/** One grouped chip when the drag is a whole STL+STEP part; otherwise one chip per file. */
function chipsForPaths(paths:string[],items:MentionItem[]):MentionItem[]{
  const cleaned=paths.map(normalize).filter(path=>path&&path!=='.'&&path!=='..');
  if(!cleaned.length)return [];
  if(cleaned.length>1){
    const group=items.find(item=>!!item.paths&&item.paths.length>1&&samePathSet(item.paths,cleaned));
    if(group)return [group];
  }
  return cleaned.map(path=>{
    const single=items.find(item=>normalize(item.path)===path&&!(item.paths&&item.paths.length>1));
    if(single)return single;
    const group=items.find(item=>item.paths?.some(itemPath=>normalize(itemPath)===path));
    const exact=group?.paths?.find(itemPath=>normalize(itemPath)===path)??path;
    return exact.includes('#')?{kind:'model' as const,path:exact,thumbnail:exact}:{kind:'file' as const,path:exact};
  });
}

type PointDocument=Document&{
  caretRangeFromPoint?:(x:number,y:number)=>Range|null;
  caretPositionFromPoint?:(x:number,y:number)=>{offsetNode:Node;offset:number}|null;
};

function chipHost(node:Node|null){
  return elementOf(node)?.closest('.req-chip')??null;
}

function rangeAfterChip(chip:Element){
  const range=chip.ownerDocument.createRange();
  const next=chip.nextSibling;
  if(next?.nodeType===Node.TEXT_NODE&&/^[\s\u00a0]/.test(next.textContent??''))range.setStart(next,1);
  else range.setStartAfter(chip);
  range.collapse(true);
  return range;
}

function rangeFromPoint(root:HTMLElement,x:number,y:number){
  const doc=root.ownerDocument as PointDocument;
  const hit=doc.caretRangeFromPoint?.(x,y);
  if(hit&&root.contains(hit.startContainer)){
    const chip=chipHost(hit.startContainer);
    if(chip&&root.contains(chip))return rangeAfterChip(chip);
    const range=hit.cloneRange();
    range.collapse(true);
    return range;
  }
  const pos=doc.caretPositionFromPoint?.(x,y);
  if(pos&&root.contains(pos.offsetNode)){
    const chip=chipHost(pos.offsetNode);
    if(chip&&root.contains(chip))return rangeAfterChip(chip);
    const range=doc.createRange();
    range.setStart(pos.offsetNode,pos.offset);
    range.collapse(true);
    return range;
  }
  return null;
}

function rangeAtEnd(root:HTMLElement){
  const range=root.ownerDocument.createRange();
  const last=root.lastChild;
  if(last&&isPad(last)){range.setStartBefore(last);range.collapse(true);return range;}
  range.selectNodeContents(root);
  range.collapse(false);
  return range;
}

/** The character immediately before `range`, or a non-space sentinel when that is a chip. */
function charBefore(range:Range){
  const container=range.startContainer,offset=range.startOffset;
  if(container.nodeType===Node.TEXT_NODE&&offset>0)return (container.textContent??'').charAt(offset-1);
  const parent=container.nodeType===Node.TEXT_NODE?container.parentNode:container;
  if(!parent)return '';
  const index=container.nodeType===Node.TEXT_NODE?[...parent.childNodes].indexOf(container as ChildNode):offset;
  let node:Node|null=parent.childNodes[index-1]??null;
  while(node){
    if(node.nodeType===Node.TEXT_NODE){
      const text=node.textContent??'';
      if(text)return text.charAt(text.length-1);
    }else if(isChip(node))return '\u0000';
    else if(node.nodeName==='BR')return '\n';
    else if(node.nodeType===Node.ELEMENT_NODE&&node.lastChild){node=node.lastChild;continue;}
    node=node.previousSibling;
  }
  return '';
}

type Props=Omit<React.HTMLAttributes<HTMLDivElement>,'children'|'onChange'> & {
  value:string;
  onValueChange:(value:string)=>void;
  items:MentionItem[];
  onMention?:(item:MentionItem)=>void;
  /** Project-relative entries open in model tabs; they list first until a filter is typed. */
  openModels?:string[];
  /** When set, STL rows and chips show a quick-render of the mesh from this workspace. */
  workspace?:string;
  placeholder?:string;
  autoFocus?:boolean;
  rows?:number;
  /** Commands offered when the whole message is a single `/token`. */
  commands?:SlashCommand[];
};

type Mention={node:Text;start:number;end:number;query:string};

/** A rich inline-chip text input that opens a file/folder picker when the user types `@`. */
export function MentionTextarea({value,onValueChange,items,onMention,openModels=[],workspace,placeholder,autoFocus,rows:_rows,className,onKeyDown,onPaste,onBlur,onFocus,onClick,commands,...props}:Props){
  const [mention,setMention]=useState<Mention|null>(null);
  const [empty,setEmpty]=useState(!value);
  const [position,setPosition]=useState<React.CSSProperties>({left:0,top:0,width:320,maxHeight:300});
  const [focused,setFocused]=useState(false);
  const [slashDismissed,setSlashDismissed]=useState<string|null>(null);
  const editor=useRef<HTMLDivElement>(null),popup=useRef<HTMLDivElement>(null);
  const insertDroppedRef=useRef<(paths:string[],point:{x:number;y:number}|null)=>void>(()=>{});
  // Leave part names as typed. Spellcheck and writing suggestions rewrite them.
  useLayoutEffect(()=>{
    const node=editor.current;
    if(!node)return;
    node.setAttribute('autocomplete','off');
    node.setAttribute('writingsuggestions','false');
  },[]);
  const lastValue=useRef<string|null>(null);
  const dismissed=useRef<{node:Node;start:number}|null>(null);
  const id=useId();
  const open=!!mention;
  const query=mention?.query??'';
  // Slash commands: the whole message is `/token`, matched against names and aliases.
  const typedCommand=commands?.length?slashQuery(value):null;
  const commandMatches=typedCommand!==null?matchSlashCommands(commands!,typedCommand):[];
  const slashOpen=!open&&focused&&typedCommand!==null&&slashDismissed!==value&&commandMatches.length>0;
  const commandChoices:MentionChoice[]=slashOpen?commandMatches.map(command=>{
    // One label whatever was typed: the name, with aliases in parentheses, e.g. "/clear (new)".
    const label=command.aliases?.length?`/${command.name} (${command.aliases.join(', ')})`:`/${command.name}`;
    return {
      key:`command:${command.id}`,
      label,
      detail:command.disabled&&command.disabledReason?command.disabledReason:command.description,
      title:[command.name,...(command.aliases??[])].map(name=>`/${name}`).join(', '),
      icon:command.icon?<Icon name={command.icon} size={14}/>:undefined,
      disabled:command.disabled,
    };
  }):[];
  const slash=useMentionSelection(commandChoices.length,0);
  const slashIndex=clampIndex(slash.active,commandChoices.length);
  const popupOpen=open||slashOpen;

  const preview=useChipPreview(workspace);
  function hoverChip(event:React.MouseEvent){
    const target=event.target as HTMLElement|null;
    if(target?.closest?.('.req-chip-remove')){preview.hide();return;}
    const chip=target?.closest?.('.req-chip');
    if(!isChip(chip)||['folder','step'].includes(chip.dataset.kind??'')){preview.hide();return;}
    const caption=chipFilePath(chip);
    if(!chip.dataset.thumbnail&&!caption){preview.hide();return;}
    preview.show(chip,chip.dataset.thumbnail,caption);
  }
  /** Drop an embedded chip and the space the picker left after it. */
  function removeEmbedded(chip:HTMLElement){
    const next=chip.nextSibling;
    if(next?.nodeType===Node.TEXT_NODE){
      const text=next.textContent??'';
      if(text.startsWith(' ')||text.startsWith('\u00a0')){
        next.textContent=text.slice(1);
        if(!next.textContent)next.remove();
      }
    }
    const parent=chip.parentNode;
    const offset=parent?[...parent.childNodes].indexOf(chip):-1;
    chip.remove();
    const root=editor.current;
    if(root&&parent&&offset>=0&&parent.isConnected){
      const range=document.createRange();
      range.setStart(parent,Math.min(offset,parent.childNodes.length));range.collapse(true);
      const selection=window.getSelection();selection?.removeAllRanges();selection?.addRange(range);
    }
    preview.hide();emit();
  }

  // Files of open tabs (and their folders) come first until the user narrows the
  // list; then the closest match ranks on top.
  const openRank=(item:MentionItem)=>{
    if(item.kind==='step')return openModels.length;
    if(item.kind==='part')return openModels.length+1;
    let best=Number.MAX_SAFE_INTEGER;
    for(const path of item.paths??[item.path])openModels.forEach((entry,index)=>{if(entry===path||entry.startsWith(`${path}/`))best=Math.min(best,index);});
    return best;
  };
  const baseChoice=(item:MentionItem):MentionChoice=>{
    const lines=mentionLines(item);
    return {
      key:`${item.kind}:${item.path}`,
      ...lines,
      detail:item.detail??item.kind,
      title:item.kind==='step'?item.label:(item.paths??[item.path]).join(' · '),
      search:[...new Set([lines.label,item.kind==='step'?lines.label.replace(/^Step (\d+).*/s,'step$1'):undefined,lines.note,item.path.replaceAll('#',' '),item.path,...(item.paths??[])].filter((value):value is string=>!!value))].join(' '),
    };
  };
  // Only build rows while the picker is open; a large project index stays untouched otherwise.
  const icon=(item:MentionItem)=>{
    const stl=item.kind==='file'&&workspace?(item.paths??[item.path]).find(path=>parsePartFile(path)?.extension==='stl'):undefined;
    const own=item.kind==='model'||item.kind==='part'||item.kind==='file'?item.thumbnail:undefined;
    const step=!stl&&item.kind==='file'&&parsePartFile(item.path)?.format==='STEP';
    const solid=item.kind==='part'||step;
    const tile=item.kind==='folder'||item.kind==='model'||solid;
    const glyph=<Icon name={item.kind==='step'?'tests':item.kind==='folder'?'folder':item.kind==='model'?'model':solid?'cube':'file'} size={tile?22:14}/>;
    const thumb=workspace?stl??own:undefined;
    // 40 CSS px on a 2x display is 80 device px; 128 keeps a little extra detail when the browser scales it down.
    if(thumb)return <PickerThumbnail key={thumb} workspace={workspace!} path={thumb} pixels={128} fallback={glyph}/>;
    return tile?<span className="mention-thumb">{glyph}</span>:glyph;
  };
  // Keep the full catalog for pasted paths and existing chips.
  const pickerItems=React.useMemo(()=>{
    const modelFiles=new Set(items.flatMap(item=>item.kind==='model'&&item.note?[item.note]:[]));
    const visible=items.filter(item=>!/^\.cadpad\/generators(?:\/|$)/.test(item.path)
      && !(item.kind==='file'&&modelFiles.has(item.path)));
    return visible.some(item=>item.path.startsWith('.cadpad/'))
      ?visible:visible.filter(item=>item.path!=='.cadpad');
  },[items]);
  const sources=open?pickerItems.map(item=>({choice:{...baseChoice(item),rank:openRank(item),icon:icon(item)},item})):[];
  const filtered=filterMentions(sources.map(source=>source.choice),query);
  const choices=orderMentions(filtered,query).slice(0,50);
  const {active,selected,move,hover,reset}=useMentionSelection(choices.length,0);
  const byKey=new Map(sources.map(source=>[source.choice.key,source.item]));
  const activeIndex=clampIndex(active,choices.length);
  const pick=(choice:MentionChoice)=>byKey.get(choice.key);
  function chooseChoice(choice:MentionChoice){const item=pick(choice);if(item)chooseMany([item]);}
  function chooseChoices(list:MentionChoice[]){chooseMany(list.map(pick).filter((item):item is MentionItem=>!!item));}
  function mentionMatches(query:string){return pickerItems.some(item=>matchesMention(baseChoice(item),query));}

  function close(){setMention(null);}
  function place(){
    const node=editor.current;if(!node)return;
    setPosition(mentionPopupPosition(node.getBoundingClientRect(),{minWidth:420}));
  }

  useEffect(()=>{slash.reset();},[typedCommand]);
  // Esc hides the commands for the current text only; editing it offers them again.
  useEffect(()=>{if(slashDismissed!==null&&slashDismissed!==value)setSlashDismissed(null);},[value]);
  useLayoutEffect(()=>{if(slashOpen)place();},[slashOpen]);

  function runCommand(choice:MentionChoice|undefined){
    const command=choice&&commandMatches.find(candidate=>`command:${candidate.id}`===choice.key);
    if(!command||command.disabled)return;
    const root=editor.current;
    root?.replaceChildren();
    lastValue.current='';setEmpty(true);preview.hide();
    onValueChange('');
    command.run?.();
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
    root.replaceChildren(...nodesFor(text,items));padTrailing(root);
  }

  // The DOM is the source of truth while typing; an outside change (reset, tab switch) rebuilds it.
  useLayoutEffect(()=>{
    const root=editor.current;if(!root||value===lastValue.current)return;
    preview.hide();fill(root,value);lastValue.current=value;setEmpty(!value);
  },[value]);
  // The caller can recreate the catalog when geometry changes. Rebuild only
  // when its contents change so a viewport click leaves the editor's range intact.
  const itemCatalog=JSON.stringify(items);
  useEffect(()=>{
    const root=editor.current;
    if(!root||!value)return;
    if(document.activeElement!==root){fill(root,value);return;}
    // Refresh thumbnail metadata on existing chips without disturbing the active caret.
    root.querySelectorAll<HTMLElement>('.req-chip').forEach(chip=>{
      const path=chip.dataset.path;if(!path)return;
      const item=items.find(candidate=>candidate.path===path||candidate.paths?.includes(path));
      const thumb=item?chipThumbnail(item):undefined;
      if(thumb)chip.dataset.thumbnail=thumb;else delete chip.dataset.thumbnail;
    });
  },[itemCatalog]);
  useEffect(()=>{if(autoFocus)editor.current?.focus();},[]);

  function emit(){
    const root=editor.current;if(!root)return;
    if(!root.querySelector('.req-chip,br:not([data-pad])')&&!(root.textContent??''))root.replaceChildren();
    else padTrailing(root);
    const next=serialize(root);
    setEmpty(!next);
    if(next!==lastValue.current){lastValue.current=next;onValueChange(next);}
  }

  function detect(){
    const root=editor.current,selection=window.getSelection();
    if(!root||!selection||!selection.rangeCount||!selection.isCollapsed||!root.contains(selection.anchorNode)){close();return;}
    const node=selection.anchorNode;
    if(!node||node.nodeType!==Node.TEXT_NODE){close();dismissed.current=null;return;}
    const offset=selection.anchorOffset;
    const before=(node.textContent??'').slice(0,offset);
    const match=/(^|[\s\u00a0])@([^@\r\n]*)$/.exec(before);
    if(!match){close();dismissed.current=null;return;}
    const start=before.length-match[2].length-1,nextQuery=match[2],trimmed=nextQuery.trim();
    // Spaces are part of the query ("@v5 fra"); close once a multi-word query
    // stops matching so the popup cannot linger through the rest of a sentence.
    const closes=!trimmed?nextQuery.length>0:trimmed.includes(' ')&&!mentionMatches(trimmed);
    if(closes){close();dismissed.current=null;return;}
    if(dismissed.current&&dismissed.current.node===node&&dismissed.current.start===start){close();return;}
    const same=!!mention&&mention.node===node&&mention.start===start&&mention.end===offset&&mention.query===nextQuery;
    setMention(current=>current&&current.node===node&&current.start===start&&current.end===offset&&current.query===nextQuery?current:{node:node as Text,start,end:offset,query:nextQuery});
    if(!same)reset();
    place();
  }

  useEffect(()=>{
    document.addEventListener('selectionchange',detect);
    return()=>document.removeEventListener('selectionchange',detect);
  },[detect]);

  useEffect(()=>{
    if(!popupOpen)return;
    const outside=(event:PointerEvent)=>{if(!popup.current?.contains(event.target as Node)&&!editor.current?.contains(event.target as Node))close();};
    const onResize=()=>place();
    const onScroll=(event:Event)=>{if(popup.current?.contains(event.target as Node))return;place();};
    document.addEventListener('pointerdown',outside,true);window.addEventListener('resize',onResize);window.addEventListener('scroll',onScroll,true);
    return()=>{document.removeEventListener('pointerdown',outside,true);window.removeEventListener('resize',onResize);window.removeEventListener('scroll',onScroll,true);};
  },[popupOpen]);
  useEffect(()=>{if(open&&!value)close();},[value,open]);
  useEffect(()=>{if(open)popup.current?.querySelector(`[data-mention-index="${activeIndex}"]`)?.scrollIntoView({block:'nearest'});},[activeIndex,open,query]);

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

  function chooseMany(picks:MentionItem[]){
    const current=mention;if(!current||!picks.length)return;
    const range=document.createRange();
    range.setStart(current.node,current.start);range.setEnd(current.node,current.end);
    // The space after each chip gives the caret a text position to rest in.
    const nodes=picks.flatMap(item=>[makeChip(item),document.createTextNode(' ')]);
    insertAt(range,nodes);
    close();dismissed.current=null;emit();revealCaret(editor.current);
    picks.forEach(item=>onMention?.(item));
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

  function handleKeyDown(event:React.KeyboardEvent<HTMLDivElement>){
    if(event.nativeEvent.isComposing){onKeyDown?.(event);return;}
    if(slashOpen){
      if(event.key==='ArrowDown'||event.key==='ArrowUp'){event.preventDefault();event.stopPropagation();slash.move(event.key==='ArrowDown'?1:-1);return;}
      if((event.key==='Enter'||event.key==='Tab')&&!event.shiftKey){
        // Never send a command name as a chat message, even when it can't run right now.
        event.preventDefault();event.stopPropagation();
        runCommand(commandChoices[slashIndex]);
        return;
      }
      if(event.key==='Escape'){event.preventDefault();event.stopPropagation();setSlashDismissed(value);return;}
    }
    if(open&&choices.length){
      if(event.key==='ArrowDown'){event.preventDefault();event.stopPropagation();move(1,event.shiftKey);return;}
      if(event.key==='ArrowUp'){event.preventDefault();event.stopPropagation();move(-1,event.shiftKey);return;}
      if((event.key==='Enter'||event.key==='Tab')&&!event.shiftKey&&activeIndex>=0){
        event.preventDefault();event.stopPropagation();
        const picks=[...selected].sort((a,b)=>a-b).map(index=>choices[index]).filter((choice):choice is MentionChoice=>!!choice);
        if(picks.length)chooseChoices(picks);
        return;
      }
    }
    if(open&&event.key==='Escape'){event.preventDefault();event.stopPropagation();if(mention)dismissed.current={node:mention.node,start:mention.start};close();return;}
    if((event.key==='Backspace'||event.key==='Delete')&&!event.metaKey&&!event.altKey&&!event.ctrlKey){
      const chip=adjacentChip(event.key==='Delete');
      if(chip){
        event.preventDefault();
        const range=document.createRange();range.setStartBefore(chip);range.collapse(true);
        chip.remove();
        const selection=window.getSelection();selection?.removeAllRanges();selection?.addRange(range);
        emit();detect();
        return;
      }
    }
    onKeyDown?.(event);
    if(event.key==='Enter'&&!event.defaultPrevented){
      event.preventDefault();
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
        revealCaret(editor.current);
      }else emit();
    }
  }

  function handlePaste(event:React.ClipboardEvent<HTMLDivElement>){
    onPaste?.(event);
    if(event.defaultPrevented)return;
    event.preventDefault();
    const text=event.clipboardData.getData('text/plain').replace(/\r\n?/g,'\n');
    const selection=window.getSelection();
    if(!text||!selection?.rangeCount)return;
    insertAt(selection.getRangeAt(0),nodesFor(text,items));
    emit();revealCaret(editor.current);detect();
  }

  // Copy a selection as raw `@path` mentions, so pasting elsewhere (or back) keeps the chips.
  function handleCopy(event:React.ClipboardEvent<HTMLDivElement>){
    const selection=window.getSelection();
    if(!selection?.rangeCount||selection.isCollapsed)return;
    const holder=document.createElement('div');holder.append(selection.getRangeAt(0).cloneContents());
    event.clipboardData.setData('text/plain',serialize(holder));event.preventDefault();
  }

  function handleCut(event:React.ClipboardEvent<HTMLDivElement>){
    handleCopy(event);
    const selection=window.getSelection();
    if(selection?.rangeCount&&!selection.isCollapsed){selection.getRangeAt(0).deleteContents();emit();}
  }

  // Explorer drops insert the same chip typing `@path` would, at the caret under the pointer.
  insertDroppedRef.current=(paths,point)=>{
    const root=editor.current;if(!root)return;
    const picks=chipsForPaths(paths,items);
    if(!picks.length)return;
    let range=point?rangeFromPoint(root,point.x,point.y):null;
    if(!range){
      const selection=root.ownerDocument.getSelection();
      if(selection?.rangeCount){
        const current=selection.getRangeAt(0);
        if(root.contains(current.startContainer)&&(current.collapsed||root.contains(current.endContainer))){
          range=current.cloneRange();
          if(!range.collapsed)range.collapse(false);
          const chip=chipHost(range.startContainer);
          if(chip&&root.contains(chip))range=rangeAfterChip(chip);
        }
      }
    }
    if(!range)range=rangeAtEnd(root);
    const before=charBefore(range);
    const lead=before!==''&&!/[\s\u00a0]/.test(before)?[document.createTextNode(' ')]:[];
    const nodes=picks.flatMap(item=>[makeChip(item),document.createTextNode(' ')]);
    root.focus({preventScroll:true});
    insertAt(range,[...lead,...nodes]);
    close();dismissed.current=null;preview.hide();emit();
    picks.forEach(item=>onMention?.(item));
  };
  useEffect(()=>{
    const node=editor.current;if(!node)return;
    const host=(node.closest('.assistant-chat-pane') as HTMLElement|null)??node;
    const onDragOver=(event:DragEvent)=>{
      if(!dragTypes(event.dataTransfer).includes(MENTION_DRAG_TYPE))return;
      if(!mentionTargetAccepted(node,event.target as Node)){node.classList.remove('is-mention-drop');return;}
      event.preventDefault();
      if(event.dataTransfer)event.dataTransfer.dropEffect='copy';
      node.classList.add('is-mention-drop');
    };
    const onDragLeave=(event:DragEvent)=>{
      if(mentionTargetAccepted(node,event.relatedTarget as Node|null))return;
      node.classList.remove('is-mention-drop');
    };
    const onDrop=(event:DragEvent)=>{
      if(!dragTypes(event.dataTransfer).includes(MENTION_DRAG_TYPE))return;
      if(!mentionTargetAccepted(node,event.target as Node))return;
      const paths=event.dataTransfer?readMentionDrag(event.dataTransfer):null;
      if(!paths)return;
      event.preventDefault();
      event.stopPropagation();
      node.classList.remove('is-mention-drop');
      insertDroppedRef.current(paths,node.contains(event.target as Node)?{x:event.clientX,y:event.clientY}:null);
    };
    const clear=()=>node.classList.remove('is-mention-drop');
    host.addEventListener('dragover',onDragOver);
    host.addEventListener('dragleave',onDragLeave);
    host.addEventListener('drop',onDrop);
    document.addEventListener('dragend',clear);
    return()=>{
      host.removeEventListener('dragover',onDragOver);
      host.removeEventListener('dragleave',onDragLeave);
      host.removeEventListener('drop',onDrop);
      document.removeEventListener('dragend',clear);
      node.classList.remove('is-mention-drop');
    };
  },[]);

  return <>
    <div {...props} ref={editor} className={className?`mention-editor ${className}`:'mention-editor'} role="textbox" aria-multiline="true"
      aria-haspopup="listbox" aria-expanded={popupOpen} aria-controls={popupOpen?`${id}-results`:undefined}
      aria-autocomplete="list" aria-activedescendant={open&&choices.length&&activeIndex>=0?`${id}-option-${activeIndex}`:slashOpen&&slashIndex>=0?`${id}-option-${slashIndex}`:undefined}
      contentEditable suppressContentEditableWarning spellCheck={false} autoCorrect="off" autoCapitalize="off" tabIndex={0}
      data-empty={empty||undefined} data-placeholder={placeholder}
      onMouseOver={hoverChip} onMouseLeave={preview.hide} onKeyDownCapture={preview.hide}
      onMouseDown={event=>{if((event.target as HTMLElement|null)?.closest?.('.req-chip-remove'))event.preventDefault();}}
      onInput={()=>{clearLeftoverBreak(editor.current);emit();detect();}}
      onKeyDown={handleKeyDown}
      onKeyUp={event=>{if(event.key!=='ArrowDown'&&event.key!=='ArrowUp')detect();}}
      onClick={event=>{
        const button=(event.target as HTMLElement|null)?.closest?.('.req-chip-remove');
        if(button){
          event.preventDefault();event.stopPropagation();
          const chip=button.closest('.req-chip');
          if(isChip(chip))removeEmbedded(chip);
          return;
        }
        detect();onClick?.(event);
      }}
      onPaste={handlePaste}
      onCopy={handleCopy}
      onCut={handleCut}
      onFocus={event=>{setFocused(true);onFocus?.(event);}}
      onBlur={event=>{close();dismissed.current=null;setFocused(false);onBlur?.(event);}}/>
    {!open&&preview.node}
    {open&&createPortal(<div ref={popup} id={id} className="mention-picker" role="dialog" aria-label="Project models, parts, files and folders" style={position} onMouseDown={event=>event.preventDefault()}>
      <div className="mention-picker-heading"><Icon name="search" size={14}/><span>Models, parts, files and folders</span><small>Type to filter</small></div>
      <MentionList id={`${id}-results`} label="Project models, parts, files and folders" choices={choices} activeIndex={activeIndex} optionId={index=>`${id}-option-${index}`}
        className="mention-picker-results" optionClass="mention-option" activeClass="highlighted" optionAs="button"
        selected={selected} onHover={hover} onChoose={chooseChoice}
        empty={<p className="mention-picker-empty" role="status">{pickerItems.length?'No matching models, parts, files or folders':'No project files yet'}</p>}/>
      <p className="mention-picker-hint">Enter or Tab adds the path. Esc closes.</p>
    </div>,document.body)}
    {slashOpen&&createPortal(<div ref={popup} id={id} className="mention-picker slash-picker" role="dialog" aria-label="Commands" style={position} onMouseDown={event=>event.preventDefault()}>
      <div className="mention-picker-heading"><span>Commands</span></div>
      <MentionList id={`${id}-results`} label="Commands" choices={commandChoices} activeIndex={slashIndex} optionId={index=>`${id}-option-${index}`}
        className="mention-picker-results" optionClass="mention-option slash-option" activeClass="highlighted" optionAs="button"
        onHover={slash.hover} onChoose={runCommand} empty={null}/>
      <p className="mention-picker-hint">Enter runs the command. Esc closes.</p>
    </div>,document.body)}
  </>;
}
