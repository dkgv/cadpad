import {useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Channel,invoke} from '@tauri-apps/api/core';
import {connectNativeStream} from './native-stream';
import {formatQuantity} from './requirement-review';
import {useLengthUnit} from './units';
import {Icon} from './ui';
import {
  appliedSummary,candidateHeadline,choosePlacementOf,collapsedNote,describeMotion,LruCache,placedSummary,placementAskOf,placementNames,placementSearchKey,problemSummary,
  type AppliedFix,type ChooseInstanceFix,type ChoosePlacementFix,type PlaceReply,type PlacementCandidate,type PosedPart,
} from './placement-review';

const errorText=(value:unknown)=>value instanceof Error?value.message:typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):String(value);

/** Rendered edge in device pixels: the row's thumbnail is about 88 CSS px, so this stays sharp on a 2x screen. */
const PREVIEW_PIXELS=256;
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

const MOVING_COLOR='#3d7be0',FIXED_COLOR='#b9c0cc';

/** One option as a compact row: a small picture (click for 3D) beside what it allows and, if usable, Choose. */
function Card({candidate,index,workspace,busy,choosing,onChoose,onView}:{candidate:PlacementCandidate;index:number;workspace:string;busy:boolean;choosing:boolean;onChoose:(candidate:PlacementCandidate)=>void;onView:()=>void}){
  const length=useLengthUnit();
  const label=`Option ${index+1}`;
  const hasParts=!!candidate.parts?.length;
  return <li className={`rq-place-card${candidate.valid?'':' is-invalid'}${hasParts?'':' no-shot'}`} aria-label={label}>
    {hasParts&&<button type="button" className="rq-place-shot" onClick={onView} aria-label={`View ${label.toLowerCase()} in 3D`} title="View in 3D">
      <PlacementPreview workspace={workspace} parts={candidate.parts!} label={`${label}: the two models placed this way`}/>
      <span className="rq-place-shot-hint"><Icon name="scope" size={11}/>3D</span>
    </button>}
    <div className="rq-place-body">
      <div className="rq-place-head">
        <b>{label}</b>
        {!candidate.valid&&<span className="rq-tag new">Can’t use</span>}
      </div>
      <p className="rq-place-motion">{describeMotion(candidate.free,length)}</p>
      {!candidate.valid&&<p className="rq-place-why">{problemSummary(candidate.problems)}</p>}
      <div className="rq-place-actions">
        {candidate.valid&&<button type="button" className="primary-button" disabled={busy} onClick={()=>onChoose(candidate)}>{choosing?<><span className="cloud-spinner" aria-hidden="true"/>Placing…</>:'Choose'}</button>}
        <details className="rq-fine"><summary>Details</summary><div className="rq-detail">
          <ul className="rq-place-facts">{candidateHeadline(candidate).map((fact,at)=><li key={at}>{fact}</li>)}</ul>
          <p>Contact area {formatQuantity({value:candidate.contact_area_mm2,unit:'mm2'},false,length)}</p>
          {candidate.penetration_mm>0.0005&&<p>Overlaps by {formatQuantity({value:candidate.penetration_mm,unit:'mm'},false,length)} at the reference position.</p>}
          {candidate.checked&&<p>{candidate.checked}</p>}
          {(candidate.problems??[]).map((problem,at)=><p key={at} className="muted">{problem}</p>)}
        </div></details>
      </div>
    </div>
  </li>;
}

type MeshReply={parts:{path:string;name:string;moving:boolean;pose:PosedPart['pose'];positions:string;indices:string}[]};
type CachedMesh={positions:Float32Array;indices?:Uint32Array};
type Controls={fit():void;focus():void;setPoses?(poses:PosedPart['pose'][]):void;setXray(on:boolean):void;dispose():void};

/** Decoded meshes already fetched for 3D option inspection, keyed by workspace and part path so stepping between options is instant. */
export const meshCache=new LruCache<CachedMesh>(16);
const meshCacheKey=(workspace:string,path:string)=>`${workspace}\0${path}`;

/** One option in a real 3D view, with arrows to step through the others and Choose. Its own canvas: nothing enters the model tab. */
function OptionViewer({fix,at,workspace,busy,choosing,onAt,onChoose,onClose}:{fix:ChoosePlacementFix;at:number;workspace:string;busy:boolean;choosing:boolean;onAt:(index:number)=>void;onChoose:(candidate:PlacementCandidate)=>void;onClose:()=>void}){
  const length=useLengthUnit();
  const names=placementNames(fix);
  const candidate=fix.candidates[at];
  const canvas=useRef<HTMLDivElement>(null),controls=useRef<Controls|null>(null);
  const [loading,setLoading]=useState(true),[error,setError]=useState(''),[xray,setXray]=useState(false);
  const parts=candidate?.parts??[];
  const partsRef=useRef(parts);partsRef.current=parts;
  const partsKey=JSON.stringify([workspace,parts.map(part=>[part.path,part.moving])]);
  const posesKey=JSON.stringify(parts.map(part=>part.pose));
  useEffect(()=>{
    if(!canvas.current||!parts.length)return;
    let active=true;setError('');
    const missing=parts.filter(part=>!meshCache.get(meshCacheKey(workspace,part.path)));
    if(missing.length)setLoading(true);
    const loadMeshes=missing.length?invoke<MeshReply>('placement_meshes',{workspace,parts:missing}):Promise.resolve<MeshReply>({parts:[]});
    void Promise.all([loadMeshes,import('@cadpad/viewer/placed-replay')]).then(([reply,{placedReplayViewport,decodeBase64}])=>{
      if(!active)return;
      for(const part of reply.parts){
        const positions=new Float32Array(decodeBase64(part.positions));
        const indices=part.indices?new Uint32Array(decodeBase64(part.indices)):undefined;
        meshCache.set(meshCacheKey(workspace,part.path),{positions,indices});
      }
      const currentParts=partsRef.current;
      const viewport=placedReplayViewport(canvas.current!,{sides:currentParts.map(part=>{
        const mesh=meshCache.get(meshCacheKey(workspace,part.path))??{positions:new Float32Array(0)};
        return {positions:mesh.positions,indices:mesh.indices,pose:part.pose,color:part.moving?MOVING_COLOR:FIXED_COLOR,focus:part.moving};
      })});
      controls.current=viewport;viewport.focus();viewport.setXray(xray);
      setLoading(false);
    }).catch(value=>{if(active){setError(errorText(value));setLoading(false);}});
    return()=>{active=false;controls.current?.dispose();controls.current=null;};
  },[partsKey]);
  useEffect(()=>{
    const viewport=controls.current;
    if(!viewport||!parts.length)return;
    viewport.setPoses?.(parts.map(part=>part.pose));
    viewport.focus();
  },[posesKey]);
  useEffect(()=>{controls.current?.setXray(xray);},[xray,loading]);
  const close=useRef(onClose);close.current=onClose;
  const step=useRef((delta:number)=>{});step.current=delta=>{const next=at+delta;if(next>=0&&next<fix.candidates.length)onAt(next);};
  useEffect(()=>{
    const previous=document.activeElement as HTMLElement|null;
    const keydown=(event:KeyboardEvent)=>{
      if(event.key==='Escape'){event.preventDefault();close.current();}
      else if(event.key==='ArrowLeft'){event.preventDefault();step.current(-1);}
      else if(event.key==='ArrowRight'){event.preventDefault();step.current(1);}
    };
    // Capture: the 3D viewer binds Escape (and arrows) to its own shortcuts and stops them on its container.
    window.addEventListener('keydown',keydown,true);
    return()=>{window.removeEventListener('keydown',keydown,true);previous?.focus();};
  },[]);
  if(!candidate)return null;
  const titleId='rq-option-title';
  return createPortal(<div className="rq-replay-backdrop" role="presentation" onMouseDown={event=>{if(event.target===event.currentTarget)onClose();}}>
    <section className="rq-replay rq-option-modal" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <h2 id={titleId} title={`${names.moving} on ${names.fixed}`}>{names.moving} on {names.fixed}</h2>
        <button type="button" className="icon-button" onClick={onClose} aria-label="Close" autoFocus><Icon name="close" size={16}/></button>
      </header>
      <div className="rq-replay-body">
        <div className="rq-replay-stage">
          <div ref={canvas} className="rq-replay-canvas" aria-label={`Option ${at+1} in 3D`}/>
          {!loading&&!error&&<div className="rq-replay-tools" role="toolbar" aria-label="View">
            <button type="button" onClick={()=>controls.current?.focus()}><Icon name="scope" size={15}/>{names.moving}</button>
            <button type="button" onClick={()=>controls.current?.fit()}><Icon name="fit" size={15}/>Everything</button>
            <button type="button" aria-pressed={xray} onClick={()=>setXray(on=>!on)}><Icon name="eye" size={15}/>X-ray</button>
          </div>}
          {loading&&!error&&<div className="rq-replay-loading" role="status"><span className="model-opening-spinner" aria-hidden="true"/><span>Loading models…</span></div>}
          {error&&<p className="rq-replay-error" role="alert">{error}</p>}
        </div>
        <aside className="rq-replay-side rq-option-side" aria-label="Option">
          <div className="rq-option-nav">
            <button type="button" disabled={at===0} onClick={()=>onAt(at-1)} aria-label="Previous option">‹</button>
            <span>Option {at+1} of {fix.candidates.length}</span>
            <button type="button" disabled={at>=fix.candidates.length-1} onClick={()=>onAt(at+1)} aria-label="Next option">›</button>
          </div>
          <section className="rq-option-section">
            <h3>Parts</h3>
            <div className="rq-option-legend">
              <span><i style={{background:MOVING_COLOR}}/><span>{names.moving} <em className="rq-option-role">(being placed)</em></span></span>
              <span><i style={{background:FIXED_COLOR}}/><span>{names.fixed}</span></span>
            </div>
          </section>
          <section className="rq-option-section">
            <h3>Motion</h3>
            <p className="rq-place-motion">{describeMotion(candidate.free,length)}</p>
            {!candidate.valid&&<p className="rq-place-why"><span className="rq-tag new">Can’t use</span> {problemSummary(candidate.problems)}</p>}
          </section>
          {candidate.valid&&<div className="rq-option-footer">
            <button type="button" className="primary-button" disabled={busy} onClick={()=>onChoose(candidate)}>
              {choosing?<><span className="cloud-spinner" aria-hidden="true"/>Placing…</>:(fix.replace?`Replace with option ${at+1}`:`Choose option ${at+1}`)}
            </button>
          </div>}
        </aside>
      </div>
    </section>
  </div>,document.body);
}

/**
 * The engine's candidate placements for two models that are not placed together. The order is the engine's,
 * nothing is preselected, and only the user's Choose places the part.
 */
type PlacementOutcome=Pick<ChoosePlacementFix,'candidates'|'fixed'|'intent'|'faces'|'equivalents_collapsed'|'no_placement_reason'>;
type PlacementSearchMessage={progress:string}|{outcome:PlacementOutcome}|{error:unknown};

export function PlacementPicker({fix,requirementId,workspace,onPlaced}:{fix:ChoosePlacementFix;requirementId:string;workspace:string;onPlaced?:()=>void}){
  const searchKey=JSON.stringify([workspace,requirementId,placementSearchKey(fix)]);
  return <PlacementPickerContent key={searchKey} fix={fix} requirementId={requirementId} workspace={workspace} onPlaced={onPlaced}/>;
}

function PlacementPickerContent({fix:request,requirementId,workspace,onPlaced}:{fix:ChoosePlacementFix;requirementId:string;workspace:string;onPlaced?:()=>void}){
  const [outcome,setOutcome]=useState<PlacementOutcome|null>(null);
  const [progress,setProgress]=useState('');
  const stop=useRef<(()=>void)|null>(null);
  useEffect(()=>()=>stop.current?.(),[]);
  const fix=outcome?{...request,...outcome}:request;
  const searched=outcome!==null||(request.search_pending===undefined?request.candidates.length>0:!request.search_pending);
  function cancelSearch(){
    stop.current?.();stop.current=null;setProgress('');
  }
  function search(){
    if(stop.current)return;
    setProgress('Preparing models…');setError('');
    const channel=new Channel<PlacementSearchMessage>();
    channel.onmessage=message=>{
      if('progress' in message){setProgress(message.progress);return;}
      cancelSearch();
      if('outcome' in message)setOutcome(message.outcome);
      else setError(errorText(message.error));
    };
    stop.current=connectNativeStream('search_placements',channel,value=>{
      cancelSearch();setError(errorText(value));
    },{workspace,moving:request.moving,fixed:request.fixed,ask:placementAskOf(request),replace:request.replace??null});
  }
  const [choosingId,setChoosingId]=useState<string|null>(null),[error,setError]=useState(''),[done,setDone]=useState('');
  const [viewing,setViewing]=useState<number|null>(null);
  const mounted=useRef(true);
  useEffect(()=>{mounted.current=true;return()=>{mounted.current=false;};},[]);
  const busy=choosingId!==null;
  async function choose(candidate:PlacementCandidate){
    setChoosingId(candidate.candidate_id);setError('');
    try{
      const reply=await invoke<PlaceReply>('place_model',{workspace,candidateId:candidate.candidate_id,moving:fix.moving,fixed:fix.fixed,ask:placementAskOf(fix),...(fix.replace?{replace:fix.replace}:{})});
      if(mounted.current){setDone(placedSummary(reply,requirementId));setViewing(null);}
      onPlaced?.();
    }catch(value){if(mounted.current)setError(errorText(value));}
    finally{if(mounted.current)setChoosingId(null);}
  }
  const note=collapsedNote(fix.equivalents_collapsed);
  const names=placementNames(fix);
  const usable=fix.candidates.filter(candidate=>candidate.valid).length;
  const card=(candidate:PlacementCandidate,index:number)=><Card key={candidate.candidate_id} candidate={candidate} index={index} workspace={workspace} busy={busy||!!done} choosing={choosingId===candidate.candidate_id} onChoose={candidate=>void choose(candidate)} onView={()=>setViewing(index)}/>;
  const usableCards=fix.candidates.flatMap((candidate,index)=>candidate.valid?[card(candidate,index)]:[]);
  const unusableCards=fix.candidates.flatMap((candidate,index)=>candidate.valid?[]:[card(candidate,index)]);
  return <section className="rq-place" aria-label={fix.replace?'Replace how the models sit together':'Choose how the models sit together'}>
    <p className="rq-lede">{fix.replace?<>Replace placement of <b>{names.moving}</b> on <b>{names.fixed}</b>?</>:<>Where does <b>{names.moving}</b> go on <b>{names.fixed}</b>?</>}</p>
    {fix.candidates.length>0&&<p className="rq-hint">{fix.candidates.length===1?'One way was found':`${fix.candidates.length} ways were found`}{usable<fix.candidates.length?`, ${usable===0?'none':usable} usable`:''}. Blue is {names.moving}; click a picture to see it in 3D.</p>}
    {!searched&&(progress
      ?<div className="rq-place-actions"><p className="rq-place-busy" role="status"><span className="cloud-spinner" aria-hidden="true"/>{progress}</p><button type="button" onClick={cancelSearch}>Cancel search</button></div>
      :<button type="button" className="primary-button" onClick={search}>Find placements</button>)}
    {searched&&usable===0&&<p className="rq-hint" role="status">{fix.no_placement_reason??'No valid placement was found for these models.'}</p>}
    {usableCards.length>0&&<ul className="rq-place-list">{usableCards}</ul>}
    {unusableCards.length>0&&(usableCards.length>0
      ?<details className="rq-fine rq-place-more"><summary>{unusableCards.length===1?'1 option can’t be used':`${unusableCards.length} options can’t be used`}</summary><ul className="rq-place-list">{unusableCards}</ul></details>
      :<ul className="rq-place-list">{unusableCards}</ul>)}
    {note&&<p className="rq-hint">{note}</p>}
    {busy&&<p className="rq-place-busy" role="status"><span className="cloud-spinner" aria-hidden="true"/>Placing {names.moving} and updating requirement…</p>}
    {done&&<p className="rq-callout blue rq-place-done" role="status"><span className="cloud-spinner" aria-hidden="true"/><span>{done}</span></p>}
    {error&&<p role="alert" className="error">{error}</p>}
    {viewing!==null&&<OptionViewer fix={fix} at={viewing} workspace={workspace} busy={busy||!!done} choosing={choosingId===fix.candidates[viewing]?.candidate_id} onAt={setViewing} onChoose={candidate=>void choose(candidate)} onClose={()=>setViewing(null)}/>}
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
 * lost its placement): loads the search inputs and shows the same picker.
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
  if(!fixes)return <p className="rq-hint" role="status" aria-busy="true">Loading placement details…</p>;
  if(!fixes.length)return <p className="rq-hint">No placement options were found for this requirement.</p>;
  return <>{fixes.map(fix=><PlacementPicker key={placementSearchKey(fix)} fix={fix} requirementId={requirementId} workspace={workspace} onPlaced={onPlaced}/>)}</>;
}
