import * as THREE from 'three';
import {OrbitControls} from 'three/examples/jsm/controls/OrbitControls.js';

type Vec3=[number,number,number];
export type PlacedPose={rotation:[number,number,number,number];translation:Vec3};
/** `focus`: the part Focus zooms to when there is no contact marker. */
export type PlacedReplaySide={positions:Float32Array;indices?:Uint32Array;pose:PlacedPose;color:string;focus?:boolean};
/** Without `pointA` there is no contact marker (a placement option, not a measured result). */
export type PlacedReplayScene={sides:PlacedReplaySide[];pointA?:Vec3;pointB?:Vec3;kind?:'overlap'|'clearance'};

/** Skip expensive JS edge extraction on very dense STL meshes; flat normals keep them crisp. */
const MAX_EDGE_TRIANGLES=25_000;

/**
 * Two placed meshes at a requirement's worst position, with where they meet
 * (overlap) or come closest (clearance). Its own canvas: nothing here enters
 * the model tab. Z-up, millimetres.
 */
export function placedReplayViewport(container:HTMLElement,scene:PlacedReplayScene){
  const renderer=new THREE.WebGLRenderer({alpha:true,antialias:true});
  renderer.setPixelRatio(Math.min(window.devicePixelRatio||1,2));
  renderer.domElement.style.display='block';
  container.appendChild(renderer.domElement);
  const world=new THREE.Scene();
  const camera=new THREE.OrthographicCamera(-1,1,1,-1,0.01,1e6);
  camera.up.set(0,0,1);
  const light=new THREE.DirectionalLight(0xffffff,2.2);light.position.set(1,-2,3);camera.add(light);
  world.add(camera,new THREE.HemisphereLight(0xffffff,0x8a94a6,1.5));

  const disposables:{dispose():void}[]=[];
  const surfaces:THREE.MeshStandardMaterial[]=[];
  const groups:{group:THREE.Group;focus:boolean}[]=[];
  for(const side of scene.sides){
    let geometry:THREE.BufferGeometry;
    if(side.indices&&side.indices.length>0){
      const indexed=new THREE.BufferGeometry();
      indexed.setAttribute('position',new THREE.BufferAttribute(side.positions,3));
      indexed.setIndex(new THREE.BufferAttribute(side.indices,1));
      // Flat shading keeps hard CAD edges crisp; the welded mesh would smooth them.
      geometry=indexed.toNonIndexed();indexed.dispose();
    }else{
      geometry=new THREE.BufferGeometry();
      geometry.setAttribute('position',new THREE.BufferAttribute(side.positions,3));
    }
    geometry.computeVertexNormals();
    const material=new THREE.MeshStandardMaterial({color:side.color,roughness:.62,metalness:.04,side:THREE.DoubleSide,polygonOffset:true,polygonOffsetFactor:1,polygonOffsetUnits:1});
    const group=new THREE.Group();
    group.add(new THREE.Mesh(geometry,material));
    const triangles=geometry.attributes.position.count/3;
    if(triangles<=MAX_EDGE_TRIANGLES){
      const edges=new THREE.EdgesGeometry(geometry,28);
      const lines=new THREE.LineBasicMaterial({color:new THREE.Color(side.color).multiplyScalar(.45),transparent:true,opacity:.7});
      group.add(new THREE.LineSegments(edges,lines));
      disposables.push(edges,lines);
    }
    group.quaternion.set(...side.pose.rotation);
    group.position.set(...side.pose.translation);
    world.add(group);group.updateMatrixWorld(true);
    groups.push({group,focus:!!side.focus});
    surfaces.push(material);disposables.push(geometry,material);
  }
  let sphere=new THREE.Sphere(new THREE.Vector3(),1);
  let radius=1;
  let focusTarget:THREE.Vector3|undefined;
  let focusZoom=1;
  function recomputeBounds(){
    const bounds=new THREE.Box3(),focusBounds=new THREE.Box3();
    for(const item of groups){
      item.group.updateMatrixWorld(true);
      bounds.expandByObject(item.group);
      if(item.focus)focusBounds.expandByObject(item.group);
    }
    sphere=bounds.isEmpty()?new THREE.Sphere(new THREE.Vector3(),1):bounds.getBoundingSphere(new THREE.Sphere());
    radius=Math.max(sphere.radius,0.001);
    const focusSphere=focusBounds.isEmpty()?null:focusBounds.getBoundingSphere(new THREE.Sphere());
    focusTarget=focusSphere?.center;
    focusZoom=focusSphere?Math.min(20,Math.max(1,radius/(focusSphere.radius*2.2||radius))):1;
  }
  recomputeBounds();

  // The contact marker draws over the parts so it stays visible inside an overlap.
  const marked=!!scene.pointA;
  const a=new THREE.Vector3(...(scene.pointA??sphere.center.toArray())),b=new THREE.Vector3(...(scene.pointB??scene.pointA??sphere.center.toArray()));
  const markerColor=scene.kind==='overlap'?0xe5484d:0xf59e0b;
  const marker=new THREE.Group();marker.renderOrder=10;
  const dot=new THREE.SphereGeometry(1,24,16);
  const dotMaterial=new THREE.MeshBasicMaterial({color:markerColor,depthTest:false,transparent:true});
  const haloMaterial=new THREE.MeshBasicMaterial({color:markerColor,depthTest:false,transparent:true,opacity:.22});
  const dots:THREE.Mesh[]=[];
  for(const point of a.distanceTo(b)>1e-9?[a,b]:[a]){
    const core=new THREE.Mesh(dot,dotMaterial),halo=new THREE.Mesh(dot,haloMaterial);
    core.position.copy(point);halo.position.copy(point);core.renderOrder=halo.renderOrder=11;
    marker.add(halo,core);dots.push(core,halo);
  }
  const lineGeometry=new THREE.BufferGeometry().setFromPoints([a,b]);
  const lineMaterial=new THREE.LineDashedMaterial({color:markerColor,depthTest:false,dashSize:1,gapSize:.6});
  const gap=new THREE.Line(lineGeometry,lineMaterial);gap.computeLineDistances();gap.renderOrder=11;
  if(a.distanceTo(b)>1e-9)marker.add(gap);
  if(marked)world.add(marker);
  disposables.push(dot,dotMaterial,haloMaterial,lineGeometry,lineMaterial);

  const controls=new OrbitControls(camera,renderer.domElement);
  controls.enableDamping=false;controls.zoomToCursor=true;controls.screenSpacePanning=true;
  const contact=a.clone().add(b).multiplyScalar(.5);
  let frame:number|undefined;
  /** Marker size follows the zoom so it reads the same on screen at any scale. */
  function scaleMarker(){
    const height=(camera.top-camera.bottom)/camera.zoom;
    const size=height*.009;
    dots.forEach((mesh,index)=>mesh.scale.setScalar(index%2?size*2.4:size));
    lineMaterial.dashSize=height*.012;lineMaterial.gapSize=height*.008;
  }
  function draw(){
    frame=undefined;
    const width=container.clientWidth,height=container.clientHeight;
    if(width<1||height<1)return;
    const aspect=width/height,half=1.15*radius/Math.min(1,aspect);
    camera.left=-half*aspect;camera.right=half*aspect;camera.top=half;camera.bottom=-half;
    camera.near=-radius*20;camera.far=radius*40;camera.updateProjectionMatrix();
    if(renderer.domElement.width!==Math.round(width*renderer.getPixelRatio())||renderer.domElement.height!==Math.round(height*renderer.getPixelRatio()))renderer.setSize(width,height);
    scaleMarker();
    renderer.render(world,camera);
  }
  const schedule=()=>{if(frame===undefined)frame=requestAnimationFrame(draw);};
  controls.addEventListener('change',schedule);
  const resize=typeof ResizeObserver==='undefined'?undefined:new ResizeObserver(schedule);
  resize?.observe(container);
  const direction=new THREE.Vector3(1,-1,.85).normalize();
  function aim(target:THREE.Vector3,zoom:number){
    controls.target.copy(target);
    camera.position.copy(target).addScaledVector(direction,radius*4);
    camera.zoom=zoom;camera.lookAt(target);camera.updateProjectionMatrix();
    controls.update();schedule();
  }
  /** Both parts in view. */
  const fit=()=>aim(sphere.center,1);
  /** Close on the contact, with enough around it to see both parts. */
  const focus=()=>!marked?aim(focusTarget??sphere.center,focusZoom):aim(contact,Math.min(5,Math.max(1.5,radius/Math.max(a.distanceTo(b)*3,radius*.12))));
  function setPoses(poses:PlacedPose[]){
    for(let i=0;i<groups.length&&i<poses.length;i++){
      groups[i].group.quaternion.set(...poses[i].rotation);
      groups[i].group.position.set(...poses[i].translation);
    }
    recomputeBounds();
    schedule();
  }
  function setXray(on:boolean){
    for(const material of surfaces){material.transparent=on;material.opacity=on?.32:1;material.depthWrite=!on;material.needsUpdate=true;}
    schedule();
  }
  fit();
  function dispose(){
    resize?.disconnect();
    if(frame!==undefined)cancelAnimationFrame(frame);
    controls.dispose();
    for(const item of disposables)item.dispose();
    renderer.dispose();renderer.forceContextLoss();renderer.domElement.remove();
  }
  return {fit,focus,setPoses,setXray,dispose};
}

/** Decode a base64 little-endian buffer from the replay reply. */
export function decodeBase64(text:string){
  const binary=atob(text),bytes=new Uint8Array(binary.length);
  for(let i=0;i<binary.length;i++)bytes[i]=binary.charCodeAt(i);
  return bytes.buffer;
}
