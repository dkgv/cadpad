/**
 * Quick open for native projects (U05). Finds a model file, folder, named model or
 * output, export or import by fuzzy match and reveals it in the Models tree.
 */
import React,{useEffect,useId,useMemo,useRef,useState} from 'react';
import {createPortal} from 'react-dom';
import {Icon} from './ui';
import {buildNativeCatalog,nativeQuickOpenRows,rankNativeQuickOpen,type NativeCatalogMock,type NativeQuickOpenRow} from './native-catalog';

const KIND_LABEL:Record<NativeQuickOpenRow['kind'],string>={
  folder:'folder',modelFile:'model file',model:'model',part:'part',output:'output',export:'exported',olderExports:'Exports',import:'imported',legacy:'legacy Python model',
};

const opensModel=(row:NativeQuickOpenRow)=>row.kind==='model'||row.kind==='output'||row.kind==='modelFile'||row.kind==='part';

export function NativeQuickOpen({mock,open,disabled,active,onClose,onOpen,onReveal}:{
  mock:NativeCatalogMock;open:boolean;disabled?:boolean;active?:{file:string;entry:string}|null;
  onClose:()=>void;onOpen:(file:string,entry:string)=>void;onReveal:(rowId:string)=>void;
}){
  const [query,setQuery]=useState('');
  const [highlight,setHighlight]=useState(0);
  const popup=useRef<HTMLDivElement>(null),input=useRef<HTMLInputElement>(null);
  const close=useRef(onClose);close.current=onClose;
  const id=useId();
  const roots=useMemo(()=>buildNativeCatalog(mock),[mock]);
  const rows=useMemo(()=>nativeQuickOpenRows(roots),[roots]);
  const matches=useMemo(()=>rankNativeQuickOpen(rows,query).slice(0,60),[rows,query]);
  useEffect(()=>{if(open){setQuery('');setHighlight(0);}},[open]);
  useEffect(()=>{if(open)setHighlight(0);},[query,open]);
  useEffect(()=>{
    if(!open)return;
    input.current?.focus();
    const outside=(event:PointerEvent)=>{if(!popup.current?.contains(event.target as Node))close.current();};
    const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();event.stopPropagation();close.current();}};
    document.addEventListener('pointerdown',outside,true);document.addEventListener('keydown',escape,true);
    return()=>{document.removeEventListener('pointerdown',outside,true);document.removeEventListener('keydown',escape,true);};
  },[open]);
  function choose(row:NativeQuickOpenRow|undefined){
    if(!row||disabled)return;
    if(opensModel(row)&&row.kind!=='modelFile')onOpen(row.file,row.entry);
    onReveal(row.owner??row.id);
    close.current();
  }
  if(!open)return null;
  return createPortal(<div className="quick-model-backdrop" role="presentation">
    <div ref={popup} id={id} role="dialog" aria-label="Quick open in project" className="quick-model-popover" onKeyDown={event=>{
      if(event.key==='ArrowDown'||event.key==='ArrowUp'){
        event.preventDefault();
        setHighlight(current=>matches.length?(current+(event.key==='ArrowDown'?1:-1)+matches.length)%matches.length:0);
        input.current?.focus();
      }else if(event.key==='Enter'&&event.target===input.current){
        event.preventDefault();choose(matches[highlight]);
      }
    }}>
      <div className="quick-model-search"><Icon name="search" size={18}/>
        <input ref={input} type="search" autoCorrect="off" autoComplete="off" autoCapitalize="off" spellCheck={false}
          aria-label="Search native project" placeholder="Go to model, output or folder…" value={query}
          onChange={event=>setQuery(event.target.value)} role="combobox" aria-autocomplete="list" aria-expanded="true"
          aria-controls={`${id}-results`} aria-activedescendant={matches[highlight]?`${id}-option-${highlight}`:undefined}/>
      </div>
      <div className="quick-model-results" role="listbox" id={`${id}-results`} aria-label="Native project entries" aria-busy={!!disabled}>
        {matches.map((row,index)=>{
          const current=row.kind!=='part'&&!!active&&active.file===row.file&&active.entry===row.entry;
          return <button key={row.id} id={`${id}-option-${index}`} data-result-index={index} type="button" role="option" aria-selected={current}
            disabled={disabled} className={`quick-model-row ${index===highlight?'highlighted':''}`} title={`${row.detail} · ${KIND_LABEL[row.kind]}`}
            onPointerMove={()=>setHighlight(index)} onClick={()=>choose(row)}>
            <span className="quick-model-copy"><strong>{row.label}</strong><small>{row.detail}</small></span>
            <span className="quick-model-kind">{KIND_LABEL[row.kind]}</span>
            {current&&<span className="quick-model-current">Open</span>}
          </button>;
        })}
        {!matches.length&&<p className="quick-model-empty" role="status">{query.trim()?'No matching models.':'No models in this project.'}</p>}
      </div>
    </div>
  </div>,document.body);
}
