/**
 * Requirement prose is a plain string in which a model mention is a token:
 * `@[Label](entry#builder)` or, for a part inside a model, `@[Label](entry#builder/part)`.
 * The label is display only, so renaming it never breaks a stored requirement.
 * A face picked on the canvas is `@[Part](face:A@entry#builder/part)`: lettered A, B… like the
 * Assistant's geometry references, and sent with the request in letter order. The part it
 * was picked on follows the `@`, so a reopened draft still knows it; older text has `face:A` alone.
 * Once the engine has resolved the face, its id follows the letter: `face:A=plane_3@entry#builder/part`
 * (escaped like a target), so the compiler can use the face without the assistant's help.
 * Pure and dependency free so tests can load it directly.
 */
export type ModelTarget={entry:string;builder:string};
export type TokenTarget=ModelTarget&{part?:string};
export type TextSegment={kind:'text';text:string};
export type TokenSegment={kind:'token';label:string;entry:string;builder:string;part?:string;raw:string};
/** What a canvas pick was: a face, an edge, or a whole object. */
export type PickGeometry='face'|'edge'|'object';
export type FaceSegment={kind:'face';label:string;letter:string;geometry:PickGeometry;faceId?:string;pickedFingerprint?:string;target?:TokenTarget;raw:string};
/** The word a chip shows for a picked face, edge, or object. */
export function pickWord(geometry?:PickGeometry){return geometry==='edge'?'Edge':geometry==='object'?'Object':'Face';}
/** The chip kind of a picked entity id (`face:0`, `edge:1`, `part:0`). */
export function geometryOf(entityId:string):PickGeometry{return entityId.startsWith('edge:')?'edge':entityId.startsWith('part:')?'object':'face';}
export type Segment=TextSegment|TokenSegment|FaceSegment;

const TOKEN=/@\[([^\]\n]*)\]\(([^()\n]*)\)/g;
// Characters that would end a target early are escaped, so any entry path round-trips.
const escapeTarget=(value:string)=>value.replace(/[%()]/g,char=>'%'+char.charCodeAt(0).toString(16).toUpperCase().padStart(2,'0'));
const unescapeTarget=(value:string)=>value.replace(/%(25|28|29)/gi,(_,hex:string)=>String.fromCharCode(parseInt(hex,16)));
// A face id sits between `=` and `@`, so those two are escaped as well.
const escapeId=(value:string)=>value.replace(/[%()@=~]/g,char=>'%'+char.charCodeAt(0).toString(16).toUpperCase().padStart(2,'0'));
const unescapeId=(value:string)=>value.replace(/%(25|28|29|40|3D|7E)/gi,(_,hex:string)=>String.fromCharCode(parseInt(hex,16)));
const cleanLabel=(label:string)=>label.replace(/[\[\]\s]+/g,' ').trim();

/** The token text for one mention. */
export function tokenFor(target:TokenTarget&{label:string}):string{
  return `@[${cleanLabel(target.label)}](${targetText(target)})`;
}

const PICK=/^(face|edge|object):([A-Z]+)(?:=([^@]*))?(?:@(.+))?$/;
/** A face chip's label: the model file it was picked on, then its part, so a face on the wrong model is visible. */
export function faceLabel(model:ModelTarget|undefined,part:string):string{
  if(!model)return part;
  const file=model.entry.split('/').pop()||model.entry;
  return part===file?file:`${file} / ${part}`;
}
/**
 * The model and part a face chip's label (see `faceLabel`) names, among `models`: how a saved
 * requirement's face chips find their part again once the picking session that made them is gone.
 */
export function faceTargetOf(label:string,models:ModelTarget[]):{model:ModelTarget;part:string}|undefined{
  const split=label.indexOf(' / ');
  const file=split<0?label:label.slice(0,split),part=split<0?label:label.slice(split+3);
  const matches=models.filter(model=>(model.entry.split('/').pop()||model.entry)===file);
  // Several builders in one file: the label can't tell them apart, so prefer none to a wrong preview.
  return matches.length===1&&part?{model:matches[0],part}:undefined;
}
/** The token text for one canvas pick: `label` names its part, `letter` the reference, `target` the part it lies on. */
export function faceToken(face:{label:string;letter:string;geometry?:PickGeometry;faceId?:string;pickedFingerprint?:string;target?:TokenTarget}):string{
  const geometry=face.geometry??'face';
  return `@[${cleanLabel(face.label)}](${geometry}:${face.letter}${geometry==='face'&&face.faceId?'='+escapeId(face.faceId)+(face.pickedFingerprint?'~'+face.pickedFingerprint:''):''}${face.target?'@'+targetText(face.target):''})`;
}
const targetText=(target:TokenTarget)=>`${escapeTarget(target.entry)}#${escapeTarget(target.part?`${target.builder}/${target.part}`:target.builder)}`;

function targetOf(body:string):TokenTarget|null{
  const hash=body.indexOf('#');
  if(hash<=0)return null;
  const entry=unescapeTarget(body.slice(0,hash)),path=unescapeTarget(body.slice(hash+1));
  const slash=path.indexOf('/');
  const builder=slash<0?path:path.slice(0,slash),part=slash<0?undefined:path.slice(slash+1);
  if(!entry||!builder||part==='')return null;
  return part?{entry,builder,part}:{entry,builder};
}

/** Split text into plain text and token segments. Malformed `@[..](..)` stays plain text. */
export function parseTokens(text:string):Segment[]{
  const segments:Segment[]=[];let last=0;
  for(const match of text.matchAll(TOKEN)){
    const picked=PICK.exec(match[2]),target=picked?(picked[4]?targetOf(picked[4]):null):targetOf(match[2]);
    // A pick whose part doesn't parse is malformed, like any other token.
    if(picked?picked[4]!==undefined&&!target:!target)continue;
    const index=match.index??0;
    if(index>last)segments.push({kind:'text',text:text.slice(last,index)});
    const geometry=picked?.[1]==='edge'||picked?.[1]==='object'?picked[1]:'face';
    const pinned=picked?.[3]?.match(/^(.*)~([0-9a-f]{64})$/i);
    segments.push(picked?{kind:'face',geometry,label:match[1],letter:picked[2],...(geometry==='face'&&picked[3]?{faceId:unescapeId(pinned?.[1]??picked[3]),...(pinned?{pickedFingerprint:pinned[2]}:{})}:{}),...(target?{target}:{}),raw:match[0]}:{kind:'token',label:match[1],...target!,raw:match[0]});
    last=index+match[0].length;
  }
  if(last<text.length)segments.push({kind:'text',text:text.slice(last)});
  return segments;
}

/** Inverse of `parseTokens`: tokens are rebuilt from their parts, so label edits are kept. */
export function serializeTokens(segments:Segment[]):string{
  return segments.map(segment=>segment.kind==='text'?segment.text:segment.kind==='face'?faceToken(segment):tokenFor(segment)).join('');
}

/**
 * `text` with parts named without their model: "Base Frame/beam_far" becomes "beam_far". Models are the
 * known `labels` plus the ones the chips in `source` name. Unchanged when two models have a part of the same name.
 */
export function withoutModelNames(text:string,labels:string[],source=text):string{
  const chipModels=parseTokens(source).flatMap(segment=>segment.kind!=='token'?[]:!segment.part?[segment.label]:segment.label.includes('/')?[segment.label.slice(0,segment.label.lastIndexOf('/')).trim()]:[]);
  const known=[...new Set([...labels,...chipModels])].filter(label=>label.trim()).sort((a,b)=>b.length-a.length);
  if(!known.length)return text;
  const prefix=new RegExp(`(?<![\\p{L}\\p{N}_/.-])(${known.map(label=>label.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')).join('|')}) ?/ ?(?=([\\p{L}\\p{N}_][\\p{L}\\p{N}_.-]*))`,'gu');
  const owner=new Map<string,string>();let ambiguous=false;
  const strip=(value:string)=>value.replace(prefix,(_,model:string,part:string)=>{
    const name=part.replace(/[.-]+$/,'');
    if((owner.get(name)??model)!==model)ambiguous=true;
    owner.set(name,model);return '';
  });
  const short=parseTokens(text).map(segment=>segment.kind==='text'?{...segment,text:strip(segment.text)}:segment.kind==='token'?{...segment,label:strip(segment.label)}:segment);
  return owner.size&&!ambiguous?serializeTokens(short):text;
}

/** Letters of the faces in `text`, in order of first appearance. */
export function faceLetters(text:string):string[]{
  const found:string[]=[];
  for(const segment of parseTokens(text))if(segment.kind==='face'&&!found.includes(segment.letter))found.push(segment.letter);
  return found;
}

/** `text` with each face chip whose letter is in `ids` carrying that engine face id (`face:A=plane_3@…`). */
export function withFaceIds(text:string,ids:Map<string,string>,fingerprints=new Map<string,string>()):string{
  return serializeTokens(parseTokens(text).map(segment=>segment.kind==='face'&&ids.has(segment.letter)?{...segment,faceId:ids.get(segment.letter)!,pickedFingerprint:fingerprints.get(segment.letter)}:segment));
}

/** `text` with face letters renamed by `rename` (old letter to new); other letters are kept. */
export function relabelFaces(text:string,rename:Map<string,string>):string{
  return serializeTokens(parseTokens(text).map(segment=>segment.kind==='face'&&rename.has(segment.letter)?{...segment,letter:rename.get(segment.letter)!}:segment));
}

/** Distinct models mentioned in `text`, in order of first mention (parts count as their model). */
export function mentionedModels(text:string):ModelTarget[]{
  const seen=new Set<string>(),found:ModelTarget[]=[];
  for(const segment of parseTokens(text)){
    if(segment.kind!=='token')continue;
    const key=JSON.stringify([segment.entry,segment.builder]);
    if(seen.has(key))continue;
    seen.add(key);found.push({entry:segment.entry,builder:segment.builder});
  }
  return found;
}
