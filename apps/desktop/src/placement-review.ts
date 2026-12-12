/**
 * Pure helpers for choosing a placement: wire types of the `choose_placement` and `choose_instance` fixes,
 * the plain-words description of free motion, and the notice for placements that changed on disk.
 * No React and no Tauri imports so tests can load it directly.
 */
import {fromMm,type LengthUnit} from './units';

export type Pose={rotation:[number,number,number,number];translation:[number,number,number]};
export type PosedPart={path:string;pose:Pose;moving:boolean};
export type Freedom=
  |{kind:'slide';direction:[number,number,number];range?:[number,number]|null}
  |{kind:'spin';axis_point:[number,number,number];axis:[number,number,number];range_deg?:[number,number]|null}
  |{kind:'helix';axis_point:[number,number,number];axis:[number,number,number];lead:number;range?:[number,number]|null};
export type PlacementCandidate={
  candidate_id:string;pose?:Pose;parts?:PosedPart[];
  mates:{kind:string;moving_feature:string;fixed_feature:string;fixed_instance?:string|null}[];
  free:Freedom[];evidence:string[];distinguishing:string[];
  penetration_mm:number;contact_area_mm2:number;valid:boolean;problems?:string[];checked?:string;
};
export type ModelRefWire={entry:string;builder:string};
export type FixedRefWire={kind:'model';model:ModelRefWire}|{kind:'instance';instance:string};
export type ChoosePlacementFix={
  kind:'choose_placement';question:string;moving:ModelRefWire;fixed:FixedRefWire;
  candidates:PlacementCandidate[];search_pending?:boolean;no_placement_reason?:string;equivalents_collapsed?:number;auto_place?:string|null;
  /** What the claim asked of the placement; placing passes it back so the engine finds the same candidates. */
  intent?:'any'|'end_to_end';faces?:{model:ModelRefWire;face:string}[];
  /** How the app names the two models (never an instance id). */
  moving_name?:string;fixed_name?:string;
  /** When set, choosing a candidate replaces this existing instance in one step. */
  replace?:string|null;
};
/** The `ask` the place_model command needs for a fix's candidates. */
export const placementAskOf=(fix:ChoosePlacementFix)=>({intent:fix.intent??'any',faces:fix.faces??[]});
export const placementSearchKey=(fix:ChoosePlacementFix)=>JSON.stringify([fix.moving,fix.fixed,fix.replace,placementAskOf(fix)]);
export type InstanceOption={instance:string;distinguishing:string[];edit:{at:string;value?:unknown}};
export type ChooseInstanceFix={kind:'choose_instance';question:string;options:InstanceOption[]};
export type RecompiledRequirement={id:string;ok:boolean;diagnostics:{severity:string;message:string}[];print?:unknown};
export type PlaceReply={instance:string;saved:string[];chosen_by:string;requirements:RecompiledRequirement[]};

type FixLike={kind:string}|null|undefined;
export const choosePlacementOf=(fix:FixLike):ChoosePlacementFix|null=>fix?.kind==='choose_placement'?fix as ChoosePlacementFix:null;
export const chooseInstanceOf=(fix:FixLike):ChooseInstanceFix|null=>fix?.kind==='choose_instance'?fix as ChooseInstanceFix:null;

function number(value:number,digits=1){
  const rounded=Number(value.toFixed(digits));
  return Object.is(rounded,-0)?'0':String(rounded);
}
/** `0–13.2 mm`, in the display unit. */
export function rangeText(range:[number,number],unit:LengthUnit='mm'){
  const [low,high]=range.map(value=>fromMm(value,unit)) as [number,number];
  const digits=unit==='in'?3:1;
  return `${number(low,digits)}–${number(high,digits)} ${unit}`;
}
function axisWords(direction:[number,number,number]){
  const length=Math.hypot(...direction)||1;
  for(const [index,name] of ['x','y','z'].entries()){
    const part=direction[index]/length;
    if(Math.abs(part)>0.99)return `the ${name} axis`;
  }
  return 'one direction';
}

/** What a motion the placement leaves free means, in plain words with its range. */
export function describeFreedom(freedom:Freedom,unit:LengthUnit='mm'):string{
  if(freedom.kind==='helix'){
    const turn=`one turn moves it ${rangeText([0,freedom.lead],unit)}`;
    return freedom.range?`screws along the thread, ${rangeText(freedom.range,unit)} (${turn})`:`screws along the thread, with no limit (${turn})`;
  }
  if(freedom.kind==='slide'){
    return freedom.range?`slides along ${axisWords(freedom.direction)}, ${rangeText(freedom.range,unit)}`:`slides freely along ${axisWords(freedom.direction)}`;
  }
  const range=freedom.range_deg;
  if(!range||Math.abs(range[1]-range[0])>=359.5)return 'spins freely';
  return `turns about its axis, ${number(range[0])}–${number(range[1])}°`;
}
export function describeMotion(free:Freedom[],unit:LengthUnit='mm'):string{
  if(!free.length)return 'Held in place: no free motion.';
  const words=free.map(item=>describeFreedom(item,unit));
  return `${words[0].charAt(0).toUpperCase()}${words[0].slice(1)}${words.slice(1).map(item=>`; ${item}`).join('')}.`;
}

const fileOf=(path:string)=>path.split('/').pop()||path;
/** How a model reference reads to the user: `beam_near.stl`, `slab5 (frame.py)`. */
export function modelName(model:ModelRefWire){
  if(model.builder==='$file'||model.builder==='model'||!model.builder)return fileOf(model.entry);
  return `${model.builder} (${fileOf(model.entry)})`;
}
/** The two sides of a placement fix by name, falling back to file names; an instance id is never shown. */
export function placementNames(fix:ChoosePlacementFix):{moving:string;fixed:string}{
  const moving=fix.moving_name||modelName(fix.moving);
  const fixed=fix.fixed_name||(fix.fixed.kind==='model'?modelName(fix.fixed.model):'the placed part');
  return {moving,fixed};
}

/** Why an option cannot be chosen, in one short sentence. The engine's full text stays in the details. */
export function problemSummary(problems:string[]|undefined):string{
  const first=(problems??[])[0]??'';
  if(!first)return 'It does not hold.';
  if(/^cannot_verify/.test(first)){
    if(/free motion is too large|positions over the limit|multiply to/.test(first))return 'Can’t be checked: it can move too much to test every position.';
    if(/open mesh/.test(first))return 'Can’t be checked: a model is not a closed solid.';
    return 'Can’t be checked for overlap.';
  }
  const overlap=/^overlaps the fixed side by ([\d.]+) mm/.exec(first);
  if(overlap)return `Overlaps the other part by ${overlap[1]} mm.`;
  return first.charAt(0).toUpperCase()+first.slice(1)+(/[.!?]$/.test(first)?'':'.');
}

/** The headline of a candidate: what tells it from the others, never a name. */
export function candidateHeadline(candidate:PlacementCandidate):string[]{
  if(candidate.distinguishing.length)return candidate.distinguishing;
  return candidate.evidence.slice(0,1);
}

/** The note under the cards when equivalent candidates were merged. */
export function collapsedNote(count?:number){
  if(!count||count<1)return '';
  return count===1
    ?'1 more option was left out because it puts the part in exactly the same place as one shown.'
    :`${count} more options were left out because they put the part in exactly the same place as one shown.`;
}

/** How the result of placing reads once the requirement was compiled again. */
export function placedSummary(reply:PlaceReply,requirementId:string):string{
  const mine=reply.requirements.find(item=>item.id===requirementId);
  if(!mine)return 'Placed. This requirement was not affected.';
  if(mine.ok)return 'Placed. The requirement compiles again; review it to continue.';
  const errors=mine.diagnostics.filter(item=>item.severity==='error').map(item=>item.message);
  return `Placed, but the requirement still has ${errors.length===1?'a problem':`${errors.length} problems`}: ${errors[0]??'see the review'}`;
}

export type PlacementChange={instance:string;placement:string;kind:string;reason:string};
export type PlacementsScan=null|{error:string}|{changed_instances?:string[];affected_requirements?:string[];changes?:PlacementChange[]};
/** Placements that did not carry over a file change: the ones the user has to look at. */
export function placementAttention(scan:PlacementsScan|undefined):PlacementChange[]{
  if(!scan||'error' in scan)return [];
  return (scan.changes??[]).filter(change=>change.kind==='NeedsReview'||change.kind==='Dormant');
}
export function placementNotice(scan:PlacementsScan|undefined):string{
  const attention=placementAttention(scan);
  if(!attention.length)return '';
  const count=attention.length;
  const first=attention[0].reason;
  return `${count===1?'A placement needs':`${count} placements need`} your attention after files changed outside Cadpad${first?`: ${first}`:'.'}`;
}
/** Requirements to refresh after a scan, if any. */
export function placementAffected(scan:PlacementsScan|undefined):string[]{
  return scan&&!('error' in scan)?scan.affected_requirements??[]:[];
}

/** Reply of `apply_requirement_fix`: the draft after the user's chosen copy was applied. */
export type AppliedFix={id:string;ok:boolean;diagnostics:{severity:string;message:string}[];was_approved:boolean;approval:string};
/** What applying a chosen copy did, in words. An approved version is never changed: the edit is a new draft. */
export function appliedSummary(reply:AppliedFix):string{
  const head=reply.was_approved
    ?'Applied to a new draft. The approved version is unchanged until you review and approve the draft.'
    :'Applied to the draft. Review it to continue.';
  if(reply.ok)return head;
  const errors=reply.diagnostics.filter(item=>item.severity==='error').map(item=>item.message);
  return `${head} It still has ${errors.length===1?'a problem':`${errors.length} problems`}: ${errors[0]??'see the review'}`;
}

/** A bounded map that drops the least recently used entry first. */
export class LruCache<V>{
  private readonly items=new Map<string,V>();
  constructor(readonly limit:number){}
  get size(){return this.items.size;}
  get(key:string):V|undefined{
    if(!this.items.has(key))return undefined;
    const value=this.items.get(key)!;
    this.items.delete(key);this.items.set(key,value);
    return value;
  }
  set(key:string,value:V){
    this.items.delete(key);this.items.set(key,value);
    while(this.items.size>this.limit)this.items.delete(this.items.keys().next().value!);
  }
  clear(){this.items.clear();}
}
