import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import type {AttachedImage} from './reference-image';

const PREVIEW_WIDTH=240,PREVIEW_HEIGHT=180;

/** An attached image as a chip, like an embedded model part: hover previews it, click opens it full size. */
function ImageChip({src,name,onRemove}:{src:string;name:string;onRemove?:()=>void}){
  const [expanded,setExpanded]=useState(false);
  const [hover,setHover]=useState<{left:number;top?:number;bottom?:number}|null>(null);
  const dialog=useRef<HTMLDialogElement>(null);

  useEffect(()=>{
    const node=dialog.current;
    if(!node)return;
    node.showModal();
    return ()=>{if(node.open)node.close();};
  },[expanded]);
  useEffect(()=>{
    if(!hover)return;
    const dismiss=()=>setHover(null);
    window.addEventListener('scroll',dismiss,true);
    window.addEventListener('resize',dismiss);
    return ()=>{
      window.removeEventListener('scroll',dismiss,true);
      window.removeEventListener('resize',dismiss);
    };
  },[hover]);

  function showPreview(chip:Element){
    const rect=chip.getBoundingClientRect();
    const left=Math.max(4,Math.min(rect.left,window.innerWidth-PREVIEW_WIDTH-4));
    // Anchored to the chip's near edge, so a short image still sits right beside it.
    setHover(rect.bottom+PREVIEW_HEIGHT+8<=window.innerHeight?{left,top:rect.bottom+4}:{left,bottom:window.innerHeight-rect.top+4});
  }
  function closePreview(){
    dialog.current?.close();
    setExpanded(false);
  }

  return <li className="reference-chip image-chip" onMouseEnter={event=>showPreview(event.currentTarget)} onMouseLeave={()=>setHover(null)}>
    <button type="button" className="image-chip-open" aria-label={`Expand attached image ${name}`} aria-haspopup="dialog" onClick={()=>{setHover(null);setExpanded(true);}}>
      <img src={src} alt=""/><span className="reference-part">{name}</span>
    </button>
    {onRemove&&<button type="button" className="reference-remove" aria-label={`Remove attached image ${name}`} onClick={onRemove}><Icon name="close" size={11}/></button>}
    {hover&&createPortal(<div className="req-chip-preview image-chip-preview" aria-hidden="true" style={hover}><img src={src} alt=""/></div>,document.body)}
    {expanded&&<dialog
      ref={dialog}
      className="message-image-preview"
      aria-label="Attached image preview"
      onKeyDown={event=>{if(event.key==='Escape')event.stopPropagation();}}
      onMouseEnter={()=>setHover(null)}
      onCancel={event=>{event.preventDefault();closePreview();}}
      onClick={event=>{if(event.target===event.currentTarget)closePreview();}}
    >
      <div className="message-image-preview-actions">
        <button type="button" className="icon-button" aria-label="Close image preview" onClick={closePreview}><Icon name="close" size={16}/></button>
      </div>
      <img src={src} alt={name}/>
    </dialog>}
  </li>;
}

/** Images sent with a chat message. History stores no file names, so they are numbered. */
export function MessageImages({message}:{message:{image?:string;images?:string[]}}){
  const images=message.images?.length?message.images:message.image?[message.image]:[];
  if(!images.length)return null;
  return <ul className="message-images" aria-label="Attached images">{images.map((image,index)=><ImageChip key={index} src={`data:image/png;base64,${image}`} name={images.length>1?`Image ${index+1}`:'Image'}/>)}</ul>;
}

/** Images waiting in the composer. */
export function ComposerImages({images,onRemove}:{images:AttachedImage[];onRemove:(image:AttachedImage)=>void}){
  return <ul className="composer-references composer-images" aria-label="Images sent with your message">{images.map(image=><ImageChip key={image.name} src={image.preview} name={image.name} onRemove={()=>onRemove(image)}/>)}</ul>;
}
