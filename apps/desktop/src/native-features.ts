/**
 * Native item model (G01/G02): ordinary features, generators, generated children,
 * linked definitions, instances and imported assets are presented distinctly with
 * their owner and the reason an item is read-only. Generator definitions hold an
 * API version, exactly one source, typed input bindings and a declared output list.
 */

export type NativeItemKind='feature'|'generator'|'generatedChild'|'linkedDefinition'|'instance'|'importedAsset';

export type NativeItem={
  id:string;
  name:string;
  kind:NativeItemKind;
  /** Part, file or occurrence that owns this item, in plain language. */
  owner:string;
  /** Set when the user cannot edit the item directly; shown next to the item. */
  readOnlyReason?:string;
  /** Position in the ordered step history, when the item is a step. */
  step?:number;
  children?:NativeItem[];
};

export const NATIVE_ITEM_LABEL:Record<NativeItemKind,string>={
  feature:'Feature',generator:'Generator',generatedChild:'Generated step',linkedDefinition:'Linked part',
  instance:'Instance',importedAsset:'Imported file',
};

/** Ownership and read-only text for a row, in the order a reader needs it. */
export function describeNativeItem(item:Pick<NativeItem,'kind'|'owner'|'readOnlyReason'>){
  const owned=`Owned by ${item.owner}.`;
  return item.readOnlyReason?`${owned} Read-only: ${item.readOnlyReason}`:owned;
}

/** Why an item cannot be edited directly, or '' when it can. */
export function nativeItemReadOnly(kind:NativeItemKind,detail?:{generator?:string;path?:string}){
  switch(kind){
    case 'generator':return 'Its steps are written by Cadpad. Change its inputs to regenerate it.';
    case 'generatedChild':return detail?.generator?`Produced by the ${detail.generator} generator.`:'Produced by a generator.';
    case 'linkedDefinition':return detail?.path?`See the shared definition in ${detail.path}.`:'Shared by another model.';
    case 'instance':return 'Placement of a shared part. Changes apply to every copy unless this one is separated.';
    case 'importedAsset':return 'Imported geometry is kept as read-only source; add steps to change the result.';
    case 'feature':return '';
  }
}

export type GeneratorSource={kind:'inline';code:string}|{kind:'project';path:string;digest:string};
export type GeneratorInput=
  |{kind:'parameter';name:string;value:number;unit:'mm'|'deg'|'scalar';minimum?:number;maximum?:number;description?:string}
  |{kind:'value';name:string;value:string|number|boolean};
export type GeneratorOutput={id:string;name:string;kind:'body'|'profile'|'instance'};
export type GeneratorCalculated={value:number;unit:string;expression?:string};
export type GeneratorDefinition={
  id:string;
  label:string;
  api:string;
  source:GeneratorSource;
  inputs:Record<string,GeneratorInput>;
  outputs:GeneratorOutput[];
  /** Values the generator derives; shown read-only, never entered by the user. */
  calculated?:Record<string,GeneratorCalculated>;
  /** True once the user allowed regeneration for this source digest. */
  approved?:boolean;
};
/** Metadata kept with a generated feature so its provenance survives reloads. */
export type GeneratedFeatureMeta={
  generator:string;
  output:string;
  revision:string;
  digest:string;
  children:{id:string;name:string}[];
  failed?:string;
};

const INPUT_KINDS=['parameter','value'] as const;
const allowedSourceKeys:Record<string,string[]>={
  inline:['kind','code'],project:['kind','path','digest'],
};
const allowedInputKeys:Record<string,string[]>={
  parameter:['kind','name','value','unit','minimum','maximum','description'],
  value:['kind','name','value'],
};
const allowedDefinitionKeys=['id','label','api','source','inputs','outputs','calculated','approved'];
const UNITS=['mm','deg','scalar'];

/** Rejects ambiguous or unsupported generator payloads (B06 contract). */
export function validateGeneratorDefinition(definition:GeneratorDefinition):{ok:boolean;problems:string[]}{
  const problems:string[]=[];
  const record=definition as unknown as Record<string,unknown>;
  for(const key of Object.keys(record)){
    if(!allowedDefinitionKeys.includes(key))problems.push(`Unsupported field: ${key}`);
  }
  if(!definition.id?.trim())problems.push('Generator needs an id.');
  if(!definition.api?.trim())problems.push('Generator needs an API version.');
  const source=definition.source as unknown as Record<string,unknown>|undefined;
  if(!source||(source.kind!=='inline'&&source.kind!=='project'))problems.push('Generator needs exactly one source.');
  else{
    for(const key of Object.keys(source))if(!allowedSourceKeys[source.kind].includes(key))problems.push(`Unsupported source field: ${key}`);
    if(source.kind==='inline'){
      if(typeof source.code!=='string'||!source.code.trim())problems.push('Inline source needs code.');
      if('path' in source||'digest' in source)problems.push('Inline source cannot also name a project file.');
    }else{
      if(typeof source.path!=='string'||!source.path.trim())problems.push('Project source needs a path.');
      if(typeof source.digest!=='string'||!source.digest.trim())problems.push('Project source needs a digest.');
      if('code' in source)problems.push('Project source cannot also carry inline code.');
    }
  }
  const inputs=Object.entries(definition.inputs??{});
  for(const [key,input] of inputs){
    const raw=input as unknown as Record<string,unknown>;
    if(!(INPUT_KINDS as readonly string[]).includes(String(raw.kind))){problems.push(`Input ${key} has an unknown kind.`);continue;}
    for(const field of Object.keys(raw)){
      if(!allowedInputKeys[String(raw.kind)].includes(field))problems.push(`Unsupported input field: ${key}.${field}`);
    }
    if(raw.name!==key)problems.push(`Input ${key} is bound under a different name.`);
    if(raw.kind==='parameter'){
      if(!UNITS.includes(String(raw.unit)))problems.push(`Input ${key} has an unsupported unit.`);
      if(typeof raw.value!=='number'||!Number.isFinite(raw.value))problems.push(`Input ${key} needs a finite value.`);
      if(typeof raw.minimum==='number'&&typeof raw.maximum==='number'&&raw.minimum>raw.maximum)problems.push(`Input ${key} has bounds in the wrong order.`);
      if(typeof raw.value==='number'&&typeof raw.minimum==='number'&&raw.value<raw.minimum)problems.push(`Input ${key} is below its minimum.`);
      if(typeof raw.value==='number'&&typeof raw.maximum==='number'&&raw.value>raw.maximum)problems.push(`Input ${key} is above its maximum.`);
    }else if(!['string','number','boolean'].includes(typeof raw.value)){
      problems.push(`Input ${key} needs a literal value.`);
    }
  }
  const outputs=definition.outputs??[];
  if(!outputs.length)problems.push('Generator must declare at least one output.');
  const seen=new Set<string>();
  for(const output of outputs){
    if(!output.id?.trim())problems.push('Output needs an id.');
    if(seen.has(output.id))problems.push(`Duplicate output id: ${output.id}`);
    seen.add(output.id);
    if(!['body','profile','instance'].includes(output.kind))problems.push(`Output ${output.id||'?'} has an unsupported kind.`);
  }
  return {ok:!problems.length,problems};
}

export type GeneratorInputControl={
  name:string;label:string;unit:string;value:number;
  minimum:number|null;maximum:number|null;readOnly:boolean;readOnlyReason:string;description:string;
};

const humanName=(name:string)=>name.replaceAll('_',' ').replace(/^./,letter=>letter.toLocaleUpperCase());

/** Editable numeric controls for a generator's parameter inputs. */
export function generatorInputControls(definition:GeneratorDefinition):GeneratorInputControl[]{
  return Object.entries(definition.inputs??{})
    .filter(([,input])=>input.kind==='parameter')
    .map(([name,input])=>{
      const parameter=input as Extract<GeneratorInput,{kind:'parameter'}>;
      return {
        name,label:humanName(name),unit:parameter.unit,value:parameter.value,
        minimum:parameter.minimum??null,maximum:parameter.maximum??null,
        readOnly:false,readOnlyReason:'',description:parameter.description??'',
      };
    });
}

/** Read-only rows for calculated values; the user never types these. */
export function generatorCalculatedRows(definition:GeneratorDefinition):GeneratorInputControl[]{
  return Object.entries(definition.calculated??{}).map(([name,value])=>({
    name,label:humanName(name),unit:value.unit,value:value.value,minimum:null,maximum:null,
    readOnly:true,readOnlyReason:'Calculated from the inputs.',description:value.expression??'',
  }));
}

/** Clamp a typed value into the input bounds and reject non-finite entries. */
export function clampGeneratorInput(control:Pick<GeneratorInputControl,'minimum'|'maximum'>,value:number){
  if(!Number.isFinite(value))return null;
  let next=value;
  if(control.minimum!==null&&next<control.minimum)next=control.minimum;
  if(control.maximum!==null&&next>control.maximum)next=control.maximum;
  return next;
}

/** Plain-language list of the parts and steps a generator affects. */
export function generatorEffectSummary(definition:GeneratorDefinition,affected:{parts?:string[];references?:number}){
  const parts=affected.parts??[];
  const partText=parts.length?`Regenerating ${definition.label} rebuilds ${parts.length} part${parts.length===1?'':'s'}: ${parts.join(', ')}.`:`Regenerating ${definition.label} rebuilds its generated geometry.`;
  const references=affected.references??0;
  return references?`${partText} ${references} reference${references===1?'':'s'} will be checked again.`:partText;
}
