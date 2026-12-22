import type {Entity,Part} from './index';

/** A native feature or repair-candidate target from the feature tree or an event. */
export interface NativeFeatureTarget {
  /** Occurrence instance id, occurrence id (`native.occurrence`), display name, or definition id (`native.part`). */
  part?:string|null;
  /** Explicit occurrence identity; checked before `part` when both are present. */
  occurrence?:string|null;
  /** Published feature id (for example `feat:bore`) or a bare semantic key such as `top`. */
  feature?:string|null;
  /** Published role (for example `wall`), resolved as `<feature>/<role>`. */
  role?:string|null;
  /** Reference id in the publication's `resolved_references` map. */
  reference?:string|null;
  /** When present, a target from another workspace or revision is rejected as stale. */
  workspace?:string|null;
  revision?:string|null;
}

export interface NativeFeatureResolution {
  /** The target names another workspace or revision and must leave the current scene alone. */
  stale:boolean;
  /** Exact revision-scoped entities to highlight. An empty list clears a previous highlight. */
  entities:Entity[];
}

export interface FeatureIdentity {feature:string;role:string|null}

const text=(value:string|null|undefined)=>typeof value==='string'&&value.length?value:null;
const entityIdPattern=/^(?:face|edge):(?:0|[1-9]\d*)$/;

function publishedEntity(part:Part,id:string){
  if(!entityIdPattern.test(id))return false;
  const mesh=part.mesh;
  if(!mesh)return true;
  return id.startsWith('face:')?(mesh.face_ids??[]).includes(id):(mesh.edge_ids??[]).includes(id);
}

/** Occurrences (published instances) addressed by `target`, in publication order.
 * An explicit occurrence identity wins. Otherwise instance id, occurrence id,
 * display name, definition id and publication id are tried in that order.
 * Every match is returned; a target is never collapsed to the first part. */
export function matchingOccurrences(parts:Part[],target:NativeFeatureTarget):Part[]{
  const occurrence=text(target.occurrence);
  if(occurrence)return parts.filter(part=>part.instance_id===occurrence||part.native?.occurrence===occurrence);
  const requested=text(target.part);
  if(!requested)return [];
  const levels:((part:Part)=>boolean)[]=[
    part=>part.instance_id===requested,
    part=>part.native?.occurrence===requested,
    part=>part.name===requested,
    part=>part.native?.part===requested,
    part=>part.id===requested,
  ];
  for(const matches of levels){
    const found=parts.filter(matches);
    if(found.length)return found;
  }
  return [];
}

function featureKeys(part:Part,target:NativeFeatureTarget){
  const features=part.features??{};
  const feature=text(target.feature),role=text(target.role);
  if(feature&&role)return [`${feature}/${role}`];
  if(feature)return Object.keys(features).filter(key=>key===feature||key.startsWith(`${feature}/`));
  if(role)return Object.keys(features).filter(key=>key===role);
  return [];
}

function targetEntityIds(part:Part,target:NativeFeatureTarget){
  const reference=text(target.reference);
  if(reference)return [...(part.resolved_references?.[reference]??[])];
  if(text(target.feature)||text(target.role)){
    const features=part.features??{};
    return featureKeys(part,target).flatMap(key=>features[key]??[]);
  }
  return ['part:0'];
}

/** Revision-scoped entities highlighted for a native target. A stale owner returns
 * `stale: true`; an unmatched part, role or removed tessellation id returns an
 * empty list so the caller clears the old highlight instead of rebinding it. */
export function resolveNativeFeatureTarget(parts:Part[],revision:string,target:NativeFeatureTarget|null,workspace?:string|null):NativeFeatureResolution{
  if(!target)return {stale:false,entities:[]};
  if(target.revision!=null&&target.revision!==revision)return {stale:true,entities:[]};
  if(target.workspace!=null&&target.workspace!==(workspace??null))return {stale:true,entities:[]};
  const explicit=!!(text(target.reference)||text(target.feature)||text(target.role));
  const entities:Entity[]=[],seen=new Set<string>();
  for(const part of matchingOccurrences(parts,target)){
    if(!part.instance_id)continue;
    for(const id of targetEntityIds(part,target)){
      if(id==='part:0'){if(explicit)continue;}
      else if(!publishedEntity(part,id))continue;
      const key=`${part.instance_id}\u0000${id}`;
      if(seen.has(key))continue;
      seen.add(key);
      entities.push({revision,instance_id:part.instance_id,entity_id:id});
    }
  }
  return {stale:false,entities};
}

/** One thing a model parameter drives: a feature's faces, or a placed occurrence. */
export interface NativeParameterTarget extends NativeFeatureTarget {
  /** Published roles the parameter moves; omitted means the whole feature. */
  roles?:string[];
  /** Published roles the parameter leaves alone, such as the bore of a ring whose outline it drives. */
  except?:string[];
  /** The feature is a generator, whose published ids are `<feature>:<key>`. */
  generated?:boolean;
}

export interface NativeParameterResolution {
  stale:boolean;
  entities:Entity[];
  /** Occurrences whose driven feature has no face of its own left; they are pointed at, never filled. */
  located:string[];
  /** Per target: exact faces, a moved component, a feature without faces, or no matching occurrence. */
  resolved:('faces'|'part'|'located'|null)[];
}

function parameterEntityIds(part:Part,target:NativeParameterTarget){
  const feature=text(target.feature);
  if(!feature)return [];
  const published=Object.entries(part.features??{}).filter(([key])=>key===feature||key.startsWith(`${feature}/`)||!!target.generated&&key.startsWith(`${feature}:`));
  const ids=(entries:typeof published)=>entries.flatMap(([,found])=>found).filter(id=>publishedEntity(part,id));
  const named=(roles?:string[])=>ids(published.filter(([key])=>roles?.some(role=>key.endsWith(`/${role}`))));
  const spared=new Set(named(target.except)),requested=named(target.roles),kept=requested.filter(id=>!spared.has(id));
  if(kept.length)return kept;
  if(requested.length)return requested;
  // Some builds publish a bore only as part of the outline.
  const outline=target.roles?.includes('inner')?named(['side']):[];
  return outline.length?outline:ids(published);
}

/** Entities for everything a parameter drives, deduplicated. Each target falls back
 * from its roles to the whole feature. Only a placement, which moves the whole
 * component, resolves to `part:0`. */
export function resolveNativeParameterTargets(parts:Part[],revision:string,targets:NativeParameterTarget[],workspace?:string|null):NativeParameterResolution{
  if(targets.some(target=>target.revision!=null&&target.revision!==revision||target.workspace!=null&&target.workspace!==(workspace??null)))return {stale:true,entities:[],located:[],resolved:[]};
  const entities:Entity[]=[],seen=new Set<string>(),located=new Set<string>();
  const resolved=targets.map(target=>{
    const occurrence=text(target.occurrence);
    // A placement also moves its patterned copies `<occurrence>[n]` and nested components `<occurrence>/<child>`.
    const found=occurrence?parts.filter(part=>part.instance_id===occurrence||part.native?.occurrence===occurrence||part.native?.occurrence?.startsWith(`${occurrence}[`)||part.native?.occurrence?.startsWith(`${occurrence}/`)):matchingOccurrences(parts,target);
    let result:'faces'|'part'|'located'|null=null;
    for(const part of found){
      if(!part.instance_id)continue;
      const faces=parameterEntityIds(part,target);
      if(!faces.length&&text(target.feature)){located.add(part.instance_id);result??='located';continue;}
      if(faces.length)result='faces';else result??='part';
      for(const id of faces.length?faces:['part:0']){
        const key=`${part.instance_id}\u0000${id}`;
        if(seen.has(key))continue;
        seen.add(key);
        entities.push({revision,instance_id:part.instance_id,entity_id:id});
      }
    }
    return result;
  });
  for(const entity of entities)located.delete(entity.instance_id);
  return {stale:false,entities,located:[...located],resolved};
}

/** Published feature/role entries that contain an exact tessellation entity id. */
export function featureIdentitiesForEntity(part:Part,entityId:string):FeatureIdentity[]{
  const identities:FeatureIdentity[]=[];
  for(const [key,ids] of Object.entries(part.features??{})){
    if(!Array.isArray(ids)||!ids.includes(entityId))continue;
    const slash=key.indexOf('/');
    identities.push(slash>0?{feature:key.slice(0,slash),role:key.slice(slash+1)}:{feature:key,role:null});
  }
  return identities;
}
