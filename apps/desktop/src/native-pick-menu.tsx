/**
 * Context menu for a viewport pick (G05): edit dimensions, describe a change,
 * convert to editable steps, save as a fixed shape or repair the selection.
 * Actions that drop links or change shared instances explain the impact first,
 * and cancelling leaves the revision untouched.
 */
import React,{useState} from 'react';

export type PickContext={
  /** Picked occurrence or part name. */
  instance:string;
  /** Picked step name; empty when the whole part is picked. */
  feature:string;
  /** Generator that produced the picked step, when it is generated. */
  generator?:string|null;
  /** The reference behind this pick was lost and can be repaired. */
  brokenSelection?:boolean;
  /** Links that would be lost by converting or freezing the step. */
  lostLinks?:string[];
  /** Other occurrences that change with this one. */
  affectedInstances?:number;
  /** Ordinary features allow typing dimensions directly. */
  editableDimensions?:boolean;
};

export type PickActionId='editDimensions'|'describeChange'|'convertToEditableSteps'|'saveAsFixedShape'|'repairSelection';
export type PickAction={id:PickActionId;label:string;enabled:boolean;reason:string};
export type PickImpact={lostLinks:string[];affectedInstances:number;message:string;confirm:boolean};

const LABELS:Record<PickActionId,string>={
  editDimensions:'Edit dimensions',
  describeChange:'Describe change',
  convertToEditableSteps:'Convert to editable steps',
  saveAsFixedShape:'Save as fixed shape',
  repairSelection:'Repair selection',
};

/** Actions offered for a pick, each with the reason it may be unavailable. */
export function pickActions(context:PickContext):PickAction[]{
  const generated=!!context.generator;
  const actions:PickAction[]=[
    {id:'editDimensions',label:LABELS.editDimensions,enabled:!generated&&context.editableDimensions!==false,
      reason:generated?'This step is produced by a generator. Change its inputs instead.':''},
    {id:'describeChange',label:LABELS.describeChange,enabled:true,reason:''},
    {id:'convertToEditableSteps',label:LABELS.convertToEditableSteps,enabled:generated,
      reason:generated?'':'This step is already an editable feature.'},
    {id:'saveAsFixedShape',label:LABELS.saveAsFixedShape,enabled:true,reason:''},
  ];
  if(context.brokenSelection)actions.push({id:'repairSelection',label:LABELS.repairSelection,enabled:true,reason:''});
  return actions;
}

/** What the user loses before an action is applied. */
export function pickActionImpact(id:PickActionId,context:PickContext):PickImpact{
  const lostLinks=[...(context.lostLinks??[])];
  const affectedInstances=context.affectedInstances??0;
  const shared=affectedInstances>0?` ${affectedInstances} other instance${affectedInstances===1?'':'s'} share this definition and change too.`:'';
  const lost=lostLinks.length?` This drops the link to ${lostLinks.join(', ')}.`:'';
  switch(id){
    case 'convertToEditableSteps':
      return {lostLinks,affectedInstances,confirm:lostLinks.length>0||affectedInstances>0,
        message:`Converting ${context.feature||context.instance} into editable steps replaces the generator's steps.${lost}${shared}`};
    case 'saveAsFixedShape':
      return {lostLinks,affectedInstances,confirm:lostLinks.length>0||affectedInstances>0,
        message:`Saving ${context.feature||context.instance} as a fixed shape keeps the current geometry and stops it following later changes.${lost}${shared}`};
    case 'editDimensions':
      return {lostLinks:[],affectedInstances,confirm:affectedInstances>0,
        message:`Typing a new dimension for ${context.feature||context.instance} rebuilds the model.${shared}`};
    case 'describeChange':
      return {lostLinks:[],affectedInstances:0,confirm:false,message:''};
    case 'repairSelection':
      return {lostLinks:[],affectedInstances:0,confirm:false,message:''};
  }
}

export function NativePickMenu({context,revision,disabled,onAction}:{
  context:PickContext;
  /** Revision the pick belongs to; cancelling leaves it unchanged. */
  revision:string;
  disabled?:boolean;
  onAction:(id:PickActionId,context:PickContext)=>void;
}){
  const [confirming,setConfirming]=useState<PickActionId|null>(null);
  const actions=pickActions(context);
  const impact=confirming?pickActionImpact(confirming,context):null;
  const choose=(id:PickActionId)=>{
    const next=pickActionImpact(id,context);
    if(next.confirm){setConfirming(id);return;}
    onAction(id,context);
  };
  if(confirming&&impact)return <div className="native-pick-menu" role="group" aria-label={`Confirm ${LABELS[confirming]}`}>
    <p className="native-pick-impact">{impact.message}</p>
    {impact.affectedInstances>0&&<p className="native-pick-instances" role="status">Affects {impact.affectedInstances} instance{impact.affectedInstances===1?'':'s'}.</p>}
    <div className="native-pick-actions">
      <button type="button" disabled={disabled} onClick={()=>{onAction(confirming,context);setConfirming(null);}}>{LABELS[confirming]}</button>
      <button type="button" disabled={disabled} onClick={()=>setConfirming(null)}>Cancel</button>
    </div>
    <p className="native-pick-revision">Revision {revision}</p>
  </div>;
  return <div className="native-pick-menu" role="menu" aria-label={`Picked ${context.feature||context.instance}`}>
    <p className="native-pick-target">{context.feature?`${context.feature} of ${context.instance}`:context.instance}</p>
    {actions.map(action=><button key={action.id} type="button" role="menuitem" disabled={disabled||!action.enabled}
      title={action.reason||undefined} aria-label={action.reason?`${action.label}: ${action.reason}`:action.label}
      onClick={()=>choose(action.id)}>{action.label}</button>)}
    <p className="native-pick-revision">Revision {revision}</p>
  </div>;
}
