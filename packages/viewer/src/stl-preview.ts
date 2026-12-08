import * as THREE from 'three';

/** Temporary canvas for raw triangles while the committed model is prepared. */
export function stlPreviewViewport(container:HTMLElement,onFrame:()=>void){
  const scene=new THREE.Scene();
  const camera=new THREE.OrthographicCamera();
  const rest=new THREE.Color(0xb7c8d2);
  const dim=new THREE.Color(0x9aafc0);
  const material=new THREE.MeshStandardMaterial({color:0xb7c8d2,roughness:0.65,flatShading:true,side:THREE.DoubleSide});
  const light=new THREE.DirectionalLight(0xffffff,2.5);
  const fill=new THREE.AmbientLight(0xffffff,1.4);
  light.position.set(1,-2,3);
  scene.add(light,fill);
  const bounds=new THREE.Box3();
  const sphere=new THREE.Sphere();
  const meshes:THREE.Mesh[]=[];
  const reduced=typeof matchMedia==='function'&&matchMedia('(prefers-reduced-motion: reduce)').matches;
  let renderer:THREE.WebGLRenderer|undefined;
  let frame:number|undefined,paint:number|undefined;
  let unavailable=false,shown=false;
  function tint(now:number){
    const wave=reduced?0.7:0.5-0.5*Math.cos(now*0.0042);
    material.color.copy(rest).lerp(dim,(1-wave)*0.6);
    light.intensity=1.9+0.6*wave;
    fill.intensity=1.05+0.35*wave;
  }
  function draw(now:number){
    frame=undefined;
    const width=container.clientWidth,height=container.clientHeight;
    if(!renderer||width<1||height<1||bounds.isEmpty())return;
    tint(now);
    bounds.getBoundingSphere(sphere);
    const radius=Math.max(sphere.radius,0.001);
    const aspect=width/height;
    const halfHeight=1.08*radius/Math.min(1,aspect);
    camera.left=-halfHeight*aspect;camera.right=halfHeight*aspect;
    camera.top=halfHeight;camera.bottom=-halfHeight;
    camera.near=radius*0.01;camera.far=radius*6;
    camera.up.set(0,0,1);
    camera.position.copy(sphere.center).addScaledVector(direction,radius*3);
    camera.lookAt(sphere.center);
    camera.updateProjectionMatrix();
    if(renderer.domElement.clientWidth!==width||renderer.domElement.clientHeight!==height){
      renderer.setSize(width,height);
    }
    renderer.render(scene,camera);
    if(!shown){
      shown=true;
      container.style.visibility='visible';
      paint=requestAnimationFrame(()=>{if(!document.hidden)onFrame();});
    }
    if(!reduced&&!document.hidden)schedule();
  }
  const direction=new THREE.Vector3(1,-1,1).normalize();
  const schedule=()=>{if(frame===undefined)frame=requestAnimationFrame(draw);};
  const resume=()=>{if(!document.hidden)schedule();};
  document.addEventListener('visibilitychange',resume);
  const resize=typeof ResizeObserver==='undefined'?undefined:new ResizeObserver(schedule);
  resize?.observe(container);
  function add(chunk:ArrayBuffer){
    if(unavailable)return;
    if(!renderer){
      try{
        renderer=new THREE.WebGLRenderer({alpha:true,antialias:true});
        container.appendChild(renderer.domElement);
      }catch{unavailable=true;return;}
    }
    const geometry=new THREE.BufferGeometry().setAttribute('position',new THREE.BufferAttribute(new Float32Array(chunk),3));
    geometry.computeBoundingBox();
    bounds.union(geometry.boundingBox!);
    const mesh=new THREE.Mesh(geometry,material);
    mesh.frustumCulled=false;
    meshes.push(mesh);
    scene.add(mesh);
    schedule();
  }
  function dispose(){
    document.removeEventListener('visibilitychange',resume);
    resize?.disconnect();
    if(frame!==undefined)cancelAnimationFrame(frame);
    if(paint!==undefined)cancelAnimationFrame(paint);
    container.style.visibility='hidden';
    for(const mesh of meshes)mesh.geometry.dispose();
    material.dispose();
    renderer?.dispose();renderer?.forceContextLoss();renderer?.domElement.remove();
  }
  return {add,dispose};
}
