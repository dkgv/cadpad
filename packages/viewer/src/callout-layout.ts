/** A label for one callout: where it points, and the size of its tag, in canvas pixels. */
export interface CalloutRequest {x:number;y:number;w:number;h:number}
/** Center x and top y of the tag, and the length of the stem from the tag down to the point. */
export interface CalloutPlacement {x:number;y:number;stem:number}

const LIFT=22,GAP=4;
/** Put each tag above its point, raising it past tags already placed so none overlap. */
export function placeCallouts(requests:CalloutRequest[],width:number):CalloutPlacement[]{
  const placed:{left:number;right:number;top:number;bottom:number}[]=[];
  const out:CalloutPlacement[]=new Array(requests.length);
  // The highest point goes first, so tags stack upward away from the points below.
  const order=requests.map((_,index)=>index).sort((a,b)=>requests[a].y-requests[b].y||a-b);
  for(const index of order){
    const {x,y,w,h}=requests[index];
    const center=Math.max(w/2+GAP,Math.min(width-w/2-GAP,x)),left=center-w/2,right=center+w/2;
    let top=y-LIFT-h;
    for(;;){
      const hit=placed.find(box=>left<box.right+GAP&&right>box.left-GAP&&top<box.bottom+GAP&&top+h>box.top-GAP);
      if(!hit)break;
      top=hit.top-GAP-h;
    }
    // Keep the tag readable at the top edge, even when it then covers its point.
    top=Math.max(GAP,top);
    placed.push({left,right,top,bottom:top+h});
    out[index]={x:center,y:top,stem:Math.max(0,y-top-h)};
  }
  return out;
}
