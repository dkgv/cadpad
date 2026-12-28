import type {MotionPlan} from '@cadpad/viewer';

/** `cadpad:motion/<id>` links in replies replay a movement from `show_motion`. */
export const MOTION_EVENT='cadpad-motion';
export type MotionRequest={id:string;label:string};
/** What the user can play on the open model, from `list_motions`. */
export type MotionList={workspace_id:string;revision:string;motions:{id:string;title:string;source:'saved'|'joint'}[]};
/** `run` tells a new play of the same plan from the one on screen. */
export type ShownMotion={plan:MotionPlan;run:number;autoplay:boolean};

/** Ask the canvas on screen to play a movement. False when no model is on screen. */
export function requestMotion(detail:MotionRequest){
  return !window.dispatchEvent(new CustomEvent<MotionRequest>(MOTION_EVENT,{detail,cancelable:true}));
}
