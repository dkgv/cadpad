import * as THREE from 'three';

/** Turns an orbit about the controls target into an orbit about a picked surface point,
 * by sliding camera and target together after each step. Moving only the target to the
 * point would make the view jump at drag start. */
export class OrbitPivot{
  private pivot:THREE.Vector3|null=null;
  private home=new THREE.Vector3();
  /** Target left by our last correction. Null until the first drag. */
  private settled:THREE.Vector3|null=null;
  private local=new THREE.Vector3();
  private quaternion=new THREE.Quaternion();

  /** The orbit center before corrections moved the target; any other move of the target replaces it. */
  center(target:THREE.Vector3):THREE.Vector3{
    return this.settled&&target.distanceTo(this.settled)<=1e-6?this.home.clone():target.clone();
  }
  begin(camera:THREE.Camera,target:THREE.Vector3,hit:THREE.Vector3|null){
    this.home=this.center(target);this.settled=target.clone();
    this.pivot=(hit??this.home).clone();
    this.remember(camera);
  }
  end(){this.pivot=null;}
  change(camera:THREE.Camera,target:THREE.Vector3){
    if(!this.pivot)return;
    // Pan and zoom keep the rotation: they must stay as the controls made them.
    if(1-Math.abs(camera.quaternion.dot(this.quaternion))<1e-10){this.remember(camera);return;}
    const shift=this.pivot.clone().sub(this.local.clone().applyQuaternion(camera.quaternion)).sub(camera.position);
    if((camera as THREE.OrthographicCamera).isOrthographicCamera){
      // Depth does not change an orthographic picture; holding it keeps the model off the near plane.
      const forward=new THREE.Vector3(0,0,-1).applyQuaternion(camera.quaternion);
      shift.addScaledVector(forward,forward.dot(this.home.clone().sub(target).sub(shift)));
    }
    camera.position.add(shift);target.add(shift);camera.updateMatrixWorld();
    this.settled!.copy(target);
    this.remember(camera);
  }
  private remember(camera:THREE.Camera){
    this.quaternion.copy(camera.quaternion);
    this.local.copy(this.pivot!).sub(camera.position).applyQuaternion(camera.quaternion.clone().invert());
  }
}
