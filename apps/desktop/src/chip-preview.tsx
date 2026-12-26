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

/** Project-relative file path for an embedded chip: the model file, or every file the chip stands for. */
export function chipFilePath(chip:HTMLElement):string|undefined{
  if(chip.dataset.kind==='model'||chip.dataset.kind==='part'){
    const file=(chip.dataset.path??'').split('#')[0]?.trim();
    return file||undefined;
  }
  const entry=chip.dataset.entry?.trim();
  if(entry)return entry;
  return chip.title?.trim()||chip.dataset.path?.trim()||undefined;
}

/**
 * The quick thumbnail shown under a hovered model, part, face or file chip, as in the `@` picker.
 * A file path sits under the render (or alone, when the chip has no mesh). `show` places the
 * card below the chip (above it near the bottom of the window); scrolling or resizing hides it.
 */
export function useChipPreview(workspace?:string){
  const [preview,setPreview]=useState<{thumbnail?:string;caption?:string;left:number;top:number}|null>(null);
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
  function show(chip:Element,thumbnail?:string,caption?:string){
    const label=caption?.trim();
    if(!workspace||(!thumbnail&&!label)){setPreview(null);return;}
    const rect=chip.getBoundingClientRect();
    // Path stacks under the thumbnail, so the card is taller and no wider than the caption.
    const width=thumbnail?(label?220:96):260;
    const height=thumbnail?(label?148:96):28;
    const left=Math.max(4,Math.min(rect.left,window.innerWidth-width-4));
    const top=rect.bottom+height+8<=window.innerHeight?rect.bottom+4:Math.max(4,rect.top-height-4);
    setPreview(current=>current&&current.thumbnail===thumbnail&&current.caption===label&&current.left===left&&current.top===top?current:{thumbnail,caption:label,left,top});
  }
  const hide=()=>setPreview(null);
  const node=preview&&workspace?createPortal(<div className={`req-chip-preview${preview.caption?' has-path':''}${preview.thumbnail?' has-shot':''}`} aria-hidden="true" style={{left:preview.left,top:preview.top}}>
    {preview.thumbnail&&<span className="req-chip-preview-shot"><StlThumbnail key={preview.thumbnail} workspace={workspace} path={preview.thumbnail} fallback={<Icon name="cube" size={28}/>} loading={<span className="model-opening-spinner"/>}/></span>}
    {preview.caption&&<span className="req-chip-preview-path">{preview.caption}</span>}
  </div>,document.body):null;
  return {show,hide,node,open:!!preview};
}

/** Hover handlers for a chip rendered by React, previewing `target` in the surrounding requirements' project. */
export function useChipHover(){
  const workspace=useContext(ChipPreviewWorkspace);
  const preview=useChipPreview(workspace);
  const hover=(target:{entry:string;builder:string;part?:string}|string|undefined)=>workspace&&target?{
    onMouseEnter:(event:React.MouseEvent)=>typeof target==='string'
      ?preview.show(event.currentTarget,undefined,target)
      :preview.show(event.currentTarget,chipThumbnailPath(target),target.entry),
    onMouseLeave:preview.hide,
  }:{};
  return {hover,node:preview.node};
}
