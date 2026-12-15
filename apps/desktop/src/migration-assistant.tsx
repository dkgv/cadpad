import React,{useMemo,useState} from 'react';
import {Icon} from './ui';

export type LegacyPythonKind='model'|'assembly'|'dependency';
export type LegacyPythonFile={
  path:string;
  kind:LegacyPythonKind;
  imports:string[];
  imported_by:string[];
  matched_reference:string|null;
  line_count:number;
};
export type LegacyProjectScan={
  project_name:string;
  directory:string;
  has_legacy_python:boolean;
  python_files:LegacyPythonFile[];
  native_files:string[];
  step_files:string[];
  stl_files:string[];
  default_target_directory:string;
};

export type MigrationStage='onboarding'|'plan';
export type MigrationDestination='copy'|'in_place';

export function formatProjectFileCounts(scan:LegacyProjectScan){
  const parts:string[]=[];
  if(scan.python_files.length)parts.push(`${scan.python_files.length} Python ${scan.python_files.length===1?'file':'files'}`);
  if(scan.step_files.length)parts.push(`${scan.step_files.length} STEP ${scan.step_files.length===1?'file':'files'}`);
  if(scan.stl_files.length)parts.push(`${scan.stl_files.length} ${scan.stl_files.length===1?'STL':'STLs'}`);
  if(scan.native_files.length)parts.push(`${scan.native_files.length} native ${scan.native_files.length===1?'model':'models'}`);
  return parts.join(' · ');
}

export function buildMigrationPrompt(params:{
  scan:LegacyProjectScan;
  selectedPaths:string[];
  sourceWorkspaceId:string;
  targetWorkspaceId:string;
  destination:MigrationDestination;
  instructions?:string;
}){
  const {scan,selectedPaths,sourceWorkspaceId,targetWorkspaceId,destination,instructions}=params;
  const byPath=new Map(scan.python_files.map(file=>[file.path,file]));
  const dependencies=scan.python_files.filter(file=>file.kind==='dependency'&&!selectedPaths.includes(file.path));
  const modelLines=selectedPaths.map(path=>{
    const info=byPath.get(path);
    const kindLabel=info?.kind==='assembly'?'Assembly':'Part';
    const targetPath=path.replace(/\.py$/i,'.cadpad');
    const deps=info?.imports.length?` (imports: ${info.imports.join(', ')})`:'';
    const ref=info?.matched_reference?` [reference geometry: ${info.matched_reference}]`:' [no reference geometry — mark Unverified if no comparison target exists]';
    return `- ${path} -> ${targetPath} (${kindLabel})${deps}${ref}`;
  });
  const depLines=dependencies.map(dep=>`- ${dep.path} (shared dependency, imported by ${dep.imported_by.join(', ')||'other files'})`);
  const refFiles=[...scan.step_files,...scan.stl_files];

  return [
    `Migrate the legacy Python project "${scan.project_name}" to native .cadpad models.`,
    destination==='copy'
      ?`A clean native project has been prepared in workspace "${targetWorkspaceId}" (the original Python files remain untouched in source workspace "${sourceWorkspaceId}").`
      :`Migrate in-place inside workspace "${targetWorkspaceId}" while leaving all .py files untouched as read-only reference material.`,
    '',
    'Models to recreate:',
    ...modelLines,
    ...(depLines.length?['','Shared Python dependencies to read for parameters and helper logic:',...depLines]:[]),
    ...(refFiles.length?['',`Reference geometry in the source project (workspace "${sourceWorkspaceId}"), for comparison only. Recreate each model as native features; do not import its STL as the model. STEP files are also copied into the target project, where \`step_import\` may use them for purchased or external parts:`,...refFiles.map(file=>`- ${file}`)]:[]),
    '',
    'Instructions:',
    '1. Call `native_schema` first to inspect supported native operations and parameter units.',
    `2. Read each Python model and its shared dependencies using \`read_source\` with workspace_id="${sourceWorkspaceId}".`,
    `3. For each selected model, ensure any needed subdirectories exist (\`create_directory\`), create the .cadpad file in workspace_id="${targetWorkspaceId}" using \`create_native_model\` (or \`open_native_model\` if the file already exists), and populate its parameters, parts, features, and occurrences using \`edit_native\` (preserving design intent and parametric expressions where possible).`,
    '4. Build each recreated .cadpad model (`build=true`) and fix any build diagnostics.',
    '5. Where reference STEP/STL geometry is available, inspect and compare dimensions, volume, and part counts, and attempt corrections if needed.',
    '6. Present a clear per-model migration summary classifying each model as Verified, Needs review, Unverified, or Failed.',
    ...(instructions?.trim()?['','Additional user instructions:',instructions.trim()]:[]),
  ].join('\n');
}

export function MigrationAssistant({
  scan,
  initialStage='onboarding',
  busy=false,
  error='',
  onDismiss,
  onStartMigration,
}:{
  scan:LegacyProjectScan;
  initialStage?:MigrationStage;
  busy?:boolean;
  error?:string;
  onDismiss:()=>void;
  onStartMigration:(options:{selectedPaths:string[];destination:MigrationDestination;instructions:string})=>void;
}){
  const [stage,setStage]=useState<MigrationStage>(initialStage);
  const detectedModels=useMemo(()=>scan.python_files.filter(file=>file.kind!=='dependency'),[scan.python_files]);
  const sharedDependencies=useMemo(()=>scan.python_files.filter(file=>file.kind==='dependency'),[scan.python_files]);
  const [selected,setSelected]=useState<Set<string>>(()=>new Set(detectedModels.map(file=>file.path)));
  const [destination,setDestination]=useState<MigrationDestination>('copy');
  const [instructions,setInstructions]=useState('');
  const referenceFiles=[...scan.step_files,...scan.stl_files];

  const selectedDetectedCount=useMemo(()=>detectedModels.filter(file=>selected.has(file.path)).length,[detectedModels,selected]);
  const allDetectedSelected=detectedModels.length>0&&selectedDetectedCount===detectedModels.length;

  const togglePath=(path:string)=>{
    setSelected(current=>{
      const next=new Set(current);
      if(next.has(path))next.delete(path);else next.add(path);
      return next;
    });
  };

  const selectAllDetected=()=>{
    setSelected(current=>{
      const next=new Set(current);
      for(const file of detectedModels)next.add(file.path);
      return next;
    });
  };

  const selectNoneDetected=()=>{
    setSelected(current=>{
      const next=new Set(current);
      for(const file of detectedModels)next.delete(file.path);
      return next;
    });
  };

  return <div className="migration-backdrop" role="dialog" aria-modal="true" aria-labelledby="migration-title">
    <div className="migration-dialog">
      {stage==='onboarding'?<>
        <header className="migration-header">
          <h2 id="migration-title">Bring your project into Cadpad</h2>
        </header>
        <div className="migration-body">
          <p>This project contains Python models. Cadpad now uses native parametric models.</p>
          <p>Your AI assistant can recreate these models in the new format, preserving parameters and design intent where possible.</p>
          <p className="muted">Your original files will remain untouched.</p>
          <div className="migration-summary-card">
            <strong>{scan.project_name}</strong>
            <span>{formatProjectFileCounts(scan)}</span>
          </div>
        </div>
        <footer className="migration-footer">
          <button type="button" onClick={onDismiss} disabled={busy}>Open folder only</button>
          <button type="button" className="primary" onClick={()=>setStage('plan')} disabled={busy}>Analyze project →</button>
        </footer>
      </>:<>
        <header className="migration-header">
          <div className="migration-title-group">
            <h2 id="migration-title">Migrate {scan.project_name}</h2>
            <p className="migration-subtitle">Choose which Python models to recreate as native .cadpad files.</p>
          </div>
          <button type="button" className="icon-button" aria-label="Close migration assistant" onClick={onDismiss} disabled={busy}><Icon name="close" size={14}/></button>
        </header>
        <div className="migration-body migration-plan-body">
          <div className="migration-scroll-sections">
            <section className="migration-section">
              <div className="migration-section-header">
                <h3>Models <span className="muted">({selectedDetectedCount} of {detectedModels.length} selected)</span></h3>
                {detectedModels.length>0&&<div className="migration-select-actions">
                  <button type="button" className="migration-text-button" disabled={busy||allDetectedSelected} onClick={selectAllDetected}>Select all</button>
                  <button type="button" className="migration-text-button" disabled={busy||selectedDetectedCount===0} onClick={selectNoneDetected}>Select none</button>
                </div>}
              </div>
              {detectedModels.length?<ul className="migration-list">
                {detectedModels.map(file=><li key={file.path} className="migration-row">
                  <label>
                    <input type="checkbox" checked={selected.has(file.path)} onChange={()=>togglePath(file.path)} disabled={busy}/>
                    <span className="migration-path">{file.path}</span>
                  </label>
                  <span className="migration-meta">
                    {file.matched_reference&&<small title={`Reference geometry: ${file.matched_reference}`}>Ref: {file.matched_reference}</small>}
                    <span className="migration-badge">{file.kind==='assembly'?'Assembly':'Part'}</span>
                  </span>
                </li>)}
              </ul>:<p className="muted">No standalone Python models detected.</p>}
            </section>

            {sharedDependencies.length>0&&<section className="migration-section">
              <h3>Shared dependencies <span className="muted">({sharedDependencies.length})</span></h3>
              <ul className="migration-list">
                {sharedDependencies.map(file=><li key={file.path} className="migration-row migration-row-dep">
                  <label>
                    <input type="checkbox" checked={selected.has(file.path)} onChange={()=>togglePath(file.path)} disabled={busy}/>
                    <span className="migration-path">{file.path}</span>
                  </label>
                  <span className="migration-meta">
                    <span className="migration-badge migration-badge-muted">Utility</span>
                  </span>
                </li>)}
              </ul>
            </section>}

            {referenceFiles.length>0&&<section className="migration-section">
              <h3>Reference geometry</h3>
              <p className="muted">Existing STEP/STL files will be used to verify reconstructed geometry where available.</p>
              <ul className="migration-ref-list">
                {referenceFiles.map(path=><li key={path}>{path}</li>)}
              </ul>
            </section>}
          </div>

          <section className="migration-section migration-destination-pinned">
            <label className="migration-instructions-label">
              <span>Additional instructions (optional)</span>
              <textarea
                className="migration-instructions"
                rows={2}
                placeholder="e.g. Only migrate the newest v1/v2/v3 version of each part, skip render helpers, or preserve specific parameters…"
                value={instructions}
                disabled={busy}
                onChange={event=>setInstructions(event.target.value)}
              />
            </label>
            <h3>Destination</h3>
            <div className="migration-destination">
              <label>
                <input type="radio" name="migration-destination" checked={destination==='copy'} onChange={()=>setDestination('copy')} disabled={busy}/>
                <span>Create <code>native/</code> folder inside this project (Recommended)</span>
              </label>
              <label>
                <input type="radio" name="migration-destination" checked={destination==='in_place'} onChange={()=>setDestination('in_place')} disabled={busy}/>
                <span>Add <code>.cadpad</code> models into current project</span>
              </label>
            </div>
          </section>

          {error&&<p className="migration-error" role="alert">{error}</p>}
        </div>
        <footer className="migration-footer">
          <button type="button" onClick={()=>initialStage==='onboarding'?setStage('onboarding'):onDismiss()} disabled={busy}>{initialStage==='onboarding'?'Back':'Cancel'}</button>
          <button type="button" className="primary" disabled={!selected.size||busy} onClick={()=>onStartMigration({selectedPaths:[...selected],destination,instructions})}>
            {busy?'Preparing…':`Migrate ${selected.size} ${selected.size===1?'model':'models'} →`}
          </button>
        </footer>
      </>}
    </div>
  </div>;
}
