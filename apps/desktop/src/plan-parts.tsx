import React,{useEffect,useMemo,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {Icon} from './ui';
import {partsListRows} from './native-assembly';

/** One part of the plan's model, to recognise the IDs in the plan's text. */
export type ModelPart={id:string;features:string[];occurrences:string[];/** Instance names, the placed ones first. */names:string[]};
/** Where the plan's model can be read, the most current first. */
export type PlanModel={entry:string;views:{workspace:string;revision:string}[];onOpenPart:(instances:string[])=>void};

type Reply={document?:{parts?:{id:string;name?:string;features?:{id:string}[]}[];occurrences?:{id:string;name?:string;part?:string}[]};parts_list?:unknown};

const bare=(id:string)=>id.replace(/^[a-z]+:/,'');

export function modelParts(reply:Reply):ModelPart[]{
  const listed=partsListRows(reply),occurrences=reply.document?.occurrences??[];
  return (reply.document?.parts??[]).map(part=>{
    const placed=occurrences.filter(item=>item.part===part.id);
    const names=[...listed.filter(row=>row.definition_id===part.id||placed.some(item=>item.id===row.occurrence_id)).map(row=>row.name),
      ...placed.map(item=>item.name),part.name];
    return {id:part.id,features:(part.features??[]).map(feature=>feature.id),occurrences:placed.map(item=>item.id),names:[...new Set(names.filter((name):name is string=>!!name))]};
  });
}

const label=(id:string)=>bare(id).replace(/[_-]+/g,' ').trim();
export type TextPiece=string|{raw:string;label:string;kind:'part'|'feature';part?:ModelPart};

/**
 * Splits text at the IDs the assistant writes, such as `part:knob`. An ID that is
 * not in the model yet, or that several parts share, still reads as a name but
 * leads nowhere.
 */
export function splitReferences(text:string,parts:readonly ModelPart[]):TextPiece[]{
  const pieces:TextPiece[]=[];
  let from=0;
  for(const match of text.matchAll(/(?:(?<![\w:.-])(?:part|occ|feat):\w[\w-]*\*?|(?<![\w:/.-])\w+_\w+)(?!\w*[(.]\w)/g)){
    const raw=match[0];
    let piece:TextPiece|undefined;
    if(raw.startsWith('feat:')){
      const owners=parts.filter(part=>part.features.includes(raw));
      piece={raw,label:label(raw),kind:'feature',part:owners.length===1?owners[0]:undefined};
    }else if(raw.includes(':')){
      const part=parts.find(item=>item.id===raw||item.occurrences.includes(raw));
      piece={raw,label:label(raw),kind:'part',part};
    }else{
      // Without a prefix only the exact name of a placed part counts; parameters look the same.
      const part=parts.find(item=>item.names.includes(raw));
      if(part)piece={raw,label:label(part.id),kind:'part',part};
    }
    if(!piece)continue;
    if(match.index>from)pieces.push(text.slice(from,match.index));
    pieces.push(piece);
    from=match.index+raw.length;
  }
  if(from<text.length)pieces.push(text.slice(from));
  return pieces;
}

/** The plan's model parts, or none while they cannot be read. A new revision keeps the old list until it is read. */
export function useModelParts(model?:PlanModel):ModelPart[]{
  const [parts,setParts]=useState<ModelPart[]>([]);
  const key=JSON.stringify(model?.views??[]);
  useEffect(()=>{
    let active=true;
    void (async()=>{
      for(const view of JSON.parse(key) as PlanModel['views']){
        try{
          const next=modelParts(await invoke<Reply>('native_document',view)??{});
          if(active)setParts(next);
          return;
        }catch{/* The model was reopened under another workspace; try the next one. */}
        if(!active)return;
      }
      if(active)setParts([]);
    })();
    return()=>{active=false;};
  },[key]);
  return parts;
}

/** Plan text with its part and feature IDs shown as references. Clicking one selects the part in the model. */
export function PlanText({text,parts,model}:{text:string;parts:readonly ModelPart[];model?:PlanModel}){
  const pieces=useMemo(()=>splitReferences(text,parts),[text,parts]);
  return <>{pieces.map((piece,index)=>{
    if(typeof piece==='string')return piece;
    const {part}=piece,inside=<>{piece.kind==='part'&&<Icon name="cube" size={11}/>}{piece.label}</>;
    return part&&model
      ?<button key={index} type="button" className="plan-ref" title={piece.kind==='feature'?`${piece.raw} in ${label(part.id)}. Click to select the part.`:`${part.names[0]??piece.raw}. Click to select it.`} onClick={()=>model.onOpenPart(part.names)}>{inside}</button>
      :<span key={index} className="plan-ref" title={piece.raw}>{inside}</span>;
  })}</>;
}
