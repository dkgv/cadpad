// Native and generated Blades features must look and read the same (S07): pure logic, no browser or kernel.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';

const directory=await mkdtemp(path.join(process.cwd(),'target/native-equivalence-'));
const result=await build({
  stdin:{contents:"export * from './native-equivalence';export * from './native-features';export * from './native-failures';",
    resolveDir:fileURLToPath(new URL('../src/',import.meta.url)),loader:'ts'},
  bundle:true,format:'esm',platform:'node',write:false,
});
const file=path.join(directory,'native-equivalence.mjs');
await writeFile(file,result.outputFiles[0].text);
const equivalence=await import(pathToFileURL(file));

const digest='a'.repeat(64);
const definition={
  id:'blades',label:'Blades',api:'1',
  source:{kind:'project',path:`.cadpad/generators/${digest}.js`,digest},
  inputs:{
    twist:{kind:'parameter',name:'twist',value:15,unit:'deg',minimum:-45,maximum:45},
    blade_count:{kind:'parameter',name:'blade_count',value:7,unit:'scalar',minimum:3,maximum:12},
  },
  outputs:[{id:'blade',name:'Blade',kind:'body'}],
  calculated:{root_radius:{value:24,unit:'mm'}},
};

/** Controls as a user reads them: label, value, unit, bounds and calculated rows. */
const controls=()=>[
  ...equivalence.generatorInputControls(definition).map(control=>[
    control.label,`${control.value} ${control.unit}`,
    control.minimum!==null?`at least ${control.minimum} ${control.unit}`:null,
    control.maximum!==null?`at most ${control.maximum} ${control.unit}`:null,
  ].filter(Boolean).join(', ')),
  ...equivalence.generatorCalculatedRows(definition).map(row=>`${row.label}, ${row.value} ${row.unit}, read-only`),
];

const ERROR_TEXT={
  success:[],
  missingSource:[equivalence.describeFailure({cause:'missingSource',feature:'Blades'},'error').message],
  timeout:[equivalence.describeFailure({cause:'timeout',feature:'Blades'},'error').message],
  invalidGeometry:[equivalence.describeFailure({cause:'invalidGeometry',feature:'Blades'},'error').message],
};

const PREVIEW_TEXT={
  success:['Before: 7 blades, no twist','After: 7 blades, twisted 15 deg'],
  missingSource:['Generate the project logic to preview this change'],
  timeout:['Preview stopped: the change took too long'],
  invalidGeometry:['Preview rejected: the result was not valid geometry'],
};

/** The same feature read on every surface, with only the plain-language kind differing. */
const presentation=(kind,scenario)=>({
  explorer:[`${kind}, Blades. Owned by Rotor.`,'Edit dimensions','Describe change','Convert to editable steps'],
  controls:controls(),
  selection:['Blades selected','Step 4, Blades'],
  preview:PREVIEW_TEXT[scenario],
  history:['Step 4, Blades, twist 15 deg'],
  chat:scenario==='success'?['Requested twisted blades.']:['Twisting the blades was not applied.'],
  error:ERROR_TEXT[scenario],
});

test('equivalent native and generated Blades features present the same controls and words in every scenario',()=>{
  assert.deepEqual(equivalence.EQUIVALENCE_SCENARIOS,['success','missingSource','timeout','invalidGeometry']);
  const cases=equivalence.EQUIVALENCE_SCENARIOS.map(scenario=>({
    scenario,
    native:presentation('Feature',scenario),
    generated:presentation('Generated step',scenario),
  }));
  const compared=equivalence.compareEquivalenceSet(cases);
  assert.equal(compared.ok,true,'every scenario matches on every surface');
  for(const entry of compared.results){
    assert.deepEqual(entry.differences,[],`${entry.scenario} has no differences`);
    assert.deepEqual(entry.leaks,[],`${entry.scenario} shows no implementation detail`);
  }
  assert.equal(equivalence.withoutKindLabel('Generated step, Blades. Owned by Rotor.'),'Blades. Owned by Rotor.');
  assert.equal(equivalence.withoutKindLabel('Feature, Blades. Owned by Rotor.'),'Blades. Owned by Rotor.');
  assert.equal(equivalence.withoutKindLabel('Edit dimensions'),'Edit dimensions','plain action labels are untouched');
});

test('no implementation label, code, path or stack trace appears on any surface',()=>{
  const leaks=equivalence.findImplementationLeaks({
    explorer:['Generator, Blades, generated from source'],
    controls:['Twist, 15 deg, bound by generator source'],
    preview:['Previewing javascript for the blades'],
    history:['Applied change from /Users/dev/project/.cadpad/generators/abc.js'],
    chat:['TypeError: bad loft'],
    error:['at loft (loft.js:12:7)'],
    selection:['{"ops":[{"kind":"loft"}]}'],
  });
  const markers=new Set(leaks.map(leak=>leak.marker));
  for(const marker of ['implementation label','javascript','managed path','error class','stack trace','raw payload','script file'])assert.ok(markers.has(marker),`${marker} is caught`);
  assert.ok(leaks.every(leak=>leak.surface&&leak.text),'each leak names its surface and text');

  const clean=presentation('Feature','timeout');
  assert.deepEqual(equivalence.findImplementationLeaks(clean),[],'the mapped failure text is clean');

  const leaked={...presentation('Generated step','timeout'),preview:['Previewing javascript at loft (x.js:1:1)']};
  const compared=equivalence.compareEquivalence(presentation('Feature','timeout'),leaked);
  assert.equal(compared.ok,false,'a leak fails the comparison even when the words match');
  assert.ok(compared.leaks.length>=1);
  assert.equal(compared.leaks.every(leak=>leak.surface==='preview'),true);
});

test('a real difference in controls is reported instead of passing as equivalent',async()=>{
  const native=presentation('Feature','success');
  const altered=controls();
  altered[0]='Twist, 15 deg, at least -30 deg, at most 30 deg';
  const generated={...presentation('Generated step','success'),controls:altered};
  const compared=equivalence.compareEquivalence(native,generated);
  assert.equal(compared.ok,false);
  assert.ok(compared.differences.some(line=>/^controls:/.test(line)),'the surface that differs is named');
  assert.deepEqual(compared.leaks,[]);

  const missingControl={...presentation('Generated step','success'),controls:controls().slice(0,1)};
  assert.ok(equivalence.compareEquivalence(native,missingControl).differences.some(line=>/controls: 3 entries against 1/.test(line)));
  assert.equal(equivalence.compareEquivalenceSet([]).ok,false,'an empty set proves nothing');
  await rm(directory,{recursive:true,force:true});
});
