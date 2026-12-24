import type {ReactNode,Ref} from 'react';
import {LENGTH_UNIT_LABEL,setLengthUnit,useLengthUnit,type LengthUnit} from './units';

export function StatusBar({children,barRef}:{children?:ReactNode;barRef?:Ref<HTMLElement>}){
  const unit=useLengthUnit();
  return <footer className="app-status-bar" aria-label="Status bar" ref={barRef}>
    <div className="footer-unit" role="group" aria-label="Length unit">
      {(Object.keys(LENGTH_UNIT_LABEL) as LengthUnit[]).map(option=><button key={option} type="button" title={LENGTH_UNIT_LABEL[option]} aria-label={LENGTH_UNIT_LABEL[option]} aria-pressed={option===unit} onClick={()=>setLengthUnit(option)}>{option}</button>)}
    </div>
    {children}
  </footer>;
}
