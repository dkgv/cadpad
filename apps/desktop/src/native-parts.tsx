import {focusedInstance} from './part-focus';
import type {ModelTarget} from './native-catalog';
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

export type NativeStep={id:string;name:string;kind:'feature'|'generator'|'imported'};
/** A model file placed inside this one; its parts are listed under it. */
export type NativePartGroup={id:string;name:string;/** Part this placement is attached to. */parent?:string};
export type NativePartRow={instance_id:string;definitionId?:string;source?:ModelTarget|null;parent?:string;occurrenceId?:string;name:string;accuracy:'exact'|'mesh';step?:string;
  /** Occurrences that share this part's definition, this one included. */
  shared?:number;
  /** Plain-language kind and measured quantity, shown as the row tooltip. */
  detail?:string;
  /** Placed models this part sits in, outermost first. */
  groups?:NativePartGroup[];
  /** Name inside the innermost group; `name` stays the full, unique one. */
  label?:string;
};
export type NativeOccurrenceRow={id:string;name:string;definition:{file:string;entry?:string}};

export type NativeSelection={kind:'part'|'step';id:string;instance?:string};
/**
 * Explorer elements that native panels render into: `parts` is the list under the open
 * model in the Models tree, `selection` the selected part's properties, `parameters` the
 * Parameters section (parameters grouped by the owning part, with shared ones under the model). Without a provider (standalone use, tests) a panel renders in place.
 */
export const NativeExplorerHosts=createContext<{parts?:HTMLElement|null;selection?:HTMLElement|null;parameters?:HTMLElement|null;
  /** Expands the Models section and the open model's row so its parts list is on screen. */
  revealParts?:()=>void;
  /** Holds a function that shows the selected part's row, returning false when no part is selected. */
  revealSelected?:React.RefObject<(()=>boolean)|null>;
  activeEntry?:string;
  /** Model file a placed part or group comes from; null when it belongs to the open model. */
  modelTargetOf?:(occurrence:string)=>ModelTarget|null;
  /** Reveal and open the model, focusing the clicked part. */
  jumpToModel?:(target:ModelTarget)=>void;
  partJump?:ModelTarget|null;
  finishPartJump?:()=>void;
  /** The focused model is still opening; its parts are temporarily unavailable. */
  opening?:boolean;
  /** Told when the list has nothing to show, so the model row offers nothing to open. */
  setPartsEmpty?:(empty:boolean)=>void}|null>(null);

/**
 * Placing a whole model file expands it to parts with ids `placement/child` and names
 * `Placement/Child`. The id says how deep a part sits, so a slash that only belongs
 * to a part's own name never creates a group.
 */
export function partGroups(id:string,name:string,parentOf?:(placement:string)=>string|undefined):{groups?:NativePartGroup[];label?:string}{
  const ids=id.split('/'),names=name.split('/');
  const depth=ids.length-1;
  if(!depth||names.length<=depth)return {};
  return {
    groups:names.slice(0,depth).map((label,index)=>({
      id:ids.slice(0,index+1).join('/'),name:label,parent:index?undefined:parentOf?.(ids[0]),
    })),
    label:names.slice(depth).join('/'),
  };
}

/** Parts and groups by the row that holds them; top-level rows are under ''. */
type TreeNode={key:string;part:NativePartRow;group?:undefined}|{key:string;group:NativePartGroup;path:string;members:NativePartRow[];part?:undefined};
function partTree(parts:NativePartRow[]){
  const byId=new Map(parts.map(part=>[part.occurrenceId??part.instance_id,part]));
  const partKey=(id?:string)=>{const part=id?byId.get(id):undefined;return part?`part:${part.instance_id}`:undefined;};
  const children=new Map<string,TreeNode[]>();
  const parents=new Map<string,string>();
  const groups=new Map<string,Extract<TreeNode,{members:NativePartRow[]}>>();
  const add=(parent:string,node:TreeNode)=>{
    parents.set(node.key,parent);
    children.set(parent,[...(children.get(parent)??[]),node]);
  };
  for(const part of parts){
    let container='',path='';
    for(const group of part.groups??[]){
      const key=`group:${group.id}`;
      path=path?`${path}/${group.name}`:group.name;
      let node=groups.get(key);
      if(!node){
        node={key,group,path,members:[]};
        groups.set(key,node);
        add(container||partKey(group.parent)||'',node);
      }
      node.members.push(part);
      container=key;
    }
    add(partKey(part.parent)??container,{key:`part:${part.instance_id}`,part});
  }
  return {children,parents};
}

/** How many other occurrences share this occurrence's definition. */
/** Other placements of the same part definition. */
export function otherCopies(occurrence:NativeOccurrenceRow,occurrences:NativeOccurrenceRow[]){
  const key=(row:NativeOccurrenceRow)=>`${row.definition.file}#${row.definition.entry??''}`;
  return occurrences.filter(row=>row.id!==occurrence.id&&key(row)===key(occurrence));
}

/** A known local definition must never fall back to a placement or display name. */
export function linkedTarget(part:NativePartRow,hosts:React.ContextType<typeof NativeExplorerHosts>){
  if(part.source===null)return null;
  const target=part.source??hosts?.modelTargetOf?.(part.occurrenceId??part.instance_id);
  const pathKey=(path:string)=>path.replaceAll('\\','/').replace(/^\.\//,'');
  if(!target||hosts?.activeEntry&&pathKey(target.path)===pathKey(hosts.activeEntry))return null;
  return target;
}
export const fileName=(path:string)=>path.split('/').pop()||path;

export function copiesText(copies:NativeOccurrenceRow[]){
  const names=copies.map(copy=>copy.name);
  return names.length>2?`${names[0]} and ${names.length-1} others`:names.join(' and ');
}

const sameSelection=(left:NativeSelection|null,right:NativeSelection|null)=>{
  if(!left||!right)return !!left===!!right;
  return left.kind===right.kind&&left.id===right.id;
};

export function NativeParts({
  revision,parts,steps=[],occurrences=[],hidden,selected,selectedInstances=[],picked,disabled,footer,
  definitionFor,onRename,onSelectPart,onClearSelection,onToggleVisibility,onHiddenChange,onShowAll,onIsolate,onJumpToModel,onSeparate,onRepairSelection,
}:{
  /** Model revision; a new revision keeps the selection while the id still exists. */
  revision:string;
  parts:NativePartRow[];
  /** Steps of the model, so a lost step selection is reported here too. */
  steps?:NativeStep[];
  occurrences?:NativeOccurrenceRow[];
  hidden:ReadonlySet<string>;
  selected:NativeSelection|null;
  /** Every part selected in the canvas; `selected` is the latest of them. */
  selectedInstances?:string[];
  /** A pick that came from the viewport; highlights the matching row. */
  picked?:NativeSelection|null;
  disabled?:boolean;
  /** Extra rows after the parts, such as assembly status. */
  footer?:React.ReactNode;
  definitionFor?:(row:NativePartRow)=>{id:string;name:string}|undefined;
  onRename?:(id:string,name:string)=>void;
  onSelectPart:(instance:string,additive:boolean)=>void;
  /** Drops the selection when the user jumps to another model file. */
  onClearSelection?:()=>void;
  onToggleVisibility:(instance:string)=>void;
  /** Replaces the hidden set, for actions on a whole group. */
  onHiddenChange?:(hidden:Set<string>)=>void;
  onShowAll:()=>void;
  onIsolate:(instance:string)=>void;
  onJumpToModel?:(target:ModelTarget)=>void;
  /** Give one copy of a shared part its own shape and values. */
  onSeparate?:(occurrence:NativeOccurrenceRow)=>void;
  onRepairSelection?:(selection:NativeSelection)=>void;
}){
  const [collapsed,setCollapsed]=useState(new Set<string>());
  // Groups start closed, so a model made of many placed models stays short.
  const [openGroups,setOpenGroups]=useState(new Set<string>());
  const [renaming,setRenaming]=useState<string|null>(null);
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
  const pendingReveal=useRef<{id:string;focus:boolean}|null>(null);
  const [,setRevealRequest]=useState(0);
  const selectedPart=selected?.kind==='step'?selected.instance??null:selected?.id??null;
  // A model of one part is that part, so its row in Models already stands for it.
  // A hidden part keeps its row, to be shown again, and a linked one keeps its jump.
  const solePart=hosts&&parts.length===1&&!parts[0].groups?.length&&!hidden.has(parts[0].instance_id)&&!linkedTarget(parts[0],hosts)?parts[0].instance_id:null;
  const empty=!!solePart&&!lost&&!footer;
  const setPartsEmpty=hosts?.setPartsEmpty;
  useEffect(()=>{
    setPartsEmpty?.(empty);
    return()=>setPartsEmpty?.(false);
  },[empty,setPartsEmpty]);
  const revealPart=(id:string,focus:boolean)=>{
    // There is no row to reveal, and none to scroll to later.
    if(id===solePart){pendingReveal.current=null;return;}
    const {parents}=partTree(parts);
    const keys=new Set<string>();
    for(let key=parents.get(`part:${id}`);key&&!keys.has(key);key=parents.get(key))keys.add(key);
    const idsOf=(prefix:string)=>[...keys].filter(key=>key.startsWith(prefix)).map(key=>key.slice(prefix.length));
    const ancestors=idsOf('part:'),groups=idsOf('group:');
    setOpenGroups(current=>groups.every(id=>current.has(id))?current:new Set([...current,...groups]));
    setCollapsed(current=>ancestors.some(id=>current.has(id))?new Set([...current].filter(id=>!ancestors.includes(id))):current);
    pendingReveal.current={id,focus};
    hosts?.revealParts?.();
  };
  useEffect(()=>{
    if(selectedPart)revealPart(selectedPart,false);
    // Only a new selection reveals; a rebuild keeps rows the user collapsed since.
  },[selectedPart]);
  const partJump=hosts?.partJump;
  useEffect(()=>{
    if(!partJump||!parts.length)return;
    const id=focusedInstance(partJump,parts);
    if(id){
      revealPart(id,true);
      setRevealRequest(value=>value+1);
    }
    hosts?.finishPartJump?.();
  },[partJump,parts]);
  const revealSelected=hosts?.revealSelected;
  useEffect(()=>{
    if(!revealSelected)return;
    const show=()=>{
      const id=[selectedPart,...[...selectedInstances].reverse()].find(id=>parts.some(part=>part.instance_id===id));
      // Without a part row, the caller shows the model row instead.
      if(!id||loading||id===solePart)return false;
      revealPart(id,true);
      // The row may already be open and on screen, so nothing else would render again.
      setRevealRequest(value=>value+1);
      return true;
    };
    revealSelected.current=show;
    return()=>{if(revealSelected.current===show)revealSelected.current=null;};
  });
  useEffect(()=>{
    const pending=pendingReveal.current;
    const host=hosts?hosts.parts:null;
    if(!pending||(hosts&&!host))return;
    const row=[...(host??document).querySelectorAll<HTMLElement>('[data-part-id]')].find(node=>node.dataset.partId===pending.id);
    if(!row)return;
    pendingReveal.current=null;
    row.scrollIntoView?.({block:pending.focus?'center':'nearest'});
    if(pending.focus)row.querySelector<HTMLElement>('.native-part-row')?.focus({preventScroll:true});
  });

  const occurrenceOf=(part:NativePartRow)=>occurrences.find(item=>item.id===part.instance_id||item.name===part.name);

  const jumpItems=(name:string,target?:ModelTarget|null):ContextMenuItem[]=>{
    const jump=hosts?.jumpToModel??onJumpToModel;
    return target&&jump?[{label:`Jump to ${name}`,disabled,onSelect:()=>{onClearSelection?.();jump(target);}}]:[];
  };
  const partMenu=(part:NativePartRow):ContextMenuItem[]=>{
    const isHidden=hidden.has(part.instance_id);
    const focused=!isHidden&&hidden.size>0&&parts.every(item=>item.instance_id===part.instance_id||hidden.has(item.instance_id));
    const occurrence=occurrenceOf(part);
    const target=linkedTarget(part,hosts);
    return [
      ...(definitionFor?.(part)&&onRename?[{label:'Rename definition…',disabled,onSelect:()=>setRenaming(part.instance_id)}]:[]),
      {label:focused?'Unfocus':'Isolate',disabled,onSelect:()=>focused?onShowAll():onIsolate(part.instance_id)},
      ...(focused?[]:[{label:isHidden?'Show':'Hide',disabled,onSelect:()=>onToggleVisibility(part.instance_id)}]),
      ...(hidden.size?[{label:'Show all parts',disabled,onSelect:onShowAll}]:[]),
      'separator',
      ...jumpItems(part.label??part.name,target),
      ...(occurrence&&!target&&onSeparate&&otherCopies(occurrence,occurrences).length?[{label:'Separate from Other Copies',disabled,onSelect:()=>onSeparate(occurrence)}]:[]),
    ];
  };

  const rows:React.ReactNode[]=[];
  if(lost)rows.push(<li key="$lost" className="native-row native-selection-lost" role="alert">
    <span>The selection from revision {lost.revision} is no longer in this model.</span>
    {onRepairSelection&&<button type="button" disabled={disabled} onClick={()=>{onRepairSelection(lost.selection);setLost(null);}}>Repair selection</button>}
  </li>);
  const {children,parents}=partTree(parts);
  const selectedIds=new Set(selectedInstances);
  // A closed row is marked when it holds a selected part, so none of the selection is out of sight.
  const holdsSelection=new Set<string>();
  for(const id of selectedIds)for(let key=parents.get(`part:${id}`);key&&!holdsSelection.has(key);key=parents.get(key))holdsSelection.add(key);
  function renderGroup(node:Extract<TreeNode,{members:NativePartRow[]}>,depth:number){
    const {group,path}=node;
    const members=new Set(node.members.map(part=>part.instance_id));
    const open=openGroups.has(group.id);
    const isHidden=[...members].every(id=>hidden.has(id));
    const focused=hidden.size>0&&parts.every(part=>members.has(part.instance_id)!==hidden.has(part.instance_id));
    const toggle=()=>setOpenGroups(previous=>{
      const next=new Set(previous);
      if(!next.delete(group.id))next.add(group.id);
      return next;
    });
    const isolate=()=>focused?onShowAll():onHiddenChange?.(new Set(parts.filter(part=>!members.has(part.instance_id)).map(part=>part.instance_id)));
    const toggleHidden=()=>onHiddenChange?.(new Set(isHidden?[...hidden].filter(id=>!members.has(id)):[...hidden,...members]));
    const items:ContextMenuItem[]=[
      ...(onHiddenChange?[{label:focused?'Unfocus':'Isolate',disabled,onSelect:isolate}]:[]),
      ...(onHiddenChange&&!focused?[{label:isHidden?'Show':'Hide',disabled,onSelect:toggleHidden}]:[]),
      ...(hidden.size?[{label:'Show all parts',disabled,onSelect:onShowAll}]:[]),
      'separator',
      ...jumpItems(group.name,hosts?.modelTargetOf?.(group.id)),
    ];
    rows.push(<li key={node.key} className={`native-row native-part native-part-group${!open&&holdsSelection.has(node.key)?' has-selection':''}${isHidden?' is-hidden':''}`} style={{paddingLeft:depth*12}}
      onContextMenu={event=>menu.open(event,`Actions for ${path}`,items)}>
      <div className="native-row-line">
        <button type="button" className="export-toggle" aria-expanded={open} aria-label={`${open?'Hide':'Show'} contents of ${path}`} onClick={toggle}><Icon name="chevron" size={12}/></button>
        <button type="button" style={{marginLeft:0}} className="native-part-row" data-native-row={node.key} aria-expanded={open} title={path} onClick={toggle}>
          <Icon name="model" size={13}/>
          <span className="native-part-name">{group.name}</span>
        </button>
        {onHiddenChange&&<button type="button" className="native-row-action native-row-icon" disabled={disabled} aria-pressed={focused||undefined} aria-label={`${focused?'Unfocus':'Isolate'} ${path}`} title={focused?'Unfocus · show all parts':'Isolate'} onClick={isolate}><Icon name="isolate" size={13}/></button>}
        {onHiddenChange&&(focused?<span className="native-row-slot" aria-hidden="true"/>:<button type="button" className="native-row-action native-row-icon native-part-visibility" disabled={disabled} aria-label={`${isHidden?'Show':'Hide'} ${path}`} title={isHidden?'Show parts':'Hide parts'} onClick={toggleHidden}>
          <Icon name={isHidden?'eye':'eyeOff'} size={13}/>
        </button>)}
      </div>
    </li>);
    if(open)renderBranch(node.key,depth+1);
  }
  function renderBranch(parent:string,depth:number){
    for(const node of children.get(parent)??[]){
      if(node.group){renderGroup(node,depth);continue;}
      const part=node.part;
      const definition=definitionFor?.(part);
      const branch=children.has(node.key);
      const open=!collapsed.has(part.instance_id);
      const isHidden=hidden.has(part.instance_id);
      const focused=!isHidden&&hidden.size>0&&parts.every(item=>item.instance_id===part.instance_id||hidden.has(item.instance_id));
      const value:NativeSelection={kind:'part',id:part.instance_id};
      const current=selectedIds.has(part.instance_id)||(selected?.kind==='step'?selected.instance===part.instance_id:!!selected&&sameSelection(selected,value));
      const isPicked=!current&&!!picked&&sameSelection(picked,value);
      rows.push(<li key={part.instance_id} className={`native-row native-part${current?' selected':branch&&!open&&holdsSelection.has(node.key)?' has-selection':''}${isPicked?' picked':''}${isHidden?' is-hidden':''}`}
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
            aria-pressed={current} title={part.detail} onClick={event=>onSelectPart(part.instance_id,event.shiftKey||event.metaKey||event.ctrlKey)}>
            <Icon name="cube" size={13}/>
            <span className="native-part-name">{part.label??part.name}</span>
            {(part.shared??0)>1&&<small className="native-part-shared" title={`${part.shared} instances share this part`}>×{part.shared}</small>}
            {part.accuracy==='mesh'&&<small className="native-part-mesh">mesh</small>}
          </button>}
          <button type="button" className="native-row-action native-row-icon" disabled={disabled} aria-pressed={focused||undefined} aria-label={`${focused?'Unfocus':'Isolate'} ${part.name}`} title={focused?'Unfocus · show all parts':'Isolate'} onClick={()=>focused?onShowAll():onIsolate(part.instance_id)}><Icon name="isolate" size={13}/></button>
          {focused?<span className="native-row-slot" aria-hidden="true"/>:<button type="button" className="native-row-action native-row-icon native-part-visibility" disabled={disabled} aria-label={`${isHidden?'Show':'Hide'} ${part.name}`} title={isHidden?'Show part':'Hide part'} onClick={()=>onToggleVisibility(part.instance_id)}>
            <Icon name={isHidden?'eye':'eyeOff'} size={13}/>
          </button>}
        </div>
      </li>);
      if(branch&&open)renderBranch(node.key,depth+1);
    }
  }
  if(!solePart)renderBranch('',0);
  if(!parts.length&&!loading)rows.push(<li key="$empty" className="native-row native-parts-empty">No parts in this model.</li>);
  if(footer)rows.push(<React.Fragment key="$footer">{footer}</React.Fragment>);

  const content=<>{rows}{menu.node}</>;
  if(hosts)return hosts.parts?createPortal(content,hosts.parts):menu.node;
  return <ul className="native-tree native-parts" aria-label="Parts in this model">{content}</ul>;
}
