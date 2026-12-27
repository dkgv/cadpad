import { Display, Viewer, type Shape, type Shapes } from 'three-cad-viewer';
import 'three-cad-viewer/css';
import {NO_ACTION_KEYS,disableShapeFilterKeys} from './viewer-keys';
import * as THREE from 'three';
import {dimensionStroke,strokeGeometry,strokeMesh,strokeMaterial,moveDimensionStroke,placeDimensionLabels,angleGeometry,dimensionText,placeAnnotation} from './dimension-display';
export {dimensionText} from './dimension-display';
import {entityDimensions} from './entity-dimensions';
import {setRenderedVisibility} from './visibility';
import {useCadpadHover} from './render-policy';
import {RebuildIndicator} from './rebuild-indicator';
import {sameEntity,referenceLetter,retainSceneSelection} from './entities';
export {sceneEntity,sameEntity,referenceLetter,retainSceneSelection} from './entities';
import {resolveNativeFeatureTarget,resolveNativeParameterTargets,type NativeFeatureTarget,type NativeParameterTarget} from './feature-identity';
export {featureIdentitiesForEntity,matchingOccurrences,resolveNativeFeatureTarget,resolveNativeParameterTargets} from './feature-identity';
export type {FeatureIdentity,NativeFeatureResolution,NativeFeatureTarget,NativeParameterResolution,NativeParameterTarget} from './feature-identity';
import {revisionBuffers,type BufferDescriptor} from './buffers';
import {shareRenderBuffers,revisionRenderBuffers} from './render-buffers';
import {PickGeometry,scenePicking,pickTopology,pickTopologyInRect,pickEdgeSnap,RULER_SNAP_PIXELS,type SelectionMode,type MeshBuffers} from './picking';
import {closestSegments,closestTriangles,edgeSoup,faceSoup,type MeasureSpan} from './measure';
export type {SelectionMode} from './picking';
import { partMotion, manipulationJoint, interpolateSimulation, previewJoint, applyRequirementMoves, sliderDelta, hingeDelta, unwrapStep, pathCoordinate, sliderScreenMap, hingeScreenMap, type MotionSnapshot, type JointState, type Ray, type RequirementMove, type Pose } from './motion';
export type {MotionSnapshot,JointState} from './motion';
export {recordedFrameAt,partMotion} from './motion';
export {selectedAnchor,selectedCircle} from './references';
export type {Inspection} from './references';
import {framedZoom,projectedHalfExtent} from './fit-zoom';
import {mountOverlay,seatMatrix,type MountSeat} from './mount-overlay';
import {placeCallouts} from './callout-layout';
import {GroundGrid} from './ground-grid';
import {OrbitPivot} from './orbit-pivot';
import {meshOriginOffset,placeAtOrigin} from './mesh-origin';
export type {MountSeat} from './mount-overlay';
export {MOUNT_COLORS} from './mount-overlay';
import {diffCreaseEdges,type ReviewDiff} from './review-diff';
export {diffSurfaces,diffCreaseEdges} from './review-diff';
export type {ReviewDiff,ReviewPart,ReviewSnapshot} from './review-diff';

export type Vec3 = [number, number, number];
export interface Entity { revision: string; instance_id: string; entity_id: string }
/** `additive` is a ⌘/Ctrl click that adds or removes a reference; `marquee` is Shift+drag rectangle selection (Bambu-style); `fill` batches a face region or a tangent edge chain; `mode` is a pick-mode change. */
export type SelectOrigin='replacement'|'additive'|'marquee'|'marquee-add'|'fill'|'fill-add';
export type SelectHandler=(entity:Entity|null,origin?:SelectOrigin,batch?:Entity[])=>void;
type HighlightKind='capture'|'hover'|'selected'|'reference'|'motion'|'measure'|'suggest'|'parameter'|'callout';
type SurfaceHit={instance:string;local:THREE.Vector3;world:THREE.Vector3};
type RulerAnchor={kind:'face'|'edge';entity:Entity}|{kind:'point';point:SurfaceHit};
type RulerReading={kind:'face'|'edge'|'point';start:{instance:string;local:THREE.Vector3};end:{instance:string;local:THREE.Vector3};entities?:[Entity,Entity]};
type FaceBadge={entity:Entity;label:string};
/** Geometry the assistant points out, with the name it uses in the chat. */
export interface Callout {label:string;color:string;entities:Entity[]}
export type ViewDirection='iso'|'front'|'rear'|'top'|'bottom'|'left'|'right';
export interface Part {
  accuracy?:string;
  id: string; instance_id: string; name: string; position: Vec3;
  bounds: { min: Vec3; max: Vec3; size: Vec3 }; volume: number | null; area: number;
  /** Published role map: `<feature-id>/<role>` (plus bare `top`/`bottom`) to exact entity ids. */
  features?:Record<string,string[]>;
  /** Published reference id (for example `ref:top`) to exact entity ids resolved by the worker. */
  resolved_references?:Record<string,string[]>;
  /** Native publication identity: document part id and occurrence id (for example `occ:blade[1]`). */
  native?:{part?:string;occurrence?:string};
  /** Project-relative component file and line of the show() call that published this part. */
  source?:{file:string;line:number};
  mesh: { buffers: Record<string, BufferDescriptor>; face_ids: (string|null)[]; edge_ids: (string|null)[] };
}
export interface GeometryRef {entity_kind:'face'|'edge';format:'occt-brep-v3-no-display-v1';sha256:string}
export type Anchor = {kind:'local_point';instance_id:string;point:Vec3}|{kind:'bounds';instance_id:string;fraction:Vec3}|{kind:'feature_center';instance_id:string;feature:string}|{kind:'geometry_center';instance_id:string;entity:GeometryRef};
export type DimensionDefinition = {kind:'overall';instance_id:string;axis:'x'|'y'|'z'}|{kind:'published';publication_id:string}|{kind:'distance';start:Anchor;end:Anchor}|{kind:'angle';start:Anchor;vertex:Anchor;end:Anchor}|{kind:'radius'|'diameter';instance_id:string;feature:string}|{kind:'geometry_circle';instance_id:string;entity:GeometryRef;measure:'radius'|'diameter'};
export type DimensionFormat = {unit:'mm'|'cm'|'m'|'in'|'deg'|'rad';precision:number};
export interface SavedAnnotation { id:string;label:string;definition:DimensionDefinition;format?:DimensionFormat;parameter?:string|null;label_offset?:[number,number] }
export interface Annotation { id: string; kind: string; offset?:Vec3; part?: string; end_part?:string;vertex_part?:string;vertex?:Vec3; start?: Vec3; end?: Vec3; value?: number; label: string; parameter?: string | null; saved_id?:string; status?:'resolved'|'broken';error?:{code:string;message:string};definition?:DimensionDefinition;format?:DimensionFormat;label_offset?:[number,number] }
interface ResolvedAnnotation extends Annotation {part:string;start:Vec3;end:Vec3;value:number}
const resolved = (annotation:Annotation): annotation is ResolvedAnnotation => annotation.status!=='broken'&&!!annotation.part&&!!annotation.start&&!!annotation.end&&Number.isFinite(annotation.value);
function segmentPairs(attribute:THREE.BufferAttribute|THREE.InterleavedBufferAttribute){
  const segments:{start:THREE.Vector3;end:THREE.Vector3}[]=[];
  for(let i=0;i+1<attribute.count;i+=2){
    const start=new THREE.Vector3().fromBufferAttribute(attribute,i),end=new THREE.Vector3().fromBufferAttribute(attribute,i+1);
    if(start.distanceToSquared(end)>1e-12)segments.push({start,end});
  }
  return segments;
}
function pairFloats(values:ArrayLike<number>){
  const segments:{start:THREE.Vector3;end:THREE.Vector3}[]=[];
  for(let i=0;i+5<values.length;i+=6){
    const start=new THREE.Vector3(values[i],values[i+1],values[i+2]),end=new THREE.Vector3(values[i+3],values[i+4],values[i+5]);
    if(start.distanceToSquared(end)>1e-12)segments.push({start,end});
  }
  return segments;
}
/** Edges shared by two triangles of a face are internal tessellation. Keep the loop. */
function faceBoundary(geometry:THREE.BufferGeometry){
  const index=geometry.getIndex(),position=geometry.getAttribute('position');
  if(!index||!position)return [];
  // Key by position: STL faces repeat each vertex per triangle, so index keys
  // would outline every internal diagonal. Weld into numeric ids once, then
  // toggle numeric edge keys. String keys made each hover rebuild thousands
  // of coordinate strings and dominated pointer latency on dense faces.
  const ids=new Map<number,number>(),buckets=new Map<number,number[]>();
  const x:number[]=[],y:number[]=[],z:number[]=[],representative:number[]=[];
  const idOf=(vertex:number)=>{
    let id=ids.get(vertex);if(id!==undefined)return id;
    const qx=Math.round(position.getX(vertex)*1e4),qy=Math.round(position.getY(vertex)*1e4),qz=Math.round(position.getZ(vertex)*1e4);
    const hash=(Math.imul(qx,73856093)^Math.imul(qy,19349663)^Math.imul(qz,83492791))>>>0;
    let bucket=buckets.get(hash);if(!bucket){bucket=[];buckets.set(hash,bucket);}
    for(const candidate of bucket)if(x[candidate]===qx&&y[candidate]===qy&&z[candidate]===qz){ids.set(vertex,candidate);return candidate;}
    id=representative.length;x.push(qx);y.push(qy);z.push(qz);representative.push(vertex);bucket.push(id);ids.set(vertex,id);return id;
  };
  for(let i=0;i<index.count;i++)idOf(index.getX(i));
  const span=representative.length,edges=new Map<number,[number,number]>();
  for(let i=0;i+2<index.count;i+=3){
    const tri=[idOf(index.getX(i)),idOf(index.getX(i+1)),idOf(index.getX(i+2))];
    for(let edge=0;edge<3;edge++){
      const a=tri[edge],b=tri[(edge+1)%3],key=a<b?a*span+b:b*span+a;
      if(edges.has(key))edges.delete(key);else edges.set(key,[representative[a],representative[b]]);
    }
  }
  return [...edges.values()].flatMap(([a,b])=>{
    const start=new THREE.Vector3().fromBufferAttribute(position,a),end=new THREE.Vector3().fromBufferAttribute(position,b);
    return start.distanceToSquared(end)>1e-12?[{start,end}]:[];
  });
}
export function modelDimensions(model:SceneModel):Annotation[] {
  const saved=(model.annotations||[]).filter(a=>a.saved_id);
  const published=(model.annotations||[]).filter(a=>!a.saved_id&&!saved.some(s=>s.status!=='broken'&&s.definition?.kind==='published'&&s.definition.publication_id===a.id));
  const overall=model.parts.flatMap(part=>(['x','y','z'] as const).map((axis,index):Annotation=>{
    const start=[...part.bounds.min] as Vec3,end=[...start] as Vec3;end[index]=part.bounds.max[index];
    return {id:`overall:${part.instance_id}:${axis}`,kind:'overall',part:part.instance_id,start,end,value:part.bounds.size[index],label:['Width','Depth','Height'][index],definition:{kind:'overall',instance_id:part.instance_id,axis}};
  })).filter(a=>!saved.some(s=>s.status!=='broken'&&s.definition?.kind==='overall'&&s.definition.instance_id===a.part&&s.definition.axis===(a.definition as {axis:string}).axis));
  return [...saved,...published,...overall];
}
export interface SceneModel { parts: Part[]; annotations?: Annotation[] }
export type ArtifactLoader = (handle: string) => Promise<ArrayBuffer>;
export type Scope = 'selected' | 'pinned' | 'all';

/** Only this adapter touches the CAD viewer. Coordinates stay Z-up/mm. */
export class CadViewport {
  private display: Display;
  private viewer: Viewer;
  private host = document.createElement('div');
  private overlay = document.createElement('div');
  private hoverStatusElement:HTMLElement|null=null;
  private motionStatusElement:HTMLElement|null=null;
  private annotationGroup = new THREE.Group();
  private groundGrid: GroundGrid;
  /** View shift for an opened mesh, so file coordinates land on the origin. */
  private meshOrigin: Vec3 = [0, 0, 0];
  private gridTarget = new THREE.Vector3();
  /** Review overlay: added surfaces in green, removed surfaces as a red ghost. */
  private reviewGroup = new THREE.Group();
  private reviewSavedColors: { material: THREE.MeshStandardMaterial; color: THREE.Color }[] = [];
  private reviewSavedOpacity: number | null = null;
  private reviewSavedEdgeColor: number | null = null;
  private resize: ResizeObserver;
  private resizeTimer:ReturnType<typeof setTimeout>|undefined;
  private resizedAt=-Infinity;
  private drawnWidth=0;
  private drawnHeight=0;
  private parts: Part[] = [];
  private mountDrawing:{group:THREE.Group;dispose():void}|null=null;
  private paths = new Map<string, Part>();
  private instancePaths = new Map<string,string>();
  private pickGeometry = new Map<string, PickGeometry>();
  private selectionMode:SelectionMode='face';
  private fillFaces=false;
  private selectedEntity:Entity|null=null;
  private hovered:Entity|null=null;
  private highlights:{object:THREE.Mesh;kind:HighlightKind;owned:boolean}[]=[];
  // Highlight materials outlive individual hover moves. Disposing and recreating
  // them every frame released their shader programs, forcing a recompile per hover.
  private materials=new Map<string,THREE.Material>();
  // One persistent, dynamically updated mesh services the orange hover fill.
  // Allocating a geometry per hovered face churned GL buffers and dominated
  // pointer latency on meshes with tens of thousands of surfaces.
  private hoverGeometry=new THREE.BufferGeometry();
  private hoverAttribute:THREE.BufferAttribute|null=null;
  private hoverMesh:THREE.Mesh|null=null;
  /** One stroke for an edge-fill hover. Owned here so the shared stroke material survives. */
  private hoverChain:THREE.BufferGeometry|null=null;
  private references:Entity[]=[];
  private parameterTargets:NativeParameterTarget[]|null=null;
  private parameterFocus=false;
  private unlettered:Entity[]=[];
  private referenceLabels?:string[];
  private badgeLayer=document.createElement('div');
  private badges:{element:HTMLElement;anchor:THREE.Vector3;parent:THREE.Object3D;letter:string;instance:string}[]=[];
  private primaryAnchor:{parent:THREE.Object3D;anchor:THREE.Vector3}|null=null;
  private badgeRenderFrame=-1;
  private callouts:Callout[]=[];
  private calloutLayer=document.createElement('div');
  /** One tag per part a callout touches, so a name used on both sides of a model is shown on both. */
  private calloutTags:{element:HTMLElement;stem:HTMLElement;parent:THREE.Object3D;anchor:THREE.Vector3}[]=[];
  private hoverFrame:number|null=null;
  private cameraFrame:number|null=null;
  private hoverEvent:PointerEvent|null=null;
  private revision = '';
  private model: SceneModel = { parts: [] };
  private labels: { element: HTMLElement; anchor: THREE.Vector3; offset:[number,number];leader:ReturnType<typeof dimensionStroke> }[] = [];
  private lengthUnit:'mm'|'in'='mm';
  private visuals:{annotation:ResolvedAnnotation;line:ReturnType<typeof dimensionStroke>;leader:ReturnType<typeof dimensionStroke>;element:HTMLElement;anchor:THREE.Vector3;value:number|undefined}[]=[];
  private selected: string | null = null;
  private visible = new Set<string>();
  private dimensions = false;
  private grid = true;
  private transparent = false;
  private advancedTools=false;
  private labelRenderFrame = -1;
  private localAngleLayouts=new WeakMap<ResolvedAnnotation,ReturnType<typeof angleGeometry>>();
  private scope: Scope = 'selected';
  private loadSequence = 0;
  private revisionBytes=revisionBuffers();
  private pickingPool=scenePicking();
  private pickingWorkspace:string|null=null;
  private disposed = false;
  private suspended = false;
  private cancelBufferPlan:(()=>void)|null=null;
  private presented = false;
  private rebuild=false;
  private rebuildIndicator:RebuildIndicator|null=null;
  private rebuildFrame:number|null=null;
  private repairCamera:{position:Vec3;quaternion:[number,number,number,number];target:Vec3;zoom:number;orthographic:boolean}|null=null;
  private renderedBuffers:ReturnType<typeof shareRenderBuffers>|null=null;
  private keepNextCamera=false;
  /** Display frame the kept camera was taken in: its origin and framing radius. */
  private keptFrame:{origin:Vec3;radius:number}|null=null;
  private renderStorage:ReturnType<typeof revisionRenderBuffers>|null=null;
  private preparingRender=false;
  private pointerStart: Vec3 = [0, 0, 0];
  private raycaster = new THREE.Raycaster();
  private orbitPivot=new OrbitPivot();
  private wheelZooming=false;
  private zoomAnchor:{x:number;y:number;time:number;point:THREE.Vector3|null}|null=null;
  private onSelect: SelectHandler;
  private facePicker:{pick:(entity:Entity,keepPicking:boolean)=>FaceBadge[];faces:FaceBadge[];mode:SelectionMode}|null=null;
  private motion:MotionSnapshot|null=null;
  private simulationFrame:number|null=null;
  private manipulate=false;
  private onJointTarget:(joint:string,coordinate:number,unit:string,commit:boolean)=>void=()=>{};
  private drag:{pointer:number;joint:JointState;startRay:Ray;startX:number;lastX:number;pathStart:number;mmPerPixel:number;lastRaw:number;angle:number;target:number;screenMap:boolean}|null=null;
  private marquee:{pointer:number;startX:number;startY:number;currentX:number;currentY:number;active:boolean;additive:boolean}|null=null;
  private marqueeElement=document.createElement('div');
  private pressMarker=document.createElement('div');
  private pressedPointer:number|null=null;
  private contextLost=false;
  /** Transient canvas measurement. Clicks follow the pick control. A drag reads two surface points and lightly suggests a nearby edge or a face other than the one it started on. */
  private ruler=false;
  private rulerAnchor:RulerAnchor|null=null;
  private rulerReading:RulerReading|null=null;
  private rulerDrag:{pointer:number;start:SurfaceHit;last:SurfaceHit|null;moved:boolean;face:Entity|null}|null=null;
  private rulerSuggestion:Entity|null=null;
  private rulerGroup=new THREE.Group();
  private rulerLine:ReturnType<typeof dimensionStroke>|null=null;
  private rulerLeader:ReturnType<typeof dimensionStroke>|null=null;
  private rulerLabel:HTMLSpanElement|null=null;
  private rulerHook:THREE.Mesh|null=null;
  private rulerMid=new THREE.Vector3();
  private rulerHint=document.createElement('div');
  private rulerMark=document.createElement('div');
  private rulerMarkPoint=new THREE.Vector3();
  private rulerFrame:number|null=null;

  constructor(private container: HTMLElement, onSelect: SelectHandler, private onAnnotation: (annotation:Annotation)=>void = ()=>{}, private onGraphics:(state:'lost'|'restored')=>void=()=>{}, private onPick:()=>void=()=>{}) {
    this.onSelect = onSelect;
    this.host.className='cadpad-viewer-host';
    this.host.style.cssText='position:absolute;inset:0';
    let allocatedDisplay:Display|undefined,allocatedViewer:Viewer|undefined,allocatedResize:ResizeObserver|undefined;
    try{
      container.appendChild(this.host);
      this.display = allocatedDisplay = new Display(this.host, { cadWidth: container.clientWidth, height: container.clientHeight,
        treeWidth: 250, tools: false, measureTools: false, selectTool: false, theme: 'browser',
        externalMeasurementBackend: true, explodeTool: false, zscaleTool: false, zebraTool: false, studioTool: false, glass: true, pinning: false });
      disableShapeFilterKeys(this.display);
      this.viewer = allocatedViewer = new Viewer(this.display, { up: 'Z', ortho: true, axes: false, keymap: NO_ACTION_KEYS }, changes => {
        // The pinned viewer notifies after building the groups and before its
        // initial paint. Do not change uploaded attributes after render returns.
        if(changes&&Object.prototype.hasOwnProperty.call(changes,'target0')&&this.preparingRender&&!this.renderedBuffers&&this.viewer?.ready&&[...this.paths.keys()].every(path=>this.viewer.nestedGroup.groups[path])){
          this.renderStorage??=revisionRenderBuffers(this.viewer.renderer.domElement);
          this.renderedBuffers=this.renderStorage.attach([...this.paths.keys()].map(path=>this.viewer.nestedGroup.groups[path]));
          this.renderStorage.finishSwap();
        }
      });
      useCadpadHover(this.viewer);
      // Three's listeners are registered by its constructor first. Its restored
      // handler recreates device state before we request a display-only reload.
      this.viewer.renderer.domElement.addEventListener('webglcontextlost',this.graphicsLost);
      this.viewer.renderer.domElement.addEventListener('webglcontextrestored',this.graphicsRestored);
      this.display.cadBody.classList.add('cadpad-viewer-body');
      this.display.cadView.classList.add('cadpad-viewer-canvas');
      this.display.showTools(false);this.display.showToolsPanel(false);this.display.showInfo(false);
      // Appearance sliders are not part of the model. The viewer otherwise keeps
      // the material editor on the canvas and a Material tab in its tool panel.
      this.host.querySelector('.tcv_mat_editor')?.remove();
      this.host.querySelector('.tcv_tab_material')?.parentElement?.remove();
      this.host.querySelector('.tcv_toggles_material')?.remove();
      this.host.querySelector('.tcv_cad_material_container')?.remove();
      // An empty warning chip otherwise sits at the top center of the canvas.
      this.host.querySelector('.tcv_warning_banner')?.remove();
      // Shape filter (All/Vertex/Edge/Face/Solid) duplicates Cadpad's pick modes.
      this.host.querySelector('.tcv_filter_menu')?.remove();
      this.overlay.className = 'dimension-overlay';
      container.appendChild(this.overlay);
      this.badgeLayer.className='reference-badges';
      container.appendChild(this.badgeLayer);
      this.calloutLayer.className='callouts';
      container.appendChild(this.calloutLayer);
      this.marqueeElement.className='selection-marquee';
      this.marqueeElement.hidden=true;
      container.appendChild(this.marqueeElement);
      this.pressMarker.className='canvas-press-marker';this.pressMarker.hidden=true;this.pressMarker.setAttribute('aria-hidden','true');
      container.appendChild(this.pressMarker);
      this.rulerHint.className='ruler-hint';this.rulerHint.hidden=true;this.rulerHint.setAttribute('role','status');
      container.appendChild(this.rulerHint);
      this.rulerMark.className='ruler-point';this.rulerMark.hidden=true;this.rulerMark.setAttribute('aria-hidden','true');
      container.appendChild(this.rulerMark);
      container.addEventListener('pointerdown', this.pointerDown,true);
      container.addEventListener('pointerup', this.pointerUp,true);
      container.addEventListener('pointermove',this.pointerMove,true);
      container.addEventListener('pointercancel',this.pointerCancel,true);
      container.addEventListener('pointerleave',this.pointerLeave,true);
      container.addEventListener('wheel',this.wheel,{capture:true,passive:true});
      container.addEventListener('wheel',this.wheelEnd,{passive:true});
      container.addEventListener('lostpointercapture',this.pointerCancel,true);
      this.resize = allocatedResize = new ResizeObserver(() => this.containerResized());
      this.resize.observe(container);
      this.groundGrid = new GroundGrid(() => {
        if (!this.presented) return null;
        const t = this.viewer.getCameraLocationSettings().target;
        return this.gridTarget.set(t[0], t[1], t[2]);
      }, () => this.redraw());
      this.groundGrid.visible = this.grid;
    }catch(error){
      // Keep the first failure while attempting every acquired cleanup. Display
      // exists before Viewer attempts WebGL creation, so its document listeners
      // can be released even when the Viewer constructor never returns.
      this.disposed=true;this.loadSequence++;
      this.detachListeners();
      try{allocatedResize?.disconnect();}catch{}
      try{allocatedViewer?.dispose();}catch{}
      try{allocatedDisplay?.dispose();}catch{}
      this.host.remove();this.overlay.remove();this.badgeLayer.remove();this.calloutLayer.remove();this.marqueeElement.remove();this.pressMarker.remove();this.rulerHint.remove();this.rulerMark.remove();this.rulerLabel?.remove();
      throw error;
    }
  }

  /** Reallocating the drawing buffer every frame makes sidebar drags stutter, so a run of width changes keeps the drawn image centered and redraws once it settles. */
  private containerResized(){
    const width=this.container.clientWidth,now=performance.now(),first=now-this.resizedAt>120;
    this.resizedAt=now;
    if(first||!this.viewer.ready||width<2||this.drawnWidth<2||this.container.clientHeight!==this.drawnHeight){this.resizeViewport();return;}
    this.shiftLayers((width-this.drawnWidth)/2);
    clearTimeout(this.resizeTimer);
    this.resizeTimer=setTimeout(()=>this.resizeViewport(),120);
  }
  private shiftLayers(x:number){
    for(const layer of [this.host,this.overlay,this.badgeLayer,this.calloutLayer,this.rulerMark,this.rulerLabel])if(layer)layer.style.translate=x?`${x}px`:'';
  }
  private resizeViewport(){
    clearTimeout(this.resizeTimer);this.shiftLayers(0);
    if(this.contextLost||this.suspended)return;
    const width=Math.max(1,this.container.clientWidth),height=Math.max(1,this.container.clientHeight);
    this.drawnWidth=width;this.drawnHeight=height;
    // Viewer chrome floats over the scene. Reserving a band for it, or leaving
    // the viewer toolbar in normal flow, clips the model.
    if(!this.viewer.ready){this.display.setSizes({cadWidth:width,height,glass:true,tools:false});return;}
    this.viewer.resizeCadView(width,250,height,true);
  }

  /** Display unit for dimension labels that do not carry their own format. */
  setLengthUnit(unit:'mm'|'in'){
    if(unit===this.lengthUnit)return;
    this.lengthUnit=unit;
    this.groundGrid.setUnit(unit);
    for(const visual of this.visuals)if(visual.element.firstChild)visual.element.firstChild.textContent=dimensionText({...visual.annotation,value:visual.value},unit);
    this.syncRuler();
    if(this.visuals.length||this.grid||this.rulerReading)this.redraw();
  }

  /** Keep the dependency's full hover readout, but outside the drawing area. */
  setStatusContainer(container:HTMLElement){
    this.hoverStatusElement??=this.host.querySelector<HTMLElement>('.tcv_status_line');
    if(this.hoverStatusElement)container.appendChild(this.hoverStatusElement);
    this.motionStatusElement??=document.createElement('span');
    this.motionStatusElement.className='motion-hover-status';
    container.prepend(this.motionStatusElement);this.updateMotionStatus(null);
  }

  hasScene(workspace:string,revision:string){return this.presented&&workspace===this.pickingWorkspace&&revision===this.revision;}
  /** Any revision of this workspace is on screen, such as the previous one while its replacement loads. */
  showsWorkspace(workspace:string){return this.presented&&workspace===this.pickingWorkspace;}
  /** Logical state can outlive its graphics context. Readiness uses hasScene. */
  sceneState(workspace:string,revision:string){
    return !this.disposed&&this.parts.length>0&&workspace===this.pickingWorkspace&&revision===this.revision?{selection:this.selectedEntity?{...this.selectedEntity}:null,hidden:this.parts.filter(part=>!this.visible.has(part.instance_id)).map(part=>part.instance_id)}:null;
  }
  cancelLoad(){this.loadSequence++;this.cancelBufferPlan?.();this.cancelBufferPlan=null;}
  /** Re-present the current scene without reloading its artifacts. */
  redraw(){if(!this.disposed&&this.presented)this.viewer.update(true);}

  /** Lay a moving tint over the committed model while a newer revision builds. */
  setRebuilding(active:boolean){
    if(this.rebuild===active)return;
    this.rebuild=active;
    if(!this.presented||this.disposed)return;
    if(active)this.showRebuildIndicator();
    else this.clearRebuildIndicator();
    if(!this.contextLost)this.viewer.update(true);
  }
  private startRebuildLoop(){
    if(this.rebuildFrame!==null)return;
    const frame=()=>{
      this.rebuildFrame=null;
      if(!this.presented||this.disposed||this.contextLost||!this.rebuildIndicator)return;
      this.rebuildIndicator.sync();
      this.viewer.update(true);
      this.rebuildFrame=requestAnimationFrame(frame);
    };
    this.rebuildFrame=requestAnimationFrame(frame);
  }
  private stopRebuildLoop(){
    if(this.rebuildFrame!==null)cancelAnimationFrame(this.rebuildFrame);
    this.rebuildFrame=null;
  }
  private showRebuildIndicator(){
    if(!this.presented||this.contextLost||this.rebuildIndicator)return;
    this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
    const indicator=new RebuildIndicator();
    const box=new THREE.Box3();
    for(const [path,part] of this.paths){
      const group=this.viewer.nestedGroup.groups[path];
      if(!group)continue;
      if(this.visible.has(part.instance_id))box.expandByObject(group);
      const front=(group as THREE.Object3D&{front?:THREE.Mesh|null}).front;
      if(front)indicator.add(front);
    }
    if(!indicator.count){indicator.dispose();return;}
    if(box.isEmpty())box.set(new THREE.Vector3(-1,-1,-1),new THREE.Vector3(1,1,1));
    indicator.setBounds(box);
    this.rebuildIndicator=indicator;
    indicator.sync();
    this.startRebuildLoop();
  }
  private clearRebuildIndicator(){
    this.stopRebuildLoop();
    if(!this.rebuildIndicator)return;
    this.rebuildIndicator.dispose();
    this.rebuildIndicator=null;
  }

  /** Hidden tabs retain interaction state, not mesh arrays, BVHs or GPU geometry. */
  suspend(){
    if(this.disposed||this.suspended)return;
    if(this.presented){this.rememberCamera();this.rememberFrame();}
    this.suspended=true;this.presented=false;this.orbitPivot.end();this.cancelLoad();this.cancelCameraFrame();
    this.clearRebuildIndicator();
    this.clearPressMarker();this.cancelDrag();this.cancelSimulationFrame();this.cancelHover();
    this.hovered=null;this.parameterTargets=null;this.clearHighlights();this.releaseHoverOverlay();this.clearBadges();this.clearCalloutTags();this.clearAnnotations();this.clearReview();
    this.groundGrid.mesh.removeFromParent();
    this.renderStorage?.dispose();this.renderStorage=null;
    this.renderedBuffers?.dispose();this.renderedBuffers=null;
    for(const geometry of this.pickGeometry.values())geometry.dispose();
    this.pickGeometry.clear();this.pickingPool=scenePicking();this.revisionBytes.clear();
    this.viewer.clear();
    this.viewer.renderer.renderLists.dispose();
    // WebKit also retains the canvas backing buffer after the scene is cleared.
    this.viewer.renderer.setSize(1,1,false);
  }

  private rememberCamera(){
    const camera=this.viewer.getCameraLocationSettings();
    this.repairCamera={position:[...camera.position] as Vec3,quaternion:[...camera.quaternion] as [number,number,number,number],target:[...camera.target] as Vec3,zoom:camera.zoom,orthographic:this.viewer.ortho};
  }
  private rememberFrame(){this.keptFrame={origin:this.meshOrigin,radius:this.viewer.bb_radius};}
  private graphicsLost=(event:Event)=>{
    event.preventDefault();
    if(this.disposed||this.contextLost)return;
    if(this.presented){this.rememberCamera();this.rememberFrame();}
    this.clearRebuildIndicator();
    this.contextLost=true;this.presented=false;this.orbitPivot.end();this.cancelLoad();this.cancelCameraFrame();
    this.clearPressMarker();this.cancelDrag();this.cancelSimulationFrame();this.cancelHover();this.hovered=null;
    if(this.viewer.hasAnimationLoop)this.viewer.toggleAnimationLoop(false);
    this.parameterTargets=null;this.clearHighlights();this.clearBadges();this.clearAnnotations();this.clearReview();
    this.onGraphics('lost');
  };
  private graphicsRestored=()=>{
    if(this.disposed||!this.contextLost)return;
    this.contextLost=false;
    // A restored context alone does not establish a ready Cadpad scene.
    this.onGraphics('restored');
  };

  /** Keep the current view of the world when the next load shows a different revision, instead of reframing. */
  keepCameraOnNextLoad(keep=true){this.keepNextCamera=keep;}

  async load(model: SceneModel, revision: string, artifact: ArtifactLoader, workspace:string|null=null, onStage?:(stage:'buffers'|'draw')=>void) {
    if(this.contextLost)throw new Error('The graphics connection is unavailable. Wait for it to return before retrying the view.');
    this.cancelLoad();this.suspended=false;
    const sequence = this.loadSequence;
    const picking = new Map<string, PickGeometry>();
    const preparePicking=workspace&&workspace===this.pickingWorkspace?this.pickingPool:scenePicking();
    const rawBuffers = new Map<string, MeshBuffers>();
    const topology = new Map(model.parts.map(part=>[part.instance_id,part.mesh]));
    const paths = new Map<string, Part>();
    const bufferPlan=this.revisionBytes.begin(workspace,artifact);
    const releasePlan=()=>bufferPlan.discard();this.cancelBufferPlan=releasePlan;
    const origin=meshOriginOffset(model.parts);
    const shapes = await Promise.all(model.parts.map(async (part, index): Promise<Shapes> => {
      const buffers = Object.fromEntries(await Promise.all(Object.entries(part.mesh.buffers).map(async ([key, info]) => {
        const data = await bufferPlan.load(info);
        if (data.byteLength !== info.bytes || data.byteLength % 4) throw new Error('Invalid mesh artifact');
        return [key, ['triangles', 'triangles_per_face', 'segments_per_edge', 'face_types', 'edge_types'].includes(key) ? new Uint32Array(data) : new Float32Array(data)];
      })));
      // An STL aliases its triangle vertices as object vertices. Cadpad has
      // no vertex selection mode, so skip the vendor's hidden point cloud.
      if(part.accuracy==='mesh'&&part.mesh.buffers.obj_vertices?.handle===part.mesh.buffers.vertices?.handle){
        delete buffers.obj_vertices;
      }
      const path = `/model/${part.id}`;
      rawBuffers.set(part.instance_id,buffers as MeshBuffers);
      paths.set(path, part);
      return { version: 3, id: path, name: part.name, type: 'shapes', subtype: 'solid',
        shape: { ...buffers, edge_types: Array.from(buffers.edge_types || []) } as Shape,
        state: [1, 1], color: ['#b7c8d2', '#e5ae69', '#94baa6'][index % 3], alpha: 1, width: 0.9,
        loc: [placeAtOrigin(part.position, origin), [0, 0, 0, 1]] };
    })).catch(error=>{bufferPlan.discard();throw error;});
    if (sequence !== this.loadSequence || this.disposed){bufferPlan.discard();return;}
    if(shapes.length)onStage?.('buffers');
    try{for(const [instance,buffers] of rawBuffers)picking.set(instance,preparePicking(buffers,topology.get(instance)!));}
    catch(error){for(const item of picking.values())item.dispose();bufferPlan.discard();throw error;}
    // Read interaction state at the replacement boundary, after asynchronous
    // fetching. Navigation and visibility changes made while loading survive.
    const preserve=!!workspace&&workspace===this.pickingWorkspace&&revision===this.revision&&model.parts.length>0;
    const hidden=preserve?new Set(this.parts.filter(part=>!this.visible.has(part.instance_id)).map(part=>part.instance_id)):new Set<string>();
    const keep=this.keepNextCamera&&!preserve;this.keepNextCamera=false;
    if(keep){
      // With nothing presented (an empty revision), the earlier kept camera carries over.
      if(this.presented){this.rememberCamera();this.rememberFrame();}
      else if(!this.keptFrame)this.repairCamera=null;
    }else{
      this.keptFrame=null;
      if(preserve&&this.presented)this.rememberCamera();
      else if(!preserve)this.repairCamera=null;
    }
    const selected=preserve?this.selectedEntity:null;
    const retained=retainSceneSelection(model,revision,selected,preserve,hidden);
    const retainedSelection=retained.selection;
    const clearSelection=retained.clear;
    this.clearRebuildIndicator();
    this.presented=false;this.orbitPivot.end();this.zoomAnchor=null;this.cancelCameraFrame();
    this.clearHighlights();this.clearBadges();this.clearCalloutTags();this.cancelHover();
    // Face and edge ids belong to one revision, so a callout never moves to a new one.
    if(revision!==this.revision||workspace!==this.pickingWorkspace)this.callouts=[];
    if(revision!==this.revision||workspace!==this.pickingWorkspace)this.parameterTargets=null;
    // References are revision scoped; the owner re-sends whatever survives.
    if(revision!==this.revision)this.references=this.references.filter(entity=>entity.revision===revision);
    for(const item of this.pickGeometry.values())item.dispose();
    this.clearAnnotations();this.clearReview();
    if(!preserve)this.clearRulerMeasurement();
    this.groundGrid.mesh.removeFromParent();
    if(!workspace||workspace!==this.pickingWorkspace){this.renderStorage?.dispose();this.renderStorage=null;}
    this.renderStorage?.beginSwap();
    this.renderedBuffers?.dispose();this.renderedBuffers=null;
    try{if (this.parts.length) this.viewer.clear();}
    catch(error){for(const item of picking.values())item.dispose();this.renderStorage?.finishSwap();bufferPlan.discard();throw error;}
    this.parts = model.parts;
    this.meshOrigin = origin;
    this.model = model;
    this.paths = paths;
    this.instancePaths = new Map([...paths].map(([path,part])=>[part.instance_id,path]));
    this.pickGeometry = picking;
    this.pickingPool=preparePicking;this.pickingWorkspace=workspace;
    this.revision = revision;
    this.clearPressMarker();this.cancelDrag();this.cancelSimulationFrame();if(!preserve)this.motion=null;
    this.selectedEntity=retainedSelection;this.selected=retainedSelection?.instance_id??null;this.hovered=null;
    if(clearSelection)this.onSelect(null,'replacement');
    this.visible = new Set(model.parts.filter(part=>!hidden.has(part.instance_id)).map(part=>part.instance_id));
    if (!shapes.length){this.clearRulerMeasurement();this.renderStorage?.finishSwap();this.setAdvancedTools(this.advancedTools);bufferPlan.commit();bufferPlan.discard();if(this.cancelBufferPlan===releasePlan)this.cancelBufferPlan=null;return;}
    this.preparingRender=true;
    try{this.viewer.render({ version: 3, id: '/model', name: 'Model', parts: shapes,
      loc: [[0, 0, 0], [0, 0, 0, 1]] }, { edgeColor: 0x8a9099, metalness: 0.15, roughness: 0.65 },
      { up: 'Z', ortho: true, control: 'orbit', axes: false, grid: [false, false, false] });
    }catch(error){bufferPlan.discard();throw error;}finally{this.preparingRender=false;this.renderStorage?.finishSwap();}
    if(this.contextLost){bufferPlan.discard();throw new Error('The graphics connection was interrupted while preparing the view.');}
    this.presented=true;
    const controls=this.viewer.rendered.controls;
    controls.removeChangeListener();
    controls.addChangeListener(this.cameraChanged);
    this.viewer.scene.add(this.annotationGroup);
    this.viewer.scene.add(this.rulerGroup);
    this.groundGrid.visible=this.grid;
    this.viewer.scene.add(this.groundGrid.mesh);
    // A repair resumes at the current canonical pose; it must not replay a
    // paused simulation's previous interpolation interval.
    if(this.motion)this.applyPoses(this.motion.poses);
    if(this.repairCamera){
      const camera=this.repairCamera,frame=this.keptFrame;
      let {position,target,zoom}=camera;
      if(frame){
        // Display = world + origin, and zoom 1 frames the radius: keep the same world view at the same scale.
        const shift=origin.map((value,axis)=>value-frame.origin[axis]) as Vec3;
        position=placeAtOrigin(position,shift);target=placeAtOrigin(target,shift);
        const growth=this.viewer.bb_radius/frame.radius;
        zoom*=growth;
        // Orthographic distance does not change the picture. Back away from a larger model so it cannot cross the near plane.
        if(camera.orthographic&&growth>1)position=position.map((value,axis)=>target[axis]+(value-target[axis])*growth) as Vec3;
      }
      this.viewer.switchCamera(camera.orthographic);this.viewer.setCameraLocationSettings(position,camera.quaternion,target,zoom);
      // A model that moved or shrank out of the kept view would leave an empty canvas.
      if(frame&&!this.modelInView()){this.viewer.presetCamera('iso');this.frameVisible();}
      this.keptFrame=null;
    }
    else this.viewer.presetCamera('iso');
    this.viewer.glassMode(true);
    this.setAdvancedTools(this.advancedTools);
    if(this.transparent)this.viewer.setTransparent(true,false);
    for(const [path,part] of this.paths)if(!this.visible.has(part.instance_id))setRenderedVisibility(this.viewer,path,false);
    if(!this.repairCamera)this.frameVisible();
    this.highlight(this.selectedEntity,false);
    this.drawMotionHints();
    this.drawReferences();
    this.drawParameterHighlight();
    this.drawCallouts();
    this.refreshAnnotations();
    this.syncRuler();
    this.paintMeasure(false);
    this.cancelCameraFrame();
    if(this.rebuild)this.showRebuildIndicator();
    this.viewer.update(true);
    onStage?.('draw');
    bufferPlan.commit();bufferPlan.discard();if(this.cancelBufferPlan===releasePlan)this.cancelBufferPlan=null;
    this.repairCamera=null;
  }

  private ray(event:PointerEvent):Ray{
    const rect = this.viewer.renderer.domElement.getBoundingClientRect();
    this.raycaster.setFromCamera(new THREE.Vector2((event.clientX-rect.left)/rect.width*2-1, -(event.clientY-rect.top)/rect.height*2+1), this.viewer.camera.getCamera());
    return {origin:this.raycaster.ray.origin.toArray() as Vec3,direction:this.raycaster.ray.direction.toArray() as Vec3};
  }
  private pick(event:PointerEvent,mode:SelectionMode=this.selectionMode):Entity|null {
    if(!this.presented)return null;
    const rect=this.viewer.renderer.domElement.getBoundingClientRect();
    const hit=pickTopology(this.viewer.camera.getCamera(),new THREE.Vector2((event.clientX-rect.left)/rect.width*2-1,-(event.clientY-rect.top)/rect.height*2+1),rect,mode,this.pickInstances());
    return hit?{revision:this.revision,...hit}:null;
  }
  /** Fill: a face grows up to drawn edges, and an edge grows along its tangent chain. */
  setFillSelection(enabled:boolean){
    if(this.fillFaces===enabled)return;
    this.fillFaces=enabled;this.cancelHover();this.setHover(null);
  }
  private fillRegion(entity:Entity|null):Entity[]{
    if(!entity||!this.fillFaces)return entity?[entity]:[];
    const kind=entity.entity_id.startsWith('face:')?'face':entity.entity_id.startsWith('edge:')?'edge':'';
    if(!kind)return [entity];
    const geometry=this.pickGeometry.get(entity.instance_id);
    const region=geometry?.fillRegion(entity.entity_id)??[];
    return region.length?region.map(entity_id=>({...entity,entity_id})):[entity];
  }
  setSelectionMode(mode:SelectionMode){
    if(this.selectionMode===mode)return;
    this.selectionMode=mode;this.cancelHover();this.setHover(null);
    // The selection survives a mode change, so faces and edges can be referenced together.
    if(this.rulerAnchor)this.clearRulerAnchor();
    else this.updateRulerHint();
  }
  private clearHighlights(kind?:HighlightKind){
    if(kind===undefined||kind==='hover')this.hideHoverOverlay();
    this.highlights=this.highlights.filter(item=>{
      if(kind!==undefined&&item.kind!==kind)return true;
      item.object.removeFromParent();
      if(item.object.geometry===this.hoverChain){this.hoverChain.dispose();this.hoverChain=null;}
      // Cached overlays and materials are shared across hover moves and owned
      // elsewhere; only per-highlight views are disposable.
      if(item.owned){
        item.object.geometry.dispose();
        for(const material of Array.isArray(item.object.material)?item.object.material:[item.object.material])material.dispose();
      }
      return false;
    });
  }
  private cachedMaterial<T extends THREE.Material>(key:string,create:()=>T):T{
    const existing=this.materials.get(key);if(existing)return existing as T;
    const material=create();this.materials.set(key,material);return material;
  }
  private hideHoverOverlay(){this.hoverMesh?.removeFromParent();}
  private releaseHoverOverlay(){
    this.hideHoverOverlay();this.hoverMesh=null;this.hoverAttribute=null;
    this.hoverGeometry.dispose();this.hoverGeometry=new THREE.BufferGeometry();
  }
  private ensureHoverCapacity(floats:number){
    if(this.hoverAttribute&&this.hoverAttribute.array.length>=floats)return;
    let capacity=Math.max(1024,this.hoverAttribute?.array.length??0);
    while(capacity<floats)capacity*=2;
    this.hoverGeometry.dispose();
    const geometry=new THREE.BufferGeometry();
    const attribute=new THREE.BufferAttribute(new Float32Array(capacity),3).setUsage(THREE.DynamicDrawUsage);
    geometry.setAttribute('position',attribute);
    this.hoverGeometry=geometry;this.hoverAttribute=attribute;
    if(this.hoverMesh)this.hoverMesh.geometry=geometry;
  }
  private drawHoverOverlay(items:Entity[]){
    const first=items.length?this.highlightTarget(items[0]):null;if(!first)return;
    const {kind}=first;
    if(kind==='edge'){
      const same=items.length>1&&items.every(item=>item.instance_id===items[0].instance_id&&item.entity_id.startsWith('edge:'));
      if(!same){for(const item of items)this.drawEntity(item,'hover');return;}
      const indexes=items.map(item=>Number(item.entity_id.slice(5)));
      let vertices=0;for(const index of indexes)vertices+=first.geometry.overlayVertexCount('edge',index);
      if(!vertices)return;
      const positions=new Float32Array(vertices*3);let written=0;
      for(const index of indexes)written+=first.geometry.copyOverlay('edge',index,positions.subarray(written*3));
      if(written!==vertices)return;
      const entity=items[0],capability=this.motion?partMotion(this.motion,entity.instance_id):null;
      const color=this.manipulate?(capability?.kind==='draggable'?'#0b9b83':capability?.kind==='linked'?'#b88830':'#8591a0'):'#f4c76c';
      const stroke=strokeGeometry(pairFloats(positions.subarray(0,written*3)));
      this.hoverChain=stroke;this.addHighlight(first.parent,this.overlayStroke(stroke,color,3.2),'hover',false);return;
    }
    if(kind==='part'&&!first.geometry.buffers.triangles?.length){
      for(const item of items)this.drawEntity(item,'hover');return;
    }
    const prefix=kind==='face'?'face:':'part:';
    const same=items.every(item=>item.instance_id===items[0].instance_id&&item.entity_id.startsWith(prefix));
    if(!same){for(const item of items)this.drawEntity(item,'hover');return;}
    // A fill region shares one instance/geometry; parsing ids avoids repeating
    // the path lookup for every face in a large region.
    const overlays=items.map(item=>({geometry:first.geometry,index:Number(item.entity_id.slice(prefix.length))}));
    let vertices=0;for(const overlay of overlays)vertices+=overlay.geometry.overlayVertexCount(kind,overlay.index);
    if(!vertices)return;
    this.ensureHoverCapacity(vertices*3);
    const array=this.hoverAttribute!.array as Float32Array;let written=0;
    for(const overlay of overlays)written+=overlay.geometry.copyOverlay(kind,overlay.index,array.subarray(written*3));
    if(written!==vertices)return;
    this.hoverGeometry.setDrawRange(0,written);
    this.hoverAttribute!.clearUpdateRanges();this.hoverAttribute!.addUpdateRange(0,written*3);this.hoverAttribute!.needsUpdate=true;
    const entity=items[0],capability=this.motion?partMotion(this.motion,entity.instance_id):null;
    const color=this.manipulate?(capability?.kind==='draggable'?'#0b9b83':capability?.kind==='linked'?'#b88830':'#8591a0'):'#f4c76c';
    const opacity=kind==='face'?0.38:0.22;
    const material=this.cachedMaterial(`fill:${color}:${opacity}`,()=>new THREE.MeshBasicMaterial({color,transparent:true,opacity,depthWrite:false,side:THREE.DoubleSide,polygonOffset:true,polygonOffsetFactor:-2,polygonOffsetUnits:-2}));
    if(!this.hoverMesh){this.hoverMesh=new THREE.Mesh(this.hoverGeometry,material);this.hoverMesh.raycast=()=>{};this.hoverMesh.frustumCulled=false;}
    this.hoverMesh.material=material;this.hoverMesh.renderOrder=10;
    if(this.hoverMesh.parent!==first.parent)first.parent.add(this.hoverMesh);
  }
  private overlayStroke(geometry:THREE.BufferGeometry|null,color:string,width:number){
    if(!geometry)return null;
    const material=this.cachedMaterial(`stroke:${color}:${width}`,strokeMaterial);
    material.uniforms.color.value.set(color);material.uniforms.width.value=width;
    const mesh=strokeMesh(geometry,material);mesh.renderOrder=20;
    return mesh;
  }
  private addHighlight(parent:THREE.Object3D,object:THREE.Mesh|null,kind:HighlightKind,owned=true){
    if(!object)return;
    object.raycast=()=>{};parent.add(object);this.highlights.push({object,kind,owned});
    if(this.parameterFocus&&(kind==='selected'||kind==='reference'))object.visible=false;
    if(kind!=='hover'&&kind!=='suggest'){
      // Badges track camera and pose changes from whichever selected highlight
      // draws first in a frame; never culled so offscreen badges still hide.
      object.frustumCulled=false;
      const before=object.onBeforeRender;
      object.onBeforeRender=(...args)=>{const frame=args[0].info.render.frame;if(this.badgeRenderFrame!==frame){this.badgeRenderFrame=frame;this.projectBadges();this.projectCallouts();}before.apply(object,args);};
    }
  }
  private highlightTarget(entity:Entity|null){
    if(!this.presented||!entity||entity.revision!==this.revision||!this.visible.has(entity.instance_id))return null;
    const path=this.instancePaths.get(entity.instance_id);
    const geometry=this.pickGeometry.get(entity.instance_id);if(!path||!geometry)return null;
    const parent=this.viewer.nestedGroup.groups[path];if(!parent)return null;
    const [kind,indexText]=entity.entity_id.split(':');
    return {parent,geometry,kind:kind as SelectionMode,index:Number(indexText)};
  }
  /** Draws one entity and returns its part-local center for badge placement. */
  private drawEntity(entity:Entity|null,kindOf:HighlightKind,tint?:string):{parent:THREE.Object3D;anchor:THREE.Vector3}|null{
    const target=this.highlightTarget(entity);if(!target)return null;
    const {parent,geometry,kind,index}=target,hover=kindOf==='hover',motionHint=kindOf==='motion',suggest=kindOf==='suggest',parameter=kindOf==='parameter',callout=kindOf==='callout';
    const capability=entity&&this.motion?partMotion(this.motion,entity.instance_id):null;
    const color=tint??(parameter?'#d0389a':kindOf==='measure'||suggest?'#c45c26':motionHint?'#0b9b83':hover&&this.manipulate?(capability?.kind==='draggable'?'#0b9b83':capability?.kind==='linked'?'#b88830':'#8591a0'):hover?'#f4c76c':'#2484c5');
    const mesh=geometry.overlay(kind,index);if(!mesh)return null;
    // Hover is a per-frame preview across potentially tens of thousands of
    // surfaces. Anchors and boundary strokes are only consumed by committed
    // highlights, so skip both to keep the orange preview immediate.
    const anchor=hover||parameter?new THREE.Vector3():geometry.center(kind,index)??new THREE.Vector3();
    if(kind==='edge'||kind==='part'&&!geometry.buffers.triangles?.length){
      // Edges and wires have no fill, so hover still needs their stroke.
      const stroke=geometry.outline(kind,index,fill=>fill?strokeGeometry(segmentPairs(fill.getAttribute('position') as THREE.BufferAttribute)):null);
      this.addHighlight(parent,this.overlayStroke(stroke,color,suggest?2:kind==='edge'?3.2:2.2),kindOf,false);
      return {parent,anchor};
    }
    const opacity=parameter||callout?(kind==='face'?0.7:0.32):suggest?0.18:kindOf==='measure'?0.42:motionHint?0.10:kind==='face'?(hover?0.38:0.5):(hover?0.22:0.32);
    const material=this.cachedMaterial(`fill:${color}:${opacity}`,()=>new THREE.MeshBasicMaterial({color,transparent:true,opacity,depthWrite:false,side:THREE.DoubleSide,polygonOffset:true,polygonOffsetFactor:-2,polygonOffsetUnits:-2}));
    const fill=new THREE.Mesh(mesh,material);
    fill.renderOrder=motionHint?8:10;this.addHighlight(parent,fill,kindOf,false);
    if((parameter||callout)&&kind==='face'){
      // Bores and other covered faces stay readable through the part.
      const through=new THREE.Mesh(mesh,this.cachedMaterial(`through:${color}`,()=>new THREE.MeshBasicMaterial({color,transparent:true,opacity:0.22,depthTest:false,depthWrite:false,side:THREE.DoubleSide})));
      through.renderOrder=9;this.addHighlight(parent,through,kindOf,false);
    }
    if(!hover){
      const stroke=geometry.outline(kind,index,fill=>strokeGeometry(kind==='face'?(fill?faceBoundary(fill):[]):pairFloats(geometry.buffers.edges??[])));
      // Strokes are never depth tested, so bores and hidden faces still read through the part.
      this.addHighlight(parent,this.overlayStroke(stroke,color,suggest?1.5:(parameter||callout)&&kind==='face'?2.6:kind==='face'?2.2:1.7),kindOf,false);
    }
    return {parent,anchor};
  }
  private drawMotionHints(){
    this.clearHighlights('motion');
    if(!this.presented||!this.manipulate||!this.motion||this.motion.mode!=='manipulate'||this.motion.playback)return;
    for(const part of this.parts)if(manipulationJoint(this.motion,part.instance_id))this.drawEntity({revision:this.revision,instance_id:part.instance_id,entity_id:'part:0'},'motion');
  }
  private updateMotionStatus(entity:Entity|null){
    if(this.hoverStatusElement)this.hoverStatusElement.hidden=this.manipulate;
    const element=this.motionStatusElement;if(!element)return;
    element.hidden=!this.manipulate;
    if(!this.manipulate)return;
    if(!entity||!this.motion){element.textContent='Teal parts can be dragged · fixed parts stay in place';return;}
    const name=this.parts.find(part=>part.instance_id===entity.instance_id)?.name||entity.instance_id;
    const capability=partMotion(this.motion,entity.instance_id),joint=capability.joint;
    const action=joint?.kind==='revolute'?'rotate':joint?.kind==='path'?'move along its track':'slide';
    element.textContent=capability.kind==='draggable'?`${name} · Drag to ${action}`:capability.kind==='linked'?`${name} · Follows the mechanism · drag a teal part to move it`:`${name} · Fixed · cannot be dragged`;
  }
  private highlight(entity:Entity|null,hover:boolean){
    this.clearHighlights(hover?'hover':'selected');
    // Hover previews the whole fill region; selections arrive as references.
    if(hover){
      const region=this.facePicker?(entity?[entity]:[]):this.fillRegion(entity).filter(item=>!this.references.some(reference=>sameEntity(reference,item)));
      this.drawHoverOverlay(region);return;
    }
    const drawn=this.drawEntity(this.facePicker?null:entity,'selected');
    this.primaryAnchor=drawn;this.drawReferences();
  }
  /**
   * References are everything the user has selected for the assistant. The
   * primary selection is drawn by highlight(); the rest share its color, and
   * every non-omitted reference carries a letter badge matching the assistant composer.
   */
  setReferences(entities:Entity[],unlettered:Entity[]=[],labels?:string[]){
    this.references=entities.map(entity=>({...entity}));
    this.unlettered=unlettered.map(entity=>({...entity}));
    this.referenceLabels=labels?.slice();
    this.drawReferences();
    if(this.presented)this.viewer.update(true);
  }
  /**
   * Point at named geometry for the reader of a reply; an empty list clears.
   * Returns the labels with nothing on screen, such as those of a hidden part.
   */
  setCallouts(callouts:Callout[],options:{frame?:boolean;view?:ViewDirection|null}={}):string[]{
    this.callouts=callouts.map(item=>({...item,entities:item.entities.map(entity=>({...entity}))}));
    if(!this.presented)return callouts.map(item=>item.label);
    if(callouts.length){
      if(options.view)this.view(options.view);
      if(options.frame)this.frameCallouts();
    }
    const missing=this.drawCallouts();
    this.viewer.update(true);
    return missing;
  }
  private drawCallouts(){
    this.clearHighlights('callout');this.clearCalloutTags();
    const missing:string[]=[];
    if(!this.presented||this.reviewing)return missing;
    for(const {label,color,entities} of this.callouts){
      const parts=new Map<THREE.Object3D,THREE.Vector3[]>();
      for(const entity of entities){
        const drawn=this.drawEntity(entity,'callout',color);if(!drawn)continue;
        const anchors=parts.get(drawn.parent);
        if(anchors)anchors.push(drawn.anchor);else parts.set(drawn.parent,[drawn.anchor]);
      }
      if(!parts.size)missing.push(label);
      for(const [parent,anchors] of parts){
        const anchor=anchors.reduce((sum,point)=>sum.add(point),new THREE.Vector3()).divideScalar(anchors.length);
        const element=document.createElement('span'),stem=document.createElement('i');
        element.className='callout';element.style.setProperty('--callout',color);element.style.visibility='hidden';
        element.append(label,stem);this.calloutLayer.appendChild(element);
        this.calloutTags.push({element,stem,parent,anchor});
      }
    }
    this.projectCallouts();
    return missing;
  }
  private clearCalloutTags(){this.calloutLayer.replaceChildren();this.calloutTags=[];}
  private projectCallouts(){
    if(!this.presented||!this.calloutTags.length)return;
    const canvas=this.viewer.renderer.domElement.getBoundingClientRect(),host=this.container.getBoundingClientRect();
    const shown=this.calloutTags.flatMap(tag=>{
      const point=this.badgePoint(tag.anchor,tag.parent,canvas.width,canvas.height);
      tag.element.style.visibility=point?'visible':'hidden';
      return point?[{tag,request:{...point,w:tag.element.offsetWidth,h:tag.element.offsetHeight}}]:[];
    });
    placeCallouts(shown.map(item=>item.request),canvas.width).forEach((place,index)=>{
      const {tag,request}=shown[index];
      tag.element.style.transform=`translate(${place.x-request.w/2+canvas.left-host.left}px, ${place.y+canvas.top-host.top}px)`;
      tag.stem.style.height=`${place.stem}px`;tag.stem.style.left=`${request.x-place.x+request.w/2}px`;
    });
  }
  /** Center the callouts, with enough of the model around them to tell where they are. */
  private frameCallouts(){
    this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
    const box=new THREE.Box3();
    for(const {entities} of this.callouts)for(const entity of entities)this.expandByEntity(box,entity);
    if(box.isEmpty())return;
    const size=box.getSize(new THREE.Vector3()).length(),model=this.visibleBox().getSize(new THREE.Vector3()).length();
    this.frameBox(box.expandByScalar(Math.max(size*0.15,model*0.08)));
  }
  /** Grow a world box to hold one entity. False when the entity is not shown. */
  private expandByEntity(box:THREE.Box3,entity:Entity){
    const target=this.highlightTarget(entity),geometry=target?.geometry.overlay(target.kind,target.index);
    if(!target||!geometry)return false;
    const mesh=new THREE.Mesh(geometry);mesh.applyMatrix4(target.parent.matrixWorld);box.expandByObject(mesh);
    return true;
  }
  /** Highlight a native repair candidate or feature role in the real canvas.
   * Resolves the published role entity for every matching occurrence; unmatched
   * targets clear the highlight and a stale workspace/revision is ignored. */
  setCandidateHighlight(target:NativeFeatureTarget|null){
    if(!this.presented)return;
    if(target){
      const resolution=resolveNativeFeatureTarget(this.parts,this.revision,target,this.pickingWorkspace);
      if(resolution.stale)return;
      this.clearHighlights('suggest');
      for(const entity of resolution.entities)if(this.visible.has(entity.instance_id))this.drawEntity(entity,'suggest');
    }else this.clearHighlights('suggest');
    this.viewer.update(true);
  }
  /** Show what a model parameter drives; null clears. A stale workspace/revision is ignored. */
  setParameterHighlight(targets:NativeParameterTarget[]|null){
    if(!targets)this.parameterTargets=null;
    if(!this.presented)return;
    if(targets){
      if(resolveNativeParameterTargets(this.parts,this.revision,targets,this.pickingWorkspace).stale)return;
      this.parameterTargets=targets.slice();
    }
    this.drawParameterHighlight();
    this.viewer.update(true);
  }
  private drawParameterHighlight(){
    this.clearHighlights('parameter');
    const {entities,located}=!this.presented||!this.parameterTargets?{entities:[],located:[]}:resolveNativeParameterTargets(this.parts,this.revision,this.parameterTargets,this.pickingWorkspace);
    for(const entity of entities)this.drawEntity(entity,'parameter');
    for(const instance of located)this.drawParameterFrame(instance);
    // A selected part is filled blue, which would bury the faces being pointed at.
    this.parameterFocus=this.highlights.some(item=>item.kind==='parameter');
    this.syncParameterFocus();
  }
  private syncParameterFocus(){
    for(const item of this.highlights)if(item.kind==='selected'||item.kind==='reference')item.object.visible=!this.parameterFocus;
  }
  /** Bounding frame around a part whose driven feature has no face of its own left. */
  private drawParameterFrame(instance_id:string){
    const target=this.highlightTarget({revision:this.revision,instance_id,entity_id:'part:0'}),fill=target?.geometry.overlay('part',0);
    if(!target||!fill)return;
    fill.computeBoundingBox();
    const box=fill.boundingBox;if(!box||box.isEmpty())return;
    const corner=(index:number)=>new THREE.Vector3(index&1?box.max.x:box.min.x,index&2?box.max.y:box.min.y,index&4?box.max.z:box.min.z);
    const segments=[];
    for(let index=0;index<8;index++)for(const bit of [1,2,4])if(!(index&bit))segments.push({start:corner(index),end:corner(index|bit)});
    const material=strokeMaterial();material.uniforms.color.value.set('#d0389a');material.uniforms.width.value=1.5;
    const frame=strokeMesh(strokeGeometry(segments),material);frame.renderOrder=20;
    this.addHighlight(target.parent,frame,'parameter');
  }
  /** Preview a hovered feature from the native feature tree without mutating selection. */
  setNativeHover(target:NativeFeatureTarget|null){
    if(!this.presented)return;
    if(target){
      const resolution=resolveNativeFeatureTarget(this.parts,this.revision,target,this.pickingWorkspace);
      if(resolution.stale)return;
      this.clearHighlights('hover');
      const visible=resolution.entities.filter(entity=>!!this.highlightTarget(entity));
      if(visible.length)this.drawHoverOverlay(visible);
    }else this.clearHighlights('hover');
    this.viewer.update(true);
  }
  /** Temporarily route clicks of `mode` and badges to a composer without changing the viewport selection. */
  beginFacePicking(faces:FaceBadge[],pick:(entity:Entity,keepPicking:boolean)=>FaceBadge[],mode:SelectionMode='face'){
    this.cancelDrag();this.cancelMarquee();
    const picker={faces,pick,mode};
    this.facePicker=picker;
    const refresh=()=>{
      this.cancelHover();this.setHover(null);
      this.manipulationCursor(this.manipulate?'grab':'');
      this.highlight(this.selectedEntity,false);
      if(this.presented)this.viewer.update(true);
    };
    refresh();
    return ()=>{
      if(this.disposed||this.facePicker!==picker)return;
      this.facePicker=null;refresh();
    };
  }
  private clearBadges(){this.badgeLayer.replaceChildren();this.badges=[];this.primaryAnchor=null;}
  private drawReferences(){
    this.clearHighlights('reference');
    const primary=this.primaryAnchor;this.clearBadges();this.primaryAnchor=primary;
    // Letters count only references the assistant will receive, so badges
    // always match the letters in the composer and sent message.
    const isLettered=(entity:Entity)=>!!this.facePicker||!this.unlettered.some(item=>sameEntity(item,entity));
    const faces=this.facePicker?.faces;
    const entities=faces?faces.map(face=>face.entity):this.references;
    let next=0;
    entities.forEach((entity,entityIndex)=>{
      const primary=!faces&&sameEntity(entity,this.selectedEntity);
      const drawn=primary?this.primaryAnchor:this.drawEntity(entity,'reference');
      if(!isLettered(entity))return;
      const index=next++;
      if(!drawn)return;
      const letter=faces?.[entityIndex]?.label||this.referenceLabels?.[entityIndex]||referenceLetter(index),element=document.createElement('span');
      element.className='reference-badge';element.textContent=letter;element.style.visibility='hidden';
      this.badgeLayer.appendChild(element);this.badges.push({element,anchor:drawn.anchor,parent:drawn.parent,letter,instance:entity.instance_id});
    });
    this.badgeRenderFrame=-1;this.projectBadges();
  }
  private badgePoint(anchor:THREE.Vector3,parent:THREE.Object3D,width:number,height:number){
    const camera=this.viewer.camera.getCamera(),world=anchor.clone().applyMatrix4(parent.matrixWorld);
    if(world.clone().applyMatrix4(camera.matrixWorldInverse).z>=0)return null;
    const p=world.project(camera);
    if(Math.abs(p.x)>1.05||Math.abs(p.y)>1.05)return null;
    return {x:(p.x+1)*width/2,y:(1-p.y)*height/2};
  }
  private projectBadges(){
    if(!this.presented||!this.badges.length)return;
    const canvas=this.viewer.renderer.domElement.getBoundingClientRect(),host=this.container.getBoundingClientRect();
    for(const badge of this.badges){
      const point=this.badgePoint(badge.anchor,badge.parent,canvas.width,canvas.height);
      badge.element.style.visibility=point&&this.visible.has(badge.instance)?'visible':'hidden';
      if(point)badge.element.style.transform=`translate(${point.x+canvas.left-host.left}px, ${point.y+canvas.top-host.top}px) translate(-50%, -50%)`;
    }
  }
  private queueCameraFrame=()=>{
    if(!this.presented||this.cameraFrame!==null)return;
    this.cameraFrame=requestAnimationFrame(()=>{
      this.cameraFrame=null;
      if(this.presented)this.viewer.update(true);
    });
  };
  // The controls report a change before the frame is drawn, so the correction never shows as a jump.
  private cameraChanged=()=>{
    if(this.presented)this.orbitPivot.change(this.viewer.camera.getCamera(),this.viewer.rendered.controls.getTarget());
    this.queueCameraFrame();
  };
  private beginOrbit(event:PointerEvent){
    if(event.isPrimary===false||event.target!==this.viewer.renderer.domElement)return;
    this.orbitPivot.begin(this.viewer.camera.getCamera(),this.viewer.rendered.controls.getTarget(),this.pickSurface(event)?.world??null);
  }
  private cancelCameraFrame(){
    if(this.cameraFrame!==null)cancelAnimationFrame(this.cameraFrame);
    this.cameraFrame=null;
  }
  private wheel=(event:WheelEvent)=>{
    this.cancelHover();
    if(this.hovered)this.setHover(null,this.queueCameraFrame);
    this.beginWheelZoom(event);
  };
  /** Runs before the controls see the wheel event; they zoom within it and wheelEnd closes it. */
  private beginWheelZoom(event:WheelEvent){
    if(!this.presented||this.orbitPivot.active||event.target!==this.viewer.renderer.domElement)return;
    // One scroll keeps its anchor, even when a part grows under a cursor that started on empty space.
    const last=this.zoomAnchor;
    const same=last&&last.x===event.clientX&&last.y===event.clientY&&event.timeStamp-last.time<200;
    const point=same?last.point:this.pickSurface(event)?.world??null;
    this.zoomAnchor={x:event.clientX,y:event.clientY,time:event.timeStamp,point};
    this.wheelZooming=true;
    this.orbitPivot.beginZoom(this.viewer.camera.getCamera(),this.viewer.rendered.controls.getTarget(),point);
  }
  private wheelEnd=()=>{
    if(!this.wheelZooming)return;
    this.wheelZooming=false;this.orbitPivot.end();
  };
  private setHover(entity:Entity|null,paint=()=>this.viewer.update(true,false)){
    if(entity?.instance_id===this.hovered?.instance_id&&entity?.entity_id===this.hovered?.entity_id)return;
    this.hovered=entity;this.updateMotionStatus(entity);this.highlight(!this.facePicker&&(sameEntity(entity,this.selectedEntity)||this.references.some(item=>sameEntity(item,entity)))?null:entity,true);if(this.presented)paint();
  }
  private cancelHover(){if(this.hoverFrame!==null)cancelAnimationFrame(this.hoverFrame);this.hoverFrame=null;this.hoverEvent=null;}
  private pointerLeave=()=>{this.cancelHover();this.setHover(null);this.updateMotionStatus(null);if(!this.drag&&!this.rulerDrag){this.manipulationCursor('');if(!this.marquee)this.clearPressMarker();}};
  private manipulationCursor(cursor:string){const next=this.facePicker||(this.ruler&&!this.manipulate&&!cursor)?'crosshair':cursor;this.host.style.cursor=next;this.viewer.renderer.domElement.style.cursor=next;}

  private pickInstances(){
    return [...this.paths].filter(([,part])=>this.visible.has(part.instance_id)).flatMap(([path,part])=>{
      const group=this.viewer.nestedGroup.groups[path],geometry=this.pickGeometry.get(part.instance_id);
      return group&&geometry?[{instance_id:part.instance_id,matrix:group.matrixWorld,geometry}]:[];
    });
  }
  private showPressMarker(event:PointerEvent){
    const bounds=this.container.getBoundingClientRect();
    this.pressedPointer=event.pointerId;this.pressMarker.hidden=false;this.pressMarker.dataset.state='pressed';
    this.pressMarker.style.left=`${event.clientX-bounds.left}px`;this.pressMarker.style.top=`${event.clientY-bounds.top}px`;
  }
  private clearPressMarker(){this.pressedPointer=null;this.pressMarker.hidden=true;}
  private pointerDown = (event: PointerEvent) => {
    if(!this.presented)return;
    if((event.target as Element).closest?.('.dimension-inspect'))return;
    if(this.drag||this.marquee){event.preventDefault();event.stopPropagation();return;}
    this.cancelHover();this.setHover(null);
    this.pointerStart = [event.clientX,event.clientY,performance.now()];
    if(!(event.target as Element).closest?.('button,input,select,.tcv_cad_toolbar,.tcv_cad_navigation'))this.showPressMarker(event);
    if(this.facePicker){this.beginOrbit(event);return;}
    // Bambu-style: Shift + left drag draws a selection rectangle. Capture early so
    // the orbit controller does not rotate the view for the same gesture.
    if(event.button===0&&event.shiftKey&&this.parts.length){
      event.preventDefault();event.stopPropagation();
      this.container.setPointerCapture(event.pointerId);
      this.marquee={pointer:event.pointerId,startX:event.clientX,startY:event.clientY,currentX:event.clientX,currentY:event.clientY,active:false,additive:event.metaKey||event.ctrlKey};
      return;
    }
    if(!this.manipulate||event.button!==0||!this.motion||this.motion.mode!=='manipulate'||this.motion.playback){this.tryRulerDown(event);if(!this.rulerDrag)this.beginOrbit(event);return;}
    // Move mode owns primary dragging, including misses. Never silently hand a
    // failed part pick to the camera controller. Topology filters are for inspect.
    event.preventDefault();event.stopPropagation();
    const entity=this.pick(event,'part'),joint=entity?manipulationJoint(this.motion,entity.instance_id):null;
    if(!entity||!joint){this.pressMarker.dataset.state='blocked';this.updateMotionStatus(entity);this.manipulationCursor(entity?'not-allowed':'default');return;}
    this.updateMotionStatus(entity);
    this.pressMarker.dataset.state='moving';
    this.manipulationCursor('grabbing');this.container.setPointerCapture(event.pointerId);
    const camera=this.viewer.camera.getCamera(),startRay=this.ray(event);
    const origin=new THREE.Vector3(...joint.origin_mm).project(camera),pixel=origin.clone();
    pixel.y+=2/Math.max(1,this.viewer.renderer.domElement.clientHeight);
    const scale=pixel.unproject(camera).distanceTo(origin.unproject(camera));const mmPerPixel=Number.isFinite(scale)&&scale>0?scale:1;
    const screenMap=joint.kind==='prismatic'?sliderScreenMap(startRay,joint.origin_mm,joint.axis_world):joint.kind==='path'?false:hingeScreenMap(startRay,joint.origin_mm,joint.axis_world);
    this.drag={pointer:event.pointerId,joint,startRay,startX:event.clientX,lastX:event.clientX,pathStart:joint.path?pathCoordinate(startRay,joint.path.samples,joint.coordinate,0,mmPerPixel):joint.coordinate,mmPerPixel,lastRaw:0,angle:0,target:joint.coordinate,screenMap};
    this.selectEntity(entity);this.onSelect(entity);
  };
  private pointerMove=(event:PointerEvent)=>{
    if(!this.presented)return;
    if(this.rulerDrag&&event.pointerId===this.rulerDrag.pointer){
      event.preventDefault();event.stopPropagation();
      if(!this.rulerDrag.moved&&Math.hypot(event.clientX-this.pointerStart[0],event.clientY-this.pointerStart[1])>4){this.rulerDrag.moved=true;this.clearHighlights('measure');}
      if(!this.rulerDrag.moved)return;
      const end=this.previewRulerDrag(event,this.rulerDrag);
      if(!end.hit)return;
      this.rulerDrag.last=end.hit;
      this.layoutRuler(this.rulerDrag.start.world,end.hit.world,'point',end.note);
      this.queueRulerFrame();
      return;
    }
    if(this.marquee&&event.pointerId===this.marquee.pointer){
      event.preventDefault();event.stopPropagation();
      this.marquee.currentX=event.clientX;this.marquee.currentY=event.clientY;
      if(!this.marquee.active&&Math.hypot(event.clientX-this.marquee.startX,event.clientY-this.marquee.startY)>4){
        this.marquee.active=true;this.marqueeElement.hidden=false;
      }
      if(this.marquee.active)this.updateMarqueeElement();
      return;
    }
    const drag=this.drag;if(!drag){
      if(event.buttons||(event.target as Element).closest?.('.dimension-inspect')){this.cancelHover();this.setHover(null);return;}
      this.hoverEvent=event;
      if(this.hoverFrame===null)this.hoverFrame=requestAnimationFrame(()=>{this.hoverFrame=null;const pointer=this.hoverEvent;this.hoverEvent=null;if(pointer&&!this.disposed&&this.parts.length){
        const entity=this.facePicker&&pointer.target!==this.viewer.renderer.domElement?null:this.pick(pointer,this.facePicker?this.facePicker.mode:this.manipulate?'part':this.selectionMode);
        this.setHover(entity);
        if(this.manipulate)this.manipulationCursor(entity&&this.motion&&manipulationJoint(this.motion,entity.instance_id)?'grab':entity?'not-allowed':'default');
      }});
      return;
    }
    if(event.pointerId!==drag.pointer)return;
    event.preventDefault();event.stopPropagation();const ray=this.ray(event),dx=event.clientX-drag.startX;
    let target=drag.target;
    if(drag.joint.kind==='path'&&drag.joint.path)target=drag.joint.coordinate+pathCoordinate(ray,drag.joint.path.samples,drag.target-drag.joint.coordinate+drag.pathStart,event.clientX-drag.lastX,drag.mmPerPixel)-drag.pathStart;
    else if(drag.joint.kind==='prismatic'){
      const delta=sliderDelta(drag.startRay,ray,drag.joint.origin_mm,drag.joint.axis_world,dx,drag.mmPerPixel,drag.screenMap?'screen':'ray');
      if(delta!==null)target=drag.joint.coordinate+delta;
    }else{
      const delta=hingeDelta(drag.startRay,ray,drag.joint.origin_mm,drag.joint.axis_world,dx,drag.mmPerPixel,drag.screenMap?'screen':'ray');
      if(delta.angle!==null){
        if(delta.fallback){drag.angle=delta.angle;drag.lastRaw=0;}
        else{drag.angle+=unwrapStep(drag.lastRaw,delta.angle);drag.lastRaw=delta.angle;}
      }
      target=drag.joint.coordinate+drag.angle;
    }
    drag.lastX=event.clientX;
    if(!this.motion)return;
    const preview=previewJoint(this.motion,drag.joint.id,target);
    if(preview.coordinate===drag.target)return;
    drag.target=preview.coordinate;
    // Open-tree previews stay local even when collision is configured; constrained
    // assemblies wait for the interactive server pose (check_collision=false).
    if(!this.motion.constraints&&this.motion.mode!=='simulate'&&!this.motion.playback)this.applyPoses(preview.poses);
    this.onJointTarget(drag.joint.id,preview.coordinate,drag.joint.unit,false);
  };
  private pointerUp = (event: PointerEvent) => {
    if(this.pressedPointer===event.pointerId)this.clearPressMarker();
    if(event.isPrimary!==false)this.orbitPivot.end();
    if(!this.presented)return;
    if((event.target as Element).closest?.('.dimension-inspect'))return;
    if(this.finishRulerGesture(event))return;
    if(this.marquee?.pointer===event.pointerId){
      event.preventDefault();event.stopPropagation();
      const marquee=this.marquee;this.cancelMarquee();
      if(marquee.active){this.commitMarquee(marquee);return;}
      // Shift+click without a drag keeps additive multi-select.
      if(!this.parts.length)return;
      const entity=this.pick(event);
      if(entity){this.onPick();if(!this.selectFill(entity,true))this.onSelect(entity,'additive');}
      return;
    }
    if(this.drag?.pointer===event.pointerId){event.preventDefault();event.stopPropagation();const drag=this.drag;this.cancelDrag();this.onJointTarget(drag.joint.id,drag.target,drag.joint.unit,true);return;}
    if(Math.hypot(event.clientX-this.pointerStart[0],event.clientY-this.pointerStart[1])>4||event.button!==0||!this.parts.length)return;
    const picker=this.facePicker;
    if(picker){
      if(event.target!==this.viewer.renderer.domElement)return;
      const picked=this.pick(event,picker.mode);
      if(picked){
        picker.faces=picker.pick(picked,event.shiftKey||event.metaKey||event.ctrlKey);
        if(this.facePicker===picker){this.drawReferences();this.viewer.update(true);}
      }
      return;
    }
    if(this.ruler){if(!event.altKey&&!event.shiftKey)this.onRulerClick(event,null);return;}
    const entity=this.pick(event),additive=event.metaKey||event.ctrlKey;
    if(entity)this.onPick();
    if(entity&&this.selectFill(entity,additive))return;
    // Additive clicks only report; the owner decides the new primary and references.
    if(additive){this.onSelect(entity,'additive');return;}
    this.selectEntity(entity);this.onSelect(entity);
  };
  private pointerCancel=(event:PointerEvent)=>{
    if(this.pressedPointer===event.pointerId)this.clearPressMarker();
    if(event.isPrimary!==false)this.orbitPivot.end();
    if(this.rulerDrag?.pointer===event.pointerId){const moved=this.rulerDrag.moved;this.cancelRulerGesture();if(moved){this.syncRuler();this.paintMeasure();}return;}
    if(this.marquee?.pointer===event.pointerId){this.cancelMarquee();return;}
    if(this.drag?.pointer===event.pointerId){const drag=this.drag;this.cancelDrag();this.onJointTarget(drag.joint.id,drag.target,drag.joint.unit,true);if(this.motion)this.applyPoses(this.motion.poses);}
  };
  private cancelDrag(){
    const wasDragging=!!this.drag;
    if(wasDragging)this.clearPressMarker();
    if(this.drag&&this.container.hasPointerCapture(this.drag.pointer))this.container.releasePointerCapture(this.drag.pointer);
    this.drag=null;
    this.manipulationCursor(this.manipulate?'grab':'');
    if(wasDragging&&this.presented)this.updateAnnotationPoses();
  }
  private cancelMarquee(){
    if(this.marquee)this.clearPressMarker();
    if(this.marquee&&this.container.hasPointerCapture(this.marquee.pointer))this.container.releasePointerCapture(this.marquee.pointer);
    this.marquee=null;this.marqueeElement.hidden=true;
  }
  private updateMarqueeElement(){
    if(!this.marquee)return;
    const host=this.container.getBoundingClientRect();
    const left=Math.min(this.marquee.startX,this.marquee.currentX)-host.left;
    const top=Math.min(this.marquee.startY,this.marquee.currentY)-host.top;
    const width=Math.abs(this.marquee.currentX-this.marquee.startX);
    const height=Math.abs(this.marquee.currentY-this.marquee.startY);
    Object.assign(this.marqueeElement.style,{left:`${left}px`,top:`${top}px`,width:`${width}px`,height:`${height}px`});
  }
  /** Reports a fill region as one batch; false when the pick is a single entity. */
  private selectFill(entity:Entity,additive:boolean){
    const region=this.fillRegion(entity);
    if(region.length<2)return false;
    if(!additive)this.selectEntity(entity);
    this.onSelect(entity,additive?'fill-add':'fill',region);
    return true;
  }
  private commitMarquee(marquee:{startX:number;startY:number;currentX:number;currentY:number;additive:boolean}){
    if(!this.presented||!this.parts.length)return;
    const canvas=this.viewer.renderer.domElement.getBoundingClientRect();
    const left=Math.min(marquee.startX,marquee.currentX)-canvas.left;
    const right=Math.max(marquee.startX,marquee.currentX)-canvas.left;
    const top=Math.min(marquee.startY,marquee.currentY)-canvas.top;
    const bottom=Math.max(marquee.startY,marquee.currentY)-canvas.top;
    const hits=pickTopologyInRect(this.viewer.camera.getCamera(),{left,top,right,bottom},canvas,this.selectionMode,this.pickInstances())
      .map(hit=>({revision:this.revision,...hit}));
    const primary=hits[hits.length-1]??null;
    this.selectEntity(primary);
    if(primary)this.onPick();
    this.onSelect(primary,marquee.additive?'marquee-add':'marquee',hits);
  }
  setManipulation(enabled:boolean,onTarget:(joint:string,coordinate:number,unit:string,commit:boolean)=>void){this.manipulate=enabled;this.onJointTarget=onTarget;this.cancelHover();this.setHover(null);this.host.dataset.manipulating=String(enabled);this.drawMotionHints();this.updateMotionStatus(null);if(this.presented)this.viewer.update(true);this.manipulationCursor(enabled?'default':'');if(!enabled){this.cancelDrag();if(this.motion)this.applyPoses(this.motion.poses);}}
  private cancelSimulationFrame(){if(this.simulationFrame!==null)cancelAnimationFrame(this.simulationFrame);this.simulationFrame=null;}
  setMotion(snapshot:MotionSnapshot){
    if(snapshot.revision!==this.revision||this.pickingWorkspace&&snapshot.workspace_id!==this.pickingWorkspace||this.motion&&snapshot.pose_version<this.motion.pose_version)return;
    if(!this.presented){this.motion=snapshot;this.cancelSimulationFrame();return;}
    if(this.drag&&(snapshot.playback||snapshot.actor!=='local-user'||this.motion?.joints.some(joint=>joint.id!==this.drag!.joint.id&&joint.drivable!==false&&snapshot.joints.find(next=>next.id===joint.id)?.coordinate!==joint.coordinate)))this.cancelDrag();
    if(this.motion?.pose_version===snapshot.pose_version&&this.motion.revision===snapshot.revision)return;
    const advancing=this.motion?.simulation?.current.tick!==snapshot.simulation?.current.tick;
    const definitionsChanged=!this.motion||this.motion.mode!==snapshot.mode||!!this.motion.playback!==!!snapshot.playback||this.motion.joints.length!==snapshot.joints.length||snapshot.joints.some((joint,index)=>{const old=this.motion?.joints[index];return !old||old.id!==joint.id||old.parent!==joint.parent||old.child!==joint.child||old.kind!==joint.kind||old.drivable!==joint.drivable;});
    this.motion=snapshot;
    if(this.manipulate&&definitionsChanged)this.drawMotionHints();
    this.cancelSimulationFrame();
    if(snapshot.mode==='simulate'&&snapshot.simulation&&advancing){
      const start=performance.now(),duration=snapshot.simulation.timestep_s*1000;
      const render=(time:number)=>{this.simulationFrame=null;if(this.disposed||this.motion!==snapshot)return;const alpha=Math.min(1,(time-start)/duration);this.applyPoses(interpolateSimulation(snapshot,alpha));if(alpha<1)this.simulationFrame=requestAnimationFrame(render);};
      render(start);return;
    }
    if(this.drag&&!snapshot.constraints&&snapshot.mode!=='simulate'&&!snapshot.playback)this.applyPoses(previewJoint(snapshot,this.drag.joint.id,this.drag.target).poses);else this.applyPoses(snapshot.poses);
  }
  previewCoordinate(joint:string,coordinate:number){if(this.motion&&!this.motion.constraints&&this.motion.mode!=='simulate'&&!this.motion.playback)this.applyPoses(previewJoint(this.motion,joint,coordinate).poses);}
  private applyPoses(poses:MotionSnapshot['poses']){
    if(!this.presented)return;
    this.cancelHover();this.setHover(null);
    for(const [path,part] of this.paths){const pose=poses[part.instance_id],group=this.viewer.nestedGroup.groups[path];if(!pose||!group)continue;group.position.fromArray(placeAtOrigin(pose.position,this.meshOrigin));group.quaternion.fromArray(pose.quaternion);group.updateMatrixWorld(true);}
    // Annotation projection is deferred while dragging so joint motion stays on the pointer.
    if(!this.drag)this.updateAnnotationPoses();
    if(this.parts.length)this.viewer.update(true);
  }

  /** Apply evaluator-normalized requirement moves to this viewer only. */
  applyRequirementMoves(moves:RequirementMove[]){
    const poses:Record<string,Pose>={},names:Record<string,string>={};
    for(const part of this.parts){
      poses[part.instance_id]={position:[...part.position] as Vec3,quaternion:[0,0,0,1]};
      names[part.instance_id]=part.name;
    }
    this.applyPoses(applyRequirementMoves(poses,names,moves));
  }

  /**
   * Seat the `moved` parts (side B of a `mount_fit` check) on A as the solver
   * found best, and draw both opening patterns and the bolts. This viewer only.
   */
  showMount(seat:MountSeat,moved:string[]){
    const matrix=seatMatrix(seat),quaternion=new THREE.Quaternion().setFromRotationMatrix(matrix);
    const poses:Record<string,Pose>={};
    for(const part of this.parts){
      if(!moved.includes(part.instance_id))continue;
      poses[part.instance_id]={position:new THREE.Vector3(...part.position).applyMatrix4(matrix).toArray() as Vec3,quaternion:quaternion.toArray() as [number,number,number,number]};
    }
    this.applyPoses(poses);
    this.clearMount();
    this.mountDrawing=mountOverlay(seat);
    this.viewer.scene.add(this.mountDrawing.group);
    if(this.presented){this.frameVisible();this.viewer.update(true);}
  }
  private clearMount(){
    if(!this.mountDrawing)return;
    this.mountDrawing.group.removeFromParent();this.mountDrawing.dispose();this.mountDrawing=null;
  }

  /** Apply one Rust dynamics sample, keyed by the published body names. */
  applyRequirementPoses(poses:Record<string,Pose>){
    const byInstance:Record<string,Pose>={};
    for(const part of this.parts){
      const pose=poses[part.instance_id]??poses[part.name];
      if(pose)byInstance[part.instance_id]=pose;
    }
    this.applyPoses(byInstance);
  }

  select(instance: string | null) {this.selectEntity(instance?{revision:this.revision,instance_id:instance,entity_id:'part:0'}:null);}
  selectEntity(entity:Entity|null){
    this.cancelHover();this.setHover(null);this.selectedEntity=entity;
    this.selected=entity?.instance_id??null;
    this.highlight(entity,false);
    this.refreshAnnotations();
    if (this.presented) this.viewer.update(true);
  }
  setDimensions(visible: boolean, scope: Scope) { this.dimensions = visible; this.scope = scope; this.refreshAnnotations(); if (this.presented) this.viewer.update(true); }
  /** Own left-clicks for measuring. ⌥-drag still orbits. Turning the tool off drops the reading immediately. */
  setRuler(enabled:boolean){
    if(this.ruler===enabled)return;
    this.ruler=enabled;
    this.cancelRulerGesture();
    if(!enabled)this.clearRulerMeasurement();
    this.host.dataset.ruler=String(enabled);
    this.manipulationCursor(this.manipulate?'default':'');
    this.updateRulerHint();
    if(this.presented)this.viewer.update(true);
  }
  /** Drop the in-progress pick, or the reading when nothing is in progress. */
  dismissRuler(){
    if(this.rulerAnchor){this.clearRulerAnchor();return true;}
    if(!this.rulerReading)return false;
    this.rulerReading=null;
    this.hideRulerLine();
    this.paintMeasure();
    this.updateRulerHint();
    if(this.presented)this.viewer.update(true);
    return true;
  }
  setGrid(visible: boolean) {
    if (visible === this.grid) return;
    this.grid = visible;
    this.groundGrid.visible = visible;
    if (this.presented && !this.disposed && !this.contextLost) this.viewer.update(true);
  }
  setTransparent(transparent: boolean) {
    this.transparent = transparent;
    if (this.presented && !this.disposed && !this.contextLost) {
      this.viewer.setTransparent(transparent || this.reviewing, false);
      this.viewer.update(true);
    }
  }
  setVisible(instance: string, visible: boolean) {
    // Opening an assembly replays visibility for every object. Most are already
    // visible: avoid N full scene redraws and N scans of the assembly on load.
    if(this.visible.has(instance)===visible)return;
    visible ? this.visible.add(instance) : this.visible.delete(instance);
    if(this.presented)for (const [path, part] of this.paths) if (part.instance_id === instance) setRenderedVisibility(this.viewer,path,visible);
    if(!visible&&this.selected===instance){this.selectEntity(null);this.onSelect(null);}
    else if(visible&&this.selected===instance)this.highlight(this.selectedEntity,false);
    else this.drawReferences();
    this.drawParameterHighlight();this.drawCallouts();
    this.setHover(null);this.drawMotionHints();this.refreshAnnotations();this.syncRuler(); if(this.presented)this.viewer.update(true);
  }
  setAdvancedTools(visible:boolean){
    this.advancedTools=visible;
    const shown=visible&&this.presented;
    this.container.classList.toggle('advanced-view',shown);
    if(this.presented)this.viewer.showTools(shown);
    // Status/version/axes text in the info column duplicates the canvas chrome.
    this.display.showTools(shown);this.display.showToolsPanel(shown);this.display.showInfo(false);
    this.resizeViewport();
  }
  resetView(){
    this.pointerLeave();
    if(!this.presented)return;
    this.viewer.reset();
    this.frameVisible();
  }
  private visibleBox(){
    const box=new THREE.Box3();
    this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
    for(const [path,part] of this.paths){
      if(!this.visible.has(part.instance_id))continue;
      const group=this.viewer.nestedGroup.groups[path];
      if(group)box.expandByObject(group);
    }
    return box;
  }
  private modelInView(){
    const box=this.visibleBox();
    if(box.isEmpty())return true;
    const camera=this.viewer.camera.getCamera();
    camera.updateMatrixWorld(true);
    return new THREE.Frustum().setFromProjectionMatrix(new THREE.Matrix4().multiplyMatrices(camera.projectionMatrix,camera.matrixWorldInverse)).intersectsBox(box);
  }
  /** Aim the home view at the visible parts and zoom until they fill the canvas. */
  private frameVisible(){
    const box=this.visibleBox();
    if(box.isEmpty())return;
    const center=box.getCenter(new THREE.Vector3());
    const location=this.viewer.getCameraLocationSettings();
    const position=new THREE.Vector3(...location.position).add(center).sub(new THREE.Vector3(...location.target));
    const camera=this.viewer.camera.getCamera();
    camera.position.copy(position);
    camera.lookAt(center);
    const zoom=framedZoom(location.zoom,projectedHalfExtent(camera,box));
    this.viewer.setCameraLocationSettings(position.toArray(),null,center.toArray(),zoom);
  }
  view(direction: 'iso' | 'front' | 'rear' | 'top' | 'bottom' | 'left' | 'right' | Vec3) {
    this.pointerLeave();if(!this.presented)return;
    if(typeof direction==='string'){
      const directions:Record<string,Vec3>={front:[0,-1,0],rear:[0,1,0],left:[-1,0,0],right:[1,0,0],top:[0,0,1],bottom:[0,0,-1],iso:[1,-1,1]};
      direction=directions[direction];
    }
    const current=this.viewer.getCameraLocationSettings();
    const orbited=new THREE.Vector3(...current.target);
    const distance=new THREE.Vector3(...current.position).distanceTo(orbited);
    // Presets centre the original orbit center, not where a component orbit left the target.
    const target=this.orbitPivot.center(orbited);
    const position=new THREE.Vector3(...direction).normalize().multiplyScalar(distance).add(target);
    const rotation=new THREE.Matrix4().lookAt(position,target,new THREE.Vector3(0,0,1));
    const quaternion=new THREE.Quaternion().setFromRotationMatrix(rotation);
    this.viewer.setCameraLocationSettings(position.toArray(),quaternion.toArray(),target.toArray(),null);
  }
  /** Live camera rotation for chrome that mirrors the view (ViewCube). */
  cameraQuaternion():[number,number,number,number]|null{
    if(!this.presented)return null;
    const quaternion=this.viewer.getCameraLocationSettings().quaternion;
    return [quaternion[0],quaternion[1],quaternion[2],quaternion[3]];
  }
  setPose(instance: string, position: Vec3, quaternion: [number, number, number, number]) {
    for (const [path, part] of this.paths) if (part.instance_id === instance) {
      const group = this.viewer.nestedGroup.groups[path];
      group.position.fromArray(placeAtOrigin(position,this.meshOrigin)); group.quaternion.fromArray(quaternion); group.updateMatrixWorld(true);
    }
    this.updateAnnotationPoses(); this.viewer.update(true);
  }
  /** Frame a part-local box (for example a held builder-change region) with some surrounding geometry. False when the part is not shown. */
  frameLocalBounds(instance_id:string,min:Vec3,max:Vec3){
    const path=this.instancePaths.get(instance_id),parent=path?this.viewer.nestedGroup.groups[path]:undefined;
    if(!parent||!this.visible.has(instance_id))return false;
    this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
    const box=new THREE.Box3(new THREE.Vector3(...min),new THREE.Vector3(...max));
    box.expandByScalar(Math.max(1,box.getSize(new THREE.Vector3()).length()*0.5));
    box.applyMatrix4(parent.matrixWorld);
    this.frameBox(box);this.viewer.update(true);
    return true;
  }
  /** Center the current camera on a world box and zoom to fit it. */
  private frameBox(box:THREE.Box3){
    const center=box.getCenter(new THREE.Vector3()),location=this.viewer.getCameraLocationSettings();
    const position=new THREE.Vector3(...location.position).add(center).sub(new THREE.Vector3(...location.target));
    const camera=this.viewer.camera.getCamera();camera.position.copy(position);camera.lookAt(center);
    this.viewer.setCameraLocationSettings(position.toArray(),null,center.toArray(),framedZoom(location.zoom,projectedHalfExtent(camera,box)));
  }
  capture(options: {entities?:Entity[];frame_entities?:boolean;frame_bounds?:{instance_id:string;min:Vec3;max:Vec3};width?:number;height?:number;dimensions?:boolean;trimTransparentMargins?:boolean;camera_preset?:'iso'|'front'|'rear'|'top'|'bottom'|'left'|'right';camera?:{position:Vec3;quaternion:[number,number,number,number];target:Vec3;zoom:number;orthographic:boolean}} = {}) {
    if (!this.presented) throw Object.assign(new Error('No committed geometry is displayed'),{code:'VIEW_NOT_READY'});
    const savedCamera=this.viewer.getCameraLocationSettings(), savedOrtho=this.viewer.ortho;
    const savedDimensions=this.dimensions, savedScope=this.scope, savedGrid=this.groundGrid.visible, savedRuler=this.rulerGroup.visible;
    const savedRebuildHidden=this.rebuildIndicator?.isHidden??false;
    this.rebuildIndicator?.setHidden(true);
    const targets=options.entities??[];
    const hidden:THREE.Object3D[]=[];
    const hiddenMeasure:THREE.Object3D[]=[];
    // Hidden canvas mounts are display:none and shrink to 1×1; size the WebGL
    // buffer to the requested shot so capture still works off the front tab.
    const captureWidth=Math.max(1,options.width??1024),captureHeight=Math.max(1,options.height??768);
    try {
      if(this.viewer.ready)this.viewer.resizeCadView(captureWidth,250,captureHeight,true);
      this.groundGrid.visible=false;
      this.rulerGroup.visible=false;
      for(const item of this.highlights)if((item.kind==='measure'||item.kind==='suggest'||item.kind==='parameter'||item.kind==='callout')&&item.object.visible){hiddenMeasure.push(item.object);item.object.visible=false;}
        else if(item.kind==='selected'||item.kind==='reference')item.object.visible=true;
      // Captures are tagged with the canonical pose version, never an
      // intermediate display interpolation or an unvalidated drag preview.
      this.cancelSimulationFrame();if(this.motion)this.applyPoses(this.motion.poses);
      if(options.camera){const camera=options.camera;this.viewer.switchCamera(camera.orthographic);this.viewer.setCameraLocationSettings(camera.position,camera.quaternion,camera.target,camera.zoom);}
      else if(options.camera_preset)this.viewer.presetCamera(options.camera_preset);
      if(options.frame_entities){
        if(!targets.length)throw Object.assign(new Error('Select one or more entities to frame'),{code:'INVALID_PARAMETER'});
        const box=new THREE.Box3();this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
        for(const entity of targets){
          if(!this.expandByEntity(box,entity))throw Object.assign(new Error('Requested geometry is unavailable to frame'),{code:'VIEW_NOT_READY'});
        }
        if(!box.isEmpty())this.frameBox(box);
      }
      if(options.frame_bounds){
        // A part-local box, such as the region a mesh edit changed. Face ids
        // change with the edit, so the box is how a capture finds it again.
        const {instance_id,min,max}=options.frame_bounds;
        const path=this.instancePaths.get(instance_id),parent=path?this.viewer.nestedGroup.groups[path]:undefined;
        if(!parent||!this.visible.has(instance_id))throw Object.assign(new Error('Requested part is unavailable to frame'),{code:'VIEW_NOT_READY'});
        this.viewer.nestedGroup.rootGroup?.updateMatrixWorld(true);
        const box=new THREE.Box3(new THREE.Vector3(...min),new THREE.Vector3(...max));
        // Keep some surrounding geometry in shot so the change reads in context.
        box.expandByScalar(Math.max(1,box.getSize(new THREE.Vector3()).length()*0.5));
        box.applyMatrix4(parent.matrixWorld);
        this.frameBox(box);
      }
      if(targets.length){
        const overlays=this.highlights.map(item=>item.object);
        if(this.hoverMesh)overlays.push(this.hoverMesh);
        for(const overlay of overlays){
          if(overlay.visible){hidden.push(overlay);overlay.visible=false;}
        }
        for(const entity of targets){
          if(!this.drawEntity(entity,'capture'))throw Object.assign(new Error('Requested geometry is unavailable in this view'),{code:'VIEW_NOT_READY'});
        }
      }
      this.setDimensions(options.dimensions??false,'all');this.viewer.update(true);
      if(this.contextLost)throw Object.assign(new Error('The graphics connection was interrupted during capture. Retry when the view returns.'),{code:'VIEW_NOT_READY'});
      const source=this.viewer.renderer.domElement;
      const output=document.createElement('canvas');output.width=captureWidth;output.height=captureHeight;
      const context=output.getContext('2d');if(!context)throw new Error('PNG capture is unavailable');
      context.drawImage(source,0,0,output.width,output.height);
      // HTML labels are projected in CSS pixels. Composite them explicitly so
      // dimension screenshots include the same labels as the live viewport.
      // A hidden mount reports a zero client box; fall back to the capture size.
      const rect=source.getBoundingClientRect();
      const layoutWidth=Math.max(1,rect.width||output.width),layoutHeight=Math.max(1,rect.height||output.height);
      for(const {element} of this.labels){
        if(element.style.visibility==='hidden'||element.style.display==='none')continue;
        const label=element.getBoundingClientRect();
        const x=(label.left-rect.left)*output.width/layoutWidth, y=(label.top-rect.top)*output.height/layoutHeight;
        const w=label.width*output.width/layoutWidth,h=label.height*output.height/layoutHeight;
        const style=getComputedStyle(element),pixelScale=output.width/layoutWidth;
        context.fillStyle=style.backgroundColor;context.strokeStyle=style.borderColor;context.lineWidth=Math.max(.5,parseFloat(style.borderWidth)*pixelScale);
        context.beginPath();context.roundRect(x,y,w,h,parseFloat(style.borderRadius)*pixelScale);context.fill();context.stroke();
        context.font=`${style.fontWeight} ${parseFloat(style.fontSize)*pixelScale}px ${style.fontFamily}`;context.fillStyle=style.color;context.textBaseline='middle';context.fillText(element.textContent||'',x+(parseFloat(style.paddingLeft)+1)*pixelScale,y+h/2);
      }
      // Reference badges use the capture camera, not the live DOM positions.
      const pixelScale=output.width/layoutWidth;
      for(const badge of targets.length?[]:this.badges){
        const point=this.badgePoint(badge.anchor,badge.parent,output.width,output.height);if(!point)continue;
        context.font=`700 ${12*pixelScale}px -apple-system,BlinkMacSystemFont,sans-serif`;
        const h=20*pixelScale,w=Math.max(h,context.measureText(badge.letter).width+10*pixelScale);
        context.beginPath();context.roundRect(point.x-w/2,point.y-h/2,w,h,h/2);context.fillStyle='#1f6fb5';context.fill();
        context.lineWidth=2*pixelScale;context.strokeStyle='#ffffff';context.stroke();
        context.fillStyle='#ffffff';context.textAlign='center';context.textBaseline='middle';
        context.fillText(badge.letter,point.x,point.y+.5*pixelScale);context.textAlign='start';
      }
      let imageCanvas=output;
      if(options.trimTransparentMargins){
        const {width,height}=output;
        const {data}=context.getImageData(0,0,width,height);
        let left=width,top=height,right=-1,bottom=-1;
        for(let y=0;y<height;y++){
          for(let x=0;x<width;x++){
            if(!data[(y*width+x)*4+3])continue;
            left=Math.min(left,x);top=Math.min(top,y);
            right=Math.max(right,x);bottom=Math.max(bottom,y);
          }
        }
        if(right>=left&&bottom>=top){
          const padding=Math.round(8*pixelScale);
          left=Math.max(0,left-padding);top=Math.max(0,top-padding);
          right=Math.min(width-1,right+padding);bottom=Math.min(height-1,bottom+padding);
          const cropWidth=right-left+1,cropHeight=bottom-top+1;
          if(cropWidth!==width||cropHeight!==height){
            const cropped=document.createElement('canvas');
            cropped.width=cropWidth;cropped.height=cropHeight;
            const cropContext=cropped.getContext('2d');
            if(cropContext){
              cropContext.drawImage(output,left,top,cropWidth,cropHeight,0,0,cropWidth,cropHeight);
              imageCanvas=cropped;
            }
          }
        }
      }
      return {...(targets.length?{highlighted_entities:targets}:{}),image:imageCanvas.toDataURL('image/png').split(',')[1],camera:{...this.viewer.getCameraLocationSettings(),orthographic:this.viewer.ortho},revision:this.revision,pose_version:this.motion?.pose_version||0,visible_part_ids:[...this.visible]};
    }finally{
      this.rebuildIndicator?.setHidden(savedRebuildHidden);
      this.rulerGroup.visible=savedRuler;
      for(const object of hiddenMeasure)object.visible=true;
      if(targets.length){
        this.clearHighlights('capture');
        for(const overlay of hidden)overlay.visible=true;
      }
      this.syncParameterFocus();
      if(this.contextLost){
        // A capture's temporary camera must not become the user's recovery view.
        this.repairCamera={position:[...savedCamera.position] as Vec3,quaternion:[...savedCamera.quaternion] as [number,number,number,number],target:[...savedCamera.target] as Vec3,zoom:savedCamera.zoom,orthographic:savedOrtho};
        this.dimensions=savedDimensions;this.scope=savedScope;this.groundGrid.visible=savedGrid;
      }else{
        this.groundGrid.visible=savedGrid;
        this.viewer.switchCamera(savedOrtho);this.viewer.setCameraLocationSettings(savedCamera.position as Vec3,savedCamera.quaternion as [number,number,number,number],savedCamera.target as Vec3,savedCamera.zoom);
        this.setDimensions(savedDimensions,savedScope);this.viewer.update(true);
      }
      this.resizeViewport();
    }
  }

  /** Show a geometry diff over the presented scene; null leaves review mode. The camera stays where the user left it. The diff must be computed against this scene. */
  setReview(diff:ReviewDiff|null){
    this.clearReview();
    if(!diff||(!diff.added.length&&!diff.removed.length)||!this.presented||this.disposed)return;
    const layer=(points:Float32Array,color:number,emissive:number,emissiveIntensity:number,edgeColor:number,added:boolean)=>{
      if(!points.length)return;
      const geometry=new THREE.BufferGeometry();
      geometry.setAttribute('position',new THREE.BufferAttribute(points,3));
      geometry.computeVertexNormals();
      // Added surface coincides with the model; pull it forward. The removed ghost
      // stays visible through the translucent model without hiding what replaced it.
      const material=new THREE.MeshStandardMaterial({
        color,emissive,emissiveIntensity,
        side:THREE.DoubleSide,metalness:0.05,roughness:0.52,
        transparent:!added,opacity:added?1:0.60,depthWrite:added,
        polygonOffset:true,polygonOffsetFactor:added?-2:-3,polygonOffsetUnits:added?-2:-3,
      });
      const mesh=new THREE.Mesh(geometry,material);
      mesh.renderOrder=added?90:91;mesh.name=added?'review-added':'review-removed';
      mesh.raycast=()=>{};
      this.reviewGroup.add(mesh);

      const xrayMaterial=new THREE.MeshBasicMaterial({
        color,side:THREE.DoubleSide,transparent:true,
        opacity:added?0.14:0.18,depthTest:false,depthWrite:false,
      });
      const xray=new THREE.Mesh(geometry,xrayMaterial);
      xray.renderOrder=added?88:89;xray.name=added?'review-added-xray':'review-removed-xray';
      xray.raycast=()=>{};
      this.reviewGroup.add(xray);

      const creases=diffCreaseEdges(points);
      if(creases.length){
        const edgeGeometry=new THREE.BufferGeometry();
        edgeGeometry.setAttribute('position',new THREE.BufferAttribute(creases,3));
        const edgeMaterial=new THREE.LineBasicMaterial({
          color:edgeColor,transparent:true,opacity:0.72,depthTest:false,depthWrite:false,
        });
        const lines=new THREE.LineSegments(edgeGeometry,edgeMaterial);
        lines.renderOrder=added?92:93;lines.name=added?'review-added-edges':'review-removed-edges';
        lines.raycast=()=>{};
        this.reviewGroup.add(lines);
      }
    };
    layer(diff.added,0x16b853,0x0d7a36,0.30,0x0a6e2f,true);
    layer(diff.removed,0xf0383e,0xc81e24,0.32,0xb81820,false);

    const dark=typeof window!=='undefined'&&!!window.matchMedia?.('(prefers-color-scheme: dark)').matches;
    const neutral=dark?0x7c8594:0xb8c0ca;
    for(const path of this.paths.keys()){
      const group=this.viewer.nestedGroup.groups[path] as {front?:{material?:THREE.Material};back?:{material?:THREE.Material}}|undefined;
      for(const material of [group?.front?.material,group?.back?.material]){
        if(material instanceof THREE.MeshStandardMaterial){
          this.reviewSavedColors.push({material,color:material.color.clone()});
          material.color.setHex(neutral);
          material.needsUpdate=true;
        }
      }
    }
    this.reviewSavedOpacity=this.viewer.getOpacity();
    this.reviewSavedEdgeColor=this.viewer.getEdgeColor();
    this.viewer.setOpacity(0.18,false);
    this.viewer.setEdgeColor(dark?0x555c68:0xc0c7d0,false);
    this.viewer.setTransparent(true,false);

    // Both revisions use the current scene's display origin so mesh edits
    // remain aligned even when the edit changes the model's bounds.
    this.reviewGroup.position.fromArray(this.meshOrigin);
    this.viewer.scene.add(this.reviewGroup);
    this.clearHighlights('callout');this.clearCalloutTags();
    this.viewer.update(true);
  }
  get reviewing(){return !!this.reviewGroup.parent;}
  private clearReview(){
    const active=!!this.reviewGroup.parent;
    const disposed=new Set<THREE.BufferGeometry>();
    for(const object of [...this.reviewGroup.children]){
      if(object instanceof THREE.Mesh||object instanceof THREE.LineSegments){
        if(!disposed.has(object.geometry)){disposed.add(object.geometry);object.geometry.dispose();}
        (object.material as THREE.Material).dispose();
      }
      this.reviewGroup.remove(object);
    }
    this.reviewGroup.removeFromParent();
    for(const {material,color} of this.reviewSavedColors){
      material.color.copy(color);
      material.needsUpdate=true;
    }
    this.reviewSavedColors=[];
    const savedOpacity=this.reviewSavedOpacity;this.reviewSavedOpacity=null;
    const savedEdgeColor=this.reviewSavedEdgeColor;this.reviewSavedEdgeColor=null;
    if(active&&!this.disposed&&!this.contextLost){
      try{
        if(savedOpacity!==null)this.viewer.setOpacity(savedOpacity,false);
        if(savedEdgeColor!==null)this.viewer.setEdgeColor(savedEdgeColor,false);
        this.viewer.setTransparent(this.transparent,false);
        if(this.presented){this.drawCallouts();this.viewer.update(true);}
      }catch{/* The scene is being replaced. */}
    }
  }
  private clearAnnotations() {
    this.annotationGroup.traverse(object => {
      if (object instanceof THREE.Line || object instanceof THREE.Mesh) {
        object.geometry.dispose();
        const materials = Array.isArray(object.material) ? object.material : [object.material];
        materials.forEach(material => material.dispose());
      }
    });
    this.labelRenderFrame=-1;this.localAngleLayouts=new WeakMap();
    this.annotationGroup.clear();
    this.overlay.replaceChildren(); this.labels = [];this.visuals=[];
  }
  private refreshAnnotations() {
    this.clearAnnotations();
    if (!this.dimensions||!this.presented) return;
    const transforms=new Map([...this.paths].map(([path,part])=>[part.instance_id,this.viewer.nestedGroup.groups[path]?.matrixWorld]));
    // Picking a face or edge narrows "selected" dimensions to that entity
    // instead of the whole part's overall extents.
    const entity=this.scope==='selected'&&this.selectedEntity&&!this.selectedEntity.entity_id.startsWith('part:')?this.selectedEntity:null;
    const geometry=entity&&this.pickGeometry.get(entity.instance_id);
    const local=entity&&geometry?entityDimensions(entity.instance_id,entity.entity_id,geometry):[];
    const base=modelDimensions(this.model).filter(a=>!local.length||a.kind!=='overall'||a.saved_id);
    const annotations=[...local,...base].filter(resolved).filter(a=>this.visible.has(a.part)&&this.visible.has(a.end_part||a.part)&&this.visible.has(a.vertex_part||a.part)&&
      (this.scope==='all'||this.scope==='selected'&&(this.selected===a.part||this.selected===a.end_part||this.selected===a.vertex_part)||this.scope==='pinned'&&!!a.saved_id));
    annotations.sort((a,b)=>Number(this.selected===b.part||this.selected===b.end_part||this.selected===b.vertex_part)-Number(this.selected===a.part||this.selected===a.end_part||this.selected===a.vertex_part)||Number(!!b.saved_id)-Number(!!a.saved_id));
    for (const annotation of annotations.slice(0,100)) {
        const placement=this.annotationPlacement(annotation,transforms);if(!placement)continue;
        const {segments,anchor,value,valid}=placement;
        const line=dimensionStroke(segments);
        this.annotationGroup.add(line);
        const leader=dimensionStroke([{start:anchor,end:anchor}]);leader.renderOrder=101;
        this.annotationGroup.add(leader);
        // The first drawn annotation updates labels and leader uniforms using
        // this frame's camera. Uniform suppression keeps every leader in the
        // render list, so revealing a displaced label needs no second frame.
        const before=line.onBeforeRender;line.onBeforeRender=(...args)=>{
          const frame=args[0].info.render.frame;
          if(this.labelRenderFrame!==frame){this.labelRenderFrame=frame;this.projectLabels();}
          before.apply(line,args);
        };
        const element = document.createElement('span'); element.className = 'dimension-label';
        element.textContent = dimensionText({...annotation,value},this.lengthUnit);
        element.title = annotation.parameter ? `Parameter: ${annotation.parameter}` : 'Exact reference dimension';
        // Only the deliberate inspect button receives pointer events. Ordinary
        // label text lets navigation gestures pass through to the canvas.
        const inspect=document.createElement('button');inspect.type='button';inspect.className='dimension-inspect';inspect.textContent='ⓘ';inspect.setAttribute('aria-label',`Inspect ${annotation.label}`);
        inspect.onpointerdown=event=>event.stopPropagation();inspect.onpointerup=event=>event.stopPropagation();element.appendChild(inspect);
        this.overlay.appendChild(element);
        const visual={annotation,line,leader,element,anchor,value};this.visuals.push(visual);
        inspect.onclick=()=>this.onAnnotation({...annotation,value:visual.value});
        this.labels.push({element,anchor,offset:annotation.label_offset||[0,0],leader});
        line.visible=valid;leader.material.uniforms.enabled.value=0;element.style.display=valid?'':'none';
    }
    this.projectLabels();
  }
  private annotationPlacement(annotation:ResolvedAnnotation,transforms:Map<string,THREE.Matrix4|undefined>){
    return placeAnnotation(annotation,transforms,this.localAngleLayouts);
  }
  private updateAnnotationPoses(){
    this.syncRuler();
    if(!this.visuals.length)return;
    const transforms=new Map([...this.paths].map(([path,part])=>[part.instance_id,this.viewer.nestedGroup.groups[path]?.matrixWorld]));
    for(const visual of this.visuals){
      const {annotation,line,leader,element,anchor}=visual;
      const placement=this.annotationPlacement(annotation,transforms);if(!placement)continue;
      visual.value=placement.value;
      line.visible=placement.valid;leader.material.uniforms.enabled.value=0;element.style.display=placement.valid?'':'none';
      moveDimensionStroke(line,placement.segments);
      anchor.copy(placement.anchor);
      moveDimensionStroke(leader,[{start:anchor,end:anchor}]);
      if(element.firstChild)element.firstChild.textContent=dimensionText({...annotation,value:visual.value},this.lengthUnit);
    }
    this.projectLabels();
  }
  private projectLabels() {
    if (!this.parts.length) return;
    const canvas = this.viewer.renderer.domElement.getBoundingClientRect();
    const host = this.container.getBoundingClientRect();
    const requests=this.labels.map(({element,anchor,offset})=>{
      const p=anchor.clone().project(this.viewer.camera.getCamera());
      // A perspective point behind the eye can have a finite NDC position.
      const eye=anchor.clone().applyMatrix4(this.viewer.camera.getCamera().matrixWorldInverse);
      return {x:(p.x+1)*canvas.width/2,y:(1-p.y)*canvas.height/2,w:element.offsetWidth||130,h:element.offsetHeight||22,depth:element.style.display==='none'||eye.z>=0?Infinity:p.z,offset};
    });
    const placements=placeDimensionLabels(requests,canvas.width,canvas.height);
    this.labels.forEach(({element,leader},index)=>{
      const box=placements[index],request=requests[index];
      element.style.visibility=box?'visible':'hidden';
      leader.material.uniforms.enabled.value=Number(!!box&&Math.hypot(box.x-request.x,box.y-request.y)>4);
      if(!box)return;
      element.style.transform=`translate(${box.x+canvas.left-host.left}px, ${box.y+canvas.top-host.top}px) translate(-50%, -50%)`;
      leader.material.uniforms.endOffset.value.set(box.x-request.x,request.y-box.y);
    });
  }

  private tryRulerDown(event:PointerEvent){
    if(!this.ruler||event.button!==0||event.altKey||event.shiftKey||!this.parts.length||this.facePicker)return;
    const point=this.pickSurface(event);
    if(!point)return;
    event.preventDefault();event.stopPropagation();
    this.container.setPointerCapture(event.pointerId);
    const face=this.pick(event,'face');
    this.rulerDrag={pointer:event.pointerId,start:point,last:null,moved:false,face:face?.instance_id===point.instance?face:null};
  }
  private finishRulerGesture(event:PointerEvent){
    const drag=this.rulerDrag;
    if(!drag||drag.pointer!==event.pointerId)return false;
    event.preventDefault();event.stopPropagation();
    this.rulerDrag=null;
    if(this.container.hasPointerCapture(drag.pointer))this.container.releasePointerCapture(drag.pointer);
    if(drag.moved){
      const end=this.previewRulerDrag(event,drag).hit??drag.last;
      if(end&&end.world.distanceTo(drag.start.world)>1e-4)this.commitPoints(drag.start,end);
      else {this.setRulerSuggestion(null);this.syncRuler();this.paintMeasure();}
      if(this.presented)this.viewer.update(true);
      return true;
    }
    this.onRulerClick(event,drag.start);
    return true;
  }
  private cancelRulerGesture(){
    const drag=this.rulerDrag;
    this.rulerDrag=null;
    this.setRulerSuggestion(null);
    this.cancelRulerFrame();
    if(drag&&this.container.hasPointerCapture(drag.pointer))this.container.releasePointerCapture(drag.pointer);
  }
  /** Edge snap pulls the endpoint onto the edge. A different face is only highlighted. */
  private previewRulerDrag(event:PointerEvent,drag:{face:Entity|null}):{hit:SurfaceHit|null;note?:string}{
    const surface=this.pickSurface(event);
    const placed=this.pointerPlacement(event);
    if(!placed){this.setRulerSuggestion(null);return {hit:surface};}
    const edge=pickEdgeSnap(this.viewer.camera.getCamera(),placed.ndc,placed.rect,this.pickInstances(),RULER_SNAP_PIXELS);
    if(edge){
      const local=this.localOn(edge.instance_id,edge.point);
      if(local){
        this.setRulerSuggestion({revision:this.revision,instance_id:edge.instance_id,entity_id:edge.entity_id});
        return {hit:{instance:edge.instance_id,world:edge.point.clone(),local},note:'Snapped to a nearby edge'};
      }
    }
    const face=surface?this.pick(event,'face'):null;
    if(face&&!sameEntity(face,drag.face)){this.setRulerSuggestion(face);return {hit:surface,note:'On this face'};}
    this.setRulerSuggestion(null);
    return {hit:surface};
  }
  private pointerPlacement(event:PointerEvent){
    const rect=this.viewer.renderer.domElement.getBoundingClientRect();
    if(rect.width<=0||rect.height<=0)return null;
    return {rect,ndc:new THREE.Vector2((event.clientX-rect.left)/rect.width*2-1,-(event.clientY-rect.top)/rect.height*2+1)};
  }
  private setRulerSuggestion(entity:Entity|null){
    if(sameEntity(this.rulerSuggestion,entity))return;
    if(!entity&&!this.rulerSuggestion)return;
    this.rulerSuggestion=entity?{...entity}:null;
    this.clearHighlights('suggest');
    if(this.rulerSuggestion)this.drawEntity(this.rulerSuggestion,'suggest');
  }
  private onRulerClick(event:PointerEvent,surface:SurfaceHit|null){
    const mode=this.selectionMode;
    if(mode==='face'||mode==='edge'){
      const entity=this.pick(event,mode);
      if(!entity){this.clearRulerAnchor();return;}
      if(this.rulerAnchor?.kind===mode&&sameEntity(this.rulerAnchor.entity,entity))return;
      if(!this.rulerAnchor||this.rulerAnchor.kind!==mode){
        this.rulerAnchor={kind:mode,entity:{...entity}};
        this.rulerMark.hidden=true;
        this.paintMeasure();
        this.updateRulerHint();
        return;
      }
      const span=this.measurePair(this.rulerAnchor.entity,entity);
      if(span)this.commitSpan(mode,span,this.rulerAnchor.entity,entity);
      return;
    }
    const point=surface??this.pickSurface(event);
    if(!point){this.clearRulerAnchor();return;}
    if(!this.rulerAnchor||this.rulerAnchor.kind!=='point'){
      this.rulerAnchor={kind:'point',point};
      this.rulerMark.hidden=false;
      this.rulerMarkPoint.copy(point.world);
      this.ensureRulerGroup();
      this.paintMeasure();
      this.updateRulerHint();
      this.queueRulerFrame();
      return;
    }
    this.commitPoints(this.rulerAnchor.point,point);
  }
  private commitSpan(kind:'face'|'edge',span:MeasureSpan,a:Entity,b:Entity){
    const start=this.localOn(a.instance_id,span.start),end=this.localOn(b.instance_id,span.end);
    if(!start||!end)return;
    this.rulerReading={kind,start:{instance:a.instance_id,local:start},end:{instance:b.instance_id,local:end},entities:[{...a},{...b}]};
    this.finishReading();
  }
  private commitPoints(a:SurfaceHit,b:SurfaceHit){
    this.rulerReading={kind:'point',start:{instance:a.instance,local:a.local.clone()},end:{instance:b.instance,local:b.local.clone()}};
    this.finishReading();
  }
  private finishReading(){
    this.rulerAnchor=null;
    this.setRulerSuggestion(null);
    this.rulerMark.hidden=true;
    this.syncRuler();
    this.paintMeasure();
    this.updateRulerHint();
  }
  private measurePair(a:Entity,b:Entity):MeasureSpan|null{
    const geometryA=this.pickGeometry.get(a.instance_id),geometryB=this.pickGeometry.get(b.instance_id);
    const matrixA=this.entityMatrix(a.instance_id),matrixB=this.entityMatrix(b.instance_id);
    if(!geometryA||!geometryB||!matrixA||!matrixB)return null;
    if(a.entity_id.startsWith('face:')){
      const soupA=faceSoup(geometryA,a.entity_id),soupB=faceSoup(geometryB,b.entity_id);
      return soupA&&soupB?closestTriangles(soupA,matrixA,soupB,matrixB):null;
    }
    const soupA=edgeSoup(geometryA,a.entity_id,matrixA),soupB=edgeSoup(geometryB,b.entity_id,matrixB);
    return soupA&&soupB?closestSegments(soupA,soupB):null;
  }
  private entityMatrix(instance:string){
    const path=this.instancePaths.get(instance);
    const group=path&&this.viewer.nestedGroup.groups[path];
    if(!group)return null;
    group.updateWorldMatrix(true,false);
    return group.matrixWorld;
  }
  private localOn(instance:string,world:THREE.Vector3){
    const matrix=this.entityMatrix(instance);
    return matrix?world.clone().applyMatrix4(matrix.clone().invert()):null;
  }
  private worldOf(point:{instance:string;local:THREE.Vector3}){
    if(!this.visible.has(point.instance))return null;
    const matrix=this.entityMatrix(point.instance);
    return matrix?point.local.clone().applyMatrix4(matrix):null;
  }
  private pickSurface(event:MouseEvent):SurfaceHit|null{
    if(!this.presented)return null;
    const rect=this.viewer.renderer.domElement.getBoundingClientRect();
    if(rect.width<=0||rect.height<=0)return null;
    const camera=this.viewer.camera.getCamera();
    this.raycaster.setFromCamera(new THREE.Vector2((event.clientX-rect.left)/rect.width*2-1,-(event.clientY-rect.top)/rect.height*2+1),camera);
    const instances=this.pickInstances();
    const meshes=instances.map(instance=>{
      const path=this.instancePaths.get(instance.instance_id);
      this.viewer.nestedGroup.groups[path??'']?.updateWorldMatrix(true,false);
      instance.geometry.surface.matrixWorld.copy(instance.matrix);
      return instance.geometry.surface;
    });
    const hit=this.raycaster.intersectObjects(meshes,false).find(item=>{const z=item.point.clone().project(camera).z;return z>=-1&&z<=1;});
    if(!hit)return null;
    const instance=instances.find(item=>item.geometry.surface===hit.object);
    if(!instance)return null;
    const world=hit.point.clone();
    return {instance:instance.instance_id,world,local:world.clone().applyMatrix4(instance.matrix.clone().invert())};
  }
  private syncRuler(){
    if(this.rulerDrag?.moved)return;
    if(this.rulerAnchor?.kind==='point'&&this.presented){
      const world=this.worldOf(this.rulerAnchor.point);
      if(world)this.rulerMarkPoint.copy(world);
    }
    const reading=this.rulerReading;
    if(!reading){this.hideRulerLine();return;}
    if(!this.presented)return;
    const start=this.worldOf(reading.start),end=this.worldOf(reading.end);
    if(!start||!end){this.hideRulerLine();return;}
    this.layoutRuler(start,end,reading.kind);
  }
  private layoutRuler(start:THREE.Vector3,end:THREE.Vector3,kind:RulerReading['kind'],note?:string){
    this.ensureRulerVisual();
    moveDimensionStroke(this.rulerLine!,[{start,end,arrows:true}]);
    this.rulerMid.copy(start).add(end).multiplyScalar(.5);
    moveDimensionStroke(this.rulerLeader!,[{start:this.rulerMid,end:this.rulerMid}]);
    const distance=start.distanceTo(end);
    const label=kind==='face'?'Faces':kind==='edge'?'Edges':'Points';
    this.rulerLabel!.textContent=dimensionText({label,kind:'distance',value:distance},this.lengthUnit);
    this.rulerLabel!.title=note??(distance<0.005?'These meet':`Shortest distance between the two ${label.toLowerCase()}`);
    this.rulerLabel!.style.display='';
    this.rulerLine!.visible=true;
    this.rulerLeader!.visible=true;
    this.ensureRulerGroup();
  }
  private hideRulerLine(){
    if(this.rulerLine)this.rulerLine.visible=false;
    if(this.rulerLeader){this.rulerLeader.visible=false;this.rulerLeader.material.uniforms.enabled.value=0;}
    if(this.rulerLabel)this.rulerLabel.style.display='none';
  }
  private ensureRulerVisual(){
    if(this.rulerLine&&this.rulerLeader&&this.rulerLabel)return;
    const origin=new THREE.Vector3();
    this.rulerLine=dimensionStroke([{start:origin,end:origin.clone(),arrows:true}]);
    this.rulerLeader=dimensionStroke([{start:origin,end:origin.clone()}]);
    for(const mesh of [this.rulerLine,this.rulerLeader])mesh.material.uniforms.color.value.set('#c45c26');
    this.rulerLine.material.uniforms.width.value=1.35;
    this.rulerLeader.material.uniforms.enabled.value=0;
    this.rulerGroup.add(this.rulerLine,this.rulerLeader);
    this.rulerLabel=document.createElement('span');
    this.rulerLabel.className='dimension-label ruler-label';
    this.rulerLabel.style.display='none';
    this.container.appendChild(this.rulerLabel);
    this.ensureRulerGroup();
  }
  private ensureRulerGroup(){
    if(!this.rulerHook){
      const geometry=new THREE.BufferGeometry();
      geometry.setAttribute('position',new THREE.Float32BufferAttribute([0,0,0,1,0,0,0,1,0],3));
      const material=new THREE.MeshBasicMaterial({transparent:true,opacity:0,depthWrite:false,depthTest:false});
      material.colorWrite=false;
      const mesh=new THREE.Mesh(geometry,material);
      mesh.frustumCulled=false;mesh.raycast=()=>{};mesh.name='ruler-hook';
      mesh.onBeforeRender=()=>this.projectRuler();
      this.rulerGroup.add(mesh);
      this.rulerHook=mesh;
    }
    if(this.presented&&!this.rulerGroup.parent)this.viewer.scene.add(this.rulerGroup);
  }
  private projectRuler(){
    if(!this.presented)return;
    const canvas=this.viewer.renderer.domElement.getBoundingClientRect();
    const host=this.container.getBoundingClientRect();
    const camera=this.viewer.camera.getCamera();
    if(!this.rulerMark.hidden){
      const eye=this.rulerMarkPoint.clone().applyMatrix4(camera.matrixWorldInverse);
      const projected=this.rulerMarkPoint.clone().project(camera);
      const visible=eye.z<0&&Math.abs(projected.x)<=1.05&&Math.abs(projected.y)<=1.05;
      this.rulerMark.style.visibility=visible?'visible':'hidden';
      if(visible){
        const x=(projected.x+1)*canvas.width/2,y=(1-projected.y)*canvas.height/2;
        this.rulerMark.style.transform=`translate(${x+canvas.left-host.left}px, ${y+canvas.top-host.top}px) translate(-50%, -50%)`;
      }
    }
    const label=this.rulerLabel,leader=this.rulerLeader;
    if(!label||!leader||label.style.display==='none')return;
    const eye=this.rulerMid.clone().applyMatrix4(camera.matrixWorldInverse);
    const projected=this.rulerMid.clone().project(camera);
    const request={x:(projected.x+1)*canvas.width/2,y:(1-projected.y)*canvas.height/2,w:label.offsetWidth||110,h:label.offsetHeight||22,depth:eye.z>=0?Infinity:projected.z,offset:[0,-18] as [number,number]};
    const [box]=placeDimensionLabels([request],canvas.width,canvas.height);
    label.style.visibility=box?'visible':'hidden';
    leader.material.uniforms.enabled.value=Number(!!box&&Math.hypot(box.x-request.x,box.y-request.y)>4);
    if(!box)return;
    label.style.transform=`translate(${box.x+canvas.left-host.left}px, ${box.y+canvas.top-host.top}px) translate(-50%, -50%)`;
    leader.material.uniforms.endOffset.value.set(box.x-request.x,request.y-box.y);
  }
  private paintMeasure(redraw=true){
    this.clearHighlights('measure');
    const seen=new Set<string>();
    const draw=(entity:Entity)=>{
      const key=`${entity.instance_id}:${entity.entity_id}`;
      if(seen.has(key))return;
      seen.add(key);
      this.drawEntity(entity,'measure');
    };
    if(this.rulerAnchor&&this.rulerAnchor.kind!=='point')draw(this.rulerAnchor.entity);
    for(const entity of this.rulerReading?.entities??[])draw(entity);
    if(redraw&&this.presented)this.viewer.update(true);
  }
  private clearRulerAnchor(){
    this.rulerAnchor=null;
    this.rulerMark.hidden=true;
    this.paintMeasure();
    this.updateRulerHint();
  }
  private clearRulerMeasurement(){
    this.cancelRulerGesture();
    this.rulerAnchor=null;
    this.setRulerSuggestion(null);
    this.rulerReading=null;
    this.rulerMark.hidden=true;
    this.hideRulerLine();
    this.clearHighlights('measure');
    this.updateRulerHint();
  }
  private updateRulerHint(){
    const hint=this.rulerHint;
    if(!this.ruler){hint.hidden=true;return;}
    const anchor=this.rulerAnchor;
    if(anchor?.kind==='face')hint.textContent='Click the second face';
    else if(anchor?.kind==='edge')hint.textContent='Click the second edge';
    else if(anchor?.kind==='point')hint.textContent='Click the second point';
    else if(this.rulerReading){hint.hidden=true;return;}
    else if(this.selectionMode==='edge')hint.textContent='Click two edges, or drag between two points';
    else if(this.selectionMode==='part')hint.textContent='Click or drag between two points';
    else hint.textContent='Click two faces, or drag between two points';
    hint.hidden=false;
  }
  private queueRulerFrame(){
    if(!this.presented||this.rulerFrame!==null)return;
    this.rulerFrame=requestAnimationFrame(()=>{this.rulerFrame=null;if(this.presented)this.viewer.update(true);});
  }
  private cancelRulerFrame(){
    if(this.rulerFrame!==null)cancelAnimationFrame(this.rulerFrame);
    this.rulerFrame=null;
  }
  private disposeRuler(){
    this.cancelRulerFrame();
    this.cancelRulerGesture();
    this.rulerAnchor=null;
    this.rulerReading=null;
    this.rulerLine?.geometry.dispose();this.rulerLine?.material.dispose();
    this.rulerLeader?.geometry.dispose();this.rulerLeader?.material.dispose();
    this.rulerHook?.geometry.dispose();
    (this.rulerHook?.material as THREE.Material|undefined)?.dispose();
    this.rulerGroup.removeFromParent();
    this.rulerHint.remove();this.rulerMark.remove();this.rulerLabel?.remove();
    this.rulerLine=null;this.rulerLeader=null;this.rulerLabel=null;this.rulerHook=null;
  }
  private detachListeners(){
    this.viewer?.renderer?.domElement?.removeEventListener('webglcontextlost',this.graphicsLost);
    this.viewer?.renderer?.domElement?.removeEventListener('webglcontextrestored',this.graphicsRestored);
    this.container.removeEventListener('pointerdown',this.pointerDown,true);
    this.container.removeEventListener('pointerup',this.pointerUp,true);
    this.container.removeEventListener('pointermove',this.pointerMove,true);
    this.container.removeEventListener('pointercancel',this.pointerCancel,true);
    this.container.removeEventListener('pointerleave',this.pointerLeave,true);
    this.container.removeEventListener('wheel',this.wheel,true);
    this.container.removeEventListener('wheel',this.wheelEnd);
    this.container.removeEventListener('lostpointercapture',this.pointerCancel,true);
  }

  dispose() {
    this.clearRebuildIndicator();
    this.clearMount();
    this.cancelLoad();this.cancelCameraFrame();this.revisionBytes.clear();
    this.renderStorage?.dispose();this.renderStorage=null;
    this.disposed = true;this.presented=false;this.repairCamera=null; this.loadSequence++;this.cancelSimulationFrame();this.cancelHover();
    this.renderedBuffers?.dispose();this.renderedBuffers=null;
    this.clearHighlights();this.releaseHoverOverlay();for(const item of this.pickGeometry.values())item.dispose();this.pickGeometry.clear();
    for(const material of this.materials.values())material.dispose();this.materials.clear();
    this.resize.disconnect();clearTimeout(this.resizeTimer); this.clearAnnotations();this.clearReview();this.groundGrid?.dispose();
    this.cancelDrag();this.cancelMarquee();this.disposeRuler();
    this.detachListeners();
    this.hoverStatusElement?.remove();this.hoverStatusElement=null;this.motionStatusElement?.remove();this.motionStatusElement=null;
    this.viewer.dispose(); this.display.dispose(); this.host.remove(); this.overlay.remove();this.badgeLayer.remove();this.calloutLayer.remove();this.marqueeElement.remove();this.pressMarker.remove();
  }
}
