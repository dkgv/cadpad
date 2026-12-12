import React,{useEffect,useId,useLayoutEffect,useMemo,useRef,useState} from 'react';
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
export type PlatePart={instanceId:string;name:string};

const FORMAT_NOTE:Record<ExportFormat,string>={
  STEP:'Exact CAD surfaces, in millimetres.',
  STL:'Triangle mesh, in millimetres.',
  '3MF':'Selected models share one plate, at their published poses.',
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

/** Puts the focused model row inside the list pane. The dialog itself does not scroll. */
export function scrollExportList(pane:HTMLElement|null){
  const row=pane?.querySelector<HTMLElement>('[data-export-focused="true"]');
  if(!pane||!row)return false;
  const height=pane.clientHeight;
  if(!height){
    row.scrollIntoView({block:'nearest'});
    return true;
  }
  const bounds=pane.getBoundingClientRect(),entry=row.getBoundingClientRect();
  const top=bounds.top+pane.clientTop,bottom=top+height;
  if(entry.top<top||entry.bottom>bottom){
    const delta=(entry.top+entry.bottom)/2-(top+height/2);
    pane.scrollTop=Math.max(0,pane.scrollTop+delta);
  }
  return true;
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

export type ExportProgress={done:number;total:number};

export function ExportDialog({open,workspace,revision,currentEntry,currentBuilder,initialFormat,busy,cancelling,status,progress,failure,loadParts,onClose,onCancelExport,onExport}:{
  open:boolean;workspace:string;revision:string;currentEntry?:string;currentBuilder?:string;initialFormat?:ExportFormat;busy?:boolean;cancelling?:boolean;status?:string;progress?:ExportProgress|null;failure?:string;
  loadParts?:(model:ExportChoice)=>Promise<PlatePart[]>;
  onClose:()=>void;onCancelExport?:()=>void;onExport:(models:ExportChoice[],format:ExportFormat,plates?:Record<string,string[]>)=>void;
}){
  const [query,setQuery]=useState('');
  const [models,setModels]=useState<ExportChoice[]>([]);
  const [loading,setLoading]=useState(false);
  const [error,setError]=useState('');
  const [selected,setSelected]=useState<Set<string>>(()=>new Set());
  const [focused,setFocused]=useState('');
  const [format,setFormat]=useState<ExportFormat>('STEP');
  const [plateCatalog,setPlateCatalog]=useState<Map<string,PlatePart[]>>(()=>new Map());
  const [platePick,setPlatePick]=useState<Map<string,Set<string>>>(()=>new Map());
  const [plateLoading,setPlateLoading]=useState(false);
  const [plateError,setPlateError]=useState('');
  const popup=useRef<HTMLDivElement>(null),list=useRef<HTMLDivElement>(null),input=useRef<HTMLInputElement>(null),seeded=useRef(false);
  // The previous tree is still mounted on the first frame of a reopen, before this opening's index arrives.
  const prevOpen=useRef<boolean|null>(null),openTick=useRef(0);
  if(prevOpen.current!==open){if(open)openTick.current+=1;prevOpen.current=open;}
  const [settledTick,setSettledTick]=useState(0);
  const loadPlate=useRef(loadParts);loadPlate.current=loadParts;
  const plateCatalogRef=useRef(plateCatalog);plateCatalogRef.current=plateCatalog;
  const titleId=useId();
  const catalogEpoch=useSourceCatalogEpoch();
  const close=useRef(onClose);close.current=onClose;
  const hasPython=open&&models.some(model=>model.entry.endsWith('.py'));
  useEffect(()=>{
    if(!hasPython)return;
    return connectNativeStream('prepare_thumbnail_runtime',new Channel(),()=>{});
  },[hasPython]);
  useEffect(()=>{
    if(open)return;
    seeded.current=false;
    setPlateCatalog(new Map());setPlatePick(new Map());setPlateError('');setPlateLoading(false);
  },[open]);
  useEffect(()=>{setPlateCatalog(new Map());setPlatePick(new Map());setPlateError('');},[workspace,revision]);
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
        setFormat(initialFormat??defaultExportFormat(current?.entry??currentEntry));
      }
    }).catch(value=>{if(active)setError(errorText(value));}).finally(()=>{if(active){setSettledTick(openTick.current);setLoading(false);}});
    return()=>{active=false;};
  },[open,workspace,revision,catalogEpoch,currentEntry,currentBuilder,initialFormat]);
  useEffect(()=>{
    const load=loadPlate.current;
    if(!open||format!=='3MF'||!load)return;
    const pending=models.filter(model=>{
      const key=modelKey(model);
      return selected.has(key)&&!plateCatalogRef.current.has(key);
    });
    if(!pending.length)return;
    let active=true;
    setPlateLoading(true);setPlateError('');
    Promise.all(pending.map(async model=>{
      const key=modelKey(model);
      const parts=await load(model);
      return {key,parts};
    })).then(loaded=>{
      if(!active)return;
      setPlateCatalog(current=>{
        const next=new Map(current);
        for(const {key,parts} of loaded)next.set(key,parts);
        return next;
      });
      setPlatePick(current=>{
        const next=new Map(current);
        for(const {key,parts} of loaded){
          if(!next.has(key))next.set(key,new Set(parts.map(part=>part.instanceId)));
        }
        return next;
      });
    }).catch(value=>{if(active)setPlateError(errorText(value));}).finally(()=>{if(active)setPlateLoading(false);});
    return()=>{active=false;};
  },[open,format,selected,models]);
  const stopExport=useRef(onCancelExport);stopExport.current=onCancelExport;
  useEffect(()=>{
    if(!open)return;
    input.current?.focus();
    const escape=(event:KeyboardEvent)=>{
      if(event.key!=='Escape')return;
      event.preventDefault();event.stopPropagation();
      if(busy){if(!cancelling)stopExport.current?.();return;}
      close.current();
    };
    document.addEventListener('keydown',escape,true);
    return()=>document.removeEventListener('keydown',escape,true);
  },[open,busy,cancelling]);
  const currentKey=currentEntry&&currentBuilder?`${currentEntry}\n${currentBuilder}`:'';
  // Loading clears the tree. Scroll only after this opening's index has rendered the open model.
  useLayoutEffect(()=>{
    if(!open||loading||settledTick!==openTick.current||!currentKey||focused!==currentKey)return;
    scrollExportList(list.current);
  },[open,loading,settledTick,focused,currentKey,query,models.length]);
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
  function togglePart(key:string,instanceId:string){
    if(busy)return;
    setPlatePick(current=>{
      const next=new Map(current);
      const pick=new Set(next.get(key)??plateCatalog.get(key)?.map(part=>part.instanceId)??[]);
      if(pick.has(instanceId))pick.delete(instanceId);else pick.add(instanceId);
      next.set(key,pick);
      return next;
    });
  }
  const selectedModels=models.filter(model=>selected.has(modelKey(model)));
  // Plate rows include every selected model so several STLs share one 3MF.
  const plateRows=format==='3MF'?selectedModels.flatMap(model=>{
    const key=modelKey(model);
    const parts=plateCatalog.get(key);
    if(!parts)return [];
    return parts.map(part=>({key,model,part}));
  }):[];
  const plateRowOn=(key:string,instanceId:string)=>{
    const pick=platePick.get(key);
    return !pick||pick.has(instanceId);
  };
  const plateChecked=plateRows.filter(row=>plateRowOn(row.key,row.part.instanceId)).length;
  const plateMulti=selectedModels.length>1;
  const plateReady=format!=='3MF'||selectedModels.every(model=>plateCatalog.has(modelKey(model)));
  function togglePlate(){
    if(busy||!plateRows.length)return;
    const allOn=plateChecked===plateRows.length;
    setPlatePick(current=>{
      const next=new Map(current);
      const byKey=new Map<string,PlatePart[]>();
      for(const row of plateRows){
        const list=byKey.get(row.key)??[];
        list.push(row.part);
        byKey.set(row.key,list);
      }
      for(const [key,parts] of byKey)next.set(key,allOn?new Set():new Set(parts.map(part=>part.instanceId)));
      return next;
    });
  }
  const exportModels=selectedModels.filter(model=>{
    if(format!=='3MF')return true;
    const pick=platePick.get(modelKey(model));
    return !pick||pick.size>0;
  });
  function confirm(){
    if(busy||!exportModels.length)return;
    if(format!=='3MF'){onExport(exportModels,format);return;}
    const plates:Record<string,string[]>={};
    for(const model of exportModels){
      const key=modelKey(model);
      const pick=platePick.get(key);
      if(pick)plates[key]=[...pick];
    }
    onExport(exportModels,format,plates);
  }
  if(!open)return null;
  const row=(model:ExportChoice)=>{
    const key=modelKey(model);
    return <li key={key}>
      <div className={`export-row${focused===key?' is-focused':''}`}>
        <input type="checkbox" checked={selected.has(key)} disabled={busy} aria-label={`Include ${model.name}`} onChange={()=>toggle(key)}/>
        <button type="button" className="export-row-main" data-export-focused={focused===key?'true':undefined} disabled={busy} onClick={()=>setFocused(key)}>
          {modelThumbnail(model.entry,model.builder,workspace)}
          <span className="quick-model-copy"><strong>{model.name}</strong><small>{model.entry}</small></span>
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
          <div ref={list} className="export-list" aria-busy={loading}>
            {loading&&<p className="export-empty" role="status">Indexing project models…</p>}
            {error&&<p className="export-empty" role="alert">{error}</p>}
            {!loading&&!error&&!!search&&<ul className="export-tree" aria-label="Matching models">{visible.map(row)}{!visible.length&&<li><p className="export-empty" role="status">No matching models</p></li>}</ul>}
            {!loading&&!error&&!search&&(models.length
              ?<ul className="export-tree" aria-label="Project models"><ExportFolder folder={tree} row={row} openPaths={openPaths}/></ul>
              :<p className="export-empty" role="status">No models found in this project</p>)}
          </div>
        </section>
        <aside className={`export-preview${format==='3MF'?' has-plate':''}`} aria-label="Model preview">
          {focusedModel?<>
            <div className="export-preview-stage">
              <StlThumbnail workspace={workspace} path={thumbnailPath(focusedModel.entry,focusedModel.builder)} pixels={256} fallback={<Icon name="cube" size={42}/>} loading={<span className="model-opening-spinner"/>}/>
            </div>
            <strong>{focusedModel.name}</strong>
            <small>{focusedModel.entry}</small>
            {format==='STEP'&&focusedModel.entry.toLowerCase().endsWith('.stl')&&<p>STEP rebuilds CAD surfaces from this mesh. STL or 3MF keeps the triangles.</p>}
            {format==='3MF'&&<div className="export-plate">
              <div className="export-plate-tools">
                <span>{plateReady?`${plateChecked} of ${plateRows.length} on the plate`:'Plate'}</span>
                <button type="button" disabled={busy||!plateRows.length} onClick={togglePlate}>{plateRows.length>0&&plateChecked===plateRows.length?'Clear':'Select all'}</button>
              </div>
              {plateLoading&&!plateReady&&<p role="status">Loading parts…</p>}
              {plateError&&<p role="alert">{plateError}</p>}
              {plateReady&&plateRows.length>0&&<ul aria-label="Parts on the plate">{plateRows.map(row=>{
                const label=plateMulti?`${row.model.name} · ${row.part.name}`:row.part.name;
                return <li key={`${row.key}\n${row.part.instanceId}`}>
                  <input type="checkbox" checked={plateRowOn(row.key,row.part.instanceId)} disabled={busy} aria-label={`Include ${label} on the plate`} onChange={()=>togglePart(row.key,row.part.instanceId)}/>
                  <span>{label}</span>
                </li>;
              })}</ul>}
              <p>{plateMulti?'Selected models share one plate at their published poses.':'Checked parts stay at their published pose.'}</p>
            </div>}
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
          {busy&&<div className="export-progress" role="status" aria-live="polite">
            <div className="export-progress-track" aria-hidden="true">
              <span className={progress&&progress.total>0?'':'is-indeterminate'} style={progress&&progress.total>0?{width:`${Math.max(4,Math.min(100,Math.round(100*progress.done/progress.total)))}%`}:undefined}/>
            </div>
            <span className="export-status">{cancelling?'Cancelling…':(status||'Exporting…')}</span>
          </div>}
          <button type="button" disabled={busy&&(cancelling||!onCancelExport)} onClick={()=>{if(busy)onCancelExport?.();else onClose();}}>{busy?(cancelling?'Cancelling…':'Cancel'):'Cancel'}</button>
          <button type="button" className="primary-button" disabled={busy||!exportModels.length||(format==='3MF'&&!plateReady)} onClick={confirm}><Icon name="export" size={14}/>{format!=='3MF'&&exportModels.length>1?`Export ${exportModels.length}`:'Export'}</button>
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
      <summary aria-expanded={open}><Icon name="chevron" size={11}/><Icon name="folder" size={14}/><span>{folder.name}</span></summary>
      {open&&<ul><ExportFolder folder={folder} row={row} openPaths={openPaths}/></ul>}
    </details>
  </li>;
}
