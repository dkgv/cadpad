import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {CadViewport,diffSurfaces,type ReviewDiff,type SceneModel} from '@cadpad/viewer';
import {captureSurfaces,volumeChange} from './model-review';
import type {HistoryModel} from './source-catalog';
import {useLengthUnit} from './units';
import {Icon} from './ui';

type Row={label:string;revision:string;workspace:string;current:boolean;parts:number;created_at?:number|null};
type Timeline={entries:Row[];truncated:boolean};
type Opened={workspace:string;revision:string;model:SceneModel;temporary:boolean};
type Version={model:SceneModel;buffers:Map<string,ArrayBuffer>;rebuilt:boolean;bytes:number};
/** The scene on the canvas. A new object for every completed load, so the highlight is reapplied. */
type Shown={index:number;key:string};

const CACHE_BYTES=256*1024*1024;
const DEBOUNCE_MS=120;
/** Cached versions appear sooner than this, so stepping through them never flashes the loading effect. */
const BUSY_AFTER_MS=300;
const SCENE='model-history';
const keyOf=(row:Row)=>`${row.workspace}:${row.revision}`;
const errorText=(value:unknown)=>value instanceof Error?value.message:typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):String(value);
const whenText=(timestamp?:number|null)=>timestamp?new Date(timestamp).toLocaleString(undefined,{month:'short',day:'numeric',year:'numeric',hour:'2-digit',minute:'2-digit'}):'No recorded time';
/** The viewer and the diff get copies: cached bytes are never detached or changed. */
const loaderFor=(version:Version)=>(handle:string)=>{
  const buffer=version.buffers.get(handle);
  return buffer?Promise.resolve(buffer.slice(0)):Promise.reject(new Error('Display data is missing'));
};

/** All display data of one version, or null once the dialog has closed. A temporary rebuild is released here. */
async function fetchVersion(row:Row,alive:()=>boolean,rebuild=false):Promise<Version|null>{
  const opened=await invoke<Opened>('open_model_version',{workspace:row.workspace,revision:row.revision,rebuild});
  try{
    if(!alive())return null;
    const handles=[...new Set(opened.model.parts.flatMap(part=>Object.values(part.mesh.buffers).map(buffer=>buffer.handle)))];
    const buffers=new Map(await Promise.all(handles.map(async handle=>[handle,await invoke<ArrayBuffer>('model_version_artifact',{workspace:opened.workspace,revision:opened.revision,handle})] as const)));
    return {model:opened.model,buffers,rebuilt:opened.temporary,bytes:[...buffers.values()].reduce((sum,buffer)=>sum+buffer.byteLength,0)};
  }catch(error){
    // Retained meshes can be collected between the check and the read.
    if(!opened.temporary&&!rebuild&&alive())return fetchVersion(row,alive,true);
    throw error;
  }finally{
    if(opened.temporary)void invoke('close_requirement_replay',{workspace:opened.workspace}).catch(()=>{});
  }
}

/** Every version of one model on its own canvas. Nothing here changes the model; restoring goes through the caller. */
export function ModelTimelineDialog({workspace,model,restoreWorkspace,busy,onRestore,onClose}:{workspace:string;model:HistoryModel;/** The open model's workspace: only its versions can be restored. */restoreWorkspace?:string;busy:boolean;onRestore:(revision:string)=>void;onClose:()=>void}){
  const length=useLengthUnit();
  const [timeline,setTimeline]=useState<Timeline|null>(null),[error,setError]=useState('');
  const [index,setIndex]=useState(0),[target,setTarget]=useState<number|null>(null);
  const [shown,setShown]=useState<Shown|null>(null);
  const [highlight,setHighlight]=useState(true);
  const [diff,setDiff]=useState<{of:Shown;value?:ReviewDiff;failed?:boolean}|null>(null);
  /** Bumped when the cache or the failures change. */
  const [tick,setTick]=useState(0);
  const canvas=useRef<HTMLDivElement>(null),viewport=useRef<CadViewport|null>(null),closeButton=useRef<HTMLButtonElement>(null);
  const cache=useRef(new Map<string,Version>()),failures=useRef(new Map<string,string>()),preloaded=useRef(new Set<string>());
  const alive=useRef(true),pumping=useRef(false),presenting=useRef<string|null>(null),loads=useRef(0);
  const entries=timeline?.entries??[];
  const rows=useRef<Row[]>([]);rows.current=entries;
  const selected=useRef(0);selected.current=index;
  const wanted=useRef<number|null>(null);wanted.current=target;
  const wantsHighlight=useRef(highlight);wantsHighlight.current=highlight;
  const close=useRef(onClose);close.current=onClose;

  useEffect(()=>{alive.current=true;return()=>{alive.current=false;cache.current.clear();};},[]);
  useEffect(()=>{
    let active=true;
    invoke<Timeline>('model_timeline',{workspace,entry:model.entry,builder:model.builder}).then(value=>{
      if(!active)return;
      const last=Math.max(0,value.entries.length-1);
      setTimeline(value);setIndex(last);setTarget(value.entries.length?last:null);
    }).catch(value=>{if(active)setError(errorText(value));});
    return()=>{active=false;};
  },[workspace,model.entry,model.builder]);
  useEffect(()=>{
    if(!canvas.current)return;
    try{
      viewport.current=new CadViewport(canvas.current,()=>{},()=>{},state=>{
        if(state==='restored'){presenting.current=null;setShown(null);setTick(value=>value+1);}
      });
    }catch(value){setError(errorText(value));}
    return()=>{loads.current++;viewport.current?.dispose();viewport.current=null;presenting.current=null;};
  },[]);
  // The label follows the slider at once; loading waits for it to settle.
  useEffect(()=>{
    if(!rows.current.length)return;
    const timer=setTimeout(()=>setTarget(index),DEBOUNCE_MS);
    return()=>clearTimeout(timer);
  },[index]);

  const store=(key:string,version:Version)=>{
    const map=cache.current;
    map.set(key,version);
    const now=wanted.current??0;
    const keep=new Set([key,presenting.current,...[now,now-1].map(at=>rows.current[at]&&keyOf(rows.current[at]))]);
    let total=[...map.values()].reduce((sum,item)=>sum+item.bytes,0);
    for(const [old,item] of map){
      if(total<=CACHE_BYTES)break;
      if(keep.has(old))continue;
      map.delete(old);total-=item.bytes;
    }
  };
  /** The next version to fetch: the selection, the one it is compared with, then each neighbour once. */
  const nextFetch=():Row|null=>{
    const at=wanted.current;
    if(at===null)return null;
    const missing=(position:number)=>{
      const row=rows.current[position];
      return row&&!cache.current.has(keyOf(row))&&!failures.current.has(keyOf(row))?row:null;
    };
    const needed=missing(at)??(wantsHighlight.current?missing(at-1):null);
    if(needed||at!==selected.current)return needed;
    for(const position of [at-1,at+1]){
      const row=missing(position);
      if(row&&!preloaded.current.has(keyOf(row))){preloaded.current.add(keyOf(row));return row;}
    }
    return null;
  };
  // One fetch (and so one backend rebuild) at a time; each finished one picks the newest selection.
  const pump=async()=>{
    if(pumping.current)return;
    pumping.current=true;
    try{
      for(let row=nextFetch();alive.current&&row;row=nextFetch()){
        const key=keyOf(row);
        try{
          const version=await fetchVersion(row,()=>alive.current);
          if(version&&alive.current)store(key,version);
        }catch(value){failures.current.set(key,errorText(value));}
        if(alive.current)setTick(value=>value+1);
      }
    }finally{pumping.current=false;}
  };
  useEffect(()=>{preloaded.current.clear();},[target]);
  useEffect(()=>{void pump();},[target,highlight,tick,timeline]);

  // Present the selected version once it is cached; the previous scene stays until then.
  useEffect(()=>{
    const view=viewport.current,row=target===null?undefined:rows.current[target];
    if(!view||!row||target===null)return;
    const key=keyOf(row),version=cache.current.get(key);
    if(!version)return;
    // Least recently shown is evicted first.
    cache.current.delete(key);cache.current.set(key,version);
    if(presenting.current===key)return;
    if(presenting.current!==null)view.keepCameraOnNextLoad();
    presenting.current=key;
    const load=++loads.current;
    view.load(version.model,row.revision,loaderFor(version),SCENE).then(()=>{
      if(load===loads.current&&alive.current)setShown({index:target,key});
    }).catch(value=>{
      if(load!==loads.current||!alive.current)return;
      // Not null: the next version still keeps the camera.
      presenting.current='';failures.current.set(key,errorText(value));cache.current.delete(key);setTick(count=>count+1);
    });
  },[target,tick]);

  const previousRow=shown&&shown.index>0?entries[shown.index-1]:undefined;
  const previousKey=previousRow&&keyOf(previousRow);
  const previousReady=!!previousKey&&cache.current.has(previousKey);
  const previousFailed=!!previousKey&&failures.current.has(previousKey);
  useEffect(()=>{
    const view=viewport.current;
    view?.setReview(null);setDiff(null);
    if(!view||!highlight||!shown||!previousRow||!previousKey)return;
    if(previousFailed){setDiff({of:shown,failed:true});return;}
    const row=entries[shown.index],before=cache.current.get(previousKey),after=cache.current.get(shown.key);
    if(!row||!before||!after)return;
    let active=true;
    void (async()=>{
      try{
        const [old,now]=await Promise.all([
          captureSurfaces(previousRow.workspace,previousRow.revision,before.model,loaderFor(before)),
          captureSurfaces(row.workspace,row.revision,after.model,loaderFor(after)),
        ]);
        // Let the new scene paint before the synchronous diff.
        await new Promise(resolve=>setTimeout(resolve,16));
        if(!active||selected.current!==shown.index||presenting.current!==shown.key)return;
        const value=diffSurfaces(old.parts,now.parts);
        view.setReview(value);setDiff({of:shown,value});
      }catch{if(active)setDiff({of:shown,failed:true});}
    })();
    return()=>{active=false;};
  },[shown,highlight,previousReady,previousFailed]);

  const count=entries.length;
  const step=(delta:number)=>setIndex(value=>Math.max(0,Math.min(rows.current.length-1,value+delta)));
  useEffect(()=>{
    const previous=document.activeElement as HTMLElement|null;
    closeButton.current?.focus();
    const keydown=(event:KeyboardEvent)=>{
      const delta=event.key==='ArrowLeft'?-1:event.key==='ArrowRight'?1:0;
      if(event.key!=='Escape'&&!delta)return;
      event.preventDefault();event.stopPropagation();
      if(delta)step(delta);else close.current();
    };
    // Capture: the 3D viewer binds Escape to its own shortcut and stops it on its container.
    window.addEventListener('keydown',keydown,true);
    return()=>{window.removeEventListener('keydown',keydown,true);previous?.focus();};
  },[]);

  const row=entries[index];
  const failure=row?failures.current.get(keyOf(row)):undefined;
  const loading=!error&&(!timeline||!!row&&!failure&&shown?.key!==keyOf(row));
  const current=!!row&&shown?.key===keyOf(row);
  // A version on the canvas gets the main canvas' rebuild tint while the next one loads.
  const replacing=loading&&!!shown;
  const [busyView,setBusyView]=useState(false);
  useEffect(()=>{
    if(!replacing){setBusyView(false);return;}
    const timer=setTimeout(()=>setBusyView(true),BUSY_AFTER_MS);
    return()=>clearTimeout(timer);
  },[replacing]);
  useEffect(()=>{viewport.current?.setRebuilding(busyView&&replacing);},[busyView,replacing]);
  const retry=()=>{
    if(!row)return;
    failures.current.delete(keyOf(row));setTick(value=>value+1);
  };
  const comparison=diff&&diff.of===shown?diff:null;
  const volume=comparison?.value?volumeChange(comparison.value.volumeBefore,comparison.value.volumeAfter,length):null;
  const titleId='model-timeline-title';
  return createPortal(<div className="timeline-backdrop" role="presentation" onMouseDown={event=>{if(event.target===event.currentTarget)onClose();}}>
    <section className="timeline" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <div>
          <span className="eyebrow">Model history</span>
          <h2 id={titleId}>{model.name}</h2>
          <span className="muted">{row?`Version ${index+1} of ${count}`:''}{timeline?.truncated?` · newest ${count} shown`:''}</span>
        </div>
        <button ref={closeButton} type="button" className="icon-button" onClick={onClose} aria-label="Close model history"><Icon name="close" size={16}/></button>
      </header>
      <div className="timeline-stage">
        <div ref={canvas} className="timeline-canvas" aria-label="Model history viewer"/>
        {busyView&&replacing&&<div className="build-preview-label" role="status">Loading version {index+1}…</div>}
        {loading&&!shown&&<div className="timeline-loading" role="status"><span className="model-opening-spinner" aria-hidden="true"/><span>{timeline?'Loading version…':'Reading history…'}</span></div>}
        {error&&<p className="timeline-message error" role="alert">{error}</p>}
        {!error&&timeline&&!count&&<p className="timeline-message" role="status">No versions of this model yet. Open and edit it to start its history.</p>}
        {!error&&failure&&<div className="timeline-message error" role="alert"><p>This version can’t be shown. {failure}</p><button type="button" onClick={retry}>Try again</button></div>}
        {current&&!!row&&cache.current.get(keyOf(row))?.rebuilt&&<span className="timeline-note">Rebuilt from saved source</span>}
        {current&&<div className="timeline-changes" role="status">
          {shown!.index===0?<span className="muted">{timeline?.truncated?'Oldest version shown':'First version'}</span>
            :!highlight?null
            :comparison?.failed?<span className="muted">The previous version is unavailable, so changes can’t be highlighted</span>
            :!comparison?.value?<span className="muted">Comparing…</span>
            :comparison.value.identical?<span className="muted">No geometry changes</span>
            :<>{!!comparison.value.added.length&&<span className="review-key added">Added</span>}{!!comparison.value.removed.length&&<span className="review-key removed">Removed</span>}{volume&&<span className="muted">{volume}</span>}</>}
        </div>}
      </div>
      <footer>
        <div className="timeline-scrub">
          <button type="button" className="icon-button" aria-label="Previous version" disabled={index<=0} onClick={()=>step(-1)}>‹</button>
          <input type="range" aria-label="Version" min={0} max={Math.max(0,count-1)} step={1} value={index} disabled={count<2}
            aria-valuetext={row?`${row.label}, ${whenText(row.created_at)}`:undefined} onChange={event=>setIndex(Number(event.target.value))}/>
          <button type="button" className="icon-button" aria-label="Next version" disabled={index>=count-1} onClick={()=>step(1)}>›</button>
        </div>
        <div className="timeline-details">
          <div>
            {row&&<><strong title={row.label}>{row.label}</strong><small>{whenText(row.created_at)} · {row.parts} {row.parts===1?'object':'objects'}{row.current?' · current':''}{count===1?' · the only version so far':''}</small></>}
          </div>
          <label><input type="checkbox" checked={highlight} onChange={event=>setHighlight(event.target.checked)}/>Highlight changes</label>
          {row&&row.workspace===restoreWorkspace&&!row.current&&!busy&&<button type="button" className="primary-button" onClick={()=>{onRestore(row.revision);onClose();}}>Restore this version</button>}
        </div>
      </footer>
    </section>
  </div>,document.body);
}
