/** Wording for the component models a turn changed. The engine computes every fact shown here. */
export type UsedByFile={path:string;direct:boolean;pinned:boolean;pin_breaks:boolean};
export type ComponentChange={workspace:string;path:string;before:string;after:string;used_by?:{files:UsedByFile[];total:number}|null};
type Message={role:string;component_changes?:ComponentChange[]};

/** What the turn answered by the reply at `index` changed; it is recorded on that turn's user message. */
export function replyComponentChanges(messages:Message[],index:number):ComponentChange[]{
  for(let at=index-1;at>=0;at--)if(messages[at].role==='user')return messages[at].component_changes??[];
  return [];
}

/** Component files that undoing the messages from `index` on puts back, sorted. */
export function componentPathsFrom(messages:Message[],index:number):string[]{
  const paths=messages.slice(index).flatMap(message=>(message.component_changes??[]).map(change=>change.path));
  return [...new Set(paths)].sort();
}

/** A sentence for a confirm dialog; empty when no component file is involved. */
export function componentNote(verb:'reverts'|'restores',paths:string[]){
  return paths.length?` This also ${verb} ${paths.join(', ')}.`:'';
}

/** `also` names other users of the file; `breaks` those whose pinned link no longer matches. */
export function usedByText(change:ComponentChange):{also:string|null;breaks:string|null}{
  const files=change.used_by?.files??[];
  const fine=files.filter(file=>!file.pin_breaks).map(file=>file.path);
  const broken=files.filter(file=>file.pin_breaks).map(file=>file.path);
  const more=Math.max(0,(change.used_by?.total??0)-files.length);
  const names=[...fine,...(more?[`${more} more`]:[])];
  return {
    also:names.length?`Also used by ${names.join(', ')}`:null,
    breaks:broken.length?`Pinned link no longer matches: ${broken.join(', ')}. Relink to build again.`:null,
  };
}
