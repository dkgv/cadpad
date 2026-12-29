import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import {JSDOM} from 'jsdom';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React,{act} from 'react';

const SCAN={
  project_name:'stringer',
  directory:'/tmp/stringer',
  has_legacy_python:true,
  python_files:[
    {path:'main.py',kind:'assembly',imports:['parts/bracket.py','dimensions.py'],imported_by:[],matched_reference:'stringer.step',line_count:42},
    {path:'parts/bracket.py',kind:'model',imports:['dimensions.py'],imported_by:['main.py'],matched_reference:null,line_count:28},
    {path:'dimensions.py',kind:'dependency',imports:[],imported_by:['main.py','parts/bracket.py'],matched_reference:null,line_count:12},
  ],
  native_files:[],
  step_files:['stringer.step'],
  stl_files:['bracket.stl'],
  default_target_directory:'/tmp/stringer-native',
};

test('MigrationAssistant transitions from onboarding to plan and starts AI migration',async()=>{
  const directory=await mkdtemp(path.join(process.cwd(),'target/migration-ui-'));
  const result=await build({
    stdin:{contents:"export {MigrationAssistant,buildMigrationPrompt,formatProjectFileCounts} from './migration-assistant';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'tsx'},
    bundle:true,format:'esm',platform:'node',write:false,external:['react','react-dom'],
  });
  const file=path.join(directory,'migration.mjs');
  await writeFile(file,result.outputFiles[0].text);
  const dom=new JSDOM('<div id="root"></div>',{url:'https://cadpad.test'});
  for(const key of ['window','document','navigator','HTMLElement','Node','Event','CustomEvent','MouseEvent'])Object.defineProperty(globalThis,key,{value:dom.window[key],configurable:true});
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  const {createRoot}=await import('react-dom/client');
  const {MigrationAssistant,buildMigrationPrompt,formatProjectFileCounts}=await import(pathToFileURL(file));

  assert.equal(formatProjectFileCounts(SCAN),'3 Python files · 1 STEP file · 1 STL');

  const started=[];
  const root=createRoot(document.getElementById('root'));
  try{
    await act(async()=>root.render(React.createElement(MigrationAssistant,{
      scan:SCAN,
      initialStage:'onboarding',
      onDismiss:()=>{},
      onStartMigration:options=>started.push(options),
    })));
    assert.match(document.body.textContent,/Bring your project into Cadpad/);
    assert.match(document.body.textContent,/3 Python files · 1 STEP file · 1 STL/);

    const analyzeBtn=[...document.querySelectorAll('button')].find(btn=>btn.textContent?.includes('Analyze project'));
    await act(async()=>analyzeBtn.click());

    assert.match(document.body.textContent,/Migrate stringer/);
    assert.match(document.body.textContent,/main\.py/);
    assert.match(document.body.textContent,/parts\/bracket\.py/);
    assert.match(document.body.textContent,/dimensions\.py/);
    assert.match(document.body.textContent,/Ref: stringer\.step/);

    const selectNoneBtn=[...document.querySelectorAll('button')].find(btn=>btn.textContent==='Select none');
    const selectAllBtn=[...document.querySelectorAll('button')].find(btn=>btn.textContent==='Select all');
    assert.ok(selectNoneBtn&&selectAllBtn);
    await act(async()=>selectNoneBtn.click());
    assert.match(document.body.textContent,/Models \(0 of 2 selected\)/);
    await act(async()=>selectAllBtn.click());
    assert.match(document.body.textContent,/Models \(2 of 2 selected\)/);

    const recreateBtn=[...document.querySelectorAll('button')].find(btn=>btn.textContent?.includes('Migrate 2 models'));
    assert.ok(recreateBtn);
    await act(async()=>recreateBtn.click());
    assert.deepEqual(started,[{selectedPaths:['main.py','parts/bracket.py'],destination:'copy',instructions:''}]);

    const prompt=buildMigrationPrompt({
      scan:SCAN,
      selectedPaths:started[0].selectedPaths,
      sourceWorkspaceId:'ws-src',
      targetWorkspaceId:'ws-dst',
      destination:'copy',
      instructions:'Only migrate the newest version of each part.',
    });
    assert.match(prompt,/main\.py -> main\.cadpad \(Assembly\)/);
    assert.match(prompt,/\[reference geometry: stringer\.step\]/);
    assert.match(prompt,/dimensions\.py \(shared dependency/);
    assert.match(prompt,/create_native_model/);
    assert.match(prompt,/Additional user instructions:\nOnly migrate the newest version of each part\./);
  }finally{
    await act(async()=>root.unmount());
    await rm(directory,{recursive:true,force:true});
  }
});
