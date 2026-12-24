import React,{useCallback,useEffect,useRef,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';

/** Mirrors `ProcessInfo` in crates/core/src/worker_processes.rs. */
export type ProcessInfo={
  worker?:string;workspace?:string;job?:string;name?:string;
  activity:'waiting'|'building'|'restoring'|'working'|'idle';
  detail?:string;elapsed_ms:number;memory_bytes?:number;
};
type Processes={processes:ProcessInfo[];memory_limit_bytes:number};
export type StatusSignal={tone:'working'|'error'|'warn'|'ready';label:string;detail?:string};

const REFRESH_MS=1000;
const ACTIVITY:Record<ProcessInfo['activity'],string>={waiting:'Waiting to build',building:'Building',restoring:'Restoring display',working:'Checking geometry',idle:'Idle'};

export function formatElapsed(ms:number){
  const seconds=Math.max(0,Math.floor(ms/1000));
  if(seconds<60)return `${seconds}s`;
  const minutes=Math.floor(seconds/60);
  return minutes<60?`${minutes}m ${seconds%60}s`:`${Math.floor(minutes/60)}h ${minutes%60}m`;
}
export function formatMemory(bytes:number){
  const mb=bytes/(1024*1024);
  return mb<1000?`${Math.max(1,Math.round(mb))} MB`:`${(mb/1024).toFixed(1)} GB`;
}
const keyOf=(item:ProcessInfo)=>item.job?`job:${item.job}`:`worker:${item.worker}`;
const failureText=(error:unknown)=>typeof error==='string'?error:(error as {message?:string}|null)?.message||'That did not work. Try again.';

function ProcessList(){
  const [state,setState]=useState<Processes|null>(null),[failure,setFailure]=useState(''),[stopping,setStopping]=useState<Set<string>>(()=>new Set());
  const active=useRef(true),loading=useRef(false);
  const refresh=useCallback(async()=>{
    if(loading.current)return;
    loading.current=true;
    try{
      const next=await invoke<Processes>('processes');
      if(!active.current)return;
      setState(next);
      // A stopped build stays marked until it is really gone.
      const present=new Set(next.processes.map(keyOf));
      setStopping(current=>[...current].every(key=>present.has(key))?current:new Set([...current].filter(key=>present.has(key))));
    }catch(error){if(active.current)setFailure(failureText(error));}
    finally{loading.current=false;}
  },[]);
  useEffect(()=>{
    active.current=true;void refresh();
    const timer=setInterval(()=>void refresh(),REFRESH_MS);
    return()=>{active.current=false;clearInterval(timer);};
  },[refresh]);
  async function end(item:ProcessInfo){
    const key=keyOf(item);
    setFailure('');setStopping(current=>new Set(current).add(key));
    try{
      if(item.job)await invoke('stop',{workspace:item.workspace,jobId:item.job});
      else await invoke('restart_worker',{worker:item.worker});
      await refresh();
    }catch(error){
      if(!active.current)return;
      setFailure(failureText(error));
      setStopping(current=>{const next=new Set(current);next.delete(key);return next;});
    }
  }
  const items=state?.processes??[];
  return <>
    {failure&&<p className="process-failure" role="alert">{failure}</p>}
    {state&&!items.length&&<p className="process-empty">Nothing running</p>}
    {!!items.length&&<ul className="process-list">{items.map(item=>{
      const key=keyOf(item),name=item.name||'Background work',idle=item.activity==='idle',ending=stopping.has(key);
      const action=idle?'Restart':'Stop';
      const facts=[idle?'':formatElapsed(item.elapsed_ms),item.memory_bytes?formatMemory(item.memory_bytes):''].filter(Boolean).join(' · ');
      return <li key={key} className={`process-row is-${item.activity}`}>
        <span className="status-signal-dot" aria-hidden="true"/>
        <div className="process-text">
          <strong title={name}>{name}</strong>
          <span title={item.detail}>{ACTIVITY[item.activity]}{item.detail?` · ${item.detail}`:''}</span>
        </div>
        <span className="process-facts">{facts}</span>
        <button type="button" disabled={ending} title={`${action}. Your model and history are kept.`} aria-label={`${action} ${name}`} onClick={()=>void end(item)}>{ending?(idle?'Restarting…':'Stopping…'):action}</button>
      </li>;
    })}</ul>}
  </>;
}

/** Status bar signal; opens the list of geometry workers and builds. */
export function StatusIndicator({signal}:{signal:StatusSignal}){
  const [open,setOpen]=useState(false),root=useRef<HTMLDivElement>(null),trigger=useRef<HTMLButtonElement>(null);
  useEffect(()=>{
    if(!open)return;
    const close=(event:PointerEvent)=>{if(!root.current?.contains(event.target as Node))setOpen(false);};
    document.addEventListener('pointerdown',close,true);
    return()=>document.removeEventListener('pointerdown',close,true);
  },[open]);
  return <div className={`status-indicator is-${signal.tone}`} ref={root} onKeyDown={event=>{if(open&&event.key==='Escape'){event.stopPropagation();setOpen(false);trigger.current?.focus();}}}>
    <button ref={trigger} type="button" className="status-indicator-trigger" title={signal.detail||'Show running processes'} aria-haspopup="dialog" aria-expanded={open} onClick={()=>setOpen(!open)}>
      <span className="status-signal-dot" aria-hidden="true"/>
      <span className="status-indicator-label" role="status" aria-live="polite">{signal.label}</span>
    </button>
    {open&&<section className="process-popover" role="dialog" aria-label="Running processes"><ProcessList/></section>}
  </div>;
}
