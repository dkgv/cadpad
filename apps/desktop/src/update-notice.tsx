import React,{useEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Channel,invoke} from '@tauri-apps/api/core';
import {ConfirmDialog} from './confirm-dialog';
import {Toast} from './toast';
import {Icon} from './ui';

/** `installs` is false on Linux, where the system's package manager installs the package. */
type Available={version:string;installs:boolean};
type State=
  |{step:'idle'}|{step:'checking'}|{step:'current'}
  |{step:'available'|'ready'|'confirm'|'installing';update:Available}
  |{step:'downloading';update:Available;percent?:number}
  /** `update` is set when it was found but could not be downloaded or installed. */
  |{step:'failed';message:string;update?:Available};

const FIRST_CHECK=10_000,CHECK_EVERY=24*60*60*1000;
const describe=(error:unknown)=>error&&typeof error==='object'&&'message' in error?String(error.message):String(error);

/** Tells the user about a newer Cadpad. `asked` counts uses of Check for Updates… */
export function UpdateNotice({asked}:{asked:number}){
  const [state,setState]=useState<State>({step:'idle'});
  const now=useRef(state);
  const show=(next:State)=>{now.current=next;setState(next);};

  async function check(byUser:boolean){
    const {step}=now.current;
    // An update already on screen is the answer.
    if(step!=='idle'&&step!=='current'&&step!=='failed')return;
    if(byUser)show({step:'checking'});
    else if(step!=='idle')return;
    try{
      const update=await invoke<Available|null>('check_for_update',{asked:byUser});
      if(!byUser&&now.current.step!=='idle')return;
      if(update)show({step:'available',update});
      else if(byUser)show({step:'current'});
    }catch(error){
      // Being offline is not news. The next check tries again.
      if(byUser)show({step:'failed',message:`Could not check for updates. ${describe(error)}`});
    }
  }
  const latest=useRef(check);latest.current=check;
  useEffect(()=>{
    const first=setTimeout(()=>void latest.current(false),FIRST_CHECK);
    const daily=setInterval(()=>void latest.current(false),CHECK_EVERY);
    return()=>{clearTimeout(first);clearInterval(daily);};
  },[]);
  useEffect(()=>{if(asked)void latest.current(true);},[asked]);

  async function download(update:Available){
    if(!update.installs){
      try{await invoke('open_update_page');show({step:'idle'});}
      catch(error){show({step:'failed',update,message:`Could not open the download page. ${describe(error)}`});}
      return;
    }
    show({step:'downloading',update});
    const progress=new Channel<number>();
    progress.onmessage=percent=>{if(now.current.step==='downloading')show({step:'downloading',update,percent});};
    try{await invoke('download_update',{progress});show({step:'ready',update});}
    catch(error){show({step:'failed',update,message:`Could not download the update. ${describe(error)}`});}
  }
  async function install(update:Available,confirmed=false){
    try{
      if(!confirmed&&await invoke<boolean>('update_would_interrupt')){show({step:'confirm',update});return;}
      show({step:'installing',update});
      await invoke('install_update');
    }catch(error){show({step:'failed',update,message:`Could not install the update. ${describe(error)}`});}
  }

  const dismiss=()=>show({step:'idle'});
  if(state.step==='idle')return null;
  if(state.step==='checking')return <Toast message="Checking for updates…"/>;
  if(state.step==='current')return <Toast message="Cadpad is up to date." onDismiss={dismiss}/>;
  if(state.step==='confirm')return <ConfirmDialog title="Restart Cadpad now?" message="A model is building or the assistant is replying. Restarting stops it." confirmLabel="Restart anyway" cancelLabel="Not yet"
    onConfirm={()=>void install(state.update,true)} onCancel={()=>show({step:'ready',update:state.update})}/>;
  const {step,update}=state;
  const text=step==='available'?`Cadpad ${update!.version} is available`
    :step==='downloading'?`Downloading Cadpad ${update!.version}…${state.percent===undefined?'':` ${state.percent}%`}`
    :step==='ready'?`Cadpad ${update!.version} is ready to install`
    :step==='installing'?`Installing Cadpad ${update!.version}…`
    :state.step==='failed'?state.message:'';
  // Progress changes often, so it is not announced each time.
  return createPortal(<section className="update-notice" aria-label="Cadpad update">
    <p role={step==='downloading'?undefined:'status'}>{text}</p>
    {step==='available'&&<>
      <button type="button" onClick={dismiss}>Later</button>
      <button type="button" className="primary-button" onClick={()=>void download(update!)}>{update!.installs?'Update':'Download'}</button>
    </>}
    {step==='ready'&&<>
      <button type="button" onClick={dismiss}>Later</button>
      <button type="button" className="primary-button" onClick={()=>void install(update!)}>Restart to update</button>
    </>}
    {step==='failed'&&<>
      {update&&<button type="button" onClick={()=>void download(update)}>Try again</button>}
      <button type="button" className="icon-button" aria-label="Dismiss update message" onClick={dismiss}><Icon name="close" size={12}/></button>
    </>}
  </section>,document.body);
}
