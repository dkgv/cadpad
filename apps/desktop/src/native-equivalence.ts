/**
 * Native and generated equivalence (S07). Two features with different
 * implementations must present the same name, controls, menu actions, selection
 * feedback and plain-language messages — success, missing source, timeout and
 * invalid geometry alike. No surface shown to a user (Explorer, controls,
 * previews, history, chat, errors) may carry implementation labels, code,
 * managed paths or stack traces.
 */
import {NATIVE_ITEM_LABEL} from './native-features';

export const EQUIVALENCE_SCENARIOS=['success','missingSource','timeout','invalidGeometry'] as const;
export type EquivalenceScenario=(typeof EQUIVALENCE_SCENARIOS)[number];

/** The surfaces a user reads, as they read them. */
export const EQUIVALENCE_SURFACES=['explorer','controls','selection','preview','history','chat','error'] as const;
export type EquivalenceSurface=(typeof EQUIVALENCE_SURFACES)[number];

/** What one feature looked like on each surface, captured from the live UI. */
export type FeaturePresentation=Record<EquivalenceSurface,string[]>;

export type ImplementationLeak={surface:EquivalenceSurface;marker:string;text:string};

const LEAK_MARKERS:{marker:string;pattern:RegExp}[]=[
  {marker:'javascript',pattern:/\bjavascript\b/i},
  {marker:'script file',pattern:/[\w./-]+\.(?:js|mjs|cjs)\b/i},
  {marker:'managed path',pattern:/\.cadpad\//i},
  {marker:'stack trace',pattern:/\bat\s+\S+\s*\(|traceback|\bat\s+[\w$.]+:\d+/i},
  {marker:'error class',pattern:/\b(?:[A-Z][A-Za-z]*Error|Exception)\b/},
  {marker:'code',pattern:/=>|\bfunction\s*\(|\bconst\s|\blet\s|\breturn\s/},
  {marker:'raw payload',pattern:/"[a-z_]+"\s*:|^\s*[{[]/},
  {marker:'absolute path',pattern:/(^|\s)(?:\/Users\/|\/home\/|[A-Za-z]:\\)/},
  {marker:'implementation label',pattern:/\b(?:implementation|source code|source file|generator source|generated from source|script|sidecar|evaluator|bytecode)\b/i},
];

/** Any text shown to a user on one of these surfaces, with where it leaked. */
export function findImplementationLeaks(presentation:Partial<FeaturePresentation>):ImplementationLeak[]{
  const leaks:ImplementationLeak[]=[];
  for(const surface of EQUIVALENCE_SURFACES){
    for(const text of presentation[surface]??[]){
      for(const {marker,pattern} of LEAK_MARKERS)if(pattern.test(text))leaks.push({surface,marker,text});
    }
  }
  return leaks;
}

const KIND_LABELS=Object.values(NATIVE_ITEM_LABEL);

/** A row name without its plain-language kind, so ordinary and generated rows compare. */
export function withoutKindLabel(name:string){
  for(const label of KIND_LABELS){
    if(name.startsWith(`${label}, `))return name.slice(label.length+2);
    if(name.startsWith(`${label} `))return name.slice(label.length+1);
  }
  return name;
}

const normalise=(surface:EquivalenceSurface,texts:string[])=>
  surface==='explorer'?texts.map(withoutKindLabel):texts;

export type EquivalenceComparison={ok:boolean;differences:string[];leaks:ImplementationLeak[]};

/** Compare a native and a generated rendering of the same feature. */
export function compareEquivalence(native:FeaturePresentation,generated:FeaturePresentation):EquivalenceComparison{
  const differences:string[]=[];
  for(const surface of EQUIVALENCE_SURFACES){
    const left=normalise(surface,native[surface]),right=normalise(surface,generated[surface]);
    if(left.length!==right.length){differences.push(`${surface}: ${left.length} entries against ${right.length}`);continue;}
    for(let index=0;index<left.length;index++){
      if(left[index]!==right[index])differences.push(`${surface}: "${left[index]}" against "${right[index]}"`);
    }
  }
  const leaks=[...findImplementationLeaks(native),...findImplementationLeaks(generated)];
  return {ok:!differences.length&&!leaks.length,differences,leaks};
}

export type EquivalenceCase={scenario:EquivalenceScenario;native:FeaturePresentation;generated:FeaturePresentation};
export type EquivalenceCaseResult={scenario:EquivalenceScenario;ok:boolean;differences:string[];leaks:ImplementationLeak[]};

/** The whole S07 set: every scenario must match and stay free of leaks. */
export function compareEquivalenceSet(cases:readonly EquivalenceCase[]){
  const results:EquivalenceCaseResult[]=cases.map(entry=>{
    const compared=compareEquivalence(entry.native,entry.generated);
    return {scenario:entry.scenario,ok:compared.ok,differences:compared.differences,leaks:compared.leaks};
  });
  return {ok:results.length>0&&results.every(result=>result.ok),results};
}
