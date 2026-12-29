// User-facing failure mapping (S06): pure logic, no browser or kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-failures-'));
const result=await build({
  stdin:{contents:"export * from './native-failures';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native-failures.mjs');
await writeFile(file,result.outputFiles[0].text);
const failures=await import(pathToFileURL(file));

test('a failure names the feature, a confirmed cause and a safe next action on every surface',()=>{
  assert.deepEqual(failures.FAILURE_SURFACES,['chat','activity','error','notification'],'chat, activity, errors and notifications share one mapping');
  for(const surface of failures.FAILURE_SURFACES){
    const mapped=failures.describeFailure({cause:'timeout',feature:'Blades',model:'cad/rotor/rotor.cadpad'},surface);
    assert.equal(mapped.surface,surface);
    assert.equal(mapped.feature,'Blades');
    assert.equal(mapped.cause,'timeout');
    assert.match(mapped.message,/^Blades could not be updated\. It took too long to rebuild/);
    assert.match(mapped.message,/Try again/);
    assert.equal(mapped.retry,true);
    assert.ok(mapped.actions.includes('Retry'));
  }
  const texts=failures.FAILURE_SURFACES.map(surface=>failures.describeFailure({cause:'invalidGeometry',feature:'Blades'},surface).message);
  assert.equal(new Set(texts).size,1,'the same cause reads the same way everywhere');
  const invalid=failures.describeFailure({cause:'invalidGeometry',feature:'Blades'},'chat');
  assert.match(invalid.message,/last working shape was kept/);
  assert.deepEqual(invalid.actions,['Retry','Undo']);
  assert.match(failures.describeFailure({cause:'blockedGeneration',feature:'Blades'},'activity').message,/Allow regeneration/);
  assert.match(failures.describeFailure({cause:'missingSource',feature:'Blades'},'notification').message,/Restore the project files/);
});

test('an unknown cause offers Retry or Undo without guessing a dimension',()=>{
  const mapped=failures.describeFailure({cause:'E_KERNEL_42',feature:'Bore'},'error');
  assert.equal(mapped.cause,'unknown');
  assert.deepEqual(mapped.actions,['Retry','Undo']);
  assert.equal(mapped.undo,true);
  assert.match(mapped.message,/cause is not clear yet/);
  assert.match(mapped.message,/Try again, or undo this change/);
  assert.equal(/\d+(?:\.\d+)?\s?(?:mm|deg)\b/.test(mapped.message),false,'no dimension is guessed');
  assert.equal(/set it to/i.test(mapped.message),false);
  assert.equal(failures.describeFailure({},'chat').feature,'This model','a failure with no feature still names what was changing');
  assert.equal(failures.describeFailure({model:'Rotor'},'chat').feature,'Rotor','the model name stands in when the feature is unknown');
  assert.equal(failures.failureCause({detail:'the build timed out after 30 s'}),'timeout','a confirmed marker names the cause');
  assert.equal(failures.failureCause({detail:'the result was not a valid solid'}),'invalidGeometry');
  assert.equal(failures.failureCause({detail:'generation is disabled in this project'}),'blockedGeneration');
  assert.equal(failures.failureCause({detail:'something odd happened'}),'unknown','an unrecognised detail stays unknown');
});

test('code, managed paths, stack traces and raw payloads never reach a user surface',()=>{
  const internal={cause:'invalidGeometry',feature:'Blades',model:'cad/rotor/rotor.cadpad',
    detail:'TypeError: bad loft\n    at loft (/Users/dev/project/.cadpad/generators/deadbeef.js:12:7)',
    code:'E_LOFT',path:'.cadpad/generators/deadbeef.js',stack:'at loft (loft.js:12:7)'};
  for(const surface of failures.FAILURE_SURFACES){
    const {message}=failures.describeFailure(internal,surface);
    assert.equal(/\.js\b|\.cadpad|TypeError|\bat\s+loft|\/Users\/|E_LOFT|[{}]/.test(message),false,`${surface} leaks nothing internal`);
    assert.match(message,/Blades could not be updated/);
  }
  const cleaned=failures.redactInternalText('Blades failed ```js\nconst x=1\n``` at loft (/Users/dev/.cadpad/generators/ab.js:3:1) {"ops":[1,2]} TypeError: boom');
  assert.equal(/\.js|\.cadpad|\/Users\/|```|const x|[{}]|TypeError/.test(cleaned),false,'redaction removes code, paths, payloads and error names');
  assert.match(cleaned,/Blades failed/,'ordinary words survive');
});

test('streamed output and retries are filtered through the same mapping',async()=>{
  const entries=[
    {surface:'chat',failure:{cause:'timeout',feature:'Blades'},stream:'{"ops":[{"kind":"loft","n":9}]}'},
    {surface:'chat',failure:{cause:'timeout',feature:'Blades'},attempt:2,stream:'retry: at loft (x.js:1:1)'},
    {surface:'activity',failure:{cause:'exception',feature:'Blades'},attempt:3},
  ];
  const mapped=failures.filterFailureStream(entries);
  assert.equal(mapped.length,2,'a retry of the same cause repeats one explanation');
  assert.deepEqual(mapped.map(entry=>entry.surface),['chat','activity']);
  assert.equal(mapped.every(entry=>!/[{}]|\.js|retry:|"ops"/.test(entry.message)),true,'raw streamed output never passes through');
  assert.equal(mapped[1].cause,'unknown','an unrecognised cause stays unknown');
  assert.deepEqual(mapped[1].actions,['Retry','Undo']);
  assert.equal(mapped.every(entry=>/^Blades could not be updated\./.test(entry.message)),true);
  await rm(directory,{recursive:true,force:true});
});
