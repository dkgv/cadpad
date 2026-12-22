import * as THREE from 'three';

const SWEEP_COLOR='#2f7df6';
const HOT_COLOR='#b8e2ff';

/** World-space direction the scanning band travels along. */
const SWEEP_AXIS=new THREE.Vector3(0.68,0.42,0.6).normalize();
const SWEEP_PERIOD=2.6;

function reducedMotion(){
  return typeof window!=='undefined'&&typeof window.matchMedia==='function'&&window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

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
  uniform float uTime;
  uniform float uReduced;
  uniform vec3 uCenter;
  uniform vec3 uAxis;
  uniform float uRadius;
  uniform vec3 uColor;
  uniform vec3 uHot;
  varying vec3 vWorldPosition;
  varying vec3 vWorldNormal;
  void main(){
    float phase=fract(uTime/${SWEEP_PERIOD.toFixed(2)});
    float sweep=1.0-abs(phase*2.0-1.0);
    if(uReduced>0.5)sweep=0.5;
    float t=clamp(0.5+dot(vWorldPosition-uCenter,uAxis)/max(2.0*uRadius,0.0001),0.0,1.0);
    float delta=t-sweep;
    float band=exp(-(delta*delta)/(0.085*0.085));
    float halo=exp(-(delta*delta)/(0.3*0.3));
    float pulse=uReduced>0.5?0.65:0.5+0.5*sin(uTime*3.4);
    vec3 normal=normalize(vWorldNormal);
    if(!gl_FrontFacing)normal=-normal;
    vec3 viewDir=normalize(cameraPosition-vWorldPosition);
    float rim=pow(1.0-abs(dot(normal,viewDir)),2.4);
    float strength=clamp(0.05+0.035*pulse+halo*0.16+band*0.56+rim*0.16,0.0,0.82);
    vec3 color=mix(uColor,uHot,clamp(band*0.85+rim*0.35,0.0,1.0));
    gl_FragColor=vec4(color,strength);
    #include <colorspace_fragment>
  }`;

function materialVisible(source:THREE.Mesh){
  const materials=Array.isArray(source.material)?source.material:[source.material];
  return materials.some(material=>material.visible);
}

/** A moving tint laid over the last verified model while the next revision builds.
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
        uTime:{value:0},
        uReduced:{value:reducedMotion()?1:0},
        uCenter:{value:new THREE.Vector3()},
        uAxis:{value:SWEEP_AXIS.clone()},
        uRadius:{value:1},
        uColor:{value:new THREE.Color(SWEEP_COLOR)},
        uHot:{value:new THREE.Color(HOT_COLOR)},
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

  setBounds(box:THREE.Box3){
    const center=box.getCenter(new THREE.Vector3());
    const radius=Math.max(box.getSize(new THREE.Vector3()).length()*0.5,0.001);
    this.material.uniforms.uCenter.value.copy(center);
    this.material.uniforms.uRadius.value=radius;
  }

  add(source:THREE.Mesh){
    if(this.disposed||!source.geometry?.isBufferGeometry)return false;
    const overlay=new THREE.Mesh(source.geometry,this.material);
    overlay.name='cadpad-rebuild-overlay';
    overlay.renderOrder=30;
    overlay.frustumCulled=source.frustumCulled;
    overlay.raycast=()=>{};
    overlay.onBeforeRender=()=>{
      this.material.uniforms.uTime.value=performance.now()*0.001;
    };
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
