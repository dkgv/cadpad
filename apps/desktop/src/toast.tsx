import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';

/** A transient confirmation in the window corner. Dismisses itself after a time that grows with the text; hovering or focusing it pauses that. */
export function Toast({message,onDismiss}:{message:string;onDismiss:()=>void}){
  const [paused,setPaused]=useState(false);
  const dismiss=useRef(onDismiss);
  dismiss.current=onDismiss;
  useEffect(()=>{
    if(paused)return;
    const timer=setTimeout(()=>dismiss.current(),Math.min(10_000,4_000+message.length*40));
    return()=>clearTimeout(timer);
  },[message,paused]);
  return createPortal(<div className="app-toast" role="status" aria-live="polite" onMouseEnter={()=>setPaused(true)} onMouseLeave={()=>setPaused(false)} onFocus={()=>setPaused(true)} onBlur={()=>setPaused(false)}>
    <p className="notice">{message}</p>
    <button type="button" className="icon-button" aria-label="Dismiss notification" onClick={onDismiss}><Icon name="close" size={12}/></button>
  </div>,document.body);
}
