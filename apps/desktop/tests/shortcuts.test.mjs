import assert from 'node:assert/strict';
import test from 'node:test';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {dirname,join} from 'node:path';
import {spawnSync} from 'node:child_process';

const file=pathToFileURL(join(dirname(fileURLToPath(import.meta.url)),'../src/shortcuts.ts')).href;
/** Evaluate an expression against the module on one platform, with saved changes in storage. */
function run(expression,{platform='MacIntel',saved}={}){
  const result=spawnSync(process.execPath,['--experimental-strip-types','--input-type=module','-e',`
    const storage=new Map(${JSON.stringify(saved===undefined?[]:[['cadpad.shortcuts.v1',saved]])});
    Object.defineProperty(globalThis,'navigator',{value:{platform:${JSON.stringify(platform)}},configurable:true});
    globalThis.window={addEventListener(){},localStorage:{getItem:key=>storage.get(key)??null,setItem:(key,value)=>storage.set(key,value),removeItem:key=>storage.delete(key)}};
    const s=await import(${JSON.stringify(file)});
    const key=(key,code,held='')=>({key,code,metaKey:held.includes('m'),ctrlKey:held.includes('c'),altKey:held.includes('a'),shiftKey:held.includes('s')});
    console.log(JSON.stringify((${expression})()));
  `],{encoding:'utf8'});
  assert.equal(result.status,0,result.stderr);
  return JSON.parse(result.stdout);
}

test('no two commands share a default shortcut on any platform',()=>{
  for(const platform of ['MacIntel','Win32'])assert.deepEqual(run(`()=>s.SHORTCUT_GROUPS.flatMap(g=>g.commands).filter(c=>c.keys&&!s.shortcuts()[c.id]).map(c=>c.id)`,{platform}),[]);
});
test('damaged or conflicting saved shortcuts never leave two commands on one key',()=>{
  assert.equal(run(`()=>s.shortcuts().save`,{saved:'not json'}),'CmdOrCtrl+S');
  assert.equal(run(`()=>s.shortcuts().save`,{saved:'{"save":"S"}'}),'CmdOrCtrl+S');
  assert.deepEqual(run(`()=>[s.shortcuts().save,s.shortcuts().open,s.shortcuts().fit]`,{saved:'{"open":"Shift+CmdOrCtrl+S","save":"CmdOrCtrl+S","fit":"CmdOrCtrl+S"}'}),['CmdOrCtrl+S','CmdOrCtrl+Shift+S',null]);
  assert.equal(run(`()=>s.shortcuts()['save-as']`,{saved:'{"open":"CmdOrCtrl+Shift+S"}'}),null);
});
test('recording follows the keyboard layout and refuses keys that cannot work',()=>{
  const recorded=run(`()=>[
    s.recordShortcut(key('Meta','MetaLeft','m')),
    s.recordShortcut(key('a','KeyQ','m')),
    s.recordShortcut(key('˙','KeyH','mas')),
    s.recordShortcut(key('F5','F5')),
    s.recordShortcut(key('{','BracketLeft','ms')),
    s.recordShortcut(key('å','BracketLeft','m')),
    s.recordShortcut(key('k','KeyK','s')),
    s.recordShortcut(key('ArrowLeft','ArrowLeft','m')),
    s.recordShortcut(key('k','KeyK','mc')),
  ]`);
  assert.equal(recorded[0],null);
  assert.match(recorded[1].problem,/⌘A is reserved/);
  assert.deepEqual(recorded[2],{keys:'CmdOrCtrl+Alt+Shift+H'});
  assert.deepEqual(recorded[3],{keys:'F5'});
  assert.deepEqual(recorded[4],{keys:'CmdOrCtrl+Shift+BracketLeft'});
  for(const index of [5,6,7])assert.ok(recorded[index].problem,`${index}`);
  assert.deepEqual(recorded[8],{keys:'CmdOrCtrl+Ctrl+K'});
});
test('Control and Command are one modifier off macOS and two on it',()=>{
  const match=`()=>[s.shortcutCommand(key('Tab','Tab','cs'),['next-tab','previous-tab']),s.shortcutCommand(key('w','KeyW','c'),['close-tab'])??null,s.formatShortcut('CmdOrCtrl+Shift+Comma')]`;
  assert.deepEqual(run(match),['previous-tab',null,'⇧⌘,']);
  assert.deepEqual(run(match,{platform:'Win32'}),['previous-tab','close-tab','Ctrl+Shift+,']);
});
test('Windows and Linux use their own keys and none that AltGr can type',()=>{
  const defaults=`()=>s.SHORTCUT_GROUPS.flatMap(g=>g.commands).map(c=>[c.id,c.keys])`;
  const mac=Object.fromEntries(run(defaults)),windows=Object.fromEntries(run(defaults,{platform:'Win32'})),linux=Object.fromEntries(run(defaults,{platform:'Linux x86_64'}));
  assert.equal(mac['show-all'],'CmdOrCtrl+Alt+H');
  assert.ok(!('exit' in mac)&&!('fullscreen' in mac));
  for(const keys of [windows,linux]){
    assert.deepEqual(Object.values(keys).filter(key=>key?.includes('Alt+')),[]);
    assert.equal(keys.fullscreen,'F11');
    assert.equal(keys['next-tab'],mac['next-tab']);
  }
  assert.equal(windows.exit,null);assert.equal(linux.exit,'CmdOrCtrl+Q');
  assert.match(run(`()=>s.recordShortcut(key('Z','KeyZ','cs'))`,{platform:'Linux x86_64'}).problem,/reserved/);
  assert.deepEqual(run(`()=>s.recordShortcut(key('PageDown','PageDown','c'))`,{platform:'Win32'}),{keys:'CmdOrCtrl+PageDown'});
});
test('a key press that reaches both the page and the menu runs once',()=>{
  const presses=`()=>[
    s.alreadyHandled('save','page',0),s.alreadyHandled('save','menu',5),
    s.alreadyHandled('save','menu',10),s.alreadyHandled('save','page',12),
    s.alreadyHandled('undo','menu',1000),s.alreadyHandled('undo','menu',1010),
    s.alreadyHandled('fit','page',2000),s.alreadyHandled('fit','menu',2400),
  ]`;
  assert.deepEqual(run(presses,{platform:'Win32'}),[false,true,false,true,false,false,false,false]);
  assert.ok(run(presses).every(repeated=>!repeated));
  const command=`()=>s.menuCommand(key('s','KeyS','c'))??null`;
  assert.equal(run(command,{platform:'Win32'}),'save');
  assert.equal(run(command),null);
});
