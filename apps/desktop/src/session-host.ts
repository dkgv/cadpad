export type MessageSink<T>={onmessage:(message:T)=>void};
import type {Project} from './app';
import type {ModelOpenFrame,OpenStage} from './model-open-timing';
import type {CadViewport,Entity,MotionPlan,SelectionMode} from '@cadpad/viewer';
import type {CaptureRequest} from './offscreen-capture';
export type AttachedEntity=Entity&{workspace_id?:string;fill_entities?:Entity[]};
export const MAX_REFERENCES=64;
/** A face picked for a requirement; `letter` (A, B…) is its chip in the text and its badge on the canvas. */
export type RequirementFace=Entity&{workspace_id:string;part:string;letter:string;model?:{entry:string;builder:string}};
export type FacePickCanvas={
  workspace:string;revision:string;
  /** The project model shown in the canvas, when it is one. */
  model?:{entry:string;builder:string};
  /** `mode` is what a click selects: a face, an edge, or a whole object (`part`). */
  begin:(faces:RequirementFace[],pick:(entity:Entity,part:string,keepPicking:boolean)=>RequirementFace[],mode:SelectionMode)=>void|(()=>void);
};
export type SelectionContext={workspace:string;revision:string;entities:AttachedEntity[];omitted:Set<string>;parts?:Project['model']['parts'];modelLabel?:string;/** The project model these entities belong to, when it is one. */model?:{entry:string;builder:string};capture:()=>string|null;toggleOmitted:(entity:Entity)=>void;clear:()=>void;faceCanvas?:FacePickCanvas;/** Visible canvas whose model is not ready to pick yet. */canvasLoading?:boolean};
export type ToolTab='model'|'test'|'image'|'assistant';
export type SessionHost={
  workspaceId:string;modelEntry?:{entry:string;builder:string};/** `preview` opens a tab that the next previewed model replaces until the user works with it. */
  onOpenModel?:(entry:string,builder:string,sourceReload?:Promise<void>,preview?:boolean)=>Promise<void>;
  /** Turn a model's preview tab into a normal one, because it is being changed. */
  keepPreview?:(workspace:string)=>void;
  /** Focused canvas session — owns menus, save, motion panels, and dialogs. */
  active:boolean;
  /** Sticky shared shell — owns header, rail, Explorer, and Assistant. */
  chrome:boolean;
  visible:boolean;initialProject?:Project;
  /** Bring this session's canvas tab to the front. */
  show?:()=>void;
  /** Play a movement in the tab of the model it belongs to. */
  showMotion?:(plan:MotionPlan)=>Promise<void>;
  /** Stable project id for assistant chats across model tabs. */
  projectWorkspace:string;
  /** Workspace of the focused canvas tab (Explorer / agent edits follow this). */
  focusWorkspace:string;
  focusModelEntry?:{entry:string;builder:string};
  /** Project models that have a workspace for the current project sources. */
  modelViews?:()=>{entry:string;builder:string;workspace:string}[];
  /** Resolve (or build in the background, without a tab) a project model's workspace. */
  ensureModelView?:(entry:string,builder:string)=>Promise<{workspace:string;revision:string}>;
  /** Model chosen in Explorer that is still opening. */
  openingModel?:{entry:string;builder:string};
  focusSelection?:SelectionContext;
  /** Face-pick surfaces of every visible model canvas in the active project, so one pick can span tabs. */
  faceCanvases?:FacePickCanvas[];
  /** A project model is open, but no canvas can take a pick yet because one is still loading. */
  facePickWaiting?:boolean;
  /** Selections across all open model tabs belonging to the active project. */
  allSelections?:SelectionContext[];
  /** Number of references already used earlier in the active chat so labels continue past them. */
  referenceOffset?:number;
  onReferenceOffset?:(offset:number)=>void;
  onSelection?:(context:SelectionContext)=>void;
  onOpeningSettled?:()=>void;
  openTiming?:(stage:OpenStage)=>ModelOpenFrame|undefined;
  /** Names stored in the project's model files, by path; tabs show them. */
  onModelNames?:(names:Record<string,string>)=>void;
  /** Close every tab that shows the project model `entry`, after its file was deleted. */
  closeModel?:(entry:string)=>void;
  /** An open tab has changes to `entry` that are not in its file. */
  modelUnsaved?:(entry:string)=>boolean;
  changes:HTMLElement;openChanges:()=>void;closeChanges:()=>void;
  /** Plans open in their own tabs, and where each is drawn. */
  plans:{chatId:string;planId:string;host:HTMLElement}[];
  openPlan:(chatId:string,planId:string,title:string)=>void;namePlan:(planId:string,title:string)=>void;
  header:HTMLElement;rail:HTMLElement;notices:HTMLElement;tools:Record<ToolTab,HTMLElement>;
  status:HTMLElement|null;
  visibleTools:ToolTab[];
  onProject:(project:Project)=>void;onOpen:(project:Project,options?:{replace?:boolean})=>void;onOpenWorkspace:(workspace:string)=>void;
  showTool:(tool:ToolTab,toggle?:boolean)=>void;
  connectMenu:(channel:MessageSink<string>)=>Promise<void>;
  connectView:(channel:MessageSink<any>)=>Promise<string>;
  /** Draw a capture without a canvas, for a background tab that has not drawn this revision. */
  captureOffscreen:(request:CaptureRequest)=>Promise<ReturnType<CadViewport['capture']>>;
};
