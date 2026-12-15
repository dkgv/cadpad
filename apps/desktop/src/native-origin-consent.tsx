/**
 * Generation consent (G04). Shows where a project came from, which models are
 * affected and what running generated geometry enables — in plain language, with
 * no source review. Declining keeps static inspection and blocks stale export.
 */
import React from 'react';

export type ProjectOrigin={kind:'created'|'imported'|'shared';label:string};
export type GenerationConsentInfo={
  origin:ProjectOrigin;
  /** Models that run generated geometry. */
  models:string[];
  /** Plain-language things that need generated geometry, e.g. "Export STEP". */
  enables:string[];
  /** Digest of the approved source this decision is bound to. */
  digest:string;
};
export type GenerationDecision={kind:'inspectOnly'|'allow';digest:string};

export function originText(origin:ProjectOrigin){
  switch(origin.kind){
    case 'created':return `${origin.label} was created in Cadpad.`;
    case 'imported':return `${origin.label} was opened from a file that already contained generated features.`;
    case 'shared':return `${origin.label} came from someone else's share of this project.`;
  }
}

/** Plain-language lines describing what runs and what it enables. */
export function consentLines(info:GenerationConsentInfo){
  return [
    originText(info.origin),
    info.models.length?`Running generated geometry rebuilds ${info.models.join(', ')}.`:'No model in this project needs generated geometry.',
    info.enables.length?`It enables: ${info.enables.join(', ')}.`:'Nothing in this project depends on generated geometry.',
    'Cadpad handles the generated logic itself. You never need to read or edit it.',
  ];
}

/** Export stays blocked while the project is inspect-only or the approval is stale. */
export function exportAvailability(decision:GenerationDecision|null,digest:string){
  if(!decision)return {allowed:false,reason:'Generated geometry has not been allowed yet, so export is blocked.'};
  if(decision.kind==='inspectOnly')return {allowed:false,reason:'This project is inspect-only, so exported files would be out of date. Allow regeneration to export.'};
  if(decision.digest!==digest)return {allowed:false,reason:'The generator changed since it was allowed, so export waits for a new approval.'};
  return {allowed:true,reason:''};
}

export function GenerationConsent({info,decision,disabled,onInspectOnly,onAllow}:{
  info:GenerationConsentInfo;
  decision:GenerationDecision|null;
  disabled?:boolean;
  onInspectOnly:()=>void;
  onAllow:()=>void;
}){
  const exportState=exportAvailability(decision,info.digest);
  const declined=decision?.kind==='inspectOnly';
  const allowed=decision?.kind==='allow'&&decision.digest===info.digest;
  return <section className="native-consent" role="region" aria-label="Generated geometry">
    <h3>Generated geometry</h3>
    <ul className="native-consent-lines">{consentLines(info).map((line,index)=><li key={index}>{line}</li>)}</ul>
    {!decision&&<div className="native-consent-actions">
      <button type="button" disabled={disabled} onClick={onInspectOnly}>Inspect only</button>
      <button type="button" disabled={disabled} onClick={onAllow}>Allow regeneration</button>
    </div>}
    {declined&&<p role="status" className="native-consent-declined">
      Inspect only. Parts, steps and parameters stay available for inspection, and export stays blocked until you allow regeneration.
      <button type="button" disabled={disabled} onClick={onAllow}>Allow regeneration</button>
    </p>}
    {allowed&&<p role="status">Regeneration allowed. Export is available.</p>}
    {decision&&!exportState.allowed&&<p className="native-consent-export" role="status">{exportState.reason}</p>}
    {allowed&&<p className="native-consent-export" role="status">Export is available.</p>}
  </section>;
}
