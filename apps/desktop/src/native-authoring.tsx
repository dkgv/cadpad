import React,{useContext,useEffect,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {NativeParts,NativeExplorerHosts,type NativeOccurrenceRow,type NativePartRow,type NativeSelection,type NativeStep,type NativeStepParameter} from './native-parts';
import {ParameterControl} from './parameter-control';
import {modelLevelParameters,parameterGroups,parameterScopes,parameterTargets,type ParameterGroup,type ParameterTarget} from './native-parameter-scope';
import {
  assemblyConflictText,assemblySummary,partsKindText,partsListRows,partsQuantityText,readAssemblyReport,
  type AssemblyReport,type PartsListRow,
} from './native-assembly';
import {redactInternalText} from './native-failures';
import {Icon} from './ui';
import {useContextMenu,type ContextMenuItem} from './context-menu';

export type NativeFeature={id:string;kind:string;operation?:string;suppressed?:boolean;params?:Record<string,unknown>};
export type NativeReference={id:string;feature:string;role?:string;expected?:'one'|'optional'|'many'};
type Placement={position:number[];rotation:number[]};
type SourcePlacement=Placement&{id:string;name:string};
export type NativeOccurrence={placements?:Record<string,Placement>;id:string;name:string;part:string;parent?:string};
export type NativePart={material?:string;link?:{path:string;part?:string};id:string;name:string;features:NativeFeature[];references?:NativeReference[];parameter_overrides?:Record<string,unknown>};
export type NativeDocument={[key:string]:unknown;sourcePlacements?:Record<string,SourcePlacement[]>;name?:string;parts:NativePart[];occurrences?:NativeOccurrence[]};
export type NativeEdit=Record<string,unknown>;

export function featureCaption(feature:NativeFeature){
  const kind=humanNativeName(feature.kind);
  const name=feature.id.replace(/^feat:/,'').replace(/[_-]/g,' ');
  const caption=name.toLowerCase()===kind.toLowerCase()?kind:
    name.toLowerCase().startsWith(kind.toLowerCase()+' ')?humanNativeName(name):`${kind} ${name}`;
  return feature.suppressed?`${caption} (suppressed)`:caption;
}

/** Downstream features and references that a delete will invalidate. */
export function deleteImpact(document:NativeDocument,partId:string,featureId:string){
  const part=document.parts.find(item=>item.id===partId);
  if(!part)return {features:[] as string[],references:[] as string[]};
  const index=part.features.findIndex(feature=>feature.id===featureId);
  const features=index<0?[]:part.features.slice(index+1).map(feature=>feature.id);
  const references=(part.references||[]).filter(reference=>reference.feature===featureId).map(reference=>reference.id);
  return {features,references};
}

export function deleteImpactLabel(impact:{features:string[];references:string[]}){
  const parts=[
    impact.features.length?`${impact.features.length} later feature${impact.features.length===1?'':'s'}`:null,
    impact.references.length?`${impact.references.length} reference${impact.references.length===1?'':'s'}`:null,
  ].filter(Boolean);
  return parts.length?`Removes this feature and invalidates ${parts.join(' and ')}.`:'Removes this feature. No later features or references depend on it.';
}

const featureRoleCatalog:Record<string,string[]>={
  box:['top','bottom','x_min','x_max','y_min','y_max'],
  cylinder:['side','top','bottom'],
  cone:['side','top','bottom'],
  sphere:['surface'],
  hole:['wall','top','bottom'],
  hole_pattern:['wall','top','bottom'],
  counterbore:['wall','counterbore_wall','top','bottom'],
  countersink:['wall','countersink','top','bottom'],
  pocket:['wall','floor','top'],
  extrude:['start','end','side'],
  revolve:['start','end','side'],
  sweep:['start','end','side'],
  loft:['start','end','side'],
  fillet:['surface','inner','outer'],
  chamfer:['surface','inner','outer'],
  shell:['inner','outer'],
  offset:['surface'],
  step_import:['body'],
};

/** Semantic roles a feature can publish, used to highlight repair candidates. */
export function featureRoles(feature:NativeFeature){
  return featureRoleCatalog[feature.kind]||[];
}

/** Roles that could repair a reference inside the same part. */
export function referenceCandidates(part:NativePart,reference:NativeReference){
  const feature=part.features.find(item=>item.id===reference.feature);
  return feature?featureRoles(feature):[];
}

/** A reference is broken when its feature is missing, suppressed, or its role is no longer published by its feature. */
export function isBrokenReference(part:NativePart,reference:NativeReference){
  const feature=part.features.find(item=>item.id===reference.feature);
  if(!feature||feature.suppressed)return true;
  return !!reference.role&&!featureRoles(feature).includes(reference.role);
}

/** Typed edit that rebinds a reference without changing its intent or feature. */
export function repairReferenceEdit(partId:string,reference:NativeReference,role:string){
  return {kind:'set_reference',part:partId,reference:{id:reference.id,feature:reference.feature,role,expected:reference.expected||'one'}};
}

/** Upstream and downstream identity for the feature tree dependency inspector. */
export function featureDependencies(document:NativeDocument,partId:string,featureId:string){
  const part=document.parts.find(item=>item.id===partId);
  if(!part)return {upstream:[] as string[],downstream:[] as string[],references:[] as string[]};
  const index=part.features.findIndex(feature=>feature.id===featureId);
  const upstream=index>0?part.features.slice(0,index).map(feature=>feature.id):[];
  const downstream=index>=0?part.features.slice(index+1).map(feature=>feature.id):[];
  const references=(part.references||[]).filter(reference=>reference.feature===featureId).map(reference=>reference.id);
  return {upstream,downstream,references};
}

export function featureDependenciesLabel(deps:{upstream:string[];downstream:string[];references:string[]}){
  const parts=[
    deps.upstream.length?`${deps.upstream.length} earlier feature${deps.upstream.length===1?'':'s'}`:null,
    deps.downstream.length?`${deps.downstream.length} later feature${deps.downstream.length===1?'':'s'}`:null,
    deps.references.length?`${deps.references.length} reference${deps.references.length===1?'':'s'}`:null,
  ].filter(Boolean);
  return parts.length?`Depends on ${parts.join(', ')}.`:'No feature or reference dependencies.';
}

function ComponentPlacement({source,occurrence,disabled,onEdit}:{
  source:SourcePlacement;occurrence:NativeOccurrence;disabled?:boolean;onEdit:(edit:NativeEdit)=>void;
}){
  const override=occurrence.placements?.[source.id];
  const pose=override??source;
  const update=(next?:Placement)=>{
    const placements={...occurrence.placements};
    if(next)placements[source.id]=next;
    else delete placements[source.id];
    onEdit({kind:'update_occurrence',occurrence:{...occurrence,placements}});
  };
  return <details>
    <summary>{source.name} {override?'(overridden)':''}</summary>
    <form className="native-construction-form" aria-label={'Placement of '+source.name}
      key={JSON.stringify(pose)} onSubmit={event=>{
        event.preventDefault();
        const data=new window.FormData(event.currentTarget);
        const vector=(prefix:string)=>['X','Y','Z'].map(axis=>Number(data.get(prefix+axis)));
        update({position:vector('position'),rotation:vector('rotation')});
      }}>
      {(['position','rotation'] as const).map(field=><fieldset key={field}>
        <legend>{field==='position'?'Local position (mm)':'Local rotation (°)'}</legend>
        {['X','Y','Z'].map((axis,i)=><label key={axis}>{axis} <input type="number" step="any" name={field+axis} defaultValue={pose[field][i]} required/></label>)}
      </fieldset>)}
      <button type="submit" disabled={disabled}>Override placement</button>
      {override&&<button type="button" disabled={disabled} onClick={()=>update()}>Use source placement</button>}
    </form>
  </details>;
}

/** Construction history of the current part, in build order. */
export function NativeFeatureTree({document,disabled,failedFeature,failureMessage,canRollback,canUndo,selectedFeatures,hoveredFeature,rollbackAt,activePart,onSelectFeatures,onHoverFeature,onRollback,onRollbackTo,onUndo,onHighlightCandidate,onEdit}:{
  document:NativeDocument;disabled?:boolean;failedFeature?:string|null;failureMessage?:string|null;canRollback?:boolean;canUndo?:boolean;
  selectedFeatures?:string[];hoveredFeature?:string|null;
  /** History is shown as of this step index; null shows the latest state. */
  rollbackAt?:number|null;
  /** Part selected in the Models tree or viewport; single-part models default to their only part. */
  activePart?:string|null;
  onSelectFeatures?:(ids:string[])=>void;onHoverFeature?:(id:string|null)=>void;
  onRollback?:()=>void;
  /** Inspect history before a step; null resumes the latest state. */
  onRollbackTo?:(index:number|null)=>void;
  onUndo?:()=>void;onHighlightCandidate?:(candidate:{part:string;feature:string;role:string}|null)=>void;onEdit:(edit:NativeEdit)=>void;
}){
  const hosts=useContext(NativeExplorerHosts);
  const [pendingDelete,setPendingDelete]=useState<{part:string;feature:string}|null>(null);
  const [inspecting,setInspecting]=useState<{part:string;feature:string}|null>(null);
  const [showProfileInput,setShowProfileInput]=useState(false);
  const [profileKind,setProfileKind]=useState<'rectangle'|'circle'|'slot'>('rectangle');
  const [profileW,setProfileW]=useState('40');
  const [profileH,setProfileH]=useState('20');
  const [extrudeH,setExtrudeH]=useState('10');
  const [planeName,setPlaneName]=useState('work_plane');
  const [planeZ,setPlaneZ]=useState('5');
  const menu=useContextMenu();
  useEffect(()=>{setShowProfileInput(false);},[activePart]);
  const plan=useMemo(()=>nativeStepPlan(document),[document]);
  if(!document.parts.length)return <p className="muted native-features-empty">No features in this native model.</p>;
  const stepOf=new Map(Object.entries(plan.bindings).map(([id,binding])=>[`${binding.part}\u0000${binding.feature}`,id]));
  const stepIndex=new Map(plan.steps.map((step,index)=>[step.id,index]));
  const stepById=new Map(plan.steps.map(step=>[step.id,step]));
  const toggleSelect=(featureId:string,multi:boolean)=>{
    if(!onSelectFeatures)return;
    const current=selectedFeatures||[];
    if(multi){
      onSelectFeatures(current.includes(featureId)?current.filter(id=>id!==featureId):[...current,featureId]);
    }else{
      onSelectFeatures(current.length===1&&current[0]===featureId?[]:[featureId]);
    }
  };
  const commitParameter=(stepId:string,parameter:NativeStepParameter,raw:string)=>{
    if(!raw.trim())return;
    let value=Number(raw);
    if(!Number.isFinite(value))return;
    if(parameter.minimum!==undefined&&value<parameter.minimum)value=parameter.minimum;
    if(parameter.maximum!==undefined&&value>parameter.maximum)value=parameter.maximum;
    if(value===parameter.value)return;
    const binding=plan.bindings[stepId];
    const path=binding?.paths[parameter.name];
    if(!binding||!path)return;
    onEdit({kind:'update_feature',part:binding.part,feature:binding.feature,params:setAtPath(binding.params,path,value) as Record<string,unknown>});
  };
  const currentPart=activePart?document.parts.find(part=>part.id===activePart)
    :document.parts.length===1?document.parts[0]:undefined;
  const editable=currentPart?.link?undefined:currentPart;
  const single=selectedFeatures?.length===1?selectedFeatures[0]:null;
  const rows:React.ReactNode[]=[];
  const placementRows:React.ReactNode[]=[];
  if(currentPart){
    const part=currentPart;
    const occurrences=(document.occurrences||[]).filter(occurrence=>occurrence.part===part.id);
    const placements=document.sourcePlacements?.[part.id]??[];
    const references=part.references||[];
    const broken=references.filter(reference=>isBrokenReference(part,reference));
    part.features.forEach((feature,index)=>{
      const stepId=stepOf.get(`${part.id}\u0000${feature.id}`)??feature.id;
      const order=stepIndex.get(stepId)??index;
      const step=stepById.get(stepId);
      const caption=featureCaption(feature);
      const profile=feature.params?.profile as {kind?:string;points?:unknown[]}|undefined;
      const details=[
        ...(profile?.kind?[['Profile',humanNativeName(profile.kind)]]:[]),
        ...(Array.isArray(profile?.points)?[['Vertices',String(profile.points.length)]]:[]),
        ...(feature.operation?[['Operation',humanNativeName(feature.operation)]]:[]),
        ...(feature.params?.through===true?[['Extent','Through all']]:[]),
      ];
      const selected=!!selectedFeatures?.includes(feature.id);
      const hovered=hoveredFeature===feature.id;
      const afterRollback=rollbackAt!==null&&rollbackAt!==undefined&&order>rollbackAt;
      const deleting=pendingDelete?.part===part.id&&pendingDelete.feature===feature.id;
      const inspectingDeps=inspecting?.part===part.id&&inspecting.feature===feature.id;
      const impact=deleting?deleteImpact(document,part.id,feature.id):null;
      const deps=inspectingDeps?featureDependencies(document,part.id,feature.id):null;
      const brokenHere=broken.some(reference=>reference.feature===feature.id);
      const items:ContextMenuItem[]=[
        {label:'Move up',disabled:disabled||index===0,onSelect:()=>onEdit({kind:'reorder_feature',part:part.id,feature:feature.id,index:index-1})},
        {label:'Move down',disabled:disabled||index===part.features.length-1,onSelect:()=>onEdit({kind:'reorder_feature',part:part.id,feature:feature.id,index:index+1})},
        {label:feature.suppressed?'Unsuppress':'Suppress',disabled,onSelect:()=>onEdit({kind:'suppress_feature',part:part.id,feature:feature.id,suppressed:!feature.suppressed})},
        'separator',
        {label:inspectingDeps?'Hide dependencies':'Show dependencies',onSelect:()=>setInspecting(inspectingDeps?null:{part:part.id,feature:feature.id})},
        ...(onRollbackTo&&order>0?[{label:'Roll back to before this',disabled,onSelect:()=>onRollbackTo(order-1)}]:[]),
        'separator',
        {label:'Delete…',disabled,onSelect:()=>setPendingDelete({part:part.id,feature:feature.id})},
      ];
      rows.push(<li key={`feature:${part.id}:${feature.id}`}
        className={['native-row','native-feature',feature.suppressed?'is-suppressed':'',failedFeature===feature.id?'is-failed':'',selected?'selected is-selected':'',hovered?'is-hovered':'',afterRollback?'after-rollback':''].filter(Boolean).join(' ')}
        data-step-id={stepId} data-kind={step?.kind} data-after-rollback={afterRollback?'true':undefined}
        onMouseEnter={()=>onHoverFeature?.(feature.id)} onMouseLeave={()=>onHoverFeature?.(null)}
        onContextMenu={event=>menu.open(event,`Actions for ${caption}`,items)}>
        <div className="native-row-line">
          <button type="button" className="native-feature-label native-step-row" aria-pressed={selected}
            onClick={event=>toggleSelect(feature.id,event.shiftKey||event.metaKey||event.ctrlKey)}>
            <span className="native-step-index">{index+1}</span>
            <span className="native-feature-caption">{caption}</span>
            {brokenHere&&<small className="native-feature-broken" title="A reference to this feature needs repair">!</small>}
          </button>
          {onRollbackTo&&order>0&&<button type="button" className="native-row-action native-row-icon" disabled={disabled}
            title="Roll back to before this step" aria-label={`Roll back to step ${order}, before ${caption}`} onClick={()=>onRollbackTo(order-1)}><Icon name="history" size={13}/></button>}
        </div>
        {single===feature.id&&!!(step?.parameters?.length||details.length)&&<ul className="native-step-parameters" aria-label={`Parameters of ${caption}`}>
          {step?.parameters?.map(parameter=><li key={`${stepId}:${parameter.name}:${parameter.value}`}>
            <label htmlFor={`step:${stepId}:${parameter.name}`}>{parameter.label}</label>
            <input id={`step:${stepId}:${parameter.name}`} type="number" step="any" defaultValue={String(parameter.value)}
              disabled={disabled} min={parameter.minimum} max={parameter.maximum}
              aria-label={`${parameter.label} of ${caption} in ${parameter.unit}`}
              onBlur={event=>commitParameter(stepId,parameter,event.currentTarget.value)}
              onKeyDown={event=>{
                if(event.key==='Enter'){event.preventDefault();event.currentTarget.blur();}
                if(event.key==='Escape'){event.currentTarget.value=String(parameter.value);event.currentTarget.blur();}
              }}/>
            <small>{parameter.unit==='scalar'?'':parameter.unit==='deg'?'°':parameter.unit}</small>
          </li>)}
          {details.map(([label,value])=><li key={label}><span>{label}</span><strong>{value}</strong></li>)}
        </ul>}
        {inspectingDeps&&<p className="native-feature-note native-feature-deps" role="status">{featureDependenciesLabel(deps!)}</p>}
        {deleting&&<div className="native-feature-note native-feature-confirm" role="group" aria-label={`Confirm deleting ${caption}`}>
          <span className="native-feature-impact">{deleteImpactLabel(impact!)}</span>
          <span className="native-feature-confirm-actions">
            <button type="button" disabled={disabled} onClick={()=>{onEdit({kind:'remove_feature',part:part.id,feature:feature.id});setPendingDelete(null);}}>Confirm delete</button>
            <button type="button" disabled={disabled} onClick={()=>setPendingDelete(null)}>Cancel</button>
          </span>
        </div>}
      </li>);
    });
    if(placements.length&&occurrences.length)placementRows.push(<li key={`placements:${part.id}`} className="native-row native-feature-extra">
      <ul aria-label={`Occurrences of ${part.name}`}>
        {occurrences.map(occurrence=><li key={occurrence.id} className="native-feature-occurrence">
          <span>{occurrence.name}</span>
          {placements.map(source=><ComponentPlacement key={source.id} source={source} occurrence={occurrence} disabled={disabled} onEdit={onEdit}/>)}
        </li>)}
      </ul>
    </li>);
    if(references.length)rows.push(<li key={`references:${part.id}`} className="native-row native-feature-extra">
      <details open={!!broken.length}>
        <summary>{references.length} reference{references.length===1?'':'s'}{broken.length?` · ${broken.length} to repair`:''}</summary>
        <ul className="native-feature-references" aria-label={`References of ${part.name}`}>
          {references.map(reference=>{
            const candidates=referenceCandidates(part,reference);
            const isBroken=isBrokenReference(part,reference);
            return <li key={reference.id} className={isBroken?'is-broken':''}>
              <span>{reference.id} → {reference.feature}/{reference.role||'?'} ({reference.expected||'one'})</span>
              {isBroken&&<span className="native-reference-repair" role="status">Missing role. Candidates: {candidates.join(', ')||'none'}.</span>}
              {isBroken&&candidates.length>0&&<span className="native-reference-candidates">
                {candidates.map(role=><button key={role} type="button" disabled={disabled} aria-label={`Rebind ${reference.id} to ${role}`} onMouseEnter={()=>onHighlightCandidate?.({part:part.id,feature:reference.feature,role})} onFocus={()=>onHighlightCandidate?.({part:part.id,feature:reference.feature,role})} onMouseLeave={()=>onHighlightCandidate?.(null)} onBlur={()=>onHighlightCandidate?.(null)} onClick={()=>onEdit(repairReferenceEdit(part.id,reference,role))}>{role}</button>)}
              </span>}
              {candidates.length>0&&<select aria-label={`Rebind ${reference.id}`} disabled={disabled} value={reference.role||''} onChange={event=>onEdit(repairReferenceEdit(part.id,reference,event.currentTarget.value))}>
                <option value="" disabled>Rebind…</option>
                {candidates.map(role=><option key={role} value={role}>{role}</option>)}
              </select>}
              {canUndo&&onUndo&&<button type="button" disabled={disabled} aria-label={`Undo rebind ${reference.id}`} onClick={onUndo}>Undo</button>}
            </li>;
          })}
        </ul>
      </details>
    </li>);
  }
  const actions=<span className="native-model-actions">
      <button type="button" className="icon-button" disabled={disabled||!editable} aria-expanded={showProfileInput} aria-label="Add profile / plane" title={editable?`Add a profile and extrude to ${editable.name}`:'Add profile / plane'} onClick={()=>setShowProfileInput(v=>!v)}><Icon name="plus" size={14}/></button>
    </span>;
  const status=<>
    {!hosts&&(failureMessage||failedFeature)&&<p className="native-feature-failure" role="status">{failureMessage||'The last native edit failed.'}{canRollback&&onRollback?<> <button type="button" disabled={disabled} onClick={onRollback}>Roll back</button></>:null}</p>}
    {rollbackAt!==null&&rollbackAt!==undefined&&<p className="native-rollback-status" role="status">Showing history at step {rollbackAt+1}.
      {onRollbackTo&&<button type="button" disabled={disabled} onClick={()=>onRollbackTo(null)}>Resume latest</button>}</p>}
  </>;
  const forms=<>
    {showProfileInput&&editable&&<form className="native-construction-form" aria-label="Construction plane and profile input" onSubmit={event=>{
      event.preventDefault();
      if(!editable)return;
      const w=Number(profileW)||40;
      const h=Number(profileH)||20;
      const depth=Number(extrudeH)||10;
      const z=Number(planeZ)||0;
      const profile=profileKind==='circle'
        ?{kind:'circle',diameter:w}
        :profileKind==='slot'
          ?{kind:'slot',length:w,width:h}
          :{kind:'rectangle',size:[w,h]};
      const id=`feat:profile_${Date.now().toString(36)}`;
      onEdit({kind:'add_feature',part:editable.id,feature:{id,kind:'extrude',operation:'add',params:{profile,height:depth,plane:planeName.trim()||'xy',offset:z}}});
      setShowProfileInput(false);
    }}>
      <label>Plane <input aria-label="Construction plane name" value={planeName} onChange={e=>setPlaneName(e.target.value)}/></label>
      <label>Offset (mm) <input aria-label="Construction plane offset" type="number" step="any" value={planeZ} onChange={e=>setPlaneZ(e.target.value)}/></label>
      <label>Profile <select aria-label="Profile kind" value={profileKind} onChange={e=>setProfileKind(e.target.value as 'rectangle'|'circle'|'slot')}>
        <option value="rectangle">Rectangle</option>
        <option value="circle">Circle</option>
        <option value="slot">Slot</option>
      </select></label>
      <label>{profileKind==='circle'?'Diameter':'Width / Length'} <input aria-label="Profile primary size" type="number" step="any" value={profileW} onChange={e=>setProfileW(e.target.value)}/></label>
      {profileKind!=='circle'&&<label>Height / Width <input aria-label="Profile secondary size" type="number" step="any" value={profileH} onChange={e=>setProfileH(e.target.value)}/></label>}
      <label>Extrude height <input aria-label="Extrude height" type="number" step="any" value={extrudeH} onChange={e=>setExtrudeH(e.target.value)}/></label>
      <button type="submit" disabled={disabled}>Insert extrude</button>
    </form>}
  </>;
  return <div className="native-feature-tree-host">
    {hosts?(hosts.actions&&createPortal(actions,hosts.actions)):actions}
    {hosts?(hosts.forms&&createPortal(forms,hosts.forms)):forms}
    {status}
    {!!placementRows.length&&(hosts?.selection
      ?createPortal(<ul className="native-tree">{placementRows}</ul>,hosts.selection)
      :<ul className="native-tree">{placementRows}</ul>)}
    {!currentPart?<p className="muted native-features-empty">Select a part to see its features.</p>
      :!currentPart.features.length&&<p className="muted native-features-empty">{currentPart.link?'Open the linked model to see its features.':'This part has no features.'}</p>}
    <ul className="native-feature-tree native-tree" aria-label="Feature tree">{rows}</ul>
    {menu.node}
  </div>;
}

export type NativeApproval={generator:string;feature:string;part:string;outputs:string[];state:string;approved:boolean;origin:string;effects:string};
export type NativeDocumentParameter={value:number;unit?:string;minimum?:number|null;maximum?:number|null;description?:string;expression?:string|null};
type NativeDocumentReply={
  document:NativeDocument;document_digest:string;linkable_files?:string[];source_placements?:NativeDocument['sourcePlacements'];
  parts_list?:unknown;assembly?:unknown;plan?:unknown;pending_approvals?:unknown;
  parameters?:Record<string,NativeDocumentParameter>|null;
};
export type NativeStepBinding={part:string;feature:string;params:Record<string,unknown>;paths:Record<string,Array<string|number>>};
export type NativeStepPlan={steps:NativeStep[];bindings:Record<string,NativeStepBinding>};
const APPROVAL_ORIGIN='This feature uses logic that Cadpad manages for this project.';
const APPROVAL_EFFECTS='Running it rebuilds this feature from its current inputs.';

const safeUserText=(value:unknown,fallback:string)=>{
  const cleaned=typeof value==='string'?redactInternalText(value):'';
  return cleaned||fallback;
};

/** Approval descriptors limited to plain-language origin, effects, outputs and state. */
export function readPendingApprovals(reply:unknown):NativeApproval[]{
  const raw=Array.isArray(reply)?reply:(reply as {pending_approvals?:unknown}|null|undefined)?.pending_approvals;
  if(!Array.isArray(raw))return [];
  return raw
    .filter((item):item is Record<string,unknown>=>!!item&&typeof item==='object')
    .map(item=>{
      const approved=item.approved===true||item.state==='trusted';
      const outputs=Array.isArray(item.outputs)
        ?item.outputs.filter((output):output is string=>typeof output==='string').map(output=>redactInternalText(output)).filter(Boolean)
        :[];
      return {
        generator:typeof item.generator==='string'?item.generator:'',
        feature:typeof item.feature==='string'?item.feature:'',
        part:typeof item.part==='string'?item.part:'',
        outputs,
        state:approved?'trusted':'inspect_only',
        approved,
        origin:safeUserText(item.origin,APPROVAL_ORIGIN),
        effects:safeUserText(item.effects,APPROVAL_EFFECTS),
      };
    })
    .filter(item=>item.generator);
}

const humanNativeName=(name:string)=>name.replace(/[_-]/g,' ').replace(/^./,letter=>letter.toLocaleUpperCase());

// Keep coordinate buffers, transforms and expression internals out of the editor.
const dimensions=new Set(['width','height','length','depth','diameter','bottom_diameter','top_diameter',
  'radius','distance','thickness','angle','pitch','spacing','spacing_x','spacing_y','rows','columns','count']);
function featureDimensions(params:Record<string,unknown>){
  const result:Array<{path:Array<string|number>;value:number;label:string;unit:string}>=[];
  function read(source:Record<string,unknown>,prefix:string[]){
    for(const [key,value] of Object.entries(source)){
      if(key==='size'&&Array.isArray(value)){
        value.slice(0,3).forEach((size,index)=>{
          if(typeof size==='number'&&Number.isFinite(size))result.push({
            path:[...prefix,key,index],value:size,label:['Width','Depth','Height'][index],unit:'mm'
          });
        });
      }else if(dimensions.has(key)&&typeof value==='number'&&Number.isFinite(value)){
        const unit=key==='angle'?'deg':['count','rows','columns'].includes(key)?'scalar':'mm';
        result.push({path:[...prefix,key],value,label:humanNativeName(key),unit});
      }
    }
  }
  read(params,[]);
  if(params.profile&&typeof params.profile==='object'&&!Array.isArray(params.profile)){
    read(params.profile as Record<string,unknown>,['profile']);
  }
  return result;
}

function setAtPath(value:unknown,path:Array<string|number>,next:number):unknown{
  if(!path.length)return next;
  const [head,...rest]=path;
  if(Array.isArray(value)){
    const copy=[...value];
    const index=Number(head);
    copy[index]=setAtPath(copy[index],rest,next);
    return copy;
  }
  const copy={...(value&&typeof value==='object'?(value as Record<string,unknown>):{})};
  copy[String(head)]=setAtPath(copy[String(head)],rest,next);
  return copy;
}

/** Ordered steps and typed numeric parameter bindings from a native document. */
export function nativeStepPlan(document:NativeDocument):NativeStepPlan{
  const steps:NativeStep[]=[];
  const bindings:Record<string,NativeStepBinding>={};
  const used=new Set<string>();
  for(const part of document.parts){
    for(const feature of part.features){
      let id=feature.id;
      if(used.has(id))id=`${part.id}/${feature.id}`;
      used.add(id);
      const numeric=featureDimensions(feature.params??{});
      const paths:Record<string,Array<string|number>>={};
      const parameters:NativeStepParameter[]=numeric.map(({path,value,label,unit})=>{
        const name=path.map(String).join('.');
        paths[name]=path;
        return {name,label,value,unit};
      });
      bindings[id]={part:part.id,feature:feature.id,params:feature.params??{},paths};
      steps.push({
        id,
        name:featureCaption(feature),
        kind:feature.kind==='generator'?'generator':/import/i.test(feature.kind)?'imported':'feature',
        parameters,
      });
    }
  }
  return {steps,bindings};
}

function nativePartRows(document:NativeDocument,listed:PartsListRow[]):NativePartRow[]{
  if(listed.length)return listed.map(row=>({
    instance_id:row.instance_id,name:row.name,
    parent:document.occurrences?.find(item=>item.id===(row.occurrence_id??row.instance_id))?.parent,
    occurrenceId:row.occurrence_id??row.instance_id,accuracy:row.accuracy==='mesh'?'mesh':'exact',
    shared:row.kind==='shared'?row.shared_instances:1,
    detail:`${partsKindText(row)} ${partsQuantityText(row)}`,
  }));
  if(document.occurrences?.length)return document.occurrences.map(occurrence=>({
    instance_id:occurrence.id,parent:occurrence.parent,name:occurrence.name,accuracy:'exact',
    shared:document.occurrences!.filter(item=>item.part===occurrence.part).length,
  }));
  return document.parts.map(part=>({instance_id:part.id,name:part.name,accuracy:'exact'}));
}

function nativeOccurrenceRows(document:NativeDocument,listed:PartsListRow[]):NativeOccurrenceRow[]{
  if(listed.length){
    return listed.map(row=>{
      const occurrence=document.occurrences?.find(item=>
        item.id===(row.occurrence_id??'')||item.id===row.instance_id||item.name===row.name||item.name===row.instance_id);
      const partId=occurrence?.part??row.definition_id;
      const part=document.parts.find(item=>item.id===partId);
      const definition=part?.link
        ?{file:part.link.path,entry:part.link.part??part.id}
        :{file:document.name||'This model',entry:row.definition_id||partId||row.instance_id};
      return {id:occurrence?.id??row.occurrence_id??row.instance_id,name:row.name||occurrence?.name||row.instance_id,definition};
    });
  }
  return (document.occurrences??[]).map(occurrence=>{
    const part=document.parts.find(item=>item.id===occurrence.part);
    const definition=part?.link
      ?{file:part.link.path,entry:part.link.part??part.id}
      :{file:document.name||'This model',entry:occurrence.part};
    return {id:occurrence.id,name:occurrence.name,definition};
  });
}

function NativeParameterRow({name,label,value,unit,minimum,maximum,description,disabled,describedBy,onCommit}:{
  name:string;label:string;value:number;unit:string;minimum:number|null;maximum:number|null;description:string;disabled?:boolean;describedBy?:string;onCommit:(value:number)=>void;
}){
  const [draft,setDraft]=useState(String(value));
  useEffect(()=>{setDraft(String(value));},[value]);
  const commit=()=>{
    const parsed=Number(draft);
    if(!Number.isFinite(parsed)){setDraft(String(value));return;}
    let next=parsed;
    if(minimum!==null&&next<minimum)next=minimum;
    if(maximum!==null&&next>maximum)next=maximum;
    setDraft(String(next));
    if(next!==value)onCommit(next);
  };
  return <div className="parameter native-parameter">
    <div className="parameter-header">
      <label htmlFor={`native-parameter:${name}`} title={description}>{label}</label>
      <div className="parameter-value">
        <input id={`native-parameter:${name}`} type="number" step="any" value={draft} disabled={disabled}
          min={minimum??undefined} max={maximum??undefined} aria-label={label} aria-describedby={describedBy}
          onChange={event=>setDraft(event.target.value)} onBlur={commit}
          onKeyDown={event=>{
            if(event.key==='Enter'){event.preventDefault();event.currentTarget.blur();}
            if(event.key==='Escape'){setDraft(String(value));event.currentTarget.blur();}
          }}/>
        <small>{unit}</small>
      </div>
    </div>
  </div>;
}

/** Loads the native document for Explorer. Silent when the workspace is Python. */
export function NativeAuthoring({workspace,revision,disabled,failedFeature,failureMessage,canRollback,canUndo,onRollback,onUndo,onEdit,onOpenModel,onParameter}:{
  workspace:string;revision:string;disabled?:boolean;failedFeature?:string|null;failureMessage?:string|null;canRollback?:boolean;canUndo?:boolean;
  onRollback?:()=>void;onUndo?:()=>void;onEdit:(args:{document_digest:string;edit:Record<string,unknown>})=>void;
  /** Open a linked definition in its own model tab (Open definition). */
  onOpenModel?:(entry:string,builder:string)=>void;
  /** Commit a document parameter through the typed parameter command. */
  onParameter?:(name:string,value:number,unit:string)=>void;
}){
  const emptyState=()=>({workspace,revision,document:null as NativeDocument|null,digest:'',partsList:[] as PartsListRow[],assembly:null as AssemblyReport|null,approvals:[] as NativeApproval[],parameters:{} as Record<string,NativeDocumentParameter>});
  const readReply=(workspace:string,revision:string,reply:NativeDocumentReply)=>{
    const partsList=partsListRows(reply);
    return {
      workspace,revision,
      document:{...reply.document,sourcePlacements:reply.source_placements},
      digest:reply.document_digest,
      partsList,
      assembly:readAssemblyReport(reply.assembly!==undefined?{assembly:reply.assembly}:reply.plan??reply),
      approvals:readPendingApprovals(reply),
      parameters:reply.parameters&&typeof reply.parameters==='object'?reply.parameters:{},
    };
  };
  const [docState,setDocState]=useState(()=>({...emptyState(),workspace,revision}));
  const sameWorkspace=docState.workspace===workspace;
  const document=sameWorkspace?docState.document:null;
  const digest=sameWorkspace?docState.digest:'';
  const partsList=sameWorkspace?docState.partsList:[];
  const assembly=sameWorkspace?docState.assembly:null;
  const approvals=sameWorkspace?docState.approvals:[];
  const parameters=sameWorkspace?docState.parameters:{};
  const [selectedFeatures,setSelectedFeatures]=useState<string[]>([]);
  const [hoveredFeature,setHoveredFeature]=useState<string|null>(null);
  // The viewer synchronously echoes programmatic picks as canvas events.
  const selectingFeature=useRef(false);
  const [selection,setSelection]=useState<NativeSelection|null>(null);
  const [hiddenParts,setHiddenParts]=useState<Set<string>>(()=>new Set());
  const [rollbackAt,setRollbackAt]=useState<number|null>(null);
  const [approvalBusy,setApprovalBusy]=useState<string|null>(null);
  const [approvalError,setApprovalError]=useState('');
  const hosts=useContext(NativeExplorerHosts);
  const stepPlan=useMemo(()=>document?nativeStepPlan(document):{steps:[] as NativeStep[],bindings:{}}, [document]);
  const parts=useMemo(()=>document?nativePartRows(document,partsList):[], [document,partsList]);
  const occurrences=useMemo(()=>document?nativeOccurrenceRows(document,partsList):[], [document,partsList]);
  const selectedInstance=selection?.kind==='part'?selection.id:selection?.instance;
  const partForFeature=(featureId:string|null)=>featureId&&document?document.parts.find(p=>p.features.some(f=>f.id===featureId))?.id??null:null;
  useEffect(()=>{
    let active=true;
    setHoveredFeature(null);
    setRollbackAt(null);
    window.dispatchEvent(new CustomEvent('cadpad-native-candidate-highlight',{detail:{workspace,revision,candidate:null}}));
    invoke<NativeDocumentReply>('native_document',{workspace,revision})
      .then(reply=>{
        if(!active)return;
        setDocState(readReply(workspace,revision,reply));
        setSelectedFeatures(current=>current.filter(id=>reply.document.parts.some(part=>part.features.some(feature=>feature.id===id))));
      })
      .catch(()=>{if(active)setDocState(emptyState());});
    return()=>{
      active=false;
      window.dispatchEvent(new CustomEvent('cadpad-native-hover',{detail:{workspace,revision,featureId:null,partId:null}}));
      window.dispatchEvent(new CustomEvent('cadpad-native-parameter',{detail:{workspace,revision,targets:null}}));
      window.dispatchEvent(new CustomEvent('cadpad-native-candidate-highlight',{detail:{workspace,revision,candidate:null}}));
    };
  },[workspace,revision]);
  useEffect(()=>{
    setSelection(null);
    setSelectedFeatures([]);
    setHoveredFeature(null);
    setHiddenParts(new Set());
  },[workspace]);
  const applyHidden=(next:Set<string>)=>{
    setHiddenParts(next);
    window.dispatchEvent(new CustomEvent('cadpad-canvas-visibility',{detail:{workspace,revision,hidden:[...next]}}));
  };
  useEffect(()=>{
    const onVisibility=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision?:string;hidden:string[]}>).detail;
      if(!detail||detail.workspace!==workspace||(detail.revision&&detail.revision!==revision)||!Array.isArray(detail.hidden))return;
      const next=new Set(detail.hidden);
      setHiddenParts(current=>current.size===next.size&&[...next].every(id=>current.has(id))?current:next);
    };
    window.addEventListener('cadpad-canvas-visibility',onVisibility);
    return()=>window.removeEventListener('cadpad-canvas-visibility',onVisibility);
  },[workspace,revision]);
  const commitApproval=async(action:'approve'|'revoke',generator:string)=>{
    if(approvalBusy)return;
    setApprovalBusy(generator);setApprovalError('');
    try{
      await invoke(action==='approve'?'approve_generator':'revoke_generator',{workspace,generator});
      const approved=action==='approve';
      setDocState(currentState=>currentState.workspace!==workspace||currentState.revision!==revision?currentState:{
        ...currentState,
        approvals:currentState.approvals.map(item=>item.generator===generator?{...item,approved,state:approved?'trusted':'inspect_only'}:item),
      });
      try{
        const reply=await invoke<NativeDocumentReply>('native_document',{workspace,revision});
        setDocState(currentState=>{
          if(currentState.workspace!==workspace||currentState.revision!==revision)return currentState;
          const next=readReply(workspace,revision,reply);
          return next.approvals.length?{
            ...next,
            approvals:next.approvals.map(item=>item.generator===generator?{...item,approved,state:approved?'trusted':'inspect_only'}:item),
          }:next;
        });
      }catch{}
    }catch{
      setApprovalError('The approval could not be changed. Try again.');
    }finally{setApprovalBusy(null);}
  };
  useEffect(()=>{
    const onCanvasSelect=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;instanceId?:string|null;entity?:{instance_id:string;entity_id:string}|null}>).detail;
      if(selectingFeature.current||!detail||detail.workspace!==workspace||detail.revision!==revision||!document)return;
      const instanceId=detail.entity?.instance_id??detail.instanceId;
      if(!instanceId){setSelectedFeatures([]);setSelection(null);return;}
      const part=document.parts.find(item=>item.id===instanceId||item.name===instanceId);
      const partRow=parts.find(row=>row.instance_id===instanceId||row.name===instanceId||row.name===part?.name);
      if(partRow){setSelection({kind:'part',id:partRow.instance_id});setSelectedFeatures([]);}
    };
    window.addEventListener('cadpad-canvas-selection-changed',onCanvasSelect);
    return()=>window.removeEventListener('cadpad-canvas-selection-changed',onCanvasSelect);
  },[workspace,revision,document,parts]);
  useEffect(()=>{
    if(!document)return;
    window.dispatchEvent(new CustomEvent('cadpad-native-hover',{detail:{workspace,revision,featureId:hoveredFeature,partId:hoveredFeature?selectedInstance??partForFeature(hoveredFeature):null}}));
  },[workspace,revision,hoveredFeature,document,selectedInstance]);
  const selectStep=(id:string|null)=>{
    if(!id){setSelection(null);return;}
    setSelection({kind:'step',id});
    const binding=stepPlan.bindings[id];
    if(binding)setSelectedFeatures([binding.feature]);
  };
  const selectPart=(instance:string)=>{
    setSelection({kind:'part',id:instance});
    setSelectedFeatures([]);
    // Canvas and the Explorer Selection section follow the part picked in the tree.
    window.dispatchEvent(new CustomEvent('cadpad-native-select',{detail:{workspace,revision,featureIds:[],partId:instance}}));
  };
  const handleSelectFeatures=(ids:string[])=>{
    setSelectedFeatures(ids);
    const last=ids[ids.length-1]??null;
    const instance=selectedInstance;
    if(last){
      const step=Object.entries(stepPlan.bindings).find(([,binding])=>binding.feature===last&&(!selectedPartId||binding.part===selectedPartId));
      if(step)setSelection({kind:'step',id:step[0],instance});
    }
    selectingFeature.current=true;
    try{
      window.dispatchEvent(new CustomEvent('cadpad-native-select',{detail:{workspace,revision,featureIds:ids,partId:instance??partForFeature(last)}}));
    }finally{selectingFeature.current=false;}
  };
  const repairSelection=(lost:NativeSelection)=>{
    if(lost.kind==='step'){
      const match=stepPlan.steps.find(step=>step.id===lost.id)??stepPlan.steps[0];
      if(match)selectStep(match.id);
      return;
    }
    const match=parts.find(part=>part.instance_id===lost.id)??parts[0];
    if(match)selectPart(match.instance_id);
  };
  const partForOccurrence=(occurrence:NativeOccurrenceRow)=>{
    const documentOccurrence=document?.occurrences?.find(item=>item.id===occurrence.id||item.name===occurrence.name);
    return document?.parts.find(item=>item.id===documentOccurrence?.part||item.id===occurrence.definition.entry);
  };
  const stepIdForFeature=(partId:string|undefined)=>{
    if(!partId)return stepPlan.steps[0]?.id??null;
    return Object.entries(stepPlan.bindings).find(([,binding])=>binding.part===partId)?.[0]??stepPlan.steps[0]?.id??null;
  };
  const selectedPartId=useMemo(()=>{
    if(!document||!selection)return null;
    if(selection.kind==='step')return stepPlan.bindings[selection.id]?.part??null;
    const row=parts.find(item=>item.instance_id===selection.id);
    const occurrence=document.occurrences?.find(item=>item.id===(row?.occurrenceId??selection.id))
      ??document.occurrences?.find(item=>item.name===row?.name||item.name===selection.id);
    return document.parts.find(item=>item.id===occurrence?.part||item.id===selection.id||item.name===row?.name)?.id??null;
  },[document,selection,parts,stepPlan]);
  const selectedPart=document?.parts.find(part=>part.id===selectedPartId);
  const scopedDocument=useMemo(()=>document?{...document,parameters:{...docState.parameters,...(document.parameters as object|undefined)}}:null,[document,docState.parameters]);
  const scopes=useMemo(()=>scopedDocument?parameterScopes(scopedDocument):{},[scopedDocument]);
  const overrideValue=(name:string,partId:string|null=selectedPartId)=>{
    const raw=partId?document?.parts.find(part=>part.id===partId)?.parameter_overrides?.[name]:undefined;
    if(typeof raw==='number'&&Number.isFinite(raw))return raw;
    if(typeof raw==='string'&&raw.trim()&&Number.isFinite(Number(raw)))return Number(raw);
    return null;
  };
  const targetMap=useMemo(()=>scopedDocument?parameterTargets(scopedDocument):{},[scopedDocument]);
  const modelLevel=useMemo(()=>scopedDocument?modelLevelParameters(scopedDocument):new Set<string>(),[scopedDocument]);
  const groups=useMemo(()=>scopedDocument?parameterGroups(scopedDocument):[],[scopedDocument]);
  // The model value changes every part that has no override of its own; an override changes only its part.
  const drivenBy=(name:string,contextPartId:string|null=selectedPartId)=>{
    const all=targetMap[name]??[];
    if(contextPartId&&overrideValue(name,contextPartId)!==null)return all.filter(target=>target.part===contextPartId&&target.overridden);
    const model=all.filter(target=>!target.overridden);
    return [...model.filter(target=>target.part===contextPartId),...model.filter(target=>target.part!==contextPartId)];
  };
  // Hover wins; focus keeps the geometry lit while typing or dragging the slider.
  const [hoveredParameter,setHoveredParameter]=useState<string|null>(null);
  const [focusedParameter,setFocusedParameter]=useState<string|null>(null);
  const [collapsedGroups,setCollapsedGroups]=useState<Set<string>>(()=>new Set());
  const activeParameter=hoveredParameter??focusedParameter;
  useEffect(()=>{setHoveredParameter(null);setFocusedParameter(null);},[workspace,revision,selectedPartId]);
  useEffect(()=>{setCollapsedGroups(new Set());},[workspace]);
  useEffect(()=>{
    if(!selectedPartId)return;
    const key=`part:${selectedPartId}`;
    setCollapsedGroups(current=>current.has(key)?new Set([...current].filter(item=>item!==key)):current);
  },[selectedPartId]);
  useEffect(()=>{
    const targets=activeParameter&&docState.revision===revision&&sameWorkspace?drivenBy(activeParameter):null;
    window.dispatchEvent(new CustomEvent('cadpad-native-parameter',{detail:{workspace,revision,targets}}));
  },[workspace,revision,activeParameter,targetMap,selectedPartId]);
  if(!document)return null;
  const listedPart=partsList.find(row=>row.instance_id===selectedInstance);
  const material=listedPart?.material??selectedPart?.material;
  const mass=listedPart?.mass_kg;
  const partProperties=(material||mass!=null)&&<dl className="property-grid" aria-label="Part properties">
    {material&&<><dt>Part material</dt><dd>{material}</dd></>}
    {mass!=null&&<><dt>Part mass</dt><dd>{(mass*1000).toLocaleString(undefined,{maximumFractionDigits:3})} g</dd></>}
  </dl>;
  const partName=(id:string)=>document.parts.find(part=>part.id===id)?.name??id;
  const scopeOf=(name:string)=>scopes[name]??{parts:[],shared:true};
  const parameterRow=(name:string,contextPartId:string|null)=>{
    const parameter=parameters[name];
    const partId=contextPartId??selectedPartId;
    const override=overrideValue(name,partId);
    const others=scopeOf(name).parts.filter(id=>id!==partId).map(partName);
    const note=partId&&others.length?`Also changes ${others.join(', ')}.`:'';
    const props={
      name:partId?`part:${partId}:${name}`:name,
      label:humanNativeName(name),
      value:override??parameter.value,
      unit:parameter.unit??'',
      minimum:parameter.minimum??null,
      maximum:parameter.maximum??null,
      description:[parameter.description,note].filter(Boolean).join(' '),
      disabled:!!disabled,
      onCommit:(value:number)=>{
        // A part that already overrides the model value keeps its own.
        if(partId&&override!==null)onEdit({document_digest:digest,edit:{kind:'set_part_parameter',part:partId,parameter:name,value}});
        else if(onParameter)onParameter(name,value,parameter.unit??'mm');
        else onEdit({document_digest:digest,edit:{kind:'set_parameter',name,value}});
      },
    };
    const key=`${revision}:${props.name}`;
    const labels=[...new Set(drivenBy(name,partId).map(target=>describeTarget(target,partId)))];
    const unused=modelLevel.has(name)?'Used by the assembly, not by a feature':targetMap[name]?.length?'Overridden by every part that uses it':'Not used by any active feature';
    const drives=!labels.length?unused:labels.length>1?`${labels[0]} +${labels.length-1}`:labels[0];
    const describedBy=`parameter-drives:${props.name}`;
    return <div key={key} className="parameter-row" data-parameter={name}
      onMouseEnter={()=>setHoveredParameter(name)} onMouseLeave={()=>setHoveredParameter(current=>current===name?null:current)}
      onFocus={()=>setFocusedParameter(name)}
      onBlur={event=>{if(!event.currentTarget.contains(event.relatedTarget as Node|null))setFocusedParameter(current=>current===name?null:current);}}>
      {hosts?<ParameterControl {...props} describedBy={describedBy}/>:<NativeParameterRow {...props} describedBy={describedBy}/>}
      <p id={describedBy} className="parameter-drives" title={labels.join('\n')||drives}>{drives}</p>
    </div>;
  };
  // `Part · Feature · Property`, leaving out the context part and repeated words.
  const describeTarget=(target:ParameterTarget,contextPartId:string|null)=>{
    const part=document.parts.find(item=>item.id===target.part);
    const owner=target.occurrence?document.occurrences?.find(item=>item.id===target.occurrence)?.name??partName(target.part):partName(target.part);
    const feature=part?.features.find(item=>item.id===target.feature);
    const featureName=feature?.id.replace(/^feat:/,'')??'';
    const caption=!feature?null:humanNativeName(featureName.toLowerCase()===part!.name.toLowerCase()?feature.kind:featureName);
    const property=humanNativeName(target.property??'');
    return [
      target.part===contextPartId&&(caption||property)?null:owner,
      caption,
      caption?.toLowerCase().endsWith(` ${property.toLowerCase()}`)?null:property,
    ].filter(Boolean).join(' · ');
  };
  const parameterNames=Object.keys(parameters);
  const ownNames=selectedPartId?parameterNames.filter(name=>!scopeOf(name).shared&&scopeOf(name).parts.includes(selectedPartId)):[];
  const usedSharedNames=selectedPartId?parameterNames.filter(name=>scopeOf(name).shared&&scopeOf(name).parts.includes(selectedPartId)):[];
  const toggleGroup=(key:string)=>setCollapsedGroups(current=>{
    const next=new Set(current);
    if(next.has(key))next.delete(key);else next.add(key);
    return next;
  });
  const parameterGroup=(group:ParameterGroup)=>{
    const key=group.part?`part:${group.part}`:'shared';
    const label=group.part?partName(group.part):'Shared';
    const open=!collapsedGroups.has(key);
    const current=!!group.part&&group.part===selectedPartId;
    return <section key={key} className={`parameter-group${current?' selected':''}`} data-parameter-group={group.part??'shared'} aria-label={`${label} parameters`}>
      {/* The whole row toggles; the button's own clicks and key presses bubble here. */}
      <div className="parameter-group-header" onClick={()=>toggleGroup(key)}>
        <button type="button" className="export-toggle" aria-expanded={open} aria-label={`${open?'Hide':'Show'} ${label} parameters`}><Icon name="chevron" size={12}/></button>
        <span className="parameter-group-name">{label}</span>
        <small>{group.names.length}</small>
      </div>
      {open&&<div className="parameter-group-rows">{group.names.map(name=>parameterRow(name,group.part))}</div>}
    </section>;
  };
  const parametersNode=!parameterNames.length?null:<section className="native-parameters" aria-label={selectedPart?'Selected part parameters':'Native parameters'}>
      {!hosts&&<h4>Parameters</h4>}
      {groups.map(parameterGroup)}
      {selectedPart&&!ownNames.length&&!usedSharedNames.length&&<p className="muted">This part has no parameters.</p>}
    </section>;
  const assemblyRow=assembly?<li className="native-row native-assembly">
    <details open={assembly.conflicts.length>0}>
      <summary className={assembly.conflicts.length?'has-conflicts':undefined}>
        <span className="export-toggle" aria-hidden="true"><Icon name="chevron" size={12}/></span>
        <span>Assembly</span>
        <small>{assembly.conflicts.length?`${assembly.conflicts.length} conflict${assembly.conflicts.length===1?'':'s'}`:'Placed'}</small>
      </summary>
      <ul className="native-assembly-summary">
        {assemblySummary(assembly).map(line=><li key={line}>{line}</li>)}
      </ul>
      {assembly.conflicts.length>0&&<div className="native-assembly-conflicts" role="alert">
        {assemblyConflictText(assembly).map(line=><p key={line}>{line}</p>)}
      </div>}
      {assembly.redundant.length>0&&<p className="muted">{assembly.redundant.length} repeated placement rule{assembly.redundant.length===1?'':'s'} ignored.</p>}
      <p className="muted" data-residual-mm={assembly.residual_max_mm} data-residual-deg={assembly.residual_max_deg}>
        Residual position {assembly.residual_max_mm.toFixed(3)} mm · angle {assembly.residual_max_deg.toFixed(3)}°
      </p>
    </details>
  </li>:null;
  const approvalPanel=!!approvals.length&&<section className="native-approvals" aria-label="Generator approvals">
      {approvalError&&<p role="alert">{approvalError}</p>}
      {approvals.map(approval=><article key={approval.generator} className="native-approval" data-generator={approval.generator}>
        <p className="native-approval-state" role="status"><strong>Generated logic</strong> · {approval.approved?'Allowed to rebuild':'Waiting for your approval'}</p>
        <p className="native-approval-origin">{approval.origin}</p>
        <p className="native-approval-effects">{approval.effects}</p>
        {!!approval.outputs.length&&<p className="native-approval-outputs">Produces: {approval.outputs.join(', ')}.</p>}
        <div className="native-approval-actions">
          <button type="button" disabled={disabled||approvalBusy===approval.generator||approval.approved} onClick={()=>void commitApproval('approve',approval.generator)}>Approve</button>
          <button type="button" disabled={disabled||approvalBusy===approval.generator||!approval.approved} onClick={()=>void commitApproval('revoke',approval.generator)}>Revoke</button>
        </div>
      </article>)}
    </section>;
  return <div className="native-authoring">
    <NativeParts
      revision={revision}
      parts={parts}
      steps={stepPlan.steps}
      occurrences={occurrences}
      hidden={hiddenParts}
      selected={selection}
      disabled={disabled}
      footer={assemblyRow}
      definitionFor={row=>{
        const occurrence=document.occurrences?.find(item=>item.id===(row.occurrenceId??row.instance_id));
        return document.parts.find(part=>part.id===(occurrence?.part??row.instance_id));
      }}
      onRename={(part,name)=>onEdit({document_digest:digest,edit:{kind:'rename_part',part,name}})}
      onSelectPart={selectPart}
      onToggleVisibility={instance=>{
        const others=parts.filter(part=>part.instance_id!==instance).map(part=>part.instance_id);
        const focused=hiddenParts.size>0&&!hiddenParts.has(instance)&&others.every(id=>hiddenParts.has(id));
        if(focused)return;
        const next=new Set(hiddenParts);
        if(next.has(instance))next.delete(instance);else next.add(instance);
        applyHidden(next);
      }}
      onShowAll={()=>applyHidden(new Set())}
      onIsolate={instance=>{
        const others=parts.filter(part=>part.instance_id!==instance).map(part=>part.instance_id);
        const focused=hiddenParts.size>0&&!hiddenParts.has(instance)&&others.every(id=>hiddenParts.has(id));
        applyHidden(focused?new Set():new Set(others));
      }}
      onOpenDefinition={occurrence=>{
        const part=partForOccurrence(occurrence);
        if(part?.link?.path&&onOpenModel)onOpenModel(part.link.path,'$native');
        else if(occurrence.definition.file.toLocaleLowerCase().endsWith('.cadpad')&&onOpenModel)onOpenModel(occurrence.definition.file,'$native');
        else selectStep(stepIdForFeature(part?.id));
      }}
      onEditAll={occurrence=>{
        const part=partForOccurrence(occurrence);
        const row=parts.find(item=>item.instance_id===occurrence.id||item.instance_id===occurrence.name||item.name===occurrence.name)
          ??parts.find(item=>item.name===part?.name||item.instance_id===part?.id);
        if(row)selectPart(row.instance_id);
      }}
      onMakeIndependent={(occurrence,affected)=>{
        const occurrenceId=occurrence.id;
        const suffix=typeof crypto!=='undefined'&&'randomUUID' in crypto?crypto.randomUUID():Date.now().toString(36);
        onEdit({
          document_digest:digest,
          edit:{kind:'make_independent',occurrence:occurrenceId,new_part:`part:${suffix}`,new_name:`${occurrence.name}${affected>0?' independent':''}`},
        });
      }}
      onRepairSelection={repairSelection}
    />
    {hosts?(hosts.forms&&createPortal(approvalPanel,hosts.forms)):approvalPanel}
    {hosts?(hosts.parameters&&createPortal(parametersNode,hosts.parameters)):parametersNode}
    {hosts&&(hosts.selection&&createPortal(partProperties,hosts.selection))}
    <NativeFeatureTree document={document} disabled={disabled} failedFeature={failedFeature} failureMessage={failureMessage} canRollback={canRollback} canUndo={canUndo}
      selectedFeatures={selectedFeatures} hoveredFeature={hoveredFeature} rollbackAt={rollbackAt} activePart={selectedPartId}
      onSelectFeatures={handleSelectFeatures} onHoverFeature={setHoveredFeature} onRollback={onRollback} onUndo={onUndo}
      onRollbackTo={index=>{setRollbackAt(index);if(index!==null)onRollback?.();}}
      onHighlightCandidate={candidate=>window.dispatchEvent(new CustomEvent('cadpad-native-candidate-highlight',{detail:{workspace,revision,candidate}}))}
      onEdit={edit=>onEdit({document_digest:digest,edit})}/>
  </div>;
}
