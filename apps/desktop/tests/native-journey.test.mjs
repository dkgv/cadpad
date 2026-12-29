// Real project journey (U12): first launch to a shared project reopened offline with scripts blocked.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,readFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-journey-'));
const result=await build({
  stdin:{contents:"export * from './native-journey';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native-journey.mjs');
await writeFile(file,result.outputFiles[0].text);
const journey=await import(pathToFileURL(file));

test('the journey covers the real project from first launch to an offline reopen',()=>{
  assert.deepEqual(journey.projectJourney.map(step=>step.id),
    ['first-launch','create-rotor','twisted-blades','blades-7-to-9','edit-bore','four-instances','edit-one-instance','modify-stl','share-reopen-offline','scripts-blocked']);
  assert.equal(journey.projectJourney.every(step=>step.needsCodeEntry===false),true,'no step asks for code entry');
  assert.equal(journey.projectJourney.every(step=>step.expected.length>0),true,'every step says what the user must see');
  assert.deepEqual(journey.journeyProblems(),[],'no step needs a network while offline and none asks for code');
  assert.match(journey.journeyStep('blades-7-to-9').request,/7 to 9/);
  assert.ok(journey.journeyStep('blades-7-to-9').expected.some(text=>/nine blades/.test(text)),'the blade count is checked after the change');
  assert.ok(journey.journeyStep('edit-bore').expected.some(text=>/millimetres/.test(text)),'the typed bore carries its unit');
  assert.ok(journey.journeyStep('four-instances').expected.some(text=>/distinct names/.test(text)),'repeated instances keep distinct names');
  assert.ok(journey.journeyStep('edit-one-instance').expected.some(text=>/three other instances/.test(text)),'the affected copies are shown before the edit is applied');
  assert.equal(journey.journeyStep('twisted-blades').needsNetwork,true,'the first AI request needs connectivity');
  assert.equal(journey.journeyStep('twisted-blades').offline,false);
  assert.equal(journey.journeyStep('share-reopen-offline').offline,true,'the reopened share works with the network disconnected');
  assert.ok(journey.journeyStep('share-reopen-offline').expected.some(text=>/network disconnected/.test(text)));
  assert.equal(journey.journeyStep('scripts-blocked').blocked.state,'unavailable');
  assert.equal(journey.journeyStep('twisted-blades').blocked.state,'review');
  assert.equal(journey.journeyStep('modify-stl').blocked.state,'recovery');
  assert.ok(journey.offlineJourney().every(step=>!step.needsNetwork),'an offline step never needs the network');
  assert.ok(journey.offlineJourney().length>=8);
  assert.equal(journey.journeyStep('nope'),null);
});

test('a run is complete only when every step has evidence and nothing breaks the journey',async()=>{
  const records=journey.projectJourney.map(step=>({id:step.id,done:true}));
  const done=journey.evaluateJourney(records);
  assert.equal(done.complete,true);
  assert.deepEqual(done.pending,[]);
  assert.deepEqual(done.problems,[]);

  const partial=journey.evaluateJourney(records.slice(0,-1));
  assert.deepEqual(partial.pending,['scripts-blocked']);
  assert.equal(partial.complete,false);

  const extended=journey.evaluateJourney([...records,{id:'extra',done:true}]);
  assert.deepEqual(extended.unknown,['extra'],'records outside the journey are reported');
  assert.equal(extended.complete,true,'an extra record does not break the journey');

  const recorded=journey.evaluateJourney([{id:'first-launch',done:true,evidence:'screenshots/first-launch.png'}]);
  assert.deepEqual(recorded.done,['first-launch']);

  const broken=journey.journeyProblems([{...journey.journeyStep('share-reopen-offline'),needsNetwork:true}]);
  assert.ok(broken.some(problem=>/must work offline but needs a network/.test(problem)),'an offline step that needs a network is reported');
  await rm(directory,{recursive:true,force:true});
});

test('the journey fixture matches the harness and claims nothing it has not run',async()=>{
  const fixture=JSON.parse(await readFile(new URL('../../../fixtures/procedural/journey/journey.json',import.meta.url),'utf8'));
  const ids=journey.projectJourney.map(step=>step.id);
  assert.deepEqual(fixture.steps.map(step=>step.id),ids,'the fixture lists the same steps as the harness');
  assert.deepEqual(fixture.record.steps.map(step=>step.id),ids,'every step has a record slot');
  for(const step of fixture.steps){
    const expected=journey.journeyStep(step.id);
    assert.equal(step.offline,expected.offline,`${step.id} offline flag matches the harness`);
    assert.equal(step.needs_network,expected.needsNetwork,`${step.id} network flag matches the harness`);
    assert.equal(step.blocked,expected.blocked?.state??null,`${step.id} blocked state matches the harness`);
  }
  for(const step of fixture.record.steps){
    if(step.done)assert.ok(typeof step.evidence==='string'&&step.evidence.trim().length>0,`${step.id} is done without evidence`);
  }
  assert.equal(fixture.record.status!=='passed'||fixture.record.steps.every(step=>step.done),true,'a passed record has every step done');

  const drill=JSON.parse(await readFile(new URL('../../../fixtures/procedural/journey/rollback-drill.json',import.meta.url),'utf8'));
  for(const check of drill.checks)if(check.recorded)assert.ok(check.evidence,`${check.id} is recorded without evidence`);
  assert.equal(
    drill.record.status!=='passed'||(drill.checks.every(check=>check.recorded)&&drill.record.generation_disabled_readable&&drill.record.source_readable&&drill.record.last_valid_preserved),
    true,
    'a passed rollback drill proves the three preserved-reading flags');
});
