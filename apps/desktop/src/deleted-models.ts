/**
 * Models deleted from Explorer, newest last, so Undo can bring them back. Kept
 * per project and shared by every open tab; the files wait in `.cadpad/trash`.
 */
import {useSyncExternalStore} from 'react';

export type DeletedModel={trash:string;path:string;name:string;/** When it was deleted, in milliseconds. */at:number};
/** What the last delete or restore did. `deleted` offers Undo. */
export type DeletionNote={project:string;message:string;deleted?:DeletedModel};
/** Same limits as the trash folder (`project_files.rs`), so Undo never offers a file that is gone. */
const LIMIT=50,MAX_AGE=30*24*60*60*1000;
const key=(project:string)=>`cadpad:deleted-models:${project}`;
const listeners=new Set<()=>void>();
let note:DeletionNote|null=null;
const changed=()=>{for(const listener of listeners)listener();};
const subscribe=(listener:()=>void)=>{listeners.add(listener);return()=>{listeners.delete(listener);};};

function read(project:string):DeletedModel[]{
  try{
    const saved=JSON.parse(window.localStorage.getItem(key(project))??'[]');
    return Array.isArray(saved)?saved.filter(item=>typeof item?.trash==='string'&&typeof item.path==='string'&&Number.isFinite(item.at)&&item.at>Date.now()-MAX_AGE):[];
  }catch{return [];}
}
function write(project:string,items:DeletedModel[]){
  try{window.localStorage.setItem(key(project),JSON.stringify(items.slice(-LIMIT)));}catch{}
  changed();
}
export const lastDeleted=(project:string|undefined)=>project?read(project).at(-1):undefined;
export const rememberDeleted=(project:string,item:DeletedModel)=>write(project,[...read(project),item]);
export const forgetDeleted=(project:string,item:DeletedModel)=>write(project,read(project).filter(other=>other.trash!==item.trash));
/** The trash was emptied: nothing is left to restore, so a waiting Undo goes too. */
export function forgetAllDeleted(project:string){
  if(note?.project===project)note=null;
  write(project,[]);
}
export function showDeletionNote(next:DeletionNote|null){note=next;changed();}
export const useDeletionNote=()=>useSyncExternalStore(subscribe,()=>note);
export const useCanRestore=(project:string|undefined)=>useSyncExternalStore(subscribe,()=>!!lastDeleted(project));
