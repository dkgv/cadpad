import {useEffect,useRef,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {formatQuantity} from './requirement-review';
import {useLengthUnit} from './units';
import {
  appliedSummary,candidateHeadline,choosePlacementOf,collapsedNote,describeMotion,LruCache,placedSummary,placementAskOf,
  type AppliedFix,type ChooseInstanceFix,type ChoosePlacementFix,type PlaceReply,type PlacementCandidate,type PosedPart,
} from './placement-review';

const errorText=(value:unknown)=>value instanceof Error?value.message:typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):String(value);

/** Rendered edge in device pixels; CSS shows it at half size. */
const PREVIEW_PIXELS=160;
const CONCURRENCY=2;
type Picture={size:number;pixels:Uint8Array};
/** Pictures already drawn, by request (workspace, parts, poses), so a card that mounts again does not render again. */
export const PREVIEW_CACHE_SIZE=64;
export const previewCache=new LruCache<Picture>(PREVIEW_CACHE_SIZE);
const waiting=new Set<()=>void>();
let running=0;
function pump(){
  while(running<CONCURRENCY&&waiting.size){const next=waiting.values().next().value!;waiting.delete(next);running++;next();}
}
function decode(base64:string){
  const text=atob(base64),bytes=new Uint8Array(text.length);
  for(let index=0;index<text.length;index++)bytes[index]=text.charCodeAt(index);
  return bytes;
}
function colorOf(node:Element,variable:string,fallback:[number,number,number]):[number,number,number]{
  try{
    const probe=document.createElement('span');
    probe.style.color=variable?`var(${variable})`:'inherit';
    node.append(probe);
    const match=/rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(getComputedStyle(probe).color);
    probe.remove();
    if(match)return [Number(match[1]),Number(match[2]),Number(match[3])];
  }catch{/* keep the fallback */}
  return fallback;
}

/** The two models posed together as this placement would leave them; the part being placed is tinted. */
export function PlacementPreview({workspace,parts,label}:{workspace:string;parts:PosedPart[];label:string}){
  const canvas=useRef<HTMLCanvasElement>(null);
  const [picture,setPicture]=useState<Picture|null>(null),[failed,setFailed]=useState(false);
  const key=JSON.stringify([workspace,parts]);
  useEffect(()=>{
    let active=true;setFailed(false);
    const cached=previewCache.get(key);
    if(cached){setPicture(cached);return()=>{active=false;};}
    setPicture(null);
    let release=false;
    const start=()=>{
      release=true;
      invoke<{size:number;pixels:string}>('placement_preview',{workspace,parts,size:PREVIEW_PIXELS})
        .then(reply=>{const made={size:reply.size,pixels:decode(reply.pixels)};previewCache.set(key,made);if(active)setPicture(made);})
        .catch(()=>{if(active)setFailed(true);})
        .finally(()=>{running--;pump();});
    };
    waiting.add(start);pump();
    return()=>{active=false;if(!release)waiting.delete(start);};
  },[key]);
  useEffect(()=>{
    const node=canvas.current;if(!node||!picture)return;
    const context=node.getContext('2d');if(!context)return;
    const plain=colorOf(node,'',[200,200,200]),accent=colorOf(node,'--blue',[60,120,220]);
    const image=context.createImageData(picture.size,picture.size);
    for(let index=0;index<picture.size*picture.size;index++){
      const light=0.6+0.8*picture.pixels[index*3]/255,alpha=picture.pixels[index*3+1],mix=picture.pixels[index*3+2]/255;
      for(let channel=0;channel<3;channel++)image.data[index*4+channel]=(plain[channel]*(1-mix)+accent[channel]*mix)*light;
      image.data[index*4+3]=alpha;
    }
    context.putImageData(image,0,0);
  },[picture]);
  if(failed)return <div className="rq-place-preview is-empty" role="img" aria-label={`${label}: preview unavailable`}>No preview</div>;
  if(!picture)return <div className="rq-place-preview is-empty" aria-busy="true" role="img" aria-label={`${label}: preview loading`}/>;
  return <canvas ref={canvas} className="rq-place-preview" width={picture.size} height={picture.size} role="img" aria-label={label}/>;
}

function Card({candidate,index,workspace,busy,onChoose}:{candidate:PlacementCandidate;index:number;workspace:string;busy:boolean;onChoose:(candidate:PlacementCandidate)=>void}){
  const length=useLengthUnit();
  const headline=candidateHeadline(candidate);
  const label=`Option ${index+1}`;
  return <li className={`rq-place-card${candidate.valid?'':' is-invalid'}`} aria-label={label} aria-disabled={!candidate.valid||undefined}>
    {candidate.parts&&candidate.parts.length>0&&<PlacementPreview workspace={workspace} parts={candidate.parts} label={`${label}: the two models placed this way`}/>}
    <div className="rq-place-body">
      <ul className="rq-place-facts">{headline.length?headline.map((fact,at)=><li key={at}>{fact}</li>):<li>{label}</li>}</ul>
      <p className="rq-place-motion">{describeMotion(candidate.free,length)}</p>
      <p className="rq-kv">Contact area {formatQuantity({value:candidate.contact_area_mm2,unit:'mm2'},false,length)}</p>
      {candidate.valid
        ?<p className="rq-place-valid"><span className="rq-tag resolved">Valid</span></p>
        :<p className="rq-place-valid"><span className="rq-tag new">Not valid</span> {(candidate.problems??[]).join(' ')||'It does not hold.'}</p>}
      <div className="rq-actions">
        <button type="button" className="primary-button" disabled={!candidate.valid||busy} title={candidate.valid?undefined:'This placement cannot be chosen'} onClick={()=>onChoose(candidate)}>Choose</button>
      </div>
      <details className="rq-fine"><summary>Details</summary><div className="rq-detail">
        {candidate.evidence.map((line,at)=><p key={at}>{line}</p>)}
        {candidate.penetration_mm>0.0005&&<p>Overlaps by {formatQuantity({value:candidate.penetration_mm,unit:'mm'},false,length)} at the reference position.</p>}
        {candidate.checked&&<p>{candidate.checked}</p>}
        <p className="muted">{candidate.mates.map(mate=>`${mate.kind} ${mate.moving_feature} to ${mate.fixed_feature}`).join(', ')}</p>
        <p className="muted">{candidate.candidate_id}</p>
      </div></details>
    </div>
  </li>;
}

/**
 * The engine's candidate placements for two models that are not placed together. The order is the engine's,
 * nothing is preselected, and only the user's Choose places the part.
 */
export function PlacementPicker({fix,requirementId,workspace,onPlaced}:{fix:ChoosePlacementFix;requirementId:string;workspace:string;onPlaced?:()=>void}){
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[done,setDone]=useState('');
  const mounted=useRef(true);
  useEffect(()=>{mounted.current=true;return()=>{mounted.current=false;};},[]);
  async function choose(candidate:PlacementCandidate){
    setBusy(true);setError('');
    try{
      const reply=await invoke<PlaceReply>('place_model',{workspace,candidateId:candidate.candidate_id,moving:fix.moving,fixed:fix.fixed,ask:placementAskOf(fix)});
      if(mounted.current)setDone(placedSummary(reply,requirementId));
      onPlaced?.();
    }catch(value){if(mounted.current)setError(errorText(value));}
    finally{if(mounted.current)setBusy(false);}
  }
  const note=collapsedNote(fix.equivalents_collapsed);
  return <section className="rq-place" aria-label="Choose how the models sit together">
    <p className="rq-lede">{fix.question}</p>
    <p className="rq-hint">The options come from the models’ geometry. The choice is yours.</p>
    {fix.candidates.length>0
      ?<ul className="rq-place-list">{fix.candidates.map((candidate,index)=><Card key={candidate.candidate_id} candidate={candidate} index={index} workspace={workspace} busy={busy||!!done} onChoose={candidate=>void choose(candidate)}/>)}</ul>
      :<p className="rq-hint">No placement was found for these models.</p>}
    {note&&<p className="rq-hint">{note}</p>}
    {done&&<p className="rq-callout blue" role="status"><span>{done}</span></p>}
    {error&&<p role="alert" className="error">{error}</p>}
  </section>;
}

/**
 * One option per placed instance, told apart by geometry. "Use this one" has the app apply the option's edit to the
 * saved draft itself (nothing goes to the assistant); an approved requirement gets a new draft that needs review.
 */
export function InstancePicker({fix,requirementId,workspace,onApplied}:{fix:ChooseInstanceFix;requirementId:string;workspace:string;onApplied?:(message:string)=>void}){
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[done,setDone]=useState('');
  const mounted=useRef(true);
  useEffect(()=>{mounted.current=true;return()=>{mounted.current=false;};},[]);
  async function apply(option:ChooseInstanceFix['options'][number]){
    setBusy(true);setError('');
    try{
      const reply=await invoke<AppliedFix>('apply_requirement_fix',{workspace,requirementId,edit:option.edit});
      const message=appliedSummary(reply);
      if(mounted.current)setDone(message);
      onApplied?.(message);
    }catch(value){if(mounted.current)setError(errorText(value));}
    finally{if(mounted.current)setBusy(false);}
  }
  return <section className="rq-place" aria-label="Choose which placed copy is meant">
    <p className="rq-lede">{fix.question}</p>
    <ul className="rq-place-list">{fix.options.map((option,index)=><li key={option.instance} className="rq-place-card" aria-label={`Copy ${index+1}`}>
      <div className="rq-place-body">
        <ul className="rq-place-facts">{option.distinguishing.length?option.distinguishing.map((fact,at)=><li key={at}>{fact}</li>):<li>Copy {index+1}</li>}</ul>
        <div className="rq-actions"><button type="button" className="primary-button" disabled={busy||!!done} onClick={()=>void apply(option)}>Use this one</button></div>
        <details className="rq-fine"><summary>Details</summary><div className="rq-detail"><p className="muted">{option.instance}</p></div></details>
      </div>
    </li>)}</ul>
    {done&&<p className="rq-callout blue" role="status"><span>{done}</span></p>}
    {error&&<p role="alert" className="error">{error}</p>}
  </section>;
}

/**
 * The placement options of a requirement whose stored diagnostics do not carry them (an approved requirement that
 * lost its placement): asks the engine for them and shows the same picker. Computing them can take a couple of seconds.
 */
export function PlacementChoices({requirementId,workspace,onPlaced}:{requirementId:string;workspace:string;onPlaced?:()=>void}){
  const [fixes,setFixes]=useState<ChoosePlacementFix[]|null>(null),[error,setError]=useState('');
  useEffect(()=>{
    let active=true;setFixes(null);setError('');
    invoke<unknown[]>('placement_choices_for_requirement',{workspace,requirementId})
      .then(list=>{if(active)setFixes((list??[]).flatMap(item=>{const fix=choosePlacementOf(item as {kind:string});return fix?[fix]:[];}));})
      .catch(value=>{if(active)setError(errorText(value));});
    return()=>{active=false;};
  },[workspace,requirementId]);
  if(error)return <p role="alert" className="error">{error}</p>;
  if(!fixes)return <p className="rq-hint" role="status" aria-busy="true">Looking for ways these models can sit together…</p>;
  if(!fixes.length)return <p className="rq-hint">No placement options were found for this requirement.</p>;
  return <>{fixes.map(fix=><PlacementPicker key={JSON.stringify([fix.moving,fix.fixed])} fix={fix} requirementId={requirementId} workspace={workspace} onPlaced={onPlaced}/>)}</>;
}
