import * as THREE from 'three';

const TINT_COLOR='#2f7df6';
const RIM_COLOR='#b8e2ff';

const vertexShader=`
  varying vec3 vWorldPosition;
  varying vec3 vWorldNormal;
  void main(){
    vec4 world=modelMatrix*vec4(position,1.0);
    vWorldPosition=world.xyz;
    vWorldNormal=normalize(mat3(modelMatrix)*normal);
    gl_Position=projectionMatrix*viewMatrix*world;
  }`;

const fragmentShader=`
  uniform vec3 uColor;
  uniform vec3 uRim;
  varying vec3 vWorldPosition;
  varying vec3 vWorldNormal;
  void main(){
    vec3 viewDir=normalize(cameraPosition-vWorldPosition);
    float rim=pow(1.0-abs(dot(normalize(vWorldNormal),viewDir)),2.4);
    gl_FragColor=vec4(mix(uColor,uRim,rim*0.35),0.3+rim*0.2);
    #include <colorspace_fragment>
  }`;

function materialVisible(source:THREE.Mesh){
  const materials=Array.isArray(source.material)?source.material:[source.material];
  return materials.some(material=>material.visible);
}

/** A still tint laid over the last verified model while the next revision builds.
 * Each overlay is a child of the model's own face mesh and shares its geometry, so
 * camera moves, poses, clipping, selection visibility and GPU buffers stay in sync
 * without copying vertices or touching the vendor materials. */
export class RebuildIndicator{
  private material:THREE.ShaderMaterial;
  private overlays:{overlay:THREE.Mesh;source:THREE.Mesh}[]=[];
  private hidden=false;
  private disposed=false;

  constructor(){
    this.material=new THREE.ShaderMaterial({
      uniforms:{
        uColor:{value:new THREE.Color(TINT_COLOR)},
        uRim:{value:new THREE.Color(RIM_COLOR)},
      },
      vertexShader,
      fragmentShader,
      transparent:true,
      depthWrite:false,
      depthTest:true,
      side:THREE.DoubleSide,
      blending:THREE.NormalBlending,
      polygonOffset:true,
      polygonOffsetFactor:-1,
      polygonOffsetUnits:-1,
      toneMapped:false,
    });
  }

  get count(){return this.overlays.length;}

  add(source:THREE.Mesh){
    if(this.disposed||!source.geometry?.isBufferGeometry)return false;
    const overlay=new THREE.Mesh(source.geometry,this.material);
    overlay.name='cadpad-rebuild-overlay';
    overlay.renderOrder=30;
    overlay.frustumCulled=source.frustumCulled;
    overlay.raycast=()=>{};
    source.add(overlay);
    this.overlays.push({overlay,source});
    return true;
  }

  /** Keep overlays aligned with the face visibility the CAD viewer controls per material. */
  sync(){
    if(this.disposed)return;
    for(const {overlay,source} of this.overlays){
      overlay.visible=!this.hidden&&source.visible&&materialVisible(source);
    }
  }

  /** Screenshots and thumbnails must show the plain committed model. */
  setHidden(hidden:boolean){
    if(this.hidden===hidden)return;
    this.hidden=hidden;
    this.sync();
  }

  get isHidden(){return this.hidden;}

  dispose(){
    if(this.disposed)return;
    this.disposed=true;
    for(const {overlay} of this.overlays)overlay.removeFromParent();
    this.overlays=[];
    this.material.dispose();
  }
}
