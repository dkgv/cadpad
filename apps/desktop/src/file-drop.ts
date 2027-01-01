import type React from 'react';
import {useEffect,useRef,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';

const ADDABLE=/\.(cadpad|step|stp|stl)$/i;
/** Same limit as `portable::ASSET_LIMIT`; checked before the file is read into memory. */
const MAX_BYTES=256*1024*1024;

const describe=(error:unknown)=>(error as {message?:string})?.message??String(error);
/** Header values must be ASCII; JSON escapes carry any other file name. */
const asciiJson=(value:unknown)=>JSON.stringify(value).replace(/[\u007f-\uffff]/g,char=>'\\u'+char.charCodeAt(0).toString(16).padStart(4,'0'));

/** Copy files from outside Cadpad into `folder` ('' is the project folder). */
export async function addProjectFiles(workspace:string,folder:string,files:File[]){
  const added:string[]=[],problems:string[]=[];
  for(const file of files){
    if(!ADDABLE.test(file.name)){problems.push(`${file.name} was not added. Drop .cadpad, .step, .stp or .stl files.`);continue;}
    if(file.size>MAX_BYTES){problems.push(`${file.name} was not added. Files can be up to 256 MB.`);continue;}
    try{
      const bytes=new Uint8Array(await file.arrayBuffer());
      const {path}=await invoke<{path:string}>('add_project_file',bytes,{headers:{'cadpad-file':asciiJson({workspace,folder,name:file.name})}});
      added.push(path);
    }catch(error){problems.push(`${file.name} was not added. ${describe(error)}`);}
  }
  return {added,problems};
}

/** Lets an element take files from Finder or Explorer. Rows name their folder with `data-drop-folder`. */
export function useFileDrop(onDrop:(files:File[],folder:string)=>void){
  const [folder,setFolder]=useState<string|null>(null);
  const timer=useRef(0);
  useEffect(()=>()=>window.clearTimeout(timer.current),[]);
  // Dragover repeats while files hover. Leave also fires between child rows, and
  // a cancelled drag may not report one, so the hint ends when dragover stops.
  const clearAfter=(ms:number)=>{
    window.clearTimeout(timer.current);
    timer.current=window.setTimeout(()=>setFolder(null),ms);
  };
  const hasFiles=(event:React.DragEvent)=>[...event.dataTransfer.types].includes('Files');
  const folderAt=(event:React.DragEvent)=>(event.target as Element).closest<HTMLElement>('[data-drop-folder]')?.dataset.dropFolder??'';
  const handlers={
    onDragOver:(event:React.DragEvent)=>{
      if(!hasFiles(event))return;
      event.preventDefault();
      event.dataTransfer.dropEffect='copy';
      setFolder(folderAt(event));
      clearAfter(700);
    },
    onDragLeave:(event:React.DragEvent)=>{if(hasFiles(event))clearAfter(100);},
    onDrop:(event:React.DragEvent)=>{
      if(!hasFiles(event))return;
      event.preventDefault();
      window.clearTimeout(timer.current);
      setFolder(null);
      const files=[...event.dataTransfer.files];
      if(files.length)onDrop(files,folderAt(event));
    },
  };
  return {folder,handlers};
}

/** A file dropped where nothing takes it would replace the app with that file. */
export function ignoreStrayFileDrops(){
  const ignore=(event:DragEvent)=>{
    if(event.defaultPrevented||!event.dataTransfer||![...event.dataTransfer.types].includes('Files'))return;
    event.preventDefault();
    event.dataTransfer.dropEffect='none';
  };
  window.addEventListener('dragover',ignore);
  window.addEventListener('drop',ignore);
}
