import React,{useEffect,useId,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Channel} from '@tauri-apps/api/core';
import {Icon,errorText} from './ui';
import {connectNativeStream} from './native-stream';
import {modelThumbnail} from './model-thumbnail';
import {fuzzyScoreBest,normalizeFuzzy} from './fuzzy-match';
import {indexedModels,loadSourceIndex,modelCaption,useSourceCatalogEpoch,type IndexedModel} from './source-catalog';
import {
  buildNativeCatalog,isManagedNativePath,nativeCatalogFromIndex,nativeQuickOpenRows,rankNativeQuickOpen,
  type NativeCatalogMock,type NativeQuickOpenRow,
} from './native-catalog';

const recentKey=(workspace:string)=>`cadpad.recent-models.v1:${workspace}`;
const modelKey=(entry:string,builder:string)=>JSON.stringify([entry,builder]);

/** A recent entry never points into the hidden generator store. */
function recentEntry(key:string){
  try{
    const [entry]=JSON.parse(key) as [unknown,unknown];
    return typeof entry==='string'&&!isManagedNativePath(entry);
  }catch{return false;}
}

function recentModels(workspace:string):string[]{
  try{
    const stored:unknown=JSON.parse(window.localStorage.getItem(recentKey(workspace))??'[]');
    return Array.isArray(stored)?stored.filter((key):key is string=>typeof key==='string').filter(recentEntry):[];
  }catch{return [];}
}

export function rememberRecentModel(workspace:string,entry:string,builder:string){
  const key=modelKey(entry,builder);
  const recent=[key,...recentModels(workspace).filter(item=>item!==key)].slice(0,32);
  try{window.localStorage.setItem(recentKey(workspace),JSON.stringify(recent));}catch{}
}

export function QuickModelSelector({open,workspace,revision,historyWorkspace=workspace,activeEntry,activeBuilder,busy,onClose,onChoose,onRevealFolder}:{
  open:boolean;workspace:string;revision:string;historyWorkspace?:string;activeEntry?:string;activeBuilder?:string;busy?:boolean;onClose:()=>void;/** `part` lists the instance names to select once the model is open. */onChoose:(path:string,builder:string,part?:string[])=>void;/** Shows a folder in Explorer. */onRevealFolder?:(path:string)=>void;
}){
  const [query,setQuery]=useState(''),[highlight,setHighlight]=useState(0),[loading,setLoading]=useState(false),[error,setError]=useState('');
  const [models,setModels]=useState<IndexedModel[]>([]);
  const [nativeCatalog,setNativeCatalog]=useState<NativeCatalogMock|null>(null);
  const popup=useRef<HTMLDivElement>(null),input=useRef<HTMLInputElement>(null);
  const close=useRef(onClose);close.current=onClose;
  const choose=useRef(onChoose);choose.current=onChoose;
  const revealFolder=useRef(onRevealFolder);revealFolder.current=onRevealFolder;
  const id=useId();
  const catalogEpoch=useSourceCatalogEpoch();
  const search=normalizeFuzzy(query);
  const recentRanks=useMemo(()=>new Map((open?recentModels(historyWorkspace):[]).map((key,index)=>[key,index])),[open,historyWorkspace]);
  const matches=useMemo(()=>{
    if(!search){
      if(!recentRanks.size)return models;
      const rank=({file,builder}:IndexedModel)=>recentRanks.get(modelKey(file.path,builder.id))??recentRanks.size;
      return [...models].sort((a,b)=>rank(a)-rank(b));
    }
    const ranked:{model:IndexedModel;score:number}[]=[];
    for(const model of models){
      const {file,builder}=model;
      const caption=modelCaption(builder);
      const score=fuzzyScoreBest(search,[caption,builder.label,file.path,file.description]);
      if(score!==null)ranked.push({model,score});
    }
    return ranked.sort((a,b)=>a.score-b.score).map(({model})=>model);
  },[models,search,recentRanks]);
  const nativeCandidates=useMemo(()=>open&&nativeCatalog?nativeQuickOpenRows(buildNativeCatalog(nativeCatalog)):[],[open,nativeCatalog]);
  const nativeRows=useMemo(()=>rankNativeQuickOpen(nativeCandidates,query).slice(0,60),[nativeCandidates,query]);
  useEffect(()=>{if(open){setQuery('');setHighlight(0);}},[open,workspace]);
  // Index while closed too, so the first open is instant. The cache is shared with
  // Explorer, and results stay up while a newer index loads.
  const indexed=useRef('');
  useEffect(()=>{
    let active=true;setError('');
    if(indexed.current!==workspace){indexed.current='';setLoading(true);setModels([]);setNativeCatalog(null);}
    loadSourceIndex(undefined,workspace,revision).then(result=>{
      if(!active)return;
      indexed.current=workspace;
      const catalog=nativeCatalogFromIndex({project:{id:workspace,name:workspace},files:result.files,directories:result.directories});
      setNativeCatalog(catalog);
      setModels(catalog?[]:indexedModels(result.files));
    })
      .catch(value=>{if(active)setError(errorText(value));}).finally(()=>{if(active)setLoading(false);});
    return()=>{active=false;};
  },[open,workspace,revision,catalogEpoch]);
  useEffect(()=>{if(open)setHighlight(0);},[query,open]);
  useEffect(()=>{
    if(!open)return;
    input.current?.focus();
    const outside=(event:PointerEvent)=>{if(!popup.current?.contains(event.target as Node))close.current();};
    const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();event.stopPropagation();close.current();}};
    document.addEventListener('pointerdown',outside,true);document.addEventListener('keydown',escape,true);
    return()=>{document.removeEventListener('pointerdown',outside,true);document.removeEventListener('keydown',escape,true);};
  },[open]);
  useEffect(()=>{
    if(!open)return;
    const option=popup.current?.querySelector(`[data-result-index="${highlight}"]`) as HTMLElement|null;
    option?.scrollIntoView?.({block:'nearest'});
  },[highlight,open,query,matches.length,nativeRows.length]);
  function select(path:string,builder:string){if(busy)return;choose.current(path,builder);close.current();}
  const opensNative=(row:NativeQuickOpenRow)=>row.kind==='model'||row.kind==='output'||row.kind==='modelFile'||row.kind==='part';
  // Showing a folder does not open a model, so it works while one is opening.
  const canChoose=(row:NativeQuickOpenRow)=>row.kind==='folder'?!!onRevealFolder:!busy&&opensNative(row);
  const chooseNative=(row:NativeQuickOpenRow|undefined)=>{
    if(!row||!canChoose(row))return;
    if(row.kind==='folder'){close.current();revealFolder.current?.(row.path);return;}
    if(row.instances)choose.current(row.file,'$native',row.instances);
    else choose.current(row.file,'$native');
    close.current();
  };
  const optionCount=nativeCatalog?nativeRows.length:matches.length;
  if(!open)return null;
  return createPortal(<div className="quick-model-backdrop" role="presentation">
    <div ref={popup} id={id} role="dialog" aria-label="Quick model selector" className="quick-model-popover" onKeyDown={event=>{
      if(event.key==='ArrowDown'||event.key==='ArrowUp'){
        event.preventDefault();setHighlight(current=>optionCount?(current+(event.key==='ArrowDown'?1:-1)+optionCount)%optionCount:0);input.current?.focus();
      }else if(event.key==='Enter'&&event.target===input.current){
        event.preventDefault();
        if(nativeCatalog)chooseNative(nativeRows[highlight]);
        else{const match=matches[highlight];if(match)select(match.file.path,match.builder.id);}
      }
    }}>
      <div className="quick-model-search"><Icon name="search" size={18}/><input ref={input} type="search" autoCorrect="off" autoComplete="off" autoCapitalize="off" spellCheck={false} aria-label={nativeCatalog?'Search native project':'Search models'} placeholder={nativeCatalog?'Go to model, part or folder…':'Go to model…'} value={query} onChange={event=>setQuery(event.target.value)} role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls={`${id}-results`} aria-activedescendant={optionCount?`${id}-option-${highlight}`:undefined}/></div>
      <div className="quick-model-results" role="listbox" id={`${id}-results`} aria-label={nativeCatalog?'Native project entries':'Project models'} aria-busy={loading||!!busy}>
        {loading&&<p className="quick-model-empty" role="status">Indexing project models…</p>}
        {error&&<p className="quick-model-empty" role="alert">{error}</p>}
        {!loading&&!error&&nativeCatalog&&nativeRows.map((row,index)=>{
          const current=row.kind!=='part'&&activeEntry===row.file&&(activeBuilder===row.entry||(row.entry==='$native'&&activeBuilder==='$native'));
          const kindLabel=row.kind==='folder'?'folder':row.kind==='modelFile'?'model file':row.kind;
          return <button key={row.id} id={`${id}-option-${index}`} data-result-index={index} type="button" role="option" aria-selected={current} disabled={!canChoose(row)} className={`quick-model-row ${index===highlight?'highlighted':''}`} title={`${row.detail} · ${kindLabel}`} onPointerMove={()=>setHighlight(index)} onClick={()=>chooseNative(row)}>
            <span className="quick-model-copy"><strong>{row.label}</strong><small>{row.detail}</small></span>
            <span className="quick-model-kind">{kindLabel}</span>
            {current&&<span className="quick-model-current">Open</span>}
          </button>;
        })}
        {!loading&&!error&&!nativeCatalog&&matches.map(({file,builder},index)=>{
          const current=activeEntry===file.path&&activeBuilder===builder.id;
          return <button key={`${file.path}:${builder.id}`} id={`${id}-option-${index}`} data-result-index={index} type="button" role="option" aria-selected={current} disabled={busy} className={`quick-model-row ${index===highlight?'highlighted':''}`} title={`${file.path}:${builder.line} · ${builder.label}`} onPointerMove={()=>setHighlight(index)} onClick={()=>select(file.path,builder.id)}>
            {modelThumbnail(file.path,builder.id,workspace)}
            <span className="quick-model-copy"><strong>{modelCaption(builder)}</strong><small>{file.path}</small></span>
            {current&&<span className="quick-model-current">Open</span>}
          </button>;
        })}
        {!loading&&!error&&optionCount===0&&<p className="quick-model-empty" role="status">{search?(nativeCatalog?'No matching models.':'No matching models'):(nativeCatalog?'No models in this project.':'No models found in this project')}</p>}
      </div>
    </div>
  </div>,document.body);
}
