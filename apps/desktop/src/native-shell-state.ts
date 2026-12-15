/**
 * Desktop shell guards for native projects (G06): conflicts between windows,
 * renderer loss, pending generation and undo availability.
 */

export const windowEditKey=(project:string)=>`cadpad.native-window-edit.v1:${project}`;
export type WindowEdit={project:string;revision:string;window:string;at:number};

/** Announce an edit this window made, so other windows can warn about it. */
export function publishWindowEdit(edit:Omit<WindowEdit,'at'>,storage:Pick<Storage,'setItem'>|undefined=globalThis.window?.localStorage){
  const value:WindowEdit={...edit,at:Date.now()};
  try{storage?.setItem(windowEditKey(edit.project),JSON.stringify(value));}catch{}
  return value;
}

export function readWindowEdit(project:string,storage:Pick<Storage,'getItem'>|undefined=globalThis.window?.localStorage):WindowEdit|null{
  try{
    const saved:unknown=JSON.parse(storage?.getItem(windowEditKey(project))??'null');
    const record=saved as Partial<WindowEdit>|null;
    return record&&typeof record.project==='string'&&typeof record.revision==='string'&&typeof record.window==='string'
      ?{project:record.project,revision:record.revision,window:record.window,at:typeof record.at==='number'?record.at:0}
      :null;
  }catch{return null;}
}

export type WindowConflict={project:string;revision:string;window:string;message:string};

/** A conflict when another window committed a revision this window has not loaded. */
export function windowConflict(edit:WindowEdit|null,current:{project:string;revision:string;window:string}):WindowConflict|null{
  if(!edit||edit.window===current.window||edit.project!==current.project||edit.revision===current.revision)return null;
  return {
    project:edit.project,revision:edit.revision,window:edit.window,
    message:'Another window changed this project. Reload to see the latest revision before editing.',
  };
}

/** Plain-language notice when the 3D renderer is lost; the model tree stays usable. */
export function rendererLossNotice(error:unknown){
  const detail=error instanceof Error?error.message:typeof error==='string'?error:'';
  return `${detail?`${detail}. `:''}The 3D view stopped. Parts, steps and parameters are still available; reload the window to restore the view.`;
}

export type GenerationPhase='idle'|'pending'|'failed'|'done';
/** Text for the status region while a generated feature is rebuilding. */
export function generationStatusText(phase:GenerationPhase,detail?:string){
  if(phase==='pending')return detail?`Updating ${detail}…`:'Regenerating model…';
  return '';
}

/** Undo stays available except while a generation would race it. */
export function undoAvailability({canUndo,pending}:{canUndo:boolean;pending:boolean}){
  if(!canUndo)return {allowed:false,reason:'Nothing to undo.'};
  if(pending)return {allowed:false,reason:'A change is still being applied. Undo is available when it finishes.'};
  return {allowed:true,reason:''};
}

/** Long previews report progress without blocking the model tree. */
export function previewProgressText(phase:'idle'|'running'|'ready'|'cancelled'|'failed',label:string){
  switch(phase){
    case 'running':return `Previewing ${label}…`;
    case 'cancelled':return `Preview of ${label} cancelled.`;
    case 'failed':return `Preview of ${label} failed.`;
    default:return '';
  }
}

/** The G06 desktop checks, each with the guard that keeps it true. */
export const desktopChecks=[
  {id:'keyboard',title:'Keyboard navigation and activation',guard:'moveTreeFocus in native-keyboard.ts'},
  {id:'screen-reader',title:'Screen-reader names',guard:'nativeRowName in native-catalog.ts'},
  {id:'multi-window',title:'Multi-window conflicts',guard:'windowConflict'},
  {id:'large-trees',title:'Large trees',guard:'rowBudget in native-keyboard.ts'},
  {id:'renderer-loss',title:'Renderer loss',guard:'rendererLossNotice'},
  {id:'long-preview',title:'Long-running previews',guard:'previewProgressText'},
  {id:'undo-pending',title:'Undo while a generation is pending',guard:'undoAvailability'},
] as const;
