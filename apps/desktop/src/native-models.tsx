/**
 * Native Models section (U03/U04/U05/U09). Renders the mock project catalog under
 * Models with the Explorer's grouping, indentation, disclosure and ordering, and
 * keeps the selected output, expansion and scroll position per project.
 */
import React,{useEffect,useLayoutEffect,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Icon,errorText as describeError} from './ui';
import {modelDisplayName,modelFileName,modelPath,pathTaken,unusedModelName} from './model-names';
import {FinderMenu,popupFinderMenu,nativeMenus,unusedFolderName,resetSourceCatalogCache,FOLDER_DRAG_TYPE,type HistoryModel,type NewItemRequest} from './source-catalog';
import {writeMentionDrag} from './mention-drag';
import {
  buildNativeCatalog,flattenNativeCatalog,searchNativeCatalog,nativeRowName,nativeAncestors,findNativeRow,FILE_ENTRY,baseName,parentFolder,
  type NativeCatalogMock,NativeCatalogNode,
} from './native-catalog';
import {readNativeProjectState,patchNativeProjectState,indexStatusText,indexErrorText,type IndexStatus,type NativeSelection,IDLE_INDEX_STATUS} from './native-ui-state';
import {moveTreeFocus,rowBudget} from './native-keyboard';
import {nativeRowGit,type NativeGitIndex,type LinkRepair} from './native-project-links';
import {MANAGED_ACTION_LABEL,type ManagedFileAction,type ManagedFileRow} from './native-managed-files';

export type NativeModelsTreeProps={
  mock:NativeCatalogMock;
  /** Model open in the canvas; drives `aria-current` and active reveal. */
  active?:NativeSelection|null;
  opening?:NativeSelection|null;
  /** Other open models with something selected in their canvas. */
  selectedModels?:NativeSelection[];
  disabled?:boolean;
  /** Filter text; the tree renders its own field when this is undefined. */
  query?:string;
  status?:IndexStatus;
  /** Bump to scroll to and focus the active row, like Explorer's scope button. */
  revealToken?:number;
  /** Folder or file to scroll to and focus, opening the folders around it; `onPathRevealed` ends the request. */
  revealPath?:{path:string}|null;
  onPathRevealed?:()=>void;
  /** Rows rendered before "Show more"; large projects render a bounded list. */
  rowLimit?:number;
  /** `keep`: double-clicked, so open a normal tab instead of a preview. */
  onOpen:(file:string,entry:string,keep?:boolean)=>void;
  /** Adds "Model History…" to the right-click menu of model rows. */
  onModelHistory?:(model:HistoryModel)=>void;
  onPreview?:(row:NativeCatalogNode)=>void;
  onRelink?:(row:NativeCatalogNode)=>void;
  onMigrate?:(row:NativeCatalogNode)=>void;
  /** Start naming a new model or folder at the top of the project. */
  newItem?:NewItemRequest|null;
  /** Project workspace; enables the right-click menus. */
  workspace?:string;
  /** Called with the path of a model created from the tree, to open it. */
  onNewModel?:(path:string)=>void;
  /** Adds "Rename…" to the right-click menu of model rows. Rejects when the name cannot be saved. */
  onRenameModel?:(path:string,name:string)=>Promise<void>;
  /** Adds "Delete Model" to the right-click menu of model rows. */
  onDeleteModel?:(path:string,name:string)=>void;
  onReferenceFolder?:(folder:string)=>void;
  /** Git status marks for files and folders. */
  git?:NativeGitIndex;
  /** Links broken by a move, rename or deletion, each with repair options. */
  repairs?:LinkRepair[];
  onRepair?:(repair:LinkRepair,option:string)=>void;
  /** Generated logic that is missing, conflicting or changed, filed under the model that owns it. */
  managedFiles?:ManagedFileRow[];
  onManagedAction?:(row:ManagedFileRow,action:ManagedFileAction)=>void;
  /**
   * Receives the list under the open model where its parts render. Pass a stable
   * function such as a state setter: it is used as a ref.
   */
  onPartsHost?:(element:HTMLUListElement|null)=>void;
  /** The open model has no part row to show, such as when it is a single part. */
  partsEmpty?:boolean;
  /** Changes when a part of the open model is selected: opens the model row and its folders. */
  partsRevealToken?:number;
};

const GIT_LABEL:Record<string,string>={untracked:'New',added:'New',modified:'Changed',deleted:'Deleted',conflict:'Conflict'};

const sameSelection=(left:NativeSelection|null|undefined,right:NativeSelection|null|undefined)=>
  !!left&&!!right&&left.file===right.file&&left.entry===right.entry;

const KIND_ICON=(row:NativeCatalogNode)=>row.kind==='folder'?'folder':row.kind==='export'||row.kind==='olderExports'?'export':row.kind==='import'?'cube':row.kind==='legacy'?'file':row.kind==='modelFile'?'file':'model';

/** A native model whose document can't be read or compiled. */
const isBroken=(row:NativeCatalogNode)=>(row.kind==='model'||row.kind==='output'||row.kind==='modelFile')&&!!row.readOnlyReason;
/** Rows that carry children and can be opened or closed by the user. */
const expandable=(row:NativeCatalogNode)=>row.children.length>0;
/** Group rows (a model or output with exports) start open; folders start collapsed. */
const startsOpen=(row:NativeCatalogNode)=>row.kind==='model'||row.kind==='output';

export function NativeModelsTree({
  mock,active,opening,selectedModels=[],disabled,query,status=IDLE_INDEX_STATUS,revealToken=0,rowLimit=400,
  workspace,newItem,onOpen,onModelHistory,onPreview,onRelink,onMigrate,onNewModel,onRenameModel,onDeleteModel,onReferenceFolder,git,repairs=[],onRepair,managedFiles=[],onManagedAction,onPartsHost,partsEmpty,partsRevealToken,revealPath,onPathRevealed,
}:NativeModelsTreeProps){
  const project=mock.project.id;
  const roots=useMemo(()=>buildNativeCatalog(mock),[mock]);
  const [state,setState]=useState(()=>readNativeProjectState(project));
  const [stateProject,setStateProject]=useState(project);
  const [filter,setFilter]=useState('');
  const [clicked,setClicked]=useState<NativeSelection|null>(null);
  const [menu,setMenu]=useState<string|null>(null);
  const [preview,setPreview]=useState<string|null>(null);
  const [limit,setLimit]=useState(rowLimit);
  /** Row highlighted by a reveal, until focus leaves it. It replaces the open model's highlight meanwhile. */
  const [revealedRow,setRevealedRow]=useState<string|null>(null);
  const scroller=useRef<HTMLDivElement>(null);
  const superseded=useRef<NativeSelection[]>([]);
  const savedScroll=useRef(0);
  const wasFiltering=useRef(false);
  const [finderMenu,setFinderMenu]=useState<{path:string;kind:'file'|'folder';x:number;y:number;model?:HistoryModel;remove?:()=>void;rename?:()=>void}|null>(null);
  const [draft,setDraft]=useState<{type:'folder'|'model';parent:string;name:string;key:number}|null>(null);
  const [draftBusy,setDraftBusy]=useState(false);
  const draftBusyRef=useRef(false);
  const draftInput=useRef<HTMLInputElement>(null);
  const [fileError,setFileError]=useState('');
  const [renaming,setRenaming]=useState<{id:string;path:string;from:string;name:string}|null>(null);
  const renameBusy=useRef(false);

  // Reset to the project's saved layout during render so a project switch never
  // writes the previous project's state or reveals its selection in the new tree.
  if(stateProject!==project){
    setStateProject(project);
    setState(readNativeProjectState(project));
    setClicked(null);
    setPreview(null);
    setMenu(null);
    setLimit(rowLimit);
    setFinderMenu(null);
    setDraft(null);
    setRenaming(null);
    setFileError('');
    superseded.current=[];
  }
  // Patch only the tree's own fields: the Explorer saves section sizes under the same key.
  useEffect(()=>{patchNativeProjectState(project,{openRows:state.openRows,collapsedRows:state.collapsedRows,selected:state.selected});},[project,state]);
  useEffect(()=>{setLimit(rowLimit);},[rowLimit]);

  const searchText=(query??filter).trim();
  const search=useMemo(()=>searchNativeCatalog(roots,searchText),[roots,searchText]);

  /** A late `active` response never replaces a newer selection. */
  useEffect(()=>{
    if(!active)return;
    if(sameSelection(active,clicked)){setClicked(null);superseded.current=[];return;}
    if(superseded.current.some(entry=>sameSelection(entry,active)))return;
    // A pending local selection is newer than any `active` response that does not confirm it.
  },[active?.file,active?.entry,clicked?.file,clicked?.entry]);

  const selection=clicked??active??state.selected??null;
  /** The model open in the canvas lists its parts under its own row. */
  const partsRowId=onPartsHost&&active?`${project}|${active.file}#${active.entry}`:null;
  /** The open model names the file it was remade from on a line under its row. */
  const showsBasedOn=(row:NativeCatalogNode)=>!!row.basedOn&&active?.file===row.file;
  const selectionId=useMemo(()=>{
    if(!selection)return null;
    const id=`${project}|${selection.file}#${selection.entry}`;
    // An open exported file is `$file`, while its row has no entry of its own.
    return selection.entry===FILE_ENTRY&&!findNativeRow(roots,id)?`${project}|${selection.file}#`:id;
  },[roots,project,selection?.file,selection?.entry]);
  const openRowIds=(ids:string[])=>setState(current=>{
    if(ids.every(id=>current.openRows.includes(id))&&!ids.some(id=>current.collapsedRows.includes(id)))return current;
    return {...current,openRows:[...new Set([...current.openRows,...ids])],collapsedRows:current.collapsedRows.filter(id=>!ids.includes(id))};
  });

  // Active reveal: open the selected row and its branch once; the user can
  // collapse it afterwards without a catalog refresh reopening it.
  const revealedSelection=useRef<string|null>(null);
  useEffect(()=>{
    if(!selectionId||revealedSelection.current===selectionId)return;
    const chain=nativeAncestors(roots,selectionId);
    if(!chain)return;
    revealedSelection.current=selectionId;
    openRowIds([...chain.map(row=>row.id),selectionId]);
  },[roots,selectionId]);

  useEffect(()=>{
    if(!partsRevealToken||!partsRowId)return;
    const chain=nativeAncestors(roots,partsRowId);
    if(!chain)return;
    openRowIds([...chain.map(row=>row.id),partsRowId]);
  },[partsRevealToken]);

  const openIds=useMemo(()=>{
    const open=new Set<string>(state.openRows);
    for(const id of search.expand)open.add(id);
    const closed=new Set(state.collapsedRows);
    const result=new Set<string>();
    const visit=(rows:NativeCatalogNode[])=>{
      for(const row of rows){
        if(row.kind==='folder'||row.kind==='modelFile'){if(open.has(row.id))result.add(row.id);}
        else if((expandable(row)||row.id===partsRowId||showsBasedOn(row))&&startsOpen(row)&&!closed.has(row.id))result.add(row.id);
        else if(open.has(row.id))result.add(row.id);
        visit(row.children);
      }
    };
    visit(roots);
    return result;
  },[roots,state.openRows,state.collapsedRows,search.expand,partsRowId,active?.file]);

  const rows=useMemo(()=>{
    const visible=flattenNativeCatalog(roots,openIds);
    const matched=searchText?visible.filter(row=>search.keep.has(row.id)):visible;
    return rowBudget(matched,limit);
  },[roots,openIds,search.keep,searchText,limit]);

  // Clearing the filter restores the previous expansion and scroll position.
  // Layout effect: a row revealed in the same commit scrolls after this.
  const filtering=searchText!=='';
  useLayoutEffect(()=>{
    const node=scroller.current;
    if(!node)return;
    if(filtering&&!wasFiltering.current)savedScroll.current=node.scrollTop;
    else if(!filtering&&wasFiltering.current)node.scrollTop=savedScroll.current;
    wasFiltering.current=filtering;
  },[filtering]);

  const revealActive=(focus:boolean)=>{
    const node=scroller.current;
    if(!node)return;
    const row=node.querySelector<HTMLElement>('[aria-current="true"]')?.closest<HTMLElement>('.native-row');
    if(!row)return;
    node.scrollTop=Math.max(0,row.offsetTop-(node.clientHeight||0)/2);
    if(focus)row.focus({preventScroll:true});
  };
  const activeSeen=useRef<string|null>(null);
  useEffect(()=>{
    if(!selectionId||activeSeen.current===selectionId)return;
    activeSeen.current=selectionId;
    revealActive(false);
  },[selectionId,rows.rows.length]);
  useEffect(()=>{
    if(!revealToken||!selectionId)return;
    revealActive(true);
  },[revealToken]);

  const setOpen=(row:NativeCatalogNode,open:boolean)=>{
    setState(current=>{
      const openRows=open?[...new Set([...current.openRows,row.id])]:current.openRows.filter(id=>id!==row.id);
      const collapsedRows=open?current.collapsedRows.filter(id=>id!==row.id):[...new Set([...current.collapsedRows,row.id])];
      return {...current,openRows,collapsedRows};
    });
  };
  const choose=(row:NativeCatalogNode,keep=false)=>{
    // An imported file opens like any other model; the card is for exports and files that need relinking.
    if(row.kind==='export'||row.kind==='import'&&row.missing){
      setPreview(row.id);onPreview?.(row);return;
    }
    if(row.kind==='legacy'){setPreview(row.id);onPreview?.(row);return;}
    // A model that cannot be read or built explains why instead of silently ignoring the click.
    if(row.readOnlyReason){setPreview(row.id);return;}
    if(disabled)return;
    setPreview(null);
    const next={file:row.file,entry:row.entry};
    if(clicked)superseded.current=[...superseded.current,clicked];
    setClicked(next);
    setState(current=>({...current,selected:next}));
    const chain=nativeAncestors(roots,row.id);
    if(chain)openRowIds([...chain.map(ancestor=>ancestor.id),row.id]);
    onOpen(next.file,next.entry,keep);
  };

  /** Folder that holds new files created from `row`: the folder itself, or the row's parent folder. */
  const draftParent=(path:string,kind:'file'|'folder')=>kind==='folder'?path:parentFolder(path);
  const takenPaths=()=>{
    const taken=new Set<string>(mock.folders??[]);
    const visit=(nodes:NativeCatalogNode[])=>{for(const node of nodes){taken.add(node.path);if(node.file)taken.add(node.file);visit(node.children);}};
    visit(roots);
    return taken;
  };
  /** Topmost row of a folder or file. */
  const findPath=(nodes:NativeCatalogNode[],path:string):NativeCatalogNode|null=>{
    for(const node of nodes){
      if(node.path===path)return node;
      const found=findPath(node.children,path);
      if(found)return found;
    }
    return null;
  };
  const openFolder=(path:string)=>{
    if(!path)return;
    const folder=findPath(roots,path);
    if(folder?.kind!=='folder')return;
    const ids=[...(nativeAncestors(roots,folder.id)??[]).map(row=>row.id),folder.id];
    setState(current=>({...current,openRows:[...new Set([...current.openRows,...ids])],collapsedRows:current.collapsedRows.filter(id=>!ids.includes(id))}));
  };
  // Runs after every commit: the row appears only once the filter is cleared, its
  // branch is open and the Explorer panel and Models section are visible.
  useEffect(()=>{
    if(!revealPath||filtering)return;
    const target=findPath(roots,revealPath.path);
    if(!target){onPathRevealed?.();return;}
    const branch=(nativeAncestors(roots,target.id)??[]).map(row=>row.id);
    if(target.kind==='folder')branch.push(target.id);
    if(!branch.every(id=>openIds.has(id))){openRowIds(branch);return;}
    const node=scroller.current;
    const row=[...node?.querySelectorAll<HTMLElement>('.native-row')??[]].find(item=>item.dataset.rowId===target.id);
    const button=row?.querySelector<HTMLButtonElement>('button[data-native-row]');
    if(!node||!row||!button){
      if(rows.hidden>0)setLimit(value=>value+rowLimit);
      return;
    }
    // A model row is disabled while the project is busy; its list item still takes focus.
    const focusTarget=button.disabled?row:button;
    // Focus is refused while the panel or section is still hidden; the next commit retries.
    focusTarget.focus({preventScroll:true});
    if(document.activeElement!==focusTarget)return;
    const pane=node.getBoundingClientRect(),line=button.getBoundingClientRect();
    node.scrollTop=Math.max(0,node.scrollTop+(line.top+line.bottom)/2-(pane.top+pane.bottom)/2);
    setRevealedRow(target.id);
    onPathRevealed?.();
  });
  const startDraft=(type:'folder'|'model',path:string,kind:'file'|'folder')=>{
    setFinderMenu(null);
    setMenu(null);
    setFileError('');
    const parent=draftParent(path,kind);
    const name=type==='folder'?unusedFolderName(parent,takenPaths()):unusedModelName(parent,takenPaths());
    openFolder(parent);
    setDraft({type,parent,name,key:Date.now()});
  };
  const newItemSeen=useRef(newItem?.token);
  useEffect(()=>{
    if(!newItem||newItemSeen.current===newItem.token)return;
    newItemSeen.current=newItem.token;
    startDraft(newItem.kind,'','folder');
  },[newItem?.token]);
  const reveal=(path:string)=>{
    setFinderMenu(null);
    setMenu(null);
    if(!workspace)return;
    void invoke('reveal_in_finder',{workspace,path}).catch(error=>setFileError(describeError(error)));
  };
  const cancelDraft=()=>{if(!draftBusyRef.current)setDraft(null);};
  const commitDraft=()=>{
    if(!workspace||!draft||draftBusyRef.current)return;
    const model=draft.type==='model',name=model?modelDisplayName(draft.name):draft.name.trim();
    const path=model?modelPath(draft.parent,draft.name):draft.parent?`${draft.parent}/${name}`:name;
    const problem=model
      ?!modelFileName(draft.name)?'Enter a model name with letters or numbers':pathTaken(path,takenPaths())?`${path} already exists. Choose another name.`:''
      :!name||name.includes('/')||name==='.'||name==='..'?'Enter a folder name without slashes':'';
    if(problem){
      setFileError(problem);
      draftInput.current?.focus();
      draftInput.current?.select();
      return;
    }
    draftBusyRef.current=true;
    setDraftBusy(true);
    setFileError('');
    void invoke<{path:string}>(model?'create_project_model':'create_project_directory',model?{workspace,path,name}:{workspace,path}).then(created=>{
      const type=draft.type;
      setDraft(null);
      resetSourceCatalogCache();
      if(type==='model')onNewModel?.(created.path);
    }).catch(error=>{
      setFileError(describeError(error));
      draftInput.current?.focus();
      draftInput.current?.select();
    }).finally(()=>{draftBusyRef.current=false;setDraftBusy(false);});
  };
  useEffect(()=>{
    if(!draft)return;
    draftInput.current?.focus();
    draftInput.current?.select();
  },[draft?.key]);
  const commitRename=()=>{
    if(!renaming||!onRenameModel||renameBusy.current)return;
    const name=renaming.name.trim();
    if(!name||name===renaming.from){setRenaming(null);return;}
    renameBusy.current=true;setFileError('');
    void onRenameModel(renaming.path,name).catch(error=>setFileError(describeError(error))).finally(()=>{renameBusy.current=false;setRenaming(null);});
  };
  const rowFilePath=(row:NativeCatalogNode)=>row.kind==='folder'?row.path:row.file||row.path;
  /** Rows that open as a model: not folders, legacy sources or missing files. */
  const historyModel=(row:NativeCatalogNode):HistoryModel|undefined=>{
    if(row.kind==='folder'||row.kind==='legacy'||row.missing)return undefined;
    const asset=row.kind==='export'||row.kind==='import';
    return {entry:asset?row.path:row.file,builder:asset?FILE_ENTRY:row.entry,name:row.label};
  };
  const showFinderMenu=(event:React.MouseEvent,row:NativeCatalogNode)=>{
    if(!workspace||row.kind==='olderExports')return;
    const path=rowFilePath(row);
    if(!path)return;
    event.preventDefault();
    event.stopPropagation();
    const kind=row.kind==='folder'?'folder':'file';
    const x=event.clientX,y=event.clientY;
    setFileError('');
    setMenu(null);
    const model=historyModel(row);
    // An output row is only part of its file, so it cannot be deleted by itself.
    const remove=onDeleteModel&&(row.kind==='model'||row.kind==='modelFile'||row.kind==='legacy')?()=>onDeleteModel(path,row.label):undefined;
    // A file with several outputs lists those by their own names, not the model's.
    const named=row.kind==='model'&&!row.readOnlyReason&&/\.cadpad$/i.test(path)&&nativeAncestors(roots,row.id)?.at(-1)?.kind!=='modelFile';
    const rename=onRenameModel&&named?()=>{setFinderMenu(null);setDraft(null);setRenaming({id:row.id,path,from:row.label,name:row.label});}:undefined;
    if(nativeMenus){
      const history=model&&onModelHistory?()=>onModelHistory(model):undefined;
      void popupFinderMenu(kind==='folder'?()=>startDraft('model',path,kind):undefined,kind==='folder'?()=>startDraft('folder',path,kind):undefined,()=>reveal(path),history,remove,rename).catch(()=>setFinderMenu({path,kind,x,y,model,remove,rename}));
      return;
    }
    setFinderMenu({path,kind,x,y,model,remove,rename});
  };
  const rowDrag=(row:NativeCatalogNode):React.HTMLAttributes<HTMLElement>=>{
    const path=rowFilePath(row);
    if(!path||row.missing||row.kind==='olderExports')return {};
    return {draggable:true,onDragStart:event=>{
      event.stopPropagation();
      if(row.kind==='folder'){
        if(!onReferenceFolder){event.preventDefault();return;}
        event.dataTransfer.setData(FOLDER_DRAG_TYPE,path);
        event.dataTransfer.setData('text/plain',path);
        event.dataTransfer.effectAllowed='copy';
        return;
      }
      writeMentionDrag(event.dataTransfer,[path]);
    }};
  };

  const rowActions=(row:NativeCatalogNode)=>{
    const items:Array<{id:string;label:string;onClick:()=>void}>=[];
    // Folder actions live in the right-click menu (New Model, New Folder, Reveal in Finder); drag references a folder.
    if(row.kind==='legacy'&&onMigrate)items.push({id:'migrate',label:'Migrate…',onClick:()=>onMigrate(row)});
    if((row.kind==='export'||row.kind==='import')&&row.missing&&onRelink)items.push({id:'relink',label:'Relink…',onClick:()=>onRelink(row)});
    return items;
  };

  // A model inside a closed folder or file marks that row instead.
  const holdsSelection=(row:NativeCatalogNode):boolean=>selectedModels.some(model=>sameSelection({file:row.file,entry:row.entry},model))
    ||!openIds.has(row.id)&&row.children.some(holdsSelection);
  const renderRow=(row:NativeCatalogNode)=>{
    if(renaming?.id===row.id)return <li key={row.id} className="native-row native-draft-row" data-row-id={row.id} style={{paddingLeft:`${row.depth*12}px`}}>
      <div className="native-row-line">
        <Icon name={KIND_ICON(row)} size={13}/>
        <input autoFocus aria-label={`New name for ${renaming.from}`} value={renaming.name} onFocus={event=>event.currentTarget.select()}
          onChange={event=>{const name=event.target.value;setRenaming(current=>current&&{...current,name});}}
          onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();commitRename();}if(event.key==='Escape'){event.preventDefault();event.stopPropagation();setRenaming(null);}}}
          onBlur={commitRename}/>
        <small className="draft-file-name">{baseName(row.file)}</small>
      </div>
    </li>;
    const open=openIds.has(row.id);
    const current=selectionId===row.id?'true':undefined;
    const busy=!!opening&&sameSelection({file:row.file,entry:row.entry},opening)||undefined;
    const label=(
      <>
        <Icon name={KIND_ICON(row)} size={row.kind==='folder'?14:13}/>
        <span className={row.kind==='folder'?'tree-label':'library-model-name'}>{row.label}</span>
        {(row.kind==='model'||row.kind==='output')&&!busy&&<small className="library-source-file">{baseName(row.file)}</small>}
        {search.parts.has(row.id)&&<small className="library-part-match" title={`Contains ${search.parts.get(row.id)!.join(', ')}`}>{search.parts.get(row.id)!.slice(0,2).join(', ')}{search.parts.get(row.id)!.length>2?` +${search.parts.get(row.id)!.length-2}`:''}</small>}
        {busy&&<span className="tree-loading"><span className="tree-spinner" aria-hidden="true"/><span>Opening…</span></span>}
        {row.badge&&row.kind!=='import'&&<small className="export-hint" title={row.badge}>{row.badge}</small>}
        {row.stale&&<small className="export-stale" role="img" aria-label="Out of date: the source or the exported file changed">stale</small>}
        {row.missing&&<small className="native-missing" role="img" aria-label="File missing">missing</small>}
        {isBroken(row)&&<small className="native-broken" role="img" aria-label="Can’t be built" title={row.readOnlyReason}>error</small>}
      </>
    );
    const change=nativeRowGit(row,git);
    const mark=change?change==='added'||change==='untracked'?'git-new':`git-${change}`:'';
    const disclosure=expandable(row)||row.id===partsRowId&&!partsEmpty||showsBasedOn(row)?(
      <button type="button" className="export-toggle" aria-expanded={open} aria-label={`${open?'Hide':'Show'} contents of ${row.label}`}
        onClick={()=>setOpen(row,!open)}><Icon name="chevron" size={12}/></button>
    ):null;
    const actions=rowActions(row);
    const rowButton=row.kind==='folder'||row.kind==='modelFile'||row.kind==='olderExports'
      ?<button type="button" className={`library-file-link${mark?` ${mark}`:''}`} data-native-row={row.id} data-row-id={row.id} aria-label={change?nativeRowName(row)+', '+GIT_LABEL[change]:nativeRowName(row)} title={change?`${row.path} · ${GIT_LABEL[change]}`:row.path} aria-busy={busy||undefined}
        aria-expanded={open} aria-current={current} onClick={()=>setOpen(row,!open)}>{label}{mark?<i className="git-dot" aria-hidden="true"/>:null}</button>
      :<button type="button" className={`library-part-link${mark?` ${mark}`:''}`} data-native-row={row.id} data-row-id={row.id} aria-label={change?nativeRowName(row)+', '+GIT_LABEL[change]:nativeRowName(row)} title={change?`${row.path} · ${GIT_LABEL[change]}`:row.path} disabled={disabled&&!row.readOnlyReason}
        aria-current={current} aria-busy={busy||undefined} aria-pressed={preview===row.id?true:undefined}
        onClick={event=>choose(row,event.detail>1)}>{label}{mark?<i className="git-dot" aria-hidden="true"/>:null}</button>;
    return <li key={row.id} tabIndex={-1} className={`native-row native-row-${row.kind}${current&&(!revealedRow||revealedRow===row.id)?' selected':''}${selectedModels.length&&holdsSelection(row)?' has-selection':''}${revealedRow===row.id?' is-revealed':''}${row.missing?' is-missing':''}${isBroken(row)?' is-broken':''}`}
      data-row-id={row.id} data-drop-folder={row.kind==='folder'?row.path:parentFolder(rowFilePath(row))} data-depth={row.depth} data-kind={row.kind} style={{paddingLeft:`${row.depth*12}px`}}
      onBlur={revealedRow===row.id?event=>{if(!event.currentTarget.contains(event.relatedTarget))setRevealedRow(null);}:undefined}
      onContextMenu={event=>showFinderMenu(event,row)} {...rowDrag(row)}>
      <div className="native-row-line">
        {disclosure}
        {rowButton}
        {row.kind==='legacy'&&<button type="button" className="native-row-action" disabled={disabled||!onMigrate} onClick={()=>onMigrate?.(row)}>Migrate…</button>}
        {row.kind==='export'&&<button type="button" className="native-row-action" aria-label={`Open ${row.label}`} onClick={()=>onOpen(row.path,FILE_ENTRY)}>Open</button>}
        {row.kind==='export'&&row.missing&&onRelink&&<button type="button" className="native-row-action" disabled={disabled} aria-label={`Relink ${row.label}`} onClick={()=>onRelink(row)}>Relink…</button>}
        {!!actions.length&&<button type="button" className="native-row-action" aria-haspopup="menu" aria-expanded={menu===row.id}
          aria-label={`More actions for ${row.label}`} onClick={()=>setMenu(menu===row.id?null:row.id)}>⋯</button>}
      </div>
      {menu===row.id&&<div role="menu" className="native-row-menu" aria-label={`Actions for ${row.label}`}>
        {actions.map(action=><button key={action.id} type="button" role="menuitem" disabled={disabled} onClick={()=>{setMenu(null);action.onClick();}}>{action.label}</button>)}
      </div>}
    </li>;
  };

  const draftRow=(depth:number)=>draft&&<li key={`__draft-${draft.key}`} className="native-row native-draft-row" style={{paddingLeft:`${depth*12}px`}}>
    <div className="native-row-line">
      <Icon name={draft.type==='folder'?'folder':'file'} size={draft.type==='folder'?14:13}/>
      <input ref={draftInput} aria-label={draft.type==='folder'?'New folder name':'New model name'} value={draft.name} disabled={draftBusy}
        onChange={event=>setDraft(current=>current?{...current,name:event.target.value}:null)}
        onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();commitDraft();}if(event.key==='Escape'){event.preventDefault();cancelDraft();}}}
        onBlur={()=>{if(draftBusy)return;if(draft.name.trim())commitDraft();else cancelDraft();}}/>
      {draft.type==='model'&&<small className="draft-file-name">{modelFileName(draft.name)}</small>}
    </div>
  </li>;
  const basedOnRow=(row:NativeCatalogNode)=>{
    const path=row.basedOn!,name=baseName(path);
    // An imported file, or one that is itself an export of another model.
    const find=(nodes:NativeCatalogNode[]):NativeCatalogNode|undefined=>{
      for(const node of nodes){
        const found=(node.kind==='import'||node.kind==='export')&&node.path===path&&!node.missing?node:find(node.children);
        if(found)return found;
      }
    };
    const source=find(roots);
    return <li key={`${row.id}/based-on`} data-drop-folder={parentFolder(row.file)} className="native-based-on" style={{paddingLeft:`${(row.depth+1)*12}px`}}>
      <div className="native-row-line">
        {source
          ?<button type="button" className="library-part-link" data-native-row={`${row.id}/based-on`} title={path} disabled={disabled}
            onClick={event=>source.kind==='import'?choose(source,event.detail>1):onOpen(source.path,FILE_ENTRY)}><span>based on {name}</span></button>
          :<span className="native-based-on-text" title={path}>based on {name} (not in Models)</span>}
      </div>
    </li>;
  };
  const treeRows=()=>{
    const out:React.ReactNode[]=[];
    const parentIndex=draft&&draft.parent?rows.rows.findIndex(row=>row.kind==='folder'&&row.path===draft.parent):-1;
    if(draft&&parentIndex<0)out.push(draftRow(0));
    rows.rows.forEach((row,index)=>{
      out.push(renderRow(row));
      if(showsBasedOn(row)&&openIds.has(row.id))out.push(basedOnRow(row));
      if(row.id===partsRowId&&!partsEmpty&&openIds.has(row.id)&&onPartsHost)out.push(<li key="$parts" data-drop-folder={parentFolder(row.file)} className="native-model-parts" style={{paddingLeft:`${(row.depth+1)*12}px`}}>
        <ul ref={onPartsHost} className="native-tree" aria-label="Parts in this model"/>
      </li>);
      if(draft&&index===parentIndex)out.push(draftRow(row.depth+1));
    });
    return out;
  };
  const finderMenuNode=finderMenu&&createPortal(<FinderMenu x={finderMenu.x} y={finderMenu.y}
    onNewModel={finderMenu.kind==='folder'?()=>startDraft('model',finderMenu.path,finderMenu.kind):undefined} onNewFolder={finderMenu.kind==='folder'?()=>startDraft('folder',finderMenu.path,finderMenu.kind):undefined}
    onReveal={()=>reveal(finderMenu.path)} onDismiss={()=>setFinderMenu(null)}
    onModelHistory={finderMenu.model&&onModelHistory?()=>{const model=finderMenu.model!;setFinderMenu(null);onModelHistory(model);}:undefined}
    onRename={finderMenu.rename} onDelete={finderMenu.remove&&(()=>{const remove=finderMenu.remove!;setFinderMenu(null);remove();})}/>,document.body);

  const statusText=indexStatusText(status);
  const errorText=indexErrorText(status);
  const previewNode=preview?findNativeRow(roots,preview):null;
  const managedIssues=managedFiles.filter(row=>row.state!=='ok');

  return <div className="native-models" onKeyDown={event=>{
    if(event.key!=='ArrowDown'&&event.key!=='ArrowUp'&&event.key!=='Home'&&event.key!=='End')return;
    if(!scroller.current?.contains(event.target as Node))return;
    if(!moveTreeFocus(scroller.current,event.key,event.target as HTMLElement))return;
    event.preventDefault();
  }}>
    {query===undefined&&<div className="explorer-filter">
      <Icon name="search" size={15}/>
      <input type="search" aria-label="Search native models" placeholder="Search models…" value={filter} disabled={disabled}
        onChange={event=>{setFilter(event.target.value);setLimit(rowLimit);}} onKeyDown={event=>{if(event.key==='Escape')setFilter('');}}/>
      {!!filter&&<button type="button" className="icon-button" aria-label="Clear native model search" onClick={()=>setFilter('')}><Icon name="close" size={13}/></button>}
    </div>}
    {!!statusText&&<span className="sidebar-section-loading native-models-status" role="status" aria-label={statusText}>{statusText}</span>}
    {!!errorText&&<p role="alert" className="native-models-error">{errorText}</p>}
    {!!fileError&&<p role="alert" className="native-models-error">{fileError}</p>}
    {!!repairs.length&&<section className="native-repairs" aria-label="Links to repair">
      {repairs.map(repair=><p key={repair.id} role="alert" className="native-repair">{repair.reason}
        {repair.options.map(option=><button key={option} type="button" disabled={disabled} onClick={()=>onRepair?.(repair,option)}>{option}</button>)}
      </p>)}
    </section>}
    {!!managedIssues.length&&<section className="native-managed-files" aria-label="Generated logic needs attention">
      {managedIssues.map(row=><p key={row.digest} role="alert" className="native-managed-row">{row.message}
        {row.actions.map(action=><button key={action} type="button" disabled={disabled} onClick={()=>onManagedAction?.(row,action)}>{MANAGED_ACTION_LABEL[action]}</button>)}
      </p>)}
    </section>}
    <div ref={scroller} className="native-models-scroll">
      <nav aria-label="Native models">
        {rows.rows.length||draft
          ?<ul className="native-tree">{treeRows()}</ul>
          :<p className="muted" role="status">{searchText?'No matching models.':'No models in this project.'}</p>}
        {rows.hidden>0&&<button type="button" className="native-show-more" onClick={()=>setLimit(value=>value+rowLimit)}>Show {Math.min(rows.hidden,rowLimit)} more</button>}
      </nav>
    </div>
    {previewNode&&<div className="native-asset-preview" role="region" aria-label={`Details of ${previewNode.label}`}>
      <header><strong>{previewNode.label}</strong><button type="button" className="icon-button" aria-label="Close preview" onClick={()=>setPreview(null)}><Icon name="close" size={12}/></button></header>
      <p className="native-asset-kind">{previewNode.kind==='legacy'?'Legacy Python model':isBroken(previewNode)?'This model can’t be built':previewNode.kind==='export'
        ?`Exported ${(previewNode.format??'step').toUpperCase()}`:`Imported ${(previewNode.format??'step').toUpperCase()}`}</p>
      <p className="muted">{isBroken(previewNode)?previewNode.file:previewNode.note??previewNode.path}</p>
      {previewNode.stale&&<p className="export-stale" role="status">Out of date: the source changed since this file was exported.</p>}
      {previewNode.missing&&<p role="status">File is missing at this location. Relink it to keep the model using it.</p>}
      {previewNode.readOnlyReason&&(isBroken(previewNode)?<pre className="native-broken-reason">{previewNode.readOnlyReason}</pre>:<p className="muted">{previewNode.readOnlyReason}</p>)}
      <div className="native-preview-actions">
        {previewNode.kind!=='legacy'&&!isBroken(previewNode)&&<button type="button" disabled={disabled} onClick={()=>onOpen(previewNode.path,FILE_ENTRY)}>Open</button>}
        {previewNode.missing&&onRelink&&<button type="button" disabled={disabled} onClick={()=>onRelink(previewNode)}>Relink…</button>}
        {previewNode.kind==='legacy'&&onMigrate&&<button type="button" disabled={disabled} onClick={()=>onMigrate(previewNode)}>Migrate…</button>}
      </div>
    </div>}
    {finderMenuNode}
  </div>;
}
