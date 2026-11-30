import React,{useEffect,useId,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import {StlThumbnail} from './stl-thumbnail';
import {tokenFor} from './requirement-tokens';
import {REQUIREMENT_PRESETS,type PresetField,type RequirementPreset} from './requirement-presets';
import {pickTarget,requirementChoices,type RequirementPart} from './requirement-composer';
import {MentionList,clampIndex,filterMentions,mentionPopupPosition,orderMentions,useMentionSelection,type MentionChoice} from './mention-list';
import type {ModelRef,RequirementModel} from './requirements';

type Source=ReturnType<typeof requirementChoices>[number];
type Choice={key:string;token:string;label:string};

function PartPreviewThumb({source,workspace,onError}:{source:Source;workspace?:string;onError:(message:string)=>void}){
  const fallback=<Icon name="cube" size={26}/>;
  if(!workspace)return <span className="rq-part-thumb" title="No workspace">{fallback}</span>;
  const {entry,builder}=source.item.item.model;
  const path=source.item.kind==='part'
    ?`${entry}#${builder}/${source.item.item.name}`
    :entry.toLowerCase().endsWith('.stl')&&builder==='$file'?entry:`${entry}#${builder}`;
  useEffect(()=>{onError('');},[workspace,path]);
  const spinner=<span className="model-opening-spinner" role="status" aria-label="Loading preview"/>;
  return <span className="rq-part-thumb"><StlThumbnail workspace={workspace} path={path} fallback={fallback} loading={spinner} onError={onError}/></span>;
}

function partThumbnail(source:Source,workspace?:string,size=14){
  const fallback=<Icon name="cube" size={size}/>;
  const {entry,builder}=source.item.item.model;
  if(!workspace||!entry.toLowerCase().endsWith('.stl'))return fallback;
  const path=builder==='$file'?entry:`${entry}#${builder}`;
  return <i className="mention-thumb" aria-hidden="true"><StlThumbnail workspace={workspace} path={path} fallback={fallback}/></i>;
}

/**
 * Searchable model/part blank. Same rows, matching and keyboard handling as the
 * `@` picker in the requirement composer, opened from a button instead of `@`.
 */
function PartPicker({sources,value,workspace,onChange}:{sources:Source[];value:string;workspace?:string;onChange:(key:string)=>void}){
  const id=useId().replace(/:/g,'');
  const [open,setOpen]=useState(false);
  const [query,setQuery]=useState('');
  const [position,setPosition]=useState<React.CSSProperties>({});
  const trigger=useRef<HTMLButtonElement>(null);
  const popup=useRef<HTMLDivElement>(null);
  const search=useRef<HTMLInputElement>(null);
  const current=sources.find(source=>source.choice.key===value);
  const decorated=sources.map(source=>({...source.choice,icon:partThumbnail(source,workspace)}));
  const choices=orderMentions(filterMentions(decorated,query),query);
  const {active,move,hover,reset}=useMentionSelection(choices.length,0);
  const activeIndex=clampIndex(active,choices.length);
  const optionId=(index:number)=>`${id}-option-${index}`;

  function close(refocus:boolean){
    setOpen(false);setQuery('');
    if(refocus)requestAnimationFrame(()=>trigger.current?.focus());
  }
  function choose(choice:MentionChoice){onChange(choice.key);close(true);}
  function show(){setQuery('');reset();setOpen(true);}

  useLayoutEffect(()=>{
    if(!open)return;
    const place=()=>{const rect=trigger.current?.getBoundingClientRect();if(rect)setPosition(mentionPopupPosition(rect,{minWidth:360,maxWidth:560}));};
    place();
    search.current?.focus();
    const outside=(event:PointerEvent)=>{
      const target=event.target as Node;
      if(!popup.current?.contains(target)&&!trigger.current?.contains(target))close(false);
    };
    window.addEventListener('resize',place);
    window.addEventListener('scroll',place,true);
    document.addEventListener('pointerdown',outside,true);
    return()=>{
      window.removeEventListener('resize',place);
      window.removeEventListener('scroll',place,true);
      document.removeEventListener('pointerdown',outside,true);
    };
  },[open]);
  useEffect(()=>{if(open)reset();},[query]);

  function onKeyDown(event:React.KeyboardEvent<HTMLInputElement>){
    if(event.nativeEvent.isComposing)return;
    if(event.key==='ArrowDown'||event.key==='ArrowUp'){event.preventDefault();move(event.key==='ArrowDown'?1:-1);}
    else if(event.key==='Enter'){event.preventDefault();const choice=choices[activeIndex];if(choice)choose(choice);}
    else if(event.key==='Escape'){event.preventDefault();event.stopPropagation();close(true);}
    else if(event.key==='Tab')close(false);
  }

  const label=current?.choice.label;
  return <>
    <button ref={trigger} type="button" className={`rq-blank rq-part${current?' is-set':''}`} aria-label="Part" aria-haspopup="listbox" aria-expanded={open} title={label??'Pick a model or part'}
      onClick={()=>open?close(true):show()} onKeyDown={event=>{if(event.key==='ArrowDown'&&!open){event.preventDefault();show();}}}>
      <span>{label??'Pick a part'}</span><Icon name="chevron" size={10}/>
    </button>
    {open&&createPortal(<div ref={popup} className="req-picker rq-part-popup" style={position}>
      <div className="rq-part-search"><Icon name="search" size={13}/>
        <input ref={search} type="search" autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false} placeholder="Search models and parts…" aria-label="Search models and parts"
          role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls={`${id}-list`} aria-activedescendant={choices.length&&activeIndex>=0?optionId(activeIndex):undefined}
          value={query} onChange={event=>setQuery(event.target.value)} onKeyDown={onKeyDown}/>
      </div>
      <MentionList id={`${id}-list`} label="Models and parts in this project" choices={choices} activeIndex={activeIndex} optionId={optionId}
        className="rq-part-list" optionClass="req-option" activeClass="on" onMouseDown={event=>event.preventDefault()} onHover={hover} onChoose={choose}
        empty={<div className="req-picker-empty" role="status">{sources.length?'No matching model or part':'No models in this project'}</div>}/>
    </div>,document.body)}
  </>;
}

/** The sentence with its blanks filled, or null while a required blank is empty. */
function compose(preset:RequirementPreset,values:Record<string,string>,choices:Map<string,Choice>):string|null{
  const words:string[]=[];
  for(let index=0;index<preset.sentence.length;index++){
    const piece=preset.sentence[index];
    if(typeof piece==='string'){words.push(piece);continue;}
    const value=(values[piece.key]??'').trim();
    if(!value){
      if(piece.kind==='text'&&piece.optional){if(typeof preset.sentence[index-1]==='string')words.pop();continue;}
      return null;
    }
    if(piece.kind==='part'){const choice=choices.get(value);if(!choice)return null;words.push(choice.token);}
    else if(piece.kind==='number'){
      const unit=values[`${piece.key}:unit`]??piece.units[0]??'';
      words.push(unit==='°'?`${value}°`:unit?`${value} ${unit}`:value);
    }
    else words.push(piece.kind==='text'&&piece.suffix?`${value} ${piece.suffix}`:value);
  }
  return words.join(' ')+'.';
}

/**
 * Guided start for a new requirement: pick a kind, then fill in its sentence.
 * "Describe it yourself" and "Edit as text" hand over to the free-text composer.
 */
export function RequirementWizard({models,parts,workspace,openModels,focusedModel,busy,onPrepare,onWriteText,onCancel}:{
  models:RequirementModel[];
  parts:RequirementPart[];
  workspace?:string;
  /** Models open in tabs; they list first in the part picker until the user types. */
  openModels?:ModelRef[];
  focusedModel?:ModelRef|null;
  busy:boolean;
  onPrepare:(text:string,guide:string)=>void;
  /** Switch to free text, seeded with `text` (and the chosen kind's guide). */
  onWriteText:(text:string,guide?:string)=>void;
  onCancel:()=>void;
}){
  const [preset,setPreset]=useState<RequirementPreset|null>(null);
  const [values,setValues]=useState<Record<string,string>>({});
  const [thumbErrors,setThumbErrors]=useState<Record<string,string>>({});
  const sources=requirementChoices(models,parts,openModels);
  const choices=new Map<string,Choice>(sources.map(source=>[source.choice.key,{key:source.choice.key,token:tokenFor(pickTarget(source.item)),label:source.choice.label}]));
  const set=(key:string,value:string)=>setValues(current=>({...current,[key]:value}));

  function start(next:RequirementPreset){
    const focused=focusedModel&&sources.find(source=>source.item.kind==='model'&&source.item.item.model.entry===focusedModel.entry&&source.item.item.model.builder===focusedModel.builder)?.choice.key;
    setValues(focused?{a:focused}:{});setPreset(next);
  }

  if(!preset)return <div className="rq-wizard">
    <ul className="rq-kinds" aria-label="What should be checked?">
      {REQUIREMENT_PRESETS.map(item=><li key={item.id}><button type="button" onClick={()=>start(item)}><strong>{item.label}</strong><span>{item.example}</span></button></li>)}
      <li><button type="button" onClick={()=>onWriteText('')}><strong>Describe it yourself</strong><span>Write the requirement in your own words</span></button></li>
    </ul>
    <div className="test-composer-actions"><button type="button" onClick={onCancel}>Cancel</button></div>
  </div>;

  const text=compose(preset,values,choices);
  const selectedParts=preset.sentence
    .filter((piece):piece is Extract<PresetField,{kind:'part'}>=>typeof piece!=='string'&&piece.kind==='part')
    .map(piece=>sources.find(source=>source.choice.key===values[piece.key]))
    .filter((source):source is Source=>!!source);
  const field=(piece:PresetField)=>{
    if(piece.kind==='part')return <PartPicker key={piece.key} sources={sources} value={values[piece.key]??''} workspace={workspace} onChange={value=>set(piece.key,value)}/>;
    if(piece.kind==='number')return <span key={piece.key} className="rq-blank-number">
      <input className="rq-blank" type="number" inputMode="decimal" min={0} step="any" aria-label="Value" placeholder={piece.placeholder} value={values[piece.key]??''} onChange={event=>set(piece.key,event.target.value)}/>
      {piece.units.length>1
        ?<select className="rq-blank" aria-label="Unit" value={values[`${piece.key}:unit`]??piece.units[0]} onChange={event=>set(`${piece.key}:unit`,event.target.value)}>{piece.units.map(unit=><option key={unit}>{unit}</option>)}</select>
        :piece.units[0]&&<span>{piece.units[0]}</span>}
    </span>;
    const input=<input key={piece.key} className="rq-blank" aria-label={piece.optional?'Optional':'Value'} placeholder={piece.optional?`${piece.placeholder} (optional)`:piece.placeholder} value={values[piece.key]??''} onChange={event=>set(piece.key,event.target.value)}/>;
    return piece.suffix?<React.Fragment key={piece.key}>{input}<span>{piece.suffix}</span></React.Fragment>:input;
  };
  return <form className="rq-wizard" onSubmit={event=>{event.preventDefault();if(text&&!busy)onPrepare(text,preset.guide);}}>
    <button type="button" className="rq-wizard-back" onClick={()=>setPreset(null)}><Icon name="chevron" size={11}/>{preset.label}</button>
    <p className="rq-sentence">{preset.sentence.map((piece,index)=>typeof piece==='string'?<span key={index}>{piece}</span>:field(piece))}</p>
    {selectedParts.length>0&&<ul className="rq-part-previews" aria-label="Selected parts preview">{selectedParts.map((source,index)=>{
      const err=thumbErrors[source.choice.key];
      return <li key={`${source.choice.key}-${index}`} className="rq-part-preview">
        <PartPreviewThumb source={source} workspace={workspace} onError={msg=>setThumbErrors(cur=>cur[source.choice.key]===msg?cur:{...cur,[source.choice.key]:msg})}/>
        <span><strong>{source.choice.label}</strong>{source.choice.detail&&<small>{source.choice.detail}</small>}{err&&<small className="error">{err}</small>}</span>
      </li>;
    })}</ul>}
    <div className="test-composer-actions">
      <button className="primary-button" type="submit" disabled={!text||busy}>Prepare requirement</button>
      <button type="button" className="subtle-button" onClick={()=>onWriteText(text??'',preset.guide)}>Edit as text</button>
    </div>
  </form>;
}
