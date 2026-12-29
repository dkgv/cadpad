import {useEffect,useLayoutEffect,useRef,useState,type ReactNode} from 'react';
import {Channel} from '@tauri-apps/api/core';
import {connectNativeStream} from './native-stream';
import {watchProjectFiles} from './project-files';

/** Rendered edge in device pixels; CSS shows it at half size for sharp HiDPI rows. */
const THUMB_PIXELS=80;
const PREVIEW_PIXELS=256;
const MAX_BUILDS=4;
const MAX_REQUESTS=16;

type Thumb={size:number;pixels:Uint8Array};
type Result=Thumb|{error:string};

type OnPartial=(thumb:Thumb)=>void;

const cache=new Map<string,{promise:Promise<Result>;subscribe:(signal?:AbortSignal,onPartial?:OnPartial)=>void;promote:()=>void}>();
// Keep decoded pixels while the workspace watcher can invalidate them. This
// avoids re-reading and hashing the entire project when a picker reopens.
const decoded=new Map<string,Thumb>();
const queue=new Map<()=>void,string>();
const builds=new Map<string,number>();
let running=0;

let pumpScheduled=false;
function schedulePump(){
  if(pumpScheduled)return;
  pumpScheduled=true;
  // React can remove many rows in one commit. Let every cleanup withdraw its
  // request before assigning the newly available native slots.
  queueMicrotask(()=>{pumpScheduled=false;pump();});
}

function pump(){
  // Native siblings share one build and can finish out of order. Subscribe
  // together so a slow part cannot hide already completed siblings.
  for(const [next,group] of queue){
    if(running>=MAX_REQUESTS)break;
    const count=builds.get(group)??0;
    if(!count&&builds.size>=MAX_BUILDS)continue;
    queue.delete(next);
    builds.set(group,count+1);
    running++;
    next();
  }
}

function decode(base64:string){
  const text=atob(base64),bytes=new Uint8Array(text.length);
  for(let index=0;index<text.length;index++)bytes[index]=text.charCodeAt(index);
  return bytes;
}

function invalidate(workspace:string){
  const prefix=`${workspace}\n`;
  for(const key of cache.keys())if(key.startsWith(prefix))cache.delete(key);
  for(const key of decoded.keys())if(key.startsWith(prefix))decoded.delete(key);
}

const refreshes=new Map<string,{callbacks:Set<()=>void>;stop:()=>void;revision?:string;idle?:ReturnType<typeof setTimeout>}>();

export function updateThumbnailRevision(workspace:string,revision:string){
  const group=refreshes.get(workspace);
  if(!group||group.revision===revision)return;
  group.revision=revision;
  invalidate(workspace);
  for(const callback of group.callbacks)callback();
}

function watchThumbnails(workspace:string,refresh:()=>void){
  let group=refreshes.get(workspace);
  if(!group){
    const callbacks=new Set<()=>void>();
    const stop=watchProjectFiles(workspace,()=>{
      invalidate(workspace);
      for(const callback of callbacks)callback();
    },()=>invalidate(workspace));
    group={callbacks,stop};
    refreshes.set(workspace,group);
  }
  clearTimeout(group.idle);
  group.callbacks.add(refresh);
  return ()=>{
    group.callbacks.delete(refresh);
    if(!group.callbacks.size)group.idle=setTimeout(()=>{
      group.stop();refreshes.delete(workspace);invalidate(workspace);
    },60_000);
  };
}

function errorText(value:unknown){
  if(value instanceof Error)return value.message;
  if(value&&typeof value==='object'&&'message' in value)return String((value as {message:unknown}).message);
  return String(value);
}

export function cachedPreview(workspace:string,path:string,pixels=THUMB_PIXELS):Thumb|null{
  const exact=decoded.get(`${workspace}\n${pixels}\n${path}`);
  if(exact)return exact;
  if(pixels!==THUMB_PIXELS)return decoded.get(`${workspace}\n${THUMB_PIXELS}\n${path}`)??null;
  return decoded.get(`${workspace}\n${PREVIEW_PIXELS}\n${path}`)??null;
}

/** Queue one backend render; concurrent rows share one request per file and size.
 *  `onPartial` receives previews of the parts finished while a model builds. */
export function loadStlThumbnail(workspace:string,path:string,signal?:AbortSignal,pixels=THUMB_PIXELS,priority=false,onPartial?:OnPartial):Promise<Result>{
  const key=`${workspace}\n${pixels}\n${path}`;
  const cached=decoded.get(key);
  if(cached){
    decoded.delete(key);decoded.set(key,cached);
    return Promise.resolve(cached);
  }
  // A large preview also serves its row. Keep the stream alive if focus moves
  // away while the row is still visible.
  if(pixels===THUMB_PIXELS){
    const largeKey=`${workspace}\n${PREVIEW_PIXELS}\n${path}`;
    if(decoded.has(largeKey)||cache.has(largeKey)){
      return loadStlThumbnail(workspace,path,signal,PREVIEW_PIXELS,priority,onPartial);
    }
  }
  const dismissed={error:'Preview dismissed'};
  if(signal?.aborted)return Promise.resolve(dismissed);
  const hit=cache.get(key);
  if(hit){hit.subscribe(signal,onPartial);if(priority)hit.promote();return hit.promise;}

  // Promote the row and display it while the large preview reuses its meshes.
  if(pixels===PREVIEW_PIXELS&&path.includes('#$native')){
    const row=cache.get(`${workspace}\n${THUMB_PIXELS}\n${path}`);
    if(row){
      row.subscribe(signal,onPartial);
      if(priority)row.promote();
      return row.promise.then(result=>{
        if(signal?.aborted||'error' in result)return result;
        onPartial?.(result);
        return loadStlThumbnail(workspace,path,signal,pixels,priority,onPartial);
      });
    }
  }

  let resolve!:(result:Result)=>void;
  const promise=new Promise<Result>(done=>{resolve=done;});
  let disconnect:(()=>void)|undefined;
  const consumers=new Set<AbortSignal|undefined>();
  const listeners:{signal?:AbortSignal;notify:OnPartial}[]=[];
  let partial:Thumb|undefined;
  let settled=false,started=false,counted=false;
  const group=workspace+'\n'+path.replace(/#\$native\/.*$/,'#$native');
  const runQueued=()=>start(true);
  function finish(result:Result){
    if(settled)return;
    settled=true;
    queue.delete(runQueued);
    if(counted){
      running--;
      const remaining=builds.get(group)!-1;
      if(remaining)builds.set(group,remaining);
      else builds.delete(group);
    }
    disconnect?.();
    for(const consumer of consumers)consumer?.removeEventListener('abort',release);
    if(cache.get(key)?.promise===promise){
      cache.delete(key);
      if(refreshes.has(workspace)&&!("error" in result)){
        decoded.set(key,result);
        if(decoded.size>200)decoded.delete(decoded.keys().next().value!);
      }
    }
    resolve(result);schedulePump();
  }
  function release(){
    if([...consumers].every(consumer=>consumer?.aborted))finish(dismissed);
  }
  function subscribe(consumer?:AbortSignal,notify?:OnPartial){
    consumers.add(consumer);
    consumer?.addEventListener('abort',release,{once:true});
    if(notify){
      listeners.push({signal:consumer,notify});
      if(partial&&!consumer?.aborted)notify(partial);
    }
  }
  function progress(thumb:Thumb){
    if(settled)return;
    partial=thumb;
    for(const listener of listeners)if(!listener.signal?.aborted)listener.notify(thumb);
  }
  function start(takeSlot:boolean){
    if(settled||started)return;
    started=true;counted=takeSlot;
    const channel=new Channel<{size:number;pixels:string;partial?:boolean}|{error:string}>();
    channel.onmessage=reply=>{
      try{
        if('error' in reply){finish(reply);return;}
        const thumb={size:reply.size,pixels:decode(reply.pixels)};
        if(reply.partial)progress(thumb);else finish(thumb);
      }catch(error){finish({error:errorText(error)});}
    };
    disconnect=connectNativeStream('connect_mesh_thumbnail',channel,error=>finish({error:errorText(error)}),
      {workspace,path,size:pixels});
  }
  function promote(){
    if(settled||started)return;
    if(queue.delete(runQueued))start(false);
  }
  cache.set(key,{promise,subscribe,promote});
  subscribe(signal,onPartial);
  if(priority)start(false);
  else{queue.set(runQueued,group);schedulePump();}
  return promise;
}

/** Base tint comes from CSS (`--muted`, mid grey in both themes). */
function inheritedColor(element:Element):[number,number,number]{
  const match=/rgba?\((\d+),\s*(\d+),\s*(\d+)/.exec(getComputedStyle(element).color);
  return match?[Number(match[1]),Number(match[2]),Number(match[3])]:[200,200,200];
}

/** Shaded quick-render of a project STL, showing `loading` while fetching and `fallback` on failure. */
type ThumbnailProps={workspace:string;path:string;fallback:ReactNode;loading?:ReactNode;onError?:(message:string)=>void;pixels?:number;priority?:boolean};

export function StlThumbnail(props:ThumbnailProps){
  return <ThumbnailImage key={`${props.workspace}\n${props.path}\n${props.pixels}`} {...props}/>;
}

function ThumbnailImage({workspace,path,fallback,loading,onError,pixels=THUMB_PIXELS,priority=false}:ThumbnailProps){
  const canvas=useRef<HTMLCanvasElement>(null);
  const [thumb,setThumb]=useState<Thumb|null>(()=>cachedPreview(workspace,path,pixels));
  const [failed,setFailed]=useState(false);
  useEffect(()=>{
    let pending:AbortController|undefined;
    const initial=cachedPreview(workspace,path,pixels);
    // A whole preview already on screen is not replaced by a partial one.
    let whole=!!initial;
    setThumb(initial);setFailed(false);
    function refresh(){
      pending?.abort();
      const controller=new AbortController();
      pending=controller;
      void loadStlThumbnail(workspace,path,controller.signal,pixels,priority,partial=>{
        if(whole||controller.signal.aborted)return;
        setFailed(false);setThumb(partial);
      }).then(result=>{
        if(controller.signal.aborted)return;
        whole=!('error' in result);
        if('error' in result){setThumb(null);setFailed(true);onError?.(result.error);}
        else {setFailed(false);setThumb(result);}
      });
    }
    const stop=watchThumbnails(workspace,refresh);
    refresh();
    return ()=>{pending?.abort();stop();};
  },[workspace,path,pixels,priority]);
  useLayoutEffect(()=>{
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
