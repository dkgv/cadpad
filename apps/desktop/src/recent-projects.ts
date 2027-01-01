/** The project folders in File > Open Recent, most recently used first. */
const KEY='cadpad.recent-projects.v1';
const MENU_LIMIT=10;
type KnownProject={workspace_id:string;name:string;model_parent?:string;project_directory?:string|null};

function usedFolders():string[]{
  try{
    const stored:unknown=JSON.parse(window.localStorage.getItem(KEY)??'[]');
    return Array.isArray(stored)?stored.filter((folder):folder is string=>typeof folder==='string'):[];
  }catch{return [];}
}

export function rememberRecentProject(folder:string){
  const used=[folder,...usedFolders().filter(item=>item!==folder)].slice(0,32);
  try{window.localStorage.setItem(KEY,JSON.stringify(used));}catch{}
}

/** The folder a project is in, shortened: `~/Code/stringer`, or `…/parts/2026` when it is deep. */
function location(folder:string){
  const mark=folder.includes('\\')?'\\':'/';
  const parent=folder.replace(/[\\/]+$/,'').split(mark).slice(0,-1).join(mark)||mark;
  const short=parent.replace(/^(?:\/(?:Users|home)|[A-Za-z]:\\Users)[\\/][^\\/]+/,'~');
  const parts=short.split(mark);
  return parts.length>4?['…',...parts.slice(-2)].join(mark):short;
}

/** Saved projects other than the one on screen. Projects never seen in use follow the used ones. */
export function recentProjects(known:KnownProject[],current?:string|null):{id:string;name:string}[]{
  const used=usedFolders();
  const rank=(folder:string)=>{const at=used.indexOf(folder);return at<0?used.length:at;};
  // One folder can have several workspaces.
  const folders=new Map<string,KnownProject>();
  for(const item of known){
    const folder=item.project_directory;
    if(folder&&folder!==current&&!item.model_parent&&!folders.has(folder))folders.set(folder,item);
  }
  const shown=[...folders].sort(([a],[b])=>rank(a)-rank(b)).slice(0,MENU_LIMIT);
  return shown.map(([folder,item])=>{
    return {id:item.workspace_id,name:`${item.name||'Untitled'} — ${location(folder)}`};
  });
}
