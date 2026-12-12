import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {CadViewport,MOUNT_COLORS,type MountSeat,type SceneModel} from '@cadpad/viewer';
import {formatQuantity,partNames,resultWording,type Quantity,type Worst} from './requirement-review';
import {useLengthUnit} from './units';
import {Icon} from './ui';
import './requirements.css';

type Move={op:'rotate'|'translate';parts:string[];axis?:'x'|'y'|'z'|[number,number,number];origin?:[number,number,number];angle_deg?:number;vector?:[number,number,number]};
type Vec3=[number,number,number];
export type PlacedReplay={
  check:'overlap'|'clearance';value_mm:number;position:string;positions:number;point_a:Vec3;point_b:Vec3;
  sides:{instance:string;path:string;pose:{rotation:[number,number,number,number];translation:Vec3};positions:string;indices:string}[];
};
export type RequirementReplay={
  requirement_id:string;primitive_id:string;state_index:number;model:{entry:string;builder:string};
  state:unknown;mode:'rest'|'rigid'|'parameter'|'simulation'|'placed'|'mount';moves:Move[];
  simulation_poses?:Record<string,{position:[number,number,number];quaternion:[number,number,number,number]}>;
  placed?:PlacedReplay|null;
  mount?:{views:[ReplayView,ReplayView];parts:[string[],string[]];seat:MountSeat}|null;
  /** Shown with the replay: the requirement and the sample the card opened. */
  title?:string;worst?:Worst|null;primitive?:string;passed?:boolean;
  stateLabel?:string;pairLabel?:string;
  view:ReplayView|null;
  /** Parts lettered A and B when there is no measured sample (a draft preview). */
  pair?:{a:string[];b:string[]}|null;
  /** Set for a draft preview: nothing was measured; the pickers move between planned states. */
  preview?:DraftPreviewState|null;
};
export type PreviewClaim={id:string;primitive:string;states:string[];previewable:boolean};
export type DraftPreviewReply={replay:RequirementReplay;pair:[string[],string[]];claims:PreviewClaim[]};
type DraftPreviewState={key:string;claims:(PreviewClaim&{label:string})[];pick:(primitiveId:string,state:number)=>Promise<void>};
type ReplayView={workspace:string;revision:string;temporary:boolean};
type ReplayProject={workspace_id:string;revision:string;model:SceneModel};
type Controls={fit():void;focus?():void;setXray(on:boolean):void};

/** Side colors in the placed viewer; CAD replays mark parts with the viewer's own reference letters. */
const SIDE_COLORS=['#5b9bf0','#e8a33d'];
const fileName=(path:string)=>{
  const base=path.split('/').pop()||path;
  const hash=base.lastIndexOf('#');
  if(hash>0&&base.slice(hash+1)!=='$file')return `${base.slice(hash+1)} (${base.slice(0,hash)})`;
  return base;
};
const partName=(key:string)=>{const slash=key.indexOf('/',key.indexOf('#')+1);return slash<0?key:key.slice(slash+1);};
const MODE_TEXT={parameter:'Rebuilt parameter state',simulation:'Simulation sample',rigid:'Rigid movement',rest:'As built',placed:'Placed parts',mount:'Best bolted fit'} as const;

/** A separate, disposable canvas: replay geometry and poses never enter the model tab. */
export function RequirementReplayPanel({replay,onClose}:{replay:RequirementReplay;onClose:()=>void}){
  const length=useLengthUnit();
  const canvas=useRef<HTMLDivElement>(null),controls=useRef<Controls|null>(null);
  const [project,setProject]=useState<ReplayProject|null>(null),[error,setError]=useState(''),[loading,setLoading]=useState(true),[xray,setXray]=useState(false);
  const placed=replay.mode==='placed'?replay.placed??null:null;
  const placedIntersection=placed?.check==='overlap'&&placed.value_mm>0;
  const fail=(value:unknown)=>{setError(value instanceof Error?value.message:String(value));setLoading(false);};
  const mount=replay.mode==='mount'?replay.mount??null:null;
  const preview=replay.preview??null;
  const [picking,setPicking]=useState(false);
  /** Move the preview to another check or state: the panel stays, its content is replaced. */
  const pick=(primitiveId:string,state:number)=>{
    if(!preview||picking)return;
    setPicking(true);setError('');setLoading(true);
    void preview.pick(primitiveId,state).catch(value=>fail(typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):value)).finally(()=>setPicking(false));
  };
  useEffect(()=>{
    if(placed||mount){setProject(null);return;}
    let active=true;
    if(!replay.view){setError('The replay view is unavailable.');setLoading(false);return()=>{active=false;};}
    void invoke<ReplayProject>('project',{workspace:replay.view.workspace}).then(value=>{
      if(!active)return;
      if(value.revision!==replay.view!.revision)throw new Error('The replay view expired. Run the requirement again.');
      setProject(value);
    }).catch(value=>{if(active)fail(value);});
    return()=>{active=false;};
  },[placed,mount,replay.view?.workspace,replay.view?.revision]);
  // A CAD model view: load it, pose it, and letter the two parts of the pair.
  useEffect(()=>{
    if(!canvas.current||!project)return;
    let active=true;
    let viewport:CadViewport|undefined;
    try{viewport=new CadViewport(canvas.current,()=>{},()=>{},()=>{});}
    catch(value){fail(value);return()=>{active=false;};}
    void viewport.load(project.model,project.revision,handle=>invoke<ArrayBuffer>('artifact',{
      workspace:project.workspace_id,revision:project.revision,handle,
    }),project.workspace_id).then(()=>{
      if(!active)return;
      if(replay.mode==='simulation')viewport!.applyRequirementPoses(replay.simulation_poses??{});
      else viewport!.applyRequirementMoves(replay.moves);
      const pair=replay.pair??replay.worst?.pair;
      if(pair){
        const sides=[pair.a,pair.b].map(keys=>new Set(keys.map(partName)));
        const marked=project.model.parts.flatMap(part=>{const side=sides.findIndex(names=>names.has(part.name));return side<0?[]:[{side,entity:{revision:project.revision,instance_id:part.instance_id,entity_id:'part:0'}}];});
        viewport!.setReferences(marked.map(item=>item.entity),[],marked.map(item=>'AB'[item.side]));
      }
      controls.current={fit:()=>viewport!.resetView(),setXray:on=>viewport!.setTransparent(on)};
      setLoading(false);
    }).catch(value=>{if(active)fail(value);});
    return()=>{active=false;controls.current=null;viewport?.dispose();};
  },[project,replay.moves]);
  // Bolted fit: both models in one viewer, B seated on A as the solver found best, holes and bolts drawn.
  useEffect(()=>{
    if(!canvas.current||!mount)return;
    let active=true;
    let viewport:CadViewport|undefined;
    void Promise.all(mount.views.map(view=>invoke<ReplayProject>('project',{workspace:view.workspace}).then(project=>{
      if(project.revision!==view.revision)throw new Error('The model changed after this result. Run the requirement again.');
      return project;
    }))).then(projects=>{
      if(!active)return;
      viewport=new CadViewport(canvas.current!,()=>{},()=>{},()=>{});
      // One scene from two models: ids and buffer handles get a side prefix, so the loader can route them.
      const prefix=['a:','b:'];
      const model:SceneModel={parts:projects.flatMap((project,side)=>project.model.parts.map(part=>({
        ...part,id:prefix[side]+part.id,instance_id:prefix[side]+part.instance_id,
        mesh:{...part.mesh,buffers:Object.fromEntries(Object.entries(part.mesh.buffers).map(([key,buffer])=>[key,{...buffer,handle:prefix[side]+buffer.handle}]))},
      })))};
      const revision=projects.map(project=>project.revision).join('+');
      return viewport.load(model,revision,handle=>{
        const side=handle.startsWith('b:')?1:0,project=projects[side];
        return invoke<ArrayBuffer>('artifact',{workspace:project.workspace_id,revision:project.revision,handle:handle.slice(2)});
      },null).then(()=>{
        if(!active)return;
        const moved=model.parts.filter(part=>part.instance_id.startsWith('b:'));
        viewport!.showMount(mount.seat,moved.map(part=>part.instance_id));
        viewport!.setReferences(moved.map(part=>({revision,instance_id:part.instance_id,entity_id:'part:0'})),[],moved.map(()=>'B'));
        controls.current={fit:()=>viewport!.resetView(),setXray:on=>viewport!.setTransparent(on)};
        setLoading(false);
      });
    }).catch(value=>{if(active)fail(value);});
    return()=>{active=false;controls.current=null;viewport?.dispose();};
  },[mount]);
  // Placed model files: both meshes posed at the worst position, and where they meet.
  useEffect(()=>{
    if(!canvas.current||!placed)return;
    let active=true;
    let release:(()=>void)|undefined;
    void import('@cadpad/viewer/placed-replay').then(({placedReplayViewport,decodeBase64})=>{
      if(!active)return;
      const viewport=placedReplayViewport(canvas.current!,{
        kind:placedIntersection?'overlap':'clearance',pointA:placed.point_a,pointB:placed.point_b,
        sides:placed.sides.map((side,index)=>({
          positions:new Float32Array(decodeBase64(side.positions)),indices:new Uint32Array(decodeBase64(side.indices)),
          pose:side.pose,color:SIDE_COLORS[index%SIDE_COLORS.length],
        })),
      });
      controls.current=viewport;release=viewport.dispose;
      viewport.focus();
      setLoading(false);
    }).catch(value=>{if(active)fail(value);});
    return()=>{active=false;controls.current=null;release?.();};
  },[placed,placedIntersection]);
  useEffect(()=>()=>{
    if(replay.view?.temporary)void invoke('close_requirement_replay',{workspace:replay.view.workspace}).catch(()=>{});
  },[replay.view?.workspace,replay.view?.temporary]);
  const closeButton=useRef<HTMLButtonElement>(null);
  const close=useRef(onClose);close.current=onClose;
  useEffect(()=>{
    const previous=document.activeElement as HTMLElement|null;
    closeButton.current?.focus();
    const keydown=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();close.current();}};
    // Capture: the 3D viewer binds Escape to its own shortcut and stops it on its container.
    window.addEventListener('keydown',keydown,true);
    return()=>{window.removeEventListener('keydown',keydown,true);previous?.focus();};
  },[replay.requirement_id,replay.primitive_id,replay.state_index]);
  useEffect(()=>{controls.current?.setXray(xray);},[xray,loading]);

  const worst=replay.worst??null;
  const value:Quantity|null=placed?{value:placed.value_mm,unit:'mm'}:worst?.value??null;
  const margin=worst?.margin??null;
  const failing=replay.passed===undefined?(margin?margin.value<0:placedIntersection):!replay.passed;
  const wording=resultWording(placed?(placed.check==='overlap'?'placed_overlap':'placed_clearance'):replay.primitive,value,margin,length);
  const measure=placed?(placed.check==='overlap'?'Deepest overlap':'Smallest clearance'):wording.measure;
  const position=placed?.position??replay.stateLabel??worst?.state_label??'';
  const pairKeys=replay.pair??worst?.pair??null;
  const sides=placed
    ?placed.sides.map((side,index)=>({letter:'AB'[index],name:fileName(side.path),detail:side.instance,color:SIDE_COLORS[index]}))
    :pairKeys?[pairKeys.a,pairKeys.b].filter(keys=>keys.length).map((keys,index)=>({letter:'AB'[index],name:partNames(keys),
      detail:mount?(index===0?`stays in place · ${mount.seat.face_a}`:`seated on A (highlighted) · ${mount.seat.face_b}`):'',color:''})):[];
  const titleId='rq-replay-title';
  return createPortal(<div className="rq-replay-backdrop" role="presentation" onMouseDown={event=>{if(event.target===event.currentTarget)onClose();}}>
    <section className="rq-replay" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <div>
          <span className="eyebrow">{preview?'Draft preview · not checked yet':failing?'Failing state':replay.passed?'Passing state':'Worst state'}</span>
          <h2 id={titleId}>{replay.title||'Requirement replay'}</h2>
          <span className="muted">{MODE_TEXT[replay.mode]}{position?` · ${position}`:''}</span>
        </div>
        <button ref={closeButton} type="button" className="icon-button" onClick={onClose} aria-label="Close replay"><Icon name="close" size={16}/></button>
      </header>
      <div className="rq-replay-body">
        <div className="rq-replay-stage">
          <div ref={canvas} className="rq-replay-canvas" aria-label="Temporary replay viewer"/>
          {!loading&&!error&&<div className="rq-replay-tools" role="toolbar" aria-label="Replay view">
            <button type="button" onClick={()=>controls.current?.fit()}><Icon name="fit" size={15}/>Fit</button>
            {placed&&<button type="button" onClick={()=>controls.current?.focus?.()}><Icon name="scope" size={15}/>{placedIntersection?'Contact':'Closest points'}</button>}
            <button type="button" aria-pressed={xray} onClick={()=>setXray(on=>!on)}><Icon name="eye" size={15}/>X-ray</button>
          </div>}
          {loading&&!error&&<div className="rq-replay-loading" role="status"><span className="model-opening-spinner" aria-hidden="true"/><span>{preview?'Preparing preview…':'Preparing replay…'}</span></div>}
          {error&&<p className="rq-replay-error" role="alert">{error}</p>}
        </div>
        <aside className="rq-replay-side" aria-label={preview?'Draft preview':'Check result'}>
          {preview?<PreviewPickers preview={preview} primitiveId={replay.primitive_id} state={replay.state_index} busy={picking} onPick={pick}/>
          :<div className={`rq-replay-verdict${failing?' fail':''}`}>
            <span className="label">{measure}</span>
            <span className="big">{placed?formatQuantity(value,false,length):wording.value||'—'}</span>
            <span className="muted">{failing?wording.fail:wording.pass}</span>
          </div>}
          {mount&&<section>
            <h3>Bolts</h3>
            <ul className="rq-replay-bolts">{mount.seat.bolts.map((bolt,index)=><li key={index}>
              <i style={{background:bolt.clearance<0?MOUNT_COLORS.misses:MOUNT_COLORS.fits}}/>
              <span>Bolt {index+1}</span>
              <span className={bolt.clearance<0?'miss':''}>{bolt.clearance<0?`misses by ${formatQuantity({value:-bolt.clearance,unit:'mm'},false,length)}`:`${formatQuantity({value:bolt.clearance,unit:'mm'},false,length)} play`}</span>
            </li>)}</ul>
            <p className="rq-replay-legend"><i style={{borderColor:MOUNT_COLORS.holeA}}/>holes in A <i style={{borderColor:MOUNT_COLORS.holeB}}/>holes in B</p>
          </section>}
          {sides.length>0&&<section>
            <h3>Parts</h3>
            <ul className="rq-replay-parts">{sides.map(side=><li key={side.letter}>
              <span className="rq-replay-letter" style={side.color?{background:side.color,borderColor:side.color,color:'#fff'}:undefined}>{side.letter}</span>
              <span><strong>{side.name}</strong>{side.detail&&<small>{side.detail}</small>}</span>
            </li>)}</ul>
          </section>}
          <section>
            <h3>Where</h3>
            <dl className="rq-facts">
              {position&&!mount&&<div><dt>Position</dt><dd>{position}</dd></div>}
              {mount&&<div><dt>Shown</dt><dd>B placed where its holes line up best with A’s{failing&&'. Red bolts don’t fit.'}</dd></div>}
              {placed&&!preview&&<div><dt>Checked</dt><dd>{placed.positions} {placed.positions===1?'position':'positions'}</dd></div>}
              {placed&&preview&&<div><dt>Will check</dt><dd>{placed.positions} {placed.positions===1?'position':'positions'}</dd></div>}
              {placed&&<div><dt>Marker</dt><dd>{placedIntersection?'Where the parts intersect':'The closest points'}</dd></div>}
            </dl>
          </section>
          {worst?.reason&&<p className="rq-note">{worst.reason}</p>}
          {preview&&<p className="rq-note">Nothing has been measured. This shows which parts the check compares and how the model is posed at each position, so you can confirm it before approving.</p>}
        </aside>
      </div>
    </section>
  </div>,document.body);
}

/** Which check of the draft and which of its planned positions the preview shows. */
function PreviewPickers({preview,primitiveId,state,busy,onPick}:{preview:DraftPreviewState;primitiveId:string;state:number;busy:boolean;onPick:(primitiveId:string,state:number)=>void}){
  const claim=preview.claims.find(item=>item.id===primitiveId);
  const count=claim?.states.length??0;
  return <section className="rq-replay-picker">
    {preview.claims.length>1&&<label><span className="label">Check</span>
      <select value={primitiveId} disabled={busy} onChange={event=>onPick(event.target.value,0)}>
        {preview.claims.map((item,index)=><option key={item.id} value={item.id} disabled={!item.previewable}>{index+1}. {item.label}{item.previewable?'':' (shown once checked)'}</option>)}
      </select>
    </label>}
    {preview.claims.length===1&&claim&&<p className="rq-replay-claim">{claim.label}</p>}
    {count>1&&<div className="rq-replay-steps"><span className="label">Position {state+1} of {count}</span>
      <div>
        <button type="button" aria-label="Previous position" disabled={busy||state===0} onClick={()=>onPick(primitiveId,state-1)}>‹</button>
        <select aria-label="Position" value={state} disabled={busy} onChange={event=>onPick(primitiveId,Number(event.target.value))}>
          {claim!.states.map((label,index)=><option key={index} value={index}>{label}</option>)}
        </select>
        <button type="button" aria-label="Next position" disabled={busy||state>=count-1} onClick={()=>onPick(primitiveId,state+1)}>›</button>
      </div>
    </div>}
    {count===1&&<p className="muted">One position: {claim?.states[0]}</p>}
  </section>;
}
