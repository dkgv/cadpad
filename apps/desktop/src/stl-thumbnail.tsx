import {useEffect,useRef,useState,type ReactNode} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {watchProjectFiles} from './project-files';

/** Rendered edge in device pixels; CSS shows it at half size for sharp HiDPI rows. */
const THUMB_PIXELS=64;
const CACHE_LIMIT=200;
const CONCURRENCY=4;

type Thumb={size:number;pixels:Uint8Array};
type Result=Thumb|{error:string};

const cache=new Map<string,Promise<Result>>();
const watched=new Map<string,()=>void>();
const queue:Array<()=>void>=[];
let running=0;

function pump(){
  while(running<CONCURRENCY&&queue.length){running++;queue.shift()!();}
}

function decode(base64:string){
  const text=atob(base64),bytes=new Uint8Array(text.length);
  for(let index=0;index<text.length;index++)bytes[index]=text.charCodeAt(index);
  return bytes;
}

/** Forget a workspace's thumbnails whenever its files change on disk. */
function watch(workspace:string){
  if(watched.has(workspace))return;
  const clear=()=>{for(const key of cache.keys())if(key.startsWith(`${workspace}\n`))cache.delete(key);};
  watched.set(workspace,watchProjectFiles(workspace,clear));
}

function errorText(value:unknown){
  if(value instanceof Error)return value.message;
  if(value&&typeof value==='object'&&'message' in value)return String((value as {message:unknown}).message);
  return String(value);
}

/** Queue one backend render; concurrent rows share one request per file. */
export function loadStlThumbnail(workspace:string,path:string):Promise<Result>{
  const key=`${workspace}\n${path}`;
  const hit=cache.get(key);
  if(hit){cache.delete(key);cache.set(key,hit);return hit;}
  watch(workspace);
  const request=new Promise<Result>(resolve=>{
    queue.push(()=>{
      let settled=false;
      const done=(result:Result)=>{
        if(settled)return;
        settled=true;
        clearTimeout(timer);
        running--;
        pump();
        resolve(result);
      };
      const timer=setTimeout(()=>{cache.delete(key);done({error:'Thumbnail timed out'});},5000);
      invoke<{size:number;pixels:string}>('project_mesh_thumbnail',{workspace,path,size:THUMB_PIXELS})
        .then(result=>done({size:result.size,pixels:decode(result.pixels)}))
        .catch(error=>{cache.delete(key);done({error:errorText(error)});});
    });
    pump();
  });
  cache.set(key,request);
  while(cache.size>CACHE_LIMIT)cache.delete(cache.keys().next().value!);
  return request;
}

/** Base tint comes from CSS (`--muted`, mid grey in both themes). */
function inheritedColor(element:Element):[number,number,number]{
  const match=/rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(getComputedStyle(element).color);
  return match?[Number(match[1]),Number(match[2]),Number(match[3])]:[200,200,200];
}

/** Shaded quick-render of a project STL, showing `loading` while fetching and `fallback` on failure. */
export function StlThumbnail({workspace,path,fallback,loading,onError}:{workspace:string;path:string;fallback:ReactNode;loading?:ReactNode;onError?:(message:string)=>void}){
  const canvas=useRef<HTMLCanvasElement>(null);
  const [thumb,setThumb]=useState<Thumb|null>(null);
  const [failed,setFailed]=useState(false);
  useEffect(()=>{
    let active=true;setThumb(null);setFailed(false);
    void loadStlThumbnail(workspace,path).then(result=>{
      if(!active)return;
      if('error' in result){setFailed(true);onError?.(result.error);}
      else setThumb(result);
    });
    return()=>{active=false;};
  },[workspace,path]);
  useEffect(()=>{
    const node=canvas.current;if(!node||!thumb)return;
    const context=node.getContext('2d');if(!context)return;
    const [r,g,b]=inheritedColor(node);
    const image=context.createImageData(thumb.size,thumb.size);
    for(let index=0;index<thumb.size*thumb.size;index++){
      // Shadowed faces sit a little below the tint, lit faces well above it.
      const light=0.6+0.8*thumb.pixels[index*2]/255,alpha=thumb.pixels[index*2+1];
      image.data[index*4]=r*light;image.data[index*4+1]=g*light;image.data[index*4+2]=b*light;image.data[index*4+3]=alpha;
    }
    context.putImageData(image,0,0);
  },[thumb]);
  if(!thumb)return <>{failed?fallback:(loading??fallback)}</>;
  return <canvas ref={canvas} className="stl-thumbnail" width={thumb.size} height={thumb.size} aria-hidden="true"/>;
}
