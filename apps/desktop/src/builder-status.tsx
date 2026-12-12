import React,{useEffect,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';

export type BuilderStatus={
  status:'none'|'in_sync'|'merged'|'absorbed'|'pending_conflict'|'failed'|'base_unknown';
  reason?:string;builder?:string;reconciling?:boolean;
  clusters?:{bbox?:[number[],number[]];applied?:boolean}[];
  steps?:{status?:string}[];
  choices?:string[];
};
type Choice='use_builder'|'keep_edits';
type Vec3=[number,number,number];

/** Union of the held (unapplied) cluster boxes, or of all clusters when none is marked. */
export function heldBounds(status:BuilderStatus):{min:Vec3;max:Vec3}|null{
  const boxes=(status.clusters||[]).filter(item=>item.bbox&&item.bbox[0]?.length===3&&item.bbox[1]?.length===3);
  const held=boxes.filter(item=>item.applied===false),use=held.length?held:boxes;
  if(!use.length)return null;
  const min:Vec3=[Infinity,Infinity,Infinity],max:Vec3=[-Infinity,-Infinity,-Infinity];
  for(const item of use)for(let axis=0;axis<3;axis++){min[axis]=Math.min(min[axis],item.bbox![0][axis]);max[axis]=Math.max(max[axis],item.bbox![1][axis]);}
  return [...min,...max].every(Number.isFinite)?{min,max}:null;
}

/** Quiet indicator while Cadpad merges a builder change into the edited STL. */
export function BuilderReconciling({status}:{status?:BuilderStatus|null}){
  if(!status?.reconciling)return null;
  return <span className="builder-reconciling muted" role="status">Updating from builder…</span>;
}

/**
 * Non-blocking notice about the open edited STL's builder link. Shows a choice when the builder
 * changed an area the user edited, and a dismissible line when a merge could not run.
 * While a merge is running the project is re-read until it settles.
 */
export function BuilderNotice({workspace,revision,status,refresh,onShow,onError}:{workspace:string;revision:string;status?:BuilderStatus|null;refresh:()=>Promise<void>;onShow:(bounds:{min:Vec3;max:Vec3})=>void;onError:(text:string)=>void}){
  const [busy,setBusy]=useState<Choice|null>(null),[dismissed,setDismissed]=useState('');
  const reconciling=!!status?.reconciling;
  useEffect(()=>{
    if(!reconciling)return;
    const timer=setInterval(()=>{void refresh().catch(()=>{});},1500);
    return()=>clearInterval(timer);
  },[reconciling,workspace,refresh]);
  if(!status)return null;
  const key=`${workspace}:${revision}:${status.status}:${status.reason||''}`;
  if(status.status==='pending_conflict'){
    const total=(status.steps||[]).filter(step=>step.status==='superseded').length;
    const count=total||(status.steps||[]).length,bounds=heldBounds(status);
    const resolve=async(choice:Choice)=>{
      setBusy(choice);
      try{await invoke('resolve_builder_change',{workspace,choice});await refresh();}
      catch(error){onError(error instanceof Error?error.message:typeof error==='string'?error:(error as {message?:string})?.message||'Could not resolve the builder change.');}
      finally{setBusy(null);}
    };
    return <div className="builder-notice builder-conflict" role="status" aria-label="Builder change">
      <span>{count?`The builder changed the area of ${count} of your mesh ${count===1?'edit':'edits'}.`:'The builder changed an area you edited.'}</span>
      {bounds&&<button type="button" disabled={!!busy} onClick={()=>onShow(bounds)}>Show me</button>}
      <button type="button" className="primary-button" disabled={!!busy} onClick={()=>void resolve('use_builder')}>{busy==='use_builder'?'Applying…':'Use builder design'}</button>
      <button type="button" disabled={!!busy} onClick={()=>void resolve('keep_edits')}>{busy==='keep_edits'?'Keeping…':'Keep my edits'}</button>
    </div>;
  }
  if((status.status==='failed'||status.status==='base_unknown')&&dismissed!==key){
    return <div className="builder-notice builder-info" role="status" aria-label="Builder change">
      <span>Couldn't merge the latest builder change{status.reason?`: ${status.reason}`:'.'}</span>
      <button type="button" className="icon-button" aria-label="Dismiss" onClick={()=>setDismissed(key)}>×</button>
    </div>;
  }
  return null;
}
