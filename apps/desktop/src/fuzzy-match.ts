/**
 * One matcher for every typed picker: file paths, model names, parts, and
 * other selectable text. Separators are word breaks, words match in any order,
 * and a longer word may skip letters.
 */
export type FuzzyFields={
  /** Primary text. Exact and prefix matches here outrank everything else. */
  label:string;
  detail?:string;
  /** Extra text. Defaults to the label and detail. */
  search?:string;
};

/**
 * Lowercase and treat path and word separators as the same break, so
 * `v1_frame_name`, `a/b/v5/slab.stl` and `v1 frame name` search alike.
 */
export function normalizeFuzzy(value:string){
  return value.toLocaleLowerCase().replace(/[\\/._-]+/g,' ').replace(/\s+/g,' ').trim();
}

function isSubsequence(needle:string,haystack:string){
  let at=0;
  for(const char of needle){
    at=haystack.indexOf(char,at);
    if(at<0)return false;
    at++;
  }
  return true;
}

type WordHit={type:number;at:number};

/** How one query token matches one word; lower `type` is stronger. */
function wordHit(word:string,token:string):WordHit|null{
  if(word===token)return{type:0,at:0};
  const at=word.indexOf(token);
  if(at===0)return{type:1,at};
  if(at>0)return{type:2,at};
  // Only allow typos for longer tokens; short ones would match too much.
  if(token.length>=3&&isSubsequence(token,word))return{type:3,at:word.indexOf(token[0])};
  return null;
}

/**
 * Every query token must match some word, in any order (`slab v5` hits
 * `a/b/v5/slab.stl`). Lower score is better. Null when a token misses.
 */
function matchTokens(text:string,tokens:string[]){
  const words=text.split(' ').filter(Boolean);
  let score=0;
  for(const token of tokens){
    let best:WordHit|null=null;
    for(const word of words){
      const hit=wordHit(word,token);
      if(hit&&(!best||hit.type<best.type||(hit.type===best.type&&hit.at<best.at)))best=hit;
    }
    if(!best)return null;
    score+=best.type*1_000+best.at;
  }
  return score;
}

/** Separators are optional: `frontplate` finds `front_plate.py`. Short queries skip this. */
function matchesCompact(text:string,needle:string){
  const compact=needle.replaceAll(' ','');
  return compact.length>=3&&text.replaceAll(' ','').includes(compact);
}

/** One token's letters may span words (`brkb` → `brake body`), still left to right. */
function matchesScattered(text:string,tokens:string[]){
  return tokens.length===1&&tokens[0].length>=3&&isSubsequence(tokens[0],text);
}

function matchesText(text:string,needle:string,tokens:string[]){
  return text.includes(needle)||matchTokens(text,tokens)!==null||matchesCompact(text,needle)||matchesScattered(text,tokens);
}

function fieldsOf(fields:string|FuzzyFields):{label:string;detail:string;haystack:string}{
  const target=typeof fields==='string'?{label:fields}:fields;
  return {
    label:normalizeFuzzy(target.label),
    detail:normalizeFuzzy(target.detail??''),
    haystack:normalizeFuzzy(target.search??`${target.label} ${target.detail??''}`),
  };
}

/**
 * Lower is better. Whole-label matches win, then the label's words, then the
 * detail, then any other text. Null when nothing matches. An empty query scores 0.
 */
export function fuzzyScore(query:string,fields:string|FuzzyFields):number|null{
  const needle=normalizeFuzzy(query);
  if(!needle)return 0;
  const tokens=needle.split(' ').filter(Boolean);
  const {label,detail,haystack}=fieldsOf(fields);
  if(!matchesText(haystack,needle,tokens))return null;
  let band:number,fuzzy=0;
  if(label===needle)band=0;
  else if(label.startsWith(needle))band=1;
  else{
    const labelMatch=matchTokens(label,tokens);
    if(labelMatch!==null){band=2;fuzzy=labelMatch;}
    else if(matchesScattered(label,tokens)){band=2;fuzzy=999_999;}
    else if(detail===needle)band=3;
    else if(detail.startsWith(needle))band=4;
    else{
      const detailMatch=matchTokens(detail,tokens);
      if(detailMatch!==null){band=5;fuzzy=detailMatch;}
      else if(matchesScattered(detail,tokens)){band=5;fuzzy=999_999;}
      else{
        const haystackMatch=matchTokens(haystack,tokens);
        if(haystackMatch!==null){band=6;fuzzy=haystackMatch;}
        else if(matchesCompact(label,needle)){band=6;fuzzy=999_999;}
        else if(matchesCompact(haystack,needle)){band=7;fuzzy=0;}
        else if(matchesScattered(haystack,tokens)){band=8;fuzzy=0;}
        else return null;
      }
    }
  }
  const at=haystack.indexOf(needle);
  return band*1_000_000_000+Math.min(fuzzy,999_999)*1_000+Math.min(Math.max(at,0),999);
}

/** True when `query` selects `fields`. An empty query matches everything. */
export function fuzzyMatch(query:string,fields:string|FuzzyFields){
  return fuzzyScore(query,fields)!==null;
}

/**
 * Best score across a row. The first field is its name, so any name match
 * outranks a match that only hits a later field (path, description).
 */
export function fuzzyScoreBest(query:string,fields:readonly string[]){
  let best:number|null=null;
  fields.forEach((field,index)=>{
    const score=fuzzyScore(query,field);
    if(score===null)return;
    const ranked=score+(index?10_000_000_000:0);
    if(best===null||ranked<best)best=ranked;
  });
  return best;
}
