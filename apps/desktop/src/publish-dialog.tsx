import React,{useEffect,useId,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Channel,invoke} from '@tauri-apps/api/core';
import {Icon,errorText} from './ui';
import {StlThumbnail} from './stl-thumbnail';
import {thumbnailPath} from './model-thumbnail';

type Listing={title:string;description:string;license:string};
type Prepared={name:string;listing:Listing|null;url:string|null};
type Published={url:string;public_view:boolean};
export type PublishTarget={workspace:string;revision:string;poseVersion?:number;entry?:string;builder?:string;thumbnailWorkspace?:string};

const LICENSES=['CC BY 4.0','CC BY-SA 4.0','CC BY-NC 4.0','CC0 1.0','MIT','All rights reserved'];

/** Shares the open model on Cadpad Hub, or updates the listing it already has. */
export function PublishDialog({target,signedIn,signingIn,onSignIn,onClose}:{
  target:PublishTarget;signedIn:boolean|null;signingIn:boolean;onSignIn:()=>void;onClose:()=>void;
}){
  const [prepared,setPrepared]=useState<Prepared|null>(null);
  const [listing,setListing]=useState<Listing>({title:'',description:'',license:LICENSES[0]});
  const [status,setStatus]=useState('');
  const [failure,setFailure]=useState('');
  const [blocked,setBlocked]=useState(false);
  const [published,setPublished]=useState<Published|null>(null);
  const titleId=useId(),popup=useRef<HTMLDivElement>(null);
  const busy=!!status;
  const {workspace,revision,poseVersion}=target;
  useEffect(()=>{
    let active=true;
    invoke<Prepared>('hub_listing',{workspace,revision}).then(result=>{
      if(!active)return;
      setPrepared(result);
      setListing(result.listing??{title:result.name,description:'',license:LICENSES[0]});
    }).catch(error=>{if(active){setBlocked(true);setFailure(errorText(error));}});
    return()=>{active=false;};
  },[workspace,revision]);
  useEffect(()=>{popup.current?.focus();},[]);
  useEffect(()=>{
    const escape=(event:KeyboardEvent)=>{
      if(event.key!=='Escape')return;
      event.preventDefault();event.stopPropagation();
      if(!busy)onClose();
    };
    document.addEventListener('keydown',escape,true);
    return()=>document.removeEventListener('keydown',escape,true);
  },[busy,onClose]);
  async function publish(event:React.FormEvent){
    event.preventDefault();
    if(busy||!signedIn||!prepared)return;
    setStatus('Preparing the model…');setFailure('');
    try{
      const channel=new Channel<string>();
      channel.onmessage=setStatus;
      const text={title:listing.title.trim(),description:listing.description.trim(),license:listing.license.trim()};
      setPublished(await invoke<Published>('publish_to_hub',{workspace,revision,poseVersion,listing:text,channel}));
    }catch(error){setFailure(errorText(error));}
    finally{setStatus('');}
  }
  const openListing=(url:string)=>{invoke('open_hub_listing',{url}).catch(error=>setFailure(errorText(error)));};
  const field=(key:keyof Listing)=>({value:listing[key],disabled:busy||!prepared,onChange:(event:React.ChangeEvent<HTMLInputElement|HTMLTextAreaElement>)=>{const {value}=event.target;setListing(current=>({...current,[key]:value}));}});
  const update=!!prepared?.listing;
  return createPortal(<div className="export-dialog-backdrop" role="presentation" onMouseDown={event=>{if(!busy&&event.target===event.currentTarget)onClose();}}>
    <div ref={popup} className="export-dialog publish-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} tabIndex={-1}>
      <header>
        <h2 id={titleId}>{published?'Published to Hub':'Publish to Hub'}</h2>
        <button type="button" className="icon-button" aria-label="Close" disabled={busy} onClick={onClose}><Icon name="close" size={16}/></button>
      </header>
      {published?<>
        <div className="publish-body">
          <p>{listing.title} is public at <strong className="publish-url">{published.url}</strong></p>
          {!published.public_view&&<p>The 3D mesh was over the upload limit. Signed-out visitors see a picture instead.</p>}
          {failure&&<p className="export-failure" role="alert">{failure}</p>}
        </div>
        <footer><div className="export-actions">
          <button type="button" onClick={onClose}>Close</button>
          <button type="button" className="primary-button" onClick={()=>openListing(published.url)}>Open in browser</button>
        </div></footer>
      </>:<form onSubmit={event=>void publish(event)}>
        <div className="publish-body">
          {target.entry&&target.builder&&<div className="publish-preview"><StlThumbnail workspace={target.thumbnailWorkspace??workspace} path={thumbnailPath(target.entry,target.builder)} pixels={256} fallback={<Icon name="cube" size={36}/>} loading={<span className="model-opening-spinner"/>}/></div>}
          <label>Title<input required maxLength={120} {...field('title')}/></label>
          <label>Description<textarea rows={3} maxLength={2000} {...field('description')}/></label>
          <label>License<input required maxLength={100} list={`${titleId}-licenses`} {...field('license')}/></label>
          <datalist id={`${titleId}-licenses`}>{LICENSES.map(license=><option key={license} value={license}/>)}</datalist>
          <p>Anyone can see the model in 3D. Signed-in users can change its dimensions, download the editable file and upvote it. Linked models and imported files it uses are included. Other files in the project are not.</p>
          {update&&prepared?.url&&<p>This replaces the version on its <button type="button" className="text-button" onClick={()=>openListing(prepared.url!)}>current listing</button>. Upvotes are kept.</p>}
          {failure&&<p className="export-failure" role="alert">{failure}</p>}
        </div>
        <footer>
          {busy&&<span className="export-status" role="status">{status}</span>}
          <div className="export-actions">
            <button type="button" disabled={busy} onClick={onClose}>Cancel</button>
            {signedIn===false
              ?<button key="sign-in" type="button" className="primary-button" disabled={signingIn||blocked} onClick={onSignIn}>{signingIn?'Waiting for browser…':'Sign in to publish'}</button>
              :<button key="publish" type="submit" className="primary-button" disabled={busy||!signedIn||!prepared}>{busy?'Publishing…':update?'Update listing':'Publish'}</button>}
          </div>
        </footer>
      </form>}
    </div>
  </div>,document.body);
}
