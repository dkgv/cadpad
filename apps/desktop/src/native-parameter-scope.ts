type ScopeDocument={
  parts:Array<{id:string;features:Array<{id?:string;kind?:string;suppressed?:boolean;params?:Record<string,unknown>}>;parameter_overrides?:Record<string,unknown>}>;
  [key:string]:unknown;
};
export type ParameterScope={
  /** Parts whose geometry reads the parameter, in document order. */
  parts:string[];
  /** Belongs to the model rather than to one part. */
  shared:boolean;
};

const record=(value:unknown):Record<string,unknown>=>value&&typeof value==='object'&&!Array.isArray(value)?value as Record<string,unknown>:{};

/** Adds the parameters an expression tree reads to `found`; `deep` follows derived parameters. */
function parameterReader(parameters:Record<string,unknown>){
  const names=new Set(Object.keys(parameters));
  const collect=(value:unknown,found:Set<string>,deep=true)=>{
    if(typeof value==='string'){
      // Identifiers, but not unit suffixes (`10mm`), ids (`feat:rim`) or calls (`max(`).
      for(const match of value.matchAll(/(?<![\w.:])[A-Za-z_]\w*(?![\w:]|\s*\()/g)){
        const name=match[0];
        if(!names.has(name)||found.has(name))continue;
        found.add(name);
        if(!deep)continue;
        const parameter=record(parameters[name]);
        collect(parameter.expression??parameter.value,found);
      }
    }else if(Array.isArray(value))for(const item of value)collect(item,found,deep);
    else if(value&&typeof value==='object')for(const item of Object.values(value))collect(item,found,deep);
  };
  return {names,collect};
}

export type ParameterTarget={
  part:string;feature?:string;kind?:string;property?:string;roles?:string[];except?:string[];occurrence?:string;generated?:boolean;
  /** The part overrides this parameter, so only editing that part's own value changes it. */
  overridden?:boolean;
};

const boxRoles=[['x_min','x_max'],['y_min','y_max'],['bottom','top']];
const fixedRoles:Record<string,Record<string,string[]>>={
  cylinder:{diameter:['side'],height:['top','bottom']},
  cone:{bottom_diameter:['side'],top_diameter:['side'],height:['top','bottom']},
  sphere:{diameter:['surface']},
  hole:{diameter:['wall'],depth:['wall']},
  hole_pattern:{diameter:['wall'],depth:['wall'],spacing_x:['wall'],spacing_y:['wall'],rows:['wall'],columns:['wall']},
  counterbore:{diameter:['wall'],counterbore_diameter:['counterbore_wall'],counterbore_depth:['counterbore_wall']},
  countersink:{diameter:['wall'],countersink_diameter:['countersink'],angle:['countersink']},
  pocket:{size:['wall'],depth:['floor']},
  extrude:{height:['start','end']},
  revolve:{profile:['side'],angle:['start','end']},
  sweep:{profile:['side']},
  loft:{sections:['side'],profile:['side']},
  fillet:{radius:['surface'],edges:['surface']},
  chamfer:{distance:['surface'],edges:['surface']},
  shell:{thickness:['inner']},
  offset:{distance:['surface']},
};

/** What each parameter drives: the feature properties, generator inputs and placements that read it, in document order. */
export function parameterTargets(document:ScopeDocument):Record<string,ParameterTarget[]>{
  const {names,collect}=parameterReader(record(document.parameters));
  const targets:Record<string,ParameterTarget[]>=Object.fromEntries([...names].map(name=>[name,[]]));
  const seen=new Set<string>();
  const add=(name:string,target:ParameterTarget)=>{
    const key=JSON.stringify([name,target.part,target.feature,target.occurrence,target.property,!!target.overridden]);
    if(seen.has(key))return;
    seen.add(key);targets[name].push(target);
  };
  const reads=(value:unknown)=>{const found=new Set<string>();collect(value,found);return found;};
  // An override replaces only direct reads; derived parameters keep the model value.
  const partReads=(value:unknown,overrides:Record<string,unknown>)=>{
    const direct=new Set<string>(),model=new Set<string>();
    collect(value,direct,false);
    for(const name of direct)if(!Object.hasOwn(overrides,name))collect(name,model);
    return [
      ...[...model].map(name=>({name,overridden:false})),
      ...[...direct].filter(name=>Object.hasOwn(overrides,name)).map(name=>({name,overridden:true})),
    ];
  };
  const generators=record(document.generators);
  const measurements=record(document.measurements);
  for(const part of document.parts){
    const overrides=record(part.parameter_overrides);
    const emit=(value:unknown,target:ParameterTarget)=>{
      for(const {name,overridden} of partReads(value,overrides))add(name,overridden?{...target,overridden}:target);
    };
    for(const feature of part.features??[]){
      if(feature.suppressed)continue;
      const base={part:part.id,feature:feature.id,kind:feature.kind};
      const params=record(feature.params),kind=feature.kind??'';
      for(const [key,value] of Object.entries(params)){
        if(kind==='generator'&&key==='generator')continue;
        if(kind==='box'&&key==='size'&&Array.isArray(value)){
          const axes=new Map<string,{overridden:boolean;indexes:number[]}>();
          value.slice(0,3).forEach((component,index)=>{
            for(const {name,overridden} of partReads(component,overrides)){
              const id=`${name} ${overridden}`,entry=axes.get(id)??{overridden,indexes:[]};
              entry.indexes.push(index);axes.set(id,entry);
            }
          });
          for(const [id,{overridden,indexes}] of axes)add(id.split(' ')[0],{
            ...base,property:indexes.length===3?'size':`size ${indexes.map(index=>'xyz'[index]).join(', ')}`,
            roles:indexes.flatMap(index=>boxRoles[index]),...(overridden?{overridden}:{}),
          });
          continue;
        }
        if(kind==='extrude'&&key==='profile'){
          const {holes,...outline}=record(value);
          const outer=partReads(outline,overrides),bore=partReads(holes,overrides);
          // These outlines are convex, so their `inner` faces can only be the holes.
          const simple=['circle','slot','rectangle'].includes(String(outline.kind));
          const has=(list:typeof outer,name:string,overridden:boolean)=>list.some(item=>item.name===name&&item.overridden===overridden);
          for(const {name,overridden} of partReads(value,overrides))add(name,{
            ...base,property:key,roles:[has(outer,name,overridden)?'side':'inner'],
            ...(simple&&holes&&has(outer,name,overridden)&&!has(bore,name,overridden)?{except:['inner']}:{}),...(overridden?{overridden}:{}),
          });
          continue;
        }
        const roles=key==='at'?undefined:kind==='thread'?['side']:fixedRoles[kind]?.[key];
        emit(value,{...base,property:key,...(roles?{roles}:{})});
      }
      const generator=params.generator;
      if(typeof generator!=='string')continue;
      for(const [input,value] of Object.entries(record(record(generators[generator]).inputs))){
        const binding=record(value);
        emit([binding.parameter,typeof binding.measurement==='string'?record(measurements[binding.measurement]).value:null],{...base,property:input,generated:true});
      }
    }
  }
  for(const item of Array.isArray(document.occurrences)?document.occurrences:[]){
    const {id,name:_name,part,parent:_parent,...placement}=record(item);
    if(typeof id!=='string'||typeof part!=='string')continue;
    for(const name of reads(placement))add(name,{part,occurrence:id,property:'position'});
  }
  return targets;
}

/** Parameters grouped by the part that solely owns them; the rest belong to the model. */
export type ParameterGroup={
  /** The owning part, or null for shared, model-level and unused parameters. */
  part:string|null;
  names:string[];
};

export function parameterGroups(document:ScopeDocument):ParameterGroup[]{
  const scopes=parameterScopes(document);
  const shared:string[]=[];
  const byPart=new Map<string,string[]>();
  for(const name of Object.keys(record(document.parameters))){
    const scope=scopes[name]??{parts:[],shared:true};
    const owner=!scope.shared&&scope.parts.length===1?scope.parts[0]:null;
    if(owner===null){shared.push(name);continue;}
    const names=byPart.get(owner)??[];
    names.push(name);byPart.set(owner,names);
  }
  return [
    ...(shared.length?[{part:null,names:shared}]:[]),
    ...document.parts.flatMap(part=>{
      const names=byPart.get(part.id);
      return names?[{part:part.id,names}]:[];
    }),
  ];
}

/** Parameters read outside parts and generators, such as placements, mates and frames. */
export function modelLevelParameters(document:ScopeDocument):Set<string>{
  const {collect}=parameterReader(record(document.parameters)),found=new Set<string>();
  const {parts:_parts,parameters:_parameters,generators:_generators,measurements:_measurements,name:_name,description:_description,...rest}=document;
  collect(rest,found);
  return found;
}

/** Where each parameter is used, read from the expressions in the document. */
export function parameterScopes(document:ScopeDocument):Record<string,ParameterScope>{
  const {names,collect}=parameterReader(record(document.parameters));
  const generators=record(document.generators);
  const measurements=record(document.measurements);
  const used=document.parts.map(part=>{
    const found=new Set<string>();
    for(const feature of part.features??[]){
      collect(feature.params,found);
      const generator=feature.params?.generator;
      if(typeof generator!=='string')continue;
      for(const input of Object.values(record(record(generators[generator]).inputs))){
        const binding=record(input);
        collect(binding.parameter,found);
        if(typeof binding.measurement==='string')collect(record(measurements[binding.measurement]).value,found);
      }
    }
    return {id:part.id,found};
  });
  // Placements and frames position parts against each other.
  const placed=modelLevelParameters(document);
  return Object.fromEntries([...names].map(name=>{
    const parts=used.filter(part=>part.found.has(name)).map(part=>part.id);
    return [name,{parts,shared:placed.has(name)||parts.length!==1}];
  }));
}
