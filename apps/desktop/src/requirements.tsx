import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {invoke} from '@tauri-apps/api/core';
import {Icon} from './ui';
import {ConfirmDialog} from './confirm-dialog';
import {indexedModels,loadSourceIndex,modelCaption,useSourceCatalogEpoch} from './source-catalog';
import {RequirementComposer,type RequirementPart} from './requirement-composer';
import {mentionedModels} from './requirement-tokens';
import {RequirementWizard} from './requirement-wizard';
import './requirements.css';
import {useRequirementCatalog} from './requirement-catalog';
import {ChipText,RequirementCard,RunButton,StatusIcon,type CardActions} from './requirement-cards';
import {RequirementReplayPanel,type RequirementReplay} from './requirement-replay';
import {groupByModel,groupKeyForModels,modelsOfGroupKey,pairText,questionsOf,statusRank,statusOf,testState,TEST_STATE_TEXT,type RequirementInfo,type TestState} from './requirement-review';

export type RequirementModel={model:ModelRef;label:string;detail?:string};
export type ModelRef={entry:string;builder:string};
type ProjectPartsReply={model?:{parts?:{name?:string;source?:{file?:string};builder_function?:string}[]}};
const sameModel=(a?:ModelRef|null,b?:ModelRef|null)=>{const key=(model?:ModelRef|null)=>model?JSON.stringify([model.entry,model.builder]):'';return key(a)===key(b);};
/**
 * Placeholder card where the requirement will appear once the assistant saves
 * it. Same frame as a real card: the sentence the user wrote leads, a badge
 * flags when it needs a reply, and a progress line shows work is underway.
 */
function PendingRequirement({text,agentBusy,onOpenAssistant}:{text:string;agentBusy:boolean;onOpenAssistant?:()=>void}){
  const status=agentBusy?'Preparing checks…':'Waiting for your reply';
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
    </div>
  </article>;
}
type PendingDraft={id:number;key:string;label:string;text:string;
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
export function Requirements({project,projectRunnable,models,focusedModel,modelViews,onCreate,onEdit,onChanged,onAsk,onOpenAssistant,agentBusy=false,busyChats=[],catalog:sharedCatalog}:{
  /** Workspace that owns the catalog (project root, or a standalone design). */
  project:string;
  /** The project workspace is itself a design that unassigned requirements can run on. */
  projectRunnable:boolean;
  models:RequirementModel[];
  focusedModel?:ModelRef|null;
  modelViews:()=>{entry:string;builder:string;workspace:string}[];
  /** `model` is the single target for now (first mention, else the focused model); `mentioned` lists every model the text mentions. */
  /** `guide` carries the chosen preset's instructions for the assistant. */
  /** Resolves with the chat the assistant drafts it in, so several can be drafted at once. */
  onCreate:(intent:string,model:ModelRef|null,mentioned:ModelRef[],guide?:string)=>Promise<string|undefined|void>|void;
  onEdit?:(id:string,intent:string,model:ModelRef|null,mentioned:ModelRef[])=>Promise<unknown>|void;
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
  const [creating,setCreating]=useState(false),[intent,setIntent]=useState(''),[target,setTarget]=useState(''),[drafting,setDrafting]=useState(false),[editing,setEditing]=useState<string|null>(null);
  /** New requirements the assistant is drafting, each in its own chat, shown in their model's group until saved. */
  const [pendings,setPendings]=useState<PendingDraft[]>([]);
  const pendingSeq=useRef(0);
  /** New requirements start guided; free text when the user asks for it. */
  const [guided,setGuided]=useState(true),[guide,setGuide]=useState<string|undefined>();
  const [prepareOpen,setPrepareOpen]=useState(true),[existingOpen,setExistingOpen]=useState(true);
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
  const choices:{key:string;label:string;model:ModelRef|null}[]=[
    ...models.map(item=>({key:JSON.stringify([item.model.entry,item.model.builder]),label:item.label,model:item.model as ModelRef|null})),
    ...(projectRunnable?[{key:'',label:'This design',model:null}]:[]),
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
      setRequirementReplay({...replay,stateLabel:worst.state_label,pairLabel:pairText(worst.pair)});
    },
  };
  // Test-runner view of the approved requirements: what Run all starts and the counts in the header.
  const runnable=reqs.filter(item=>item.approval==='approved'&&statusOf(item)!=='needs_review');
  const liveRun=catalog.run&&['queued','running','cancelling'].includes(catalog.run.state)?catalog.run:null;
  const anyRunning=!!liveRun||catalog.queued.length>0;
  const runAll=()=>catalog.enqueue(runnable.map(item=>({id:item.id,workspace:requirementWorkspace(item)})));
  const stopAll=()=>{catalog.dequeue();if(liveRun)void catalog.cancelRun(liveRun.id);};
  const tally=new Map<TestState,number>();
  for(const item of runnable){
    const state=testState(item,liveRun?.requirement_id===item.id?liveRun:null,catalog.queued.includes(item.id));
    tally.set(state,(tally.get(state)??0)+1);
  }
  const tallyOrder:TestState[]=['running','queued','not_met','error','inconclusive','met','met_partial','stale','not_run'];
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
  const canSubmit=!!intent.trim()&&!(editing&&agentBusy)&&intent.length<=4096&&!!pickTarget(intent);
  async function submit(event:React.FormEvent){
    event.preventDefault();
    await prepare(intent.trim(),editing?undefined:guide);
  }
  async function prepare(text:string,guide?:string){
    const pick=pickTarget(text);
    if(!text||(editing&&agentBusy)||!pick)return;
    const {choice,mentioned}=pick;
    setCreating(false);setError('');
    if(editing){
      draftCount.current=count;setDrafting(true);
      try{if(onEdit)await onEdit(editing,text,choice.model,mentioned);}
      catch(value){setDrafting(false);setError(errorText(value));}
      return;
    }
    // A new requirement shows as a pending entry in its model(s)' group until the assistant saves it.
    const pendingModels=mentioned.length?mentioned:choice.model?[choice.model]:[];
    const id=++pendingSeq.current;
    setPendings(list=>[...list,{id,key:groupKeyForModels(pendingModels),label:pendingModels.length?pendingModels.map(m=>labelOf(m)).join(' + '):choice.label,text}]);
    try{
      const chatId=await onCreate(text,choice.model,mentioned,guide);
      setPendings(list=>list.map(item=>item.id===id?{...item,chatId:chatId||'',started:true}:item));
    }catch(value){setPendings(list=>list.filter(item=>item.id!==id));setError(errorText(value));}
  }
  /** Today's single-model flow: the first mentioned model that is still in the project, else the focused one. */
  function pickTarget(text:string){
    const mentioned=mentionedModels(text).filter(ref=>models.some(item=>sameModel(item.model,ref))) as ModelRef[];
    const choice=(mentioned.length?choices.find(item=>sameModel(item.model,mentioned[0])):undefined)??choices.find(item=>item.key===target)??preferredChoice();
    return choice?{choice,mentioned}:null;
  }
  // The assistant finished preparing: a requirement was saved, or it is waiting for answers.
  const draftCount=useRef(0);
  useEffect(()=>{if(drafting&&count!==draftCount.current)setDrafting(false);},[count]);
  // Each requirement the catalog gains is credited to the oldest draft whose chat has finished; a finished draft with no credit is waiting for a reply.
  const savedCredit=useRef(0),lastCount=useRef(count);
  useEffect(()=>{
    if(count>lastCount.current)savedCredit.current+=count-lastCount.current;
    lastCount.current=count;
    const done=new Set<number>();
    for(const item of pendings){
      if(!savedCredit.current)break;
      if(!item.started||(item.chatId&&busyChats.includes(item.chatId)))continue;
      savedCredit.current--;done.add(item.id);
    }
    if(pendings.length===done.size)savedCredit.current=0;
    if(done.size)setPendings(list=>list.filter(item=>!done.has(item.id)));
  },[count,busyChats.join('|'),pendings]);
  useEffect(()=>{setCreating(false);setDrafting(false);setIntent('');setEditing(null);setPendings([]);savedCredit.current=0;setRequirementReplay(null);},[project]);
  useEffect(()=>{
    if(!creating)return;
    const onKey=(event:KeyboardEvent)=>{if(event.key==='Escape'&&!event.defaultPrevented)setCreating(false);};
    window.addEventListener('keydown',onKey);
    return()=>window.removeEventListener('keydown',onKey);
  },[creating]);
  // Group by model in the order the project lists them; multi-model, unknown and unassigned follow.
  const groups=new Map<string,{label:string;detail?:string;detailTitle?:string;models:ModelRef[];reqs:RequirementInfo[]}>();
  for(const item of models){
    const file=item.detail?.split('/').at(-1);
    groups.set(JSON.stringify([item.model.entry,item.model.builder]),{label:item.label,detail:file&&file!==item.label?file:undefined,detailTitle:item.detail,models:[item.model],reqs:[]});
  }
  const ensureGroup=(key:string,fallbackLabel?:string)=>{
    if(groups.has(key))return groups.get(key)!;
    const list=modelsOfGroupKey(key);
    const label=list.length?list.map(m=>labelOf(m)).join(' + '):(fallbackLabel??(projectRunnable?'This design':'Unassigned'));
    const file=list.length===1?(list[0].entry.split('/').at(-1)||list[0].entry):undefined;
    const detail=file&&file!==label?file:undefined;
    const detailTitle=list.length?list.map(m=>m.entry).join(', '):undefined;
    const group={label,detail,detailTitle,models:list,reqs:[]};
    groups.set(key,group);
    return group;
  };
  for(const [key,list] of groupByModel(reqs))ensureGroup(key).reqs.push(...list);
  for(const item of pendings)ensureGroup(item.key,item.label);
  for(const group of groups.values())group.reqs.sort((a,b)=>statusRank(statusOf(a))-statusRank(statusOf(b)));
  const unassigned=groups.get('');if(unassigned){groups.delete('');groups.set('',unassigned);}
  function labelOf(model?:ModelRef|null){
    if(!model)return projectRunnable?'This design':'Unassigned';
    return models.find(item=>sameModel(item.model,model))?.label??model.entry.split('/').at(-1)??model.entry;
  }

  return <><section className="requirements">
    {!catalog.loaded&&!catalog.error&&<p className="muted test-loading">Loading requirements…</p>}
    <div className="test-sections">
      <section className="test-section">
        <header className="test-section-heading"><button type="button" aria-expanded={prepareOpen} aria-controls="test-prepare-body" onClick={()=>setPrepareOpen(open=>!open)}><Icon name="chevron" size={11}/><span className="test-section-title">Preparation</span></button></header>
        {prepareOpen&&<div id="test-prepare-body" className="test-section-body">
          <button className="primary-button" disabled={!choices.length} onClick={compose}><Icon name="plus" size={13}/>New requirement…</button>
          {drafting&&!creating&&<p className="muted" role="status">{agentBusy?'The assistant is updating checks…':'Waiting for your reply in the Assistant panel.'}</p>}
        </div>}
      </section>
      <section className="test-section">
        <header className="test-section-heading"><button type="button" aria-expanded={existingOpen} aria-controls="test-existing-body" onClick={()=>setExistingOpen(open=>!open)}><Icon name="chevron" size={11}/><span className="test-section-title">Existing requirements</span>{(count>0||pendings.length>0)&&<span className="test-section-count">{count+pendings.length}</span>}</button>{runnable.length>0&&<RunButton all running={anyRunning} label="all requirements" onRun={runAll} onStop={stopAll}/>}</header>
        {existingOpen&&<div id="test-existing-body" className="test-section-body">
          {(runnable.length>1||runnable.length<count)&&<div className="rq-tally" role="status" aria-label="Requirement results">{runnable.length>1&&tallyOrder.filter(state=>tally.get(state)).map(state=><span key={state} title={TEST_STATE_TEXT[state]}><StatusIcon state={state} size={13}/>{tally.get(state)}</span>)}{runnable.length<count&&<span className="muted">{count-runnable.length} to review</span>}</div>}
          {[...groups.entries()].filter(([key,group])=>group.reqs.length||pendings.some(item=>item.key===key)).map(([key,group])=>{
            const drafts=pendings.filter(item=>item.key===key),groupCount=group.reqs.length+drafts.length;
            // A lone requirement whose @ chips already name every model of its group doesn't need the heading repeated above it.
            const chips=groupCount===1&&group.reqs.length===1?new Set([...group.reqs[0].text.matchAll(/@\[([^\]]+)\]/g)].map(match=>match[1].toLowerCase())):null;
            const redundantHeading=!!chips&&group.models.length>0&&group.models.every(model=>chips.has(labelOf(model).toLowerCase()));
            return <section className="requirement-group" key={key||'unassigned'} aria-label={`Requirements for ${group.label}`}>
              {!redundantHeading&&<header className="requirement-group-heading" title={group.detailTitle}><Icon name={group.models.length?'cube':'tests'} size={13}/><strong>{group.label}</strong>{group.detail&&<small>{group.detail}</small>}{groupCount>1&&<span className="requirement-group-count">{groupCount}</span>}</header>}
              {drafts.map(item=>{const busy=!item.started||!!item.chatId&&busyChats.includes(item.chatId);return <PendingRequirement key={`pending:${item.id}`} text={item.text} agentBusy={busy} onOpenAssistant={onOpenAssistant?()=>onOpenAssistant(item.chatId||undefined):undefined}/>;})}
              {group.reqs.map(item=><RequirementCard key={`${key}:${item.id}`} info={item} actions={cardActions}/>)}
            </section>;
          })}
          {catalog.loaded&&!count&&!pendings.length&&<div className="test-empty"><Icon name="tests" size={20}/><h3>No requirements yet</h3><p>{choices.length?'Describe a requirement for any model in this project. Review the checks, then check the requirement.':'Add a model to this project to define requirements for it.'}</p></div>}
        </div>}
      </section>
    </div>
    {error&&<p role="alert" className="error test-alert">{error}</p>}
    {catalog.error&&catalog.error!==error&&<p role="alert" className="error test-alert">{catalog.error}</p>}
  </section>{creating&&createPortal(<div className="rq-setup-backdrop" onMouseDown={event=>{if(event.target===event.currentTarget)setCreating(false);}}>
    <section className="rq-setup" role="dialog" aria-modal="true" aria-labelledby="rq-setup-title">
      <header className="rq-setup-head">
        <h2 id="rq-setup-title">{editing?'Edit requirement':'New requirement'}</h2>
        <button type="button" className="icon-button" aria-label="Close requirement setup" onClick={()=>setCreating(false)}><Icon name="close" size={15}/></button>
      </header>
      <div className="rq-setup-body">
        {guided&&!editing
          ?<RequirementWizard models={models} parts={partSuggestions} workspace={project} openModels={modelViews().map(view=>({entry:view.entry,builder:view.builder}))} focusedModel={focusedModel} busy={false}
            onPrepare={(text,guide)=>void prepare(text,guide)} onWriteText={(text,kind)=>{setIntent(text);setGuide(kind);setGuided(false);}} onCancel={()=>setCreating(false)}/>
          :<form className="test-composer" onSubmit={event=>void submit(event)}>
            <RequirementComposer id="test-intent" label="What should the model do?" value={intent} onChange={setIntent} models={models} parts={partSuggestions} openModels={modelViews().map(view=>({entry:view.entry,builder:view.builder}))} autoFocus onSubmit={()=>{if(canSubmit)void submit({preventDefault(){}} as React.FormEvent);}} placeholder="@ a model or part: it should move at least 50 mm."/>
            <div className="test-composer-actions"><button className="primary-button" type="submit" disabled={!canSubmit}>{editing?'Update checks':'Prepare requirement'}</button><button type="button" onClick={()=>setCreating(false)}>Cancel</button></div>
          </form>}
      </div>
    </section>
  </div>,document.body)}{pendingDelete&&<ConfirmDialog title="Delete requirement?" message={`“${pendingDelete.name}” and its results will be removed. This can’t be undone.`} confirmLabel={catalog.busy===pendingDelete.id?'Deleting…':'Delete'} busy={catalog.busy===pendingDelete.id} onConfirm={()=>{const info=pendingDelete;void catalog.remove(info).then(()=>setPendingDelete(null));}} onCancel={()=>setPendingDelete(null)}/>}{requirementReplay&&<RequirementReplayPanel replay={requirementReplay} onClose={()=>setRequirementReplay(null)}/>}</>;
}
