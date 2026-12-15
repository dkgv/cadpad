import type {Entity,SceneModel} from './index';

/** Exact revision-scoped IDs only; a tessellation ordinal is not an identity. */
export function sceneEntity(model:SceneModel,revision:string,entity:Entity|null):Entity|null {
  if(!entity||entity.revision!==revision)return null;
  const part=model.parts.find(part=>part.instance_id===entity.instance_id);
  return part&&(entity.entity_id==='part:0'||part.mesh.face_ids.includes(entity.entity_id)||part.mesh.edge_ids.includes(entity.entity_id))?entity:null;
}

export function sameEntity(a:Entity|null|undefined,b:Entity|null|undefined){return !!a&&!!b&&a.revision===b.revision&&a.instance_id===b.instance_id&&a.entity_id===b.entity_id;}
/** A, B, … Z, AA, AB … for referenced entities in selection order. */
export function referenceLetter(index:number){let text='';let n=index;do{text=String.fromCharCode(65+n%26)+text;n=Math.floor(n/26)-1;}while(n>=0);return text;}

export interface SceneSelectionRetention {
  /** Selection kept for the loaded scene; null when the previous entity is gone. */
  selection:Entity|null;
  /** The prior selection that this load lost, or null when nothing was lost. */
  lost:Entity|null;
  /** Whether the owner must be told that the old selection was cleared. */
  clear:boolean;
}
/** Decide the selection kept across a scene reload. Remeshing the same revision
 * keeps an entity only while its exact id remains published; a new revision, a
 * removed entity or a hidden occurrence clears and reports the old selection
 * instead of rebinding it to a neighbour. */
export function retainSceneSelection(model:SceneModel,revision:string,previous:Entity|null,preserve:boolean,hidden?:ReadonlySet<string>):SceneSelectionRetention{
  if(!preserve)return {selection:null,lost:previous,clear:true};
  const selection=previous&&!hidden?.has(previous.instance_id)?sceneEntity(model,revision,previous):null;
  return {selection,lost:previous&&!selection?previous:null,clear:!!previous&&!selection};
}
