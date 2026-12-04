export type MessageSink<T>={onmessage:(message:T)=>void};
import type {Project} from './app';
import type {ModelOpenFrame,OpenStage} from './model-open-timing';
import type {Entity} from '@cadpad/viewer';
export type AttachedEntity=Entity&{workspace_id?:string;fill_entities?:Entity[]};
export const MAX_REFERENCES=64;
export type RequirementFace=Entity&{workspace_id:string;part:string;number:number};
export type FacePickCanvas={
  workspace:string;revision:string;
  begin:(faces:RequirementFace[],pick:(entity:Entity,part:string,keepPicking:boolean)=>RequirementFace[])=>void|(()=>void);
};
export type SelectionContext={workspace:string;revision:string;entities:AttachedEntity[];omitted:Set<string>;parts?:Project['model']['parts'];modelLabel?:string;capture:()=>string|null;toggleOmitted:(entity:Entity)=>void;clear:()=>void;faceCanvas?:FacePickCanvas};
export type ToolTab='model'|'move'|'simulate'|'test'|'image'|'assistant';
export type SessionHost={
  workspaceId:string;modelEntry?:{entry:string;builder:string};onOpenModel?:(entry:string,builder:string,sourceReload?:Promise<void>)=>Promise<void>;
  /** Focused canvas session — owns menus, save, motion panels, and dialogs. */
  active:boolean;
  /** Sticky shared shell — owns header, rail, Explorer, and Assistant. */
  chrome:boolean;
  visible:boolean;initialProject?:Project;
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
  /** Selections across all open model tabs belonging to the active project. */
  allSelections?:SelectionContext[];
  /** Number of references already used earlier in the active chat so labels continue past them. */
  referenceOffset?:number;
  onReferenceOffset?:(offset:number)=>void;
  onSelection?:(context:SelectionContext)=>void;
  onOpeningSettled?:()=>void;
  openTiming?:(stage:OpenStage)=>ModelOpenFrame|undefined;
  changes:HTMLElement;openChanges:()=>void;closeChanges:()=>void;
  header:HTMLElement;rail:HTMLElement;notices:HTMLElement;tools:Record<ToolTab,HTMLElement>;
  visibleTools:ToolTab[];
  onProject:(project:Project)=>void;onOpen:(project:Project,options?:{replace?:boolean})=>void;onOpenWorkspace:(workspace:string)=>void;
  showTool:(tool:ToolTab,toggle?:boolean)=>void;
  connectMenu:(channel:MessageSink<string>)=>Promise<void>;
  connectView:(channel:MessageSink<any>)=>Promise<string>;
};
