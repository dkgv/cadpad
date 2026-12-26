import {invoke} from '@tauri-apps/api/core';
import {CadViewport,type MotionSnapshot} from '@cadpad/viewer';
import type {Project} from './app';
import {meshBytes,noteMeshBytes,reclaimHiddenMeshes,releaseMesh,trackMesh} from './mesh-residency';
import {lengthUnit} from './units';

export type CaptureRequest={
  workspace_id:string;revision:string;
  arguments:Parameters<CadViewport['capture']>[0]&{motion?:MotionSnapshot};
};

/** Several angles of one model usually arrive together; keep its scene this long after the last one. */
const IDLE_MS=30_000;
const failure=(code:string,message:string)=>Object.assign(new Error(message),{code});

/** Draws captures of models that no canvas pane has loaded, without changing what the user sees. */
export class OffscreenCapture{
  private container:HTMLElement|null=null;
  private viewport:CadViewport|null=null;
  private graphicsLost=false;
  private disposed=false;
  private idle:ReturnType<typeof setTimeout>|undefined;
  private queue:Promise<unknown>=Promise.resolve();

  /** One viewer serves every request, so captures run one at a time. */
  capture(request:CaptureRequest):Promise<ReturnType<CadViewport['capture']>>{
    const result=this.queue.then(()=>this.draw(request));
    this.queue=result.catch(()=>{});
    return result;
  }

  dispose(){this.disposed=true;this.release();}

  private async draw({workspace_id:workspace,revision,arguments:options}:CaptureRequest){
    if(this.disposed)throw failure('APP_UNAVAILABLE','The Cadpad window closed');
    clearTimeout(this.idle);
    try{
      const viewport=this.open(options?.width??1024,options?.height??768);
      if(!viewport.hasScene(workspace,revision))await this.load(viewport,workspace,revision);
      if(options?.motion)viewport.setMotion(options.motion);
      return viewport.capture(options);
    }finally{
      if(!this.disposed)this.idle=setTimeout(()=>this.release(),IDLE_MS);
    }
  }

  private async load(viewport:CadViewport,workspace:string,revision:string){
    const project=await invoke<Project>('project',{workspace});
    if(project.revision!==revision)throw failure('STALE_ENTITY','The requested revision is no longer current');
    if(project.display_error)throw failure('VIEW_NOT_READY',project.display_error.message);
    if(!project.model.parts.length)throw failure('VIEW_NOT_READY','The requested revision has no geometry yet. Build it, then retry.');
    // The project reply can arrive after the window closed.
    if(this.viewport!==viewport)throw failure('APP_UNAVAILABLE','The Cadpad window closed');
    const bytes=meshBytes(project.model);
    noteMeshBytes(viewport,0);
    reclaimHiddenMeshes(bytes,viewport);
    await viewport.load(project.model,revision,handle=>invoke<ArrayBuffer>('artifact',{workspace,revision,handle}),workspace);
    if(!viewport.hasScene(workspace,revision))throw failure('VIEW_NOT_READY','The requested model could not be drawn. Retry the capture.');
    noteMeshBytes(viewport,bytes);
  }

  private open(width:number,height:number){
    if(this.graphicsLost)this.release();
    if(!this.container){
      this.container=document.createElement('div');
      this.container.className='offscreen-capture';
      this.container.inert=true;
      this.container.setAttribute('aria-hidden','true');
      // Dimension labels are measured from layout, so this must not be display:none.
      this.container.style.cssText='position:fixed;left:-10000px;top:0;overflow:hidden;pointer-events:none';
      document.body.append(this.container);
    }
    this.container.style.width=`${width}px`;this.container.style.height=`${height}px`;
    if(!this.viewport){
      this.graphicsLost=false;
      try{this.viewport=new CadViewport(this.container,()=>{},()=>{},state=>{if(state==='lost')this.graphicsLost=true;});}
      catch(error){this.release();throw error;}
      trackMesh(this.viewport,false);
    }
    this.viewport.setLengthUnit(lengthUnit());
    return this.viewport;
  }

  /** Drop the scene and its WebGL context; browsers allow only a few contexts at once. */
  private release(){
    clearTimeout(this.idle);
    const viewport=this.viewport;
    this.viewport=null;
    if(viewport){releaseMesh(viewport);viewport.dispose();}
    this.container?.remove();this.container=null;
  }
}
