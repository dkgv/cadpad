import {useEffect,useRef,useState,type ReactNode} from 'react';
import {Icon} from './ui';
import {cachedPreview,StlThumbnail} from './stl-thumbnail';

/** Mesh preview key shared by every model/part row (`entry`, `entry#builder`, or `entry#builder/part`). */
export function thumbnailPath(entry:string,builder:string,part?:string){
  if(part)return `${entry}#${builder}/${part}`;
  return entry.toLowerCase().endsWith('.stl')&&builder==='$file'?entry:`${entry}#${builder}`;
}

const thumbnailRows=new Map<Element,(visible:boolean)=>void>();
let thumbnailObserver:IntersectionObserver|undefined;

/** One shared observer so off-screen rows do not take a native render slot. */
export function PickerThumbnail({workspace,path,pixels,fallback=<Icon name="cube" size={14}/>}:{workspace:string;path:string;pixels?:number;fallback?:ReactNode}){
  const row=useRef<HTMLElement>(null);
  const [visible,setVisible]=useState(()=>typeof IntersectionObserver==='undefined'||!!cachedPreview(workspace,path,pixels));
  useEffect(()=>{
    const node=row.current;
    if(!node||typeof IntersectionObserver==='undefined')return;
    thumbnailObserver??=new IntersectionObserver(entries=>{
      for(const entry of entries)thumbnailRows.get(entry.target)?.(entry.isIntersecting);
    });
    thumbnailRows.set(node,setVisible);
    thumbnailObserver.observe(node);
    return ()=>{
      thumbnailRows.delete(node);
      thumbnailObserver?.unobserve(node);
      if(!thumbnailRows.size){thumbnailObserver?.disconnect();thumbnailObserver=undefined;}
    };
  },[]);
  const spinner=<span className="model-opening-spinner"/>;
  return <i ref={row} className="mention-thumb" aria-hidden="true">{visible
    ?<StlThumbnail workspace={workspace} path={path} pixels={pixels} fallback={fallback} loading={spinner}/>
    :spinner}</i>;
}

/** Thumbnail tile for a model or published part. Falls back to a cube when there is no workspace. */
export function modelThumbnail(entry:string,builder:string,workspace?:string,part?:string){
  if(!workspace)return <Icon name="cube" size={14}/>;
  const path=thumbnailPath(entry,builder,part);
  return <PickerThumbnail key={path} workspace={workspace} path={path}/>;
}
