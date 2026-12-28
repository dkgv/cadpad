import React,{useEffect,useId,useLayoutEffect,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Icon,errorText} from './ui';
import {modelThumbnail,thumbnailPath} from './model-thumbnail';
import {StlThumbnail} from './stl-thumbnail';
import {fuzzyScore,fuzzyScoreBest,normalizeFuzzy} from './fuzzy-match';
import {nativeOutputLabel} from './native-catalog';
import {indexedModels,loadSourceIndex,modelCaption,peekSourceIndex,refreshSourceIndex,useSourceCatalogEpoch,type SourceFile} from './source-catalog';

export const EXPORT_FORMATS=['STEP','STL','3MF'] as const;
export type ExportFormat=(typeof EXPORT_FORMATS)[number];
export type ExportGrouping='separate'|'combined';
export type ExportChoice={entry:string;builder:string;name:string};
/** How a model or part compares with the selected diff baseline. */
export type ExportChange='changed'|'new';
export type PlatePart={instanceId:string;name:string;change?:ExportChange};
type DiffBaseGroup='head'|'branch'|'tag'|'commit'|'history'|'recent';
export type ExportDiffBase={id:string;label:string;group:DiffBaseGroup;detail?:string};
export type ExportDiffPart={instance_id:string;name:string;change?:ExportChange};
export type ExportDiffModel={change:ExportChange;parts?:ExportDiffPart[]};
export type ExportDiff={mode:'git'|'history'|'none';base:string|null;bases:ExportDiffBase[];models:Record<string,ExportDiffModel>};
/** `copy` marks a file that was itself exported from another model. */
type ListedModel=ExportChoice&{copy?:boolean;indexedParts?:string[]};

function indexedPartNames(file:SourceFile):string[]{
  const meta=file.native;
  if(!meta)return [];
  const seen=new Set<string>();
  const names:string[]=[];
  const add=(raw?:string)=>{
    const label=raw?.trim();
    if(!label)return;
    const key=normalizeFuzzy(label);
    if(!key||seen.has(key))return;
    seen.add(key);
    names.push(label);
  };
  for(const occ of meta.occurrences??[]){
    add(occ.name?.trim()?occ.name:nativeOutputLabel(occ.id));
  }
  for(const part of meta.part_list??[]){
    add(nativeOutputLabel(part.id,part.name));
  }
  return names;
}

const CHANGE_LABEL:Record<ExportChange,string>={changed:'Changed',new:'New'};

function formatNote(format:ExportFormat,grouping:ExportGrouping){
  if(format==='STEP')return 'Exact CAD surfaces, in millimetres.';
  if(format==='STL')return grouping==='separate'?'One binary STL per part, in millimetres.':'Selected parts merged into one binary STL, in millimetres.';
  return grouping==='separate'?'One 3MF plate with separate objects, in millimetres.':'One 3MF file with selected parts combined into one object.';
}

const modelKey=(model:ExportChoice)=>`${model.entry}\n${model.builder}`;

function validDiff(value:unknown):ExportDiff|null{
  if(!value||typeof value!=='object')return null;
  const candidate=value as Partial<ExportDiff>;
  if(!candidate.mode||candidate.mode==='none'||!Array.isArray(candidate.bases)||!candidate.bases.length)return null;
  return {
    mode:candidate.mode,
    base:typeof candidate.base==='string'?candidate.base:candidate.bases[0].id,
    bases:candidate.bases,
    models:candidate.models&&typeof candidate.models==='object'?candidate.models:{},
  };
}

export function defaultExportFormat(entry?:string):ExportFormat{
  const extension=entry?.split('.').pop()?.toLowerCase();
  if(extension==='stl')return 'STL';
  if(extension==='3mf')return '3MF';
  return 'STEP';
}

function fallbackName(entry:string,builder:string){
  if(builder==='$file')return entry.split('/').pop()||entry;
  return builder.split(':')[0].replace(/_/g,' ').replace(/^./,letter=>letter.toUpperCase());
}

type Folder={path:string;name:string;folders:Folder[];models:ExportChoice[]};

function buildTree(models:ExportChoice[]):Folder{
  const root:Folder={path:'',name:'',folders:[],models:[]};
  for(const model of models){
    const parts=model.entry.split('/').slice(0,-1);
    let node=root,path='';
    for(const part of parts){
      path=path?`${path}/${part}`:part;
      let child=node.folders.find(folder=>folder.name===part);
      if(!child){child={path,name:part,folders:[],models:[]};node.folders.push(child);}
      node=child;
    }
    node.models.push(model);
  }
  const sort=(folder:Folder)=>{
    folder.folders.sort((a,b)=>a.name.localeCompare(b.name));
    folder.models.sort((a,b)=>a.name.localeCompare(b.name)||a.entry.localeCompare(b.entry));
    folder.folders.forEach(sort);
  };
  sort(root);
  return root;
}

function folderPaths(folder:Folder,paths=new Set<string>()){
  for(const child of folder.folders){paths.add(child.path);folderPaths(child,paths);}
  return paths;
}

/** Puts the focused model row inside the list pane. The dialog itself does not scroll. */
export function scrollExportList(pane:HTMLElement|null){
  const row=pane?.querySelector<HTMLElement>('[data-export-focused="true"]');
  if(!pane||!row)return false;
  const height=pane.clientHeight;
  if(!height){
    row.scrollIntoView({block:'nearest'});
    return true;
  }
  const bounds=pane.getBoundingClientRect(),entry=row.getBoundingClientRect();
  const top=bounds.top+pane.clientTop,bottom=top+height;
  if(entry.top<top||entry.bottom>bottom){
    const delta=(entry.top+entry.bottom)/2-(top+height/2);
    pane.scrollTop=Math.max(0,pane.scrollTop+delta);
  }
  return true;
}

/** Folders that contain the open model. Empty when nothing is open, so the tree stays collapsed. */
export function openFolderPaths(entry?:string){
  const paths=new Set<string>();
  if(!entry)return paths;
  let path='';
  for(const part of entry.split('/').slice(0,-1)){
    if(!part)continue;
    path=path?`${path}/${part}`:part;
    paths.add(path);
  }
  return paths;
}

export type ExportProgress={done:number;total:number};
export type ExportSeedItem={entry:string;builder:string;parts?:string[]};
export type ExportSeed={token:number;items:ExportSeedItem[];format?:ExportFormat};

/** What was selected when Export last closed, by workspace. Outlives the dialog, which remounts when the app layout changes. */
const savedSelections=new Map<string,ExportSeedItem[]>();

export function ExportDialog({open,workspace,revision,currentEntry,currentBuilder,canvasParts,initialFormat,seed,busy,cancelling,status,progress,failure,loadParts,onClose,onCancelExport,onExport}:{
  open:boolean;workspace:string;revision:string;currentEntry?:string;currentBuilder?:string;canvasParts?:string[];initialFormat?:ExportFormat;seed?:ExportSeed;busy?:boolean;cancelling?:boolean;status?:string;progress?:ExportProgress|null;failure?:string;
  loadParts?:(model:ExportChoice)=>Promise<PlatePart[]>;
  onClose:()=>void;onCancelExport?:()=>void;onExport:(models:ExportChoice[],format:ExportFormat,picks:Record<string,string[]>,grouping:ExportGrouping,onSuccess:()=>void)=>void;
}){
  const [query,setQuery]=useState('');
  const [models,setModels]=useState<ListedModel[]>([]);
  // Null when no diff baseline is available (e.g. unsaved workspace).
  const [diff,setDiff]=useState<ExportDiff|null>(null);
  const [selectedBase,setSelectedBase]=useState('');
  const [diffLoading,setDiffLoading]=useState(false);
  const [filters,setFilters]=useState<Set<ExportChange>>(()=>new Set());
  const [loading,setLoading]=useState(false);
  const [error,setError]=useState('');
  const [selected,setSelected]=useState<Set<string>>(()=>new Set());
  const [focused,setFocused]=useState('');
  const [focusedPart,setFocusedPart]=useState('');
  const [format,setFormat]=useState<ExportFormat>('STEP');
  const [grouping,setGrouping]=useState<ExportGrouping>('separate');
  const [expanded,setExpanded]=useState<Set<string>>(()=>new Set());
  const [partCatalog,setPartCatalog]=useState<Map<string,PlatePart[]>>(()=>new Map());
  const [partErrors,setPartErrors]=useState<Map<string,string>>(()=>new Map());
  // Only partial picks are stored: a selected model without an entry is exported whole.
  const [picks,setPicks]=useState<Map<string,Set<string>>>(()=>new Map());
  // A part or diff load that outlives its dialog opening or baseline switch is dropped.
  const partsTick=useRef(0),partsInFlight=useRef(new Set<string>()),diffTick=useRef(0);
  const popup=useRef<HTMLDivElement>(null),list=useRef<HTMLDivElement>(null),input=useRef<HTMLInputElement>(null),seeded=useRef(false),appliedSeedToken=useRef<number|null>(null),seedRef=useRef(seed);
  seedRef.current=seed;
  // The workspace whose selection the user changed in this opening. An untouched default is not saved.
  const editedIn=useRef<string|null>(null);
  const [restored,setRestored]=useState<ExportSeed>();
  const openSeed=seed??restored;
  // The previous tree is still mounted on the first frame of a reopen, before this opening's index arrives.
  const prevOpen=useRef<boolean|null>(null),openTick=useRef(0);
  if(prevOpen.current!==open){if(open)openTick.current+=1;prevOpen.current=open;}
  const [settledTick,setSettledTick]=useState(0);
  const titleId=useId();
  const catalogEpoch=useSourceCatalogEpoch();
  const close=useRef(onClose);close.current=onClose;
  function listedFromFiles(result:{files:SourceFile[]}){
    const listed:ListedModel[]=indexedModels(result.files).map(({file,builder})=>{
      const indexedParts=indexedPartNames(file);
      return {entry:file.path,builder:builder.id,name:modelCaption(builder),copy:!!file.exported_from,...(indexedParts.length?{indexedParts}:{})};
    });
    if(currentEntry&&currentBuilder&&!listed.some(model=>model.entry===currentEntry&&model.builder===currentBuilder)){
      listed.unshift({entry:currentEntry,builder:currentBuilder,name:fallbackName(currentEntry,currentBuilder)});
    }
    return listed;
  }
  function applySeed(listedModels:ListedModel[],nextSeed:ExportSeed,activeDiff:ExportDiff|null,knownParts:Map<string,PlatePart[]>){
    seeded.current=true;
    appliedSeedToken.current=nextSeed.token;
    setQuery('');
    setFilters(new Set());
    const nextSelected=new Set<string>();
    const nextPicks=new Map<string,Set<string>>();
    const nextExpanded=new Set<string>();
    const toFetch:ListedModel[]=[];
    let firstMatched:ListedModel|undefined;
    let firstItem:ExportSeedItem|undefined;
    const hasActiveDiff=!!activeDiff&&activeDiff.bases.length>0;
    for(const item of nextSeed.items){
      const model=listedModels.find(candidate=>candidate.entry===item.entry&&candidate.builder===item.builder);
      if(!model)continue;
      if(!firstMatched){firstMatched=model;firstItem=item;}
      const key=modelKey(model);
      nextSelected.add(key);
      if(item.parts&&item.parts.length>0){
        nextExpanded.add(key);
        const precomputed=hasActiveDiff&&!model.copy?activeDiff?.models[model.entry]?.parts:undefined;
        const known=precomputed?precomputed.map(part=>({instanceId:part.instance_id,name:part.name})):knownParts.get(key);
        if(!known)toFetch.push(model);
        const pick=new Set(item.parts);
        if(!known||known.some(part=>!pick.has(part.instanceId)))nextPicks.set(key,pick);
      }
    }
    setSelected(nextSelected);
    setPicks(nextPicks);
    setExpanded(nextExpanded);
    setFormat(nextSeed.format??initialFormat??defaultExportFormat(firstMatched?.entry??currentEntry));
    setFocused(firstMatched?modelKey(firstMatched):(listedModels[0]?modelKey(listedModels[0]):''));
    setFocusedPart(firstItem?.parts?.length?firstItem.parts[0]:'');
    for(const model of toFetch)fetchParts(model);
  }
  function resetParts(){
    partsTick.current+=1;partsInFlight.current.clear();
    setExpanded(new Set());setPartCatalog(new Map());setPartErrors(new Map());setFocusedPart('');
  }
  useEffect(()=>{
    if(open)return;
    // Saved as shown: the filter is reset on close, so parts it hid must not come back selected.
    if(editedIn.current!==null){
      const items=selectedModels.map(model=>{
        const pick=effectivePick(modelKey(model));
        return {entry:model.entry,builder:model.builder,...(pick?{parts:[...pick]}:{})};
      });
      if(items.length)savedSelections.set(editedIn.current,items);else savedSelections.delete(editedIn.current);
      editedIn.current=null;
    }
    setRestored(undefined);
    seeded.current=false;appliedSeedToken.current=null;diffTick.current+=1;
    resetParts();setPicks(new Map());setFilters(new Set());setDiff(null);setSelectedBase('');setDiffLoading(false);setGrouping('separate');
  },[open]);
  // Picks survive a rebuild: dropping them would turn a partial export into a whole one.
  useEffect(()=>{resetParts();},[workspace,revision]);
  useEffect(()=>{
    if(!open)return;
    let active=true;
    const tick=++diffTick.current;
    const initialSeed=seedRef.current;
    const applyIndex=(result:{files:SourceFile[]})=>{
      const listed=listedFromFiles(result);
      setModels(listed);
      const pendingSeed=seedRef.current;
      if(pendingSeed&&appliedSeedToken.current!==pendingSeed.token){
        applySeed(listed,pendingSeed,null,new Map());
      }else if(!seeded.current){
        seeded.current=true;
        const previousItems=savedSelections.get(workspace);
        const saved=(previousItems??[]).filter(item=>listed.some(model=>model.entry===item.entry&&model.builder===item.builder));
        const current=currentEntry&&currentBuilder?listed.find(model=>model.entry===currentEntry&&model.builder===currentBuilder):undefined;
        const key=current?modelKey(current):'';
        // An empty saved list means export completed. Focus the model without checking it.
        setSelected(key&&previousItems?.length!==0?new Set([key]):new Set());
        setFocused(key||(listed[0]?modelKey(listed[0]):''));
        setFocusedPart('');
        setFormat(initialFormat??defaultExportFormat(current?.entry??currentEntry));
        // Snapshot only on open so canvas updates cannot overwrite dialog edits.
        const items=current&&canvasParts?.length
          ?[{entry:current.entry,builder:current.builder,parts:canvasParts}]
          :saved;
        if(items.length){
          const previous:ExportSeed={token:-openTick.current,items};
          setRestored(previous);
          applySeed(listed,previous,null,new Map());
        }
      }
      setSettledTick(openTick.current);
      setLoading(false);
    };
    setQuery('');setError('');setDiffLoading(false);
    if(initialSeed&&appliedSeedToken.current!==initialSeed.token){
      setLoading(true);
      refreshSourceIndex(undefined,workspace,revision).then(result=>{
        if(active)applyIndex(result);
      }).catch(value=>{
        if(active){setError(errorText(value));setSettledTick(openTick.current);setLoading(false);}
      });
    }else{
      const cached=peekSourceIndex(undefined,workspace,revision);
      if(cached)applyIndex(cached);
      else{
        setLoading(true);
        loadSourceIndex(undefined,workspace,revision).then(result=>{
          if(active)applyIndex(result);
        }).catch(value=>{
          if(active){setError(errorText(value));setSettledTick(openTick.current);setLoading(false);}
        });
      }
    }
    // Load the diff independently so opening Export never waits behind it.
    invoke<unknown>('export_diff',{workspace}).then(validDiff).catch(()=>null).then(nextDiff=>{
      if(!active||tick!==diffTick.current)return;
      setDiff(nextDiff);
      setSelectedBase(nextDiff?.base??'');
    });
    return()=>{active=false;};
  },[open,workspace,revision,catalogEpoch,currentEntry,currentBuilder,initialFormat]);
  // Apply a new assistant seed immediately when Export is already open.
  useEffect(()=>{
    if(!open||loading||!seed||appliedSeedToken.current===seed.token)return;
    const allPresent=seed.items.every(item=>models.some(model=>model.entry===item.entry&&model.builder===item.builder));
    if(allPresent){applySeed(models,seed,diff,partCatalog);return;}
    let active=true;
    refreshSourceIndex(undefined,workspace,revision).then(result=>{
      if(!active||appliedSeedToken.current===seed.token)return;
      const listed=listedFromFiles(result);
      setModels(listed);
      applySeed(listed,seed,diff,partCatalog);
    }).catch(value=>{if(active)setError(errorText(value));});
    return()=>{active=false;};
  },[open,loading,seed?.token]);
  function changeBase(nextBase:string){
    if(busy||!nextBase||nextBase===selectedBase)return;
    setSelectedBase(nextBase);
    setDiffLoading(true);
    const tick=++diffTick.current;
    invoke<unknown>('export_diff',{workspace,base:nextBase}).then(validDiff).catch(()=>null).then(nextDiff=>{
      if(tick!==diffTick.current)return;
      setDiffLoading(false);
      if(!nextDiff)return;
      setDiff(nextDiff);
      setSelectedBase(nextDiff.base??nextBase);
    });
  }
  const stopExport=useRef(onCancelExport);stopExport.current=onCancelExport;
  useEffect(()=>{
    if(!open)return;
    input.current?.focus();
    const escape=(event:KeyboardEvent)=>{
      if(event.key!=='Escape')return;
      event.preventDefault();event.stopPropagation();
      if(busy){if(!cancelling)stopExport.current?.();return;}
      close.current();
    };
    document.addEventListener('keydown',escape,true);
    return()=>document.removeEventListener('keydown',escape,true);
  },[open,busy,cancelling]);
  const currentKey=currentEntry&&currentBuilder?`${currentEntry}\n${currentBuilder}`:'';
  const seedFocusKey=openSeed?.items[0]?`${openSeed.items[0].entry}\n${openSeed.items[0].builder}`:'';
  const focusTargetKey=openSeed?seedFocusKey:currentKey;
  // Loading clears the tree. Scroll only after this opening's index has rendered the focused model.
  useLayoutEffect(()=>{
    if(!open||loading||settledTick!==openTick.current||!focusTargetKey||focused!==focusTargetKey)return;
    scrollExportList(list.current);
  },[open,loading,settledTick,focused,focusTargetKey,query,models.length,openSeed?.token]);
  const search=normalizeFuzzy(query);
  const hasDiff=!!diff&&diff.bases.length>0;
  const filtering=hasDiff&&filters.size>0;
  const activeBaseLabel=diff?.bases.find(item=>item.id===(selectedBase||diff.base))?.label??diff?.bases[0]?.label??'baseline';
  const modelByKey=useMemo(()=>new Map(models.map(model=>[modelKey(model),model])),[models]);
  function precomputedParts(model:ListedModel):PlatePart[]|undefined{
    if(!hasDiff||model.copy)return undefined;
    const raw=diff?.models[model.entry]?.parts;
    if(!raw)return undefined;
    return raw.map(part=>({instanceId:part.instance_id,name:part.name,...(part.change?{change:part.change}:{})}));
  }
  function partsFor(model:ListedModel):PlatePart[]|undefined{
    return precomputedParts(model)??partCatalog.get(modelKey(model));
  }
  function modelChange(model:ListedModel):ExportChange|undefined{
    if(!hasDiff||model.copy)return undefined;
    const entry=diff?.models[model.entry];
    if(!entry)return undefined;
    if(entry.change==='new')return 'new';
    return 'changed';
  }
  /** A changed model matches "New" too when a part was added to it. */
  function hasChange(model:ListedModel,change:ExportChange){
    if(!hasDiff||model.copy)return false;
    const entry=diff?.models[model.entry];
    if(!entry)return false;
    if(entry.change==='new')return change==='new';
    const parts=precomputedParts(model);
    if(parts&&parts.some(part=>part.change))return parts.some(part=>part.change===change);
    return change==='changed';
  }
  const listed=useMemo(()=>filtering?models.filter(model=>[...filters].some(change=>hasChange(model,change))):models,[models,filtering,filters,diff]);
  /** Parts of a model that the filter shows, or undefined for all of them. */
  function shownParts(key:string,model?:ListedModel){
    const target=model??modelByKey.get(key);
    const parts=filtering&&target?partsFor(target):undefined;
    if(!parts||!parts.some(part=>part.change!==undefined))return undefined;
    const shown=parts.filter(part=>part.change&&filters.has(part.change));
    return shown.length<parts.length?shown:undefined;
  }
  const searchResults=useMemo(()=>{
    const partMatches=new Map<string,{parts?:PlatePart[];labels:string[]}>();
    if(!search)return {visible:listed,partMatches};
    const scored:Array<{model:ListedModel;score:number}>=[];
    for(const model of listed){
      const key=modelKey(model);
      const modelScore=fuzzyScoreBest(search,[model.name,model.entry]);
      if(modelScore!==null){
        scored.push({model,score:modelScore});
        continue;
      }
      const context=`${model.name} ${model.entry}`;
      const loaded=partsFor(model);
      let bestPartScore:number|null=null;
      if(loaded){
        const candidates=shownParts(key,model)??loaded;
        const matched:PlatePart[]=[];
        for(const part of candidates){
          const label=part.name||part.instanceId;
          const fields=part.name&&part.name!==part.instanceId?[part.name,part.instanceId]:[label];
          const score=fuzzyScoreBest(search,fields)??fuzzyScore(search,{label,detail:context});
          if(score===null)continue;
          matched.push(part);
          if(bestPartScore===null||score<bestPartScore)bestPartScore=score;
        }
        if(matched.length){
          partMatches.set(key,{parts:matched,labels:matched.map(part=>part.name||part.instanceId)});
          scored.push({model,score:bestPartScore!+20_000_000_000});
        }
      }else if(model.indexedParts?.length){
        const labels:string[]=[];
        for(const partName of model.indexedParts){
          const score=fuzzyScore(search,partName)??fuzzyScore(search,{label:partName,detail:context});
          if(score===null)continue;
          labels.push(partName);
          if(bestPartScore===null||score<bestPartScore)bestPartScore=score;
        }
        if(labels.length){
          partMatches.set(key,{labels});
          scored.push({model,score:bestPartScore!+20_000_000_000});
        }
      }
    }
    scored.sort((a,b)=>a.score-b.score);
    return {visible:scored.map(({model})=>model),partMatches};
  },[listed,search,diff,partCatalog,filtering,filters]);
  const {visible,partMatches}=searchResults;
  const tree=useMemo(()=>buildTree(search?[]:listed),[listed,search]);
  const openPaths=useMemo(()=>{
    if(filtering)return folderPaths(tree);
    if(openSeed){
      const paths=new Set<string>();
      for(const item of openSeed.items)for(const path of openFolderPaths(item.entry))paths.add(path);
      return paths;
    }
    return openFolderPaths(currentEntry);
  },[filtering,tree,openSeed,currentEntry]);
  const focusedModel=models.find(model=>modelKey(model)===focused);
  const focusedPartItem=focusedModel&&focusedPart
    ?partsFor(focusedModel)?.find(part=>part.instanceId===focusedPart)
    :undefined;
  const visibleKeys=visible.map(modelKey);
  // Automatically reveal matching parts on models that have a partial diff under an active filter,
  // or that matched the current search only through their loaded parts.
  useEffect(()=>{
    const toExpand:string[]=[];
    if(filtering){
      for(const model of listed){
        const key=modelKey(model);
        if(shownParts(key,model))toExpand.push(key);
      }
    }
    if(search){
      for(const [key,match] of partMatches){
        if(match.parts?.length)toExpand.push(key);
      }
    }
    if(!toExpand.length)return;
    setExpanded(current=>{
      let next:Set<string>|null=null;
      for(const key of toExpand){
        if(!current.has(key)){if(!next)next=new Set(current);next.add(key);}
      }
      return next??current;
    });
  },[filtering,filters,listed,diff,partCatalog,search,partMatches]);
  /** What an export takes from a selected model: undefined for all of it. The filter leaves out the parts it hides. */
  function effectivePick(key:string){
    const pick=picks.get(key),shown=shownParts(key);
    if(!shown)return pick;
    return new Set(shown.map(part=>part.instanceId).filter(id=>!pick||pick.has(id)));
  }
  function isSelected(key:string){return selected.has(key)&&effectivePick(key)?.size!==0;}
  function isWhole(key:string){
    const pick=effectivePick(key);
    return isSelected(key)&&(!pick||pick.size===shownParts(key)?.length);
  }
  const selectedVisible=visibleKeys.filter(isSelected).length;
  function setPick(key:string,pick?:Set<string>){
    setPicks(current=>{
      const next=new Map(current);
      if(pick)next.set(key,pick);else next.delete(key);
      return next;
    });
  }
  function toggle(key:string){
    if(busy)return;
    editedIn.current=workspace;
    setFocused(key);
    setFocusedPart('');
    const whole=isWhole(key);
    setPick(key);
    setSelected(current=>{
      const next=new Set(current);
      if(whole)next.delete(key);else next.add(key);
      return next;
    });
  }
  function toggleVisible(){
    if(busy||!visibleKeys.length)return;
    editedIn.current=workspace;
    const clear=selectedVisible===visibleKeys.length;
    setPicks(current=>{
      const next=new Map(current);
      for(const key of visibleKeys)next.delete(key);
      return next;
    });
    setSelected(current=>{
      const next=new Set(current);
      for(const key of visibleKeys){if(clear)next.delete(key);else next.add(key);}
      return next;
    });
  }
  function togglePart(model:ListedModel,instanceId:string){
    if(busy)return;
    editedIn.current=workspace;
    const key=modelKey(model);
    setFocused(key);
    setFocusedPart(instanceId);
    const all=partsFor(model)?.map(part=>part.instanceId)??[];
    const taken=effectivePick(key);
    const pick=new Set(selected.has(key)?all.filter(id=>taken?.has(id)??true):[]);
    if(pick.has(instanceId))pick.delete(instanceId);else pick.add(instanceId);
    setPick(key,pick.size&&pick.size<all.length?pick:undefined);
    setSelected(current=>{
      const next=new Set(current);
      if(pick.size)next.add(key);else next.delete(key);
      return next;
    });
  }
  function toggleParts(model:ListedModel){
    if(busy)return;
    const key=modelKey(model),opening=!expanded.has(key);
    setExpanded(current=>{
      const next=new Set(current);
      if(opening)next.add(key);else next.delete(key);
      return next;
    });
    if(opening&&!partsFor(model))fetchParts(model);
  }
  /** Loading may build the model, so it happens only for a row the user opens without precomputed diff parts. */
  function fetchParts(model:ExportChoice){
    const key=modelKey(model);
    if(!loadParts||partCatalog.has(key)||partsInFlight.current.has(key))return;
    const tick=partsTick.current;
    partsInFlight.current.add(key);
    setPartErrors(current=>{const next=new Map(current);next.delete(key);return next;});
    Promise.resolve().then(()=>loadParts(model)).then(parts=>{
      if(tick!==partsTick.current)return;
      partsInFlight.current.delete(key);
      setPartCatalog(current=>new Map(current).set(key,parts));
    }).catch(value=>{
      if(tick!==partsTick.current)return;
      partsInFlight.current.delete(key);
      setPartErrors(current=>new Map(current).set(key,errorText(value)));
    });
  }
  // A model the filter hides is not exported.
  const selectedModels=listed.filter(model=>isSelected(modelKey(model)));
  const pickedParts=selectedModels.reduce((total,model)=>total+(effectivePick(modelKey(model))?.size??0),0);
  function confirm(){
    if(busy||!selectedModels.length)return;
    const partial:Record<string,string[]>={};
    for(const model of selectedModels){
      const key=modelKey(model);
      const pick=effectivePick(key);
      if(pick)partial[key]=[...pick];
    }
    onExport(selectedModels,format,partial,grouping,()=>{
      // Prevent the close effect from saving the just-exported picks again.
      editedIn.current=null;
      savedSelections.set(workspace,[]);
    });
  }
  if(!open)return null;
  const changeLabel=(change:ExportChange|undefined,title:string)=>change&&<small className={`export-change is-${change}`} title={title}>{CHANGE_LABEL[change]}</small>;
  function toggleFilter(change:ExportChange){
    setFilters(current=>{
      const next=new Set(current);
      if(!next.delete(change))next.add(change);
      return next;
    });
  }
  const renderBaseOptions=(bases:ExportDiffBase[])=>{
    const head=bases.filter(item=>item.group==='head');
    const branches=bases.filter(item=>item.group==='branch');
    const tags=bases.filter(item=>item.group==='tag');
    const commits=bases.filter(item=>item.group==='commit');
    const history=bases.filter(item=>item.group==='history');
    const recent=bases.filter(item=>item.group==='recent');
    const option=(item:ExportDiffBase)=><option key={item.id} value={item.id}>{item.label}</option>;
    return <>
      {head.map(option)}
      {history[0]&&option(history[0])}
      {!!branches.length&&<optgroup label="Branches">{branches.map(option)}</optgroup>}
      {!!tags.length&&<optgroup label="Tags">{tags.map(option)}</optgroup>}
      {!!commits.length&&<optgroup label="Recent commits">{commits.map(option)}</optgroup>}
      {history.length>1&&<optgroup label="Snapshots">{history.slice(1).map(option)}</optgroup>}
      {!!recent.length&&<optgroup label="Modified recently">{recent.map(option)}</optgroup>}
    </>;
  };
  const row=(model:ListedModel)=>{
    const key=modelKey(model);
    const on=isSelected(key),pick=effectivePick(key),partial=on&&!!pick;
    const change=modelChange(model);
    const parts=partsFor(model),canExpand=!!loadParts||!!parts;
    const isOpen=canExpand&&expanded.has(key),partsError=partErrors.get(key);
    const partMatch=search?partMatches.get(key):undefined;
    const displayedParts=parts?(partMatch?.parts?.length?partMatch.parts:(shownParts(key,model)??parts)):undefined;
    const modelFocused=focused===key&&!focusedPart;
    return <li key={key}>
      <div className={`export-row${modelFocused?' is-focused':''}`}>
        {canExpand?<button type="button" className="export-row-expand" aria-expanded={isOpen} aria-label={`${isOpen?'Hide':'Show'} parts of ${model.name}`} disabled={busy} onClick={()=>toggleParts(model)}><Icon name="chevron" size={11}/></button>:<span className="export-row-expand"/>}
        <input type="checkbox" ref={node=>{if(node)node.indeterminate=partial;}} checked={on&&!partial} disabled={busy} aria-label={`Include ${model.name}`} onChange={()=>toggle(key)}/>
        <button type="button" className="export-row-main" data-export-focused={modelFocused?'true':undefined} disabled={busy} onClick={()=>{setFocused(key);setFocusedPart('');}}>
          {modelThumbnail(model.entry,model.builder,workspace)}
          <span className="quick-model-copy"><strong>{model.name}</strong><small>{model.entry}</small></span>
          {!isOpen&&partMatch?.labels.length?<small className="library-part-match" title={`Matching parts: ${partMatch.labels.join(', ')}`}>{partMatch.labels.slice(0,2).join(', ')}{partMatch.labels.length>2?` +${partMatch.labels.length-2}`:''}</small>:null}
          {changeLabel(change,change==='changed'?`Changed compared to ${activeBaseLabel}`:`Added compared to ${activeBaseLabel}`)}
        </button>
      </div>
      {isOpen&&<div className="export-parts">
        {displayedParts?<ul aria-label={`Parts of ${model.name}`}>{displayedParts.map(part=>{
          const label=part.name||part.instanceId;
          const partFocused=focused===key&&focusedPart===part.instanceId;
          return <li key={part.instanceId}>
            <div className={`export-part-row${partFocused?' is-focused':''}`}>
              <input type="checkbox" checked={on&&(!pick||pick.has(part.instanceId))} disabled={busy} aria-label={`Include ${label} from ${model.name}`} onChange={()=>togglePart(model,part.instanceId)}/>
              <button type="button" className="export-part-main" data-export-focused={partFocused?'true':undefined} disabled={busy} onClick={()=>{setFocused(key);setFocusedPart(part.instanceId);}}>
                {modelThumbnail(model.entry,model.builder,workspace,part.instanceId)}
                <span>{label}</span>
                {hasDiff&&changeLabel(part.change,part.change==='changed'?`Changed compared to ${activeBaseLabel}`:`Added compared to ${activeBaseLabel}`)}
              </button>
            </div>
          </li>;
        })}</ul>
        :partsError?<p role="alert">{partsError}</p>
        :<p role="status">Loading parts…</p>}
      </div>}
    </li>;
  };
  return createPortal(<div className="export-dialog-backdrop" role="presentation" onMouseDown={event=>{if(!busy&&event.target===event.currentTarget)onClose();}}>
    <div ref={popup} className="export-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <h2 id={titleId}>Export</h2>
        <button type="button" className="icon-button" aria-label="Close export" disabled={busy} onClick={onClose}><Icon name="close" size={16}/></button>
      </header>
      <div className="export-dialog-body">
        <section className="export-browser" aria-label="Models to export">
          <div className="export-search"><Icon name="search" size={15}/><input ref={input} type="search" autoCorrect="off" autoComplete="off" autoCapitalize="off" spellCheck={false} aria-label="Search models" placeholder="Search models…" value={query} disabled={busy} onChange={event=>setQuery(event.target.value)} onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();confirm();}}}/></div>
          {hasDiff&&!loading&&<div className="export-filter" role="group" aria-label="Filter by changes">
            <select className="export-diff-base" aria-label="Compare changes against" value={selectedBase||diff!.base||diff!.bases[0].id} disabled={busy||diffLoading} onChange={event=>changeBase(event.target.value)}>
              {renderBaseOptions(diff!.bases)}
            </select>
            {(['changed','new'] as const).map(change=>{
              const count=models.filter(model=>hasChange(model,change)).length,on=filters.has(change);
              return <button key={change} type="button" aria-pressed={on} disabled={busy||diffLoading||(!count&&!on)} onClick={()=>toggleFilter(change)}>{CHANGE_LABEL[change]} ({count})</button>;
            })}
            {diffLoading&&<span role="status">Comparing…</span>}
          </div>}
          <div className="export-browser-tools">
            <span>{selectedModels.length===1?'1 model':`${selectedModels.length} models`}{pickedParts>0&&`, ${pickedParts===1?'1 part':`${pickedParts} parts`} picked`}</span>
            <button type="button" disabled={busy||!visibleKeys.length} onClick={toggleVisible}>{visibleKeys.length>0&&selectedVisible===visibleKeys.length?'Clear':'Select all'}</button>
          </div>
          <div ref={list} className="export-list" aria-busy={loading}>
            {loading&&<p className="export-empty" role="status">Indexing project models…</p>}
            {error&&<p className="export-empty" role="alert">{error}</p>}
            {!loading&&!error&&!!search&&<ul className="export-tree" aria-label="Matching models">{visible.map(row)}{!visible.length&&<li><p className="export-empty" role="status">No matching models</p></li>}</ul>}
            {!loading&&!error&&!search&&(listed.length
              ?<ul className="export-tree" aria-label="Project models"><ExportFolder key={`${filtering?'filtered':'all'}:${openSeed?.token??0}`} folder={tree} row={row} openPaths={openPaths}/></ul>
              :<p className="export-empty" role="status">{filtering?'No models match this filter':'No models found in this project'}</p>)}
          </div>
        </section>
        <aside className="export-preview" aria-label="Model preview">
          {focusedModel?<>
            <div className="export-preview-stage">
              <StlThumbnail workspace={workspace} path={thumbnailPath(focusedModel.entry,focusedModel.builder,focusedPartItem?.instanceId)} pixels={256} priority fallback={<Icon name="cube" size={42}/>} loading={<span className="model-opening-spinner"/>}/>
            </div>
            <strong>{focusedPartItem?(focusedPartItem.name||focusedPartItem.instanceId):focusedModel.name}</strong>
            <small>{focusedPartItem?`${focusedModel.name} · ${focusedModel.entry}`:focusedModel.entry}</small>
            {!focusedPartItem&&format==='STEP'&&focusedModel.entry.toLowerCase().endsWith('.stl')&&<p>STEP rebuilds CAD surfaces from this mesh. STL or 3MF keeps the triangles.</p>}
          </>:<p className="export-empty">Select a model to preview it.</p>}
        </aside>
      </div>
      {failure&&!busy&&<div className="export-failure-banner export-failure" role="alert"><span>{failure}</span></div>}
      <footer>
        <div className="export-footer-options">
          <div className="export-options-row">
            <div className="export-formats" role="radiogroup" aria-label="Export format">
              {EXPORT_FORMATS.map(item=><button key={item} type="button" role="radio" aria-checked={format===item} disabled={busy} className={format===item?'is-selected':''} onClick={()=>setFormat(item)}>{item}</button>)}
            </div>
            {format!=='STEP'&&<div className="export-grouping" role="radiogroup" aria-label={format==='3MF'?'3MF object grouping':'STL file grouping'}>
              <button type="button" role="radio" aria-checked={grouping==='separate'} disabled={busy} className={grouping==='separate'?'is-selected':''} onClick={()=>setGrouping('separate')}>{format==='3MF'?'Separate objects':'Separate files'}</button>
              <button type="button" role="radio" aria-checked={grouping==='combined'} disabled={busy} className={grouping==='combined'?'is-selected':''} onClick={()=>setGrouping('combined')}>{format==='3MF'?'Combined object':'Combined file'}</button>
            </div>}
          </div>
          <span className="export-format-note">{formatNote(format,grouping)}</span>
        </div>
        <div className="export-actions">
          {busy&&<div className="export-progress" role="status" aria-live="polite">
            <div className="export-progress-track" aria-hidden="true">
              <span className={progress&&progress.total>0?'':'is-indeterminate'} style={progress&&progress.total>0?{width:`${Math.max(4,Math.min(100,Math.round(100*progress.done/progress.total)))}%`}:undefined}/>
            </div>
            <span className="export-status">{cancelling?'Cancelling…':(status||'Exporting…')}</span>
          </div>}
          <button type="button" disabled={busy&&(cancelling||!onCancelExport)} onClick={()=>{if(busy)onCancelExport?.();else onClose();}}>{busy?(cancelling?'Cancelling…':'Cancel'):'Cancel'}</button>
          <button type="button" className="primary-button" disabled={busy||!selectedModels.length} onClick={confirm}><Icon name="export" size={14}/>{(format==='STEP'||(format==='STL'&&grouping==='separate'))&&selectedModels.length>1?`Export ${selectedModels.length}`:'Export'}</button>
        </div>
      </footer>
    </div>
  </div>,document.body);
}

function ExportFolder({folder,row,openPaths}:{folder:Folder;row:(model:ExportChoice)=>React.ReactNode;openPaths:Set<string>}){
  return <>
    {folder.folders.map(child=><ExportBranch key={child.path} folder={child} row={row} openPaths={openPaths}/>)}
    {folder.models.map(row)}
  </>;
}

function ExportBranch({folder,row,openPaths}:{folder:Folder;row:(model:ExportChoice)=>React.ReactNode;openPaths:Set<string>}){
  // Closed folders stay unmounted, so their thumbnails are not rendered until the user opens them.
  const [open,setOpen]=useState(()=>openPaths.has(folder.path));
  return <li>
    <details open={open} onToggle={event=>{
      const next=event.currentTarget.open;
      setOpen(current=>current===next?current:next);
    }}>
      <summary aria-expanded={open}><Icon name="chevron" size={11}/><Icon name="folder" size={14}/><span>{folder.name}</span></summary>
      {open&&<ul><ExportFolder folder={folder} row={row} openPaths={openPaths}/></ul>}
    </details>
  </li>;
}
