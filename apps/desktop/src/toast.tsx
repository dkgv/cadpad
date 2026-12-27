import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';

/** Status in the window corner. Dismissible notices expire unless hovered or focused. */
export function Toast({message,action,onDismiss}:{message:string;action?:{label:string;onClick:()=>void};onDismiss?:()=>void}){
  const [paused,setPaused]=useState(false);
  const dismiss=useRef(onDismiss);
  dismiss.current=onDismiss;
  const dismissible=!!onDismiss;
  useEffect(()=>{
    if(paused||!dismissible)return;
    const timer=setTimeout(()=>dismiss.current?.(),Math.min(10_000,4_000+message.length*40));
    return()=>clearTimeout(timer);
  },[message,paused,dismissible]);
  return createPortal(<div className={`app-toast${dismissible?'':' is-busy'}`} role="status" aria-live="polite" onMouseEnter={()=>setPaused(true)} onMouseLeave={()=>setPaused(false)} onFocus={()=>setPaused(true)} onBlur={()=>setPaused(false)}>
    {!dismissible&&<span className="status-signal-dot" aria-hidden="true"/>}
    <p className="notice">{message}</p>
    {action&&<button type="button" className="toast-action" onClick={action.onClick}>{action.label}</button>}
    {onDismiss&&<button type="button" className="icon-button" aria-label="Dismiss notification" onClick={onDismiss}><Icon name="close" size={12}/></button>}
  </div>,document.body);
}
