import type {Inspection} from '@cadpad/viewer';
import {fromMm,unitSymbol,useLengthUnit} from './units';

export type IconName='chat'|'search'|'trash'|'cube'|'model'|'viewIso'|'viewFront'|'viewTop'|'viewRight'|'sparkles'|'measure'|'dimensions'|'ruler'|'grid'|'seeThrough'|'motion'|'play'|'pause'|'settings'|'undo'|'export'|'save'|'eye'|'eyeOff'|'fit'|'chevron'|'close'|'arrowUp'|'plus'|'extrude'|'sliders'|'keyboard'|'tests'|'folder'|'file'|'import'|'physics'|'history'|'edit'|'splitRight'|'splitDown'|'chain'|'image'|'scope'|'isolate'|'thumbsUp'|'thumbsDown'|'user'|'fork';
const cameraCube=['M12 2.5 22 8v9L12 22.5 2 17V8Z','M2 8l10 5.5L22 8','M12 13.5v9'];
const cameraFaces:Partial<Record<IconName,string>>={
  viewIso:'M12 2.5 22 8v9L12 22.5 2 17V8Z',
  viewFront:'M2 8l10 5.5v9L2 17Z',
  viewTop:'M12 2.5 22 8l-10 5.5L2 8Z',
  viewRight:'M12 13.5 22 8v9l-10 5.5Z'
};
const paths:Record<IconName,string[]>={
  chat:['M21 15a3 3 0 0 1-3 3H8l-5 4V6a3 3 0 0 1 3-3h12a3 3 0 0 1 3 3Z'],
  search:['M21 21l-5-5','M18 10a8 8 0 1 1-16 0 8 8 0 0 1 16 0'],
  scope:['M12 5a7 7 0 1 0 0 14 7 7 0 0 0 0-14','M12 2v3','M12 19v3','M2 12h3','M19 12h3','M12 12h.01'],
  // A single cube inside a ring: isolate one part, distinct from the crosshair scope.
  isolate:['M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17','M12 8l3.5 2v4L12 16l-3.5-2v-4Z'],
  trash:['M4 7h16','M10 4h4','M6 7l1 13h10l1-13','M10 11v6','M14 11v6'],
  splitRight:['M3 4h18v16H3Z','M12 4v16'],
  splitDown:['M3 4h18v16H3Z','M3 12h18'],
  cube:['M12 3 3 8v9l9 5 9-5V8Z','m3 8 9 5 9-5','M12 13v9','m7.5 5.5 9 5'],
  // A model groups parts: three stacked boxes, distinct from the single-part cube.
  model:['M2.97 12.92A2 2 0 0 0 2 14.63v3.24a2 2 0 0 0 .97 1.71l3 1.8a2 2 0 0 0 2.06 0L12 19v-5.5l-5-3-4.03 2.42Z','m7 16.5-4.74-2.85','m7 16.5 5-3','M7 16.5v5.17','M12 13.5V19l3.97 2.38a2 2 0 0 0 2.06 0l3-1.8a2 2 0 0 0 .97-1.71v-3.24a2 2 0 0 0-.97-1.71L17 10.5l-5 3Z','m17 16.5-5-3','m17 16.5 4.74-2.85','M17 16.5v5.17','M7.97 4.42A2 2 0 0 0 7 6.13v4.37l5 3 5-3V6.13a2 2 0 0 0-.97-1.71l-3-1.8a2 2 0 0 0-2.06 0l-3 1.8Z','M12 8 7.26 5.15','m12 8 4.74-2.85','M12 13.5V8'],
  // A consistent cube silhouette, with the requested viewing face highlighted.
  viewIso:cameraCube,viewFront:cameraCube,viewTop:cameraCube,viewRight:cameraCube,
  sparkles:['m12 3 2.3 6.7L21 12l-6.7 2.3L12 21l-2.3-6.7L3 12l6.7-2.3Z','m20 2 .6 1.4L22 4l-1.4.6L20 6l-.6-1.4L18 4l1.4-.6Z'],
  measure:['m4 16 12-12 4 4L8 20Z','m8 12 2 2','m12 8 2 2','m6 14 2 2'],
  // Isometric width, depth, and height. The cube icon is already the model mark beside this button.
  dimensions:['M12 14V4.5','M14.2 7.2 12 4.5 9.8 7.2','M12 14 4.5 18','M5.9 14.8 4.5 18 7.9 18.6','M12 14 19.5 18','M16.1 18.6 19.5 18 18.1 14.8'],
  ruler:['M3 9h18v6H3Z','M7 9v2.5','M11 9v3.5','M15 9v2.5','M19 9v3.5'],
  grid:['M3 3h18v18H3Z','M3 9h18','M3 15h18','M9 3v18','M15 3v18'],
  seeThrough:['M4 4h11v11H4Z','M9 9h11v11H9Z'],
  motion:['M2 21h6','M5 19v2','M7 17a2 2 0 1 0-4 0 2 2 0 0 0 4 0','M14 6a2 2 0 1 0-4 0 2 2 0 0 0 4 0','M21 11a2 2 0 1 0-4 0 2 2 0 0 0 4 0','m6.1 15.3 4.8-7.6','m13.7 7.2 3.6 2.6','M19 13v4m-2 0h4'],
  play:['M7 4.5v15l12-7.5Z'],pause:['M8.5 5v14','M15.5 5v14'],
  settings:['M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8','m10 3-.5 2-2 1L5.5 5 3 9l1.5 1.5v3L3 15l2.5 4 2-1 2 1 .5 2h5l.5-2 2-1 2 1 2.5-4-1.5-1.5v-3L22 9l-2.5-4-2 1-2-1L15 3Z'],
  undo:['M4 9h10a6 6 0 0 1 0 12h-3','m8 5-4 4 4 4'],
  fork:['M6 3v12','M9 18a3 3 0 1 0-6 0 3 3 0 0 0 6 0','M21 6a3 3 0 1 0-6 0 3 3 0 0 0 6 0','M18 9a9 9 0 0 1-9 9'],
  folder:['M3 7V4h6l2 3h10v13H3Z'],
  file:['M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9Z','M14 3v6h6'],
  import:['M12 3v12','m8 11 4 4 4-4','M5 15v6h14v-6'],
  export:['M12 15V3','m8 7 4-4 4 4','M5 13v7h14v-7'],
  save:['M5 3h12l4 4v14H3V3Z','M7 3v6h10V3','M7 21v-8h10v8'],
  eye:['M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z','M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6'],
  eyeOff:['m3 3 18 18','M10 5c7-2 12 7 12 7a19 19 0 0 1-4 4','M6 6a21 21 0 0 0-4 6s4 7 10 7a12 12 0 0 0 5-1','m10 10 4 4'],
  fit:['M8 3H3v5','M16 3h5v5','M21 16v5h-5','M8 21H3v-5'],
  chevron:['m8 5 7 7-7 7'],close:['m6 6 12 12','M18 6 6 18'],arrowUp:['M12 19V5','m6 11 6-6 6 6'],plus:['M12 5v14','M5 12h14'],
  // A flat profile pulled upwards.
  extrude:['m12 11 8 4-8 4-8-4Z','M12 11V3','m9 6 3-3 3 3'],
  edit:['m15 4 5 5','M4 16 16 4a2.1 2.1 0 0 1 3 3L7 19l-4 1Z'],
  history:['M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.7 2.7L3 8','M3 3v5h5','M12 7v5l3 2'],
  physics:['M10 7a3 3 0 1 0-6 0 3 3 0 0 0 6 0','M17 3v13','m13 12 4 4 4-4','M3 21h18'],
  tests:['M9 5H6a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-3','M9 2h6v5H9Z','m8 14 3 3 5-6'],
  image:['M3 5h18v14H3Z','M10 9.5a1.5 1.5 0 1 0-3 0 1.5 1.5 0 0 0 3 0','m21 15-5-5-11 9'],
  chain:['M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71','M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71'],
  sliders:['M4 6h5m4 0h7','M4 12h9m4 0h3','M4 18h2m4 0h10','M9 3v6','M13 9v6','M6 15v6'],
  keyboard:['M2 6h20v12H2Z','M6 10h.01','M10 10h.01','M14 10h.01','M18 10h.01','M7 14h10'],
  thumbsUp:['M7 10v11H4V10Z','M7 10l4-7a2 2 0 0 1 3 2l-1 5h5a2 2 0 0 1 2 2.4l-1.5 7A2 2 0 0 1 16.5 21H7'],
  thumbsDown:['M17 14V3h3v11Z','M17 14l-4 7a2 2 0 0 1-3-2l1-5H6a2 2 0 0 1-2-2.4l1.5-7A2 2 0 0 1 7.5 3H17'],
  user:['M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8','M4 21a8 8 0 0 1 16 0']
};
export function Icon({name,size=18}:{name:IconName;size?:number}){
  return <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{cameraFaces[name]&&<path d={cameraFaces[name]} fill="currentColor" fillOpacity={name==='viewIso'?0.1:0.24} stroke="none"/>}{paths[name].map((d,i)=><path key={i} d={d}/>)}</svg>;
}
export function humanLabel(value:string){return value.replaceAll('_',' ').replace(/^./,s=>s.toUpperCase());}
export function errorSummary(value:string){
  try{const data=JSON.parse(value);const message=data?.message||data?.error?.message;return typeof message==='string'?message:'This action could not be completed.';}catch{return value;}
}
/** User-facing text for a caught value; JSON.stringify drops an Error's message. */
export function errorText(error:unknown){return error instanceof Error?error.message:errorSummary(typeof error==='string'?error:JSON.stringify(error));}
export function ModelOpening({title}:{title?:string}={}){
  return <div className="model-opening" role="status" aria-label={title?`Opening ${title}`:undefined}><span className="model-opening-spinner" aria-hidden="true"/><strong>Opening model…</strong></div>;
}
/** Replaces the opening spinner when a model could not be opened or built. */
export function ModelOpenFailure({title,message,onRetry}:{title?:string;message:string;onRetry:()=>void}){
  return <div className="model-opening model-open-failure" role="alert" aria-label={title?`${title} could not be built`:undefined}><strong>This model couldn’t be built</strong><p>{message}</p><button onClick={onRetry}>Retry</button></div>;
}
export function PropertySummary({inspection}:{inspection:Inspection|null}){
  const unit=useLengthUnit();
  if(!inspection)return <p className="muted">Reading geometry…</p>;
  const entity=(inspection.entities?.[0]||{}) as unknown as Record<string,unknown>;
  const fields=[['volume','Volume',3],['area','Surface area',2],['length','Length',1],['radius','Radius',1]] as const;
  const bounds=entity.bounds as {size?:number[]}|undefined;
  const type=entity.surface_type||entity.curve_type||entity.kind;
  const format=(n:number,power:1|2|3=1)=>fromMm(n,unit,power).toLocaleString(undefined,{maximumFractionDigits:unit==='in'?5:4});
  const dimensions=bounds?.size?.map(value=>format(value))??[];
  const measurements=fields.flatMap(([key,label,power])=>{
    const value=entity[key];
    return typeof value==='number'?[{key,label,value:format(value,power),symbol:unitSymbol(unit,power)}]:[];
  });
  return <div className="property-grid">
    {dimensions.length>0&&<dl className={dimensions.some(value=>value.length>6)?'inspect-dimensions stacked':'inspect-dimensions'} aria-label="Bounding dimensions">
      {dimensions.map((value,index)=><div key={index}>
        <dt>{['Width','Depth','Height'][index]}</dt>
        <dd>{value} <small>{unitSymbol(unit)}</small></dd>
      </div>)}
    </dl>}
    {(typeof type==='string'||measurements.length>0)&&<dl className="inspect-measurements">
      {typeof type==='string'&&<div><dt>Geometry</dt><dd>{humanLabel(type.toLowerCase())}</dd></div>}
      {measurements.map(({key,label,value,symbol})=><div key={key}>
        <dt>{label}</dt><dd>{value} <small>{symbol}</small></dd>
      </div>)}
    </dl>}
  </div>;
}
