import {MAC} from './shortcuts';
import React,{useEffect,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Icon} from './ui';
import {ConfirmDialog} from './confirm-dialog';
import {indexedModels,loadSourceIndex,modelCaption,useSourceCatalogEpoch} from './source-catalog';
import {RequirementComposer,type ComposerHandle,type RequirementPart} from './requirement-composer';
import {faceLabel,faceLetters,geometryOf,mentionedModels,parseTokens,relabelFaces,withFaceIds} from './requirement-tokens';
import {encodeReferenceImage,type AttachedImage} from './reference-image';
import './requirements.css';
import {useRequirementCatalog} from './requirement-catalog';
import {ChipText,RequirementCard,RunButton,StatusIcon,type CardActions} from './requirement-cards';
import {RequirementReplayPanel,type DraftPreviewReply,type RequirementReplay} from './requirement-replay';
import {pairText,readResult,sliceScalars,reviewHashes,statusRank,statusOf,type RequirementInfo} from './requirement-review';
import {MAX_REFERENCES,type FacePickCanvas,type RequirementFace} from './session-host';
import {referenceLetter,sameEntity,type SelectionMode} from '@cadpad/viewer';
import {ChipPreviewWorkspace} from './chip-preview';
import {StlThumbnail} from './stl-thumbnail';
import {thumbnailPath} from './model-thumbnail';


/** The horizontal middle of the model canvas area while `active`, so a banner centers over the models, not the window. */
function useCanvasCenter(active:boolean){
  const [center,setCenter]=useState<number|null>(null);
  useLayoutEffect(()=>{
    if(!active){setCenter(null);return;}
    const stack=document.querySelector<HTMLElement>('.canvas-stack');
    if(!stack){setCenter(null);return;}
    const measure=()=>{const rect=stack.getBoundingClientRect();setCenter(rect.width>0?rect.left+rect.width/2:null);};
    measure();
    const observer=new ResizeObserver(measure);observer.observe(stack);
    window.addEventListener('resize',measure);
    return()=>{observer.disconnect();window.removeEventListener('resize',measure);};
  },[active]);
  return center;
}

export type RequirementModel={model:ModelRef;label:string;detail?:string};
export type ModelRef={entry:string;builder:string};
type ProjectPartsReply={model?:{parts?:{name?:string;source?:{file?:string};builder_function?:string}[]}};
const sameModel=(a?:ModelRef|null,b?:ModelRef|null)=>{const key=(model?:ModelRef|null)=>model?JSON.stringify([model.entry,model.builder]):'';return key(a)===key(b);};
/** Same choices as the canvas Pick menu, in the same order. */
const PICK_KINDS:{mode:SelectionMode;menu:string;button:string;noun:string;plural:string}[]=[
  {mode:'face',menu:'Pick Faces',button:'Pick faces',noun:'face',plural:'faces'},
  {mode:'edge',menu:'Pick Edges',button:'Pick edges',noun:'edge',plural:'edges'},
  {mode:'part',menu:'Pick Objects',button:'Pick objects',noun:'object',plural:'objects'},
];
const pickKindOf=(mode:SelectionMode)=>PICK_KINDS.find(item=>item.mode===mode)??PICK_KINDS[0];
/** Place the kind menu in the viewport. The setup dialog clips overflow, and the control sits on its bottom edge. */
function placePickMenu(anchor:HTMLElement){
  const rect=anchor.getBoundingClientRect();
  const margin=8,gap=4,width=Math.max(148,rect.width);
  const estimated=8+PICK_KINDS.length*29;
  const spaceBelow=window.innerHeight-rect.bottom-gap-margin;
  const spaceAbove=rect.top-gap-margin;
  const openUp=spaceBelow<estimated&&spaceAbove>spaceBelow;
  const maxHeight=Math.max(40,openUp?spaceAbove:spaceBelow);
  const height=Math.min(estimated,maxHeight);
  const top=Math.max(margin,Math.min(openUp?rect.top-gap-height:rect.bottom+gap,window.innerHeight-margin-height));
  const left=Math.max(margin,Math.min(rect.left,window.innerWidth-margin-width));
  return {top,left,width,maxHeight};
}
/**
 * Placeholder row where the requirement will appear once the assistant saves
 * it. The sentence is the row. One short status shares the line with the
 * reply actions, the same way an approved requirement keeps its tools beside its summary.
 */
function PendingRequirement({text,agentBusy,editing,onOpenAssistant,onDiscard}:{text:string;agentBusy:boolean;editing?:boolean;onOpenAssistant?:()=>void;onDiscard?:()=>void}){
  const status=agentBusy?(editing?'Updating checks…':'Preparing checks…'):'Waiting for your reply';
  return <article className={`rq-card rq-pending rq-test is-${agentBusy?'running':'queued'}`} aria-busy={agentBusy} aria-label={`Pending requirement: ${status}`}>
    <div className="rq-test-row">
      <div className="rq-pending-main">
        <StatusIcon state={agentBusy?'running':'queued'} label={status}/>
        <p className="rq-pending-text"><ChipText raw={text}/></p>
      </div>
    </div>
    <div className="rq-pending-foot" role="status">
      <span className="rq-test-sub">{agentBusy?<span className="thinking-label">{status}</span>:<span className="rq-pending-wait">{status}</span>}</span>
      {!agentBusy&&(onOpenAssistant||onDiscard)&&<div className="rq-pending-actions">
        {onOpenAssistant&&<button type="button" className="rq-mini" onClick={onOpenAssistant} title="Open Assistant to reply">Reply</button>}
        {onDiscard&&<button type="button" className="rq-mini" onClick={onDiscard} title="Show the requirement as it was">Keep original</button>}
      </div>}
    </div>
    {agentBusy&&<div className="rq-pending-bar" aria-hidden="true"><span/></div>}
  </article>;
}
/** What changes when the assistant saves a new draft of a requirement. */
/** A preview stays open only while the draft it shows is the one under review. */
const previewKey=(info:RequirementInfo)=>`${info.id}|${info.draft_hashes?.plan??''}|${info.draft_hashes?.manifest??''}`;
const draftSignature=(info:RequirementInfo)=>`${info.draft_hash??''}|${info.approval??''}|${info.text}`;
type PendingDraft={id:number;text:string;
  /** An edit of this saved requirement: it shows as pending until its draft changes from `baseline`. */
  editOf?:string;baseline?:string;
  /** Set once the assistant accepted the request; `chatId` may be empty if the reply named no chat. */
  started?:boolean;chatId?:string};
const errorText=(value:unknown)=>value instanceof Error?value.message:typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):String(value);

/** Models listed in the project's source catalog (the Explorer's Models section). */
export function useProjectModels(workspace?:string,revision?:string):RequirementModel[]{
  const epoch=useSourceCatalogEpoch();
  const [models,setModels]=useState<RequirementModel[]>([]);
  useEffect(()=>{
    if(!workspace||!revision){setModels([]);return;}
    let active=true;
    loadSourceIndex(undefined,workspace,revision).then(index=>{
      if(!active)return;
      const next=indexedModels(index.files).map(({file,builder})=>({model:{entry:file.path,builder:builder.id},label:modelCaption(builder),detail:file.path}));
      setModels(current=>JSON.stringify(current)===JSON.stringify(next)?current:next);
    }).catch(()=>{if(active)setModels([]);});
    return()=>{active=false;};
  },[workspace,revision,epoch]);
  return models;
}

/**
 * Project requirements. One catalog per project; each requirement checks one model.
 * Lives in the shared sidebar, independent of the focused tab: models without a tab are
 * prepared in the background to run, and replay opens a separate temporary view.
 */
export function Requirements({project,projectRunnable,models,focusedModel,faceCanvas,faceCanvases=faceCanvas?[faceCanvas]:[],facePickWaiting=false,modelViews,onCreate,onEdit,onChanged,onAsk,onOpenAssistant,agentBusy=false,busyChats=[],catalog:sharedCatalog}:{
  /** Workspace that owns the catalog (project root, or a standalone design). */
  project:string;
  /** The project workspace is itself a design that unassigned requirements can run on. */
  projectRunnable:boolean;
  models:RequirementModel[];
  focusedModel?:ModelRef|null;
  faceCanvas?:FacePickCanvas;
  /** Every visible model canvas; one picking session spans them all, so faces of several models go in at once. */
  faceCanvases?:FacePickCanvas[];
  /** No canvas can take a pick yet because a model is still loading. */
  facePickWaiting?:boolean;
  modelViews:()=>{entry:string;builder:string;workspace:string}[];
  /** `model` is the single target for now (first mention, else the focused model); `mentioned` lists every model the text mentions. */
  /** Resolves with the chat the assistant drafts it in, so several can be drafted at once. */
  onCreate:(intent:string,model:ModelRef|null,mentioned:ModelRef[],image?:string,faces?:RequirementFace[])=>Promise<string|undefined|void>|void;
  onEdit?:(id:string,intent:string,model:ModelRef|null,mentioned:ModelRef[],faces?:RequirementFace[])=>Promise<unknown>|void;
  onChanged:()=>void;
  /** Send a message to the assistant (answers, allowance drafts, rule removal). `mentioned` models are prepared first. */
  onAsk?:(request:string,mentioned:ModelRef[])=>Promise<void>|void;
  /** Open the Assistant, at `chatId` when given. */
  onOpenAssistant?:(chatId?:string)=>void;
  /** Busy state of the open chat; only edits wait for it. */
  agentBusy?:boolean;
  /** Chats with an assistant turn in progress. */
  busyChats?:string[];
  catalog?:ReturnType<typeof useRequirementCatalog>;
}){
  const ownCatalog=useRequirementCatalog(sharedCatalog?undefined:project);
  const catalog=sharedCatalog??ownCatalog;
  const sourceCatalogEpoch=useSourceCatalogEpoch();
  const [partSuggestions,setPartSuggestions]=useState<RequirementPart[]>([]);
  const [error,setError]=useState('');
  const [pendingDelete,setPendingDelete]=useState<RequirementInfo|null>(null);
  const [requirementReplay,setRequirementReplay]=useState<RequirementReplay|null>(null);
  const [creating,setCreating]=useState(false),[intent,setIntent]=useState(''),[target,setTarget]=useState(''),[editing,setEditing]=useState<string|null>(null);
  /** Face lookup and handing the text to the assistant, while the editor stays open. */
  const [submitting,setSubmitting]=useState(false);
  const [submitError,setSubmitError]=useState('');
  const submittingRef=useRef(false);
  /** New requirements the assistant is drafting, each in its own chat. */
  const [pendings,setPendings]=useState<PendingDraft[]>([]);
  const pendingSeq=useRef(0);
  const [image,setImage]=useState<AttachedImage|null>(null);
  const [imageError,setImageError]=useState('');
  const [encodingImage,setEncodingImage]=useState(false);
  const [imageDropDepth,setImageDropDepth]=useState(0);
  const imageRequest=useRef(0);
  /** Faces picked on the canvas; only those whose chip is still in the text go with the request. */
  const [faces,setFaces]=useState<RequirementFace[]>([]);
  const liveFaces=faces.filter(face=>faceLetters(intent).includes(face.letter));
  const [picking,setPicking]=useState(false);
  /** What a click selects once Pick is pressed. Faces, matching the canvas default. */
  const [pickMode,setPickMode]=useState<SelectionMode>('face');
  const [pickMenu,setPickMenu]=useState(false);
  const pickKindRef=useRef<HTMLDivElement>(null);
  const pickKindButton=useRef<HTMLButtonElement>(null);
  const pickMenuNode=useRef<HTMLDivElement>(null);
  const [menuBox,setMenuBox]=useState<ReturnType<typeof placePickMenu>|null>(null);
  const pickKind=pickKindOf(pickMode);
  const pickBlockedReason=facePickWaiting?'The model is still loading in the canvas. You can pick once it is visible.':`Open a model in the canvas to pick ${pickKind.noun==='face'?'a':'an'} ${pickKind.noun}.`;
  const pickCenter=useCanvasCenter(picking);
  const [faceError,setFaceError]=useState('');
  /** The live picking session: faces so far, free letters, the kind of click, and the canvases it runs on. */
  const facePick=useRef<{selected:RequirementFace[];foreign:string[];mode:SelectionMode;canvases:Map<string,()=>void>}|null>(null);
  const composer=useRef<ComposerHandle|null>(null);
  /** The faces in the text when picking began, to tell which chips to add or take out when it ends. */
  const pickStart=useRef<RequirementFace[]|null>(null);
  const autoStartPick=useRef(false);
  const repickLetters=useRef<string[]>([]);
  const resumeEditor=useRef<{editor:HTMLElement;caret:{node:Node;offset:number}|null}|null>(null);

  useLayoutEffect(()=>{
    if(picking)return;
    const resume=resumeEditor.current,before=pickStart.current;
    resumeEditor.current=null;pickStart.current=null;
    let range:Range|null=null;
    if(resume?.editor.isConnected){
      resume.editor.focus();
      if(resume.caret&&resume.editor.contains(resume.caret.node)){
        const {node,offset}=resume.caret;
        const length=node.nodeType===Node.TEXT_NODE?(node.textContent??'').length:node.childNodes.length;
        range=document.createRange();range.setStart(node,Math.min(offset,length));range.collapse(true);
      }
    }
    if(!before)return;
    // Picked faces become chips where the caret was; faces clicked off lose theirs.
    const added=faces.filter(face=>!before.includes(face)),removed=before.filter(face=>!faces.includes(face));
    composer.current?.insertFaces(added.map(face=>({letter:face.letter,part:face.part,geometry:geometryOf(face.entity_id),label:faceLabel(face.model,face.part),model:face.model})),range);
    composer.current?.removeFaces(removed.map(face=>face.letter));
    repickLetters.current=[];
  },[picking]);

  function finishFacePicking(){
    const session=facePick.current;facePick.current=null;
    for(const stop of session?.canvases.values()??[])stop();
    setPicking(false);
  }
  const canvasKey=(canvas:FacePickCanvas)=>`${canvas.workspace}@${canvas.revision}`;
  /** Start picking on canvases the session isn't on yet and leave ones no longer shown; false when none could start. */
  function syncFaceCanvases(){
    const session=facePick.current;if(!session)return false;
    const shown=new Map(faceCanvases.map(canvas=>[canvasKey(canvas),canvas]));
    for(const [key,stop] of session.canvases)if(!shown.has(key)){stop();session.canvases.delete(key);}
    for(const [key,canvas] of shown){
      if(session.canvases.has(key))continue;
      const stop=canvas.begin(session.selected,(entity,part,keepPicking)=>{
        if(facePick.current!==session)return session.selected;
        const nextLetter=()=>{
          const replacing=repickLetters.current.find(letter=>!session.selected.some(face=>face.letter===letter));
          if(replacing)return replacing;
          for(let index=0;;index++){
            const letter=referenceLetter(index);
            if(!session.foreign.includes(letter)&&!session.selected.some(face=>face.letter===letter))return letter;
          }
        };
        const existing=session.selected.find(face=>face.workspace_id===canvas.workspace&&sameEntity(face,entity));
        if(existing)session.selected=session.selected.filter(face=>face!==existing);
        else if(session.selected.length<MAX_REFERENCES)session.selected=[...session.selected,{...entity,workspace_id:canvas.workspace,part,letter:nextLetter(),...(canvas.model?{model:canvas.model}:{})}];
        setFaces(session.selected);
        if(!keepPicking)finishFacePicking();
        return session.selected;
      },session.mode);
      if(stop)session.canvases.set(key,stop);
    }
    return session.canvases.size>0;
  }
  function startFacePicking(){
    if(!faceCanvases.length)return;
    const editor=document.getElementById('test-intent'),selection=window.getSelection();
    const node=selection?.focusNode;
    if(editor){
      const caret=document.activeElement===editor&&selection&&node&&editor.contains(node)?{node,offset:selection.focusOffset}:null;
      resumeEditor.current={editor,caret};
    }
    setPickMenu(false);
    const start=liveFaces;
    // Letters already in the text that no picked face owns (an earlier draft's) stay taken.
    const foreign=faceLetters(intent).filter(letter=>!start.some(face=>face.letter===letter));
    facePick.current={selected:start,foreign,mode:pickMode,canvases:new Map()};
    if(!syncFaceCanvases()){facePick.current=null;setFaceError('The canvas is still loading. Try again when the model is visible.');return;}
    pickStart.current=start;
    setFaces(start);setFaceError('');setPicking(true);
  }
  useEffect(()=>()=>{
    const session=facePick.current;facePick.current=null;
    for(const stop of session?.canvases.values()??[])stop();
  },[]);
  // Switching tabs or splitting the canvas while picking carries the session to whatever models are shown.
  const canvasKeys=faceCanvases.map(canvasKey).join('|');
  useEffect(()=>{if(facePick.current)syncFaceCanvases();},[canvasKeys]);
  useEffect(()=>{
    if(!creating||!autoStartPick.current)return;
    autoStartPick.current=false;
    if(faceCanvases.length)startFacePicking();
  },[creating]);

  function closeSetup(){
    setPickMenu(false);
    finishFacePicking();
    resumeEditor.current=null;
    pickStart.current=null;
    repickLetters.current=[];
    setFaces([]);setFaceError('');
    imageRequest.current++;
    setImage(null);
    setImageError('');
    setEncodingImage(false);
    setImageDropDepth(0);
    setCreating(false);
    setSubmitting(false);
    setSubmitError('');
  }

  async function imageDrag(event:React.DragEvent,phase:'enter'|'over'|'leave'|'drop'){
    if(editing||!event.dataTransfer.types.includes('Files'))return;
    event.preventDefault();
    event.stopPropagation();
    if(phase==='over'){event.dataTransfer.dropEffect='copy';return;}
    if(phase==='enter'){setImageDropDepth(depth=>depth+1);return;}
    if(phase==='leave'){setImageDropDepth(depth=>Math.max(0,depth-1));return;}
    setImageDropDepth(0);

    const request=++imageRequest.current;
    const file=[...event.dataTransfer.files].find(item=>item.type.startsWith('image/'));
    if(!file){setEncodingImage(false);setImageError('Drop an image file to attach it to the requirement.');return;}
    setImageError('');
    setEncodingImage(true);
    try{
      const attachment=await encodeReferenceImage(file);
      if(request===imageRequest.current)setImage(attachment);
    }catch(error){
      if(request===imageRequest.current)setImageError(errorText(error));
    }finally{
      if(request===imageRequest.current)setEncodingImage(false);
    }
  }

  const [existingOpen,setExistingOpen]=useState(true);
  const [draftsOpen,setDraftsOpen]=useState(true);
  const replayRequest=useRef(0);
  useEffect(()=>{setRequirementReplay(null);return()=>{replayRequest.current++;};},[project]);
  useEffect(()=>{
    let active=true;
    invoke<ProjectPartsReply>('project',{workspace:project}).then(reply=>{
      if(!active)return;
      const parts:RequirementPart[]=[];
      for(const part of reply.model?.parts??[]){
        if(!part.name)continue;
        const entry=part.source?.file;
        const builder=part.builder_function;
        const owners=entry?models.filter(item=>item.model.entry===entry):[];
        const owner=(builder?owners.find(item=>item.model.builder===builder):undefined)
          ??(owners.length===1?owners[0]:undefined)
          ??(models.length===1?models[0]:undefined)
          ??(focusedModel?models.find(item=>sameModel(item.model,focusedModel)):undefined);
        if(owner)parts.push({model:owner.model,modelLabel:owner.label,name:part.name,detail:owner.detail});
      }
      const unique=[...new Map(parts.map(item=>[`${JSON.stringify([item.model.entry,item.model.builder])}:${item.name}`,item])).values()];
      setPartSuggestions(current=>JSON.stringify(current)===JSON.stringify(unique)?current:unique);
    }).catch(()=>{if(active)setPartSuggestions([]);});
    return()=>{active=false;};
  },[project,models,focusedModel,sourceCatalogEpoch]);
  const latest=useRef({modelViews,onChanged,project});latest.current={modelViews,onChanged,project};
  const reqs=catalog.requirements;
  const count=reqs.length;
  const choices:{key:string;model:ModelRef|null}[]=[
    ...models.map(item=>({key:JSON.stringify([item.model.entry,item.model.builder]),model:item.model})),
    ...(projectRunnable?[{key:'',model:null}]:[]),
  ];
  const mentionedRefs=(text:string)=>mentionedModels(text).filter(ref=>models.some(item=>sameModel(item.model,ref))) as ModelRef[];
  const requirementWorkspace=(info:RequirementInfo)=>{
    const mentioned=mentionedRefs(info.text);
    const candidates=mentioned.length?mentioned:[focusedModel];
    return latest.current.modelViews().find(view=>candidates.some(model=>sameModel(model,view)))?.workspace??project;
  };
  /** Open (or move within) the draft preview: a planned state of one check, nothing measured. */
  const openPreview=async(info:RequirementInfo,primitiveId?:string,state=0)=>{
    const hashes=reviewHashes(info);
    if(!hashes)throw new Error('The draft has no compiled checks to preview yet.');
    const token=++replayRequest.current,sourceProject=latest.current.project;
    const reply=await invoke<DraftPreviewReply>('requirement_draft_preview',{request:{
      workspace_id:requirementWorkspace(info),requirement_id:info.id,
      hashes:{requirement:hashes.requirement,manifest:hashes.manifest,plan:hashes.plan},
      ...(primitiveId?{primitive_id:primitiveId}:{}),state,
    }});
    const replay=reply.replay;
    if(token!==replayRequest.current||latest.current.project!==sourceProject){
      if(replay.view?.temporary)void invoke('close_requirement_replay',{workspace:replay.view.workspace}).catch(()=>{});
      return;
    }
    const lines=info.print?.lines??[];
    const claims=reply.claims.map(claim=>({...claim,label:lines.find(line=>line.claim&&(claim.id===line.claim||claim.id.startsWith(`${line.claim}.`)))?.text??claim.primitive.replaceAll('_',' ')}));
    const claim=claims.find(item=>item.id===replay.primitive_id);
    setRequirementReplay({...replay,title:info.name,primitive:claim?.primitive,stateLabel:claim?.states[replay.state_index],
      pair:{a:reply.pair[0],b:reply.pair[1]},
      preview:{key:previewKey(info),claims,pick:(id,next)=>openPreview(info,id,next)}});
  };
  const cardActions:CardActions={
    busy:catalog.busy,agentBusy,run:catalog.run,
    approve:info=>void catalog.approve(info,requirementWorkspace(info)).then(ok=>{if(ok)latest.current.onChanged();}),
    remove:info=>setPendingDelete(info),
    start:info=>catalog.enqueue([{id:info.id,workspace:requirementWorkspace(info)}]),
    queued:catalog.queued,dequeue:id=>catalog.dequeue(id),
    placementWorkspace:()=>project,refresh:()=>{catalog.refresh();latest.current.onChanged();},
    cancel:runId=>void catalog.cancelRun(runId),
    crossCheck:info=>catalog.crossCheck(info,requirementWorkspace(info)),
    ask:async(prompt,info)=>{if(!onAsk)throw new Error('The assistant is not available here.');await onAsk(prompt,mentionedRefs(info.text));},
    openAssistant:onOpenAssistant,
    editWording:info=>composeRequirement(info),
    pickFaceAgain:info=>{
      repickLetters.current=info.diagnostics.flatMap(item=>{
        if(item.code!=='E_FACE_UNIDENTIFIED'||!item.span)return [];
        return parseTokens(sliceScalars(info.text,...item.span)).flatMap(token=>token.kind==='face'?[token.letter]:[]);
      });
      autoStartPick.current=true;
      composeRequirement(info);
    },
    replay:async(info,primitiveId,worst,passed)=>{
      const token=++replayRequest.current,sourceProject=latest.current.project;
      const replay=await invoke<RequirementReplay>('requirement_replay',{
        workspace:requirementWorkspace(info),
        request:{requirement_id:info.id,primitive_id:primitiveId,state:worst.state},
      });
      if(token!==replayRequest.current||latest.current.project!==sourceProject){
        if(replay.view?.temporary)void invoke('close_requirement_replay',{workspace:replay.view.workspace}).catch(()=>{});
        return;
      }
      setRequirementReplay({...replay,title:info.name,worst,passed,primitive:readResult(info.last_result)?.primitives.find(item=>item.id===primitiveId)?.primitive,stateLabel:worst.state_label,pairLabel:pairText(worst.pair)});
    },
    preview:info=>openPreview(info),
  };
  // A draft preview closes once the draft it shows changes: it would no longer be what you review.
  useEffect(()=>{
    const preview=requirementReplay?.preview;
    if(!preview)return;
    const info=reqs.find(item=>item.id===requirementReplay!.requirement_id);
    if(!info||previewKey(info)!==preview.key)setRequirementReplay(null);
  },[reqs,requirementReplay]);
  // Test-runner view of the approved requirements: what Run all starts and the counts in the header.
  const runnable=reqs.filter(item=>item.approval==='approved'&&statusOf(item)!=='needs_review');
  const liveRun=catalog.run&&['queued','running','cancelling'].includes(catalog.run.state)?catalog.run:null;
  const anyRunning=!!liveRun||catalog.queued.length>0;
  const runAll=()=>catalog.enqueue(runnable.map(item=>({id:item.id,workspace:requirementWorkspace(item)})));
  const stopAll=()=>{catalog.dequeue();if(liveRun)void catalog.cancelRun(liveRun.id);};
  /** Edit wording of a requirement: the composer, seeded with its text (chips included), goes to the assistant as an edit. */
  function composeRequirement(info:RequirementInfo){
    const model=mentionedRefs(info.text)[0]??focusedModel??null;
    const fallback=choices.find(choice=>sameModel(choice.model,model))??choices[0];
    setEditing(info.id);setIntent(info.text);setTarget(fallback?.key??'');setCreating(true);
  }
  /** The focused canvas model is the default target; otherwise the first project model. */
  function preferredChoice(){
    return choices.find(choice=>sameModel(choice.model,focusedModel))??choices[0];
  }
  function compose(){
    const fallback=preferredChoice();
    setEditing(null);setIntent('');setTarget(fallback?.key??'');setCreating(true);
  }
  const canSubmit=!submitting&&!encodingImage&&!!intent.trim()&&!(editing&&agentBusy)&&intent.length<=4096&&!!pickTarget(intent);
  async function submit(event:React.FormEvent){
    event.preventDefault();
    if(!canSubmit||submittingRef.current)return;
    submittingRef.current=true;
    setPickMenu(false);
    setSubmitting(true);
    setSubmitError('');
    try{await prepare(intent.trim(),image?.data);}
    finally{submittingRef.current=false;setSubmitting(false);}
  }
  async function prepare(typed:string,image?:string){
    const pick=pickTarget(typed);
    if(!typed||(editing&&agentBusy)||!pick)return;
    const {choice,mentioned}=pick;
    // The faces go in the order their chips appear, lettered A, B… again, as the chat letters its references.
    const letters=faceLetters(typed);
    const renamed=new Map(letters.map((letter,index)=>[letter,referenceLetter(index)]));
    const sent=letters.flatMap(letter=>faces.filter(face=>face.letter===letter)
      .map(face=>({...face,letter:renamed.get(letter)!})));
    let text=relabelFaces(typed,renamed);
    // The engine names each face now, so the compiler never depends on the assistant for it.
    // A face it can't name would be dropped from the check, so the request stops here and says why.
    const resolved=new Map<string,string>();
    const fingerprints=new Map<string,string>();
    const failed:string[]=[];
    await Promise.all(sent.map(async face=>{
      // Only a face has an engine face id. An edge or a whole object stays the entity that was picked.
      if(!face.entity_id.startsWith('face:'))return;
      try{
        const found=await invoke<{face:{face:string};fit:string;alternatives?:unknown[];picked_fingerprint?:string}>('find_model_face',{workspace:face.workspace_id,entity:{revision:face.revision,instance_id:face.instance_id,entity_id:face.entity_id},model:face.model?{entry:face.model.entry,builder:face.model.builder}:null});
        if(found.fit==='exact'&&found.face?.face&&!found.alternatives?.length){
          resolved.set(face.letter,found.face.face);
          if(found.picked_fingerprint)fingerprints.set(face.letter,found.picked_fingerprint);
        }else failed.push(`${face.letter}: ${found.alternatives?.length?'more than one fitted face matches':'no exact fitted face'}`);
      }catch(value){failed.push(`${face.letter}: ${errorText(value)}`);}
    }));
    if(failed.length){
      const original=new Map([...renamed].map(([before,after])=>[after,before]));
      setSubmitError(`Cadpad couldn’t identify the picked face${failed.length>1?'s':''}, so the requirement wasn’t sent. ${failed.sort().map(line=>{const [letter,...rest]=line.split(': ');return `${original.get(letter)??letter}: ${rest.join(': ')}`;}).join(' · ')}`);
      return;
    }
    if(resolved.size)text=withFaceIds(text,resolved,fingerprints);
    setError('');
    const id=++pendingSeq.current;
    const edited=editing?reqs.find(item=>item.id===editing):undefined;
    setPendings(list=>[...list.filter(item=>!editing||item.editOf!==editing),{id,text,...(edited?{editOf:edited.id,baseline:draftSignature(edited)}:{})}]);
    try{
      const chatId=edited?await onEdit?.(edited.id,text,choice.model,mentioned,sent):await onCreate(text,choice.model,mentioned,image,sent);
      setPendings(list=>list.map(item=>item.id===id?{...item,chatId:typeof chatId==='string'?chatId:'',started:true}:item));
      closeSetup();
    }catch(value){setPendings(list=>list.filter(item=>item.id!==id));setSubmitError(errorText(value));}
  }
  /** Today's single-model flow: the first mentioned model that is still in the project, else the focused one. */
  function pickTarget(text:string){
    // Models whose faces were picked count as mentioned, so faces from several tabs bring their models along.
    const faceModels=faceLetters(text).flatMap(letter=>faces.filter(face=>face.letter===letter&&face.model).map(face=>face.model!));
    const mentioned=[...mentionedModels(text),...faceModels]
      .filter(ref=>models.some(item=>sameModel(item.model,ref)))
      .filter((ref,index,list)=>list.findIndex(other=>sameModel(other,ref))===index) as ModelRef[];
    const choice=(mentioned.length?choices.find(item=>sameModel(item.model,mentioned[0])):undefined)??choices.find(item=>item.key===target)??preferredChoice();
    return choice?{choice,mentioned}:null;
  }
  // An edit is done once the requirement's draft changed (or it is gone).
  useEffect(()=>{
    setPendings(list=>{
      const next=list.filter(item=>{
        if(!item.editOf)return true;
        const current=reqs.find(req=>req.id===item.editOf);
        return !!current&&draftSignature(current)===item.baseline;
      });
      return next.length===list.length?list:next;
    });
  },[reqs]);
  // Each requirement the catalog gains is credited to the oldest draft whose chat has finished; a finished draft with no credit is waiting for a reply.
  const savedCredit=useRef(0),lastCount=useRef(count);
  useEffect(()=>{
    if(count>lastCount.current)savedCredit.current+=count-lastCount.current;
    lastCount.current=count;
    const done=new Set<number>();
    const created=pendings.filter(item=>!item.editOf);
    for(const item of created){
      if(!savedCredit.current)break;
      if(!item.started||(item.chatId&&busyChats.includes(item.chatId)))continue;
      savedCredit.current--;done.add(item.id);
    }
    if(created.length===done.size)savedCredit.current=0;
    if(done.size)setPendings(list=>list.filter(item=>!done.has(item.id)));
  },[count,busyChats.join('|'),pendings]);
  useEffect(()=>{closeSetup();setIntent('');setEditing(null);setPendings([]);savedCredit.current=0;setRequirementReplay(null);},[project]);
  useEffect(()=>{
    if(!creating)return;
    const onKey=(event:KeyboardEvent)=>{
      if(event.key!=='Escape'||event.defaultPrevented)return;
      if(submitting){event.preventDefault();return;}
      if(pickMenu){event.preventDefault();setPickMenu(false);return;}
      if(picking){event.preventDefault();finishFacePicking();}
      else closeSetup();
    };
    window.addEventListener('keydown',onKey,picking);
    return()=>window.removeEventListener('keydown',onKey,picking);
  },[creating,picking,pickMenu,submitting]);
  useLayoutEffect(()=>{
    if(!pickMenu){setMenuBox(null);return;}
    const place=()=>{const anchor=pickKindButton.current;if(anchor)setMenuBox(placePickMenu(anchor));};
    place();
    window.addEventListener('resize',place);
    window.addEventListener('scroll',place,true);
    return()=>{window.removeEventListener('resize',place);window.removeEventListener('scroll',place,true);};
  },[pickMenu]);
  useEffect(()=>{
    if(!pickMenu)return;
    const close=(event:PointerEvent)=>{
      const target=event.target;
      if(target instanceof Node&&(pickKindRef.current?.contains(target)||pickMenuNode.current?.contains(target)))return;
      setPickMenu(false);
    };
    document.addEventListener('pointerdown',close);
    return()=>document.removeEventListener('pointerdown',close);
  },[pickMenu]);
  const sortedRequirements=[...reqs].sort((a,b)=>statusRank(statusOf(a))-statusRank(statusOf(b)));
  // A requirement being edited shows as its pending edit, not its old result.
  const beingEdited=new Set(pendings.flatMap(item=>item.editOf?[item.editOf]:[]));
  const drafts=sortedRequirements.filter(item=>item.approval!=='approved'&&!beingEdited.has(item.id));
  const existing=sortedRequirements.filter(item=>item.approval==='approved'&&!beingEdited.has(item.id));
  const draftCountTotal=pendings.length+drafts.length;
  // The dialog previews the model the request would go to, so a mention that changes the target shows at once.
  const picked=creating?pickTarget(intent):null;
  const previewModel=picked?.choice.model??null;
  const modelLabel=(ref:ModelRef)=>models.find(item=>sameModel(item.model,ref))?.label??ref.entry;
  const alsoMentioned=(picked?.mentioned??[]).filter(ref=>!sameModel(ref,previewModel));

  return <ChipPreviewWorkspace.Provider value={project}><section className="requirements">
    {!catalog.loaded&&!catalog.error&&<p className="muted test-loading">Loading requirements…</p>}
    <div className="test-sections">
      <section className="test-section rq-drafts" aria-labelledby="rq-drafts-title">
        <header className="test-section-heading">
          <button type="button" aria-expanded={draftsOpen} aria-controls="rq-drafts-body" onClick={()=>setDraftsOpen(open=>!open)}>
            <Icon name="chevron" size={11}/>
            <span id="rq-drafts-title" className="test-section-title">Drafts</span>
            <span className="test-section-count">{draftCountTotal}</span>
          </button>
          <button type="button" className="icon-button rq-run-button rq-new-button" aria-label="New requirement" title={choices.length?'New requirement':'Add a model to the project first'} disabled={!choices.length} onClick={compose}><Icon name="plus" size={14}/></button>
        </header>
        {draftsOpen&&<div id="rq-drafts-body" className="test-section-body">
          {draftCountTotal>0?<div className="requirement-list">
            {pendings.map(item=>{
              const busy=!item.started||!!item.chatId&&busyChats.includes(item.chatId);
              return <PendingRequirement key={`pending:${item.id}`} text={item.text} agentBusy={busy} editing={!!item.editOf}
                onOpenAssistant={onOpenAssistant?()=>onOpenAssistant(item.chatId||undefined):undefined}
                onDiscard={item.editOf?()=>setPendings(list=>list.filter(other=>other.id!==item.id)):undefined}/>;
            })}
            {drafts.map(item=><RequirementCard key={`requirement:${item.id}`} info={item} actions={cardActions}/>)}
          </div>:<p className="muted">No drafts yet.</p>}
        </div>}
      </section>
      <section className="test-section">
        <header className="test-section-heading"><button type="button" aria-expanded={existingOpen} aria-controls="test-existing-body" onClick={()=>setExistingOpen(open=>!open)}><Icon name="chevron" size={11}/><span className="test-section-title">Existing</span>{existing.length>0&&<span className="test-section-count">{existing.length}</span>}</button>{runnable.length>0&&<RunButton all running={anyRunning} label="all requirements" onRun={runAll} onStop={stopAll}/>}</header>
        {existingOpen&&<div id="test-existing-body" className="test-section-body">
          {existing.length>0&&<div className="requirement-list">
            {existing.map(item=><RequirementCard key={`requirement:${item.id}`} info={item} actions={cardActions}/>)}
          </div>}
          {catalog.loaded&&!existing.length&&draftCountTotal>0&&<p className="muted">No approved requirements yet.</p>}
          {catalog.loaded&&!existing.length&&!draftCountTotal&&<div className="test-empty"><Icon name="tests" size={20}/><h3>No requirements yet</h3><p>{choices.length?'Describe a requirement for any model in this project. Review the checks, then check the requirement.':'Add a model to this project to define requirements for it.'}</p></div>}
        </div>}
      </section>
    </div>
    {error&&<p role="alert" className="error test-alert">{error}</p>}
    {catalog.error&&catalog.error!==error&&<p role="alert" className="error test-alert">{catalog.error}</p>}
  </section>{creating&&createPortal(<>
    {picking&&<div className="rq-face-pick" role="region" aria-label={`Select requirement ${pickKind.plural}`} style={pickCenter===null?undefined:{left:pickCenter}}>
      <span className="rq-face-pick-icon" aria-hidden="true"><Icon name="scope" size={18}/></span>
      <div><strong>Click {pickKind.noun==='face'?'a':'an'} {pickKind.noun} to attach it and return</strong><span>{MAC?'⌘':'Ctrl'}-click each {pickKind.noun} to pick several, in any open model tab</span></div>
      {!!faces.length&&<span className="rq-face-count" role="status">{faces.length===MAX_REFERENCES?`Limit of ${MAX_REFERENCES} ${pickKind.plural} reached`:`${faces.length} selected`}</span>}
      <button type="button" className="primary-button" autoFocus onClick={finishFacePicking}>Done</button>
    </div>}
    <div className="export-dialog-backdrop rq-setup-backdrop" role="presentation" hidden={picking} onMouseDown={event=>{if(submitting||event.target!==event.currentTarget)return;closeSetup();}}>
    <div className="export-dialog rq-setup" role="dialog" aria-modal="true" aria-busy={submitting||undefined} aria-labelledby="rq-setup-title">
      <header>
        <h2 id="rq-setup-title">{editing?'Edit requirement':'New requirement'}</h2>
        <button type="button" className="icon-button" aria-label="Close requirement setup" disabled={submitting} onClick={()=>closeSetup()}><Icon name="close" size={16}/></button>
      </header>
        <form className={`rq-text-composer${submitting?' is-submitting':''}`} aria-busy={submitting||undefined} onSubmit={event=>void submit(event)}
          onDragEnter={event=>void imageDrag(event,'enter')} onDragOver={event=>void imageDrag(event,'over')}
          onDragLeave={event=>void imageDrag(event,'leave')} onDrop={event=>void imageDrag(event,'drop')}>
          {!!imageDropDepth&&<div className="assistant-image-drop" aria-hidden="true">Drop image to attach</div>}
          <div className="export-dialog-body">
          <section className="rq-setup-compose" aria-label="Requirement">
          <RequirementComposer handle={composer} pickedFaces={Object.fromEntries(liveFaces.map(face=>[face.letter,{part:face.part,model:face.model}]))} workspace={project} id="test-intent" label="What should the model do?" value={intent} onChange={setIntent} models={models} parts={partSuggestions} openModels={modelViews().map(view=>({entry:view.entry,builder:view.builder}))} autoFocus onSubmit={()=>{if(canSubmit)void submit({preventDefault(){}} as React.FormEvent);}} placeholder="@ a model or part: it should move at least 50 mm."/>
          <div className="rq-face-attachments">
            <div className="rq-pick-pair" ref={pickKindRef}>
              <button ref={pickKindButton} type="button" className="rq-pick-kind" aria-label="What to pick" aria-haspopup="menu" aria-expanded={pickMenu} aria-controls="rq-pick-kind-menu" disabled={submitting||!faceCanvases.length} title={faceCanvases.length?'Choose whether the next pick selects faces, edges, or objects':pickBlockedReason} aria-describedby={faceCanvases.length?undefined:'rq-pick-blocked'}
                onMouseDown={event=>event.preventDefault()} onClick={()=>setPickMenu(open=>!open)}>{pickKind.button}<Icon name="chevron" size={10}/></button>
              {pickMenu&&menuBox&&createPortal(<div ref={pickMenuNode} id="rq-pick-kind-menu" className="rq-pick-menu" role="menu" aria-label="What to pick" style={{top:menuBox.top,left:menuBox.left,width:menuBox.width,maxHeight:menuBox.maxHeight}}>
                {PICK_KINDS.map(kind=><button type="button" key={kind.mode} role="menuitemradio" aria-checked={kind.mode===pickMode} onMouseDown={event=>event.preventDefault()} onClick={()=>{setPickMode(kind.mode);setPickMenu(false);}}>{kind.menu}</button>)}
              </div>,document.body)}
              <button type="button" className="rq-pick-faces" disabled={submitting||!faceCanvases.length} title={faceCanvases.length?`Pick ${pickKind.plural} on the canvas`:pickBlockedReason} aria-describedby={faceCanvases.length?undefined:'rq-pick-blocked'}
                onMouseDown={event=>event.preventDefault()} onClick={startFacePicking}><Icon name="scope" size={15}/>Pick</button>
            </div>
            {!faceCanvases.length&&<p id="rq-pick-blocked" role="status" className="rq-hint">{pickBlockedReason}</p>}
          </div>
          {image&&<div className="composer-image" aria-label="Attached reference image"><img src={image.preview} alt=""/><span title={image.name}>{image.name}</span><button type="button" className="reference-remove" aria-label="Remove attached image" disabled={encodingImage} onClick={()=>setImage(null)}><Icon name="close" size={11}/></button></div>}
          {imageError&&<p role="alert" className="error">{imageError}</p>}
          {encodingImage&&<p role="status">Attaching image…</p>}
          {faceError&&<p role="status" className="rq-hint">{faceError}</p>}
          {submitError&&<p role="alert" className="error">{submitError}</p>}
          </section>
          <aside className="export-preview" aria-label="Model to check">
            <div className="export-preview-stage">{previewModel
              ?<StlThumbnail workspace={project} path={thumbnailPath(previewModel.entry,previewModel.builder)} pixels={256} priority fallback={<Icon name="cube" size={42}/>} loading={<span className="model-opening-spinner"/>}/>
              :<Icon name="cube" size={42}/>}</div>
            <strong>{previewModel?modelLabel(previewModel):'This project'}</strong>
            {previewModel&&<small>{previewModel.entry}</small>}
            <p>{alsoMentioned.length?`Also mentions ${alsoMentioned.map(modelLabel).join(', ')}.`:picked?.mentioned.length?'The checks run on this model.':'The checks run on this model. Mention another with @ to change it.'}</p>
          </aside>
          </div>
          <footer>
            <div className="export-actions test-composer-actions">
              <button type="button" disabled={submitting} onClick={()=>closeSetup()}>Cancel</button>
              <button className="primary-button" type="submit" disabled={!canSubmit} aria-busy={submitting||undefined}>{submitting?<><span className="cloud-spinner" aria-hidden="true"/>{editing?'Updating checks…':'Preparing checks…'}</>:editing?'Update checks':'Prepare requirement'}</button>
            </div>
          </footer>
        </form>
    </div>
  </div></>,document.body)}{pendingDelete&&<ConfirmDialog title="Delete requirement?" message={`“${pendingDelete.name}” and its results will be removed. This can’t be undone.`} confirmLabel={catalog.busy===pendingDelete.id?'Deleting…':'Delete'} busy={catalog.busy===pendingDelete.id} onConfirm={()=>{const info=pendingDelete;void catalog.remove(info).then(()=>setPendingDelete(null));}} onCancel={()=>setPendingDelete(null)}/>}{requirementReplay&&<RequirementReplayPanel replay={requirementReplay} onClose={()=>setRequirementReplay(null)}/>}</ChipPreviewWorkspace.Provider>;
}
