/**
 * Assembly presentation for native models (H07/H08): the placement report from
 * the compiled plan, per-occurrence parts list rows that distinguish shared
 * definitions from independent copies, and a plain-language notice for what an
 * export actually carries. Everything here reads replies the core already
 * publishes; nothing here computes geometry or acceptance.
 */

export type AssemblyOutcomeRow={
  id:string;
  kind:string;
  status:'solved'|'validated_only'|'redundant'|'conflict'|string;
  residual_mm?:number|null;
  residual_deg?:number|null;
  message:string;
};

export type AssemblyReport={
  grounded:string[];
  solve_order:string[];
  outcomes:AssemblyOutcomeRow[];
  redundant:string[];
  conflicts:string[];
  residual_max_mm:number;
  residual_max_deg:number;
  degrees_of_freedom:number;
  preserved_last_valid_pose:boolean;
  tolerance_mm:number;
  tolerance_deg:number;
  motion_gated:boolean;
};

export type PartsListRow={
  instance_id:string;
  occurrence_id?:string|null;
  definition_id:string;
  name:string;
  kind:'shared'|'independent';
  shared_instances:number;
  accuracy?:string|null;
  units?:string|null;
  volume_mm3?:number|null;
  mass_kg?:number|null;
  visible?:boolean|null;
  position?:number[]|null;
  material?:string|null;
};

export type ExchangeNotice={format:string;flattenedMesh:boolean;title:string;detail:string;unsupported:string[]};

const number=(value:unknown):number|null=>typeof value==='number'&&Number.isFinite(value)?value:null;
const strings=(value:unknown):string[]=>Array.isArray(value)?value.filter((item):item is string=>typeof item==='string'):[];

/** Read the placement report from a compiled plan; null when the model has none. */
export function readAssemblyReport(plan:unknown):AssemblyReport|null{
  const raw=(plan as {assembly?:unknown}|null|undefined)?.assembly;
  if(!raw||typeof raw!=='object')return null;
  const record=raw as Record<string,unknown>;
  const outcomes=Array.isArray(record.outcomes)
    ?record.outcomes.filter((item):item is Record<string,unknown>=>!!item&&typeof item==='object').map(item=>({
      id:String(item.id??''),
      kind:String(item.kind??''),
      status:String(item.status??'validated_only'),
      residual_mm:number(item.residual_mm),
      residual_deg:number(item.residual_deg),
      message:String(item.message??''),
    }))
    :[];
  return {
    grounded:strings(record.grounded),
    solve_order:strings(record.solve_order),
    outcomes,
    redundant:strings(record.redundant),
    conflicts:strings(record.conflicts),
    residual_max_mm:number(record.residual_max_mm)??0,
    residual_max_deg:number(record.residual_max_deg)??0,
    degrees_of_freedom:number(record.degrees_of_freedom)??0,
    preserved_last_valid_pose:record.preserved_last_valid_pose===true,
    tolerance_mm:number(record.tolerance_mm)??0,
    tolerance_deg:number(record.tolerance_deg)??0,
    motion_gated:record.motion_gated===true,
  };
}

const millimetres=(value:number)=>`${value<0.001?'0.000':value.toFixed(3)} mm`;
const degrees=(value:number)=>`${value.toFixed(3)}°`;

/** Plain-language lines describing the placement result, safe to show as-is. */
export function assemblySummary(report:AssemblyReport):string[]{
  const lines:string[]=[];
  const solved=report.outcomes.filter(outcome=>outcome.status==='solved').length;
  const checked=report.outcomes.filter(outcome=>outcome.status==='validated_only').length;
  if(solved)lines.push(`${solved} placement${solved===1?'':'s'} applied.`);
  if(checked)lines.push(`${checked} placement rule${checked===1?'':'s'} checked without moving anything.`);
  if(report.redundant.length)lines.push(`${report.redundant.length} repeated rule${report.redundant.length===1?'':'s'} ignored.`);
  lines.push(`Largest position error ${millimetres(report.residual_max_mm)}; largest angle error ${degrees(report.residual_max_deg)}.`);
  lines.push(report.degrees_of_freedom===0
    ?'The assembly is fully positioned.'
    :`${report.degrees_of_freedom} degree${report.degrees_of_freedom===1?'':'s'} of movement remain.`);
  if(report.grounded.length)lines.push(`${report.grounded.length} part${report.grounded.length===1?'':'s'} hold${report.grounded.length===1?'s':''} the assembly in place.`);
  if(report.conflicts.length){
    lines.push(report.preserved_last_valid_pose
      ?'The placement rules disagree, so the last working positions were kept.'
      :'The placement rules disagree.');
  }
  if(report.motion_gated)lines.push('Motion and simulation are not run by placement.');
  return lines;
}

/** One plain sentence per record that could not be applied. */
export function assemblyConflictText(report:AssemblyReport):string[]{
  return report.outcomes.filter(outcome=>outcome.status==='conflict').map(outcome=>outcome.message);
}

/** Parts list rows from the get_native_document reply, tolerating a bare array. */
export function partsListRows(reply:unknown):PartsListRow[]{
  const raw=Array.isArray(reply)?reply:(reply as {parts_list?:unknown}|null|undefined)?.parts_list;
  if(!Array.isArray(raw))return [];
  return raw.filter((row):row is Record<string,unknown>=>!!row&&typeof row==='object').map(row=>({
    instance_id:String(row.instance_id??row.name??''),
    occurrence_id:typeof row.occurrence_id==='string'?row.occurrence_id:null,
    definition_id:String(row.definition_id??row.part_id??''),
    name:String(row.name??row.instance_id??''),
    kind:row.kind==='shared'?'shared':'independent',
    shared_instances:number(row.shared_instances)??1,
    accuracy:typeof row.accuracy==='string'?row.accuracy:null,
    units:typeof row.units==='string'?row.units:null,
    volume_mm3:number(row.volume_mm3),
    mass_kg:number(row.mass_kg),
    visible:typeof row.visible==='boolean'?row.visible:null,
    position:Array.isArray(row.position)?row.position.filter((item):item is number=>typeof item==='number'):null,
    material:typeof row.material==='string'?row.material:null,
  }));
}

/** Shared definitions are edited together; independent copies change alone. */
export function partsKindText(row:PartsListRow):string{
  return row.kind==='shared'
    ?`Shared definition, ${row.shared_instances} occurrences change together.`
    :'Independent copy; editing it leaves other occurrences alone.';
}

export function partsQuantityText(row:PartsListRow):string{
  const parts:string[]=[];
  if(row.volume_mm3!==null&&row.volume_mm3!==undefined)parts.push(`${row.volume_mm3.toFixed(1)} mm³`);
  if(row.mass_kg!==null&&row.mass_kg!==undefined)parts.push(`${(row.mass_kg*1000).toFixed(2)} g`);
  return parts.length?parts.join(' · '):'Not measured yet';
}

/** Export notice: STEP keeps exact solids and placement, STL is a flat mesh. */
export function exchangeNotice(metadata:unknown):ExchangeNotice|null{
  if(!metadata||typeof metadata!=='object')return null;
  const record=metadata as Record<string,unknown>;
  const format=String(record.format??'').toUpperCase();
  if(!format)return null;
  const flattenedMesh=record.flattened_mesh===true;
  const unsupported=strings(record.unsupported_metadata);
  return {
    format,
    flattenedMesh,
    title:flattenedMesh?`${format} export is a flattened mesh`:`${format} export keeps exact solids`,
    detail:typeof record.plain_language==='string'&&record.plain_language
      ?record.plain_language
      :flattenedMesh
        ?'Triangle mesh with placement applied; faces, names and assembly structure are not carried.'
        :'Exact solid geometry with placement, units and occurrence names preserved.',
    unsupported,
  };
}
