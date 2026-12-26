import * as THREE from 'three';

/** Turns an orbit or zoom about the controls target into one about a picked surface point,
 * by sliding camera and target together after each step. Moving only the target to the
 * point would make the view jump at drag start. */
export class OrbitPivot{
  private pivot:THREE.Vector3|null=null;
  private home=new THREE.Vector3();
  /** Target left by our last correction. Null until the first drag. */
  private settled:THREE.Vector3|null=null;
  private local=new THREE.Vector3();
  private quaternion=new THREE.Quaternion();
  private scale=1;

  get active(){return this.pivot!==null;}

  /** The orbit center before corrections moved the target; any other move of the target replaces it. */
  center(target:THREE.Vector3):THREE.Vector3{
    return this.settled&&target.distanceTo(this.settled)<=1e-6?this.home.clone():target.clone();
  }
  begin(camera:THREE.Camera,target:THREE.Vector3,hit:THREE.Vector3|null){
    this.home=this.center(target);this.settled=target.clone();
    this.pivot=(hit??this.home).clone();
    this.remember(camera,target);
  }
  /** Without a hit, zoom about the orbit center, or the view center once that has left the screen:
   * zooming out about an off-screen point would push the model out of view. */
  beginZoom(camera:THREE.Camera,target:THREE.Vector3,hit:THREE.Vector3|null){
    this.begin(camera,target,hit);
    if(hit)return;
    const screen=this.home.clone().project(camera);
    if(Math.abs(screen.x)>1||Math.abs(screen.y)>1||Math.abs(screen.z)>1)this.pivot!.copy(target);
  }
  end(){this.pivot=null;}
  change(camera:THREE.Camera,target:THREE.Vector3){
    if(!this.pivot)return;
    // Pan and zoom keep the rotation. A pan must stay as the controls made it.
    if(1-Math.abs(camera.quaternion.dot(this.quaternion))<1e-10){
      const ratio=this.viewScale(camera,target)/this.scale;
      if(Math.abs(ratio-1)>1e-9)this.zoom(camera,target,ratio);
      this.remember(camera,target);return;
    }
    const shift=this.pivot.clone().sub(this.local.clone().applyQuaternion(camera.quaternion)).sub(camera.position);
    if((camera as THREE.OrthographicCamera).isOrthographicCamera){
      // Depth does not change an orthographic picture; holding it keeps the model off the near plane.
      const forward=new THREE.Vector3(0,0,-1).applyQuaternion(camera.quaternion);
      shift.addScaledVector(forward,forward.dot(this.home.clone().sub(target).sub(shift)));
    }
    camera.position.add(shift);target.add(shift);camera.updateMatrixWorld();
    this.settled!.copy(target);
    this.remember(camera,target);
  }
  /** The controls scaled the view about the target; slide it so the pivot is what stayed put. */
  private zoom(camera:THREE.Camera,target:THREE.Vector3,ratio:number){
    const shift=this.pivot!.clone().sub(target).multiplyScalar(1-ratio);
    if((camera as THREE.OrthographicCamera).isOrthographicCamera)shift.projectOnPlane(new THREE.Vector3(0,0,-1).applyQuaternion(camera.quaternion));
    camera.position.add(shift);target.add(shift);camera.updateMatrixWorld();
    // Added, not copied, so a pan in the same gesture still replaces the center.
    this.settled!.add(shift);
  }
  /** World size of the view, up to a constant factor. */
  private viewScale(camera:THREE.Camera,target:THREE.Vector3){
    const orthographic=camera as THREE.OrthographicCamera;
    return orthographic.isOrthographicCamera?1/orthographic.zoom:camera.position.distanceTo(target);
  }
  private remember(camera:THREE.Camera,target:THREE.Vector3){
    this.scale=this.viewScale(camera,target);
    this.quaternion.copy(camera.quaternion);
    this.local.copy(this.pivot!).sub(camera.position).applyQuaternion(camera.quaternion.clone().invert());
  }
}
