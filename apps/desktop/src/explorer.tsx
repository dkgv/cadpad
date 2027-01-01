import React,{useCallback,useEffect,useId,useMemo,useRef,useState} from 'react';
import type {SceneModel} from '@cadpad/viewer';
import {Icon} from './ui';
import {fuzzyMatch} from './fuzzy-match';
import {SourceCatalog,loadSourceIndex,refreshSourceIndex,useSourceCatalogEpoch,type HistoryModel,type NewItemRequest,type SourceFile} from './source-catalog';
import {watchProjectFiles} from './project-files';
import {writeMentionDrag} from './mention-drag';
import {addProjectFiles,useFileDrop} from './file-drop';
import {SidebarSections} from './sidebar-sections';
import {createPortal} from 'react-dom';
import type {DockTab} from './dock-layout';
import {NativeModelsTree} from './native-models';
import {nativeCatalogFromIndex,placedModelTarget,type ModelTarget,type NativeCatalogMock} from './native-catalog';
import {SourcePreview} from './source-preview';
import {useContextMenu} from './context-menu';
import {NativeExplorerHosts} from './native-parts';
import {nativeProjectStateKey,patchNativeProjectState,readNativeProjectState} from './native-ui-state';
import type {LinkRepair} from './native-project-links';

type LegacyFolder={folders:Map<string,LegacyFolder>;files:SourceFile[]};
/** Read-only legacy Python files, drawn as the same folder tree as Models. */
function LegacyTree({files,onOpen,forceOpen}:{files:SourceFile[];onOpen:(path:string)=>void;forceOpen:boolean}){
  const [open,setOpen]=useState<Set<string>>(()=>new Set());
  const root=useMemo(()=>{
    const root:LegacyFolder={folders:new Map(),files:[]};
    for(const file of files){
      const segments=file.path.split('/');segments.pop();
      let node=root;
      for(const segment of segments){
        let child=node.folders.get(segment);
        if(!child){child={folders:new Map(),files:[]};node.folders.set(segment,child);}
        node=child;
      }
      node.files.push(file);
    }
    return root;
  },[files]);
  const byName=(a:string,b:string)=>a.localeCompare(b,undefined,{numeric:true,sensitivity:'base'});
  const render=(node:LegacyFolder,prefix:string):React.ReactNode=><ul>
    {[...node.folders].sort(([a],[b])=>byName(a,b)).map(([name,child])=>{
      const path=prefix+name,expanded=forceOpen||open.has(path);
      return <li key={path}><details open={expanded}>
        <summary onClick={event=>{event.preventDefault();setOpen(current=>{const next=new Set(current);if(next.has(path))next.delete(path);else next.add(path);return next;});}}><Icon name="folder" size={14}/><span className="tree-label">{name}</span></summary>
        {expanded&&render(child,path+'/')}
      </details></li>;
    })}
    {[...node.files].sort((a,b)=>byName(a.path,b.path)).map(file=><li key={file.path} draggable onDragStart={event=>{event.stopPropagation();writeMentionDrag(event.dataTransfer,[file.path]);}}>
      <button type="button" className="library-file-link" title={`${file.path} (read-only Python reference)`} onClick={()=>onOpen(file.path)}><Icon name="file" size={14}/><span className="tree-label">{file.path.split('/').at(-1)}</span></button>
    </li>)}
  </ul>;
  return <div className="source-catalog catalog-compact"><nav aria-label="Legacy Python models">{render(root,'')}</nav></div>;
}

type ExplorerProps={
  /** Folder to open, scroll to and focus in Models; `onFolderRevealed` ends the request. */
  revealFolder?:{path:string}|null;
  onFolderRevealed?:()=>void;
  workspace:string;revision:string;catalogWorkspace?:string;catalogRevision?:string;activeModel?:{entry:string;builder:string};openingModel?:{entry:string;builder:string};selectionPanel?:React.ReactNode;builderDisabled?:boolean;/** Opens a preview; `keep` (double-click) opens a normal tab. */onChooseBuilder:(path:string,builder:string,keep?:boolean,target?:ModelTarget)=>void;parameters?:React.ReactNode;tree?:React.ReactNode;parts:SceneModel['parts'];/** Every part selected in the canvas. */selected?:string[];/** Other open models with something selected in their canvas. */selectedModels?:{entry:string;builder:string}[];
  /** Attach an Explorer folder (project-relative path) to the next Assistant message. */
  onReferenceFolder?:(path:string)=>void;
  /** Open a starter model created from Explorer → New Model. */
  onNewModel?:(path:string)=>void;
  /** Change the name stored in a model file; its file name stays. */
  onRenameModel?:(path:string,name:string)=>Promise<void>;
  /** Reports the names stored in the project's model files, by path. */
  onModelNames?:(names:Record<string,string>)=>void;
  /** Delete a model file from the right-click menu; the caller offers Undo. */
  onDeleteModel?:(path:string,name:string)=>void;
  /** Show every version of one model; `workspace` is the Explorer's catalog workspace. */
  onModelHistory?:(workspace:string,model:HistoryModel)=>void;
  /** Open the legacy Python migration assistant. */
  onUpgradeLegacy?:()=>void;
  /** Native catalog override (tests); production derives the same rows from the live project index. */
  nativeCatalog?:NativeCatalogMock;
  /** Ordered steps and occurrences for the active model, rendered above Parts. */
  nativeModel?:React.ReactNode;
  /** Links broken by a move or external change, each with repair options. */
  nativeRepairs?:LinkRepair[];
  onRepairLink?:(repair:LinkRepair)=>void;
  hidden:Set<string>;onSelect:(id:string)=>void;onToggleVisibility:(id:string)=>void;onShowAll:()=>void;
};
const sectionNames=['components','legacy','objects','parameters'];
const defaultSections=['components','legacy','parameters'];
const explorerKey=(workspace:string)=>`cadpad.explorer.v1:${workspace}`;

/** Sizes last dragged in any project, for projects that have none of their own. */
const sizesKey='cadpad.explorer-sizes.v1';

function sectionWeights(value:any):Record<string,number>{
  return Object.fromEntries(sectionNames.flatMap(name=>{
    const weight=value?.[name];
    return Number.isFinite(weight)&&weight>0?[[name,weight]]:[];
  }));
}

function readSections(workspace:string):{expanded:string[];weights:Record<string,number>}{
  try{
    const saved=JSON.parse(window.localStorage.getItem(explorerKey(workspace))??'null');
    return {
      expanded:Array.isArray(saved?.expanded)?sectionNames.filter(name=>saved.expanded.includes(name)):defaultSections,
      weights:sectionWeights(saved?.weights),
    };
  }catch{return {expanded:defaultSections,weights:{}};}
}

function readProjectSections(project:string,workspace:string){
  let sections=readSections(workspace);
  try{
    if(window.localStorage.getItem(nativeProjectStateKey(project))!==null){
      const saved=readNativeProjectState(project);
      sections={expanded:sectionNames.filter(name=>!saved.collapsedSections.includes(name)),weights:saved.weights};
    }
    if(!Object.keys(sections.weights).length)sections={...sections,weights:sectionWeights(JSON.parse(window.localStorage.getItem(sizesKey)??'null'))};
  }catch{}
  return sections;
}

export function ProjectExplorer(props:ExplorerProps){
  return <Explorer key={props.catalogWorkspace??props.workspace} {...props}/>;
}

function Explorer({workspace,revision,catalogWorkspace=workspace,catalogRevision=revision,activeModel,openingModel,selectionPanel,builderDisabled,onChooseBuilder,parts,parameters,tree,selected=[],selectedModels=[],hidden,onSelect,onToggleVisibility,onShowAll,onReferenceFolder,onNewModel,onRenameModel,onModelNames,onDeleteModel,onModelHistory,onUpgradeLegacy,nativeCatalog,nativeModel,nativeRepairs,onRepairLink,revealFolder,onFolderRevealed}:ExplorerProps){
  const modelHistory=onModelHistory?(model:HistoryModel)=>onModelHistory(catalogWorkspace,model):undefined;
  const [query,setQuery]=useState('');
  const [reveal,setReveal]=useState(0);
  const [newItem,setNewItem]=useState<NewItemRequest|null>(null);
  const newMenu=useContextMenu();
  const startNew=(kind:NewItemRequest['kind'])=>{
    setQuery('');
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
    setNewItem(current=>({kind,token:(current?.token??0)+1}));
  };
  const [liveIndex,setLiveIndex]=useState<{files:SourceFile[];directories?:string[]}|null>(null);
  const [partsHost,setPartsHost]=useState<HTMLUListElement|null>(null);
  const [selectionHost,setSelectionHost]=useState<HTMLDivElement|null>(null);
  const [parametersHost,setParametersHost]=useState<HTMLDivElement|null>(null);
  const [partsReveal,setPartsReveal]=useState(0);
  const [partsEmpty,setPartsEmpty]=useState(false);
  const revealParts=useCallback(()=>{
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
    setPartsReveal(value=>value+1);
  },[]);
  const revealSelected=useRef<(()=>boolean)|null>(null);
  /** Model file to show in Models, asked for from a placed part. */
  const [jump,setJump]=useState<ModelTarget|null>(null);
  const [pendingPart,setPendingPart]=useState<ModelTarget|null>(null);
  const finishPartJump=useCallback(()=>setPendingPart(null),[]);
  const jumpToModel=useCallback((target:ModelTarget)=>{
    setQuery('');
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
    setPendingPart(null);
    setJump(target);
    onChooseBuilder(target.path,'$native',true,target);
  },[onChooseBuilder]);
  const [adding,setAdding]=useState(false);
  const [dropProblems,setDropProblems]=useState<string[]>([]);
  /** File just added by a drop, shown in Models once the index lists it. */
  const [addedFile,setAddedFile]=useState<string|null>(null);
  const fileDrop=useFileDrop((files,folder)=>{
    if(!catalogWorkspace||adding)return;
    setAdding(true);setDropProblems([]);
    void addProjectFiles(catalogWorkspace,folder,files).then(({added,problems})=>{
      setDropProblems(problems);
      if(!added.length)return;
      setAddedFile(added.at(-1)!);
      void refreshSourceIndex(undefined,catalogWorkspace,catalogRevision).catch(()=>{});
    }).finally(()=>setAdding(false));
  });
  useEffect(()=>{
    if(!addedFile||!liveIndex?.files.some(file=>file.path===addedFile))return;
    setAddedFile(null);
    setQuery('');
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
    setJump({path:addedFile,instances:[]});
  },[addedFile,liveIndex]);
  const activeEntry=activeModel?.entry;
  const modelTargetOf=useCallback((occurrence:string)=>liveIndex&&activeEntry?placedModelTarget(liveIndex.files,activeEntry,occurrence):null,[liveIndex,activeEntry]);
  const nativeOpening=!!openingModel;
  // Let the file reveal finish first so it cannot scroll back over the part.
  const partJump=!nativeOpening&&pendingPart?.path===activeEntry?pendingPart:null;
  const nativeHosts=useMemo(()=>({parts:partsHost,selection:selectionHost,parameters:parametersHost,revealParts,revealSelected,activeEntry,modelTargetOf,jumpToModel,partJump,finishPartJump,opening:nativeOpening,setPartsEmpty}),[partsHost,selectionHost,parametersHost,revealParts,activeEntry,modelTargetOf,jumpToModel,partJump,finishPartJump,nativeOpening]);
  const [sourcePreview,setSourcePreview]=useState<{path:string;source?:string}|null>(null);
  const catalogEpoch=useSourceCatalogEpoch();
  const prefix=useId();
  const ids=useMemo(()=>Object.fromEntries(sectionNames.map(name=>[name,`${prefix}-${name}`])),[prefix]);
  const hosts=useMemo(()=>Object.fromEntries(Object.values(ids).map(id=>{const host=document.createElement('div');host.className='explorer-section-host';return [id,host];})),[ids]);
  useEffect(()=>{
    if(nativeCatalog)return;
    if(!catalogWorkspace){setLiveIndex(null);return;}
    let active=true;
    loadSourceIndex(undefined,catalogWorkspace,catalogRevision).then(result=>{
      if(active)setLiveIndex(result);
    }).catch(()=>{if(active)setLiveIndex(null);});
    return()=>{active=false;};
  },[nativeCatalog,catalogWorkspace,catalogRevision,catalogEpoch]);
  useEffect(()=>{
    if(nativeCatalog||!catalogWorkspace)return;
    return watchProjectFiles(catalogWorkspace,()=>{void refreshSourceIndex(undefined,catalogWorkspace,catalogRevision);});
  },[nativeCatalog,catalogWorkspace,catalogRevision]);
  useEffect(()=>{
    if(liveIndex)onModelNames?.(Object.fromEntries((liveIndex.files as {path:string;native?:{name?:string}}[]).flatMap(file=>file.native?.name&&file.path.endsWith('.cadpad')?[[file.path,file.native.name]]:[])));
  },[liveIndex]);
  const liveNativeCatalog=useMemo(()=>nativeCatalog||!liveIndex?null:nativeCatalogFromIndex({
    project:{id:catalogWorkspace??workspace,name:catalogWorkspace??workspace},
    files:liveIndex.files,
    directories:liveIndex.directories,
  }),[nativeCatalog,liveIndex,catalogWorkspace,workspace]);
  const effectiveNativeCatalog=nativeCatalog??liveNativeCatalog;
  const nativeProject=effectiveNativeCatalog?.project.id;
  // Known before the index loads (`nativeProject` is not), so saving never overwrites unread state.
  const sectionProject=nativeCatalog?.project.id??catalogWorkspace;
  const [sections,setSections]=useState(()=>readProjectSections(sectionProject,catalogWorkspace));
  const resized=useRef(false);
  const expanded=sections.expanded.map(name=>ids[name]);
  const weights=Object.fromEntries(Object.entries(sections.weights).map(([name,weight])=>[ids[name],weight]));
  const [indexing,setIndexing]=useState<Record<string,boolean>>({});
  const [legacyState,setLegacyState]=useState<{files:SourceFile[];openSource:(path:string)=>void}>({files:[],openSource:()=>{}});
  useEffect(()=>{
    patchNativeProjectState(sectionProject,{collapsedSections:sectionNames.filter(name=>!sections.expanded.includes(name)),weights:sections.weights});
  },[sectionProject,sections]);
  useEffect(()=>{
    if(resized.current)try{window.localStorage.setItem(sizesKey,JSON.stringify(sections.weights));}catch{}
  },[sections.weights]);
  useEffect(()=>{
    if(!liveNativeCatalog||!liveIndex)return;
    const legacyFiles=liveIndex.files.filter(file=>file.path.toLocaleLowerCase().endsWith('.py'));
    setLegacyState({
      files:legacyFiles,
      openSource:path=>setSourcePreview({path,source:liveIndex.files.find(file=>file.path===path)?.source}),
    });
  },[liveNativeCatalog,liveIndex]);
  useEffect(()=>{setQuery('');},[workspace]);
  const activeKey=JSON.stringify(activeModel?[activeModel.entry,activeModel.builder]:[]);
  const previousActive=useRef(activeKey);
  useEffect(()=>{
    if(previousActive.current===activeKey)return;
    previousActive.current=activeKey;
    if(activeKey==='[]')return;
    setQuery('');
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
  },[activeKey]);
  useEffect(()=>{
    if(!revealFolder)return;
    setQuery('');
    setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
  },[revealFolder,nativeProject]);
  const search=query.trim().toLocaleLowerCase();
  const matches=(name:string)=>fuzzyMatch(search,name);
  const visibleParts=parts.filter(part=>matches(part.name));
  const contents:Record<string,React.ReactNode>={};
  const tabs:Record<string,DockTab>={};
  const section=(name:string,title:string,content:React.ReactNode)=>{tabs[ids[name]]={id:ids[name],title};contents[ids[name]]=content;};
  const nativeSelection=(model?:{entry:string;builder:string}|null)=>model?{file:model.entry,entry:model.builder==='$file'&&/\.cadpad$/i.test(model.entry)?'$native':model.builder}:null;
  section('components','Models',effectiveNativeCatalog
    ?<NativeModelsTree newItem={newItem} mock={effectiveNativeCatalog} workspace={catalogWorkspace} active={nativeSelection(activeModel)} opening={nativeSelection(openingModel)} selectedModels={selectedModels.map(model=>nativeSelection(model)!)} revealToken={reveal} partsRevealToken={partsReveal} revealPath={jump??revealFolder} onPathRevealed={jump?()=>{setJump(null);if(jump.definition||jump.instances.length)setPendingPart(jump);}:onFolderRevealed} query={query} disabled={builderDisabled} onOpen={onChooseBuilder} onModelHistory={modelHistory} onReferenceFolder={onReferenceFolder} onNewModel={onNewModel} onDeleteModel={onDeleteModel} repairs={nativeRepairs} onRepair={onRepairLink} onMigrate={onUpgradeLegacy?()=>onUpgradeLegacy():undefined} onRenameModel={onRenameModel} onPartsHost={tree?setPartsHost:undefined} partsEmpty={!!tree&&partsEmpty}/>
    :<SourceCatalog newItem={newItem} compact visible={!!search||expanded.includes(ids.components)} activeModel={activeModel} openingModel={openingModel} revealToken={reveal} onLoadingChange={loading=>setIndexing(values=>values[ids.components]===loading?values:{...values,[ids.components]:loading})} filterQuery={query} disabled={builderDisabled} workspace={catalogWorkspace} revision={catalogRevision} onChoose={onChooseBuilder} onModelHistory={modelHistory} onReferenceFolder={onReferenceFolder} onNewModel={onNewModel} onDeleteModel={onDeleteModel} onLegacyFilesChange={(files,openSource)=>setLegacyState({files,openSource})}/>);
  if(legacyState.files.length){
    section('legacy','Legacy models',<LegacyTree files={legacyState.files} onOpen={legacyState.openSource} forceOpen={!!search}/>);
  }
  // Native models list their parts under the open model in Models and their sizes in Parameters.
  if(!tree)section('objects','Parts',parts.length||nativeModel?<div className="explorer-loaded-model">
    {nativeModel}
    {!!search&&!visibleParts.length&&!!parts.length&&<p className="muted" role="status">No matching parts.</p>}
    {!!hidden.size&&<button className="explorer-show-all" onClick={onShowAll}>Show all parts</button>}
    {!!parts.length&&<ul className="explorer-parts" aria-label="Parts in this model">{visibleParts.map(part=>{
      const focused=!hidden.has(part.instance_id)&&hidden.size>0&&parts.every(item=>item.instance_id===part.instance_id||hidden.has(item.instance_id));
      return <li className={`part-row ${selected.includes(part.instance_id)?'selected':''} ${hidden.has(part.instance_id)?'is-hidden':''}`} key={part.instance_id}>
        <button className="part-select" aria-pressed={selected.includes(part.instance_id)} onClick={()=>onSelect(part.instance_id)}><Icon name="cube" size={17}/><span className="explorer-part-caption"><span>{part.name}</span><small>{part.accuracy==='exact'?'CAD geometry':'Mesh reference'}</small></span></button>
        {!focused&&<button className="visibility-toggle" aria-label={`${hidden.has(part.instance_id)?'Show':'Hide'} ${part.name}`} title={hidden.has(part.instance_id)?'Show part':'Hide part'} onClick={()=>onToggleVisibility(part.instance_id)}><Icon name={hidden.has(part.instance_id)?'eye':'eyeOff'} size={17}/></button>}
      </li>;
    })}</ul>}
  </div>:<p className="explorer-section-empty">No parts in the active model.</p>);
  if(tree||React.Children.count(parameters))section('parameters','Parameters',tree?<div ref={setParametersHost} className="native-parameters-host"/>:parameters);
  const [inspecting,setInspecting]=useState(false);
  const inspector=useRef<HTMLDivElement>(null);
  const inspectButton=useRef<HTMLButtonElement>(null);
  const hasSelection=!!selectionPanel;
  useEffect(()=>{setInspecting(false);},[workspace,hasSelection]);
  useEffect(()=>{
    if(!inspecting)return;
    const dismiss=(event:PointerEvent)=>{
      if(!inspector.current?.contains(event.target as Node)&&!inspectButton.current?.contains(event.target as Node))setInspecting(false);
    };
    const escape=(event:KeyboardEvent)=>{
      if(event.key==='Escape'){setInspecting(false);inspectButton.current?.focus();}
    };
    document.addEventListener('pointerdown',dismiss);
    document.addEventListener('keydown',escape);
    return()=>{
      document.removeEventListener('pointerdown',dismiss);
      document.removeEventListener('keydown',escape);
    };
  },[inspecting]);
  const order=Object.keys(tabs);
  const actions:Record<string,React.ReactNode>={
    ...(activeModel||tree||catalogWorkspace?{
      [ids.components]:<>{catalogWorkspace&&<button type="button" className="icon-button explorer-scope" aria-label="New model or folder" title="New model or folder" aria-haspopup="menu" onClick={event=>newMenu.open(event,'New',[
        {label:'New Model',onSelect:()=>startNew('model')},{label:'New Folder',onSelect:()=>startNew('folder')},
      ])}><Icon name="plus" size={14}/></button>}{activeModel&&<button type="button" className="icon-button explorer-scope" aria-label="Scroll to open model" title="Scroll to selected part or open model" onClick={()=>{
        setQuery('');
        setSections(current=>current.expanded.includes('components')?current:{...current,expanded:[...current.expanded,'components']});
        if(!revealSelected.current?.())setReveal(value=>value+1);
      }}><Icon name="scope" size={14}/></button>}</>,
    }:{}),
    ...(legacyState.files.length?{
      [ids.legacy]:<span className="legacy-section-actions"><span className="legacy-models-count">{legacyState.files.length}</span>{onUpgradeLegacy&&<button type="button" className="legacy-upgrade-button" title="Migrate legacy Python models to native .cadpad" onClick={onUpgradeLegacy}>Migrate</button>}</span>,
    }:{}),
  };
  return <div className={`project-explorer${fileDrop.folder===null?'':' is-file-drop'}`} {...(catalogWorkspace?fileDrop.handlers:{})}>
    {fileDrop.folder!==null&&<div className="explorer-drop-hint">Add to {fileDrop.folder||'project folder'}</div>}
    {adding&&<p className="explorer-drop-status" role="status">Adding files…</p>}
    {!!dropProblems.length&&<div className="explorer-drop-problems" role="alert">
      <div>{dropProblems.map((problem,index)=><p key={index}>{problem}</p>)}</div>
      <button type="button" className="icon-button" aria-label="Dismiss" onClick={()=>setDropProblems([])}><Icon name="close" size={12}/></button>
    </div>}
    {newMenu.node}
    {/* Draws only through portals, so it stays outside the sections and mounted however they are collapsed or filtered. */}
    {tree&&<div hidden><NativeExplorerHosts.Provider value={nativeHosts}>{tree}</NativeExplorerHosts.Provider></div>}
    <div className="explorer-tools">
      <div className="explorer-filter"><Icon name="search" size={15}/><input type="search" aria-label="Search Explorer" placeholder="Search Explorer…" value={query} onChange={event=>setQuery(event.target.value)} onKeyDown={event=>{if(event.key==='Escape')setQuery('');}}/>{query&&<button type="button" className="icon-button" aria-label="Clear Explorer search" onClick={()=>setQuery('')}><Icon name="close" size={13}/></button>}</div>
      {hasSelection&&<button ref={inspectButton} type="button" className="inspect-pick" aria-expanded={inspecting}
        title="Inspect selected geometry" onClick={()=>setInspecting(value=>!value)}>Inspect</button>}
    </div>
    {hasSelection&&<div ref={inspector} hidden={!inspecting} className="pick-inspector" role="region" aria-label="Geometry inspector">
      <button type="button" className="icon-button" aria-label="Close inspector" onClick={()=>{setInspecting(false);inspectButton.current?.focus();}}><Icon name="close" size={13}/></button>
      {selectionPanel}
      {tree&&<div ref={setSelectionHost} className="native-selection-parameters-host"/>}
    </div>}
    <SidebarSections sectionMode loading={indexing} actions={actions} area="left" group={{kind:'group',id:prefix,tabs:order,active:order[0]}} tabs={tabs} hosts={hosts} expanded={search?[...new Set([...expanded,ids.components,ids.legacy,ids.objects])]:expanded} weights={weights} onToggle={id=>{
      const name=id.slice(prefix.length+1);
      setSections(current=>({...current,expanded:current.expanded.includes(name)?current.expanded.filter(value=>value!==name):[...current.expanded,name]}));
    }} onDrop={()=>{}} onResize={next=>{
      const changes=Object.fromEntries(Object.entries(next).map(([id,weight])=>[id.slice(prefix.length+1),weight]));
      resized.current=true;
      setSections(current=>({...current,weights:{...current.weights,...changes}}));
    }}/>
    {Object.entries(contents).map(([id,content])=>createPortal(content,hosts[id],id))}
    {sourcePreview&&catalogWorkspace&&catalogRevision&&<SourcePreview workspace={catalogWorkspace} revision={catalogRevision} path={sourcePreview.path} source={sourcePreview.source} onClose={()=>setSourcePreview(null)}/>}
  </div>;
}
