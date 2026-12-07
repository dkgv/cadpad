import {useSyncExternalStore} from 'react';

const KEY='cadpad.show-grid';

function stored():boolean{
  try{return window.localStorage.getItem(KEY)!=='0';}catch{return true;}
}
let current:boolean=typeof window==='undefined'?true:stored();
const listeners=new Set<()=>void>();
function notify(){for(const listener of listeners)listener();}
if(typeof window!=='undefined')window.addEventListener('storage',event=>{
  if(event.key!==KEY)return;
  const next=stored();if(next!==current){current=next;notify();}
});

export function gridVisible(){return current;}
export function setGridVisible(visible:boolean){
  if(visible===current)return;
  current=visible;
  try{window.localStorage.setItem(KEY,visible?'1':'0');}catch{}
  notify();
}
export function toggleGridVisible(){setGridVisible(!current);}
function subscribe(listener:()=>void){listeners.add(listener);return()=>{listeners.delete(listener);};}
export function useGridVisible(){return useSyncExternalStore(subscribe,gridVisible,()=>true);}
