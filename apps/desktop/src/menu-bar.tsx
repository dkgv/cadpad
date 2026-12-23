/**
 * The menu in Cadpad's header on Windows and Linux, so the menu and toolbar share one row.
 * macOS has the system menu bar. The desktop shell owns the items and their state; this
 * reads them each time a menu opens and tells the shell what was chosen.
 */
import React,{useEffect,useRef,useState} from 'react';
import {invoke} from '@tauri-apps/api/core';
import {WINDOWS,ariaShortcut,formatShortcut,useShortcuts} from './shortcuts';

export type MenuEntry={id:string;text:string;enabled:boolean;checked?:boolean;items?:MenuEntry[]};
/** Shown until the shell answers, in the shell's order. */
const TITLES=['&File','&Edit','&View','&Model','&Window','&Help'];

/** The web view runs these itself, so they are not in the shortcut settings. */
const EDITING:Record<string,string>={
  'edit:Redo':WINDOWS?'CmdOrCtrl+Y':'CmdOrCtrl+Shift+Z','edit:Cut':'CmdOrCtrl+X','edit:Copy':'CmdOrCtrl+C','edit:Paste':'CmdOrCtrl+V','edit:SelectAll':'CmdOrCtrl+A',
};

/** Splits `Save &As…` into its label and access key. A project's name is not a label. */
export function parseLabel(entry:Pick<MenuEntry,'id'|'text'>){
  const text=entry.text.split('\t')[0];
  const at=entry.id.startsWith('workspace:')?-1:text.search(/&[^\s&]/);
  if(at<0)return {before:text,key:'',after:''};
  return {before:text.slice(0,at),key:text[at+1],after:text.slice(at+2)};
}
function Label({entry,keys}:{entry:Pick<MenuEntry,'id'|'text'>;keys:boolean}){
  const {before,key,after}=parseLabel(entry);
  return <span>{before}{keys&&key?<u>{key}</u>:key}{after}</span>;
}
const accessKey=(entry:Pick<MenuEntry,'id'|'text'>)=>parseLabel(entry).key.toLowerCase();

function itemsOf(menu:Element|null){return menu?[...menu.querySelectorAll<HTMLButtonElement>(':scope>button,:scope>.menu-nested>button')]:[];}

function MenuList({label,items,keys,nested,onChoose,onLeave}:{label:string;items:MenuEntry[];keys:boolean;nested?:boolean;onChoose:(id:string)=>void;onLeave:(way:'close'|'previous'|'next')=>void}){
  const ref=useRef<HTMLDivElement>(null);
  const assigned=useShortcuts();
  const [open,setOpen]=useState<number|null>(null);
  const focusItem=(index:number)=>{const all=itemsOf(ref.current);all[(index+all.length)%all.length]?.focus();};
  useEffect(()=>{focusItem(0);},[]);
  const press=(event:React.KeyboardEvent)=>{
    if(event.ctrlKey||event.metaKey)return;
    const all=itemsOf(ref.current),at=all.indexOf(event.target as HTMLButtonElement);
    const parent=(event.target as Element).getAttribute('aria-haspopup')==='menu';
    let handled=true;
    if(event.key==='ArrowDown')focusItem(at+1);
    else if(event.key==='ArrowUp')focusItem(at<0?-1:at-1);
    else if(event.key==='Home')focusItem(0);
    else if(event.key==='End')focusItem(-1);
    else if(event.key==='ArrowRight'){if(parent)all[at].click();else onLeave('next');}
    else if(event.key==='ArrowLeft')onLeave(nested?'close':'previous');
    else if(event.key==='Escape')onLeave('close');
    else if(event.key.length===1&&event.key!==' '){
      const entries=items.filter(item=>item.text),key=event.key.toLowerCase();
      const exact=entries.findIndex(item=>accessKey(item)===key);
      if(exact>=0){all[exact].focus();all[exact].click();}
      else{
        const next=entries.map((_,step)=>(at+1+step)%entries.length).find(index=>{const {before,key:letter}=parseLabel(entries[index]);return (before+letter).toLowerCase().startsWith(key);});
        if(next!==undefined)focusItem(next);
      }
    }else handled=false;
    if(handled){event.preventDefault();event.stopPropagation();}
  };
  return <div ref={ref} className="menu-list" role="menu" aria-label={label} onKeyDown={press}>
    {items.map((item,index)=>{
      if(!item.text)return <div key={index} className="explorer-menu-separator" role="separator"/>;
      const button=(extra:React.ButtonHTMLAttributes<HTMLButtonElement>,end:React.ReactNode)=><button type="button" tabIndex={-1} aria-disabled={!item.enabled||undefined}
        onPointerMove={event=>event.currentTarget.focus({preventScroll:true})} {...extra}><i aria-hidden="true">{item.checked?'✓':''}</i><Label entry={item} keys={keys}/>{end}</button>;
      if(item.items){
        const {before,key,after}=parseLabel(item);
        return <div key={index} className="menu-nested" onPointerEnter={()=>setOpen(index)} onPointerLeave={()=>setOpen(null)}>
          {button({role:'menuitem','aria-haspopup':'menu','aria-expanded':open===index,onClick:()=>setOpen(index)},<kbd aria-hidden="true">›</kbd>)}
          {open===index&&<MenuList label={before+key+after} items={item.items} keys={keys} nested onChoose={onChoose}
            onLeave={way=>{if(way==='close'){setOpen(null);itemsOf(ref.current)[items.slice(0,index).filter(other=>other.text).length]?.focus();}else onLeave(way);}}/>}
        </div>;
      }
      const shortcut=assigned[item.id]??EDITING[item.id];
      return <React.Fragment key={index}>{button({role:item.checked===undefined?'menuitem':'menuitemcheckbox','aria-checked':item.checked,'aria-keyshortcuts':shortcut?ariaShortcut(shortcut):undefined,
        onClick:()=>{if(item.enabled)onChoose(item.id);}},shortcut&&<kbd>{formatShortcut(shortcut)}</kbd>)}</React.Fragment>;
    })}
  </div>;
}

export function MenuBar({onError}:{onError:(error:unknown)=>void}){
  const [menus,setMenus]=useState<MenuEntry[]>(()=>TITLES.map(text=>({id:'',text,enabled:true,items:[]})));
  const [open,setOpen]=useState<number|null>(null);
  /** Alt was used, so access keys are underlined. */
  const [keys,setKeys]=useState(false);
  const bar=useRef<HTMLDivElement>(null);
  /** Where typing goes on afterwards, so Copy and Undo act on the field in use. Null while the menu is not in use. */
  const before=useRef<{element:HTMLElement|null}|null>(null);
  const attempt=useRef(0);
  const title=(index:number)=>bar.current?.querySelectorAll<HTMLButtonElement>(':scope>div>button')[index];

  async function show(index:number,focusOnly=false){
    if(!before.current){
      before.current={element:document.activeElement instanceof HTMLElement&&document.activeElement!==document.body?document.activeElement:null};
      // Read the state before focus moves: whether Undo means typing depends on it.
      const mine=++attempt.current;
      try{const latest=await invoke<MenuEntry[]>('header_menu');if(mine!==attempt.current)return;setMenus(latest);}
      catch(error){before.current=null;onError(error);return;}
    }
    setOpen(focusOnly?null:index);
    title(index)?.focus();
  }
  function leave(restore=true){
    attempt.current++;
    const field=before.current?.element;before.current=null;
    setOpen(null);setKeys(false);
    if(restore){if(field?.isConnected)field.focus({preventScroll:true});else (document.activeElement as HTMLElement|null)?.blur();}
  }
  function choose(id:string){leave();void invoke('choose_menu_item',{id}).catch(onError);}
  function step(from:number,by:number,focusOnly:boolean){void show((from+by+menus.length)%menus.length,focusOnly);}

  const current=useRef({show,leave,menus});current.current={show,leave,menus};
  useEffect(()=>{
    // Alt on its own, or F10, moves to the menu. Alt with a letter opens one.
    let alone=false;
    const covered=()=>!!document.querySelector('[aria-modal=true],dialog[open]');
    const down=(event:KeyboardEvent)=>{
      const wasAlone=alone;alone=false;
      if(event.defaultPrevented||covered())return;
      const plain=!event.ctrlKey&&!event.metaKey&&!event.shiftKey&&!event.getModifierState('AltGraph');
      if(event.key==='Alt'&&plain){alone=!event.repeat||wasAlone;setKeys(true);return;}
      if(event.key==='F10'&&plain&&!event.altKey){event.preventDefault();if(before.current)current.current.leave();else{setKeys(true);void current.current.show(0,true);}return;}
      if(!event.altKey||!plain)return;
      const letter=/^Key([A-Z])$/.exec(event.code)?.[1].toLowerCase();
      const index=current.current.menus.findIndex(menu=>[event.key.toLowerCase(),letter].includes(accessKey(menu)));
      if(index>=0){event.preventDefault();event.stopPropagation();void current.current.show(index);}
    };
    const up=(event:KeyboardEvent)=>{
      if(event.key!=='Alt')return;
      if(alone&&!covered()){
        // Otherwise Windows moves to the window's own menu.
        event.preventDefault();
        if(before.current)current.current.leave();else void current.current.show(0,true);
      }else if(!before.current)setKeys(false);
      alone=false;
    };
    const cancel=()=>{alone=false;};
    const outside=(event:PointerEvent)=>{alone=false;if(before.current&&!bar.current?.contains(event.target as Node))current.current.leave(false);};
    const blurred=()=>{alone=false;if(before.current)current.current.leave();else setKeys(false);};
    window.addEventListener('keydown',down,true);window.addEventListener('keyup',up,true);
    window.addEventListener('pointerdown',outside,true);window.addEventListener('wheel',cancel,true);window.addEventListener('blur',blurred);
    return()=>{window.removeEventListener('keydown',down,true);window.removeEventListener('keyup',up,true);
      window.removeEventListener('pointerdown',outside,true);window.removeEventListener('wheel',cancel,true);window.removeEventListener('blur',blurred);};
  },[]);

  return <div ref={bar} className="menu-bar" role="menubar" aria-label="Cadpad">
    {menus.map((menu,index)=>{
      const {before:start,key,after}=parseLabel(menu);
      return <div key={index}>
        <button type="button" role="menuitem" tabIndex={-1} aria-haspopup="menu" aria-expanded={open===index}
          onPointerDown={event=>{if(event.button!==0)return;event.preventDefault();if(open===index)leave();else void show(index);}}
          onPointerEnter={()=>{if(open!==null&&open!==index)void show(index);}}
          onClick={event=>{if(event.detail===0)void show(index);}}
          onKeyDown={event=>{
            if(event.key==='ArrowRight')step(index,1,open===null);
            else if(event.key==='ArrowLeft')step(index,-1,open===null);
            else if(event.key==='ArrowDown'||event.key==='ArrowUp')void show(index);
            else if(event.key==='Escape')leave();
            else if(event.key==='Tab'){leave();}
            else if(event.key.length===1&&event.key!==' '&&!event.ctrlKey&&!event.altKey&&!event.metaKey){
              const found=menus.findIndex(other=>accessKey(other)===event.key.toLowerCase());if(found<0)return;void show(found);
            }else return;
            event.preventDefault();event.stopPropagation();
          }}><Label entry={menu} keys={keys}/></button>
        {open===index&&!!menu.items?.length&&<MenuList label={start+key+after} items={menu.items} keys={keys} onChoose={choose}
          onLeave={way=>{if(way==='close'){setOpen(null);title(index)?.focus();}else step(index,way==='next'?1:-1,false);}}/>}
      </div>;
    })}
  </div>;
}
