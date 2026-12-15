import React,{Component,useEffect,useRef,useState,type ReactNode} from 'react';
import {invoke} from '@tauri-apps/api/core';

declare global {interface Window {cadpadStartup?:{fail:(error:unknown)=>void;ready:()=>void}}}
function Ready({children}:{children:ReactNode}){useEffect(()=>window.cadpadStartup?.ready(),[]);return children;}
function errorText(error:Error){const stack=error.stack||'';return stack.includes(error.message)?stack:[error.message,stack].filter(Boolean).join('\n');}

/** Full-window failure shown before the workbench is usable; mirrors public/startup.js. */
export function StartupFailure({title,message,details,actions,note}:{title:string;message:ReactNode;details?:string;actions?:ReactNode;note?:string}){
  const [copied,setCopied]=useState(false),timer=useRef<number|undefined>(undefined);
  useEffect(()=>()=>window.clearTimeout(timer.current),[]);
  const copy=()=>{void navigator.clipboard?.writeText(details||'').then(()=>{setCopied(true);window.clearTimeout(timer.current);timer.current=window.setTimeout(()=>setCopied(false),1600);},()=>{});};
  return <main className="cadpad-startup" role="alert"><div className="cadpad-failure">
    <span className="cadpad-failure-mark" aria-hidden="true"><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round"><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg></span>
    <h1>{title}</h1>
    <p>{message}</p>
    <div className="cadpad-failure-actions"><button type="button" className="primary" onClick={()=>window.location.reload()}>Reload Cadpad</button>{actions}</div>
    {note&&<p className="cadpad-failure-note">{note}</p>}
    {details&&<details><summary>Error details</summary><pre>{details}</pre><button type="button" className="cadpad-failure-copy" onClick={copy}>{copied?'Copied':'Copy details'}</button></details>}
  </div></main>;
}

export class StartupBoundary extends Component<{children:ReactNode},{error:Error|null;recovering:boolean;recoveryError:string}> {
  state={error:null as Error|null,recovering:false,recoveryError:''};
  static getDerivedStateFromError(error:unknown){return {error:error instanceof Error?error:new Error(String(error))};}
  async fresh(){
    this.setState({recovering:true,recoveryError:''});
    try{await invoke('new_scratchpad');window.location.reload();}
    catch(error){this.setState({recovering:false,recoveryError:error instanceof Error?error.message:String(error)});}
  }
  render(){
    const {error,recovering,recoveryError}=this.state;
    if(!error)return <Ready>{this.props.children}</Ready>;
    return <StartupFailure title="Cadpad couldn’t open this workspace" message="Reload to try again, or start in a new scratchpad. Your existing projects stay intact."
      details={errorText(error)} note={recoveryError}
      actions={<button type="button" disabled={recovering} onClick={()=>void this.fresh()}>{recovering?'Opening…':'New scratchpad'}</button>}/>;
  }
}
