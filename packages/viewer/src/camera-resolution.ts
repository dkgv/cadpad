/** The part of the renderer this needs. */
export interface PixelRatioTarget {getPixelRatio():number;setPixelRatio(ratio:number):void}

/** A camera frame asked for this long before it ran was held up, usually by a busy GPU. */
export const LATE_FRAME_MS=34;
/** After a late frame, later camera moves start at the lower resolution for this long. */
export const BUSY_MS=10_000;
/** The view sharpens again once the camera has been still for this long. */
export const SETTLE_MS=160;

/** Draws at one pixel per point while the camera moves on a machine that cannot keep up,
 * such as when another app is using the GPU. Machines that keep up always draw in full. */
export class CameraResolution {
  private busyUntil=-Infinity;
  private full:number|null=null;
  private timer:ReturnType<typeof setTimeout>|undefined;
  private readonly target:()=>PixelRatioTarget;
  private readonly redraw:()=>void;
  constructor(target:()=>PixelRatioTarget,redraw:()=>void){this.target=target;this.redraw=redraw;}
  /** Call right before drawing a camera frame, with the time it was asked for. */
  frame(queued:number,now:number){
    if(now-queued>LATE_FRAME_MS)this.busyUntil=now+BUSY_MS;
    if(this.full===null){
      if(now>=this.busyUntil)return;
      const target=this.target(),ratio=target.getPixelRatio();
      if(ratio<=1)return;
      this.full=ratio;target.setPixelRatio(1);
    }
    clearTimeout(this.timer);
    this.timer=setTimeout(()=>{if(this.restore())this.redraw();},SETTLE_MS);
  }
  /** Return to full resolution. The caller draws; true when the canvas was cleared by the change. */
  restore(){
    clearTimeout(this.timer);
    if(this.full===null)return false;
    const full=this.full;this.full=null;this.target().setPixelRatio(full);
    return true;
  }
}
