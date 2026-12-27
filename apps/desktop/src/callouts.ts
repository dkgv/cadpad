import type {Callout,Entity} from '@cadpad/viewer';

/** One color per mark in a `point_out` call, in order; the chat link shows the same color. */
const COLORS=['#d6246e','#7446d8','#0b7f8f','#c2410c','#3b7a1e','#1d56c9'];
export const calloutColor=(number:number)=>COLORS[(number-1)%COLORS.length];

export const CALLOUT_EVENT='cadpad-callout';
export type CalloutRequest={revision:string;callout:Callout};

/** Reads `<revision>/<n>/<instance>=face:1,face:2&<instance>=part:0`, written by `mark_link` in crates/core/src/views.rs. */
export function parseCallout(target:string):{revision:string;number:number;entities:Entity[]}|undefined{
  const match=target.match(/^([^/]+)\/([1-9]\d?)\/([^/]+)$/);
  if(!match)return undefined;
  try{
    const revision=decodeURIComponent(match[1]),entities:Entity[]=[];
    for(const part of match[3].split('&')){
      const [instance,ids,...rest]=part.split('=');
      if(!instance||!ids||rest.length)return undefined;
      for(const entity_id of ids.split(',')){
        if(!/^(?:part:0|(?:face|edge):\d+)$/.test(entity_id))return undefined;
        entities.push({revision,instance_id:decodeURIComponent(instance),entity_id});
      }
    }
    return {revision,number:Number(match[2]),entities};
  }catch{return undefined;}
}

/** Ask the canvas on screen to show a callout. False when none shows that revision. */
export function requestCallout(detail:CalloutRequest){
  return !window.dispatchEvent(new CustomEvent<CalloutRequest>(CALLOUT_EVENT,{detail,cancelable:true}));
}
