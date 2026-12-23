import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';
import {rustNotices} from '../rust_notices.mjs';

const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../..');
let host='',cargo=true;
try{
  host=/^host: (.+)$/m.exec(execFileSync('rustc',['-vV'],{encoding:'utf8'}))[1];
  execFileSync('cargo',['metadata','--format-version','1','--locked','--offline','--filter-platform',host],{cwd:root,stdio:'ignore',maxBuffer:1<<28});
}catch{cargo=false;}

test('shipped Rust crates have their licence texts',{skip:!cargo&&'crates are not downloaded'},()=>{
  const text=rustNotices(root,host);
  assert.match(text,/^tauri \d/m);
  assert.match(text,/^tokio \d/m);
  assert.doesNotMatch(text,/^cadpad-/m);
  assert.match(text,/Permission is hereby granted/);
});
