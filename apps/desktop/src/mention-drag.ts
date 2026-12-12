/** Drag payload for an Explorer file or model dropped on the assistant composer. */
export const MENTION_DRAG_TYPE='application/x-cadpad-mention';

function normalizePath(path:string){
  return path.replaceAll('\\','/').replace(/^\.\//,'').replace(/\/+$/,'');
}

/** The project-relative paths a drag should insert, as `@path` mentions. */
export function writeMentionDrag(transfer:DataTransfer|null,paths:string[]){
  if(!transfer)return;
  const unique:string[]=[];
  for(const path of paths){
    const normalized=normalizePath(path);
    if(!normalized||normalized==='.'||normalized==='..'||unique.includes(normalized))continue;
    unique.push(normalized);
  }
  if(!unique.length)return;
  transfer.setData(MENTION_DRAG_TYPE,JSON.stringify({paths:unique}));
  transfer.setData('text/plain',unique.map(path=>`@${path}`).join(' '));
  transfer.effectAllowed='copy';
}

export function readMentionDrag(transfer:DataTransfer):string[]|null{
  const raw=transfer.getData(MENTION_DRAG_TYPE);
  if(!raw)return null;
  try{
    const data=JSON.parse(raw) as {paths?:unknown};
    if(!Array.isArray(data.paths))return null;
    const paths=data.paths.filter((path):path is string=>typeof path==='string'&&!!normalizePath(path)).map(normalizePath);
    return paths.length?paths:null;
  }catch{return null;}
}
