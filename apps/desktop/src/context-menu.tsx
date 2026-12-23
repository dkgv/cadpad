/**
 * Right-click menus for Explorer rows. The desktop shell shows the OS menu, like the
 * file tree; tests and the browser build show the same items in the page.
 */
import React,{useEffect,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {popupMenu} from './platform';
import {Menu} from '@tauri-apps/api/menu';

export type ContextMenuItem={label:string;onSelect:()=>void;disabled?:boolean}|'separator';
type OpenMenu={x:number;y:number;label:string;items:ContextMenuItem[]};

const nativeMenus=typeof window!=='undefined'&&'__TAURI_INTERNALS__' in window;
let shellMenu:Menu|null=null;
async function popupShellMenu(items:ContextMenuItem[]){
  void shellMenu?.close().catch(()=>{});
  const menu=shellMenu=await Menu.new({items:items.map((item,index)=>item==='separator'
    ?{item:'Separator' as const}
    :{id:`item-${index}`,text:item.label,enabled:!item.disabled,action:item.onSelect})});
  await popupMenu(menu);
}

function PageMenu({menu,onDismiss}:{menu:OpenMenu;onDismiss:()=>void}){
  const ref=useRef<HTMLDivElement>(null);
  useLayoutEffect(()=>{
    const node=ref.current;if(!node)return;
    const rect=node.getBoundingClientRect();
    node.style.left=`${Math.max(8,Math.min(menu.x,window.innerWidth-rect.width-8))}px`;
    node.style.top=`${Math.max(8,Math.min(menu.y,window.innerHeight-rect.height-8))}px`;
    node.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus();
  },[menu]);
  useEffect(()=>{
    const down=(event:PointerEvent)=>{if(!ref.current?.contains(event.target as Node))onDismiss();};
    const key=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();onDismiss();}};
    document.addEventListener('pointerdown',down,true);
    document.addEventListener('keydown',key);
    window.addEventListener('resize',onDismiss);
    return()=>{document.removeEventListener('pointerdown',down,true);document.removeEventListener('keydown',key);window.removeEventListener('resize',onDismiss);};
  },[onDismiss]);
  return <div ref={ref} className="explorer-menu" role="menu" aria-label={menu.label} style={{left:menu.x,top:menu.y}}
    onContextMenu={event=>{event.preventDefault();event.stopPropagation();}}>
    {menu.items.map((item,index)=>item==='separator'
      ?<div key={index} className="explorer-menu-separator" role="separator"/>
      :<button key={index} type="button" role="menuitem" disabled={item.disabled} onClick={()=>{onDismiss();item.onSelect();}}>{item.label}</button>)}
  </div>;
}

/** `open(event, label, items)` shows a menu at the pointer; render `node` once in the component. */
export function useContextMenu(){
  const [menu,setMenu]=useState<OpenMenu|null>(null);
  const dismiss=useRef(()=>setMenu(null)).current;
  const open=(event:React.MouseEvent,label:string,items:ContextMenuItem[])=>{
    event.preventDefault();
    event.stopPropagation();
    const trimmed=items.filter((item,index,all)=>item!=='separator'||(index>0&&index<all.length-1&&all[index-1]!=='separator'));
    if(!trimmed.length)return;
    const x=event.clientX,y=event.clientY;
    if(nativeMenus){
      void popupShellMenu(trimmed).catch(()=>setMenu({x,y,label,items:trimmed}));
      return;
    }
    setMenu({x,y,label,items:trimmed});
  };
  const node=menu?createPortal(<PageMenu menu={menu} onDismiss={dismiss}/>,document.body):null;
  return {open,node};
}
