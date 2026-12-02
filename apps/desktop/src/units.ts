import {useSyncExternalStore} from 'react';

/** Display preference only: models, tools and the agent always work in millimetres. */
export type LengthUnit='mm'|'in';

const KEY='cadpad.length-unit';
const MM_PER_INCH=25.4;
export const LENGTH_UNIT_LABEL:Record<LengthUnit,string>={mm:'Millimetres',in:'Inches'};

function stored():LengthUnit{
  try{return window.localStorage.getItem(KEY)==='in'?'in':'mm';}catch{return 'mm';}
}
let current:LengthUnit=typeof window==='undefined'?'mm':stored();
const listeners=new Set<()=>void>();
function notify(){for(const listener of listeners)listener();}
if(typeof window!=='undefined')window.addEventListener('storage',event=>{
  if(event.key!==KEY)return;
  const next=stored();if(next!==current){current=next;notify();}
});

export function lengthUnit(){return current;}
export function setLengthUnit(unit:LengthUnit){
  if(unit===current)return;
  current=unit;
  try{window.localStorage.setItem(KEY,unit);}catch{}
  notify();
}
function subscribe(listener:()=>void){listeners.add(listener);return()=>{listeners.delete(listener);};}
export function useLengthUnit(){return useSyncExternalStore(subscribe,lengthUnit,()=>'mm' as LengthUnit);}

const SUPERSCRIPT=['','','²','³'];
/** Convert a millimetre-based quantity (power 1 length, 2 area, 3 volume) into the display unit. */
export function fromMm(value:number,unit:LengthUnit,power:1|2|3=1){return unit==='in'?value/MM_PER_INCH**power:value;}
export function toMm(value:number,unit:LengthUnit,power:1|2|3=1){return unit==='in'?value*MM_PER_INCH**power:value;}
export function unitSymbol(unit:LengthUnit,power:1|2|3=1){return `${unit}${SUPERSCRIPT[power]}`;}
/** Inches need one more decimal than millimetres to keep the same resolution. */
export function formatNumber(value:number,unit:LengthUnit,digits=unit==='in'?4:3){
  return Number.isFinite(value)?value.toLocaleString(undefined,{maximumFractionDigits:digits}):'—';
}
/** `12.5 mm` or `0.4921 in` (or squared/cubed) from a millimetre-based value. */
export function formatLength(valueMm:number,unit:LengthUnit,power:1|2|3=1,digits?:number){
  return `${formatNumber(fromMm(valueMm,unit,power),unit,digits)} ${unitSymbol(unit,power)}`;
}
