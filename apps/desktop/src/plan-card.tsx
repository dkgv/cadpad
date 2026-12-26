import React,{useEffect,useRef,useState} from 'react';
import {FinishedReply,type AgentStep} from './agent-steps';
import {Icon} from './ui';
import {PlanText,useModelParts,type PlanModel} from './plan-parts';

/** Mirrors `plan::Plan` in crates/agent. */
export type PlanStep={id:string;title:string;details?:string;done_when:string;changes_model?:boolean;status:'pending'|'running'|'done'|'failed'|'skipped';attempts?:number;failures?:number;result?:string;saved?:string[]};
export type Plan={id:string;version:number;state:'draft'|'running'|'paused'|'done'|'discarded';title?:string;goal:string;assumptions?:string[];questions?:string[];steps:PlanStep[];pause?:{reason:'failed'|'question'|'budget'|'credits'|'stopped'|'restarted'|'undone';message:string};model_workspace?:string;model_entry?:string;last_revision?:string};
export type StepRef={plan_id:string;step_id:string};
export type PlanAction='run'|'retry'|'skip'|'discard'|'stop';
export type PlanDraft={title?:string;goal:string;assumptions:string[];questions:string[];steps:{id?:string;title:string;details:string;done_when:string;changes_model:boolean}[]};
type PlanMessage={role:string;text:string;display?:string;steps?:AgentStep[];state?:string;error?:{code:string;message:string}|null;plan?:Plan;earlier_plans?:Plan[];plan_step?:StepRef};

const MAX_STEPS=20;
const finished=(step:PlanStep)=>step.status==='done'||step.status==='skipped';

/** The chat's plan as it now stands: the one on the newest message that has one. */
export function currentPlan(messages:PlanMessage[]):Plan|undefined{
  for(let i=messages.length-1;i>=0;i--)if(messages[i].plan)return messages[i].plan;
  return undefined;
}
/** Messages queued for a chat wait while its plan runs or is paused. */
export function planHoldsQueue(messages:PlanMessage[]){
  const state=currentPlan(messages)?.state;
  return state==='running'||state==='paused';
}
/**
 * Where each plan's card goes: below the last message about it that is not one
 * of its steps, with the plan's newest state. Steps show inside the card.
 */
export function planCards(messages:PlanMessage[]):Map<number,Plan>{
  const newest=new Map<string,Plan>(),place=new Map<string,number>();
  messages.forEach((entry,index)=>{
    if(!entry.plan)return;
    newest.set(entry.plan.id,entry.plan);
    if(!entry.plan_step||!place.has(entry.plan.id))place.set(entry.plan.id,index);
  });
  return new Map([...place].map(([id,index])=>[index,newest.get(id)!]));
}
/** Every version of a plan that the chat still has, oldest first, each in its newest state. */
export function planVersions(messages:PlanMessage[],id:string):Plan[]{
  const found=new Map<number,Plan>();
  for(const entry of messages)for(const plan of [...entry.earlier_plans??[],entry.plan])if(plan?.id===id)found.set(plan.version,plan);
  return [...found.values()].sort((a,b)=>a.version-b.version);
}
const MAX_FALLBACK_TITLE=60;
/** Plans made before plans had titles are named by the start of their goal. */
export function planTitle(plan:Plan){
  if(plan.title)return plan.title;
  const goal=plan.goal.trim().split(/[.;:]\s/)[0].replace(/\.$/,'');
  return goal.length<=MAX_FALLBACK_TITLE?goal:`${goal.slice(0,MAX_FALLBACK_TITLE).replace(/\s+\S*$/,'')}…`;
}
export type ChatMode='plan'|'build';
/** The mode a chat is in until the user switches: planning goes on until the plan runs. */
export function chatModeOf(messages:(PlanMessage&{planning?:boolean})[]):ChatMode{
  const last=[...messages].reverse().find(entry=>entry.role==='user');
  const state=currentPlan(messages)?.state;
  return last?.planning&&!last.plan_step&&state!=='running'&&state!=='done'?'plan':'build';
}
/** How a chat message names a step. The start of its ID stays the same when the plan is revised. */
export const stepMention=(step:PlanStep)=>`step:${step.id.slice(0,8)}`;
/** The newest state of every plan in some chats' messages, newest first within a chat. */
export function plansIn(chats:PlanMessage[][]):Plan[]{
  const found=new Map<string,Plan>();
  for(const messages of chats)for(let i=messages.length-1;i>=0;i--){const plan=messages[i].plan;if(plan&&!found.has(plan.id))found.set(plan.id,plan);}
  return [...found.values()];
}
/** Splits a composer message that starts with `/plan`. Null for any other message. */
export function planRequest(text:string):string|null{
  const match=/^\s*\/plan(?:\s+([\s\S]*))?$/i.exec(text);
  return match?(match[1]??'').trim():null;
}

const STATUS:Record<PlanStep['status'],string>={pending:'Not started',running:'Running',done:'Done',failed:'Failed',skipped:'Skipped'};
const lines=(text:string)=>text.split('\n').map(line=>line.trim()).filter(Boolean);

function PlanEditor({plan,busy,onSave,onCancel}:{plan:Plan;busy:boolean;onSave:(draft:PlanDraft)=>void;onCancel:()=>void}){
  const locked=plan.steps.filter(finished);
  const key=useRef(0);
  const [title,setTitle]=useState(()=>planTitle(plan));
  const [goal,setGoal]=useState(plan.goal);
  const [assumptions,setAssumptions]=useState((plan.assumptions??[]).join('\n'));
  const [questions,setQuestions]=useState((plan.questions??[]).join('\n'));
  const [steps,setSteps]=useState(()=>plan.steps.filter(step=>!finished(step)).map(step=>({key:key.current++,id:step.id as string|undefined,title:step.title,details:step.details??'',done_when:step.done_when,changes_model:step.changes_model!==false})));
  const change=(index:number,patch:Partial<typeof steps[number]>)=>setSteps(list=>list.map((step,at)=>at===index?{...step,...patch}:step));
  const move=(index:number,by:number)=>setSteps(list=>{const next=[...list],[step]=next.splice(index,1);next.splice(index+by,0,step);return next;});
  const ready=!!goal.trim()&&!!steps.length&&steps.every(step=>step.title.trim()&&step.done_when.trim());
  return <form className="plan-editor" onSubmit={event=>{event.preventDefault();if(ready&&!busy)onSave({title:title.trim(),goal,assumptions:lines(assumptions),questions:lines(questions),steps:steps.map(({key:_key,...step})=>step)});}}>
    <label>Plan title<input value={title} maxLength={120} onChange={event=>setTitle(event.target.value)}/></label>
    <label>Goal<textarea rows={2} value={goal} onChange={event=>setGoal(event.target.value)}/></label>
    <label>Assumptions, one per line<textarea rows={3} value={assumptions} onChange={event=>setAssumptions(event.target.value)}/></label>
    <label>Open questions, one per line<textarea rows={2} value={questions} onChange={event=>setQuestions(event.target.value)}/></label>
    {!!locked.length&&<p className="muted">{locked.length===1?'1 finished step stays as it is.':`${locked.length} finished steps stay as they are.`}</p>}
    {steps.map((step,index)=>{
      const number=locked.length+index+1;
      return <fieldset key={step.key} aria-label={`Step ${number}`}>
        <div className="plan-editor-heading"><strong>Step {number}</strong>
          <button type="button" className="icon-button is-up" aria-label={`Move step ${number} up`} disabled={!index} onClick={()=>move(index,-1)}><Icon name="chevron" size={12}/></button>
          <button type="button" className="icon-button is-down" aria-label={`Move step ${number} down`} disabled={index===steps.length-1} onClick={()=>move(index,1)}><Icon name="chevron" size={12}/></button>
          <button type="button" className="icon-button" aria-label={`Remove step ${number}`} disabled={steps.length===1} onClick={()=>setSteps(list=>list.filter((_,at)=>at!==index))}><Icon name="trash" size={12}/></button>
        </div>
        <label>Title<input value={step.title} maxLength={120} onChange={event=>change(index,{title:event.target.value})}/></label>
        <label>Details<textarea rows={2} value={step.details} onChange={event=>change(index,{details:event.target.value})}/></label>
        <label>Done when<input value={step.done_when} onChange={event=>change(index,{done_when:event.target.value})}/></label>
        <label className="plan-editor-check"><input type="checkbox" checked={step.changes_model} onChange={event=>change(index,{changes_model:event.target.checked})}/>Changes the model</label>
      </fieldset>;
    })}
    <button type="button" disabled={locked.length+steps.length>=MAX_STEPS} onClick={()=>setSteps(list=>[...list,{key:key.current++,id:undefined,title:'',details:'',done_when:'',changes_model:true}])}><Icon name="plus" size={12}/>Add step</button>
    <div className="plan-actions"><button type="submit" className="primary-button" disabled={!ready||busy}>Save changes</button><button type="button" disabled={busy} onClick={onCancel}>Cancel</button></div>
  </form>;
}

type Links=Pick<React.ComponentProps<typeof FinishedReply>,'resolveModel'|'onOpenModel'>;
/** The step being worked on. Its progress shows below the card, as for any other reply. */
type Live={step_id:string;stopping?:boolean};

function StepWork({messages,links}:{messages:PlanMessage[];links:Links}){
  return <>{messages.map((entry,index)=>{
    if(entry.role==='user'){
      // Cadpad's own "Step 2 of 5: …" repeats the row above it; the user's answer does not.
      const text=entry.display??entry.text;
      return /^Step \d+ of \d+: /.test(text)?null:<p key={index} className="plan-answer">You: {text}</p>;
    }
    const failure=entry.error?.message;
    return <div key={index}><FinishedReply text={failure&&entry.text.trim()===failure.trim()?'':entry.text} steps={entry.steps} {...links}/>{failure&&<p className="agent-failure" title={entry.error?.code}>{failure}</p>}</div>;
  })}</>;
}

const LONG_GOAL=220;
function Goal({text,children}:{text:string;children:React.ReactNode}){
  const [open,setOpen]=useState(false);
  const long=text.length>LONG_GOAL;
  return <><p className={`plan-goal${long&&!open?' is-short':''}`}>{children}</p>{long&&<button type="button" className="plan-more" aria-expanded={open} onClick={()=>setOpen(!open)}>{open?'Show less':'Show more'}</button>}</>;
}

type PlanProps={
  plan:Plan;live?:Live;
  /** Something else in the chat is running, so the plan cannot be changed now. */
  locked:boolean;busy:boolean;
  /** Why steps cannot run with the chosen assistant, if they cannot. */
  unavailable?:string;cost:string;
  onAction:(action:PlanAction)=>void;onRevise:()=>void;
};
const isOpen=(plan:Plan)=>plan.state==='draft'||plan.state==='paused';
/** The step that is up next, and whether an attempt at it failed. */
function nextStep(plan:Plan){
  const step=plan.steps.find(item=>!finished(item));
  return {step,number:step?plan.steps.indexOf(step)+1:0,failed:plan.state==='paused'&&plan.pause?.reason!=='question'&&!!step&&(step.status==='failed'||!!step.failures)};
}
function planStatus(plan:Plan){
  const progress=`${plan.steps.filter(step=>step.status==='done').length} of ${plan.steps.length} done`;
  return {draft:'Not run yet',running:progress,paused:`Paused, ${progress}`,done:'Finished',discarded:'Discarded'}[plan.state];
}
/** Why the plan waits and what the user can do about it. */
function PlanNotice({plan,unavailable,cost}:Pick<PlanProps,'plan'|'unavailable'|'cost'>){
  const {step,number,failed}=nextStep(plan),left=plan.steps.filter(item=>!finished(item)).length,questions=plan.questions?.length??0;
  if(!isOpen(plan))return null;
  return <>
    {plan.pause&&plan.state==='paused'&&<p className={failed?'agent-failure':plan.pause.reason==='question'?'plan-question':['stopped','undone','restarted'].includes(plan.pause.reason)?'muted':'agent-failure'}>{failed&&<strong>Step {number} didn’t finish. </strong>}{plan.pause.message}{plan.pause.reason==='question'&&<span> Reply below to answer and continue.</span>}</p>}
    {failed&&!unavailable&&<p className="muted">{step?.saved?.length?'What it had already saved stays in the model. ':''}Try step {number} again, skip it, or choose Revise plan and say what to change.</p>}
    {plan.state==='draft'&&!!questions&&<p className="muted">The plan has {questions===1?'an open question':`${questions} open questions`}. Reply to answer {questions===1?'it':'them'} first, or run the plan as it is written.</p>}
    <p className="muted">{unavailable??`${left} ${left===1?'step':'steps'} to run. ${cost}`}</p>
  </>;
}
function PlanActions({plan,locked,busy,unavailable,onAction,onRevise,children}:PlanProps&{children?:React.ReactNode}){
  const {step,number,failed}=nextStep(plan),off=locked||busy,cannotRun=off||!!unavailable||!step;
  if(!isOpen(plan))return null;
  return <div className="plan-actions">
    {plan.state==='draft'
      ?<button type="button" className="primary-button" disabled={cannotRun} onClick={()=>onAction('run')}>Run plan</button>
      :<><button type="button" className="primary-button" disabled={cannotRun} onClick={()=>onAction('retry')}>{failed?`Retry step ${number}`:'Continue'}</button>
        <button type="button" disabled={cannotRun} title="Go on without this step" onClick={()=>onAction('skip')}>Skip step {number||''}</button></>}
    {plan.pause?.reason!=='question'&&<button type="button" disabled={off} title="Say what to change in your next message" onClick={onRevise}>Revise plan</button>}
    {children}
  </div>;
}

/** The plan in the chat: what it is called, how far it is, and what it needs from the user. Its tab has the rest. */
export function PlanCard({onOpen,...props}:PlanProps&{onOpen?:()=>void}){
  const {plan}=props;
  return <section className={`plan-card is-${plan.state}`} aria-label="Plan">
    <header><Icon name="tests" size={16}/><div><strong title={planTitle(plan)}>{planTitle(plan)}</strong><span>Version {plan.version} · <span role="status">{planStatus(plan)}</span></span></div>
      {onOpen&&<button type="button" className="plan-open" title="Open the plan in its own tab" onClick={onOpen}>Open</button>}</header>
    <PlanNotice {...props}/>
    <PlanActions {...props}/>
  </section>;
}

/**
 * The whole plan, in its own tab. It follows the newest version until the user looks back at an older one,
 * which can only be read.
 */
export function PlanDocument({planId,messages,onEdit,onUndo,onMention,model,resolveModel,onOpenModel,...props}:Omit<PlanProps,'plan'>&Links&{
  planId:string;messages:PlanMessage[];
  onEdit:(draft:PlanDraft)=>Promise<boolean>;onUndo:(step:PlanStep)=>void;
  /** Name a step in the chat's next message. */
  onMention:(step:PlanStep)=>void;
  /** The model the plan is about, to link the parts its text names. */
  model?:PlanModel;
}){
  const [version,setVersion]=useState<number|null>(null),[editing,setEditing]=useState(false);
  const versions=planVersions(messages,planId),latest=versions.at(-1);
  const plan=versions.find(item=>item.version===version)??latest;
  useEffect(()=>{setEditing(false);},[plan?.version,plan?.state]);
  const parts=useModelParts(latest?.state==='discarded'?undefined:model);
  if(!plan||!latest)return null;
  const at=versions.indexOf(plan),old=plan!==latest,off=props.locked||props.busy;
  const show=(next:Plan)=>setVersion(next===latest?null:next.version);
  const shown=(text:string)=><PlanText text={text} parts={parts} model={model}/>;
  const list=(title:string,items?:string[])=>!!items?.length&&<div className="plan-notes"><h4>{title}</h4><ul>{items.map((item,index)=><li key={index}>{shown(item)}</li>)}</ul></div>;
  return <section className={`plan-page is-${old?'old':plan.state}`} aria-label="Plan document">
    <header>
      <h2>{planTitle(plan)}</h2>
      <div className="plan-page-bar">
        <nav aria-label="Plan versions">
          <button type="button" className="icon-button is-back" aria-label="Older version" title="Older version" disabled={at<=0} onClick={()=>show(versions[at-1])}><Icon name="chevron" size={13}/></button>
          <span>{latest.version===1?'Version 1':`Version ${plan.version} of ${latest.version}`}</span>
          <button type="button" className="icon-button" aria-label="Newer version" title="Newer version" disabled={!old} onClick={()=>show(versions[at+1])}><Icon name="chevron" size={13}/></button>
        </nav>
        <span role="status">{old?`Replaced by version ${latest.version}`:planStatus(plan)}</span>
      </div>
    </header>
    {editing&&!old&&isOpen(plan)?<PlanEditor plan={plan} busy={off} onSave={draft=>void onEdit(draft)} onCancel={()=>setEditing(false)}/>:<>
      <Goal text={plan.goal}>{shown(plan.goal)}</Goal>
      {list('Questions',plan.questions)}
      <ol className="plan-steps">{plan.steps.map((step,index)=>{
        const work=old||props.live?.step_id===step.id?[]:messages.filter(entry=>entry.plan_step?.plan_id===plan.id&&entry.plan_step.step_id===step.id);
        return <li key={step.id} className={`plan-step is-${step.status}`}>
          <span className="plan-step-mark" aria-hidden="true">{step.status==='done'?'✓':step.status==='failed'?'!':step.status==='skipped'?'–':index+1}</span>
          <div className="plan-step-body">
            <p className="plan-step-title">{shown(step.title)}<span className={step.status==='pending'?'visually-hidden':'plan-step-status'}>{STATUS[step.status]}</span>{!old&&<button type="button" className="icon-button plan-mention" aria-label={`Mention step ${index+1} in chat`} title="Mention this step in chat" onClick={()=>onMention(step)}><Icon name="chat" size={12}/></button>}</p>
            <div className="plan-step-text">{!!step.details&&<p>{shown(step.details)}</p>}<p><strong>Done when:</strong> {shown(step.done_when)}</p></div>
            {finished(step)&&!!step.result&&<p>{shown(step.result)}</p>}
            {!!step.saved?.length&&<ul className="plan-saved">{step.saved.map((line,at)=><li key={at}>{line}</li>)}</ul>}
            {!!work.length&&<details className="plan-work"><summary>What the assistant did</summary><StepWork messages={work} links={{resolveModel,onOpenModel}}/></details>}
            {!old&&step.status==='done'&&!!step.saved?.length&&plan.state!=='running'&&<button type="button" className="message-revert" disabled={off} title="Undo what this step changed and keep the other steps" onClick={()=>onUndo(step)}><Icon name="undo" size={12}/>Undo step</button>}
          </div>
        </li>;
      })}</ol>
      {list('Assumptions',plan.assumptions)}
      {!old&&<>
        {plan.state==='done'&&<PlanSummary plan={plan}/>}
        <PlanNotice {...props} plan={plan}/>
        <PlanActions {...props} plan={plan}>
          <button type="button" disabled={off} onClick={()=>setEditing(true)}>Edit steps</button>
          <button type="button" disabled={off} onClick={()=>props.onAction('discard')}>Discard</button>
        </PlanActions>
      </>}
    </>}
  </section>;
}

/** Says which step the work below the card belongs to. */
export function PlanStepHeading({plan,step}:{plan:Plan;step:string}){
  const at=plan.steps.findIndex(item=>item.id===step);
  return at<0?null:<p className="plan-live-step">Step {at+1} of {plan.steps.length}: {plan.steps[at].title}</p>;
}

function PlanSummary({plan}:{plan:Plan}){
  const titles=(status:PlanStep['status'])=>plan.steps.filter(step=>step.status===status).map(step=>step.title).join(', ');
  const changed=[...new Set(plan.steps.flatMap(step=>step.status==='done'?step.saved??[]:[]))];
  const retried=plan.steps.filter(step=>step.status==='done'&&step.failures).map(step=>step.title).join(', ');
  return <dl className="plan-summary">
    <dt>Changed</dt><dd>{changed.length?changed.join('; '):'Nothing'}</dd>
    {retried&&<><dt>Failed, then done</dt><dd>{retried}</dd></>}
    {titles('skipped')&&<><dt>Skipped</dt><dd>{titles('skipped')}</dd></>}
  </dl>;
}
