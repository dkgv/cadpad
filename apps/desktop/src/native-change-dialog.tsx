/**
 * Describe change (G03). Replaces source editing: a plain-language request, a
 * before/after visual preview, dimension and affected-part summaries, and
 * Apply, Cancel, Retry and Undo. Failed drafts stay in their own list.
 */
import React,{useState} from 'react';

export type ChangeDimension={name:string;label:string;unit:string;before:number;after:number};
export type ChangeDraft={
  id:string;
  /** What the user asked for, in their own words. */
  request:string;
  /** One line describing the visible result. */
  summary:string;
  dimensions:ChangeDimension[];
  affectedParts:string[];
  /** Outline caption for each visual preview. */
  preview:{before:string;after:string};
};
export type ChangeStatus='draft'|'applying'|'applied'|'failed';

const format=(value:number)=>Number.isFinite(value)?String(Math.round(value*1000)/1000):'—';

export function dimensionSummary(dimensions:ChangeDimension[]){
  return dimensions.map(dimension=>`${dimension.label}: ${format(dimension.before)} → ${format(dimension.after)} ${dimension.unit}`.replace('  ',' '));
}

export function affectedPartsText(parts:string[]){
  if(!parts.length)return 'No other parts change.';
  return `Affects ${parts.length} part${parts.length===1?'':'s'}: ${parts.join(', ')}.`;
}

/** Scale the preview outline so the visual difference tracks the first dimension change. */
export function previewScale(draft:ChangeDraft){
  const dimension=draft.dimensions.find(item=>item.before>0);
  if(!dimension)return {before:1,after:1};
  const clamp=(value:number)=>Math.max(0.35,Math.min(1.75,value));
  return {before:1,after:clamp(dimension.after/dimension.before)};
}

function OutlinePreview({caption,label,scale}:{caption:string;label:string;scale:number}){
  const width=Math.round(72*scale);
  return <figure className="native-outline-preview">
    <svg width="96" height="72" viewBox="0 0 96 72" role="img" aria-label={`${label}: ${caption}`}>
      <rect x={48-width/2} y="20" width={width} height="32" rx="2" fill="none" stroke="currentColor" strokeWidth="1.5"/>
    </svg>
    <figcaption>{label} · {caption}</figcaption>
  </figure>;
}

export function NativeChangeDialog({
  draft,status,error,canUndo,disabled,failedDrafts=[],history=[],onRequest,onApply,onCancel,onRetry,onUndo,onDiscardDraft,
}:{
  draft:ChangeDraft;
  status:ChangeStatus;
  error?:string;
  canUndo?:boolean;
  disabled?:boolean;
  /** Drafts that failed to apply; kept apart from applied history. */
  failedDrafts?:ChangeDraft[];
  /** Already applied changes, shown as history. */
  history?:string[];
  onRequest?:(text:string)=>void;
  onApply:()=>void;
  onCancel:()=>void;
  onRetry:()=>void;
  onUndo:()=>void;
  onDiscardDraft?:(id:string)=>void;
}){
  const [request,setRequest]=useState(draft.request);
  const scale=previewScale(draft);
  const applying=status==='applying';
  const settled=status==='applied';
  return <section className="native-change-dialog" role="region" aria-label="Describe change">
    <header>
      <h3>Describe change</h3>
      <p className="muted">Say what you want in your own words. Cadpad rebuilds the model; nothing to edit here.</p>
    </header>
    <label htmlFor={`change-request:${draft.id}`}>What should change?</label>
    <input id={`change-request:${draft.id}`} type="text" aria-label="Describe the change" value={request} disabled={disabled||applying}
      onChange={event=>setRequest(event.target.value)}
      onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();onRequest?.(request);}}}/>
    {onRequest&&<button type="button" disabled={disabled||applying||!request.trim()} onClick={()=>onRequest(request)}>Preview change</button>}
    <p className="native-change-summary">{draft.summary}</p>
    <div className="native-change-preview" aria-label="Before and after preview">
      <OutlinePreview caption={draft.preview.before} label="Before" scale={scale.before}/>
      <OutlinePreview caption={draft.preview.after} label="After" scale={scale.after}/>
    </div>
    <section aria-label="Dimensions">
      <h4>Dimensions</h4>
      <dl className="native-change-dimensions">
        {draft.dimensions.map(dimension=><React.Fragment key={dimension.name}>
          <dt>{dimension.label}</dt>
          <dd>{format(dimension.before)} → {format(dimension.after)} {dimension.unit}</dd>
        </React.Fragment>)}
      </dl>
      {!draft.dimensions.length&&<p className="muted">No dimension changes.</p>}
    </section>
    <p className="native-change-affected">{affectedPartsText(draft.affectedParts)}</p>
    {status==='failed'&&error&&<p role="alert">{error}</p>}
    <div className="native-change-actions">
      {!settled&&<button type="button" disabled={disabled||applying} onClick={onApply}>{applying?'Applying…':'Apply'}</button>}
      {!settled&&<button type="button" disabled={applying} onClick={onCancel}>Cancel</button>}
      {status==='failed'&&<button type="button" disabled={disabled||applying} onClick={onRetry}>Retry</button>}
      {settled&&canUndo&&<button type="button" disabled={disabled} onClick={onUndo}>Undo</button>}
      {settled&&<button type="button" onClick={onCancel}>Close</button>}
    </div>
    {applying&&<p role="status">Applying the change…</p>}
    {!!failedDrafts.length&&<section aria-label="Failed drafts" className="native-failed-drafts">
      <h4>Failed drafts</h4>
      <ul>{failedDrafts.map(failed=><li key={failed.id}>
        <span>{failed.request}</span>
        <button type="button" disabled={disabled} onClick={()=>onDiscardDraft?.(failed.id)}>Discard</button>
      </li>)}</ul>
    </section>}
    {!!history.length&&<section aria-label="Applied changes" className="native-change-history">
      <h4>Applied</h4>
      <ul>{history.map((entry,index)=><li key={index}>{entry}</li>)}</ul>
    </section>}
  </section>;
}
