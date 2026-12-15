/**
 * User-facing failure text (S06). An internal failure — from the kernel, the
 * generator runtime, the worker or an agent tool — becomes the feature name, a
 * confirmed cause and a safe next action, the same way in chat, activity, errors
 * and notifications. Code, managed paths, stack traces and raw tool payloads
 * never reach those surfaces, including while output streams and on retries.
 * When the cause cannot be confirmed the user is offered Retry or Undo without a
 * guessed dimension.
 */

export type FailureSurface='chat'|'activity'|'error'|'notification';
export const FAILURE_SURFACES:readonly FailureSurface[]=['chat','activity','error','notification'];

export type FailureCause='missingSource'|'blockedGeneration'|'timeout'|'invalidGeometry'|'staleResult'|'failedReference'|'unknown';

export type InternalFailure={
  /** Cause code reported by the engine, when it named one. */
  cause?:string|null;
  /** Engineering name of the feature, shown to the user as-is. */
  feature?:string;
  /** Model the feature belongs to. */
  model?:string;
  /** Internal detail; never shown. Kept so callers can log it outside the UI. */
  detail?:string;
  code?:string;
  path?:string;
  stack?:string;
};

export type UserFailure={
  surface:FailureSurface;
  feature:string;
  cause:FailureCause;
  /** One plain-language paragraph: what happened, why and what to do next. */
  message:string;
  /** Safe next actions; unknown causes always offer Retry and Undo. */
  actions:('Retry'|'Undo')[];
  retry:boolean;
  undo:boolean;
};

const CAUSES:Record<FailureCause,{reason:string;next:string;undo:boolean}>={
  missingSource:{reason:'Its generated logic is missing from this copy of the project.',next:'Restore the project files, then try again.',undo:false},
  blockedGeneration:{reason:'Generated geometry is not allowed to run in this project right now.',next:'Allow regeneration in the project notice, then preview the change again.',undo:false},
  timeout:{reason:'It took too long to rebuild, so the last working shape was kept.',next:'Try again. If it keeps timing out, make a smaller change.',undo:true},
  invalidGeometry:{reason:'The result was not valid geometry, so the last working shape was kept.',next:'Adjust the dimensions and try again, or undo this change.',undo:true},
  staleResult:{reason:'The model changed while this was rebuilding, so the older result was ignored.',next:'Try again to rebuild from the current model.',undo:false},
  failedReference:{reason:'A reference this step depends on no longer exists.',next:'Repair the selection, then try again.',undo:true},
  unknown:{reason:'Something went wrong while rebuilding, and the cause is not clear yet.',next:'Try again, or undo this change to go back to the last working shape.',undo:true},
};

/** Confirmed markers only; anything else stays an unknown cause instead of a guess. */
const CAUSE_MARKERS:[RegExp,FailureCause][]=[
  [/timed out|timeout|deadline/i,'timeout'],
  [/invalid geometry|not a valid solid|self-intersect|degenerate/i,'invalidGeometry'],
  [/missing|not found|no such file|unavailable source/i,'missingSource'],
  [/inspection only|inspect-only|not allowed to run|generation is disabled|blocked/i,'blockedGeneration'],
  [/stale|superseded|revision changed/i,'staleResult'],
  [/lost reference|unresolved reference|failed reference|ambiguous selection/i,'failedReference'],
];

/** Normalise a reported cause or confirm one from the internal detail. */
export function failureCause(failure:Pick<InternalFailure,'cause'|'detail'>):FailureCause{
  const declared=(failure.cause??'').trim();
  if(declared&&declared in CAUSES)return declared as FailureCause;
  const detail=`${declared} ${failure.detail??''}`;
  for(const [pattern,cause] of CAUSE_MARKERS)if(pattern.test(detail))return cause;
  return 'unknown';
}

/** Name of the thing the user was changing; never an internal identifier. */
export function failureFeatureName(failure:Pick<InternalFailure,'feature'|'model'>){
  const feature=(failure.feature??'').trim();
  if(feature)return feature;
  const model=(failure.model??'').trim();
  return model||'This model';
}

const CODE_BLOCK=/```[\s\S]*?```/g;
const STACK_FRAME=/^\s*at\s+.*$/gm;
const OBJECTISH=/\{[^{}]{0,600}\}/g;
const ABSOLUTE_PATH=/(?:[A-Za-z]:\\|\/Users\/|\/home\/|\/tmp\/|\/var\/)[^\s'"`),]*/g;
const STORE_PATH=/(?:^|[\s'"`(])(?:\.cadpad|\.git)\/[^\s'"`),]*/g;
const SCRIPT_FILE=/[\w./-]+\.(?:js|mjs|cjs)\b/g;
const ERROR_NAME=/\b(?:[A-Z][A-Za-z]*Error|Exception)\b:?/g;

/** Strip code, managed paths, stack traces and raw payloads from any text shown to a user. */
export function redactInternalText(text:string){
  let cleaned=text.replace(CODE_BLOCK,' ').replace(STACK_FRAME,' ');
  for(let pass=0;pass<3;pass++)cleaned=cleaned.replace(OBJECTISH,' ');
  return cleaned
    .replace(ABSOLUTE_PATH,' the project ')
    .replace(STORE_PATH,' the shared project files ')
    .replace(SCRIPT_FILE,' ')
    .replace(ERROR_NAME,' ')
    .replace(/\{\s*\}/g,' ')
    .replace(/\s+/g,' ')
    .trim();
}

/** Map one internal failure to the sentence a user reads on `surface`. */
export function describeFailure(failure:InternalFailure,surface:FailureSurface):UserFailure{
  const cause=failureCause(failure);
  const entry=CAUSES[cause];
  const feature=redactInternalText(failureFeatureName(failure))||'This model';
  return {
    surface,feature,cause,
    message:`${feature} could not be updated. ${entry.reason} ${entry.next}`,
    actions:entry.undo?['Retry','Undo']:['Retry'],
    retry:true,undo:entry.undo,
  };
}

export type FailureStreamEntry={surface:FailureSurface;failure:InternalFailure;attempt?:number;stream?:string};

/**
 * Map a streamed run of failures. Raw streamed output is dropped, not passed
 * through, and a retry of the same cause repeats the same explanation once.
 */
export function filterFailureStream(entries:readonly FailureStreamEntry[]):UserFailure[]{
  const seen=new Set<string>(),out:UserFailure[]=[];
  for(const entry of entries){
    const mapped=describeFailure(entry.failure,entry.surface);
    const key=`${mapped.surface}|${mapped.feature}|${mapped.cause}`;
    if(seen.has(key))continue;
    seen.add(key);
    out.push(mapped);
  }
  return out;
}
