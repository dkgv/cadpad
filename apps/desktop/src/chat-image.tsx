import React,{useEffect,useRef,useState} from 'react';
import {Icon} from './ui';

export function ChatImage({image}:{image:string}){
  const [expanded,setExpanded]=useState(false);
  const dialog=useRef<HTMLDialogElement>(null);
  const src=`data:image/png;base64,${image}`;

  useEffect(()=>{
    const node=dialog.current;
    if(!node)return;
    node.showModal();
    return ()=>{if(node.open)node.close();};
  },[expanded]);

  function closePreview(){
    dialog.current?.close();
    setExpanded(false);
  }

  return <>
    <button type="button" className="message-image-trigger" aria-label="Expand attached image" aria-haspopup="dialog" title="Expand image" onClick={()=>setExpanded(true)}>
      <img className="message-image" src={src} alt="Attached reference"/>
    </button>
    {expanded&&<dialog
      ref={dialog}
      className="message-image-preview"
      aria-label="Attached image preview"
      onKeyDown={event=>{if(event.key==='Escape')event.stopPropagation();}}
      onCancel={event=>{event.preventDefault();closePreview();}}
      onClick={event=>{if(event.target===event.currentTarget)closePreview();}}
    >
      <div className="message-image-preview-actions">
        <button type="button" className="icon-button" aria-label="Close image preview" onClick={closePreview}><Icon name="close" size={16}/></button>
      </div>
      <img src={src} alt="Attached reference"/>
    </dialog>}
  </>;
}
