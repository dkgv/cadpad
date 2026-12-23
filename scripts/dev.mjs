#!/usr/bin/env node
/** `make dev` for systems without make: build the Rust programs, then start the app. */
import {spawnSync} from 'node:child_process';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
function run(program,args,cwd=root){
  const {status,error}=spawnSync(program,args,{cwd,stdio:'inherit'});
  if(error)throw error;
  if(status!==0)process.exit(status??1);
}
run('cargo',['build','--locked','-p','cadpad-core','-p','cadpad-mcp','-p','cadpad-candidate-worker','--bins']);
run(process.execPath,[path.join(root,'node_modules/@tauri-apps/cli/tauri.js'),'dev'],path.join(root,'apps/desktop'));
