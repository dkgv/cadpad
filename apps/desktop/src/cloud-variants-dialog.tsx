import React,{useEffect,useId,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import {thumbnailPath} from './model-thumbnail';
import {StlThumbnail} from './stl-thumbnail';
import type {ModelImage} from './image-to-model';

/** One staged generation option. `workspace` is its hidden scratch model; `error` marks an option that did not import. `mesh_entry` is set when it is an STL mesh, not editable CAD. */
export type CloudVariant={option_id:string;label:string;workspace?:string;error?:string;mesh_entry?:string};
export type CloudDestination={kind:'scratch'}|{kind:'project';folder:string;name:string};
export type CloudFeedback={ranking:string[];preview_failures:string[];unavailable_options:string[]};

/** Preview key of the single model inside a staged scratch workspace. */
const SCRATCH_PREVIEW=thumbnailPath('model.cadpad','$file');

/** File-name stem for a generated model: the image name without extension, safe for a project path. */
export function modelFileStem(name:string){
  const stem=name.replace(/\.[^./]*$/,'').replace(/[^A-Za-z0-9._-]+/g,'-').replace(/^[-.]+|[-.]+$/g,'').slice(0,60);
  return stem||'generated-model';
}
/** `folder/name.cadpad` (or another extension), with `-2`, `-3`… added while the path is taken. */
export function uniqueModelPath(folder:string,name:string,taken:Iterable<string>,extension='cadpad'){
  const used=new Set(taken);
  const join=(file:string)=>folder?`${folder}/${file}`:file;
  let path=join(`${name}.${extension}`),n=2;
  while(used.has(path))path=join(`${name}-${n++}.${extension}`);
  return path;
}

function FolderRows({parent,folders,selected,open,toggle,onSelect}:{parent:string;folders:string[];selected:string;open:Set<string>;toggle:(path:string)=>void;onSelect:(path:string)=>void}){
  const children=folders.filter(path=>path.slice(0,Math.max(0,path.lastIndexOf('/')))===parent&&(parent?path.startsWith(`${parent}/`):true)&&(path.includes('/')?parent!=='':true)).sort((a,b)=>a.localeCompare(b));
  return <>{children.map(path=>{
    const expandable=folders.some(other=>other.startsWith(`${path}/`));
    const expanded=expandable&&open.has(path);
    return <li key={path}>
      <div className={`export-row${selected===path?' is-focused':''}`}>
        {expandable?<button type="button" className="cloud-folder-toggle" aria-label={`${expanded?'Collapse':'Expand'} ${path}`} aria-expanded={expanded} onClick={()=>toggle(path)}><Icon name="chevron" size={11}/></button>:<span className="cloud-folder-toggle"/>}
        <button type="button" className="export-row-main" role="radio" aria-checked={selected===path} onClick={()=>onSelect(path)}><Icon name="folder" size={14}/><span className="quick-model-copy"><strong>{path.split('/').pop()}</strong></span></button>
      </div>
      {expanded&&<ul><FolderRows parent={path} folders={folders} selected={selected} open={open} toggle={toggle} onSelect={onSelect}/></ul>}
    </li>;
  })}</>;
}

function VariantPreview({variant,preparing,pixels}:{variant:CloudVariant;preparing:boolean;pixels:number}){
  if(variant.error)return <p className="cloud-variant-failed" role="status">Preview unavailable — this option could not be imported<small>{variant.error}</small></p>;
  if(!variant.workspace)return preparing?<span className="model-opening-spinner" role="status" aria-label="Preparing preview"/>:<p className="cloud-variant-failed" role="status">Option unavailable</p>;
  return <StlThumbnail workspace={variant.workspace} path={variant.mesh_entry??SCRATCH_PREVIEW} pixels={pixels} fallback={<Icon name="cube" size={42}/>} loading={<span className="model-opening-spinner"/>}/>;
}

/** Variant choice for a finished image→model generation, then where the new model goes. */
export function CloudVariantsDialog({image,preparing,variants,failure,projectName,folders,takenPaths,defaultName,busy,onClose,onCreate,onNone}:{
  image?:ModelImage|null;preparing:boolean;variants:CloudVariant[];failure?:string;
  /** Name of the open saved project; absent when none is open. */
  projectName?:string;folders:string[];takenPaths:string[];defaultName:string;busy:boolean;
  onClose:()=>void;onCreate:(variant:CloudVariant,destination:CloudDestination,feedback:CloudFeedback)=>void;onNone:(comment:string,feedback:CloudFeedback)=>void;
}){
  const [step,setStep]=useState<'choose'|'destination'>('choose');
  const [ranking,setRanking]=useState<string[]>([]);
  const [none,setNone]=useState(false);
  const [comment,setComment]=useState('');
  const [target,setTarget]=useState<'scratch'|'project'>('scratch');
  const [folder,setFolder]=useState('');
  const [openFolders,setOpenFolders]=useState<Set<string>>(()=>new Set());
  const [name,setName]=useState(()=>modelFileStem(defaultName));
  const titleId=useId();
  const grid=useRef<HTMLDivElement>(null);
  const cards=useRef<Record<string,HTMLButtonElement|null>>({});
  const close=useRef(onClose);close.current=onClose;
  const ready=variants.filter(variant=>!variant.error&&!!variant.workspace);
  const previewFailures=variants.filter(variant=>!!variant.error).map(variant=>variant.option_id);
  const unavailableOptions=variants.filter(variant=>!variant.error&&!variant.workspace&&!preparing).map(variant=>variant.option_id);
  const feedback=():CloudFeedback=>({ranking:[...ranking],preview_failures:[...previewFailures],unavailable_options:[...unavailableOptions]});
  const chosen=ranking.map(id=>ready.find(variant=>variant.option_id===id)).find(Boolean);
  useEffect(()=>{
    const escape=(event:KeyboardEvent)=>{
      if(event.key!=='Escape')return;
      event.preventDefault();event.stopPropagation();
      if(!busy)close.current();
    };
    document.addEventListener('keydown',escape,true);
    return()=>document.removeEventListener('keydown',escape,true);
  },[busy]);
  useEffect(()=>{
    if(step!=='choose'||busy||preparing||!ready.length)return;
    if(grid.current?.contains(document.activeElement))return;
    const first=variants.find(variant=>!variant.error&&variant.workspace);
    if(first)cards.current[first.option_id]?.focus();
  },[step,busy,preparing,variants]);
  const extension=chosen?.mesh_entry?'stl':'cadpad';
  const cleanName=name.trim().replace(/\.(cadpad|stl)$/i,'');
  const nameError=!cleanName?'Enter a file name':/[\\/]/.test(cleanName)||cleanName==='.'||cleanName==='..'?'Use a file name without slashes':'';
  const path=useMemo(()=>uniqueModelPath(folder,cleanName,takenPaths,extension),[folder,cleanName,takenPaths,extension]);
  const renamed=!nameError&&path!==(folder?`${folder}/${cleanName}.${extension}`:`${cleanName}.${extension}`);
  const toggleFolder=(value:string)=>setOpenFolders(current=>{const next=new Set(current);if(next.has(value))next.delete(value);else next.add(value);return next;});
  const canCreate=!!chosen&&!busy&&(target==='scratch'||(!!projectName&&!nameError));
  function toggleRank(optionId:string){
    if(busy)return;
    setNone(false);
    setRanking(current=>current.includes(optionId)?current.filter(id=>id!==optionId):[...current,optionId]);
  }
  function chooseNone(){
    if(busy)return;
    setRanking([]);
    setNone(true);
  }
  function moveFocus(optionId:string,direction:number){
    const ids=variants.filter(variant=>!variant.error&&!!variant.workspace).map(variant=>variant.option_id);
    const index=ids.indexOf(optionId);
    if(index<0||!ids.length)return;
    const next=ids[(index+direction+ids.length)%ids.length];
    cards.current[next]?.focus();
  }
  function create(){
    if(!chosen||!canCreate)return;
    onCreate(chosen,target==='project'?{kind:'project',folder,name:path.split('/').pop()!.replace(/\.(cadpad|stl)$/,'')}:{kind:'scratch'},feedback());
  }
  return createPortal(<div className="export-dialog-backdrop" role="presentation" onMouseDown={event=>{if(!busy&&event.target===event.currentTarget)onClose();}}>
    <div className="export-dialog cloud-variants-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId}>
      <header>
        <h2 id={titleId}>{step==='choose'?'Choose a generated model':'Where should it go?'}</h2>
        <button type="button" className="icon-button" aria-label="Close" disabled={busy} onClick={onClose}><Icon name="close" size={16}/></button>
      </header>
      {step==='choose'?<div className="cloud-variants-body">
        <div className="cloud-variants-intro">
          {image&&<img className="cloud-variants-source" src={`data:${image.mime};base64,${image.data}`} alt={`Source image ${image.name}`}/>}
          <p className="muted">Select one or more models closest to your image, closest first. The first choice is used when you continue; nothing in your project changes.</p>
        </div>
        {failure&&<p className="cloud-variant-failed" role="alert">{failure}</p>}
        {preparing&&!variants.length?<div className="cloud-variants-loading" role="status"><span className="model-opening-spinner" aria-hidden="true"/><span>Preparing previews…</span></div>
        :<div ref={grid} className="cloud-variant-grid" role="group" aria-label="Generated models">
          {variants.map(variant=>{
            const rank=ranking.indexOf(variant.option_id);
            const unavailable=!!variant.error||!variant.workspace&&!preparing;
            const selected=rank>=0;
            return <button key={variant.option_id} ref={element=>{cards.current[variant.option_id]=element;}} type="button" role="checkbox" aria-checked={selected} aria-label={`${variant.label}${selected?`, rank ${rank+1}`:''}${unavailable?', unavailable':''}`} disabled={unavailable||busy} className={`cloud-variant-card${selected?' is-selected':''}`} onClick={()=>toggleRank(variant.option_id)} onKeyDown={event=>{
              if(event.key==='ArrowRight'||event.key==='ArrowDown'){event.preventDefault();moveFocus(variant.option_id,1);}
              else if(event.key==='ArrowLeft'||event.key==='ArrowUp'){event.preventDefault();moveFocus(variant.option_id,-1);}
            }}>
              <span className="cloud-variant-stage"><VariantPreview variant={variant} preparing={preparing} pixels={512}/></span>
              <strong>{variant.label}{selected&&<small className="cloud-variant-badge">Rank {rank+1}</small>}</strong>
              {variant.error?<small className="cloud-variant-state">Preview unavailable</small>:!variant.workspace&&!preparing?<small className="cloud-variant-state">Unavailable</small>:variant.mesh_entry?<small>Mesh (STL), not editable CAD</small>:null}
            </button>;
          })}
          <button type="button" role="checkbox" aria-checked={none} disabled={busy} className={`cloud-variant-card cloud-variant-none-card${none?' is-selected':''}`} onClick={chooseNone}>
            <span className="cloud-variant-stage"><Icon name="thumbsDown" size={42}/></span>
            <strong>None of these fit</strong>
            <small>Tell us what was missing</small>
          </button>
        </div>}
        {none&&<div className="cloud-variant-none">
          <label><span>What was missing? <small>optional</small></span><textarea value={comment} disabled={busy} autoFocus placeholder="e.g. proportions are off, missing the holes" onChange={event=>setComment(event.target.value)}/></label>
        </div>}
      </div>:<div className="export-dialog-body">
        <section className="export-browser" aria-label="Destination">
          <div className="cloud-destination" role="radiogroup" aria-label="Destination">
            <label className={`cloud-destination-option${target==='scratch'?' is-selected':''}`}><input type="radio" name="cloud-destination" checked={target==='scratch'} disabled={busy} onChange={()=>setTarget('scratch')}/><span><strong>New untitled model</strong><small>Opens in a new tab. Save it wherever you like.</small></span></label>
            {projectName&&<label className={`cloud-destination-option${target==='project'?' is-selected':''}`}><input type="radio" name="cloud-destination" checked={target==='project'} disabled={busy} onChange={()=>setTarget('project')}/><span><strong>In project {projectName}</strong><small>Creates a model file in the folder you choose.</small></span></label>}
          </div>
          {target==='project'&&<>
            <div className="export-browser-tools"><span>Folder</span></div>
            <div className="export-list">
              <ul className="export-tree" aria-label="Project folders" role="radiogroup">
                <li><div className={`export-row${folder===''?' is-focused':''}`}><span className="cloud-folder-toggle"/><button type="button" className="export-row-main" role="radio" aria-checked={folder===''} onClick={()=>setFolder('')}><Icon name="folder" size={14}/><span className="quick-model-copy"><strong>{projectName}</strong><small>Project root</small></span></button></div>
                  <ul><FolderRows parent="" folders={folders} selected={folder} open={openFolders} toggle={toggleFolder} onSelect={setFolder}/></ul></li>
              </ul>
            </div>
            <label className="cloud-file-name"><span>File name</span><span className="cloud-file-field"><input type="text" value={name} disabled={busy} aria-invalid={!!nameError} onChange={event=>setName(event.target.value)} onKeyDown={event=>{if(event.key==='Enter'){event.preventDefault();create();}}}/><em>.{extension}</em></span></label>
            {nameError&&<p className="export-empty" role="alert">{nameError}</p>}
            {renamed&&<p className="export-empty" role="status">That name is taken. It will be saved as {path.split('/').pop()}.</p>}
          </>}
        </section>
        <aside className="export-preview" aria-label="Chosen model">
          {chosen&&<><div className="export-preview-stage"><VariantPreview variant={chosen} preparing={false} pixels={256}/></div><strong>{chosen.label}</strong><small>{ranking.length>1?`Top choice of ${ranking.length} ranked`:'Top choice'}</small></>}
        </aside>
      </div>}
      <footer>
        {step==='choose'
          ?null
          :<div className="export-formats"><button type="button" disabled={busy} onClick={()=>setStep('choose')}>Back</button></div>}
        <div className="export-actions">
          {failure&&step==='destination'&&!busy&&<span className="export-status export-failure" role="alert" title={failure}>{failure}</span>}
          {busy&&<span className="export-status" role="status">Creating…</span>}
          {step==='choose'
            ?<button type="button" className="primary-button" disabled={busy||(!none&&!chosen)} onClick={()=>{if(none)onNone(comment,feedback());else setStep('destination');}}>{none?'Send feedback':'Continue'}</button>
            :<button type="button" className="primary-button" disabled={!canCreate} onClick={create}><Icon name="sparkles" size={14}/>Create model</button>}
        </div>
      </footer>
    </div>
  </div>,document.body);
}
