import React,{useEffect,useId,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Channel} from '@tauri-apps/api/core';
import {Icon,errorText} from './ui';
import {connectNativeStream} from './native-stream';
import {modelThumbnail,thumbnailPath} from './model-thumbnail';
import {StlThumbnail} from './stl-thumbnail';
import {fuzzyScoreBest,normalizeFuzzy} from './fuzzy-match';
import {indexedModels,loadSourceIndex,modelCaption,useSourceCatalogEpoch} from './source-catalog';

export const EXPORT_FORMATS=['STEP','STL','3MF'] as const;
export type ExportFormat=(typeof EXPORT_FORMATS)[number];
export type ExportChoice={entry:string;builder:string;name:string};

const FORMAT_NOTE:Record<ExportFormat,string>={
  STEP:'Exact CAD surfaces, in millimetres.',
  STL:'Triangle mesh, in millimetres.',
  '3MF':'Triangle mesh for slicing, in millimetres. Same tessellation as STL.',
};

const modelKey=(model:ExportChoice)=>`${model.entry}\n${model.builder}`;

export function defaultExportFormat(entry?:string):ExportFormat{
  const extension=entry?.split('.').pop()?.toLowerCase();
  if(extension==='stl')return 'STL';
  if(extension==='3mf')return '3MF';
  return 'STEP';
}

function fallbackName(entry:string,builder:string){
  if(builder==='$file')return entry.split('/').pop()||entry;
  return builder.split(':')[0].replace(/_/g,' ').replace(/^./,letter=>letter.toUpperCase());
}

type Folder={path:string;name:string;folders:Folder[];models:ExportChoice[]};

function buildTree(models:ExportChoice[]):Folder{
  const root:Folder={path:'',name:'',folders:[],models:[]};
  for(const model of models){
    const parts=model.entry.split('/').slice(0,-1);
    let node=root,path='';
    for(const part of parts){
      path=path?`${path}/${part}`:part;
      let child=node.folders.find(folder=>folder.name===part);
      if(!child){child={path,name:part,folders:[],models:[]};node.folders.push(child);}
      node=child;
    }
    node.models.push(model);
  }
  const sort=(folder:Folder)=>{
    folder.folders.sort((a,b)=>a.name.localeCompare(b.name));
    folder.models.sort((a,b)=>a.name.localeCompare(b.name)||a.entry.localeCompare(b.entry));
    folder.folders.forEach(sort);
  };
  sort(root);
  return root;
}

/** Folders that contain the open model. Empty when nothing is open, so the tree stays collapsed. */
function openFolderPaths(entry?:string){
  const paths=new Set<string>();
  if(!entry)return paths;
  let path='';
  for(const part of entry.split('/').slice(0,-1)){
    if(!part)continue;
    path=path?`${path}/${part}`:part;
    paths.add(path);
  }
  return paths;
}

export function ExportDialog({open,workspace,revision,currentEntry,currentBuilder,busy,status,failure,onClose,onExport}:{
  open:boolean;workspace:string;revision:string;currentEntry?:string;currentBuilder?:string;busy?:boolean;status?:string;failure?:string;
  onClose:()=>void;onExport:(models:ExportChoice[],format:ExportFormat)=>void;
}){
  const [query,setQuery]=useState('');
  const [models,setModels]=useState<ExportChoice[]>([]);
  const [loading,setLoading]=useState(false);
  const [error,setError]=useState('');
  const [selected,setSelected]=useState<Set<string>>(()=>new Set());
  const [focused,setFocused]=useState('');
  const [format,setFormat]=useState<ExportFormat>('STEP');
  const popup=useRef<HTMLDivElement>(null),input=useRef<HTMLInputElement>(null),seeded=useRef(false);
  const titleId=useId();
  const catalogEpoch=useSourceCatalogEpoch();
  const close=useRef(onClose);close.current=onClose;
  const hasPython=open&&models.some(model=>model.entry.endsWith('.py'));
  useEffect(()=>{
    if(!hasPython)return;
    return connectNativeStream('prepare_thumbnail_runtime',new Channel(),()=>{});
  },[hasPython]);
  useEffect(()=>{if(!open)seeded.current=false;},[open]);
  useEffect(()=>{
    if(!open)return;
    let active=true;
    setQuery('');setLoading(true);setError('');
    loadSourceIndex(undefined,workspace,revision).then(result=>{
      if(!active)return;
      const listed=indexedModels(result.files).map(({file,builder})=>({entry:file.path,builder:builder.id,name:modelCaption(builder)}));
      if(currentEntry&&currentBuilder&&!listed.some(model=>model.entry===currentEntry&&model.builder===currentBuilder)){
        listed.unshift({entry:currentEntry,builder:currentBuilder,name:fallbackName(currentEntry,currentBuilder)});
      }
      setModels(listed);
      if(!seeded.current){
        seeded.current=true;
        const current=currentEntry&&currentBuilder?listed.find(model=>model.entry===currentEntry&&model.builder===currentBuilder):undefined;
        const key=current?modelKey(current):'';
        setSelected(key?new Set([key]):new Set());
        setFocused(key||(listed[0]?modelKey(listed[0]):''));
        setFormat(defaultExportFormat(current?.entry??currentEntry));
      }
    }).catch(value=>{if(active)setError(errorText(value));}).finally(()=>{if(active)setLoading(false);});
    return()=>{active=false;};
  },[open,workspace,revision,catalogEpoch,currentEntry,currentBuilder]);
  useEffect(()=>{
    if(!open)return;
    input.current?.focus();
    const escape=(event:KeyboardEvent)=>{
      if(event.key!=='Escape'||busy)return;
      event.preventDefault();event.stopPropagation();close.current();
    };
    document.addEventListener('keydown',escape,true);
    return()=>document.removeEventListener('keydown',escape,true);
  },[open,busy]);
  useEffect(()=>{
    if(!open||!focused)return;
    popup.current?.querySelector('[data-export-focused="true"]')?.scrollIntoView({block:'nearest'});
  },[open,focused,query,models.length]);
  const search=normalizeFuzzy(query);
  const visible=useMemo(()=>{
    if(!search)return models;
    return models.flatMap(model=>{
      const score=fuzzyScoreBest(search,[model.name,model.entry]);
      return score===null?[]:[{model,score}];
    }).sort((a,b)=>a.score-b.score).map(({model})=>model);
  },[models,search]);
  const tree=useMemo(()=>buildTree(search?[]:models),[models,search]);
  const openPaths=useMemo(()=>openFolderPaths(currentEntry),[currentEntry]);
  const focusedModel=models.find(model=>modelKey(model)===focused);
  const visibleKeys=visible.map(modelKey);
  const selectedVisible=visibleKeys.filter(key=>selected.has(key)).length;
  function toggle(key:string){
    if(busy)return;
    setFocused(key);
    setSelected(current=>{
      const next=new Set(current);
      if(next.has(key))next.delete(key);else next.add(key);
      return next;
    });
  }
  function toggleVisible(){
    if(busy||!visibleKeys.length)return;
    const clear=selectedVisible===visibleKeys.length;
    setSelected(current=>{
      const next=new Set(current);
      for(const key of visibleKeys){if(clear)next.delete(key);else next.add(key);}
      return next;
    });
  }
  function confirm(){
    if(busy)return;
    const chosen=models.filter(model=>selected.has(modelKey(model)));
    if(chosen.length)onExport(chosen,format);
  }
  if(!open)return null;
  const row=(model:ExportChoice)=>{
    const key=modelKey(model);
    const current=model.entry===currentEntry&&model.builder===currentBuilder;
    return <li key={key}>
      <div className={`export-row${focused===key?' is-focused':''}`}>
        <input type="checkbox" checked={selected.has(key)} disabled={busy} aria-label={`Include ${model.name}`} onChange={()=>toggle(key)}/>
        <button type="button" className="export-row-main" data-export-focused={focused===key?'true':undefined} disabled={busy} onClick={()=>setFocused(key)}>
          {modelThumbnail(model.entry,model.builder,workspace)}
          <span className="quick-model-copy"><strong>{model.name}</strong><small>{model.entry}</small></span>
          {current&&<span className="quick-model-current">Open</span>}
        </button>
      </div>
    </li>;
  };
  return createPortal(<div className="export-dialog-backdrop" role="presentation" onMouseDown={event=>{if(!busy&&event.target===event.currentTarget)onClose();}}>
    <div ref={popup} className="export-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <h2 id={titleId}>Export</h2>
        <button type="button" className="icon-button" aria-label="Close export" disabled={busy} onClick={onClose}><Icon name="close" size={16}/></button>
      </header>
      <div className="export-dialog-body">
        <section className="export-browser" aria-label="Models to export">
          <div className="export-search"><Icon name="search" size={15}/><input ref={input} type="search" aria-label="Search models" placeholder="Search models…" value={query} disabled={busy} onChange={event=>setQuery(event.target.value)} onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();confirm();}}}/></div>
          <div className="export-browser-tools">
            <span>{selected.size===1?'1 model':`${selected.size} models`}</span>
            <button type="button" disabled={busy||!visibleKeys.length} onClick={toggleVisible}>{visibleKeys.length>0&&selectedVisible===visibleKeys.length?'Clear':'Select all'}</button>
          </div>
          <div className="export-list" aria-busy={loading}>
            {loading&&<p className="export-empty" role="status">Indexing project models…</p>}
            {error&&<p className="export-empty" role="alert">{error}</p>}
            {!loading&&!error&&!!search&&<ul className="export-tree" aria-label="Matching models">{visible.map(row)}{!visible.length&&<li><p className="export-empty" role="status">No matching models</p></li>}</ul>}
            {!loading&&!error&&!search&&(models.length
              ?<ul className="export-tree" aria-label="Project models"><ExportFolder folder={tree} row={row} openPaths={openPaths}/></ul>
              :<p className="export-empty" role="status">No models found in this project</p>)}
          </div>
        </section>
        <aside className="export-preview" aria-label="Model preview">
          {focusedModel?<>
            <div className="export-preview-stage">
              <StlThumbnail workspace={workspace} path={thumbnailPath(focusedModel.entry,focusedModel.builder)} pixels={256} fallback={<Icon name="cube" size={42}/>} loading={<span className="model-opening-spinner"/>}/>
            </div>
            <strong>{focusedModel.name}</strong>
            <small>{focusedModel.entry}</small>
            {format==='STEP'&&focusedModel.entry.toLowerCase().endsWith('.stl')&&<p>STEP rebuilds CAD surfaces from this mesh. STL or 3MF keeps the triangles.</p>}
          </>:<p className="export-empty">Select a model to preview it.</p>}
        </aside>
      </div>
      <footer>
        <div className="export-formats" role="radiogroup" aria-label="Export format">
          {EXPORT_FORMATS.map(item=><button key={item} type="button" role="radio" aria-checked={format===item} disabled={busy} className={format===item?'is-selected':''} onClick={()=>setFormat(item)}>{item}</button>)}
          <span>{FORMAT_NOTE[format]}</span>
        </div>
        <div className="export-actions">
          {failure&&!busy&&<span className="export-status export-failure" role="alert">{failure}</span>}
          {busy&&<span className="export-status" role="status">{status||'Exporting…'}</span>}
          <button type="button" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="button" className="primary-button" disabled={busy||!selected.size} onClick={confirm}><Icon name="export" size={14}/>{selected.size>1?`Export ${selected.size}`:'Export'}</button>
        </div>
      </footer>
    </div>
  </div>,document.body);
}

function ExportFolder({folder,row,openPaths}:{folder:Folder;row:(model:ExportChoice)=>React.ReactNode;openPaths:Set<string>}){
  return <>
    {folder.folders.map(child=><ExportBranch key={child.path} folder={child} row={row} openPaths={openPaths}/>)}
    {folder.models.map(row)}
  </>;
}

function ExportBranch({folder,row,openPaths}:{folder:Folder;row:(model:ExportChoice)=>React.ReactNode;openPaths:Set<string>}){
  // Closed folders stay unmounted, so their thumbnails are not rendered until the user opens them.
  const [open,setOpen]=useState(()=>openPaths.has(folder.path));
  return <li>
    <details open={open} onToggle={event=>{
      const next=event.currentTarget.open;
      setOpen(current=>current===next?current:next);
    }}>
      <summary><Icon name="folder" size={14}/><span>{folder.name}</span></summary>
      {open&&<ul><ExportFolder folder={folder} row={row} openPaths={openPaths}/></ul>}
    </details>
  </li>;
}
