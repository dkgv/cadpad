/**
 * Per-project Explorer state for native projects (U06): section sizes, collapsed
 * groups and the selected output survive project switches and reloads. Also holds
 * the accessible indexing status machine and the latest-wins selection gate.
 */

import {isManagedNativePath} from './native-catalog';

export type NativeSelection={file:string;entry:string};
export type NativeProjectUiState={
  /** Rows the user opened: folders and model files. */
  openRows:string[];
  /** Groups the user closed (a model or output and its exported children). */
  collapsedRows:string[];
  /** Explorer sections the user closed, by section name. */
  collapsedSections:string[];
  /** Section size weights, keyed by section name. */
  weights:Record<string,number>;
  selected:NativeSelection|null;
};

export const EMPTY_PROJECT_STATE:NativeProjectUiState={openRows:[],collapsedRows:[],collapsedSections:[],weights:{},selected:null};
export const nativeProjectStateKey=(project:string)=>`cadpad.native-project.v1:${project}`;

const strings=(value:unknown):string[]=>Array.isArray(value)?value.filter((item):item is string=>typeof item==='string'):[];
const weights=(value:unknown):Record<string,number>=>value&&typeof value==='object'&&!Array.isArray(value)
  ?Object.fromEntries(Object.entries(value as Record<string,unknown>).filter(([,weight])=>typeof weight==='number'&&Number.isFinite(weight)&&weight>0) as [string,number][])
  :{};
/** A saved selection never points into the hidden generator store. */
function selection(value:unknown):NativeSelection|null{
  const record=value as {file?:unknown;entry?:unknown}|null;
  if(!record||typeof record.file!=='string'||typeof record.entry!=='string')return null;
  return isManagedNativePath(record.file)?null:{file:record.file,entry:record.entry};
}

/** Read the saved state for a project; malformed or missing fields fall back to defaults. */
export function readNativeProjectState(project:string,storage:Pick<Storage,'getItem'>|undefined=globalThis.window?.localStorage):NativeProjectUiState{
  try{
    const saved:unknown=JSON.parse(storage?.getItem(nativeProjectStateKey(project))??'null');
    if(!saved||typeof saved!=='object'||Array.isArray(saved))return {...EMPTY_PROJECT_STATE};
    const record=saved as Record<string,unknown>;
    return {openRows:strings(record.openRows),collapsedRows:strings(record.collapsedRows),collapsedSections:strings(record.collapsedSections),weights:weights(record.weights),selected:selection(record.selected)};
  }catch{return {...EMPTY_PROJECT_STATE};}
}

export function writeNativeProjectState(project:string,state:NativeProjectUiState,storage:Pick<Storage,'setItem'>|undefined=globalThis.window?.localStorage){
  try{storage?.setItem(nativeProjectStateKey(project),JSON.stringify(state));}catch{}
  return state;
}

export function patchNativeProjectState(project:string,patch:Partial<NativeProjectUiState>,storage:Pick<Storage,'getItem'|'setItem'>|undefined=globalThis.window?.localStorage){
  return writeNativeProjectState(project,{...readNativeProjectState(project,storage),...patch},storage);
}

/**
 * Latest-wins gate for selection work: a late response from an earlier selection
 * never replaces a newer one.
 */
export type SelectionGate={begin():number;accept(token:number):boolean;latest():number;cancel():void};
export function createSelectionGate():SelectionGate{
  let epoch=0;
  return {
    begin:()=>++epoch,
    accept:(token:number)=>token===epoch,
    latest:()=>epoch,
    cancel:()=>{epoch++;},
  };
}

/** Accessible indexing/loading status. Clearing it leaves the tree quiet again. */
export type IndexStatus={phase:'idle'}|{phase:'busy';label:string}|{phase:'error';message:string};
export const IDLE_INDEX_STATUS:IndexStatus={phase:'idle'};
export type IndexEvent={type:'begin';label?:string}|{type:'success'}|{type:'error';message:string}|{type:'cancel'};

/** Success, error and cancellation all clear the busy indicator. */
export function reduceIndexStatus(_state:IndexStatus,event:IndexEvent):IndexStatus{
  switch(event.type){
    case 'begin':return {phase:'busy',label:event.label??'Indexing project'};
    case 'error':return {phase:'error',message:event.message};
    case 'success':case 'cancel':return IDLE_INDEX_STATUS;
  }
}

/** Text for the `role="status"` region; empty once the operation settled. */
export function indexStatusText(status:IndexStatus){
  return status.phase==='busy'?`${status.label}…`:'';
}

/** Error text for the `role="alert"` region, so a failed index is never silent. */
export function indexErrorText(status:IndexStatus){
  return status.phase==='error'?status.message:'';
}
