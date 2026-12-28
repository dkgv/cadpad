import React from 'react';
import type {SelectionMode} from '@cadpad/viewer';
import {MAC} from './shortcuts';

const KINDS:{mode:SelectionMode;label:string}[]=[{mode:'face',label:'Faces'},{mode:'edge',label:'Edges'},{mode:'part',label:'Objects'}];

/** What a click in the canvas picks. */
export function SelectionKind({mode,onChange}:{mode:SelectionMode;onChange:(mode:SelectionMode)=>void}){
  function keys(event:React.KeyboardEvent<HTMLDivElement>){
    const move=event.key==='ArrowRight'||event.key==='ArrowDown'?1:event.key==='ArrowLeft'||event.key==='ArrowUp'?-1:0;if(!move)return;
    event.preventDefault();
    const next=(KINDS.findIndex(kind=>kind.mode===mode)+move+KINDS.length)%KINDS.length;
    onChange(KINDS[next].mode);
    event.currentTarget.querySelectorAll('button')[next].focus();
  }
  return <div className="selection-kind" role="radiogroup" aria-label="Selection kind" onKeyDown={keys}>
    {KINDS.map(kind=><button key={kind.mode} type="button" role="radio" aria-checked={mode===kind.mode} tabIndex={mode===kind.mode?0:-1} title={`Pick ${kind.label.toLowerCase()}. Click picks one item. Shift-drag selects by rectangle. ${MAC?'⌘/Ctrl':'Ctrl'}-click adds or removes.`} onClick={()=>onChange(kind.mode)}>{kind.label}</button>)}
  </div>;
}
