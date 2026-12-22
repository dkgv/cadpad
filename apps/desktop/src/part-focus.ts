/**
 * Part to select once its model is on screen. Quick open can pick a part inside a
 * model that is not open yet, so the request waits until that model's parts load.
 */
export type PartFocus={project:string;entry:string;instances:string[]};
type Part={instance_id:string;name:string};

let pending:PartFocus|null=null;
export const PART_FOCUS_EVENT='cadpad-part-focus';

/** Replaces any earlier request; null drops it. */
export function requestPartFocus(next:PartFocus|null){
  pending=next;
  if(next)window.dispatchEvent(new Event(PART_FOCUS_EVENT));
}

/** The requested part's instance id, taken once this model has parts. */
export function takePartFocus(project:string,entry:string,parts:readonly Part[]):string|null{
  if(!pending||pending.project!==project||pending.entry!==entry||!parts.length)return null;
  const {instances}=pending;
  pending=null;
  for(const name of instances){
    const part=parts.find(item=>item.instance_id===name||item.name===name);
    if(part)return part.instance_id;
  }
  return null;
}
