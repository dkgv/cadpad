import type {ReactNode,Ref} from 'react';
import {LENGTH_UNIT_LABEL,setLengthUnit,useLengthUnit} from './units';

export function StatusBar({children,barRef}:{children?:ReactNode;barRef?:Ref<HTMLElement>}){
  const unit=useLengthUnit();
  const next=unit==='mm'?'in':'mm';
  return <footer className="app-status-bar" aria-label="Status bar" ref={barRef}>
    <button type="button" className="footer-unit" title={`Show lengths in ${LENGTH_UNIT_LABEL[next].toLowerCase()}`} onClick={()=>setLengthUnit(next)}>{LENGTH_UNIT_LABEL[unit]}</button>
    {children}
  </footer>;
}
