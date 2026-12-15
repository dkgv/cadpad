/**
 * Project edits and links for native models (U10): new model, rename, move,
 * duplicate, folder references, Git marks and external changes. Links follow the
 * file where the identity survives; otherwise the caller gets an actionable repair.
 */
import type {NativeCatalogMock,NativeExportRow,NativeModelRow} from './native-catalog';
import {baseName,parentFolder} from './native-catalog';

export type LinkChange={kind:'export'|'model'|'image';from:string;to:string;detail:string};
export type LinkRepair={id:string;missing:string;reason:string;options:string[]};
export type CatalogMutation={catalog:NativeCatalogMock;links:LinkChange[];repairs:LinkRepair[]};
export type GitChange='modified'|'added'|'untracked'|'deleted'|'conflict';
export type NativeGitIndex={files:Map<string,GitChange>;folders:Map<string,GitChange>};

const normalize=(path:string)=>path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
const uniqueOutputs=(outputs:NativeModelRow['outputs'],suffix:string)=>outputs.map(output=>({...output,id:`${output.id}${suffix}`}));

/** Create an empty model file, refusing to overwrite an existing path. */
export function newNativeModel(mock:NativeCatalogMock,path:string,outputs:NativeModelRow['outputs']=[{id:'$native',name:baseName(path).replace(/\.cadpad$/i,'')}]):CatalogMutation{
  const target=normalize(path);
  if(mock.models.some(model=>normalize(model.path)===target))return {catalog:mock,links:[],repairs:[]};
  return {catalog:{...mock,models:[...mock.models,{path:target,outputs}]},links:[],repairs:[]};
}

/** Rename or move one model file; exports keep pointing at it and its outputs. */
function relocateModel(mock:NativeCatalogMock,from:string,to:string):CatalogMutation{
  const source=normalize(from),target=normalize(to);
  if(!mock.models.some(model=>normalize(model.path)===source))return {catalog:mock,links:[],repairs:[]};
  if(source!==target&&mock.models.some(model=>normalize(model.path)===target))return {catalog:mock,links:[],repairs:[]};
  const links:LinkChange[]=[];
  const exports=(mock.exports??[]).map(entry=>{
    if(normalize(entry.origin?.file??'')!==source)return entry;
    links.push({kind:'export',from:source,to:target,detail:`${entry.path} still comes from ${target}`});
    return {...entry,origin:{...entry.origin!,file:target}};
  });
  return {
    catalog:{...mock,models:mock.models.map(model=>normalize(model.path)===source?{...model,path:target}:model),exports},
    links,repairs:[],
  };
}
export const renameNativeModel=(mock:NativeCatalogMock,from:string,to:string)=>relocateModel(mock,from,to);
export const moveNativeModel=(mock:NativeCatalogMock,from:string,folder:string)=>{
  const target=folder?`${normalize(folder)}/${baseName(normalize(from))}`:baseName(normalize(from));
  return relocateModel(mock,from,target);
};

/** Duplicate a model: the copy gets its own output ids, so links stay on the original. */
export function duplicateNativeModel(mock:NativeCatalogMock,from:string,as:string):CatalogMutation{
  const source=normalize(from),target=normalize(as);
  const original=mock.models.find(model=>normalize(model.path)===source);
  if(!original||mock.models.some(model=>normalize(model.path)===target))return {catalog:mock,links:[],repairs:[]};
  const copy:NativeModelRow={path:target,outputs:uniqueOutputs(original.outputs,':copy')};
  return {catalog:{...mock,models:[...mock.models,copy]},links:[],repairs:[]};
}

/** Resolve a folder reference to the models it holds. */
export function resolveFolderReference(mock:NativeCatalogMock,folder:string){
  const path=normalize(folder);
  const models=mock.models.map(model=>normalize(model.path)).filter(model=>parentFolder(model)===path);
  const declared=(mock.folders??[]).map(normalize).some(item=>item===path||item.startsWith(`${path}/`));
  return {path,exists:declared||models.length>0,models};
}

export type ExternalChange={from:string;to?:string};

/**
 * Reconcile a change made outside Cadpad. A moved file keeps its links; a file
 * that disappeared turns into a repair prompt instead of a silently broken model.
 */
export function applyExternalChanges(mock:NativeCatalogMock,changes:ExternalChange[]):CatalogMutation{
  let catalog:NativeCatalogMock=mock;
  const links:LinkChange[]=[],repairs:LinkRepair[]=[];
  for(const change of changes){
    const from=normalize(change.from),to=change.to?normalize(change.to):'';
    const model=catalog.models.find(item=>normalize(item.path)===from);
    if(model){
      if(to&&to.toLocaleLowerCase().endsWith('.cadpad')){const moved=relocateModel(catalog,from,to);catalog=moved.catalog;links.push(...moved.links,{kind:'model',from,to,detail:`${baseName(to)} is the same model file, moved outside Cadpad`});continue;}
      const orphaned=(catalog.exports??[]).filter(entry=>normalize(entry.origin?.file??'')===from);
      for(const entry of orphaned)repairs.push({id:`export:${entry.path}`,missing:entry.path,reason:`${entry.path} came from ${from}, which is no longer in the project.`,options:['Relink to another model','Keep the exported file as standalone']});
      repairs.push({id:`model:${from}`,missing:from,reason:`${baseName(from)} was moved or deleted outside Cadpad.`,options:['Relink to another model file','Remove it from the project']});
      catalog={...catalog,models:catalog.models.filter(item=>normalize(item.path)!==from),exports:(catalog.exports??[]).map(entry=>normalize(entry.origin?.file??'')===from?{...entry,origin:undefined}:entry)};
      continue;
    }
    const asset=[...(catalog.exports??[]),...(catalog.imports??[])].find(item=>normalize(item.path)===from);
    if(asset){
      if(to)links.push({kind:'export',from,to,detail:`${baseName(from)} moved to ${to}`});
      else repairs.push({id:`asset:${from}`,missing:from,reason:`${baseName(from)} is no longer at this location.`,options:['Relink…','Remove from the project']});
    }
  }
  let exports=catalog.exports;
  if(exports?.length){
    exports=exports.map((entry:NativeExportRow)=>{
      const move=links.find(link=>link.from===normalize(entry.path));
      return move?{...entry,path:move.to}:entry;
    });
  }
  const imports=catalog.imports?.map(entry=>{
    const move=links.find(link=>link.from===normalize(entry.path));
    return move?{...entry,path:move.to}:entry;
  });
  const legacy=catalog.legacy?.map(entry=>{
    const move=links.find(link=>link.from===normalize(entry.path));
    return move?{...entry,path:move.to}:entry;
  });
  return {catalog:{...catalog,exports,imports,legacy},links,repairs};
}

/** Git state of a catalog row; folders inherit their entries like the source tree. */
export function nativeRowGit(row:{kind:string;path:string},git:NativeGitIndex|undefined){
  if(!git)return undefined;
  return (row.kind==='folder'?git.folders.get(normalize(row.path)):git.files.get(normalize(row.path)))??undefined;
}

/** Legacy Python stays discoverable: migration keeps the original file untouched. */
export function legacyMigrationAction(row:{path:string}){
  return {
    label:'Migrate to a native model',
    keepsOriginal:true as const,
    message:`Migrating ${baseName(row.path)} creates a new .cadpad model. The original ${baseName(row.path)} is kept unchanged.`,
  };
}
