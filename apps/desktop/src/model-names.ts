/**
 * One naming rule for models made in Explorer. The user types a name; the file
 * name follows from it: `String clamp v5` is saved as `string_clamp_v5.cadpad`.
 */
const withoutExtension=(typed:string)=>typed.trim().replace(/\.(cadpad|py)$/i,'').trim();

/** Model name for what was typed. A typed file name (`string_clamp`) reads as words. */
export function modelDisplayName(typed:string){
  const name=withoutExtension(typed);
  const words=/\s/.test(name)?name:name.replace(/_+/g,' ').trim();
  return words.replace(/^./u,letter=>letter.toLocaleUpperCase());
}
/** File name for a model name, or an empty string when it holds no letters or digits. */
export function modelFileName(typed:string){
  const stem=withoutExtension(typed).normalize('NFC').toLowerCase().replace(/[^\p{L}\p{M}\p{N}]+/gu,'_').replace(/^_+|_+$/g,'');
  return stem?`${stem}.cadpad`:'';
}
/** Path of a new model named `typed` in `parent`. */
export const modelPath=(parent:string,typed:string)=>parent?`${parent}/${modelFileName(typed)}`:modelFileName(typed);
/** True when a file is already at `path`. Case is ignored, as macOS and Windows do. */
export function pathTaken(path:string,taken:Iterable<string>){
  const wanted=path.normalize('NFC').toLowerCase();
  for(const other of taken)if(other.normalize('NFC').toLowerCase()===wanted)return true;
  return false;
}
/** `Untitled`, `Untitled 2`… whose file name is free in `parent`. */
export function unusedModelName(parent:string,taken:Iterable<string>){
  const used=[...taken];
  let name='Untitled',n=2;
  while(pathTaken(modelPath(parent,name),used))name=`Untitled ${n++}`;
  return name;
}
