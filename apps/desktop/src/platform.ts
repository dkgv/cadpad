/** Wording and appearance that follow the operating system. */
import {LogicalPosition} from '@tauri-apps/api/dpi';
import type {Menu} from '@tauri-apps/api/menu';
import {MAC,WINDOWS} from './shortcuts';

// macOS keeps the stylesheet's own fonts; the others get theirs through this attribute.
if(!MAC&&typeof document!=='undefined')document.documentElement.dataset.platform=WINDOWS?'windows':'linux';

export const REVEAL_LABEL=MAC?'Reveal in Finder':WINDOWS?'Show in Explorer':'Open Containing Folder';
export const KEY_STORE=MAC?'the system keychain':WINDOWS?'Windows Credential Manager':'your system keyring';
/** Control-click opens the context menu on macOS. Elsewhere it is an ordinary click with a modifier. */
export function isContextClick(event:{ctrlKey:boolean;button:number}){return MAC&&event.ctrlKey||event.button!==0;}

let menuKey=false;
if(!MAC&&typeof window!=='undefined'){
  window.addEventListener('keydown',event=>{menuKey=event.key==='ContextMenu'||event.shiftKey&&event.key==='F10';},true);
  window.addEventListener('pointerdown',()=>{menuKey=false;},true);
}
/** Under the focused element, if a menu was asked for with the keyboard. */
function keyboardMenuPosition():{x:number;y:number}|undefined{
  const focused=menuKey?document.activeElement:null;
  if(!focused||focused===document.body)return undefined;
  const {left,bottom}=focused.getBoundingClientRect();
  return {x:Math.round(left+12),y:Math.round(bottom)};
}

/** Show a system menu at the pointer, or at the focused element when a key opened it. */
export function popupMenu(menu:Menu){
  const at=keyboardMenuPosition();
  return at?menu.popup(new LogicalPosition(at.x,at.y)):menu.popup();
}

let graphics:boolean|undefined;
/** What to do when the 3D view cannot start, where drivers are the usual cause. */
export function graphicsHelp():string|null{
  if(MAC)return null;
  if(graphics===undefined){
    const context=document.createElement('canvas').getContext('webgl2');
    graphics=!!context;
    context?.getExtension('WEBGL_lose_context')?.loseContext();
  }
  if(graphics)return null;
  return WINDOWS
    ?'The 3D view needs WebGL 2, which is unavailable. Update your graphics driver and Microsoft Edge WebView2, then restart Cadpad.'
    :'The 3D view needs WebGL 2, which is unavailable. Update your graphics driver, then restart Cadpad. With an NVIDIA driver, starting Cadpad with WEBKIT_DISABLE_DMABUF_RENDERER=1 can help.';
}
