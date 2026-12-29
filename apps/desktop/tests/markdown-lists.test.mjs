// CPU tests for lists in assistant replies; rendered to static HTML, no browser.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,mkdir,writeFile,rm} from 'node:fs/promises';
import {build} from 'esbuild';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import React from 'react';
import {renderToStaticMarkup} from 'react-dom/server';

const src=fileURLToPath(new URL('../src/',import.meta.url));
await mkdir(path.join(process.cwd(),'target'),{recursive:true});
const directory=await mkdtemp(path.join(process.cwd(),'target/markdown-lists-'));
test.after(()=>rm(directory,{recursive:true,force:true}));
const result=await build({entryPoints:[path.join(src,'agent-steps.tsx')],bundle:true,write:false,format:'esm',platform:'node',packages:'external',jsx:'automatic',loader:{'.css':'empty'}});
const file=path.join(directory,'agent-steps.mjs');
await writeFile(file,result.outputFiles[0].text);
const {Markdown}=await import(pathToFileURL(file).href);
const html=text=>renderToStaticMarkup(React.createElement(Markdown,{text})).replace(/^<div class="markdown">|<\/div>$/g,'').replaceAll(' start="1"','');

test('bullets under numbered items stay nested and the numbering continues',()=>{
  const expected='<ol><li><strong>A</strong><ul><li>one</li><li>two</li></ul></li><li><strong>B</strong><ul><li>three</li></ul></li></ol>';
  for(const indent of ['  ','   ','    ','\t'])
    assert.equal(html(`1. **A**\n${indent}- one\n${indent}- two\n\n2. **B**\n${indent}- three`),expected,JSON.stringify(indent));
  assert.equal(html('1. A\n\n   - one\n\n   - two\n\n2. B'),'<ol><li>A<ul><li>one</li><li>two</li></ul></li><li>B</li></ol>');
});

test('lists nest more than one level',()=>{
  assert.equal(html('1. A\n  - b\n    - c\n  - d\n2. E'),'<ol><li>A<ul><li>b<ul><li>c</li></ul></li><li>d</li></ul></li><li>E</li></ol>');
});

test('a numbered list interrupted by other content keeps its number',()=>{
  assert.equal(html('1. A\n\nText\n\n2. B'),'<ol><li>A</li></ol><p>Text</p><ol start="2"><li>B</li></ol>');
  assert.equal(html('1. A\n- x\n2. B'),'<ol><li>A</li></ol><ul><li>x</li></ul><ol start="2"><li>B</li></ol>');
});

test('wrapped lines, paragraphs and code stay in their item',()=>{
  assert.equal(html('1. A\n   wrapped\n\n   More\n2. B'),'<ol><li>A wrapped<p>More</p></li><li>B</li></ol>');
  assert.equal(html('1. A\n   ```py\n   if x:\n\n     - y\n   ```\n2. B'),'<ol><li>A<pre class="md-code"><code>if x:\n\n  - y</code></pre></li><li>B</li></ol>');
});

test('flat lists and text after them render as before',()=>{
  assert.equal(html('- a\n- b\n\nAfter'),'<ul><li>a</li><li>b</li></ul><p>After</p>');
  assert.equal(html(' 9. a\n10. b'),'<ol start="9"><li>a</li><li>b</li></ol>');
});

test('every partial reply renders while streaming',()=>{
  const text='1. **A**\n   - one\n\n   ```py\n   x\n   ```\n\n2. B\n\t- two\n\n| a | b |\n|---|---|\n| 1 | 2 |';
  for(let end=0;end<=text.length;end++)assert.doesNotThrow(()=>html(text.slice(0,end)));
});
