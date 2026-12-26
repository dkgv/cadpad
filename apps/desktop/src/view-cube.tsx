import React,{useEffect,useRef} from 'react';
import {axisAnchor,axisHead,axisLabelPoint,axisRayTransform,axisNeedsFlip,cameraToCssMatrix,cubeAxes} from './view-cube-math';

export type ViewCubeDirection='iso'|'front'|'rear'|'top'|'bottom'|'left'|'right'|[number,number,number];
export {cameraToCssMatrix} from './view-cube-math';

type FaceDirection=Exclude<ViewCubeDirection,unknown[]|'iso'>;
const faces:[FaceDirection,string][]=[
  ['front','Front'],
  ['rear','Back'],
  ['right','Right'],
  ['left','Left'],
  ['top','Top'],
  ['bottom','Bottom']
];

// Screen-right and screen-down axes on each face, expressed in Z-up world space.
const axes:Record<FaceDirection,[[number,number,number],[number,number,number],[number,number,number]]>={
  front:[[0,-1,0],[1,0,0],[0,0,-1]],rear:[[0,1,0],[-1,0,0],[0,0,-1]],
  right:[[1,0,0],[0,1,0],[0,0,-1]],left:[[-1,0,0],[0,-1,0],[0,0,-1]],
  top:[[0,0,1],[1,0,0],[0,-1,0]],bottom:[[0,0,-1],[1,0,0],[0,1,0]],
};
export function cubeTarget(face:FaceDirection,column:number,row:number):[number,number,number]{
  const [normal,right,down]=axes[face];
  return normal.map((value,index)=>value+column*right[index]+row*down[index]) as [number,number,number];
}
function targetLabel([x,y,z]:[number,number,number]){
  return [z>0?'Top':z<0?'Bottom':'',y<0?'Front':y>0?'Back':'',x>0?'Right':x<0?'Left':''].filter(Boolean).join(' ');
}

type Props={
  getQuaternion:()=>[number,number,number,number]|null;
  onView:(direction:ViewCubeDirection)=>void;
};

const axisNames=['x','y','z'] as const;
function place(step:readonly number[],scale:string){
  const term=(value:number)=>value?`calc(${scale} * ${value})`:'0px';
  return `translate3d(${term(step[0])}, ${term(step[1])}, ${term(step[2])})`;
}

export function ViewCube({getQuaternion,onView}:Props){
  const orient=useRef<HTMLDivElement>(null);
  const axes=useRef<HTMLDivElement>(null);
  const rays=useRef<Record<(typeof axisNames)[number],HTMLElement|null>>({x:null,y:null,z:null});
  const heads=useRef<Record<(typeof axisNames)[number],SVGPolygonElement|null>>({x:null,y:null,z:null});
  const labelFaces=useRef<Record<(typeof axisNames)[number],HTMLSpanElement|null>>({x:null,y:null,z:null});
  const readQuaternion=useRef(getQuaternion);
  readQuaternion.current=getQuaternion;

  useEffect(()=>{
    let frame=0,cube:number|null=null,drawn:readonly number[]|null=null;
    // Only the window size changes --cube (a media query). Reading it every
    // frame forces a style recalculation of the whole page.
    const resized=()=>{cube=null;drawn=null;};
    const tick=()=>{
      const quaternion=readQuaternion.current();
      // Writing an unchanged pose still makes the system recomposite the window.
      if(quaternion&&!(drawn&&quaternion.every((value,index)=>value===drawn![index]))){
        drawn=quaternion;
        if(cube===null){
          const measured=orient.current&&typeof getComputedStyle==='function'?Number.parseFloat(getComputedStyle(orient.current).getPropertyValue('--cube')):48;
          cube=Number.isFinite(measured)?measured:48;
        }
        if(orient.current)orient.current.style.transform=cameraToCssMatrix(...quaternion);
        const anchor=axisAnchor(...quaternion,cube);
        if(axes.current)axes.current.style.transform=place(anchor,'(var(--cube-half) + var(--axis-out))');
        for(const name of axisNames){
          const step=cubeAxes[name].step;
          const ray=rays.current[name];
          if(ray)ray.style.transform=axisRayTransform(cubeAxes[name].turn,axisNeedsFlip(anchor,step));
          const head=heads.current[name];
          if(head){
            const pose=axisHead(...quaternion,step,cube,anchor);
            head.setAttribute('points',pose.points);
          }
          const label=labelFaces.current[name];
          if(!label)continue;
          const [x,y]=axisLabelPoint(...quaternion,step,cube,anchor);
          label.style.transform=`translate(calc(-50% + ${x}px), calc(-50% + ${y}px))`;
        }
      }
      frame=requestAnimationFrame(tick);
    };
    window.addEventListener('resize',resized);
    frame=requestAnimationFrame(tick);
    return()=>{window.removeEventListener('resize',resized);cancelAnimationFrame(frame);};
  },[]);

  return <div className="view-cube" role="group" aria-label="View orientation" onPointerDown={event=>event.stopPropagation()}>
    <div className="view-cube-stage">
      <div className="view-cube-orient" ref={orient}>
        <div className="view-cube-geom">
          {faces.map(([direction,label])=>(
            <div key={direction} className={`view-cube-face view-cube-face-${direction}`}>
              {[-1,0,1].flatMap(row=>[-1,0,1].map(column=>{
                const center=row===0&&column===0,target=cubeTarget(direction,column,row);
                const title=`${center?label:targetLabel(target)} view`;
                return <button key={`${row}:${column}`} type="button" className={`view-cube-target ${center?'face':row&&column?'corner':'edge'}`} style={row&&column?{transform:`translate(${column*50}%, ${row*50}%)`,borderRadius: '50%',zIndex:2}:undefined} aria-label={title} title={title} onClick={()=>onView(center?direction:target)}>{center?label:null}</button>;
              }))}
            </div>
          ))}
          <div className="view-cube-axes" aria-hidden="true" ref={axes} style={{transform:place(cubeAxes.corner,'(var(--cube-half) + var(--axis-out))')}}>
            {axisNames.map(name=>{
              const axis=cubeAxes[name];
              const turn=axisRayTransform(axis.turn);
              return <div key={name} className={`view-cube-axis view-cube-axis-${name}`}>
                <span className="ray" ref={node=>{rays.current[name]=node;}} style={turn?{transform:turn}:undefined}>
                  <span className="shaft"/><span className="shaft cross"/>
                </span>
              </div>;
            })}
          </div>
        </div>
      </div>
    </div>
    <div className="view-cube-axis-labels" aria-hidden="true">
      <svg className="view-cube-axis-heads" width="100" height="100" viewBox="-50 -50 100 100" aria-hidden="true">
        {axisNames.map(name=><polygon key={name} className={`view-cube-axis-head view-cube-axis-${name}`} ref={node=>{heads.current[name]=node;}}/>)}
      </svg>
      {axisNames.map(name=><span key={name} className={`view-cube-axis-label view-cube-axis-${name}`} ref={node=>{labelFaces.current[name]=node;}}>{name}</span>)}
    </div>
  </div>;
}
