// Reference parity matrix (U01) and the native comparison (U11): pure logic, no browser or kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-parity-'));
const result=await build({
  stdin:{contents:"export * from './native-parity';",resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native-parity.mjs');
await writeFile(file,result.outputFiles[0].text);
const parity=await import(pathToFileURL(file));

test('the reference matrix marks every interaction unverified while no capture exists',()=>{
  assert.equal(parity.referenceParityCapture.state,'unavailable');
  assert.match(parity.referenceParityCapture.reason,/not available/);
  assert.ok(parity.referenceParity.length>=12,'the matrix covers the Explorer interactions');
  assert.equal(parity.unverifiedInteractions().length,parity.referenceParity.length,'nothing is verified without a reference capture');
  for(const row of parity.referenceParity){
    assert.equal(row.verification,'unverified');
    assert.equal(row.reference,'','an unverified row claims no reference result');
    assert.equal(row.capture,null,'an unverified row carries no screenshots or key sequence');
    assert.match(row.unverifiedReason,/not available/);
    assert.ok(row.expected.length>0,`${row.id} states what the native Explorer must do`);
    assert.ok(row.test.length>0,`${row.id} names where the native side is exercised`);
  }
  const ids=parity.referenceParity.map(row=>row.id);
  assert.equal(new Set(ids).size,ids.length,'interaction ids are unique');
  const surfaces=new Set(parity.referenceParity.map(row=>row.surface));
  for(const surface of ['models','quickOpen','keyboard','layout','assets','links'])assert.ok(surfaces.has(surface),`${surface} is covered`);
});

test('the comparison never counts an unverified interaction as parity',()=>{
  const allMatch=parity.referenceParity.map(row=>({id:row.id,outcome:'match'}));
  const compared=parity.compareParity(allMatch);
  assert.equal(compared.matches,0);
  assert.equal(compared.unverified,parity.referenceParity.length);
  assert.equal(compared.parity,false,'agreement on an uncaptured reference is not parity');

  const empty=parity.compareParity([]);
  assert.ok(empty.rows.every(row=>row.status==='unverified'),'no result still leaves the row unverified');
  assert.equal(empty.matches,0);

  const table=parity.parityTable(compared);
  assert.match(table[0],/interaction \| surface \| reference \| native \| status/);
  assert.match(table.at(-1),/parity not counted/);
  assert.equal(table.length,parity.referenceParity.length+2);
});

test('a captured reference is compared row by row, mismatches and gaps included',async()=>{
  const matrix=parity.referenceParity.map(row=>({...row,verification:'verified',reference:'opens and closes with one click',
    capture:{screenshots:['models-folders.png'],keys:['click folder'],result:'folder opens'}}));
  const results=matrix.map(row=>({id:row.id,outcome:'match'}));
  results[0]={id:matrix[0].id,outcome:'mismatch',detail:'the folder closed instead'};
  const compared=parity.compareParity(results,matrix);
  assert.equal(compared.mismatches,1);
  assert.equal(compared.matches,matrix.length-1);
  assert.equal(compared.unverified,0);
  assert.equal(compared.parity,false);
  assert.equal(compared.rows[0].status,'mismatch');
  assert.match(compared.rows[0].native,/closed instead/);
  assert.equal(compared.rows[1].status,'match');
  assert.match(parity.parityTable(compared)[0],/reference/);

  const passing=parity.compareParity(matrix.map(row=>({id:row.id,outcome:'match'})),matrix);
  assert.equal(passing.parity,true,'verified matches on every interaction count as parity');
  assert.match(parity.parityTable(passing).at(-1),/parity counted/);

  const unsupported=matrix.map((row,index)=>({id:row.id,outcome:index===0?'not-supported':'match'}));
  assert.equal(parity.compareParity(unsupported,matrix).rows[0].status,'not-supported','an unsupported interaction never counts as a match');
  const missing=matrix.filter(row=>row.id!=='keyboard-tree').map(row=>({id:row.id,outcome:'match'}));
  assert.equal(parity.compareParity(missing,matrix).rows.find(row=>row.id==='keyboard-tree').status,'not-run');

  assert.equal(parity.findParityInteraction('models-tab-reuse').surface,'models');
  assert.equal(parity.findParityInteraction('nope'),null);
  await rm(directory,{recursive:true,force:true});
});
