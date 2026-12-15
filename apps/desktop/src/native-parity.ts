/**
 * Reference parity matrix (U01) and the native comparison (U11).
 *
 * U01 captures the previous Python Explorer on a pinned revision — nested
 * folders, two same-named files, several builders in one file, linked exports
 * and an imported asset — with screenshots, keyboard sequences and expected
 * results. That capture needs the reference build; it was not available in this
 * lane, so every interaction below is marked `unverified` and carries the reason.
 * U11 compares the native tree against this matrix; an unverified interaction is
 * never counted as parity.
 */

export type ParitySurface='models'|'quickOpen'|'keyboard'|'layout'|'assets'|'links';

export type Verification='verified'|'unverified';

export type ParityInteraction={
  id:string;
  title:string;
  surface:ParitySurface;
  /** Screenshots, keyboard sequence and result seen in the reference build; null while unverified. */
  capture:{screenshots:string[];keys:string[];result:string}|null;
  /** What the previous Python Explorer did; empty while unverified. */
  reference:string;
  /** What the native Explorer must do. */
  expected:string;
  verification:Verification;
  /** Where the native side is exercised today. */
  test:string;
  unverifiedReason:string;
};

export const referenceParityCapture={
  revision:'94b7c4df20695d5d0c1ea4666f7bc64d26b862e2',
  platform:'macOS 27.0.1 arm64',
  state:'unavailable' as 'available'|'unavailable',
  reason:'The pinned Python Explorer build was not available in this lane, so no reference screenshots or keyboard captures exist. Every interaction below is unverified and none counts as parity.',
};

const interaction=(row:Omit<ParityInteraction,'capture'|'reference'|'verification'|'unverifiedReason'>):ParityInteraction=>({
  ...row,capture:null,reference:'',verification:'unverified',unverifiedReason:referenceParityCapture.reason,
});

/** The U01 matrix: nested folders, two same-named files, several builders in one file, linked exports and an imported asset. */
export const referenceParity:readonly ParityInteraction[]=[
  interaction({id:'models-folders',title:'Nested folders open and close with one click',surface:'models',
    expected:'A folder starts collapsed, opens and closes with one click, and every row indents 12px per depth level.',
    test:'apps/desktop/tests/native-models.test.mjs · Models renders the native catalog'}),
  interaction({id:'models-nested-output',title:'A nested output selects under its own file',surface:'models',
    expected:'Each builder becomes a named model or output under its own file, even when the label repeats in another folder.',
    test:'apps/desktop/tests/native-catalog.test.mjs · catalog rows map folders, files, builders and exports'}),
  interaction({id:'models-one-click-open',title:'One click opens the selected output',surface:'models',
    expected:'Clicking a named model or output opens it once and marks it as the active row.',
    test:'apps/desktop/tests/native-models.test.mjs · one-click open selects the output'}),
  interaction({id:'models-active-reveal',title:'Active row is revealed in its branch',surface:'models',
    expected:'Opening a model elsewhere expands only the branch that holds it and scrolls it into view, without opening it again.',
    test:'apps/desktop/tests/native-models.test.mjs · one-click open selects the output'}),
  interaction({id:'models-tab-reuse',title:'Tab reuse when another output is opened',surface:'models',
    expected:'Choosing a second output of the same file reuses that file tab instead of adding another.',
    test:'apps/desktop/tests/native-models.test.mjs · one-click open selects the output'}),
  interaction({id:'models-same-name',title:'Switching between two same-named files',surface:'models',
    expected:'Two files with the same name keep separate row ids and the selected output and viewport match after rapid switches.',
    test:'apps/desktop/tests/native-models.test.mjs · a late response never replaces a newer selection'}),
  interaction({id:'models-multi-builder',title:'Several builders in one file',surface:'models',
    expected:'A file with two builders shows one model row and one output row, each openable on its own.',
    test:'apps/desktop/tests/native-catalog.test.mjs · catalog rows map folders, files, builders and exports'}),
  interaction({id:'models-export-child',title:'Exported file sits under the model it came from',surface:'assets',
    expected:'An exported STEP or STL is a child of its originating model and names that provenance; a stale or missing export says so.',
    test:'apps/desktop/tests/native-models.test.mjs · exported and imported files preview, open and relink'}),
  interaction({id:'assets-import',title:'Imported asset stays discoverable',surface:'assets',
    expected:'A standalone import is listed, previews without running a generator, opens in a tab and can be relinked when missing.',
    test:'apps/desktop/tests/native-models.test.mjs · exported and imported files preview, open and relink'}),
  interaction({id:'search-fuzzy',title:'Fuzzy search by filename, folder, model and output',surface:'models',
    expected:'A query matches a file name, a folder name, a named model or an output, and an export through its provenance.',
    test:'apps/desktop/tests/native-catalog.test.mjs · search reveals matching descendants'}),
  interaction({id:'search-ancestors',title:'Matching descendants reveal their ancestors',surface:'models',
    expected:'While filtering, only matches and the rows that lead to them are shown, with their folders open.',
    test:'apps/desktop/tests/native-models.test.mjs · search reveals matching descendants and restores'}),
  interaction({id:'search-clear',title:'Clearing the filter restores expansion and scroll',surface:'models',
    expected:'Clearing the search restores the previous expansion and the scroll position it had before typing.',
    test:'apps/desktop/tests/native-models.test.mjs · search reveals matching descendants and restores'}),
  interaction({id:'search-empty',title:'Empty results state',surface:'models',
    expected:'A query that matches nothing says so in a status region instead of leaving an empty pane.',
    test:'apps/desktop/tests/native-models.test.mjs · search reveals matching descendants and restores'}),
  interaction({id:'quick-open-enter',title:'Quick open activation by keyboard',surface:'quickOpen',
    expected:'Enter opens the highlighted model or output and reveals it in Models; Escape closes quick open; empty results say so.',
    test:'apps/desktop/tests/native-models.test.mjs · quick open finds files, folders, models and outputs'}),
  interaction({id:'keyboard-tree',title:'Roving keyboard navigation in the tree',surface:'keyboard',
    expected:'ArrowDown, ArrowUp, Home and End move focus between visible rows and leave other keys to the row.',
    test:'apps/desktop/tests/native-catalog.test.mjs · tree keyboard navigation moves between visible rows'}),
  interaction({id:'keyboard-activate',title:'A row opens from the keyboard',surface:'keyboard',
    expected:'Enter on a focused folder toggles it and Enter on a focused model or output opens it with the same result as a click.',
    test:'not covered — activation is a native button press'}),
  interaction({id:'layout-persist',title:'Section sizes, collapsed groups and selection persist per project',surface:'layout',
    expected:'Each project keeps its own section sizes, collapsed groups and selected output across project switches and reloads.',
    test:'apps/desktop/tests/native-models.test.mjs · expansion and selection persist per project'}),
  interaction({id:'status-indexing',title:'Accessible indexing and loading status',surface:'layout',
    expected:'Indexing and loading announce themselves in a status region and clear on success, error or cancellation; a failure is an alert.',
    test:'apps/desktop/tests/native-models.test.mjs · indexing status is announced while busy and cleared'}),
  interaction({id:'links-rename',title:'Rename, move and duplicate keep links or ask for repair',surface:'links',
    expected:'Renaming or moving a model keeps its exports attached; duplicating gives the copy its own outputs and leaves links on the original.',
    test:'apps/desktop/tests/native-catalog.test.mjs · rename, move, duplicate and external changes'}),
  interaction({id:'links-external',title:'Git marks and external changes',surface:'links',
    expected:'A Git change marks the owning model and its folder; a move or deletion outside Cadpad turns into a repair prompt with named options.',
    test:'apps/desktop/tests/native-models.test.mjs · git marks, repair prompts, large trees and keyboard navigation'}),
  interaction({id:'legacy-migrate',title:'Legacy Python models stay discoverable',surface:'models',
    expected:'A legacy Python model is listed read-only with a guided migration action that keeps the original file unchanged.',
    test:'apps/desktop/tests/native-catalog.test.mjs · rename, move, duplicate and external changes'}),
];

export const paritySurfaceLabels:Record<ParitySurface,string>={
  models:'Models',quickOpen:'Quick open',keyboard:'Keyboard',layout:'Layout',assets:'Exported and imported files',links:'Links and Git',
};

/** One native observation per interaction, recorded from a run of the desktop shell. */
export type NativeParityOutcome='match'|'mismatch'|'not-supported'|'not-run';
export type NativeParityResult={id:string;outcome:NativeParityOutcome;detail?:string;evidence?:string};

export type ParityStatus='match'|'mismatch'|'unverified'|'not-supported'|'not-run';
export type ParityRow={
  id:string;title:string;surface:ParitySurface;reference:string;native:string;status:ParityStatus;
};

export type ParityComparison={
  rows:ParityRow[];
  matches:number;
  mismatches:number;
  unverified:number;
  /** True only when every interaction is verified in the reference and matches the native tree. */
  parity:boolean;
};

const STATUS_TEXT:Record<ParityStatus,string>={
  match:'match',mismatch:'mismatch',unverified:'unverified','not-supported':'not supported','not-run':'not run',
};

/**
 * Compare the native tree against the reference matrix. A result for an
 * interaction the reference never verified stays `unverified`, and an
 * interaction with no recorded result stays `not-run`, so neither counts.
 */
export function compareParity(
  native:readonly NativeParityResult[],
  matrix:readonly ParityInteraction[]=referenceParity,
):ParityComparison{
  const byId=new Map(native.map(result=>[result.id,result]));
  const rows:ParityRow[]=matrix.map(row=>{
    const result=byId.get(row.id);
    const nativeText=result?(result.detail||result.evidence||result.outcome):'no result recorded';
    let status:ParityStatus;
    if(result?.outcome==='mismatch')status='mismatch';
    else if(row.verification!=='verified')status='unverified';
    else if(!result||result.outcome==='not-run')status='not-run';
    else if(result.outcome==='not-supported')status='not-supported';
    else status='match';
    return {id:row.id,title:row.title,surface:row.surface,reference:row.reference||'not captured',native:nativeText,status};
  });
  const matches=rows.filter(row=>row.status==='match').length;
  const mismatches=rows.filter(row=>row.status==='mismatch').length;
  const unverified=rows.filter(row=>row.status==='unverified').length;
  return {rows,matches,mismatches,unverified,parity:rows.length>0&&matches===rows.length};
}

/** The side-by-side table attached as U11 evidence. */
export function parityTable(comparison:ParityComparison){
  const header=['interaction','surface','reference','native','status'];
  const lines=comparison.rows.map(row=>[`${row.id} ${row.title}`,paritySurfaceLabels[row.surface],row.reference,row.native,STATUS_TEXT[row.status]].join(' | '));
  return [
    header.join(' | '),
    ...lines,
    `${comparison.matches} match, ${comparison.mismatches} mismatch, ${comparison.unverified} unverified; parity ${comparison.parity?'counted':'not counted'}`,
  ];
}

export function findParityInteraction(id:string,matrix:readonly ParityInteraction[]=referenceParity){
  return matrix.find(row=>row.id===id)??null;
}

/** Interactions with no reference capture yet, so U11 cannot skip them. */
export function unverifiedInteractions(matrix:readonly ParityInteraction[]=referenceParity){
  return matrix.filter(row=>row.verification!=='verified');
}
