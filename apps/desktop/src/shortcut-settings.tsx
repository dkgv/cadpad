import React,{useEffect,useRef,useState} from 'react';
import {SHORTCUT_GROUPS,captureShortcut,commandLabel,defaultShortcut,formatShortcut,recordShortcut,resetAllShortcuts,setShortcut,shortcutOwner,useShortcuts} from './shortcuts';
import {Icon} from './ui';

type Notice={id:string;problem:string}|{id:string;keys:string;owner:string};

/** Settings tab that lists every command and lets the user change, remove or reset its shortcut. */
export function ShortcutSettings(){
  const shortcuts=useShortcuts();
  const [query,setQuery]=useState('');
  const [recording,setRecording]=useState<string|null>(null);
  const [notice,setNotice]=useState<Notice|null>(null);
  const [confirmReset,setConfirmReset]=useState(false);
  const stop=useRef<(()=>void)|null>(null);
  useEffect(()=>()=>stop.current?.(),[]);
  const changed=SHORTCUT_GROUPS.some(group=>group.commands.some(({id})=>shortcuts[id]!==defaultShortcut(id)));

  function finish(){stop.current?.();stop.current=null;setRecording(null);}
  function assign(id:string,keys:string){
    const owner=shortcutOwner(keys,id);
    if(owner){setNotice({id,keys,owner});return;}
    setNotice(null);setShortcut(id,keys);
  }
  function record(id:string){
    stop.current?.();setNotice(null);setConfirmReset(false);setRecording(id);
    stop.current=captureShortcut(press=>{
      if(typeof press!=='string'&&!press.metaKey&&!press.ctrlKey&&!press.altKey&&(press.key==='Escape'||press.key==='Tab')){finish();return;}
      const result=typeof press==='string'?{keys:press}:recordShortcut(press);
      if(!result)return;
      if('problem' in result){setNotice({id,problem:result.problem});return;}
      finish();assign(id,result.keys);
    });
  }

  const needle=query.trim().toLowerCase();
  const visible=SHORTCUT_GROUPS.map(group=>({...group,commands:group.commands.filter(({id,label})=>{
    const keys=shortcuts[id];
    return !needle||label.toLowerCase().includes(needle)||!!keys&&formatShortcut(keys).toLowerCase().includes(needle);
  })})).filter(group=>group.commands.length);

  return <>
    <section className="settings-section">
      <header className="settings-section-header">
        <strong>Keyboard shortcuts</strong>
        <p>Click a shortcut, then press the new keys. Press Esc to cancel.</p>
      </header>
      <div className="shortcut-toolbar">
        <input type="search" aria-label="Search shortcuts" placeholder="Search shortcuts…" value={query} onChange={event=>setQuery(event.target.value)}/>
        {confirmReset?<span className="shortcut-confirm" role="group" aria-label="Reset all shortcuts?">
          <button type="button" className="danger-button" autoFocus onClick={()=>{resetAllShortcuts();setNotice(null);setConfirmReset(false);}}>Reset all shortcuts</button>
          <button type="button" onClick={()=>setConfirmReset(false)}>Cancel</button>
        </span>:<button type="button" disabled={!changed} onClick={()=>{finish();setConfirmReset(true);}}>Reset all to defaults</button>}
      </div>
    </section>
    {visible.map(group=><section key={group.title} className="settings-section">
      <header className="settings-section-header"><strong>{group.title}</strong></header>
      <ul className="shortcut-list">{group.commands.map(({id,label})=>{
        const keys=shortcuts[id],initial=defaultShortcut(id),active=recording===id;
        const message=notice?.id===id?notice:null;
        return <li key={id} data-shortcut={id}>
          <div className="shortcut-row">
            <span className="shortcut-label">{label}</span>
            {keys!==initial&&<button type="button" className="icon-button" aria-label={`Reset ${label} shortcut`} title={`Reset to ${initial?formatShortcut(initial):'no shortcut'}`}
              onClick={()=>{finish();if(initial)assign(id,initial);else{setNotice(null);setShortcut(id,null);}}}><Icon name="undo" size={14}/></button>}
            {keys&&<button type="button" className="icon-button" aria-label={`Remove ${label} shortcut`} title="Remove shortcut"
              onClick={()=>{finish();setNotice(null);setShortcut(id,null);}}><Icon name="close" size={14}/></button>}
            <button type="button" className={`shortcut-keys${active?' is-recording':keys?'':' is-empty'}`} aria-label={active?`Press the new shortcut for ${label}`:`${label} shortcut: ${keys?formatShortcut(keys):'none'}. Change`}
              onClick={event=>{if(active){finish();return;}
                // WebKit does not focus a clicked button, and losing focus is what ends recording.
                event.currentTarget.focus();record(id);}}
              onBlur={()=>{if(active)finish();}}>{active?'Press keys…':keys?formatShortcut(keys):'Not set'}</button>
          </div>
          {message&&<div className="shortcut-notice" role="alert">{'problem' in message?message.problem:<>
            <span>{formatShortcut(message.keys)} is used by {commandLabel(message.owner)}.</span>
            <button type="button" onClick={()=>{setNotice(null);setShortcut(id,message.keys);}}>Use it here</button>
            <button type="button" onClick={()=>setNotice(null)}>Cancel</button>
          </>}</div>}
        </li>;
      })}</ul>
    </section>)}
    {!visible.length&&<p className="muted">No matching shortcuts.</p>}
  </>;
}
