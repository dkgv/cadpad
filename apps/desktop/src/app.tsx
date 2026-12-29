import {revisedVisibility} from './part-visibility';
import {updateThumbnailRevision} from './stl-thumbnail';
import {meshBytes,noteMeshBytes,reclaimHiddenMeshes,releaseMesh,trackMesh} from './mesh-residency';
import {ComposerImages} from './chat-image';
import {ComposerReferences,MessageAttachments,type ChatReference} from './reference-list';
import {addAttachedImages,encodeReferenceImage,MAX_ATTACHED_IMAGE,MAX_ATTACHED_IMAGES,type AttachedImage} from './reference-image';
import type {ModelOpenFrame} from './model-open-timing';
import {watchProjectFiles,reconnectProjectFiles} from './project-files';
import {connectNativeStream,messageChannel} from './native-stream';
import {createPortal} from 'react-dom';
import type {SessionHost,ToolTab} from './session-host';
import {MAX_REFERENCES,type FacePickCanvas,type RequirementFace} from './session-host';
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { invoke, Channel } from '@tauri-apps/api/core';
import { CadViewport, diffSurfaces, type ReviewDiff, sceneEntity, sameEntity, referenceLetter, type Inspection, type Entity, type SceneModel, type SelectionMode, type Scope, type MotionSnapshot, type NativeParameterTarget, type ViewDirection, type Callout, type MotionPlan } from '@cadpad/viewer';
import './style.css';
import {Icon,humanLabel,errorSummary,ModelOpening,PropertySummary,type IconName} from './ui';
import {Requirements,useProjectModels} from './requirements';
import {ChipText,PlanSteps,QuestionFlow} from './requirement-cards';
import {ChipPreviewWorkspace} from './chip-preview';
import {useRequirementCatalog} from './requirement-catalog';
import {placementAffected,placementNotice,type PlacementsScan} from './placement-review';
import {questionsOf} from './requirement-review';
import {mentionedModels,parseTokens} from './requirement-tokens';
import {PanelResizeHandle,usePanelSizes} from './panel-resize';
import {AssistantChatDock,chatTabIds,type ChatOrigin,type ChatSummary} from './assistant-chats';
import {BuildDiagnostics,buildErrorInfo} from './build-diagnostics';
import {ModelHistory} from './model-history';
import {captureSurfaces,volumeChange} from './model-review';
import {ExternalChangesPanel} from './external-changes';
import {StatusIndicator,type StatusSignal} from './process-panel';
import {BuilderNotice,BuilderReconciling,type BuilderStatus} from './builder-status';
import {formatLength,useLengthUnit} from './units';
import {toggleGridVisible,useGridVisible} from './grid-preference';
import {StatusBar} from './status-bar';
import {AppAlert} from './app-alert';
import {Toast} from './toast';
import {forgetAllDeleted,forgetDeleted,lastDeleted,rememberDeleted,showDeletionNote,useCanRestore,useDeletionNote,type DeletedModel} from './deleted-models';
import {ConfirmDialog} from './confirm-dialog';
import {ProjectExplorer} from './explorer';
import {ModelTimelineDialog} from './model-timeline';
import type {HistoryModel} from './source-catalog';
import {ParameterControl} from './parameter-control';
import {NativeAuthoring} from './native-authoring';
import {FOLDER_DRAG_TYPE,loadSourceIndex,refreshSourceIndex} from './source-catalog';
import {modelFileKey,modelFileKeys,replacementModel,splitModelKey} from './replacement-model';
import {MentionTextarea,projectFileMentions,projectFiles,projectFolders,projectModelMentions,projectPartMentions,type MentionItem} from './mention-textarea';
import type {SlashCommand} from './slash-commands';
import {resetSourceCatalogCache} from './source-catalog';
import {QuickModelSelector} from './quick-model';
import {MAC,shortcutCommand} from './shortcuts';
import {graphicsHelp} from './platform';
import {MotionPlayer} from './motion-player';
import {MovementMenu} from './movement-menu';
import {SelectionKind} from './selection-kind';
import {MOTION_EVENT,requestMotion,type MotionList,type MotionRequest,type ShownMotion} from './motion-links';
import {CALLOUT_EVENT,calloutColor,requestCallout,type CalloutRequest} from './callouts';
import {PART_FOCUS_EVENT,requestPartFocus,takePartFocus} from './part-focus';
import {ExportDialog,defaultExportFormat,type ExportChoice,type ExportFormat,type ExportGrouping,type ExportSeed,type ExportSeedItem,type PlatePart} from './export-dialog';
import {PublishDialog,type PublishTarget} from './publish-dialog';
import {CloudVariantsDialog,modelFileStem,uniqueModelPath,type CloudDestination,type CloudFeedback,type CloudVariant} from './cloud-variants-dialog';
import {MigrationAssistant,buildMigrationPrompt,type LegacyProjectScan,type MigrationDestination,type MigrationStage} from './migration-assistant';
import type {PlanModel} from './plan-parts';
import {PlanCard,PlanDocument,PlanStepHeading,chatModeOf,currentPlan,planCards,planTitle,planVersions,plansIn,stepMention,planHoldsQueue,planRequest,type ChatMode,type Plan,type PlanAction,type PlanDraft,type PlanStep,type StepRef} from './plan-card';
import {LiveReply,FinishedReply,Markdown,ChatLinks,type AgentStep} from './agent-steps';
import {useDockDrag} from './dock-drag';
import {ViewCube,type ViewCubeDirection} from './view-cube';
import {AccountBadge,type CloudAccount} from './account-badge';
import {ImageToModel,readModelImage,type CloudHistoryItem,type ModelImage} from './image-to-model';
import {SettingsDialog,providerDefaultLabel,type AgentSettings,type CloudDevice,type CloudDevicesResponse,type CloudSettings,type McpSettings,type ModelChoice} from './settings-dialog';
import {SearchableModelSelect,type ModelOption} from './model-select';
import {componentNote,componentPathsFrom,replyComponentChanges,brokenPinText,type ComponentChange} from './component-changes';

const ConversationScroll=React.forwardRef<HTMLDivElement,React.PropsWithChildren<{scrollTrigger?:number}>>(function ConversationScroll({children,scrollTrigger},forwardedRef){
  const nodeRef=useRef<HTMLDivElement|null>(null);
  const follow=useRef(true),lastTop=useRef(0);
  const nearBottom=(node:HTMLElement)=>node.scrollHeight-node.scrollTop-node.clientHeight<16;
  // Dragging the scroll bar or using the keyboard may send no event but the scroll itself, so compare with the last known position.
  // Content that shrinks also lowers scrollTop, but leaves the view at the very bottom.
  const movedUp=(node:HTMLElement)=>node.scrollTop<lastTop.current&&node.scrollHeight-node.scrollTop-node.clientHeight>1;
  // Streamed text re-pins the view many times a second, so any upward scroll must stop following at once.
  // Waiting until the user is some distance from the bottom would undo each small scroll step before it adds up.
  const wheel=(event:React.WheelEvent<HTMLDivElement>)=>{
    const node=event.currentTarget;
    if(event.deltaY>0){if(nearBottom(node))follow.current=true;return;}
    if(!(event.deltaY<0)||node.scrollTop<=0)return;
    for(let inner=event.target as Element|null;inner&&inner!==node;inner=inner.parentElement)if(inner.scrollTop>0)return;
    follow.current=false;
  };
  const scrolled=(event:React.UIEvent<HTMLDivElement>)=>{
    const node=event.currentTarget;if(event.target!==node||!node.clientHeight)return;
    if(movedUp(node))follow.current=false;
    else if(node.scrollTop>lastTop.current&&nearBottom(node))follow.current=true;
    lastTop.current=node.scrollTop;
  };
  useLayoutEffect(()=>{
    const node=nodeRef.current;if(!node)return;
    let hidden=false;
    const bottom=()=>{
      // A hidden pane loses its position; that is not the user scrolling up.
      if(!node.clientHeight){hidden=true;return;}
      // New text can arrive between a scroll and its event, so check for one before moving the view.
      if(!hidden&&movedUp(node))follow.current=false;
      hidden=false;
      if(follow.current)node.scrollTop=node.scrollHeight;
      lastTop.current=node.scrollTop;
    };
    const resize=new ResizeObserver(bottom);
    resize.observe(node);if(node.firstElementChild)resize.observe(node.firstElementChild);
    const changes=new MutationObserver(bottom);changes.observe(node,{childList:true,subtree:true,characterData:true});
    bottom();const frame=requestAnimationFrame(bottom);
    return()=>{resize.disconnect();changes.disconnect();cancelAnimationFrame(frame);};
  },[]);
  useLayoutEffect(()=>{
    if(!scrollTrigger)return;
    follow.current=true;
    const node=nodeRef.current;
    if(node&&node.clientHeight>0){node.scrollTop=node.scrollHeight;lastTop.current=node.scrollTop;}
  },[scrollTrigger]);
  return <div className="conversation" ref={node=>{nodeRef.current=node;if(typeof forwardedRef==='function')forwardedRef(node);else if(forwardedRef)forwardedRef.current=node;}}
    onWheel={wheel} onScroll={scrolled}>{children}</div>;
});

/** Groups each user message with everything up to the next one, so the message can stay pinned above its own answer. `children` belong to the latest turn. */
function ChatTurns({messages,items,children}:React.PropsWithChildren<{messages:ChatMessage[];items:React.ReactNode[]}>){
  const turns:{start:number;items:React.ReactNode[]}[]=[];
  items.forEach((item,index)=>{
    if(!turns.length||(messages[index].role==='user'&&!messages[index].plan_step))turns.push({start:index,items:[]});
    turns[turns.length-1].items.push(item);
  });
  if(!turns.length)return <>{children}</>;
  return <>{turns.map((turn,index)=><div className="chat-turn" key={turn.start}>{turn.items}{index===turns.length-1&&children}</div>)}</>;
}

/** A sent message's text and attachments, cut to four fading lines until it is clicked open; another click shortens it again. */
function MessageBody({children}:React.PropsWithChildren){
  const nodeRef=useRef<HTMLDivElement>(null);
  const [long,setLong]=useState(false),[open,setOpen]=useState(false);
  useLayoutEffect(()=>{
    const node=nodeRef.current,content=node?.firstElementChild as HTMLElement|null;if(!node||!content)return;
    const measure=()=>setLong(content.offsetHeight>parseFloat(window.getComputedStyle(node).lineHeight)*4+1);
    const resize=new ResizeObserver(measure);resize.observe(content);
    measure();
    return()=>resize.disconnect();
  },[]);
  const toggle=()=>{if(nodeRef.current)nodeRef.current.scrollTop=0;setOpen(!open);};
  return <div ref={nodeRef} className={`message-body${open?' is-open':''}${long?' is-long':''}`}
    tabIndex={long?0:undefined} aria-description={long?(open?'Press Enter to shorten this message':'Shortened. Press Enter to show the whole message'):undefined}
    onClick={event=>{if(long&&!(event.target as HTMLElement).closest('button,a,dialog')&&!window.getSelection()?.toString())toggle();}}
    onKeyDown={event=>{if(long&&event.target===event.currentTarget&&(event.key==='Enter'||(open&&event.key==='Escape'))){event.preventDefault();event.stopPropagation();toggle();}}}
    onFocus={event=>{const node=nodeRef.current;if(long&&!open&&node&&event.target.getBoundingClientRect().bottom>node.getBoundingClientRect().bottom+1)setOpen(true);}}><div>{children}</div></div>;
}

type Parameter = {value:number;unit:string;minimum:number|null;maximum:number|null;description:string};
type Recording = {id:string;name:string;revision:string;source_mode:string;frame_count:number;duration_s:number;capacity_reached:boolean};
export type Project = { builder_status?:BuilderStatus; project_directory?:string|null; unsaved_changes?:boolean;model_parent?:string;model_source_dirty?:boolean;model_entry?:{entry:string;builder:string}|null; import_candidates?:string[]; display_generation?:string;display_error?:{code:string;message:string}|null;external_tracking:boolean; recordings:Recording[]; workspace_id:string; revision:string; files?:string[]; assets?:Record<string,string>; entry_point?:string; model:SceneModel; parameters:Record<string,Parameter>;activity:Job[]; name:string|null; saved_revision:string|null; dirty:boolean;motion:MotionSnapshot };
/** Model views create private adapter revisions without editing the user's project. */
export function hasUnsavedChanges(project:Project){
  return project.unsaved_changes??(project.model_parent?!!project.model_source_dirty:project.dirty);
}
type Job = { id:string;kind?:string;state:string;diagnostics:unknown;actor?:string };
function isNativeModelEntry(entry?:string|null){return !!entry&&entry.toLocaleLowerCase().endsWith('.cadpad');}
function nativeJobFailure(activity:Job[]){
  const failed=[...activity].reverse().find(job=>job.state==='failed');
  if(!failed||typeof failed.diagnostics!=='object'||!failed.diagnostics)return {feature:null as string|null,message:null as string|null};
  const diagnostics=failed.diagnostics as {message?:unknown;details?:{feature?:unknown}};
  return {
    feature:typeof diagnostics.details?.feature==='string'?diagnostics.details.feature:null,
    message:typeof diagnostics.message==='string'?diagnostics.message:null,
  };
}
/** `context_tokens` (latest request), `next_message_tokens` (conversation the next message resends) and `context_window` are levels; the rest are sums over the chat. */
type TokenUsage = {input_tokens:number;output_tokens:number;cached_input_tokens?:number;context_tokens?:number;next_message_tokens?:number;context_window?:number;/** What one message may use in new input plus output. */turn_budget?:number};
/** Saved chat usage plus the latest turn's. Totals are saved when a turn ends, so only a live turn's are added. */
function withTurnUsage(saved?:TokenUsage,turn?:TokenUsage,live=false):TokenUsage|undefined{
  if(!turn)return saved;
  const add=(key:'input_tokens'|'output_tokens'|'cached_input_tokens')=>(saved?.[key]??0)+(live?turn[key]??0:0);
  return {
    input_tokens:add('input_tokens'),output_tokens:add('output_tokens'),cached_input_tokens:add('cached_input_tokens'),
    context_tokens:turn.context_tokens||saved?.context_tokens,next_message_tokens:(live?0:turn.next_message_tokens)||turn.context_tokens||saved?.next_message_tokens,context_window:turn.context_window??saved?.context_window,turn_budget:turn.turn_budget??saved?.turn_budget,
  };
}
/** Add streamed text to a turn's last step; a new step always arrives as a full turn. */
function withText(turn:AgentTurn,delta:string):AgentTurn{
  const steps=[...(turn.steps||[])],last=steps[steps.length-1];
  if(last?.kind==='text')steps[steps.length-1]={...last,text:last.text+delta};
  return {...turn,steps,text:turn.text+delta};
}
/** Composer label and tooltip: the limit that matters now. A running reply can use up its budget. Between replies only the context can fill up, and where Cadpad trims it (`managed`) that is only worth showing when it does. Token totals stay in the tooltip: they count the resent context once per request, so they say little at a glance. */
function tokenGauge(usage?:TokenUsage,turn?:TokenUsage,live=false,managed=true,sending=false){
  if(!usage)return null;
  const n=(value:number)=>value.toLocaleString();
  const sums=(value:TokenUsage)=>`${n(Math.max(0,value.input_tokens-(value.cached_input_tokens??0)))} new input · ${n(value.output_tokens)} output${value.cached_input_tokens?` · ${n(value.cached_input_tokens)} reread from cache`:''}`;
  const total=usage.input_tokens+usage.output_tokens;
  const last=turn&&turn.input_tokens+turn.output_tokens>0?`Last message: ${sums(turn)}\n`:'';
  const spent=`${last}This chat: ${sums(usage)}\nTokens processed over every model request. Each request sends the context again.`;
  const context=usage.next_message_tokens||usage.context_tokens||0,window=usage.context_window??0;
  const contextLine=context?`Context: about ${n(context)}${window?` of ${n(window)} tokens (${Math.round(context/window*100)}%)`:' tokens'}\n`:'';
  const levelOf=(share:number)=>share>=0.9?' is-full':share>=0.7?' is-high':'';
  const budget=turn?.turn_budget??usage.turn_budget;
  if(live&&managed&&budget){
    // While a message is being sent, `turn` is still the one before it.
    const used=turn&&!sending?Math.max(0,turn.input_tokens-(turn.cached_input_tokens??0))+turn.output_tokens:0,share=used/budget;
    return {
      label:`${formatTokenCount(used)} / ${formatTokenCount(budget)} this message`,
      title:`This message: ${n(used)} of ${n(budget)} tokens (${Math.round(share*100)}%). Near the limit the assistant wraps up, and your next message starts a new budget.\n${contextLine}${spent}`,
      level:levelOf(share),
    };
  }
  const share=window?context/window:0;
  if(managed&&share<0.7)return null;
  if(!context){
    return total>0?{label:`${formatTokenCount(total)} used`,title:spent,level:''}:null;
  }
  return {
    label:`${formatTokenCount(context)}${window?` / ${formatTokenCount(window)}`:''} context`,
    title:`${contextLine}${spent}`,
    level:levelOf(share),
  };
}
function formatTokenCount(total:number){
  if(total<1000)return `${total}`;
  if(total<100_000)return `${(total/1000).toFixed(1).replace(/\.0$/,'')}k`;
  if(total<1_000_000)return `${Math.round(total/1000)}k`;
  return `${(total/1_000_000).toFixed(1).replace(/\.0$/,'')}M`;
}
type AgentTurn = {id:string;workspace_id:string;chat_id?:string;state:'running'|'cancelling'|'cancelled'|'succeeded'|'failed';text:string;activity:string;error:{code:string;message:string}|null;artifacts:{handle:string;format:string;revision:string}[];steps?:AgentStep[];started_at?:number;usage?:TokenUsage;/** Present on planning turns and plan steps. */mode?:{kind:'plan'}|({kind:'plan_step';retry:boolean}&StepRef)};
type PendingAgentStart={workspace:string;cancelRequested:boolean;turn?:AgentTurn;stopping?:Promise<AgentTurn>};
type AttachedEntity=Entity&{workspace_id?:string;fill_entities?:Entity[]};
type ChatMessage = {/** This reply is a summary that later messages start from. */compacted?:boolean;turn_id?:string;rating?:-1|1;image?:string;images?:string[];checkpoint_revision?:string;model_workspace?:string;model_checkpoint_revision?:string;/** The turn's actor; present when the chat can undo only its own changes. */actor?:string;role:string;text:string;/** The user's own words when `text` wraps them in app instructions. */display?:string;references?:ChatReference[];folders?:string[];steps?:AgentStep[];state?:AgentTurn['state'];error?:AgentTurn['error'];component_changes?:ComponentChange[];/** Whether this message's turn changed the model it was started on. */model_changed?:boolean;plan?:Plan;/** Versions the user's own edits replaced. */earlier_plans?:Plan[];plan_step?:StepRef;/** Sent with /plan. */planning?:boolean};
/** One turn's own changes to a model: `after` is the current revision, compared with the same model without that turn. */
type ReviewTarget={workspace:string;actor:string;after:string};
function sameReview(a:ReviewTarget|null|undefined,b:ReviewTarget|null|undefined){return !!a&&!!b&&a.workspace===b.workspace&&a.actor===b.actor&&a.after===b.after;}
/** A message's geometry references not already shown as face chips in its text (as requirement drafts write them). */
function unlistedReferences(message:ChatMessage):ChatReference[]{
  if(!message.references?.length)return [];
  const inline=new Set(parseTokens(message.display??message.text).flatMap(segment=>segment.kind==='face'?[segment.letter]:[]));
  return inline.size?message.references.filter(reference=>!inline.has(reference.letter)):message.references;
}
const QUEUE_RETRY_MS=2000;
type QueuedPrompt={id:number;workspace:string;chatId?:string;submission:string;display?:string;origin?:ChatOrigin;requirementEditId?:string;modelWorkspace?:string;message:ChatMessage;references:AttachedEntity[];image:string|null;images:string[];imagesAreReferences:boolean;folders:string[];revision:string;planning?:boolean};
type MessageEdit=Pick<ChatMessage,'planning'|'image'|'images'|'references'|'folders'|'text'|'checkpoint_revision'|'display'>&{chatId:string;index:number;/** The sent prompt when only `display` was shown for editing. */wrapped?:string};
/** Replace the shown words inside an app-wrapped prompt, keeping its instructions. */
function rewrap(wrapped:string|undefined,display:string|undefined,next:string):{text:string;display?:string}{
  return wrapped&&display&&wrapped.includes(display)?{text:wrapped.replace(display,()=>next),display:next}:{text:next};
}
const MAX_FOLDERS=8;
/** A cloud image→CAD result (the winner or an `alternates[]` entry); only its geometry assets are used. */
type CloudVersion={option_id?:string;format?:string;geometry_format?:string;entry_point?:string;source?:string;assets?:unknown[]};
type CloudGeneration=CloudVersion&{job_id:string;alternates?:CloudVersion[];presented_order?:string[];presentation_policy?:string;experiment_cohort?:string};
type CloudGenerateResult={cancelled:true}|CloudGeneration;
/** A finished generation waiting for the user's pick; each variant is staged in a hidden scratch model for its preview. */
type CloudChoice={token:number;generation:CloudGeneration;image:ModelImage|null;preparing:boolean;variants:CloudVariant[];failure?:string;creating:boolean};
const entityKey=(entity:Entity)=>`${entity.revision}|${entity.instance_id}|${entity.entity_id}`;
type ViewStatus={workspace:string;revision:string;generation?:string;phase:'loading'|'ready'|'missing'|'failed';message?:string};
type CameraAction=ViewCubeDirection|'fit';
/** This chat's changes overlap later edits, so they cannot be undone on their own. */
class RevertConflict extends Error{}
const message = (error: unknown) => error instanceof Error ? error.message : typeof error === 'object' ? JSON.stringify(error,null,2) : String(error);
const errorCode=(error:unknown)=>{
  if(error&&typeof error==='object'&&'code' in error&&typeof (error as {code:unknown}).code==='string')return (error as {code:string}).code;
  try{const data=JSON.parse(message(error));return typeof data?.code==='string'?data.code:typeof data?.error?.code==='string'?data.error.code:'';}catch{return '';}
};
/** A file removed in Finder is an external change, not an action the user must dismiss. */
function fileRemoved(error:unknown){
  if(errorCode(error)==='NOT_FOUND')return true;
  const text=message(error);
  // The entry file itself cannot be reloaded; the review button keeps that deletion.
  return /No such file or directory \(os error 2\)/.test(text)||/present entry point/.test(text);
}
const motionTools=[
  {id:'test',title:'Requirements',button:'tab-tests',icon:'tests'},
] as const;
type MotionTask=typeof motionTools[number]['id'];
export function App({host}:{host?:SessionHost}={}) {
  const hostRef=useRef(host);hostRef.current=host;
  const openModelRef=useRef<(entry:string,builder:string)=>Promise<void>>(async()=>{});
  const focusRevision=useRef('');
  const meshWatch=useRef<{id:string;before:Promise<{ok:boolean;keys:Set<string>}>;opened:Set<string>;startedKey:string;startedRevision:string}|null>(null);
  const dockDrag=useDockDrag();
  const railEvents=(tool:ToolTab,label:string)=>({
    onPointerDown:(event:React.PointerEvent<HTMLButtonElement>)=>{
      event.currentTarget.dataset.tooltipDismissed='true';
      if(!host||!dockDrag)return;
      const home: 'left'|'right'=tool==='assistant'?'right':'left';
      dockDrag.begin(event,{kind:'tab',tabs:[tool],active:tool,area:home,group:home,label});
    },
    onPointerLeave:(event:React.PointerEvent<HTMLButtonElement>)=>{delete event.currentTarget.dataset.tooltipDismissed;},
    onKeyDown:(event:React.KeyboardEvent<HTMLButtonElement>)=>{if(event.key==='Enter'||event.key===' ')event.currentTarget.dataset.tooltipDismissed='true';},
    onBlur:(event:React.FocusEvent<HTMLButtonElement>)=>{delete event.currentTarget.dataset.tooltipDismissed;},
  });
  const [panelSizes,resizePanel]=usePanelSizes();
  const hoverStatus=useRef<HTMLSpanElement>(null);
  const lengthUnit=useLengthUnit(),lengthUnitRef=useRef(lengthUnit);lengthUnitRef.current=lengthUnit;
  const gridVisible=useGridVisible(),gridVisibleRef=useRef(gridVisible);gridVisibleRef.current=gridVisible;
  const container = useRef<HTMLDivElement>(null), viewer = useRef<CadViewport|null>(null);
  const attachHoverStatus=useCallback((node:HTMLSpanElement|null)=>{
    hoverStatus.current=node;
    if(node)viewer.current?.setStatusContainer(node);
  },[]);
  useEffect(()=>{viewer.current?.setLengthUnit(lengthUnit);},[lengthUnit]);
  useEffect(()=>{viewer.current?.setGrid(gridVisible);},[gridVisible]);
  const sessionAlive=useRef(true);
  useEffect(()=>{sessionAlive.current=true;return()=>{sessionAlive.current=false;};},[]);
  const [project,setProject] = useState<Project|null>(null), [job,setJob] = useState<Job|null>(null);
  /** Chrome Explorer follows the focused canvas model without remounting shared sidebars. */
  const [focusProject,setFocusProject]=useState<Project|null>(null);
  const [error,setError] = useState(''), [selection,updateSelection] = useState<Entity|null>(null);
  const selectionIntent=useRef<{workspace:string;entity:Entity}|null>(null);
  // `references` is everything selected, in click order; `selection` is the
  // primary entity the inspector acts on (the latest click).
  const [references,updateReferences]=useState<AttachedEntity[]>([]),referencesNow=useRef<AttachedEntity[]>([]);
  const [omitted,setOmitted]=useState<Set<string>>(new Set());
  const [attachedImages,setAttachedImages]=useState<AttachedImage[]>([]);
  const [imageDropDepth,setImageDropDepth]=useState(0);
  // Versions from the last image→CAD generation; `staged` indexes the one in the model.
  const [cloudChoice,setCloudChoice]=useState<CloudChoice|null>(null);
  const cloudChoiceToken=useRef(0);
  const cloudChoiceSubmitting=useRef(false);
  const cloudChoiceRef=useRef<CloudChoice|null>(null);cloudChoiceRef.current=cloudChoice;
  const [cloudGenerating,setCloudGenerating]=useState(false);
  const [cloudCancelling,setCloudCancelling]=useState(false);
  // Cadpad Cloud panel: the image to send and optional guidance text.
  const [cloudImage,setCloudImage]=useState<ModelImage|null>(null),[cloudGuidance,setCloudGuidance]=useState('');
  // Past Cadpad Cloud generations; pulled from the backend.
  const [cloudHistory,setCloudHistory]=useState<CloudHistoryItem[]>([]);
  const [cloudHistoryLoading,setCloudHistoryLoading]=useState(false);
  const [cloudHistoryError,setCloudHistoryError]=useState<string|undefined>(undefined);
  // Explorer folders attached to the next message, as project-relative paths.
  const [folderReferences,setFolderReferences]=useState<string[]>([]);
  function referenceFolder(path:string){
    if(!folderReferences.includes(path)){
      if(folderReferences.length>=MAX_FOLDERS)setSelectionNotice(`Reference up to ${MAX_FOLDERS} folders per message.`);
      else setFolderReferences(current=>current.includes(path)?current:[...current,path]);
    }
    setPanel('assistant');
  }
  function removeFolderReference(path:string){setFolderReferences(current=>current.filter(item=>item!==path));}
  function setReferences(next:AttachedEntity[]){referencesNow.current=next;updateReferences(next);}
  function choosePrimary(entity:Entity|null){const current=currentProject.current;selectionIntent.current=entity&&current?{workspace:current.workspace_id,entity}:null;updateSelection(entity);if(current)window.dispatchEvent(new CustomEvent('cadpad-canvas-selection-changed',{detail:{workspace:current.workspace_id,revision:current.revision,entity}}));}
  /** Replaces the selection, keeping the reference set when `entity` already belongs to it. A closed Explorer stays closed. */
  function setSelection(entity:Entity|null,replace=false){
    choosePrimary(entity);
    const now=referencesNow.current;
    setReferences(!entity?[]:!replace&&now.some(item=>sameEntity(item,entity)||(item.fill_entities??[]).some(face=>sameEntity(face,entity)))?now.filter(item=>item.revision===entity.revision):[entity]);
  }
  /** Shift/⌘-click: add, or remove when already selected. The latest addition becomes primary. */
  function toggleReference(entity:Entity){
    const now=referencesNow.current.filter(item=>item.revision===entity.revision);
    const match=(item:AttachedEntity)=>sameEntity(item,entity)||(item.fill_entities??[]).some(face=>sameEntity(face,entity));
    const present=now.some(match);
    if(!present&&now.length>=MAX_REFERENCES){setSelectionNotice(`Select up to ${MAX_REFERENCES} references per message.`);return;}
    const next=present?now.filter(item=>!match(item)):[...now,entity];
    const primary=present?next[next.length-1]??null:entity;
    setReferences(next);choosePrimary(primary);viewer.current?.selectEntity(primary);
  }
  const [graphicsLost,setGraphicsLost]=useState(false);
  const graphicsLostRef=useRef(false);
  const [startupError,setStartupError]=useState(''),[viewportAttempt,setViewportAttempt]=useState(0);
  const [viewStatus,setViewStatus]=useState<ViewStatus|null>(null),[viewAttempt,setViewAttempt]=useState(0);
  const viewStatusRef=useRef<ViewStatus|null>(null);
  // Geometry review compares a captured pre-turn surface with the presented revision.
  const [review,setReview]=useState<(ReviewTarget&{diff:ReviewDiff|null;error?:string})|null>(null);
  const reviewRef=useRef(review);
  function updateReview(next:(ReviewTarget&{diff:ReviewDiff|null;error?:string})|null){reviewRef.current=next;setReview(next);}
  const [remoteReview,setRemoteReview]=useState<ReviewTarget|null>(null);
  const reviewRequest=useRef(0);
  /** Model the canvas last displayed. A new revision of it keeps the user's view; another model is framed afresh. */
  const viewedModel=useRef('');
  const cameraIntent=useRef<{workspace:string;revision:string;action:CameraAction}|null>(null);
  const [properties,setProperties] = useState<Inspection|null>(null);
  const [inspectStatus,setInspectStatus]=useState('');
  const [historyTraceBusy,setHistoryTraceBusy]=useState(false);
  const [selectionMode,setSelectionMode]=useState<SelectionMode>('face');
  const [fillSelection,setFillSelection]=useState(()=>localStorage.getItem('cadpad.fill-selection')==='1');
  useEffect(()=>{localStorage.setItem('cadpad.fill-selection',fillSelection?'1':'0');},[fillSelection]);
  const [panel,setFocusedTool]=useState<'model'|'motion'|'assistant'>('assistant');
  const [modelOpen,setModelOpen]=useState(true),[motionOpen,setMotionOpen]=useState(false),[assistantOpen,setAssistantOpen]=useState(true);
  function setPanel(target:'model'|'motion'|'assistant'){
    setFocusedTool(target);
    if(hostRef.current){hostRef.current.showTool(target==='motion'?motionTask:target);if(target==='assistant')requestAnimationFrame(()=>document.getElementById('model-prompt')?.focus());return;}
    if(target==='model'){setModelOpen(true);setMotionOpen(false);}
    else if(target==='motion'){setMotionOpen(true);setModelOpen(false);}
    else {setAssistantOpen(true);requestAnimationFrame(()=>document.getElementById('model-prompt')?.focus());}
  }
  const [motionTask,setMotionTask]=useState<MotionTask>('test');
  // Mount Requirements on first open; it stays mounted afterwards so closing keeps drafts.
  const requirementsMounted=useRef(false);if(motionOpen)requirementsMounted.current=true;
  function openMotionTool(task:MotionTask,toggle=false){
    if(hostRef.current){hostRef.current.showTool(task,toggle);setMotionTask(task);setFocusedTool('motion');return;}
    const opening=!(toggle&&motionOpen&&motionTask===task);
    setMotionTask(task);setMotionOpen(opening);if(opening)setModelOpen(false);setFocusedTool('motion');
  }
  useEffect(()=>{if(!host)return;setModelOpen(host.visibleTools.includes('model'));setAssistantOpen(host.visibleTools.includes('assistant'));setMotionOpen(host.visibleTools.includes('test'));},[host?.visibleTools.join(',')]);
  useEffect(()=>{
    if(!host?.active||!project)return;
    const onSelect=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;instanceId:string}>).detail;
      if(detail.workspace!==project.workspace_id)return;
      if(viewer.current?.hasScene(detail.workspace,detail.revision))viewer.current.select(detail.instanceId);
      setSelection({revision:detail.revision,instance_id:detail.instanceId,entity_id:'part:0'});
    };
    const onVisibility=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;hidden:string[];source?:string}>).detail;
      if(detail.workspace!==project.workspace_id||detail.source==='app')return;
      applyVisibility(new Set(detail.hidden));
    };
    const isCurrentNativeEvent=(detail?:{workspace?:string;revision?:string})=>!!detail&&detail.workspace===project.workspace_id&&detail.revision===project.revision;
    const onNativeHover=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;featureId:string|null;partId?:string|null}>).detail;
      if(!isCurrentNativeEvent(detail))return;
      viewer.current?.setNativeHover?.(detail.featureId?{part:detail.partId||project.model.parts[0]?.instance_id,feature:detail.featureId}:null);
    };
    const onNativeParameter=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;targets:NativeParameterTarget[]|null}>).detail;
      if(!isCurrentNativeEvent(detail))return;
      viewer.current?.setParameterHighlight?.(detail.targets?.map(target=>({...target,workspace:detail.workspace,revision:detail.revision}))??null);
    };
    const onNativeCandidate=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;candidate:{part:string;feature:string;role:string}|null}>).detail;
      if(!isCurrentNativeEvent(detail))return;
      viewer.current?.setCandidateHighlight?.(detail.candidate);
    };
    const onNativeSelect=(event:Event)=>{
      const detail=(event as CustomEvent<{workspace:string;revision:string;featureIds:string[];partId?:string|null;clear?:boolean}>).detail;
      if(!isCurrentNativeEvent(detail))return;
      if(detail.clear){setSelection(null);viewer.current?.selectEntity(null);return;}
      if(!detail.partId)return;
      const part=project.model.parts.find(item=>item.instance_id===detail.partId||item.name===detail.partId);
      const instanceId=part?.instance_id??detail.partId;
      if(viewer.current?.hasScene(detail.workspace,detail.revision))viewer.current.select(instanceId);
      setSelection({revision:detail.revision,instance_id:instanceId,entity_id:'part:0'});
    };
    window.addEventListener('cadpad-canvas-select',onSelect);
    window.addEventListener('cadpad-canvas-visibility',onVisibility);
    window.addEventListener('cadpad-native-hover',onNativeHover);
    window.addEventListener('cadpad-native-parameter',onNativeParameter);
    window.addEventListener('cadpad-native-candidate-highlight',onNativeCandidate);
    window.addEventListener('cadpad-native-select',onNativeSelect);
    return()=>{
      window.removeEventListener('cadpad-canvas-select',onSelect);
      window.removeEventListener('cadpad-canvas-visibility',onVisibility);
      window.removeEventListener('cadpad-native-hover',onNativeHover);
      window.removeEventListener('cadpad-native-parameter',onNativeParameter);
      window.removeEventListener('cadpad-native-candidate-highlight',onNativeCandidate);
      window.removeEventListener('cadpad-native-select',onNativeSelect);
      viewer.current?.setNativeHover?.(null);
      viewer.current?.setCandidateHighlight?.(null);
      viewer.current?.setParameterHighlight?.(null);
    };
  },[host?.active,project?.workspace_id,project?.revision]);
  useEffect(()=>{
    const onRedraw=()=>{
      if(hostRef.current&&!hostRef.current.visible)return;
      externalCheck.current();
      viewer.current?.redraw();
    };
    window.addEventListener('cadpad-canvas-redraw',onRedraw);
    return()=>window.removeEventListener('cadpad-canvas-redraw',onRedraw);
  },[]);
  /** What the assistant points out on the canvas, and the revision it is drawn on; it goes away with that revision. */
  const [pointed,setPointed]=useState<{revision:string;marks:(Callout&{off?:boolean})[]}|null>(null);
  const pointedRef=useRef(pointed);
  function updatePointed(next:{revision:string;marks:(Callout&{off?:boolean})[]}|null){pointedRef.current=next;setPointed(next);}
  /** The movement the assistant is showing. Labels and a movement share one place on the canvas, so one replaces the other. */
  const [shownMotion,setShownMotion]=useState<ShownMotion|null>(null);
  const motionRun=useRef(0),motionRequest=useRef(0);
  function playMotion(plan:MotionPlan,autoplay:boolean){
    if(reviewRef.current){reviewRequest.current++;viewer.current?.setReview(null);updateReview(null);}
    if(pointedRef.current)clearCallouts();
    setShownMotion({plan,run:++motionRun.current,autoplay});
  }
  function closeMotion(){motionRequest.current++;setShownMotion(null);}
  /** Play a movement by its id, from a chat link or the toolbar menu. False when no model is on screen. */
  function replayMotion(id:string){
    const current=currentProject.current;
    if(hostRef.current&&!hostRef.current.visible)return false;
    if(!current||!viewer.current?.hasScene(current.workspace_id,current.revision))return false;
    const request=++motionRequest.current;
    void invoke<MotionPlan>('replay_motion',{workspace:current.workspace_id,id}).then(plan=>{
      const now=currentProject.current;
      if(request!==motionRequest.current)return;
      if(now&&now.workspace_id!==plan.workspace_id)return hostRef.current?.showMotion?.(plan);
      if(now?.revision===plan.revision)playMotion(plan,true);
    }).catch(error=>{if(request===motionRequest.current)setError(message(error));});
    return true;
  }
  useEffect(()=>{
    const onMotion=(event:Event)=>{
      if(!event.defaultPrevented&&replayMotion((event as CustomEvent<MotionRequest>).detail.id))event.preventDefault();
    };
    window.addEventListener(MOTION_EVENT,onMotion);
    return()=>window.removeEventListener(MOTION_EVENT,onMotion);
  },[]);
  /** The movements the toolbar offers, and a count that asks for them again. */
  const [motionList,setMotionList]=useState<MotionList|null>(null),[motionListAge,setMotionListAge]=useState(0);
  useEffect(()=>{
    if(!project)return;
    const {workspace_id,revision}=project;let latest=true;
    // Without a list there is only no button.
    void invoke<MotionList>('list_motions',{workspace:workspace_id}).then(list=>{
      if(latest&&list?.workspace_id===workspace_id&&list.revision===revision)setMotionList(list);
    }).catch(()=>{if(latest)setMotionList(null);});
    return()=>{latest=false;};
  },[project?.workspace_id,project?.revision,motionListAge]);
  const movements=motionList&&motionList.workspace_id===project?.workspace_id&&motionList.revision===project?.revision?motionList.motions:[];
  /** Take a saved movement off the menu. One that is playing keeps playing. */
  function hideMotion(id:string){
    const current=currentProject.current;
    if(!current)return;
    void invoke('hide_motion',{workspace:current.workspace_id,id}).then(()=>setMotionListAge(age=>age+1)).catch(error=>setError(message(error)));
  }
  function clearCallouts(){viewer.current?.setCallouts([]);updatePointed(null);}
  /** Hide or show one label and its highlight. The camera and the part stay as they are. */
  function toggleCallout(label:string){
    const active=pointedRef.current;
    if(!active)return;
    const marks=active.marks.map(mark=>mark.label===label?{...mark,off:!mark.off}:mark);
    if(!reviewRef.current)viewer.current?.setCallouts(marks.filter(mark=>!mark.off));
    updatePointed({...active,marks});
  }
  useEffect(()=>{
    const onCallout=(event:Event)=>{
      const {revision,callout}=(event as CustomEvent<CalloutRequest>).detail,current=currentProject.current,viewport=viewer.current;
      if(event.defaultPrevented||hostRef.current&&!hostRef.current.visible)return;
      if(!current||current.revision!==revision||!viewport?.hasScene(current.workspace_id,revision))return;
      event.preventDefault();
      if(reviewRef.current){reviewRequest.current++;viewport.setReview(null);updateReview(null);}
      closeMotion();
      const missing=viewport.setCallouts([callout],{frame:true});
      updatePointed(missing.length?null:{revision,marks:[callout]});
      if(missing.length)setError(`“${callout.label}” is on a hidden part. Show the part to see it.`);
    };
    window.addEventListener(CALLOUT_EVENT,onCallout);
    return()=>window.removeEventListener(CALLOUT_EVENT,onCallout);
  },[]);
  const [advancedView,setAdvancedView]=useState(false);
  const [editing,setEditing]=useState(false);
  const menuAction=useRef<(action:string)=>void>(()=>{});
  const settingsDialog=useRef<HTMLDialogElement>(null);
  const [dimensions,setDimensions] = useState(false), [scope,setScope] = useState<Scope>('selected');
  const [ruler,setRuler]=useState(false);
  const [seeThrough,setSeeThrough] = useState(false);
  const [motion,setMotion]=useState<MotionSnapshot|null>(null);
  const currentMotion=useRef<MotionSnapshot|null>(null);
  const [busy,setBusy] = useState(false);
  const mutationBusy=useRef(false);
  const liveJob=useRef<Job|null>(null);
  const liveJobWorkspace=useRef<string|null>(null);
  /** Track which workspace the active job belongs to; the shared chrome follows the focused canvas. */
  function assignJob(workspace:string|null|undefined,next:Job|null){
    liveJobWorkspace.current=workspace??null;
    liveJob.current=next;
    setJob(next);
  }
  function jobRunning(workspace?:string|null){
    const job=liveJob.current;
    return !!job&&['queued','running'].includes(job.state)&&!!workspace&&liveJobWorkspace.current===workspace;
  }
  /** Explorer → Model History; `workspace` is the Explorer's catalog workspace. */
  const [timelineModel,setTimelineModel]=useState<{workspace:string;model:HistoryModel}|null>(null);
  const [hidden,updateHidden] = useState<Set<string>>(new Set());
  const hiddenIntent=useRef<Set<string>>(new Set());
  function setHidden(next:Set<string>){hiddenIntent.current=next;updateHidden(next);}
  const displayRetry = useRef(false);
  const [notice,setNotice] = useState('');
  const [exportStatus,setExportStatus]=useState<{workspace:string;message:string}|null>(null);
  const [sharedExportStatus,setSharedExportStatus]=useState<{workspace:string;message:string}|null>(null);
  const [focusJob,setFocusJob]=useState<{workspace:string;job:Job}|null>(null);
  const exporting=useRef(false);
  function publishExportStatus(next:{workspace:string;message:string}|null){
    setExportStatus(next);
    if(typeof window!=='undefined'&&typeof CustomEvent==='function'){
      window.dispatchEvent(new CustomEvent('cadpad-export-status',{detail:next}));
    }
  }
  useEffect(()=>{
    if(!host?.chrome)return;
    const onExportStatus=(event:Event)=>setSharedExportStatus((event as CustomEvent<{workspace:string;message:string}|null>).detail??null);
    window.addEventListener('cadpad-export-status',onExportStatus);
    return()=>window.removeEventListener('cadpad-export-status',onExportStatus);
  },[host?.chrome]);
  /** Bumped when the agent re-presents the canvas, so a cosmetic makeover plays once. */
  const [makeover,setMakeover]=useState(0);
  const makeoverTimer=useRef<number|null>(null);
  function flashCanvas(){
    setMakeover(value=>value+1);
    if(makeoverTimer.current!==null)window.clearTimeout(makeoverTimer.current);
    makeoverTimer.current=window.setTimeout(()=>{makeoverTimer.current=null;setMakeover(0);},1700);
  }
  const [selectionNotice,setSelectionNotice]=useState('');
  useEffect(()=>{
    if(!selectionNotice)return;
    const timer=window.setTimeout(()=>setSelectionNotice(''),5000);
    return()=>window.clearTimeout(timer);
  },[selectionNotice]);
  const [cleaningCache,setCleaningCache]=useState(false);
  const [workspaces,setWorkspaces]=useState<{workspace_id:string;name:string;running:number;model_parent?:string}[]>([]);
  const [externalScan,setExternal] = useState<{workspace:string;revision:string;savedRevision:string|null;changed:boolean;fingerprint:string;changes:Record<string,string>;conflicts?:string[];source_kind?:string}|null>(null);
  const external=externalScan&&externalScan.workspace===project?.workspace_id&&externalScan.revision===project.revision&&externalScan.savedRevision===project.saved_revision?externalScan:null;
  const [externalReviewOpen,setExternalReviewOpen]=useState(false);
  const [externalReloadFailed,setExternalReloadFailed]=useState(false);
  const externalReloadAttempt=useRef('');
  const externalReloadJobId=useRef('');
  const supersededCancelId=useRef('');
  const externalReloadTask=useRef<Promise<void>|undefined>(undefined);
  /** Latest disk re-check, so a viewport redraw can also pick up external edits. */
  const externalCheck=useRef<() => void>(()=>{});
  useEffect(()=>setExternalReviewOpen(false),[project?.workspace_id]);

  const [externalResolutions,setExternalResolutions]=useState<Record<string,'keep_cadpad'|'use_external'>>({});
  const reviewFingerprint=useRef('');
  const activeWorkspace = useRef<string|null>(null);
  const currentProject=useRef<Project|null>(null);
  /** Shared chrome chats stay on the project; agent turns and Explorer follow the focused canvas. */
  const displayProject=host?.chrome&&host.focusWorkspace&&host.focusWorkspace!==(project?.workspace_id||'')&&focusProject?.workspace_id===host.focusWorkspace?focusProject:project;
  const remoteSelection=host?.chrome&&host.focusWorkspace!==project?.workspace_id;
  const focusedSelection=remoteSelection&&displayProject&&host?.focusSelection&&host.focusSelection.workspace===displayProject.workspace_id&&host.focusSelection.revision===displayProject.revision?host.focusSelection:undefined;
  /** Explorer follows the focused canvas, so its selection panel inspects that canvas's workspace. */
  const explorer=displayProject||project;
  const nativeExplorer=!!explorer&&(
    isNativeModelEntry(explorer.entry_point)||isNativeModelEntry(explorer.model_entry?.entry)
    ||isNativeModelEntry(host?.focusModelEntry?.entry)||isNativeModelEntry(host?.modelEntry?.entry)
  );
  const explorerSelection=host?.chrome&&!host.active
    ?(host.focusSelection&&explorer&&host.focusSelection.workspace===explorer.workspace_id&&host.focusSelection.revision===explorer.revision?host.focusSelection.entities.at(-1)??null:null)
    :selection;
  const selectionContexts=host?.chrome&&host.allSelections
    ?host.allSelections
    :remoteSelection
      ?(focusedSelection?[focusedSelection]:[])
      :(project&&references.length?[{workspace:project.workspace_id,revision:project.revision,entities:references,omitted,parts:project.model.parts,modelLabel:host?.modelEntry?.entry.split('/').at(-1)||project.name||undefined,capture:referenceView,toggleOmitted,clear:()=>{setSelection(null);viewer.current?.selectEntity(null);setOmitted(new Set());}}]:[]);
  // Explorer marks everything selected: parts of the model it lists, and the other open models.
  const explorerSelectedParts=[...new Set([
    ...selectionContexts.filter(ctx=>ctx.workspace===explorer?.workspace_id&&ctx.revision===explorer?.revision).flatMap(ctx=>ctx.entities.map(entity=>entity.instance_id)),
    ...(explorerSelection?[explorerSelection.instance_id]:[]),
  ])];
  const explorerSelectedModels=selectionContexts.flatMap(ctx=>ctx.model&&ctx.workspace!==explorer?.workspace_id&&ctx.entities.length?[ctx.model]:[]);
  const composerSelections=selectionContexts.flatMap(ctx=>ctx.entities.map(entity=>({
    entity,workspace:ctx.workspace,omitted:ctx.omitted.has(entityKey(entity)),
    parts:ctx.parts??(ctx.workspace===displayProject?.workspace_id?displayProject.model.parts:[]),
    modelLabel:ctx.modelLabel,capture:ctx.capture,toggleOmitted:()=>ctx.toggleOmitted(entity),clear:ctx.clear,
  })));
  const composerReferences=composerSelections.map(item=>item.entity);
  const composerOmitted=remoteSelection?focusedSelection?.omitted??new Set<string>():omitted;
  const chatScope=()=>{
    const projectWs=hostRef.current?.projectWorkspace,focusWs=hostRef.current?.focusWorkspace;
    // Chats live in the project's chat book, which the chrome Assistant shows. Canvas sessions
    // (e.g. Requirements → prepareRequirement) must start turns there too, or the chat is invisible.
    // sendPrompt passes the focused model separately as modelWorkspace.
    if(projectWs)return projectWs;
    return focusWs||activeWorkspace.current;
  };
  const [settingsOpen,setSettingsOpen]=useState(false),[mcpSettings,setMcpSettings]=useState<McpSettings|null>(null);
  const [agentActivity,setAgentActivity]=useState('');
  const [chat,setChat]=useState<ChatMessage[]>([]),[agentTurn,setAgentTurn]=useState<AgentTurn|null>(null);
  const [prompt,updatePrompt]=useState('');
  const [startDraft,setStartDraft]=useState('');
  const startModelSend=useRef(false);
  const [chatList,setChatList]=useState<ChatSummary[]>([]),[activeChatId,setActiveChatId]=useState<string|null>(null),[chatBusy,setChatBusy]=useState(false);
  const [chatMessages,setChatMessages]=useState<Record<string,ChatMessage[]>>({});
  const [chatUsage,setChatUsage]=useState<Record<string,TokenUsage>>({});
  /** The latest turn of each chat shown in a split pane. `agentTurn` is the selected chat's. */
  const [paneTurns,setPaneTurns]=useState<Record<string,AgentTurn>>({});
  const paneTurnsRef=useRef(paneTurns);
  const [scrollTrigger,setScrollTrigger]=useState(0);
  const [,bumpChatDrafts]=useState(0);
  const conversationRef=useRef<HTMLDivElement>(null);
  const chatHosts=useRef(new Map<string,HTMLElement>());
  const [visibleChatIds,setVisibleChatIds]=useState<string[]>([]);
  const visibleChatIdsRef=useRef(visibleChatIds);visibleChatIdsRef.current=visibleChatIds;
  const chatMessagesRef=useRef(chatMessages);chatMessagesRef.current=chatMessages;
  const focusPromptPending=useRef(false);
  const selectedChat=useRef<{workspace:string;id:string|null}|null>(null),chatDrafts=useRef(new Map<string,string>()),chatChangePending=useRef<string|null>(null);
  function chatHost(id:string){let node=chatHosts.current.get(id);if(!node){node=document.createElement('div');node.className='dock-content-host assistant-chat-host';chatHosts.current.set(id,node);}return node;}
  // Drop map entries only — DockArea Mount cleanup detaches the host node.
  function pruneChatHosts(open:Set<string>){
    for(const id of [...chatHosts.current.keys()])if(!open.has(id))chatHosts.current.delete(id);
  }
  function pruneChatDrafts(workspace:string,open:Set<string>){
    for(const key of [...chatDrafts.current.keys()]){
      const split=key.indexOf(':');if(split<0){chatDrafts.current.delete(key);continue;}
      const owner=key.slice(0,split),id=key.slice(split+1);
      if(owner!==workspace||id!=='legacy'&&id!=='new'&&!open.has(id))chatDrafts.current.delete(key);
    }
  }
  function draftFor(chatId:string){
    const selected=selectedChat.current;
    if(selected&&chatId===(selected.id??'new'))return prompt;
    return chatDrafts.current.get(`${selected?.workspace||chatScope()||''}:${chatId}`)||'';
  }
  function setDraft(chatId:string,value:string){
    const workspace=selectedChat.current?.workspace||chatScope();
    if(!workspace)return;
    if(chatId===(selectedChat.current?.id??'new')||chatId===activeChatId){setPrompt(value);return;}
    chatDrafts.current.set(`${workspace}:${chatId}`,value);bumpChatDrafts(version=>version+1);
  }
  function setPrompt(next:React.SetStateAction<string>){
    const selected=selectedChat.current;
    updatePrompt(previous=>{
      const value=typeof next==='function'?next(previous):next;
      if(selected)chatDrafts.current.set(`${selected.workspace}:${selected.id??'legacy'}`,value);
      return value;
    });
  }
  function clearDraft(chatId:string|undefined,text:string){
    if(chatId)setDraft(chatId,'');
    else setPrompt(value=>value===text?'':value);
  }
  function restoreDraft(chatId:string|undefined,text:string){
    if(chatId){if(!draftFor(chatId))setDraft(chatId,text);}
    else setPrompt(value=>value||text);
  }
  function clearComposerAttachments(folders:string[],foreign:boolean,images:string[]){
    setFolderReferences(current=>current.filter(path=>!folders.includes(path)));
    if(!foreign){
      // Images added while the message was being sent belong to the next one.
      setAttachedImages(current=>current.filter(item=>!images.includes(item.data)));
      if(selectionContexts.length){
        const cleared=new Set<string>();
        for(const ctx of selectionContexts){if(!cleared.has(ctx.workspace)){cleared.add(ctx.workspace);ctx.clear();}}
      }else{setSelection(null);viewer.current?.selectEntity(null);setOmitted(new Set());}
    }
  }
  const pendingAgentStarts=useRef(new Map<string,PendingAgentStart>());
  const [agentStarts,setAgentStarts]=useState<Record<string,'starting'|'cancelling'>>({});
  const agentScope=host?.chrome?(host.projectWorkspace||host.focusWorkspace):project?.workspace_id;
  const agentSending=!!agentScope&&!!agentStarts[agentScope];
  const agentStartCancelling=!!agentScope&&agentStarts[agentScope]==='cancelling';
  // Chat loads and live turn updates are independent; streaming must not drop a
  // just-fetched user message that refreshChat is about to commit.
  const chatEpoch=useRef(0);
  const [providerOpen,setProviderOpen]=useState(false),[providerSettings,setProviderSettings]=useState<AgentSettings|null>(null);
  const [agentCatalog,setAgentCatalog]=useState<{backend:string;models:ModelChoice[]}|null>(null);
  const [agentBackend,setAgentBackend]=useState('claude_cli');
  const [modelId,setModelId]=useState(''),[apiKey,setApiKey]=useState(''),[savingProvider,setSavingProvider]=useState(false);
  const [cloudSettings,setCloudSettings]=useState<CloudSettings|null>(null);
  const [cloudAccount,setCloudAccount]=useState<CloudAccount|null>(null);
  const [cloudDevices,setCloudDevices]=useState<CloudDevicesResponse|null>(null);
  const [cloudDevicesLoading,setCloudDevicesLoading]=useState(false);
  const [revokingDeviceId,setRevokingDeviceId]=useState<string|null>(null);
  const [cloudReauthMessage,setCloudReauthMessage]=useState('');
  const [signingInCloud,setSigningInCloud]=useState(false);
  const agentConfigPending=useRef(false);
  const assistantVisible=host?host.chrome&&host.visibleTools.includes('assistant'):assistantOpen;
  useEffect(()=>{
    if(!focusPromptPending.current||!assistantVisible)return;
    const input=document.getElementById('model-prompt');
    if(!input)return;
    focusPromptPending.current=false;
    input.focus();
  },[assistantVisible,activeChatId,visibleChatIds.join('\0')]);
  const savedBackend=providerSettings?.backend||providerSettings?.provider;
  const savedBackendRef=useRef(savedBackend);savedBackendRef.current=savedBackend;
  const savedModel=providerSettings?.model||'';
  const catalogBackend=providerOpen?agentBackend:assistantVisible?savedBackend:undefined;
  const agentModels=agentCatalog?.backend===agentBackend?agentCatalog.models:null;
  const composerModels=agentCatalog&&agentCatalog.backend===savedBackend?agentCatalog.models:[];
  const savedBackendIsDirect=savedBackend==='anthropic_api'||savedBackend==='openrouter_api';
  const composerDefaultLabel=savedBackend==='cadpad_cloud'?'Cadpad Cloud':savedBackend?providerDefaultLabel(savedBackend):'Configure assistant';
  // Cadpad Cloud picks the model itself.
  const composerModelOptions:ModelOption[]=!savedBackend?[]:savedBackend==='cadpad_cloud'?[{value:'',label:composerDefaultLabel}]:[
    ...(!savedBackendIsDirect?[{value:'',label:composerDefaultLabel}]:[]),
    ...(savedModel&&!composerModels.some(model=>model.id===savedModel)?[{value:savedModel,label:savedModel}]:[]),
    ...composerModels.map(model=>({value:model.id,label:model.label,detail:model.id===model.label?undefined:model.id})),
  ];
  const liveTurn=useRef<AgentTurn|null>(null);
  const pendingTurnChat=useRef(new Map<string,string>());
  const settledTurns=useRef(new Set<string>());
  const [pendingChatIds,setPendingChatIds]=useState<string[]>([]);
  const [landedChat,setLandedChat]=useState<{id:string;seq:number}|null>(null);
  const [queuedPrompts,setQueuedPrompts]=useState<QueuedPrompt[]>([]);
  const queuedPromptsRef=useRef<QueuedPrompt[]>([]);
  const queuedPromptSeq=useRef(0);
  const queueFlushing=useRef(new Set<string>());
  const queueBlocked=useRef(new Set<string>());
  /** A chat's messages as last loaded; the selected chat when no ID is given. */
  function messagesOf(chatId?:string|null):ChatMessage[]{
    const selected=selectedChat.current?.id;
    return chatMessagesRef.current[chatId&&chatId!=='new'?chatId:selected??'']??[];
  }
  function chatPlan(chatId?:string|null){return currentPlan(messagesOf(chatId));}
  /** Modes the user chose, by chat. Any other chat is in the mode its messages say. */
  const [chatModes,setChatModes]=useState<Record<string,ChatMode>>({});
  function modeOf(chatId:string|undefined,messages:ChatMessage[]):ChatMode{
    return planUnavailable?'build':chatModes[chatId||'new']??chatModeOf(messages);
  }
  function setMode(chatId:string|undefined,mode?:ChatMode){
    setChatModes(({[chatId||'new']:_old,...rest})=>mode?{...rest,[chatId||'new']:mode}:rest);
  }
  const planNow=useRef(new Set<string>());
  const [planBusy,setPlanBusy]=useState(false);
  /** Show a plan's new state at once; the chat reload that follows brings its messages. */
  function showPlan(chatId:string,plan:Plan){
    const apply=(list:ChatMessage[])=>list.length?list.map((entry,index)=>index===list.length-1?{...entry,plan}:entry):list;
    if(selectedChat.current?.id===chatId)setChat(apply);
    if(chatMessagesRef.current[chatId])chatMessagesRef.current={...chatMessagesRef.current,[chatId]:apply(chatMessagesRef.current[chatId])};
    setChatMessages(current=>current[chatId]?{...current,[chatId]:apply(current[chatId])}:current);
  }
  async function planCall(chatId:string,call:(workspace:string)=>Promise<Plan|null>):Promise<boolean>{
    const workspace=chatScope();if(!workspace||planNow.current.has(chatId))return false;
    planNow.current.add(chatId);setPlanBusy(true);setError('');
    try{const plan=await call(workspace);if(plan&&chatScope()===workspace)showPlan(chatId,plan);return true;}
    catch(error){if(chatScope()===workspace)setError(message(error));return false;}
    finally{
      planNow.current.delete(chatId);setPlanBusy(planNow.current.size>0);
      if(chatScope()===workspace)await refreshChat(workspace).catch(error=>setError(message(error)));
    }
  }
  function planAction(chatId:string,plan:Plan,action:PlanAction){
    const modelWorkspace=(displayProject??currentProject.current)?.workspace_id;
    if(action==='run'||action==='retry'||action==='skip'){queueBlocked.current.delete(chatScope()??'');setMode(chatId,'build');}
    return planCall(chatId,workspace=>invoke<Plan|null>('agent_plan_action',{workspace,chatId,planId:plan.id,version:plan.version,action,modelWorkspace:modelWorkspace??null}));
  }
  function editPlan(chatId:string,plan:Plan,draft:PlanDraft){
    return planCall(chatId,workspace=>invoke<Plan>('agent_edit_plan',{workspace,chatId,planId:plan.id,version:plan.version,draft}));
  }
  async function undoPlanStep(chatId:string,plan:Plan,step:PlanStep){
    const model=currentProject.current?.workspace_id;
    const undone=await planCall(chatId,workspace=>invoke<Plan>('agent_undo_plan_step',{workspace,chatId,planId:plan.id,stepId:step.id}));
    if(undone&&model)await invoke<Project>('project',{workspace:model}).then(next=>{if(currentProject.current?.workspace_id===model)adopt(next);}).catch(error=>setError(message(error)));
  }
  function updateQueued(updater:(current:QueuedPrompt[])=>QueuedPrompt[]){
    const next=updater(queuedPromptsRef.current);
    queuedPromptsRef.current=next;
    setQueuedPrompts(next);
  }
  function removeQueued(item:QueuedPrompt){
    updateQueued(list=>list.filter(entry=>entry.id!==item.id));
    queueBlocked.current.delete(item.workspace);
  }
  function saveQueuedEdit(item:QueuedPrompt){
    const text=editingQueued?.text??'';
    if(!text.trim())return;
    const next=rewrap(item.submission,item.display,text);
    updateQueued(list=>list.map(entry=>entry.id===item.id?{...entry,submission:next.text,display:next.display,message:{...entry.message,...next}}:entry));
    setEditingQueued(null);
  }
  /** Send a queued message now: stop the reply in flight and let this message go first. */
  async function sendQueuedNow(item:QueuedPrompt){
    const workspace=item.workspace;
    updateQueued(list=>[item,...list.filter(entry=>entry.id!==item.id)]);
    queueBlocked.current.delete(workspace);
    const active=liveTurn.current;
    if(chatPlan(item.chatId)?.state==='running'||active&&active.workspace_id===workspace&&['running','cancelling'].includes(active.state)){
      try{await stopAgent();}catch(error){if(chatScope()===workspace)setError(message(error));}
    }
    await flushQueued(workspace,item.id);
  }
  function publishPending(){
    const ids=[...new Set(pendingTurnChat.current.values())];
    setPendingChatIds(current=>current.length===ids.length&&current.every((id,index)=>id===ids[index])?current:ids);
  }
  function notePendingChat(chatId:string,turnId?:string){
    if(!chatId||turnId&&settledTurns.current.has(turnId))return;
    if(turnId){pendingTurnChat.current.delete(`local:${chatId}`);pendingTurnChat.current.set(turnId,chatId);}
    else pendingTurnChat.current.set(`local:${chatId}`,chatId);
    publishPending();
  }
  function noteSettledChat(chatId:string,turnId:string){
    if(!chatId||!turnId||settledTurns.current.has(turnId))return;
    settledTurns.current.add(turnId);
    pendingTurnChat.current.delete(turnId);
    pendingTurnChat.current.delete(`local:${chatId}`);
    publishPending();
    setLandedChat({id:chatId,seq:settledTurns.current.size});
  }
  function dropPendingStart(chatId:string){
    if(!pendingTurnChat.current.delete(`local:${chatId}`))return;
    publishPending();
  }
  function resetChatAttention(){
    pendingTurnChat.current.clear();settledTurns.current.clear();setPendingChatIds([]);setLandedChat(null);
  }
  /** The turn to show after an update, or null when the update is older than what is shown. */
  function nextTurn(old:AgentTurn|null|undefined,turn:AgentTurn):AgentTurn|null{
    if(old?.id!==turn.id)return turn;
    if(!['running','cancelling'].includes(old.state)&&['running','cancelling'].includes(turn.state))return null;
    return old.state==='cancelling'&&turn.state==='running'?{...turn,state:'cancelling',activity:'Stopping…'}:turn;
  }
  function showTurn(turn:AgentTurn|null){
    const next=turn&&nextTurn(liveTurn.current,turn);
    if(turn&&!next)return;
    liveTurn.current=next;setAgentTurn(next);
    // The chat keeps its turn on screen when another pane is selected.
    if(next?.chat_id)storePaneTurns({...paneTurnsRef.current,[next.chat_id]:next});
  }
  function storePaneTurns(next:Record<string,AgentTurn>){paneTurnsRef.current=next;setPaneTurns(next);}
  /** Update a visible chat that is not the selected one. */
  function showPaneTurn(turn:AgentTurn){
    const id=turn.chat_id;if(!id||!visibleChatIdsRef.current.includes(id))return;
    const next=nextTurn(paneTurnsRef.current[id],turn);
    if(next)storePaneTurns({...paneTurnsRef.current,[id]:next});
  }
  /** Read a visible chat that is not the selected one. */
  async function loadPane(workspace:string,chatId:string){
    const result=await invoke<{messages:ChatMessage[];turn?:AgentTurn|null}>('agent_conversation',{workspace,chatId});
    if(chatScope()!==workspace||!visibleChatIdsRef.current.includes(chatId)||!Array.isArray(result.messages))return;
    setChatMessages(current=>({...current,[chatId]:result.messages}));
    const turn=result.turn,shown=paneTurnsRef.current[chatId];
    // Streamed text can be ahead of this reply.
    if(turn&&!(shown?.id===turn.id&&['running','cancelling'].includes(turn.state)))showPaneTurn({...turn,chat_id:chatId});
  }
  function acceptChat(workspace:string,result:{messages:ChatMessage[];turn:AgentTurn|null;active_chat_id?:string;usage?:TokenUsage;chats?:ChatSummary[]}){
    if(!result||!Array.isArray(result.messages))throw new Error('The conversation reply is invalid. Your project is unchanged.');
    const id=result.active_chat_id??null,previous=selectedChat.current;
    if(!previous||previous.workspace!==workspace||previous.id!==id)updatePrompt(chatDrafts.current.get(`${workspace}:${id??'legacy'}`)||'');
    const saved=result.chats??[];
    setChatList(current=>{
      const drafts=previous?.workspace===workspace
        ?current.filter(chat=>chat.message_count===0&&(chat.id===id||chatDrafts.current.get(`${workspace}:${chat.id}`))&&!saved.some(summary=>summary.id===chat.id))
        :[];
      // Empty conversations are selectable on the server but omitted from its history.
      if(id&&!result.messages.length&&!saved.some(chat=>chat.id===id)&&!drafts.some(chat=>chat.id===id)){
        drafts.push({id,title:'New chat',created_at:0,updated_at:0,message_count:0});
      }
      return [...saved,...drafts];
    });
    selectedChat.current={workspace,id};setActiveChatId(id);setChat(result.messages);if(id)setChatMessages(current=>({...current,[id]:result.messages}));
    setChatUsage(current=>{
      const next={...current};
      for(const summary of result.chats??[])if(summary.usage)next[summary.id]=summary.usage;
      if(id&&result.usage)next[id]=result.usage;
      return next;
    });
    showTurn(result.turn);
    const live=result.turn;
    if(live?.chat_id&&['running','cancelling'].includes(live.state))notePendingChat(live.chat_id,live.id);
    else if(live?.chat_id&&live.id&&['succeeded','failed','cancelled'].includes(live.state)&&(pendingTurnChat.current.has(live.id)||[...pendingTurnChat.current.values()].includes(live.chat_id)))noteSettledChat(live.chat_id,live.id);
  }
  async function refreshChat(workspace:string){
    if(chatChangePending.current===workspace)return;
    const epoch=++chatEpoch.current;
    const result=await invoke<{messages:ChatMessage[];turn:AgentTurn|null;active_chat_id?:string;chats?:ChatSummary[]}>('agent_conversation',{workspace});
    if(chatScope()===workspace&&chatEpoch.current===epoch)acceptChat(workspace,result);
  }
  async function rateMessage(chatId:string,index:number,selected:-1|1|undefined,rating:-1|1){
    const workspace=chatScope();if(!workspace||chatId==='new'||ratingBusy)return;
    const key=`${workspace}:${chatId}:${index}`,next=selected===rating?0:rating;
    setRatingBusy(key);setError('');
    try{
      await invoke('agent_rate_message',{workspace,chatId,index,rating:next});
      const apply=(list:ChatMessage[])=>list.map((message,i)=>i===index?{...message,rating:next===0?undefined:next}:message);
      if(chatId===(activeChatId||'new'))setChat(apply);
      setChatMessages(current=>current[chatId]?{...current,[chatId]:apply(current[chatId])}:current);
    }catch(error){setError(message(error));}
    finally{setRatingBusy(null);}
  }
  async function changeChat(action:'new'|'select'|'remove'|'restore'|`fork:${number}`,id?:string):Promise<boolean>{
    const workspace=chatScope();if(!workspace||chatChangePending.current||pendingAgentStarts.current.has(workspace))return false;
    chatChangePending.current=workspace;setChatBusy(true);chatEpoch.current++;setError('');
    try{
      const result=await invoke<{messages:ChatMessage[];turn:AgentTurn|null;active_chat_id:string;chats:ChatSummary[]}>('agent_chat',{workspace,action,chatId:id??null});
      if(chatScope()!==workspace)return false;
      const previousChatId=selectedChat.current?.id;
      acceptChat(workspace,result);if(action==='remove'&&id)updateQueued(list=>{const next=list.filter(item=>item.chatId!==id);if(!next.some(item=>item.workspace===workspace))queueBlocked.current.delete(workspace);return next;});if(action==='new'&&result.active_chat_id!==previousChatId)setAttachedImages([]);setOmitted(new Set());focusPromptPending.current=true;if(result.active_chat_id===previousChatId)requestAnimationFrame(()=>{const input=document.getElementById('model-prompt');if(input){focusPromptPending.current=false;input.focus();}});return true;
    }catch(error){if(chatScope()===workspace)setError(message(error));return false;}
    finally{chatChangePending.current=null;setChatBusy(false);}
  }
  /** Continue in a new chat from just before message `index`, with that message back in the composer. The model is left as it is. */
  async function forkChat(chatId:string,index:number,entry:ChatMessage):Promise<boolean>{
    setQuestionDismissedInNew(true);
    if(!await changeChat(`fork:${index}`,chatId))return false;
    const id=selectedChat.current?.id;
    if(!id)return false;
    setDraft(id,entry.display??entry.text);
    setMode(id,entry.planning?'plan':'build');
    setFolderReferences(entry.folders??[]);
    const images=entry.images?.length?entry.images:entry.image?[entry.image]:[];
    setAttachedImages(addAttachedImages([],images.map(data=>({data,preview:`data:image/png;base64,${data}`,name:'reference.png'}))));
    return true;
  }
  function starting(workspace:string,state?:'starting'|'cancelling'){
    setAgentStarts(current=>{const next={...current};if(state)next[workspace]=state;else delete next[workspace];return next;});
  }
  async function cancelAcceptedStart(pending:PendingAgentStart){
    const turn=pending.turn;if(!turn)return;
    const previous=liveTurn.current?.id===turn.id?liveTurn.current:turn;
    if(liveTurn.current?.id===turn.id&&!['running','cancelling'].includes(liveTurn.current.state))return;
    if(activeWorkspace.current===pending.workspace&&liveTurn.current?.id===turn.id)showTurn({...liveTurn.current,state:'cancelling',activity:'Stopping…'});
    try{
      const stopped=await(pending.stopping??=invoke<AgentTurn>('agent_stop',{turnId:turn.id}));
      if(activeWorkspace.current===pending.workspace&&liveTurn.current?.id===turn.id)showTurn(stopped);
    }catch(error){
      if(liveTurn.current?.id===turn.id&&!['running','cancelling'].includes(liveTurn.current.state))return;
      if(activeWorkspace.current===pending.workspace&&liveTurn.current?.id===turn.id&&liveTurn.current.state==='cancelling'){const restored={...liveTurn.current,state:previous.state,activity:previous.activity};liveTurn.current=restored;setAgentTurn(restored);}
      throw error;
    }
  }
  const [ratingBusy,setRatingBusy]=useState<string|null>(null);
  const [editingMessage,setEditingMessage]=useState<MessageEdit|null>(null);
  const [editingMessageBusy,setEditingMessageBusy]=useState(false);
  const [editingQueued,setEditingQueued]=useState<{id:number;text:string}|null>(null);
  const [pendingRestore,setPendingRestore]=useState<{checkpoint_revision?:string;chatId:string;index:number}|null>(null);
  const [restoringMessage,setRestoringMessage]=useState(false);
  useEffect(()=>{setPendingRestore(null);},[project?.workspace_id,activeChatId]);
  const [revertConflict,setRevertConflict]=useState<{text:string;components:string[];/** Editing a message: continue without undoing anything, instead of restoring the whole model. */keep?:boolean;run:()=>Promise<void>}|null>(null);
  const componentsFrom=(chatId:string,index:number)=>componentPathsFrom(chatId===activeChatId?chat:chatMessagesRef.current[chatId]||[],index);
  const [resolvingConflict,setResolvingConflict]=useState(false);
  /**
   * Undo what this chat changed from message `index` on, keeping other chats' and the user's changes.
   * `exact` instead returns the whole model to the message's checkpoint; only the user's
   * explicit choice after a conflict does that.
   */
  async function restoreMessageCheckpoint(checkpointRevision:string|undefined,index:number,chatId:string,exact=false){
    const current=currentProject.current;
    if(!current)return;
    if(jobRunning(current.workspace_id))throw new Error('Wait for the current build to finish before changing the model.');
    if(!exact){
      try{await invoke('agent_revert_chat',{workspace:current.workspace_id,chatId,index});}
      catch(error){
        const text=error&&typeof error==='object'&&typeof (error as {message?:unknown}).message==='string'?(error as {message:string}).message:message(error);
        if(errorCode(error)==='REVERT_CONFLICT')throw new RevertConflict(text);
        throw new Error(text);
      }
      adopt(await invoke<Project>('project',{workspace:current.workspace_id}));
    }else{
      // Restores the model to the checkpoint and the components changed since this message.
      try{await invoke('agent_restore_chat',{workspace:current.workspace_id,chatId,index,model:current.workspace_id,revision:current.revision,target:checkpointRevision??null});}
      catch(error){
        const text=error&&typeof error==='object'&&typeof (error as {message?:unknown}).message==='string'?(error as {message:string}).message:message(error);
        throw new Error(`${text} Your conversation was kept.`);
      }
      adopt(await invoke<Project>('project',{workspace:current.workspace_id}));
    }
    await rewindChat(current.workspace_id,index,chatId);
  }
  async function rewindChat(workspace:string,index:number,chatId:string){
    await invoke('agent_chat',{workspace,action:`rewind:${index}`,chatId});
    await refreshChat(workspace);
    window.dispatchEvent(new CustomEvent('cadpad-canvas-redraw'));
  }
  async function confirmMessageRestore(){
    const target=pendingRestore;
    if(!target||restoringMessage)return;
    setRestoringMessage(true);setError('');
    try{
      await restoreMessageCheckpoint(target.checkpoint_revision,target.index,target.chatId);
      setPendingRestore(null);
    }catch(error){
      setPendingRestore(null);
      if(error instanceof RevertConflict)setRevertConflict({text:error.message,components:componentsFrom(target.chatId,target.index),run:()=>restoreMessageCheckpoint(target.checkpoint_revision,target.index,target.chatId,true)});
      else setError(message(error));
    }finally{setRestoringMessage(false);}
  }
  async function confirmRevertConflict(){
    const pending=revertConflict;
    if(!pending||resolvingConflict)return;
    setResolvingConflict(true);setError('');
    try{await pending.run();}catch(error){setError(message(error));}
    finally{setResolvingConflict(false);setRevertConflict(null);}
  }
  async function submitMessageEdit(){
    const edit=editingMessage;
    if(!edit||!currentProject.current||!edit.text.trim()||editingMessageBusy)return;
    setEditingMessageBusy(true);setError('');
    const resend=async()=>{
      setEditingMessage(null);
      const next=rewrap(edit.wrapped,edit.display,edit.text);
      await sendPrompt(next.text,edit.chatId,edit,undefined,undefined,{display:next.display,planning:edit.planning});
    };
    try{
      await restoreMessageCheckpoint(edit.checkpoint_revision,edit.index,edit.chatId);
      await resend();
    }catch(error){
      const workspace=currentProject.current?.workspace_id;
      if(error instanceof RevertConflict&&workspace)setRevertConflict({text:error.message,components:[],keep:true,run:async()=>{await rewindChat(workspace,edit.index,edit.chatId);await resend();}});
      else setError(message(error));
    }finally{setEditingMessageBusy(false);}
  }
  const loadArtifact=(workspace:string,revision:string)=>(handle:string)=>invoke<ArrayBuffer>('artifact',{workspace,revision,handle});
  async function startReview(target:ReviewTarget){
    const current=currentProject.current;
    if(current?.workspace_id!==target.workspace||current.revision!==target.after)return;
    const request=++reviewRequest.current;
    closeMotion();
    viewer.current?.setReview(null);
    if(pointedRef.current?.revision===current.revision)viewer.current?.setCallouts([]);
    updateReview({...target,diff:null});
    try{
      const without=await invoke<{workspace:string;revision:string;model:Project['model'];temporary:boolean}|null>('open_model_without',{workspace:target.workspace,revision:target.after,actor:target.actor});
      if(!without)throw new Error("No edits from this reply remain in the current model.");
      const [after,baseline]=await Promise.all([
        captureSurfaces(target.workspace,target.after,current.model,loadArtifact(target.workspace,target.after)),
        captureSurfaces(without.workspace,without.revision,without.model,handle=>invoke<ArrayBuffer>('model_version_artifact',{workspace:without.workspace,revision:without.revision,handle})),
      ]).finally(()=>{if(without.temporary)void invoke('close_requirement_replay',{workspace:without.workspace}).catch(()=>{});});
      // Let the banner paint "Comparing…" before the synchronous diff.
      await new Promise(resolve=>setTimeout(resolve,16));
      const diff=diffSurfaces(baseline.parts,after.parts);
      const now=currentProject.current,viewport=viewer.current;
      if(!sessionAlive.current||request!==reviewRequest.current||now?.workspace_id!==target.workspace||now.revision!==target.after)return;
      if(!viewport?.hasScene(target.workspace,target.after))throw new Error('The model view is not ready.');
      viewport.setReview(diff);
      updateReview({...target,diff});
    }catch(error){if(sessionAlive.current&&request===reviewRequest.current)updateReview({...target,diff:null,error:message(error)});}
  }
  function endReview(){
    const wasReviewing=!!reviewRef.current;
    reviewRequest.current++;
    viewer.current?.setReview(null);
    updateReview(null);
    const current=currentProject.current,active=pointedRef.current;
    if(wasReviewing&&active&&current&&active.revision===current.revision&&viewer.current?.hasScene(current.workspace_id,current.revision)){
      const visible=active.marks.filter(mark=>!mark.off);
      if(visible.length)viewer.current.setCallouts(visible);
    }
  }
  function toggleReview(target:ReviewTarget,open:boolean){
    if(currentProject.current?.workspace_id===target.workspace){
      if(open)void startReview(target);else endReview();
    }else{
      window.dispatchEvent(new CustomEvent('cadpad-canvas-review',{detail:{target,open}}));
    }
  }
  async function sendPrompt(submission?:string,chatId?:string,edit?:MessageEdit,modelWorkspace?:string,queued?:QueuedPrompt,options:{display?:string;planning?:boolean;compact?:boolean;image?:string;references?:AttachedEntity[];origin?:ChatOrigin;requirementEditId?:string;onTurn?:(turn:AgentTurn)=>void}={}):Promise<boolean>{
    const {display,origin,requirementEditId}=queued??options;
    const latest=currentProject.current;
    const current=edit&&latest?.workspace_id===displayProject?.workspace_id?latest:displayProject||latest;
    // Chrome keeps one project chat book mounted across model canvases.
    const workspace=chatScope();
    const targetChat=chatId??selectedChat.current?.id??activeChatId??undefined;
    const typed=submission??(targetChat?draftFor(targetChat):prompt);
    const planText=submission===undefined?planRequest(typed):null;
    const fromComposer=submission===undefined&&!queued&&!edit;
    const planning=planText!==null||!!(queued??options).planning||fromComposer&&modeOf(targetChat,targetChat?messagesOf(targetChat):chat)==='plan';
    const submitted=planText??typed;
    if(queued&&queued.workspace!==workspace)return false;
    if(agentConfigPending.current||chatChangePending.current||chatBusy||!current||!workspace||!typed.trim())return false;
    if(planning&&planUnavailable){setError(planUnavailable);return false;}
    if(planText!==null)setMode(targetChat,'plan');
    if(!submitted.trim()){clearDraft(targetChat,typed);return false;}
    // The chat this message starts gets its own ID and takes its mode from the message.
    if(fromComposer&&(!targetChat||targetChat==='new'))setMode('new');
    if(!queued)queueBlocked.current.delete(workspace);
    const busy=chatPlan(targetChat)?.state==='running'||!!pendingAgentStarts.current.has(workspace)||!!(liveTurn.current?.workspace_id===workspace&&['running','cancelling'].includes(liveTurn.current.state));
    const foreign=!!modelWorkspace&&modelWorkspace!==current.workspace_id;
    const referenceImages=options.image?[options.image]:options.references||foreign?[]:attachedImages.map(item=>item.data);
    const collectSelected=():{attached:AttachedEntity[];captureAll:()=>string[]}=>{
      if(options.references)return {attached:options.references,captureAll:()=>[]};
      if(foreign)return {attached:[],captureAll:()=>[]};
      if(host?.chrome&&host.allSelections){
        const included=composerSelections.filter(item=>!item.omitted).slice(0,MAX_REFERENCES);
        const multi=new Set(included.map(item=>item.workspace)).size>1;
        const attached=included.map(item=>multi||item.workspace!==current.workspace_id?{...item.entity,workspace_id:item.workspace}:item.entity);
        const captureAll=()=>{
          const captured:string[]=[],seen=new Set<string>();
          for(const item of included){
            if(seen.has(item.workspace))continue;
            seen.add(item.workspace);
            const shot=item.capture();
            if(shot)captured.push(shot);
          }
          return captured;
        };
        return {attached,captureAll};
      }
      const candidates=remoteSelection?focusedSelection?.entities??[]:referencesNow.current;
      const attached=current.revision===candidates[0]?.revision?candidates.filter(item=>!composerOmitted.has(entityKey(item))):[];
      return {attached,captureAll:()=>{const shot=remoteSelection?focusedSelection?.capture()??null:referenceView();return shot?[shot]:[];}};
    };
    if(busy){
      if(queued||edit)return false;
      // Queue the message without waiting for the active turn. The flush effect sends it when the turn settles.
      const {attached,captureAll}=collectSelected();
      const images=referenceImages.length?referenceImages:attached.length?captureAll():[];
      const image=images[0]??null;
      const folders=submission===undefined?[...new Set([...folderReferences,...mentionedFolders(submitted)])].slice(0,MAX_FOLDERS):[];
      const optimistic:ChatMessage={role:'user',text:submitted,display,...(planning?{planning}:{}),image:images[0],...(images.length>1?{images}:{}),folders};
      updateQueued(list=>[...list,{id:++queuedPromptSeq.current,workspace,chatId:targetChat,submission:submitted,display,origin,requirementEditId,modelWorkspace,message:optimistic,references:attached,image,images,imagesAreReferences:!!referenceImages.length,folders,revision:current.revision,...(planning?{planning}:{})}]);
      clearDraft(targetChat,typed);
      if(chatScope()===workspace){if(!options.references)clearComposerAttachments(folders,foreign,images);setScrollTrigger(n=>n+1);}
      return true;
    }
    const previousId=liveTurn.current?.id;
    const pending:PendingAgentStart={workspace,cancelRequested:false};
    const pendingTab=targetChat&&targetChat!=='new'?targetChat:'new';
    pendingAgentStarts.current.set(workspace,pending);starting(workspace,'starting');notePendingChat(pendingTab);chatEpoch.current++;setError('');setNotice('');
    // Geometry references can span multiple open model tabs in the active project.
    const selectedNow=queued||edit?{attached:[] as AttachedEntity[],captureAll:()=>[] as string[]}:collectSelected();
    const attached=queued
      ?(queued.origin==='requirement'||current.revision===queued.revision?queued.references:[])
      :edit
        ?(edit.references??[]).map(({instance_id,entity_id,workspace_id})=>({revision:current.revision,instance_id,entity_id,...(workspace_id?{workspace_id}:{})}))
        :selectedNow.attached;
    const images=queued
      ?(current.revision===queued.revision||queued.imagesAreReferences?queued.images:[])
      :edit?(edit.images?.length?edit.images:edit.image?[edit.image]:[])
      :referenceImages.length?referenceImages:attached.length?selectedNow.captureAll():[];
    const image=images[0]??null;
    const folders=queued?queued.folders:edit?edit.folders??[]:submission===undefined?[...new Set([...folderReferences,...mentionedFolders(submitted)])].slice(0,MAX_FOLDERS):[];
    const hadConversation=((!targetChat||targetChat===activeChatId?chat:chatMessages[targetChat]||[]).length)>0;
    // Show the outbound message immediately; refreshChat reconciles with the server.
    // Only composer sends carry the attached folders; programmatic prompts start without them.
    if(chatScope()===workspace){
      chatEpoch.current++;
      const optimistic=queued?queued.message:{role:'user',text:submitted,display,...(planning?{planning}:{}),image:images[0],...(images.length>1?{images}:{}),references:edit?.references,folders};
      const base=!targetChat||targetChat===activeChatId?chat:chatMessages[targetChat]||[];
      const next=[...(edit?base.slice(0,edit.index):base),optimistic];
      if(!targetChat||targetChat===activeChatId)setChat(next);
      if(targetChat)setChatMessages(current=>({...current,[targetChat]:next}));
      if(!queued)setScrollTrigger(n=>n+1);
    }
    if(!edit&&!queued)clearDraft(targetChat,typed);
    try{
      hostRef.current?.keepPreview?.(modelWorkspace??current.workspace_id);
      const turn=await invoke<AgentTurn>('agent_start',{workspace,...((modelWorkspace??current.workspace_id)!==workspace?{modelWorkspace:modelWorkspace??current.workspace_id}:{}),prompt:submitted,references:attached,image,...(images.length>1?{images}:{}),folders,...(display?{display}:{}),...(planning?{mode:{kind:'plan'}}:options.compact?{mode:{kind:'compact'}}:{}),...(origin?{origin}:{}),...(requirementEditId?{requirementEditId}:{}),...(targetChat&&targetChat!=='new'?{chatId:targetChat}:{})});
      if(turn.workspace_id!==workspace)throw new Error('Agent reply belongs to another workspace');
      if(!queued&&turn.chat_id)updateQueued(list=>list.map(item=>item.workspace===workspace&&!item.chatId?{...item,chatId:turn.chat_id}:item));
      pending.turn=turn;options.onTurn?.(turn);
      dropPendingStart(pendingTab);
      if(turn.chat_id){if(['succeeded','failed','cancelled'].includes(turn.state))noteSettledChat(turn.chat_id,turn.id);else notePendingChat(turn.chat_id,turn.id);}
      if(chatScope()===workspace&&(!liveTurn.current||liveTurn.current.id===turn.id||liveTurn.current.id===previousId)){if(turn.chat_id&&selectedChat.current?.id&&turn.chat_id!==selectedChat.current.id)showPaneTurn(turn);else showTurn(turn);}
      if(pending.cancelRequested)await cancelAcceptedStart(pending);
      if(chatScope()===workspace){
        if(pending.cancelRequested){
          if(!queued&&!edit)restoreDraft(targetChat,typed);
        }else if(!queued&&!edit&&!options.references){
          clearComposerAttachments(folders,foreign,images);
        }
        await refreshChat(workspace);
      }
      return true;
    }catch(error){
      console.error('agent_start failed',error);
      dropPendingStart(pendingTab);
      if(queued)queueBlocked.current.add(workspace);
      // Busy passes by itself, so the queue tries again instead of waiting for the user.
      if(queued&&(error as {code?:string}).code==='AGENT_BUSY'){
        setTimeout(()=>{if(queueBlocked.current.delete(workspace))void flushQueued(workspace);},QUEUE_RETRY_MS);
        if(chatScope()===workspace)void refreshChat(workspace).catch(()=>{});
        return false;
      }
      if(pending.cancelRequested&&!pending.turn){
        if(chatScope()===workspace){if(!queued&&!edit)restoreDraft(targetChat,typed);void refreshChat(workspace).catch(()=>{});}
        return false;
      }
      if(chatScope()===workspace){
        const failure=error as {code?:string};
        if(failure.code==='LLM_NOT_CONFIGURED'){
          if(savedBackendRef.current==='cadpad_cloud'&&hadConversation){
            cloudSignedOut();
            setCloudReauthMessage(message(error));
          }else{
            setProviderOpen(true);
            setError(message(error));
          }
        }else{
          setError(message(error));
        }
        if(!queued&&!edit)restoreDraft(targetChat,typed);
        void refreshChat(workspace).catch(()=>{});
      }
      return false;
    }
    finally{if(pendingAgentStarts.current.get(workspace)===pending){pendingAgentStarts.current.delete(workspace);starting(workspace);}}
  }
  /** The empty canvas box starts a fresh chat. An open conversation is left as it is. */
  async function startModelFromPrompt(text:string){
    const submitted=text.trim();
    if(!submitted||startModelSend.current||chatBusy)return;
    startModelSend.current=true;
    try{
      setPanel('assistant');
      if(chat.length){
        const opened=await changeChat('new');
        if(!opened)return;
      }
      // Text only: the assistant composer's image, folders, and selection stay put.
      const sent=await sendPrompt(submitted,undefined,undefined,undefined,undefined,{references:[]});
      if(sent)setStartDraft(current=>current.trim()===submitted?'':current);
    }finally{startModelSend.current=false;}
  }
  /** Send the next queued message. Those for a chat with a running or paused plan wait, unless `now` names one. */
  async function flushQueued(workspace:string,now?:number){
    if(queueBlocked.current.has(workspace)||queueFlushing.current.has(workspace))return;
    const next=queuedPromptsRef.current.find(item=>item.workspace===workspace&&(item.id===now||!planHoldsQueue(messagesOf(item.chatId))));
    if(!next)return;
    queueFlushing.current.add(workspace);
    updateQueued(list=>list.filter(item=>item.id!==next.id));
    try{
      const accepted=await sendPrompt(next.submission,next.chatId,undefined,next.modelWorkspace,next);
      if(!accepted)updateQueued(list=>list.some(item=>item.id===next.id)?list:[next,...list]);
    }catch(error){
      updateQueued(list=>list.some(item=>item.id===next.id)?list:[next,...list]);
      if(chatScope()===workspace)setError(message(error));
    }finally{queueFlushing.current.delete(workspace);}
  }
  /** The live view with references highlighted and lettered, bounded for the model's context. */
  function referenceView():string|null{
    for(const [width,height] of [[1024,768],[768,576]]){
      try{const image=viewer.current?.capture({width,height,dimensions:false,trimTransparentMargins:true}).image;if(image&&image.length<=MAX_ATTACHED_IMAGE)return image;}catch{return null;}
    }
    return null;
  }
  function attachImages(files:File[]){
    const room=MAX_ATTACHED_IMAGES-attachedImages.length;
    void Promise.allSettled(files.slice(0,Math.max(0,room)).map(encodeReferenceImage)).then(results=>{
      const encoded=results.flatMap(result=>result.status==='fulfilled'?[result.value]:[]);
      const failed=results.find(result=>result.status==='rejected');
      if(encoded.length)setAttachedImages(current=>addAttachedImages(current,encoded));
      setError(files.length>room?`Attach up to ${MAX_ATTACHED_IMAGES} images per message.`:failed?message(failed.reason):'');
    });
  }
  function imageDrag(event:React.DragEvent,phase:'enter'|'over'|'leave'|'drop'){
    const types=[...event.dataTransfer.types];
    if(types.includes(FOLDER_DRAG_TYPE)){
      event.preventDefault();
      if(phase==='over')event.dataTransfer.dropEffect='copy';
      else if(phase==='drop'){const path=event.dataTransfer.getData(FOLDER_DRAG_TYPE);if(path)referenceFolder(path);}
      return;
    }
    if(!types.includes('Files'))return;
    event.preventDefault();
    if(phase==='over'){event.dataTransfer.dropEffect='copy';return;}
    if(phase==='enter'){setImageDropDepth(depth=>depth+1);return;}
    if(phase==='leave'){setImageDropDepth(depth=>Math.max(0,depth-1));return;}
    setImageDropDepth(0);
    const files=[...event.dataTransfer.files].filter(item=>item.type.startsWith('image/'));
    if(!files.length){setError('Drop an image file to attach it to your next message.');return;}
    setPanel('assistant');attachImages(files);
  }
  const activeChatReferenceOffset=(activeChatId==='new'?[]:chat).reduce((sum,entry)=>sum+(entry.references?.length??0),0)
    +queuedPrompts.filter(item=>item.workspace===chatScope()&&(item.chatId===activeChatId||(!item.chatId&&activeChatId==='new'))).reduce((sum,item)=>sum+item.references.length,0);
  useEffect(()=>{
    if(host?.chrome||!host)hostRef.current?.onReferenceOffset?.(activeChatReferenceOffset);
  },[activeChatReferenceOffset,host?.chrome]);
  function referenceChips():(ChatReference&{entity:Entity;workspace:string;omitted:boolean;modelLabel?:string;toggleOmitted:()=>void})[]{
    let next=host?.chrome?activeChatReferenceOffset:(host?.referenceOffset??activeChatReferenceOffset);
    const multiModel=new Set(composerSelections.map(item=>item.workspace)).size>1;
    return composerSelections.map(item=>{
      const part=item.parts.find(candidate=>candidate.instance_id===item.entity.instance_id);
      const kind=item.entity.entity_id.split(':')[0],features=Object.entries(part?.features||{}).filter(([,ids])=>ids.includes(item.entity.entity_id)).map(([name])=>name);
      const letter=item.omitted?'':referenceLetter(next++);
      return {entity:item.entity,workspace:item.workspace,omitted:item.omitted,modelLabel:multiModel?item.modelLabel:undefined,toggleOmitted:item.toggleOmitted,letter,instance_id:item.entity.instance_id,entity_id:item.entity.entity_id,part:part?.name||item.entity.instance_id,label:features.length?features.join(', '):kind==='part'?'Object':humanLabel(kind),file:part?.source?.file,line:part?.source?.line};
    });
  }
  function toggleOmitted(entity:Entity){setOmitted(current=>{const next=new Set(current),key=entityKey(entity);next.has(key)?next.delete(key):next.add(key);return next;});}
  async function stopAgent(){
    const workspace=activeWorkspace.current;if(!workspace)return;
    const pending=pendingAgentStarts.current.get(workspace);
    if(pending){pending.cancelRequested=true;starting(workspace,'cancelling');if(pending.turn){try{await cancelAcceptedStart(pending);}catch(error){if(activeWorkspace.current===workspace)setError(message(error));}}return;}
    const planChat=selectedChat.current?.id,plan=chatPlan(planChat);
    if(planChat&&plan?.state==='running'){
      const live=liveTurn.current;
      if(live?.chat_id===planChat&&live.state==='running')showTurn({...live,state:'cancelling',activity:'Stopping…'});
      await planAction(planChat,plan,'stop');
      return;
    }
    const previous=liveTurn.current;if(!previous||previous.workspace_id!==workspace||!['running','cancelling'].includes(previous.state))return;
    showTurn({...previous,state:'cancelling',activity:'Stopping…'});
    try{const turn=await invoke<AgentTurn>('agent_stop',{turnId:previous.id});if(activeWorkspace.current===workspace&&liveTurn.current?.id===previous.id){showTurn(turn);if(['succeeded','failed','cancelled'].includes(turn.state))await refreshChat(workspace);}}
    catch(error){if(activeWorkspace.current===workspace&&liveTurn.current?.id===previous.id&&liveTurn.current.state==='cancelling'){const restored={...liveTurn.current,state:previous.state,activity:previous.activity};liveTurn.current=restored;setAgentTurn(restored);setError(message(error));}}
  }
  /** Stop the reply in one chat. Stopping from another split pane must not stop the selected chat. */
  async function stopChat(chatId:string){
    const workspace=chatScope(),turn=paneTurnsRef.current[chatId];
    if(!workspace||chatId===(selectedChat.current?.id??'new'))return stopAgent();
    const plan=chatPlan(chatId),live=!!turn&&['running','cancelling'].includes(turn.state);
    if(live)showPaneTurn({...turn,state:'cancelling',activity:'Stopping…'});
    if(plan?.state==='running'){await planAction(chatId,plan,'stop');return;}
    if(!live)return;
    try{
      const stopped=await invoke<AgentTurn>('agent_stop',{turnId:turn.id});
      if(chatScope()!==workspace)return;
      showPaneTurn(stopped);
      if(['succeeded','failed','cancelled'].includes(stopped.state))await loadPane(workspace,chatId);
    }catch(error){
      if(chatScope()!==workspace)return;
      const shown=paneTurnsRef.current[chatId];
      if(shown?.id===turn.id&&shown.state==='cancelling')storePaneTurns({...paneTurnsRef.current,[chatId]:{...shown,state:turn.state,activity:turn.activity}});
      setError(message(error));
    }
  }
  async function saveProvider(composerModel?:string){
    const fromComposer=composerModel!==undefined;
    const backend=fromComposer?savedBackend:agentBackend;
    if(!backend||agentConfigPending.current)return;
    agentConfigPending.current=true;
    setSavingProvider(true);setError('');
    try{
      const settings=await invoke<AgentSettings>('configure_agent',{backend,model:composerModel??modelId,apiKey:fromComposer?null:apiKey||null});
      setProviderSettings(settings);setAgentBackend(settings.backend||settings.provider);setModelId(settings.model||'');setApiKey('');
      window.dispatchEvent(new CustomEvent<AgentSettings>('cadpad-agent-settings-changed',{detail:settings}));
      queueBlocked.current.clear();
      if(fromComposer)return;
      setProviderOpen(!settings.configured);
      setNotice(settings.configured?'Agent settings saved. Send your request to start modeling.':backend==='cadpad_cloud'?'Sign in to Cadpad Cloud to start modeling.':settings.credential_storage==='local_cli'?'CLI selected. Sign in with that CLI if Cadpad still shows it as unavailable.':'Model saved. Add your API key to start modeling.');
    }
    catch(e){setError(message(e));}finally{agentConfigPending.current=false;setSavingProvider(false);}
  }
  async function saveAgentTurnTimeout(minutes:number){
    setError('');
    try{
      await invoke('set_agent_turn_timeout',{minutes});
      window.dispatchEvent(new CustomEvent<number>('cadpad-agent-turn-timeout-changed',{detail:minutes}));
      return true;
    }catch(error){
      setError(message(error));
      return false;
    }
  }
  async function saveAgentMaxReplyTokens(tokens:number){
    setError('');
    try{
      await invoke('set_agent_max_reply_tokens',{tokens});
      setProviderSettings(settings=>settings?{...settings,max_reply_tokens:tokens}:settings);
      return true;
    }catch(error){
      setError(message(error));
      return false;
    }
  }
  async function signInCloud(){
    setSigningInCloud(true);setError('');
    try{
      const result=await invoke<{configured?:boolean}>('cloud_sign_in');
      const settings=await invoke<CloudSettings>('cloud_settings');
      setCloudSettings(settings);
      if(result.configured||settings.configured)setCloudReauthMessage('');
      window.dispatchEvent(new CustomEvent('cadpad-cloud-auth'));
      setNotice(result.configured||settings.configured?'Signed in to Cadpad Cloud.':'Browser sign-in finished without a key.');
    }
    catch(e){setError(message(e));}finally{setSigningInCloud(false);}
  }
  async function saveAgentArtifact(artifact:{handle:string;format:string;revision:string}){
    const current=currentProject.current;
    if(current)await saveExport({workspace:current.workspace_id,...artifact});
  }
  function receiveMotion(snapshot:MotionSnapshot){
    const project=currentProject.current,old=currentMotion.current;
    if(!project||activeWorkspace.current!==snapshot.workspace_id||project.workspace_id!==snapshot.workspace_id||project.revision!==snapshot.revision)return;
    if(old?.workspace_id===snapshot.workspace_id&&old.revision===snapshot.revision&&old.pose_version>snapshot.pose_version)return;
    currentMotion.current=snapshot;viewer.current?.setMotion(snapshot);setMotion(snapshot);
  }
  async function refreshMotion(){const current=currentProject.current;if(current)receiveMotion(await invoke<MotionSnapshot>('motion',{workspace:current.workspace_id,revision:current.revision}));}
  function adopt(next:Project) { if(!sessionAlive.current)return; if(!next||typeof next.workspace_id!=='string'||typeof next.revision!=='string'||!Array.isArray(next.model?.parts)||!Array.isArray(next.activity)||!next.parameters||typeof next.parameters!=='object')throw new Error('The workspace reply is invalid. Open another project or rebuild this workspace; existing projects are unchanged.'); if(hostRef.current&&next.workspace_id!==hostRef.current.workspaceId)return; const switching=currentProject.current?.workspace_id!==next.workspace_id;const rebuilding=currentProject.current?.revision!==next.revision;activeWorkspace.current=next.workspace_id;currentProject.current=next;setProject(next);hostRef.current?.onProject(next);if(switching||rebuilding){currentMotion.current=null;if(rebuilding)setError('');}receiveMotion(next.motion);if(switching)assignJob(next.workspace_id,next.activity.find(job=>['queued','running'].includes(job.state))||next.activity.at(-1)||null); }
  useEffect(()=>{invoke<{workspace_id:string;name:string;running:number;model_parent?:string}[]>('workspaces').then(setWorkspaces).catch(e=>setError(message(e)));},[project?.workspace_id,project?.name,job?.state]);
  useEffect(()=>{
    if(project)updateThumbnailRevision(project.workspace_id,project.revision);
  },[project?.workspace_id,project?.revision]);
  async function switchWorkspace(workspace:string){
    if(hostRef.current){hostRef.current.onOpenWorkspace(workspace);return;}
    // Invalidate callbacks from the previous tab before awaiting IPC.
    activeWorkspace.current=workspace;assignJob(workspace,null);setSelection(null);setExternal(null);setError('');
    try{
      const next=await invoke<Project>('switch_project',{workspace});
      if(activeWorkspace.current!==workspace)return;
      adopt(next);const active=next.activity.find(job=>['queued','running'].includes(job.state))||next.activity.at(-1)||null;assignJob(next.workspace_id,active);
    }catch(e){if(activeWorkspace.current===workspace)setError(message(e));}
  }

  useEffect(()=>{
    const channel=new Channel<{workspace_id:string;kind:string;job?:Job;tool?:string}>();
    channel.onmessage=event=>{
      const current=currentProject.current;
      const focusWs=hostRef.current?.chrome?hostRef.current.focusWorkspace:'';
      const focusedOther=!!focusWs&&focusWs!==current?.workspace_id;
      if(focusWs&&event.workspace_id===focusWs&&focusedOther){
        if(event.job){setFocusJob({workspace:focusWs,job:event.job});assignJob(focusWs,event.job);}
        if(event.kind==='refresh'||event.job&&!['queued','running'].includes(event.job.state)){
          invoke<Project>('project',{workspace:focusWs}).then(next=>{if(hostRef.current?.focusWorkspace===focusWs)setFocusProject(next);}).catch(()=>{});
        }
      }
      if(!current || event.workspace_id!==current.workspace_id&&event.kind!=='refresh')return;
      if(event.job&&!focusedOther)assignJob(event.workspace_id,event.job);
      if(event.kind==='tool_started')setAgentActivity('Agent is working…');
      if(event.kind==='tool_succeeded'||event.kind==='tool_failed'||event.kind==='refresh')setAgentActivity('');
      if(event.kind==='refresh'||event.kind==='requirements_changed'||event.job&&!['queued','running'].includes(event.job.state)){
        invoke<Project>('project',{workspace:current.workspace_id}).then(next=>{if(activeWorkspace.current===next.workspace_id)adopt(next);}).catch(e=>setError(message(e)));
      }
    };
    return connectNativeStream('connect_activity',channel,e=>setError(message(e)));
  },[]);
  useEffect(()=>{
    const channel=messageChannel<{id:string;workspace_id:string;revision:string;command:string;/** Set when the window asks, rather than the assistant. */answer?:(reply:{error?:{message:string}})=>void;arguments:Parameters<CadViewport['capture']>[0]&{visible:boolean;scope:Scope;motion?:MotionSnapshot;entry?:string;builder?:string;items?:ExportSeedItem[];format?:ExportFormat;marks?:{label:string;entities:Entity[]}[];view?:ViewDirection|null;plan?:MotionPlan}}>(!!hostRef.current);
    const token=hostRef.current?hostRef.current.connectView(channel):invoke<string>('connect_view',{channel});
    /** Showing something is only useful where the user sees it: bring the tab to the front and let it draw. */
    const bringForward=async(workspace:string,revision:string)=>{
      const hidden=!!hostRef.current&&!hostRef.current.visible,until=Date.now()+5000;
      if(hidden)hostRef.current!.show?.();
      while(Date.now()<until){
        const now=currentProject.current;
        if(now&&(now.workspace_id!==workspace||now.revision!==revision))return;
        if(now&&(!hostRef.current||hostRef.current.visible)&&!graphicsLostRef.current&&viewer.current?.hasScene(workspace,revision))break;
        await new Promise(resolve=>setTimeout(resolve,50));
      }
      // The canvas takes its new size before the camera is framed.
      if(hidden)await new Promise(resolve=>setTimeout(resolve,50));
    };
    channel.onmessage=async request=>{
      let reply: {data?:unknown;error?:{code:string;message:string}};
      if(request.command==='point_out'||request.command==='show_motion')await bringForward(request.workspace_id,request.revision);
      const current=currentProject.current;
      try{
        if(request.command==='open_model'){
          const entry=request.arguments?.entry??'';
          const builder=request.arguments?.builder??'';
          if(!entry||!builder)throw {code:'INVALID_REQUEST',message:'A model path and builder are required'};
          const projectId=hostRef.current?.projectWorkspace||current?.workspace_id;
          if(!current||request.workspace_id!==current.workspace_id&&request.workspace_id!==projectId)throw {code:'APP_UNAVAILABLE',message:'Open the project in Cadpad to show that model'};
          await openModelRef.current(entry,builder);
          reply={data:{workspace_id:request.workspace_id,entry,builder}};
        }else if(request.command==='open_export_dialog'){
          const projectId=hostRef.current?.projectWorkspace||current?.workspace_id;
          if((hostRef.current&&!hostRef.current.chrome)||!current||(request.workspace_id!==current.workspace_id&&request.workspace_id!==projectId))throw {code:'APP_UNAVAILABLE',message:'Open the project in Cadpad to open Export'};
          if(exporting.current)throw {code:'BUSY',message:'An export is already in progress. Wait for it to finish or cancel it first.'};
          const items=request.arguments?.items??[];
          if(!Array.isArray(items)||!items.length)throw {code:'INVALID_REQUEST',message:'Select at least one model to export'};
          const resolvedFormat=request.arguments?.format??defaultExportFormat(items[0]?.entry??exportCurrentModel()?.entry);
          setExportFailure('');
          setExportPreset(resolvedFormat);
          setExportSeed({token:++exportSeedToken.current,items,format:resolvedFormat});
          setExportOpen(true);
          reply={data:{workspace_id:request.workspace_id,format:resolvedFormat,items:items.map(item=>({entry:item.entry,builder:item.builder,...(item.parts?.length?{parts:item.parts}:{})}))}};
        }else if(!current || activeWorkspace.current!==request.workspace_id || current.workspace_id!==request.workspace_id)throw {code:'APP_UNAVAILABLE',message:'Open the requested workspace in Cadpad to capture or change its viewport'};
        else if(current.revision!==request.revision)throw {code:'STALE_ENTITY',message:'The requested revision is not displayed'};
        else if(request.command==='capture'){
          const background=!!hostRef.current&&!hostRef.current.visible;
          if(graphicsLostRef.current&&!background)throw {code:'VIEW_NOT_READY',message:'Graphics context is restoring. Retry after graphics recovery.'};
          // A background tab may have dropped its mesh under the resident budget.
          const readyForCapture=!graphicsLostRef.current&&viewStatusRef.current?.workspace===request.workspace_id&&viewStatusRef.current?.revision===request.revision&&viewStatusRef.current?.phase==='ready';
          if(readyForCapture&&viewer.current&&!viewer.current.hasScene(request.workspace_id,request.revision)){
            const browseGenerated=!hostRef.current?.modelEntry&&!!current.model_entry;
            const model=current.display_error||browseGenerated?{parts:[]}:current.model;
            const incoming=meshBytes(model);
            await viewer.current.load(model,current.revision,handle=>invoke<ArrayBuffer>('artifact',{
              workspace:current.workspace_id,revision:current.revision,handle,
            }),current.workspace_id);
            noteMeshBytes(viewer.current,viewer.current.hasScene(current.workspace_id,current.revision)?incoming:0);
          }
          const drawn=viewer.current?.hasScene(request.workspace_id,request.revision);
          // Background tabs do not draw new revisions until they are shown.
          if(!drawn&&background)reply={data:await hostRef.current!.captureOffscreen(request)};
          else{
            if(!drawn)throw {code:'VIEW_NOT_READY',message:'The requested scene has no displayed geometry yet. Build or restore its display, then retry.'};
            if(request.arguments?.motion)receiveMotion(request.arguments.motion);
            reply={data:viewer.current!.capture(request.arguments)};
          }
        }
        else if(request.command==='dimensions'){
          viewer.current?.setDimensions(request.arguments!.visible,request.arguments!.scope);setDimensions(request.arguments!.visible);setScope(request.arguments!.scope);
          reply={data:{visible:request.arguments!.visible,scope:request.arguments!.scope,revision:current.revision,workspace_id:current.workspace_id}};
        }else if(request.command==='point_out'){
          if(hostRef.current&&!hostRef.current.visible)throw {code:'APP_UNAVAILABLE',message:'The user cannot see this model now. Call open_model with this workspace_id and the model path, then retry.'};
          if(graphicsLostRef.current||!viewer.current?.hasScene(request.workspace_id,request.revision))throw {code:'VIEW_NOT_READY',message:'The requested scene has no displayed geometry yet. Build or restore its display, then retry.'};
          if(reviewRef.current){reviewRequest.current++;viewer.current.setReview(null);updateReview(null);}
          const marks=(request.arguments?.marks??[]).map((mark,index)=>({...mark,color:calloutColor(index+1)}));
          closeMotion();
          const missing=viewer.current.setCallouts(marks,{frame:true,view:request.arguments?.view});
          const shown=marks.filter(mark=>!missing.includes(mark.label));
          updatePointed(shown.length?{revision:current.revision,marks:shown}:null);
          reply={data:{workspace_id:current.workspace_id,revision:current.revision,missing}};
        }else if(request.command==='show_motion'){
          if(hostRef.current&&!hostRef.current.visible)throw {code:'APP_UNAVAILABLE',message:'The user cannot see this model now. Call open_model with this workspace_id and the model path, then retry.'};
          if(graphicsLostRef.current||!viewer.current?.hasScene(request.workspace_id,request.revision))throw {code:'VIEW_NOT_READY',message:'The requested scene has no displayed geometry yet. Build or restore its display, then retry.'};
          const plan=request.arguments?.plan;
          if(!plan)throw {code:'INVALID_REQUEST',message:'A planned movement is required'};
          motionRequest.current++;
          // The user did not ask for this animation at this moment, so respect a reduced-motion setting.
          playMotion(plan,!!request.answer||!window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
          // The assistant's movement is saved by now, so the menu can offer it.
          setMotionListAge(age=>age+1);
          reply={data:{workspace_id:current.workspace_id,revision:current.revision}};
        }else if(request.command==='redraw'){
          if(graphicsLostRef.current)throw {code:'VIEW_NOT_READY',message:'Graphics context is restoring. Retry after graphics recovery.'};
          if(!viewer.current?.hasScene(request.workspace_id,request.revision))throw {code:'VIEW_NOT_READY',message:'The requested scene has no displayed geometry yet. Build or restore its display, then retry.'};
          // A canvas redraw also refreshes external edits, so a changed source or STL file is reloaded by the normal review path.
          externalCheck.current();viewer.current.redraw();flashCanvas();
          reply={data:{workspace_id:current.workspace_id,revision:current.revision}};
        }else throw {code:'UNSUPPORTED_OPERATION',message:'Unknown viewport request'};
      }catch(error){const failure=error as {code?:string;message?:string};reply={error:{code:failure.code||'APP_UNAVAILABLE',message:failure.message||String(error)}};}
      if(request.answer){request.answer(reply);return;}
      const viewerToken=await token.catch(()=>null);
      if(viewerToken)invoke('complete_view',{token:viewerToken,requestId:request.id,reply}).catch(()=>{});
    };
    token.catch(e=>setError(message(e)));
    return()=>{channel.onmessage=()=>{};if('id' in channel)void token.then(()=>invoke('disconnect_stream',{subscriptionId:channel.id})).catch(()=>{});};
  },[]);
  useEffect(()=>{
    const channel=new Channel<MotionSnapshot&{kind?:string}>();
    channel.onmessage=snapshot=>{if(snapshot.kind==='refresh'){void refreshMotion().catch(e=>setError(message(e)));return;}receiveMotion(snapshot);};
    return connectNativeStream('connect_motion',channel,e=>setError(message(e)));
  },[]);
  useEffect(()=>{
    if(!settingsOpen||!providerOpen)return;
    let active=true;const refresh=()=>invoke<McpSettings>('mcp_settings').then(result=>{if(active)setMcpSettings(result);}).catch(e=>{if(active)setError(message(e));});
    void refresh();const timer=setInterval(refresh,2000);return()=>{active=false;clearInterval(timer);};
  },[settingsOpen,providerOpen]);
  useEffect(()=>{
    if(!host?.chrome){setFocusProject(null);return;}
    const target=host.focusWorkspace;
    if(!target)return;
    let cancelled=false;
    invoke<Project>('project',{workspace:target}).then(next=>{
      if(cancelled||hostRef.current?.focusWorkspace!==target)return;
      if(target===host.workspaceId)setFocusProject(null);else setFocusProject(next);
      const current=liveJob.current;
      if(liveJobWorkspace.current===target&&current&&['queued','running'].includes(current.state))return;
      const activity=[...next.activity].reverse();
      const active=activity.find(job=>['queued','running'].includes(job.state))||activity[0]||null;
      assignJob(target,active);
    }).catch(error=>{if(!cancelled&&hostRef.current?.chrome)setError(message(error));});
    return()=>{cancelled=true;};
  },[host?.chrome,host?.focusWorkspace,host?.workspaceId]);
  useEffect(()=>{setStartDraft('');},[project?.workspace_id]);
  const chatWorkspace=host?.chrome?(host.projectWorkspace||host.focusWorkspace):project?.workspace_id;
  useEffect(()=>{
    if(!chatWorkspace)return;
    pruneChatHosts(new Set());
    resetChatAttention();
    setChat([]);setChatList([]);setActiveChatId(null);setChatMessages({});storePaneTurns({});setAgentActivity('');setAttachedImages([]);setFolderReferences([]);setImageDropDepth(0);showTurn(null);
    refreshChat(chatWorkspace).catch(e=>setError(message(e)));
  },[chatWorkspace]);
  useEffect(()=>{
    if(!chatWorkspace)return;
    const open=new Set(chatTabIds(chatList,activeChatId));
    pruneChatHosts(open);
    pruneChatDrafts(chatWorkspace,open);
  },[chatWorkspace,chatList,activeChatId]);
  const visibleChatKey=JSON.stringify(visibleChatIds);
  useEffect(()=>{
    if(!chatWorkspace)return;
    // Retain message bodies only for the selected chat and visible split panes.
    const visible=new Set(visibleChatIds);
    if(activeChatId)visible.add(activeChatId);
    setChatMessages(current=>{
      const next=Object.fromEntries(Object.entries(current).filter(([id])=>visible.has(id)));
      return Object.keys(next).length===Object.keys(current).length?current:next;
    });
    const turns=Object.entries(paneTurnsRef.current),shown=turns.filter(([id])=>visible.has(id));
    if(shown.length!==turns.length)storePaneTurns(Object.fromEntries(shown));
    for(const id of visible){
      if(!id||id==='new'||id===activeChatId||chatMessagesRef.current[id])continue;
      void loadPane(chatWorkspace,id).catch(()=>{});
    }
  },[chatWorkspace,visibleChatKey,activeChatId]);
  const selectedPlanState=currentPlan(chat)?.state;
  useEffect(()=>{
    if(!chatWorkspace||queueBlocked.current.has(chatWorkspace))return;
    if(agentSending||chatBusy||savingProvider)return;
    if(agentTurn?.workspace_id===chatWorkspace&&['running','cancelling'].includes(agentTurn.state))return;
    void flushQueued(chatWorkspace);
  },[chatWorkspace,agentSending,chatBusy,savingProvider,agentTurn?.id,agentTurn?.state,agentTurn?.workspace_id,queuedPrompts.length,selectedPlanState]);
  useEffect(()=>{
    const update=(event:Event)=>setProviderSettings((event as CustomEvent<AgentSettings>).detail);
    const updateTimeout=(event:Event)=>{
      const minutes=(event as CustomEvent<number>).detail;
      setProviderSettings(settings=>settings?{...settings,turn_timeout_minutes:minutes}:settings);
    };
    window.addEventListener('cadpad-agent-settings-changed',update);
    window.addEventListener('cadpad-agent-turn-timeout-changed',updateTimeout);
    return()=>{
      window.removeEventListener('cadpad-agent-settings-changed',update);
      window.removeEventListener('cadpad-agent-turn-timeout-changed',updateTimeout);
    };
  },[]);
  useEffect(()=>{
    if(!providerOpen&&(!assistantVisible||providerSettings))return;
    let active=true;
    invoke<AgentSettings>('agent_settings').then(settings=>{
      if(!active||agentConfigPending.current)return;
      setProviderSettings(settings);setAgentBackend(settings.backend||settings.provider||'claude_cli');setModelId(settings.model||'');
    }).catch(e=>{if(active&&providerOpen)setError(message(e));});
    return()=>{active=false;};
  },[providerOpen,assistantVisible]);
  const imageToolShown=!!host?.chrome&&host.visibleTools.includes('image');
  useEffect(()=>{if(!host||imageToolShown)invoke<CloudSettings>('cloud_settings').then(setCloudSettings).catch(()=>{});},[imageToolShown]);
  const ownsRail=!host||host.chrome;
  function refreshCloudAccount(){
    invoke<CloudAccount>('cloud_account').then(setCloudAccount).catch(e=>{
      if((e as {code?:string})?.code==='LLM_NOT_CONFIGURED')cloudSignedOut();
    });
  }
  function refreshCloudDevices(){
    setCloudDevicesLoading(true);
    invoke<CloudDevicesResponse|CloudDevice[]>('cloud_devices').then(payload=>{
      setCloudDevices(Array.isArray(payload)?{devices:payload}:payload);
    }).catch(e=>{
      if((e as {code?:string})?.code==='LLM_NOT_CONFIGURED')cloudSignedOut();
    }).finally(()=>setCloudDevicesLoading(false));
  }
  function refreshCloudHistory(){
    setCloudHistoryLoading(true);setCloudHistoryError(undefined);
    return invoke<CloudHistoryItem[]>('cloud_history').then(items=>{
      setCloudHistory(Array.isArray(items)?items.filter(item=>!item.status||item.status==='succeeded'):[]);
    }).catch(e=>{
      const code=e&&typeof e==='object'&&'code' in e?e.code:undefined;
      if(code==='LLM_NOT_CONFIGURED')cloudSignedOut();
      else setCloudHistoryError(message(e));
      setCloudHistory([]);
    }).finally(()=>setCloudHistoryLoading(false));
  }
  useEffect(()=>{
    if(cloudSettings?.configured&&(ownsRail||providerOpen))refreshCloudAccount();
    else if(!cloudSettings?.configured)setCloudAccount(null);
  },[cloudSettings?.configured,ownsRail,providerOpen]);
  useEffect(()=>{
    if(cloudSettings?.configured&&providerOpen)refreshCloudDevices();
    else if(!cloudSettings?.configured){setCloudDevices(null);setCloudDevicesLoading(false);}
  },[cloudSettings?.configured,providerOpen]);
  useEffect(()=>{
    if(cloudSettings?.configured&&(ownsRail||imageToolShown))void refreshCloudHistory();
    else if(!cloudSettings?.configured){setCloudHistory([]);setCloudHistoryError(undefined);}
  },[cloudSettings?.configured,ownsRail,imageToolShown]);
  // Sign-in state changes in any canvas session (each has its own Settings dialog).
  useEffect(()=>{
    const reload=()=>invoke<CloudSettings>('cloud_settings').then(settings=>{
      setCloudSettings(settings);
      if(settings.configured)setCloudReauthMessage('');
      setProviderSettings(current=>(current?.backend||current?.provider)==='cadpad_cloud'&&current
        ?{...current,configured:settings.configured}:current);
    }).catch(()=>{});
    window.addEventListener('cadpad-cloud-auth',reload);
    return()=>window.removeEventListener('cadpad-cloud-auth',reload);
  },[]);
  /** The backend cleared a rejected key; reflect the signed-out state in every canvas and Settings. */
  function cloudSignedOut(){
    setCloudSettings(current=>current?{...current,configured:false}:current);
    setCloudAccount(null);
    setCloudDevices(null);setCloudDevicesLoading(false);
    setCloudHistory([]);setCloudHistoryError(undefined);setCloudHistoryLoading(false);
    setProviderSettings(current=>(current?.backend||current?.provider)==='cadpad_cloud'&&current?{...current,configured:false}:current);
    window.dispatchEvent(new CustomEvent('cadpad-cloud-auth'));
  }
  async function revokeCloudDevice(device:CloudDevice){
    if(revokingDeviceId)return;
    setRevokingDeviceId(device.id);setError('');
    try{
      await invoke('cloud_revoke_device',{id:device.id});
      if(device.current){
        await invoke('forget_cloud_key').catch(()=>{});
        cloudSignedOut();
      }else{
        refreshCloudDevices();
      }
    }catch(e){
      if((e as {code?:string})?.code==='LLM_NOT_CONFIGURED')cloudSignedOut();
      else setError(message(e));
    }finally{
      setRevokingDeviceId(null);
    }
  }
  async function signOutCloud(){
    try{await invoke('forget_cloud_key');cloudSignedOut();}
    catch(e){setError(message(e));}
  }
  const imageRequest=useRef<()=>void>(()=>{});imageRequest.current=()=>void pickImageForCad(true);
  useEffect(()=>{
    if(!host?.chrome)return;
    const listener=()=>imageRequest.current();
    window.addEventListener('cadpad-image-to-model',listener);
    return()=>window.removeEventListener('cadpad-image-to-model',listener);
  },[host?.chrome]);
  useEffect(()=>{
    if(!providerOpen)return;
    let active=true;
    invoke<CloudSettings>('cloud_settings').then(settings=>{
      if(!active)return;
      setCloudSettings(settings);
    }).catch(e=>{if(active)setError(message(e));});
    return()=>{active=false;};
  },[providerOpen]);
  useEffect(()=>{
    if(!catalogBackend)return;
    let active=true;
    const store=(models:ModelChoice[])=>{if(active)setAgentCatalog({backend:catalogBackend,models});};
    invoke<ModelChoice[]>('agent_models',{backend:catalogBackend}).then(models=>store(Array.isArray(models)?models:[])).catch(()=>store([]));
    return()=>{active=false;};
  },[catalogBackend]);
  useEffect(()=>{
    const channel=new Channel<{kind:string;workspace_id:string;turn_id:string;delta?:string;turn?:AgentTurn;chat_id?:string;plan?:Plan}>();
    channel.onmessage=event=>{
      const workspace=activeWorkspace.current;if(!workspace)return;
      const otherPanes=()=>visibleChatIdsRef.current.filter(id=>id!=='new'&&id!==selectedChat.current?.id);
      if(event.kind==='refresh'){
        refreshChat(workspace).catch(e=>setError(message(e)));
        for(const id of otherPanes())void loadPane(workspace,id).catch(()=>{});
        return;
      }
      if(event.workspace_id!==workspace)return;
      if(event.kind==='plan'){
        const chatId=event.chat_id,plan=event.plan;if(!chatId||!plan)return;
        // A new plan opens as a document, once; later versions only change it.
        if(plan.state==='draft'&&plan.version===1&&selectedChat.current?.id===chatId&&!planVersions(messagesOf(chatId),plan.id).length)hostRef.current?.openPlan(chatId,plan.id,planTitle(plan));
        showPlan(chatId,plan);
        if(selectedChat.current?.id===chatId)refreshChat(workspace).catch(e=>setError(message(e)));
        else if(otherPanes().includes(chatId))void loadPane(workspace,chatId).catch(()=>{});
        return;
      }
      if(event.turn?.chat_id&&event.kind==='turn_started')notePendingChat(event.turn.chat_id,event.turn.id||event.turn_id);
      if(event.turn?.chat_id&&event.kind==='turn_finished')noteSettledChat(event.turn.chat_id,event.turn.id||event.turn_id);
      // Text arrives without its turn, so the turn it extends says which chat it is for.
      const paneTurn=Object.values(paneTurnsRef.current).find(turn=>turn.id===event.turn_id);
      const eventChat=event.turn?.chat_id??paneTurn?.chat_id;
      if(eventChat&&selectedChat.current?.id&&eventChat!==selectedChat.current.id){
        if(event.turn)showPaneTurn(event.turn);
        else if(event.kind==='text_delta'&&paneTurn&&['running','cancelling'].includes(paneTurn.state))showPaneTurn(withText(paneTurn,event.delta||''));
        if((event.kind==='turn_started'||event.kind==='turn_finished')&&otherPanes().includes(eventChat))void loadPane(workspace,eventChat).catch(()=>{});
      }else if(event.kind==='text_delta'||event.kind==='thinking_delta'){
        // Deltas extend the last step of their kind; a new step always arrives as a full turn.
        const current=liveTurn.current,delta=event.delta||'';
        if(current?.id===event.turn_id&&['running','cancelling'].includes(current.state)){
          if(event.kind==='text_delta')showTurn(withText(current,delta));
          else{
            const steps=[...(current.steps||[])],last=steps[steps.length-1];
            if(last?.kind==='thinking')steps[steps.length-1]={...last,text:last.text+delta};
            showTurn({...current,steps});
          }
        }
      }else if(event.turn){if(liveTurn.current&&liveTurn.current.id!==event.turn.id&&event.kind!=='turn_started')return;showTurn(event.turn);}
      if(event.kind==='turn_started'||event.kind==='turn_finished')refreshChat(workspace).catch(e=>setError(message(e)));
      if(event.kind==='turn_finished')void invoke<Project>('project',{workspace}).then(next=>{if(activeWorkspace.current===workspace)adopt(next);}).catch(error=>setError(message(error)));
      if(event.kind==='turn_finished'&&event.turn?.error?.code==='LLM_NOT_CONFIGURED'){
        if(savedBackendRef.current==='cadpad_cloud'){
          cloudSignedOut();
          setCloudReauthMessage(event.turn.error.message||'Your Cadpad Cloud session expired. Sign in again.');
        }else{
          setProviderOpen(true);
        }
      }
    };
    return connectNativeStream('connect_agent',channel,e=>setError(message(e)));
  },[]);
  useEffect(()=>{
    const turn=agentTurn,workspace=project?.workspace_id;
    if(!turn||turn.workspace_id!==workspace||!['running','cancelling'].includes(turn.state))return;
    let active=true,pending=false;
    const check=async()=>{
      if(pending)return;pending=true;
      try{
        const latest=await invoke<AgentTurn>('agent_turn',{turnId:turn.id});
        if(!active||activeWorkspace.current!==workspace||liveTurn.current?.id!==turn.id||latest.id!==turn.id||latest.workspace_id!==workspace)return;
        const committed=await invoke<Project>('project',{workspace});
        if(!active||activeWorkspace.current!==workspace)return;
        if(currentProject.current?.revision!==committed.revision||currentProject.current?.dirty!==committed.dirty)adopt(committed);
        // Streaming events own live text. Polling reconciles model and terminal state.
        if(['succeeded','failed','cancelled'].includes(latest.state)){
          if(latest.chat_id)noteSettledChat(latest.chat_id,latest.id);
          showTurn(latest);await refreshChat(workspace);
        }
      }catch{/* Retry transient status failures without interrupting streamed text. */}
      finally{pending=false;}
    };
    const timer=setInterval(()=>void check(),2000);
    return()=>{active=false;clearInterval(timer);};
  },[project?.workspace_id,agentTurn?.id,agentTurn?.state]);
  // A new mesh written during the turn is the file the canvas should show.
  // The open tab follows a rename, so that snapshot is not the replacement.
  useEffect(()=>{
    if(!host?.chrome)return;
    const workspace=host.projectWorkspace||project?.workspace_id;
    const turn=agentTurn;
    if(!workspace||!turn||turn.workspace_id!==workspace||!['running','cancelling'].includes(turn.state))return;
    const focus=host.focusModelEntry;
    const focusKey=focus?modelFileKey(focus.entry,focus.builder):'';
    const created=meshWatch.current?.id!==turn.id;
    if(created||!meshWatch.current){
      meshWatch.current={
        id:turn.id,
        before:loadSourceIndex(undefined,workspace,currentProject.current?.revision).then(index=>({ok:true,keys:modelFileKeys(index.files)})).catch(()=>({ok:false,keys:new Set<string>()})),
        opened:new Set(),
        startedKey:focusKey,
        startedRevision:focusRevision.current,
      };
    }
    const snap=meshWatch.current;
    let active=true;
    const consider=async()=>{
      const before=await snap.before;
      if(!active||!before.ok)return;
      let index;
      try{index=await refreshSourceIndex(undefined,workspace,currentProject.current?.revision);}
      catch{return;}
      if(!active)return;
      const currentFocus=hostRef.current?.focusModelEntry;
      const currentKey=currentFocus?modelFileKey(currentFocus.entry,currentFocus.builder):'';
      const edited=!!snap.startedKey&&currentKey===snap.startedKey&&!!snap.startedRevision&&focusRevision.current!==snap.startedRevision;
      const key=replacementModel(before.keys,modelFileKeys(index.files),currentKey,snap.startedKey,edited);
      if(!key||snap.opened.has(key))return;
      snap.opened.add(key);
      const target=splitModelKey(key);
      try{await openModelRef.current(target.entry,target.builder);}
      catch{snap.opened.delete(key);}
    };
    if(!created)void consider();
    const close=watchProjectFiles(workspace,()=>{void consider();});
    return()=>{active=false;close();};
  },[host?.chrome,host?.projectWorkspace,project?.workspace_id,agentTurn?.id,agentTurn?.state,agentTurn?.workspace_id,host?.focusModelEntry?.entry,host?.focusModelEntry?.builder]);
  useEffect(() => {
    const session=hostRef.current;
    if(session?.initialProject){adopt(session.initialProject);return;}
    let active=true;
    const request=session?invoke<Project>('project',{workspace:session.workspaceId}):invoke<Project>('initialize');
    request.then(next=>{if(active)adopt(next);}).catch(e=>{if(active)setError(message(e));});
    return()=>{active=false;};
  },[]);
  useEffect(()=>()=>{
    if(makeoverTimer.current!==null)window.clearTimeout(makeoverTimer.current);
  },[]);
  const promptBeforePick=useRef<{editor:HTMLElement;range:Range|null}|null>(null);
  function rememberPromptBeforePick(event:React.PointerEvent<HTMLDivElement>){
    const editor=document.activeElement;
    const selection=window.getSelection();
    promptBeforePick.current=event.button===0&&editor instanceof HTMLElement&&editor.id==='model-prompt'
      ?{editor,range:selection?.rangeCount&&editor.contains(selection.getRangeAt(0).commonAncestorContainer)?selection.getRangeAt(0).cloneRange():null}
      :null;
  }
  useEffect(() => {
    if (!container.current) return;
    let active=true;
    setStartupError('');
    try{
      const viewport = new CadViewport(container.current,(entity,origin,batch)=>{if(!active)return;const current=currentProject.current;if(entity&&(!current||entity.revision!==current.revision||!viewport.hasScene(current.workspace_id,current.revision)))return;
        const draft=promptBeforePick.current;
        promptBeforePick.current=null;
        if(draft&&origin!=='replacement'&&entity?.entity_id.startsWith('face:')){
          queueMicrotask(()=>{
            const {editor,range}=draft;
            if(document.getElementById('model-prompt')!==editor)return;
            editor.focus({preventScroll:true});
            if(range&&editor.contains(range.commonAncestorContainer)){
              const selection=window.getSelection();
              selection?.removeAllRanges();selection?.addRange(range);
            }
          });
        }
        if(origin==='additive'){if(entity)toggleReference(entity);return;}
        if(origin==='fill'||origin==='fill-add'){
          const region=(batch??[]).filter(item=>current&&item.revision===current.revision);
          if(!entity||!region.length)return;
          const now=origin==='fill-add'?referencesNow.current.filter(item=>current&&item.revision===current.revision):[];
          const overlaps=(item:AttachedEntity)=>region.some(hit=>sameEntity(item,hit)||(item.fill_entities??[]).some(face=>sameEntity(face,hit)));
          // ⌘/Shift-click on a region that is already selected removes it.
          const remove=origin==='fill-add'&&now.some(overlaps);
          const aggregated:AttachedEntity={...entity,fill_entities:region};
          let next=remove?now.filter(item=>!overlaps(item)):[...now.filter(item=>!overlaps(item)),aggregated];
          if(next.length>MAX_REFERENCES){setSelectionNotice(`Select up to ${MAX_REFERENCES} references per message.`);next=next.slice(-MAX_REFERENCES);}
          const primary=remove?next[next.length-1]??null:entity;
          setReferences(next);choosePrimary(primary);viewport.selectEntity(primary);return;
        }
        if(origin==='marquee'||origin==='marquee-add'){
          const hits=(batch??[]).filter(item=>current&&item.revision===current.revision);
          let next=origin==='marquee-add'?[...referencesNow.current.filter(item=>current&&item.revision===current.revision)]:[] as Entity[];
          for(const hit of hits){if(!next.some(item=>sameEntity(item,hit)))next.push(hit);}
          if(next.length>MAX_REFERENCES){setSelectionNotice(`Select up to ${MAX_REFERENCES} references per message.`);next=next.slice(0,MAX_REFERENCES);}
          const primary=next[next.length-1]??null;
          setReferences(next);choosePrimary(primary);viewport.selectEntity(primary);return;
        }
        if(origin==='replacement'&&current&&intendedSelection(current))return;setSelection(entity,origin!=='replacement');},item=>{if(!active||!item.parameter)return;const current=currentProject.current;if(!current||!viewport.hasScene(current.workspace_id,current.revision))return;setPanel('model');requestAnimationFrame(()=>document.getElementById(`parameter:${item.parameter}`)?.focus());},state=>{if(!active)return;graphicsLostRef.current=state==='lost';setGraphicsLost(state==='lost');if(state==='restored')setViewAttempt(attempt=>attempt+1);},()=>hostRef.current?.openTiming?.('pick'));
      hostRef.current?.openTiming?.('renderer');
      viewer.current=viewport;viewport.setLengthUnit(lengthUnitRef.current);viewport.setGrid(gridVisibleRef.current);if(hoverStatus.current)viewport.setStatusContainer(hoverStatus.current);graphicsLostRef.current=false;setGraphicsLost(false);
      return()=>{active=false;releaseMesh(viewport);viewer.current=null;viewport.dispose();};
    }catch(error){viewer.current=null;setStartupError([graphicsHelp(),message(error)].filter(Boolean).join(' '));return()=>{active=false;};}
  },[viewportAttempt]);
  // A model tab stays on one model, even when its source file is renamed.
  const modelKey=project?JSON.stringify([project.workspace_id,host?.modelEntry?null:project.model_entry??null]):'';
  const visibilityModel=useRef<{key:string;ids:string[]} | null>(null);
  useEffect(()=>{
    const retained=project&&viewer.current?.sceneState(project.workspace_id,project.revision);
    displayRetry.current=false;
    const previous=visibilityModel.current;
    const ids=project?.model.parts.map(part=>part.instance_id)??[];
    visibilityModel.current=project?{key:modelKey,ids}:null;
    if(project&&previous?.key===modelKey){
      applyVisibility(revisedVisibility(previous.ids,ids,hiddenIntent.current),true);
    }else{
      setHidden(new Set(retained?.hidden||[]));
    }
    setSelection(intendedSelection(project)||retained?.selection||null);
    if(cameraIntent.current&&(cameraIntent.current.workspace!==project?.workspace_id||cameraIntent.current.revision!==project?.revision))cameraIntent.current=null;
  },[modelKey,project?.revision]);
  useEffect(() => {
    const viewport=viewer.current;
    if(viewport)trackMesh(viewport,!host||host.visible);
    // A tab you are not looking at keeps its mesh until the open tabs pass the
    // resident budget. Then it drops the triangles and reloads on the way back.
    if(host&&!host.visible){if(viewport)reclaimHiddenMeshes(0);return;}
    if (!project || !viewport || graphicsLost) return;
    let active=true;
    const scoped=()=>active&&currentProject.current?.workspace_id===project.workspace_id&&currentProject.current?.revision===project.revision&&currentProject.current?.display_generation===project.display_generation;
    const status=(phase:ViewStatus['phase'],message?:string)=>{if(scoped()){const next={workspace:project.workspace_id,revision:project.revision,generation:project.display_generation,phase,message};viewStatusRef.current=next;setViewStatus(next);}};
    if(project.display_error&&viewport.sceneState(project.workspace_id,project.revision)){status('missing',project.display_error.message);return;}
    const browseGenerated=!host?.modelEntry&&!!project.model_entry;
    const model=project.display_error||browseGenerated?{parts:[]}:project.model;
    const incoming=meshBytes(model);
    if(viewport.hasScene(project.workspace_id,project.revision)&&viewStatus?.phase==='ready'&&viewStatus.workspace===project.workspace_id&&viewStatus.revision===project.revision&&viewStatus.generation===project.display_generation){noteMeshBytes(viewport,incoming);return;}
    reclaimHiddenMeshes(incoming,viewport);
    status('loading');
    viewport.keepCameraOnNextLoad(viewedModel.current===modelKey);
    viewport.load(model,project.revision,handle=>invoke<ArrayBuffer>('artifact',{
      workspace:project.workspace_id,revision:project.revision,handle,
    }),project.workspace_id,stage=>{if(scoped())hostRef.current?.openTiming?.(stage);}).then(()=>{
      if(!scoped())return;
      noteMeshBytes(viewport,viewport.hasScene(project.workspace_id,project.revision)?incoming:0);
      displayRetry.current=false;viewedModel.current=modelKey;
      for(const part of project.model.parts)viewport.setVisible(part.instance_id,!hiddenIntent.current.has(part.instance_id));
      const selected=intendedSelection(project);viewport.selectEntity(selected);setSelection(selected);
      if(currentMotion.current)viewport.setMotion(currentMotion.current);
      const camera=cameraIntent.current;
      if(camera&&camera.workspace===project.workspace_id&&camera.revision===project.revision&&viewport.hasScene(project.workspace_id,project.revision)){cameraIntent.current=null;chooseCamera(camera.action);}
      status(project.display_error?'missing':'ready',project.display_error?.message);
    }).catch(async error => {
      if(!scoped())return;
      if(!viewport.hasScene(project.workspace_id,project.revision))noteMeshBytes(viewport,0);
      if(!displayRetry.current){
        displayRetry.current=true;
        try{
          const fresh=await invoke<Project>('project',{workspace:project.workspace_id});
          if(!scoped())return;
          if(fresh.workspace_id===project.workspace_id&&fresh.revision===project.revision&&(fresh.display_error||fresh.display_generation&&fresh.display_generation!==project.display_generation)){
            adopt(fresh);return;
          }
        }catch{/* Preserve the original failure when metadata cannot recover it. */}
      }
      status('failed',message(error));
    });
    return () => { active=false;viewport.cancelLoad(); };
  },[project?.workspace_id,project?.revision,project?.display_generation,project?.display_error?.code,viewAttempt,graphicsLost,viewportAttempt,host?.visible]);
  // Any scene replacement drops the overlay; the review state follows it.
  useEffect(()=>{endReview();},[project?.workspace_id,project?.revision,project?.display_generation,viewAttempt,viewportAttempt,graphicsLost,host?.active]);
  useEffect(()=>{
    if(!host?.active)return;
    const request=(event:Event)=>{
      const {target,open}=(event as CustomEvent<{target:ReviewTarget;open:boolean}>).detail;
      const current=currentProject.current;
      if(current?.workspace_id!==target.workspace||current.revision!==target.after)return;
      if(open)void startReview(target);else endReview();
    };
    window.addEventListener('cadpad-canvas-review',request);
    return()=>window.removeEventListener('cadpad-canvas-review',request);
  },[host?.active]);
  useEffect(()=>{
    if(!host?.chrome)return;
    const receive=(event:Event)=>{
      const {workspace,target}=(event as CustomEvent<{workspace:string;target:ReviewTarget|null}>).detail;
      if(workspace===hostRef.current?.focusWorkspace)setRemoteReview(target);
    };
    window.addEventListener('cadpad-canvas-review-changed',receive);
    return()=>window.removeEventListener('cadpad-canvas-review-changed',receive);
  },[host?.chrome]);
  useEffect(()=>{
    if(!host?.active||host.chrome||!project)return;
    const publish=(target:ReviewTarget|null)=>window.dispatchEvent(new CustomEvent('cadpad-canvas-review-changed',{detail:{workspace:project.workspace_id,target}}));
    publish(review);
    return()=>{if(review)publish(null);};
  },[host?.active,host?.chrome,project?.workspace_id,review?.actor,review?.after]);
  useEffect(()=>{
    if(!review)return;
    const leave=(event:KeyboardEvent)=>{
      if(event.key!=='Escape'||event.defaultPrevented)return;
      const typing=(event.target as Element|null)?.closest?.('input,textarea,select,[contenteditable="true"]');
      if(!typing&&viewer.current?.dismissRuler()){event.preventDefault();return;}
      event.preventDefault();endReview();
    };
    window.addEventListener('keydown',leave);
    return()=>window.removeEventListener('keydown',leave);
  },[!!review]);
  useEffect(() => { viewer.current?.setDimensions(dimensions,scope); },[dimensions,scope,viewportAttempt]);
  useEffect(() => { viewer.current?.setRuler(ruler); },[ruler,viewportAttempt]);
  const showingMotion=!!shownMotion&&shownMotion.plan.workspace_id===project?.workspace_id&&shownMotion.plan.revision===project?.revision;
  const showingCallouts=!!pointed&&pointed.revision===project?.revision;
  useEffect(()=>{
    const leave=(event:KeyboardEvent)=>{
      if(event.key!=='Escape'||event.defaultPrevented)return;
      if((event.target as Element|null)?.closest?.('input,textarea,select,[contenteditable="true"]'))return;
      if(viewer.current?.dismissRuler()){event.preventDefault();return;}
      if(review)return;
      if(showingMotion&&(!host||host.visible)){event.preventDefault();closeMotion();return;}
      if(showingCallouts&&(!host||host.visible)){event.preventDefault();clearCallouts();return;}
      if(ruler){event.preventDefault();setRuler(false);}
    };
    window.addEventListener('keydown',leave);
    return()=>window.removeEventListener('keydown',leave);
  },[ruler,review,showingCallouts,showingMotion,host?.visible]);
  useEffect(() => { viewer.current?.setTransparent(seeThrough); },[seeThrough,viewportAttempt]);
  useEffect(()=>{viewer.current?.setSelectionMode(selectionMode);},[selectionMode,viewportAttempt]);
  useEffect(()=>{viewer.current?.setFillSelection(fillSelection);},[fillSelection,viewportAttempt]);
  useEffect(()=>{viewer.current?.setAdvancedTools(advancedView);},[advancedView,viewportAttempt]);
  useEffect(() => {
    setProperties(null);setInspectStatus('');
    const target=explorerSelection,workspace=explorer?.workspace_id;
    if (!target || !workspace) return;
    let active=true;
    // Pose tracking belongs to this window's own project; a focused remote canvas inspects its rest pose.
    const local=workspace===project?.workspace_id;
    const version=local?motion?.pose_version||0:0;
    const timer=setTimeout(()=>invoke<Inspection>('inspect',{workspace,revision:target.revision,args:{entities:[target],pose_version:version}})
      .then(result => { if(active&&(!local||(currentMotion.current?.pose_version||0)===version)){setInspectStatus('');setProperties(result);} }).catch(e=>{
        if(!active)return;
        // Restored selection / cold worker recovery must not look like the user broke an action.
        const code=errorCode(e);
        if(code==='RECOVERY_GEOMETRY_CHANGED'||code==='RECOVERY_VERIFICATION_REQUIRED'){
          setInspectStatus(code==='RECOVERY_GEOMETRY_CHANGED'
            ?'Exact inspection needs a new build revision. The committed model on screen is unchanged.'
            :'This revision needs an explicit rebuild before exact inspection.');
          return;
        }
        setError(message(e));
      }),150);
    return () => {active=false;clearTimeout(timer);};
  },[explorerSelection?.instance_id,explorerSelection?.entity_id,explorerSelection?.revision,explorer?.workspace_id,explorer?.revision,motion?.pose_version]);
  async function traceSelectedHistory(){
    if(!selection||!project||selectedMesh||!['face','edge'].some(kind=>selection.entity_id.startsWith(`${kind}:`)))return;
    const selected={...selection};
    const workspace=project.workspace_id,version=motion?.pose_version||0;
    setHistoryTraceBusy(true);
    try{
      const result=await invoke<Inspection>('inspect',{workspace,revision:selected.revision,args:{entities:[selected],pose_version:version,history_names:true}});
      const current=currentProject.current;
      if(current?.workspace_id===workspace&&current.revision===selected.revision&&sameEntity(selectionIntent.current?.entity||null,selected))setProperties(result);
    }catch(failure){
      if(currentProject.current?.workspace_id===workspace&&sameEntity(selectionIntent.current?.entity||null,selected))setError(message(failure));
    }finally{setHistoryTraceBusy(false);}
  }
  useEffect(()=>{
    const live=references.filter(item=>item.revision===project?.revision&&!hidden.has(item.instance_id));
    if(live.length!==references.length){setReferences(live);return;}
    let offset=host?.referenceOffset??activeChatReferenceOffset;
    if(project&&host?.allSelections){
      for(const ctx of host.allSelections){
        if(ctx.workspace===project.workspace_id)break;
        offset+=ctx.entities.filter(item=>!ctx.omitted.has(entityKey(item))).length;
      }
    }
    const allEntities:Entity[]=[];
    const unlettered:Entity[]=[];
    const labels:string[]=[];
    let next=offset;
    for(const item of references){
      const isOmitted=omitted.has(entityKey(item));
      const letter=isOmitted?'':referenceLetter(next++);
      allEntities.push(item);
      labels.push(letter);
      if(isOmitted)unlettered.push(item);
      for(const extra of item.fill_entities??[]){
        if(sameEntity(extra,item))continue;
        allEntities.push(extra);
        labels.push('');
        unlettered.push(extra);
      }
    }
    viewer.current?.setReferences(allEntities,unlettered,labels);
    // External MCP agents read the same set, in letter order, through get_selection.
    if(project&&(!host||host.active))invoke('set_selection',{workspace:project.workspace_id,revision:project.revision,entities:references.filter(item=>!omitted.has(entityKey(item))).flatMap(item=>item.fill_entities?.length?item.fill_entities:[item])}).catch(()=>{});
  },[references,omitted,hidden,project?.workspace_id,project?.revision,viewportAttempt,viewStatus?.phase,host?.active,host?.allSelections,host?.referenceOffset,activeChatReferenceOffset]);
  useEffect(()=>{liveJob.current=job;},[job]);
  useEffect(() => {
    if (!job || !project || !['queued','running'].includes(job.state)) return;
    const workspace=liveJobWorkspace.current??project.workspace_id;
    let active=true;
    const timer = setTimeout(() => {
      invoke<Job>('job',{workspace,jobId:job.id}).then(async next => {
        const refreshed=next.state==='succeeded' ? await invoke<Project>('project',{workspace}) : null;
        const own=workspace===currentProject.current?.workspace_id;
        if(!active || hostRef.current&&hostRef.current.chrome&&!own&&hostRef.current.focusWorkspace!==workspace)return;
        if(own&&activeWorkspace.current!==workspace)return;
        assignJob(workspace,next);
        if(refreshed){
          if(own)adopt(refreshed);
          else if(hostRef.current?.focusWorkspace===workspace)setFocusProject(refreshed);
        }
      }).catch(e=>{if(active)setError(message(e));});
    },200);
    return () => {active=false;clearTimeout(timer);};
  },[job,project?.workspace_id]);
  const planUnavailable=providerSettings?.plans_available===false?'Plans need Cadpad Cloud or an API key. Choose one in the assistant settings.':undefined;
  const agentWorking=!!agentTurn&&['running','cancelling'].includes(agentTurn.state);
  // A running assistant only updates the status line. Explorer, parameters, history
  // and menus stay usable; an in-flight mutation or build is what locks those.
  const working = busy || !!job && ['queued','running'].includes(job.state);
  // A rebuild keeps the previous revision on screen. Tint that model so the canvas
  // itself says it is a preview while the next revision is on its way.
  // Once the new revision lands its meshes still have to load. The viewer keeps the
  // previous scene until then, so the tint continues instead of an opening overlay.
  const sceneUpdating=!!project?.model.parts.length&&!project.display_error&&!startupError&&!graphicsLost&&
    !!viewer.current?.showsWorkspace(project.workspace_id)&&!viewer.current.hasScene(project.workspace_id,project.revision)&&
    !(viewStatus?.phase==='failed'&&viewStatus.workspace===project.workspace_id&&viewStatus.revision===project.revision&&viewStatus.generation===project.display_generation);
  const modelRebuilding=!!project?.model.parts.length&&(sceneUpdating||
    (!!job&&['queued','running'].includes(job.state)&&(liveJobWorkspace.current??project.workspace_id)===project.workspace_id)
    ||busy&&mutationBusy.current);
  useEffect(()=>{viewer.current?.setRebuilding(modelRebuilding);},[modelRebuilding,project?.workspace_id,project?.revision,viewportAttempt]);
  const modelPickerBusy=host?busy&&!externalReloadTask.current:working;
  const [importCandidates,setImportCandidates]=useState<string[]>([]);
  const [importChoice,setImportChoice]=useState('');
  const importPrompted=useRef(new Set<string>());
  useEffect(()=>{
    const candidates=project?.import_candidates??[];
    if(!project||!candidates.length||importPrompted.current.has(project.workspace_id))return;
    importPrompted.current.add(project.workspace_id);
    setImportCandidates(candidates);setImportChoice(candidates[0]??'');
  },[project?.workspace_id,project?.import_candidates]);
  async function run(command:string,args:Record<string,unknown>={}) {
    const focus=hostRef.current?.chrome?focusProject:null;
    const target=focus&&hostRef.current?.focusWorkspace===focus.workspace_id?focus:currentProject.current;
    const workspace=target?.workspace_id??project?.workspace_id;
    if(!workspace||mutationBusy.current)return;
    if(jobRunning(workspace)){
      setError('Wait for the current build to finish before changing the model.');
      return;
    }
    mutationBusy.current=true;
    hostRef.current?.keepPreview?.(workspace);
    setBusy(true);setError('');setNotice('');
    try {
      const revision=target?.revision;
      if(!revision)return;
      const next=await invoke<Job&{cancelled?:boolean;job?:Job}>(command,{workspace,revision,...args});
      if(!next.cancelled){
        const job=next.job&&typeof next.job==='object'&&'state' in next.job?next.job:next;
        assignJob(workspace,job);
        if(focus&&workspace===focus.workspace_id)invoke<Project>('project',{workspace}).then(setFocusProject).catch(()=>{});
      }
    } catch(e){setError(message(e));}finally{mutationBusy.current=false;setBusy(false);}
  }
  const signInPrompt='Sign in to Cadpad Cloud to turn images into models.';
  /** Re-read the keychain: another canvas session may have signed in or out since this one loaded. */
  async function cloudSignedIn(){
    const settings=await invoke<CloudSettings>('cloud_settings').catch(()=>null);
    if(settings)setCloudSettings(settings);
    return settings?.configured??true;
  }
  function openImageTool(){hostRef.current?.showTool('image');}
  /** Send an image to Cadpad Cloud in the background; the finished versions open in a choice dialog. No model is touched. */
  async function generateFromImage(image:ModelImage,prompt?:string):Promise<boolean>{
    if(cloudGenerating)return false;
    setCloudImage(image);if(prompt!==undefined)setCloudGuidance(prompt);openImageTool();
    if(!await cloudSignedIn()){setError(signInPrompt);return false;}
    setCloudGenerating(true);setCloudCancelling(false);setError('');
    try{
      const result=await invoke<CloudGenerateResult>('cloud_generate',{imageBase64:image.data,mimeType:image.mime,prompt:prompt?.trim()||null,filename:image.name});
      refreshCloudAccount();
      if('cancelled' in result){setNotice('Generation canceled.');return false;}
      void refreshCloudHistory();
      void openCloudChoice(result,image);
      return true;
    }catch(e){
      const failure=e as {code?:string;message?:string};
      if(failure?.code==='LLM_NOT_CONFIGURED'){
        cloudSignedOut();
        setProviderOpen(true);
        setError(failure.message&&failure.message!=='Sign in to Cadpad Cloud in Settings'?failure.message:signInPrompt);
      }else setError(message(e));
      return false;
    }finally{setCloudGenerating(false);setCloudCancelling(false);}
  }
  /** Generated options in stable presented order (winner + alternates fallback). */
  function cloudVariantsOf(generation:CloudGeneration){
    const {alternates=[],...winner}=generation;
    const variants=[winner as CloudVersion,...alternates].slice(0,3).map((version,index)=>({...version,option_id:version.option_id??`opt_${index}`}));
    const order=Array.isArray(generation.presented_order)?generation.presented_order:[];
    if(!order.length)return variants;
    const rank=new Map(order.map((id,index)=>[id,index]));
    return [...variants].sort((a,b)=>(rank.get(a.option_id!)??99)-(rank.get(b.option_id!)??99));
  }
  function discardVariants(variants:CloudVariant[],keep?:string){
    for(const variant of variants)if(variant.workspace&&variant.workspace!==keep)void invoke('forget_workspace',{workspace:variant.workspace}).catch(()=>{});
  }
  /** Open the choice dialog and stage every variant in a hidden scratch model for its preview. */
  async function openCloudChoice(generation:CloudGeneration,image:ModelImage|null){
    discardVariants(cloudChoiceRef.current?.variants??[]);
    cloudChoiceSubmitting.current=false;
    const token=++cloudChoiceToken.current;
    setCloudChoice({token,generation,image,preparing:true,variants:[],creating:false});
    try{
      const variants=await invoke<CloudVariant[]>('cloud_prepare_variants',{generation,name:image?modelFileStem(image.name):null});
      if(cloudChoiceToken.current!==token){discardVariants(variants);return;}
      setCloudChoice(current=>current?.token===token?{...current,preparing:false,variants,failure:variants.every(variant=>variant.error)?'None of the generated options could be imported.':undefined}:current);
    }catch(e){
      setCloudChoice(current=>current?.token===token?{...current,preparing:false,failure:message(e)}:current);
    }
  }
  function closeCloudChoice(keep?:string){
    const current=cloudChoiceRef.current;
    cloudChoiceToken.current++;
    if(current)discardVariants(current.variants,keep);
    setCloudChoice(null);
  }
  /** Fire-and-forget: a rating failure never blocks creating a model. */
  function rateCloudChoice(choice:CloudChoice,ranking:string[],comment?:string,noneFit=false,previewFailures:string[]=[],unavailableOptions:string[]=[]){
    const presentedOrder=cloudVariantsOf(choice.generation).map(version=>version.option_id!);
    void invoke('cloud_rate_generation',{jobId:choice.generation.job_id,ranking,presentedOrder,previewFailures,unavailableOptions,comment:comment?.trim()||null,noneFit}).catch(()=>{});
  }
  function noneFitCloudChoice(comment:string,feedback:CloudFeedback){
    const choice=cloudChoiceRef.current;if(!choice||choice.creating||cloudChoiceSubmitting.current)return;
    cloudChoiceSubmitting.current=true;
    rateCloudChoice(choice,[],comment,true,feedback.preview_failures,feedback.unavailable_options);
    closeCloudChoice();
    setNotice('Thanks for the feedback.');
  }
  /** New model in the saved project folder, with the chosen variant imported as its own part. Never imports anywhere but the file just created. */
  async function createCloudModelInProject(choice:CloudChoice,variant:CloudVariant,destination:{folder:string;name:string}){
    const root=currentProject.current?.model_parent||hostRef.current?.projectWorkspace||currentProject.current?.workspace_id;
    if(!root)throw new Error('Open a project first.');
    const generated=cloudVariantsOf(choice.generation).find(version=>version.option_id===variant.option_id);
    if(!generated)throw new Error('This option is no longer available.');
    const tried:string[]=[];
    let created='';
    for(let attempt=0;attempt<10&&!created;attempt++){
      const path=uniqueModelPath(destination.folder,destination.name,[...projectPaths,...tried],variant.mesh_entry?'stl':'cadpad');
      tried.push(path);
      try{created=(await (variant.mesh_entry
        ?invoke<{path:string}>('cloud_create_mesh_model',{workspace:root,path,variant:generated})
        :invoke<{path:string}>('create_project_model',{workspace:root,path}))).path;}
      catch(e){if(!/already exists/i.test(message(e)))throw e;}
    }
    if(!created)throw new Error('Could not find a free file name. Choose another name.');
    resetSourceCatalogCache();
    // A mesh is the model file itself, so there is nothing to import into it.
    if(variant.mesh_entry){await openModelEntry(created,'$file');return;}
    const args={entry:created,variant:generated,label:variant.option_id};
    const host=hostRef.current;
    if(host?.ensureModelView){
      // Import into the model's own view first, then open it: the tab reuses that view.
      const view=await host.ensureModelView(created,'$native');
      await invoke('cloud_import_variant',{workspace:view.workspace,...args});
      await openModelEntry(created,'$native');
      const opened=await host.ensureModelView(created,'$native').catch(()=>null);
      if(opened&&opened.workspace!==view.workspace){
        await invoke('cloud_import_variant',{workspace:opened.workspace,...args});
        host.onProject(await invoke<Project>('project',{workspace:opened.workspace}));
      }
      return;
    }
    await openModelEntry(created,'$native');
    let workspace='';
    for(let attempt=0;attempt<50&&!workspace;attempt++){
      const current=currentProject.current;
      if(current?.model_entry?.entry===created&&!current.activity.some(job=>['queued','running'].includes(job.state)))workspace=current.workspace_id;
      else await new Promise(resolve=>setTimeout(resolve,100));
    }
    if(!workspace)throw new Error('The new model did not open, so nothing was imported. It was created in your project.');
    await invoke('cloud_import_variant',{workspace,...args});
    adopt(await invoke<Project>('project',{workspace}));assignJob(workspace,null);
  }
  async function createFromCloudChoice(variant:CloudVariant,destination:CloudDestination,feedback:CloudFeedback){
    const choice=cloudChoiceRef.current;
    if(!choice||choice.creating||!variant.workspace||cloudChoiceSubmitting.current)return;
    cloudChoiceSubmitting.current=true;
    setCloudChoice({...choice,creating:true,failure:undefined});
    try{
      if(destination.kind==='scratch'){
        // The staged scratch model already holds the part: open it as the new untitled model.
        const next=await invoke<Project>('project',{workspace:variant.workspace});
        if(hostRef.current)hostRef.current.onOpen(next);
        else{adopt(next);assignJob(next.workspace_id,null);setSelection(null);setExternal(null);}
      }else await createCloudModelInProject(choice,variant,destination);
      rateCloudChoice(choice,feedback.ranking,undefined,false,feedback.preview_failures,feedback.unavailable_options);
      closeCloudChoice(destination.kind==='scratch'?variant.workspace:undefined);
    }catch(e){
      cloudChoiceSubmitting.current=false;
      setCloudChoice(current=>current?.token===choice.token?{...current,creating:false,failure:message(e)}:current);
    }
  }
  async function cancelCloudGeneration(){
    if(!cloudGenerating||cloudCancelling)return;
    setCloudCancelling(true);
    try{if(!await invoke<boolean>('cloud_cancel_generate'))setCloudCancelling(false);}
    catch(e){setCloudCancelling(false);setError(message(e));}
  }
  /** A History entry reopens the same choice dialog; nothing is imported until a destination is confirmed. */
  async function openCloudHistory(item:CloudHistoryItem){
    if(cloudChoiceRef.current?.creating)return;
    try{void openCloudChoice(await invoke<CloudGeneration>('cloud_job',{jobId:item.id}),null);}
    catch(e){setError(message(e));}
  }
  /** Native picker. `generate` starts right away (menu, empty state); otherwise it only fills the panel. */
  async function pickImageForCad(generate:boolean){
    openImageTool();
    try{
      const picked=await invoke<{cancelled?:boolean;name:string;mime_type:string;image_base64:string}>('choose_image');
      if(picked.cancelled)return;
      const image={data:picked.image_base64,mime:picked.mime_type,name:picked.name};
      if(generate)await generateFromImage(image,cloudGuidance);
      else setCloudImage(image);
    }catch(e){setError(message(e));}
  }
  /** Menu and empty-state entry. Generation state lives in the chrome session that owns the panel. */
  function requestImageToModel(){
    if(hostRef.current&&!hostRef.current.chrome){window.dispatchEvent(new CustomEvent('cadpad-image-to-model'));return;}
    void pickImageForCad(true);
  }
  async function openModelEntry(entry:string,builder:string,preview=false){
    const resolved=builder&&entry.toLocaleLowerCase().endsWith('.cadpad')&&!['$native','$file',''].includes(builder)?'$native':builder;
    if(!hostRef.current?.onOpenModel){await run('work_on_project_builder',{entry,builder:resolved});return;}
    await hostRef.current.onOpenModel(entry,resolved,externalReloadTask.current,preview);
  }
  openModelRef.current=openModelEntry;
  const deletionProject=host?.projectWorkspace||project?.model_parent||project?.workspace_id;
  const canRestore=useCanRestore(deletionProject),deletionNote=useDeletionNote();
  const restoring=useRef(false);
  const cleansTrash=(!host||host.chrome)&&!!project?.external_tracking;
  // Housekeeping: deleted models past their time go when the project opens.
  useEffect(()=>{if(cleansTrash&&deletionProject)void invoke('clean_project_trash',{workspace:deletionProject}).catch(()=>{});},[cleansTrash,deletionProject]);
  /** Explorer → Rename…. An open tab reloads the file, so its Undo covers the new name too. */
  async function renameModel(path:string,name:string){
    const root=deletionProject;if(!root)return;
    if(hostRef.current?.modelUnsaved?.(path))throw new Error('This model has unsaved changes. Save it before you rename it.');
    await invoke('rename_project_model',{workspace:root,path,name});
    resetSourceCatalogCache();
  }
  /** Explorer → Delete Model. The file moves to the project's trash, so Undo can bring it back. */
  async function deleteModel(path:string,name:string){
    const root=deletionProject;if(!root)return;
    if(hostRef.current?.modelUnsaved?.(path)){setError(`${name} has unsaved changes. Save it before you delete it.`);return;}
    try{
      const {trash,used_by}=await invoke<{trash:string;path:string;used_by:string[]}>('trash_project_model',{workspace:root,path});
      const deleted={trash,path,name,at:Date.now()};
      rememberDeleted(root,deleted);
      hostRef.current?.closeModel?.(path);
      resetSourceCatalogCache();
      const users=used_by.length===1?`${used_by[0]} uses it and can’t build without it.`:used_by.length?`${used_by.length} models use it and can’t build without it.`:'';
      showDeletionNote({project:root,message:`Deleted ${name}.${users?` ${users}`:''}`,deleted});
    }catch(e){setError(message(e));}
  }
  const [trashCount,setTrashCount]=useState<number|null>(null),[confirmTrash,setConfirmTrash]=useState(false),[emptyingTrash,setEmptyingTrash]=useState(false);
  useEffect(()=>{
    if(!providerOpen)return;
    let active=true;setTrashCount(null);
    if(deletionProject&&project?.external_tracking)invoke<number>('project_trash_count',{workspace:deletionProject}).then(count=>{if(active&&typeof count==='number')setTrashCount(count);}).catch(()=>{});
    return()=>{active=false;};
  },[providerOpen,deletionProject,project?.external_tracking]);
  async function emptyTrash(){
    const root=deletionProject;if(!root||emptyingTrash)return;
    setEmptyingTrash(true);
    try{
      const removed=await invoke<number>('empty_project_trash',{workspace:root});
      forgetAllDeleted(root);setTrashCount(0);
      setNotice(`Permanently deleted ${removed===1?'1 model':`${removed} models`}.`);
    }catch(e){setError(message(e));}finally{setEmptyingTrash(false);setConfirmTrash(false);}
  }
  async function restoreDeleted(root:string,deleted:DeletedModel){
    if(restoring.current)return;
    restoring.current=true;
    try{
      const {path}=await invoke<{path:string}>('restore_project_model',{workspace:root,trash:deleted.trash,path:deleted.path});
      forgetDeleted(root,deleted);
      resetSourceCatalogCache();
      showDeletionNote({project:root,message:path===deleted.path?`Restored ${deleted.name}.`:`Restored ${deleted.name} as ${path}, because its old file name is in use.`});
    }catch(e){
      // Emptied outside Cadpad: drop it, or Undo would stop here every time.
      if(/no longer in/i.test(message(e)))forgetDeleted(root,deleted);
      showDeletionNote(null);
      setError(message(e));
    }finally{restoring.current=false;}
  }
  /** Undo whichever came last: deleting a model, or a change to the open model. */
  async function undoLatest(){
    const root=deletionProject,deleted=lastDeleted(root);
    const canUndo=!!project?.activity.some(job=>job.state==='succeeded');
    if(root&&deleted){
      const changed=canUndo&&project?await invoke<number|null>('undo_time',{workspace:project.workspace_id}).catch(()=>null):null;
      if(!changed||changed<=deleted.at){await restoreDeleted(root,deleted);return;}
    }
    if(!working&&canUndo)void run('undo');
  }
  const deletionToast=deletionNote&&deletionNote.project===deletionProject?<Toast key={deletionNote.message} message={deletionNote.message}
    action={deletionNote.deleted&&{label:'Undo',onClick:()=>void restoreDeleted(deletionNote.project,deletionNote.deleted!)}} onDismiss={()=>showDeletionNote(null)}/>:null;
  focusRevision.current=host?.focusWorkspace&&focusProject?.workspace_id===host.focusWorkspace?focusProject.revision:project?.revision||'';
  async function saveExport(args:{workspace:string;revision:string;format:string;handle?:string;poseVersion?:number}){
    if(exporting.current)return;
    exporting.current=true;
    const {workspace,format}=args;
    const channel=new Channel<'choose-destination'|'saving'>();
    channel.onmessage=phase=>publishExportStatus({workspace,message:phase==='saving'?`Saving ${format} file…`:`Choose where to save the ${format} file.`});
    setError('');
    setNotice('');
    publishExportStatus({workspace,message:`Preparing ${format} export…`});
    try {
      const result=await invoke<{cancelled:true}|{name:string}>('export',{...args,channel});
      if(activeWorkspace.current===workspace){
        setNotice('cancelled' in result?`${format} export canceled.`:`Exported ${result.name}.`);
      }
    }catch(error){
      if(activeWorkspace.current===workspace){
        const details=message(error);
        setError(JSON.stringify({message:`${format} export failed. ${errorSummary(details)}`,details},null,2));
      }
    }finally{
      channel.onmessage=()=>{};
      exporting.current=false;
      publishExportStatus(null);
    }
  }
  async function download(format:string){
    const current=currentProject.current;
    if(!current?.model.parts.length){
      setError(`Open a model with geometry to export it as ${format}.`);
      return;
    }
    await saveExport({workspace:current.workspace_id,revision:current.revision,format,poseVersion:currentMotion.current?.pose_version});
  }
  const [publishTarget,setPublishTarget]=useState<PublishTarget|null>(null);
  async function publishModel(){
    const model=exportCurrentModel();
    if(!model){setError('Open a model to publish it.');return;}
    try{
      const {project:resolved,poseVersion}=await exportProject(model);
      setPublishTarget({workspace:resolved.workspace_id,revision:resolved.revision,poseVersion,entry:model.entry,builder:model.builder,thumbnailWorkspace:currentProject.current?.workspace_id});
    }catch(error){setError(errorSummary(message(error)));}
  }
  function exportCurrentModel():ExportChoice|undefined{
    const open=hostRef.current?.focusModelEntry??hostRef.current?.modelEntry??currentProject.current?.model_entry;
    return open?{entry:open.entry,builder:open.builder,name:open.entry.split('/').pop()||open.entry}:undefined;
  }
  const [exportOpen,setExportOpen]=useState(false);
  const [exportPreset,setExportPreset]=useState<ExportFormat|undefined>();
  const [exportSeed,setExportSeed]=useState<ExportSeed|undefined>();
  const exportSeedToken=useRef(0);
  const [exportBusy,setExportBusy]=useState(false);
  const [exportCancelling,setExportCancelling]=useState(false);
  const [exportStatusText,setExportStatusText]=useState('');
  const [exportProgress,setExportProgress]=useState<{done:number;total:number}|null>(null);
  const [exportFailure,setExportFailure]=useState('');
  const [exportNote,setExportNote]=useState('');
  const exportCancelRequested=useRef(false);
  function exportParts(project:Project,name:string,ids?:string[]){
    if(ids?.some(id=>!project.model.parts.some(part=>part.instance_id===id)))throw new Error(`${name} changed and some picked parts are gone. Close Export and pick its parts again.`);
    const parts=project.model.parts.filter(part=>!ids||ids.includes(part.instance_id)).map(part=>({instance_id:part.instance_id,name:part.name}));
    if(!parts.length)throw new Error(`${name} has no parts to export.`);
    return parts;
  }
  async function exportProject(model:ExportChoice){
    const catalog=currentProject.current;
    if(!catalog)throw new Error('No project is open');
    const focused=hostRef.current?.focusModelEntry??hostRef.current?.modelEntry??displayProject?.model_entry;
    const built=displayProject?.model.parts.length&&displayProject.workspace_id===hostRef.current?.focusWorkspace
      &&focused?.entry===model.entry&&focused.builder===model.builder?displayProject:null;
    if(built)return {project:built,poseVersion:built.workspace_id===catalog.workspace_id?currentMotion.current?.pose_version:undefined};
    if(hostRef.current?.ensureModelView){
      const ready=await hostRef.current.ensureModelView(model.entry,model.builder);
      const loaded=await invoke<Project>('project',{workspace:ready.workspace});
      if(!loaded.model.parts.length)throw new Error(`${model.name} has no geometry to export.`);
      return {project:loaded,poseVersion:undefined};
    }
    const own=currentProject.current;
    if(own?.model.parts.length&&own.model_entry?.entry===model.entry&&own.model_entry.builder===model.builder)return {project:own,poseVersion:currentMotion.current?.pose_version};
    throw new Error(`Open ${model.name} before exporting it.`);
  }
  async function loadExportParts(model:ExportChoice):Promise<PlatePart[]>{
    const {project:resolved}=await exportProject(model);
    return resolved.model.parts.map(part=>({instanceId:part.instance_id,name:part.name}));
  }
  function requestExportCancel(){
    if(!exporting.current||exportCancelRequested.current)return;
    exportCancelRequested.current=true;
    setExportCancelling(true);
    setExportStatusText('Cancelling…');
    void invoke('cancel_export').catch(()=>{});
  }
  async function rebuildExportTargets(targets:Array<{workspace:string;revision:string;name:string}>,report:(text:string,done?:number,total?:number)=>void):Promise<Map<string,Project>|null>{
    const seen=new Set<string>();
    const uniqueTargets=targets.filter(target=>{if(seen.has(target.workspace))return false;seen.add(target.workspace);return true;});
    const refreshedByWorkspace=new Map<string,Project>();
    for(const [index,target] of uniqueTargets.entries()){
      if(exportCancelRequested.current)return null;
      report(`Rebuilding ${target.name}…`,index,uniqueTargets.length);
      let job=await invoke<Job>('rebuild',{workspace:target.workspace,revision:target.revision});
      while(job.state==='queued'||job.state==='running'){
        if(exportCancelRequested.current)return null;
        await new Promise(resolve=>window.setTimeout(resolve,120));
        job=await invoke<Job>('job',{workspace:target.workspace,jobId:job.id});
      }
      if(job.state!=='succeeded')throw new Error((job.diagnostics?message(job.diagnostics):'')||`Could not rebuild ${target.name}.`);
      const refreshed=await invoke<Project>('project',{workspace:target.workspace});
      refreshedByWorkspace.set(target.workspace,refreshed);
      if(refreshed.workspace_id===currentProject.current?.workspace_id)adopt(refreshed);
      if(hostRef.current?.focusWorkspace===refreshed.workspace_id)setFocusProject(refreshed);
    }
    return exportCancelRequested.current?null:refreshedByWorkspace;
  }
  const exportedCanvasSelection=useRef<readonly AttachedEntity[]|undefined>(undefined);
  const canvasSelection=remoteSelection?focusedSelection?.entities:references;
  async function exportSelection(models:ExportChoice[],format:ExportFormat,picks:Record<string,string[]>,grouping:ExportGrouping,onSuccess:()=>void){
    const catalog=currentProject.current;
    if(!catalog||exporting.current)return;
    exporting.current=true;
    exportCancelRequested.current=false;
    setExportBusy(true);setExportCancelling(false);setExportFailure('');setExportNote('');setExportProgress(null);
    const statusWorkspace=hostRef.current?.focusWorkspace||catalog.workspace_id;
    const report=(text:string,done?:number,total?:number)=>{
      setExportStatusText(text);
      if(total&&total>0)setExportProgress({done:done??0,total});
      publishExportStatus({workspace:statusWorkspace,message:text});
    };
    try{
      const resolveTotal=models.length+1;
      const resolvedModels:Array<{model:ExportChoice;project:Project;poseVersion:number|undefined}>=[];
      for(const [index,model] of models.entries()){
        if(exportCancelRequested.current){setExportNote(`${format} export canceled.`);return;}
        report(`Preparing ${model.name}…`,index,resolveTotal);
        const resolved=await exportProject(model);
        resolvedModels.push({model,project:resolved.project,poseVersion:resolved.poseVersion});
      }
      for(let attempt=0;attempt<2;attempt++){
        const targets=resolvedModels.map(({model,project:resolved,poseVersion})=>{
          const ids=picks?.[`${model.entry}\n${model.builder}`];
          const includeParts=format==='3MF'||(format==='STL'&&grouping==='separate')||!!ids;
          return {workspace:resolved.workspace_id,revision:resolved.revision,name:model.name,partial:!!ids,...(poseVersion===undefined?{}:{poseVersion}),...(includeParts?{parts:exportParts(resolved,model.name,ids)}:{})};
        });
        if(exportCancelRequested.current){setExportNote(`${format} export canceled.`);return;}
        report(`Exporting ${format}…`,models.length,resolveTotal);
        const channel=new Channel<{message:string;done:number;total:number}>();
        channel.onmessage=update=>report(update.message,update.done,update.total);
        try{
          const result=await invoke<{cancelled?:boolean;names?:string[]}>('export_files',{format,targets,grouping,channel});
          if(result.cancelled||exportCancelRequested.current)setExportNote(`${format} export canceled.`);
          else{
            const names=result.names??[];
            setExportNote(names.length===1?`Exported ${names[0]}.`:`Exported ${names.length} files.`);
            exportedCanvasSelection.current=canvasSelection;
            onSuccess();
            setExportSeed(undefined);
            setExportOpen(false);
          }
          return;
        }catch(error){
          const code=errorCode(error);
          if(attempt===0&&(code==='RECOVERY_GEOMETRY_CHANGED'||code==='RECOVERY_VERIFICATION_REQUIRED')&&targets.length){
            const rebuilt=await rebuildExportTargets(targets.map(({workspace,revision,name})=>({workspace,revision,name})),report);
            if(!rebuilt){setExportNote(`${format} export canceled.`);return;}
            for(const item of resolvedModels){
              const next=rebuilt.get(item.project.workspace_id);
              if(next){item.project=next;item.poseVersion=undefined;}
            }
            continue;
          }
          throw error;
        }
      }
    }catch(error){
      setExportFailure(errorSummary(message(error)));
    }
    finally{
      exporting.current=false;
      exportCancelRequested.current=false;
      setExportBusy(false);setExportCancelling(false);setExportStatusText('');setExportProgress(null);publishExportStatus(null);
    }
  }
  const [quickModelOpen,setQuickModelOpen]=useState(false);
  /** Folder picked in quick open, until Explorer has scrolled to it. */
  const [revealFolder,setRevealFolder]=useState<{path:string}|null>(null);
  useEffect(()=>{if(!project)setQuickModelOpen(false);},[project?.workspace_id]);
  // The session that owns Explorer also owns quick open: both then read the project's
  // index, not a separate one for each model tab's private workspace.
  useEffect(()=>{
    if(host&&!host.chrome)return;
    const openQuickModel=(event:KeyboardEvent)=>{
      if(!currentProject.current||!shortcutCommand(event,['quick-open']))return;
      event.preventDefault();setQuickModelOpen(true);
    };
    window.addEventListener('keydown',openQuickModel);return()=>window.removeEventListener('keydown',openQuickModel);
  },[host?.chrome]);
  // Runs after the effect that resets the selection for a new revision.
  useEffect(()=>{
    if(!project||(host&&!host.active))return;
    const entry=(host?host.modelEntry:project.model_entry)?.entry;
    if(!entry)return;
    const focusPart=()=>{
      const instance=takePartFocus(host?.projectWorkspace||project.workspace_id,entry,project.model.parts);
      if(!instance)return;
      if(viewer.current?.hasScene(project.workspace_id,project.revision))viewer.current.select(instance);
      setSelection({revision:project.revision,instance_id:instance,entity_id:'part:0'},true);
    };
    focusPart();
    window.addEventListener(PART_FOCUS_EVENT,focusPart);return()=>window.removeEventListener(PART_FOCUS_EVENT,focusPart);
  },[host?.active,host?.projectWorkspace,host?.modelEntry?.entry,project?.workspace_id,project?.revision,project?.model.parts]);
  async function open(command:'open_project'|'new_scratchpad',options?:{replace?:boolean}) {
    setBusy(true);setError('');
    try {
      if(command==='new_scratchpad') {const next=await invoke<Project>(command);if(hostRef.current){hostRef.current.onOpen(next,options);return;}adopt(next);assignJob(next.workspace_id,null);}
      else {
        const result=await invoke<{cancelled?:boolean;project:Project;job:Job}>(command);
        if(result.cancelled)return;
        if(hostRef.current){hostRef.current.onOpen(result.project,{replace:true});return;}
        adopt(result.project);assignJob(result.project.workspace_id,result.job);
      }
      setSelection(null);setExternal(null);setNotice('');
    }catch(e){setError(message(e));}finally{setBusy(false);}
  }
  async function newProject(){
    if(busy)return;
    setBusy(true);setError('');
    try{
      const draft=await invoke<Project>('new_scratchpad');
      const created=await invoke<Project&{cancelled?:boolean}>('save_project',{workspace:draft.workspace_id,revision:draft.revision,saveAs:true});
      if(created.cancelled)return;
      if(hostRef.current){hostRef.current.onOpen(created,{replace:true});return;}
      adopt(created);assignJob(created.workspace_id,null);setSelection(null);setExternal(null);setNotice('');
    }catch(error){setError(message(error));}finally{setBusy(false);}
  }
  async function cleanCache(){
    setCleaningCache(true);setError('');
    try{const report=await invoke<{bytes_removed:number;already_running:boolean;retained_unmanaged:number;errors:string[];evicted_display_revisions:number;display_budget_exceeded:boolean}>('clean_cache');setNotice(report.already_running?'Cache cleanup is already running.':`Removed ${(report.bytes_removed/1024/1024).toFixed(1)} MB of cached data.${report.evicted_display_revisions?` Display data for ${report.evicted_display_revisions} workspace(s) can be restored when needed.`:''}${report.display_budget_exceeded?' Active or protected display data remains above the cache target.':''}${report.retained_unmanaged?' Unmanaged files and folders were left untouched.':''}`);if(report.errors.length)setError(report.errors.join('\n'));}
    catch(error){setError(message(error));}finally{setCleaningCache(false);}
  }
  async function save(saveAs=false) {
    if(!project)return;
    const workspace=project.workspace_id;
    setBusy(true);setError('');
    try {
      const result=await invoke<Project&{cancelled?:boolean}>('save_project',{workspace,revision:project.revision,saveAs});
      if(!result.cancelled){reconnectProjectFiles(workspace);if(activeWorkspace.current===workspace)adopt(result);}
    }catch(e){setError(message(e));}finally{setBusy(false);}
  }
  // Bound projects write through quietly whenever the committed model changes.
  const externalNow=useRef(external);externalNow.current=external;
  // Saves the committed revision even while a build or agent runs: the build only commits a newer
  // revision, which saves next. A request during a save is never dropped; the running save loops.
  // The one wait is a pending external change, which a save would overwrite (the backend refuses it too).
  const autoSaving=useRef(false),autoSaveAgain=useRef(false),autoSaveTimer=useRef<number|null>(null);
  async function autoSaveBound(){
    autoSaveAgain.current=true;
    if(autoSaving.current)return;
    autoSaving.current=true;
    try{
      while(autoSaveAgain.current){
        autoSaveAgain.current=false;
        const current=currentProject.current;
        if(!current||!hasUnsavedChanges(current)||current.saved_revision==null||externalNow.current?.changed)return;
        const workspace=current.workspace_id;
        try{
          const result=await invoke<Project&{cancelled?:boolean}>('save_project',{workspace,revision:current.revision,saveAs:false});
          if(!result.cancelled&&activeWorkspace.current===workspace)adopt(result);
        }catch(error){
          // A newer revision arrived before the save began; its own change saves it.
          if(errorCode(error)==='REVISION_CONFLICT')continue;
          if(activeWorkspace.current===workspace&&!fileRemoved(error))setError(message(error));
        }
      }
    }finally{autoSaving.current=false;}
  }
  useEffect(()=>{
    if(!project||!hasUnsavedChanges(project)||project.saved_revision==null)return;
    if(autoSaveTimer.current!==null)window.clearTimeout(autoSaveTimer.current);
    autoSaveTimer.current=window.setTimeout(()=>void autoSaveBound(),450);
    return()=>{if(autoSaveTimer.current!==null)window.clearTimeout(autoSaveTimer.current);};
  },[project?.dirty,project?.unsaved_changes,project?.model_source_dirty,project?.revision,project?.saved_revision,project?.workspace_id,external?.changed]);
  const trackExternal=!host||!host.modelEntry||host.visible;
  useEffect(() => {
    if(!trackExternal||!project?.external_tracking){externalCheck.current=()=>{};setExternal(null);return;}
    let active=true;
    let pending=false,again=false;reviewFingerprint.current='';
    const {workspace_id:workspace,revision,saved_revision:savedRevision}=project;
    const check=async()=>{
      if(pending){again=true;return;}
      pending=true;
      do{
        again=false;
        try {
          const next=await invoke<{revision?:string;changed:boolean;fingerprint:string;changes:Record<string,string>;conflicts?:string[];source_kind?:string;placements?:PlacementsScan;model_entry?:{entry:string;builder:string}|null}>('check_external',{workspace});
          const current=currentProject.current;
          if(active&&activeWorkspace.current===workspace&&current?.workspace_id===workspace&&current.revision===revision&&current.saved_revision===savedRevision&&(!next.revision||next.revision===revision)){
            if(reviewFingerprint.current!==next.fingerprint){reviewFingerprint.current=next.fingerprint;setExternalResolutions({});setExternalReloadFailed(false);}
            if(!next.changed)externalReloadAttempt.current='';
            setExternal({...next,workspace,revision,savedRevision});
            // Placements carried over (or not) by the change: refresh the requirements that depend on them, and say which need a look.
            if(placementAffected(next.placements).length)requirementCatalog.refresh();
            const placementText=placementNotice(next.placements);if(placementText)setNotice(placementText);
            // A renamed model file stays on this tab. The revision is unchanged, so adopt the new path without rebuilding.
            const hostEntry=hostRef.current?.modelEntry;
            if(hostEntry&&next.model_entry&&hostEntry.builder===next.model_entry.builder&&hostEntry.entry!==next.model_entry.entry){
              const refreshed=await invoke<Project>('project',{workspace});
              if(active&&activeWorkspace.current===workspace&&currentProject.current?.workspace_id===workspace)adopt(refreshed);
            }
          }
        }catch(e){if(active&&!fileRemoved(e))setError(message(e));}
      }while(active&&again);
      pending=false;
    };
    const close=watchProjectFiles(workspace,()=>{void check();},error=>{if(active&&!fileRemoved(error))setError(message(error));});
    externalCheck.current=()=>{void check();};
    void check();
    return()=>{active=false;externalCheck.current=()=>{};close();};
  },[project?.workspace_id,project?.revision,project?.saved_revision,project?.external_tracking,trackExternal]);
  async function reloadExternal(automatic=false,overrideObserved?:NonNullable<typeof externalScan>){
    const current=currentProject.current,observed=overrideObserved??externalNow.current;
    if(!current||!observed?.changed||observed.workspace!==activeWorkspace.current||observed.workspace!==current.workspace_id||observed.revision!==current.revision||observed.savedRevision!==current.saved_revision||mutationBusy.current)return;
    if(jobRunning(current.workspace_id))return;
    if(automatic&&(observed.conflicts?.length||hostRef.current?.openingModel))return;
    const workspace=current.workspace_id;
    externalReloadAttempt.current=JSON.stringify([workspace,observed.fingerprint]);
    mutationBusy.current=true;setBusy(true);setExternalReloadFailed(false);setError('');
    const task=(async()=>{
      try{
        // The shared header belongs to this project, even when a child model has focus.
        const next=await invoke<Job>('reload_project',{workspace,revision:current.revision,fingerprint:observed.fingerprint,resolutions:automatic?{}:externalResolutions});
        if(activeWorkspace.current!==workspace)return;
        externalReloadJobId.current=next.id;
        assignJob(workspace,next);
        if(next.state==='succeeded'){
          const refreshed=await invoke<Project>('project',{workspace});
          if(activeWorkspace.current===workspace)adopt(refreshed);
        }else if(next.state==='failed')setExternalReloadFailed(true);
      }catch(error){
        if(activeWorkspace.current===workspace){
          const code=error&&typeof error==='object'&&'code' in error?String((error as {code:unknown}).code):'';
          if(code==='REVISION_CONFLICT'){
            externalReloadAttempt.current='';
            externalCheck.current();
          }else{
            setExternalReloadFailed(true);
            if(!fileRemoved(error))setError(message(error));
          }
        }
      }
      finally{externalReloadTask.current=undefined;mutationBusy.current=false;setBusy(false);}
    })();
    externalReloadTask.current=task;
    await task;
  }
  async function retryBuild(){
    const current=currentProject.current;
    if(!current||mutationBusy.current)return;
    if(jobRunning(current.workspace_id)){
      setError('Wait for the current build to finish before changing the model.');
      return;
    }
    if(current.external_tracking){
      try{
        const next=await invoke<{revision?:string;changed:boolean;fingerprint:string;changes:Record<string,string>;conflicts?:string[];source_kind?:string;placements?:PlacementsScan;model_entry?:{entry:string;builder:string}|null}>('check_external',{workspace:current.workspace_id});
        if(activeWorkspace.current===current.workspace_id&&currentProject.current?.revision===current.revision){
          const observed={...next,workspace:current.workspace_id,revision:current.revision,savedRevision:current.saved_revision};
          setExternal(observed);
          if(next.changed){
            if(next.conflicts?.length||(current.entry_point&&next.changes[current.entry_point]==='deleted')){
              if(hostRef.current)hostRef.current.openChanges();
              else setExternalReviewOpen(true);
              return;
            }
            await reloadExternal(false,observed);
            return;
          }
        }
      }catch(error){if(!fileRemoved(error))setError(message(error));return;}
    }
    await run('rebuild');
  }
  useEffect(()=>{
    if(!trackExternal||!project||!external?.changed||external.conflicts?.length||agentSending||agentWorking||host?.openingModel)return;
    // Removing the entry in Finder stays on the review button; reloading it cannot build.
    if(project.entry_point&&external.changes[project.entry_point]==='deleted')return;
    const key=JSON.stringify([project.workspace_id,external.fingerprint]);
    if(externalReloadAttempt.current===key)return;
    if(working){
      if(liveJob.current&&['queued','running'].includes(liveJob.current.state)&&liveJob.current.id===externalReloadJobId.current&&supersededCancelId.current!==liveJob.current.id&&!mutationBusy.current){
        supersededCancelId.current=liveJob.current.id;
        void invoke('stop',{workspace:project.workspace_id,jobId:liveJob.current.id}).catch(()=>{});
      }
      return;
    }
    // Coalesce editor saves and wait until any Cadpad mutation has finished.
    const timer=window.setTimeout(()=>void reloadExternal(true),350);
    return()=>window.clearTimeout(timer);
  },[project?.workspace_id,project?.revision,external?.changed,external?.fingerprint,external?.conflicts?.length,working,agentSending,agentWorking,trackExternal,host?.openingModel]);
  useEffect(()=>{if(job?.state==='failed'&&external?.changed)setExternalReloadFailed(true);},[job?.state,external?.changed]);
  // A model restored while nobody was looking at it can lack display files. Regenerate them once when it is shown;
  // if that fails, the "Restore display" button stays.
  const displayRepairTried=useRef('');
  useEffect(()=>{
    if(!project||host&&!host.visible||project.display_error?.code!=='DISPLAY_CACHE_MISSING'||working||agentWorking||mutationBusy.current)return;
    const {workspace_id:workspace,revision}=project,key=JSON.stringify([workspace,revision]);
    if(displayRepairTried.current===key)return;
    displayRepairTried.current=key;
    void invoke<Job>('repair_display',{workspace,revision}).then(next=>{if(activeWorkspace.current===workspace)assignJob(workspace,next);}).catch(error=>{if(activeWorkspace.current===workspace)setError(message(error));});
  },[project?.workspace_id,project?.revision,project?.display_error?.code,host?.visible,working,agentWorking]);
  /** Ask the assistant to save a requirement for a project model, which need not be open. */
  /** Requirement requests start one after another: each new one needs its own chat, and only one chat change runs at a time. */
  const requirementStarts=useRef<Promise<unknown>>(Promise.resolve());
  function prepareRequirement(intent:string,model:{entry:string;builder:string}|null,id?:string,mentioned:{entry:string;builder:string}[]=[],image?:string,faces:RequirementFace[]=[]):Promise<string|undefined>{
    const next=requirementStarts.current.catch(()=>{}).then(()=>startRequirement(intent,model,id,mentioned,image,faces));
    requirementStarts.current=next;
    return next;
  }
  /** Returns the chat the assistant drafts the requirement in. */
  async function startRequirement(intent:string,model:{entry:string;builder:string}|null,id:string|undefined,mentioned:{entry:string;builder:string}[],image:string|undefined,faces:RequirementFace[]):Promise<string|undefined>{
    // Models without a tab get a background workspace so the assistant can inspect them.
    const view=model&&host?.ensureModelView?await host.ensureModelView(model.entry,model.builder):null;
    const describeModel=(item:{entry:string;builder:string})=>item.builder==='$file'?item.entry:`${item.builder} in ${item.entry}`;
    const target=model?`the project model ${describeModel(model)}`:'this design';
    const others=mentioned.filter(item=>!model||item.entry!==model.entry||item.builder!==model.builder);
    const mentions=mentioned.length>1||others.length?`\nThe requirement mentions these project models (as @[Label](entry#builder) tokens): ${mentioned.map(describeModel).join('; ')}. Consider every one of them when inspecting and writing checks.`:'';
    const references=faces.map(({revision,instance_id,entity_id,workspace_id})=>({revision,instance_id,entity_id,workspace_id}));
    const faceContext=faces.length?`\nCanvas references are lettered in the text at the user's chosen location. A face chip with =id is already resolved. Assign its letter only to the relationship that uses it. Keep the model and part of every pick.\n${faces.map((face,index)=>`${face.letter} (on ${face.model?describeModel(face.model):'the model shown in the canvas'}) = ${JSON.stringify(references[index])}`).join('\n')}`:'';
    const request=(id?`Edit requirement ${id} for ${target}. Use draft_requirement with the submission context.\n`:`Create a requirement for ${target} with draft_requirement.\n`)+
      `Pass this exact user text as text, including the chips:\n${intent}`+mentions+faceContext+
      '\nQuote each relationship from the exact text. Keep the direction, range, picked faces and any relationships that must hold at the same pose. For a placed mesh use slide_clearance, seat or thread_engagement as appropriate. Link a thread and seat that must hold together with shared_pose_with. Mark any requested evidence outside the checks as unverified. Never invent numbers. The draft tool compiles and saves for review. Report a placement search as pending until it has run. Do not run it and do not approve it.';
    // A new requirement opens its own chat so it is not mixed with an open conversation.
    // Several can be drafted at once, each in its own chat.
    if(!id&&selectedChat.current?.id&&!await changeChat('new'))throw new Error('Couldn’t open a new chat for this requirement. Try again.');
    // The chat shows only the user's words; the instructions still reach the assistant.
    let chatId:string|undefined;
    setPanel('assistant');setPrompt(request);
    const sent=await sendPrompt(request,undefined,undefined,view?.workspace,undefined,{display:intent.trim()||undefined,origin:'requirement',requirementEditId:id,image,references,onTurn:turn=>{chatId=turn.chat_id||undefined;}});
    if(!sent)throw new Error('The assistant didn’t accept the requirement. Try again.');
    return chatId;
  }
  /** Send the user's answer, allowance request or rule removal for a requirement to the assistant (the UI never edits the IR). */
  async function askAboutRequirement(request:string,mentioned:{entry:string;builder:string}[],display?:string){
    const first=mentioned[0];
    const view=first&&host?.ensureModelView?await host.ensureModelView(first.entry,first.builder):null;
    setPanel('assistant');setPrompt(display??request);await sendPrompt(request,undefined,undefined,view?.workspace,undefined,display?{display}:{});
  }
  function intendedSelection(current:Project|null):Entity|null {
    const intent=selectionIntent.current;
    return current&&intent?.workspace===current.workspace_id&&!hiddenIntent.current.has(intent.entity.instance_id)?sceneEntity(current.model,current.revision,intent.entity):null;
  }
  function chooseCamera(action:CameraAction){
    const current=currentProject.current;if(!current)return;
    if(viewer.current?.hasScene(current.workspace_id,current.revision)){
      cameraIntent.current=null;if(action==='fit')viewer.current.resetView();else viewer.current.view(action);
    }else cameraIntent.current={workspace:current.workspace_id,revision:current.revision,action};
  }
  function showAllParts(){
    applyVisibility(new Set(),true);
  }
  function applyVisibility(next:Set<string>,broadcast=false){
    if(!project)return;setHidden(next);if(selectionIntent.current&&next.has(selectionIntent.current.entity.instance_id))setSelection(null);
    if(viewer.current?.hasScene(project.workspace_id,project.revision))for(const part of project.model.parts)viewer.current.setVisible(part.instance_id,!next.has(part.instance_id));
    if(broadcast)window.dispatchEvent(new CustomEvent('cadpad-canvas-visibility',{detail:{workspace:project.workspace_id,revision:project.revision,hidden:[...next],source:'app'}}));
  }
  function isolatePart(){
    if(!project||!selection)return;
    const others=project.model.parts.filter(part=>part.instance_id!==selection.instance_id).map(part=>part.instance_id);
    const focused=hidden.size>0&&!hidden.has(selection.instance_id)&&others.every(id=>hidden.has(id));
    applyVisibility(focused?new Set():new Set(others),true);
  }
  menuAction.current=action=>{
    if(action.startsWith('workspace:')){const id=action.slice('workspace:'.length);if(!busy&&workspaces.some(ws=>ws.workspace_id===id))void switchWorkspace(id);return;}
    switch(action){
      case 'settings':setProviderOpen(true);break;
      case 'new':
      case 'new-model':if(!busy)void open('new_scratchpad');break;
      case 'new-project':void newProject();break;
      case 'open':if(!busy)void open('open_project');break;
      case 'save':if(!busy)void save();break;
      case 'save-as':if(!busy)void save(true);break;
      case 'import':if(!working)void run('import_model');break;
      case 'model-from-image':requestImageToModel();break;
      case 'rebuild':if(!working)void run('rebuild');break;
      case 'export-step':void download('STEP');break;
      case 'export-stl':void download('STL');break;
      case 'export-3mf':setExportSeed(undefined);setExportPreset('3MF');setExportFailure('');setExportOpen(true);break;
      case 'publish':void publishModel();break;
      case 'undo':if(document.activeElement?.matches('input:not([type=range]):not([type=checkbox]),textarea,[contenteditable=true]')){document.execCommand?.('undo');}else void undoLatest();break;
      case 'select-face':setSelectionMode('face');break;case 'select-edge':setSelectionMode('edge');break;case 'select-part':setSelectionMode('part');break;
      case 'select-fill':setFillSelection(value=>!value);break;
      case 'scope-selected':setScope('selected');break;case 'scope-pinned':setScope('pinned');break;case 'scope-all':setScope('all');break;
      case 'dimensions':setDimensions(value=>!value);break;
      case 'grid':toggleGridVisible();break;
      case 'advanced':setAdvancedView(value=>!value);break;
      case 'isolate':isolatePart();break;
      case 'show-all':showAllParts();break;
      case 'fit':chooseCamera('fit');break;
      case 'iso':case 'front':case 'rear':case 'top':case 'bottom':case 'left':case 'right':chooseCamera(action);break;
      case 'panel-model':if(host){host.showTool('model',true);break;}if(modelOpen)setModelOpen(false);else setPanel('model');break;case 'panel-motion':openMotionTool(motionTask,true);break;case 'panel-assistant':setPanel('assistant');break;
    }
  };
  useEffect(()=>{
    let active=true;const channel=messageChannel<string>(!!hostRef.current);channel.onmessage=action=>{if(active)menuAction.current(action);};
    void (hostRef.current?hostRef.current.connectMenu(channel):invoke('connect_native_menu',{channel})).catch(e=>{if(active)setError(message(e));});return()=>{active=false;channel.onmessage=()=>{};};
  },[]);
  useEffect(()=>{
    const refresh=()=>setEditing(!!document.activeElement?.matches('input:not([type=range]):not([type=checkbox]),textarea,[contenteditable=true]'));
    document.addEventListener('focusin',refresh);document.addEventListener('focusout',refresh);return()=>{document.removeEventListener('focusin',refresh);document.removeEventListener('focusout',refresh);};
  },[]);
  useEffect(()=>{if(host&&!host.active)return;void invoke('update_native_menu',{status:{has_project:!!project,has_parts:!!project?.model.parts.length,working,busy,can_undo:!!project?.activity.some(job=>job.state==='succeeded'),can_restore:canRestore,editing,dimensions,grid:gridVisible,advanced:advancedView,document_name:project?.name||'Untitled',inspector:panel,model_browser_open:modelOpen,motion_panel_open:motionOpen,has_selection:!!selection,has_hidden_parts:!!hidden.size,selection_mode:selectionMode,fill_selection:fillSelection,dimension_scope:scope,workspaces:workspaces.filter(ws=>!ws.model_parent).map(ws=>({id:ws.workspace_id,name:ws.name,selected:ws.workspace_id===(project?.model_parent||project?.workspace_id),running:!!ws.running}))}}).catch(e=>setError(message(e)));},[canRestore,project?.workspace_id,project?.name,project?.revision,project?.model.parts.length,working,busy,editing,dimensions,gridVisible,advancedView,panel,modelOpen,motionOpen,selection,hidden,selectionMode,fillSelection,scope,workspaces,host?.active]);
  useEffect(()=>{
    const dialog=settingsDialog.current;if(!dialog)return;
    if(providerOpen&&!dialog.open)dialog.showModal();else if(!providerOpen&&dialog.open)dialog.close();
  },[providerOpen,host?.active,host?.chrome]);
  const scenePhase=startupError?'failed':graphicsLost?'lost':!project?'idle':viewStatus?.workspace===project.workspace_id&&viewStatus.revision===project.revision&&viewStatus.generation===project.display_generation?viewStatus.phase:'loading';
  const modelBuildPending=!!host?.modelEntry&&!project?.model.parts.length&&
    (!!project?.activity.some(item=>item.state==='queued'||item.state==='running')||
      job?.state==='queued'||job?.state==='running');
  const retainedView=!!project&&!!viewer.current?.hasScene(project.workspace_id,project.revision);
  const managedOpening=!!host?.onOpeningSettled;
  const viewProblem=scenePhase==='lost'||scenePhase==='failed'||scenePhase==='missing'||!!project?.display_error;
  // A model view whose build ended in failure has nothing to wait for: the opening
  // overlay must give way to the failure state instead of spinning forever.
  const failedModelJob=host?.modelEntry&&!modelBuildPending&&!project?.model.parts.length?project?.activity.at(-1):undefined;
  const modelBuildFailed=failedModelJob?.state==='failed'||failedModelJob?.state==='cancelled';
  useEffect(()=>{
    if(viewProblem||modelBuildFailed||scenePhase==='ready'&&!modelBuildPending)hostRef.current?.onOpeningSettled?.();
  },[managedOpening,scenePhase,modelBuildPending,viewProblem,modelBuildFailed]);
  const [openFrame,setOpenFrame]=useState<ModelOpenFrame>();
  useEffect(()=>{
    const timing=hostRef.current?.openTiming;
    if(!timing||managedOpening||scenePhase!=='ready'||!retainedView||!host?.visible||!project?.model.parts.length)return;
    // The second callback follows a paint opportunity for the visible model.
    let frame=requestAnimationFrame(()=>{
      frame=requestAnimationFrame(()=>{
        if(!document.hidden)setOpenFrame(timing('frame'));
      });
    });
    return()=>cancelAnimationFrame(frame);
  },[managedOpening,scenePhase,retainedView,host?.visible,project?.revision,project?.model.parts.length]);
  const localModelOpening=!!host?.modelEntry&&!managedOpening&&!viewProblem&&!retainedView&&!sceneUpdating&&(modelBuildPending||scenePhase==='loading');
  const agentChromeStatus=agentStartCancelling?'Stopping…':agentWorking?agentTurn.activity:agentSending?'Starting request…':'';
  const projectBound=!!project&&(project.saved_revision!=null||project.external_tracking);
  const generatedProjectView=!host?.modelEntry&&!!project?.model_entry;
  const modelInCanvas=!!project?.model.parts.length&&!generatedProjectView&&!project.display_error&&(scenePhase==='ready'||retainedView);
  const faceCanvas:FacePickCanvas|undefined=project&&modelInCanvas&&(!host||host.visible)?{
    workspace:project.workspace_id,revision:project.revision,// A requirement names a model by entry and builder only; the tab's model entry also carries its project.
    model:(({entry,builder})=>entry?{entry,builder}:undefined)(host?.modelEntry??project.model_entry??{entry:'',builder:''}),
    begin(faces,pick,mode='face'){
      const viewport=viewer.current;
      const {workspace_id:workspace,revision}=project;
      if(!viewport?.hasScene(workspace,revision)||hostRef.current?.visible===false)return;
      const badges=(list:RequirementFace[])=>list
        .filter(face=>face.workspace_id===workspace&&face.revision===revision)
        .map(({instance_id,entity_id,letter})=>({entity:{revision,instance_id,entity_id},label:letter}));
      return viewport.beginFacePicking(badges(faces),(entity,keepPicking)=>{
        const part=currentProject.current?.model.parts.find(item=>item.instance_id===entity.instance_id);
        if(entity.revision===revision&&part)faces=pick(entity,part.name||part.instance_id,keepPicking);
        return badges(faces);
      },mode);
    },
  }:undefined;
  // A visible model that is still building or loading its scene cannot be picked yet. Hidden tabs stay out of this: only the canvas on screen blocks the button.
  const canvasLoading=(!host||host.visible)&&!faceCanvas&&!viewProblem&&!generatedProjectView&&(scenePhase==='loading'||modelBuildPending||localModelOpening||managedOpening);
  useEffect(()=>{
    if(!project||!hostRef.current?.onSelection)return;
    const modelLabel=hostRef.current.modelEntry?.entry.split('/').at(-1)||project.name||undefined;
    hostRef.current.onSelection({workspace:project.workspace_id,revision:project.revision,entities:references,omitted,
      parts:project.model.parts,modelLabel,model:hostRef.current.modelEntry,faceCanvas,canvasLoading,
      capture:referenceView,toggleOmitted,clear:()=>{setSelection(null);viewer.current?.selectEntity(null);setOmitted(new Set());}});
  },[references,omitted,project?.workspace_id,project?.revision,project?.model.parts,project?.name,host?.modelEntry?.entry,host?.modelEntry?.builder,!!faceCanvas,canvasLoading]);
  const [modelHistory,setModelHistory]=useState<{label?:string;revision:string;restored:boolean;initial:boolean;actor:string;parts:number;created_at?:number}[]>([]);
  useEffect(()=>{
    if(!project)return;
    let active=true;
    invoke<typeof modelHistory>('model_history',{workspace:project.workspace_id}).then(items=>{if(active)setModelHistory(items);}).catch(()=>{});
    return()=>{active=false;};
  },[project?.workspace_id,project?.revision]);
  const exportMessage=exportStatus?.workspace===project?.workspace_id?exportStatus?.message:undefined;
  const resolveStatusSignal=(targetProject:Project|null,targetJob:Job|null|undefined,targetExport:string|undefined,includeView:boolean):StatusSignal|null=>{
    if(targetExport)return {tone:'working',label:targetExport};
    if(cloudGenerating)return {tone:'working',label:cloudCancelling?'Canceling generation…':'Generating model…'};
    if(targetJob&&['queued','running'].includes(targetJob.state))return {tone:'working',label:targetJob.kind==='repair_display'?'Restoring display…':'Building model…'};
    if(agentWorking||agentSending)return {tone:'working',label:agentActivity||'Assistant working…'};
    if(busy)return {tone:'working',label:'Working…'};
    if(error)return {tone:'error',label:'Action needed',detail:errorSummary(error)};
    if(targetJob?.state==='failed')return {tone:'error',label:'Build failed'};
    if(targetProject?.display_error)return {tone:'warn',label:'Display needs restore',detail:targetProject.display_error.message};
    if(includeView&&scenePhase==='loading')return {tone:'working',label:'Loading 3D view…'};
    if(includeView&&scenePhase==='failed')return {tone:'error',label:'3D view error',detail:startupError||viewStatus?.message};
    if(includeView&&scenePhase==='lost')return {tone:'warn',label:'Graphics interrupted'};
    if(targetProject)return {tone:'ready',label:'Ready'};
    return null;
  };
  const statusTargetJob=host?.chrome&&displayProject&&displayProject.workspace_id!==project?.workspace_id
    ?(focusJob?.workspace===displayProject.workspace_id?focusJob.job:displayProject.activity.at(-1))
    :job;
  const statusExportMessage=sharedExportStatus?.workspace===displayProject?.workspace_id?sharedExportStatus?.message:exportMessage;
  const hasActiveCanvasModel=!remoteSelection&&!!displayProject?.model.parts.length&&!(generatedProjectView&&!host?.focusModelEntry);
  const statusSignal=resolveStatusSignal(displayProject,statusTargetJob,statusExportMessage,hasActiveCanvasModel);
  const statusIndicator=statusSignal&&<StatusIndicator signal={statusSignal}/>;
  const headerBar=(    <header className="app-header" data-tauri-drag-region>
      <div className="document-title" data-tauri-drag-region title={projectBound?`Open project folder · ${project?.name||'Untitled'}`:`Model · ${project?.name||'Untitled'}`}>
        <Icon name={projectBound?'folder':'cube'} size={16}/>
        <span className="document-identity"><span className="document-name">{project?.name||'Untitled'}</span></span>
        {project&&hasUnsavedChanges(project)&&<span className="document-edited">Edited</span>}
      </div>
      <span className="header-spacer" data-tauri-drag-region/>
      <div className="titlebar-tools">
        <ModelHistory entries={modelHistory} disabled={working} onUndo={()=>void run('undo')} onRestore={target=>void run('restore_checkpoint',{target})}/>
        {external?.changed&&<button type="button" className="external-changes-trigger" aria-label="Review files changed outside Cadpad" onClick={()=>{if(host)host.openChanges();else setExternalReviewOpen(true);}}><Icon name="file" size={14}/>Files changed <span>{Object.keys(external.changes).length}</span></button>}
        <button type="button" className="titlebar-assistant" aria-label="Publish model to Hub" title="Publish to Hub" aria-expanded={!!publishTarget} disabled={!project} onClick={()=>void publishModel()}><Icon name="arrowUp" size={16}/><span>Publish</span></button>
        <button type="button" className="titlebar-assistant" aria-label="Export models" title="Export" aria-expanded={exportOpen} disabled={!project} onClick={()=>{setExportSeed(undefined);setExportPreset(undefined);setExportOpen(true);}}><Icon name="export" size={16}/><span>Export</span></button>
        <button id="tab-assistant" className="titlebar-assistant" aria-label="Toggle Assistant panel" title="Toggle Assistant" aria-controls="panel-assistant-dock" aria-expanded={host?host.visibleTools.includes('assistant'):assistantOpen} onClick={()=>{if(host)host.showTool('assistant',true);else setAssistantOpen(!assistantOpen);setFocusedTool('assistant');}}><Icon name="chat" size={16}/><span>Assistant</span></button>
      </div>
    </header>);
  const activityRail=(      <nav className="activity-rail" aria-label="Workspace panels">
        <button id="tab-model" {...railEvents('model','Explorer')} aria-label="Toggle Explorer panel" data-sidebar-tooltip="Explorer" aria-controls="panel-model" aria-expanded={host?host.visibleTools.includes('model'):modelOpen} onClick={()=>{if(host)host.showTool('model',true);else if(modelOpen)setModelOpen(false);else setPanel('model');}}><Icon name="folder" size={21}/></button>
        {motionTools.map(tool=><button key={tool.id} id={tool.button} {...railEvents(tool.id,tool.title)} aria-label={`Toggle ${tool.title} panel`} data-sidebar-tooltip={tool.title} aria-controls={host?`panel-${tool.id}`:"panel-motion"} aria-expanded={host?host.visibleTools.includes(tool.id):motionOpen&&motionTask===tool.id} onClick={()=>openMotionTool(tool.id,true)}><Icon name={tool.icon} size={21}/></button>)}
        {host&&<button id="tab-image" {...railEvents('image','Cadpad Cloud')} aria-label="Toggle Cadpad Cloud panel" data-sidebar-tooltip="Cadpad Cloud" aria-controls="panel-image" aria-expanded={host.visibleTools.includes('image')} onClick={()=>host.showTool('image',true)}><Icon name="image" size={21}/></button>}
        {cloudSettings?.configured&&<AccountBadge account={cloudAccount} onSettings={()=>setProviderOpen(true)} onSignOut={()=>void signOutCloud()}/>}

      </nav>);
  const noticesPanel=(        <div className="workspace-notices inspector-page">
      {project?.display_error&&<section><p>{project.display_error.message}</p><button disabled={working} onClick={()=>run('repair_display')}>Restore display</button><button disabled={working} onClick={()=>run('rebuild')}>Rebuild as new revision</button></section>}



</div>);
  const imagePanel=(<ImageToModel signedIn={cloudSettings?cloudSettings.configured:null} signingIn={signingInCloud}
    image={cloudImage} guidance={cloudGuidance} generating={cloudGenerating} cancelling={cloudCancelling}
    history={cloudHistory} historyLoading={cloudHistoryLoading} historyError={cloudHistoryError}
    onSignIn={()=>void signInCloud()} onChoose={()=>void pickImageForCad(false)}
    onFile={file=>void readModelImage(file).then(image=>{setCloudImage(image);setError('');}).catch(e=>setError(message(e)))}
    onClear={()=>setCloudImage(null)} onGuidance={setCloudGuidance}
    onGenerate={()=>{if(cloudImage)void generateFromImage(cloudImage,cloudGuidance);}} onCancel={()=>void cancelCloudGeneration()}
    onSelectHistory={item=>void openCloudHistory(item)}/>);
  // Requirements belong to the project: the shared sidebar shows them for every model.
  const requirementModels=useProjectModels(host?.chrome||!host?project?.workspace_id:undefined,host?.chrome||!host?project?.revision:undefined);
  function resolveModelForFile(path:string){
    const normalized=path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
    const hash=normalized.indexOf('#');
    if(hash>0){
      const entry=normalized.slice(0,hash),builder=normalized.slice(hash+1);
      const named=(name:string)=>requirementModels.find(item=>item.model.entry===entry&&item.model.builder===name)?.model;
      // A part mention: `entry#builder/part`, or `file.cadpad#part`.
      return named(builder)??(builder.includes('/')?named(builder.split('/')[0]):undefined)
        ??(entry.endsWith('.cadpad')?requirementModels.find(item=>item.model.entry===entry)?.model:undefined);
    }
    return requirementModels.find(item=>item.model.entry===normalized)?.model;
  }
  function textMentionsFolder(text:string,folder:string){
    const normalized=folder.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
    if(!normalized)return false;
    const pattern=/(^|[\s\n])@([^\s@]+)/g;
    let match:RegExpExecArray|null;
    while((match=pattern.exec(text))){
      const clean=match[2].replace(/[.,:;)?!]+$/,'').replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'').split('#')[0];
      if(clean===normalized||clean.startsWith(`${normalized}/`))return true;
    }
    return false;
  }
  function mentionedFolders(text:string):string[]{
    const folders:string[]=[];
    const pattern=/(^|[\s\n])@([^\s@]+)/g;
    let match:RegExpExecArray|null;
    while((match=pattern.exec(text))){
      const clean=match[2].replace(/[.,:;)?!]+$/,'').replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'').split('#')[0];
      if(!clean)continue;
      const folder=folderOptions.includes(clean)?clean:clean.split('/').slice(0,-1).join('/');
      if(folder&&folderOptions.includes(folder)&&!folders.includes(folder))folders.push(folder);
    }
    return folders;
  }
  const openReferencedModel=(entry:string,builder:string)=>{void openModelEntry(entry,builder);};
  // `cadpad:export/<revision>/<handle>` links in replies save the agent's export through the same dialog as File › Export.
  /** What is running in a chat now. */
  function chatTurn(chatId:string){
    const activePane=chatId===activeChatId||(!activeChatId&&chatId==='new');
    const turn=activePane?(!agentTurn?.chat_id||agentTurn.chat_id===chatId?agentTurn:null):paneTurns[chatId]??null;
    const turnWorking=!!turn&&['running','cancelling'].includes(turn.state);
    const sendingHere=agentSending&&activePane&&(!!turn||!agentTurn),stoppingHere=agentStartCancelling&&activePane;
    const live=turnWorking||sendingHere;
    return {activePane,turn,turnWorking,sendingHere,stoppingHere,live};
  }
  /** The step of `plan` that the chat works on now. */
  function liveStepOf(chatId:string,plan?:Plan){
    const {live,turn}=chatTurn(chatId);
    return live&&turn?.mode?.kind==='plan_step'&&turn.mode.plan_id===plan?.id?turn.mode:undefined;
  }
  const planModel=(of:Plan):PlanModel|undefined=>{
    const entry=of.model_entry;
    if(!entry)return undefined;
    // The open model is the most current; the plan's own workspace is gone once the project was reopened.
    const shown=(host?.focusModelEntry??host?.modelEntry??displayProject?.model_entry)?.entry===entry&&displayProject;
    const views=[...(shown?[{workspace:shown.workspace_id,revision:shown.revision}]:[]),...(of.model_workspace&&of.last_revision?[{workspace:of.model_workspace,revision:of.last_revision}]:[])];
    return views.length?{entry,views,onOpenPart:instances=>{
      requestPartFocus({project:host?.projectWorkspace||project!.workspace_id,entry,instances});
      void openModelEntry(entry,'$native');
    }}:undefined;
  };
  /** Bring a chat's message box to the front, after `change`. */
  async function writeTo(chatId:string,change:()=>void){
    host?.showTool('assistant');
    if(chatId!==activeChatId&&chatId!=='new')await changeChat('select',chatId);
    change();
    requestAnimationFrame(()=>document.querySelector<HTMLElement>(`.assistant-chat-pane[data-chat-id="${CSS.escape(chatId)}"] .prompt-form [role="textbox"]`)?.focus());
  }
  /** What a plan needs to be shown and controlled, in the chat and in its own tab alike. */
  function planProps(chatId:string,plan:Plan){
    const {live,turn}=chatTurn(chatId),step=liveStepOf(chatId,plan);
    return {locked:live||busy||chatBusy||savingProvider,busy:planBusy,unavailable:planUnavailable,
      live:step&&turn?{step_id:step.step_id}:undefined,
      cost:savedBackend==='cadpad_cloud'?'Each step makes several model calls, and every call uses credits.':'Each step makes several model calls, billed by your provider.',
      onAction:(action:PlanAction)=>void planAction(chatId,plan,action),
      onRevise:()=>void writeTo(chatId,()=>setMode(chatId,'plan'))};
  }
  function planDocumentProps(chatId:string,plan:Plan){
    return {onEdit:(draft:PlanDraft)=>editPlan(chatId,plan,draft),onUndo:(step:PlanStep)=>void undoPlanStep(chatId,plan,step),
      onMention:(step:PlanStep)=>void writeTo(chatId,()=>{
        const draft=draftFor(chatId);
        setDraft(chatId,`${draft}${draft&&!/\s$/.test(draft)?' ':''}@${stepMention(step)} `);
      }),
      resolveModel:resolveModelForFile,onOpenModel:openReferencedModel,model:planModel(plan)};
  }
  const planTabs=host?.chrome?host.plans.map(tab=>{
    const messages=tab.chatId===activeChatId?chat:chatMessages[tab.chatId]??[],plan=planVersions(messages,tab.planId).at(-1);
    return {...tab,messages,plan,title:plan&&planTitle(plan)};
  }):[];
  const planTitles=JSON.stringify(planTabs.map(tab=>[tab.planId,tab.title]));
  useEffect(()=>{for(const [id,title] of JSON.parse(planTitles) as [string,string|undefined][])if(title)hostRef.current?.namePlan(id,title);},[planTitles]);
  const chatLinks={onSaveExport:(revision:string,handle:string)=>{
    const workspace=project?.workspace_id;
    if(workspace)void saveExport({workspace,revision,handle,format:handle.toLowerCase().endsWith('.step')?'STEP':'STL'});
  },onPointOut:(request:CalloutRequest)=>{
    if(!requestCallout(request))setError(`Cadpad can’t show “${request.callout.label}”. Its model is not on screen, or it has changed since this reply.`);
  },onPlayMotion:(request:MotionRequest)=>{
    if(!requestMotion(request))setError('Open the model this movement belongs to, then play it again.');
  }};
  const requirementCatalog=useRequirementCatalog(project?.workspace_id);
  const askingRequirement=requirementCatalog.requirements.find(item=>item.approval!=='approved'&&questionsOf(item).length>0);
  const [questionChatId,setQuestionChatId]=useState<string|null>(null);
  const [questionDismissedInNew,setQuestionDismissedInNew]=useState(false);
  useEffect(()=>{setQuestionDismissedInNew(false);setQuestionChatId(null);},[askingRequirement?.id]);
  useEffect(()=>{if(askingRequirement&&!questionChatId&&activeChatId&&activeChatId!=='new')setQuestionChatId(activeChatId);},[askingRequirement?.id,questionChatId,activeChatId]);
  const requirementsBody=project&&<Requirements project={project.workspace_id} projectRunnable={project.model.parts.length>0}
    models={requirementModels} focusedModel={host?host.focusModelEntry??null:null}
    faceCanvas={remoteSelection?host?.focusSelection?.faceCanvas:faceCanvas}
    faceCanvases={host?.faceCanvases??(faceCanvas?[faceCanvas]:[])}
    facePickWaiting={host?!!host.facePickWaiting:canvasLoading}
    modelViews={()=>host?.modelViews?.()??[]}
    onChanged={()=>{const workspace=project.workspace_id;void invoke<Project>('project',{workspace}).then(next=>{if(activeWorkspace.current===workspace&&currentProject.current?.revision===next.revision){currentProject.current=next;setProject(next);}}).catch(e=>setError(message(e)));}}
    agentBusy={agentWorking||agentSending} busyChats={pendingChatIds} catalog={requirementCatalog} onOpenAssistant={chatId=>{setQuestionDismissedInNew(false);setPanel('assistant');const own=chatId||questionChatId,open=(id:string|null|undefined)=>!!id&&chatList.some(c=>c.id===id&&!c.archived);
      // The requirement's chat was closed: continue in a fresh chat, not whichever older chat is active now.
      if(own&&!open(own)&&own!==activeChatId){if(open(activeChatId))void changeChat('new');}
      else{const targetChat=open(chatId)?chatId:open(questionChatId)?questionChatId:activeChatId;if(targetChat&&targetChat!=='new'&&targetChat!==activeChatId)void changeChat('select',targetChat);}requestAnimationFrame(()=>document.querySelector('#panel-assistant .rq-question')?.scrollIntoView({behavior:'smooth',block:'nearest'}));}} onCreate={(intent,model,mentioned,image,faces)=>prepareRequirement(intent,model,undefined,mentioned,image,faces)} onEdit={(id,intent,model,mentioned,faces)=>prepareRequirement(intent,model,id,mentioned,undefined,faces)} onAsk={askAboutRequirement}/>;
  const requirementsPanel=(<aside className="motion-sidebar inspector-page" id="panel-test" aria-label="Requirements"><div className="motion-sidebar-content requirements-content">{requirementsBody}</div></aside>);
  const projectPaths=projectFiles([...(explorer?.files??[]),...requirementModels.map(item=>item.model.entry)]);
  const folderOptions=projectFolders(projectPaths);
  // Quick-render STL rows only for saved projects; scratchpads have no folder to read.
  const mentionWorkspace=explorer?.project_directory?explorer.workspace_id:undefined;
  const modelThumbnail=(paths:string[])=>{
    const stl=paths.find(path=>path.toLowerCase().endsWith('.stl'));
    if(stl)return stl;
    for(const path of paths){
      const model=requirementModels.find(item=>item.model.entry===path)?.model;
      if(model)return `${model.entry}#${model.builder}`;
    }
    return undefined;
  };
  const mentionPlans=Object.entries({...chatMessages,...(activeChatId?{[activeChatId]:chat}:{})})
    .sort(([a],[b])=>Number(b===activeChatId)-Number(a===activeChatId))
    .flatMap(([chatId,messages])=>plansIn([messages]).filter(plan=>plan.state!=='discarded').map(plan=>({chatId,plan})));
  const planSteps=new Map(mentionPlans.flatMap(({chatId,plan})=>plan.steps.map((step,index)=>[stepMention(step).slice(5),{label:`Step ${index+1}: ${step.title}`,open:host?()=>host.openPlan(chatId,plan.id,planTitle(plan)):undefined}] as const)));
  const partsEntry=explorer?.model_entry?.entry??explorer?.entry_point;
  const partsBuilder=explorer?.model_entry?.builder;
  const partsModel=partsEntry?{entry:partsEntry,builder:partsBuilder,label:requirementModels.find(item=>item.model.entry===partsEntry&&(!partsBuilder||item.model.builder===partsBuilder))?.label??partsEntry.split('/').at(-1)??partsEntry}:undefined;
  const mentionItems:MentionItem[]=[
    ...mentionPlans.flatMap(({plan})=>plan.steps.map((step,index)=>({kind:'step' as const,path:stepMention(step),label:`Step ${index+1}: ${step.title}`,note:planTitle(plan)}))),
    ...projectPartMentions(partsModel,explorer?.model.parts),
    ...folderOptions.map(path=>({kind:'folder' as const,path})),
    ...projectModelMentions(requirementModels.map(item=>({entry:item.model.entry,builder:item.model.builder,label:item.label}))),
    ...projectFileMentions(projectPaths).map(item=>{
      const thumbnail=modelThumbnail(item.paths??[item.path]);
      return thumbnail?{...item,thumbnail}:item;
    }),
  ];
  const openMentionModels=(host?.modelViews?.()??[]).flatMap(view=>view.builder&&view.builder!=='$file'?[`${view.entry}#${view.builder}`,view.entry]:[view.entry]);
  const selectedMesh=explorer?.model.parts.some(part=>part.instance_id===explorerSelection?.instance_id&&part.accuracy==='mesh');
  const modelPanel=(          <aside className="model-browser explorer-panel inspector-page" id="panel-model" aria-label="Explorer" hidden={!host&&!modelOpen}>
            {!host&&<PanelResizeHandle panel="model" value={panelSizes.model} onChange={value=>resizePanel('model',value)}/>}
            {!host&&<header className="dock-heading"><strong>Explorer</strong><button className="icon-button" aria-label="Close Explorer" onClick={()=>{setModelOpen(false);requestAnimationFrame(()=>document.getElementById('tab-model')?.focus());}}><Icon name="close" size={16}/></button></header>}
            <div className="model-browser-content">
          {explorer?<ProjectExplorer catalogWorkspace={host?.chrome?project?.workspace_id:undefined} catalogRevision={host?.chrome?project?.revision:undefined} activeModel={host?.chrome?host.focusModelEntry:host?.modelEntry} openingModel={host?.openingModel} tree={nativeExplorer?<NativeAuthoring workspace={explorer.workspace_id} revision={explorer.revision} selectedInstances={explorerSelectedParts} disabled={working} failedFeature={nativeJobFailure(explorer.activity).feature} failureMessage={nativeJobFailure(explorer.activity).message} canRollback={!!explorer.activity.some(job=>job.state==='succeeded')} canUndo={!!explorer.activity.some(job=>job.state==='succeeded')} onRollback={()=>void run('undo')} onUndo={()=>void run('undo')} onEdit={args=>void run('edit_native',args)} onParameter={(name,value,unit)=>void run('parameter',{parameter:name,value,unit})} onOpenModel={(entry,builder)=>void openModelEntry(entry,builder)}/>:null} selectionPanel={explorerSelection?<div><p className="selection-name">{explorer.model.parts.find(part=>part.instance_id===explorerSelection.instance_id)?.name||explorerSelection.instance_id}<span>{explorerSelection.entity_id.startsWith('part:')?'Object':selectedMesh&&explorerSelection.entity_id.startsWith('face:')?'Surface':humanLabel(explorerSelection.entity_id.split(':')[0])}</span></p>{selectedMesh&&<p className="muted">Measured from STL triangles.</p>}{inspectStatus?<><p className="muted">{inspectStatus}</p><button disabled={working} onClick={()=>run('rebuild')}>Rebuild as new revision</button></>:<> <PropertySummary inspection={properties}/> {!selectedMesh&&['face','edge'].some(kind=>explorerSelection.entity_id.startsWith(`${kind}:`))&&<button disabled={historyTraceBusy||working} onClick={()=>void traceSelectedHistory()}>{historyTraceBusy?'Tracing CAD history…':'Trace CAD history'}</button>}{properties?.entities?.[0]?.history_references?.length?<ul className="history-reference-list">{properties.entities[0].history_references.map(reference=><li key={reference.name}><code>{reference.name}</code><small>{reference.positional?'Positional name · exact hash required':reference.basis.replaceAll('_',' ')}</small></li>)}</ul>:properties?.entities?.[0]?.history_references_status==='unavailable'&&<p className="muted">{properties.entities[0].history_references_reason||'No reliable history name is available.'}</p>}</>}</div>:undefined} workspace={explorer.workspace_id} revision={explorer.revision} builderDisabled={modelPickerBusy} onChooseBuilder={(entry,builder,keep,target)=>{
            if(target)requestPartFocus(target.definition||target.instances.length?{project:host?.projectWorkspace||project?.workspace_id||explorer.workspace_id,entry,instances:target.instances,definition:target.definition}:null);
            void openModelEntry(entry,builder,!keep);
          }} revealFolder={revealFolder} onFolderRevealed={()=>setRevealFolder(null)} onReferenceFolder={referenceFolder} onNewModel={path=>void openModelEntry(path,path.endsWith('.cadpad')?'$native':'model')} onRenameModel={renameModel} onModelNames={host?.onModelNames} onDeleteModel={(path,name)=>void deleteModel(path,name)} onUpgradeLegacy={()=>void openMigrationPlan()} onModelHistory={(workspace,model)=>setTimelineModel({workspace,model})} parts={generatedProjectView&&explorer.workspace_id===project?.workspace_id&&!host?.focusModelEntry?[]:explorer.model.parts} parameters={Object.entries(explorer.parameters).map(([name,p])=><ParameterControl key={`${explorer.revision}:${name}`} name={name} label={humanLabel(name)} value={p.value} unit={p.unit} minimum={p.minimum} maximum={p.maximum} description={p.description} disabled={working} onCommit={value=>run('parameter',{parameter:name,value,unit:p.unit})}/>)} selected={explorerSelectedParts} selectedModels={explorerSelectedModels} hidden={hidden} onShowAll={showAllParts} onSelect={id=>{const entity={revision:explorer.revision,instance_id:id,entity_id:'part:0'};if(viewer.current?.hasScene(explorer.workspace_id,explorer.revision))viewer.current.select(id);else window.dispatchEvent(new CustomEvent('cadpad-canvas-select',{detail:{workspace:explorer.workspace_id,revision:explorer.revision,instanceId:id}}));setSelection(entity);}} onToggleVisibility={id=>{const current=hiddenIntent.current;if(!current.has(id)&&current.size>0&&explorer.model.parts.every(part=>part.instance_id===id||current.has(part.instance_id)))return;const next=new Set(current);if(next.has(id))next.delete(id);else next.add(id);applyVisibility(next);window.dispatchEvent(new CustomEvent('cadpad-canvas-visibility',{detail:{workspace:explorer.workspace_id,hidden:[...next]}}));}}/>:<div className="panel-empty"><h3>No project open</h3><p>Open a project to browse its models and parts.</p><button disabled={working} onClick={()=>open('open_project')}>Open a project</button></div>}

        </div>
            {timelineModel&&<ModelTimelineDialog key={JSON.stringify(timelineModel)} workspace={timelineModel.workspace} model={timelineModel.model} restoreWorkspace={explorer?.workspace_id} busy={working||jobRunning(explorer?.workspace_id)} onRestore={target=>void run('restore_checkpoint',{target})} onClose={()=>setTimelineModel(null)}/>}
          </aside>);
  const motionPanel=(task:MotionTask)=>(            <aside className="motion-sidebar inspector-page" id={host?`panel-${task}`:"panel-motion"} aria-label={motionTools.find(tool=>tool.id===task)!.title} hidden={!host&&!motionOpen}>
              {!host&&<PanelResizeHandle panel="motion" value={panelSizes.motion} onChange={value=>resizePanel('motion',value)}/>}
              {!host&&<header className="dock-heading"><strong>{motionTools.find(tool=>tool.id===task)!.title}</strong><button className="icon-button" aria-label="Close motion panel" onClick={()=>{setMotionOpen(false);requestAnimationFrame(()=>document.getElementById(motionTools.find(tool=>tool.id===task)!.button)?.focus());}}><Icon name="close" size={16}/></button></header>}
              <div className="motion-sidebar-content requirements-content">
          {!host&&requirementsMounted.current&&requirementsBody}
        </div>
            </aside>);
  const importSetup=(!!importCandidates.length&&<div className="import-setup-backdrop"><section className="import-setup" role="dialog" aria-modal="true" aria-labelledby="import-setup-title"><header><h2 id="import-setup-title">Import model</h2><button className="icon-button" aria-label="Close import setup" onClick={()=>setImportCandidates([])}><Icon name="close" size={15}/></button></header><div className="import-setup-body"><p>Choose a model from this project folder.</p><div className="import-file-list" role="radiogroup" aria-label="Model file">{importCandidates.map(path=><button key={path} role="radio" aria-checked={importChoice===path} className={importChoice===path?'selected':''} onClick={()=>setImportChoice(path)}><Icon name="file" size={18}/><span>{path.split('/').at(-1)}</span><small>{path.split('.').at(-1)?.toUpperCase()}</small></button>)}</div><p className="import-setup-hint">The original file stays in your folder.</p></div><footer><button disabled={working} onClick={()=>setImportCandidates([])}>Skip for now</button><button className="primary-button" disabled={working||!importChoice} onClick={()=>{const path=importChoice;setImportCandidates([]);void run('import_model',{selectedPath:path});}}><Icon name="import" size={14}/>Import</button></footer></section></div>);
  const canvasPanel=(            <section className={`workspace ${modelInCanvas?'has-model':''}`} aria-label="3D modeling canvas">
      <div className="workspace-stage">
      {modelInCanvas&&<nav className="viewport-tools" aria-label="Model tools">
        <div className="tool-group"><SelectionKind mode={selectionMode} onChange={setSelectionMode}/>{(selectionMode==='face'||selectionMode==='edge')&&<button className={fillSelection?'active':''} aria-pressed={fillSelection} title={selectionMode==='face'?'Chain to edges: clicking a face also selects every face around it, up to the drawn edges':'Chain along the edge: clicking a segment also selects the rest of that continuous edge, up to a corner'} onClick={()=>setFillSelection(!fillSelection)}><Icon name="chain" size={16}/>Chain</button>}</div><span className="tool-divider"/>
        <button className={dimensions?'active':''} aria-pressed={dimensions} onClick={()=>setDimensions(!dimensions)}><Icon name="dimensions" size={16}/>Dimensions</button><button className={ruler?'active':''} aria-pressed={ruler} title="Ruler: click two faces or two edges, using the pick control, or drag between two points. A drag suggests a nearby edge or another face. Hold ⌥ and drag to orbit." onClick={()=>setRuler(value=>!value)}><Icon name="ruler" size={16}/>Ruler</button><span className="tool-divider"/>
        <button className={gridVisible?'active':''} aria-pressed={gridVisible} title="Grid: show or hide the 3D ground grid" onClick={toggleGridVisible}><Icon name="grid" size={16}/>Grid</button><span className="tool-divider"/>
        <button className={seeThrough?'active':''} aria-pressed={seeThrough} title="Xray: make components translucent so you can look inside" onClick={()=>setSeeThrough(!seeThrough)}><Icon name="seeThrough" size={16}/>Xray</button>
        {!!movements.length&&<><span className="tool-divider"/><MovementMenu motions={movements} active={showingMotion} onPlay={replayMotion} onRemove={hideMotion}/></>}
        {!!hidden.size&&<button type="button" className="unfocus-parts" title={`Unfocus · show ${hidden.size} hidden part${hidden.size===1?'':'s'}`} onClick={()=>{showAllParts();chooseCamera('fit');}}><Icon name="eye" size={16}/>Unfocus</button>}

      </nav>}
      <div className="viewport" ref={container} onPointerDownCapture={rememberPromptBeforePick} onPointerCancelCapture={()=>{promptBeforePick.current=null;}} aria-busy={managedOpening||localModelOpening||scenePhase==='loading'||scenePhase==='lost'}/>
      {project?.builder_status&&<div className="builder-status-slot">
        <BuilderNotice workspace={project.workspace_id} revision={project.revision} status={project.builder_status}
          refresh={()=>{const workspace=project.workspace_id;return invoke<Project>('project',{workspace}).then(next=>{if(activeWorkspace.current===workspace)adopt(next);});}}
          onShow={bounds=>{viewer.current?.frameLocalBounds('model',bounds.min,bounds.max);}} onError={setError}/>
        <BuilderReconciling status={project.builder_status}/>
      </div>}
      {review&&review.workspace===project?.workspace_id&&<div className="review-banner" role="status" aria-label="Change review">
        <strong>Reviewing changes</strong>
        {review.error?<span className="review-error">{review.error}</span>
          :!review.diff?<span className="muted">Comparing…</span>
          :review.diff.identical?<span className="muted">No geometry changes</span>
          :<>{!!review.diff.added.length&&<span className="review-key added">Added</span>}{!!review.diff.removed.length&&<span className="review-key removed">Removed</span>}{volumeChange(review.diff.volumeBefore,review.diff.volumeAfter,lengthUnit)&&<span className="muted">{volumeChange(review.diff.volumeBefore,review.diff.volumeAfter,lengthUnit)}</span>}</>}
        <button onClick={endReview} title="Leave review (Esc)">Done</button>
      </div>}
      {showingMotion&&!review&&modelInCanvas&&<MotionPlayer key={shownMotion!.run} shown={shownMotion!} viewer={viewer} onClose={closeMotion}/>}
      {showingCallouts&&!showingMotion&&!review&&modelInCanvas&&<div className="review-banner callout-banner" role="status" aria-label="Labels in the model">
        <span className="callout-names">{pointed!.marks.map(mark=><button type="button" key={mark.label} className="review-key" aria-pressed={!mark.off} title={mark.off?'Show in the model':'Hide in the model'} style={{'--review-color':mark.color} as React.CSSProperties} onClick={()=>toggleCallout(mark.label)}>{mark.label}</button>)}</span>
        <button type="button" className="clear-callouts" onClick={clearCallouts} title="Remove these labels (Esc)">Clear labels</button>
      </div>}
      {!!makeover&&<div className="canvas-makeover" key={makeover} aria-hidden="true">
        <span className="canvas-makeover-pill"><Icon name="sparkles" size={13}/>Updated</span>
        {[1,2,3,4,5,6].map(index=><span key={index} className={`canvas-sparkle sparkle-${index}`}/>)}
      </div>}
      {(scenePhase==='lost'||scenePhase==='loading'&&!viewProblem&&!sceneUpdating&&!host?.modelEntry||scenePhase==='failed'||scenePhase==='missing'&&!retainedView)&&<div className={`view-recovery ${retainedView?'retained-view':''}`}><div className="view-recovery-card" role={scenePhase==='failed'?'alert':'status'}>
        <strong>{startupError?'Unable to start the 3D view':scenePhase==='lost'?'Waiting for graphics…':scenePhase==='loading'?'Loading model…':scenePhase==='missing'?'Display data needs restoring':'Unable to display this model'}</strong>
        {scenePhase==='lost'?<p>The graphics connection was interrupted. Your model is still available to save or export. The view will reload when graphics return.</p>:scenePhase!=='loading'&&<p>{startupError||viewStatus?.message||project?.display_error?.message}</p>}
        {scenePhase==='failed'&&<button onClick={()=>{displayRetry.current=false;if(!viewer.current)setViewportAttempt(attempt=>attempt+1);else setViewAttempt(attempt=>attempt+1);}}>Retry view</button>}
        {scenePhase==='missing'&&<button disabled={working} onClick={()=>void run('repair_display')}>Restore display</button>}
      </div></div>}


      {modelBuildFailed&&failedModelJob?.state==='failed'&&<div className="view-recovery build-failed-view"><div className="view-recovery-card" role="alert">
        <strong>This model couldn’t be built</strong>
        <p>{buildErrorInfo(failedModelJob.diagnostics).summary}</p>
        <button disabled={working} onClick={()=>void run('rebuild')}>Retry</button>
      </div></div>}
      {modelRebuilding&&<div className="visually-hidden" role="status">Rebuilding model…</div>}
      {!host&&importSetup}
      {localModelOpening&&<ModelOpening/>}
      {!!project&&!(host?.modelEntry&&(modelBuildPending||localModelOpening||managedOpening&&!viewProblem))&&(generatedProjectView||!project.model.parts.length)&&job?.state!=='failed'&&(project?.external_tracking&&(project.files?.length??0)>1&&!host?.modelEntry?<div className="empty">
        <h1>No model open</h1>
        {job&&['queued','running'].includes(job.state)?<p role="status">Building selected model…</p>:<p>Choose a model in Explorer to open it here.</p>}
      </div>:<div className="empty"><h1>Start a model</h1><p>Describe what you want to make.</p><form className="prompt-form start-composer" onSubmit={event=>{event.preventDefault();void startModelFromPrompt(startDraft);}}><div className="composer"><MentionTextarea id="start-model-prompt" aria-label="Describe a new model" placeholder="Describe the model you want…  Type @ to add files or folders" autoFocus value={startDraft} items={mentionItems} workspace={mentionWorkspace} openModels={openMentionModels} onValueChange={setStartDraft} onKeyDown={event=>{if(event.key==='Enter'&&!event.shiftKey&&!event.nativeEvent.isComposing){event.preventDefault();void startModelFromPrompt(startDraft);}}}/><div className="composer-actions"><button className="send-prompt" title="Send message" aria-label="Send message" disabled={!project||!startDraft.trim()||chatBusy||savingProvider} type="submit"><Icon name="arrowUp" size={18}/></button></div></div></form><div className="start-or"><span>or</span></div><div className="start-file-actions"><button className="primary-button" disabled={working||!project} aria-label="Import model" onClick={()=>void run('import_model')}><Icon name="import" size={15}/>Import model…</button><button disabled={working||!project} onClick={requestImageToModel}><Icon name="sparkles" size={15}/>Model from image…</button></div></div>)}
      {!advancedView&&modelInCanvas&&<nav className="camera-controls" aria-label="Camera views">
        <ViewCube getQuaternion={()=>viewer.current?.cameraQuaternion()??null} onView={chooseCamera}/>
        <button className="camera-fit" aria-label="Fit model in view" title="Fit model" onClick={()=>chooseCamera('fit')}><Icon name="fit" size={18}/><small>Fit</small></button>
      </nav>}
      {!project?.model.parts.length&&job?.state==='failed'&&!(modelBuildFailed&&failedModelJob?.state==='failed')&&<div className="build-empty"><strong>Model could not build</strong><p>Review the error below to continue.</p></div>}
      </div>
      {job?.state==='failed'&&!agentWorking&&!agentSending&&<BuildDiagnostics key={job.id} diagnostics={job.diagnostics} onRetry={()=>void retryBuild()}/>}
    </section>);
  const partCount=generatedProjectView?0:project?.model.parts.length??0;
  const modelStatus=<>
    <span className="footer-left">
      <span className="footer-dot">·</span>
      <span className="footer-meta">{partCount} {partCount===1?'part':'parts'}</span>
      {openFrame?.previewMs!==undefined&&<span className="footer-meta footer-timing" title="Click to first visible STL preview"><span className="footer-dot">·</span> Preview in {openFrame.previewMs.toLocaleString()} ms</span>}
      {openFrame&&<span className="footer-timing"><span className="footer-dot">·</span> <span className="footer-meta" data-model-open-time title={openFrame.reusedWorkspace?'Click to first visible frame, reused workspace':'Click to first visible frame, new workspace'}>Opened in {openFrame.ms.toLocaleString()} ms</span></span>}
    </span>
    <span className="hover-status" aria-label="Hovered geometry" ref={attachHoverStatus}/>
    <span className="footer-hints">Drag to orbit <span className="footer-dot">·</span> {MAC?'⇧ drag':'Shift+drag'} to pan <span className="footer-dot">·</span> Scroll to zoom</span>
  </>;
  const openChatIds=chatTabIds(chatList,activeChatId);
  const chatHostMap=Object.fromEntries(openChatIds.map(id=>[id,chatHost(id)]));
  const assistantPanel=(      <aside className={`inspector assistant-panel${imageDropDepth?' is-image-drop':''}`} id="panel-assistant-dock" aria-label="Assistant" hidden={!host&&!assistantOpen} onDragEnter={event=>imageDrag(event,'enter')} onDragOver={event=>imageDrag(event,'over')} onDragLeave={event=>imageDrag(event,'leave')} onDrop={event=>imageDrag(event,'drop')}>
        {!host&&<PanelResizeHandle panel="assistant" value={panelSizes.assistant} onChange={value=>resizePanel('assistant',value)}/>}
        {!host&&<header className="dock-heading"><button className="assistant-heading" aria-controls="panel-assistant" onClick={()=>setPanel('assistant')}><Icon name="chat" size={17}/>Assistant</button><button className="icon-button" aria-label="Hide Assistant panel" onClick={()=>{setAssistantOpen(false);requestAnimationFrame(()=>document.getElementById('tab-assistant')?.focus());}}><Icon name="close" size={16}/></button></header>}
        <AssistantChatDock
          workspaceKey={chatWorkspace||project?.workspace_id||'none'}
          chats={chatList}
          activeId={activeChatId}
          busy={!project||chatBusy||agentSending}
          pendingChatIds={pendingChatIds}
          landedChat={landedChat}
          panelOpen={assistantVisible}
          hosts={chatHostMap}
          onVisibleChats={setVisibleChatIds}
          onNew={()=>{setQuestionDismissedInNew(true);return changeChat('new');}}
          onSelect={id=>changeChat('select',id)}
          onClose={id=>changeChat('remove',id)}
          onDiscardDraft={id=>{
            setDraft(id,'');
            setChatList(current=>current.filter(chat=>chat.id!==id||chat.message_count>0));
          }}
          onRestore={id=>changeChat('restore',id)}
          renderChat={chatId=>{
            const messages=chatId===(activeChatId||'new')?chat:chatMessages[chatId]||[];
            const draft=draftFor(chatId);
            const mode=modeOf(chatId,messages),toggleMode=()=>setMode(chatId,mode==='plan'?'build':'plan');
            const {activePane,turn,turnWorking:working,sendingHere,stoppingHere,live}=chatTurn(chatId),turnWorking=!!turn&&working;
            const usage=withTurnUsage(chatUsage[chatId],turn?.usage,turnWorking);
            const gauge=tokenGauge(usage,turn?.usage,live,providerSettings?.plans_available!==false,sendingHere&&!turnWorking);
            const queued=queuedPrompts.filter(item=>item.workspace===chatWorkspace&&(item.chatId?item.chatId===chatId:chatId===(activeChatId||'new')));
            // A requirement's questions stay in its own chat. If that chat was closed they move to a fresh one, never into an unrelated conversation.
            const questionClosed=!!questionChatId&&!openChatIds.includes(questionChatId);
            const showQuestion=!!(activePane&&askingRequirement&&(questionChatId&&!questionClosed?chatId===questionChatId:questionClosed?!messages.length&&!questionDismissedInNew:!(questionDismissedInNew&&chatId==='new')));
            const emptyChat=!messages.length&&!live&&!queued.length&&!showQuestion;
            const lastUser=[...messages].reverse().find(entry=>entry.role==='user');
            const reviewWorkspace=lastUser?.model_workspace??project?.workspace_id;
            const reviewTarget=!live&&displayProject&&displayProject.workspace_id===reviewWorkspace&&lastUser?.actor&&lastUser.model_changed!==false
              ?{workspace:displayProject.workspace_id,actor:lastUser.actor,after:displayProject.revision}:null;
            const activeReview=reviewTarget?.workspace===project?.workspace_id?review:remoteReview;
            const reviewing=sameReview(activeReview,reviewTarget);
            const visibleFolders=folderReferences.filter(path=>!textMentionsFolder(draft,path));
            const chatCommands:SlashCommand[]=[
              {id:'new-chat',name:'clear',aliases:['new'],description:'Start a new chat',icon:'plus',disabled:!project||chatBusy||agentSending,disabledReason:'Wait for the assistant to finish or stop it first',run:()=>{
                // Same path as the dock's + button, so a hidden empty tab is shown again.
                const pane=document.querySelector(`.assistant-chat-pane[data-chat-id="${CSS.escape(chatId)}"]`);
                if(pane)pane.dispatchEvent(new CustomEvent('cadpad-new-chat',{bubbles:true}));
                else{setQuestionDismissedInNew(true);void changeChat('new');}
              }},
              {id:'plan',name:'plan',description:'Switch to Plan mode: agree on the steps before anything is built',icon:'tests',disabled:!!planUnavailable,disabledReason:planUnavailable,run:()=>setMode(chatId,'plan')},
              ...(mode==='plan'?[{id:'build',name:'build',description:'Switch to Build mode: messages change the model',icon:'cube' as const,run:()=>setMode(chatId,'build')}]:[]),
              {id:'compact',name:'compact',description:'Summarize this chat and go on from the summary',icon:'history',
                disabled:!project||!messages.length||live||busy||chatBusy||agentSending||currentPlan(messages)?.state==='running'||!!planUnavailable,
                disabledReason:planUnavailable?'Compacting needs Cadpad Cloud or an API key':!messages.length?'Nothing to compact yet':'Wait for the assistant to finish or stop it first',
                run:()=>void sendPrompt('/compact',chatId,undefined,undefined,undefined,{references:[],compact:true})},
            ];
            const cards=planCards(messages);
            const plan=currentPlan(messages),planRunning=plan?.state==='running';
            const liveStep=liveStepOf(chatId,plan);
            return <div className={`assistant-chat-pane${emptyChat?' is-empty':''}`} data-chat-id={chatId} tabIndex={-1} onPointerDown={event=>{if(!(event.target as HTMLElement).closest('button,input,textarea,select,a,summary,[contenteditable="true"]'))event.currentTarget.focus({preventScroll:true});}}>
              <ChatLinks.Provider value={chatLinks}><PlanSteps.Provider value={planSteps}><ConversationScroll key={`${project?.workspace_id}:${chatId}`} ref={activePane?conversationRef:undefined} scrollTrigger={activePane?scrollTrigger:0}>
                <div className="inspector-page" id={activePane?'panel-assistant':undefined} role="region" aria-label="Assistant conversation">
                  <ChatTurns messages={messages} items={messages.map((entry,index)=>{
                    const cardPlan=cards.get(index);
                    const card=cardPlan&&<PlanCard plan={cardPlan} {...planProps(chatId,cardPlan)} onOpen={host?()=>host.openPlan(chatId,cardPlan.id,planTitle(cardPlan)):undefined}/>;
                    // A step's messages show in the plan's tab.
                    if(entry.plan_step)return card?<React.Fragment key={`${project?.workspace_id}:${chatId}:${index}`}>{card}</React.Fragment>:null;
                    const summaryFolders=(entry.folders??[]).filter(path=>!textMentionsFolder(entry.text,path));
                    const knownFolders=entry.folders?.length?[...new Set([...folderOptions,...entry.folders])]:folderOptions;
                    const attachments=<MessageAttachments message={entry} references={unlistedReferences(entry)} folders={summaryFolders} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/>;
                    return <React.Fragment key={`${project?.workspace_id}:${chatId}:${index}`}><div className={`chat-message ${entry.role}`}>{entry.role==='user'?<span className="visually-hidden">You</span>:<strong>Cadpad</strong>}{entry.role==='user'?(editingMessage?.chatId===chatId&&editingMessage.index===index?<><div className="message-edit"><textarea aria-label="Edit message" onKeyDown={event=>{if(event.key==='Escape'&&!editingMessageBusy){event.preventDefault();setEditingMessage(null);requestAnimationFrame(()=>document.getElementById('model-prompt')?.focus());}else if(event.key==='Enter'&&!event.shiftKey&&!event.nativeEvent.isComposing){event.preventDefault();if(!editingMessageBusy&&editingMessage.text.trim())void submitMessageEdit();}}} value={editingMessage.text} onChange={event=>setEditingMessage({...editingMessage,text:event.target.value})}/><p>Sending replaces this message and removes all later replies and messages.</p><button disabled={editingMessageBusy} onClick={()=>setEditingMessage(null)}>Cancel</button><button className="primary-button" disabled={editingMessageBusy||!editingMessage.text.trim()} onClick={()=>void submitMessageEdit()}>{editingMessageBusy?'Restoring…':'Send'}</button></div>{attachments}</>:<MessageBody><p>{entry.planning&&<span className="plan-prefix">Plan · </span>}<ChipPreviewWorkspace.Provider value={project?.workspace_id}><ChipText raw={entry.display??entry.text} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel} knownFiles={projectPaths} knownFolders={knownFolders}/></ChipPreviewWorkspace.Provider></p>{attachments}</MessageBody>):(()=>{const failureMessage=entry.state==='failed'||entry.error?(entry.error?.message||'The agent could not finish this change.'):'';const cancelled=entry.state==='cancelled';const replyText=failureMessage&&entry.text.trim()===failureMessage.trim()?'':cancelled&&entry.text.trim()==='Stopped.'?'':entry.text;return <><FinishedReply text={replyText} steps={entry.steps} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/>{failureMessage&&<p className="agent-failure" title={entry.error?.code||undefined}>{failureMessage}</p>}{entry.error?.code==='AGENT_LIMIT'&&index===messages.length-1&&!live&&<button type="button" className="message-review" disabled={busy||chatBusy||savingProvider||!!draft.trim()} onClick={()=>void sendPrompt('Continue where you left off.',chatId,undefined,undefined,undefined,{references:[],planning:mode==='plan'})}>Continue</button>}{entry.compacted&&<p className="muted">Cadpad goes on from this summary. The earlier messages stay here for you to read.</p>}{cancelled&&<p className="muted">Stopped. The last committed model is still available.</p>}{reviewTarget&&index===messages.length-1&&<button className="message-review" aria-pressed={reviewing} onClick={()=>toggleReview(reviewTarget,!reviewing)}><Icon name="history" size={13}/>{reviewing?'Exit review':'Review changes'}</button>}{(()=>{const rows=replyComponentChanges(messages,index).flatMap(change=>{
                      const breaks=brokenPinText(change);
                      const target=!live&&index===messages.length-1&&displayProject?.workspace_id===change.workspace&&lastUser?.actor?{workspace:change.workspace,actor:lastUser.actor,after:displayProject.revision}:null;
                      const shown=target?.workspace===project?.workspace_id?review:remoteReview;
                      const comparing=sameReview(shown,target);
                      // The reply already names the file; a row is only worth showing with something to act on.
                      if(!target&&!breaks)return [];
                      return [<li key={change.workspace}><button type="button" className="reference-chip is-link" title={`Open ${change.path}`} onClick={()=>openReferencedModel(change.path,'$native')}><span className="reference-part">{change.path}</span></button>{target&&<button type="button" className="message-review" aria-pressed={comparing} onClick={()=>toggleReview(target,!comparing)}><Icon name="history" size={13}/>{comparing?'Exit review':'Review changes'}</button>}{breaks&&<span className="component-warning">{breaks}</span>}</li>];
                    });return !!rows.length&&<ul className="message-components" aria-label="Changed components">{rows}</ul>;})()}{!entry.state&&!entry.error&&savedBackend==='cadpad_cloud'&&!!entry.turn_id&&<div className="message-rating" role="group" aria-label="Rate this response"><button type="button" className={`message-rating-button${entry.rating===1?' is-selected':''}`} title="Helpful" aria-label="Helpful" aria-pressed={entry.rating===1} disabled={ratingBusy===`${chatScope()}:${chatId}:${index}`} onClick={()=>void rateMessage(chatId,index,entry.rating,1)}><Icon name="thumbsUp" size={13}/></button><button type="button" className={`message-rating-button${entry.rating===-1?' is-selected':''}`} title="Not helpful" aria-label="Not helpful" aria-pressed={entry.rating===-1} disabled={ratingBusy===`${chatScope()}:${chatId}:${index}`} onClick={()=>void rateMessage(chatId,index,entry.rating,-1)}><Icon name="thumbsDown" size={13}/></button></div>}</>;})()}{entry.role!=='user'&&attachments}</div>{entry.role==='user'&&!(editingMessage?.chatId===chatId&&editingMessage.index===index)&&<div className="user-message-actions"><button className="message-revert" disabled={busy||working||agentWorking||turnWorking||agentSending||editingMessageBusy} onClick={()=>setEditingMessage({...entry,text:entry.display??entry.text,wrapped:entry.display?entry.text:undefined,chatId,index})}><Icon name="edit" size={12}/>Edit</button><button className="message-revert" title="Start a new chat from before this message. This chat and the model stay as they are." disabled={!project||chatBusy||agentSending||editingMessageBusy} onClick={event=>{
                      const open=()=>forkChat(chatId,index,entry);
                      const pane=event.currentTarget.closest('.assistant-chat-pane');
                      if(pane)pane.dispatchEvent(new CustomEvent('cadpad-new-chat',{bubbles:true,detail:{open}}));else void open();
                    }}><Icon name="fork" size={12}/>Fork</button>{(entry.checkpoint_revision||entry.actor)&&<button className="message-revert" title="Revert this chat's model changes from this message on" disabled={busy||working||agentWorking||turnWorking||agentSending||restoringMessage} onClick={()=>setPendingRestore({checkpoint_revision:entry.checkpoint_revision,chatId,index})}><Icon name="undo" size={12}/>Revert</button>}</div>}{card}</React.Fragment>;
                  })}>
                  {activePane&&!!agentChromeStatus&&<span className="visually-hidden" data-agent-chrome-status role="status">{agentChromeStatus}</span>}
                  {live&&<div className="chat-message assistant streaming" aria-live="polite"><strong>Cadpad</strong>{liveStep&&plan&&<PlanStepHeading plan={plan} step={liveStep.step_id}/>}{turnWorking&&turn.steps?.length?<LiveReply steps={turn.steps} activity={turn.activity} startedAt={turn.started_at} stopping={stoppingHere||turn.state==='cancelling'} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/>:turnWorking&&turn.text?<><Markdown text={turn.text} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/><LiveReply steps={[]} activity={turn.activity} startedAt={turn.started_at} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/></>:<LiveReply steps={[]} activity={stoppingHere?'Stopping':turnWorking?turn.activity:'Starting'} startedAt={turnWorking?turn.started_at:undefined} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/>}</div>}
                  {!live&&turn&&turn.state==='failed'&&!messages[messages.length-1]?.error&&messages[messages.length-1]?.state!=='failed'&&<p className="agent-failure" title={turn.error?.code||undefined}>{turn.error?.message||'The agent could not finish this change.'}</p>}
                  {!live&&turn&&turn.state==='cancelled'&&messages[messages.length-1]?.state!=='cancelled'&&<p className="muted">Stopped. The last committed model is still available.</p>}
                  {live&&!!turn?.artifacts.length&&<section className="agent-artifacts">{turn.artifacts.map(artifact=><button key={artifact.handle} onClick={()=>saveAgentArtifact(artifact)}>Save {artifact.format} export</button>)}</section>}
                  </ChatTurns>
                  {queued.map(item=><div key={`queued:${item.id}`} className="chat-message user queued" aria-label="Queued message">{editingQueued?.id===item.id?<div className="message-edit"><textarea aria-label="Edit queued message" value={editingQueued.text} onChange={event=>setEditingQueued({id:item.id,text:event.target.value})} onKeyDown={event=>{if(event.key==='Escape'){event.preventDefault();setEditingQueued(null);}else if(event.key==='Enter'&&!event.shiftKey&&!event.nativeEvent.isComposing){event.preventDefault();saveQueuedEdit(item);}}}/><p>This message stays queued. Send it now or let it go out when the assistant finishes.</p><button type="button" onClick={()=>setEditingQueued(null)}>Cancel</button><button type="button" className="primary-button" disabled={!editingQueued.text.trim()} onClick={()=>saveQueuedEdit(item)}>Save</button></div>:<><MessageBody><p>{item.planning&&<span className="plan-prefix">Plan · </span>}<ChipText raw={item.message.display??item.message.text} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel} knownFiles={projectPaths} knownFolders={item.message.folders?.length?[...new Set([...folderOptions,...item.message.folders])]:folderOptions}/></p><MessageAttachments message={item.message} resolveModel={resolveModelForFile} onOpenModel={openReferencedModel}/></MessageBody><div className="queued-footer"><span className="queued-label">{planHoldsQueue(messages)?'Queued until the plan is finished':'Queued'}</span><div className="message-actions" role="group" aria-label="Queued message actions"><button type="button" className="message-action" title="Send now" aria-label="Send now" onClick={()=>void sendQueuedNow(item)}><Icon name="arrowUp" size={13}/></button><button type="button" className="message-action" title="Delete message" aria-label="Delete message" onClick={()=>removeQueued(item)}><Icon name="trash" size={13}/></button><button type="button" className="message-action" title="Edit message" aria-label="Edit message" onClick={()=>setEditingQueued({id:item.id,text:item.message.display??item.message.text})}><Icon name="edit" size={13}/></button></div></div></>}</div>)}
                  {showQuestion&&askingRequirement&&<QuestionFlow info={askingRequirement} questions={questionsOf(askingRequirement)} agentBusy={agentWorking||agentSending} mentionItems={mentionItems} mentionWorkspace={mentionWorkspace} openModels={openMentionModels} onSend={(prompt,display)=>{if(questionClosed&&chatId!=='new')setQuestionChatId(chatId);return askAboutRequirement(prompt,mentionedModels(askingRequirement.text),display);}}/>}
                </div>
              </ConversationScroll></PlanSteps.Provider></ChatLinks.Provider>
              {activePane&&cloudReauthMessage&&<div className="error-banner cloud-reauth-banner" role="alert"><div><strong>Sign in to Cadpad Cloud</strong><p>{cloudReauthMessage}</p></div><div className="cloud-reauth-actions"><button type="button" className="primary-button" disabled={signingInCloud} onClick={()=>void signInCloud()}>{signingInCloud?'Waiting for browser…':'Sign in again'}</button><button type="button" className="icon-button" aria-label="Dismiss sign-in notice" onClick={()=>setCloudReauthMessage('')}><Icon name="close" size={14}/></button></div></div>}
              <form className="prompt-form" onSubmit={event=>{event.preventDefault();setPanel('assistant');void sendPrompt(undefined,chatId==='new'?undefined:chatId);}}><div className="composer">{activePane&&selectionNotice&&<div className="composer-notice" role="status">{selectionNotice}<button type="button" className="icon-button" aria-label="Dismiss selection notice" onClick={()=>setSelectionNotice('')}><Icon name="close" size={12}/></button></div>}{activePane&&!!composerReferences.length&&<ComposerReferences references={referenceChips().map(chip=>({...chip,id:`${chip.workspace}:${entityKey(chip.entity)}`}))}/>}{activePane&&!!visibleFolders.length&&<ul className="composer-references composer-folder-references" aria-label="Folders sent with your message">{visibleFolders.map(path=><li key={path} className="reference-chip folder-chip" title={path}><Icon name="folder" size={12}/><span className="reference-part">{path}</span><button type="button" className="reference-remove" aria-label={`Remove folder ${path}`} onClick={()=>removeFolderReference(path)}><Icon name="close" size={11}/></button></li>)}</ul>}{activePane&&!!attachedImages.length&&<ComposerImages images={attachedImages} onRemove={image=>setAttachedImages(current=>current.filter(item=>item!==image))}/>}<MentionTextarea id={activePane?'model-prompt':undefined} aria-label="Describe your model" placeholder={plan?.pause?.reason==='question'&&plan.state==='paused'?'Answer the question to continue the plan…':mode==='plan'?(plan&&(plan.state==='draft'||plan.state==='paused')?'Say what to change in the plan…':'Describe what to plan…  Type @ to add files or folders'):plan?.state==='draft'?'Say what to build, or run the plan above…':activePane&&composerReferences.length?(composerReferences.length>1?'Ask about A, B…  Type @ to add files or folders':'Ask about this selection…  Type @ to add files or folders'):activePane&&attachedImages.length?(attachedImages.length>1?'Ask about these images…  Type @ to add files or folders':'Ask about this image…  Type @ to add files or folders'):activePane&&visibleFolders.length?(visibleFolders.length>1?'Ask about these folders…  Type @ to add more':'Ask about this folder…  Type @ to add more'):'Ask for a part or a change…  Type @ to add files or folders'} value={draft} items={mentionItems} commands={chatCommands} workspace={mentionWorkspace} openModels={openMentionModels} onValueChange={value=>setDraft(chatId,value)} onPaste={event=>{
                const text=event.clipboardData.getData('text/plain');
                const pasted=[...event.clipboardData.files].filter(item=>item.type.startsWith('image/'));
                if(!text&&pasted.length){event.preventDefault();attachImages(pasted);}
              }} onFocus={()=>{setPanel('assistant');if(chatId!==activeChatId&&chatId!=='new')void changeChat('select',chatId);}} onKeyDown={event=>{if(event.key==='Tab'&&event.shiftKey&&!planUnavailable){event.preventDefault();toggleMode();return;}if(event.key==='Enter'&&!event.shiftKey&&!event.nativeEvent.isComposing){event.preventDefault();setPanel('assistant');void sendPrompt(undefined,chatId==='new'?undefined:chatId);}}}/>
<div className="composer-actions"><div className="composer-options">
                {!planUnavailable&&<button type="button" className={`composer-mode is-${mode}`} aria-label={`Mode: ${mode==='plan'?'Plan':'Build'}`} title={`${mode==='plan'?'Plan mode: the assistant plans with you and changes nothing. Click to switch to Build.':'Build mode: the assistant changes the model. Click to switch to Plan.'} (${MAC?'⇧Tab':'Shift+Tab'})`} onClick={toggleMode}><Icon name={mode==='plan'?'tests':'cube'} size={13}/>{mode==='plan'?'Plan':'Build'}</button>}
                <SearchableModelSelect className="composer-model" ariaLabel="Assistant model" value={savedModel} options={composerModelOptions} placeholder={savedBackendIsDirect?'Choose a model':composerDefaultLabel} loading={!!savedBackend&&savedBackend!=='cadpad_cloud'&&agentCatalog?.backend!==savedBackend} disabled={savingProvider} locked={!savedBackend||agentSending||agentWorking} onSettings={()=>setProviderOpen(true)} onChange={value=>void saveProvider(value)}/>
                {gauge&&<span className={`composer-tokens${gauge.level}`} title={gauge.title}>{gauge.label}</span>}
              </div>{live||planRunning?<div className="composer-send-actions">{!!draft.trim()&&<button className="send-prompt" title="Send message" aria-label="Send message" disabled={!project||chatBusy||savingProvider} type="submit"><Icon name="arrowUp" size={18}/></button>}<button className="send-prompt" title="Stop assistant" aria-label="Stop assistant" disabled={stoppingHere||turn?.state==='cancelling'} type="button" onClick={()=>void stopChat(chatId)}><span className="stop-glyph" aria-hidden="true"/></button></div>:<button className="send-prompt" title="Send message" aria-label="Send message" disabled={!project||!draft.trim()||chatBusy||savingProvider} type="submit"><Icon name="arrowUp" size={18}/></button>}</div></div></form>
            </div>;
          }}
        />
        {!!imageDropDepth&&<div className="assistant-image-drop" aria-hidden="true">Drop images to attach</div>}
      </aside>);
  const externalReview=(<>{(host?.chrome||externalReviewOpen)&&<ExternalChangesPanel changes={external?.changed?external.changes:{}} conflicts={external?.changed?external.conflicts:[]} resolutions={externalResolutions} reloadFailed={externalReloadFailed} busy={working||agentSending||agentWorking} onResolve={(path,value)=>setExternalResolutions(values=>({...values,[path]:value}))} onClose={()=>{if(host)host.closeChanges();else setExternalReviewOpen(false);}} onReload={()=>{void reloadExternal();}}/>}</>);
  const [migrationState,setMigrationState]=useState<{scan:LegacyProjectScan;stage:MigrationStage}|null>(null);
  const [migrationBusy,setMigrationBusy]=useState(false);
  const [migrationError,setMigrationError]=useState('');
  const migrationPrompted=useRef(new Set<string>());
  useEffect(()=>{
    const workspaceId=project?.workspace_id;
    if(!workspaceId||(host&&!host.chrome)||chatBusy)return;
    let pending:string|null=null;
    try{pending=window.sessionStorage.getItem(`cadpad.pending-migration:${workspaceId}`);}catch{}
    if(pending){
      const key=`cadpad.pending-migration:${workspaceId}`;
      let parsed:{prompt:string;display:string};
      try{parsed=JSON.parse(pending);}catch{
        try{window.sessionStorage.removeItem(key);}catch{}
        return;
      }
      setPanel('assistant');
      // A freshly opened project is still loading its chat book and agent settings; sendPrompt
      // rejects silently until then, and those guards are refs that never re-run this effect.
      let active=true,timer=0;
      const started=Date.now();
      const attempt=()=>{
        if(!active)return;
        const ready=!agentConfigPending.current&&!chatChangePending.current&&!!currentProject.current&&!!chatScope();
        if(!ready){
          if(Date.now()-started>20000){
            try{window.sessionStorage.removeItem(key);}catch{}
            setError('Could not start the migration chat. Send the migration request from the Assistant panel.');
            return;
          }
          timer=window.setTimeout(attempt,200);
          return;
        }
        try{window.sessionStorage.removeItem(key);}catch{}
        // Start failures surface their own error (and open provider settings when unconfigured).
        void sendPrompt(parsed.prompt,undefined,undefined,undefined,undefined,{display:parsed.display});
      };
      attempt();
      return ()=>{active=false;window.clearTimeout(timer);};
    }
    if(migrationPrompted.current.has(workspaceId))return;
    let active=true;
    void invoke<LegacyProjectScan>('scan_legacy_project',{workspace:workspaceId}).then(scan=>{
      if(!active||!scan.has_legacy_python||scan.native_files.length>0||scan.project_name==='native'||/^native-\d+$/.test(scan.project_name))return;
      migrationPrompted.current.add(workspaceId);
      try{if(window.localStorage.getItem(`cadpad.migration.dismissed:${scan.directory}`))return;}catch{}
      setMigrationError('');
      setMigrationState({scan,stage:'onboarding'});
    }).catch(()=>{});
    return ()=>{active=false;};
  },[project?.workspace_id,host?.chrome,chatBusy]);
  async function openMigrationPlan(){
    const workspaceId=project?.workspace_id;
    if(!workspaceId)return;
    setMigrationError('');
    try{
      const scan=await invoke<LegacyProjectScan>('scan_legacy_project',{workspace:workspaceId});
      setMigrationState({scan,stage:'plan'});
    }catch(error){
      setPanel('assistant');
      setError(message(error));
    }
  }
  function dismissMigration(){
    if(migrationBusy)return;
    if(migrationState?.stage==='onboarding'){
      try{window.localStorage.setItem(`cadpad.migration.dismissed:${migrationState.scan.directory}`,'1');}catch{}
    }
    setMigrationState(null);
    setMigrationError('');
  }
  async function startMigration({selectedPaths,destination,instructions}:{selectedPaths:string[];destination:MigrationDestination;instructions:string}){
    const workspaceId=project?.workspace_id;
    if(!workspaceId||!migrationState)return;
    const {scan}=migrationState;
    setMigrationBusy(true);
    setMigrationError('');
    try{
      const display=`Migrate ${selectedPaths.length} legacy Python ${selectedPaths.length===1?'model':'models'} to native .cadpad`;
      if(destination==='copy'){
        const prepared=await invoke<{source_workspace_id:string;target_project:Project;scan:LegacyProjectScan}>('prepare_migration_project',{workspace:workspaceId});
        const prompt=buildMigrationPrompt({
          scan:prepared.scan,
          selectedPaths,
          sourceWorkspaceId:prepared.source_workspace_id,
          targetWorkspaceId:prepared.target_project.workspace_id,
          destination,
          instructions,
        });
        try{
          window.sessionStorage.setItem(`cadpad.pending-migration:${prepared.target_project.workspace_id}`,JSON.stringify({prompt,display}));
        }catch{}
        setMigrationState(null);
        setPanel('assistant');
        if(hostRef.current){hostRef.current.onOpen(prepared.target_project,{replace:true});}
        else{adopt(prepared.target_project);assignJob(prepared.target_project.workspace_id,null);}
      }else{
        const prompt=buildMigrationPrompt({
          scan,
          selectedPaths,
          sourceWorkspaceId:workspaceId,
          targetWorkspaceId:workspaceId,
          destination,
          instructions,
        });
        setMigrationState(null);
        setPanel('assistant');
        await sendPrompt(prompt,undefined,undefined,undefined,undefined,{display});
      }
    }catch(error){
      setMigrationError(message(error));
    }finally{
      setMigrationBusy(false);
    }
  }
  const restoreDialog=(pendingRestore&&<ConfirmDialog title="Revert changes?" message={`Revert the model changes this chat made from this message on? Changes from other chats and your own edits are kept. This message and all later replies will be removed.${componentNote('reverts',componentsFrom(pendingRestore.chatId,pendingRestore.index))}`} confirmLabel={restoringMessage?'Reverting…':'Revert'} busy={restoringMessage} onConfirm={()=>void confirmMessageRestore()} onCancel={()=>{if(!restoringMessage)setPendingRestore(null);}}/>)
    ||(revertConflict&&<ConfirmDialog title={revertConflict.keep?'Can’t undo these changes':'Changes overlap'} message={revertConflict.keep?`${revertConflict.text} Keep the model as it is and send the edited message?`:`${revertConflict.text} Restore the whole model to its state before this message instead? That also removes the later changes.${componentNote('restores',revertConflict.components)}`} confirmLabel={revertConflict.keep?(resolvingConflict?'Sending…':'Keep and send'):resolvingConflict?'Restoring…':'Restore everything'} busy={resolvingConflict} onConfirm={()=>void confirmRevertConflict()} onCancel={()=>{if(!resolvingConflict)setRevertConflict(null);}}/>);
  const exportCurrent=host?.focusModelEntry??host?.modelEntry??project?.model_entry??undefined;
  const publishDialog=publishTarget&&<PublishDialog target={publishTarget} signedIn={cloudSettings?cloudSettings.configured:null} signingIn={signingInCloud} onSignIn={()=>void signInCloud()} onClose={()=>setPublishTarget(null)}/>;
  const canvasParts=exportOpen&&displayProject&&canvasSelection&&canvasSelection!==exportedCanvasSelection.current
    ?[...new Set(canvasSelection
      .filter(entity=>entity.revision===displayProject.revision&&displayProject.model.parts.some(part=>part.instance_id===entity.instance_id))
      .map(entity=>entity.instance_id))]
    :undefined;
  const exportDialog=project?<ExportDialog open={exportOpen} workspace={project.workspace_id} revision={project.revision} currentEntry={exportCurrent?.entry} currentBuilder={exportCurrent?.builder} canvasParts={canvasParts} initialFormat={exportPreset} seed={exportSeed} busy={exportBusy} cancelling={exportCancelling} status={exportStatusText} progress={exportProgress} failure={exportFailure} loadParts={loadExportParts} onClose={()=>{if(!exportBusy){setExportFailure('');setExportSeed(undefined);setExportOpen(false);}}} onCancelExport={requestExportCancel} onExport={exportSelection}/>:null;
  const cloudDialog=cloudChoice?<CloudVariantsDialog key={cloudChoice.token} image={cloudChoice.image} preparing={cloudChoice.preparing} variants={cloudChoice.variants} failure={cloudChoice.failure} projectName={project?.project_directory?(project.name||'this project'):undefined} folders={folderOptions} takenPaths={projectPaths} defaultName={cloudChoice.image?.name??'generated-model'} busy={cloudChoice.creating} onClose={()=>{if(!cloudChoice.creating)closeCloudChoice();}} onCreate={(variant,destination,feedback)=>void createFromCloudChoice(variant,destination,feedback)} onNone={noneFitCloudChoice}/>:null;
  const quickModel=project&&<QuickModelSelector open={quickModelOpen} workspace={project.workspace_id} revision={project.revision} historyWorkspace={host?.projectWorkspace} activeEntry={(host?.focusModelEntry??host?.modelEntry)?.entry} activeBuilder={(host?.focusModelEntry??host?.modelEntry)?.builder} busy={modelPickerBusy} onClose={()=>setQuickModelOpen(false)} onRevealFolder={path=>{setPanel('model');setRevealFolder({path});}} onChoose={(entry,builder,part)=>{
    requestPartFocus(part?.length?{project:host?.projectWorkspace||project.workspace_id,entry,instances:part}:null);
    void openModelEntry(entry,builder);
  }}/>;
  const dialogs=(<>{error&&<AppAlert message={error} active={!host||host.active||host.chrome} onDismiss={()=>setError('')}/>}{(!host||host.active)&&(exportMessage?<Toast message={exportMessage}/>:notice&&<Toast message={notice} onDismiss={()=>setNotice('')}/>)}</>);
  const migrationDialog=(migrationState&&<MigrationAssistant scan={migrationState.scan} initialStage={migrationState.stage} busy={migrationBusy} error={migrationError} onDismiss={dismissMigration} onStartMigration={options=>void startMigration(options)}/>);
  const providerDialog=(<><SettingsDialog
      open={providerOpen}
      dialogRef={settingsDialog}
      agentBackend={agentBackend}
      modelId={modelId}
      apiKey={apiKey}
      savingProvider={savingProvider}
      cleaningCache={cleaningCache}
      trashCount={trashCount}
      providerSettings={providerSettings}
      cloudSettings={cloudSettings}
      cloudAccount={cloudAccount}
      cloudDevices={cloudDevices}
      cloudDevicesLoading={cloudDevicesLoading}
      revokingDeviceId={revokingDeviceId}
      signingInCloud={signingInCloud}
      mcpSettings={mcpSettings}
      models={agentModels}
      onClose={()=>setProviderOpen(false)}
      onBackend={value=>{setAgentBackend(value);setModelId('');}}
      onModel={setModelId}
      onApiKey={setApiKey}
      onSave={()=>void saveProvider()}
      onSaveTurnTimeout={saveAgentTurnTimeout}
      onSaveMaxReplyTokens={saveAgentMaxReplyTokens}
      onForgetKey={()=>invoke('forget_agent_key').then(()=>{if(providerSettings)setProviderSettings({...providerSettings,configured:false});setApiKey('');}).catch(e=>setError(message(e)))}
      onSignInCloud={()=>void signInCloud()}
      onForgetCloudKey={()=>void signOutCloud()}
      onRevokeDevice={device=>void revokeCloudDevice(device)}
      onRecheck={()=>invoke<AgentSettings>('agent_settings').then(setProviderSettings).catch(error=>setError(message(error)))}
      onCleanCache={()=>void cleanCache()}
      onEmptyTrash={()=>setConfirmTrash(true)}
      onExternalOpen={setSettingsOpen}
      onDisconnect={sessionId=>invoke('disconnect_external',{sessionId}).catch(e=>setError(message(e)))}
      onError={setError}
    />{confirmTrash&&<ConfirmDialog title="Empty trash?" message={`${trashCount===1?'1 deleted model':`${trashCount} deleted models`} in this project will be removed for good. This can’t be undone.`} confirmLabel={emptyingTrash?'Emptying…':'Empty trash'} busy={emptyingTrash} onConfirm={()=>void emptyTrash()} onCancel={()=>setConfirmTrash(false)}/>}</>);
  if(host)return <>
    {host.chrome&&createPortal(headerBar,host.header)}
    {host.chrome&&createPortal(activityRail,host.rail)}
    {host.chrome&&createPortal(noticesPanel,host.notices)}
    {host.chrome&&createPortal(modelPanel,host.tools.model)}
    {host.chrome&&createPortal(requirementsPanel,host.tools.test,'test')}
    {host.chrome&&createPortal(imagePanel,host.tools.image,'image')}
    {host.chrome&&createPortal(assistantPanel,host.tools.assistant)}
    {host.chrome&&exportDialog}{publishDialog}
    {host.chrome&&cloudDialog}
    {host.chrome&&deletionToast}
    {host.chrome&&exportNote&&createPortal(<Toast message={exportNote} onDismiss={()=>setExportNote('')}/>,document.body)}
    {host.chrome&&host.status&&createPortal(statusIndicator,host.status)}
    {host.active&&host.visible&&host.status&&createPortal(modelStatus,host.status)}
    {canvasPanel}{host.chrome&&createPortal(externalReview,host.changes)}{planTabs.map(tab=>createPortal(<ChatLinks.Provider value={chatLinks}>{tab.plan?<PlanDocument planId={tab.planId} messages={tab.messages} {...planProps(tab.chatId,tab.plan)} {...planDocumentProps(tab.chatId,tab.plan)}/>:<section className="plan-page" aria-label="Plan document"><p className="muted">This plan’s chat is not open. Open the chat to see the plan again.</p></section>}</ChatLinks.Provider>,tab.host,tab.planId))}{host.active&&dialogs}{host.chrome&&quickModel}{host.active&&importSetup&&createPortal(importSetup,document.body)}
    {/* Shared chrome can outlive the canvas tab that owns its settings. */}
    {(host.active||host.chrome)&&createPortal(restoreDialog,document.body)}
    {(host.active||host.chrome)&&createPortal(providerDialog,document.body)}
    {(host.active||host.chrome)&&migrationDialog&&createPortal(migrationDialog,document.body)}
  </>;
  return <div className={`app ${MAC?'macos':''}`} style={{'--model-width':`${panelSizes.model}px`,'--assistant-width':`${panelSizes.assistant}px`,'--motion-width':`${panelSizes.motion}px`} as React.CSSProperties}>
    {headerBar}
    <main>
      {activityRail}
      <div className="workbench">
        {noticesPanel}
        <div className="workbench-body">
          {modelPanel}
          {motionPanel('test')}
          <div className="canvas-stack">
            {canvasPanel}

          </div>
        </div>
      </div>
      {assistantPanel}
    </main>
    <StatusBar>{statusIndicator}{modelStatus}</StatusBar>
    {externalReview}{dialogs}{quickModel}{exportDialog}{publishDialog}{cloudDialog}{deletionToast}{exportNote&&<Toast message={exportNote} onDismiss={()=>setExportNote('')}/>}{restoreDialog}{providerDialog}{migrationDialog}
  </div>;
}
