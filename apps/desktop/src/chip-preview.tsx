import React,{createContext,useContext,useEffect,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import {StlThumbnail} from './stl-thumbnail';
import {thumbnailPath} from './model-thumbnail';

/** The project whose thumbnails chips in requirement text preview on hover; none means no preview. */
export const ChipPreviewWorkspace=createContext<string|undefined>(undefined);

/** The thumbnail key of a model, a part of it, or (for a face) the part the face lies on. */
export function chipThumbnailPath(target:{entry:string;builder:string;part?:string}){
  // A model file has no published parts: its thumbnail is the file.
  return thumbnailPath(target.entry,target.builder,target.builder==='$file'?undefined:target.part);
}

/**
 * The quick thumbnail shown under a hovered model, part or face chip, as in the `@` picker.
 * `show` places it below the chip (above it near the bottom of the window); scrolling or
 * resizing hides it.
 */
export function useChipPreview(workspace?:string){
  const [preview,setPreview]=useState<{path:string;left:number;top:number}|null>(null);
  useEffect(()=>{
    if(!preview)return;
    const dismiss=()=>setPreview(null);
    window.addEventListener('scroll',dismiss,true);
    window.addEventListener('resize',dismiss);
    return ()=>{
      window.removeEventListener('scroll',dismiss,true);
      window.removeEventListener('resize',dismiss);
    };
  },[preview]);
  function show(chip:Element,path:string){
    if(!workspace){setPreview(null);return;}
    const rect=chip.getBoundingClientRect();
    const left=Math.max(4,Math.min(rect.left,window.innerWidth-100));
    const top=rect.bottom+100<=window.innerHeight?rect.bottom+4:Math.max(4,rect.top-100);
    setPreview(current=>current?.path===path&&current.left===left&&current.top===top?current:{path,left,top});
  }
  const hide=()=>setPreview(null);
  const node=preview&&workspace?createPortal(<div className="req-chip-preview" aria-hidden="true" style={{left:preview.left,top:preview.top}}>
    <StlThumbnail key={preview.path} workspace={workspace} path={preview.path} fallback={<Icon name="cube" size={28}/>} loading={<span className="model-opening-spinner"/>}/>
  </div>,document.body):null;
  return {show,hide,node,open:!!preview};
}

/** Hover handlers for a chip rendered by React, previewing `target` in the surrounding requirements' project. */
export function useChipHover(){
  const workspace=useContext(ChipPreviewWorkspace);
  const preview=useChipPreview(workspace);
  const hover=(target:{entry:string;builder:string;part?:string}|undefined)=>workspace&&target?{
    onMouseEnter:(event:React.MouseEvent)=>preview.show(event.currentTarget,chipThumbnailPath(target)),
    onMouseLeave:preview.hide,
  }:{};
  return {hover,node:preview.node};
}
