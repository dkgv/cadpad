/**
 * Generated feature input controls (G02): typed values with units and bounds,
 * read-only calculated rows, debounced previews that cancel obsolete work and a
 * preview gate before a change that invalidates references is applied.
 */
import React,{useEffect,useRef,useState} from 'react';
import {
  clampGeneratorInput,generatorCalculatedRows,generatorInputControls,
  type GeneratorDefinition,
} from './native-features';
import {previewProgressText} from './native-shell-state';

export type GeneratorInputControlsProps={
  definition:GeneratorDefinition;
  /** Committed values, keyed by input name. */
  values:Record<string,number>;
  disabled?:boolean;
  /** Delay before a typed value is previewed, in milliseconds. */
  debounceMs?:number;
  /** References invalidated by this change; a preview is required before applying when above zero. */
  affectedReferences?:number;
  onPreview:(name:string,value:number)=>void|Promise<unknown>;
  onCancelPreview?:()=>void;
  onCommit:(values:Record<string,number>)=>void;
};

type PreviewPhase='idle'|'running'|'ready'|'cancelled'|'failed';

export function GeneratorInputControls({
  definition,values,disabled,debounceMs=350,affectedReferences=0,onPreview,onCancelPreview,onCommit,
}:GeneratorInputControlsProps){
  const controls=generatorInputControls(definition);
  const calculated=generatorCalculatedRows(definition);
  const committedKey=JSON.stringify(values);
  const [draft,setDraft]=useState<Record<string,number>>(values);
  const [phase,setPhase]=useState<PreviewPhase>('idle');
  const [previewLabel,setPreviewLabel]=useState('');
  const [previewedKey,setPreviewedKey]=useState('');
  const timer=useRef<ReturnType<typeof setTimeout>|null>(null);
  const token=useRef(0);
  const preview=useRef(onPreview);preview.current=onPreview;
  const cancel=useRef(onCancelPreview);cancel.current=onCancelPreview;

  useEffect(()=>{setDraft(values);setPhase('idle');setPreviewedKey('');},[committedKey]);
  useEffect(()=>()=>{if(timer.current)clearTimeout(timer.current);},[]);

  const draftKey=JSON.stringify(draft);
  const changed=draftKey!==committedKey;
  const startsPreview=(name:string,value:number)=>{
    if(timer.current)clearTimeout(timer.current);
    const ticket=++token.current;
    cancel.current?.();
    const label=controls.find(control=>control.name===name)?.label??name;
    setPreviewLabel(label);
    setPhase('running');
    setPreviewedKey('');
    return Promise.resolve()
      .then(()=>preview.current(name,value))
      .then(()=>{if(token.current!==ticket)return;setPhase('ready');setPreviewedKey(`${name}:${value}`);})
      .catch(()=>{if(token.current!==ticket)return;setPhase('failed');});
  };
  const edit=(control:{name:string;minimum:number|null;maximum:number|null},raw:string)=>{
    const parsed=Number(raw);
    const next=clampGeneratorInput(control,parsed);
    if(next===null)return;
    const updated={...draft,[control.name]:next};
    setDraft(updated);
    setPhase('idle');setPreviewedKey('');
    if(timer.current)clearTimeout(timer.current);
    const committed=values[control.name];
    if(next===committed){cancel.current?.();token.current++;return;}
    timer.current=setTimeout(()=>{void startsPreview(control.name,next);},debounceMs);
  };
  const cancelDraft=()=>{
    if(timer.current)clearTimeout(timer.current);
    token.current++;
    cancel.current?.();
    setDraft(values);setPhase('cancelled');setPreviewedKey('');
  };
  const apply=()=>{
    if(!changed||phase==='running')return;
    token.current++;
    onCommit(draft);
    setPhase('idle');
  };
  const needsPreview=affectedReferences>0&&Object.keys(draft).some(name=>draft[name]!==values[name]&&previewedKey!==`${name}:${draft[name]}`);
  const statusText=previewProgressText(phase,previewLabel);

  return <section className="native-generator-controls" aria-label={`${definition.label} inputs`}>
    {controls.map(control=>{
      const bounds=[control.minimum!==null?`at least ${control.minimum} ${control.unit}`:null,control.maximum!==null?`at most ${control.maximum} ${control.unit}`:null].filter(Boolean).join(', ');
      return <div className="parameter native-generator-input" key={control.name}>
        <div className="parameter-header">
          <label htmlFor={`generator:${definition.id}:${control.name}`} title={control.description}>{control.label}</label>
          <div className="parameter-value">
            <input id={`generator:${definition.id}:${control.name}`} type="number" step="any"
              aria-label={control.label} aria-describedby={bounds?`generator-bounds:${definition.id}:${control.name}`:undefined}
              min={control.minimum??undefined} max={control.maximum??undefined}
              value={Number.isFinite(draft[control.name])?draft[control.name]:''} disabled={disabled}
              onChange={event=>edit(control,event.target.value)}
              onKeyDown={event=>{if(event.key==='Escape'){event.preventDefault();cancelDraft();}}}/>
            <small>{control.unit}</small>
          </div>
        </div>
        {bounds&&<small id={`generator-bounds:${definition.id}:${control.name}`} className="native-generator-bounds">{bounds}</small>}
      </div>;
    })}
    {calculated.map(row=><div className="parameter native-generator-calculated" key={row.name}>
      <div className="parameter-header">
        <label htmlFor={`generator-calculated:${definition.id}:${row.name}`}>{row.label}</label>
        <div className="parameter-value">
          <output id={`generator-calculated:${definition.id}:${row.name}`} aria-label={`${row.label}, calculated value, read-only`}
            data-readonly="true">{row.value} <small>{row.unit}</small></output>
        </div>
      </div>
      <small className="native-generator-note">{row.readOnlyReason}{row.description?` ${row.description}`:''}</small>
    </div>)}
    {statusText&&<p className="native-generator-status" role="status">{statusText}</p>}
    {phase==='failed'&&<p role="alert">This change could not be previewed. Adjust the value to try again.</p>}
    <div className="native-generator-actions">
      <button type="button" disabled={disabled||!changed||phase==='running'||needsPreview} aria-describedby={needsPreview?`generator-preview:${definition.id}`:undefined} onClick={apply}>Apply</button>
      <button type="button" disabled={disabled||!changed} onClick={cancelDraft}>Cancel</button>
      {needsPreview&&<p id={`generator-preview:${definition.id}`} className="native-generator-note" role="status">
        Preview this change before applying it: {affectedReferences} reference{affectedReferences===1?'':'s'} would be checked again.
      </p>}
    </div>
  </section>;
}
