/**
 * Managed generator files in version control (S04). Persistent generated logic
 * lives in the hidden store `.cadpad/generators/<sha256>.js`. Git tracks each
 * store file next to the models that own it; a missing, conflicting or modified
 * file is reported against the affected model with Restore or Retry. Users are
 * never asked to locate a script file, and the store path never becomes a row.
 */
import {isManagedNativePath,managedPathFor} from './native-catalog';
import type {GitChange,NativeGitIndex} from './native-project-links';

const DIGEST=/^[a-f0-9]{64}$/;

export type ManagedFileOwner={digest:string;model:string;feature:string};
/** What version control or the store last observed for one digest. */
export type ManagedObservation={digest:string;present:boolean;modified?:boolean;conflict?:boolean};
export type ManagedFileState='ok'|'missing'|'conflict'|'modified';
/** The only actions offered: put the tracked files back, or try again. */
export type ManagedFileAction='restore'|'retry';
export const MANAGED_ACTION_LABEL:Record<ManagedFileAction,string>={restore:'Restore',retry:'Retry'};

export type ManagedFileRow={
  digest:string;
  /** Store path kept for Git tracking; never rendered in the product. */
  path:string;
  state:ManagedFileState;
  owners:{model:string;feature:string}[];
  /** Plain-language status naming the affected model and feature. */
  message:string;
  actions:ManagedFileAction[];
};

const ownerText=(owners:readonly {model:string;feature:string}[])=>{
  const named=owners.map(owner=>`${owner.feature} in ${owner.model}`);
  return named.length>1?`${named[0]} and ${named.length-1} other feature${named.length===2?'':'s'}`:named[0]??'This model';
};

const STATE_TEXT:Record<Exclude<ManagedFileState,'ok'>,string>={
  missing:'needs generated logic that is missing from this copy of the project.',
  conflict:'has two versions of its generated logic in this project.',
  modified:'uses generated logic that changed after it was allowed.',
};

const STATE_ACTIONS:Record<ManagedFileState,ManagedFileAction[]>={
  ok:[],missing:['restore','retry'],conflict:['restore','retry'],modified:['retry','restore'],
};

/** Store paths Git must carry with the project, one per digest, in a stable order. */
export function trackedManagedFiles(owners:readonly ManagedFileOwner[]){
  return [...new Set(owners.map(owner=>owner.digest).filter(digest=>DIGEST.test(digest)))].sort().map(managedPathFor);
}

/** One row per owned digest, with the state the store or Git reported. */
export function managedFileRows(owners:readonly ManagedFileOwner[],observations:readonly ManagedObservation[]):ManagedFileRow[]{
  const owned=new Map<string,{model:string;feature:string}[]>();
  for(const owner of owners){
    if(!DIGEST.test(owner.digest))continue;
    const list=owned.get(owner.digest)??[];
    if(!list.some(entry=>entry.model===owner.model&&entry.feature===owner.feature))list.push({model:owner.model,feature:owner.feature});
    owned.set(owner.digest,list);
  }
  const rows:ManagedFileRow[]=[];
  // Plain order: a locale can sort hex digests oddly (Danish and Norwegian file "aa" after "z").
  for(const [digest,list] of [...owned].sort(([left],[right])=>left<right?-1:left>right?1:0)){
    const seen=observations.find(observation=>observation.digest===digest);
    const state:ManagedFileState=seen?.conflict?'conflict':!seen||!seen.present?'missing':seen.modified?'modified':'ok';
    rows.push({
      digest,path:managedPathFor(digest),state,owners:list,actions:STATE_ACTIONS[state],
      message:state==='ok'?`${ownerText(list)} is ready.`:`${ownerText(list)} ${STATE_TEXT[state]}`,
    });
  }
  return rows;
}

const GIT_CHANGE:Record<ManagedFileState,GitChange|null>={ok:null,missing:'deleted',conflict:'conflict',modified:'modified'};
const GIT_RANK:Record<GitChange,number>={untracked:1,added:2,modified:3,deleted:4,conflict:5};

/**
 * Git marks for the Models tree. A change to a managed file is filed under the
 * model that owns it, so the store path itself never appears in a change row.
 */
export function managedFileGitIndex(rows:readonly ManagedFileRow[]):NativeGitIndex{
  const files=new Map<string,GitChange>(),folders=new Map<string,GitChange>();
  const bump=(map:Map<string,GitChange>,path:string,change:GitChange)=>{
    const current=map.get(path);
    if(!current||GIT_RANK[change]>GIT_RANK[current])map.set(path,change);
  };
  for(const row of rows){
    const change=GIT_CHANGE[row.state];
    if(!change)continue;
    for(const owner of row.owners){
      if(isManagedNativePath(owner.model))continue;
      bump(files,owner.model,change);
      const parts=owner.model.split('/');
      parts.pop();
      let prefix='';
      for(const part of parts){prefix=prefix?`${prefix}/${part}`:part;bump(folders,prefix,change);}
    }
  }
  return {files,folders};
}

/** A fresh clone rebuilds after approval when nothing is missing, conflicting or changed. */
export function cloneRebuild(rows:readonly ManagedFileRow[]){
  const blockedBy=rows.filter(row=>row.state!=='ok').map(row=>row.message);
  return {rebuilds:blockedBy.length===0,blockedBy};
}
