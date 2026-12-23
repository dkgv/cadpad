/**
 * Keyboard shortcuts: the commands that can have one, their defaults, and the user's changes.
 * Only changes are stored, so an untouched command follows a default that changes later.
 *
 * Most commands belong to a native menu item, whose accelerator runs them. The rest are
 * matched against keydown events in the page (see shortcutCommand).
 */
import {useSyncExternalStore} from 'react';

type Command={id:string;label:string;keys:string|null;menu?:boolean};
const platform=typeof navigator==='undefined'?'':navigator.platform;
export const MAC=/Mac|iPhone|iPad/.test(platform);
export const WINDOWS=/^Win/.test(platform);
/** `other` is the default on Windows and Linux where theirs differs from the Mac one. */
const menu=(id:string,label:string,keys:string|null=null,other=keys):Command=>({id,label,keys:MAC?keys:other,menu:true});
const page=(id:string,label:string,keys:string|null=null,other=keys):Command=>({id,label,keys:MAC?keys:other});

export const SHORTCUT_GROUPS:{title:string;commands:Command[]}[]=[
  {title:'File',commands:[
    menu('new-model','New model','CmdOrCtrl+T'),
    menu('new-project','New project','CmdOrCtrl+N'),
    menu('open','Open…','CmdOrCtrl+O'),
    page('quick-open','Quick open model','CmdOrCtrl+Shift+O'),
    menu('save','Save','CmdOrCtrl+S'),
    menu('save-as','Save as…','CmdOrCtrl+Shift+S'),
    menu('import','Import model…','CmdOrCtrl+Shift+I'),
    menu('model-from-image','Model from image…'),
    menu('export-step','Export STEP…'),
    menu('export-stl','Export STL…'),
    menu('export-3mf','Export 3MF…'),
    menu('publish','Publish to Hub…'),
    menu('settings','Settings…','CmdOrCtrl+Comma'),
    // The Mac system menu has its own. Alt+F4 always works on Windows.
    ...(MAC?[]:[menu('exit',WINDOWS?'Exit':'Quit',null,WINDOWS?null:'CmdOrCtrl+Q')]),
  ]},
  {title:'Model',commands:[
    menu('undo','Undo','CmdOrCtrl+Z'),
    menu('rebuild','Rebuild model','CmdOrCtrl+R'),
    menu('isolate','Isolate selected part','CmdOrCtrl+Shift+H'),
    // No default off the Mac uses Ctrl+Alt: AltGr sends the same while typing.
    menu('show-all','Show all parts','CmdOrCtrl+Alt+H','CmdOrCtrl+Shift+A'),
    menu('select-face','Pick faces'),
    menu('select-edge','Pick edges'),
    menu('select-part','Pick objects'),
    menu('select-fill','Chain selection'),
  ]},
  {title:'View',commands:[
    menu('fit','Fit model','CmdOrCtrl+0'),
    menu('iso','Isometric view','CmdOrCtrl+1'),
    menu('front','Front view','CmdOrCtrl+2'),
    menu('top','Top view','CmdOrCtrl+3'),
    menu('right','Right view','CmdOrCtrl+4'),
    menu('dimensions','Show dimensions','CmdOrCtrl+Shift+M'),
    menu('scope-selected','Dimensions: selected object'),
    menu('scope-pinned','Dimensions: pinned'),
    menu('scope-all','Dimensions: all visible objects'),
    menu('grid','Show grid','CmdOrCtrl+Shift+G'),
    menu('advanced','Advanced view controls'),
    ...(MAC?[]:[menu('fullscreen','Full screen','F11')]),
  ]},
  {title:'Panels and tabs',commands:[
    menu('panel-model','Explorer','CmdOrCtrl+Alt+1','CmdOrCtrl+Shift+E'),
    menu('panel-motion','Requirements panel','CmdOrCtrl+Alt+2','CmdOrCtrl+Shift+L'),
    menu('panel-assistant','Assistant','CmdOrCtrl+Alt+3','CmdOrCtrl+I'),
    menu('next-tab','Switch tabs forward','Ctrl+Tab'),
    menu('previous-tab','Switch tabs backward','Ctrl+Shift+Tab'),
    page('cycle-next','Go to next tab','CmdOrCtrl+Shift+BracketRight','CmdOrCtrl+PageDown'),
    page('cycle-previous','Go to previous tab','CmdOrCtrl+Shift+BracketLeft','CmdOrCtrl+PageUp'),
    menu('close-tab','Close tab','CmdOrCtrl+W'),
    page('split-right','Split editor right','CmdOrCtrl+Backslash'),
    page('split-down','Split editor down','CmdOrCtrl+Shift+Backslash'),
  ]},
];
const commands=SHORTCUT_GROUPS.flatMap(group=>group.commands);

/** Key name in a stored shortcut, with the characters it types on a US keyboard. */
const PUNCTUATION:Record<string,string>={
  Comma:',<',Period:'.>',Slash:'/?',Semicolon:';:',Quote:'\'"',BracketLeft:'[{',BracketRight:']}',
  Backslash:'\\|',Backquote:'`~',Minus:'-_',Equal:'=+',
};
const MODIFIERS=['CmdOrCtrl','Ctrl','Alt','Shift'];
const FUNCTION_KEY=/^F([1-9]|1[0-2])$/;
const PAGE_KEYS=MAC?[]:['PageUp','PageDown'];

/** One spelling per shortcut, or null when it is not a usable one. */
function canonical(text:unknown):string|null{
  if(typeof text!=='string')return null;
  const parts=text.split('+'),key=parts.pop()||'';
  // Off macOS both names mean the Control key.
  const held=new Set(parts.map(part=>part==='Ctrl'&&!MAC?'CmdOrCtrl':part));
  if([...held].some(part=>!MODIFIERS.includes(part)))return null;
  if(!/^[A-Z0-9]$/.test(key)&&!FUNCTION_KEY.test(key)&&key!=='Tab'&&!PAGE_KEYS.includes(key)&&!Object.hasOwn(PUNCTUATION,key))return null;
  // Without one of these the shortcut would fire while typing.
  if(!held.has('CmdOrCtrl')&&!held.has('Ctrl')&&!FUNCTION_KEY.test(key))return null;
  return [...MODIFIERS.filter(part=>held.has(part)),key].join('+');
}

/** Taken by the system or by standard text editing, so a command could never have it to itself. */
const reserved=new Set((MAC?[
  'CmdOrCtrl+C','CmdOrCtrl+V','CmdOrCtrl+X','CmdOrCtrl+A','CmdOrCtrl+Shift+Z','CmdOrCtrl+Q','CmdOrCtrl+H','CmdOrCtrl+Alt+H','CmdOrCtrl+M',
  'CmdOrCtrl+Ctrl+F','CmdOrCtrl+Ctrl+Q','CmdOrCtrl+Tab','CmdOrCtrl+Shift+Tab','CmdOrCtrl+Shift+3','CmdOrCtrl+Shift+4','CmdOrCtrl+Shift+5',
]:['CmdOrCtrl+C','CmdOrCtrl+V','CmdOrCtrl+X','CmdOrCtrl+A','CmdOrCtrl+Y','CmdOrCtrl+Shift+Z','Alt+F4']));

export type Shortcuts=Readonly<Record<string,string|null>>;
const defaults:Shortcuts=Object.fromEntries(commands.map(command=>[command.id,canonical(command.keys)]));

const KEY='cadpad.shortcuts.v1';
type Changes=Record<string,string|null>;
function stored():Changes{
  try{
    const saved=JSON.parse(window.localStorage.getItem(KEY)||'{}') as Record<string,unknown>|null;
    const changes:Changes={};
    for(const {id} of commands){
      if(!saved||!Object.hasOwn(saved,id))continue;
      const keys=saved[id]===null?null:canonical(saved[id]);
      if(keys!==null||saved[id]===null)changes[id]=keys;
    }
    return changes;
  }catch{return {};}
}
/** The user's choices win; a default that one of them uses stays unassigned. */
function resolve(changes:Changes):Shortcuts{
  const used=new Set<string>(),result:Record<string,string|null>={};
  const claim=(id:string,keys:string|null)=>{
    result[id]=keys&&!used.has(keys)?keys:null;
    if(keys)used.add(keys);
  };
  for(const {id} of commands)if(id in changes)claim(id,changes[id]);
  for(const {id} of commands)if(!(id in changes))claim(id,defaults[id]);
  return result;
}
let changes:Changes=typeof window==='undefined'?{}:stored();
let current=resolve(changes);
const listeners=new Set<()=>void>();
function apply(next:Changes){changes=next;current=resolve(next);for(const listener of listeners)listener();}
function save(next:Changes){
  try{
    if(Object.keys(next).length)window.localStorage.setItem(KEY,JSON.stringify(next));
    else window.localStorage.removeItem(KEY);
  }catch{}
  apply(next);
}
if(typeof window!=='undefined')window.addEventListener('storage',event=>{if(event.key===KEY||event.key===null)apply(stored());});

export function shortcuts(){return current;}
function subscribe(listener:()=>void){listeners.add(listener);return()=>{listeners.delete(listener);};}
export function useShortcuts(){return useSyncExternalStore(subscribe,shortcuts,()=>defaults);}

export function defaultShortcut(id:string){return defaults[id]??null;}
export function commandLabel(id:string){return commands.find(command=>command.id===id)?.label??id;}
/** Another command that already uses this shortcut. */
export function shortcutOwner(keys:string,except:string){return commands.find(({id})=>id!==except&&current[id]===keys)?.id;}
/** Assign a shortcut, taking it from any command that has it. Null leaves the command without one. */
export function setShortcut(id:string,keys:string|null){
  const next={...changes};
  const set=(target:string,value:string|null)=>{if(value===defaults[target])delete next[target];else next[target]=value;};
  const owner=keys&&shortcutOwner(keys,id);
  if(owner)set(owner,null);
  set(id,keys);
  save(next);
}
export function resetAllShortcuts(){save({});}

/** Accelerators for the native menu items, by menu command. */
export function menuShortcuts(all:Shortcuts):Record<string,string|null>{
  return Object.fromEntries(commands.filter(command=>command.menu).map(({id})=>[id,all[id]]));
}

type KeyPress=Pick<KeyboardEvent,'key'|'code'|'metaKey'|'ctrlKey'|'altKey'|'shiftKey'>&{getModifierState?:KeyboardEvent['getModifierState']};
function punctuationFor(key:string){return key.length===1?Object.keys(PUNCTUATION).find(name=>PUNCTUATION[name].includes(key)):undefined;}
function keyName(event:KeyPress):string|null{
  const {key,code=''}=event;
  if(key==='Tab'||code==='Tab')return 'Tab';
  if(FUNCTION_KEY.test(key)||PAGE_KEYS.includes(key))return key;
  // The typed letter follows the keyboard layout. Option changes it on macOS, so use the position then.
  if(/^[a-z]$/i.test(key)&&!(MAC&&event.altKey))return key.toUpperCase();
  const digit=/^Digit(\d)$/.exec(code);if(digit)return digit[1];
  if(Object.hasOwn(PUNCTUATION,code))return code;
  const typed=punctuationFor(key);if(typed)return typed;
  const letter=/^Key([A-Z])$/.exec(code);if(letter)return letter[1];
  return /^\d$/.test(key)&&!code?key:null;
}
function pressed(event:KeyPress):string|null{
  // AltGr reports Control+Alt while typing a character.
  if(event.getModifierState?.('AltGraph'))return null;
  const key=keyName(event);if(!key)return null;
  return canonical([
    ...((MAC?event.metaKey:event.metaKey||event.ctrlKey)?['CmdOrCtrl']:[]),
    ...(MAC&&event.ctrlKey?['Ctrl']:[]),
    ...(event.altKey?['Alt']:[]),
    ...(event.shiftKey?['Shift']:[]),
    key,
  ].join('+'));
}
/** Which of these commands the key press runs, if any. */
export function shortcutCommand<Id extends string>(event:KeyPress,ids:readonly Id[]):Id|undefined{
  const keys=pressed(event);
  return keys?ids.find(id=>current[id]===keys):undefined;
}

/**
 * Off the Mac the page runs menu commands too, because the web view may keep a key press
 * from the menu. It may also deliver the press to both, so each press runs a command once:
 * true when the other side has just handled this one.
 */
export function menuCommand(event:KeyPress):string|undefined{
  return MAC?undefined:shortcutCommand(event,commands.filter(command=>command.menu).map(command=>command.id));
}
let handled:{command:string;source:string;time:number}|null=null;
export function alreadyHandled(command:string,source:'page'|'menu',time=performance.now()){
  if(MAC)return false;
  const repeated=handled?.command===command&&handled.source!==source&&time-handled.time<250;
  handled=repeated?null:{command,source,time};
  return repeated;
}

/** What the user pressed while choosing a shortcut. Null while only modifiers are down. */
export type Recorded={keys:string}|{problem:string}|null;
export function recordShortcut(event:KeyPress):Recorded{
  if(['Shift','Control','Alt','Meta','AltGraph','CapsLock','Fn','Dead'].includes(event.key)&&!event.code?.match(/^(Key|Digit|Bracket|Quote|Backquote|Equal|Minus|Semicolon|Slash)/))return null;
  const key=keyName(event);
  if(!key)return {problem:'Use a letter, number, punctuation or function key.'};
  // Menu accelerators name punctuation by its US character, so another layout could not type it.
  if(Object.hasOwn(PUNCTUATION,key)&&!event.altKey&&!PUNCTUATION[key].includes(event.key))return {problem:'That key does not work as a shortcut on this keyboard layout.'};
  const keys=pressed(event);
  if(!keys)return {problem:MAC?'Include ⌘ or ⌃, or use a function key.':'Include Ctrl, or use a function key.'};
  if(reserved.has(keys))return {problem:`${formatShortcut(keys)} is reserved by the system.`};
  return {keys};
}

const SYMBOLS:Record<string,string>={CmdOrCtrl:'⌘',Ctrl:'⌃',Alt:'⌥',Shift:'⇧',Tab:'⇥'};
/** `⇧⌘S` on macOS, `Ctrl+Shift+S` elsewhere. */
export function formatShortcut(keys:string){
  const parts=keys.split('+'),key=parts.pop()!;
  const name=PUNCTUATION[key]?.[0]??key.replace(/^Page(?=\w)/,'Page ');
  if(!MAC)return [...parts.map(part=>part==='CmdOrCtrl'?'Ctrl':part),name].join('+');
  return ['Ctrl','Alt','Shift','CmdOrCtrl'].filter(part=>parts.includes(part)).map(part=>SYMBOLS[part]).join('')+(SYMBOLS[name]??name);
}
/** Value for aria-keyshortcuts. */
export function ariaShortcut(keys:string){
  const parts=keys.split('+'),key=parts.pop()!;
  return [...parts.map(part=>part==='CmdOrCtrl'?MAC?'Meta':'Control':part==='Ctrl'?'Control':part),PUNCTUATION[key]?.[0]??key].join('+');
}

/** Receives a key press, or the shortcut of a menu command that the system ran instead. */
type Capture=(press:KeyboardEvent|string)=>void;
let capture:Capture|null=null;
let ignoreRepeat=false,quietUntil=0;
/** Send every key press to `receive` instead of the app until the returned function is called. */
export function captureShortcut(receive:Capture){
  capture=receive;
  return()=>{if(capture===receive){capture=null;quietUntil=performance.now()+150;}};
}
/** True when a menu command came from a key press meant for the shortcut being recorded. */
export function captureMenuCommand(command:string){
  if(!capture)return performance.now()<quietUntil;
  // WKWebView never shows the page some keys, such as Control-Tab; the menu reports those.
  const keys=current[command];if(keys)capture(keys);
  return true;
}
// Registered on import so it runs before every other window listener.
if(typeof window!=='undefined')window.addEventListener('keydown',event=>{
  if(!capture){
    // Still holding the keys that were just recorded: do not run their new command.
    if(ignoreRepeat&&event.repeat){event.preventDefault();event.stopImmediatePropagation();}
    else ignoreRepeat=false;
    return;
  }
  const leaving=event.key==='Tab'&&!event.metaKey&&!event.ctrlKey&&!event.altKey;
  if(!leaving)event.preventDefault();
  event.stopImmediatePropagation();
  if(event.repeat)return;
  ignoreRepeat=true;
  capture(event);
},true);
