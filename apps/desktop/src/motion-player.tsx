import {useEffect,useLayoutEffect,useState,type RefObject} from 'react';
import type {CadViewport} from '@cadpad/viewer';
import type {ShownMotion} from './motion-links';
import {Icon} from './ui';

/** Plays a movement in the canvas. The parts return to their real place when it goes away. */
export function MotionPlayer({shown,viewer,onClose}:{shown:ShownMotion;viewer:RefObject<CadViewport|null>;onClose:()=>void}){
  const {plan}=shown;
  const [time,setTime]=useState(0),[playing,setPlaying]=useState(shown.autoplay);
  const ended=time>=plan.duration_s;
  useLayoutEffect(()=>{viewer.current?.showMotion(plan,time);},[plan,time]);
  useLayoutEffect(()=>()=>{viewer.current?.showMotion(null);},[]);
  useEffect(()=>{
    if(!playing)return;
    let previous:number|null=null,frame=0;
    const tick=(now:number)=>{
      const passed=previous===null?0:Math.min(.1,(now-previous)/1000);previous=now;
      setTime(value=>Math.min(plan.duration_s,value+passed));
      frame=requestAnimationFrame(tick);
    };
    frame=requestAnimationFrame(tick);
    return()=>cancelAnimationFrame(frame);
  },[playing,plan]);
  useEffect(()=>{if(ended)setPlaying(false);},[ended]);
  const found=plan.steps.findIndex(step=>time<step.end_s),index=found<0?plan.steps.length-1:found;
  const label=plan.steps[index].label;
  const toggle=()=>{if(playing){setPlaying(false);return;}if(ended)setTime(0);setPlaying(true);};
  return <div className="review-banner callout-banner motion-banner" role="group" aria-label={`Movement: ${plan.title}`}>
    <button type="button" className="motion-play" onClick={toggle} aria-label={playing?'Pause':ended?'Play again':'Play'} title={playing?'Pause':ended?'Play again':'Play'}><Icon name={playing?'pause':'play'} size={14}/></button>
    <span className="motion-step" title={plan.title}>{label}</span>
    {plan.steps.length>1&&<span className="motion-count">{index+1}/{plan.steps.length}</span>}
    <input type="range" min={0} max={plan.duration_s} step={.01} value={time} aria-label="Position in the movement" aria-valuetext={`${label}, ${time.toFixed(1)} of ${plan.duration_s.toFixed(1)} seconds`} onChange={event=>{setPlaying(false);setTime(Number(event.target.value));}}/>
    {plan.assumed&&<span className="motion-assumed" title="The model doesn’t define this movement. It is how the assistant understands it, and contact between parts isn’t checked.">Assumed movement</span>}
    <button type="button" className="close-motion" onClick={onClose} title="Put the parts back (Esc)">Close</button>
  </div>;
}
