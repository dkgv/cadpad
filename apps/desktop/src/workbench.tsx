import React,{useEffect,useLayoutEffect,useRef,useState} from 'react';
import {Channel,invoke} from '@tauri-apps/api/core';
import {App,hasUnsavedChanges,type Project} from './app';
import {DockArea,DockContent,group,groups,placeTab,placeTabs,removeTab,updateGroup,validateDock,dockId,useDividerDrag,type DockNode,type DockTab,type DockEdge} from './dock-layout';
import {DockDragProvider,DockOuterTarget,type DockDragPayload} from './dock-drag';
import type {SessionHost,ToolTab,MessageSink,SelectionContext,FacePickCanvas} from './session-host';
import {Icon,ModelOpening,ModelOpenFailure} from './ui';
import {StartupFailure} from './startup';
import {measureModelOpen} from './model-open-timing';
import {StlPreview,StlPreviewStream} from './stl-preview';
import {rememberRecentModel} from './quick-model';
import {recentProjects,rememberRecentProject} from './recent-projects';
import {watchProjectFiles} from './project-files';
import {showDeletionNote} from './deleted-models';
import {SidebarSections} from './sidebar-sections';
import {AppAlert} from './app-alert';
import {StatusBar} from './status-bar';
import {OffscreenCapture} from './offscreen-capture';
import {toggleGridVisible,useGridVisible} from './grid-preference';
import type {MotionPlan} from '@cadpad/viewer';
import {MenuBar} from './menu-bar';
import {UpdateNotice} from './update-notice';
import {MAC,alreadyHandled,captureMenuCommand,menuCommand,menuShortcuts,shortcutCommand,useShortcuts} from './shortcuts';
import './workbench.css';

type Area='canvas'|'left'|'right';
/** `preview`: opened by browsing Explorer; the next model browsed in the same pane replaces it. */
type DocumentTab={/** The model's file is gone from disk, but the tab holds changes that were never saved to it. */missing?:boolean;preview?:boolean;kind?:'changes'|'plan';/** The plan a `plan` tab shows. */plan?:{chatId:string;planId:string};id:string;workspace:string;name:string;dirty:boolean;projectHome?:boolean;pending?:boolean;opening?:boolean;failure?:string;checkingSource?:boolean;modelEntry?:{entry:string;builder:string;project:string}};
const tabHost=(doc:DocumentTab)=>doc.kind==='changes'?'$changes':doc.kind==='plan'?`$plan:${doc.plan!.planId}`:doc.id;
type ModelOpen={identity:string;cancelled:boolean;dropped:boolean;reused:boolean;docClosed:boolean;workspace:string;jobId:string;docId:string;promise:Promise<void>};
function modelJob(job:unknown):{id:string;state:string}|undefined{
  if(!job||typeof job!=='object')return;
  const record=job as {id?:unknown;state?:unknown};
  if(typeof record.id!=='string'||typeof record.state!=='string'||!record.id)return;
  return {id:record.id,state:record.state};
}
type Layout={projectWorkspace?:string;canvas:DockNode;left:DockNode;right:DockNode;documents:DocumentTab[];focus:string;leftWidth:number;rightWidth:number;expanded:ToolTab[];locations:Partial<Record<ToolTab,Area>>;sectionWeights:Partial<Record<ToolTab,number>>};
const key='cadpad.dock-layout.v2';
const describeError=(error:unknown)=>error&&typeof error==='object'&&'message' in error?String(error.message):String(error);
function removedFile(error:unknown){
  const code=error&&typeof error==='object'&&'code' in error?String((error as {code:unknown}).code):'';
  return code==='NOT_FOUND'||describeError(error)==='No such file or directory (os error 2)';
}
const titleCase=(name:string)=>name.replace(/_/g,' ').replace(/^./,letter=>letter.toUpperCase());
/** Explorer entry names stay stable even when an adapter publishes a generic model root. */
function modelTabTitle(project:Project|undefined,fallback:string,entry?:{builder:string;entry?:string}){
  if(entry){
    const builder=entry.builder.split(':')[0];
    const basename=entry.entry?.split(/[\\/]/).pop();
    if(builder==='$file'&&basename)return basename;
    const filename=basename?.replace(/\.[^.]+$/,'');
    // `model` and internal entries such as `$native` name the file, not a builder the user picked.
    if((builder==='model'||builder.startsWith('$'))&&filename)return titleCase(filename);
    return titleCase(builder.replace(/^\$/,''));
  }
  // A generated view left on the project root is not a model the user opened.
  if(project?.model_entry)return fallback;
  const roots=[...new Set((project?.model.parts||[]).map(part=>part.name.split('/')[0]).filter(Boolean))];
  return roots.length===1?titleCase(roots[0]):fallback;
}
const toolTabs:Record<ToolTab,DockTab>={model:{id:'model',title:'Explorer',icon:'folder'},test:{id:'test',title:'Requirements',icon:'tests'},image:{id:'image',title:'Cadpad Cloud',icon:'image'},assistant:{id:'assistant',title:'Assistant',icon:'chat'}};
const toolIds=Object.keys(toolTabs) as ToolTab[];
const leftTools=new Set<ToolTab>(['model','test','image']);
function isProjectHome(project:Project){
  return !project.model_parent&&(!!project.model_entry||
    (!project.model.parts.length&&(project.external_tracking||project.saved_revision!=null)&&!project.display_error&&project.activity.at(-1)?.state!=='failed'));
}
function projectDocument(project:Project):DocumentTab{
  return {id:dockId(),workspace:project.workspace_id,name:modelTabTitle(project,project.name||'Untitled'),dirty:hasUnsavedChanges(project),projectHome:isProjectHome(project)};
}
function fresh(project:Project):Layout{
  const tab=projectDocument(project);
  // Activity-rail tools own the pane exclusively, like VS Code view containers.
  return {projectWorkspace:project.model_parent||project.workspace_id,canvas:group(tab.projectHome?[]:[tab.id]),left:group(['model']),right:group(['assistant']),documents:[tab],focus:tab.id,leftWidth:320,rightWidth:320,expanded:['model','assistant'],locations:{},sectionWeights:{}};
}
function exclusiveStack(tabs:string[],expanded:ToolTab[],side:'left'|'right',locations:Partial<Record<ToolTab,Area>>){
  const activity=tabs.filter(id=>side==='left'?leftTools.has(id as ToolTab):id==='assistant') as ToolTab[];
  if(activity.length<=1)return {tabs,expanded,locations};
  const preferred=(expanded.find(id=>activity.includes(id))??activity[0]) as ToolTab;
  const nextLocations={...locations};
  for(const id of activity)if(id!==preferred)nextLocations[id]=side;
  const kept=tabs.filter(id=>id===preferred||!activity.includes(id as ToolTab));
  return {tabs:kept.length?kept:[preferred],expanded:expanded.filter(id=>id===preferred||!activity.includes(id)),locations:nextLocations};
}
function exclusiveDock(node:DockNode,expanded:ToolTab[],side:'left'|'right',locations:Partial<Record<ToolTab,Area>>):{node:DockNode;expanded:ToolTab[];locations:Partial<Record<ToolTab,Area>>}{
  if(node.kind==='group'){
    const norm=exclusiveStack(node.tabs,expanded,side,locations);
    return {node:{...node,tabs:norm.tabs,active:norm.tabs.includes(node.active??'')?node.active:norm.tabs[0]??null},expanded:norm.expanded,locations:norm.locations};
  }
  const first=exclusiveDock(node.first,expanded,side,locations);
  const second=exclusiveDock(node.second,first.expanded,side,first.locations);
  if(!groups(first.node).some(g=>g.tabs.length))return second;
  if(!groups(second.node).some(g=>g.tabs.length))return first;
  return {node:{...node,first:first.node,second:second.node},expanded:second.expanded,locations:second.locations};
}
function restore(project:Project,known:Set<string>):Layout{
  const fallback=fresh(project);
  // Dragged sizes outlive a saved layout that cannot otherwise be reused.
  let kept=fallback;
  try{
    const text=localStorage.getItem(key)??localStorage.getItem('cadpad.dock-layout.v1');if(!text||text.length>64000)return fallback;
    const saved=JSON.parse(text) as Layout;
    const leftWidth=Number.isFinite(saved.leftWidth)?Math.max(220,Math.min(640,saved.leftWidth)):320,rightWidth=Number.isFinite(saved.rightWidth)?Math.max(220,Math.min(640,saved.rightWidth)):320;
    const sectionWeights=saved.sectionWeights&&typeof saved.sectionWeights==='object'?Object.fromEntries(Object.entries(saved.sectionWeights).filter(([id,value])=>toolIds.includes(id as ToolTab)&&Number.isFinite(value)&&Number(value)>0).map(([id,value])=>[id,Number(value)])) as Partial<Record<ToolTab,number>>:{};
    kept={...fallback,leftWidth,rightWidth,sectionWeights};
    const documents=Array.isArray(saved.documents)?saved.documents.filter(doc=>!doc.pending&&!doc.kind&&typeof doc.id==='string'&&typeof doc.name==='string'&&/^[\w-]+$/.test(doc.id)&&known.has(doc.workspace)&&(saved.projectWorkspace?known.has(saved.projectWorkspace):doc.workspace===project.workspace_id)).slice(0,32):[];
    const base=fallback.documents[0];
    const savedRoot=documents.find(doc=>doc.workspace===project.workspace_id&&!doc.modelEntry);
    if(saved.projectWorkspace&&!documents.some(doc=>doc.workspace===project.workspace_id)&&!(base.projectHome&&saved.projectWorkspace===project.workspace_id))return kept;
    const home=base.projectHome?{...base,id:savedRoot?.id??base.id}:undefined;
    const tabs=home?documents.filter(doc=>doc.workspace!==home.workspace||doc.modelEntry):documents;
    const canvas=validateDock(saved.canvas,new Set(tabs.map(doc=>doc.id)));
    const seen=new Set<string>(),left=validateDock(saved.left,new Set(toolIds),0,seen),right=validateDock(saved.right,new Set(toolIds),0,seen);
    if(!canvas)return kept;
    let expanded=(Array.isArray(saved.expanded)?saved.expanded:(left?groups(left):[]).concat(right?groups(right):[]).map(g=>g.active)).filter(id=>toolIds.includes(id as ToolTab)) as ToolTab[];
    let locations=saved.locations||{};
    const leftNorm=exclusiveDock(left??group(['model']),expanded,'left',locations);
    expanded=leftNorm.expanded;locations=leftNorm.locations;
    const rightNorm=exclusiveDock(right??group(['assistant']),expanded,'right',locations);
    expanded=rightNorm.expanded;locations=rightNorm.locations;
    expanded=[...new Set([...expanded,...groups(leftNorm.node).concat(groups(rightNorm.node)).filter(pane=>pane.tabs.length===1).flatMap(pane=>pane.tabs as ToolTab[])])];
    const sidebar={left:leftNorm.node,right:rightNorm.node,leftWidth,rightWidth,expanded,locations,sectionWeights};
    const used=new Set(groups(canvas).flatMap(g=>g.tabs));
    const restored:DocumentTab[]=tabs.filter(doc=>used.has(doc.id)).map(doc=>({...doc,projectHome:false,opening:false,checkingSource:false,name:modelTabTitle(undefined,doc.name,doc.modelEntry)}));
    if(home)restored.unshift(home);
    if(!restored.length)return {...fallback,...sidebar};
    return {...sidebar,projectWorkspace:saved.projectWorkspace??project.workspace_id,canvas,documents:restored,focus:groups(canvas).some(g=>g.active===saved.focus)?saved.focus:groups(canvas).map(g=>g.active).find(Boolean)??restored[0].id};
  }catch{return kept;}
}
/** Windows and Linux have the menu in the same row. */
function HeaderRow({onError,children}:{onError:(error:unknown)=>void;children:React.ReactNode}){
  return MAC?<>{children}</>:<div className="header-row"><MenuBar onError={onError}/>{children}</div>;
}
function Slot({host,className}:{host:HTMLElement;className:string}){
  const ref=useRef<HTMLDivElement>(null);useLayoutEffect(()=>{ref.current?.appendChild(host);return()=>host.remove();},[host]);return <div ref={ref} className={className}/>;
}
function WidthDivider({side,value,onChange}:{side:'left'|'right';value:number;onChange:(width:number)=>void}){
  const drag=useDividerDrag();
  const clamp=(width:number)=>Math.max(220,Math.min(640,window.innerWidth*.45,width));
  const resize=(width:number)=>onChange(clamp(width));
  const sidebarOf=(divider:Element)=>(side==='left'?divider.previousElementSibling:divider.nextElementSibling) as HTMLElement;
  const show=(divider:Element,width:number)=>{sidebarOf(divider).style.width=`${width}px`;divider.setAttribute('aria-valuenow',String(Math.round(width)));};
  return <div className="workbench-width-divider" role="separator" tabIndex={0} aria-label={`Resize ${side} sidebar`} aria-orientation="vertical" aria-valuemin={220} aria-valuemax={640} aria-valuenow={Math.round(value)} onDoubleClick={event=>{show(event.currentTarget,320);onChange(320);}} onPointerDown={event=>{if(event.button!==0)return;event.preventDefault();const divider=event.currentTarget,x=event.clientX;drag.start(event,value,move=>clamp(value+(move.clientX-x)*(side==='left'?1:-1)),width=>show(divider,width));}} onPointerMove={drag.move} onPointerUp={()=>drag.end(onChange)} onPointerCancel={()=>drag.end(onChange)} onLostPointerCapture={()=>drag.end(onChange)} onKeyDown={event=>{const delta=event.key==='ArrowRight'?10:event.key==='ArrowLeft'?-10:0;if(delta){event.preventDefault();resize(value+delta*(side==='left'?1:-1));}if(event.key==='Enter')onChange(320);}}/>;
}
export function Workbench(){
  const [opening,setOpening]=useState(false);
  const [layout,setLayout]=useState<Layout|null>(null),[failure,setFailure]=useState('');
  const [status,setStatus]=useState<HTMLElement|null>(null);
  const [updateChecks,setUpdateChecks]=useState(0);
  const [selections,setSelections]=useState<Record<string,SelectionContext>>({});
  const [referenceOffset,setReferenceOffset]=useState(0);
  const [known,setKnown]=useState<{workspace_id:string;name:string;running:number;model_parent?:string;project_directory?:string|null}[]>([]);
  const state=useRef(layout);state.current=layout;
  const activePane=useRef<HTMLElement|null>(null);
  type SwitcherTab={id:string;title:string;dirty:boolean;icon:'cube'|'file'|'chat'|'tests';area:'canvas'|'chats';groupId:string};
  type Switcher={tabs:SwitcherTab[];index:number;origin:string;originArea:'canvas'|'chats'};
  const [switcher,setSwitcher]=useState<Switcher|null>(null);
  const switcherRef=useRef<Switcher|null>(null);
  const ctrlDown=useRef(false);
  const advanceAt=useRef(0);
  const advanceOffset=useRef(0);
  const chatTabs=useRef(0);
  const projects=useRef(new Map<string,Project>());
  const menus=useRef(new Map<string,MessageSink<string>>()),views=useRef(new Map<string,MessageSink<any>>());
  const menuConnected=useRef<Promise<void>|null>(null),viewConnected=useRef<Promise<string>|null>(null);
  const waitingAction=useRef<string|null>(null);
  const hosts=useRef(new Map<string,HTMLElement>());
  const mounted=useRef(new Set<string>());
  const chromeId=useRef<string|null>(null);
  /** The model tab that was in front last. */
  const lastModel=useRef('');
  const chromeDocument=useRef<{project:string;document:DocumentTab}|null>(null);
  const previews=useRef(new Map<string,{stream:StlPreviewStream;onFrame:()=>void}>());
  const openTimings=useRef(new Map<string,ReturnType<typeof measureModelOpen>>());
  const openingModels=useRef(new Map<string,ModelOpen>());
  const memoryPolicy=useRef(Promise.resolve());
  const menuBridge=useRef<Channel<string>|null>(null),viewBridge=useRef<Channel<any>|null>(null);
  const offscreen=useRef<OffscreenCapture|null>(null);
  function captureOffscreen(request:Parameters<OffscreenCapture['capture']>[0]){return (offscreen.current??=new OffscreenCapture()).capture(request);}
  const modelViews=useRef(new Map<string,{workspace:string;sourceRevision:string}>());
  /** Model-view workspaces already sent for repair, so a failed repair cannot loop. */
  const repairedViews=useRef(new Set<string>());
  function host(id:string){if(!hosts.current.has(id)){const node=document.createElement('div');node.className='dock-content-host';hosts.current.set(id,node);}return hosts.current.get(id)!;}
  const header=host('$header'),rail=host('$rail'),notices=host('$notices');
  function pickChrome(documents:DocumentTab[],projectWorkspace:string|undefined){
    if(!documents.length){chromeDocument.current=null;return '';}
    const project=projectWorkspace||documents[0].workspace;
    // Sidebar ownership lasts for the project, independently of canvas tabs.
    if(chromeDocument.current?.project===project)return chromeDocument.current.document.id;
    const root=documents.find(doc=>!doc.kind&&doc.workspace===project&&!doc.modelEntry);
    const document=root??{id:dockId(),workspace:project,name:projects.current.get(project)?.name||'Project',dirty:false};
    chromeDocument.current={project,document};
    return document.id;
  }
  function publish(next:Layout){state.current=next;setLayout(next);}
  function update(fn:(current:Layout)=>Layout){if(state.current)publish(fn(state.current));}
  useEffect(()=>{let active=true;invoke<Project>('initialize').then(async project=>{
    if(!active)return;
    const all=await invoke<typeof known>('workspaces');
    if(!active)return;
    // Older builds could leave a model-view workspace focused; always restore from the project root.
    let root=project;
    if(project.model_parent){
      try{root=await invoke<Project>('project',{workspace:project.model_parent});}
      catch{if(active)setFailure(describeError('The focused model is missing its project. Open the project folder again.'));return;}
    }
    if(!active)return;
    projects.current.set(root.workspace_id,root);
    setKnown(all);
    const layout=restore(root,new Set([...all.map(ws=>ws.workspace_id),root.workspace_id]));
    // Reattach private model-view workspaces so Explorer reopen reuses them after relaunch.
    for(const doc of layout.documents){
      if(!doc.modelEntry||doc.modelEntry.project!==root.workspace_id)continue;
      modelViews.current.set(JSON.stringify([doc.modelEntry.project,doc.modelEntry.entry,doc.modelEntry.builder]),{workspace:doc.workspace,sourceRevision:root.revision});
    }
    publish(layout);
  }).catch(error=>{if(active)setFailure(describeError(error));});return()=>{active=false;};},[]);
  useEffect(()=>{if(!layout)return;const timer=setTimeout(()=>{try{localStorage.setItem(key,JSON.stringify(layout));}catch{}},200);return()=>clearTimeout(timer);},[layout]);
  const focusDoc=layout?.documents.find(doc=>doc.id===layout.focus);
  const recentModel=focusDoc?.opening||focusDoc?.pending?undefined:focusDoc?.modelEntry;
  useEffect(()=>{
    if(recentModel)rememberRecentModel(recentModel.project,recentModel.entry,recentModel.builder);
  },[recentModel]);
  const shownProject=layout?.documents.length?layout.projectWorkspace||layout.documents[0].workspace:undefined;
  const shownFolder=known.find(ws=>ws.workspace_id===shownProject)?.project_directory;
  useEffect(()=>{
    if(!layout)return;
    if(shownFolder)rememberRecentProject(shownFolder);
    void invoke('set_recent_projects',{projects:recentProjects(known,shownFolder)}).catch(error=>setFailure(describeError(error)));
  },[!!layout,known,shownFolder]);
  useLayoutEffect(()=>{
    const pane=layout?.focus?hosts.current.get(layout.focus)?.closest<HTMLElement>('[data-dock-group]'):null;
    if(pane?.isConnected)activePane.current=pane;
  },[layout?.focus]);
  useEffect(()=>{
    if(!layout)return;
    const live=new Set(layout.documents.map(doc=>doc.id));
    for(const id of openTimings.current.keys())if(!live.has(id))openTimings.current.delete(id);
    const loading=new Set(layout.documents.filter(doc=>doc.opening).map(doc=>doc.id));
    for(const id of previews.current.keys())if(!loading.has(id))previews.current.delete(id);
  },[layout?.documents]);
  const focusedWorkspace=layout?.documents.find(doc=>doc.id===layout.focus&&!doc.pending)?.workspace;
  useEffect(()=>{
    if(!focusedWorkspace)return;
    let active=true;
    void invoke('focus_project',{workspace:focusedWorkspace}).catch(error=>{if(active)setFailure(describeError(error));});
    return()=>{active=false;};
  },[focusedWorkspace]);
  const showGrid=useGridVisible();
  const shortcuts=useShortcuts();
  useEffect(()=>{void invoke('set_menu_shortcuts',{shortcuts:menuShortcuts(shortcuts)}).catch(error=>setFailure(describeError(error)));},[shortcuts]);
  useEffect(()=>{if(!layout||layout.documents.length)return;void invoke('update_native_menu',{status:{has_project:false,has_parts:false,working:false,busy:false,can_undo:false,editing:false,dimensions:false,grid:showGrid,advanced:false,document_name:'Cadpad',inspector:'',model_browser_open:false,motion_panel_open:false,has_selection:false,has_hidden_parts:false,selection_mode:'face',dimension_scope:'selected',workspaces:known.filter(ws=>!ws.model_parent).map(ws=>({id:ws.workspace_id,name:ws.name,selected:false,running:!!ws.running}))}}).catch(()=>{});},[layout?.documents.length,known,showGrid]);
  function focus(area:Area,groupId:string,tab:string){
    update(current=>{
      const node=groups(current[area]).find(g=>g.id===groupId);if(node?.active===tab&&(area!=='canvas'||current.focus===tab))return current;
      return {...current,[area]:updateGroup(current[area],groupId,g=>({...g,active:tab})),focus:area==='canvas'?tab:current.focus};
    });
  }
  function rememberProject(project:Project){
    setKnown(current=>{
      const existing=current.find(ws=>ws.workspace_id===project.workspace_id);
      const name=project.name||'Untitled';
      const directory=project.project_directory??existing?.project_directory;
      if(existing?.name===name&&existing?.project_directory===directory)return current;
      if(existing)return current.map(ws=>ws===existing?{...ws,name,project_directory:directory}:ws);
      return [...current,{workspace_id:project.workspace_id,name,running:0,project_directory:directory}];
    });
  }
  function openProject(project:Project,options?:{replace?:boolean}){
    projects.current.set(project.workspace_id,project);
    rememberProject(project);
    update(current=>{
      const doc=projectDocument(project);
      if(options?.replace||!current.documents.length){
        // Reuse the sidebar host session when reopening the same project after closing its canvas tab.
        const kept=current.documents.length===1?current.documents.find(item=>!item.kind&&item.workspace===project.workspace_id):undefined;
        if(kept)return {...current,projectWorkspace:project.workspace_id,documents:[{...doc,id:kept.id}],canvas:group(doc.projectHome?[]:[kept.id]),focus:kept.id};
        chatTabs.current=0;return {...current,projectWorkspace:project.workspace_id,documents:[doc],canvas:group(doc.projectHome?[]:[doc.id]),focus:doc.id};
      }
      const existing=current.documents.find(item=>!item.kind&&item.workspace===project.workspace_id);
      if(existing?.projectHome&&doc.projectHome)return current;
      if(existing){const owner=groups(current.canvas).find(g=>g.tabs.includes(existing.id));return {...current,focus:existing.id,canvas:owner?updateGroup(current.canvas,owner.id,g=>({...g,active:existing.id})):placeTab(current.canvas,existing.id,groups(current.canvas)[0].id)};}
      const target=groups(current.canvas).find(g=>g.tabs.includes(current.focus))||groups(current.canvas)[0];
      const open=new Set(groups(current.canvas).flatMap(pane=>pane.tabs));
      return {...current,documents:[...current.documents.filter(item=>item.projectHome||open.has(item.id)),doc],canvas:doc.projectHome?current.canvas:placeTab(current.canvas,doc.id,target.id),focus:doc.projectHome&&target.active?current.focus:doc.id};
    });
  }
  function focusDocument(id:string){
    const layout=state.current;if(!layout)return;
    const pane=groups(layout.canvas).find(group=>group.tabs.includes(id));
    if(pane)focus('canvas',pane.id,id);
    else update(current=>({...current,canvas:placeTab(current.canvas,id,groups(current.canvas)[0].id),focus:id}));
  }
  function closeDocument(id:string){
    update(current=>{
      if(!current.documents.some(doc=>doc.id===id))return current;
      const canvas=removeTab(current.canvas,id);
      const documents=current.documents.filter(doc=>doc.id!==id);
      const focus=current.focus===id?(groups(canvas).map(pane=>pane.active).find(Boolean)??documents[0]?.id??''):current.focus;
      return {...current,canvas,documents,focus};
    });
  }
  /** A preview the user worked with becomes a normal tab, which browsing no longer replaces. */
  function keepTabs(keep:(doc:DocumentTab)=>boolean){
    update(current=>current.documents.some(doc=>doc.preview&&keep(doc))
      ?{...current,documents:current.documents.map(doc=>doc.preview&&keep(doc)?{...doc,preview:false}:doc)}:current);
  }
  const keepTab=(id:string)=>keepTabs(doc=>doc.id===id);
  function releaseOpen(open:ModelOpen){
    open.cancelled=true;
    if(open.docId&&!open.docClosed){open.docClosed=true;closeDocument(open.docId);}
    if(!open.workspace||open.dropped||open.reused)return;
    open.dropped=true;
    if(modelViews.current.get(open.identity)?.workspace===open.workspace)modelViews.current.delete(open.identity);
    projects.current.delete(open.workspace);
    const workspace=open.workspace,jobId=open.jobId;
    if(jobId)void invoke('stop',{workspace,jobId}).catch(()=>{});
    void invoke('forget_workspace',{workspace}).catch(()=>{});
  }
  /** Project models that already have a workspace for the current sources: open tabs first. */
  function knownModelViews(){
    const current=state.current;if(!current)return [];
    const project=current.projectWorkspace||current.documents[0]?.workspace;
    const source=project?projects.current.get(project):undefined;
    const views=new Map<string,{entry:string;builder:string;workspace:string}>();
    for(const [identity,view] of modelViews.current){
      const [owner,entry,builder]=JSON.parse(identity) as string[];
      if(owner===project&&view.sourceRevision===source?.revision)views.set(JSON.stringify([entry,builder]),{entry,builder,workspace:view.workspace});
    }
    for(const doc of current.documents)if(!doc.pending&&doc.modelEntry?.project===project)views.set(JSON.stringify([doc.modelEntry.entry,doc.modelEntry.builder]),{entry:doc.modelEntry.entry,builder:doc.modelEntry.builder,workspace:doc.workspace});
    return [...views.values()];
  }
  /** A built workspace for a project model, without opening a tab (requirements, assistant). */
  async function ensureModelView(entry:string,builder:string){
    const current=state.current;if(!current)throw new Error('No project is open');
    const project=current.projectWorkspace||current.documents[0]?.workspace;
    const identity=JSON.stringify([project,entry,builder]);
    let workspace=knownModelViews().find(view=>view.entry===entry&&view.builder===builder)?.workspace;
    if(!workspace){
      const pending=openingModels.current.get(identity);
      if(pending&&!pending.cancelled){await pending.promise;workspace=knownModelViews().find(view=>view.entry===entry&&view.builder===builder)?.workspace;}
    }
    if(!workspace){
      const source=projects.current.get(project);
      if(!source)throw new Error('The project is still loading');
      const result=await invoke<{project:Project;job:unknown}>('open_project_model',{workspace:source.workspace_id,revision:source.revision,entry,builder,cachedView:modelViews.current.get(identity)?.workspace});
      workspace=result.project.workspace_id;
      if(modelViews.current.size>=128&&!modelViews.current.has(identity))modelViews.current.delete(modelViews.current.keys().next().value!);
      modelViews.current.set(identity,{workspace,sourceRevision:source.revision});
    }
    for(let attempt=0;attempt<2400;attempt++){
      let view:Project;
      try{view=await invoke<Project>('project',{workspace});}
      catch(error){
        // A cached background view can disappear (forgotten workspace); open it afresh once.
        if(attempt||current.documents.some(doc=>doc.workspace===workspace)||modelViews.current.get(identity)?.workspace!==workspace)throw error;
        modelViews.current.delete(identity);return ensureModelView(entry,builder);
      }
      if(!view.activity.some(job=>job.state==='queued'||job.state==='running'))return {workspace,revision:view.revision};
      await new Promise(resolve=>setTimeout(resolve,250));
    }
    throw new Error('The model is still building; try again shortly');
  }
  /** Stops every queued or running build of a model view that is no longer wanted. */
  function stopBuilds(workspace:string){
    const view=projects.current.get(workspace);
    for(const job of view?.activity??[])if(job.state==='queued'||job.state==='running')void invoke('stop',{workspace,jobId:job.id}).catch(()=>{});
  }
  /** Closing a model tab cancels its pending build; a still-opening tab releases its view. */
  function cancelClosedBuilds(ids:string[]){
    const current=state.current;if(!current)return;
    for(const id of ids){
      const doc=current.documents.find(item=>item.id===id);
      if(!doc?.modelEntry)continue;
      const open=[...openingModels.current.values()].find(item=>item.docId===id&&!item.cancelled);
      if(open){releaseOpen(open);continue;}
      if(doc.pending||current.documents.some(item=>!ids.includes(item.id)&&item.workspace===doc.workspace))continue;
      if(projects.current.get(doc.workspace)?.model_parent)stopBuilds(doc.workspace);
    }
  }
  async function openModel(document:string,entry:string,builder:string,sourceReload?:Promise<void>,repair=false,retryDoc?:string,preview=false){
    const started=performance.now();
    const current=state.current,source=current?.documents.find(doc=>doc.id===document)
      ??(chromeDocument.current?.document.id===document?chromeDocument.current.document:undefined);
    if(!current||!source)return;
    const project=current.projectWorkspace||source.workspace;
    const root=current.documents.find(doc=>doc.workspace===project&&!doc.modelEntry)||source;
    const identity=JSON.stringify([project,entry,builder]);
    const existing=current.documents.find(doc=>!doc.pending&&doc.modelEntry?.project===project&&doc.modelEntry.entry===entry&&doc.modelEntry.builder===builder);
    const retrying=retryDoc?current.documents.find(doc=>doc.id===retryDoc&&doc.pending):undefined;
    const pending=openingModels.current.get(identity);
    if(pending&&!pending.cancelled){
      if(current.documents.some(doc=>doc.id===pending.docId)){
        focusDocument(pending.docId);
        if(!preview)keepTab(pending.docId);
        return pending.promise;
      }
      pending.cancelled=true;
      pending.docClosed=true;
    }
    const allocating=[...openingModels.current.values()].filter(open=>!open.cancelled&&!open.docId).length;
    const pane=groups(current.canvas).find(pane=>pane.tabs.includes(current.focus))||groups(current.canvas)[0];
    const replaced=preview&&!existing&&!retrying?current.documents.find(doc=>doc.preview&&!doc.dirty&&pane.tabs.includes(doc.id)):undefined;
    if(!existing&&current.documents.length+allocating-(replaced?1:0)>=32){setFailure('Close a model tab before opening another.');return;}
    const sourceSnapshot=()=>projects.current.get(project)||projects.current.get(root.workspace)||projects.current.get(source.workspace);
    const initialSource=sourceSnapshot();
    if(!initialSource)return;
    if(existing){
      focusDocument(existing.id);
      if(!preview&&!repair)keepTab(existing.id);
      const view=projects.current.get(existing.workspace);
      const busy=!view||view.activity.some(job=>job.state==='queued'||job.state==='running');
      if(repair?busy:builder!=='$file'||!/\.stl$/i.test(entry)||!initialSource.external_tracking||existing.opening||existing.dirty||busy)return;
    }
    const open:ModelOpen={identity,cancelled:false,dropped:false,reused:false,docClosed:false,workspace:'',jobId:'',docId:'',promise:Promise.resolve()};
    const timing=measureModelOpen(entry,builder,started,()=>open.reused);
    openingModels.current.set(identity,open);
    const placeholder:DocumentTab=existing??retrying??{id:dockId(),workspace:project,name:modelTabTitle(undefined,entry,{entry,builder}),dirty:false,preview,pending:true,opening:true,modelEntry:{entry,builder,project}};
    open.docId=placeholder.id;
    if(!existing)openTimings.current.set(placeholder.id,timing);
    let meshPreview:Channel<ArrayBuffer>|undefined;
    if(!existing&&builder==='$file'&&/\.stl$/i.test(entry)){
      const stream=new StlPreviewStream();
      previews.current.set(placeholder.id,{stream,onFrame:()=>timing('preview')});
      meshPreview=new Channel<ArrayBuffer>();
      meshPreview.onmessage=chunk=>{
        if(!open.cancelled&&state.current?.documents.some(doc=>doc.id===open.docId&&doc.opening))stream.push(chunk);
      };
    }
    if(retrying)update(layout=>({...layout,documents:layout.documents.map(doc=>doc.id===open.docId?{...doc,opening:true,failure:undefined}:doc)}));
    else if(!existing){
      update(layout=>{
        const target=groups(layout.canvas).find(pane=>pane.tabs.includes(layout.focus))||groups(layout.canvas)[0];
        return {...layout,documents:[...layout.documents,placeholder],canvas:placeTab(layout.canvas,placeholder.id,target.id,'center',replaced?.id),focus:placeholder.id};
      });
      // The new tab takes the old preview's place first, so the pane never empties in between.
      if(replaced){cancelClosedBuilds([replaced.id]);closeDocument(replaced.id);}
    }
    else update(layout=>({...layout,documents:layout.documents.map(doc=>doc.id===open.docId?{...doc,checkingSource:true}:doc)}));
    const task=(async()=>{
      try{
        if(sourceReload)await sourceReload;
        if(open.cancelled||state.current?.projectWorkspace!==current.projectWorkspace||
          !state.current?.documents.some(doc=>doc.id===open.docId))return;
        const sourceProject=sourceSnapshot()??initialSource;
        const cached=modelViews.current.get(identity);
        const cachedWorkspace=existing?.workspace??(cached?.sourceRevision===sourceProject.revision?cached.workspace:undefined);
        let result:{project:Project;job?:unknown}|undefined;
        if(!repair&&cached?.sourceRevision===sourceProject.revision&&!sourceProject.external_tracking){
          try{result={project:await invoke<Project>('project',{workspace:cached.workspace})};}
          catch{modelViews.current.delete(identity);}
        }
        result??=await invoke<{project:Project;job:unknown}>('open_project_model',{workspace:sourceProject.workspace_id,revision:sourceProject.revision,entry,builder,cachedView:cachedWorkspace,preview:meshPreview});
        timing('backend');
        const job=modelJob(result.job)??modelJob(result.project.activity.find(item=>['queued','running'].includes(item.state))??result.project.activity.at(-1));
        open.workspace=result.project.workspace_id;
        open.reused=open.workspace===cachedWorkspace;
        open.jobId=job?.id??'';
        const live=state.current?.documents.find(doc=>doc.id===open.docId);
        if(open.cancelled||state.current?.projectWorkspace!==project||!live||
          (existing&&(live.workspace!==existing.workspace||live.dirty&&!repair))){
          if(existing)open.docClosed=true;
          releaseOpen(open);
          return;
        }
        if(existing&&open.reused)return;
        if(existing)openTimings.current.set(existing.id,timing);
        if(modelViews.current.size>=128&&!modelViews.current.has(identity))modelViews.current.delete(modelViews.current.keys().next().value!);
        modelViews.current.set(identity,{workspace:result.project.workspace_id,sourceRevision:sourceProject.revision});
        // The tab now shows a fresh view: the build of the one it replaces is superseded.
        if(existing&&existing.workspace!==result.project.workspace_id)stopBuilds(existing.workspace);
        projects.current.set(result.project.workspace_id,result.project);
        update(layout=>({...layout,documents:layout.documents.map(doc=>doc.id===open.docId?{...doc,workspace:result.project.workspace_id,pending:false,opening:true,failure:undefined,dirty:hasUnsavedChanges(result.project)}:doc)}));
        if(open.cancelled)releaseOpen(open);
      }catch(error){
        const gone=removedFile(error);
        const live=!open.cancelled&&state.current?.projectWorkspace===project&&state.current.documents.some(doc=>doc.id===open.docId);
        if(!existing&&live&&!gone){
          // Never leave the spinner up: the tab shows the failure with a Retry.
          update(layout=>({...layout,documents:layout.documents.map(doc=>doc.id===open.docId?{...doc,opening:false,pending:true,failure:describeError(error)}:doc)}));
        }else{
          if(!open.cancelled&&state.current?.projectWorkspace===project&&!gone)setFailure(describeError(error));
          if(!existing)closeDocument(open.docId);
        }
      }finally{
        if(openingModels.current.get(identity)===open){
          openingModels.current.delete(identity);
          if(existing)update(layout=>({...layout,documents:layout.documents.map(doc=>doc.id===open.docId?{...doc,checkingSource:false}:doc)}));
        }
      }
    })();
    open.promise=task;
    return task;
  }
  /** A model tab whose workspace stopped building its model (an older external reload
   * swapped in the project's own entry) reopens the model into a fresh view. */
  function repairModelView(id:string,project:Project){
    const doc=state.current?.documents.find(item=>item.id===id);
    const target=doc?.modelEntry;
    if(!doc||!target||target.builder==='$group'||doc.pending||doc.opening||doc.checkingSource||!project.model_parent||doc.workspace!==project.workspace_id)return;
    if(project.model_entry?.entry===target.entry&&project.model_entry.builder===target.builder)return;
    if(project.activity.some(job=>job.state==='queued'||job.state==='running'))return;
    if(repairedViews.current.has(project.workspace_id))return;
    repairedViews.current.add(project.workspace_id);
    // The broken view cannot be reused, so drop it from the reuse cache before reopening.
    modelViews.current.delete(JSON.stringify([target.project,target.entry,target.builder]));
    queueMicrotask(()=>void openModel(id,target.entry,target.builder,undefined,true));
  }
  async function openWorkspace(workspace:string){try{openProject(await invoke<Project>('project',{workspace}),{replace:true});}catch(error){setFailure(describeError(error));}}
  async function forgetRecent(workspace:string){
    try{
      await invoke('forget_workspace',{workspace});
      projects.current.delete(workspace);
      setKnown(current=>current.filter(ws=>ws.workspace_id!==workspace));
      if(state.current?.documents.some(doc=>doc.workspace===workspace))update(current=>{
        let canvas=current.canvas,documents=current.documents,focus=current.focus;
        for(const doc of current.documents.filter(item=>item.workspace===workspace)){canvas=removeTab(canvas,doc.id);documents=documents.filter(item=>item.id!==doc.id);if(focus===doc.id)focus=groups(canvas).map(g=>g.active).find(Boolean)??'';}
        return {...current,canvas,documents,focus};
      });
    }catch(error){setFailure(describeError(error));}
  }
  async function clearRecent(){
    try{
      await invoke('forget_workspaces');
      projects.current.clear();
      setKnown([]);
      if(state.current&&state.current.documents.length)update(current=>({...current,canvas:group([]),documents:[],focus:''}));
    }catch(error){setFailure(describeError(error));}
  }
  function openChanges(){update(current=>{
    const existing=current.documents.find(doc=>doc.kind==='changes');
    const target=groups(current.canvas).find(pane=>pane.tabs.includes(existing?.id||current.focus))||groups(current.canvas)[0];
    const doc=existing??{id:dockId(),kind:'changes' as const,workspace:current.projectWorkspace||current.documents[0].workspace,name:'Files changed',dirty:false};
    return {...current,documents:existing?current.documents:[...current.documents,doc],canvas:placeTab(current.canvas,doc.id,target.id),focus:doc.id};
  });}
  function openPlan(chatId:string,planId:string,name:string){update(current=>{
    if(!current.documents.length)return current;
    const existing=current.documents.find(doc=>doc.plan?.planId===planId);
    const target=groups(current.canvas).find(pane=>pane.tabs.includes(existing?.id||current.focus))||groups(current.canvas)[0];
    const doc:DocumentTab=existing??{id:dockId(),kind:'plan',plan:{chatId,planId},workspace:current.projectWorkspace||current.documents[0].workspace,name,dirty:false};
    return {...current,documents:existing?current.documents:[...current.documents,doc],canvas:existing&&target.tabs.includes(doc.id)?updateGroup(current.canvas,target.id,pane=>({...pane,active:doc.id})):placeTab(current.canvas,doc.id,target.id),focus:doc.id};
  });}
  function namePlan(planId:string,name:string){update(current=>current.documents.some(doc=>doc.plan?.planId===planId&&doc.name!==name)
    ?{...current,documents:current.documents.map(doc=>doc.plan?.planId===planId?{...doc,name}:doc)}:current);}
  function closeChanges(){const doc=state.current?.documents.find(doc=>doc.kind==='changes');if(doc)closeTabs('canvas',[doc.id]);}
  function closeTabs(area:Area,ids:string[]){if(!ids.length)return;cancelClosedBuilds(ids);update(current=>{
    const owner=groups(current.canvas).find(pane=>pane.tabs.includes(current.focus));
    let tree=current[area];
    for(const id of ids)tree=removeTab(tree,id);
    const next={...current,[area]:tree};
    const canvasTabs=groups(next.canvas).flatMap(pane=>pane.tabs);
    // Keep one session alive to host the project's remaining chat tabs.
    const documents=current.documents.filter(doc=>doc.projectHome||canvasTabs.includes(doc.id));
    if(!documents.length&&chatTabs.current){
      const session=current.documents.find(doc=>doc.id===current.focus)??current.documents[0];
      if(session)documents.push(session);
    }
    const focus=documents.some(doc=>doc.id===current.focus)?current.focus:
      groups(next.canvas).find(pane=>pane.id===owner?.id)?.active??groups(next.canvas).map(pane=>pane.active).find(Boolean)??documents[0]?.id??'';
    return {...next,documents,focus};
  });}
  const modelTabs=(entry:string)=>{
    const current=state.current;
    return current?.documents.filter(doc=>doc.modelEntry?.entry===entry&&doc.modelEntry.project===current.projectWorkspace)??[];
  };
  function closeModel(entry:string){
    closeTabs('canvas',modelTabs(entry).map(doc=>doc.id));
    // A model restored or created at this path later must be read from disk again.
    for(const identity of [...modelViews.current.keys()]){
      const [owner,path]=JSON.parse(identity) as string[];
      if(owner===state.current?.projectWorkspace&&path===entry)modelViews.current.delete(identity);
    }
  }
  /** Project file behind a tab, when it has one. */
  function tabFile(doc:DocumentTab){
    if(doc.kind||doc.pending||doc.opening||doc.failure||doc.projectHome)return undefined;
    if(doc.modelEntry)return doc.modelEntry.project===state.current?.projectWorkspace?doc.modelEntry.entry:undefined;
    const project=projects.current.get(doc.workspace);
    return doc.workspace===state.current?.projectWorkspace&&project?.external_tracking&&project.entry_point?.endsWith('.cadpad')?project.entry_point:undefined;
  }
  /** Tabs whose file is gone: a saved model closes, one with unsaved changes stays and is marked. */
  async function checkTabFiles(project:string,active:()=>boolean){
    const missing=async()=>{
      const paths=[...new Set(state.current?.documents.flatMap(doc=>tabFile(doc)??[])??[])];
      const gone=paths.length?await invoke<string[]>('missing_project_files',{workspace:project,paths}):[];
      return new Set(Array.isArray(gone)?gone:[]);
    };
    let gone=await missing();
    if(gone.size){
      // Editors and Git replace a file by removing it first, so look again before acting.
      await new Promise(resolve=>setTimeout(resolve,700));
      if(!active())return;
      gone=await missing();
    }
    // An agent's rename moves the model along with its file; its tab only learns the new path later.
    const moved=new Set<string>();
    for(const doc of state.current?.documents??[]){
      const file=tabFile(doc);
      if(!file||!gone.has(file)||!doc.modelEntry)continue;
      const live=await invoke<Project>('project',{workspace:doc.workspace}).catch(()=>null);
      if(live?.model_entry&&live.model_entry.entry!==file)moved.add(doc.id);
    }
    const current=state.current;
    if(!active()||!current||current.projectWorkspace!==project)return;
    const lost=current.documents.filter(doc=>{const file=tabFile(doc);return !!file&&gone.has(file)&&!moved.has(doc.id);});
    const closing=lost.filter(doc=>doc.modelEntry&&!doc.dirty),marked=new Set(lost.filter(doc=>!closing.includes(doc)).map(doc=>doc.id));
    if(current.documents.some(doc=>!!doc.missing!==marked.has(doc.id)))update(layout=>({...layout,documents:layout.documents.map(doc=>!!doc.missing===marked.has(doc.id)?doc:{...doc,missing:marked.has(doc.id)})}));
    if(!closing.length)return;
    for(const file of new Set(closing.map(doc=>doc.modelEntry!.entry)))closeModel(file);
    showDeletionNote({project,message:closing.length===1?`Closed ${tabTitle(closing[0])}. Its file was deleted from disk.`:`Closed ${closing.length} models. Their files were deleted from disk.`});
  }
  const checkFiles=useRef(checkTabFiles);checkFiles.current=checkTabFiles;
  const filesProject=layout?.projectWorkspace;
  const openFiles=JSON.stringify(layout?.documents.flatMap(doc=>tabFile(doc)??[])??[]);
  useEffect(()=>{
    if(!filesProject||openFiles==='[]')return;
    let active=true,running=false,again=false;
    const check=async()=>{
      if(running){again=true;return;}
      running=true;
      do{again=false;await checkFiles.current(filesProject,()=>active).catch(()=>{});}while(active&&again);
      running=false;
    };
    const stop=watchProjectFiles(filesProject,()=>{void check();});
    void check();
    return()=>{active=false;stop();};
  },[filesProject,openFiles]);
  const [modelNames,setModelNames]=useState<Record<string,string>>({});
  /** A model tab shows the name stored in its file, like Explorer; other tabs keep their own. */
  const tabTitle=(doc:DocumentTab)=>doc.modelEntry?.builder==='$native'&&modelNames[doc.modelEntry.entry]||doc.name;
  function chatStrips(){
    return [...document.querySelectorAll<HTMLElement>('[data-dock-area="chats"] [data-dock-group]')].flatMap(dock=>{
      if(dock.closest('[hidden]'))return [];
      const buttons=[...dock.querySelectorAll<HTMLElement>(':scope > .dock-tabs [role="tab"]')];
      if(!buttons.length)return [];
      const groupId=dock.dataset.dockGroup||'';
      const selected=buttons.find(button=>button.getAttribute('aria-selected')==='true')?.dataset.tab||buttons[0].dataset.tab||'';
      const tabs:SwitcherTab[]=buttons.map(button=>({id:button.dataset.tab||'',title:button.querySelector('span')?.textContent?.trim()||'Chat',dirty:false,icon:'chat',area:'chats',groupId}));
      return [{groupId,selected,tabs}];
    });
  }
  function resolveTabStrip(){
    const current=state.current;if(!current)return null;
    const pane=activePane.current?.isConnected?activePane.current:null;
    const dock=pane?.matches('[data-dock-group]')?pane:pane?.closest<HTMLElement>('[data-dock-group]')??null;
    const area=dock?.closest<HTMLElement>('[data-dock-area]')?.dataset.dockArea;
    const chats=chatStrips();
    const focusedChat=area==='chats'&&dock?chats.find(strip=>strip.groupId===(dock.dataset.dockGroup||'')):undefined;
    const orderedChats=focusedChat?[focusedChat,...chats.filter(strip=>strip.groupId!==focusedChat.groupId)]:chats;
    const chatTabs=orderedChats.flatMap(strip=>strip.tabs);
    const focusedCanvas=area==='canvas'&&dock?.dataset.dockGroup?groups(current.canvas).find(group=>group.id===dock.dataset.dockGroup):undefined;
    const owner=focusedCanvas??groups(current.canvas).find(group=>group.tabs.includes(current.focus));
    const canvasSelected=owner?((focusedCanvas?.active&&owner.tabs.includes(focusedCanvas.active)?focusedCanvas.active:undefined)??(owner.tabs.includes(current.focus)?current.focus:owner.active??owner.tabs[0])??''):'';
    const canvasTabs:SwitcherTab[]=owner&&canvasSelected?owner.tabs.map(id=>{const doc=current.documents.find(item=>item.id===id);return {id,title:doc?tabTitle(doc):'Tab',dirty:!!doc?.dirty,icon:doc?.kind==='plan'?'tests':doc?.kind?'file':'cube',area:'canvas',groupId:owner.id};}):[];
    let origin:{id:string;area:'canvas'|'chats'}|null=null;
    if(focusedChat?.selected)origin={id:focusedChat.selected,area:'chats'};
    else if(canvasSelected)origin={id:canvasSelected,area:'canvas'};
    else{const strip=orderedChats.find(item=>item.selected);if(strip)origin={id:strip.selected,area:'chats'};}
    if(!origin)return null;
    const tabs=origin.area==='chats'?[...chatTabs,...canvasTabs]:[...canvasTabs,...chatTabs];
    const selectedIndex=tabs.findIndex(tab=>tab.area===origin.area&&tab.id===origin.id);
    if(tabs.length<2||selectedIndex<0)return null;
    return {tabs,selectedIndex,origin};
  }
  function activateTab(area:'canvas'|'chats',groupId:string,id:string){
    const group=[...document.querySelectorAll<HTMLElement>(`[data-dock-area="${area}"] [data-dock-group]`)].find(node=>node.dataset.dockGroup===groupId);
    if(group)activePane.current=group;
    if(area==='chats'){
      [...group?.querySelectorAll<HTMLElement>(':scope > .dock-tabs [role="tab"]')||[]].find(button=>button.dataset.tab===id)?.click();
      return;
    }
    focus('canvas',groupId,id);
  }
  function showSwitcher(next:Switcher|null){switcherRef.current=next;setSwitcher(next);}
  function advanceSwitcher(offset:number){
    const now=performance.now();
    // The menu accelerator and the keydown can both report one Ctrl+Tab.
    if(offset===advanceOffset.current&&now-advanceAt.current<16)return;
    advanceAt.current=now;advanceOffset.current=offset;
    const open=switcherRef.current;
    if(open){showSwitcher({...open,index:(open.index+offset+open.tabs.length)%open.tabs.length});return;}
    const strip=resolveTabStrip();if(!strip)return;
    showSwitcher({tabs:strip.tabs,origin:strip.origin.id,originArea:strip.origin.area,index:(strip.selectedIndex+offset+strip.tabs.length)%strip.tabs.length});
  }
  function commitSwitcher(){
    const open=switcherRef.current;if(!open)return;
    showSwitcher(null);
    const tab=open.tabs[open.index];
    if(tab&&(tab.id!==open.origin||tab.area!==open.originArea))activateTab(tab.area,tab.groupId,tab.id);
  }
  function cancelSwitcher(){if(switcherRef.current)showSwitcher(null);}
  function cycleImmediately(offset:number){
    const strip=resolveTabStrip();if(!strip)return;
    const tab=strip.tabs[(strip.selectedIndex+offset+strip.tabs.length)%strip.tabs.length];
    if(tab&&(tab.id!==strip.origin.id||tab.area!==strip.origin.area))activateTab(tab.area,tab.groupId,tab.id);
  }
  function closeActiveTab(){
    const current=state.current;if(!current)return;
    const pane=activePane.current?.isConnected?activePane.current:null;
    const area=pane?.closest<HTMLElement>('[data-dock-area]')?.dataset.dockArea;
    if(area==='chats'){
      const tab=pane?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.dataset.tab;
      if(tab)pane?.dispatchEvent(new CustomEvent('cadpad-close-chat',{bubbles:true,detail:{chatId:tab}}));
      return;
    }
    if(pane&&area==='canvas'){
      const tab=groups(current.canvas).find(group=>group.id===pane.dataset.dockGroup)?.active;
      if(tab){closeTabs('canvas',[tab]);return;}
    }else if(pane&&(area==='left'||area==='right')){
      // Activity-rail panels stay open; only their nested content tabs close.
      const chat=pane.querySelector<HTMLElement>('.dock-chats .dock-group.focused')??pane.querySelector<HTMLElement>('.dock-chats .dock-group');
      const tab=chat?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.dataset.tab;
      if(tab)chat?.dispatchEvent(new CustomEvent('cadpad-close-chat',{bubbles:true,detail:{chatId:tab}}));
      return;
    }
    const canvas=groups(current.canvas).find(pane=>pane.tabs.includes(current.focus));
    if(canvas?.active){closeTabs('canvas',[canvas.active]);return;}
    const chat=document.querySelector<HTMLElement>('.docked-sidebar .dock-chats .dock-group.focused')??document.querySelector<HTMLElement>('.docked-sidebar .dock-chats .dock-group');
    const tab=chat?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.dataset.tab;
    if(tab){chat?.dispatchEvent(new CustomEvent('cadpad-close-chat',{bubbles:true,detail:{chatId:tab}}));return;}
    // An explicit close with no tabs can dismiss the remaining project session.
    if(current.documents.length&&!chatTabs.current&&!groups(current.canvas).some(pane=>pane.tabs.length)){
      update(layout=>({...layout,documents:[],focus:''}));
    }
  }
  useEffect(()=>{
    const remember=(event:Event)=>{
      const pane=(event.target as Element|null)?.closest?.<HTMLElement>('[data-dock-group],[data-sidebar-section]');
      if(pane)activePane.current=pane;
    };
    const chatsChanged=(event:Event)=>{
      const previous=chatTabs.current;
      const {count}=(event as CustomEvent<{count:number}>).detail;
      chatTabs.current=count;
      if(previous>0&&count===0&&state.current?.expanded.includes('assistant'))showTool('assistant',true);
    };
    // Working in a canvas (orbit, zoom, pick, tools) keeps the model that was only being previewed.
    const interact=(event:Event)=>{
      const target=event.target as Element|null;
      if(!target?.closest?.('[data-dock-area="canvas"] .dock-body'))return;
      const id=target.closest<HTMLElement>('[data-dock-group]')?.dataset.dockGroup;
      const active=state.current&&groups(state.current.canvas).find(pane=>pane.id===id)?.active;
      if(active)keepTab(active);
    };
    document.addEventListener('pointerdown',interact,true);document.addEventListener('wheel',interact,{capture:true,passive:true});
    document.addEventListener('pointerdown',remember,true);document.addEventListener('focusin',remember,true);
    document.addEventListener('cadpad-chat-tabs-change',chatsChanged);
    return()=>{document.removeEventListener('pointerdown',interact,true);document.removeEventListener('wheel',interact,true);document.removeEventListener('pointerdown',remember,true);document.removeEventListener('focusin',remember,true);document.removeEventListener('cadpad-chat-tabs-change',chatsChanged);};
  },[]);
  function toggleSection(tool:ToolTab){update(current=>({...current,expanded:current.expanded.includes(tool)?current.expanded.filter(id=>id!==tool):[...current.expanded,tool]}));}
  function showTool(tool:ToolTab,toggle=false){
    update(current=>{
    const home: 'left'|'right'=tool==='assistant'?'right':'left';
    const remembered=current.locations[tool]==='left'||current.locations[tool]==='right'?current.locations[tool] as 'left'|'right':home;
    let area:'left'|'right'|null=null;
    for(const side of ['left','right'] as const)if(groups(current[side]).some(g=>g.tabs.includes(tool))){area=side;break;}
    const shown=!!area&&current.expanded.includes(tool);
    if(toggle&&shown&&area)return {...current,[area]:removeTab(current[area],tool),expanded:current.expanded.filter(id=>id!==tool),locations:{...current.locations,[tool]:area}};
    const target=area??remembered,other: 'left'|'right'=target==='left'?'right':'left';
    const targetTabs=groups(current[target]).flatMap(g=>g.tabs);
    if(targetTabs.length===1&&targetTabs[0]===tool)return current.expanded.includes(tool)?current:{...current,expanded:[...current.expanded,tool]};
    const displaced=targetTabs.filter(id=>id!==tool) as ToolTab[];
    const otherTree=groups(current[other]).some(g=>g.tabs.includes(tool))?removeTab(current[other],tool):current[other];
    const locations={...current.locations,[tool]:target,...Object.fromEntries(displaced.map(id=>[id,target]))};
    const expanded=[...current.expanded.filter(id=>id!==tool&&!displaced.includes(id as ToolTab)&&groups(otherTree).some(g=>g.tabs.includes(id))),tool] as ToolTab[];
    return {...current,[target]:group([tool],tool),[other]:otherTree,expanded,locations};
  });}
  function drop(area:Area,tab:string,source:string,target:string,edge:DockEdge,before?:string,payload?:DockDragPayload){
    if(area==='canvas'&&source!=='canvas'||area!=='canvas'&&source==='canvas')return;
    update(current=>{
      const incoming=(payload?.tabs||[tab]).filter(id=>area==='canvas'?current.documents.some(doc=>doc.id===id):toolIds.includes(id as ToolTab));
      if(!incoming.length||!groups(current[area]).some(g=>g.id===target))return current;
      const active=incoming.includes(tab)?tab:incoming[0];
      if(area==='canvas')current={...current,documents:current.documents.map(doc=>doc.preview&&incoming.includes(doc.id)?{...doc,preview:false}:doc)};
      const owner=groups(current[area]).find(g=>g.id===target)!;
      // Dragging the only model tab to an edge creates a second camera view.
      if(area==='canvas'&&edge!=='center'&&payload?.kind!=='group'&&incoming.length===1&&owner.tabs.length===1&&owner.tabs[0]===active){
        const original=current.documents.find(doc=>doc.id===active);if(!original||original.kind||current.documents.length>=32)return current;
        const duplicate={...original,id:dockId()};
        return {...current,documents:[...current.documents,duplicate],canvas:placeTab(current.canvas,duplicate.id,target,edge),focus:duplicate.id};
      }
      let next={...current,[area]:placeTabs(current[area],incoming,target,edge,edge==='center'?before:undefined,active)};
      if(area!=='canvas'){
        const other=area==='left'?'right':'left';
        const tools=incoming.filter(id=>toolIds.includes(id as ToolTab)) as ToolTab[];
        next={...next,[other]:incoming.reduce((tree,id)=>removeTab(tree,id),current[other]),locations:{...current.locations,...Object.fromEntries(incoming.map(id=>[id,area]))},expanded:[...new Set([...current.expanded,...tools])]};
      }else next.focus=active;
      return next;
    });
  }

  function split(area:Area,groupId:string,axis:'horizontal'|'vertical'){
    update(current=>{
      const owner=groups(current[area]).find(g=>g.id===groupId);if(!owner?.active)return current;
      const edge=axis==='horizontal'?'right':'bottom';
      if(area==='canvas'){
        const source=current.documents.find(doc=>doc.id===owner.active);if(!source||source.kind||current.documents.length>=32)return current;
        const doc={...source,id:dockId(),preview:false};return {...current,documents:[...current.documents.map(item=>item.id===source.id&&item.preview?{...item,preview:false}:item),doc],canvas:placeTab(current.canvas,doc.id,groupId,edge),focus:doc.id};
      }
      return current;
    });
  }
  async function action(command:string){
    const current=state.current;if(!current)return;
    const resolved=command==='new'?'new-model':command;
    const menu=menus.current.get(current.focus);
    if(menu){menu.onmessage(resolved);return;}
    if(!['new-model','new-project','open','settings'].includes(resolved))return;
    if(resolved==='open'){
      if(opening)return;
      setOpening(true);
      try{
        const result=await invoke<{cancelled?:boolean;project:Project}>('open_project');
        if(!result.cancelled)openProject(result.project,{replace:true});
      }catch(error){setFailure(describeError(error));}finally{setOpening(false);}
      return;
    }
    const createModel=resolved==='new-model'||resolved==='new-project';
    waitingAction.current=createModel?null:resolved;
    try{
      const draft=await invoke<Project>('new_scratchpad');
      if(resolved==='new-project'){
        const created=await invoke<Project&{cancelled?:boolean}>('save_project',{workspace:draft.workspace_id,revision:draft.revision,saveAs:true});
        if(!created.cancelled)openProject(created,{replace:true});
      }else openProject(draft);
    }catch(error){waitingAction.current=null;setFailure(describeError(error));}
  }
  function connectMenu(id:string,channel:MessageSink<string>){
    menus.current.set(id,channel);
    const connection=ensureMenu();
    if(waitingAction.current&&state.current?.focus===id){const pending=waitingAction.current;waitingAction.current=null;queueMicrotask(()=>channel.onmessage(pending));}
    return connection;
  }
  /** A model that the file manager asked Cadpad to open. Only Windows and Linux start apps this way. */
  async function openRequestedFile(){
    if(MAC)return;
    try{
      const result=await invoke<{project:Project;entry:string}|null>('open_requested_file');
      if(!result?.project)return;
      openProject(result.project,{replace:true});
      const workspace=result.project.workspace_id;
      const document=()=>state.current?.projectWorkspace===workspace?state.current.documents.find(doc=>doc.workspace===workspace)?.id:undefined;
      // Opening a folder builds it, which replaces the revision a model opens from.
      let project=result.project;
      while(document()&&project.activity.some(job=>job.state==='queued'||job.state==='running')){
        await new Promise(resolve=>setTimeout(resolve,100));
        project=await invoke<Project>('project',{workspace});
      }
      const id=document();if(!id)return;
      projects.current.set(workspace,project);
      void openModel(id,result.entry,'$native');
    }catch(error){setFailure(describeError(error));}
  }
  const runMenu=useRef<((command:string)=>void)|null>(null);
  function ensureMenu(){
    if(!menuConnected.current){const bridge=menuBridge.current=new Channel<string>();const run=runMenu.current=(command:string)=>{
      if(command==='fullscreen'||command==='exit'){void invoke('window_command',{command}).catch(error=>setFailure(describeError(error)));return;}
      if(command==='open-requested'){void openRequestedFile();return;}
      if(command==='check-updates'){setUpdateChecks(count=>count+1);return;}
      if(command==='close-tab'){closeActiveTab();return;}
      if(command==='next-tab'||command==='previous-tab'){const offset=command==='previous-tab'?-1:1;if(ctrlDown.current||switcherRef.current)advanceSwitcher(offset);else cycleImmediately(offset);return;}
      if(command==='grid'){toggleGridVisible();return;}
      if(command==='split-right'||command==='split-down'){const current=state.current;const owner=current?groups(current.canvas).find(g=>g.tabs.includes(current.focus)):null;if(owner)split('canvas',owner.id,command==='split-right'?'horizontal':'vertical');return;}
      if(command.startsWith('workspace:')){void openWorkspace(command.slice(10));return;}
      const active=state.current?.focus;const target=(active?menus.current.get(active):null)??menus.current.get(chromeId.current||'');if(target)target.onmessage(command);else void action(command);
    };bridge.onmessage=command=>{if(!captureMenuCommand(command)&&!alreadyHandled(command,'menu'))run(command);};menuConnected.current=invoke<void>('connect_native_menu',{channel:bridge});}
    return menuConnected.current;
  }
  // Captures need no canvas, so agents can reach the window before a model is open.
  useEffect(()=>{if(layout)void ensureView().catch(error=>setFailure(describeError(error)));},[!!layout]);
  useEffect(()=>{if(layout)void ensureMenu().then(openRequestedFile).catch(error=>setFailure(describeError(error)));},[!!layout]);
  useEffect(()=>{const save=()=>{if(state.current)try{localStorage.setItem(key,JSON.stringify(state.current));}catch{}};window.addEventListener('pagehide',save);return()=>{window.removeEventListener('pagehide',save);save();};},[]);
  function connectView(id:string,channel:MessageSink<any>){
    views.current.set(id,channel);
    return ensureView();
  }
  /** The tab of a workspace once its session can be asked to draw. A tab that was never shown has no session yet, so it is shown first. */
  async function connectedTab(workspace:string){
    const tab=()=>state.current?.documents.filter(doc=>doc.workspace===workspace&&!doc.kind&&!doc.pending)??[];
    const ready=()=>tab().find(doc=>views.current.has(doc.id));
    if(!ready()&&tab().length){
      focusDocument(tab()[0].id);
      for(let waited=0;waited<4000&&!ready();waited+=50)await new Promise(resolve=>setTimeout(resolve,50));
    }
    return ready();
  }
  async function showMotion(plan:MotionPlan){
    const doc=await connectedTab(plan.workspace_id),view=doc&&views.current.get(doc.id);
    if(!view)throw new Error('Open the model this motion belongs to, then play it again.');
    const reply=await new Promise<{error?:{message:string}}>(answer=>view.onmessage({id:'',workspace_id:plan.workspace_id,revision:plan.revision,command:'show_motion',arguments:{plan},answer}));
    if(reply.error)throw new Error(reply.error.message);
  }
  function ensureView(){
    if(!viewConnected.current){const bridge=viewBridge.current=new Channel<any>();bridge.onmessage=async request=>{
      const showing=request.command==='point_out'||request.command==='show_motion';
      if(showing)await connectedTab(request.workspace_id);
      const current=state.current;
      const visible=new Set(current?groups(current.canvas).map(g=>g.active):[]);
      const inProject=(doc:DocumentTab)=>doc.workspace===request.workspace_id||doc.modelEntry?.project===request.workspace_id;
      // open_model needs an on-screen pane (or the sticky chrome session) so the
      // switch is visible. open_export_dialog always targets the chrome session that
      // mounts ExportDialog. Capture/redraw/dimensions can use any mounted tab for
      // that workspace, including one hidden behind another canvas tab.
      const chromeDoc=request.command==='open_export_dialog'&&chromeId.current
        ?(current?.documents.find(doc=>doc.id===chromeId.current)
          ??(chromeDocument.current?.document.id===chromeId.current?chromeDocument.current.document:undefined))
        :undefined;
      const matching=(request.command==='open_model'
        ?current?.documents.filter(inProject)
        :current?.documents.filter(doc=>doc.workspace===request.workspace_id))||[];
      const connected=matching.filter(doc=>views.current.has(doc.id));
      const onScreen=connected.filter(doc=>visible.has(doc.id));
      const candidates=request.command==='open_model'?onScreen:(onScreen.length?onScreen:connected);
      const doc=request.command==='open_export_dialog'
        ?(chromeDoc&&inProject(chromeDoc)?chromeDoc:undefined)
        :(candidates.find(doc=>doc.id===current?.focus)||candidates[0]
          ||(request.command==='open_model'?current?.documents.find(doc=>doc.id===chromeId.current&&inProject(doc)):undefined));
      const target=doc?views.current.get(doc.id):null;
      const answer=(reply:{data?:unknown;error?:{code:string;message:string}})=>void viewConnected.current?.then(token=>invoke('complete_view',{token,requestId:request.id,reply})).catch(()=>{});
      if(target)target.onmessage(request);
      else if(request.command==='capture')void captureOffscreen(request).then(data=>answer({data}),error=>answer({error:{code:error?.code||'VIEW_NOT_READY',message:describeError(error)}}));
      else answer({error:{code:'APP_UNAVAILABLE',message:request.command==='open_model'?'Open the project in Cadpad to show that model':request.command==='open_export_dialog'?'Open the project in Cadpad to open Export':showing?'This model is not open in a tab. Call open_model with this workspace_id and the model path, then retry.':'Show the requested model in a canvas pane first'}});
    };viewConnected.current=invoke<string>('connect_view',{channel:bridge});}
    return viewConnected.current;
  }
  useEffect(()=>{
    const shortcuts=(event:KeyboardEvent)=>{
      if(!state.current)return;
      if(event.key==='Control'||event.code==='ControlLeft'||event.code==='ControlRight'){ctrlDown.current=true;return;}
      if(switcherRef.current&&event.key==='Escape'){event.preventDefault();event.stopPropagation();cancelSwitcher();return;}
      const command=shortcutCommand(event,['next-tab','previous-tab','cycle-next','cycle-previous','split-right','split-down','close-tab']);
      if(command&&alreadyHandled(command,'page')){event.preventDefault();event.stopPropagation();return;}
      // The switcher stays open while Control is held. Without Control in the shortcut, the menu item switches at once.
      const hold=event.ctrlKey&&(command==='next-tab'||command==='previous-tab');
      const cycle=command==='cycle-next'||command==='cycle-previous';
      if(hold||cycle){
        event.preventDefault();event.stopPropagation();
        if(hold){ctrlDown.current=true;advanceSwitcher(command==='previous-tab'?-1:1);}
        else{cancelSwitcher();cycleImmediately(command==='cycle-previous'?-1:1);}
        return;
      }
      if(switcherRef.current&&!['Shift','Alt','Meta','Control'].includes(event.key)){if(event.ctrlKey||event.metaKey||event.altKey)cancelSwitcher();else commitSwitcher();}
      if(command==='split-right'||command==='split-down'){event.preventDefault();const owner=groups(state.current.canvas).find(g=>g.tabs.includes(state.current!.focus));if(owner)split('canvas',owner.id,command==='split-down'?'vertical':'horizontal');}
      else if(command==='close-tab'){event.preventDefault();closeActiveTab();}
      const fromMenu=command?undefined:menuCommand(event);
      if(!fromMenu)return;
      if(alreadyHandled(fromMenu,'page')){event.preventDefault();event.stopPropagation();return;}
      // A text field undoes its own typing.
      if(fromMenu==='undo'&&document.activeElement?.matches('input:not([type=range]):not([type=checkbox]),textarea,[contenteditable=true]'))return;
      event.preventDefault();event.stopPropagation();
      runMenu.current?.(fromMenu);
    };
    const release=(event:KeyboardEvent)=>{
      if(event.key!=='Control'&&event.code!=='ControlLeft'&&event.code!=='ControlRight')return;
      ctrlDown.current=false;
      commitSwitcher();
    };
    // Capture: Control-Tab must win over a composer that treats Tab as "accept".
    const pointer=(event:PointerEvent)=>{if(!switcherRef.current||event.ctrlKey)return;ctrlDown.current=false;commitSwitcher();};
    window.addEventListener('keydown',shortcuts,true);
    window.addEventListener('keyup',release,true);
    window.addEventListener('blur',commitSwitcher);
    window.addEventListener('pointerdown',pointer,true);
    return()=>{window.removeEventListener('keydown',shortcuts,true);window.removeEventListener('keyup',release,true);window.removeEventListener('blur',commitSwitcher);window.removeEventListener('pointerdown',pointer,true);};
  },[]);
  useLayoutEffect(()=>{document.getElementById('tab-switcher-active')?.scrollIntoView({block:'nearest'});},[switcher?.index,switcher?.tabs?.[switcher.index]?.id,switcher?.tabs?.[switcher.index]?.area]);
  useEffect(()=>()=>{
    if(menuBridge.current)menuBridge.current.onmessage=()=>{};
    const view=viewBridge.current;
    if(view){view.onmessage=()=>{};void viewConnected.current?.then(()=>invoke('disconnect_stream',{subscriptionId:view.id})).catch(()=>{});}
    offscreen.current?.dispose();offscreen.current=null;
    menus.current.clear();views.current.clear();projects.current.clear();modelViews.current.clear();hosts.current.clear();mounted.current.clear();
  },[]);
  const visibleWorkspaces=layout?JSON.stringify([...new Set(groups(layout.canvas).flatMap(pane=>layout.documents.filter(doc=>doc.id===pane.active).map(doc=>doc.workspace)))]):null;
  useEffect(()=>{
    if(visibleWorkspaces===null)return;
    // Serialize updates so a slow IPC reply cannot restore an older visibility policy.
    memoryPolicy.current=memoryPolicy.current.catch(()=>{}).then(()=>invoke<void>('retain_workspace_memory',{workspaces:JSON.parse(visibleWorkspaces)}));
  },[visibleWorkspaces]);
  // Release closed sessions once they no longer host any model or chat tabs.
  useEffect(()=>{
    const open=new Set(layout?.documents.map(doc=>doc.id));
    if(chromeDocument.current&&chromeDocument.current.project===layout?.projectWorkspace&&layout?.documents.length)open.add(chromeDocument.current.document.id);
    const workspaces=new Set(layout?.documents.map(doc=>doc.workspace));
    for(const id of menus.current.keys())if(!open.has(id)){menus.current.delete(id);views.current.delete(id);}
    for(const id of hosts.current.keys())if(!id.startsWith('$')&&!toolIds.includes(id as ToolTab)&&!open.has(id))hosts.current.delete(id);
    for(const id of mounted.current)if(!open.has(id))mounted.current.delete(id);
    setSelections(current=>{
      if(Object.keys(current).every(workspace=>workspaces.has(workspace)||workspace===layout?.projectWorkspace))return current;
      return Object.fromEntries(Object.entries(current).filter(([workspace])=>workspaces.has(workspace)||workspace===layout?.projectWorkspace));
    });
    // Closed model views can hold large scene metadata; reopening fetches a fresh project.
    for(const workspace of projects.current.keys())if(!workspaces.has(workspace)&&workspace!==layout?.projectWorkspace)projects.current.delete(workspace);
  },[layout?.documents]);
  if(!layout)return failure?<StartupFailure title="Cadpad couldn’t open your workspace" message={failure}/>:<div className="cadpad-startup" role="status"><div className="cadpad-loading"><span className="cadpad-loading-mark" aria-hidden="true"/><span>Opening your workspace…</span></div></div>;
  const activeGroups=groups(layout.canvas),visible=new Set(activeGroups.map(g=>g.active));
  const visibleTools=layout.expanded.filter(id=>groups(layout.left).concat(groups(layout.right)).some(g=>g.tabs.includes(id)));
  const docs=Object.fromEntries(layout.documents.map(doc=>[doc.id,{id:doc.id,title:tabTitle(doc),dirty:doc.dirty,missing:doc.missing,preview:doc.preview,icon:doc.kind==='plan'?'tests' as const:doc.kind?'file' as const:'cube' as const}]));
  const toolHosts=Object.fromEntries(toolIds.map(id=>[id,host(id)])) as Record<ToolTab,HTMLElement>;
  const canvasHosts=Object.fromEntries(layout.documents.map(doc=>[doc.id,host(tabHost(doc))]));
  // While a plan is in front, the assistant and Explorer stay on the model behind it.
  if(focusDoc&&!focusDoc.kind)lastModel.current=focusDoc.id;
  const contextDoc=focusDoc?.kind==='plan'?layout.documents.find(doc=>doc.id===lastModel.current)??focusDoc:focusDoc;
  const projectWorkspace=layout.projectWorkspace||focusDoc?.workspace||'';
  const focusWorkspace=contextDoc?.workspace||projectWorkspace;
  chromeId.current=pickChrome(layout.documents,layout.projectWorkspace);
  const area=(name:Area)=>{
    if(name==='canvas')return <DockArea area="canvas" tree={layout.canvas} tabs={docs} hosts={canvasHosts} focused={activeGroups.find(g=>g.tabs.includes(layout.focus))?.id} onFocus={(group,tab)=>focus('canvas',group,tab)} onChange={tree=>update(current=>({...current,canvas:tree}))} onDrop={(tab,source,group,edge,before)=>drop('canvas',tab,source,group,edge,before)} onClose={ids=>closeTabs('canvas',ids)} onKeep={keepTab}/>;
    const tree=layout[name],panes=groups(tree).filter(g=>g.tabs.length);
    // Split sidebars use the same directional docking chrome as the canvas.
    if(tree.kind==='split'||panes.length>1)return <DockArea area={name} tree={tree} tabs={toolTabs} hosts={toolHosts} onFocus={(groupId,tab)=>{focus(name,groupId,tab);update(current=>current.expanded.includes(tab as ToolTab)?current:{...current,expanded:[...current.expanded,tab as ToolTab]});}} onChange={next=>update(current=>({...current,[name]:next}))} onDrop={(tab,source,group,edge,before)=>drop(name,tab,source,group,edge,before)} onClose={ids=>closeTabs(name,ids)}/>;
    const pane=panes[0]??groups(tree)[0];
    return <SidebarSections area={name} group={pane} tabs={toolTabs} hosts={toolHosts} expanded={layout.expanded} weights={layout.sectionWeights} onToggle={id=>toggleSection(id as ToolTab)} onDrop={(tab,source,before)=>drop(name,tab,source,pane.id,'center',before)} onResize={next=>update(current=>({...current,sectionWeights:{...current.sectionWeights,...next}}))}/>;
  };

  const seenSelectionWorkspaces=new Set<string>();
  const allSelections:SelectionContext[]=[];
  for(const item of layout.documents){
    if(item.pending||item.kind)continue;
    if(item.workspace!==projectWorkspace&&item.modelEntry?.project!==projectWorkspace)continue;
    if(seenSelectionWorkspaces.has(item.workspace))continue;
    const ctx=selections[item.workspace];
    if(!ctx||!ctx.entities.length)continue;
    seenSelectionWorkspaces.add(item.workspace);
    allSelections.push(ctx);
  }
  const faceCanvases:FacePickCanvas[]=[];
  let facePickWaiting=false;
  for(const item of layout.documents){
    if(item.kind)continue;
    if(item.workspace!==projectWorkspace&&item.modelEntry?.project!==projectWorkspace)continue;
    // A tab that is still opening, or a visible canvas whose scene is not ready, cannot take a pick.
    if(item.pending||item.opening||item.checkingSource||selections[item.workspace]?.canvasLoading)facePickWaiting=true;
    if(item.pending)continue;
    const canvas=selections[item.workspace]?.faceCanvas;
    if(canvas&&!faceCanvases.some(other=>other.workspace===canvas.workspace))faceCanvases.push(canvas);
  }
  if(faceCanvases.length)facePickWaiting=false;

  return <DockDragProvider onDrop={(payload,target)=>{if(['canvas','left','right'].includes(target.area))drop(target.area as Area,payload.active,payload.area,target.group,target.edge,target.before,payload);}}><div className={`docked-workbench ${MAC?'macos':''}`}>
    <HeaderRow onError={error=>setFailure(describeError(error))}>
      <Slot host={header} className="workbench-header-slot"/>
      {!layout.documents.length&&<header className="app-header workbench-empty-header" data-tauri-drag-region/>}
    </HeaderRow>
    <div className="docked-main">{!groups(layout.left).some(g=>g.tabs.length)&&<DockOuterTarget area="left" group={groups(layout.left)[0].id}/>} {!groups(layout.right).some(g=>g.tabs.length)&&<DockOuterTarget area="right" group={groups(layout.right)[0].id}/>}<Slot host={rail} className="workbench-rail-slot"/>
      {!!layout.documents.length&&groups(layout.left).some(g=>g.tabs.length)&&<><div className="docked-sidebar left" style={{width:layout.leftWidth}}>{area('left')}</div><WidthDivider side="left" value={layout.leftWidth} onChange={width=>update(current=>({...current,leftWidth:width}))}/></>}
      <div className="docked-center"><Slot host={notices} className="workbench-notices-slot"/>{failure&&<AppAlert message={failure} onDismiss={()=>setFailure('')}/>}{!!layout.documents.length&&(activeGroups.some(pane=>pane.tabs.length)?area('canvas'):
        <section className="workspace" aria-label="Project canvas"><div className="empty"><h1>No model open</h1><p>Choose a model in Explorer to open it here.</p></div></section>)}{!layout.documents.length&&<div className="dock-welcome"><div className="dock-welcome-card"><h1>Cadpad</h1><p>Create a project, open a project folder, or continue a recent project.</p><div className="dock-welcome-actions"><button onClick={()=>void action('new-project')}><Icon name="plus" size={15}/>New project…</button><button className="primary-button" onClick={()=>void action('open')}><Icon name="folder" size={15}/>Open project…</button></div>{!!known.length&&<div className="dock-welcome-recent"><div className="dock-welcome-recent-heading"><h2>Recent</h2><button type="button" className="subtle-button" onClick={()=>void clearRecent()}>Clear all</button></div><ul>{known.filter(ws=>!ws.model_parent).slice(0,8).map(ws=><li key={ws.workspace_id}><button type="button" className="dock-welcome-open" onClick={()=>void openWorkspace(ws.workspace_id)}><Icon name="cube" size={16}/><span className="dock-welcome-project"><span>{ws.name||'Untitled'}</span>{ws.project_directory&&<span className="dock-welcome-path" title={ws.project_directory}>{ws.project_directory}</span>}</span>{!!ws.running&&<small>Working</small>}</button><button type="button" className="icon-button" aria-label={`Remove ${ws.name||'Untitled'} from recent`} onClick={()=>void forgetRecent(ws.workspace_id)}><Icon name="close" size={14}/></button></li>)}</ul></div>}</div></div>}</div>
      {!!layout.documents.length&&groups(layout.right).some(g=>g.tabs.length)&&<><WidthDivider side="right" value={layout.rightWidth} onChange={width=>update(current=>({...current,rightWidth:width}))}/><div className="docked-sidebar right" style={{width:layout.rightWidth}}>{area('right')}</div></>}
    </div>
    {switcher&&<div className="tab-switcher" role="listbox" aria-label="Open tabs" aria-activedescendant="tab-switcher-active">
      {switcher.tabs.map((tab,index)=><div key={`${tab.area}:${tab.groupId}:${tab.id}`} id={index===switcher.index?'tab-switcher-active':undefined} role="option" aria-selected={index===switcher.index} className={`${index===switcher.index?'active':''}${index>0&&tab.area!==switcher.tabs[index-1].area?' switcher-group':''}`}><Icon name={tab.icon} size={14}/><span>{tab.title}</span>{tab.dirty&&<i className="tab-dirty" aria-label="Unsaved changes"/>}</div>)}
      <p>Release to switch</p>
      <span className="visually-hidden" role="status">{switcher.tabs[switcher.index]?.title}</span>
    </div>}
    <StatusBar barRef={setStatus}/>
    <UpdateNotice asked={updateChecks}/>
    {layout.documents.filter(doc=>doc.opening||doc.failure).map(doc=>{
      const preview=previews.current.get(doc.id);
      return <DockContent key={`opening:${doc.id}`} host={host(doc.id)}>
        {doc.failure&&doc.modelEntry
          ?<ModelOpenFailure title={doc.name} message={doc.failure} onRetry={()=>void openModel(doc.id,doc.modelEntry!.entry,doc.modelEntry!.builder,undefined,false,doc.id)}/>
          :<><ModelOpening title={doc.name}/>{preview&&visible.has(doc.id)&&<StlPreview {...preview}/>}</>}
      </DockContent>;
    })}
    {[...layout.documents,...(chromeDocument.current&&!layout.documents.some(doc=>doc.id===chromeId.current)?[chromeDocument.current.document]:[])].filter(doc=>{
      if(doc.pending||doc.kind)return false;
      if(visible.has(doc.id)||doc.id===chromeId.current)mounted.current.add(doc.id);
      return mounted.current.has(doc.id);
    }).map(doc=>{
      const sessionHost:SessionHost={
        workspaceId:doc.workspace,modelEntry:doc.modelEntry,onOpenModel:(entry,builder,sourceReload,preview)=>openModel(doc.id,entry,builder,sourceReload,false,undefined,preview),
        keepPreview:workspace=>keepTabs(item=>item.workspace===workspace),
        modelViews:knownModelViews,ensureModelView,
        openTiming:openTimings.current.get(doc.id),
        active:doc.id===layout.focus,chrome:doc.id===chromeId.current,visible:visible.has(doc.id),
        show:()=>{if(state.current?.documents.some(item=>item.id===doc.id))focusDocument(doc.id);},showMotion,
        projectWorkspace,focusWorkspace,focusModelEntry:contextDoc?.modelEntry,openingModel:contextDoc?.opening||contextDoc?.checkingSource?contextDoc.modelEntry:undefined,focusSelection:selections[focusWorkspace],allSelections,faceCanvases,facePickWaiting,referenceOffset,onReferenceOffset:setReferenceOffset,
        onSelection:context=>{
          // Selected geometry is offered to the Assistant, so browsing on must not close its canvas.
          if(context.entities.length)keepTabs(item=>item.workspace===context.workspace);
          setSelections(current=>({...current,[context.workspace]:context}));
        },initialProject:projects.current.get(doc.workspace),
        onModelNames:names=>setModelNames(current=>JSON.stringify(current)===JSON.stringify(names)?current:names),
        closeModel,modelUnsaved:entry=>modelTabs(entry).some(doc=>doc.dirty),
        changes:host('$changes'),openChanges,closeChanges,
        plans:layout.documents.flatMap(item=>item.plan?[{...item.plan,host:host(tabHost(item))}]:[]),openPlan,namePlan,
        header,rail,notices,status,tools:toolHosts,visibleTools,showTool,onOpen:openProject,onOpenWorkspace:workspace=>void openWorkspace(workspace),
        onOpeningSettled:doc.opening?()=>update(current=>({
          ...current,documents:current.documents.map(item=>item.id===doc.id&&item.workspace===doc.workspace?{...item,opening:false}:item),
        })):undefined,
        onProject:project=>{
          projects.current.set(project.workspace_id,project);
          if(project.project_directory&&!doc.modelEntry)rememberProject(project);
          const priorDoc=state.current?.documents.find(item=>item.id===doc.id);
          const followed=!!(priorDoc?.modelEntry&&project.model_parent&&priorDoc.workspace===project.workspace_id&&!priorDoc.pending&&!priorDoc.opening&&!priorDoc.checkingSource&&priorDoc.modelEntry.builder!=='$group'&&project.model_entry&&project.model_entry.builder===priorDoc.modelEntry.builder&&project.model_entry.entry!==priorDoc.modelEntry.entry);
          if(followed&&priorDoc?.modelEntry&&project.model_entry){
            const from=JSON.stringify([priorDoc.modelEntry.project,priorDoc.modelEntry.entry,priorDoc.modelEntry.builder]);
            const cached=modelViews.current.get(from);
            if(cached){
              modelViews.current.delete(from);
              modelViews.current.set(JSON.stringify([priorDoc.modelEntry.project,project.model_entry.entry,priorDoc.modelEntry.builder]),cached);
            }
          }else repairModelView(doc.id,project);
          update(current=>{
            const prior=current.documents.find(item=>item.id===doc.id);
            if(!prior)return current;
            const modelEntry=followed&&prior.modelEntry&&project.model_entry?{...prior.modelEntry,entry:project.model_entry.entry}:prior.modelEntry;
            const dirty=hasUnsavedChanges(project);
            const name=modelTabTitle(project,modelEntry?prior.name:project.name||'Untitled',modelEntry);
            const showModel=prior.projectHome&&!isProjectHome(project);
            const entryChanged=!!(followed&&prior.modelEntry&&modelEntry&&prior.modelEntry.entry!==modelEntry.entry);
            if(!showModel&&prior.name===name&&prior.dirty===dirty&&!entryChanged)return current;
            const documents=current.documents.map(item=>{
              if(item.workspace!==project.workspace_id||item.kind)return item;
              const next={...item,name,dirty,preview:item.preview&&!dirty,projectHome:showModel?false:item.projectHome};
              return item.id===doc.id&&modelEntry?{...next,modelEntry}:next;
            });
            if(!showModel)return {...current,documents};
            const target=groups(current.canvas).find(pane=>pane.tabs.includes(current.focus))??groups(current.canvas)[0];
            const canvas=placeTabs(current.canvas,[prior.id],target.id,'center',undefined,target.active||prior.id);
            return {...current,documents,canvas,focus:target.active?current.focus:prior.id};
          });
        },
        connectMenu:channel=>connectMenu(doc.id,channel),connectView:channel=>connectView(doc.id,channel),captureOffscreen,
      };
      return <DockContent key={doc.id} host={host(doc.id)}><App key={doc.workspace} host={sessionHost}/></DockContent>;
    })}
  </div></DockDragProvider>;
}
