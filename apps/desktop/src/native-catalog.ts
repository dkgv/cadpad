/**
 * Mock native project catalog (U02). The Explorer maps folders to native folders,
 * a model file to one `.cadpad` row, its builders to named models or outputs and
 * exported files to children of the model they came from. Row ids are always
 * project + file + entry, so two same-named files never share a row.
 */
import {fuzzyMatch,fuzzyScoreBest} from './fuzzy-match';

export type NativeOutput={id:string;name:string;kind?:'model'|'output'};
/** A part inside a model file, with the names it is placed under. Searchable, but not a tree row. */
export type NativePartEntry={id:string;name:string;instances:string[]};
export type NativeModelRow={path:string;outputs:NativeOutput[];parts?:NativePartEntry[];readOnlyReason?:string;
  /** STL or STEP file the model was remade from. */
  basedOn?:string};
export type NativeExportRow={path:string;format:'step'|'stl';origin?:{file:string;output:string};stale?:boolean;missing?:boolean};
export type NativeAssetRow={path:string;format:'step'|'stl';missing?:boolean;note?:string};
export type NativeLegacyRow={path:string;migrated?:boolean};
/** Mock project catalog. Desktop work runs from this until the kernel publishes one. */
export type NativeCatalogMock={
  project:{id:string;name:string};
  folders?:string[];
  models:NativeModelRow[];
  exports?:NativeExportRow[];
  imports?:NativeAssetRow[];
  legacy?:NativeLegacyRow[];
  /** Internal generator scripts. Never rendered as editable documents. */
  internal?:string[];
};

export type NativeCatalogKind='folder'|'modelFile'|'model'|'output'|'export'|'olderExports'|'import'|'legacy';
export type NativeCatalogNode={
  id:string;kind:NativeCatalogKind;label:string;path:string;
  /** Project-relative file that owns this row; folders use their own path. */
  file:string;
  /** Entry identity inside the file: `$file`, an output id, `$folder`, or the asset entry. */
  entry:string;
  depth:number;
  badge?:string;
  note?:string;
  format?:'step'|'stl';
  stale?:boolean;
  missing?:boolean;
  readOnlyReason?:string;
  /** Parts inside this model file. */
  parts?:NativePartEntry[];
  /** STL or STEP file the model was remade from. */
  basedOn?:string;
  children:NativeCatalogNode[];
};

export const FILE_ENTRY='$file',FOLDER_ENTRY='$folder';
/**
 * Hidden store for generated logic: project-relative `.cadpad/generators/<sha256>.js`.
 * These files are version-controlled inputs, but they are never rows: not in
 * Explorer, search, quick open, recent models or Git change rows.
 */
export const MANAGED_STORE='.cadpad/generators';
const DIGEST_NAME=/^[a-f0-9]{64}$/;
const byName=new Intl.Collator(undefined,{sensitivity:'base',numeric:true}).compare;
export const baseName=(path:string)=>path.split('/').pop()||path;
export const parentFolder=(path:string)=>{const parts=path.split('/');parts.pop();return parts.join('/');};
const normalize=(path:string)=>path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
const extension=(path:string)=>{const name=baseName(path);const at=name.lastIndexOf('.');return at<0?'':name.slice(at+1).toLocaleLowerCase();};
const assetFormat=(path:string):'step'|'stl'=>extension(path)==='stl'?'stl':'step';

/** True for a path inside Cadpad's hidden store; model files end in `.cadpad`, the store is a folder named `.cadpad`. */
export function isManagedNativePath(path:string){
  const segments=normalize(path).split('/');
  return segments.length>1&&segments[0]==='.cadpad';
}

/** Digest a managed file is named after, or null when the path is not a managed file. */
export function managedDigestOf(path:string){
  if(!isManagedNativePath(path))return null;
  const name=baseName(normalize(path));
  const at=name.lastIndexOf('.');
  const stem=at<0?name:name.slice(0,at);
  return DIGEST_NAME.test(stem)?stem:null;
}

/** Project-relative store path for a digest. */
export function managedPathFor(digest:string){
  return `${MANAGED_STORE}/${digest}.js`;
}

/** Drop every path that lives in the hidden generator store. */
export function withoutManagedPaths<T extends {path:string}>(entries:readonly T[]|undefined){
  return [...(entries??[])].filter(entry=>!isManagedNativePath(entry.path));
}

/** Stable row identity: project + file + entry. */
export function nativeRowId(project:string,file:string,entry:string){
  return `${project}|${file}#${entry}`;
}

const KIND_RANK:Record<NativeCatalogKind,number>={folder:0,modelFile:1,legacy:2,import:3,export:4,olderExports:5,model:1,output:2};

/** Accessible name of a row: label, kind, owner and any read-only or stale state. */
export function nativeRowName(node:Pick<NativeCatalogNode,'kind'|'label'|'file'|'path'|'missing'|'stale'|'format'|'note'|'readOnlyReason'>){
  const parts=[node.label];
  switch(node.kind){
    case 'folder':parts.push('folder',node.path);break;
    case 'modelFile':parts.push('model file');break;
    case 'model':case 'output':parts.push(node.kind=== 'model'?'model':'output',`in ${node.file}`);break;
    case 'export':parts.push(`exported ${node.format??''}`.trim(),node.note??`from ${node.file}`);break;
    case 'olderExports':parts.push(`from earlier versions of ${node.file}`);break;
    case 'import':parts.push(`imported ${node.format??''}`.trim(),node.missing?'file missing':'');break;
    case 'legacy':parts.push('legacy Python model, read-only');break;
  }
  if(node.stale)parts.push('out of date');
  if(node.missing&&node.kind!=='import')parts.push('file missing');
  if(node.readOnlyReason)parts.push(node.readOnlyReason);
  return parts.filter(Boolean).join(', ');
}

/** True only for rows a user may edit. Internal scripts and legacy Python are excluded. */
export function isEditableNativeRow(node:Pick<NativeCatalogNode,'kind'|'readOnlyReason'>){
  return (node.kind==='model'||node.kind==='output'||node.kind==='modelFile')&&!node.readOnlyReason;
}

function sortNodes(nodes:NativeCatalogNode[]){
  nodes.sort((a,b)=>KIND_RANK[a.kind]-KIND_RANK[b.kind]||byName(a.label,b.label)||byName(a.path,b.path));
  for(const node of nodes)sortNodes(node.children);
  return nodes;
}

function node(project:string,kind:NativeCatalogKind,path:string,entry:string,label:string):NativeCatalogNode{
  return {id:nativeRowId(project,path,entry),kind,label,path,file:path,entry,depth:0,children:[]};
}

/** Build the Explorer tree for a mock project catalog. Internal scripts are dropped. */
export function buildNativeCatalog(mock:NativeCatalogMock):NativeCatalogNode[]{
  const project=mock.project.id;
  const internal=new Set((mock.internal??[]).map(normalize));
  const shown=<T extends {path:string}>(list:T[]|undefined)=>withoutManagedPaths(list).filter(item=>!internal.has(normalize(item.path)));
  const models=shown(mock.models),exports=shown(mock.exports),imports=shown(mock.imports),legacy=shown(mock.legacy);
  const folders=new Map<string,NativeCatalogNode>();
  const roots:NativeCatalogNode[]=[];
  const container=(path:string):NativeCatalogNode[]=>{
    if(!path)return roots;
    const existing=folders.get(path);
    if(existing)return existing.children;
    const created=node(project,'folder',path,FOLDER_ENTRY,baseName(path));
    folders.set(path,created);
    const parent=parentFolder(path);
    (parent?container(parent):roots).push(created);
    return created.children;
  };
  const ensureFolders=(path:string)=>{
    const segments=path.split('/').filter(Boolean);
    let prefix='';
    for(const segment of segments){prefix=prefix?`${prefix}/${segment}`:segment;container(prefix);}
  };
  for(const declared of (mock.folders??[]).map(normalize).filter(folder=>folder&&!isManagedNativePath(folder)))ensureFolders(declared);
  for(const file of [...models,...exports,...imports,...legacy])ensureFolders(parentFolder(normalize(file.path)));

  const modelFiles=new Map<string,NativeCatalogNode>();
  for(const model of models){
    const path=normalize(model.path);
    const fileNode=node(project,'modelFile',path,FILE_ENTRY,baseName(path));
    if(model.readOnlyReason)fileNode.readOnlyReason=model.readOnlyReason;
    for(const output of model.outputs){
      const row=node(project,output.kind==='output'?'output':'model',path,output.id,output.name);
      row.file=path;
      if(model.readOnlyReason)row.readOnlyReason=model.readOnlyReason;
      fileNode.children.push(row);
    }
    // A `.cadpad` file holds one model: show the model itself, and keep a file row only when it also has named outputs.
    const shownNode=fileNode.children.length===1&&fileNode.children[0].kind==='model'?fileNode.children[0]:fileNode;
    if(model.parts?.length)shownNode.parts=model.parts;
    if(model.basedOn)shownNode.basedOn=normalize(model.basedOn);
    modelFiles.set(path,shownNode);
    container(parentFolder(path)).push(shownNode);
  }
  for(const entry of exports){
    const path=normalize(entry.path);
    const origin=entry.origin?{file:normalize(entry.origin.file),output:entry.origin.output}:null;
    const fileNode=origin?modelFiles.get(origin.file):undefined;
    const row=node(project,'export',path,'',baseName(path));
    row.badge=fileNode?'exported from this model':'exported';
    row.format=entry.format;
    if(entry.stale)row.stale=true;
    if(entry.missing)row.missing=true;
    row.note=origin?(fileNode?`Exported from ${origin.file}`:`Source ${origin.file} is missing`):'Exported file with no source';
    if(fileNode){
      (fileNode.entry===origin!.output?fileNode:fileNode.children.find(child=>child.entry===origin!.output)??fileNode).children.push(row);
    }else container(parentFolder(path)).push(row);
  }
  for(const entry of imports){
    const path=normalize(entry.path);
    const row=node(project,'import',path,FILE_ENTRY,baseName(path));
    row.badge='imported';
    row.format=entry.format;
    if(entry.missing)row.missing=true;
    if(entry.note)row.note=entry.note;
    container(parentFolder(path)).push(row);
  }
  for(const entry of legacy){
    const path=normalize(entry.path);
    const row=node(project,'legacy',path,FILE_ENTRY,baseName(path));
    row.badge=entry.migrated?'migrated':'legacy';
    row.readOnlyReason='Legacy Python model. Migrate it to edit; the original file is kept.';
    container(parentFolder(path)).push(row);
  }
  // Exports of earlier versions pile up while a model is worked on, so they share one closed row.
  for(const owner of new Set([...modelFiles.values()].flatMap(file=>[file,...file.children]))){
    const older=owner.children.filter(child=>child.kind==='export'&&child.stale&&!child.missing);
    if(older.length<2)continue;
    const group=node(project,'olderExports',owner.path,`${owner.entry}/$older`,`${older.length} outdated exports`);
    group.children=older;
    owner.children=[...owner.children.filter(child=>!older.includes(child)),group];
  }
  sortNodes(roots);
  const stamp=(nodes:NativeCatalogNode[],depth:number)=>{
    for(const row of nodes){row.depth=depth;stamp(row.children,depth+1);}
  };
  stamp(roots,0);
  return roots;
}

/** Display order for the rows that are visible with `expanded` disclosures open. */
export function flattenNativeCatalog(roots:NativeCatalogNode[],expanded:ReadonlySet<string>,out:NativeCatalogNode[]=[]){
  for(const row of roots){
    out.push(row);
    if(expanded.has(row.id)&&row.children.length)flattenNativeCatalog(row.children,expanded,out);
  }
  return out;
}

export type NativeSearchResult={
  /** Rows to render: matches plus the ancestors that lead to them. */
  keep:Set<string>;
  /** Folders that must open so every match is visible. */
  expand:Set<string>;
  matches:NativeCatalogNode[];
  /** Row id to the names of the parts inside it that matched. */
  parts:Map<string,string[]>;
};

const rowText=(row:NativeCatalogNode)=>`${row.label} ${row.path} ${row.badge??''} ${row.note??''} ${row.format??''}`;

/** Fuzzy search over filename, folder, model, output and contained part names. Clearing it restores the tree. */
export function searchNativeCatalog(roots:NativeCatalogNode[],query:string):NativeSearchResult{
  const search=query.trim().toLocaleLowerCase();
  const keep=new Set<string>(),expand=new Set<string>(),matches:NativeCatalogNode[]=[],parts=new Map<string,string[]>();
  if(!search)return {keep,expand,matches,parts};
  const walk=(nodes:NativeCatalogNode[],ancestors:NativeCatalogNode[])=>{
    for(const row of nodes){
      const inside=(row.parts??[]).filter(part=>fuzzyMatch(search,part.name)).map(part=>part.name);
      if(inside.length)parts.set(row.id,inside);
      if(row.kind!=='olderExports'&&(inside.length||fuzzyMatch(search,rowText(row))||fuzzyMatch(search,baseName(row.path)))){
        matches.push(row);
        keep.add(row.id);
        for(const ancestor of ancestors){keep.add(ancestor.id);expand.add(ancestor.id);}
      }
      walk(row.children,[...ancestors,row]);
    }
  };
  walk(roots,[]);
  return {keep,expand,matches,parts};
}

export type NativeQuickOpenRow={
  id:string;label:string;detail:string;kind:NativeCatalogKind|'part';file:string;entry:string;path:string;search:string;
  /** Parts only: the tree row that contains it, and the instances to select. */
  owner?:string;instances?:string[];
};

/** Quick open candidates: model files, named models/outputs, the parts inside them, exports, imports, folders and legacy models. */
export function nativeQuickOpenRows(roots:NativeCatalogNode[],out:NativeQuickOpenRow[]=[]){
  for(const row of roots){
    if(row.kind!=='olderExports')out.push({
      id:row.id,label:row.label,
      detail:row.kind==='folder'?row.path:row.kind==='model'||row.kind==='output'?row.file:row.path,
      kind:row.kind,file:row.file,entry:row.entry,path:row.path,
      search:`${rowText(row)} ${row.path}`,
    });
    for(const part of row.parts??[])out.push({
      id:`${row.id}/${part.id}`,label:part.name,detail:row.file,kind:'part',file:row.file,entry:'$native',path:row.path,
      search:`${part.name} ${row.label} ${row.path}`,owner:row.id,instances:part.instances,
    });
    nativeQuickOpenRows(row.children,out);
  }
  return out;
}

/** Rank quick-open rows for `query`; an empty query keeps tree order and leaves out parts. */
export function rankNativeQuickOpen(rows:NativeQuickOpenRow[],query:string){
  const search=query.trim();
  if(!search)return rows.filter(row=>row.kind!=='part');
  return rows
    .map((row,index)=>({row,index,score:fuzzyScoreBest(search,[row.label,row.detail,row.search])}))
    .filter(item=>item.score!==null)
    .sort((a,b)=>a.score!-b.score!||a.index-b.index)
    .map(item=>item.row);
}

/** Ancestors of a row id, so revealing the active model opens only its branch. */
export function nativeAncestors(roots:NativeCatalogNode[],id:string,path:NativeCatalogNode[]=[]):NativeCatalogNode[]|null{
  for(const row of roots){
    if(row.id===id)return path;
    const found=nativeAncestors(row.children,id,[...path,row]);
    if(found)return found;
  }
  return null;
}

export function findNativeRow(roots:NativeCatalogNode[],id:string):NativeCatalogNode|null{
  for(const row of roots){
    if(row.id===id)return row;
    const found=findNativeRow(row.children,id);
    if(found)return found;
  }
  return null;
}

/** Builder label used for a named model or output; matches Explorer's model captions. */
export function nativeOutputName(builder:{id:string;label:string;kind?:string}){
  if(builder.kind==='model_file'||builder.id==='$native')return builder.label;
  const stem=builder.id.split(':')[0];
  return stem.replace(/_/g,' ').replace(/^./,letter=>letter.toLocaleUpperCase());
}

export type NativeFileOutput={id:string;name?:string;occurrences?:string[];formats?:string[]};
export type NativeFilePart={id:string;name?:string;features?:number;link?:{path:string;part?:string|null}|null};
export type NativeFileMeta={
  title?:string;name?:string;file_name?:string;available?:boolean;diagnostic?:string|null;
  legacy?:boolean;read_only?:boolean;parts?:number;part_list?:NativeFilePart[];
  outputs?:NativeFileOutput[];occurrences?:Array<{id:string;name?:string;part?:string;parent?:string|null}>;
  generators?:Array<{id:string;outputs?:string[];description?:string|null}>;features?:number;parameters?:number;
  based_on?:string|null;
};
export type SourceFileLike={
  path:string;description?:string;legacy?:boolean;diagnostic?:string|null;stale?:boolean;missing?:boolean;native?:NativeFileMeta;
  builders:{id:string;label:string;kind?:string;available?:boolean}[];
  exported_from?:{source:string;builder:string};
};
const MODEL_KINDS=new Set(['geometry_candidate','part','assembly','model_file']);
const CAD_KINDS=new Set(['geometry_candidate','part','assembly']);
const isCadpadPath=(path:string)=>path.toLocaleLowerCase().endsWith('.cadpad');

export type ModelTarget={path:string;instances:string[];definition?:string};

/** Follow whole-model placements and part links, keeping IDs local to the destination. */
export function placedModelTarget(files:readonly SourceFileLike[],entry:string,id:string):ModelTarget|null{
  const byPath=new Map(files.map(file=>[normalize(file.path),file.native]));
  const start=normalize(entry);
  let path=start,instances:string[]=[];
  const visited=new Set<string>();
  for(const segment of id.split('/')){
    const meta=byPath.get(path);
    const base=segment.replace(/\[\d+\]$/,'');
    const placed=meta?.occurrences?.find(item=>item.id===segment)??meta?.occurrences?.find(item=>item.id===base);
    let partId=placed?.part??base;
    instances=[segment,...(placed?.name?[placed.name]:[])];
    while(partId){
      const key=JSON.stringify([path,partId]);
      if(visited.has(key))return null;
      visited.add(key);
      const source=byPath.get(path);
      const exact=source?.part_list?.find(part=>part.id===partId);
      const [alias,...rest]=partId.split('/');
      const link=(exact??source?.part_list?.find(part=>part.id===alias))?.link;
      if(!link){
        if(!placed||!instances.length){
          const copies=source?.occurrences?.filter(item=>item.part===partId)??[];
          instances.push(...copies.flatMap(item=>item.name?[item.id,item.name]:[item.id]));
        }
        instances.push(partId,...(exact?.name?[exact.name]:[]));
        break;
      }
      path=normalize(link.path);
      instances=[];
      partId=(!exact&&rest.join('/'))||link.part||'';
    }
  }
  return path!==start&&byPath.has(path)?{path,instances:[...new Set(instances)]}:null;
}

/** Plain label for a named native output: supplied name, else a humanised id. */
export function nativeOutputLabel(id:string,name?:string){
  if(name?.trim())return name.trim();
  const stem=id.split(/[:/]/).pop()||id;
  return stem.replace(/[_-]/g,' ').replace(/^./,letter=>letter.toLocaleUpperCase());
}

/** `Bolt 3` and `bolt_12` are placements of `bolt`. */
const placedName=(name:string)=>name.trim().replace(/[\s_:.#-]+\d+$/,'')||name;

/**
 * Searchable parts of a native file. A part placed under an unrelated name
 * (`Left bracket` of part `Bracket`) is listed under that name too; numbered
 * copies share one entry.
 */
function nativePartsFromFile(meta:NativeFileMeta|undefined,outputs:NativeOutput[]):NativePartEntry[]{
  if(!meta)return [];
  const list=meta.part_list??[],entries:NativePartEntry[]=[];
  for(const part of list){
    const own=nativeOutputLabel(part.id,part.name),ownKey=placedName(own).toLocaleLowerCase();
    const base:NativePartEntry={id:part.id,name:own,instances:[]};
    const aliases=new Map<string,NativePartEntry>();
    for(const occurrence of meta.occurrences??[]){
      if(occurrence.part!==part.id)continue;
      const name=occurrence.name?.trim()||occurrence.id;
      const key=placedName(name).toLocaleLowerCase();
      if(key===ownKey||!occurrence.name?.trim()){base.instances.push(name,occurrence.id);continue;}
      const alias=aliases.get(key);
      if(alias){alias.name=placedName(name);alias.instances.push(name,occurrence.id);}
      else aliases.set(key,{id:`${part.id}@${occurrence.id}`,name,instances:[name,occurrence.id]});
    }
    // The part's own name still selects something when every copy is renamed.
    if(!base.instances.length)base.instances=[...aliases.values()].flatMap(alias=>alias.instances);
    base.instances.push(own,part.id);
    entries.push(base,...aliases.values());
  }
  // A single part named after its model adds nothing to the model's own row.
  if(entries.length===1&&outputs.some(output=>output.name.toLocaleLowerCase()===entries[0].name.toLocaleLowerCase()))return [];
  return entries;
}

function nativeOutputsFromFile(file:SourceFileLike,path:string):NativeOutput[]{
  const meta=file.native;
  const title=meta?.name||meta?.title||file.builders.find(builder=>builder.kind==='model_file')?.label||baseName(path).replace(/\.cadpad$/i,'');
  if(meta){
    // A file without declared outputs is still one model; its parts are not outputs.
    const listed=meta.outputs??[];
    // The only output is the model itself. Its id is often just `out:main`, so show the model's name.
    const only=listed.length===1;
    if(listed.length)return listed.map((item,index)=>({
      id:index===0?'$native':item.id,
      name:only?title:nativeOutputLabel(item.id,item.name),
      kind:index===0?'model':'output',
    }));
    return [{id:'$native',name:title,kind:'model'}];
  }
  const builders=file.builders.filter(builder=>builder.available!==false&&MODEL_KINDS.has(builder.kind??''));
  // A `.cadpad` file has one model; its builders are named outputs inside it.
  if(builders.length)return builders.map((builder,index)=>({
    id:index===0?'$native':builder.id,
    name:nativeOutputName(builder),
    kind:index===0?'model':'output',
  }));
  return [{id:'$native',name:title,kind:'model'}];
}

/**
 * U02 mapping from the existing project source index: folder → native folder,
 * Python/CAD file → `.cadpad` row (or a legacy row when it cannot build),
 * builder → named model or output, exported file → child of its origin.
 * Live `.cadpad` metadata (model name, outputs, parts, legacy and errors) is
 * preserved. Legacy Python stays a real `.py` row when `preservePythonLegacy`
 * is set (live mixed projects), instead of inventing a future `.cadpad` path.
 */
export function nativeCatalogFromSource(input:{project:{id:string;name:string};files:SourceFileLike[];internal?:string[];preservePythonLegacy?:boolean}):NativeCatalogMock{
  const folders:string[]=[],models:NativeModelRow[]=[],exports:NativeExportRow[]=[],imports:NativeAssetRow[]=[],legacy:NativeLegacyRow[]=[];
  const nativePath=(path:string)=>input.preservePythonLegacy?path:path.replace(/\.py$/i,'.cadpad');
  for(const file of input.files){
    const path=normalize(file.path);
    const parent=parentFolder(path);
    if(parent)folders.push(parent);
    if(file.exported_from){
      exports.push({
        path,format:assetFormat(path),
        origin:{file:nativePath(normalize(file.exported_from.source)),output:file.exported_from.builder},
        ...(file.stale?{stale:true}:{}),
        ...(file.missing?{missing:true}:{}),
      });
      continue;
    }
    const meta=file.native;
    if(input.preservePythonLegacy&&/\.py$/i.test(path)){
      legacy.push({path});
      continue;
    }
    if(isCadpadPath(path)){
      if(file.legacy||meta?.legacy){legacy.push({path});continue;}
      const outputs=nativeOutputsFromFile(file,path);
      const diagnostic=meta?.diagnostic??file.diagnostic??null;
      const readOnlyReason=meta?.available===false||(!file.builders.length&&diagnostic)
        ?diagnostic||'This model could not be read.'
        :undefined;
      const parts=nativePartsFromFile(meta,outputs);
      models.push({path,outputs,...(parts.length?{parts}:{}),...(readOnlyReason?{readOnlyReason}:{}),...(meta?.based_on?{basedOn:meta.based_on}:{})});
      continue;
    }
    const builders=file.builders.filter(builder=>builder.available!==false&&MODEL_KINDS.has(builder.kind??''));
    const modelBuilders=builders.filter(builder=>CAD_KINDS.has(builder.kind??''));
    const assets=builders.filter(builder=>builder.kind==='model_file');
    for(const asset of assets)imports.push({path,format:assetFormat(path),...(file.description?{note:file.description}:{})});
    if(modelBuilders.length){
      const target=nativePath(path);
      const targetParent=parentFolder(target);
      if(targetParent)folders.push(targetParent);
      models.push({path:target,outputs:modelBuilders.map(builder=>({id:builder.id,name:nativeOutputName(builder),kind:'model'}))});
      continue;
    }
    if(assets.length)continue;
    if(file.legacy||/\.py$/i.test(path))legacy.push({path});
  }
  return {project:input.project,folders:[...new Set(folders)].sort(byName),models,exports,imports,legacy};
}

/**
 * Build the live Explorer catalog from the shared project source index.
 * Returns null for projects without any native `.cadpad` file so the existing
 * Python source catalog keeps its full behavior. Legacy Python files stay
 * discoverable as `.py` rows with migration; standalone STEP/STL files remain
 * imports and exported files follow their source provenance.
 */
export function nativeCatalogFromIndex(input:{project:{id:string;name:string};files:SourceFileLike[];directories?:string[];internal?:string[]}):NativeCatalogMock|null{
  const files=input.files??[];
  if(!files.some(file=>isCadpadPath(normalize(file.path))||file.native))return null;
  const mapped=nativeCatalogFromSource({project:input.project,files,internal:input.internal,preservePythonLegacy:true});
  const folders=[...new Set([...(mapped.folders??[]),...(input.directories??[]).map(normalize).filter(folder=>folder&&!isManagedNativePath(folder))])].sort(byName);
  return {...mapped,folders};
}
