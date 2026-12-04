import React,{useEffect,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Icon} from './ui';
import {ConfirmDialog} from './confirm-dialog';
import {indexedModels,loadSourceIndex,modelCaption,useSourceCatalogEpoch} from './source-catalog';
import {RequirementComposer,type RequirementPart} from './requirement-composer';
import {mentionedModels} from './requirement-tokens';
import {RequirementWizard} from './requirement-wizard';
import {encodeReferenceImage,type AttachedImage} from './reference-image';
import './requirements.css';
import {useRequirementCatalog} from './requirement-catalog';
import {ChipText,RequirementCard,RunButton,type CardActions} from './requirement-cards';
import {RequirementReplayPanel,type RequirementReplay} from './requirement-replay';
import {pairText,readResult,statusRank,statusOf,type RequirementInfo} from './requirement-review';
import {MAX_REFERENCES,type FacePickCanvas,type RequirementFace} from './session-host';
import {sameEntity} from '@cadpad/viewer';

export type RequirementModel={model:ModelRef;label:string;detail?:string};
export type ModelRef={entry:string;builder:string};
type ProjectPartsReply={model?:{parts?:{name?:string;source?:{file?:string};builder_function?:string}[]}};
const sameModel=(a?:ModelRef|null,b?:ModelRef|null)=>{const key=(model?:ModelRef|null)=>model?JSON.stringify([model.entry,model.builder]):'';return key(a)===key(b);};
/**
 * Placeholder card where the requirement will appear once the assistant saves
 * it. Same frame as a real card: the sentence the user wrote leads, a badge
 * flags when it needs a reply, and a progress line shows work is underway.
 */
function PendingRequirement({text,agentBusy,editing,onOpenAssistant,onDiscard}:{text:string;agentBusy:boolean;editing?:boolean;onOpenAssistant?:()=>void;onDiscard?:()=>void}){
  const status=agentBusy?(editing?'Updating checks…':'Preparing checks…'):'Waiting for your reply';
  return <article className={`rq-card rq-pending${agentBusy?' is-busy':' is-waiting'}`} aria-busy={agentBusy} aria-label={`Pending requirement: ${status}`}>
    <div className="rq-head">
      <p className="rq-pending-text"><ChipText raw={text}/></p>
      {!agentBusy&&<div className="rq-head-end"><span className="rq-badge warn">Needs reply</span></div>}
    </div>
    {agentBusy&&<div className="rq-pending-bar" aria-hidden="true"><span/></div>}
    <div className="rq-pending-status" role="status">
      <span>{agentBusy
        ?<><span className="thinking-label">{status}</span> You’ll review them before anything runs.</>
        :<><span className="rq-pending-wait">{status}</span> The assistant has a question.</>}</span>
      {!agentBusy&&onOpenAssistant&&<button type="button" className="rq-mini rq-pending-open" onClick={onOpenAssistant} title="Open Assistant to reply">Reply</button>}
      {!agentBusy&&onDiscard&&<button type="button" className="rq-mini" onClick={onDiscard} title="Show the requirement as it was">Keep original</button>}
    </div>
  </article>;
}
/** What changes when the assistant saves a new draft of a requirement. */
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
export function Requirements({project,projectRunnable,models,focusedModel,faceCanvas,modelViews,onCreate,onEdit,onChanged,onAsk,onOpenAssistant,agentBusy=false,busyChats=[],catalog:sharedCatalog}:{
  /** Workspace that owns the catalog (project root, or a standalone design). */
  project:string;
  /** The project workspace is itself a design that unassigned requirements can run on. */
  projectRunnable:boolean;
  models:RequirementModel[];
  focusedModel?:ModelRef|null;
  faceCanvas?:FacePickCanvas;
  modelViews:()=>{entry:string;builder:string;workspace:string}[];
  /** `model` is the single target for now (first mention, else the focused model); `mentioned` lists every model the text mentions. */
  /** `guide` carries the chosen preset's instructions for the assistant. */
  /** Resolves with the chat the assistant drafts it in, so several can be drafted at once. */
  onCreate:(intent:string,model:ModelRef|null,mentioned:ModelRef[],guide?:string,image?:string,faces?:RequirementFace[])=>Promise<string|undefined|void>|void;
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
  /** New requirements the assistant is drafting, each in its own chat. */
  const [pendings,setPendings]=useState<PendingDraft[]>([]);
  const pendingSeq=useRef(0);
  /** New requirements start guided; free text when the user asks for it. */
  const [guided,setGuided]=useState(true),[guide,setGuide]=useState<string|undefined>();
  const [image,setImage]=useState<AttachedImage|null>(null);
  const [imageError,setImageError]=useState('');
  const [encodingImage,setEncodingImage]=useState(false);
  const [imageDropDepth,setImageDropDepth]=useState(0);
  const imageRequest=useRef(0);
  const [faces,setFaces]=useState<RequirementFace[]>([]);
  const faceNumber=useRef(0);
  const [picking,setPicking]=useState(false);
  const [faceError,setFaceError]=useState('');
  const stopFacePick=useRef<(()=>void)|null>(null);
  const resumeEditor=useRef<{editor:HTMLElement;range:Range|null}|null>(null);

  useLayoutEffect(()=>{
    if(picking||!resumeEditor.current)return;
    const {editor,range}=resumeEditor.current;
    resumeEditor.current=null;
    if(!editor.isConnected)return;
    editor.focus();
    const selection=window.getSelection();
    if(range&&selection&&editor.contains(range.commonAncestorContainer)){
      selection.removeAllRanges();selection.addRange(range);
    }
  },[picking]);

  function finishFacePicking(){
    stopFacePick.current?.();stopFacePick.current=null;
    setPicking(false);
  }
  function startFacePicking(){
    if(!faceCanvas)return;
    let selected=faces;
    const stop=faceCanvas.begin(selected,(entity,part,keepPicking)=>{
      const existing=selected.find(face=>face.workspace_id===faceCanvas.workspace&&sameEntity(face,entity));
      if(existing)selected=selected.filter(face=>face!==existing);
      else if(selected.length<MAX_REFERENCES)selected=[...selected,{...entity,workspace_id:faceCanvas.workspace,part,number:++faceNumber.current}];
      setFaces(selected);
      if(!keepPicking)finishFacePicking();
      return selected;
    });
    if(!stop){setFaceError('The canvas is still loading. Try again when the model is visible.');return;}
    const editor=document.getElementById('test-intent'),selection=window.getSelection();
    if(editor){
      const range=selection?.rangeCount?selection.getRangeAt(0):null;
      resumeEditor.current={editor,range:range&&editor.contains(range.commonAncestorContainer)?range.cloneRange():null};
    }
    stopFacePick.current=stop;
    setFaceError('');setPicking(true);
  }
  useEffect(()=>{
    return ()=>{stopFacePick.current?.();stopFacePick.current=null;};
  },[]);
  useEffect(()=>{finishFacePicking();},[faceCanvas?.workspace,faceCanvas?.revision]);

  function closeSetup(){
    finishFacePicking();
    resumeEditor.current=null;
    setFaces([]);faceNumber.current=0;setFaceError('');
    imageRequest.current++;
    setImage(null);
    setImageError('');
    setEncodingImage(false);
    setImageDropDepth(0);
    setCreating(false);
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

  const [prepareOpen,setPrepareOpen]=useState(true),[existingOpen,setExistingOpen]=useState(true);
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
    replay:async(info,primitiveId,worst)=>{
      const token=++replayRequest.current,sourceProject=latest.current.project;
      const replay=await invoke<RequirementReplay>('requirement_replay',{
        workspace:requirementWorkspace(info),
        request:{requirement_id:info.id,primitive_id:primitiveId,state:worst.state},
      });
      if(token!==replayRequest.current||latest.current.project!==sourceProject){
        if(replay.view?.temporary)void invoke('close_requirement_replay',{workspace:replay.view.workspace}).catch(()=>{});
        return;
      }
      setRequirementReplay({...replay,title:info.name,worst,primitive:readResult(info.last_result)?.primitives.find(item=>item.id===primitiveId)?.primitive,stateLabel:worst.state_label,pairLabel:pairText(worst.pair)});
    },
  };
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
    setPrepareOpen(true);setEditing(info.id);setGuided(false);setGuide(undefined);setIntent(info.text);setTarget(fallback?.key??'');setCreating(true);
  }
  /** The focused canvas model is the default target; otherwise the first project model. */
  function preferredChoice(){
    return choices.find(choice=>sameModel(choice.model,focusedModel))??choices[0];
  }
  function compose(){
    const fallback=preferredChoice();
    setPrepareOpen(true);
    setEditing(null);setGuided(true);setGuide(undefined);setIntent('');setTarget(fallback?.key??'');setCreating(true);
  }
  const canSubmit=!encodingImage&&!!intent.trim()&&!(editing&&agentBusy)&&intent.length<=4096&&!!pickTarget(intent);
  async function submit(event:React.FormEvent){
    event.preventDefault();
    if(canSubmit)await prepare(intent.trim(),editing?undefined:guide,image?.data);
  }
  async function prepare(text:string,guide?:string,image?:string){
    const pick=pickTarget(text);
    if(!text||(editing&&agentBusy)||!pick)return;
    const {choice,mentioned}=pick;
    closeSetup();setError('');
    const id=++pendingSeq.current;
    const edited=editing?reqs.find(item=>item.id===editing):undefined;
    setPendings(list=>[...list.filter(item=>!editing||item.editOf!==editing),{id,text,...(edited?{editOf:edited.id,baseline:draftSignature(edited)}:{})}]);
    try{
      const chatId=edited?await onEdit?.(edited.id,text,choice.model,mentioned,faces):await onCreate(text,choice.model,mentioned,guide,image,faces);
      setPendings(list=>list.map(item=>item.id===id?{...item,chatId:typeof chatId==='string'?chatId:'',started:true}:item));
    }catch(value){setPendings(list=>list.filter(item=>item.id!==id));setError(errorText(value));}
  }
  /** Today's single-model flow: the first mentioned model that is still in the project, else the focused one. */
  function pickTarget(text:string){
    const mentioned=mentionedModels(text).filter(ref=>models.some(item=>sameModel(item.model,ref))) as ModelRef[];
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
      if(picking){event.preventDefault();finishFacePicking();}
      else closeSetup();
    };
    window.addEventListener('keydown',onKey,picking);
    return()=>window.removeEventListener('keydown',onKey,picking);
  },[creating,picking]);
  const sortedRequirements=[...reqs].sort((a,b)=>statusRank(statusOf(a))-statusRank(statusOf(b)));
  // A requirement being edited shows as its pending edit, not its old result.
  const beingEdited=new Set(pendings.flatMap(item=>item.editOf?[item.editOf]:[]));
  const drafts=sortedRequirements.filter(item=>item.approval!=='approved'&&!beingEdited.has(item.id));
  const existing=sortedRequirements.filter(item=>item.approval==='approved'&&!beingEdited.has(item.id));
  const draftCountTotal=pendings.length+drafts.length;

  return <><section className="requirements">
    {!catalog.loaded&&!catalog.error&&<p className="muted test-loading">Loading requirements…</p>}
    <div className="test-sections">
      <section className="test-section">
        <header className="test-section-heading"><button type="button" aria-expanded={prepareOpen} aria-controls="test-prepare-body" onClick={()=>setPrepareOpen(open=>!open)}><Icon name="chevron" size={11}/><span className="test-section-title">Preparation</span></button></header>
        {prepareOpen&&<div id="test-prepare-body" className="test-section-body">
          <button className="primary-button" disabled={!choices.length} onClick={compose}><Icon name="plus" size={13}/>New requirement…</button>
        </div>}
      </section>
      <section className="test-section rq-drafts" aria-labelledby="rq-drafts-title">
        <header className="test-section-heading">
          <button type="button" aria-expanded={draftsOpen} aria-controls="rq-drafts-body" onClick={()=>setDraftsOpen(open=>!open)}>
            <Icon name="chevron" size={11}/>
            <span id="rq-drafts-title" className="test-section-title">Drafts</span>
            <span className="test-section-count">{draftCountTotal}</span>
          </button>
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
    {picking&&<div className="rq-face-pick" role="region" aria-label="Select requirement faces">
      <Icon name="scope" size={16}/>
      <div><strong>Click a face to attach it and return</strong><span>Shift-click each face to pick several</span></div>
      {!!faces.length&&<span className="rq-face-count" role="status">{faces.length===MAX_REFERENCES?`Limit of ${MAX_REFERENCES} faces reached`:`${faces.length} selected`}</span>}
      <button type="button" autoFocus onClick={finishFacePicking}>Done</button>
    </div>}
    <div className="rq-setup-backdrop" hidden={picking} onMouseDown={event=>{if(event.target===event.currentTarget)closeSetup();}}>
    <section className="rq-setup" role="dialog" aria-modal="true" aria-labelledby="rq-setup-title">
      <header className="rq-setup-head">
        <h2 id="rq-setup-title">{editing?'Edit requirement':'New requirement'}</h2>
        <button type="button" className="icon-button" aria-label="Close requirement setup" onClick={()=>closeSetup()}><Icon name="close" size={15}/></button>
      </header>
      <div className="rq-setup-body">
        {guided&&!editing
          ?<RequirementWizard models={models} parts={partSuggestions} workspace={project} openModels={modelViews().map(view=>({entry:view.entry,builder:view.builder}))} focusedModel={focusedModel} busy={false}
            onPrepare={(text,guide)=>void prepare(text,guide)} onWriteText={(text,kind)=>{setIntent(text);setGuide(kind);setGuided(false);}} onCancel={()=>closeSetup()}/>
          :<form className="test-composer rq-text-composer" onSubmit={event=>void submit(event)}
            onDragEnter={event=>void imageDrag(event,'enter')} onDragOver={event=>void imageDrag(event,'over')}
            onDragLeave={event=>void imageDrag(event,'leave')} onDrop={event=>void imageDrag(event,'drop')}>
            {image&&<div className="composer-image" aria-label="Attached reference image"><img src={image.preview} alt=""/><span title={image.name}>{image.name}</span><button type="button" className="reference-remove" aria-label="Remove attached image" disabled={encodingImage} onClick={()=>setImage(null)}><Icon name="close" size={11}/></button></div>}
            {imageError&&<p role="alert" className="error">{imageError}</p>}
            {encodingImage&&<p role="status">Attaching image…</p>}
            {!!imageDropDepth&&<div className="assistant-image-drop" aria-hidden="true">Drop image to attach</div>}
            <RequirementComposer workspace={project} id="test-intent" label="What should the model do?" value={intent} onChange={setIntent} models={models} parts={partSuggestions} openModels={modelViews().map(view=>({entry:view.entry,builder:view.builder}))} autoFocus onSubmit={()=>{if(canSubmit)void submit({preventDefault(){}} as React.FormEvent);}} placeholder="@ a model or part: it should move at least 50 mm."/>
            <div className="rq-face-attachments">
              <button type="button" className="rq-pick-faces" disabled={!faceCanvas} title={faceCanvas?undefined:'Open a model in the canvas to pick a face'}
                onMouseDown={event=>event.preventDefault()} onClick={startFacePicking}><Icon name="scope" size={15}/>Pick face from canvas</button>
              {!!faces.length&&<ul className="composer-references rq-face-list" aria-label="Selected faces">{faces.map(face=><li key={face.number} className="reference-chip" title={face.part}>
                <b className="reference-letter">Face {face.number}</b><span className="reference-part">{face.part}</span>
                <button type="button" className="reference-remove" aria-label={`Remove Face ${face.number} from ${face.part}`} onClick={()=>setFaces(current=>current.filter(item=>item!==face))}><Icon name="close" size={11}/></button>
              </li>)}</ul>}
            </div>
            {faceError&&<p role="status" className="rq-hint">{faceError}</p>}
            <div className="test-composer-actions">
              <button className="primary-button" type="submit" disabled={!canSubmit}>{editing?'Update checks':'Prepare requirement'}</button>
              <button type="button" onClick={()=>closeSetup()}>Cancel</button>
            </div>
          </form>}
      </div>
    </section>
  </div></>,document.body)}{pendingDelete&&<ConfirmDialog title="Delete requirement?" message={`“${pendingDelete.name}” and its results will be removed. This can’t be undone.`} confirmLabel={catalog.busy===pendingDelete.id?'Deleting…':'Delete'} busy={catalog.busy===pendingDelete.id} onConfirm={()=>{const info=pendingDelete;void catalog.remove(info).then(()=>setPendingDelete(null));}} onCancel={()=>setPendingDelete(null)}/>}{requirementReplay&&<RequirementReplayPanel replay={requirementReplay} onClose={()=>setRequirementReplay(null)}/>}</>;
}
