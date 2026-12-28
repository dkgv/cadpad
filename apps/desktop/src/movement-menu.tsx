import React,{useEffect,useId,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import type {MotionList} from './motion-links';
import {Icon} from './ui';

/** The toolbar's list of movements to play. Saved ones can be removed right in their row. */
export function MovementMenu({motions,active,onPlay,onRemove}:{motions:MotionList['motions'];active:boolean;onPlay:(id:string)=>void;onRemove:(id:string)=>void}){
  const [open,setOpen]=useState(false),id=useId();
  const trigger=useRef<HTMLButtonElement>(null),menu=useRef<HTMLDivElement>(null);
  const saved=motions.filter(motion=>motion.source==='saved'),joints=motions.filter(motion=>motion.source==='joint');
  function close(){setOpen(false);trigger.current?.focus();}
  useLayoutEffect(()=>{
    const node=menu.current;if(!open||!node)return;
    const from=trigger.current!.getBoundingClientRect(),size=node.getBoundingClientRect();
    node.style.left=`${Math.max(8,Math.min(from.left,window.innerWidth-size.width-8))}px`;
    node.style.top=`${from.bottom+4}px`;
    node.style.maxHeight=`${Math.max(80,window.innerHeight-from.bottom-12)}px`;
    // Also after a row was removed, which takes the focus with it.
    if(!node.contains(document.activeElement))node.querySelector<HTMLButtonElement>('[role=menuitem]')?.focus();
  },[open,motions]);
  useEffect(()=>{
    if(!open)return;
    const outside=(event:PointerEvent)=>{if(!menu.current?.contains(event.target as Node)&&!trigger.current?.contains(event.target as Node))setOpen(false);};
    // Escape closes the menu, not the movement that is playing.
    const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();event.stopPropagation();close();}};
    const dismiss=()=>setOpen(false);
    document.addEventListener('pointerdown',outside,true);document.addEventListener('keydown',escape,true);window.addEventListener('resize',dismiss);
    return()=>{document.removeEventListener('pointerdown',outside,true);document.removeEventListener('keydown',escape,true);window.removeEventListener('resize',dismiss);};
  },[open]);
  function keys(event:React.KeyboardEvent){
    const move=event.key==='ArrowDown'?1:event.key==='ArrowUp'?-1:0;if(!move)return;
    event.preventDefault();
    const items=[...menu.current!.querySelectorAll<HTMLButtonElement>('[role=menuitem]')];
    const index=items.findIndex(item=>item.parentElement!.contains(document.activeElement));
    items[(index+move+items.length)%items.length]?.focus();
  }
  const row=(motion:MotionList['motions'][number])=><div key={motion.id} className="movement-row" role="none" onPointerEnter={event=>event.currentTarget.querySelector<HTMLButtonElement>('[role=menuitem]')?.focus()}>
    <button type="button" role="menuitem" title={motion.title} onClick={()=>{close();onPlay(motion.id);}}><span>{motion.title}</span></button>
    {motion.source==='saved'&&<button type="button" className="movement-remove" aria-label={`Remove ${motion.title} from the list`} title="Remove from list. Links in chats still play it." onClick={()=>onRemove(motion.id)}><Icon name="trash" size={13}/></button>}
  </div>;
  return <>
    <button ref={trigger} type="button" className={`native-picker movement-picker${active?' active':''}`} title="Play how parts move" aria-haspopup="menu" aria-expanded={open} aria-controls={open?id:undefined} onClick={()=>setOpen(!open)}><Icon name="play" size={16}/>Movements<Icon name="chevron" size={10}/></button>
    {open&&createPortal(<div ref={menu} id={id} className="explorer-menu movement-menu" role="menu" aria-label="Movements" onKeyDown={keys}>
      {saved.map(row)}
      {!!saved.length&&!!joints.length&&<div className="explorer-menu-separator" role="separator"/>}
      {joints.map(row)}
    </div>,document.body)}
  </>;
}
