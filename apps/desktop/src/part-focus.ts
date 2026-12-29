/**
 * Part to select once its model is on screen. Quick open can pick a part inside a
 * model that is not open yet, so the request waits until that model's parts load.
 */
export type PartFocus={project:string;entry:string;instances:string[];definition?:string};
type Part={instance_id:string;name:string;definitionId?:string;occurrenceId?:string;native?:{part?:string;occurrence?:string}};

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
  const target=pending;
  pending=null;
  return focusedInstance(target,parts);
}

/** Match a definition before any placement names. Use the same copy in both views. */
export function focusedInstance({definition,instances}:Pick<PartFocus,'definition'|'instances'>,parts:readonly Part[]):string|null{
  const occurrence=(part:Part)=>part.occurrenceId??part.native?.occurrence;
  if(definition){
    const matches=parts.filter(part=>(part.definitionId??part.native?.part)===definition);
    const exact=matches.find(part=>occurrence(part)===instances[0]);
    if(exact)return exact.instance_id;
    // A direct part link need not preserve a source occurrence. Row orders can differ.
    return matches.map(part=>part.instance_id).sort()[0]??null;
  }
  for(const name of instances){
    const part=parts.find(item=>item.instance_id===name||occurrence(item)===name)??parts.find(item=>item.name===name);
    if(part)return part.instance_id;
  }
  return null;
}
