import React,{useEffect,useRef,useState} from 'react';
import {FinishedReply,LiveReply,type AgentStep} from './agent-steps';
import {Icon} from './ui';

/** Mirrors `plan::Plan` in crates/agent. */
export type PlanStep={id:string;title:string;details?:string;done_when:string;changes_model?:boolean;status:'pending'|'running'|'done'|'failed'|'skipped';attempts?:number;failures?:number;result?:string;saved?:string[]};
export type Plan={id:string;version:number;state:'draft'|'running'|'paused'|'done'|'discarded';goal:string;assumptions?:string[];questions?:string[];steps:PlanStep[];pause?:{reason:'failed'|'question'|'budget'|'credits'|'stopped'|'restarted'|'undone';message:string}};
export type StepRef={plan_id:string;step_id:string};
export type PlanAction='run'|'retry'|'skip'|'discard'|'stop';
export type PlanDraft={goal:string;assumptions:string[];questions:string[];steps:{id?:string;title:string;details:string;done_when:string;changes_model:boolean}[]};
type PlanMessage={role:string;text:string;display?:string;steps?:AgentStep[];state?:string;error?:{code:string;message:string}|null;plan?:Plan;plan_step?:StepRef};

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
  const [goal,setGoal]=useState(plan.goal);
  const [assumptions,setAssumptions]=useState((plan.assumptions??[]).join('\n'));
  const [questions,setQuestions]=useState((plan.questions??[]).join('\n'));
  const [steps,setSteps]=useState(()=>plan.steps.filter(step=>!finished(step)).map(step=>({key:key.current++,id:step.id as string|undefined,title:step.title,details:step.details??'',done_when:step.done_when,changes_model:step.changes_model!==false})));
  const change=(index:number,patch:Partial<typeof steps[number]>)=>setSteps(list=>list.map((step,at)=>at===index?{...step,...patch}:step));
  const move=(index:number,by:number)=>setSteps(list=>{const next=[...list],[step]=next.splice(index,1);next.splice(index+by,0,step);return next;});
  const ready=!!goal.trim()&&!!steps.length&&steps.every(step=>step.title.trim()&&step.done_when.trim());
  return <form className="plan-editor" onSubmit={event=>{event.preventDefault();if(ready&&!busy)onSave({goal,assumptions:lines(assumptions),questions:lines(questions),steps:steps.map(({key:_key,...step})=>step)});}}>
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
type Live={step_id:string;steps:AgentStep[];activity:string;startedAt?:number;stopping?:boolean};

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

/** The plan in the chat: review it, run it, and follow its steps. */
export function PlanCard({plan,messages,live,locked,busy,unavailable,cost,onAction,onEdit,onUndo,onRevise,...links}:{
  plan:Plan;messages:PlanMessage[];live?:Live;
  /** Something else in the chat is running, so the plan cannot be changed now. */
  locked:boolean;busy:boolean;
  /** Why steps cannot run with the chosen assistant, if they cannot. */
  unavailable?:string;cost:string;
  onAction:(action:PlanAction)=>void;onEdit:(draft:PlanDraft)=>Promise<boolean>;onUndo:(step:PlanStep)=>void;onRevise:()=>void;
}&Links){
  const [editing,setEditing]=useState(false);
  useEffect(()=>{setEditing(false);},[plan.id,plan.version,plan.state]);
  const open=plan.state==='draft'||plan.state==='paused';
  const off=locked||busy;
  const done=plan.steps.filter(step=>step.status==='done').length,left=plan.steps.filter(step=>!finished(step)).length;
  const next=plan.steps.find(step=>!finished(step));
  const count=(n:number)=>`${n} ${n===1?'step':'steps'}`;
  const status=plan.state==='running'?`${done} of ${count(plan.steps.length)} done`:plan.state==='paused'?`Paused, ${done} of ${count(plan.steps.length)} done`:plan.state==='done'?'Finished':plan.state==='discarded'?'Discarded':'Not run yet';
  return <section className={`plan-card is-${plan.state}`} aria-label="Plan">
    <header><strong>Plan</strong><span>Version {plan.version}</span><span role="status">{status}</span></header>
    {editing&&open?<PlanEditor plan={plan} busy={off} onSave={draft=>void onEdit(draft)} onCancel={()=>setEditing(false)}/>:<>
      <p className="plan-goal">{plan.goal}</p>
      {!!plan.assumptions?.length&&<div className="plan-notes"><h4>Assumptions</h4><ul>{plan.assumptions.map((item,index)=><li key={index}>{item}</li>)}</ul></div>}
      {!!plan.questions?.length&&<div className="plan-notes"><h4>Questions</h4><ul>{plan.questions.map((item,index)=><li key={index}>{item}</li>)}</ul></div>}
      <ol className="plan-steps">{plan.steps.map((step,index)=>{
        const work=messages.filter(entry=>entry.plan_step?.plan_id===plan.id&&entry.plan_step.step_id===step.id);
        const running=live?.step_id===step.id?live:undefined;
        return <li key={step.id} className={`plan-step is-${step.status}`}>
          <span className="plan-step-mark" aria-hidden="true">{step.status==='done'?'✓':step.status==='failed'?'!':step.status==='skipped'?'–':index+1}</span>
          <div className="plan-step-body">
            <p className="plan-step-title">{step.title}<span className={step.status==='pending'?'visually-hidden':'plan-step-status'}>{STATUS[step.status]}</span></p>
            {(plan.state==='draft'||!finished(step))&&!!step.details&&<p className="plan-step-details">{step.details}</p>}
            {(plan.state==='draft'||!finished(step))&&<p className="plan-step-details">Done when: {step.done_when}</p>}
            {finished(step)&&!!step.result&&<p className="plan-step-details">{step.result}</p>}
            {!!step.saved?.length&&<ul className="plan-saved">{step.saved.map((line,at)=><li key={at}>{line}</li>)}</ul>}
            {running?<div className="plan-live" aria-live="polite"><LiveReply steps={running.steps} activity={running.activity} startedAt={running.startedAt} stopping={running.stopping} {...links}/></div>
              :!!work.length&&<details className="plan-work"><summary>What the assistant did</summary><StepWork messages={work} links={links}/></details>}
            {step.status==='done'&&!!step.saved?.length&&plan.state!=='running'&&<button type="button" className="message-revert" disabled={off} title="Undo what this step changed and keep the other steps" onClick={()=>onUndo(step)}><Icon name="undo" size={12}/>Undo step</button>}
          </div>
        </li>;
      })}</ol>
      {plan.state==='done'&&<PlanSummary plan={plan}/>}
      {plan.pause&&plan.state==='paused'&&<p className={plan.pause.reason==='question'?'plan-question':plan.pause.reason==='stopped'||plan.pause.reason==='undone'||plan.pause.reason==='restarted'?'muted':'agent-failure'}>{plan.pause.message}{plan.pause.reason==='question'&&<span> Reply below to answer and continue.</span>}</p>}
      {open&&<p className="muted">{unavailable??`${count(left)} to run. ${cost}`}</p>}
      {open&&<div className="plan-actions">
        {plan.state==='draft'
          ?<button type="button" className="primary-button" disabled={off||!!unavailable||!next} onClick={()=>onAction('run')}>Run plan</button>
          :<><button type="button" className="primary-button" disabled={off||!!unavailable||!next} onClick={()=>onAction('retry')}>{next?.status==='failed'||next?.failures?'Retry':'Continue'}</button>
            <button type="button" disabled={off||!!unavailable||!next} title="Go on without this step" onClick={()=>onAction('skip')}>Skip</button></>}
        {plan.pause?.reason!=='question'&&<button type="button" disabled={off} title="Say what to change in your next message" onClick={onRevise}>Revise plan</button>}
        <button type="button" disabled={off} onClick={()=>setEditing(true)}>Edit steps</button>
        <button type="button" disabled={off} onClick={()=>onAction('discard')}>Discard</button>
      </div>}
      {plan.state==='running'&&<div className="plan-actions"><button type="button" disabled={busy||live?.stopping} onClick={()=>onAction('stop')}>Stop plan</button></div>}
    </>}
  </section>;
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
