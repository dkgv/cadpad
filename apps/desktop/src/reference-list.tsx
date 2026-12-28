import React,{useState} from 'react';
import {Icon} from './ui';
import {SentImages} from './chat-image';

export type ChatReference={letter:string;instance_id:string;entity_id:string;part:string;label:string;file?:string;line?:number;workspace_id?:string};
type ComposerReference=ChatReference&{id:string;workspace:string;omitted:boolean;modelLabel?:string;toggleOmitted:()=>void};
type ResolveModel=(path:string)=>{entry:string;builder:string}|undefined;
type OpenModel=(entry:string,builder:string)=>void;

/** Messages with more references than this start collapsed. */
const SENT_LIMIT=12;

/** Display text for a reference's comma-separated feature names. */
export function referenceLabel(label:string):string{
  return label.split(',').map(piece=>piece.replace(/^(\s*)feat:/,'$1')).join(',');
}

/** References of one part, in first-appearance order. */
export function groupReferences<T extends ChatReference&{workspace?:string}>(references:T[]):{key:string;items:T[]}[]{
  const groups=new Map<string,T[]>();
  for(const reference of references){
    const key=JSON.stringify([reference.workspace??reference.workspace_id??'',reference.instance_id]);
    const items=groups.get(key);
    if(items)items.push(reference);else groups.set(key,[reference]);
  }
  return [...groups].map(([key,items])=>({key,items}));
}

/** Once there are two or more references, lone chips shrink to the part's last path segment. Ambiguous ones are left out and stay full, with their file. */
function compactNames(references:(ChatReference&{workspace?:string})[]):Map<ChatReference,string>{
  if(references.length<2)return new Map();
  const lone=groupReferences(references).flatMap(({items})=>items.length<2?[{chip:items[0],short:items[0].part.slice(items[0].part.lastIndexOf('/')+1)}]:[]);
  return new Map(lone.filter(({chip,short})=>!lone.some(other=>other.chip!==chip&&other.short===short)).map(({chip,short})=>[chip,short]));
}

const fileTitle=(chip:ChatReference)=>chip.file?` · ${chip.file}:${chip.line}`:'';
const Letter=({letter}:{letter:string})=>letter?<b className="reference-letter">{letter}</b>:null;

/** A lone reference stays one chip; two or more share a header naming the part. */
function ReferenceGroups<T extends ChatReference&{workspace?:string}>({groups,item,header}:{groups:{key:string;items:T[];total?:number}[];item:(chip:T,key:string,grouped:boolean)=>React.ReactNode;header:(first:T,content:React.ReactNode)=>React.ReactNode}){
  return <>{groups.map(({key,items,total=items.length})=>{
    if(total<2)return item(items[0],`${key}:${items[0].entity_id}`,false);
    const part=items[0].part,split=part.lastIndexOf('/')+1;
    const content=<><span className="reference-group-name">{split>0&&<span className="reference-group-path">{part.slice(0,split)}</span>}<span className="reference-group-part">{part.slice(split)}</span></span></>;
    return <li key={key} className="reference-group"><div className="reference-group-head">{header(items[0],content)}<span className="reference-group-count">{total}</span></div><ul>{items.map((chip,index)=>item(chip,`${chip.entity_id}:${index}`,true))}</ul></li>;
  })}</>;
}

/** Everything sent along with a message, in one list: images, then geometry, then folders. */
export function MessageAttachments({message,references=[],folders=[],resolveModel,onOpenModel}:{message:{image?:string;images?:string[]};references?:ChatReference[];folders?:string[];resolveModel:ResolveModel;onOpenModel:OpenModel}){
  const [expanded,setExpanded]=useState(false);
  const images=message.images?.length?message.images:message.image?[message.image]:[];
  if(!images.length&&!references.length&&!folders.length)return null;
  let room=expanded?Infinity:SENT_LIMIT;
  const groups=groupReferences(references).flatMap(({key,items})=>{
    const shown=items.slice(0,room);room-=shown.length;
    return shown.length?[{key,items:shown,total:items.length}]:[];
  });
  const hidden=references.length-SENT_LIMIT,names=compactNames(references);
  return <><ul className="message-references" aria-label="Attachments"><SentImages images={images}/><ReferenceGroups groups={groups} item={(chip,key,grouped)=>{
    const target=chip.file?resolveModel(chip.file):undefined;
    const title=`${chip.part} · ${chip.entity_id}${fileTitle(chip)}`;
    const short=names.get(chip),compact=short===undefined?'':' is-compact';
    const content=<><Letter letter={chip.letter}/>{!grouped&&<span className="reference-part">{short??chip.part}</span>}{!(compact&&chip.label==='Object')&&<span className="reference-detail">{referenceLabel(chip.label)}</span>}</>;
    return <li key={key} className={target?'reference-chip-item':`reference-chip${compact}`} title={target?undefined:title}>{target?<button type="button" className={`reference-chip is-link${compact}`} title={title} onClick={()=>onOpenModel(target.entry,target.builder)}>{content}</button>:content}</li>;
  }} header={(first,content)=>{
    const target=first.file?resolveModel(first.file):undefined,title=`${first.part}${first.file?` · ${first.file}`:''}`;
    return target?<button type="button" className="reference-group-title is-link" title={title} onClick={()=>onOpenModel(target.entry,target.builder)}>{content}</button>:<span className="reference-group-title" title={title}>{content}</span>;
  }}/>{folders.map(path=><li key={`folder:${path}`} className="reference-chip folder-chip" title={path}><Icon name="folder" size={12}/><span className="reference-part">{path}</span></li>)}</ul>{hidden>0&&<button type="button" className="reference-more" aria-expanded={expanded} onClick={()=>setExpanded(!expanded)}>{expanded?'Show less':`Show ${hidden} more`}</button>}</>;
}

export function ComposerReferences({references}:{references:ComposerReference[]}){
  const names=compactNames(references);
  return <ul className="composer-references composer-geometry-references" aria-label="Selected geometry sent with your message"><ReferenceGroups groups={groupReferences(references)} item={(chip,_,grouped)=>{
    const short=names.get(chip),compact=short!==undefined;
    return <li key={chip.id} className={`reference-chip${compact?' is-compact':''}${chip.omitted?' is-omitted':''}`} title={`${chip.part} · ${chip.entity_id}${chip.file?fileTitle(chip):chip.modelLabel?` · ${chip.modelLabel}`:''}${chip.omitted?' — left out of the next message':''}`}><Letter letter={chip.letter}/>{!grouped&&<span className="reference-part">{short??chip.part}</span>}{!(compact&&chip.label==='Object')&&<span className="reference-detail">{referenceLabel(chip.label)}{!grouped&&!compact&&(chip.file?<> · <code>{chip.file}</code></>:chip.modelLabel&&<> · <code>{chip.modelLabel}</code></>)}</span>}<button type="button" className="reference-remove" aria-label={chip.omitted?`Include ${chip.part} ${chip.label}`:`Leave ${chip.part} ${chip.label} out of the message`} onClick={chip.toggleOmitted}>{chip.omitted?'↺':<Icon name="close" size={11}/>}</button></li>;
  }} header={(first,content)=>{
    const source=first.file||first.modelLabel;
    return <><span className="reference-group-title" title={`${first.part}${source?` · ${source}`:''}`}>{content}</span>{source&&<code className="reference-group-source" title={source}>{source}</code>}</>;
  }}/></ul>;
}
