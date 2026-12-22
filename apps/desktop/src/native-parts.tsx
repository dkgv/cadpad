/**
 * Parts of the open native model (U07/U08), drawn as rows under the model in the
 * Models tree. Parts and viewport picks stay in sync in both directions; repeated
 * occurrences of one definition show their shared-instance count, and making one
 * independent is confirmed with that impact first.
 */
import React,{createContext,useContext,useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import {useContextMenu,type ContextMenuItem} from './context-menu';

export type NativeStepParameter={name:string;label:string;value:number;unit:string;minimum?:number;maximum?:number};
export type NativeStep={id:string;name:string;kind:'feature'|'generator'|'imported';parameters?:NativeStepParameter[]};
export type NativePartRow={instance_id:string;parent?:string;occurrenceId?:string;name:string;accuracy:'exact'|'mesh';step?:string;
  /** Occurrences that share this part's definition, this one included. */
  shared?:number;
  /** Plain-language kind and measured quantity, shown as the row tooltip. */
  detail?:string;
};
export type NativeOccurrenceRow={id:string;name:string;definition:{file:string;entry?:string}};

export type NativeSelection={kind:'part'|'step';id:string;instance?:string};
/**
 * Explorer elements that native panels render into: `parts` is the list under the open
 * model in the Models tree, `selection` the selected part's properties, `parameters` the
 * Parameters section (parameters grouped by the owning part, with shared ones under the model). Without a provider (standalone use, tests) a panel renders in place.
 */
export const NativeExplorerHosts=createContext<{actions?:HTMLElement|null;forms?:HTMLElement|null;parts?:HTMLElement|null;selection?:HTMLElement|null;parameters?:HTMLElement|null;
  /** Expands the Models section and the open model's row so its parts list is on screen. */
  revealParts?:()=>void;
  /** The focused model is still opening; its parts are temporarily unavailable. */
  opening?:boolean}|null>(null);

/** How many other occurrences share this occurrence's definition. */
export function sharedInstanceCount(occurrence:NativeOccurrenceRow,occurrences:NativeOccurrenceRow[]){
  const key=(row:NativeOccurrenceRow)=>`${row.definition.file}#${row.definition.entry??''}`;
  return occurrences.filter(row=>row.id!==occurrence.id&&key(row)===key(occurrence)).length;
}

export function affectedInstancesText(count:number){
  return count?`${count} other instance${count===1?'':'s'} share this definition and change with it.`:'This definition is not shared.';
}

const sameSelection=(left:NativeSelection|null,right:NativeSelection|null)=>{
  if(!left||!right)return !!left===!!right;
  return left.kind===right.kind&&left.id===right.id;
};

export function NativeParts({
  revision,parts,steps=[],occurrences=[],hidden,selected,picked,disabled,footer,
  definitionFor,onRename,onSelectPart,onToggleVisibility,onShowAll,onIsolate,onOpenDefinition,onEditAll,onMakeIndependent,onRepairSelection,
}:{
  /** Model revision; a new revision keeps the selection while the id still exists. */
  revision:string;
  parts:NativePartRow[];
  /** Steps of the model, so a lost step selection is reported here too. */
  steps?:NativeStep[];
  occurrences?:NativeOccurrenceRow[];
  hidden:ReadonlySet<string>;
  selected:NativeSelection|null;
  /** A pick that came from the viewport; highlights the matching row. */
  picked?:NativeSelection|null;
  disabled?:boolean;
  /** Extra rows after the parts, such as assembly status. */
  footer?:React.ReactNode;
  definitionFor?:(row:NativePartRow)=>{id:string;name:string}|undefined;
  onRename?:(id:string,name:string)=>void;
  onSelectPart:(instance:string)=>void;
  onToggleVisibility:(instance:string)=>void;
  onShowAll:()=>void;
  onIsolate:(instance:string)=>void;
  onOpenDefinition?:(occurrence:NativeOccurrenceRow)=>void;
  onEditAll?:(occurrence:NativeOccurrenceRow)=>void;
  onMakeIndependent?:(occurrence:NativeOccurrenceRow,affected:number)=>void;
  onRepairSelection?:(selection:NativeSelection)=>void;
}){
  const [collapsed,setCollapsed]=useState(new Set<string>());
  const [renaming,setRenaming]=useState<string|null>(null);
  const [confirming,setConfirming]=useState<string|null>(null);
  const [lost,setLost]=useState<{selection:NativeSelection;revision:string}|null>(null);
  const menu=useContextMenu();
  const hosts=useContext(NativeExplorerHosts);
  const loading=!!hosts?.opening;
  const exists=(selection:NativeSelection)=>
    selection.kind==='part'?parts.some(part=>part.instance_id===selection.id):steps.some(step=>step.id===selection.id);
  const previous=useRef<{revision:string;selection:NativeSelection|null;valid:boolean}>({revision,selection:selected,valid:selected?exists(selected):false});

  useEffect(()=>{
    const before=previous.current;
    const valid=selected?exists(selected):false;
    if(before.valid&&before.selection&&!exists(before.selection)&&!valid){
      setLost({selection:before.selection,revision});
    }
    if(selected&&valid)setLost(null);
    previous.current={revision,selection:selected,valid};
  },[revision,selected,parts,steps]);

  // A part selected anywhere (viewport or tree) is brought into view: the Models
  // section, the model row and every enclosing assembly row open, then it scrolls in.
  const pendingReveal=useRef<string|null>(null);
  const selectedPart=selected?.kind==='step'?selected.instance??null:selected?.id??null;
  useEffect(()=>{
    if(!selectedPart)return;
    const byKey=new Map(parts.map(part=>[part.occurrenceId??part.instance_id,part]));
    const ancestors:string[]=[];
    const seen=new Set<string>();
    for(let part=parts.find(row=>row.instance_id===selectedPart);part?.parent&&!seen.has(part.parent);){
      seen.add(part.parent);
      part=byKey.get(part.parent);
      if(part)ancestors.push(part.instance_id);
    }
    setCollapsed(current=>ancestors.some(id=>current.has(id))?new Set([...current].filter(id=>!ancestors.includes(id))):current);
    pendingReveal.current=selectedPart;
    hosts?.revealParts?.();
    // Only a new selection reveals; a rebuild keeps rows the user collapsed since.
  },[selectedPart]);
  useEffect(()=>{
    const id=pendingReveal.current;
    const host=hosts?hosts.parts:null;
    if(!id||(hosts&&!host))return;
    const row=[...(host??document).querySelectorAll<HTMLElement>('[data-part-id]')].find(node=>node.dataset.partId===id);
    if(!row)return;
    pendingReveal.current=null;
    row.scrollIntoView?.({block:'nearest'});
  });

  const occurrenceOf=(part:NativePartRow)=>occurrences.find(item=>item.id===part.instance_id||item.name===part.name);
  const linked=(occurrence:NativeOccurrenceRow)=>occurrence.definition.file.toLocaleLowerCase().endsWith('.cadpad');

  const partMenu=(part:NativePartRow):ContextMenuItem[]=>{
    const isHidden=hidden.has(part.instance_id);
    const focused=!isHidden&&hidden.size>0&&parts.every(item=>item.instance_id===part.instance_id||hidden.has(item.instance_id));
    const occurrence=occurrenceOf(part);
    const affected=occurrence?sharedInstanceCount(occurrence,occurrences):0;
    return [
      ...(definitionFor?.(part)&&onRename?[{label:'Rename definition…',disabled,onSelect:()=>setRenaming(part.instance_id)}]:[]),
      {label:focused?'Unfocus':'Isolate',disabled,onSelect:()=>focused?onShowAll():onIsolate(part.instance_id)},
      ...(focused?[]:[{label:isHidden?'Show':'Hide',disabled,onSelect:()=>onToggleVisibility(part.instance_id)}]),
      ...(hidden.size?[{label:'Show all parts',disabled,onSelect:onShowAll}]:[]),
      'separator',
      ...(occurrence&&onOpenDefinition&&linked(occurrence)?[{label:'Open definition',disabled,onSelect:()=>onOpenDefinition(occurrence)}]:[]),
      ...(occurrence&&onEditAll&&affected>0?[{label:'Edit all instances',disabled,onSelect:()=>onEditAll(occurrence)}]:[]),
      ...(occurrence&&onMakeIndependent&&affected>0?[{label:'Make independent…',disabled,onSelect:()=>setConfirming(occurrence.id)}]:[]),
    ];
  };

  const rows:React.ReactNode[]=[];
  if(loading)rows.push(<li key="$loading" className="native-row native-parts-loading" role="status">
    <span className="tree-spinner" aria-hidden="true"/><span>Opening model…</span>
  </li>);
  if(lost)rows.push(<li key="$lost" className="native-row native-selection-lost" role="alert">
    <span>The selection from revision {lost.revision} is no longer in this model.</span>
    {onRepairSelection&&<button type="button" disabled={disabled} onClick={()=>{onRepairSelection(lost.selection);setLost(null);}}>Repair selection</button>}
  </li>);
  const byId=new Map(parts.map(part=>[part.occurrenceId??part.instance_id,part]));
  const children=new Map<NativePartRow|undefined,NativePartRow[]>();
  for(const part of parts){
    const parent=part.parent?byId.get(part.parent):undefined;
    const siblings=children.get(parent)??[];
    siblings.push(part);
    children.set(parent,siblings);
  }
  function renderBranch(parent:NativePartRow|undefined,depth:number){
    for(const part of children.get(parent)??[]){
      const definition=definitionFor?.(part);
      const branch=children.has(part);
      const open=!collapsed.has(part.instance_id);
      const isHidden=hidden.has(part.instance_id);
      const focused=!isHidden&&hidden.size>0&&parts.every(item=>item.instance_id===part.instance_id||hidden.has(item.instance_id));
      const value:NativeSelection={kind:'part',id:part.instance_id};
      const current=selected?.kind==='step'?selected.instance===part.instance_id:!!selected&&sameSelection(selected,value);
      const isPicked=!current&&!!picked&&sameSelection(picked,value);
      const occurrence=occurrenceOf(part);
      const confirmingHere=!!occurrence&&confirming===occurrence.id;
      const affected=occurrence?sharedInstanceCount(occurrence,occurrences):0;
      rows.push(<li key={part.instance_id} className={`native-row native-part${current?' selected':''}${isPicked?' picked':''}${isHidden?' is-hidden':''}`}
        style={{paddingLeft:depth*12}} data-part-id={part.instance_id} onContextMenu={event=>menu.open(event,`Actions for ${part.name}`,partMenu(part))}>
        <div className="native-row-line">
          {branch&&<button type="button" className="export-toggle" aria-expanded={open}
            aria-label={`${open?'Hide':'Show'} contents of ${part.name}`}
            onClick={()=>setCollapsed(previous=>{
              const next=new Set(previous);
              if(next.has(part.instance_id))next.delete(part.instance_id);
              else next.add(part.instance_id);
              return next;
            })}><Icon name="chevron" size={12}/></button>}
          {renaming===part.instance_id&&definition?<input autoFocus aria-label={`Rename ${definition.name}`} defaultValue={definition.name}
            onKeyDown={event=>{
              if(event.key==='Escape')setRenaming(null);
              if(event.key==='Enter')event.currentTarget.blur();
            }}
            onBlur={event=>{
              const name=event.currentTarget.value.trim();
              setRenaming(null);
              if(name&&name!==definition.name)onRename?.(definition.id,name);
            }}/>:<button type="button" style={branch?{marginLeft:0}:undefined} className="native-part-row" data-native-row={`part:${part.instance_id}`} disabled={disabled}
            aria-pressed={current} title={part.detail} onClick={()=>onSelectPart(part.instance_id)}>
            <Icon name="cube" size={13}/>
            <span className="native-part-name">{part.name}</span>
            {(part.shared??0)>1&&<small className="native-part-shared" title={`${part.shared} instances share this part`}>×{part.shared}</small>}
            {part.accuracy==='mesh'&&<small className="native-part-mesh">mesh</small>}
          </button>}
          <button type="button" className="native-row-action native-row-icon" disabled={disabled} aria-pressed={focused||undefined} aria-label={`${focused?'Unfocus':'Isolate'} ${part.name}`} title={focused?'Unfocus · show all parts':'Isolate'} onClick={()=>focused?onShowAll():onIsolate(part.instance_id)}><Icon name="isolate" size={13}/></button>
          {!focused&&<button type="button" className="native-row-action native-row-icon native-part-visibility" disabled={disabled} aria-label={`${isHidden?'Show':'Hide'} ${part.name}`} title={isHidden?'Show part':'Hide part'} onClick={()=>onToggleVisibility(part.instance_id)}>
            <Icon name={isHidden?'eyeOff':'eye'} size={13}/>
          </button>}
        </div>
        {confirmingHere&&occurrence&&onMakeIndependent&&<div className="native-occurrence-confirm" role="group" aria-label={`Confirm making ${occurrence.name} independent`}>
          <span role="status">Making {occurrence.name} independent. {affectedInstancesText(affected)}</span>
          <span className="native-occurrence-confirm-actions">
            <button type="button" disabled={disabled} onClick={()=>{onMakeIndependent(occurrence,affected);setConfirming(null);}}>Make independent</button>
            <button type="button" disabled={disabled} onClick={()=>setConfirming(null)}>Cancel</button>
          </span>
        </div>}
      </li>);
      if(branch&&open)renderBranch(part,depth+1);
    }
  }
  renderBranch(undefined,0);
  if(!parts.length&&!loading)rows.push(<li key="$empty" className="native-row native-parts-empty">No parts in this model.</li>);
  if(hidden.size)rows.push(<li key="$hidden" className="native-row native-parts-hidden">
    <button type="button" className="explorer-show-all" disabled={disabled} onClick={onShowAll}>{hidden.size} hidden · Show all</button>
  </li>);
  if(footer)rows.push(<React.Fragment key="$footer">{footer}</React.Fragment>);

  const content=<>{rows}{menu.node}</>;
  if(hosts)return hosts.parts?createPortal(content,hosts.parts):menu.node;
  return <ul className="native-tree native-parts" aria-label="Parts in this model">{content}</ul>;
}
