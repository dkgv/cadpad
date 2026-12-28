import React,{useCallback,useEffect,useMemo,useRef,useState,createContext,useContext} from 'react';
import {MentionTextarea,type MentionItem} from './mention-textarea';
import {parseTokens,pickWord,withoutModelNames,type PickGeometry} from './requirement-tokens';
import {useChipHover} from './chip-preview';
import {useLengthUnit} from './units';
import {Icon} from './ui';
import {InstancePicker,PlacementChoices,PlacementPicker} from './placement-picker';
import {chooseInstanceOf,choosePlacementOf,placementSearchKey} from './placement-review';
import {
  STATUS_TEXT,FINDING_TEXT,allowancePrompt,isClash,resultWording,answersPrompt,approveBlock,canAccept,errorsOf,findingStates,formatDiagnosticMessage,formatQuantity,headlinePrimitive,highlightSegments,needsApproval,notRun,
  numbersAlreadyShown,readableDetails,TEST_STATE_TEXT,testState,testSummary,timeAgo,type TestState,pairText,partNames,printDiff,reviewRows,pruneSelection,questionsOf,readResult,removeRulePrompt,reviewHashes,resultIsPrevious,sliceScalars,stateStrip,statusOf,statusTone,toggleSelection,
  type Diagnostic,type Finding,type PrimitiveResult,type ProsePrintAdvisory,type Question,type RequirementInfo,type RequirementRun,type ResultView,type Worst,
} from './requirement-review';

export type CardActions={
  busy:string|null;agentBusy:boolean;run:RequirementRun|null;
  approve:(info:RequirementInfo)=>void;remove:(info:RequirementInfo)=>void;start:(info:RequirementInfo)=>void;cancel:(runId:string)=>void;
  crossCheck:(info:RequirementInfo)=>Promise<ProsePrintAdvisory>;
  /** Send a prompt to the assistant (the only way an edit to a requirement happens). */
  ask:(prompt:string,info:RequirementInfo)=>Promise<void>|void;
  editWording:(info:RequirementInfo)=>void;
  /** Re-open the requirement composer and start face picking on the canvas (for E_FACE_UNIDENTIFIED). */
  pickFaceAgain?:(info:RequirementInfo)=>void;
  replay:(info:RequirementInfo,primitiveId:string,sample:Worst,passed:boolean)=>Promise<void>;
  /** Show the draft's planned states in a temporary viewer, before approving it. */
  preview?:(info:RequirementInfo)=>Promise<void>;
  openAssistant?:()=>void;
  /** Names of the project's models, so a part's model can be told apart from the part in a title. */
  modelLabels?:string[];
  /** Requirements waiting in the frontend run queue, and taking one out of it. */
  queued?:string[];dequeue?:(id:string)=>void;
  /** Workspace the placement commands run in (placements belong to the project), and a catalog refresh after one is placed. */
  placementWorkspace?:(info:RequirementInfo)=>string;refresh?:()=>void;
};

type ModelTarget={entry:string;builder:string};

const normalizeMentionPath=(path:string)=>path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');

/** Split plain text on `@path` mentions that resolve to a project model, file, or folder. */
function renderTextWithMentions(
  text:string,
  resolveModel?:(path:string)=>ModelTarget|undefined,
  onOpenModel?:(entry:string,builder:string)=>void,
  knownFiles?:Set<string>,
  knownFolders?:Set<string>,
  keyPrefix='t',
  hover?:(target:{entry:string;builder:string;part?:string}|string|undefined)=>React.HTMLAttributes<HTMLElement>,
):React.ReactNode[]{
  if((!resolveModel||!onOpenModel)&&!knownFiles?.size&&!knownFolders?.size)return [<React.Fragment key={keyPrefix}>{text}</React.Fragment>];
  const out:React.ReactNode[]=[];
  const pattern=/(^|[\s\n])@([^\s@]+)/g;
  let last=0,match:RegExpExecArray|null,index=0;
  while((match=pattern.exec(text))){
    const prefix=match[1],rawToken=match[2];
    const clean=rawToken.replace(/[.,:;)?!]+$/,'');
    const trailing=rawToken.slice(clean.length);
    const normalized=clean?normalizeMentionPath(clean):'';
    const target=clean&&resolveModel&&onOpenModel?resolveModel(clean):undefined;
    const isKnownFolder=!!(normalized&&knownFolders?.has(normalized));
    const isKnownFile=!!(normalized&&knownFiles?.has(normalized));
    if(!target&&!isKnownFolder&&!isKnownFile)continue;
    const atStart=match.index+prefix.length;
    if(atStart>last)out.push(<React.Fragment key={`${keyPrefix}-s${index}`}>{text.slice(last,atStart)}</React.Fragment>);
    if(target&&onOpenModel){
      out.push(<button type="button" key={`${keyPrefix}-m${index}`} className="req-chip is-link" title={target.builder&&target.builder!=='$file'?`${target.entry}#${target.builder}`:target.entry} onClick={()=>onOpenModel(target.entry,target.builder)} {...hover?.(target)}>@{clean}</button>);
    }else{
      out.push(<span key={`${keyPrefix}-m${index}`} className={`req-chip${isKnownFolder?' folder-chip':''}`} title={normalized} {...(isKnownFile?hover?.(normalized):{})}>@{clean}</span>);
    }
    if(trailing)out.push(<React.Fragment key={`${keyPrefix}-e${index}`}>{trailing}</React.Fragment>);
    last=match.index+match[0].length;
    index++;
  }
  if(last<text.length)out.push(<React.Fragment key={`${keyPrefix}-tail`}>{text.slice(last)}</React.Fragment>);
  return out.length?out:[<React.Fragment key={keyPrefix}>{text}</React.Fragment>];
}

/** A canvas pick, drawn like the Assistant's geometry references: its letter, then where it lies. */
export function FaceChip({letter,part,geometry,...hover}:{letter:string;part:string;geometry?:PickGeometry}&React.HTMLAttributes<HTMLSpanElement>){
  const word=pickWord(geometry);
  return <span className="req-chip req-face-chip" title={`${word} ${letter} on ${part}`} {...hover}><b className="reference-letter">{letter}</b>{word}<span className="req-face-on"> on {part}</span></span>;
}

/** Requirement text with `@[Label](entry#builder)` tokens (and optional `@path` model/file/folder mentions) drawn as chips. */
/** Plan steps a message can name as `@step:<start of the step's ID>`. */
export const PlanSteps=createContext<Map<string,{label:string;open?:()=>void}>>(new Map());
function StepChip({id}:{id:string}){
  const step=useContext(PlanSteps).get(id);
  return step?.open?<button type="button" className="req-chip is-link" title="Open the plan" onClick={step.open}>{step.label}</button>:<span className="req-chip">{step?.label??'Plan step'}</span>;
}
const STEP_MENTION=/(?<=^|\s)@step:([\w-]{2,})/;

export function ChipText({raw,resolveModel,onOpenModel,knownFiles,knownFolders}:{raw:string;resolveModel?:(path:string)=>ModelTarget|undefined;onOpenModel?:(entry:string,builder:string)=>void;knownFiles?:string[];knownFolders?:string[]}){
  const fileSet=useMemo(()=>knownFiles?.length?new Set(knownFiles.map(normalizeMentionPath)):undefined,[knownFiles]);
  const folderSet=useMemo(()=>knownFolders?.length?new Set(knownFolders.map(normalizeMentionPath)):undefined,[knownFolders]);
  const {hover,node}=useChipHover();
  return <>{parseTokens(raw).map((segment,index)=>segment.kind==='text'
    ?<React.Fragment key={index}>{segment.text.split(STEP_MENTION).map((piece,at)=>at%2?<StepChip key={at} id={piece}/>:<React.Fragment key={at}>{renderTextWithMentions(piece,resolveModel,onOpenModel,fileSet,folderSet,`seg-${index}-${at}`,hover)}</React.Fragment>)}</React.Fragment>
    :segment.kind==='face'
      ?<FaceChip key={index} letter={segment.letter} part={segment.label} geometry={segment.geometry} {...hover(segment.target)}/>
    :onOpenModel
      ?<button type="button" key={index} className="req-chip is-link" title={segment.part?`${segment.entry} / ${segment.part}`:segment.entry} onClick={()=>onOpenModel(segment.entry,segment.builder)} {...hover(segment)}>{segment.label}</button>
      :<span key={index} className="req-chip" title={segment.part?`${segment.entry} / ${segment.part}`:segment.entry} {...hover(segment)}>{segment.label}</span>)}{node}</>;
}
/** Capitalise a plain word; names like `clamp_2` stay as written (mirrors core's print). */
const sentence=(text:string)=>/^\p{L}+(\s|$)/u.test(text)?text.charAt(0).toUpperCase()+text.slice(1):text;
const Badge=({status,children}:{status:ReturnType<typeof statusOf>;children?:React.ReactNode})=><span className={`rq-badge ${statusTone(status)}`}>{children??STATUS_TEXT[status]}</span>;

// ---------------------------------------------------------------- questions

/** Format `path/to/file.py#builder(/part)` options into a concise title + muted folder path; plain options stay as-is. */
function formatOption(option:string):{title:string;detail?:string}{
  const hash=option.indexOf('#');
  if(hash<=0||/\s/.test(option))return {title:option};
  const entry=option.slice(0,hash),rest=option.slice(hash+1);
  if(!rest)return {title:option};
  const slash=rest.indexOf('/');
  const builder=slash<0?rest:rest.slice(0,slash),part=slash<0?undefined:rest.slice(slash+1);
  const file=entry.split('/').at(-1)||entry;
  const dir=entry.slice(0,entry.length-file.length).replace(/\/$/,'');
  const stem=file.replace(/\.[^.]+$/,'');
  const title=part?`${part} · ${file}`:(builder==='$file'||builder===stem?file:`${builder} · ${file}`);
  return {title,detail:dir||undefined};
}

/** How long the "answers sent" confirmation stays before the card disappears. */
const SENT_NOTICE_MS=4000;

/**
 * One question at a time (P1.75). Answers go to the assistant as a single message; the user never edits the IR.
 * `E_VAGUE` / `ask_user` diagnostics supply the question and options; the first option is the suggestion.
 */
export function QuestionFlow({info,questions,agentBusy,onSend,mentionItems,mentionWorkspace,openModels}:{info:RequirementInfo;questions:Question[];agentBusy:boolean;onSend:(prompt:string,display?:string)=>Promise<void>|void;mentionItems?:MentionItem[];mentionWorkspace?:string;openModels?:string[]}){
  const signature=questions.map(item=>item.key).join('\n');
  const [answers,setAnswers]=useState<Record<string,{answer:string;suggested:boolean}>>({});
  const [reopened,setReopened]=useState<string|null>(null),[choice,setChoice]=useState(''),[isOther,setIsOther]=useState(false),[otherText,setOtherText]=useState(''),[sent,setSent]=useState(''),[error,setError]=useState('');
  useEffect(()=>{setAnswers({});setReopened(null);setError('');},[info.id,signature]);
  // The confirmation is a moment's feedback, not chat content: it clears itself.
  const [noticeDone,setNoticeDone]=useState('');
  useEffect(()=>{
    if(sent!==signature||noticeDone===signature)return;
    const timer=setTimeout(()=>setNoticeDone(signature),SENT_NOTICE_MS);
    return ()=>clearTimeout(timer);
  },[sent,signature,noticeDone]);
  const open=reopened?questions.find(item=>item.key===reopened):questions.find(item=>!answers[item.key]);
  useEffect(()=>{
    if(!open)return;
    const prev=answers[open.key]?.answer;
    if(prev!==undefined&&open.options.length&&!open.options.includes(prev)){
      setIsOther(true);setOtherText(prev);setChoice(open.options[0]??'');
    }else{
      setIsOther(false);setOtherText('');setChoice(prev??open.options[0]??'');
    }
  },[open?.key]);
  const position=open?questions.indexOf(open)+1:questions.length;
  async function finish(next:Record<string,{answer:string;suggested:boolean}>){
    setError('');
    try{
      const prompt=answersPrompt(info,questions.map(question=>({question,...next[question.key]})));
      await onSend(prompt.text,prompt.display);
      setSent(signature);
    }catch(value){setError(value instanceof Error?value.message:String(value));}
  }
  function answer(question:Question,value:string,suggested:boolean){
    const next={...answers,[question.key]:{answer:value,suggested}};
    setAnswers(next);setReopened(null);
    if(questions.every(item=>next[item.key]))void finish(next);
  }
  function useSuggested(){
    const next={...answers};
    for(const question of questions)if(!next[question.key]&&question.options.length)next[question.key]={answer:question.options[0],suggested:true};
    setAnswers(next);setReopened(null);
    if(questions.every(item=>next[item.key]))void finish(next);
  }
  const answered=questions.filter(item=>answers[item.key]);
  const remaining=questions.filter(item=>!answers[item.key]);
  const effective=open?(isOther?otherText.trim():choice.trim()):'';
  if(sent===signature&&noticeDone===signature)return null;
  if(sent===signature)return <section className="rq-card rq-question" aria-label="Question sent"><p role="status" className="muted">Your answers went to the assistant. It will update the requirement for you to review.</p></section>;
  return <section className="rq-card rq-question" aria-label={`Question about ${info.name}`}>
    <div className="rq-head"><strong>Quick question · {info.name}</strong><span className="muted" aria-live="polite">{open?`${position} of ${questions.length}`:'All answered'}</span></div>
    {answered.length>0&&<ul className="rq-answered" aria-label="Your answers so far">{answered.map(item=><li key={item.key}><span>{item.quote||item.at}: <b>{answers[item.key].answer}</b></span><button type="button" className="rq-link" onClick={()=>setReopened(item.key)}>Change</button></li>)}</ul>}
    {open&&<form onSubmit={event=>{event.preventDefault();if(effective)answer(open,effective,!isOther&&!!open.options.length&&choice===open.options[0]);}}>
      {open.quote&&<p className="rq-quote" aria-label="Your sentence"><ChipText raw={sliceScalars(info.text,0,open.span![0])}/><mark><ChipText raw={open.quote}/></mark><ChipText raw={sliceScalars(info.text,open.span![1],Infinity)}/></p>}
      <fieldset className="rq-options"><legend className="rq-question-text">{open.question}</legend>
        {open.options.map((option,index)=>{
          const formatted=formatOption(option);
          return <label key={option} className={!isOther&&choice===option?'on':''} title={formatted.detail?option:undefined}><input type="radio" name={`q-${open.key}`} value={option} checked={!isOther&&choice===option} onChange={()=>{setIsOther(false);setChoice(option);}} autoFocus={index===0}/><span className="rq-option-body"><span className="rq-option-title">{formatted.title}{index===0&&<small className="rq-suggested">Suggested</small>}</span>{formatted.detail&&<small className="rq-option-detail">{formatted.detail}</small>}</span></label>;
        })}
        {open.options.length>0&&<label className={isOther?'on':''}><input type="radio" name={`q-${open.key}`} value="__other__" checked={isOther} onChange={()=>setIsOther(true)}/><span>Other…</span></label>}
        {(isOther||!open.options.length)&&(mentionItems
          ?<MentionTextarea className="rq-answer-text" rows={2} aria-label="Your answer" value={isOther?otherText:choice} onValueChange={value=>isOther?setOtherText(value):setChoice(value)} items={mentionItems} workspace={mentionWorkspace} openModels={openModels} placeholder="Type your answer… Type @ to tag files or folders" autoFocus={isOther||!open.options.length} onKeyDown={event=>{if(!event.defaultPrevented&&event.key==='Enter'&&!event.shiftKey&&!event.nativeEvent.isComposing){event.preventDefault();if(effective&&!agentBusy)answer(open,effective,!isOther&&!!open.options.length&&choice===open.options[0]);}}}/>
          :<input type="text" className="rq-answer-text" aria-label="Your answer" value={isOther?otherText:choice} onChange={event=>isOther?setOtherText(event.target.value):setChoice(event.target.value)} placeholder="Type your answer…" autoFocus={isOther||!open.options.length}/>)}
      </fieldset>
      <div className="rq-actions"><button type="submit" className="primary-button" disabled={!effective||agentBusy}>{remaining.length>1||reopened?'Next':'Send answers'}</button>
        {remaining.length>1&&remaining.every(item=>item.options.length)&&<button type="button" onClick={useSuggested}>Use suggested for the rest</button>}</div>
    </form>}
    {error&&<p role="alert" className="error">{error}</p>}
  </section>;
}

// ------------------------------------------------------------------ review

const plainProse=(raw:string)=>parseTokens(raw).map(seg=>seg.kind==='text'?seg.text:seg.label).join('').trim().replace(/\.+$/,'').toLowerCase();
const isDuplicateTitle=(name:string,text:string)=>!!name.trim()&&name.trim().replace(/\.+$/,'').toLowerCase()===plainProse(text);

/** Normalize a saved print sentence before display: collapse single-member `* (part)` globs and replace generic `model/item_N` names with the matching chip label when unambiguous. */
export function cleanCheckText(text:string,rawText:string):string{
  let cleaned=text.replace(/(^|[\s,;(])\* \(([^(),]+)\)/g,'$1$2');
  const chips=parseTokens(rawText).filter((seg):seg is Extract<ReturnType<typeof parseTokens>[number],{kind:'token'}>=>seg.kind==='token'&&!!seg.label);
  if(chips.length){
    const unmentioned=chips.filter(chip=>!cleaned.toLowerCase().includes(chip.label.toLowerCase()));
    if(unmentioned.length===1){
      cleaned=cleaned.replace(/\bmodel(?:\/item_\d+)?\b/g,unmentioned[0].label);
    }
  }
  return cleaned;
}

/** Render a compiled check line with `@` chips from `rawText` embedded wherever their label appears. */
export function CheckTextWithChips({text,rawText}:{text:string;rawText:string}){
  const normalized=cleanCheckText(text,rawText);
  const chips=parseTokens(rawText).filter((seg):seg is Extract<ReturnType<typeof parseTokens>[number],{kind:'token'}>=>seg.kind==='token');
  if(!chips.length)return <>{normalized}</>;
  const byLower=new Map<string,typeof chips[number]>();
  for(const chip of chips)if(chip.label)byLower.set(chip.label.toLowerCase(),chip);
  const labels=[...new Set(chips.map(c=>c.label).filter(Boolean))].sort((a,b)=>b.length-a.length);
  if(!labels.length)return <>{normalized}</>;
  const escaped=labels.map(l=>l.replace(/[.*+?^${}()|[\]\\]/g,'\\$&'));
  const re=new RegExp(`(${escaped.join('|')})`,'gi');
  const parts=normalized.split(re);
  return <>{parts.map((part,index)=>{
    const chip=byLower.get(part.toLowerCase());
    return chip?<span key={index} className="req-chip" title={chip.part?`${chip.entry} / ${chip.part}`:chip.entry}>{chip.label}</span>:<React.Fragment key={index}>{part}</React.Fragment>;
  })}</>;
}

/** The placement choices the checker attached to a requirement: where two models sit together, or which placed copy is meant. */
function PlacementFixes({info,actions}:{info:RequirementInfo;actions:CardActions}){
  const workspace=actions.placementWorkspace?.(info);
  const placements=useMemo(()=>{
    const seen=new Set<string>(),out:NonNullable<ReturnType<typeof choosePlacementOf>>[]=[];
    for(const item of info.diagnostics??[]){
      const fix=choosePlacementOf(item.fix);if(!fix)continue;
      const key=placementSearchKey(fix);
      if(!seen.has(key)){seen.add(key);out.push(fix);}
    }
    return out;
  },[info.diagnostics]);
  const instances=useMemo(()=>(info.diagnostics??[]).flatMap(item=>{const fix=chooseInstanceOf(item.fix);return fix?[fix]:[];}),[info.diagnostics]);
  const [applied,setApplied]=useState('');
  if(!placements.length&&!instances.length)return applied?<p className="rq-callout blue" role="status"><span>{applied}</span></p>:null;
  return <>
    {workspace!==undefined&&placements.map(fix=><PlacementPicker key={placementSearchKey(fix)} fix={fix} requirementId={info.id} workspace={workspace} onPlaced={actions.refresh}/>)}
    {workspace!==undefined&&instances.map((fix,index)=><InstancePicker key={index} fix={fix} requirementId={info.id} workspace={workspace} onApplied={message=>{setApplied(message);actions.refresh?.();}}/>)}
  </>;
}
const hasPlacementFix=(info:RequirementInfo)=>(info.diagnostics??[]).some(item=>item.fix?.kind==='choose_placement'||item.fix?.kind==='choose_instance');

/** An approved requirement whose models are no longer placed together: the placement's own reasons, then the options. */
function PlacementState({info,result,actions}:{info:RequirementInfo;result:ResultView|null;actions:CardActions}){
  const workspace=actions.placementWorkspace?.(info);
  return <>
    <p className="rq-lede">These models are not placed together, so the requirement cannot be checked yet.</p>
    {(result?.reasons??[]).map((reason,index)=><p key={index} className="rq-kv">{reason}</p>)}
    <PlacementFixes info={info} actions={actions}/>
    {!hasPlacementFix(info)&&(workspace!==undefined
      ?<PlacementChoices requirementId={info.id} workspace={workspace} onPlaced={actions.refresh}/>
      :<p className="rq-hint">Choose a placement once the options are listed for this requirement.</p>)}
  </>;
}

function ReviewBody({info,actions,previous,hideTitleProse}:{info:RequirementInfo;actions:CardActions;previous?:ResultView|null;hideTitleProse?:boolean}){
  const [linked,setLinked]=useState<string|null>(null);
  const print=info.print,lines=[...(print?.sets??[]),...(print?.lines??[])];
  const segments=useMemo(()=>highlightSegments(info.text,print,info.diagnostics),[info.text,print,info.diagnostics]);
  const uncovered=segments.filter(item=>item.kind==='uncovered');
  const warnings=(info.diagnostics??[]).filter(item=>item.severity==='warning'&&item.code!=='W_COVER_TEXT');
  // A placement choice is shown as the picker itself; the engine's text for it is meant for the assistant.
  const errors=errorsOf(info.diagnostics).filter(item=>item.fix?.kind!=='choose_placement');
  const faceErrors=errors.filter(item=>item.code==='E_FACE_UNIDENTIFIED');
  const otherErrors=errors.filter(item=>item.code!=='E_FACE_UNIDENTIFIED');
  const edited=info.approval==='edited_since_approval';
  const diff=edited?printDiff(info.approved?.print,print):[];
  const numbered=(print?.lines??[]);
  const hasInferred=segments.some(item=>item.kind==='inferred');
  const hasUncovered=uncovered.length>0;
  const singleUnified=!!print&&numbered.length===1&&!print.sets.length&&!hasInferred&&!hasUncovered&&!edited&&!errors.length&&!warnings.length;
  // One check that says what the title already says is not worth a list.
  const repeatsTitle=!!hideTitleProse&&numbered.length===1&&!numbered[0].inferred&&!print?.sets.length&&isDuplicateTitle(numbered[0].text,info.text);
  const listed=!singleUnified&&!repeatsTitle;
  const showNumbers=!!print?.numbers_chosen&&!numbersAlreadyShown(print.numbers_chosen,[info.text,...lines.map(line=>line.text)].join(' '));
  return <>
    {!hideTitleProse&&!singleUnified&&<>
      {print&&(hasInferred||hasUncovered)&&<span className="rq-label">Your wording</span>}
      <p className="rq-prose" aria-label="Your requirement with what was understood">{segments.map((item,index)=>{
        const on=!!item.claim&&linked===item.claim;
        if(item.kind==='covered'||item.kind==='inferred')return <span key={index} className={`cov${item.kind==='inferred'?' inf':''}${on?' on':''}`} tabIndex={0} data-claim={item.claim} aria-label={item.kind==='inferred'?'Read between the lines':'Understood'} onMouseEnter={()=>setLinked(item.claim??null)} onMouseLeave={()=>setLinked(null)} onFocus={()=>setLinked(item.claim??null)} onBlur={()=>setLinked(null)}><ChipText raw={item.raw}/></span>;
        if(item.kind==='uncovered')return <span key={index} className="unc" title="Not checked: Cadpad can't measure this"><ChipText raw={item.raw}/></span>;
        return <span key={index}><ChipText raw={item.raw}/></span>;
      })}</p>
      {print&&(hasInferred||hasUncovered)&&<div className="rq-legend" aria-hidden="true"><span><i className="l-cov"/>understood</span>{hasInferred&&<span><i className="l-inf"/>read between the lines</span>}{hasUncovered&&<span><i className="l-unc"/>not checked</span>}</div>}
    </>}
    {uncovered.length>0&&<div className="rq-callout warn" role="note"><div><b>{uncovered.map((item,index)=><React.Fragment key={index}>{index>0&&' and '}“<ChipText raw={item.raw.replace(/^[\s,.;:]+|[\s,.;:]+$/g,'')}/>”</React.Fragment>)} won’t be checked.</b> Cadpad can’t measure {uncovered.length===1?'it':'them'}, so the result will say so.</div></div>}
    {faceErrors.length>0&&<div className="rq-callout bad" role="alert" id={`block-${info.id}`}>
      <div>
        <b>{faceErrors.length===1?'A picked face could not be identified':'Picked faces could not be identified'}</b>
        {faceErrors.length===1
          ?<p title={faceErrors[0].message}>{formatDiagnosticMessage(faceErrors[0].message)}</p>
          :<ul>{faceErrors.map((item,index)=><li key={index} title={item.message}>{formatDiagnosticMessage(item.message)}</li>)}</ul>}
        {actions.pickFaceAgain&&<div className="rq-actions"><button type="button" className="primary-button" disabled={actions.agentBusy} onClick={()=>actions.pickFaceAgain?.(info)}>Pick face again</button></div>}
      </div>
    </div>}
    {otherErrors.length===1&&<div className="rq-callout bad" role="alert" id={faceErrors.length?undefined:`block-${info.id}`} title={otherErrors[0].message}>{formatDiagnosticMessage(otherErrors[0].message)}</div>}
    {otherErrors.length>1&&<div className="rq-callout bad" role="alert" id={faceErrors.length?undefined:`block-${info.id}`}><ul>{otherErrors.map((item,index)=><li key={index} title={item.message}>{formatDiagnosticMessage(item.message)}</li>)}</ul></div>}
    {warnings.map((item,index)=><div key={index} className="rq-callout warn" role="note"><div title={item.message}>{formatDiagnosticMessage(item.message)}</div></div>)}
    {!print&&!!info.draft_claims?.length&&<>
      <span className="rq-label">Draft checks</span>
      <ul className="rq-sets">{info.draft_claims.map(claim=><li key={claim.id}>
        <ChipText raw={sliceScalars(info.text,...claim.span)}/> <span className="muted">· {claim.blocked?'Needs input':'Check proposed'}</span>
      </li>)}</ul>
    </>}
    <PlacementFixes info={info} actions={actions}/>
    {edited&&diff.length>0&&<><span className="rq-label">What changed since you approved</span><DiffTable rows={diff}/></>}
    {print&&<>
      {listed&&<span className="rq-label">Checks</span>}
      {print.sets.length>0&&<ul className="rq-sets">{print.sets.map((line,index)=><li key={index}>{line.text}</li>)}</ul>}
      {listed&&<ol className="rq-print">{numbered.map((line,index)=><li key={`${line.claim}-${index}`} className={linked&&linked===line.claim?'on':''} data-claim={line.claim} onMouseEnter={()=>setLinked(line.claim)} onMouseLeave={()=>setLinked(null)}>
        <details><summary><span><CheckTextWithChips text={line.inferred?line.text:sentence(line.text)} rawText={info.text}/>{line.inferred&&<> <span className="rq-src inf">inferred</span>{line.because&&<span className="rq-why">Not in your words. Reason: {line.because}.</span>}</>}</span></summary>
          {line.inferred&&<div className="rq-detail"><button type="button" className="rq-link" disabled={actions.agentBusy} onClick={()=>void actions.ask(removeRulePrompt(info,line),info)}>Ask the assistant to remove this rule</button></div>}
        </details></li>)}</ol>}
      {readableDetails(print.details).map((item,index)=><p key={index} className="rq-meta">{item}</p>)}
      {showNumbers&&<p className="rq-meta rq-numbers"><b>Assumed</b> {print.numbers_chosen}</p>}
    </>}
    {previous&&edited&&<PreviousLine result={previous} info={info}/>}
  </>;
}
const DiffTable=({rows}:{rows:{sign:string;text:string}[]})=><table className="rq-diff" aria-label="What changed since you approved"><tbody>{rows.map((row,index)=><tr key={index}><td className={row.sign==='+'?'add':row.sign==='-'?'rem':''} aria-label={row.sign==='+'?'added':row.sign==='-'?'removed':'changed'}>{row.sign}</td><td>{row.text}</td></tr>)}</tbody></table>;

function PreviousLine({result,info}:{result:ResultView;info:RequirementInfo}){
  const length=useLengthUnit();
  const primitive=headlinePrimitive(result),margin=primitive?.worst?.margin??primitive?.margin;
  return <p className="rq-prev">Last result (approved version): <b>{STATUS_TEXT[result.status as keyof typeof STATUS_TEXT]??result.status}</b>{margin?`, margin ${formatQuantity(margin,false,length)}`:''}{info.rerun_required?' · from an imported file':''}</p>;
}

/** Ask the assistant to apply the fixes the checker attached to blocking errors. */
function fixPrompt(info:RequirementInfo,errors:Diagnostic[]){
  const steps=errors.map(item=>{
    const fix=item.fix;
    if(fix?.kind==='edit_source')return `- ${item.message}\n  Fix: ${fix.description}${fix.path?`\n  File: ${fix.path}`:''}${fix.proposed?`\n  Starting point:\n${fix.proposed}`:''}`;
    if(fix?.kind==='edit_ir')return `- ${item.message}\n  Fix: ${fix.description}`;
    return `- ${item.message}`;
  }).join('\n');
  return `Fix the requirement with ID ${info.id} so it can be approved. Call list_requirements first and read it, apply these fixes, compile_requirement again and save_requirement_draft for review. Keep my wording and @ chips. Do not run or approve it.\n${steps}`;
}

/** Review of a draft (never approved, or edited since) and the single Approve (P1.76, P1.79). */
function ReviewCard({info,actions,previous,hideTitleProse}:{info:RequirementInfo;actions:CardActions;previous:ResultView|null;hideTitleProse?:boolean}){
  const block=approveBlock(info),hasErrors=errorsOf(info.diagnostics).length>0;
  const advisoryKey=JSON.stringify([info.id,info.draft_hash,info.draft_hashes,info.rendered]);
  return <>
    <ReviewBody info={info} actions={actions} previous={previous} hideTitleProse={hideTitleProse}/>
    <ProsePrintReview key={advisoryKey} info={info} actions={actions}/>
    {block&&!hasErrors&&<p className="rq-hint" id={`block-${info.id}`}>{block}</p>}
    {!block&&(info.print?.lines??[]).some(line=>line.inferred)&&<p className="rq-hint">Approving also confirms the inferred {(info.print?.lines??[]).filter(line=>line.inferred).length===1?'rule':'rules'} above.</p>}
  </>;
}

/** Opens the draft in a temporary viewer: the parts and positions it will check. Nothing is measured. */
function PreviewButton({info,preview,disabled,onError}:{info:RequirementInfo;preview:(info:RequirementInfo)=>Promise<void>;disabled:boolean;onError:(message:string)=>void}){
  const [opening,setOpening]=useState(false);
  const ready=!!info.print&&!!reviewHashes(info)&&!disabled;
  const open=async()=>{
    setOpening(true);onError('');
    try{await preview(info);}
    catch(value){onError(value instanceof Error?value.message:typeof value==='object'&&value&&'message' in value?String((value as {message:unknown}).message):String(value));}
    finally{setOpening(false);}
  };
  return <button type="button" className="icon-button rq-review-tool" aria-busy={opening||undefined} disabled={!ready||opening} title={ready?'See which parts and positions this draft will check':disabled?'Fix the problems first':undefined} aria-label={opening?'Preparing preview':'Preview in viewer'} onClick={()=>void open()}>{opening?<span className="cloud-spinner" aria-hidden="true"/>:<Icon name="eye" size={14}/>}</button>;
}

/** What you can do with a draft, at the end of its title line. Icons show on hover, as in the other sidebar lists. */
function DraftActions({info,actions,onPreviewError}:{info:RequirementInfo;actions:CardActions;onPreviewError:(message:string)=>void}){
  const errors=errorsOf(info.diagnostics),block=approveBlock(info),busy=actions.busy===info.id;
  const fixable=info.approval==='approved'?[]:errors.filter(item=>item.fix?.kind==='edit_source'||item.fix?.kind==='edit_ir');
  return <div className="rq-review-bar">
    <div className="rq-review-side">
      <button type="button" className="icon-button rq-review-tool" aria-label={`Delete requirement ${info.name}`} title="Delete requirement" disabled={busy} onClick={()=>actions.remove(info)}><Icon name="trash" size={14}/></button>
      {actions.preview&&info.previewable!==false&&<PreviewButton info={info} preview={actions.preview} disabled={errors.length>0} onError={onPreviewError}/>}
      <button type="button" className="icon-button rq-review-tool" disabled={actions.agentBusy} title="Edit wording" aria-label="Edit wording" onClick={()=>actions.editWording(info)}><Icon name="edit" size={14}/></button>
    </div>
    {fixable.length>0
      ?<button type="button" className="primary-button rq-review-main" disabled={actions.agentBusy} onClick={()=>void actions.ask(fixPrompt(info,fixable),info)}>Fix</button>
      :<button type="button" className="primary-button rq-review-main" disabled={!!block||busy} title={block??undefined} aria-describedby={block?`block-${info.id}`:undefined} onClick={()=>actions.approve(info)}>{busy?'Approving…':info.approval==='draft'?'Approve':'Re-approve'}</button>}
  </div>;
}

function ProsePrintReview({info,actions}:{info:RequirementInfo;actions:CardActions}){
  const [advisory,setAdvisory]=useState<ProsePrintAdvisory|null>(null);
  const [pending,setPending]=useState(false),[error,setError]=useState('');
  const root=useRef<HTMLElement|null>(null),started=useRef<string|null>(null);
  const active=(run?:RequirementRun|null)=>!!run&&['queued','running','cancelling'].includes(run.state);
  const blocked=active(actions.run)||active(info.run);
  const enabled=!!info.print&&!!info.rendered&&!!info.draft_hashes&&!blocked;
  const advisoryKey=JSON.stringify([info.id,info.draft_hash,info.draft_hashes,info.rendered]);
  const sameHashes=(left:typeof info.draft_hashes,right:typeof info.draft_hashes)=>!!left&&!!right&&left.requirement===right.requirement&&left.manifest===right.manifest&&left.plan===right.plan;
  const check=useCallback(async()=>{
    if(!enabled||pending)return;
    setPending(true);setError('');
    try{
      const reply=await actions.crossCheck(info);
      if(reply.draft_hash!==info.draft_hash||!sameHashes(reply.draft_hashes,info.draft_hashes))return;
      setAdvisory(reply);
    }catch(value){setError(value instanceof Error?value.message:String(value));}
    finally{setPending(false);}
  },[enabled,pending,actions,info]);
  const checkRef=useRef(check);
  checkRef.current=check;
  useEffect(()=>{
    const element=root.current;
    if(!enabled||!element||started.current===advisoryKey)return;
    const rect=element.getBoundingClientRect();
    if(rect.width<=0||rect.height<=0)return;
    const start=()=>{if(started.current===advisoryKey)return;started.current=advisoryKey;void checkRef.current();};
    if(typeof IntersectionObserver==='undefined'){
      if(element.getClientRects().length)start();
      return;
    }
    const observer=new IntersectionObserver(entries=>{if(entries.some(entry=>entry.isIntersecting&&entry.intersectionRatio>0))start();},{threshold:0.01});
    observer.observe(element);
    return()=>observer.disconnect();
  },[enabled,advisoryKey]);
  return <section ref={element=>{root.current=element;}} className="rq-advisory" aria-label="Independent prose cross-check" style={{minHeight:1}}>
    {pending&&<p className="rq-hint" role="status">Independent cross-check in progress…</p>}
    {error&&<div className="rq-actions">
      <p className="rq-hint" role="status">Advisory unavailable: {error}</p>
      <button type="button" className="rq-mini" disabled={!enabled||pending} onClick={()=>void check()}>Retry cross-check</button>
    </div>}
    {advisory?.available&&<div className="rq-callout warn" role="note"><b>Independent cross-check (advisory only)</b>
      {advisory.warnings.length? <ul>{advisory.warnings.map((warning,index)=><li key={index}>{warning}</li>)}</ul>:<p>No material mismatch was found in this cross-check.</p>}
    </div>}
  </section>;
}

/** Approved, but the model or the library changed what it means (P1.79). Nothing re-ran. */
function NeedsReviewCard({info,result,actions}:{info:RequirementInfo;result:ResultView|null;actions:CardActions}){
  const block=approveBlock(info);
  const rows=reviewRows(info.approved?.print,info.print,result);
  return <>
    <p className="rq-lede">The model changed what this requirement covers. The last approved result is shown as it was.</p>
    {rows.length>0?<DiffTable rows={rows}/>:<p className="muted">The requirement changed since you approved it.</p>}
    <div className="rq-callout warn" role="note"><div>Cadpad did not re-check. Approve the new meaning first, so a result is never about something you haven’t read.</div></div>
    {result&&<PreviousLine result={result} info={info}/>}
    <PlacementFixes info={info} actions={actions}/>
    {block&&<p className="rq-hint" id={`block-${info.id}`}>{block}</p>}
    {(info.rendered||info.approved?.rendered)&&<details className="rq-fine"><summary>See full print</summary><pre className="rq-pre">{info.rendered??info.approved?.rendered}</pre></details>}
  </>;
}

// ----------------------------------------------------------------- results

function ShowInViewer({worst,actions,info,primitiveId,passed=false}:{worst:Worst|null;actions:CardActions;info:RequirementInfo;primitiveId:string;passed?:boolean}){
  const [opening,setOpening]=useState(false),[failed,setFailed]=useState('');
  if(!worst)return null;
  const sample=worst;
  async function open(){
    setOpening(true);
    setFailed('');
    try{await actions.replay(info,primitiveId,sample,passed);}
    catch(value){setFailed(value&&typeof value==='object'&&'message' in value?String(value.message):String(value));}
    finally{setOpening(false);}
  }
  return <><button type="button" className="rq-mini" disabled={opening} onClick={()=>void open()}>{opening?'Preparing replay…':'Show in viewer'}</button>{failed&&<p role="alert" className="error">{failed}</p>}</>;
}

function Strip({primitive}:{primitive:PrimitiveResult}){
  const cells=stateStrip(primitive);
  if(!cells.length)return null;
  return <div className="rq-strip" role="img" aria-label={`${primitive.failing_state_count??primitive.failing_states.length} of ${primitive.states} checked states fail`}>{cells.map((cell,index)=><i key={index} className={cell.failing?'f':''} title={cell.label}/>)}</div>;
}

function FindingsList({info,findings,actions}:{info:RequirementInfo;findings:Finding[];actions:CardActions}){
  const length=useLengthUnit();
  const [selected,setSelected]=useState<string[]>([]),[requested,setRequested]=useState<string[]|null>(null),[error,setError]=useState('');
  const ids=findings.map(item=>item.id).join('|');
  useEffect(()=>{setSelected(current=>pruneSelection(current,findings));},[ids]);
  const chosen=findings.filter(item=>selected.includes(item.id));
  const open=findings.filter(item=>item.label!=='resolved').length;
  async function accept(){
    setError('');
    try{await actions.ask(allowancePrompt(info,chosen),info);setRequested(chosen.map(item=>item.id));setSelected([]);}
    catch(value){setError(value instanceof Error?value.message:String(value));}
  }
  return <section className="rq-findings" aria-label="Clashes">
    <span className="rq-label">{findings.every(item=>isClash(item.primitive))?(open===1?'1 clash':`${open} clashes`):(open===1?'1 failure':`${open} failures`)}</span>
    <ul>{findings.map(finding=><li key={finding.id} className={`rq-finding${finding.label==='resolved'?' resolved':''}`}>
      {canAccept(finding)?<input type="checkbox" aria-label={`Select ${pairText(finding)} to accept as allowance`} checked={selected.includes(finding.id)} onChange={()=>setSelected(current=>toggleSelection(current,finding.id))}/>:<span className="rq-check-space"/>}
      <div><span className={`rq-tag ${finding.label??'new'}`}>{FINDING_TEXT[finding.label??'new']}</span> <span className="rq-finding-title">{pairText(finding)}</span>
        <div className="rq-kv">{finding.label==='resolved'?'was failing, fine now':[resultWording(finding.primitive,finding.worst_value,finding.worst_margin,length).fail,finding.state_count>1&&findingStates(finding)?`At ${findingStates(finding)}.`:''].filter(Boolean).join(' ')}</div>
        {finding.label!=='resolved'&&<ShowInViewer worst={finding.states[0]?{state:finding.states[0].index,state_label:finding.states[0].label,pair:finding,value:finding.worst_value}:null} actions={actions} info={info} primitiveId={finding.claim}/>}
      </div></li>)}</ul>
    {chosen.length>0&&<div className="rq-actions"><button type="button" className="primary-button rq-mini" disabled={actions.agentBusy} onClick={()=>void accept()}>Accept {chosen.length} as allowance{chosen.length===1?'':'s'}</button><button type="button" className="rq-mini" onClick={()=>setSelected([])}>Clear</button></div>}
    {requested&&<p className="rq-callout blue" role="status"><span>Asked the assistant to draft {requested.length===1?'an allowance':`${requested.length} allowances`}. {requested.length===1?'It':'They'} come back as one draft for you to review and approve. Nothing is active until then.</span></p>}
    {error&&<p role="alert" className="error">{error}</p>}
  </section>;
}

/** Label/value rows under a headline; empty values are left out. */
function Facts({rows}:{rows:[string,string][]}){
  const shown=rows.filter(([,value])=>value);
  if(!shown.length)return null;
  return <dl className="rq-facts">{shown.map(([label,value])=><div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>;
}

function ResultBody({info,result,previous,actions}:{info:RequirementInfo;result:ResultView|null;previous:boolean;actions:CardActions}){
  const length=useLengthUnit();
  const status=statusOf(info);
  if(!result)return <p className="rq-lede muted">{status==='pending'?'Not checked yet.':'No result yet.'}</p>;
  const primitive=headlinePrimitive(result),worst=primitive?.worst??primitive?.witness??null;
  const margin=worst?.margin??primitive?.margin;
  const failing=primitive?(primitive.failing_state_count??primitive.failing_states.length):0;
  const slow=result.primitives.flatMap(item=>item.inconclusive);
  const issues=result.primitives.flatMap(item=>item.errors);
  const changes=result.changes.filter(change=>change.effect==='run_changed');
  const proxy=result.primitives.some(item=>item.accuracy==='proxy');
  const shown=result.status;
  const wording=resultWording(primitive?.primitive,worst?.value,margin,length);
  // A finding that is the headline failure again (same check, same parts) is already shown above, unless it can be accepted.
  const samePair=(finding:Finding)=>!!worst&&finding.claim===primitive?.id&&finding.a.join()===worst.pair.a.join()&&finding.b.join()===worst.pair.b.join();
  const extraFindings=result.findings.filter(finding=>canAccept(finding)||finding.label==='resolved'||!samePair(finding));
  return <div className={previous?'rq-previous':''}>
    {previous&&<p className="rq-prev-label">Previous result{result.finishedAt&&<time dateTime={result.finishedAt}> · {timeAgo(result.finishedAt)}</time>}</p>}
    {proxy&&<p className="rq-hint">Proxy simulation result. Joint and contact checks use approximate collision proxies.</p>}
    {!previous&&changes.length>0&&<details className="rq-fine"><summary>Changed since approval</summary><ul>{changes.map((change,index)=><li key={index}>{change.message}</li>)}</ul></details>}
    {(shown==='met'||shown==='met_partial')&&<><div className="rq-meter"><span className="big">{margin?formatQuantity(margin,false,length):'Met'}</span><span className="muted">{margin?(primitive?.witness?'spare at the passing position':'spare at the tightest point'):'every check passed'}</span></div>
      {worst&&<Facts rows={[['Parts',pairText(worst.pair)],[primitive?.witness?'Passed at':'Tightest at',primitive&&primitive.states>1?worst.state_label:''],['Checked',primitive&&primitive.states>1?`${primitive.states} positions`:'']]}/>}
      {worst?.reason&&<p className="rq-note">{worst.reason}</p>}
      {!previous&&primitive&&worst&&<div className="rq-actions"><ShowInViewer worst={worst} actions={actions} info={info} primitiveId={primitive.id} passed/></div>}
    </>}
    {result.unsupported>0&&<div className="rq-callout warn" role="note"><div>
      <strong>{result.unsupported} {result.unsupported===1?'phrase':'phrases'} not checked.</strong>
      {result.uncheckedPhrases.length>0
        ?<ul>{result.uncheckedPhrases.map((phrase,index)=><li key={index}>“<ChipText raw={phrase}/>”</li>)}</ul>
        :<span> This result only recorded the count. Run the requirement again to see the wording.</span>}
    </div></div>}
    {shown==='not_met'&&primitive&&<>
      <p className="rq-headline">{wording.fail}</p>
      {primitive.states>1&&<p className="rq-kv">Fails at {failing===1?'1':`${failing} of ${primitive.states}`} checked positions{worst?.state_label?`, worst at ${worst.state_label}`:''}.</p>}
      {worst&&<Facts rows={[['Parts',pairText(worst.pair)],[wording.measure,wording.value]]}/>}
      {worst?.reason&&<p className="rq-note">{worst.reason}</p>}
      {primitive.states>1&&<Strip primitive={primitive}/>}
      {!previous&&worst&&<div className="rq-actions"><ShowInViewer worst={worst} actions={actions} info={info} primitiveId={primitive.id}/></div>}</>}
    {shown==='inconclusive'&&<><p className="rq-headline">Cadpad could not decide.</p>
      <p className="rq-kv">{slow.length===1?'One check ran out of time':`${slow.length||'Some'} checks ran out of time`}, so nothing is claimed for {slow.length===1?'it':'them'}. The other checks are reported as usual.</p>
      {slow.length>0&&<ul className="rq-slow">{slow.slice(0,5).map((item,index)=><li key={index}>{pairText(item.pair)} at {item.state_label}{item.reason?`: ${item.reason}`:''}</li>)}{slow.length>5&&<li>and {slow.length-5} more</li>}</ul>}</>}
    {shown==='error'&&<><p className="rq-headline">The check hit an error.</p>{(issues.length?issues:result.reasons).slice(0,4).map((item,index)=><p key={index} className="rq-kv">{item.replace(/^E_FACE_UNIDENTIFIED(?:\s+at\s+[^:]+)?:\s*/,'')}</p>)}</>}
    {!['met','met_partial','not_met','inconclusive','error'].includes(shown)&&<p className="rq-kv">Last result: {shown}.</p>}
    {!previous&&extraFindings.length>0&&<FindingsList info={info} findings={extraFindings} actions={actions}/>}
    <details className="rq-fine"><summary>Details</summary><div className="rq-detail">
      {result.timings&&<p>Checked in {result.timings.total_s.toFixed(1)} s{Object.keys(result.timings.claims).length>0?` · ${Object.entries(result.timings.claims).map(([claim,seconds])=>`${claim} ${seconds.toFixed(1)} s`).join(', ')}`:''}</p>}
      {result.primitives.length>0&&<p>{result.primitives.reduce((sum,item)=>sum+(item.jobs??0),0)} checks over {result.primitives.length} {result.primitives.length===1?'rule':'rules'}</p>}
      {result.claims.length>0&&<ul>{result.claims.map(claim=><li key={claim.claim}>{claim.claim}: {claim.status.replace('_',' ')}</li>)}</ul>}
      {!result.timings&&!result.claims.length&&<p className="muted">No timings recorded.</p>}
    </div></details>
  </div>;
}

/** Test-runner status glyph: hollow while there is no verdict, spinning while running, filled once decided. */
export function StatusIcon({state,size=16,label=TEST_STATE_TEXT[state]}:{state:TestState;size?:number;label?:string}){
  const ring=(extra='')=><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.5" strokeDasharray={extra||undefined}/>;
  const disc=<circle cx="8" cy="8" r="7" fill="currentColor"/>;
  const glyph={
    not_run:ring(),
    stale:ring('2.4 2'),
    needs_placement:ring('2.4 2'),
    queued:<>{ring()}<path d="M8 5v3.2l2 1.3" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round"/></>,
    running:<path d="M8 2a6 6 0 1 1-6 6" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round"/>,
    met:<>{disc}<path d="M4.8 8.2l2.1 2.1 4.3-4.4" fill="none" stroke="#fff" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"/></>,
    met_partial:<>{ring()}<path d="M4.8 8.2l2.1 2.1 4.3-4.4" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"/></>,
    not_met:<>{disc}<path d="M5.5 5.5l5 5m0-5l-5 5" stroke="#fff" strokeWidth="1.7" strokeLinecap="round"/></>,
    error:<>{disc}<path d="M8 4.5v4.2" stroke="#fff" strokeWidth="1.8" strokeLinecap="round"/><circle cx="8" cy="11.2" r="1" fill="#fff"/></>,
    inconclusive:<>{ring()}<path d="M6.3 6.4a1.8 1.8 0 1 1 2.4 1.7c-.5.2-.7.5-.7 1v.3" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round"/><circle cx="8" cy="11.4" r=".9" fill="currentColor"/></>,
  }[state];
  return <svg className={`rq-status-icon is-${state}`} width={size} height={size} viewBox="0 0 16 16" role="img" aria-label={label}><title>{label}</title>{glyph}</svg>;
}

const PlayGlyph=()=><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M3 1.8v8.4a.6.6 0 0 0 .9.5l6.6-4.2a.6.6 0 0 0 0-1L3.9 1.3a.6.6 0 0 0-.9.5z" fill="currentColor"/></svg>;
const StopGlyph=()=><svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><rect x="2.5" y="2.5" width="7" height="7" rx="1.2" fill="currentColor"/></svg>;

/** Play or stop one requirement, or (with `all`) a set of them. */
const PlayAllGlyph=()=><svg width="14" height="12" viewBox="0 0 14 12" aria-hidden="true"><path d="M1.5 1.8v8.4a.6.6 0 0 0 .9.5l6.2-4.2a.6.6 0 0 0 0-1L2.4 1.3a.6.6 0 0 0-.9.5z" fill="currentColor"/><path d="M7 2.4l5.1 3.1a.6.6 0 0 1 0 1L7 9.6" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round"/></svg>;
export function RunButton({running,onRun,onStop,disabled,label,all=false}:{running:boolean;onRun:()=>void;onStop:()=>void;disabled?:boolean;label:string;all?:boolean}){
  return running
    ?<button type="button" className="icon-button rq-run-button is-stop" aria-label={`Stop ${label}`} title={all?'Stop all':'Stop'} onClick={onStop}><StopGlyph/></button>
    :<button type="button" className="icon-button rq-run-button" aria-label={`Run ${label}`} title={all?'Run all':'Run'} disabled={disabled} onClick={onRun}>{all?<PlayAllGlyph/>:<PlayGlyph/>}</button>;
}

/** An approved requirement as a test: status, one-line verdict, run/stop, and the failure (or result) details below. */
function TestRow({info,result,actions}:{info:RequirementInfo;result:ResultView|null;actions:CardActions}){
  const length=useLengthUnit();
  const run=actions.run;
  const mine=run&&(!run.requirement_id||run.requirement_id===info.id)?run:info.run;
  const active=!!mine&&['queued','running','cancelling'].includes(mine.state);
  const queued=!active&&!!actions.queued?.includes(info.id);
  const state=testState(info,active?mine:null,queued);
  const failed=state==='not_met'||state==='error'||state==='inconclusive';
  const unplaced=state==='needs_placement';
  const runFailed=!!mine&&!active&&mine.state!=='completed'&&mine.state!=='cancelled';
  const hasDetails=!!result||state==='error'||runFailed||unplaced;
  const [open,setOpen]=useState(failed||runFailed||unplaced);
  // A fresh failure opens itself, like a failing test's message in the editor.
  useEffect(()=>{if(failed||runFailed||unplaced)setOpen(true);},[failed,runFailed,unplaced,result?.finishedAt]);
  const summary=runFailed&&!failed?`Run did not finish: ${mine?.error?.message??'it failed'}`:testSummary(state,result,mine,length);
  const lastRun=!active&&!queued&&state!=='not_run'?result?.finishedAt??null:null;
  const stop=()=>{if(queued)actions.dequeue?.(info.id);else if(mine)actions.cancel(mine.id);};
  return <article className={`rq-card rq-test is-${state}${open&&hasDetails?' is-open':''}`} aria-label={`Requirement ${info.name}: ${TEST_STATE_TEXT[state]}`}>
    <div className="rq-test-row">
      <button type="button" className="rq-test-main" aria-expanded={hasDetails?open:undefined} disabled={!hasDetails} title={hasDetails?(open?'Hide details':'Show details'):undefined} onClick={()=>setOpen(value=>!value)}>
        <span className="rq-twisty" aria-hidden="true">{hasDetails&&<svg width="10" height="10" viewBox="0 0 10 10"><path d="M3.5 2l3 3-3 3" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round"/></svg>}</span>
        <StatusIcon state={state}/>
        <span className="rq-test-text">
          <span className="rq-test-name">{info.name}</span>
          <span className={`rq-test-sub${failed||runFailed?' bad':''}`}>{summary}{lastRun&&<time className="rq-test-when" dateTime={lastRun} title={`Last run ${new Date(lastRun).toLocaleString()}`}> · {timeAgo(lastRun)}</time>}</span>
        </span>
      </button>
      <div className="rq-test-tools">
        <RunButton running={active||queued} label={info.name} disabled={actions.busy===info.id} onRun={()=>actions.start(info)} onStop={stop}/>
        <button type="button" className="icon-button rq-edit" aria-label={`Edit requirement ${info.name}`} title="Edit wording" disabled={actions.agentBusy||active} onClick={()=>actions.editWording(info)}><Icon name="edit" size={14}/></button>
        <button type="button" className="icon-button rq-remove" aria-label={`Delete requirement ${info.name}`} title="Delete requirement" disabled={actions.busy===info.id} onClick={()=>actions.remove(info)}>×</button>
      </div>
    </div>
    {open&&hasDetails&&<div className="rq-test-body">
      {state==='error'&&(()=>{
        const reasons=(result?.reasons??[]).map(line=>line.replace(/^E_FACE_UNIDENTIFIED(?:\s+at\s+[^:]+)?:\s*/,''));
        const faceLost=(result?.reasons??[]).some(line=>line.includes('E_FACE_UNIDENTIFIED')||line.includes('face the requirement relies on'));
        return <div className="rq-callout bad" role="alert">
          <div>
            <b>{faceLost?'A picked face could not be found in the current model':'Cadpad couldn’t check this requirement'}</b>
            {reasons.length>0
              ?reasons.slice(0,4).map((line,index)=><p key={index}>{line}</p>)
              :<p>Fix the model, then run it again.</p>}
            {faceLost&&actions.pickFaceAgain&&<div className="rq-actions"><button type="button" className="primary-button" disabled={actions.agentBusy||active} onClick={()=>actions.pickFaceAgain?.(info)}>Pick face again</button></div>}
          </div>
        </div>;
      })()}
      {unplaced&&<PlacementState info={info} result={result} actions={actions}/>}
      {result&&<ResultBody info={info} result={result} previous={state==='stale'||unplaced||active||state==='error'} actions={actions}/>}
    </div>}
  </article>;
}

// -------------------------------------------------------------------- card

/** One requirement in the sidebar, whichever screen its status calls for. */
export function RequirementCard({info,actions}:{info:RequirementInfo;actions:CardActions}){
  const [previewError,setPreviewError]=useState('');
  const status=statusOf(info),result=useMemo(()=>readResult(info.last_result),[info.last_result]);
  // Draft or edited since approval: the user has something to read. Approved but changed by the model: re-approve.
  const unapproved=info.approval!=='approved';
  const questions=useMemo(()=>unapproved?questionsOf(info):[],[info.text,info.diagnostics,unapproved]);
  const review=unapproved&&!questions.length,relink=!unapproved&&status==='needs_review';
  const hasErrors=review&&errorsOf(info.diagnostics).length>0;
  const badgeStatus=hasErrors?'error':status;
  const badgeLabel=notRun(info)?'Not checked':questions.length>0?'Needs answer':hasErrors?'Needs fix':undefined;
  const duplicateTitle=review&&isDuplicateTitle(info.name,info.text);
  const singleUnified=review&&!!info.print&&info.print.lines.length===1&&!info.print.sets.length
    &&info.approval!=='edited_since_approval'
    &&!errorsOf(info.diagnostics).length
    &&!(info.diagnostics??[]).some(item=>item.severity==='warning'&&item.code!=='W_COVER_TEXT')
    &&!highlightSegments(info.text,info.print,info.diagnostics).some(item=>item.kind==='inferred'||item.kind==='uncovered');
  // While reviewing, the Approve button already says it needs your OK; the badge only appears when it adds something.
  const showBadge=!review||!!badgeLabel;
  if(!unapproved&&!relink)return <TestRow info={info} result={result} actions={actions}/>;
  // Parts by their own name; the full name is in the tooltip.
  const labels=actions.modelLabels??[];
  const fullTitle=singleUnified?sentence(cleanCheckText(info.print!.lines[0].text,info.text)):duplicateTitle?info.text:info.name;
  const title=withoutModelNames(fullTitle,labels,info.text);
  return <article className={`rq-card${singleUnified?' is-single-unified':''}`} aria-label={`Requirement ${info.name}`}>
    <div className="rq-head">
      <div className="rq-head-text">
        <strong className="rq-head-chips" title={title!==fullTitle?info.name:undefined}>{singleUnified?<CheckTextWithChips text={title} rawText={title!==fullTitle?withoutModelNames(info.text,labels):info.text}/>:duplicateTitle?<ChipText raw={title}/>:title}</strong>
        {showBadge&&<Badge status={badgeStatus}>{badgeLabel}</Badge>}
      </div>
      {questions.length>0?<button type="button" className="icon-button rq-remove" aria-label={`Delete requirement ${info.name}`} title="Delete requirement" disabled={actions.busy===info.id} onClick={()=>actions.remove(info)}>×</button>
        :<DraftActions info={info} actions={actions} onPreviewError={setPreviewError}/>}
    </div>
    {previewError&&<p role="alert" className="error rq-preview-error">{previewError}</p>}
    {questions.length>0&&<><p className="rq-lede">Waiting for your answer in the Assistant chat.</p>{actions.openAssistant&&<div className="rq-actions"><button type="button" className="rq-mini" onClick={actions.openAssistant}>Open Assistant chat</button></div>}</>}
    {review&&<ReviewCard info={info} actions={actions} previous={result} hideTitleProse={duplicateTitle}/>}
    {relink&&<NeedsReviewCard info={info} result={result} actions={actions}/>}
  </article>;
}
