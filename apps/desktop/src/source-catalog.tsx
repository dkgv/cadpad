import {REVEAL_LABEL,isContextClick,popupMenu} from './platform';
import React,{useEffect,useLayoutEffect,useMemo,useRef,useState,useSyncExternalStore} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Menu} from '@tauri-apps/api/menu';
import {Icon,errorText} from './ui';
import {SourcePreview} from './source-preview';
import {watchProjectFiles} from './project-files';
import {fuzzyMatch} from './fuzzy-match';
import {writeMentionDrag} from './mention-drag';
import {isManagedNativePath,type NativeFileMeta} from './native-catalog';
import {modelDisplayName,modelFileName,modelPath,pathTaken,unusedModelName} from './model-names';

export type Builder={id:string;label:string;available:boolean;reason:string;line:number;kind?:'geometry_candidate'|'part'|'assembly'|'function'|'model_file'};
export type SourceFile={path:string;description:string;builders:Builder[];diagnostic:string|null;recommended?:string|null;source?:string;legacy?:boolean;exported_from?:{source:string;builder:string};stale?:boolean;native?:NativeFileMeta};
const isLegacyPython=(file:SourceFile)=>file.legacy===true||(file.path.toLocaleLowerCase().endsWith('.py')&&indexedModels([file]).length===0);
export type IndexedModel={file:SourceFile;builder:Builder};
type SourceIndex={files:SourceFile[];directories?:string[];fingerprint?:string};
type BranchOverrides=Record<string,{context:string;open:boolean}>;
function readBranches(key:string):BranchOverrides{
  try{
    const saved:unknown=JSON.parse(window.localStorage.getItem(key)??'null');
    if(!saved||typeof saved!=='object'||Array.isArray(saved))return {};
    return Object.fromEntries(Object.entries(saved).filter(([,value])=>typeof value?.context==='string'&&typeof value.open==='boolean'));
  }catch{return {};}
}
const indexes=new Map<string,Promise<SourceIndex>>();
const resolvedIndexes=new Map<string,SourceIndex>();
const refreshing=new Map<string,{promise:Promise<SourceIndex>;reading:boolean;dirty:boolean}>();
const locations=new Map<string,string>();
const listeners=new Set<()=>void>();
let epoch=0;
function subscribe(listener:()=>void){listeners.add(listener);return()=>{listeners.delete(listener);};}
export function useSourceCatalogEpoch(){return useSyncExternalStore(subscribe,()=>epoch);}
export function resetSourceCatalogCache(){indexes.clear();resolvedIndexes.clear();refreshing.clear();locations.clear();epoch+=1;for(const listener of listeners)listener();}
export function peekSourceIndex(requestId?:string,workspace?:string,revision?:string){
  return resolvedIndexes.get(JSON.stringify([requestId,workspace,revision]));
}
export function loadSourceIndex(requestId?:string,workspace?:string,revision?:string){
  const key=JSON.stringify([requestId,workspace,revision]);
  let request=indexes.get(key);
  if(!request){
    if(indexes.size>=16){const oldest=indexes.keys().next().value!;indexes.delete(oldest);resolvedIndexes.delete(oldest);}
    request=invoke<SourceIndex>('project_source_index',{requestId,workspace,revision}).then(result=>{
      if(!Array.isArray(result.files))throw new Error('Project index is unavailable');
      if(indexes.get(key)===request)resolvedIndexes.set(key,result);
      return result;
    }).catch(error=>{indexes.delete(key);resolvedIndexes.delete(key);throw error;});
    indexes.set(key,request);
  }
  return request;
}
export function refreshSourceIndex(requestId?:string,workspace?:string,revision?:string){
  const key=JSON.stringify([requestId,workspace,revision]);
  const pending=refreshing.get(key);
  if(pending){if(pending.reading)pending.dirty=true;return pending.promise;}
  const state={promise:null as unknown as Promise<SourceIndex>,reading:false,dirty:false};
  state.promise=(async()=>{
    let result:SourceIndex;
    do{
      state.dirty=false;
      const cached=indexes.get(key);
      const previous=await cached?.catch(()=>undefined);
      state.reading=true;
      const next=await invoke<SourceIndex&{unchanged?:boolean}>('project_source_index',{requestId,workspace,revision,fingerprint:previous?.fingerprint});
      state.reading=false;
      if(next.unchanged&&previous)result=previous;
      else{
        if(!Array.isArray(next.files))throw new Error('Project index is unavailable');
        result=next;
        // A project switch or explicit reset may have invalidated this request.
        if(indexes.get(key)===cached){
          indexes.set(key,Promise.resolve(result));resolvedIndexes.set(key,result);epoch+=1;for(const listener of listeners)listener();
        }
      }
    }while(state.dirty&&refreshing.get(key)===state);
    return result;
  })().finally(()=>{if(refreshing.get(key)===state)refreshing.delete(key);});
  refreshing.set(key,state);return state.promise;
}
export function modelCaption(builder:Builder){
  if(builder.kind==='model_file'||builder.id==='$native')return builder.label;
  return builder.id.split(':')[0].replace(/_/g,' ').replace(/^./,letter=>letter.toUpperCase());
}
export function indexedModels(files:SourceFile[]):IndexedModel[]{
  return files.flatMap(file=>file.builders
    .filter(builder=>builder.available&&(builder.kind==='geometry_candidate'||builder.kind==='part'||builder.kind==='assembly'||builder.kind==='model_file'))
    .filter(builder=>!file.builders.some(other=>other.id.startsWith(builder.id+':')&&other.available))
    .map(builder=>({file,builder})));
}
const title=(name:string)=>name.replace(/\.(py|cadpad)$/,'').replace(/_/g,' ').replace(/^./,letter=>letter.toUpperCase());
const byName=new Intl.Collator(undefined,{sensitivity:'base'}).compare;
const baseName=(path:string)=>path.split('/').pop()||path;
/** True when some ancestor path already satisfies `query`, so this node matched only by inheritance. */
function pathCoveredByAncestor(query:string,path:string){
  const segments=path.split('/').filter(Boolean);
  let prefix='';
  for(let index=0;index<segments.length-1;index++){
    prefix=prefix?`${prefix}/${segments[index]}`:segments[index];
    if(fuzzyMatch(query,prefix))return true;
  }
  return false;
}
/** 0 = own name, 1 = this node's path or description, 2 = inherited from an ancestor. Lower sorts first. */
function folderRank(query:string,name:string,path:string){
  if(!query)return 1;
  if(fuzzyMatch(query,name))return 0;
  if(fuzzyMatch(query,path)&&!pathCoveredByAncestor(query,path))return 1;
  return 2;
}
function fileRank(query:string,file:SourceFile){
  if(!query)return 1;
  if(fuzzyMatch(query,baseName(file.path)))return 0;
  if(file.builders.some(builder=>fuzzyMatch(query,builder.label)||fuzzyMatch(query,modelCaption(builder))))return 0;
  if(!pathCoveredByAncestor(query,file.path)&&(fuzzyMatch(query,file.path)||fuzzyMatch(query,file.description)))return 1;
  return 2;
}
const GIT_CHANGES=['modified','added','untracked','deleted','conflict'] as const;
export type GitChange=(typeof GIT_CHANGES)[number];
export type GitEntry={path:string;change:GitChange;directory:boolean};
const GIT_RANK:Record<GitChange,number>={untracked:1,added:2,modified:3,deleted:4,conflict:5};
const GIT_LABEL:Record<GitChange,string>={untracked:'New',added:'New',modified:'Changed',deleted:'Deleted',conflict:'Conflict'};
function isGitChange(value:string):value is GitChange{return (GIT_CHANGES as readonly string[]).includes(value);}
export function readGitStatus(value:unknown):{repo:boolean;entries:GitEntry[]}|null{
  if(!value||typeof value!=='object')return null;
  const record=value as {repo?:unknown;entries?:unknown};
  if(typeof record.repo!=='boolean'||!Array.isArray(record.entries))return null;
  const entries:GitEntry[]=[];
  for(const item of record.entries){
    if(!item||typeof item!=='object')continue;
    const entry=item as {path?:unknown;change?:unknown;directory?:unknown};
    if(typeof entry.path!=='string'||typeof entry.change!=='string'||!isGitChange(entry.change))continue;
    const directory=entry.directory===true||entry.path.endsWith('/');
    const path=entry.path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
    if(!path||path.split('/').some(part=>!part||part==='.'||part==='..'))continue;
    // Managed generator files are hidden inputs: a change to one is reported against the model that owns it.
    if(isManagedNativePath(path))continue;
    entries.push({path,change:entry.change,directory});
  }
  return {repo:record.repo,entries};
}
function sameEntries(left:GitEntry[],right:GitEntry[]){
  return left.length===right.length&&left.every((entry,index)=>entry.path===right[index].path&&entry.change===right[index].change&&entry.directory===right[index].directory);
}
export function indexGit(entries:GitEntry[]){
  const files=new Map<string,GitChange>(),folders=new Map<string,GitChange>(),dirs:GitEntry[]=[];
  const bump=(map:Map<string,GitChange>,path:string,change:GitChange)=>{const current=map.get(path);if(!current||GIT_RANK[change]>GIT_RANK[current])map.set(path,change);};
  for(const entry of entries){
    if(entry.directory)dirs.push(entry);else bump(files,entry.path,entry.change);
    const parts=entry.path.split('/');if(!entry.directory)parts.pop();
    let prefix='';
    for(const part of parts){prefix=prefix?`${prefix}/${part}`:part;bump(folders,prefix,entry.change);}
  }
  return {files,folders,dirs};
}
export function fileGit(path:string,git:ReturnType<typeof indexGit>){
  const direct=git.files.get(path);if(direct)return direct;
  let best:GitChange|undefined;
  for(const dir of git.dirs)if(path===dir.path||path.startsWith(`${dir.path}/`)){if(!best||GIT_RANK[dir.change]>GIT_RANK[best])best=dir.change;}
  return best;
}
export function folderGit(path:string,git:ReturnType<typeof indexGit>){return git.folders.get(path);}
/** Drag payload for an Explorer folder dropped on the Assistant. */
export const FOLDER_DRAG_TYPE='application/x-cadpad-folder';
// The desktop shell uses the OS menu, like the editor tabs. Tests and the browser build use the in-page menu.
export const nativeMenus=typeof window!=='undefined'&&'__TAURI_INTERNALS__' in window;
let nativeFileMenu:Menu|null=null;
/** An Explorer model row, as the Model History dialog identifies it. */
export type HistoryModel={entry:string;builder:string;name:string};
/** Folders offer New Model and New Folder; files leave them out, since nothing is created inside a file. */
export type NewItemRequest={kind:'model'|'folder';token:number};
export async function popupFinderMenu(onNewModel:(()=>void)|undefined,onNewFolder:(()=>void)|undefined,onReveal:()=>void,onModelHistory?:()=>void,onDelete?:()=>void,onRename?:()=>void){
  void nativeFileMenu?.close().catch(()=>{});
  const menu=nativeFileMenu=await Menu.new({items:[
    ...(onModelHistory?[{id:'model-history',text:'Model History…',action:onModelHistory},{item:'Separator' as const}]:[]),
    ...(onNewModel&&onNewFolder?[{id:'new-model',text:'New Model',action:onNewModel},{id:'new-folder',text:'New Folder',action:onNewFolder},{item:'Separator' as const}]:[]),
    {id:'reveal-in-finder',text:REVEAL_LABEL,action:onReveal},
    ...(onRename?[{item:'Separator' as const},{id:'rename-model',text:'Rename…',action:onRename}]:[]),
    ...(onDelete?[...(onRename?[]:[{item:'Separator' as const}]),{id:'delete-model',text:'Delete Model',action:onDelete}]:[]),
  ]});
  await popupMenu(menu);
}
export function FinderMenu({x,y,onNewModel,onNewFolder,onReveal,onDismiss,onModelHistory,onDelete,onRename}:{x:number;y:number;onNewModel?:()=>void;onNewFolder?:()=>void;onReveal:()=>void;onDismiss:()=>void;onModelHistory?:()=>void;onDelete?:()=>void;onRename?:()=>void}){
  const ref=useRef<HTMLDivElement>(null);
  useLayoutEffect(()=>{
    const node=ref.current;if(!node)return;
    const rect=node.getBoundingClientRect();
    node.style.left=`${Math.max(8,Math.min(x,window.innerWidth-rect.width-8))}px`;
    node.style.top=`${Math.max(8,Math.min(y,window.innerHeight-rect.height-8))}px`;
    node.querySelector<HTMLButtonElement>('button')?.focus();
  },[x,y]);
  useEffect(()=>{
    const down=(event:PointerEvent)=>{if(!ref.current?.contains(event.target as Node))onDismiss();};
    const key=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();onDismiss();}};
    document.addEventListener('pointerdown',down,true);
    document.addEventListener('keydown',key);
    window.addEventListener('resize',onDismiss);
    return()=>{document.removeEventListener('pointerdown',down,true);document.removeEventListener('keydown',key);window.removeEventListener('resize',onDismiss);};
  },[onDismiss]);
  return <div ref={ref} className="explorer-menu" role="menu" aria-label="Explorer" style={{left:x,top:y}} onContextMenu={event=>{event.preventDefault();event.stopPropagation();}}>
    {onModelHistory&&<><button type="button" role="menuitem" onClick={onModelHistory}>Model History…</button><div className="explorer-menu-separator" role="separator"/></>}
    {onNewModel&&onNewFolder&&<><button type="button" role="menuitem" onClick={onNewModel}>New Model</button>
    <button type="button" role="menuitem" onClick={onNewFolder}>New Folder</button>
    <div className="explorer-menu-separator" role="separator"/></>}
    <button type="button" role="menuitem" onClick={onReveal}>{REVEAL_LABEL}</button>
    {(onRename||onDelete)&&<div className="explorer-menu-separator" role="separator"/>}
    {onRename&&<button type="button" role="menuitem" onClick={onRename}>Rename…</button>}
    {onDelete&&<button type="button" role="menuitem" onClick={onDelete}>Delete Model</button>}
  </div>;
}
/** Finder-style unique name under `parent` that does not collide with known paths. */
export function unusedFolderName(parent:string,taken:Iterable<string>){
  const used=new Set(taken);
  const join=(name:string)=>parent?`${parent}/${name}`:name;
  let name='untitled folder',n=2;
  while(used.has(join(name)))name=`untitled folder ${n++}`;
  return name;
}
export {unusedModelName};
/** Builder id used when opening a native Explorer starter model. */
export const NEW_MODEL_BUILDER='$native';
function gitMark(change?:GitChange){if(!change)return '';return change==='added'||change==='untracked'?'git-new':`git-${change}`;}
export function SourceCatalog({requestId,workspace,revision,disabled,onChoose,compact=false,filterQuery,compactView='models',onLoadingChange,activeModel,openingModel,visible=true,onReferenceFolder,onNewModel,onDeleteModel,onLegacyFilesChange,onModelHistory,newItem,revealToken=0}:{/** Start naming a new model or folder at the top of the project. */newItem?:NewItemRequest|null;onModelHistory?:(model:HistoryModel)=>void;onReferenceFolder?:(path:string)=>void;/** Open a newly created starter model in a canvas tab. */onNewModel?:(path:string)=>void;/** Adds "Delete Model" to the right-click menu of model files. */onDeleteModel?:(path:string,name:string)=>void;/** Report legacy Python files to Explorer so it can render a dedicated section. */onLegacyFilesChange?:(files:SourceFile[],openSource:(path:string)=>void)=>void;requestId?:string;workspace?:string;revision?:string;disabled?:boolean;/** `keep`: double-clicked, so open a normal tab instead of a preview. */onChoose:(path:string,builder:string,keep?:boolean)=>void;compact?:boolean;filterQuery?:string;compactView?:'models'|'files';onLoadingChange?:(loading:boolean)=>void;activeModel?:{entry:string;builder:string};openingModel?:{entry:string;builder:string};visible?:boolean;/** Increment to scroll to and focus the active model, like IntelliJ's scope button. */revealToken?:number}){
  const [sourcePath,setSourcePath]=useState<string|null>(null);
  const [finderMenu,setFinderMenu]=useState<{path:string;kind:'file'|'folder';x:number;y:number;model?:HistoryModel;remove?:()=>void}|null>(null);
  const [folderDraft,setFolderDraft]=useState<{parent:string;name:string;key:number}|null>(null);
  const [modelDraft,setModelDraft]=useState<{parent:string;name:string;key:number}|null>(null);
  const [folderBusy,setFolderBusy]=useState(false);
  const [revealError,setRevealError]=useState('');
  const folderDraftInput=useRef<HTMLInputElement>(null);
  const modelDraftInput=useRef<HTMLInputElement>(null);
  const folderBusyRef=useRef(false);
  const catalog=useRef<HTMLDivElement>(null);
  const [index,setIndex]=useState<SourceIndex>({files:[]}),[loading,setLoading]=useState(true),[error,setError]=useState('');
  const {files,directories}=index;
  const hasFiles=useRef(false);
  const loadingCallback=useRef(onLoadingChange);loadingCallback.current=onLoadingChange;
  useEffect(()=>{loadingCallback.current?.(loading);},[loading]);
  const [query,setQuery]=useState(''),[limit,setLimit]=useState(60),[attempt,setAttempt]=useState(0),[view,setView]=useState<'parts'|'files'>('parts');
  const [gitEntries,setGitEntries]=useState<GitEntry[]>([]);
  const gitProject=useRef(''),git=useMemo(()=>indexGit(gitEntries),[gitEntries]);
  const lazyModels=compact&&compactView==='models';
  const showGit=compact?compactView==='files':view==='files';
  const branchStorage=compact&&workspace?`cadpad.explorer-folders.v1:${compactView}:${workspace}`:'';
  const [branches,setBranches]=useState(()=>branchStorage?readBranches(branchStorage):{});
  const [searchBranches,setSearchBranches]=useState<BranchOverrides>({});
  useEffect(()=>{
    setBranches(branchStorage?readBranches(branchStorage):{});
    setSearchBranches({});
  },[branchStorage,requestId]);
  const key=requestId||workspace||'';
  const catalogEpoch=useSourceCatalogEpoch();
  const location=useSyncExternalStore(subscribe,()=>locations.get(key)||'');
  const go=(path:string)=>{locations.set(key,path);setQuery('');for(const listener of listeners)listener();};
  useEffect(()=>{setQuery('');setLimit(60);},[location]);
  useEffect(()=>{hasFiles.current=false;},[requestId,workspace,revision]);
  useEffect(()=>{
    let active=true;
    if(!hasFiles.current){setLoading(true);setError('');setSourcePath(null);}
    loadSourceIndex(requestId,workspace,revision).then(result=>{if(!active)return;hasFiles.current=true;setIndex(result);setError('');})
      .catch(error=>{if(active)setError(errorText(error));}).finally(()=>{if(active)setLoading(false);});
    return()=>{active=false;};
  },[requestId,workspace,revision,attempt,catalogEpoch]);
  useEffect(()=>{
    if(!workspace)return;
    let active=true;
    const refresh=()=>{void refreshSourceIndex(requestId,workspace,revision).then(()=>{if(active)setError('');}).catch(error=>{if(active)setError(errorText(error));});};
    const close=watchProjectFiles(workspace,refresh,error=>{if(active)setError(errorText(error));});
    return()=>{active=false;close();};
  },[requestId,workspace,revision]);
  useEffect(()=>{
    if(!workspace||!showGit){gitProject.current='';setGitEntries(current=>current.length?[]:current);return;}
    if(gitProject.current!==workspace){gitProject.current=workspace;setGitEntries(current=>current.length?[]:current);}
    if(compact&&!visible)return;
    let active=true,pending=false,again=false;
    const load=()=>{
      if(pending){again=true;return;}pending=true;again=false;
      invoke<unknown>('project_git_status',{workspace}).then(value=>{
        if(!active)return;
        const status=readGitStatus(value);if(!status)return;
        const next=status.repo?status.entries:[];
        setGitEntries(current=>sameEntries(current,next)?current:next);
      }).catch(()=>undefined).finally(()=>{pending=false;if(active&&again)load();});
    };
    load();
    const close=watchProjectFiles(workspace,load);
    return()=>{active=false;close();};
  },[workspace,revision,showGit,compact,visible]);
  useEffect(()=>{setSourcePath(path=>path&&files.some(file=>file.path===path)?path:null);},[files]);
  const highlighted=openingModel??activeModel;
  const scrollToHighlighted=(focus:boolean)=>{
    const root=catalog.current;
    if(!root||!visible)return false;
    const row=root.querySelector<HTMLElement>('[aria-current="true"]');
    // Only scroll the tree's own pane, after the section is actually expanded.
    const pane=root.closest<HTMLElement>('.explorer-section-host');
    if(!row||!pane||!pane.clientHeight)return false;
    const bounds=pane.getBoundingClientRect(),entry=row.getBoundingClientRect();
    const top=bounds.top+pane.clientTop,bottom=top+pane.clientHeight;
    if(focus||entry.top<top||entry.bottom>bottom){
      const delta=(entry.top+entry.bottom)/2-(top+pane.clientHeight/2);
      pane.scrollTop=Math.max(0,pane.scrollTop+delta);
    }
    if(focus)row.focus({preventScroll:true});
    return true;
  };
  useEffect(()=>{
    if(!compact||!highlighted)return;
    const row=catalog.current?.querySelector<HTMLElement>('[aria-current="true"]');
    for(let parent=row?.parentElement;parent&&parent!==catalog.current;parent=parent.parentElement){
      if(parent.hasAttribute('data-manually-collapsed'))return;
      if(parent.tagName==='DETAILS')(parent as HTMLDetailsElement).open=true;
    }
    scrollToHighlighted(false);
  },[compact,compactView,highlighted?.entry,highlighted?.builder,files,filterQuery,visible]);
  const search=(filterQuery??query).trim().toLowerCase();
  const pendingReveal=useRef(false);
  // Runs after every commit so a reveal can wait for cleared collapses to mount the row.
  useEffect(()=>{
    if(!pendingReveal.current)return;
    pendingReveal.current=false;
    scrollToHighlighted(true);
  });
  // Reveal request from the Explorer's scope button: drop manual collapses that hide the
  // active model, then scroll its row into view and focus it (IntelliJ's "Scroll from Source").
  useEffect(()=>{
    if(!compact||!revealToken||!highlighted)return;
    const context=search||JSON.stringify([highlighted.entry,highlighted.builder]);
    const clear=(current:BranchOverrides)=>
      Object.fromEntries(Object.entries(current).filter(([,value])=>value.context!==context||value.open));
    const collapsed=Object.values(search?searchBranches:branches).some(value=>value.context===context&&!value.open);
    if(collapsed){
      if(search)setSearchBranches(clear);
      else setBranches(current=>{
        const next=clear(current);
        if(branchStorage)try{window.localStorage.setItem(branchStorage,JSON.stringify(next));}catch{}
        return next;
      });
      pendingReveal.current=true;
      return;
    }
    scrollToHighlighted(true);
  },[revealToken]);
  const matching=useMemo(()=>search?files.map(file=>({...file,builders:file.builders.filter(builder=>fuzzyMatch(search,`${file.path} ${builder.label} ${file.description}`))}))
    .filter(file=>file.builders.length||fuzzyMatch(search,file.path)):files,[files,search]);
  const legacyFiles=useMemo(()=>{
    const python=files.filter(isLegacyPython);
    return search?python.filter(file=>fuzzyMatch(search,file.path)):python;
  },[files,search]);
  const legacyCallback=useRef(onLegacyFilesChange);legacyCallback.current=onLegacyFilesChange;
  useEffect(()=>{
    legacyCallback.current?.(legacyFiles,path=>setSourcePath(path));
  },[legacyFiles]);
  const groups=useMemo(()=>compact&&showGit?[]:matching.filter(file=>!compact||!isLegacyPython(file)).map(file=>({...file,builders:indexedModels([file]).map(item=>item.builder)})).filter(file=>file.builders.length),[matching,compact,showGit]);
  const selected=groups.find(file=>'file:'+file.path===location||location.startsWith('entry:'+file.path+'#'));
  const activeFolder=compact&&highlighted?highlighted.entry.split('/').slice(0,-1).join('/'):'';
  const folder=selected?selected.path.split('/').slice(0,-1).join('/'):location.startsWith('folder:')?location.slice(7):'';
  const parts=(search?groups:selected?[selected]:[]).flatMap(file=>file.builders.map(builder=>({file,builder}))).filter(item=>!search||fileRank(search,item.file)<2);
  type Tree={folders:Map<string,Tree>;files:SourceFile[];count:number;direct:boolean;reveal:boolean};
  // An exported STL nests under the listed source file it came from. With no listed source
  // (deleted, or hidden by the search) it stays a normal top-level entry.
  const [collapsedExports,setCollapsedExports]=useState<ReadonlySet<string>>(()=>new Set());
  const exportNest=useMemo(()=>{
    const list=showGit?matching:groups;
    const placed=new Set(list.map(file=>file.path));
    const bySource=new Map<string,SourceFile[]>(),nested=new Set<string>();
    for(const file of list){
      const source=file.exported_from?.source;
      if(!source||source===file.path||!placed.has(source))continue;
      nested.add(file.path);
      bySource.set(source,[...(bySource.get(source)??[]),file]);
    }
    return {bySource,nested};
  },[matching,groups,showGit]);
  const tree=useMemo(()=>{
    const root:Tree={folders:new Map(),files:[],count:0,direct:false,reveal:false};
    const ensureFolder=(segments:string[],count=0)=>{
      let node=root;
      node.count+=count;
      const chain=[node];
      for(const segment of segments){
        let child=node.folders.get(segment);
        if(!child){child={folders:new Map(),files:[],count:0,direct:false,reveal:false};node.folders.set(segment,child);}
        node=child;node.count+=count;
        chain.push(node);
      }
      return {node,chain};
    };
    // A folder is a direct hit when its own name (or its own path, not an ancestor's)
    // matches. That opens the branch up to the folder and leaves its contents collapsed.
    const markFolders=(chain:Tree[],segments:string[])=>{
      if(!search)return;
      let prefix='';
      segments.forEach((segment,index)=>{
        prefix=prefix?`${prefix}/${segment}`:segment;
        if(folderRank(search,segment,prefix)>=2)return;
        chain[index+1].direct=true;
        for(const ancestor of chain.slice(0,index+1))ancestor.reveal=true;
      });
    };
    if(lazyModels||showGit){
      for(const path of directories??[]){
        if(!search||fuzzyMatch(search,path)){
          const segments=path.split('/').filter(Boolean);
          markFolders(ensureFolder(segments).chain,segments);
        }
      }
    }
    for(const file of showGit?matching:groups){
      if(exportNest.nested.has(file.path))continue;
      const segments=file.path.split('/').filter(Boolean);segments.pop();
      const {node,chain}=ensureFolder(segments,file.builders.length);
      node.files.push(file);
      markFolders(chain,segments);
      if(search&&fileRank(search,file)<2)for(const ancestor of chain)ancestor.reveal=true;
    }
    return root;
  },[directories,groups,matching,lazyModels,search,showGit,exportNest]);
  const caption=modelCaption;
  const openEntry=(file:SourceFile,builder:Builder,keep=false)=>{
    locations.set(key,'entry:'+file.path+'#'+builder.id);for(const listener of listeners)listener();
    onChoose(file.path,builder.id,keep);
  };
  const reveal=(path:string)=>{
    setFinderMenu(null);
    if(!workspace)return;
    void invoke('reveal_in_finder',{workspace,path}).catch(error=>setRevealError(errorText(error)));
  };
  const branchContext=search||JSON.stringify([highlighted?.entry,highlighted?.builder]);
  const openFolderAncestors=(parent:string)=>{
    if(!parent)return;
    const apply=(current:BranchOverrides)=>{
      const next={...current};
      let prefix='';
      for(const segment of parent.split('/').filter(Boolean)){
        prefix=prefix?`${prefix}/${segment}`:segment;
        next[`folder:${prefix}`]={context:branchContext,open:true};
      }
      return next;
    };
    if(search){setSearchBranches(apply);return;}
    setBranches(current=>{
      const next=apply(current);
      if(branchStorage)try{window.localStorage.setItem(branchStorage,JSON.stringify(next));}catch{}
      return next;
    });
  };
  const draftParent=(path:string,kind:'file'|'folder')=>kind==='folder'?path:path.split('/').slice(0,-1).join('/');
  const takenPaths=()=>{
    const taken=new Set([...(directories??[]),...files.map(file=>file.path)]);
    if(folderDraft)taken.add(folderDraft.parent?`${folderDraft.parent}/${folderDraft.name}`:folderDraft.name);
    if(modelDraft)taken.add(modelPath(modelDraft.parent,modelDraft.name));
    return taken;
  };
  const startNewFolder=(path:string,kind:'file'|'folder')=>{
    setFinderMenu(null);
    setModelDraft(null);
    setRevealError('');
    const parent=draftParent(path,kind);
    const name=unusedFolderName(parent,takenPaths());
    openFolderAncestors(parent);
    setFolderDraft({parent,name,key:Date.now()});
  };
  const startNewModel=(path:string,kind:'file'|'folder')=>{
    setFinderMenu(null);
    setFolderDraft(null);
    setRevealError('');
    const parent=draftParent(path,kind);
    const name=unusedModelName(parent,takenPaths());
    openFolderAncestors(parent);
    setModelDraft({parent,name,key:Date.now()});
  };
  const cancelFolderDraft=()=>{if(!folderBusyRef.current)setFolderDraft(null);};
  const cancelModelDraft=()=>{if(!folderBusyRef.current)setModelDraft(null);};
  const commitFolderDraft=()=>{
    if(!workspace||!folderDraft||folderBusyRef.current)return;
    const name=folderDraft.name.trim();
    if(!name||name.includes('/')||name==='.'||name==='..'){
      setRevealError('Enter a folder name without slashes');
      folderDraftInput.current?.focus();
      folderDraftInput.current?.select();
      return;
    }
    const path=folderDraft.parent?`${folderDraft.parent}/${name}`:name;
    folderBusyRef.current=true;
    setFolderBusy(true);
    setRevealError('');
    void invoke<{path:string}>('create_project_directory',{workspace,path}).then(created=>{
      setIndex(current=>{
        const directories=[...new Set([...(current.directories??[]),created.path])].sort();
        return {...current,directories};
      });
      setFolderDraft(null);
    }).catch(error=>{
      setRevealError(errorText(error));
      folderDraftInput.current?.focus();
      folderDraftInput.current?.select();
    }).finally(()=>{folderBusyRef.current=false;setFolderBusy(false);});
  };
  const commitModelDraft=()=>{
    if(!workspace||!modelDraft||folderBusyRef.current)return;
    const path=modelPath(modelDraft.parent,modelDraft.name),name=modelDisplayName(modelDraft.name);
    const problem=!modelFileName(modelDraft.name)?'Enter a model name with letters or numbers'
      :pathTaken(path,[...(directories??[]),...files.map(file=>file.path)])?`${path} already exists. Choose another name.`:'';
    if(problem){
      setRevealError(problem);
      modelDraftInput.current?.focus();
      modelDraftInput.current?.select();
      return;
    }
    folderBusyRef.current=true;
    setFolderBusy(true);
    setRevealError('');
    void invoke<{path:string}>('create_project_model',{workspace,path,name}).then(created=>{
      setIndex(current=>{
        const nextFiles=current.files.some(file=>file.path===created.path)?current.files
          :[...current.files,{path:created.path,description:'',builders:[],diagnostic:null}].sort((a,b)=>a.path.localeCompare(b.path));
        return {...current,files:nextFiles};
      });
      setModelDraft(null);
      onNewModel?.(created.path);
    }).catch(error=>{
      setRevealError(errorText(error));
      modelDraftInput.current?.focus();
      modelDraftInput.current?.select();
    }).finally(()=>{folderBusyRef.current=false;setFolderBusy(false);});
  };
  const showFinderMenu=(event:React.MouseEvent,path:string,kind:'file'|'folder',model?:HistoryModel)=>{
    if(!workspace||!path)return;
    event.preventDefault();
    event.stopPropagation();
    const x=event.clientX,y=event.clientY;
    setRevealError('');
    const remove=onDeleteModel&&kind==='file'&&/\.(cadpad|py)$/i.test(path)?()=>onDeleteModel(path,model?.name??baseName(path)):undefined;
    if(nativeMenus){
      const history=model&&onModelHistory?()=>onModelHistory(model):undefined;
      void popupFinderMenu(kind==='folder'?()=>startNewModel(path,kind):undefined,kind==='folder'?()=>startNewFolder(path,kind):undefined,()=>reveal(path),history,remove).catch(()=>setFinderMenu({path,kind,x,y,model,remove}));
      return;
    }
    setFinderMenu({path,kind,x,y,model,remove});
  };
  useEffect(()=>{setFinderMenu(null);setFolderDraft(null);setModelDraft(null);setRevealError('');},[workspace]);
  const newItemSeen=useRef(newItem?.token);
  useEffect(()=>{
    if(!newItem||newItemSeen.current===newItem.token)return;
    newItemSeen.current=newItem.token;
    if(newItem.kind==='model')startNewModel('','folder');else startNewFolder('','folder');
  },[newItem?.token]);
  useLayoutEffect(()=>{
    if(!folderDraft)return;
    const input=folderDraftInput.current;if(!input)return;
    input.focus();
    input.select();
  },[folderDraft?.key]);
  useLayoutEffect(()=>{
    if(!modelDraft)return;
    const input=modelDraftInput.current;if(!input)return;
    input.focus();
    input.select();
  },[modelDraft?.key]);
  let current=tree;for(const segment of folder.split('/').filter(Boolean))current=current.folders.get(segment)||current;
  const sortedFolders=(node:Tree,prefix:string)=>[...node.folders].sort(([a],[b])=>search?folderRank(search,a,prefix+a)-folderRank(search,b,prefix+b)||byName(a,b):byName(a,b));
  const sortedFiles=(node:Tree)=>[...node.files].sort((a,b)=>(search?fileRank(search,a)-fileRank(search,b):0)||byName(a.path,b.path));
  const modelRank=(file:SourceFile,builder:Builder)=>!search?1:fuzzyMatch(search,caption(builder))||fuzzyMatch(search,builder.label)||fuzzyMatch(search,baseName(file.path))?0:fileRank(search,file);
  const sortedModels=(node:Tree)=>sortedFiles(node).flatMap(file=>file.builders.map(builder=>({file,builder}))).sort((a,b)=>modelRank(a.file,a.builder)-modelRank(b.file,b.builder)||byName(caption(a.builder),caption(b.builder))||byName(a.file.path,b.file.path)||byName(a.builder.id,b.builder.id));
  const branch=(id:string,automatic:boolean,summary:React.ReactNode,render:(showAll:boolean)=>React.ReactNode,attributes?:React.HTMLAttributes<HTMLElement>)=>{
    const override=(search?searchBranches:branches)[id];
    const manual=override?.context===branchContext;
    const open=manual?override.open:automatic||!!override?.open;
    return <details open={open} data-branch={id} data-manually-collapsed={manual&&!open?'':undefined}>
      <summary {...attributes} onClick={event=>{
        event.preventDefault();
        if(isContextClick(event))return;
        const change={context:branchContext,open:!open};
        if(search){setSearchBranches(current=>({...current,[id]:change}));return;}
        const next={...branches,[id]:change};
        setBranches(next);
        if(branchStorage)try{window.localStorage.setItem(branchStorage,JSON.stringify(next));}catch{}
      }}>{summary}</summary>
      {(open||!lazyModels)&&render(open)}
    </details>;
  };
  /** Drag a file or model onto the assistant to insert an `@path` mention at the caret. */
  const mentionDrag=(paths:string[]):React.HTMLAttributes<HTMLElement>=>({
    draggable:true,
    onDragStart:event=>{
      event.stopPropagation();
      writeMentionDrag(event.dataTransfer,paths);
    },
  });
  /** STLs exported from `file` under this builder. A builder the file no longer lists falls to its first row. */
  const exportChildren=(file:SourceFile,builder:Builder,all=false)=>(exportNest.bySource.get(file.path)??[]).filter(item=>{
    const wanted=item.exported_from!.builder;
    return all||wanted===builder.id||(file.builders[0]?.id===builder.id&&!file.builders.some(other=>other.id===wanted));
  });
  const exportTail=(file:SourceFile,builder:Builder,child:(item:SourceFile)=>React.ReactNode,all=false)=>{
    const items=exportChildren(file,builder,all);
    if(!items.length)return null;
    const key=`${file.path}#${builder.id}`,open=!collapsedExports.has(key);
    return <>
      <button type="button" className="export-toggle" aria-expanded={open} aria-label={`${open?'Hide':'Show'} ${items.length} exported ${items.length===1?'file':'files'} of ${baseName(file.path)}`}
        onClick={()=>setCollapsedExports(current=>{const next=new Set(current);if(!next.delete(key))next.add(key);return next;})}><Icon name="chevron" size={12}/></button>
      {open&&<ul className="export-children" aria-label={`Exported from ${baseName(file.path)}`}>{items.map(child)}</ul>}
    </>;
  };
  const exportedRow=(item:SourceFile)=>{
    const name=baseName(item.path),builder=item.builders[0],drag=mentionDrag([item.path]);
    return <li key={item.path} className="export-child" {...drag} onContextMenu={event=>showFinderMenu(event,item.path,'file',builder&&{entry:item.path,builder:builder.id,name})}>
      <button type="button" {...drag} className="library-part-link" title={item.stale?`${item.path} · source changed since export`:`${item.path} · exported`} disabled={disabled||!builder} onClick={event=>{if(isContextClick(event)||!builder)return;openEntry(item,builder);}}>
        <Icon name="cube" size={13}/><span className="library-model-name">{name}</span>
        <small className="export-hint">exported</small>{item.stale&&<small className="export-stale" role="img" aria-label="Out of date: the source or the STL changed since this export">stale</small>}
      </button>
    </li>;
  };
  const modelTree=(node:Tree,prefix:string,showAll=false)=>{
    const visible:Tree={...node,files:node.files.filter(file=>!search||showAll||fileRank(search,file)<2)};
    const entries=sortedModels(visible);
    const groups=new Map<string,IndexedModel[]>();
    for(const model of entries){
      if(model.builder.kind!=='model_file')continue;
      const stem=model.builder.label.replace(/\.[^.]+$/,'');
      const group=groups.get(stem)??[];
      group.push(model);groups.set(stem,group);
    }
    const row=({file,builder}:IndexedModel)=>{
      const drag=mentionDrag([builder.kind==='model_file'?file.path:`${file.path}#${builder.id}`]);
      const busy=openingModel?.entry===file.path&&openingModel.builder===builder.id;
      return <li key={`${file.path}:${builder.id}`} {...drag} onContextMenu={event=>showFinderMenu(event,file.path,'file',{entry:file.path,builder:builder.id,name:caption(builder)})}><button type="button" {...drag} className="library-part-link" aria-busy={busy||undefined} title={builder.kind==='model_file'?file.path:`${file.path}:${builder.line} · ${builder.label}`} aria-current={highlighted?.entry===file.path&&highlighted.builder===builder.id?'true':undefined} disabled={disabled} onClick={event=>{if(isContextClick(event))return;openEntry(file,builder,event.detail>1);}}><Icon name="cube" size={13}/><span className="library-model-name">{caption(builder)}</span>{!busy&&builder.kind!=='model_file'&&<small className="library-source-file">{file.path.split('/').at(-1)}</small>}{busy&&<span className="tree-loading"><span className="tree-spinner" aria-hidden="true"/><span>Opening…</span></span>}</button>{exportTail(file,builder,exportedRow)}</li>;
    };
    return entries.map(model=>{
      if(model.builder.kind!=='model_file')return row(model);
      const stem=model.builder.label.replace(/\.[^.]+$/,'');
      const group=groups.get(stem)!;
      if(group.length===1)return row(model);
      if(group[0]!==model)return null;
      const selected=group.some(({file,builder})=>highlighted?.entry===file.path&&highlighted.builder===builder.id);
      return <li key={`formats:${stem}`} onContextMenu={event=>showFinderMenu(event,group[0].file.path,'file')}>{branch(`formats:${prefix}${stem}`,!!search||selected,
        <><Icon name="cube" size={13}/><span className="tree-label">{stem}</span></>,()=> <ul>{group.map(row)}</ul>,mentionDrag(group.map(({file})=>file.path)))}</li>;
    });
  };
  const draftRows=(atPrefix:string)=>{
    const rows:React.ReactNode[]=[];
    if(folderDraft&&(folderDraft.parent?`${folderDraft.parent}/`:'')===atPrefix){
      rows.push(<li key="__folder-draft" className="explorer-folder-draft">
        <Icon name="folder" size={14}/>
        <input ref={folderDraftInput} aria-label="New folder name" value={folderDraft.name} disabled={folderBusy}
          onChange={event=>setFolderDraft(current=>current?{...current,name:event.target.value}:null)}
          onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();commitFolderDraft();}if(event.key==='Escape'){event.preventDefault();cancelFolderDraft();}}}
          onBlur={()=>{if(folderBusy)return;if(folderDraft.name.trim())commitFolderDraft();else cancelFolderDraft();}}/>
      </li>);
    }
    if(modelDraft&&(modelDraft.parent?`${modelDraft.parent}/`:'')===atPrefix){
      rows.push(<li key="__model-draft" className="explorer-folder-draft">
        <Icon name="cube" size={13}/>
        <input ref={modelDraftInput} aria-label="New model name" value={modelDraft.name} disabled={folderBusy}
          onChange={event=>setModelDraft(current=>current?{...current,name:event.target.value}:null)}
          onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();commitModelDraft();}if(event.key==='Escape'){event.preventDefault();cancelModelDraft();}}}
          onBlur={()=>{if(folderBusy)return;if(modelDraft.name.trim())commitModelDraft();else cancelModelDraft();}}/>
        <small className="draft-file-name">{modelFileName(modelDraft.name)}</small>
      </li>);
    }
    return rows;
  };
  const fileTree=(node:Tree,prefix='',showAll=false):React.ReactNode=>{
    const folders=sortedFolders(node,prefix).filter(([,child])=>!search||showAll||child.direct||child.reveal);
    const visibleFiles=sortedFiles(node).filter(file=>!search||showAll||fileRank(search,file)<2);
    return <ul>{folders.map(([name,child])=>{
    const path=prefix+name,change=showGit?folderGit(path,git):undefined,mark=gitMark(change);
    const holdsDraft=!!((folderDraft&&(folderDraft.parent===path||folderDraft.parent.startsWith(path+'/')))||(modelDraft&&(modelDraft.parent===path||modelDraft.parent.startsWith(path+'/'))));
    const automatic=search?child.reveal||holdsDraft:holdsDraft||activeFolder===path||activeFolder.startsWith(path+'/')||folder===path||folder.startsWith(path+'/');
    const summary=<><Icon name="folder" size={14}/><span className="tree-label">{name}</span>{mark?<i className="git-dot" aria-hidden="true"/>:null}</>;
    return <li key={name} data-drop-folder={path} onContextMenu={event=>showFinderMenu(event,path,'folder')}>{branch(`folder:${path}`,automatic,summary,childShowAll=>fileTree(child,path+'/',childShowAll),{
      className:mark||undefined,title:change?GIT_LABEL[change]:undefined,'aria-label':change?`${name}, ${GIT_LABEL[change]}`:undefined,
      ...(onReferenceFolder?{draggable:true,onDragStart:event=>{event.dataTransfer.setData(FOLDER_DRAG_TYPE,path);event.dataTransfer.setData('text/plain',path);event.dataTransfer.effectAllowed='copy';}}:{}),
    })}</li>;
  })}{draftRows(prefix)}{lazyModels?modelTree(node,prefix,showAll):visibleFiles.map(file=>{
    const name=file.path.split('/').at(-1)!,change=showGit?fileGit(file.path,git):undefined,mark=gitMark(change),drag=mentionDrag([file.path]);
    return <li key={file.path} {...drag} onContextMenu={event=>showFinderMenu(event,file.path,'file',file.builders[0]?.kind==='model_file'?{entry:file.path,builder:file.builders[0].id,name}:undefined)}>{compact?<button type="button" {...drag} className={`library-file-link${mark?` ${mark}`:''}`} aria-current={activeModel?.entry===file.path?'true':undefined} title={file.path} aria-label={change?`${name}, ${GIT_LABEL[change]}`:undefined} disabled={file.builders[0]?.kind==='model_file'&&disabled} onClick={event=>{if(isContextClick(event))return;const builder=file.builders[0];if(builder?.kind==='model_file')openEntry(file,builder,event.detail>1);else setSourcePath(file.path);}}><Icon name="file" size={14}/><span className="tree-label">{name}</span>{mark?<i className="git-dot" aria-hidden="true"/>:null}</button>:<details open={!!search}><summary {...drag} onClick={event=>{if(isContextClick(event))event.preventDefault();}} className={mark||undefined} title={change?`${file.description} · ${GIT_LABEL[change]}`:file.description} aria-label={change?`${name}, ${GIT_LABEL[change]}`:undefined}><span className="tree-label">{name}</span>{mark?<i className="git-dot" aria-hidden="true"/>:null}</summary>{file.diagnostic&&<p role="status">{file.diagnostic}</p>}<ul>{[...file.builders].sort((a,b)=>byName(a.label,b.label)||byName(a.id,b.id)).map(builder=><li key={builder.id}><button type="button" disabled={disabled||!builder.available} title={builder.reason||`Line ${builder.line}`} onClick={()=>onChoose(file.path,builder.id)}>{builder.label}</button></li>)}</ul></details>}{file.builders[0]&&exportTail(file,file.builders[0],exportedRow,true)}</li>;
  })}</ul>;
  };
  const finderMenuNode=finderMenu&&createPortal(<FinderMenu x={finderMenu.x} y={finderMenu.y} onNewModel={finderMenu.kind==='folder'?()=>startNewModel(finderMenu.path,finderMenu.kind):undefined} onNewFolder={finderMenu.kind==='folder'?()=>startNewFolder(finderMenu.path,finderMenu.kind):undefined} onReveal={()=>reveal(finderMenu.path)} onDismiss={()=>setFinderMenu(null)} onModelHistory={finderMenu.model&&onModelHistory?()=>{const model=finderMenu.model!;setFinderMenu(null);onModelHistory(model);}:undefined} onDelete={finderMenu.remove&&(()=>{const remove=finderMenu.remove!;setFinderMenu(null);remove();})}/>,document.body);
  const revealNotice=!error&&revealError?<p className="explorer-reveal-error" role="alert">{revealError}</p>:null;
  if(compact)return <div ref={catalog} className="source-catalog catalog-compact" aria-busy={loading}>{error?<p role="alert">{error}</p>:<nav aria-label={compactView==='models'?'Indexed models':'Project source files'}>{fileTree(tree)}{!!search&&!tree.files.length&&!tree.folders.size&&<p className="muted" role="status">{compactView==='models'?'No matching models.':'No matching files.'}</p>}</nav>}{revealNotice}{finderMenuNode}{sourcePath&&workspace&&revision&&<SourcePreview workspace={workspace} revision={revision} path={sourcePath} source={files.find(file=>file.path===sourcePath)?.source} onClose={()=>setSourcePath(null)}/>}</div>;
  return <div className="source-catalog">
    <div className="library-toolbar"><div className="catalog-view" role="group" aria-label="Project library view"><button type="button" aria-pressed={view==='parts'} onClick={()=>{setView('parts');setLimit(60);}}>Geometry candidates</button><button type="button" aria-pressed={view==='files'} onClick={()=>setView('files')}>Files</button></div>
    <input type="search" className="explorer-search" aria-label="Search project" placeholder="Search entries…" value={query} onChange={event=>{setQuery(event.target.value);setLimit(60);}}/></div>
    {error&&<p role="alert">{error} <button type="button" onClick={()=>setAttempt(value=>value+1)}>Retry indexing</button></p>}
    {!loading&&!error&&(view==='files'?<div className="catalog-file-tree" aria-label="Project files">{fileTree(tree)}</div>:<>
      <nav className="library-breadcrumbs" aria-label="Library location"><button type="button" onClick={()=>go('')}>Geometry candidates</button>{folder.split('/').filter(Boolean).map((segment,index,array)=><React.Fragment key={index}><span>/</span><button type="button" onClick={()=>go('folder:'+array.slice(0,index+1).join('/'))}>{segment}</button></React.Fragment>)}{selected&&<><span>/</span><span>{title(selected.path.split('/').at(-1)!)}</span></>}</nav>
      <p className="library-inference">Entries are models in this project. Opening one builds its geometry.</p>
      <header className="library-heading"><h2>{search?'Search results':selected?title(selected.path.split('/').at(-1)!):title(folder.split('/').at(-1)||'Geometry candidates')}</h2><p>{search?`${parts.length} matches`:selected?selected.description:`${current.folders.size} folders · ${current.count} geometry candidates`}</p></header>
      {search||selected?<ul className="library-part-list" aria-label="Source entries">{[...parts].sort((a,b)=>modelRank(a.file,a.builder)-modelRank(b.file,b.builder)||byName(caption(a.builder),caption(b.builder))||byName(a.file.path,b.file.path)||byName(a.builder.id,b.builder.id)).slice(0,limit).map(({file,builder})=><li key={`${file.path}:${builder.id}`}><Icon name="cube" size={17}/><div><strong>{caption(builder)}</strong><small>{search?file.path.split('/').at(-1)!:'Geometry candidate'}</small></div><button type="button" disabled={disabled} aria-label={`Open ${caption(builder)}`} onClick={()=>onChoose(file.path,builder.id)}>Open</button></li>)}</ul>:<ul className="library-group-list" aria-label="Source groups">{sortedFolders(current,folder?`${folder}/`:'').map(([name,child])=><li key={name}><button type="button" onClick={()=>go('folder:'+(folder?folder+'/':'')+name)}><Icon name="folder" size={18}/><strong>{title(name)}</strong><small>{child.count} entries</small><span>›</span></button></li>)}{sortedModels(current).map(({file,builder})=><li key={`${file.path}:${builder.id}`}><button type="button" disabled={disabled} title={`${file.path}:${builder.line}`} onClick={()=>openEntry(file,builder)}><Icon name="cube" size={18}/><strong>{caption(builder)}</strong><small>Geometry candidate</small><span>Open</span></button></li>)}</ul>}
      {parts.length>limit&&<button type="button" onClick={()=>setLimit(value=>value+60)}>Show more entries</button>}
      {search&&!parts.length&&<p role="status">No matching entries.</p>}
      {!groups.length&&!search&&<p role="status">No geometry candidates found. Browse Files to inspect the source.</p>}
    </>)}
    {revealNotice}
    {finderMenuNode}
  </div>;
}
