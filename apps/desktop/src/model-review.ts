import type {ReviewPart,ReviewSnapshot,SceneModel} from '@cadpad/viewer';
import {fromMm,type LengthUnit} from './units';

type Loader=(handle:string)=>Promise<ArrayBuffer>;
export async function captureSurfaces(workspace:string,revision:string,model:SceneModel,load:Loader):Promise<ReviewSnapshot>{
  const parts=await Promise.all(model.parts.map(async(part):Promise<ReviewPart|null>=>{
    const {vertices,triangles}=part.mesh.buffers;
    if(!vertices||!triangles)return null;
    const [v,t]=await Promise.all([load(vertices.handle),load(triangles.handle)]);
    if(v.byteLength!==vertices.bytes||t.byteLength!==triangles.bytes||v.byteLength%12||t.byteLength%12)throw new Error('Invalid mesh artifact');
    return {instance_id:part.instance_id,name:part.name,position:part.position,volume:part.volume,vertices:new Float32Array(v),triangles:new Uint32Array(t)};
  }));
  return {workspace,revision,parts:parts.filter((part):part is ReviewPart=>!!part)};
}

/** Signed volume change of a cubic-millimetre model, in the display unit. */
export function volumeChange(before:number|null,after:number|null,unit:LengthUnit='mm'){
  if(before==null||after==null)return null;
  const delta=after-before;
  if(Math.abs(delta)<1e-6)return 'Volume unchanged';
  const sign=delta>0?'+':'−',size=Math.abs(delta);
  if(unit==='in'){const cubic=fromMm(size,'in',3);return `Volume ${sign}${cubic.toFixed(cubic>=10?1:cubic>=0.01?3:5)} in³`;}
  const text=size>=1000?`${(size/1000).toFixed(size>=100_000?0:1)} cm³`:`${size.toFixed(size>=10?0:1)} mm³`;
  return `Volume ${sign}${text}`;
}
